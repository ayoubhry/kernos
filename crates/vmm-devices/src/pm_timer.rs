//! Compteur de temps ACPI : la seule horloge que le firmware UEFI sait lire.

use crate::BusDevice;
use crate::state::{self, Archive, Clock, Stored};

const FREQUENCY: u128 = 3_579_545;

#[derive(Default)]
pub struct PmTimer(Clock);

impl PmTimer {
    /// Adresse fixée par le firmware EDK2 de Cloud Hypervisor.
    pub const BASE: u16 = 0x608;
    pub const LEN: u64 = 4;
}

impl BusDevice for PmTimer {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        // Repasse à zéro toutes les 20 minutes, comme un vrai compteur 32 bits.
        let ticks = (self.0.elapsed().as_nanos() * FREQUENCY / 1_000_000_000) as u32;
        let bytes = ticks.to_le_bytes();
        for (byte, value) in data.iter_mut().zip(bytes.iter().skip(offset as usize)) {
            *byte = *value;
        }
    }

    fn write(&mut self, _offset: u64, _data: &[u8]) {}

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.0.store(state)
    }
}

#[cfg(test)]
mod tests {
    use crate::state::tests::transfer;

    use super::*;

    #[test]
    fn counts_at_the_standard_rate() {
        let mut timer = PmTimer::default();
        transfer(&mut 10_000_000_000u64, &mut timer.0);
        let mut data = [0; 4];
        timer.read(0, &mut data);
        let ticks = u32::from_le_bytes(data);
        assert!((35_795_450..39_000_000).contains(&ticks), "{ticks}");
    }
}
