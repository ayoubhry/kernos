//! Interface en ligne de commande, pour tester le moteur sans l'interface graphique.

mod chip;
mod clipboard;
mod console;
mod dvd;
mod inbox;
mod initrd;
mod iso;
mod nic;
pub mod remote;
mod speaker;
pub mod usb;
mod window;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use vmm_clipboard::{Clipboard, ContentFile};
use vmm_core::net::{Mac, Service};
use vmm_core::{
    Acceleration, Demo, DiskImage, Graphics, LinuxBoot, MAX_CPUS, Machine, SataDrive, ScreenSize,
    SharedFolder, StopReason,
};
use vmm_hypervisor::{Hypervisor, platform_hypervisor};

pub use window::linux_key;

/// Codes de sortie de `boot --supervised`, en plus de 0 (VM éteinte) et de 1
/// (erreur).
pub const EXIT_REBOOT: u8 = 10;
pub const EXIT_STOPPED: u8 = 11;
pub const EXIT_PAUSED: u8 = 12;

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
    /// Crée un disque à partir d'une image qcow2 ou brute
    ConvertDisk { source: PathBuf, path: PathBuf },
    /// Ouvre une clé USB pour une VM, avec les droits d'un administrateur
    #[command(hide = true)]
    UsbOpen(usb::OpenArgs),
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
    #[arg(long, required_unless_present_any = ["uefi", "firmware"])]
    kernel: Option<PathBuf>,
    /// Démarre avec le firmware UEFI, à la place d'un noyau : il cherche un système
    /// sur les disques
    #[arg(long, group = "pc", conflicts_with_all = ["kernel", "initrd", "append"])]
    uefi: bool,
    /// Remplace le firmware UEFI de Kernos par un autre, pour Cloud Hypervisor
    #[arg(long, hide = true, group = "pc", conflicts_with_all = ["kernel", "initrd", "append"])]
    firmware: Option<PathBuf>,
    /// Active le démarrage sécurisé : seuls les systèmes signés par Microsoft
    /// démarrent
    #[arg(long, requires = "uefi")]
    secure_boot: bool,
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
    /// Présente le premier --disk comme deux disques, coupé après ce nombre de Mio :
    /// Android range ses données sur le second
    #[arg(
        long,
        value_name = "MIO",
        requires = "disk",
        conflicts_with = "windows"
    )]
    split_disk: Option<u64>,
    /// Taille en octets d'une image placée juste après cette coupure : elle devient le
    /// troisième disque, et les données commencent au Mio suivant
    #[arg(long, value_name = "OCTETS", requires = "split_disk")]
    split_image: Option<u64>,
    /// Image en lecture seule, ISO par exemple (répétable) : après les disques,
    /// ou avant eux avec --uefi, qui démarre donc l'ISO en priorité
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
    /// Reçoit les fichiers que la VM dépose sur la page http://10.0.2.2, dans ce dossier
    /// ou dans Téléchargements\Kernos. Demande une carte réseau reliée à Internet
    #[arg(long, value_name = "DOSSIER", num_args = 0..=1, require_equals = true)]
    inbox: Option<Option<PathBuf>>,
    /// Ouvre une fenêtre avec l'écran de la VM, son clavier et sa souris
    #[arg(
        long,
        value_name = "LARGEURxHAUTEUR",
        value_parser = resolution,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "1280x800",
        requires = "pc"
    )]
    display: Option<(u32, u32)>,
    /// Laisse le bureau de la VM changer la taille de l'écran, qui suit alors celle
    /// de la fenêtre. Avec --windows, il faut le programme du CD « Kernos »
    #[arg(long, requires = "display")]
    resizable: bool,
    /// Présente la souris comme un écran tactile, pour Android : le bouton droit
    /// revient en arrière et celui du milieu à l'accueil
    #[arg(long, requires = "display", conflicts_with = "windows")]
    touch: bool,
    /// Dessine les images 3D de la VM avec la carte graphique de l'hôte, grâce aux
    /// bibliothèques de ce dossier. La VM ne peut alors plus se mettre en pause
    #[arg(
        long,
        value_name = "DOSSIER",
        requires = "display",
        conflicts_with = "windows"
    )]
    acceleration: Option<PathBuf>,
    /// Sur un PC à deux cartes graphiques, prend celle de NVIDIA pour la 3D
    #[arg(long, requires = "acceleration")]
    nvidia: bool,
    /// Offre aussi Vulkan à la VM ; encore à l'essai
    #[arg(long, requires = "acceleration")]
    vulkan: bool,
    /// Branche une carte son, reliée aux haut-parleurs de l'hôte ; avec un
    /// fichier, le son y est plutôt enregistré, au format WAV
    #[arg(long, value_name = "FICHIER", num_args = 0..=1, require_equals = true)]
    sound: Option<Option<PathBuf>>,
    /// Échange le texte et les images copiés entre l'hôte et le bureau de la VM. Sous Linux,
    /// spice-vdagent doit y être installé ; avec --windows, un CD « Kernos »
    /// contient le programme à y lancer une fois. Avec un fichier, il tient lieu de
    /// presse-papiers de l'hôte
    #[arg(long, value_name = "FICHIER", num_args = 0..=1, require_equals = true)]
    clipboard: Option<Option<PathBuf>>,
    /// Émule du matériel dont Windows a déjà les pilotes, à la place de VirtIO :
    /// disques SATA, lecteurs de DVD, réseau Intel, clavier et souris USB
    #[arg(long, requires = "pc")]
    windows: bool,
    /// Branche une puce de sécurité TPM 2.0, dont ce fichier est la mémoire ; il est
    /// créé au besoin
    #[arg(long, value_name = "FICHIER")]
    tpm: Option<PathBuf>,
    /// Options ajoutées à la ligne de commande du noyau
    #[arg(long, default_value = "")]
    append: String,
    /// Mémoire de la VM, en Mio
    #[arg(long, default_value_t = 512)]
    memory: u64,
    /// Nombre de processeurs de la VM
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(..=i64::from(MAX_CPUS)))]
    cpus: u32,
    /// Fichier où la VM se met en pause. S'il existe déjà, elle y reprend au lieu
    /// de démarrer ; les autres options doivent alors être les mêmes
    #[arg(long, hide = true, value_name = "FICHIER", requires = "supervised")]
    state: Option<PathBuf>,
    /// Piloté par un autre programme, voir `remote` : fermer l'entrée standard
    /// arrête la VM, et le code de sortie dit comment elle s'est terminée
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
        Command::ConvertDisk { source, path } => DiskImage::convert(&source, &path)
            .with_context(|| format!("conversion de {} impossible", source.display()))?,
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
        Command::UsbOpen(args) => args.run()?,
        Command::Boot(args) => {
            let reason = boot(hypervisor()?.as_ref(), &args)?;
            if args.supervised {
                return Ok(match reason {
                    StopReason::Rebooting => EXIT_REBOOT.into(),
                    StopReason::Stopped => EXIT_STOPPED.into(),
                    StopReason::Paused => EXIT_PAUSED.into(),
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

/// Morceaux d'un disque de `size` octets, dans l'ordre où Android les attend : son système,
/// ses données, puis l'image à démarrer à la place du système, s'il y en a une.
fn android_disks(size: u64, system_mib: u64, image: Option<u64>) -> Vec<Range<u64>> {
    let system = system_mib.saturating_mul(1 << 20);
    let image = image.map(|len| system..system.saturating_add(len));
    let end = image.as_ref().map_or(system, |image| image.end);
    let data = end.checked_next_multiple_of(1 << 20).unwrap_or(end);
    [0..system, data..size].into_iter().chain(image).collect()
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
    let uefi = args.uefi || args.firmware.is_some();
    if uefi {
        // L'installateur d'Alpine prend le premier disque pour son support.
        images.sort_by_key(|&(_, read_only)| !read_only);
    }
    let mut drives = Vec::new();
    let mut split = args.split_disk;
    for (path, read_only) in images {
        let disk = DiskImage::open(path, read_only)
            .with_context(|| format!("ouverture du disque {} impossible", path.display()))?;
        if let Some(mib) = split.filter(|_| !read_only) {
            split = None;
            let parts = android_disks(disk.size(), mib, args.split_image);
            for part in disk.split(&parts)? {
                machine.attach_disk(part)?;
            }
            continue;
        }
        match (args.windows, read_only) {
            (false, _) => machine.attach_disk(disk)?,
            (true, true) => drives.push(SataDrive::Dvd(disk)),
            (true, false) => drives.push(SataDrive::Disk(disk)),
        }
    }
    #[cfg(windows)]
    if args.windows && (args.clipboard.is_some() || args.resizable) {
        // En dernier : les autres disques gardent leur place.
        let cd = DiskImage::from_bytes(clipboard::guest_cd(args.resizable));
        drives.push(SataDrive::Dvd(cd));
    }
    if !drives.is_empty() {
        machine.attach_sata(drives)?;
    }
    let mut nics = args.nic.clone();
    if args.net {
        let (mac, link) = (Mac::random(), nic::Link::Nat(Vec::new()));
        nics.insert(0, nic::Nic { mac, link });
    }
    let has_nat = nics.iter().any(|nic| matches!(nic.link, nic::Link::Nat(_)));
    let mut services = Vec::new();
    if let Some(path) = &args.share {
        let folder = SharedFolder::open(path, args.share_read_only)
            .with_context(|| format!("partage de {} impossible", path.display()))?;
        if !args.windows {
            machine.attach_share(folder)?;
        } else if has_nat {
            services.push((vmm_smb::PORT, file_service(folder)));
        } else {
            bail!("le dossier partagé demande une carte réseau reliée à Internet");
        }
    }
    if let Some(folder) = &args.inbox {
        if !has_nat {
            bail!("recevoir des fichiers de la VM demande une carte réseau reliée à Internet");
        }
        let folder = folder.clone().or_else(inbox::default_folder);
        let folder = folder.context("dossier des téléchargements introuvable")?;
        services.push((inbox::PORT, inbox::service(folder)));
    }
    for nic in &nics {
        machine.attach_network(nic.mac, nic.link.connect(&services)?)?;
    }
    let graphics = match &args.acceleration {
        Some(libraries) => Graphics::Accelerated(Acceleration {
            libraries: libraries.clone(),
            nvidia: args.nvidia,
            vulkan: args.vulkan,
        }),
        None if args.resizable => Graphics::Resizable,
        None => Graphics::Fixed,
    };
    if args.touch {
        machine.use_touch();
    }
    let display = args
        .display
        .map(|(width, height)| machine.attach_display(width, height, graphics))
        .transpose()?;
    // En dernier : les autres cartes gardent leur place dans une VM déjà installée.
    match &args.sound {
        Some(Some(path)) => {
            let recorder = speaker::Recorder::create(path)
                .with_context(|| format!("création de {} impossible", path.display()))?;
            machine.attach_sound(recorder)?;
        }
        #[cfg(windows)]
        Some(None) => machine.attach_sound(speaker::Speaker::default())?,
        _ => {}
    }
    let usb = machine.attach_usb()?;
    if let Some(path) = &args.tpm {
        machine.attach_tpm(chip::open(path)?)?;
    }
    let clipboard: Option<Box<dyn Clipboard>> = match &args.clipboard {
        Some(Some(path)) => Some(Box::new(ContentFile::new(path.clone()))),
        #[cfg(windows)]
        Some(None) => Some(Box::new(vmm_clipboard::SystemClipboard::default())),
        _ => None,
    };
    let desktop = (clipboard.is_some() || args.resizable)
        .then(|| clipboard::connect(&mut machine, args.windows, clipboard))
        .transpose()?;
    let resizer = display.as_ref().and_then(|display| {
        let (card, desktop) = (display.size.clone()?, desktop.clone()?);
        Some(Resizer { card, desktop })
    });
    if let Some(path) = &args.state {
        vmm_core::clear_partial_pause(path);
    }
    let paused = args.state.as_deref().filter(|path| path.exists());
    if args.secure_boot {
        machine.secure_boot()?;
    }
    let target = match (&args.firmware, &args.kernel) {
        _ if let Some(path) = paused => {
            machine.resume(path)?;
            "de la VM en pause"
        }
        (Some(firmware), _) => {
            machine.load_firmware(&read(firmware)?)?;
            "du firmware UEFI"
        }
        (None, Some(kernel)) => {
            load_kernel(&mut machine, kernel, args)?;
            "de Linux"
        }
        (None, None) if uefi => {
            machine.load_firmware(&vmm_core::uefi::firmware())?;
            "du firmware UEFI"
        }
        (None, None) => bail!("indiquez --kernel ou --uefi"),
    };

    // Messages sur la sortie d'erreur, pour ne pas les mêler au port série.
    // Un programme qui pilote la VM sait déjà tout cela, et par le code de sortie.
    if !args.supervised {
        eprintln!("Démarrage {target} (Ctrl+] pour forcer l'arrêt)");
    }
    let is_resumed = paused.is_some();
    let terminal = console::RawTerminal::enable();
    let running = machine.start()?;
    let control = running.control().clone();
    if let Some(starts) = dvd_starts.filter(|_| !is_resumed) {
        dvd::press_key(starts, control.clone())?;
    }
    let shown = if args.supervised {
        remote::report_usage(control.clone())?;
        let links = remote::Links {
            display,
            resizer,
            desktop,
            usb,
        };
        remote::serve(control, links, args.state.clone())?;
        Ok(())
    } else {
        console::forward_input(control)?;
        display.map_or(Ok(()), |display| window::show(&running, display, resizer))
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
        StopReason::Paused => eprintln!("\nVM mise en pause."),
        StopReason::Halted => eprintln!("\nLe processeur de la VM est arrêté."),
    }
    Ok(reason)
}

/// Change la taille de l'écran de la VM.
struct Resizer {
    card: ScreenSize,
    desktop: clipboard::Desktop,
}

impl Resizer {
    /// Demande la taille la plus proche que la VM puisse avoir.
    fn resize(&self, width: u32, height: u32) {
        // La carte d'abord : le bureau choisit parmi les tailles qu'elle propose.
        let size = self.card.set(width, height);
        self.desktop.set_screen(size);
    }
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
