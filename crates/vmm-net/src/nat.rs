//! Boucle du NAT : aiguille les trames de l'invité et les événements des
//! sockets de l'hôte. Un seul thread, aucune opération bloquante.

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use mio::{Events, Poll, Token};
use smoltcp::phy::{self, ChecksumCapabilities, DeviceCapabilities, Medium};
use smoltcp::wire::{
    ArpPacket, ArpRepr, EthernetFrame, EthernetProtocol, IpProtocol, Ipv4Packet, Ipv4Repr,
};
use vmm_devices::MAX_FRAME_LEN;

use crate::host::Host;
use crate::tcp::TcpNat;
use crate::udp::UdpNat;
use crate::{DNS, GATEWAY, Shared, TO_GUEST_LIMIT, WAKE_TOKEN, dhcp, frame};

/// Trames traitées avant de s'occuper à nouveau des sockets.
const FRAME_BUDGET: usize = 256;
/// Attente maximale, pour expirer les échanges UDP inactifs.
const IDLE_WAIT: Duration = Duration::from_secs(1);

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

pub struct Nat {
    poll: Poll,
    frames: Receiver<Vec<u8>>,
    wake_guest: Box<dyn Fn() + Send>,
    link: Link,
    host: Host,
    tcp: TcpNat,
    udp: UdpNat,
    last_token: usize,
}

impl Nat {
    pub fn new(
        poll: Poll,
        shared: Arc<Shared>,
        frames: Receiver<Vec<u8>>,
        host: Host,
        wake_guest: Box<dyn Fn() + Send>,
    ) -> Self {
        let mut link = Link {
            shared,
            inbound: None,
            sent: false,
        };
        Self {
            poll,
            frames,
            wake_guest,
            tcp: TcpNat::new(&mut link),
            udp: UdpNat::default(),
            link,
            host,
            last_token: WAKE_TOKEN.0,
        }
    }

    pub fn run(mut self) {
        let mut events = Events::with_capacity(256);
        let mut timeout = Duration::ZERO;
        loop {
            match self.poll.poll(&mut events, Some(timeout)) {
                Err(error) if error.kind() != io::ErrorKind::Interrupted => return,
                _ => {}
            }
            // Avant de vider le canal, pour ne manquer aucun réveil.
            self.link
                .shared
                .wake_pending
                .store(false, Ordering::Release);
            for event in &events {
                if !self.tcp.socket_event(event) {
                    self.udp.socket_event(event, &mut self.link);
                }
            }

            let mut emptied = false;
            for _ in 0..FRAME_BUDGET {
                match self.frames.try_recv() {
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

    /// Ne laisse arriver à smoltcp que ce qui le concerne : il accepte toute
    /// adresse, et répondrait sinon à la place du monde entier.
    fn guest_frame(&mut self, bytes: Vec<u8>) {
        let Ok(ethernet) = EthernetFrame::new_checked(bytes.as_slice()) else {
            return;
        };
        match ethernet.ethertype() {
            EthernetProtocol::Arp => {
                let target = ArpPacket::new_checked(ethernet.payload())
                    .and_then(|packet| ArpRepr::parse(&packet));
                if let Ok(ArpRepr::EthernetIpv4 {
                    target_protocol_addr: GATEWAY | DNS,
                    ..
                }) = target
                {
                    self.tcp.deliver(bytes, &mut self.link);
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
                match ip.next_header {
                    IpProtocol::Tcp if frame::is_guest(ip.src_addr) => {
                        self.last_token += 1;
                        let token = Token(self.last_token);
                        let segment = packet.payload();
                        if let Some(syn) = frame::connection_request(&ip, segment) {
                            let registry = self.poll.registry();
                            if self.tcp.open(syn, &bytes, token, registry, &mut self.host) {
                                return;
                            }
                        }
                        self.tcp.deliver(bytes, &mut self.link);
                    }
                    IpProtocol::Udp => {
                        let Some(datagram) = frame::parse_udp(&ip, packet.payload()) else {
                            return;
                        };
                        let mac = ethernet.src_addr();
                        if datagram.destination.port() == dhcp::SERVER_PORT {
                            if let Some(reply) = dhcp::reply(datagram.payload) {
                                self.link.send(reply);
                            }
                        } else if frame::is_guest(ip.src_addr) {
                            self.last_token += 1;
                            let token = Token(self.last_token);
                            let registry = self.poll.registry();
                            self.udp.guest_datagram(
                                &datagram,
                                mac,
                                token,
                                registry,
                                &mut self.host,
                            );
                        }
                    }
                    IpProtocol::Icmp
                        if frame::is_guest(ip.src_addr) && matches!(ip.dst_addr, GATEWAY | DNS) =>
                    {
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
