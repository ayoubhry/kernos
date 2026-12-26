//! Console d'un appareil : commandes à la manière de Cisco pour les switchs et
//! routeurs, de Windows pour les PC et serveurs. Les mots peuvent être abrégés.

use std::fmt::Write as _;
use std::net::Ipv4Addr;

use crate::address::Address;
use crate::engine::{Echo, Hop, Lab, Outcome};
use crate::filter::{Acl, Rule};
use crate::services::{WEB, web_result};
use crate::topology::{Device, End, Interface, Kind, Pool, PortMode, Range, Route, Router, Switch};

type Answer = Result<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    User,
    Enabled,
    Config,
    /// Ports du switch, ou interfaces du routeur, réglés ensemble.
    Interface(Vec<usize>),
    Vlan(u16),
    /// Plage DHCP, puis liste de filtrage, désignées par leur nom.
    Pool(String),
    Acl(String),
}

#[derive(Clone)]
pub struct Session {
    device: u32,
    mode: Mode,
    hops: Vec<Hop>,
}

pub struct Output {
    pub text: String,
    /// Trames du premier ping de la commande.
    pub hops: Vec<Hop>,
}

const PC: u8 = 1;
const SWITCH: u8 = 2;
const ROUTER: u8 = 4;
const SERVER: u8 = 8;
const HOST: u8 = PC | SERVER;
const CISCO: u8 = SWITCH | ROUTER;

const USER: u8 = 1;
const ENABLED: u8 = 2;
const EXEC: u8 = USER | ENABLED;
const GLOBAL: u8 = 4;
const INTERFACE: u8 = 8;
const VLAN: u8 = 16;
const POOL: u8 = 32;
const ACL: u8 = 64;
const CONFIG: u8 = GLOBAL | INTERFACE | VLAN | POOL | ACL;
const ANY: u8 = EXEC | CONFIG;

struct Command {
    on: u8,
    modes: u8,
    /// `_` est un mot à fournir, `*` tout le reste de la ligne.
    pattern: &'static str,
    /// Ce qu'il faut fournir, puis ce que fait la commande.
    help: (&'static str, &'static str),
    run: fn(&mut Session, &mut Lab, &[String]) -> Answer,
}

macro_rules! commands {
    ($($on:expr, $modes:expr, $pattern:literal, $args:literal, $help:literal, $run:expr;)*) => {
        &[$(Command {
            on: $on, modes: $modes, pattern: $pattern, help: ($args, $help), run: $run,
        }),*]
    };
}

/// La première commande qui convient l'emporte : l'ordre règle les abréviations.
const COMMANDS: &[Command] = commands! {
    HOST, ANY, "ping _", "adresse ou nom", "Tester la liaison", Session::ping;
    HOST, ANY, "tracert _", "adresse ou nom", "Lister les routeurs traversés", Session::trace;
    PC, ANY, "ipconfig /renew", "", "Redemander une adresse au DHCP", Session::renew;
    HOST, ANY, "ipconfig /all", "", "Afficher les réglages réseau", Session::ipconfig;
    HOST, ANY, "ipconfig", "", "Afficher les réglages réseau", Session::ipconfig;
    PC, ANY, "ip dhcp", "", "Demander une adresse au DHCP", Session::use_dhcp;
    HOST, ANY, "ip _ _ _", "adresse/24 passerelle dns", "Régler aussi le serveur DNS", Session::set_card;
    HOST, ANY, "ip _ _", "adresse/24 passerelle", "Régler l'adresse et la passerelle", Session::set_card;
    HOST, ANY, "ip _", "adresse/24", "Régler l'adresse, sans passerelle", Session::set_card;
    HOST, ANY, "nslookup _", "nom", "Demander une adresse au serveur DNS", Session::lookup;
    HOST, ANY, "curl _", "http://adresse", "Afficher une page web", Session::curl;
    HOST, ANY, "arp -a", "", "Afficher les adresses MAC apprises", Session::arp;

    SWITCH, INTERFACE, "switchport mode access", "", "Port d'un seul VLAN", |s, lab, _| s.set_ports(lab, |p| p.trunk = false);
    SWITCH, INTERFACE, "switchport mode trunk", "", "Port qui transporte plusieurs VLAN", |s, lab, _| s.set_ports(lab, |p| p.trunk = true);
    SWITCH, INTERFACE, "switchport access vlan _", "numéro", "VLAN de ce port", Session::access_vlan;
    SWITCH, INTERFACE, "switchport trunk allowed vlan _", "10,20 ou all", "VLAN que laisse passer le trunk", Session::allow_vlans;
    ROUTER, INTERFACE, "ip address _ _", "adresse masque", "Régler l'adresse de l'interface", Session::set_address;
    ROUTER, INTERFACE, "ip address _", "adresse/24", "Régler l'adresse de l'interface", Session::set_address;
    ROUTER, INTERFACE, "no ip address", "", "Retirer l'adresse", Session::clear_address;
    ROUTER, INTERFACE, "ip access-group _ _", "liste in|out", "Filtrer ce qui entre ou sort ici", Session::filter;
    ROUTER, INTERFACE, "no ip access-group _ _", "liste in|out", "Ne plus filtrer", Session::unfilter;
    ROUTER, INTERFACE, "ip helper-address _", "adresse", "Transmettre les demandes DHCP à ce serveur", Session::set_helper;
    ROUTER, INTERFACE, "no ip helper-address", "", "Ne plus transmettre les demandes DHCP", Session::set_helper;
    ROUTER, INTERFACE, "encapsulation dot1q _", "numéro", "VLAN de la sous-interface", Session::encapsulate;
    CISCO, INTERFACE, "no shutdown", "", "Allumer l'interface", |s, lab, _| s.power(lab, true);
    CISCO, INTERFACE, "shutdown", "", "Éteindre l'interface", |s, lab, _| s.power(lab, false);
    SWITCH, VLAN, "name _", "nom", "Nommer le VLAN", Session::name_vlan;
    ROUTER, POOL, "network _ _", "réseau masque", "Réseau dont donner les adresses", Session::pool_network;
    ROUTER, POOL, "network _", "réseau/24", "Réseau dont donner les adresses", Session::pool_network;
    ROUTER, POOL, "default-router _", "adresse", "Passerelle à donner", |s, lab, args| s.pool_ip(lab, args, |p| &mut p.gateway);
    ROUTER, POOL, "no default-router", "", "Ne pas donner de passerelle", |s, lab, args| s.pool_ip(lab, args, |p| &mut p.gateway);
    ROUTER, POOL, "dns-server _", "adresse", "Serveur DNS à donner", |s, lab, args| s.pool_ip(lab, args, |p| &mut p.dns);
    ROUTER, POOL, "no dns-server", "", "Ne pas donner de serveur DNS", |s, lab, args| s.pool_ip(lab, args, |p| &mut p.dns);
    ROUTER, ACL, "permit *", "protocole source destination", "Laisser passer", |s, lab, args| s.add_rule(lab, "permit", args);
    ROUTER, ACL, "deny *", "protocole source destination", "Bloquer", |s, lab, args| s.add_rule(lab, "deny", args);
    ROUTER, ACL, "no _", "numéro", "Retirer une règle", Session::remove_rule;

    CISCO, EXEC, "enable", "", "Passer en mode privilégié", |s, _, _| s.enter(Mode::Enabled);
    CISCO, ENABLED, "configure terminal", "", "Passer en mode de configuration", |s, _, _| s.enter(Mode::Config);
    CISCO, CONFIG, "interface range _", "fa0/1-4", "Régler plusieurs interfaces", Session::choose_interfaces;
    CISCO, CONFIG, "interface *", "nom", "Régler une interface", Session::choose_interfaces;
    ROUTER, CONFIG, "no interface *", "sous-interface", "Supprimer une sous-interface", Session::remove_interface;
    SWITCH, CONFIG, "vlan _", "numéro", "Créer un VLAN et le régler", Session::choose_vlan;
    SWITCH, CONFIG, "no vlan _", "numéro", "Supprimer un VLAN", Session::remove_vlan;
    ROUTER, CONFIG, "ip route _ _ _", "réseau masque passerelle", "Ajouter une route", Session::add_route;
    ROUTER, CONFIG, "ip route _ _", "réseau/24 passerelle", "Ajouter une route", Session::add_route;
    ROUTER, CONFIG, "no ip route _ _ _", "réseau masque passerelle", "Retirer une route", Session::remove_route;
    ROUTER, CONFIG, "no ip route _ _", "réseau/24 passerelle", "Retirer une route", Session::remove_route;
    ROUTER, CONFIG, "ip dhcp pool _", "nom", "Régler une plage DHCP", Session::choose_pool;
    ROUTER, CONFIG, "no ip dhcp pool _", "nom", "Supprimer une plage DHCP", Session::remove_pool;
    ROUTER, CONFIG, "ip dhcp excluded-address _ _", "première dernière", "Adresses à ne pas donner", Session::exclude;
    ROUTER, CONFIG, "ip dhcp excluded-address _", "adresse", "Adresse à ne pas donner", Session::exclude;
    ROUTER, CONFIG, "no ip dhcp excluded-address _ _", "première dernière", "Donner à nouveau ces adresses", Session::include;
    ROUTER, CONFIG, "no ip dhcp excluded-address _", "adresse", "Donner à nouveau cette adresse", Session::include;
    ROUTER, CONFIG, "access-list _ *", "numéro règle", "Ajouter une règle de filtrage", Session::numbered_rule;
    ROUTER, CONFIG, "no access-list _", "numéro", "Supprimer une liste de filtrage", Session::remove_acl;
    ROUTER, CONFIG, "ip access-list standard _", "nom", "Régler une liste qui filtre par source", |s, lab, args| s.choose_acl(lab, args, false);
    ROUTER, CONFIG, "ip access-list extended _", "nom", "Régler une liste de filtrage", |s, lab, args| s.choose_acl(lab, args, true);
    ROUTER, CONFIG, "no ip access-list standard _", "nom", "Supprimer une liste de filtrage", Session::remove_acl;
    ROUTER, CONFIG, "no ip access-list extended _", "nom", "Supprimer une liste de filtrage", Session::remove_acl;
    CISCO, CONFIG, "hostname _", "nom", "Renommer l'appareil", Session::rename;
    CISCO, CONFIG, "do *", "commande", "Lancer une commande du mode privilégié", Session::do_exec;

    ROUTER, EXEC, "ping _", "adresse", "Tester la liaison avec une adresse", Session::ping;
    ROUTER, EXEC, "traceroute _", "adresse", "Lister les routeurs traversés", Session::trace;
    CISCO, ENABLED, "show running-config", "", "Configuration complète", Session::running_config;
    SWITCH, EXEC, "show vlan brief", "", "VLAN et leurs ports", Session::show_vlans;
    SWITCH, EXEC, "show vlan", "", "VLAN et leurs ports", Session::show_vlans;
    SWITCH, EXEC, "show mac address-table", "", "Adresses MAC apprises", Session::show_macs;
    SWITCH, EXEC, "show interfaces trunk", "", "Trunks", Session::show_trunks;
    SWITCH, EXEC, "show interfaces status", "", "État des ports", Session::show_ports;
    SWITCH, EXEC, "show spanning-tree", "", "Ports coupés pour éviter les boucles", Session::show_tree;
    ROUTER, EXEC, "show ip interface brief", "", "Adresses et état des interfaces", Session::show_addresses;
    ROUTER, EXEC, "show ip route", "", "Table de routage", Session::show_routes;
    ROUTER, EXEC, "show ip dhcp binding", "", "Adresses données par le DHCP", Session::show_bindings;
    ROUTER, EXEC, "show access-lists", "", "Listes de filtrage et paquets concernés", Session::show_acls;
    ROUTER, EXEC, "show arp", "", "Adresses MAC apprises", Session::arp;
    CISCO, ENABLED, "write memory", "", "Enregistrer (Kernos le fait déjà)", |_, _, _| Ok("[OK]".into());
    CISCO, ENABLED, "write", "", "Enregistrer (Kernos le fait déjà)", |_, _, _| Ok("[OK]".into());
    CISCO, ENABLED, "copy running-config startup-config", "", "Enregistrer (Kernos le fait déjà)", |_, _, _| Ok("[OK]".into());
    CISCO, ENABLED, "disable", "", "Quitter le mode privilégié", |s, _, _| s.enter(Mode::User);
    CISCO, CONFIG, "end", "", "Revenir au mode privilégié", |s, _, _| s.enter(Mode::Enabled);
    CISCO, ANY, "exit", "", "Revenir au mode précédent", |s, _, _| s.leave();
};

enum Fit {
    Full(Vec<String>),
    /// Il manque la fin.
    Partial,
    No,
}

fn is_literal(word: &str) -> bool {
    word != "_" && word != "*"
}

fn abbreviates(word: &str, full: &str) -> bool {
    !word.is_empty() && full.starts_with(&word.to_lowercase())
}

fn fit(words: &[&str], pattern: &str) -> Fit {
    let mut args = Vec::new();
    let mut words = words.iter();
    for expected in pattern.split(' ') {
        let Some(word) = words.next() else {
            return Fit::Partial;
        };
        match expected {
            "_" => args.push((*word).to_owned()),
            "*" => {
                let rest = words.by_ref().copied();
                args.push(
                    std::iter::once(*word)
                        .chain(rest)
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            _ if abbreviates(word, expected) => {}
            _ => return Fit::No,
        }
    }
    match words.next() {
        Some(_) => Fit::No,
        None => Fit::Full(args),
    }
}

/// Numéro qui suit le nom d'un port : « fa0/3 », « gigabitethernet 0/1.10 ».
fn port_number<'a>(text: &'a str, full_name: &str, prefix: &str) -> Option<&'a str> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let name = text[..start].trim();
    (abbreviates(name, full_name) && !name.is_empty())
        .then(|| text[start..].strip_prefix(prefix))
        .flatten()
}

/// Lit « 1-4 », « 10,20 » ou « 1,3-5 ».
fn number_list(text: &str) -> Option<Vec<u16>> {
    let mut numbers = Vec::new();
    for part in text.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last): (u16, u16) = (first.trim().parse().ok()?, last.trim().parse().ok()?);
        if first > last || last > 4094 {
            return None;
        }
        numbers.extend(first..=last);
    }
    numbers.sort_unstable();
    numbers.dedup();
    Some(numbers)
}

fn parse_ip(text: &str) -> Result<Ipv4Addr, String> {
    text.parse()
        .map_err(|_| format!("« {text} » n'est pas une adresse IP"))
}

fn join(numbers: &[u16]) -> String {
    let texts: Vec<_> = numbers.iter().map(u16::to_string).collect();
    texts.join(",")
}

fn long_name(interface: &Interface) -> String {
    interface.name().replacen('G', "GigabitEthernet", 1)
}

impl Session {
    pub fn new(device: u32) -> Self {
        Self {
            device,
            mode: Mode::User,
            hops: Vec::new(),
        }
    }

    pub fn prompt(&self, lab: &Lab) -> String {
        let Some(device) = lab.topology.device(self.device) else {
            return String::new();
        };
        let end = match (&device.kind, &self.mode) {
            (Kind::Pc(_) | Kind::Server(_), _) => return format!("C:\\{}>", device.name),
            (_, Mode::User) => ">",
            (_, Mode::Enabled) => "#",
            (_, Mode::Config) => "(config)#",
            (Kind::Router(router), Mode::Interface(list)) => {
                let is_sub = list
                    .iter()
                    .any(|&i| router.interfaces.get(i).is_some_and(|i| i.sub.is_some()));
                if is_sub {
                    "(config-subif)#"
                } else {
                    "(config-if)#"
                }
            }
            (_, Mode::Interface(list)) if list.len() > 1 => "(config-if-range)#",
            (_, Mode::Interface(_)) => "(config-if)#",
            (_, Mode::Vlan(_)) => "(config-vlan)#",
            (_, Mode::Pool(_)) => "(dhcp-config)#",
            (Kind::Router(router), Mode::Acl(name)) => match router.acl(name) {
                Some(acl) if acl.extended => "(config-ext-nacl)#",
                _ => "(config-std-nacl)#",
            },
            (_, Mode::Acl(_)) => "#",
        };
        format!("{}{end}", device.name)
    }

    fn commands(&self, lab: &Lab) -> impl Iterator<Item = &'static Command> + use<> {
        let on = match lab.topology.device(self.device).map(|d| &d.kind) {
            Some(Kind::Pc(_)) => PC,
            Some(Kind::Switch(_)) => SWITCH,
            Some(Kind::Router(_)) => ROUTER,
            Some(Kind::Server(_)) => SERVER,
            Some(Kind::Vm(_)) | None => 0,
        };
        let mode = match self.mode {
            Mode::User => USER,
            Mode::Enabled => ENABLED,
            Mode::Config => GLOBAL,
            Mode::Interface(_) => INTERFACE,
            Mode::Vlan(_) => VLAN,
            Mode::Pool(_) => POOL,
            Mode::Acl(_) => ACL,
        };
        let usable = move |c: &&Command| c.on & on != 0 && c.modes & mode != 0;
        COMMANDS.iter().filter(usable)
    }

    /// Vrai si cette ligne attend une réponse, qui peut venir d'une VM.
    pub fn is_slow(&self, lab: &Lab, line: &str) -> bool {
        let mut words: Vec<_> = line.split_whitespace().collect();
        let mut session = self.clone();
        if words
            .first()
            .is_some_and(|word| word.eq_ignore_ascii_case("do"))
        {
            words.remove(0);
            session.mode = Mode::Enabled;
        }
        let mut commands = session.commands(lab);
        let chosen = commands.find(|c| matches!(fit(&words, c.pattern), Fit::Full(_)));
        let slow = ["ping", "trace", "ipconfig /renew", "nslookup", "curl"];
        chosen.is_some_and(|c| slow.iter().any(|start| c.pattern.starts_with(start)))
    }

    pub fn run(&mut self, lab: &mut Lab, line: &str) -> Output {
        self.check_mode(lab);
        self.hops.clear();
        let text = match line.trim().strip_suffix('?') {
            Some(start) => self.help(lab, start),
            None if line.trim().is_empty() => String::new(),
            None => match self.execute(lab, line) {
                Ok(text) => text,
                Err(error) => format!("% {error}"),
            },
        };
        Output {
            text,
            hops: std::mem::take(&mut self.hops),
        }
    }

    /// Le réglage en cours a pu disparaître, supprimé depuis le plan.
    fn check_mode(&mut self, lab: &Lab) {
        let kind = lab.topology.device(self.device).map(|d| &d.kind);
        let exists = match (&self.mode, kind) {
            (Mode::Interface(list), Some(Kind::Router(router))) => {
                list.iter().all(|&i| i < router.interfaces.len())
            }
            (Mode::Vlan(id), Some(Kind::Switch(switch))) => switch.has_vlan(*id),
            (Mode::Pool(name), Some(Kind::Router(router))) => {
                router.dhcp.pools.iter().any(|pool| pool.name == *name)
            }
            (Mode::Acl(name), Some(Kind::Router(router))) => router.acl(name).is_some(),
            _ => true,
        };
        if !exists {
            self.mode = Mode::Config;
        }
    }

    fn execute(&mut self, lab: &mut Lab, line: &str) -> Answer {
        let words: Vec<_> = line.split_whitespace().collect();
        let mut incomplete = false;
        for command in self.commands(lab) {
            match fit(&words, command.pattern) {
                Fit::Full(args) => return (command.run)(self, lab, &args),
                Fit::Partial => incomplete = true,
                Fit::No => {}
            }
        }
        Err(match incomplete {
            true => "Commande incomplète : ajoutez « ? » pour voir la suite".into(),
            false => "Commande inconnue dans ce mode : tapez « ? » pour la liste".into(),
        })
    }

    fn help(&self, lab: &Lab, start: &str) -> String {
        let words: Vec<_> = start.split_whitespace().collect();
        let mut text = String::new();
        for command in self.commands(lab) {
            if words.is_empty() || !matches!(fit(&words, command.pattern), Fit::No) {
                let (args, help) = command.help;
                let literals: Vec<_> = command
                    .pattern
                    .split(' ')
                    .filter(|word| is_literal(word))
                    .collect();
                let mut usage = literals.join(" ");
                if !args.is_empty() {
                    let _ = write!(usage, " <{args}>");
                }
                let _ = writeln!(text, "  {usage:<46} {help}");
            }
        }
        match text.is_empty() {
            true => "% Aucune commande ne commence ainsi".into(),
            false => text.trim_end().to_owned(),
        }
    }

    /// Termine le dernier mot tapé, s'il n'y a qu'une suite possible.
    pub fn complete(&self, lab: &Lab, line: &str) -> Option<String> {
        let words: Vec<_> = line.split_whitespace().collect();
        let (last, before) = words.split_last()?;
        let mut found: Option<&str> = None;
        for command in self.commands(lab) {
            let pattern: Vec<_> = command.pattern.split(' ').collect();
            let Some(&next) = pattern.get(before.len()) else {
                continue;
            };
            let fits = before
                .iter()
                .zip(&pattern)
                .all(|(word, full)| !is_literal(full) || abbreviates(word, full));
            if fits && is_literal(next) && abbreviates(last, next) {
                if found.is_some_and(|found| found != next) {
                    return None;
                }
                found = Some(next);
            }
        }
        let mut words = before.to_vec();
        words.push(found?);
        Some(words.join(" ") + " ")
    }

    fn enter(&mut self, mode: Mode) -> Answer {
        self.mode = mode;
        Ok(String::new())
    }

    fn leave(&mut self) -> Answer {
        self.enter(match self.mode {
            Mode::User | Mode::Enabled => Mode::User,
            Mode::Config => Mode::Enabled,
            Mode::Interface(_) | Mode::Vlan(_) | Mode::Pool(_) | Mode::Acl(_) => Mode::Config,
        })
    }

    fn do_exec(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let mode = std::mem::replace(&mut self.mode, Mode::Enabled);
        let answer = self.execute(lab, &args[0]);
        self.mode = mode;
        answer
    }

    fn device<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Device, String> {
        let device = lab.topology.device_mut(self.device);
        device.ok_or_else(|| "cet appareil a été supprimé".into())
    }

    fn switch<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Switch, String> {
        match &mut self.device(lab)?.kind {
            Kind::Switch(switch) => Ok(switch),
            _ => Err("réservé aux switchs".into()),
        }
    }

    fn router<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Router, String> {
        match &mut self.device(lab)?.kind {
            Kind::Router(router) => Ok(router),
            _ => Err("réservé aux routeurs".into()),
        }
    }

    fn chosen(&self) -> Vec<usize> {
        match &self.mode {
            Mode::Interface(list) => list.clone(),
            _ => Vec::new(),
        }
    }

    // --- PC et serveurs ---

    fn ipconfig(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let card = lab.card(self.device).ok_or("réservé aux PC")?;
        let Some(address) = card.address else {
            return Ok(match card.auto {
                true => "Aucune adresse IP : aucun serveur DHCP n'a répondu.\n\
                         Réessayez avec « ipconfig /renew »."
                    .into(),
                false => "Aucune adresse IP. Réglez-la dans le volet, ou avec « ip ».".into(),
            });
        };
        let or_none = |ip: Option<Ipv4Addr>| ip.map_or("aucun".into(), |ip| ip.to_string());
        Ok(format!(
            "   DHCP activé. . . . . . . . : {}\n   Adresse IPv4 . . . . . . . : {}\n   \
             Masque de sous-réseau. . . : {}\n   Passerelle par défaut. . . : {}\n   \
             Serveur DNS. . . . . . . . : {}\n   Adresse physique . . . . . : {}",
            if card.auto { "oui" } else { "non" },
            address.ip(),
            address.subnet().mask(),
            or_none(card.gateway),
            or_none(card.dns),
            crate::Mac::of(self.device, 0),
        ))
    }

    fn set_card(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let address: Address = args[0].parse()?;
        let ip = |place| {
            let text = args.get(place);
            text.map(|ip: &String| parse_ip(ip)).transpose()
        };
        let (gateway, dns) = (ip(1)?, ip(2)?);
        if let Some(card) = self.device(lab)?.kind.card_mut() {
            card.auto = false;
            card.address = Some(address);
            card.gateway = gateway;
            // Les commandes plus courtes ne parlent pas du DNS.
            card.dns = dns.or(card.dns);
        }
        Ok(String::new())
    }

    fn use_dhcp(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        if let Some(card) = self.device(lab)?.kind.card_mut() {
            *card = crate::Pc {
                auto: true,
                ..crate::Pc::default()
            };
        }
        lab.refresh();
        self.ipconfig(lab, args)
    }

    fn renew(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        if !lab.card(self.device).is_some_and(|card| card.auto) {
            return Err("Ce PC a une adresse fixe : « ip dhcp » le fait passer au DHCP".into());
        }
        let mut echo = lab.renew(self.device);
        self.hops = std::mem::take(&mut echo.hops);
        match echo.outcome {
            Outcome::Reply { .. } => self.ipconfig(lab, args),
            _ => Ok(explained("Aucun serveur DHCP n'a répondu.", &echo)),
        }
    }

    /// Adresse écrite telle quelle, ou donnée par le DNS.
    fn find(&mut self, lab: &mut Lab, text: &str) -> Result<Ipv4Addr, String> {
        if let Ok(ip) = text.parse() {
            return Ok(ip);
        }
        if lab.card(self.device).is_none() {
            return parse_ip(text);
        }
        let (mut echo, found) = lab.resolve(self.device, text)?;
        if let Some(ip) = found {
            return Ok(ip);
        }
        self.hops = std::mem::take(&mut echo.hops);
        Err(match echo.outcome {
            Outcome::Reply { from, .. } => format!("{from} ne connaît pas le nom « {text} »"),
            _ => explained("Le serveur DNS n'a pas répondu.", &echo),
        })
    }

    fn lookup(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let (mut echo, found) = lab.resolve(self.device, &args[0])?;
        self.hops = std::mem::take(&mut echo.hops);
        Ok(match (echo.outcome, found) {
            (Outcome::Reply { from, .. }, Some(ip)) => {
                format!("Serveur : {from}\nNom     : {}\nAdresse : {ip}", args[0])
            }
            (Outcome::Reply { from, .. }, None) => {
                format!("{from} ne connaît pas le nom « {} »", args[0])
            }
            _ => explained("Le serveur DNS n'a pas répondu.", &echo),
        })
    }

    fn curl(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let url = args[0].strip_prefix("http://").unwrap_or(&args[0]);
        if url.contains("://") {
            return Err("Seules les adresses en « http:// » sont possibles ici".into());
        }
        let (place, path) = url.split_once('/').unwrap_or((url, ""));
        let (host, port) = match place.split_once(':') {
            Some((host, port)) => {
                let port = port.parse();
                (host, port.map_err(|_| "Port attendu après « : »")?)
            }
            None => (place, WEB),
        };
        let to = self.find(lab, host)?;
        let mut echo = lab.fetch(self.device, (to, port), place, &format!("/{path}"));
        self.hops = std::mem::take(&mut echo.hops);
        if !matches!(echo.outcome, Outcome::Reply { .. }) {
            let text = format!("Aucune page reçue de {to}, port {port}.");
            return Ok(explained(&text, &echo));
        }
        let (status, body) = web_result(&echo.data);
        Ok(format!("{status}\n{}", body.trim_end()))
    }

    fn arp(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let table = lab.arp_table(self.device);
        if table.is_empty() {
            return Ok("Aucune adresse apprise : lancez un ping.".into());
        }
        let mut text = format!("{:<18}{}", "Adresse IP", "Adresse MAC");
        for (ip, mac) in table {
            let _ = write!(text, "\n{:<18}{mac}", ip.to_string());
        }
        Ok(text)
    }

    fn ping(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let to = self.find(lab, &args[0])?;
        let cisco = matches!(self.device(lab)?.kind, Kind::Router(_));
        let count = if cisco { 5 } else { 4 };
        let mut echoes: Vec<Echo> = Vec::new();
        for _ in 0..count {
            echoes.push(lab.ping(self.device, to));
        }
        self.hops = std::mem::take(&mut echoes[0].hops);
        let replies = |echo: &&Echo| matches!(echo.outcome, Outcome::Reply { .. });
        let received = echoes.iter().filter(replies).count();
        let mut text = format!("Envoi de {count} pings à {to} :\n");
        if cisco {
            for echo in &echoes {
                text.push(match echo.outcome {
                    Outcome::Reply { .. } => '!',
                    Outcome::Unreachable { .. } => 'U',
                    _ => '.',
                });
            }
            let percent = received * 100 / count;
            let _ = write!(text, "\nRéussite : {percent} % ({received}/{count})");
        } else {
            for echo in &echoes {
                let _ = match echo.outcome {
                    Outcome::Reply { from, ttl } => {
                        writeln!(text, "Réponse de {from} : TTL={ttl}")
                    }
                    Outcome::Unreachable { from } => {
                        writeln!(text, "Réponse de {from} : destination injoignable.")
                    }
                    Outcome::Expired { from } => {
                        writeln!(text, "Réponse de {from} : durée de vie écoulée.")
                    }
                    Outcome::Lost => writeln!(text, "Délai d'attente de la demande dépassé."),
                    Outcome::NotSent => writeln!(text, "Échec : rien n'a pu être envoyé."),
                };
            }
            let lost = count - received;
            let _ = write!(
                text,
                "Envoyés = {count}, reçus = {received}, perdus = {lost}"
            );
        }
        for reason in &echoes[0].reasons {
            let _ = write!(text, "\n→ {reason}");
        }
        Ok(text)
    }

    fn trace(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let to = self.find(lab, &args[0])?;
        let mut text = format!("Route vers {to} :");
        let echoes = lab.trace(self.device, to);
        for (number, echo) in (1..).zip(&echoes) {
            let _ = match echo.outcome {
                Outcome::Reply { from, .. } | Outcome::Expired { from } => {
                    write!(text, "\n{number:>3}  {from}")
                }
                Outcome::Unreachable { from } => {
                    write!(text, "\n{number:>3}  {from} : destination injoignable")
                }
                Outcome::Lost => write!(text, "\n{number:>3}  *  pas de réponse"),
                Outcome::NotSent => write!(text, "\n{number:>3}  rien n'a pu être envoyé"),
            };
        }
        if let Some(last) = echoes.last() {
            if !matches!(last.outcome, Outcome::Expired { .. }) {
                for reason in &last.reasons {
                    let _ = write!(text, "\n→ {reason}");
                }
            }
            self.hops.clone_from(&last.hops);
        }
        Ok(text)
    }

    // --- Switchs et routeurs ---

    fn rename(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        if args[0].chars().count() > 30 {
            return Err("nom trop long : 30 caractères au plus".into());
        }
        self.device(lab)?.name.clone_from(&args[0]);
        Ok(String::new())
    }

    fn choose_interfaces(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let text = args[0].to_lowercase();
        let unknown = || format!("Interface inconnue : {}", args[0]);
        let list = match &mut self.device(lab)?.kind {
            Kind::Pc(_) | Kind::Server(_) | Kind::Vm(_) => return Err(unknown()),
            Kind::Switch(switch) => {
                let numbers = port_number(&text, "fastethernet", "0/").and_then(number_list);
                let numbers = numbers.ok_or_else(unknown)?;
                if numbers
                    .iter()
                    .any(|&n| n < 1 || usize::from(n) > switch.ports.len())
                {
                    return Err(format!(
                        "Ce switch va de Fa0/1 à Fa0/{}",
                        switch.ports.len()
                    ));
                }
                numbers.iter().map(|&n| usize::from(n) - 1).collect()
            }
            Kind::Router(router) => {
                let number = port_number(&text, "gigabitethernet", "0/").ok_or_else(unknown)?;
                if let Some((port, sub)) = number.split_once('.') {
                    let port: u8 = port.parse().map_err(|_| unknown())?;
                    let sub: u16 = sub.parse().map_err(|_| unknown())?;
                    vec![sub_interface(router, port, sub).ok_or_else(unknown)?]
                } else {
                    let numbers = number_list(number).ok_or_else(unknown)?;
                    let find = |&n: &u16| {
                        let same = |i: &Interface| u16::from(i.port) == n && i.sub.is_none();
                        router.interfaces.iter().position(same)
                    };
                    let list: Option<Vec<_>> = numbers.iter().map(find).collect();
                    list.ok_or_else(unknown)?
                }
            }
        };
        self.enter(Mode::Interface(list))
    }

    fn remove_interface(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let text = args[0].to_lowercase();
        let router = self.router(lab)?;
        let wanted = port_number(&text, "gigabitethernet", "").map(|n| format!("G{n}"));
        let place = router
            .interfaces
            .iter()
            .position(|i| i.sub.is_some() && Some(i.name()) == wanted);
        let place = place.ok_or("Seule une sous-interface existante se supprime")?;
        router.interfaces.remove(place);
        self.enter(Mode::Config)
    }

    fn power(&mut self, lab: &mut Lab, on: bool) -> Answer {
        let list = self.chosen();
        match &mut self.device(lab)?.kind {
            Kind::Pc(_) | Kind::Server(_) | Kind::Vm(_) => {}
            Kind::Switch(switch) => list.iter().for_each(|&i| switch.ports[i].enabled = on),
            Kind::Router(router) => list.iter().for_each(|&i| router.interfaces[i].enabled = on),
        }
        Ok(String::new())
    }

    // --- Switchs ---

    fn set_ports(&mut self, lab: &mut Lab, set: impl Fn(&mut crate::SwitchPort)) -> Answer {
        let list = self.chosen();
        let switch = self.switch(lab)?;
        list.iter().for_each(|&i| set(&mut switch.ports[i]));
        Ok(String::new())
    }

    fn access_vlan(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let vlan = vlan_number(&args[0])?;
        let switch = self.switch(lab)?;
        let known = switch.has_vlan(vlan);
        switch.add_vlan(vlan)?;
        self.set_ports(lab, |port| port.vlan = vlan)?;
        Ok(match known {
            true => String::new(),
            false => format!("Le VLAN {vlan} n'existait pas : il est créé"),
        })
    }

    fn allow_vlans(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let allowed = match abbreviates(&args[0], "all") {
            true => None,
            false => {
                let list = number_list(&args[0]).filter(|list| list[0] > 0);
                Some(list.ok_or("Liste de VLAN attendue, comme 10,20 ou 10-30")?)
            }
        };
        self.set_ports(lab, |port| port.allowed.clone_from(&allowed))
    }

    fn choose_vlan(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let vlan = vlan_number(&args[0])?;
        self.switch(lab)?.add_vlan(vlan)?;
        self.enter(Mode::Vlan(vlan))
    }

    fn remove_vlan(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        self.switch(lab)?.remove_vlan(vlan_number(&args[0])?)?;
        self.enter(Mode::Config)
    }

    fn name_vlan(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let mode = self.mode.clone();
        let vlans = &mut self.switch(lab)?.vlans;
        if let Some(vlan) = vlans.iter_mut().find(|v| mode == Mode::Vlan(v.id)) {
            vlan.name.clone_from(&args[0]);
        }
        Ok(String::new())
    }

    fn show_vlans(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let switch = self.switch(lab)?;
        let mut text = format!("{:<6}{:<18}{}", "VLAN", "Name", "Ports");
        for vlan in &switch.vlans {
            let ports: Vec<_> = (1..)
                .zip(&switch.ports)
                .filter(|(_, port)| port.mode() == PortMode::Access(vlan.id))
                .map(|(number, _)| format!("Fa0/{number}"))
                .collect();
            let _ = write!(
                text,
                "\n{:<6}{:<18}{}",
                vlan.id,
                vlan.name,
                ports.join(", ")
            );
        }
        Ok(text)
    }

    fn show_macs(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let table = lab.mac_table(self.device);
        if table.is_empty() {
            return Ok("Aucune adresse apprise : lancez un ping.".into());
        }
        let mut text = format!("{:<6}{:<20}{}", "Vlan", "Mac Address", "Ports");
        for ((vlan, mac), port) in table {
            let _ = write!(text, "\n{vlan:<6}{:<20}Fa0/{}", mac.to_string(), port + 1);
        }
        Ok(text)
    }

    fn show_trunks(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let switch = self.switch(lab)?;
        let mut text = format!("{:<8}{}", "Port", "Vlans allowed");
        let mut none = true;
        for (number, port) in (1..).zip(&switch.ports).filter(|(_, p)| p.trunk) {
            none = false;
            let allowed = port.allowed.as_deref().map_or("all".into(), join);
            let _ = write!(text, "\nFa0/{number:<4}{allowed}");
        }
        Ok(if none { "Aucun trunk.".into() } else { text })
    }

    fn show_ports(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let device = self.device;
        let ports = self.switch(lab)?.ports.clone();
        let mut text = format!("{:<8}{:<14}{:<8}{}", "Port", "Status", "Vlan", "Relié à");
        for (index, port) in (0..).zip(&ports) {
            let end = End {
                device,
                port: index,
            };
            let status = match (port.enabled, lab.topology.peer(end)) {
                (false, _) => "disabled",
                (true, Some(_)) => "connected",
                (true, None) => "notconnect",
            };
            let vlan = match port.mode() {
                PortMode::Trunk => "trunk".into(),
                PortMode::Access(vlan) => vlan.to_string(),
            };
            let other = lab.topology.link_at(end).and_then(|link| link.other(end));
            let other = other.and_then(|end| lab.topology.device(end.device));
            let other = other.map_or("", |device| device.name.as_str());
            let line = format!("Fa0/{:<4}{status:<14}{vlan:<8}{other}", index + 1);
            let _ = write!(text, "\n{}", line.trim_end());
        }
        Ok(text)
    }

    fn show_tree(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let device = self.device;
        let count = self.switch(lab)?.ports.len() as u8;
        let blocked = lab.topology.blocked_ports();
        let mut text = format!("{:<8}{}", "Port", "Sts");
        for port in 0..count {
            let end = End { device, port };
            if lab.topology.peer(end).is_some() {
                let state = match blocked.contains(&end) {
                    true => "BLK (coupé pour éviter une boucle)",
                    false => "FWD",
                };
                let _ = write!(text, "\nFa0/{:<4}{state}", port + 1);
            }
        }
        Ok(text)
    }

    // --- Routeurs ---

    fn one_interface(&self) -> Result<usize, String> {
        match self.chosen()[..] {
            [one] => Ok(one),
            _ => Err("Une seule interface à la fois pour ce réglage".into()),
        }
    }

    fn set_address(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let index = self.one_interface()?;
        let router = self.router(lab)?;
        let interface = &router.interfaces[index];
        if interface.sub.is_some() && interface.vlan.is_none() {
            return Err("Donnez d'abord son VLAN, avec « encapsulation dot1q »".into());
        }
        router.set_address(index, args.join(" ").parse()?)?;
        Ok(String::new())
    }

    fn clear_address(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let list = self.chosen();
        let router = self.router(lab)?;
        list.iter()
            .for_each(|&i| router.interfaces[i].address = None);
        Ok(String::new())
    }

    fn encapsulate(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let index = self.one_interface()?;
        let vlan = vlan_number(&args[0])?;
        let interfaces = &mut self.router(lab)?.interfaces;
        let Interface { port, sub, .. } = interfaces[index];
        if sub.is_none() {
            return Err("Réservé aux sous-interfaces, comme G0/0.10".into());
        }
        let taken = |(other, i): (usize, &Interface)| {
            other != index && i.port == port && i.vlan == Some(vlan)
        };
        if interfaces.iter().enumerate().any(taken) {
            return Err(format!("Une autre sous-interface a déjà le VLAN {vlan}"));
        }
        interfaces[index].vlan = Some(vlan);
        Ok(String::new())
    }

    fn route(args: &[String]) -> Result<Route, String> {
        let (via, to) = args.split_last().ok_or("Commande incomplète")?;
        Ok(Route {
            to: to.join(" ").parse()?,
            via: parse_ip(via)?,
        })
    }

    fn add_route(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        self.router(lab)?.add_route(Self::route(args)?);
        Ok(String::new())
    }

    fn remove_route(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let route = Self::route(args)?;
        let routes = &mut self.router(lab)?.routes;
        let count = routes.len();
        routes.retain(|r| *r != route);
        match routes.len() == count {
            true => Err("Cette route n'existe pas".into()),
            false => Ok(String::new()),
        }
    }

    // --- DHCP d'un routeur ---

    fn set_helper(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let helper = args.first().map(|ip| parse_ip(ip)).transpose()?;
        let list = self.chosen();
        let router = self.router(lab)?;
        list.iter()
            .for_each(|&i| router.interfaces[i].helper = helper);
        Ok(String::new())
    }

    fn choose_pool(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let dhcp = &mut self.router(lab)?.dhcp;
        if dhcp.pool_mut(&args[0]).is_none() {
            dhcp.pools.push(Pool {
                name: args[0].clone(),
                ..Pool::default()
            });
        }
        self.enter(Mode::Pool(args[0].clone()))
    }

    fn remove_pool(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let pools = &mut self.router(lab)?.dhcp.pools;
        let count = pools.len();
        pools.retain(|pool| pool.name != args[0]);
        if pools.len() == count {
            return Err("Cette plage n'existe pas".into());
        }
        self.enter(Mode::Config)
    }

    fn pool<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Pool, String> {
        let pool = match &self.mode {
            Mode::Pool(name) => self.router(lab)?.dhcp.pool_mut(name),
            _ => None,
        };
        pool.ok_or_else(|| "cette plage a été supprimée".into())
    }

    fn pool_network(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        self.pool(lab)?.network = Some(args.join(" ").parse()?);
        Ok(String::new())
    }

    /// Règle l'une des adresses données par la plage, ou la retire.
    fn pool_ip(
        &mut self,
        lab: &mut Lab,
        args: &[String],
        place: fn(&mut Pool) -> &mut Option<Ipv4Addr>,
    ) -> Answer {
        let ip = args.first().map(|ip| parse_ip(ip)).transpose()?;
        *place(self.pool(lab)?) = ip;
        Ok(String::new())
    }

    fn exclude(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        self.router(lab)?.dhcp.exclude(args.join("-").parse()?);
        Ok(String::new())
    }

    fn include(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let range: Range = args.join("-").parse()?;
        let excluded = &mut self.router(lab)?.dhcp.excluded;
        let count = excluded.len();
        excluded.retain(|other| *other != range);
        match excluded.len() == count {
            true => Err("Ces adresses ne sont pas exclues ainsi".into()),
            false => Ok(String::new()),
        }
    }

    fn show_bindings(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let table = lab.bindings(self.device);
        if table.is_empty() {
            return Ok("Aucune adresse donnée.".into());
        }
        let mut text = format!("{:<18}{}", "IP address", "Hardware address");
        for (ip, mac) in table {
            let owner = match mac {
                crate::Mac::BROADCAST => "déjà prise".to_owned(),
                mac => mac.to_string(),
            };
            let _ = write!(text, "\n{:<18}{owner}", ip.to_string());
        }
        Ok(text)
    }

    // --- Filtrage ---

    fn filter(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let list = self.chosen();
        let router = self.router(lab)?;
        for index in list {
            *side(&mut router.interfaces[index], &args[1])? = Some(args[0].clone());
        }
        Ok(match router.acl(&args[0]) {
            Some(_) => String::new(),
            None => format!("La liste {} n'existe pas encore : tout passe", args[0]),
        })
    }

    fn unfilter(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let list = self.chosen();
        let router = self.router(lab)?;
        for index in list {
            let place = side(&mut router.interfaces[index], &args[1])?;
            if place.as_ref() == Some(&args[0]) {
                *place = None;
            }
        }
        Ok(String::new())
    }

    fn numbered_rule(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let extended = Acl::is_extended_number(&args[0]);
        let extended = extended.ok_or(
            "Numéro attendu : de 1 à 99 pour filtrer par source, de 100 à 199 pour filtrer aussi \
             par destination et par port",
        )?;
        let rule: Rule = args[1].parse()?;
        self.router(lab)?.add_rule(&args[0], extended, rule)?;
        Ok(String::new())
    }

    fn choose_acl(&mut self, lab: &mut Lab, args: &[String], extended: bool) -> Answer {
        if Acl::is_extended_number(&args[0]).is_some_and(|by_number| by_number != extended) {
            return Err("Ce numéro est réservé à l'autre genre de liste".into());
        }
        self.router(lab)?.open_acl(&args[0], extended)?;
        self.enter(Mode::Acl(args[0].clone()))
    }

    /// Les interfaces qui s'en servaient laissent alors tout passer.
    fn remove_acl(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let acls = &mut self.router(lab)?.acls;
        let count = acls.len();
        acls.retain(|acl| acl.name != args[0]);
        if acls.len() == count {
            return Err("Cette liste n'existe pas".into());
        }
        self.enter(Mode::Config)
    }

    fn acl<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Acl, String> {
        let acl = match &self.mode {
            Mode::Acl(name) => {
                let mut acls = self.router(lab)?.acls.iter_mut();
                acls.find(|acl| acl.name == *name)
            }
            _ => None,
        };
        acl.ok_or_else(|| "cette liste a été supprimée".into())
    }

    fn add_rule(&mut self, lab: &mut Lab, action: &str, args: &[String]) -> Answer {
        let rule = format!("{action} {}", args[0]).parse()?;
        self.acl(lab)?.add(rule)?;
        Ok(String::new())
    }

    fn remove_rule(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let rules = &mut self.acl(lab)?.rules;
        let number: Option<usize> = args[0].parse().ok();
        let place = (0..rules.len()).find(|place| Some(rule_number(*place)) == number);
        rules.remove(place.ok_or("Donnez le numéro que montre « show access-lists »")?);
        Ok(String::new())
    }

    fn show_acls(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let acls = self.router(lab)?.acls.clone();
        let mut text = String::new();
        for acl in &acls {
            let _ = writeln!(text, "{} IP access list {}", acl_kind(acl), acl.name);
            let hits = lab.hits(self.device, &acl.name);
            for (place, rule) in acl.rules.iter().enumerate() {
                let _ = write!(text, "    {} {rule}", rule_number(place));
                let _ = match hits.get(&place) {
                    Some(count) => writeln!(text, " ({count} matches)"),
                    None => writeln!(text),
                };
            }
        }
        Ok(match text.is_empty() {
            true => "Aucune liste de filtrage.".into(),
            false => text.trim_end().to_owned(),
        })
    }

    /// Le port de cette interface a-t-il un câble en service ?
    fn is_live(&self, lab: &Lab, interface: &Interface) -> bool {
        let end = End {
            device: self.device,
            port: interface.port,
        };
        interface.enabled && lab.topology.peer(end).is_some()
    }

    fn show_addresses(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let interfaces = self.router(lab)?.interfaces.clone();
        let mut text = format!(
            "{:<26}{:<17}{:<23}{}",
            "Interface", "IP-Address", "Status", "Protocol"
        );
        for interface in &interfaces {
            let address = interface.address.map(|a| a.ip().to_string());
            let live = self.is_live(lab, interface);
            let _ = write!(
                text,
                "\n{:<26}{:<17}{:<23}{}",
                long_name(interface),
                address.as_deref().unwrap_or("unassigned"),
                match (interface.enabled, live) {
                    (false, _) => "administratively down",
                    (true, false) => "down",
                    (true, true) => "up",
                },
                if live { "up" } else { "down" },
            );
        }
        Ok(text)
    }

    fn show_routes(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let router = self.router(lab)?.clone();
        let mut text = String::from("C : relié directement, S : route ajoutée");
        for interface in &router.interfaces {
            if let Some(address) = interface.address
                && self.is_live(lab, interface)
            {
                let _ = write!(text, "\nC    {}, {}", address.subnet(), interface.name());
            }
        }
        for route in &router.routes {
            let star = if route.to.is_default() { "*" } else { " " };
            let _ = write!(text, "\nS{star}   {} via {}", route.to, route.via);
        }
        Ok(text)
    }

    fn running_config(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let device = self.device(lab)?;
        let mut text = format!("hostname {}\n!", device.name);
        match &device.kind {
            Kind::Pc(_) | Kind::Server(_) | Kind::Vm(_) => {}
            Kind::Switch(switch) => {
                for vlan in switch.vlans.iter().filter(|vlan| vlan.id != 1) {
                    let _ = write!(text, "\nvlan {}\n name {}\n!", vlan.id, vlan.name);
                }
                for (number, port) in (1..).zip(&switch.ports) {
                    let _ = write!(text, "\ninterface FastEthernet0/{number}");
                    if port.vlan != 1 {
                        let _ = write!(text, "\n switchport access vlan {}", port.vlan);
                    }
                    if let Some(allowed) = &port.allowed {
                        let _ = write!(text, "\n switchport trunk allowed vlan {}", join(allowed));
                    }
                    if port.trunk {
                        text.push_str("\n switchport mode trunk");
                    }
                    text.push_str(if port.enabled {
                        "\n!"
                    } else {
                        "\n shutdown\n!"
                    });
                }
            }
            Kind::Router(router) => {
                for Range { first, last } in &router.dhcp.excluded {
                    let _ = write!(text, "\nip dhcp excluded-address {first}");
                    if first != last {
                        let _ = write!(text, " {last}");
                    }
                }
                for pool in &router.dhcp.pools {
                    let _ = write!(text, "\nip dhcp pool {}", pool.name);
                    if let Some(to) = pool.network {
                        let _ = write!(text, "\n network {} {}", to.ip(), to.mask());
                    }
                    for (name, ip) in [("default-router", pool.gateway), ("dns-server", pool.dns)] {
                        if let Some(ip) = ip {
                            let _ = write!(text, "\n {name} {ip}");
                        }
                    }
                    text.push_str("\n!");
                }
                for interface in &router.interfaces {
                    let _ = write!(text, "\ninterface {}", long_name(interface));
                    if let Some(vlan) = interface.vlan {
                        let _ = write!(text, "\n encapsulation dot1Q {vlan}");
                    }
                    let _ = match interface.address {
                        Some(a) => write!(text, "\n ip address {} {}", a.ip(), a.subnet().mask()),
                        None => write!(text, "\n no ip address"),
                    };
                    for (list, side) in [(&interface.acl_in, "in"), (&interface.acl_out, "out")] {
                        if let Some(list) = list {
                            let _ = write!(text, "\n ip access-group {list} {side}");
                        }
                    }
                    if let Some(helper) = interface.helper {
                        let _ = write!(text, "\n ip helper-address {helper}");
                    }
                    let power = if interface.enabled {
                        "\n!"
                    } else {
                        "\n shutdown\n!"
                    };
                    text.push_str(power);
                }
                for Route { to, via } in &router.routes {
                    let _ = write!(text, "\nip route {} {} {via}", to.ip(), to.mask());
                }
                for acl in &router.acls {
                    if Acl::is_extended_number(&acl.name).is_some() {
                        for rule in &acl.rules {
                            let _ = write!(text, "\naccess-list {} {rule}", acl.name);
                        }
                        continue;
                    }
                    let kind = acl_kind(acl).to_lowercase();
                    let _ = write!(text, "\nip access-list {kind} {}", acl.name);
                    for rule in &acl.rules {
                        let _ = write!(text, "\n {rule}");
                    }
                    text.push_str("\n!");
                }
            }
        }
        Ok(text)
    }
}

/// Échec, suivi de ce qui l'explique.
fn explained(text: &str, echo: &Echo) -> String {
    let mut text = text.to_owned();
    for reason in &echo.reasons {
        let _ = write!(text, "\n→ {reason}");
    }
    text
}

fn acl_kind(acl: &Acl) -> &'static str {
    match acl.extended {
        true => "Extended",
        false => "Standard",
    }
}

/// Numéro d'une règle, de dix en dix comme chez Cisco.
fn rule_number(place: usize) -> usize {
    (place + 1) * 10
}

/// Liste qui filtre l'entrée ou la sortie de cette interface.
fn side<'a>(
    interface: &'a mut Interface,
    direction: &str,
) -> Result<&'a mut Option<String>, String> {
    match direction.to_lowercase().as_str() {
        "in" => Ok(&mut interface.acl_in),
        "out" => Ok(&mut interface.acl_out),
        _ => Err("Direction attendue : « in » ou « out »".into()),
    }
}

fn vlan_number(text: &str) -> Result<u16, String> {
    let number = text.parse().ok().filter(|id| (1..=4094).contains(id));
    number.ok_or_else(|| "Un VLAN a un numéro de 1 à 4094".into())
}

/// Place de la sous-interface, créée si elle manque.
fn sub_interface(router: &mut Router, port: u8, sub: u16) -> Option<usize> {
    if !router.interfaces.iter().any(|i| i.port == port) {
        return None;
    }
    let same = |i: &Interface| i.port == port && i.sub == Some(sub);
    Some(router.interfaces.iter().position(same).unwrap_or_else(|| {
        router.interfaces.push(Interface {
            port,
            sub: Some(sub),
            enabled: true,
            ..Interface::default()
        });
        router.interfaces.len() - 1
    }))
}
