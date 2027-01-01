//! Trames du labo, et leur forme sur un vrai câble pour les échanger avec les VM.

mod six;

use std::net::Ipv4Addr;
use std::sync::Arc;

use crate::address::Mac;
use crate::services::{DHCP_CLIENT, DHCP_SERVER, Dhcp};
pub use six::{EVERYONE, Near, Packet6, ROUTERS, group_mac};

const ETHERNET_HEADER: usize = 14;
const IPV4_HEADER: usize = 20;
const ICMP_HEADER: usize = 8;
const UDP_HEADER: usize = 8;
const TCP_HEADER: usize = 20;
const ARP_LEN: usize = 28;

const TYPE_IPV4: u16 = 0x0800;
const TYPE_IPV6: u16 = 0x86DD;
const TYPE_ARP: u16 = 0x0806;
const TYPE_VLAN: u16 = 0x8100;

const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;

const ECHO_REPLY: u8 = 0;
const UNREACHABLE: u8 = 3;
const ECHO_REQUEST: u8 = 8;
const EXPIRED: u8 = 11;

/// Contenu d'un ping simulé.
const PING_DATA: &[u8; 32] = b"abcdefghijklmnopqrstuvwabcdefghi";

#[derive(Clone)]
pub struct Frame {
    pub from: Mac,
    pub to: Mac,
    pub vlan: Option<u16>,
    pub payload: Payload,
}

#[derive(Clone)]
pub enum Payload {
    Arp {
        request: bool,
        sender: (Ipv4Addr, Mac),
        target: Ipv4Addr,
    },
    Ip(Packet),
    Ip6(Packet6),
    /// Ce que seuls les switchs transportent.
    Other {
        kind: u16,
        data: Arc<[u8]>,
    },
}

/// Ce que dit un paquet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Request,
    Reply,
    Unreachable,
    Expired,
    /// Tout le reste : TCP, UDP et les paquets inconnus des VM.
    Data,
}

/// Échange auquel appartient un paquet, ou celui dont parle un message d'erreur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Ping(u16),
    /// Désignés par le port du client.
    Tcp(u16),
    Udp(u16),
    Dhcp(u32),
}

/// Datagramme UDP ou segment TCP.
pub struct Segment<'a> {
    pub from: u16,
    pub to: u16,
    pub tcp: Option<Tcp>,
    pub data: &'a [u8],
}

#[derive(Debug, Clone, Copy)]
pub struct Tcp {
    pub flags: u8,
    pub seq: u32,
    pub ack: u32,
}

impl Tcp {
    pub const FIN: u8 = 1;
    pub const SYN: u8 = 2;
    pub const RST: u8 = 4;
    pub const PUSH: u8 = 8;
    pub const ACK: u8 = 16;

    pub fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// Adresse et port ; pour un ping, son numéro tient lieu de port.
pub type Speaker = (Ipv4Addr, u16);

/// Les deux bouts d'un échange. Un message d'erreur compte dans celui dont il parle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Talk {
    pub protocol: &'static str,
    pub from: Speaker,
    pub to: Speaker,
}

/// Raison d'un refus, comme l'écrit ICMP.
#[derive(Clone, Copy)]
pub enum Refusal {
    NoRoute,
    NoHost,
    NoPort,
    /// Interdit par une liste de filtrage.
    Filtered,
    Expired,
}

/// Paquet IPv4.
#[derive(Clone)]
pub struct Packet {
    pub from: Ipv4Addr,
    pub to: Ipv4Addr,
    pub ttl: u8,
    /// Paquet entier. Les adresses et la durée de vie ci-dessus le remplacent.
    bytes: Arc<[u8]>,
}

pub fn word(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at + 2)?;
    Some(u16::from_be_bytes([pair[0], pair[1]]))
}

fn mac(bytes: &[u8], at: usize) -> Option<Mac> {
    Some(Mac(bytes.get(at..at + 6)?.try_into().ok()?))
}

pub fn ip(bytes: &[u8], at: usize) -> Option<Ipv4Addr> {
    let octets: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(octets.into())
}

fn long(bytes: &[u8], at: usize) -> Option<u32> {
    Some(ip(bytes, at)?.to_bits())
}

/// Échange d'un paquet, même coupé comme dans un message d'erreur.
fn flow(bytes: &[u8]) -> Option<Flow> {
    let content = bytes.get(usize::from(bytes.first()? & 15) * 4..)?;
    if word(bytes, 6)? & 0x1FFF != 0 {
        return None;
    }
    let protocol = *bytes.get(9)?;
    if protocol == ICMP {
        return match *content.first()? {
            ECHO_REQUEST | ECHO_REPLY => word(content, 4).map(Flow::Ping),
            UNREACHABLE | EXPIRED => flow(content.get(ICMP_HEADER..)?),
            _ => None,
        };
    }
    flow_by_ports(protocol, content)
}

/// Échange reconnu à ses ports.
fn flow_by_ports(protocol: u8, content: &[u8]) -> Option<Flow> {
    let (from, to) = (word(content, 0)?, word(content, 2)?);
    match protocol {
        TCP => Some(Flow::Tcp(from.max(to))),
        UDP if from.min(to) == DHCP_SERVER => long(content, UDP_HEADER + 4).map(Flow::Dhcp),
        UDP => Some(Flow::Udp(from.max(to))),
        _ => None,
    }
}

/// Protocole et ports d'un paquet, même coupé comme dans un message d'erreur.
fn ports(bytes: &[u8]) -> Option<(&'static str, u16, u16)> {
    let content = bytes.get(usize::from(bytes.first()? & 15) * 4..)?;
    if word(bytes, 6)? & 0x1FFF != 0 {
        return None;
    }
    match (*bytes.get(9)?, *content.first()?) {
        (TCP, _) => Some(("tcp", word(content, 0)?, word(content, 2)?)),
        (UDP, _) => Some(("udp", word(content, 0)?, word(content, 2)?)),
        (ICMP, ECHO_REQUEST | ECHO_REPLY) => {
            let ident = word(content, 4)?;
            Some(("icmp", ident, ident))
        }
        _ => None,
    }
}

/// Met à jour une somme de contrôle après un changement, sans tout relire.
fn adjust(bytes: &mut [u8], at: usize, old: &[u8], new: &[u8]) {
    let Some(known) = word(bytes, at) else {
        return;
    };
    let mut sum = u32::from(!known);
    for (old, new) in old.as_chunks().0.iter().zip(new.as_chunks().0) {
        sum += u32::from(!u16::from_be_bytes(*old)) + u32::from(u16::from_be_bytes(*new));
    }
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    bytes[at..at + 2].copy_from_slice(&(!(sum as u16)).to_be_bytes());
}

/// Change l'expéditeur ou le destinataire d'un paquet, et les sommes de contrôle
/// qui en dépendent, sauf celle de l'en-tête IPv4.
fn rewrite(bytes: &mut [u8], source: bool, ip: Ipv4Addr, port: Option<u16>) {
    let (address_at, port_at) = if source { (12, 0) } else { (16, 2) };
    let has_ports = ports(bytes).is_some();
    let header = usize::from(bytes[0] & 15) * 4;
    let protocol = bytes[9];
    let Some(place) = bytes.get_mut(address_at..address_at + 4) else {
        return;
    };
    let old_ip: [u8; 4] = [place[0], place[1], place[2], place[3]];
    place.copy_from_slice(&ip.octets());
    if !has_ports {
        return;
    }
    let content = &mut bytes[header..];
    let (port_at, sum_at) = match protocol {
        TCP => (port_at, 16),
        UDP => (port_at, 6),
        _ => (4, 2),
    };
    // En UDP, zéro veut dire « sans somme de contrôle ».
    let has_sum = protocol != UDP || word(content, sum_at) != Some(0);
    if has_sum && protocol != ICMP {
        adjust(content, sum_at, &old_ip, &ip.octets());
    }
    if let (Some(new), Some(old)) = (port, word(content, port_at)) {
        content[port_at..port_at + 2].copy_from_slice(&new.to_be_bytes());
        if has_sum {
            adjust(content, sum_at, &old.to_be_bytes(), &new.to_be_bytes());
        }
    }
}

/// Somme de contrôle des en-têtes IPv4, ICMP et TCP.
pub fn checksum(bytes: &[u8]) -> u16 {
    let words = bytes.chunks(2);
    let mut sum: u32 = words
        .map(|pair| u32::from(pair[0]) << 8 | u32::from(pair.get(1).copied().unwrap_or(0)))
        .sum();
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

impl Packet {
    fn read(bytes: &[u8]) -> Option<Self> {
        let first = *bytes.first()?;
        let (header, total) = (usize::from(first & 15) * 4, usize::from(word(bytes, 2)?));
        if first >> 4 != 4 || header < IPV4_HEADER || total < header {
            return None;
        }
        // Une trame courte finit par du remplissage.
        let bytes = bytes.get(..total)?;
        Some(Self {
            from: ip(bytes, 12)?,
            to: ip(bytes, 16)?,
            ttl: bytes[8],
            bytes: bytes.into(),
        })
    }

    fn new(protocol: u8, from: Ipv4Addr, to: Ipv4Addr, ttl: u8, content: &[u8]) -> Self {
        let mut bytes = vec![0; IPV4_HEADER];
        bytes[0] = 0x45;
        let total = (IPV4_HEADER + content.len()) as u16;
        bytes[2..4].copy_from_slice(&total.to_be_bytes());
        bytes[9] = protocol;
        bytes.extend(content);
        Self {
            from,
            to,
            ttl,
            bytes: bytes.into(),
        }
    }

    /// Paquet ICMP ; sa somme de contrôle est calculée ici.
    fn icmp(from: Ipv4Addr, to: Ipv4Addr, ttl: u8, mut message: Vec<u8>) -> Self {
        message[2..4].fill(0);
        let sum = checksum(&message);
        message[2..4].copy_from_slice(&sum.to_be_bytes());
        Self::new(ICMP, from, to, ttl, &message)
    }

    /// Datagramme UDP, sans somme de contrôle : elle est facultative.
    pub fn udp(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16), ttl: u8, data: &[u8]) -> Self {
        let mut content = Vec::with_capacity(UDP_HEADER + data.len());
        let len = (UDP_HEADER + data.len()) as u16;
        for value in [from.1, to.1, len, 0] {
            content.extend(value.to_be_bytes());
        }
        content.extend(data);
        Self::new(UDP, from.0, to.0, ttl, &content)
    }

    /// Segment TCP. Sa somme de contrôle dépend des deux adresses.
    pub fn tcp(
        from: (Ipv4Addr, u16),
        to: (Ipv4Addr, u16),
        ttl: u8,
        header: Tcp,
        data: &[u8],
    ) -> Self {
        let len = (TCP_HEADER + data.len()) as u16;
        // En-tête fictif, qui ne sert qu'à la somme.
        let mut content = [from.0.octets(), to.0.octets()].concat();
        content.extend([0, TCP]);
        content.extend(len.to_be_bytes());
        let start = content.len();
        content.extend(from.1.to_be_bytes());
        content.extend(to.1.to_be_bytes());
        content.extend(header.seq.to_be_bytes());
        content.extend(header.ack.to_be_bytes());
        content.extend([(TCP_HEADER as u8 / 4) << 4, header.flags]);
        content.extend(u16::MAX.to_be_bytes());
        content.extend([0; 4]);
        content.extend(data);
        let sum = checksum(&content);
        content[start + 16..start + 18].copy_from_slice(&sum.to_be_bytes());
        Self::new(TCP, from.0, to.0, ttl, &content[start..])
    }

    /// Demande d'écho, dont l'expéditeur reste à remplir.
    pub fn request(to: Ipv4Addr, ttl: u8, ident: u16) -> Self {
        let mut message = vec![ECHO_REQUEST, 0, 0, 0];
        message.extend(ident.to_be_bytes());
        message.extend([0, 1]);
        message.extend(PING_DATA);
        Self::icmp(Ipv4Addr::UNSPECIFIED, to, ttl, message)
    }

    /// Réponse à cette demande d'écho, avec le même contenu.
    pub fn reply(&self, ttl: u8) -> Self {
        let mut message = self.content().to_vec();
        message[0] = ECHO_REPLY;
        Self::icmp(self.to, self.from, ttl, message)
    }

    /// Refus de ce paquet, adressé à son expéditeur et qui en cite le début.
    pub fn refuse(&self, by: Ipv4Addr, ttl: u8, refusal: Refusal) -> Self {
        let (kind, code) = match refusal {
            Refusal::NoRoute => (UNREACHABLE, 0),
            Refusal::NoHost => (UNREACHABLE, 1),
            Refusal::NoPort => (UNREACHABLE, 3),
            Refusal::Filtered => (UNREACHABLE, 13),
            Refusal::Expired => (EXPIRED, 0),
        };
        let mut message = vec![kind, code, 0, 0, 0, 0, 0, 0];
        let quoted = self.to_bytes();
        let end = quoted.len().min(self.header_len() + 8);
        message.extend(&quoted[..end]);
        Self::icmp(by, self.from, ttl, message)
    }

    fn header_len(&self) -> usize {
        usize::from(self.bytes[0] & 15) * 4
    }

    fn content(&self) -> &[u8] {
        &self.bytes[self.header_len()..]
    }

    fn is_fragment(&self) -> bool {
        word(&self.bytes, 6).is_some_and(|flags| flags & 0x3FFF != 0)
    }

    pub fn is_icmp(&self) -> bool {
        self.bytes[9] == ICMP
    }

    pub fn message(&self) -> Message {
        let content = self.content();
        if !self.is_icmp() || self.is_fragment() || content.len() < ICMP_HEADER {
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

    /// Paquet dont parle ce message d'erreur, et sa place.
    fn quoted(&self) -> Option<(usize, &[u8])> {
        let is_error = matches!(self.message(), Message::Unreachable | Message::Expired);
        let at = self.header_len() + ICMP_HEADER;
        let quoted = self.bytes.get(at..).filter(|_| is_error)?;
        (quoted.len() >= IPV4_HEADER).then_some((at, quoted))
    }

    pub fn talk(&self) -> Option<Talk> {
        if let Some((_, quoted)) = self.quoted() {
            let (protocol, from, to) = ports(quoted)?;
            // Vu de l'autre côté : l'erreur revient vers l'expéditeur.
            return Some(Talk {
                protocol,
                from: (ip(quoted, 16)?, to),
                to: (ip(quoted, 12)?, from),
            });
        }
        let (protocol, from, to) = ports(&self.bytes)?;
        Some(Talk {
            protocol,
            from: (self.from, from),
            to: (self.to, to),
        })
    }

    /// Même paquet, présenté comme venant d'ailleurs.
    pub fn with_source(&self, ip: Ipv4Addr, port: Option<u16>) -> Self {
        self.translated(true, ip, port)
    }

    /// Même paquet, pour un autre destinataire.
    pub fn with_target(&self, ip: Ipv4Addr, port: Option<u16>) -> Self {
        self.translated(false, ip, port)
    }

    fn translated(&self, source: bool, ip: Ipv4Addr, port: Option<u16>) -> Self {
        let mut bytes = self.to_bytes();
        match self.quoted() {
            Some((at, _)) => {
                let header = self.header_len();
                let place = if source { 12 } else { 16 };
                bytes[place..place + 4].copy_from_slice(&ip.octets());
                let quoted = &mut bytes[at..];
                rewrite(quoted, !source, ip, port);
                let len = (usize::from(quoted[0] & 15) * 4).min(quoted.len());
                quoted[10..12].fill(0);
                let sum = checksum(&quoted[..len]);
                quoted[10..12].copy_from_slice(&sum.to_be_bytes());
                let content = &mut bytes[header..];
                content[2..4].fill(0);
                let sum = checksum(content);
                content[2..4].copy_from_slice(&sum.to_be_bytes());
            }
            None => rewrite(&mut bytes, source, ip, port),
        }
        Self {
            from: if source { ip } else { self.from },
            to: if source { self.to } else { ip },
            ttl: self.ttl,
            bytes: bytes.into(),
        }
    }

    /// Ce qui s'adresse à un programme ; `None` pour un morceau de paquet.
    pub fn segment(&self) -> Option<Segment<'_>> {
        let content = self.content();
        if self.is_fragment() {
            return None;
        }
        let (tcp, data) = match self.bytes[9] {
            UDP => {
                let end = usize::from(word(content, 4)?);
                (None, content.get(UDP_HEADER..end)?)
            }
            TCP => {
                let tcp = Tcp {
                    seq: long(content, 4)?,
                    ack: long(content, 8)?,
                    flags: *content.get(13)?,
                };
                (Some(tcp), content.get(usize::from(content[12] >> 4) * 4..)?)
            }
            _ => return None,
        };
        Some(Segment {
            from: word(content, 0)?,
            to: word(content, 2)?,
            tcp,
            data,
        })
    }

    /// Message DHCP adressé à ce port.
    pub fn dhcp(&self, port: u16) -> Option<Dhcp> {
        let segment = self.segment()?;
        let is_dhcp = segment.tcp.is_none() && segment.to == port;
        is_dhcp.then(|| Dhcp::read(segment.data)).flatten()
    }

    /// Vrai pour ce que renvoie le côté qui a été interrogé.
    pub fn is_answer(&self) -> bool {
        match self.message() {
            Message::Request => false,
            Message::Data => {
                let dhcp = self
                    .dhcp(DHCP_CLIENT)
                    .or_else(|| self.dhcp(DHCP_SERVER))
                    .map(|dhcp| dhcp.kind.is_answer());
                let by_port = || self.segment().is_none_or(|s| s.from < s.to);
                dhcp.unwrap_or_else(by_port)
            }
            _ => true,
        }
    }

    /// Vrai si l'expéditeur attend qu'on le prévienne d'un échec.
    pub fn deserves_refusal(&self) -> bool {
        match self.message() {
            Message::Request => true,
            Message::Data => {
                let is_known = !self.from.is_unspecified() && !self.to.is_broadcast();
                !self.is_icmp() && is_known
            }
            _ => false,
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.bytes.to_vec();
        bytes[8] = self.ttl;
        bytes[10..12].fill(0);
        bytes[12..16].copy_from_slice(&self.from.octets());
        bytes[16..20].copy_from_slice(&self.to.octets());
        let sum = checksum(&bytes[..self.header_len()]);
        bytes[10..12].copy_from_slice(&sum.to_be_bytes());
        bytes
    }
}

fn read_arp(bytes: &[u8]) -> Option<Payload> {
    let operation = word(bytes, 6)?;
    // Ethernet et IPv4, demande ou réponse.
    if bytes[..6] != [0, 1, 8, 0, 6, 4] || !(1..=2).contains(&operation) {
        return None;
    }
    Some(Payload::Arp {
        request: operation == 1,
        sender: (ip(bytes, 14)?, mac(bytes, 8)?),
        target: ip(bytes, 24)?,
    })
}

impl Frame {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let (to, from) = (mac(bytes, 0)?, mac(bytes, 6)?);
        let (mut kind, mut start, mut vlan) = (word(bytes, 12)?, ETHERNET_HEADER, None);
        if kind == TYPE_VLAN {
            // Le VLAN 0 ne donne qu'une priorité.
            vlan = Some(word(bytes, 14)? & 0xFFF).filter(|&vlan| vlan != 0);
            (kind, start) = (word(bytes, 16)?, start + 4);
        }
        let content = &bytes[start..];
        let known = match kind {
            TYPE_ARP => read_arp(content),
            TYPE_IPV4 => Packet::read(content).map(Payload::Ip),
            TYPE_IPV6 => Packet6::read(content).map(Payload::Ip6),
            _ => None,
        };
        let payload = known.unwrap_or_else(|| Payload::Other {
            kind,
            data: content.into(),
        });
        Some(Self {
            from,
            to,
            vlan,
            payload,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = [self.to.0, self.from.0].concat();
        if let Some(vlan) = self.vlan {
            bytes.extend(TYPE_VLAN.to_be_bytes());
            bytes.extend(vlan.to_be_bytes());
        }
        match &self.payload {
            Payload::Arp {
                request,
                sender,
                target,
            } => {
                bytes.extend(TYPE_ARP.to_be_bytes());
                let mut arp = Vec::with_capacity(ARP_LEN);
                arp.extend([0, 1, 8, 0, 6, 4, 0, if *request { 1 } else { 2 }]);
                arp.extend(sender.1.0);
                arp.extend(sender.0.octets());
                arp.extend(if *request { [0; 6] } else { self.to.0 });
                arp.extend(target.octets());
                bytes.extend(arp);
            }
            Payload::Ip(packet) => {
                bytes.extend(TYPE_IPV4.to_be_bytes());
                bytes.extend(packet.to_bytes());
            }
            Payload::Ip6(packet) => {
                bytes.extend(TYPE_IPV6.to_be_bytes());
                bytes.extend(packet.to_bytes());
            }
            Payload::Other { kind, data } => {
                bytes.extend(kind.to_be_bytes());
                bytes.extend(&data[..]);
            }
        }
        bytes
    }
}
