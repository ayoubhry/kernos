//! IPv6 : adresses automatiques, voisins, routage et ICMPv6.

use super::*;
use crate::address::{Address6, Subnet6};
use crate::topology::Route6;
use crate::wire::{EVERYONE, Near, Packet6, ROUTERS, group_mac};

/// Délai entre deux annonces des routeurs aux VM.
const ANNOUNCE: Duration = Duration::from_secs(20);

/// Réglages IPv6 d'un PC, donnés par un routeur ou à la main.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Card6 {
    /// Adresse de lien local, que l'appareil se donne seul.
    pub local: Ipv6Addr,
    pub address: Option<Address6>,
    pub gateway: Option<Ipv6Addr>,
    /// L'adresse vient d'un routeur.
    pub auto: bool,
}

/// Route IPv6 en service. Sans adresse suivante, le réseau est relié directement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known6 {
    pub to: Subnet6,
    pub via: Option<Ipv6Addr>,
    pub interface: String,
    place: usize,
}

/// Carte ou interface qui parle IPv6.
pub(super) struct Interface6 {
    place: usize,
    port: u8,
    vlan: Option<u16>,
    local: Ipv6Addr,
    addresses: Vec<Address6>,
}

impl Interface6 {
    fn has(&self, ip: Ipv6Addr) -> bool {
        self.local == ip || self.addresses.iter().any(|address| address.ip() == ip)
    }

    fn reaches(&self, ip: Ipv6Addr) -> bool {
        let mut subnets = self.addresses.iter().map(|address| address.subnet());
        subnets.any(|subnet| subnet.contains(ip))
    }
}

/// Réglages reçus des routeurs par chaque PC et serveur : réseau et passerelle.
pub(super) type Offers = HashMap<u32, (Address6, Ipv6Addr)>;

/// Ce que les routeurs annoncent, tel que chacun l'aurait reçu.
pub(super) fn offers(topology: &Topology, blocked: &HashSet<End>) -> Offers {
    let mut offers = Offers::new();
    for router in &topology.devices {
        let Kind::Router(settings) = &router.kind else {
            continue;
        };
        if !settings.unicast6 {
            continue;
        }
        for own in own_interfaces(topology, router) {
            let interface = &settings.interfaces[own.place];
            // Une adresse ne se complète que dans un /64.
            let mut subnets = own.addresses.iter().map(|address| address.subnet());
            let Some(subnet) = subnets.find(|subnet| subnet.prefix_len() == 64) else {
                continue;
            };
            let from = End {
                device: router.id,
                port: interface.port,
            };
            for (end, tag) in routing::flood(topology, blocked, from, interface.vlan) {
                let found = topology.device(end.device);
                if tag.is_none() && found.is_some_and(|device| device.kind.card().is_some()) {
                    let address = subnet.complete(Mac::of(end.device, end.port));
                    offers.entry(end.device).or_insert((address, own.local));
                }
            }
        }
    }
    offers
}

/// Interfaces d'un routeur qui parlent IPv6.
fn own_interfaces(topology: &Topology, device: &Device) -> Vec<Interface6> {
    let Kind::Router(router) = &device.kind else {
        return Vec::new();
    };
    let usable = router.interfaces.iter().enumerate();
    let usable = usable.filter(|(_, i)| i.speaks6() && topology.is_ready(device.id, i));
    usable
        .map(|(place, interface)| Interface6 {
            place,
            port: interface.port,
            vlan: interface.vlan,
            local: interface.local_address(device.id),
            addresses: interface.addresses6.clone(),
        })
        .collect()
}

fn interfaces6(topology: &Topology, hosts: &Hosts, device: &Device) -> Vec<Interface6> {
    let end = End {
        device: device.id,
        port: 0,
    };
    match hosts.card6(device) {
        Some(card) if topology.peer(end).is_some() => vec![Interface6 {
            place: 0,
            port: 0,
            vlan: None,
            local: card.local,
            addresses: card.address.into_iter().collect(),
        }],
        Some(_) => Vec::new(),
        None => own_interfaces(topology, device),
    }
}

/// Routes d'un routeur, de la plus précise à la moins précise.
fn routes6(topology: &Topology, device: &Device) -> Vec<Known6> {
    let Kind::Router(router) = &device.kind else {
        return Vec::new();
    };
    let own = own_interfaces(topology, device);
    let name = |place: usize| router.interfaces[place].name();
    let mut known = Vec::new();
    for interface in &own {
        known.extend(interface.addresses.iter().map(|address| Known6 {
            to: address.subnet(),
            via: None,
            interface: name(interface.place),
            place: interface.place,
        }));
    }
    for Route6 { to, via, interface } in &router.routes6 {
        let out = own.iter().find(|i| match interface {
            Some(wanted) => name(i.place) == *wanted,
            None => i.reaches(*via),
        });
        known.extend(out.map(|out| Known6 {
            to: *to,
            via: Some(*via),
            interface: name(out.place),
            place: out.place,
        }));
    }
    // À égalité, un réseau relié directement l'emporte.
    known.sort_by_key(|k| (std::cmp::Reverse(k.to.prefix_len()), k.to, k.via.is_some()));
    known.dedup_by_key(|known| known.to);
    known
}

impl Hosts {
    /// Réglages IPv6 en vigueur sur un PC ou un serveur.
    pub fn card6(&self, device: &Device) -> Option<Card6> {
        let card = device.kind.card()?;
        let offer = self.offers.get(&device.id);
        let auto = card.address6.is_none() && offer.is_some();
        Some(Card6 {
            local: Mac::of(device.id, 0).local_address(),
            address: card.address6.or(offer.map(|(address, _)| *address)),
            gateway: card.gateway6.or(offer.map(|(_, gateway)| *gateway)),
            auto,
        })
    }
}

impl State {
    /// Fait se présenter les routeurs aux VM, qui prennent alors une adresse.
    pub(super) fn announce_routers(&mut self) -> Outputs {
        if self
            .hosts
            .announced_at
            .is_some_and(|at| at.elapsed() < ANNOUNCE)
        {
            return Vec::new();
        }
        self.hosts.announced_at = Some(Instant::now());
        let mut outputs = Vec::new();
        let routers = self.topology.devices.iter().filter(|d| is_router6(d));
        for id in routers.map(|d| d.id).collect::<Vec<_>>() {
            outputs.extend(self.process(false, |run| {
                if let Some(device) = run.topology.device(id) {
                    for interface in own_interfaces(run.topology, device) {
                        run.present_router(device, &interface, EVERYONE, Mac::GROUP6, run.step);
                    }
                }
            }));
        }
        outputs
    }
}

fn is_router6(device: &Device) -> bool {
    matches!(&device.kind, Kind::Router(router) if router.unicast6)
}

impl Lab {
    /// Réglages IPv6 en vigueur sur un PC ou un serveur.
    pub fn card6(&self, device: u32) -> Option<Card6> {
        let device = self.topology.device(device)?;
        self.shared.state().hosts.card6(device)
    }

    /// Adresses IPv6 en vigueur, hors liens locaux.
    pub fn addresses6(&self, device: u32) -> Vec<Address6> {
        let Some(found) = self.topology.device(device) else {
            return Vec::new();
        };
        match (&found.kind, self.card6(device)) {
            (_, Some(card)) => card.address.into_iter().collect(),
            (Kind::Router(router), _) => {
                let interfaces = router.interfaces.iter();
                interfaces.flat_map(|i| i.addresses6.clone()).collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn routes6(&mut self, device: u32) -> Vec<Known6> {
        self.refresh();
        let device = self.topology.device(device);
        device.map_or_else(Vec::new, |device| routes6(&self.topology, device))
    }

    /// Voisins appris : adresse, MAC et rang de l'interface.
    pub fn neighbors6(&mut self, device: u32) -> Vec<(Ipv6Addr, Mac, usize)> {
        self.refresh();
        let state = self.shared.state();
        let table = state.learned.neighbors6.get(&device).into_iter().flatten();
        table.map(|(&(place, ip), &mac)| (ip, mac, place)).collect()
    }

    pub(super) fn echo6(&mut self, origin: u32, to: Ipv6Addr, ttl: u8) -> Echo {
        let flow = |port| Flow::Ping(port - FIRST_PORT);
        self.follow(origin, PING_PATIENCE, flow, |run, port| {
            let Some(device) = run.topology.device(origin) else {
                return run.finish(Outcome::NotSent);
            };
            let sent = run.source6(device, to).and_then(|from| {
                let packet = Packet6::request(from, to, ttl, port - FIRST_PORT);
                run.send6(device, packet, 0)
            });
            if let Err(reason) = sent {
                run.explain(device, &reason);
                run.finish(Outcome::NotSent);
            }
        })
    }
}

impl Run<'_> {
    /// Choisit l'interface et le prochain saut, ou dit pourquoi c'est impossible.
    fn route6(&self, device: &Device, to: Ipv6Addr) -> Result<(Interface6, Ipv6Addr), String> {
        let mut own = interfaces6(self.topology, self.hosts, device);
        if own.is_empty() {
            return Err(match &device.kind {
                Kind::Router(_) => "aucune interface en service n'a d'adresse IPv6".into(),
                Kind::Switch(_) => "un switch n'a pas d'adresse IPv6 ici".into(),
                _ => "aucun câble en service".into(),
            });
        }
        if to.is_unicast_link_local() {
            if own.len() > 1 {
                return Err(format!(
                    "{to} est une adresse de lien local, qui ne dit pas par quelle interface \
                     passer : visez une adresse globale"
                ));
            }
            return Ok((own.remove(0), to));
        }
        if let Some(card) = self.hosts.card6(device) {
            let interface = own.remove(0);
            if interface.reaches(to) {
                return Ok((interface, to));
            }
            if card.address.is_none() {
                return Err(
                    "pas d'adresse IPv6, hors celle de lien local : aucun routeur ne lui \
                            a donné de réseau"
                        .into(),
                );
            }
            let gateway = card.gateway.ok_or_else(|| {
                format!("pas de passerelle IPv6 pour joindre {to}, qui est sur un autre réseau")
            })?;
            return match gateway.is_unicast_link_local() || interface.reaches(gateway) {
                true => Ok((interface, gateway)),
                false => Err(format!("la passerelle {gateway} n'est pas sur son réseau")),
            };
        }
        let mut routes = routes6(self.topology, device).into_iter();
        let known = routes.find(|known| known.to.contains(to));
        let known = known.ok_or_else(|| format!("aucune route IPv6 vers {to}"))?;
        let place = own.iter().position(|i| i.place == known.place);
        let interface = place.map(|place| own.remove(place));
        interface
            .map(|interface| (interface, known.via.unwrap_or(to)))
            .ok_or_else(|| format!("aucune route IPv6 vers {to}"))
    }

    /// Adresse par laquelle cet appareil parle à `to`.
    fn source6(&self, device: &Device, to: Ipv6Addr) -> Result<Ipv6Addr, String> {
        let own = interfaces6(self.topology, self.hosts, device);
        if own.iter().any(|interface| interface.has(to)) {
            return Ok(to);
        }
        let (out, _) = self.route6(device, to)?;
        if to.is_unicast_link_local() {
            return Ok(out.local);
        }
        let near = out.addresses.iter().find(|a| a.subnet().contains(to));
        let any = own.iter().flat_map(|interface| &interface.addresses);
        let chosen = near.or(out.addresses.first()).or(any.into_iter().next());
        Ok(chosen.map_or(out.local, |address| address.ip()))
    }

    fn send6(&mut self, device: &Device, packet: Packet6, step: usize) -> Result<(), String> {
        let own = interfaces6(self.topology, self.hosts, device);
        if own.iter().any(|interface| interface.has(packet.to)) {
            self.deliver6(device, packet, step);
            return Ok(());
        }
        let (interface, next) = self.route6(device, packet.to)?;
        self.send_by(device, &interface, next, packet, step);
        Ok(())
    }

    /// Envoie par cette interface, après avoir demandé la MAC de `next` au besoin.
    fn send_by(
        &mut self,
        device: &Device,
        interface: &Interface6,
        next: Ipv6Addr,
        packet: Packet6,
        step: usize,
    ) {
        let known = self.learned.neighbors6.get(&device.id);
        if let Some(&mac) = known.and_then(|table| table.get(&(interface.place, next))) {
            return self.emit6(device.id, interface, mac, packet, step);
        }
        let (place, next) = (interface.place, IpAddr::V6(next));
        let is_waited = |p: &&Pending| (p.device, p.place, p.next) == (device.id, place, next);
        let waited = self.pending.iter().find(is_waited);
        let (asked, until) = (waited.is_some(), waited.and_then(|p| p.until));
        if self.pending.len() >= MAX_PENDING {
            return;
        }
        self.pending.push(Pending {
            device: device.id,
            place,
            next,
            packet: Waiting::V6(packet),
            until,
        });
        if let (false, IpAddr::V6(target)) = (asked, next) {
            let mac = Mac::of(device.id, interface.port);
            let question = Packet6::question(interface.local, mac, target);
            let group = group_mac(question.to);
            self.emit6(device.id, interface, group, question, step);
        }
    }

    fn emit6(
        &mut self,
        device: u32,
        interface: &Interface6,
        to: Mac,
        packet: Packet6,
        step: usize,
    ) {
        let end = End {
            device,
            port: interface.port,
        };
        let frame = Frame {
            from: Mac::of(device, interface.port),
            to,
            vlan: interface.vlan,
            payload: Payload::Ip6(packet),
        };
        self.emit(end, frame, step);
    }

    fn present_router(
        &mut self,
        device: &Device,
        interface: &Interface6,
        to: Ipv6Addr,
        mac: Mac,
        step: usize,
    ) {
        let prefixes = interface.addresses.iter().map(|address| address.subnet());
        let prefixes: Vec<_> = prefixes.filter(|p| p.prefix_len() == 64).collect();
        let own = Mac::of(device.id, interface.port);
        let answer = Packet6::router_answer(interface.local, own, to, &prefixes);
        self.emit6(device.id, interface, mac, answer, step);
    }

    fn learn6(&mut self, device: &Device, place: usize, ip: Ipv6Addr, mac: Mac, step: usize) {
        let table = self.learned.neighbors6.entry(device.id).or_default();
        table.insert((place, ip), mac);
        let next = IpAddr::V6(ip);
        let is_ready = |p: &mut Pending| (p.device, p.place, p.next) == (device.id, place, next);
        let ready: Vec<_> = self.pending.extract_if(.., is_ready).collect();
        let own = interfaces6(self.topology, self.hosts, device);
        if let Some(interface) = own.iter().find(|i| i.place == place) {
            for pending in ready {
                if let Waiting::V6(packet) = pending.packet {
                    self.emit6(device.id, interface, mac, packet, step);
                }
            }
        }
    }

    /// Paquet IPv6 reçu par ce port, pour cet appareil ou pour un groupe.
    pub(super) fn receive6(
        &mut self,
        device: &Device,
        port: u8,
        frame: (Mac, Option<u16>),
        packet: Packet6,
        step: usize,
    ) {
        let (sender, vlan) = frame;
        let own = interfaces6(self.topology, self.hosts, device);
        let Some(near) = own.iter().find(|i| i.port == port && i.vlan == vlan) else {
            return;
        };
        match packet.near() {
            Some(Near::Question { target, mac }) => {
                if !near.has(target) {
                    return;
                }
                let own_mac = Mac::of(device.id, port);
                // Sans expéditeur, quelqu'un vérifie que l'adresse est libre.
                let (to, mac) = match packet.from.is_unspecified() {
                    true => (EVERYONE, Mac::GROUP6),
                    false => (packet.from, mac.unwrap_or(sender)),
                };
                let answer = Packet6::answer(target, own_mac, to, is_router6(device));
                self.emit6(device.id, near, mac, answer, step);
                if !packet.from.is_unspecified() {
                    self.learn6(device, near.place, packet.from, mac, step);
                }
                return;
            }
            Some(Near::Answer { target, mac }) => {
                let place = near.place;
                return self.learn6(device, place, target, mac.unwrap_or(sender), step);
            }
            Some(Near::RouterQuestion) => {
                if is_router6(device) && packet.to == ROUTERS {
                    self.present_router(device, near, EVERYONE, Mac::GROUP6, step);
                }
                return;
            }
            Some(Near::RouterAnswer) => return,
            None => {}
        }
        // Une adresse de lien local ne vaut que sur son câble.
        let is_global = !packet.to.is_unicast_link_local();
        if near.has(packet.to) || is_global && own.iter().any(|i| i.has(packet.to)) {
            return self.deliver6(device, packet, step);
        }
        let stays = |ip: Ipv6Addr| ip.is_multicast() || ip.is_unicast_link_local();
        if stays(packet.to) || packet.from.is_unicast_link_local() || !is_router(device) {
            return;
        }
        if !is_router6(device) {
            return self.explain(
                device,
                "ne transmet pas l'IPv6 : il lui manque « ipv6 unicast-routing »",
            );
        }
        if packet.ttl <= 1 {
            if packet.deserves_refusal() && packet.message() == Message::Request {
                self.explain(
                    device,
                    "durée de vie du paquet écoulée (routes en boucle ?)",
                );
            }
            return self.complain6(device, &packet, Refusal::Expired, step);
        }
        let mut forwarded = packet.clone();
        forwarded.ttl -= 1;
        if let Err(reason) = self.send6(device, forwarded, step) {
            self.explain(device, &reason);
            self.complain6(device, &packet, Refusal::NoRoute, step);
        }
    }

    fn deliver6(&mut self, device: &Device, packet: Packet6, step: usize) {
        let from = IpAddr::V6(packet.from);
        let outcome = match packet.message() {
            Message::Request => {
                let reply = packet.reply(packet.to, ttl_of(device));
                if let Err(reason) = self.send6(device, reply, step) {
                    let reason = format!("reçoit le ping mais ne peut pas répondre : {reason}");
                    self.explain(device, &reason);
                }
                return;
            }
            Message::Data if packet.asks_program() => {
                return self.complain6(device, &packet, Refusal::NoPort, step);
            }
            Message::Data => return,
            Message::Reply => Outcome::Reply {
                from,
                ttl: packet.ttl,
            },
            Message::Unreachable => Outcome::Unreachable { from },
            Message::Expired => Outcome::Expired { from },
        };
        let is_origin = |probe: &Probe| probe.origin == device.id;
        if self.probe.as_ref().is_some_and(is_origin) && concerns6(self.probe.as_ref(), &packet) {
            self.finish(outcome);
        }
    }

    /// Prévient l'expéditeur d'un paquet qu'il n'aboutira pas.
    fn complain6(&mut self, device: &Device, packet: &Packet6, refusal: Refusal, step: usize) {
        if !packet.deserves_refusal() {
            return;
        }
        let sent = self.source6(device, packet.from).and_then(|from| {
            let answer = packet.refuse(from, ROUTER_TTL, refusal);
            self.send6(device, answer, step)
        });
        if let Err(reason) = sent {
            self.explain(device, &reason);
        }
    }

    /// Personne n'a répondu à la question sur cette adresse.
    pub(super) fn give_up6(
        &mut self,
        device: &Device,
        next: IpAddr,
        packet: &Packet6,
        step: usize,
    ) {
        let is_ours = concerns6(self.probe.as_ref(), packet);
        self.recorded |= is_ours;
        self.explain(device, &format!("personne ne répond à l'adresse {next}"));
        let is_origin = |probe: &Probe| probe.origin == device.id;
        if self.probe.as_ref().is_some_and(is_origin)
            && is_ours
            && packet.message() == Message::Request
        {
            let from = IpAddr::V6(packet.from);
            self.finish(Outcome::Unreachable { from });
        } else {
            self.complain6(device, packet, Refusal::NoHost, step);
        }
    }
}

pub(super) fn concerns6(probe: Option<&Probe>, packet: &Packet6) -> bool {
    probe.is_some_and(|probe| packet.flow() == Some(probe.flow))
}
