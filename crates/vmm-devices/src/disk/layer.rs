//! Couche posée sur un disque figé : elle ne contient que les blocs modifiés
//! depuis. C'est ainsi que Kernos garde des instantanés.
//!
//! Le fichier est creux et contient, dans l'ordre :
//!
//! 1. les données, chaque bloc à la même place que sur le disque ;
//! 2. une carte d'un bit par bloc : présent ici, ou à lire dans le parent ;
//! 3. un pied de page : capacité, nom du parent, signature.
//!
//! Le système invité choisit tout le contenu d'un disque brut : il pourrait y
//! imiter ce pied de page pour lire un autre fichier de l'hôte. La longueur du
//! fichier, qu'il ne maîtrise pas, l'en empêche : celle d'une couche n'est
//! jamais un multiple de 512.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;

use super::{DiskImage, SECTOR_SIZE, invalid, make_sparse};

const BLOCK_SIZE: u64 = 4096;
const SIGNATURE: &[u8; 8] = b"KERNOS01";
/// Pied de page, signature comprise.
const FOOTER_SIZE: usize = 4096 + SIGNATURE.len();
/// Capacité, puis longueur du nom du parent.
const NAME_AT: usize = 10;
const MAX_NAME: usize = 1024;
/// Disque couvert par une page de la carte.
const MAP_PAGE_SPAN: u64 = BLOCK_SIZE * 8 * BLOCK_SIZE;

/// Faux pour tout disque brut créé par Kernos.
fn may_be_layer(len: u64) -> bool {
    len >= FOOTER_SIZE as u64 && len % SECTOR_SIZE == FOOTER_SIZE as u64 % SECTOR_SIZE
}

/// Capacité déduite de la longueur d'une couche, sans l'ouvrir, et arrondie au
/// bloc supérieur. `None` pour un disque brut.
pub fn capacity_from_len(len: u64) -> Option<u64> {
    let content = may_be_layer(len).then(|| len - FOOTER_SIZE as u64)?;
    let pages = content.div_ceil(MAP_PAGE_SPAN + BLOCK_SIZE);
    content.checked_sub(pages * BLOCK_SIZE)
}

/// Pied de page d'une couche.
pub struct Footer {
    pub capacity: u64,
    /// Nom du fichier parent, dans le même dossier.
    pub parent: String,
}

impl Footer {
    fn map_start(&self) -> u64 {
        self.capacity.next_multiple_of(BLOCK_SIZE)
    }

    fn map_size(&self) -> u64 {
        self.capacity.div_ceil(MAP_PAGE_SPAN) * BLOCK_SIZE
    }

    /// Lit celui d'une couche ; `None` pour un disque brut.
    pub fn read(file: &mut File) -> io::Result<Option<Self>> {
        let len = file.metadata()?.len();
        if !may_be_layer(len) {
            return Ok(None);
        }
        let mut bytes = [0; FOOTER_SIZE];
        file.seek(SeekFrom::Start(len - FOOTER_SIZE as u64))?;
        file.read_exact(&mut bytes)?;
        if !bytes.ends_with(SIGNATURE) {
            return Ok(None);
        }
        let capacity = u64::from_le_bytes(bytes[..8].try_into().expect("8 octets"));
        let name_len = usize::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        let parent = bytes[NAME_AT..NAME_AT + MAX_NAME]
            .get(..name_len)
            .and_then(|name| str::from_utf8(name).ok())
            .filter(|name| is_file_name(name))
            .ok_or_else(|| invalid("couche de disque illisible"))?
            .to_owned();
        let footer = Self { capacity, parent };
        // Borner d'abord la capacité évite tout débordement dans la suite.
        if capacity == 0
            || capacity > len
            || footer.map_start() + footer.map_size() + FOOTER_SIZE as u64 != len
        {
            return Err(invalid("couche de disque de taille incohérente"));
        }
        Ok(Some(footer))
    }

    /// Fait de ce fichier neuf une couche vide.
    pub fn write(&self, file: &mut File) -> io::Result<()> {
        if !is_file_name(&self.parent) || self.parent.len() > MAX_NAME {
            return Err(invalid("nom de disque parent invalide"));
        }
        let mut bytes = [0; FOOTER_SIZE];
        bytes[..8].copy_from_slice(&self.capacity.to_le_bytes());
        bytes[8..NAME_AT].copy_from_slice(&(self.parent.len() as u16).to_le_bytes());
        bytes[NAME_AT..NAME_AT + self.parent.len()].copy_from_slice(self.parent.as_bytes());
        bytes[FOOTER_SIZE - SIGNATURE.len()..].copy_from_slice(SIGNATURE);
        make_sparse(file)?;
        file.seek(SeekFrom::Start(self.map_start() + self.map_size()))?;
        file.write_all(&bytes)?;
        file.sync_all()
    }
}

/// Simple nom de fichier : une couche ne désigne rien hors de son dossier.
fn is_file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', ':', '\0'])
}

/// Carte des blocs présents dans une couche.
pub struct Map {
    bits: Vec<u8>,
    start: u64,
    /// Pages modifiées, pas encore écrites.
    dirty: BTreeSet<usize>,
}

impl Map {
    pub fn read(file: &mut File, footer: &Footer) -> io::Result<Self> {
        let mut bits = vec![0; footer.map_size() as usize];
        file.seek(SeekFrom::Start(footer.map_start()))?;
        file.read_exact(&mut bits)?;
        Ok(Self {
            bits,
            start: footer.map_start(),
            dirty: BTreeSet::new(),
        })
    }

    fn contains(&self, block: u64) -> bool {
        self.bits[(block / 8) as usize] & 1 << (block % 8) != 0
    }

    fn insert(&mut self, block: u64) {
        if !self.contains(block) {
            let byte = (block / 8) as usize;
            self.bits[byte] |= 1 << (block % 8);
            self.dirty.insert(byte / BLOCK_SIZE as usize);
        }
    }

    /// Découpe une plage d'octets selon que ses blocs sont présents ou non.
    pub fn runs(&self, range: Range<u64>) -> impl Iterator<Item = (Range<u64>, bool)> {
        let mut at = range.start;
        std::iter::from_fn(move || {
            if at >= range.end {
                return None;
            }
            let start = at;
            let present = self.contains(at / BLOCK_SIZE);
            while at < range.end && self.contains(at / BLOCK_SIZE) == present {
                at = (at / BLOCK_SIZE + 1) * BLOCK_SIZE;
            }
            at = at.min(range.end);
            Some((start..at, present))
        })
    }
}

/// Ce qui fait d'un fichier de disque une couche.
pub struct Layer {
    pub parent: Box<DiskImage>,
    pub map: Map,
}

impl Layer {
    pub fn read_at(&mut self, file: &mut File, offset: u64, data: &mut [u8]) -> io::Result<()> {
        for (run, present) in self.map.runs(offset..offset + data.len() as u64) {
            let part = &mut data[(run.start - offset) as usize..(run.end - offset) as usize];
            if present {
                file.seek(SeekFrom::Start(run.start))?;
                file.read_exact(part)?;
            } else {
                self.parent.read_at(run.start, part)?;
            }
        }
        Ok(())
    }

    pub fn write_at(&mut self, file: &mut File, offset: u64, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let end = offset + data.len() as u64;
        let (first, last) = (offset / BLOCK_SIZE, (end - 1) / BLOCK_SIZE);
        // Un bloc entamé reprend d'abord le reste de son contenu au parent.
        if !self.map.contains(first) {
            self.copy_up(file, first * BLOCK_SIZE..offset)?;
        }
        if !self.map.contains(last) {
            let block_end = ((last + 1) * BLOCK_SIZE).min(self.parent.size());
            self.copy_up(file, end..block_end)?;
        }
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(data)?;
        (first..=last).for_each(|block| self.map.insert(block));
        Ok(())
    }

    fn copy_up(&mut self, file: &mut File, range: Range<u64>) -> io::Result<()> {
        if range.is_empty() {
            return Ok(());
        }
        let mut data = vec![0; (range.end - range.start) as usize];
        self.parent.read_at(range.start, &mut data)?;
        file.seek(SeekFrom::Start(range.start))?;
        file.write_all(&data)
    }

    pub fn is_dirty(&self) -> bool {
        !self.map.dirty.is_empty()
    }

    /// Enregistre la carte. Les données doivent déjà être à l'abri : après une
    /// coupure de courant, elle ne désigne ainsi que des blocs bien écrits.
    pub fn write_map(&mut self, file: &mut File) -> io::Result<()> {
        let size = BLOCK_SIZE as usize;
        for &page in &self.map.dirty {
            file.seek(SeekFrom::Start(self.map.start + page as u64 * BLOCK_SIZE))?;
            file.write_all(&self.map.bits[page * size..(page + 1) * size])?;
        }
        file.sync_data()?;
        self.map.dirty.clear();
        Ok(())
    }
}
