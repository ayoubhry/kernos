//! Octets échangés par les périphériques d'une VM, pour en suivre l'activité.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::NetBackend;

/// Total depuis le démarrage, vu depuis l'invité.
#[derive(Default)]
pub struct Traffic {
    received: AtomicU64,
    sent: AtomicU64,
}

impl Traffic {
    pub(crate) fn receive(&self, len: usize) {
        self.received.fetch_add(len as u64, Ordering::Relaxed);
    }

    pub(crate) fn send(&self, len: usize) {
        self.sent.fetch_add(len as u64, Ordering::Relaxed);
    }

    /// Octets lus sur un disque, ou reçus du réseau.
    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    /// Octets écrits sur un disque, ou envoyés sur le réseau.
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }
}

/// Réseau dont on compte les octets.
pub struct Metered<B> {
    network: B,
    traffic: Arc<Traffic>,
}

impl<B> Metered<B> {
    pub fn new(network: B, traffic: Arc<Traffic>) -> Self {
        Self { network, traffic }
    }
}

impl<B: NetBackend> NetBackend for Metered<B> {
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> io::Result<()> {
        self.network.start(wake)
    }

    fn send(&mut self, frame: Vec<u8>) {
        self.traffic.send(frame.len());
        self.network.send(frame);
    }

    fn has_frame(&self) -> bool {
        self.network.has_frame()
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        let frame = self.network.receive()?;
        self.traffic.receive(frame.len());
        Some(frame)
    }
}
