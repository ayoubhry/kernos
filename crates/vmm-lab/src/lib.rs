//! Labo réseau : PC, serveurs, switchs et routeurs simulés, auxquels de vraies VM se
//! branchent.
//!
//! [`Topology`] décrit le labo et s'enregistre ; [`Lab`] y fait circuler des
//! trames, et y relie les VM par son [`Wire`] ; [`Session`] est la console d'un
//! appareil.

mod address;
mod console;
mod engine;
mod filter;
mod routing;
mod services;
#[cfg(test)]
mod tests;
mod topology;
mod wire;

pub use address::{Address, Address6, Mac, Subnet, Subnet6};
pub use console::{Output, Session};
pub use engine::{
    Card6, Cargo, Echo, Hop, Known6, Lab, Outcome, ToVm, Translation, Translations, Wire,
};
pub use filter::{Acl, Detail, Protocol, Rule};
pub use routing::{Eigrp, Known, Neighbor, Ospf, OspfNetwork, Rip, Sharing, Source, classful};
pub use services::{PAGE_LEN, WEB};
pub use topology::{
    Device, DhcpServer, End, Interface, Kind, Link, Nat, NatPool, NatPorts, NatRule, NatSide,
    NatStatic, NatTarget, Pc, Pool, PortMode, Range, Record, Route, Route6, Router, Server, Svi,
    Switch, SwitchPort, Topology, Vlan, Vm,
};
