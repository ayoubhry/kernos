//! Programme à lancer une fois dans une VM Windows, depuis le CD « Kernos » : il
//! s'installe pour l'utilisateur, puis partage le presse-papiers et suit la taille
//! de la fenêtre à chaque session.

#![windows_subsystem = "windows"]

#[cfg(windows)]
mod driver;
#[cfg(windows)]
mod screen;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod setup;

/// Argument donné à l'ouverture d'une session Windows.
#[cfg(windows)]
const SESSION: &str = "--session";
/// Argument donné pour installer le pilote d'écran, en administrateur.
#[cfg(windows)]
const DRIVER: &str = "--driver";

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some(SESSION) => session::run(),
        Some(DRIVER) => return driver::run(),
        _ => setup::run(),
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// `fs::remove_file` insiste si le fichier est utilisé, avec une méthode qui fait
/// planter Windows Server 2016 sur certains disques. `fs::remove_dir_all` aussi.
#[cfg(windows)]
fn delete(file: &std::path::Path) -> std::io::Result<()> {
    let path = wide(&file.display().to_string());
    // SAFETY: le chemin se termine par un zéro.
    if unsafe { windows_sys::Win32::Storage::FileSystem::DeleteFileW(path.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
