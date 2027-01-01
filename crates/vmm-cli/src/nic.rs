//! Option `--nic` : carte réseau et ce à quoi elle est branchée.

use std::net::SocketAddr;

use anyhow::Context;
use vmm_core::net::{
    Forward, Mac, NetBackend, NetworkSettings, Service, SwitchPort, Unplugged, UserNetwork,
};

#[derive(Clone)]
pub struct Nic {
    pub mac: Mac,
    pub link: Link,
}

#[derive(Clone)]
pub enum Link {
    /// NAT propre à la VM, avec les ports à rediriger.
    Nat(Vec<Forward>),
    Switch {
        address: SocketAddr,
        key: String,
    },
    Unplugged,
}

impl Nic {
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.split(',').collect();
        let (mac, link) = match parts[..] {
            [mac, "nat", ref forwards @ ..] => {
                let forwards = forwards.iter().map(|text| text.parse());
                (mac, Link::Nat(forwards.collect::<Result<_, _>>()?))
            }
            [mac, "none"] => (mac, Link::Unplugged),
            [mac, "switch", address, key] => {
                let address = address.parse().map_err(|_| "adresse illisible")?;
                let key = key.to_owned();
                (mac, Link::Switch { address, key })
            }
            _ => return Err("attendu : MAC,nat ou MAC,none ou MAC,switch,ADRESSE,CLÉ".into()),
        };
        Ok(Self {
            mac: mac.parse()?,
            link,
        })
    }
}

impl Link {
    /// `services` sont rendus à la VM par sa passerelle, chacun sur un port.
    pub fn connect(&self, services: &[(u16, Service)]) -> anyhow::Result<Box<dyn NetBackend>> {
        Ok(match self {
            Self::Nat(forwards) => {
                let settings = NetworkSettings::private(forwards.clone());
                let mut network = UserNetwork::new(&settings)?;
                for (port, service) in services {
                    network.serve(*port, service.clone());
                }
                Box::new(network)
            }
            Self::Switch { address, key } => Box::new(
                SwitchPort::connect(*address, key).context("connexion au réseau impossible")?,
            ),
            Self::Unplugged => Box::new(Unplugged),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_are_read_from_the_command_line() {
        let link = |text: &str| Nic::parse(&format!("52:54:00:00:00:01,{text}")).map(|n| n.link);
        let forwards = "nat,tcp:127.0.0.1:2222-10.0.2.15:22,udp:0.0.0.0:53-10.0.2.15:53";
        assert!(matches!(link(forwards), Ok(Link::Nat(f)) if f.len() == 2));
        assert!(matches!(link("none"), Ok(Link::Unplugged)));
        assert!(matches!(
            link("switch,127.0.0.1:5000,cle"),
            Ok(Link::Switch { .. })
        ));
        for text in ["", "nat,2222", "switch,127.0.0.1", "none,1"] {
            assert!(link(text).is_err(), "{text}");
        }
    }
}
