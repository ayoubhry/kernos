//! Relie le terminal de l'hôte au port série de l'invité.

use std::io::{self, IsTerminal, Read};
use std::thread;

use vmm_core::MachineControl;

/// Ctrl+] arrête la VM, comme dans telnet ou virsh.
const ESCAPE: u8 = 0x1D;
const CTRL_Z: u8 = 0x1A;

/// Envoie la saisie à l'invité depuis un thread, jusqu'à la fin du programme.
/// Avec `stop_at_end`, la fin de la saisie arrête la VM.
pub fn forward_input(control: MachineControl, stop_at_end: bool) -> io::Result<()> {
    thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            let mut stdin = io::stdin();
            let interactive = stdin.is_terminal();
            let mut buffer = [0; 256];
            loop {
                match stdin.read(&mut buffer) {
                    // Sous Windows, la bibliothèque standard traduit Ctrl+Z en
                    // fin de fichier ; l'invité doit pourtant le recevoir.
                    Ok(0) if interactive => control.send_serial(&[CTRL_Z]),
                    Ok(0) | Err(_) if !stop_at_end => return,
                    Ok(0) | Err(_) => {
                        if let Err(e) = control.stop() {
                            eprintln!("arrêt impossible : {e}");
                        }
                        return;
                    }
                    Ok(n) if interactive && buffer[..n].contains(&ESCAPE) => {
                        if let Err(e) = control.stop() {
                            eprintln!("arrêt impossible : {e}");
                        }
                        return;
                    }
                    Ok(n) => control.send_serial(&buffer[..n]),
                }
            }
        })?;
    Ok(())
}

/// Terminal en mode brut : chaque touche part aussitôt vers l'invité, qui gère
/// lui-même l'écho et l'édition. L'ancien mode revient à la destruction.
#[cfg(windows)]
pub struct RawTerminal(Vec<(windows_sys::Win32::Foundation::HANDLE, u32)>);

#[cfg(windows)]
impl RawTerminal {
    pub fn enable() -> Self {
        use windows_sys::Win32::System::Console::*;

        let mut saved = Vec::new();
        for (id, remove, add) in [
            (
                STD_INPUT_HANDLE,
                ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT,
                ENABLE_VIRTUAL_TERMINAL_INPUT,
            ),
            (
                STD_OUTPUT_HANDLE,
                0,
                ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            ),
        ] {
            let mut mode = 0;
            // SAFETY: les descripteurs standard restent valides ; un
            // descripteur redirigé fait échouer l'appel et reste inchangé.
            unsafe {
                let handle = GetStdHandle(id);
                if GetConsoleMode(handle, &mut mode) != 0
                    && SetConsoleMode(handle, mode & !remove | add) != 0
                {
                    saved.push((handle, mode));
                }
            }
        }
        Self(saved)
    }
}

#[cfg(windows)]
impl Drop for RawTerminal {
    fn drop(&mut self) {
        for &(handle, mode) in &self.0 {
            // SAFETY: descripteur et mode obtenus par `enable`.
            unsafe { windows_sys::Win32::System::Console::SetConsoleMode(handle, mode) };
        }
    }
}

/// Aucun backend n'existe encore ailleurs que sous Windows.
#[cfg(not(windows))]
pub struct RawTerminal;

#[cfg(not(windows))]
impl RawTerminal {
    pub fn enable() -> Self {
        Self
    }
}
