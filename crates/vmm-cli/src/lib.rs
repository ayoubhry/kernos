//! Interface en ligne de commande, pour tester le moteur sans l'interface graphique.

mod console;
mod dvd;
mod initrd;
mod iso;
mod nic;
pub mod remote;
mod window;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use vmm_core::net::{Mac, Service};
use vmm_core::{
    Demo, DiskImage, LinuxBoot, MAX_CPUS, Machine, SataDrive, SharedFolder, StopReason,
};
use vmm_hypervisor::{Hypervisor, platform_hypervisor};

pub use window::linux_key;

/// Codes de sortie de `boot --supervised`, en plus de 0 (VM éteinte) et de 1
/// (erreur).
pub const EXIT_REBOOT: u8 = 10;
pub const EXIT_STOPPED: u8 = 11;

#[derive(Parser)]
#[command(version, about = "Kernos en ligne de commande")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Vérifie que l'hyperviseur de l'hôte est utilisable
    Check,
    /// Exécute un petit programme invité qui écrit sur le port série
    Demo {
        #[arg(long, value_enum, default_value_t = Mode::Real)]
        mode: Mode,
        /// Mémoire de la VM, en Mio
        #[arg(long, default_value_t = 16)]
        memory: u64,
    },
    /// Crée une image disque vide ; elle ne grossit qu'au fil des écritures
    CreateDisk {
        path: PathBuf,
        /// Capacité du disque, en Mio
        #[arg(long, default_value_t = 4096)]
        size: u64,
    },
    /// Démarre un noyau Linux ou un firmware UEFI, relié à ce terminal par le
    /// port série
    Boot(Box<BootArgs>),
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    /// Mode réel 16 bits
    Real,
    /// Mode long 64 bits
    Long,
}

#[derive(Args)]
struct BootArgs {
    /// Noyau au format bzImage (vmlinuz)
    #[arg(long, required_unless_present = "firmware")]
    kernel: Option<PathBuf>,
    /// Firmware UEFI (EDK2 pour Cloud Hypervisor), à la place d'un noyau : il
    /// démarre le premier disque amorçable
    #[arg(long, conflicts_with_all = ["kernel", "initrd", "append"])]
    firmware: Option<PathBuf>,
    #[arg(long)]
    initrd: Option<PathBuf>,
    /// Lit --kernel et --initrd dans cette image ISO, boot/vmlinuz-virt par exemple
    #[arg(long, value_name = "ISO", requires = "kernel")]
    kernel_iso: Option<PathBuf>,
    /// Ouvre directement un shell BusyBox au lieu de l'init de l'initramfs
    #[arg(long, requires = "initrd")]
    shell: bool,
    /// Remplace l'init de l'initramfs par ce script shell de l'hôte
    #[arg(long, requires = "initrd", conflicts_with = "shell")]
    init_script: Option<PathBuf>,
    /// Image disque modifiable (répétable) : /dev/vda, puis /dev/vdb…
    #[arg(long)]
    disk: Vec<PathBuf>,
    /// Image en lecture seule, ISO par exemple (répétable) : après les disques,
    /// ou avant eux avec --firmware, qui démarre donc l'ISO en priorité
    #[arg(long)]
    read_only_disk: Vec<PathBuf>,
    /// Branche une carte réseau, reliée à Internet à travers l'hôte
    #[arg(long)]
    net: bool,
    /// Branche une carte réseau (répétable) : MAC,nat, puis d'éventuels ports de
    /// l'hôte à rediriger, comme tcp:127.0.0.1:2222-10.0.2.15:22 ; MAC,none pour
    /// une carte débranchée ; ou MAC,switch,ADRESSE,CLÉ pour un réseau de
    /// l'interface graphique
    #[arg(long, value_name = "CARTE", value_parser = nic::Nic::parse)]
    nic: Vec<nic::Nic>,
    /// Partage un dossier de l'hôte. Linux le monte avec
    /// `mount -t virtiofs partage /mnt` ; avec --windows, il est dans
    /// \\10.0.2.2\partage (utilisateur et mot de passe « kernos ») et demande une
    /// carte réseau reliée à Internet
    #[arg(long, value_name = "DOSSIER")]
    share: Option<PathBuf>,
    /// Interdit à la VM de modifier le dossier partagé
    #[arg(long, requires = "share")]
    share_read_only: bool,
    /// Ouvre une fenêtre avec l'écran de la VM, son clavier et sa souris
    #[arg(
        long,
        value_name = "LARGEURxHAUTEUR",
        value_parser = resolution,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "1280x800",
        requires = "firmware"
    )]
    display: Option<(u32, u32)>,
    /// Émule du matériel dont Windows a déjà les pilotes, à la place de VirtIO :
    /// disques SATA, lecteurs de DVD, réseau Intel, clavier et souris USB
    #[arg(long, requires = "firmware")]
    windows: bool,
    /// Options ajoutées à la ligne de commande du noyau
    #[arg(long, default_value = "")]
    append: String,
    /// Mémoire de la VM, en Mio
    #[arg(long, default_value_t = 512)]
    memory: u64,
    /// Nombre de processeurs de la VM
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(..=i64::from(MAX_CPUS)))]
    cpus: u32,
    /// Piloté par un autre programme : fermer l'entrée standard arrête la VM,
    /// et le code de sortie dit comment elle s'est terminée. Avec --display, ce
    /// programme montre aussi l'écran, voir `remote`
    #[arg(long, hide = true)]
    supervised: bool,
}

fn resolution(text: &str) -> Result<(u32, u32), String> {
    let parse = || {
        let (width, height) = text.split_once('x')?;
        Some((width.parse().ok()?, height.parse().ok()?))
    };
    parse().ok_or_else(|| "résolution attendue sous la forme 1280x800".to_owned())
}

/// Exécute la commande décrite par les arguments du programme.
pub fn run() -> anyhow::Result<ExitCode> {
    let hypervisor = || platform_hypervisor().context("virtualisation indisponible");
    match Cli::parse().command {
        Command::Check => println!("{} : prêt", hypervisor()?.name()),
        Command::CreateDisk { path, size } => {
            let bytes = size.checked_mul(1 << 20).context("disque trop grand")?;
            DiskImage::create(&path, bytes)
                .with_context(|| format!("création de {} impossible", path.display()))?;
        }
        Command::Demo { mode, memory } => {
            let mut machine =
                Machine::new(hypervisor()?.as_ref(), memory, Box::new(std::io::stdout()))?;
            machine.load_demo(match mode {
                Mode::Real => Demo::RealMode,
                Mode::Long => Demo::LongMode,
            })?;
            if machine.start()?.join()? == StopReason::Crashed {
                bail!("l'invité a planté (triple faute)");
            }
        }
        Command::Boot(args) => {
            let reason = boot(hypervisor()?.as_ref(), &args)?;
            if args.supervised {
                return Ok(match reason {
                    StopReason::Rebooting => EXIT_REBOOT.into(),
                    StopReason::Stopped => EXIT_STOPPED.into(),
                    _ => ExitCode::SUCCESS,
                });
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Charge le noyau, son initramfs et sa ligne de commande.
fn load_kernel(machine: &mut Machine, kernel: &Path, args: &BootArgs) -> anyhow::Result<()> {
    let read = |path: &Path| match &args.kernel_iso {
        Some(iso) => iso::read_file(iso, &path.to_string_lossy()).with_context(|| {
            format!(
                "lecture de {} dans {} impossible",
                path.display(),
                iso.display()
            )
        }),
        None => read(path),
    };
    let kernel = read(kernel)?;
    let mut initrd = args.initrd.as_deref().map(read).transpose()?;
    // Sans `reboot=acpi`, notre profil ACPI réduit fait choisir l'EFI à Linux,
    // qui plante au redémarrage faute d'en trouver un.
    let mut cmdline = String::from("console=ttyS0 quiet reboot=acpi");
    let init = match &args.init_script {
        Some(path) => Some(
            std::fs::read_to_string(path)
                .with_context(|| format!("lecture de {} impossible", path.display()))?,
        ),
        None => args.shell.then(|| initrd::SHELL_INIT.to_owned()),
    };
    if let (Some(initrd), Some(init)) = (&mut initrd, init) {
        initrd::append_init(initrd, &init);
        cmdline = format!("{cmdline} {}", initrd::INIT_ARGUMENT);
    }
    if !args.append.is_empty() {
        cmdline = format!("{cmdline} {}", args.append);
    }
    machine.load_linux(LinuxBoot {
        kernel: &kernel,
        initrd: initrd.as_deref(),
        cmdline: &cmdline,
    })?;
    Ok(())
}

fn boot(hypervisor: &dyn Hypervisor, args: &BootArgs) -> anyhow::Result<StopReason> {
    let mut dvd_starts = None;
    let mut machine = if args.windows {
        let (output, starts) = dvd::Watcher::new(std::io::stdout());
        dvd_starts = Some(starts);
        Machine::new_windows_pc(hypervisor, args.cpus, args.memory, Box::new(output))?
    } else {
        Machine::new_pc(
            hypervisor,
            args.cpus,
            args.memory,
            Box::new(std::io::stdout()),
        )?
    };
    let disks = args.disk.iter().map(|path| (path, false));
    let read_only = args.read_only_disk.iter().map(|path| (path, true));
    let mut images: Vec<_> = disks.chain(read_only).collect();
    if args.firmware.is_some() {
        // L'installateur d'Alpine prend le premier disque pour son support.
        images.sort_by_key(|&(_, read_only)| !read_only);
    }
    let mut drives = Vec::new();
    for (path, read_only) in images {
        let disk = DiskImage::open(path, read_only)
            .with_context(|| format!("ouverture du disque {} impossible", path.display()))?;
        match (args.windows, read_only) {
            (false, _) => machine.attach_disk(disk)?,
            (true, true) => drives.push(SataDrive::Dvd(disk)),
            (true, false) => drives.push(SataDrive::Disk(disk)),
        }
    }
    if !drives.is_empty() {
        machine.attach_sata(drives)?;
    }
    let mut nics = args.nic.clone();
    if args.net {
        let (mac, link) = (Mac::random(), nic::Link::Nat(Vec::new()));
        nics.insert(0, nic::Nic { mac, link });
    }
    let mut files = None;
    if let Some(path) = &args.share {
        let folder = SharedFolder::open(path, args.share_read_only)
            .with_context(|| format!("partage de {} impossible", path.display()))?;
        if !args.windows {
            machine.attach_share(folder)?;
        } else if nics.iter().any(|nic| matches!(nic.link, nic::Link::Nat(_))) {
            files = Some(file_service(folder));
        } else {
            bail!("le dossier partagé demande une carte réseau reliée à Internet");
        }
    }
    for nic in &nics {
        machine.attach_network(nic.mac, nic.link.connect(files.as_ref())?)?;
    }
    let display = args
        .display
        .map(|(width, height)| machine.attach_display(width, height))
        .transpose()?;
    let target = match (&args.firmware, &args.kernel) {
        (Some(firmware), _) => {
            machine.load_firmware(&read(firmware)?)?;
            "du firmware UEFI"
        }
        (None, Some(kernel)) => {
            load_kernel(&mut machine, kernel, args)?;
            "de Linux"
        }
        (None, None) => bail!("indiquez un noyau ou un firmware"),
    };

    // Messages sur la sortie d'erreur, pour ne pas les mêler au port série.
    // Un programme qui pilote la VM sait déjà tout cela, et par le code de sortie.
    if !args.supervised {
        eprintln!("Démarrage {target} (Ctrl+] pour forcer l'arrêt)");
    }
    let terminal = console::RawTerminal::enable();
    let running = machine.start()?;
    let control = running.control().clone();
    if let Some(starts) = dvd_starts {
        dvd::press_key(starts, control.clone())?;
    }
    if args.supervised {
        remote::report_usage(control.clone())?;
    }
    let shown = match display {
        Some(display) if args.supervised => {
            remote::serve(control, display)?;
            Ok(())
        }
        display => {
            console::forward_input(control, args.supervised)?;
            display.map_or(Ok(()), |display| window::show(&running, display))
        }
    };
    if shown.is_err() {
        running.stop()?;
    }
    let result = running.join();
    drop(terminal);
    shown?;

    let reason = result?;
    match reason {
        StopReason::Crashed => bail!("l'invité a planté (triple faute)"),
        _ if args.supervised => {}
        StopReason::PoweredOff => eprintln!("\nLa VM s'est éteinte."),
        StopReason::Rebooting => {
            eprintln!("\nLa VM demande un redémarrage ; relancez la commande.");
        }
        StopReason::Stopped => eprintln!("\nVM arrêtée de force."),
        StopReason::Halted => eprintln!("\nLe processeur de la VM est arrêté."),
    }
    Ok(reason)
}

/// Windows lit le dossier partagé par le réseau, avec le client qu'il contient déjà.
fn file_service(folder: SharedFolder) -> Service {
    let server = vmm_smb::FileServer::new(folder);
    Arc::new(move |stream| {
        // Une erreur ne fait que couper cette connexion : Windows la rouvrira.
        let _ = server.serve(stream);
    })
}

fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("lecture de {} impossible", path.display()))
}
