//! Labos complets, réglés par la console comme le ferait l'utilisateur.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::services::{Dhcp, DhcpKind, dns_answer, dns_query, dns_result};
use crate::wire::{Flow, Frame, Message, Packet, Payload, Tcp, checksum};
use crate::{
    Address, Cargo, Kind, Lab, Mac, Outcome, Record, Rule, Session, Subnet, Topology, Vm, Wire,
};

struct Bench(Lab);

impl Bench {
    fn new() -> Self {
        Self(Lab::default())
    }

    fn pc(&mut self, address: &str) -> u32 {
        let id = self.0.topology.add(Kind::pc(), 0.0, 0.0);
        self.type_in(id, &format!("ip {address}"));
        id
    }

    fn switch(&mut self, lines: &str) -> u32 {
        let id = self.0.topology.add(Kind::switch(), 0.0, 0.0);
        self.configure(id, lines);
        id
    }

    fn router(&mut self, lines: &str) -> u32 {
        let id = self.0.topology.add(Kind::router(), 0.0, 0.0);
        self.configure(id, lines);
        id
    }

    /// PC qui demande son adresse.
    fn auto(&mut self) -> u32 {
        let id = self.0.topology.add(Kind::pc(), 0.0, 0.0);
        self.type_in(id, "ip dhcp");
        id
    }

    /// Serveur avec une page web et un nom.
    fn server(&mut self, address: &str) -> u32 {
        let id = self.0.topology.add(Kind::server(), 0.0, 0.0);
        self.type_in(id, &format!("ip {address}"));
        if let Kind::Server(server) = &mut self.0.topology.device_mut(id).unwrap().kind {
            server.page = Some("Bonjour été".into());
            let ip = server.card.address.unwrap().ip();
            let name = "intranet.labo".into();
            server.names.push(Record { name, ip });
        }
        id
    }

    fn address(&mut self, id: u32) -> String {
        self.0.refresh();
        let own = self.0.addresses(id);
        own.first().map(ToString::to_string).unwrap_or_default()
    }

    fn link(&mut self, a: u32, b: u32) {
        self.0.topology.connect(a, b).unwrap();
    }

    fn type_in(&mut self, id: u32, line: &str) -> String {
        Session::new(id).run(&mut self.0, line).text
    }

    /// Lignes séparées par « ; », en mode de configuration.
    fn configure(&mut self, id: u32, lines: &str) {
        let mut session = Session::new(id);
        for line in ["en", "conf t"].into_iter().chain(lines.split(';')) {
            let text = session.run(&mut self.0, line).text;
            assert!(!text.starts_with('%'), "{line} : {text}");
        }
    }

    fn show(&mut self, id: u32, line: &str) -> String {
        let mut session = Session::new(id);
        session.run(&mut self.0, "enable");
        session.run(&mut self.0, line).text
    }

    fn ping(&mut self, from: u32, to: &str) -> crate::Echo {
        self.0.ping(from, to.parse::<IpAddr>().unwrap())
    }

    fn reaches(&mut self, from: u32, to: &str) -> bool {
        matches!(self.ping(from, to).outcome, Outcome::Reply { .. })
    }
}

#[test]
fn addresses_are_checked() {
    let address: Address = "192.168.1.10/24".parse().unwrap();
    assert_eq!("192.168.1.10 255.255.255.0".parse(), Ok(address));
    assert_eq!(address.subnet().to_string(), "192.168.1.0/24");
    for wrong in [
        "192.168.1.10",
        "192.168.1.0/24",
        "192.168.1.255/24",
        "127.0.0.1/8",
        "10.0.0.1 255.0.255.0",
        "10.0.0.1/31",
        "10.0.0.1/99",
    ] {
        assert!(wrong.parse::<Address>().is_err(), "{wrong}");
    }
    assert!("0.0.0.0 0.0.0.0".parse::<Subnet>().unwrap().is_default());
    assert!("192.168.1.10/24".parse::<Subnet>().is_err());
}

#[test]
fn a_switch_floods_then_learns() {
    let mut lab = Bench::new();
    let switch = lab.switch("end");
    let pcs = [1, 2, 3].map(|n| lab.pc(&format!("10.0.0.{n}/24")));
    pcs.iter().for_each(|&pc| lab.link(switch, pc));

    let first = lab.ping(pcs[0], "10.0.0.2");
    assert_eq!(
        first.outcome,
        Outcome::Reply {
            from: Ipv4Addr::new(10, 0, 0, 2).into(),
            ttl: 128
        }
    );
    // La question ARP va à tous, sa réponse et le ping au seul concerné.
    let count = |cargo| first.hops.iter().filter(|hop| hop.cargo == cargo).count();
    assert_eq!(count(Cargo::Arp), 3 + 2);
    assert_eq!((count(Cargo::Request), count(Cargo::Reply)), (2, 2));
    assert_eq!(lab.ping(pcs[0], "10.0.0.2").hops.len(), 4);
    assert_eq!(
        lab.show(switch, "show mac address-table").lines().count(),
        3
    );
    assert!(lab.type_in(pcs[0], "arp -a").contains("10.0.0.2"));

    // Tout changement vide les tables.
    lab.0.topology.remove(pcs[2]);
    assert!(lab.show(switch, "sh mac add").starts_with("Aucune"));
    let lost = lab.ping(pcs[0], "10.0.0.3");
    assert_eq!(
        lost.outcome,
        Outcome::Unreachable {
            from: Ipv4Addr::new(10, 0, 0, 1).into()
        }
    );
    assert!(lost.reasons[0].contains("personne ne répond"));
}

#[test]
fn vlans_are_separate_until_a_router_joins_them() {
    let mut lab = Bench::new();
    let a =
        lab.switch("vlan 10;name ventes;vlan 20;int fa0/2;sw acc vlan 10;int fa0/1;sw mode trunk");
    let b = lab.switch(
        "int range fa0/2-3;switchport access vlan 10;int fa0/3;sw acc vlan 20;int fa0/1;sw mo tr",
    );
    lab.link(a, b);
    let left = lab.pc("192.168.10.2/24 192.168.10.1");
    let right = lab.pc("192.168.10.3/24");
    let other = lab.pc("192.168.20.2/24 192.168.20.1");
    lab.link(a, left);
    lab.link(b, right);
    lab.link(b, other);
    assert!(lab.reaches(left, "192.168.10.3"));
    assert!(!lab.reaches(left, "192.168.20.2"));
    // Même plage d'adresses, mais pas le même VLAN.
    lab.type_in(other, "ip 192.168.10.4/24");
    assert!(!lab.reaches(left, "192.168.10.4"));
    lab.type_in(other, "ip 192.168.20.2/24 192.168.20.1");

    // Un seul câble pour les deux VLAN, vers un routeur.
    let router = lab.router(
        "int g0/0;no shut;int g0/0.10;encap dot1Q 10;ip add 192.168.10.1 255.255.255.0;\
         int g0/0.20;encapsulation dot1q 20;ip address 192.168.20.1/24",
    );
    lab.link(router, a);
    let port = lab.ping(left, "192.168.20.2");
    assert!(!matches!(port.outcome, Outcome::Reply { .. }));
    lab.configure(a, "interface FastEthernet 0/3;switchport mode trunk");
    assert_eq!(
        lab.ping(left, "192.168.20.2").outcome,
        Outcome::Reply {
            from: Ipv4Addr::new(192, 168, 20, 2).into(),
            ttl: 127
        }
    );
    lab.configure(a, "int fa0/3;switchport trunk allowed vlan 10");
    assert!(!lab.reaches(left, "192.168.20.2"));
    lab.configure(a, "int fa0/3;sw tr al vlan all;no vlan 20");
    let lost = lab.ping(left, "192.168.20.2");
    assert!(
        lost.reasons.iter().any(|r| r.contains("VLAN 20")),
        "{:?}",
        lost.reasons
    );
}

/// Deux réseaux, séparés par deux routeurs.
fn two_routers() -> (Bench, [u32; 4]) {
    let mut lab = Bench::new();
    let left = lab.pc("192.168.1.10/24 192.168.1.1");
    let right = lab.pc("192.168.2.10/24 192.168.2.1");
    let a = lab.router("int g0/0;ip add 192.168.1.1/24;no sh;int g0/1;ip add 10.0.0.1/30;no sh");
    let b = lab.router("int g0/0;ip add 192.168.2.1/24;no sh;int g0/1;ip add 10.0.0.2/30;no sh");
    lab.link(left, a);
    lab.link(right, b);
    lab.link(a, b);
    (lab, [left, right, a, b])
}

#[test]
fn routes_are_needed_both_ways() {
    let (mut lab, [left, right, a, b]) = two_routers();
    let lost = lab.ping(left, "192.168.2.10");
    assert_eq!(
        lost.outcome,
        Outcome::Unreachable {
            from: Ipv4Addr::new(192, 168, 1, 1).into()
        }
    );
    assert!(lost.reasons[0].contains("aucune route vers 192.168.2.10"));

    lab.configure(a, "ip route 192.168.2.0 255.255.255.0 10.0.0.2");
    let lost = lab.ping(left, "192.168.2.10");
    assert_eq!(lost.outcome, Outcome::Lost, "le retour manque");
    assert!(lost.reasons[0].contains("aucune route vers 192.168.1.10"));

    lab.configure(b, "ip route 0.0.0.0 0.0.0.0 10.0.0.1");
    assert!(lab.reaches(left, "192.168.2.10") && lab.reaches(right, "192.168.1.10"));
    let trace = lab.type_in(left, "tracert 192.168.2.10");
    let hops: Vec<_> = trace.lines().skip(1).map(|l| l[5..].to_owned()).collect();
    assert_eq!(hops, ["192.168.1.1", "10.0.0.2", "192.168.2.10"]);
    assert!(lab.show(a, "ping 192.168.2.10").contains("!!!!!"));
    assert!(
        lab.show(a, "show ip route")
            .contains("S    192.168.2.0/24 [1/0] via 10.0.0.2, G0/1")
    );

    // Deux routeurs qui se renvoient le paquet.
    lab.configure(a, "ip route 172.16.0.0/16 10.0.0.2");
    let looped = lab.ping(left, "172.16.0.1");
    assert!(matches!(looped.outcome, Outcome::Expired { .. }));

    lab.configure(a, "int g0/1;shutdown");
    assert!(!lab.reaches(left, "192.168.2.10"));
    assert!(
        lab.show(a, "sh ip int br")
            .contains("administratively down")
    );
}

#[test]
fn missing_settings_are_explained() {
    let (mut lab, [left, right, ..]) = two_routers();
    lab.type_in(left, "ip 192.168.1.10/24");
    let lost = lab.ping(left, "192.168.2.10");
    assert_eq!((lost.outcome, lost.hops.len()), (Outcome::NotSent, 0));
    assert!(lost.reasons[0].contains("pas de passerelle"));
    // La réponse aussi a besoin d'une passerelle.
    let lost = lab.ping(right, "192.168.1.10");
    assert!(!matches!(lost.outcome, Outcome::Reply { .. }));

    let lonely = lab.0.topology.add(Kind::pc(), 0.0, 0.0);
    assert!(lab.ping(lonely, "10.0.0.1").reasons[0].contains("pas d'adresse IP"));
    lab.type_in(lonely, "ip 10.0.0.5/24");
    assert!(lab.ping(lonely, "10.0.0.1").reasons[0].contains("aucun câble"));
}

#[test]
fn loops_between_switches_are_cut() {
    let mut lab = Bench::new();
    let [a, b, c] = [(); 3].map(|()| lab.switch("end"));
    for (x, y) in [(a, b), (b, c), (c, a), (a, b)] {
        lab.link(x, y);
    }
    assert_eq!(lab.0.topology.blocked_ports().len(), 2);
    let (first, second) = (lab.pc("10.0.0.1/8"), lab.pc("10.0.0.2/8"));
    lab.link(first, b);
    lab.link(second, c);
    let echo = lab.ping(first, "10.0.0.2");
    assert!(matches!(echo.outcome, Outcome::Reply { .. }));
    assert!(echo.hops.len() < 40, "{} trames", echo.hops.len());

    // Un câble coupé libère le chemin de secours.
    lab.configure(a, "interface range fa0/1-3;shutdown");
    assert!(lab.0.topology.blocked_ports().is_empty());
    assert!(lab.reaches(first, "10.0.0.2"));
}

#[test]
fn the_console_guides_and_refuses() {
    let mut lab = Bench::new();
    let router = lab.router("hostname R1;int g0/0;ip add 10.0.0.1/8");
    let mut session = Session::new(router);
    let mut say = |line: &str| {
        let text = session.run(&mut lab.0, line).text;
        (text, session.prompt(&lab.0))
    };
    assert_eq!(say("conf t").1, "R1>", "réservé au mode privilégié");
    assert_eq!(say("en").1, "R1#");
    assert!(say("show").0.contains("incomplète"));
    assert!(say("show ip ?").0.contains("show ip route"));
    assert_eq!(say("conf t").1, "R1(config)#");
    assert_eq!(say("int gig 0/1").1, "R1(config-if)#");
    assert!(say("ip add 10.1.0.1 255.255.0.0").0.contains("chevauche"));
    assert!(say("vlan 10").0.starts_with('%'), "réservé aux switchs");
    assert!(say("do sh ip int brief").0.contains("GigabitEthernet0/0"));
    assert_eq!(say("int g0/1.10").1, "R1(config-subif)#");
    assert!(say("ip add 172.16.0.1/16").0.contains("encapsulation"));
    assert_eq!(say("no int g0/1.10").1, "R1(config)#");
    assert!(say("int g0/9").0.starts_with('%'));
    assert_eq!(say("end").1, "R1#");
    assert_eq!(
        session.complete(&lab.0, "sh run").as_deref(),
        Some("sh running-config ")
    );
    assert_eq!(session.complete(&lab.0, "s"), Some("show ".into()));
    assert_eq!(session.complete(&lab.0, "d"), Some("disable ".into()));

    let switch = lab.switch("vlan 30;int fa0/8;sw acc vlan 40");
    assert!(lab.show(switch, "show vlan").contains("VLAN0040"));
    let config = lab.show(switch, "sh run");
    // La configuration affichée se retape telle quelle.
    let copy = lab.0.topology.add(Kind::switch(), 0.0, 0.0);
    lab.configure(copy, &config.replace("\n!", "").replace('\n', ";"));
    assert_eq!(lab.show(copy, "sh run"), config);
}

#[test]
fn a_lab_is_kept_as_text() {
    let (mut lab, [.., a, _]) = two_routers();
    lab.configure(a, "ip route 0.0.0.0/0 10.0.0.2;int g0/2.7;encap dot1q 7");
    let switch = lab.switch("vlan 10;int fa0/1;sw mo tr;sw tr al vlan 10,20-22;int fa0/2;shut");
    lab.link(switch, a);
    let text = toml::to_string(&lab.0.topology).unwrap();
    assert_eq!(toml::from_str::<Topology>(&text).unwrap(), lab.0.topology);
}

/// Quatre routeurs en carré, et un PC derrière les deux coins opposés.
fn square(protocol: impl Fn(u8) -> String) -> (Bench, [u32; 2], [u32; 4]) {
    let mut lab = Bench::new();
    let mut router = |number: u8, links: [u8; 2]| {
        let [left, right] = links.map(|link| {
            let end = if number == link { 1 } else { 2 };
            format!("10.0.{link}.{end}/24")
        });
        lab.router(&format!(
            "int g0/0;ip add 172.16.{number}.1/24;no sh;int g0/1;ip add {left};no sh;\
             int g0/2;ip add {right};no sh;{}",
            protocol(number)
        ))
    };
    let routers = [
        router(1, [1, 4]),
        router(2, [1, 2]),
        router(3, [2, 3]),
        router(4, [3, 4]),
    ];
    let [near, far] = [1, 3].map(|n| lab.pc(&format!("172.16.{n}.10/24 172.16.{n}.1")));
    lab.link(near, routers[0]);
    lab.link(far, routers[2]);
    let link = |lab: &mut Bench, a: (usize, u8), b: (usize, u8)| {
        let end = |(router, port): (usize, u8)| crate::End {
            device: routers[router],
            port,
        };
        let (a, b) = (end(a), end(b));
        lab.0.topology.links.push(crate::Link { a, b });
    };
    link(&mut lab, (0, 1), (1, 1));
    link(&mut lab, (1, 2), (2, 1));
    link(&mut lab, (2, 2), (3, 1));
    link(&mut lab, (3, 2), (0, 2));
    (lab, [near, far], routers)
}

#[test]
fn routers_teach_each_other_by_rip() {
    let rip = "router rip;version 2;no auto-summary;network 10.0.0.0;network 172.16.0.0";
    let (mut lab, [near, far], routers) = square(|_| rip.into());
    assert!(lab.reaches(near, "172.16.3.10") && lab.reaches(far, "172.16.1.10"));
    let routes = lab.show(routers[0], "show ip route");
    assert!(
        routes.contains("R    172.16.3.0/24 [120/2] via 10.0.1.2, G0/1"),
        "{routes}"
    );
    // Un routeur tombe : l'autre chemin prend le relais.
    lab.configure(routers[1], "int range g0/1-2;shut");
    let routes = lab.show(routers[0], "show ip route");
    assert!(
        routes.contains("172.16.3.0/24 [120/2] via 10.0.4.1, G0/2"),
        "{routes}"
    );
    assert!(lab.reaches(near, "172.16.3.10"));
    // Une route de secours ne sert que si RIP n'a rien ; l'autre l'emporte.
    lab.configure(routers[0], "ip route 172.16.3.0 255.255.255.0 10.0.4.1 200");
    assert!(lab.show(routers[0], "sh ip ro").contains("[120/2] via"));
    lab.configure(
        routers[0],
        "router rip;passive-interface gig 0/2;ex;no router rip",
    );
    assert!(
        lab.show(routers[0], "sh ip ro")
            .contains("S    172.16.3.0/24 [200/0]")
    );
    lab.configure(routers[0], "no ip route 172.16.3.0 255.255.255.0 10.0.4.1");
    let lost = lab.ping(near, "172.16.3.10");
    assert!(lost.reasons[0].contains("aucune route vers"));

    // La version 1 perd les sous-réseaux d'une autre classe ; la 2, seulement si
    // elle résume.
    let count = |lab: &mut Bench| {
        let routes = lab.show(routers[2], "show ip route");
        routes.matches("R    172.16.1.0/24").count()
    };
    for (lines, known) in [
        ("version 2;auto-summary", 0),
        ("no auto-summary", 1),
        ("version 1", 0),
        ("version 2;default-information originate", 1),
    ] {
        let lines = format!("router rip;network 10.0.0.0;network 172.16.0.0;{lines}");
        for router in routers {
            lab.configure(router, &lines);
        }
        assert_eq!(count(&mut lab), known, "{lines}");
    }
    assert!(
        lab.show(routers[2], "sh ip route")
            .contains("R*   0.0.0.0/0 [120/1]")
    );
    // Une interface passive écoute sans parler.
    lab.configure(routers[0], "router rip;passive-interface g0/2");
    assert_eq!(count(&mut lab), 0);
    assert!(
        lab.show(routers[0], "sh ip route")
            .contains("R    172.16.3.0/24")
    );
}

#[test]
fn routers_teach_each_other_by_ospf() {
    let ospf =
        "router ospf 1;network 10.0.0.0 0.0.255.255 area 0;network 172.16.0.0 0.0.255.255 area 0";
    let (mut lab, [near, far], routers) = square(|_| ospf.into());
    assert!(lab.reaches(near, "172.16.3.10") && lab.reaches(far, "172.16.1.10"));
    let route = "O    172.16.3.0/24 [110/3] via 10.0.1.2, G0/1";
    assert!(lab.show(routers[0], "show ip route").contains(route));
    let neighbors = lab.show(routers[0], "show ip ospf neighbor");
    assert_eq!(neighbors.lines().count(), 3, "{neighbors}");
    assert!(
        neighbors.contains("10.0.2.1         FULL/BDR"),
        "{neighbors}"
    );
    // Le chemin suit les coûts.
    lab.configure(routers[0], "int g0/1;ip ospf cost 50");
    let route = "O    172.16.3.0/24 [110/3] via 10.0.4.1, G0/2";
    assert!(lab.show(routers[0], "show ip route").contains(route));
    lab.configure(routers[0], "int g0/2;ip ospf cost 60");
    assert!(
        lab.show(routers[0], "sh ip ro")
            .contains("172.16.3.0/24 [110/52] via 10.0.1.2")
    );

    // Une sortie vers ailleurs, apprise à tous.
    lab.configure(
        routers[2],
        "int g0/3;ip add 203.0.113.1/24;no sh;ip route 0.0.0.0 0.0.0.0 203.0.113.2;\
         ip route 198.51.100.0/24 203.0.113.2;router ospf 1;default-information originate;\
         redistribute static subnets",
    );
    let outside = lab.pc("203.0.113.2/24 203.0.113.1");
    lab.link(outside, routers[2]);
    let routes = lab.show(routers[0], "show ip route");
    assert!(
        routes.contains("O E2*0.0.0.0/0 [110/1] via 10.0.1.2"),
        "{routes}"
    );
    assert!(routes.contains("O E2 198.51.100.0/24 [110/20]"), "{routes}");
    assert!(lab.reaches(near, "203.0.113.2"));

    // OSPF l'emporte sur RIP, et deux zones différentes ne se parlent pas.
    lab.configure(
        routers[3],
        "router ospf 1;network 10.0.3.0 0.0.0.255 area 7",
    );
    assert_eq!(lab.0.neighbors(routers[3]).len(), 1);
    for router in routers {
        lab.configure(
            router,
            "router rip;version 2;no auto-summary;network 10.0.0.0;network 172.16.0.0",
        );
    }
    let routes = lab.show(routers[0], "show ip route");
    assert!(routes.contains("O    172.16.3.0/24"), "{routes}");
}

#[test]
fn ospf_areas_meet_in_the_backbone() {
    // Zone 1, zone 0, zone 2, en ligne.
    let mut lab = Bench::new();
    let areas = [(1, 1), (1, 0), (0, 2), (2, 2)];
    let routers: Vec<_> = (1..=4)
        .zip(areas)
        .map(|(n, (left, right))| {
            let (before, after) = (n - 1, n);
            lab.router(&format!(
                "int g0/0;ip add 10.0.{before}.2/24;no sh;int g0/1;ip add 10.0.{after}.1/24;no sh;\
                 router ospf {n};network 10.0.{before}.0 0.0.0.255 area {left};\
                 network 10.0.{after}.1 0.0.0.0 area {right}"
            ))
        })
        .collect();
    let first = lab.pc("10.0.0.10/24 10.0.0.2");
    let last = lab.pc("10.0.4.10/24 10.0.4.1");
    lab.link(first, routers[0]);
    for pair in routers.windows(2) {
        lab.0.topology.links.push(crate::Link {
            a: crate::End {
                device: pair[0],
                port: 1,
            },
            b: crate::End {
                device: pair[1],
                port: 0,
            },
        });
    }
    lab.link(last, routers[3]);
    assert!(lab.reaches(first, "10.0.4.10"));
    let routes = lab.show(routers[0], "show ip route");
    assert!(
        routes.contains("O IA 10.0.4.0/24 [110/4] via 10.0.1.2"),
        "{routes}"
    );
    assert!(routes.contains("O IA 10.0.2.0/24 [110/2]"), "{routes}");
}

#[test]
fn translated_packets_keep_right_checksums() {
    use crate::wire::{Refusal, Tcp};
    let [inner, public, far] =
        [[192, 168, 1, 10], [203, 0, 113, 1], [198, 51, 100, 5]].map(Ipv4Addr::from);
    let bytes = |packet: Packet| {
        Frame {
            from: Mac::BROADCAST,
            to: Mac::BROADCAST,
            vlan: None,
            payload: Payload::Ip(packet),
        }
        .to_bytes()
    };
    let header = Tcp {
        flags: Tcp::ACK,
        seq: 70_000,
        ack: 9,
    };
    let tcp = |from, to| Packet::tcp(from, to, 64, header, b"impair!");
    let (own, shared, server) = ((inner, 50_000), (public, 1024), (far, 80));
    let sent = tcp(own, server).with_source(public, Some(1024));
    assert_eq!(bytes(sent), bytes(tcp(shared, server)));
    let answer = tcp(server, shared).with_target(inner, Some(50_000));
    assert_eq!(bytes(answer), bytes(tcp(server, own)));

    let ping = |from, ident| {
        let mut packet = Packet::request(far, 64, ident);
        packet.from = from;
        packet
    };
    let sent = ping(inner, 7).with_source(public, Some(65_000));
    assert_eq!(bytes(sent), bytes(ping(public, 65_000)));
    // Une erreur est traduite avec le paquet qu'elle cite.
    for (own, shared) in [
        (ping(inner, 7), ping(public, 65_000)),
        (
            Packet::udp(own, (far, 53), 64, b"nom"),
            Packet::udp((public, 65_000), (far, 53), 64, b"nom"),
        ),
    ] {
        let port = own.talk().unwrap().from.1;
        let refused = shared.refuse(far, 255, Refusal::NoPort);
        let back = refused.with_target(inner, Some(port));
        assert_eq!(bytes(back), bytes(own.refuse(far, 255, Refusal::NoPort)));
    }
}

/// Un PC et un serveur derrière un routeur qui traduit, et un serveur dehors, dont le
/// routeur ne connaît pas le réseau privé.
fn private_network(nat: &str) -> (Bench, [u32; 5]) {
    let mut lab = Bench::new();
    let (pc, inner) = (
        lab.pc("192.168.1.10/24 192.168.1.1"),
        lab.server("192.168.1.5/24 192.168.1.1"),
    );
    let switch = lab.switch("end");
    let gateway = lab.router(&format!(
        "int g0/0;ip add 192.168.1.1/24;no sh;ip nat inside;int g0/1;ip add 203.0.113.1/24;no sh;\
         ip nat outside;ip route 0.0.0.0 0.0.0.0 203.0.113.254;access-list 1 permit 192.168.1.0 \
         0.0.0.255;{nat}"
    ));
    let internet =
        lab.router("int g0/0;ip add 203.0.113.254/24;no sh;int g0/1;ip add 198.51.100.1/24;no sh");
    let outer = lab.server("198.51.100.5/24 198.51.100.1");
    for device in [pc, inner, gateway] {
        lab.link(switch, device);
    }
    lab.link(gateway, internet);
    lab.link(internet, outer);
    (lab, [pc, inner, gateway, internet, outer])
}

#[test]
fn a_private_network_shares_one_address() {
    let (mut lab, [pc, inner, gateway, _, outer]) =
        private_network("ip nat inside source list 1 interface g0/1 overload");
    assert!(lab.reaches(pc, "198.51.100.5") && lab.reaches(inner, "198.51.100.5"));
    assert!(lab.type_in(pc, "curl 198.51.100.5").contains("Bonjour"));
    let table = lab.show(gateway, "show ip nat translations");
    assert!(table.contains("tcp  203.0.113.1:"), "{table}");
    assert!(table.contains("198.51.100.5:80"), "{table}");
    assert_eq!(table.matches("icmp").count(), 2, "{table}");
    // Les erreurs reviennent aussi, à travers la traduction.
    let trace = lab.type_in(pc, "tracert 198.51.100.5");
    let hops: Vec<_> = trace.lines().skip(1).map(|l| l[5..].to_owned()).collect();
    assert_eq!(hops, ["192.168.1.1", "203.0.113.254", "198.51.100.5"]);
    let refused = lab.type_in(pc, "curl 198.51.100.5:8080");
    assert!(refused.contains("TCP 8080"), "{refused}");
    // De l'extérieur, seul le routeur se voit.
    assert!(lab.reaches(outer, "203.0.113.1"));
    assert!(!lab.reaches(outer, "192.168.1.10"));
    let stats = lab.show(gateway, "show ip nat statistics");
    assert!(stats.contains("Interfaces extérieures : G0/1"), "{stats}");

    lab.show(gateway, "clear ip nat translation *");
    assert!(lab.show(gateway, "sh ip nat tr").starts_with("Aucune"));
    // Sans NAT, la réponse ne sait pas revenir.
    lab.configure(gateway, "int g0/0;no ip nat inside");
    let lost = lab.ping(pc, "198.51.100.5");
    assert_eq!(lost.outcome, Outcome::Lost);
    assert!(lost.reasons[0].contains("aucune route vers 192.168.1.10"));
}

#[test]
fn public_addresses_are_lent_or_fixed() {
    let (mut lab, [pc, inner, gateway, _, outer]) = private_network(
        "ip nat pool DEHORS 203.0.113.20 203.0.113.20 netmask 255.255.255.0;\
         ip nat inside source list 1 pool DEHORS",
    );
    let lost = lab.ping(outer, "203.0.113.20");
    assert!(
        lost.reasons[0].contains("aucune traduction NAT"),
        "{:?}",
        lost.reasons
    );
    assert!(lab.reaches(pc, "198.51.100.5"));
    assert!(lab.reaches(outer, "203.0.113.20"), "prêtée au PC");
    let lost = lab.ping(inner, "198.51.100.5");
    assert!(lost.reasons[0].contains("plus aucune adresse libre"));

    // Une adresse pour le serveur, puis un seul de ses ports.
    lab.configure(
        gateway,
        "ip nat inside source static 192.168.1.5 203.0.113.30",
    );
    assert!(lab.type_in(outer, "curl 203.0.113.30").contains("Bonjour"));
    assert!(lab.reaches(inner, "198.51.100.5"));
    lab.configure(
        gateway,
        "no ip nat inside source static 192.168.1.5 203.0.113.30;\
         ip nat inside source static tcp 192.168.1.5 80 203.0.113.1 8080",
    );
    assert!(
        lab.type_in(outer, "curl 203.0.113.1:8080")
            .contains("Bonjour")
    );
    assert!(!lab.reaches(outer, "203.0.113.30"));
    let refused = lab.type_in(outer, "curl 203.0.113.1");
    assert!(refused.contains("TCP 80"), "{refused}");

    // Tout se retape et s'enregistre.
    lab.configure(
        gateway,
        "ip route 10.0.0.0/8 203.0.113.9 250;router rip;version 2;network 10.0.0.0;\
         no auto-summary;redistribute static;passive-interface g0/1;router ospf 9;\
         router-id 1.1.1.1;network 192.168.1.0 0.0.0.255 area 0;redistribute connected;\
         default-information originate;int g0/0;ip ospf cost 7;int range g0/2-3;no sh",
    );
    let config = lab.show(gateway, "sh run");
    let copy = lab.router("int range g0/0-3;no sh");
    lab.configure(copy, &config.replace("\n!", "").replace('\n', ";"));
    assert_eq!(lab.show(copy, "sh run"), config);
    let text = toml::to_string(&lab.0.topology).unwrap();
    assert_eq!(toml::from_str::<Topology>(&text).unwrap(), lab.0.topology);
}

/// VM jouée par le test : une carte, sans rien derrière.
struct Guest {
    mac: Mac,
    ip: Ipv4Addr,
    wire: Wire,
    frames: Receiver<Vec<u8>>,
    device: u32,
}

impl Guest {
    fn new(lab: &mut Bench, number: u8, ip: &str) -> Self {
        let mac = Mac([0x52, 0x54, 0, 0, 0, number]);
        let card = Some(mac);
        let device = lab.0.topology.add(Kind::Vm(Vm { card }), 0.0, 0.0);
        let (tx, frames) = channel();
        let tx = Mutex::new(tx);
        let wire = lab.0.wire();
        let send = move |frame| tx.lock().unwrap().send(frame).unwrap();
        wire.plug(mac, Arc::new(send));
        Self {
            mac,
            ip: ip.parse().unwrap(),
            wire,
            frames,
            device,
        }
    }

    fn send(&self, to: Mac, vlan: Option<u16>, payload: Payload) {
        let frame = Frame {
            from: self.mac,
            to,
            vlan,
            payload,
        };
        self.wire.receive(self.mac, &frame.to_bytes());
    }

    fn next(&self) -> Option<Frame> {
        Some(Frame::read(&self.frames.try_recv().ok()?).unwrap())
    }

    fn arp(&self, request: bool, to: Mac, target: Ipv4Addr) {
        let sender = (self.ip, self.mac);
        let arp = Payload::Arp {
            request,
            sender,
            target,
        };
        self.send(to, None, arp);
    }

    fn resolve(&self, ip: &str) -> Mac {
        let ip = ip.parse().unwrap();
        self.arp(true, Mac::BROADCAST, ip);
        while let Some(frame) = self.next() {
            if let Payload::Arp {
                request: false,
                sender,
                target,
            } = frame.payload
            {
                assert_eq!((sender.0, target, frame.to), (ip, self.ip, self.mac));
                return sender.1;
            }
        }
        panic!("{ip} ne répond pas");
    }

    fn ping(&self, by: Mac, to: &str, ttl: u8) -> Option<Packet> {
        let mut packet = Packet::request(to.parse().unwrap(), ttl, 77);
        packet.from = self.ip;
        self.send(by, None, Payload::Ip(packet));
        self.next_packet()
    }

    fn next_packet(&self) -> Option<Packet> {
        while let Some(frame) = self.next() {
            if let Payload::Ip(packet) = frame.payload {
                return Some(packet);
            }
        }
        None
    }

    /// Répond comme le ferait son système, jusqu'à la fin du test.
    fn answer(self) {
        std::thread::spawn(move || {
            while let Ok(bytes) = self.frames.recv() {
                let frame = Frame::read(&bytes).unwrap();
                match frame.payload {
                    Payload::Arp {
                        request: true,
                        sender,
                        target,
                    } if target == self.ip => self.arp(false, sender.1, sender.0),
                    Payload::Ip(packet) if packet.to == self.ip => {
                        assert!(matches!(packet.message(), Message::Request));
                        self.send(frame.from, None, Payload::Ip(packet.reply(64)));
                    }
                    _ => {}
                }
            }
        });
    }
}

#[test]
fn real_machines_reach_the_simulated_ones() {
    let (mut lab, [left, right, a, b]) = two_routers();
    lab.configure(a, "ip route 0.0.0.0/0 10.0.0.2");
    lab.configure(b, "ip route 0.0.0.0/0 10.0.0.1");
    let switch = lab.switch("end");
    lab.0.topology.links.retain(|link| !link.touches(left));
    let guest = Guest::new(&mut lab, 1, "192.168.1.20");
    for device in [left, a, guest.device] {
        lab.link(switch, device);
    }
    lab.0.refresh();

    // Un voisin, puis un PC derrière deux routeurs.
    let near = guest.resolve("192.168.1.10");
    let reply = guest.ping(near, "192.168.1.10", 64).unwrap();
    assert_eq!((reply.message(), reply.ttl), (Message::Reply, 128));
    assert_eq!(reply.flow(), Some(Flow::Ping(77)));
    let gateway = guest.resolve("192.168.1.1");
    let reply = guest.ping(gateway, "192.168.2.10", 64).unwrap();
    assert_eq!((reply.message(), reply.ttl), (Message::Reply, 126));
    let expired = guest.ping(gateway, "192.168.2.10", 2).unwrap();
    assert_eq!(expired.message(), Message::Expired);
    assert_eq!(expired.flow(), Some(Flow::Ping(77)));
    assert_eq!(expired.from, Ipv4Addr::new(10, 0, 0, 2));
    let lost = guest.ping(gateway, "192.168.2.99", 64).unwrap();
    assert_eq!(lost.message(), Message::Unreachable);
    assert!(lab.show(switch, "sh mac add").contains("52:54:00:00:00:01"));
    assert_eq!(lab.0.vm_address(guest.mac), Some(Some(guest.ip)));

    // Une demande de DHCP va partout, et personne ne s'en plaint.
    let mut discover = Packet::request(Ipv4Addr::BROADCAST, 64, 1);
    discover.from = Ipv4Addr::UNSPECIFIED;
    guest.send(Mac::BROADCAST, None, Payload::Ip(discover));
    assert!(guest.next().is_none());

    // Dans l'autre sens, la VM répond depuis son propre thread.
    let (vm, address) = (guest.mac, guest.ip.to_string());
    assert!(lab.0.has_vms());
    guest.answer();
    for from in [left, right, a] {
        let echo = lab.ping(from, &address);
        assert!(
            matches!(echo.outcome, Outcome::Reply { .. }),
            "{:?}",
            echo.reasons
        );
        assert!(echo.hops.iter().any(|hop| hop.cargo == Cargo::Reply));
    }
    assert!(
        lab.type_in(right, "ping 192.168.1.20")
            .contains("reçus = 4")
    );

    // Éteinte, elle n'est plus là.
    lab.0.wire().unplug(vm);
    let started = Instant::now();
    assert!(!lab.reaches(left, &address) && !lab.0.has_vms());
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn silent_machines_are_waited_for_then_given_up() {
    let mut lab = Bench::new();
    let pc = lab.pc("10.0.0.1/24");
    let guest = Guest::new(&mut lab, 1, "10.0.0.2");
    lab.link(pc, guest.device);
    let lost = lab.ping(pc, "10.0.0.2");
    assert!(matches!(lost.outcome, Outcome::Unreachable { .. }));
    assert!(lost.reasons[0].contains("personne ne répond"));

    // Elle donne son adresse MAC, mais bloque les pings.
    guest.resolve("10.0.0.1");
    let lost = lab.ping(pc, "10.0.0.2");
    assert_eq!(lost.outcome, Outcome::Lost);
    assert!(lost.reasons[0].contains("n'a pas répondu"));
}

#[test]
fn switches_carry_everything_between_machines() {
    let mut lab = Bench::new();
    let switch = lab.switch("vlan 10;int fa0/3;sw mode trunk;int fa0/4;sw acc vlan 10");
    let guests = [1, 2, 3, 4].map(|n| Guest::new(&mut lab, n, &format!("10.0.0.{n}")));
    guests.iter().for_each(|g| lab.link(switch, g.device));
    lab.0.refresh();
    let other = |kind| Payload::Other {
        kind,
        data: [7; 60].into(),
    };
    let count = || {
        let received = |g: &Guest| std::iter::from_fn(|| g.next()).count();
        [0, 1, 2, 3].map(|index| received(&guests[index]))
    };
    let group = Mac([0x33, 0x33, 0, 0, 0, 1]);
    guests[0].send(group, None, other(0x86DD));
    assert_eq!(count(), [0, 1, 1, 0]);
    guests[1].send(guests[0].mac, None, other(0x86DD));
    let received = guests[0].next().unwrap();
    assert!(
        matches!(received.payload, Payload::Other { kind: 0x86DD, data } if data[..] == [7; 60])
    );
    assert_eq!(count(), [0; 4], "adresse apprise");
    // Les échanges entre switchs s'arrêtent là.
    guests[0].send(Mac([0x01, 0x80, 0xC2, 0, 0, 0]), None, other(0x88CC));
    assert_eq!(count(), [0; 4]);

    // Le trunk étiquette, l'accès non.
    guests[2].send(Mac::BROADCAST, Some(10), other(0x86DD));
    assert_eq!(guests[3].next().unwrap().vlan, None);
    assert_eq!(count(), [0; 4]);
    guests[3].send(Mac::BROADCAST, None, other(0x86DD));
    assert_eq!(guests[2].next().unwrap().vlan, Some(10));
    assert_eq!(count(), [0; 4]);
}

#[test]
fn packets_keep_their_content_and_get_a_new_checksum() {
    // En-tête avec une option, datagramme UDP, puis du remplissage.
    let mut ip = vec![0x46, 0, 0, 36, 1, 2, 0, 0, 64, 17, 0, 0];
    ip.extend([10, 0, 0, 1, 10, 0, 0, 2, 1, 1, 1, 0]);
    ip.extend([0, 53, 0, 53, 0, 12, 0, 0, 1, 2, 3, 4]);
    let bytes = [&[1; 6][..], &[2; 6], &[8, 0], &ip, &[0; 10]].concat();
    let frame = Frame::read(&bytes).unwrap();
    let Payload::Ip(packet) = &frame.payload else {
        panic!("paquet non reconnu")
    };
    assert_eq!(packet.message(), Message::Data);
    let written = frame.to_bytes();
    assert_eq!(written.len(), 14 + 36);
    assert_eq!(checksum(&written[14..38]), 0);
    assert_eq!(written[38..], ip[24..]);
    // Rien de ce qu'envoie une VM ne doit arrêter le labo.
    for end in 0..bytes.len() {
        let _ = Frame::read(&bytes[..end]).map(|frame| frame.to_bytes());
    }
    for (at, value) in [(14, 0x4F), (14, 0x41), (16, 0xFF), (17, 3)] {
        let mut wrong = bytes.clone();
        wrong[at] = value;
        let frame = Frame::read(&wrong).unwrap();
        assert!(matches!(frame.payload, Payload::Other { .. }));
    }
}

#[test]
fn a_router_gives_addresses() {
    let mut lab = Bench::new();
    let router = lab.router(
        "ip dhcp excluded-address 10.0.0.1 10.0.0.9;ip dhcp pool LAN;network 10.0.0.0 255.255.255.240;\
         default-router 10.0.0.1;dns-server 10.0.0.2;int g0/0;ip add 10.0.0.1/28;no sh",
    );
    let switch = lab.switch("end");
    lab.link(router, switch);
    let fixed = lab.pc("10.0.0.10/28");
    let pcs = [(); 3].map(|()| lab.auto());
    for pc in [fixed, pcs[0], pcs[1], pcs[2]] {
        lab.link(switch, pc);
    }
    // La première est exclue, la suivante déjà prise par le PC réglé à la main.
    let given = pcs.map(|pc| lab.address(pc));
    assert_eq!(given, ["10.0.0.11/28", "10.0.0.12/28", "10.0.0.13/28"]);
    let card = lab.0.card(pcs[0]).unwrap();
    assert_eq!(card.gateway.unwrap().to_string(), "10.0.0.1");
    assert_eq!(card.dns.unwrap().to_string(), "10.0.0.2");
    assert!(lab.reaches(pcs[0], "10.0.0.13") && lab.reaches(fixed, "10.0.0.11"));
    let bindings = lab.show(router, "show ip dhcp binding");
    assert_eq!(bindings.lines().count(), 4, "{bindings}");

    // Les quatre messages se voient, et l'adresse ne change pas.
    let renewed = lab.0.renew(pcs[1]);
    assert!(matches!(renewed.outcome, Outcome::Reply { .. }));
    assert_eq!(renewed.hops.first().unwrap().cargo, Cargo::Request);
    assert_eq!(renewed.hops.last().unwrap().cargo, Cargo::Reply);
    lab.0.topology.remove(pcs[0]);
    assert_eq!(lab.address(pcs[1]), "10.0.0.12/28");

    // Une seule adresse reste, puis plus aucune.
    let late = [(); 2].map(|()| lab.auto());
    late.iter().for_each(|&pc| lab.link(switch, pc));
    assert_eq!(late.map(|pc| lab.address(pc)), ["10.0.0.14/28", ""]);
    let text = lab.type_in(late[1], "ipconfig /renew");
    assert!(text.contains("plus aucune adresse"), "{text}");
    let lost = lab.ping(late[1], "10.0.0.1");
    assert!(lost.reasons[0].contains("aucun serveur DHCP"));

    lab.configure(router, "no ip dhcp pool LAN");
    assert_eq!(lab.address(pcs[1]), "");
    let text = lab.type_in(pcs[1], "ipconfig /renew");
    assert!(
        text.contains("aucune plage DHCP pour 10.0.0.0/28"),
        "{text}"
    );
}

#[test]
fn a_relay_reaches_a_server_elsewhere() {
    let mut lab = Bench::new();
    let router = lab.router(
        "int g0/0;ip add 192.168.1.1/24;no sh;ip helper-address 192.168.2.5;\
         int g0/1;ip add 192.168.2.1/24;no sh",
    );
    let server = lab.server("192.168.2.5/24");
    if let Kind::Server(server) = &mut lab.0.topology.device_mut(server).unwrap().kind {
        for number in [1, 2] {
            server.dhcp.pools.push(crate::Pool {
                name: format!("P{number}"),
                network: format!("192.168.{number}.0/24").parse().ok(),
                gateway: format!("192.168.{number}.1").parse().ok(),
                dns: "192.168.2.5".parse().ok(),
            });
        }
    }
    let (far, near) = (lab.auto(), lab.auto());
    lab.link(router, far);
    let switch = lab.switch("end");
    for device in [router, server, near] {
        lab.link(switch, device);
    }
    // Sans route de retour, la réponse se perd et la raison s'affiche.
    assert_eq!(lab.address(far), "");
    let text = lab.type_in(far, "ipconfig /renew");
    assert!(text.contains("ne peut pas répondre"), "{text}");
    lab.type_in(server, "ip 192.168.2.5/24 192.168.2.1");
    assert_eq!(lab.address(far), "192.168.1.2/24");
    assert_eq!(lab.address(near), "192.168.2.2/24");

    let page = lab.type_in(far, "curl http://intranet.labo/");
    assert_eq!(page, "HTTP/1.0 200 OK\nBonjour été");
    assert!(lab.type_in(far, "ping INTRANET.labo").contains("reçus = 4"));
    assert!(
        lab.type_in(far, "nslookup intranet.labo")
            .ends_with("192.168.2.5")
    );
    assert!(
        lab.type_in(far, "ping ailleurs.labo")
            .contains("ne connaît pas")
    );
    assert!(lab.type_in(server, "curl localhost").starts_with('%'));
    assert!(lab.type_in(server, "curl 192.168.2.5").contains("Bonjour"));
    let refused = lab.type_in(far, "curl 192.168.2.5:8080");
    assert!(refused.contains("TCP 8080"), "{refused}");

    lab.configure(router, "int g0/0;no ip helper-address");
    assert_eq!(lab.address(far), "");
}

#[test]
fn filters_stop_what_they_name() {
    let mut lab = Bench::new();
    let router = lab.router(
        "int g0/0;ip add 192.168.1.1/24;no sh;int g0/1;ip add 192.168.2.1/24;no sh;\
         access-list 100 permit tcp 192.168.1.0 0.0.0.255 host 192.168.2.5 eq 80;\
         access-list 100 deny icmp any any echo;int g0/0;ip access-group 100 in",
    );
    let pc = lab.pc("192.168.1.10/24 192.168.1.1");
    let server = lab.server("192.168.2.5/24 192.168.2.1");
    lab.link(router, pc);
    lab.link(router, server);
    assert!(lab.type_in(pc, "curl 192.168.2.5").contains("Bonjour"));
    let lost = lab.ping(pc, "192.168.2.5");
    let from = Ipv4Addr::new(192, 168, 1, 1);
    let from = from.into();
    assert_eq!(lost.outcome, Outcome::Unreachable { from });
    assert!(lost.reasons[0].contains("« deny icmp any any echo »"));
    assert!(lost.reasons[0].contains("à l'entrée de G0/0"));
    // Ce que rien n'autorise est refusé : ici, la réponse au ping du serveur.
    let lost = lab.ping(server, "192.168.1.10");
    assert_eq!(lost.outcome, Outcome::Lost);
    assert!(lost.reasons[0].contains("aucune règle de la liste 100"));
    let list = lab.show(router, "show access-lists");
    assert!(list.contains("10 permit tcp 192.168.1.0 0.0.0.255 host 192.168.2.5 eq www ("));
    assert!(
        list.contains("20 deny icmp any any echo (1 matches)"),
        "{list}"
    );

    // Seules les réponses entrent ; le reste sort librement.
    lab.configure(
        router,
        "int g0/0;no ip access-group 100 in;ip access-list extended RETOUR;\
         permit tcp any any established;permit icmp any any echo-reply;int g0/1;\
         ip access-group RETOUR in",
    );
    assert!(lab.type_in(pc, "curl 192.168.2.5").contains("Bonjour"));
    assert!(lab.reaches(pc, "192.168.2.5") && !lab.reaches(server, "192.168.1.10"));
    // Le routeur filtre aussi ce qui lui est destiné, mais pas ce qu'il envoie.
    assert!(!lab.reaches(server, "192.168.2.1") && lab.reaches(router, "192.168.2.5"));

    lab.configure(
        router,
        "access-list 10 deny host 192.168.1.10;access-list 10 permit any;int g0/1;\
         no ip access-group RETOUR in;ip access-group 10 out",
    );
    assert!(lab.ping(pc, "192.168.2.5").reasons[0].contains("à la sortie de G0/1"));
    assert!(
        lab.reaches(pc, "192.168.2.1"),
        "le routeur lui-même reste joignable"
    );
    lab.configure(router, "ip access-list standard 10;no 10");
    assert!(lab.reaches(pc, "192.168.2.5"));

    lab.configure(
        router,
        "ip dhcp excluded-address 192.168.1.1 192.168.1.9;ip dhcp excluded-address 192.168.1.50;\
         ip dhcp pool LAN;network 192.168.1.0/24;default-router 192.168.1.1;dns-server 192.168.2.5;\
         int g0/2;no sh;ip helper-address 192.168.2.5;int g0/3;no sh",
    );
    let config = lab.show(router, "sh run");
    let copy = lab.router("int range g0/0-3;no sh");
    lab.configure(copy, &config.replace("\n!", "").replace('\n', ";"));
    assert_eq!(lab.show(copy, "sh run"), config);
    let text = toml::to_string(&lab.0.topology).unwrap();
    assert_eq!(toml::from_str::<Topology>(&text).unwrap(), lab.0.topology);
}

#[test]
fn rules_are_checked() {
    for (text, kept) in [
        ("permit 10.0.0.5", "permit host 10.0.0.5"),
        ("DENY 10.0.0.7 0.0.0.255", "deny 10.0.0.0 0.0.0.255"),
        (
            "permit ip any 10.0.0.0/8",
            "permit ip any 10.0.0.0 0.255.255.255",
        ),
        (
            "deny udp any eq dns host 1.2.3.4 eq 9",
            "deny udp any eq domain host 1.2.3.4 eq 9",
        ),
    ] {
        assert_eq!(text.parse::<Rule>().unwrap().to_string(), kept);
    }
    for wrong in [
        "permit",
        "permit tcp any",
        "permit 10.0.0.0 255.255.255.0",
        "permit icmp any any eq 80",
        "permit tcp any any eq web",
        "allow ip any any",
    ] {
        assert!(wrong.parse::<Rule>().is_err(), "{wrong}");
    }
    let mut lab = Bench::new();
    let router = lab.router("access-list 10 permit any");
    let mut session = Session::new(router);
    let mut say = |line: &str| session.run(&mut lab.0, line).text;
    for line in ["en", "conf t"] {
        say(line);
    }
    assert!(say("access-list 10 permit ip any any").contains("standard"));
    assert!(say("access-list 100 permit any").contains("étendue"));
    assert!(say("access-list 500 permit any").contains("Numéro attendu"));
    assert!(say("ip access-list extended 10").contains("réservé"));
}

impl Guest {
    fn dhcp(&self, message: &Dhcp, from: Ipv4Addr, ports: (u16, u16)) {
        let bytes = message.to_bytes();
        let packet = Packet::udp((from, ports.0), (Ipv4Addr::BROADCAST, ports.1), 64, &bytes);
        self.send(Mac::BROADCAST, None, Payload::Ip(packet));
    }
}

#[test]
fn real_machines_use_the_simulated_services() {
    let mut lab = Bench::new();
    let router = lab.router("ip dhcp pool L;network 10.0.0.0/24;int g0/0;ip add 10.0.0.1/24;no sh");
    let server = lab.server("10.0.0.5/24");
    let switch = lab.switch("end");
    let mut guest = Guest::new(&mut lab, 9, "0.0.0.0");
    for device in [router, server, guest.device] {
        lab.link(switch, device);
    }
    lab.0.refresh();
    let ask = |guest: &Guest, message: &Dhcp| {
        guest.dhcp(message, Ipv4Addr::UNSPECIFIED, (68, 67));
        guest.next_packet().and_then(|packet| packet.dhcp(68))
    };
    let mut message = Dhcp::new(DhcpKind::Discover, 7, guest.mac);
    let offer = ask(&guest, &message).unwrap();
    assert_eq!((offer.kind, offer.id), (DhcpKind::Offer, 7));
    // Une adresse prise est refusée, celle de l'offre acceptée.
    message.kind = DhcpKind::Request;
    message.wanted = Some(Ipv4Addr::new(10, 0, 0, 5));
    assert_eq!(ask(&guest, &message).unwrap().kind, DhcpKind::Nak);
    message.wanted = offer.offered;
    let given = ask(&guest, &message).unwrap();
    assert_eq!(given.kind, DhcpKind::Ack);
    assert_eq!(given.mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
    // Le plan la connaît avant même que la VM s'en serve.
    assert_eq!(lab.0.vm_address(guest.mac), Some(given.offered));
    guest.ip = given.offered.unwrap();

    // Connexion au serveur web, segment par segment.
    let by = guest.resolve("10.0.0.5");
    let say = |flags, seq, ack, data: &[u8]| {
        let (from, to) = ((guest.ip, 50000), (Ipv4Addr::new(10, 0, 0, 5), 80));
        let header = Tcp { flags, seq, ack };
        let packet = Packet::tcp(from, to, 64, header, data);
        guest.send(by, None, Payload::Ip(packet));
        guest.next_packet()
    };
    let hello = say(Tcp::SYN, 1000, 0, b"").unwrap();
    let tcp = hello.segment().unwrap().tcp.unwrap();
    assert_eq!((tcp.flags, tcp.ack), (Tcp::SYN | Tcp::ACK, 1001));
    assert!(say(Tcp::ACK, 1001, tcp.seq + 1, b"").is_none());
    let page = say(Tcp::ACK, 1001, tcp.seq + 1, b"GET / HTTP/1.1\r\n\r\n").unwrap();
    let page = page.segment().unwrap();
    let tcp = page.tcp.unwrap();
    assert!(page.data.ends_with("Bonjour été".as_bytes()) && tcp.has(Tcp::FIN));
    assert_eq!(tcp.ack, 1001 + 18);
    let end = say(Tcp::ACK | Tcp::FIN, 1019, tcp.seq, b"").unwrap();
    assert_eq!(end.segment().unwrap().tcp.unwrap().ack, 1020);
}

#[test]
fn a_real_machine_can_give_addresses() {
    let mut lab = Bench::new();
    let pc = lab.auto();
    let guest = Guest::new(&mut lab, 1, "10.0.0.1");
    lab.link(pc, guest.device);
    assert_eq!(lab.address(pc), "");
    let mut follower = lab.0.follower();
    let renewed = std::thread::spawn(move || follower.renew(pc));
    let started = Instant::now();
    while !renewed.is_finished() {
        assert!(started.elapsed() < Duration::from_secs(10), "sans fin");
        let Some(asked) = guest.next_packet().and_then(|packet| packet.dhcp(67)) else {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        let kind = match asked.kind {
            DhcpKind::Discover => DhcpKind::Offer,
            _ => DhcpKind::Ack,
        };
        let answer = Dhcp {
            server: Some(guest.ip),
            offered: Some(Ipv4Addr::new(10, 0, 0, 77)),
            mask: Some(Ipv4Addr::new(255, 255, 255, 0)),
            ..Dhcp::new(kind, asked.id, asked.client)
        };
        guest.dhcp(&answer, guest.ip, (67, 68));
    }
    let echo = renewed.join().unwrap();
    assert_eq!(
        echo.outcome,
        Outcome::Reply {
            from: guest.ip.into(),
            ttl: 128
        }
    );
    assert_eq!(lab.address(pc), "10.0.0.77/24");
    // Un changement ailleurs ne la fait pas perdre, débrancher le câble si.
    lab.pc("10.0.0.3/24");
    assert_eq!(lab.address(pc), "10.0.0.77/24");
    lab.0.topology.links.clear();
    assert_eq!(lab.address(pc), "");
}

#[test]
fn damaged_messages_are_ignored() {
    let query = dns_query(5, "a.labo").unwrap();
    let ip = Ipv4Addr::new(10, 0, 0, 9);
    let answer = dns_answer(&query, |name| (name == "a.labo").then_some(ip)).unwrap();
    assert_eq!(dns_result(&answer), Some(ip));
    let unknown = dns_answer(&query, |_| None).unwrap();
    assert_eq!((dns_result(&unknown), unknown[3] & 15), (None, 3));
    let message = Dhcp::new(DhcpKind::Offer, 1, Mac([1; 6])).to_bytes();
    assert!(dns_query(5, "a..b").is_none());
    for bytes in [query, answer, message] {
        for end in 0..bytes.len() {
            let cut = &bytes[..end];
            let _ = (
                dns_result(cut),
                dns_answer(cut, |_| Some(ip)),
                Dhcp::read(cut),
            );
            let udp = Packet::udp((ip, 67), (ip, 68), 1, cut);
            let _ = (udp.flow(), udp.dhcp(68), udp.is_answer());
            let mut wrong = bytes.clone();
            wrong[end] ^= 0xFF;
            let _ = (
                dns_result(&wrong),
                dns_answer(&wrong, |_| Some(ip)),
                Dhcp::read(&wrong),
            );
        }
    }
}

#[test]
fn a_loopback_stands_without_a_cable() {
    let (mut lab, [left, _, a, b]) = two_routers();
    lab.configure(
        b,
        "int loopback 0;ip add 2.2.2.2 255.255.255.255;int lo1;ip add 172.16.5.1/24",
    );
    lab.configure(a, "router ospf 1;network 0.0.0.0 255.255.255.255 area 0");
    lab.configure(b, "router ospf 1;network 0.0.0.0 255.255.255.255 area 0");
    assert!(lab.reaches(left, "2.2.2.2") && lab.reaches(left, "172.16.5.1"));
    let routes = lab.show(a, "show ip route");
    assert!(routes.contains("2.2.2.2/32 [110/2]"), "{routes}");
    // OSPF n'en annonce que l'adresse.
    assert!(routes.contains("172.16.5.1/32"), "{routes}");
    let neighbors = lab.show(a, "show ip ospf neighbor");
    assert!(neighbors.contains("172.16.5.1 "), "{neighbors}");
    let brief = lab.show(b, "show ip int brief");
    assert!(brief.contains("Loopback0"), "{brief}");
    assert!(
        lab.show(b, "show run")
            .contains("interface Loopback1\n ip address 172.16.5.1")
    );

    let refused = lab.show(b, "ping 2.2.2.3");
    assert!(refused.contains("0 %"), "{refused}");
    lab.configure(b, "no int lo1;int lo0;shutdown");
    assert!(!lab.reaches(left, "2.2.2.2"));
    let mut session = Session::new(b);
    for line in ["en", "conf t", "int g0/2"] {
        session.run(&mut lab.0, line);
    }
    let refused = session.run(&mut lab.0, "ip address 3.3.3.3/32").text;
    assert!(refused.starts_with('%'), "{refused}");
    // Les réglages se relisent, /32 compris.
    let text = toml::to_string(&lab.0.topology).unwrap();
    assert_eq!(toml::from_str::<Topology>(&text).unwrap(), lab.0.topology);
}

#[test]
fn a_switch_has_its_own_address() {
    let mut lab = Bench::new();
    let switch = lab.switch("vlan 10;int fa0/2;sw acc vlan 10;int fa0/3;sw mode trunk");
    let (near, far) = (
        lab.pc("192.168.1.10/24 192.168.1.1"),
        lab.pc("192.168.10.10/24 192.168.10.1"),
    );
    let router = lab.router(
        "int g0/0;ip add 192.168.1.1/24;no sh;int g0/0.10;encap dot1q 10;ip add 192.168.10.1/24",
    );
    for device in [near, far, router] {
        lab.link(switch, device);
    }
    assert!(
        lab.show(switch, "ping 192.168.1.10")
            .contains("pas d'adresse IP")
    );
    lab.configure(
        switch,
        "interface vlan 1;ip address 192.168.1.2 255.255.255.0",
    );
    assert!(!lab.reaches(near, "192.168.1.2"), "éteinte au départ");
    lab.configure(switch, "int vlan 1;no shutdown");
    assert!(lab.reaches(near, "192.168.1.2"));
    assert!(lab.show(switch, "ping 192.168.1.10").contains("!!!!!"));
    assert!(lab.show(switch, "show arp").contains("192.168.1.10"));
    // Sans passerelle, il ne répond qu'à son réseau.
    assert!(!lab.reaches(far, "192.168.1.2"));
    lab.configure(switch, "ip default-gateway 192.168.1.1");
    assert!(lab.reaches(far, "192.168.1.2"));
    assert!(lab.show(switch, "ping 192.168.10.10").contains("!!!!!"));
    let config = lab.show(switch, "show run");
    assert!(
        config.contains("interface Vlan1\n ip address 192.168.1.2"),
        "{config}"
    );
    assert!(config.contains("ip default-gateway 192.168.1.1"));
    lab.configure(switch, "no interface vlan 1");
    assert!(!lab.reaches(near, "192.168.1.2"));
}

#[test]
fn routers_teach_each_other_by_eigrp() {
    let (mut lab, [left, right, a, b]) = two_routers();
    lab.configure(
        a,
        "router eigrp 7;network 192.168.1.0;network 10.0.0.0 0.0.0.3;no auto-summary",
    );
    lab.configure(
        b,
        "int lo0;ip add 2.2.2.2/24;router eigrp 8;network 0.0.0.0 255.255.255.255",
    );
    assert!(!lab.reaches(left, "192.168.2.10"), "numéros différents");
    lab.configure(
        b,
        "no router eigrp 8;router eigrp 7;network 0.0.0.0 255.255.255.255",
    );
    assert!(lab.reaches(left, "192.168.2.10") && lab.reaches(right, "192.168.1.10"));
    // Les valeurs que donnent de vrais routeurs Cisco.
    let routes = lab.show(a, "show ip route");
    assert!(
        routes.contains("D    192.168.2.0/24 [90/3072] via 10.0.0.2"),
        "{routes}"
    );
    assert!(routes.contains("2.2.2.0/24 [90/130816]"), "{routes}");
    let neighbors = lab.show(a, "show ip eigrp neighbors");
    assert!(
        neighbors.contains("10.0.0.2         2.2.2.2"),
        "{neighbors}"
    );
    let config = lab.show(a, "show run");
    assert!(config.contains("router eigrp 7\n network 192.168.1.0\n network 10.0.0.0 0.0.0.3"));

    lab.configure(
        b,
        "ip route 0.0.0.0 0.0.0.0 192.168.2.10;router eigrp 7;redistribute static",
    );
    let routes = lab.show(a, "show ip route");
    assert!(routes.contains("D EX*0.0.0.0/0 [170/3072]"), "{routes}");
    lab.configure(b, "router eigrp 7;passive-interface g0/1");
    assert!(!lab.reaches(left, "192.168.2.10"));
}

#[test]
fn eigrp_prefers_the_fastest_way() {
    let eigrp = |_| "router eigrp 1;network 0.0.0.0 255.255.255.255".into();
    let (mut lab, _, routers) = square(eigrp);
    let before = lab.show(routers[0], "show ip route");
    // Un câble ralenti fait passer par l'autre côté.
    let slow = before
        .lines()
        .find(|line| line.starts_with('D') && line.contains("[90/3328]"));
    let out = slow.unwrap().rsplit(", ").next().unwrap().to_owned();
    lab.configure(routers[0], &format!("int {out};bandwidth 1000;delay 2000"));
    let after = lab.show(routers[0], "show ip route");
    let far = slow.unwrap().split_whitespace().nth(1).unwrap();
    let line = after.lines().find(|line| line.contains(far)).unwrap();
    assert!(!line.ends_with(&out), "{before}\n{after}");
}

/// Deux réseaux IPv6 séparés par deux routeurs, aux PC sans réglage.
fn six_network() -> (Bench, [u32; 4]) {
    let mut lab = Bench::new();
    let [left, right] = [(); 2].map(|()| lab.0.topology.add(Kind::pc(), 0.0, 0.0));
    let router = |n: u8, other: u8| {
        format!(
            "ipv6 unicast-routing;int g0/0;ipv6 address 2001:db8:{n}::1/64;no sh;int g0/1;\
             ipv6 address fe80::{n} link-local;no sh;ipv6 route 2001:db8:{other}::/64 g0/1 \
             fe80::{other}"
        )
    };
    let (a, b) = (lab.router(&router(1, 2)), lab.router(&router(2, 1)));
    lab.link(left, a);
    lab.link(right, b);
    lab.link(a, b);
    lab.0.refresh();
    (lab, [left, right, a, b])
}

#[test]
fn ipv6_addresses_come_from_the_router() {
    let (mut lab, [left, right, a, b]) = six_network();
    let own = |lab: &Bench, id| lab.0.addresses6(id)[0].ip().to_string();
    let (near, far) = (own(&lab, left), own(&lab, right));
    assert!(
        near.starts_with("2001:db8:1:") && near.contains("ff:fe00"),
        "{near}"
    );
    assert!(lab.reaches(left, &far) && lab.reaches(right, &near));
    let trace = lab.type_in(left, &format!("tracert {far}"));
    let hops: Vec<_> = trace.lines().skip(1).map(|l| l[5..].to_owned()).collect();
    // Entre eux, les routeurs n'ont que des adresses de lien local.
    assert_eq!(hops, ["2001:db8:1::1", "2001:db8:2::1", &far]);
    assert!(lab.show(a, "ping 2001:db8:2::1").contains("!!!!!"));
    let config = lab.type_in(left, "ipconfig");
    assert!(
        config.contains("(automatique)") && config.contains("fe80::"),
        "{config}"
    );
    let routes = lab.show(a, "show ipv6 route");
    assert!(
        routes.contains("S    2001:db8:2::/64 [1/0] via fe80::2, G0/1"),
        "{routes}"
    );
    assert!(lab.show(a, "show ipv6 neighbors").contains("fe80::2"));
    let shown = lab.show(b, "show run");
    for line in [
        "ipv6 unicast-routing",
        " ipv6 address fe80::2 link-local",
        "ipv6 route 2001:db8:1::/64 GigabitEthernet0/1 fe80::1",
    ] {
        assert!(shown.contains(line), "{line} : {shown}");
    }
    let text = toml::to_string(&lab.0.topology).unwrap();
    assert_eq!(toml::from_str::<Topology>(&text).unwrap(), lab.0.topology);
}

#[test]
fn ipv6_failures_are_explained() {
    let (mut lab, [left, right, a, b]) = six_network();
    let far = lab.0.addresses6(right)[0].ip().to_string();
    let why = |lab: &mut Bench, to: &str| lab.ping(left, to).reasons.join(" / ");
    assert!(why(&mut lab, "2001:db8:9::1").contains("aucune route IPv6"));
    assert!(why(&mut lab, "2001:db8:2::99").contains("personne ne répond"));
    lab.configure(b, "no ipv6 unicast-routing");
    // Sans annonce, l'adresse de droite disparaît aussi.
    lab.0.refresh();
    assert!(lab.0.addresses6(right).is_empty());
    lab.type_in(right, "ipv6 2001:db8:2::10/64 2001:db8:2::1");
    assert!(why(&mut lab, "2001:db8:2::10").contains("unicast-routing"));
    lab.configure(b, "ipv6 unicast-routing");
    assert!(lab.reaches(left, "2001:db8:2::10") && !lab.reaches(left, &far));
    lab.configure(a, "int g0/0;no ipv6 address");
    assert!(why(&mut lab, "2001:db8:2::10").contains("aucun routeur"));
    // Les deux IPv6 se suffisent sur un même câble.
    for (typed, refused) in [
        ("ipv6 2001:db8:1::/64", "réseau lui-même"),
        ("ipv6 fe80::1/64", "lien local"),
        ("ipv6 bonjour", "n'est pas une adresse"),
    ] {
        assert!(lab.type_in(left, typed).contains(refused), "{typed}");
    }
}

#[test]
fn ipv6_follows_vlans_and_real_machines() {
    let mut lab = Bench::new();
    let switch = lab.switch(
        "vlan 10;int fa0/2;sw acc vlan 10;int fa0/4;sw acc vlan 10;int fa0/3;sw mode trunk",
    );
    let [one, ten] = [(); 2].map(|()| lab.0.topology.add(Kind::pc(), 0.0, 0.0));
    let router = lab.router(
        "ipv6 unicast-routing;int g0/0;ipv6 addr 2001:db8:1::1/64;no sh;int g0/0.10;\
         encap dot1q 10;ipv6 addr 2001:db8:a::/64 eui-64",
    );
    for device in [one, ten, router] {
        lab.link(switch, device);
    }
    let card = Mac([0x52, 0x54, 0, 1, 2, 3]);
    let vm = lab
        .0
        .topology
        .add(Kind::Vm(Vm { card: Some(card) }), 0.0, 0.0);
    lab.link(switch, vm);
    lab.0.refresh();
    let ip = lab.0.addresses6(ten)[0].ip();
    assert!(ip.to_string().starts_with("2001:db8:a:"));
    assert!(lab.reaches(one, &ip.to_string()));

    // La VM cherche un routeur, puis l'adresse du PC de son VLAN.
    let (tx, frames) = channel();
    let tx = Mutex::new(tx);
    let send = Arc::new(move |bytes| drop(tx.lock().unwrap().send(bytes)));
    let wire = lab.0.wire();
    wire.plug(card, send);
    let own = card.local_address();
    let ask = |packet: crate::wire::Packet6, to| {
        let frame = Frame {
            from: card,
            to,
            vlan: None,
            payload: Payload::Ip6(packet),
        };
        wire.receive(card, &frame.to_bytes());
        let heard: Vec<Frame> = frames
            .try_iter()
            .filter_map(|b: Vec<u8>| Frame::read(&b))
            .collect();
        heard
            .into_iter()
            .filter_map(|frame| match frame.payload {
                Payload::Ip6(packet) => Some((frame.from, packet)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut question = vec![0x60, 0, 0, 0, 0, 8, 58, 255];
    question.extend(own.octets());
    question.extend(crate::wire::ROUTERS.octets());
    question.extend([133, 0, 0, 0, 0, 0, 0, 0]);
    let question = crate::wire::Packet6::read(&question).unwrap();
    let heard = ask(question, Mac([0x33, 0x33, 0, 0, 0, 2]));
    let presented = |(_, packet): &(Mac, crate::wire::Packet6)| {
        matches!(packet.near(), Some(crate::wire::Near::RouterAnswer))
            && packet
                .to_bytes()
                .windows(6)
                .any(|b| b == [0x20, 1, 0xD, 0xB8, 0, 0xA])
    };
    assert!(
        heard.iter().any(presented),
        "le routeur de son VLAN se présente"
    );

    let target = ip;
    let question = crate::wire::Packet6::question(own, card, target);
    let heard = ask(question.clone(), crate::wire::group_mac(question.to));
    let pc = Mac::of(ten, 0);
    assert!(heard.iter().any(|(from, _)| *from == pc));
    let ping = crate::wire::Packet6::request(own, ip, 64, 5);
    let heard = ask(ping, pc);
    let replied = |(_, p): &(Mac, crate::wire::Packet6)| p.message() == Message::Reply;
    assert!(heard.iter().any(replied));
    // La somme d'un message reçu, en-tête fictif compris, tombe juste.
    let (_, reply) = heard.iter().find(|h| replied(h)).unwrap();
    let bytes = reply.to_bytes();
    let mut whole = bytes[8..40].to_vec();
    whole.extend([0, 0, bytes[4], bytes[5], 0, 0, 0, 58]);
    whole.extend(&bytes[40..]);
    assert_eq!(checksum(&whole), 0);
}
