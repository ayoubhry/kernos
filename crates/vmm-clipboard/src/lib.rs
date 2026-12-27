//! Presse-papiers commun à l'hôte et au bureau d'une VM, pour le texte ; et, sous
//! Windows, taille de l'écran de la VM.
//!
//! Les deux côtés parlent le protocole de `spice-vdagent`. Sous Linux, ce
//! programme tient le côté de la VM ; sous Windows, c'est [`Link`] aussi, dans
//! `kernos-agent`.

mod protocol;
#[cfg(windows)]
mod windows;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub use self::protocol::MAX_TEXT;
use self::protocol::{Decoder, Message};
#[cfg(windows)]
pub use self::windows::SystemClipboard;

/// Port virtuel que `spice-vdagent` cherche dans la VM.
pub const SPICE_PORT: &str = "com.redhat.spice.0";
/// Un port série est lent : un texte plus long l'occuperait trop longtemps.
pub const MAX_SERIAL_TEXT: usize = 1 << 20;

/// Temps laissé au bureau pour découvrir la taille que propose la carte graphique.
/// Averti trop tôt, spice-vdagent en fabrique une autre, à moins d'une image par
/// seconde.
const SCREEN_DELAY: Duration = Duration::from_secs(1);

/// Les lignes du texte échangé finissent par `\n`.
pub trait Clipboard: Send + 'static {
    /// Vrai si quelqu'un d'autre que nous l'a modifié depuis le dernier appel.
    fn has_changed(&mut self) -> bool;
    fn has_text(&mut self) -> bool;
    fn read(&mut self) -> Option<String>;
    fn write(&mut self, text: &str) -> io::Result<()>;
}

/// Côté que tient un [`Link`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Hôte d'une VM Linux.
    Host,
    /// Hôte d'une VM Windows, au bout d'un port série. Il se tait jusqu'à ce que le
    /// programme de la VM parle : Windows sonde lui-même ses ports.
    SerialHost,
    /// VM Windows.
    SerialGuest,
}

impl Side {
    fn max_text(self) -> usize {
        match self {
            Side::Host => MAX_TEXT,
            Side::SerialHost | Side::SerialGuest => MAX_SERIAL_TEXT,
        }
    }
}

/// Envoie des octets à l'autre côté.
pub type Output = Box<dyn FnMut(&[u8]) + Send>;

/// Un des deux côtés de l'échange.
pub struct Link {
    side: Side,
    /// `None` : rien de ce qui est copié ne passe d'un côté à l'autre.
    clipboard: Option<Box<dyn Clipboard>>,
    output: Output,
    decoder: Decoder,
    /// L'autre côté a répondu.
    is_ready: bool,
    /// L'autre côté peut demander notre texte.
    is_offered: bool,
    /// Dernière taille voulue pour l'écran.
    screen: Option<(u32, u32)>,
    /// Moment de la transmettre, si ce n'est pas fait.
    screen_due: Option<Instant>,
    /// Dernière taille reçue, à appliquer ici.
    wanted_screen: Option<(u32, u32)>,
}

impl Link {
    pub fn new(side: Side, clipboard: Option<Box<dyn Clipboard>>, output: Output) -> Self {
        Self {
            side,
            clipboard,
            output,
            decoder: Decoder::default(),
            is_ready: false,
            is_offered: false,
            screen: None,
            screen_due: None,
            wanted_screen: None,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.is_ready
    }

    /// Le tube vient d'être ouvert, ou fermé.
    pub fn opened(&mut self, is_open: bool) {
        self.decoder = Decoder::default();
        (self.is_ready, self.is_offered) = (false, false);
        if is_open && self.side != Side::SerialHost {
            self.announce(true);
        }
    }

    /// La VM reprend après une pause, tube ouvert : elle croit la conversation déjà
    /// commencée, et ne parlera pas d'elle-même.
    pub fn resumed(&mut self) {
        self.opened(false);
        self.announce(true);
    }

    pub fn received(&mut self, data: &[u8]) {
        for message in self.decoder.decode(data) {
            self.answer(message);
        }
    }

    /// Taille voulue pour l'écran de la VM.
    pub fn set_screen(&mut self, size: (u32, u32)) {
        self.screen = Some(size);
        self.screen_due = Some(Instant::now() + SCREEN_DELAY);
    }

    /// Transmet cette taille, quand le moment est venu.
    pub fn send_screen(&mut self) {
        let is_due = self.screen_due.is_some_and(|due| Instant::now() >= due);
        if let (true, true, Some(size)) = (is_due, self.is_ready, self.screen) {
            self.screen_due = None;
            (self.output)(&protocol::set_screen(size));
        }
    }

    /// Taille que l'hôte vient de demander pour l'écran, une seule fois.
    pub fn take_wanted_screen(&mut self) -> Option<(u32, u32)> {
        self.wanted_screen.take()
    }

    /// Propose à l'autre côté ce qui vient d'être copié ici.
    pub fn check_clipboard(&mut self) {
        let clipboard = self.clipboard.as_mut();
        if clipboard.is_some_and(|c| c.has_changed()) && self.is_ready {
            self.offer();
        }
    }

    fn announce(&mut self, ask: bool) {
        let has_clipboard = self.clipboard.is_some();
        (self.output)(&protocol::announce(ask, has_clipboard));
    }

    fn offer(&mut self) {
        let clipboard = self.clipboard.as_mut();
        let has_text = clipboard.is_some_and(|c| c.has_text());
        if has_text {
            (self.output)(&protocol::offer_text());
        } else if self.is_offered {
            (self.output)(&protocol::withdraw_text());
        }
        self.is_offered = has_text;
    }

    fn answer(&mut self, message: Message) {
        match message {
            Message::Ready(asks) => {
                if asks {
                    self.announce(false);
                }
                if !self.is_ready {
                    self.is_ready = true;
                    self.screen_due = Some(Instant::now() + SCREEN_DELAY);
                    if let Some(clipboard) = &mut self.clipboard {
                        clipboard.has_changed();
                        // Ce qui était déjà copié sur l'hôte se colle aussi. Si la VM
                        // faisait de même, les deux textes s'échangeraient.
                        if self.side != Side::SerialGuest {
                            self.offer();
                        }
                    }
                }
            }
            Message::Screen(size) => self.wanted_screen = Some(size),
            // L'autre côté n'a pas à parler d'un presse-papiers qui n'est pas partagé.
            _ if self.clipboard.is_none() => {}
            Message::HasText => {
                self.is_offered = false;
                (self.output)(&protocol::ask_text());
            }
            Message::WantsText => {
                let max = self.side.max_text();
                let clipboard = self.clipboard.as_mut().filter(|_| self.is_offered);
                let text = clipboard.and_then(|c| c.read());
                let text = text.filter(|text| text.len() <= max);
                (self.output)(&protocol::give_text(text.as_deref()));
            }
            Message::Text(text) => {
                let written = self.clipboard.as_mut().map(|c| c.write(&text));
                if let Some(Err(e)) = written {
                    eprintln!("texte copié de l'autre côté perdu : {e}");
                }
            }
        }
    }
}

/// Fichier texte qui tient lieu de presse-papiers, pour les essais.
pub struct TextFile {
    path: PathBuf,
    known: Option<Vec<u8>>,
}

impl TextFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, known: None }
    }
}

impl Clipboard for TextFile {
    fn has_changed(&mut self) -> bool {
        let content = fs::read(&self.path).ok();
        let has_changed = content != self.known;
        self.known = content;
        has_changed
    }

    fn has_text(&mut self) -> bool {
        self.path.exists()
    }

    fn read(&mut self) -> Option<String> {
        fs::read_to_string(&self.path).ok()
    }

    fn write(&mut self, text: &str) -> io::Result<()> {
        self.known = Some(text.into());
        fs::write(&self.path, text)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// Texte, et vrai s'il vient d'ailleurs que du lien.
    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<(Option<String>, bool)>>);

    impl Memory {
        fn copy(&self, text: &str) {
            *self.0.lock().unwrap() = (Some(text.into()), true);
        }

        fn text(&self) -> String {
            self.0.lock().unwrap().0.clone().unwrap_or_default()
        }
    }

    impl Clipboard for Memory {
        fn has_changed(&mut self) -> bool {
            std::mem::take(&mut self.0.lock().unwrap().1)
        }

        fn has_text(&mut self) -> bool {
            self.0.lock().unwrap().0.is_some()
        }

        fn read(&mut self) -> Option<String> {
            self.0.lock().unwrap().0.clone()
        }

        fn write(&mut self, text: &str) -> io::Result<()> {
            *self.0.lock().unwrap() = (Some(text.into()), false);
            Ok(())
        }
    }

    fn side(side: Side, clipboard: &Memory) -> (Link, Receiver<Vec<u8>>) {
        let (sender, sent) = channel();
        let output = Box::new(move |data: &[u8]| sender.send(data.into()).unwrap());
        let link = Link::new(side, Some(Box::new(clipboard.clone())), output);
        (link, sent)
    }

    #[test]
    fn both_sides_share_one_clipboard() {
        let (on_host, on_guest) = (Memory::default(), Memory::default());
        let (mut host, from_host) = side(Side::SerialHost, &on_host);
        let (mut guest, from_guest) = side(Side::SerialGuest, &on_guest);
        let settle = |host: &mut Link, guest: &mut Link| {
            host.check_clipboard();
            guest.check_clipboard();
            loop {
                let (to_guest, to_host) = (from_host.try_recv(), from_guest.try_recv());
                if to_guest.is_err() && to_host.is_err() {
                    return;
                }
                to_guest.iter().for_each(|data| guest.received(data));
                to_host.iter().for_each(|data| host.received(data));
            }
        };

        // Windows ouvre le port pour le sonder : l'hôte ne dit rien.
        on_host.copy("hôte");
        on_guest.copy("vieux texte");
        host.opened(true);
        settle(&mut host, &mut guest);
        assert_eq!(on_guest.text(), "vieux texte");

        // Au début, seul le texte de l'hôte passe.
        guest.opened(true);
        settle(&mut host, &mut guest);
        assert!(host.is_ready() && guest.is_ready());
        assert_eq!(
            (on_host.text(), on_guest.text()),
            ("hôte".into(), "hôte".into())
        );

        on_guest.copy("de la VM\nété 😀");
        settle(&mut host, &mut guest);
        assert_eq!(on_host.text(), "de la VM\nété 😀");
        on_host.copy("retour");
        settle(&mut host, &mut guest);
        assert_eq!(on_guest.text(), "retour");

        // Un texte trop long ne passe pas ; le suivant, si.
        on_host.copy(&"x".repeat(MAX_SERIAL_TEXT + 1));
        settle(&mut host, &mut guest);
        assert_eq!(on_guest.text(), "retour");
        let longest = "x".repeat(MAX_SERIAL_TEXT);
        on_host.copy(&longest);
        settle(&mut host, &mut guest);
        assert!(on_guest.text() == longest);

        // Le programme de la VM redémarre.
        host.opened(false);
        on_host.copy("pendant l'absence");
        host.opened(true);
        guest.opened(true);
        settle(&mut host, &mut guest);
        assert_eq!(on_guest.text(), "pendant l'absence");

        // La VM reprend après une pause : seul l'hôte recommence.
        on_host.copy("pendant la pause");
        host.resumed();
        settle(&mut host, &mut guest);
        assert_eq!(on_guest.text(), "pendant la pause");
        on_guest.copy("après la pause");
        settle(&mut host, &mut guest);
        assert_eq!(on_host.text(), "après la pause");
    }
}
