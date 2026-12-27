//! Presse-papiers de Windows.

use std::io;
use std::ptr::null_mut;
use std::slice;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::core::w;

use super::{Clipboard, MAX_TEXT};

/// `CF_UNICODETEXT`
const UNICODE_TEXT: u32 = 13;

/// Presse-papiers de Windows.
pub struct SystemClipboard {
    known: u32,
    /// Posé par les gestionnaires de mots de passe.
    private: u32,
}

impl Default for SystemClipboard {
    fn default() -> Self {
        // SAFETY: le nom est une chaîne constante terminée par un zéro.
        let private =
            unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
        Self { known: 0, private }
    }
}

/// Presse-papiers ouvert, à refermer.
struct Opened;

impl Opened {
    /// Un autre programme peut l'occuper un instant.
    fn new() -> io::Result<Self> {
        const ATTEMPTS: u32 = 20;
        for _ in 0..ATTEMPTS {
            // SAFETY: sans fenêtre, il est ouvert au nom de ce thread.
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                return Ok(Self);
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(io::Error::last_os_error())
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: ouvert par `new`, dans ce thread.
        unsafe { CloseClipboard() };
    }
}

fn is_available(format: u32) -> bool {
    // SAFETY: sans effet, quel que soit le format.
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

impl Clipboard for SystemClipboard {
    fn has_changed(&mut self) -> bool {
        // SAFETY: aucune condition.
        let sequence = unsafe { GetClipboardSequenceNumber() };
        std::mem::replace(&mut self.known, sequence) != sequence
    }

    fn has_text(&mut self) -> bool {
        is_available(UNICODE_TEXT) && !is_available(self.private)
    }

    fn read(&mut self) -> Option<String> {
        let _opened = Opened::new().ok()?;
        if !self.has_text() {
            return None;
        }
        // SAFETY: le bloc appartient au presse-papiers, qui reste ouvert tant
        // que `_opened` existe, et `GlobalSize` en donne la taille.
        unsafe {
            let handle = GetClipboardData(UNICODE_TEXT) as HGLOBAL;
            let start = GlobalLock(handle).cast::<u16>();
            if start.is_null() {
                return None;
            }
            let len = (GlobalSize(handle) / 2).min(MAX_TEXT + 1);
            let units = slice::from_raw_parts(start, len);
            let end = units.iter().position(|&unit| unit == 0).unwrap_or(len);
            let text = String::from_utf16_lossy(&units[..end]);
            GlobalUnlock(handle);
            Some(text.replace("\r\n", "\n"))
        }
    }

    fn write(&mut self, text: &str) -> io::Result<()> {
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let opened = Opened::new()?;
        // SAFETY: le bloc a la taille copiée. Il appartient au presse-papiers
        // une fois donné, à nous sinon.
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
            let start = GlobalLock(handle).cast::<u16>();
            if start.is_null() {
                return Err(io::Error::last_os_error());
            }
            start.copy_from_nonoverlapping(units.as_ptr(), units.len());
            GlobalUnlock(handle);
            EmptyClipboard();
            if SetClipboardData(UNICODE_TEXT, handle).is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(handle);
                return Err(error);
            }
        }
        drop(opened);
        self.has_changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::null;

    use windows_sys::Win32::System::StationsAndDesktops::{
        CreateWindowStationW, SetProcessWindowStation,
    };

    use super::*;

    const CHILD: &str = "KERNOS_PRESSE_PAPIERS";

    /// Dans un programme à part, avec une « station » Windows à lui : celle-ci
    /// a son propre presse-papiers, et celui de l'utilisateur reste intact.
    #[test]
    fn text_goes_through_the_windows_clipboard() {
        if std::env::var_os(CHILD).is_none() {
            let name = "windows::tests::text_goes_through_the_windows_clipboard";
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // SAFETY: tous les droits (`WINSTA_ALL_ACCESS`) sur une station neuve,
        // que rien d'autre n'utilise dans ce programme.
        unsafe {
            let station = CreateWindowStationW(null(), 0, 0x37F, null());
            assert!(!station.is_null(), "{}", io::Error::last_os_error());
            assert_ne!(SetProcessWindowStation(station), 0);
        }
        let mut ours = SystemClipboard::default();
        let mut other = SystemClipboard::default();
        assert_eq!(ours.read(), None, "station neuve");
        other.has_changed();

        ours.write("élève\n😀 fin").unwrap();
        assert!(!ours.has_changed(), "notre propre écriture");
        assert!(other.has_changed());
        assert!(other.has_text());
        assert_eq!(other.read().unwrap(), "élève\n😀 fin");
        // Windows, lui, attend des fins de ligne à deux caractères.
        let opened = Opened::new().unwrap();
        // SAFETY: le presse-papiers est ouvert.
        let len = unsafe { GlobalSize(GetClipboardData(UNICODE_TEXT) as HGLOBAL) };
        assert!(len >= 2 * "élève\r\n😀 fin\0".encode_utf16().count());

        // Un mot de passe marqué comme privé reste sur l'hôte.
        // SAFETY: idem ; le bloc devient celui du presse-papiers.
        unsafe { SetClipboardData(ours.private, GlobalAlloc(GMEM_MOVEABLE, 4)) };
        drop(opened);
        assert!(!ours.has_text());
        assert_eq!(ours.read(), None);
    }
}
