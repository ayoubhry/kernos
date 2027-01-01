//! VirtIO-Block : disque virtuel.

use std::io;

use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

use super::VirtioDevice;
use super::queue::{Chain, Queue, Segment};
use crate::disk::{DiskImage, SECTOR_SIZE};
use crate::state::{self, Archive};

const FEATURE_SEGMENT_MAX: u64 = 1 << 2;
const FEATURE_READ_ONLY: u64 = 1 << 5;
const FEATURE_FLUSH: u64 = 1 << 9;

const REQUEST_READ: u32 = 0;
const REQUEST_WRITE: u32 = 1;
const REQUEST_FLUSH: u32 = 4;
const HEADER_LEN: u32 = 16;

const STATUS_OK: u8 = 0;
const STATUS_IO_ERROR: u8 = 1;
const STATUS_UNSUPPORTED: u8 = 2;

/// Taille des transferts entre le fichier et la RAM invité.
const BUFFER_LEN: usize = 256 * 1024;

pub struct Block {
    disk: DiskImage,
    buffer: Vec<u8>,
}

impl Block {
    pub fn new(disk: DiskImage) -> Self {
        Self {
            disk,
            buffer: vec![0; BUFFER_LEN],
        }
    }

    /// Exécute la requête ; renvoie son statut et le nombre d'octets lus.
    fn execute(
        &mut self,
        memory: &GuestMemoryMmap,
        readable: &mut Vec<Segment>,
        writable: &[Segment],
    ) -> io::Result<(u8, u32)> {
        let header = take_front(readable, HEADER_LEN).ok_or(io::ErrorKind::InvalidData)?;
        let mut bytes = [0; HEADER_LEN as usize];
        let mut filled = 0;
        for segment in header {
            let end = filled + segment.len as usize;
            read_guest(memory, segment.addr, &mut bytes[filled..end])?;
            filled = end;
        }
        let kind = u32::from_le_bytes(bytes[..4].try_into().expect("4 octets"));
        let sector = u64::from_le_bytes(bytes[8..].try_into().expect("8 octets"));

        match kind {
            REQUEST_READ => {
                let (mut offset, len) = self.locate(sector, writable)?;
                let pieces: Vec<_> = pieces(writable).collect();
                for (batch, batch_len) in batches(&pieces) {
                    let data = &mut self.buffer[..batch_len];
                    self.disk.read_at(offset, data)?;
                    let mut rest = &*data;
                    for piece in batch {
                        let (part, others) = rest.split_at(piece.len as usize);
                        memory
                            .write_slice(part, piece.addr)
                            .map_err(io::Error::other)?;
                        rest = others;
                    }
                    offset += batch_len as u64;
                }
                Ok((STATUS_OK, len))
            }
            REQUEST_WRITE => {
                if self.disk.is_read_only() {
                    return Err(io::ErrorKind::ReadOnlyFilesystem.into());
                }
                let (mut offset, _) = self.locate(sector, readable)?;
                let pieces: Vec<_> = pieces(readable).collect();
                for (batch, batch_len) in batches(&pieces) {
                    let data = &mut self.buffer[..batch_len];
                    let mut filled = 0;
                    for piece in batch {
                        let end = filled + piece.len as usize;
                        read_guest(memory, piece.addr, &mut data[filled..end])?;
                        filled = end;
                    }
                    self.disk.write_at(offset, data)?;
                    offset += batch_len as u64;
                }
                Ok((STATUS_OK, 0))
            }
            REQUEST_FLUSH if self.disk.is_read_only() => Ok((STATUS_OK, 0)),
            REQUEST_FLUSH => self.disk.flush().map(|()| (STATUS_OK, 0)),
            _ => Ok((STATUS_UNSUPPORTED, 0)),
        }
    }

    /// Position en octets et longueur d'un transfert, s'il tient sur le disque.
    fn locate(&self, sector: u64, segments: &[Segment]) -> io::Result<(u64, u32)> {
        let len: u64 = segments.iter().map(|s| u64::from(s.len)).sum();
        let end = sector.checked_add(len / SECTOR_SIZE);
        if !len.is_multiple_of(SECTOR_SIZE) || end.is_none_or(|end| end > self.disk.sectors()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let len = u32::try_from(len).map_err(io::Error::other)?;
        Ok((sector * SECTOR_SIZE, len))
    }
}

impl VirtioDevice for Block {
    const DEVICE_TYPE: u16 = 2;
    const PCI_CLASS: u32 = 0x01_8000;
    const QUEUE_COUNT: usize = 1;

    fn features(&self) -> u64 {
        let read_only = if self.disk.is_read_only() {
            FEATURE_READ_ONLY
        } else {
            0
        };
        FEATURE_SEGMENT_MAX | FEATURE_FLUSH | read_only
    }

    fn config(&self) -> Vec<u8> {
        // L'en-tête et le statut occupent chacun un descripteur.
        const SEGMENT_MAX: u32 = Queue::MAX_SIZE as u32 - 2;
        let mut config = self.disk.sectors().to_le_bytes().to_vec();
        config.extend(0u32.to_le_bytes()); // taille maximale d'un segment : libre
        config.extend(SEGMENT_MAX.to_le_bytes());
        config
    }

    fn handle(&mut self, _queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32 {
        let mut readable = chain.readable.clone();
        let mut writable = chain.writable.clone();
        // Le statut est toujours le tout dernier octet à écrire.
        let Some(status_addr) = take_last_byte(&mut writable) else {
            return 0;
        };
        // Une requête impossible revient en erreur d'E/S, sans arrêter la VM.
        let (status, read) = self
            .execute(memory, &mut readable, &writable)
            .unwrap_or((STATUS_IO_ERROR, 0));
        match memory.write_obj(status, status_addr) {
            Ok(()) => read + 1,
            Err(_) => 0,
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.disk.store(state)
    }
}

fn read_guest(memory: &GuestMemoryMmap, addr: GuestAddress, data: &mut [u8]) -> io::Result<()> {
    memory.read_slice(data, addr).map_err(io::Error::other)
}

/// Retire les `len` premiers octets, même répartis sur plusieurs segments.
fn take_front(segments: &mut Vec<Segment>, mut len: u32) -> Option<Vec<Segment>> {
    let mut taken = Vec::new();
    while len > 0 {
        let first = segments.first_mut()?;
        let part = first.len.min(len);
        taken.push(Segment {
            len: part,
            ..*first
        });
        len -= part;
        first.addr.0 = first.addr.0.checked_add(part.into())?;
        first.len -= part;
        if first.len == 0 {
            segments.remove(0);
        }
    }
    Some(taken)
}

fn take_last_byte(segments: &mut Vec<Segment>) -> Option<GuestAddress> {
    let last = segments.last_mut()?;
    last.len = last.len.checked_sub(1)?;
    let addr = last.addr.0.checked_add(last.len.into())?;
    if last.len == 0 {
        segments.pop();
    }
    Some(GuestAddress(addr))
}

/// Découpe les segments en morceaux qui tiennent dans le tampon.
fn pieces(segments: &[Segment]) -> impl Iterator<Item = Segment> {
    segments.iter().flat_map(|segment| {
        (0..segment.len).step_by(BUFFER_LEN).map(|offset| Segment {
            // Une adresse qui déborde sera refusée par la RAM invité.
            addr: GuestAddress(segment.addr.0.wrapping_add(offset.into())),
            len: (segment.len - offset).min(BUFFER_LEN as u32),
        })
    })
}

/// Regroupe les morceaux qui tiennent ensemble dans le tampon, avec leur longueur
/// totale, pour un seul accès au fichier : la mémoire d'un invité est souvent
/// éparpillée page par page.
fn batches(pieces: &[Segment]) -> impl Iterator<Item = (&[Segment], usize)> {
    let mut rest = pieces;
    std::iter::from_fn(move || {
        let (mut count, mut len) = (0, 0);
        for piece in rest {
            if count > 0 && len + piece.len as usize > BUFFER_LEN {
                break;
            }
            count += 1;
            len += piece.len as usize;
        }
        let (batch, others) = rest.split_at(count);
        rest = others;
        (count > 0).then_some((batch, len))
    })
}

#[cfg(test)]
mod tests {
    use super::super::queue::tests::Driver;
    use super::*;
    use crate::disk::tests::TempDisk;

    const HEADER: u64 = 0x5000;
    const DATA: u64 = 0x8000;
    const STATUS: u64 = 0x7000;

    fn request(block: &mut Block, driver: &mut Driver, kind: u32, sector: u64, len: u32) -> u8 {
        let memory = driver.memory.clone();
        memory.write_obj(kind, GuestAddress(HEADER)).unwrap();
        memory.write_obj(sector, GuestAddress(HEADER + 8)).unwrap();
        memory.write_obj(0xEEu8, GuestAddress(STATUS)).unwrap();
        let to_guest = kind == REQUEST_READ;
        // En-tête et données volontairement coupés en deux segments.
        driver.submit(&[
            (HEADER, 6, false),
            (HEADER + 6, 10, false),
            (DATA, 100, to_guest),
            (DATA + 100, len - 100, to_guest),
            (STATUS, 1, true),
        ]);
        let chain = driver.queue.pop(&memory).unwrap().unwrap();
        block.handle(0, &memory, &chain);
        memory.read_obj(GuestAddress(STATUS)).unwrap()
    }

    #[test]
    fn data_survives_reopening() {
        let disk = TempDisk::new("persistance", 1 << 20);
        let mut driver = Driver::new();
        let pattern: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();

        let mut block = Block::new(DiskImage::open(&disk.0, false).unwrap());
        let data = GuestAddress(DATA);
        driver.memory.write_slice(&pattern, data).unwrap();
        let status = request(&mut block, &mut driver, REQUEST_WRITE, 7, 1024);
        assert_eq!(status, STATUS_OK);
        drop(block);

        let mut block = Block::new(DiskImage::open(&disk.0, true).unwrap());
        driver.memory.write_slice(&[0; 1024], data).unwrap();
        let status = request(&mut block, &mut driver, REQUEST_READ, 7, 1024);
        assert_eq!(status, STATUS_OK);
        let mut read = vec![0; 1024];
        driver.memory.read_slice(&mut read, data).unwrap();
        assert_eq!(read, pattern);

        // Disque en lecture seule, puis accès au-delà de la fin.
        let status = request(&mut block, &mut driver, REQUEST_WRITE, 0, 512);
        assert_eq!(status, STATUS_IO_ERROR);
        for sector in [2047, u64::MAX] {
            let status = request(&mut block, &mut driver, REQUEST_READ, sector, 1024);
            assert_eq!(status, STATUS_IO_ERROR);
        }
        let status = request(&mut block, &mut driver, 99, 0, 512);
        assert_eq!(status, STATUS_UNSUPPORTED);
    }

    #[test]
    fn scattered_memory_keeps_its_order() {
        let disk = TempDisk::new("eparpille", 1 << 20);
        let mut block = Block::new(DiskImage::open(&disk.0, false).unwrap());
        let mut driver = Driver::new();
        let memory = driver.memory.clone();
        // Dans le désordre, et plus que le tampon en tout comme en un seul segment.
        let parts = [
            (0x9_0000, 4096),
            (0x1_0000, 300 << 10),
            (0x8000, 512),
            (0xA_0001, 100 << 10),
            (0x8_0000, 1536),
        ];
        let mut run = |kind, round: u32| {
            memory.write_obj(kind, GuestAddress(HEADER)).unwrap();
            memory.write_obj(3u64, GuestAddress(HEADER + 8)).unwrap();
            let mut seen = Vec::new();
            let mut segments = vec![(HEADER, 16, false)];
            for (addr, len) in parts {
                let bytes: Vec<u8> = (0..len)
                    .map(|i| ((i * 7 + len) % 251 * round) as u8)
                    .collect();
                memory.write_slice(&bytes, GuestAddress(addr)).unwrap();
                segments.push((addr, len, kind == REQUEST_READ));
            }
            segments.push((STATUS, 1, true));
            driver.submit(&segments);
            let chain = driver.queue.pop(&memory).unwrap().unwrap();
            block.handle(0, &memory, &chain);
            assert_eq!(
                memory.read_obj::<u8>(GuestAddress(STATUS)).unwrap(),
                STATUS_OK
            );
            for (addr, len) in parts {
                let mut bytes = vec![0; len as usize];
                memory.read_slice(&mut bytes, GuestAddress(addr)).unwrap();
                seen.extend(bytes);
            }
            seen
        };
        let written = run(REQUEST_WRITE, 1);
        assert!(run(REQUEST_READ, 0) == written);
        drop(block);
        let mut stored = vec![0; written.len()];
        let mut image = DiskImage::open(&disk.0, true).unwrap();
        image.read_at(3 * 512, &mut stored).unwrap();
        assert!(stored == written);
    }

    #[test]
    fn creation_never_overwrites() {
        let disk = TempDisk::new("creation", 1 << 20);
        let error = DiskImage::create(&disk.0, 1 << 20).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(DiskImage::create(&disk.0.with_extension("autre"), 100).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_writable_disk_has_a_single_owner() {
        let disk = TempDisk::new("exclusif", 1 << 20);
        let _owner = DiskImage::open(&disk.0, false).unwrap();
        assert!(DiskImage::open(&disk.0, false).is_err());
        assert!(DiskImage::open(&disk.0, true).is_err());
    }
}
