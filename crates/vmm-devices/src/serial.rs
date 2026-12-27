//! Port série UART 16550, au-dessus de `vm-superio`.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::io::{self, Write};
use std::sync::Arc;

use vm_superio::serial::{NoEvents, SerialState};
use vm_superio::{Serial, Trigger};

use crate::state::{self, Archive, Error, Stored};
use crate::{BusDevice, IoApic};

/// Ligne d'interruption reliée à l'IOAPIC.
#[derive(Clone)]
pub struct IrqLine {
    pub ioapic: Arc<IoApic>,
    pub pin: usize,
}

impl IrqLine {
    /// Tient ou relâche la ligne, pour une carte PCI.
    pub fn set(&self, held: bool) {
        self.ioapic.set(self.pin, held);
    }
}

/// Interruption du port, absente sur une machine sans IOAPIC.
#[derive(Clone)]
struct Irq(Option<IrqLine>);

impl Trigger for Irq {
    type E = Infallible;

    fn trigger(&self) -> Result<(), Infallible> {
        if let Some(line) = &self.0 {
            line.ioapic.pulse(line.pin);
        }
        Ok(())
    }
}

/// Assez pour remplir l'écran d'un terminal.
const MAX_RECENT: usize = 32 << 10;

/// Sortie du port, dont la fin se réaffiche après une pause.
struct Output {
    target: Box<dyn Write + Send>,
    recent: VecDeque<u8>,
}

impl Output {
    fn new(target: Box<dyn Write + Send>) -> Self {
        Self {
            target,
            recent: VecDeque::new(),
        }
    }

    /// Réaffiche la fin, sans les questions posées au terminal : l'invité a déjà
    /// eu ses réponses, et en prendrait d'autres pour une saisie.
    fn replay(&mut self) -> io::Result<()> {
        const QUESTIONS: [&str; 5] = ["\x1b[6n", "\x1b[5n", "\x1b[c", "\x1b[0c", "\x1b[>c"];
        let recent = self.recent.make_contiguous();
        let mut text = String::from_utf8_lossy(recent).into_owned();
        for question in QUESTIONS {
            text = text.replace(question, "");
        }
        self.target.write_all(text.as_bytes())?;
        self.target.flush()
    }
}

impl Write for Output {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.recent.extend(data);
        let excess = self.recent.len().saturating_sub(MAX_RECENT);
        self.recent.drain(..excess);
        self.target.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.target.flush()
    }
}

pub struct SerialPort {
    uart: Serial<Irq, NoEvents, Output>,
    /// Saisie en attente de place dans la FIFO de l'UART.
    pending_input: VecDeque<u8>,
}

impl SerialPort {
    /// Port d'E/S standard de COM1.
    pub const COM1: u16 = 0x3F8;
    /// Nombre de registres exposés.
    pub const LEN: u64 = 8;

    pub fn new(output: Box<dyn Write + Send>, irq: Option<IrqLine>) -> Self {
        Self {
            uart: Serial::new(Irq(irq), Output::new(output)),
            pending_input: VecDeque::new(),
        }
    }

    /// Transmet une saisie à l'invité, sans limite de longueur.
    pub fn send(&mut self, input: &[u8]) {
        self.pending_input.extend(input);
        self.refill();
    }

    fn refill(&mut self) {
        if self.pending_input.is_empty() || self.uart.fifo_capacity() == 0 {
            return;
        }
        let input = self.pending_input.make_contiguous();
        // Renvoie 0 en mode boucle : la saisie reste alors en attente.
        let sent = self.uart.enqueue_raw_bytes(input).unwrap_or(0);
        self.pending_input.drain(..sent);
    }
}

impl BusDevice for SerialPort {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        for (register, byte) in (offset..Self::LEN).zip(data) {
            *byte = self.uart.read(register as u8);
        }
        self.refill();
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        for (register, &byte) in (offset..Self::LEN).zip(data) {
            // Une console hôte fermée ne doit pas arrêter l'invité : comme sur
            // un vrai port débranché, l'octet est perdu.
            let _ = self.uart.write(register as u8, byte);
        }
        self.refill();
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        let mut uart = self.uart.state();
        let SerialState {
            baud_divisor_low,
            baud_divisor_high,
            interrupt_enable,
            interrupt_identification,
            line_control,
            line_status,
            modem_control,
            modem_status,
            scratch,
            in_buffer,
        } = &mut uart;
        for register in [
            baud_divisor_low,
            baud_divisor_high,
            interrupt_enable,
            interrupt_identification,
            line_control,
            line_status,
            modem_control,
            modem_status,
            scratch,
        ] {
            register.store(state)?;
        }
        in_buffer.store(state)?;
        self.pending_input.store(state)?;
        self.uart.writer_mut().recent.store(state)?;
        if state.is_loading() {
            let irq = self.uart.interrupt_evt().clone();
            let output = self.uart.writer_mut();
            // Une console fermée n'empêche pas la VM de reprendre.
            let _ = output.replay();
            let output = std::mem::replace(output, Output::new(Box::new(io::sink())));
            self.uart =
                Serial::from_state(&uart, irq, NoEvents, output).map_err(|_| Error::MISMATCH)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    struct ChannelWriter(mpsc::Sender<u8>);

    impl Write for ChannelWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            for &byte in buf {
                self.0.send(byte).unwrap();
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn transmits_bytes_and_reports_ready() {
        let (tx, rx) = mpsc::channel();
        let mut port = SerialPort::new(Box::new(ChannelWriter(tx)), None);

        port.write(0, b"A");
        port.write(0, b"B");
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), b"AB");

        let mut line_status = [0];
        port.read(5, &mut line_status);
        assert_ne!(line_status[0] & 0x20, 0, "registre d'émission vide");
    }

    #[test]
    fn long_input_survives_the_small_fifo() {
        let mut port = SerialPort::new(Box::new(std::io::sink()), None);
        let input: Vec<u8> = (0..200).collect();
        port.send(&input);

        let mut received = Vec::new();
        loop {
            let mut line_status = [0];
            port.read(5, &mut line_status);
            if line_status[0] & 1 == 0 {
                break;
            }
            let mut byte = [0];
            port.read(0, &mut byte);
            received.extend(byte);
        }
        assert_eq!(received, input);
    }
}
