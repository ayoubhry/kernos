//! Fichiers ouverts par la VM, avec les règles de Windows : partage des accès,
//! suppression à la fermeture, listes filtrées.

use std::collections::{HashMap, HashSet};
use std::fs::FileTimes;

use vmm_devices::SharedFolder;
use vmm_devices::share::{Attributes, Errno, Lock, ROOT};

use crate::SHARE;
use crate::info;
use crate::wire::{Input, Output, Result, Status, from_filetime};

const READ: u32 = 1;
const WRITE: u32 = 2;
const APPEND: u32 = 4;
const WRITE_ATTRIBUTES: u32 = 0x100;
const EXECUTE: u32 = 0x20;
const DELETE: u32 = 0x1_0000;
/// Tous les droits, et ceux d'un dossier en lecture seule.
pub const FULL_ACCESS: u32 = 0x1F_01FF;
pub const READ_ACCESS: u32 = 0x12_00A9;

const MUST_BE_DIRECTORY: u32 = 1;
const MUST_BE_FILE: u32 = 0x40;
const DELETE_ON_CLOSE: u32 = 0x1000;

const MAX_OPENS: usize = 1 << 14;
const MAX_PATTERN: usize = 1024;

const RESTART: u8 = 1;
const SINGLE: u8 = 2;
const REOPEN: u8 = 0x10;

struct Listing {
    pattern: String,
    entries: Vec<(String, Attributes)>,
    next: usize,
}

struct Open {
    owner: u64,
    node: u64,
    is_dir: bool,
    access: u32,
    share: u32,
    /// Fichier ouvert sur l'hôte, si son contenu sert.
    handle: Option<u64>,
    delete_on_close: bool,
    listing: Option<Listing>,
}

/// Demande d'ouverture.
pub struct Request {
    pub path: String,
    pub access: u32,
    pub share: u32,
    pub disposition: u32,
    pub options: u32,
}

pub struct Files {
    folder: SharedFolder,
    opens: HashMap<u64, Open>,
    /// Nœuds à supprimer quand plus rien ne les ouvre.
    deleting: HashSet<u64>,
    last_id: u64,
}

/// Ce qu'un chemin désigne.
struct Target {
    parent: u64,
    name: String,
    /// Nœud, dont une référence est à rendre.
    found: Option<(u64, Attributes)>,
}

impl Files {
    pub fn new(folder: SharedFolder) -> Self {
        Self {
            folder,
            opens: HashMap::new(),
            deleting: HashSet::new(),
            last_id: 0,
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.folder.is_read_only()
    }

    /// Suit un chemin. Les dossiers traversés sont ajoutés à `held`, à rendre
    /// ensuite avec [`Self::release`].
    fn walk(&mut self, path: &str, held: &mut Vec<u64>) -> Result<Target> {
        // « ::$DATA » désigne le contenu ordinaire d'un fichier.
        let path = path.strip_suffix("::$DATA").unwrap_or(path);
        let mut names: Vec<&str> = path.split('\\').filter(|name| !name.is_empty()).collect();
        let Some(last) = names.pop() else {
            let root = self.folder.attributes(ROOT, None)?;
            return Ok(Target {
                parent: ROOT,
                name: String::new(),
                found: Some((ROOT, root)),
            });
        };
        let mut parent = ROOT;
        for name in names {
            let (id, _, attributes) =
                self.folder
                    .find(parent, name)
                    .map_err(|error| match error {
                        Errno::NOT_FOUND => Status::PATH_NOT_FOUND,
                        error => error.into(),
                    })?;
            held.push(id);
            if !attributes.is_dir {
                return Err(Status::PATH_NOT_FOUND);
            }
            parent = id;
        }
        let (name, found) = match self.folder.find(parent, last) {
            Ok((id, name, attributes)) => (name, Some((id, attributes))),
            Err(Errno::NOT_FOUND) => (last.to_owned(), None),
            Err(error) => return Err(error.into()),
        };
        Ok(Target {
            parent,
            name,
            found,
        })
    }

    fn release(&mut self, held: Vec<u64>) {
        held.into_iter().for_each(|id| self.folder.forget(id, 1));
    }

    /// Ouvre ou crée. Renvoie le numéro, ce qui a été fait et la description.
    pub fn open(&mut self, owner: u64, request: &Request) -> Result<(u64, u32, Attributes)> {
        let mut held = Vec::new();
        let target = self.walk(&request.path, &mut held);
        let result = match self.opens.len() {
            ..MAX_OPENS => target.and_then(|target| self.open_target(owner, request, target)),
            _ => Err(Status::TOO_MANY_FILES),
        };
        self.release(held);
        result
    }

    fn open_target(
        &mut self,
        owner: u64,
        request: &Request,
        target: Target,
    ) -> Result<(u64, u32, Attributes)> {
        let Target {
            parent,
            name,
            found,
        } = target;
        let existing = found.as_ref().map(|(id, _)| *id);
        let opened = self.open_node(owner, request, (parent, &name), found);
        if opened.is_err()
            && let Some(id) = existing
        {
            self.folder.forget(id, 1);
        }
        opened
    }

    fn open_node(
        &mut self,
        owner: u64,
        request: &Request,
        (parent, name): (u64, &str),
        found: Option<(u64, Attributes)>,
    ) -> Result<(u64, u32, Attributes)> {
        const OPENED: u32 = 1;
        const CREATED: u32 = 2;
        const OVERWRITTEN: u32 = 3;

        let read_only = self.is_read_only();
        let writable = found.as_ref().is_none_or(|(_, a)| a.writable || a.is_dir);
        let access = expand(request.access, !read_only && writable);
        let changes = WRITE | APPEND | DELETE;
        if read_only && access & changes != 0 {
            return Err(Status::ACCESS_DENIED);
        }
        let delete_on_close = request.options & DELETE_ON_CLOSE != 0;
        if delete_on_close && access & DELETE == 0 {
            return Err(Status::ACCESS_DENIED);
        }
        // 0 : remplacer, 1 : ouvrir, 2 : créer, 3 : ouvrir ou créer, 4 : vider,
        // 5 : vider ou créer.
        let overwrite = matches!(request.disposition, 0 | 4 | 5);
        let (node, action, attributes, handle) = match found {
            Some((id, attributes)) => {
                if self.deleting.contains(&id) {
                    return Err(Status::DELETE_PENDING);
                }
                if request.disposition == 2 {
                    return Err(Status::EXISTS);
                }
                if attributes.is_dir && request.options & MUST_BE_FILE != 0 {
                    return Err(Status::IS_A_DIRECTORY);
                }
                if !attributes.is_dir && request.options & MUST_BE_DIRECTORY != 0 {
                    return Err(Status::NOT_A_DIRECTORY);
                }
                if attributes.is_dir {
                    return match overwrite {
                        true => Err(Status::ACCESS_DENIED),
                        false => {
                            let open = Open::new(owner, id, &attributes, access, request);
                            Ok((self.add(open), OPENED, attributes))
                        }
                    };
                }
                if overwrite && read_only {
                    return Err(Status::ACCESS_DENIED);
                }
                self.check_sharing(id, access, request.share, overwrite)?;
                let writes = access & (WRITE | APPEND) != 0;
                let handle = if overwrite {
                    Some(self.folder.open_file(id, true, true)?)
                } else if access & (READ | EXECUTE | WRITE | APPEND) != 0 {
                    Some(self.folder.open_file(id, writes, false)?)
                } else {
                    None
                };
                let action = if overwrite { OVERWRITTEN } else { OPENED };
                let attributes = match overwrite {
                    true => self.folder.attributes(id, handle)?,
                    false => attributes,
                };
                (id, action, attributes, handle)
            }
            None => {
                if matches!(request.disposition, 1 | 4) {
                    return Err(Status::NOT_FOUND);
                }
                if read_only {
                    return Err(Status::ACCESS_DENIED);
                }
                if request.options & MUST_BE_DIRECTORY != 0 {
                    let (id, attributes) = self.folder.create_directory(parent, name)?;
                    (id, CREATED, attributes, None)
                } else {
                    let (id, attributes, handle) = self.folder.create_file(parent, name)?;
                    (id, CREATED, attributes, Some(handle))
                }
            }
        };
        let mut open = Open::new(owner, node, &attributes, access, request);
        open.handle = handle;
        Ok((self.add(open), action, attributes))
    }

    fn add(&mut self, open: Open) -> u64 {
        self.last_id += 1;
        self.opens.insert(self.last_id, open);
        self.last_id
    }

    /// Chaque programme de la VM dit ce qu'il tolère des autres.
    fn check_sharing(&self, node: u64, access: u32, share: u32, overwrite: bool) -> Result<()> {
        let access = if overwrite { access | WRITE } else { access };
        let wants = |access: u32| {
            let read = access & (READ | EXECUTE) != 0;
            let write = access & (WRITE | APPEND) != 0;
            let delete = access & DELETE != 0;
            u32::from(read) | u32::from(write) << 1 | u32::from(delete) << 2
        };
        let new = wants(access);
        let clashes = self.opens.values().filter(|open| open.node == node);
        let clash = clashes.into_iter().any(|open| {
            let old = wants(open.access);
            old != 0 && new != 0 && (new & !open.share != 0 || old & !share != 0)
        });
        match clash {
            true => Err(Status::SHARING_VIOLATION),
            false => Ok(()),
        }
    }

    fn get(&self, id: u64, owner: u64) -> Result<&Open> {
        let open = self.opens.get(&id).filter(|open| open.owner == owner);
        open.ok_or(Status::FILE_CLOSED)
    }

    /// Fichier ouvert pour cet usage.
    fn data(&self, id: u64, owner: u64, access: u32) -> Result<(&Open, u64)> {
        let open = self.get(id, owner)?;
        if open.is_dir {
            return Err(Status::INVALID_REQUEST);
        }
        let handle = open.handle.filter(|_| open.access & access != 0);
        Ok((open, handle.ok_or(Status::ACCESS_DENIED)?))
    }

    pub fn close(&mut self, id: u64, owner: u64) -> Result<()> {
        self.get(id, owner)?;
        self.end(id);
        Ok(())
    }

    fn end(&mut self, id: u64) {
        let Some(open) = self.opens.remove(&id) else {
            return;
        };
        if let Some(handle) = open.handle {
            self.folder.close(handle);
        }
        if open.delete_on_close {
            self.deleting.insert(open.node);
        }
        let used = self.opens.values().any(|other| other.node == open.node);
        if !used && self.deleting.remove(&open.node) {
            let place = self.folder.location(open.node);
            if let Some((parent, name)) = place.map(|(parent, name)| (parent, name.to_owned())) {
                // Trop tard pour signaler un échec : la VM verra le fichier rester.
                let _ = match open.is_dir {
                    true => self.folder.remove_directory(parent, &name),
                    false => self.folder.remove_file(parent, &name),
                };
            }
        }
        self.folder.forget(open.node, 1);
    }

    /// Ferme tout ce qui reste à une session.
    pub fn close_all(&mut self, owner: u64) {
        let ids = self.opens.iter().filter(|(_, open)| open.owner == owner);
        let ids: Vec<u64> = ids.map(|(&id, _)| id).collect();
        ids.into_iter().for_each(|id| self.end(id));
    }

    pub fn describe(&self, id: u64, owner: u64) -> Result<Attributes> {
        let open = self.get(id, owner)?;
        Ok(self.folder.attributes(open.node, open.handle)?)
    }

    pub fn read(&self, id: u64, owner: u64, offset: u64, len: usize) -> Result<Vec<u8>> {
        let (_, handle) = self.data(id, owner, READ | EXECUTE)?;
        let data = self.folder.read(handle, offset, len)?;
        match data.is_empty() && len > 0 {
            true => Err(Status::END_OF_FILE),
            false => Ok(data),
        }
    }

    pub fn write(&self, id: u64, owner: u64, offset: u64, data: &[u8]) -> Result<()> {
        let (open, handle) = self.data(id, owner, WRITE | APPEND)?;
        let offset = match offset {
            u64::MAX => self.folder.attributes(open.node, Some(handle))?.size,
            offset => offset,
        };
        Ok(self.folder.write(handle, offset, data)?)
    }

    pub fn flush(&self, id: u64, owner: u64) -> Result<()> {
        match self.get(id, owner)?.handle {
            Some(handle) => Ok(self.folder.sync(handle)?),
            None => Ok(()),
        }
    }

    pub fn lock(&self, id: u64, owner: u64, offset: u64, len: u64, lock: Lock) -> Result<()> {
        let (_, handle) = self.data(id, owner, READ | EXECUTE | WRITE | APPEND)?;
        let locked = self.folder.lock(handle, offset, len, lock);
        locked.map_err(|_| Status::LOCK_REFUSED)
    }

    /// Suite d'une liste, au format `class`, en `limit` octets au plus.
    pub fn list(
        &mut self,
        (id, owner): (u64, u64),
        class: u8,
        flags: u8,
        pattern: String,
        limit: usize,
    ) -> Result<Vec<u8>> {
        let open = self.get(id, owner)?;
        if !open.is_dir {
            return Err(Status::INVALID);
        }
        info::check_list_class(class)?;
        if pattern.len() > MAX_PATTERN {
            return Err(Status::NAME_INVALID);
        }
        let node = open.node;
        let refresh = open.listing.is_none() || flags & (RESTART | REOPEN) != 0;
        if refresh {
            let mut entries = self.folder.describe_entries(node)?;
            let own = self.folder.attributes(node, None)?;
            let up = self.folder.attributes(node, None)?;
            entries.splice(0..0, [(".".to_owned(), own), ("..".to_owned(), up)]);
            entries.retain(|(name, _)| matches(&pattern, name));
            if let Some(open) = self.opens.get_mut(&id) {
                open.listing = Some(Listing {
                    pattern,
                    entries,
                    next: 0,
                });
            }
        }
        let open = self.opens.get_mut(&id).ok_or(Status::FILE_CLOSED)?;
        let listing = open.listing.as_mut().ok_or(Status::INVALID)?;
        if listing.next >= listing.entries.len() {
            // Un nom précis absent n'est pas une liste finie.
            return Err(match refresh && listing.pattern != "*" {
                true => Status::NO_SUCH_FILE,
                false => Status::NO_MORE_FILES,
            });
        }
        let mut out = Output::default();
        let mut last = None;
        while let Some((name, attributes)) = listing.entries.get(listing.next) {
            let start = out.0.len().next_multiple_of(8);
            let entry = info::list_entry(class, name, attributes);
            if start + entry.len() > limit {
                break;
            }
            if let Some(last) = last {
                out.pad(8);
                out.set_u32(last, (start - last) as u32);
            }
            out.bytes(&entry);
            last = Some(start);
            listing.next += 1;
            if flags & SINGLE != 0 {
                break;
            }
        }
        match last {
            Some(_) => Ok(out.0),
            None => Err(Status::INFO_LENGTH_MISMATCH),
        }
    }

    pub fn file_info(&self, id: u64, owner: u64, class: u8) -> Result<Vec<u8>> {
        let open = self.get(id, owner)?;
        let attributes = self.describe(id, owner)?;
        let deleting = open.delete_on_close || self.deleting.contains(&open.node);
        let mut names = Vec::new();
        let mut node = open.node;
        while let Some((parent, name)) = self.folder.location(node) {
            names.push(name);
            node = parent;
        }
        names.reverse();
        let path = format!("\\{}", names.join("\\"));
        info::file(class, &attributes, deleting, open.access, &path)
    }

    pub fn volume_info(&self, class: u8) -> Result<Vec<u8>> {
        // La place libre est longue à obtenir, et le reste demandé sans cesse.
        let space = match class {
            3 | 7 => self.folder.space()?,
            _ => (0, 0),
        };
        let root = self.folder.attributes(ROOT, None)?;
        info::volume(class, space, &root, SHARE, self.is_read_only())
    }

    pub fn set_info(&mut self, id: u64, owner: u64, class: u8, data: Input) -> Result<()> {
        let open = self.get(id, owner)?;
        let (node, handle, access) = (open.node, open.handle, open.access);
        let need = |right| match access & right {
            0 => Err(Status::ACCESS_DENIED),
            _ => Ok(()),
        };
        match class {
            4 => {
                need(WRITE_ATTRIBUTES)?;
                let mut times = FileTimes::new();
                if let Some(created) = from_filetime(data.u64(0)?) {
                    times = with_created(times, created);
                }
                if let Some(accessed) = from_filetime(data.u64(8)?) {
                    times = times.set_accessed(accessed);
                }
                if let Some(modified) = from_filetime(data.u64(16)?) {
                    times = times.set_modified(modified);
                }
                Ok(self.folder.set_times(node, times)?)
            }
            10 | 65 => {
                need(DELETE)?;
                let len = data.u32(16)? as usize;
                let path = data.text(20, len)?;
                self.rename(node, &path, data.u8(0)? & 1 != 0)
            }
            13 | 64 => {
                need(DELETE)?;
                self.set_deletion(id, node, data.u8(0)? & 1 != 0)
            }
            20 | 19 => {
                need(WRITE)?;
                let size = data.u64(0)?;
                // Réserver de la place ne change pas la taille, sauf en dessous.
                if class == 20 || size < self.folder.attributes(node, handle)?.size {
                    self.folder.set_size(node, handle, size)?;
                }
                Ok(())
            }
            // Position, mode et longueur valide : propres au client.
            14 | 16 | 39 => Ok(()),
            _ => Err(Status::NOT_SUPPORTED),
        }
    }

    fn set_deletion(&mut self, id: u64, node: u64, delete: bool) -> Result<()> {
        if delete {
            let attributes = self.folder.attributes(node, None)?;
            if node == ROOT || !attributes.writable {
                return Err(Status::CANNOT_DELETE);
            }
            if attributes.is_dir && !self.folder.describe_entries(node)?.is_empty() {
                return Err(Status::NOT_EMPTY);
            }
        } else {
            self.deleting.remove(&node);
        }
        let open = self.opens.get_mut(&id).ok_or(Status::FILE_CLOSED)?;
        open.delete_on_close = delete;
        Ok(())
    }

    fn rename(&mut self, node: u64, path: &str, replace: bool) -> Result<()> {
        let mut held = Vec::new();
        let result = self.walk(path, &mut held).and_then(|target| {
            let (from, old) = self.folder.location(node).ok_or(Status::ACCESS_DENIED)?;
            let old = old.to_owned();
            let mut name = target.name;
            if let Some((id, _)) = target.found {
                self.folder.forget(id, 1);
                if id == node {
                    // Seule la casse change : garder celle qui est demandée.
                    let last = path.rsplit('\\').next().unwrap_or_default();
                    last.clone_into(&mut name);
                } else if self.opens.values().any(|open| open.node == id) {
                    return Err(Status::ACCESS_DENIED);
                }
            }
            let to = (target.parent, name.as_str());
            Ok(self.folder.rename((from, &old), to, !replace)?)
        });
        self.release(held);
        result
    }
}

impl Open {
    fn new(owner: u64, node: u64, attributes: &Attributes, access: u32, from: &Request) -> Self {
        Self {
            owner,
            node,
            is_dir: attributes.is_dir,
            access,
            share: from.share,
            handle: None,
            delete_on_close: from.options & DELETE_ON_CLOSE != 0,
            listing: None,
        }
    }
}

/// Traduit les droits génériques en droits sur un fichier.
fn expand(access: u32, writable: bool) -> u32 {
    const GENERIC: [(u32, u32); 4] = [
        (0x1000_0000, FULL_ACCESS),
        (0x2000_0000, 0x12_00A0),
        (0x4000_0000, 0x12_0116),
        (0x8000_0000, 0x12_0089),
    ];
    let mut rights = access & FULL_ACCESS;
    for (bit, meaning) in GENERIC {
        if access & bit != 0 {
            rights |= meaning;
        }
    }
    // Le maximum possible.
    if access & 0x0200_0000 != 0 {
        rights |= if writable { FULL_ACCESS } else { READ_ACCESS };
    }
    rights
}

#[cfg(windows)]
fn with_created(times: FileTimes, created: std::time::SystemTime) -> FileTimes {
    use std::os::windows::fs::FileTimesExt;
    times.set_created(created)
}

#[cfg(not(windows))]
fn with_created(times: FileTimes, _: std::time::SystemTime) -> FileTimes {
    times
}

/// Compare un nom à un modèle : `*` et `?`, et leurs variantes `<`, `>` et `"`
/// qui viennent de DOS.
pub fn matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.to_lowercase().chars().collect();
    // Longueurs du nom que le début du modèle peut couvrir.
    let mut covered = vec![false; name.len() + 1];
    covered[0] = true;
    for &wanted in &pattern {
        let mut next = vec![false; name.len() + 1];
        for at in 0..=name.len() {
            let after = at > 0 && covered[at - 1];
            let at_end = at == name.len() && covered[at];
            next[at] = match wanted {
                '*' | '<' => covered[at] || at > 0 && next[at - 1],
                '?' => after,
                '>' => after && name[at - 1] != '.' || at_end,
                '"' => after && name[at - 1] == '.' || at_end,
                letter => after && name[at - 1] == letter,
            };
        }
        covered = next;
    }
    pattern.is_empty() || covered[name.len()]
}
