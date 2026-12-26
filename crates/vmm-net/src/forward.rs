//! Redirections : ports de l'hôte qui mènent à une VM.
//!
//! Vue de la VM, la demande vient de la passerelle.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use mio::net::{TcpListener, TcpStream, UdpSocket};
use mio::{Interest, Registry, Token};
use smoltcp::wire::EthernetAddress;

use crate::frame::{self, Datagram};
use crate::nat::Link;
use crate::settings::{Forward, Protocol, Subnet};

/// Ports que la passerelle utilise pour parler aux VM.
pub const FIRST_PORT: u16 = 49152;
const MAX_SESSIONS: usize = 256;
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Datagrammes qui attendent de connaître la carte de leur destinataire.
const MAX_WAITING: usize = 32;

/// Interlocuteur extérieur d'un port UDP redirigé.
struct Session {
    listener: Token,
    peer: SocketAddr,
    guest: SocketAddrV4,
    port: u16,
    last_used: Instant,
}

struct Waiting {
    source: SocketAddrV4,
    guest: SocketAddrV4,
    payload: Vec<u8>,
}

pub struct Forwards {
    subnet: Subnet,
    tcp: HashMap<Token, (TcpListener, SocketAddrV4)>,
    udp: HashMap<Token, (UdpSocket, SocketAddrV4)>,
    sessions: Vec<Session>,
    next_port: u16,
    waiting: Vec<Waiting>,
    buffer: Vec<u8>,
}

impl Forwards {
    /// Ouvre les ports, identifiés par les jetons qui suivent `last_token`.
    pub fn open(
        forwards: &[Forward],
        subnet: Subnet,
        registry: &Registry,
        last_token: &mut usize,
    ) -> io::Result<Self> {
        let mut opened = Self {
            subnet,
            tcp: HashMap::new(),
            udp: HashMap::new(),
            sessions: Vec::new(),
            next_port: FIRST_PORT,
            waiting: Vec::new(),
            buffer: vec![0; 1 << 16],
        };
        for forward in forwards {
            *last_token += 1;
            opened
                .open_one(forward, registry, Token(*last_token))
                .map_err(|error| {
                    let port = forward.host.port();
                    let reason = match error.kind() {
                        io::ErrorKind::AddrInUse => "un autre programme l'utilise déjà".into(),
                        // Windows réserve certaines plages, à Hyper-V par exemple.
                        io::ErrorKind::PermissionDenied => "Windows le réserve".into(),
                        _ => error.to_string(),
                    };
                    let text = format!("redirection du port {port} impossible : {reason}");
                    io::Error::new(error.kind(), text)
                })?;
        }
        Ok(opened)
    }

    fn open_one(&mut self, forward: &Forward, registry: &Registry, token: Token) -> io::Result<()> {
        let host = forward.host.into();
        match forward.protocol {
            Protocol::Tcp => {
                let mut listener = TcpListener::bind(host)?;
                registry.register(&mut listener, token, Interest::READABLE)?;
                self.tcp.insert(token, (listener, forward.guest));
            }
            Protocol::Udp => {
                let mut socket = UdpSocket::bind(host)?;
                registry.register(&mut socket, token, Interest::READABLE)?;
                self.udp.insert(token, (socket, forward.guest));
            }
        }
        Ok(())
    }

    /// Connexions arrivées sur ce port, et leur destinataire.
    pub fn accept(&self, token: Token) -> Vec<(TcpStream, SocketAddrV4)> {
        let Some((listener, guest)) = self.tcp.get(&token) else {
            return Vec::new();
        };
        let mut accepted = Vec::new();
        loop {
            match listener.accept() {
                Ok((stream, _)) => accepted.push((stream, *guest)),
                // Un client parti avant d'être accepté n'arrête pas les autres.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                Err(_) => return accepted,
            }
        }
    }

    /// Relaie vers les VM les datagrammes arrivés sur ce port. `false` si ce
    /// n'est pas un port UDP redirigé.
    pub fn receive(
        &mut self,
        token: Token,
        neighbors: &HashMap<Ipv4Addr, EthernetAddress>,
        link: &mut Link,
    ) -> bool {
        let mut buffer = std::mem::take(&mut self.buffer);
        while let Some((socket, guest)) = self.udp.get(&token) {
            let guest = *guest;
            match socket.recv_from(&mut buffer) {
                Ok((len, peer)) => {
                    let port = self.session_port(token, peer, guest);
                    let datagram = Waiting {
                        source: SocketAddrV4::new(self.subnet.gateway(), port),
                        guest,
                        payload: buffer[..len].to_vec(),
                    };
                    self.deliver(datagram, neighbors, link);
                }
                // Windows signale ainsi qu'une réponse précédente a été refusée.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => break,
            }
        }
        self.buffer = buffer;
        self.udp.contains_key(&token)
    }

    fn session_port(&mut self, listener: Token, peer: SocketAddr, guest: SocketAddrV4) -> u16 {
        let now = Instant::now();
        let known = self
            .sessions
            .iter_mut()
            .find(|session| session.listener == listener && session.peer == peer);
        if let Some(session) = known {
            session.last_used = now;
            return session.port;
        }
        if self.sessions.len() >= MAX_SESSIONS {
            let oldest = (0..MAX_SESSIONS).min_by_key(|&i| self.sessions[i].last_used);
            self.sessions.swap_remove(oldest.unwrap_or(0));
        }
        let port = self.next_port;
        self.next_port = port.checked_add(1).unwrap_or(FIRST_PORT);
        self.sessions.push(Session {
            listener,
            peer,
            guest,
            port,
            last_used: now,
        });
        port
    }

    fn deliver(
        &mut self,
        datagram: Waiting,
        neighbors: &HashMap<Ipv4Addr, EthernetAddress>,
        link: &mut Link,
    ) {
        let router = frame::router_mac(self.subnet);
        let ip = *datagram.guest.ip();
        match neighbors.get(&ip) {
            Some(&mac) => {
                let Waiting {
                    source,
                    guest,
                    payload,
                } = &datagram;
                if let Some(frame) = frame::build_udp(router, mac, *source, *guest, payload) {
                    link.send(frame);
                }
            }
            None => {
                link.send(frame::build_arp_request(router, self.subnet.gateway(), ip));
                if self.waiting.len() < MAX_WAITING {
                    self.waiting.push(datagram);
                }
            }
        }
    }

    /// Une carte vient de se faire connaître : lui remet ce qui l'attendait.
    pub fn neighbor_found(
        &mut self,
        ip: Ipv4Addr,
        neighbors: &HashMap<Ipv4Addr, EthernetAddress>,
        link: &mut Link,
    ) {
        for datagram in std::mem::take(&mut self.waiting) {
            if *datagram.guest.ip() == ip {
                self.deliver(datagram, neighbors, link);
            } else {
                self.waiting.push(datagram);
            }
        }
    }

    /// Renvoie à l'extérieur la réponse d'une VM. `false` si c'est autre chose.
    pub fn answer(&mut self, datagram: &Datagram) -> bool {
        if *datagram.destination.ip() != self.subnet.gateway() {
            return false;
        }
        let port = datagram.destination.port();
        let session = self
            .sessions
            .iter_mut()
            .find(|session| session.port == port && session.guest == datagram.source);
        let Some(session) = session else {
            return false;
        };
        session.last_used = Instant::now();
        if let Some((socket, _)) = self.udp.get(&session.listener) {
            // UDP ne garantit rien : un envoi impossible est un datagramme perdu.
            let _ = socket.send_to(datagram.payload, session.peer);
        }
        true
    }

    pub fn expire(&mut self, now: Instant) {
        self.sessions
            .retain(|session| now.duration_since(session.last_used) < IDLE_TIMEOUT);
        if self.sessions.is_empty() {
            self.waiting.clear();
        }
    }
}
