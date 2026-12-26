//! Serveur de fichiers au protocole de Windows (SMB 2.1), pour qu'une VM Windows
//! accède au dossier partagé sans rien installer.
//!
//! Il ne sert que la VM, qui l'atteint par la passerelle de son réseau NAT.
//! [`SharedFolder`] décide de ce qui est permis ; ce module applique les règles que
//! Windows attend : casse ignorée, partage des accès, suppression à la fermeture.

mod auth;
mod files;
mod info;
#[cfg(test)]
mod tests;
mod wire;

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use vmm_devices::SharedFolder;
use vmm_devices::share::Lock;

use crate::files::{FULL_ACCESS, Files, READ_ACCESS, Request};
use crate::wire::{Input, Output, Result, Status};

/// Port des partages de Windows.
pub const PORT: u16 = 445;
/// Nom du partage, puis celui de l'utilisateur, qui sert aussi de mot de passe.
pub const SHARE: &str = "partage";
pub const USER: &str = "kernos";

const HEADER_LEN: usize = 64;
/// Plus grande lecture ou écriture ; 64 Kio avec le plus ancien dialecte.
const MAX_IO: u32 = 1 << 20;
const MAX_MESSAGE: usize = MAX_IO as usize + 0x1_0000;
const MAX_CREDITS: u16 = 512;
const MAX_SESSIONS: usize = 64;

const DIALECT_2_0: u16 = 0x0202;
const DIALECT_2_1: u16 = 0x0210;
/// « SMB 2, dialecte à préciser », en réponse à une demande SMB 1.
const DIALECT_ANY: u16 = 0x02FF;

const IS_RESPONSE: u32 = 1;
const IS_RELATED: u32 = 4;
const IS_SIGNED: u32 = 8;
const SAME_FILE: u64 = u64::MAX;

const NEGOTIATE: u16 = 0;
const SESSION_SETUP: u16 = 1;
const CANCEL: u16 = 12;

#[derive(Clone)]
pub struct FileServer(Arc<Shared>);

struct Shared {
    files: Mutex<Files>,
    guid: [u8; 16],
    last_session: Mutex<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tree {
    Files,
    /// Canaux de Windows : aucun n'existe, mais il s'y connecte toujours.
    Pipes,
}

#[derive(Default)]
struct Session {
    /// Défi en attente de réponse.
    secret: Option<[u8; 8]>,
    /// Absente tant que le mot de passe n'est pas vérifié.
    key: Option<[u8; 16]>,
    trees: HashMap<u32, Tree>,
}

/// Dialogue avec un client.
struct Connection<'a> {
    server: &'a Shared,
    dialect: u16,
    credits: u16,
    sessions: HashMap<u64, Session>,
    last_tree: u32,
}

/// Ce que les demandes liées reprennent de la précédente.
#[derive(Default)]
struct Previous {
    session: u64,
    tree: u32,
    file: u64,
    status: Option<Status>,
}

struct Header {
    command: u16,
    charge: u16,
    credits: u16,
    flags: u32,
    message: u64,
    tree: u32,
    session: u64,
}

impl FileServer {
    pub fn new(folder: SharedFolder) -> Self {
        Self(Arc::new(Shared {
            files: Mutex::new(Files::new(folder)),
            guid: auth::random(),
            last_session: Mutex::new(0),
        }))
    }

    /// Répond à un client jusqu'à ce qu'il parte.
    pub fn serve(&self, mut stream: impl Read + Write) -> io::Result<()> {
        let mut connection = Connection {
            server: &self.0,
            dialect: 0,
            credits: 1,
            sessions: HashMap::new(),
            last_tree: 0,
        };
        loop {
            let mut prefix = [0; 4];
            match stream.read_exact(&mut prefix) {
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                result => result?,
            }
            let len = u32::from_be_bytes(prefix) as usize;
            if len > MAX_MESSAGE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut message = vec![0; len];
            stream.read_exact(&mut message)?;
            let answer = connection.answer(&message);
            let mut answer = answer.map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            if !answer.is_empty() {
                let len = (answer.len() as u32).to_be_bytes();
                answer.splice(0..0, len);
                stream.write_all(&answer)?;
            }
        }
    }
}

impl Shared {
    fn files(&self) -> MutexGuard<'_, Files> {
        self.files.lock().unwrap()
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        for &id in self.sessions.keys() {
            self.server.files().close_all(id);
        }
    }
}

fn sign(message: &[u8], key: &[u8; 16]) -> [u8; 16] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("toute longueur convient");
    // La signature se calcule comme si elle était nulle.
    mac.update(&message[..48]);
    mac.update(&[0; 16]);
    mac.update(&message[HEADER_LEN..]);
    let mut signature = [0; 16];
    signature.copy_from_slice(&mac.finalize().into_bytes()[..16]);
    signature
}

impl Header {
    fn read(input: Input) -> Result<Self> {
        if input.bytes(0, 4)? != b"\xFESMB" || input.0.len() < HEADER_LEN {
            return Err(Status::INVALID);
        }
        Ok(Self {
            charge: input.u16(6)?,
            command: input.u16(12)?,
            credits: input.u16(14)?,
            flags: input.u32(16)?,
            message: input.u64(24)?,
            tree: input.u32(36)?,
            session: input.u64(40)?,
        })
    }
}

impl Connection<'_> {
    /// Répond à un message, qui contient une ou plusieurs demandes. Une erreur
    /// met fin à la connexion.
    fn answer(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        if message.starts_with(b"\xFFSMB") {
            return self.upgrade(message);
        }
        let mut out = Vec::new();
        let mut previous = Previous::default();
        let mut at = 0;
        loop {
            let rest = message.get(at..).ok_or(Status::INVALID)?;
            let next = Input(rest).u32(20)? as usize;
            let request = match next {
                0 => rest,
                _ => rest.get(..next).ok_or(Status::INVALID)?,
            };
            let start = out.len();
            self.answer_one(request, &mut previous, &mut out)?;
            let key = self.sessions.get(&previous.session);
            let key = key.and_then(|session| session.key);
            if out.len() > start {
                if next != 0 {
                    out.resize(out.len().next_multiple_of(8), 0);
                    let len = (out.len() - start) as u32;
                    out[start + 20..start + 24].copy_from_slice(&len.to_le_bytes());
                }
                let reply = &mut out[start..];
                if let Some(key) = key.filter(|_| reply[16] & IS_SIGNED as u8 != 0) {
                    let signature = sign(reply, &key);
                    reply[48..HEADER_LEN].copy_from_slice(&signature);
                }
            }
            if next == 0 {
                return Ok(out);
            }
            at += next;
        }
    }

    /// Un ancien Windows commence en SMB 1, en proposant de passer à SMB 2.
    fn upgrade(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        let offers = |dialect: &[u8]| message.windows(dialect.len()).any(|w| w == dialect);
        let dialect = if offers(b"SMB 2.???\0") {
            DIALECT_ANY
        } else if offers(b"SMB 2.002\0") {
            DIALECT_2_0
        } else {
            return Err(Status::NOT_SUPPORTED);
        };
        self.dialect = dialect;
        let mut out = Output(header(&Header {
            command: NEGOTIATE,
            charge: 0,
            credits: 1,
            flags: IS_RESPONSE,
            message: 0,
            tree: 0,
            session: 0,
        }));
        out.bytes(&self.introduce(dialect));
        Ok(out.0)
    }

    fn answer_one(
        &mut self,
        request: &[u8],
        previous: &mut Previous,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        let input = Input(request);
        let mut head = Header::read(input)?;
        if head.command == CANCEL {
            return Ok(());
        }
        let related = head.flags & IS_RELATED != 0;
        if related {
            head.session = previous.session;
            head.tree = previous.tree;
        } else {
            *previous = Previous::default();
        }
        previous.session = head.session;
        previous.tree = head.tree;
        let signed = head.flags & IS_SIGNED != 0;
        let result = match previous.status.filter(|_| related) {
            Some(status) => Err(status),
            None => self.dispatch(input, &mut head, previous),
        };
        previous.session = head.session;
        previous.tree = head.tree;

        let (status, body) = match result {
            Ok((status, body)) => (status, body),
            Err(status) => (status, Vec::new()),
        };
        let failed = status.is_error();
        if failed {
            previous.status = Some(status);
        }
        // Une session ouverte se prouve en signant sa première réponse.
        let opened = head.command == SESSION_SETUP && status == Status::OK;
        let known = self.sessions.contains_key(&head.session);
        let mut flags = IS_RESPONSE | head.flags & IS_RELATED;
        if known && (signed || opened) {
            flags |= IS_SIGNED;
        }
        head.flags = flags;
        head.credits = self.grant(&head);
        let start = out.len();
        out.extend(header(&head));
        out[start + 8..start + 12].copy_from_slice(&status.0.to_le_bytes());
        match failed && body.is_empty() {
            true => out.extend([9, 0, 0, 0, 0, 0, 0, 0, 0]),
            false => out.extend(body),
        }
        Ok(())
    }

    /// Nombre de demandes que le client peut envoyer en plus.
    fn grant(&mut self, head: &Header) -> u16 {
        self.credits = self.credits.saturating_sub(head.charge.max(1));
        let room = MAX_CREDITS.saturating_sub(self.credits);
        let granted = head.credits.clamp(1, room.max(1));
        self.credits += granted;
        granted
    }

    fn max_io(&self) -> u32 {
        match self.dialect {
            DIALECT_2_0 => 0x1_0000,
            _ => MAX_IO,
        }
    }

    /// Grandes lectures et écritures, sauf avec le plus ancien dialecte.
    fn capabilities(&self) -> u32 {
        match self.dialect {
            DIALECT_2_0 => 0,
            _ => 4,
        }
    }

    fn dispatch(
        &mut self,
        input: Input,
        head: &mut Header,
        previous: &mut Previous,
    ) -> Result<(Status, Vec<u8>)> {
        match head.command {
            NEGOTIATE => return Ok((Status::OK, self.negotiate(input)?)),
            SESSION_SETUP => return self.open_session(input, head),
            // Un écho vaut aussi sans session.
            13 => return Ok((Status::OK, vec![4, 0, 0, 0])),
            _ => {}
        }
        let session = self.sessions.get_mut(&head.session);
        let session = session.ok_or(Status::NO_SUCH_SESSION)?;
        let key = session.key.ok_or(Status::NO_SUCH_SESSION)?;
        if head.flags & IS_SIGNED != 0 && input.array(48)? != sign(input.0, &key) {
            return Err(Status::ACCESS_DENIED);
        }
        match head.command {
            2 => {
                self.sessions.remove(&head.session);
                self.server.files().close_all(head.session);
                return Ok((Status::OK, vec![4, 0, 0, 0]));
            }
            3 => return Ok((Status::OK, self.connect(input, head)?)),
            4 => {
                let known = session.trees.remove(&head.tree);
                known.ok_or(Status::NO_SUCH_TREE)?;
                return Ok((Status::OK, vec![4, 0, 0, 0]));
            }
            _ => {}
        }
        let tree = session.trees.get(&head.tree).ok_or(Status::NO_SUCH_TREE)?;
        if head.command == 11 {
            return Ok((Status::OK, self.control(input)?));
        }
        if *tree == Tree::Pipes {
            return Err(match head.command {
                5 => Status::NOT_FOUND,
                _ => Status::FILE_CLOSED,
            });
        }
        self.file_command(input, head, previous)
    }

    fn introduce(&self, dialect: u16) -> Vec<u8> {
        let blob = auth::offer();
        let mut out = Output::default();
        // Signature possible, mais pas exigée.
        out.u16(65).u16(1).u16(dialect).u16(0);
        out.bytes(&self.server.guid).u32(self.capabilities());
        (0..3).for_each(|_| _ = out.u32(self.max_io()));
        out.time(SystemTime::now()).u64(0);
        out.u16(128).u16(blob.len() as u16).u32(0).bytes(&blob);
        out.0
    }

    fn negotiate(&mut self, input: Input) -> Result<Vec<u8>> {
        let count = input.u16(66)? as usize;
        let offered = (0..count).map(|i| input.u16(100 + 2 * i));
        let offered = offered.collect::<Result<Vec<_>>>()?;
        let known = [DIALECT_2_1, DIALECT_2_0];
        let chosen = known.into_iter().find(|dialect| offered.contains(dialect));
        self.dialect = chosen.ok_or(Status::NOT_SUPPORTED)?;
        Ok(self.introduce(self.dialect))
    }

    fn open_session(&mut self, input: Input, head: &mut Header) -> Result<(Status, Vec<u8>)> {
        let blob = input.bytes(input.u16(76)?.into(), input.u16(78)?.into())?;
        let (message, step) = auth::message(blob).ok_or(Status::LOGON_FAILURE)?;
        let bare = auth::is_bare(blob);
        let (status, blob) = match step {
            1 => {
                if !self.sessions.contains_key(&head.session) {
                    if self.sessions.len() >= MAX_SESSIONS {
                        return Err(Status::NO_RESOURCES);
                    }
                    let mut last = self.server.last_session.lock().unwrap();
                    *last += 1;
                    head.session = *last;
                }
                let secret = auth::random();
                let session = self.sessions.entry(head.session).or_default();
                session.secret = Some(secret);
                let challenge = auth::challenge(secret);
                let answer = if bare {
                    challenge
                } else {
                    auth::ask(&challenge)
                };
                (Status::MORE_PROCESSING, answer)
            }
            3 => {
                let session = self.sessions.get_mut(&head.session);
                let session = session.ok_or(Status::NO_SUCH_SESSION)?;
                let secret = session.secret.take().ok_or(Status::INVALID)?;
                match auth::check(message, secret) {
                    // Une session prolongée garde sa première clé.
                    Some(key) => _ = session.key.get_or_insert(key),
                    None => {
                        if session.key.is_none() {
                            self.sessions.remove(&head.session);
                        }
                        return Err(Status::LOGON_FAILURE);
                    }
                }
                let answer = if bare { Vec::new() } else { auth::accept() };
                (Status::OK, answer)
            }
            _ => return Err(Status::INVALID),
        };
        let mut out = Output::default();
        out.u16(9).u16(0).u16(72).u16(blob.len() as u16);
        out.bytes(&blob);
        Ok((status, out.0))
    }

    fn connect(&mut self, input: Input, head: &mut Header) -> Result<Vec<u8>> {
        let path = input.text(input.u16(68)?.into(), input.u16(70)?.into())?;
        let name = path.rsplit('\\').next().unwrap_or_default();
        let (tree, kind) = match name {
            _ if name.eq_ignore_ascii_case(SHARE) => (Tree::Files, 1),
            _ if name.eq_ignore_ascii_case("IPC$") => (Tree::Pipes, 2),
            _ => return Err(Status::NO_SUCH_SHARE),
        };
        let access = match self.server.files().is_read_only() {
            true => READ_ACCESS,
            false => FULL_ACCESS,
        };
        let session = self.sessions.get_mut(&head.session);
        let session = session.ok_or(Status::NO_SUCH_SESSION)?;
        if session.trees.len() >= MAX_SESSIONS {
            return Err(Status::NO_RESOURCES);
        }
        self.last_tree += 1;
        session.trees.insert(self.last_tree, tree);
        head.tree = self.last_tree;
        let mut out = Output::default();
        // 0x30 : aucune copie hors ligne.
        out.u16(16).u16(kind).u32(0x30).u32(0).u32(access);
        Ok(out.0)
    }

    fn control(&self, input: Input) -> Result<Vec<u8>> {
        const VALIDATE_NEGOTIATE: u32 = 0x0014_0204;
        const DFS_REFERRALS: [u32; 2] = [0x0006_0194, 0x0006_01B0];
        let code = input.u32(68)?;
        if DFS_REFERRALS.contains(&code) {
            return Err(Status::NO_DFS);
        }
        if code != VALIDATE_NEGOTIATE {
            return Err(Status::INVALID_REQUEST);
        }
        // Le client vérifie que personne n'a modifié la négociation.
        let mut out = Output::default();
        out.u16(49).u16(0).u32(code).bytes(input.bytes(72, 16)?);
        out.u32(0).u32(0).u32(112).u32(24).u32(0).u32(0);
        out.u32(self.capabilities()).bytes(&self.server.guid);
        out.u16(1).u16(self.dialect);
        Ok(out.0)
    }

    fn file_command(
        &mut self,
        input: Input,
        head: &Header,
        previous: &mut Previous,
    ) -> Result<(Status, Vec<u8>)> {
        let body = HEADER_LEN;
        let owner = head.session;
        let max_io = self.max_io() as usize;
        let mut files = self.server.files();
        // Position du numéro de fichier dans chaque demande.
        let file_at = match head.command {
            6 | 7 | 10 | 14 | 15 => 8,
            8 | 9 | 17 => 16,
            16 => 24,
            _ => 0,
        };
        let file = match file_at {
            0 => 0,
            at => match input.u64(body + at)? {
                SAME_FILE => previous.file,
                file => file,
            },
        };
        if file_at != 0 {
            previous.file = file;
        }
        let id = (file, owner);
        let limited = |len: u32| match len as usize {
            len if len <= max_io => Ok(len),
            _ => Err(Status::INVALID),
        };
        let mut out = Output::default();
        let mut status = Status::OK;
        match head.command {
            5 => {
                let request = Request {
                    path: input.text(input.u16(body + 44)?.into(), input.u16(body + 46)?.into())?,
                    access: input.u32(body + 24)?,
                    share: input.u32(body + 32)?,
                    disposition: input.u32(body + 36)?,
                    options: input.u32(body + 40)?,
                };
                let (id, action, attributes) = files.open(owner, &request)?;
                previous.file = id;
                out.u16(89).u16(0).u32(action);
                info::summary(&mut out, &attributes);
                out.u32(0).u64(id).u64(id).u64(0);
            }
            6 => {
                let wanted = input.u16(body + 2)? & 1 != 0;
                let attributes = files.describe(id.0, id.1).ok().filter(|_| wanted);
                files.close(id.0, id.1)?;
                out.u16(60).u16(attributes.is_some().into()).u32(0);
                match attributes {
                    Some(attributes) => info::summary(&mut out, &attributes),
                    None => _ = out.bytes(&[0; 52]),
                }
            }
            7 => {
                files.flush(id.0, id.1)?;
                out.u16(4).u16(0);
            }
            8 => {
                let len = limited(input.u32(body + 4)?)?;
                let data = files.read(id.0, id.1, input.u64(body + 8)?, len)?;
                if data.len() < input.u32(body + 32)? as usize {
                    return Err(Status::END_OF_FILE);
                }
                out.u16(17).u16(80).u32(data.len() as u32).u64(0);
                out.bytes(&data);
            }
            9 => {
                let len = limited(input.u32(body + 4)?)?;
                let data = input.bytes(input.u16(body + 2)?.into(), len)?;
                files.write(id.0, id.1, input.u64(body + 8)?, data)?;
                out.u16(17).u16(0).u32(len as u32).u64(0);
            }
            10 => {
                let count = input.u16(body + 2)? as usize;
                let mut held: Vec<(u64, u64)> = Vec::new();
                for at in (0..count).map(|i| body + 24 + 24 * i) {
                    let (offset, len) = (input.u64(at)?, input.u64(at + 8)?);
                    let lock = match input.u32(at + 16)? & 7 {
                        1 => Lock::Shared,
                        2 => Lock::Exclusive,
                        4 => Lock::Release,
                        _ => return Err(Status::INVALID),
                    };
                    if let Err(error) = files.lock(id.0, id.1, offset, len, lock) {
                        // Tout ou rien.
                        for (offset, len) in held {
                            let _ = files.lock(id.0, id.1, offset, len, Lock::Release);
                        }
                        return Err(error);
                    }
                    if lock != Lock::Release {
                        held.push((offset, len));
                    }
                }
                out.u16(4).u16(0);
            }
            14 => {
                let pattern = input.u16(body + 24)?.into();
                let pattern = input.text(pattern, input.u16(body + 26)?.into())?;
                let limit = limited(input.u32(body + 28)?)?;
                let (class, flags) = (input.u8(body + 2)?, input.u8(body + 3)?);
                let data = files.list(id, class, flags, pattern, limit)?;
                out.u16(9).u16(72).u32(data.len() as u32).bytes(&data);
            }
            16 => {
                let class = input.u8(body + 3)?;
                let limit = limited(input.u32(body + 4)?)?;
                let mut data = match input.u8(body + 2)? {
                    1 => files.file_info(id.0, id.1, class)?,
                    2 => files.volume_info(class)?,
                    3 => info::security(),
                    _ => return Err(Status::NOT_SUPPORTED),
                };
                if data.len() > limit {
                    match (input.u8(body + 2)?, class) {
                        // Le client redemandera avec la bonne taille.
                        (3, _) => {
                            out.u16(9).u16(0).u32(4).u32(data.len() as u32);
                            return Ok((Status::BUFFER_TOO_SMALL, out.0));
                        }
                        // Un nom peut être coupé.
                        (1, 9 | 18 | 22) | (2, 1 | 5) => data.truncate(limit),
                        _ => return Err(Status::INFO_LENGTH_MISMATCH),
                    }
                    status = Status::BUFFER_OVERFLOW;
                }
                out.u16(9).u16(72).u32(data.len() as u32).bytes(&data);
            }
            17 => {
                let len = limited(input.u32(body + 4)?)?;
                let data = Input(input.bytes(input.u16(body + 8)?.into(), len)?);
                match input.u8(body + 2)? {
                    1 => files.set_info(id.0, id.1, input.u8(body + 3)?, data)?,
                    // Des droits que l'hôte ne reprend pas.
                    3 if !files.is_read_only() => {}
                    _ => return Err(Status::ACCESS_DENIED),
                }
                out.u16(2);
            }
            // Surveiller un dossier n'est pas possible.
            _ => return Err(Status::NOT_SUPPORTED),
        }
        Ok((status, out.0))
    }
}

fn header(head: &Header) -> Vec<u8> {
    let mut out = Output::default();
    out.bytes(b"\xFESMB").u16(64).u16(head.charge).u32(0);
    out.u16(head.command).u16(head.credits).u32(head.flags);
    out.u32(0).u64(head.message).u32(0).u32(head.tree);
    out.u64(head.session).u64(0).u64(0);
    out.0
}
