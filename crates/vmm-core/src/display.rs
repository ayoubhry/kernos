//! Écran, clavier et pointeur d'une machine, vus de l'hôte.

use vm_memory::{Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap};
use vmm_devices::{Keyboard, Pointer};

use crate::machine::Error;
use crate::memory::{FRAMEBUFFER_START, PCI_WINDOW_END};

const PAGE: usize = 4096;
/// Place libre entre la fenêtre PCI et l'IOAPIC.
const MAX_LEN: usize = 64 << 20;
const _: () = assert!(FRAMEBUFFER_START >= PCI_WINDOW_END);

/// Image dessinée par l'invité : 4 octets par pixel (bleu, vert, rouge, ignoré).
#[derive(Clone)]
pub struct Framebuffer {
    pub(crate) memory: GuestMemoryMmap,
    pub width: u32,
    pub height: u32,
}

impl Framebuffer {
    pub(crate) fn new(width: u32, height: u32) -> Result<Self, Error> {
        // Des lignes de largeur multiple de 8 évitent les pilotes pointilleux.
        let valid = width >= 640 && height >= 480 && width.is_multiple_of(8);
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|&len| valid && len <= MAX_LEN)
            .ok_or(Error::InvalidResolution(width, height))?;
        let range = (GuestAddress(FRAMEBUFFER_START), len.next_multiple_of(PAGE));
        let memory =
            GuestMemoryMmap::from_ranges(&[range]).map_err(|e| Error::Allocation(e.to_string()))?;
        Ok(Self {
            memory,
            width,
            height,
        })
    }

    /// Adresse de l'image dans ce processus, valable tant que `self` existe.
    pub fn host_address(&self) -> usize {
        let start = GuestAddress(FRAMEBUFFER_START);
        let pointer = self.memory.get_host_address(start);
        pointer.expect("l'image a sa propre mémoire") as usize
    }

    /// Copie l'image courante dans `image`, redimensionnée au besoin. L'invité
    /// peut être en train de dessiner : une image peut être à moitié à jour.
    pub fn read(&self, image: &mut Vec<u8>) {
        image.resize(self.width as usize * self.height as usize * 4, 0);
        self.memory
            .read_slice(image, GuestAddress(FRAMEBUFFER_START))
            .expect("l'image tient dans sa propre mémoire");
    }
}

pub struct Display {
    pub framebuffer: Framebuffer,
    pub keyboard: Keyboard,
    pub pointer: Pointer,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_impossible_resolutions() {
        for (width, height) in [(0, 0), (1282, 800), (!7, u32::MAX), (8192, 4096)] {
            assert!(matches!(
                Framebuffer::new(width, height),
                Err(Error::InvalidResolution(..))
            ));
        }
        let mut image = Vec::new();
        Framebuffer::new(3840, 2160).unwrap().read(&mut image);
        assert_eq!(image.len(), 3840 * 2160 * 4);
    }
}
