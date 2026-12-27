//! File VirtIO « split » : descripteurs, anneau disponible, anneau utilisé.
//!
//! `virtio-queue` (rust-vmm) ne compile pas sous Windows. Tout ce qui est lu
//! ici vient de l'invité et n'est donc jamais supposé cohérent.

use std::sync::atomic::{Ordering, fence};

use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

use crate::state::{self, Archive, Stored, stored};

const DESCRIPTOR_NEXT: u16 = 1 << 0;
const DESCRIPTOR_WRITE: u16 = 1 << 1;
const AVAILABLE_NO_INTERRUPT: u16 = 1 << 0;
pub const NO_VECTOR: u16 = 0xFFFF;

/// La file décrite par l'invité est incohérente.
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidQueue;

/// Morceau de mémoire invité appartenant à une requête.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub addr: GuestAddress,
    pub len: u32,
}

impl Default for Segment {
    fn default() -> Self {
        Self {
            addr: GuestAddress(0),
            len: 0,
        }
    }
}

impl Stored for Segment {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.addr.0.store(state)?;
        self.len.store(state)
    }
}

/// Requête : ce que le périphérique lit, puis ce qu'il remplit.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Chain {
    head: u16,
    pub readable: Vec<Segment>,
    pub writable: Vec<Segment>,
}

impl Chain {
    /// Contenu envoyé par l'invité ; vide s'il est invalide ou dépasse `max`.
    pub fn read(&self, memory: &GuestMemoryMmap, max: usize) -> Vec<u8> {
        let mut data = Vec::new();
        for segment in &self.readable {
            let start = data.len();
            if start as u64 + u64::from(segment.len) > max as u64 {
                return Vec::new();
            }
            data.resize(start + segment.len as usize, 0);
            if memory.read_slice(&mut data[start..], segment.addr).is_err() {
                return Vec::new();
            }
        }
        data
    }

    /// Écrit ce qui tient dans la requête, et renvoie combien d'octets.
    pub fn write(&self, memory: &GuestMemoryMmap, data: &[u8]) -> u32 {
        let mut written = 0;
        for segment in &self.writable {
            let rest = &data[written..];
            let part = &rest[..rest.len().min(segment.len as usize)];
            if part.is_empty() || memory.write_slice(part, segment.addr).is_err() {
                break;
            }
            written += part.len();
        }
        written as u32
    }
}

pub struct Queue {
    pub size: u16,
    pub enabled: bool,
    pub descriptors: u64,
    pub available: u64,
    pub used: u64,
    pub msix_vector: u16,
    next_available: u16,
    next_used: u16,
}

stored!(Queue {
    size,
    enabled,
    descriptors,
    available,
    used,
    msix_vector,
    next_available,
    next_used,
});

impl Queue {
    pub const MAX_SIZE: u16 = 256;

    pub fn new() -> Self {
        Self {
            size: Self::MAX_SIZE,
            enabled: false,
            descriptors: 0,
            available: 0,
            used: 0,
            msix_vector: NO_VECTOR,
            next_available: 0,
            next_used: 0,
        }
    }

    pub fn pop(&mut self, memory: &GuestMemoryMmap) -> Result<Option<Chain>, InvalidQueue> {
        if !self.size.is_power_of_two() || self.size > Self::MAX_SIZE {
            return Err(InvalidQueue);
        }
        let available_index: u16 = memory
            .load(at(self.available, 2)?, Ordering::Acquire)
            .map_err(|_| InvalidQueue)?;
        match available_index.wrapping_sub(self.next_available) {
            0 => return Ok(None),
            n if n > self.size => return Err(InvalidQueue),
            _ => {}
        }
        let slot = u64::from(self.next_available % self.size);
        let head: u16 = read(memory, at(self.available, 4 + slot * 2)?)?;
        let chain = self.read_chain(memory, head)?;
        self.next_available = self.next_available.wrapping_add(1);
        Ok(Some(chain))
    }

    fn read_chain(&self, memory: &GuestMemoryMmap, head: u16) -> Result<Chain, InvalidQueue> {
        let mut chain = Chain {
            head,
            ..Chain::default()
        };
        let mut index = head;
        // Une chaîne plus longue que la file contient forcément une boucle.
        for _ in 0..self.size {
            if index >= self.size {
                return Err(InvalidQueue);
            }
            let descriptor = u64::from(index) * 16;
            let segment = Segment {
                addr: GuestAddress(read(memory, at(self.descriptors, descriptor)?)?),
                len: read(memory, at(self.descriptors, descriptor + 8)?)?,
            };
            let flags: u16 = read(memory, at(self.descriptors, descriptor + 12)?)?;
            if flags & DESCRIPTOR_WRITE != 0 {
                chain.writable.push(segment);
            } else if chain.writable.is_empty() {
                chain.readable.push(segment);
            } else {
                // La norme place tous les segments à lire en premier.
                return Err(InvalidQueue);
            }
            if flags & DESCRIPTOR_NEXT == 0 {
                return Ok(chain);
            }
            index = read(memory, at(self.descriptors, descriptor + 14)?)?;
        }
        Err(InvalidQueue)
    }

    /// Rend une requête à l'invité après y avoir écrit `written` octets, et
    /// indique s'il souhaite une interruption.
    pub fn push_used(
        &mut self,
        memory: &GuestMemoryMmap,
        chain: &Chain,
        written: u32,
    ) -> Result<bool, InvalidQueue> {
        let entry = 4 + u64::from(self.next_used % self.size) * 8;
        write(memory, at(self.used, entry)?, u32::from(chain.head))?;
        write(memory, at(self.used, entry + 4)?, written)?;
        self.next_used = self.next_used.wrapping_add(1);
        memory
            .store(self.next_used, at(self.used, 2)?, Ordering::Release)
            .map_err(|_| InvalidQueue)?;
        // L'index doit être visible avant de lire le souhait de l'invité, sans
        // quoi une interruption pourrait se perdre.
        fence(Ordering::SeqCst);
        let flags: u16 = memory
            .load(at(self.available, 0)?, Ordering::Relaxed)
            .map_err(|_| InvalidQueue)?;
        Ok(flags & AVAILABLE_NO_INTERRUPT == 0)
    }
}

/// Adresse invité `base + offset`, sans débordement.
fn at(base: u64, offset: u64) -> Result<GuestAddress, InvalidQueue> {
    base.checked_add(offset)
        .map(GuestAddress)
        .ok_or(InvalidQueue)
}

fn read<T: vm_memory::ByteValued>(
    memory: &GuestMemoryMmap,
    addr: GuestAddress,
) -> Result<T, InvalidQueue> {
    memory.read_obj(addr).map_err(|_| InvalidQueue)
}

fn write(memory: &GuestMemoryMmap, addr: GuestAddress, value: u32) -> Result<(), InvalidQueue> {
    memory.write_obj(value, addr).map_err(|_| InvalidQueue)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const DESCRIPTORS: u64 = 0x1000;
    const AVAILABLE: u64 = 0x2000;
    const USED: u64 = 0x3000;

    /// Côté pilote d'une file, pour les tests.
    pub struct Driver {
        pub memory: GuestMemoryMmap,
        pub queue: Queue,
        submitted: u16,
    }

    impl Driver {
        pub fn new() -> Self {
            let memory = GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 1 << 20)]).unwrap();
            let queue = Queue {
                size: 8,
                enabled: true,
                descriptors: DESCRIPTORS,
                available: AVAILABLE,
                used: USED,
                ..Queue::new()
            };
            Self {
                memory,
                queue,
                submitted: 0,
            }
        }

        pub fn descriptor(&self, index: u16, addr: u64, len: u32, flags: u16, next: u16) {
            let base = DESCRIPTORS + u64::from(index) * 16;
            let m = &self.memory;
            m.write_obj(addr, GuestAddress(base)).unwrap();
            m.write_obj(len, GuestAddress(base + 8)).unwrap();
            m.write_obj(flags, GuestAddress(base + 12)).unwrap();
            m.write_obj(next, GuestAddress(base + 14)).unwrap();
        }

        /// Soumet une chaîne formée de segments (adresse, longueur, à écrire).
        pub fn submit(&mut self, segments: &[(u64, u32, bool)]) {
            for (i, &(addr, len, writable)) in segments.iter().enumerate() {
                let next = if i + 1 < segments.len() {
                    DESCRIPTOR_NEXT
                } else {
                    0
                };
                let write = if writable { DESCRIPTOR_WRITE } else { 0 };
                self.descriptor(i as u16, addr, len, next | write, i as u16 + 1);
            }
            self.make_available(0);
        }

        pub fn make_available(&mut self, head: u16) {
            let slot = u64::from(self.submitted % self.queue.size);
            let m = &self.memory;
            m.write_obj(head, GuestAddress(AVAILABLE + 4 + slot * 2))
                .unwrap();
            self.submitted += 1;
            m.write_obj(self.submitted, GuestAddress(AVAILABLE + 2))
                .unwrap();
        }
    }

    #[test]
    fn requests_go_round_trip() {
        let mut driver = Driver::new();
        assert_eq!(driver.queue.pop(&driver.memory), Ok(None));
        // Plus de tours que la taille de l'anneau, pour en vérifier le bouclage.
        for round in 1..=20u16 {
            driver.submit(&[(0x5000, 16, false), (0x6000, 512, true)]);
            let chain = driver.queue.pop(&driver.memory).unwrap().unwrap();
            assert_eq!(chain.readable.len(), 1);
            assert_eq!(chain.writable[0].addr, GuestAddress(0x6000));
            let interrupt = driver.queue.push_used(&driver.memory, &chain, 512);
            assert_eq!(interrupt, Ok(true));
            let used: u16 = driver.memory.read_obj(GuestAddress(USED + 2)).unwrap();
            assert_eq!(used, round);
        }
    }

    #[test]
    fn hostile_queues_are_rejected() {
        // Chaîne qui boucle sur elle-même.
        let mut driver = Driver::new();
        driver.descriptor(0, 0x5000, 16, DESCRIPTOR_NEXT, 0);
        driver.make_available(0);
        assert_eq!(driver.queue.pop(&driver.memory), Err(InvalidQueue));

        // Descripteur hors de la table.
        let mut driver = Driver::new();
        driver.make_available(8);
        assert_eq!(driver.queue.pop(&driver.memory), Err(InvalidQueue));

        // Segment à lire après un segment à écrire.
        let mut driver = Driver::new();
        driver.submit(&[(0x5000, 16, true), (0x6000, 16, false)]);
        assert_eq!(driver.queue.pop(&driver.memory), Err(InvalidQueue));

        // Anneaux hors de la RAM.
        let mut driver = Driver::new();
        driver.queue.available = u64::MAX;
        assert_eq!(driver.queue.pop(&driver.memory), Err(InvalidQueue));
        driver.queue.available = 1 << 30;
        assert_eq!(driver.queue.pop(&driver.memory), Err(InvalidQueue));
    }
}
