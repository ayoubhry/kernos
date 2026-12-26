//! Adresses IP et MAC du labo.

use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

fn mask_bits(len: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(len)).unwrap_or(0)
}

/// Longueur du préfixe, depuis « 24 » ou « 255.255.255.0 ».
fn parse_len(text: &str) -> Option<u8> {
    if let Ok(len) = text.parse::<u8>() {
        return (len <= 32).then_some(len);
    }
    let bits = text.parse::<Ipv4Addr>().ok()?.to_bits();
    let len = bits.leading_ones() as u8;
    (mask_bits(len) == bits).then_some(len)
}

/// Lit « 192.168.1.10/24 » ou « 192.168.1.10 255.255.255.0 ».
fn parse_pair(text: &str) -> Option<(Ipv4Addr, u8)> {
    let text = text.trim();
    let (ip, len) = text
        .split_once('/')
        .or_else(|| text.split_once(char::is_whitespace))?;
    Some((ip.trim().parse().ok()?, parse_len(len.trim())?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Subnet {
    ip: Ipv4Addr,
    len: u8,
}

impl Subnet {
    pub const ANY: Self = Self {
        ip: Ipv4Addr::UNSPECIFIED,
        len: 0,
    };

    /// Réseau de cette taille qui contient `ip`.
    pub fn new(ip: Ipv4Addr, len: u8) -> Self {
        Self {
            ip: Ipv4Addr::from_bits(ip.to_bits() & mask_bits(len)),
            len,
        }
    }

    /// Même chose avec un masque inversé, comme « 0.0.0.255 ».
    pub fn with_wildcard(ip: Ipv4Addr, wildcard: Ipv4Addr) -> Option<Self> {
        let len = parse_len(&(!wildcard).to_string())?;
        Some(Self::new(ip, len))
    }

    pub fn wildcard(self) -> Ipv4Addr {
        !self.mask()
    }

    /// Adresse de diffusion.
    pub fn broadcast(self) -> Ipv4Addr {
        self.ip | self.wildcard()
    }

    /// Adresses qu'un appareil peut prendre.
    pub fn hosts(self) -> impl Iterator<Item = Ipv4Addr> {
        let (first, last) = (self.ip.to_bits(), self.broadcast().to_bits());
        (first.saturating_add(1)..last).map(Ipv4Addr::from_bits)
    }

    pub fn prefix_len(self) -> u8 {
        self.len
    }

    /// Route par défaut, qui couvre toutes les adresses.
    pub fn is_default(self) -> bool {
        self.len == 0
    }

    pub fn ip(self) -> Ipv4Addr {
        self.ip
    }

    pub fn mask(self) -> Ipv4Addr {
        Ipv4Addr::from_bits(mask_bits(self.len))
    }

    pub fn contains(self, ip: Ipv4Addr) -> bool {
        ip.to_bits() & mask_bits(self.len) == self.ip.to_bits()
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.contains(other.ip) || other.contains(self.ip)
    }
}

impl fmt::Display for Subnet {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}/{}", self.ip, self.len)
    }
}

impl FromStr for Subnet {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (ip, len) = parse_pair(text)
            .ok_or_else(|| format!("« {text} » n'est pas un réseau, comme 192.168.2.0/24"))?;
        let subnet = Self::new(ip, len);
        match subnet.ip == ip {
            true => Ok(subnet),
            false => Err(format!(
                "{ip} n'est pas un début de réseau : essayez {subnet}"
            )),
        }
    }
}

/// Adresse d'une carte, avec son masque.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address {
    ip: Ipv4Addr,
    len: u8,
}

impl Address {
    pub fn ip(self) -> Ipv4Addr {
        self.ip
    }

    pub fn subnet(self) -> Subnet {
        Subnet::new(self.ip, self.len)
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}/{}", self.ip, self.len)
    }
}

impl FromStr for Address {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (ip, len) = parse_pair(text)
            .ok_or_else(|| format!("« {text} » n'est pas une adresse, comme 192.168.1.10/24"))?;
        if !(1..=30).contains(&len) {
            return Err("le masque doit aller de /1 à /30".into());
        }
        if matches!(ip.octets()[0], 0 | 127 | 224..) {
            return Err(format!("{ip} est réservée à un autre usage"));
        }
        let address = Self { ip, len };
        let host = ip.to_bits() & !mask_bits(len);
        if host == 0 {
            return Err(format!("{ip} est l'adresse du réseau lui-même"));
        }
        if host == !mask_bits(len) {
            return Err(format!("{ip} est l'adresse de diffusion du réseau"));
        }
        Ok(address)
    }
}

macro_rules! as_text {
    ($type:ty) => {
        impl TryFrom<String> for $type {
            type Error = String;

            fn try_from(text: String) -> Result<Self, String> {
                text.parse()
            }
        }

        impl From<$type> for String {
            fn from(value: $type) -> Self {
                value.to_string()
            }
        }
    };
}

as_text!(Subnet);
as_text!(Address);
as_text!(Mac);

/// Déduite de l'appareil et de son port, sauf pour une VM, qui a la sienne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Mac(pub [u8; 6]);

impl Mac {
    pub const BROADCAST: Self = Self([0xFF; 6]);

    pub fn of(device: u32, port: u8) -> Self {
        let [_, a, b, c] = device.to_be_bytes();
        Self([0x02, 0x4B, a, b, c, port])
    }

    /// Vrai pour une adresse de diffusion ou de groupe.
    pub fn is_group(self) -> bool {
        self.0[0] & 1 != 0
    }

    /// Vrai pour les adresses réservées aux échanges entre switchs voisins.
    pub fn is_switch_only(self) -> bool {
        self.0[..5] == [0x01, 0x80, 0xC2, 0, 0] && self.0[5] < 0x10
    }
}

impl FromStr for Mac {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let bytes: Option<Vec<u8>> = text
            .split(':')
            .map(|byte| u8::from_str_radix(byte, 16).ok())
            .collect();
        bytes
            .and_then(|bytes| bytes.try_into().ok())
            .map(Self)
            .ok_or_else(|| format!("« {text} » n'est pas une adresse MAC"))
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}
