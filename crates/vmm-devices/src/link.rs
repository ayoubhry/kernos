//! Second port série, tube entre l'hôte et un programme d'un invité Windows, qui
//! n'a pas de pilote pour [`Port`](crate::Port) mais connaît l'UART 16550.
//!
//! Un vrai port est lent : le pilote de Windows compte dessus et vide tout ce qui
//! se présente dans une seule interruption. Les octets passent donc par petits
//! paquets, au rythme d'un thread.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use crate::state::{self, Archive, Stored, stored};
use crate::{BusDevice, IrqLine, PortEvent};

const DATA: u64 = 0;
const INTERRUPT_ENABLE: u64 = 1;
/// En lecture ; l'écriture règle la file d'attente.
const INTERRUPT_CAUSE: u64 = 2;
const LINE_CONTROL: u64 = 3;
const MODEM_CONTROL: u64 = 4;
const LINE_STATUS: u64 = 5;
const MODEM_STATUS: u64 = 6;
const SCRATCH: u64 = 7;

const ENABLE_RECEIVED: u8 = 1 << 0;
const ENABLE_SENT: u8 = 1 << 1;

const CAUSE_NONE: u8 = 1;
const CAUSE_SENT: u8 = 2;
const CAUSE_RECEIVED: u8 = 4;
const CAUSE_QUEUED: u8 = 0xC0;

const QUEUE_ENABLED: u8 = 1 << 0;
const QUEUE_CLEAR: u8 = 1 << 1;

const DIVISOR_ACCESS: u8 = 1 << 7;

/// L'invité a ouvert le port.
const TERMINAL_READY: u8 = 1 << 0;
/// Il a de la place pour recevoir.
const REQUEST_TO_SEND: u8 = 1 << 1;
/// Ce qu'il envoie lui revient : son pilote essaie le port.
const LOOPBACK: u8 = 1 << 4;

const DATA_READY: u8 = 1 << 0;
const OVERRUN: u8 = 1 << 1;
/// Prêt à émettre, et plus rien en cours.
const SENDER_EMPTY: u8 = 0x60;

const CLEAR_TO_SEND: u8 = 1 << 4;
const SET_READY: u8 = 1 << 5;
const RING: u8 = 1 << 6;
const CARRIER: u8 = 1 << 7;

/// Taille annoncée par un 16550, que le pilote mesure en mode [`LOOPBACK`].
const QUEUE_LEN: usize = 16;
/// Octets échangés à chaque [`PERIOD`], dans chaque sens.
const BURST: usize = 128;
const PERIOD: Duration = Duration::from_micros(500);
/// Un invité qui ne lit plus ne doit pas remplir la mémoire de l'hôte.
const MAX_PENDING: usize = 32 << 20;
/// Idem s'il écrit sans attendre son tour.
const MAX_RECEIVED: usize = 1 << 20;

#[derive(Default)]
struct State {
    interrupt_enable: u8,
    queue_control: u8,
    line_control: u8,
    modem_control: u8,
    divisor: [u8; 2],
    scratch: u8,
    has_overrun: bool,
    /// Octets que l'invité peut lire.
    queue: VecDeque<u8>,
    /// L'invité n'a pas encore su qu'il peut émettre.
    sent_pending: bool,
    /// Octets émis depuis le dernier passage du thread.
    sent: usize,
    /// Dernier état de la ligne d'interruption.
    is_raised: bool,
    to_guest: VecDeque<u8>,
    from_guest: Vec<u8>,
    is_open: bool,
    /// Le port a été ouvert ou fermé depuis le dernier passage du thread.
    has_toggled: bool,
    /// Il était déjà ouvert avant une pause.
    is_resumed: bool,
}

// Sans `from_guest` : l'hôte reprend la conversation à zéro.
stored!(State {
    interrupt_enable,
    queue_control,
    line_control,
    modem_control,
    divisor,
    scratch,
    has_overrun,
    queue,
    sent_pending,
    sent,
    is_raised,
    to_guest,
    is_open
});

impl State {
    fn is_looped(&self) -> bool {
        self.modem_control & LOOPBACK != 0
    }

    fn can_refill(&self) -> bool {
        let accepts = self.modem_control & (REQUEST_TO_SEND | LOOPBACK) == REQUEST_TO_SEND;
        accepts && self.queue.is_empty() && !self.to_guest.is_empty()
    }

    fn has_work(&self) -> bool {
        self.has_toggled || self.is_resumed || self.sent > 0 || self.can_refill()
    }

    fn cause(&self) -> u8 {
        if self.interrupt_enable & ENABLE_RECEIVED != 0 && !self.queue.is_empty() {
            CAUSE_RECEIVED
        } else if self.interrupt_enable & ENABLE_SENT != 0 && self.sent_pending {
            CAUSE_SENT
        } else {
            CAUSE_NONE
        }
    }

    fn read(&mut self, register: u64) -> u8 {
        let is_divisor = self.line_control & DIVISOR_ACCESS != 0;
        match register {
            DATA | INTERRUPT_ENABLE if is_divisor => self.divisor[register as usize],
            DATA => self.queue.pop_front().unwrap_or(0),
            INTERRUPT_ENABLE => self.interrupt_enable,
            INTERRUPT_CAUSE => {
                let cause = self.cause();
                if cause == CAUSE_SENT {
                    self.sent_pending = false;
                }
                let is_queued = self.queue_control & QUEUE_ENABLED != 0;
                cause | if is_queued { CAUSE_QUEUED } else { 0 }
            }
            LINE_CONTROL => self.line_control,
            MODEM_CONTROL => self.modem_control,
            LINE_STATUS => {
                let mut status = if self.queue.is_empty() { 0 } else { DATA_READY };
                if std::mem::take(&mut self.has_overrun) {
                    status |= OVERRUN;
                }
                if self.sent < BURST {
                    status |= SENDER_EMPTY;
                }
                status
            }
            MODEM_STATUS if self.is_looped() => {
                let wires = [SET_READY, CLEAR_TO_SEND, RING, CARRIER];
                let set = (0..wires.len()).filter(|i| self.modem_control & (1 << i) != 0);
                set.fold(0, |status, i| status | wires[i])
            }
            MODEM_STATUS => CLEAR_TO_SEND | SET_READY | CARRIER,
            SCRATCH => self.scratch,
            _ => 0xFF,
        }
    }

    fn write(&mut self, register: u64, value: u8) {
        let is_divisor = self.line_control & DIVISOR_ACCESS != 0;
        match register {
            DATA | INTERRUPT_ENABLE if is_divisor => self.divisor[register as usize] = value,
            DATA => self.send(value),
            INTERRUPT_ENABLE => {
                self.interrupt_enable = value & 0x0F;
                // Le pilote l'active justement pour savoir quand émettre.
                self.sent_pending = self.sent < BURST;
            }
            INTERRUPT_CAUSE => {
                self.queue_control = value;
                if value & QUEUE_CLEAR != 0 {
                    self.queue.clear();
                }
            }
            LINE_CONTROL => self.line_control = value,
            MODEM_CONTROL => {
                self.modem_control = value;
                let is_open = value & (TERMINAL_READY | LOOPBACK) == TERMINAL_READY;
                if is_open != self.is_open {
                    self.is_open = is_open;
                    self.has_toggled = true;
                    self.to_guest.clear();
                    self.from_guest.clear();
                }
            }
            SCRATCH => self.scratch = value,
            _ => {}
        }
    }

    fn send(&mut self, byte: u8) {
        if self.is_looped() {
            if self.queue.len() < QUEUE_LEN {
                self.queue.push_back(byte);
            } else {
                self.has_overrun = true;
            }
            self.sent_pending = true;
            return;
        }
        if self.is_open && self.from_guest.len() < MAX_RECEIVED {
            self.from_guest.push(byte);
        }
        self.sent += 1;
        // Sinon, le thread le dira.
        self.sent_pending = self.sent < BURST;
    }
}

struct Shared {
    state: Mutex<State>,
    has_work: Condvar,
    irq: IrqLine,
}

impl Shared {
    /// Met à jour la ligne d'interruption et le thread.
    fn update(&self, mut state: MutexGuard<State>) {
        let is_raised = state.cause() != CAUSE_NONE;
        let rises = is_raised && !state.is_raised;
        state.is_raised = is_raised;
        let has_work = state.has_work();
        // Sous verrou : une pause ne doit pas tomber entre les deux.
        if rises {
            self.irq.ioapic.pulse(self.irq.pin);
        }
        drop(state);
        if has_work {
            self.has_work.notify_one();
        }
    }

    fn run(&self, mut on_event: impl FnMut(PortEvent)) {
        let mut was_open = false;
        loop {
            let state = self.state.lock().unwrap();
            let mut state = self
                .has_work
                .wait_while(state, |state| !state.has_work())
                .unwrap();
            let is_open = state.is_open;
            let has_toggled = std::mem::take(&mut state.has_toggled);
            let is_resumed = std::mem::take(&mut state.is_resumed);
            let received = std::mem::take(&mut state.from_guest);
            if state.sent > 0 {
                state.sent = 0;
                state.sent_pending = true;
            }
            if state.can_refill() {
                let len = state.to_guest.len().min(BURST);
                let State {
                    queue, to_guest, ..
                } = &mut *state;
                queue.extend(to_guest.drain(..len));
            }
            self.update(state);
            // Sans verrou : `on_event` peut attendre, et l'invité avec lui.
            if has_toggled && was_open {
                on_event(PortEvent::Opened(false));
            }
            if has_toggled && is_open {
                on_event(PortEvent::Opened(true));
            } else if is_resumed {
                on_event(PortEvent::Resumed);
            }
            was_open = is_open;
            if !received.is_empty() {
                on_event(PortEvent::Received(received));
            }
            thread::sleep(PERIOD);
        }
    }
}

/// Port vu de l'invité.
pub struct SerialLink(Arc<Shared>);

/// Côté hôte.
#[derive(Clone)]
pub struct LinkWriter(Arc<Shared>);

impl LinkWriter {
    /// Faux si le port est fermé, ou si l'invité a trop de retard.
    pub fn send(&self, data: &[u8]) -> bool {
        let mut state = self.0.state.lock().unwrap();
        if !state.is_open || state.to_guest.len() + data.len() > MAX_PENDING {
            return false;
        }
        state.to_guest.extend(data);
        self.0.update(state);
        true
    }

    /// Octets que l'invité n'a pas encore lus.
    pub fn pending(&self) -> usize {
        self.0.state.lock().unwrap().to_guest.len()
    }
}

impl SerialLink {
    /// Port d'E/S standard de COM2.
    pub const BASE: u16 = 0x2F8;
    /// Nombre de registres exposés.
    pub const LEN: u64 = 8;

    /// `on_event` est appelé depuis un thread qui dure autant que le programme.
    pub fn new(
        irq: IrqLine,
        on_event: impl FnMut(PortEvent) + Send + 'static,
    ) -> io::Result<(Self, LinkWriter)> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            has_work: Condvar::new(),
            irq,
        });
        let port = shared.clone();
        thread::Builder::new()
            .name("com2".into())
            .spawn(move || port.run(on_event))?;
        Ok((Self(shared.clone()), LinkWriter(shared)))
    }
}

impl BusDevice for SerialLink {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let mut state = self.0.state.lock().unwrap();
        for (register, byte) in (offset..).zip(data) {
            *byte = state.read(register);
        }
        self.0.update(state);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut state = self.0.state.lock().unwrap();
        for (register, &byte) in (offset..).zip(data) {
            state.write(register, byte);
        }
        self.0.update(state);
    }

    fn store(&mut self, archive: &mut Archive) -> state::Result {
        let mut state = self.0.state.lock().unwrap();
        state.store(archive)?;
        if archive.is_loading() {
            state.is_resumed = state.is_open;
            self.0.has_work.notify_one();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Instant;

    use vmm_hypervisor::{Interrupt, InterruptController};

    use super::*;
    use crate::IoApic;

    const PIN: usize = 3;
    const PATIENCE: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct Counter(Mutex<usize>);

    impl InterruptController for Counter {
        fn request(&self, _: Interrupt) -> Result<(), vmm_hypervisor::Error> {
            *self.0.lock().unwrap() += 1;
            Ok(())
        }
    }

    struct Bench {
        port: SerialLink,
        host: LinkWriter,
        events: Receiver<PortEvent>,
        interrupts: Arc<Counter>,
    }

    impl Bench {
        fn new() -> Self {
            let interrupts = Arc::new(Counter::default());
            let mut ioapic = Arc::new(IoApic::new(interrupts.clone()));
            // Démasque la ligne : registre 0x10 + 2 * PIN, vecteur 0x33.
            ioapic.write(0, &(0x10 + 2 * PIN as u32).to_le_bytes());
            ioapic.write(0x10, &0x33_u32.to_le_bytes());
            let (sender, events) = channel();
            let irq = IrqLine { ioapic, pin: PIN };
            let (port, host) = SerialLink::new(irq, move |event| {
                let _ = sender.send(event);
            })
            .unwrap();
            Self {
                port,
                host,
                events,
                interrupts,
            }
        }

        fn read(&mut self, register: u64) -> u8 {
            let mut byte = [0];
            self.port.read(register, &mut byte);
            byte[0]
        }

        fn write(&mut self, register: u64, value: u8) {
            self.port.write(register, &[value]);
        }

        fn open(&mut self) {
            self.write(MODEM_CONTROL, TERMINAL_READY | REQUEST_TO_SEND);
            assert_eq!(self.event(), PortEvent::Opened(true));
        }

        fn event(&self) -> PortEvent {
            self.events.recv_timeout(PATIENCE).unwrap()
        }

        /// Traite une interruption comme le pilote de Windows : tant qu'il en
        /// reste une cause. Renvoie le nombre d'octets lus et écrits.
        fn serve(&mut self, received: &mut Vec<u8>, sent: &mut &[u8]) -> usize {
            let mut count = 0;
            loop {
                match self.read(INTERRUPT_CAUSE) & 0x0F {
                    CAUSE_RECEIVED => {
                        while self.read(LINE_STATUS) & DATA_READY != 0 {
                            received.push(self.read(DATA));
                            count += 1;
                        }
                    }
                    CAUSE_SENT => {
                        let (now, later) = sent.split_at(sent.len().min(14));
                        for &byte in now {
                            self.write(DATA, byte);
                        }
                        count += now.len();
                        *sent = later;
                    }
                    _ => return count,
                }
            }
        }
    }

    #[test]
    fn long_transfers_never_monopolize_the_guest() {
        let mut bench = Bench::new();
        bench.open();
        let text: Vec<u8> = (0..20_000_u32).map(|i| (i / 3) as u8).collect();
        assert!(bench.host.send(&text));
        bench.write(INTERRUPT_ENABLE, ENABLE_RECEIVED | ENABLE_SENT);
        let (mut received, mut to_send) = (Vec::new(), text.as_slice());
        let (mut served, mut longest) = (0, 0);
        let deadline = Instant::now() + PATIENCE;
        while received.len() < text.len() || !to_send.is_empty() {
            assert!(Instant::now() < deadline, "interruption perdue");
            let raised = *bench.interrupts.0.lock().unwrap();
            if raised == served {
                thread::yield_now();
                continue;
            }
            served = raised;
            longest = longest.max(bench.serve(&mut received, &mut to_send));
        }
        assert!(received == text);
        assert!(longest < 1000, "{longest} octets d'un coup");
        let mut reached = Vec::new();
        while reached.len() < text.len() {
            match bench.event() {
                PortEvent::Received(data) => reached.extend(data),
                event => panic!("{event:?}"),
            }
        }
        assert!(reached == text);
    }

    #[test]
    fn a_guest_without_room_is_not_flooded() {
        let mut bench = Bench::new();
        assert!(!bench.host.send(b"perdu"), "port fermé");
        bench.open();
        bench.write(MODEM_CONTROL, TERMINAL_READY);
        assert!(bench.host.send(b"attend"));
        thread::sleep(PERIOD * 10);
        assert_eq!(bench.read(LINE_STATUS) & DATA_READY, 0);
        bench.write(MODEM_CONTROL, TERMINAL_READY | REQUEST_TO_SEND);
        let deadline = Instant::now() + PATIENCE;
        while bench.read(LINE_STATUS) & DATA_READY == 0 {
            assert!(Instant::now() < deadline);
        }
        assert_eq!(bench.read(DATA), b'a');

        // Une fermeture, même brève, est vue de l'hôte.
        bench.write(MODEM_CONTROL, 0);
        bench.write(MODEM_CONTROL, TERMINAL_READY | REQUEST_TO_SEND);
        assert_eq!(bench.event(), PortEvent::Opened(false));
        assert_eq!(bench.event(), PortEvent::Opened(true));
    }

    #[test]
    fn drivers_recognize_the_chip() {
        let mut bench = Bench::new();
        // Registres mémorisés, dont le diviseur de vitesse.
        bench.write(SCRATCH, 0x5A);
        bench.write(LINE_CONTROL, DIVISOR_ACCESS | 3);
        bench.write(DATA, 12);
        assert_eq!(bench.read(DATA), 12);
        bench.write(LINE_CONTROL, 3);
        assert_eq!(bench.read(SCRATCH), 0x5A);
        bench.write(INTERRUPT_CAUSE, QUEUE_ENABLED);
        assert_eq!(bench.read(INTERRUPT_CAUSE), CAUSE_QUEUED | CAUSE_NONE);
        // En boucle, le port n'est pas ouvert et sa file se mesure.
        bench.write(MODEM_CONTROL, LOOPBACK | 0b1010);
        assert_eq!(bench.read(MODEM_STATUS), CLEAR_TO_SEND | CARRIER);
        for byte in 0..20 {
            bench.write(DATA, byte);
        }
        assert_ne!(bench.read(LINE_STATUS) & OVERRUN, 0);
        let count = (0..20).take_while(|_| bench.read(LINE_STATUS) & DATA_READY != 0);
        let count = count.count();
        assert_eq!(count, 20, "rien n'est retiré par la lecture d'état");
        bench.write(INTERRUPT_CAUSE, QUEUE_ENABLED | QUEUE_CLEAR);
        assert_eq!(bench.read(LINE_STATUS), SENDER_EMPTY);
        assert!(bench.events.try_recv().is_err());
    }
}
