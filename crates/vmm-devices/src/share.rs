//! Dossier de l'hôte partagé avec une VM.
//!
//! L'invité n'est pas digne de confiance : il ne doit rien atteindre hors du
//! dossier. Il désigne chaque fichier par un numéro et un nom simple, jamais par
//! un chemin. Le chemin reconstruit doit être identique au vrai chemin du fichier,
//! ce qui écarte les liens, les noms courts et les différences de casse.

use std::collections::HashMap;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::state::{self, Archive, Stored, stored};

/// Numéro du dossier partagé lui-même.
pub const ROOT: u64 = 1;
/// Bornent la mémoire de l'hôte qu'un invité peut consommer.
const MAX_NODES: usize = 4_000_000;
const MAX_HANDLES: usize = 16_384;

/// Code d'erreur de Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Errno(pub i32);

impl Errno {
    pub const NOT_PERMITTED: Self = Self(1);
    pub const NOT_FOUND: Self = Self(2);
    pub const IO: Self = Self(5);
    pub const BAD_HANDLE: Self = Self(9);
    pub const ACCESS: Self = Self(13);
    pub const BUSY: Self = Self(16);
    pub const EXISTS: Self = Self(17);
    pub const OTHER_DEVICE: Self = Self(18);
    pub const NOT_A_DIRECTORY: Self = Self(20);
    pub const IS_A_DIRECTORY: Self = Self(21);
    pub const INVALID: Self = Self(22);
    pub const TOO_MANY_FILES: Self = Self(23);
    pub const NO_SPACE: Self = Self(28);
    pub const READ_ONLY: Self = Self(30);
    pub const NAME_TOO_LONG: Self = Self(36);
    pub const UNKNOWN_REQUEST: Self = Self(38);
    pub const NOT_EMPTY: Self = Self(39);
}

impl From<io::Error> for Errno {
    fn from(error: io::Error) -> Self {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
            let code = error.raw_os_error().map(|code| code as u32);
            if matches!(code, Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)) {
                return Self::BUSY;
            }
        }
        match error.kind() {
            ErrorKind::NotFound => Self::NOT_FOUND,
            ErrorKind::PermissionDenied => Self::ACCESS,
            ErrorKind::AlreadyExists => Self::EXISTS,
            ErrorKind::CrossesDevices => Self::OTHER_DEVICE,
            ErrorKind::NotADirectory => Self::NOT_A_DIRECTORY,
            ErrorKind::IsADirectory => Self::IS_A_DIRECTORY,
            ErrorKind::InvalidInput | ErrorKind::InvalidFilename => Self::INVALID,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::NO_SPACE,
            ErrorKind::ReadOnlyFilesystem => Self::READ_ONLY,
            ErrorKind::DirectoryNotEmpty => Self::NOT_EMPTY,
            _ => Self::IO,
        }
    }
}

type Result<T> = std::result::Result<T, Errno>;

pub struct Attributes {
    /// Numéro stable d'un démarrage à l'autre, tiré du chemin.
    pub inode: u64,
    pub is_dir: bool,
    pub writable: bool,
    pub hidden: bool,
    pub size: u64,
    pub created: SystemTime,
    pub accessed: SystemTime,
    pub modified: SystemTime,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    Shared,
    Exclusive,
    Release,
}

#[derive(Clone, Default)]
pub struct Entry {
    pub inode: u64,
    pub is_dir: bool,
    pub name: String,
}
stored!(Entry {
    inode,
    is_dir,
    name
});

/// Fichier ou dossier que l'invité connaît.
#[derive(Default)]
struct Node {
    parent: u64,
    name: String,
    /// Références que l'invité n'a pas encore rendues.
    lookups: u64,
    /// Nœuds dont celui-ci est le parent.
    children: usize,
    /// Faux une fois supprimé, tant que l'invité le garde ouvert.
    linked: bool,
}
stored!(Node {
    parent,
    name,
    lookups,
    children,
    linked
});

enum Handle {
    File {
        node: u64,
        file: File,
        writable: bool,
    },
    Directory {
        node: u64,
        entries: Vec<Entry>,
    },
}

pub struct SharedFolder {
    root: PathBuf,
    read_only: bool,
    nodes: HashMap<u64, Node>,
    /// Nœud de chaque nom, dans son dossier.
    ids: HashMap<(u64, String), u64>,
    handles: HashMap<u64, Handle>,
    /// Prochain numéro de nœud ou de fichier ouvert ; jamais réutilisé.
    next: u64,
}

/// Les fichiers ouverts sont retrouvés par leur nom. L'invité reçoit une erreur
/// pour ceux qui ont disparu entre-temps.
impl Stored for SharedFolder {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        state.same(&self.read_only)?;
        self.nodes.store(state)?;
        self.next.store(state)?;
        // Numéros d'un fichier ouvert et de son nœud ; ouvert en écriture ?
        let mut files: Vec<((u64, u64), bool)> = Vec::new();
        let mut directories: Vec<((u64, u64), Vec<Entry>)> = Vec::new();
        for (&number, handle) in &self.handles {
            match handle {
                Handle::File { node, writable, .. } => files.push(((number, *node), *writable)),
                Handle::Directory { node, entries } => {
                    directories.push(((number, *node), entries.clone()));
                }
            }
        }
        files.store(state)?;
        directories.store(state)?;
        if !state.is_loading() {
            return Ok(());
        }
        let linked = self.nodes.iter().filter(|(_, node)| node.linked);
        self.ids = linked
            .map(|(&id, node)| ((node.parent, node.name.clone()), id))
            .collect();
        self.handles.clear();
        for ((number, node), writable) in files {
            let mut options = OpenOptions::new();
            options.read(true).write(writable);
            let opened = self.existing(node).map(|path| options.open(path));
            if let Ok(Ok(file)) = opened {
                let handle = Handle::File {
                    node,
                    file,
                    writable,
                };
                self.handles.insert(number, handle);
            }
        }
        for ((number, node), entries) in directories {
            let handle = Handle::Directory { node, entries };
            self.handles.insert(number, handle);
        }
        Ok(())
    }
}

impl SharedFolder {
    pub fn open(path: &Path, read_only: bool) -> io::Result<Self> {
        // Sous Windows, ce chemin commence par `\\?\` : les noms y sont pris tels
        // quels, sans limite de longueur.
        let root = fs::canonicalize(path)?;
        if !root.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        Ok(Self {
            root,
            read_only,
            nodes: HashMap::new(),
            ids: HashMap::new(),
            handles: HashMap::new(),
            next: ROOT + 1,
        })
    }

    /// Oublie tout ce que l'invité connaissait et ferme ses fichiers.
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.ids.clear();
        self.handles.clear();
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn check_writable(&self) -> Result<()> {
        match self.read_only {
            true => Err(Errno::READ_ONLY),
            false => Ok(()),
        }
    }

    /// Chemin d'un nœud, sans vérifier qu'il existe encore.
    fn path(&self, mut id: u64) -> Result<PathBuf> {
        let mut names = Vec::new();
        while id != ROOT {
            let node = self.nodes.get(&id).filter(|node| node.linked);
            let node = node.ok_or(Errno::NOT_FOUND)?;
            names.push(node.name.as_str());
            id = node.parent;
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev());
        Ok(path)
    }

    /// Chemin d'un nœud qui existe toujours, sans lien sur le trajet.
    fn existing(&self, id: u64) -> Result<PathBuf> {
        let path = self.path(id)?;
        check_exact(&path)?;
        Ok(path)
    }

    /// Chemin d'un nom, existant ou non, dans un dossier existant.
    fn child(&self, parent: u64, name: &str) -> Result<PathBuf> {
        check_name(name)?;
        Ok(self.existing(parent)?.join(name))
    }

    fn existing_child(&self, parent: u64, name: &str) -> Result<PathBuf> {
        // Un nom que Windows refuse ne peut désigner aucun fichier.
        check_name(name).map_err(|_| Errno::NOT_FOUND)?;
        let path = self.path(parent)?.join(name);
        check_exact(&path)?;
        Ok(path)
    }

    /// Compte une référence de l'invité vers ce nom.
    fn remember(&mut self, parent: u64, name: &str) -> Result<u64> {
        let key = (parent, name.to_owned());
        if let Some(&id) = self.ids.get(&key) {
            self.nodes.get_mut(&id).ok_or(Errno::IO)?.lookups += 1;
            return Ok(id);
        }
        if self.nodes.len() >= MAX_NODES {
            return Err(Errno::TOO_MANY_FILES);
        }
        let id = self.take_number();
        self.ids.insert(key, id);
        self.nodes.insert(
            id,
            Node {
                parent,
                name: name.to_owned(),
                lookups: 1,
                children: 0,
                linked: true,
            },
        );
        self.add_child(parent);
        Ok(id)
    }

    fn take_number(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    fn add_child(&mut self, parent: u64) {
        if let Some(parent) = self.nodes.get_mut(&parent) {
            parent.children += 1;
        }
    }

    fn remove_child(&mut self, parent: u64) {
        if let Some(node) = self.nodes.get_mut(&parent) {
            node.children -= 1;
            self.release_unused(parent);
        }
    }

    pub fn forget(&mut self, id: u64, count: u64) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.lookups = node.lookups.saturating_sub(count);
            self.release_unused(id);
        }
    }

    /// Libère ce nœud, puis ses parents, si plus rien ne s'en sert.
    fn release_unused(&mut self, mut id: u64) {
        while let Some(node) = self.nodes.get(&id) {
            if node.lookups > 0 || node.children > 0 {
                return;
            }
            let Some(node) = self.nodes.remove(&id) else {
                return;
            };
            if node.linked {
                self.ids.remove(&(node.parent, node.name));
            }
            id = node.parent;
            if let Some(parent) = self.nodes.get_mut(&id) {
                parent.children -= 1;
            }
        }
    }

    /// Ce nom ne désigne plus le nœud qu'il désignait.
    fn unlink(&mut self, parent: u64, name: &str) {
        if let Some(id) = self.ids.remove(&(parent, name.to_owned()))
            && let Some(node) = self.nodes.get_mut(&id)
        {
            node.linked = false;
        }
    }

    pub fn lookup(&mut self, parent: u64, name: &str) -> Result<(u64, Attributes)> {
        let path = self.existing_child(parent, name)?;
        let attributes = self.describe(&fs::symlink_metadata(&path)?, inode(&path));
        Ok((self.remember(parent, name)?, attributes))
    }

    /// Comme `lookup`, sans tenir compte de la casse, à la façon de Windows. Renvoie
    /// aussi le vrai nom.
    pub fn find(&mut self, parent: u64, name: &str) -> Result<(u64, String, Attributes)> {
        check_name(name).map_err(|_| Errno::NOT_FOUND)?;
        let folder = self.path(parent)?;
        let real = fs::canonicalize(folder.join(name))?;
        // Un lien ou un nom court mène à un autre nom, ou ailleurs.
        let found = real.file_name().and_then(|found| found.to_str());
        let found = found.filter(|found| found.to_lowercase() == name.to_lowercase());
        let found = found.ok_or(Errno::NOT_FOUND)?;
        if !same(&folder.join(found), &real) {
            return Err(Errno::NOT_FOUND);
        }
        let attributes = self.describe(&fs::symlink_metadata(&real)?, inode(&real));
        Ok((self.remember(parent, found)?, found.to_owned(), attributes))
    }

    /// Dossier et nom d'un nœud, sauf s'il a été supprimé.
    pub fn location(&self, id: u64) -> Option<(u64, &str)> {
        let node = self.nodes.get(&id).filter(|node| node.linked)?;
        Some((node.parent, &node.name))
    }

    /// Contenu d'un dossier, décrit d'un seul coup.
    pub fn describe_entries(&self, id: u64) -> Result<Vec<(String, Attributes)>> {
        let mut entries = Vec::new();
        for (entry, _, name) in visible(&self.existing(id)?)? {
            // Un fichier supprimé entre-temps n'y est plus.
            if let Ok(metadata) = entry.metadata() {
                let attributes = self.describe(&metadata, inode(&entry.path()));
                entries.push((name, attributes));
            }
        }
        Ok(entries)
    }

    /// Verrouille ou libère une partie d'un fichier ouvert, sans attendre.
    pub fn lock(&self, handle: u64, offset: u64, len: u64, lock: Lock) -> Result<()> {
        Ok(lock_range(self.file(handle)?, offset, len, lock)?)
    }

    fn describe(&self, metadata: &Metadata, inode: u64) -> Attributes {
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        // Sous Windows, un dossier « en lecture seule » accepte des fichiers.
        let locked = metadata.is_file() && metadata.permissions().readonly();
        Attributes {
            inode,
            is_dir: metadata.is_dir(),
            writable: !self.read_only && !locked,
            hidden: is_hidden(metadata),
            size: if metadata.is_dir() { 0 } else { metadata.len() },
            created: metadata.created().unwrap_or(modified),
            accessed: metadata.accessed().unwrap_or(modified),
            modified,
        }
    }

    pub fn attributes(&self, id: u64, handle: Option<u64>) -> Result<Attributes> {
        let open = match handle {
            Some(handle) => Some(self.file(handle)?),
            None => None,
        };
        if open.is_none() {
            let found = self.existing(id).and_then(|path| {
                let metadata = fs::symlink_metadata(&path)?;
                Ok(self.describe(&metadata, inode(&path)))
            });
            if found.is_ok() || id == ROOT {
                return found;
            }
        }
        // Un fichier supprimé vit encore tant qu'il est ouvert.
        let open = open.or_else(|| self.open_files(id).next().map(|(file, _)| file));
        let metadata = open.ok_or(Errno::NOT_FOUND)?.metadata()?;
        let number = self.path(id).map_or(id, |path| inode(&path));
        Ok(self.describe(&metadata, number))
    }

    /// Fichiers ouverts sur ce nœud, et s'ils le sont en écriture.
    fn open_files(&self, id: u64) -> impl Iterator<Item = (&File, bool)> {
        self.handles
            .values()
            .filter_map(move |handle| match handle {
                Handle::File {
                    node,
                    file,
                    writable,
                } if *node == id => Some((file, *writable)),
                _ => None,
            })
    }

    fn file(&self, handle: u64) -> Result<&File> {
        match self.handles.get(&handle) {
            Some(Handle::File { file, .. }) => Ok(file),
            _ => Err(Errno::BAD_HANDLE),
        }
    }

    fn add_handle(&mut self, handle: Handle) -> Result<u64> {
        if self.handles.len() >= MAX_HANDLES {
            return Err(Errno::TOO_MANY_FILES);
        }
        let number = self.take_number();
        self.handles.insert(number, handle);
        Ok(number)
    }

    pub fn open_file(&mut self, id: u64, writable: bool, truncate: bool) -> Result<u64> {
        if writable || truncate {
            self.check_writable()?;
        }
        let path = self.existing(id)?;
        let writable = writable || truncate;
        let file = OpenOptions::new()
            .read(true)
            .write(writable)
            .truncate(truncate)
            .open(path)?;
        self.add_handle(Handle::File {
            node: id,
            file,
            writable,
        })
    }

    /// Crée un fichier et l'ouvre ; échoue si le nom est pris, même par un
    /// fichier que l'invité ne voit pas.
    pub fn create_file(&mut self, parent: u64, name: &str) -> Result<(u64, Attributes, u64)> {
        self.check_writable()?;
        let path = self.child(parent, name)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        let attributes = self.describe(&file.metadata()?, inode(&path));
        let node = self.remember(parent, name)?;
        let handle = self.add_handle(Handle::File {
            node,
            file,
            writable: true,
        });
        if handle.is_err() {
            self.forget(node, 1);
        }
        Ok((node, attributes, handle?))
    }

    pub fn close(&mut self, handle: u64) {
        self.handles.remove(&handle);
    }

    /// Lit jusqu'à `len` octets ; moins à la fin du fichier.
    pub fn read(&self, handle: u64, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut file = self.file(handle)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut data = Vec::with_capacity(len);
        file.take(len as u64).read_to_end(&mut data)?;
        Ok(data)
    }

    pub fn write(&self, handle: u64, offset: u64, data: &[u8]) -> Result<()> {
        self.check_writable()?;
        let mut file = self.file(handle)?;
        file.seek(SeekFrom::Start(offset))?;
        Ok(file.write_all(data)?)
    }

    pub fn sync(&self, handle: u64) -> Result<()> {
        let file = self.file(handle)?;
        // Windows refuse de synchroniser un fichier ouvert en lecture.
        match self.read_only {
            true => Ok(()),
            false => match file.sync_all() {
                Err(e) if e.kind() == ErrorKind::PermissionDenied => Ok(()),
                result => Ok(result?),
            },
        }
    }

    pub fn set_size(&mut self, id: u64, handle: Option<u64>, size: u64) -> Result<()> {
        self.check_writable()?;
        if let Some(handle) = handle {
            return Ok(self.file(handle)?.set_len(size)?);
        }
        let path = self.existing(id)?;
        Ok(OpenOptions::new().write(true).open(path)?.set_len(size)?)
    }

    pub fn set_times(&mut self, id: u64, times: FileTimes) -> Result<()> {
        self.check_writable()?;
        // En fermant un fichier modifié, Windows écraserait une date fixée
        // autrement que par ce même fichier ouvert.
        let mut done = false;
        for (file, _) in self.open_files(id).filter(|&(_, writable)| writable) {
            file.set_times(times)?;
            done = true;
        }
        if !done {
            open_for_times(&self.existing(id)?)?.set_times(times)?;
        }
        Ok(())
    }

    /// Changement que Windows ne sait pas représenter : accepté sans effet.
    pub fn ignore_change(&self) -> Result<()> {
        self.check_writable()
    }

    pub fn create_directory(&mut self, parent: u64, name: &str) -> Result<(u64, Attributes)> {
        self.check_writable()?;
        fs::create_dir(self.child(parent, name)?)?;
        self.lookup(parent, name)
    }

    pub fn remove_file(&mut self, parent: u64, name: &str) -> Result<()> {
        self.check_writable()?;
        fs::remove_file(self.existing_child(parent, name)?)?;
        self.unlink(parent, name);
        Ok(())
    }

    pub fn remove_directory(&mut self, parent: u64, name: &str) -> Result<()> {
        self.check_writable()?;
        fs::remove_dir(self.existing_child(parent, name)?)?;
        self.unlink(parent, name);
        Ok(())
    }

    pub fn rename(
        &mut self,
        (parent, name): (u64, &str),
        (new_parent, new_name): (u64, &str),
        keep_existing: bool,
    ) -> Result<()> {
        self.check_writable()?;
        let from = self.existing_child(parent, name)?;
        let to = self.child(new_parent, new_name)?;
        if from == to {
            return Ok(());
        }
        if fs::symlink_metadata(&to).is_ok() {
            // Ne remplace jamais un fichier que l'invité ne voit pas : lien, ou
            // nom qui ne diffère que par la casse.
            let real = fs::canonicalize(&to).map_err(|_| Errno::EXISTS)?;
            let only_case_changes = same(&real, &from);
            if !only_case_changes && (keep_existing || !same(&real, &to)) {
                return Err(Errno::EXISTS);
            }
        }
        fs::rename(from, to)?;

        self.unlink(new_parent, new_name);
        if let Some(id) = self.ids.remove(&(parent, name.to_owned())) {
            self.ids.insert((new_parent, new_name.to_owned()), id);
            if let Some(node) = self.nodes.get_mut(&id) {
                node.parent = new_parent;
                node.name = new_name.to_owned();
            }
            self.add_child(new_parent);
            self.remove_child(parent);
        }
        Ok(())
    }

    pub fn open_directory(&mut self, id: u64) -> Result<u64> {
        if !fs::symlink_metadata(self.existing(id)?)?.is_dir() {
            return Err(Errno::NOT_A_DIRECTORY);
        }
        self.add_handle(Handle::Directory {
            node: id,
            entries: Vec::new(),
        })
    }

    /// Contenu d'un dossier ouvert, relu si `refresh`.
    pub fn entries(&mut self, handle: u64, refresh: bool) -> Result<&[Entry]> {
        let node = match self.handles.get(&handle) {
            Some(Handle::Directory { node, .. }) => *node,
            _ => return Err(Errno::BAD_HANDLE),
        };
        let fresh = match refresh {
            true => Some(list(&self.existing(node)?)?),
            false => None,
        };
        match self.handles.get_mut(&handle) {
            Some(Handle::Directory { entries, .. }) => {
                if let Some(fresh) = fresh {
                    *entries = fresh;
                }
                Ok(entries)
            }
            _ => Err(Errno::BAD_HANDLE),
        }
    }

    /// Taille du volume et place libre, en octets.
    pub fn space(&self) -> Result<(u64, u64)> {
        Ok(volume_space(&self.root)?)
    }
}

fn list(directory: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for name in [".", ".."] {
        entries.push(Entry {
            inode: inode(directory),
            is_dir: true,
            name: name.into(),
        });
    }
    for (entry, kind, name) in visible(directory)? {
        entries.push(Entry {
            inode: inode(&entry.path()),
            is_dir: kind.is_dir(),
            name,
        });
    }
    Ok(entries)
}

/// Ce que `lookup` accepterait dans ce dossier.
fn visible(directory: &Path) -> io::Result<Vec<(fs::DirEntry, fs::FileType, String)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string())
            && !kind.is_symlink()
            && check_name(&name).is_ok()
        {
            entries.push((entry, kind, name));
        }
    }
    Ok(entries)
}

/// Vérifie que ce chemin existe et ne passe par aucun lien ni autre nom.
fn check_exact(path: &Path) -> Result<()> {
    match same(&fs::canonicalize(path)?, path) {
        true => Ok(()),
        false => Err(Errno::NOT_FOUND),
    }
}

/// Mêmes chemins, au caractère près.
fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str() == b.as_os_str()
}

/// Refuse tout ce qui n'est pas un simple nom de fichier pour Windows : chemins,
/// flux cachés (`a:b`), périphériques (`NUL`) et noms qu'il modifierait.
fn check_name(name: &str) -> Result<()> {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| n.chars().count() == 1 && n.contains(|c| "0123456789¹²³".contains(c)));
    let forbidden = |c: char| c < ' ' || "<>:\"/\\|?*".contains(c);
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.contains(forbidden)
        || port
        || DEVICES.contains(&stem.as_str())
    {
        return Err(Errno::INVALID);
    }
    match name.encode_utf16().count() {
        0..=255 => Ok(()),
        _ => Err(Errno::NAME_TOO_LONG),
    }
}

/// Numéro d'inode tiré du chemin (FNV-1a).
fn inode(path: &Path) -> u64 {
    let bytes = path.as_os_str().as_encoded_bytes();
    let hash = bytes.iter().fold(0xCBF2_9CE4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01B3)
    });
    // Zéro voudrait dire « pas d'inode ».
    u64::max(hash, 1)
}

#[cfg(windows)]
fn open_for_times(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
    };
    OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        // Nécessaire pour ouvrir un dossier.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

#[cfg(not(windows))]
fn open_for_times(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(windows)]
fn is_hidden(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
    metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(windows))]
fn is_hidden(_: &Metadata) -> bool {
    false
}

#[cfg(windows)]
fn lock_range(file: &File, offset: u64, len: u64, lock: Lock) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let mut place = OVERLAPPED::default();
    place.Anonymous.Anonymous.Offset = offset as u32;
    place.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    let (low, high) = (len as u32, (len >> 32) as u32);
    let flags = match lock {
        Lock::Exclusive => LOCKFILE_FAIL_IMMEDIATELY | LOCKFILE_EXCLUSIVE_LOCK,
        _ => LOCKFILE_FAIL_IMMEDIATELY,
    };
    let handle = file.as_raw_handle();
    // SAFETY: le fichier reste ouvert et `place` valide pendant l'appel, qui
    // n'attend rien : il est fini au retour.
    let done = unsafe {
        match lock {
            Lock::Release => UnlockFileEx(handle, 0, low, high, &mut place),
            _ => LockFileEx(handle, flags, 0, low, high, &mut place),
        }
    };
    match done {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(not(windows))]
fn lock_range(_: &File, _: u64, _: u64, _: Lock) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn volume_space(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut total) = (0, 0);
    // SAFETY: `path` se termine par un zéro, et les deux résultats sont valides
    // pendant l'appel.
    let done =
        unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, core::ptr::null_mut()) };
    match done {
        0 => Err(io::Error::last_os_error()),
        _ => Ok((total, free)),
    }
}

#[cfg(not(windows))]
fn volume_space(_: &Path) -> io::Result<(u64, u64)> {
    Err(ErrorKind::Unsupported.into())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub struct TempFolder(pub PathBuf);

    impl TempFolder {
        pub fn new(name: &str) -> Self {
            let name = format!("vmstudio-{}-partage-{name}", std::process::id());
            let folder = crate::tests::temp_dir().join(name);
            fs::create_dir_all(folder.join("partage")).unwrap();
            fs::write(folder.join("secret"), "secret").unwrap();
            Self(folder)
        }

        pub fn shared(&self) -> PathBuf {
            self.0.join("partage")
        }

        pub fn open(&self) -> SharedFolder {
            SharedFolder::open(&self.shared(), false).unwrap()
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(folder: &mut SharedFolder, id: u64) -> Vec<String> {
        let handle = folder.open_directory(id).unwrap();
        let entries = folder.entries(handle, true).unwrap();
        let mut names: Vec<_> = entries[2..].iter().map(|e| e.name.clone()).collect();
        names.sort();
        folder.close(handle);
        names
    }

    #[test]
    fn names_never_leave_the_folder() {
        let temp = TempFolder::new("noms");
        let mut folder = temp.open();
        for name in [
            "",
            ".",
            "..",
            "..\\secret",
            "../secret",
            "a\\b",
            "C:",
            "a:flux",
            "NUL",
            "con.txt",
            "Com1 .x",
            "lpt²",
            "a.",
            "a ",
            "a*",
            "a\0b",
            "a\n",
        ] {
            let found = folder.lookup(ROOT, name).err();
            assert_eq!(found, Some(Errno::NOT_FOUND), "{name:?}");
            let created = folder.create_file(ROOT, name).err();
            assert_eq!(created, Some(Errno::INVALID), "{name:?}");
            assert!(folder.create_directory(ROOT, name).is_err(), "{name:?}");
        }
        let long = "é".repeat(256);
        let created = folder.create_file(ROOT, &long).err();
        assert_eq!(created, Some(Errno::NAME_TOO_LONG));
        for name in ["common", "console.log", ".git", "COM10", "été 日本"] {
            folder.create_file(ROOT, name).map(|_| ()).unwrap();
        }
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 2);
        assert_eq!(names(&mut folder, ROOT).len(), 5);
    }

    #[cfg(windows)]
    #[test]
    fn links_are_invisible_and_never_followed() {
        let temp = TempFolder::new("liens");
        let mut folder = temp.open();
        let (sub, _) = folder.create_directory(ROOT, "sous-dossier").unwrap();
        let (file, _, handle) = folder.create_file(sub, "secret").unwrap();
        folder.close(handle);

        // Une jonction, elle, ne demande aucun droit.
        let junction = |link: &Path| {
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/j"])
                .args([link, &temp.0])
                .output();
            assert!(made.unwrap().status.success());
        };
        junction(&temp.shared().join("lien"));
        assert_eq!(names(&mut folder, ROOT), ["sous-dossier"]);
        assert!(folder.lookup(ROOT, "lien").is_err());
        assert!(folder.remove_directory(ROOT, "lien").is_err());
        let replaced = folder.rename((ROOT, "sous-dossier"), (ROOT, "lien"), false);
        assert_eq!(replaced, Err(Errno::EXISTS));

        // Un dossier déjà connu de l'invité, remplacé sur l'hôte par un lien.
        fs::remove_dir_all(temp.shared().join("sous-dossier")).unwrap();
        junction(&temp.shared().join("sous-dossier"));
        assert!(folder.open_file(file, false, false).is_err());
        assert!(folder.open_file(file, true, true).is_err());
        assert!(folder.set_size(file, None, 0).is_err());
        assert!(folder.create_file(sub, "nouveau").is_err());
        assert!(folder.remove_file(sub, "secret").is_err());
        assert!(folder.open_directory(sub).is_err());
        assert_eq!(fs::read(temp.0.join("secret")).unwrap(), b"secret");
    }

    #[cfg(windows)]
    #[test]
    fn case_variants_never_overwrite_each_other() {
        let temp = TempFolder::new("casse");
        let mut folder = temp.open();
        fs::write(temp.shared().join("Lisez-moi"), "texte").unwrap();
        fs::write(temp.shared().join("autre"), "autre").unwrap();
        assert!(folder.lookup(ROOT, "Lisez-moi").is_ok());
        assert_eq!(
            folder.lookup(ROOT, "lisez-moi").err(),
            Some(Errno::NOT_FOUND)
        );
        let created = folder.create_file(ROOT, "lisez-moi").err();
        assert_eq!(created, Some(Errno::EXISTS));
        let replaced = folder.rename((ROOT, "autre"), (ROOT, "lisez-moi"), false);
        assert_eq!(replaced, Err(Errno::EXISTS));
        // Changer la casse d'un nom reste possible.
        folder
            .rename((ROOT, "Lisez-moi"), (ROOT, "LISEZ-MOI"), true)
            .unwrap();
        assert_eq!(names(&mut folder, ROOT), ["LISEZ-MOI", "autre"]);
        assert_eq!(fs::read(temp.shared().join("LISEZ-MOI")).unwrap(), b"texte");
    }

    #[test]
    fn read_only_folders_never_change() {
        let temp = TempFolder::new("lecture-seule");
        fs::write(temp.shared().join("a"), "a").unwrap();
        let mut folder = SharedFolder::open(&temp.shared(), true).unwrap();
        let (id, attributes) = folder.lookup(ROOT, "a").unwrap();
        assert!(!attributes.writable);
        let handle = folder.open_file(id, false, false).unwrap();
        assert_eq!(folder.read(handle, 0, 10).unwrap(), b"a");
        let refused = Some(Errno::READ_ONLY);
        assert_eq!(folder.write(handle, 0, b"b").err(), refused);
        assert_eq!(folder.open_file(id, true, false).err(), refused);
        assert_eq!(folder.open_file(id, false, true).err(), refused);
        assert_eq!(folder.set_size(id, Some(handle), 0).err(), refused);
        assert_eq!(folder.set_times(id, FileTimes::new()).err(), refused);
        assert_eq!(folder.create_file(ROOT, "b").err(), refused);
        assert_eq!(folder.create_directory(ROOT, "b").err(), refused);
        assert_eq!(folder.remove_file(ROOT, "a").err(), refused);
        assert_eq!(folder.remove_directory(ROOT, "a").err(), refused);
        let renamed = folder.rename((ROOT, "a"), (ROOT, "b"), false);
        assert_eq!(renamed.err(), refused);
        assert_eq!(fs::read(temp.shared().join("a")).unwrap(), b"a");
    }

    #[test]
    fn open_files_survive_renames_and_deletion() {
        let temp = TempFolder::new("ouverts");
        let mut folder = temp.open();
        let (one, _) = folder.create_directory(ROOT, "un").unwrap();
        let (two, _) = folder.create_directory(ROOT, "deux").unwrap();
        let (file, _, handle) = folder.create_file(one, "a").unwrap();
        folder.write(handle, 0, b"bonjour").unwrap();

        // Un dossier ne peut pas se retrouver à l'intérieur de lui-même.
        assert!(folder.rename((ROOT, "un"), (one, "boucle"), false).is_err());
        folder.rename((one, "a"), (two, "b"), false).unwrap();
        assert_eq!(folder.attributes(file, None).unwrap().size, 7);
        assert_eq!(fs::read(temp.shared().join("deux/b")).unwrap(), b"bonjour");

        folder.remove_file(two, "b").unwrap();
        folder.remove_directory(ROOT, "deux").unwrap();
        folder.write(handle, 7, b" !").unwrap();
        assert_eq!(folder.read(handle, 0, 100).unwrap(), b"bonjour !");
        assert_eq!(folder.attributes(file, None).unwrap().size, 9);
        folder.close(handle);
        assert!(folder.attributes(file, None).is_err());

        // Le même nom désigne ensuite un autre fichier.
        let (again, _) = folder.create_directory(ROOT, "deux").unwrap();
        assert_ne!(again, two);
        for id in [one, two, again, file] {
            folder.forget(id, 1);
        }
        assert!(folder.nodes.is_empty() && folder.ids.is_empty());
    }

    #[test]
    fn a_parent_outlives_its_children() {
        let temp = TempFolder::new("parents");
        let mut folder = temp.open();
        let (one, _) = folder.create_directory(ROOT, "un").unwrap();
        let (two, _) = folder.create_directory(one, "deux").unwrap();
        folder.forget(one, 1);
        assert!(folder.attributes(two, None).is_ok());
        // Plus de références rendues que reçues.
        folder.forget(two, u64::MAX);
        folder.forget(two, 1);
        folder.forget(ROOT, 5);
        assert!(folder.nodes.is_empty() && folder.ids.is_empty());
        assert!(folder.attributes(ROOT, None).unwrap().is_dir);
    }
}
