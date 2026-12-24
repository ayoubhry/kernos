//! Capture de la sortie série en mémoire, pour l'interface et les tests.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

/// Tampon partagé : chaque clone voit les mêmes octets.
#[derive(Clone, Default)]
pub struct SerialBuffer(Arc<Mutex<Vec<u8>>>);

impl SerialBuffer {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for SerialBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
