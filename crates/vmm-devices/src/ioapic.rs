//! IOAPIC : convertit les lignes d'IRQ en interruptions pour l'APIC local.
//!
//! Toutes les lignes sont traitées sur front, ce qui suffit au port série ;
//! les IRQ PCI sur niveau demanderont le suivi des fins d'interruption.

use std::sync::{Arc, Mutex};

use vmm_hypervisor::{Interrupt, InterruptController};

use crate::BusDevice;

const PIN_COUNT: usize = 24;

const SELECT_OFFSET: u64 = 0x00;
const WINDOW_OFFSET: u64 = 0x10;

const REG_ID: u8 = 0x00;
const REG_VERSION: u8 = 0x01;
const REG_REDIRECTION: u8 = 0x10;
/// Version 0x11, avec l'indice de la dernière entrée dans les bits 16-23.
const VERSION: u32 = 0x11 | ((PIN_COUNT as u32 - 1) << 16);

const ENTRY_MASKED: u64 = 1 << 16;
const ENTRY_LOGICAL: u64 = 1 << 11;
/// État de livraison et Remote IRR, en lecture seule pour l'invité.
const ENTRY_READ_ONLY: u64 = 1 << 12 | 1 << 14;

struct Registers {
    select: u8,
    id: u32,
    entries: [u64; PIN_COUNT],
}

pub struct IoApic {
    registers: Mutex<Registers>,
    controller: Arc<dyn InterruptController>,
}

impl IoApic {
    pub const BASE: u32 = 0xFEC0_0000;
    pub const LEN: u64 = 0x1000;

    pub fn new(controller: Arc<dyn InterruptController>) -> Self {
        Self {
            registers: Mutex::new(Registers {
                select: 0,
                id: 0,
                entries: [ENTRY_MASKED; PIN_COUNT],
            }),
            controller,
        }
    }

    /// Signale un front montant sur la ligne `pin`.
    pub fn pulse(&self, pin: usize) {
        let entry = self.registers.lock().unwrap().entries[pin];
        if entry & ENTRY_MASKED != 0 {
            return;
        }
        let delivery_mode = (entry >> 8) & 0b111;
        // Un vecteur invalide programmé par l'invité est ignoré, comme le fait
        // le matériel.
        let _ = self.controller.request(Interrupt {
            vector: entry as u8,
            destination: (entry >> 56) as u8,
            logical: entry & ENTRY_LOGICAL != 0,
            lowest_priority: delivery_mode == 1,
        });
    }
}

impl Registers {
    /// Entrée visée par le registre sélectionné, et décalage de sa moitié.
    fn selected_entry(&mut self) -> Option<(&mut u64, u32)> {
        let index = self.select.checked_sub(REG_REDIRECTION)?;
        let entry = self.entries.get_mut(usize::from(index / 2))?;
        Some((entry, u32::from(index % 2) * 32))
    }

    fn read(&mut self) -> u32 {
        match self.select {
            REG_ID => self.id,
            REG_VERSION => VERSION,
            _ => self
                .selected_entry()
                .map_or(0, |(entry, shift)| (*entry >> shift) as u32),
        }
    }

    fn write(&mut self, value: u32) {
        if self.select == REG_ID {
            self.id = value & 0x0F00_0000;
        } else if let Some((entry, shift)) = self.selected_entry() {
            let kept = *entry & !(0xFFFF_FFFF << shift);
            *entry = kept | (u64::from(value) << shift) & !ENTRY_READ_ONLY;
        }
    }
}

impl BusDevice for Arc<IoApic> {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let mut registers = self.registers.lock().unwrap();
        let value = match offset {
            SELECT_OFFSET => registers.select.into(),
            WINDOW_OFFSET => registers.read(),
            _ => 0,
        };
        data.fill(0);
        for (byte, value) in data.iter_mut().zip(value.to_le_bytes()) {
            *byte = value;
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut registers = self.registers.lock().unwrap();
        match (offset, data) {
            (SELECT_OFFSET, [select, ..]) => registers.select = *select,
            // La fenêtre ne s'écrit que par mots de 32 bits.
            (WINDOW_OFFSET, &[a, b, c, d]) => registers.write(u32::from_le_bytes([a, b, c, d])),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<Interrupt>>);

    impl InterruptController for Recorder {
        fn request(&self, interrupt: Interrupt) -> vmm_hypervisor::Result<()> {
            self.0.lock().unwrap().push(interrupt);
            Ok(())
        }
    }

    fn write(ioapic: &mut Arc<IoApic>, register: u8, value: u32) {
        ioapic.write(SELECT_OFFSET, &u32::from(register).to_le_bytes());
        ioapic.write(WINDOW_OFFSET, &value.to_le_bytes());
    }

    fn read(ioapic: &mut Arc<IoApic>, register: u8) -> u32 {
        ioapic.write(SELECT_OFFSET, &u32::from(register).to_le_bytes());
        let mut data = [0; 4];
        ioapic.read(WINDOW_OFFSET, &mut data);
        u32::from_le_bytes(data)
    }

    #[test]
    fn delivers_only_unmasked_lines() {
        let recorder = Arc::new(Recorder::default());
        let mut ioapic = Arc::new(IoApic::new(recorder.clone()));

        ioapic.pulse(4);
        assert!(recorder.0.lock().unwrap().is_empty());

        // Ligne 4 : vecteur 0x31, destination logique 2, priorité minimale.
        write(&mut ioapic, 0x19, 0x0200_0000);
        write(&mut ioapic, 0x18, 0x0000_0931);
        ioapic.pulse(4);
        assert_eq!(
            *recorder.0.lock().unwrap(),
            [Interrupt {
                vector: 0x31,
                destination: 2,
                logical: true,
                lowest_priority: true,
            }]
        );
    }

    #[test]
    fn registers_read_back() {
        let mut ioapic = Arc::new(IoApic::new(Arc::new(Recorder::default())));
        assert_eq!(read(&mut ioapic, REG_VERSION), 0x0017_0011);
        assert_eq!(read(&mut ioapic, 0x10), 0x0001_0000);
        write(&mut ioapic, 0x3F, 0x0500_0000);
        assert_eq!(read(&mut ioapic, 0x3F), 0x0500_0000);
        // Au-delà de la dernière ligne, rien n'existe.
        write(&mut ioapic, 0x40, 0xFFFF_FFFF);
        assert_eq!(read(&mut ioapic, 0x40), 0);
        // Les bits d'état ne s'écrivent pas.
        write(&mut ioapic, 0x10, 0xFFFF_FFFF);
        assert_eq!(read(&mut ioapic, 0x10), 0xFFFF_AFFF);
    }
}
