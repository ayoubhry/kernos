//! Boucle du NAT : aiguille les trames de l'invité et les événements des
//! sockets de l'hôte. Un seul thread, aucune opération bloquante.

use std::collections::HashMap;
use std::io;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use mio::event::Event;
use mio::{Events, Poll, Token};
use smoltcp::phy::{self, ChecksumCapabilities, DeviceCapabilities, Medium};
use smoltcp::wire::{
    ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol, IpProtocol, Ipv4Packet,
    Ipv4Repr,
};
use vmm_devices::MAX_FRAME_LEN;

use crate::forward::Forwards;
use crate::host::Host;
use crate::settings::{Mac, Subnet};
use crate::tcp::TcpNat;
use crate::udp::UdpNat;
use crate::{Shared, TO_GUEST_LIMIT, dhcp, frame};

/// Trames traitées avant de s'occuper à nouveau des sockets.
const FRAME_BUDGET: usize = 256;
/// Attente maximale, pour expirer les échanges UDP inactifs.
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// Au-delà, la table des voisins repart de zéro.
const MAX_NEIGHBORS: usize = 1024;

/// Côté invité du câble, vu par smoltcp.
pub struct Link {
    shared: Arc<Shared>,
    pub inbound: Option<Vec<u8>>,
    /// Des trames ont été déposées depuis le dernier réveil de l'invité.
    sent: bool,
}

impl Link {
    pub fn send(&mut self, frame: Vec<u8>) {
        let mut to_guest = self.shared.to_guest.lock().unwrap();
        // TCP s'arrête de lui-même avant ; cette limite borne les réponses
        // (UDP, ping) à un invité qui ne lit plus.
        if to_guest.frames.len() < 2 * TO_GUEST_LIMIT {
            to_guest.frames.push_back(frame);
            self.sent = true;
        }
    }

    fn is_stalled(&self) -> bool {
        self.shared.to_guest.lock().unwrap().stalled
    }
}

pub struct RxToken(Vec<u8>);
pub struct TxToken<'a>(&'a mut Link);

impl phy::RxToken for RxToken {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for TxToken<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        self.0.send(frame);
        result
    }
}

impl phy::Device for Link {
    type RxToken<'a> = RxToken;
    type TxToken<'a> = TxToken<'a>;

    fn receive(&mut self, _: smoltcp::time::Instant) -> Option<(RxToken, TxToken<'_>)> {
        let frame = self.inbound.take()?;
        Some((RxToken(frame), TxToken(self)))
    }

    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<TxToken<'_>> {
        let mut to_guest = self.shared.to_guest.lock().unwrap();
        if to_guest.frames.len() >= TO_GUEST_LIMIT {
            to_guest.stalled = true;
            return None;
        }
        drop(to_guest);
        Some(TxToken(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = MAX_FRAME_LEN;
        capabilities
    }
}

/// Ce dont le NAT a besoin pour démarrer.
pub struct Parts {
    pub subnet: Subnet,
    pub poll: Poll,
    pub frames: Receiver<Vec<u8>>,
    pub host: Host,
    pub dhcp: Option<dhcp::Server>,
    pub forwards: Forwards,
    /// Dernier jeton attribué dans `poll`.
    pub last_token: usize,
}

pub struct Nat {
    parts: Parts,
    mac: EthernetAddress,
    wake_guest: Box<dyn Fn() + Send>,
    link: Link,
    tcp: TcpNat,
    udp: UdpNat,
    /// Cartes des VM, d'après les trames reçues.
    neighbors: HashMap<Ipv4Addr, EthernetAddress>,
}

impl Nat {
    pub fn new(parts: Parts, shared: Arc<Shared>, wake_guest: Box<dyn Fn() + Send>) -> Self {
        let mut link = Link {
            shared,
            inbound: None,
            sent: false,
        };
        let mac = frame::router_mac(parts.subnet);
        Self {
            mac,
            wake_guest,
            tcp: TcpNat::new(&mut link, parts.subnet),
            udp: UdpNat::new(mac),
            link,
            neighbors: HashMap::new(),
            parts,
        }
    }

    pub fn run(mut self) {
        let mut events = Events::with_capacity(256);
        let mut timeout = Duration::ZERO;
        loop {
            match self.parts.poll.poll(&mut events, Some(timeout)) {
                Err(error) if error.kind() != io::ErrorKind::Interrupted => return,
                _ => {}
            }
            // Avant de vider le canal, pour ne manquer aucun réveil.
            self.link
                .shared
                .wake_pending
                .store(false, Ordering::Release);
            for event in &events {
                self.socket_event(event);
            }

            let mut emptied = false;
            for _ in 0..FRAME_BUDGET {
                match self.parts.frames.try_recv() {
                    Ok(frame) => self.guest_frame(frame),
                    Err(TryRecvError::Empty) => {
                        emptied = true;
                        break;
                    }
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            let next_tcp = self.tcp.run(&mut self.link);
            self.udp.expire(Instant::now());
            self.parts.forwards.expire(Instant::now());
            if std::mem::take(&mut self.link.sent) {
                (self.wake_guest)();
            }

            timeout = if !emptied {
                Duration::ZERO
            } else if self.link.is_stalled() {
                // L'invité préviendra dès qu'il aura lu ses trames.
                IDLE_WAIT
            } else {
                next_tcp.unwrap_or(IDLE_WAIT).min(IDLE_WAIT)
            };
        }
    }

    fn next_token(&mut self) -> Token {
        self.parts.last_token += 1;
        Token(self.parts.last_token)
    }

    fn socket_event(&mut self, event: &Event) {
        let token = event.token();
        for (stream, guest) in self.parts.forwards.accept(token) {
            let token = self.next_token();
            let registry = self.parts.poll.registry();
            self.tcp.accept(stream, guest, token, registry);
        }
        let forwards = &mut self.parts.forwards;
        if !self.tcp.socket_event(event)
            && !forwards.receive(token, &self.neighbors, &mut self.link)
        {
            self.udp.socket_event(event, &mut self.link);
        }
    }

    /// Retient la carte d'une VM, vue avec cette adresse. Vrai si c'est nouveau.
    fn meet(&mut self, ip: Ipv4Addr, mac: EthernetAddress) -> bool {
        if !self.parts.subnet.is_guest(ip) || !mac.is_unicast() {
            return false;
        }
        if self.neighbors.len() >= MAX_NEIGHBORS {
            self.neighbors.clear();
        }
        let is_new = self.neighbors.insert(ip, mac) != Some(mac);
        if is_new {
            let forwards = &mut self.parts.forwards;
            forwards.neighbor_found(ip, &self.neighbors, &mut self.link);
        }
        is_new
    }

    /// Ne laisse arriver à smoltcp que ce qui le concerne : il accepte toute
    /// adresse, et répondrait sinon à la place du monde entier.
    fn guest_frame(&mut self, bytes: Vec<u8>) {
        let Ok(ethernet) = EthernetFrame::new_checked(bytes.as_slice()) else {
            return;
        };
        let (mac, to) = (ethernet.src_addr(), ethernet.dst_addr());
        // Le commutateur diffuse aussi ce qui va à une VM encore inconnue.
        if to.is_unicast() && to != self.mac {
            return;
        }
        let subnet = self.parts.subnet;
        let is_ours = |ip: Ipv4Addr| ip == subnet.gateway() || ip == subnet.dns();
        match ethernet.ethertype() {
            EthernetProtocol::Arp => {
                let packet = ArpPacket::new_checked(ethernet.payload())
                    .and_then(|packet| ArpRepr::parse(&packet));
                if let Ok(ArpRepr::EthernetIpv4 {
                    source_protocol_addr: source,
                    target_protocol_addr: target,
                    ..
                }) = packet
                {
                    self.meet(source, mac);
                    if is_ours(target) {
                        self.tcp.deliver(bytes, &mut self.link);
                    }
                }
            }
            EthernetProtocol::Ipv4 => {
                let Ok(packet) = Ipv4Packet::new_checked(ethernet.payload()) else {
                    return;
                };
                if packet.more_frags() || packet.frag_offset() != 0 {
                    return;
                }
                let Ok(ip) = Ipv4Repr::parse(&packet, &ChecksumCapabilities::default()) else {
                    return;
                };
                let from_guest = subnet.is_guest(ip.src_addr);
                if self.meet(ip.src_addr, mac) {
                    // Une VM qui sort de pause connaît déjà le routeur et ne se présente
                    // pas : smoltcp perdrait ses premières réponses.
                    let request = frame::build_arp_request(mac, ip.src_addr, subnet.gateway());
                    self.tcp.deliver(request, &mut self.link);
                }
                match ip.next_header {
                    IpProtocol::Tcp if from_guest => {
                        let token = self.next_token();
                        let segment = packet.payload();
                        if let Some(syn) = frame::connection_request(&ip, segment) {
                            let Parts { poll, host, .. } = &mut self.parts;
                            if self.tcp.open(syn, &bytes, token, poll.registry(), host) {
                                return;
                            }
                        }
                        self.tcp.deliver(bytes, &mut self.link);
                    }
                    IpProtocol::Udp => {
                        let Some(datagram) = frame::parse_udp(&ip, packet.payload()) else {
                            return;
                        };
                        if datagram.destination.port() == dhcp::SERVER_PORT {
                            let owner = |ip| self.neighbors.get(&ip).map(|mac| Mac(mac.0));
                            let server = self.parts.dhcp.as_mut();
                            let reply = server.and_then(|s| s.reply(datagram.payload, owner));
                            if let Some(reply) = reply {
                                self.link.send(reply);
                            }
                        } else if from_guest && !self.parts.forwards.answer(&datagram) {
                            let token = self.next_token();
                            let Parts { poll, host, .. } = &mut self.parts;
                            self.udp
                                .guest_datagram(&datagram, mac, token, poll.registry(), host);
                        }
                    }
                    IpProtocol::Icmp if from_guest && is_ours(ip.dst_addr) => {
                        self.tcp.deliver(bytes, &mut self.link);
                    }
                    _ => {}
                }
            }
            // Pas d'IPv6 : l'invité se rabat sur IPv4.
            _ => {}
        }
    }
}
