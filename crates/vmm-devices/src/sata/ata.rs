//! Disque ATA.

use std::io;

use super::{Command, Drive, ERROR_ABORTED, Reply, Transfer};
use crate::DiskImage;
use crate::state::{self, Archive};

const SECTOR: u32 = 512;
const ERROR_NOT_FOUND: u8 = 1 << 4;

pub struct Disk {
    image: DiskImage,
    /// Distingue les disques d'une même machine.
    number: usize,
}

impl Disk {
    pub fn new(image: DiskImage, number: usize) -> Self {
        Self { image, number }
    }

    fn identity(&self) -> Vec<u8> {
        let sectors = self.image.sectors();
        let mut words = [0u16; 256];
        words[0] = 0x0040;
        words[1] = 16383;
        words[3] = 16;
        words[6] = 63;
        put_text(&mut words[10..20], &format!("KERNOS{}", self.number));
        put_text(&mut words[23..27], "1.0");
        put_text(&mut words[27..47], "Kernos SATA Disk");
        words[47] = 0x8010;
        words[49] = 0x0F00; // DMA et adressage LBA
        words[50] = 0x4000;
        words[53] = 0x0006;
        words[59] = 0x0110;
        let short = sectors.min(0x0FFF_FFFF) as u32;
        (words[60], words[61]) = (short as u16, (short >> 16) as u16);
        words[63] = 0x0007;
        words[64] = 0x0003;
        words[65..69].fill(120);
        words[76] = 0x000E; // SATA 1, 2 et 3, sans NCQ
        words[80] = 0x01F0;
        words[82] = 0x4060; // cache d'écriture, lecture anticipée
        words[83] = 0x7400; // adressage sur 48 bits, FLUSH CACHE
        words[84] = 0x4000;
        words[85] = 0x4060;
        words[86] = 0x3400;
        words[87] = 0x4000;
        words[88] = 0x407F;
        for i in 0..4 {
            words[100 + i] = (sectors >> (16 * i)) as u16;
        }
        words[106] = 0x4000;
        words[217] = 1; // sans plateau : pas de défragmentation
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }
}

/// Texte complété d'espaces, dont chaque paire d'octets est inversée.
pub fn put_text(words: &mut [u16], text: &str) {
    let mut bytes = text.bytes().chain(std::iter::repeat(b' '));
    for word in words {
        let pair = [bytes.next(), bytes.next()].map(|byte| byte.unwrap_or(b' '));
        *word = u16::from_be_bytes(pair);
    }
}

fn result(outcome: io::Result<u32>) -> Reply {
    match outcome {
        Ok(len) => Reply::ok(len),
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Reply::failed(ERROR_NOT_FOUND),
        Err(_) => Reply::failed(ERROR_ABORTED),
    }
}

impl Drive for Disk {
    fn signature(&self) -> u32 {
        0x0000_0101
    }

    fn execute(&mut self, command: &Command, buffer: &mut Transfer) -> Reply {
        // Position et taille, selon l'adressage : 28 ou 48 bits.
        let long = || {
            let count = if command.count == 0 {
                1 << 16
            } else {
                u32::from(command.count)
            };
            (command.lba, count * SECTOR)
        };
        let short = || {
            let lba = command.lba & 0xFF_FFFF | u64::from(command.device & 0xF) << 24;
            let count = match command.count as u8 {
                0 => 256,
                count => u32::from(count),
            };
            (lba, count * SECTOR)
        };
        let mut read = |(lba, len): (u64, u32)| {
            let offset = lba * u64::from(SECTOR);
            result(buffer.read_disk(&mut self.image, offset, len).map(|()| len))
        };
        match command.code {
            0x25 | 0x24 | 0x29 => read(long()),
            0xC8 | 0x20 | 0xC4 => read(short()),
            0x35 | 0x34 | 0x39 | 0x3D | 0xCA | 0x30 | 0xC5 => {
                let (lba, len) = match command.code {
                    0xCA | 0x30 | 0xC5 => short(),
                    _ => long(),
                };
                let offset = lba * u64::from(SECTOR);
                let mut written = buffer.write_disk(&mut self.image, offset, len);
                const WRITE_THROUGH: u8 = 0x3D;
                if command.code == WRITE_THROUGH {
                    written = written.and_then(|()| self.image.flush());
                }
                result(written.map(|()| len))
            }
            0xE7 | 0xEA => result(self.image.flush().map(|()| 0)),
            0xEC => result(buffer.fill(&self.identity())),
            // Réglages, vérification et veille : rien à faire.
            0xEF | 0xC6 | 0x40 | 0x42 | 0xE0..=0xE3 | 0xE5 => Reply::ok(0),
            _ => Reply::failed(ERROR_ABORTED),
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.image.store(state)
    }
}
