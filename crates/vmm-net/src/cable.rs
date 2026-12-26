//! Câble entre une VM et un commutateur, qui sont dans deux processus : une
//! connexion TCP locale où chaque trame est précédée de sa longueur.

use std::collections::VecDeque;
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use vmm_devices::NetBackend;

/// Trames en attente au-delà desquelles l'expéditeur patiente.
const LIMIT: usize = 1024;
/// Un destinataire qui ne lit rien pendant ce temps perd des trames, pour ne pas
/// bloquer les autres.
const PATIENCE: Duration = Duration::from_millis(20);
/// Avec de la marge pour les étiquettes de VLAN.
const LONGEST_FRAME: usize = 2048;
/// En-tête Ethernet.
const SHORTEST_FRAME: usize = 14;

pub const KEY_LEN: usize = 32;
/// Réponse du commutateur à une clé valide.
const ACCEPTED: u8 = 1;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Waiting {
    frames: VecDeque<Vec<u8>>,
    closed: bool,
    /// Le destinataire ne lit plus : inutile de patienter pour lui.
    stuck: bool,
}

/// File de trames entre deux threads.
#[derive(Default)]
pub struct Queue {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

impl Queue {
    pub fn push(&self, frame: Vec<u8>) {
        let mut waiting = self.waiting.lock().unwrap();
        if waiting.frames.len() >= LIMIT && !waiting.stuck {
            let full = |w: &mut Waiting| w.frames.len() >= LIMIT && !w.closed;
            let (guard, _) = self
                .changed
                .wait_timeout_while(waiting, PATIENCE, full)
                .unwrap();
            waiting = guard;
        }
        if waiting.frames.len() >= LIMIT {
            waiting.stuck = true;
        } else if !waiting.closed {
            waiting.frames.push_back(frame);
            if waiting.frames.len() == 1 {
                self.changed.notify_all();
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.lock().unwrap().frames.is_empty()
    }

    pub fn pop(&self) -> Option<Vec<u8>> {
        let mut waiting = self.waiting.lock().unwrap();
        let frame = waiting.frames.pop_front();
        if waiting.frames.len() == LIMIT / 2 {
            waiting.stuck = false;
            self.changed.notify_all();
        }
        frame
    }

    /// Attend des trames et les prend toutes ; `None` une fois la file fermée.
    pub fn take_all(&self) -> Option<VecDeque<Vec<u8>>> {
        let waiting = self.waiting.lock().unwrap();
        let empty = |w: &mut Waiting| w.frames.is_empty() && !w.closed;
        let mut waiting = self.changed.wait_while(waiting, empty).unwrap();
        if waiting.closed {
            return None;
        }
        waiting.stuck = false;
        let frames = std::mem::take(&mut waiting.frames);
        self.changed.notify_all();
        Some(frames)
    }

    pub fn close(&self) {
        self.waiting.lock().unwrap().closed = true;
        self.changed.notify_all();
    }
}

/// Écrit les trames de la file jusqu'à sa fermeture ou celle du câble.
pub fn write_frames(mut stream: TcpStream, queue: &Queue) {
    let mut buffer = Vec::new();
    while let Some(frames) = queue.take_all() {
        buffer.clear();
        for frame in frames.iter().filter(|frame| frame.len() <= LONGEST_FRAME) {
            buffer.extend((frame.len() as u16).to_le_bytes());
            buffer.extend(frame);
        }
        if stream.write_all(&buffer).is_err() {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// Lit des trames jusqu'à la fermeture du câble.
pub fn read_frames(stream: TcpStream, mut receive: impl FnMut(Vec<u8>)) {
    let mut reader = BufReader::with_capacity(256 * 1024, stream);
    loop {
        let mut len = [0; 2];
        if reader.read_exact(&mut len).is_err() {
            return;
        }
        let len = usize::from(u16::from_le_bytes(len));
        if !(SHORTEST_FRAME..=LONGEST_FRAME).contains(&len) {
            return;
        }
        let mut frame = vec![0; len];
        if reader.read_exact(&mut frame).is_err() {
            return;
        }
        receive(frame);
    }
}

/// Côté commutateur : vérifie la clé, car tout programme du PC peut se connecter.
pub fn check_key(stream: &mut TcpStream, key: &str) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let mut received = [0; KEY_LEN];
    stream.read_exact(&mut received)?;
    if received != key.as_bytes() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    stream.set_read_timeout(None)
}

/// Annonce à la VM qu'elle est branchée.
pub fn accept(stream: &mut TcpStream) -> io::Result<()> {
    stream.write_all(&[ACCEPTED])
}

/// Prise d'une VM sur un [`Switch`](crate::Switch).
pub struct SwitchPort {
    stream: TcpStream,
    to_switch: Arc<Queue>,
    to_guest: Arc<Queue>,
    threads: Vec<JoinHandle<()>>,
}

impl SwitchPort {
    /// `address` et `key` sont ceux du commutateur.
    pub fn connect(address: SocketAddr, key: &str) -> io::Result<Self> {
        let mut stream = TcpStream::connect(address)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        stream.write_all(key.as_bytes())?;
        stream.read_exact(&mut [0])?;
        stream.set_read_timeout(None)?;
        Ok(Self {
            stream,
            to_switch: Arc::default(),
            to_guest: Arc::default(),
            threads: Vec::new(),
        })
    }
}

impl NetBackend for SwitchPort {
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> io::Result<()> {
        let (stream, queue) = (self.stream.try_clone()?, self.to_switch.clone());
        let writer = thread::Builder::new().name("vers le commutateur".into());
        self.threads
            .push(writer.spawn(move || write_frames(stream, &queue))?);
        let (stream, queue) = (self.stream.try_clone()?, self.to_guest.clone());
        let reader = thread::Builder::new().name("depuis le commutateur".into());
        self.threads.push(reader.spawn(move || {
            read_frames(stream, |frame| {
                queue.push(frame);
                wake();
            });
        })?);
        Ok(())
    }

    fn send(&mut self, frame: Vec<u8>) {
        self.to_switch.push(frame);
    }

    fn has_frame(&self) -> bool {
        !self.to_guest.is_empty()
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        self.to_guest.pop()
    }
}

impl Drop for SwitchPort {
    fn drop(&mut self) {
        self.to_switch.close();
        self.to_guest.close();
        let _ = self.stream.shutdown(Shutdown::Both);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Carte sans câble : ce qu'elle émet se perd.
pub struct Unplugged;

impl NetBackend for Unplugged {
    fn start(&mut self, _: Box<dyn Fn() + Send>) -> io::Result<()> {
        Ok(())
    }

    fn send(&mut self, _: Vec<u8>) {}

    fn has_frame(&self) -> bool {
        false
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        None
    }
}
