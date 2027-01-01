//! VirtIO-Console, réduit à un port nommé : un tube entre l'hôte et un programme
//! de l'invité, qui l'ouvre sous `/dev/virtio-ports/<nom>`.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, OnceLock};

use vm_memory::GuestMemoryMmap;

use super::queue::Chain;
use super::{Notifier, VirtioDevice};
use crate::state::{self, Archive, Stored, stored};

/// Plusieurs ports, décrits par des messages sur deux files à part.
const FEATURE_MULTIPORT: u64 = 1 << 1;

/// Le port 0 est réservé à une console ; Linux accepte qu'il manque.
const PORT: u32 = 1;
const PORT_COUNT: u32 = PORT + 1;

// Files 0 et 1 : port 0. Noms vus de l'invité.
const CONTROL_RECEIVE: usize = 2;
const CONTROL_SEND: usize = 3;
const RECEIVE: usize = 4;
const SEND: usize = 5;

const DEVICE_READY: u16 = 0;
const PORT_ADD: u16 = 1;
const PORT_READY: u16 = 3;
const PORT_OPEN: u16 = 6;
const PORT_NAME: u16 = 7;

/// Linux envoie au plus 32 Kio à la fois.
const MAX_REQUEST: usize = 64 << 10;
/// Un invité qui ne lit plus ne doit pas remplir la mémoire de l'hôte.
const MAX_PENDING: usize = 32 << 20;

/// Ce que le programme de l'invité fait du port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortEvent {
    /// Ce qui n'a pas été lu avant une fermeture est perdu.
    Opened(bool),
    /// Il l'avait ouvert avant une pause, et l'est toujours. L'hôte peut avoir
    /// perdu la moitié d'un message.
    Resumed,
    Received(Vec<u8>),
}

#[derive(Default)]
struct Pending {
    is_open: bool,
    data: VecDeque<u8>,
}
stored!(Pending { is_open, data });

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    notifier: OnceLock<Notifier>,
}

/// Côté hôte du port.
#[derive(Clone)]
pub struct PortWriter(Arc<Shared>);

impl PortWriter {
    /// Faux si le port est fermé, ou si l'invité a trop de retard.
    pub fn send(&self, data: &[u8]) -> bool {
        let mut pending = self.0.pending.lock().unwrap();
        if !pending.is_open || pending.data.len() + data.len() > MAX_PENDING {
            return false;
        }
        pending.data.extend(data);
        drop(pending);
        if let Some(notifier) = self.0.notifier.get() {
            notifier.wake(RECEIVE);
        }
        true
    }

    /// Octets que l'invité n'a pas encore lus.
    pub fn pending(&self) -> usize {
        self.0.pending.lock().unwrap().data.len()
    }
}

pub struct Port {
    name: &'static str,
    /// Appelé depuis le thread du périphérique.
    on_event: Box<dyn FnMut(PortEvent) + Send>,
    shared: Arc<Shared>,
    /// Messages de contrôle qui attendent l'invité.
    control: VecDeque<Vec<u8>>,
}

impl Port {
    pub fn new(
        name: &'static str,
        on_event: impl FnMut(PortEvent) + Send + 'static,
    ) -> (Self, PortWriter) {
        let shared = Arc::<Shared>::default();
        let port = Self {
            name,
            on_event: Box::new(on_event),
            shared: shared.clone(),
            control: VecDeque::new(),
        };
        (port, PortWriter(shared))
    }

    fn set_open(&mut self, is_open: bool) {
        let mut pending = self.shared.pending.lock().unwrap();
        if pending.is_open == is_open {
            return;
        }
        *pending = Pending {
            is_open,
            ..Pending::default()
        };
        drop(pending);
        (self.on_event)(PortEvent::Opened(is_open));
    }

    fn tell(&mut self, event: u16, value: u16, name: &str) {
        let mut message = PORT.to_le_bytes().to_vec();
        message.extend(event.to_le_bytes());
        message.extend(value.to_le_bytes());
        message.extend(name.as_bytes());
        self.control.push_back(message);
        if let Some(notifier) = self.shared.notifier.get() {
            notifier.wake(CONTROL_RECEIVE);
        }
    }

    fn control(&mut self, message: &[u8]) {
        let &[p0, p1, p2, p3, e0, e1, v0, v1, ..] = message else {
            return;
        };
        let port = u32::from_le_bytes([p0, p1, p2, p3]);
        let value = u16::from_le_bytes([v0, v1]);
        match u16::from_le_bytes([e0, e1]) {
            // Un pilote qui démarre : tout reprend de zéro.
            DEVICE_READY => {
                self.control.clear();
                self.set_open(false);
                if value == 1 {
                    self.tell(PORT_ADD, 1, "");
                }
            }
            PORT_READY if port == PORT && value == 1 => {
                self.tell(PORT_NAME, 1, self.name);
                self.tell(PORT_OPEN, 1, "");
            }
            PORT_OPEN if port == PORT => self.set_open(value == 1),
            _ => {}
        }
    }
}

impl VirtioDevice for Port {
    const DEVICE_TYPE: u16 = 3;
    const PCI_CLASS: u32 = 0x07_8000;
    const QUEUE_COUNT: usize = 2 * (PORT_COUNT as usize + 1);

    fn features(&self) -> u64 {
        FEATURE_MULTIPORT
    }

    fn config(&self) -> Vec<u8> {
        // Colonnes et lignes d'une console, sans objet ici, puis nombre de ports.
        let mut config = vec![0; 4];
        config.extend(PORT_COUNT.to_le_bytes());
        config.extend([0; 4]);
        config
    }

    fn start(&mut self, notifier: Notifier) -> io::Result<()> {
        // `start` n'est appelé qu'une fois : la place est libre.
        let _ = self.shared.notifier.set(notifier);
        Ok(())
    }

    fn is_ready(&self, queue: usize) -> bool {
        match queue {
            CONTROL_RECEIVE => !self.control.is_empty(),
            RECEIVE => !self.shared.pending.lock().unwrap().data.is_empty(),
            CONTROL_SEND | SEND => true,
            _ => false,
        }
    }

    fn handle(&mut self, queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32 {
        match queue {
            CONTROL_RECEIVE => {
                let message = self.control.pop_front().unwrap_or_default();
                chain.write(memory, &message)
            }
            RECEIVE => {
                let mut pending = self.shared.pending.lock().unwrap();
                let written = chain.write(memory, pending.data.make_contiguous());
                pending.data.drain(..written as usize);
                written
            }
            CONTROL_SEND => {
                self.control(&chain.read(memory, MAX_REQUEST));
                0
            }
            _ => {
                let data = chain.read(memory, MAX_REQUEST);
                if !data.is_empty() {
                    (self.on_event)(PortEvent::Received(data));
                }
                0
            }
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.control.store(state)?;
        let mut pending = self.shared.pending.lock().unwrap();
        pending.store(state)?;
        let is_open = pending.is_open;
        drop(pending);
        if state.is_loading() && is_open {
            (self.on_event)(PortEvent::Resumed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use vm_memory::{Bytes, GuestAddress};

    use super::super::queue::tests::Driver;
    use super::*;

    struct Bench {
        driver: Driver,
        port: Port,
        writer: PortWriter,
        events: Receiver<PortEvent>,
    }

    fn setup() -> Bench {
        let (sender, events) = channel();
        let (port, writer) = Port::new("essai", move |event| sender.send(event).unwrap());
        Bench {
            driver: Driver::new(),
            port,
            writer,
            events,
        }
    }

    impl Bench {
        fn send(&mut self, queue: usize, data: &[u8]) {
            let at = GuestAddress(0x6000);
            self.driver.memory.write_slice(data, at).unwrap();
            self.driver.submit(&[(at.0, data.len() as u32, false)]);
            self.handle(queue);
        }

        fn receive(&mut self, queue: usize, len: u32) -> Vec<u8> {
            assert!(self.port.is_ready(queue));
            self.driver.submit(&[(0x7000, len, true)]);
            let mut data = vec![0; self.handle(queue) as usize];
            let memory = &self.driver.memory;
            memory.read_slice(&mut data, GuestAddress(0x7000)).unwrap();
            data
        }

        fn handle(&mut self, queue: usize) -> u32 {
            let memory = &self.driver.memory;
            let chain = self.driver.queue.pop(memory).unwrap().unwrap();
            self.port.handle(queue, memory, &chain)
        }
    }

    #[test]
    fn port_is_named_then_carries_data_both_ways() {
        let mut bench = setup();
        assert!(!bench.port.is_ready(CONTROL_RECEIVE));
        bench.send(CONTROL_SEND, &[0, 0, 0, 0, 0, 0, 1, 0]);
        let add = bench.receive(CONTROL_RECEIVE, 64);
        assert_eq!(add, [1, 0, 0, 0, 1, 0, 1, 0]);
        bench.send(CONTROL_SEND, &[1, 0, 0, 0, 3, 0, 1, 0]);
        let name = bench.receive(CONTROL_RECEIVE, 64);
        assert_eq!(name, b"\x01\0\0\0\x07\0\x01\0essai");
        let open = bench.receive(CONTROL_RECEIVE, 64);
        assert_eq!(open, [1, 0, 0, 0, 6, 0, 1, 0]);

        assert!(!bench.writer.send(b"trop tot"), "port encore fermé");
        bench.send(CONTROL_SEND, &[1, 0, 0, 0, 6, 0, 1, 0]);
        assert_eq!(bench.events.recv(), Ok(PortEvent::Opened(true)));
        assert!(!bench.port.is_ready(RECEIVE));
        assert!(bench.writer.send(b"bonjour"));
        assert_eq!(bench.receive(RECEIVE, 4), b"bonj");
        assert_eq!(bench.receive(RECEIVE, 4), b"our");
        bench.send(SEND, b"merci");
        let answer = PortEvent::Received(b"merci".to_vec());
        assert_eq!(bench.events.recv(), Ok(answer));

        // Une fermeture oublie ce qui n'a pas été lu.
        assert!(bench.writer.send(b"perdu"));
        bench.send(CONTROL_SEND, &[1, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(bench.events.recv(), Ok(PortEvent::Opened(false)));
        assert!(!bench.port.is_ready(RECEIVE));
    }

    #[test]
    fn guest_cannot_exhaust_the_host() {
        let mut bench = setup();
        bench.send(CONTROL_SEND, &[1, 0]);
        bench.driver.submit(&[(0x6000, u32::MAX, false)]);
        bench.handle(SEND);
        bench.driver.submit(&[(1 << 40, 8, false)]);
        bench.handle(SEND);
        assert!(bench.events.try_recv().is_err());

        bench.send(CONTROL_SEND, &[1, 0, 0, 0, 6, 0, 1, 0]);
        assert!(bench.writer.send(&vec![0; MAX_PENDING]));
        assert!(!bench.writer.send(&[0]));
    }
}
