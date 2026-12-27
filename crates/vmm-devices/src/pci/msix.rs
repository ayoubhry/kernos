//! Interruptions MSI-X : le périphérique écrit directement à l'APIC local,
//! sans passer par l'IOAPIC.

use std::sync::{Arc, Mutex};

use vmm_hypervisor::{Interrupt, InterruptController};

use crate::state::{self, Archive, Stored, stored};

const ENTRY_LEN: usize = 16;
const ENTRY_MASKED: u32 = 1;

pub const CONTROL_ENABLE: u16 = 1 << 15;
pub const CONTROL_MASK_ALL: u16 = 1 << 14;

struct Entry {
    /// Adresse basse, adresse haute, données, contrôle.
    words: [u32; 4],
    pending: bool,
}

stored!(Entry { words, pending });

struct State {
    control: u16,
    entries: Vec<Entry>,
}

pub struct Msix {
    state: Mutex<State>,
    controller: Arc<dyn InterruptController>,
}

impl Msix {
    pub fn new(vector_count: u16, controller: Arc<dyn InterruptController>) -> Self {
        let entry = || Entry {
            words: [0, 0, 0, ENTRY_MASKED],
            pending: false,
        };
        Self {
            state: Mutex::new(State {
                control: 0,
                entries: (0..vector_count).map(|_| entry()).collect(),
            }),
            controller,
        }
    }

    /// Reprend le registre de contrôle écrit dans la configuration PCI.
    pub fn set_control(&self, control: u16) {
        self.update(|state| state.control = control);
    }

    /// Déclenche un vecteur, ou le retient s'il est masqué.
    pub fn trigger(&self, vector: u16) {
        self.update(|state| {
            if let Some(entry) = state.entries.get_mut(usize::from(vector)) {
                entry.pending = true;
            }
        });
    }

    pub fn read_table(&self, offset: usize, data: &mut [u8]) {
        let state = self.state.lock().unwrap();
        data.fill(0);
        let word = state
            .entries
            .get(offset / ENTRY_LEN)
            .map(|entry| entry.words[offset % ENTRY_LEN / 4]);
        if let (Some(word), 0) = (word, offset % 4) {
            for (byte, value) in data.iter_mut().zip(word.to_le_bytes()) {
                *byte = value;
            }
        }
    }

    /// La norme n'autorise que les accès alignés de 4 ou 8 octets.
    pub fn write_table(&self, offset: usize, data: &[u8]) {
        if !offset.is_multiple_of(4) {
            return;
        }
        self.update(|state| {
            for (i, word) in data.as_chunks::<4>().0.iter().enumerate() {
                let offset = offset + i * 4;
                if let Some(entry) = state.entries.get_mut(offset / ENTRY_LEN) {
                    let value = u32::from_le_bytes(*word);
                    entry.words[offset % ENTRY_LEN / 4] = value;
                }
            }
        });
    }

    /// Bits des vecteurs en attente, pour les 64 premiers vecteurs.
    pub fn pending_bits(&self) -> u64 {
        let state = self.state.lock().unwrap();
        let entries = state.entries.iter().take(64).enumerate();
        entries.fold(0, |bits, (i, entry)| bits | u64::from(entry.pending) << i)
    }

    pub fn store(&self, state: &mut Archive) -> state::Result {
        let mut this = self.state.lock().unwrap();
        this.control.store(state)?;
        this.entries.as_mut_slice().store(state)
    }

    /// Modifie l'état, puis livre ce qui n'est plus masqué.
    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock().unwrap();
        change(&mut state);
        if state.control & (CONTROL_ENABLE | CONTROL_MASK_ALL) != CONTROL_ENABLE {
            return;
        }
        for entry in &mut state.entries {
            let [address, _, data, control] = entry.words;
            if entry.pending && control & ENTRY_MASKED == 0 {
                entry.pending = false;
                // Une adresse ou un vecteur invalide est ignoré, comme sur le
                // matériel.
                let _ = self.controller.request(Interrupt {
                    vector: data as u8,
                    destination: (address >> 12) as u8,
                    logical: address & (1 << 2) != 0,
                    lowest_priority: data >> 8 & 0b111 == 1,
                    level: false,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<u8>>);

    impl InterruptController for Recorder {
        fn request(&self, interrupt: Interrupt) -> vmm_hypervisor::Result<()> {
            self.0.lock().unwrap().push(interrupt.vector);
            Ok(())
        }
    }

    #[test]
    fn masked_vectors_wait_for_unmasking() {
        let recorder = Arc::new(Recorder::default());
        let msix = Msix::new(2, recorder.clone());
        let vectors = || std::mem::take(&mut *recorder.0.lock().unwrap());
        // Vecteur 1 : adresse, données 0x55, masqué.
        msix.write_table(16, &0xFEE0_0000u64.to_le_bytes());
        msix.write_table(24, &0x55u32.to_le_bytes());

        msix.set_control(CONTROL_ENABLE);
        msix.trigger(1);
        assert_eq!(msix.pending_bits(), 0b10);
        assert!(vectors().is_empty());
        msix.write_table(28, &0u32.to_le_bytes());
        assert_eq!(vectors(), [0x55]);
        assert_eq!(msix.pending_bits(), 0);

        msix.set_control(CONTROL_ENABLE | CONTROL_MASK_ALL);
        msix.trigger(1);
        assert!(vectors().is_empty());
        msix.set_control(CONTROL_ENABLE);
        assert_eq!(vectors(), [0x55]);

        msix.trigger(9); // vecteur inexistant
        assert!(vectors().is_empty());
    }
}
