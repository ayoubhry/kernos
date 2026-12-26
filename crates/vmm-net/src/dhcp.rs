//! Serveur DHCP : chaque carte retrouve toujours la même adresse.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex};

use smoltcp::wire::{DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress};

use crate::frame;
use crate::settings::{Lease, Mac, NetworkSettings, Subnet};

pub const SERVER_PORT: u16 = 67;
const CLIENT_PORT: u16 = 68;
const LEASE_SECONDS: u32 = 24 * 3600;

pub struct Server {
    subnet: Subnet,
    internet: bool,
    range: (Ipv4Addr, Ipv4Addr),
    /// La plus ancienne adresse est reprise s'il n'en reste plus.
    leases: Arc<Mutex<Vec<Lease>>>,
}

impl Server {
    /// `None` si ces réglages n'en veulent pas.
    pub fn new(settings: &NetworkSettings, leases: Arc<Mutex<Vec<Lease>>>) -> Option<Self> {
        Some(Self {
            subnet: settings.subnet,
            internet: settings.internet,
            range: settings.dhcp?,
            leases,
        })
    }

    /// Trame de réponse au message DHCP `request`, s'il en appelle une. `owner`
    /// donne la carte vue avec une adresse, qui peut l'avoir prise sans DHCP.
    pub fn reply(
        &mut self,
        request: &[u8],
        owner: impl Fn(Ipv4Addr) -> Option<Mac>,
    ) -> Option<Vec<u8>> {
        let gateway = self.subnet.gateway();
        let packet = DhcpPacket::new_checked(request).ok()?;
        let request = DhcpRepr::parse(&packet).ok()?;
        if request.server_identifier.is_some_and(|id| id != gateway) {
            return None;
        }
        let mac = Mac(request.client_hardware_address.0);
        let (message_type, address) = match request.message_type {
            DhcpMessageType::Discover => (DhcpMessageType::Offer, self.lease(mac, owner)?),
            DhcpMessageType::Request => {
                let wanted = request.requested_ip.unwrap_or(request.client_ip);
                match self.lease(mac, owner)? {
                    address if address == wanted => (DhcpMessageType::Ack, address),
                    _ => (DhcpMessageType::Nak, Ipv4Addr::UNSPECIFIED),
                }
            }
            _ => return None,
        };

        let mut reply = DhcpRepr {
            message_type,
            transaction_id: request.transaction_id,
            secs: 0,
            client_hardware_address: request.client_hardware_address,
            client_ip: Ipv4Addr::UNSPECIFIED,
            your_ip: address,
            server_ip: gateway,
            router: None,
            subnet_mask: None,
            relay_agent_ip: Ipv4Addr::UNSPECIFIED,
            broadcast: true,
            requested_ip: None,
            client_identifier: None,
            server_identifier: Some(gateway),
            parameter_request_list: None,
            dns_servers: None,
            max_size: None,
            lease_duration: None,
            renew_duration: None,
            rebind_duration: None,
            additional_options: &[],
        };
        if message_type != DhcpMessageType::Nak {
            reply.subnet_mask = Some(self.subnet.mask());
            reply.lease_duration = Some(LEASE_SECONDS);
            if self.internet {
                reply.router = Some(gateway);
                reply.dns_servers = Some([self.subnet.dns()].into_iter().collect());
            }
        }
        let mut payload = vec![0; reply.buffer_len()];
        reply
            .emit(&mut DhcpPacket::new_unchecked(payload.as_mut_slice()))
            .ok()?;
        frame::build_udp(
            frame::router_mac(self.subnet),
            EthernetAddress::BROADCAST,
            SocketAddrV4::new(gateway, SERVER_PORT),
            SocketAddrV4::new(Ipv4Addr::BROADCAST, CLIENT_PORT),
            &payload,
        )
    }

    /// Adresse de cette carte, gardée d'une fois sur l'autre.
    fn lease(&mut self, mac: Mac, owner: impl Fn(Ipv4Addr) -> Option<Mac>) -> Option<Ipv4Addr> {
        let (first, last) = self.range;
        let usable = |ip: Ipv4Addr| {
            (first..=last).contains(&ip)
                && self.subnet.is_guest(ip)
                && owner(ip).is_none_or(|user| user == mac)
        };
        let mut leases = self.leases.lock().unwrap();
        let known = leases.iter().position(|lease| lease.0 == mac);
        let known = known.map(|index| leases.remove(index).1);
        let address = known.filter(|&ip| usable(ip)).or_else(|| {
            let taken = |ip: Ipv4Addr| leases.iter().any(|lease| lease.1 == ip);
            let range = first.to_bits()..=last.to_bits();
            let mut addresses = range.map(Ipv4Addr::from_bits);
            addresses.find(|&ip| usable(ip) && !taken(ip)).or_else(|| {
                let oldest = leases.iter().position(|lease| usable(lease.1))?;
                Some(leases.remove(oldest).1)
            })
        })?;
        leases.push((mac, address));
        Some(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_kept_then_recycled() {
        let ip = |last| Ipv4Addr::new(10, 0, 2, last);
        let card = |last| Mac([2, 0, 0, 0, 0, last]);
        let settings = NetworkSettings {
            // La passerelle et le DNS, dans la plage, sont sautés.
            dhcp: Some((ip(1), ip(6))),
            ..NetworkSettings::private(Vec::new())
        };
        let leases = Arc::default();
        let mut server = Server::new(&settings, Arc::clone(&leases)).unwrap();
        // L'adresse 4 a été prise à la main par une autre carte.
        let owner = |address| (address == ip(4)).then_some(card(99));
        assert_eq!(server.lease(card(1), owner), Some(ip(1)));
        assert_eq!(server.lease(card(2), owner), Some(ip(5)));
        assert_eq!(server.lease(card(3), owner), Some(ip(6)));
        assert_eq!(server.lease(card(1), owner), Some(ip(1)));
        // Plus rien de libre : la carte 2 est la plus ancienne.
        assert_eq!(server.lease(card(4), owner), Some(ip(5)));

        let saved = NetworkSettings {
            leases: leases.lock().unwrap().clone(),
            ..settings
        };
        let leases = Arc::new(Mutex::new(saved.leases.clone()));
        let mut server = Server::new(&saved, leases).unwrap();
        assert_eq!(server.lease(card(3), owner), Some(ip(6)));
    }
}
