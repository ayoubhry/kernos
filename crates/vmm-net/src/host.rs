//! Règles de sortie : où mène chaque adresse demandée par l'invité.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use crate::Service;
use crate::dns;
use crate::settings::{NetworkSettings, Subnet};

const DNS_PORT: u16 = 53;
/// L'hôte peut changer de réseau pendant que la VM tourne.
const DNS_REFRESH: Duration = Duration::from_secs(10);

pub struct Host {
    subnet: Subnet,
    internet: bool,
    gateway_target: Option<IpAddr>,
    dns: Option<(Instant, Option<SocketAddr>)>,
    /// Services rendus à l'invité, chacun sur un port de la passerelle.
    pub services: Vec<(u16, Service)>,
}

impl Host {
    /// `gateway_target` est l'hôte joint derrière la passerelle, s'il y en a un.
    pub fn new(settings: &NetworkSettings, gateway_target: Option<IpAddr>) -> Self {
        Self {
            subnet: settings.subnet,
            internet: settings.internet,
            gateway_target,
            dns: None,
            services: Vec::new(),
        }
    }

    /// Se connecte pour l'invité. `None` si c'est interdit ou impossible.
    pub fn connect(&mut self, remote: SocketAddrV4) -> Option<mio::net::TcpStream> {
        if *remote.ip() == self.subnet.gateway()
            && let Some((_, service)) = self
                .services
                .iter()
                .find(|(port, _)| *port == remote.port())
        {
            return serve(service.clone()).ok();
        }
        mio::net::TcpStream::connect(self.target(remote)?).ok()
    }

    /// Adresse à contacter depuis l'hôte, ou `None` si c'est interdit.
    pub fn target(&mut self, remote: SocketAddrV4) -> Option<SocketAddr> {
        let port = remote.port();
        match *remote.ip() {
            _ if port == 0 || !self.internet => None,
            ip if ip == self.subnet.dns() && port == DNS_PORT => self.dns_server(),
            ip if ip == self.subnet.gateway() => {
                self.gateway_target.map(|ip| SocketAddr::new(ip, port))
            }
            ip if self.subnet.contains(ip) || !is_routable(ip) => None,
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

/// Ouvre une connexion dont `service` tient l'autre bout, dans son propre thread.
/// Aucun autre programme de l'hôte ne peut s'y glisser.
fn serve(service: Service) -> io::Result<mio::net::TcpStream> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let ours = TcpStream::connect(listener.local_addr()?)?;
    let theirs = loop {
        let (stream, from) = listener.accept()?;
        if from == ours.local_addr()? {
            break stream;
        }
    };
    ours.set_nonblocking(true)?;
    theirs.set_nodelay(true)?;
    let builder = thread::Builder::new().name("service".into());
    builder.spawn(move || service(theirs))?;
    Ok(mio::net::TcpStream::from_std(ours))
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
        let mut host = Host::new(&NetworkSettings::private(Vec::new()), None);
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
