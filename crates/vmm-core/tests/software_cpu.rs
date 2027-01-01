//! Valide le moteur sans hyperviseur, avec un faux processeur.
//!
//! Le premier interprète les instructions de la démo 16 bits, les autres attendent un
//! réveil qui ne vient jamais : cette doublure ne prouve rien sur le backend matériel (voir `whp.rs`).

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use vmm_core::{Demo, Error, MAX_CPUS, Machine, SerialBuffer, StopReason};
use vmm_hypervisor::*;

struct SoftwareHypervisor;
struct SoftwareVm;
struct NoInterrupts;
#[derive(Default)]
struct SoftwareCpu {
    regs: Regs,
    special: SpecialRegs,
    /// Attente d'un vCPU que l'invité n'a pas réveillé.
    sleep: Option<Arc<Sleep>>,
}
struct NoCancel;
#[derive(Default)]
struct Sleep {
    canceled: Mutex<bool>,
    wake: Condvar,
}

impl Hypervisor for SoftwareHypervisor {
    fn name(&self) -> &'static str {
        "test"
    }

    fn clock_frequencies(&self) -> Result<ClockFrequencies> {
        Ok(ClockFrequencies {
            tsc_hz: 1_000_000_000,
            apic_hz: 1_000_000,
        })
    }

    fn create_vm(&self, _: VmConfig) -> Result<Box<dyn Vm>> {
        Ok(Box::new(SoftwareVm))
    }
}

impl Vm for SoftwareVm {
    unsafe fn map_ram(&self, _: GuestRam) -> Result<()> {
        Ok(())
    }

    unsafe fn movable_ram(&self, _: GuestRam) -> Arc<dyn MovableRam> {
        unimplemented!("aucun écran ici")
    }

    fn card_window(&self) -> Arc<dyn CardWindow> {
        unimplemented!("aucun écran ici")
    }

    fn create_vcpu(&self, index: u32) -> Result<Box<dyn Vcpu>> {
        Ok(Box::new(SoftwareCpu {
            sleep: (index > 0).then(Arc::default),
            ..Default::default()
        }))
    }

    fn interrupt_controller(&self) -> Arc<dyn InterruptController> {
        Arc::new(NoInterrupts)
    }

    fn freeze_time(&self) -> Result<u64> {
        Ok(0)
    }

    fn restore_time(&self, _: u64) -> Result<()> {
        Ok(())
    }
}

impl InterruptController for NoInterrupts {
    fn request(&self, _: Interrupt) -> Result<()> {
        Ok(())
    }
}

impl VcpuHandle for Sleep {
    fn cancel(&self) -> Result<()> {
        *self.canceled.lock().unwrap() = true;
        self.wake.notify_all();
        Ok(())
    }

    fn runtime(&self) -> Result<Duration> {
        Ok(Duration::ZERO)
    }
}

impl VcpuHandle for NoCancel {
    // Chaque instruction rend déjà la main : rien à interrompre.
    fn cancel(&self) -> Result<()> {
        Ok(())
    }

    fn runtime(&self) -> Result<Duration> {
        Ok(Duration::ZERO)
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

    fn handle(&self) -> Arc<dyn VcpuHandle> {
        match &self.sleep {
            Some(sleep) => sleep.clone(),
            None => Arc::new(NoCancel),
        }
    }

    fn save(&self) -> Result<Vec<u8>> {
        Err(vmm_hypervisor::Error::UnsupportedHost)
    }

    fn restore(&mut self, _: &[u8]) -> Result<()> {
        Err(vmm_hypervisor::Error::UnsupportedHost)
    }

    fn run(&mut self, bus: &dyn ExitHandler) -> Result<VcpuExit> {
        const ZERO_FLAG: u64 = 1 << 6;
        if let Some(sleep) = &self.sleep {
            let canceled = sleep.canceled.lock().unwrap();
            drop(sleep.wake.wait_while(canceled, |canceled| !*canceled));
            return Ok(VcpuExit::Canceled);
        }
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

fn machine_with(cpus: u32) -> std::result::Result<Machine, Error> {
    Machine::new_pc(&SoftwareHypervisor, cpus, 16, Box::new(std::io::sink()))
}

#[test]
fn one_stopping_cpu_stops_the_others() {
    let mut machine = machine_with(4).unwrap();
    machine.load_real_mode(&[0x0F, 0x0B]).unwrap(); // ud2
    let running = machine.start().unwrap();
    assert_eq!(running.join().unwrap(), StopReason::Crashed);

    let mut machine = machine_with(4).unwrap();
    machine.load_real_mode(&[0xEB, 0xFE]).unwrap(); // jmp $
    let running = machine.start().unwrap();
    running.stop().unwrap();
    assert_eq!(running.join().unwrap(), StopReason::Stopped);
}

#[test]
fn rejects_impossible_cpu_counts() {
    for cpus in [0, MAX_CPUS + 1] {
        assert!(matches!(machine_with(cpus), Err(Error::InvalidCpuCount(n)) if n == cpus));
    }
}

#[test]
fn rejects_a_machine_without_memory() {
    let result = Machine::new(&SoftwareHypervisor, 0, Box::new(std::io::sink()));
    assert!(matches!(result, Err(Error::InvalidMemorySize(0))));
}
