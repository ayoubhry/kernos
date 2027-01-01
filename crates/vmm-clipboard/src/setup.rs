//! Installation pour l'utilisateur de la VM. Seul le pilote d'écran demande les
//! droits d'administrateur ; sans lui, le reste fonctionne.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null_mut;
use std::thread;
use std::time::{Duration, Instant};

use vmm_clipboard::delete;
use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDOK, IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK,
    MB_OKCANCEL, MB_SETFOREGROUND, MB_YESNO, MessageBoxW,
};
use windows_sys::core::{PCWSTR, w};

use crate::session::StopSignal;
use crate::{SESSION, driver, wide};

/// Programmes lancés à l'ouverture de la session.
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("KernosPressePapiers");
/// Délai pour que le programme en marche s'arrête.
const PATIENCE: Duration = Duration::from_secs(5);

pub fn run() {
    if let Err(error) = offer() {
        show(&format!("L'opération a échoué : {error}"), MB_ICONERROR);
    }
}

fn offer() -> io::Result<()> {
    let folder = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::other("cet utilisateur n'a pas de dossier personnel"))?;
    let target = PathBuf::from(folder)
        .join("Kernos")
        .join("kernos-agent.exe");
    let own = fs::read(std::env::current_exe()?)?;
    let is_installed = fs::read(&target).is_ok_and(|installed| installed == own);
    let needs_driver = driver::is_missing();
    if is_installed && !needs_driver {
        let question = "Les outils Kernos sont déjà installés.\n\nLes retirer ?";
        if show(question, MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) == IDYES {
            remove(&target)?;
            show("Les outils Kernos sont retirés.", MB_ICONINFORMATION);
        }
        return Ok(());
    }
    let mut question = "Installer les outils Kernos dans cette VM ?\n\n\
                        Ils partagent le copier-coller avec l'ordinateur et adaptent l'écran à \
                        la fenêtre, selon les options choisies dans Kernos. Ils démarrent avec \
                        votre session. Relancez ce programme pour les retirer."
        .to_owned();
    if needs_driver {
        question += "\n\nL'écran a besoin d'un pilote : Windows va demander l'accord d'un \
                     administrateur, et l'image peut disparaître un instant.";
    }
    if show(&question, MB_OKCANCEL | MB_ICONINFORMATION) != IDOK {
        return Ok(());
    }
    // Avant le programme, qui demande la taille de la fenêtre en démarrant.
    let screen = if needs_driver {
        driver::install()
    } else {
        Ok(true)
    };
    install(&own, &target)?;
    match screen {
        Ok(true) => show("C'est prêt.", MB_ICONINFORMATION),
        Ok(false) => show(
            "C'est prêt, sauf l'écran : son pilote n'est pas installé. Relancez ce programme \
             pour réessayer.",
            MB_ICONINFORMATION,
        ),
        Err(error) => show(
            &format!("C'est prêt, sauf l'écran : {error}."),
            MB_ICONERROR,
        ),
    };
    Ok(())
}

fn install(program: &[u8], target: &Path) -> io::Result<()> {
    let folder = target.parent().unwrap_or(target);
    fs::create_dir_all(folder)?;
    replace_running(|| fs::write(target, program))?;
    let command = wide(&format!("\"{}\" {SESSION}", target.display()));
    // SAFETY: les chaînes se terminent par un zéro, et la taille compte le leur.
    let error = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            REG_SZ,
            command.as_ptr().cast(),
            (command.len() * 2) as u32,
        )
    };
    check(error)?;
    // Pas depuis le CD, qui pourrait alors rester pris.
    Command::new(target)
        .arg(SESSION)
        .current_dir(folder)
        .spawn()?;
    Ok(())
}

fn remove(target: &Path) -> io::Result<()> {
    // SAFETY: les chaînes se terminent par un zéro.
    let error = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) };
    if error != ERROR_FILE_NOT_FOUND {
        check(error)?;
    }
    replace_running(|| delete(target))
}

/// Arrête le programme installé, puis attend de pouvoir toucher à son fichier.
fn replace_running(mut change: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let (stop, is_running) = StopSignal::open()?;
    if is_running {
        stop.raise();
    }
    let deadline = Instant::now() + PATIENCE;
    loop {
        match change() {
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
            result => return result,
        }
    }
}

fn check(error: u32) -> io::Result<()> {
    match error {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error.cast_signed())),
    }
}

fn show(text: &str, style: u32) -> i32 {
    let text = wide(text);
    // SAFETY: les chaînes se terminent par un zéro.
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            w!("Kernos"),
            style | MB_OK | MB_SETFOREGROUND,
        )
    }
}
