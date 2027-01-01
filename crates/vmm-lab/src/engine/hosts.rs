//! Ce que font les appareils au-delà du réseau : adresses automatiques, noms et
//! pages web. Un échange tient sans mémoire du côté du serveur.

use super::*;
use crate::services::{
    DHCP_CLIENT, DHCP_SERVER, DNS, Dhcp, DhcpKind, WEB, dns_answer, dns_query, dns_result,
    web_page, web_request,
};
use crate::topology::{Pc, Pool};
use crate::wire::{Segment, Tcp};

/// Délai avant de redemander une adresse à une VM qui n'a pas répondu.
const RETRY: Duration = Duration::from_secs(5);
/// Temps laissé à une VM pour rendre un service.
const SERVICE_PATIENCE: Duration = Duration::from_secs(3);
/// Au-delà, le reste d'une page est ignoré.
const MAX_ANSWER: usize = 64 * 1024;
/// Adresses essayées avant de déclarer une plage épuisée.
const MAX_TRIED: usize = 1 << 17;

/// Réglages donnés par un serveur DHCP.
struct Lease {
    card: Pc,
    /// Il reste valable quand le labo change : la VM ne serait pas là aussitôt.
    from_vm: bool,
}

/// Demande faite à un serveur DHCP.
struct Demand<'a> {
    device: &'a Device,
    /// Interface qui l'a reçue, si elle s'adressait à tous.
    near: Option<&'a Interface>,
    /// Adresse du serveur, vue du client.
    server: Ipv4Addr,
    asked: &'a Dhcp,
    step: usize,
}

#[derive(Default)]
pub(super) struct Hosts {
    leases: HashMap<u32, Lease>,
    /// Adresses données par chaque serveur DHCP.
    bindings: HashMap<u32, BTreeMap<Ipv4Addr, Mac>>,
    /// Demandes en cours : leur identifiant, et si une offre est déjà acceptée.
    asking: HashMap<u32, (u32, bool)>,
    last_id: u32,
    asked_at: Option<Instant>,
    /// Adresses IPv6 que donnent les routeurs, et leur dernière annonce aux VM.
    pub offers: six::Offers,
    pub announced_at: Option<Instant>,
}

impl Hosts {
    /// Réglages en vigueur, donnés par le DHCP ou à la main.
    pub fn card<'a>(&'a self, device: &'a Device) -> Option<&'a Pc> {
        let card = device.kind.card()?;
        let lease = self.leases.get(&device.id).filter(|_| card.auto);
        Some(lease.map_or(card, |lease| &lease.card))
    }

    pub fn addresses(&self, device: &Device) -> Vec<Address> {
        match self.card(device) {
            Some(card) => card.address.into_iter().collect(),
            None => device.addresses(),
        }
    }

    /// Oublie ce que le nouveau labo contredit.
    pub fn forget(&mut self, topology: &Topology) {
        self.leases.retain(|&device, lease| {
            let card = topology.device(device).and_then(|d| d.kind.card());
            let is_linked = topology.peer(End { device, port: 0 }).is_some();
            lease.from_vm && is_linked && card.is_some_and(|card| card.auto)
        });
        for (&id, table) in &mut self.bindings {
            let settings = topology.device(id).and_then(|d| d.kind.dhcp());
            table.retain(|&ip, _| {
                settings.is_some_and(|s| s.pool_of(ip).is_some() && !s.is_excluded(ip))
            });
        }
        self.asking.clear();
    }

    fn next_id(&mut self) -> u32 {
        self.last_id = self.last_id.wrapping_add(1);
        0x4B00_0000 | self.last_id & 0xFF_FFFF
    }

    pub fn should_retry(&self) -> bool {
        self.asked_at.is_none_or(|at| at.elapsed() >= RETRY)
    }
}

impl State {
    /// Fait demander leur adresse aux PC qui l'attendent.
    pub(super) fn ask_addresses(&mut self) -> Outputs {
        self.hosts.asked_at = Some(Instant::now());
        let is_waiting = |device: &&Device| {
            let auto = device.kind.card().is_some_and(|card| card.auto);
            auto && !self.hosts.leases.contains_key(&device.id)
        };
        let waiting: Vec<_> = self.topology.devices.iter().filter(is_waiting).collect();
        let waiting: Vec<_> = waiting.into_iter().map(|device| device.id).collect();
        let mut outputs = Vec::new();
        for device in waiting {
            let id = self.hosts.next_id();
            outputs.extend(self.process(false, |run| run.discover(device, id)));
        }
        outputs
    }
}

impl Lab {
    /// Réglages en vigueur sur un PC ou un serveur.
    pub fn card(&self, device: u32) -> Option<Pc> {
        let device = self.topology.device(device)?;
        self.shared.state().hosts.card(device).cloned()
    }

    /// Adresses en vigueur, même données par un DHCP.
    pub fn addresses(&self, device: u32) -> Vec<Address> {
        let device = self.topology.device(device);
        device.map_or_else(Vec::new, |device| {
            self.shared.state().hosts.addresses(device)
        })
    }

    /// Adresses données par ce serveur DHCP.
    pub fn bindings(&mut self, device: u32) -> BTreeMap<Ipv4Addr, Mac> {
        self.refresh();
        let state = self.shared.state();
        state
            .hosts
            .bindings
            .get(&device)
            .cloned()
            .unwrap_or_default()
    }

    /// Demande de nouveaux réglages au DHCP.
    pub fn renew(&mut self, device: u32) -> Echo {
        self.refresh();
        let id = self.shared.state().hosts.next_id();
        let begin = |run: &mut Run, _| run.discover(device, id);
        self.follow(device, SERVICE_PATIENCE, |_| Flow::Dhcp(id), begin)
    }

    /// Demande l'adresse d'un nom au serveur DNS réglé sur cet appareil.
    pub fn resolve(&mut self, device: u32, name: &str) -> Result<(Echo, Option<Ipv4Addr>), String> {
        self.refresh();
        let server = self.card(device).and_then(|card| card.dns);
        let server = server.ok_or("aucun serveur DNS n'est réglé sur cet appareil")?;
        let query =
            dns_query(0x4B4E, name).ok_or_else(|| format!("« {name} » n'est pas un nom"))?;
        let begin = |run: &mut Run, port| {
            run.launch(server, |from| {
                Packet::udp((from, port), (server, DNS), PC_TTL, &query)
            });
        };
        let echo = self.follow(device, SERVICE_PATIENCE, Flow::Udp, begin);
        let found = dns_result(&echo.data);
        Ok((echo, found))
    }

    /// Demande une page web. La réponse entière est dans `data`.
    pub fn fetch(&mut self, device: u32, to: (Ipv4Addr, u16), host: &str, path: &str) -> Echo {
        self.refresh();
        let request = web_request(host, path);
        let begin = |run: &mut Run, port| {
            if let Some(probe) = run.probe {
                probe.request = request;
            }
            let hello = Tcp {
                flags: Tcp::SYN,
                seq: 0,
                ack: 0,
            };
            run.launch(to.0, |from| {
                Packet::tcp((from, port), to, PC_TTL, hello, &[])
            });
        };
        self.follow(device, SERVICE_PATIENCE, Flow::Tcp, begin)
    }
}

impl Run<'_> {
    // --- Client DHCP ---

    pub(super) fn discover(&mut self, device: u32, id: u32) {
        let Some(device) = self.topology.device(device) else {
            return;
        };
        let end = End {
            device: device.id,
            port: 0,
        };
        if self.topology.peer(end).is_none() {
            self.explain(device, "aucun câble en service");
            return self.finish_for(device, Outcome::NotSent);
        }
        self.hosts.asking.insert(device.id, (id, false));
        let message = Dhcp::new(DhcpKind::Discover, id, Mac::of(device.id, 0));
        self.shout(device, &message, self.step);
    }

    /// Message d'un appareil qui n'a pas encore d'adresse.
    fn shout(&mut self, device: &Device, message: &Dhcp, step: usize) {
        let from = (Ipv4Addr::UNSPECIFIED, DHCP_CLIENT);
        let to = (Ipv4Addr::BROADCAST, DHCP_SERVER);
        let packet = Packet::udp(from, to, PC_TTL, &message.to_bytes());
        let frame = Frame {
            from: message.client,
            to: Mac::BROADCAST,
            vlan: None,
            payload: Payload::Ip(packet),
        };
        let end = End {
            device: device.id,
            port: 0,
        };
        self.emit(end, frame, step);
    }

    /// Suite d'une demande d'adresse.
    pub(super) fn take_offer(&mut self, device: &Device, message: &Dhcp, step: usize) {
        let Some((id, accepted)) = self.hosts.asking.get_mut(&device.id) else {
            return;
        };
        if message.id != *id || message.client != Mac::of(device.id, 0) {
            return;
        }
        match message.kind {
            DhcpKind::Offer if !*accepted => {
                *accepted = true;
                let request = Dhcp {
                    server: message.server,
                    wanted: message.offered,
                    ..Dhcp::new(DhcpKind::Request, *id, message.client)
                };
                self.shout(device, &request, step);
            }
            DhcpKind::Ack => {
                let pair = message.offered.zip(message.mask);
                let address = pair.and_then(|(ip, mask)| format!("{ip} {mask}").parse().ok());
                let (Some(address), Some(server)) = (address, message.server) else {
                    return;
                };
                let mut simulated = self.topology.devices.iter().flat_map(Device::addresses);
                let from_vm = simulated.all(|a| a.ip() != server);
                let card = Pc {
                    auto: true,
                    address: Some(address),
                    gateway: message.gateway,
                    dns: message.dns,
                    ..Pc::default()
                };
                self.hosts.asking.remove(&device.id);
                self.hosts.leases.insert(device.id, Lease { card, from_vm });
                let from = server.into();
                self.finish_for(device, Outcome::Reply { from, ttl: PC_TTL });
            }
            DhcpKind::Nak => {
                self.hosts.asking.remove(&device.id);
                self.explain(device, "le serveur DHCP a refusé l'adresse demandée");
            }
            _ => {}
        }
    }

    // --- Serveur DHCP ---

    /// Adresse à donner à ce client, de préférence celle qu'il a ou qu'il veut.
    fn free_address(
        &self,
        server: &Device,
        network: Subnet,
        client: Mac,
        wanted: Option<Ipv4Addr>,
    ) -> Option<Ipv4Addr> {
        let settings = server.kind.dhcp()?;
        let bound = self.hosts.bindings.get(&server.id);
        let devices = self.topology.devices.iter();
        let mut used: HashSet<_> = devices
            .flat_map(Device::addresses)
            .map(Address::ip)
            .collect();
        let others = self.vms.iter().filter(|(mac, _)| **mac != client);
        used.extend(others.filter_map(|(_, vm)| vm.address));
        used.extend(bound.into_iter().flatten().filter_map(|(ip, mac)| {
            let is_other = *mac != client;
            is_other.then_some(*ip)
        }));
        let is_host = |ip: Ipv4Addr| ip != network.ip() && ip != network.broadcast();
        let is_free = |ip: &Ipv4Addr| {
            network.contains(*ip)
                && is_host(*ip)
                && !settings.is_excluded(*ip)
                && !used.contains(ip)
        };
        let own = bound.into_iter().flatten();
        let own = own.filter(|(_, mac)| **mac == client).map(|(ip, _)| *ip);
        own.chain(wanted)
            .find(is_free)
            .or_else(|| network.hosts().take(MAX_TRIED).find(is_free))
    }

    /// Répond à une demande DHCP, ou la transmet. `near` est l'interface qui a reçu
    /// une demande adressée à tous.
    pub(super) fn serve_dhcp(
        &mut self,
        device: &Device,
        near: Option<&Interface>,
        packet: &Packet,
        message: &Dhcp,
        step: usize,
    ) {
        let Some(settings) = device.kind.dhcp() else {
            return;
        };
        if message.kind.is_answer() {
            return self.pass_answer(device, packet, message, step);
        }
        let server = near.map_or(packet.to, |interface| interface.address.ip());
        let place = message.relay.or(near.map(|_| server)).or(message.own);
        let Some((pool, network)) = place.and_then(|place| settings.pool_of(place)) else {
            return self.relay(device, near, packet, step);
        };
        let demand = Demand {
            device,
            near,
            server,
            asked: message,
            step,
        };
        let client = message.client;
        let bindings = &mut self.hosts.bindings;
        match message.kind {
            DhcpKind::Discover => {
                let offered = self.free_address(device, network, client, message.wanted);
                if offered.is_none() {
                    let reason = format!("plus aucune adresse à donner dans {network}");
                    return self.explain(device, &reason);
                }
                self.answer_dhcp(&demand, Some(pool), offered);
            }
            DhcpKind::Request => {
                // Le client a choisi un autre serveur.
                if message.server.is_some_and(|chosen| chosen != server) {
                    return;
                }
                let wanted = message.wanted.or(message.own);
                let table = bindings.entry(device.id).or_default();
                table.retain(|ip, mac| *mac != client || Some(*ip) == wanted);
                let given = self.free_address(device, network, client, wanted);
                let given = given.filter(|ip| Some(*ip) == wanted);
                if let Some(ip) = given {
                    let table = self.hosts.bindings.entry(device.id).or_default();
                    table.insert(ip, client);
                    // Un autre appareil a pu l'avoir avant.
                    for table in self.learned.arp.values_mut() {
                        table.retain(|known, mac| *known != ip || *mac == client);
                    }
                }
                let pool = given.map(|_| pool);
                self.answer_dhcp(&demand, pool, given);
            }
            DhcpKind::Inform => {
                self.answer_dhcp(&demand, Some(pool), None);
            }
            DhcpKind::Release => {
                let table = bindings.entry(device.id).or_default();
                table.retain(|_, mac| *mac != client);
            }
            // Le client a vu quelqu'un d'autre s'en servir : plus personne ne l'aura.
            DhcpKind::Decline => {
                let table = bindings.entry(device.id).or_default();
                table.retain(|_, mac| *mac != client);
                if let Some(ip) = message.wanted.filter(|ip| network.contains(*ip)) {
                    table.insert(ip, Mac::BROADCAST);
                }
            }
            DhcpKind::Offer | DhcpKind::Ack | DhcpKind::Nak => {}
        }
    }

    /// Sans plage, c'est un refus.
    fn answer_dhcp(&mut self, demand: &Demand, pool: Option<&Pool>, offered: Option<Ipv4Addr>) {
        let &Demand {
            device,
            near,
            server,
            asked,
            step,
        } = demand;
        let kind = match (pool, asked.kind) {
            (None, _) => DhcpKind::Nak,
            (_, DhcpKind::Discover) => DhcpKind::Offer,
            _ => DhcpKind::Ack,
        };
        let network = pool.and_then(|pool| pool.network);
        let answer = Dhcp {
            broadcast: asked.broadcast,
            relay: asked.relay,
            server: Some(server),
            offered,
            mask: network.map(Subnet::mask),
            gateway: pool.and_then(|pool| pool.gateway),
            dns: pool.and_then(|pool| pool.dns),
            ..Dhcp::new(kind, asked.id, asked.client)
        };
        let bytes = answer.to_bytes();
        let to = match (asked.relay, near, asked.own) {
            (Some(relay), ..) => (relay, DHCP_SERVER),
            (None, Some(interface), own) => {
                return self.answer_client(device, interface, &answer, own, &bytes, step);
            }
            (None, None, Some(own)) => (own, DHCP_CLIENT),
            (None, None, None) => return,
        };
        let packet = Packet::udp((server, DHCP_SERVER), to, ttl_of(device), &bytes);
        if let Err(reason) = self.send(device, packet, step) {
            let reason = format!("reçoit la demande DHCP mais ne peut pas répondre : {reason}");
            self.explain(device, &reason);
        }
    }

    /// Remet une réponse à un client qui n'a pas encore d'adresse.
    fn answer_client(
        &mut self,
        device: &Device,
        interface: &Interface,
        answer: &Dhcp,
        own: Option<Ipv4Addr>,
        bytes: &[u8],
        step: usize,
    ) {
        let offered = answer.offered.filter(|_| !answer.broadcast);
        let (mac, ip) = match own.or(offered) {
            Some(ip) => (answer.client, ip),
            None => (Mac::BROADCAST, Ipv4Addr::BROADCAST),
        };
        let from = (interface.address.ip(), DHCP_SERVER);
        let packet = Packet::udp(from, (ip, DHCP_CLIENT), ttl_of(device), bytes);
        self.emit_from(device.id, interface, mac, Payload::Ip(packet), step);
    }

    /// Transmet une demande au serveur réglé sur l'interface qui l'a reçue.
    fn relay(&mut self, device: &Device, near: Option<&Interface>, packet: &Packet, step: usize) {
        let (Some(interface), Some(segment)) = (near, packet.segment()) else {
            return;
        };
        let own = interface.address.ip();
        let Some(helper) = interface.helper else {
            let has_pools = device.kind.dhcp().is_some_and(|s| !s.pools.is_empty());
            if is_router(device) || has_pools {
                let network = interface.address.subnet();
                self.explain(device, &format!("aucune plage DHCP pour {network}"));
            }
            return;
        };
        let bytes = Dhcp::relayed(segment.data, own);
        let (from, to) = ((own, DHCP_SERVER), (helper, DHCP_SERVER));
        let packet = Packet::udp(from, to, ROUTER_TTL, &bytes);
        if let Err(reason) = self.send(device, packet, step) {
            self.explain(device, &format!("ne peut pas joindre le DHCP : {reason}"));
        }
    }

    /// Remet au client la réponse du serveur, revenue par ce routeur.
    fn pass_answer(&mut self, device: &Device, packet: &Packet, message: &Dhcp, step: usize) {
        let own = interfaces(self.topology, self.hosts, device);
        let near = own.iter().find(|i| Some(i.address.ip()) == message.relay);
        if let (Some(interface), Some(segment)) = (near, packet.segment()) {
            self.answer_client(device, interface, message, None, segment.data, step);
        }
    }

    // --- Noms et pages web ---

    /// Reçoit ce qui s'adresse à un programme.
    pub(super) fn serve(&mut self, device: &Device, packet: &Packet, step: usize) {
        let Some(segment) = packet.segment() else {
            return;
        };
        let is_origin = self.probe.as_ref().is_some_and(|p| p.origin == device.id);
        if is_origin && packet.is_answer() && concerns(self.probe.as_ref(), packet) {
            return self.take_answer(device, packet, &segment, step);
        }
        let ttl = ttl_of(device);
        let (from, to) = ((packet.to, segment.to), (packet.from, segment.from));
        let server = match &device.kind {
            Kind::Server(server) => Some(server),
            _ => None,
        };
        let answer = match (segment.tcp, segment.to) {
            (None, DHCP_CLIENT) => return,
            (None, DHCP_SERVER) if device.kind.dhcp().is_some() => {
                if let Some(message) = packet.dhcp(DHCP_SERVER) {
                    self.serve_dhcp(device, None, packet, &message, step);
                }
                return;
            }
            (None, DNS) if server.is_some_and(|server| !server.names.is_empty()) => {
                let names = server.map_or(&[][..], |server| &server.names);
                let find = |name: &str| {
                    let same = |r: &&crate::Record| r.name.eq_ignore_ascii_case(name);
                    names.iter().find(same).map(|record| record.ip)
                };
                let answer = dns_answer(segment.data, find);
                answer.map(|data| Packet::udp(from, to, ttl, &data))
            }
            (Some(tcp), WEB) if server.is_some_and(|server| server.page.is_some()) => {
                let page = server.and_then(|server| server.page.as_deref());
                let answer = web_step(tcp, segment.data, page.unwrap_or_default());
                answer.map(|(header, data)| Packet::tcp(from, to, ttl, header, &data))
            }
            // Une fin de connexion n'attend rien.
            (Some(tcp), _) if tcp.has(Tcp::RST) => None,
            (tcp, port) => {
                let protocol = if tcp.is_some() { "TCP" } else { "UDP" };
                self.explain(
                    device,
                    &format!("aucun service n'écoute sur le port {protocol} {port}"),
                );
                Some(packet.refuse(packet.to, ttl, Refusal::NoPort))
            }
        };
        if let Some(answer) = answer
            && let Err(reason) = self.send(device, answer, step)
        {
            let reason = format!("reçoit la demande mais ne peut pas répondre : {reason}");
            self.explain(device, &reason);
        }
    }

    /// Réponse à la demande suivie.
    fn take_answer(&mut self, device: &Device, packet: &Packet, segment: &Segment, step: usize) {
        let Some(probe) = self.probe.as_mut() else {
            return;
        };
        let (from, ttl) = (packet.from, packet.ttl);
        let Some(tcp) = segment.tcp else {
            probe.data = segment.data.to_vec();
            let from = from.into();
            return self.finish(Outcome::Reply { from, ttl });
        };
        if tcp.has(Tcp::RST) {
            self.explain(device, &format!("{from} refuse la connexion"));
            let from = from.into();
            return self.finish(Outcome::Unreachable { from });
        }
        let mut flags = Tcp::ACK;
        let mut data = Vec::new();
        if tcp.has(Tcp::SYN) {
            probe.next = tcp.seq.wrapping_add(1);
            flags |= Tcp::PUSH;
            data.clone_from(&probe.request);
        } else if segment.data.is_empty() && !tcp.has(Tcp::FIN) {
            return;
        } else if tcp.seq == probe.next {
            probe.next = probe.next.wrapping_add(segment.data.len() as u32);
            let room = MAX_ANSWER.saturating_sub(probe.data.len());
            let kept = &segment.data[..segment.data.len().min(room)];
            probe.data.extend(kept);
            if tcp.has(Tcp::FIN) {
                probe.next = probe.next.wrapping_add(1);
                flags |= Tcp::FIN;
                probe.outcome = probe.outcome.or(Some(Outcome::Reply {
                    from: from.into(),
                    ttl,
                }));
            }
        }
        let header = Tcp {
            flags,
            seq: tcp.ack,
            ack: probe.next,
        };
        let (own, other) = ((packet.to, segment.to), (from, segment.from));
        let _ = self.send(device, Packet::tcp(own, other, PC_TTL, header, &data), step);
    }
}

pub(super) fn ttl_of(device: &Device) -> u8 {
    match device.kind {
        Kind::Router(_) | Kind::Switch(_) => ROUTER_TTL,
        _ => PC_TTL,
    }
}

/// Réponse d'un serveur web à un segment, déduite de ce seul segment.
fn web_step(tcp: Tcp, data: &[u8], page: &str) -> Option<(Tcp, Vec<u8>)> {
    let length = data.len() as u32 + u32::from(tcp.has(Tcp::FIN));
    let answer = |flags, seq, taken: u32, data| {
        let ack = tcp.seq.wrapping_add(taken);
        Some((Tcp { flags, seq, ack }, data))
    };
    if tcp.has(Tcp::RST) {
        None
    } else if tcp.has(Tcp::SYN) {
        answer(Tcp::SYN | Tcp::ACK, 0, 1, Vec::new())
    } else if data.ends_with(b"\r\n\r\n") {
        let flags = Tcp::ACK | Tcp::PUSH | Tcp::FIN;
        answer(flags, tcp.ack, length, web_page(page))
    } else if length > 0 {
        answer(Tcp::ACK, tcp.ack, length, Vec::new())
    } else {
        None
    }
}
