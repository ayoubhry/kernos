//! Cœur du VMM : mémoire invité, bus système et boucle d'exécution des vCPU.

mod acpi;
mod boot;
mod bus;
mod console;
mod demo;
mod display;
mod firmware;
mod linux;
mod machine;
mod memory;
mod pause;
mod topology;
pub mod uefi;

pub use bus::{Bus, BusError};
pub use console::SerialBuffer;
pub use demo::{Demo, HYPERVISOR_SIGNATURE, MMIO_TEST_ADDR};
pub use display::{Display, Framebuffer, Graphics};
pub use machine::{
    Error, LinuxBoot, MAX_CPUS, Machine, MachineControl, RunningMachine, StopReason, Usage,
};
pub use pause::clear_partial_pause;
/// Réseaux auxquels brancher une VM.
pub use vmm_net as net;

/// Puce de sécurité à brancher sur une VM.
pub use vmm_tpm::Tpm;

/// Lecture de l'écran, depuis ce processus ou un autre.
pub use vmm_devices::screen;
pub use vmm_devices::{
    Acceleration, AudioFormat, AudioOutput, BusDevice, DiskImage, Keyboard, LinkWriter, Pointer,
    PointerButton, PortEvent, PortWriter, SataDrive, ScreenSize, SharedFolder, UsbDisk, UsbPorts,
};
