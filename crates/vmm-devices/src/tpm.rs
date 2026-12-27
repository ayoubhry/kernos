//! Puce TPM 2.0, avec l'interface « Command Response Buffer » de la norme TCG.
//!
//! L'invité écrit une commande dans un tampon, la lance, puis y lit la réponse. Tout
//! se passe pendant l'écriture qui la lance : il ne voit jamais la puce occupée.

use vmm_tpm::Tpm;

use crate::BusDevice;
use crate::state::{self, Archive, Error, Stored};

const LOCALITY_STATE: usize = 0x00;
const LOCALITY_CONTROL: usize = 0x08;
const LOCALITY_STATUS: usize = 0x0C;
const INTERFACE: usize = 0x30;
const REQUEST: usize = 0x40;
const STATUS: usize = 0x44;
const START: usize = 0x4C;
const COMMAND_SIZE: usize = 0x58;
const COMMAND_ADDRESS: usize = 0x5C;
const RESPONSE_SIZE: usize = 0x64;
const RESPONSE_ADDRESS: usize = 0x68;
const BUFFER: usize = 0x80;
const BUFFER_LEN: usize = TpmChip::LEN as usize - BUFFER;

/// Réponse sans contenu : la commande, ou sa réponse, ne tient pas dans le tampon.
const TOO_BIG: [u8; 10] = [0x80, 0x01, 0, 0, 0, 10, 0, 0, 0x01, 0x42];

pub struct TpmChip {
    tpm: Tpm,
    buffer: Vec<u8>,
    /// L'invité l'a réservée ; il n'a qu'un niveau de confiance, le plus bas.
    is_owned: bool,
    is_idle: bool,
}

impl Stored for TpmChip {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        let mut tpm = match state.is_loading() {
            true => Vec::new(),
            false => self.tpm.pause(),
        };
        tpm.store(state)?;
        if state.is_loading() {
            self.tpm.resume(&tpm).map_err(|_| Error::MISMATCH)?;
        }
        self.buffer.as_mut_slice().store(state)?;
        self.is_owned.store(state)?;
        self.is_idle.store(state)
    }
}

impl TpmChip {
    pub const BASE: u64 = 0xFED4_0000;
    pub const LEN: u64 = 0x1000;
    /// Zone de commande, que désigne la table ACPI.
    pub const CONTROL: u64 = Self::BASE + REQUEST as u64;

    pub fn new(tpm: Tpm) -> Self {
        Self {
            tpm,
            buffer: vec![0; BUFFER_LEN],
            is_owned: false,
            is_idle: true,
        }
    }

    fn register(&self, register: usize) -> u32 {
        const NOT_ESTABLISHED: u32 = 1;
        const ASSIGNED: u32 = 1 << 1;
        const VALID: u32 = 1 << 7;
        /// Type et version, transferts de 64 octets, tampon seul mode disponible.
        const INTERFACE_ID: u32 = 1 | 1 << 4 | 3 << 11 | 1 << 14 | 1 << 17;
        const IDLE: u32 = 1 << 1;
        const BUFFER_ADDRESS: u32 = TpmChip::BASE as u32 + BUFFER as u32;

        match register {
            LOCALITY_STATE if self.is_owned => NOT_ESTABLISHED | VALID | ASSIGNED,
            LOCALITY_STATE => NOT_ESTABLISHED | VALID,
            LOCALITY_STATUS => self.is_owned.into(),
            INTERFACE => INTERFACE_ID,
            STATUS if self.is_idle => IDLE,
            COMMAND_SIZE | RESPONSE_SIZE => BUFFER_LEN as u32,
            COMMAND_ADDRESS | RESPONSE_ADDRESS => BUFFER_ADDRESS,
            _ => 0,
        }
    }

    fn control(&mut self, register: usize, value: u32) {
        const TAKE: u32 = 1;
        const RELEASE: u32 = 1 << 1;
        const READY: u32 = 1;
        const GO_IDLE: u32 = 1 << 1;
        match register {
            LOCALITY_CONTROL if value & RELEASE != 0 => self.is_owned = false,
            LOCALITY_CONTROL if value & TAKE != 0 => self.is_owned = true,
            REQUEST if value & READY != 0 => self.is_idle = false,
            REQUEST if value & GO_IDLE != 0 => self.is_idle = true,
            START if value & 1 != 0 && self.is_owned => {
                let response = self.tpm.execute(&self.buffer);
                let response = response.filter(|response| response.len() <= BUFFER_LEN);
                let response = response.as_deref().unwrap_or(&TOO_BIG);
                self.buffer[..response.len()].copy_from_slice(response);
            }
            _ => {}
        }
    }
}

impl BusDevice for TpmChip {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        for (byte, offset) in data.iter_mut().zip(offset as usize..) {
            *byte = match offset.checked_sub(BUFFER) {
                Some(index) => self.buffer.get(index).copied().unwrap_or(0xFF),
                None => self.register(offset & !3).to_le_bytes()[offset % 4],
            };
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let offset = offset as usize;
        if let Some(index) = offset.checked_sub(BUFFER) {
            if let Some(target) = self.buffer.get_mut(index..index + data.len()) {
                target.copy_from_slice(data);
            }
        } else if offset.is_multiple_of(4) {
            // Les bits utiles de ces registres sont tous dans le premier octet.
            self.control(offset, data[0].into());
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        Stored::store(self, state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(chip: &mut TpmChip, register: usize) -> u32 {
        let mut data = [0; 4];
        chip.read(register as u64, &mut data);
        u32::from_le_bytes(data)
    }

    fn write(chip: &mut TpmChip, register: usize, value: u32) {
        chip.write(register as u64, &value.to_le_bytes());
    }

    fn send(chip: &mut TpmChip, command: &[u8]) -> Vec<u8> {
        for (i, part) in command.chunks(4).enumerate() {
            chip.write((BUFFER + i * 4) as u64, part);
        }
        write(chip, START, 1);
        assert_eq!(read(chip, START), 0);
        let mut header = [0; 10];
        chip.read(BUFFER as u64, &mut header);
        let len = u32::from_be_bytes(header[2..6].try_into().unwrap());
        let mut response = vec![0; len as usize];
        for (i, part) in response.chunks_mut(8).enumerate() {
            chip.read((BUFFER + i * 8) as u64, part);
        }
        response
    }

    #[test]
    fn commands_go_through_the_buffer() {
        const STARTUP: [u8; 12] = [0x80, 1, 0, 0, 0, 12, 0, 0, 0x01, 0x44, 0, 0];
        const GET_RANDOM: [u8; 12] = [0x80, 1, 0, 0, 0, 12, 0, 0, 0x01, 0x7B, 0, 16];
        const OK: [u8; 10] = [0x80, 1, 0, 0, 0, 10, 0, 0, 0, 0];

        let chip = || TpmChip::new(Tpm::new(None, Box::new(|_| {})).unwrap());
        let mut first = chip();
        assert_eq!(read(&mut first, INTERFACE) & 0xF, 1);
        assert_eq!(read(&mut first, COMMAND_ADDRESS), 0xFED4_0080);
        write(&mut first, LOCALITY_CONTROL, 1);
        assert_eq!(read(&mut first, LOCALITY_STATE), 0x83);
        assert_eq!(read(&mut first, LOCALITY_STATUS), 1);
        assert_eq!(read(&mut first, STATUS), 2);
        write(&mut first, REQUEST, 1);
        assert_eq!(
            (read(&mut first, REQUEST), read(&mut first, STATUS)),
            (0, 0)
        );
        assert_eq!(send(&mut first, &STARTUP), OK);
        assert_eq!(send(&mut first, &GET_RANDOM).len(), 12 + 16);
        assert_eq!(send(&mut first, &[0xFF; 16]), TOO_BIG);

        let mut state = Archive::saving();
        Stored::store(&mut first, &mut state).unwrap();
        // Un programme n'a qu'une puce.
        drop(first);
        let mut second = chip();
        let mut state = Archive::loading(state.into_bytes());
        Stored::store(&mut second, &mut state).unwrap();
        assert!(state.is_finished());
        assert_eq!(read(&mut second, LOCALITY_STATUS), 1);
        // Toujours prête, sans nouveau démarrage.
        assert_eq!(send(&mut second, &GET_RANDOM).len(), 12 + 16);
    }
}
