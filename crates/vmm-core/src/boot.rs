//! État initial du processeur : mode réel 16 bits ou mode long 64 bits.

use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};
use vmm_hypervisor::{Regs, Result as HvResult, Segment, SpecialRegs, Table, Vcpu};

use crate::machine::Error;

const GDT_ADDR: u64 = 0x500;
const PML4_ADDR: u64 = 0x9000;
const PDPT_ADDR: u64 = 0xA000;
/// Quatre répertoires consécutifs, un par Gio.
const PD_ADDR: u64 = 0xB000;

const PAGE_PRESENT_WRITE: u64 = 0b11;
const PAGE_HUGE: u64 = 1 << 7;

const CR0_PE: u64 = 1 << 0;
const CR0_MP: u64 = 1 << 1;
const CR0_ET: u64 = 1 << 4;
const CR0_NE: u64 = 1 << 5;
const CR0_WP: u64 = 1 << 16;
const CR0_PG: u64 = 1 << 31;
const CR4_PAE: u64 = 1 << 5;
const EFER_LME: u64 = 1 << 8;
const EFER_LMA: u64 = 1 << 10;

/// Le bit 1 de RFLAGS vaut toujours 1.
const RFLAGS_RESERVED: u64 = 1 << 1;

/// Pile provisoire, sous les tables de pages.
const STACK_TOP: u64 = 0x8FF0;

const CODE_SELECTOR: u16 = 0x10;
const DATA_SELECTOR: u16 = 0x18;
/// Descripteurs aux emplacements imposés par le protocole de boot Linux.
const GDT: [u64; 4] = [0, 0, 0x00AF_9B00_0000_FFFF, 0x00CF_9300_0000_FFFF];

/// Démarre à `entry` (sous 64 Kio) avec des segments de base nulle.
pub fn enter_real_mode(vcpu: &mut dyn Vcpu, entry: u16) -> HvResult<()> {
    let data = Segment {
        limit: 0xFFFF,
        attributes: 0x93,
        ..Segment::default()
    };
    // Le reste vient de l'état de réinitialisation, déjà en mode réel.
    let special = SpecialRegs {
        cs: Segment {
            attributes: 0x9B,
            ..data
        },
        ds: data,
        es: data,
        ss: data,
        ..vcpu.special_regs()?
    };
    vcpu.set_special_regs(&special)?;
    vcpu.set_regs(&Regs {
        rip: entry.into(),
        rsp: entry.into(),
        rflags: RFLAGS_RESERVED,
        ..Regs::default()
    })
}

/// Démarre à `entry` en 32 bits, sans pagination ni interruptions : l'état prévu
/// par le protocole PVH. `argument` arrive dans RBX.
pub fn enter_protected_mode(vcpu: &mut dyn Vcpu, entry: u32, argument: u32) -> HvResult<()> {
    let data = Segment {
        base: 0,
        limit: 0xFFFF_FFFF,
        selector: DATA_SELECTOR,
        attributes: 0xC093,
    };
    // L'invité charge sa propre GDT avant de toucher à un sélecteur.
    vcpu.set_special_regs(&SpecialRegs {
        cs: Segment {
            selector: CODE_SELECTOR,
            attributes: 0xC09B,
            ..data
        },
        ds: data,
        es: data,
        fs: data,
        gs: data,
        ss: data,
        tr: Segment {
            limit: 0x67,
            attributes: 0x8B,
            ..Segment::default()
        },
        cr0: CR0_PE | CR0_ET,
        cr3: 0,
        cr4: 0,
        efer: 0,
        ..vcpu.special_regs()?
    })?;
    vcpu.set_regs(&Regs {
        rip: entry.into(),
        rbx: argument.into(),
        rflags: RFLAGS_RESERVED,
        ..Regs::default()
    })
}

/// Démarre à `entry` en 64 bits, les 4 premiers Gio étant mappés à l'identique.
///
/// `argument` arrive dans RSI, où Linux attend l'adresse de `boot_params`.
pub fn enter_long_mode(
    vcpu: &mut dyn Vcpu,
    memory: &GuestMemoryMmap,
    entry: u64,
    argument: u64,
) -> Result<(), Error> {
    write_table(memory, GDT_ADDR, GDT)?;
    write_table(memory, PML4_ADDR, [PDPT_ADDR | PAGE_PRESENT_WRITE])?;
    write_table(
        memory,
        PDPT_ADDR,
        (0..4).map(|i| (PD_ADDR + i * 0x1000) | PAGE_PRESENT_WRITE),
    )?;
    write_table(
        memory,
        PD_ADDR,
        (0..4 * 512).map(|i| (i << 21) | PAGE_PRESENT_WRITE | PAGE_HUGE),
    )?;

    let data = Segment {
        base: 0,
        limit: 0xFFFF_FFFF,
        selector: DATA_SELECTOR,
        attributes: 0xC093,
    };
    vcpu.set_special_regs(&SpecialRegs {
        cs: Segment {
            selector: CODE_SELECTOR,
            attributes: 0xA09B,
            ..data
        },
        ds: data,
        es: data,
        fs: data,
        gs: data,
        ss: data,
        // VT-x exige un TSS 64 bits « occupé » en mode long.
        tr: Segment {
            limit: 0x67,
            attributes: 0x8B,
            ..Segment::default()
        },
        ldtr: Segment {
            limit: 0xFFFF,
            attributes: 0x82,
            ..Segment::default()
        },
        gdtr: Table {
            base: GDT_ADDR,
            limit: size_of_val(&GDT) as u16 - 1,
        },
        // Pas encore d'IDT : toute exception provoque une triple faute.
        idtr: Table::default(),
        cr0: CR0_PE | CR0_MP | CR0_ET | CR0_NE | CR0_WP | CR0_PG,
        cr3: PML4_ADDR,
        cr4: CR4_PAE,
        efer: EFER_LME | EFER_LMA,
    })?;
    vcpu.set_regs(&Regs {
        rip: entry,
        rsp: STACK_TOP,
        rsi: argument,
        rflags: RFLAGS_RESERVED,
        ..Regs::default()
    })?;
    Ok(())
}

fn write_table(
    memory: &GuestMemoryMmap,
    addr: u64,
    entries: impl IntoIterator<Item = u64>,
) -> Result<(), Error> {
    let bytes: Vec<u8> = entries.into_iter().flat_map(u64::to_le_bytes).collect();
    memory
        .write_slice(&bytes, GuestAddress(addr))
        .map_err(|_| Error::GuestImageTooLarge)
}
