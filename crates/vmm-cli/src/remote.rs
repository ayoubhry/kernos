//! VM pilotée par un autre programme (`boot --supervised`).
//!
//! Il reçoit les [`Event`] sur la sortie d'erreur, une ligne chacun. Avec
//! `--display`, il lit l'image directement dans la mémoire du processus de la VM
//! et envoie clavier, souris et port série sur l'entrée standard ([`Input`]).

use std::fmt;
use std::io::{self, Read};
use std::thread;
use std::time::{Duration, Instant};

use vmm_core::{Display, MachineControl, PointerButton, Usage};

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
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// L'image, 4 octets par pixel (bleu, vert, rouge, ignoré), est à cette
    /// adresse du processus de la VM jusqu'à ce qu'il se termine.
    Screen {
        address: usize,
        width: u32,
        height: u32,
    },
    /// Le système de la VM écoute, ou non, le clavier et la souris. Tant qu'il
    /// ne le fait pas, seul le port série reçoit les touches.
    InputReady(bool),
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
            } => write!(f, "{EVENT_MARK}screen {address} {width} {height}"),
            Self::InputReady(ready) => write!(f, "{EVENT_MARK}input {ready}"),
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
            }),
            "input" => Some(Self::InputReady(words.next()?.parse().ok()?)),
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

/// Annonce l'écran et applique les entrées reçues, depuis des threads qui
/// durent jusqu'à la fin du programme. La fin de l'entrée arrête la VM.
pub(crate) fn serve(control: MachineControl, display: Display) -> io::Result<()> {
    let Display {
        framebuffer,
        keyboard,
        pointer,
    } = display;
    eprintln!(
        "{}",
        Event::Screen {
            address: framebuffer.host_address(),
            width: framebuffer.width,
            height: framebuffer.height,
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
    thread::Builder::new()
        .name("entrees".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut message = [0; Input::LEN];
            while stdin.read_exact(&mut message).is_ok() {
                match Input::decode(&message) {
                    Some(Input::Serial(byte)) => control.send_serial(&[byte]),
                    Some(Input::Key(code, pressed)) => keyboard.send(code, pressed),
                    Some(Input::Move(x, y)) => pointer.move_to(x, y),
                    Some(Input::Button(button, pressed)) => pointer.button(button, pressed),
                    Some(Input::Scroll(x, y)) => pointer.scroll(x, y),
                    None => {}
                }
            }
            if let Err(e) = control.stop() {
                eprintln!("arrêt impossible : {e}");
            }
        })?;
    Ok(())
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
        ] {
            assert_eq!(Input::decode(&input.encode()), Some(input));
        }
        assert_eq!(Input::decode(&[9; Input::LEN]), None);
        assert_eq!(Input::decode(&[3; Input::LEN]), None);
    }

    #[test]
    fn events_are_told_apart_from_messages() {
        for event in [
            Event::Screen {
                address: 0x7FF0_1234_5000,
                width: 1280,
                height: 720,
            },
            Event::InputReady(true),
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
        assert_eq!(Event::parse("\u{2}screen 1 2"), None);
        assert_eq!(Event::parse("\u{2}usage 1 2 3 4 5 6"), None);
    }
}
