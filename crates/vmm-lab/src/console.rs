//! Console d'un appareil : commandes à la manière de Cisco pour les switchs et
//! routeurs, de Windows pour les PC et serveurs. Les mots peuvent être abrégés.

use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::address::{Address, Address6};
use crate::engine::{Echo, Hop, Lab, Outcome};
use crate::filter::{Acl, Rule};
use crate::routing::{Eigrp, Neighbor, Ospf, OspfNetwork, Rip, Sharing, classful};
use crate::services::{WEB, web_result};
use crate::topology::{
    Device, End, Interface, Kind, NatPool, NatPorts, NatRule, NatSide, NatStatic, NatTarget, Pool,
    PortMode, Range, Route, Route6, Router, Svi, Switch,
};

type Answer = Result<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    User,
    Enabled,
    Config,
    /// Ports du switch, ou interfaces du routeur, réglés ensemble.
    Interface(Vec<usize>),
    Vlan(u16),
    /// Interface d'un switch dans ce VLAN.
    Svi(u16),
    /// Plage DHCP, puis liste de filtrage, désignées par leur nom.
    Pool(String),
    Acl(String),
    Rip,
    Ospf,
    Eigrp,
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

const USER: u16 = 1;
const ENABLED: u16 = 2;
const EXEC: u16 = USER | ENABLED;
const GLOBAL: u16 = 4;
const INTERFACE: u16 = 8;
const VLAN: u16 = 16;
const POOL: u16 = 32;
const ACL: u16 = 64;
const RIP: u16 = 128;
const OSPF: u16 = 256;
const EIGRP: u16 = 512;
const SVI: u16 = 1024;
const ROUTING: u16 = RIP | OSPF | EIGRP;
const CONFIG: u16 = GLOBAL | INTERFACE | VLAN | SVI | POOL | ACL | ROUTING;
const ANY: u16 = EXEC | CONFIG;

struct Command {
    on: u8,
    modes: u16,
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
    HOST, ANY, "ipv6 auto", "", "Prendre l'adresse IPv6 qu'annonce un routeur", Session::set_card6;
    HOST, ANY, "ipv6 _ _", "adresse/64 passerelle", "Régler l'adresse IPv6 et la passerelle", Session::set_card6;
    HOST, ANY, "ipv6 _", "adresse/64", "Régler l'adresse IPv6", Session::set_card6;
    HOST, ANY, "nslookup _", "nom", "Demander une adresse au serveur DNS", Session::lookup;
    HOST, ANY, "curl _", "http://adresse", "Afficher une page web", Session::curl;
    HOST, ANY, "arp -a", "", "Afficher les adresses MAC apprises", Session::arp;

    SWITCH, INTERFACE, "switchport mode access", "", "Port d'un seul VLAN", |s, lab, _| s.set_ports(lab, |p| p.trunk = false);
    SWITCH, INTERFACE, "switchport mode trunk", "", "Port qui transporte plusieurs VLAN", |s, lab, _| s.set_ports(lab, |p| p.trunk = true);
    SWITCH, INTERFACE, "switchport access vlan _", "numéro", "VLAN de ce port", Session::access_vlan;
    SWITCH, INTERFACE, "switchport trunk allowed vlan _", "10,20 ou all", "VLAN que laisse passer le trunk", Session::allow_vlans;
    SWITCH, SVI, "ip address _ _", "adresse masque", "Régler l'adresse du switch", Session::set_svi;
    SWITCH, SVI, "ip address _", "adresse/24", "Régler l'adresse du switch", Session::set_svi;
    SWITCH, SVI, "no ip address", "", "Retirer l'adresse", |s, lab, _| s.change_svi(lab, |svi| svi.address = None);
    SWITCH, SVI, "no shutdown", "", "Allumer l'interface", |s, lab, _| s.change_svi(lab, |svi| svi.enabled = true);
    SWITCH, SVI, "shutdown", "", "Éteindre l'interface", |s, lab, _| s.change_svi(lab, |svi| svi.enabled = false);
    ROUTER, INTERFACE, "ip address _ _", "adresse masque", "Régler l'adresse de l'interface", Session::set_address;
    ROUTER, INTERFACE, "ip address _", "adresse/24", "Régler l'adresse de l'interface", Session::set_address;
    ROUTER, INTERFACE, "no ip address", "", "Retirer l'adresse", Session::clear_address;
    ROUTER, INTERFACE, "ipv6 address _ link-local", "fe80::1", "Choisir l'adresse de lien local", Session::set_local6;
    ROUTER, INTERFACE, "ipv6 address _ eui-64", "réseau/64", "Adresse IPv6 complétée avec la MAC", |s, lab, args| s.add_address6(lab, args, true);
    ROUTER, INTERFACE, "ipv6 address _", "adresse/64", "Ajouter une adresse IPv6", |s, lab, args| s.add_address6(lab, args, false);
    ROUTER, INTERFACE, "no ipv6 address _ link-local", "fe80::1", "Revenir à l'adresse de lien local habituelle", |s, lab, _| s.change_interfaces(lab, |i| i.local6 = None);
    ROUTER, INTERFACE, "no ipv6 address _", "adresse/64", "Retirer cette adresse IPv6", Session::remove_address6;
    ROUTER, INTERFACE, "no ipv6 address", "", "Retirer toutes les adresses IPv6", |s, lab, _| s.change_interfaces(lab, |i| { i.addresses6.clear(); i.local6 = None; });
    ROUTER, INTERFACE, "ipv6 enable", "", "Parler IPv6, même sans adresse globale", |s, lab, _| s.change_interfaces(lab, |i| i.enabled6 = true);
    ROUTER, INTERFACE, "no ipv6 enable", "", "Ne plus parler IPv6 sans adresse globale", |s, lab, _| s.change_interfaces(lab, |i| i.enabled6 = false);
    ROUTER, INTERFACE, "ip access-group _ _", "liste in|out", "Filtrer ce qui entre ou sort ici", Session::filter;
    ROUTER, INTERFACE, "no ip access-group _ _", "liste in|out", "Ne plus filtrer", Session::unfilter;
    ROUTER, INTERFACE, "ip helper-address _", "adresse", "Transmettre les demandes DHCP à ce serveur", Session::set_helper;
    ROUTER, INTERFACE, "no ip helper-address", "", "Ne plus transmettre les demandes DHCP", Session::set_helper;
    ROUTER, INTERFACE, "ip nat inside", "", "Côté intérieur du NAT", |s, lab, _| s.set_side(lab, Some(NatSide::Inside));
    ROUTER, INTERFACE, "ip nat outside", "", "Côté extérieur du NAT", |s, lab, _| s.set_side(lab, Some(NatSide::Outside));
    ROUTER, INTERFACE, "no ip nat inside", "", "Hors du NAT", |s, lab, _| s.set_side(lab, None);
    ROUTER, INTERFACE, "no ip nat outside", "", "Hors du NAT", |s, lab, _| s.set_side(lab, None);
    ROUTER, INTERFACE, "ip ospf cost _", "nombre", "Coût de cette interface pour OSPF", Session::set_cost;
    ROUTER, INTERFACE, "no ip ospf cost", "", "Revenir au coût habituel", Session::set_cost;
    ROUTER, INTERFACE, "bandwidth _", "kbit/s", "Débit annoncé à OSPF et à EIGRP", |s, lab, args| s.set_speed(lab, args, |i| &mut i.bandwidth);
    ROUTER, INTERFACE, "no bandwidth", "", "Revenir au débit habituel", |s, lab, args| s.set_speed(lab, args, |i| &mut i.bandwidth);
    ROUTER, INTERFACE, "delay _", "dizaines de µs", "Délai annoncé à EIGRP", |s, lab, args| s.set_speed(lab, args, |i| &mut i.delay);
    ROUTER, INTERFACE, "no delay", "", "Revenir au délai habituel", |s, lab, args| s.set_speed(lab, args, |i| &mut i.delay);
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
    ROUTER, RIP, "version _", "1 ou 2", "Version de RIP : la 2 connaît les masques", Session::rip_version;
    ROUTER, RIP, "network _", "réseau", "Réseau à annoncer, comme 192.168.1.0", |s, lab, args| s.rip_network(lab, args, true);
    ROUTER, RIP, "no network _", "réseau", "Ne plus annoncer ce réseau", |s, lab, args| s.rip_network(lab, args, false);
    ROUTER, RIP, "auto-summary", "", "Résumer les sous-réseaux à leur classe", |s, lab, _| s.summarize(lab, true);
    ROUTER, RIP, "no auto-summary", "", "Annoncer chaque sous-réseau", |s, lab, _| s.summarize(lab, false);
    ROUTER, OSPF, "network _ _ area _", "réseau masque-inversé zone", "Interfaces qui participent", |s, lab, args| s.ospf_network(lab, args, true);
    ROUTER, OSPF, "no network _ _ area _", "réseau masque-inversé zone", "Retirer ces interfaces", |s, lab, args| s.ospf_network(lab, args, false);
    ROUTER, EIGRP, "network _ _", "réseau masque-inversé", "Interfaces qui participent", |s, lab, args| s.eigrp_network(lab, args, true);
    ROUTER, EIGRP, "network _", "réseau", "Interfaces qui participent", |s, lab, args| s.eigrp_network(lab, args, true);
    ROUTER, EIGRP, "no network _ _", "réseau masque-inversé", "Retirer ces interfaces", |s, lab, args| s.eigrp_network(lab, args, false);
    ROUTER, EIGRP, "no network _", "réseau", "Retirer ces interfaces", |s, lab, args| s.eigrp_network(lab, args, false);
    ROUTER, EIGRP, "eigrp router-id _", "adresse", "Identifiant de ce routeur", Session::eigrp_id;
    ROUTER, EIGRP, "no auto-summary", "", "Annoncer chaque sous-réseau (déjà le cas ici)", |_, _, _| Ok(String::new());
    ROUTER, ROUTING, "passive-interface *", "interface", "Ne rien annoncer par cette interface", |s, lab, args| s.set_passive(lab, args, true);
    ROUTER, ROUTING, "no passive-interface *", "interface", "Annoncer aussi par cette interface", |s, lab, args| s.set_passive(lab, args, false);
    ROUTER, RIP | OSPF, "default-information originate", "", "Annoncer une route par défaut", |s, lab, _| s.share(lab, |p| p.default_route = true);
    ROUTER, RIP | OSPF, "no default-information originate", "", "Ne plus annoncer de route par défaut", |s, lab, _| s.share(lab, |p| p.default_route = false);
    ROUTER, OSPF, "redistribute static subnets", "", "Annoncer les routes ajoutées à la main", |s, lab, _| s.share(lab, |p| p.statics = true);
    ROUTER, OSPF, "redistribute connected subnets", "", "Annoncer les réseaux reliés", |s, lab, _| s.share(lab, |p| p.connected = true);
    ROUTER, ROUTING, "redistribute static", "", "Annoncer les routes ajoutées à la main", |s, lab, _| s.share(lab, |p| p.statics = true);
    ROUTER, ROUTING, "redistribute connected", "", "Annoncer les réseaux reliés", |s, lab, _| s.share(lab, |p| p.connected = true);
    ROUTER, ROUTING, "no redistribute static", "", "Ne plus les annoncer", |s, lab, _| s.share(lab, |p| p.statics = false);
    ROUTER, ROUTING, "no redistribute connected", "", "Ne plus les annoncer", |s, lab, _| s.share(lab, |p| p.connected = false);

    CISCO, EXEC, "enable", "", "Passer en mode privilégié", |s, _, _| s.enter(Mode::Enabled);
    CISCO, ENABLED, "configure terminal", "", "Passer en mode de configuration", |s, _, _| s.enter(Mode::Config);
    CISCO, CONFIG, "interface range _", "fa0/1-4", "Régler plusieurs interfaces", Session::choose_interfaces;
    CISCO, CONFIG, "interface *", "nom", "Régler une interface", Session::choose_interfaces;
    ROUTER, CONFIG, "no interface *", "nom", "Supprimer une sous-interface ou une loopback", Session::remove_interface;
    SWITCH, CONFIG, "no interface *", "vlan 10", "Retirer l'adresse du switch dans ce VLAN", Session::remove_svi;
    SWITCH, CONFIG, "ip default-gateway _", "adresse", "Routeur par lequel le switch répond au loin", Session::set_gateway;
    SWITCH, CONFIG, "no ip default-gateway", "", "Retirer la passerelle", Session::set_gateway;
    SWITCH, CONFIG, "vlan _", "numéro", "Créer un VLAN et le régler", Session::choose_vlan;
    SWITCH, CONFIG, "no vlan _", "numéro", "Supprimer un VLAN", Session::remove_vlan;
    ROUTER, CONFIG, "router rip", "", "Apprendre les routes par RIP", Session::open_rip;
    ROUTER, CONFIG, "no router rip", "", "Arrêter RIP", Session::close_rip;
    ROUTER, CONFIG, "router ospf _", "numéro", "Apprendre les routes par OSPF", Session::open_ospf;
    ROUTER, CONFIG, "no router ospf _", "numéro", "Arrêter OSPF", Session::close_ospf;
    ROUTER, CONFIG, "router eigrp _", "numéro", "Apprendre les routes par EIGRP", Session::open_eigrp;
    ROUTER, CONFIG, "no router eigrp _", "numéro", "Arrêter EIGRP", Session::close_eigrp;
    // Après « router rip », dont « router » est aussi l'abréviation.
    ROUTER, OSPF, "router-id _", "adresse", "Identifiant de ce routeur", Session::ospf_id;
    ROUTER, CONFIG, "ip nat pool _ _ _ netmask _", "nom première dernière masque", "Adresses publiques à donner", Session::add_nat_pool;
    ROUTER, CONFIG, "no ip nat pool _", "nom", "Supprimer ces adresses", Session::remove_nat_pool;
    ROUTER, CONFIG, "ip nat inside source static tcp _ _ _ _", "adresse port publique port", "Rediriger un port vers l'intérieur", |s, lab, args| s.nat_static(lab, args, Some(true), true);
    ROUTER, CONFIG, "ip nat inside source static udp _ _ _ _", "adresse port publique port", "Rediriger un port vers l'intérieur", |s, lab, args| s.nat_static(lab, args, Some(false), true);
    ROUTER, CONFIG, "ip nat inside source static _ _", "adresse publique", "Adresse publique d'un appareil", |s, lab, args| s.nat_static(lab, args, None, true);
    ROUTER, CONFIG, "no ip nat inside source static tcp _ _ _ _", "adresse port publique port", "Ne plus rediriger", |s, lab, args| s.nat_static(lab, args, Some(true), false);
    ROUTER, CONFIG, "no ip nat inside source static udp _ _ _ _", "adresse port publique port", "Ne plus rediriger", |s, lab, args| s.nat_static(lab, args, Some(false), false);
    ROUTER, CONFIG, "no ip nat inside source static _ _", "adresse publique", "Retirer cette adresse publique", |s, lab, args| s.nat_static(lab, args, None, false);
    ROUTER, CONFIG, "ip nat inside source list _ interface _ overload", "liste interface", "Partager l'adresse d'une interface", |s, lab, args| s.add_nat_rule(lab, args, true, true);
    ROUTER, CONFIG, "ip nat inside source list _ pool _ overload", "liste plage", "Partager les adresses d'une plage", |s, lab, args| s.add_nat_rule(lab, args, false, true);
    ROUTER, CONFIG, "ip nat inside source list _ pool _", "liste plage", "Donner une adresse publique à chacun", |s, lab, args| s.add_nat_rule(lab, args, false, false);
    ROUTER, CONFIG, "no ip nat inside source list _", "liste", "Ne plus traduire ces adresses", Session::remove_nat_rule;
    ROUTER, CONFIG, "no ip nat inside source list _ *", "liste …", "Ne plus traduire ces adresses", Session::remove_nat_rule;
    ROUTER, CONFIG, "ip route _ _ _ _", "réseau masque passerelle distance", "Ajouter une route de secours", Session::add_route;
    ROUTER, CONFIG, "ip route _ _ _", "réseau masque passerelle", "Ajouter une route", Session::add_route;
    ROUTER, CONFIG, "ip route _ _", "réseau/24 passerelle", "Ajouter une route", Session::add_route;
    ROUTER, CONFIG, "no ip route _ _ _ _", "réseau masque passerelle distance", "Retirer une route", Session::remove_route;
    ROUTER, CONFIG, "no ip route _ _ _", "réseau masque passerelle", "Retirer une route", Session::remove_route;
    ROUTER, CONFIG, "no ip route _ _", "réseau/24 passerelle", "Retirer une route", Session::remove_route;
    ROUTER, CONFIG, "ipv6 unicast-routing", "", "Transmettre l'IPv6, et l'annoncer aux appareils", |s, lab, _| { s.router(lab)?.unicast6 = true; Ok(String::new()) };
    ROUTER, CONFIG, "no ipv6 unicast-routing", "", "Ne plus transmettre l'IPv6", |s, lab, _| { s.router(lab)?.unicast6 = false; Ok(String::new()) };
    ROUTER, CONFIG, "ipv6 route _ _ _", "réseau/64 interface passerelle", "Ajouter une route IPv6", Session::add_route6;
    ROUTER, CONFIG, "ipv6 route _ _", "réseau/64 passerelle", "Ajouter une route IPv6", Session::add_route6;
    ROUTER, CONFIG, "no ipv6 route _ _ _", "réseau/64 interface passerelle", "Retirer une route IPv6", Session::remove_route6;
    ROUTER, CONFIG, "no ipv6 route _ _", "réseau/64 passerelle", "Retirer une route IPv6", Session::remove_route6;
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

    CISCO, EXEC, "ping _", "adresse", "Tester la liaison avec une adresse", Session::ping;
    CISCO, EXEC, "traceroute _", "adresse", "Lister les routeurs traversés", Session::trace;
    CISCO, ENABLED, "show running-config", "", "Configuration complète", Session::running_config;
    SWITCH, EXEC, "show vlan brief", "", "VLAN et leurs ports", Session::show_vlans;
    SWITCH, EXEC, "show vlan", "", "VLAN et leurs ports", Session::show_vlans;
    SWITCH, EXEC, "show mac address-table", "", "Adresses MAC apprises", Session::show_macs;
    SWITCH, EXEC, "show interfaces trunk", "", "Trunks", Session::show_trunks;
    SWITCH, EXEC, "show interfaces status", "", "État des ports", Session::show_ports;
    SWITCH, EXEC, "show spanning-tree", "", "Ports coupés pour éviter les boucles", Session::show_tree;
    CISCO, EXEC, "show ip interface brief", "", "Adresses et état des interfaces", Session::show_addresses;
    ROUTER, EXEC, "show ip route", "", "Table de routage", Session::show_routes;
    ROUTER, EXEC, "show ip protocols", "", "Réglages de RIP, d'OSPF et d'EIGRP", Session::show_protocols;
    ROUTER, EXEC, "show ip ospf neighbor", "", "Routeurs voisins par OSPF", Session::show_neighbors;
    ROUTER, EXEC, "show ip eigrp neighbors", "", "Routeurs voisins par EIGRP", Session::show_eigrp;
    ROUTER, EXEC, "show ip nat translations", "", "Adresses traduites", Session::show_translations;
    ROUTER, EXEC, "show ip nat statistics", "", "Réglages et activité du NAT", Session::show_nat;
    ROUTER, ENABLED, "clear ip nat translation _", "*", "Oublier les traductions", Session::clear_translations;
    ROUTER, EXEC, "show ip dhcp binding", "", "Adresses données par le DHCP", Session::show_bindings;
    ROUTER, EXEC, "show ipv6 interface brief", "", "Adresses IPv6 des interfaces", Session::show_addresses6;
    ROUTER, EXEC, "show ipv6 route", "", "Table de routage IPv6", Session::show_routes6;
    ROUTER, EXEC, "show ipv6 neighbors", "", "Adresses MAC apprises en IPv6", Session::show_neighbors6;
    ROUTER, EXEC, "show access-lists", "", "Listes de filtrage et paquets concernés", Session::show_acls;
    CISCO, EXEC, "show arp", "", "Adresses MAC apprises", Session::arp;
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
    // « ip » est un mot entier, pas le début de celui-ci.
    if full == "ipv6" && word.len() < 3 {
        return false;
    }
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

fn parse_ip6(text: &str) -> Result<Ipv6Addr, String> {
    text.parse()
        .map_err(|_| format!("« {text} » n'est pas une adresse IPv6"))
}

fn join(numbers: &[u16]) -> String {
    let texts: Vec<_> = numbers.iter().map(u16::to_string).collect();
    texts.join(",")
}

/// Nom entier d'une interface, depuis son nom court.
fn long_name(name: &str) -> String {
    match name.strip_prefix("Lo") {
        Some(number) => format!("Loopback{number}"),
        None => name.replacen('G', "GigabitEthernet", 1),
    }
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
            (_, Mode::Interface(_) | Mode::Svi(_)) => "(config-if)#",
            (_, Mode::Vlan(_)) => "(config-vlan)#",
            (_, Mode::Pool(_)) => "(dhcp-config)#",
            (Kind::Router(router), Mode::Acl(name)) => match router.acl(name) {
                Some(acl) if acl.extended => "(config-ext-nacl)#",
                _ => "(config-std-nacl)#",
            },
            (_, Mode::Acl(_)) => "#",
            (_, Mode::Rip | Mode::Ospf | Mode::Eigrp) => "(config-router)#",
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
            Mode::Rip => RIP,
            Mode::Ospf => OSPF,
            Mode::Eigrp => EIGRP,
            Mode::Svi(_) => SVI,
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
            (Mode::Rip, Some(Kind::Router(router))) => router.rip.is_some(),
            (Mode::Ospf, Some(Kind::Router(router))) => router.ospf.is_some(),
            (Mode::Eigrp, Some(Kind::Router(router))) => router.eigrp.is_some(),
            (Mode::Svi(vlan), Some(Kind::Switch(switch))) => {
                switch.svis.iter().any(|svi| svi.vlan == *vlan)
            }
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
            _ => Mode::Config,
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
        let six = lab.card6(self.device).map_or_else(String::new, |card| {
            let mut text = format!("\n   Adresse IPv6 de lien local : {}", card.local);
            if let Some(address) = card.address {
                let origin = if card.auto { " (automatique)" } else { "" };
                let _ = write!(text, "\n   Adresse IPv6 . . . . . . . : {address}{origin}");
            }
            if let Some(gateway) = card.gateway {
                let _ = write!(text, "\n   Passerelle IPv6. . . . . . : {gateway}");
            }
            text
        });
        let Some(address) = card.address else {
            let text = match card.auto {
                true => {
                    "Aucune adresse IPv4 : aucun serveur DHCP n'a répondu.\n\
                     Réessayez avec « ipconfig /renew »."
                }
                false => "Aucune adresse IPv4. Réglez-la dans le volet, ou avec « ip ».",
            };
            return Ok(text.to_owned() + &six);
        };
        let or_none = |ip: Option<Ipv4Addr>| ip.map_or("aucun".into(), |ip| ip.to_string());
        Ok(format!(
            "   DHCP activé. . . . . . . . : {}\n   Adresse IPv4 . . . . . . . : {}\n   \
             Masque de sous-réseau. . . : {}\n   Passerelle par défaut. . . : {}\n   \
             Serveur DNS. . . . . . . . : {}\n   Adresse physique . . . . . : {}{six}",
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

    /// Sans adresse, celle d'un routeur sert.
    fn set_card6(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let address = args.first().map(|text| text.parse()).transpose()?;
        let gateway = args.get(1).map(|text| parse_ip6(text)).transpose()?;
        if let Some(card) = self.device(lab)?.kind.card_mut() {
            (card.address6, card.gateway6) = (address, gateway);
        }
        Ok(String::new())
    }

    fn use_dhcp(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        if let Some(card) = self.device(lab)?.kind.card_mut() {
            *card = crate::Pc {
                auto: true,
                address6: card.address6,
                gateway6: card.gateway6,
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
    fn find(&mut self, lab: &mut Lab, text: &str) -> Result<IpAddr, String> {
        if let Ok(ip) = text.parse() {
            return Ok(ip);
        }
        if lab.card(self.device).is_none() {
            return parse_ip(text).map(IpAddr::V4);
        }
        let (mut echo, found) = lab.resolve(self.device, text)?;
        if let Some(ip) = found {
            return Ok(ip.into());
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
        let IpAddr::V4(to) = self.find(lab, host)? else {
            return Err("Les pages web ne se lisent ici qu'en IPv4".into());
        };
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
        let cisco = matches!(self.device(lab)?.kind, Kind::Router(_) | Kind::Switch(_));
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
                if let Some(vlan) = port_number(&text, "vlan", "") {
                    let vlan = vlan_number(vlan)?;
                    switch.open_svi(vlan);
                    return self.enter(Mode::Svi(vlan));
                }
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
                if let Some(number) = port_number(&text, "loopback", "") {
                    let number = number.parse().map_err(|_| unknown())?;
                    let place = router.open_loopback(number);
                    return self.enter(Mode::Interface(vec![place]));
                }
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
        let router = self.router(lab)?;
        let wanted = short_name(&args[0]);
        let can_go = |i: &Interface| i.sub.is_some() || i.loopback.is_some();
        let place = router
            .interfaces
            .iter()
            .position(|i| can_go(i) && Some(i.name()) == wanted);
        let place =
            place.ok_or("Seule une sous-interface ou une loopback existante se supprime")?;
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

    /// Change l'interface du switch que règle ce mode.
    fn change_svi(&mut self, lab: &mut Lab, change: impl FnOnce(&mut Svi)) -> Answer {
        if let Mode::Svi(vlan) = self.mode {
            change(self.switch(lab)?.open_svi(vlan));
        }
        Ok(String::new())
    }

    fn set_svi(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let Mode::Svi(vlan) = self.mode else {
            return Err("réservé à une interface vlan".into());
        };
        let switch = self.switch(lab)?;
        switch.set_address(vlan, args.join(" ").parse()?)?;
        Ok(match switch.has_vlan(vlan) {
            true => String::new(),
            false => format!("Sans effet tant que le VLAN {vlan} n'existe pas"),
        })
    }

    fn remove_svi(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let vlan = port_number(&args[0].to_lowercase(), "vlan", "").map(vlan_number);
        let vlan = vlan.ok_or("Seule une interface vlan se supprime")??;
        let svis = &mut self.switch(lab)?.svis;
        let place = svis.iter().position(|svi| svi.vlan == vlan);
        svis.remove(place.ok_or("Cette interface n'existe pas")?);
        self.enter(Mode::Config)
    }

    fn set_gateway(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let gateway = args.first().map(|ip| parse_ip(ip)).transpose()?;
        self.switch(lab)?.gateway = gateway;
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
        let address = interface.parse_address(&args.join(" "))?;
        router.set_address(index, address)?;
        Ok(String::new())
    }

    fn change_interfaces(&mut self, lab: &mut Lab, change: impl Fn(&mut Interface)) -> Answer {
        let list = self.chosen();
        let router = self.router(lab)?;
        for index in list {
            change(&mut router.interfaces[index]);
        }
        Ok(String::new())
    }

    fn add_address6(&mut self, lab: &mut Lab, args: &[String], complete: bool) -> Answer {
        let index = self.one_interface()?;
        let device = self.device;
        let router = self.router(lab)?;
        let address: Address6 = match complete {
            true => {
                let network: crate::Subnet6 = args[0].parse()?;
                if network.prefix_len() != 64 {
                    return Err("« eui-64 » demande un réseau en /64".into());
                }
                network.complete(crate::Mac::of(device, router.interfaces[index].port))
            }
            false => args[0].parse()?,
        };
        router.add_address6(index, address)?;
        Ok(String::new())
    }

    fn remove_address6(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let address: Address6 = args[0].parse()?;
        self.change_interfaces(lab, |i| i.addresses6.retain(|other| *other != address))
    }

    fn set_local6(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let ip = parse_ip6(&args[0])?;
        if !ip.is_unicast_link_local() {
            return Err("Une adresse de lien local commence par fe80".into());
        }
        self.change_interfaces(lab, |i| i.local6 = Some(ip))
    }

    /// `réseau [interface] passerelle`.
    fn route6(&self, lab: &mut Lab, args: &[String]) -> Result<Route6, String> {
        let interface = match args {
            [_, name, _] => Some(interface_name(self.router(lab)?, name)?),
            _ => None,
        };
        Ok(Route6 {
            to: args[0].parse()?,
            via: parse_ip6(&args[args.len() - 1])?,
            interface,
        })
    }

    fn add_route6(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let route = self.route6(lab, args)?;
        let router = self.router(lab)?;
        router.add_route6(route)?;
        Ok(match router.unicast6 {
            true => String::new(),
            false => "Il manque « ipv6 unicast-routing » pour transmettre l'IPv6".into(),
        })
    }

    fn remove_route6(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let route = self.route6(lab, args)?;
        let routes = &mut self.router(lab)?.routes6;
        let place = routes.iter().position(|other| *other == route);
        routes.remove(place.ok_or("Cette route n'existe pas")?);
        Ok(String::new())
    }

    fn show_addresses6(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let device = self.device;
        let interfaces = self.router(lab)?.interfaces.clone();
        let lines = interfaces.iter().map(|interface| {
            let state = match (interface.enabled, lab.topology.is_ready(device, interface)) {
                (false, _) => "administratively down",
                (true, false) => "down",
                (true, true) => "up",
            };
            let mut text = format!("{:<26}{state}", long_name(&interface.name()));
            if !interface.speaks6() {
                text += "\n    unassigned";
                return text;
            }
            let _ = write!(text, "\n    {}", interface.local_address(device));
            for address in &interface.addresses6 {
                let _ = write!(text, "\n    {}", address.ip());
            }
            text
        });
        Ok(lines.collect::<Vec<_>>().join("\n"))
    }

    fn show_routes6(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let forwards = self.router(lab)?.unicast6;
        let mut text = String::from("C : relié directement, S : route ajoutée");
        if !forwards {
            text += "\nCe routeur ne transmet pas l'IPv6 : « ipv6 unicast-routing » l'active";
        }
        let mut routes = lab.routes6(self.device);
        routes.sort_by_key(|known| (known.via.is_some(), known.to));
        for known in routes {
            let (to, interface) = (known.to, known.interface);
            let _ = match known.via {
                None => write!(text, "\nC    {to}, {interface}"),
                Some(via) => write!(text, "\nS    {to} [1/0] via {via}, {interface}"),
            };
        }
        Ok(text)
    }

    fn show_neighbors6(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let interfaces = self.router(lab)?.interfaces.clone();
        let table = lab.neighbors6(self.device);
        if table.is_empty() {
            return Ok("Aucune adresse apprise : lancez un ping.".into());
        }
        let mut text = format!("{:<40}{:<20}Interface", "IPv6 Address", "MAC");
        for (ip, mac, place) in table {
            let name = interfaces.get(place).map(Interface::name);
            let (ip, mac) = (ip.to_string(), mac.to_string());
            let _ = write!(text, "\n{ip:<40}{mac:<20}{}", name.unwrap_or_default());
        }
        Ok(text)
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
        let is_distance = |text: &&String| text.parse::<u16>().is_ok();
        let distance = args.last().filter(is_distance);
        let args = &args[..args.len() - usize::from(distance.is_some())];
        let distance = distance.map(|text| text.parse().ok().filter(|d| *d > 0));
        let distance = match distance {
            Some(None) => return Err("Distance attendue : de 1 à 255".into()),
            distance => distance.flatten().filter(|distance| *distance != 1),
        };
        let (via, to) = args.split_last().ok_or("Commande incomplète")?;
        Ok(Route {
            to: to.join(" ").parse()?,
            via: parse_ip(via)?,
            distance,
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
        routes.retain(|r| (r.to, r.via) != (route.to, route.via));
        match routes.len() == count {
            true => Err("Cette route n'existe pas".into()),
            false => Ok(String::new()),
        }
    }

    // --- Routage dynamique ---

    fn open_rip(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        self.router(lab)?.rip.get_or_insert_default();
        self.enter(Mode::Rip)
    }

    fn close_rip(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        self.router(lab)?.rip = None;
        self.enter(Mode::Config)
    }

    fn open_ospf(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let process = args[0].parse().ok().filter(|number| *number > 0);
        let process = process.ok_or("Numéro attendu : de 1 à 65535")?;
        let ospf = &mut self.router(lab)?.ospf;
        if let Some(other) = ospf.as_ref().filter(|ospf| ospf.process != process) {
            let other = other.process;
            return Err(format!(
                "Un seul OSPF par routeur ici, et le {other} existe déjà"
            ));
        }
        ospf.get_or_insert_default().process = process;
        self.enter(Mode::Ospf)
    }

    fn close_ospf(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let ospf = &mut self.router(lab)?.ospf;
        let is_it = |ospf: &mut Ospf| args[0].parse() == Ok(ospf.process);
        ospf.take_if(is_it).ok_or("Cet OSPF n'existe pas")?;
        self.enter(Mode::Config)
    }

    fn rip<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Rip, String> {
        let rip = self.router(lab)?.rip.as_mut();
        rip.ok_or_else(|| "RIP a été arrêté".into())
    }

    fn ospf<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Ospf, String> {
        let ospf = self.router(lab)?.ospf.as_mut();
        ospf.ok_or_else(|| "OSPF a été arrêté".into())
    }

    fn eigrp<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Eigrp, String> {
        let eigrp = self.router(lab)?.eigrp.as_mut();
        eigrp.ok_or_else(|| "EIGRP a été arrêté".into())
    }

    fn open_eigrp(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let system = args[0].parse().ok().filter(|number| *number > 0);
        let system = system.ok_or("Numéro attendu : de 1 à 65535")?;
        let eigrp = &mut self.router(lab)?.eigrp;
        if let Some(other) = eigrp.as_ref().filter(|eigrp| eigrp.system != system) {
            let other = other.system;
            return Err(format!(
                "Un seul EIGRP par routeur ici, et le {other} existe déjà"
            ));
        }
        eigrp.get_or_insert_default().system = system;
        self.enter(Mode::Eigrp)
    }

    fn close_eigrp(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let eigrp = &mut self.router(lab)?.eigrp;
        let is_it = |eigrp: &mut Eigrp| args[0].parse() == Ok(eigrp.system);
        eigrp.take_if(is_it).ok_or("Cet EIGRP n'existe pas")?;
        self.enter(Mode::Config)
    }

    fn eigrp_id(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        self.eigrp(lab)?.router_id = Some(parse_ip(&args[0])?);
        Ok(String::new())
    }

    /// Sans masque inversé, c'est la classe entière.
    fn eigrp_network(&mut self, lab: &mut Lab, args: &[String], add: bool) -> Answer {
        let ip = parse_ip(&args[0])?;
        let network = match args.get(1) {
            Some(wildcard) => wildcard_range(ip, wildcard)?,
            None => classful(ip),
        };
        let networks = &mut self.eigrp(lab)?.networks;
        let count = networks.len();
        networks.retain(|other| *other != network);
        if add {
            networks.push(network);
        } else if networks.len() == count {
            return Err("Ce réseau n'y est pas".into());
        }
        Ok(String::new())
    }

    fn rip_version(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let version = args[0].parse().ok().filter(|v| matches!(v, 1 | 2));
        self.rip(lab)?.version = Some(version.ok_or("Version attendue : 1 ou 2")?);
        Ok(String::new())
    }

    fn rip_network(&mut self, lab: &mut Lab, args: &[String], add: bool) -> Answer {
        let typed = parse_ip(&args[0])?;
        let network = classful(typed).ip();
        let networks = &mut self.rip(lab)?.networks;
        let known = networks.contains(&network);
        match add {
            true if !known => networks.push(network),
            true => {}
            false if known => networks.retain(|other| *other != network),
            false => return Err("Ce réseau n'y est pas".into()),
        }
        Ok(match network == typed {
            true => String::new(),
            false => format!("RIP raisonne par classe : c'est {network} qui est retenu"),
        })
    }

    fn summarize(&mut self, lab: &mut Lab, on: bool) -> Answer {
        let rip = self.rip(lab)?;
        rip.auto_summary = on;
        Ok(match !on && rip.version != Some(2) {
            true => "Sans effet avant « version 2 » : la 1 ne transmet pas les masques".into(),
            false => String::new(),
        })
    }

    fn ospf_id(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        self.ospf(lab)?.router_id = Some(parse_ip(&args[0])?);
        Ok(String::new())
    }

    fn ospf_network(&mut self, lab: &mut Lab, args: &[String], add: bool) -> Answer {
        let range = wildcard_range(parse_ip(&args[0])?, &args[1])?;
        // Une zone peut s'écrire comme une adresse.
        let area = args[2]
            .parse()
            .or_else(|_| parse_ip(&args[2]).map(u32::from));
        let area = area.map_err(|_| "Zone attendue, comme 0")?;
        let network = OspfNetwork { range, area };
        let networks = &mut self.ospf(lab)?.networks;
        let count = networks.len();
        networks.retain(|other| match add {
            true => other.range != range,
            false => *other != network,
        });
        if add {
            networks.push(network);
        } else if networks.len() == count {
            return Err("Ce réseau n'y est pas".into());
        }
        Ok(String::new())
    }

    fn sharing<'a>(&self, lab: &'a mut Lab) -> Result<&'a mut Sharing, String> {
        match self.mode {
            Mode::Rip => Ok(&mut self.rip(lab)?.sharing),
            Mode::Eigrp => Ok(&mut self.eigrp(lab)?.sharing),
            _ => Ok(&mut self.ospf(lab)?.sharing),
        }
    }

    fn share(&mut self, lab: &mut Lab, set: impl FnOnce(&mut Sharing)) -> Answer {
        set(self.sharing(lab)?);
        Ok(String::new())
    }

    fn set_passive(&mut self, lab: &mut Lab, args: &[String], on: bool) -> Answer {
        let name = interface_name(self.router(lab)?, &args[0])?;
        let passive = &mut self.sharing(lab)?.passive;
        passive.retain(|other| *other != name);
        passive.extend(on.then_some(name));
        Ok(String::new())
    }

    fn set_cost(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let cost = args
            .first()
            .map(|text| text.parse().ok().filter(|c| *c > 0));
        if cost == Some(None) {
            return Err("Coût attendu : de 1 à 65535".into());
        }
        let list = self.chosen();
        let router = self.router(lab)?;
        for index in list {
            router.interfaces[index].ospf_cost = cost.flatten();
        }
        Ok(String::new())
    }

    /// Débit ou délai annoncé par ces interfaces.
    fn set_speed(
        &mut self,
        lab: &mut Lab,
        args: &[String],
        place: fn(&mut Interface) -> &mut Option<u32>,
    ) -> Answer {
        let value = args.first().map(|text| {
            let value = text.parse().ok();
            value.filter(|value| (1..=10_000_000).contains(value))
        });
        if value == Some(None) {
            return Err("Nombre attendu : de 1 à 10000000".into());
        }
        let list = self.chosen();
        let router = self.router(lab)?;
        for index in list {
            *place(&mut router.interfaces[index]) = value.flatten();
        }
        Ok(String::new())
    }

    fn show_protocols(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let router = self.router(lab)?;
        let mut text = String::new();
        let list = |title: &str, items: Vec<String>| match items.is_empty() {
            true => String::new(),
            false => format!("  {title} {}\n", items.join(", ")),
        };
        if let Some(rip) = &router.rip {
            let version = rip
                .version
                .map_or("1".into(), |version| version.to_string());
            let summary = if rip.auto_summary { "oui" } else { "non" };
            let _ = writeln!(text, "RIP, version {version}");
            let _ = writeln!(text, "  Résumé par classe : {summary}");
            let networks = rip.networks.iter().map(ToString::to_string);
            text += &list("Réseaux :", networks.collect());
            text += &list("Interfaces passives :", rip.sharing.passive.clone());
        }
        if let Some(ospf) = &router.ospf {
            let _ = writeln!(text, "OSPF {}", ospf.process);
            let id = ospf.router_id.map(|id| id.to_string());
            text += &list("Identifiant :", id.into_iter().collect());
            let networks = ospf.networks.iter();
            let networks = networks.map(|n| format!("{} zone {}", n.range, n.area));
            text += &list("Réseaux :", networks.collect());
            text += &list("Interfaces passives :", ospf.sharing.passive.clone());
        }
        if let Some(eigrp) = &router.eigrp {
            let _ = writeln!(text, "EIGRP {}", eigrp.system);
            let id = eigrp.router_id.map(|id| id.to_string());
            text += &list("Identifiant :", id.into_iter().collect());
            let networks = eigrp.networks.iter().map(ToString::to_string);
            text += &list("Réseaux :", networks.collect());
            text += &list("Interfaces passives :", eigrp.sharing.passive.clone());
        }
        Ok(match text.is_empty() {
            true => "Aucun routage dynamique.".into(),
            false => text.trim_end().to_owned(),
        })
    }

    fn show_neighbors(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let neighbors = lab.neighbors(self.device);
        if neighbors.is_empty() {
            return Ok(
                "Aucun voisin : il faut le même réseau et la même zone des deux côtés.".into(),
            );
        }
        let (id, state) = ("Neighbor ID", "State");
        let mut text = format!("{id:<17}{state:<14}{:<17}Interface", "Address");
        for neighbor in neighbors {
            let (id, address) = (neighbor.id.to_string(), neighbor.address.to_string());
            let (role, interface) = (neighbor.role, neighbor.interface);
            let _ = write!(text, "\n{id:<17}{role:<14}{address:<17}{interface}");
        }
        Ok(text)
    }

    fn show_eigrp(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let neighbors = lab.eigrp_neighbors(self.device);
        if neighbors.is_empty() {
            return Ok(
                "Aucun voisin : il faut le même réseau et le même numéro des deux côtés.".into(),
            );
        }
        let mut text = format!("{:<17}{:<17}Interface", "Address", "Router ID");
        for Neighbor {
            id,
            address,
            interface,
            ..
        } in neighbors
        {
            let (id, address) = (id.to_string(), address.to_string());
            let _ = write!(text, "\n{address:<17}{id:<17}{interface}");
        }
        Ok(text)
    }

    // --- Traduction d'adresses ---

    fn set_side(&mut self, lab: &mut Lab, side: Option<NatSide>) -> Answer {
        let list = self.chosen();
        let router = self.router(lab)?;
        list.iter().for_each(|&i| router.interfaces[i].nat = side);
        Ok(String::new())
    }

    fn add_nat_pool(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let range: Range = args[1..3].join("-").parse()?;
        let mask = parse_ip(&args[3])?;
        // Vérifie aussi que le masque en est un.
        let network = crate::Subnet::with_wildcard(range.first, !mask);
        let network = network.ok_or_else(|| format!("{mask} n'est pas un masque"))?;
        if !network.contains(range.last) {
            return Err(format!("Ces adresses ne tiennent pas dans {network}"));
        }
        let pool = NatPool {
            name: args[0].clone(),
            mask,
            range,
        };
        let pools = &mut self.router(lab)?.nat.pools;
        pools.retain(|other| other.name != pool.name);
        pools.push(pool);
        Ok(String::new())
    }

    fn remove_nat_pool(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let pools = &mut self.router(lab)?.nat.pools;
        let place = pools.iter().position(|pool| pool.name == args[0]);
        pools.remove(place.ok_or("Cette plage n'existe pas")?);
        Ok(String::new())
    }

    /// `tcp` est absent si l'adresse entière est donnée.
    fn nat_static(
        &mut self,
        lab: &mut Lab,
        args: &[String],
        tcp: Option<bool>,
        add: bool,
    ) -> Answer {
        let port = |text: &str| crate::filter::parse_port(&text.to_lowercase());
        let fixed = match tcp {
            Some(tcp) => NatStatic {
                local: parse_ip(&args[0])?,
                global: parse_ip(&args[2])?,
                ports: Some(NatPorts {
                    tcp,
                    local: port(&args[1])?,
                    global: port(&args[3])?,
                }),
            },
            None => NatStatic {
                local: parse_ip(&args[0])?,
                global: parse_ip(&args[1])?,
                ports: None,
            },
        };
        let statics = &mut self.router(lab)?.nat.statics;
        let place = statics.iter().position(|other| *other == fixed);
        if !add {
            statics.remove(place.ok_or("Cette traduction n'existe pas")?);
            return Ok(String::new());
        }
        let public = |s: &NatStatic| (s.global, s.ports.map(|p| (p.tcp, p.global)));
        if statics.iter().any(|other| public(other) == public(&fixed)) && place.is_none() {
            return Err(format!("{} sert déjà à une autre traduction", fixed.global));
        }
        if place.is_none() {
            statics.push(fixed);
        }
        Ok(String::new())
    }

    fn add_nat_rule(
        &mut self,
        lab: &mut Lab,
        args: &[String],
        by_interface: bool,
        overload: bool,
    ) -> Answer {
        let router = self.router(lab)?;
        let to = match by_interface {
            true => NatTarget::Interface(interface_name(router, &args[1])?),
            false => NatTarget::Pool(args[1].clone()),
        };
        let mut missing = Vec::new();
        if router.acl(&args[0]).is_none() {
            missing.push(format!("la liste {}", args[0]));
        }
        if !by_interface && router.nat.pools.iter().all(|pool| pool.name != args[1]) {
            missing.push(format!("la plage {}", args[1]));
        }
        router.nat.rules.retain(|rule| rule.list != args[0]);
        router.nat.rules.push(NatRule {
            list: args[0].clone(),
            overload,
            to,
        });
        Ok(match missing.is_empty() {
            true => String::new(),
            false => format!("Sans effet tant que manque : {}", missing.join(" et ")),
        })
    }

    fn remove_nat_rule(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        let rules = &mut self.router(lab)?.nat.rules;
        let place = rules.iter().position(|rule| rule.list == args[0]);
        rules.remove(place.ok_or("Cette liste ne sert pas au NAT")?);
        Ok(String::new())
    }

    fn show_translations(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let statics = self.router(lab)?.nat.statics.clone();
        let table = lab.translations(self.device);
        let line = |protocol: &str, [global, local, outside]: [String; 3]| {
            format!("\n{protocol:<5}{global:<23}{local:<23}{outside}")
        };
        let none = || "---".to_owned();
        let full = |(ip, port): (Ipv4Addr, u16)| format!("{ip}:{port}");
        let mut text = String::new();
        for NatStatic {
            local,
            global,
            ports,
        } in &statics
        {
            text += &match ports {
                Some(ports) => {
                    let (global, local) = ((*global, ports.global), (*local, ports.local));
                    line(ports.protocol(), [full(global), full(local), none()])
                }
                None => line("---", [global.to_string(), local.to_string(), none()]),
            };
        }
        for (local, global) in &table.addresses {
            text += &line("---", [global.to_string(), local.to_string(), none()]);
        }
        for flow in &table.flows {
            let speakers = [flow.global, flow.local, flow.outside].map(full);
            text += &line(flow.protocol, speakers);
        }
        if text.is_empty() {
            return Ok("Aucune traduction : lancez un ping vers l'extérieur.".into());
        }
        let titles = ["Inside global", "Inside local", "Outside"].map(String::from);
        Ok(line("Pro", titles).trim_start().to_owned() + &text)
    }

    fn show_nat(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let router = self.router(lab)?.clone();
        let table = lab.translations(self.device);
        let (fixed, lent) = (router.nat.statics.len(), table.addresses.len());
        let shared = table.flows.len();
        let sides = |side| {
            let chosen = router.interfaces.iter().filter(|i| i.nat == Some(side));
            let names: Vec<_> = chosen.map(Interface::name).collect();
            match names.is_empty() {
                true => "aucune".into(),
                false => names.join(", "),
            }
        };
        let (inside, outside) = (sides(NatSide::Inside), sides(NatSide::Outside));
        let mut text = format!(
            "Traductions : {} ({fixed} fixes, {lent} d'une plage, {shared} en partage)\n\
             Interfaces extérieures : {outside}\nInterfaces intérieures : {inside}\n\
             Paquets traduits : {}",
            fixed + lent + shared,
            table.hits
        );
        for rule in &router.nat.rules {
            let _ = write!(text, "\n{}", nat_rule(rule));
        }
        Ok(text)
    }

    fn clear_translations(&mut self, lab: &mut Lab, args: &[String]) -> Answer {
        if args[0] != "*" {
            return Err("Seul « * », pour toutes, est possible ici".into());
        }
        lab.forget_translations(self.device);
        Ok(String::new())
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

    fn show_addresses(&mut self, lab: &mut Lab, _: &[String]) -> Answer {
        let device = self.device(lab)?.clone();
        let topology = &lab.topology;
        // Nom, adresse, allumée, en service.
        let lines: Vec<_> = match &device.kind {
            Kind::Router(router) => router
                .interfaces
                .iter()
                .map(|i| {
                    let port = End {
                        device: device.id,
                        port: i.port,
                    };
                    let live = i.enabled && (i.loopback.is_some() || topology.peer(port).is_some());
                    (long_name(&i.name()), i.address, i.enabled, live)
                })
                .collect(),
            Kind::Switch(switch) => switch
                .svis
                .iter()
                .map(|svi| {
                    let live = topology.is_svi_ready(device.id, switch, svi);
                    (format!("Vlan{}", svi.vlan), svi.address, svi.enabled, live)
                })
                .collect(),
            _ => Vec::new(),
        };
        if lines.is_empty() {
            return Ok("Ce switch n'a pas d'adresse : « interface vlan 1 » en crée une.".into());
        }
        let mut text = format!(
            "{:<26}{:<17}{:<23}{}",
            "Interface", "IP-Address", "Status", "Protocol"
        );
        for (name, address, enabled, live) in lines {
            let address = address.map(|a| a.ip().to_string());
            let _ = write!(
                text,
                "\n{name:<26}{:<17}{:<23}{}",
                address.as_deref().unwrap_or("unassigned"),
                match (enabled, live) {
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
        let mut text = String::from(
            "C : relié directement, S : route ajoutée, R : RIP, O : OSPF (IA : autre zone, E2 : \
             venue d'ailleurs), D : EIGRP (EX : venue d'ailleurs)",
        );
        let mut routes = lab.routes(self.device);
        routes.sort_by_key(|known| (known.source as u8, known.to));
        for known in routes {
            let star = if known.to.is_default() { "*" } else { "" };
            let code = format!("{}{star}", known.source.code());
            let (to, interface) = (known.to, known.interface);
            let _ = match known.via {
                None => write!(text, "\n{code:<5}{to}, {interface}"),
                Some(via) => {
                    let weight = format!("[{}/{}]", known.distance, known.metric);
                    write!(text, "\n{code:<5}{to} {weight} via {via}, {interface}")
                }
            };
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
                for svi in &switch.svis {
                    let _ = write!(text, "\ninterface Vlan{}", svi.vlan);
                    let _ = match svi.address {
                        Some(a) => write!(text, "\n ip address {} {}", a.ip(), a.subnet().mask()),
                        None => write!(text, "\n no ip address"),
                    };
                    text.push_str(if svi.enabled { "\n!" } else { "\n shutdown\n!" });
                }
                if let Some(gateway) = switch.gateway {
                    let _ = write!(text, "\nip default-gateway {gateway}");
                }
            }
            Kind::Router(router) => {
                if router.unicast6 {
                    text.push_str("\nipv6 unicast-routing\n!");
                }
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
                    let _ = write!(text, "\ninterface {}", long_name(&interface.name()));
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
                    if let Some(side) = interface.nat {
                        let side = match side {
                            NatSide::Inside => "inside",
                            NatSide::Outside => "outside",
                        };
                        let _ = write!(text, "\n ip nat {side}");
                    }
                    if let Some(cost) = interface.ospf_cost {
                        let _ = write!(text, "\n ip ospf cost {cost}");
                    }
                    if interface.enabled6 {
                        text.push_str("\n ipv6 enable");
                    }
                    if let Some(local) = interface.local6 {
                        let _ = write!(text, "\n ipv6 address {local} link-local");
                    }
                    for address in &interface.addresses6 {
                        let _ = write!(text, "\n ipv6 address {address}");
                    }
                    for (name, value) in [
                        ("bandwidth", interface.bandwidth),
                        ("delay", interface.delay),
                    ] {
                        if let Some(value) = value {
                            let _ = write!(text, "\n {name} {value}");
                        }
                    }
                    let power = if interface.enabled {
                        "\n!"
                    } else {
                        "\n shutdown\n!"
                    };
                    text.push_str(power);
                }
                routing_config(&mut text, router);
                for Route { to, via, distance } in &router.routes {
                    let _ = write!(text, "\nip route {} {} {via}", to.ip(), to.mask());
                    if let Some(distance) = distance {
                        let _ = write!(text, " {distance}");
                    }
                }
                for Route6 { to, via, interface } in &router.routes6 {
                    let _ = write!(text, "\nipv6 route {to} ");
                    if let Some(name) = interface {
                        let _ = write!(text, "{} ", long_name(name));
                    }
                    let _ = write!(text, "{via}");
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
                nat_config(&mut text, router);
            }
        }
        Ok(text)
    }
}

fn routing_config(text: &mut String, router: &Router) {
    if let Some(eigrp) = &router.eigrp {
        let _ = write!(text, "\nrouter eigrp {}", eigrp.system);
        if let Some(id) = eigrp.router_id {
            let _ = write!(text, "\n eigrp router-id {id}");
        }
        sharing_config(text, &eigrp.sharing, "");
        for network in &eigrp.networks {
            let _ = write!(text, "\n network {}", network.ip());
            if classful(network.ip()) != *network {
                let _ = write!(text, " {}", network.wildcard());
            }
        }
        text.push_str("\n!");
    }
    if let Some(ospf) = &router.ospf {
        let _ = write!(text, "\nrouter ospf {}", ospf.process);
        if let Some(id) = ospf.router_id {
            let _ = write!(text, "\n router-id {id}");
        }
        sharing_config(text, &ospf.sharing, " subnets");
        for OspfNetwork { range, area } in &ospf.networks {
            let (ip, wildcard) = (range.ip(), range.wildcard());
            let _ = write!(text, "\n network {ip} {wildcard} area {area}");
        }
        text.push_str("\n!");
    }
    if let Some(rip) = &router.rip {
        text.push_str("\nrouter rip");
        if let Some(version) = rip.version {
            let _ = write!(text, "\n version {version}");
        }
        sharing_config(text, &rip.sharing, "");
        for network in &rip.networks {
            let _ = write!(text, "\n network {network}");
        }
        if !rip.auto_summary {
            text.push_str("\n no auto-summary");
        }
        text.push_str("\n!");
    }
}

fn sharing_config(text: &mut String, sharing: &Sharing, suffix: &str) {
    if sharing.connected {
        let _ = write!(text, "\n redistribute connected{suffix}");
    }
    if sharing.statics {
        let _ = write!(text, "\n redistribute static{suffix}");
    }
    for name in &sharing.passive {
        let _ = write!(text, "\n passive-interface {}", long_name(name));
    }
    if sharing.default_route {
        text.push_str("\n default-information originate");
    }
}

fn nat_config(text: &mut String, router: &Router) {
    for NatPool { name, mask, range } in &router.nat.pools {
        let Range { first, last } = range;
        let _ = write!(text, "\nip nat pool {name} {first} {last} netmask {mask}");
    }
    for rule in &router.nat.rules {
        let _ = write!(text, "\n{}", nat_rule(rule));
    }
    for NatStatic {
        local,
        global,
        ports,
    } in &router.nat.statics
    {
        text.push_str("\nip nat inside source static ");
        let _ = match ports {
            None => write!(text, "{local} {global}"),
            Some(p) => {
                let (protocol, inner, outer) = (p.protocol(), p.local, p.global);
                write!(text, "{protocol} {local} {inner} {global} {outer}")
            }
        };
    }
}

fn nat_rule(rule: &NatRule) -> String {
    let to = match &rule.to {
        NatTarget::Interface(name) => format!("interface {}", long_name(name)),
        NatTarget::Pool(name) => format!("pool {name}"),
    };
    let overload = if rule.overload { " overload" } else { "" };
    format!("ip nat inside source list {} {to}{overload}", rule.list)
}

/// Nom court que désigne ce texte.
fn short_name(text: &str) -> Option<String> {
    let text = text.to_lowercase();
    let port = port_number(&text, "gigabitethernet", "").map(|number| format!("G{number}"));
    port.or_else(|| port_number(&text, "loopback", "").map(|number| format!("Lo{number}")))
}

/// Nom court d'une interface de ce routeur.
fn interface_name(router: &Router, text: &str) -> Result<String, String> {
    let wanted = short_name(text);
    let mut names = router.interfaces.iter().map(Interface::name);
    names
        .find(|name| Some(name) == wanted.as_ref())
        .ok_or_else(|| format!("Interface inconnue : {text}"))
}

/// Réseau désigné par une adresse et un masque inversé.
fn wildcard_range(ip: Ipv4Addr, wildcard: &str) -> Result<crate::Subnet, String> {
    let wildcard = parse_ip(wildcard)?;
    crate::Subnet::with_wildcard(ip, wildcard).ok_or_else(|| {
        format!("{wildcard} n'est pas un masque inversé, comme 0.0.0.255 pour un /24")
    })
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
    let is_port = |i: &Interface| i.port == port && i.loopback.is_none();
    if !router.interfaces.iter().any(is_port) {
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
