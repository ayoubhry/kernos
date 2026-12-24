//! Carte graphique minimale : une image en RAM, à une adresse fixe.
//!
//! La carte PCI ne sert qu'à fournir au firmware le pilote UEFI de son option
//! ROM. L'invité dessine ensuite directement en mémoire, sans passer par ici ;
//! Linux le fait avec son pilote générique (`simpledrm` ou `efifb`).

use crate::pci::{PciConfig, PciDevice};

/// Pilote compilé par `build.rs`.
const DRIVER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/gop.efi"));

/// Fabricant non officiel, utilisé par les machines virtuelles.
const VENDOR: u16 = 0x1234;
const DEVICE: u16 = 0x5653;
/// Écran, mais pas compatible VGA.
const CLASS: u32 = 0x03_8000;

pub struct Display(PciConfig);

impl Display {
    /// `address` désigne l'image : lignes contiguës, 4 octets par pixel (bleu,
    /// vert, rouge, ignoré).
    pub fn new(address: u32, width: u32, height: u32) -> Self {
        const VENDOR_CAPABILITY: u8 = 0x09;
        let mut config = PciConfig::new(VENDOR, DEVICE, CLASS);
        let mut body = vec![16, 0];
        for value in [address, width, height] {
            body.extend(value.to_le_bytes());
        }
        // Le pilote lit ces valeurs à 0x44, juste après l'en-tête.
        let start = config.add_capability(VENDOR_CAPABILITY, &body);
        assert_eq!(start, 0x40);
        config.set_rom(option_rom(DRIVER));
        Self(config)
    }
}

impl PciDevice for Display {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.0
    }
}

/// Emballe un pilote UEFI au format « PCI expansion ROM ».
fn option_rom(driver: &[u8]) -> Vec<u8> {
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
    put(PCI_DATA + 0x04, &VENDOR.to_le_bytes());
    put(PCI_DATA + 0x06, &DEVICE.to_le_bytes());
    put(PCI_DATA + 0x0A, &0x18u16.to_le_bytes()); // taille de cette structure
    put(PCI_DATA + 0x0D, &CLASS.to_le_bytes()[..3]);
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
