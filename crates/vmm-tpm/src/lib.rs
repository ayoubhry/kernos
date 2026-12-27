//! TPM 2.0 d'une VM : l'implémentation de référence de Microsoft, avec les calculs et
//! le matériel qu'elle attend de l'extérieur.
//!
//! Elle garde son état dans des variables globales : un programme n'a donc qu'un TPM,
//! comme il n'a qu'une VM.

mod cipher;
mod hash;
mod math;
mod platform;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use self::platform::{MEMORY_LEN, Save};
use self::platform::{Platform, lock};

/// Taille maximale d'une commande et d'une réponse.
pub const MAX_MESSAGE: usize = 4096;
/// Étiquette, taille et code, au début de chaque message.
const HEADER: usize = 10;

unsafe extern "C" {
    fn kernos_tpm_run(
        request_size: u32,
        request: *mut u8,
        response_size: *mut u32,
        response: *mut *mut u8,
    );
    fn kernos_tpm_manufacture() -> i32;
    fn kernos_tpm_init() -> i32;
    fn kernos_tpm_repair();
    fn INJECTED_GetRuntimeState(buffer: *mut u8, size: *mut u32) -> i32;
    fn INJECTED_ApplyRuntimeState(buffer: *const u8, size: u32) -> i32;
}

/// # Safety
///
/// `data` doit désigner `len` octets lisibles, ou `len` être nul.
unsafe fn slice<'a>(data: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: promis par l'appelant.
    unsafe { std::slice::from_raw_parts(data, len) }
}

/// Les calculs de ce programme n'ont rien à préparer.
#[unsafe(no_mangle)]
extern "C" fn SupportLibInit() -> i32 {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Ce programme a déjà un TPM.
    InUse,
    /// Ce n'est pas la mémoire d'un TPM de Kernos.
    InvalidMemory,
    /// La bibliothèque a échoué.
    Failed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::InUse => "la puce TPM est déjà utilisée",
            Self::InvalidMemory => "la mémoire de la puce TPM est illisible",
            Self::Failed => "la puce TPM ne démarre pas",
        })
    }
}

impl std::error::Error for Error {}

static IS_USED: AtomicBool = AtomicBool::new(false);

/// Une puce, allumée jusqu'à `drop`.
pub struct Tpm(());

impl Tpm {
    /// Allume la puce dont `memory` est la mémoire permanente, ou en fabrique une.
    /// `save` la reçoit à chaque changement.
    pub fn new(memory: Option<Vec<u8>>, save: Save) -> Result<Self, Error> {
        if memory.as_ref().is_some_and(|m| m.len() != MEMORY_LEN) {
            return Err(Error::InvalidMemory);
        }
        if IS_USED.swap(true, Ordering::Acquire) {
            return Err(Error::InUse);
        }
        // Rend la place en cas d'échec.
        let mut tpm = Self(());
        let is_new = memory.is_none();
        let memory = memory.unwrap_or_else(|| vec![0xFF; MEMORY_LEN]);
        *lock() = Some(Platform::new(memory, save));
        // SAFETY: `tpm` prouve que personne d'autre n'utilise la bibliothèque.
        if is_new && unsafe { kernos_tpm_manufacture() } != 0 {
            return Err(Error::Failed);
        }
        tpm.power_on()?;
        Ok(tpm)
    }

    /// Coupe puis rend le courant, quand la VM redémarre.
    pub fn power_on(&mut self) -> Result<(), Error> {
        if let Some(platform) = lock().as_mut() {
            platform.power_on();
        }
        // SAFETY: `self` donne l'accès exclusif à la bibliothèque.
        match unsafe { kernos_tpm_init() } {
            0 => Ok(()),
            _ => Err(Error::Failed),
        }
    }

    /// Exécute une commande et renvoie la réponse. `None` si ce n'est pas une commande.
    pub fn execute(&mut self, request: &[u8]) -> Option<Vec<u8>> {
        let size = u32::from_be_bytes(request.get(2..6)?.try_into().ok()?) as usize;
        let request = request.get(..size)?;
        if !(HEADER..=MAX_MESSAGE).contains(&size) {
            return None;
        }
        // La bibliothèque lit parfois un peu plus loin que la commande.
        let mut buffer = vec![0; MAX_MESSAGE];
        buffer[..size].copy_from_slice(request);
        let mut response = vec![0; MAX_MESSAGE];
        let mut response_size = response.len() as u32;
        let mut start = response.as_mut_ptr();
        // SAFETY: les tailles sont celles des tampons, et `self` donne l'accès exclusif.
        // En panne, la réponse est dans un tampon de la bibliothèque.
        unsafe {
            kernos_tpm_run(
                size as u32,
                buffer.as_mut_ptr(),
                &mut response_size,
                &mut start,
            );
            let len = (response_size as usize).min(MAX_MESSAGE);
            Some(slice(start, len).to_vec())
        }
    }

    /// Mémoire permanente.
    pub fn memory(&self) -> Vec<u8> {
        lock()
            .as_ref()
            .map(|p| p.memory.clone())
            .unwrap_or_default()
    }

    /// État complet d'une puce en marche, pour [`Self::resume`].
    pub fn pause(&self) -> Vec<u8> {
        let mut size = 0;
        // SAFETY: le premier appel n'écrit que la taille, que respecte le second.
        let library = unsafe {
            INJECTED_GetRuntimeState(std::ptr::null_mut(), &mut size);
            let mut library = vec![0; size as usize];
            INJECTED_GetRuntimeState(library.as_mut_ptr(), &mut size);
            library
        };
        let platform = lock();
        let platform = platform.as_ref().expect("TPM allumé");
        let time = platform.time().as_millis() as u64;
        [&time.to_le_bytes(), platform.memory.as_slice(), &library].concat()
    }

    pub fn resume(&mut self, state: &[u8]) -> Result<(), Error> {
        let (time, state) = state.split_first_chunk().ok_or(Error::InvalidMemory)?;
        let (memory, library) = state
            .split_at_checked(MEMORY_LEN)
            .ok_or(Error::InvalidMemory)?;
        // SAFETY: la bibliothèque refuse une taille ou une version différente, et seul
        // Kernos écrit cet état.
        let applied = unsafe { INJECTED_ApplyRuntimeState(library.as_ptr(), library.len() as u32) };
        if applied != 0 {
            return Err(Error::InvalidMemory);
        }
        // SAFETY: `self` donne l'accès exclusif.
        unsafe { kernos_tpm_repair() };
        if let Some(platform) = lock().as_mut() {
            platform.memory = memory.to_vec();
            platform.set_time(Duration::from_millis(u64::from_le_bytes(*time)));
        }
        Ok(())
    }
}

impl Drop for Tpm {
    fn drop(&mut self) {
        *lock() = None;
        IS_USED.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests;
