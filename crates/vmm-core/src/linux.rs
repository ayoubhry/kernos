//! Démarrage direct d'un noyau Linux (bzImage) par le protocole de boot 64 bits.

use vm_memory::GuestMemoryMmap;

use crate::acpi;
use crate::machine::{Error, LinuxBoot};
use crate::memory::{self, write};

pub const BOOT_PARAMS_ADDR: u64 = 0x7000;
const CMDLINE_ADDR: u64 = 0x2_0000;
const KERNEL_ADDR: u64 = 0x10_0000;
const PAGE_SIZE: u64 = 0x1000;
/// L'entrée 64 bits suit de 512 octets le début du noyau protégé.
const ENTRY_64_OFFSET: u64 = 0x200;

/// Champs de l'en-tête, au même décalage dans le fichier et dans `boot_params`.
mod header {
    pub const START: usize = 0x1F1;
    pub const SETUP_SECTORS: usize = 0x1F1;
    pub const JUMP_LEN: usize = 0x201;
    pub const MAGIC: usize = 0x202;
    pub const VERSION: usize = 0x206;
    pub const LOADER_TYPE: usize = 0x210;
    pub const INITRD_ADDR: usize = 0x218;
    pub const INITRD_LEN: usize = 0x21C;
    pub const CMDLINE_ADDR: usize = 0x228;
    pub const INITRD_ADDR_MAX: usize = 0x22C;
    pub const XLOAD_FLAGS: usize = 0x236;
    pub const CMDLINE_MAX: usize = 0x238;
    pub const PREFERRED_ADDR: usize = 0x258;
    pub const INIT_SIZE: usize = 0x260;
    pub const END: usize = 0x264;
}

/// Champs propres à `boot_params` (la « zero page »).
const PARAM_RSDP_ADDR: usize = 0x070;
const PARAM_E820_COUNT: usize = 0x1E8;
const PARAM_E820_TABLE: usize = 0x2D0;
const E820_RAM: u32 = 1;

/// Charge tout en RAM et renvoie l'adresse d'entrée du noyau.
pub fn load(
    memory: &GuestMemoryMmap,
    cpus: u32,
    LinuxBoot {
        kernel,
        initrd,
        cmdline,
    }: LinuxBoot,
) -> Result<u64, Error> {
    let image = BzImage::parse(kernel)?;
    let low_ram_end = memory::low_ram_end(memory);

    // Le noyau se décompresse à son adresse préférée, au-dessus de sa copie.
    let kernel_end = (image.preferred_addr.max(KERNEL_ADDR) + image.init_size)
        .max(KERNEL_ADDR + image.payload.len() as u64);
    if kernel_end > low_ram_end {
        return Err(Error::GuestImageTooLarge);
    }
    write(memory, KERNEL_ADDR, image.payload)?;

    if cmdline.len() > image.cmdline_max || cmdline.contains('\0') {
        return Err(Error::InvalidCommandLine);
    }
    write(memory, CMDLINE_ADDR, &[cmdline.as_bytes(), &[0]].concat())?;

    let mut params = [0; PAGE_SIZE as usize];
    // La longueur de l'en-tête est codée dans l'instruction de saut.
    let header_end = (header::MAGIC + usize::from(kernel[header::JUMP_LEN])).max(header::END);
    let source = kernel
        .get(header::START..header_end)
        .ok_or(Error::InvalidKernel("en-tête tronqué"))?;
    params[header::START..header_end].copy_from_slice(source);
    let mut put = |offset: usize, bytes: &[u8]| {
        params[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(header::LOADER_TYPE, &[0xFF]);
    put(header::CMDLINE_ADDR, &(CMDLINE_ADDR as u32).to_le_bytes());
    put(PARAM_RSDP_ADDR, &acpi::RSDP_ADDR.to_le_bytes());

    if let Some(initrd) = initrd {
        let len = initrd.len() as u64;
        // Le plus haut possible, pour laisser le noyau s'étendre.
        let addr = low_ram_end
            .min(image.initrd_addr_max + 1)
            .checked_sub(len)
            .map(|addr| addr & !(PAGE_SIZE - 1))
            .filter(|&addr| addr >= kernel_end)
            .ok_or(Error::GuestImageTooLarge)?;
        write(memory, addr, initrd)?;
        put(header::INITRD_ADDR, &(addr as u32).to_le_bytes());
        put(header::INITRD_LEN, &(len as u32).to_le_bytes());
    }

    let e820 = memory::usable_ranges(memory);
    put(PARAM_E820_COUNT, &[e820.len() as u8]);
    for (i, (start, len)) in e820.into_iter().enumerate() {
        let entry = PARAM_E820_TABLE + i * 20;
        put(entry, &start.to_le_bytes());
        put(entry + 8, &len.to_le_bytes());
        put(entry + 16, &E820_RAM.to_le_bytes());
    }
    write(memory, BOOT_PARAMS_ADDR, &params)?;
    write(memory, acpi::RSDP_ADDR, &acpi::build_tables(cpus))?;
    Ok(KERNEL_ADDR + ENTRY_64_OFFSET)
}

struct BzImage<'a> {
    payload: &'a [u8],
    preferred_addr: u64,
    init_size: u64,
    initrd_addr_max: u64,
    cmdline_max: usize,
}

impl<'a> BzImage<'a> {
    fn parse(kernel: &'a [u8]) -> Result<Self, Error> {
        /// Version 2.12, qui introduit `xloadflags`.
        const MIN_VERSION: u16 = 0x020C;
        const HAS_64_BIT_ENTRY: u16 = 1;

        if kernel.len() < header::END || &kernel[header::MAGIC..][..4] != b"HdrS" {
            return Err(Error::InvalidKernel("ce n'est pas un bzImage x86"));
        }
        let u16_at = |at: usize| u16::from_le_bytes([kernel[at], kernel[at + 1]]);
        let u32_at = |at: usize| u32::from(u16_at(at)) | u32::from(u16_at(at + 2)) << 16;
        let u64_at = |at: usize| u64::from(u32_at(at)) | u64::from(u32_at(at + 4)) << 32;

        if u16_at(header::VERSION) < MIN_VERSION
            || u16_at(header::XLOAD_FLAGS) & HAS_64_BIT_ENTRY == 0
        {
            return Err(Error::InvalidKernel("aucun point d'entrée 64 bits"));
        }
        // Zéro signifie quatre secteurs, pour des raisons historiques.
        let setup_sectors = match kernel[header::SETUP_SECTORS] {
            0 => 4,
            n => usize::from(n),
        };
        let payload = kernel
            .get((setup_sectors + 1) * 512..)
            .filter(|payload| !payload.is_empty())
            .ok_or(Error::InvalidKernel("fichier tronqué"))?;
        Ok(Self {
            payload,
            preferred_addr: u64_at(header::PREFERRED_ADDR),
            init_size: u32_at(header::INIT_SIZE).into(),
            initrd_addr_max: u32_at(header::INITRD_ADDR_MAX).into(),
            cmdline_max: u32_at(header::CMDLINE_MAX) as usize,
        })
    }
}

#[cfg(test)]
mod tests {
    use vm_memory::{Bytes, GuestAddress};

    use super::*;

    fn kernel() -> Vec<u8> {
        let mut k = vec![0; 3 * 512];
        k[header::SETUP_SECTORS] = 1;
        k[header::JUMP_LEN] = 0x6A;
        k[header::MAGIC..][..4].copy_from_slice(b"HdrS");
        k[header::VERSION..][..2].copy_from_slice(&0x020Fu16.to_le_bytes());
        k[header::XLOAD_FLAGS] = 1;
        k[header::CMDLINE_MAX..][..4].copy_from_slice(&64u32.to_le_bytes());
        k[header::INITRD_ADDR_MAX..][..4].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
        k[header::PREFERRED_ADDR..][..8].copy_from_slice(&0x100_0000u64.to_le_bytes());
        k[header::INIT_SIZE..][..4].copy_from_slice(&0x10_0000u32.to_le_bytes());
        k[2 * 512..].fill(0xCC);
        k
    }

    fn boot<'a>(kernel: &'a [u8], initrd: Option<&'a [u8]>, cmdline: &'a str) -> LinuxBoot<'a> {
        LinuxBoot {
            kernel,
            initrd,
            cmdline,
        }
    }

    fn read_u32(memory: &GuestMemoryMmap, addr: u64) -> u32 {
        memory.read_obj(GuestAddress(addr)).unwrap()
    }

    #[test]
    fn places_kernel_initrd_and_parameters() {
        let memory = memory::allocate(64).unwrap();
        let entry = load(
            &memory,
            1,
            boot(&kernel(), Some(&[0xAB; 5000]), "console=ttyS0"),
        )
        .unwrap();
        assert_eq!(entry, 0x10_0200);
        assert_eq!(read_u32(&memory, KERNEL_ADDR), 0xCCCC_CCCC);

        let param = |offset: usize| read_u32(&memory, BOOT_PARAMS_ADDR + offset as u64);
        let initrd = param(header::INITRD_ADDR);
        assert_eq!(initrd, (64 << 20) - 0x2000);
        assert_eq!(param(header::INITRD_LEN), 5000);
        assert_eq!(read_u32(&memory, initrd.into()), 0xABAB_ABAB);
        assert_eq!(param(PARAM_E820_COUNT) & 0xFF, 2);
    }

    #[test]
    fn rejects_unusable_input() {
        let memory = memory::allocate(64).unwrap();
        assert!(matches!(
            load(&memory, 1, boot(b"MZ", None, "")),
            Err(Error::InvalidKernel(_))
        ));
        assert!(matches!(
            load(&memory, 1, boot(&kernel(), None, &"x".repeat(65))),
            Err(Error::InvalidCommandLine)
        ));
        let small = memory::allocate(16).unwrap();
        assert!(matches!(
            load(&small, 1, boot(&kernel(), None, "")),
            Err(Error::GuestImageTooLarge)
        ));
    }
}
