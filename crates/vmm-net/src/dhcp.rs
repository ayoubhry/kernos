//! Serveur DHCP : une seule adresse à donner, toujours la même.

use std::net::{Ipv4Addr, SocketAddrV4};

use smoltcp::wire::{DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress};

use crate::{DNS, GATEWAY, GUEST, PREFIX_LEN, frame};

pub const SERVER_PORT: u16 = 67;
const CLIENT_PORT: u16 = 68;
const LEASE_SECONDS: u32 = 24 * 3600;

/// Trame de réponse au message DHCP `request`, s'il en appelle une.
pub fn reply(request: &[u8]) -> Option<Vec<u8>> {
    let packet = DhcpPacket::new_checked(request).ok()?;
    let request = DhcpRepr::parse(&packet).ok()?;
    if request.server_identifier.is_some_and(|id| id != GATEWAY) {
        return None;
    }
    let message_type = match request.message_type {
        DhcpMessageType::Discover => DhcpMessageType::Offer,
        DhcpMessageType::Request => {
            let wanted = request.requested_ip.unwrap_or(request.client_ip);
            if wanted == GUEST {
                DhcpMessageType::Ack
            } else {
                DhcpMessageType::Nak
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
        your_ip: Ipv4Addr::UNSPECIFIED,
        server_ip: GATEWAY,
        router: None,
        subnet_mask: None,
        relay_agent_ip: Ipv4Addr::UNSPECIFIED,
        broadcast: true,
        requested_ip: None,
        client_identifier: None,
        server_identifier: Some(GATEWAY),
        parameter_request_list: None,
        dns_servers: None,
        max_size: None,
        lease_duration: None,
        renew_duration: None,
        rebind_duration: None,
        additional_options: &[],
    };
    if message_type != DhcpMessageType::Nak {
        reply.your_ip = GUEST;
        reply.router = Some(GATEWAY);
        reply.subnet_mask = Some(Ipv4Addr::from_bits(u32::MAX << (32 - PREFIX_LEN)));
        reply.dns_servers = Some([DNS].into_iter().collect());
        reply.lease_duration = Some(LEASE_SECONDS);
    }
    let mut payload = vec![0; reply.buffer_len()];
    reply
        .emit(&mut DhcpPacket::new_unchecked(payload.as_mut_slice()))
        .ok()?;
    frame::build_udp(
        EthernetAddress::BROADCAST,
        SocketAddrV4::new(GATEWAY, SERVER_PORT),
        SocketAddrV4::new(Ipv4Addr::BROADCAST, CLIENT_PORT),
        &payload,
    )
}
