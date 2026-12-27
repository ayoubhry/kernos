//! Ce que le TPM attend de l'ordinateur qui le porte : mémoire permanente, horloge et
//! hasard. Il n'y en a qu'un par programme.

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Valeur de `NV_MEMORY_SIZE` dans `build.rs`.
pub const MEMORY_LEN: usize = 0x8000;

/// Enregistre la mémoire permanente.
pub type Save = Box<dyn FnMut(&[u8]) + Send>;

pub struct Platform {
    pub memory: Vec<u8>,
    pub save: Save,
    started: Instant,
    /// Durée de marche avant `started`, dans le cas d'une reprise.
    elapsed: Duration,
    is_time_reset: bool,
    is_power_lost: bool,
}

static PLATFORM: Mutex<Option<Platform>> = Mutex::new(None);

pub fn lock() -> MutexGuard<'static, Option<Platform>> {
    PLATFORM
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Aucune fonction de la bibliothèque n'est appelée hors de la vie d'un `Tpm`.
fn with<T>(action: impl FnOnce(&mut Platform) -> T) -> T {
    action(lock().as_mut().expect("TPM éteint"))
}

impl Platform {
    pub fn new(memory: Vec<u8>, save: Save) -> Self {
        Self {
            memory,
            save,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            is_time_reset: true,
            is_power_lost: true,
        }
    }

    /// Le courant revient.
    pub fn power_on(&mut self) {
        self.set_time(Duration::ZERO);
        (self.is_time_reset, self.is_power_lost) = (true, true);
    }

    pub fn time(&self) -> Duration {
        self.elapsed + self.started.elapsed()
    }

    /// Reprend l'horloge à cette durée, sans signaler de coupure.
    pub fn set_time(&mut self, elapsed: Duration) {
        (self.started, self.elapsed) = (Instant::now(), elapsed);
        (self.is_time_reset, self.is_power_lost) = (false, false);
    }

    fn part(&mut self, start: u32, len: u32) -> &mut [u8] {
        &mut self.memory[start as usize..][..len as usize]
    }
}

#[unsafe(no_mangle)]
extern "C" fn _plat__IsCanceled() -> i32 {
    0
}

#[unsafe(no_mangle)]
extern "C" fn _plat__TimerRead() -> u64 {
    with(|platform| platform.time().as_millis() as u64)
}

#[unsafe(no_mangle)]
extern "C" fn _plat__TimerWasReset() -> i32 {
    with(|platform| std::mem::take(&mut platform.is_time_reset).into())
}

#[unsafe(no_mangle)]
extern "C" fn _plat__TimerWasStopped() -> i32 {
    0
}

/// L'horloge de l'hôte est déjà juste.
#[unsafe(no_mangle)]
extern "C" fn _plat__ClockAdjustRate(_: i32) {}

#[unsafe(no_mangle)]
unsafe extern "C" fn _plat__GetEntropy(target: *mut u8, len: u32) -> i32 {
    // SAFETY: le TPM donne `len` octets modifiables.
    let target = unsafe { std::slice::from_raw_parts_mut(target, len as usize) };
    match getrandom::fill(target) {
        Ok(()) => len as i32,
        Err(_) => -1,
    }
}

/// Seul le système de la VM parle au TPM, depuis le niveau ordinaire.
#[unsafe(no_mangle)]
extern "C" fn _plat__LocalityGet() -> u8 {
    0
}

#[unsafe(no_mangle)]
extern "C" fn _plat__PhysicalPresenceAsserted() -> i32 {
    0
}

#[unsafe(no_mangle)]
extern "C" fn _plat__WasPowerLost() -> i32 {
    with(|platform| std::mem::take(&mut platform.is_power_lost).into())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn _plat__GetUnique(_: u32, len: u32, target: *mut u8) -> u32 {
    // Ne sert qu'à une autorisation réservée au fabricant, qu'aucune VM n'emploie.
    const VALUE: &[u8] = b"Kernos";
    let len = VALUE.len().min(len as usize);
    // SAFETY: le TPM donne au moins `len` octets modifiables.
    unsafe { target.copy_from_nonoverlapping(VALUE.as_ptr(), len) };
    len as u32
}

#[unsafe(no_mangle)]
extern "C" fn _plat__NVEnable(_: *mut c_void) -> i32 {
    0
}

#[unsafe(no_mangle)]
extern "C" fn _plat__IsNvAvailable() -> i32 {
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn _plat__NvMemoryRead(start: u32, len: u32, target: *mut u8) {
    // SAFETY: le TPM donne `len` octets modifiables.
    let target = unsafe { std::slice::from_raw_parts_mut(target, len as usize) };
    with(|platform| target.copy_from_slice(platform.part(start, len)));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn _plat__NvIsDifferent(start: u32, len: u32, data: *const u8) -> i32 {
    // SAFETY: le TPM donne `len` octets lisibles.
    let data = unsafe { crate::slice(data, len as usize) };
    with(|platform| i32::from(platform.part(start, len) != data))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn _plat__NvMemoryWrite(start: u32, len: u32, data: *const u8) {
    // SAFETY: idem.
    let data = unsafe { crate::slice(data, len as usize) };
    with(|platform| platform.part(start, len).copy_from_slice(data));
}

#[unsafe(no_mangle)]
extern "C" fn _plat__NvMemoryClear(start: u32, len: u32) {
    // Comme une mémoire flash effacée.
    with(|platform| platform.part(start, len).fill(0xFF));
}

#[unsafe(no_mangle)]
extern "C" fn _plat__NvMemoryMove(from: u32, to: u32, len: u32) {
    let from = from as usize;
    with(|platform| {
        platform
            .memory
            .copy_within(from..from + len as usize, to as usize);
    });
}

#[unsafe(no_mangle)]
extern "C" fn _plat__NvCommit() -> i32 {
    with(|platform| {
        let Platform { memory, save, .. } = platform;
        save(memory);
    });
    0
}
