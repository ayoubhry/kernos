//! Traduction d'adresses des routeurs (NAT), entre leurs côtés intérieur et
//! extérieur.

use super::*;
use crate::topology::{NatSide, NatTarget, Router};
use crate::wire::Speaker;

/// Un vrai routeur les oublie avec le temps ; ici, les plus anciennes partent.
const MAX_FLOWS: usize = 4096;
/// Premier port donné quand celui du client est déjà pris.
const FIRST_SHARED_PORT: u16 = 1024;

/// Échange dont l'adresse et le port sont traduits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Translation {
    pub protocol: &'static str,
    pub local: Speaker,
    pub global: Speaker,
    pub outside: Speaker,
}

#[derive(Debug, Clone, Default)]
pub struct Translations {
    pub flows: VecDeque<Translation>,
    /// Adresse prêtée à chaque appareil par une plage sans partage.
    pub addresses: BTreeMap<Ipv4Addr, Ipv4Addr>,
    /// Paquets traduits.
    pub hits: u64,
}

fn settings(device: &Device) -> Option<&Router> {
    match &device.kind {
        Kind::Router(router) => Some(router),
        _ => None,
    }
}

pub(super) fn side(device: &Device, place: usize) -> Option<NatSide> {
    settings(device)?.interfaces.get(place)?.nat
}

impl Lab {
    pub fn translations(&mut self, device: u32) -> Translations {
        self.refresh();
        let state = self.shared.state();
        state.learned.nat.get(&device).cloned().unwrap_or_default()
    }

    pub fn forget_translations(&mut self, device: u32) {
        self.refresh();
        self.shared.state().learned.nat.remove(&device);
    }
}

impl Run<'_> {
    /// Vrai pour une adresse que le routeur prend à la place d'une autre.
    pub(super) fn is_nat_address(&self, device: &Device, ip: Ipv4Addr) -> bool {
        let Some(nat) = settings(device).map(|router| &router.nat) else {
            return false;
        };
        let in_pool = nat.pools.iter().any(|pool| pool.range.contains(ip));
        in_pool || nat.statics.iter().any(|fixed| fixed.global == ip)
    }

    /// Paquet qui arrive de l'extérieur, remis à l'adresse intérieure. `None` si
    /// aucune traduction ne le concerne.
    pub(super) fn translate_in(&mut self, device: &Device, packet: &Packet) -> Option<Packet> {
        let nat = &settings(device)?.nat;
        let talk = packet.talk();
        let to = talk.map_or(packet.to, |talk| talk.to.0);
        let fixed = nat.statics.iter().filter(|fixed| fixed.global == to);
        let by_port = fixed.clone().find_map(|fixed| {
            let (ports, talk) = (fixed.ports?, talk?);
            let is_it = talk.protocol == ports.protocol() && talk.to.1 == ports.global;
            is_it.then_some((fixed.local, Some(ports.local)))
        });
        let whole = || {
            let mut fixed = fixed.clone().filter(|fixed| fixed.ports.is_none());
            fixed.next().map(|fixed| (fixed.local, None))
        };
        let table = self.learned.nat.entry(device.id).or_default();
        let by_flow = || {
            let talk = talk?;
            let is_it = |flow: &&Translation| {
                let same = (flow.protocol, flow.global, flow.outside);
                same == (talk.protocol, talk.to, talk.from)
            };
            let flow = table.flows.iter().find(is_it)?;
            Some((flow.local.0, Some(flow.local.1)))
        };
        let by_address = || {
            let mut lent = table.addresses.iter();
            lent.find(|(_, global)| **global == to)
                .map(|(local, _)| (*local, None))
        };
        let (ip, port) = by_port
            .or_else(whole)
            .or_else(by_flow)
            .or_else(by_address)?;
        table.hits += 1;
        Some(packet.with_target(ip, port))
    }

    /// Paquet qui part vers l'extérieur, présenté sous son adresse publique.
    pub(super) fn translate_out(
        &mut self,
        device: &Device,
        packet: &Packet,
    ) -> Result<Packet, String> {
        let Some(router) = settings(device) else {
            return Ok(packet.clone());
        };
        let nat = &router.nat;
        let talk = packet.talk();
        let from = talk.map_or(packet.from, |talk| talk.from.0);
        let fixed = nat.statics.iter().filter(|fixed| fixed.local == from);
        let by_port = fixed.clone().find_map(|fixed| {
            let (ports, talk) = (fixed.ports?, talk?);
            let is_it = talk.protocol == ports.protocol() && talk.from.1 == ports.local;
            is_it.then_some((fixed.global, Some(ports.global)))
        });
        let whole = || {
            let mut fixed = fixed.clone().filter(|fixed| fixed.ports.is_none());
            fixed.next().map(|fixed| (fixed.global, None))
        };
        let table = self.learned.nat.entry(device.id).or_default();
        if let Some((ip, port)) = by_port.or_else(whole) {
            table.hits += 1;
            return Ok(packet.with_source(ip, port));
        }

        let chosen = nat.rules.iter().find(|rule| {
            let verdict = router.acl(&rule.list).map(|acl| acl.verdict(packet));
            // Il faut une règle qui l'autorise, et pas seulement une liste vide.
            matches!(verdict, Some((true, Some(_))))
        });
        let Some(rule) = chosen else {
            return Ok(packet.clone());
        };
        let addresses: Vec<Ipv4Addr> = match &rule.to {
            NatTarget::Interface(name) => {
                let mut interfaces = router.interfaces.iter();
                let interface = interfaces.find(|interface| interface.name() == *name);
                let address = interface.and_then(|interface| interface.address);
                let address = address.ok_or_else(|| format!("NAT : {name} n'a pas d'adresse"))?;
                vec![address.ip()]
            }
            NatTarget::Pool(name) => {
                let pool = nat.pools.iter().find(|pool| pool.name == *name);
                let pool = pool.ok_or_else(|| format!("la plage NAT {name} n'existe pas"))?;
                pool.range.addresses().collect()
            }
        };
        let is_reserved = |ip: Ipv4Addr| {
            let mut whole = nat.statics.iter().filter(|fixed| fixed.ports.is_none());
            whole.any(|fixed| fixed.global == ip)
        };
        if !rule.overload {
            let lent = table.addresses.get(&from).copied();
            let is_free = |ip: &Ipv4Addr| {
                !is_reserved(*ip) && table.addresses.values().all(|used| used != ip)
            };
            let given = lent
                .filter(|ip| addresses.contains(ip))
                .or_else(|| addresses.iter().copied().find(is_free))
                .ok_or("plus aucune adresse libre dans la plage NAT")?;
            table.addresses.insert(from, given);
            table.hits += 1;
            return Ok(packet.with_source(given, None));
        }

        let talk = talk.ok_or("le NAT ne sait pas partager une adresse pour ce paquet")?;
        let known = table.flows.iter().find(|flow| {
            (flow.protocol, flow.local, flow.outside) == (talk.protocol, talk.from, talk.to)
        });
        let global = match known {
            Some(flow) => flow.global,
            None => {
                let is_used = |global: Speaker| {
                    let mut flows = table.flows.iter();
                    let by_flow = flows.any(|flow| {
                        flow.protocol == talk.protocol
                            && flow.global == global
                            && flow.local != talk.from
                    });
                    let mut fixed = nat.statics.iter();
                    by_flow
                        || fixed.any(|fixed| {
                            let is_it = |ports: crate::topology::NatPorts| {
                                ports.protocol() == talk.protocol && ports.global == global.1
                            };
                            fixed.global == global.0 && fixed.ports.is_some_and(is_it)
                        })
                };
                // Le même port que le client, tant que personne ne l'a pris.
                let ports = || std::iter::once(talk.from.1).chain(FIRST_SHARED_PORT..=u16::MAX);
                let mut speakers = addresses
                    .iter()
                    .filter(|ip| !is_reserved(**ip))
                    .flat_map(|&ip| ports().map(move |port| (ip, port)));
                let global = speakers.find(|speaker| !is_used(*speaker));
                let global = global.ok_or("plus aucun port libre pour le NAT")?;
                if table.flows.len() >= MAX_FLOWS {
                    table.flows.pop_front();
                }
                table.flows.push_back(Translation {
                    protocol: talk.protocol,
                    local: talk.from,
                    global,
                    outside: talk.to,
                });
                global
            }
        };
        table.hits += 1;
        Ok(packet.with_source(global.0, Some(global.1)))
    }
}
