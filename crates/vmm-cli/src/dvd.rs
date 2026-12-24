//! Un DVD de Windows attend quelques secondes « Appuyez sur une touche pour
//! démarrer du CD-ROM ou du DVD-ROM », puis renonce. Comme l'utilisateur a
//! lui-même inséré l'ISO, Kernos appuie à sa place.

use std::io::{self, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use vmm_core::MachineControl;

/// Le firmware écrit sur le port série ce qu'il démarre.
const STARTING: &[u8] = b"starting Boot";
const DVD: &[u8] = b"DVD-ROM";
const MAX_LINE: usize = 512;

const PRESS_COUNT: usize = 8;
const PRESS_PERIOD: Duration = Duration::from_millis(400);

/// Laisse passer la sortie série en guettant le démarrage d'un DVD.
pub struct Watcher<W> {
    output: W,
    line: Vec<u8>,
    started: Sender<()>,
}

impl<W: Write> Watcher<W> {
    /// Le récepteur est à confier à [`press_key`].
    pub fn new(output: W) -> (Self, Receiver<()>) {
        let (started, starts) = channel();
        let watcher = Self {
            output,
            line: Vec::new(),
            started,
        };
        (watcher, starts)
    }
}

impl<W: Write> Write for Watcher<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let len = self.output.write(bytes)?;
        for &byte in &bytes[..len] {
            if byte == b'\n' {
                let contains = |text: &[u8]| self.line.windows(text.len()).any(|w| w == text);
                if contains(STARTING) && contains(DVD) {
                    // Échoue si plus personne n'attend.
                    let _ = self.started.send(());
                }
                self.line.clear();
            } else if self.line.len() < MAX_LINE {
                self.line.push(byte);
            }
        }
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// Appuie sur Entrée à chaque démarrage d'un DVD, depuis un thread qui dure
/// autant que la VM.
pub fn press_key(starts: Receiver<()>, control: MachineControl) -> io::Result<()> {
    let press = move || {
        while starts.recv().is_ok() {
            for _ in 0..PRESS_COUNT {
                control.send_serial(b"\r");
                thread::sleep(PRESS_PERIOD);
            }
        }
    };
    thread::Builder::new().name("dvd".into()).spawn(press)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_starting_dvd_is_noticed() {
        let (mut watcher, starts) = Watcher::new(Vec::new());
        let disk = "BdsDxe: starting Boot0003 \"UEFI Kernos SATA Disk\"\r\n";
        let loading = "BdsDxe: loading Boot0002 \"UEFI Kernos DVD-ROM\"\r\n";
        watcher.write_all(disk.as_bytes()).unwrap();
        watcher.write_all(loading.as_bytes()).unwrap();
        assert!(starts.try_recv().is_err());
        // Le port série livre les octets un par un.
        let dvd = "BdsDxe: starting Boot0002 \"UEFI Kernos DVD-ROM\"\r\n";
        for byte in dvd.bytes() {
            watcher.write_all(&[byte]).unwrap();
        }
        assert!(starts.try_recv().is_ok());
        assert_eq!(watcher.output, [disk, loading, dvd].concat().as_bytes());
    }
}
