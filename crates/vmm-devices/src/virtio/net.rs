//! VirtIO-Net : carte réseau virtuelle.

use std::io;

use vm_memory::{Bytes, GuestMemoryMmap};

use super::queue::Chain;
use super::{Notifier, VirtioDevice};

const FEATURE_MAC: u64 = 1 << 5;
const FEATURE_STATUS: u64 = 1 << 16;
const STATUS_LINK_UP: u16 = 1;

const RECEIVE_QUEUE: usize = 0;

/// En-tête placé devant chaque trame. Sans accélération négociée, seul son
/// dernier champ, le nombre de tampons, n'est pas nul à la réception.
const HEADER_LEN: usize = 12;
const RECEIVE_HEADER: [u8; HEADER_LEN] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];

/// Plus grande trame Ethernet : en-tête et 1500 octets de données.
pub const MAX_FRAME_LEN: usize = 14 + 1500;

/// Étiquette de VLAN, qui peut s'y ajouter.
const VLAN_TAG_LEN: usize = 4;

/// Ce qui se trouve à l'autre bout du câble.
pub trait NetBackend: Send + 'static {
    /// Démarre le réseau. `wake` signale que des trames attendent l'invité.
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> io::Result<()>;
    /// Reçoit une trame émise par l'invité.
    fn send(&mut self, frame: Vec<u8>);
    fn has_frame(&self) -> bool;
    /// Prochaine trame destinée à l'invité.
    fn receive(&mut self) -> Option<Vec<u8>>;
}

impl NetBackend for Box<dyn NetBackend> {
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> io::Result<()> {
        self.as_mut().start(wake)
    }

    fn send(&mut self, frame: Vec<u8>) {
        self.as_mut().send(frame);
    }

    fn has_frame(&self) -> bool {
        self.as_ref().has_frame()
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        self.as_mut().receive()
    }
}
pub struct Net<B> {
    mac: [u8; 6],
    backend: B,
}

impl<B: NetBackend> Net<B> {
    pub fn new(mac: [u8; 6], backend: B) -> Self {
        Self { mac, backend }
    }
}

impl<B: NetBackend> VirtioDevice for Net<B> {
    const DEVICE_TYPE: u16 = 1;
    const PCI_CLASS: u32 = 0x02_0000;
    const QUEUE_COUNT: usize = 2;

    fn features(&self) -> u64 {
        FEATURE_MAC | FEATURE_STATUS
    }

    fn config(&self) -> Vec<u8> {
        let mut config = self.mac.to_vec();
        config.extend(STATUS_LINK_UP.to_le_bytes());
        config
    }

    fn start(&mut self, notifier: Notifier) -> io::Result<()> {
        self.backend
            .start(Box::new(move || notifier.wake(RECEIVE_QUEUE)))
    }

    fn is_ready(&self, queue: usize) -> bool {
        queue != RECEIVE_QUEUE || self.backend.has_frame()
    }

    fn handle(&mut self, queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32 {
        if queue == RECEIVE_QUEUE {
            let frame = self.backend.receive().unwrap_or_default();
            // Un tampon trop petit ou invalide perd la trame, comme sur un
            // vrai réseau.
            write_frame(memory, chain, &frame).unwrap_or(0)
        } else {
            if let Some(frame) = read_frame(memory, chain) {
                self.backend.send(frame);
            }
            0
        }
    }
}

fn read_frame(memory: &GuestMemoryMmap, chain: &Chain) -> Option<Vec<u8>> {
    let mut packet = Vec::with_capacity(HEADER_LEN + MAX_FRAME_LEN);
    for segment in &chain.readable {
        let start = packet.len();
        let end = start.checked_add(segment.len as usize)?;
        if end > HEADER_LEN + MAX_FRAME_LEN + VLAN_TAG_LEN {
            return None;
        }
        packet.resize(end, 0);
        memory.read_slice(&mut packet[start..], segment.addr).ok()?;
    }
    (packet.len() > HEADER_LEN).then(|| packet.split_off(HEADER_LEN))
}

fn write_frame(memory: &GuestMemoryMmap, chain: &Chain, frame: &[u8]) -> Option<u32> {
    let capacity: u64 = chain.writable.iter().map(|s| u64::from(s.len)).sum();
    let packet = [&RECEIVE_HEADER, frame].concat();
    if capacity < packet.len() as u64 {
        return None;
    }
    let mut rest = packet.as_slice();
    for segment in &chain.writable {
        let (part, after) = rest.split_at(rest.len().min(segment.len as usize));
        memory.write_slice(part, segment.addr).ok()?;
        rest = after;
    }
    Some(packet.len() as u32)
}

#[cfg(test)]
mod tests {
    use vm_memory::GuestAddress;

    use super::super::queue::tests::Driver;
    use super::*;

    /// Câble qui renvoie à l'invité ses propres trames.
    #[derive(Default)]
    struct Loopback(std::collections::VecDeque<Vec<u8>>);

    impl NetBackend for Loopback {
        fn start(&mut self, _wake: Box<dyn Fn() + Send>) -> io::Result<()> {
            Ok(())
        }

        fn send(&mut self, frame: Vec<u8>) {
            self.0.push_back(frame);
        }

        fn has_frame(&self) -> bool {
            !self.0.is_empty()
        }

        fn receive(&mut self) -> Option<Vec<u8>> {
            self.0.pop_front()
        }
    }

    fn handle(net: &mut Net<Loopback>, driver: &mut Driver, queue: usize) -> u32 {
        let chain = driver.queue.pop(&driver.memory).unwrap().unwrap();
        net.handle(queue, &driver.memory, &chain)
    }

    #[test]
    fn frames_cross_split_buffers() {
        let mut driver = Driver::new();
        let mut net = Net::new([2, 0, 0, 0, 0, 1], Loopback::default());
        let frame: Vec<u8> = (0..100).collect();
        driver
            .memory
            .write_slice(&frame, GuestAddress(0x600C))
            .unwrap();
        assert!(!net.is_ready(0));
        driver.submit(&[(0x6000, 20, false), (0x6014, 92, false)]);
        assert_eq!(handle(&mut net, &mut driver, 1), 0);
        assert!(net.is_ready(0));

        driver.submit(&[(0x7000, 12, true), (0x8000, 40, true), (0x9000, 1500, true)]);
        assert_eq!(handle(&mut net, &mut driver, 0), 112);
        let mut received = [0; 100];
        let memory = &driver.memory;
        memory
            .read_slice(&mut received[..40], GuestAddress(0x8000))
            .unwrap();
        memory
            .read_slice(&mut received[40..], GuestAddress(0x9000))
            .unwrap();
        assert_eq!(received.as_slice(), frame);
        let buffers: u16 = memory.read_obj(GuestAddress(0x700A)).unwrap();
        assert_eq!(buffers, 1);
    }

    #[test]
    fn unusable_buffers_lose_the_frame_only() {
        let mut driver = Driver::new();
        let mut net = Net::new([2, 0, 0, 0, 0, 1], Loopback::default());
        // En-tête seul, trame géante, puis adresse hors de la RAM.
        for segment in [
            (0x6000, 12, false),
            (0x6000, u32::MAX, false),
            (1 << 40, 60, false),
        ] {
            driver.submit(&[segment]);
            handle(&mut net, &mut driver, 1);
            assert!(!net.is_ready(0));
        }
        net.backend.send(vec![0; 60]);
        driver.submit(&[(0x7000, 20, true)]);
        assert_eq!(handle(&mut net, &mut driver, 0), 0);
    }
}
