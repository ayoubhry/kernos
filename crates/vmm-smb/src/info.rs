//! Descriptions de fichiers et de volumes, dans les formats de Windows.

use vmm_devices::share::Attributes;

use crate::wire::{Output, Result, Status, utf16};

const CLUSTER: u64 = 4096;
const SECTOR: u32 = 512;

pub fn flags(attributes: &Attributes) -> u32 {
    let kind = if attributes.is_dir { 0x10 } else { 0x20 };
    let locked = !attributes.is_dir && !attributes.writable;
    kind | u32::from(locked) | u32::from(attributes.hidden) << 1
}

fn allocated(attributes: &Attributes) -> u64 {
    attributes.size.div_ceil(CLUSTER) * CLUSTER
}

/// Création, accès, écriture et changement.
pub fn times(out: &mut Output, attributes: &Attributes) {
    out.time(attributes.created).time(attributes.accessed);
    out.time(attributes.modified).time(attributes.modified);
}

/// Dates, place occupée, taille et attributs.
pub fn summary(out: &mut Output, attributes: &Attributes) {
    times(out, attributes);
    out.u64(allocated(attributes)).u64(attributes.size);
    out.u32(flags(attributes));
}

pub fn check_list_class(class: u8) -> Result<()> {
    match class {
        1 | 2 | 3 | 12 | 37 | 38 => Ok(()),
        _ => Err(Status::INVALID_CLASS),
    }
}

/// Élément d'une liste ; sa première valeur mènera au suivant.
pub fn list_entry(class: u8, name: &str, attributes: &Attributes) -> Vec<u8> {
    let mut out = Output::default();
    let name = utf16(name);
    out.u32(0).u32(0);
    if class != 12 {
        times(&mut out, attributes);
        out.u64(attributes.size).u64(allocated(attributes));
        out.u32(flags(attributes));
    }
    out.u32(name.len() as u32);
    if matches!(class, 2 | 3 | 37 | 38) {
        out.u32(0);
    }
    if matches!(class, 3 | 37) {
        // Pas de nom court.
        out.bytes(&[0; 26]);
    }
    match class {
        37 => _ = out.u16(0).u64(attributes.inode),
        38 => _ = out.u32(0).u64(attributes.inode),
        _ => {}
    }
    out.bytes(&name);
    out.0
}

pub fn file(
    class: u8,
    attributes: &Attributes,
    deleting: bool,
    access: u32,
    path: &str,
) -> Result<Vec<u8>> {
    let mut out = Output::default();
    let add = |out: &mut Output, class| {
        match class {
            4 => {
                times(out, attributes);
                out.u32(flags(attributes)).u32(0);
            }
            5 => {
                out.u64(allocated(attributes)).u64(attributes.size).u32(1);
                out.u8(deleting.into()).u8(attributes.is_dir.into()).u16(0);
            }
            6 => _ = out.u64(attributes.inode),
            8 => _ = out.u32(access),
            14 => _ = out.u64(0),
            // Attributs étendus, mode et alignement.
            7 | 16 | 17 => _ = out.u32(0),
            9 => {
                let path = utf16(path);
                out.u32(path.len() as u32).bytes(&path);
            }
            22 if attributes.is_dir => {}
            22 => {
                let name = utf16("::$DATA");
                out.u32(0).u32(name.len() as u32);
                out.u64(attributes.size).u64(allocated(attributes));
                out.bytes(&name);
            }
            28 => _ = out.u64(attributes.size).u64(0),
            34 => {
                summary(out, attributes);
                out.u32(0);
            }
            35 => _ = out.u32(flags(attributes)).u32(0),
            59 => _ = out.u64(SERIAL.into()).u64(attributes.inode).u64(0),
            21 => return Err(Status::NOT_FOUND),
            48 => return Err(Status::NOT_SUPPORTED),
            _ => return Err(Status::INVALID_CLASS),
        }
        Ok(())
    };
    match class {
        18 => {
            for part in [4, 5, 6, 7, 8, 14, 16, 17, 9] {
                add(&mut out, part)?;
            }
        }
        class => add(&mut out, class)?,
    }
    Ok(out.0)
}

/// Numéro de série du volume, arbitraire.
const SERIAL: u32 = 0x4B45_524E;

pub fn volume(
    class: u8,
    (total, free): (u64, u64),
    root: &Attributes,
    label: &str,
    read_only: bool,
) -> Result<Vec<u8>> {
    let mut out = Output::default();
    let sectors = CLUSTER as u32 / SECTOR;
    match class {
        1 => {
            let label = utf16(label);
            out.time(root.created).u32(SERIAL).u32(label.len() as u32);
            out.u16(0).bytes(&label);
        }
        3 => {
            out.u64(total / CLUSTER).u64(free / CLUSTER);
            out.u32(sectors).u32(SECTOR);
        }
        // Un disque, distant.
        4 => _ = out.u32(7).u32(0x10),
        5 => {
            let name = utf16("NTFS");
            // Casse gardée et Unicode.
            out.u32(6 | u32::from(read_only) << 19).u32(255);
            out.u32(name.len() as u32).bytes(&name);
        }
        7 => {
            let free = free / CLUSTER;
            out.u64(total / CLUSTER).u64(free).u64(free);
            out.u32(sectors).u32(SECTOR);
        }
        11 => {
            out.u32(SECTOR);
            (0..3).for_each(|_| _ = out.u32(CLUSTER as u32));
            out.u32(0).u32(0).u32(0);
        }
        _ => return Err(Status::INVALID_CLASS),
    }
    Ok(out.0)
}

/// Droits : tout le monde peut tout faire. Le serveur, lui, sait ce qu'il refuse.
pub fn security() -> Vec<u8> {
    const EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    let mut out = Output::default();
    out.u16(1).u16(0x8004).u32(20).u32(32).u32(0).u32(44);
    out.bytes(&EVERYONE).bytes(&EVERYONE);
    out.u16(2).u16(28).u32(1);
    out.u16(0x300).u16(20).u32(crate::files::FULL_ACCESS);
    out.bytes(&EVERYONE);
    out.0
}
