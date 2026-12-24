//! Démarre Alpine et dialogue avec son shell, comme un utilisateur.
//!
//! Exige un hyperviseur actif et les images de `scripts/fetch-alpine.ps1` et
//! `scripts/fetch-firmware.ps1` :
//! `cargo test -p vmm-cli --test alpine -- --ignored`

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
}

impl Guest {
    /// Démarre avec le noyau de l'hôte.
    fn boot(options: &[&OsStr]) -> Self {
        let images = repository().join("images/alpine");
        let kernel = images.join("vmlinuz-virt");
        let initrd = images.join("initramfs-virt");
        let boot = ["--kernel".as_ref(), kernel.as_ref(), "--initrd".as_ref()];
        Self::spawn(&[&boot, [initrd.as_ref()].as_slice(), options].concat())
    }

    /// Démarre comme un PC : le firmware UEFI cherche un système sur les disques.
    fn boot_uefi(options: &[&OsStr]) -> Self {
        let firmware = repository().join("images/firmware/CLOUDHV.fd");
        let boot = ["--firmware".as_ref(), firmware.as_ref(), "--net".as_ref()];
        Self::spawn(&[&boot, options].concat())
    }

    fn spawn(options: &[&OsStr]) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_vmm-cli"))
            .args(["boot", "--supervised"])
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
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
        Self {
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
        let mut guest = Self::boot(&[
            "--net".as_ref(),
            "--disk".as_ref(),
            disk.as_ref(),
            "--append".as_ref(),
            "root=/dev/vda rootfstype=ext4 modules=virtio_pci,virtio_blk,ext4".as_ref(),
        ]);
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
    let mut guest = Guest::boot(&["--shell".as_ref()]);
    guest.wait_for(PROMPT);
    println!("shell prêt en {:?}", started.elapsed());

    assert!(guest.run("echo $((6 * 7))-ok").contains("42-ok"));
    assert!(guest.run("uname -s").contains("Linux"));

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

struct TempDisk(PathBuf);

impl Drop for TempDisk {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_disk(test: &str) -> TempDisk {
    let name = format!("vmstudio-{test}-{}.img", std::process::id());
    let disk = TempDisk(std::env::temp_dir().join(name));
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

#[test]
#[ignore = "nécessite un hyperviseur actif, l'image Alpine, le firmware et Internet"]
fn uefi_installs_from_the_iso_then_boots_the_disk() {
    const LIVE_PROMPT: &str = "localhost:~# ";
    let disk = create_disk("uefi");
    let mut guest = Guest::boot_uefi(&[
        "--disk".as_ref(),
        disk.0.as_ref(),
        "--read-only-disk".as_ref(),
        iso().as_ref(),
    ]);
    guest.wait_for("login: ");
    guest.send("root\n");
    guest.wait_for(LIVE_PROMPT);
    guest.send(
        "printf 'auto eth0\\niface eth0 inet dhcp\\n' > /etc/network/interfaces; \
         rc-service networking start; setup-apkrepos -1; echo reseau-$?\n",
    );
    guest.wait_for("reseau-0");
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
