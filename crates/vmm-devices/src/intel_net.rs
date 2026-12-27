//! Carte réseau Intel 82574L (e1000e), dont Windows a le pilote.
//!
//! Seul l'essentiel est émulé : deux files d'émission, une de réception, le
//! calcul des sommes de contrôle et le découpage TCP, que Windows confie
//! d'office à la carte.

use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};
use vmm_hypervisor::InterruptController;

use crate::NetBackend;
use crate::pci::{Msi, PciConfig, PciDevice};
use crate::state::{self, Archive, Handover, Stored, stored};

const VENDOR: u16 = 0x8086;
const DEVICE: u16 = 0x10D3;
const CLASS: u32 = 0x02_0000;

const CONTROL: u32 = 0x0000;
const STATUS: u32 = 0x0008;
const NVM_CONTROL: u32 = 0x0010;
const NVM_READ: u32 = 0x0014;
const EXTENDED_CONTROL: u32 = 0x0018;
const PHY_ACCESS: u32 = 0x0020;
const CAUSE: u32 = 0x00C0;
const CAUSE_SET: u32 = 0x00C8;
const MASK_SET: u32 = 0x00D0;
const MASK_CLEAR: u32 = 0x00D8;
const AUTO_MASK: u32 = 0x00E0;
const RECEIVE_CONTROL: u32 = 0x0100;
const TRANSMIT_CONTROL: u32 = 0x0400;
const BUFFER_SPLIT: u32 = 0x1000;
const MANAGEMENT_CONTROL: u32 = 0x1010;
const NVM_WRITE: u32 = 0x102C;
const RECEIVE_RING: u32 = 0x2800;
const TRANSMIT_RING: u32 = 0x3800;
const RING_STRIDE: u32 = 0x100;
const RECEIVE_FILTER: u32 = 0x5008;
const STATION_LOW: u32 = 0x5400;
const STATION_HIGH: u32 = 0x5404;
const SEMAPHORE: u32 = 0x5B50;

/// Registres d'un anneau, relatifs à son début.
const RING_LEN: u32 = 0x08;
const RING_HEAD: u32 = 0x10;
const RING_TAIL: u32 = 0x18;

const CONTROL_MASTER_DISABLE: u32 = 1 << 2;
const CONTROL_LINK_UP: u32 = 1 << 6;
const CONTROL_RESET: u32 = 1 << 26;
const CONTROL_PHY_RESET: u32 = 1 << 31;
/// Lien actif, 1 Gbit/s, dans les deux sens.
const STATUS_LINK: u32 = 0x83;
const STATUS_MASTER: u32 = 1 << 19;
const AUTO_MASK_ENABLED: u32 = 1 << 27;
/// Émission ou réception active, dans `RCTL` et `TCTL`.
const ENABLED: u32 = 1 << 1;
const KEEP_NO_CRC: u32 = 1 << 26;
const EXTENDED_DESCRIPTORS: u32 = 1 << 15;

const CAUSE_TRANSMITTED: u32 = 1 | 1 << 1;
const CAUSE_LINK: u32 = 1 << 2 | 1 << 24;
const CAUSE_RECEIVED: u32 = 1 << 7 | 1 << 20;
const CAUSE_ASSERTED: u32 = 1 << 31;

const DESCRIPTOR_LEN: u32 = 16;
const DONE: u32 = 1;
/// Trame complète, dont les sommes de contrôle n'ont pas été vérifiées.
const RECEIVED_WHOLE: u32 = 0b111;
const RECEIVED_PART: u32 = 0b101;

/// Au-delà, l'invité assemble n'importe quoi : la trame est perdue.
const MAX_PACKET_LEN: usize = 256 * 1024;
const QUEUE_COUNT: u32 = 2;

/// Travail demandé au thread de la carte.
enum Event {
    Transmit,
    Receive,
    Store(Handover),
    Stop,
}

struct State {
    registers: Vec<u32>,
    /// Registres du circuit de ligne : page, puis numéro.
    phy: [[u16; 32]; 8],
    nvm: [u16; 64],
    mac: [u8; 6],
}

impl State {
    fn new(mac: [u8; 6]) -> Self {
        let mut nvm = [0xFFFF; 64];
        for (word, pair) in nvm.iter_mut().zip(mac.as_chunks::<2>().0) {
            *word = u16::from_le_bytes(*pair);
        }
        nvm[0x03] = 0x0420;
        nvm[0x05] = 0x2010;
        nvm[0x0A] = 0x026B;
        nvm[0x0B] = 0;
        nvm[0x0C] = VENDOR;
        nvm[0x0D] = DEVICE;
        nvm[0x0F] = 0x8058;
        // La somme des 64 mots doit valoir 0xBABA.
        let sum = nvm[..0x3F].iter().fold(0u16, |sum, w| sum.wrapping_add(*w));
        nvm[0x3F] = 0xBABA_u16.wrapping_sub(sum);
        let mut this = Self {
            registers: vec![0; IntelNet::BAR_SIZE as usize / 4],
            phy: [[0; 32]; 8],
            nvm,
            mac,
        };
        this.reset();
        this.reset_phy();
        this
    }

    fn reset(&mut self) {
        self.registers.fill(0);
        let [a, b, c, d, e, f] = self.mac;
        for (register, value) in [
            (CONTROL, 1 << 3 | 1 | CONTROL_LINK_UP),
            (STATUS, STATUS_LINK | STATUS_MASTER),
            // Mémoire présente et déjà lue.
            (NVM_CONTROL, 1 << 9 | 1 << 8 | 4 << 11),
            (NVM_WRITE, 1 << 1),
            (BUFFER_SPLIT, 0x0014_0014),
            (MANAGEMENT_CONTROL, 1 << 18),
            (STATION_LOW, u32::from_le_bytes([a, b, c, d])),
            (STATION_HIGH, u32::from_le_bytes([e, f, 0, 0x80])),
        ] {
            *self.at(register) = value;
        }
    }

    fn reset_phy(&mut self) {
        self.phy = [[0; 32]; 8];
        let registers = [
            (0, 0x1140), // négociation, 1 Gbit/s
            (1, 0x796D), // lien actif, négociation terminée
            (2, 0x0141), // identifiant du circuit
            (3, 0x0CB1),
            (4, 0x0DE1),
            (5, 0x45E1),
            (6, 0x000F),
            (9, 0x0F00),
            (10, 0x3C00),
            (15, 0x3000),
            (16, 0x0060),
            (17, 0xAC08), // 1 Gbit/s, dans les deux sens
        ];
        for (register, value) in registers {
            self.phy[0][register] = value;
        }
    }

    fn at(&mut self, register: u32) -> &mut u32 {
        &mut self.registers[register as usize / 4]
    }

    fn get(&self, register: u32) -> u32 {
        self.registers[register as usize / 4]
    }

    fn address(&self, ring: u32) -> u64 {
        u64::from(self.get(ring + 4)) << 32 | u64::from(self.get(ring) & !0xF)
    }

    /// Adresse du prochain descripteur confié par l'invité.
    fn next_descriptor(&self, ring: u32) -> Option<GuestAddress> {
        let count = self.get(ring + RING_LEN) / DESCRIPTOR_LEN;
        let head = self.get(ring + RING_HEAD);
        let ready = head != self.get(ring + RING_TAIL) && head < count;
        let offset = u64::from(head) * u64::from(DESCRIPTOR_LEN);
        ready.then(|| GuestAddress(self.address(ring).wrapping_add(offset)))
    }

    fn advance(&mut self, ring: u32) {
        let count = self.get(ring + RING_LEN) / DESCRIPTOR_LEN;
        let head = self.at(ring + RING_HEAD);
        *head = (*head + 1) % count.max(1);
    }

    /// Signale des événements ; vrai s'il faut interrompre l'invité.
    fn raise(&mut self, causes: u32) -> bool {
        let new = causes & !self.get(CAUSE);
        *self.at(CAUSE) |= causes;
        new & self.get(MASK_SET) != 0
    }

    fn read(&mut self, register: u32) -> u32 {
        match register {
            CAUSE => {
                let mut causes = std::mem::take(self.at(CAUSE));
                if causes & self.get(MASK_SET) != 0 {
                    causes |= CAUSE_ASSERTED;
                    if self.get(EXTENDED_CONTROL) & AUTO_MASK_ENABLED != 0 {
                        let masked = self.get(AUTO_MASK);
                        *self.at(MASK_SET) &= !masked;
                    }
                }
                causes
            }
            SEMAPHORE => {
                // Le premier lecteur voit 0 et prend ainsi le verrou.
                let value = self.get(SEMAPHORE);
                *self.at(SEMAPHORE) |= 1;
                value
            }
            _ => self.get(register),
        }
    }

    /// Renvoie vrai s'il faut interrompre l'invité.
    fn write(&mut self, register: u32, value: u32) -> bool {
        match register {
            CONTROL if value & CONTROL_RESET != 0 => {
                self.reset();
                return false;
            }
            CONTROL => {
                let had_link = self.get(CONTROL) & CONTROL_LINK_UP != 0;
                *self.at(CONTROL) = value & !CONTROL_PHY_RESET;
                let master = value & CONTROL_MASTER_DISABLE == 0;
                let status = if master { STATUS_MASTER } else { 0 };
                *self.at(STATUS) = STATUS_LINK | status;
                if value & CONTROL_PHY_RESET != 0 {
                    self.reset_phy();
                    return self.raise(CAUSE_LINK);
                }
                if !had_link && value & CONTROL_LINK_UP != 0 {
                    return self.raise(CAUSE_LINK);
                }
            }
            STATUS | NVM_WRITE => {}
            NVM_CONTROL => {
                // L'accès est accordé dès qu'il est demandé.
                let granted = value & 1 << 6;
                *self.at(NVM_CONTROL) = value & 0x4F | granted << 1 | 1 << 9 | 1 << 8 | 4 << 11;
            }
            NVM_READ => {
                let index = (value >> 2 & 0x3FFF) as usize;
                let word = self.nvm.get(index).copied().unwrap_or(0xFFFF);
                *self.at(NVM_READ) = u32::from(word) << 16 | value & 0xFFFC | 1 << 1;
            }
            PHY_ACCESS => return self.access_phy(value),
            // Un événement signalé s'efface en y écrivant 1.
            CAUSE => *self.at(CAUSE) &= !value,
            CAUSE_SET => return self.raise(value & !CAUSE_ASSERTED),
            MASK_SET => {
                let new = value & !self.get(MASK_SET);
                *self.at(MASK_SET) |= value;
                return new & self.get(CAUSE) != 0;
            }
            MASK_CLEAR => *self.at(MASK_SET) &= !value,
            MANAGEMENT_CONTROL => *self.at(register) = value | 1 << 18,
            _ => *self.at(register) = value,
        }
        false
    }

    fn access_phy(&mut self, value: u32) -> bool {
        const PAGE_SELECT: usize = 22;
        const READ: u32 = 2;
        const WRITE: u32 = 1;
        const READY: u32 = 1 << 28;
        const ERROR: u32 = 1 << 30;
        const RESTARTS: u16 = 1 << 15 | 1 << 9;

        let register = (value >> 16 & 0x1F) as usize;
        let address = value >> 21 & 0x1F;
        let page = usize::from(self.phy[0][PAGE_SELECT]) % self.phy.len();
        // Les registres de la norme et le choix de page sont communs.
        let page = if register < 16 || register == PAGE_SELECT {
            0
        } else {
            page
        };
        let mut link = false;
        let mut result = value | READY;
        match value >> 26 & 3 {
            _ if address != 1 => result |= ERROR,
            READ => {
                result = result & !0xFFFF | u32::from(self.phy[page][register]);
            }
            WRITE => {
                let mut value = value as u16;
                if (page, register) == (0, 0) {
                    link = value & RESTARTS != 0;
                    value &= !RESTARTS;
                }
                // État et identifiants sont en lecture seule.
                if page != 0 || !matches!(register, 1..=3 | 5 | 6 | 10 | 15 | 17) {
                    self.phy[page][register] = value;
                }
            }
            _ => {}
        }
        *self.at(PHY_ACCESS) = result;
        link && self.raise(CAUSE_LINK)
    }
}

pub struct IntelNet {
    pci: PciConfig,
    msi: Arc<Msi>,
    state: Arc<Mutex<State>>,
    events: Sender<Event>,
    worker: Option<JoinHandle<()>>,
}

impl IntelNet {
    pub const BAR_SIZE: u32 = 0x2_0000;

    pub fn new<B: NetBackend>(
        mac: [u8; 6],
        mut backend: B,
        memory: &GuestMemoryMmap,
        controller: Arc<dyn InterruptController>,
    ) -> io::Result<Self> {
        let mut pci = PciConfig::new(VENDOR, DEVICE, CLASS);
        pci.set_bar_size(Self::BAR_SIZE);
        let msi = Arc::new(Msi::new(&mut pci, controller));
        let state = Arc::new(Mutex::new(State::new(mac)));
        let (events, requests) = channel();
        let wake = events.clone();
        backend.start(Box::new(move || {
            // Échoue si la carte est déjà détruite.
            let _ = wake.send(Event::Receive);
        }))?;
        let worker = Worker {
            backend,
            memory: memory.clone(),
            msi: msi.clone(),
            state: state.clone(),
            transmitters: Default::default(),
        };
        let builder = thread::Builder::new().name("intel-net".into());
        let worker = builder.spawn(move || worker.run(&requests))?;
        Ok(Self {
            pci,
            msi,
            state,
            events,
            worker: Some(worker),
        })
    }

    fn write(&self, register: u32, value: u32) {
        if self.state.lock().unwrap().write(register, value) {
            self.msi.trigger();
        }
        const FIRST_TAIL: u32 = TRANSMIT_RING + RING_TAIL;
        const SECOND_TAIL: u32 = FIRST_TAIL + RING_STRIDE;
        const RECEIVE_TAIL: u32 = RECEIVE_RING + RING_TAIL;
        // Échoue si le thread a disparu : le réseau semble alors coupé.
        let _ = match register {
            FIRST_TAIL | SECOND_TAIL | TRANSMIT_CONTROL => self.events.send(Event::Transmit),
            RECEIVE_TAIL | RECEIVE_CONTROL => self.events.send(Event::Receive),
            _ => Ok(()),
        };
    }
}

impl PciDevice for IntelNet {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.pci
    }

    fn config_written(&mut self) {
        self.msi.update(&self.pci);
    }

    fn bar_read(&mut self, offset: u64, data: &mut [u8]) {
        data.fill(0);
        // Certains registres changent à la lecture : une seule par mot.
        let first = offset as u32 & !3;
        let skipped = offset as usize % 4;
        let words = (skipped + data.len()).div_ceil(4) as u32;
        let mut state = self.state.lock().unwrap();
        let bytes: Vec<u8> = (0..words)
            .map(|i| first + i * 4)
            .filter(|&register| register < Self::BAR_SIZE)
            .flat_map(|register| state.read(register).to_le_bytes())
            .collect();
        for (byte, value) in data.iter_mut().zip(bytes.iter().skip(skipped)) {
            *byte = *value;
        }
    }

    fn bar_write(&mut self, offset: u64, data: &[u8]) {
        // Le pilote n'écrit que des registres entiers.
        for (i, word) in data.as_chunks::<4>().0.iter().enumerate() {
            let register = (offset as u32 & !3) + i as u32 * 4;
            if register < Self::BAR_SIZE {
                self.write(register, u32::from_le_bytes(*word));
            }
        }
    }

    fn store(&mut self, archive: &mut Archive) -> state::Result {
        let send = |handover| self.events.send(Event::Store(handover)).is_ok();
        Handover::through(archive, send)?;
        let mut state = self.state.lock().unwrap();
        archive.same(&state.mac)?;
        archive.same(&state.registers.len())?;
        state.registers.as_mut_slice().store(archive)?;
        state.phy.store(archive)?;
        let _ = self.events.send(Event::Transmit);
        let _ = self.events.send(Event::Receive);
        Ok(())
    }
}

impl Drop for IntelNet {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Descripteur de 16 octets, par mots de 32 bits.
type Descriptor = [u32; 4];

/// Consigne de calcul d'une somme de contrôle.
#[derive(Clone, Copy, Default)]
struct Sum {
    start: usize,
    field: usize,
    /// Dernier octet compris ; 0 pour aller jusqu'au bout.
    end: usize,
}

stored!(Sum { start, field, end });

impl Sum {
    fn new(word: u32) -> Self {
        let [start, field, low, high] = word.to_le_bytes();
        Self {
            start: start.into(),
            field: field.into(),
            end: u16::from_le_bytes([low, high]).into(),
        }
    }

    /// Le champ peut déjà contenir la somme de l'en-tête fictif.
    fn apply(&self, frame: &mut [u8]) {
        let end = match self.end {
            0 => frame.len(),
            end => frame.len().min(end + 1),
        };
        let Some(covered) = frame.get(self.start..end) else {
            return;
        };
        let sum = !fold(covered.chunks(2).map(|pair| {
            let low = pair.get(1).copied().unwrap_or(0);
            u32::from(u16::from_be_bytes([pair[0], low]))
        }));
        put(frame, self.field, &sum.to_be_bytes());
    }
}

fn fold(words: impl Iterator<Item = u32>) -> u16 {
    let mut sum: u32 = words.sum();
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    sum as u16
}

/// Écrit dans la trame ; sans effet si l'invité a donné une position absurde.
fn put(frame: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(target) = frame.get_mut(at..at + bytes.len()) {
        target.copy_from_slice(bytes);
    }
}

fn be16(frame: &[u8], at: usize) -> u16 {
    frame
        .get(at..at + 2)
        .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]))
}

/// État d'une file d'émission.
#[derive(Default)]
struct Transmitter {
    packet: Vec<u8>,
    ip_sum: Sum,
    transport_sum: Sum,
    header_len: usize,
    segment_len: usize,
    is_ipv4: bool,
    is_tcp: bool,
    /// Options, fixées par le premier descripteur de la trame.
    options: u32,
    splits: bool,
}

stored!(Transmitter {
    packet,
    ip_sum,
    transport_sum,
    header_len,
    segment_len,
    is_ipv4,
    is_tcp,
    options,
    splits,
});

impl Transmitter {
    /// Prend un descripteur en compte et renvoie les trames prêtes à partir.
    fn push(&mut self, descriptor: Descriptor, memory: &GuestMemoryMmap) -> Vec<Vec<u8>> {
        const END: u32 = 1 << 24;
        const LEGACY_SUM: u32 = 1 << 26;
        const SPLIT: u32 = 1 << 26;
        const EXTENDED: u32 = 1 << 29;
        const TYPE: u32 = 0xF << 20;

        let [low, high, command, extra] = descriptor;
        let extended = command & EXTENDED != 0;
        if extended && command & TYPE == 0 {
            self.ip_sum = Sum::new(low);
            self.transport_sum = Sum::new(high);
            self.header_len = (extra >> 8 & 0xFF) as usize;
            self.segment_len = (extra >> 16) as usize;
            self.is_tcp = command & 1 << 24 != 0;
            self.is_ipv4 = command & 1 << 25 != 0;
            return Vec::new();
        }
        let len = command & if extended { 0xF_FFFF } else { 0xFFFF };
        if self.packet.is_empty() {
            self.options = if extended { extra >> 8 & 3 } else { 0 };
            self.splits = extended && command & SPLIT != 0;
        }
        let start = self.packet.len();
        if start + len as usize <= MAX_PACKET_LEN {
            self.packet.resize(start + len as usize, 0);
            let addr = GuestAddress(u64::from(high) << 32 | u64::from(low));
            // Une adresse invalide laisse des zéros, que personne n'acceptera.
            let _ = memory.read_slice(&mut self.packet[start..], addr);
        }
        if command & END == 0 {
            return Vec::new();
        }
        let mut packet = std::mem::take(&mut self.packet);
        if !extended && command & LEGACY_SUM != 0 {
            let sum = Sum {
                start: (extra >> 8 & 0xFF) as usize,
                field: (command >> 16 & 0xFF) as usize,
                end: 0,
            };
            sum.apply(&mut packet);
        }
        if self.splits && self.segment_len > 0 && packet.len() > self.header_len {
            return self.split(&packet);
        }
        self.sum(&mut packet);
        vec![packet]
    }

    fn sum(&self, frame: &mut [u8]) {
        const TRANSPORT: u32 = 1 << 1;
        const IP: u32 = 1;
        if self.options & TRANSPORT != 0 {
            self.transport_sum.apply(frame);
        }
        if self.options & IP != 0 {
            self.ip_sum.apply(frame);
        }
    }

    /// Découpe un grand envoi TCP en trames de taille normale.
    fn split(&self, packet: &[u8]) -> Vec<Vec<u8>> {
        const LAST_ONLY: u8 = 0b1001; // FIN et PSH
        let (header, payload) = packet.split_at(self.header_len);
        let (ip, transport) = (self.ip_sum.start, self.transport_sum.start);
        let identity = be16(header, ip + 4);
        let sequence = header
            .get(transport + 4..transport + 8)
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let count = payload.len().div_ceil(self.segment_len);
        let mut frames = Vec::with_capacity(count);
        for (i, part) in payload.chunks(self.segment_len).enumerate() {
            let mut frame = [header, part].concat();
            let ip_len = frame.len().saturating_sub(ip);
            if self.is_ipv4 {
                put(&mut frame, ip + 2, &(ip_len as u16).to_be_bytes());
                let identity = identity.wrapping_add(i as u16);
                put(&mut frame, ip + 4, &identity.to_be_bytes());
            } else {
                let len = ip_len.saturating_sub(40) as u16;
                put(&mut frame, ip + 4, &len.to_be_bytes());
            }
            let transport_len = frame.len().saturating_sub(transport);
            if self.is_tcp {
                let sequence = sequence.wrapping_add((i * self.segment_len) as u32);
                put(&mut frame, transport + 4, &sequence.to_be_bytes());
                if let Some(flags) = frame.get_mut(transport + 13)
                    && i + 1 < count
                {
                    *flags &= !LAST_ONLY;
                }
            } else {
                let len = (transport_len as u16).to_be_bytes();
                put(&mut frame, transport + 4, &len);
            }
            // Le pilote a laissé la longueur hors de l'en-tête fictif.
            let field = self.transport_sum.field;
            let partial = [u32::from(be16(&frame, field)), transport_len as u32];
            let partial = fold(partial.into_iter());
            put(&mut frame, field, &partial.to_be_bytes());
            self.sum(&mut frame);
            frames.push(frame);
        }
        frames
    }
}

struct Worker<B> {
    backend: B,
    memory: GuestMemoryMmap,
    msi: Arc<Msi>,
    state: Arc<Mutex<State>>,
    transmitters: [Transmitter; QUEUE_COUNT as usize],
}

impl<B: NetBackend> Worker<B> {
    fn run(mut self, events: &Receiver<Event>) {
        while let Ok(event) = events.recv() {
            match event {
                Event::Transmit => self.transmit(),
                Event::Receive => while self.receive() {},
                Event::Store(handover) => {
                    if handover.complete(|state| self.transmitters.store(state)) {
                        return;
                    }
                }
                Event::Stop => return,
            }
        }
    }

    fn transmit(&mut self) {
        for (queue, transmitter) in (0..).zip(&mut self.transmitters) {
            let ring = TRANSMIT_RING + queue * RING_STRIDE;
            let mut causes = 0;
            loop {
                // Relâché entre deux descripteurs pour laisser passer le vCPU.
                let mut state = self.state.lock().unwrap();
                let enabled = state.get(TRANSMIT_CONTROL) & ENABLED != 0;
                let next = state.next_descriptor(ring).filter(|_| enabled);
                let Some(address) = next else {
                    if causes != 0 && state.raise(causes) {
                        self.msi.trigger();
                    }
                    break;
                };
                let descriptor: Descriptor = self.memory.read_obj(address).unwrap_or_default();
                for frame in transmitter.push(descriptor, &self.memory) {
                    self.backend.send(frame);
                }
                const REPORT: u32 = 1 << 27;
                if descriptor[2] & REPORT != 0 {
                    let status = GuestAddress(address.0.wrapping_add(12));
                    let _ = self.memory.write_obj(descriptor[3] | DONE, status);
                    causes = CAUSE_TRANSMITTED | 1 << (22 + queue);
                }
                state.advance(ring);
            }
        }
    }

    /// Remet une trame à l'invité ; faux s'il n'y en a pas, ou pas de place.
    fn receive(&mut self) -> bool {
        let mut state = self.state.lock().unwrap();
        let control = state.get(RECEIVE_CONTROL);
        if control & ENABLED == 0 || !self.backend.has_frame() {
            return false;
        }
        let buffer_len = buffer_len(control);
        let count = state.get(RECEIVE_RING + RING_LEN) / DESCRIPTOR_LEN;
        let (head, tail) = (
            state.get(RECEIVE_RING + RING_HEAD),
            state.get(RECEIVE_RING + RING_TAIL),
        );
        if count == 0 || head >= count || tail >= count {
            return false;
        }
        // La trame attend que l'invité ait rendu assez de tampons.
        let free = (tail + count - head) % count;
        const LONGEST: u32 = 1514 + 4;
        if free < LONGEST.div_ceil(buffer_len) {
            return false;
        }
        let Some(mut frame) = self.backend.receive() else {
            return false;
        };
        // Taille minimale d'une trame Ethernet, puis somme de contrôle, que le
        // pilote retire sans la vérifier.
        frame.resize(frame.len().max(60), 0);
        if control & KEEP_NO_CRC == 0 {
            frame.extend([0; 4]);
        }
        let extended = state.get(RECEIVE_FILTER) & EXTENDED_DESCRIPTORS != 0;
        let mut parts = frame.chunks(buffer_len as usize).peekable();
        while let Some(part) = parts.next() {
            let Some(address) = state.next_descriptor(RECEIVE_RING) else {
                break;
            };
            let buffer: u64 = self.memory.read_obj(address).unwrap_or(0);
            let _ = self.memory.write_slice(part, GuestAddress(buffer));
            let status = if parts.peek().is_none() {
                RECEIVED_WHOLE
            } else {
                RECEIVED_PART
            };
            let len = part.len() as u32;
            let descriptor: Descriptor = if extended {
                [0, 0, status, len]
            } else {
                [buffer as u32, (buffer >> 32) as u32, len, status]
            };
            let _ = self.memory.write_obj(descriptor, address);
            state.advance(RECEIVE_RING);
        }
        if state.raise(CAUSE_RECEIVED) {
            self.msi.trigger();
        }
        true
    }
}

/// Taille des tampons de réception choisie par le pilote.
fn buffer_len(control: u32) -> u32 {
    let flexible = control >> 27 & 0xF;
    if flexible != 0 {
        return flexible * 1024;
    }
    let base = 2048 >> (control >> 16 & 3);
    if control & 1 << 25 != 0 {
        base * 16
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::pci::msi::tests::Recorder;

    const MAC: [u8; 6] = [0x52, 0x54, 0, 1, 2, 3];
    const TRANSMIT: u64 = 0x1000;
    const RECEIVE: u64 = 0x2000;
    const DATA: u64 = 0x1_0000;
    const BUFFERS: u64 = 0x4_0000;

    /// Câble qui renvoie à l'invité ses propres trames.
    #[derive(Default)]
    struct Loopback {
        frames: VecDeque<Vec<u8>>,
        wake: Option<Box<dyn Fn() + Send>>,
    }

    impl NetBackend for Loopback {
        fn start(&mut self, wake: Box<dyn Fn() + Send>) -> io::Result<()> {
            self.wake = Some(wake);
            Ok(())
        }

        fn send(&mut self, frame: Vec<u8>) {
            self.frames.push_back(frame);
            self.wake.as_ref().unwrap()();
        }

        fn has_frame(&self) -> bool {
            !self.frames.is_empty()
        }

        fn receive(&mut self) -> Option<Vec<u8>> {
            self.frames.pop_front()
        }
    }

    fn setup() -> (IntelNet, GuestMemoryMmap) {
        let memory = GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 1 << 20)]).unwrap();
        let recorder = Arc::new(Recorder::default());
        let net = IntelNet::new(MAC, Loopback::default(), &memory, recorder).unwrap();
        (net, memory)
    }

    fn sum_of(bytes: &[u8], start: u32) -> u16 {
        let words = bytes.chunks(2).map(|pair| {
            let low = pair.get(1).copied().unwrap_or(0);
            u32::from(u16::from_be_bytes([pair[0], low]))
        });
        fold(words.chain([start]))
    }

    #[test]
    fn nvm_holds_the_address_and_a_valid_checksum() {
        let (net, _memory) = setup();
        let words: Vec<u16> = (0..64)
            .map(|i| {
                net.write(NVM_READ, i << 2 | 1);
                let value = net.state.lock().unwrap().read(NVM_READ);
                assert_eq!(value & 2, 2);
                (value >> 16) as u16
            })
            .collect();
        assert_eq!(words[..3], [0x5452, 0x0100, 0x0302]);
        let sum = words.iter().fold(0u16, |sum, w| sum.wrapping_add(*w));
        assert_eq!(sum, 0xBABA);
    }

    #[test]
    fn large_send_is_split_into_valid_frames() {
        let (net, memory) = setup();
        // Ethernet, IPv4 et TCP, puis 3000 octets à couper par 1460.
        let mut packet = vec![0; 54 + 3000];
        packet[12..14].copy_from_slice(&[8, 0]);
        packet[14] = 0x45;
        packet[18..20].copy_from_slice(&7u16.to_be_bytes());
        packet[22..24].copy_from_slice(&[64, 6]);
        packet[26..34].copy_from_slice(&[10, 0, 2, 15, 10, 0, 2, 2]);
        packet[38..42].copy_from_slice(&1000u32.to_be_bytes());
        packet[46..48].copy_from_slice(&[0x50, 0x18]);
        let pseudo = sum_of(&packet[26..34], 6);
        packet[50..52].copy_from_slice(&pseudo.to_be_bytes());
        for (i, byte) in packet[54..].iter_mut().enumerate() {
            *byte = (i % 251) as u8;
        }
        memory.write_slice(&packet, GuestAddress(DATA)).unwrap();
        let context = [
            14 | 24 << 8 | 33 << 16,
            34 | 50 << 8,
            1 << 29 | 0b111 << 24 | 3000,
            54 << 8 | 1460 << 16,
        ];
        // Fin de trame, découpage, compte rendu, descripteur étendu.
        let command = 0b0010_1101 << 24 | 1 << 20;
        let data = [DATA as u32, 0, command | packet.len() as u32, 0b11 << 8];
        for (i, descriptor) in [context, data].into_iter().enumerate() {
            let at = GuestAddress(TRANSMIT + i as u64 * 16);
            memory.write_obj::<Descriptor>(descriptor, at).unwrap();
        }
        for i in 0..8 {
            let at = GuestAddress(RECEIVE + i * 16);
            memory.write_obj(BUFFERS + i * 2048, at).unwrap();
        }
        for (register, value) in [
            (RECEIVE_RING, RECEIVE as u32),
            (RECEIVE_RING + RING_LEN, 8 * 16),
            (RECEIVE_RING + RING_TAIL, 7),
            (RECEIVE_CONTROL, ENABLED | KEEP_NO_CRC),
            (TRANSMIT_RING, TRANSMIT as u32),
            (TRANSMIT_RING + RING_LEN, 8 * 16),
            (TRANSMIT_CONTROL, ENABLED),
            (TRANSMIT_RING + RING_TAIL, 2),
        ] {
            net.write(register, value);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while net.state.lock().unwrap().get(RECEIVE_RING + RING_HEAD) < 3 {
            assert!(Instant::now() < deadline, "trames non reçues");
            thread::yield_now();
        }
        let done: u32 = memory.read_obj(GuestAddress(TRANSMIT + 28)).unwrap();
        assert_eq!(done & DONE, DONE);

        let mut payload = Vec::<u8>::new();
        for (i, len) in (0u16..).zip([1460, 1460, 80]) {
            let at = GuestAddress(RECEIVE + u64::from(i) * 16 + 8);
            let [frame_len, status]: [u32; 2] = memory.read_obj(at).unwrap();
            assert_eq!((frame_len, status), (54 + len, RECEIVED_WHOLE));
            let mut frame = vec![0; frame_len as usize];
            let buffer = GuestAddress(BUFFERS + u64::from(i) * 2048);
            memory.read_slice(&mut frame, buffer).unwrap();
            assert_eq!(be16(&frame, 16), 40 + len as u16);
            assert_eq!(be16(&frame, 18), 7 + i);
            assert_eq!(sum_of(&frame[14..34], 0), 0xFFFF);
            let pseudo = 6 + 20 + len;
            let pseudo = u32::from(sum_of(&frame[26..34], pseudo));
            assert_eq!(sum_of(&frame[34..], pseudo), 0xFFFF);
            let sequence = u32::from(be16(&frame, 38)) << 16 | u32::from(be16(&frame, 40));
            assert_eq!(sequence, 1000 + 1460 * u32::from(i));
            assert_eq!(frame[47], if i == 2 { 0x18 } else { 0x10 });
            payload.extend(&frame[54..]);
        }
        assert_eq!(payload, packet[54..]);
    }

    #[test]
    fn interrupt_causes_clear_when_read() {
        let (net, _memory) = setup();
        let mut state = net.state.lock().unwrap();
        assert!(!state.write(CAUSE_SET, CAUSE_LINK), "événement masqué");
        assert!(state.write(MASK_SET, CAUSE_LINK));
        assert_eq!(state.read(CAUSE), CAUSE_LINK | CAUSE_ASSERTED);
        assert_eq!(state.read(CAUSE), 0);
        assert!(state.write(CAUSE_SET, CAUSE_LINK));
        assert!(!state.write(CAUSE_SET, CAUSE_LINK), "déjà signalé");
    }
}
