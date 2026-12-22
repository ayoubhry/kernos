/// Trait générique pour les périphériques mappés sur ports d'E/S (PIO).
pub trait PioDevice: Send {
    fn name(&self) -> &'static str;
    fn read(&mut self, offset: u16, data: &mut [u8]);
    fn write(&mut self, offset: u16, data: &[u8]);
}

/// Émulation minimale d'un port série UART 16550 (COM1 : 0x3F8) pour la console de debug.
pub struct SerialPort {
    buffer: Vec<u8>,
}

impl SerialPort {
    pub fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    pub fn take_output(&mut self) -> String {
        let out = String::from_utf8_lossy(&self.buffer).into_owned();
        self.buffer.clear();
        out
    }
}

impl Default for SerialPort {
    fn default() -> Self {
        Self::new()
    }
}

impl PioDevice for SerialPort {
    fn name(&self) -> &'static str {
        "UART 16550 (COM1)"
    }

    fn read(&mut self, offset: u16, data: &mut [u8]) {
        // Registre LSR (offset 5) : indique que le transmetteur est prêt (0x20 | 0x40)
        if offset == 5 && !data.is_empty() {
            data[0] = 0x60;
        }
    }

    fn write(&mut self, offset: u16, data: &[u8]) {
        if offset == 0 {
            self.buffer.extend_from_slice(data);
        }
    }
}
