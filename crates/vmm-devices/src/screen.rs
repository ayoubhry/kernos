//! Image d'un écran dont l'invité change la taille.
//!
//! Elle vit dans la mémoire de l'hôte. Un autre programme peut l'y lire : tout ce
//! qu'il faut savoir, taille et curseur compris, est rangé avec les pixels.

use std::io;
use std::sync::atomic::{Ordering, fence};
use std::thread;
use std::time::Duration;

use vm_memory::{Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap, VolatileSlice};

/// Taille maximale d'une image, soit 16 millions de pixels.
pub const MAX_IMAGE_LEN: usize = 64 << 20;
/// Côté du curseur, en pixels.
pub const CURSOR_SIZE: usize = 64;
const PIXEL: usize = 4;
const CURSOR_LEN: usize = CURSOR_SIZE * CURSOR_SIZE * PIXEL;

// Des nombres de 32 bits, puis le curseur, puis l'image.
const HEADER_LEN: usize = 28;
const CHANGES: usize = 0;
const SIZE: usize = 4;
const CURSOR: usize = 12;
const DRAWINGS: usize = 24;
const CURSOR_PIXELS: usize = 0x1000;
const PIXELS: usize = CURSOR_PIXELS + CURSOR_LEN;

/// Image complète : 4 octets par pixel (bleu, vert, rouge, ignoré).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Image {
    fn resize(&mut self, (width, height): (u32, u32)) {
        (self.width, self.height) = (width, height);
        let len = width as usize * height as usize * PIXEL;
        self.pixels.resize(len, 0);
    }

    /// Pose le curseur, dont la couleur est déjà multipliée par l'opacité.
    fn draw_cursor(&mut self, (left, top): (i32, i32), cursor: &[u8]) {
        let width = self.width as usize;
        for (i, source) in cursor.as_chunks::<PIXEL>().0.iter().enumerate() {
            let x = i64::from(left) + (i % CURSOR_SIZE) as i64;
            let y = i64::from(top) + (i / CURSOR_SIZE) as i64;
            if !(0..i64::from(self.width)).contains(&x) || !(0..i64::from(self.height)).contains(&y)
            {
                continue;
            }
            let at = (y as usize * width + x as usize) * PIXEL;
            let behind = 255 - u32::from(source[3]);
            for (target, &color) in self.pixels[at..at + 3].iter_mut().zip(source) {
                let mixed = u32::from(color) + u32::from(*target) * behind / 255;
                *target = mixed.min(255) as u8;
            }
        }
    }
}

/// Où lire, pour [`read`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// L'image du démarrage, de taille fixe.
    Boot,
    /// Un [`LiveScreen`].
    Live,
}

/// Change chaque fois que la carte modifie le [`LiveScreen`] : tant qu'elle reste la
/// même, relire l'image ne sert à rien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revision {
    /// L'invité dessine directement dans l'image du démarrage, sans prévenir.
    Unknown,
    Live {
        changes: u32,
        drawings: u32,
    },
}

/// À demander avant [`read`] : un dessin fait entre les deux sera alors relu. `None`
/// si `fetch` échoue.
pub fn revision(mut fetch: impl FnMut(Area, usize, &mut [u8]) -> bool) -> Option<Revision> {
    let mut header = [0; HEADER_LEN];
    if !fetch(Area::Live, 0, &mut header) {
        return None;
    }
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    Some(match word(SIZE) {
        0 => Revision::Unknown,
        _ => Revision::Live {
            changes: word(CHANGES),
            drawings: word(DRAWINGS),
        },
    })
}

/// Lit l'image affichée : celle du démarrage, de taille `boot`, tant que l'invité
/// n'a pas pris l'écran en main. `fetch` lit à un décalage de l'une des deux
/// zones ; `read` échoue avec elle.
pub fn read(
    boot: (u32, u32),
    image: &mut Image,
    mut fetch: impl FnMut(Area, usize, &mut [u8]) -> bool,
) -> bool {
    // Un changement de taille en cours ne dure que quelques millisecondes.
    const ATTEMPTS: u32 = 10;
    for _ in 0..ATTEMPTS {
        let mut header = [0; HEADER_LEN];
        if !fetch(Area::Live, 0, &mut header) {
            return false;
        }
        let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
        let changes = word(CHANGES);
        let (width, height) = (word(SIZE), word(SIZE + 4));
        if width == 0 {
            image.resize(boot);
            return fetch(Area::Boot, 0, &mut image.pixels);
        }
        if changes.is_multiple_of(2) && width as usize * height as usize * PIXEL <= MAX_IMAGE_LEN {
            image.resize((width, height));
            let mut after = [0; 4];
            if !fetch(Area::Live, PIXELS, &mut image.pixels)
                || !fetch(Area::Live, CHANGES, &mut after)
            {
                return false;
            }
            if u32::from_le_bytes(after) == changes {
                if word(CURSOR + 8) != 0 {
                    let mut cursor = vec![0; CURSOR_LEN];
                    if !fetch(Area::Live, CURSOR_PIXELS, &mut cursor) {
                        return false;
                    }
                    let position = (word(CURSOR) as i32, word(CURSOR + 4) as i32);
                    image.draw_cursor(position, &cursor);
                }
                return true;
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    true
}

/// Écran que la carte graphique remplit et que l'hôte affiche.
#[derive(Clone)]
pub struct LiveScreen(GuestMemoryMmap);

impl LiveScreen {
    /// Sans `resizable`, l'écran reste vide : seul celui du démarrage servira.
    pub fn new(resizable: bool) -> io::Result<Self> {
        // Windows n'attribue la mémoire qu'aux pages réellement utilisées.
        let len = if resizable { MAX_IMAGE_LEN } else { 0 };
        GuestMemoryMmap::from_ranges(&[(GuestAddress(0), PIXELS + len)])
            .map(Self)
            .map_err(io::Error::other)
    }

    /// Tout son contenu, à enregistrer avec la mémoire de la VM.
    pub fn memory(&self) -> &GuestMemoryMmap {
        &self.0
    }

    /// Adresse dans ce processus, valable tant que `self` existe.
    pub fn host_address(&self) -> usize {
        let pointer = self.0.get_host_address(GuestAddress(0));
        pointer.expect("la zone n'est jamais vide") as usize
    }

    /// Lit à un décalage, pour [`read`].
    pub fn fetch(&self, offset: usize, target: &mut [u8]) -> bool {
        let at = GuestAddress(offset as u64);
        self.0.read_slice(target, at).is_ok()
    }

    fn put(&self, offset: usize, value: u32) {
        self.0
            .write_obj(value, GuestAddress(offset as u64))
            .expect("l'en-tête fait partie de la zone");
    }

    fn get(&self, offset: usize) -> u32 {
        self.0
            .read_obj(GuestAddress(offset as u64))
            .expect("l'en-tête fait partie de la zone")
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.get(SIZE), self.get(SIZE + 4))
    }

    /// Change la taille pendant que `draw` remplit la nouvelle image.
    pub(crate) fn replace(&self, (width, height): (u32, u32), draw: impl FnOnce()) {
        let changes = self.get(CHANGES);
        self.put(CHANGES, changes.wrapping_add(1));
        fence(Ordering::SeqCst);
        draw();
        self.put(SIZE + 4, height);
        self.put(SIZE, width);
        fence(Ordering::SeqCst);
        self.put(CHANGES, changes.wrapping_add(2));
    }

    /// Annonce un dessin terminé, voir [`Revision`].
    pub(crate) fn mark_drawn(&self) {
        fence(Ordering::SeqCst);
        self.put(DRAWINGS, self.get(DRAWINGS).wrapping_add(1));
    }

    /// Pixels de l'image, à partir d'un décalage en octets.
    pub(crate) fn pixels(&self, offset: usize, len: usize) -> Option<VolatileSlice<'_>> {
        let at = GuestAddress((PIXELS + offset) as u64);
        self.0.get_slice(at, len).ok()
    }

    pub(crate) fn blank(&self) {
        let (width, height) = self.size();
        let zeros = vec![0; width as usize * PIXEL];
        for row in 0..height as usize {
            if let Some(target) = self.pixels(row * zeros.len(), zeros.len()) {
                target.copy_from(&zeros);
            }
        }
        self.mark_drawn();
    }

    pub(crate) fn move_cursor(&self, x: u32, y: u32) {
        self.put(CURSOR, x);
        self.put(CURSOR + 4, y);
        self.mark_drawn();
    }

    /// `None` cache le curseur.
    pub(crate) fn set_cursor(&self, pixels: Option<&[u8]>) {
        if let Some(pixels) = pixels {
            let pixels = &pixels[..pixels.len().min(CURSOR_LEN)];
            let at = GuestAddress(CURSOR_PIXELS as u64);
            let written = self.0.write_slice(pixels, at);
            written.expect("le curseur fait partie de la zone");
        }
        self.put(CURSOR + 8, pixels.is_some().into());
        self.mark_drawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(screen: &LiveScreen) -> Image {
        let mut image = Image::default();
        assert!(read((2, 1), &mut image, |area, offset, target| {
            if area == Area::Boot {
                target.fill(7);
                return true;
            }
            screen.fetch(offset, target)
        }));
        image
    }

    #[test]
    fn live_image_takes_over_the_boot_image() {
        let screen = LiveScreen::new(true).unwrap();
        assert_eq!(shown(&screen).pixels, [7; 8]);
        screen.replace((3, 2), || {
            screen.pixels(0, 24).unwrap().copy_from(&[100u8; 24]);
        });
        let image = shown(&screen);
        assert_eq!((image.width, image.height), (3, 2));
        assert_eq!(image.pixels, [100; 24]);
        screen.blank();
        assert_eq!(shown(&screen).pixels, [0; 24]);
        // Un écran de taille fixe n'a pas de place pour une autre image.
        let fixed = LiveScreen::new(false).unwrap();
        assert!(fixed.pixels(0, 4).is_none());
    }

    #[test]
    fn every_drawing_changes_the_revision() {
        let screen = LiveScreen::new(true).unwrap();
        let now = || revision(|_, offset, target| screen.fetch(offset, target)).unwrap();
        assert_eq!(now(), Revision::Unknown);
        screen.replace((2, 2), || ());
        let mut known = now();
        assert_eq!(now(), known, "rien n'a changé");
        let drawings: [&dyn Fn(); 5] = [
            &|| screen.mark_drawn(),
            &|| screen.move_cursor(1, 1),
            &|| screen.set_cursor(None),
            &|| screen.blank(),
            &|| screen.replace((3, 2), || ()),
        ];
        for draw in drawings {
            draw();
            assert_ne!(now(), known);
            known = now();
        }
        screen.replace((0, 0), || ());
        assert_eq!(now(), Revision::Unknown);
        assert_eq!(revision(|_, _, _| false), None);
    }

    #[test]
    fn cursor_is_blended_and_clipped() {
        let screen = LiveScreen::new(true).unwrap();
        screen.replace((2, 2), || {
            screen.pixels(0, 16).unwrap().copy_from(&[100u8; 16]);
        });
        // À demi transparent partout ; seul son dernier pixel est dans l'image.
        let cursor = [50, 0, 0, 128].repeat(CURSOR_SIZE * CURSOR_SIZE);
        screen.set_cursor(Some(&cursor));
        screen.move_cursor(-63i32 as u32, -63i32 as u32);
        let image = shown(&screen);
        assert_eq!(image.pixels[..4], [99, 49, 49, 100]);
        assert_eq!(image.pixels[4..], [100; 12]);
        screen.set_cursor(None);
        assert_eq!(shown(&screen).pixels, [100; 16]);
    }
}
