//! Règles de sortie : où mène chaque adresse demandée par l'invité.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use crate::{DNS, GATEWAY, dns, frame};

const DNS_PORT: u16 = 53;
/// L'hôte peut changer de réseau pendant que la VM tourne.
const DNS_REFRESH: Duration = Duration::from_secs(10);

pub struct Host {
    gateway_target: Option<IpAddr>,
    dns: Option<(Instant, Option<SocketAddr>)>,
}

impl Host {
    pub fn new(gateway_target: Option<IpAddr>) -> Self {
        Self {
            gateway_target,
            dns: None,
        }
    }

    /// Adresse à contacter depuis l'hôte, ou `None` si c'est interdit.
    pub fn target(&mut self, remote: SocketAddrV4) -> Option<SocketAddr> {
        let port = remote.port();
        match *remote.ip() {
            _ if port == 0 => None,
            DNS if port == DNS_PORT => self.dns_server(),
            GATEWAY => self.gateway_target.map(|ip| SocketAddr::new(ip, port)),
            ip if frame::is_virtual(ip) || !is_routable(ip) => None,
            _ => Some(remote.into()),
        }
    }

    fn dns_server(&mut self) -> Option<SocketAddr> {
        match self.dns {
            Some((when, server)) if when.elapsed() < DNS_REFRESH => server,
            _ => {
                let server = dns::host_server(DNS_PORT);
                self.dns = Some((Instant::now(), server));
                server
            }
        }
    }
}

/// Exclut l'hôte lui-même (127.0.0.0/8, 0.0.0.0/8), le lien local, la diffusion
/// et les plages réservées.
fn is_routable(ip: Ipv4Addr) -> bool {
    !(ip.is_loopback() || ip.is_link_local() || matches!(ip.octets()[0], 0 | 224..))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_only_services_stay_out_of_reach() {
        let mut host = Host::new(None);
        for ip in [
            "127.0.0.1",
            "127.8.9.1",
            "0.0.0.0",
            "10.0.2.2",
            "10.0.2.3",
            "10.0.2.77",
            "169.254.169.254",
            "224.0.0.251",
            "255.255.255.255",
        ] {
            let remote = SocketAddrV4::new(ip.parse().unwrap(), 80);
            assert_eq!(host.target(remote), None, "{ip}");
        }
        for ip in ["93.184.215.14", "192.168.1.1", "10.0.3.1"] {
            let remote = SocketAddrV4::new(ip.parse().unwrap(), 443);
            assert_eq!(host.target(remote), Some(remote.into()));
        }
    }
}
