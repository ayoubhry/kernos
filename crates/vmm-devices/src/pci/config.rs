//! Espace de configuration d'un périphérique PCI (256 octets).

use std::ops::Range;
use std::sync::Arc;

use vmm_hypervisor::MovableRam;

use crate::state::{self, Archive, Stored};

const LEN: usize = 256;
const COMMAND: usize = 0x04;
const STATUS: usize = 0x06;
const BAR0: usize = 0x10;
/// BAR de la RAM, distinct de celui des registres. `rom/gop.rs` le lit aussi.
const RAM_BAR: usize = 2;
const ROM_BAR: usize = 0x30;
/// Bits bas d'un BAR de 64 bits, « prefetchable » : le firmware le place alors
/// au-dessus de 4 Gio, où les processeurs de l'invité ont le droit de le garder en cache.
const BAR_64: u32 = 0b1100;
const CAPABILITIES: usize = 0x34;
const INTERRUPT_LINE: usize = 0x3C;
const INTERRUPT_PIN: usize = 0x3D;
const FIRST_CAPABILITY: usize = 0x40;

const COMMAND_MEMORY: u16 = 1 << 1;
const COMMAND_BUS_MASTER: u16 = 1 << 2;
const COMMAND_INTX_DISABLE: u16 = 1 << 10;
const STATUS_CAPABILITIES: u8 = 1 << 4;

pub struct PciConfig {
    registers: [u8; LEN],
    /// Bits modifiables par l'invité.
    writable: [u8; LEN],
    /// Emplacement et taille du BAR des registres.
    bar: usize,
    bar_size: u32,
    rams: Vec<CardRam>,
    rom: Vec<u8>,
    /// Emplacement du pointeur vers la prochaine capacité.
    next_link: usize,
    next_capability: usize,
}

/// RAM de la carte, que l'invité lit et écrit sans passer par nous.
struct CardRam {
    /// Emplacement de son BAR.
    bar: usize,
    ram: Arc<dyn MovableRam>,
    len: u32,
    /// Où l'invité a le droit de la placer.
    window: Range<u64>,
}

impl Stored for PciConfig {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        // Fabricant et modèle : ce doit être la même carte.
        state.same(&self.register(0))?;
        self.registers.store(state)?;
        self.place_ram();
        Ok(())
    }
}

impl PciConfig {
    /// `class` regroupe classe, sous-classe et interface (0xCCSSII).
    pub fn new(vendor: u16, device: u16, class: u32) -> Self {
        let mut config = Self {
            registers: [0; LEN],
            writable: [0; LEN],
            bar: BAR0,
            bar_size: 0,
            rams: Vec::new(),
            rom: Vec::new(),
            next_link: CAPABILITIES,
            next_capability: FIRST_CAPABILITY,
        };
        config.set(0x00, &vendor.to_le_bytes());
        config.set(0x02, &device.to_le_bytes());
        config.set(0x09, &class.to_le_bytes()[..3]);
        config.set(0x2C, &vendor.to_le_bytes());
        config.set(0x2E, &device.to_le_bytes());
        let command = COMMAND_MEMORY | COMMAND_BUS_MASTER | COMMAND_INTX_DISABLE;
        config.allow_writes(COMMAND, &command.to_le_bytes());
        config.allow_writes(INTERRUPT_LINE, &[0xFF]);
        config
    }

    /// Octet en lecture seule propre au genre de périphérique.
    pub fn set_byte(&mut self, offset: usize, value: u8) {
        self.set(offset, &[value]);
    }

    pub fn set_revision(&mut self, revision: u8) {
        self.registers[0x08] = revision;
    }

    /// Relie le périphérique à la ligne d'interruption INTA.
    pub fn set_interrupt_pin(&mut self) {
        self.registers[INTERRUPT_PIN] = 1;
    }

    pub fn set_bar_size(&mut self, size: u32) {
        self.set_bar(0, size);
    }

    /// Déclare un BAR mémoire de 32 bits ; `size` est une puissance de deux.
    pub fn set_bar(&mut self, index: usize, size: u32) {
        assert!(size.is_power_of_two() && size >= 16 && index < 6);
        self.bar = BAR0 + index * 4;
        self.bar_size = size;
        // Les bits bas figés à zéro indiquent la taille à l'invité.
        self.allow_writes(self.bar, &(!(size - 1)).to_le_bytes());
    }

    /// Donne à la carte de la RAM, que l'invité place dans `window`. `len` est arrondi à
    /// une puissance de deux pour lui, mais pas dans `ram`.
    pub fn set_ram(&mut self, ram: Arc<dyn MovableRam>, len: u32, window: Range<u64>) {
        self.add_ram(RAM_BAR, ram, len, window);
    }

    /// Comme [`Self::set_ram`], au BAR de ce numéro. Il prend aussi le suivant si
    /// `window` est au-dessus de 4 Gio.
    pub fn add_ram(
        &mut self,
        index: usize,
        ram: Arc<dyn MovableRam>,
        len: u32,
        window: Range<u64>,
    ) {
        let (bar, len) = (BAR0 + index * 4, len.next_power_of_two());
        self.allow_writes(bar, &(!(len - 1)).to_le_bytes());
        if window.start > u32::MAX.into() {
            self.set(bar, &BAR_64.to_le_bytes());
            self.allow_writes(bar + 4, &u32::MAX.to_le_bytes());
        }
        self.rams.push(CardRam {
            bar,
            ram,
            len,
            window,
        });
    }

    /// Met la RAM là où l'invité l'a demandée.
    fn place_ram(&self) {
        for CardRam {
            bar,
            ram,
            len,
            window,
        } in &self.rams
        {
            let low = self.register(*bar);
            let mut start = u64::from(low & !0xF);
            if low & BAR_64 == BAR_64 {
                start |= u64::from(self.register(bar + 4)) << 32;
            }
            let fits = window.start <= start && start <= window.end - u64::from(*len);
            // En cas d'échec, l'invité ne trouve rien à cette adresse.
            let _ = ram.place((fits && self.memory_enabled()).then_some(start));
        }
    }

    /// Ajoute une option ROM, que le firmware lit pour y trouver un pilote.
    pub fn set_rom(&mut self, mut rom: Vec<u8>) {
        const ENABLE: u32 = 1;
        // En dessous de 2 Kio, la taille empiéterait sur les bits réservés.
        rom.resize(rom.len().next_power_of_two().max(2048), 0xFF);
        let mask = !(rom.len() as u32 - 1) | ENABLE;
        self.allow_writes(ROM_BAR, &mask.to_le_bytes());
        self.rom = rom;
    }

    /// Lit l'option ROM à une adresse physique ; faux si elle n'y est pas.
    pub(super) fn read_rom(&self, addr: u64, data: &mut [u8]) -> bool {
        let base = self.register(ROM_BAR);
        if base & 1 == 0 || !self.memory_enabled() {
            return false;
        }
        let Some(offset) = addr.checked_sub(u64::from(base & !1)) else {
            return false;
        };
        let bytes = self.rom.get(offset as usize..).unwrap_or_default();
        for (byte, value) in data.iter_mut().zip(bytes) {
            *byte = *value;
        }
        !bytes.is_empty()
    }

    fn register(&self, offset: usize) -> u32 {
        let mut value = [0; 4];
        self.read(offset, &mut value);
        u32::from_le_bytes(value)
    }

    fn memory_enabled(&self) -> bool {
        self.register(COMMAND) & u32::from(COMMAND_MEMORY) != 0
    }

    pub(super) fn set_bar_address(&mut self, address: u32) {
        self.write(self.bar, &address.to_le_bytes());
    }

    /// Plage du BAR (adresse, taille), si l'invité a activé la mémoire.
    pub(super) fn bar_range(&self) -> Option<(u64, u64)> {
        if self.bar_size == 0 || !self.memory_enabled() {
            return None;
        }
        Some((self.register(self.bar).into(), self.bar_size.into()))
    }

    /// Ajoute une capacité et renvoie son décalage. `body` suit les deux octets
    /// d'en-tête (identifiant et pointeur).
    pub fn add_capability(&mut self, id: u8, body: &[u8]) -> usize {
        let start = self.next_capability;
        self.registers[STATUS] |= STATUS_CAPABILITIES;
        self.registers[self.next_link] = start as u8;
        self.registers[start] = id;
        self.set(start + 2, body);
        self.next_link = start + 1;
        self.next_capability = (start + 2 + body.len()).next_multiple_of(4);
        start
    }

    pub fn allow_writes(&mut self, offset: usize, mask: &[u8]) {
        self.writable[offset..offset + mask.len()].copy_from_slice(mask);
    }

    fn set(&mut self, offset: usize, bytes: &[u8]) {
        self.registers[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    pub fn read(&self, offset: usize, data: &mut [u8]) {
        for (byte, register) in data.iter_mut().zip(self.registers.iter().skip(offset)) {
            *byte = *register;
        }
    }

    pub fn write(&mut self, offset: usize, data: &[u8]) {
        let registers = self.registers.iter_mut().zip(self.writable);
        for ((register, mask), value) in registers.skip(offset).zip(data) {
            *register = *register & !mask | value & mask;
        }
        self.place_ram();
    }
}
