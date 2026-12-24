//! Réseau « utilisateur » : un routeur NAT logiciel, sans pilote ni droits
//! administrateur.
//!
//! L'invité voit un petit réseau Ethernet privé. Ses connexions TCP et ses
//! datagrammes UDP ressortent par des sockets ordinaires de l'hôte :
//!
//! | Adresse | Rôle |
//! |---|---|
//! | 10.0.2.2 | passerelle et serveur DHCP |
//! | 10.0.2.3 | DNS, relayé vers celui de l'hôte |
//! | 10.0.2.15 | invité |
//!
//! Rien ne peut entrer depuis l'extérieur, et l'invité n'atteint pas les
//! services que l'hôte réserve à 127.0.0.1.

mod dhcp;
mod dns;
mod frame;
mod host;
mod nat;
mod tcp;
mod udp;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use mio::{Poll, Token, Waker};
use smoltcp::wire::EthernetAddress;
use vmm_devices::NetBackend;

use crate::host::Host;
use crate::nat::Nat;

const GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
const DNS: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);
const GUEST: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const PREFIX_LEN: u8 = 24;
const GATEWAY_MAC: EthernetAddress = EthernetAddress([0x52, 0x55, 10, 0, 2, 2]);

const WAKE_TOKEN: Token = Token(0);
/// Trames de l'invité en attente ; au-delà, sa file d'émission patiente.
const FROM_GUEST_LIMIT: usize = 512;
/// Trames pour l'invité à partir desquelles TCP cesse d'en produire.
const TO_GUEST_LIMIT: usize = 512;

/// Trames en route vers l'invité.
#[derive(Default)]
struct ToGuest {
    frames: VecDeque<Vec<u8>>,
    /// TCP attend que la file se vide.
    stalled: bool,
}

struct Shared {
    to_guest: Mutex<ToGuest>,
    waker: Waker,
    /// Évite un appel système par trame quand le NAT est déjà prévenu.
    wake_pending: AtomicBool,
}

impl Shared {
    fn wake_nat(&self) {
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            // N'échoue qu'à court de ressources ; le NAT se réveille de toute
            // façon périodiquement.
            let _ = self.waker.wake();
        }
    }
}

pub struct UserNetwork {
    shared: Arc<Shared>,
    /// `None` seulement pendant la destruction, pour arrêter le thread.
    from_guest: Option<SyncSender<Vec<u8>>>,
    /// Ce que le thread emportera à son démarrage.
    idle: Option<(Poll, Receiver<Vec<u8>>, Host)>,
    thread: Option<JoinHandle<()>>,
}

impl UserNetwork {
    pub fn new() -> io::Result<Self> {
        Self::with_gateway_target(None)
    }

    /// `gateway_target` est l'hôte joint derrière 10.0.2.2, s'il y en a un.
    fn with_gateway_target(gateway_target: Option<IpAddr>) -> io::Result<Self> {
        let poll = Poll::new()?;
        let waker = Waker::new(poll.registry(), WAKE_TOKEN)?;
        let (from_guest, frames) = sync_channel(FROM_GUEST_LIMIT);
        Ok(Self {
            shared: Arc::new(Shared {
                to_guest: Mutex::default(),
                waker,
                wake_pending: AtomicBool::new(false),
            }),
            from_guest: Some(from_guest),
            idle: Some((poll, frames, Host::new(gateway_target))),
            thread: None,
        })
    }
}

impl NetBackend for UserNetwork {
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> io::Result<()> {
        let Some((poll, frames, host)) = self.idle.take() else {
            return Err(io::Error::other("réseau déjà démarré"));
        };
        let nat = Nat::new(poll, self.shared.clone(), frames, host, wake);
        let builder = thread::Builder::new().name("nat".into());
        self.thread = Some(builder.spawn(move || nat.run())?);
        Ok(())
    }

    fn send(&mut self, frame: Vec<u8>) {
        if let Some(from_guest) = &self.from_guest {
            // Échoue si le NAT s'est arrêté : le câble est comme débranché.
            if from_guest.send(frame).is_ok() {
                self.shared.wake_nat();
            }
        }
    }

    fn has_frame(&self) -> bool {
        !self.shared.to_guest.lock().unwrap().frames.is_empty()
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        let mut to_guest = self.shared.to_guest.lock().unwrap();
        let frame = to_guest.frames.pop_front();
        if to_guest.stalled && to_guest.frames.len() <= TO_GUEST_LIMIT / 2 {
            to_guest.stalled = false;
            drop(to_guest);
            self.shared.wake_nat();
        }
        frame
    }
}

impl Drop for UserNetwork {
    fn drop(&mut self) {
        // Le NAT s'arrête en trouvant ce canal fermé.
        self.from_guest = None;
        let _ = self.shared.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
