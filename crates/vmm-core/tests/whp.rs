//! Tests sur un vrai processeur virtuel.
//!
//! Ils exigent un hyperviseur actif, absent des machines de CI :
//! `cargo test -p vmm-core --test whp -- --ignored`

use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use vmm_core::{
    BusDevice, Demo, Error, MMIO_TEST_ADDR, Machine, RunningMachine, SerialBuffer, StopReason,
};
use vmm_hypervisor::platform_hypervisor;

/// WHP n'accepte qu'une VM par processus : les tests s'exécutent un par un.
fn exclusive() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn machine(serial: &SerialBuffer) -> Machine {
    let hypervisor = platform_hypervisor().expect("hyperviseur requis");
    Machine::new(hypervisor.as_ref(), 16, Box::new(serial.clone())).unwrap()
}

/// Attend la fin de l'invité, avec un délai pour ne jamais bloquer la suite.
fn finish(running: RunningMachine) -> StopReason {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !running.is_finished() {
        assert!(Instant::now() < deadline, "l'invité ne s'arrête pas");
        std::thread::sleep(Duration::from_millis(5));
    }
    running.join().unwrap()
}

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn real_mode_says_hello() {
    let _whp = exclusive();
    let serial = SerialBuffer::default();
    let mut machine = machine(&serial);
    machine.load_demo(Demo::RealMode).unwrap();
    assert_eq!(finish(machine.start().unwrap()), StopReason::Halted);
    assert_eq!(serial.text(), "Hello from VM\n");
}

struct MmioProbe(mpsc::Sender<(u64, Vec<u8>)>);

impl BusDevice for MmioProbe {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        data.copy_from_slice(&0x1234_5678u32.to_le_bytes());
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        self.0.send((offset, data.to_vec())).unwrap();
    }
}

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn long_mode_uses_string_io_cpuid_and_mmio() {
    let _whp = exclusive();
    let serial = SerialBuffer::default();
    let mut machine = machine(&serial);
    let (tx, rx) = mpsc::channel();
    machine
        .mmio_bus()
        .insert(MMIO_TEST_ADDR.into(), 0x1000, Box::new(MmioProbe(tx)))
        .unwrap();
    machine.load_demo(Demo::LongMode).unwrap();
    assert_eq!(finish(machine.start().unwrap()), StopReason::Halted);
    assert_eq!(
        serial.text(),
        "Hello from VM (64 bits), hyperviseur : VMStudio VMM\n"
    );
    let writes: Vec<_> = rx.try_iter().collect();
    assert_eq!(writes, [(4, 0x1234_5679u32.to_le_bytes().to_vec())]);
}

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn stops_an_endless_guest() {
    let _whp = exclusive();
    let mut machine = machine(&SerialBuffer::default());
    machine.load_real_mode(&[0xEB, 0xFE]).unwrap(); // jmp $
    let running = machine.start().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert!(!running.is_finished());
    running.stop().unwrap();
    assert_eq!(finish(running), StopReason::Stopped);
}

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn stops_every_cpu_at_any_moment() {
    let _whp = exclusive();
    let hypervisor = platform_hypervisor().expect("hyperviseur requis");
    for delay in 0..20 {
        let mut machine =
            Machine::new_pc(hypervisor.as_ref(), 4, 16, Box::new(std::io::sink())).unwrap();
        machine.load_real_mode(&[0xEB, 0xFE]).unwrap(); // jmp $
        let running = machine.start().unwrap();
        std::thread::sleep(Duration::from_millis(delay));
        running.stop().unwrap();
        assert_eq!(finish(running), StopReason::Stopped);
    }
}

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn stopping_a_finished_guest_is_not_an_error() {
    let _whp = exclusive();
    let mut machine = machine(&SerialBuffer::default());
    machine.load_demo(Demo::RealMode).unwrap();
    let running = machine.start().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !running.is_finished() {
        assert!(Instant::now() < deadline, "l'invité ne s'arrête pas");
        std::thread::sleep(Duration::from_millis(5));
    }
    running.stop().unwrap();
    assert_eq!(finish(running), StopReason::Halted);
}

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn second_vm_is_refused_until_the_first_ends() {
    let _whp = exclusive();
    let serial = SerialBuffer::default();
    let mut first = machine(&serial);
    first.load_demo(Demo::RealMode).unwrap();

    let hypervisor = platform_hypervisor().unwrap();
    let second = Machine::new(hypervisor.as_ref(), 16, Box::new(std::io::sink()));
    assert!(matches!(
        second,
        Err(Error::Hypervisor(vmm_hypervisor::Error::VmAlreadyActive))
    ));

    // Le refus n'abîme pas la première VM, et sa fin libère la place.
    assert_eq!(finish(first.start().unwrap()), StopReason::Halted);
    assert_eq!(serial.text(), "Hello from VM\n");
    machine(&SerialBuffer::default());
}

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn windows_machine_has_hyper_v_clocks_and_ignores_unknown_msrs() {
    let _whp = exclusive();
    let serial = SerialBuffer::default();
    let hypervisor = platform_hypervisor().expect("hyperviseur requis");
    let mut machine =
        Machine::new_windows_pc(hypervisor.as_ref(), 1, 16, Box::new(serial.clone())).unwrap();
    #[rustfmt::skip]
    let program = [
        0x66, 0xB9, 0x22, 0x00, 0x00, 0x40, // mov ecx, 0x40000022 (fréquence du TSC)
        0x0F, 0x32,                         // rdmsr
        0x66, 0x85, 0xC0,                   // test eax, eax
        0xBA, 0xF8, 0x03,                   // mov dx, COM1
        0xB0, b'H',                         // mov al, 'H'
        0x75, 0x02,                         // jnz +2
        0xB0, b'-',                         // mov al, '-'
        0xEE,                               // out dx, al
        0x66, 0xB9, 0x29, 0x10, 0x01, 0xC0, // mov ecx, 0xC0011029 (registre d'AMD)
        0x0F, 0x30,                         // wrmsr
        0x0F, 0x32,                         // rdmsr
        0x66, 0x85, 0xC0,                   // test eax, eax
        0xBA, 0xF8, 0x03,                   // mov dx, COM1
        0xB0, b'Z',                         // mov al, 'Z'
        0x74, 0x02,                         // jz +2
        0xB0, b'-',                         // mov al, '-'
        0xEE,                               // out dx, al
        0xEB, 0xFE,                         // jmp $
    ];
    machine.load_real_mode(&program).unwrap();
    let running = machine.start().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while serial.text().len() < 2 {
        assert!(Instant::now() < deadline, "l'invité n'écrit rien");
        std::thread::sleep(Duration::from_millis(5));
    }
    running.stop().unwrap();
    assert_eq!(finish(running), StopReason::Stopped);
    assert_eq!(serial.text(), "HZ");
}
