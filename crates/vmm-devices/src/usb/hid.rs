//! Clavier et tablette USB (classe HID), que tous les systèmes connaissent.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::input::{
    ABS_X, ABS_Y, EV_ABS, EV_KEY, EV_REL, EV_SYN, Event, EventQueue, PointerButton, REL_HWHEEL,
    REL_WHEEL,
};
use crate::state::{self, Archive, Stored};

/// Clavier du protocole d'amorçage : 8 touches de contrôle, puis 6 autres.
const KEYBOARD_REPORT: [u8; 63] = [
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, // clavier
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81,
    0x02, // touches de contrôle
    0x95, 0x01, 0x75, 0x08, 0x81, 0x01, // octet réservé
    0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, // voyants
    0x95, 0x01, 0x75, 0x03, 0x91, 0x01, // complément
    0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x25, 0x7F, 0x05, 0x07, 0x19, 0x00, 0x29, 0x7F, 0x81,
    0x00, // touches
    0xC0,
];

/// Souris en coordonnées absolues : boutons, X, Y, molette et défilement.
const TABLET_REPORT: [u8; 78] = [
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, // souris
    0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81,
    0x02, // boutons
    0x95, 0x01, 0x75, 0x05, 0x81, 0x01, // complément
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81,
    0x02, // position
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, // molette
    0x05, 0x0C, 0x0A, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81,
    0x06, // défilement horizontal
    0xC0, 0xC0,
];

const DESCRIPTOR_DEVICE: u8 = 1;
const DESCRIPTOR_CONFIGURATION: u8 = 2;
const DESCRIPTOR_STRING: u8 = 3;
const DESCRIPTOR_HID: u8 = 0x21;
const DESCRIPTOR_REPORT: u8 = 0x22;

const FIRST_MODIFIER: u8 = 0xE0;

#[derive(Clone, Copy)]
pub enum Kind {
    Keyboard,
    Pointer,
}

pub struct Hid {
    kind: Kind,
    queue: Arc<EventQueue>,
    configuration: u8,
    protocol: u8,
    idle: u8,
    /// Dernier état transmis au système.
    report: Vec<u8>,
}

impl Stored for Hid {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.queue.store(state)?;
        self.configuration.store(state)?;
        self.protocol.store(state)?;
        self.idle.store(state)?;
        self.report.as_mut_slice().store(state)
    }
}

impl Hid {
    pub fn new(kind: Kind, queue: Arc<EventQueue>) -> Self {
        let mut this = Self {
            kind,
            queue,
            configuration: 0,
            protocol: 1,
            idle: 0,
            report: Vec::new(),
        };
        this.reset();
        this
    }

    /// Plus aucun pilote n'écoute.
    pub fn reset(&mut self) {
        self.queue.active.store(false, Ordering::Release);
        self.queue.events.lock().unwrap().clear();
        (self.configuration, self.protocol, self.idle) = (0, 1, 0);
        self.report = match self.kind {
            Kind::Keyboard => vec![0; 8],
            Kind::Pointer => vec![0; 7],
        };
    }

    /// Un pilote attend les événements.
    pub fn activate(&mut self) {
        self.queue.active.store(true, Ordering::Release);
    }

    /// Répond à une requête de contrôle ; `None` la refuse.
    pub fn control(&mut self, setup: [u8; 8]) -> Option<Vec<u8>> {
        const CLASS_INTERFACE_IN: u8 = 0xA1;
        const CLASS_INTERFACE_OUT: u8 = 0x21;
        let [kind, request, low, high, _, _, len_low, len_high] = setup;
        let mut answer = match (kind, request) {
            // État du périphérique (alimenté seul), de l'interface, du canal.
            (0x80, 0x00) => vec![1, 0],
            (0x81 | 0x82, 0x00) => vec![0, 0],
            (0x80 | 0x81, 0x06) => self.descriptor(high, low)?,
            (0x80, 0x08) => vec![self.configuration],
            (0x00, 0x09) => {
                self.configuration = low;
                Vec::new()
            }
            (0x81, 0x0A) => vec![0],
            (0x01, 0x0B) | (0x00..=0x02, 0x01 | 0x03) => Vec::new(),
            (CLASS_INTERFACE_IN, 0x01) => self.report.clone(),
            (CLASS_INTERFACE_IN, 0x02) => vec![self.idle],
            (CLASS_INTERFACE_IN, 0x03) => vec![self.protocol],
            // Voyants du clavier : personne ne les regarde.
            (CLASS_INTERFACE_OUT, 0x09) => Vec::new(),
            (CLASS_INTERFACE_OUT, 0x0A) => {
                self.idle = high;
                Vec::new()
            }
            (CLASS_INTERFACE_OUT, 0x0B) => {
                self.protocol = low;
                Vec::new()
            }
            _ => return None,
        };
        answer.truncate(u16::from_le_bytes([len_low, len_high]).into());
        Some(answer)
    }

    fn report_descriptor(&self) -> &'static [u8] {
        match self.kind {
            Kind::Keyboard => &KEYBOARD_REPORT,
            Kind::Pointer => &TABLET_REPORT,
        }
    }

    fn descriptor(&self, kind: u8, index: u8) -> Option<Vec<u8>> {
        // Identifiants réservés aux essais ; les pilotes suivent la classe.
        const VENDOR: u16 = 0x1209;
        let (product, subclass, protocol, name) = match self.kind {
            Kind::Keyboard => (1u16, 1, 1, "Kernos USB Keyboard"),
            Kind::Pointer => (2, 0, 0, "Kernos USB Tablet"),
        };
        let report_len = self.report_descriptor().len() as u8;
        let hid = [
            9,
            DESCRIPTOR_HID,
            0x11,
            0x01,
            0,
            1,
            DESCRIPTOR_REPORT,
            report_len,
            0,
        ];
        Some(match (kind, index) {
            (DESCRIPTOR_DEVICE, _) => {
                let [vendor_low, vendor_high] = VENDOR.to_le_bytes();
                let [low, high] = product.to_le_bytes();
                // USB 2.0, canal de contrôle de 64 octets.
                vec![
                    18,
                    1,
                    0,
                    2,
                    0,
                    0,
                    0,
                    64,
                    vendor_low,
                    vendor_high,
                    low,
                    high,
                    0,
                    1,
                    1,
                    2,
                    3,
                    1,
                ]
            }
            (DESCRIPTOR_CONFIGURATION, _) => {
                let mut all = vec![9, 2, 34, 0, 1, 1, 0, 0xC0, 0];
                all.extend([9, 4, 0, 0, 1, 3, subclass, protocol, 0]);
                all.extend(hid);
                // Canal d'interruption 1, 8 octets toutes les 4 ms.
                all.extend([7, 5, 0x81, 3, 8, 0, 4]);
                all
            }
            (DESCRIPTOR_STRING, 0) => vec![4, 3, 0x09, 0x04],
            (DESCRIPTOR_STRING, 1..=3) => {
                let text = ["Kernos", name, "1"][usize::from(index) - 1];
                let mut all = vec![2 + 2 * text.len() as u8, 3];
                all.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
                all
            }
            (DESCRIPTOR_HID, _) => hid.to_vec(),
            (DESCRIPTOR_REPORT, _) => self.report_descriptor().to_vec(),
            _ => return None,
        })
    }

    /// Prochain état à transmettre, s'il a changé.
    pub fn next_report(&mut self) -> Option<Vec<u8>> {
        let queue = self.queue.clone();
        let mut events = queue.events.lock().unwrap();
        events.front()?;
        while let Some(event) = events.pop_front() {
            if event.kind == EV_SYN {
                break;
            }
            self.apply(event);
        }
        let report = self.report.clone();
        if let (Kind::Pointer, [.., wheel, pan]) = (self.kind, self.report.as_mut_slice()) {
            // La molette donne un mouvement, pas une position.
            (*wheel, *pan) = (0, 0);
        }
        Some(report)
    }

    fn apply(&mut self, event: Event) {
        let report = &mut self.report;
        let step = event.value.clamp(-127, 127) as i8 as u8;
        let [low, high, ..] = event.value.to_le_bytes();
        match (self.kind, event.kind, event.code) {
            (Kind::Keyboard, EV_KEY, code) => {
                let usage = usage(code);
                let pressed = event.value != 0;
                if usage >= FIRST_MODIFIER {
                    set_bit(&mut report[0], usage - FIRST_MODIFIER, pressed);
                } else if usage != 0 {
                    let keys = &mut report[2..];
                    let known = keys.iter().position(|&key| key == usage);
                    // Au-delà de six touches, les suivantes sont perdues.
                    let free = keys.iter().position(|&key| key == 0);
                    match (pressed, known, free) {
                        (true, None, Some(i)) => keys[i] = usage,
                        (false, Some(i), _) => keys[i] = 0,
                        _ => {}
                    }
                }
            }
            (Kind::Pointer, EV_KEY, code) => {
                let bit = code.wrapping_sub(PointerButton::Left as u16);
                if bit < 3 {
                    set_bit(&mut report[0], bit as u8, event.value != 0);
                }
            }
            (Kind::Pointer, EV_ABS, ABS_X) => (report[1], report[2]) = (low, high),
            (Kind::Pointer, EV_ABS, ABS_Y) => (report[3], report[4]) = (low, high),
            (Kind::Pointer, EV_REL, REL_WHEEL) => report[5] = step,
            (Kind::Pointer, EV_REL, REL_HWHEEL) => report[6] = step,
            _ => {}
        }
    }
}

fn set_bit(byte: &mut u8, bit: u8, on: bool) {
    *byte = *byte & !(1 << bit) | u8::from(on) << bit;
}

/// Code HID d'un `KEY_*` de Linux ; 0 s'il n'en a pas.
fn usage(key: u16) -> u8 {
    /// Codes 0 à 88, dans l'ordre des claviers de PC.
    const MAIN: [u8; 89] = [
        0x00, 0x29, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2D, 0x2E, 0x2A,
        0x2B, 0x14, 0x1A, 0x08, 0x15, 0x17, 0x1C, 0x18, 0x0C, 0x12, 0x13, 0x2F, 0x30, 0x28, 0xE0,
        0x04, 0x16, 0x07, 0x09, 0x0A, 0x0B, 0x0D, 0x0E, 0x0F, 0x33, 0x34, 0x35, 0xE1, 0x31, 0x1D,
        0x1B, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xE5, 0x55, 0xE2, 0x2C, 0x39, 0x3A,
        0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5F, 0x60, 0x61, 0x56,
        0x5C, 0x5D, 0x5E, 0x57, 0x59, 0x5A, 0x5B, 0x62, 0x63, 0x00, 0x00, 0x64, 0x44, 0x45,
    ];
    /// Codes 96 à 111 : pavé numérique, puis touches de déplacement.
    const EXTENDED: [u8; 16] = [
        0x58, 0xE4, 0x54, 0x46, 0xE6, 0x00, 0x4A, 0x52, 0x4B, 0x50, 0x4F, 0x4D, 0x51, 0x4E, 0x49,
        0x4C,
    ];
    match key {
        0..=88 => MAIN[usize::from(key)],
        96..=111 => EXTENDED[usize::from(key - 96)],
        119 => 0x48,
        125 => 0xE3,
        126 => 0xE7,
        127 => 0x65,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Keyboard, Pointer};

    #[test]
    fn keyboard_reports_modifiers_and_keys() {
        let queue = Arc::<EventQueue>::default();
        let mut hid = Hid::new(Kind::Keyboard, queue.clone());
        let keyboard = Keyboard(queue);
        keyboard.send(30, true);
        assert_eq!(hid.next_report(), None, "touche antérieure au pilote");
        hid.activate();
        for (key, pressed) in [(100, true), (16, true), (57, true), (16, false)] {
            keyboard.send(key, pressed);
        }
        let expected = [
            [0x40, 0, 0, 0, 0, 0, 0, 0],
            [0x40, 0, 0x14, 0, 0, 0, 0, 0],
            [0x40, 0, 0x14, 0x2C, 0, 0, 0, 0],
            [0x40, 0, 0, 0x2C, 0, 0, 0, 0],
        ];
        for report in expected {
            assert_eq!(hid.next_report().unwrap(), report);
        }
        assert_eq!(hid.next_report(), None);
    }

    #[test]
    fn tablet_reports_position_and_wheel() {
        let queue = Arc::<EventQueue>::default();
        let mut hid = Hid::new(Kind::Pointer, queue.clone());
        hid.activate();
        let pointer = Pointer(queue);
        pointer.move_to(0x1234, Pointer::MAX);
        pointer.button(PointerButton::Right, true);
        pointer.scroll(0, -1);
        pointer.button(PointerButton::Right, false);
        let expected = [
            [0, 0x34, 0x12, 0xFF, 0x7F, 0, 0],
            [2, 0x34, 0x12, 0xFF, 0x7F, 0, 0],
            [2, 0x34, 0x12, 0xFF, 0x7F, 0xFF, 0],
            [0, 0x34, 0x12, 0xFF, 0x7F, 0, 0],
        ];
        for report in expected {
            assert_eq!(hid.next_report().unwrap(), report);
        }
    }

    #[test]
    fn descriptors_announce_their_own_length() {
        for kind in [Kind::Keyboard, Kind::Pointer] {
            let mut hid = Hid::new(kind, Arc::default());
            let mut ask = |high| hid.control([0x80, 6, 0, high, 0, 0, 255, 0]);
            assert_eq!(ask(DESCRIPTOR_DEVICE).unwrap().len(), 18);
            let configuration = ask(DESCRIPTOR_CONFIGURATION).unwrap();
            assert_eq!(configuration.len(), usize::from(configuration[2]));
            let report = ask(DESCRIPTOR_REPORT).unwrap();
            assert_eq!(report.len(), usize::from(configuration[25]));
            assert_eq!(ask(0xFF), None);
        }
    }
}
