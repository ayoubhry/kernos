//! Démarre Alpine et dialogue avec son shell, comme un utilisateur.
//!
//! Exige un hyperviseur actif et l'image de `scripts/fetch-alpine.ps1` :
//! `cargo test -p vmm-cli --test alpine -- --ignored`

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use vmm_cli::remote::{self, Event, Input, Transfer};
use vmm_cli::usb;
use vmm_core::DiskImage;
use vmm_core::net::{Mac, NetworkSettings, Subnet, Switch};
use vmm_lab::{Kind, Lab, Outcome, Record, Session, Vm};

/// Silence de la VM au-delà duquel le test échoue.
// Large : un PC sur batterie peut être plusieurs fois plus lent.
const TIMEOUT: Duration = Duration::from_secs(120);
/// Durée maximale d'une étape : un téléchargement dépend de la connexion.
const LONGEST_STEP: Duration = Duration::from_secs(900);
/// Invite du shell de secours, puis celle du système installé.
const PROMPT: &str = "~ # ";
const INSTALLED_PROMPT: &str = "kernos:~# ";
/// Réussit si le noyau ne s'est plaint de rien.
const QUIET_KERNEL: &str = "! dmesg | grep -iE 'bug|stall|error|timed? ?out|hung|reset'";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Guest {
    process: Child,
    options: Vec<OsString>,
    /// Fermer ce tube arrête la VM, comme le fait l'interface graphique.
    input: Option<ChildStdin>,
    output: Receiver<Vec<u8>>,
    /// Sortie reçue mais pas encore examinée.
    pending: String,
    /// Dernière mesure de ce que la VM a consommé.
    usage: Arc<Mutex<Option<Event>>>,
    transfer: Arc<Mutex<Option<Transfer>>>,
    /// Dernière nouvelle d'une clé USB.
    usb: Arc<Mutex<Option<Event>>>,
    /// Nombre d'appels à `check`.
    checks: u32,
}

impl Guest {
    /// Démarre avec le noyau de l'hôte.
    fn boot(options: &[&OsStr]) -> Self {
        let iso = iso();
        let boot = [
            "--kernel-iso".as_ref(),
            iso.as_ref(),
            "--kernel".as_ref(),
            "boot/vmlinuz-virt".as_ref(),
            "--initrd".as_ref(),
            "boot/initramfs-virt".as_ref(),
        ];
        Self::spawn(&[&boot, options].concat())
    }

    /// Démarre comme un PC : le firmware UEFI cherche un système sur les disques.
    fn boot_uefi(options: &[&OsStr]) -> Self {
        let boot = ["--uefi".as_ref(), "--net".as_ref()];
        let cpus = ["--cpus".as_ref(), "2".as_ref()];
        Self::spawn(&[&boot, cpus.as_slice(), options].concat())
    }

    fn spawn<T: AsRef<OsStr>>(options: &[T]) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_vmm-cli"))
            .args(["boot", "--supervised"])
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = process.stdout.take().unwrap();
        let (tx, output) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = stdout.read(&mut buffer) {
                if tx.send(buffer[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let stderr = BufReader::new(process.stderr.take().unwrap());
        let usage = Arc::new(Mutex::new(None));
        let latest = usage.clone();
        let transfer = Arc::new(Mutex::new(None));
        let news = transfer.clone();
        let usb = Arc::new(Mutex::new(None));
        let plugged = usb.clone();
        std::thread::spawn(move || {
            for line in stderr.lines().map_while(Result::ok) {
                match Event::parse(&line) {
                    Some(event @ Event::Usage { .. }) => *latest.lock().unwrap() = Some(event),
                    Some(Event::Transfer(transfer)) => *news.lock().unwrap() = Some(transfer),
                    Some(
                        event @ (Event::UsbPlugged(_)
                        | Event::UsbReleased(_)
                        | Event::UsbFailed
                        | Event::PauseRefused),
                    ) => *plugged.lock().unwrap() = Some(event),
                    Some(_) => {}
                    None => eprintln!("{line}"),
                }
            }
        });
        Self {
            options: options.iter().map(|option| option.into()).collect(),
            usage,
            transfer,
            usb,
            input: process.stdin.take(),
            process,
            output,
            pending: String::new(),
            checks: 0,
        }
    }

    /// Attend `text` et renvoie tout ce qui le précède.
    fn wait_for(&mut self, text: &str) -> String {
        let deadline = Instant::now() + LONGEST_STEP;
        loop {
            if let Some(at) = self.pending.find(text) {
                let rest = self.pending.split_off(at + text.len());
                let mut before = std::mem::replace(&mut self.pending, rest);
                before.truncate(at);
                return before;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left.min(TIMEOUT)) {
                Ok(bytes) => self.pending.push_str(&String::from_utf8_lossy(&bytes)),
                Err(_) => panic!("« {text} » jamais reçu ; sortie : {:?}", self.pending),
            }
        }
    }

    fn send(&mut self, input: &str) {
        let messages = input.bytes().map(Input::Serial);
        self.apply(&messages.collect::<Vec<_>>());
    }

    fn apply(&mut self, inputs: &[Input]) {
        let bytes: Vec<u8> = inputs.iter().flat_map(|input| input.encode()).collect();
        let pipe = self.input.as_mut().unwrap();
        pipe.write_all(&bytes).unwrap();
        pipe.flush().unwrap();
    }

    /// Copie des fichiers dans la VM par le lien de son bureau.
    fn send_files(&mut self, paths: &[&Path]) -> Transfer {
        *self.transfer.lock().unwrap() = None;
        let inputs = paths.iter().flat_map(|path| remote::send_file(path));
        self.apply(&inputs.collect::<Vec<_>>());
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match *self.transfer.lock().unwrap() {
                None | Some(Transfer::Sending(_)) => {}
                Some(end) => return end,
            }
            assert!(Instant::now() < deadline, "fichier jamais arrivé");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Attend que la clé d'essai soit branchée, ou rendue au PC.
    fn wait_for_usb(&self, wanted: Event) {
        let deadline = Instant::now() + TIMEOUT;
        while *self.usb.lock().unwrap() != Some(wanted) {
            assert!(Instant::now() < deadline, "{wanted:?} jamais reçu");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Exécute une commande et renvoie sa sortie, écho compris.
    fn run(&mut self, command: &str) -> String {
        self.send(&format!("{command}\n"));
        self.wait_for(PROMPT)
    }

    /// Attend une mesure faite après cet appel.
    fn measure(&self) -> (Duration, vmm_core::Usage, u64) {
        *self.usage.lock().unwrap() = None;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(Event::Usage { at, total, memory }) = *self.usage.lock().unwrap() {
                return (at, total, memory);
            }
            assert!(Instant::now() < deadline, "aucune mesure reçue");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Exécute une commande, qui doit réussir, après une éventuelle reprise : la
    /// console répète alors ce qu'elle avait déjà montré.
    fn check(&mut self, command: &str) -> String {
        self.checks += 1;
        let number = self.checks;
        self.send(&format!("{command}; echo code-$?-$(({number} + 0))=\n"));
        let output = self.wait_for(&format!("-{number}="));
        assert!(output.ends_with("code-0"), "{command} : {output}");
        output
    }

    /// Met la VM en pause dans ce fichier, donné par `--state`, puis la reprend dans
    /// un autre processus.
    fn pause_and_resume(mut self, state: &Path) -> Self {
        self.apply(&[Input::Pause]);
        let (checks, options) = (self.checks, self.options.clone());
        let started = Instant::now();
        assert_eq!(self.wait_for_exit(), i32::from(vmm_cli::EXIT_PAUSED));
        let size = std::fs::metadata(state).unwrap().len() >> 20;
        println!("pause : {size} Mio en {:?}", started.elapsed());
        std::thread::sleep(Duration::from_secs(1));
        let mut guest = Self::spawn(&options);
        guest.checks = checks;
        guest
    }

    /// Attend que la VM s'éteigne d'elle-même, sans erreur.
    fn wait_for_shutdown(self) {
        assert_eq!(self.wait_for_exit(), 0);
    }

    /// Attend la fin de la VM et renvoie son code de sortie.
    fn wait_for_exit(mut self) -> i32 {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                return status.code().unwrap();
            }
            assert!(Instant::now() < deadline, "la VM ne s'éteint pas");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Démarre le système installé sur `disk` et ouvre une session.
    fn boot_installed(disk: &Path) -> Self {
        Self::boot_installed_with(disk, &[])
    }

    fn boot_installed_with(disk: &Path, options: &[&OsStr]) -> Self {
        Self::boot_networked(disk, &[&["--net".as_ref()], options].concat())
    }

    fn boot_networked(disk: &Path, options: &[&OsStr]) -> Self {
        let system = [
            "--disk".as_ref(),
            disk.as_ref(),
            "--append".as_ref(),
            "root=/dev/vda rootfstype=ext4 modules=virtio_pci,virtio_blk,ext4".as_ref(),
        ];
        let mut guest = Self::boot(&[&system, options].concat());
        guest.wait_for("login: ");
        guest.send("root\n");
        guest.wait_for(INSTALLED_PROMPT);
        guest
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        // Sans effet si la VM s'est déjà éteinte.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn alpine_shell_is_interactive() {
    let started = Instant::now();
    let mut guest = Guest::boot(&["--shell".as_ref(), "--cpus".as_ref(), "4".as_ref()]);
    guest.wait_for(PROMPT);
    println!("shell prêt en {:?}", started.elapsed());

    assert!(guest.run("echo $((6 * 7))-ok").contains("42-ok"));
    assert!(guest.run("uname -s").contains("Linux"));

    // Les quatre processeurs démarrent, et chacun travaille.
    assert!(guest.run("echo cpus=$(nproc)=").contains("cpus=4="));
    guest.run(
        "for i in 1 2 3 4; do \
         (n=0; while [ $n -lt 300000 ]; do n=$((n + 1)); done) & done; wait",
    );
    // Au moins 0,1 s de calcul sur chacun.
    let busy =
        guest.run("echo actifs=$(busybox awk '/^cpu[0-9]/ && $2 >= 10' /proc/stat | wc -l)=");
    assert!(busy.contains("actifs=4="), "{busy}");

    // Ils forment une seule puce.
    let package = guest.run("echo puces=$(grep 'physical id' /proc/cpuinfo | sort -u | wc -l)=");
    assert!(package.contains("puces=1="), "{package}");

    // Une saisie bien plus longue que la FIFO de 64 octets arrive entière.
    let long = "abcdefghij".repeat(40);
    assert!(guest.run(&format!("echo {long} | wc -c")).contains("401"));

    // L'horloge de l'invité suit celle de l'hôte.
    let date = guest.run("echo date=$(date +%s)=");
    let seconds: u64 = date.rsplit("date=").next().unwrap()[..10].parse().unwrap();
    let host = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    assert!(host.as_secs().abs_diff(seconds) <= 3, "date : {date}");

    // Les minuteries de l'invité avancent à la bonne vitesse.
    let before = Instant::now();
    guest.run("sleep 2");
    let elapsed = before.elapsed().as_secs_f64();
    assert!((1.9..3.0).contains(&elapsed), "sleep 2 a duré {elapsed} s");

    // Ctrl+C interrompt le programme au premier plan. C'est lui qui affiche
    // « pret » : on est ainsi sûr qu'il a déjà pris la main sur le terminal.
    guest.send("sh -c 'echo pret; exec sleep 60'\n");
    guest.wait_for("pret\r\n");
    guest.send("\x03");
    guest.wait_for(PROMPT);

    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Une clé se branche, sert et se retire pendant que la VM tourne.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn a_usb_stick_is_used_while_running() {
    const NUMBER: u32 = u32::MAX;
    let (disk, stick) = (install("usb"), create_disk("cle"));
    let state = TempDisk(disk.0.with_extension("pause"));
    let options = ["--state".as_ref(), state.0.as_ref()];
    let mut guest = Guest::boot_installed_with(&disk.0, &options);
    guest.check("modprobe -a xhci_pci usb_storage sd_mod; mkdir -p /mnt/cle; dmesg -c > /dev/null");
    let plug: Vec<_> = remote::plug_usb(&usb::image(&stick.0)).collect();
    let present = "until [ -b /dev/sda ]; do sleep 0.1; done";
    let absent = "until [ ! -b /dev/sda ]; do sleep 0.1; done";

    guest.apply(&plug);
    guest.wait_for_usb(Event::UsbPlugged(NUMBER));
    let size = guest.check(&format!(
        "{present}; echo taille=$(cat /sys/block/sda/size)="
    ));
    assert!(size.contains("taille=2097152="), "{size}");
    let speed = guest.check(
        "mkfs.ext4 -q /dev/sda && mount /dev/sda /mnt/cle && head -c 300000000 /dev/urandom > a && \
         time sh -c 'cp a /mnt/cle/a && sync' && md5sum a | sed s,a$,/mnt/cle/a, > a.md5",
    );
    println!("300 Mo vers la clé : {speed}");
    guest.check("echo 3 > /proc/sys/vm/drop_caches; time md5sum -c a.md5");

    // Une clé branchée empêche la pause, sans gêner la VM.
    guest.apply(&[Input::Pause]);
    guest.wait_for_usb(Event::PauseRefused);
    guest.check("umount /mnt/cle");
    guest.apply(&[Input::UnplugUsb(NUMBER)]);
    guest.wait_for_usb(Event::UsbReleased(NUMBER));
    guest.check(absent);

    // Les prises marchent encore après une pause, et la clé a tout gardé.
    let mut guest = guest.pause_and_resume(&state.0);
    guest.apply(&plug);
    guest.wait_for_usb(Event::UsbPlugged(NUMBER));
    guest.check(&format!(
        "{present}; mount /dev/sda /mnt/cle && md5sum -c a.md5"
    ));
    guest.check(QUIET_KERNEL);

    // Retirée sans prévenir : la VM continue.
    guest.apply(&[Input::UnplugUsb(NUMBER)]);
    guest.wait_for_usb(Event::UsbReleased(NUMBER));
    guest.check(&format!("{absent}; umount /mnt/cle"));
    guest.apply(&remote::plug_usb("file absent").collect::<Vec<_>>());
    guest.wait_for_usb(Event::UsbFailed);
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Android de Google : son système, ses données et l'image tiennent dans un seul fichier.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn one_file_is_seen_as_three_disks() {
    const MIB: u64 = 1 << 20;
    const IMAGE: u64 = 5 * MIB + 512;
    let file = create_disk("trois");
    let mut disk = DiskImage::open(&file.0, false).unwrap();
    for (at, text) in [
        (0, b"systeme"),
        (100 * MIB, b"image.."),
        (106 * MIB, b"donnees"),
    ] {
        disk.write_at(at, text).unwrap();
    }
    drop(disk);
    let mut guest = Guest::boot(&[
        "--shell".as_ref(),
        "--disk".as_ref(),
        file.0.as_ref(),
        "--split-disk=100".as_ref(),
        format!("--split-image={IMAGE}").as_ref(),
    ]);
    guest.wait_for(PROMPT);
    guest.run("modprobe virtio_pci; modprobe virtio_blk; sleep 1");
    let data = 1024 * MIB - 106 * MIB;
    for (name, text, size) in [
        ("vda", "systeme", 100 * MIB),
        ("vdb", "donnees", data),
        ("vdc", "image..", IMAGE),
    ] {
        guest.check(&format!("[ $(head -c 7 /dev/{name}) = {text} ]"));
        let sectors = size / 512;
        guest.check(&format!("[ $(cat /sys/block/{name}/size) = {sectors} ]"));
    }
    guest.check("echo ecrit | dd of=/dev/vdb conv=fsync");
    drop(guest);
    let mut text = [0; 5];
    let mut disk = DiskImage::open(&file.0, false).unwrap();
    disk.read_at(106 * MIB, &mut text).unwrap();
    assert_eq!(&text, b"ecrit");
}

/// Les mesures suivent ce que fait vraiment l'invité.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn usage_follows_the_guest() {
    const MIB: u64 = 1 << 20;
    let disk = create_disk("mesures");
    let mut guest = Guest::boot(&[
        "--shell".as_ref(),
        "--cpus".as_ref(),
        "2".as_ref(),
        "--disk".as_ref(),
        disk.0.as_ref(),
    ]);
    guest.wait_for(PROMPT);
    // Nombre moyen de processeurs occupés entre deux mesures.
    let load = |(from, before, _): (Duration, vmm_core::Usage, u64),
                (to, after, _): (Duration, vmm_core::Usage, u64)| {
        (after.cpu - before.cpu).as_secs_f64() / (to - from).as_secs_f64()
    };

    let start = guest.measure();
    std::thread::sleep(Duration::from_secs(4));
    let idle = guest.measure();
    println!("au repos : {:.3}, {} Mio", load(start, idle), idle.2 / MIB);
    assert!(load(start, idle) < 0.2);

    guest.send("while :; do :; done\n");
    let start = guest.measure();
    std::thread::sleep(Duration::from_secs(4));
    let busy = guest.measure();
    println!("une boucle : {:.3}", load(start, busy));
    assert!((0.8..1.2).contains(&load(start, busy)));
    guest.send("\x03");
    guest.wait_for(PROMPT);

    let (_, before, _) = guest.measure();
    guest.run("modprobe virtio_pci; modprobe virtio_blk; sleep 1");
    guest.run("dd if=/dev/zero of=/dev/vda bs=1M count=100 conv=fsync");
    guest.run("echo 3 > /proc/sys/vm/drop_caches; dd if=/dev/vda of=/dev/null bs=1M count=50");
    let (_, after, _) = guest.measure();
    let written = (after.disk_written - before.disk_written) / MIB;
    let read = (after.disk_read - before.disk_read) / MIB;
    println!("écrit {written} Mio, lu {read} Mio");
    // Linux lit un peu plus loin que demandé.
    assert!((100..=101).contains(&written) && (50..=70).contains(&read));

    // La mémoire que l'invité remplit est prise sur celle de l'hôte.
    guest.run("mkdir -p /m; mount -t tmpfs none /m; dd if=/dev/zero of=/m/a bs=1M count=200");
    let full = guest.measure();
    println!("mémoire : {} puis {} Mio", idle.2 / MIB, full.2 / MIB);
    assert!(full.2 >= idle.2 + 150 * MIB);

    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

struct TempDisk(PathBuf);

impl Drop for TempDisk {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_disk(test: &str) -> TempDisk {
    let name = format!("vmstudio-{test}-{}.img", std::process::id());
    let disk = TempDisk(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
    let created = Command::new(env!("CARGO_BIN_EXE_vmm-cli"))
        .args(["create-disk", "--size", "1024"])
        .arg(&disk.0)
        .status()
        .unwrap();
    assert!(created.success());
    disk
}

fn iso() -> PathBuf {
    std::fs::read_dir(repository().join("images/alpine"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension() == Some("iso".as_ref()))
        .expect("ISO Alpine requise")
}

/// Installe Alpine sur un disque temporaire.
fn install(test: &str) -> TempDisk {
    let disk = create_disk(test);
    let mut installer = Guest::boot(&[
        "--init-script".as_ref(),
        repository().join("scripts/alpine-install.sh").as_ref(),
        "--disk".as_ref(),
        disk.0.as_ref(),
        "--read-only-disk".as_ref(),
        iso().as_ref(),
    ]);
    installer.wait_for("INSTALLATION REUSSIE");
    installer.wait_for_shutdown();
    disk
}

#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn installed_alpine_keeps_its_data() {
    let disk = install("persistance");

    let mut guest = Guest::boot_installed(&disk.0);
    guest.send("echo premier > /root/a; reboot\n");
    assert_eq!(guest.wait_for_exit(), i32::from(vmm_cli::EXIT_REBOOT));

    let mut guest = Guest::boot_installed(&disk.0);
    guest.input = None;
    assert_eq!(guest.wait_for_exit(), i32::from(vmm_cli::EXIT_STOPPED));

    // Coupure brutale, juste après une écriture synchronisée.
    let mut guest = Guest::boot_installed(&disk.0);
    guest.send("cat /root/a; echo second > /root/b; sync; echo ecrit-$?\n");
    guest.wait_for("premier\r\n");
    guest.wait_for("ecrit-0");
    drop(guest);

    let mut guest = Guest::boot_installed(&disk.0);
    guest.send("cat /root/a /root/b; poweroff\n");
    guest.wait_for("premier\r\nsecond\r\n");
    guest.wait_for_shutdown();
}

/// Un instantané : une couche posée sur le disque installé.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn snapshot_survives_power_cuts() {
    let base = install("instantane");
    let before = std::fs::read(&base.0).unwrap();
    let layer = TempDisk(base.0.with_extension("couche"));
    DiskImage::create_layer(&layer.0, &base.0).unwrap();

    // Deux coupures brutales, la seconde en pleine écriture.
    let mut guest = Guest::boot_installed(&layer.0);
    guest.send(
        "head -c 60000000 /dev/urandom > a; cp -r /lib/apk copie; rm /etc/motd; \
         md5sum a > a.md5; sync; echo ecrit-$?\n",
    );
    guest.wait_for("ecrit-0");
    drop(guest);
    let mut guest = Guest::boot_installed(&layer.0);
    guest.send(
        "md5sum -c a.md5; dd if=/dev/urandom of=b bs=1M count=600 & sleep 1; echo debut-$?\n",
    );
    guest.wait_for("a: OK");
    guest.wait_for("debut-0");
    drop(guest);
    let mut guest = Guest::boot_installed(&layer.0);
    guest.send("md5sum -c a.md5; diff -r /lib/apk copie; echo copie-$?; dmesg | grep -c 'EXT4-fs error'; poweroff\n");
    guest.wait_for("a: OK");
    guest.wait_for("copie-0\r\n0\r\n");
    guest.wait_for_shutdown();
    assert!(std::fs::read(&base.0).unwrap() == before, "base modifiée");

    // Retour à l'instantané : rien de tout cela n'a existé.
    std::fs::remove_file(&layer.0).unwrap();
    DiskImage::create_layer(&layer.0, &base.0).unwrap();
    let mut guest = Guest::boot_installed(&layer.0);
    guest.send("ls a; test -s /etc/motd; echo motd-$?; echo garde > c; poweroff\n");
    guest.wait_for("No such file");
    guest.wait_for("motd-0");
    guest.wait_for_shutdown();

    // Suppression de l'instantané : ses blocs rejoignent le disque.
    DiskImage::merge_into_parent(&layer.0).unwrap();
    let mut guest = Guest::boot_installed(&layer.0);
    guest.send("cat c; poweroff\n");
    guest.wait_for("garde\r\n");
    guest.wait_for_shutdown();
}

struct TempFolder(PathBuf);

impl TempFolder {
    fn new(test: &str) -> Self {
        let name = format!("vmstudio-{test}-{}-partage", std::process::id());
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn shared_folder_works_both_ways() {
    let disk = install("partage");
    let folder = TempFolder::new("dossier");
    let shared = folder.0.as_path();
    // 40 Mio dont chaque octet dépend de la position.
    let large: Vec<u8> = (0..10u32 << 20)
        .flat_map(|i| i.wrapping_mul(0x9E37_79B1).to_le_bytes())
        .collect();
    std::fs::write(shared.join("grand"), &large).unwrap();
    std::fs::write(shared.join("été.txt"), "bonjour de l'hote\n").unwrap();

    let share = ["--share".as_ref(), shared.as_os_str()];
    let cpus = ["--cpus".as_ref(), "4".as_ref()];
    let mut guest = Guest::boot_installed_with(&disk.0, &[share, cpus].concat());
    let mut check = |command: &str| {
        guest.send(&format!("{command}; echo code-$?=\n"));
        guest.wait_for("code-0=");
        guest.wait_for("# ");
    };
    check("cd /mnt/partage && grep -q hote ?t?.txt");
    check(
        "cmp grand grand && cp grand copie && sync && echo 3 > /proc/sys/vm/drop_caches && cmp grand copie",
    );
    assert!(std::fs::read(shared.join("copie")).unwrap() == large);

    check("mkdir -p a/b && echo un > a/b/f && echo deux >> a/b/f && mv a/b/f a/g && rmdir a/b");
    assert_eq!(std::fs::read(shared.join("a/g")).unwrap(), b"un\ndeux\n");
    check(
        "truncate -s 3 a/g && touch -d '2001-02-03 04:05:06' a/g && [ $(stat -c %s-%Y a/g) = 3-981173106 ]",
    );
    check("exec 3<>a/ouvert && rm a/ouvert && echo reste >&3 && exec 3>&- && [ ! -e a/ouvert ]");
    check("cp -r /etc/init.d a/ && diff -r /etc/init.d a/init.d; ! ln -s /etc a/lien");
    check(
        "for i in 1 2 3 4; do (for j in $(seq 150); do echo $i > a/$i-$j; done) & done; wait; [ $(ls a | grep -c -) = 600 ]",
    );
    check("rm -r a && [ ! -e a ]");
    assert!(!shared.join("a").exists());

    // Une modification de l'hôte se voit, même dans un fichier déjà lu.
    check("cat ?t?.txt");
    std::fs::write(shared.join("été.txt"), "nouveau texte, plus long\n").unwrap();
    std::fs::write(shared.join("tardif"), "").unwrap();
    check("sleep 2; grep -q nouveau ?t?.txt && [ -e tardif ] && df . | grep -q partage");
    guest.send("poweroff\n");
    guest.wait_for_shutdown();

    let options = [&share, ["--share-read-only".as_ref()].as_slice()].concat();
    let mut guest = Guest::boot_installed_with(&disk.0, &options);
    guest.send(
        "cd /mnt/partage; cat tardif; rm tardif; echo x > y; mkdir z; ls | wc -l; cd; poweroff\n",
    );
    let output = guest.wait_for("\n4\r\n");
    assert_eq!(
        output.matches("Read-only file system").count(),
        3,
        "{output}"
    );
    guest.wait_for_shutdown();

    // Sans partage, le démarrage ne change pas.
    let mut guest = Guest::boot_installed(&disk.0);
    guest.send("ls /mnt | wc -l; poweroff\n");
    guest.wait_for("\n0\r\n");
    guest.wait_for_shutdown();
}

#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn installed_alpine_downloads_packages() {
    let disk = install("reseau");
    let inbox = TempFolder::new("depot");
    let mut option = OsString::from("--inbox=");
    option.push(&inbox.0);
    let mut guest = Guest::boot_installed_with(&disk.0, &[&option]);
    guest.send(
        "ping -c 1 10.0.2.2 && apk update && apk add curl && curl -sI https://alpinelinux.org | head -1; echo fin-$?\n",
    );
    let output = guest.wait_for("fin-0");
    assert!(output.contains("OK: "), "{output}");
    assert!(output.contains("HTTP/"), "{output}");
    // La VM dépose ensuite des fichiers sur l'hôte, sans dossier partagé.
    let commands = [
        "curl -s http://10.0.2.2 | grep -q Kernos",
        "F=$(printf '/tmp/\\303\\251t\\303\\251 1.bin')",
        "dd if=/dev/urandom of=\"$F\" bs=1M count=40 2> /dev/null",
        "sha256sum \"$F\" | cut -c 1-64 > /tmp/empreinte",
        "curl -sf -T \"$F\" http://10.0.2.2/",
        "curl -sf -T /tmp/empreinte http://10.0.2.2/",
        "! curl -sf -H 'Origin: http://ailleurs' -T /tmp/empreinte http://10.0.2.2/",
    ];
    let started = Instant::now();
    commands
        .iter()
        .for_each(|command| drop(guest.check(command)));
    println!("dépôt : {:?}", started.elapsed());
    let hash = Command::new("certutil")
        .arg("-hashfile")
        .arg(inbox.0.join("été 1.bin"))
        .arg("SHA256")
        .output()
        .unwrap();
    let expected = std::fs::read_to_string(inbox.0.join("empreinte")).unwrap();
    assert!(String::from_utf8_lossy(&hash.stdout).contains(expected.trim()));
    assert_eq!(std::fs::read_dir(&inbox.0).unwrap().count(), 2);
    guest.wait_for(INSTALLED_PROMPT);
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Le pilote de Linux joue un son dont la carte ne perd ni ne change un octet,
/// avec chacun des deux genres d'interruptions.
#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn sound_reaches_the_host_untouched() {
    let disk = install("son");
    let recording = TempDisk(disk.0.with_extension("wav"));
    let mut option = OsString::from("--sound=");
    option.push(&recording.0);
    let mut guest = Guest::boot_installed_with(&disk.0, &[&option]);
    // Trois secondes de son, que l'hôte sait refaire.
    guest.send("apk add alsa-utils && seq 200000 | head -c 576000 > son; echo pret-$?\n");
    guest.wait_for("pret-0");
    // Windows n'utilise que la ligne PCI ; Linux préfère MSI.
    for (msi, interrupt) in [(1, "PCI-MSI"), (0, "IO-APIC")] {
        guest.send(&format!(
            "modprobe -r snd_hda_intel; modprobe snd_hda_intel enable_msi={msi}; sleep 1; \
             aplay -l; time aplay -D hw:0,0 -t raw -f S16_LE -r 48000 -c 2 son; echo joue-$?; \
             grep snd_hda /proc/interrupts; dmesg | grep -iE 'hda|irq 16'; echo fin-$((40 + 2))\n"
        ));
        let output = guest.wait_for("fin-42");
        println!("{output}");
        assert!(output.contains("joue-0"), "{output}");
        assert!(output.contains(interrupt), "{output}");
        assert!(output.contains("real\t0m 3."), "{output}");
        assert!(!output.contains("timeout"), "{output}");
    }
    guest.send("poweroff\n");
    guest.wait_for_shutdown();

    let text: String = (1..=200_000).map(|i| format!("{i}\n")).collect();
    let expected = &text.as_bytes()[..576_000];
    let recorded = std::fs::read(&recording.0).unwrap();
    let plays: Vec<_> = (44..recorded.len())
        .step_by(4)
        .filter(|&at| recorded[at..].starts_with(expected))
        .collect();
    assert_eq!(plays.len(), 2, "{} octets reçus", recorded.len());
}

/// Le pilote Vulkan de Mesa dessine avec chaque carte graphique de l'hôte.
#[test]
#[ignore = "nécessite aussi une carte graphique avec Vulkan, et Internet"]
fn linux_draws_with_vulkan() {
    let libraries = repository().join("3d");
    let mut guest = Guest::boot_uefi(&[
        "--memory=2048".as_ref(),
        "--read-only-disk".as_ref(),
        iso().as_ref(),
        "--display=1024x768".as_ref(),
        "--resizable".as_ref(),
        "--acceleration".as_ref(),
        libraries.as_ref(),
        "--vulkan".as_ref(),
    ]);
    guest.wait_for("login: ");
    guest.send("root\n");
    guest.wait_for("localhost:~# ");
    guest.send(
        "printf 'auto eth0\\niface eth0 inet dhcp\\n' > /etc/network/interfaces; \
         rc-service networking start; setup-apkrepos -c -1; modprobe virtio_gpu; \
         apk add -q --no-progress vulkan-loader mesa-vulkan-virtio vkmark; echo pret-$?\n",
    );
    guest.wait_for("pret-0");
    guest.send("vkmark -L | grep -i uuid | sed 's/.*: *//' > cartes; echo liste-$?\n");
    guest.wait_for("liste-0");
    // Sur chaque carte du PC ; « vertex » et « texture » lisent la mémoire partagée.
    guest.send(
        "for carte in $(cat cartes); do vkmark --winsys headless -D $carte -b vertex:duration=1 \
         -b texture:duration=1 -b shading:duration=1 -b cube:duration=1 || echo rate; done; \
         echo fin-$((40 + 2))\n",
    );
    let output = guest.wait_for("fin-42");
    println!("{output}");
    let drawn = output.matches(" FPS: ").count();
    assert!(drawn >= 4 && drawn.is_multiple_of(4), "{output}");
    assert!(output.contains("Virtio-GPU Venus"), "{output}");
    assert!(!output.contains("\nrate"), "{output}");
    assert!(!output.contains(" FPS: 0 "), "{output}");

    // La carte n'est pas perdue en route, et un redémarrage en plein dessin aboutit.
    guest.send(
        "for carte in $(cat cartes); do vkmark --winsys headless -D $carte \
         -b shading:duration=15 || echo rate; done; echo long-$((40 + 2))\n",
    );
    let output = guest.wait_for("long-42");
    println!("{output}");
    assert!(!output.contains("\nrate"), "{output}");
    guest.send("vkmark --winsys headless -b shading:duration=60 > /dev/null &\n");
    guest.send("sleep 3; pidof vkmark && echo dessine-$?\n");
    guest.wait_for("dessine-0");
    guest.send("reboot -f\n");
    assert_eq!(guest.wait_for_exit(), i32::from(vmm_cli::EXIT_REBOOT));
}

/// Une VM Linux au travail se fige et reprend, plusieurs fois.
#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn paused_linux_resumes_where_it_was() {
    let disk = install("pause");
    let state = TempDisk(disk.0.with_extension("pause"));
    let folder = TempFolder::new("pause");
    let recording = TempDisk(disk.0.with_extension("wav"));
    let mut sound = OsString::from("--sound=");
    sound.push(&recording.0);
    let mut guest = Guest::boot_installed_with(
        &disk.0,
        &[
            "--share".as_ref(),
            folder.0.as_ref(),
            "--cpus".as_ref(),
            "4".as_ref(),
            "--memory".as_ref(),
            "1024".as_ref(),
            "--state".as_ref(),
            state.0.as_ref(),
            &sound,
        ],
    );
    guest.check("apk add alsa-utils && modprobe snd_hda_intel && head -c 960000 /dev/zero > son");
    guest.check("dmesg -c >/dev/null; head -c 100000000 /dev/urandom > a && md5sum a > a.md5");
    guest.check("exec 3>/mnt/partage/ouvert && echo avant >&3");
    guest.check("(n=0; while :; do n=$((n + 1)); echo $n > /tmp/m; mv /tmp/m /tmp/n; sleep 0.1; done) & true");
    guest.check("until [ -s /tmp/n ]; do sleep 0.1; done");
    let count = |guest: &mut Guest| -> u32 {
        let output = guest.check("echo compte=$(cat /tmp/n)=");
        output
            .rsplit("compte=")
            .next()
            .unwrap()
            .split('=')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    let mut last = count(&mut guest);
    for round in 0..4 {
        // Figée en pleine écriture, avec deux processeurs occupés.
        guest.check(
            "for i in 1 2; do (md5sum /dev/zero & echo $! >> /tmp/pids) >/dev/null; done; \
             (cp a b && cmp a b && touch copie) & \
             (aplay -D hw:0,0 -t raw -f S16_LE -r 48000 -c 2 son && touch joue) & true",
        );
        std::thread::sleep(Duration::from_millis(150 * round));
        guest = guest.pause_and_resume(&state.0);
        let next = count(&mut guest);
        assert!(!state.0.exists());
        assert!((last..last + 300).contains(&next), "{last} puis {next}");
        last = next;
        guest.check("until [ -e copie ] && [ -e joue ]; do sleep 0.2; done; rm b copie joue; kill $(cat /tmp/pids); rm /tmp/pids");
        guest.check(&format!("echo {round} >&3"));
        let started = Instant::now();
        guest.check("sleep 2");
        let elapsed = started.elapsed().as_secs_f64();
        assert!((1.9..2.6).contains(&elapsed), "sleep 2 a duré {elapsed} s");
        guest.check(
            "ping -c 1 -W 5 10.0.2.2 && wget -q -O /dev/null http://dl-cdn.alpinelinux.org/alpine/",
        );
    }
    guest.check("echo 3 > /proc/sys/vm/drop_caches; md5sum -c a.md5");
    guest.check(QUIET_KERNEL);
    let text = std::fs::read_to_string(folder.0.join("ouvert")).unwrap();
    assert_eq!(text, "avant\n0\n1\n2\n3\n");
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Les outils de Linux se servent de la puce TPM, qui garde ses clés d'un démarrage
/// à l'autre et reprend son travail après une pause.
#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn linux_uses_the_security_chip() {
    let disk = install("puce");
    let state = TempDisk(disk.0.with_extension("pause"));
    let chip = TempDisk(disk.0.with_extension("tpm"));
    // Le noyau « virt » de l'ISO n'a pas de pilote pour elle.
    let folder = TempFolder::new("puce");
    let mut guest = Guest::boot_installed_with(&disk.0, &["--share".as_ref(), folder.0.as_ref()]);
    guest.check(
        "apk add -q --no-progress linux-lts linux-firmware-none tpm2-tools tpm2-tss-tcti-device",
    );
    guest.check("cp /boot/vmlinuz-lts /boot/initramfs-lts /mnt/partage && sync");
    guest.send("poweroff\n");
    guest.wait_for_shutdown();

    let (kernel, initrd) = (folder.0.join("vmlinuz-lts"), folder.0.join("initramfs-lts"));
    let options: [&OsStr; 12] = [
        "--kernel".as_ref(),
        kernel.as_ref(),
        "--initrd".as_ref(),
        initrd.as_ref(),
        "--disk".as_ref(),
        disk.0.as_ref(),
        "--append".as_ref(),
        "root=/dev/vda rootfstype=ext4 modules=virtio_pci,virtio_blk,ext4".as_ref(),
        "--tpm".as_ref(),
        chip.0.as_ref(),
        "--state".as_ref(),
        state.0.as_ref(),
    ];
    let start = || {
        let mut guest = Guest::spawn(&options);
        guest.wait_for("login: ");
        guest.send("root\n");
        guest.wait_for(INSTALLED_PROMPT);
        guest.check("modprobe tpm_crb; ls -l /dev/tpm*");
        guest
    };
    let mut guest = start();
    guest.check("export TPM2TOOLS_TCTI=device:/dev/tpmrm0; [ $(cat /sys/class/tpm/tpm0/tpm_version_major) = 2 ]");
    guest.check("tpm2_selftest -f && tpm2_getcap properties-fixed | grep -A 2 MANUFACTURER");
    guest.check("time tpm2_createprimary -C o -G rsa2048 -c srk.ctx && tpm2_evictcontrol -C o -c srk.ctx 0x81000001");
    guest.check("echo secret | tpm2_create -C 0x81000001 -L sha256:7 -i - -u k.pub -r k.priv || tpm2_create -C 0x81000001 -i - -u k.pub -r k.priv </etc/hostname");
    guest.check("tpm2_pcrextend 8:sha256=$(sha256sum /etc/hostname | cut -d ' ' -f 1) && tpm2_pcrread sha256:8 > avant");
    let mut guest = guest.pause_and_resume(&state.0);
    guest.check("tpm2_pcrread sha256:8 | cmp - avant");
    const UNSEAL: &str =
        "tpm2_load -C 0x81000001 -u k.pub -r k.priv -c k.ctx && tpm2_unseal -c k.ctx";
    let secret = guest.check(UNSEAL);
    println!("{secret}");
    guest.send("poweroff\n");
    guest.wait_for_shutdown();

    let mut guest = start();
    guest.check("export TPM2TOOLS_TCTI=device:/dev/tpmrm0");
    guest.check("! tpm2_pcrread sha256:8 | cmp -s - avant");
    guest.check(UNSEAL);
    guest.check("dmesg | grep -i tpm; ! dmesg | grep -v 'error (256)' | grep -i 'tpm.*\\(error\\|fail\\|bug\\)'");
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Avec le démarrage sécurisé, le Linux signé de Debian démarre, et Alpine non.
#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn secure_boot_only_starts_signed_systems() {
    /// Un disque avec le chargeur, le noyau et un système réduit à un script.
    const PREPARE: &str = r#"set -e
apk add -q --no-progress dosfstools mtools binutils xz busybox-static cpio
site=http://deb.debian.org/debian
wget -q -O - $site/dists/stable/main/binary-amd64/Packages.xz | xz -dc > list
kernel=$(awk '/^Package: linux-image-amd64$/{f=1} f&&/^Depends/{print $2; exit}' list)
for package in shim-signed grub-efi-amd64-signed $kernel; do
    path=$(awk -v p=$package '/^Package: /{f=$2==p} f&&/^Filename/{print $2; exit}' list)
    wget -q -O a.deb $site/$path
    rm -f data.tar*
    ar x a.deb
    tar -xf data.tar.xz ./boot ./usr/lib/shim ./usr/lib/grub 2>/dev/null || true
done
mkdir -p root/bin root/proc root/sys
cp /bin/busybox.static root/bin/busybox
cat > root/init <<'END'
#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t securityfs sec /sys/kernel/security
dmesg | grep -iE "secure ?boot|tpm|lockdown"
echo journal=$(wc -c < /sys/kernel/security/tpm0/binary_bios_measurements)=
echo fini=$(uname -r)=
poweroff -f
END
chmod +x root/init
(cd root && find . | cpio -o -H newc --quiet | gzip) > initrd
cat > grub.cfg <<END
search --file --set=root /vmlinuz
linux /vmlinuz console=ttyS0
initrd /initrd
boot
END
mkfs.vfat -F 32 /dev/vdb >/dev/null
export MTOOLS_SKIP_CHECK=1
mmd -i /dev/vdb ::EFI ::EFI/BOOT ::EFI/debian
mcopy -i /dev/vdb usr/lib/shim/shimx64.efi.signed ::EFI/BOOT/BOOTX64.EFI
mcopy -i /dev/vdb usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed ::EFI/BOOT/grubx64.efi
mcopy -i /dev/vdb grub.cfg ::EFI/debian/grub.cfg
mcopy -i /dev/vdb boot/vmlinuz-* ::vmlinuz
mcopy -i /dev/vdb initrd ::initrd
sync
"#;
    let system = install("signature");
    let signed = create_disk("signe");
    let folder = TempFolder::new("signature");
    std::fs::write(folder.0.join("prepare.sh"), PREPARE).unwrap();
    let mut guest = Guest::boot_installed_with(
        &system.0,
        &[
            "--disk".as_ref(),
            signed.0.as_ref(),
            "--share".as_ref(),
            folder.0.as_ref(),
        ],
    );
    guest.check("sh /mnt/partage/prepare.sh");
    guest.send("poweroff\n");
    guest.wait_for_shutdown();

    let chip = TempDisk(signed.0.with_extension("tpm"));
    let disk: [&OsStr; 4] = [
        "--disk".as_ref(),
        signed.0.as_ref(),
        "--tpm".as_ref(),
        chip.0.as_ref(),
    ];
    for hardware in [&[][..], &["--windows".as_ref()]] {
        let options = [&disk[..], &["--secure-boot".as_ref()], hardware].concat();
        let mut guest = Guest::boot_uefi(&options);
        let output = guest.wait_for("fini=");
        println!("{output}");
        assert!(output.contains("Secure boot enabled"));
        assert!(!output.contains("journal=="), "aucune mesure du démarrage");
        guest.wait_for_shutdown();
    }
    let mut guest = Guest::boot_uefi(&disk);
    let output = guest.wait_for("fini=");
    assert!(!output.contains("Secure boot enabled"));
    guest.wait_for_shutdown();

    let iso = iso();
    let mut guest = Guest::boot_uefi(&[
        "--secure-boot".as_ref(),
        "--read-only-disk".as_ref(),
        iso.as_ref(),
    ]);
    guest.wait_for("Access Denied");
}

/// Le matériel d'une VM Windows, sous Linux.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn a_paused_windows_machine_resumes_where_it_was() {
    let disk = create_disk("pause-windows");
    let state = TempDisk(disk.0.with_extension("pause"));
    let clipboard = TempDisk(disk.0.with_extension("txt"));
    std::fs::write(&clipboard.0, "texte").unwrap();
    let mut shared = OsString::from("--clipboard=");
    shared.push(&clipboard.0);
    let iso = iso();
    let options: [&OsStr; 15] = [
        "--uefi".as_ref(),
        "--windows".as_ref(),
        "--display=1024x768".as_ref(),
        "--cpus".as_ref(),
        "4".as_ref(),
        "--memory".as_ref(),
        "1024".as_ref(),
        "--disk".as_ref(),
        disk.0.as_ref(),
        "--read-only-disk".as_ref(),
        iso.as_ref(),
        "--nic=52:54:00:00:09:02,nat".as_ref(),
        &shared,
        "--state".as_ref(),
        state.0.as_ref(),
    ];
    let mut guest = Guest::spawn(&options);
    guest.wait_for("login: ");
    guest.send("root\n");
    guest.wait_for("~# ");
    guest.check("dmesg -c >/dev/null; ip link set eth0 up && udhcpc -i eth0 -q");
    guest.check("head -c 100000000 /dev/urandom > /tmp/a");
    guest.check("(cat /dev/input/event* > /tmp/touches) & true");
    for round in 0..3 {
        guest.check(
            "(dd if=/tmp/a of=/dev/sda bs=1M conv=fsync && touch /tmp/ecrit) 2>/dev/null & true",
        );
        std::thread::sleep(Duration::from_millis(100 * round));
        guest = guest.pause_and_resume(&state.0);
        guest.check("until [ -e /tmp/ecrit ]; do sleep 0.2; done; rm /tmp/ecrit");
        guest.check("echo 3 > /proc/sys/vm/drop_caches; head -c 100000000 /dev/sda | cmp - /tmp/a");
        guest.check("dd if=/dev/sr0 of=/dev/null bs=1M count=30 && ping -c 1 -W 5 10.0.2.2");
        guest.check("wc -c < /tmp/touches > /tmp/avant");
        guest.apply(&[
            Input::Key(30, true),
            Input::Key(30, false),
            Input::Move(500, 700),
        ]);
        guest.check("sleep 1; [ $(wc -c < /tmp/touches) -gt $(cat /tmp/avant) ]");
        guest.check("sleep 1; [ $(nproc) = 4 ]");
    }
    guest.check(QUIET_KERNEL);
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Texte et images passent dans les deux sens, et les fichiers vers la VM, avec le
/// programme des vrais bureaux.
#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn clipboard_is_shared_both_ways() {
    let disk = install("presse-papiers");
    let clipboard = TempDisk(disk.0.with_extension("txt"));
    let long = "ligne é😀\n".repeat(100_000);
    std::fs::write(&clipboard.0, "copié avant\n").unwrap();
    let mut option = OsString::from("--clipboard=");
    option.push(&clipboard.0);
    let state = TempDisk(disk.0.with_extension("pause"));
    let options: [&OsStr; 3] = [&option, "--state".as_ref(), state.0.as_ref()];
    let mut guest = Guest::boot_installed_with(&disk.0, &options);
    let mut check = |command: &str| {
        guest.send(&format!("{command}; echo code-$((0 + $?))=\n"));
        let output = guest.wait_for(INSTALLED_PROMPT);
        assert!(output.contains("code-0="), "{output}");
        output
    };
    check("apk add spice-vdagent dbus xvfb xclip && setup-devd udev");
    // Sinon chargé au démarrage suivant.
    check("modprobe uinput");
    check("rc-service spice-vdagentd start && ls /dev/virtio-ports");
    check("export DISPLAY=:0; (Xvfb :0 >/dev/null 2>&1 &); sleep 1");
    check("until xclip -o -t TARGETS 2>&1 | grep available; do sleep 1; done");
    check("spice-vdagent");
    let paste = "timeout 20 xclip -selection clipboard -t UTF8_STRING -o";
    // Sans accent : le shell les perd à la saisie.
    let wait_for = |text| {
        format!(
            "n=0; until {paste} | grep '{text}' || [ $n = 20 ]; do sleep 1; n=$((n + 1)); done; [ $n != 20 ] || {{ grep spice /var/log/messages; false; }}"
        )
    };
    check(&wait_for("avant"));

    // Un nouveau texte sur l'hôte, long, remplace le premier.
    std::fs::write(&clipboard.0, &long).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    check(&format!("{paste} > colle; ls -l colle"));
    check("[ $(wc -c < colle) = 1300000 ] && [ $(sort -u colle | wc -l) = 1 ]");

    // Copié dans la VM : court, long, puis court de nouveau.
    let short = "de la VM : été\n";
    check(r"printf 'de la VM : \303\251t\303\251\n' > court");
    // Au-delà de 1 Mio, spice-vdagent refuse parfois le texte de xclip.
    check("head -n 60000 colle > moyen");
    let medium = "ligne é😀\n".repeat(60_000);
    for (file, expected) in [("court", short), ("moyen", &medium), ("court", short)] {
        check(&format!("sleep 1; xclip -selection clipboard -i {file}"));
        let deadline = Instant::now() + TIMEOUT;
        while std::fs::read_to_string(&clipboard.0).unwrap() != *expected {
            assert!(Instant::now() < deadline, "{file} jamais reçu");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // Le programme de la VM redémarre, comme à l'ouverture d'une session.
    check("killall spice-vdagent; sleep 1");
    std::fs::write(&clipboard.0, "après").unwrap();
    check("spice-vdagent");
    check(&wait_for("apr"));

    // Une pause ne coupe pas l'échange, même si le texte change entre-temps.
    std::fs::write(&clipboard.0, "vieux").unwrap();
    check(&wait_for("vieux"));
    let mut guest = guest.pause_and_resume(&state.0);
    guest.check(&wait_for("vieux"));
    std::fs::write(&clipboard.0, "repris").unwrap();
    guest.check(&wait_for("repris"));
    guest.check("printf retour > retour; sleep 1; xclip -selection clipboard -i retour");
    let deadline = Instant::now() + TIMEOUT;
    while std::fs::read_to_string(&clipboard.0).unwrap() != "retour" {
        assert!(
            Instant::now() < deadline,
            "texte jamais reçu après la pause"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Des fichiers, dont le nom et le contenu doivent arriver intacts.
    guest.check("killall spice-vdagent; mkdir recus; sleep 1; spice-vdagent -f /root/recus -o 0");
    guest.check("sleep 2");
    let folder = TempFolder::new("envoi");
    let (big, image) = (
        folder.0.join("gros fichier.txt"),
        folder.0.join("photo.png"),
    );
    std::fs::write(&big, "ligne\n".repeat(10_000_000)).unwrap();
    let mut pixels = b"\x89PNG\r\n\x1a\n".to_vec();
    pixels.extend((0..3_000_000_u32).map(|i| (i / 5) as u8));
    std::fs::write(&image, &pixels).unwrap();
    let started = Instant::now();
    assert_eq!(guest.send_files(&[&big, &image]), Transfer::Received);
    println!("63 Mo vers la VM en {:?}", started.elapsed());
    guest.check("yes ligne | head -n 10000000 | cmp - 'recus/gros fichier.txt'");
    assert_eq!(guest.send_files(&[&folder.0]), Transfer::Failed);

    // Une image, comparée au fichier qui vient d'arriver.
    std::fs::copy(&image, &clipboard.0).unwrap();
    guest.check("sleep 1; timeout 20 xclip -selection clipboard -t image/png -o >colle.png");
    guest.check("cmp colle.png recus/photo.png");
    guest.check("head -c 500000 recus/photo.png >b.png");
    guest.check("xclip -selection clipboard -t image/png -i b.png");
    let deadline = Instant::now() + TIMEOUT;
    while std::fs::read(&clipboard.0).unwrap() != pixels[..500_000] {
        assert!(Instant::now() < deadline, "image jamais reçue");
        std::thread::sleep(Duration::from_millis(50));
    }
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Le port série et le CD d'une VM Windows. Linux y tient le rôle du programme de
/// ce CD, avec les mêmes messages.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn clipboard_reaches_a_windows_machine_over_a_serial_port() {
    let name = format!("vmstudio-serie-{}.txt", std::process::id());
    let clipboard = TempDisk(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
    let long = "x".repeat(1 << 20);
    std::fs::write(&clipboard.0, &long).unwrap();
    let mut option = OsString::from("--clipboard=");
    option.push(&clipboard.0);
    let mut guest = Guest::boot_uefi(&[
        "--windows".as_ref(),
        "--read-only-disk".as_ref(),
        iso().as_ref(),
        &option,
    ]);
    guest.wait_for("login: ");
    guest.send("root\n");
    guest.wait_for("~# ");
    let mut check = |command: &str| {
        guest.send(&format!("{command}; echo code-$?=\n"));
        let output = guest.wait_for("code-0=");
        guest.wait_for("# ");
        output
    };
    // Le CD vient après celui d'Alpine.
    check("mount -r /dev/sr1 /mnt && ls -l /mnt && head -c 2 /mnt/kernos.exe | grep MZ");
    check("grep open=KERNOS.EXE /mnt/autorun.inf && blkid /dev/sr1 | grep KERNOS");

    // Destinataire et longueur, puis version, type, champ libre et longueur.
    let message = |kind: u8, len: u32| {
        let words = [1, len + 20, 1, kind.into(), 0, 0, len];
        let bytes = words.into_iter().flat_map(u32::to_le_bytes);
        bytes
            .map(|byte| format!("\\{byte:03o}"))
            .collect::<String>()
    };
    // Alpine y a ouvert une invite de connexion.
    check("sed -i /ttyS1/d /etc/inittab && kill -HUP 1 && sleep 1; ! fuser -k /dev/ttyS1");
    check("stty -F /dev/ttyS1 115200 raw -echo crtscts && exec 3<>/dev/ttyS1");
    // Rien avant que la VM ait parlé.
    check("timeout 1 cat <&3 >rien; [ ! -s rien ]");
    let ready = format!("{}\\001\\000\\000\\000\\040\\000\\000\\000", message(6, 8));
    check(&format!(
        "printf '{ready}' >&3; timeout 1 cat <&3 >offre; [ $(wc -c <offre) = 68 ]"
    ));
    // Un message, coupé en morceaux de 2 Kio.
    let total = long.len() + 24 + (long.len() + 24).div_ceil(2048) * 8;
    let ask = format!("{}\\001\\000\\000\\000", message(8, 4));
    let started = Instant::now();
    check(&format!(
        "printf '{ask}' >&3; head -c {total} <&3 | tr -cd x | wc -c | grep 1048576"
    ));
    println!("1 Mio vers la VM en {:?}", started.elapsed());

    let started = Instant::now();
    let give = format!("{}\\001\\000\\000\\000", message(4, 500_004));
    check(&format!(
        "(printf '{give}'; tr '\\0' y </dev/zero | head -c 500000) >&3"
    ));
    let deadline = Instant::now() + TIMEOUT;
    while std::fs::read_to_string(&clipboard.0).unwrap() != "y".repeat(500_000) {
        assert!(Instant::now() < deadline, "texte de la VM jamais reçu");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("500 ko depuis la VM en {:?}", started.elapsed());
}

/// Le matériel et le partage d'une VM Windows, avec le client SMB de Linux.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn shared_folder_is_served_over_the_network() {
    let folder = TempFolder::new("smb");
    let big: Vec<u8> = (0..20_000_000_u32).map(|i| (i / 3) as u8).collect();
    std::fs::write(folder.0.join("grand"), &big).unwrap();
    let mut guest = Guest::boot_uefi(&[
        "--windows".as_ref(),
        "--read-only-disk".as_ref(),
        iso().as_ref(),
        "--share".as_ref(),
        folder.0.as_ref(),
    ]);
    guest.wait_for("login: ");
    guest.send("root\n");
    guest.wait_for("~# ");
    let mut check = |command: &str| {
        guest.send(&format!("{command}; echo code-$?=\n"));
        guest.wait_for("code-0=");
        guest.wait_for("# ");
    };
    check("ip link set eth0 up && udhcpc -i eth0 -q && modprobe cifs");
    let options = "user=kernos,pass=kernos,vers=2.1,sec=ntlmsspi";
    check(&format!(
        "mount -t cifs //10.0.2.2/partage /mnt -o {options}"
    ));
    check("cd /mnt && cp grand /tmp/copie && cp /tmp/copie retour && sync");
    assert!(std::fs::read(folder.0.join("retour")).unwrap() == big);
    check("mkdir a && echo bonjour > a/b && mv a/b a/c && ls -l a && df .");
    let text = std::fs::read_to_string(folder.0.join("a/c")).unwrap();
    assert_eq!(text, "bonjour\n");
    check("rm -r a retour && cd && umount /mnt");
    assert!(!folder.0.join("a").exists());
}

#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn uefi_installs_from_the_iso_then_boots_the_disk() {
    const LIVE_PROMPT: &str = "localhost:~# ";
    let disk = create_disk("uefi");
    let folder = TempFolder::new("uefi");
    std::fs::write(folder.0.join("hote.txt"), "depuis l'hote").unwrap();
    let mut guest = Guest::boot_uefi(&[
        "--disk".as_ref(),
        disk.0.as_ref(),
        "--read-only-disk".as_ref(),
        iso().as_ref(),
        "--share".as_ref(),
        folder.0.as_ref(),
    ]);
    guest.wait_for("login: ");
    guest.send("root\n");
    guest.wait_for(LIVE_PROMPT);
    guest.send(
        "printf 'auto eth0\\niface eth0 inet dhcp\\n' > /etc/network/interfaces; \
         rc-service networking start; setup-apkrepos -1; echo reseau-$?\n",
    );
    guest.wait_for("reseau-0");
    guest.send(
        "mount -t virtiofs partage /mnt && cat /mnt/hote.txt; umount /mnt; echo partage-$?\n",
    );
    assert!(guest.wait_for("partage-0").contains("depuis l'hote"));
    // L'installateur officiel, sans rien d'adapté à Kernos.
    guest.send("ERASE_DISKS=/dev/vdb setup-disk -m sys -s 0 /dev/vdb; echo installation-$?\n");
    guest.wait_for("installation-0");
    guest.send("reboot\n");
    assert_eq!(guest.wait_for_exit(), i32::from(vmm_cli::EXIT_REBOOT));

    // Sans l'ISO : le noyau vient cette fois du disque.
    let mut guest = Guest::boot_uefi(&["--disk".as_ref(), disk.0.as_ref()]);
    guest.wait_for("login: ");
    guest.send("root\n");
    guest.wait_for(LIVE_PROMPT);
    guest.send("mount | grep ' / '; cd /sys/firmware/efi && pwd; cd; echo date=$(date +%s)=\n");
    let output = guest.wait_for(LIVE_PROMPT);
    assert!(output.contains("/dev/vda"), "{output}");
    assert!(output.contains("\n/sys/firmware/efi\r\n"), "{output}");
    let date = output.rsplit("date=").next().unwrap();
    let host = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let guest_seconds: u64 = date[..10].parse().unwrap();
    assert!(host.as_secs().abs_diff(guest_seconds) <= 3, "{output}");
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Option `--nic` d'une carte branchée sur `switch`.
fn card_on(switch: &Switch) -> String {
    let (address, key) = (switch.address(), switch.key());
    format!("--nic={},switch,{address},{key}", Mac::random())
}

/// Une VM sur deux réseaux, l'un sans issue et l'autre avec Internet ; sa
/// voisine sur le second seulement, avec un port redirigé.
#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et Internet"]
fn machines_on_one_network_reach_each_other() {
    let base = install("reseaux");
    let layers = ["serveur", "client"].map(|name| {
        let layer = TempDisk(base.0.with_extension(name));
        DiskImage::create_layer(&layer.0, &base.0).unwrap();
        layer
    });
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let network = |subnet: &str, internet| {
        let subnet: Subnet = subnet.parse().unwrap();
        NetworkSettings {
            subnet,
            internet,
            dhcp: Some(subnet.default_range()),
            forwards: Vec::new(),
            leases: Vec::new(),
        }
    };
    let internal = Switch::start(&network("192.168.60.0/24", false)).unwrap();
    let shared = Switch::start(&NetworkSettings {
        forwards: vec![
            format!("tcp:127.0.0.1:{port}-10.10.1.15:8080")
                .parse()
                .unwrap(),
        ],
        ..network("10.10.1.0/24", true)
    })
    .unwrap();

    let mut server = Guest::boot_networked(&layers[0].0, &[card_on(&shared).as_ref()]);
    server.send(
        "ip -4 addr show eth0; (while :; do nc -l -p 8080 -e /bin/cat; done) & echo pret-$?\n",
    );
    server.wait_for("inet 10.10.1.15/24");
    server.wait_for("pret-0");

    let cards = [card_on(&internal), card_on(&shared)];
    let mut client = Guest::boot_networked(&layers[1].0, &[cards[0].as_ref(), cards[1].as_ref()]);
    client.send(
        "for i in $(seq 20); do ip -4 addr show eth1 | grep inet && break; sleep 1; done; \
         ip -4 addr show eth0; ip route; ping -c 2 10.10.1.15; echo ping-$?\n",
    );
    client.wait_for("inet 10.10.1.16/24");
    client.wait_for("inet 192.168.60.15/24");
    let routes = client.wait_for("ping-0");
    assert!(routes.contains("default via 10.10.1.2"), "{routes}");
    assert!(!routes.contains("default via 192.168.60"), "{routes}");
    client.send(
        "head -c 50000000 /dev/urandom > a; time nc 10.10.1.15 8080 < a | cmp - a; echo copie-$?\n",
    );
    println!("{}", client.wait_for("copie-0"));
    client.send("wget -q -O /dev/null http://dl-cdn.alpinelinux.org/alpine/; echo web-$?\n");
    client.wait_for("web-0");

    // Du PC vers la VM.
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.write_all(b"depuis le PC").unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert_eq!(reply, "depuis le PC");

    // Une VM éteinte ne gêne pas l'autre ; elle retrouve ensuite son adresse.
    let saved = shared.leases();
    assert_eq!(saved.len(), 2);
    server.send("poweroff\n");
    server.wait_for_shutdown();
    client.send("ping -c 1 10.10.1.2; echo seul-$?; poweroff\n");
    client.wait_for("seul-0");
    client.wait_for_shutdown();
}

/// Une VM reçoit son adresse d'un routeur simulé et lit la page d'un serveur
/// simulé, tant qu'aucune liste de filtrage ne s'y oppose.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn a_machine_uses_the_simulated_services() {
    let disk = install("services");
    let mut lab = Lab::default();
    let mac = vmm_lab::Mac([0x52, 0x54, 0, 0, 8, 1]);
    let vm = Kind::Vm(Vm { card: Some(mac) });
    let [vm, router, server] =
        [vm, Kind::router(), Kind::server()].map(|kind| lab.topology.add(kind, 0.0, 0.0));
    lab.topology.connect(router, vm).unwrap();
    lab.topology.connect(router, server).unwrap();
    if let Kind::Server(server) = &mut lab.topology.device_mut(server).unwrap().kind {
        server.page = Some("Bonjour du labo".into());
        server.names.push(Record {
            name: "intranet.labo".into(),
            ip: "192.168.2.5".parse().unwrap(),
        });
    }
    Session::new(server).run(&mut lab, "ip 192.168.2.5/24 192.168.2.1");
    let mut console = Session::new(router);
    let mut configure = |lab: &mut Lab, lines: &str| {
        for line in lines.split(';') {
            let text = console.run(lab, line).text;
            assert!(!text.starts_with('%'), "{line} : {text}");
        }
        lab.refresh();
    };
    configure(
        &mut lab,
        "enable;conf t;ip dhcp excluded-address 192.168.1.1 192.168.1.9;ip dhcp pool LAN;\
         network 192.168.1.0/24;default-router 192.168.1.1;dns-server 192.168.2.5;\
         int g0/0;ip address 192.168.1.1/24;no shutdown;\
         int g0/1;ip address 192.168.2.1/24;no shutdown",
    );
    let wire = lab.wire();
    let switch = Switch::tapped(move |frame| wire.receive(mac, &frame)).unwrap();
    let tap = switch.tap();
    lab.wire().plug(mac, Arc::new(move |frame| tap.send(frame)));

    let card = format!("--nic={mac},switch,{},{}", switch.address(), switch.key());
    let mut guest = Guest::boot_networked(&disk.0, &[card.as_ref()]);
    guest.send("ip link set eth0 up; udhcpc -i eth0 -n -q; echo bail-$?; ip addr show eth0\n");
    guest.wait_for("bail-0");
    guest.wait_for("inet 192.168.1.10/24");
    assert_eq!(lab.vm_address(mac), Some("192.168.1.10".parse().ok()));
    guest.send("nslookup intranet.labo; wget -T 5 -qO- http://intranet.labo/; echo page-$?\n");
    let page = guest.wait_for("page-0");
    assert!(page.contains("Bonjour du labo"), "{page}");

    configure(
        &mut lab,
        "exit;access-list 100 deny tcp any host 192.168.2.5 eq 80;\
         access-list 100 permit ip any any;int g0/0;ip access-group 100 in",
    );
    guest.send("wget -T 5 -qO- http://intranet.labo/; echo bloque-$?=\n");
    guest.wait_for("bloque-1=");
    guest.send("ping -c 2 intranet.labo; echo passe-$?\n");
    guest.wait_for("passe-0");
    assert_eq!(lab.hits(router, "100").keys().count(), 2);
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Deux VM sur deux réseaux, que relient un switch et un routeur simulés.
#[test]
#[ignore = "nécessite un hyperviseur actif et l'image Alpine"]
fn machines_talk_through_the_simulated_lab() {
    let base = install("labo");
    let layers = ["a", "b"].map(|name| {
        let layer = TempDisk(base.0.with_extension(name));
        DiskImage::create_layer(&layer.0, &base.0).unwrap();
        layer
    });
    let mut lab = Lab::default();
    let macs = [1, 2].map(|number| vmm_lab::Mac([0x52, 0x54, 0, 0, 7, number]));
    let vms = macs.map(|mac| {
        let card = Some(mac);
        lab.topology.add(Kind::Vm(Vm { card }), 0.0, 0.0)
    });
    let [pc, switch, router] =
        [Kind::pc(), Kind::switch(), Kind::router()].map(|kind| lab.topology.add(kind, 0.0, 0.0));
    for (a, b) in [
        (vms[0], switch),
        (pc, switch),
        (router, switch),
        (router, vms[1]),
    ] {
        lab.topology.connect(a, b).unwrap();
    }
    Session::new(pc).run(&mut lab, "ip 192.168.1.10/24 192.168.1.1");
    let mut console = Session::new(router);
    for line in [
        "enable",
        "conf t",
        "int g0/0",
        "ip address 192.168.1.1 255.255.255.0",
        "no shutdown",
        "int g0/1",
        "ip address 192.168.2.1 255.255.255.0",
        "no shutdown",
    ] {
        console.run(&mut lab, line);
    }
    lab.refresh();
    let switches = macs.map(|mac| {
        let wire = lab.wire();
        let switch = Switch::tapped(move |frame| wire.receive(mac, &frame)).unwrap();
        let tap = switch.tap();
        lab.wire().plug(mac, Arc::new(move |frame| tap.send(frame)));
        switch
    });

    let mut guests = [0, 1].map(|index| {
        let (address, key) = (switches[index].address(), switches[index].key());
        let card = format!("--nic={},switch,{address},{key}", macs[index]);
        // Comme dans Kernos : la carte du labo s'ajoute à celle d'Internet.
        let nat = format!("--nic={},nat", Mac::random());
        let mut guest = Guest::boot_networked(&layers[index].0, &[nat.as_ref(), card.as_ref()]);
        let (own, other) = (index + 1, 2 - index);
        guest.send(&format!(
            "ip link set eth1 up; ip addr add 192.168.{own}.20/24 dev eth1; \
             ip route add 192.168.{other}.0/24 via 192.168.{own}.1; echo reglee-$?\n"
        ));
        guest.wait_for("reglee-0");
        guest
    });
    let [left, right] = &mut guests;
    left.send("ping -c 3 192.168.1.10; echo voisin-$?; ping -c 3 192.168.2.20; echo loin-$?\n");
    left.wait_for("voisin-0");
    let pings = left.wait_for("loin-0");
    assert!(pings.contains("ttl=63"), "{pings}");
    left.send("traceroute -n -w 2 -q 1 192.168.2.20; echo trajet-$?\n");
    let route = left.wait_for("trajet-0");
    assert!(route.contains("1  192.168.1.1"), "{route}");
    assert!(route.contains("2  192.168.2.20"), "{route}");
    // Rien n'écoute sur le PC simulé : le refus est immédiat.
    left.send("wget -T 5 -O /dev/null http://192.168.1.10/; echo refus-$?=\n");
    let refused = left.wait_for("refus-1=");
    assert!(refused.contains("refused"), "{refused}");

    right.send("(while :; do nc -l -p 8080 -e /bin/cat; done) & echo pret-$?\n");
    right.wait_for("pret-0");
    left.send(
        "head -c 50000000 /dev/urandom > a; time nc 192.168.2.20 8080 < a | cmp - a; echo copie-$?\n",
    );
    println!("{}", left.wait_for("copie-0"));

    // Du PC simulé vers la VM derrière le routeur.
    let echo = lab.ping(pc, Ipv4Addr::new(192, 168, 2, 20));
    assert!(
        matches!(echo.outcome, Outcome::Reply { ttl: 63, .. }),
        "{echo:?}"
    );
    assert_eq!(
        lab.vm_address(macs[1]),
        Some(Some("192.168.2.20".parse().unwrap()))
    );
    for mut guest in guests {
        guest.send("poweroff\n");
        guest.wait_for_shutdown();
    }
}
