//! Messages des services du labo : DHCP, DNS et web.

use std::net::Ipv4Addr;

use crate::address::Mac;
use crate::wire::{ip, word};

pub const DNS: u16 = 53;
pub const DHCP_SERVER: u16 = 67;
pub const DHCP_CLIENT: u16 = 68;
pub const WEB: u16 = 80;

/// Texte d'une page web : elle doit tenir dans un seul paquet.
pub const PAGE_LEN: usize = 300;

const DHCP_COOKIE: [u8; 4] = [99, 130, 83, 99];
const DHCP_OPTIONS: usize = 240;
/// Certains clients refusent un message plus court.
const DHCP_MIN: usize = 300;
/// Un jour, en secondes.
const LEASE: u32 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DhcpKind {
    Discover = 1,
    Offer = 2,
    Request = 3,
    Decline = 4,
    Ack = 5,
    Nak = 6,
    Release = 7,
    Inform = 8,
}

impl DhcpKind {
    const ALL: [Self; 8] = [
        Self::Discover,
        Self::Offer,
        Self::Request,
        Self::Decline,
        Self::Ack,
        Self::Nak,
        Self::Release,
        Self::Inform,
    ];

    pub fn is_answer(self) -> bool {
        matches!(self, Self::Offer | Self::Ack | Self::Nak)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dhcp {
    pub kind: DhcpKind,
    pub id: u32,
    pub client: Mac,
    /// Le client ne sait recevoir que des messages adressés à tous.
    pub broadcast: bool,
    /// Adresse dont le client se sert déjà.
    pub own: Option<Ipv4Addr>,
    pub offered: Option<Ipv4Addr>,
    /// Routeur qui a transmis la demande.
    pub relay: Option<Ipv4Addr>,
    pub server: Option<Ipv4Addr>,
    pub wanted: Option<Ipv4Addr>,
    pub mask: Option<Ipv4Addr>,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Option<Ipv4Addr>,
}

impl Dhcp {
    pub fn new(kind: DhcpKind, id: u32, client: Mac) -> Self {
        Self {
            kind,
            id,
            client,
            broadcast: false,
            own: None,
            offered: None,
            relay: None,
            server: None,
            wanted: None,
            mask: None,
            gateway: None,
            dns: None,
        }
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        // Ethernet, adresses MAC de 6 octets.
        if bytes.get(1..3)? != [1, 6] || bytes.get(236..DHCP_OPTIONS)? != DHCP_COOKIE {
            return None;
        }
        let known = |at| ip(bytes, at).filter(|ip| !ip.is_unspecified());
        let option = |wanted: u8| {
            let mut rest = &bytes[DHCP_OPTIONS..];
            loop {
                match *rest.first()? {
                    0 => rest = &rest[1..],
                    255 => return None,
                    code => {
                        let end = 2 + usize::from(*rest.get(1)?);
                        let data = rest.get(2..end)?;
                        if code == wanted {
                            return Some(data);
                        }
                        rest = &rest[end..];
                    }
                }
            }
        };
        let address = |code| option(code).and_then(|data| ip(data, 0));
        let kind = *option(53)?.first()?;
        Some(Self {
            kind: DhcpKind::ALL.into_iter().find(|k| *k as u8 == kind)?,
            id: u32::from_be_bytes(bytes[4..8].try_into().ok()?),
            client: Mac(bytes[28..34].try_into().ok()?),
            broadcast: bytes[10] & 0x80 != 0,
            own: known(12),
            offered: known(16),
            relay: known(24),
            server: address(54),
            wanted: address(50),
            mask: address(1),
            gateway: address(3),
            dns: address(6),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0; DHCP_OPTIONS];
        bytes[..3].copy_from_slice(&[if self.kind.is_answer() { 2 } else { 1 }, 1, 6]);
        bytes[4..8].copy_from_slice(&self.id.to_be_bytes());
        bytes[10] = if self.broadcast { 0x80 } else { 0 };
        for (at, ip) in [(12, self.own), (16, self.offered), (24, self.relay)] {
            let ip = ip.unwrap_or(Ipv4Addr::UNSPECIFIED);
            bytes[at..at + 4].copy_from_slice(&ip.octets());
        }
        bytes[28..34].copy_from_slice(&self.client.0);
        bytes[236..].copy_from_slice(&DHCP_COOKIE);
        bytes.extend([53, 1, self.kind as u8]);
        for (code, ip) in [
            (54, self.server),
            (50, self.wanted),
            (1, self.mask),
            (3, self.gateway),
            (6, self.dns),
        ] {
            if let Some(ip) = ip {
                bytes.extend([code, 4]);
                bytes.extend(ip.octets());
            }
        }
        if matches!(self.kind, DhcpKind::Offer | DhcpKind::Ack) && self.offered.is_some() {
            bytes.extend([51, 4]);
            bytes.extend(LEASE.to_be_bytes());
        }
        // Ce qu'un client simulé attend d'un vrai serveur.
        if !self.kind.is_answer() {
            bytes.extend([55, 3, 1, 3, 6]);
        }
        bytes.push(255);
        bytes.resize(bytes.len().max(DHCP_MIN), 0);
        bytes
    }

    /// La même demande, transmise par ce routeur sans rien perdre du reste.
    pub fn relayed(bytes: &[u8], by: Ipv4Addr) -> Vec<u8> {
        let mut bytes = bytes.to_vec();
        bytes[3] = bytes[3].saturating_add(1);
        bytes[24..28].copy_from_slice(&by.octets());
        bytes
    }
}

/// Nom écrit à cette place, et place de ce qui le suit.
fn dns_name(bytes: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut after = None;
    // Un renvoi peut boucler dans un message abîmé.
    for _ in 0..64 {
        let len = usize::from(*bytes.get(at)?);
        match len {
            0 => return Some((labels.join("."), after.unwrap_or(at + 1))),
            1..=63 => {
                let label = bytes.get(at + 1..at + 1 + len)?;
                labels.push(String::from_utf8_lossy(label).to_lowercase());
                at += 1 + len;
            }
            192.. => {
                after = after.or(Some(at + 2));
                at = usize::from(word(bytes, at)? & 0x3FFF);
            }
            _ => return None,
        }
    }
    None
}

const DNS_HEADER: usize = 12;
const TYPE_A: u16 = 1;

/// Demande de l'adresse de ce nom ; `None` s'il ne peut pas s'écrire.
pub fn dns_query(id: u16, name: &str) -> Option<Vec<u8>> {
    let mut bytes = vec![0; DNS_HEADER];
    bytes[..2].copy_from_slice(&id.to_be_bytes());
    bytes[2] = 1;
    bytes[5] = 1;
    for label in name.trim_end_matches('.').split('.') {
        let len = u8::try_from(label.len()).ok();
        bytes.push(len.filter(|len| (1..=63).contains(len))?);
        bytes.extend(label.bytes());
    }
    bytes.extend([0, 0, TYPE_A as u8, 0, 1]);
    Some(bytes)
}

/// Répond à une demande d'après `find`.
pub fn dns_answer(query: &[u8], find: impl Fn(&str) -> Option<Ipv4Addr>) -> Option<Vec<u8>> {
    let (name, end) = dns_name(query, DNS_HEADER)?;
    if query[2] & 0x80 != 0 {
        return None;
    }
    let kind = word(query, end)?;
    let found = find(&name);
    let mut bytes = query.get(..end + 4)?.to_vec();
    bytes[2..DNS_HEADER].fill(0);
    bytes[2] = 0x85;
    bytes[3] = if found.is_some() { 0x80 } else { 0x83 };
    bytes[5] = 1;
    // Une demande d'adresse IPv6 reçoit une réponse vide.
    if let Some(ip) = found.filter(|_| kind == TYPE_A) {
        bytes[7] = 1;
        bytes.extend([0xC0, DNS_HEADER as u8, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        bytes.extend(ip.octets());
    }
    Some(bytes)
}

/// Première adresse donnée par cette réponse.
pub fn dns_result(answer: &[u8]) -> Option<Ipv4Addr> {
    let mut at = DNS_HEADER;
    for _ in 0..word(answer, 4)? {
        at = dns_name(answer, at)?.1 + 4;
    }
    for _ in 0..word(answer, 6)? {
        at = dns_name(answer, at)?.1;
        let (kind, len) = (word(answer, at)?, usize::from(word(answer, at + 8)?));
        if kind == TYPE_A && len == 4 {
            return ip(answer, at + 10);
        }
        at += 10 + len;
    }
    None
}

pub fn web_request(host: &str, path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n").into_bytes()
}

pub fn web_page(text: &str) -> Vec<u8> {
    let text: String = text.chars().take(PAGE_LEN).collect();
    format!(
        "HTTP/1.0 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{text}",
        text.len()
    )
    .into_bytes()
}

/// Première ligne et contenu d'une réponse web.
pub fn web_result(answer: &[u8]) -> (String, String) {
    let text = String::from_utf8_lossy(answer);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.lines().next().unwrap_or_default();
    (status.to_owned(), body.to_owned())
}
