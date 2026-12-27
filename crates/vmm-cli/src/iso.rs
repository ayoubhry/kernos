//! Images ISO 9660 : lecture d'un fichier, avec les noms « Rock Ridge » des
//! distributions Linux, et fabrication d'un petit CD.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

const SECTOR: usize = 2048;
/// Volume principal, au 17e secteur, et enregistrement de sa racine.
const VOLUME_DESCRIPTOR: u32 = 16;
const ROOT_RECORD: usize = 156;
/// Borne ce qu'une image mal formée peut faire allouer.
const MAX_FILE: usize = 512 << 20;

/// Emplacement d'un fichier ou d'un dossier : premier secteur et taille.
type Extent = (u32, usize);

/// Lit `path`, dont les dossiers sont séparés par `/`.
pub fn read_file(iso: &Path, path: &str) -> io::Result<Vec<u8>> {
    let mut iso = File::open(iso)?;
    let volume = read_extent(&mut iso, (VOLUME_DESCRIPTOR, SECTOR))?;
    let root = volume.get(ROOT_RECORD..).and_then(extent);
    let mut found = root
        .filter(|_| volume.starts_with(b"\x01CD001"))
        .ok_or_else(|| invalid("ce n'est pas une image ISO"))?;
    for name in path.split('/') {
        let directory = read_extent(&mut iso, found)?;
        found = find(&directory, name.as_bytes())
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("{path} n'y est pas")))?;
    }
    read_extent(&mut iso, found)
}

/// Fabrique un CD nommé `label`, avec ces fichiers à la racine. Les noms, au format
/// `NOM.EXT` de MS-DOS, doivent être dans l'ordre alphabétique.
pub fn build(label: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    const LITTLE_PATHS: u32 = VOLUME_DESCRIPTOR + 2;
    const BIG_PATHS: u32 = LITTLE_PATHS + 1;
    const ROOT: u32 = BIG_PATHS + 1;
    const FOLDER: u8 = 2;
    // Dossier racine, noté 0, et seul dossier du CD.
    const PATHS_LEN: u32 = 10;

    let root = |name: &[u8]| new_record(name, (ROOT, SECTOR), FOLDER);
    let mut folder = [root(&[0]), root(&[1])].concat();
    let mut content = Vec::new();
    for (name, data) in files {
        let sector = ROOT + 1 + (content.len() / SECTOR) as u32;
        folder.extend(new_record(
            format!("{name};1").as_bytes(),
            (sector, data.len()),
            0,
        ));
        content.extend(*data);
        content.resize(content.len().next_multiple_of(SECTOR), 0);
    }
    assert!(folder.len() <= SECTOR, "trop de fichiers");
    let sectors = ROOT + 1 + (content.len() / SECTOR) as u32;

    let mut volume = vec![0; SECTOR];
    let mut put = |at: usize, bytes: &[u8]| volume[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"\x01CD001\x01");
    put(8, &[b' '; 64]); // système et nom du volume
    put(40, label.as_bytes());
    put(80, &both_endian(sectors));
    put(120, &[1, 0, 0, 1, 1, 0, 0, 1]); // un seul CD, le premier
    put(128, &[0, 8, 8, 0]); // taille d'un secteur
    put(132, &both_endian(PATHS_LEN));
    put(140, &LITTLE_PATHS.to_le_bytes());
    put(148, &BIG_PATHS.to_be_bytes());
    put(ROOT_RECORD, &root(&[0]));
    put(190, &[b' '; 623]); // auteurs
    for date in 0..4 {
        put(813 + date * 17, &[b'0'; 16]); // inconnue
    }
    put(881, &[1]);

    let mut image = vec![0; VOLUME_DESCRIPTOR as usize * SECTOR];
    let paths = |sector: u32, parent: [u8; 2]| {
        let sector = match parent {
            [1, 0] => sector.to_le_bytes(),
            _ => sector.to_be_bytes(),
        };
        [&[1, 0], sector.as_slice(), &parent, &[0, 0]].concat()
    };
    for part in [
        volume,
        b"\xFFCD001\x01".to_vec(),
        paths(ROOT, [1, 0]),
        paths(ROOT, [0, 1]),
        folder,
        content,
    ] {
        image.extend(part);
        image.resize(image.len().next_multiple_of(SECTOR), 0);
    }
    image
}

/// Entrée d'un dossier, datée du 1er janvier 2026.
fn new_record(name: &[u8], (sector, len): Extent, flags: u8) -> Vec<u8> {
    let mut record = vec![0, 0];
    record.extend(both_endian(sector));
    record.extend(both_endian(len as u32));
    record.extend([126, 1, 1, 0, 0, 0, 0, flags, 0, 0, 1, 0, 0, 1]);
    record.push(name.len() as u8);
    record.extend(name);
    record.resize(record.len().next_multiple_of(2), 0);
    record[0] = record.len() as u8;
    record
}

fn both_endian(value: u32) -> [u8; 8] {
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(&value.to_le_bytes());
    bytes[4..].copy_from_slice(&value.to_be_bytes());
    bytes
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn read_extent(iso: &mut File, (sector, len): Extent) -> io::Result<Vec<u8>> {
    if len > MAX_FILE {
        return Err(invalid("fichier trop grand"));
    }
    iso.seek(SeekFrom::Start(u64::from(sector) * SECTOR as u64))?;
    let mut data = vec![0; len];
    iso.read_exact(&mut data)?;
    Ok(data)
}

fn extent(record: &[u8]) -> Option<Extent> {
    let word = |at: usize| Some(u32::from_le_bytes(record.get(at..at + 4)?.try_into().ok()?));
    Some((word(2)?, word(10)? as usize))
}

/// Un enregistrement ne chevauche jamais deux secteurs.
fn find(directory: &[u8], name: &[u8]) -> Option<Extent> {
    for mut sector in directory.chunks(SECTOR) {
        while let Some(&len @ 1..) = sector.first() {
            let (record, rest) = sector.split_at_checked(len.into())?;
            if long_name(record) == Some(name) {
                return extent(record);
            }
            sector = rest;
        }
    }
    None
}

/// Champ `NM` de Rock Ridge, rangé après le nom court.
fn long_name(record: &[u8]) -> Option<&[u8]> {
    let short_len = usize::from(*record.get(32)?);
    let mut fields = record.get((33 + short_len).next_multiple_of(2)..)?;
    while let [kind @ .., _, _] = fields.get(..4)? {
        let (field, rest) = fields.split_at_checked(fields[2].max(4).into())?;
        if kind == b"NM" {
            return field.get(5..);
        }
        fields = rest;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, sector: u32, len: u32) -> Vec<u8> {
        let mut record = vec![0; 33];
        record[2..6].copy_from_slice(&sector.to_le_bytes());
        record[10..14].copy_from_slice(&len.to_le_bytes());
        record[32] = 1;
        record.extend([b'X', b'P', b'X', 4, 1]);
        record.extend([b'N', b'M', 5 + name.len() as u8, 1, 0]);
        record.extend(name.as_bytes());
        record.resize(record.len().next_multiple_of(2), 0);
        record[0] = record.len() as u8;
        record
    }

    #[test]
    fn files_are_found_by_their_long_name() {
        let mut directory = record("autre", 1, 1);
        // La suite commence au secteur suivant.
        directory.resize(SECTOR, 0);
        directory.extend(record("vmlinuz-virt", 7, 9));
        directory.resize(2 * SECTOR, 0);
        assert_eq!(find(&directory, b"vmlinuz-virt"), Some((7, 9)));
        assert_eq!(find(&directory, b"vmlinuz"), None);
    }

    #[test]
    fn malformed_directories_are_harmless() {
        for byte in 0..=255 {
            for len in [1, 3, 33, 40, 300, SECTOR] {
                find(&vec![byte; len], b"a");
            }
        }
        let full = record("noyau", 1, 1);
        for len in 0..full.len() {
            find(&full[..len], b"noyau");
        }
    }
}
