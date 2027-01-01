//! Pilote d'écran, pour que Windows puisse changer de taille. Il est à côté de ce
//! programme, sur le CD « Kernos », si la VM a la carte qui va avec.

use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::core::w;

use crate::{DRIVER, wide};
use vmm_clipboard::delete;

/// Windows 11 et Windows Server 2025 ont leur version du pilote.
const WINDOWS_11: u32 = 22_000;
/// Windows ne pourra charger le pilote qu'au prochain démarrage.
const REBOOT_REQUIRED: i32 = 3010;

/// Vrai si le CD propose un pilote que Windows n'a pas encore.
pub fn is_missing() -> bool {
    files().is_ok_and(|files| files.iter().all(|(file, _)| file.is_file())) && !is_installed()
}

fn is_installed() -> bool {
    let mut key = null_mut();
    // SAFETY: le chemin se termine par un zéro, et la clé ouverte est refermée.
    unsafe {
        let path = w!("SYSTEM\\CurrentControlSet\\Services\\VioGpuDod");
        let result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_READ, &mut key);
        result == 0 && RegCloseKey(key) == 0
    }
}

/// Fichiers du CD et nom que Windows attend.
fn files() -> io::Result<[(PathBuf, &'static str); 3]> {
    let program = std::env::current_exe()?;
    let version = if windows_build() < WINDOWS_11 {
        "WIN10"
    } else {
        "WIN11"
    };
    Ok([
        ("INF", "viogpudo.inf"),
        ("CAT", "viogpudo.cat"),
        ("SYS", "viogpudo.sys"),
    ]
    .map(|(kind, name)| (program.with_file_name(format!("{version}.{kind}")), name)))
}

fn windows_build() -> u32 {
    let mut text = [0_u16; 16];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: les chaînes se terminent par un zéro, et `size` est la taille de `text`.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            null_mut(),
            text.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let text = String::from_utf16_lossy(&text);
    let build = text.trim_end_matches('\0').parse();
    build.ok().filter(|_| result == 0).unwrap_or(0)
}

/// Relance ce programme en administrateur pour qu'il appelle [`run`]. Renvoie faux
/// si l'utilisateur a refusé.
pub fn install() -> io::Result<bool> {
    let program = wide(&std::env::current_exe()?.display().to_string());
    let arguments = wide(DRIVER);
    let mut request = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: program.as_ptr(),
        lpParameters: arguments.as_ptr(),
        ..Default::default()
    };
    // SAFETY: `request` et ses chaînes, finies par un zéro, vivent jusqu'au retour.
    if unsafe { ShellExecuteExW(&mut request) } == 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(code) if code.cast_unsigned() == ERROR_CANCELLED => Ok(false),
            _ => Err(error),
        };
    }
    let mut code = 1;
    // SAFETY: `hProcess` est ouvert par l'appel réussi, et refermé une fois.
    unsafe {
        if WaitForSingleObject(request.hProcess, INFINITE) == WAIT_OBJECT_0 {
            GetExitCodeProcess(request.hProcess, &mut code);
        }
        CloseHandle(request.hProcess);
    }
    match code {
        0 => Ok(true),
        _ => Err(io::Error::other("Windows a refusé le pilote d'écran")),
    }
}

/// Installe le pilote. Demande les droits d'administrateur.
pub fn run() -> ExitCode {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from);
    let result = system
        .ok_or(io::ErrorKind::NotFound.into())
        .and_then(|system| add(&system));
    match result {
        Ok(true) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

fn add(system: &Path) -> io::Result<bool> {
    let folder = system.join("Temp").join("kernos-ecran");
    fs::create_dir_all(&folder)?;
    let files = files()?.map(|(source, name)| (source, folder.join(name)));
    // Le catalogue signé désigne les fichiers par leur vrai nom.
    let copied = files
        .iter()
        .try_for_each(|(source, copy)| fs::write(copy, fs::read(source)?));
    let result = copied.and_then(|()| run_pnputil(system, &files[0].1));
    // Windows garde sa propre copie.
    for (_, copy) in &files {
        let _ = delete(copy);
    }
    let _ = fs::remove_dir(&folder);
    result
}

fn run_pnputil(system: &Path, information: &Path) -> io::Result<bool> {
    let status = Command::new(system.join(r"System32\pnputil.exe"))
        .arg("/add-driver")
        .arg(information)
        .arg("/install")
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    Ok(matches!(status.code(), Some(0 | REBOOT_REQUIRED)))
}
