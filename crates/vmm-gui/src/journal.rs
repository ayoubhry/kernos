//! Journal d'une VM : ce qui lui est arrivé, avec l'heure.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const FILE: &str = "journal.txt";
/// Lignes gardées d'une ouverture de Kernos à l'autre.
const MAX_LINES: usize = 2000;

#[derive(Clone)]
pub struct Journal(Arc<Inner>);

struct Inner {
    path: PathBuf,
    lines: Mutex<Vec<String>>,
}

impl Journal {
    /// Le fichier n'est créé qu'au premier message.
    pub fn open(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let text = fs::read(&path).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
        if lines.len() > MAX_LINES {
            lines.drain(..lines.len() - MAX_LINES);
            // En cas d'échec, le fichier reste seulement plus long.
            let _ = fs::write(&path, lines.join("\n") + "\n");
        }
        Self(Arc::new(Inner {
            path,
            lines: Mutex::new(lines),
        }))
    }

    pub fn write(&self, message: &str) {
        let [year, month, day, hour, minute, second] = now();
        let mut entry = format!("{day:02}/{month:02}/{year} {hour:02}:{minute:02}:{second:02}  ");
        for (index, line) in message.trim().lines().enumerate() {
            let margin = if index == 0 { "" } else { "    " };
            let _ = writeln!(entry, "{margin}{}", line.trim_end());
        }
        let mut lines = self.0.lines.lock().unwrap();
        lines.extend(entry.lines().map(str::to_owned));
        // Un journal qui ne s'écrit pas ne doit pas empêcher la VM de marcher.
        let _ = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0.path)
            .and_then(|mut file| file.write_all(entry.as_bytes()));
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// De la plus ancienne à la plus récente.
    pub fn with_lines<R>(&self, read: impl FnOnce(&[String]) -> R) -> R {
        read(&self.0.lines.lock().unwrap())
    }
}

/// Année, mois, jour, heure, minute et seconde locales.
#[cfg(windows)]
pub fn now() -> [u16; 6] {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    let mut now = SYSTEMTIME::default();
    // SAFETY: `now` est valide et modifiable pendant l'appel.
    unsafe { GetLocalTime(&mut now) };
    [
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
    ]
}

/// Aucun backend n'existe encore ailleurs que sous Windows.
#[cfg(not(windows))]
pub fn now() -> [u16; 6] {
    [0; 6]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::TempRoot;

    #[test]
    fn messages_survive_and_old_ones_go() {
        let root = TempRoot::new("journal");
        fs::create_dir_all(&root.0).unwrap();
        let journal = Journal::open(&root.0);
        assert!(!journal.path().exists());
        journal.write("Démarrage\nDisque : a\n");
        let read = |journal: &Journal| journal.with_lines(<[String]>::to_vec);
        let lines = read(&journal);
        assert!(lines[0].ends_with("  Démarrage"));
        assert_eq!(lines[1], "    Disque : a");
        assert_eq!(read(&Journal::open(&root.0)), lines);

        for number in 0..MAX_LINES {
            journal.write(&number.to_string());
        }
        for _ in 0..2 {
            let kept = read(&Journal::open(&root.0));
            assert_eq!(kept.len(), MAX_LINES);
            assert!(kept[0].ends_with("  0"));
        }
    }
}
