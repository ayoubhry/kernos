//! Mesures récentes d'une VM ou du PC, une par seconde.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{io, thread};

use vmm_cli::remote::USAGE_INTERVAL;
use vmm_core::Usage;

/// Deux minutes.
pub const HISTORY_LEN: usize = 120;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sample {
    /// Nombre moyen de processeurs occupés.
    pub cpus: f64,
    /// Octets de mémoire vive du PC.
    pub memory: u64,
    /// Octets par seconde ; nuls pour le PC, où ils ne sont pas mesurés.
    pub disk_read: f64,
    pub disk_written: f64,
    pub net_received: f64,
    pub net_sent: f64,
}

/// De la plus ancienne mesure à la plus récente.
#[derive(Clone, Default)]
pub struct History(Arc<Mutex<VecDeque<Sample>>>);

impl History {
    fn push(&self, sample: Sample) {
        let mut samples = self.0.lock().unwrap();
        if samples.len() == HISTORY_LEN {
            samples.pop_front();
        }
        samples.push_back(sample);
    }

    pub fn samples(&self) -> Vec<Sample> {
        self.0.lock().unwrap().iter().copied().collect()
    }

    pub fn latest(&self) -> Option<Sample> {
        self.0.lock().unwrap().back().copied()
    }
}

/// Déduit l'activité d'une VM de ses totaux successifs.
#[derive(Default)]
pub struct Recorder {
    pub history: History,
    last: Option<(Duration, Usage)>,
}

impl Recorder {
    pub fn record(&mut self, at: Duration, total: Usage, memory: u64) {
        let Some((before, last)) = self.last.replace((at, total)) else {
            return;
        };
        let seconds = at.saturating_sub(before).as_secs_f64();
        if seconds == 0.0 {
            return;
        }
        let rate = |now: u64, before: u64| now.saturating_sub(before) as f64 / seconds;
        self.history.push(Sample {
            cpus: total.cpu.saturating_sub(last.cpu).as_secs_f64() / seconds,
            memory,
            disk_read: rate(total.disk_read, last.disk_read),
            disk_written: rate(total.disk_written, last.disk_written),
            net_received: rate(total.net_received, last.net_received),
            net_sent: rate(total.net_sent, last.net_sent),
        });
    }
}

/// Mesure le PC en continu, jusqu'à ce que l'historique ne serve plus.
pub fn watch_host() -> History {
    let history = History::default();
    let watched = Arc::downgrade(&history.0);
    thread::spawn(move || {
        let mut last = host::cpu_times();
        loop {
            thread::sleep(USAGE_INTERVAL);
            let Some(history) = watched.upgrade().map(History) else {
                return;
            };
            let now = host::cpu_times();
            let total = now.total.saturating_sub(last.total).max(1);
            let idle = now.idle.saturating_sub(last.idle).min(total);
            last = now;
            history.push(Sample {
                cpus: host_cpus() as f64 * (total - idle) as f64 / total as f64,
                memory: host::memory().used,
                ..Sample::default()
            });
        }
    });
    history
}

/// Processeurs logiques du PC.
pub fn host_cpus() -> usize {
    thread::available_parallelism().map_or(1, usize::from)
}

/// Mémoire vive du PC, en octets.
pub fn host_memory() -> u64 {
    host::memory().total
}

pub struct Space {
    pub total: u64,
    pub used: u64,
}

/// Place du disque du PC qui contient ce dossier.
pub fn disk_space(folder: &Path) -> io::Result<Space> {
    host::disk_space(folder)
}

/// Durées dans une même unité, cumulées sur tous les processeurs.
struct CpuTimes {
    total: u64,
    idle: u64,
}

#[cfg(windows)]
mod host {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    use super::{CpuTimes, Space};

    pub fn cpu_times() -> CpuTimes {
        let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
        // SAFETY: les trois durées sont modifiables ; un échec les laisse nulles.
        unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        CpuTimes {
            // Le temps du noyau comprend déjà l'inactivité.
            total: ticks(kernel) + ticks(user),
            idle: ticks(idle),
        }
    }

    pub fn memory() -> Space {
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `dwLength` donne la taille ; un échec laisse le reste nul.
        unsafe { GlobalMemoryStatusEx(&mut status) };
        Space {
            total: status.ullTotalPhys,
            used: status.ullTotalPhys - status.ullAvailPhys,
        }
    }

    pub fn disk_space(folder: &Path) -> io::Result<Space> {
        let folder: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let (mut total, mut free) = (0, 0);
        // SAFETY: `folder` se termine par un zéro, les résultats sont modifiables.
        let ok = unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), null_mut(), &mut total, &mut free) };
        match ok {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(Space {
                total,
                used: total - free,
            }),
        }
    }
}

/// Aucun backend n'existe encore ailleurs que sous Windows.
#[cfg(not(windows))]
mod host {
    use std::io;
    use std::path::Path;

    use super::{CpuTimes, Space};

    pub fn cpu_times() -> CpuTimes {
        CpuTimes { total: 0, idle: 0 }
    }

    pub fn memory() -> Space {
        Space { total: 0, used: 0 }
    }

    pub fn disk_space(_: &Path) -> io::Result<Space> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_come_from_successive_totals() {
        let mut recorder = Recorder::default();
        let total = |cpu, bytes| Usage {
            cpu: Duration::from_millis(cpu),
            disk_read: bytes,
            ..Usage::default()
        };
        recorder.record(Duration::from_secs(1), total(100, 50), 7);
        assert_eq!(recorder.history.latest(), None);
        recorder.record(Duration::from_secs(3), total(3100, 250), 8);
        let sample = recorder.history.latest().unwrap();
        assert_eq!((sample.cpus, sample.disk_read), (1.5, 100.0));
        assert_eq!((sample.memory, sample.net_sent), (8, 0.0));

        for second in 4..200 {
            recorder.record(Duration::from_secs(second), total(3100, 250), 9);
        }
        assert_eq!(recorder.history.samples().len(), HISTORY_LEN);
    }

    #[test]
    #[cfg(windows)]
    fn the_computer_is_measured() {
        let memory = host::memory();
        assert!(memory.used > 0 && memory.used < memory.total);
        let disk = disk_space(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(disk.used > 0 && disk.used <= disk.total);
        let times = host::cpu_times();
        assert!(times.total > times.idle);
    }
}
