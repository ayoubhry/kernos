//! Écran, clavier et pointeur d'une machine, vus de l'hôte.

use vm_memory::{Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap};
use vmm_devices::screen::{self, Area, Image, LiveScreen, MAX_IMAGE_LEN};
use vmm_devices::{Acceleration, Keyboard, Pointer, ScreenSize};

use crate::machine::Error;

const PAGE: usize = 4096;
/// Début de l'image dans sa propre mémoire ; l'invité la place ailleurs.
const START: GuestAddress = GuestAddress(0);

/// Carte graphique à brancher.
#[derive(Debug, Clone)]
pub enum Graphics {
    /// Garde la taille du démarrage.
    Fixed,
    /// L'invité change ensuite la taille de l'écran, s'il en a le pilote.
    Resizable,
    /// De plus, dessine en 3D avec la carte de l'hôte.
    Accelerated(Acceleration),
}

/// Image dessinée par l'invité.
#[derive(Clone)]
pub struct Framebuffer {
    /// Image du démarrage, dont la taille suit.
    pub(crate) memory: GuestMemoryMmap,
    pub width: u32,
    pub height: u32,
    /// Ce que montre la carte une fois pilotée par l'invité.
    pub(crate) live: LiveScreen,
}

impl Framebuffer {
    pub(crate) fn new(width: u32, height: u32, resizable: bool) -> Result<Self, Error> {
        // Des lignes de largeur multiple de 8 évitent les pilotes pointilleux.
        let valid = width >= 640 && height >= 480 && width.is_multiple_of(8);
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|&len| valid && len <= MAX_IMAGE_LEN)
            .ok_or(Error::InvalidResolution(width, height))?;
        let range = (START, len.next_multiple_of(PAGE));
        let memory =
            GuestMemoryMmap::from_ranges(&[range]).map_err(|e| Error::Allocation(e.to_string()))?;
        Ok(Self {
            memory,
            width,
            height,
            live: LiveScreen::new(resizable)?,
        })
    }

    /// Adresse de l'image du démarrage dans ce processus, valable tant que `self` existe.
    pub fn host_address(&self) -> usize {
        let pointer = self.memory.get_host_address(START);
        pointer.expect("l'image a sa propre mémoire") as usize
    }

    /// Adresse du [`LiveScreen`] dans ce processus, valable tant que `self` existe.
    pub fn live_address(&self) -> usize {
        self.live.host_address()
    }

    /// Copie l'image courante dans `image`, redimensionnée au besoin. L'invité
    /// peut être en train de dessiner : une image peut être à moitié à jour.
    pub fn read(&self, image: &mut Image) {
        let done = screen::read(
            (self.width, self.height),
            image,
            |area, offset, target| match area {
                Area::Live => self.live.fetch(offset, target),
                Area::Boot => {
                    let at = GuestAddress(START.0 + offset as u64);
                    self.memory.read_slice(target, at).is_ok()
                }
            },
        );
        assert!(done, "l'image tient dans sa propre mémoire");
    }
}

pub struct Display {
    pub framebuffer: Framebuffer,
    pub keyboard: Keyboard,
    pub pointer: Pointer,
    /// Le pointeur est un écran tactile : l'invité ne dessine pas de curseur.
    pub touch: bool,
    /// Présent si l'invité peut changer la taille de l'écran.
    pub size: Option<ScreenSize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_impossible_resolutions() {
        for (width, height) in [(0, 0), (1282, 800), (!7, u32::MAX), (8192, 4096)] {
            assert!(matches!(
                Framebuffer::new(width, height, false),
                Err(Error::InvalidResolution(..))
            ));
        }
        let mut image = Image::default();
        let framebuffer = Framebuffer::new(3840, 2160, false).unwrap();
        framebuffer.read(&mut image);
        assert_eq!((image.width, image.height), (3840, 2160));
        assert_eq!(image.pixels.len(), 3840 * 2160 * 4);
    }
}
