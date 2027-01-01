//! VirtIO-GPU avec 3D, par virglrenderer.
//!
//! L'invité envoie des commandes OpenGL, que la bibliothèque vérifie puis exécute
//! sur la carte graphique de l'hôte. Ses images restent dans cette carte ; celle
//! qui est affichée est recopiée dans le [`LiveScreen`]. Tout se passe dans le
//! thread du périphérique, car un contexte OpenGL appartient à un thread.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use vm_memory::{GuestAddress, GuestMemoryBackend, GuestMemoryMmap};
use vmm_hypervisor::CardWindow;

use super::super::queue::Chain;
use super::super::{ConfigSelector, Notifier, VirtioDevice};
use super::{
    Acceleration, CONTROL, CURSOR_SIZE, ERROR_INVALID_PARAMETER, ERROR_INVALID_RESOURCE,
    ERROR_INVALID_SCANOUT, ERROR_OUT_OF_MEMORY, ERROR_UNSPECIFIED, FLAG_FENCE, GET_DISPLAY_INFO,
    Gpu, HEADER_LEN, MAX_IMAGE_LEN, MOVE_CURSOR, OK, OK_DISPLAY_INFO, PIXEL,
    RESOURCE_ATTACH_BACKING, RESOURCE_CREATE_2D, RESOURCE_DETACH_BACKING, RESOURCE_FLUSH,
    RESOURCE_UNREF, Rect, SET_SCANOUT, Scanout, TRANSFER_TO_HOST_2D, UPDATE_CURSOR, rect, word,
};
use crate::pci::PciConfig;
use crate::screen::LiveScreen;

mod host;
use host::{Reader, Transfer, Virgl};

const GET_CAPSET_INFO: u32 = 0x108;
const GET_CAPSET: u32 = 0x109;
const CTX_CREATE: u32 = 0x200;
const CTX_DESTROY: u32 = 0x201;
const CTX_ATTACH_RESOURCE: u32 = 0x202;
const CTX_DETACH_RESOURCE: u32 = 0x203;
const RESOURCE_CREATE_3D: u32 = 0x204;
const TRANSFER_TO_HOST_3D: u32 = 0x205;
const TRANSFER_FROM_HOST_3D: u32 = 0x206;
const SUBMIT_3D: u32 = 0x207;
const RESOURCE_CREATE_BLOB: u32 = 0x10C;
const RESOURCE_MAP_BLOB: u32 = 0x208;
const RESOURCE_UNMAP_BLOB: u32 = 0x209;

const OK_CAPSET_INFO: u32 = 0x1102;
const OK_CAPSET: u32 = 0x1103;
const OK_MAP_INFO: u32 = 0x1106;

/// Jeux de capacités : virgl, sa deuxième version, puis Venus, c'est-à-dire Vulkan.
const CAPSETS: [u32; 3] = [1, 2, VENUS];
const VIRGL2: u32 = 2;
const VENUS: u32 = 4;
const FEATURE_VIRGL: u64 = 1;
const FEATURE_BLOB: u64 = 1 << 3;
const FEATURE_CONTEXT_INIT: u64 = 1 << 4;
/// La barrière concerne une file du contexte, et non toute la carte.
const FLAG_RING: u32 = 2;
const MAX_RINGS: u32 = 64;

/// Zone où l'invité voit la mémoire que Vulkan partage : son BAR et sa taille.
const WINDOW_BAR: usize = 4;
const WINDOW_LEN: u32 = 512 << 20;
const PAGE: u64 = 4096;
const BUFFER: u32 = 0;
const TEXTURE_2D: u32 = 2;
const BIND_RENDER_TARGET: u32 = 1 << 1;
const FLAG_TOP_FIRST: u32 = 1;

// Limites bien au-dessus des besoins d'un bureau, pour protéger l'hôte.
const MAX_REQUEST: usize = 4 << 20;
const MAX_CONTEXTS: usize = 1024;
const MAX_TEXTURES: usize = 1 << 16;
const MAX_SEGMENTS: usize = 1 << 20;
const MAX_VIDEO_MEMORY: u64 = 4 << 30;
/// Copies d'écran en attente de la carte.
const MAX_FRAMES: usize = 3;

#[repr(C)]
#[derive(Clone, Copy)]
struct IoVec {
    base: *mut c_void,
    len: usize,
}

/// Position (x, y, z), puis dimensions.
#[repr(C)]
#[derive(Clone, Copy)]
struct VirglBox([u32; 6]);

impl VirglBox {
    fn flat(part: Rect) -> Self {
        Self([part.x, part.y, 0, part.width, part.height, 1])
    }
}

/// Formats d'Android : rouge, vert, bleu, puis opacité ou rien.
const RED_FIRST: [u32; 2] = [67, 134];

/// Numéro, cible, format, usages, largeur, hauteur, profondeur, nombre d'images,
/// dernier niveau, échantillons, options.
#[repr(C)]
#[derive(Clone, Copy)]
struct CreateArgs([u32; 11]);

impl CreateArgs {
    /// Estimation de la place prise dans la carte, à quatre octets par pixel.
    fn cost(&self) -> u64 {
        let [_, target, _, _, width, height, depth, layers, _, samples, _] = self.0;
        if target == BUFFER {
            return width.into();
        }
        [height, depth, layers, samples]
            .into_iter()
            .fold(u64::from(width) * PIXEL, |cost, count| {
                cost.saturating_mul(count.max(1).into())
            })
    }
}

#[derive(Default)]
struct Texture {
    format: u32,
    /// Nulles pour un simple morceau de mémoire.
    width: u32,
    height: u32,
    cost: u64,
    /// Mémoire de l'invité ; la bibliothèque garde l'adresse de ce tableau.
    backing: Box<[IoVec]>,
    /// Où l'invité la voit dans la zone partagée.
    shown: Option<u64>,
}

/// Morceau de mémoire demandé par l'invité.
struct Blob {
    id: u32,
    memory: u32,
    flags: u32,
    /// Numéro de la mémoire de Vulkan, ou zéro pour en créer une.
    blob: u64,
    size: u64,
}

/// Étapes de Vulkan, pour les distinguer de celles d'OpenGL.
const VULKAN_TICKET: u64 = 1 << 63;

/// Image affichée, en cours de copie par la carte.
struct Frame {
    ticket: u64,
    transfer: Transfer,
    shown: Rect,
    part: Rect,
}

/// Ce qui n'existe que dans le thread du périphérique.
struct Host {
    // Détruit avant la bibliothèque, dont il partage les images.
    reader: Option<Reader>,
    virgl: Virgl,
}

pub struct Gpu3d {
    flat: Gpu,
    options: Acceleration,
    host: Option<Host>,
    /// Zone partagée, si Vulkan est offert.
    window: Option<Arc<dyn CardWindow>>,
    /// Où l'invité a le droit de la placer.
    place: Range<u64>,
    /// Jeu de capacités de chaque contexte.
    contexts: HashMap<u32, u32>,
    textures: HashMap<u32, Texture>,
    frames: VecDeque<Frame>,
    /// Dernière barrière demandée à la carte.
    issued: u64,
    /// Barrière à attendre avant de rendre la requête en cours.
    ticket: Option<u64>,
    /// Dernière barrière d'OpenGL franchie.
    reached: u64,
    /// Barrières de Vulkan pas encore franchies, et leur contexte.
    waiting: HashMap<u64, u32>,
}

// SAFETY: les pointeurs et les contextes ne sont créés, utilisés et détruits que
// dans le thread du périphérique, à partir de `begin`.
unsafe impl Send for Gpu3d {}

impl Gpu3d {
    /// `window`, et où l'invité peut la placer, sont à fournir pour offrir Vulkan.
    pub fn new(
        flat: Gpu,
        options: Acceleration,
        window: Option<(Arc<dyn CardWindow>, Range<u64>)>,
    ) -> Self {
        let (window, place) = window.unzip();
        Self {
            flat,
            options,
            host: None,
            window,
            place: place.unwrap_or_default(),
            contexts: HashMap::new(),
            textures: HashMap::new(),
            frames: VecDeque::new(),
            issued: 0,
            ticket: None,
            reached: 0,
            waiting: HashMap::new(),
        }
    }

    fn capsets(&self) -> &'static [u32] {
        let count = if self.window.is_some() { 3 } else { 2 };
        &CAPSETS[..count]
    }

    fn virgl(&self) -> &Virgl {
        &self.host.as_ref().expect("créé par `begin`").virgl
    }

    /// Exécute une commande et renvoie le type et le contenu de la réponse.
    fn control(&mut self, memory: &GuestMemoryMmap, request: &[u8]) -> (u32, Vec<u8>) {
        let kind = word(request, 0);
        let context = word(request, 16);
        let body = request.get(HEADER_LEN..).unwrap_or_default();
        let outcome = match kind {
            GET_DISPLAY_INFO => return (OK_DISPLAY_INFO, self.flat.display_info()),
            GET_CAPSET_INFO => match self.capsets().get(word(body, 0) as usize) {
                Some(&id) => {
                    let (version, size) = self.virgl().capset(id);
                    let info = [id, version, size, 0].map(u32::to_le_bytes).concat();
                    return (OK_CAPSET_INFO, info);
                }
                None => Err(ERROR_INVALID_PARAMETER),
            },
            GET_CAPSET if self.capsets().contains(&word(body, 0)) => {
                let caps = self.virgl().fill_capset(word(body, 0), word(body, 4));
                return (OK_CAPSET, caps);
            }
            GET_CAPSET => Err(ERROR_INVALID_PARAMETER),
            RESOURCE_CREATE_2D => {
                let [id, format, width, height] = [0, 4, 8, 12].map(|at| word(body, at));
                let (bind, flags) = (BIND_RENDER_TARGET, FLAG_TOP_FIRST);
                let size = [width, height, 1, 1, 0, 0];
                let [w, h, depth, layers, level, samples] = size;
                self.create(CreateArgs([
                    id, TEXTURE_2D, format, bind, w, h, depth, layers, level, samples, flags,
                ]))
            }
            RESOURCE_CREATE_3D => self.create(CreateArgs(words(body))),
            RESOURCE_UNREF => self.destroy(word(body, 0)),
            RESOURCE_ATTACH_BACKING => self.attach(memory, body),
            RESOURCE_DETACH_BACKING => self.detach(word(body, 0)),
            TRANSFER_TO_HOST_2D => {
                let area = VirglBox::flat(rect(body));
                self.transfer(true, 0, word(body, 24), area, long(body, 16), [0; 3])
            }
            TRANSFER_TO_HOST_3D | TRANSFER_FROM_HOST_3D => {
                let layout = [36, 40, 44].map(|at| word(body, at));
                let upload = kind == TRANSFER_TO_HOST_3D;
                let (id, offset) = (word(body, 32), long(body, 24));
                self.transfer(upload, context, id, VirglBox(words(body)), offset, layout)
            }
            SET_SCANOUT => self.set_scanout(rect(body), word(body, 16), word(body, 20)),
            RESOURCE_FLUSH => self.flush(rect(body), word(body, 16)),
            CTX_CREATE => self.create_context(context, body),
            CTX_DESTROY => {
                self.destroy_context(context);
                Ok(())
            }
            CTX_ATTACH_RESOURCE | CTX_DETACH_RESOURCE => {
                self.link(context, word(body, 0), kind == CTX_ATTACH_RESOURCE)
            }
            SUBMIT_3D => self.submit(context, body),
            RESOURCE_CREATE_BLOB => self.create_blob(memory, context, body),
            RESOURCE_MAP_BLOB => match self.show(word(body, 0), long(body, 8)) {
                Ok(info) => return (OK_MAP_INFO, [info, 0].map(u32::to_le_bytes).concat()),
                Err(error) => Err(error),
            },
            RESOURCE_UNMAP_BLOB => self.hide(word(body, 0)),
            _ => Err(ERROR_UNSPECIFIED),
        };
        (outcome.err().unwrap_or(OK), Vec::new())
    }

    fn create(&mut self, args: CreateArgs) -> Result<(), u32> {
        let id = args.0[0];
        if id == 0 || self.textures.contains_key(&id) {
            return Err(ERROR_INVALID_RESOURCE);
        }
        let cost = args.cost();
        self.check_room(cost)?;
        check(self.virgl().create_resource(&args))?;
        let texture = Texture {
            format: args.0[2],
            width: args.0[4],
            height: args.0[5],
            cost,
            ..Texture::default()
        };
        self.textures.insert(id, texture);
        Ok(())
    }

    /// Reste-t-il de la place pour une ressource de cette taille ?
    fn check_room(&self, cost: u64) -> Result<(), u32> {
        let used: u64 = self.textures.values().map(|texture| texture.cost).sum();
        let is_full = used.saturating_add(cost) > MAX_VIDEO_MEMORY;
        if is_full || self.textures.len() >= MAX_TEXTURES {
            return Err(ERROR_OUT_OF_MEMORY);
        }
        Ok(())
    }

    fn create_blob(
        &mut self,
        memory: &GuestMemoryMmap,
        context: u32,
        body: &[u8],
    ) -> Result<(), u32> {
        let blob = Blob {
            id: word(body, 0),
            memory: word(body, 4),
            flags: word(body, 8),
            blob: long(body, 16),
            size: long(body, 24),
        };
        if self.window.is_none() {
            return Err(ERROR_UNSPECIFIED);
        }
        if blob.id == 0 || self.textures.contains_key(&blob.id) {
            return Err(ERROR_INVALID_RESOURCE);
        }
        self.check_room(blob.size)?;
        let entries = body.get(32..).unwrap_or_default();
        let backing = self.backing(memory, entries, word(body, 12))?;
        check(self.virgl().create_blob(context, &blob, &backing))?;
        let texture = Texture {
            cost: blob.size,
            backing,
            ..Texture::default()
        };
        self.textures.insert(blob.id, texture);
        Ok(())
    }

    /// Montre une ressource à l'invité dans la zone partagée, et renvoie la façon de
    /// la lire.
    fn show(&mut self, id: u32, offset: u64) -> Result<u32, u32> {
        let window = self.window.clone().ok_or(ERROR_UNSPECIFIED)?;
        let texture = self.textures.get(&id).ok_or(ERROR_INVALID_RESOURCE)?;
        if texture.shown.is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let (address, size, info) = self.virgl().map(id).ok_or(ERROR_UNSPECIFIED)?;
        let len = texture.cost.next_multiple_of(PAGE);
        let overlaps = |other: &Texture| {
            other.shown.is_some_and(|start| {
                let end = start.saturating_add(other.cost.next_multiple_of(PAGE));
                start < offset.saturating_add(len) && offset < end
            })
        };
        let fits = len > 0
            && len <= size
            && offset.is_multiple_of(PAGE)
            && (address as u64).is_multiple_of(PAGE)
            && offset
                .checked_add(len)
                .is_some_and(|end| end <= WINDOW_LEN.into())
            && !self.textures.values().any(overlaps);
        // SAFETY: la bibliothèque garde `size` octets à cette adresse jusqu'à `unmap`,
        // qui ne vient qu'après `hide`.
        if !fits || unsafe { window.show(offset, address, len) }.is_err() {
            self.virgl().unmap(id);
            return Err(ERROR_INVALID_PARAMETER);
        }
        let texture = self.textures.get_mut(&id).expect("trouvée plus haut");
        texture.shown = Some(offset);
        Ok(info)
    }

    fn hide(&mut self, id: u32) -> Result<(), u32> {
        let texture = self.textures.get_mut(&id).ok_or(ERROR_INVALID_RESOURCE)?;

        if let (Some(offset), Some(window)) = (texture.shown.take(), &self.window) {
            if let Err(error) = window.hide(offset) {
                // L'invité garderait l'accès à de la mémoire libérée.
                eprintln!("Accélération 3D : {error}");
                std::process::abort();
            }

            self.virgl().unmap(id);
        }
        Ok(())
    }

    /// À faire avant que la bibliothèque ne libère tout.
    fn hide_all(&mut self) {
        let shown = self.textures.iter().filter(|(_, t)| t.shown.is_some());
        for id in shown.map(|(&id, _)| id).collect::<Vec<_>>() {
            let _ = self.hide(id);
        }
    }

    fn destroy(&mut self, id: u32) -> Result<(), u32> {
        self.hide(id)?;
        self.detach(id)?;
        self.virgl().destroy_resource(id);
        self.textures.remove(&id);
        self.flat.scanout.take_if(|scanout| scanout.resource == id);
        Ok(())
    }

    fn attach(&mut self, memory: &GuestMemoryMmap, body: &[u8]) -> Result<(), u32> {
        let id = word(body, 0);
        self.detach(id)?;
        let entries = body.get(8..).unwrap_or_default();
        let mut backing = self.backing(memory, entries, word(body, 4))?;
        if backing.is_empty() {
            return Ok(());
        }
        check(self.virgl().attach(id, &mut backing))?;
        let texture = self.textures.get_mut(&id).expect("trouvée par `detach`");
        texture.backing = backing;
        Ok(())
    }

    /// Retrouve dans ce programme des morceaux de la mémoire de l'invité.
    fn backing(
        &self,
        memory: &GuestMemoryMmap,
        entries: &[u8],
        count: u32,
    ) -> Result<Box<[IoVec]>, u32> {
        let count = count as usize;
        let entries = entries.as_chunks::<16>().0;
        let entries = entries.get(..count).ok_or(ERROR_INVALID_PARAMETER)?;
        let used: usize = self.textures.values().map(|t| t.backing.len()).sum();
        if used + count > MAX_SEGMENTS {
            return Err(ERROR_OUT_OF_MEMORY);
        }
        let mut backing = Vec::with_capacity(count);
        for entry in entries {
            let len = word(entry, 8) as usize;
            // Un morceau hors de la RAM n'atteint jamais la bibliothèque.
            let slice = memory
                .get_slice(GuestAddress(long(entry, 0)), len)
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
            let base = slice.ptr_guard_mut().as_ptr().cast();
            backing.push(IoVec { base, len });
        }
        Ok(backing.into_boxed_slice())
    }

    fn detach(&mut self, id: u32) -> Result<(), u32> {
        let texture = self.textures.get_mut(&id).ok_or(ERROR_INVALID_RESOURCE)?;
        let backing = std::mem::take(&mut texture.backing);
        if !backing.is_empty() {
            self.virgl().detach(id);
        }
        Ok(())
    }

    fn transfer(
        &self,
        upload: bool,
        context: u32,
        id: u32,
        area: VirglBox,
        offset: u64,
        layout: [u32; 3],
    ) -> Result<(), u32> {
        // La bibliothèque vérifie que la mémoire attachée suffit.
        let texture = self.textures.get(&id).ok_or(ERROR_INVALID_RESOURCE)?;
        if texture.backing.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let virgl = self.virgl();
        check(if upload {
            virgl.write(id, context, layout, area, offset)
        } else {
            virgl.read(id, context, layout, area, offset, None)
        })
    }

    fn create_context(&mut self, id: u32, body: &[u8]) -> Result<(), u32> {
        if id == 0 || self.contexts.contains_key(&id) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if self.contexts.len() >= MAX_CONTEXTS {
            return Err(ERROR_OUT_OF_MEMORY);
        }
        let name = body.get(8..72).unwrap_or_default();
        let len = (word(body, 0) as usize).min(name.len());
        // Zéro avec un noyau qui ne connaît pas ce choix.
        let capset = match word(body, 4) {
            capset if self.window.is_some() && capset != 0 => capset,
            _ => VIRGL2,
        };
        if !self.capsets().contains(&capset) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        check(self.virgl().create_context(id, capset, &name[..len]))?;
        self.contexts.insert(id, capset);
        Ok(())
    }

    fn destroy_context(&mut self, id: u32) {
        if self.contexts.remove(&id).is_none() {
            return;
        }
        self.virgl().destroy_context(id);
        // Plus personne n'annoncera ses barrières : les requêtes sont à rendre.
        self.waiting.retain(|_, context| *context != id);
        if let Some(notifier) = self.flat.shared.notifier.get() {
            notifier.progress();
        }
    }

    /// Barrière d'une file d'un contexte Vulkan.
    fn ring_fence(&mut self, request: &[u8]) -> Option<u64> {
        let context = word(request, 16);
        let ring = word(request, 20) & 0xFF;
        let is_vulkan = self.contexts.get(&context) == Some(&VENUS);
        if word(request, 4) & FLAG_RING == 0 || !is_vulkan || ring >= MAX_RINGS {
            return None;
        }
        self.issued += 1;
        let ticket = self.issued | VULKAN_TICKET;
        self.waiting.insert(ticket, context);
        if !self.virgl().context_fence(context, ring, ticket) {
            self.waiting.remove(&ticket);
            return None;
        }
        Some(ticket)
    }

    fn link(&self, context: u32, id: u32, attach: bool) -> Result<(), u32> {
        if !self.contexts.contains_key(&context) || !self.textures.contains_key(&id) {
            return Err(ERROR_INVALID_RESOURCE);
        }
        self.virgl().link(context, id, attach);
        Ok(())
    }

    fn submit(&self, context: u32, body: &[u8]) -> Result<(), u32> {
        let len = word(body, 0) as usize;
        let commands = body.get(8..).and_then(|body| body.get(..len));
        let commands = commands.filter(|_| self.contexts.contains_key(&context));
        let (commands, _) = commands.ok_or(ERROR_INVALID_PARAMETER)?.as_chunks::<4>();
        // La bibliothèque exige des mots de 32 bits alignés.
        let mut commands: Vec<u32> = commands.iter().map(|c| u32::from_le_bytes(*c)).collect();
        check(self.virgl().submit(context, &mut commands))
    }

    fn set_scanout(&mut self, rect: Rect, scanout: u32, id: u32) -> Result<(), u32> {
        if scanout != 0 {
            return Err(ERROR_INVALID_SCANOUT);
        }
        if id == 0 {
            self.finish_frames(u64::MAX);
            self.flat.scanout = None;
            self.flat.screen.blank();
            return Ok(());
        }
        let texture = self.textures.get(&id).ok_or(ERROR_INVALID_RESOURCE)?;
        let whole = Rect {
            width: texture.width,
            height: texture.height,
            ..Rect::default()
        };
        let len = u64::from(rect.width) * u64::from(rect.height) * PIXEL;
        if len == 0 || len > MAX_IMAGE_LEN as u64 || rect.intersect(whole) != rect {
            return Err(ERROR_INVALID_PARAMETER);
        }
        self.flat.scanout = Some(Scanout {
            resource: id,
            rect,
            is_new: true,
        });
        Ok(())
    }

    fn flush(&mut self, changed: Rect, id: u32) -> Result<(), u32> {
        let texture = self.textures.get(&id).ok_or(ERROR_INVALID_RESOURCE)?;
        let height = texture.height;
        let Some(scanout) = self.flat.scanout.as_mut().filter(|s| s.resource == id) else {
            return Ok(()); // image pas affichée
        };
        let shown = scanout.rect;
        let is_new = std::mem::take(&mut scanout.is_new);
        let part = if is_new {
            shown
        } else {
            changed.intersect(shown)
        };
        if part.width == 0 || part.height == 0 {
            return Ok(());
        }
        if self.frames.len() >= MAX_FRAMES {
            self.finish_frames(self.frames[0].ticket);
        }
        let Host { reader, virgl } = self.host.as_mut().expect("créé par `begin`");
        let transfer = reader
            .as_mut()
            .and_then(|reader| reader.start(virgl, id, height, part));
        if let Some(transfer) = transfer {
            self.ticket = self.fence();
            self.frames.push_back(Frame {
                ticket: self.issued,
                transfer,
                shown,
                part,
            });
            return Ok(());
        }
        // Une image que la carte ne sait pas copier seule : on attend.
        self.finish_frames(u64::MAX);
        let pixels = self.read_now(id, part)?;
        draw(&self.flat.screen, shown, part, &pixels, false);
        Ok(())
    }

    /// Lit une image en attendant la carte ; rend toujours bleu, vert puis rouge.
    fn read_now(&self, id: u32, part: Rect) -> Result<Vec<u8>, u32> {
        let row = part.width * PIXEL as u32;
        let mut pixels = vec![0; row as usize * part.height as usize];
        let (layout, area) = ([0, row, 0], VirglBox::flat(part));
        check(self.virgl().read(id, 0, layout, area, 0, Some(&mut pixels)))?;
        let format = self.textures.get(&id).map(|texture| texture.format);
        if format.is_some_and(|format| RED_FIRST.contains(&format)) {
            for pixel in pixels.as_chunks_mut::<{ PIXEL as usize }>().0 {
                pixel.swap(0, 2);
            }
        }
        Ok(pixels)
    }

    /// Demande à la carte de signaler qu'elle a tout exécuté jusqu'ici.
    fn fence(&mut self) -> Option<u64> {
        let next = self.issued + 1;
        if !self.virgl().fence(next) {
            return None;
        }
        self.issued = next;
        Some(next)
    }

    /// Affiche les images copiées avant cette barrière.
    fn finish_frames(&mut self, reached: u64) {
        while let Some(frame) = self.frames.pop_front_if(|frame| frame.ticket <= reached) {
            let host = self.host.as_mut().expect("créé par `begin`");
            let reader = host.reader.as_mut().expect("a lancé cette copie");
            let screen = &self.flat.screen;
            reader.finish(frame.transfer, |pixels, bottom_first| {
                draw(screen, frame.shown, frame.part, pixels, bottom_first);
            });
        }
    }

    fn cursor(&mut self, request: &[u8]) {
        let body = request.get(HEADER_LEN..).unwrap_or_default();
        let kind = word(request, 0);
        if kind == UPDATE_CURSOR {
            let id = word(body, 16);
            let whole = Rect {
                width: CURSOR_SIZE as u32,
                height: CURSOR_SIZE as u32,
                ..Rect::default()
            };
            let texture = self.textures.get(&id);
            let fits = texture.is_some_and(|t| (t.width, t.height) == (whole.width, whole.height));
            let pixels = fits.then(|| self.read_now(id, whole).ok()).flatten();
            self.flat.screen.set_cursor(pixels.as_deref());
        }
        if kind == UPDATE_CURSOR || kind == MOVE_CURSOR {
            self.flat.screen.move_cursor(word(body, 4), word(body, 8));
        }
    }
}

/// Recopie les lignes de `part`, exprimée dans l'image dont `shown` est affichée.
fn draw(screen: &LiveScreen, shown: Rect, part: Rect, pixels: &[u8], bottom_first: bool) {
    let row = part.width as usize * PIXEL as usize;
    let stride = shown.width as usize * PIXEL as usize;
    let left = (part.x - shown.x) as usize * PIXEL as usize;
    let top = (part.y - shown.y) as usize;
    let copy = || {
        for (index, line) in pixels.chunks_exact(row).enumerate() {
            let index = if bottom_first {
                part.height as usize - 1 - index
            } else {
                index
            };
            if let Some(target) = screen.pixels((top + index) * stride + left, row) {
                target.copy_from(line);
            }
        }
    };
    if (shown.width, shown.height) == screen.size() {
        copy();
        screen.mark_drawn();
    } else {
        screen.replace((shown.width, shown.height), copy);
    }
}

fn check(result: i32) -> Result<(), u32> {
    match result {
        0 => Ok(()),
        _ => Err(ERROR_UNSPECIFIED),
    }
}

fn long(bytes: &[u8], at: usize) -> u64 {
    u64::from(word(bytes, at)) | u64::from(word(bytes, at + 4)) << 32
}

fn words<const N: usize>(body: &[u8]) -> [u32; N] {
    std::array::from_fn(|index| word(body, index * 4))
}

impl VirtioDevice for Gpu3d {
    const DEVICE_TYPE: u16 = Gpu::DEVICE_TYPE;
    const PCI_CLASS: u32 = Gpu::PCI_CLASS;
    const QUEUE_COUNT: usize = Gpu::QUEUE_COUNT;

    fn features(&self) -> u64 {
        match self.window {
            Some(_) => FEATURE_VIRGL | FEATURE_BLOB | FEATURE_CONTEXT_INIT,
            None => FEATURE_VIRGL,
        }
    }

    fn config(&self) -> Vec<u8> {
        // Comme sans 3D, avec le nombre de jeux de capacités.
        [0, 0, 1, self.capsets().len() as u32]
            .map(u32::to_le_bytes)
            .concat()
    }

    fn config_selector(&self) -> Option<ConfigSelector> {
        self.flat.config_selector()
    }

    fn describe(&self, pci: &mut PciConfig) {
        const VENDOR_CAPABILITY: u8 = 0x09;
        const SHARED_MEMORY: u8 = 8;
        const HOST_VISIBLE: u8 = 1;

        self.flat.describe(pci);
        if let Some(window) = &self.window {
            pci.add_ram(WINDOW_BAR, window.clone(), WINDOW_LEN, self.place.clone());
            let bar = WINDOW_BAR as u8;
            let mut body = vec![24, SHARED_MEMORY, bar, HOST_VISIBLE, 0, 0];
            // Début et taille, puis leurs moitiés hautes.
            for value in [0, WINDOW_LEN, 0, 0] {
                body.extend(value.to_le_bytes());
            }
            pci.add_capability(VENDOR_CAPABILITY, &body);
        }
    }

    fn start(&mut self, notifier: Notifier) -> io::Result<()> {
        self.flat.start(notifier)
    }

    fn begin(&mut self) -> io::Result<()> {
        let virgl = Virgl::load(&self.options, Arc::clone(&self.flat.shared))?;
        let reader = Reader::new(&virgl);
        self.host = Some(Host { reader, virgl });
        Ok(())
    }

    fn reset(&mut self) {
        self.finish_frames(u64::MAX);
        self.hide_all();
        let host = self.host.as_mut().expect("créé par `begin`");
        host.reader = None;
        host.virgl.reset();
        host.reader = Reader::new(&host.virgl);
        self.waiting.clear();
        self.contexts.clear();
        self.textures.clear();
        self.flat.reset();
    }

    fn handle(&mut self, queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32 {
        let request = chain.read(memory, MAX_REQUEST);
        if queue != CONTROL {
            self.cursor(&request);
            return 0;
        }
        let (kind, body) = self.control(memory, &request);
        let mut response = vec![0; HEADER_LEN];
        response[..4].copy_from_slice(&kind.to_le_bytes());
        if request.len() >= HEADER_LEN && word(&request, 4) & FLAG_FENCE != 0 {
            response[4..HEADER_LEN].copy_from_slice(&request[4..HEADER_LEN]);
            let ticket = self.ticket.or_else(|| self.ring_fence(&request));
            self.ticket = ticket.or_else(|| self.fence());
        }
        response.extend(body);
        chain.write(memory, &response)
    }

    fn take_ticket(&mut self) -> Option<u64> {
        self.ticket.take()
    }

    fn advance(&mut self) {
        self.reached = self.virgl().last_fence();
        self.finish_frames(self.reached);
        for ticket in self.virgl().take_finished() {
            self.waiting.remove(&ticket);
        }
    }

    fn is_done(&self, ticket: u64) -> bool {
        if ticket & VULKAN_TICKET != 0 {
            !self.waiting.contains_key(&ticket)
        } else {
            ticket <= self.reached
        }
    }
}

impl Drop for Gpu3d {
    fn drop(&mut self) {
        self.hide_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use vm_memory::Bytes;
    use vmm_hypervisor::MovableRam;

    use super::super::super::queue::tests::Driver;
    use super::*;
    use crate::display::BootScreen;
    use crate::pci::tests::FakeRam;
    use crate::screen::revision;

    #[test]
    fn video_memory_is_estimated_without_overflow() {
        let cost = |target, width, height, layers| {
            CreateArgs([1, target, 1, 0, width, height, 1, layers, 0, 0, 0]).cost()
        };
        assert_eq!(cost(BUFFER, 4096, 1, 1), 4096);
        assert_eq!(cost(TEXTURE_2D, 1920, 1080, 0), 1920 * 1080 * 4);
        assert!(cost(TEXTURE_2D, u32::MAX, u32::MAX, u32::MAX) > MAX_VIDEO_MEMORY);
    }

    #[test]
    fn part_of_the_image_is_drawn_in_either_direction() {
        let screen = LiveScreen::new(true).unwrap();
        let area = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let shown = area(10, 20, 2, 3);
        draw(&screen, shown, shown, &[1; 24], false);
        let part = area(11, 21, 1, 2);
        let now = || revision(|_, offset, target| screen.fetch(offset, target));
        let before = now();
        draw(&screen, shown, part, &[2, 2, 2, 2, 3, 3, 3, 3], true);
        assert_ne!(now(), before, "l'interface doit relire l'image");
        let mut pixels = [0; 24];
        screen.pixels(0, 24).unwrap().copy_to(&mut pixels);
        let firsts: Vec<u8> = pixels.iter().step_by(4).copied().collect();
        assert_eq!(firsts, [1, 1, 1, 3, 1, 2]);
    }

    struct Bench {
        driver: Driver,
        gpu: Gpu3d,
    }

    const REQUEST: u64 = 0x1_0000;
    const RESPONSE: u64 = 0x2_0000;
    const PIXELS: u64 = 0x3_0000;

    impl Bench {
        /// Renvoie le type de la réponse, une fois le travail fait par la carte.
        fn ask(&mut self, kind: u32, context: u32, body: &[u32]) -> u32 {
            let response = self.send(kind, context, body);
            let ticket = self.gpu.take_ticket().expect("barrière");
            let start = Instant::now();
            self.gpu.advance();
            while !self.gpu.is_done(ticket) {
                assert!(start.elapsed() < Duration::from_secs(5), "carte muette");
                std::thread::yield_now();
                self.gpu.advance();
            }
            response
        }

        /// Renvoie le type de la réponse, sans attendre la carte.
        fn send(&mut self, kind: u32, context: u32, body: &[u32]) -> u32 {
            let header = [kind, FLAG_FENCE, 42, 0, context, 0];
            let words = header.iter().chain(body);
            let request: Vec<u8> = words.flat_map(|word| word.to_le_bytes()).collect();
            let memory = &self.driver.memory;
            memory.write_slice(&request, GuestAddress(REQUEST)).unwrap();
            let segments = [
                (REQUEST, request.len() as u32, false),
                (RESPONSE, 0x1000, true),
            ];
            self.driver.submit(&segments);
            let memory = &self.driver.memory;
            let chain = self.driver.queue.pop(memory).unwrap().unwrap();
            assert!(self.gpu.handle(CONTROL, memory, &chain) >= HEADER_LEN as u32);
            memory.read_obj(GuestAddress(RESPONSE)).unwrap()
        }

        /// Vrai si la carte sait copier cette image sans qu'on l'attende.
        fn copies_alone(&mut self, id: u32) -> bool {
            let Host { reader, virgl } = self.gpu.host.as_mut().unwrap();
            let part = Rect {
                width: 4,
                height: 3,
                ..Rect::default()
            };
            let reader = reader.as_mut().unwrap();
            let transfer = reader.start(virgl, id, 3, part);
            transfer.map(|t| reader.finish(t, |_, _| {})).is_some()
        }

        fn shown(&self, len: usize) -> Vec<u8> {
            let mut pixels = vec![0; len];
            let screen = &self.gpu.flat.screen;
            screen.pixels(0, len).unwrap().copy_to(&mut pixels);
            pixels
        }
    }

    /// Ressources de Windows ouvertes par ce programme.
    fn handles() -> u32 {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let mut count = 0;
        // SAFETY: adresse d'un nombre.
        let done = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
        assert_ne!(done, 0);
        count
    }

    /// Retient les morceaux montrés à l'invité.
    #[derive(Default)]
    struct FakeWindow(Mutex<Vec<(u64, u64)>>);

    impl MovableRam for FakeWindow {
        fn place(&self, _: Option<u64>) -> vmm_hypervisor::Result<()> {
            Ok(())
        }
    }

    impl CardWindow for FakeWindow {
        unsafe fn show(&self, offset: u64, _: *mut u8, len: u64) -> vmm_hypervisor::Result<()> {
            self.0.lock().unwrap().push((offset, len));
            Ok(())
        }

        fn hide(&self, offset: u64) -> vmm_hypervisor::Result<()> {
            self.0.lock().unwrap().retain(|part| part.0 != offset);
            Ok(())
        }
    }

    /// À lancer seul : la bibliothèque n'existe qu'une fois par programme.
    #[test]
    #[ignore = "nécessite une carte graphique avec OpenGL et Vulkan"]
    fn vulkan_memory_is_shown_only_where_it_fits() {
        const HOST: u32 = 2;
        const MAPPABLE: u32 = 1;
        const END: u32 = WINDOW_LEN;

        let window = Arc::new(FakeWindow::default());
        let shown = || window.0.lock().unwrap().clone();
        let boot = BootScreen {
            image: Arc::new(FakeRam::default()),
            window: 0..0,
            width: 1280,
            height: 720,
        };
        let (flat, _size) = Gpu::new(boot, LiveScreen::new(true).unwrap());
        let options = Acceleration {
            libraries: concat!(env!("CARGO_MANIFEST_DIR"), "/../../3d").into(),
            nvidia: std::env::var_os("KERNOS_NVIDIA").is_some(),
            vulkan: true,
        };
        let place = Some((window.clone() as Arc<dyn CardWindow>, 0..0));
        let mut gpu = Gpu3d::new(flat, options, place);
        gpu.begin().unwrap();
        let driver = Driver::new();
        let mut bench = Bench { driver, gpu };

        for _ in 0..2 {
            let blob = |id, len| [id, HOST, MAPPABLE, 0, 0, 0, len, 0];
            let without_context = bench.ask(RESOURCE_CREATE_BLOB, 1, &blob(5, 8192));
            assert_ne!(without_context, OK);
            assert_ne!(bench.ask(CTX_CREATE, 1, &[0, 3]), OK, "capacité inconnue");
            assert_eq!(bench.ask(CTX_CREATE, 1, &[0, VENUS]), OK);
            for bad in [
                blob(0, 8192),
                blob(5, 0),
                [5, HOST, MAPPABLE, 0, 0, 0, 0, u32::MAX],
                [5, HOST, MAPPABLE, 1, 0, 0, 8192, 0],
                [5, 9, MAPPABLE, 0, 0, 0, 8192, 0],
            ] {
                assert_ne!(bench.ask(RESOURCE_CREATE_BLOB, 1, &bad), OK, "{bad:?}");
            }
            assert_eq!(bench.ask(RESOURCE_CREATE_BLOB, 1, &blob(5, 8192)), OK);
            assert_eq!(bench.ask(RESOURCE_CREATE_BLOB, 1, &blob(6, 8192)), OK);
            assert_ne!(bench.ask(RESOURCE_CREATE_BLOB, 1, &blob(5, 8192)), OK);

            for bad in [
                [9, 0, 0, 0],
                [5, 0, 1, 0],
                [5, 0, END, 0],
                [5, 0, END - 4096, 0],
                [5, 0, !4095, u32::MAX],
            ] {
                let answer = bench.ask(RESOURCE_MAP_BLOB, 0, &bad);
                assert_ne!(answer, OK_MAP_INFO, "{bad:?}");
            }
            assert_eq!(shown(), []);
            let mut map = |id, offset| bench.ask(RESOURCE_MAP_BLOB, 0, &[id, 0, offset, 0]);
            assert_eq!(map(5, END - 8192), OK_MAP_INFO);
            assert_ne!(map(5, 0), OK_MAP_INFO, "déjà montrée");
            assert_ne!(map(6, END - 4096), OK_MAP_INFO, "recouvre l'autre");
            assert_eq!(map(6, 4096), OK_MAP_INFO);
            assert_eq!(shown(), [(u64::from(END) - 8192, 8192), (4096, 8192)]);

            // Détruite sans avoir été retirée, elle ne reste pas visible.
            assert_eq!(bench.ask(RESOURCE_UNREF, 0, &[5]), OK);
            assert_eq!(shown(), [(4096, 8192)]);
            assert_eq!(bench.ask(CTX_DESTROY, 1, &[]), OK);
            assert_eq!(bench.ask(RESOURCE_UNMAP_BLOB, 0, &[6]), OK);
            assert_eq!(shown(), []);
            assert_ne!(bench.ask(RESOURCE_UNMAP_BLOB, 0, &[9]), OK);
            let again = bench.ask(RESOURCE_MAP_BLOB, 0, &[6, 0, 0, 0]);
            assert_eq!(again, OK_MAP_INFO);

            // Commandes absurdes : le contexte est perdu, pas la carte.
            assert_eq!(bench.ask(CTX_CREATE, 1, &[0, VENUS]), OK);
            for word in [0, 1, 77, u32::MAX] {
                let junk = [32, 0, word, word, word, word, 0, 1, word, 0];
                bench.ask(SUBMIT_3D, 1, &junk);
            }
            bench.gpu.reset();
            assert_eq!(shown(), []);
        }
        let again = [5, HOST, MAPPABLE, 0, 0, 0, 8192, 0];
        assert_eq!(bench.ask(CTX_CREATE, 1, &[0, VENUS]), OK);
        assert_eq!(bench.ask(RESOURCE_CREATE_BLOB, 1, &again), OK);
        let map = bench.ask(RESOURCE_MAP_BLOB, 0, &[5, 0, 0, 0]);
        assert_eq!(map, OK_MAP_INFO);
        drop(bench);
        assert_eq!(shown(), []);
    }

    /// Un seul test : la bibliothèque n'existe qu'une fois par programme.
    #[test]
    #[ignore = "nécessite une carte graphique avec OpenGL"]
    fn host_draws_and_refuses_hostile_commands() {
        let boot = BootScreen {
            image: Arc::new(FakeRam::default()),
            window: 0..0,
            width: 1280,
            height: 720,
        };
        let (flat, _size) = Gpu::new(boot, LiveScreen::new(true).unwrap());
        let options = Acceleration {
            libraries: concat!(env!("CARGO_MANIFEST_DIR"), "/../../3d").into(),
            nvidia: std::env::var_os("KERNOS_NVIDIA").is_some(),
            vulkan: std::env::var_os("KERNOS_VULKAN").is_some(),
        };
        let mut gpu = Gpu3d::new(flat, options, None);
        gpu.begin().unwrap();
        let driver = Driver::new();
        let mut bench = Bench { driver, gpu };

        // Une image de l'invité arrive à l'écran, dans le bon sens.
        let bytes: Vec<u8> = (0..4 * 3 * 4).collect();
        let memory = &bench.driver.memory;
        memory.write_slice(&bytes, GuestAddress(PIXELS)).unwrap();
        let backing = [5, 1, PIXELS as u32, 0, 48, 0];
        assert_eq!(bench.ask(RESOURCE_CREATE_2D, 0, &[5, 1, 4, 3]), OK);
        assert_eq!(bench.ask(RESOURCE_ATTACH_BACKING, 0, &backing), OK);
        let whole = [0, 0, 4, 3, 0, 0, 5, 0];
        assert_eq!(bench.ask(TRANSFER_TO_HOST_2D, 0, &whole), OK);
        assert_eq!(bench.ask(SET_SCANOUT, 0, &[0, 0, 4, 3, 0, 5]), OK);
        assert!(bench.gpu.host.as_ref().unwrap().reader.is_some());
        assert_eq!(bench.ask(RESOURCE_FLUSH, 0, &[0, 0, 4, 3, 5, 0]), OK);
        assert_eq!(bench.shown(48), bytes);
        let part = Rect {
            x: 1,
            y: 1,
            width: 2,
            height: 1,
        };
        assert_eq!(bench.gpu.read_now(5, part).unwrap(), bytes[20..28]);
        // Une partie seulement change.
        let memory = &bench.driver.memory;
        memory
            .write_slice(&[200; 48], GuestAddress(PIXELS))
            .unwrap();
        assert_eq!(bench.ask(TRANSFER_TO_HOST_2D, 0, &whole), OK);
        assert_eq!(bench.ask(RESOURCE_FLUSH, 0, &[1, 2, 2, 9, 5, 0]), OK);
        let mut expected = bytes;
        expected[36..44].fill(200);
        assert_eq!(bench.shown(48), expected);

        // Numéros, tailles et adresses impossibles.
        for bad in [
            [0, 1, 8, 8],
            [5, 1, 8, 8],
            [6, 9999, 8, 8],
            [6, 1, u32::MAX, u32::MAX],
        ] {
            assert_ne!(bench.ask(RESOURCE_CREATE_2D, 0, &bad), OK, "{bad:?}");
        }
        for bad in [
            [5, 1, 0, 0xFFFF, 48, 0],
            [5, 1, 0, 0, u32::MAX, 0],
            [5, u32::MAX, 0, 0, 48, 0],
            [9, 1, 0, 0, 48, 0],
        ] {
            assert_ne!(bench.ask(RESOURCE_ATTACH_BACKING, 0, &bad), OK, "{bad:?}");
        }
        // La mémoire est maintenant détachée, puis trop petite.
        assert_ne!(bench.ask(TRANSFER_TO_HOST_2D, 0, &whole), OK);
        let small = [5, 1, PIXELS as u32, 0, 16, 0];
        assert_eq!(bench.ask(RESOURCE_ATTACH_BACKING, 0, &small), OK);
        assert_ne!(bench.ask(TRANSFER_TO_HOST_2D, 0, &whole), OK);
        for bad in [[9, 9, 9, 9, 0, 0, 5, 0], [0, 0, 4, 3, u32::MAX, 9, 5, 0]] {
            assert_ne!(bench.ask(TRANSFER_TO_HOST_2D, 0, &bad), OK, "{bad:?}");
        }
        assert_ne!(bench.ask(SET_SCANOUT, 0, &[1, 0, 4, 3, 0, 5]), OK);
        assert_ne!(bench.ask(GET_CAPSET_INFO, 0, &[7, 0]), OK);
        assert_ne!(bench.ask(GET_CAPSET, 0, &[7, 0]), OK);
        assert_ne!(bench.ask(0xFFFF, 0, &[]), OK);

        // Contextes inconnus, en double, puis commandes absurdes.
        assert_ne!(bench.ask(SUBMIT_3D, 1, &[4, 0, 0]), OK);
        assert_ne!(bench.ask(CTX_ATTACH_RESOURCE, 1, &[5, 0]), OK);
        assert_eq!(bench.ask(CTX_CREATE, 1, &[u32::MAX, 0]), OK);
        assert_ne!(bench.ask(CTX_CREATE, 1, &[0, 0]), OK);
        assert_eq!(bench.ask(CTX_ATTACH_RESOURCE, 1, &[5, 0]), OK);
        assert_ne!(bench.ask(SUBMIT_3D, 1, &[64, 0, 0]), OK, "tronquée");
        let mut random = 1u32;
        for _ in 0..2000 {
            let mut next = || {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                random
            };
            // Commande, objet et longueur, dans leurs plages habituelles.
            let len = next() % 24;
            let mut body = vec![
                (len + 1) * 4,
                0,
                (next() % 64) | ((next() % 12) << 8) | (len << 16),
            ];
            body.extend((0..len).map(|_| match next() % 4 {
                0 => next(),
                1 => 5,
                _ => next() % 64,
            }));
            bench.ask(SUBMIT_3D, 1, &body);
            // Une erreur condamne le contexte ; on en reprend un neuf.
            bench.ask(CTX_DESTROY, 1, &[]);
            assert_eq!(bench.ask(CTX_CREATE, 1, &[0, 0]), OK);
            assert_eq!(bench.ask(CTX_ATTACH_RESOURCE, 1, &[5, 0]), OK);
        }

        // Après tout cela, la carte marche encore, comme après une remise à zéro.
        for _ in 0..2 {
            bench.gpu.reset();
            assert_eq!(bench.ask(RESOURCE_CREATE_2D, 0, &[5, 1, 4, 3]), OK);
            assert_eq!(bench.ask(RESOURCE_ATTACH_BACKING, 0, &backing), OK);
            assert_eq!(bench.ask(TRANSFER_TO_HOST_2D, 0, &whole), OK);
            assert_eq!(bench.ask(SET_SCANOUT, 0, &[0, 0, 4, 3, 0, 5]), OK);
            assert!(bench.copies_alone(5), "copie lente après une remise à zéro");
            assert_eq!(bench.ask(RESOURCE_FLUSH, 0, &[0, 0, 4, 3, 5, 0]), OK);
            assert_eq!(bench.shown(48), [200; 48]);
        }

        // Android met le rouge d'abord : les couleurs restent les bonnes, même quand la
        // carte ne copie pas seule.
        let bytes: Vec<u8> = (0..4 * 3).flat_map(|n| [n, 100 + n, 200 + n, 0]).collect();
        let memory = &bench.driver.memory;
        memory.write_slice(&bytes, GuestAddress(PIXELS)).unwrap();
        let swapped: Vec<u8> = (0..4 * 3).flat_map(|n| [200 + n, 100 + n, n]).collect();
        let colors = |pixels: &[u8]| -> Vec<u8> {
            let pixels = pixels.chunks(4);
            pixels.flat_map(|pixel| pixel[..3].to_vec()).collect()
        };
        for (id, format) in [(40, 67), (41, 134)] {
            let backing = [id, 1, PIXELS as u32, 0, 48, 0];
            assert_eq!(bench.ask(RESOURCE_CREATE_2D, 0, &[id, format, 4, 3]), OK);
            assert_eq!(bench.ask(RESOURCE_ATTACH_BACKING, 0, &backing), OK);
            let whole = [0, 0, 4, 3, 0, 0, id, 0];
            assert_eq!(bench.ask(TRANSFER_TO_HOST_2D, 0, &whole), OK);
            assert_eq!(bench.ask(SET_SCANOUT, 0, &[0, 0, 4, 3, 0, id]), OK);
            assert!(bench.copies_alone(id));
            assert_eq!(bench.ask(RESOURCE_FLUSH, 0, &[0, 0, 4, 3, id, 0]), OK);
            assert_eq!(colors(&bench.shown(48)), swapped, "format {format}");
            let area = Rect {
                width: 4,
                height: 3,
                ..Rect::default()
            };
            let slow = bench.gpu.read_now(id, area).unwrap();
            assert_eq!(colors(&slow), swapped, "format {format}, copie lente");
        }
        assert_eq!(bench.ask(SET_SCANOUT, 0, &[0, 0, 4, 3, 0, 5]), OK);

        // Un programme continue de dessiner chez lui quand d'autres démarrent et se
        // ferment, même quand les demandes s'enchaînent.
        const SURFACE: u32 = 1 | 8 << 8 | 5 << 16;
        const SET_FRAMEBUFFER: u32 = 5 | 3 << 16;
        const CLEAR: u32 = 7 | 8 << 16;
        const ONE: u32 = 1f32.to_bits();
        assert_eq!(bench.ask(CTX_CREATE, 1, &[0, 0]), OK);
        assert_eq!(bench.ask(CTX_ATTACH_RESOURCE, 1, &[5, 0]), OK);
        let surface = [24, 0, SURFACE, 1, 5, 1, 0, 0];
        assert_eq!(bench.send(SUBMIT_3D, 1, &surface), OK);
        assert_eq!(bench.send(CTX_CREATE, 2, &[0, 0]), OK);
        let target = [16, 0, SET_FRAMEBUFFER, 1, 0, 1];
        assert_eq!(bench.send(SUBMIT_3D, 1, &target), OK);
        assert_eq!(bench.send(CTX_DESTROY, 2, &[]), OK);
        assert_eq!(bench.send(CTX_CREATE, 3, &[0, 0]), OK);
        let clear = [36, 0, CLEAR, 4, ONE, ONE, ONE, ONE, 0, 0, 0];
        assert_eq!(bench.send(SUBMIT_3D, 1, &clear), OK);
        assert_eq!(bench.ask(RESOURCE_FLUSH, 0, &[0, 0, 4, 3, 5, 0]), OK);
        assert_eq!(bench.shown(48), [255; 48]);

        // Une heure mesurée par la carte arrive dans la mémoire de l'invité.
        const QUERY: u32 = 1 | 9 << 8 | 4 << 16;
        const TIMESTAMP: u32 = 2;
        const END_QUERY: u32 = 20 | 1 << 16;
        const GET_RESULT: u32 = 21 | 2 << 16;
        const HOST_ONLY: u32 = 1 << 17;
        let buffer = [6, BUFFER, 64, HOST_ONLY, 16, 1, 1, 1, 0, 0, 0, 0];
        assert_eq!(bench.ask(RESOURCE_CREATE_3D, 0, &buffer), OK);
        let backing = [6, 1, PIXELS as u32, 0, 16, 0];
        assert_eq!(bench.ask(RESOURCE_ATTACH_BACKING, 0, &backing), OK);
        assert_eq!(bench.ask(CTX_ATTACH_RESOURCE, 1, &[6, 0]), OK);
        let mut commands = vec![QUERY, 9, TIMESTAMP, 0, 6];
        // De quoi occuper la carte jusqu'après la demande.
        for _ in 0..1500 {
            commands.extend(&clear[2..]);
        }
        commands.extend([END_QUERY, 9, GET_RESULT, 9, 0]);
        let mut request = vec![commands.len() as u32 * 4, 0];
        request.extend(commands);
        assert_eq!(bench.ask(SUBMIT_3D, 1, &request), OK);
        // Comme Linux, redemande tant que la mesure n'est pas là.
        let measured = (0..100).any(|_| {
            assert_eq!(bench.ask(CTX_ATTACH_RESOURCE, 1, &[6, 0]), OK);
            let memory = &bench.driver.memory;
            memory.read_obj::<u32>(GuestAddress(PIXELS)).unwrap() == 1
        });
        assert!(measured, "mesure jamais rendue");

        // Des milliers de barrières ne laissent rien derrière elles.
        let before = handles();
        for _ in 0..2000 {
            assert_eq!(bench.ask(SUBMIT_3D, 1, &clear), OK);
        }
        let after = handles();
        assert!(after < before + 200, "fuite : {before} puis {after}");
    }
}
