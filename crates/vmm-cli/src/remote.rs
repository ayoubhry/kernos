//! VM pilotée par un autre programme (`boot --supervised`).
//!
//! Il reçoit les [`Event`] sur la sortie d'erreur, une ligne chacun, et envoie
//! ses demandes sur l'entrée standard ([`Input`]). Avec `--display`, il lit
//! l'image directement dans la mémoire du processus de la VM.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::clipboard::Desktop;
use crate::{Resizer, usb};
pub use vmm_clipboard::Transfer;
use vmm_core::{Display, Keyboard, MachineControl, Pointer, PointerButton, Usage, UsbPorts};

/// Distingue un événement d'un message destiné à l'utilisateur.
const EVENT_MARK: char = '\u{2}';

const READY_POLL: Duration = Duration::from_millis(100);
/// Intervalle entre deux [`Event::Usage`].
pub const USAGE_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// Octet reçu par le port série de la VM.
    Serial(u8),
    /// Code `KEY_*` de Linux.
    Key(u16, bool),
    /// Position de 0 à [`vmm_core::Pointer::MAX`].
    Move(i32, i32),
    Button(PointerButton, bool),
    /// Crans vers la droite, puis vers le haut.
    Scroll(i32, i32),
    /// Taille voulue pour l'écran, en pixels.
    Resize(u32, u32),
    /// Met la VM en pause dans le fichier donné par `--state`.
    Pause,
    /// Octet suivant du texte dont a besoin la demande qui vient.
    Text(u8),
    /// Copie dans la VM le fichier dont le chemin précède.
    SendFile,
    /// Branche la clé USB dont la description précède.
    PlugUsb,
    /// Débranche celle qui a ce numéro.
    UnplugUsb(u32),
}

impl Input {
    pub const LEN: usize = 9;

    pub fn encode(self) -> [u8; Self::LEN] {
        let (kind, a, b) = match self {
            Self::Serial(byte) => (0, byte.into(), 0),
            Self::Key(code, pressed) => (1, code.into(), pressed.into()),
            Self::Move(x, y) => (2, x, y),
            Self::Button(button, pressed) => (3, button as i32, pressed.into()),
            Self::Scroll(x, y) => (4, x, y),
            Self::Resize(width, height) => (5, width.cast_signed(), height.cast_signed()),
            Self::Pause => (6, 0, 0),
            Self::Text(byte) => (7, byte.into(), 0),
            Self::SendFile => (8, 0, 0),
            Self::PlugUsb => (9, 0, 0),
            Self::UnplugUsb(number) => (10, number.cast_signed(), 0),
        };
        let mut bytes = [kind; Self::LEN];
        bytes[1..5].copy_from_slice(&a.to_le_bytes());
        bytes[5..].copy_from_slice(&b.to_le_bytes());
        bytes
    }

    fn decode(bytes: &[u8; Self::LEN]) -> Option<Self> {
        let [kind, a0, a1, a2, a3, b0, b1, b2, b3] = *bytes;
        let a = i32::from_le_bytes([a0, a1, a2, a3]);
        let b = i32::from_le_bytes([b0, b1, b2, b3]);
        Some(match kind {
            0 => Self::Serial(a.try_into().ok()?),
            1 => Self::Key(a.try_into().ok()?, b != 0),
            2 => Self::Move(a, b),
            3 => {
                let buttons = [
                    PointerButton::Left,
                    PointerButton::Right,
                    PointerButton::Middle,
                ];
                let button = buttons.into_iter().find(|&button| button as i32 == a)?;
                Self::Button(button, b != 0)
            }
            4 => Self::Scroll(a, b),
            5 => Self::Resize(a.cast_unsigned(), b.cast_unsigned()),
            6 => Self::Pause,
            7 => Self::Text(a.try_into().ok()?),
            8 => Self::SendFile,
            9 => Self::PlugUsb,
            10 => Self::UnplugUsb(a.cast_unsigned()),
            _ => return None,
        })
    }
}

/// Demandes qui envoient ce fichier dans la VM.
pub fn send_file(path: &Path) -> impl Iterator<Item = Input> + use<> {
    with_text(&path.to_string_lossy(), Input::SendFile)
}

/// Demandes qui branchent la clé que décrit `text`, venu de [`usb::lend`] ou de
/// [`usb::image`].
pub fn plug_usb(text: &str) -> impl Iterator<Item = Input> + use<> {
    with_text(text, Input::PlugUsb)
}

fn with_text(text: &str, input: Input) -> impl Iterator<Item = Input> + use<> {
    let text = text.to_owned().into_bytes();
    text.into_iter().map(Input::Text).chain([input])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// L'écran est à ces adresses du processus de la VM jusqu'à ce qu'il se
    /// termine ; [`vmm_core::screen::read`] sait le lire.
    Screen {
        /// Image du démarrage, et sa taille.
        address: usize,
        width: u32,
        height: u32,
        /// Image d'un système qui pilote la carte.
        live: usize,
        /// La VM accepte [`Input::Resize`].
        resizable: bool,
    },
    /// Le système de la VM écoute, ou non, le clavier et la souris. Tant qu'il
    /// ne le fait pas, seul le port série reçoit les touches.
    InputReady(bool),
    /// La place manque sur le disque pour une pause : la VM continue.
    PauseRefused,
    /// Où en est l'envoi de fichiers ; la raison d'un échec précède.
    Transfer(Transfer),
    /// Un fichier déposé par la VM est arrivé, ou non ; le message précède.
    FileReceived,
    /// La clé USB de ce numéro est branchée.
    UsbPlugged(u32),
    /// La VM l'a rendue au PC.
    UsbReleased(u32),
    /// Une clé n'a pas pu être branchée ; la raison précède.
    UsbFailed,
    /// Ce que la VM a consommé depuis son démarrage.
    Usage {
        /// Instant de la mesure, depuis le démarrage.
        at: Duration,
        total: Usage,
        /// Mémoire de l'hôte occupée en ce moment, en octets.
        memory: u64,
    },
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Screen {
                address,
                width,
                height,
                live,
                resizable,
            } => write!(
                f,
                "{EVENT_MARK}screen {address} {width} {height} {live} {resizable}"
            ),
            Self::InputReady(ready) => write!(f, "{EVENT_MARK}input {ready}"),
            Self::PauseRefused => write!(f, "{EVENT_MARK}refused"),
            Self::Transfer(Transfer::Sending(percent)) => {
                write!(f, "{EVENT_MARK}sending {percent}")
            }
            Self::Transfer(Transfer::Received) => write!(f, "{EVENT_MARK}sent"),
            Self::Transfer(Transfer::Failed) => write!(f, "{EVENT_MARK}unsent"),
            Self::FileReceived => write!(f, "{EVENT_MARK}file"),
            Self::UsbPlugged(number) => write!(f, "{EVENT_MARK}usb-in {number}"),
            Self::UsbReleased(number) => write!(f, "{EVENT_MARK}usb-out {number}"),
            Self::UsbFailed => write!(f, "{EVENT_MARK}usb-failed"),
            Self::Usage { at, total, memory } => write!(
                f,
                "{EVENT_MARK}usage {} {} {memory} {} {} {} {}",
                at.as_micros(),
                total.cpu.as_micros(),
                total.disk_read,
                total.disk_written,
                total.net_received,
                total.net_sent,
            ),
        }
    }
}

impl Event {
    /// `None` si la ligne est un message ordinaire.
    pub fn parse(line: &str) -> Option<Self> {
        let mut words = line.strip_prefix(EVENT_MARK)?.split_whitespace();
        match words.next()? {
            "screen" => Some(Self::Screen {
                address: words.next()?.parse().ok()?,
                width: words.next()?.parse().ok()?,
                height: words.next()?.parse().ok()?,
                live: words.next()?.parse().ok()?,
                resizable: words.next()?.parse().ok()?,
            }),
            "input" => Some(Self::InputReady(words.next()?.parse().ok()?)),
            "refused" => Some(Self::PauseRefused),
            "sending" => {
                let percent = words.next()?.parse().ok()?;
                Some(Self::Transfer(Transfer::Sending(percent)))
            }
            "sent" => Some(Self::Transfer(Transfer::Received)),
            "unsent" => Some(Self::Transfer(Transfer::Failed)),
            "file" => Some(Self::FileReceived),
            "usb-in" => Some(Self::UsbPlugged(words.next()?.parse().ok()?)),
            "usb-out" => Some(Self::UsbReleased(words.next()?.parse().ok()?)),
            "usb-failed" => Some(Self::UsbFailed),
            "usage" => {
                let mut number = || words.next()?.parse().ok();
                let at = Duration::from_micros(number()?);
                let cpu = Duration::from_micros(number()?);
                let memory = number()?;
                let total = Usage {
                    cpu,
                    disk_read: number()?,
                    disk_written: number()?,
                    net_received: number()?,
                    net_sent: number()?,
                };
                Some(Self::Usage { at, total, memory })
            }
            _ => None,
        }
    }
}

/// Mesure la VM à intervalles réguliers, jusqu'à ce qu'elle se termine.
pub(crate) fn report_usage(control: MachineControl) -> io::Result<()> {
    let started = Instant::now();
    let report = move || {
        while let Ok(total) = control.usage() {
            let event = Event::Usage {
                at: started.elapsed(),
                total,
                memory: resident_memory(),
            };
            eprintln!("{event}");
            thread::sleep(USAGE_INTERVAL);
        }
    };
    thread::Builder::new()
        .name("mesures".into())
        .spawn(report)?;
    Ok(())
}

/// Mémoire de l'hôte occupée par ce programme, RAM de la VM comprise.
#[cfg(windows)]
fn resident_memory() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of_val(&counters) as u32;
    // SAFETY: `counters` a la taille annoncée ; en cas d'échec, il reste nul.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    counters.WorkingSetSize as u64
}

/// Aucun backend n'existe encore ailleurs que sous Windows.
#[cfg(not(windows))]
fn resident_memory() -> u64 {
    0
}

/// Ce qui relie l'utilisateur à sa VM.
pub(crate) struct Links {
    pub display: Option<Display>,
    pub resizer: Option<Resizer>,
    pub desktop: Option<Desktop>,
    pub usb: UsbPorts,
}

/// Prise de chaque clé branchée, par numéro de clé.
type Plugged = Arc<Mutex<HashMap<u32, usize>>>;

fn plug(ports: &UsbPorts, plugged: &Plugged, text: &str) -> anyhow::Result<()> {
    let known = plugged.clone();
    let (number, disk) = usb::take(text, move |number| {
        known.lock().unwrap().remove(&number);
        eprintln!("{}", Event::UsbReleased(number));
    })?;
    // Tenu jusqu'au bout : la clé pourrait être rendue aussitôt.
    let mut plugged = plugged.lock().unwrap();
    plugged.insert(number, ports.plug(disk)?);
    eprintln!("{}", Event::UsbPlugged(number));
    Ok(())
}

/// Annonce l'écran et applique les demandes reçues, depuis des threads qui
/// durent jusqu'à la fin du programme. La fin de l'entrée arrête la VM.
pub(crate) fn serve(
    control: MachineControl,
    links: Links,
    state: Option<PathBuf>,
) -> io::Result<()> {
    let Links {
        display,
        resizer,
        desktop,
        usb,
    } = links;
    let devices = match display {
        Some(display) => Some(announce(display, resizer.is_some())?),
        None => None,
    };
    let commands = control.clone();
    let mut text = Vec::new();
    let plugged = Plugged::default();
    let mut apply = move |input| match (input, &devices) {
        (Input::Serial(byte), _) => commands.send_serial(&[byte]),
        (Input::Pause, _) => {
            let paused = state
                .iter()
                .try_for_each(|path| commands.pause(path.clone()));
            if let Err(e) = paused {
                eprintln!("{e}");
                eprintln!("{}", Event::PauseRefused);
            }
        }
        (Input::Resize(width, height), _) => {
            if let Some(resizer) = &resizer {
                resizer.resize(width, height);
            }
        }
        (Input::Text(byte), _) => text.push(byte),
        (Input::PlugUsb, _) => {
            let text = String::from_utf8_lossy(&std::mem::take(&mut text)).into_owned();
            if let Err(e) = plug(&usb, &plugged, &text) {
                eprintln!("{e}");
                eprintln!("{}", Event::UsbFailed);
            }
        }
        (Input::UnplugUsb(number), _) => {
            let port = plugged.lock().unwrap().get(&number).copied();
            if let Some(port) = port {
                usb.unplug(port);
            }
        }
        (Input::SendFile, _) => {
            let path = String::from_utf8_lossy(&std::mem::take(&mut text)).into_owned();
            match &desktop {
                Some(desktop) => desktop.send_file(path.into()),
                None => {
                    eprintln!("Envoi de {path} impossible : la VM n'a pas de lien avec son bureau");
                    eprintln!("{}", Event::Transfer(Transfer::Failed));
                }
            }
        }
        (Input::Key(code, pressed), Some((keyboard, _))) => keyboard.send(code, pressed),
        (Input::Move(x, y), Some((_, pointer))) => pointer.move_to(x, y),
        (Input::Button(button, pressed), Some((_, pointer))) => pointer.button(button, pressed),
        (Input::Scroll(x, y), Some((_, pointer))) => pointer.scroll(x, y),
        (_, None) => {}
    };
    thread::Builder::new()
        .name("entrees".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut message = [0; Input::LEN];
            while stdin.read_exact(&mut message).is_ok() {
                Input::decode(&message).into_iter().for_each(&mut apply);
            }
            if let Err(e) = control.stop() {
                eprintln!("arrêt impossible : {e}");
            }
        })?;
    Ok(())
}

/// Annonce l'écran, puis dit quand l'invité écoute son clavier et sa souris.
fn announce(display: Display, resizable: bool) -> io::Result<(Keyboard, Pointer)> {
    let Display {
        framebuffer,
        keyboard,
        pointer,
        ..
    } = display;
    eprintln!(
        "{}",
        Event::Screen {
            address: framebuffer.host_address(),
            width: framebuffer.width,
            height: framebuffer.height,
            live: framebuffer.live_address(),
            resizable,
        }
    );
    let listeners = (keyboard.clone(), pointer.clone());
    thread::Builder::new()
        .name("etat des entrees".into())
        .spawn(move || {
            // L'adresse annoncée doit rester valable.
            let _framebuffer = framebuffer;
            let mut known = false;
            loop {
                let ready = listeners.0.is_active() && listeners.1.is_active();
                if ready != known {
                    known = ready;
                    eprintln!("{}", Event::InputReady(ready));
                }
                thread::sleep(READY_POLL);
            }
        })?;
    Ok((keyboard, pointer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_survive_the_trip() {
        for input in [
            Input::Serial(0xE9),
            Input::Key(125, true),
            Input::Move(0, 0x7FFF),
            Input::Button(PointerButton::Middle, false),
            Input::Scroll(-1, 3),
            Input::Resize(1920, u32::MAX),
            Input::Pause,
            Input::Text(0xE9),
            Input::SendFile,
            Input::PlugUsb,
            Input::UnplugUsb(u32::MAX),
        ] {
            assert_eq!(Input::decode(&input.encode()), Some(input));
        }
        assert_eq!(Input::decode(&[99; Input::LEN]), None);
        assert_eq!(Input::decode(&[3; Input::LEN]), None);
    }

    #[test]
    fn events_are_told_apart_from_messages() {
        for event in [
            Event::Screen {
                address: 0x7FF0_1234_5000,
                width: 1280,
                height: 720,
                live: 4096,
                resizable: true,
            },
            Event::InputReady(true),
            Event::PauseRefused,
            Event::Transfer(Transfer::Sending(42)),
            Event::Transfer(Transfer::Received),
            Event::Transfer(Transfer::Failed),
            Event::FileReceived,
            Event::UsbPlugged(2),
            Event::UsbReleased(u32::MAX),
            Event::UsbFailed,
            Event::Usage {
                at: Duration::from_millis(2500),
                total: Usage {
                    cpu: Duration::from_millis(900),
                    disk_read: 1,
                    disk_written: 2,
                    net_received: 3,
                    net_sent: 4,
                },
                memory: 512 << 20,
            },
        ] {
            assert_eq!(Event::parse(&event.to_string()), Some(event));
        }
        assert_eq!(Event::parse("screen 1 2 3"), None);
        assert_eq!(Event::parse("\u{2}screen 1 2 3 4"), None);
        assert_eq!(Event::parse("\u{2}usage 1 2 3 4 5 6"), None);
    }
}
