//! Circulation des trames : commutation, ARP, routage, filtrage et ICMP.
//!
//! Entre appareils simulés, le temps n'existe pas : une demande va jusqu'à sa
//! réponse, ou jusqu'à ce que plus rien ne circule. Seules les VM se font
//! attendre.

mod hosts;
mod nat;
mod six;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::address::{Address, Mac, Subnet};
use crate::routing::{self, Known, Neighbor, Tables};
use crate::services::{DHCP_CLIENT, DHCP_SERVER, DhcpKind};
use crate::topology::{Device, End, Kind, NATIVE_VLAN, NatSide, OWN_PORT, Switch, Topology};
use crate::wire::{Flow, Frame, Message, Near, Packet, Packet6, Payload, Refusal};
use hosts::{Hosts, ttl_of};
pub use nat::{Translation, Translations};
pub use six::{Card6, Known6};

/// Garde-fou, bien au-delà de ce qu'un ping demande.
const MAX_FRAMES: usize = 20_000;
/// Paquets qui attendent une adresse MAC ; les suivants sont perdus.
const MAX_PENDING: usize = 256;
const PC_TTL: u8 = 128;
const ROUTER_TTL: u8 = 255;
/// Temps laissé à une VM pour donner son adresse MAC, puis pour répondre au ping.
const ARP_PATIENCE: Duration = Duration::from_secs(1);
const PING_PATIENCE: Duration = Duration::from_millis(1500);
/// Premier port d'un client.
const FIRST_PORT: u16 = 0xC000;

/// Ce que transporte une trame, pour l'affichage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cargo {
    Arp,
    /// Ping, ou demande à un service.
    Request,
    Reply,
    /// Destination injoignable ou durée de vie écoulée.
    Error,
}

/// Passage d'une trame sur un câble.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hop {
    pub from: End,
    pub to: End,
    /// Les trames d'une même étape circulent ensemble.
    pub step: usize,
    pub cargo: Cargo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Reply {
        from: IpAddr,
        ttl: u8,
    },
    Unreachable {
        from: IpAddr,
    },
    Expired {
        from: IpAddr,
    },
    /// Rien n'est revenu.
    Lost,
    /// Rien n'est parti.
    NotSent,
}

#[derive(Debug, Clone)]
pub struct Echo {
    pub outcome: Outcome,
    pub hops: Vec<Hop>,
    /// Ce qui a empêché la réponse, dans l'ordre.
    pub reasons: Vec<String>,
    /// Ce qu'a répondu un service.
    pub data: Vec<u8>,
}

#[derive(Default)]
struct Learned {
    arp: HashMap<u32, BTreeMap<Ipv4Addr, Mac>>,
    /// La même chose en IPv6, par interface.
    neighbors6: HashMap<u32, BTreeMap<(usize, Ipv6Addr), Mac>>,
    /// Port de chaque adresse MAC vue, par VLAN.
    macs: HashMap<u32, BTreeMap<(u16, Mac), u8>>,
    /// Paquets concernés par chaque règle d'une liste de filtrage.
    hits: HashMap<(u32, String), BTreeMap<usize, u64>>,
    nat: HashMap<u32, Translations>,
}

/// Remet une trame à une VM.
pub type ToVm = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

/// VM en marche branchée au labo.
struct Outlet {
    send: ToVm,
    /// Celle qu'elle annonce elle-même.
    address: Option<Ipv4Addr>,
}

/// Ping, ou demande à un service, dont on attend la réponse.
struct Probe {
    origin: u32,
    flow: Flow,
    outcome: Option<Outcome>,
    hops: Vec<Hop>,
    /// Étapes déjà parcourues.
    steps: usize,
    reasons: Vec<String>,
    /// Une VM a reçu l'une de ses trames : la réponse peut encore venir.
    outside: bool,
    /// VM qui a reçu la demande elle-même.
    asked: Option<u32>,
    /// Ce qu'une connexion TCP enverra une fois ouverte.
    request: Vec<u8>,
    /// Numéro du prochain octet attendu par TCP.
    next: u32,
    data: Vec<u8>,
}

#[derive(Default)]
struct State {
    /// Labo tel qu'il était quand les tables ont été apprises.
    topology: Topology,
    blocked: HashSet<End>,
    /// Routes en service sur chaque routeur.
    routes: Tables,
    learned: Learned,
    hosts: Hosts,
    pending: Vec<Pending>,
    vms: HashMap<Mac, Outlet>,
    probe: Option<Probe>,
    last_ident: u16,
}

type Outputs = Vec<(ToVm, Vec<u8>)>;

impl State {
    /// Fait circuler ce que `begin` provoque. Les trames rendues sont à remettre
    /// aux VM une fois le verrou rendu.
    fn process(&mut self, recorded: bool, begin: impl FnOnce(&mut Run)) -> Outputs {
        let mut run = Run {
            topology: &self.topology,
            blocked: &self.blocked,
            routes: &self.routes,
            learned: &mut self.learned,
            hosts: &mut self.hosts,
            pending: &mut self.pending,
            vms: &mut self.vms,
            step: self.probe.as_ref().map_or(0, |probe| probe.steps),
            probe: &mut self.probe,
            recorded,
            queue: VecDeque::new(),
            sent: 0,
            asked: HashSet::new(),
            outputs: Vec::new(),
        };
        begin(&mut run);
        run.settle();
        run.outputs
    }

    fn receive(&mut self, vm: Mac, frame: Frame) -> Outputs {
        let Some(device) = self.topology.vm_device(vm) else {
            return Vec::new();
        };
        if frame.from.is_group() {
            return Vec::new();
        }
        let from = End { device, port: 0 };
        if let Payload::Arp { sender, .. } = &frame.payload
            && !sender.0.is_unspecified()
            && let Some(outlet) = self.vms.get_mut(&vm)
        {
            outlet.address = Some(sender.0);
        }
        let recorded = match &frame.payload {
            Payload::Arp { .. } => self.probe.is_some(),
            Payload::Ip(packet) => concerns(self.probe.as_ref(), packet),
            Payload::Ip6(packet) => match packet.near() {
                Some(_) => self.probe.is_some(),
                None => six::concerns6(self.probe.as_ref(), packet),
            },
            Payload::Other { .. } => false,
        };
        self.process(recorded, |run| run.emit(from, frame, run.step))
    }
}

/// Vrai si ce paquet est celui de la demande en cours, ou lui répond.
fn concerns(probe: Option<&Probe>, packet: &Packet) -> bool {
    probe.is_some_and(|probe| packet.flow() == Some(probe.flow))
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Une trame est venue d'une VM.
    received: Condvar,
    /// Une seule demande à la fois.
    turn: Mutex<()>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

/// Accès au labo depuis les threads qui servent les VM.
#[derive(Clone)]
pub struct Wire(Arc<Shared>);

impl PartialEq for Wire {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Wire {
    /// Branche la VM dont la carte a cette adresse.
    pub fn plug(&self, vm: Mac, send: ToVm) {
        let outlet = Outlet {
            send,
            address: None,
        };
        self.0.state().vms.insert(vm, outlet);
    }

    pub fn unplug(&self, vm: Mac) {
        let mut state = self.0.state();
        state.vms.remove(&vm);
        // Son adresse IP peut servir à une autre.
        state.learned = Learned::default();
    }

    /// Fait circuler une trame émise par cette VM.
    pub fn receive(&self, vm: Mac, bytes: &[u8]) {
        let Some(frame) = Frame::read(bytes) else {
            return;
        };
        let outputs = self.0.state().receive(vm, frame);
        self.0.received.notify_all();
        deliver(outputs);
    }
}

fn deliver(outputs: Outputs) {
    for (send, bytes) in outputs {
        send(bytes);
    }
}

pub struct Lab {
    pub topology: Topology,
    shared: Arc<Shared>,
    /// Ses modifications valent pour tout le labo.
    leads: bool,
}

impl Default for Lab {
    fn default() -> Self {
        Self::new(Topology::default())
    }
}

impl Lab {
    pub fn new(topology: Topology) -> Self {
        let mut lab = Self {
            topology,
            shared: Arc::default(),
            leads: true,
        };
        lab.refresh();
        lab
    }

    /// Même labo, pour y lancer un ping depuis un autre thread. Le modifier est
    /// sans effet.
    pub fn follower(&self) -> Self {
        Self {
            topology: self.topology.clone(),
            shared: self.shared.clone(),
            leads: false,
        }
    }

    /// Même labo, à modifier à partir de cet état.
    pub fn editor(&self, topology: Topology) -> Self {
        let mut lab = Self {
            topology,
            shared: self.shared.clone(),
            leads: true,
        };
        lab.refresh();
        lab
    }

    pub fn wire(&self) -> Wire {
        Wire(self.shared.clone())
    }

    /// Applique les modifications du labo. Les tables sont alors oubliées : elles
    /// seraient périmées.
    pub fn refresh(&mut self) {
        let mut state = self.shared.state();
        if !self.leads || state.topology == self.topology {
            return;
        }
        let same = state.topology.same_network(&self.topology);
        state.topology = self.topology.clone();
        if !same {
            state.blocked = self.topology.blocked_ports();
            state.routes = routing::tables(&self.topology, &state.blocked);
            state.learned = Learned::default();
            state.pending.clear();
            state.hosts.forget(&self.topology);
            state.hosts.offers = six::offers(&self.topology, &state.blocked);
            state.hosts.announced_at = None;
            let outputs = state.ask_addresses();
            drop(state);
            deliver(outputs);
        }
    }

    /// Abandonne ce qui attend depuis trop longtemps ; à appeler de temps en temps
    /// quand des VM sont branchées.
    pub fn expire(&self) {
        let mut state = self.shared.state();
        let mut outputs = Vec::new();
        if !state.pending.is_empty() {
            outputs = state.process(false, |_| ());
        }
        // Une VM qui sert le DHCP a pu démarrer entre-temps.
        if !state.vms.is_empty() && state.hosts.should_retry() {
            outputs.extend(state.ask_addresses());
        }
        if !state.vms.is_empty() {
            outputs.extend(state.announce_routers());
        }
        drop(state);
        deliver(outputs);
    }

    /// Vrai si une VM en marche est branchée : un ping peut alors prendre du temps.
    pub fn has_vms(&self) -> bool {
        let state = self.shared.state();
        let mut plugged = state.vms.keys();
        plugged.any(|&vm| self.topology.vm_device(vm).is_some())
    }

    /// Adresse annoncée par cette VM ; `None` si elle n'est pas en marche.
    pub fn vm_address(&self, vm: Mac) -> Option<Option<Ipv4Addr>> {
        self.shared.state().vms.get(&vm).map(|vm| vm.address)
    }

    pub fn arp_table(&mut self, device: u32) -> BTreeMap<Ipv4Addr, Mac> {
        self.refresh();
        let state = self.shared.state();
        state.learned.arp.get(&device).cloned().unwrap_or_default()
    }

    pub fn mac_table(&mut self, device: u32) -> BTreeMap<(u16, Mac), u8> {
        self.refresh();
        let state = self.shared.state();
        state.learned.macs.get(&device).cloned().unwrap_or_default()
    }

    /// Routes en service sur ce routeur.
    pub fn routes(&mut self, device: u32) -> Vec<Known> {
        self.refresh();
        let state = self.shared.state();
        state.routes.get(&device).cloned().unwrap_or_default()
    }

    /// Routeurs avec lesquels celui-ci échange par OSPF.
    pub fn neighbors(&mut self, device: u32) -> Vec<Neighbor> {
        self.refresh();
        let state = self.shared.state();
        routing::neighbors(&state.topology, &state.blocked, device)
    }

    /// Routeurs avec lesquels celui-ci échange par EIGRP.
    pub fn eigrp_neighbors(&mut self, device: u32) -> Vec<Neighbor> {
        self.refresh();
        let state = self.shared.state();
        routing::eigrp_neighbors(&state.topology, &state.blocked, device)
    }

    /// Paquets concernés par chaque règle de cette liste de filtrage.
    pub fn hits(&mut self, device: u32, acl: &str) -> BTreeMap<usize, u64> {
        self.refresh();
        let state = self.shared.state();
        let key = (device, acl.to_owned());
        state.learned.hits.get(&key).cloned().unwrap_or_default()
    }

    /// Envoie une demande d'écho et suit tout ce qu'elle provoque.
    pub fn ping(&mut self, origin: u32, to: impl Into<IpAddr>) -> Echo {
        let ttl = self.topology.device(origin).map_or(PC_TTL, ttl_of);
        self.echo(origin, to.into(), ttl)
    }

    /// Routeurs traversés, un par ligne, jusqu'à la destination.
    pub fn trace(&mut self, origin: u32, to: impl Into<IpAddr>) -> Vec<Echo> {
        let to = to.into();
        let mut echoes = Vec::new();
        for ttl in 1..=30 {
            let echo = self.echo(origin, to, ttl);
            let expired = matches!(echo.outcome, Outcome::Expired { .. });
            echoes.push(echo);
            if !expired {
                break;
            }
        }
        echoes
    }

    fn echo(&mut self, origin: u32, to: IpAddr, ttl: u8) -> Echo {
        let to = match to {
            IpAddr::V4(to) => to,
            IpAddr::V6(to) => return self.echo6(origin, to, ttl),
        };
        let flow = |port| Flow::Ping(port - FIRST_PORT);
        self.follow(origin, PING_PATIENCE, flow, |run, port| {
            run.launch(to, |_| Packet::request(to, ttl, port - FIRST_PORT));
        })
    }

    /// Lance une demande et suit tout ce qu'elle provoque. `flow` et `begin`
    /// reçoivent le port qui la distingue des précédentes.
    fn follow(
        &mut self,
        origin: u32,
        patience: Duration,
        flow: impl FnOnce(u16) -> Flow,
        begin: impl FnOnce(&mut Run, u16),
    ) -> Echo {
        self.refresh();
        let _turn = self.shared.turn.lock().unwrap();
        let mut state = self.shared.state();
        state.last_ident = state.last_ident.wrapping_add(1) % (u16::MAX - FIRST_PORT);
        let port = FIRST_PORT + state.last_ident;
        state.probe = Some(Probe {
            origin,
            flow: flow(port),
            outcome: None,
            hops: Vec::new(),
            steps: 0,
            reasons: Vec::new(),
            outside: false,
            asked: None,
            request: Vec::new(),
            next: 0,
            data: Vec::new(),
        });
        let deadline = Instant::now() + patience;
        let mut outputs = state.process(true, |run| begin(run, port));
        let probe = loop {
            if !outputs.is_empty() {
                drop(state);
                deliver(outputs);
                state = self.shared.state();
            }
            let waits = |probe: &mut Probe| probe.outside && probe.outcome.is_none();
            let now = Instant::now();
            if now >= deadline || !state.probe.as_mut().is_some_and(waits) {
                break state.probe.take();
            }
            // Réveillé aussi pour abandonner les adresses sans réponse.
            let pause = (deadline - now).min(Duration::from_millis(100));
            let received = self.shared.received.wait_timeout(state, pause);
            state = received.unwrap().0;
            outputs = state.process(false, |_| ());
        };
        let Some(mut probe) = probe else {
            unreachable!("une seule demande à la fois")
        };
        let outcome = probe.outcome.unwrap_or(Outcome::Lost);
        if outcome == Outcome::Lost
            && let Some(vm) = probe.asked.and_then(|id| state.topology.device(id))
        {
            let what = match probe.flow {
                Flow::Ping(_) => "le ping",
                _ => "la demande",
            };
            probe.reasons.push(format!(
                "{} : a reçu {what} mais n'a pas répondu (pare-feu, ou route manquante ?)",
                vm.name
            ));
        }
        Echo {
            outcome,
            hops: probe.hops,
            reasons: match outcome {
                Outcome::Reply { .. } => Vec::new(),
                _ => probe.reasons,
            },
            data: probe.data,
        }
    }
}

fn is_router(device: &Device) -> bool {
    matches!(device.kind, Kind::Router(_))
}

/// Carte ou interface qui a une adresse et peut servir.
struct Interface {
    /// Rang dans les réglages du routeur.
    place: usize,
    port: u8,
    vlan: Option<u16>,
    address: Address,
    helper: Option<Ipv4Addr>,
}

fn interfaces(topology: &Topology, hosts: &Hosts, device: &Device) -> Vec<Interface> {
    let mut found = Vec::new();
    let id = device.id;
    match &device.kind {
        Kind::Vm(_) => {}
        Kind::Pc(_) | Kind::Server(_) => {
            let is_linked = topology.peer(End {
                device: id,
                port: 0,
            });
            let address = hosts.card(device).and_then(|card| card.address);
            let address = address.filter(|_| is_linked.is_some());
            found.extend(address.map(|address| Interface {
                place: 0,
                port: 0,
                vlan: None,
                address,
                helper: None,
            }));
        }
        Kind::Switch(switch) => {
            for (place, svi) in switch.svis.iter().enumerate() {
                let ready = || topology.is_svi_ready(id, switch, svi);
                if let Some(address) = svi.address.filter(|_| ready()) {
                    found.push(Interface {
                        place,
                        port: OWN_PORT,
                        vlan: Some(svi.vlan),
                        address,
                        helper: None,
                    });
                }
            }
        }
        Kind::Router(router) => {
            for (place, interface) in router.interfaces.iter().enumerate() {
                let ready = || topology.is_ready(id, interface);
                if let Some(address) = interface.address.filter(|_| ready()) {
                    found.push(Interface {
                        place,
                        port: interface.port,
                        vlan: interface.vlan,
                        address,
                        helper: interface.helper,
                    });
                }
            }
        }
    }
    found
}

/// Paquet qui attend l'adresse MAC de son prochain saut.
struct Pending {
    device: u32,
    /// Interface de sortie.
    place: usize,
    next: IpAddr,
    packet: Waiting,
    /// Fin de l'attente, si une VM a reçu la question ; sinon, la réponse est
    /// immédiate ou ne viendra pas.
    until: Option<Instant>,
}

enum Waiting {
    V4(Packet),
    V6(Packet6),
}

struct Run<'a> {
    topology: &'a Topology,
    blocked: &'a HashSet<End>,
    routes: &'a Tables,
    learned: &'a mut Learned,
    hosts: &'a mut Hosts,
    pending: &'a mut Vec<Pending>,
    vms: &'a mut HashMap<Mac, Outlet>,
    probe: &'a mut Option<Probe>,
    /// Ce qui circule concerne la demande en cours.
    recorded: bool,
    /// Première étape de ce passage.
    step: usize,
    queue: VecDeque<(End, Frame, usize)>,
    sent: usize,
    /// Adresses demandées à des VM.
    asked: HashSet<IpAddr>,
    outputs: Outputs,
}

impl Run<'_> {
    fn finish(&mut self, outcome: Outcome) {
        if let Some(probe) = self.probe {
            probe.outcome = probe.outcome.or(Some(outcome));
        }
    }

    /// Termine la demande d'adresse de cet appareil, si c'est elle qu'on suit.
    fn finish_for(&mut self, device: &Device, outcome: Outcome) {
        let is_it = |p: &Probe| p.origin == device.id && matches!(p.flow, Flow::Dhcp(_));
        if self.probe.as_ref().is_some_and(is_it) {
            self.finish(outcome);
        }
    }

    /// Fait partir la demande en cours. `packet` reçoit l'adresse de l'expéditeur.
    fn launch(&mut self, to: Ipv4Addr, packet: impl FnOnce(Ipv4Addr) -> Packet) {
        let origin = self.probe.as_ref().map(|probe| probe.origin);
        let Some(device) = origin.and_then(|id| self.topology.device(id)) else {
            return self.finish(Outcome::NotSent);
        };
        let from = match self.is_own(device, to) {
            true => Ok(to),
            false => self.route(device, to).map(|(i, _)| i.address.ip()),
        };
        if let Err(reason) = from.and_then(|from| self.send(device, packet(from), 0)) {
            self.explain(device, &reason);
            self.finish(Outcome::NotSent);
        }
    }

    fn is_own(&self, device: &Device, ip: Ipv4Addr) -> bool {
        let own = self.hosts.addresses(device);
        own.iter().any(|address| address.ip() == ip)
    }

    /// Laisse tout circuler, puis abandonne ce qui n'aboutira plus.
    fn settle(&mut self) {
        let now = Instant::now();
        loop {
            let mut step = self.step;
            while let Some((end, frame, at)) = self.queue.pop_front() {
                step = at;
                self.receive(end, frame, at);
            }
            for pending in self.pending.iter_mut() {
                if pending.until.is_none() && self.asked.contains(&pending.next) {
                    pending.until = Some(now + ARP_PATIENCE);
                }
            }
            let is_lost = |p: &mut Pending| p.until.is_none_or(|until| until <= now);
            let lost: Vec<_> = self.pending.extract_if(.., is_lost).collect();
            if lost.is_empty() {
                break;
            }
            for pending in lost {
                self.give_up(pending, step);
            }
        }
    }

    /// Personne n'a répondu à la question ARP.
    fn give_up(&mut self, pending: Pending, step: usize) {
        let Some(device) = self.topology.device(pending.device) else {
            return;
        };
        let (next, packet) = match (pending.next, pending.packet) {
            (IpAddr::V4(next), Waiting::V4(packet)) => (next, packet),
            (next, Waiting::V6(packet)) => return self.give_up6(device, next, &packet, step),
            _ => return,
        };
        self.recorded |= concerns(self.probe.as_ref(), &packet);
        self.explain(device, &format!("personne ne répond à l'adresse {next}"));
        let is_origin = |probe: &Probe| probe.origin == device.id;
        if self.probe.as_ref().is_some_and(is_origin)
            && !packet.is_answer()
            && concerns(self.probe.as_ref(), &packet)
        {
            let from = self.own_address(device, next).into();
            self.finish(Outcome::Unreachable { from });
        } else {
            self.complain(device, &packet, Refusal::NoHost, step);
        }
    }

    fn explain(&mut self, device: &Device, reason: &str) {
        let Some(probe) = self.probe.as_mut().filter(|_| self.recorded) else {
            return;
        };
        let reason = format!("{} : {reason}", device.name);
        if !probe.reasons.contains(&reason) {
            probe.reasons.push(reason);
        }
    }

    /// Adresse de l'appareil du côté de `ip`.
    fn own_address(&self, device: &Device, ip: Ipv4Addr) -> Ipv4Addr {
        let own = interfaces(self.topology, self.hosts, device);
        let near = own.iter().find(|i| i.address.subnet().contains(ip));
        near.or(own.first())
            .map_or(Ipv4Addr::UNSPECIFIED, |i| i.address.ip())
    }

    /// Choisit l'interface et le prochain saut, ou dit pourquoi c'est impossible.
    fn route(&self, device: &Device, to: Ipv4Addr) -> Result<(Interface, Ipv4Addr), String> {
        let find = |ip: Ipv4Addr| {
            let own = interfaces(self.topology, self.hosts, device).into_iter();
            own.filter(|i| i.address.subnet().contains(ip))
                .max_by_key(|i| i.address.subnet().prefix_len())
        };
        let near = find(to);
        // Une route plus précise l'emporte sur un réseau relié directement.
        let routes = self.routes.get(&device.id).into_iter().flatten();
        let mut routes = routes.filter(|known| known.to.contains(to));
        if let Some(known) = routes.next()
            && let Some(via) = known.via
        {
            return find(via)
                .map(|interface| (interface, via))
                .ok_or_else(|| format!("le routeur suivant {via} est injoignable"));
        }
        if let Some(interface) = near {
            return Ok((interface, to));
        }
        if self.hosts.addresses(device).is_empty() {
            let auto = device.kind.card().is_some_and(|card| card.auto);
            return Err(match auto {
                true => "pas d'adresse IP : aucun serveur DHCP ne lui en a donné".into(),
                false => "pas d'adresse IP".into(),
            });
        }
        if interfaces(self.topology, self.hosts, device).is_empty() {
            return Err(match &device.kind {
                Kind::Switch(_) => {
                    "son interface est éteinte, ou aucun port de son VLAN n'est en service".into()
                }
                _ => "aucun câble en service".into(),
            });
        }
        match &device.kind {
            Kind::Pc(_) | Kind::Server(_) | Kind::Switch(_) => {
                let gateway = match &device.kind {
                    Kind::Switch(switch) => switch.gateway,
                    _ => self.hosts.card(device).and_then(|card| card.gateway),
                };
                let gateway = gateway.ok_or_else(|| {
                    format!("pas de passerelle pour joindre {to}, qui est sur un autre réseau")
                })?;
                find(gateway)
                    .map(|interface| (interface, gateway))
                    .ok_or_else(|| format!("la passerelle {gateway} n'est pas sur son réseau"))
            }
            Kind::Router(_) => Err(format!("aucune route vers {to}")),
            Kind::Vm(_) => Err("pas d'adresse IP".into()),
        }
    }

    fn send(&mut self, device: &Device, mut packet: Packet, step: usize) -> Result<(), String> {
        if self.is_own(device, packet.to) {
            self.deliver(device, packet, step);
            return Ok(());
        }
        let (interface, next) = self.route(device, packet.to)?;
        if packet.from.is_unspecified() {
            packet.from = interface.address.ip();
        }
        let known = self.learned.arp.get(&device.id);
        if let Some(&mac) = known.and_then(|table| table.get(&next)) {
            self.emit_from(device.id, &interface, mac, Payload::Ip(packet), step);
            return Ok(());
        }
        let is_waited = |p: &Pending| p.device == device.id && p.next == next;
        let waited = self.pending.iter().find(|p| is_waited(p));
        let (asked, until) = (waited.is_some(), waited.and_then(|p| p.until));
        if self.pending.len() >= MAX_PENDING {
            return Ok(());
        }
        self.pending.push(Pending {
            device: device.id,
            place: interface.place,
            next: next.into(),
            packet: Waiting::V4(packet),
            until,
        });
        if !asked {
            let request = Payload::Arp {
                request: true,
                sender: (interface.address.ip(), Mac::of(device.id, interface.port)),
                target: next,
            };
            self.emit_from(device.id, &interface, Mac::BROADCAST, request, step);
        }
        Ok(())
    }

    fn emit_from(
        &mut self,
        device: u32,
        interface: &Interface,
        to: Mac,
        payload: Payload,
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
            payload,
        };
        if interface.port == OWN_PORT
            && let Some(Kind::Switch(switch)) = self.topology.device(device).map(|d| &d.kind)
        {
            let vlan = interface.vlan.unwrap_or(NATIVE_VLAN);
            return self.forward(switch, end, vlan, frame, step);
        }
        self.emit(end, frame, step);
    }

    fn emit(&mut self, from: End, frame: Frame, step: usize) {
        let Some(to) = self.topology.peer(from) else {
            return;
        };
        if self.sent >= MAX_FRAMES {
            return;
        }
        self.sent += 1;
        if let Some(probe) = self.probe.as_mut().filter(|_| self.recorded) {
            let cargo = match &frame.payload {
                Payload::Ip(packet) => match packet.message() {
                    Message::Unreachable | Message::Expired => Cargo::Error,
                    _ if packet.is_answer() => Cargo::Reply,
                    _ => Cargo::Request,
                },
                Payload::Ip6(packet) if packet.near().is_none() => match packet.message() {
                    Message::Unreachable | Message::Expired => Cargo::Error,
                    Message::Reply => Cargo::Reply,
                    _ => Cargo::Request,
                },
                _ => Cargo::Arp,
            };
            probe.steps = probe.steps.max(step + 1);
            probe.hops.push(Hop {
                from,
                to,
                step,
                cargo,
            });
        }
        self.queue.push_back((to, frame, step + 1));
    }

    /// Prévient l'expéditeur d'un paquet qu'il n'aboutira pas.
    fn complain(&mut self, device: &Device, packet: &Packet, refusal: Refusal, step: usize) {
        if !packet.deserves_refusal() {
            return;
        }
        let answer = packet.refuse(Ipv4Addr::UNSPECIFIED, ROUTER_TTL, refusal);
        if let Err(reason) = self.send(device, answer, step) {
            self.explain(device, &reason);
        }
    }

    /// Remet une trame à une VM, si elle est en marche.
    fn hand_over(&mut self, device: u32, vm: Option<Mac>, frame: &Frame) {
        let Some(outlet) = vm.and_then(|vm| self.vms.get_mut(&vm)) else {
            return;
        };
        if let Payload::Ip(packet) = &frame.payload
            && let Some(message) = packet.dhcp(DHCP_CLIENT)
            && message.kind == DhcpKind::Ack
            && Some(message.client) == vm
        {
            outlet.address = message.offered.or(outlet.address);
        }
        self.outputs.push((outlet.send.clone(), frame.to_bytes()));
        let is_demand = match &frame.payload {
            Payload::Arp {
                request: true,
                target,
                ..
            } => {
                self.asked.insert((*target).into());
                false
            }
            Payload::Ip6(packet) => {
                if let Some(Near::Question { target, .. }) = packet.near() {
                    self.asked.insert(target.into());
                }
                packet.message() == Message::Request
            }
            Payload::Ip(packet) => !packet.is_answer() && !packet.to.is_broadcast(),
            _ => false,
        };
        if let Some(probe) = self.probe.as_mut().filter(|_| self.recorded) {
            probe.outside = true;
            if is_demand {
                probe.asked = Some(device);
            }
        }
    }

    fn receive(&mut self, end: End, frame: Frame, step: usize) {
        let Some(device) = self.topology.device(end.device) else {
            return;
        };
        if let Kind::Vm(vm) = &device.kind {
            return self.hand_over(device.id, vm.card, &frame);
        }
        if matches!(device.kind, Kind::Switch(_)) {
            return self.switch(device, end, frame, step);
        }
        self.take(device, end, frame, step);
    }

    /// Reçoit une trame adressée à cet appareil, ou à tous.
    fn take(&mut self, device: &Device, end: End, frame: Frame, step: usize) {
        let mac = Mac::of(device.id, end.port);
        if let Payload::Ip6(packet) = frame.payload {
            if frame.to == mac || frame.to.is_group6() {
                self.receive6(device, end.port, (frame.from, frame.vlan), packet, step);
            }
            return;
        }
        if frame.to != mac && frame.to != Mac::BROADCAST {
            return;
        }
        if device.kind.card().is_some_and(|card| card.auto)
            && let Payload::Ip(packet) = &frame.payload
            && let Some(message) = packet.dhcp(DHCP_CLIENT)
        {
            return self.take_offer(device, &message, step);
        }
        let own = interfaces(self.topology, self.hosts, device);
        let Some(interface) = own
            .into_iter()
            .find(|i| i.port == end.port && i.vlan == frame.vlan)
        else {
            if let Some(vlan) = frame.vlan.filter(|_| is_router(device)) {
                self.explain(
                    device,
                    &format!("aucune sous-interface pour le VLAN {vlan}"),
                );
            }
            return;
        };
        match frame.payload {
            Payload::Arp {
                request,
                sender,
                target,
            } => {
                // Les adresses du NAT sont à lui aussi, vu de l'extérieur.
                let is_public = nat::side(device, interface.place) == Some(NatSide::Outside)
                    && interface.address.subnet().contains(target)
                    && self.is_nat_address(device, target);
                let ip = if is_public {
                    target
                } else {
                    interface.address.ip()
                };
                let table = self.learned.arp.entry(device.id).or_default();
                // Une question posée à un autre peut corriger une adresse connue.
                let is_known = table.contains_key(&sender.0);
                if !sender.0.is_unspecified() && (target == ip || is_known) {
                    table.insert(sender.0, sender.1);
                }
                if target != ip {
                    return;
                }
                if request {
                    let answer = Payload::Arp {
                        request: false,
                        sender: (ip, mac),
                        target: sender.0,
                    };
                    self.emit_from(device.id, &interface, sender.1, answer, step);
                }
                self.release(device, sender.0, step);
            }
            Payload::Ip(packet) => {
                if !self.passes(device, interface.place, true, &packet, step) {
                    return;
                }
                if frame.to == mac {
                    self.receive_ip(device, interface.place, packet, step);
                } else if let Some(message) = packet.dhcp(DHCP_SERVER) {
                    self.serve_dhcp(device, Some(&interface), &packet, &message, step);
                }
            }
            Payload::Ip6(_) | Payload::Other { .. } => {}
        }
    }

    /// Applique la liste de filtrage d'une interface, à l'entrée ou à la sortie.
    fn passes(
        &mut self,
        device: &Device,
        place: usize,
        inbound: bool,
        packet: &Packet,
        step: usize,
    ) -> bool {
        let Kind::Router(router) = &device.kind else {
            return true;
        };
        let interface = &router.interfaces[place];
        let (name, side) = match inbound {
            true => (&interface.acl_in, "à l'entrée"),
            false => (&interface.acl_out, "à la sortie"),
        };
        let Some(acl) = name.as_ref().and_then(|name| router.acl(name)) else {
            return true;
        };
        let (permit, place) = acl.verdict(packet);
        if let Some(place) = place {
            let hits = self.learned.hits.entry((device.id, acl.name.clone()));
            *hits.or_default().entry(place).or_default() += 1;
        }
        if !permit {
            let (list, side) = (&acl.name, format!("{side} de {}", interface.name()));
            let reason = match place {
                Some(place) => {
                    let rule = acl.rules[place];
                    format!("la règle « {rule} » de la liste {list} bloque le paquet {side}")
                }
                None => format!("aucune règle de la liste {list} n'autorise le paquet {side}"),
            };
            self.explain(device, &reason);
            self.complain(device, packet, Refusal::Filtered, step);
        }
        permit
    }

    /// Envoie les paquets qui attendaient cette adresse.
    fn release(&mut self, device: &Device, next: Ipv4Addr, step: usize) {
        let is_ready = |p: &mut Pending| p.device == device.id && p.next == next;
        let ready: Vec<_> = self.pending.extract_if(.., is_ready).collect();
        for pending in ready {
            if let Waiting::V4(packet) = pending.packet
                && let Err(reason) = self.send(device, packet, step)
            {
                self.explain(device, &reason);
            }
        }
    }

    /// `place` est l'interface qui a reçu ce paquet.
    fn receive_ip(&mut self, device: &Device, place: usize, mut packet: Packet, step: usize) {
        let side = nat::side(device, place);
        let translated = match side {
            Some(NatSide::Outside) => self.translate_in(device, &packet),
            _ => None,
        };
        let is_translated = translated.is_some();
        packet = translated.unwrap_or(packet);
        let own = interfaces(self.topology, self.hosts, device);
        if own.iter().any(|i| i.address.ip() == packet.to) {
            return self.deliver(device, packet, step);
        }
        if !is_translated && side.is_some() && self.is_nat_address(device, packet.to) {
            let reason = format!("aucune traduction NAT en cours vers {}", packet.to);
            self.explain(device, &reason);
            return self.complain(device, &packet, Refusal::NoHost, step);
        }
        let is_local = packet.from.is_unspecified()
            || packet.to.is_broadcast()
            || packet.to.is_multicast()
            || packet.to.is_link_local();
        if !is_router(device) || is_local {
            return;
        }
        if packet.ttl <= 1 {
            if !packet.is_answer() {
                self.explain(
                    device,
                    "durée de vie du paquet écoulée (routes en boucle ?)",
                );
            }
            return self.complain(device, &packet, Refusal::Expired, step);
        }
        let mut forwarded = packet.clone();
        if let Ok((out, _)) = self.route(device, packet.to) {
            let to = nat::side(device, out.place);
            if (side, to) == (Some(NatSide::Inside), Some(NatSide::Outside)) {
                forwarded = match self.translate_out(device, &packet) {
                    Ok(translated) => translated,
                    Err(reason) => {
                        self.explain(device, &reason);
                        return self.complain(device, &packet, Refusal::NoHost, step);
                    }
                };
            }
            if !self.passes(device, out.place, false, &forwarded, step) {
                return;
            }
        }
        forwarded.ttl -= 1;
        if let Err(reason) = self.send(device, forwarded, step) {
            self.explain(device, &reason);
            self.complain(device, &packet, Refusal::NoRoute, step);
        }
    }

    fn deliver(&mut self, device: &Device, packet: Packet, step: usize) {
        let from = packet.from.into();
        let outcome = match packet.message() {
            Message::Request => {
                let reply = packet.reply(ttl_of(device));
                if let Err(reason) = self.send(device, reply, step) {
                    let reason = format!("reçoit le ping mais ne peut pas répondre : {reason}");
                    self.explain(device, &reason);
                }
                return;
            }
            Message::Data => return self.serve(device, &packet, step),
            Message::Reply => Outcome::Reply {
                from,
                ttl: packet.ttl,
            },
            Message::Unreachable => Outcome::Unreachable { from },
            Message::Expired => Outcome::Expired { from },
        };
        let is_origin = |probe: &Probe| probe.origin == device.id;
        if self.probe.as_ref().is_some_and(is_origin) && concerns(self.probe.as_ref(), &packet) {
            self.finish(outcome);
        }
    }

    fn switch(&mut self, device: &Device, end: End, frame: Frame, step: usize) {
        let Kind::Switch(switch) = &device.kind else {
            return;
        };
        // Les protocoles entre switchs, comme STP, ne vont pas plus loin.
        if self.blocked.contains(&end) || frame.to.is_switch_only() {
            return;
        }
        let port = &switch.ports[usize::from(end.port)];
        let name = device.kind.port_name(end.port);
        let vlan = match (port.trunk, frame.vlan) {
            (true, tag) => tag.unwrap_or(NATIVE_VLAN),
            (false, None) => port.vlan,
            (false, Some(tag)) => {
                let reason = format!("{name} n'est pas un trunk et refuse le VLAN {tag}");
                return self.explain(device, &reason);
            }
        };
        if !port.carries(vlan) {
            let reason = format!("le trunk {name} ne laisse pas passer le VLAN {vlan}");
            return self.explain(device, &reason);
        }
        if !switch.has_vlan(vlan) {
            return self.explain(device, &format!("le VLAN {vlan} n'y existe pas"));
        }
        let table = self.learned.macs.entry(device.id).or_default();
        table.insert((vlan, frame.from), end.port);
        // Ce qui s'adresse au switch lui-même.
        let own = End {
            port: OWN_PORT,
            ..end
        };
        let is_own = frame.to == Mac::of(own.device, own.port);
        let has_svi = switch.svis.iter().any(|svi| svi.vlan == vlan);
        if has_svi && (is_own || frame.to == Mac::BROADCAST) {
            let tagged = Frame {
                vlan: Some(vlan),
                ..frame.clone()
            };
            self.take(device, own, tagged, step);
            if is_own {
                return;
            }
        }
        self.forward(switch, end, vlan, frame, step);
    }

    /// Fait sortir une trame par les ports de ce VLAN, sauf celui d'où elle vient.
    fn forward(&mut self, switch: &Switch, end: End, vlan: u16, frame: Frame, step: usize) {
        let Some(device) = self.topology.device(end.device) else {
            return;
        };
        let table = self.learned.macs.entry(device.id).or_default();
        let known = table.get(&(vlan, frame.to)).copied();
        if known == Some(end.port) {
            return;
        }
        // Une question au switch a trouvé son destinataire.
        let mut sent = matches!(&frame.payload, Payload::Arp { target, .. }
            if self.is_own(device, *target));
        for (index, port) in (0..).zip(&switch.ports) {
            let out = End {
                device: device.id,
                port: index,
            };
            let chosen = known.is_none_or(|known| known == index);
            if index == end.port
                || !chosen
                || !port.carries(vlan)
                || self.blocked.contains(&out)
                || self.topology.peer(out).is_none()
            {
                continue;
            }
            sent = true;
            let frame = Frame {
                vlan: (port.trunk && vlan != NATIVE_VLAN).then_some(vlan),
                ..frame.clone()
            };
            self.emit(out, frame, step);
        }
        if !sent {
            let reason = format!("aucun autre port en service dans le VLAN {vlan}");
            self.explain(device, &reason);
        }
    }
}
