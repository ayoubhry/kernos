//! Cartes réseau des VM, et réseaux créés par l'utilisateur pour les relier.
//!
//! Chaque réseau a un commutateur dans le processus de l'interface, tant qu'une
//! VM y est branchée. Une carte reliée au labo a le sien, qui mène au plan.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{fmt, fs};

use serde::{Deserialize, Deserializer, Serialize};
use vmm_core::net::{Forward, Mac, NetworkSettings, Protocol, Subnet, Switch};
use vmm_lab::Wire;

const FILE: &str = "reseaux.toml";
/// Limite par VM.
pub const MAX_CARDS: usize = 4;

/// Types qui s'enregistrent comme ils s'affichent.
mod text {
    use std::fmt::Display;
    use std::str::FromStr;

    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(value: &impl Display, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(value)
    }

    pub fn deserialize<'de, T: FromStr<Err = String>, D: Deserializer<'de>>(
        from: D,
    ) -> Result<T, D::Error> {
        String::deserialize(from)?.parse().map_err(D::Error::custom)
    }
}

/// Ce à quoi une carte est branchée.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Link {
    /// Internet, à travers un NAT propre à la VM.
    Nat,
    /// Réseau qui porte ce numéro.
    Network(u32),
    /// Appareil d'un labo réseau, désigné là-bas par l'adresse MAC de la carte.
    Lab,
    Unplugged,
}

/// Port de ce PC qui mène à une VM.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub udp: bool,
    pub host_port: u16,
    /// Vide quand la VM est seule derrière son NAT.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub guest: String,
    pub guest_port: u16,
    /// Ouvert aux autres appareils du réseau local, pas seulement à ce PC.
    pub lan: bool,
}

impl Rule {
    /// Règle proposée, avec un port encore absent de `rules`.
    pub fn suggest(rules: &[Self], guest: String) -> Self {
        let taken = |port: &u16| rules.iter().any(|rule| rule.host_port == *port);
        Self {
            udp: false,
            host_port: (2222..).find(|port| !taken(port)).unwrap_or(2222),
            guest,
            guest_port: 22,
            lan: false,
        }
    }

    fn forward(&self, subnet: Subnet) -> Result<Forward, String> {
        let guest = if self.guest.is_empty() {
            NetworkSettings::PRIVATE_GUEST
        } else {
            let address = self.guest.trim().parse().ok();
            address.filter(|&ip| subnet.is_guest(ip)).ok_or_else(|| {
                format!(
                    "redirection du port {} : « {} » n'est pas une adresse de VM dans {subnet}",
                    self.host_port, self.guest
                )
            })?
        };
        let host = match self.lan {
            true => Ipv4Addr::UNSPECIFIED,
            false => Ipv4Addr::LOCALHOST,
        };
        Ok(Forward {
            protocol: if self.udp {
                Protocol::Udp
            } else {
                Protocol::Tcp
            },
            host: SocketAddrV4::new(host, self.host_port),
            guest: SocketAddrV4::new(guest, self.guest_port),
        })
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let protocol = if self.udp { "UDP" } else { "TCP" };
        write!(f, "{protocol} {} vers ", self.host_port)?;
        if !self.guest.is_empty() {
            write!(f, "{}:", self.guest)?;
        }
        write!(f, "{}", self.guest_port)
    }
}

fn forwards(rules: &[Rule], subnet: Subnet) -> Result<Vec<Forward>, String> {
    for (index, rule) in rules.iter().enumerate() {
        let same = |other: &Rule| (other.udp, other.host_port) == (rule.udp, rule.host_port);
        if rules[..index].iter().any(same) {
            return Err(format!("le port {} est redirigé deux fois", rule.host_port));
        }
    }
    rules.iter().map(|rule| rule.forward(subnet)).collect()
}

/// Carte réseau d'une VM.
#[derive(Clone, Serialize, Deserialize)]
pub struct Card {
    #[serde(with = "text")]
    pub mac: Mac,
    pub link: Link,
    /// Seulement pour une carte reliée au NAT de la VM.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

impl Card {
    pub fn new(link: Link) -> Self {
        Self {
            mac: Mac::random(),
            link,
            rules: Vec::new(),
        }
    }

    /// Valeur de l'option `--nic` ; met le réseau en marche s'il le faut.
    pub fn option(&self, networks: &mut Networks) -> Result<String, String> {
        let link = match self.link {
            Link::Nat => {
                let forwards = forwards(&self.rules, Subnet::PRIVATE)?;
                let mut link = "nat".to_owned();
                for forward in forwards {
                    link.push_str(&format!(",{forward}"));
                }
                link
            }
            Link::Network(id) => {
                let switch = networks.switch(id)?;
                format!("switch,{},{}", switch.address(), switch.key())
            }
            Link::Lab => {
                let switch = networks.lab_switch(self.mac)?;
                format!("switch,{},{}", switch.address(), switch.key())
            }
            Link::Unplugged => "none".into(),
        };
        Ok(format!("{},{link}", self.mac))
    }
}

/// Lit aussi l'ancien réglage : vrai pour une carte reliée au NAT.
pub fn read_cards<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Card>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Old(bool),
        Cards(Vec<Card>),
    }
    Ok(match Stored::deserialize(from)? {
        Stored::Old(true) => vec![Card {
            mac: Mac([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]),
            link: Link::Nat,
            rules: Vec::new(),
        }],
        Stored::Old(false) => Vec::new(),
        Stored::Cards(cards) => cards,
    })
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedLease {
    #[serde(with = "text")]
    mac: Mac,
    ip: Ipv4Addr,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Network {
    pub id: u32,
    pub name: String,
    #[serde(with = "text")]
    pub subnet: Subnet,
    /// Mène aussi à Internet et au réseau local, par NAT.
    pub internet: bool,
    /// Première et dernière adresses distribuées.
    pub dhcp: Option<(Ipv4Addr, Ipv4Addr)>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Adresses déjà données, pour que chaque VM garde la sienne.
    #[serde(default)]
    leases: Vec<SavedLease>,
}

impl Network {
    fn settings(&self) -> Result<NetworkSettings, String> {
        Ok(NetworkSettings {
            subnet: self.subnet,
            internet: self.internet,
            dhcp: self.dhcp,
            forwards: forwards(&self.rules, self.subnet)?,
            leases: self.leases.iter().map(|l| (l.mac, l.ip)).collect(),
        })
    }
}

/// Réseau en cours de création ou de modification.
#[derive(Clone)]
pub struct NetworkForm {
    /// `None` pour un nouveau réseau.
    pub id: Option<u32>,
    pub name: String,
    pub subnet: String,
    pub internet: bool,
    pub dhcp: bool,
    pub range: [String; 2],
    pub rules: Vec<Rule>,
}

impl NetworkForm {
    pub fn edit(network: &Network) -> Self {
        let (first, last) = network.dhcp.unwrap_or(network.subnet.default_range());
        Self {
            id: Some(network.id),
            name: network.name.clone(),
            subnet: network.subnet.to_string(),
            internet: network.internet,
            dhcp: network.dhcp.is_some(),
            range: [first.to_string(), last.to_string()],
            rules: network.rules.clone(),
        }
    }

    fn parsed_range(&self) -> Option<(Ipv4Addr, Ipv4Addr)> {
        let [first, last] = &self.range;
        Some((first.trim().parse().ok()?, last.trim().parse().ok()?))
    }

    /// Propose les adresses du DHCP si celles choisies ne sont pas dans la plage.
    pub fn follow_subnet(&mut self) {
        let Ok(subnet) = self.subnet.parse::<Subnet>() else {
            return;
        };
        let fits = |(first, last)| subnet.contains(first) && subnet.contains(last);
        if !self.parsed_range().is_some_and(fits) {
            let (first, last) = subnet.default_range();
            self.range = [first.to_string(), last.to_string()];
        }
    }
}

/// Branchement au labo d'une VM en marche.
pub struct Plug {
    switch: Switch,
    mac: vmm_lab::Mac,
    /// Labo où elle est posée.
    home: Arc<Mutex<Option<Wire>>>,
}

impl Plug {
    fn new(mac: Mac) -> io::Result<Self> {
        let mac = vmm_lab::Mac(mac.0);
        let home = Arc::<Mutex<Option<Wire>>>::default();
        let current = home.clone();
        let switch = Switch::tapped(move |frame| {
            let wire = current.lock().unwrap().clone();
            if let Some(wire) = wire {
                wire.receive(mac, &frame);
            }
        })?;
        Ok(Self { switch, mac, home })
    }

    pub fn mac(&self) -> vmm_lab::Mac {
        self.mac
    }

    /// Relie la VM à ce labo, et la retire du précédent.
    pub fn move_to(&self, home: Option<Wire>) {
        let mut current = self.home.lock().unwrap();
        if *current == home {
            return;
        }
        if let Some(old) = &*current {
            old.unplug(self.mac);
        }
        if let Some(new) = &home {
            let tap = self.switch.tap();
            new.plug(self.mac, Arc::new(move |frame| tap.send(frame)));
        }
        *current = home;
    }
}

impl Drop for Plug {
    fn drop(&mut self) {
        self.move_to(None);
    }
}

pub struct Networks {
    file: PathBuf,
    pub list: Vec<Network>,
    running: HashMap<u32, Switch>,
    /// Cartes reliées au labo, pour les VM en marche.
    plugs: HashMap<Mac, Plug>,
    /// Fichier illisible : ne pas l'écraser.
    damaged: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    network: Vec<Network>,
}

impl Networks {
    pub fn open(data: &Path) -> Self {
        let file = data.join(FILE);
        let stored = match fs::read_to_string(&file) {
            Ok(text) => toml::from_str::<Stored>(&text).map_err(|e| e.to_string()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Stored::default()),
            Err(e) => Err(e.to_string()),
        };
        let damaged = stored.as_ref().err();
        Self {
            damaged: damaged.map(|error| format!("{} est illisible : {error}", file.display())),
            list: stored.unwrap_or_default().network,
            file,
            running: HashMap::new(),
            plugs: HashMap::new(),
        }
    }

    pub fn error(&self) -> Option<String> {
        self.damaged.clone()
    }

    fn save(&self) -> Result<(), String> {
        if let Some(error) = &self.damaged {
            return Err(error.clone());
        }
        let network = self.list.clone();
        let text = toml::to_string(&Stored { network }).map_err(|e| e.to_string())?;
        replace_file(&self.file, &text)
            .map_err(|e| format!("enregistrement des réseaux impossible : {e}"))
    }

    pub fn get(&self, id: u32) -> Option<&Network> {
        self.list.iter().find(|network| network.id == id)
    }

    /// Adresse donnée par le DHCP à cette carte.
    pub fn address(&self, id: u32, mac: Mac) -> Option<Ipv4Addr> {
        let of_card = |leases: Vec<(Mac, Ipv4Addr)>| {
            let lease = leases.into_iter().find(|lease| lease.0 == mac);
            lease.map(|lease| lease.1)
        };
        match self.running.get(&id) {
            Some(switch) => of_card(switch.leases()),
            None => {
                let network = self.get(id)?;
                let (first, last) = network.dhcp?;
                of_card(network.leases.iter().map(|l| (l.mac, l.ip)).collect())
                    .filter(|ip| (first..=last).contains(ip))
            }
        }
    }

    fn switch(&mut self, id: u32) -> Result<&Switch, String> {
        if !self.running.contains_key(&id) {
            let network = self.get(id).ok_or(
                "l'un de ses réseaux n'existe plus ; choisissez-en un autre dans « Configuration »",
            )?;
            let switch = network.settings().and_then(|settings| {
                Switch::start(&settings).map_err(|e| format!("réseau « {} » : {e}", network.name))
            })?;
            self.running.insert(id, switch);
        }
        Ok(&self.running[&id])
    }

    fn lab_switch(&mut self, mac: Mac) -> Result<&Switch, String> {
        let plug = match self.plugs.entry(mac) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let plug = Plug::new(mac).map_err(|e| format!("labo réseau : {e}"))?;
                entry.insert(plug)
            }
        };
        Ok(&plug.switch)
    }

    pub fn plugs(&self) -> impl Iterator<Item = &Plug> {
        self.plugs.values()
    }

    /// Débranche du labo les cartes des VM arrêtées.
    pub fn unplug_unused(&mut self, is_used: impl Fn(Mac) -> bool) {
        self.plugs.retain(|&mac, _| is_used(mac));
    }

    /// Arrête les réseaux qui ne servent plus.
    pub fn stop_unused(&mut self, is_used: impl Fn(u32) -> bool) -> Result<(), String> {
        let unused = self.running.keys().copied().filter(|&id| !is_used(id));
        let unused: Vec<u32> = unused.collect();
        for id in &unused {
            let switch = self.running.remove(id);
            let network = self.list.iter_mut().find(|network| network.id == *id);
            if let (Some(switch), Some(network)) = (switch, network) {
                let leases = switch.leases().into_iter();
                network.leases = leases.map(|(mac, ip)| SavedLease { mac, ip }).collect();
            }
        }
        if unused.is_empty() {
            return Ok(());
        }
        self.save()
    }

    /// Valeurs proposées pour un nouveau réseau.
    pub fn suggestion(&self) -> NetworkForm {
        let names = (1..).map(|number| format!("Réseau {number}"));
        let mut names = names.filter(|name| self.list.iter().all(|n| n.name != *name));
        let subnets = (1..=254).filter_map(|n| Subnet::new(Ipv4Addr::new(10, 10, n, 0), 24));
        let mut subnets = subnets.filter(|subnet| self.list.iter().all(|n| n.subnet != *subnet));
        let mut form = NetworkForm {
            id: None,
            name: names.next().unwrap_or_default(),
            subnet: subnets.next().map_or(String::new(), |s| s.to_string()),
            internet: true,
            dhcp: true,
            range: Default::default(),
            rules: Vec::new(),
        };
        form.follow_subnet();
        form
    }

    /// Réseau décrit par ce formulaire, ou ce qui n'y va pas.
    pub fn check(&self, form: &NetworkForm) -> Result<Network, String> {
        let name = form.name.trim();
        if name.is_empty() {
            return Err("donnez un nom à ce réseau".into());
        }
        let mut others = self.list.iter().filter(|n| Some(n.id) != form.id);
        if others.any(|network| network.name == name) {
            return Err(format!("un autre réseau s'appelle déjà « {name} »"));
        }
        let subnet: Subnet = form.subnet.parse()?;
        let dhcp = match form.dhcp {
            true => {
                let range = form.parsed_range().filter(|&(first, last)| {
                    first <= last && subnet.contains(first) && subnet.contains(last)
                });
                Some(range.ok_or_else(|| {
                    format!("les adresses du DHCP doivent se suivre dans {subnet}")
                })?)
            }
            false => None,
        };
        forwards(&form.rules, subnet)?;
        let old = form.id.and_then(|id| self.get(id));
        let next_id = self.list.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        Ok(Network {
            id: old.map_or(next_id, |network| network.id),
            name: name.to_owned(),
            subnet,
            internet: form.internet,
            dhcp,
            rules: form.rules.clone(),
            leases: old.map_or(Vec::new(), |network| network.leases.clone()),
        })
    }

    /// Crée ou modifie un réseau à l'arrêt.
    pub fn store(&mut self, form: &NetworkForm) -> Result<(), String> {
        let network = self.check(form)?;
        match self.list.iter_mut().find(|n| n.id == network.id) {
            Some(old) => *old = network,
            None => self.list.push(network),
        }
        self.list.sort_by_cached_key(|n| n.name.to_lowercase());
        self.save()
    }

    pub fn remove(&mut self, id: u32) -> Result<(), String> {
        self.list.retain(|network| network.id != id);
        self.save()
    }
}

impl Drop for Networks {
    fn drop(&mut self) {
        // Garde les adresses données par le DHCP quand on quitte Kernos.
        let _ = self.stop_unused(|_| false);
    }
}

/// Remplace un fichier d'un coup : jamais de réglages à moitié écrits.
pub fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    let temporary = path.with_added_extension("nouveau");
    let mut file = fs::File::create(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::TempRoot;

    #[test]
    fn networks_are_checked_then_kept() {
        let root = TempRoot::new("reseaux");
        let mut networks = Networks::open(&root.0);
        let mut form = networks.suggestion();
        assert_eq!(form.subnet, "10.10.1.0/24");
        assert_eq!(form.range, ["10.10.1.15", "10.10.1.254"]);
        form.subnet = "192.168.7.0/24".into();
        assert!(networks.check(&form).is_err(), "DHCP hors du réseau");
        form.follow_subnet();
        form.rules = vec![Rule::suggest(&[], "192.168.8.1".into())];
        assert!(networks.check(&form).is_err(), "redirection hors du réseau");
        form.rules[0].guest = "192.168.7.20".into();
        networks.store(&form).unwrap();
        form.rules.push(form.rules[0].clone());
        form.name = "Autre".into();
        assert!(networks.check(&form).is_err(), "port redirigé deux fois");

        let next = networks.suggestion();
        assert_eq!((next.name.as_str(), next.id), ("Réseau 2", None));
        assert!(
            networks
                .store(&NetworkForm::edit(&networks.list[0]))
                .is_ok()
        );

        let mut networks = Networks::open(&root.0);
        assert!(networks.error().is_none());
        assert_eq!(networks.list.len(), 1);
        let network = &networks.list[0];
        assert_eq!(network.subnet.to_string(), "192.168.7.0/24");
        assert_eq!(
            network.rules[0].to_string(),
            "TCP 2222 vers 192.168.7.20:22"
        );
        networks.remove(1).unwrap();
        assert!(Networks::open(&root.0).list.is_empty());

        // Un fichier abîmé n'est pas écrasé.
        fs::write(root.0.join(FILE), "network = 3").unwrap();
        let mut networks = Networks::open(&root.0);
        assert!(networks.error().is_some());
        assert!(networks.store(&networks.suggestion()).is_err());
        let text = fs::read_to_string(root.0.join(FILE)).unwrap();
        assert_eq!(text, "network = 3");
    }

    #[test]
    fn cards_start_and_stop_their_network() {
        let root = TempRoot::new("cartes");
        let mut networks = Networks::open(&root.0);
        networks.store(&networks.suggestion()).unwrap();
        let mut card = Card::new(Link::Network(1));
        let option = card.option(&mut networks).unwrap();
        assert!(option.starts_with(&format!("{},switch,127.0.0.1:", card.mac)));
        let again = Card::new(Link::Network(1)).option(&mut networks).unwrap();
        assert_eq!(
            option.split_once(',').unwrap().1,
            again.split_once(',').unwrap().1
        );
        networks.stop_unused(|id| id == 1).unwrap();
        assert_eq!(networks.running.len(), 1);
        networks.stop_unused(|_| false).unwrap();
        assert!(networks.running.is_empty());

        card.link = Link::Nat;
        card.rules = vec![Rule::suggest(&[], String::new())];
        let option = card.option(&mut networks).unwrap();
        assert!(
            option.ends_with(",nat,tcp:127.0.0.1:2222-10.0.2.15:22"),
            "{option}"
        );
        card.link = Link::Network(9);
        assert!(card.option(&mut networks).is_err());
    }
}
