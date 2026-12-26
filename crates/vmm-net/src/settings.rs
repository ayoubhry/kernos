//! Réglages d'un réseau, et leur forme écrite.

use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::str::FromStr;

/// Adresse d'une carte réseau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mac(pub [u8; 6]);

impl Mac {
    /// Adresse tirée au hasard dans la plage des machines virtuelles.
    pub fn random() -> Self {
        let [a, b, c, ..] = RandomState::new().hash_one("mac").to_le_bytes();
        Self([0x52, 0x54, 0, a, b, c])
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

impl FromStr for Mac {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let bytes: Option<Vec<u8>> = text
            .split(':')
            .map(|part| {
                let valid = part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit());
                valid.then(|| u8::from_str_radix(part, 16).ok()).flatten()
            })
            .collect();
        bytes
            .and_then(|bytes| <[u8; 6]>::try_from(bytes).ok())
            // Une carte n'a pas une adresse de groupe.
            .filter(|bytes| bytes[0] & 1 == 0)
            .map(Self)
            .ok_or_else(|| format!("« {text} » n'est pas une adresse MAC"))
    }
}

/// Plage d'adresses d'un réseau. Kernos s'y réserve la deuxième adresse
/// (passerelle et DHCP) et la troisième (DNS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subnet {
    network: Ipv4Addr,
    prefix_len: u8,
}

impl Subnet {
    /// Celle du NAT privé d'une VM.
    pub const PRIVATE: Self = Self {
        network: Ipv4Addr::new(10, 0, 2, 0),
        prefix_len: 24,
    };

    /// Réseau qui contient `ip` ; `None` s'il est trop petit, trop grand ou
    /// réservé à un autre usage.
    pub fn new(ip: Ipv4Addr, prefix_len: u8) -> Option<Self> {
        if !(8..=28).contains(&prefix_len) || matches!(ip.octets()[0], 0 | 127 | 224..) {
            return None;
        }
        let mask = u32::MAX << (32 - prefix_len);
        Some(Self {
            network: Ipv4Addr::from_bits(ip.to_bits() & mask),
            prefix_len,
        })
    }

    pub fn prefix_len(self) -> u8 {
        self.prefix_len
    }

    pub fn mask(self) -> Ipv4Addr {
        Ipv4Addr::from_bits(u32::MAX << (32 - self.prefix_len))
    }

    /// Adresse à cette place dans le réseau.
    pub fn address(self, position: u32) -> Ipv4Addr {
        Ipv4Addr::from_bits(self.network.to_bits() + position)
    }

    pub fn gateway(self) -> Ipv4Addr {
        self.address(2)
    }

    pub fn dns(self) -> Ipv4Addr {
        self.address(3)
    }

    fn broadcast(self) -> Ipv4Addr {
        Ipv4Addr::from_bits(self.network.to_bits() | !self.mask().to_bits())
    }

    pub fn contains(self, ip: Ipv4Addr) -> bool {
        ip.to_bits() & self.mask().to_bits() == self.network.to_bits()
    }

    /// L'adresse peut-elle être celle d'une VM ?
    pub fn is_guest(self, ip: Ipv4Addr) -> bool {
        let reserved = [self.network, self.gateway(), self.dns(), self.broadcast()];
        self.contains(ip) && !reserved.contains(&ip)
    }

    /// Adresses que le DHCP distribue sans autre réglage.
    pub fn default_range(self) -> (Ipv4Addr, Ipv4Addr) {
        let last = Ipv4Addr::from_bits(self.broadcast().to_bits() - 1);
        let first = if self.prefix_len <= 27 { 15 } else { 4 };
        (self.address(first), last.min(self.address(254)))
    }
}

impl fmt::Display for Subnet {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix_len)
    }
}

impl FromStr for Subnet {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parse = || {
            let (ip, prefix_len) = text.trim().split_once('/')?;
            Self::new(ip.parse().ok()?, prefix_len.parse().ok()?)
        };
        parse().ok_or_else(|| {
            format!("« {text} » n'est pas une plage d'adresses, comme 192.168.50.0/24")
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Tcp,
    Udp,
}

/// Port de l'hôte qui mène à une VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Forward {
    pub protocol: Protocol,
    /// 127.0.0.1 n'accepte que les programmes de l'hôte ; 0.0.0.0, tout son
    /// réseau.
    pub host: SocketAddrV4,
    pub guest: SocketAddrV4,
}

impl fmt::Display for Forward {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let protocol = match self.protocol {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
        };
        write!(f, "{protocol}:{}-{}", self.host, self.guest)
    }
}

impl FromStr for Forward {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parse = || {
            let (protocol, ends) = text.split_once(':')?;
            let (host, guest) = ends.split_once('-')?;
            let forward = Self {
                protocol: match protocol {
                    "tcp" => Protocol::Tcp,
                    "udp" => Protocol::Udp,
                    _ => return None,
                },
                host: host.parse().ok()?,
                guest: guest.parse().ok()?,
            };
            (forward.host.port() != 0 && forward.guest.port() != 0).then_some(forward)
        };
        parse().ok_or_else(|| {
            format!("redirection « {text} » illisible ; exemple : tcp:127.0.0.1:2222-10.0.2.15:22")
        })
    }
}

/// Adresse donnée à une carte par le DHCP.
pub type Lease = (Mac, Ipv4Addr);

/// Services que Kernos rend sur un réseau.
#[derive(Debug, Clone)]
pub struct NetworkSettings {
    pub subnet: Subnet,
    /// Mène à Internet et au réseau de l'hôte, par NAT.
    pub internet: bool,
    /// Première et dernière adresses distribuées par le DHCP, s'il est actif.
    pub dhcp: Option<(Ipv4Addr, Ipv4Addr)>,
    pub forwards: Vec<Forward>,
    /// Adresses déjà données, de la plus ancienne à la plus récente.
    pub leases: Vec<Lease>,
}

impl NetworkSettings {
    /// Adresse de la VM sur son NAT privé.
    pub const PRIVATE_GUEST: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);

    /// Réseau d'une VM seule derrière son NAT.
    pub fn private(forwards: Vec<Forward>) -> Self {
        Self {
            subnet: Subnet::PRIVATE,
            internet: true,
            dhcp: Some((Self::PRIVATE_GUEST, Self::PRIVATE_GUEST)),
            forwards,
            leases: Vec::new(),
        }
    }

    /// Faux si les VM ne sont reliées qu'entre elles.
    pub(crate) fn needs_router(&self) -> bool {
        self.internet || self.dhcp.is_some() || !self.forwards.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_written_as_they_are_read() {
        for text in ["10.0.2.0/24", "172.16.0.0/12", "192.168.1.16/28"] {
            assert_eq!(text.parse::<Subnet>().unwrap().to_string(), text);
        }
        assert_eq!(
            "192.168.5.77/24".parse::<Subnet>().unwrap().to_string(),
            "192.168.5.0/24"
        );
        for text in [
            "10.0.2.0",
            "127.0.0.0/8",
            "10.0.0.0/30",
            "224.0.0.0/8",
            "x/24",
        ] {
            assert!(text.parse::<Subnet>().is_err(), "{text}");
        }
        let text = "udp:0.0.0.0:53-192.168.5.4:5353";
        assert_eq!(text.parse::<Forward>().unwrap().to_string(), text);
        for text in ["tcp:127.0.0.1:0-10.0.2.15:22", "tcp:2222-22", "icmp:1-2"] {
            assert!(text.parse::<Forward>().is_err(), "{text}");
        }
        let mac = Mac::random();
        assert_eq!(mac.to_string().parse(), Ok(mac));
        for text in ["52:54:00:12:34", "52:54:00:12:34:+5", "01:00:5e:00:00:01"] {
            assert!(text.parse::<Mac>().is_err(), "{text}");
        }
    }

    #[test]
    fn reserved_addresses_are_not_for_guests() {
        let subnet: Subnet = "192.168.1.16/28".parse().unwrap();
        for last in [15, 16, 18, 19, 31, 32] {
            assert!(!subnet.is_guest(Ipv4Addr::new(192, 168, 1, last)), "{last}");
        }
        let (first, last) = subnet.default_range();
        assert_eq!((first.octets()[3], last.octets()[3]), (20, 30));
        assert!(subnet.is_guest(first) && subnet.is_guest(last));
        let (first, last) = Subnet::PRIVATE.default_range();
        assert_eq!(first, NetworkSettings::PRIVATE_GUEST);
        assert_eq!(last, Ipv4Addr::new(10, 0, 2, 254));
    }
}
