//! Protocole de `spice-vdagent`, le programme que les bureaux Linux utilisent
//! déjà pour partager leur presse-papiers, suivre la taille de la fenêtre et
//! recevoir des fichiers.

use crate::{Content, Format};

/// Un texte plus long n'est pas échangé.
pub const MAX_TEXT: usize = 8 << 20;
/// Une image plus lourde non plus.
pub const MAX_IMAGE: usize = 24 << 20;

/// Les messages voyagent en morceaux : destinataire et longueur, puis contenu.
const CHUNK_HEADER: usize = 8;
const MAX_CHUNK: usize = 2048;
const CLIENT_PORT: u32 = 1;

/// Version, type, champ libre de 8 octets et longueur.
const MESSAGE_HEADER: usize = 20;
const VERSION: u32 = 1;

const MONITORS: u32 = 2;
const CLIPBOARD: u32 = 4;
const CAPABILITIES: u32 = 6;
const GRAB: u32 = 7;
const REQUEST: u32 = 8;
const RELEASE: u32 = 9;
const FILE_START: u32 = 10;
const FILE_STATUS: u32 = 11;
const FILE_DATA: u32 = 12;

/// Taille de l'écran.
const CAN_MONITORS: u32 = 1 << 1;
/// Presse-papiers dont le contenu n'est envoyé que sur demande.
const CAN_CLIPBOARD_BY_DEMAND: u32 = 1 << 5;

const NO_DATA: u32 = 0;
const UTF8_TEXT: u32 = 1;
const PNG: u32 = 2;

/// Titre de la description d'un fichier, au format des fichiers `.ini`.
const FILE_SECTION: &str = "[vdagent-file-xfer]";

impl Format {
    fn code(self) -> u32 {
        match self {
            Self::Text => UTF8_TEXT,
            Self::Image => PNG,
        }
    }

    fn from_code(code: u32) -> Option<Self> {
        let mut formats = [Self::Text, Self::Image].into_iter();
        formats.find(|format| format.code() == code)
    }
}

/// Réponse de qui reçoit un fichier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    /// Le contenu peut suivre.
    Ready,
    Cancelled,
    Failed,
    /// Le fichier est arrivé entier.
    Received,
    NoSpace,
    Locked,
    /// Le programme du bureau ne tourne pas.
    NoDesktop,
    Disabled,
}

impl FileStatus {
    /// Dans l'ordre de leurs numéros.
    const ALL: [Self; 8] = [
        Self::Ready,
        Self::Cancelled,
        Self::Failed,
        Self::Received,
        Self::NoSpace,
        Self::Locked,
        Self::NoDesktop,
        Self::Disabled,
    ];
}

/// Ce que dit l'autre côté.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// Il est prêt ; vrai s'il attend la même annonce de notre part.
    Ready(bool),
    /// On y a copié quelque chose, disponible sous ces formes.
    Offers(Vec<Format>),
    /// Quelqu'un y colle ce que nous avons proposé.
    Wants(Format),
    Gives(Content),
    /// Taille que l'hôte voudrait pour l'écran.
    Screen((u32, u32)),
    /// Un fichier arrive, si nous l'acceptons.
    FileStart {
        id: u32,
        name: String,
        size: u64,
    },
    FileData {
        id: u32,
        data: Vec<u8>,
    },
    FileStatus {
        id: u32,
        status: FileStatus,
    },
}

/// Reconstitue les messages à partir du flux d'octets.
#[derive(Default)]
pub struct Decoder {
    chunks: Vec<u8>,
    message: Vec<u8>,
    /// Reste d'un message trop long, à ignorer.
    skipped: usize,
}

impl Decoder {
    pub fn decode(&mut self, data: &[u8]) -> Vec<Message> {
        self.chunks.extend(data);
        let mut messages = Vec::new();
        let mut rest = self.chunks.as_slice();
        while let (Some(port), Some(len)) = (word(rest, 0), word(rest, 1)) {
            let Some(chunk) = rest.get(CHUNK_HEADER..CHUNK_HEADER + len as usize) else {
                break;
            };
            if port == CLIENT_PORT {
                let skipped = self.skipped.min(chunk.len());
                self.skipped -= skipped;
                self.message.extend(&chunk[skipped..]);
                while let Some(message) = next_message(&mut self.message, &mut self.skipped) {
                    messages.extend(parse(&message));
                }
            }
            rest = &rest[CHUNK_HEADER + chunk.len()..];
        }
        self.chunks = rest.to_vec();
        if self.chunks.len() > MAX_IMAGE {
            // Aucun morceau n'est si long : le flux n'a plus de sens.
            *self = Self::default();
        }
        messages
    }
}

fn next_message(pending: &mut Vec<u8>, skipped: &mut usize) -> Option<Vec<u8>> {
    let len = MESSAGE_HEADER.saturating_add(word(pending, 4)? as usize);
    if len > MAX_IMAGE + MESSAGE_HEADER + 4 {
        *skipped = len - pending.len().min(len);
        pending.drain(..pending.len().min(len));
        return None;
    }
    (pending.len() >= len).then(|| pending.drain(..len).collect())
}

fn parse(message: &[u8]) -> Option<Message> {
    let body = &message[MESSAGE_HEADER..];
    let kind = word(body, 0);
    match word(message, 1)? {
        CAPABILITIES => Some(Message::Ready(kind == Some(1))),
        GRAB => {
            let codes = body.as_chunks().0.iter().copied().map(u32::from_le_bytes);
            let formats: Vec<_> = codes.filter_map(Format::from_code).collect();
            (!formats.is_empty()).then_some(Message::Offers(formats))
        }
        MONITORS => Some(Message::Screen((word(body, 3)?, word(body, 2)?))),
        REQUEST => Format::from_code(kind?).map(Message::Wants),
        CLIPBOARD => {
            let format = Format::from_code(kind?)?;
            let data = &body[4..];
            Some(Message::Gives(match format {
                Format::Text if data.len() > MAX_TEXT => return None,
                Format::Text => {
                    let text = String::from_utf8_lossy(data);
                    // Certains programmes terminent leur texte par un octet nul.
                    Content::Text(text.trim_end_matches('\0').to_owned())
                }
                Format::Image => Content::Image(data.to_owned()),
            }))
        }
        FILE_START => {
            let id = kind?;
            let (name, size) = read_description(&String::from_utf8_lossy(&body[4..]))?;
            Some(Message::FileStart { id, name, size })
        }
        FILE_DATA => {
            // Numéro, longueur sur 8 octets, puis contenu.
            let data = body.get(12..)?.to_owned();
            Some(Message::FileData { id: kind?, data })
        }
        FILE_STATUS => {
            let status = *FileStatus::ALL.get(word(body, 1)? as usize)?;
            Some(Message::FileStatus { id: kind?, status })
        }
        _ => None,
    }
}

fn read_description(text: &str) -> Option<(String, u64)> {
    let value = |key: &str| {
        let mut lines = text.trim_end_matches('\0').lines();
        lines.find_map(|line| line.strip_prefix(key))
    };
    let mut name = String::new();
    let mut letters = value("name=")?.chars();
    while let Some(letter) = letters.next() {
        name.push(match letter {
            '\\' => match letters.next()? {
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            },
            letter => letter,
        });
    }
    Some((name, value("size=")?.parse().ok()?))
}

fn word(bytes: &[u8], index: usize) -> Option<u32> {
    let bytes = bytes.get(index * 4..index * 4 + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// Dit à la VM ce que nous savons faire ; `ask` lui demande d'en faire autant.
/// Sans `clipboard`, elle ne parlera jamais du sien.
pub fn announce(ask: bool, clipboard: bool) -> Vec<u8> {
    let ask = u32::from(ask).to_le_bytes();
    let mut known = CAN_MONITORS;
    if clipboard {
        known |= CAN_CLIPBOARD_BY_DEMAND;
    }
    encode(CAPABILITIES, &[ask, known.to_le_bytes()].concat())
}

/// Demande au bureau un seul écran, de cette taille.
pub fn set_screen((width, height): (u32, u32)) -> Vec<u8> {
    const DEPTH: u32 = 32;
    // Nombre d'écrans et options, puis hauteur, largeur, couleurs et position.
    let words = [1, 0, height, width, DEPTH, 0, 0];
    encode(MONITORS, &words.map(u32::to_le_bytes).concat())
}

/// Annonce ce qui a été copié de notre côté.
pub fn offer(formats: &[Format]) -> Vec<u8> {
    let codes: Vec<_> = formats.iter().map(|f| f.code().to_le_bytes()).collect();
    encode(GRAB, &codes.concat())
}

/// Ce que nous proposions n'est plus disponible.
pub fn withdraw() -> Vec<u8> {
    encode(RELEASE, &[])
}

pub fn ask(format: Format) -> Vec<u8> {
    encode(REQUEST, &format.code().to_le_bytes())
}

/// Répond à [`Message::Wants`].
pub fn give(content: Option<&Content>) -> Vec<u8> {
    let (kind, data) = match content {
        Some(content) => (content.format().code(), content.bytes()),
        None => (NO_DATA, &[][..]),
    };
    encode(CLIPBOARD, &[&kind.to_le_bytes(), data].concat())
}

pub fn start_file(id: u32, name: &str, size: u64) -> Vec<u8> {
    let name = name
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
        .replace(' ', "\\s");
    let text = format!("{FILE_SECTION}\nname={name}\nsize={size}\n\0");
    encode(FILE_START, &[&id.to_le_bytes(), text.as_bytes()].concat())
}

pub fn file_data(id: u32, data: &[u8]) -> Vec<u8> {
    let len = (data.len() as u64).to_le_bytes();
    encode(FILE_DATA, &[&id.to_le_bytes()[..], &len, data].concat())
}

pub fn file_status(id: u32, status: FileStatus) -> Vec<u8> {
    let words = [id, status as u32];
    encode(FILE_STATUS, &words.map(u32::to_le_bytes).concat())
}

fn encode(kind: u32, body: &[u8]) -> Vec<u8> {
    let mut message = VERSION.to_le_bytes().to_vec();
    message.extend(kind.to_le_bytes());
    message.extend([0; 8]);
    message.extend((body.len() as u32).to_le_bytes());
    message.extend(body);
    let mut chunks = Vec::with_capacity(message.len() + message.len() / 128 + CHUNK_HEADER);
    for chunk in message.chunks(MAX_CHUNK) {
        chunks.extend(CLIENT_PORT.to_le_bytes());
        chunks.extend((chunk.len() as u32).to_le_bytes());
        chunks.extend(chunk);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_any_split() {
        let long = "é\n".repeat(5000);
        let image = Content::Image(vec![0; 5000]);
        let stream = [
            announce(true, true),
            set_screen((800, 600)),
            offer(&[Format::Text, Format::Image]),
            ask(Format::Image),
            give(Some(&Content::Text(long.clone()))),
            withdraw(),
            give(None),
            give(Some(&Content::Text("fin\0".into()))),
            give(Some(&image)),
            start_file(7, "été \\ 1.txt", 5),
            file_data(7, b"a\0b"),
            file_status(7, FileStatus::NoSpace),
        ]
        .concat();
        let expected = [
            Message::Ready(true),
            Message::Screen((800, 600)),
            Message::Offers(vec![Format::Text, Format::Image]),
            Message::Wants(Format::Image),
            Message::Gives(Content::Text(long)),
            Message::Gives(Content::Text("fin".into())),
            Message::Gives(image),
            Message::FileStart {
                id: 7,
                name: "été \\ 1.txt".into(),
                size: 5,
            },
            Message::FileData {
                id: 7,
                data: b"a\0b".into(),
            },
            Message::FileStatus {
                id: 7,
                status: FileStatus::NoSpace,
            },
        ];
        for size in [1, 7, 2048, stream.len()] {
            let mut decoder = Decoder::default();
            let parts = stream.chunks(size);
            let messages: Vec<_> = parts.flat_map(|part| decoder.decode(part)).collect();
            assert_eq!(messages, expected);
        }
    }

    #[test]
    fn screen_size_follows_the_protocol() {
        let sent = set_screen((1600, 900));
        assert_eq!(word(&sent, 3), Some(MONITORS));
        let body = &sent[CHUNK_HEADER + MESSAGE_HEADER..];
        let words: Vec<_> = (0..body.len() / 4).filter_map(|i| word(body, i)).collect();
        assert_eq!(words, [1, 0, 900, 1600, 32, 0, 0]);
        // Un presse-papiers privé n'est même pas annoncé.
        let known = |sent: Vec<u8>| word(&sent, sent.len() / 4 - 1).unwrap();
        assert_eq!(known(announce(true, false)) & CAN_CLIPBOARD_BY_DEMAND, 0);
        assert_ne!(known(announce(true, true)) & CAN_CLIPBOARD_BY_DEMAND, 0);
    }

    #[test]
    fn hostile_messages_are_ignored() {
        let mut decoder = Decoder::default();
        let text = || offer(&[Format::Text]);
        let has_text = [Message::Offers(vec![Format::Text])];
        // Un contenu trop long est sauté, sans perdre ce qui suit.
        let long = Content::Image(vec![0; MAX_IMAGE + 1]);
        assert_eq!(decoder.decode(&give(Some(&long))), []);
        assert!(decoder.message.capacity() < 2 * MAX_CHUNK);
        let long = Content::Text("a".repeat(MAX_TEXT + 1));
        assert_eq!(decoder.decode(&give(Some(&long))), []);
        assert_eq!(decoder.decode(&text()), has_text);
        // Messages sans contenu, puis destiné à un autre port.
        for kind in 0..20 {
            decoder.decode(&encode(kind, &[]));
        }
        let mut other = text();
        other[0] = 2;
        assert_eq!(decoder.decode(&other), []);
        // Un morceau sans fin ne remplit pas la mémoire.
        let mut endless = [1, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF].to_vec();
        endless.resize(MAX_IMAGE + 100, 0);
        assert_eq!(decoder.decode(&endless), []);
        assert_eq!(decoder.decode(&text()), has_text);
    }
}
