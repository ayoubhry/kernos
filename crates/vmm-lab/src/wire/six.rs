//! Paquets IPv6, et les messages ICMPv6 qui remplacent ARP.

use std::net::Ipv6Addr;
use std::sync::Arc;

use super::{Flow, Message, PING_DATA, Refusal, checksum, flow_by_ports, word};
use crate::address::{Mac, Subnet6};

const HEADER: usize = 40;
const ICMP_HEADER: usize = 8;

const ICMP6: u8 = 58;

const UNREACHABLE: u8 = 1;
const EXPIRED: u8 = 3;
const ECHO_REQUEST: u8 = 128;
const ECHO_REPLY: u8 = 129;
const ROUTER_QUESTION: u8 = 133;
const ROUTER_ANSWER: u8 = 134;
const QUESTION: u8 = 135;
const ANSWER: u8 = 136;

/// Les messages entre voisins partent avec cette durée de vie : un routeur l'aurait
/// diminuée.
const NEAR: u8 = 255;
/// Ce qu'un message d'erreur cite au plus.
const MAX_QUOTED: usize = 1200;

/// Tous les appareils du câble, puis tous les routeurs.
pub const EVERYONE: Ipv6Addr = Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 0, 0, 1);
pub const ROUTERS: Ipv6Addr = Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 0, 0, 2);

#[derive(Clone)]
pub struct Packet6 {
    pub from: Ipv6Addr,
    pub to: Ipv6Addr,
    pub ttl: u8,
    /// Paquet entier. La durée de vie ci-dessus le remplace.
    bytes: Arc<[u8]>,
}

/// Message entre voisins.
pub enum Near {
    /// « Qui a cette adresse ? », avec la MAC de qui demande.
    Question {
        target: Ipv6Addr,
        mac: Option<Mac>,
    },
    Answer {
        target: Ipv6Addr,
        mac: Option<Mac>,
    },
    /// « Y a-t-il un routeur ? »
    RouterQuestion,
    RouterAnswer,
}

fn ip(bytes: &[u8], at: usize) -> Option<Ipv6Addr> {
    let octets: [u8; 16] = bytes.get(at..at + 16)?.try_into().ok()?;
    Some(octets.into())
}

/// Adresse MAC jointe à un message, parmi ses options.
fn mac_option(mut options: &[u8], wanted: u8) -> Option<Mac> {
    while let [kind, len, ..] = *options {
        let len = usize::from(len) * 8;
        let option = options.get(..len).filter(|option| !option.is_empty())?;
        if kind == wanted {
            return Some(Mac(option.get(2..8)?.try_into().ok()?));
        }
        options = &options[len..];
    }
    None
}

fn flow(bytes: &[u8]) -> Option<Flow> {
    let content = bytes.get(HEADER..)?;
    match (*bytes.get(6)?, *content.first()?) {
        (ICMP6, ECHO_REQUEST | ECHO_REPLY) => word(content, 4).map(Flow::Ping),
        (ICMP6, UNREACHABLE..=4) => flow(content.get(ICMP_HEADER..)?),
        (protocol, _) => flow_by_ports(protocol, content),
    }
}

/// Groupe où un appareil écoute les questions sur son adresse.
fn question_group(ip: Ipv6Addr) -> Ipv6Addr {
    let [.., a, b, c] = ip.octets();
    let low = u16::from_be_bytes([b, c]);
    Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 1, 0xFF00 | u16::from(a), low)
}

/// Adresse MAC d'un groupe.
pub fn group_mac(ip: Ipv6Addr) -> Mac {
    let [.., a, b, c, d] = ip.octets();
    Mac([0x33, 0x33, a, b, c, d])
}

impl Packet6 {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let total = HEADER + usize::from(word(bytes, 4)?);
        if bytes[0] >> 4 != 6 {
            return None;
        }
        let bytes = bytes.get(..total)?;
        Some(Self {
            from: ip(bytes, 8)?,
            to: ip(bytes, 24)?,
            ttl: bytes[7],
            bytes: bytes.into(),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.bytes.to_vec();
        bytes[7] = self.ttl;
        bytes
    }

    /// Message ICMPv6 ; sa somme de contrôle est calculée ici.
    fn icmp(from: Ipv6Addr, to: Ipv6Addr, ttl: u8, mut message: Vec<u8>) -> Self {
        let len = message.len() as u16;
        // En-tête fictif, qui ne sert qu'à la somme.
        let mut content = [from.octets(), to.octets()].concat();
        content.extend([0, 0]);
        content.extend(len.to_be_bytes());
        content.extend([0, 0, 0, ICMP6]);
        message[2..4].fill(0);
        content.extend(&message);
        let sum = checksum(&content);
        message[2..4].copy_from_slice(&sum.to_be_bytes());

        let mut bytes = vec![0x60, 0, 0, 0];
        bytes.extend(len.to_be_bytes());
        bytes.extend([ICMP6, ttl]);
        bytes.extend(from.octets());
        bytes.extend(to.octets());
        bytes.extend(message);
        Self {
            from,
            to,
            ttl,
            bytes: bytes.into(),
        }
    }

    pub fn request(from: Ipv6Addr, to: Ipv6Addr, ttl: u8, ident: u16) -> Self {
        let mut message = vec![ECHO_REQUEST, 0, 0, 0];
        message.extend(ident.to_be_bytes());
        message.extend([0, 1]);
        message.extend(PING_DATA);
        Self::icmp(from, to, ttl, message)
    }

    /// Réponse à cette demande d'écho, avec le même contenu.
    pub fn reply(&self, from: Ipv6Addr, ttl: u8) -> Self {
        let mut message = self.content().to_vec();
        message[0] = ECHO_REPLY;
        Self::icmp(from, self.from, ttl, message)
    }

    /// Refus de ce paquet, adressé à son expéditeur.
    pub fn refuse(&self, by: Ipv6Addr, ttl: u8, refusal: Refusal) -> Self {
        let (kind, code) = match refusal {
            Refusal::NoRoute => (UNREACHABLE, 0),
            Refusal::Filtered => (UNREACHABLE, 1),
            Refusal::NoHost => (UNREACHABLE, 3),
            Refusal::NoPort => (UNREACHABLE, 4),
            Refusal::Expired => (EXPIRED, 0),
        };
        let mut message = vec![kind, code, 0, 0, 0, 0, 0, 0];
        let quoted = self.to_bytes();
        message.extend(&quoted[..quoted.len().min(MAX_QUOTED)]);
        Self::icmp(by, self.from, ttl, message)
    }

    /// Demande à tous la MAC de `target`.
    pub fn question(from: Ipv6Addr, mac: Mac, target: Ipv6Addr) -> Self {
        let mut message = vec![QUESTION, 0, 0, 0, 0, 0, 0, 0];
        message.extend(target.octets());
        message.extend([1, 1]);
        message.extend(mac.0);
        Self::icmp(from, question_group(target), NEAR, message)
    }

    pub fn answer(target: Ipv6Addr, mac: Mac, to: Ipv6Addr, is_router: bool) -> Self {
        // Réponse à une question, qui remplace ce qui était connu.
        let (asked, replaces) = (!to.is_multicast(), 0x20);
        let flags = u8::from(is_router) << 7 | u8::from(asked) << 6 | replaces;
        let mut message = vec![ANSWER, 0, 0, 0, flags, 0, 0, 0];
        message.extend(target.octets());
        message.extend([2, 1]);
        message.extend(mac.0);
        Self::icmp(target, to, NEAR, message)
    }

    /// Un routeur se présente, et donne les réseaux où prendre une adresse.
    pub fn router_answer(from: Ipv6Addr, mac: Mac, to: Ipv6Addr, prefixes: &[Subnet6]) -> Self {
        let mut message = vec![ROUTER_ANSWER, 0, 0, 0, 64, 0];
        // Passerelle pour une demi-heure, sans autre délai imposé.
        message.extend(1800u16.to_be_bytes());
        message.extend([0; 8]);
        message.extend([1, 1]);
        message.extend(mac.0);
        for prefix in prefixes {
            message.extend([3, 4, prefix.prefix_len(), 0xC0]);
            message.extend(2_592_000u32.to_be_bytes());
            message.extend(604_800u32.to_be_bytes());
            message.extend([0; 4]);
            message.extend(prefix.ip().octets());
        }
        Self::icmp(from, to, NEAR, message)
    }

    fn content(&self) -> &[u8] {
        &self.bytes[HEADER..]
    }

    fn is_icmp(&self) -> bool {
        self.bytes[6] == ICMP6
    }

    pub fn near(&self) -> Option<Near> {
        let content = self.content();
        if !self.is_icmp() || self.ttl != NEAR || content.len() < ICMP_HEADER {
            return None;
        }
        let options = || content.get(24..).unwrap_or_default();
        Some(match content[0] {
            QUESTION => Near::Question {
                target: ip(content, 8)?,
                mac: mac_option(options(), 1),
            },
            ANSWER => Near::Answer {
                target: ip(content, 8)?,
                mac: mac_option(options(), 2),
            },
            ROUTER_QUESTION => Near::RouterQuestion,
            ROUTER_ANSWER => Near::RouterAnswer,
            _ => return None,
        })
    }

    pub fn message(&self) -> Message {
        let content = self.content();
        if !self.is_icmp() || content.len() < ICMP_HEADER {
            return Message::Data;
        }
        match content[0] {
            ECHO_REQUEST => Message::Request,
            ECHO_REPLY => Message::Reply,
            UNREACHABLE => Message::Unreachable,
            EXPIRED => Message::Expired,
            _ => Message::Data,
        }
    }

    pub fn flow(&self) -> Option<Flow> {
        flow(&self.bytes)
    }

    /// Vrai si un programme attend une réponse à ce paquet, par TCP ou UDP.
    pub fn asks_program(&self) -> bool {
        matches!(self.flow(), Some(Flow::Tcp(_) | Flow::Udp(_)))
    }

    /// Vrai si l'expéditeur attend qu'on le prévienne d'un échec.
    pub fn deserves_refusal(&self) -> bool {
        let is_known = !self.from.is_unspecified() && !self.to.is_multicast();
        is_known && (self.message() == Message::Request || self.asks_program())
    }
}
