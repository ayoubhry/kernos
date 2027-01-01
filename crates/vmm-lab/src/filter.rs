//! Listes de filtrage des routeurs (ACL), écrites comme chez Cisco.

use std::fmt;
use std::iter::Peekable;
use std::net::Ipv4Addr;
use std::str::{FromStr, SplitWhitespace};

use serde::{Deserialize, Serialize};

use crate::address::Subnet;
use crate::wire::{Message, Packet, Tcp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Ip,
    Icmp,
    Tcp,
    Udp,
}

impl Protocol {
    const ALL: [Self; 4] = [Self::Ip, Self::Icmp, Self::Tcp, Self::Udp];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ip => "ip",
            Self::Icmp => "icmp",
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }

    fn has_ports(self) -> bool {
        matches!(self, Self::Tcp | Self::Udp)
    }
}

/// Précision facultative, en fin de règle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// Réponses d'une connexion TCP déjà ouverte.
    Established,
    Echo,
    EchoReply,
}

impl Detail {
    fn name(self) -> &'static str {
        match self {
            Self::Established => "established",
            Self::Echo => "echo",
            Self::EchoReply => "echo-reply",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rule {
    pub permit: bool,
    /// Absent dans une liste standard, qui ne regarde que l'expéditeur.
    pub protocol: Option<Protocol>,
    pub from: Subnet,
    pub from_port: Option<u16>,
    pub to: Subnet,
    pub to_port: Option<u16>,
    pub detail: Option<Detail>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Acl {
    /// Un nom, ou un numéro.
    pub name: String,
    pub extended: bool,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

const PORTS: [(&str, u16); 11] = [
    ("www", 80),
    ("domain", 53),
    ("ftp", 21),
    ("telnet", 23),
    ("smtp", 25),
    ("bootps", 67),
    ("bootpc", 68),
    ("ssh", 22),
    ("http", 80),
    ("https", 443),
    ("dns", 53),
];

pub fn parse_port(text: &str) -> Result<u16, String> {
    let known = PORTS.iter().find(|(name, _)| *name == text);
    known
        .map(|(_, port)| *port)
        .or_else(|| text.parse().ok())
        .ok_or_else(|| format!("« {text} » n'est pas un port"))
}

struct Words<'a>(Peekable<SplitWhitespace<'a>>);

impl<'a> Words<'a> {
    fn next(&mut self) -> Result<&'a str, String> {
        self.0.next().ok_or_else(|| "Règle incomplète".into())
    }

    fn take(&mut self, word: &str) -> bool {
        self.0.next_if_eq(&word).is_some()
    }

    fn ip(&mut self) -> Result<Ipv4Addr, String> {
        let text = self.next()?;
        text.parse()
            .map_err(|_| format!("« {text} » n'est pas une adresse IP"))
    }

    /// « any », « host 10.0.0.1 », « 10.0.0.0 0.0.0.255 » ou « 10.0.0.0/24 ».
    fn target(&mut self) -> Result<Subnet, String> {
        if self.take("any") {
            return Ok(Subnet::ANY);
        }
        if self.take("host") {
            return Ok(Subnet::new(self.ip()?, 32));
        }
        if self.0.peek().is_some_and(|word| word.contains('/')) {
            return self.next()?.parse();
        }
        let ip = self.ip()?;
        let wildcard = self.0.peek().and_then(|word| word.parse().ok());
        let Some(wildcard) = wildcard else {
            return Ok(Subnet::new(ip, 32));
        };
        self.next()?;
        Subnet::with_wildcard(ip, wildcard).ok_or_else(|| {
            format!("{wildcard} n'est pas un masque inversé, comme 0.0.0.255 pour un /24")
        })
    }

    fn port(&mut self, protocol: Protocol) -> Result<Option<u16>, String> {
        if !protocol.has_ports() || !self.take("eq") {
            return Ok(None);
        }
        parse_port(self.next()?).map(Some)
    }
}

impl FromStr for Rule {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.to_lowercase();
        let mut words = Words(text.split_whitespace().peekable());
        let permit = match words.next()? {
            "permit" => true,
            "deny" => false,
            _ => return Err("Une règle commence par « permit » ou « deny »".into()),
        };
        let mut protocols = Protocol::ALL.into_iter();
        let protocol = protocols.find(|protocol| words.take(protocol.name()));
        let from = words.target()?;
        let mut rule = Self {
            permit,
            protocol,
            from,
            from_port: None,
            to: Subnet::ANY,
            to_port: None,
            detail: None,
        };
        if let Some(protocol) = protocol {
            rule.from_port = words.port(protocol)?;
            rule.to = words.target()?;
            rule.to_port = words.port(protocol)?;
            let details: &[Detail] = match protocol {
                Protocol::Tcp => &[Detail::Established],
                Protocol::Icmp => &[Detail::Echo, Detail::EchoReply],
                _ => &[],
            };
            let mut details = details.iter().copied();
            rule.detail = details.find(|detail| words.take(detail.name()));
        }
        match words.0.next() {
            Some(word) => Err(format!("« {word} » n'est pas compris ici")),
            None => Ok(rule),
        }
    }
}

struct Target(Subnet);

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.0.prefix_len() {
            0 => f.write_str("any"),
            32 => write!(f, "host {}", self.0.ip()),
            _ => write!(f, "{} {}", self.0.ip(), self.0.wildcard()),
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(if self.permit { "permit" } else { "deny" })?;
        let Some(protocol) = self.protocol else {
            return write!(f, " {}", Target(self.from));
        };
        write!(f, " {}", protocol.name())?;
        for (target, port) in [(self.from, self.from_port), (self.to, self.to_port)] {
            write!(f, " {}", Target(target))?;
            if let Some(port) = port {
                match PORTS.iter().find(|(_, number)| *number == port) {
                    Some((name, _)) => write!(f, " eq {name}")?,
                    None => write!(f, " eq {port}")?,
                }
            }
        }
        match self.detail {
            Some(detail) => write!(f, " {}", detail.name()),
            None => Ok(()),
        }
    }
}

impl TryFrom<String> for Rule {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Rule> for String {
    fn from(rule: Rule) -> Self {
        rule.to_string()
    }
}

impl Rule {
    fn matches(&self, packet: &Packet) -> bool {
        if !self.from.contains(packet.from) || !self.to.contains(packet.to) {
            return false;
        }
        let segment = packet.segment();
        let is_tcp = segment.as_ref().is_some_and(|s| s.tcp.is_some());
        let right_protocol = match self.protocol {
            None | Some(Protocol::Ip) => return true,
            Some(Protocol::Icmp) => packet.is_icmp(),
            Some(Protocol::Tcp) => is_tcp,
            Some(Protocol::Udp) => segment.is_some() && !is_tcp,
        };
        let is_port = |wanted: Option<u16>, port: Option<u16>| wanted.is_none() || wanted == port;
        let detail = match self.detail {
            None => true,
            Some(Detail::Established) => segment
                .as_ref()
                .and_then(|s| s.tcp)
                .is_some_and(|tcp| tcp.has(Tcp::ACK) || tcp.has(Tcp::RST)),
            Some(Detail::Echo) => packet.message() == Message::Request,
            Some(Detail::EchoReply) => packet.message() == Message::Reply,
        };
        right_protocol
            && is_port(self.from_port, segment.as_ref().map(|s| s.from))
            && is_port(self.to_port, segment.as_ref().map(|s| s.to))
            && detail
    }
}

impl Acl {
    pub fn new(name: &str, extended: bool) -> Self {
        Self {
            name: name.to_owned(),
            extended,
            rules: Vec::new(),
        }
    }

    /// Genre d'une liste désignée par un numéro, comme chez Cisco.
    pub fn is_extended_number(name: &str) -> Option<bool> {
        match name.parse::<u16>().ok()? {
            1..=99 | 1300..=1999 => Some(false),
            100..=199 | 2000..=2699 => Some(true),
            _ => None,
        }
    }

    pub fn add(&mut self, rule: Rule) -> Result<(), String> {
        match (self.extended, rule.protocol) {
            (true, None) => Err(
                "Une liste étendue veut un protocole, une source et une destination : « permit \
                 tcp any host 192.168.2.10 eq 80 »"
                    .into(),
            ),
            (false, Some(_)) => Err(
                "Une liste standard ne regarde que la source : « deny 192.168.1.0 0.0.0.255 »"
                    .into(),
            ),
            _ if self.rules.contains(&rule) => Err("Cette règle y est déjà".into()),
            _ => {
                self.rules.push(rule);
                Ok(())
            }
        }
    }

    /// La première règle qui convient décide ; sans elle, le paquet est refusé.
    /// Une liste vide laisse tout passer.
    pub fn verdict(&self, packet: &Packet) -> (bool, Option<usize>) {
        let place = self.rules.iter().position(|rule| rule.matches(packet));
        let permit = place.map_or(self.rules.is_empty(), |place| self.rules[place].permit);
        (permit, place)
    }
}
