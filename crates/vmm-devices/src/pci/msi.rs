//! Interruptions MSI, à un seul vecteur : plus simples que MSI-X, et connues de
//! tous les pilotes fournis avec Windows.

use std::sync::{Arc, Mutex};

use vmm_hypervisor::{Interrupt, InterruptController};

use super::PciConfig;

const CAPABILITY: u8 = 0x05;
const CONTROL_ENABLE: u16 = 1;
const CONTROL_64_BITS: u16 = 1 << 7;

#[derive(Default)]
struct State {
    enabled: bool,
    address: u32,
    data: u16,
}

pub struct Msi {
    /// Emplacement de la capacité dans la configuration PCI.
    offset: usize,
    state: Mutex<State>,
    controller: Arc<dyn InterruptController>,
}

impl Msi {
    /// Déclare la capacité dans la configuration du périphérique.
    pub fn new(config: &mut PciConfig, controller: Arc<dyn InterruptController>) -> Self {
        let mut body = CONTROL_64_BITS.to_le_bytes().to_vec();
        body.extend([0; 10]); // adresse sur 64 bits, puis données
        let offset = config.add_capability(CAPABILITY, &body);
        config.allow_writes(offset + 2, &CONTROL_ENABLE.to_le_bytes());
        config.allow_writes(offset + 4, &0xFFFF_FFFCu32.to_le_bytes());
        config.allow_writes(offset + 8, &[0xFF; 6]);
        Self {
            offset,
            state: Mutex::default(),
            controller,
        }
    }

    /// À appeler après chaque écriture de l'invité dans la configuration.
    pub fn update(&self, config: &PciConfig) {
        let mut bytes = [0; 14];
        config.read(self.offset, &mut bytes);
        let [_, _, control, _, a, b, c, d, _, _, _, _, low, high] = bytes;
        *self.state.lock().unwrap() = State {
            enabled: u16::from(control) & CONTROL_ENABLE != 0,
            address: u32::from_le_bytes([a, b, c, d]),
            data: u16::from_le_bytes([low, high]),
        };
    }

    pub fn is_enabled(&self) -> bool {
        self.state.lock().unwrap().enabled
    }

    /// Sans effet tant que le pilote n'a pas activé les interruptions.
    pub fn trigger(&self) {
        let state = self.state.lock().unwrap();
        if state.enabled {
            // Une adresse ou un vecteur invalide est ignoré, comme sur le matériel.
            let _ = self.controller.request(Interrupt {
                vector: state.data as u8,
                destination: (state.address >> 12) as u8,
                logical: state.address & (1 << 2) != 0,
                lowest_priority: state.data >> 8 & 0b111 == 1,
                level: false,
            });
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Retient les vecteurs demandés.
    #[derive(Default)]
    pub struct Recorder(pub Mutex<Vec<u8>>);

    impl InterruptController for Recorder {
        fn request(&self, interrupt: Interrupt) -> vmm_hypervisor::Result<()> {
            self.0.lock().unwrap().push(interrupt.vector);
            Ok(())
        }
    }

    #[test]
    fn triggers_once_enabled() {
        let recorder = Arc::new(Recorder::default());
        let mut config = PciConfig::new(1, 2, 3);
        let msi = Msi::new(&mut config, recorder.clone());
        config.write(msi.offset + 4, &0xFEE0_0000u32.to_le_bytes());
        config.write(msi.offset + 12, &0x0061u16.to_le_bytes());
        msi.update(&config);
        msi.trigger();
        assert!(recorder.0.lock().unwrap().is_empty());

        config.write(msi.offset + 2, &0xFFFFu16.to_le_bytes());
        msi.update(&config);
        msi.trigger();
        assert_eq!(*recorder.0.lock().unwrap(), [0x61]);
        let mut control = [0; 2];
        config.read(msi.offset + 2, &mut control);
        assert_eq!(u16::from_le_bytes(control), 0x0081);
    }
}
