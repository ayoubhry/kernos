//! Échanges avec le bureau de la VM : taille de l'écran, et presse-papiers commun
//! pour le texte si l'utilisateur le demande.
//!
//! Une VM Linux y répond avec `spice-vdagent`, une VM Windows avec le programme du
//! [CD de Kernos](guest_cd).

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use vmm_clipboard::{Clipboard, Link, Output, SPICE_PORT, Side};
use vmm_core::{Machine, PortEvent};

/// Délai pour remarquer ce qui vient d'être copié sur l'hôte.
const POLL: Duration = Duration::from_millis(200);
/// Au-delà, c'est la VM qui attend : elle ne doit pas remplir notre mémoire.
const MAX_EVENTS: usize = 16;

/// Ce que le bureau de la VM ou l'hôte a de nouveau.
enum Event {
    Port(PortEvent),
    /// Taille voulue pour l'écran.
    Screen((u32, u32)),
}

/// Transmet au bureau de la VM la taille voulue pour son écran. La carte graphique
/// la propose aussi : certains bureaux n'écoutent que l'un des deux.
#[derive(Clone)]
pub struct Desktop(SyncSender<Event>);

impl Desktop {
    pub fn set_screen(&self, size: (u32, u32)) {
        // Échoue si le thread a disparu : la carte graphique suffit souvent.
        let _ = self.0.send(Event::Screen(size));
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
    // Un envoi échoue si le port vient d'être fermé : rien à faire.
    let (side, output): (_, Output) = if windows {
        let port = machine.attach_link(on_event)?;
        (Side::SerialHost, Box::new(move |data| _ = port.send(data)))
    } else {
        let port = machine.attach_port(SPICE_PORT, on_event)?;
        (Side::Host, Box::new(move |data| _ = port.send(data)))
    };
    let link = Link::new(side, clipboard, output);
    thread::Builder::new()
        .name("bureau".into())
        .spawn(move || run(link, &events))?;
    Ok(desktop)
}

fn run(mut link: Link, events: &Receiver<Event>) {
    loop {
        match events.recv_timeout(POLL) {
            Ok(Event::Port(PortEvent::Opened(is_open))) => link.opened(is_open),
            Ok(Event::Port(PortEvent::Resumed)) => link.resumed(),
            Ok(Event::Port(PortEvent::Received(data))) => link.received(&data),
            Ok(Event::Screen(size)) => link.set_screen(size),
            Err(RecvTimeoutError::Timeout) => link.check_clipboard(),
            Err(RecvTimeoutError::Disconnected) => return,
        }
        link.send_screen();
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
