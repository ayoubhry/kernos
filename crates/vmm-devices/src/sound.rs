//! Carte son Intel HD Audio, dont Linux et Windows ont le pilote.
//!
//! Elle n'a qu'une sortie, sans réglage de volume : l'invité règle alors le
//! sien par logiciel. Pas de micro.

mod codec;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};
use vmm_hypervisor::InterruptController;

use self::codec::Codec;
use crate::pci::{Msi, PciConfig, PciDevice};
use crate::state::{self, Archive, Clock, Stored, stored};
use crate::{IrqLine, Priority};

/// Format d'échantillons entiers signés de 16 bits, canaux entrelacés.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub rate: u32,
    pub channels: u16,
}

impl AudioFormat {
    pub fn frame_len(self) -> usize {
        usize::from(self.channels) * 2
    }
}

/// Là où va le son de la VM.
pub trait AudioOutput: Send + 'static {
    /// Durée de son conservée d'avance, qui absorbe les retards de l'hôte.
    const TARGET: Duration = Duration::from_millis(60);

    /// Ajoute du son à la suite ; le perd si rien ne peut le jouer.
    fn play(&mut self, format: AudioFormat, samples: &[u8]);
    /// Durée de son qui reste à jouer, ou `None` sans horloge à suivre.
    fn queued(&mut self) -> Option<Duration>;
    /// Plus rien ne joue depuis un moment.
    fn rest(&mut self) {}
}

const VENDOR: u16 = 0x8086;
/// Contrôleur ICH6, le premier du genre.
const DEVICE: u16 = 0x2668;
const CLASS: u32 = 0x04_0300;

const CAPABILITIES: u32 = 0x00;
const PAYLOAD: u32 = 0x04;
const GLOBAL_CONTROL: u32 = 0x08;
const WAKE: u32 = 0x0C;
const STREAM_PAYLOAD: u32 = 0x18;
const INTERRUPT_CONTROL: u32 = 0x20;
const INTERRUPT_STATUS: u32 = 0x24;
const WALL_CLOCK: u32 = 0x30;
/// Place de l'ICH6, puis celle de la norme.
const OLD_SYNC: u32 = 0x34;
const SYNC: u32 = 0x38;
const COMMAND_BASE: u32 = 0x40;
const COMMAND_POINTERS: u32 = 0x48;
const COMMAND_CONTROL: u32 = 0x4C;
const RESPONSE_BASE: u32 = 0x50;
const RESPONSE_POINTERS: u32 = 0x58;
const RESPONSE_CONTROL: u32 = 0x5C;
const IMMEDIATE_COMMAND: u32 = 0x60;
const IMMEDIATE_RESPONSE: u32 = 0x64;
const IMMEDIATE_STATUS: u32 = 0x68;
const POSITION_BASE: u32 = 0x70;
const STREAMS: u32 = 0x80;

const STREAM_COUNT: usize = 2;
const STREAM_STRIDE: u32 = 0x20;
/// Copies de l'horloge et des positions, dans une page à part.
const ALIASES: u32 = 0x2000;

const NOT_IN_RESET: u32 = 1;
/// Anneaux de 256 entrées, seule taille offerte.
const RING_SIZE: u32 = 0x42 << 16;
const RING_MASK: u16 = 0xFF;
const POINTER_RESET: u16 = 1 << 15;
const RUN: u32 = 1 << 1;
const RESPONSE_INTERRUPT: u32 = 1;
const GLOBAL_INTERRUPT: u32 = 1 << 31;
const CONTROLLER_INTERRUPT: u32 = 1 << 30;

const STREAM_RESET: u32 = 1;
/// Interruptions demandées, aux mêmes places que leurs états.
const STREAM_INTERRUPTS: u32 = 0b1_1100;
const BUFFER_DONE: u8 = 1 << 2;
const FIFO_READY: u8 = 1 << 5;

const WALL_CLOCK_HZ: u128 = 24_000_000;
/// Pas du thread. Windows prépare son tampon 10 ms à l'avance : une carte qui
/// avancerait par grands pas le lirait avant qu'il ne soit prêt.
const TICK: Duration = Duration::from_millis(2);
/// Rattrape un retard en douceur, pour la même raison.
const LONGEST_STEP: Duration = Duration::from_millis(3);
/// Au-delà, le PC était en veille : le son manqué est perdu.
const LONGEST_DELAY: Duration = Duration::from_millis(200);
/// Silence après lequel la sortie est rendue à l'hôte.
const LINGER: Duration = Duration::from_secs(3);

enum Event {
    Run,
    Stop,
}

/// Remplace les octets désignés par `mask`.
fn merge(register: &mut u32, value: u32, mask: u32) {
    *register = *register & !mask | value & mask;
}

fn merge_address(address: &mut u64, high: bool, value: u32, mask: u32) {
    let shift = if high { 32 } else { 0 };
    let mut half = (*address >> shift) as u32;
    merge(&mut half, value, mask);
    // Tout est aligné sur 128 octets.
    let half = if high { half } else { half & !0x7F };
    *address = *address & !(0xFFFF_FFFF << shift) | u64::from(half) << shift;
}

fn half(address: u64, high: bool) -> u32 {
    (if high { address >> 32 } else { address }) as u32
}

#[derive(Default)]
struct Stream {
    control: u32,
    status: u8,
    /// Position dans le tampon cyclique, en octets.
    position: u32,
    len: u32,
    last_entry: u16,
    format: u16,
    /// Liste des morceaux du tampon.
    list: u64,
    entry: u16,
    entry_position: u32,
    /// Trames que la carte aurait déjà dû jouer.
    due: f64,
}
stored!(Stream {
    control,
    status,
    position,
    len,
    last_entry,
    format,
    list,
    entry,
    entry_position,
    due,
});

/// Morceau de tampon : adresse sur 64 bits, longueur, options.
type Entry = [u32; 4];

impl Stream {
    fn is_running(&self) -> bool {
        self.control & RUN != 0
    }

    fn tag(&self) -> u8 {
        (self.control >> 20 & 0xF) as u8
    }

    fn read(&self, register: u32) -> u32 {
        match register {
            0x00 => {
                let ready = if self.is_running() { FIFO_READY } else { 0 };
                self.control | u32::from(self.status | ready) << 24
            }
            0x04 => self.position,
            0x08 => self.len,
            0x0C => self.last_entry.into(),
            0x10 => 0xFF | u32::from(self.format) << 16,
            0x18 => half(self.list, false),
            0x1C => half(self.list, true),
            _ => 0,
        }
    }

    fn write(&mut self, register: u32, value: u32, mask: u32) {
        match register {
            0x00 => {
                let cleared = (value & mask) >> 24;
                self.status &= !(cleared as u8);
                merge(&mut self.control, value, mask & 0x00FF_FFFF);
                if self.control & STREAM_RESET != 0 {
                    *self = Self {
                        control: STREAM_RESET,
                        ..Self::default()
                    };
                }
            }
            0x08 => merge(&mut self.len, value, mask),
            0x0C => {
                let mut last = self.last_entry.into();
                merge(&mut last, value, mask);
                self.last_entry = last as u16 & 0xFF;
            }
            0x10 => {
                let mut format = u32::from(self.format) << 16;
                merge(&mut format, value, mask);
                self.format = (format >> 16) as u16;
            }
            0x18 | 0x1C => merge_address(&mut self.list, register == 0x1C, value, mask),
            _ => {}
        }
    }

    fn rate(&self) -> u32 {
        let base = if self.format & 1 << 14 != 0 {
            44_100
        } else {
            48_000
        };
        let multiplier = u32::from(self.format >> 11 & 7) + 1;
        let divisor = u32::from(self.format >> 8 & 7) + 1;
        base * multiplier / divisor
    }

    fn channels(&self) -> u16 {
        (self.format & 0xF) + 1
    }

    fn frame_len(&self) -> u32 {
        let sample = match self.format >> 4 & 7 {
            0 => 1,
            1 => 2,
            _ => 4,
        };
        sample * u32::from(self.channels())
    }

    /// Format joué, si la carte a annoncé savoir le faire.
    fn audio_format(&self) -> Option<AudioFormat> {
        let is_16_bits = self.format >> 4 & 7 == 1;
        (is_16_bits && self.channels() <= 2).then(|| AudioFormat {
            rate: self.rate(),
            channels: self.channels(),
        })
    }

    /// Consomme ce que la carte aurait joué pendant `elapsed`, au plus vite.
    fn advance(&mut self, elapsed: f64, memory: &GuestMemoryMmap) -> Vec<u8> {
        const INTERRUPT: u32 = 1;
        let rate = f64::from(self.rate());
        self.due = (self.due + elapsed * rate).min(LONGEST_DELAY.as_secs_f64() * rate);
        let frames = self.due.min(LONGEST_STEP.as_secs_f64() * rate) as u32;
        let mut left = frames * self.frame_len();
        let mut samples = Vec::with_capacity(left as usize);
        // Une liste de morceaux vides ne doit pas retenir le thread.
        for _ in 0..1024 {
            if left == 0 || self.len == 0 {
                break;
            }
            let at = self.list.wrapping_add(u64::from(self.entry) * 16);
            let [low, high, len, options]: Entry =
                memory.read_obj(GuestAddress(at)).unwrap_or_default();
            let address = u64::from(high) << 32 | u64::from(low);
            let part = left
                .min(len.saturating_sub(self.entry_position))
                .min(self.len.saturating_sub(self.position));
            let start = samples.len();
            samples.resize(start + part as usize, 0);
            let address = address.wrapping_add(self.entry_position.into());
            // Une adresse invalide laisse du silence.
            let _ = memory.read_slice(&mut samples[start..], GuestAddress(address));
            left -= part;
            self.entry_position += part;
            self.position += part;
            if self.entry_position >= len {
                if options & INTERRUPT != 0 {
                    self.status |= BUFFER_DONE;
                }
                self.entry_position = 0;
                self.entry = if self.entry >= self.last_entry {
                    0
                } else {
                    self.entry + 1
                };
            }
            if self.position >= self.len {
                (self.position, self.entry, self.entry_position) = (0, 0, 0);
            }
        }
        self.due -= (samples.len() / self.frame_len() as usize) as f64;
        samples
    }
}

struct State {
    memory: GuestMemoryMmap,
    global_control: u32,
    /// Réveils permis, puis codecs qui viennent de se signaler.
    wake: u16,
    present: u16,
    interrupt_control: u32,
    clock: Clock,
    /// Flux retenus par l'invité pour partir ensemble.
    sync: u32,
    commands: u64,
    command_write: u16,
    command_read: u16,
    command_control: u32,
    responses: u64,
    response_write: u16,
    /// Réponses à attendre avant d'interrompre, et déjà reçues.
    response_batch: u16,
    response_count: u16,
    response_control: u32,
    response_status: u32,
    immediate: [u32; 3],
    /// Où recopier la position de chaque flux, si l'invité l'a demandé.
    positions: u64,
    has_positions: bool,
    streams: [Stream; STREAM_COUNT],
    codec: Codec,
}

stored!(State {
    global_control,
    wake,
    present,
    interrupt_control,
    clock,
    sync,
    commands,
    command_write,
    command_read,
    command_control,
    responses,
    response_write,
    response_batch,
    response_count,
    response_control,
    response_status,
    immediate,
    positions,
    has_positions,
    streams,
    codec,
});

impl State {
    fn new(memory: GuestMemoryMmap) -> Self {
        Self {
            memory,
            global_control: 0,
            wake: 0,
            present: 0,
            interrupt_control: 0,
            clock: Clock::default(),
            sync: 0,
            commands: 0,
            command_write: 0,
            command_read: 0,
            command_control: 0,
            responses: 0,
            response_write: 0,
            response_batch: 0,
            response_count: 0,
            response_control: 0,
            response_status: 0,
            immediate: [0; 3],
            positions: 0,
            has_positions: false,
            streams: Default::default(),
            codec: Codec::default(),
        }
    }

    fn reset(&mut self) {
        *self = Self::new(self.memory.clone());
    }

    fn interrupt_status(&self) -> u32 {
        let mut status = 0;
        for (i, stream) in self.streams.iter().enumerate() {
            let raised = u32::from(stream.status) & stream.control & STREAM_INTERRUPTS;
            status |= u32::from(raised != 0) << i;
        }
        let answered = self.response_control & self.response_status & RESPONSE_INTERRUPT != 0;
        if answered || self.present & self.wake != 0 {
            status |= CONTROLLER_INTERRUPT;
        }
        if status & self.interrupt_control != 0 {
            status |= GLOBAL_INTERRUPT;
        }
        status
    }

    fn wants_interrupt(&self) -> bool {
        self.interrupt_status() & self.interrupt_control & GLOBAL_INTERRUPT != 0
    }

    fn wall_clock(&self) -> u32 {
        (self.clock.elapsed().as_nanos() * WALL_CLOCK_HZ / 1_000_000_000) as u32
    }

    fn read(&self, register: u32) -> u32 {
        if let Some(offset) = register.checked_sub(STREAMS) {
            let stream = self.streams.get((offset / STREAM_STRIDE) as usize);
            return stream.map_or(0, |stream| stream.read(offset % STREAM_STRIDE));
        }
        match register {
            // Adresses sur 64 bits, aucune entrée, puis version 1.0.
            CAPABILITIES => 1 | (STREAM_COUNT as u32) << 12 | 1 << 24,
            PAYLOAD => 0x001D_003C,
            GLOBAL_CONTROL => self.global_control,
            WAKE => u32::from(self.wake) | u32::from(self.present) << 16,
            STREAM_PAYLOAD => 0x0018_0030,
            INTERRUPT_CONTROL => self.interrupt_control,
            INTERRUPT_STATUS => self.interrupt_status(),
            WALL_CLOCK => self.wall_clock(),
            OLD_SYNC | SYNC => self.sync,
            COMMAND_BASE => half(self.commands, false),
            0x44 => half(self.commands, true),
            COMMAND_POINTERS => u32::from(self.command_write) | u32::from(self.command_read) << 16,
            COMMAND_CONTROL => self.command_control | RING_SIZE,
            RESPONSE_BASE => half(self.responses, false),
            0x54 => half(self.responses, true),
            RESPONSE_POINTERS => {
                u32::from(self.response_write) | u32::from(self.response_batch) << 16
            }
            RESPONSE_CONTROL => self.response_control | self.response_status << 8 | RING_SIZE,
            IMMEDIATE_COMMAND => self.immediate[0],
            IMMEDIATE_RESPONSE => self.immediate[1],
            IMMEDIATE_STATUS => self.immediate[2],
            POSITION_BASE => half(self.positions, false) | u32::from(self.has_positions),
            0x74 => half(self.positions, true),
            _ => 0,
        }
    }

    fn write(&mut self, register: u32, value: u32, mask: u32) {
        if register == GLOBAL_CONTROL {
            let had_reset = self.global_control & NOT_IN_RESET == 0;
            merge(&mut self.global_control, value, mask & 0x103);
            if self.global_control & NOT_IN_RESET == 0 {
                self.reset();
            } else if had_reset {
                // Le seul codec, d'adresse 0, se signale.
                self.present = 1;
                self.clock = Clock::default();
            }
            return;
        }
        if self.global_control & NOT_IN_RESET == 0 {
            return;
        }
        if let Some(offset) = register.checked_sub(STREAMS) {
            if let Some(stream) = self.streams.get_mut((offset / STREAM_STRIDE) as usize) {
                stream.write(offset % STREAM_STRIDE, value, mask);
            }
            return;
        }
        let written = value & mask;
        match register {
            WAKE => {
                let mut wake = self.wake.into();
                merge(&mut wake, value, mask & 0xFFFF);
                self.wake = wake as u16;
                self.present &= !((written >> 16) as u16);
            }
            INTERRUPT_CONTROL => merge(&mut self.interrupt_control, value, mask),
            OLD_SYNC | SYNC => merge(&mut self.sync, value, mask),
            COMMAND_BASE | 0x44 => {
                merge_address(&mut self.commands, register == 0x44, value, mask);
            }
            COMMAND_POINTERS => {
                if mask & 0xFF != 0 {
                    self.command_write = value as u16 & RING_MASK;
                }
                if mask >> 16 != 0 {
                    // La demande de remise à zéro se relit jusqu'à son retrait.
                    self.command_read = (written >> 16) as u16 & POINTER_RESET;
                }
                self.run_commands();
            }
            COMMAND_CONTROL => {
                merge(&mut self.command_control, value, mask & 0b11);
                self.run_commands();
            }
            RESPONSE_BASE | 0x54 => {
                merge_address(&mut self.responses, register == 0x54, value, mask);
            }
            RESPONSE_POINTERS => {
                if written as u16 & POINTER_RESET != 0 {
                    self.response_write = 0;
                    self.response_count = 0;
                }
                if mask >> 16 != 0 {
                    self.response_batch = (value >> 16) as u16 & 0xFF;
                }
            }
            RESPONSE_CONTROL => {
                merge(&mut self.response_control, value, mask & 0b111);
                self.response_status &= !(written >> 8 & 0xFF);
            }
            IMMEDIATE_COMMAND => merge(&mut self.immediate[0], value, mask),
            IMMEDIATE_STATUS => {
                const BUSY: u32 = 1;
                const VALID: u32 = 1 << 1;
                self.immediate[2] &= !(written & VALID);
                if written & BUSY != 0 {
                    self.immediate[1] = self.codec.run(self.immediate[0]).unwrap_or(0);
                    self.immediate[2] = VALID;
                }
            }
            POSITION_BASE | 0x74 => {
                if register == POSITION_BASE && mask & 0xFF != 0 {
                    self.has_positions = value & 1 != 0;
                }
                merge_address(&mut self.positions, register == 0x74, value, mask);
            }
            _ => {}
        }
    }

    /// Transmet au codec les commandes en attente.
    fn run_commands(&mut self) {
        while self.command_control & RUN != 0 && self.command_read != self.command_write {
            if self.command_read & POINTER_RESET != 0 {
                return;
            }
            self.command_read = (self.command_read + 1) & RING_MASK;
            let at = self.commands + u64::from(self.command_read) * 4;
            let command = self.memory.read_obj(GuestAddress(at)).unwrap_or(0);
            let Some(response) = self.codec.run(command) else {
                continue;
            };
            if self.response_control & RUN == 0 {
                continue;
            }
            self.response_write = (self.response_write + 1) & RING_MASK;
            let at = self.responses + u64::from(self.response_write) * 8;
            // Mot de poids fort nul : réponse sollicitée du codec 0.
            let _ = self.memory.write_obj(u64::from(response), GuestAddress(at));
            self.response_count += 1;
            let is_last = self.command_read == self.command_write;
            if is_last || self.response_count >= self.response_batch.max(1) {
                self.response_count = 0;
                self.response_status |= RESPONSE_INTERRUPT;
            }
        }
    }

    /// Fait avancer les flux, et renvoie le son à jouer. `None` quand tous sont
    /// arrêtés.
    fn advance(&mut self, elapsed: f64) -> Option<Option<(AudioFormat, Vec<u8>)>> {
        let mut heard = None;
        let mut is_running = false;
        for (i, stream) in self.streams.iter_mut().enumerate() {
            if !stream.is_running() {
                continue;
            }
            is_running = true;
            if self.sync & 1 << i != 0 {
                continue;
            }
            let samples = stream.advance(elapsed, &self.memory);
            if self.codec.hears(stream.tag()) {
                heard = stream.audio_format().map(|format| (format, samples));
            }
            if self.has_positions {
                let at = GuestAddress(self.positions + i as u64 * 8);
                let _ = self.memory.write_obj(stream.position, at);
            }
        }
        is_running.then_some(heard)
    }
}

/// Interruption de la carte : MSI si le pilote l'a choisie, sinon la ligne PCI,
/// la seule que Windows accepte ici.
struct Interrupt {
    msi: Msi,
    line: IrqLine,
}

impl Interrupt {
    /// À appeler, sous le verrou de l'état, dès qu'il a pu changer.
    fn refresh(&self, state: &State) {
        let wanted = state.wants_interrupt();
        if self.msi.is_enabled() {
            self.line.set(false);
            if wanted {
                self.msi.trigger();
            }
        } else {
            self.line.set(wanted);
        }
    }
}

pub struct Sound {
    pci: PciConfig,
    interrupt: Arc<Interrupt>,
    state: Arc<Mutex<State>>,
    playing: Arc<AtomicBool>,
    events: Sender<Event>,
    worker: Option<JoinHandle<()>>,
}

impl Sound {
    pub const BAR_SIZE: u32 = 0x4000;

    pub fn new<O: AudioOutput>(
        output: O,
        memory: &GuestMemoryMmap,
        controller: Arc<dyn InterruptController>,
        line: IrqLine,
    ) -> io::Result<Self> {
        let mut pci = PciConfig::new(VENDOR, DEVICE, CLASS);
        pci.set_revision(1);
        pci.set_bar_size(Self::BAR_SIZE);
        pci.set_interrupt_pin();
        let msi = Msi::new(&mut pci, controller);
        let interrupt = Arc::new(Interrupt { msi, line });
        let state = Arc::new(Mutex::new(State::new(memory.clone())));
        let playing = Arc::<AtomicBool>::default();
        let (events, requests) = channel();
        let worker = Worker {
            output,
            interrupt: interrupt.clone(),
            state: state.clone(),
            playing: playing.clone(),
        };
        let builder = thread::Builder::new().name("sound".into());
        let worker = builder.spawn(move || worker.run(&requests))?;
        Ok(Self {
            pci,
            interrupt,
            state,
            playing,
            events,
            worker: Some(worker),
        })
    }

    /// Vrai tant que l'invité joue un son.
    pub fn playing(&self) -> Arc<AtomicBool> {
        self.playing.clone()
    }

    fn stop(&mut self) {
        let _ = self.events.send(Event::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    fn write(&self, register: u32, value: u32, mask: u32) {
        let mut state = self.state.lock().unwrap();
        let running = |state: &State| state.streams.each_ref().map(Stream::is_running);
        let before = running(&state);
        state.write(register, value, mask);
        if running(&state) != before {
            // Échoue si le thread a disparu : la carte semble alors muette.
            let _ = self.events.send(Event::Run);
        }
        self.interrupt.refresh(&state);
    }
}

impl PciDevice for Sound {
    fn config(&mut self) -> &mut PciConfig {
        &mut self.pci
    }

    fn config_written(&mut self) {
        self.interrupt.msi.update(&self.pci);
        self.interrupt.refresh(&self.state.lock().unwrap());
    }

    fn bar_read(&mut self, offset: u64, data: &mut [u8]) {
        let state = self.state.lock().unwrap();
        for (byte, at) in data.iter_mut().zip(offset as u32..) {
            // Seules l'horloge et les positions ont une copie.
            let register = at & !3;
            let register = match register.checked_sub(ALIASES) {
                Some(alias) if alias == WALL_CLOCK || alias >= STREAMS => alias,
                Some(_) => continue,
                None => register,
            };
            *byte = state.read(register).to_le_bytes()[at as usize % 4];
        }
    }

    fn bar_write(&mut self, offset: u64, data: &[u8]) {
        let mut offset = offset as u32;
        let mut data = data;
        while !data.is_empty() {
            let skipped = offset as usize % 4;
            let (part, rest) = data.split_at(data.len().min(4 - skipped));
            let (mut value, mut mask) = ([0; 4], [0; 4]);
            value[skipped..skipped + part.len()].copy_from_slice(part);
            mask[skipped..skipped + part.len()].fill(0xFF);
            self.write(
                offset & !3,
                u32::from_le_bytes(value),
                u32::from_le_bytes(mask),
            );
            offset += part.len() as u32;
            data = rest;
        }
    }

    fn store(&mut self, archive: &mut Archive) -> state::Result {
        if !archive.is_loading() {
            self.stop();
        }
        let mut state = self.state.lock().unwrap();
        state.store(archive)?;
        if archive.is_loading() {
            let _ = self.events.send(Event::Run);
            self.interrupt.refresh(&state);
        }
        Ok(())
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker<O> {
    output: O,
    interrupt: Arc<Interrupt>,
    state: Arc<Mutex<State>>,
    playing: Arc<AtomicBool>,
}

impl<O: AudioOutput> Worker<O> {
    fn run(mut self, events: &Receiver<Event>) {
        Priority::Highest.apply();
        let mut is_open = false;
        loop {
            let event = if is_open {
                events.recv_timeout(LINGER)
            } else {
                events.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match event {
                Ok(Event::Run) => {}
                Err(RecvTimeoutError::Timeout) => {
                    self.output.rest();
                    is_open = false;
                    continue;
                }
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            }
            is_open = true;
            self.playing.store(true, Ordering::Relaxed);
            let mut last = Instant::now();
            loop {
                // Plus précis que d'attendre un message pendant ce délai.
                thread::sleep(TICK);
                match events.try_recv() {
                    Ok(Event::Run) | Err(TryRecvError::Empty) => {}
                    Ok(Event::Stop) | Err(TryRecvError::Disconnected) => return,
                }
                let now = Instant::now();
                if !self.advance(now - last) {
                    break;
                }
                last = now;
            }
            self.playing.store(false, Ordering::Relaxed);
        }
    }

    /// Faux quand plus rien ne joue.
    fn advance(&mut self, elapsed: Duration) -> bool {
        let elapsed = elapsed.as_secs_f64() * self.speed();
        let heard = {
            let mut state = self.state.lock().unwrap();
            let heard = state.advance(elapsed);
            if heard.is_some() {
                self.interrupt.refresh(&state);
            }
            heard
        };
        if let Some(Some((format, samples))) = &heard {
            self.output.play(*format, samples);
        }
        heard.is_some()
    }

    /// L'horloge des haut-parleurs n'est jamais tout à fait celle du PC : la
    /// carte suit la première, à un demi pour cent près.
    fn speed(&mut self) -> f64 {
        let Some(queued) = self.output.queued() else {
            return 1.0;
        };
        let late = O::TARGET.as_secs_f64() - queued.as_secs_f64();
        1.0 + (late / 10.0).clamp(-0.005, 0.005)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IoApic;
    use crate::pci::msi::tests::Recorder;

    const COMMANDS: u64 = 0x1000;
    const RESPONSES: u64 = 0x2000;
    const LIST: u64 = 0x3000;
    const POSITIONS: u64 = 0x4000;
    const BUFFER: u64 = 0x1_0000;

    #[derive(Clone, Default)]
    struct Tape(Arc<Mutex<(Option<AudioFormat>, Vec<u8>)>>);

    impl AudioOutput for Tape {
        fn play(&mut self, format: AudioFormat, samples: &[u8]) {
            let mut tape = self.0.lock().unwrap();
            tape.0 = Some(format);
            tape.1.extend(samples);
        }

        fn queued(&mut self) -> Option<Duration> {
            None
        }
    }

    struct Bench {
        sound: Sound,
        memory: GuestMemoryMmap,
        tape: Tape,
        interrupts: Arc<Recorder>,
        ioapic: Arc<IoApic>,
    }

    fn setup() -> Bench {
        let memory = GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 1 << 20)]).unwrap();
        let interrupts = Arc::new(Recorder::default());
        let ioapic = Arc::new(IoApic::new(interrupts.clone()));
        let line = IrqLine {
            ioapic: ioapic.clone(),
            pin: 16,
        };
        let tape = Tape::default();
        let sound = Sound::new(tape.clone(), &memory, interrupts.clone(), line).unwrap();
        let mut bench = Bench {
            sound,
            memory,
            tape,
            interrupts,
            ioapic,
        };
        bench.write(GLOBAL_CONTROL, NOT_IN_RESET);
        bench
    }

    impl Bench {
        fn write(&mut self, register: u32, value: u32) {
            self.sound.bar_write(register.into(), &value.to_le_bytes());
        }

        fn read(&mut self, register: u32) -> u32 {
            let mut data = [0; 4];
            self.sound.bar_read(register.into(), &mut data);
            u32::from_le_bytes(data)
        }

        fn command(&mut self, command: u32) -> u32 {
            self.write(IMMEDIATE_COMMAND, command);
            self.write(IMMEDIATE_STATUS, 1);
            assert_eq!(self.read(IMMEDIATE_STATUS), 2);
            self.read(IMMEDIATE_RESPONSE)
        }
    }

    #[test]
    fn reset_announces_the_codec() {
        let mut bench = setup();
        assert_eq!(bench.read(WAKE) >> 16, 1);
        // Un état s'efface en y écrivant 1, ici par un accès de 16 bits.
        bench.sound.bar_write(0x0E, &1u16.to_le_bytes());
        assert_eq!(bench.read(WAKE) >> 16, 0);
        bench.write(INTERRUPT_CONTROL, 0xC000_0000);
        bench.write(GLOBAL_CONTROL, 0);
        assert_eq!(bench.read(GLOBAL_CONTROL), 0);
        bench.write(INTERRUPT_CONTROL, 0xC000_0000);
        bench.write(GLOBAL_CONTROL, 1);
        assert_eq!(bench.read(INTERRUPT_CONTROL), 0);
        assert_eq!(bench.read(WAKE) >> 16, 1);
    }

    #[test]
    fn commands_are_answered_in_order() {
        let mut bench = setup();
        // Identifiant du codec, puis nombre de nœuds ; le codec 1 n'existe pas.
        for (i, command) in [0x000F_0000, 0x100F_0000, 0x000F_0004_u32]
            .into_iter()
            .enumerate()
        {
            let at = GuestAddress(COMMANDS + (i as u64 + 1) * 4);
            bench.memory.write_obj(command, at).unwrap();
        }
        bench.write(COMMAND_BASE, COMMANDS as u32);
        bench.write(RESPONSE_BASE, RESPONSES as u32);
        bench.write(COMMAND_POINTERS, 0x8000_0000);
        assert_eq!(bench.read(COMMAND_POINTERS), 0x8000_0000);
        bench.write(COMMAND_POINTERS, 0);
        bench.write(RESPONSE_POINTERS, 0x00FF_8000);
        bench.write(RESPONSE_CONTROL, 0b11);
        bench.write(COMMAND_CONTROL, 0b10);
        assert_eq!(bench.read(RESPONSE_POINTERS) as u16, 0);
        bench.sound.bar_write(0x48, &3u16.to_le_bytes());

        assert_eq!(bench.read(COMMAND_POINTERS), 0x0003_0003);
        assert_eq!(bench.read(RESPONSE_POINTERS) as u16, 2);
        let answers: [u64; 2] = bench.memory.read_obj(GuestAddress(RESPONSES + 8)).unwrap();
        assert_eq!(answers, [0x1AF4_0012, 0x0001_0001]);
        assert_eq!(bench.read(INTERRUPT_STATUS), CONTROLLER_INTERRUPT);
        bench.write(INTERRUPT_CONTROL, GLOBAL_INTERRUPT | CONTROLLER_INTERRUPT);
        assert_eq!(
            bench.read(INTERRUPT_STATUS),
            GLOBAL_INTERRUPT | CONTROLLER_INTERRUPT
        );
        bench.sound.bar_write(0x5D, &[1]);
        assert_eq!(bench.read(INTERRUPT_STATUS), 0);
    }

    /// Un tampon de deux morceaux, qui tourne en boucle.
    #[test]
    fn stream_plays_the_guest_buffer_at_the_right_speed() {
        const LEN: u32 = 3840; // 20 ms
        const STREAM: u32 = STREAMS;
        let mut bench = setup();
        let samples: Vec<u8> = (0..LEN).map(|i| (i % 253) as u8).collect();
        let half = LEN / 2;
        bench
            .memory
            .write_slice(&samples, GuestAddress(BUFFER))
            .unwrap();
        for i in 0..2 {
            let entry: Entry = [BUFFER as u32 + i * half, 0, half, 1];
            let at = GuestAddress(LIST + u64::from(i) * 16);
            bench.memory.write_obj(entry, at).unwrap();
        }
        // Convertisseur : flux 5, 48 kHz, 16 bits, stéréo.
        bench.command(0x0027_0650);
        bench.command(0x0022_0011);
        // Ligne 16 : vecteur 0x51, sur niveau, processeur 0.
        let mut ioapic = bench.ioapic.clone();
        crate::BusDevice::write(&mut ioapic, 0, &[0x30, 0, 0, 0]);
        crate::BusDevice::write(&mut ioapic, 0x10, &0xA051u32.to_le_bytes());

        bench.write(POSITION_BASE, POSITIONS as u32 | 1);
        bench.write(INTERRUPT_CONTROL, GLOBAL_INTERRUPT | 1);
        bench.write(STREAM, STREAM_RESET);
        assert_eq!(bench.read(STREAM) & 1, 1);
        bench.write(STREAM, 0);
        bench.write(STREAM + 0x08, LEN);
        bench.write(STREAM + 0x0C, 1);
        bench.sound.bar_write((STREAM + 0x12).into(), &[0x11, 0]);
        bench.write(STREAM + 0x18, LIST as u32);
        let started = Instant::now();
        bench.write(STREAM, 5 << 20 | RUN | 1 << 2);

        while bench.tape.0.lock().unwrap().1.len() < 38_400 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "rien n'est joué"
            );
            thread::yield_now();
        }
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(190), "{elapsed:?}");
        bench.write(STREAM, 5 << 20 | 1 << 2);

        let tape = bench.tape.0.lock().unwrap().clone();
        let format = AudioFormat {
            rate: 48_000,
            channels: 2,
        };
        assert_eq!(tape.0, Some(format));
        let expected = samples.iter().cycle();
        assert!(tape.1.iter().zip(expected).all(|(a, b)| a == b));
        let position = bench.read(STREAM + 4);
        assert_eq!(position, tape.1.len() as u32 % LEN);
        assert_eq!(bench.read(ALIASES + STREAM + 4), position);
        let written: u32 = bench.memory.read_obj(GuestAddress(POSITIONS)).unwrap();
        assert_eq!(written, position);

        // Une seule interruption, tant que l'invité ne l'a pas traitée.
        assert_eq!(*bench.interrupts.0.lock().unwrap(), [0x51]);
        bench.ioapic.end_of_interrupt(0x51);
        assert_eq!(*bench.interrupts.0.lock().unwrap(), [0x51, 0x51]);
        bench.sound.bar_write((STREAM + 3).into(), &[BUFFER_DONE]);
        assert_eq!(bench.read(INTERRUPT_STATUS), 0);
        bench.ioapic.end_of_interrupt(0x51);
        assert_eq!(bench.interrupts.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn formats_follow_the_specification() {
        let stream = |format| Stream {
            format,
            ..Stream::default()
        };
        for (format, rate) in [(0x0011, 48_000), (0x4011, 44_100), (0x0811, 96_000)] {
            let channels = 2;
            let expected = Some(AudioFormat { rate, channels });
            assert_eq!(stream(format).audio_format(), expected);
        }
        assert_eq!(stream(0x0311).rate(), 12_000);
        assert_eq!(stream(0x0041).frame_len(), 8);
        assert_eq!(stream(0x0041).audio_format(), None);
    }

    #[test]
    fn broken_buffers_do_not_block_the_card() {
        let bench = setup();
        let mut stream = Stream {
            control: RUN,
            len: 1024,
            last_entry: 255,
            format: 0x11,
            list: u64::MAX - 100,
            ..Stream::default()
        };
        assert!(stream.advance(1.0, &bench.memory).is_empty());
        assert!(stream.due <= 9600.0);
    }
}
