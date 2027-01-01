//! VirtIO-GPU sans 3D : une carte dont l'hôte peut changer la taille de l'écran.
//!
//! L'invité dessine dans sa propre mémoire, puis dit quelle partie a changé ;
//! elle est alors recopiée dans le [`LiveScreen`]. La copie intermédiaire prévue
//! par la norme est inutile : l'image de l'invité est toujours complète.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use vm_memory::{GuestAddress, GuestMemoryBackend, GuestMemoryMmap, VolatileSlice};

use super::queue::{Chain, Segment};
use super::{ConfigSelector, Notifier, VirtioDevice};
use crate::display::BootScreen;
use crate::pci::PciConfig;
use crate::screen::{CURSOR_SIZE, LiveScreen, MAX_IMAGE_LEN};
use crate::state::{self, Archive, Stored, stored};

#[cfg(windows)]
pub mod virgl;

const CONTROL: usize = 0;

const GET_DISPLAY_INFO: u32 = 0x100;
const RESOURCE_CREATE_2D: u32 = 0x101;
const RESOURCE_UNREF: u32 = 0x102;
const SET_SCANOUT: u32 = 0x103;
const RESOURCE_FLUSH: u32 = 0x104;
const TRANSFER_TO_HOST_2D: u32 = 0x105;
const RESOURCE_ATTACH_BACKING: u32 = 0x106;
const RESOURCE_DETACH_BACKING: u32 = 0x107;
const UPDATE_CURSOR: u32 = 0x300;
const MOVE_CURSOR: u32 = 0x301;

const OK: u32 = 0x1100;
const OK_DISPLAY_INFO: u32 = 0x1101;
const ERROR_UNSPECIFIED: u32 = 0x1200;
const ERROR_OUT_OF_MEMORY: u32 = 0x1201;
const ERROR_INVALID_SCANOUT: u32 = 0x1202;
const ERROR_INVALID_RESOURCE: u32 = 0x1203;
const ERROR_INVALID_PARAMETER: u32 = 0x1205;

const FLAG_FENCE: u32 = 1;
const HEADER_LEN: usize = 24;
const MAX_SCANOUTS: usize = 16;
/// L'écran a changé, dans les octets 0 à 3 de la configuration.
const EVENT_DISPLAY: u8 = 1;

/// Bleu, vert, rouge, puis opacité ou rien : les seuls formats de Linux.
const FORMATS: [u32; 2] = [1, 2];
const PIXEL: u64 = 4;
const MAX_SIDE: u32 = 8192;
/// Limites bien au-dessus des besoins d'un bureau, pour protéger l'hôte.
const MAX_REQUEST: usize = 1 << 20;
const MAX_RESOURCES: usize = 1024;
const MAX_SEGMENTS: usize = 1 << 18;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

stored!(Rect {
    x,
    y,
    width,
    height
});

impl Rect {
    /// Partie commune ; vide s'il n'y en a pas.
    fn intersect(self, other: Self) -> Self {
        let range = |a: u32, a_len: u32, b: u32, b_len: u32| {
            let start = a.max(b);
            let end = a.saturating_add(a_len).min(b.saturating_add(b_len));
            (start, end.saturating_sub(start))
        };
        let (x, width) = range(self.x, self.width, other.x, other.width);
        let (y, height) = range(self.y, self.height, other.y, other.height);
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Image de l'invité, éparpillée dans sa mémoire.
#[derive(Default)]
struct Resource {
    width: u32,
    height: u32,
    segments: Vec<Segment>,
    /// Décalage de la fin de chaque segment dans l'image.
    ends: Vec<u64>,
}

stored!(Resource {
    width,
    height,
    segments,
    ends
});

impl Resource {
    fn attach(&mut self, entries: &[u8]) {
        self.detach();
        for entry in entries.as_chunks::<16>().0 {
            let (addr, len) = entry.split_at(8);
            let addr = u64::from_le_bytes(addr.try_into().unwrap());
            let len = u32::from_le_bytes(len[..4].try_into().unwrap());
            let end = self.ends.last().copied().unwrap_or(0) + u64::from(len);
            self.segments.push(Segment {
                addr: GuestAddress(addr),
                len,
            });
            self.ends.push(end);
        }
    }

    fn detach(&mut self) {
        (self.segments, self.ends) = Default::default();
    }

    /// Donne à `copy` les morceaux de mémoire qui forment ces octets de l'image.
    /// S'arrête à la première adresse invalide.
    fn for_each_part(
        &self,
        memory: &GuestMemoryMmap,
        mut offset: u64,
        mut len: usize,
        mut copy: impl FnMut(VolatileSlice<'_>),
    ) {
        let mut index = self.ends.partition_point(|&end| end <= offset);
        while len > 0 {
            let (Some(segment), Some(&end)) = (self.segments.get(index), self.ends.get(index))
            else {
                return;
            };
            let part = len.min((end - offset) as usize);
            let skipped = u64::from(segment.len) - (end - offset);
            let Some(addr) = segment.addr.0.checked_add(skipped) else {
                return;
            };
            let Ok(source) = memory.get_slice(GuestAddress(addr), part) else {
                return;
            };
            copy(source);
            offset += part as u64;
            len -= part;
            index += 1;
        }
    }
}

#[derive(Default)]
struct Scanout {
    resource: u32,
    /// Partie de l'image montrée à l'écran.
    rect: Rect,
    /// Rien n'en a encore été affiché.
    is_new: bool,
}

stored!(Scanout {
    resource,
    rect,
    is_new
});

struct Shared {
    size: Mutex<(u32, u32)>,
    notifier: OnceLock<Notifier>,
}

/// Accélération 3D demandée pour une VM.
#[derive(Debug, Clone)]
pub struct Acceleration {
    /// Dossier de virglrenderer et de ses bibliothèques.
    pub libraries: PathBuf,
    /// Sur un PC à deux cartes, prend celle de NVIDIA plutôt que celle du
    /// processeur.
    pub nvidia: bool,
}

/// Permet à l'hôte de changer la taille de l'écran.
#[derive(Clone)]
pub struct ScreenSize(Arc<Shared>);

impl ScreenSize {
    /// Propose une taille à l'invité et renvoie celle retenue, la plus proche
    /// qu'il puisse utiliser.
    pub fn set(&self, width: u32, height: u32) -> (u32, u32) {
        let width = width.clamp(640, MAX_SIDE) & !7;
        let highest = MAX_IMAGE_LEN as u32 / (width * PIXEL as u32);
        let height = height.clamp(480, highest) & !1;
        let mut size = self.0.size.lock().unwrap();
        if *size != (width, height) {
            *size = (width, height);
            drop(size);
            if let Some(notifier) = self.0.notifier.get() {
                notifier.change_config(|config| config[0] |= EVENT_DISPLAY);
            }
        }
        (width, height)
    }
}

pub struct Gpu {
    boot: BootScreen,
    screen: LiveScreen,
    shared: Arc<Shared>,
    resources: HashMap<u32, Resource>,
    scanout: Option<Scanout>,
}

impl Gpu {
    /// `boot` décrit l'image que l'invité utilise avant de piloter la carte.
    pub fn new(boot: BootScreen, screen: LiveScreen) -> (Self, ScreenSize) {
        let shared = Arc::new(Shared {
            size: Mutex::new((boot.width, boot.height)),
            notifier: OnceLock::new(),
        });
        let gpu = Self {
            boot,
            screen,
            shared: shared.clone(),
            resources: HashMap::new(),
            scanout: None,
        };
        (gpu, ScreenSize(shared))
    }

    /// Exécute une commande et renvoie le type et le contenu de la réponse.
    fn control(&mut self, memory: &GuestMemoryMmap, request: &[u8]) -> (u32, Vec<u8>) {
        let kind = word(request, 0);
        let body = request.get(HEADER_LEN..).unwrap_or_default();
        if kind == GET_DISPLAY_INFO {
            return (OK_DISPLAY_INFO, self.display_info());
        }
        let outcome = match kind {
            RESOURCE_CREATE_2D => self.create(body),
            RESOURCE_UNREF => self.destroy(word(body, 0)),
            RESOURCE_ATTACH_BACKING => self.attach(body),
            RESOURCE_DETACH_BACKING => self.resource(word(body, 0)).map(Resource::detach),
            SET_SCANOUT => self.set_scanout(rect(body), word(body, 16), word(body, 20)),
            RESOURCE_FLUSH => self.flush(memory, rect(body), word(body, 16)),
            TRANSFER_TO_HOST_2D => self.resource(word(body, 24)).map(|_| ()),
            _ => Err(ERROR_UNSPECIFIED),
        };
        (outcome.err().unwrap_or(OK), Vec::new())
    }

    fn display_info(&self) -> Vec<u8> {
        let (width, height) = *self.shared.size.lock().unwrap();
        // Position, taille, « branché » et options du seul écran.
        let mut info = [0, 0, width, height, 1, 0].map(u32::to_le_bytes).concat();
        info.resize(info.len() * MAX_SCANOUTS, 0);
        info
    }

    fn resource(&mut self, id: u32) -> Result<&mut Resource, u32> {
        self.resources.get_mut(&id).ok_or(ERROR_INVALID_RESOURCE)
    }

    fn create(&mut self, body: &[u8]) -> Result<(), u32> {
        let (id, format) = (word(body, 0), word(body, 4));
        let (width, height) = (word(body, 8), word(body, 12));
        if id == 0 || self.resources.contains_key(&id) {
            return Err(ERROR_INVALID_RESOURCE);
        }
        let sides = 1..=MAX_SIDE;
        if !FORMATS.contains(&format) || !sides.contains(&width) || !sides.contains(&height) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if self.resources.len() >= MAX_RESOURCES {
            return Err(ERROR_OUT_OF_MEMORY);
        }
        let resource = Resource {
            width,
            height,
            ..Resource::default()
        };
        self.resources.insert(id, resource);
        Ok(())
    }

    fn destroy(&mut self, id: u32) -> Result<(), u32> {
        self.resources.remove(&id).ok_or(ERROR_INVALID_RESOURCE)?;
        self.scanout.take_if(|scanout| scanout.resource == id);
        Ok(())
    }

    fn attach(&mut self, body: &[u8]) -> Result<(), u32> {
        let count = word(body, 4) as usize;
        let entries = body.get(8..).unwrap_or_default();
        let entries = count.checked_mul(16).and_then(|len| entries.get(..len));
        let entries = entries.ok_or(ERROR_INVALID_PARAMETER)?;
        let used: usize = self.resources.values().map(|r| r.segments.len()).sum();
        if used + count > MAX_SEGMENTS {
            return Err(ERROR_OUT_OF_MEMORY);
        }
        self.resource(word(body, 0))?.attach(entries);
        Ok(())
    }

    fn set_scanout(&mut self, rect: Rect, scanout: u32, id: u32) -> Result<(), u32> {
        if scanout != 0 {
            return Err(ERROR_INVALID_SCANOUT);
        }
        if id == 0 {
            // Écran éteint ; avant la première image, on garde celle du démarrage.
            self.scanout = None;
            self.screen.blank();
            return Ok(());
        }
        let resource = self.resource(id)?;
        let whole = Rect {
            width: resource.width,
            height: resource.height,
            ..Rect::default()
        };
        let len = u64::from(rect.width) * u64::from(rect.height) * PIXEL;
        if len == 0 || len > MAX_IMAGE_LEN as u64 || rect.intersect(whole) != rect {
            return Err(ERROR_INVALID_PARAMETER);
        }
        self.scanout = Some(Scanout {
            resource: id,
            rect,
            is_new: true,
        });
        Ok(())
    }

    fn flush(&mut self, memory: &GuestMemoryMmap, changed: Rect, id: u32) -> Result<(), u32> {
        let resource = self.resources.get(&id).ok_or(ERROR_INVALID_RESOURCE)?;
        let Some(scanout) = self.scanout.as_mut().filter(|s| s.resource == id) else {
            return Ok(()); // image pas affichée
        };
        let shown = scanout.rect;
        let is_new = std::mem::take(&mut scanout.is_new);
        let part = if is_new {
            shown
        } else {
            changed.intersect(shown)
        };
        let draw = || copy(memory, resource, &self.screen, shown, part);
        if (shown.width, shown.height) == self.screen.size() {
            draw();
            self.screen.mark_drawn();
        } else {
            self.screen.replace((shown.width, shown.height), draw);
        }
        Ok(())
    }

    fn cursor(&mut self, memory: &GuestMemoryMmap, request: &[u8]) {
        let body = request.get(HEADER_LEN..).unwrap_or_default();
        let kind = word(request, 0);
        if kind == UPDATE_CURSOR {
            let side = CURSOR_SIZE as u32;
            let image = self.resources.get(&word(body, 16));
            let image = image.filter(|r| (r.width, r.height) == (side, side));
            let pixels = image.map(|resource| {
                let len = CURSOR_SIZE * CURSOR_SIZE * PIXEL as usize;
                let mut pixels = vec![0; len];
                let mut done = 0;
                resource.for_each_part(memory, 0, len, |part| {
                    done += part.copy_to(&mut pixels[done..]);
                });
                pixels
            });
            self.screen.set_cursor(pixels.as_deref());
        }
        if kind == UPDATE_CURSOR || kind == MOVE_CURSOR {
            self.screen.move_cursor(word(body, 4), word(body, 8));
        }
    }
}

/// Recopie `part`, exprimée dans l'image de l'invité, dont `shown` est affichée.
fn copy(
    memory: &GuestMemoryMmap,
    resource: &Resource,
    screen: &LiveScreen,
    shown: Rect,
    part: Rect,
) {
    let source_stride = u64::from(resource.width) * PIXEL;
    let target_stride = shown.width as usize * PIXEL as usize;
    let mut row_len = part.width as usize * PIXEL as usize;
    let mut rows = part.height;
    if row_len as u64 == source_stride && row_len == target_stride {
        // Lignes entières : un seul bloc.
        row_len *= rows as usize;
        rows = rows.min(1);
    }
    for row in 0..rows {
        let y = u64::from(part.y + row);
        let source = y * source_stride + u64::from(part.x) * PIXEL;
        let mut target = (part.y + row - shown.y) as usize * target_stride
            + (part.x - shown.x) as usize * PIXEL as usize;
        resource.for_each_part(memory, source, row_len, |from| {
            if let Some(to) = screen.pixels(target, from.len()) {
                from.copy_to_volatile_slice(to);
            }
            target += from.len();
        });
    }
}

/// Nombre de 32 bits à ce décalage ; zéro si la requête est trop courte, ce
/// qu'aucune commande n'accepte comme image.
fn word(bytes: &[u8], at: usize) -> u32 {
    let bytes = bytes.get(at..at + 4);
    bytes.map_or(0, |bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn rect(body: &[u8]) -> Rect {
    Rect {
        x: word(body, 0),
        y: word(body, 4),
        width: word(body, 8),
        height: word(body, 12),
    }
}

impl VirtioDevice for Gpu {
    const DEVICE_TYPE: u16 = 16;
    /// Compatible VGA : Linux abandonne alors l'écran du démarrage au profit de
    /// celui-ci, au lieu d'en voir deux.
    const PCI_CLASS: u32 = 0x03_0000;
    /// Commandes, puis curseur.
    const QUEUE_COUNT: usize = 2;

    fn features(&self) -> u64 {
        0
    }

    fn config(&self) -> Vec<u8> {
        // Événements, événements lus, nombre d'écrans, formats 3D.
        [0, 0, 1, 0].map(u32::to_le_bytes).concat()
    }

    fn config_selector(&self) -> Option<ConfigSelector> {
        Some(Box::new(|config| {
            config[0] &= !config[4];
            config[4..8].fill(0);
        }))
    }

    fn describe(&self, pci: &mut PciConfig) {
        self.boot.describe(pci);
    }

    fn start(&mut self, notifier: Notifier) -> io::Result<()> {
        // `start` n'est appelé qu'une fois : la place est libre.
        let _ = self.shared.notifier.set(notifier);
        Ok(())
    }

    fn reset(&mut self) {
        self.resources.clear();
        self.scanout = None;
        self.screen.set_cursor(None);
        // Sans pilote, l'invité dessine de nouveau dans l'image du démarrage.
        self.screen.replace((0, 0), || ());
    }

    fn handle(&mut self, queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32 {
        let request = chain.read(memory, MAX_REQUEST);
        if queue != CONTROL {
            self.cursor(memory, &request);
            return 0;
        }
        let (kind, body) = self.control(memory, &request);
        let mut response = vec![0; HEADER_LEN];
        response[..4].copy_from_slice(&kind.to_le_bytes());
        if request.len() >= HEADER_LEN && word(&request, 4) & FLAG_FENCE != 0 {
            // Options, numéro de la barrière et contexte.
            response[4..HEADER_LEN].copy_from_slice(&request[4..HEADER_LEN]);
        }
        response.extend(body);
        chain.write(memory, &response)
    }

    /// L'écran lui-même est enregistré avec la mémoire de la VM.
    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.shared.size.lock().unwrap().store(state)?;
        self.scanout.store(state)?;
        self.resources.store(state)
    }
}

#[cfg(test)]
mod tests {
    use vm_memory::Bytes;

    use super::super::queue::tests::Driver;
    use super::*;
    use crate::pci::tests::FakeRam;
    use crate::screen::{Image, read};

    const REQUEST: u64 = 0x6000;
    const RESPONSE: u64 = 0x7000;

    struct Bench {
        driver: Driver,
        gpu: Gpu,
        size: ScreenSize,
    }

    fn setup() -> Bench {
        let boot = BootScreen {
            image: Arc::new(FakeRam::default()),
            window: 0..0,
            width: 1280,
            height: 720,
        };
        let (gpu, size) = Gpu::new(boot, LiveScreen::new(true).unwrap());
        Bench {
            driver: Driver::new(),
            gpu,
            size,
        }
    }

    impl Bench {
        fn send(&mut self, queue: usize, kind: u32, body: &[u32]) -> Vec<u8> {
            let header = [kind, FLAG_FENCE, 42, 0, 0, 0];
            let words = header.iter().chain(body);
            let request: Vec<u8> = words.flat_map(|word| word.to_le_bytes()).collect();
            let memory = &self.driver.memory;
            memory.write_slice(&request, GuestAddress(REQUEST)).unwrap();
            let segments = [
                (REQUEST, request.len() as u32, false),
                (RESPONSE, 512, true),
            ];
            self.driver.submit(&segments);
            let memory = &self.driver.memory;
            let chain = self.driver.queue.pop(memory).unwrap().unwrap();
            let mut response = vec![0; self.gpu.handle(queue, memory, &chain) as usize];
            let at = GuestAddress(RESPONSE);
            memory.read_slice(&mut response, at).unwrap();
            response
        }

        fn ask(&mut self, kind: u32, body: &[u32]) -> u32 {
            let response = self.send(CONTROL, kind, body);
            assert_eq!(word(&response, 8), 42, "barrière");
            word(&response, 0)
        }

        fn image(&self) -> Image {
            let mut image = Image::default();
            let fetch = |_, offset, target: &mut [u8]| self.gpu.screen.fetch(offset, target);
            assert!(read((0, 0), &mut image, fetch));
            image
        }
    }

    #[test]
    fn image_is_gathered_from_guest_memory() {
        let mut bench = setup();
        assert_eq!(bench.ask(RESOURCE_CREATE_2D, &[5, 2, 4, 3]), OK);
        // 48 octets en deux morceaux, dont la coupure tombe au milieu d'une ligne.
        let bytes: Vec<u8> = (0..48).collect();
        let memory = &bench.driver.memory;
        let (first, second) = bytes.split_at(20);
        memory.write_slice(first, GuestAddress(0x9000)).unwrap();
        memory.write_slice(second, GuestAddress(0x8000)).unwrap();
        let backing = [5, 2, 0x9000, 0, 20, 0, 0x8000, 0, 28, 0];
        assert_eq!(bench.ask(RESOURCE_ATTACH_BACKING, &backing), OK);
        assert_eq!(bench.ask(SET_SCANOUT, &[0, 0, 4, 3, 0, 5]), OK);
        // Le premier affichage est complet, même si l'invité en demande moins.
        assert_eq!(bench.ask(RESOURCE_FLUSH, &[0, 0, 1, 1, 5, 0]), OK);
        assert_eq!(bench.image().pixels, bytes);

        // Ensuite, seule la partie annoncée change.
        let memory = &bench.driver.memory;
        memory
            .write_slice(&[200; 28], GuestAddress(0x8000))
            .unwrap();
        assert_eq!(bench.ask(RESOURCE_FLUSH, &[1, 2, 2, 9, 5, 0]), OK);
        let mut expected = bytes;
        expected[36..44].fill(200);
        assert_eq!(bench.image().pixels, expected);

        // Une partie de l'image, plus petite que l'écran précédent.
        assert_eq!(bench.ask(SET_SCANOUT, &[1, 0, 2, 1, 0, 5]), OK);
        assert_eq!(bench.ask(RESOURCE_FLUSH, &[0, 0, 4, 3, 5, 0]), OK);
        let image = bench.image();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.pixels, expected[4..12]);

        // Le pilote s'arrête : retour à l'image du démarrage.
        bench.gpu.reset();
        assert_eq!(bench.gpu.screen.size(), (0, 0));
    }

    #[test]
    fn host_changes_the_screen_size() {
        let mut bench = setup();
        let size = |bench: &mut Bench| {
            let info = bench.send(CONTROL, GET_DISPLAY_INFO, &[]);
            assert_eq!((word(&info, 0), info.len()), (OK_DISPLAY_INFO, 24 * 17));
            (word(&info, 32), word(&info, 36))
        };
        assert_eq!(size(&mut bench), (1280, 720));
        assert_eq!(bench.size.set(1023, 769), (1016, 768));
        assert_eq!(size(&mut bench), (1016, 768));
        assert_eq!(bench.size.set(1, 0), (640, 480));
        let (width, height) = bench.size.set(u32::MAX, u32::MAX);
        assert!(width as usize * height as usize * 4 <= MAX_IMAGE_LEN);

        let mut config = bench.gpu.config();
        (config[0], config[4]) = (EVENT_DISPLAY, EVENT_DISPLAY);
        bench.gpu.config_selector().unwrap()(&mut config);
        assert_eq!(config, bench.gpu.config());
    }

    #[test]
    fn hostile_commands_are_refused() {
        let mut bench = setup();
        for bad in [
            [0, 1, 8, 8],
            [1, 9, 8, 8],
            [1, 1, 0, 8],
            [1, 1, 8, u32::MAX],
        ] {
            assert_ne!(bench.ask(RESOURCE_CREATE_2D, &bad), OK);
        }
        assert_eq!(bench.ask(RESOURCE_CREATE_2D, &[1, 1, 64, 64]), OK);
        assert_ne!(bench.ask(RESOURCE_CREATE_2D, &[1, 1, 64, 64]), OK);
        // Plus de morceaux annoncés que fournis.
        assert_ne!(bench.ask(RESOURCE_ATTACH_BACKING, &[1, u32::MAX, 0, 0]), OK);
        for bad in [
            [0, 0, 65, 64, 0, 1],
            [u32::MAX, 0, 2, 2, 0, 1],
            [0, 0, 0, 0, 0, 1],
            [0, 0, 64, 64, 1, 1],
            [0, 0, 64, 64, 0, 2],
        ] {
            assert_ne!(bench.ask(SET_SCANOUT, &bad), OK);
        }
        // Mémoire hors de la RAM, ou absente : rien n'est lu.
        let far = [
            1,
            2,
            0,
            0xFFFF_FFFF,
            4096,
            0,
            u32::MAX,
            u32::MAX,
            u32::MAX,
            0,
        ];
        assert_eq!(bench.ask(RESOURCE_ATTACH_BACKING, &far), OK);
        assert_eq!(bench.ask(SET_SCANOUT, &[0, 0, 64, 64, 0, 1]), OK);
        assert_eq!(bench.ask(RESOURCE_FLUSH, &[0, 0, 64, 64, 1, 0]), OK);
        assert_eq!(bench.ask(RESOURCE_DETACH_BACKING, &[1, 0]), OK);
        assert_eq!(
            bench.ask(RESOURCE_FLUSH, &[9, 9, u32::MAX, u32::MAX, 1, 0]),
            OK
        );
        bench.send(1, UPDATE_CURSOR, &[0, u32::MAX, u32::MAX, 0, 1, 0, 0, 0]);
        assert_eq!(bench.image().pixels, [0; 64 * 64 * 4]);
        assert_eq!(bench.ask(RESOURCE_UNREF, &[1, 0]), OK);
        assert_ne!(bench.ask(RESOURCE_FLUSH, &[0, 0, 1, 1, 1, 0]), OK);
        assert_ne!(bench.ask(0xFFFF, &[]), OK);
    }
}
