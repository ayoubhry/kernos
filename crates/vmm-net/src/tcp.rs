//! TCP : chaque connexion de l'invité se termine ici, dans smoltcp, et une
//! connexion de l'hôte prend le relais.
//!
//! La demande de l'invité (SYN) est retenue le temps que l'hôte se connecte.
//! Il apprend ainsi la vérité : connexion établie, ou refusée.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::time::Duration;

use mio::event::Event;
use mio::net::TcpStream;
use mio::{Interest, Registry, Token};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::tcp::{Socket, SocketBuffer, State};
use smoltcp::time::Instant;
use smoltcp::wire::{HardwareAddress, IpCidr, IpListenEndpoint};

use crate::frame::Endpoints;
use crate::host::Host;
use crate::nat::Link;
use crate::{DNS, GATEWAY, GATEWAY_MAC, PREFIX_LEN};

const MAX_FLOWS: usize = 256;
const BUFFER_LEN: usize = 256 * 1024;
/// Un invité redémarré ne répond plus : sa connexion doit finir par se fermer.
const KEEP_ALIVE: smoltcp::time::Duration = smoltcp::time::Duration::from_secs(60);
const DEAD_AFTER: smoltcp::time::Duration = smoltcp::time::Duration::from_secs(300);

enum Stage {
    /// L'hôte se connecte ; la demande de l'invité attend.
    Connecting {
        syn: Vec<u8>,
    },
    Open(SocketHandle),
}

struct Flow {
    endpoints: Endpoints,
    stage: Stage,
    stream: TcpStream,
    /// `mio` ne signale que les changements : l'état est retenu jusqu'à ce
    /// qu'une opération réponde `WouldBlock`.
    readable: bool,
    writable: bool,
    host_finished: bool,
    guest_finished: bool,
}

pub struct TcpNat {
    interface: Interface,
    sockets: SocketSet<'static>,
    flows: HashMap<Token, Flow>,
}

impl TcpNat {
    pub fn new(link: &mut Link) -> Self {
        let mut config = Config::new(HardwareAddress::Ethernet(GATEWAY_MAC));
        // Rend les numéros de séquence imprévisibles d'une VM à l'autre.
        config.random_seed = std::hash::BuildHasher::hash_one(
            &std::collections::hash_map::RandomState::new(),
            Instant::now().total_micros(),
        );
        let mut interface = Interface::new(config, link, Instant::now());
        interface.update_ip_addrs(|addrs| {
            for ip in [GATEWAY, DNS] {
                addrs
                    .push(IpCidr::new(ip.into(), PREFIX_LEN))
                    .expect("deux adresses au plus");
            }
        });
        // Accepte les connexions vers n'importe quelle adresse.
        interface.set_any_ip(true);
        interface
            .routes_mut()
            .add_default_ipv4_route(GATEWAY)
            .expect("table de routage vide");
        Self {
            interface,
            sockets: SocketSet::new(vec![]),
            flows: HashMap::new(),
        }
    }

    /// Passe une trame de l'invité à smoltcp.
    pub fn deliver(&mut self, frame: Vec<u8>, link: &mut Link) {
        link.inbound = Some(frame);
        self.interface
            .poll_ingress_single(Instant::now(), link, &mut self.sockets);
    }

    /// Traite une demande de connexion. `false` : la trame reste à livrer, et
    /// smoltcp la refusera s'il ne connaît pas la connexion.
    pub fn open(
        &mut self,
        endpoints: Endpoints,
        syn: &[u8],
        token: Token,
        registry: &Registry,
        host: &mut Host,
    ) -> bool {
        let known = self.flows.iter().find(|(_, f)| f.endpoints == endpoints);
        if let Some((&old, flow)) = known {
            match flow.stage {
                // Répétition, pendant que l'hôte se connecte encore.
                Stage::Connecting { .. } => return true,
                Stage::Open(handle) => {
                    let state = self.sockets.get::<Socket>(handle).state();
                    if !matches!(state, State::TimeWait | State::Closed) {
                        return false;
                    }
                    self.remove(old);
                }
            }
        }
        if self.flows.len() >= MAX_FLOWS {
            return false;
        }
        let Some(target) = host.target(endpoints.remote) else {
            return false;
        };
        let Ok(mut stream) = TcpStream::connect(target) else {
            return false;
        };
        let interest = Interest::READABLE | Interest::WRITABLE;
        if registry.register(&mut stream, token, interest).is_err() {
            return false;
        }
        let flow = Flow {
            endpoints,
            stage: Stage::Connecting { syn: syn.to_vec() },
            stream,
            readable: false,
            writable: false,
            host_finished: false,
            guest_finished: false,
        };
        self.flows.insert(token, flow);
        true
    }

    /// `false` si la socket n'est pas à TCP.
    pub fn socket_event(&mut self, event: &Event) -> bool {
        let Some(flow) = self.flows.get_mut(&event.token()) else {
            return false;
        };
        // En cas d'erreur, la prochaine opération la révélera.
        let failed = event.is_error();
        flow.readable |= failed || event.is_readable() || event.is_read_closed();
        flow.writable |= failed || event.is_writable() || event.is_write_closed();
        true
    }

    /// Fait avancer toutes les connexions ; renvoie le délai avant la prochaine
    /// échéance de smoltcp.
    pub fn run(&mut self, link: &mut Link) -> Option<Duration> {
        self.finish_connecting(link);

        self.interface.poll(Instant::now(), link, &mut self.sockets);
        for flow in self.flows.values_mut() {
            if let Stage::Open(handle) = flow.stage {
                flow.transfer(self.sockets.get_mut(handle));
            }
        }
        self.interface.poll(Instant::now(), link, &mut self.sockets);

        let finished: Vec<Token> = self
            .flows
            .iter()
            .filter(|(_, flow)| match flow.stage {
                Stage::Connecting { .. } => false,
                Stage::Open(handle) => {
                    let socket = self.sockets.get::<Socket>(handle);
                    // Avant de partir, l'hôte doit avoir tout reçu.
                    let drained = !socket.can_recv() || flow.guest_finished;
                    match socket.state() {
                        // Abandon de l'invité pendant l'ouverture.
                        State::Listen => true,
                        State::Closed => drained,
                        _ => false,
                    }
                }
            })
            .map(|(&token, _)| token)
            .collect();
        for token in finished {
            self.remove(token);
        }
        self.interface
            .poll_delay(Instant::now(), &self.sockets)
            .map(Duration::from)
    }

    fn finish_connecting(&mut self, link: &mut Link) {
        let waiting: Vec<Token> = self
            .flows
            .iter()
            .filter(|(_, flow)| flow.writable && matches!(flow.stage, Stage::Connecting { .. }))
            .map(|(&token, _)| token)
            .collect();
        for token in waiting {
            let Some(flow) = self.flows.get_mut(&token) else {
                continue;
            };
            let connected = match (flow.stream.take_error(), flow.stream.peer_addr()) {
                (Ok(None), Ok(_)) => true,
                (Ok(None), Err(error)) if error.kind() == io::ErrorKind::NotConnected => {
                    flow.writable = false;
                    continue;
                }
                _ => false,
            };
            let Stage::Connecting { syn } = &mut flow.stage else {
                continue;
            };
            let syn = std::mem::take(syn);
            if connected {
                let _ = flow.stream.set_nodelay(true);
                let handle = self.sockets.add(listening_socket(flow.endpoints));
                flow.stage = Stage::Open(handle);
            } else {
                self.flows.remove(&token);
            }
            // Accepté par la socket à l'écoute ou, sans elle, refusé.
            self.deliver(syn, link);
        }
    }

    fn remove(&mut self, token: Token) {
        if let Some(flow) = self.flows.remove(&token)
            && let Stage::Open(handle) = flow.stage
        {
            self.sockets.remove(handle);
        }
    }
}

fn listening_socket(endpoints: Endpoints) -> Socket<'static> {
    let buffer = || SocketBuffer::new(vec![0; BUFFER_LEN]);
    let mut socket = Socket::new(buffer(), buffer());
    // Les deux bouts sont dans la même machine : rien à gagner à temporiser.
    socket.set_nagle_enabled(false);
    socket.set_ack_delay(None);
    socket.set_keep_alive(Some(KEEP_ALIVE));
    socket.set_timeout(Some(DEAD_AFTER));
    let endpoint = IpListenEndpoint {
        addr: Some((*endpoints.remote.ip()).into()),
        port: endpoints.remote.port(),
    };
    socket
        .listen(endpoint)
        .expect("socket neuve et port non nul");
    socket
}

impl Flow {
    /// Copie tout ce qui peut l'être, dans les deux sens.
    fn transfer(&mut self, guest: &mut Socket) {
        if matches!(guest.state(), State::Listen | State::SynReceived) {
            return;
        }
        while self.readable && !self.host_finished && guest.can_send() {
            match guest.send(|buffer| counted(self.stream.read(buffer))) {
                Ok(Ok(0)) => self.host_finished = true,
                Ok(Ok(_)) => {}
                Ok(Err(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.readable = false;
                }
                _ => return self.fail(guest),
            }
        }
        // N'annoncer la fin qu'une fois tout acquitté : dans l'état LAST-ACK,
        // smoltcp 0.14 ignore les mises à jour de fenêtre, et un reste de
        // données n'avancerait plus que d'un octet par seconde.
        if self.host_finished && guest.send_queue() == 0 {
            guest.close();
        }
        while self.writable && !self.guest_finished && guest.can_recv() {
            match guest.recv(|buffer| counted(self.stream.write(buffer))) {
                Ok(Ok(1..)) => {}
                Ok(Err(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.writable = false;
                }
                _ => return self.fail(guest),
            }
        }
        if !self.guest_finished && !guest.may_recv() {
            self.guest_finished = true;
            let _ = self.stream.shutdown(Shutdown::Write);
        }
    }

    /// Connexion rompue côté hôte : l'invité reçoit un RST.
    fn fail(&mut self, guest: &mut Socket) {
        guest.abort();
        self.host_finished = true;
        self.guest_finished = true;
    }
}

/// Associe au résultat d'une opération le nombre d'octets à compter comme
/// traités dans le tampon de smoltcp.
fn counted(result: io::Result<usize>) -> (usize, io::Result<usize>) {
    (*result.as_ref().unwrap_or(&0), result)
}
