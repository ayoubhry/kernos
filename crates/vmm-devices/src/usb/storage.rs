//! Clé ou disque USB (classe « Mass Storage », transport « Bulk-Only »), dont les
//! secteurs sont ceux d'un disque de l'hôte.
//!
//! Une clé peut mettre des secondes à répondre : un thread à part lit et écrit, et
//! la VM continue pendant ce temps.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::mpsc::{Receiver, Sender, channel};

const COMMAND_LEN: usize = 31;
const COMMAND_SIGNATURE: [u8; 4] = *b"USBC";
const STATUS_SIGNATURE: [u8; 4] = *b"USBS";
/// Au-delà, une demande est refusée ; les systèmes se limitent à 1 Mio environ.
const MAX_TRANSFER: u64 = 32 << 20;

const PASSED: u8 = 0;
const FAILED: u8 = 1;
/// La commande et le sens des données ne vont pas ensemble.
const PHASE_ERROR: u8 = 2;

/// Explications données par SCSI : genre, puis détail.
type Sense = (u8, u8);
const NO_SENSE: Sense = (0, 0);
const NOT_READY: Sense = (2, 0x3A);
const READ_ERROR: Sense = (3, 0x11);
const WRITE_ERROR: Sense = (3, 0x0C);
const UNKNOWN_COMMAND: Sense = (5, 0x20);
const OUT_OF_RANGE: Sense = (5, 0x21);
const INVALID_FIELD: Sense = (5, 0x24);
const NO_SUCH_UNIT: Sense = (5, 0x25);
const WRITE_PROTECTED: Sense = (7, 0x27);

/// Disque de l'hôte confié à une VM.
pub struct UsbDisk {
    /// Lu et écrit par secteurs entiers.
    pub file: File,
    pub size: u64,
    pub sector: u32,
    pub read_only: bool,
    pub name: String,
    /// Reçoit le fichier une fois la dernière écriture terminée.
    pub on_release: Box<dyn FnOnce(File) + Send>,
}

enum Job {
    Read { offset: u64, len: usize },
    Write { offset: u64, data: Vec<u8> },
    Flush,
}

/// Ce qu'une commande demande.
enum Action {
    Answer(Vec<u8>),
    Done,
    Fail(Sense),
    Read { offset: u64, len: u64 },
    Write { offset: u64, len: u64 },
    Flush,
}

enum Phase {
    /// Attend une commande, peut-être déjà reçue en partie.
    Command(Vec<u8>),
    /// Le thread du disque travaille.
    Working,
    /// Envoie ces octets, complétés par des zéros jusqu'à `total`.
    Send {
        data: Vec<u8>,
        at: u64,
        total: u64,
    },
    /// Reçoit encore `left` octets. Sans emplacement, ils ne servent à rien.
    Receive {
        offset: Option<u64>,
        data: Vec<u8>,
        left: u64,
    },
    Status,
    /// Commande incompréhensible : rien ne passe avant une remise à zéro.
    Broken,
}

/// Résultat d'un travail : les données lues, ou l'erreur de l'hôte.
pub type Outcome = io::Result<Vec<u8>>;

/// Le canal doit s'arrêter sur une erreur.
#[derive(Debug, PartialEq, Eq)]
pub struct Stall;

pub struct Storage {
    jobs: Sender<(u64, Job)>,
    size: u64,
    sector: u32,
    read_only: bool,
    name: String,
    serial: String,
    configuration: u8,
    phase: Phase,
    /// Numéro du travail attendu : le résultat d'un autre arrive trop tard.
    ticket: u64,
    tag: [u8; 4],
    /// Octets que la VM attend du travail en cours.
    tail: u64,
    /// Octets annoncés par la VM mais sans valeur.
    residue: u32,
    status: u8,
    sense: Sense,
}

/// Exécute les travaux d'un disque jusqu'à ce qu'il soit débranché.
pub struct Worker {
    jobs: Receiver<(u64, Job)>,
    file: File,
    on_release: Box<dyn FnOnce(File) + Send>,
}

impl Worker {
    /// `report` reçoit chaque résultat, et renvoie faux si le disque a disparu.
    pub fn run(mut self, mut report: impl FnMut(u64, Outcome) -> bool) {
        while let Ok((ticket, job)) = self.jobs.recv() {
            if !report(ticket, perform(&mut self.file, job)) {
                break;
            }
        }
        let _ = self.file.sync_data();
        (self.on_release)(self.file);
    }
}

fn perform(file: &mut File, job: Job) -> Outcome {
    match job {
        Job::Read { offset, len } => {
            let mut data = vec![0; len];
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut data)?;
            Ok(data)
        }
        Job::Write { offset, data } => {
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(&data)?;
            Ok(Vec::new())
        }
        Job::Flush => file.sync_data().map(|()| Vec::new()),
    }
}

/// La clé a été retirée du PC.
pub fn is_gone(error: &io::Error) -> bool {
    const NOT_READY: i32 = 21;
    const NO_SUCH_DEVICE: i32 = 433;
    const NO_MEDIA: i32 = 1112;
    const NOT_CONNECTED: i32 = 1167;
    let code = error.raw_os_error();
    cfg!(windows)
        && matches!(
            code,
            Some(NOT_READY | NO_SUCH_DEVICE | NO_MEDIA | NOT_CONNECTED)
        )
}

/// Nombre écrit à l'envers de l'habitude du PC, comme partout dans SCSI.
fn number(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |number, byte| number << 8 | u64::from(*byte))
}

/// Texte d'un champ de longueur fixe, complété par des espaces.
fn field<const N: usize>(text: &str) -> [u8; N] {
    let mut bytes = [b' '; N];
    let visible = text.bytes().filter(|byte| matches!(byte, b' '..=b'~'));
    bytes
        .iter_mut()
        .zip(visible)
        .for_each(|(place, byte)| *place = byte);
    bytes
}

impl Storage {
    /// Prépare un disque et le thread qui doit le servir. `port` distingue deux
    /// clés de la même VM.
    pub fn new(disk: UsbDisk, port: usize) -> (Self, Worker) {
        let (tx, rx) = channel();
        let this = Self {
            jobs: tx,
            size: disk.size,
            sector: disk.sector,
            read_only: disk.read_only,
            name: disk.name,
            // La norme demande au moins 12 chiffres ou lettres de A à F.
            serial: format!("4B45524E4F53{port:04X}"),
            configuration: 0,
            phase: Phase::Command(Vec::new()),
            ticket: 0,
            tag: [0; 4],
            tail: 0,
            residue: 0,
            status: PASSED,
            sense: NO_SENSE,
        };
        let worker = Worker {
            jobs: rx,
            file: disk.file,
            on_release: disk.on_release,
        };
        (this, worker)
    }

    pub fn reset(&mut self) {
        self.configuration = 0;
        self.restart();
    }

    /// Oublie la commande en cours.
    fn restart(&mut self) {
        self.ticket += 1;
        self.phase = Phase::Command(Vec::new());
    }

    /// Répond à une requête de contrôle ; `None` la refuse.
    pub fn control(&mut self, setup: [u8; 8]) -> Option<Vec<u8>> {
        let [kind, request, low, high, _, _, len_low, len_high] = setup;
        let mut answer = match (kind, request) {
            (0x80, 0x00) => vec![1, 0],
            (0x81 | 0x82, 0x00) => vec![0, 0],
            (0x80, 0x06) => self.descriptor(high, low)?,
            (0x80, 0x08) => vec![self.configuration],
            (0x00, 0x09) => {
                self.configuration = low;
                Vec::new()
            }
            (0x81, 0x0A) => vec![0],
            (0x01, 0x0B) | (0x00..=0x02, 0x01 | 0x03) => Vec::new(),
            // Un seul disque par clé.
            (0xA1, 0xFE) => vec![0],
            (0x21, 0xFF) => {
                self.restart();
                Vec::new()
            }
            _ => return None,
        };
        answer.truncate(u16::from_le_bytes([len_low, len_high]).into());
        Some(answer)
    }

    fn descriptor(&self, kind: u8, index: u8) -> Option<Vec<u8>> {
        Some(match (kind, index) {
            // USB 2.0, identifiants réservés aux essais, trois textes.
            (1, _) => vec![18, 1, 0, 2, 0, 0, 0, 64, 0x09, 0x12, 3, 0, 0, 1, 1, 2, 3, 1],
            (2, _) => {
                let mut all = vec![9, 2, 32, 0, 1, 1, 0, 0xC0, 0];
                // Stockage, commandes SCSI, transport « Bulk-Only ».
                all.extend([9, 4, 0, 0, 2, 8, 6, 0x50, 0]);
                all.extend([7, 5, 0x81, 2, 0, 2, 0]);
                all.extend([7, 5, 0x02, 2, 0, 2, 0]);
                all
            }
            (3, 0) => vec![4, 3, 0x09, 0x04],
            (3, 1..=3) => {
                let text = ["Kernos", &self.name, &self.serial][usize::from(index) - 1];
                let text: Vec<u8> = text
                    .encode_utf16()
                    .take(100)
                    .flat_map(u16::to_le_bytes)
                    .collect();
                let mut all = vec![2 + text.len() as u8, 3];
                all.extend(text);
                all
            }
            // Ce qu'elle serait à la vitesse d'avant.
            (6, _) => vec![10, 6, 0, 2, 0, 0, 0, 64, 1, 0],
            _ => return None,
        })
    }

    /// Vrai si des octets de la VM sont attendus.
    pub fn is_listening(&self) -> bool {
        matches!(
            self.phase,
            Phase::Command(_) | Phase::Receive { .. } | Phase::Broken
        )
    }

    /// Reçoit des octets de la VM.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), Stall> {
        match &mut self.phase {
            Phase::Command(received) => {
                received.extend(bytes.iter().take(COMMAND_LEN + 1));
                if received.len() < COMMAND_LEN {
                    return Ok(());
                }
                let received = std::mem::take(received);
                let Ok(command) = <[u8; COMMAND_LEN]>::try_from(received) else {
                    self.phase = Phase::Broken;
                    return Err(Stall);
                };
                self.begin(&command)
            }
            Phase::Receive { offset, data, left } => {
                *left = left.saturating_sub(bytes.len() as u64);
                if offset.is_some() {
                    data.extend(bytes);
                }
                if *left > 0 {
                    return Ok(());
                }
                match *offset {
                    Some(offset) => {
                        let data = std::mem::take(data);
                        self.tail = 0;
                        self.work(Job::Write { offset, data });
                    }
                    None => self.phase = Phase::Status,
                }
                Ok(())
            }
            Phase::Broken => Err(Stall),
            _ => Ok(()),
        }
    }

    /// Octets à envoyer à la VM, `len` au plus, et vrai si l'envoi est complet.
    /// `None` tant que rien n'est prêt.
    pub fn pull(&mut self, len: usize) -> Option<Result<(Vec<u8>, bool), Stall>> {
        match &mut self.phase {
            Phase::Send { data, at, total } => {
                let len = (*total - *at).min(len as u64);
                let start = (*at).min(data.len() as u64) as usize;
                let end = (*at + len).min(data.len() as u64) as usize;
                let mut part = data[start..end].to_vec();
                part.resize(len as usize, 0);
                *at += len;
                let is_over = *at == *total;
                if is_over {
                    self.phase = Phase::Status;
                }
                Some(Ok((part, is_over)))
            }
            Phase::Status => {
                let mut status = STATUS_SIGNATURE.to_vec();
                status.extend(self.tag);
                status.extend(self.residue.to_le_bytes());
                status.push(self.status);
                status.truncate(len);
                self.phase = Phase::Command(Vec::new());
                Some(Ok((status, true)))
            }
            Phase::Broken => Some(Err(Stall)),
            _ => None,
        }
    }

    fn work(&mut self, job: Job) {
        self.ticket += 1;
        self.phase = Phase::Working;
        // Le thread vit autant que ce disque.
        let _ = self.jobs.send((self.ticket, job));
    }

    fn begin(&mut self, command: &[u8; COMMAND_LEN]) -> Result<(), Stall> {
        let (header, block) = command.split_at(15);
        if header[..4] != COMMAND_SIGNATURE {
            self.phase = Phase::Broken;
            return Err(Stall);
        }
        self.tag = [header[4], header[5], header[6], header[7]];
        let total = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        let (is_input, unit) = (header[12] & 0x80 != 0, header[13] & 0xF);
        let action = match unit {
            0 => self.command(block),
            _ => Action::Fail(NO_SUCH_UNIT),
        };
        if !matches!(action, Action::Fail(_)) {
            self.sense = NO_SENSE;
        }
        let wanted = u64::from(total);
        self.residue = total;
        self.status = PASSED;
        let mut answer = Vec::new();
        match action {
            Action::Answer(mut data) => {
                data.truncate(total as usize);
                if is_input || total == 0 {
                    self.residue = total - data.len() as u32;
                    answer = data;
                } else {
                    self.status = PHASE_ERROR;
                }
            }
            Action::Done => {}
            Action::Fail(sense) => (self.sense, self.status) = (sense, FAILED),
            Action::Read { len, .. } | Action::Write { len, .. } if len > MAX_TRANSFER => {
                (self.sense, self.status) = (INVALID_FIELD, FAILED);
            }
            Action::Read { len: 0, .. } | Action::Write { len: 0, .. } => {}
            Action::Read { offset, len } if is_input && len <= wanted => {
                self.residue = total - len as u32;
                let len = len as usize;
                // Le reste de la demande attend le résultat.
                self.work(Job::Read { offset, len });
                self.tail = wanted;
                return Ok(());
            }
            Action::Write { offset, len } if !is_input && len == wanted => {
                self.residue = 0;
                self.phase = Phase::Receive {
                    offset: Some(offset),
                    data: Vec::with_capacity(len as usize),
                    left: wanted,
                };
                return Ok(());
            }
            Action::Read { .. } | Action::Write { .. } => self.status = PHASE_ERROR,
            Action::Flush if total == 0 => {
                self.work(Job::Flush);
                self.tail = 0;
                return Ok(());
            }
            Action::Flush => self.status = PHASE_ERROR,
        }
        self.phase = match (total, is_input) {
            (0, _) => Phase::Status,
            (_, true) => Phase::Send {
                data: answer,
                at: 0,
                total: wanted,
            },
            (_, false) => Phase::Receive {
                offset: None,
                data: Vec::new(),
                left: wanted,
            },
        };
        Ok(())
    }

    /// Prend acte d'un travail terminé.
    pub fn finish(&mut self, ticket: u64, outcome: Outcome) {
        if ticket != self.ticket || !matches!(self.phase, Phase::Working) {
            return;
        }
        let total = self.tail;
        let data = outcome.unwrap_or_else(|error| {
            self.status = FAILED;
            self.residue = total as u32;
            self.sense = match total {
                _ if is_gone(&error) => NOT_READY,
                0 => WRITE_ERROR,
                _ => READ_ERROR,
            };
            Vec::new()
        });
        self.phase = match total {
            0 => Phase::Status,
            _ => Phase::Send { data, at: 0, total },
        };
    }

    /// Place et longueur d'une lecture ou d'une écriture, en octets.
    fn range(&self, block: u64, count: u64) -> Result<(u64, u64), Sense> {
        let sector = u64::from(self.sector);
        let end = block.checked_add(count).ok_or(OUT_OF_RANGE)?;
        match end <= self.size / sector {
            true => Ok((block * sector, count * sector)),
            false => Err(OUT_OF_RANGE),
        }
    }

    fn command(&mut self, block: &[u8]) -> Action {
        let transfer = |range: Result<(u64, u64), Sense>, write: bool| match range {
            Err(sense) => Action::Fail(sense),
            Ok(_) if write && self.read_only => Action::Fail(WRITE_PROTECTED),
            Ok((offset, len)) if write => Action::Write { offset, len },
            Ok((offset, len)) => Action::Read { offset, len },
        };
        let sector = self.sector.to_be_bytes();
        let last = self.size / u64::from(self.sector) - 1;
        // La plus grande valeur renvoie vers la commande longue.
        let short_last = u32::try_from(last).unwrap_or(u32::MAX).to_be_bytes();
        let protection = u8::from(self.read_only) << 7;
        match block[0] {
            // Prêt ; démarrer ou éjecter ; verrouiller ; vérifier.
            0x00 | 0x1B | 0x1E | 0x2F => Action::Done,
            0x03 => {
                let (key, detail) = std::mem::replace(&mut self.sense, NO_SENSE);
                let mut sense = vec![0; 18];
                (sense[0], sense[2], sense[7], sense[12]) = (0x70, key, 10, detail);
                Action::Answer(sense)
            }
            0x12 if block[1] & 1 != 0 => match block[2] {
                0x00 => Action::Answer(vec![0, 0, 0, 2, 0, 0x80]),
                0x80 => {
                    let mut page = vec![0, 0x80, 0, self.serial.len() as u8];
                    page.extend(self.serial.bytes());
                    Action::Answer(page)
                }
                _ => Action::Fail(INVALID_FIELD),
            },
            0x12 => {
                // Disque amovible, réponse de 36 octets.
                let mut inquiry = vec![0, 0x80, 4, 2, 31, 0, 0, 0];
                inquiry.extend(field::<8>("Kernos"));
                inquiry.extend(field::<16>(&self.name));
                inquiry.extend(*b"1.0 ");
                Action::Answer(inquiry)
            }
            0x1A => Action::Answer(vec![3, 0, protection, 0]),
            0x5A => Action::Answer(vec![0, 6, 0, protection, 0, 0, 0, 0]),
            0x23 => {
                let count = u32::try_from(last + 1).unwrap_or(u32::MAX).to_be_bytes();
                let [_, a, b, c] = sector;
                let mut list = vec![0, 0, 0, 8];
                list.extend(count);
                list.extend([2, a, b, c]);
                Action::Answer(list)
            }
            0x25 => Action::Answer([short_last, sector].concat()),
            0x9E if block[1] & 0x1F == 0x10 => {
                let mut capacity = last.to_be_bytes().to_vec();
                capacity.extend(sector);
                capacity.resize(32, 0);
                Action::Answer(capacity)
            }
            0xA0 => Action::Answer(vec![0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            code @ (0x08 | 0x0A) => {
                // Zéro veut dire 256 dans cette ancienne forme.
                let count = match block[4] {
                    0 => 256,
                    count => count.into(),
                };
                let start = number(&block[1..4]) & 0x1F_FFFF;
                transfer(self.range(start, count), code == 0x0A)
            }
            code @ (0x28 | 0x2A) => {
                let range = self.range(number(&block[2..6]), number(&block[7..9]));
                transfer(range, code == 0x2A)
            }
            code @ (0xA8 | 0xAA) => {
                let range = self.range(number(&block[2..6]), number(&block[6..10]));
                transfer(range, code == 0xAA)
            }
            code @ (0x88 | 0x8A) => {
                let range = self.range(number(&block[2..10]), number(&block[10..14]));
                transfer(range, code == 0x8A)
            }
            0x35 | 0x91 => Action::Flush,
            _ => Action::Fail(UNKNOWN_COMMAND),
        }
    }
}
