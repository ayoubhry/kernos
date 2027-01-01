//! Routage dynamique : ce que les routeurs s'apprennent entre eux par RIP, OSPF et
//! EIGRP.
//!
//! Les messages de ces protocoles ne circulent pas : les tables sont calculées
//! d'un coup, telles qu'elles seraient une fois les échanges terminés.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::address::{Address, Subnet};
use crate::topology::{End, Interface, Kind, NATIVE_VLAN, Router, Topology};

/// Au-delà, RIP considère le réseau comme injoignable.
const RIP_MAX: u32 = 15;
const RIP_DISTANCE: u8 = 120;
const OSPF_DISTANCE: u8 = 110;
const EIGRP_DISTANCE: u8 = 90;
const EIGRP_EXTERNAL_DISTANCE: u8 = 170;
/// Routeurs traversés au plus par une route EIGRP.
const EIGRP_MAX: usize = 100;
/// Débit, en kbit/s, et délai, en dizaines de microsecondes, d'un câble gigabit,
/// puis d'une loopback.
const GIGABIT: (u32, u32) = (1_000_000, 1);
const LOOPBACK: (u32, u32) = (8_000_000, 500);
/// Coût OSPF d'une route qui vient d'ailleurs.
const EXTERNAL_METRIC: u32 = 20;
const DEFAULT_METRIC: u32 = 1;
/// Zone par laquelle passent toutes les autres.
const BACKBONE: u32 = 0;

/// Réglages communs à ces protocoles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sharing {
    /// Noms des interfaces où ne rien annoncer.
    #[serde(default)]
    pub passive: Vec<String>,
    /// Annonce une route par défaut.
    #[serde(default)]
    pub default_route: bool,
    /// Annonce les routes ajoutées à la main.
    #[serde(default)]
    pub statics: bool,
    /// Annonce tous les réseaux reliés directement.
    #[serde(default)]
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rip {
    /// Sans version, la 1 est envoyée et les deux sont comprises.
    pub version: Option<u8>,
    /// Réseaux d'une classe entière : 10.0.0.0, 192.168.1.0…
    pub networks: Vec<Ipv4Addr>,
    /// Résume les sous-réseaux annoncés hors de leur classe.
    pub auto_summary: bool,
    #[serde(default)]
    pub sharing: Sharing,
}

impl Default for Rip {
    fn default() -> Self {
        Self {
            version: None,
            networks: Vec::new(),
            auto_summary: true,
            sharing: Sharing::default(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ospf {
    /// Numéro sans importance pour les voisins.
    pub process: u16,
    pub router_id: Option<Ipv4Addr>,
    #[serde(default)]
    pub networks: Vec<OspfNetwork>,
    #[serde(default)]
    pub sharing: Sharing,
}

/// Interfaces qui participent, désignées par leur adresse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OspfNetwork {
    pub range: Subnet,
    pub area: u32,
}

impl Ospf {
    fn area(&self, ip: Ipv4Addr) -> Option<u32> {
        let matching = self.networks.iter().filter(|n| n.range.contains(ip));
        // La plus précise l'emporte.
        matching
            .max_by_key(|network| network.range.prefix_len())
            .map(|network| network.area)
    }
}

/// Interfaces qui participent : celles des réseaux listés.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eigrp {
    /// Système autonome : le même chez tous les voisins.
    pub system: u16,
    pub router_id: Option<Ipv4Addr>,
    #[serde(default)]
    pub networks: Vec<Subnet>,
    #[serde(default)]
    pub sharing: Sharing,
}

/// Réseau de classe A, B ou C qui contient cette adresse.
pub fn classful(ip: Ipv4Addr) -> Subnet {
    Subnet::new(
        ip,
        match ip.octets()[0] {
            0..=127 => 8,
            128..=191 => 16,
            _ => 24,
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Connected,
    Static,
    Rip,
    Ospf,
    /// D'une autre zone.
    OspfArea,
    /// Venue d'ailleurs que d'OSPF.
    OspfExternal,
    Eigrp,
    EigrpExternal,
}

impl Source {
    /// Comme l'écrit « show ip route ».
    pub fn code(self) -> &'static str {
        match self {
            Self::Connected => "C",
            Self::Static => "S",
            Self::Rip => "R",
            Self::Ospf => "O",
            Self::OspfArea => "O IA",
            Self::OspfExternal => "O E2",
            Self::Eigrp => "D",
            Self::EigrpExternal => "D EX",
        }
    }
}

/// Route en service.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub to: Subnet,
    /// Absent pour un réseau relié directement.
    pub via: Option<Ipv4Addr>,
    pub source: Source,
    pub distance: u8,
    pub metric: u32,
    /// Nom de l'interface de sortie.
    pub interface: String,
}

/// Voisin OSPF ou EIGRP, vu d'un routeur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    pub id: Ipv4Addr,
    pub address: Ipv4Addr,
    /// Interface qui y mène.
    pub interface: String,
    /// Propre à OSPF.
    pub role: &'static str,
}

/// Interface en service, avec son adresse.
struct Port<'a> {
    router: u32,
    settings: &'a Router,
    interface: &'a Interface,
    address: Address,
}

impl Port<'_> {
    fn subnet(&self) -> Subnet {
        self.address.subnet()
    }

    fn speaks(&self, sharing: &Sharing) -> bool {
        !sharing.passive.contains(&self.interface.name())
    }

    /// RIP écoute ici.
    fn rip(&self) -> Option<&Rip> {
        let rip = self.settings.rip.as_ref()?;
        let network = classful(self.address.ip()).ip();
        rip.networks.contains(&network).then_some(rip)
    }

    fn area(&self) -> Option<u32> {
        self.settings.ospf.as_ref()?.area(self.address.ip())
    }

    fn cost(&self) -> u32 {
        // Cent mégabits et plus coûtent 1, comme chez Cisco.
        let usual = || (100_000 / self.bandwidth()).max(1);
        self.interface.ospf_cost.map_or_else(usual, u32::from)
    }

    fn usual(&self) -> (u32, u32) {
        match self.interface.loopback {
            Some(_) => LOOPBACK,
            None => GIGABIT,
        }
    }

    fn bandwidth(&self) -> u32 {
        self.interface.bandwidth.unwrap_or(self.usual().0).max(1)
    }

    /// Une loopback s'annonce par OSPF comme une seule adresse.
    fn ospf_subnet(&self) -> Subnet {
        match self.interface.loopback {
            Some(_) => Subnet::new(self.address.ip(), 32),
            None => self.subnet(),
        }
    }

    /// EIGRP participe ici.
    fn eigrp(&self) -> Option<&Eigrp> {
        let eigrp = self.settings.eigrp.as_ref()?;
        let mut networks = eigrp.networks.iter();
        let is_in = networks.any(|network| network.contains(self.address.ip()));
        is_in.then_some(eigrp)
    }

    fn weight(&self) -> Weight {
        Weight {
            slowness: 10_000_000 / self.bandwidth(),
            delay: self.interface.delay.unwrap_or(self.usual().1),
        }
    }

    /// Les deux routeurs se reconnaissent par EIGRP.
    fn is_eigrp_neighbor(&self, other: &Self) -> bool {
        let speaks = |port: &Self| {
            let eigrp = port.eigrp().filter(|eigrp| port.speaks(&eigrp.sharing));
            eigrp.map(|eigrp| eigrp.system)
        };
        speaks(self).is_some() && speaks(self) == speaks(other)
    }

    /// Les deux routeurs se reconnaissent par OSPF.
    fn is_ospf_neighbor(&self, other: &Self) -> bool {
        let speaks = |port: &Self| {
            let ospf = port.settings.ospf.as_ref();
            ospf.is_some_and(|ospf| port.speaks(&ospf.sharing))
        };
        self.area().is_some() && self.area() == other.area() && speaks(self) && speaks(other)
    }
}

/// Ce que pèse un chemin pour EIGRP : son câble le plus lent, et tous ses délais.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Weight {
    slowness: u32,
    delay: u32,
}

impl Weight {
    fn and(self, other: Self) -> Self {
        Self {
            slowness: self.slowness.max(other.slowness),
            delay: self.delay.saturating_add(other.delay),
        }
    }

    fn metric(self) -> u32 {
        let sum = self.slowness.saturating_add(self.delay);
        sum.saturating_mul(256)
    }
}

/// Route EIGRP : venue d'ailleurs ou non, métrique, routeur suivant et poids.
type EigrpRoute = (bool, u32, Ipv4Addr, Weight);

/// Routeurs du labo, et ce qui les relie sans autre routeur entre eux.
struct Map<'a> {
    /// Triées par routeur.
    ports: Vec<Port<'a>>,
    /// Rangs des interfaces qui s'entendent, dans les deux sens.
    links: Vec<(usize, usize)>,
}

/// Bouts d'un même réseau, hors switchs, avec le VLAN de la trame qui y arrive.
pub fn flood(
    topology: &Topology,
    blocked: &HashSet<End>,
    from: End,
    vlan: Option<u16>,
) -> HashSet<(End, Option<u16>)> {
    let mut found = HashSet::new();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::from_iter(topology.peer(from).map(|end| (end, vlan)));
    while let Some((end, tag)) = queue.pop_front() {
        if !seen.insert((end, tag)) {
            continue;
        }
        let Some(Kind::Switch(switch)) = topology.device(end.device).map(|d| &d.kind) else {
            found.insert((end, tag));
            continue;
        };
        let port = &switch.ports[usize::from(end.port)];
        let vlan = match (port.trunk, tag) {
            (true, tag) => tag.unwrap_or(NATIVE_VLAN),
            (false, None) => port.vlan,
            (false, Some(_)) => continue,
        };
        if blocked.contains(&end) || !port.carries(vlan) || !switch.has_vlan(vlan) {
            continue;
        }
        for (index, port) in (0..).zip(&switch.ports) {
            let out = End { port: index, ..end };
            if out != end
                && port.carries(vlan)
                && !blocked.contains(&out)
                && let Some(peer) = topology.peer(out)
            {
                let tag = (port.trunk && vlan != NATIVE_VLAN).then_some(vlan);
                queue.push_back((peer, tag));
            }
        }
    }
    found
}

impl<'a> Map<'a> {
    fn new(topology: &'a Topology, blocked: &HashSet<End>) -> Self {
        let mut ports = Vec::new();
        for device in &topology.devices {
            let Kind::Router(settings) = &device.kind else {
                continue;
            };
            for interface in &settings.interfaces {
                let is_ready = topology.is_ready(device.id, interface);
                if let Some(address) = interface.address.filter(|_| is_ready) {
                    ports.push(Port {
                        router: device.id,
                        settings,
                        interface,
                        address,
                    });
                }
            }
        }
        ports.sort_by_key(|port| port.router);
        // Seuls les routeurs qui parlent à d'autres demandent ce calcul.
        let is_dynamic = |port: &Port| {
            let Router {
                rip, ospf, eigrp, ..
            } = port.settings;
            rip.is_some() || ospf.is_some() || eigrp.is_some()
        };
        let end = |port: &Port| End {
            device: port.router,
            port: port.interface.port,
        };
        let heard: Vec<_> = ports
            .iter()
            .map(|port| match is_dynamic(port) {
                true => flood(topology, blocked, end(port), port.interface.vlan),
                false => HashSet::new(),
            })
            .collect();
        let hears =
            |a: usize, b: usize| heard[a].contains(&(end(&ports[b]), ports[b].interface.vlan));
        let mut links = Vec::new();
        for a in 0..ports.len() {
            for b in 0..ports.len() {
                let (near, far) = (&ports[a], &ports[b]);
                if near.router != far.router
                    && near.subnet() == far.subnet()
                    && hears(a, b)
                    && hears(b, a)
                {
                    links.push((a, b));
                }
            }
        }
        Self { ports, links }
    }

    fn routers(&self) -> BTreeSet<u32> {
        self.ports.iter().map(|port| port.router).collect()
    }

    fn ports_of(&self, router: u32) -> impl Iterator<Item = &Port<'a>> {
        self.ports.iter().filter(move |port| port.router == router)
    }

    /// Interface de ce routeur qui mène directement à `ip`.
    fn exit(&self, router: u32, ip: Ipv4Addr) -> Option<&Port<'a>> {
        self.ports_of(router)
            .filter(|port| port.subnet().contains(ip))
            .max_by_key(|port| port.subnet().prefix_len())
    }

    fn is_connected(&self, router: u32, to: Subnet) -> bool {
        self.ports_of(router).any(|port| port.subnet() == to)
    }

    /// Routes ajoutées à la main qui peuvent servir.
    fn statics(&self, router: u32) -> impl Iterator<Item = (Subnet, Ipv4Addr, u8)> {
        let settings = self.ports_of(router).next().map(|port| port.settings);
        let routes = settings.into_iter().flat_map(|settings| &settings.routes);
        routes
            .filter(move |route| self.exit(router, route.via).is_some())
            .map(|route| (route.to, route.via, route.distance.unwrap_or(1)))
    }

    /// Réseaux qu'un routeur annonce sans les avoir appris par ce protocole.
    fn shared(&self, router: u32, sharing: &Sharing) -> Vec<Subnet> {
        let mut shared = Vec::new();
        if sharing.statics {
            let statics = self.statics(router).map(|(to, ..)| to);
            // La route par défaut a son propre réglage.
            shared.extend(statics.filter(|to| !to.is_default()));
        }
        if sharing.connected {
            shared.extend(self.ports_of(router).map(Port::subnet));
        }
        shared
    }

    // --- RIP ---

    fn rip(&self) -> HashMap<u32, BTreeMap<Subnet, (u32, Ipv4Addr)>> {
        let mut own: HashMap<u32, BTreeSet<Subnet>> = HashMap::new();
        for port in &self.ports {
            if let Some(rip) = &port.settings.rip {
                let own = own.entry(port.router).or_default();
                own.extend(port.rip().map(|_| port.subnet()));
                own.extend(self.shared(port.router, &rip.sharing));
                own.extend(rip.sharing.default_route.then_some(Subnet::ANY));
            }
        }
        let mut tables: HashMap<u32, BTreeMap<Subnet, (u32, Ipv4Addr)>> = HashMap::new();
        // Chaque tour porte les routes un routeur plus loin.
        for _ in 0..RIP_MAX {
            let mut next: HashMap<u32, BTreeMap<Subnet, (u32, Ipv4Addr)>> = HashMap::new();
            for &(from, to) in &self.links {
                let (from, to) = (&self.ports[from], &self.ports[to]);
                let (Some(speaker), Some(listener)) = (from.rip(), to.rip()) else {
                    continue;
                };
                let version = speaker.version.unwrap_or(1);
                let is_understood = listener.version.is_none_or(|wanted| wanted == version);
                if !is_understood || !from.speaks(&speaker.sharing) {
                    continue;
                }
                let own = own.get(&from.router).into_iter().flatten();
                let learned = tables.get(&from.router).into_iter().flatten();
                let learned = learned
                    // Ne pas rendre à un réseau ce qu'il a appris à ce routeur.
                    .filter(|(_, (_, via))| !from.subnet().contains(*via))
                    .map(|(&network, &(metric, _))| (network, metric));
                for (network, metric) in own.map(|&network| (network, 0)).chain(learned) {
                    let Some(network) = announced(network, from, speaker) else {
                        continue;
                    };
                    let route = (metric + 1, from.address.ip());
                    if route.0 > RIP_MAX || self.is_connected(to.router, network) {
                        continue;
                    }
                    let table = next.entry(to.router).or_default();
                    let best = table.entry(network).or_insert(route);
                    *best = route.min(*best);
                }
            }
            if next == tables {
                break;
            }
            tables = next;
        }
        tables
    }

    // --- OSPF ---

    /// Chemins les plus courts dans une zone : coût, et premier routeur.
    fn paths(&self, area: u32, start: u32) -> BTreeMap<u32, Path> {
        let mut done = BTreeMap::new();
        let mut open = BTreeSet::from([(0, None, start)]);
        while let Some((cost, via, router)) = open.pop_first() {
            if done.contains_key(&router) {
                continue;
            }
            done.insert(router, (cost, via));
            for &(near, far) in &self.links {
                let (near, far) = (&self.ports[near], &self.ports[far]);
                if near.router == router && near.area() == Some(area) && near.is_ospf_neighbor(far)
                {
                    let via = via.or(Some(far.address.ip()));
                    open.insert((cost + near.cost(), via, far.router));
                }
            }
        }
        done
    }

    fn ospf(&self) -> HashMap<u32, BTreeMap<Subnet, (Source, u32, Ipv4Addr)>> {
        // Ce que chaque routeur sait de chacune de ses zones.
        let mut inside: BTreeMap<(u32, u32), Costs> = BTreeMap::new();
        let mut paths = BTreeMap::new();
        for port in &self.ports {
            if let Some(area) = port.area() {
                let key = (port.router, area);
                paths
                    .entry(key)
                    .or_insert_with(|| self.paths(area, port.router));
            }
        }
        for (&(router, area), paths) in &paths {
            let costs = inside.entry((router, area)).or_default();
            for (&other, &(cost, via)) in paths {
                keep(costs, Target::Router(other), (cost, via));
                for port in self.ports_of(other).filter(|p| p.area() == Some(area)) {
                    keep(
                        costs,
                        Target::Net(port.ospf_subnet()),
                        (cost + port.cost(), via),
                    );
                }
            }
        }
        // Les routeurs de la zone 0 apprennent les autres zones, puis les leur
        // répètent.
        let mut beyond: BTreeMap<u32, Costs> = BTreeMap::new();
        for is_backbone in [true, false] {
            let mut learned: BTreeMap<u32, Costs> = BTreeMap::new();
            for (&(router, area), paths) in &paths {
                let in_backbone = inside.contains_key(&(router, BACKBONE));
                if in_backbone != is_backbone || (is_backbone && area != BACKBONE) {
                    continue;
                }
                for (&border, &(cost, via)) in paths {
                    if border == router || !inside.contains_key(&(border, BACKBONE)) {
                        continue;
                    }
                    let others = inside.range((border, 0)..=(border, u32::MAX));
                    let others = others.filter(|((_, other), _)| *other != area);
                    let others = others.flat_map(|(_, costs)| costs);
                    let far = beyond.get(&border).filter(|_| !is_backbone);
                    for (&target, &(more, _)) in others.chain(far.into_iter().flatten()) {
                        let costs = learned.entry(router).or_default();
                        keep(costs, target, (cost + more, via));
                    }
                }
            }
            beyond.extend(learned);
        }

        let mut tables = HashMap::new();
        let members: BTreeSet<u32> = inside.keys().map(|(router, _)| *router).collect();
        for &router in &members {
            let mut best = Costs::new();
            let own = inside.range((router, 0)..=(router, u32::MAX));
            for (&target, &path) in own.flat_map(|(_, costs)| costs) {
                keep(&mut best, target, path);
            }
            let mut table: BTreeMap<Subnet, (Source, u32, Ipv4Addr)> = BTreeMap::new();
            let mut exits: BTreeMap<u32, (u32, Ipv4Addr)> = BTreeMap::new();
            let far = beyond.get(&router).into_iter().flatten();
            // Un chemin dans la zone l'emporte, même plus long.
            let far = far.filter(|(target, _)| !best.contains_key(target));
            let near = best.iter().map(|path| (Source::Ospf, path));
            for (source, (&target, &(cost, via))) in
                near.chain(far.map(|path| (Source::OspfArea, path)))
            {
                let Some(via) = via else { continue };
                match target {
                    Target::Net(network) => {
                        table.insert(network, (source, cost, via));
                    }
                    Target::Router(other) => {
                        exits.insert(other, (cost, via));
                    }
                }
            }
            // Routes venues d'ailleurs, par le routeur le plus proche.
            let mut external: BTreeMap<Subnet, (u32, u32, Ipv4Addr)> = BTreeMap::new();
            for (&other, &(cost, via)) in &exits {
                for (network, metric) in self.external(other) {
                    let path = (metric, cost, via);
                    let best = external.entry(network).or_insert(path);
                    *best = path.min(*best);
                }
            }
            for (network, (metric, _, via)) in external {
                let route = (Source::OspfExternal, metric, via);
                table.entry(network).or_insert(route);
            }
            table.retain(|&network, _| !self.is_connected(router, network));
            tables.insert(router, table);
        }
        tables
    }

    /// Ce que ce routeur fait entrer dans OSPF.
    fn external(&self, router: u32) -> Vec<(Subnet, u32)> {
        let settings = self.ports_of(router).next().map(|port| port.settings);
        let Some(ospf) = settings.and_then(|settings| settings.ospf.as_ref()) else {
            return Vec::new();
        };
        let shared = self.shared(router, &ospf.sharing).into_iter();
        let mut external: Vec<_> = shared.map(|to| (to, EXTERNAL_METRIC)).collect();
        // Sans route par défaut, il n'en annonce pas.
        let has_default = self.statics(router).any(|(to, ..)| to.is_default());
        if ospf.sharing.default_route && has_default {
            external.push((Subnet::ANY, DEFAULT_METRIC));
        }
        external
    }

    fn router_id(&self, router: u32, chosen: impl Fn(&Router) -> Option<Ipv4Addr>) -> Ipv4Addr {
        let chosen = self.ports_of(router).find_map(|port| chosen(port.settings));
        // La plus haute adresse, de préférence d'une loopback.
        let rank = |port: &Port| (port.interface.loopback.is_some(), port.address.ip());
        let highest = self.ports_of(router).map(rank).max().map(|(_, ip)| ip);
        chosen.or(highest).unwrap_or(Ipv4Addr::UNSPECIFIED)
    }

    // --- EIGRP ---

    fn eigrp(&self) -> HashMap<u32, BTreeMap<Subnet, EigrpRoute>> {
        let mut own: HashMap<u32, BTreeMap<Subnet, (bool, Weight)>> = HashMap::new();
        for port in &self.ports {
            let Some(eigrp) = &port.settings.eigrp else {
                continue;
            };
            let own = own.entry(port.router).or_default();
            let Sharing {
                connected, statics, ..
            } = eigrp.sharing;
            if port.eigrp().is_some() {
                own.insert(port.subnet(), (false, port.weight()));
            } else if connected {
                own.insert(port.subnet(), (true, port.weight()));
            }
            if statics {
                // La route par défaut en fait partie, contrairement à OSPF.
                for (to, via, _) in self.statics(port.router) {
                    if port.subnet().contains(via) {
                        own.entry(to).or_insert((true, port.weight()));
                    }
                }
            }
        }
        let mut tables: HashMap<u32, BTreeMap<Subnet, EigrpRoute>> = HashMap::new();
        // Chaque tour porte les routes un routeur plus loin.
        for _ in 0..EIGRP_MAX {
            let mut next: HashMap<u32, BTreeMap<Subnet, EigrpRoute>> = HashMap::new();
            for &(from, to) in &self.links {
                let (from, to) = (&self.ports[from], &self.ports[to]);
                if !from.is_eigrp_neighbor(to) {
                    continue;
                }
                let own = own.get(&from.router).into_iter().flatten();
                let own = own.map(|(&network, &(external, weight))| (network, external, weight));
                let learned = tables.get(&from.router).into_iter().flatten();
                let learned = learned
                    // Ne pas rendre à un réseau ce qu'il a appris à ce routeur.
                    .filter(|(_, (_, _, via, _))| !from.subnet().contains(*via))
                    .map(|(&network, &(external, .., weight))| (network, external, weight));
                for (network, external, weight) in own.chain(learned) {
                    if network == from.subnet() || self.is_connected(to.router, network) {
                        continue;
                    }
                    let weight = weight.and(to.weight());
                    let route = (external, weight.metric(), from.address.ip(), weight);
                    let table = next.entry(to.router).or_default();
                    let best = table.entry(network).or_insert(route);
                    *best = route.min(*best);
                }
            }
            if next == tables {
                break;
            }
            tables = next;
        }
        tables
    }
}

/// Coût d'un chemin et premier routeur, absent vers soi-même.
type Path = (u32, Option<Ipv4Addr>);
type Costs = BTreeMap<Target, Path>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Net(Subnet),
    Router(u32),
}

/// Garde le chemin le plus court.
fn keep(costs: &mut Costs, target: Target, path: Path) {
    let best = costs.entry(target).or_insert(path);
    *best = path.min(*best);
}

/// Ce que RIP annonce de `network` par cette interface.
fn announced(network: Subnet, port: &Port, rip: &Rip) -> Option<Subnet> {
    let is_first = rip.version != Some(2);
    let class = classful(network.ip());
    if network == port.subnet() {
        return None;
    }
    if network.is_default() || network.prefix_len() <= class.prefix_len() {
        return Some(network);
    }
    if class != classful(port.address.ip()) {
        return Some(match is_first || rip.auto_summary {
            true => class,
            false => network,
        });
    }
    // La version 1 ne transmet pas le masque : il doit être le même.
    let is_same_mask = network.prefix_len() == port.subnet().prefix_len();
    (!is_first || is_same_mask).then_some(network)
}

pub type Tables = HashMap<u32, Vec<Known>>;

/// Routes en service sur chaque routeur, de la plus précise à la moins précise.
pub fn tables(topology: &Topology, blocked: &HashSet<End>) -> Tables {
    let map = Map::new(topology, blocked);
    let (mut rip, mut ospf, mut eigrp) = (map.rip(), map.ospf(), map.eigrp());
    let mut tables = HashMap::new();
    for router in map.routers() {
        let statics = map.statics(router);
        let mut routes: Vec<_> = statics
            .map(|(to, via, distance)| (to, via, Source::Static, distance, 0))
            .collect();
        let learned = rip.remove(&router).unwrap_or_default();
        routes.extend(
            learned
                .into_iter()
                .map(|(to, (metric, via))| (to, via, Source::Rip, RIP_DISTANCE, metric)),
        );
        let learned = ospf.remove(&router).unwrap_or_default();
        routes.extend(
            learned
                .into_iter()
                .map(|(to, (source, metric, via))| (to, via, source, OSPF_DISTANCE, metric)),
        );
        let learned = eigrp.remove(&router).unwrap_or_default();
        routes.extend(learned.into_iter().map(|(to, (external, metric, via, _))| {
            let (source, distance) = match external {
                false => (Source::Eigrp, EIGRP_DISTANCE),
                true => (Source::EigrpExternal, EIGRP_EXTERNAL_DISTANCE),
            };
            (to, via, source, distance, metric)
        }));
        let mut known: Vec<_> = map
            .ports_of(router)
            .map(|port| Known {
                to: port.subnet(),
                via: None,
                source: Source::Connected,
                distance: 0,
                metric: 0,
                interface: port.interface.name(),
            })
            .collect();
        known.extend(routes.into_iter().filter_map(|route| {
            let (to, via, source, distance, metric) = route;
            Some(Known {
                to,
                via: Some(via),
                source,
                distance,
                metric,
                interface: map.exit(router, via)?.interface.name(),
            })
        }));
        // Pour un même réseau, seule la meilleure sert ; à égalité, la première.
        known.sort_by_key(|k| {
            (
                std::cmp::Reverse(k.to.prefix_len()),
                k.to,
                k.distance,
                k.metric,
            )
        });
        known.dedup_by_key(|known| known.to);
        tables.insert(router, known);
    }
    tables
}

/// Routeurs avec lesquels celui-ci échange par OSPF.
pub fn neighbors(topology: &Topology, blocked: &HashSet<End>, router: u32) -> Vec<Neighbor> {
    let map = Map::new(topology, blocked);
    let id_of = |router| {
        let chosen = |settings: &Router| settings.ospf.as_ref().and_then(|ospf| ospf.router_id);
        map.router_id(router, chosen)
    };
    let mut found = Vec::new();
    for (place, port) in map.ports.iter().enumerate() {
        if port.router != router {
            continue;
        }
        let links = map.links.iter().filter(|(near, _)| *near == place);
        let near: Vec<_> = links
            .map(|&(_, far)| &map.ports[far])
            .filter(|far| port.is_ospf_neighbor(far))
            .collect();
        // Le plus grand identifiant parle pour tout le réseau.
        let mut ids: Vec<_> = near.iter().map(|far| id_of(far.router)).collect();
        ids.push(id_of(router));
        ids.sort_unstable_by(|a, b| b.cmp(a));
        for far in near {
            let id = id_of(far.router);
            let is_ordinary = |id| ids.iter().position(|other| *other == id) > Some(1);
            found.push(Neighbor {
                id,
                address: far.address.ip(),
                interface: port.interface.name(),
                role: match ids.iter().position(|other| *other == id) {
                    Some(0) => "FULL/DR",
                    Some(1) => "FULL/BDR",
                    _ if is_ordinary(id_of(router)) => "2WAY/DROTHER",
                    _ => "FULL/DROTHER",
                },
            });
        }
    }
    found
}

/// Routeurs avec lesquels celui-ci échange par EIGRP.
pub fn eigrp_neighbors(topology: &Topology, blocked: &HashSet<End>, router: u32) -> Vec<Neighbor> {
    let map = Map::new(topology, blocked);
    let links = map.links.iter();
    let links = links.map(|&(near, far)| (&map.ports[near], &map.ports[far]));
    links
        .filter(|(near, far)| near.router == router && near.is_eigrp_neighbor(far))
        .map(|(near, far)| Neighbor {
            id: map.router_id(far.router, |settings| settings.eigrp.as_ref()?.router_id),
            address: far.address.ip(),
            interface: near.interface.name(),
            role: "",
        })
        .collect()
}
