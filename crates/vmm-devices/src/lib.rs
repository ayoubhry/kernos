//! Périphériques émulés.

mod disk;
mod display;
mod input;
mod intel_net;
mod ioapic;
mod pci;
mod pm_timer;
mod power;
mod rtc;
mod sata;
mod serial;
pub mod share;
mod traffic;
mod usb;
mod virtio;

use std::sync::{Arc, Mutex};

pub use disk::DiskImage;
pub use display::Display;
pub use input::{Keyboard, Pointer, PointerButton};
pub use intel_net::IntelNet;
pub use ioapic::IoApic;
pub use pci::{PciBus, PciConfigPorts, PciDevice, PciWindow};
pub use pm_timer::PmTimer;
pub use power::{KeyboardReset, PowerControl, PowerEvent};
pub use rtc::Rtc;
pub use sata::{Sata, SataDrive};
pub use serial::{IrqLine, SerialPort};
pub use share::SharedFolder;
pub use traffic::{Metered, Traffic};
pub use usb::Usb;
pub use virtio::{
    Block, Fs, Input, MAX_FRAME_LEN, Net, NetBackend, SHARE_TAG, VirtioDevice, VirtioPci,
};

/// Périphérique accessible par ports d'E/S ou par MMIO.
///
/// `offset` est relatif au début de la plage attribuée au périphérique.
pub trait BusDevice: Send {
    fn read(&mut self, offset: u64, data: &mut [u8]);
    fn write(&mut self, offset: u64, data: &[u8]);
}

/// Périphérique que l'hôte manipule aussi hors du bus.
impl<T: BusDevice> BusDevice for Arc<Mutex<T>> {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        self.lock().unwrap().read(offset, data);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        self.lock().unwrap().write(offset, data);
    }
}

#[cfg(test)]
mod tests {
    /// Dossier de travail des tests, dans celui du projet.
    pub fn temp_dir() -> std::path::PathBuf {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
        let dir = std::path::absolute(dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
