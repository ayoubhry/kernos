//! Carte graphique minimale : une image dans la RAM de la carte. Un système qui
//! a le pilote a mieux une fois démarré, voir `virtio::Gpu`.
//!
//! Le firmware trouve son pilote UEFI dans l'option ROM de la carte. L'invité dessine
//! ensuite directement en mémoire, sans passer par ici ; Linux le fait avec son
//! pilote générique (`simpledrm` ou `efifb`).
//!
//! L'image doit appartenir à la carte : ailleurs, Windows 11 y verrait un second
//! écran, et y laisserait le bureau une fois la carte pilotée.

use std::ops::Range;
use std::sync::Arc;

use vmm_hypervisor::MovableRam;

use crate::pci::{PciConfig, PciDevice};

/// Pilote compilé par `build.rs`.
const DRIVER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/gop.efi"));

/// Fabricant non officiel, utilisé par les machines virtuelles.
const VENDOR: u16 = 0x1234;
const DEVICE: u16 = 0x5653;
/// Écran, mais pas compatible VGA.
const CLASS: u32 = 0x03_8000;

/// Image dessinée par le firmware, puis par un système qui n'a pas de pilote.
#[derive(Clone)]
pub struct BootScreen {
    /// Lignes contiguës, 4 octets par pixel (bleu, vert, rouge, ignoré).
    pub image: Arc<dyn MovableRam>,
    /// Où l'invité peut la placer.
    pub window: Range<u64>,
    pub width: u32,
    pub height: u32,
}

impl BootScreen {
    /// Fournit le pilote UEFI de cette image par la carte `config`, qui ne doit
    /// pas encore avoir de capacité.
    pub(crate) fn describe(&self, config: &mut PciConfig) {
        const VENDOR_CAPABILITY: u8 = 0x09;
        let mut body = vec![12, 0];
        for value in [self.width, self.height] {
            body.extend(value.to_le_bytes());
        }
        // Le pilote lit ces valeurs à 0x44, juste après l'en-tête.
        let start = config.add_capability(VENDOR_CAPABILITY, &body);
        assert_eq!(start, 0x40);
        let len = self.width * self.height * 4;
        config.set_ram(self.image.clone(), len, self.window.clone());
        let (mut id, mut class) = ([0; 4], [0; 3]);
        config.read(0x00, &mut id);
        config.read(0x09, &mut class);
        config.set_rom(option_rom(DRIVER, id, class));
    }
}

pub struct Display(PciConfig);

impl Display {
    pub fn new(boot: &BootScreen) -> Self {
        let mut config = PciConfig::new(VENDOR, DEVICE, CLASS);
        boot.describe(&mut config);
        Self(config)
    }
}

impl PciDevice for Display {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.0
    }
}

/// Emballe un pilote UEFI au format « PCI expansion ROM », pour la carte de ce
/// fabricant, de ce modèle et de ce genre.
fn option_rom(driver: &[u8], id: [u8; 4], class: [u8; 3]) -> Vec<u8> {
    const UNIT: usize = 512;
    const PCI_DATA: usize = 0x1C;
    const IMAGE: usize = 0x40;
    const BOOT_SERVICE_DRIVER: u16 = 11;
    const X86_64: u16 = 0x8664;
    const EFI_CODE: u8 = 3;
    const LAST_IMAGE: u8 = 0x80;

    let len = (IMAGE + driver.len()).next_multiple_of(UNIT);
    let units = u16::try_from(len / UNIT).expect("pilote de moins de 32 Mio");
    let mut rom = vec![0; len];
    let mut put = |offset: usize, bytes: &[u8]| {
        rom[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(0x00, &[0x55, 0xAA]);
    put(0x02, &units.to_le_bytes());
    put(0x04, &0x0EF1u32.to_le_bytes());
    put(0x08, &BOOT_SERVICE_DRIVER.to_le_bytes());
    put(0x0A, &X86_64.to_le_bytes());
    put(0x16, &(IMAGE as u16).to_le_bytes());
    put(0x18, &(PCI_DATA as u16).to_le_bytes());

    put(PCI_DATA, b"PCIR");
    put(PCI_DATA + 0x04, &id);
    put(PCI_DATA + 0x0A, &0x18u16.to_le_bytes()); // taille de cette structure
    put(PCI_DATA + 0x0D, &class);
    put(PCI_DATA + 0x10, &units.to_le_bytes());
    put(PCI_DATA + 0x14, &[EFI_CODE, LAST_IMAGE]);
    put(IMAGE, driver);
    rom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_is_a_relocatable_uefi_image() {
        let u32_at = |at: usize| u32::from_le_bytes(DRIVER[at..at + 4].try_into().unwrap());
        let pe = u32_at(0x3C) as usize;
        assert_eq!(&DRIVER[pe..pe + 4], b"PE\0\0");
        assert_eq!(DRIVER[pe + 0x5C], 11, "sous-système");
        // Sans table de relocation, le firmware ne pourrait pas le déplacer.
        assert_ne!(u32_at(pe + 0xB4), 0);
        // Rien ne fournirait une fonction importée.
        assert_eq!(u32_at(pe + 0x94), 0);
    }
}
