//! Transport « virtio-pci » moderne (VirtIO 1.x), commun à tous les
//! périphériques VirtIO.
//!
//! Chaque périphérique traite ses requêtes dans son propre thread : un accès
//! disque lent ne bloque pas le vCPU.

mod block;
mod fs;
mod gpu;
mod input;
mod net;
mod port;
mod queue;

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use vm_memory::GuestMemoryMmap;
use vmm_hypervisor::InterruptController;

pub use self::block::Block;
pub use self::fs::{Fs, SHARE_TAG};
#[cfg(windows)]
pub use self::gpu::virgl::Gpu3d;
pub use self::gpu::{Acceleration, Gpu, ScreenSize};
pub use self::input::Input;
pub use self::net::{MAX_FRAME_LEN, Net, NetBackend};
pub use self::port::{Port, PortEvent, PortWriter};
use self::queue::{Chain, InvalidQueue, NO_VECTOR, Queue};
use crate::pci::{Msix, PciConfig, PciDevice};
use crate::state::{self, Archive, Handover, Stored};

/// Met à jour la zone de configuration après une écriture de l'invité.
pub type ConfigSelector = Box<dyn Fn(&mut [u8]) + Send>;

/// Partie propre à un type de périphérique.
pub trait VirtioDevice: Send + 'static {
    const DEVICE_TYPE: u16;
    const PCI_CLASS: u32;
    const QUEUE_COUNT: usize;

    fn features(&self) -> u64;
    /// Contenu de la zone de configuration propre au périphérique.
    fn config(&self) -> Vec<u8>;
    /// À fournir si l'invité peut écrire dans cette zone ; elle est sinon en
    /// lecture seule.
    fn config_selector(&self) -> Option<ConfigSelector> {
        None
    }
    /// Complète la carte PCI, avant ce qui est commun à toutes.
    fn describe(&self, _pci: &mut PciConfig) {}
    /// Appelé une fois, avant toute requête.
    fn start(&mut self, _notifier: Notifier) -> io::Result<()> {
        Ok(())
    }
    /// Appelé une fois après `start`, dans le thread qui traitera les requêtes.
    fn begin(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Un pilote reprend le périphérique depuis le début.
    fn reset(&mut self) {}
    /// Le périphérique a-t-il de quoi répondre à une requête de cette file ?
    /// Sinon les requêtes attendent un appel à [`Notifier::wake`].
    fn is_ready(&self, _queue: usize) -> bool {
        true
    }
    /// Traite une requête et renvoie le nombre d'octets écrits chez l'invité.
    fn handle(&mut self, queue: usize, memory: &GuestMemoryMmap, chain: &Chain) -> u32;
    /// Travail lancé par [`Self::handle`] qui doit finir avant que la requête ne
    /// soit rendue à l'invité ; `None` pour la rendre aussitôt.
    fn take_ticket(&mut self) -> Option<u64> {
        None
    }
    /// Relève ce qui a avancé, après chaque [`Notifier::progress`].
    fn advance(&mut self) {}
    /// Ce travail était-il fini au dernier [`Self::advance`] ?
    fn is_done(&self, _ticket: u64) -> bool {
        true
    }
    /// Enregistre ou restaure ce que l'invité a changé.
    fn store(&mut self, _state: &mut Archive) -> state::Result {
        Ok(())
    }
}

enum Event {
    /// Une file est à examiner.
    Queue(usize),
    /// Un travail de fond a avancé.
    Progress,
    Reset,
    Store(Handover),
    Stop,
}

/// Zone de configuration propre au périphérique, qu'il peut modifier.
struct DeviceConfig {
    bytes: Mutex<Vec<u8>>,
    /// Change à chaque modification faite par le périphérique.
    generation: AtomicU8,
    /// Interruption qui annonce ces modifications.
    vector: AtomicU16,
    msix: Arc<Msix>,
}

/// Permet à un périphérique de prendre l'initiative.
pub struct Notifier {
    events: Sender<Event>,
    config: Arc<DeviceConfig>,
}

impl Notifier {
    /// Relance l'examen d'une file.
    pub fn wake(&self, queue: usize) {
        // Échoue si le périphérique est déjà détruit.
        let _ = self.events.send(Event::Queue(queue));
    }

    /// Provoque un [`VirtioDevice::advance`]. S'appelle depuis n'importe quel thread.
    #[cfg_attr(not(windows), expect(dead_code, reason = "seule la 3D s'en sert"))]
    pub fn progress(&self) {
        let _ = self.events.send(Event::Progress);
    }

    /// Modifie la zone de configuration et prévient l'invité.
    pub fn change_config(&self, change: impl FnOnce(&mut [u8])) {
        let mut bytes = self.config.bytes.lock().unwrap();
        change(&mut bytes);
        self.config.generation.fetch_add(1, Ordering::AcqRel);
        drop(bytes);
        let vector = self.config.vector.load(Ordering::Acquire);
        self.config.msix.trigger(vector);
    }
}

const VIRTIO_VENDOR: u16 = 0x1AF4;
const VIRTIO_DEVICE_BASE: u16 = 0x1040;
const FEATURE_VERSION_1: u64 = 1 << 32;

const STATUS_FEATURES_OK: u8 = 8;
const STATUS_NEEDS_RESET: u8 = 64;

/// Zones du BAR 0, une par page.
const COMMON: u32 = 0x0000;
const ISR: u32 = 0x1000;
const DEVICE: u32 = 0x2000;
const NOTIFY: u32 = 0x3000;
const MSIX_TABLE: u32 = 0x4000;
const MSIX_PENDING: u32 = 0x5000;
const AREA_LEN: u32 = 0x1000;
/// Écart entre les adresses de notification de deux files.
const NOTIFY_STRIDE: u32 = 4;

type Queues = Arc<Vec<Mutex<Queue>>>;

pub struct VirtioPci {
    pci: PciConfig,
    msix_control: usize,
    msix: Arc<Msix>,
    device_features: u64,
    device_config: Arc<DeviceConfig>,
    config_selector: Option<ConfigSelector>,
    driver_features: u64,
    device_feature_select: u32,
    driver_feature_select: u32,
    queue_select: u16,
    status: Arc<AtomicU8>,
    /// Change à chaque remise à zéro, sous le verrou des files.
    resets: Arc<AtomicU32>,
    queues: Queues,
    events: Sender<Event>,
    worker: Option<JoinHandle<()>>,
}

impl VirtioPci {
    pub const BAR_SIZE: u32 = 0x8000;

    pub fn new<D: VirtioDevice>(
        mut device: D,
        memory: GuestMemoryMmap,
        controller: Arc<dyn InterruptController>,
    ) -> io::Result<Self> {
        // Un vecteur par file, plus un pour les changements de configuration.
        let vector_count = D::QUEUE_COUNT as u16 + 1;
        let msix = Arc::new(Msix::new(vector_count, controller));
        let queues: Queues = Arc::new(
            (0..D::QUEUE_COUNT)
                .map(|_| Mutex::new(Queue::new()))
                .collect(),
        );
        let status = Arc::new(AtomicU8::new(0));
        let (events, requests) = channel();
        let device_config = Arc::new(DeviceConfig {
            bytes: Mutex::new(device.config()),
            generation: AtomicU8::new(0),
            vector: AtomicU16::new(NO_VECTOR),
            msix: msix.clone(),
        });
        device.start(Notifier {
            events: events.clone(),
            config: device_config.clone(),
        })?;
        let model = VIRTIO_DEVICE_BASE + D::DEVICE_TYPE;
        let mut pci = PciConfig::new(VIRTIO_VENDOR, model, D::PCI_CLASS);
        device.describe(&mut pci);
        let mut this = Self {
            pci,
            msix_control: 0,
            msix: msix.clone(),
            device_features: device.features() | FEATURE_VERSION_1,
            device_config,
            config_selector: device.config_selector(),
            driver_features: 0,
            device_feature_select: 0,
            driver_feature_select: 0,
            queue_select: 0,
            status: status.clone(),
            resets: Arc::default(),
            queues: queues.clone(),
            events,
            worker: None,
        };
        this.describe_to_pci(vector_count);
        let mut worker = Worker {
            device,
            memory,
            queues,
            msix,
            status,
            resets: this.resets.clone(),
            late: VecDeque::new(),
        };
        let (ready, outcome) = channel();
        let run = move || {
            let result = worker.device.begin();
            let has_begun = result.is_ok();
            let _ = ready.send(result);
            if has_begun {
                worker.run(&requests);
            }
        };
        let thread = thread::Builder::new().name("virtio".into());
        this.worker = Some(thread.spawn(run)?);
        let panicked = |_| Err(io::Error::other("arrêt brutal d'un périphérique"));
        outcome.recv().unwrap_or_else(panicked)?;
        Ok(this)
    }

    fn describe_to_pci(&mut self, vector_count: u16) {
        const VENDOR_CAPABILITY: u8 = 0x09;
        const MSIX_CAPABILITY: u8 = 0x11;

        self.pci.set_revision(1);
        self.pci.set_bar_size(Self::BAR_SIZE);
        for (kind, offset) in [(1, COMMON), (2, NOTIFY), (3, ISR), (4, DEVICE)] {
            let mut body = vec![16, kind, 0, 0, 0, 0];
            body.extend(offset.to_le_bytes());
            body.extend(AREA_LEN.to_le_bytes());
            if offset == NOTIFY {
                body[0] += 4;
                body.extend(NOTIFY_STRIDE.to_le_bytes());
            }
            self.pci.add_capability(VENDOR_CAPABILITY, &body);
        }
        let mut body = (vector_count - 1).to_le_bytes().to_vec();
        body.extend(MSIX_TABLE.to_le_bytes());
        body.extend(MSIX_PENDING.to_le_bytes());
        self.msix_control = self.pci.add_capability(MSIX_CAPABILITY, &body) + 2;
        // Seuls « actif » et « tout masquer » sont modifiables.
        self.pci.allow_writes(self.msix_control, &[0, 0xC0]);
    }

    fn selected_queue(&self) -> Option<&Mutex<Queue>> {
        self.queues.get(usize::from(self.queue_select))
    }

    /// Image des registres communs, dans l'ordre fixé par la norme.
    fn common_registers(&self) -> [u8; 56] {
        let half = |features: u64, select: u32| match select {
            0 => features as u32,
            1 => (features >> 32) as u32,
            _ => 0,
        };
        let mut r = [0; 56];
        let mut put = |offset: usize, bytes: &[u8]| {
            r[offset..offset + bytes.len()].copy_from_slice(bytes);
        };
        let device_features = half(self.device_features, self.device_feature_select);
        let driver_features = half(self.driver_features, self.driver_feature_select);
        put(0, &self.device_feature_select.to_le_bytes());
        put(4, &device_features.to_le_bytes());
        put(8, &self.driver_feature_select.to_le_bytes());
        put(12, &driver_features.to_le_bytes());
        let config = &self.device_config;
        put(16, &config.vector.load(Ordering::Acquire).to_le_bytes());
        put(18, &(self.queues.len() as u16).to_le_bytes());
        put(20, &[self.status.load(Ordering::Acquire)]);
        put(21, &[config.generation.load(Ordering::Acquire)]);
        put(22, &self.queue_select.to_le_bytes());
        // Une file inexistante se lit comme une file de taille nulle.
        if let Some(queue) = self.selected_queue() {
            let queue = queue.lock().unwrap();
            put(24, &queue.size.to_le_bytes());
            put(26, &queue.msix_vector.to_le_bytes());
            put(28, &u16::from(queue.enabled).to_le_bytes());
            put(30, &self.queue_select.to_le_bytes());
            put(32, &queue.descriptors.to_le_bytes());
            put(40, &queue.available.to_le_bytes());
            put(48, &queue.used.to_le_bytes());
        }
        r
    }

    fn write_common(&mut self, offset: u32, value: u32) {
        match offset {
            0 => self.device_feature_select = value,
            8 => self.driver_feature_select = value,
            12 => match self.driver_feature_select {
                0 => set_low(&mut self.driver_features, value),
                1 => set_high(&mut self.driver_features, value),
                _ => {}
            },
            16 => self.set_config_vector(value as u16),
            20 => self.write_status(value as u8),
            22 => self.queue_select = value as u16,
            24..56 => {
                let Some(queue) = self.selected_queue() else {
                    return;
                };
                let mut queue = queue.lock().unwrap();
                match offset {
                    26 => queue.msix_vector = value as u16,
                    28 => queue.enabled = value == 1,
                    // Une file active ne se reconfigure pas.
                    _ if queue.enabled => {}
                    24 => queue.size = value as u16,
                    32 => set_low(&mut queue.descriptors, value),
                    36 => set_high(&mut queue.descriptors, value),
                    40 => set_low(&mut queue.available, value),
                    44 => set_high(&mut queue.available, value),
                    48 => set_low(&mut queue.used, value),
                    52 => set_high(&mut queue.used, value),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn set_config_vector(&self, vector: u16) {
        self.device_config.vector.store(vector, Ordering::Release);
    }

    fn write_status(&mut self, mut status: u8) {
        if status == 0 {
            // Prendre chaque verrou attend la fin de la requête en cours.
            for queue in self.queues.iter() {
                let mut queue = queue.lock().unwrap();
                *queue = Queue::new();
                self.resets.fetch_add(1, Ordering::Relaxed);
            }
            self.driver_features = 0;
            self.set_config_vector(NO_VECTOR);
            let _ = self.events.send(Event::Reset);
        } else {
            let unknown = self.driver_features & !self.device_features != 0;
            let legacy = self.driver_features & FEATURE_VERSION_1 == 0;
            if unknown || legacy {
                // Refus : le pilote relit l'état et voit ce bit absent.
                status &= !STATUS_FEATURES_OK;
            }
            status |= self.status.load(Ordering::Acquire) & STATUS_NEEDS_RESET;
        }
        self.status.store(status, Ordering::Release);
    }
}

fn set_low(register: &mut u64, value: u32) {
    *register = *register & !0xFFFF_FFFF | u64::from(value);
}

fn set_high(register: &mut u64, value: u32) {
    *register = *register & 0xFFFF_FFFF | u64::from(value) << 32;
}

impl PciDevice for VirtioPci {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.pci
    }

    fn config_written(&mut self) {
        let mut control = [0; 2];
        self.pci.read(self.msix_control, &mut control);
        self.msix.set_control(u16::from_le_bytes(control));
    }

    fn bar_read(&mut self, offset: u64, data: &mut [u8]) {
        let area = offset as u32 & !(AREA_LEN - 1);
        let offset = offset as usize % AREA_LEN as usize;
        data.fill(0);
        let mut copy = |source: &[u8]| {
            for (byte, value) in data.iter_mut().zip(source.iter().skip(offset)) {
                *byte = *value;
            }
        };
        match area {
            COMMON => copy(&self.common_registers()),
            DEVICE => copy(&self.device_config.bytes.lock().unwrap()),
            MSIX_PENDING => copy(&self.msix.pending_bits().to_le_bytes()),
            MSIX_TABLE => self.msix.read_table(offset, data),
            // Le registre ISR ne sert qu'aux interruptions INTx, absentes ici.
            _ => {}
        }
    }

    fn bar_write(&mut self, offset: u64, data: &[u8]) {
        let area = offset as u32 & !(AREA_LEN - 1);
        let offset = offset as u32 % AREA_LEN;
        match area {
            COMMON => {
                // Un accès de 64 bits équivaut à deux accès de 32 bits.
                for (i, part) in data.chunks(4).enumerate() {
                    let mut value = [0; 4];
                    value[..part.len()].copy_from_slice(part);
                    self.write_common(offset + i as u32 * 4, u32::from_le_bytes(value));
                }
            }
            DEVICE => {
                if let Some(select) = &self.config_selector {
                    let mut config = self.device_config.bytes.lock().unwrap();
                    let target = config.iter_mut().skip(offset as usize);
                    for (byte, value) in target.zip(data) {
                        *byte = *value;
                    }
                    select(&mut config);
                }
            }
            NOTIFY => {
                // Échoue si le thread a disparu : l'invité verra alors ses
                // requêtes expirer, comme avec un disque en panne.
                let queue = (offset / NOTIFY_STRIDE) as usize;
                let _ = self.events.send(Event::Queue(queue));
            }
            MSIX_TABLE => self.msix.write_table(offset as usize, data),
            _ => {}
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        state.same(&self.device_features)?;
        // Le thread termine d'abord les requêtes déjà reçues.
        let send = |handover| self.events.send(Event::Store(handover)).is_ok();
        Handover::through(state, send)?;
        self.driver_features.store(state)?;
        self.device_feature_select.store(state)?;
        self.driver_feature_select.store(state)?;
        self.queue_select.store(state)?;
        let mut status = self.status.load(Ordering::Acquire);
        status.store(state)?;
        self.status.store(status, Ordering::Release);
        let config = &self.device_config;
        config.bytes.lock().unwrap().as_mut_slice().store(state)?;
        let mut generation = config.generation.load(Ordering::Acquire);
        generation.store(state)?;
        config.generation.store(generation, Ordering::Release);
        let mut vector = config.vector.load(Ordering::Acquire);
        vector.store(state)?;
        config.vector.store(vector, Ordering::Release);
        self.msix.store(state)?;
        for (index, queue) in self.queues.iter().enumerate() {
            queue.lock().unwrap().store(state)?;
            // Sans effet si rien n'attend.
            let _ = self.events.send(Event::Queue(index));
        }
        Ok(())
    }
}

impl Drop for VirtioPci {
    fn drop(&mut self) {
        // Le thread s'arrête une fois les requêtes déjà reçues traitées.
        let _ = self.events.send(Event::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Worker<D> {
    device: D,
    memory: GuestMemoryMmap,
    queues: Queues,
    msix: Arc<Msix>,
    status: Arc<AtomicU8>,
    resets: Arc<AtomicU32>,
    /// Requêtes traitées, à rendre plus tard.
    late: VecDeque<Late>,
}

struct Late {
    ticket: u64,
    /// Valeur de `resets` à son arrivée : elle ne concerne plus un nouveau pilote.
    resets: u32,
    queue: usize,
    chain: Chain,
    written: u32,
}

impl<D: VirtioDevice> Worker<D> {
    fn run(mut self, events: &Receiver<Event>) {
        while let Ok(event) = events.recv() {
            let result = match event {
                Event::Queue(index) => self.drain(index),
                Event::Progress => self.complete(),
                Event::Reset => {
                    self.late.clear();
                    self.device.reset();
                    Ok(())
                }
                Event::Store(handover) => {
                    if handover.complete(|state| self.device.store(state)) {
                        return;
                    }
                    Ok(())
                }
                Event::Stop => return,
            };
            if result.is_err() {
                // File corrompue : le pilote doit tout réinitialiser.
                self.status.fetch_or(STATUS_NEEDS_RESET, Ordering::AcqRel);
            }
        }
    }

    /// Rend les requêtes dont le travail est terminé.
    fn complete(&mut self) -> Result<(), InvalidQueue> {
        self.device.advance();
        let mut index = 0;
        while let Some(late) = self.late.get(index) {
            if !self.device.is_done(late.ticket) {
                index += 1;
                continue;
            }
            let late = self.late.remove(index).expect("trouvée juste avant");
            let mut queue = self.queues[late.queue].lock().unwrap();
            if late.resets == self.resets.load(Ordering::Relaxed)
                && queue.push_used(&self.memory, &late.chain, late.written)?
            {
                self.msix.trigger(queue.msix_vector);
            }
        }
        Ok(())
    }

    fn drain(&mut self, index: usize) -> Result<(), InvalidQueue> {
        let Some(queue) = self.queues.get(index) else {
            return Ok(());
        };
        loop {
            // Relâché entre deux requêtes pour laisser passer une remise à zéro.
            let mut queue = queue.lock().unwrap();
            if !queue.enabled || self.status.load(Ordering::Acquire) & STATUS_NEEDS_RESET != 0 {
                return Ok(());
            }
            if !self.device.is_ready(index) {
                return Ok(());
            }
            let Some(chain) = queue.pop(&self.memory)? else {
                return Ok(());
            };
            let written = self.device.handle(index, &self.memory, &chain);
            if let Some(ticket) = self.device.take_ticket() {
                self.late.push_back(Late {
                    ticket,
                    resets: self.resets.load(Ordering::Relaxed),
                    queue: index,
                    chain,
                    written,
                });
                continue;
            }
            if queue.push_used(&self.memory, &chain, written)? {
                self.msix.trigger(queue.msix_vector);
            }
        }
    }
}
