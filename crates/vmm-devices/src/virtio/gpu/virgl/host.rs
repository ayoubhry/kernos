//! Côté hôte : virglrenderer, chargé à la demande, et l'OpenGL du pilote.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::Graphics::Gdi::{GetDC, HDC};
use windows_sys::Win32::Graphics::OpenGL::{
    ChoosePixelFormat, HGLRC, PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_SUPPORT_OPENGL,
    PIXELFORMATDESCRIPTOR, SetPixelFormat, glFlush, glGetError, glGetString, glReadPixels,
    wglCreateContext, wglDeleteContext, wglGetCurrentContext, wglGetProcAddress, wglMakeCurrent,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_POPUP};

use super::super::Shared;
use super::{Acceleration, Blob, CreateArgs, FLAG_TOP_FIRST, IoVec, PIXEL, Rect, VirglBox};

/// Messages de la bibliothèque recopiés dans le journal ; l'invité peut en
/// provoquer autant qu'il veut.
const MAX_MESSAGES: u32 = 20;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[repr(C)]
struct ContextParams {
    version: c_int,
    shared: bool,
    major: c_int,
    minor: c_int,
    compat: c_int,
}

#[repr(C)]
struct Callbacks {
    version: c_int,
    write_fence: extern "C" fn(*mut c_void, u32),
    create_context: extern "C" fn(*mut c_void, c_int, *const ContextParams) -> *mut c_void,
    destroy_context: extern "C" fn(*mut c_void, *mut c_void),
    make_current: extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int,
    /// Fonctions facultatives des versions suivantes.
    get_drm_fd: *const c_void,
    write_context_fence: extern "C" fn(*mut c_void, u32, u32, u64),
    get_server_fd: *const c_void,
    get_egl_display: *const c_void,
}

/// `struct virgl_renderer_resource_create_blob_args`.
#[repr(C)]
struct BlobArgs {
    id: u32,
    context: u32,
    memory: u32,
    flags: u32,
    blob: u64,
    size: u64,
    parts: *const IoVec,
    count: u32,
}

// Options de `virgl_renderer_init` : Vulkan, dont les barrières sont annoncées par
// un autre thread. La bibliothèque appelle « serveur » les threads qu'il lui faut.
const THREAD_SYNC: c_int = 1 << 1;
const USE_VENUS: c_int = 1 << 6;
const ASYNC_FENCES: c_int = 1 << 8;
const USE_SERVER: c_int = 1 << 9;

type CreateContext = unsafe extern "system" fn(HDC, HGLRC, *const i32) -> HGLRC;

/// Accès à l'OpenGL du pilote, par une fenêtre invisible.
struct Winsys {
    device: HDC,
    create: CreateContext,
    /// Barrières de Vulkan franchies, pas encore relevées.
    finished: Mutex<Vec<u64>>,
    /// Retiré à l'arrêt : il mène à la VM, que cet état jamais libéré garderait en vie.
    progress: Mutex<Option<Arc<Shared>>>,
}

impl Winsys {
    fn open(nvidia: bool, progress: Arc<Shared>) -> io::Result<Self> {
        // SAFETY: fenêtre d'une classe du système, propre à ce thread ; le format
        // décrit est complet et le contexte provisoire est détruit.
        unsafe {
            if nvidia {
                // Chargée avant OpenGL, cette bibliothèque de NVIDIA fait choisir sa
                // carte sur un portable qui en a deux. Ailleurs, elle n'existe pas.
                let name = wide("nvapi64.dll");
                LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            }
            let window = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                16,
                16,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            let device = GetDC(window);
            let format = PIXELFORMATDESCRIPTOR {
                nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                cColorBits: 32,
                cDepthBits: 24,
                ..Default::default()
            };
            if SetPixelFormat(device, ChoosePixelFormat(device, &format), &format) == 0 {
                return Err(io::Error::last_os_error());
            }
            let first = wglCreateContext(device);
            if first.is_null() || wglMakeCurrent(device, first) == 0 {
                return Err(io::Error::last_os_error());
            }
            let create = extension(c"wglCreateContextAttribsARB");
            wglMakeCurrent(device, null_mut());
            wglDeleteContext(first);
            let missing = || io::Error::other("la carte graphique n'a pas OpenGL 3");
            Ok(Self {
                device,
                create: create.ok_or_else(missing)?,
                finished: Mutex::default(),
                progress: Mutex::new(Some(progress)),
            })
        }
    }

    /// Crée un contexte moderne, ou complet, qui partage ses images avec celui qui
    /// est actif si `shared` est vrai.
    fn create_context(&self, version: (c_int, c_int), complete: bool, shared: bool) -> HGLRC {
        let profile = if complete { 2 } else { 1 };
        // Version, profil, puis fin.
        let attributes = [0x2091, version.0, 0x2092, version.1, 0x9126, profile, 0];
        // SAFETY: fenêtre jamais détruite et attributs terminés par zéro.
        unsafe {
            let share = if shared {
                wglGetCurrentContext()
            } else {
                null_mut()
            };
            (self.create)(self.device, share, attributes.as_ptr())
        }
    }
}

/// Fonction du pilote, si le contexte actif la connaît.
///
/// # Safety
///
/// `F` doit être le type exact de cette fonction.
unsafe fn extension<F: Copy>(name: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: nom terminé par zéro ; le type est garanti par l'appelant.
    unsafe {
        let function = wglGetProcAddress(name.as_ptr().cast())?;
        Some(std::mem::transmute_copy(&function))
    }
}

/// # Safety
///
/// `cookie` doit être celui donné à la bibliothèque : un `Winsys` jamais libéré.
unsafe fn winsys<'a>(cookie: *mut c_void) -> &'a Winsys {
    // SAFETY: garanti par l'appelant.
    unsafe { &*cookie.cast() }
}

/// Les barrières de l'invité passent par [`Fences`] : celles de la bibliothèque
/// demandent, sous Windows, de l'interroger sans arrêt.
extern "C" fn write_fence(_: *mut c_void, _: u32) {}

/// Une barrière de Vulkan est franchie ; appelé par un thread de la bibliothèque.
extern "C" fn write_context_fence(cookie: *mut c_void, _: u32, _: u32, id: u64) {
    // SAFETY: la bibliothèque rend l'état qui lui a été donné, jamais libéré.
    let winsys = unsafe { winsys(cookie) };
    if let Ok(mut finished) = winsys.finished.lock() {
        finished.push(id);
    }
    let progress = winsys.progress.lock().ok().and_then(|p| p.clone());
    if let Some(notifier) = progress.as_ref().and_then(|p| p.notifier.get()) {
        notifier.progress();
    }
}

extern "C" fn create_context(
    cookie: *mut c_void,
    _: c_int,
    params: *const ContextParams,
) -> *mut c_void {
    // SAFETY: appelé par la bibliothèque, avec des paramètres valides.
    let (winsys, params) = unsafe { (winsys(cookie), &*params) };
    let version = (params.major, params.minor);
    winsys.create_context(version, params.compat != 0, params.shared)
}

extern "C" fn destroy_context(_: *mut c_void, context: *mut c_void) {
    // SAFETY: contexte créé par `create_context`.
    unsafe { wglDeleteContext(context) };
}

extern "C" fn make_current(cookie: *mut c_void, _: c_int, context: *mut c_void) -> c_int {
    // SAFETY: appelé par la bibliothèque, avec un contexte de `create_context` ou nul.
    let done = unsafe { wglMakeCurrent(winsys(cookie).device, context) };
    if done != 0 { 0 } else { -1 }
}

extern "C" fn log(level: c_int, message: *const c_char, _: *mut c_void) {
    const WARNING: c_int = 2;
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if level >= WARNING && COUNT.fetch_add(1, Ordering::Relaxed) < MAX_MESSAGES {
        // SAFETY: la bibliothèque donne une chaîne terminée par zéro.
        let message = unsafe { CStr::from_ptr(message) };
        eprintln!("Accélération 3D : {}", message.to_string_lossy().trim_end());
    }
}

struct Library(HMODULE);

impl Library {
    fn open(path: &Path) -> io::Result<Self> {
        let name = wide(&path.to_string_lossy());
        // SAFETY: chemin complet terminé par zéro ; ce dont la bibliothèque dépend est
        // cherché d'abord à côté d'elle.
        let module =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
        if module.is_null() {
            let error = io::Error::last_os_error();
            return Err(io::Error::other(format!("{} : {error}", path.display())));
        }
        Ok(Self(module))
    }

    /// # Safety
    ///
    /// `F` doit être le type exact de cette fonction.
    unsafe fn get<F: Copy>(&self, name: &CStr) -> io::Result<F> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        // SAFETY: module chargé, nom terminé par zéro ; le type est garanti par
        // l'appelant.
        unsafe {
            let function = GetProcAddress(self.0, name.as_ptr().cast())
                .ok_or_else(|| io::Error::other(format!("fonction {name:?} absente")))?;
            Ok(std::mem::transmute_copy(&function))
        }
    }
}

/// `struct virgl_renderer_resource_info`.
#[repr(C)]
#[derive(Default)]
struct ResourceInfo {
    handle: u32,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    flags: u32,
    texture: u32,
    stride: u32,
    fourcc: c_int,
    fd: c_int,
}

type ReadIov =
    unsafe extern "C" fn(u32, u32, u32, u32, u32, *const VirglBox, u64, *mut IoVec, c_int) -> c_int;
type WriteIov =
    unsafe extern "C" fn(u32, u32, c_int, u32, u32, *const VirglBox, u64, *mut IoVec, u32) -> c_int;

/// La bibliothèque, à n'utiliser que dans le thread qui l'a chargée. Elle n'existe
/// qu'une fois par programme : chaque VM a donc le sien.
pub struct Virgl {
    winsys: &'static Winsys,
    cleanup: unsafe extern "C" fn(*mut c_void),
    capset: unsafe extern "C" fn(u32, *mut u32, *mut u32),
    fill_caps: unsafe extern "C" fn(u32, u32, *mut c_void),
    resource_create: unsafe extern "C" fn(*const CreateArgs, *mut IoVec, u32) -> c_int,
    resource_unref: unsafe extern "C" fn(u32),
    resource_info: unsafe extern "C" fn(c_int, *mut ResourceInfo) -> c_int,
    context_create: unsafe extern "C" fn(u32, u32, u32, *const c_char) -> c_int,
    context_destroy: unsafe extern "C" fn(u32),
    submit: unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int,
    read: ReadIov,
    write: WriteIov,
    attach: unsafe extern "C" fn(c_int, *mut IoVec, c_int) -> c_int,
    detach: unsafe extern "C" fn(c_int, *mut *mut IoVec, *mut c_int),
    link: unsafe extern "C" fn(c_int, c_int),
    unlink: unsafe extern "C" fn(c_int, c_int),
    /// Absente avec Vulkan : un thread de la bibliothèque attendrait ces barrières en
    /// même temps que [`Fences`], ce que le pilote d'Intel ne supporte pas.
    create_fence: Option<unsafe extern "C" fn(c_int, u32) -> c_int>,
    context_fence: unsafe extern "C" fn(u32, u32, u32, u64) -> c_int,
    create_blob: unsafe extern "C" fn(*const BlobArgs) -> c_int,
    map: unsafe extern "C" fn(u32, *mut *mut c_void, *mut u64) -> c_int,
    unmap: unsafe extern "C" fn(u32) -> c_int,
    map_info: unsafe extern "C" fn(u32, *mut u32) -> c_int,
    poll: unsafe extern "C" fn(),
    reset: unsafe extern "C" fn(),
    use_main_context: unsafe extern "C" fn(),
    fences: Option<Fences>,
}

impl Virgl {
    pub fn load(options: &Acceleration, progress: Arc<Shared>) -> io::Result<Self> {
        let folder = std::path::absolute(&options.libraries)?;
        // Vulkan demande une version modifiée de la bibliothèque.
        let name = if options.vulkan {
            "libvirglrenderer-vulkan.dll"
        } else {
            "libvirglrenderer-1.dll"
        };
        let library = Library::open(&folder.join(name))?;
        let winsys: &Winsys = Box::leak(Box::new(Winsys::open(options.nvidia, progress.clone())?));
        let callbacks = Box::leak(Box::new(Callbacks {
            version: 3,
            write_fence,
            create_context,
            destroy_context,
            make_current,
            get_drm_fd: null(),
            write_context_fence,
            get_server_fd: null(),
            get_egl_display: null(),
        }));
        // SAFETY: signatures de `virglrenderer.h` 1.3 ; l'état et les fonctions de
        // rappel ne sont jamais libérés.
        unsafe {
            let set_log: unsafe extern "C" fn(
                extern "C" fn(c_int, *const c_char, *mut c_void),
                *mut c_void,
                *const c_void,
            ) = library.get(c"virgl_set_log_callback")?;
            set_log(log, null_mut(), null());
            let init: unsafe extern "C" fn(*mut c_void, c_int, *mut Callbacks) -> c_int =
                library.get(c"virgl_renderer_init")?;
            let mut this = Self {
                winsys,
                cleanup: library.get(c"virgl_renderer_cleanup")?,
                capset: library.get(c"virgl_renderer_get_cap_set")?,
                fill_caps: library.get(c"virgl_renderer_fill_caps")?,
                resource_create: library.get(c"virgl_renderer_resource_create")?,
                resource_unref: library.get(c"virgl_renderer_resource_unref")?,
                resource_info: library.get(c"virgl_renderer_resource_get_info")?,
                context_create: library.get(c"virgl_renderer_context_create_with_flags")?,
                context_destroy: library.get(c"virgl_renderer_context_destroy")?,
                submit: library.get(c"virgl_renderer_submit_cmd")?,
                read: library.get(c"virgl_renderer_transfer_read_iov")?,
                write: library.get(c"virgl_renderer_transfer_write_iov")?,
                attach: library.get(c"virgl_renderer_resource_attach_iov")?,
                detach: library.get(c"virgl_renderer_resource_detach_iov")?,
                link: library.get(c"virgl_renderer_ctx_attach_resource")?,
                unlink: library.get(c"virgl_renderer_ctx_detach_resource")?,
                create_fence: if options.vulkan {
                    None
                } else {
                    Some(library.get(c"virgl_renderer_create_fence")?)
                },
                context_fence: library.get(c"virgl_renderer_context_create_fence")?,
                create_blob: library.get(c"virgl_renderer_resource_create_blob")?,
                map: library.get(c"virgl_renderer_resource_map")?,
                unmap: library.get(c"virgl_renderer_resource_unmap")?,
                map_info: library.get(c"virgl_renderer_resource_get_map_info")?,
                poll: library.get(c"virgl_renderer_poll")?,
                reset: library.get(c"virgl_renderer_reset")?,
                use_main_context: library.get(c"virgl_renderer_force_ctx_0")?,
                fences: None,
            };
            let flags = if options.vulkan {
                THREAD_SYNC | USE_VENUS | ASYNC_FENCES | USE_SERVER
            } else {
                0
            };
            let result = init(this.cookie(), flags, callbacks);
            if result != 0 {
                let text = format!("virglrenderer refuse la carte graphique ({result})");
                return Err(io::Error::other(text));
            }
            (this.use_main_context)();
            let text = |name| match glGetString(name) {
                text if text.is_null() => "?".into(),
                text => CStr::from_ptr(text.cast()).to_string_lossy(),
            };
            // Nom de la carte, puis version.
            eprintln!(
                "Accélération 3D : {}, OpenGL {}",
                text(0x1F01),
                text(0x1F02)
            );
            this.fences = Some(Fences::new(winsys, progress, 0)?);
            (this.use_main_context)();
            Ok(this)
        }
    }

    fn cookie(&self) -> *mut c_void {
        (&raw const *self.winsys).cast_mut().cast()
    }

    /// Numéro de la dernière barrière franchie par la carte.
    pub fn last_fence(&self) -> u64 {
        // SAFETY: aucun pointeur. Donne à l'invité les mesures que la carte a finies.
        unsafe { (self.poll)() };
        // Sans elles, la carte est réputée avoir toujours fini.
        let fences = self.fences.as_ref();
        fences.map_or(u64::MAX, |fences| fences.reached.load(Ordering::Acquire))
    }

    /// Demande à la carte de signaler qu'elle a tout exécuté jusqu'ici, par
    /// [`super::super::Notifier::progress`]. Renvoie faux si elle refuse.
    pub fn fence(&self, id: u64) -> bool {
        // La bibliothèque ne rend les mesures finies (durées, pixels dessinés) que si
        // une de ses propres barrières vient d'être franchie. Avec Vulkan, elle les rend
        // toujours.
        if let Some(create_fence) = self.create_fence {
            // SAFETY: aucun pointeur ; son numéro ne sert pas.
            unsafe { create_fence(0, 0) };
        }
        self.fences.as_ref().is_some_and(|fences| fences.issue(id))
    }

    /// Comme [`Self::fence`], pour une file d'un contexte Vulkan. Le numéro finit
    /// dans [`Self::take_finished`], sauf si le contexte est détruit avant.
    pub fn context_fence(&self, context: u32, ring: u32, id: u64) -> bool {
        // SAFETY: aucun pointeur ; un numéro inconnu est refusé.
        unsafe { (self.context_fence)(context, 0, ring, id) == 0 }
    }

    /// Barrières de Vulkan franchies depuis le dernier appel.
    pub fn take_finished(&self) -> Vec<u64> {
        std::mem::take(&mut self.winsys.finished.lock().unwrap())
    }

    /// Crée une ressource qui est un simple morceau de mémoire, dans la carte ou chez
    /// l'invité. `backing` doit rester en place jusqu'à [`Self::detach`].
    pub fn create_blob(&self, context: u32, blob: &Blob, backing: &[IoVec]) -> c_int {
        let args = BlobArgs {
            id: blob.id,
            context,
            memory: blob.memory,
            flags: blob.flags,
            blob: blob.blob,
            size: blob.size,
            parts: if backing.is_empty() {
                null()
            } else {
                backing.as_ptr()
            },
            count: backing.len() as u32,
        };
        // SAFETY: structure complète ; les morceaux sont dans la mémoire de l'invité.
        unsafe { (self.create_blob)(&args) }
    }

    /// Adresse et taille de cette ressource dans ce programme, puis façon de la lire
    /// à annoncer à l'invité. Valable jusqu'à [`Self::unmap`].
    pub fn map(&self, id: u32) -> Option<(*mut u8, u64, u32)> {
        let (mut address, mut size, mut info) = (null_mut(), 0, 0);
        // SAFETY: adresses de trois valeurs à remplir ; un numéro inconnu est refusé.
        unsafe {
            if (self.map)(id, &mut address, &mut size) != 0 {
                return None;
            }
            (self.map_info)(id, &mut info);
        }
        Some((address.cast(), size, info))
    }

    /// L'adresse donnée par [`Self::map`] ne doit plus servir.
    pub fn unmap(&self, id: u32) {
        // SAFETY: garanti par l'appelant ; un numéro inconnu est refusé.
        unsafe { (self.unmap)(id) };
    }

    pub fn capset(&self, id: u32) -> (u32, u32) {
        let (mut version, mut size) = (0, 0);
        // SAFETY: adresses de deux nombres.
        unsafe { (self.capset)(id, &mut version, &mut size) };
        (version, size)
    }

    pub fn fill_capset(&self, id: u32, version: u32) -> Vec<u8> {
        let (max, size) = self.capset(id);
        // Un multiple de quatre octets, aligné.
        let mut caps = vec![0u32; size.div_ceil(4) as usize];
        if version <= max && size > 0 {
            // SAFETY: la bibliothèque écrit au plus `size` octets.
            unsafe { (self.fill_caps)(id, version, caps.as_mut_ptr().cast()) };
        }
        let mut bytes: Vec<u8> = caps.iter().flat_map(|word| word.to_le_bytes()).collect();
        bytes.truncate(size as usize);
        bytes
    }

    pub fn create_resource(&self, args: &CreateArgs) -> c_int {
        // SAFETY: arguments complets, sans mémoire attachée.
        unsafe { (self.resource_create)(args, null_mut(), 0) }
    }

    pub fn destroy_resource(&self, id: u32) {
        // SAFETY: un numéro inconnu est ignoré.
        unsafe { (self.resource_unref)(id) }
    }

    pub fn create_context(&self, id: u32, capset: u32, name: &[u8]) -> c_int {
        // SAFETY: `name` a la longueur annoncée.
        unsafe {
            let (len, name) = (name.len() as u32, name.as_ptr().cast());
            let result = (self.context_create)(id, capset, len, name);
            // La bibliothèque laisse actif le nouveau contexte sans le retenir : le
            // programme suivant dessinerait dedans.
            (self.use_main_context)();
            result
        }
    }

    pub fn destroy_context(&self, id: u32) {
        // SAFETY: un numéro inconnu est ignoré. Même précaution qu'à la création.
        unsafe {
            (self.context_destroy)(id);
            (self.use_main_context)();
        }
    }

    pub fn link(&self, context: u32, resource: u32, attach: bool) {
        let call = if attach { self.link } else { self.unlink };
        // SAFETY: des numéros inconnus sont ignorés.
        unsafe { call(context as c_int, resource as c_int) }
    }

    pub fn submit(&self, context: u32, commands: &mut [u32]) -> c_int {
        let len = commands.len() as c_int;
        // SAFETY: la bibliothèque vérifie ces commandes et n'en lit que `len` mots.
        unsafe { (self.submit)(commands.as_mut_ptr().cast(), context as c_int, len) }
    }

    /// Envoie à la carte ce que contient la mémoire attachée. `layout` : niveau,
    /// octets par ligne, octets par couche.
    pub fn write(
        &self,
        id: u32,
        context: u32,
        layout: [u32; 3],
        area: VirglBox,
        offset: u64,
    ) -> c_int {
        let [level, stride, layer] = layout;
        let level = level as c_int;
        let (parts, count) = (null_mut(), 0);
        // SAFETY: sans morceaux, la bibliothèque utilise la mémoire attachée, dont
        // elle vérifie la taille.
        unsafe {
            (self.write)(
                id, context, level, stride, layer, &area, offset, parts, count,
            )
        }
    }

    /// Relit une image dans `target`, ou dans la mémoire attachée.
    pub fn read(
        &self,
        id: u32,
        context: u32,
        layout: [u32; 3],
        area: VirglBox,
        offset: u64,
        target: Option<&mut [u8]>,
    ) -> c_int {
        let [level, stride, layer] = layout;
        let mut part = target.map(|target| IoVec {
            base: target.as_mut_ptr().cast(),
            len: target.len(),
        });
        let (parts, count) = part.as_mut().map_or((null_mut(), 0), |part| (part as _, 1));
        // SAFETY: la bibliothèque vérifie que l'image tient dans les morceaux.
        unsafe {
            (self.read)(
                id, context, level, stride, layer, &area, offset, parts, count,
            )
        }
    }

    /// `backing` doit rester en place jusqu'à [`Self::detach`].
    pub fn attach(&self, id: u32, backing: &mut [IoVec]) -> c_int {
        // SAFETY: les morceaux sont dans la mémoire de l'invité, qui vit aussi
        // longtemps que le périphérique.
        unsafe { (self.attach)(id as c_int, backing.as_mut_ptr(), backing.len() as c_int) }
    }

    pub fn detach(&self, id: u32) {
        let (mut parts, mut count) = (null_mut(), 0);
        // SAFETY: la bibliothèque rend le tableau, qui appartient à l'appelant.
        unsafe { (self.detach)(id as c_int, &mut parts, &mut count) }
    }

    /// Oublie tout. Les contextes de la bibliothèque changent : ceux qui partageaient les
    /// anciens, comme celui d'un [`Reader`], sont à détruire avant et à recréer après.
    pub fn reset(&mut self) {
        // Attend les barrières déjà demandées.
        let reached = self.fences.take().map_or(0, |fences| {
            let reached = fences.reached.clone();
            drop(fences);
            reached.load(Ordering::Acquire)
        });
        let progress = self.winsys.progress.lock().unwrap().clone();
        // SAFETY: aucun pointeur ; le contexte principal est actif quand il le faut.
        unsafe {
            (self.reset)();
            (self.use_main_context)();
            let fences = progress.map(|shared| Fences::new(self.winsys, shared, reached));
            (self.use_main_context)();
            match fences {
                Some(Ok(fences)) => self.fences = Some(fences),
                Some(Err(e)) => eprintln!("Accélération 3D sans barrières : {e}"),
                None => {}
            }
        }
    }
}

impl Drop for Virgl {
    fn drop(&mut self) {
        self.fences = None;
        // SAFETY: même thread que `load`.
        unsafe { (self.cleanup)(self.cookie()) };
        if let Ok(mut progress) = self.winsys.progress.lock() {
            *progress = None;
        }
    }
}

#[derive(Clone, Copy)]
struct SyncFunctions {
    create: unsafe extern "system" fn(u32, u32) -> *mut c_void,
    wait: unsafe extern "system" fn(*mut c_void, u32, u64) -> u32,
    delete: unsafe extern "system" fn(*mut c_void),
}

impl SyncFunctions {
    fn load() -> Option<Self> {
        // SAFETY: signatures de la norme OpenGL 3.2.
        unsafe {
            Some(Self {
                create: extension(c"glFenceSync")?,
                wait: extension(c"glClientWaitSync")?,
                delete: extension(c"glDeleteSync")?,
            })
        }
    }

    /// Pose une barrière après tout ce qui a été demandé. Nulle en cas d'échec.
    ///
    /// # Safety
    ///
    /// Un contexte doit être actif.
    unsafe fn issue(&self) -> *mut c_void {
        const COMMANDS_COMPLETE: u32 = 0x9117;
        // SAFETY: garanti par l'appelant.
        unsafe {
            let fence = (self.create)(COMMANDS_COMPLETE, 0);
            glFlush();
            fence
        }
    }

    /// Attend cette barrière, sans la détruire.
    ///
    /// # Safety
    ///
    /// Un contexte qui partage cette barrière doit être actif.
    unsafe fn reach(&self, fence: *mut c_void) {
        const TIMEOUT: u32 = 0x911B;
        const SECOND: u64 = 1_000_000_000;
        // Au-delà, Windows a déjà redémarré la carte.
        const PATIENCE: usize = 5;
        // SAFETY: garanti par l'appelant.
        let _ = (0..PATIENCE).find(|_| unsafe { (self.wait)(fence, 0, SECOND) } != TIMEOUT);
    }
}

/// Pointeur donné à un autre thread.
struct Portable(*mut c_void);

// SAFETY: OpenGL permet d'utiliser barrières et contextes dans un autre thread, tant
// qu'un contexte n'est actif que dans un seul.
unsafe impl Send for Portable {}

impl Portable {
    fn get(&self) -> *mut c_void {
        self.0
    }
}

/// Barrières de la carte, attendues par un thread à part.
struct Fences {
    gl: SyncFunctions,
    reached: Arc<AtomicU64>,
    issued: Option<Sender<(u64, Portable)>>,
    /// Barrières franchies, à détruire ici : le pilote d'Intel garde une ressource de
    /// Windows pour chacune de celles que détruit un autre thread que le leur.
    used: Receiver<Portable>,
    waiter: Option<JoinHandle<()>>,
}

impl Fences {
    /// # Safety
    ///
    /// Le contexte principal de la bibliothèque doit être actif.
    unsafe fn new(winsys: &Winsys, progress: Arc<Shared>, reached: u64) -> io::Result<Self> {
        let old = || io::Error::other("la carte graphique n'a pas OpenGL 3.2");
        let gl = SyncFunctions::load().ok_or_else(old)?;
        let context = winsys.create_context((3, 2), false, true);
        if context.is_null() {
            return Err(old());
        }
        let (device, context) = (Portable(winsys.device), Portable(context));
        let reached = Arc::new(AtomicU64::new(reached));
        let last = reached.clone();
        let (issued, fences) = channel::<(u64, Portable)>();
        let (done, used) = channel();
        let wait = move || {
            // SAFETY: ce contexte n'est actif que dans ce thread, et partage les
            // barrières de la bibliothèque.
            unsafe {
                wglMakeCurrent(device.get(), context.get());
                for (id, fence) in fences {
                    gl.reach(fence.get());
                    // Refusée seulement quand la VM s'arrête.
                    let _ = done.send(fence);
                    last.store(id, Ordering::Release);
                    if let Some(notifier) = progress.notifier.get() {
                        notifier.progress();
                    }
                }
                wglMakeCurrent(device.get(), null_mut());
                wglDeleteContext(context.get());
            }
        };
        let waiter = thread::Builder::new()
            .name("barrieres".into())
            .spawn(wait)?;
        Ok(Self {
            gl,
            reached,
            issued: Some(issued),
            used,
            waiter: Some(waiter),
        })
    }

    fn issue(&self, id: u64) -> bool {
        // SAFETY: la bibliothèque laisse toujours un de ses contextes actif, et plus
        // personne n'attend ces barrières.
        let fence = unsafe {
            for fence in self.used.try_iter() {
                (self.gl.delete)(fence.get());
            }
            self.gl.issue()
        };
        let sender = self
            .issued
            .as_ref()
            .expect("présent jusqu'à la destruction");
        !fence.is_null() && sender.send((id, Portable(fence))).is_ok()
    }
}

impl Drop for Fences {
    fn drop(&mut self) {
        self.issued = None;
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.join();
        }
    }
}

const TEXTURE_2D: u32 = 0x0DE1;
const BGRA: u32 = 0x80E1;
const UNSIGNED_BYTE: u32 = 0x1401;
const PACK_BUFFER: u32 = 0x88EB;
const READ_FRAMEBUFFER: u32 = 0x8CA8;
const COLOR: u32 = 0x8CE0;
const COMPLETE: u32 = 0x8CD5;
/// Zone que le processeur peut lire à tout moment, et toujours à jour.
const READABLE: u32 = 0x01 | 0x40 | 0x80;

struct Functions {
    gen_buffers: unsafe extern "system" fn(i32, *mut u32),
    delete_buffers: unsafe extern "system" fn(i32, *const u32),
    bind_buffer: unsafe extern "system" fn(u32, u32),
    buffer_storage: unsafe extern "system" fn(u32, isize, *const c_void, u32),
    map: unsafe extern "system" fn(u32, isize, isize, u32) -> *mut c_void,
    gen_framebuffers: unsafe extern "system" fn(i32, *mut u32),
    bind_framebuffer: unsafe extern "system" fn(u32, u32),
    attach_texture: unsafe extern "system" fn(u32, u32, u32, u32, i32),
    framebuffer_status: unsafe extern "system" fn(u32) -> u32,
    sync: SyncFunctions,
}

impl Functions {
    fn load() -> Option<Self> {
        // SAFETY: signatures de la norme OpenGL 4.4.
        unsafe {
            Some(Self {
                gen_buffers: extension(c"glGenBuffers")?,
                delete_buffers: extension(c"glDeleteBuffers")?,
                bind_buffer: extension(c"glBindBuffer")?,
                buffer_storage: extension(c"glBufferStorage")?,
                map: extension(c"glMapBufferRange")?,
                gen_framebuffers: extension(c"glGenFramebuffers")?,
                bind_framebuffer: extension(c"glBindFramebuffer")?,
                attach_texture: extension(c"glFramebufferTexture2D")?,
                framebuffer_status: extension(c"glCheckFramebufferStatus")?,
                sync: SyncFunctions::load()?,
            })
        }
    }
}

/// Zone que la carte remplit et que le processeur lit.
struct Buffer {
    id: u32,
    len: usize,
    address: *const u8,
}

/// Copie demandée à la carte, à rendre à [`Reader::finish`].
pub struct Transfer {
    buffer: Buffer,
    len: usize,
    fence: *mut c_void,
    bottom_first: bool,
}

/// Recopie des images de la carte sans attendre. Son contexte est à part, car la
/// bibliothèque retient l'état des siens.
pub struct Reader {
    context: HGLRC,
    gl: Functions,
    free: Vec<Buffer>,
}

impl Reader {
    /// `None` si la carte ne sait pas le faire.
    pub fn new(virgl: &Virgl) -> Option<Self> {
        // SAFETY: le contexte principal de la bibliothèque est actif au moment de
        // partager ses images, et le redevient à la fin.
        unsafe {
            (virgl.use_main_context)();
            let context = virgl.winsys.create_context((4, 4), false, true);
            if context.is_null() {
                return None;
            }
            wglMakeCurrent(virgl.winsys.device, context);
            let gl = Functions::load();
            if let Some(gl) = &gl {
                let mut framebuffer = 0;
                (gl.gen_framebuffers)(1, &mut framebuffer);
                (gl.bind_framebuffer)(READ_FRAMEBUFFER, framebuffer);
            }
            (virgl.use_main_context)();
            if gl.is_none() {
                wglDeleteContext(context);
            }
            Some(Self {
                context,
                gl: gl?,
                free: Vec::new(),
            })
        }
    }

    /// Demande la copie de `part`, dans une image de cette hauteur.
    pub fn start(&mut self, virgl: &Virgl, id: u32, height: u32, part: Rect) -> Option<Transfer> {
        let mut info = ResourceInfo::default();
        // SAFETY: structure complète, à remplir.
        let found = unsafe { (virgl.resource_info)(id as c_int, &mut info) } == 0;
        if !found || info.texture == 0 {
            return None;
        }
        // SAFETY: ce contexte est actif le temps de lancer la copie.
        unsafe {
            wglMakeCurrent(virgl.winsys.device, self.context);
            let transfer = self.start_here(&info, height, part);
            (virgl.use_main_context)();
            transfer
        }
    }

    /// # Safety
    ///
    /// Le contexte de `self` doit être actif.
    unsafe fn start_here(
        &mut self,
        info: &ResourceInfo,
        height: u32,
        part: Rect,
    ) -> Option<Transfer> {
        let len = part.width as usize * part.height as usize * PIXEL as usize;
        // OpenGL compte les lignes depuis le bas ; ces images y sont retournées.
        let bottom_first = info.flags & FLAG_TOP_FIRST != 0;
        let y = if bottom_first {
            height - part.y - part.height
        } else {
            part.y
        };
        let [x, y, width, rows] = [part.x, y, part.width, part.height].map(|n| n as i32);
        // SAFETY: contexte actif ; la zone a la place pour toute la copie.
        unsafe {
            // Oublie une erreur précédente.
            glGetError();
            (self.gl.attach_texture)(READ_FRAMEBUFFER, COLOR, TEXTURE_2D, info.texture, 0);
            if (self.gl.framebuffer_status)(READ_FRAMEBUFFER) != COMPLETE {
                return None;
            }
            let buffer = self.buffer(len)?;
            (self.gl.bind_buffer)(PACK_BUFFER, buffer.id);
            glReadPixels(x, y, width, rows, BGRA, UNSIGNED_BYTE, null_mut());
            let fence = self.gl.sync.issue();
            let failed = glGetError() != 0 || fence.is_null();
            // L'invité peut détruire son image dès maintenant.
            (self.gl.attach_texture)(READ_FRAMEBUFFER, COLOR, TEXTURE_2D, 0, 0);
            if failed {
                (self.gl.sync.delete)(fence);
                self.free.push(buffer);
                return None;
            }
            Some(Transfer {
                buffer,
                len,
                fence,
                bottom_first,
            })
        }
    }

    /// # Safety
    ///
    /// Le contexte de `self` doit être actif.
    unsafe fn buffer(&mut self, len: usize) -> Option<Buffer> {
        if let Some(index) = self.free.iter().position(|buffer| buffer.len >= len) {
            return Some(self.free.swap_remove(index));
        }
        // SAFETY: contexte actif ; les zones trop petites ne servent plus.
        unsafe {
            for buffer in self.free.drain(..) {
                (self.gl.delete_buffers)(1, &buffer.id);
            }
            let mut id = 0;
            (self.gl.gen_buffers)(1, &mut id);
            (self.gl.bind_buffer)(PACK_BUFFER, id);
            let size = len as isize;
            (self.gl.buffer_storage)(PACK_BUFFER, size, null(), READABLE);
            let address = (self.gl.map)(PACK_BUFFER, 0, size, READABLE);
            if address.is_null() {
                (self.gl.delete_buffers)(1, &id);
                return None;
            }
            Some(Buffer {
                id,
                len,
                address: address.cast(),
            })
        }
    }

    /// Donne les pixels à `draw`, avec leur sens, une fois la copie terminée.
    pub fn finish(&mut self, transfer: Transfer, draw: impl FnOnce(&[u8], bool)) {
        // SAFETY: le contexte de la bibliothèque qui est actif partage cette barrière ;
        // une fois franchie, la carte n'écrit plus dans la zone.
        unsafe {
            self.gl.sync.reach(transfer.fence);
            (self.gl.sync.delete)(transfer.fence);
            let pixels = std::slice::from_raw_parts(transfer.buffer.address, transfer.len);
            draw(pixels, transfer.bottom_first);
        }
        self.free.push(transfer.buffer);
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: même thread que `new`, où ce contexte n'est plus actif.
        unsafe { wglDeleteContext(self.context) };
    }
}
