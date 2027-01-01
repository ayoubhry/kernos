//! Presse-papiers commun à l'hôte et au bureau d'une VM, pour le texte et les images ;
//! fichiers envoyés dans la VM ; et, sous Windows, taille de son écran.
//!
//! Les deux côtés parlent le protocole de `spice-vdagent`. Sous Linux, ce
//! programme tient le côté de la VM ; sous Windows, c'est [`Link`] aussi, dans
//! `kernos-agent`.

mod files;
mod protocol;
#[cfg(windows)]
mod windows;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use self::files::{Inbox, MAX_SERIAL_FILE, Outbox};
pub use self::files::{Transfer, create_file};
pub use self::protocol::MAX_TEXT;
use self::protocol::{Decoder, FileStatus, MAX_IMAGE, Message};
#[cfg(windows)]
pub use self::windows::{SystemClipboard, downloads};

/// Port virtuel que `spice-vdagent` cherche dans la VM.
pub const SPICE_PORT: &str = "com.redhat.spice.0";
/// Un port série est lent : un texte plus long l'occuperait trop longtemps.
pub const MAX_SERIAL_TEXT: usize = 1 << 20;
/// Une capture d'écran tient en général dans 1 Mio.
const MAX_SERIAL_IMAGE: usize = 4 << 20;

/// Temps laissé au bureau pour découvrir la taille que propose la carte graphique.
/// Averti trop tôt, spice-vdagent en fabrique une autre, à moins d'une image par
/// seconde.
const SCREEN_DELAY: Duration = Duration::from_secs(1);

/// Ce qu'un presse-papiers peut contenir et que nous savons échanger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Image,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Ses lignes finissent par `\n`.
    Text(String),
    /// Au format PNG.
    Image(Vec<u8>),
}

impl Content {
    fn format(&self) -> Format {
        match self {
            Self::Text(_) => Format::Text,
            Self::Image(_) => Format::Image,
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Image(image) => image,
        }
    }
}

pub trait Clipboard: Send + 'static {
    /// Vrai si quelqu'un d'autre que nous l'a modifié depuis le dernier appel.
    fn has_changed(&mut self) -> bool;
    /// Formes sous lesquelles son contenu est disponible.
    fn formats(&mut self) -> Vec<Format>;
    fn read(&mut self, format: Format) -> Option<Content>;
    fn write(&mut self, content: &Content) -> io::Result<()>;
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
    fn max_len(self, format: Format) -> usize {
        match (self, format) {
            (Side::Host, Format::Text) => MAX_TEXT,
            (Side::Host, Format::Image) => MAX_IMAGE,
            (_, Format::Text) => MAX_SERIAL_TEXT,
            (_, Format::Image) => MAX_SERIAL_IMAGE,
        }
    }

    fn max_file(self) -> u64 {
        match self {
            Side::Host => u64::MAX,
            Side::SerialHost | Side::SerialGuest => MAX_SERIAL_FILE,
        }
    }
}

/// Tube vers l'autre côté.
pub trait Output: Send {
    fn send(&mut self, data: &[u8]);

    /// Vrai si l'autre côté a du retard : les fichiers attendent.
    fn is_busy(&self) -> bool {
        false
    }
}

impl<F: FnMut(&[u8]) + Send> Output for F {
    fn send(&mut self, data: &[u8]) {
        self(data);
    }
}

/// Un des deux côtés de l'échange.
pub struct Link {
    side: Side,
    /// `None` : rien de ce qui est copié ne passe d'un côté à l'autre.
    clipboard: Option<Box<dyn Clipboard>>,
    output: Box<dyn Output>,
    decoder: Decoder,
    /// L'autre côté a répondu.
    is_ready: bool,
    /// L'autre côté peut demander ce qui est copié ici.
    is_offered: bool,
    /// Dernière taille voulue pour l'écran.
    screen: Option<(u32, u32)>,
    /// Moment de la transmettre, si ce n'est pas fait.
    screen_due: Option<Instant>,
    /// Dernière taille reçue, à appliquer ici.
    wanted_screen: Option<(u32, u32)>,
    outbox: Outbox,
    /// Absent de l'hôte, qui ne reçoit pas de fichiers.
    inbox: Option<Inbox>,
}

impl Link {
    pub fn new(side: Side, clipboard: Option<Box<dyn Clipboard>>, output: Box<dyn Output>) -> Self {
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
            outbox: Outbox::default(),
            inbox: None,
        }
    }

    /// Accepte les fichiers de l'hôte, et les range dans ce dossier.
    pub fn receive_files(&mut self, folder: PathBuf) {
        self.inbox = Some(Inbox::new(folder));
    }

    pub fn is_ready(&self) -> bool {
        self.is_ready
    }

    /// Le tube vient d'être ouvert, ou fermé.
    pub fn opened(&mut self, is_open: bool) {
        self.decoder = Decoder::default();
        (self.is_ready, self.is_offered) = (false, false);
        if !self.outbox.is_empty() {
            self.outbox.clear("la VM s'est interrompue");
        }
        if let Some(inbox) = &mut self.inbox {
            inbox.cancel();
        }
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
            self.output.send(&protocol::set_screen(size));
        }
    }

    /// Copie un fichier de l'hôte dans la VM.
    pub fn send_file(&mut self, path: &Path) {
        self.outbox.add(path, self.side.max_file());
        if !self.is_ready && !self.outbox.is_empty() {
            self.outbox.clear(
                "la VM n'écoute pas ; installez-y « spice-vdagent » (Linux) ou les outils du CD \
                 « Kernos » (Windows), puis ouvrez une session",
            );
        }
    }

    /// Vrai si des fichiers attendent [`Self::push_files`].
    pub fn is_sending(&self) -> bool {
        !self.outbox.is_empty()
    }

    /// Avance l'envoi des fichiers autant que la VM le permet.
    pub fn push_files(&mut self) -> Option<Transfer> {
        loop {
            if self.output.is_busy() {
                self.outbox.wait_longer();
                break;
            }
            let Some(message) = self.outbox.next() else {
                break;
            };
            self.output.send(&message);
        }
        self.outbox.take_news()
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
        self.output.send(&protocol::announce(ask, has_clipboard));
    }

    fn offer(&mut self) {
        let clipboard = self.clipboard.as_mut();
        let formats = clipboard.map(|c| c.formats()).unwrap_or_default();
        if !formats.is_empty() {
            self.output.send(&protocol::offer(&formats));
        } else if self.is_offered {
            self.output.send(&protocol::withdraw());
        }
        self.is_offered = !formats.is_empty();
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
                        // faisait de même, les deux contenus s'échangeraient.
                        if self.side != Side::SerialGuest {
                            self.offer();
                        }
                    }
                }
            }
            Message::Screen(size) => self.wanted_screen = Some(size),
            Message::FileStatus { id, status } => self.outbox.answered(id, status),
            Message::FileStart { id, name, size } => {
                let inbox = self.inbox.as_mut();
                let status = inbox.map_or(FileStatus::Disabled, |i| i.start(id, &name, size));
                self.output.send(&protocol::file_status(id, status));
            }
            Message::FileData { id, data } => {
                let inbox = self.inbox.as_mut();
                if let Some(status) = inbox.and_then(|inbox| inbox.receive(id, &data)) {
                    self.output.send(&protocol::file_status(id, status));
                }
            }
            // L'autre côté n'a pas à parler d'un presse-papiers qui n'est pas partagé.
            _ if self.clipboard.is_none() => {}
            Message::Offers(formats) => {
                self.is_offered = false;
                // Un traitement de texte propose aussi l'image de ce qu'il copie.
                let format = match formats.contains(&Format::Text) {
                    true => Format::Text,
                    false => Format::Image,
                };
                self.output.send(&protocol::ask(format));
            }
            Message::Wants(format) => {
                let max = self.side.max_len(format);
                let clipboard = self.clipboard.as_mut().filter(|_| self.is_offered);
                let content = clipboard.and_then(|c| c.read(format));
                let content = content.filter(|content| content.bytes().len() <= max);
                self.output.send(&protocol::give(content.as_ref()));
            }
            Message::Gives(content) => {
                let written = self.clipboard.as_mut().map(|c| c.write(&content));
                if let Some(Err(e)) = written {
                    eprintln!("contenu copié de l'autre côté perdu : {e}");
                }
            }
        }
    }
}

/// `fs::remove_file` insiste si le fichier est utilisé, avec une méthode qui fait
/// planter Windows Server 2016 sur certains disques. `fs::remove_dir_all` aussi.
#[cfg(windows)]
pub fn delete(file: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: le chemin se termine par un zéro.
    if unsafe { windows_sys::Win32::Storage::FileSystem::DeleteFileW(path.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn delete(file: &Path) -> io::Result<()> {
    fs::remove_file(file)
}

/// Fichier, texte ou image PNG, qui tient lieu de presse-papiers pour les essais.
pub struct ContentFile {
    path: PathBuf,
    known: Option<Vec<u8>>,
}

impl ContentFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, known: None }
    }
}

impl Clipboard for ContentFile {
    fn has_changed(&mut self) -> bool {
        let content = fs::read(&self.path).ok();
        let has_changed = content != self.known;
        self.known = content;
        has_changed
    }

    fn formats(&mut self) -> Vec<Format> {
        let content = fs::read(&self.path).ok();
        content.iter().map(|content| format_of(content)).collect()
    }

    fn read(&mut self, format: Format) -> Option<Content> {
        let content = fs::read(&self.path).ok()?;
        match format_of(&content) {
            found if found != format => None,
            Format::Image => Some(Content::Image(content)),
            Format::Text => String::from_utf8(content).ok().map(Content::Text),
        }
    }

    fn write(&mut self, content: &Content) -> io::Result<()> {
        self.known = Some(content.bytes().into());
        fs::write(&self.path, content.bytes())
    }
}

fn format_of(content: &[u8]) -> Format {
    match content.starts_with(b"\x89PNG") {
        true => Format::Image,
        false => Format::Text,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// Contenu, et vrai s'il vient d'ailleurs que du lien.
    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<(Option<Content>, bool)>>);

    impl Memory {
        fn put(&self, content: Content) {
            *self.0.lock().unwrap() = (Some(content), true);
        }

        fn copy(&self, text: &str) {
            self.put(Content::Text(text.into()));
        }

        fn content(&self) -> Option<Content> {
            self.0.lock().unwrap().0.clone()
        }

        fn text(&self) -> String {
            match self.content() {
                Some(Content::Text(text)) => text,
                other => panic!("{other:?}"),
            }
        }
    }

    impl Clipboard for Memory {
        fn has_changed(&mut self) -> bool {
            std::mem::take(&mut self.0.lock().unwrap().1)
        }

        fn formats(&mut self) -> Vec<Format> {
            self.content().iter().map(Content::format).collect()
        }

        fn read(&mut self, format: Format) -> Option<Content> {
            self.content().filter(|content| content.format() == format)
        }

        fn write(&mut self, content: &Content) -> io::Result<()> {
            *self.0.lock().unwrap() = (Some(content.clone()), false);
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

        // Une image passe aussi, dans les deux sens.
        let image = Content::Image(vec![7; 300_000]);
        on_host.put(image.clone());
        settle(&mut host, &mut guest);
        assert_eq!(on_guest.content(), Some(image));
        let image = Content::Image(vec![8; 3]);
        on_guest.put(image.clone());
        settle(&mut host, &mut guest);
        assert_eq!(on_host.content(), Some(image));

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
