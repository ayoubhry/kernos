//! VirtIO-Input : clavier et pointeur, avec les codes d'événements de Linux.

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use vm_memory::{Bytes, GuestMemoryMmap};

use super::queue::Chain;
use super::{ConfigSelector, Notifier, VirtioDevice};
use crate::input::{
    ABS_X, ABS_Y, EV_ABS, EV_KEY, EV_REL, EventQueue, Keyboard, Pointer, PointerButton, REL_HWHEEL,
    REL_WHEEL, REL_X, REL_Y,
};

use crate::state::{self, Archive};

const EVENT_QUEUE: usize = 0;
const EV_REP: u16 = 0x14;
/// `KEY_MICMUTE`, dernier code du clavier classique.
const LAST_KEY: u16 = 248;
const KEY_BACK: u16 = 158;
const KEY_HOME: u16 = 172;
const BTN_TOUCH: u16 = 0x14A;
/// L'endroit touché est celui que l'écran montre.
const PROP_DIRECT: u16 = 1;

const CONFIG_NAME: u8 = 0x01;
const CONFIG_PROPERTIES: u8 = 0x10;
const CONFIG_EVENT_BITS: u8 = 0x11;
const CONFIG_AXIS: u8 = 0x12;
const CONFIG_HEADER_LEN: usize = 8;
const CONFIG_LEN: usize = CONFIG_HEADER_LEN + 128;

#[derive(Clone, Copy)]
enum Kind {
    Keyboard,
    Pointer,
    Touch,
}

pub struct Input {
    kind: Kind,
    shared: Arc<EventQueue>,
}

impl Input {
    pub fn keyboard() -> (Self, Keyboard) {
        let shared = Arc::<EventQueue>::default();
        let device = Self {
            kind: Kind::Keyboard,
            shared: shared.clone(),
        };
        (device, Keyboard(shared))
    }

    pub fn pointer() -> (Self, Pointer) {
        Self::pointing(Kind::Pointer)
    }

    /// Écran tactile, pour Android, qui ignore les tablettes. Le bouton gauche
    /// touche l'écran ; le droit revient en arrière et celui du milieu à l'accueil.
    pub fn touch() -> (Self, Pointer) {
        Self::pointing(Kind::Touch)
    }

    fn pointing(kind: Kind) -> (Self, Pointer) {
        let shared = Arc::<EventQueue>::default();
        let device = Self {
            kind,
            shared: shared.clone(),
        };
        (device, Pointer(shared))
    }
}

/// Réponse à une question du pilote ; vide si elle ne nous concerne pas.
fn describe(kind: Kind, select: u8, detail: u8) -> Vec<u8> {
    let buttons = PointerButton::Left as u16..=PointerButton::Middle as u16;
    match (kind, select, u16::from(detail)) {
        (Kind::Keyboard, CONFIG_NAME, _) => b"Kernos Keyboard".to_vec(),
        (Kind::Keyboard, CONFIG_EVENT_BITS, EV_KEY) => bitmap(1..=LAST_KEY),
        // Le noyau de l'invité répète lui-même les touches maintenues.
        (Kind::Keyboard, CONFIG_EVENT_BITS, EV_REP) => bitmap(0..=1),
        (Kind::Pointer, CONFIG_NAME, _) => b"Kernos Tablet".to_vec(),
        (Kind::Pointer, CONFIG_EVENT_BITS, EV_KEY) => bitmap(buttons),
        (Kind::Pointer, CONFIG_EVENT_BITS, EV_REL) => bitmap([REL_HWHEEL, REL_WHEEL]),
        (Kind::Pointer, CONFIG_EVENT_BITS, EV_ABS) => bitmap([ABS_X, ABS_Y]),
        (Kind::Touch, CONFIG_NAME, _) => b"Kernos Touch".to_vec(),
        (Kind::Touch, CONFIG_PROPERTIES, _) => bitmap([PROP_DIRECT]),
        // Android n'écoute la molette que d'un appareil qui est aussi une souris.
        (Kind::Touch, CONFIG_EVENT_BITS, EV_KEY) => {
            bitmap(buttons.map(touch_code).chain([PointerButton::Left as u16]))
        }
        (Kind::Touch, CONFIG_EVENT_BITS, EV_REL) => bitmap([REL_X, REL_Y, REL_HWHEEL, REL_WHEEL]),
        (Kind::Touch, CONFIG_EVENT_BITS, EV_ABS) => bitmap([ABS_X, ABS_Y]),
        (Kind::Pointer | Kind::Touch, CONFIG_AXIS, ABS_X | ABS_Y) => {
            // Minimum, maximum, bruit, zone morte, résolution.
            [0, Pointer::MAX, 0, 0, 0].map(i32::to_le_bytes).concat()
        }
        _ => Vec::new(),
    }
}

/// Ce que devient un bouton de la souris sur l'écran tactile.
fn touch_code(button: u16) -> u16 {
    const RIGHT: u16 = PointerButton::Right as u16;
    const MIDDLE: u16 = PointerButton::Middle as u16;
    match button {
        RIGHT => KEY_BACK,
        MIDDLE => KEY_HOME,
        _ => BTN_TOUCH,
    }
}

fn bitmap(codes: impl IntoIterator<Item = u16>) -> Vec<u8> {
    let mut bits = Vec::new();
    for code in codes {
        let byte = usize::from(code / 8);
        bits.resize(bits.len().max(byte + 1), 0);
        bits[byte] |= 1 << (code % 8);
    }
    bits
}

impl VirtioDevice for Input {
    const DEVICE_TYPE: u16 = 18;
    const PCI_CLASS: u32 = 0x09_8000;
    /// Événements, puis état des voyants, que l'on ignore.
    const QUEUE_COUNT: usize = 2;

    fn features(&self) -> u64 {
        0
    }

    fn config(&self) -> Vec<u8> {
        vec![0; CONFIG_LEN]
    }

    fn config_selector(&self) -> Option<ConfigSelector> {
        let kind = self.kind;
        // Le pilote écrit sa question dans les deux premiers octets.
        Some(Box::new(move |config| {
            let answer = describe(kind, config[0], config[1]);
            config[2] = answer.len() as u8;
            config[3..].fill(0);
            config[CONFIG_HEADER_LEN..][..answer.len()].copy_from_slice(&answer);
        }))
    }

    fn start(&mut self, notifier: Notifier) -> io::Result<()> {
        self.shared.on_event(move || notifier.wake(EVENT_QUEUE));
        Ok(())
    }

    fn is_ready(&self, queue: usize) -> bool {
        if queue != EVENT_QUEUE {
            return true;
        }
        // Appelé seulement une fois la file activée par un pilote.
        self.shared.active.store(true, Ordering::Release);
        !self.shared.events.lock().unwrap().is_empty()
    }

    fn handle(&mut self, queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32 {
        if queue != EVENT_QUEUE {
            return 0;
        }
        let Some(mut event) = self.shared.events.lock().unwrap().pop_front() else {
            return 0;
        };
        if matches!(self.kind, Kind::Touch) && event.kind == EV_KEY {
            event.code = touch_code(event.code);
        }
        let mut bytes = [0; 8];
        bytes[..2].copy_from_slice(&event.kind.to_le_bytes());
        bytes[2..4].copy_from_slice(&event.code.to_le_bytes());
        bytes[4..].copy_from_slice(&event.value.to_le_bytes());
        match chain.writable.first() {
            Some(buffer) if buffer.len as usize >= bytes.len() => {
                let written = memory.write_slice(&bytes, buffer.addr);
                written.map_or(0, |()| bytes.len() as u32)
            }
            _ => 0,
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.shared.store(state)
    }
}

#[cfg(test)]
mod tests {
    use vm_memory::GuestAddress;

    use super::super::queue::tests::Driver;
    use super::*;
    use crate::input::MAX_PENDING;

    #[test]
    fn events_reach_an_active_guest_only() {
        let mut driver = Driver::new();
        let (mut input, keyboard) = Input::keyboard();
        keyboard.send(30, true);
        assert!(!keyboard.is_active());
        assert!(!input.is_ready(EVENT_QUEUE), "touche antérieure au pilote");

        keyboard.send(31, true);
        for expected in [[1, 0, 31, 0, 1, 0, 0, 0], [0; 8]] {
            assert!(input.is_ready(EVENT_QUEUE));
            driver.submit(&[(0x5000, 8, true)]);
            let chain = driver.queue.pop(&driver.memory).unwrap().unwrap();
            assert_eq!(input.handle(EVENT_QUEUE, &driver.memory, &chain), 8);
            let event: [u8; 8] = driver.memory.read_obj(GuestAddress(0x5000)).unwrap();
            assert_eq!(event, expected);
        }
        assert!(!input.is_ready(EVENT_QUEUE));

        for _ in 0..MAX_PENDING {
            keyboard.send(30, true);
        }
        assert!(input.shared.events.lock().unwrap().len() <= MAX_PENDING);
    }

    #[test]
    fn configuration_answers_the_driver() {
        let ask = |input: &Input, select, detail| {
            let mut config = input.config();
            (config[0], config[1]) = (select, detail);
            input.config_selector().unwrap()(&mut config);
            config[CONFIG_HEADER_LEN..][..usize::from(config[2])].to_vec()
        };
        let (keyboard, _) = Input::keyboard();
        let keys = ask(&keyboard, CONFIG_EVENT_BITS, EV_KEY as u8);
        assert_eq!((keys[0], keys[1], keys.len()), (0xFE, 0xFF, 32));
        assert!(ask(&keyboard, CONFIG_EVENT_BITS, EV_ABS as u8).is_empty());

        let (pointer, _) = Input::pointer();
        let buttons = ask(&pointer, CONFIG_EVENT_BITS, EV_KEY as u8);
        assert_eq!((buttons.len(), buttons[34]), (35, 0b111));
        assert_eq!(ask(&pointer, CONFIG_AXIS, 1)[4..8], [0xFF, 0x7F, 0, 0]);
        assert!(ask(&pointer, 0xFF, 0xFF).is_empty());
        assert!(ask(&pointer, CONFIG_PROPERTIES, 0).is_empty());

        // Android n'écoute qu'un pointeur posé sur l'écran et qui le touche.
        let (touch, _) = Input::touch();
        assert_eq!(ask(&touch, CONFIG_PROPERTIES, 0), [0b10]);
        let keys = ask(&touch, CONFIG_EVENT_BITS, EV_KEY as u8);
        for button in [BTN_TOUCH, KEY_BACK, KEY_HOME] {
            let byte = keys[usize::from(button / 8)];
            assert_ne!(byte & 1 << (button % 8), 0, "{button:#x}");
        }
        assert_eq!(ask(&touch, CONFIG_AXIS, 1)[4..8], [0xFF, 0x7F, 0, 0]);
        let pressed = [PointerButton::Left, PointerButton::Right].map(|b| touch_code(b as u16));
        assert_eq!(pressed, [BTN_TOUCH, KEY_BACK]);
    }
}
