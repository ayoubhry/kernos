//! Appareils, réglages et câbles d'un labo : tout ce qui s'enregistre.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::address::{Address, Address6, Mac, Subnet, Subnet6};
use crate::filter::{Acl, Rule};
use crate::routing::{Eigrp, Ospf, Rip};

const SWITCH_PORTS: u8 = 8;
const ROUTER_PORTS: u8 = 4;
/// VLAN de départ de tous les ports, et des trames sans étiquette d'un trunk.
pub const NATIVE_VLAN: u16 = 1;
/// Port fictif des interfaces loopback : aucun câble ne peut y être.
const LOOPBACK_PORT: u8 = 0xFF;
/// Port fictif par lequel un switch parle en son nom.
pub const OWN_PORT: u8 = 0xFE;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Topology {
    #[serde(default)]
    pub devices: Vec<Device>,
    #[serde(default)]
    pub links: Vec<Link>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: u32,
    pub name: String,
    /// Place du centre sur le plan.
    pub x: f32,
    pub y: f32,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
// Un labo a trop peu d'appareils pour que leur taille compte.
#[expect(clippy::large_enum_variant)]
pub enum Kind {
    Pc(Pc),
    Switch(Switch),
    Router(Router),
    Server(Server),
    Vm(Vm),
}

/// Vraie VM : son adresse se règle chez elle.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Vm {
    /// Carte réseau qui la représente ici.
    pub card: Option<Mac>,
}

/// Réglages de la carte d'un PC ou d'un serveur.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pc {
    /// Réglages demandés à un serveur DHCP ; les autres champs sont alors vides.
    #[serde(default)]
    pub auto: bool,
    pub address: Option<Address>,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Option<Ipv4Addr>,
    /// Sans adresse IPv6, elle se complète avec le réseau qu'annonce un routeur.
    pub address6: Option<Address6>,
    pub gateway6: Option<Ipv6Addr>,
}

/// Un service sans contenu n'écoute pas.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Server {
    #[serde(default)]
    pub card: Pc,
    /// Texte de sa page web.
    pub page: Option<String>,
    #[serde(default)]
    pub names: Vec<Record>,
    #[serde(default)]
    pub dhcp: DhcpServer,
}

/// Nom que connaît un serveur DNS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    pub ip: Ipv4Addr,
}

/// Réglages du DHCP d'un routeur ou d'un serveur.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DhcpServer {
    #[serde(default)]
    pub pools: Vec<Pool>,
    /// Adresses à ne jamais donner.
    #[serde(default)]
    pub excluded: Vec<Range>,
}

/// Adresses à donner sur un réseau.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pool {
    pub name: String,
    pub network: Option<Subnet>,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Option<Ipv4Addr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub first: Ipv4Addr,
    pub last: Ipv4Addr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Switch {
    pub ports: Vec<SwitchPort>,
    /// Triés par numéro.
    pub vlans: Vec<Vlan>,
    /// Ses propres adresses, pour l'administrer. Triées par VLAN.
    #[serde(default)]
    pub svis: Vec<Svi>,
    pub gateway: Option<Ipv4Addr>,
}

/// Interface d'un switch dans un VLAN.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Svi {
    pub vlan: u16,
    pub address: Option<Address>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwitchPort {
    pub enabled: bool,
    pub trunk: bool,
    /// VLAN du port quand ce n'est pas un trunk.
    pub vlan: u16,
    /// VLAN que laisse passer le trunk ; tous si absent.
    pub allowed: Option<Vec<u16>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortMode {
    Access(u16),
    Trunk,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vlan {
    pub id: u16,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Router {
    /// Un par port, dans l'ordre, puis les sous-interfaces.
    pub interfaces: Vec<Interface>,
    #[serde(default)]
    pub routes: Vec<Route>,
    /// Transmet l'IPv6, et l'annonce aux appareils voisins.
    #[serde(default)]
    pub unicast6: bool,
    #[serde(default)]
    pub routes6: Vec<Route6>,
    #[serde(default)]
    pub dhcp: DhcpServer,
    #[serde(default)]
    pub acls: Vec<Acl>,
    pub rip: Option<Rip>,
    pub ospf: Option<Ospf>,
    pub eigrp: Option<Eigrp>,
    #[serde(default)]
    pub nat: Nat,
}

/// Réglages de la traduction d'adresses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Nat {
    #[serde(default)]
    pub pools: Vec<NatPool>,
    #[serde(default)]
    pub rules: Vec<NatRule>,
    #[serde(default)]
    pub statics: Vec<NatStatic>,
}

/// Adresses publiques à donner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NatPool {
    pub name: String,
    pub mask: Ipv4Addr,
    pub range: Range,
}

/// Traduit les adresses que choisit une liste.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NatRule {
    pub list: String,
    /// Plusieurs appareils partagent une adresse.
    pub overload: bool,
    pub to: NatTarget,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NatTarget {
    /// Adresse de l'interface de ce nom.
    Interface(String),
    Pool(String),
}

/// Adresse publique toujours donnée au même appareil.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NatStatic {
    pub local: Ipv4Addr,
    pub global: Ipv4Addr,
    /// Un seul port est alors redirigé.
    pub ports: Option<NatPorts>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NatPorts {
    pub tcp: bool,
    pub local: u16,
    pub global: u16,
}

impl NatPorts {
    pub fn protocol(self) -> &'static str {
        match self.tcp {
            true => "tcp",
            false => "udp",
        }
    }
}

/// Côté d'une interface pour la traduction d'adresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NatSide {
    Inside,
    Outside,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Interface {
    pub port: u8,
    /// Numéro de l'interface loopback : elle n'a pas de câble et marche toujours.
    pub loopback: Option<u16>,
    /// Numéro de la sous-interface.
    pub sub: Option<u16>,
    /// VLAN de la sous-interface.
    pub vlan: Option<u16>,
    pub address: Option<Address>,
    pub enabled: bool,
    /// Serveur DHCP à qui transmettre les demandes reçues ici.
    pub helper: Option<Ipv4Addr>,
    /// Listes qui filtrent ce qui entre et ce qui sort par ici.
    pub acl_in: Option<String>,
    pub acl_out: Option<String>,
    pub nat: Option<NatSide>,
    /// Coût pour OSPF, à la place de celui d'un câble gigabit.
    pub ospf_cost: Option<u16>,
    /// Débit annoncé, en kbit/s, et délai, en dizaines de microsecondes : ils
    /// servent au choix des routes et ne ralentissent rien.
    pub bandwidth: Option<u32>,
    pub delay: Option<u32>,
    #[serde(default)]
    pub addresses6: Vec<Address6>,
    /// Adresse de lien local choisie à la main.
    pub local6: Option<Ipv6Addr>,
    /// Parle IPv6 même sans adresse globale.
    #[serde(default)]
    pub enabled6: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub to: Subnet,
    pub via: Ipv4Addr,
    /// Distance administrative, si ce n'est pas 1 : la plus petite l'emporte.
    pub distance: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Route6 {
    pub to: Subnet6,
    pub via: Ipv6Addr,
    /// Nom de l'interface de sortie, qu'une adresse de lien local ne dit pas.
    pub interface: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct End {
    pub device: u32,
    pub port: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub a: End,
    pub b: End,
}

impl Link {
    /// L'autre bout, vu de cet appareil.
    pub fn other(&self, end: End) -> Option<End> {
        match end {
            end if end == self.a => Some(self.b),
            end if end == self.b => Some(self.a),
            _ => None,
        }
    }

    pub fn touches(&self, device: u32) -> bool {
        self.a.device == device || self.b.device == device
    }
}

impl Kind {
    pub fn pc() -> Self {
        Self::Pc(Pc::default())
    }

    pub fn server() -> Self {
        Self::Server(Server::default())
    }

    pub fn vm() -> Self {
        Self::Vm(Vm::default())
    }

    pub fn switch() -> Self {
        let port = SwitchPort {
            enabled: true,
            trunk: false,
            vlan: NATIVE_VLAN,
            allowed: None,
        };
        Self::Switch(Switch {
            ports: vec![port; SWITCH_PORTS.into()],
            vlans: vec![Vlan {
                id: NATIVE_VLAN,
                name: "default".into(),
            }],
            svis: Vec::new(),
            gateway: None,
        })
    }

    /// Ses interfaces sont éteintes au départ, comme sur un vrai routeur.
    pub fn router() -> Self {
        let interface = |port| Interface {
            port,
            ..Interface::default()
        };
        Self::Router(Router {
            interfaces: (0..ROUTER_PORTS).map(interface).collect(),
            routes: Vec::new(),
            unicast6: false,
            routes6: Vec::new(),
            dhcp: DhcpServer::default(),
            acls: Vec::new(),
            rip: None,
            ospf: None,
            eigrp: None,
            nat: Nat::default(),
        })
    }

    pub fn ports(&self) -> u8 {
        match self {
            Self::Pc(_) | Self::Server(_) | Self::Vm(_) => 1,
            Self::Switch(switch) => switch.ports.len() as u8,
            Self::Router(_) => ROUTER_PORTS,
        }
    }

    pub fn port_name(&self, port: u8) -> String {
        match self {
            Self::Pc(_) | Self::Server(_) | Self::Vm(_) => "Carte".into(),
            Self::Switch(_) => format!("Fa0/{}", port + 1),
            Self::Router(_) => format!("G0/{port}"),
        }
    }

    fn base_name(&self) -> &'static str {
        match self {
            Self::Pc(_) => "PC",
            Self::Switch(_) => "Switch",
            Self::Router(_) => "Routeur",
            Self::Server(_) => "Serveur",
            Self::Vm(_) => "VM",
        }
    }

    /// Carte d'un PC ou d'un serveur.
    pub fn card(&self) -> Option<&Pc> {
        match self {
            Self::Pc(card) | Self::Server(Server { card, .. }) => Some(card),
            _ => None,
        }
    }

    pub fn card_mut(&mut self) -> Option<&mut Pc> {
        match self {
            Self::Pc(card) | Self::Server(Server { card, .. }) => Some(card),
            _ => None,
        }
    }

    pub fn dhcp(&self) -> Option<&DhcpServer> {
        match self {
            Self::Router(Router { dhcp, .. }) | Self::Server(Server { dhcp, .. }) => Some(dhcp),
            _ => None,
        }
    }

    fn is_port_enabled(&self, port: u8) -> bool {
        let port = usize::from(port);
        match self {
            Self::Pc(_) | Self::Server(_) | Self::Vm(_) => true,
            Self::Switch(switch) => switch.ports.get(port).is_some_and(|p| p.enabled),
            Self::Router(router) => router.interfaces.get(port).is_some_and(|i| i.enabled),
        }
    }
}

impl SwitchPort {
    pub fn mode(&self) -> PortMode {
        match self.trunk {
            true => PortMode::Trunk,
            false => PortMode::Access(self.vlan),
        }
    }

    pub fn set_mode(&mut self, mode: PortMode) {
        self.trunk = mode == PortMode::Trunk;
        if let PortMode::Access(vlan) = mode {
            self.vlan = vlan;
        }
    }

    pub fn carries(&self, vlan: u16) -> bool {
        match self.trunk {
            true => self.allowed.as_ref().is_none_or(|a| a.contains(&vlan)),
            false => self.vlan == vlan,
        }
    }
}

impl Switch {
    pub fn has_vlan(&self, id: u16) -> bool {
        self.vlans.iter().any(|vlan| vlan.id == id)
    }

    /// Crée le VLAN s'il manque.
    pub fn add_vlan(&mut self, id: u16) -> Result<(), String> {
        if !(1..=4094).contains(&id) {
            return Err("un VLAN a un numéro de 1 à 4094".into());
        }
        if let Err(place) = self.vlans.binary_search_by_key(&id, |vlan| vlan.id) {
            let name = format!("VLAN{id:04}");
            self.vlans.insert(place, Vlan { id, name });
        }
        Ok(())
    }

    /// Les ports de ce VLAN n'ont plus de réseau jusqu'à leur nouveau réglage.
    pub fn remove_vlan(&mut self, id: u16) -> Result<(), String> {
        if id == NATIVE_VLAN {
            return Err("le VLAN 1 ne se supprime pas".into());
        }
        self.vlans.retain(|vlan| vlan.id != id);
        Ok(())
    }

    /// Interface du switch dans ce VLAN, créée si elle manque. Celle du VLAN 1 est
    /// éteinte au départ, comme sur un vrai switch.
    pub fn open_svi(&mut self, vlan: u16) -> &mut Svi {
        let place = self.svis.binary_search_by_key(&vlan, |svi| svi.vlan);
        let place = place.unwrap_or_else(|place| {
            let svi = Svi {
                vlan,
                address: None,
                enabled: vlan != NATIVE_VLAN,
            };
            self.svis.insert(place, svi);
            place
        });
        &mut self.svis[place]
    }

    /// Refuse deux interfaces sur un même réseau.
    pub fn set_address(&mut self, vlan: u16, address: Address) -> Result<(), String> {
        for svi in self.svis.iter().filter(|svi| svi.vlan != vlan) {
            let used = svi.address.map(Address::subnet);
            if used.is_some_and(|used| used.overlaps(address.subnet())) {
                let (subnet, vlan) = (address.subnet(), svi.vlan);
                return Err(format!("{subnet} chevauche le réseau du VLAN {vlan}"));
            }
        }
        self.open_svi(vlan).address = Some(address);
        Ok(())
    }
}

impl Interface {
    pub fn loopback(number: u16) -> Self {
        Self {
            port: LOOPBACK_PORT,
            loopback: Some(number),
            enabled: true,
            ..Self::default()
        }
    }

    pub fn name(&self) -> String {
        match (self.loopback, self.sub) {
            (Some(number), _) => format!("Lo{number}"),
            (None, Some(sub)) => format!("G0/{}.{sub}", self.port),
            (None, None) => format!("G0/{}", self.port),
        }
    }

    pub fn speaks6(&self) -> bool {
        self.enabled6 || self.local6.is_some() || !self.addresses6.is_empty()
    }

    /// Adresse de lien local, choisie ou tirée de sa MAC.
    pub fn local_address(&self, device: u32) -> Ipv6Addr {
        let usual = || Mac::of(device, self.port).local_address();
        self.local6.unwrap_or_else(usual)
    }

    /// Lit une adresse pour cette interface : un /32 n'a de sens que sur une loopback.
    pub fn parse_address(&self, text: &str) -> Result<Address, String> {
        match self.loopback {
            Some(_) => Address::loopback(text),
            None => text.parse(),
        }
    }
}

impl Router {
    /// Place de cette interface loopback, créée si elle manque.
    pub fn open_loopback(&mut self, number: u16) -> usize {
        let same = |i: &Interface| i.loopback == Some(number);
        self.interfaces.iter().position(same).unwrap_or_else(|| {
            self.interfaces.push(Interface::loopback(number));
            self.interfaces.len() - 1
        })
    }

    /// Refuse deux interfaces sur un même réseau : le routeur ne saurait choisir.
    pub fn set_address(&mut self, index: usize, address: Address) -> Result<(), String> {
        for (other, interface) in self.interfaces.iter().enumerate() {
            if let Some(used) = interface.address.filter(|_| other != index)
                && used.subnet().overlaps(address.subnet())
            {
                let (subnet, name) = (address.subnet(), interface.name());
                return Err(format!("{subnet} chevauche le réseau de {name}"));
            }
        }
        self.interfaces[index].address = Some(address);
        Ok(())
    }

    /// Refuse deux interfaces sur un même réseau.
    pub fn add_address6(&mut self, index: usize, address: Address6) -> Result<(), String> {
        for (other, interface) in self.interfaces.iter().enumerate() {
            let mut used = interface.addresses6.iter().map(|used| used.subnet());
            if other != index
                && let Some(subnet) = used.find(|used| *used == address.subnet())
            {
                let name = interface.name();
                return Err(format!("{subnet} est déjà le réseau de {name}"));
            }
        }
        let addresses = &mut self.interfaces[index].addresses6;
        if !addresses.contains(&address) {
            addresses.push(address);
        }
        Ok(())
    }

    /// Une adresse de lien local ne suffit pas à dire par où passer.
    pub fn add_route6(&mut self, route: Route6) -> Result<(), String> {
        if route.via.is_unicast_link_local() && route.interface.is_none() {
            return Err(format!(
                "{} est de lien local : donnez aussi l'interface de sortie, comme G0/1",
                route.via
            ));
        }
        self.routes6.retain(|known| *known != route);
        self.routes6.push(route);
        Ok(())
    }

    pub fn add_route(&mut self, route: Route) {
        self.routes
            .retain(|known| (known.to, known.via) != (route.to, route.via));
        self.routes.push(route);
    }

    pub fn acl(&self, name: &str) -> Option<&Acl> {
        self.acls.iter().find(|acl| acl.name == name)
    }

    /// Liste de ce nom, créée si elle manque.
    pub fn open_acl(&mut self, name: &str, extended: bool) -> Result<&mut Acl, String> {
        let place = match self.acls.iter().position(|acl| acl.name == name) {
            Some(place) if self.acls[place].extended != extended => {
                return Err(format!("La liste {name} existe déjà, d'un autre genre"));
            }
            Some(place) => place,
            None => {
                self.acls.push(Acl::new(name, extended));
                self.acls.len() - 1
            }
        };
        Ok(&mut self.acls[place])
    }

    pub fn add_rule(&mut self, name: &str, extended: bool, rule: Rule) -> Result<(), String> {
        self.open_acl(name, extended)?.add(rule)
    }
}

impl DhcpServer {
    pub fn pool_mut(&mut self, name: &str) -> Option<&mut Pool> {
        self.pools.iter_mut().find(|pool| pool.name == name)
    }

    /// Plage qui donne cette adresse, ou qui sert son réseau.
    pub fn pool_of(&self, ip: Ipv4Addr) -> Option<(&Pool, Subnet)> {
        self.pools.iter().find_map(|pool| {
            let network = pool.network.filter(|network| network.contains(ip))?;
            Some((pool, network))
        })
    }

    pub fn is_excluded(&self, ip: Ipv4Addr) -> bool {
        self.excluded.iter().any(|range| range.contains(ip))
    }

    pub fn exclude(&mut self, range: Range) {
        if !self.excluded.contains(&range) {
            self.excluded.push(range);
        }
    }
}

impl Range {
    pub fn contains(self, ip: Ipv4Addr) -> bool {
        (self.first..=self.last).contains(&ip)
    }

    pub fn addresses(self) -> impl Iterator<Item = Ipv4Addr> {
        (self.first.to_bits()..=self.last.to_bits()).map(Ipv4Addr::from_bits)
    }
}

impl FromStr for Range {
    type Err = String;

    /// Lit « 192.168.1.1 » ou « 192.168.1.1 - 192.168.1.9 ».
    fn from_str(text: &str) -> Result<Self, String> {
        let (first, last) = text.split_once('-').unwrap_or((text, text));
        let parse = |text: &str| {
            let text = text.trim();
            text.parse()
                .map_err(|_| format!("« {text} » n'est pas une adresse IP"))
        };
        let (first, last) = (parse(first)?, parse(last)?);
        match first <= last {
            true => Ok(Self { first, last }),
            false => Err("La première adresse doit être la plus petite".into()),
        }
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.first == self.last {
            true => write!(f, "{}", self.first),
            false => write!(f, "{} - {}", self.first, self.last),
        }
    }
}

impl Device {
    /// Adresses réglées à la main : celles qu'a données un DHCP sont dans le labo.
    pub fn addresses(&self) -> Vec<Address> {
        match &self.kind {
            Kind::Pc(card) | Kind::Server(Server { card, .. }) => {
                card.address.into_iter().collect()
            }
            Kind::Vm(_) => Vec::new(),
            Kind::Switch(switch) => switch.svis.iter().filter_map(|svi| svi.address).collect(),
            Kind::Router(router) => router.interfaces.iter().filter_map(|i| i.address).collect(),
        }
    }
}

impl Topology {
    pub fn device(&self, id: u32) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == id)
    }

    /// Appareil qui représente la VM dont voici la carte.
    pub fn vm_device(&self, vm: Mac) -> Option<u32> {
        let is_it = |d: &&Device| matches!(&d.kind, Kind::Vm(found) if found.card == Some(vm));
        self.devices.iter().find(is_it).map(|device| device.id)
    }

    /// Cartes des VM posées dans ce labo.
    pub fn vm_cards(&self) -> impl Iterator<Item = Mac> {
        self.devices.iter().filter_map(|device| match &device.kind {
            Kind::Vm(vm) => vm.card,
            _ => None,
        })
    }

    /// Vrai si seuls les noms et les places changent.
    pub fn same_network(&self, other: &Self) -> bool {
        let same = |(a, b): (&Device, &Device)| a.id == b.id && a.kind == b.kind;
        self.links == other.links
            && self.devices.len() == other.devices.len()
            && self.devices.iter().zip(&other.devices).all(same)
    }

    pub fn device_mut(&mut self, id: u32) -> Option<&mut Device> {
        self.devices.iter_mut().find(|device| device.id == id)
    }

    pub fn add(&mut self, kind: Kind, x: f32, y: f32) -> u32 {
        let id = self.devices.iter().map(|d| d.id).max().unwrap_or(0) + 1;
        let base = kind.base_name();
        let name = (1..)
            .map(|n| format!("{base}{n}"))
            .find(|name| self.devices.iter().all(|d| d.name != *name))
            .unwrap_or_default();
        self.devices.push(Device {
            id,
            name,
            x,
            y,
            kind,
        });
        id
    }

    pub fn remove(&mut self, id: u32) {
        self.devices.retain(|device| device.id != id);
        self.links.retain(|link| !link.touches(id));
    }

    pub fn link_at(&self, end: End) -> Option<&Link> {
        self.links.iter().find(|link| link.other(end).is_some())
    }

    /// Ports sans câble.
    pub fn free_ports(&self, id: u32) -> Vec<u8> {
        let ports = self.device(id).map_or(0, |device| device.kind.ports());
        (0..ports)
            .filter(|&port| self.link_at(End { device: id, port }).is_none())
            .collect()
    }

    /// Relie deux appareils par leur premier port libre.
    pub fn connect(&mut self, a: u32, b: u32) -> Result<(), String> {
        if a == b {
            return Err("un câble relie deux appareils différents".into());
        }
        let end = |id| {
            let port = self.free_ports(id).first().copied();
            let name = || self.device(id).map_or("", |d| d.name.as_str());
            port.map(|port| End { device: id, port })
                .ok_or_else(|| format!("{} n'a plus de port libre", name()))
        };
        let link = Link {
            a: end(a)?,
            b: end(b)?,
        };
        self.links.push(link);
        Ok(())
    }

    /// Un câble ne marche que si ses deux ports sont allumés.
    pub fn is_up(&self, link: &Link) -> bool {
        [link.a, link.b].into_iter().all(|end| {
            self.device(end.device)
                .is_some_and(|device| device.kind.is_port_enabled(end.port))
        })
    }

    /// Bout opposé, si le câble marche.
    pub fn peer(&self, end: End) -> Option<End> {
        let link = self.link_at(end)?;
        link.other(end).filter(|_| self.is_up(link))
    }

    /// Vrai si cette interface d'un routeur peut servir.
    pub fn is_ready(&self, device: u32, interface: &Interface) -> bool {
        let port = interface.port;
        // Sans VLAN, une sous-interface ne reçoit rien.
        let is_set = interface.sub.is_none() || interface.vlan.is_some();
        let is_linked =
            || interface.loopback.is_some() || self.peer(End { device, port }).is_some();
        interface.enabled && is_set && is_linked()
    }

    /// Vrai si cette interface d'un switch peut servir : il faut un port en service
    /// dans son VLAN.
    pub fn is_svi_ready(&self, device: u32, switch: &Switch, svi: &Svi) -> bool {
        let is_live = |(port, settings): (u8, &SwitchPort)| {
            settings.carries(svi.vlan) && self.peer(End { device, port }).is_some()
        };
        let mut ports = (0..).zip(&switch.ports);
        svi.enabled && switch.has_vlan(svi.vlan) && ports.any(is_live)
    }

    /// Ports coupés pour casser les boucles entre switchs, comme le fait STP : un
    /// seul arbre pour tous les VLAN, dont la racine est le plus ancien switch.
    pub fn blocked_ports(&self) -> HashSet<End> {
        let is_switch =
            |id| matches!(self.device(id), Some(d) if matches!(d.kind, Kind::Switch(_)));
        let links: Vec<_> = self
            .links
            .iter()
            .filter(|l| is_switch(l.a.device) && is_switch(l.b.device) && self.is_up(l))
            .collect();
        // Distance à la racine et port qui y mène.
        let mut tree: BTreeMap<u32, (u32, Option<End>)> = BTreeMap::new();
        let mut switches: Vec<_> = self.devices.iter().map(|d| d.id).collect();
        switches.retain(|&id| is_switch(id));
        switches.sort_unstable();
        for root in switches {
            if tree.contains_key(&root) {
                continue;
            }
            tree.insert(root, (0, None));
            let mut queue = VecDeque::from([root]);
            while let Some(id) = queue.pop_front() {
                let distance = tree[&id].0;
                let mut next: Vec<_> = links
                    .iter()
                    .filter_map(|link| match id {
                        id if id == link.a.device => Some((link.a.port, link.b)),
                        id if id == link.b.device => Some((link.b.port, link.a)),
                        _ => None,
                    })
                    .collect();
                next.sort_unstable_by_key(|(port, end)| (end.device, *port));
                for (_, end) in next {
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        tree.entry(end.device)
                    {
                        entry.insert((distance + 1, Some(end)));
                        queue.push_back(end.device);
                    }
                }
            }
        }
        let is_root_port = |end: End| tree[&end.device].1 == Some(end);
        links
            .iter()
            .filter(|link| !is_root_port(link.a) && !is_root_port(link.b))
            // Le côté le plus loin de la racine se coupe.
            .map(|link| {
                let rank = |end: &End| (tree[&end.device].0, end.device);
                if rank(&link.a) > rank(&link.b) {
                    link.a
                } else {
                    link.b
                }
            })
            .collect()
    }
}
