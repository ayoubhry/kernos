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

#[test]
#[ignore = "nécessite un hyperviseur actif"]
fn a_paused_guest_resumes_where_it_was() {
    let _whp = exclusive();
    let hypervisor = platform_hypervisor().expect("hyperviseur requis");
    let name = format!("vmstudio-{}-pause", std::process::id());
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    #[rustfmt::skip]
    let program = [
        0xC6, 0x06, 0x00, 0x20, b'M', // mov byte [0x2000], 'M'
        0xB3, b'B',                   // mov bl, 'B'
        0xBA, 0xF8, 0x03,             // mov dx, COM1
        0xB0, b'1',                   // mov al, '1'
        0xEE,                         // out dx, al
        0xBA, 0xFD, 0x03,             // attente : mov dx, état de COM1
        0xEC,                         // in al, dx
        0xA8, 0x01,                   // test al, 1
        0x74, 0xFB,                   // jz -5
        0xBA, 0xF8, 0x03,             // mov dx, COM1
        0xEC,                         // in al, dx
        0xEE,                         // out dx, al
        0x88, 0xD8,                   // mov al, bl
        0xEE,                         // out dx, al
        0xA0, 0x00, 0x20,             // mov al, [0x2000]
        0xEE,                         // out dx, al
        0xEB, 0xEA,                   // jmp attente
    ];
    let wait_for = |serial: &SerialBuffer, text: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while serial.text() != text {
            assert!(Instant::now() < deadline, "reçu : {:?}", serial.text());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    for windows in [false, true] {
        let machine = |serial: &SerialBuffer, memory_mib| {
            let new = if windows {
                Machine::new_windows_pc
            } else {
                Machine::new_pc
            };
            new(hypervisor.as_ref(), 2, memory_mib, Box::new(serial.clone())).unwrap()
        };
        let serial = SerialBuffer::default();
        let mut first = machine(&serial, 16);
        first.load_real_mode(&program).unwrap();
        let mut running = first.start().unwrap();
        // Ce que la machine a écrit, puis ce que le terminal montre.
        let mut written = String::from("1");
        let mut shown = written.clone();
        // Une seconde pause part d'une machine déjà reprise.
        for key in ["x", "y"] {
            running.control().send_serial(key.as_bytes());
            let answer = format!("{key}BM");
            written += &answer;
            shown += &answer;
            wait_for(&serial, &shown);
            running.control().pause(path.clone()).unwrap();
            assert_eq!(finish(running), StopReason::Paused);

            let refused = machine(&SerialBuffer::default(), 17).resume(&path);
            assert!(matches!(refused, Err(Error::ForeignPause)));
            let mut again = machine(&serial, 16);
            again.resume(&path).unwrap();
            assert!(!path.exists());
            // Le port réaffiche ce qui était à l'écran.
            shown += &written;
            wait_for(&serial, &shown);
            running = again.start().unwrap();
        }
        running.control().send_serial(b"z");
        wait_for(&serial, &(shown + "zBM"));
    }
}
