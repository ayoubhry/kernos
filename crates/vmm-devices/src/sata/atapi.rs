//! Lecteur de DVD : commandes SCSI (MMC) transportées par ATA.

use super::ata::put_text;
use super::{Command, Drive, ERROR_ABORTED, Reply, Transfer};
use crate::DiskImage;
use crate::state::{self, Archive, Stored};

const BLOCK: u32 = 2048;

const ILLEGAL_REQUEST: u8 = 5;
const MEDIUM_ERROR: u8 = 3;
/// Détails d'erreur : code principal.
const INVALID_COMMAND: u8 = 0x20;
const OUT_OF_RANGE: u8 = 0x21;
const INVALID_FIELD: u8 = 0x24;
const UNREADABLE: u8 = 0x11;

/// Nature de l'erreur, puis code principal.
type Sense = (u8, u8);

pub struct Dvd {
    image: DiskImage,
    /// Dernière erreur, que le système vient lire ensuite.
    sense: Sense,
}

impl Dvd {
    pub fn new(image: DiskImage) -> Self {
        Self {
            image,
            sense: (0, 0),
        }
    }

    fn blocks(&self) -> u32 {
        (self.image.sectors() / 4) as u32
    }

    fn identity() -> Vec<u8> {
        let mut words = [0u16; 256];
        words[0] = 0x85C0; // lecteur amovible, commandes de 12 octets
        put_text(&mut words[10..20], "KERNOSDVD");
        put_text(&mut words[23..27], "1.0");
        put_text(&mut words[27..47], "Kernos DVD-ROM");
        words[49] = 0x0F00;
        words[53] = 0x0006;
        words[63] = 0x0007;
        words[64] = 0x0003;
        words[65..69].fill(120);
        words[76] = 0x000E;
        words[80] = 0x01F0;
        words[82] = 0x4010; // commandes par paquets
        words[83] = 0x4000;
        words[84] = 0x4000;
        words[85] = 0x4010;
        words[87] = 0x4000;
        words[88] = 0x407F;
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn packet(&mut self, packet: &[u8; 16], buffer: &mut Transfer) -> Result<u32, Sense> {
        let be16 = |at: usize| usize::from(u16::from_be_bytes([packet[at], packet[at + 1]]));
        let be32 = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|i| packet[at + i]));
        let (answer, limit) = match packet[0] {
            // Prêt, éjection, verrouillage, vitesse : le disque ne bouge pas.
            0x00 | 0x1B | 0x1E | 0xBB => return Ok(0),
            0x28 => return self.read(be32(2), be16(7) as u32, buffer),
            0xA8 => return self.read(be32(2), be32(6), buffer),
            0x03 => {
                let mut answer = vec![0; 18];
                (answer[0], answer[2], answer[7]) = (0x70, self.sense.0, 10);
                answer[12] = self.sense.1;
                self.sense = (0, 0);
                (answer, packet[4].into())
            }
            // Les pages facultatives n'existent pas.
            0x12 if packet[1] & 1 != 0 => return Err((ILLEGAL_REQUEST, INVALID_FIELD)),
            0x12 => {
                let mut answer = vec![5, 0x80, 0x05, 0x02, 31, 0, 0, 0];
                answer.extend(b"KERNOS  DVD-ROM         1.0 ");
                (answer, be16(3))
            }
            0x25 => {
                let last = self.blocks().saturating_sub(1);
                ([last.to_be_bytes(), BLOCK.to_be_bytes()].concat(), 8)
            }
            0x43 => (self.contents(packet)?, be16(7)),
            0x46 => (Self::configuration(packet), be16(7)),
            0x4A => {
                // Seuls les événements du support existent : disque présent.
                const MEDIA: u8 = 1 << 4;
                let answer = if packet[4] & MEDIA != 0 {
                    vec![0, 6, 4, MEDIA, 0, 2, 0, 0]
                } else {
                    vec![0, 2, 0x80, MEDIA]
                };
                (answer, be16(7))
            }
            0x51 => {
                let mut answer = vec![0; 34];
                answer[..9].copy_from_slice(&[0, 32, 0x0E, 1, 1, 1, 1, 0x20, 0]);
                (answer, be16(7))
            }
            0x5A => (Self::mode(packet[2] & 0x3F)?, be16(7)),
            0xAD => (self.structure(packet)?, be16(8)),
            0xBD => (vec![0; 8], be16(8)),
            _ => return Err((ILLEGAL_REQUEST, INVALID_COMMAND)),
        };
        let len = answer.len().min(limit);
        buffer
            .fill(&answer[..len])
            .map_err(|_| (ILLEGAL_REQUEST, INVALID_FIELD))
    }

    fn read(&mut self, block: u32, count: u32, buffer: &mut Transfer) -> Result<u32, Sense> {
        let end = block.checked_add(count);
        if end.is_none_or(|end| end > self.blocks()) {
            return Err((ILLEGAL_REQUEST, OUT_OF_RANGE));
        }
        let len = count.checked_mul(BLOCK);
        let len = len.ok_or((ILLEGAL_REQUEST, INVALID_FIELD))?;
        let offset = u64::from(block) * u64::from(BLOCK);
        buffer
            .read_disk(&mut self.image, offset, len)
            .map_err(|_| (MEDIUM_ERROR, UNREADABLE))?;
        Ok(len)
    }

    /// Table des matières : une seule piste de données.
    fn contents(&self, packet: &[u8; 16]) -> Result<Vec<u8>, Sense> {
        const DATA_TRACK: u8 = 0x14;
        const LEAD_OUT: u8 = 0xAA;
        let in_minutes = packet[1] & 2 != 0;
        let position = |block: u32| {
            if !in_minutes {
                return block.to_be_bytes();
            }
            let frames = block + 150;
            let parts = [0, frames / (75 * 60), frames / 75 % 60, frames % 75];
            parts.map(|part| part as u8)
        };
        // L'ancien emplacement du format est dans l'octet 9.
        let format = packet[2] & 0xF | packet[9] >> 6;
        let mut answer = vec![0, 0, 1, 1];
        match format {
            0 => {
                if packet[6] <= 1 {
                    answer.extend([0, DATA_TRACK, 1, 0]);
                    answer.extend(position(0));
                }
                answer.extend([0, DATA_TRACK, LEAD_OUT, 0]);
                answer.extend(position(self.blocks()));
            }
            1 => {
                answer.extend([0, DATA_TRACK, 1, 0]);
                answer.extend(position(0));
            }
            _ => return Err((ILLEGAL_REQUEST, INVALID_FIELD)),
        }
        answer[1] = answer.len() as u8 - 2;
        Ok(answer)
    }

    /// Fonctions du lecteur : lire des DVD et des CD.
    fn configuration(packet: &[u8; 16]) -> Vec<u8> {
        const DVD_ROM: u16 = 0x10;
        const CD_ROM: u16 = 0x08;
        let from = u16::from_be_bytes([packet[2], packet[3]]);
        let only = packet[1] & 3 == 2;
        let mut answer = vec![0; 6];
        answer.extend(DVD_ROM.to_be_bytes());
        let profiles = [DVD_ROM.to_be_bytes(), [1, 0], CD_ROM.to_be_bytes(), [0, 0]].concat();
        let features: [(u16, u8, Vec<u8>); 5] = [
            (0x0000, 0x03, profiles),
            (0x0001, 0x0B, vec![0, 0, 0, 7, 1, 0, 0, 0]), // norme : ATAPI
            (0x0003, 0x03, vec![0x29, 0, 0, 0]),          // tiroir
            (0x0010, 0x01, vec![0, 0, 8, 0, 0, 16, 0, 0]), // lecture par 2048 octets
            (0x001F, 0x01, Vec::new()),                   // lecture de DVD
        ];
        for (code, flags, body) in features {
            if code == from || code > from && !only {
                answer.extend(code.to_be_bytes());
                answer.extend([flags, body.len() as u8]);
                answer.extend(body);
            }
        }
        let len = answer.len() as u32 - 4;
        answer[..4].copy_from_slice(&len.to_be_bytes());
        answer
    }

    fn mode(page: u8) -> Result<Vec<u8>, Sense> {
        const RECOVERY: u8 = 0x01;
        const CAPABILITIES: u8 = 0x2A;
        const ALL: u8 = 0x3F;
        let mut answer = vec![0; 8];
        if matches!(page, RECOVERY | ALL) {
            answer.extend([RECOVERY, 6, 0, 5, 0, 0, 0, 0]);
        }
        if matches!(page, CAPABILITIES | ALL) {
            let mut body = [0; 20];
            body[..2].copy_from_slice(&[CAPABILITIES, 18]);
            body[2] = 0x08; // lit les DVD-ROM
            body[6] = 0x29; // tiroir, éjection, verrouillage
            answer.extend(body);
        }
        if answer.len() == 8 {
            return Err((ILLEGAL_REQUEST, INVALID_FIELD));
        }
        answer[1] = answer.len() as u8 - 2;
        Ok(answer)
    }

    fn structure(&self, packet: &[u8; 16]) -> Result<Vec<u8>, Sense> {
        const PHYSICAL: u8 = 0;
        const COPYRIGHT: u8 = 1;
        const FIRST_SECTOR: u32 = 0x3_0000;
        let mut answer = vec![0; 4];
        match packet[7] {
            PHYSICAL => {
                let mut body = vec![0; 2048];
                body[..4].copy_from_slice(&[0x01, 0x02, 0x01, 0]);
                body[4..8].copy_from_slice(&FIRST_SECTOR.to_be_bytes());
                let last = FIRST_SECTOR + self.blocks().saturating_sub(1);
                body[8..12].copy_from_slice(&last.to_be_bytes());
                answer.extend(body);
            }
            COPYRIGHT => answer.extend([0; 4]),
            _ => return Err((ILLEGAL_REQUEST, INVALID_FIELD)),
        }
        let len = answer.len() as u16 - 2;
        answer[..2].copy_from_slice(&len.to_be_bytes());
        Ok(answer)
    }
}

impl Drive for Dvd {
    fn signature(&self) -> u32 {
        0xEB14_0101
    }

    fn execute(&mut self, command: &Command, buffer: &mut Transfer) -> Reply {
        const PACKET: u8 = 0xA0;
        const IDENTIFY_PACKET: u8 = 0xA1;
        match command.code {
            PACKET => match self.packet(&command.packet, buffer) {
                Ok(len) => Reply::ok(len),
                Err(sense) => {
                    self.sense = sense;
                    Reply::failed(sense.0 << 4)
                }
            },
            IDENTIFY_PACKET => match buffer.fill(&Self::identity()) {
                Ok(len) => Reply::ok(len),
                Err(_) => Reply::failed(ERROR_ABORTED),
            },
            // Réglages et veille.
            0xEF | 0xE0..=0xE3 | 0xE5 => Reply::ok(0),
            _ => Reply::failed(ERROR_ABORTED),
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.sense.store(state)?;
        self.image.store(state)
    }
}
