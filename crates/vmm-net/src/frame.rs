//! Lecture et fabrication des trames.

use std::net::{Ipv4Addr, SocketAddrV4};

use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::{
    EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr, IpProtocol, Ipv4Packet,
    Ipv4Repr, TcpPacket, UdpPacket, UdpRepr,
};
use vmm_devices::MAX_FRAME_LEN;

use crate::{DNS, GATEWAY, GATEWAY_MAC};

const ETHERNET_HEADER: usize = 14;
const IPV4_HEADER: usize = 20;
const UDP_HEADER: usize = 8;
const MAX_UDP_PAYLOAD: usize = MAX_FRAME_LEN - ETHERNET_HEADER - IPV4_HEADER - UDP_HEADER;

/// Extrémités d'un échange, vues de l'invité.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints {
    pub guest: SocketAddrV4,
    pub remote: SocketAddrV4,
}

pub struct Datagram<'a> {
    pub source: SocketAddrV4,
    pub destination: SocketAddrV4,
    pub payload: &'a [u8],
}

/// L'adresse peut-elle être celle de l'invité ? Il peut s'en choisir une autre
/// que celle du DHCP, dans le même réseau.
pub fn is_guest(addr: Ipv4Addr) -> bool {
    is_virtual(addr) && !matches!(addr, GATEWAY | DNS) && !matches!(addr.octets()[3], 0 | 255)
}

/// L'adresse appartient-elle au réseau privé de la VM ?
pub fn is_virtual(addr: Ipv4Addr) -> bool {
    addr.octets()[..3] == GATEWAY.octets()[..3]
}

/// Extrémités, si le segment TCP demande une nouvelle connexion.
pub fn connection_request(ip: &Ipv4Repr, segment: &[u8]) -> Option<Endpoints> {
    let tcp = TcpPacket::new_checked(segment).ok()?;
    let valid = tcp.verify_checksum(&ip.src_addr.into(), &ip.dst_addr.into());
    (valid && tcp.syn() && !tcp.ack() && !tcp.rst() && !tcp.fin()).then(|| Endpoints {
        guest: SocketAddrV4::new(ip.src_addr, tcp.src_port()),
        remote: SocketAddrV4::new(ip.dst_addr, tcp.dst_port()),
    })
}

pub fn parse_udp<'a>(ip: &Ipv4Repr, segment: &'a [u8]) -> Option<Datagram<'a>> {
    let packet = UdpPacket::new_checked(segment).ok()?;
    let checksums = ChecksumCapabilities::default();
    let udp = UdpRepr::parse(
        &packet,
        &ip.src_addr.into(),
        &ip.dst_addr.into(),
        &checksums,
    )
    .ok()?;
    Some(Datagram {
        source: SocketAddrV4::new(ip.src_addr, udp.src_port),
        destination: SocketAddrV4::new(ip.dst_addr, udp.dst_port),
        payload: packet.payload(),
    })
}

/// Trame UDP venant du routeur ; `None` si elle dépasse la taille permise.
pub fn build_udp(
    mac: EthernetAddress,
    source: SocketAddrV4,
    destination: SocketAddrV4,
    payload: &[u8],
) -> Option<Vec<u8>> {
    if payload.len() > MAX_UDP_PAYLOAD {
        return None;
    }
    let checksums = ChecksumCapabilities::default();
    let udp = UdpRepr {
        src_port: source.port(),
        dst_port: destination.port(),
    };
    let ip = Ipv4Repr {
        src_addr: *source.ip(),
        dst_addr: *destination.ip(),
        next_header: IpProtocol::Udp,
        payload_len: UDP_HEADER + payload.len(),
        hop_limit: 64,
    };
    let ethernet = EthernetRepr {
        src_addr: GATEWAY_MAC,
        dst_addr: mac,
        ethertype: EthernetProtocol::Ipv4,
    };
    let mut frame = vec![0; ETHERNET_HEADER + IPV4_HEADER + ip.payload_len];
    ethernet.emit(&mut EthernetFrame::new_unchecked(&mut frame));
    ip.emit(
        &mut Ipv4Packet::new_unchecked(&mut frame[ETHERNET_HEADER..]),
        &checksums,
    );
    udp.emit(
        &mut UdpPacket::new_unchecked(&mut frame[ETHERNET_HEADER + IPV4_HEADER..]),
        &ip.src_addr.into(),
        &ip.dst_addr.into(),
        payload.len(),
        |buffer| buffer.copy_from_slice(payload),
        &checksums,
    );
    Some(frame)
}
