//! Partage du presse-papiers pendant une session Windows.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use vmm_clipboard::{Link, Side, SystemClipboard, downloads};
use windows_sys::Win32::Devices::Communication::{
    COMMTIMEOUTS, DCB, GetCommState, PURGE_RXCLEAR, PURGE_TXCLEAR, PurgeComm, SetCommState,
    SetCommTimeouts, SetupComm,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows_sys::core::w;

use crate::screen::Screen;
use crate::wide;

/// Le port de Kernos se reconnaît à cet identifiant : les autres en ont un autre.
const DEVICE: &str = r"SYSTEM\CurrentControlSet\Enum\ACPI\PNP0500";
/// Délai entre deux recherches du port, absent si l'option est désactivée.
const RETRY: Duration = Duration::from_secs(3);
/// Délai pour que Kernos réponde.
const PATIENCE: Duration = Duration::from_secs(5);
/// Délai pour remarquer ce qui vient d'être copié.
const POLL_MS: u32 = 200;
/// Au-delà, l'hôte ne lit plus.
const WRITE_TIMEOUT_MS: u32 = 10_000;
/// Files d'attente du pilote.
const BUFFER: u32 = 64 << 10;

/// Signal propre à la session Windows, qui demande au partage de s'arrêter.
pub struct StopSignal(HANDLE);

impl StopSignal {
    /// Vrai si un autre programme de Kernos l'utilise déjà.
    pub fn open() -> io::Result<(Self, bool)> {
        // SAFETY: le nom est une chaîne constante terminée par un zéro.
        let (handle, error) = unsafe {
            let handle = CreateEventW(null(), 1, 0, w!("Local\\KernosPressePapiers"));
            (handle, GetLastError())
        };
        if handle.is_null() {
            return Err(io::Error::from_raw_os_error(error.cast_signed()));
        }
        Ok((Self(handle), error == ERROR_ALREADY_EXISTS))
    }

    pub fn raise(&self) {
        // SAFETY: le signal reste ouvert jusqu'à `drop`.
        unsafe { SetEvent(self.0) };
    }

    fn wait(&self, delay: Duration) -> bool {
        // SAFETY: idem.
        unsafe { WaitForSingleObject(self.0, delay.as_millis() as u32) == WAIT_OBJECT_0 }
    }
}

impl Drop for StopSignal {
    fn drop(&mut self) {
        // SAFETY: ouvert par `open`, et plus utilisé.
        unsafe { CloseHandle(self.0) };
    }
}

pub fn run() {
    let Ok((stop, is_running)) = StopSignal::open() else {
        return;
    };
    if is_running {
        return;
    }
    loop {
        // Le port disparaît ou se tait : tout reprend depuis le début.
        if let Some(port) = port_names().iter().find_map(|name| open(name).ok()) {
            let _ = share(port, &stop);
        }
        if stop.wait(RETRY) {
            return;
        }
    }
}

fn share(port: File, stop: &StopSignal) -> io::Result<()> {
    let port = Arc::new(port);
    let is_lost = Arc::new(AtomicBool::new(false));
    let (output, has_failed) = (port.clone(), is_lost.clone());
    let mut link = Link::new(
        Side::SerialGuest,
        Some(Box::new(SystemClipboard::default())),
        Box::new(move |data: &[u8]| {
            if !has_failed.load(Ordering::Relaxed) && output.as_ref().write_all(data).is_err() {
                has_failed.store(true, Ordering::Relaxed);
            }
        }),
    );
    if let Some(folder) = downloads() {
        link.receive_files(folder);
    }
    let deadline = Instant::now() + PATIENCE;
    link.opened(true);
    let mut screen = Screen::default();
    let mut buffer = [0; 4096];
    while !stop.wait(Duration::ZERO) && !is_lost.load(Ordering::Relaxed) {
        // Rend la main dès le premier octet, ou après `POLL_MS`.
        match port.as_ref().read(&mut buffer)? {
            0 => link.check_clipboard(),
            len => link.received(&buffer[..len]),
        }
        if let Some(size) = link.take_wanted_screen() {
            screen.want(size);
        }
        screen.try_apply();
        if !link.is_ready() && Instant::now() > deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
    Ok(())
}

fn open(name: &str) -> io::Result<File> {
    let port = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(format!(r"\\.\{name}"))?;
    let handle = port.as_raw_handle();
    // Binaire ; DTR levé tant que le port est ouvert, RTS tant que le pilote a de la
    // place. L'hôte suit l'un et l'autre.
    const BINARY: u32 = 1 << 0;
    const DTR_ENABLED: u32 = 1 << 4;
    const RTS_HANDSHAKE: u32 = 2 << 12;
    let timeouts = COMMTIMEOUTS {
        ReadIntervalTimeout: u32::MAX,
        ReadTotalTimeoutMultiplier: u32::MAX,
        ReadTotalTimeoutConstant: POLL_MS,
        WriteTotalTimeoutMultiplier: 1,
        WriteTotalTimeoutConstant: WRITE_TIMEOUT_MS,
    };
    // SAFETY: `handle` est un port ouvert, et chaque structure a la taille attendue.
    unsafe {
        let mut state = DCB {
            DCBlength: size_of::<DCB>() as u32,
            ..Default::default()
        };
        check(SetupComm(handle, BUFFER, BUFFER))?;
        check(GetCommState(handle, &mut state))?;
        state.BaudRate = 115_200;
        state.ByteSize = 8;
        state.Parity = 0;
        state.StopBits = 0;
        state._bitfield = BINARY | DTR_ENABLED | RTS_HANDSHAKE;
        check(SetCommState(handle, &state))?;
        check(SetCommTimeouts(handle, &timeouts))?;
        check(PurgeComm(handle, PURGE_RXCLEAR | PURGE_TXCLEAR))?;
    }
    Ok(port)
}

fn check(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Noms que Windows a donnés au port de Kernos, `COM2` en général.
fn port_names() -> Vec<String> {
    let mut names = Vec::new();
    let mut key: HKEY = null_mut();
    // SAFETY: les tailles données sont celles des tampons, et la clé est refermée.
    unsafe {
        let path = wide(DEVICE);
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return names;
        }
        for index in 0.. {
            let mut instance = [0; 256];
            let mut len = instance.len() as u32;
            let result = RegEnumKeyExW(
                key,
                index,
                instance.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if result != 0 {
                break;
            }
            let instance = String::from_utf16_lossy(&instance[..len as usize]);
            let settings = wide(&format!(r"{instance}\Device Parameters"));
            let mut name = [0_u16; 64];
            let mut size = size_of_val(&name) as u32;
            let result = RegGetValueW(
                key,
                settings.as_ptr(),
                w!("PortName"),
                RRF_RT_REG_SZ,
                null_mut(),
                name.as_mut_ptr().cast(),
                &mut size,
            );
            if result == 0 {
                let end = name.iter().position(|&unit| unit == 0);
                names.push(String::from_utf16_lossy(&name[..end.unwrap_or(0)]));
            }
        }
        RegCloseKey(key);
    }
    names
}
