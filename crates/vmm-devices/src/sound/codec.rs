//! Codec de la carte son : un convertisseur relié à une prise de sortie.

use crate::state::stored;

const ROOT: u32 = 0;
const FUNCTION: u32 = 1;
const CONVERTER: u32 = 2;
const SOCKET: u32 = 3;

/// Identifiant qu'aucun pilote ne cherche à traiter à part.
const IDENTITY: u32 = 0x1AF4_0012;
const REVISION: u32 = 0x0010_0101;
/// 44,1, 48 et 96 kHz, en 16 bits.
const RATES: u32 = 1 << 17 | 1 << 8 | 1 << 6 | 1 << 5;
/// Prise verte à l'arrière, toujours branchée : premier groupe de sortie.
const SOCKET_ROLE: u32 = 0x0101_4110;
const OUTPUT_ENABLED: u8 = 1 << 6;

pub struct Codec {
    /// Flux écouté (bits 4 à 7) et premier canal.
    stream: u8,
    format: u16,
    socket: u8,
    /// Mise en veille demandée, par nœud.
    power: [u8; 4],
}
stored!(Codec {
    stream,
    format,
    socket,
    power
});

impl Default for Codec {
    fn default() -> Self {
        Self {
            stream: 0,
            format: 0,
            socket: OUTPUT_ENABLED,
            power: [0; 4],
        }
    }
}

impl Codec {
    /// Le flux portant ce numéro arrive-t-il jusqu'à la prise ?
    pub fn hears(&self, tag: u8) -> bool {
        tag != 0 && self.stream >> 4 == tag && self.socket & OUTPUT_ENABLED != 0
    }

    /// Exécute une commande, ou l'ignore si elle vise un autre codec.
    pub fn run(&mut self, command: u32) -> Option<u32> {
        if command >> 28 != 0 {
            return None;
        }
        let node = command >> 20 & 0xFF;
        // Commandes courtes, suivies de 16 bits, ou longues, suivies de 8.
        let (verb, value) = match command >> 16 & 0xF {
            0x7 | 0xF => (command >> 8 & 0xFFF, command & 0xFF),
            verb => (verb, command & 0xFFFF),
        };
        Some(self.answer(node, verb, value))
    }

    fn answer(&mut self, node: u32, verb: u32, value: u32) -> u32 {
        match (node, verb) {
            (_, 0xF00) => parameter(node, value),
            (SOCKET, 0xF02) if value == 0 => CONVERTER,
            (CONVERTER, 0x2) => {
                self.format = value as u16;
                0
            }
            (CONVERTER, 0xA) => self.format.into(),
            (CONVERTER, 0x706) => {
                self.stream = value as u8;
                0
            }
            (CONVERTER, 0xF06) => self.stream.into(),
            (SOCKET, 0x707) => {
                self.socket = value as u8;
                0
            }
            (SOCKET, 0xF07) => self.socket.into(),
            (SOCKET, 0xF1C) => SOCKET_ROLE,
            (FUNCTION, 0xF20) => IDENTITY,
            (FUNCTION..=SOCKET, 0x705) => {
                self.power[node as usize] = value as u8 & 0xF;
                0
            }
            (FUNCTION..=SOCKET, 0xF05) => {
                // État demandé, aussitôt atteint.
                u32::from(self.power[node as usize]) * 0x11
            }
            (FUNCTION, 0x7FF) => {
                *self = Self::default();
                0
            }
            _ => 0,
        }
    }
}

fn parameter(node: u32, parameter: u32) -> u32 {
    match (node, parameter) {
        (ROOT, 0x00) => IDENTITY,
        (ROOT, 0x02) => REVISION,
        // Premier nœud enfant, puis leur nombre.
        (ROOT, 0x04) => FUNCTION << 16 | 1,
        (FUNCTION, 0x04) => CONVERTER << 16 | 2,
        (FUNCTION, 0x05) => 1, // audio
        (FUNCTION, 0x08) => 0x808,
        (CONVERTER, 0x09) => 1 << 4 | 1, // sortie stéréo, formats propres
        (FUNCTION | CONVERTER, 0x0A) => RATES,
        (FUNCTION | CONVERTER, 0x0B) => 1, // échantillons entiers
        (SOCKET, 0x09) => 4 << 20 | 1 << 8 | 1, // prise stéréo, reliée
        (SOCKET, 0x0C) => 1 << 4,          // sortie
        (SOCKET, 0x0E) => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_leads_from_the_converter_to_the_socket() {
        let mut codec = Codec::default();
        let mut ask = |node: u32, verb: u32| codec.run(node << 20 | verb).unwrap();
        assert_eq!(ask(0, 0xF_0004), 0x0001_0001);
        assert_eq!(ask(1, 0xF_0004), 0x0002_0002);
        assert_eq!(ask(2, 0xF_0009) >> 20, 0);
        assert_eq!(ask(3, 0xF_0009) >> 20, 4);
        assert_eq!(ask(3, 0xF_0200), 2);
    }

    #[test]
    fn hears_only_the_selected_stream() {
        let mut codec = Codec::default();
        assert!(!codec.hears(0));
        codec.run(2 << 20 | 0x7_0630);
        assert!(codec.hears(3) && !codec.hears(1));
        // Prise coupée, puis remise à zéro.
        codec.run(3 << 20 | 0x7_0700);
        assert!(!codec.hears(3));
        codec.run(1 << 20 | 0x7_FF00);
        assert!(!codec.hears(3));
        assert_eq!(codec.run(1 << 28), None);
    }

    #[test]
    fn format_and_power_read_back() {
        let mut codec = Codec::default();
        codec.run(2 << 20 | 0x2_4011);
        assert_eq!(codec.run(2 << 20 | 0xA_0000), Some(0x4011));
        codec.run(1 << 20 | 0x7_0503);
        assert_eq!(codec.run(1 << 20 | 0xF_0500), Some(0x33));
    }
}
