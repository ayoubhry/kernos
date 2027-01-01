//! Disposition de la RAM invité.

use std::ops::Range;

use vm_memory::{
    Address, Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion,
};

use crate::machine::Error;

const MIB: u64 = 1 << 20;
/// La plage [3 Gio, 4 Gio) reste libre pour le MMIO (PCI, APIC, firmware).
pub const MMIO_HOLE_START: u64 = 3 << 30;
const MMIO_HOLE_END: u64 = 4 << 30;
/// Fin de la fenêtre où l'invité place les BAR PCI ; le firmware UEFI de Cloud
/// Hypervisor suppose cette valeur.
pub const PCI_WINDOW_END: u64 = 0xF800_0000;
/// Fin de la mémoire conventionnelle annoncée à l'invité.
const LOW_MEMORY_END: u64 = 0x9_FC00;
const HIGH_MEMORY_START: u64 = MIB;

fn ram_layout(memory_mib: u64) -> Option<Vec<(GuestAddress, usize)>> {
    let size = memory_mib.checked_mul(MIB).filter(|&size| size > 0)?;
    let low = size.min(MMIO_HOLE_START);
    let mut ranges = vec![(GuestAddress(0), usize::try_from(low).ok()?)];
    if size > low {
        ranges.push((
            GuestAddress(MMIO_HOLE_END),
            usize::try_from(size - low).ok()?,
        ));
    }
    Some(ranges)
}

pub fn allocate(memory_mib: u64) -> Result<GuestMemoryMmap, Error> {
    let layout = ram_layout(memory_mib).ok_or(Error::InvalidMemorySize(memory_mib))?;
    GuestMemoryMmap::from_ranges(&layout).map_err(|e| Error::Allocation(e.to_string()))
}

const HIGH_WINDOW_LEN: u64 = 32 << 30;

/// Deuxième fenêtre pour les BAR PCI, après toute la RAM. C'est celle que choisit le
/// firmware UEFI, qui laisse son contenu aller dans le cache des processeurs.
pub fn high_window(memory: &GuestMemoryMmap) -> Range<u64> {
    let start = (memory.last_addr().raw_value() + 1).max(MMIO_HOLE_END);
    start..start + HIGH_WINDOW_LEN
}

/// Fin de la RAM située sous le trou MMIO.
pub fn low_ram_end(memory: &GuestMemoryMmap) -> u64 {
    let region = memory.iter().next();
    region.map_or(0, |region| region.last_addr().raw_value() + 1)
}

/// Plages (adresse, taille) dont l'invité peut disposer librement. Les tables
/// ACPI occupent le vide laissé avant 1 Mio.
pub fn usable_ranges(memory: &GuestMemoryMmap) -> Vec<(u64, u64)> {
    let mut ranges = vec![
        (0, LOW_MEMORY_END),
        (HIGH_MEMORY_START, low_ram_end(memory) - HIGH_MEMORY_START),
    ];
    let above_hole = memory.iter().skip(1);
    ranges.extend(above_hole.map(|region| (region.start_addr().raw_value(), region.len())));
    ranges
}

pub fn write(memory: &GuestMemoryMmap, addr: u64, bytes: &[u8]) -> Result<(), Error> {
    memory
        .write_slice(bytes, GuestAddress(addr))
        .map_err(|_| Error::GuestImageTooLarge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_ram_is_contiguous() {
        assert_eq!(ram_layout(64), Some(vec![(GuestAddress(0), 64 << 20)]));
        assert_eq!(ram_layout(3072), Some(vec![(GuestAddress(0), 3 << 30)]));
    }

    #[test]
    fn large_ram_skips_the_mmio_hole() {
        assert_eq!(
            ram_layout(8192),
            Some(vec![
                (GuestAddress(0), 3 << 30),
                (GuestAddress(4 << 30), 5 << 30),
            ])
        );
    }

    #[test]
    fn rejects_impossible_sizes() {
        assert_eq!(ram_layout(0), None);
        assert_eq!(ram_layout(u64::MAX), None);
    }
}
