//! Conversion des images qcow2, le format de QEMU, en image brute.
//!
//! Une table de tables dit où se trouve chaque bloc (« cluster ») du disque : absent,
//! nul, tel quel, ou compressé. Tous les nombres sont gros-boutistes. Le fichier vient de
//! l'extérieur : rien de ce qu'il annonce n'est cru sans contrôle.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};

use super::{SECTOR_SIZE, invalid};

const MAGIC: &[u8; 4] = b"QFI\xfb";
const COMPRESSED: u64 = 1 << 62;
/// Le bloc se lit comme des zéros (version 3).
const ZERO: u64 = 1;
/// Position, sans les indicateurs des bits de poids fort et faible.
const OFFSET: u64 = 0x00ff_ffff_ffff_fe00;
/// Seul indicateur d'incompatibilité sans effet sur la lecture : compteurs à refaire.
const DIRTY: u64 = 1;
/// 64 Tio, bien plus que n'importe quel disque attendu.
const MAX_SIZE: u64 = 64 << 40;

pub struct Qcow2 {
    file: File,
    cluster_bits: u32,
    pub size: u64,
    /// Positions des tables de second niveau.
    tables: Vec<u64>,
}

impl Qcow2 {
    /// `None` si le fichier n'est pas à ce format.
    pub fn open(mut file: File) -> io::Result<Option<Self>> {
        let mut header = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        (&mut file).take(104).read_to_end(&mut header)?;
        if !header.starts_with(MAGIC) {
            return Ok(None);
        }
        // Une version 2 s'arrête à 72 octets : ses indicateurs valent zéro.
        header.resize(104, 0);
        let long = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().expect("4 octets"));
        let quad = |at: usize| u64::from_be_bytes(header[at..at + 8].try_into().expect("8 octets"));
        let version = long(4);
        let flags = if version == 3 { quad(72) } else { 0 };
        if !matches!(version, 2 | 3) || flags & !DIRTY != 0 {
            return Err(invalid("variante du format qcow2 inconnue"));
        }
        if quad(8) != 0 {
            return Err(invalid("cette image dépend d'une autre"));
        }
        if long(32) != 0 {
            return Err(invalid("cette image est chiffrée"));
        }
        let (cluster_bits, size) = (long(20), quad(24));
        if !(9..=21).contains(&cluster_bits)
            || size == 0
            || size > MAX_SIZE
            || !size.is_multiple_of(SECTOR_SIZE)
        {
            return Err(invalid("image qcow2 de taille incohérente"));
        }
        let count = size.div_ceil(1 << (2 * cluster_bits - 3));
        if u64::from(long(36)) < count {
            return Err(invalid("image qcow2 incomplète"));
        }
        let tables = read_table(&mut file, quad(40), count)?;
        Ok(Some(Self {
            file,
            cluster_bits,
            size,
            tables,
        }))
    }

    /// Donne à `write` chaque bloc qui n'est pas nul, et sa position.
    pub fn copy(mut self, mut write: impl FnMut(u64, &[u8]) -> io::Result<()>) -> io::Result<()> {
        let cluster = 1_usize << self.cluster_bits;
        let entries = cluster as u64 / 8;
        let mut data = vec![0; cluster];
        for (index, table) in std::mem::take(&mut self.tables).into_iter().enumerate() {
            let table = table & OFFSET;
            if table == 0 {
                continue;
            }
            let first = index as u64 * entries;
            for (at, entry) in (first..).zip(read_table(&mut self.file, table, entries)?) {
                let start = at << self.cluster_bits;
                if start >= self.size {
                    break;
                }
                if entry & COMPRESSED != 0 {
                    self.inflate(entry, &mut data)?;
                } else if entry & ZERO != 0 || entry & OFFSET == 0 {
                    continue;
                } else {
                    self.file.seek(SeekFrom::Start(entry & OFFSET))?;
                    read_padded(&mut self.file, &mut data)?;
                }
                let len = (self.size - start).min(cluster as u64) as usize;
                if data[..len].iter().any(|&byte| byte != 0) {
                    write(start, &data[..len])?;
                }
            }
        }
        Ok(())
    }

    fn inflate(&mut self, entry: u64, data: &mut [u8]) -> io::Result<()> {
        // Les bits de la longueur, comptée en secteurs, suivent ceux de la position.
        let shift = 62 - (self.cluster_bits - 8);
        let offset = entry & ((1 << shift) - 1);
        let sectors = ((entry & (COMPRESSED - 1)) >> shift) + 1;
        let mut packed = Vec::new();
        self.file.seek(SeekFrom::Start(offset))?;
        (&mut self.file)
            .take(sectors * SECTOR_SIZE - offset % SECTOR_SIZE)
            .read_to_end(&mut packed)?;
        let flags = TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        let mut state = DecompressorOxide::new();
        let (status, _, written) = decompress(&mut state, &packed, data, 0, flags);
        let full = matches!(status, TINFLStatus::Done | TINFLStatus::HasMoreOutput);
        if full && written == data.len() {
            Ok(())
        } else {
            Err(invalid("bloc compressé illisible"))
        }
    }
}

fn read_table(file: &mut File, offset: u64, count: u64) -> io::Result<Vec<u64>> {
    // Une table tient dans le fichier : sinon, ne rien réserver pour elle.
    let end = count.checked_mul(8).and_then(|len| len.checked_add(offset));
    if end.is_none_or(|end| end > file.metadata().map_or(0, |metadata| metadata.len())) {
        return Err(invalid("image qcow2 incomplète"));
    }
    let mut bytes = vec![0; count as usize * 8];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut bytes)?;
    let (entries, _) = bytes.as_chunks::<8>();
    Ok(entries
        .iter()
        .map(|entry| u64::from_be_bytes(*entry))
        .collect())
}

/// Le dernier bloc du fichier peut être plus court : la suite est nulle.
fn read_padded(file: &mut File, data: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < data.len() {
        match file.read(&mut data[filled..]) {
            Ok(0) => break,
            Ok(len) => filled += len,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    if filled == 0 {
        return Err(invalid("image qcow2 incomplète"));
    }
    data[filled..].fill(0);
    Ok(())
}

/// Écrit les blocs dans un fichier creux.
pub fn write_all(image: Qcow2, target: &mut File) -> io::Result<()> {
    image.copy(|at, data| {
        target.seek(SeekFrom::Start(at))?;
        target.write_all(data)
    })
}

#[cfg(test)]
mod tests {
    use super::super::DiskImage;
    use super::*;
    use std::path::PathBuf;

    const CLUSTER: usize = 512;

    /// Disque de 5 blocs : tel quel, nul, compressé, absent, puis un demi-bloc.
    fn sample() -> Vec<u8> {
        let mut file = vec![0; 104];
        file[..4].copy_from_slice(MAGIC);
        file[4..8].copy_from_slice(&3_u32.to_be_bytes());
        file[20..24].copy_from_slice(&9_u32.to_be_bytes());
        file[24..32].copy_from_slice(&(5 * CLUSTER as u64).to_be_bytes());
        file[36..40].copy_from_slice(&1_u32.to_be_bytes());
        file[40..48].copy_from_slice(&512_u64.to_be_bytes());
        file.resize(512, 0);
        file.extend(1024_u64.to_be_bytes());
        file.resize(1024, 0);
        let packed = miniz_oxide::deflate::compress_to_vec(&[7; CLUSTER], 6);
        for entry in [2048 | 1 << 63, ZERO, COMPRESSED | 2560, 0, 3072] {
            file.extend(u64::to_be_bytes(entry));
        }
        file.resize(2048, 0);
        file.extend([5; CLUSTER]);
        file.extend(packed);
        file.resize(3072, 0);
        file.extend([9; 100]);
        file
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("vmstudio-{}-qcow2-{name}", std::process::id());
            let folder = Self(crate::tests::temp_dir().join(name));
            std::fs::create_dir_all(&folder.0).unwrap();
            folder
        }

        fn convert(&self, bytes: &[u8]) -> io::Result<Vec<u8>> {
            let (from, to) = (self.0.join("a.qcow2"), self.0.join("a.img"));
            std::fs::write(&from, bytes).unwrap();
            let result = DiskImage::convert(&from, &to);
            assert_eq!(to.exists(), result.is_ok(), "reste d'un échec");
            result?;
            let disk = std::fs::read(&to).unwrap();
            std::fs::remove_file(&to).unwrap();
            Ok(disk)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn every_kind_of_cluster_is_converted() {
        let mut expected = vec![0; 5 * CLUSTER];
        expected[..CLUSTER].fill(5);
        expected[2 * CLUSTER..3 * CLUSTER].fill(7);
        expected[4 * CLUSTER..][..100].fill(9);
        assert!(Folder::new("blocs").convert(&sample()).unwrap() == expected);
    }

    #[test]
    fn raw_images_are_copied() {
        let folder = Folder::new("brute");
        assert!(folder.convert(&[3; 1024]).unwrap() == [3; 1024]);
        assert!(folder.convert(&[3; 1000]).is_err());
        assert!(folder.convert(&[]).is_err());
    }

    #[test]
    fn unusable_images_are_refused() {
        let folder = Folder::new("refus");
        // Version, dépendance, blocs, taille, chiffrement, tables, indicateurs.
        for (at, value) in [
            (7, 4),
            (15, 1),
            (23, 40),
            (24, 255),
            (31, 1),
            (35, 1),
            (39, 0),
            (40, 255),
            (79, 8),
            (514, 127),
            (1024 + 16 + 6, 255),
        ] {
            let mut file = sample();
            file[at] = value;
            assert!(folder.convert(&file).is_err(), "octet {at}");
        }
        // Une image abîmée n'importe où ne fait jamais planter.
        for at in 0..1100 {
            let mut file = sample();
            file[at] ^= 0x41;
            // Une taille immense mais permise donnerait un fichier creux inutile ici.
            if !(24..32).contains(&at) {
                let _ = folder.convert(&file);
            }
        }
    }
}
