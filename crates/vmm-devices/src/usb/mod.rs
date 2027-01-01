//! Contrôleur USB (xHCI 1.0). Une VM Windows y trouve un clavier et une tablette,
//! faute de pilote pour les entrées VirtIO ; toutes peuvent y recevoir des clés.
//!
//! Tout se passe dans le thread qui sonne : celui du vCPU pour les commandes,
//! celui de l'hôte pour une touche. Rien n'y est long.

mod hid;
mod storage;

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, Weak};

use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};
use vmm_hypervisor::InterruptController;

use self::hid::{Hid, Kind};
pub use self::storage::UsbDisk;
use self::storage::{Outcome, Storage};
use crate::input::{EventQueue, Keyboard, Pointer};
use crate::pci::{Msi, PciConfig, PciDevice};
use crate::state::{self, Archive, Stored, stored};

/// Contrôleur générique de Red Hat : seul compte son code de classe.
const VENDOR: u16 = 0x1B36;
const DEVICE: u16 = 0x000D;
const CLASS: u32 = 0x0C_0330;

const OPERATIONAL: u32 = 0x40;
const PORTS: u32 = OPERATIONAL + 0x400;
const PROTOCOL: u32 = 0x600;
const RUNTIME: u32 = 0x1000;
const INTERRUPTER: u32 = RUNTIME + 0x20;
const DOORBELLS: u32 = 0x2000;

/// Les deux premiers sont au clavier et à la tablette.
const PORT_COUNT: usize = 4;
const FIRST_FREE_PORT: usize = 2;
const SLOT_COUNT: usize = 8;

const COMMAND_RUN: u32 = 1;
const COMMAND_RESET: u32 = 1 << 1;
const COMMAND_INTERRUPTS: u32 = 1 << 2;

const STATUS_HALTED: u32 = 1;
const STATUS_INTERRUPT: u32 = 1 << 3;
const STATUS_PORT_CHANGE: u32 = 1 << 4;

const RING_ABORT: u32 = 0b110;
const RING_RUNNING: u32 = 1 << 3;
/// Dans `ERDP` : l'invité n'a pas fini de traiter les événements.
const HANDLER_BUSY: u64 = 1 << 3;

const PORT_CONNECTED: u32 = 1;
const PORT_ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
const PORT_LINK: u32 = 0xF << 5;
const PORT_POLLING: u32 = 7 << 5;
/// Attend qu'un périphérique soit branché.
const PORT_WAITING: u32 = 5 << 5;
const PORT_POWER: u32 = 1 << 9;
const PORT_FULL_SPEED: u32 = 1 << 10;
const PORT_HIGH_SPEED: u32 = 3 << 10;
const PORT_LINK_WRITE: u32 = 1 << 16;
const PORT_CONNECT_CHANGE: u32 = 1 << 17;
const PORT_RESET_CHANGE: u32 = 1 << 21;
const PORT_LINK_CHANGE: u32 = 1 << 22;
/// Changements, effacés en y écrivant 1.
const PORT_CHANGES: u32 = 0x7F << 17;
const PORT_WAKE: u32 = 0b111 << 25;

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_EVENT_DATA: u32 = 7;
/// Le bloc contient les données elles-mêmes, 8 octets au plus.
const TRB_IMMEDIATE: u32 = 1 << 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_EVALUATE_CONTEXT: u32 = 13;
const TRB_RESET_ENDPOINT: u32 = 14;
const TRB_STOP_ENDPOINT: u32 = 15;
const TRB_SET_DEQUEUE: u32 = 16;
const TRB_RESET_DEVICE: u32 = 17;
const TRB_NOOP_COMMAND: u32 = 23;
const TRB_TRANSFER_EVENT: u32 = 32;
const TRB_COMMAND_EVENT: u32 = 33;
const TRB_PORT_EVENT: u32 = 34;

const TRB_CYCLE: u32 = 1;
/// Pour un lien : le bit de cycle s'inverse.
const TRB_TOGGLE: u32 = 1 << 1;
/// Pour un événement : sa valeur vient d'un bloc « Event Data ».
const TRB_IS_EVENT_DATA: u32 = 1 << 2;
const TRB_ON_SHORT: u32 = 1 << 2;
const TRB_CHAIN: u32 = 1 << 4;
const TRB_ON_COMPLETION: u32 = 1 << 5;
/// Variante d'une commande : adresse non attribuée, ou configuration retirée.
const TRB_VARIANT: u32 = 1 << 9;
const TRB_INPUT: u32 = 1 << 16;

const SUCCESS: u32 = 1;
const TRB_ERROR: u32 = 5;
const STALLED: u32 = 6;
const NO_SLOT: u32 = 9;
const SLOT_DISABLED: u32 = 11;
const SHORT_PACKET: u32 = 13;
const PARAMETER_ERROR: u32 = 17;
const CONTEXT_STATE_ERROR: u32 = 19;
const RING_STOPPED: u32 = 24;

const ENDPOINT_RUNNING: u32 = 1;
const ENDPOINT_HALTED: u32 = 2;
const ENDPOINT_STOPPED: u32 = 3;
/// Numéros de contexte des deux canaux de nos périphériques.
const CONTROL_ENDPOINT: usize = 1;
const INTERRUPT_ENDPOINT: usize = 3;
/// Canaux d'une clé, de la clé vers la VM puis dans l'autre sens.
const BULK_IN: usize = 3;
const BULK_OUT: usize = 4;

const CONTEXT_LEN: u64 = 32;
/// Adresses de contextes : limitées à 52 bits, comme sur un vrai processeur,
/// pour qu'aucun calcul ne déborde.
const CONTEXT_ADDRESS: u64 = 0x000F_FFFF_FFFF_FFF0;
/// Blocs traités d'affilée, au plus : un anneau peut boucler sur lui-même.
const MAX_BLOCKS: usize = 4096;

/// Bloc de 16 octets échangé dans les anneaux.
#[derive(Clone, Copy, Default)]
struct Trb {
    parameter: u64,
    status: u32,
    control: u32,
}
stored!(Trb {
    parameter,
    status,
    control
});

impl Trb {
    fn kind(&self) -> u32 {
        self.control >> 10 & 0x3F
    }
}

#[derive(Clone, Copy, Default)]
struct Ring {
    address: u64,
    cycle: bool,
}
stored!(Ring { address, cycle });

impl Ring {
    /// Depuis un pointeur dont le bit 0 donne le cycle attendu.
    fn new(pointer: u64) -> Self {
        Self {
            address: pointer & !0xF,
            cycle: pointer & 1 != 0,
        }
    }

    fn pointer(&self) -> u64 {
        self.address | u64::from(self.cycle)
    }

    /// Prochain bloc confié par l'invité, sans l'enlever ; suit les liens.
    fn peek(&mut self, memory: &GuestMemoryMmap) -> Option<Trb> {
        // Deux liens d'affilée n'ont pas de sens.
        for _ in 0..2 {
            let bytes: [u8; 16] = memory.read_obj(GuestAddress(self.address)).ok()?;
            let word = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| bytes[at + i]));
            let trb = Trb {
                parameter: u64::from(word(4)) << 32 | u64::from(word(0)),
                status: word(8),
                control: word(12),
            };
            if (trb.control & TRB_CYCLE != 0) != self.cycle {
                return None;
            }
            if trb.kind() != TRB_LINK {
                return Some(trb);
            }
            self.address = trb.parameter & !0xF;
            self.cycle ^= trb.control & TRB_TOGGLE != 0;
        }
        None
    }

    fn advance(&mut self) {
        self.address = self.address.wrapping_add(16);
    }
}

#[derive(Default)]
struct Endpoint {
    /// 0 si le canal n'est pas configuré.
    state: u32,
    ring: Ring,
    /// Réponse à la requête de contrôle en cours ; `None` si elle est refusée.
    answer: Option<Vec<u8>>,
    /// Octets déjà transmis dans la suite de blocs en cours.
    done: u32,
    /// Le paquet était plus court que demandé.
    short: bool,
}
stored!(Endpoint {
    state,
    ring,
    answer,
    done,
    short
});

#[derive(Default)]
struct Slot {
    enabled: bool,
    /// Contexte tenu à jour pour l'invité.
    context: u64,
    port: Option<usize>,
    endpoints: [Endpoint; 32],
}
stored!(Slot {
    enabled,
    context,
    port,
    endpoints
});

/// Ce qui est branché sur un port.
enum Device {
    Nothing,
    Hid(Hid),
    Storage(Storage),
}

impl Device {
    fn reset(&mut self) {
        match self {
            Self::Nothing => {}
            Self::Hid(hid) => hid.reset(),
            Self::Storage(storage) => storage.reset(),
        }
    }

    fn control(&mut self, setup: [u8; 8]) -> Option<Vec<u8>> {
        match self {
            Self::Nothing => None,
            Self::Hid(hid) => hid.control(setup),
            Self::Storage(storage) => storage.control(setup),
        }
    }

    /// État d'un port où ce périphérique vient d'arriver.
    fn port_status(&self) -> u32 {
        let speed = match self {
            Self::Nothing => return PORT_POWER | PORT_WAITING,
            Self::Hid(_) => PORT_FULL_SPEED,
            Self::Storage(_) => PORT_HIGH_SPEED,
        };
        PORT_CONNECTED | PORT_POLLING | PORT_POWER | speed | PORT_CONNECT_CHANGE
    }
}

impl Stored for Device {
    fn store(&mut self, state: &mut Archive) -> state::Result {
        match self {
            Self::Hid(hid) => hid.store(state),
            // Une clé ne traverse pas une pause : elle est débranchée avant.
            Self::Nothing | Self::Storage(_) => Ok(()),
        }
    }
}

struct Port {
    status: u32,
    device: Device,
}
stored!(Port { status, device });

struct Controller {
    memory: GuestMemoryMmap,
    msi: Msi,
    command: u32,
    status: u32,
    notifications: u32,
    command_ring: Ring,
    command_running: bool,
    contexts: u64,
    config: u32,
    ports: [Port; PORT_COUNT],
    slots: [Slot; SLOT_COUNT],
    // Anneau d'événements, à un seul segment.
    interrupts_enabled: bool,
    moderation: u32,
    table_len: u32,
    table: u64,
    dequeue: u64,
    enqueue: u64,
    cycle: bool,
    /// Événements qui attendent une place dans l'anneau.
    waiting: VecDeque<Trb>,
    /// Une interruption reste à envoyer.
    pending: bool,
}

stored!(Controller {
    command,
    status,
    notifications,
    command_ring,
    command_running,
    contexts,
    config,
    ports,
    slots,
    interrupts_enabled,
    moderation,
    table_len,
    table,
    dequeue,
    enqueue,
    cycle,
    waiting,
    pending,
});

impl Controller {
    fn reset(&mut self) {
        (self.command, self.status) = (0, STATUS_HALTED);
        self.notifications = 0;
        self.command_ring = Ring::default();
        self.command_running = false;
        (self.contexts, self.config) = (0, 0);
        self.slots = Default::default();
        (self.interrupts_enabled, self.moderation) = (false, 4000);
        (self.table_len, self.table, self.dequeue) = (0, 0, 0);
        (self.enqueue, self.cycle) = (0, true);
        self.waiting.clear();
        self.pending = false;
        for port in &mut self.ports {
            port.device.reset();
            port.status = port.device.port_status();
        }
    }

    fn read(&self, register: u32) -> u32 {
        match register {
            // Longueur de cette zone et version 1.0.
            0x00 => 0x0100 << 16 | OPERATIONAL,
            0x04 => (PORT_COUNT as u32) << 24 | 1 << 8 | SLOT_COUNT as u32,
            0x08 => 0xF,
            // Adresses sur 64 bits, puis emplacement des capacités étendues.
            0x10 => (PROTOCOL / 4) << 16 | 1,
            0x14 => DOORBELLS,
            0x18 => RUNTIME,
            0x40 => self.command,
            0x44 => self.status,
            0x48 => 1, // pages de 4 Kio
            0x54 => self.notifications,
            // L'adresse de l'anneau de commandes ne se relit pas.
            0x58 if self.command_running => RING_RUNNING,
            0x70 => self.contexts as u32,
            0x74 => (self.contexts >> 32) as u32,
            0x78 => self.config,
            // Tous les ports sont en USB 2.0.
            0x600 => 0x0200_0002,
            0x604 => u32::from_le_bytes(*b"USB "),
            0x608 => (PORT_COUNT as u32) << 8 | 1,
            PORTS..PROTOCOL => {
                let port = self.ports.get(((register - PORTS) / 16) as usize);
                let is_status = register.is_multiple_of(16);
                port.filter(|_| is_status).map_or(0, |port| port.status)
            }
            _ => match register.wrapping_sub(INTERRUPTER) {
                0x00 => u32::from(self.interrupts_enabled) << 1,
                0x04 => self.moderation,
                0x08 => self.table_len,
                0x10 => self.table as u32,
                0x14 => (self.table >> 32) as u32,
                0x18 => self.dequeue as u32,
                0x1C => (self.dequeue >> 32) as u32,
                _ => 0,
            },
        }
    }

    fn write(&mut self, register: u32, value: u32) {
        match register {
            0x40 if value & COMMAND_RESET != 0 => self.reset(),
            0x40 => {
                let starts = self.command & COMMAND_RUN == 0 && value & COMMAND_RUN != 0;
                self.command = value & (COMMAND_RUN | COMMAND_INTERRUPTS | 1 << 3 | 1 << 10);
                if value & COMMAND_RUN == 0 {
                    self.status |= STATUS_HALTED;
                    self.command_running = false;
                } else {
                    self.status &= !STATUS_HALTED;
                }
                if starts {
                    for index in 0..PORT_COUNT {
                        if self.ports[index].status & PORT_CHANGES != 0 {
                            self.port_changed(index);
                        }
                    }
                }
            }
            0x44 => self.status &= !(value & (STATUS_INTERRUPT | STATUS_PORT_CHANGE)),
            0x54 => self.notifications = value & 0xFFFF,
            0x58 if self.command_running => {
                if value & RING_ABORT != 0 {
                    self.command_running = false;
                    let address = self.command_ring.address;
                    self.post(address, RING_STOPPED << 24, TRB_COMMAND_EVENT << 10);
                }
            }
            0x58 => {
                let high = self.command_ring.address & !0xFFFF_FFFF;
                self.command_ring = Ring::new(high | u64::from(value & !0x3E));
            }
            0x5C if !self.command_running => set_high(&mut self.command_ring.address, value),
            0x70 => set_low(&mut self.contexts, value & !0x3F),
            0x74 => set_high(&mut self.contexts, value),
            0x78 => self.config = value & 0xFF,
            PORTS..PROTOCOL if register.is_multiple_of(16) => {
                self.write_port(((register - PORTS) / 16) as usize, value);
            }
            DOORBELLS.. => self.ring_doorbell(((register - DOORBELLS) / 4) as usize, value),
            _ => match register.wrapping_sub(INTERRUPTER) {
                0x00 => self.interrupts_enabled = value & 2 != 0,
                0x04 => self.moderation = value,
                0x08 => self.table_len = value & 0xFFFF,
                0x10 => set_low(&mut self.table, value & !0x3F),
                0x14 => {
                    set_high(&mut self.table, value);
                    let base = self.memory.read_obj(GuestAddress(self.table));
                    (self.enqueue, self.cycle) = (base.unwrap_or(0), true);
                }
                0x18 => {
                    let busy = self.dequeue & HANDLER_BUSY & !u64::from(value);
                    set_low(&mut self.dequeue, value & !0x8);
                    self.dequeue |= busy;
                }
                0x1C => {
                    set_high(&mut self.dequeue, value);
                    self.flush();
                    // D'autres événements sont arrivés entre-temps.
                    self.pending |= self.dequeue & !0xF != self.enqueue;
                }
                _ => {}
            },
        }
        self.interrupt();
    }

    fn write_port(&mut self, index: usize, value: u32) {
        let Some(port) = self.ports.get_mut(index) else {
            return;
        };
        port.status &= !(value & PORT_CHANGES);
        port.status = port.status & !PORT_WAKE | value & PORT_WAKE;
        let mut changed = false;
        if matches!(port.device, Device::Nothing) {
            // Rien à remettre en route.
        } else if value & PORT_RESET != 0 {
            port.device.reset();
            port.status = port.status & !PORT_LINK | PORT_ENABLED | PORT_RESET_CHANGE;
            changed = true;
        } else if value & PORT_ENABLED != 0 {
            port.status &= !PORT_ENABLED;
        } else if value & PORT_LINK_WRITE != 0 {
            let resumed = value & PORT_LINK == 0 && port.status & PORT_LINK != 0;
            port.status = port.status & !PORT_LINK | value & PORT_LINK;
            if resumed {
                port.status |= PORT_LINK_CHANGE;
                changed = true;
            }
        }
        if changed {
            self.port_changed(index);
        }
    }

    fn port_changed(&mut self, index: usize) {
        self.status |= STATUS_PORT_CHANGE;
        if self.command & COMMAND_RUN != 0 {
            let port = (index as u64 + 1) << 24;
            self.post(port, SUCCESS << 24, TRB_PORT_EVENT << 10);
        }
    }

    /// Dépose un événement pour l'invité.
    fn post(&mut self, parameter: u64, status: u32, control: u32) {
        self.waiting.push_back(Trb {
            parameter,
            status,
            control,
        });
        self.flush();
    }

    /// Remplit l'anneau d'événements, tant qu'il a de la place.
    fn flush(&mut self) {
        let table = GuestAddress(self.table);
        let Ok([base, len]) = self.memory.read_obj::<[u64; 2]>(table) else {
            return;
        };
        let end = base.wrapping_add((len & 0xFFFF) * 16);
        while let Some(&event) = self.waiting.front() {
            let mut next = self.enqueue.wrapping_add(16);
            if next >= end {
                next = base;
            }
            if self.table_len == 0 || next == self.dequeue & !0xF {
                return;
            }
            let control = event.control | u32::from(self.cycle);
            let at = |offset| GuestAddress(self.enqueue.wrapping_add(offset));
            // Le bit de cycle, en dernier, rend l'événement visible.
            let written = self
                .memory
                .write_obj(event.parameter, at(0))
                .and_then(|()| self.memory.write_obj(event.status, at(8)))
                .and_then(|()| self.memory.write_obj(control, at(12)));
            if written.is_err() {
                return;
            }
            self.waiting.pop_front();
            self.cycle ^= next == base;
            self.enqueue = next;
            self.pending = true;
        }
    }

    fn interrupt(&mut self) {
        let allowed = self.interrupts_enabled && self.command & COMMAND_INTERRUPTS != 0;
        if self.pending && allowed && self.dequeue & HANDLER_BUSY == 0 {
            self.pending = false;
            self.dequeue |= HANDLER_BUSY;
            self.status |= STATUS_INTERRUPT;
            self.msi.trigger();
        }
    }

    fn ring_doorbell(&mut self, index: usize, value: u32) {
        if self.command & COMMAND_RUN == 0 {
            return;
        }
        if index == 0 {
            self.command_running = true;
            for _ in 0..MAX_BLOCKS {
                let Some(trb) = self.command_ring.peek(&self.memory) else {
                    break;
                };
                let address = self.command_ring.address;
                self.command_ring.advance();
                let mut slot = trb.control >> 24;
                let code = self.execute(&trb, &mut slot).unwrap_or(PARAMETER_ERROR);
                self.post(address, code << 24, TRB_COMMAND_EVENT << 10 | slot << 24);
            }
        } else if index <= SLOT_COUNT {
            let endpoint = (value & 0x1F) as usize;
            let slot = &mut self.slots[index - 1];
            if slot.enabled && slot.endpoints[endpoint].state == ENDPOINT_STOPPED {
                self.set_state(index, endpoint, ENDPOINT_RUNNING);
            }
            let port = self.slots[index - 1].port;
            match port.filter(|&port| self.holds_storage(port)) {
                Some(_) if endpoint != CONTROL_ENDPOINT => self.exchange(index),
                _ => self.transfer(index, endpoint),
            }
        }
    }

    fn holds_storage(&self, port: usize) -> bool {
        matches!(self.ports[port].device, Device::Storage(_))
    }

    /// Fait avancer les deux canaux d'une clé, tant que l'un débloque l'autre.
    fn exchange(&mut self, id: usize) {
        for _ in 0..MAX_BLOCKS {
            let sent = self.bulk(id, BULK_OUT);
            if !self.bulk(id, BULK_IN) && !sent {
                return;
            }
        }
    }

    /// Traite les blocs confiés à un canal d'une clé. Vrai si l'un est terminé.
    fn bulk(&mut self, id: usize, endpoint: usize) -> bool {
        let mut progress = false;
        for _ in 0..MAX_BLOCKS {
            let slot = &mut self.slots[id - 1];
            let Some(Device::Storage(storage)) = slot.port.map(|port| &mut self.ports[port].device)
            else {
                break;
            };
            let target = &mut slot.endpoints[endpoint];
            if target.state != ENDPOINT_RUNNING {
                break;
            }
            let Some(trb) = target.ring.peek(&self.memory) else {
                break;
            };
            let kind = trb.kind();
            let len = match kind {
                TRB_NORMAL => trb.status & 0x1_FFFF,
                _ => 0,
            };
            let mut moved = Ok(0);
            if kind == TRB_NORMAL && endpoint == BULK_IN {
                // Après la fin d'un envoi, le reste de la suite de blocs est vide.
                if target.answer.is_none() {
                    let Some(part) = storage.pull(len as usize) else {
                        break;
                    };
                    moved = part.map(|(bytes, is_over)| {
                        let place = GuestAddress(trb.parameter);
                        let _ = self.memory.write_slice(&bytes, place);
                        target.answer = is_over.then(Vec::new);
                        bytes.len() as u32
                    });
                }
            } else if kind == TRB_NORMAL {
                if !storage.is_listening() {
                    break;
                }
                let mut bytes = vec![0; len as usize];
                if trb.control & TRB_IMMEDIATE != 0 {
                    let direct = trb.parameter.to_le_bytes();
                    bytes = direct[..direct.len().min(bytes.len())].to_vec();
                } else {
                    let place = GuestAddress(trb.parameter);
                    let _ = self.memory.read_slice(&mut bytes, place);
                }
                moved = storage.push(&bytes).map(|()| len);
            }
            let left = len - moved.as_ref().copied().unwrap_or(0);
            target.done += len - left;
            let is_first_short = left > 0 && !target.short;
            target.short |= left > 0;
            let code = match (&moved, target.short) {
                (Err(_), _) => STALLED,
                (_, true) => SHORT_PACKET,
                _ => SUCCESS,
            };
            let wanted = trb.control & TRB_ON_COMPLETION != 0
                || code == STALLED
                || is_first_short && trb.control & TRB_ON_SHORT != 0;
            let (parameter, amount, flag) = match kind {
                TRB_EVENT_DATA => (trb.parameter, target.done, TRB_IS_EVENT_DATA),
                _ => (target.ring.address, left, 0),
            };
            if code != STALLED {
                target.ring.advance();
                progress = true;
            }
            if code == STALLED || trb.control & TRB_CHAIN == 0 {
                (target.done, target.short, target.answer) = (0, false, None);
            }
            if code == STALLED {
                self.set_state(id, endpoint, ENDPOINT_HALTED);
            }
            if wanted {
                let origin = (endpoint as u32) << 16 | (id as u32) << 24;
                self.post(
                    parameter,
                    code << 24 | amount & 0xFF_FFFF,
                    TRB_TRANSFER_EVENT << 10 | origin | flag,
                );
            }
        }
        progress
    }

    /// Port libre pour une clé.
    fn free_port(&self) -> Option<usize> {
        let is_free = |&port: &usize| matches!(self.ports[port].device, Device::Nothing);
        (FIRST_FREE_PORT..PORT_COUNT).find(is_free)
    }

    /// Branche ou débranche, et prévient l'invité.
    fn set_device(&mut self, port: usize, device: Device) {
        let place = &mut self.ports[port];
        place.device = device;
        let wake = place.status & PORT_WAKE;
        place.status = place.device.port_status() | PORT_CONNECT_CHANGE | wake;
        self.port_changed(port);
        self.interrupt();
    }

    /// Un travail du disque branché sur ce port est terminé. Faux s'il n'y est plus.
    fn job_done(&mut self, port: usize, ticket: u64, outcome: Outcome) -> bool {
        let Device::Storage(storage) = &mut self.ports[port].device else {
            return false;
        };
        if outcome.as_ref().is_err_and(storage::is_gone) {
            self.set_device(port, Device::Nothing);
            return false;
        }
        storage.finish(ticket, outcome);
        if self.command & COMMAND_RUN != 0 {
            for id in 1..=SLOT_COUNT {
                let slot = &self.slots[id - 1];
                if slot.enabled && slot.port == Some(port) {
                    self.exchange(id);
                }
            }
        }
        self.interrupt();
        true
    }

    fn read_u32(&self, addr: u64) -> Option<u32> {
        self.memory.read_obj(GuestAddress(addr)).ok()
    }

    fn write_u32(&self, addr: u64, value: u32) -> Option<()> {
        self.memory.write_obj(value, GuestAddress(addr)).ok()
    }

    /// Exécute une commande et donne son code de fin ; `None` si un pointeur de
    /// l'invité est invalide.
    fn execute(&mut self, trb: &Trb, slot: &mut u32) -> Option<u32> {
        let kind = trb.kind();
        match kind {
            TRB_NOOP_COMMAND => return Some(SUCCESS),
            TRB_ENABLE_SLOT => {
                let Some(free) = self.slots.iter().position(|slot| !slot.enabled) else {
                    return Some(NO_SLOT);
                };
                self.slots[free] = Slot {
                    enabled: true,
                    ..Slot::default()
                };
                *slot = free as u32 + 1;
                return Some(SUCCESS);
            }
            _ => {}
        }
        let id = *slot as usize;
        let known = id.checked_sub(1).and_then(|index| self.slots.get(index));
        if !known.is_some_and(|slot| slot.enabled) {
            return Some(SLOT_DISABLED);
        }
        let input = trb.parameter & CONTEXT_ADDRESS;
        let endpoint = (trb.control >> 16 & 0x1F) as usize;
        let state = self.slots[id - 1].endpoints[endpoint].state;
        match kind {
            TRB_DISABLE_SLOT => {
                if let Some(port) = self.slots[id - 1].port {
                    self.ports[port].device.reset();
                }
                self.slots[id - 1] = Slot::default();
            }
            TRB_ADDRESS_DEVICE => return self.address_device(id, input, trb.control),
            TRB_CONFIGURE_ENDPOINT => self.configure(id, input, trb.control)?,
            TRB_EVALUATE_CONTEXT => {
                // Seule la taille des paquets de contrôle peut changer ici.
                if self.read_u32(input + 4)? & 1 << CONTROL_ENDPOINT != 0 {
                    let new = self.read_u32(input + 2 * CONTEXT_LEN + 4)?;
                    let context = self.slots[id - 1].context + CONTEXT_LEN + 4;
                    let old = self.read_u32(context)?;
                    self.write_u32(context, old & 0xFFFF | new & 0xFFFF_0000)?;
                }
            }
            TRB_RESET_ENDPOINT if state == ENDPOINT_HALTED => {
                self.set_state(id, endpoint, ENDPOINT_STOPPED);
            }
            TRB_STOP_ENDPOINT if state == ENDPOINT_RUNNING => {
                self.set_state(id, endpoint, ENDPOINT_STOPPED);
            }
            TRB_SET_DEQUEUE if matches!(state, ENDPOINT_HALTED | ENDPOINT_STOPPED) => {
                let target = &mut self.slots[id - 1].endpoints[endpoint];
                target.ring = Ring::new(trb.parameter);
                (target.done, target.short) = (0, false);
                self.set_state(id, endpoint, ENDPOINT_STOPPED);
            }
            TRB_RESET_ENDPOINT | TRB_STOP_ENDPOINT | TRB_SET_DEQUEUE => {
                return Some(CONTEXT_STATE_ERROR);
            }
            TRB_RESET_DEVICE => {
                for other in CONTROL_ENDPOINT + 1..32 {
                    self.set_state(id, other, 0);
                }
                self.set_slot_state(id, 1, 0)?;
            }
            _ => return Some(TRB_ERROR),
        }
        Some(SUCCESS)
    }

    fn address_device(&mut self, id: usize, input: u64, control: u32) -> Option<u32> {
        let slot_context = input + CONTEXT_LEN;
        let port = (self.read_u32(slot_context + 4)? >> 16 & 0xFF) as usize;
        if !(1..=PORT_COUNT).contains(&port) {
            return Some(PARAMETER_ERROR);
        }
        let entry = (self.contexts & CONTEXT_ADDRESS) + id as u64 * 8;
        let context: u64 = self.memory.read_obj(GuestAddress(entry)).ok()?;
        let context = context & CONTEXT_ADDRESS;
        // Contextes de l'emplacement et du canal de contrôle.
        let mut both = [0; 2 * CONTEXT_LEN as usize];
        let source = GuestAddress(slot_context);
        self.memory.read_slice(&mut both, source).ok()?;
        let target = GuestAddress(context);
        self.memory.write_slice(&both, target).ok()?;
        let slot = &mut self.slots[id - 1];
        slot.context = context;
        slot.port = Some(port - 1);
        self.load_endpoint(id, CONTROL_ENDPOINT)?;
        if control & TRB_VARIANT != 0 {
            self.set_slot_state(id, 1, 0)?;
        } else {
            self.set_slot_state(id, 2, id as u32)?;
        }
        Some(SUCCESS)
    }

    fn configure(&mut self, id: usize, input: u64, control: u32) -> Option<()> {
        let removes_all = control & TRB_VARIANT != 0;
        let (dropped, added) = if removes_all {
            (!0, 0)
        } else {
            (self.read_u32(input)?, self.read_u32(input + 4)?)
        };
        let context = self.slots[id - 1].context;
        for endpoint in CONTROL_ENDPOINT + 1..32 {
            let position = endpoint as u64 * CONTEXT_LEN;
            if dropped & 1 << endpoint != 0 {
                self.set_state(id, endpoint, 0);
            }
            if added & 1 << endpoint != 0 {
                let mut bytes = [0; CONTEXT_LEN as usize];
                let source = GuestAddress(input + CONTEXT_LEN + position);
                self.memory.read_slice(&mut bytes, source).ok()?;
                let target = GuestAddress(context + position);
                self.memory.write_slice(&bytes, target).ok()?;
                self.load_endpoint(id, endpoint)?;
            }
        }
        if !removes_all {
            // Nombre de contextes utilisés.
            let new = self.read_u32(input + CONTEXT_LEN)?;
            let old = self.read_u32(context)?;
            self.write_u32(context, old & !(0x1F << 27) | new & 0x1F << 27)?;
        }
        self.set_slot_state(id, if removes_all { 2 } else { 3 }, id as u32)
    }

    /// Prend en compte un canal que l'invité vient de décrire.
    fn load_endpoint(&mut self, id: usize, endpoint: usize) -> Option<()> {
        let address = self.slots[id - 1].context + endpoint as u64 * CONTEXT_LEN;
        let pointer: u64 = self.memory.read_obj(GuestAddress(address + 8)).ok()?;
        self.slots[id - 1].endpoints[endpoint] = Endpoint {
            ring: Ring::new(pointer),
            ..Endpoint::default()
        };
        self.set_state(id, endpoint, ENDPOINT_RUNNING);
        Some(())
    }

    fn set_slot_state(&mut self, id: usize, state: u32, address: u32) -> Option<()> {
        let context = self.slots[id - 1].context;
        self.write_u32(context + 12, state << 27 | address)
    }

    /// Change l'état d'un canal, y compris dans le contexte que lit l'invité.
    fn set_state(&mut self, id: usize, endpoint: usize, state: u32) {
        let slot = &mut self.slots[id - 1];
        let target = &mut slot.endpoints[endpoint];
        if target.state == 0 && state == 0 {
            return;
        }
        target.state = state;
        let pointer = target.ring.pointer();
        let context = slot.context + endpoint as u64 * CONTEXT_LEN;
        // Un contexte retiré de la RAM par l'invité ne gêne que lui.
        let _ = self.read_u32(context).and_then(|old| {
            self.write_u32(context, old & !0b111 | state)?;
            let place = GuestAddress(context + 8);
            self.memory.write_obj(pointer, place).ok()
        });
    }

    /// Traite les blocs confiés à un canal.
    fn transfer(&mut self, id: usize, endpoint: usize) {
        for _ in 0..MAX_BLOCKS {
            let slot = &mut self.slots[id - 1];
            let Some(port) = slot.port else { return };
            let target = &mut slot.endpoints[endpoint];
            if target.state != ENDPOINT_RUNNING {
                return;
            }
            let device = &mut self.ports[port].device;
            if let (Device::Hid(hid), INTERRUPT_ENDPOINT) = (&mut *device, endpoint) {
                hid.activate();
            }
            let Some(trb) = target.ring.peek(&self.memory) else {
                return;
            };
            let address = target.ring.address;
            let kind = trb.kind();
            let mut code = SUCCESS;
            let mut left = 0;
            match kind {
                TRB_SETUP => {
                    target.answer = device.control(trb.parameter.to_le_bytes());
                    (target.done, target.short) = (0, false);
                }
                TRB_NORMAL if endpoint == INTERRUPT_ENDPOINT && target.answer.is_none() => {
                    // Un seul état par suite de blocs ; sinon, on attend.
                    target.answer = match device {
                        Device::Hid(hid) => hid.next_report(),
                        _ => None,
                    };
                    if target.answer.is_none() {
                        return;
                    }
                    (target.done, target.short) = (0, false);
                }
                _ => {}
            }
            match (&target.answer, kind) {
                (None, TRB_SETUP) => {}
                (None, TRB_DATA | TRB_NORMAL | TRB_STATUS) => code = STALLED,
                (Some(answer), TRB_DATA | TRB_NORMAL) => {
                    let len = trb.status & 0x1_FFFF;
                    let is_input = endpoint == INTERRUPT_ENDPOINT
                        || kind == TRB_NORMAL
                        || trb.control & TRB_INPUT != 0;
                    if is_input {
                        let rest = &answer[(target.done as usize).min(answer.len())..];
                        let part = &rest[..rest.len().min(len as usize)];
                        let _ = self.memory.write_slice(part, GuestAddress(trb.parameter));
                        target.done += part.len() as u32;
                        left = len - part.len() as u32;
                    } else {
                        // Données reçues sans suite : l'état des voyants.
                        target.done += len;
                    }
                    target.short |= left > 0;
                }
                _ => {}
            }
            if code == SUCCESS && target.short && kind != TRB_STATUS && kind != TRB_SETUP {
                code = SHORT_PACKET;
            }
            let chained = trb.control & TRB_CHAIN != 0;
            let wanted = trb.control & TRB_ON_COMPLETION != 0
                || code == STALLED
                || left > 0 && trb.control & TRB_ON_SHORT != 0;
            let (parameter, amount, flag) = if kind == TRB_EVENT_DATA {
                (trb.parameter, target.done, TRB_IS_EVENT_DATA)
            } else {
                (address, left, 0)
            };
            if code == STALLED {
                target.answer = None;
            } else {
                target.ring.advance();
                if !chained && endpoint == INTERRUPT_ENDPOINT {
                    target.answer = None;
                }
            }
            if code == STALLED {
                self.set_state(id, endpoint, ENDPOINT_HALTED);
            }
            if wanted {
                let origin = (endpoint as u32) << 16 | (id as u32) << 24;
                self.post(
                    parameter,
                    code << 24 | amount & 0xFF_FFFF,
                    TRB_TRANSFER_EVENT << 10 | origin | flag,
                );
            }
        }
    }

    /// Une touche ou un mouvement attend sur ce port.
    fn input_ready(&mut self, port: usize) {
        if self.command & COMMAND_RUN == 0 {
            return;
        }
        for id in 1..=SLOT_COUNT {
            let slot = &self.slots[id - 1];
            if slot.enabled && slot.port == Some(port) {
                self.transfer(id, INTERRUPT_ENDPOINT);
            }
        }
        self.interrupt();
    }
}

fn set_low(register: &mut u64, value: u32) {
    *register = *register & !0xFFFF_FFFF | u64::from(value);
}

fn set_high(register: &mut u64, value: u32) {
    *register = *register & 0xFFFF_FFFF | u64::from(value) << 32;
}

pub struct Usb {
    pci: PciConfig,
    controller: Arc<Mutex<Controller>>,
}

/// Prises USB d'une VM, où brancher des clés pendant qu'elle tourne.
#[derive(Clone)]
pub struct UsbPorts(Weak<Mutex<Controller>>);

impl UsbPorts {
    /// Branche un disque et renvoie le numéro de sa prise.
    pub fn plug(&self, disk: UsbDisk) -> io::Result<usize> {
        if disk.sector == 0 || disk.size < u64::from(disk.sector) {
            return Err(io::Error::other("cette clé USB est vide ou illisible"));
        }
        let controller = self
            .0
            .upgrade()
            .ok_or_else(|| io::Error::other("la VM est arrêtée"))?;
        let mut controller = controller.lock().unwrap();
        let port = controller
            .free_port()
            .ok_or_else(|| io::Error::other("les deux prises USB de la VM sont déjà occupées"))?;
        let (storage, worker) = Storage::new(disk, port);
        let owner = self.0.clone();
        std::thread::Builder::new()
            .name("cle usb".into())
            .spawn(move || {
                worker.run(|ticket, outcome| {
                    owner.upgrade().is_some_and(|controller| {
                        controller.lock().unwrap().job_done(port, ticket, outcome)
                    })
                });
            })?;
        controller.set_device(port, Device::Storage(storage));
        Ok(port)
    }

    /// Débranche un disque. Ses dernières écritures se terminent ensuite.
    pub fn unplug(&self, port: usize) {
        if let Some(controller) = self.0.upgrade() {
            let mut controller = controller.lock().unwrap();
            if port < PORT_COUNT && controller.holds_storage(port) {
                controller.set_device(port, Device::Nothing);
            }
        }
    }

    pub fn is_used(&self) -> bool {
        self.0.upgrade().is_some_and(|controller| {
            let controller = controller.lock().unwrap();
            (0..PORT_COUNT).any(|port| controller.holds_storage(port))
        })
    }
}

impl Usb {
    pub const BAR_SIZE: u32 = 0x4000;

    /// Contrôleur sans rien de branché.
    pub fn new(memory: &GuestMemoryMmap, interrupts: Arc<dyn InterruptController>) -> Self {
        const RELEASE: usize = 0x60;
        let mut pci = PciConfig::new(VENDOR, DEVICE, CLASS);
        pci.set_bar_size(Self::BAR_SIZE);
        pci.set_byte(RELEASE, 0x30); // USB 3.0
        let msi = Msi::new(&mut pci, interrupts);
        let ports = [(); PORT_COUNT].map(|()| Port {
            status: 0,
            device: Device::Nothing,
        });
        let mut controller = Controller {
            memory: memory.clone(),
            msi,
            command: 0,
            status: 0,
            notifications: 0,
            command_ring: Ring::default(),
            command_running: false,
            contexts: 0,
            config: 0,
            ports,
            slots: Default::default(),
            interrupts_enabled: false,
            moderation: 0,
            table_len: 0,
            table: 0,
            dequeue: 0,
            enqueue: 0,
            cycle: true,
            waiting: VecDeque::new(),
            pending: false,
        };
        controller.reset();
        let controller = Arc::new(Mutex::new(controller));
        Self { pci, controller }
    }

    pub fn ports(&self) -> UsbPorts {
        UsbPorts(Arc::downgrade(&self.controller))
    }

    /// Branche un clavier et une tablette, avant le démarrage.
    pub fn attach_input(&mut self) -> (Keyboard, Pointer) {
        let queues = [Kind::Keyboard, Kind::Pointer].map(|kind| (kind, Arc::default()));
        for (port, (kind, queue)) in queues.iter().enumerate() {
            let queue: &Arc<EventQueue> = queue;
            let device = Device::Hid(Hid::new(*kind, queue.clone()));
            self.controller.lock().unwrap().set_device(port, device);
            // Référence faible : le contrôleur possède déjà la file.
            let controller = Arc::downgrade(&self.controller);
            queue.on_event(move || {
                if let Some(controller) = controller.upgrade() {
                    controller.lock().unwrap().input_ready(port);
                }
            });
        }
        let [(_, keyboard), (_, pointer)] = queues;
        (Keyboard(keyboard), Pointer(pointer))
    }
}

impl PciDevice for Usb {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.pci
    }

    fn config_written(&mut self) {
        self.controller.lock().unwrap().msi.update(&self.pci);
    }

    fn bar_read(&mut self, offset: u64, data: &mut [u8]) {
        let controller = self.controller.lock().unwrap();
        for (i, byte) in data.iter_mut().enumerate() {
            let at = offset as u32 + i as u32;
            *byte = controller.read(at & !3).to_le_bytes()[at as usize % 4];
        }
    }

    fn bar_write(&mut self, offset: u64, data: &[u8]) {
        // Le pilote n'écrit que des registres entiers, un ou deux à la fois.
        let mut controller = self.controller.lock().unwrap();
        for (i, word) in data.as_chunks::<4>().0.iter().enumerate() {
            controller.write(offset as u32 + i as u32 * 4, u32::from_le_bytes(*word));
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        let mut controller = self.controller.lock().unwrap();
        for port in FIRST_FREE_PORT..PORT_COUNT {
            if controller.holds_storage(port) {
                controller.set_device(port, Device::Nothing);
            }
        }
        controller.store(state)?;
        if !state.is_loading() {
            // Une touche ne doit plus rien écrire dans la mémoire de l'invité.
            controller.command = 0;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pci::msi::tests::Recorder;

    const CONTEXTS: u64 = 0x1000;
    const COMMANDS: u64 = 0x2000;
    const TABLE: u64 = 0x3000;
    const EVENTS: u64 = 0x4000;
    const INPUT: u64 = 0x5000;
    const OUTPUT: u64 = 0x6000;
    const CONTROL: u64 = 0x7000;
    const REPORTS: u64 = 0x8000;
    const DATA: u64 = 0x9000;

    /// Pilote réduit à l'essentiel.
    struct Driver {
        usb: Usb,
        keyboard: Keyboard,
        memory: GuestMemoryMmap,
        commands: u64,
        control: u64,
        events: u64,
    }

    impl Driver {
        fn new() -> Self {
            let memory = GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 1 << 20)]).unwrap();
            let recorder = Arc::new(Recorder::default());
            let mut usb = Usb::new(&memory, recorder);
            let (keyboard, _) = usb.attach_input();
            let mut this = Self {
                usb,
                keyboard,
                memory,
                commands: COMMANDS,
                control: CONTROL,
                events: EVENTS,
            };
            this.poke(CONTEXTS + 8, OUTPUT);
            this.poke(TABLE, EVENTS);
            this.poke(TABLE + 8, 64);
            this.write(0x58, COMMANDS | 1);
            this.write(0x70, CONTEXTS);
            this.write(INTERRUPTER + 8, 1);
            this.write(INTERRUPTER + 0x18, EVENTS);
            this.write(INTERRUPTER + 0x10, TABLE);
            this.write(0x40, COMMAND_RUN.into());
            this
        }

        fn poke(&self, addr: u64, value: u64) {
            self.memory.write_obj(value, GuestAddress(addr)).unwrap();
        }

        fn write(&mut self, register: u32, value: u64) {
            self.usb.bar_write(register.into(), &value.to_le_bytes());
        }

        fn doorbell(&mut self, slot: u32, endpoint: u32) {
            let register = DOORBELLS + slot * 4;
            self.usb.bar_write(register.into(), &endpoint.to_le_bytes());
        }

        fn put(&self, addr: &mut u64, parameter: u64, status: u32, control: u32) {
            self.poke(*addr, parameter);
            self.poke(*addr + 8, u64::from(control | 1) << 32 | u64::from(status));
            *addr += 16;
        }

        /// Événement suivant : paramètre, code, longueur et genre.
        fn event(&mut self) -> Option<(u64, u32, u32, u32)> {
            let mut ring = Ring {
                address: self.events,
                cycle: true,
            };
            let trb = ring.peek(&self.memory)?;
            self.events += 16;
            let (code, len) = (trb.status >> 24, trb.status & 0xFF_FFFF);
            Some((trb.parameter, code, len, trb.kind()))
        }

        fn command(&mut self, parameter: u64, control: u32) -> u32 {
            let mut at = self.commands;
            let address = at;
            self.put(&mut at, parameter, 0, control);
            self.commands = at;
            self.doorbell(0, 0);
            let (parameter, code, _, kind) = self.event().unwrap();
            assert_eq!((parameter, kind), (address, TRB_COMMAND_EVENT));
            code
        }
    }

    #[test]
    fn a_driver_can_use_the_keyboard() {
        let mut driver = Driver::new();
        for port in [1u64, 2] {
            let event = (port << 24, SUCCESS, 0, TRB_PORT_EVENT);
            assert_eq!(driver.event(), Some(event));
        }
        driver.write(PORTS, PORT_RESET.into());
        assert_eq!(driver.event().unwrap().3, TRB_PORT_EVENT);

        assert_eq!(driver.command(0, TRB_ENABLE_SLOT << 10), SUCCESS);
        driver.poke(INPUT, 0b11 << 32);
        driver.poke(INPUT + 0x20, 1 << 16 << 32 | 1 << 27);
        driver.poke(INPUT + 0x48, CONTROL | 1);
        let address = TRB_ADDRESS_DEVICE << 10 | 1 << 24;
        assert_eq!(driver.command(INPUT, address), SUCCESS);

        // Descripteur de 18 octets demandé sur 64, avec un bloc Event Data.
        let mut at = driver.control;
        driver.put(&mut at, 0x0040_0000_0100_0680, 8, TRB_SETUP << 10);
        let data = TRB_DATA << 10 | TRB_INPUT | TRB_CHAIN;
        driver.put(&mut at, DATA, 64, data);
        let event = TRB_EVENT_DATA << 10 | TRB_ON_COMPLETION;
        driver.put(&mut at, 0xABCD, 0, event);
        let status = TRB_STATUS << 10 | TRB_ON_COMPLETION;
        driver.put(&mut at, 0, 0, status);
        driver.doorbell(1, 1);
        let kind = TRB_TRANSFER_EVENT;
        assert_eq!(driver.event(), Some((0xABCD, SHORT_PACKET, 18, kind)));
        assert_eq!(driver.event(), Some((at - 16, SUCCESS, 0, kind)));
        let descriptor: u16 = driver.memory.read_obj(GuestAddress(DATA)).unwrap();
        assert_eq!(descriptor, 0x0112);

        // Requête refusée : le canal s'arrête jusqu'à sa remise en route.
        let refused = at + 16;
        driver.put(&mut at, 0x0040_0000_FF00_0680, 8, TRB_SETUP << 10);
        driver.put(&mut at, DATA, 64, TRB_DATA << 10 | TRB_INPUT);
        driver.doorbell(1, 1);
        assert_eq!(driver.event(), Some((refused, STALLED, 0, kind)));
        let target = 1 << 16 | 1 << 24;
        let stop = TRB_STOP_ENDPOINT << 10 | target;
        assert_eq!(driver.command(0, stop), CONTEXT_STATE_ERROR);
        let reset = TRB_RESET_ENDPOINT << 10 | target;
        assert_eq!(driver.command(0, reset), SUCCESS);

        // Canal d'interruption : rien avant une touche.
        driver.poke(INPUT, 1 << INTERRUPT_ENDPOINT << 32);
        driver.poke(INPUT + 0x20 * 4 + 8, REPORTS | 1);
        let configure = TRB_CONFIGURE_ENDPOINT << 10 | 1 << 24;
        assert_eq!(driver.command(INPUT, configure), SUCCESS);
        driver.keyboard.send(30, true);
        let mut at = REPORTS;
        let normal = TRB_NORMAL << 10 | TRB_ON_COMPLETION;
        driver.put(&mut at, DATA, 8, normal);
        driver.doorbell(1, INTERRUPT_ENDPOINT as u32);
        assert_eq!(driver.event(), None);
        driver.keyboard.send(30, true);
        assert_eq!(driver.event(), Some((REPORTS, SUCCESS, 0, kind)));
        let report: [u8; 8] = driver.memory.read_obj(GuestAddress(DATA)).unwrap();
        assert_eq!(report, [0, 0, 4, 0, 0, 0, 0, 0]);
    }

    /// Parle à une clé comme un pilote : canaux 4 (vers elle) et 3 (retour).
    struct Stick {
        driver: Driver,
        out: u64,
        back: u64,
        tag: u32,
    }

    impl Stick {
        const COMMAND: u64 = 0xA000;
        const OUT: u64 = 0xB000;
        const BACK: u64 = 0xC000;

        fn new(disk: UsbDisk) -> (Self, UsbPorts) {
            let mut driver = Driver::new();
            while driver.event().is_some() {}
            let ports = driver.usb.ports();
            assert!(!ports.is_used());
            assert_eq!(ports.plug(disk).unwrap(), 2);
            assert!(ports.is_used());
            assert_eq!(driver.event().unwrap().0, 3 << 24);
            let status = driver.usb.controller.lock().unwrap().read(PORTS + 32);
            assert_eq!(status & (0xF << 10 | 1), PORT_HIGH_SPEED | PORT_CONNECTED);
            driver.write(PORTS + 32, PORT_RESET.into());
            driver.event().unwrap();
            assert_eq!(driver.command(0, TRB_ENABLE_SLOT << 10), SUCCESS);
            driver.poke(INPUT, 0b11 << 32);
            driver.poke(INPUT + 0x20, 3 << 16 << 32 | 1 << 27);
            driver.poke(INPUT + 0x48, CONTROL | 1);
            let address = TRB_ADDRESS_DEVICE << 10 | 1 << 24;
            assert_eq!(driver.command(INPUT, address), SUCCESS);
            driver.poke(INPUT, 0b11 << BULK_IN << 32);
            driver.poke(INPUT + 0x20 * 4 + 8, Self::BACK | 1);
            driver.poke(INPUT + 0x20 * 5 + 8, Self::OUT | 1);
            let configure = TRB_CONFIGURE_ENDPOINT << 10 | 1 << 24;
            assert_eq!(driver.command(INPUT, configure), SUCCESS);
            let this = Self {
                driver,
                out: Self::OUT,
                back: Self::BACK,
                tag: 0,
            };
            (this, ports)
        }

        /// Le travail du disque se fait dans un autre thread.
        fn event(&mut self) -> (u64, u32, u32, u32) {
            let started = std::time::Instant::now();
            loop {
                let controller = self.driver.usb.controller.clone();
                let _still = controller.lock().unwrap();
                if let Some(event) = self.driver.event() {
                    return event;
                }
                assert!(started.elapsed().as_secs() < 10, "aucune réponse");
                drop(_still);
                std::thread::yield_now();
            }
        }

        fn give(&mut self, len: u32, at: u64) {
            let normal = TRB_NORMAL << 10 | TRB_ON_COMPLETION;
            let mut out = self.out;
            self.driver.put(&mut out, at, len, normal);
            self.out = out;
            self.driver.doorbell(1, BULK_OUT as u32);
        }

        fn take(&mut self, len: u32, at: u64) -> (u32, u32) {
            let normal = TRB_NORMAL << 10 | TRB_ON_COMPLETION | TRB_ON_SHORT;
            let mut back = self.back;
            self.driver.put(&mut back, at, len, normal);
            self.back = back;
            self.driver.doorbell(1, BULK_IN as u32);
            let (_, code, left, _) = self.event();
            (code, len - left)
        }

        /// Envoie une commande SCSI, ses données, puis rend son état et son reste.
        fn run(&mut self, block: &[u8], len: u32, write: bool) -> (u8, u32) {
            self.tag += 1;
            let mut command = [0; 31];
            command[..4].copy_from_slice(b"USBC");
            command[4..8].copy_from_slice(&self.tag.to_le_bytes());
            command[8..12].copy_from_slice(&len.to_le_bytes());
            command[12] = u8::from(!write) << 7;
            command[14] = block.len() as u8;
            command[15..15 + block.len()].copy_from_slice(block);
            let place = GuestAddress(Self::COMMAND);
            self.driver.memory.write_slice(&command, place).unwrap();
            self.give(31, Self::COMMAND);
            assert_eq!(self.event().1, SUCCESS);
            if len > 0 && write {
                self.give(len, DATA);
                assert_eq!(self.event().1, SUCCESS);
            } else if len > 0 {
                assert_eq!(self.take(len, DATA), (SUCCESS, len));
            }
            assert_eq!(self.take(64, Self::COMMAND), (SHORT_PACKET, 13));
            let mut status = [0; 13];
            self.driver.memory.read_slice(&mut status, place).unwrap();
            assert_eq!(status[..4], *b"USBS");
            assert_eq!(status[4..8], self.tag.to_le_bytes());
            let residue = [status[8], status[9], status[10], status[11]];
            (status[12], u32::from_le_bytes(residue))
        }

        fn data<const N: usize>(&self) -> [u8; N] {
            let mut data = [0; N];
            let place = GuestAddress(DATA);
            self.driver.memory.read_slice(&mut data, place).unwrap();
            data
        }
    }

    #[test]
    fn a_stick_is_read_written_and_given_back() {
        let path = std::env::temp_dir().join(format!("kernos-cle-{}", std::process::id()));
        let mut content = vec![0; 64 * 512];
        content[512..516].copy_from_slice(b"un  ");
        std::fs::write(&path, &content).unwrap();
        let (tx, released) = std::sync::mpsc::channel();
        let disk = |read_only| {
            let tx = tx.clone();
            UsbDisk {
                file: std::fs::File::options()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .unwrap(),
                size: content.len() as u64,
                sector: 512,
                read_only,
                name: "Clé d'essai".into(),
                on_release: Box::new(move |_| tx.send(()).unwrap()),
            }
        };
        let (mut stick, ports) = Stick::new(disk(false));
        // Une réponse plus courte que demandée est complétée.
        assert_eq!(stick.run(&[0x12, 0, 0, 0, 64, 0], 64, false), (0, 28));
        assert_eq!(stick.data::<16>()[8..14], *b"Kernos");
        assert_eq!(
            stick.run(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, false),
            (0, 0)
        );
        assert_eq!(stick.data(), [0, 0, 0, 63, 0, 0, 2, 0]);
        let read = [0x28, 0, 0, 0, 0, 1, 0, 0, 2, 0];
        assert_eq!(stick.run(&read, 1024, false), (0, 0));
        assert_eq!(stick.data::<4>(), *b"un  ");
        let text = GuestAddress(DATA);
        stick.driver.memory.write_slice(b"deux", text).unwrap();
        let write = [0x2A, 0, 0, 0, 0, 5, 0, 0, 1, 0];
        assert_eq!(stick.run(&write, 512, true), (0, 0));
        assert_eq!(
            stick.run(&[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, true),
            (0, 0)
        );
        assert_eq!(std::fs::read(&path).unwrap()[5 * 512..][..4], *b"deux");

        // Au-delà de la fin : refusé, avec sa raison.
        let beyond = [0x28, 0, 0, 0, 0, 63, 0, 0, 2, 0];
        assert_eq!(stick.run(&beyond, 1024, false), (1, 1024));
        assert_eq!(stick.run(&[3, 0, 0, 0, 18, 0], 18, false), (0, 0));
        let sense = stick.data::<18>();
        assert_eq!((sense[2], sense[12]), (5, 0x21));
        // Sens contraire à la commande, puis commande inconnue.
        assert_eq!(stick.run(&write, 512, false).0, 2);
        assert_eq!(stick.run(&[0xFF; 6], 0, false).0, 1);

        // Une commande illisible bloque les canaux.
        stick.give(31, DATA);
        assert_eq!(stick.event().1, STALLED);

        assert_eq!(released.try_recv().ok(), None);
        ports.unplug(2);
        released.recv().unwrap();
        assert!(!ports.is_used());

        let (mut stick, _ports) = Stick::new(disk(true));
        assert_eq!(stick.run(&write, 512, true).0, 1);
        assert_eq!(stick.run(&[3, 0, 0, 0, 18, 0], 18, false), (0, 0));
        assert_eq!(stick.data::<18>()[12], 0x27);
        drop((stick, _ports));
        released.recv().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn absurd_addresses_are_refused() {
        let mut driver = Driver::new();
        while driver.event().is_some() {}
        assert_eq!(driver.command(0, TRB_ENABLE_SLOT << 10), SUCCESS);
        let slot = 1 << 24;
        for kind in [
            TRB_ADDRESS_DEVICE,
            TRB_CONFIGURE_ENDPOINT,
            TRB_EVALUATE_CONTEXT,
        ] {
            let code = driver.command(!0xF, kind << 10 | slot);
            assert_eq!(code, PARAMETER_ERROR);
        }
    }

    #[test]
    fn events_wait_for_room_in_the_ring() {
        let mut driver = Driver::new();
        for _ in 0..100 {
            driver.write(PORTS, PORT_RESET.into());
        }
        let count = |driver: &mut Driver| std::iter::from_fn(|| driver.event()).count();
        assert_eq!(count(&mut driver), 63);
        assert_eq!(driver.usb.controller.lock().unwrap().waiting.len(), 39);
        let read = driver.events;
        driver.write(INTERRUPTER + 0x18, read);
        assert_eq!(driver.usb.controller.lock().unwrap().waiting.len(), 0);
    }
}
