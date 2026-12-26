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
mod topology;

pub use bus::{Bus, BusError};
pub use console::SerialBuffer;
pub use demo::{Demo, HYPERVISOR_SIGNATURE, MMIO_TEST_ADDR};
pub use display::{Display, Framebuffer};
pub use machine::{
    Error, LinuxBoot, MAX_CPUS, Machine, MachineControl, RunningMachine, StopReason, Usage,
};
/// Réseaux auxquels brancher une VM.
pub use vmm_net as net;

pub use vmm_devices::{
    BusDevice, DiskImage, Keyboard, Pointer, PointerButton, SataDrive, SharedFolder,
};
