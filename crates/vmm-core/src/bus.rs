//! Bus d'adresses : associe des plages de ports ou de MMIO à des périphériques.

use std::collections::BTreeMap;
use std::sync::Mutex;

use vmm_devices::BusDevice;
use vmm_devices::state::{self, Archive, Stored};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum BusError {
    #[error("plage vide ou dépassant l'espace d'adressage à {0:#x}")]
    InvalidRange(u64),
    #[error("la plage à {0:#x} chevauche un périphérique existant")]
    Overlap(u64),
}

struct Entry {
    len: u64,
    device: Mutex<Box<dyn BusDevice>>,
}

#[derive(Default)]
pub struct Bus {
    entries: BTreeMap<u64, Entry>,
}

impl Stored for Bus {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        for (base, entry) in &mut self.entries {
            state.same(base)?;
            entry.device.get_mut().unwrap().store(state)?;
        }
        Ok(())
    }
}

impl Bus {
    pub fn insert(
        &mut self,
        base: u64,
        len: u64,
        device: Box<dyn BusDevice>,
    ) -> Result<(), BusError> {
        let last = len
            .checked_sub(1)
            .and_then(|n| base.checked_add(n))
            .ok_or(BusError::InvalidRange(base))?;
        // Le dernier voisin commençant avant la fin de la plage est le seul
        // qui puisse la chevaucher.
        if let Some((start, entry)) = self.entries.range(..=last).next_back()
            && start + (entry.len - 1) >= base
        {
            return Err(BusError::Overlap(base));
        }
        let device = Mutex::new(device);
        self.entries.insert(base, Entry { len, device });
        Ok(())
    }

    /// Les octets sans périphérique valent 0xFF, comme sur un vrai bus.
    pub fn read(&self, addr: u64, data: &mut [u8]) {
        data.fill(0xFF);
        if let Some((entry, offset, len)) = self.find(addr, data.len()) {
            entry.device.lock().unwrap().read(offset, &mut data[..len]);
        }
    }

    pub fn write(&self, addr: u64, data: &[u8]) {
        if let Some((entry, offset, len)) = self.find(addr, data.len()) {
            entry.device.lock().unwrap().write(offset, &data[..len]);
        }
    }

    /// Périphérique à `addr`, décalage dans sa plage et taille d'accès bornée.
    fn find(&self, addr: u64, len: usize) -> Option<(&Entry, u64, usize)> {
        let (base, entry) = self.entries.range(..=addr).next_back()?;
        let offset = addr - base;
        let available = entry.len.checked_sub(offset).filter(|&n| n > 0)?;
        let len = usize::try_from(available).map_or(len, |n| n.min(len));
        Some((entry, offset, len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renvoie le décalage lu dans chaque octet.
    struct Offsets;

    impl BusDevice for Offsets {
        fn read(&mut self, offset: u64, data: &mut [u8]) {
            for (i, byte) in data.iter_mut().enumerate() {
                *byte = offset as u8 + i as u8;
            }
        }

        fn write(&mut self, _: u64, _: &[u8]) {}
    }

    fn bus() -> Bus {
        let mut bus = Bus::default();
        bus.insert(0x100, 8, Box::new(Offsets)).unwrap();
        bus
    }

    #[test]
    fn routes_with_relative_offset() {
        let mut data = [0; 2];
        bus().read(0x103, &mut data);
        assert_eq!(data, [3, 4]);
    }

    #[test]
    fn unmapped_bytes_read_as_ff() {
        let bus = bus();
        let mut data = [0; 4];
        bus.read(0x106, &mut data);
        assert_eq!(data, [6, 7, 0xFF, 0xFF]);
        for addr in [0xFF, 0x108] {
            let mut data = [0];
            bus.read(addr, &mut data);
            assert_eq!(data, [0xFF]);
        }
    }

    #[test]
    fn rejects_bad_ranges() {
        let mut bus = bus();
        for (base, len) in [(0x100, 8), (0xFF, 2), (0x107, 1), (0xF0, 0x100)] {
            let result = bus.insert(base, len, Box::new(Offsets));
            assert_eq!(result, Err(BusError::Overlap(base)));
        }
        for (base, len) in [(0x200, 0), (u64::MAX, 2)] {
            let result = bus.insert(base, len, Box::new(Offsets));
            assert_eq!(result, Err(BusError::InvalidRange(base)));
        }
        assert_eq!(bus.insert(0x108, 8, Box::new(Offsets)), Ok(()));
        assert_eq!(bus.insert(0xF8, 8, Box::new(Offsets)), Ok(()));
    }
}
