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
mod services;
#[cfg(test)]
mod tests;
mod topology;
mod wire;

pub use address::{Address, Mac, Subnet};
pub use console::{Output, Session};
pub use engine::{Cargo, Echo, Hop, Lab, Outcome, ToVm, Wire};
pub use filter::{Acl, Detail, Protocol, Rule};
pub use services::{PAGE_LEN, WEB};
pub use topology::{
    Device, DhcpServer, End, Interface, Kind, Link, Pc, Pool, PortMode, Range, Record, Route,
    Router, Server, Switch, SwitchPort, Topology, Vlan, Vm,
};
