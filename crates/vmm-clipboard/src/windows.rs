//! Presse-papiers de Windows, et dossier des téléchargements.

mod image;

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::slice;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath};
use windows_sys::core::w;

use super::{Clipboard, Content, Format, MAX_TEXT};
use crate::protocol::MAX_IMAGE;

/// `CF_BITMAP` ; Windows le fabrique à partir des autres formats d'image.
const BITMAP: u32 = 2;
/// `CF_DIB`
const DIB: u32 = 8;
/// `CF_UNICODETEXT`
const UNICODE_TEXT: u32 = 13;

/// Dossier « Téléchargements » de l'utilisateur, où qu'il l'ait mis.
pub fn downloads() -> Option<PathBuf> {
    let mut path = null_mut();
    // SAFETY: en cas de succès, `path` désigne une chaîne terminée par un zéro. Il
    // faut le libérer dans tous les cas, et un pointeur nul convient.
    unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, null_mut(), &mut path);
        let folder = (result == 0).then(|| {
            let len = (0..).take_while(|&i| *path.add(i) != 0).count();
            OsString::from_wide(slice::from_raw_parts(path, len)).into()
        });
        CoTaskMemFree(path.cast());
        folder
    }
}

/// Presse-papiers de Windows.
pub struct SystemClipboard {
    known: u32,
    /// Posé par les gestionnaires de mots de passe.
    private: u32,
    /// Posé par les navigateurs et les logiciels de dessin, avec la transparence.
    png: u32,
}

impl Default for SystemClipboard {
    fn default() -> Self {
        // SAFETY: les noms sont des chaînes constantes terminées par un zéro.
        let [private, png] = unsafe {
            [
                RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
                RegisterClipboardFormatW(w!("PNG")),
            ]
        };
        Self {
            known: 0,
            private,
            png,
        }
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

    /// Octets posés sous ce format. Windows arrondit leur nombre au-dessus.
    fn get(&self, format: u32, max: usize) -> Option<Vec<u8>> {
        // SAFETY: le bloc appartient au presse-papiers, qui reste ouvert tant que
        // `self` existe, et `GlobalSize` en donne la taille.
        unsafe {
            let handle = GetClipboardData(format) as HGLOBAL;
            let start = GlobalLock(handle).cast::<u8>();
            if start.is_null() {
                return None;
            }
            let len = GlobalSize(handle).min(max);
            let bytes = slice::from_raw_parts(start, len).to_vec();
            GlobalUnlock(handle);
            Some(bytes)
        }
    }

    fn set(&self, format: u32, bytes: &[u8]) -> io::Result<()> {
        // SAFETY: le bloc a la taille copiée. Il appartient au presse-papiers
        // une fois donné, à nous sinon.
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            let start = GlobalLock(handle).cast::<u8>();
            if start.is_null() {
                return Err(io::Error::last_os_error());
            }
            start.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            GlobalUnlock(handle);
            if SetClipboardData(format, handle).is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(handle);
                return Err(error);
            }
        }
        Ok(())
    }

    fn clear(&self) {
        // SAFETY: il est ouvert par ce thread.
        unsafe { EmptyClipboard() };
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

    fn formats(&mut self) -> Vec<Format> {
        let mut formats = Vec::new();
        if is_available(self.private) {
            return formats;
        }
        if is_available(UNICODE_TEXT) {
            formats.push(Format::Text);
        }
        if is_available(self.png) || is_available(BITMAP) {
            formats.push(Format::Image);
        }
        formats
    }

    fn read(&mut self, format: Format) -> Option<Content> {
        let opened = Opened::new().ok()?;
        if !self.formats().contains(&format) {
            return None;
        }
        match format {
            Format::Text => {
                let bytes = opened.get(UNICODE_TEXT, (MAX_TEXT + 1) * 2)?;
                let units = bytes
                    .as_chunks()
                    .0
                    .iter()
                    .map(|&unit| u16::from_le_bytes(unit));
                let units: Vec<u16> = units.take_while(|&unit| unit != 0).collect();
                let text = String::from_utf16_lossy(&units);
                Some(Content::Text(text.replace("\r\n", "\n")))
            }
            Format::Image => {
                let png = opened.get(self.png, MAX_IMAGE + 1);
                let png = png.filter(|png| png.starts_with(b"\x89PNG"));
                png.or_else(|| {
                    // SAFETY: l'image appartient au presse-papiers, encore ouvert.
                    let image = unsafe { image::from_bitmap(GetClipboardData(BITMAP)) }?;
                    drop(opened);
                    image.to_png()
                })
                .map(Content::Image)
            }
        }
    }

    fn write(&mut self, content: &Content) -> io::Result<()> {
        // Préparé avant d'occuper le presse-papiers.
        let formats = match content {
            Content::Text(text) => {
                let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
                let units = text.encode_utf16().chain([0]);
                vec![(UNICODE_TEXT, units.flat_map(u16::to_le_bytes).collect())]
            }
            Content::Image(png) => {
                let image = image::Image::from_png(png)?;
                // Beaucoup de programmes ne connaissent que l'ancien format.
                vec![(self.png, png.clone()), (DIB, image.to_dib())]
            }
        };
        let opened = Opened::new()?;
        opened.clear();
        let result = formats
            .iter()
            .try_for_each(|(format, bytes)| opened.set(*format, bytes));
        drop(opened);
        self.has_changed();
        result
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
    fn content_goes_through_the_windows_clipboard() {
        if std::env::var_os(CHILD).is_none() {
            let name = "windows::tests::content_goes_through_the_windows_clipboard";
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
        assert_eq!(ours.formats(), [], "station neuve");
        other.has_changed();

        let text = Content::Text("élève\n😀 fin".into());
        ours.write(&text).unwrap();
        assert!(!ours.has_changed(), "notre propre écriture");
        assert!(other.has_changed());
        assert_eq!(other.formats(), [Format::Text]);
        assert_eq!(other.read(Format::Text), Some(text));
        assert_eq!(other.read(Format::Image), None);
        // Windows, lui, attend des fins de ligne à deux caractères.
        let opened = Opened::new().unwrap();
        let len = opened.get(UNICODE_TEXT, usize::MAX).unwrap().len();
        assert!(len >= 2 * "élève\r\n😀 fin\0".encode_utf16().count());
        drop(opened);

        // Une image, avec sa transparence pour qui la comprend.
        let image = image::tests::sample();
        let png = Content::Image(image.to_png().unwrap());
        ours.write(&png).unwrap();
        assert_eq!(other.formats(), [Format::Image]);
        let Some(Content::Image(read)) = other.read(Format::Image) else {
            panic!("image absente");
        };
        assert!(image::Image::from_png(&read).unwrap() == image);

        // Celle d'un programme qui ne connaît que l'ancien format, comme une
        // capture d'écran : le blanc remplace la transparence.
        let opened = Opened::new().unwrap();
        opened.clear();
        opened.set(DIB, &image.to_dib()).unwrap();
        drop(opened);
        let Some(Content::Image(read)) = other.read(Format::Image) else {
            panic!("capture absente");
        };
        let read = image::Image::from_png(&read).unwrap();
        assert!(read == image::tests::flat_sample());

        // Ce qui n'est pas une image ne remplace rien.
        ours.has_changed();
        assert!(ours.write(&Content::Image(b"\x89PNG".into())).is_err());
        assert!(!ours.has_changed());

        // Un mot de passe marqué comme privé reste sur l'hôte.
        let opened = Opened::new().unwrap();
        opened.set(ours.private, &[0; 4]).unwrap();
        drop(opened);
        assert_eq!(ours.formats(), []);
        assert_eq!(ours.read(Format::Image), None);
    }
}
