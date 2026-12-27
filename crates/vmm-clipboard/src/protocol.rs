//! Protocole de `spice-vdagent`, le programme que les bureaux Linux utilisent
//! déjà pour partager leur presse-papiers et suivre la taille de la fenêtre. Seul
//! le texte est traité.

/// Un texte plus long n'est pas échangé.
pub const MAX_TEXT: usize = 8 << 20;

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

/// Taille de l'écran.
const CAN_MONITORS: u32 = 1 << 1;
/// Presse-papiers dont le contenu n'est envoyé que sur demande.
const CAN_CLIPBOARD_BY_DEMAND: u32 = 1 << 5;

const NO_DATA: u32 = 0;
const UTF8_TEXT: u32 = 1;

/// Ce que dit l'autre côté.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// Il est prêt ; vrai s'il attend la même annonce de notre part.
    Ready(bool),
    /// Du texte y a été copié.
    HasText,
    /// Quelqu'un y colle le texte de l'hôte.
    WantsText,
    Text(String),
    /// Taille que l'hôte voudrait pour l'écran.
    Screen((u32, u32)),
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
        if self.chunks.len() > MAX_TEXT {
            // Aucun morceau n'est si long : le flux n'a plus de sens.
            *self = Self::default();
        }
        messages
    }
}

fn next_message(pending: &mut Vec<u8>, skipped: &mut usize) -> Option<Vec<u8>> {
    let len = MESSAGE_HEADER.saturating_add(word(pending, 4)? as usize);
    if len > MAX_TEXT + MESSAGE_HEADER + 4 {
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
            let mut kinds = body.as_chunks().0.iter();
            kinds
                .any(|&kind| u32::from_le_bytes(kind) == UTF8_TEXT)
                .then_some(Message::HasText)
        }
        MONITORS => Some(Message::Screen((word(body, 3)?, word(body, 2)?))),
        REQUEST => (kind == Some(UTF8_TEXT)).then_some(Message::WantsText),
        CLIPBOARD if kind == Some(UTF8_TEXT) => {
            let text = String::from_utf8_lossy(&body[4..]);
            // Certains programmes terminent leur texte par un octet nul.
            Some(Message::Text(text.trim_end_matches('\0').to_owned()))
        }
        _ => None,
    }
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

/// Annonce que du texte a été copié sur l'hôte.
pub fn offer_text() -> Vec<u8> {
    encode(GRAB, &UTF8_TEXT.to_le_bytes())
}

/// Le texte de l'hôte n'est plus disponible.
pub fn withdraw_text() -> Vec<u8> {
    encode(RELEASE, &[])
}

pub fn ask_text() -> Vec<u8> {
    encode(REQUEST, &UTF8_TEXT.to_le_bytes())
}

/// Répond à [`Message::WantsText`].
pub fn give_text(text: Option<&str>) -> Vec<u8> {
    let kind = if text.is_some() { UTF8_TEXT } else { NO_DATA };
    let text = text.unwrap_or_default().as_bytes();
    encode(CLIPBOARD, &[&kind.to_le_bytes(), text].concat())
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
        let stream = [
            announce(true, true),
            set_screen((800, 600)),
            offer_text(),
            ask_text(),
            give_text(Some(&long)),
            withdraw_text(),
            give_text(None),
            give_text(Some("fin\0")),
        ]
        .concat();
        let expected = [
            Message::Ready(true),
            Message::Screen((800, 600)),
            Message::HasText,
            Message::WantsText,
            Message::Text(long),
            Message::Text("fin".into()),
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
        // Un texte trop long est sauté, sans perdre ce qui suit.
        let long = "a".repeat(MAX_TEXT + 1);
        assert_eq!(decoder.decode(&give_text(Some(&long))), []);
        assert!(decoder.message.capacity() < 2 * MAX_CHUNK);
        assert_eq!(decoder.decode(&offer_text()), [Message::HasText]);
        // Messages sans contenu, puis destiné à un autre port.
        for kind in 0..20 {
            decoder.decode(&encode(kind, &[]));
        }
        let mut other = offer_text();
        other[0] = 2;
        assert_eq!(decoder.decode(&other), []);
        // Un morceau sans fin ne remplit pas la mémoire.
        let mut endless = [1, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF].to_vec();
        endless.resize(MAX_TEXT + 100, 0);
        assert_eq!(decoder.decode(&endless), []);
        assert_eq!(decoder.decode(&offer_text()), [Message::HasText]);
    }
}
