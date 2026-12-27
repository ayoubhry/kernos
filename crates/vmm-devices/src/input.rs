//! Clavier et pointeur vus de l'hôte, quel que soit le périphérique qui les
//! présente à l'invité. Les codes d'événements sont ceux de Linux.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::state::{self, Archive, Stored, stored};

/// Au-delà, l'invité ne suit plus : mieux vaut perdre des événements.
pub const MAX_PENDING: usize = 1024;

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_ABS: u16 = 3;
pub const REL_HWHEEL: u16 = 6;
pub const REL_WHEEL: u16 = 8;
pub const ABS_X: u16 = 0;
pub const ABS_Y: u16 = 1;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum PointerButton {
    Left = 0x110,
    Right = 0x111,
    Middle = 0x112,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Event {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}
stored!(Event { kind, code, value });

#[derive(Clone, Copy)]
pub enum Kind {
    Keyboard,
    Pointer,
}

#[derive(Default)]
pub struct EventQueue {
    pub events: Mutex<VecDeque<Event>>,
    /// Un pilote de l'invité a pris le périphérique en main.
    pub active: AtomicBool,
    on_event: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl EventQueue {
    /// Appelle `wake` après chaque événement ; ne se règle qu'une fois.
    pub fn on_event(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_event.set(Box::new(wake));
    }

    pub fn store(&self, state: &mut Archive) -> state::Result {
        self.events.lock().unwrap().store(state)?;
        let mut active = self.active.load(Ordering::Acquire);
        active.store(state)?;
        self.active.store(active, Ordering::Release);
        Ok(())
    }

    fn send(&self, events: &[Event]) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut pending = self.events.lock().unwrap();
        if pending.len() + events.len() < MAX_PENDING {
            pending.extend(events);
            // Marque la fin d'un groupe d'événements simultanés.
            pending.push_back(Event {
                kind: EV_SYN,
                code: 0,
                value: 0,
            });
        }
        drop(pending);
        if let Some(wake) = self.on_event.get() {
            wake();
        }
    }
}

/// Côté hôte du clavier.
#[derive(Clone)]
pub struct Keyboard(pub(crate) Arc<EventQueue>);

impl Keyboard {
    /// Faux tant qu'aucun système n'a pris le clavier : les touches sont perdues.
    pub fn is_active(&self) -> bool {
        self.0.active.load(Ordering::Acquire)
    }

    /// `code` est un `KEY_*` de Linux.
    pub fn send(&self, code: u16, pressed: bool) {
        self.0.send(&[Event {
            kind: EV_KEY,
            code,
            value: pressed.into(),
        }]);
    }
}

/// Côté hôte du pointeur, en coordonnées absolues comme une tablette : il n'y a
/// pas besoin de capturer la souris de l'hôte.
#[derive(Clone)]
pub struct Pointer(pub(crate) Arc<EventQueue>);

impl Pointer {
    /// Bord droit et bord bas de l'écran.
    pub const MAX: i32 = 0x7FFF;

    pub fn is_active(&self) -> bool {
        self.0.active.load(Ordering::Acquire)
    }

    pub fn move_to(&self, x: i32, y: i32) {
        self.0
            .send(&[(ABS_X, x), (ABS_Y, y)].map(|(code, value)| Event {
                kind: EV_ABS,
                code,
                value: value.clamp(0, Self::MAX),
            }));
    }

    pub fn button(&self, button: PointerButton, pressed: bool) {
        self.0.send(&[Event {
            kind: EV_KEY,
            code: button as u16,
            value: pressed.into(),
        }]);
    }

    /// Crans de molette : positifs vers la droite et vers le haut.
    pub fn scroll(&self, horizontal: i32, vertical: i32) {
        for (code, value) in [(REL_HWHEEL, horizontal), (REL_WHEEL, vertical)] {
            if value != 0 {
                self.0.send(&[Event {
                    kind: EV_REL,
                    code,
                    value,
                }]);
            }
        }
    }
}
