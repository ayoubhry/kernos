//! Contrôleur SATA (AHCI 1.3) : le seul disque dont Windows ait le pilote sans
//! rien installer, et le seul moyen d'offrir un lecteur de DVD.
//!
//! Chaque port traite ses commandes dans son propre thread, une à la fois : les
//! files NCQ ne sont pas annoncées.

mod ata;
mod atapi;

use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};
use vmm_hypervisor::InterruptController;

use self::ata::Disk;
use self::atapi::Dvd;
use crate::DiskImage;
use crate::pci::{Msi, PciConfig, PciDevice};
use crate::state::{self, Archive, Handover, Stored, stored};

/// Contrôleur ICH9 d'Intel, reconnu partout.
const VENDOR: u16 = 0x8086;
const DEVICE: u16 = 0x2922;
const CLASS: u32 = 0x01_0601;
/// Les registres AHCI sont toujours derrière le BAR 5.
const BAR: usize = 5;

const CAPABILITIES: u32 = 0x00;
const GLOBAL_CONTROL: u32 = 0x04;
const INTERRUPT_STATUS: u32 = 0x08;
const PORTS_IMPLEMENTED: u32 = 0x0C;
const VERSION: u32 = 0x10;
const PORTS: u32 = 0x100;
const PORT_LEN: u32 = 0x80;

/// 64 bits, mode AHCI seul, 6 Gbit/s, 32 commandes par port.
const CAPABILITY_BITS: u32 = 1 << 31 | 1 << 18 | 3 << 20 | 31 << 8;
const CONTROL_RESET: u32 = 1;
const CONTROL_INTERRUPTS: u32 = 1 << 1;
const CONTROL_AHCI: u32 = 1 << 31;

const COMMAND_START: u32 = 1;
const COMMAND_CLEAR_BUSY: u32 = 1 << 3;
const COMMAND_RECEIVE: u32 = 1 << 4;
const COMMAND_RECEIVE_RUNNING: u32 = 1 << 14;
const COMMAND_RUNNING: u32 = 1 << 15;
/// Démarrage, alimentation, réception, ATAPI, voyant et état du lien.
const COMMAND_WRITABLE: u32 = 0xF300_0017;

const PORT_DEVICE_TO_HOST: u32 = 1;
const PORT_PIO_SETUP: u32 = 1 << 1;
const PORT_CONNECT: u32 = 1 << 6;
const PORT_TASK_ERROR: u32 = 1 << 30;

const STATUS_ERROR: u8 = 1;
const STATUS_READY: u8 = 0x50;
const STATUS_BUSY: u8 = 0x80;
const ERROR_ABORTED: u8 = 4;
/// Échange du lien signalé dans `SERR`.
const LINK_EXCHANGED: u32 = 1 << 26;
/// Périphérique présent, lien actif à 6 Gbit/s.
const LINK_UP: u32 = 0x133;

/// Un disque ou un lecteur branché sur un port.
pub enum SataDrive {
    Disk(DiskImage),
    Dvd(DiskImage),
}

/// Ce qu'un périphérique répond à une commande.
pub struct Reply {
    status: u8,
    error: u8,
    transferred: u32,
}

impl Reply {
    fn ok(transferred: u32) -> Self {
        Self {
            status: STATUS_READY,
            error: 0,
            transferred,
        }
    }

    fn failed(error: u8) -> Self {
        Self {
            status: STATUS_READY & !0x10 | STATUS_ERROR,
            error,
            transferred: 0,
        }
    }
}

/// Partie propre à un disque ou à un lecteur.
trait Drive: Send {
    /// Signature qui dit au système de quel genre de périphérique il s'agit.
    fn signature(&self) -> u32;
    fn execute(&mut self, command: &Command, buffer: &mut Transfer) -> Reply;
    fn store(&mut self, state: &mut Archive) -> state::Result;
}

enum Event {
    /// Une commande peut être prête.
    Wake,
    Store(Handover),
}

/// Commande reçue de l'invité.
struct Command {
    code: u8,
    lba: u64,
    count: u16,
    device: u8,
    /// Commande SCSI, pour un lecteur.
    packet: [u8; 16],
}

/// Zones de RAM invité à lire ou à remplir, dans l'ordre.
struct Transfer<'a> {
    memory: &'a GuestMemoryMmap,
    segments: Vec<(GuestAddress, u32)>,
    scratch: &'a mut Vec<u8>,
}

/// Taille des transferts entre un fichier et la RAM invité.
const PIECE_LEN: u32 = 256 * 1024;

impl Transfer<'_> {
    fn capacity(&self) -> u64 {
        self.segments.iter().map(|&(_, len)| u64::from(len)).sum()
    }

    /// Morceaux couvrant les `len` premiers octets, et leur position.
    fn pieces(&self, len: u32) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut done = 0;
        for &(addr, segment) in &self.segments {
            let segment = segment.min(len - done);
            for offset in (0..segment).step_by(PIECE_LEN as usize) {
                let part = (segment - offset).min(PIECE_LEN);
                // Une adresse qui déborde sera refusée par la RAM invité.
                let addr = GuestAddress(addr.0.wrapping_add(offset.into()));
                pieces.push((addr, part, done + offset));
            }
            done += segment;
        }
        pieces
    }

    /// Lit `len` octets du disque vers l'invité.
    fn read_disk(&mut self, disk: &mut DiskImage, offset: u64, len: u32) -> io::Result<()> {
        self.check(disk, offset, len)?;
        let pieces = self.pieces(len);
        for batch in batches(&pieces) {
            let (start, batch_len) = extent(batch);
            let data = scratch(self.scratch, batch_len);
            disk.read_at(offset + u64::from(start), data)?;
            for &(addr, part, position) in batch {
                let part = &data[(position - start) as usize..][..part as usize];
                self.memory
                    .write_slice(part, addr)
                    .map_err(io::Error::other)?;
            }
        }
        Ok(())
    }

    /// Écrit `len` octets de l'invité sur le disque.
    fn write_disk(&mut self, disk: &mut DiskImage, offset: u64, len: u32) -> io::Result<()> {
        self.check(disk, offset, len)?;
        let pieces = self.pieces(len);
        for batch in batches(&pieces) {
            let (start, batch_len) = extent(batch);
            let data = scratch(self.scratch, batch_len);
            for &(addr, part, position) in batch {
                let part = &mut data[(position - start) as usize..][..part as usize];
                self.memory
                    .read_slice(part, addr)
                    .map_err(io::Error::other)?;
            }
            disk.write_at(offset + u64::from(start), data)?;
        }
        Ok(())
    }

    fn check(&self, disk: &DiskImage, offset: u64, len: u32) -> io::Result<()> {
        let end = offset.checked_add(len.into());
        let fits = end.is_some_and(|end| end <= disk.sectors() * 512);
        if fits && u64::from(len) <= self.capacity() {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }

    /// Remplit l'invité avec `data`, coupé s'il manque de place.
    fn fill(&mut self, data: &[u8]) -> io::Result<u32> {
        let len = u64::min(data.len() as u64, self.capacity()) as u32;
        for (addr, part, position) in self.pieces(len) {
            let part = &data[position as usize..][..part as usize];
            self.memory
                .write_slice(part, addr)
                .map_err(io::Error::other)?;
        }
        Ok(len)
    }
}

/// Adresse chez l'invité, longueur, et position dans le transfert.
type Piece = (GuestAddress, u32, u32);

/// Regroupe des morceaux qui se suivent sur le disque, pour un seul accès au fichier :
/// la mémoire d'un invité est souvent éparpillée page par page.
fn batches(pieces: &[Piece]) -> impl Iterator<Item = &[Piece]> {
    let mut rest = pieces;
    std::iter::from_fn(move || {
        let &(_, _, start) = rest.first()?;
        let fits = |&(_, part, position): &Piece| position + part - start <= PIECE_LEN;
        // Un morceau seul tient toujours.
        let count = rest.iter().take_while(|piece| fits(piece)).count().max(1);
        let (batch, others) = rest.split_at(count);
        rest = others;
        Some(batch)
    })
}

/// Position et longueur d'un groupe, qui n'est jamais vide.
fn extent(batch: &[Piece]) -> (u32, u32) {
    let (_, _, start) = batch[0];
    (start, batch.iter().map(|&(_, part, _)| part).sum())
}

fn scratch(buffer: &mut Vec<u8>, len: u32) -> &mut [u8] {
    buffer.resize(buffer.len().max(len as usize), 0);
    &mut buffer[..len as usize]
}

struct Port {
    signature: u32,
    command_list: u64,
    received: u64,
    interrupts: u32,
    interrupt_mask: u32,
    command: u32,
    status: u8,
    error: u8,
    link_control: u32,
    link_error: u32,
    issued: u32,
    slot: u32,
    /// Une commande est en cours dans le thread du port.
    busy: bool,
    /// Après une erreur, rien n'avance avant un arrêt du port par le pilote.
    halted: bool,
    /// Change à chaque arrêt : le résultat d'une commande abandonnée est perdu.
    epoch: u32,
}

// Sans `busy` : une commande en cours s'est terminée avant.
stored!(Port {
    signature,
    command_list,
    received,
    interrupts,
    interrupt_mask,
    command,
    status,
    error,
    link_control,
    link_error,
    issued,
    slot,
    halted,
    epoch,
});

impl Port {
    fn new(signature: u32) -> Self {
        Self {
            signature,
            command_list: 0,
            received: 0,
            interrupts: 0,
            interrupt_mask: 0,
            command: 0x6,
            status: STATUS_READY,
            error: 1,
            link_control: 0,
            link_error: 0,
            issued: 0,
            slot: 31,
            busy: false,
            halted: false,
            epoch: 0,
        }
    }

    /// Le périphérique vient de se présenter, après une remise à zéro du lien.
    fn connect(&mut self) {
        self.status = STATUS_READY;
        self.error = 1;
        self.link_error |= LINK_EXCHANGED;
        self.interrupts |= PORT_CONNECT;
    }

    fn read(&self, register: u32) -> u32 {
        match register {
            0x00 => self.command_list as u32,
            0x04 => (self.command_list >> 32) as u32,
            0x08 => self.received as u32,
            0x0C => (self.received >> 32) as u32,
            0x10 => self.interrupts,
            0x14 => self.interrupt_mask,
            0x18 => {
                let running = self.command & COMMAND_START != 0 || self.busy;
                let receiving = self.command & COMMAND_RECEIVE != 0;
                self.command
                    | self.slot << 8
                    | if running { COMMAND_RUNNING } else { 0 }
                    | if receiving {
                        COMMAND_RECEIVE_RUNNING
                    } else {
                        0
                    }
            }
            0x20 => {
                let busy = if self.busy { STATUS_BUSY } else { 0 };
                u32::from(self.error) << 8 | u32::from(self.status | busy)
            }
            0x24 => self.signature,
            0x28 => LINK_UP,
            0x2C => self.link_control,
            0x30 => self.link_error,
            0x38 => self.issued,
            _ => 0,
        }
    }

    fn write(&mut self, register: u32, value: u32) {
        match register {
            0x00 => set_low(&mut self.command_list, value & !0x3FF),
            0x04 => set_high(&mut self.command_list, value),
            0x08 => set_low(&mut self.received, value & !0xFF),
            0x0C => set_high(&mut self.received, value),
            0x10 => self.interrupts &= !value,
            0x14 => self.interrupt_mask = value,
            0x18 => {
                if value & COMMAND_CLEAR_BUSY != 0 {
                    self.status = STATUS_READY;
                }
                let was_started = self.command & COMMAND_START != 0;
                self.command = value & COMMAND_WRITABLE | 0x6;
                if was_started && value & COMMAND_START == 0 {
                    self.issued = 0;
                    self.halted = false;
                    self.slot = 31;
                    self.epoch = self.epoch.wrapping_add(1);
                }
            }
            0x2C => {
                const DETECTION: u32 = 0xF;
                const RESET_LINK: u32 = 1;
                let was_reset = self.link_control & DETECTION == RESET_LINK;
                self.link_control = value;
                if was_reset && value & DETECTION != RESET_LINK {
                    self.connect();
                }
            }
            0x30 => {
                self.link_error &= !value;
                if self.link_error & LINK_EXCHANGED == 0 {
                    self.interrupts &= !PORT_CONNECT;
                }
            }
            0x38 if self.command & COMMAND_START != 0 => self.issued |= value,
            _ => {}
        }
    }

    /// Prochaine commande, à tour de rôle comme l'exige la norme.
    fn next_slot(&self) -> Option<u32> {
        if self.command & COMMAND_START == 0 || self.halted {
            return None;
        }
        (1..=32)
            .map(|step| (self.slot + step) % 32)
            .find(|slot| self.issued & 1 << slot != 0)
    }
}

fn set_low(register: &mut u64, value: u32) {
    *register = *register & !0xFFFF_FFFF | u64::from(value);
}

fn set_high(register: &mut u64, value: u32) {
    *register = *register & 0xFFFF_FFFF | u64::from(value) << 32;
}

struct State {
    control: u32,
    interrupts: u32,
    ports: Vec<Port>,
}

impl State {
    /// Reporte les événements des ports ; vrai s'il faut prévenir l'invité.
    fn must_interrupt(&mut self) -> bool {
        for (i, port) in self.ports.iter().enumerate() {
            if port.interrupts & port.interrupt_mask != 0 {
                self.interrupts |= 1 << i;
            }
        }
        self.interrupts != 0 && self.control & CONTROL_INTERRUPTS != 0
    }
}

pub struct Sata {
    pci: PciConfig,
    msi: Arc<Msi>,
    state: Arc<Mutex<State>>,
    /// Un canal par port ; le fermer arrête son thread.
    wakers: Vec<Sender<Event>>,
    workers: Vec<JoinHandle<()>>,
}

impl Sata {
    pub const BAR_SIZE: u32 = 0x1000;
    pub const MAX_DRIVES: usize = 6;

    /// Le firmware essaie les périphériques dans l'ordre des ports.
    pub fn new(
        drives: Vec<SataDrive>,
        memory: &GuestMemoryMmap,
        controller: Arc<dyn InterruptController>,
    ) -> io::Result<Self> {
        assert!(drives.len() <= Self::MAX_DRIVES);
        let drives: Vec<Box<dyn Drive>> = drives
            .into_iter()
            .enumerate()
            .map(|(i, drive)| match drive {
                SataDrive::Disk(image) => Box::new(Disk::new(image, i)) as Box<dyn Drive>,
                SataDrive::Dvd(image) => Box::new(Dvd::new(image)),
            })
            .collect();
        let mut pci = PciConfig::new(VENDOR, DEVICE, CLASS);
        pci.set_revision(2);
        pci.set_bar(BAR, Self::BAR_SIZE);
        let msi = Arc::new(Msi::new(&mut pci, controller));
        let state = Arc::new(Mutex::new(State {
            control: CONTROL_AHCI,
            interrupts: 0,
            ports: drives.iter().map(|d| Port::new(d.signature())).collect(),
        }));
        let mut this = Self {
            pci,
            msi: msi.clone(),
            state: state.clone(),
            wakers: Vec::new(),
            workers: Vec::new(),
        };
        for (index, drive) in drives.into_iter().enumerate() {
            let (waker, requests) = channel();
            let worker = Worker {
                index,
                drive,
                memory: memory.clone(),
                state: state.clone(),
                msi: msi.clone(),
                scratch: Vec::new(),
            };
            let builder = thread::Builder::new().name("sata".into());
            this.workers
                .push(builder.spawn(move || worker.run(&requests))?);
            this.wakers.push(waker);
        }
        Ok(this)
    }

    fn read(&self, register: u32) -> u32 {
        let state = self.state.lock().unwrap();
        let count = state.ports.len() as u32;
        match register {
            CAPABILITIES => CAPABILITY_BITS | count.saturating_sub(1),
            GLOBAL_CONTROL => state.control,
            INTERRUPT_STATUS => state.interrupts,
            PORTS_IMPLEMENTED => (1 << count) - 1,
            VERSION => 0x0001_0300,
            PORTS.. => {
                let port = state.ports.get(((register - PORTS) / PORT_LEN) as usize);
                port.map_or(0, |port| port.read(register % PORT_LEN))
            }
            _ => 0,
        }
    }

    fn write(&self, register: u32, value: u32) {
        let mut state = self.state.lock().unwrap();
        match register {
            GLOBAL_CONTROL if value & CONTROL_RESET != 0 => {
                state.control = CONTROL_AHCI;
                state.interrupts = 0;
                for port in &mut state.ports {
                    let epoch = port.epoch.wrapping_add(1);
                    let busy = port.busy;
                    *port = Port::new(port.signature);
                    (port.epoch, port.busy) = (epoch, busy);
                }
            }
            GLOBAL_CONTROL => state.control = CONTROL_AHCI | value & CONTROL_INTERRUPTS,
            INTERRUPT_STATUS => state.interrupts &= !value,
            PORTS.. => {
                let index = ((register - PORTS) / PORT_LEN) as usize;
                if let Some(port) = state.ports.get_mut(index) {
                    port.write(register % PORT_LEN, value);
                    if port.next_slot().is_some() {
                        // Échoue si le thread a disparu : l'invité verra ses
                        // requêtes expirer, comme avec un disque en panne.
                        let _ = self.wakers[index].send(Event::Wake);
                    }
                }
            }
            _ => {}
        }
        // Un message MSI est nécessaire dès qu'il reste un événement.
        if state.must_interrupt() {
            self.msi.trigger();
        }
    }
}

impl PciDevice for Sata {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.pci
    }

    fn config_written(&mut self) {
        self.msi.update(&self.pci);
    }

    fn bar_read(&mut self, offset: u64, data: &mut [u8]) {
        for (i, byte) in data.iter_mut().enumerate() {
            let at = offset as u32 + i as u32;
            *byte = self.read(at & !3).to_le_bytes()[at as usize % 4];
        }
    }

    fn bar_write(&mut self, offset: u64, data: &[u8]) {
        // Le pilote n'écrit que des registres entiers, un ou deux à la fois.
        for (i, word) in data.as_chunks::<4>().0.iter().enumerate() {
            self.write(offset as u32 + i as u32 * 4, u32::from_le_bytes(*word));
        }
    }

    fn store(&mut self, archive: &mut Archive) -> state::Result {
        archive.same(&self.wakers.len())?;
        for waker in &self.wakers {
            let send = |handover| waker.send(Event::Store(handover)).is_ok();
            Handover::through(archive, send)?;
        }
        let mut state = self.state.lock().unwrap();
        state.control.store(archive)?;
        state.interrupts.store(archive)?;
        state.ports.as_mut_slice().store(archive)?;
        for waker in &self.wakers {
            let _ = waker.send(Event::Wake);
        }
        Ok(())
    }
}

impl Drop for Sata {
    fn drop(&mut self) {
        self.wakers.clear();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

struct Worker {
    index: usize,
    drive: Box<dyn Drive>,
    memory: GuestMemoryMmap,
    state: Arc<Mutex<State>>,
    msi: Arc<Msi>,
    scratch: Vec<u8>,
}

impl Worker {
    fn run(mut self, requests: &Receiver<Event>) {
        while let Ok(event) = requests.recv() {
            match event {
                Event::Wake => while self.execute_next() {},
                Event::Store(handover) => {
                    if handover.complete(|state| self.drive.store(state)) {
                        return;
                    }
                }
            }
        }
    }

    /// Faux s'il n'y a plus rien à faire.
    fn execute_next(&mut self) -> bool {
        let (slot, command_list, received, epoch) = {
            let mut state = self.state.lock().unwrap();
            let port = &mut state.ports[self.index];
            let Some(slot) = port.next_slot() else {
                return false;
            };
            port.slot = slot;
            port.busy = true;
            (slot, port.command_list, port.received, port.epoch)
        };
        let header = command_list.wrapping_add(u64::from(slot) * 32);
        // Une commande illisible revient en erreur, sans arrêter la VM.
        let outcome = self
            .execute(header)
            .unwrap_or(Some(Reply::failed(ERROR_ABORTED)));

        let mut state = self.state.lock().unwrap();
        let port = &mut state.ports[self.index];
        port.busy = false;
        if port.epoch != epoch {
            return true;
        }
        if let Some(reply) = outcome {
            port.status = reply.status;
            port.error = reply.error;
            port.interrupts |= PORT_DEVICE_TO_HOST;
            if reply.transferred > 0 {
                port.interrupts |= PORT_PIO_SETUP;
            }
            if reply.status & STATUS_ERROR != 0 {
                port.interrupts |= PORT_TASK_ERROR;
                port.halted = true;
            } else {
                port.issued &= !(1 << slot);
            }
            // Les deux comptes rendus que le pilote peut attendre.
            let mut fis = [0; 20];
            fis[..4].copy_from_slice(&[0x5F, 0x40, reply.status, reply.error]);
            fis[15] = reply.status;
            let _ = self
                .memory
                .write_slice(&fis, GuestAddress(received.wrapping_add(0x20)));
            fis[0] = 0x34;
            fis[15] = 0;
            let _ = self
                .memory
                .write_slice(&fis, GuestAddress(received.wrapping_add(0x40)));
        } else {
            port.issued &= !(1 << slot);
        }
        if state.must_interrupt() {
            self.msi.trigger();
        }
        true
    }

    /// `None` si la commande n'attend pas de compte rendu.
    fn execute(&mut self, header: u64) -> Option<Option<Reply>> {
        const HOST_TO_DEVICE: u8 = 0x27;
        const IS_COMMAND: u8 = 1 << 7;
        const SOFT_RESET: u8 = 1 << 2;

        let options: u32 = self.memory.read_obj(GuestAddress(header)).ok()?;
        let table: u64 = self
            .memory
            .read_obj(GuestAddress(header.checked_add(8)?))
            .ok()?;
        let mut request = [0u8; 0x50];
        self.memory
            .read_slice(&mut request, GuestAddress(table))
            .ok()?;
        if request[0] != HOST_TO_DEVICE {
            return None;
        }
        if request[1] & IS_COMMAND == 0 {
            // Remise à zéro logicielle : le périphérique se présente à la fin.
            let done = request[15] & SOFT_RESET == 0;
            return Some(done.then_some(Reply {
                status: STATUS_READY,
                error: 1,
                transferred: 0,
            }));
        }
        let command = Command {
            code: request[2],
            lba: u64::from_le_bytes([
                request[4],
                request[5],
                request[6],
                request[8],
                request[9],
                request[10],
                0,
                0,
            ]),
            count: u16::from_le_bytes([request[12], request[13]]),
            device: request[7],
            packet: request[0x40..].try_into().expect("16 octets"),
        };
        let count = u64::from(options >> 16);
        let mut entries = vec![0; count as usize * 16];
        self.memory
            .read_slice(&mut entries, GuestAddress(table.checked_add(0x80)?))
            .ok()?;
        let segments = entries
            .as_chunks::<16>()
            .0
            .iter()
            .map(|entry| {
                let word = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| entry[at + i]));
                let addr = u64::from(word(4)) << 32 | u64::from(word(0));
                (GuestAddress(addr), (word(12) & 0x3F_FFFF) + 1)
            })
            .collect();
        let mut transfer = Transfer {
            memory: &self.memory,
            segments,
            scratch: &mut self.scratch,
        };
        let reply = self.drive.execute(&command, &mut transfer);
        self.memory
            .write_obj(reply.transferred, GuestAddress(header + 4))
            .ok()?;
        Some(Some(reply))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::disk::tests::TempDisk;
    use crate::pci::msi::tests::Recorder;

    const LIST: u64 = 0x1000;
    const RECEIVED: u64 = 0x2000;
    const TABLE: u64 = 0x3000;
    const DATA: u64 = 0x8000;

    struct Rig {
        sata: Sata,
        memory: GuestMemoryMmap,
    }

    impl Rig {
        fn new(drive: SataDrive) -> Self {
            let memory = GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 1 << 20)]).unwrap();
            let recorder = Arc::new(Recorder::default());
            let sata = Sata::new(vec![drive], &memory, recorder).unwrap();
            sata.write(PORTS, LIST as u32);
            sata.write(PORTS + 8, RECEIVED as u32);
            sata.write(PORTS + 0x18, COMMAND_START | COMMAND_RECEIVE);
            Self { sata, memory }
        }

        /// Exécute une commande dont les données sont coupées en deux.
        fn run(&self, fis: &[u8], packet: &[u8], len: u32) -> (u32, u32) {
            self.run_parts(fis, packet, &[(DATA, 6), (DATA + 6, len - 6)])
        }

        fn run_parts(&self, fis: &[u8], packet: &[u8], parts: &[(u64, u32)]) -> (u32, u32) {
            let write = |addr, bytes: &[u8]| {
                self.memory.write_slice(bytes, GuestAddress(addr)).unwrap();
            };
            write(LIST, &((parts.len() as u32) << 16 | 5).to_le_bytes());
            write(LIST + 8, &TABLE.to_le_bytes());
            let mut table = vec![0; 0x80 + parts.len() * 16];
            table[..fis.len()].copy_from_slice(fis);
            table[0x40..0x40 + packet.len()].copy_from_slice(packet);
            for (index, (addr, len)) in parts.iter().enumerate() {
                let at = 0x80 + index * 16;
                table[at..at + 8].copy_from_slice(&addr.to_le_bytes());
                table[at + 12..at + 16].copy_from_slice(&(len - 1u32).to_le_bytes());
            }
            write(TABLE, &table);
            self.sata.write(PORTS + 0x38, 1);
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.sata.read(PORTS + 0x10) & PORT_DEVICE_TO_HOST == 0 {
                assert!(Instant::now() < deadline, "commande sans réponse");
                thread::yield_now();
            }
            self.sata.write(PORTS + 0x10, !0);
            let done: u32 = self.memory.read_obj(GuestAddress(LIST + 4)).unwrap();
            (self.sata.read(PORTS + 0x20), done)
        }

        fn data(&self, len: usize) -> Vec<u8> {
            let mut data = vec![0; len];
            self.memory
                .read_slice(&mut data, GuestAddress(DATA))
                .unwrap();
            data
        }

        fn restart(&self) {
            self.sata.write(PORTS + 0x18, COMMAND_RECEIVE);
            self.sata
                .write(PORTS + 0x18, COMMAND_START | COMMAND_RECEIVE);
        }
    }

    fn ata(code: u8, lba: u32, count: u8) -> [u8; 16] {
        let [a, b, c, d] = lba.to_le_bytes();
        [
            0x27, 0x80, code, 0, a, b, c, 0x40, d, 0, 0, 0, count, 0, 0, 0,
        ]
    }

    #[test]
    fn scattered_pages_share_one_access() {
        let pages = |count: u32| -> Vec<Piece> {
            let page = |i: u32| (GuestAddress(u64::from(i) * 0x3000), 4096, i * 4096);
            (0..count).map(page).collect()
        };
        let extents = |pieces: &[Piece]| batches(pieces).map(extent).collect::<Vec<_>>();
        assert_eq!(extents(&[]), []);
        assert_eq!(extents(&pages(4)), [(0, 16384)]);
        assert_eq!(extents(&pages(65)), [(0, PIECE_LEN), (PIECE_LEN, 4096)]);
    }

    #[test]
    fn disk_keeps_what_the_guest_writes() {
        let disk = TempDisk::new("sata", 1 << 20);
        let rig = Rig::new(SataDrive::Disk(DiskImage::open(&disk.0, false).unwrap()));
        let pattern: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
        rig.memory
            .write_slice(&pattern, GuestAddress(DATA))
            .unwrap();
        assert_eq!(rig.run(&ata(0x35, 7, 2), &[], 1024), (0x50, 1024));
        rig.memory
            .write_slice(&[0; 1024], GuestAddress(DATA))
            .unwrap();
        assert_eq!(rig.run(&ata(0x25, 7, 2), &[], 1024), (0x50, 1024));
        assert_eq!(rig.data(1024), pattern);
        assert_eq!(rig.run(&ata(0xE7, 0, 0), &[], 512).0, 0x50);

        // Au-delà de la fin : erreur, puis plus rien avant un redémarrage.
        assert_eq!(rig.run(&ata(0x25, 2047, 2), &[], 1024).0, 0x1041);
        assert_eq!(rig.sata.read(PORTS + 0x38), 1);
        rig.restart();
        assert_eq!(rig.sata.read(PORTS + 0x38), 0);

        assert_eq!(rig.run(&ata(0xEC, 0, 0), &[], 512), (0x50, 512));
        let identity = rig.data(512);
        assert_eq!(identity[200..204], 2048u32.to_le_bytes());
    }

    #[test]
    fn scattered_memory_keeps_its_order() {
        let disk = TempDisk::new("sata-eparpille", 1 << 20);
        let rig = Rig::new(SataDrive::Disk(DiskImage::open(&disk.0, false).unwrap()));
        // 800 secteurs dans le désordre, avec un morceau plus grand que le tampon.
        let parts = [
            (0x9_0000, 4096),
            (0x1_0000, 300 << 10),
            (0x8000, 514),
            (0xA_0000, (96 << 10) - 514),
        ];
        let parts = &parts[..];
        let sectors = parts.iter().map(|part| part.1).sum::<u32>() / 512;
        let command = |code| {
            let mut fis = ata(code, 3, sectors as u8);
            fis[13] = (sectors >> 8) as u8;
            fis
        };
        let mut written = Vec::new();
        for &(addr, len) in parts {
            let bytes: Vec<u8> = (0..len).map(|i| ((i * 7 + len) % 251) as u8).collect();
            rig.memory.write_slice(&bytes, GuestAddress(addr)).unwrap();
            written.extend(bytes);
        }
        let done = (0x50, sectors * 512);
        assert_eq!(rig.run_parts(&command(0x35), &[], parts), done);
        for &(addr, len) in parts {
            let zeros = vec![0; len as usize];
            rig.memory.write_slice(&zeros, GuestAddress(addr)).unwrap();
        }
        assert_eq!(rig.run_parts(&command(0x25), &[], parts), done);
        let mut read = Vec::new();
        for &(addr, len) in parts {
            let mut bytes = vec![0; len as usize];
            rig.memory
                .read_slice(&mut bytes, GuestAddress(addr))
                .unwrap();
            read.extend(bytes);
        }
        assert!(read == written);
    }

    #[test]
    fn dvd_answers_scsi_commands() {
        let disk = TempDisk::new("dvd", 1 << 20);
        let mut image = DiskImage::open(&disk.0, false).unwrap();
        image.write_at(3 * 2048, &[0x5A; 2048]).unwrap();
        drop(image);
        let rig = Rig::new(SataDrive::Dvd(DiskImage::open(&disk.0, true).unwrap()));
        assert_eq!(rig.sata.read(PORTS + 0x24), 0xEB14_0101);

        let packet = ata(0xA0, 0, 0);
        let capacity = [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(rig.run(&packet, &capacity, 8), (0x50, 8));
        assert_eq!(rig.data(8), [0, 0, 1, 0xFF, 0, 0, 8, 0]);
        let read = [0x28, 0, 0, 0, 0, 3, 0, 0, 1, 0, 0, 0];
        assert_eq!(rig.run(&packet, &read, 2048), (0x50, 2048));
        assert_eq!(rig.data(2048), [0x5A; 2048]);

        // Commande inconnue : le détail se lit avec REQUEST SENSE.
        assert_eq!(rig.run(&packet, &[0xFF], 8).0, 0x5041);
        rig.restart();
        let sense = [0x03, 0, 0, 0, 18, 0];
        assert_eq!(rig.run(&packet, &sense, 18), (0x50, 18));
        let answer = rig.data(18);
        assert_eq!((answer[2], answer[12]), (5, 0x20));
    }
}
