//! Démarre Alpine et dialogue avec son shell, comme un utilisateur.
//!
//! Exige un hyperviseur actif et les images de `scripts/fetch-alpine.ps1` et
//! `scripts/fetch-firmware.ps1` :
//! `cargo test -p vmm-cli --test alpine -- --ignored`

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use vmm_cli::remote::Event;
use vmm_core::DiskImage;
use vmm_core::net::{Mac, NetworkSettings, Subnet, Switch};
use vmm_lab::{Kind, Lab, Outcome, Record, Session, Vm};

/// Silence de la VM au-delà duquel le test échoue.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Durée maximale d'une étape : un téléchargement dépend de la connexion.
const LONGEST_STEP: Duration = Duration::from_secs(900);
/// Invite du shell de secours, puis celle du système installé.
const PROMPT: &str = "~ # ";
const INSTALLED_PROMPT: &str = "kernos:~# ";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Guest {
    process: Child,
    /// Fermer ce tube arrête la VM, comme le fait l'interface graphique.
    input: Option<ChildStdin>,
    output: Receiver<Vec<u8>>,
    /// Sortie reçue mais pas encore examinée.
    pending: String,
    /// Dernière mesure de ce que la VM a consommé.
    usage: Arc<Mutex<Option<Event>>>,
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
        let firmware = repository().join("images/firmware/CLOUDHV.fd");
        let boot = ["--firmware".as_ref(), firmware.as_ref(), "--net".as_ref()];
        let cpus = ["--cpus".as_ref(), "2".as_ref()];
        Self::spawn(&[&boot, cpus.as_slice(), options].concat())
    }

    fn spawn(options: &[&OsStr]) -> Self {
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
        std::thread::spawn(move || {
            for line in stderr.lines().map_while(Result::ok) {
                match Event::parse(&line) {
                    Some(event @ Event::Usage { .. }) => *latest.lock().unwrap() = Some(event),
                    Some(_) => {}
                    None => eprintln!("{line}"),
                }
            }
        });
        Self {
            usage,
            input: process.stdin.take(),
            process,
            output,
            pending: String::new(),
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
        let pipe = self.input.as_mut().unwrap();
        pipe.write_all(input.as_bytes()).unwrap();
        pipe.flush().unwrap();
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
    let mut guest = Guest::boot_installed(&disk.0);
    guest.send(
        "ping -c 1 10.0.2.2 && apk update && apk add curl && curl -sI https://alpinelinux.org | head -1; echo fin-$?\n",
    );
    let output = guest.wait_for("fin-0");
    assert!(output.contains("OK: "), "{output}");
    assert!(output.contains("HTTP/"), "{output}");
    guest.wait_for(INSTALLED_PROMPT);
    guest.send("poweroff\n");
    guest.wait_for_shutdown();
}

/// Le matériel et le partage d'une VM Windows, avec le client SMB de Linux.
#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine et le firmware"]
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
#[ignore = "nécessite un hyperviseur actif, l'image Alpine, le firmware et Internet"]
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
    let echo = lab.ping(pc, "192.168.2.20".parse().unwrap());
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
