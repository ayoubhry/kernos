//! Dépôt de fichiers de la VM vers l'hôte : une page web que la passerelle sert à la
//! VM, sans rien y installer. `curl -T fichier http://10.0.2.2/` convient aussi.
//!
//! La VM choisit seulement le nom de ses fichiers. Elle ne voit rien du dossier, n'y
//! remplace rien, et Windows sait que ce qui en vient n'est pas sûr.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use vmm_clipboard::{create_file, delete};
use vmm_core::net::Service;

use crate::remote::Event;

pub const PORT: u16 = 80;
/// Adresse de la passerelle, que le navigateur répète dans ses demandes.
const HOST: &str = "10.0.2.2";
const PAGE: &str = include_str!("inbox.html");
const MAX_HEADERS: usize = 16 << 10;
const BLOCK: usize = 64 << 10;
/// Silence de la VM au-delà duquel l'envoi est abandonné.
const PATIENCE: Duration = Duration::from_secs(60);
/// Ce que la VM avait encore à dire après un refus est lu, mais pas sans fin.
const MAX_IGNORED: u64 = 8 << 20;

/// Range dans ce dossier ce que la VM dépose.
pub fn service(folder: PathBuf) -> Service {
    Arc::new(move |stream| {
        // Une erreur ne fait que couper cette connexion.
        let _ = serve(stream, &folder);
    })
}

/// Dossier par défaut, dans les téléchargements de l'utilisateur.
pub fn default_folder() -> Option<PathBuf> {
    #[cfg(windows)]
    return Some(vmm_clipboard::downloads()?.join("Kernos"));
    #[cfg(not(windows))]
    None
}

fn serve(mut stream: TcpStream, folder: &Path) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let Some((headers, body)) = read_headers(&mut stream)? else {
        return Ok(());
    };
    let (status, kind, text) = match Request::parse(&headers) {
        Err(refusal) => refusal.answer(),
        Ok(Request::Page) => ("200 OK", "text/html", PAGE.to_owned()),
        Ok(Request::File { name, size, waits }) => {
            if waits {
                stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            }
            let content = body.as_slice().chain(&stream);
            match receive(folder, &name, size, content) {
                Ok(path) => {
                    eprintln!("Fichier reçu de la VM : {}", path.display());
                    eprintln!("{}", Event::FileReceived);
                    ("201 Created", "text/plain", "Reçu\n".to_owned())
                }
                Err(e) => {
                    eprintln!("Un fichier de la VM n'a pas pu être reçu : {e}");
                    eprintln!("{}", Event::FileReceived);
                    Refusal::NotSaved.answer()
                }
            }
        }
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\r\n{text}",
        text.len()
    )?;
    // Fermer avec des octets non lus couperait la réponse en route.
    stream.shutdown(Shutdown::Write)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    io::copy(&mut stream.take(MAX_IGNORED), &mut io::sink())?;
    Ok(())
}

/// En-têtes, et début du contenu s'il est arrivé avec.
fn read_headers(stream: &mut impl Read) -> io::Result<Option<(String, Vec<u8>)>> {
    const END: &[u8] = b"\r\n\r\n";
    let mut data = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        if let Some(at) = data.windows(END.len()).position(|window| window == END) {
            let body = data.split_off(at + END.len());
            return Ok(Some((String::from_utf8_lossy(&data).into_owned(), body)));
        }
        if data.len() > MAX_HEADERS {
            return Ok(None);
        }
        match stream.read(&mut buffer)? {
            0 => return Ok(None),
            len => data.extend(&buffer[..len]),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Page,
    File {
        name: String,
        size: u64,
        /// La VM attend notre accord pour envoyer le contenu.
        waits: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Unknown,
    Unreadable,
    /// Demande faite par un autre site web, ouvert dans la VM.
    Foreign,
    NoSize,
    NotSaved,
}

impl Refusal {
    fn answer(&self) -> (&'static str, &'static str, String) {
        let (status, text) = match self {
            Self::Unknown => ("404 Not Found", "Il n'y a rien ici."),
            Self::Unreadable => ("400 Bad Request", "Demande illisible."),
            Self::Foreign => ("403 Forbidden", "Ouvrez http://10.0.2.2 directement."),
            Self::NoSize => ("411 Length Required", "La taille du fichier manque."),
            Self::NotSaved => (
                "500 Internal Server Error",
                "Le PC n'a pas pu l'enregistrer.",
            ),
        };
        (status, "text/plain", format!("{text}\n"))
    }
}

impl Request {
    fn parse(headers: &str) -> Result<Self, Refusal> {
        let mut lines = headers.split("\r\n");
        let mut words = lines.next().unwrap_or_default().split(' ');
        let (Some(method), Some(path)) = (words.next(), words.next()) else {
            return Err(Refusal::Unreadable);
        };
        let fields: Vec<_> = lines.filter_map(|line| line.split_once(':')).collect();
        let field = |name: &str| {
            let found = fields
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name));
            found.map(|(_, value)| value.trim())
        };
        // Un site malveillant visité dans la VM ne doit rien déposer sur le PC, même
        // s'il se fait passer pour la passerelle.
        let origin = field("Origin").map(|origin| origin.strip_prefix("http://"));
        if field("Host") != Some(HOST) || origin.is_some_and(|origin| origin != Some(HOST)) {
            return Err(Refusal::Foreign);
        }
        match method {
            "GET" if path == "/" => Ok(Self::Page),
            "PUT" => {
                let size = field("Content-Length").ok_or(Refusal::NoSize)?;
                Ok(Self::File {
                    name: decode(path.trim_start_matches('/')).ok_or(Refusal::Unreadable)?,
                    size: size.parse().map_err(|_| Refusal::Unreadable)?,
                    waits: field("Expect").is_some(),
                })
            }
            _ => Err(Refusal::Unknown),
        }
    }
}

/// Lit un nom écrit comme dans une adresse web : « %20 » pour une espace.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        bytes.push(if byte == b'%' {
            let (digits, after) = rest.split_at_checked(2)?;
            rest = after;
            u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?
        } else {
            byte
        });
    }
    String::from_utf8(bytes).ok()
}

/// Enregistre le contenu, sous un nom provisoire jusqu'à ce qu'il soit entier.
fn receive(folder: &Path, name: &str, size: u64, content: impl Read) -> io::Result<PathBuf> {
    let (file, partial) = create_file(folder, &format!("{name}.partiel"))?;
    let result = fill(file, size, content)
        .and_then(|()| mark_as_foreign(&partial))
        .and_then(|()| {
            // Ce fichier vide réserve le nom, puis laisse sa place.
            let (_, path) = create_file(folder, name)?;
            fs::rename(&partial, &path)?;
            Ok(path)
        });
    if result.is_err() {
        let _ = delete(&partial);
    }
    result
}

fn fill(mut file: File, size: u64, mut content: impl Read) -> io::Result<()> {
    // Échoue tout de suite si la place manque.
    file.set_len(size)?;
    let mut buffer = vec![0; BLOCK];
    let mut left = size;
    while left > 0 {
        let wanted = left.min(BLOCK as u64) as usize;
        match content.read(&mut buffer[..wanted])? {
            0 => return Err(io::Error::other("l'envoi s'est interrompu")),
            len => {
                file.write_all(&buffer[..len])?;
                left -= len as u64;
            }
        }
    }
    Ok(())
}

/// Comme un navigateur : Windows préviendra avant de lancer un programme reçu.
fn mark_as_foreign(path: &Path) -> io::Result<()> {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        // Un disque externe au format FAT ne connaît pas cette marque.
        let _ = fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    fn request(text: &str) -> Result<Request, Refusal> {
        Request::parse(&text.replace('\n', "\r\n"))
    }

    #[test]
    fn requests_from_other_sites_are_refused() {
        assert_eq!(request("GET / HTTP/1.1\nhost: 10.0.2.2"), Ok(Request::Page));
        let put = "PUT /%C3%A9t%C3%A9%201.txt HTTP/1.1\nHost: 10.0.2.2\nContent-Length: 5\n";
        let expected = |waits| {
            Ok(Request::File {
                name: "été 1.txt".into(),
                size: 5,
                waits,
            })
        };
        assert_eq!(request(put), expected(false));
        let ours = format!("{put}Origin: http://10.0.2.2\nExpect: 100-continue");
        assert_eq!(request(&ours), expected(true));
        for origin in ["http://example.com", "null", "https://10.0.2.2"] {
            let other = format!("{put}Origin: {origin}");
            assert_eq!(request(&other), Err(Refusal::Foreign), "{origin}");
        }
        let renamed = put.replace("10.0.2.2", "piege.example");
        assert_eq!(request(&renamed), Err(Refusal::Foreign));
        for (text, refusal) in [
            ("", Refusal::Unreadable),
            ("GET /a HTTP/1.1\nHost: 10.0.2.2", Refusal::Unknown),
            ("OPTIONS / HTTP/1.1\nHost: 10.0.2.2", Refusal::Unknown),
            ("PUT /a HTTP/1.1\nHost: 10.0.2.2", Refusal::NoSize),
            (
                "PUT /%F HTTP/1.1\nHost: 10.0.2.2\nContent-Length: 1",
                Refusal::Unreadable,
            ),
            (
                "PUT /a HTTP/1.1\nHost: 10.0.2.2\nContent-Length: -1",
                Refusal::Unreadable,
            ),
        ] {
            assert_eq!(request(text), Err(refusal), "{text}");
        }
    }

    #[test]
    fn dropped_files_arrive_whole_or_not_at_all() {
        let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
        let name = format!("vmstudio-{}-depot", std::process::id());
        let root = std::path::absolute(tests).unwrap().join(name);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let service = service(root.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                service(stream.unwrap());
            }
        });
        let ask = |head: &str, body: &[u8]| {
            let mut stream = TcpStream::connect(address).unwrap();
            write!(stream, "{head} HTTP/1.1\r\nHost: 10.0.2.2\r\n").unwrap();
            write!(stream, "Content-Length: {}\r\n\r\n", body.len().max(3)).unwrap();
            stream.write_all(body).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        };
        assert!(ask("GET /", b"").ends_with(PAGE));
        let big: Vec<u8> = (0..300_000_u32).map(|i| (i / 7) as u8).collect();
        for _ in 0..2 {
            assert!(ask("PUT /..%2F..%2Fa.exe", &big).starts_with("HTTP/1.1 201"));
        }
        // Interrompu en route : rien ne reste.
        assert!(ask("PUT /b", b"bb").starts_with("HTTP/1.1 500"));

        let mut names: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["a (2).exe", "a.exe"]);
        assert!(fs::read(root.join("a.exe")).unwrap() == big);
        #[cfg(windows)]
        {
            let mark = fs::read_to_string(root.join("a (2).exe:Zone.Identifier"));
            assert!(mark.unwrap().contains("ZoneId=3"));
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
