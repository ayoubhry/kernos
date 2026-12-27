//! Pilote UEFI de l'écran, exécuté DANS la VM.
//!
//! Le firmware ne sait afficher sur aucune carte : il trouve ce pilote dans
//! l'« option ROM » de la nôtre, comme sur un vrai PC. Il publie le protocole
//! « Graphics Output », que le chargeur puis le système reprennent.
//!
//! Il corrige aussi un défaut du firmware : voir [`repair_page_faults`].
//!
//! `build.rs` compile ce fichier à part ; il ne dépend que de `core`.
#![no_std]
#![no_main]

use core::arch::{asm, naked_asm};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicUsize, Ordering};

type Status = usize;
type Handle = *mut c_void;

const SUCCESS: Status = 0;
const ERROR: Status = 1 << 63;
const INVALID_PARAMETER: Status = ERROR | 2;
const UNSUPPORTED: Status = ERROR | 3;

const OPEN_BY_DRIVER: u32 = 0x10;
const BOOT_SERVICES_DATA: u32 = 4;
const PCI_WIDTH_U32: u32 = 2;
/// Opération et attribut de `PciIo::attributes`.
const ENABLE: u32 = 2;
const MEMORY: u64 = 0x200;
/// BAR de l'image, placé par le firmware.
const IMAGE_BAR: u32 = 0x18;
/// Capacité PCI où `display.rs` range la largeur et la hauteur.
const SCREEN_CONFIG: u32 = 0x44;
/// Fabricant et modèle : `display.rs`, puis `virtio/gpu.rs`.
const SCREEN_IDS: [u32; 2] = [0x5653_1234, 0x1050_1AF4];

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

static DRIVER_BINDING: Guid = Guid(
    0x18A0_31AB,
    0xB443,
    0x4D1A,
    [0xA5, 0xC0, 0x0C, 0x09, 0x26, 0x1E, 0x9F, 0x71],
);
static PCI_IO: Guid = Guid(
    0x4CF5_B200,
    0x68B8,
    0x4CA5,
    [0x9E, 0xEC, 0xB2, 0x3E, 0x3F, 0x50, 0x02, 0x9A],
);
static GRAPHICS_OUTPUT: Guid = Guid(
    0x9042_A9DE,
    0x23DC,
    0x4A38,
    [0x96, 0xFB, 0x7A, 0xDE, 0xD0, 0x80, 0x51, 0x6A],
);

#[repr(C)]
struct SystemTable {
    before: [usize; 12],
    boot: *const BootServices,
}

/// Seules les fonctions utilisées sont typées ; les autres tiennent leur place.
#[repr(C)]
struct BootServices {
    header: [usize; 3],
    before_pool: [usize; 5],
    allocate_pool: extern "efiapi" fn(u32, usize, *mut *mut c_void) -> Status,
    before_install: [usize; 7],
    install: extern "efiapi" fn(*mut Handle, *const Guid, u32, *const c_void) -> Status,
    reinstall: usize,
    uninstall: extern "efiapi" fn(Handle, *const Guid, *const c_void) -> Status,
    before_open: [usize; 16],
    open: extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void, Handle, Handle, u32) -> Status,
    close: extern "efiapi" fn(Handle, *const Guid, Handle, Handle) -> Status,
}

#[repr(C)]
struct PciIo {
    before: [usize; 6],
    read_config: extern "efiapi" fn(*const PciIo, u32, u32, usize, *mut c_void) -> Status,
    before_attributes: [usize; 8],
    attributes: extern "efiapi" fn(*const PciIo, u32, u64, *mut u64) -> Status,
}

#[repr(C)]
struct DriverBinding {
    supported: extern "efiapi" fn(*const DriverBinding, Handle, *const c_void) -> Status,
    start: extern "efiapi" fn(*const DriverBinding, Handle, *const c_void) -> Status,
    stop: extern "efiapi" fn(*const DriverBinding, Handle, usize, *const Handle) -> Status,
    version: u32,
    image: Handle,
    handle: Handle,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ModeInfo {
    version: u32,
    width: u32,
    height: u32,
    /// 1 : bleu, vert, rouge, octet ignoré.
    format: u32,
    masks: [u32; 4],
    stride: u32,
}

#[repr(C)]
struct Mode {
    count: u32,
    current: u32,
    info: *const ModeInfo,
    info_size: usize,
    base: u64,
    size: usize,
}

#[repr(C)]
struct GraphicsOutput {
    query_mode:
        extern "efiapi" fn(*const Self, u32, *mut usize, *mut *mut ModeInfo) -> Status,
    set_mode: extern "efiapi" fn(*const Self, u32) -> Status,
    #[allow(clippy::type_complexity)]
    blt: extern "efiapi" fn(
        *const Self,
        *mut u32,
        u32,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
    ) -> Status,
    mode: *const Mode,
}

struct Driver {
    boot: *const BootServices,
    binding: DriverBinding,
    output: GraphicsOutput,
    mode: Mode,
    info: ModeInfo,
}

struct Global(UnsafeCell<Driver>);

// SAFETY: les pilotes UEFI s'exécutent sur un seul processeur, sans threads.
unsafe impl Sync for Global {}

static DRIVER: Global = Global(UnsafeCell::new(Driver {
    boot: null(),
    binding: DriverBinding {
        supported,
        start,
        stop,
        version: 0x10,
        image: null_mut(),
        handle: null_mut(),
    },
    output: GraphicsOutput {
        query_mode,
        set_mode,
        blt,
        mode: null(),
    },
    mode: Mode {
        count: 1,
        current: 0,
        info: null(),
        info_size: size_of::<ModeInfo>(),
        base: 0,
        size: 0,
    },
    info: ModeInfo {
        version: 0,
        width: 0,
        height: 0,
        format: 1,
        masks: [0; 4],
        stride: 0,
    },
}));

fn boot_services() -> &'static BootServices {
    // SAFETY: `efi_main` a rempli ce champ avant que quiconque nous appelle, et
    // le firmware ne nous appelle plus une fois ces services arrêtés.
    unsafe { &*(*DRIVER.0.get()).boot }
}

fn info() -> ModeInfo {
    // SAFETY: valeur écrite par `start`, sans accès simultané.
    unsafe { (*DRIVER.0.get()).info }
}

/// Entrée de la table des interruptions, en mode 64 bits.
#[repr(C)]
struct Gate {
    offset_low: u16,
    selector: u16,
    flags: u16,
    offset_middle: u16,
    offset_high: u32,
    reserved: u32,
}

/// Opérande de `sidt`.
#[repr(C, packed)]
struct TableRegister {
    limit: u16,
    base: *mut Gate,
}

/// Gestionnaire d'origine des fautes de page.
static PAGE_FAULT_HANDLER: AtomicUsize = AtomicUsize::new(0);

/// Fait passer les fautes de page du firmware par [`page_fault`].
///
/// Après un démarrage interrompu, le chargeur de Windows rend la main au
/// gestionnaire de démarrage pour lancer la réparation, mais en coupant
/// `EFER.NXE`. Les pages « non exécutables » du firmware deviennent alors
/// invalides, et il se bloque au premier accès.
///
/// Un système d'exploitation a sa propre table : il n'est pas concerné.
fn repair_page_faults() {
    const PAGE_FAULT: usize = 14;
    let mut table = TableRegister {
        limit: 0,
        base: null_mut(),
    };
    // SAFETY: `sidt` ne fait que remplir `table`, de la taille attendue.
    unsafe { asm!("sidt [{}]", in(reg) &raw mut table, options(nostack, preserves_flags)) };
    if usize::from(table.limit) < (PAGE_FAULT + 1) * size_of::<Gate>() - 1 {
        return;
    }
    let handler = page_fault as *const () as usize;
    // SAFETY: l'entrée existe, vérifié ci-dessus. Aucune faute de page n'est
    // attendue pendant qu'elle change.
    unsafe {
        let gate = table.base.add(PAGE_FAULT);
        let original = usize::from((*gate).offset_low)
            | usize::from((*gate).offset_middle) << 16
            | ((*gate).offset_high as usize) << 32;
        PAGE_FAULT_HANDLER.store(original, Ordering::Relaxed);
        (*gate).offset_low = handler as u16;
        (*gate).offset_middle = (handler >> 16) as u16;
        (*gate).offset_high = (handler >> 32) as u32;
    }
}

/// Rallume `EFER.NXE` et recommence l'instruction ; s'il l'était déjà, la faute
/// a une autre cause et revient au gestionnaire d'origine.
#[unsafe(naked)]
extern "C" fn page_fault() {
    naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "mov ecx, 0xC0000080",
        "rdmsr",
        "bts eax, 11",
        "jc 2f",
        "wrmsr",
        "pop rdx",
        "pop rcx",
        "pop rax",
        // Le code d'erreur, que `iretq` n'attend pas.
        "add rsp, 8",
        "iretq",
        "2:",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "jmp qword ptr [rip + {original}]",
        original = sym PAGE_FAULT_HANDLER,
    )
}

#[unsafe(no_mangle)]
extern "efiapi" fn efi_main(image: Handle, system: *const SystemTable) -> Status {
    repair_page_faults();
    let driver = DRIVER.0.get();
    // SAFETY: le firmware fournit une table valide ; `driver` est statique.
    unsafe {
        (*driver).boot = (*system).boot;
        (*driver).binding.image = image;
        (*driver).binding.handle = image;
        let mut handle = image;
        let binding = (&raw const (*driver).binding).cast();
        (boot_services().install)(&mut handle, &DRIVER_BINDING, 0, binding)
    }
}

fn open_pci(this: *const DriverBinding, device: Handle) -> Result<*const PciIo, Status> {
    let mut pci = null_mut();
    // SAFETY: `this` est notre `binding`, que le firmware nous rend.
    let agent = unsafe { (*this).handle };
    match (boot_services().open)(device, &PCI_IO, &mut pci, agent, device, OPEN_BY_DRIVER) {
        SUCCESS => Ok(pci.cast_const().cast()),
        error => Err(error),
    }
}

fn close_pci(this: *const DriverBinding, device: Handle) {
    // SAFETY: comme dans `open_pci`.
    let agent = unsafe { (*this).handle };
    (boot_services().close)(device, &PCI_IO, agent, device);
}

fn read_config<const N: usize>(pci: *const PciIo, offset: u32) -> [u32; N] {
    let mut values = [0; N];
    // SAFETY: protocole ouvert par `open_pci` ; le tampon a N mots de 32 bits.
    unsafe {
        ((*pci).read_config)(pci, PCI_WIDTH_U32, offset, N, values.as_mut_ptr().cast());
    }
    values
}

extern "efiapi" fn supported(
    this: *const DriverBinding,
    device: Handle,
    _path: *const c_void,
) -> Status {
    match open_pci(this, device) {
        Ok(pci) => {
            let [id] = read_config(pci, 0);
            close_pci(this, device);
            if SCREEN_IDS.contains(&id) { SUCCESS } else { UNSUPPORTED }
        }
        Err(error) => error,
    }
}

extern "efiapi" fn start(
    this: *const DriverBinding,
    device: Handle,
    _path: *const c_void,
) -> Status {
    let pci = match open_pci(this, device) {
        Ok(pci) => pci,
        Err(error) => return error,
    };
    // Le firmware n'allume la mémoire d'une carte qu'à la demande de son pilote.
    // SAFETY: protocole ouvert par `open_pci`.
    let status = unsafe { ((*pci).attributes)(pci, ENABLE, MEMORY, null_mut()) };
    if status != SUCCESS {
        close_pci(this, device);
        return status;
    }
    let [base] = read_config(pci, IMAGE_BAR);
    let [width, height] = read_config(pci, SCREEN_CONFIG);
    let driver = DRIVER.0.get();
    // SAFETY: rien n'utilise encore ces champs, publiés juste après.
    let output = unsafe {
        (*driver).info.width = width;
        (*driver).info.height = height;
        (*driver).info.stride = width;
        (*driver).mode.info = &raw const (*driver).info;
        (*driver).mode.base = base.into();
        (*driver).mode.size = width as usize * height as usize * 4;
        (*driver).output.mode = &raw const (*driver).mode;
        &raw const (*driver).output
    };
    let mut handle = device;
    let status = (boot_services().install)(&mut handle, &GRAPHICS_OUTPUT, 0, output.cast());
    if status != SUCCESS {
        close_pci(this, device);
    }
    status
}

extern "efiapi" fn stop(
    this: *const DriverBinding,
    device: Handle,
    _child_count: usize,
    _children: *const Handle,
) -> Status {
    // SAFETY: adresse d'un champ statique.
    let output = unsafe { &raw const (*DRIVER.0.get()).output };
    let status = (boot_services().uninstall)(device, &GRAPHICS_OUTPUT, output.cast());
    if status == SUCCESS {
        close_pci(this, device);
    }
    status
}

extern "efiapi" fn query_mode(
    _this: *const GraphicsOutput,
    mode: u32,
    size: *mut usize,
    result: *mut *mut ModeInfo,
) -> Status {
    if mode != 0 || size.is_null() || result.is_null() {
        return INVALID_PARAMETER;
    }
    let mut buffer = null_mut();
    let len = size_of::<ModeInfo>();
    let status = (boot_services().allocate_pool)(BOOT_SERVICES_DATA, len, &mut buffer);
    if status == SUCCESS {
        // SAFETY: tampon neuf de la bonne taille ; pointeurs vérifiés.
        unsafe {
            buffer.cast::<ModeInfo>().write(info());
            *size = len;
            *result = buffer.cast();
        }
    }
    status
}

extern "efiapi" fn set_mode(_this: *const GraphicsOutput, mode: u32) -> Status {
    if mode != 0 {
        return UNSUPPORTED;
    }
    let info = info();
    fill(0, 0, info.width as usize, info.height as usize, 0);
    SUCCESS
}

/// Adresse d'un pixel de l'écran.
fn pixel(x: usize, y: usize) -> *mut u32 {
    // SAFETY: lecture d'une valeur fixée par `start`.
    let base = unsafe { (*DRIVER.0.get()).mode.base } as *mut u32;
    base.wrapping_add(y * info().stride as usize + x)
}

fn fill(x: usize, y: usize, width: usize, height: usize, color: u32) {
    for row in y..y + height {
        let start = pixel(x, row);
        for column in 0..width {
            // SAFETY: rectangle contenu dans l'écran, vérifié par l'appelant.
            unsafe { start.wrapping_add(column).write_volatile(color) };
        }
    }
}

/// Copie une ligne de pixels, même si les deux se chevauchent.
///
/// # Safety
///
/// `from` et `to` désignent chacun `len` pixels accessibles.
unsafe fn copy_row(from: *const u32, to: *mut u32, len: usize) {
    let copy = |i: usize| {
        // SAFETY: `i < len`, garanti par les boucles ci-dessous.
        unsafe {
            let value = from.wrapping_add(i).read_volatile();
            to.wrapping_add(i).write_volatile(value);
        }
    };
    if to.cast_const() <= from {
        (0..len).for_each(copy);
    } else {
        (0..len).rev().for_each(copy);
    }
}

extern "efiapi" fn blt(
    _this: *const GraphicsOutput,
    buffer: *mut u32,
    operation: u32,
    source_x: usize,
    source_y: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    delta: usize,
) -> Status {
    const FILL: u32 = 0;
    const SCREEN_TO_BUFFER: u32 = 1;
    const BUFFER_TO_SCREEN: u32 = 2;
    const SCREEN_TO_SCREEN: u32 = 3;

    let info = info();
    let fits = |start: usize, len: usize, limit: u32| {
        start.checked_add(len).is_some_and(|end| end <= limit as usize)
    };
    let on_screen = |x, y| fits(x, width, info.width) && fits(y, height, info.height);
    let from_screen = operation == SCREEN_TO_BUFFER || operation == SCREEN_TO_SCREEN;
    let to_screen = operation != SCREEN_TO_BUFFER;
    if operation > SCREEN_TO_SCREEN
        || width == 0
        || height == 0
        || (from_screen && !on_screen(source_x, source_y))
        || (to_screen && !on_screen(x, y))
        || (operation != SCREEN_TO_SCREEN && buffer.is_null())
    {
        return INVALID_PARAMETER;
    }
    // Zéro signifie que les lignes du tampon se suivent sans vide.
    let stride = if delta == 0 { width } else { delta / 4 };
    let in_buffer = |x: usize, y: usize| buffer.wrapping_add(y * stride + x);

    // SAFETY: les rectangles à l'écran sont vérifiés ci-dessus ; l'appelant
    // garantit la taille de son tampon.
    unsafe {
        match operation {
            FILL => fill(x, y, width, height, buffer.read_unaligned()),
            SCREEN_TO_BUFFER => {
                for row in 0..height {
                    copy_row(pixel(source_x, source_y + row), in_buffer(x, y + row), width);
                }
            }
            BUFFER_TO_SCREEN => {
                for row in 0..height {
                    copy_row(in_buffer(source_x, source_y + row), pixel(x, y + row), width);
                }
            }
            _ => {
                let copy = |row| copy_row(pixel(source_x, source_y + row), pixel(x, y + row), width);
                if y <= source_y {
                    (0..height).for_each(copy);
                } else {
                    (0..height).rev().for_each(copy);
                }
            }
        }
    }
    SUCCESS
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
