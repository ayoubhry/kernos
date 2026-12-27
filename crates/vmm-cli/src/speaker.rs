//! Sortie du son de la VM : les haut-parleurs de l'hôte, ou un fichier.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use vmm_core::{AudioFormat, AudioOutput};

#[cfg(windows)]
pub use windows::Speaker;

/// Enregistre le son dans un fichier WAV, au format du premier son joué.
pub struct Recorder {
    file: File,
    format: Option<AudioFormat>,
    len: u32,
}

impl Recorder {
    pub fn create(path: &Path) -> io::Result<Self> {
        let mut this = Self {
            file: File::create(path)?,
            format: None,
            len: 0,
        };
        this.write_header()?;
        Ok(this)
    }

    fn write_header(&mut self) -> io::Result<()> {
        let format = self.format.unwrap_or(AudioFormat {
            rate: 48_000,
            channels: 2,
        });
        let frame_len = format.frame_len() as u32;
        let mut header = Vec::with_capacity(44);
        header.extend(b"RIFF");
        header.extend((36 + self.len).to_le_bytes());
        header.extend(b"WAVEfmt ");
        header.extend(16u32.to_le_bytes());
        header.extend(1u16.to_le_bytes()); // échantillons entiers
        header.extend(format.channels.to_le_bytes());
        header.extend(format.rate.to_le_bytes());
        header.extend((format.rate * frame_len).to_le_bytes());
        header.extend((frame_len as u16).to_le_bytes());
        header.extend(16u16.to_le_bytes());
        header.extend(b"data");
        header.extend(self.len.to_le_bytes());
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header)?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }
}

impl AudioOutput for Recorder {
    fn play(&mut self, format: AudioFormat, samples: &[u8]) {
        const LONGEST: u32 = u32::MAX - 36;
        if *self.format.get_or_insert(format) != format {
            return;
        }
        let Some(len) = self.len.checked_add(samples.len() as u32) else {
            return;
        };
        if len <= LONGEST && self.file.write_all(samples).is_ok() {
            self.len = len;
        }
    }

    fn queued(&mut self) -> Option<Duration> {
        None
    }

    fn rest(&mut self) {
        // Un disque plein ne doit pas arrêter la VM.
        let _ = self.write_header();
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.write_header();
    }
}

#[cfg(windows)]
mod windows {
    use std::collections::VecDeque;
    use std::ptr::{null_mut, read_volatile};
    use std::time::{Duration, Instant};

    use vmm_core::{AudioFormat, AudioOutput};
    use windows_sys::Win32::Media::Audio::{
        CALLBACK_NULL, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE,
        waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
        waveOutWrite,
    };

    /// Regrouper le son ménage le mélangeur de Windows.
    const CHUNK: Duration = Duration::from_millis(10);
    /// Au-delà, la VM a pris trop d'avance : le surplus est perdu.
    const LONGEST_QUEUE: Duration = Duration::from_millis(200);
    /// Délai avant de chercher de nouveau des haut-parleurs.
    const RETRY: Duration = Duration::from_secs(2);

    /// Haut-parleurs choisis dans Windows, qui convertit lui-même les formats et
    /// donne à chaque VM sa ligne dans le mélangeur de volume.
    #[derive(Default)]
    pub struct Speaker {
        device: Option<Device>,
        failed_at: Option<Instant>,
    }

    impl AudioOutput for Speaker {
        fn play(&mut self, format: AudioFormat, samples: &[u8]) {
            if self.device.as_ref().is_none_or(|d| d.format != format) {
                if self.failed_at.is_some_and(|at| at.elapsed() < RETRY) {
                    return;
                }
                // L'ancien format se tait avant d'ouvrir le nouveau.
                self.device = None;
                self.device = Device::open(format);
            }
            let is_playing = self
                .device
                .as_mut()
                .is_some_and(|device| device.play(samples));
            if is_playing {
                self.failed_at = None;
            } else {
                // Casque débranché, par exemple.
                self.device = None;
                self.failed_at = Some(Instant::now());
            }
        }

        fn queued(&mut self) -> Option<Duration> {
            self.device.as_mut().map(Device::queued)
        }

        fn rest(&mut self) {
            self.device = None;
        }
    }

    struct Chunk {
        /// Windows en garde l'adresse, et y note la fin de la lecture.
        header: *mut WAVEHDR,
        samples: Vec<u8>,
    }

    impl Chunk {
        fn is_done(&self) -> bool {
            // SAFETY: `header` vient de `Box::into_raw` et n'est libéré qu'avec
            // le morceau ; Windows peut écrire ce champ depuis un autre thread.
            let flags = unsafe { read_volatile(&raw const (*self.header).dwFlags) };
            flags & WHDR_DONE != 0
        }
    }

    struct Device {
        handle: HWAVEOUT,
        format: AudioFormat,
        /// Son pas encore confié à Windows.
        pending: Vec<u8>,
        chunks: VecDeque<Chunk>,
    }

    // SAFETY: les fonctions `waveOut` acceptent n'importe quel thread, et la
    // structure n'est jamais partagée.
    unsafe impl Send for Device {}

    impl Device {
        fn open(format: AudioFormat) -> Option<Self> {
            let frame_len = format.frame_len() as u16;
            let description = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: format.channels,
                nSamplesPerSec: format.rate,
                nAvgBytesPerSec: format.rate * u32::from(frame_len),
                nBlockAlign: frame_len,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let mut handle = null_mut();
            // SAFETY: les deux pointeurs restent valides pendant l'appel, sans
            // fonction de rappel.
            let error =
                unsafe { waveOutOpen(&mut handle, WAVE_MAPPER, &description, 0, 0, CALLBACK_NULL) };
            (error == 0).then(|| Self {
                handle,
                format,
                pending: Vec::new(),
                chunks: VecDeque::new(),
            })
        }

        fn duration(&self, bytes: usize) -> Duration {
            let frames = (bytes / self.format.frame_len()) as f64;
            Duration::from_secs_f64(frames / f64::from(self.format.rate))
        }

        fn queued(&mut self) -> Duration {
            while self.chunks.front().is_some_and(Chunk::is_done) {
                self.free_first();
            }
            let bytes: usize = self.chunks.iter().map(|chunk| chunk.samples.len()).sum();
            self.duration(bytes + self.pending.len())
        }

        /// Faux si le son ne sort plus.
        fn play(&mut self, samples: &[u8]) -> bool {
            let queued = self.queued();
            if queued > LONGEST_QUEUE {
                return true;
            }
            if self.chunks.is_empty() {
                // Prend de l'avance, pour que le son ne soit pas haché.
                let frames = Speaker::TARGET.as_secs_f64() * f64::from(self.format.rate);
                let silence = vec![0; frames as usize * self.format.frame_len()];
                if !self.submit(silence) {
                    return false;
                }
            }
            self.pending.extend(samples);
            if self.duration(self.pending.len()) < CHUNK {
                return true;
            }
            let pending = std::mem::take(&mut self.pending);
            self.submit(pending)
        }

        fn submit(&mut self, mut samples: Vec<u8>) -> bool {
            const HEADER_LEN: u32 = size_of::<WAVEHDR>() as u32;
            let header = Box::into_raw(Box::new(WAVEHDR {
                lpData: samples.as_mut_ptr(),
                dwBufferLength: samples.len() as u32,
                ..WAVEHDR::default()
            }));
            // SAFETY: l'en-tête et les échantillons, sur le tas, gardent leur
            // adresse jusqu'à `free_first`, qui attend la fin de la lecture.
            let error = unsafe {
                match waveOutPrepareHeader(self.handle, header, HEADER_LEN) {
                    0 => waveOutWrite(self.handle, header, HEADER_LEN),
                    error => error,
                }
            };
            if error != 0 {
                // SAFETY: Windows a refusé ce morceau : il n'en garde rien.
                unsafe {
                    waveOutUnprepareHeader(self.handle, header, HEADER_LEN);
                    drop(Box::from_raw(header));
                }
                return false;
            }
            self.chunks.push_back(Chunk { header, samples });
            true
        }

        /// Libère le premier morceau, que Windows a fini de lire.
        fn free_first(&mut self) {
            if let Some(chunk) = self.chunks.pop_front() {
                // SAFETY: morceau rendu par Windows ; `header` vient de
                // `Box::into_raw` et n'est libéré qu'ici.
                unsafe {
                    let len = size_of::<WAVEHDR>() as u32;
                    waveOutUnprepareHeader(self.handle, chunk.header, len);
                    drop(Box::from_raw(chunk.header));
                }
            }
        }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            // SAFETY: sortie ouverte par `open` ; l'arrêt rend tous les morceaux.
            unsafe { waveOutReset(self.handle) };
            while !self.chunks.is_empty() {
                self.free_first();
            }
            // SAFETY: plus aucun morceau n'est en attente.
            unsafe { waveOutClose(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_is_a_valid_wav_file() {
        let name = format!("kernos-son-{}.wav", std::process::id());
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(name);
        let format = AudioFormat {
            rate: 44_100,
            channels: 1,
        };
        let mut recorder = Recorder::create(&path).unwrap();
        recorder.play(format, &[1, 2, 3, 4]);
        recorder.rest();
        recorder.play(format, &[5, 6]);
        drop(recorder);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(bytes[..4], *b"RIFF");
        assert_eq!(bytes[4..8], 42u32.to_le_bytes());
        assert_eq!(bytes[22..28], [1, 0, 0x44, 0xAC, 0, 0]);
        assert_eq!(bytes[40..44], 6u32.to_le_bytes());
        assert_eq!(bytes[44..], [1, 2, 3, 4, 5, 6]);
    }

    /// Joue une seconde de silence sur l'ordinateur.
    #[cfg(windows)]
    #[test]
    #[ignore = "nécessite des haut-parleurs"]
    fn speaker_consumes_sound_in_real_time() {
        use std::time::Instant;

        let format = AudioFormat {
            rate: 48_000,
            channels: 2,
        };
        let mut speaker = Speaker::default();
        assert_eq!(speaker.queued(), None);
        let started = Instant::now();
        let mut longest = Duration::ZERO;
        for _ in 0..200 {
            speaker.play(format, &[0; 960]);
            std::thread::sleep(speaker_time(&mut speaker));
            longest = longest.max(speaker.queued().expect("haut-parleurs ouverts"));
        }
        let elapsed = started.elapsed().as_secs_f64();
        assert!((0.8..1.3).contains(&elapsed), "{elapsed} s");
        assert!(longest < Duration::from_millis(150), "{longest:?}");
        // Un autre format rouvre la sortie.
        let format = AudioFormat {
            rate: 44_100,
            channels: 1,
        };
        speaker.play(format, &[0; 882]);
        assert!(speaker.queued().is_some());
        speaker.rest();
        assert_eq!(speaker.queued(), None);
    }

    /// Attente qui garde la file autour de la durée visée.
    #[cfg(windows)]
    fn speaker_time(speaker: &mut Speaker) -> Duration {
        let queued = speaker.queued().expect("haut-parleurs ouverts");
        queued.saturating_sub(Speaker::TARGET)
    }
}
