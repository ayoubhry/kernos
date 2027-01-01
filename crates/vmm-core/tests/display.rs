//! Écran, clavier et pointeur d'une vraie VM, sans ouvrir de fenêtre.
//!
//! Exige un hyperviseur actif et l'image de `scripts/fetch-alpine.ps1` :
//! `cargo test -p vmm-core --test display -- --ignored`

use std::path::Path;
use std::time::{Duration, Instant};

use vmm_core::screen::Image;
use vmm_core::{DiskImage, Framebuffer, Machine, PointerButton, RunningMachine, SerialBuffer};
use vmm_hypervisor::platform_hypervisor;

const TIMEOUT: Duration = Duration::from_secs(30);

fn wait_until(what: &str, serial: &SerialBuffer, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        let text = serial.text();
        assert!(Instant::now() < deadline, "{what} : délai dépassé ; {text}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn run(machine: &RunningMachine, serial: &SerialBuffer, command: &str, answer: &str) {
    machine
        .control()
        .send_serial(format!("{command}\n").as_bytes());
    wait_until(command, serial, || serial.text().contains(answer));
}

/// Nombre de pixels qui ne sont pas noirs.
fn lit_pixels(framebuffer: &Framebuffer) -> usize {
    let mut image = Image::default();
    framebuffer.read(&mut image);
    let (pixels, _) = image.pixels.as_chunks::<4>();
    pixels.iter().filter(|p| p[..3] != [0; 3]).count()
}

#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn guest_uses_the_screen_keyboard_and_pointer() {
    let images = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../images");
    let iso = std::fs::read_dir(images.join("alpine"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension() == Some("iso".as_ref()))
        .expect("ISO Alpine requise");
    let firmware = vmm_core::uefi::firmware();

    let serial = SerialBuffer::default();
    let hypervisor = platform_hypervisor().unwrap();
    let mut machine =
        Machine::new_pc(hypervisor.as_ref(), 2, 512, Box::new(serial.clone())).unwrap();
    machine
        .attach_disk(DiskImage::open(&iso, true).unwrap())
        .unwrap();
    let display = machine
        .attach_display(1024, 768, vmm_core::Graphics::Fixed)
        .unwrap();
    machine.load_firmware(&firmware).unwrap();
    let machine = machine.start().unwrap();

    // Le menu du chargeur n'apparaît que si le firmware a lancé notre pilote.
    wait_until("menu à l'écran", &serial, || {
        lit_pixels(&display.framebuffer) > 5000
    });
    assert!(!display.keyboard.is_active());

    wait_until("connexion", &serial, || serial.text().contains("login: "));
    run(&machine, &serial, "root", ":~# ");
    run(
        &machine,
        &serial,
        "modprobe -a simpledrm evdev; cat /sys/class/graphics/fb0/virtual_size; echo pret-$?",
        "pret-0",
    );
    assert!(serial.text().contains("\n1024,768"), "{}", serial.text());

    // Au clavier de l'écran : « root », puis « echo $((6*7)) >/dev/ttyS0 », en
    // disposition américaine.
    const SHIFT: u16 = 42;
    let press = |code: u16, shift: bool| {
        if shift {
            display.keyboard.send(SHIFT, true);
        }
        display.keyboard.send(code, true);
        display.keyboard.send(code, false);
        if shift {
            display.keyboard.send(SHIFT, false);
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(display.keyboard.is_active() && display.pointer.is_active());
    for code in [19, 24, 24, 20, 28] {
        press(code, false);
    }
    std::thread::sleep(Duration::from_secs(1));
    let command = [
        (18, false), // e
        (46, false), // c
        (35, false), // h
        (24, false), // o
        (57, false), // espace
        (5, true),   // $
        (10, true),  // (
        (10, true),  // (
        (7, false),  // 6
        (9, true),   // *
        (8, false),  // 7
        (11, true),  // )
        (11, true),  // )
        (52, true),  // >
        (53, false), // /
        (32, false), // d
        (18, false), // e
        (47, false), // v
        (53, false), // /
        (20, false), // t
        (20, false), // t
        (21, false), // y
        (31, true),  // S
        (11, false), // 0
        (28, false), // Entrée
    ];
    let before = serial.text().len();
    for (code, shift) in command {
        press(code, shift);
    }
    wait_until("saisie au clavier", &serial, || {
        serial.text()[before..].contains("42")
    });

    // Un déplacement (3 événements de 24 octets), puis un clic (2 événements).
    run(
        &machine,
        &serial,
        "(sleep 1; echo ecoute-$((1+1))) & head -c 120 /dev/input/event1 | \
         hexdump -v -e '24/1 \"%02x \" \"\\n\"'; echo fin-$((2+1))",
        "ecoute-2",
    );
    display.pointer.move_to(1000, 2000);
    display.pointer.button(PointerButton::Left, true);
    wait_until("souris", &serial, || serial.text().contains("fin-3"));
    let text = serial.text();
    for event in [
        "03 00 00 00 e8 03 00 00",
        "03 00 01 00 d0 07 00 00",
        "01 00 10 01 01 00 00 00",
    ] {
        assert!(text.contains(event), "{event} absent : {text}");
    }
}
