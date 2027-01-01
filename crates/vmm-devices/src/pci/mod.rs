//! Bus PCI : accès à la configuration par les ports 0xCF8/0xCFC et aiguillage
//! des accès mémoire vers les BAR des périphériques.

mod config;
pub(crate) mod msi;
mod msix;

use std::sync::{Arc, Mutex};

pub use config::PciConfig;
pub use msi::Msi;
pub use msix::Msix;

use crate::BusDevice;
use crate::state::{self, Archive, Stored};

/// Un périphérique PCI à une fonction et au plus un BAR mémoire.
pub trait PciDevice: Send {
    fn config(&mut self) -> &mut PciConfig;
    /// Appelé après chaque écriture de l'invité dans la configuration.
    fn config_written(&mut self) {}
    fn bar_read(&mut self, _offset: u64, data: &mut [u8]) {
        data.fill(0xFF);
    }
    fn bar_write(&mut self, _offset: u64, _data: &[u8]) {}
    /// Enregistre ou restaure tout sauf la configuration, déjà traitée. Une fois
    /// enregistré, le périphérique ne touche plus à la mémoire de l'invité.
    fn store(&mut self, _state: &mut Archive) -> state::Result {
        Ok(())
    }
}

struct HostBridge(PciConfig);

impl PciDevice for HostBridge {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.0
    }
}

pub struct PciBus {
    /// Registre 0xCF8 : adresse de configuration sélectionnée.
    address: u32,
    /// L'indice est le numéro d'emplacement ; tout est sur le bus 0.
    slots: Vec<Box<dyn PciDevice>>,
    /// Périphérique vu à l'emplacement [Self::CARD_SLOT] plutôt qu'au sien.
    card: Option<usize>,
}

impl PciBus {
    /// Android n'autorise ses applications à utiliser la carte graphique qu'aux
    /// emplacements 1, 2, 3 et 30. Ce dernier n'est jamais pris par un autre.
    const CARD_SLOT: usize = 30;

    pub fn new() -> Self {
        // Linux ne fait confiance au bus que s'il y trouve un pont hôte ; le
        // firmware UEFI reconnaît à celui-ci une machine Cloud Hypervisor.
        let bridge = HostBridge(PciConfig::new(0x8086, 0x0D57, 0x06_0000));
        Self {
            address: 0,
            slots: vec![Box::new(bridge)],
            card: None,
        }
    }

    /// Ajoute un périphérique, ou le refuse si le bus est plein. `bar` est
    /// l'adresse initiale de son BAR, que l'invité peut changer.
    pub fn add(&mut self, mut device: Box<dyn PciDevice>, bar: u32) -> bool {
        if self.slots.len() == Self::CARD_SLOT {
            return false;
        }
        device.config().set_bar_address(bar);
        self.slots.push(device);
        true
    }

    /// Met le dernier périphérique ajouté à l'emplacement des cartes graphiques ;
    /// le sien reste vide.
    pub fn move_last_to_card_slot(&mut self) {
        self.card = Some(self.slots.len() - 1);
    }

    /// Nombre d'emplacements occupés.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Périphérique et registre visés par un accès à 0xCFC + `offset`.
    fn selected(&mut self, offset: usize) -> Option<(&mut dyn PciDevice, usize)> {
        const ENABLE: u32 = 1 << 31;
        let bus_and_function = self.address & 0x00FF_0700;
        if self.address & ENABLE == 0 || bus_and_function != 0 {
            return None;
        }
        let slot = match (self.address >> 11 & 0x1F) as usize {
            Self::CARD_SLOT => self.card?,
            slot if self.card == Some(slot) => return None,
            slot => slot,
        };
        let register = (self.address & 0xFC) as usize + offset;
        Some((self.slots.get_mut(slot)?.as_mut(), register))
    }

    fn device_at(&mut self, addr: u64) -> Option<(&mut Box<dyn PciDevice>, u64)> {
        self.slots.iter_mut().find_map(|device| {
            let (start, len) = device.config().bar_range()?;
            let offset = addr.checked_sub(start).filter(|&offset| offset < len)?;
            Some((device, offset))
        })
    }
}

impl Stored for PciBus {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.address.store(state)?;
        state.same(&self.slots.len())?;
        for device in &mut self.slots {
            device.config().store(state)?;
            if state.is_loading() {
                device.config_written();
            }
            device.store(state)?;
        }
        Ok(())
    }
}

impl Default for PciBus {
    fn default() -> Self {
        Self::new()
    }
}

/// Ports de configuration, de 0xCF8 à 0xCFF.
pub struct PciConfigPorts(pub Arc<Mutex<PciBus>>);

impl PciConfigPorts {
    pub const BASE: u16 = 0xCF8;
    pub const LEN: u64 = 8;
}

impl BusDevice for PciConfigPorts {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let mut bus = self.0.lock().unwrap();
        data.fill(0xFF);
        if let Some(offset) = offset.checked_sub(4) {
            if let Some((device, register)) = bus.selected(offset as usize) {
                device.config().read(register, data);
            }
        } else if let (0, Ok(data)) = (offset, <&mut [u8; 4]>::try_from(data)) {
            *data = bus.address.to_le_bytes();
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut bus = self.0.lock().unwrap();
        if let Some(offset) = offset.checked_sub(4) {
            if let Some((device, register)) = bus.selected(offset as usize) {
                device.config().write(register, data);
                device.config_written();
            }
        } else if let (0, Ok(address)) = (offset, data.try_into()) {
            bus.address = u32::from_le_bytes(address);
        }
    }

    /// Le bus entier ; [`PciWindow`] n'en est qu'une autre vue.
    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.0.lock().unwrap().store(state)
    }
}

/// Fenêtre mémoire où l'invité place les BAR ; elle commence à `base`.
pub struct PciWindow {
    pub bus: Arc<Mutex<PciBus>>,
    pub base: u64,
}

impl BusDevice for PciWindow {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let mut bus = self.bus.lock().unwrap();
        let addr = self.base + offset;
        if let Some((device, offset)) = bus.device_at(addr) {
            device.bar_read(offset, data);
        } else {
            data.fill(0xFF);
            let mut devices = bus.slots.iter_mut();
            devices.any(|device| device.config().read_rom(addr, data));
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut bus = self.bus.lock().unwrap();
        if let Some((device, offset)) = bus.device_at(self.base + offset) {
            device.bar_write(offset, data);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use vmm_hypervisor::MovableRam;

    use super::*;

    /// Retient où l'invité l'a placée.
    #[derive(Default)]
    pub(crate) struct FakeRam(Mutex<Option<u64>>);

    impl MovableRam for FakeRam {
        fn place(&self, guest_addr: Option<u64>) -> vmm_hypervisor::Result<()> {
            *self.0.lock().unwrap() = guest_addr;
            Ok(())
        }
    }

    const WINDOW: u64 = 0xC000_0000;

    struct Probe(PciConfig);

    impl PciDevice for Probe {
        fn config(&mut self) -> &mut PciConfig {
            &mut self.0
        }

        fn bar_read(&mut self, offset: u64, data: &mut [u8]) {
            data.fill(offset as u8);
        }
    }

    fn setup() -> (PciConfigPorts, PciWindow) {
        let mut config = PciConfig::new(0x1234, 0x5678, 0xFF_0000);
        config.set_bar_size(0x1000);
        let mut bus = PciBus::new();
        assert!(bus.add(Box::new(Probe(config)), WINDOW as u32));
        let bus = Arc::new(Mutex::new(bus));
        let window = PciWindow {
            bus: bus.clone(),
            base: WINDOW,
        };
        (PciConfigPorts(bus), window)
    }

    fn select(ports: &mut PciConfigPorts, slot: u32, register: u32) {
        let address = 1 << 31 | slot << 11 | register;
        ports.write(0, &address.to_le_bytes());
    }

    fn read_u32(device: &mut impl BusDevice, offset: u64) -> u32 {
        let mut data = [0; 4];
        device.read(offset, &mut data);
        u32::from_le_bytes(data)
    }

    #[test]
    fn enumerates_present_slots_only() {
        let (mut ports, _) = setup();
        for (slot, id) in [(0, 0x0D57_8086), (1, 0x5678_1234), (2, 0xFFFF_FFFF)] {
            select(&mut ports, slot, 0);
            assert_eq!(read_u32(&mut ports, 4), id);
        }
        // Accès partiel : identifiant de périphérique seul.
        select(&mut ports, 1, 0);
        let mut id = [0; 2];
        ports.read(6, &mut id);
        assert_eq!(id, [0x78, 0x56]);
    }

    #[test]
    fn graphics_card_leaves_its_slot_empty() {
        let (mut ports, _) = setup();
        ports.0.lock().unwrap().move_last_to_card_slot();
        for (slot, id) in [(1, 0xFFFF_FFFF), (30, 0x5678_1234), (31, 0xFFFF_FFFF)] {
            select(&mut ports, slot, 0);
            assert_eq!(read_u32(&mut ports, 4), id);
        }
    }

    #[test]
    fn bar_is_sized_enabled_and_moved() {
        let (mut ports, mut window) = setup();
        assert_eq!(read_u32(&mut window, 0x42), 0xFFFF_FFFF, "BAR inactif");

        select(&mut ports, 1, 0x04);
        ports.write(4, &0b10u16.to_le_bytes());
        assert_eq!(read_u32(&mut window, 0x42), 0x4242_4242);

        select(&mut ports, 1, 0x10);
        ports.write(4, &0xFFFF_FFFFu32.to_le_bytes());
        assert_eq!(read_u32(&mut ports, 4), 0xFFFF_F000);

        ports.write(4, &0xC010_0000u32.to_le_bytes());
        assert_eq!(read_u32(&mut window, 0x42), 0xFFFF_FFFF);
        assert_eq!(read_u32(&mut window, 0x10_0042), 0x4242_4242);
    }

    #[test]
    fn card_memory_follows_its_bar_inside_the_window() {
        let ram = Arc::new(FakeRam::default());
        let mut config = PciConfig::new(0x1234, 0x5678, 0x03_8000);
        config.set_ram(ram.clone(), 3 << 20, WINDOW..WINDOW + (64 << 20));
        let place = || *ram.0.lock().unwrap();
        config.write(0x18, &0xFFFF_FFFFu32.to_le_bytes());
        let mut mask = [0; 4];
        config.read(0x18, &mut mask);
        assert_eq!(u32::from_le_bytes(mask), !((4 << 20) - 1));

        config.write(0x18, &(WINDOW as u32 + (8 << 20)).to_le_bytes());
        assert_eq!(place(), None, "mémoire inactive");
        config.write(0x04, &0b10u16.to_le_bytes());
        assert_eq!(place(), Some(WINDOW + (8 << 20)));
        config.write(0x18, &(WINDOW as u32 + (60 << 20)).to_le_bytes());
        assert_eq!(place(), Some(WINDOW + (60 << 20)));
        // Sur la RAM de la machine, puis après la fenêtre.
        for outside in [0, WINDOW as u32 + (64 << 20)] {
            config.write(0x18, &outside.to_le_bytes());
            assert_eq!(place(), None);
        }
    }

    #[test]
    fn large_card_memory_goes_above_four_gigabytes() {
        const HIGH: u64 = 8 << 32;
        let ram = Arc::new(FakeRam::default());
        let mut config = PciConfig::new(0x1234, 0x5678, 0x03_8000);
        config.add_ram(4, ram.clone(), 512 << 20, HIGH..HIGH * 2);
        config.write(0x04, &0b10u16.to_le_bytes());
        let place = |config: &mut PciConfig, addr: u64| {
            config.write(0x20, &(addr as u32).to_le_bytes());
            config.write(0x24, &((addr >> 32) as u32).to_le_bytes());
            *ram.0.lock().unwrap()
        };
        assert_eq!(place(&mut config, u64::MAX), None);
        let mut mask = [0; 8];
        config.read(0x20, &mut mask);
        assert_eq!(u64::from_le_bytes(mask), !((512 << 20) - 1) | 0b1100);

        for (addr, expected) in [
            (HIGH, Some(HIGH)),
            (HIGH * 2 - (512 << 20), Some(HIGH * 2 - (512 << 20))),
            (HIGH * 2, None),
            (HIGH - (512 << 20), None),
            (0, None),
        ] {
            assert_eq!(place(&mut config, addr), expected);
        }
    }

    #[test]
    fn rom_is_sized_then_readable_once_enabled() {
        let mut config = PciConfig::new(0x1234, 0x5678, 0xFF_0000);
        config.set_rom((0..3000u32).map(|i| (i / 256) as u8).collect());
        let mut bus = PciBus::new();
        assert!(bus.add(Box::new(Probe(config)), 0));
        let bus = Arc::new(Mutex::new(bus));
        let mut window = PciWindow {
            bus: bus.clone(),
            base: WINDOW,
        };
        let mut ports = PciConfigPorts(bus);

        select(&mut ports, 1, 0x30);
        ports.write(4, &0xFFFF_FFFEu32.to_le_bytes());
        assert_eq!(read_u32(&mut ports, 4), 0xFFFF_F000);
        ports.write(4, &(WINDOW as u32 | 1).to_le_bytes());
        assert_eq!(
            read_u32(&mut window, 0x200),
            0xFFFF_FFFF,
            "mémoire inactive"
        );
        select(&mut ports, 1, 0x04);
        ports.write(4, &0b10u16.to_le_bytes());
        assert_eq!(read_u32(&mut window, 0x200), 0x0202_0202);
        assert_eq!(read_u32(&mut window, 0x1000), 0xFFFF_FFFF, "après la ROM");
    }
}
