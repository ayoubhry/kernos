//! Registres ACPI d'arrêt et de redémarrage (profil « hardware-reduced »).

use std::sync::{Arc, Mutex};

use crate::BusDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    PowerOff,
    Reset,
}

/// Dernière demande de l'invité, partagée avec la boucle d'exécution.
#[derive(Clone, Default)]
pub struct PowerControl(Arc<Mutex<Option<PowerEvent>>>);

impl PowerControl {
    pub const BASE: u16 = 0x600;
    pub const LEN: u64 = 3;
    /// Registre `SLEEP_CONTROL_REG` de la FADT.
    pub const SLEEP_CONTROL: u16 = Self::BASE;
    /// Registre `SLEEP_STATUS_REG` de la FADT.
    pub const SLEEP_STATUS: u16 = Self::BASE + 1;
    /// Registre `RESET_REG` de la FADT.
    pub const RESET: u16 = Self::BASE + 2;
    pub const RESET_VALUE: u8 = 1;
    /// Valeur `SLP_TYP` de l'état S5, reprise par l'objet `_S5_` de la DSDT.
    pub const S5_SLEEP_TYPE: u8 = 5;

    pub fn event(&self) -> Option<PowerEvent> {
        *self.0.lock().unwrap()
    }
}

impl BusDevice for PowerControl {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        const SLEEP_ENABLE: u8 = 1 << 5;
        const SLEEP_OFF: u8 = PowerControl::S5_SLEEP_TYPE << 2 | SLEEP_ENABLE;
        const RESET_OFFSET: u64 = (PowerControl::RESET - PowerControl::BASE) as u64;
        let event = match (offset, data) {
            (0, [SLEEP_OFF, ..]) => PowerEvent::PowerOff,
            (RESET_OFFSET, [PowerControl::RESET_VALUE, ..]) => PowerEvent::Reset,
            _ => return,
        };
        *self.0.lock().unwrap() = Some(event);
    }
}

/// Commande de redémarrage du contrôleur clavier, la seule que le firmware UEFI
/// connaisse. Le contrôleur lui-même reste absent.
pub struct KeyboardReset(pub PowerControl);

impl KeyboardReset {
    pub const BASE: u16 = 0x64;
    pub const LEN: u64 = 1;
}

impl BusDevice for KeyboardReset {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        data.fill(0xFF);
    }

    fn write(&mut self, _offset: u64, data: &[u8]) {
        const PULSE_RESET: u8 = 0xFE;
        if data == [PULSE_RESET] {
            *self.0.0.lock().unwrap() = Some(PowerEvent::Reset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_guest_requests() {
        let mut power = PowerControl::default();
        power.write(0, &[PowerControl::S5_SLEEP_TYPE << 2]); // sans SLP_EN
        power.write(2, &[0]);
        assert_eq!(power.event(), None);
        power.write(0, &[0x34]);
        assert_eq!(power.event(), Some(PowerEvent::PowerOff));
        power.write(2, &[1]);
        assert_eq!(power.event(), Some(PowerEvent::Reset));
    }

    #[test]
    fn keyboard_controller_resets_the_machine() {
        let power = PowerControl::default();
        let mut keyboard = KeyboardReset(power.clone());
        keyboard.write(0, &[0xAA]);
        assert_eq!(power.event(), None);
        keyboard.write(0, &[0xFE]);
        assert_eq!(power.event(), Some(PowerEvent::Reset));
    }
}
