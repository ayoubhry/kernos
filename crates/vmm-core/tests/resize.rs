//! Écran d'une vraie VM Linux, dont l'hôte change la taille.
//!
//! Exige un hyperviseur actif et l'image de `scripts/fetch-alpine.ps1` :
//! `cargo test -p vmm-core --test resize -- --ignored`

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use vmm_core::screen::Image;
use vmm_core::{Acceleration, DiskImage, Error, Graphics, Machine, RunningMachine, SerialBuffer};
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

/// Exécute une commande et renvoie sa sortie.
fn run(machine: &RunningMachine, serial: &SerialBuffer, command: &str) -> String {
    let before = serial.text().len();
    machine
        .control()
        .send_serial(format!("{command}; echo fin-$((40 + 2))\n").as_bytes());
    wait_until(command, serial, || {
        serial.text()[before..].contains("fin-42")
    });
    serial.text()[before..].to_owned()
}

#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn linux_drives_the_card_and_follows_the_host() {
    drive_the_card(Graphics::Resizable);
}

/// La même carte, avec la 3D en plus.
#[test]
#[ignore = "nécessite aussi une carte graphique avec OpenGL"]
fn linux_drives_the_accelerated_card() {
    drive_the_card(accelerated(false));
}

/// Avec la bibliothèque et la zone partagée de Vulkan.
#[test]
#[ignore = "nécessite aussi une carte graphique avec Vulkan"]
fn linux_drives_the_card_that_offers_vulkan() {
    drive_the_card(accelerated(true));
}

fn accelerated(vulkan: bool) -> Graphics {
    Graphics::Accelerated(Acceleration {
        libraries: Path::new(env!("CARGO_MANIFEST_DIR")).join("../../3d"),
        nvidia: false,
        vulkan,
    })
}

fn drive_the_card(graphics: Graphics) {
    // Un programme ne peut avoir qu'une VM à la fois.
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock();
    let is_accelerated = matches!(graphics, Graphics::Accelerated(_));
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
    let display = machine.attach_display(1024, 768, graphics).unwrap();
    let size = display.size.clone().unwrap();
    machine.load_firmware(&firmware).unwrap();
    let machine = machine.start().unwrap();
    let image = || {
        let mut image = Image::default();
        display.framebuffer.read(&mut image);
        image
    };
    let is_lit = |image: &Image| {
        let (pixels, _) = image.pixels.as_chunks::<4>();
        pixels.iter().filter(|p| p[..3] != [0; 3]).count() > 1000
    };

    // L'image du démarrage vient du pilote UEFI fourni par la même carte.
    wait_until("menu à l'écran", &serial, || is_lit(&image()));
    wait_until("connexion", &serial, || serial.text().contains("login: "));
    machine.control().send_serial(b"root\n");
    wait_until("shell", &serial, || serial.text().contains(":~# "));
    let output = run(
        &machine,
        &serial,
        "modprobe virtio_gpu; sleep 1; ls /sys/class/drm; cat /sys/class/drm/card*-*/modes | head -1; \
         cat /proc/fb; dmesg | grep -iE 'drm|fb0|vga'",
    );
    println!("{output}");
    assert!(output.contains("\n1024x768"), "{output}");
    assert_eq!(output.contains("+virgl"), is_accelerated, "{output}");
    // Un bureau verrait sinon deux écrans.
    let cards = run(&machine, &serial, "ls -d /sys/class/drm/card? | wc -l");
    assert!(cards.contains("\n1\r"), "{cards}");
    run(&machine, &serial, "seq 500 > /dev/tty1");
    wait_until("texte à l'écran", &serial, || is_lit(&image()));

    // L'hôte change la taille : la carte prévient le noyau, qui relit les tailles
    // possibles quand un bureau les demande.
    assert_eq!(size.set(1605, 901), (1600, 900));
    let count = "sleep 1; n=$(ls /sys/class/drm/card?/device | grep ^virtio); \
                 awk \"/$n-config/\"' {print \"recu-\" ($2 + $3 > 0)}' /proc/interrupts";
    let output = run(&machine, &serial, count);
    assert!(output.contains("\nrecu-1"), "{output}");
    let modes = run(
        &machine,
        &serial,
        "cd /sys/class/drm/card*-*/; echo detect > status; head -1 modes",
    );
    assert!(modes.contains("\n1600x900"), "{modes}");

    // Le terminal reste lisible, que l'écran ait grandi ou rétréci.
    for (width, height) in [(1600, 900), (800, 600)] {
        size.set(width, height);
        run(&machine, &serial, "sleep 1; seq 500 > /dev/tty1; sleep 1");
        let shown = image();
        println!(
            "{width}x{height} : terminal de {}x{}",
            shown.width, shown.height
        );
        assert!(is_lit(&shown));
    }

    if is_accelerated {
        let refused = machine.control().pause("pause.etat".into());
        assert!(matches!(refused, Err(Error::AcceleratedPause)));
        run(&machine, &serial, "echo toujours là");
    }
}
