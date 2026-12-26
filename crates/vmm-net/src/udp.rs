//! UDP : une socket de l'hôte par couple (port de l'invité, destinataire).

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use mio::event::Event;
use mio::net::UdpSocket;
use mio::{Interest, Registry, Token};
use smoltcp::wire::EthernetAddress;

use crate::frame::{self, Datagram, Endpoints};
use crate::host::Host;
use crate::nat::Link;

const MAX_FLOWS: usize = 256;
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

struct Flow {
    endpoints: Endpoints,
    mac: EthernetAddress,
    socket: UdpSocket,
    last_used: Instant,
}

pub struct UdpNat {
    router: EthernetAddress,
    flows: HashMap<Token, Flow>,
    buffer: Vec<u8>,
}

impl UdpNat {
    pub fn new(router: EthernetAddress) -> Self {
        Self {
            router,
            flows: HashMap::new(),
            buffer: vec![0; 1 << 16],
        }
    }

    /// `token` identifiera la socket s'il faut en ouvrir une.
    pub fn guest_datagram(
        &mut self,
        datagram: &Datagram,
        mac: EthernetAddress,
        token: Token,
        registry: &Registry,
        host: &mut Host,
    ) {
        let endpoints = Endpoints {
            guest: datagram.source,
            remote: datagram.destination,
        };
        let known = self.flows.iter().find(|(_, f)| f.endpoints == endpoints);
        let token = match known {
            Some((&token, _)) => token,
            None => {
                let Some(target) = host.target(endpoints.remote) else {
                    return;
                };
                let Ok(socket) = open(target, token, registry) else {
                    return;
                };
                self.make_room();
                let flow = Flow {
                    endpoints,
                    mac,
                    socket,
                    last_used: Instant::now(),
                };
                self.flows.insert(token, flow);
                token
            }
        };
        if let Some(flow) = self.flows.get_mut(&token) {
            flow.mac = mac;
            flow.last_used = Instant::now();
            // UDP ne garantit rien : un envoi impossible est un datagramme perdu.
            let _ = flow.socket.send(datagram.payload);
        }
    }

    pub fn socket_event(&mut self, event: &Event, link: &mut Link) {
        let Some(flow) = self.flows.get_mut(&event.token()) else {
            return;
        };
        loop {
            match flow.socket.recv(&mut self.buffer) {
                Ok(len) => {
                    flow.last_used = Instant::now();
                    let Endpoints { guest, remote } = flow.endpoints;
                    let payload = &self.buffer[..len];
                    let frame = frame::build_udp(self.router, flow.mac, remote, guest, payload);
                    if let Some(frame) = frame {
                        link.send(frame);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                // Windows signale ainsi qu'un envoi précédent a été refusé ; la
                // socket reste utilisable.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => {
                    self.flows.remove(&event.token());
                    return;
                }
            }
        }
    }

    pub fn expire(&mut self, now: Instant) {
        self.flows
            .retain(|_, flow| now.duration_since(flow.last_used) < IDLE_TIMEOUT);
    }

    /// Ferme l'échange le plus ancien si la table est pleine.
    fn make_room(&mut self) {
        if self.flows.len() < MAX_FLOWS {
            return;
        }
        let oldest = self.flows.iter().min_by_key(|(_, flow)| flow.last_used);
        if let Some((&token, _)) = oldest {
            self.flows.remove(&token);
        }
    }
}

fn open(target: SocketAddr, token: Token, registry: &Registry) -> io::Result<UdpSocket> {
    let local = match target {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let mut socket = UdpSocket::bind(local)?;
    // Connectée, la socket n'accepte que les réponses de ce destinataire.
    socket.connect(target)?;
    registry.register(&mut socket, token, Interest::READABLE)?;
    Ok(socket)
}
