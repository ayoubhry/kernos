//! Le serveur face à des demandes choisies, dont celles d'une VM hostile. Le vrai
//! client de Windows est dans `tests/windows.rs`.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use super::*;
use crate::wire::{from_filetime, to_filetime, utf16};

const CREATE: u16 = 5;
const READ: u16 = 8;
const WRITE: u16 = 9;
const QUERY_DIRECTORY: u16 = 14;
const QUERY_INFO: u16 = 16;
const SET_INFO: u16 = 17;

struct TempFolder(PathBuf);

impl TempFolder {
    fn new(test: &str) -> Self {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
        let root = std::path::absolute(root).unwrap();
        let folder = root.join(format!("vmstudio-{}-{test}", std::process::id()));
        std::fs::create_dir_all(folder.join("partage")).unwrap();
        std::fs::write(folder.join("secret"), "hors du partage").unwrap();
        std::fs::write(folder.join("partage/a.txt"), "bonjour").unwrap();
        Self(folder)
    }

    fn server(&self) -> FileServer {
        FileServer::new(SharedFolder::open(&self.0.join("partage"), false).unwrap())
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request(command: u16, tree: u32, session: u64, body: &[u8]) -> Vec<u8> {
    let mut message = header(&Header {
        command,
        charge: 1,
        credits: 1,
        flags: 0,
        message: 1,
        tree,
        session,
    });
    message.extend(body);
    message
}

/// Corps terminé par un texte ou des données, décrits par leur position.
fn body(build: impl FnOnce(&mut Output)) -> Vec<u8> {
    let mut out = Output::default();
    build(&mut out);
    out.0
}

fn create(path: &str, access: u32, disposition: u32, options: u32) -> Vec<u8> {
    let path = utf16(path);
    body(|out| {
        out.u16(57).u16(0).u32(2).u64(0).u64(0).u32(access).u32(0);
        out.u32(7).u32(disposition).u32(options);
        out.u16(120).u16(path.len() as u16).u64(0).bytes(&path);
    })
}

fn read(file: u64, len: u32) -> Vec<u8> {
    body(|out| {
        out.u16(49).u16(0).u32(len).u64(0).u64(file).u64(file);
        out.bytes(&[0; 17]);
    })
}

fn write(file: u64, offset: u64, data: &[u8]) -> Vec<u8> {
    body(|out| {
        out.u16(49).u16(112).u32(data.len() as u32).u64(offset);
        out.u64(file).u64(file).bytes(&[0; 16]).bytes(data);
    })
}

fn query_directory(file: u64, class: u8, pattern: &str) -> Vec<u8> {
    let pattern = utf16(pattern);
    body(|out| {
        out.u16(33).u8(class).u8(0).u32(0).u64(file).u64(file);
        out.u16(96).u16(pattern.len() as u16).u32(4096);
        out.bytes(&pattern);
    })
}

fn query_info(file: u64, kind: u8, class: u8) -> Vec<u8> {
    body(|out| {
        out.u16(41).u8(kind).u8(class).u32(4096);
        out.bytes(&[0; 16]).u64(file).u64(file);
    })
}

fn set_info(file: u64, class: u8, data: &[u8]) -> Vec<u8> {
    body(|out| {
        out.u16(33).u8(1).u8(class).u32(data.len() as u32);
        out.u16(96).u16(0).u32(0).u64(file).u64(file).bytes(data);
    })
}

struct Client<'a> {
    connection: Connection<'a>,
    session: u64,
    tree: u32,
    key: [u8; 16],
}

impl<'a> Client<'a> {
    fn new(server: &'a FileServer) -> Self {
        let connection = Connection {
            server: &server.0,
            dialect: DIALECT_2_1,
            credits: 1,
            sessions: HashMap::new(),
            last_tree: 0,
        };
        Self {
            connection,
            session: 0,
            tree: 0,
            key: [0; 16],
        }
    }

    fn send(&mut self, message: &[u8]) -> (Status, Vec<u8>) {
        let answer = self.connection.answer(message).unwrap();
        let input = Input(&answer);
        self.session = self.session.max(input.u64(40).unwrap());
        self.tree = self.tree.max(input.u32(36).unwrap());
        (Status(input.u32(8).unwrap()), answer[HEADER_LEN..].to_vec())
    }

    fn call(&mut self, command: u16, body: &[u8]) -> (Status, Vec<u8>) {
        self.send(&request(command, self.tree, self.session, body))
    }

    fn setup(&mut self, blob: &[u8]) -> (Status, Vec<u8>) {
        let body = body(|out| {
            out.u16(25).u16(0).u32(0).u32(0);
            out.u16(88).u16(blob.len() as u16).u64(0).bytes(blob);
        });
        self.call(SESSION_SETUP, &body)
    }

    fn log_in(&mut self, user: &str, password_hash: [u8; 16]) -> Status {
        let (status, answer) = self.setup(b"NTLMSSP\0\x01\0\0\0");
        assert_eq!(status, Status::MORE_PROCESSING);
        let secret = Input(&answer).array(8 + 24).unwrap();
        let (message, key) = auth::respond(user, &password_hash, secret);
        self.key = key;
        self.setup(&message).0
    }

    /// Client connecté au partage.
    fn ready(server: &'a FileServer) -> Self {
        let mut client = Self::new(server);
        assert_eq!(client.log_in(USER, auth::PASSWORD_HASH), Status::OK);
        let path = utf16("\\\\10.0.2.2\\PARTAGE");
        let body = body(|out| {
            out.u16(9)
                .u16(0)
                .u16(72)
                .u16(path.len() as u16)
                .bytes(&path);
        });
        assert_eq!(client.call(3, &body).0, Status::OK);
        client
    }

    fn open(&mut self, path: &str, access: u32, disposition: u32, options: u32) -> Result<u64> {
        let (status, answer) = self.call(CREATE, &create(path, access, disposition, options));
        match status {
            Status::OK => Input(&answer).u64(64),
            status => Err(status),
        }
    }
}

#[test]
fn only_the_right_password_opens_a_session() {
    let folder = TempFolder::new("mot-de-passe");
    let server = folder.server();
    let open = create("a.txt", FULL_ACCESS, 1, 0);

    let mut client = Client::new(&server);
    assert_eq!(client.call(CREATE, &open).0, Status::NO_SUCH_SESSION);
    assert_eq!(client.log_in(USER, [7; 16]), Status::LOGON_FAILURE);
    assert_eq!(client.call(CREATE, &open).0, Status::NO_SUCH_SESSION);
    let refused = client.log_in("autre", auth::PASSWORD_HASH);
    assert_eq!(refused, Status::LOGON_FAILURE);

    // Session ouverte à moitié : le défi attend sa réponse.
    let mut client = Client::new(&server);
    client.setup(b"NTLMSSP\0\x01\0\0\0");
    assert_eq!(client.call(CREATE, &open).0, Status::NO_SUCH_SESSION);
    Client::ready(&server);
}

#[test]
fn altered_messages_are_refused() {
    let folder = TempFolder::new("signature");
    let server = folder.server();
    let mut client = Client::ready(&server);
    let open = create("a.txt", FULL_ACCESS, 1, 0);
    let mut message = request(CREATE, client.tree, client.session, &open);
    message[16] = IS_SIGNED as u8;
    let signature = sign(&message, &client.key);
    message[48..64].copy_from_slice(&signature);
    let answer = client.connection.answer(&message).unwrap();
    assert_eq!(Input(&answer).u32(8), Ok(0));
    // La réponse est signée aussi.
    assert_eq!(Input(&answer).array(48), Ok(sign(&answer, &client.key)));

    *message.last_mut().unwrap() ^= 1;
    assert_eq!(client.send(&message).0, Status::ACCESS_DENIED);
}

#[test]
fn nothing_outside_the_folder_is_reachable() {
    let folder = TempFolder::new("sortie");
    let server = folder.server();
    let mut client = Client::ready(&server);
    let outside = folder.0.join("secret");
    for path in [
        "..\\secret",
        "a.txt\\..\\..\\secret",
        ".\\..\\secret",
        "../secret",
        "a.txt:flux",
        "NUL",
        "a.txt.",
        outside.to_str().unwrap(),
        &format!("\\??\\{}", outside.display()),
    ] {
        // Ouvrir, puis ouvrir ou créer.
        for disposition in [1, 3] {
            let opened = client.open(path, FULL_ACCESS, disposition, 0);
            assert!(opened.is_err(), "{path}");
        }
    }
    let file = client.open("a.txt", FULL_ACCESS, 1, 0).unwrap();
    let path = utf16("..\\vole");
    let data = body(|out| {
        out.u64(1).u64(0).u32(path.len() as u32).bytes(&path);
    });
    assert_ne!(
        client.call(SET_INFO, &set_info(file, 10, &data)).0,
        Status::OK
    );
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 2);
}

#[test]
fn files_of_one_session_are_closed_to_others() {
    let folder = TempFolder::new("sessions");
    let server = folder.server();
    let mut first = Client::ready(&server);
    let mut second = Client::ready(&server);
    let file = first.open("a.txt", FULL_ACCESS, 1, 0).unwrap();
    assert_eq!(first.call(READ, &read(file, 9)).0, Status::OK);
    assert_eq!(second.call(READ, &read(file, 9)).0, Status::FILE_CLOSED);

    // Le premier ferme tout en partant, et supprime ce qui devait l'être.
    let doomed = first.open("b", FULL_ACCESS, 2, 0x1000);
    assert!(doomed.is_ok() && folder.0.join("partage/b").exists());
    drop(first);
    assert!(!folder.0.join("partage/b").exists());
}

#[test]
fn damaged_messages_do_no_harm() {
    let folder = TempFolder::new("abimes");
    let server = folder.server();
    let time = to_filetime(SystemTime::now()).to_le_bytes();
    let mut client = Client::ready(&server);
    let mut sent = 0;
    for round in 0..9 {
        let file = client.open("a.txt", FULL_ACCESS, 3, 0).unwrap();
        let root = client.open("", READ_ACCESS, 1, 1).unwrap();
        let (command, body) = match round {
            0 => (CREATE, create("d\\e.txt", FULL_ACCESS, 5, 0)),
            1 => (READ, read(file, 100)),
            2 => (WRITE, write(file, 3, b"donnees")),
            3 => (QUERY_DIRECTORY, query_directory(root, 37, "*.txt")),
            4 => (QUERY_INFO, query_info(file, 1, 18)),
            5 => (SET_INFO, set_info(file, 4, &time.repeat(5))),
            6 => (SET_INFO, set_info(file, 20, &[9, 0, 0, 0, 0, 0, 0, 0])),
            7 => (SESSION_SETUP, vec![25; 40]),
            _ => (NEGOTIATE, vec![2; 60]),
        };
        let valid = request(command, client.tree, client.session, &body);
        for len in 0..valid.len() {
            let _ = client.connection.answer(&valid[..len]);
        }
        for at in 0..valid.len() {
            for value in [0, 1, 0x7F, 0x80, 0xFF] {
                let mut damaged = valid.clone();
                damaged[at] = value;
                let _ = client.connection.answer(&damaged);
                sent += 1;
            }
        }
        // La négociation abîmée a pu changer de dialecte ou fermer la session.
        client = Client::ready(&server);
    }
    assert!(sent > 3000);
    assert!(client.open("a.txt", READ_ACCESS, 3, 0).is_ok());
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 2);
}

#[test]
fn patterns_select_names() {
    for (pattern, name, expected) in [
        ("*", "a.txt", true),
        ("*.TXT", "é.txt", true),
        ("a?c", "abc", true),
        ("a?c", "ac", false),
        ("<.txt", "a.b.txt", true),
        ("a\"b", "a.b", true),
        ("fic>>>", "fic1", true),
        ("fic", "fichier", false),
    ] {
        assert_eq!(files::matches(pattern, name), expected, "{pattern} {name}");
    }
}

#[test]
fn dates_survive_the_round_trip() {
    let epoch = SystemTime::UNIX_EPOCH;
    let early = epoch - Duration::from_secs(86_400 * 365 * 100);
    for date in [
        epoch,
        early,
        epoch + Duration::from_nanos(1_700_000_000_123_456_700),
    ] {
        assert_eq!(from_filetime(to_filetime(date)), Some(date));
    }
    assert_eq!(to_filetime(epoch), 116_444_736_000_000_000);
    for unchanged in [0, u64::MAX, u64::MAX - 1] {
        assert_eq!(from_filetime(unchanged), None);
    }
}
