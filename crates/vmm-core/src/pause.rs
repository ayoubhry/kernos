//! Fichier où attend une machine mise en pause.
//!
//! Il contient d'abord les processeurs et les appareils, puis la mémoire, sans ses
//! pages vides. Il n'a de sens que pour la même machine, sur le même PC.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

use vm_memory::{
    Bytes, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion, MemoryRegionAddress,
};
use vmm_devices::state::{Archive, Stored};

use crate::machine::Error;

const MAGIC: [u8; 8] = *b"KERNOS\x1AP";
/// À augmenter dès que l'état d'un appareil change de forme.
const FORMAT: u32 = 4;

const PAGE: usize = 4096;
const CHUNK: usize = 1 << 20;
/// Place des processeurs, des appareils et des en-têtes, très au large.
const MARGIN: u64 = 64 << 20;
/// Position qui termine une zone de mémoire.
const END: u64 = u64::MAX;

/// Tout ce qui n'est pas la mémoire.
#[derive(Default)]
pub struct Parts {
    pub time: u64,
    pub vcpus: Vec<Vec<u8>>,
    pub ports: Vec<u8>,
    pub mmio: Vec<u8>,
}

impl Stored for Parts {
    fn store(&mut self, state: &mut Archive) -> vmm_devices::state::Result {
        self.time.store(state)?;
        self.vcpus.store(state)?;
        self.ports.store(state)?;
        self.mmio.store(state)
    }
}

/// Fichier en cours d'écriture ; il ne prend son nom qu'une fois complet.
pub struct Draft {
    file: Option<File>,
    path: PathBuf,
}

impl Draft {
    /// Réserve la place nécessaire : si elle manque, la VM n'a pas encore été
    /// touchée et peut continuer.
    pub fn new(path: PathBuf, memory_len: u64) -> io::Result<Self> {
        let file = File::create(partial(&path))?;
        let this = Self {
            file: Some(file),
            path,
        };
        let file = this.file.as_ref().expect("fichier créé plus haut");
        file.set_len(memory_len + MARGIN)?;
        Ok(this)
    }

    /// `write` reçoit le fichier, dont le reste est rendu au disque.
    pub fn finish(
        mut self,
        write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
    ) -> io::Result<()> {
        let file = self.file.take().expect("`finish` consomme le brouillon");
        let mut writer = BufWriter::with_capacity(CHUNK, file);
        let result = write(&mut writer).and_then(|()| {
            let mut file = writer.into_inner()?;
            let len = file.stream_position()?;
            file.set_len(len)?;
            file.sync_all()
        });
        result.and_then(|()| fs::rename(partial(&self.path), &self.path))
    }
}

// Le `drop` ci-dessous suit aussi une pause réussie : il ne trouve alors rien.
impl Drop for Draft {
    fn drop(&mut self) {
        // Windows ne supprime pas un fichier encore ouvert.
        self.file = None;
        clear_partial_pause(&self.path);
    }
}

/// Supprime ce qu'une mise en pause interrompue, par une coupure de courant,
/// aurait laissé à côté de `path`. Cette machine ne doit pas être en marche.
pub fn clear_partial_pause(path: &Path) {
    let _ = fs::remove_file(partial(path));
}

fn partial(path: &Path) -> PathBuf {
    path.with_added_extension("partiel")
}

pub fn write_parts(file: &mut impl Write, identity: &[u64], parts: &mut Parts) -> io::Result<()> {
    let mut state = Archive::saving();
    parts.store(&mut state).map_err(io::Error::other)?;
    file.write_all(&MAGIC)?;
    file.write_all(&FORMAT.to_le_bytes())?;
    for number in identity {
        file.write_all(&number.to_le_bytes())?;
    }
    write_block(file, &state.into_bytes())
}

/// Refuse une autre machine que celle décrite par `identity`.
pub fn read_parts(file: &mut impl Read, identity: &[u64]) -> Result<Parts, Error> {
    if read_array(file)? != MAGIC || read_array(file)? != FORMAT.to_le_bytes() {
        return Err(Error::ForeignPause);
    }
    for number in identity {
        if read_array(file)? != number.to_le_bytes() {
            return Err(Error::ForeignPause);
        }
    }
    let mut state = Archive::loading(read_block(file)?);
    let mut parts = Parts::default();
    parts.store(&mut state)?;
    Ok(parts)
}

fn write_block(file: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    file.write_all(&(bytes.len() as u64).to_le_bytes())?;
    file.write_all(bytes)
}

fn read_block(file: &mut impl Read) -> io::Result<Vec<u8>> {
    let len = u64::from_le_bytes(read_array(file)?);
    let mut bytes = Vec::new();
    let read = file.take(len.min(MARGIN)).read_to_end(&mut bytes)?;
    if read as u64 == len {
        Ok(bytes)
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

fn read_array<const N: usize>(file: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Écrit les pages qui ne sont pas vides, regroupées.
pub fn write_memory(file: &mut impl Write, memory: &GuestMemoryMmap) -> io::Result<()> {
    let mut chunk = vec![0; CHUNK];
    for region in memory.iter() {
        for start in (0..region.len()).step_by(CHUNK) {
            let len = (region.len() - start).min(CHUNK as u64) as usize;
            let chunk = &mut chunk[..len];
            region
                .read_slice(chunk, MemoryRegionAddress(start))
                .map_err(io::Error::other)?;
            let pages: Vec<&[u8]> = chunk.chunks(PAGE).collect();
            let mut at = start;
            for run in pages.chunk_by(|a, b| is_empty(a) == is_empty(b)) {
                let len: usize = run.iter().map(|page| page.len()).sum();
                if !is_empty(run[0]) {
                    file.write_all(&at.to_le_bytes())?;
                    write_block(file, &chunk[(at - start) as usize..][..len])?;
                }
                at += len as u64;
            }
        }
        file.write_all(&END.to_le_bytes())?;
    }
    Ok(())
}

fn is_empty(page: &[u8]) -> bool {
    static ZEROS: [u8; PAGE] = [0; PAGE];
    page == &ZEROS[..page.len()]
}

/// Remplit une mémoire neuve, donc déjà vide.
pub fn read_memory(file: &mut impl Read, memory: &GuestMemoryMmap) -> io::Result<()> {
    let mut chunk = vec![0; CHUNK];
    for region in memory.iter() {
        loop {
            let at = u64::from_le_bytes(read_array(file)?);
            if at == END {
                break;
            }
            let len = u64::from_le_bytes(read_array(file)?) as usize;
            let content = chunk.get_mut(..len).ok_or(io::ErrorKind::InvalidData)?;
            file.read_exact(content)?;
            region
                .write_slice(content, MemoryRegionAddress(at))
                .map_err(io::Error::other)?;
        }
    }
    Ok(())
}

pub fn open(path: &Path) -> io::Result<BufReader<File>> {
    Ok(BufReader::with_capacity(CHUNK, File::open(path)?))
}

#[cfg(test)]
mod tests {
    use vm_memory::GuestAddress;

    use super::*;

    fn memory() -> GuestMemoryMmap {
        // Deux zones, dont une plus petite qu'un morceau.
        let ranges = [
            (GuestAddress(0), 3 * CHUNK),
            (GuestAddress(1 << 32), 5 * PAGE),
        ];
        GuestMemoryMmap::from_ranges(&ranges).unwrap()
    }

    #[test]
    fn memory_comes_back_without_its_empty_pages() {
        let from = memory();
        let places = [
            0,
            PAGE as u64 * 7 + 5,
            CHUNK as u64 - 1,
            (1 << 32) + 5 * PAGE as u64 - 2,
        ];
        for (value, at) in (1u16..).zip(places) {
            from.write_slice(&value.to_le_bytes(), GuestAddress(at))
                .unwrap();
        }
        let mut file = Vec::new();
        write_memory(&mut file, &from).unwrap();
        assert!(file.len() < 6 * PAGE, "{} octets", file.len());

        let to = memory();
        read_memory(&mut file.as_slice(), &to).unwrap();
        for (start, len) in [(0, 3 * CHUNK), (1 << 32, 5 * PAGE)] {
            let mut contents = [vec![0; len], vec![0; len]];
            for (memory, content) in [&from, &to].into_iter().zip(&mut contents) {
                memory.read_slice(content, GuestAddress(start)).unwrap();
            }
            assert!(contents[0] == contents[1]);
        }
        for len in [0, 8, 20, file.len() - 1] {
            assert!(read_memory(&mut &file[..len], &memory()).is_err());
        }
    }

    #[test]
    fn another_machine_is_refused() {
        let mut parts = Parts {
            time: 7,
            vcpus: vec![vec![1, 2], vec![3]],
            ports: vec![4],
            mmio: Vec::new(),
        };
        let mut file = Vec::new();
        write_parts(&mut file, &[1, 2], &mut parts).unwrap();
        let read = read_parts(&mut file.as_slice(), &[1, 2]).unwrap();
        assert_eq!(
            (read.time, read.vcpus, read.ports),
            (7, parts.vcpus, vec![4])
        );
        assert!(matches!(
            read_parts(&mut file.as_slice(), &[1, 3]),
            Err(Error::ForeignPause)
        ));
        for len in 0..file.len() {
            assert!(read_parts(&mut &file[..len], &[1, 2]).is_err());
        }
    }
}
