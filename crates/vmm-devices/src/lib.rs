//! Périphériques émulés.

mod disk;
mod display;
mod input;
mod intel_net;
mod ioapic;
mod link;
mod pci;
mod pm_timer;
mod power;
mod priority;
mod rom;
mod rtc;
mod sata;
pub mod screen;
mod serial;
pub mod share;
mod sound;
pub mod state;
mod tpm;
mod traffic;
mod usb;
mod virtio;

use std::sync::{Arc, Mutex};

pub use disk::DiskImage;
pub use display::{BootScreen, Display};
pub use input::{Keyboard, Pointer, PointerButton};
pub use intel_net::IntelNet;
pub use ioapic::IoApic;
pub use link::{LinkWriter, SerialLink};
pub use pci::{PciBus, PciConfigPorts, PciDevice, PciWindow};
pub use pm_timer::PmTimer;
pub use power::{KeyboardReset, PowerControl, PowerEvent};
pub use priority::Priority;
pub use rom::Rom;
pub use rtc::Rtc;
pub use sata::{Sata, SataDrive};
pub use serial::{IrqLine, SerialPort};
pub use share::SharedFolder;
pub use sound::{AudioFormat, AudioOutput, Sound};
use state::Archive;
pub use tpm::TpmChip;
pub use traffic::{Metered, Traffic};
pub use usb::{Usb, UsbDisk, UsbPorts};
#[cfg(windows)]
pub use virtio::Gpu3d;
pub use virtio::{
    Acceleration, Block, Fs, Gpu, Input, MAX_FRAME_LEN, Net, NetBackend, Port, PortEvent,
    PortWriter, SHARE_TAG, ScreenSize, VirtioDevice, VirtioPci,
};

/// Périphérique accessible par ports d'E/S ou par MMIO.
///
/// `offset` est relatif au début de la plage attribuée au périphérique.
pub trait BusDevice: Send {
    fn read(&mut self, offset: u64, data: &mut [u8]);
    fn write(&mut self, offset: u64, data: &[u8]);
    /// Enregistre ou restaure ce que l'invité a changé, processeurs à l'arrêt.
    fn store(&mut self, _state: &mut Archive) -> state::Result {
        Ok(())
    }
}

/// Périphérique que l'hôte manipule aussi hors du bus.
impl<T: BusDevice> BusDevice for Arc<Mutex<T>> {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        self.lock().unwrap().read(offset, data);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        self.lock().unwrap().write(offset, data);
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.lock().unwrap().store(state)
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
