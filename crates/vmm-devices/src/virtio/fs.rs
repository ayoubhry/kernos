//! VirtIO-FS : dossier partagé avec l'hôte, par le protocole FUSE.
//!
//! Ce module ne fait que traduire les requêtes ; [`SharedFolder`] décide de ce
//! que l'invité a le droit d'atteindre.

use std::fs::FileTimes;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vm_memory::{Bytes, GuestMemoryMmap};

use super::VirtioDevice;
use super::queue::{Chain, Segment};
use crate::share::{Attributes, Errno, SharedFolder};
use crate::state::{self, Archive, Stored};

/// Nom sous lequel l'invité monte le dossier.
pub const SHARE_TAG: &str = "partage";

const REQUEST_HEADER_LEN: usize = 40;
const REPLY_HEADER_LEN: usize = 16;
/// Plus grande lecture ou écriture en une requête.
const MAX_TRANSFER: u32 = 512 * 1024;
const PAGE_SIZE: u32 = 4096;
/// Place des en-têtes et des noms, en plus des données.
const MAX_REQUEST: usize = MAX_TRANSFER as usize + 16 * 1024;

const VERSION: u32 = 7;
/// Version qui a introduit VirtIO-FS ; les noyaux plus récents s'y adaptent.
const MINOR_VERSION: u32 = 31;

const INIT_ASYNC_READ: u32 = 1 << 0;
const INIT_ATOMIC_TRUNCATE: u32 = 1 << 3;
const INIT_BIG_WRITES: u32 = 1 << 5;
/// Oublie les données gardées en mémoire quand un fichier change sur l'hôte.
const INIT_AUTO_INVALIDATE: u32 = 1 << 12;
const INIT_MAX_PAGES: u32 = 1 << 22;

/// Durée pendant laquelle l'invité peut se fier à une réponse, en secondes. Au
/// delà, il voit ce qui a changé sur l'hôte.
const VALIDITY: u64 = 1;

const OPEN_WRITE_ONLY: u32 = 0o1;
const OPEN_READ_WRITE: u32 = 0o2;
const OPEN_EXCLUSIVE: u32 = 0o200;
const OPEN_TRUNCATE: u32 = 0o1000;

const TYPE_MASK: u32 = 0o170_000;
const TYPE_DIRECTORY: u32 = 0o040_000;
const TYPE_FILE: u32 = 0o100_000;

mod opcode {
    pub const LOOKUP: u32 = 1;
    pub const FORGET: u32 = 2;
    pub const GETATTR: u32 = 3;
    pub const SETATTR: u32 = 4;
    pub const SYMLINK: u32 = 6;
    pub const MKNOD: u32 = 8;
    pub const MKDIR: u32 = 9;
    pub const UNLINK: u32 = 10;
    pub const RMDIR: u32 = 11;
    pub const RENAME: u32 = 12;
    pub const LINK: u32 = 13;
    pub const OPEN: u32 = 14;
    pub const READ: u32 = 15;
    pub const WRITE: u32 = 16;
    pub const STATFS: u32 = 17;
    pub const RELEASE: u32 = 18;
    pub const FSYNC: u32 = 20;
    pub const FLUSH: u32 = 25;
    pub const INIT: u32 = 26;
    pub const OPENDIR: u32 = 27;
    pub const READDIR: u32 = 28;
    pub const RELEASEDIR: u32 = 29;
    pub const FSYNCDIR: u32 = 30;
    pub const CREATE: u32 = 35;
    pub const DESTROY: u32 = 38;
    pub const BATCH_FORGET: u32 = 42;
    pub const RENAME2: u32 = 45;
}

pub struct Fs(SharedFolder);

impl Fs {
    pub fn new(folder: SharedFolder) -> Self {
        Self(folder)
    }

    /// Réponse complète à une requête, si elle en attend une. `room` est la place
    /// que l'invité lui réserve.
    fn answer(&mut self, request: &[u8], room: usize) -> Option<Vec<u8>> {
        let mut input = Input(request);
        let header = Header::read(&mut input).ok()?;
        match header.opcode {
            opcode::FORGET => {
                if let Ok(count) = input.u64() {
                    self.0.forget(header.node, count);
                }
                return None;
            }
            opcode::BATCH_FORGET => {
                let _ = input.skip(8);
                while let (Ok(node), Ok(count)) = (input.u64(), input.u64()) {
                    self.0.forget(node, count);
                }
                return None;
            }
            _ => {}
        }
        let room = room.checked_sub(REPLY_HEADER_LEN)?;
        let mut result = self.execute(&header, input, room);
        if result.as_ref().is_ok_and(|body| body.0.len() > room) {
            result = Err(Errno::IO);
        }
        let (error, body) = match result {
            Ok(body) => (0, body.0),
            Err(Errno(code)) => (-code, Vec::new()),
        };
        let mut reply = Output::default();
        reply.u32((REPLY_HEADER_LEN + body.len()) as u32);
        reply.u32(error as u32);
        reply.u64(header.unique);
        reply.0.extend(body);
        Some(reply.0)
    }

    fn execute(&mut self, header: &Header, mut input: Input, room: usize) -> Result<Output, Errno> {
        let folder = &mut self.0;
        let node = header.node;
        let mut output = Output::default();
        match header.opcode {
            opcode::INIT => return self.init(input),
            opcode::DESTROY => folder.reset(),
            opcode::LOOKUP => {
                let (id, attributes) = folder.lookup(node, input.name()?)?;
                output.entry(id, &attributes, header);
            }
            opcode::GETATTR => {
                const WITH_HANDLE: u32 = 1;
                let flags = input.u32()?;
                input.skip(4)?;
                let handle = input.u64()?;
                let handle = (flags & WITH_HANDLE != 0).then_some(handle);
                output.attributes(&folder.attributes(node, handle)?, header);
            }
            opcode::SETATTR => {
                let handle = set_attributes(folder, node, &mut input)?;
                output.attributes(&folder.attributes(node, handle)?, header);
            }
            // Rien de tout cela n'a d'équivalent sûr sous Windows : un lien
            // pourrait mener hors du dossier.
            opcode::SYMLINK | opcode::LINK => return Err(Errno::NOT_PERMITTED),
            opcode::MKNOD => {
                let mode = input.u32()?;
                input.skip(12)?;
                if !matches!(mode & TYPE_MASK, 0 | TYPE_FILE) {
                    return Err(Errno::NOT_PERMITTED);
                }
                let (id, attributes, handle) = folder.create_file(node, input.name()?)?;
                folder.close(handle);
                output.entry(id, &attributes, header);
            }
            opcode::MKDIR => {
                input.skip(8)?;
                let (id, attributes) = folder.create_directory(node, input.name()?)?;
                output.entry(id, &attributes, header);
            }
            opcode::UNLINK => folder.remove_file(node, input.name()?)?,
            opcode::RMDIR => folder.remove_directory(node, input.name()?)?,
            opcode::RENAME | opcode::RENAME2 => {
                const NO_REPLACE: u32 = 1;
                let new_parent = input.u64()?;
                let mut flags = 0;
                if header.opcode == opcode::RENAME2 {
                    flags = input.u32()?;
                    input.skip(4)?;
                }
                if flags & !NO_REPLACE != 0 {
                    return Err(Errno::INVALID);
                }
                let from = (node, input.name()?);
                let to = (new_parent, input.name()?);
                folder.rename(from, to, flags & NO_REPLACE != 0)?;
            }
            opcode::OPEN => {
                let flags = input.u32()?;
                output.open(folder.open_file(node, is_write(flags), flags & OPEN_TRUNCATE != 0)?);
            }
            opcode::CREATE => {
                let flags = input.u32()?;
                input.skip(12)?;
                let name = input.name()?;
                let (id, attributes, handle) = match folder.lookup(node, name) {
                    Ok((id, _)) => {
                        let truncate = flags & OPEN_TRUNCATE != 0;
                        let opened = match flags & OPEN_EXCLUSIVE {
                            0 => folder.open_file(id, is_write(flags), truncate),
                            _ => Err(Errno::EXISTS),
                        };
                        let opened = opened
                            .and_then(|handle| Ok((folder.attributes(id, Some(handle))?, handle)));
                        if opened.is_err() {
                            // L'invité n'aura pas la référence prise par `lookup`.
                            folder.forget(id, 1);
                        }
                        let (attributes, handle) = opened?;
                        (id, attributes, handle)
                    }
                    Err(_) => folder.create_file(node, name)?,
                };
                output.entry(id, &attributes, header);
                output.open(handle);
            }
            opcode::READ => {
                let (handle, offset, size) = (input.u64()?, input.u64()?, input.u32()?);
                let len = (size.min(MAX_TRANSFER) as usize).min(room);
                output.0 = folder.read(handle, offset, len)?;
            }
            opcode::WRITE => {
                let (handle, offset, size) = (input.u64()?, input.u64()?, input.u32()?);
                input.skip(20)?;
                folder.write(handle, offset, input.take(size as usize)?)?;
                output.u32(size);
                output.u32(0);
            }
            opcode::STATFS => {
                const NAME_MAX: u32 = 255;
                let (total, free) = folder.space()?;
                let block = u64::from(PAGE_SIZE);
                for value in [total / block, free / block, free / block, 0, 0] {
                    output.u64(value);
                }
                for value in [PAGE_SIZE, NAME_MAX, PAGE_SIZE] {
                    output.u32(value);
                }
                output.0.resize(80, 0);
            }
            opcode::RELEASE | opcode::RELEASEDIR => folder.close(input.u64()?),
            opcode::FSYNC => folder.sync(input.u64()?)?,
            // Chaque écriture est déjà passée à Windows.
            opcode::FLUSH | opcode::FSYNCDIR => {}
            opcode::OPENDIR => output.open(folder.open_directory(node)?),
            opcode::READDIR => {
                let (handle, offset, size) = (input.u64()?, input.u64()?, input.u32()?);
                let room = room.min(size as usize);
                let entries = folder.entries(handle, offset == 0)?;
                let start = usize::try_from(offset).unwrap_or(usize::MAX);
                for (index, entry) in entries.iter().enumerate().skip(start) {
                    let len = (24 + entry.name.len()).next_multiple_of(8);
                    if output.0.len() + len > room {
                        break;
                    }
                    output.u64(entry.inode);
                    // Position de l'entrée suivante.
                    output.u64(index as u64 + 1);
                    output.u32(entry.name.len() as u32);
                    output.u32(file_type(entry.is_dir) >> 12);
                    output.0.extend(entry.name.as_bytes());
                    output.0.resize(output.0.len().next_multiple_of(8), 0);
                }
            }
            _ => return Err(Errno::UNKNOWN_REQUEST),
        }
        Ok(output)
    }

    fn init(&mut self, mut input: Input) -> Result<Output, Errno> {
        const WANTED: u32 = INIT_ASYNC_READ
            | INIT_ATOMIC_TRUNCATE
            | INIT_BIG_WRITES
            | INIT_AUTO_INVALIDATE
            | INIT_MAX_PAGES;
        let (major, minor) = (input.u32()?, input.u32()?);
        if major < VERSION || (major == VERSION && minor < MINOR_VERSION) {
            return Err(Errno(71)); // EPROTO
        }
        // Le firmware a pu s'en servir avant le système.
        self.0.reset();
        let mut output = Output::default();
        output.u32(VERSION);
        output.u32(MINOR_VERSION);
        if major == VERSION {
            let (readahead, offered) = (input.u32()?, input.u32()?);
            output.u32(readahead);
            output.u32(offered & WANTED);
            output.u32(0); // requêtes simultanées : valeurs de l'invité
            output.u32(MAX_TRANSFER);
            output.u32(100); // précision des dates de NTFS, en nanosecondes
            output.u32(MAX_TRANSFER / PAGE_SIZE);
        }
        output.0.resize(64, 0);
        Ok(output)
    }
}

/// Applique une requête `SETATTR` et renvoie le fichier ouvert qu'elle désigne.
fn set_attributes(
    folder: &mut SharedFolder,
    node: u64,
    input: &mut Input,
) -> Result<Option<u64>, Errno> {
    const SIZE: u32 = 1 << 3;
    const ACCESSED: u32 = 1 << 4;
    const MODIFIED: u32 = 1 << 5;
    const HANDLE: u32 = 1 << 6;
    const ACCESSED_NOW: u32 = 1 << 7;
    const MODIFIED_NOW: u32 = 1 << 8;

    let valid = input.u32()?;
    input.skip(4)?;
    let handle = input.u64()?;
    let handle = (valid & HANDLE != 0).then_some(handle);
    let size = input.u64()?;
    input.skip(8)?;
    let seconds = [input.u64()?, input.u64()?];
    input.skip(8)?;
    let nanoseconds = [input.u32()?, input.u32()?];

    // Droits et propriétaire : Windows n'en a pas l'équivalent.
    folder.ignore_change()?;
    if valid & SIZE != 0 {
        folder.set_size(node, handle, size)?;
    }
    let time = |i: usize, given: u32, now: u32| match valid {
        _ if valid & now != 0 => Ok(Some(SystemTime::now())),
        _ if valid & given != 0 => time_from_guest(seconds[i], nanoseconds[i]).map(Some),
        _ => Ok(None),
    };
    let accessed = time(0, ACCESSED, ACCESSED_NOW)?;
    let modified = time(1, MODIFIED, MODIFIED_NOW)?;
    if accessed.is_some() || modified.is_some() {
        let mut times = FileTimes::new();
        if let Some(time) = accessed {
            times = times.set_accessed(time);
        }
        if let Some(time) = modified {
            times = times.set_modified(time);
        }
        folder.set_times(node, times)?;
    }
    Ok(handle)
}

fn is_write(flags: u32) -> bool {
    flags & (OPEN_WRITE_ONLY | OPEN_READ_WRITE) != 0
}

fn file_type(is_dir: bool) -> u32 {
    match is_dir {
        true => TYPE_DIRECTORY,
        false => TYPE_FILE,
    }
}

/// Secondes depuis 1970, négatives avant, et nanosecondes.
fn time_from_guest(seconds: u64, nanoseconds: u32) -> Result<SystemTime, Errno> {
    let seconds = seconds as i64;
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let time = match seconds {
        0.. => UNIX_EPOCH.checked_add(whole),
        _ => UNIX_EPOCH.checked_sub(whole),
    };
    let nanoseconds = Duration::from_nanos(nanoseconds.into());
    time.and_then(|time| time.checked_add(nanoseconds))
        .ok_or(Errno::INVALID)
}

fn time_to_guest(time: SystemTime) -> (u64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => (after.as_secs(), after.subsec_nanos()),
        // Avant 1970 : à la seconde près.
        Err(before) => ((-(before.duration().as_secs() as i64)) as u64, 0),
    }
}

struct Header {
    opcode: u32,
    unique: u64,
    node: u64,
    /// Utilisateur de l'invité à l'origine de la requête.
    user: u32,
    group: u32,
}

impl Header {
    fn read(input: &mut Input) -> Result<Self, Errno> {
        input.skip(4)?;
        let header = Self {
            opcode: input.u32()?,
            unique: input.u64()?,
            node: input.u64()?,
            user: input.u32()?,
            group: input.u32()?,
        };
        input.skip(8)?;
        Ok(header)
    }
}

/// Partie d'une requête qui reste à lire.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Errno> {
        let (taken, rest) = self.0.split_at_checked(len).ok_or(Errno::INVALID)?;
        self.0 = rest;
        Ok(taken)
    }

    fn skip(&mut self, len: usize) -> Result<(), Errno> {
        self.take(len).map(|_| ())
    }

    fn u32(&mut self) -> Result<u32, Errno> {
        let bytes = self.take(4)?.try_into().expect("4 octets");
        Ok(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Result<u64, Errno> {
        let bytes = self.take(8)?.try_into().expect("8 octets");
        Ok(u64::from_le_bytes(bytes))
    }

    /// Nom terminé par un zéro.
    fn name(&mut self) -> Result<&'a str, Errno> {
        let end = self.0.iter().position(|&byte| byte == 0);
        let name = self.take(end.ok_or(Errno::INVALID)?)?;
        self.skip(1)?;
        std::str::from_utf8(name).map_err(|_| Errno::INVALID)
    }
}

#[derive(Default)]
struct Output(Vec<u8>);

impl Output {
    fn u32(&mut self, value: u32) {
        self.0.extend(value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.0.extend(value.to_le_bytes());
    }

    fn entry(&mut self, id: u64, attributes: &Attributes, header: &Header) {
        self.u64(id);
        self.u64(0); // les numéros ne resservent jamais
        self.u64(VALIDITY);
        self.u64(VALIDITY);
        self.u64(0); // nanosecondes des deux durées
        self.describe(attributes, header);
    }

    fn attributes(&mut self, attributes: &Attributes, header: &Header) {
        self.u64(VALIDITY);
        self.u64(0);
        self.describe(attributes, header);
    }

    fn describe(&mut self, attributes: &Attributes, header: &Header) {
        let (accessed, accessed_ns) = time_to_guest(attributes.accessed);
        let (modified, modified_ns) = time_to_guest(attributes.modified);
        self.u64(attributes.inode);
        self.u64(attributes.size);
        self.u64(attributes.size.div_ceil(512));
        for time in [accessed, modified, modified] {
            self.u64(time);
        }
        for nanoseconds in [accessed_ns, modified_ns, modified_ns] {
            self.u32(nanoseconds);
        }
        // Tout est permis à tous, exécution comprise : Windows ne la note pas.
        let permissions = if attributes.writable { 0o777 } else { 0o555 };
        self.u32(file_type(attributes.is_dir) | permissions);
        self.u32(1);
        // Chacun se voit propriétaire : `touch -d`, `tar` et `git` l'exigent.
        self.u32(header.user);
        self.u32(header.group);
        self.u32(0);
        self.u32(PAGE_SIZE);
        self.u32(0);
    }

    fn open(&mut self, handle: u64) {
        self.u64(handle);
        self.u64(0);
    }
}

impl VirtioDevice for Fs {
    const DEVICE_TYPE: u16 = 26;
    const PCI_CLASS: u32 = 0x01_8000;
    /// Une file prioritaire, pour les oublis, et une file de requêtes.
    const QUEUE_COUNT: usize = 2;

    fn features(&self) -> u64 {
        0
    }

    fn config(&self) -> Vec<u8> {
        const TAG_LEN: usize = 36;
        let mut config = SHARE_TAG.as_bytes().to_vec();
        config.resize(TAG_LEN, 0);
        config.extend(1u32.to_le_bytes()); // files de requêtes
        config
    }

    fn handle(&mut self, _queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32 {
        let Some(request) = gather(memory, &chain.readable) else {
            return 0;
        };
        let room = chain.writable.iter().map(|s| s.len as usize).sum();
        let Some(reply) = self.answer(&request, room) else {
            return 0;
        };
        scatter(memory, &chain.writable, &reply)
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.0.store(state)
    }
}

fn gather(memory: &GuestMemoryMmap, segments: &[Segment]) -> Option<Vec<u8>> {
    let len: usize = segments.iter().map(|s| s.len as usize).sum();
    if !(REQUEST_HEADER_LEN..=MAX_REQUEST).contains(&len) {
        return None;
    }
    let mut data = vec![0; len];
    let mut rest = data.as_mut_slice();
    for segment in segments {
        let (part, next) = rest.split_at_mut(segment.len as usize);
        memory.read_slice(part, segment.addr).ok()?;
        rest = next;
    }
    Some(data)
}

/// Renvoie le nombre d'octets écrits chez l'invité.
fn scatter(memory: &GuestMemoryMmap, segments: &[Segment], data: &[u8]) -> u32 {
    let mut rest = data;
    for segment in segments {
        let (part, next) = rest.split_at(rest.len().min(segment.len as usize));
        if memory.write_slice(part, segment.addr).is_err() {
            return 0;
        }
        rest = next;
    }
    (data.len() - rest.len()) as u32
}

#[cfg(test)]
mod tests {
    use vm_memory::GuestAddress;

    use super::super::queue::tests::Driver;
    use super::*;
    use crate::share::ROOT;
    use crate::share::tests::TempFolder;

    fn request(opcode: u32, node: u64, body: &[u8]) -> Vec<u8> {
        let mut request = Output::default();
        request.u32((REQUEST_HEADER_LEN + body.len()) as u32);
        request.u32(opcode);
        request.u64(99);
        request.u64(node);
        request.u32(1000);
        request.u32(1001);
        request.u64(0);
        request.0.extend(body);
        request.0
    }

    fn numbers(values: &[u64]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// Code d'erreur et corps de la réponse.
    fn ask(fs: &mut Fs, opcode: u32, node: u64, body: &[u8]) -> (i32, Vec<u8>) {
        let reply = fs.answer(&request(opcode, node, body), 1 << 20).unwrap();
        let word = |at: usize| i32::from_le_bytes(reply[at..at + 4].try_into().unwrap());
        assert_eq!(word(0) as usize, reply.len());
        assert_eq!(word(8), 99);
        (-word(4), reply[REPLY_HEADER_LEN..].to_vec())
    }

    #[test]
    fn files_go_through_the_protocol() {
        let temp = TempFolder::new("protocole");
        let mut fs = Fs::new(temp.open());
        let init = [7u32, 40, 65536, u32::MAX].map(u32::to_le_bytes).concat();
        let (error, reply) = ask(&mut fs, opcode::INIT, 0, &init);
        assert_eq!((error, reply.len()), (0, 64));

        let flags = [OPEN_READ_WRITE, 0o644, 0, 0].map(u32::to_le_bytes);
        let create = [&flags.concat(), b"bonjour.txt\0".as_slice()].concat();
        let (error, reply) = ask(&mut fs, opcode::CREATE, ROOT, &create);
        assert_eq!((error, reply.len()), (0, 128 + 16));
        let id = u64::from_le_bytes(reply[..8].try_into().unwrap());
        let handle = u64::from_le_bytes(reply[128..136].try_into().unwrap());

        let write = [
            numbers(&[handle, 3, 5, 0, 0]),
            b"texte et le reste".to_vec(),
        ]
        .concat();
        assert_eq!(ask(&mut fs, opcode::WRITE, id, &write).0, 0);
        let written = std::fs::read(temp.shared().join("bonjour.txt")).unwrap();
        assert_eq!(written, b"\0\0\0texte");
        let read = numbers(&[handle, 4, 1 << 30, 0, 0]);
        assert_eq!(ask(&mut fs, opcode::READ, id, &read), (0, b"exte".to_vec()));

        // Le propriétaire est celui qui demande.
        let (error, reply) = ask(&mut fs, opcode::GETATTR, id, &numbers(&[0, 0]));
        assert_eq!((error, reply.len()), (0, 104));
        assert_eq!(
            reply[84..92],
            [1000u32, 1001].map(u32::to_le_bytes).concat()
        );

        let (_, reply) = ask(&mut fs, opcode::OPENDIR, ROOT, &numbers(&[0]));
        let directory = u64::from_le_bytes(reply[..8].try_into().unwrap());
        // Une entrée par lecture : `.`, `..`, puis le fichier.
        for (offset, name) in [(0, &b"."[..]), (1, b".."), (2, b"bonjour.txt")] {
            let body = numbers(&[directory, offset, 40, 0, 0]);
            let (error, reply) = ask(&mut fs, opcode::READDIR, ROOT, &body);
            assert_eq!(error, 0);
            assert!(reply[24..].starts_with(name) && reply.len() <= 40);
        }
        let body = numbers(&[directory, 3, 40, 0, 0]);
        assert_eq!(ask(&mut fs, opcode::READDIR, ROOT, &body), (0, vec![]));
    }

    #[test]
    fn malformed_requests_are_refused() {
        let temp = TempFolder::new("malformees");
        let mut fs = Fs::new(temp.open());
        for opcode in 0..64 {
            for len in [0, 1, 7, 8, 16, 24, 40, 88, 200] {
                for byte in [0x00, 0x01, 0xFF] {
                    fs.answer(&request(opcode, ROOT, &vec![byte; len]), 1 << 16);
                    fs.answer(&request(opcode, u64::MAX, &vec![byte; len]), 20);
                    fs.answer(&request(opcode, ROOT, &vec![byte; len]), 0);
                }
            }
        }
        let traversal = b"..\\secret\0";
        assert_eq!(ask(&mut fs, opcode::UNLINK, ROOT, traversal).0, 2);
        assert_eq!(ask(&mut fs, opcode::LOOKUP, ROOT, b"sans fin").0, 22);
        assert_eq!(ask(&mut fs, opcode::SYMLINK, ROOT, b"a\0C:\\\0").0, 1);
        assert!(temp.0.join("secret").exists());

        // Segments hors de la RAM, ou démesurés.
        let mut driver = Driver::new();
        let memory = driver.memory.clone();
        for (addr, len) in [(1 << 40, 64), (0x5000, u32::MAX), (0x5000, 8)] {
            driver.submit(&[(addr, len, false), (0x6000, 256, true)]);
            let chain = driver.queue.pop(&memory).unwrap().unwrap();
            assert_eq!(fs.handle(1, &memory, &chain), 0);
        }
        let valid = request(opcode::GETATTR, ROOT, &numbers(&[0, 0]));
        memory.write_slice(&valid, GuestAddress(0x5000)).unwrap();
        // Réponse coupée entre deux segments.
        driver.submit(&[
            (0x5000, 10, false),
            (0x500A, valid.len() as u32 - 10, false),
            (0x6000, 16, true),
            (0x7000, 104, true),
        ]);
        let chain = driver.queue.pop(&memory).unwrap().unwrap();
        assert_eq!(fs.handle(1, &memory, &chain), 120);
    }

    #[test]
    fn dates_before_1970_survive() {
        let time = time_from_guest(-86_400i64 as u64, 0).unwrap();
        assert_eq!(time_to_guest(time), (-86_400i64 as u64, 0));
        assert_eq!(time_from_guest(i64::MIN as u64, 0), Err(Errno::INVALID));
    }
}
