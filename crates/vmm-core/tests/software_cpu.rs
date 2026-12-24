//! Valide le moteur sans hyperviseur, avec un faux processeur.
//!
//! Il n'interprète que les instructions de la démo 16 bits : c'est une doublure
//! de test, qui ne prouve rien sur le backend matériel (voir `whp.rs`).

use std::sync::Arc;
use std::time::Duration;

use vmm_core::{Demo, Error, Machine, SerialBuffer, StopReason};
use vmm_hypervisor::*;

struct SoftwareHypervisor;
struct SoftwareVm;
#[derive(Default)]
struct SoftwareCpu {
    regs: Regs,
    special: SpecialRegs,
}
struct NoCancel;

impl Hypervisor for SoftwareHypervisor {
    fn name(&self) -> &'static str {
        "test"
    }

    fn clock_frequencies(&self) -> Result<ClockFrequencies> {
        unimplemented!("machine sans interruptions")
    }

    fn create_vm(&self, _: VmConfig) -> Result<Box<dyn Vm>> {
        Ok(Box::new(SoftwareVm))
    }
}

impl Vm for SoftwareVm {
    unsafe fn map_ram(&self, _: GuestRam) -> Result<()> {
        Ok(())
    }

    fn create_vcpu(&self, _: u32) -> Result<Box<dyn Vcpu>> {
        Ok(Box::new(SoftwareCpu::default()))
    }

    fn interrupt_controller(&self) -> Arc<dyn InterruptController> {
        unimplemented!("machine sans interruptions")
    }
}

impl VcpuCanceller for NoCancel {
    // Chaque instruction rend déjà la main : rien à interrompre.
    fn cancel(&self) -> Result<()> {
        Ok(())
    }
}

impl Vcpu for SoftwareCpu {
    fn regs(&self) -> Result<Regs> {
        Ok(self.regs)
    }

    fn set_regs(&mut self, regs: &Regs) -> Result<()> {
        self.regs = *regs;
        Ok(())
    }

    fn special_regs(&self) -> Result<SpecialRegs> {
        Ok(self.special)
    }

    fn set_special_regs(&mut self, regs: &SpecialRegs) -> Result<()> {
        self.special = *regs;
        Ok(())
    }

    fn canceller(&self) -> Arc<dyn VcpuCanceller> {
        Arc::new(NoCancel)
    }

    fn run(&mut self, bus: &dyn ExitHandler) -> Result<VcpuExit> {
        const ZERO_FLAG: u64 = 1 << 6;
        let r = &mut self.regs;
        let mut code = [0; 3];
        bus.mem_read(r.rip, &mut code);
        let imm16 = u64::from(u16::from_le_bytes([code[1], code[2]]));
        let jump = i64::from(code[1] as i8);
        match code[0] {
            0xBA => (r.rdx, r.rip) = (imm16, r.rip + 3),
            0xBE => (r.rsi, r.rip) = (imm16, r.rip + 3),
            0xAC => {
                let mut al = [0];
                bus.mem_read(r.rsi, &mut al);
                (r.rax, r.rsi, r.rip) = (al[0].into(), r.rsi + 1, r.rip + 1);
            }
            0x84 if code[1] == 0xC0 => {
                r.rflags &= !ZERO_FLAG;
                if r.rax & 0xFF == 0 {
                    r.rflags |= ZERO_FLAG;
                }
                r.rip += 2;
            }
            0x74 => {
                let taken = r.rflags & ZERO_FLAG != 0;
                r.rip = (r.rip + 2).wrapping_add_signed(if taken { jump } else { 0 });
            }
            0xEB => r.rip = (r.rip + 2).wrapping_add_signed(jump),
            0xEE => {
                bus.pio_write(r.rdx as u16, &[r.rax as u8]);
                r.rip += 1;
            }
            0xF4 => return Ok(VcpuExit::Halted),
            _ => return Ok(VcpuExit::Shutdown),
        }
        Ok(VcpuExit::Handled)
    }
}

fn machine(serial: &SerialBuffer) -> Machine {
    Machine::new(&SoftwareHypervisor, 16, Box::new(serial.clone())).unwrap()
}

#[test]
fn hello_reaches_the_serial_port() {
    let serial = SerialBuffer::default();
    let mut machine = machine(&serial);
    machine.load_demo(Demo::RealMode).unwrap();
    assert_eq!(machine.start().unwrap().join().unwrap(), StopReason::Halted);
    assert_eq!(serial.text(), "Hello from VM\n");
}

#[test]
fn stop_ends_an_endless_guest() {
    let mut machine = machine(&SerialBuffer::default());
    machine.load_real_mode(&[0xEB, 0xFE]).unwrap(); // jmp $
    let running = machine.start().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(!running.is_finished());
    running.stop().unwrap();
    assert_eq!(running.join().unwrap(), StopReason::Stopped);
}

#[test]
fn guest_crash_is_reported() {
    let mut machine = machine(&SerialBuffer::default());
    machine.load_real_mode(&[0x0F, 0x0B]).unwrap(); // ud2
    assert_eq!(
        machine.start().unwrap().join().unwrap(),
        StopReason::Crashed
    );
}

#[test]
fn rejects_a_machine_without_memory() {
    let result = Machine::new(&SoftwareHypervisor, 0, Box::new(std::io::sink()));
    assert!(matches!(result, Err(Error::InvalidMemorySize(0))));
}
