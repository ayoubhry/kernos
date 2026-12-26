//! Commutateur Ethernet qui relie plusieurs VM, et le routeur de leur réseau
//! s'il en a un.
//!
//! Chaque VM est dans son propre processus : elle s'y branche avec un
//! [`SwitchPort`](crate::SwitchPort).

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use vmm_devices::NetBackend;

use crate::cable::{self, Queue, read_frames, write_frames};
use crate::settings::{Lease, NetworkSettings};
use crate::{KEY_LEN, UserNetwork};

/// Au-delà, la table des adresses repart de zéro.
const MAX_ADDRESSES: usize = 4096;

type PortId = u64;
/// Prise de ce qui est dans ce processus : le routeur, ou un [`Tap`]. Les VM ont
/// les suivantes.
const INNER: PortId = 0;

struct Port {
    queue: Arc<Queue>,
    /// Pour débrancher la VM ; `None` pour la prise intérieure.
    stream: Option<TcpStream>,
}

#[derive(Default)]
struct Ports {
    ports: HashMap<PortId, Port>,
    /// Prise derrière laquelle chaque adresse a été vue.
    addresses: HashMap<[u8; 6], PortId>,
    last_id: PortId,
}

#[derive(Default)]
struct Fabric {
    ports: Mutex<Ports>,
    stopping: AtomicBool,
}

impl Fabric {
    /// Envoie une trame là où se trouve son destinataire, ou partout s'il est
    /// inconnu.
    fn forward(&self, from: PortId, frame: Vec<u8>) {
        let Some((&to, rest)) = frame.split_first_chunk::<6>() else {
            return;
        };
        let Some(&source) = rest.first_chunk::<6>() else {
            return;
        };
        let is_group = |address: [u8; 6]| address[0] & 1 != 0;
        let mut ports = self.ports.lock().unwrap();
        if !is_group(source) && ports.addresses.get(&source) != Some(&from) {
            if ports.addresses.len() >= MAX_ADDRESSES {
                ports.addresses.clear();
            }
            ports.addresses.insert(source, from);
        }
        let known = ports.addresses.get(&to).filter(|_| !is_group(to));
        let queues: Vec<Arc<Queue>> = match known {
            Some(port) if *port == from => return,
            Some(port) => ports.ports.get(port).map(|p| p.queue.clone()),
            None => None,
        }
        .map_or_else(
            || {
                let others = ports.ports.iter().filter(|&(&id, _)| id != from);
                others.map(|(_, port)| port.queue.clone()).collect()
            },
            |queue| vec![queue],
        );
        drop(ports);
        if let Some((last, others)) = queues.split_last() {
            for queue in others {
                queue.push(frame.clone());
            }
            last.push(frame);
        }
    }

    /// Branche ce qui est dans ce processus.
    fn plug_inside(&self) -> Arc<Queue> {
        let queue = Arc::<Queue>::default();
        let port = Port {
            queue: queue.clone(),
            stream: None,
        };
        self.ports.lock().unwrap().ports.insert(INNER, port);
        queue
    }

    fn plug(&self, stream: TcpStream) -> (PortId, Arc<Queue>) {
        let queue = Arc::<Queue>::default();
        let mut ports = self.ports.lock().unwrap();
        ports.last_id += 1;
        let id = ports.last_id;
        let port = Port {
            queue: queue.clone(),
            stream: Some(stream),
        };
        ports.ports.insert(id, port);
        (id, queue)
    }

    fn unplug(&self, id: PortId) {
        let mut ports = self.ports.lock().unwrap();
        ports.addresses.retain(|_, port| *port != id);
        if let Some(port) = ports.ports.remove(&id) {
            port.queue.close();
        }
    }

    /// Sert une VM jusqu'à ce qu'elle se débranche.
    fn serve(&self, mut stream: TcpStream, key: &str) -> io::Result<()> {
        cable::check_key(&mut stream, key)?;
        let writer = stream.try_clone()?;
        let (id, queue) = self.plug(stream.try_clone()?);
        // Branchée pendant l'arrêt, elle aurait pu être oubliée.
        let stopping = self.stopping.load(Ordering::SeqCst);
        if !stopping && cable::accept(&mut stream).is_ok() {
            thread::scope(|scope| {
                scope.spawn(|| write_frames(writer, &queue));
                read_frames(stream, |frame| self.forward(id, frame));
                self.unplug(id);
            });
        }
        self.unplug(id);
        Ok(())
    }
}

/// Envoie des trames aux VM d'un commutateur, depuis ce processus.
#[derive(Clone)]
pub struct Tap(Arc<Fabric>);

impl Tap {
    pub fn send(&self, frame: Vec<u8>) {
        self.0.forward(INNER, frame);
    }
}

/// Réseau auquel des VM peuvent se brancher, jusqu'à sa destruction.
pub struct Switch {
    address: SocketAddr,
    key: String,
    fabric: Arc<Fabric>,
    router: Option<Arc<UserNetwork>>,
    /// Réveille le thread qui relève les trames du routeur.
    router_ready: Option<SyncSender<()>>,
    threads: Vec<JoinHandle<()>>,
}

impl Switch {
    pub fn start(settings: &NetworkSettings) -> io::Result<Self> {
        let (mut switch, listener) = Self::open()?;
        if settings.needs_router() {
            switch.add_router(settings)?;
        }
        switch.accept_guests(listener)?;
        Ok(switch)
    }

    /// Commutateur sans routeur, dont les trames vont à `receive`. Celles qui en
    /// reviennent passent par [`Self::tap`].
    pub fn tapped(receive: impl Fn(Vec<u8>) + Send + 'static) -> io::Result<Self> {
        let (mut switch, listener) = Self::open()?;
        let queue = switch.fabric.plug_inside();
        switch.spawn("trames des VM", move || {
            while let Some(frames) = queue.take_all() {
                frames.into_iter().for_each(&receive);
            }
        })?;
        switch.accept_guests(listener)?;
        Ok(switch)
    }

    pub fn tap(&self) -> Tap {
        Tap(self.fabric.clone())
    }

    fn open() -> io::Result<(Self, TcpListener)> {
        // Joignable depuis ce PC seulement, et avec la clé.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let random = || RandomState::new().hash_one("commutateur");
        let switch = Self {
            address: listener.local_addr()?,
            key: format!("{:016x}{:016x}", random(), random()),
            fabric: Arc::default(),
            router: None,
            router_ready: None,
            threads: Vec::new(),
        };
        debug_assert_eq!(switch.key.len(), KEY_LEN);
        Ok((switch, listener))
    }

    fn accept_guests(&mut self, listener: TcpListener) -> io::Result<()> {
        let (fabric, key) = (self.fabric.clone(), self.key.clone());
        self.spawn("commutateur", move || {
            for stream in listener.incoming() {
                if fabric.stopping.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(stream) = stream else { continue };
                let (fabric, key) = (fabric.clone(), key.clone());
                let port = thread::Builder::new().name("prise".into());
                // Faute de thread, la VM trouvera porte close.
                let _ = port.spawn(move || fabric.serve(stream, &key));
            }
        })
    }
    fn spawn(&mut self, name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let thread = thread::Builder::new().name(name.into()).spawn(run)?;
        self.threads.push(thread);
        Ok(())
    }

    fn add_router(&mut self, settings: &NetworkSettings) -> io::Result<()> {
        let mut router = UserNetwork::new(settings)?;
        let (ready, signals) = sync_channel(1);
        self.router_ready = Some(ready.clone());
        router.start(Box::new(move || {
            // Plein : le thread est déjà prévenu.
            let _ = ready.try_send(());
        }))?;
        let router = Arc::new(router);
        self.router = Some(router.clone());

        let queue = self.fabric.plug_inside();
        let to_router = router.clone();
        self.spawn("vers le routeur", move || {
            while let Some(frames) = queue.take_all() {
                for frame in frames {
                    to_router.push(frame);
                }
            }
        })?;
        let fabric = self.fabric.clone();
        self.spawn("depuis le routeur", move || {
            while signals.recv().is_ok() && !fabric.stopping.load(Ordering::SeqCst) {
                while let Some(frame) = router.pop() {
                    fabric.forward(INNER, frame);
                }
            }
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    /// Adresses données par le DHCP, à fournir au prochain démarrage.
    pub fn leases(&self) -> Vec<Lease> {
        self.router.as_ref().map_or(Vec::new(), |r| r.leases())
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        self.fabric.stopping.store(true, Ordering::SeqCst);
        for port in self.fabric.ports.lock().unwrap().ports.values() {
            port.queue.close();
            if let Some(stream) = &port.stream {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        if let Some(ready) = &self.router_ready {
            let _ = ready.try_send(());
        }
        // Débloque l'attente d'une connexion.
        let _ = TcpStream::connect(self.address);
        // Les ports redirigés doivent être libres au retour.
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
