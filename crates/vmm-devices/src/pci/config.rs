//! Espace de configuration d'un périphérique PCI (256 octets).

const LEN: usize = 256;
const COMMAND: usize = 0x04;
const STATUS: usize = 0x06;
const BAR0: usize = 0x10;
const ROM_BAR: usize = 0x30;
const CAPABILITIES: usize = 0x34;
const INTERRUPT_LINE: usize = 0x3C;
const FIRST_CAPABILITY: usize = 0x40;

const COMMAND_MEMORY: u16 = 1 << 1;
const COMMAND_BUS_MASTER: u16 = 1 << 2;
const COMMAND_INTX_DISABLE: u16 = 1 << 10;
const STATUS_CAPABILITIES: u8 = 1 << 4;

pub struct PciConfig {
    registers: [u8; LEN],
    /// Bits modifiables par l'invité.
    writable: [u8; LEN],
    /// Emplacement et taille du seul BAR.
    bar: usize,
    bar_size: u32,
    rom: Vec<u8>,
    /// Emplacement du pointeur vers la prochaine capacité.
    next_link: usize,
    next_capability: usize,
}

impl PciConfig {
    /// `class` regroupe classe, sous-classe et interface (0xCCSSII).
    pub fn new(vendor: u16, device: u16, class: u32) -> Self {
        let mut config = Self {
            registers: [0; LEN],
            writable: [0; LEN],
            bar: BAR0,
            bar_size: 0,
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
    }
}
