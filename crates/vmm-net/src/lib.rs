//! Réseau « utilisateur » : un routeur NAT logiciel, sans pilote ni droits
//! administrateur.
//!
//! Une VM y est seule ([`UserNetwork`]), ou reliée à d'autres par un
//! [`Switch`]. Ses connexions TCP et ses datagrammes UDP ressortent par des
//! sockets ordinaires de l'hôte :
//!
//! | Adresse | Rôle |
//! |---|---|
//! | 10.0.2.2 | passerelle et serveur DHCP |
//! | 10.0.2.3 | DNS, relayé vers celui de l'hôte |
//! | 10.0.2.15 | invité, quand il est seul |
//!
//! Rien ne peut entrer depuis l'extérieur, sauf par les ports redirigés, et
//! l'invité n'atteint pas les services que l'hôte réserve à 127.0.0.1. La passerelle
//! peut rendre des services à l'invité, voir [`UserNetwork::serve`].

mod cable;
mod dhcp;
mod dns;
mod forward;
mod frame;
mod host;
mod nat;
mod settings;
mod switch;
mod tcp;
mod udp;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use mio::{Poll, Token, Waker};

use crate::cable::KEY_LEN;
use crate::forward::Forwards;
use crate::host::Host;
use crate::nat::{Nat, Parts};

pub use cable::{SwitchPort, Unplugged};
pub use settings::{Forward, Lease, Mac, NetworkSettings, Protocol, Subnet};
pub use switch::{Switch, Tap};
pub use vmm_devices::NetBackend;

/// Répond à une connexion de l'invité, jusqu'à sa fin.
pub type Service = Arc<dyn Fn(TcpStream) + Send + Sync>;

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
    /// Ce que le thread emportera à son démarrage. Le verrou permet au
    /// commutateur de partager ce réseau entre ses threads.
    idle: Mutex<Option<Parts>>,
    leases: Arc<Mutex<Vec<Lease>>>,
    thread: Option<JoinHandle<()>>,
}

impl UserNetwork {
    /// Échoue si l'un des ports à rediriger est déjà pris.
    pub fn new(settings: &NetworkSettings) -> io::Result<Self> {
        Self::with_gateway_target(settings, None)
    }

    fn with_gateway_target(
        settings: &NetworkSettings,
        gateway_target: Option<IpAddr>,
    ) -> io::Result<Self> {
        let poll = Poll::new()?;
        let waker = Waker::new(poll.registry(), WAKE_TOKEN)?;
        let (from_guest, frames) = sync_channel(FROM_GUEST_LIMIT);
        let leases = Arc::new(Mutex::new(settings.leases.clone()));
        let mut last_token = WAKE_TOKEN.0;
        let subnet = settings.subnet;
        let registry = poll.registry();
        let forwards = Forwards::open(&settings.forwards, subnet, registry, &mut last_token)?;
        Ok(Self {
            shared: Arc::new(Shared {
                to_guest: Mutex::default(),
                waker,
                wake_pending: AtomicBool::new(false),
            }),
            from_guest: Some(from_guest),
            idle: Mutex::new(Some(Parts {
                subnet,
                poll,
                frames,
                host: Host::new(settings, gateway_target),
                dhcp: dhcp::Server::new(settings, leases.clone()),
                forwards,
                last_token,
            })),
            leases,
            thread: None,
        })
    }

    /// Confie à `service` les connexions de l'invité vers ce port de la passerelle.
    /// Sans effet une fois le réseau démarré.
    pub fn serve(&mut self, port: u16, service: Service) {
        if let Some(parts) = self.idle.get_mut().unwrap() {
            parts.host.services.push((port, service));
        }
    }

    fn leases(&self) -> Vec<Lease> {
        self.leases.lock().unwrap().clone()
    }

    fn push(&self, frame: Vec<u8>) {
        if let Some(from_guest) = &self.from_guest {
            // Échoue si le NAT s'est arrêté : le câble est comme débranché.
            if from_guest.send(frame).is_ok() {
                self.shared.wake_nat();
            }
        }
    }

    fn pop(&self) -> Option<Vec<u8>> {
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

impl NetBackend for UserNetwork {
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> io::Result<()> {
        let Some(parts) = self.idle.get_mut().unwrap().take() else {
            return Err(io::Error::other("réseau déjà démarré"));
        };
        let nat = Nat::new(parts, self.shared.clone(), wake);
        let builder = thread::Builder::new().name("nat".into());
        self.thread = Some(builder.spawn(move || nat.run())?);
        Ok(())
    }

    fn send(&mut self, frame: Vec<u8>) {
        self.push(frame);
    }

    fn has_frame(&self) -> bool {
        !self.shared.to_guest.lock().unwrap().frames.is_empty()
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        self.pop()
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
