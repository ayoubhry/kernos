//! Échanges avec le bureau de la VM : taille de l'écran, fichiers envoyés par
//! l'utilisateur, et presse-papiers commun s'il le demande.
//!
//! Une VM Linux y répond avec `spice-vdagent`, une VM Windows avec le programme du
//! [CD de Kernos](guest_cd).

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use vmm_clipboard::{Clipboard, Link, Output, SPICE_PORT, Side, Transfer};
use vmm_core::{LinkWriter, Machine, PortEvent, PortWriter};

use crate::remote;

/// Délai pour remarquer ce qui vient d'être copié sur l'hôte.
const POLL: Duration = Duration::from_millis(200);
/// Délai pour remarquer que la VM a lu ce qui précède, pendant l'envoi de fichiers.
const SENDING_POLL: Duration = Duration::from_millis(5);
/// Part d'un fichier que la VM peut avoir à lire.
const MAX_AHEAD: usize = 1 << 20;
/// Au-delà, c'est la VM qui attend : elle ne doit pas remplir notre mémoire.
const MAX_EVENTS: usize = 16;

/// Ce que le bureau de la VM ou l'hôte a de nouveau.
enum Event {
    Port(PortEvent),
    /// Taille voulue pour l'écran.
    Screen((u32, u32)),
    /// Fichier à copier dans la VM.
    File(PathBuf),
}

enum Tube {
    Serial(LinkWriter),
    Port(PortWriter),
}

impl Output for Tube {
    fn send(&mut self, data: &[u8]) {
        // Échoue si le port vient d'être fermé : rien à faire.
        let _ = match self {
            Self::Serial(port) => port.send(data),
            Self::Port(port) => port.send(data),
        };
    }

    fn is_busy(&self) -> bool {
        match self {
            // Si lent que le reste ne doit pas attendre derrière un fichier.
            Self::Serial(port) => port.pending() > 0,
            Self::Port(port) => port.pending() > MAX_AHEAD,
        }
    }
}

/// Transmet des demandes au bureau de la VM.
#[derive(Clone)]
pub struct Desktop(SyncSender<Event>);

impl Desktop {
    /// La carte graphique propose aussi cette taille : certains bureaux n'écoutent
    /// que l'un des deux.
    pub fn set_screen(&self, size: (u32, u32)) {
        // Échoue si le thread a disparu : la carte graphique suffit souvent.
        let _ = self.0.send(Event::Screen(size));
    }

    pub fn send_file(&self, path: PathBuf) {
        let _ = self.0.send(Event::File(path));
    }
}

/// Se relie au bureau de la VM jusqu'à la fin du programme. Sans `clipboard`,
/// rien de ce qui est copié ne passe d'un côté à l'autre.
pub fn connect(
    machine: &mut Machine,
    windows: bool,
    clipboard: Option<Box<dyn Clipboard>>,
) -> anyhow::Result<Desktop> {
    let (sender, events) = sync_channel(MAX_EVENTS);
    let desktop = Desktop(sender.clone());
    let on_event = move |event| {
        // Échoue si le thread a disparu : plus rien n'est alors partagé.
        let _ = sender.send(Event::Port(event));
    };
    let (side, tube) = if windows {
        let port = machine.attach_link(on_event)?;
        (Side::SerialHost, Tube::Serial(port))
    } else {
        let port = machine.attach_port(SPICE_PORT, on_event)?;
        (Side::Host, Tube::Port(port))
    };
    let link = Link::new(side, clipboard, Box::new(tube));
    thread::Builder::new()
        .name("bureau".into())
        .spawn(move || run(link, &events))?;
    Ok(desktop)
}

fn run(mut link: Link, events: &Receiver<Event>) {
    let mut known = None;
    loop {
        let poll = if link.is_sending() {
            SENDING_POLL
        } else {
            POLL
        };
        match events.recv_timeout(poll) {
            Ok(Event::Port(PortEvent::Opened(is_open))) => link.opened(is_open),
            Ok(Event::Port(PortEvent::Resumed)) => link.resumed(),
            Ok(Event::Port(PortEvent::Received(data))) => link.received(&data),
            Ok(Event::Screen(size)) => link.set_screen(size),
            Ok(Event::File(path)) => link.send_file(&path),
            Err(RecvTimeoutError::Timeout) => link.check_clipboard(),
            Err(RecvTimeoutError::Disconnected) => return,
        }
        link.send_screen();
        if let Some(news) = link.push_files()
            && (known.replace(news) != Some(news) || !matches!(news, Transfer::Sending(_)))
        {
            eprintln!("{}", remote::Event::Transfer(news));
        }
    }
}

/// CD « Kernos », avec le programme à lancer une fois dans une VM Windows, et le
/// pilote de sa carte graphique si elle est `resizable`.
#[cfg(windows)]
pub fn guest_cd(resizable: bool) -> Vec<u8> {
    const AGENT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/agent.exe"));
    // Windows propose de le lancer quand on ouvre le CD.
    const AUTORUN: &[u8] = b"[autorun]\r\nopen=KERNOS.EXE\r\nlabel=Kernos\r\n\
                             action=Installer les outils Kernos\r\n";
    /// Fichier du pilote d'écran, voir `drivers/viogpudo`.
    macro_rules! driver {
        ($name:literal) => {
            include_bytes!(concat!("../drivers/viogpudo/", $name))
        };
    }
    let files: &[(_, &[u8])] = &[
        ("AUTORUN.INF", AUTORUN),
        ("KERNOS.EXE", AGENT),
        ("LICENCE.TXT", driver!("LICENSE.txt")),
        // Windows 10 et Windows Server 2016 à 2022.
        ("WIN10.CAT", driver!("win10/viogpudo.cat")),
        ("WIN10.INF", driver!("win10/viogpudo.inf")),
        ("WIN10.SYS", driver!("win10/viogpudo.sys")),
        // Windows 11 et Windows Server 2025.
        ("WIN11.CAT", driver!("win11/viogpudo.cat")),
        ("WIN11.INF", driver!("win11/viogpudo.inf")),
        ("WIN11.SYS", driver!("win11/viogpudo.sys")),
    ];
    let count = if resizable { files.len() } else { 2 };
    crate::iso::build("KERNOS", &files[..count])
}
