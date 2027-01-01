//! Fichiers envoyés par l'hôte dans la VM, à la demande de l'utilisateur.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::delete;
use crate::protocol::{self, FileStatus};

/// Un port série est lent : au-delà, mieux vaut le dossier partagé.
pub const MAX_SERIAL_FILE: u64 = 10 << 20;
/// Délai pour que la VM accepte un fichier, ou confirme l'avoir reçu.
const PATIENCE: Duration = Duration::from_secs(20);
/// Taille d'un envoi, celle des autres programmes de ce protocole.
const BLOCK: usize = 64 << 10;
const NO_FOLDER: &str = "un dossier ne s'envoie pas ; utilisez le dossier partagé";

/// Où en sont les envois demandés.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    /// Part envoyée, en pour cent.
    Sending(u8),
    /// Tout est arrivé dans le dossier des téléchargements de la VM.
    Received,
    /// La raison est sur la sortie d'erreur.
    Failed,
}

struct Upload {
    id: u32,
    name: String,
    file: File,
    size: u64,
    sent: u64,
    stage: Stage,
}

enum Stage {
    Waiting,
    /// La VM n'a pas encore répondu à l'annonce, faite à cet instant.
    Announced(Instant),
    Sending,
    /// Tout est parti à cet instant, sans confirmation pour l'instant.
    Sent(Instant),
}

/// Fichiers à envoyer, l'un après l'autre.
#[derive(Default)]
pub struct Outbox {
    uploads: VecDeque<Upload>,
    last_id: u32,
    /// Octets des envois déjà finis, depuis que la liste était vide.
    finished: u64,
    has_failed: bool,
    news: Option<Transfer>,
}

impl Outbox {
    pub fn is_empty(&self) -> bool {
        self.uploads.is_empty()
    }

    pub fn add(&mut self, path: &Path, max_size: u64) {
        match self.open(path, max_size) {
            Ok(upload) => self.uploads.push_back(upload),
            Err(reason) => {
                self.fail(&path.display().to_string(), &reason);
                self.conclude();
            }
        }
    }

    fn open(&mut self, path: &Path, max_size: u64) -> Result<Upload, String> {
        if path.is_dir() {
            return Err(NO_FOLDER.into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        if size > max_size {
            let max = max_size >> 20;
            return Err(format!(
                "plus de {max} Mio ; utilisez le dossier partagé, bien plus rapide"
            ));
        }
        self.last_id = self.last_id.wrapping_add(1);
        let name = path.file_name().unwrap_or_default();
        Ok(Upload {
            id: self.last_id,
            name: name.to_string_lossy().into_owned(),
            size,
            file,
            sent: 0,
            stage: Stage::Waiting,
        })
    }

    fn fail(&mut self, name: &str, reason: &str) {
        eprintln!("Envoi de {name} dans la VM impossible : {reason}");
        self.has_failed = true;
    }

    /// La VM a encore de quoi lire : son silence est normal.
    pub fn wait_longer(&mut self) {
        if let Some(upload) = self.uploads.front_mut()
            && let Stage::Announced(since) | Stage::Sent(since) = &mut upload.stage
        {
            *since = Instant::now();
        }
    }

    /// Abandonne tout : plus personne n'écoute.
    pub fn clear(&mut self, reason: &str) {
        while let Some(upload) = self.uploads.pop_front() {
            self.fail(&upload.name, reason);
        }
        self.conclude();
    }

    /// Annonce le résultat une fois la liste vide.
    fn conclude(&mut self) {
        if self.uploads.is_empty() {
            self.finished = 0;
            self.news = Some(match std::mem::take(&mut self.has_failed) {
                true => Transfer::Failed,
                false => Transfer::Received,
            });
        }
    }

    /// Prochain message à transmettre, s'il y en a un.
    pub fn next(&mut self) -> Option<Vec<u8>> {
        let upload = self.uploads.front_mut()?;
        let message = match upload.stage {
            Stage::Waiting => {
                upload.stage = Stage::Announced(Instant::now());
                protocol::start_file(upload.id, &upload.name, upload.size)
            }
            Stage::Announced(since) | Stage::Sent(since) => {
                if since.elapsed() > PATIENCE {
                    self.end(Err(
                        "la VM ne répond pas ; ses outils sont peut-être trop anciens",
                    ));
                }
                return None;
            }
            Stage::Sending => {
                // Un fichier qui grandit pendant l'envoi garde la taille annoncée.
                let left = upload.size - upload.sent;
                let mut block = vec![0; left.min(BLOCK as u64) as usize];
                if let Err(e) = upload.file.read_exact(&mut block) {
                    let id = upload.id;
                    self.end(Err(&e.to_string()));
                    return Some(protocol::file_status(id, FileStatus::Cancelled));
                }
                upload.sent += block.len() as u64;
                if upload.sent == upload.size {
                    upload.stage = Stage::Sent(Instant::now());
                }
                protocol::file_data(upload.id, &block)
            }
        };
        self.progress();
        Some(message)
    }

    fn progress(&mut self) {
        let sent = self.uploads.front().map_or(0, |upload| upload.sent);
        let total: u64 = self.uploads.iter().map(|upload| upload.size).sum();
        let percent = (self.finished + sent) * 100 / (self.finished + total).max(1);
        self.news = Some(Transfer::Sending(percent as u8));
    }

    fn end(&mut self, result: Result<(), &str>) {
        let Some(upload) = self.uploads.pop_front() else {
            return;
        };
        self.finished += upload.size;
        if let Err(reason) = result {
            self.fail(&upload.name, reason);
        }
        self.conclude();
    }

    pub fn answered(&mut self, id: u32, status: FileStatus) {
        let Some(upload) = self.uploads.front_mut().filter(|upload| upload.id == id) else {
            return;
        };
        let reason = match status {
            FileStatus::Ready => {
                if matches!(upload.stage, Stage::Announced(_)) {
                    upload.stage = Stage::Sending;
                }
                return;
            }
            FileStatus::Received if matches!(upload.stage, Stage::Sent(_)) => {
                return self.end(Ok(()));
            }
            FileStatus::Received | FileStatus::Failed => "la VM n'a pas pu l'enregistrer",
            FileStatus::Cancelled => "la VM l'a refusé",
            FileStatus::NoSpace => "il n'y a pas assez de place dans la VM",
            FileStatus::Locked => "la session de la VM est verrouillée",
            FileStatus::NoDesktop => "aucun bureau n'est ouvert dans la VM",
            FileStatus::Disabled => "la VM n'accepte pas de fichiers",
        };
        self.end(Err(reason));
    }

    /// Ce qui a changé depuis le dernier appel.
    pub fn take_news(&mut self) -> Option<Transfer> {
        self.news.take()
    }
}

struct Arriving {
    id: u32,
    file: File,
    path: PathBuf,
    left: u64,
}

/// Dossier où la VM range les fichiers reçus.
pub struct Inbox {
    folder: PathBuf,
    arriving: Option<Arriving>,
}

impl Inbox {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            arriving: None,
        }
    }

    pub fn start(&mut self, id: u32, name: &str, size: u64) -> FileStatus {
        self.cancel();
        let Ok((file, path)) = create_file(&self.folder, name) else {
            return FileStatus::Failed;
        };
        let has_room = file.set_len(size).is_ok();
        self.arriving = Some(Arriving {
            id,
            file,
            path,
            left: size,
        });
        if !has_room {
            self.cancel();
            return FileStatus::NoSpace;
        }
        FileStatus::Ready
    }

    /// Réponse à donner, s'il en faut une.
    pub fn receive(&mut self, id: u32, data: &[u8]) -> Option<FileStatus> {
        let arriving = self.arriving.as_mut().filter(|file| file.id == id)?;
        let len = data.len() as u64;
        if len > arriving.left || arriving.file.write_all(data).is_err() {
            self.cancel();
            return Some(FileStatus::Failed);
        }
        arriving.left -= len;
        if arriving.left > 0 {
            return None;
        }
        self.arriving = None;
        Some(FileStatus::Received)
    }

    /// Efface un fichier arrivé à moitié.
    pub fn cancel(&mut self) {
        if let Some(Arriving { file, path, .. }) = self.arriving.take() {
            drop(file);
            let _ = delete(&path);
        }
    }
}

/// Nom sans dossier, permis par Windows.
fn safe_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let is_forbidden = |c: char| c.is_control() || "<>:\"|?*".contains(c);
    let name = name.replace(is_forbidden, "_");
    let name = name.trim_end_matches(['.', ' ']);
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let is_port = (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4;
    let is_device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str());
    match name {
        "" => "fichier".into(),
        name if is_device || is_port => format!("_{name}"),
        name => name.into(),
    }
}

/// Crée un fichier dont l'autre côté a choisi le nom, toujours dans ce dossier. N'écrase
/// jamais rien : « a.txt » devient au besoin « a (2).txt ».
pub fn create_file(folder: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    let name = safe_name(name);
    std::fs::create_dir_all(folder)?;
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name.as_str(), String::new()),
    };
    let mut number = 1;
    loop {
        let path = match number {
            1 => folder.join(&name),
            number => folder.join(format!("{stem} ({number}){extension}")),
        };
        match File::create_new(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => number += 1,
            result => return result.map(|file| (file, path)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc::channel;

    use super::*;
    use crate::{Link, Side};

    #[test]
    fn received_names_stay_in_their_folder() {
        for (name, safe) in [
            ("été 1.txt", "été 1.txt"),
            ("../../a.exe", "a.exe"),
            ("C:\\Windows\\b", "b"),
            ("a:b?.txt. ", "a_b_.txt"),
            ("con.txt", "_con.txt"),
            ("COM1", "_COM1"),
            ("commun", "commun"),
            ("..", "fichier"),
            ("/", "fichier"),
        ] {
            assert_eq!(safe_name(name), safe);
        }
    }

    #[test]
    fn files_arrive_whole_and_overwrite_nothing() {
        let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
        let name = format!("vmstudio-{}-envoi", std::process::id());
        let root = std::path::absolute(tests).unwrap().join(name);
        let (from, to) = (root.join("pc"), root.join("vm"));
        fs::create_dir_all(&from).unwrap();
        let big: Vec<u8> = (0..300_000_u32).map(|i| (i / 7) as u8).collect();
        fs::write(from.join("été 1.bin"), &big).unwrap();
        fs::write(from.join("vide"), "").unwrap();
        let huge = File::create(from.join("énorme")).unwrap();
        huge.set_len(MAX_SERIAL_FILE + 1).unwrap();
        drop(huge);

        // Sans presse-papiers partagé : l'envoi est une demande à part.
        let (sender, from_host) = channel();
        let to_guest = move |data: &[u8]| sender.send(data.to_vec()).unwrap();
        let (sender, from_guest) = channel();
        let to_host = move |data: &[u8]| sender.send(data.to_vec()).unwrap();
        let mut host = Link::new(Side::SerialHost, None, Box::new(to_guest));
        let mut guest = Link::new(Side::SerialGuest, None, Box::new(to_host));
        guest.receive_files(to.clone());
        let settle = |host: &mut Link, guest: &mut Link| {
            let mut news = Vec::new();
            loop {
                news.extend(host.push_files());
                let (to_guest, to_host) = (from_host.try_recv(), from_guest.try_recv());
                if to_guest.is_err() && to_host.is_err() {
                    return news;
                }
                to_guest.iter().for_each(|data| guest.received(data));
                to_host.iter().for_each(|data| host.received(data));
            }
        };

        // La VM n'écoute pas encore.
        host.opened(true);
        host.send_file(&from.join("vide"));
        assert_eq!(settle(&mut host, &mut guest), [Transfer::Failed]);
        guest.opened(true);
        settle(&mut host, &mut guest);

        host.send_file(&from.join("été 1.bin"));
        host.send_file(&from.join("vide"));
        let news = settle(&mut host, &mut guest);
        assert_eq!(news[0], Transfer::Sending(0));
        assert_eq!(news.last(), Some(&Transfer::Received));
        host.send_file(&from.join("été 1.bin"));
        let news = settle(&mut host, &mut guest);
        assert_eq!(news.last(), Some(&Transfer::Received));
        for name in ["été 1.bin", "été 1 (2).bin"] {
            assert!(fs::read(to.join(name)).unwrap() == big, "{name}");
        }
        assert_eq!(fs::read(to.join("vide")).unwrap(), b"");

        for refused in ["énorme", "absent", ""] {
            host.send_file(&from.join(refused));
            let news = settle(&mut host, &mut guest);
            assert_eq!(news, [Transfer::Failed], "{refused}");
        }

        // La VM s'arrête au milieu d'un envoi : rien ne reste à moitié.
        host.send_file(&from.join("été 1.bin"));
        assert_eq!(host.push_files(), Some(Transfer::Sending(0)));
        guest.received(&from_host.try_recv().unwrap());
        assert_eq!(fs::read_dir(&to).unwrap().count(), 4);
        host.opened(false);
        guest.opened(false);
        assert_eq!(host.push_files(), Some(Transfer::Failed));
        assert_eq!(fs::read_dir(&to).unwrap().count(), 3);

        // Un hôte refuse tout fichier de la VM.
        while from_host.try_recv().is_ok() {}
        host.received(&protocol::start_file(1, "a", 1));
        host.received(&protocol::file_data(1, b"a"));
        let refusal = protocol::file_status(1, FileStatus::Disabled);
        assert_eq!(from_host.try_iter().collect::<Vec<_>>(), [refusal]);
        fs::remove_dir_all(&root).unwrap();
    }
}
