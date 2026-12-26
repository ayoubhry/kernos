//! Démarrage d'un firmware UEFI par le protocole PVH : un exécutable ELF chargé
//! en RAM, qui reçoit l'adresse d'une structure `hvm_start_info`.
//!
//! C'est le format des versions d'EDK2 destinées à Cloud Hypervisor. Celles de
//! QEMU attendent un tout autre matériel et ne sont pas prises en charge.

use vm_memory::GuestMemoryMmap;

use crate::machine::Error;
use crate::{acpi, memory};

/// Adresse de `hvm_start_info`, suivie de la carte mémoire.
pub const START_INFO_ADDR: u64 = 0x6000;
const START_INFO_LEN: u64 = 56;
const START_INFO_MAGIC: u32 = 0x336E_C578;
const MEMORY_MAP_RAM: u32 = 1;
/// Le firmware se décompresse vers 8 Mio, puis alloue le reste.
const MIN_MEMORY: u64 = 128 << 20;

/// Charge tout en RAM et renvoie l'adresse d'entrée, en mode protégé 32 bits.
pub fn load(memory: &GuestMemoryMmap, cpus: u32, image: &[u8]) -> Result<u32, Error> {
    if memory::low_ram_end(memory) < MIN_MEMORY {
        return Err(Error::FirmwareNeedsMemory(MIN_MEMORY >> 20));
    }
    let elf = Elf::parse(image)?;
    for (addr, bytes) in &elf.segments {
        memory::write(memory, *addr, bytes)?;
    }

    let ranges = memory::usable_ranges(memory);
    let mut info = Vec::new();
    for field in [START_INFO_MAGIC, 1, 0, 0] {
        info.extend(field.to_le_bytes()); // signature, version, options, modules
    }
    let map_addr = START_INFO_ADDR + START_INFO_LEN;
    for address in [0, 0, acpi::RSDP_ADDR, map_addr] {
        info.extend(address.to_le_bytes()); // modules, ligne de commande, ACPI, carte
    }
    info.extend((ranges.len() as u32).to_le_bytes());
    info.extend(0u32.to_le_bytes());
    for (start, len) in ranges {
        info.extend(start.to_le_bytes());
        info.extend(len.to_le_bytes());
        info.extend(MEMORY_MAP_RAM.to_le_bytes());
        info.extend(0u32.to_le_bytes());
    }
    memory::write(memory, START_INFO_ADDR, &info)?;
    memory::write(memory, acpi::RSDP_ADDR, &acpi::build_tables(cpus))?;
    Ok(elf.entry)
}

struct Elf<'a> {
    /// Entrée annoncée par la note PVH.
    entry: u32,
    /// Adresse physique et contenu.
    segments: Vec<(u64, &'a [u8])>,
}

impl<'a> Elf<'a> {
    fn parse(image: &'a [u8]) -> Result<Self, Error> {
        const ELF64_LITTLE_ENDIAN: &[u8] = b"\x7FELF\x02\x01";
        const PROGRAM_HEADER_LEN: u64 = 56;
        const LOAD: u32 = 1;
        const NOTE: u32 = 4;

        if !image.starts_with(ELF64_LITTLE_ENDIAN) {
            return Err(Error::InvalidFirmware("ce n'est pas un ELF 64 bits"));
        }
        let table = u64_at(image, 32)?;
        let count = u32_at(image, 56)? & 0xFFFF;
        let mut entry = None;
        let mut segments = Vec::new();
        for i in 0..count {
            let header = table
                .checked_add(u64::from(i) * PROGRAM_HEADER_LEN)
                .ok_or(TRUNCATED)?;
            let header = slice(image, header, PROGRAM_HEADER_LEN)?;
            let bytes = || slice(image, u64_at(header, 8)?, u64_at(header, 32)?);
            match u32_at(header, 0)? {
                LOAD => segments.push((u64_at(header, 24)?, bytes()?)),
                NOTE => entry = entry.or(pvh_entry(bytes()?)?),
                _ => {}
            }
        }
        Ok(Self {
            entry: entry.ok_or(Error::InvalidFirmware("aucun point d'entrée PVH"))?,
            segments,
        })
    }
}

/// Cherche la note `XEN_ELFNOTE_PHYS32_ENTRY`.
fn pvh_entry(mut notes: &[u8]) -> Result<Option<u32>, Error> {
    const HEADER_LEN: usize = 12;
    const PHYS32_ENTRY: u32 = 18;

    while notes.len() >= HEADER_LEN {
        let name_len = u32_at(notes, 0)? as usize;
        let value_len = u32_at(notes, 4)? as usize;
        let kind = u32_at(notes, 8)?;
        let value_start = HEADER_LEN + name_len.next_multiple_of(4);
        let name = notes.get(HEADER_LEN..HEADER_LEN + name_len);
        if name == Some(b"Xen\0") && kind == PHYS32_ENTRY {
            return u32_at(notes, value_start).map(Some);
        }
        let end = value_start + value_len.next_multiple_of(4);
        notes = notes.get(end..).unwrap_or_default();
    }
    Ok(None)
}

const TRUNCATED: Error = Error::InvalidFirmware("fichier tronqué");

fn slice(bytes: &[u8], start: u64, len: u64) -> Result<&[u8], Error> {
    let range = || {
        let start = usize::try_from(start).ok()?;
        bytes.get(start..start.checked_add(usize::try_from(len).ok()?)?)
    };
    range().ok_or(TRUNCATED)
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, Error> {
    let bytes = slice(bytes, at as u64, 4)?;
    Ok(u32::from_le_bytes(bytes.try_into().expect("quatre octets")))
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64, Error> {
    let bytes = slice(bytes, at as u64, 8)?;
    Ok(u64::from_le_bytes(bytes.try_into().expect("huit octets")))
}

#[cfg(test)]
mod tests {
    use vm_memory::{Bytes, GuestAddress};

    use super::*;

    /// ELF avec un segment à 1 Mio et une note PVH.
    fn firmware() -> Vec<u8> {
        let mut image = vec![0; 256];
        let mut put = |at: usize, bytes: &[u8]| {
            image[at..at + bytes.len()].copy_from_slice(bytes);
        };
        put(0, b"\x7FELF\x02\x01");
        put(32, &64u64.to_le_bytes());
        put(56, &2u16.to_le_bytes());
        for (header, kind, offset, addr, len) in [
            (64, 1u32, 192u64, 0x10_0000u64, 64u64),
            (120, 4, 176, 0, 20),
        ] {
            put(header, &kind.to_le_bytes());
            put(header + 8, &offset.to_le_bytes());
            put(header + 24, &addr.to_le_bytes());
            put(header + 32, &len.to_le_bytes());
        }
        put(176, &[4, 0, 0, 0, 4, 0, 0, 0, 18, 0, 0, 0]);
        put(188, b"Xen\0");
        put(192, &0x10_0010u32.to_le_bytes());
        image
    }

    #[test]
    fn loads_segments_and_describes_memory() {
        let memory = memory::allocate(4096).unwrap();
        assert_eq!(load(&memory, 1, &firmware()).unwrap(), 0x10_0010);

        let read = |addr: u64| -> u64 { memory.read_obj(GuestAddress(addr)).unwrap() };
        assert_eq!(read(0x10_0000), 0x10_0010);
        assert_eq!(read(START_INFO_ADDR) as u32, START_INFO_MAGIC);
        assert_eq!(read(START_INFO_ADDR + 32), acpi::RSDP_ADDR);
        assert_eq!(read(START_INFO_ADDR + 48), 3, "nombre de plages");
        let map = read(START_INFO_ADDR + 40);
        assert_eq!((read(map), read(map + 24)), (0, 1 << 20));
        assert_eq!((read(map + 48), read(map + 56)), (4 << 30, 1 << 30));
    }

    #[test]
    fn rejects_unusable_input() {
        let memory = memory::allocate(128).unwrap();
        for (len, image) in [(0, firmware()), (150, firmware()), (200, firmware())] {
            assert!(matches!(
                load(&memory, 1, &image[..len]),
                Err(Error::InvalidFirmware(_))
            ));
        }
        let mut without_entry = firmware();
        without_entry[184] = 0;
        assert!(matches!(
            load(&memory, 1, &without_entry),
            Err(Error::InvalidFirmware(_))
        ));
        let small = memory::allocate(64).unwrap();
        assert!(matches!(
            load(&small, 1, &firmware()),
            Err(Error::FirmwareNeedsMemory(128))
        ));
    }
}
