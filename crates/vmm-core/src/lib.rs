//! Cœur du VMM : mémoire invité, bus système et boucle d'exécution du vCPU.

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

pub use bus::{Bus, BusError};
pub use console::SerialBuffer;
pub use demo::{Demo, HYPERVISOR_SIGNATURE, MMIO_TEST_ADDR};
pub use display::{Display, Framebuffer};
pub use machine::{Error, LinuxBoot, Machine, MachineControl, RunningMachine, StopReason};
pub use vmm_devices::{BusDevice, DiskImage, Keyboard, Pointer, PointerButton, SataDrive};
