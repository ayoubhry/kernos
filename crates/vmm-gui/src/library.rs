//! Bibliothèque de VM : un dossier par VM, avec sa configuration et son disque.

mod google;
mod networks;
mod snapshots;

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use eframe::egui::{Context, ViewportId};
use serde::{Deserialize, Serialize};
use vmm_core::DiskImage;
use vmm_core::net::Mac;

use crate::journal::Journal;
use crate::monitor::{self, History, Space};
use crate::network_view::card_text;
use crate::screen::Screen;
use crate::session::{Exit, Repaint, Session, SharedTerminal, hide_console};
use crate::system::System;
use crate::widgets::{duration_text, size_text};
use crate::window::{Request, Shown, Window};

use networks::read_cards;
pub use networks::replace_file;
use snapshots::{Pending, Snapshot};

pub use networks::{Card, Link, MAX_CARDS, Network, NetworkForm, Networks, Rule};

const CONFIG_FILE: &str = "vm.toml";
const DISK_FILE: &str = "disque.img";
/// Disque en cours de copie ; sans `vm.toml` à côté, l'importation a été coupée.
const PARTIAL_DISK_FILE: &str = "disque.partiel";
/// État d'une VM en pause ; n'existe que pendant ce temps.
const PAUSE_FILE: &str = "pause.etat";
/// Mémoire de la puce TPM. Elle va avec le disque : sans elle, un disque chiffré ne
/// s'ouvre plus.
const TPM_FILE: &str = "puce.tpm";
/// Affiché par `alpine-install.sh` quand tout s'est bien passé.
const INSTALL_SUCCESS: &str = "INSTALLATION REUSSIE";
/// Ce que `fetch-android.ps1` écrit dans le dossier de la VM : les archives en cours de
/// téléchargement et leur taille, puis les images qu'elles contiennent.
const ANDROID_ARCHIVE: (&str, u64) = ("android.partiel", 1_204_614_752);
const ANDROID_IMAGE: &str = "android.qcow2";
const GOOGLE_ARCHIVE: (&str, u64) = ("google.partiel", 2_182_498_735);
const GOOGLE_IMAGE: &str = "google.img";
/// Taille du disque du système d'Android, en Mio ; ses données viennent après.
const ANDROID_SYSTEM_MIB: u64 = 5120;
/// Taille de l'image de Google, en octets, entre ce système et les données.
const GOOGLE_LEN: u64 = 4_197_683_200;
/// Place qu'il faut au moment où archives, images et disque coexistent.
const ANDROID_ROOM: u64 = 8 << 30;
const GOOGLE_ROOM: u64 = 16 << 30;
const BOOT_OPTIONS: &str = "root=/dev/vda rootfstype=ext4 modules=virtio_pci,virtio_blk,ext4";
const USAGE_REFRESH: Duration = Duration::from_secs(2);

/// Étapes d'une installation : texte affiché par le script, puis libellé.
const INSTALL_STEPS: [(&str, &str); 4] = [
    ("", "Démarrage de l'installateur"),
    ("Formatage du disque", "Formatage du disque"),
    ("Installation du systeme", "Installation du système"),
    ("Copie des pilotes", "Copie des pilotes"),
];

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub name: String,
    pub memory_mib: u64,
    /// Absent des VM créées avant ce réglage.
    #[serde(default = "one_cpu")]
    pub cpus: u32,
    /// Relatif au dossier de la VM.
    disk: PathBuf,
    /// Faux tant que l'installation automatique d'Alpine n'est pas finie.
    installed: bool,
    /// Reconnu à l'ISO ; absent si Kernos ne le connaît pas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<System>,
    #[serde(rename = "network", deserialize_with = "read_cards")]
    pub cards: Vec<Card>,
    /// Présent pour une VM créée depuis une ISO ; sinon, c'est Alpine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uefi: Option<Uefi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<Share>,
    /// Reçoit les fichiers que la VM dépose. Jamais sans que l'utilisateur l'ait demandé.
    #[serde(default, skip_serializing_if = "is_false")]
    pub inbox: bool,
    /// Du plus ancien au plus récent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<Snapshot>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "signature voulue par serde"
)]
fn is_false(value: &bool) -> bool {
    !value
}

fn one_cpu() -> u32 {
    1
}

impl Config {
    pub fn is_windows(&self) -> bool {
        self.uefi.as_ref().is_some_and(|uefi| uefi.windows)
    }

    /// Système dont montrer le logo, au besoin deviné d'après le nom de la VM.
    pub fn system(&self) -> Option<System> {
        match &self.uefi {
            None => Some(System::Alpine),
            Some(uefi) if uefi.windows => Some(System::Windows),
            Some(uefi) if uefi.android.is_some() => Some(System::Android),
            Some(_) => self.system.or_else(|| System::from_text(&self.name)),
        }
    }

    /// Android téléchargé par Kernos, s'il fait tourner cette VM.
    pub fn android(&self) -> Option<Android> {
        let uefi = self.uefi.as_ref().filter(|uefi| uefi.android.is_some())?;
        Some(match uefi.google {
            Some(_) => Android::Google,
            None => Android::Lineage,
        })
    }

    pub fn is_android(&self) -> bool {
        self.android().is_some()
    }

    /// Vrai si la VM dessine en 3D. Windows n'a pas de pilote pour cela.
    pub fn is_accelerated(&self) -> bool {
        let uefi = self.uefi.as_ref();
        uefi.is_some_and(|uefi| uefi.accelerated && !uefi.windows)
    }

    /// Windows lit le dossier partagé par le réseau, à travers une carte NAT.
    pub fn can_share(&self) -> bool {
        !self.is_windows() || self.has_nat()
    }

    /// Vrai si une carte joint la passerelle que Kernos tient pour cette VM seule.
    pub fn has_nat(&self) -> bool {
        self.cards.iter().any(|card| card.link == Link::Nat)
    }
}

/// Réglages d'une VM démarrée par le firmware UEFI, avec un écran.
#[derive(Clone, Serialize, Deserialize)]
pub struct Uefi {
    /// ISO insérée, démarrée avant le disque.
    pub iso: Option<PathBuf>,
    pub resolution: (u32, u32),
    /// Le bureau prend la taille de sa fenêtre, une fois démarré.
    #[serde(default = "yes")]
    pub resizable: bool,
    /// Matériel dont Windows a les pilotes. Un système installé ne supporterait
    /// pas d'en changer.
    #[serde(default)]
    pub windows: bool,
    /// Joue le son de la VM sur cet ordinateur. Absent des VM créées avant ce
    /// réglage.
    #[serde(default = "yes")]
    pub sound: bool,
    /// Partage le texte copié avec la VM. Jamais sans que l'utilisateur
    /// l'ait demandé : la VM peut lire ce qu'il copie.
    #[serde(default)]
    pub clipboard: bool,
    /// Puce TPM et démarrage sécurisé, qu'exige Windows 11. Un système que Microsoft
    /// n'a pas signé, comme Alpine, ne démarre alors plus.
    #[serde(default)]
    pub security: bool,
    /// Dessine en 3D avec la carte graphique de l'ordinateur.
    #[serde(default)]
    pub accelerated: bool,
    /// Pour cela, prend la carte de NVIDIA d'un PC qui en a deux.
    #[serde(default)]
    pub nvidia: bool,
    /// Offre aussi Vulkan, encore à l'essai.
    #[serde(default)]
    pub vulkan: bool,
    /// Pour Android : taille en Mio du disque de son système. La suite du fichier est son
    /// second disque, celui de ses données.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android: Option<u64>,
    /// Taille en octets de l'image de Google, démarrée à la place de ce système. Elle le
    /// suit dans le fichier, et les données viennent après.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google: Option<u64>,
}

/// Android que Kernos sait télécharger.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Android {
    Lineage,
    /// L'image officielle de Google, avec les pilotes de LineageOS.
    Google,
}

impl Android {
    /// Plus petit disque possible, en Mio : le système, et au moins 3 Gio de données.
    pub fn min_disk_mib(self) -> u64 {
        let google = match self {
            Self::Lineage => 0,
            Self::Google => GOOGLE_LEN.div_ceil(1 << 20).next_multiple_of(1024),
        };
        ANDROID_SYSTEM_MIB + google + 3072
    }
}

/// Vrai si un pilote de NVIDIA est installé : on peut alors choisir sa carte.
pub fn has_nvidia() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let windows = std::env::var_os("SystemRoot").map(PathBuf::from);
        windows.is_some_and(|windows| windows.join("System32").join("nvapi64.dll").is_file())
    })
}

fn yes() -> bool {
    true
}

/// Dossier de l'ordinateur visible depuis la VM.
#[derive(Clone, Serialize, Deserialize)]
pub struct Share {
    pub folder: PathBuf,
    pub read_only: bool,
}

/// Résolutions proposées, au format de l'aperçu.
pub const RESOLUTIONS: [(u32, u32); 3] = [(1280, 720), (1600, 900), (1920, 1080)];

/// Ce que l'utilisateur choisit à la création.
#[derive(Clone)]
pub struct NewMachine {
    pub name: String,
    pub memory_mib: u64,
    pub cpus: u32,
    pub disk_mib: u64,
    /// `None` : sans carte réseau.
    pub network: Option<Link>,
    /// ISO à démarrer ; sinon, Alpine est installé automatiquement.
    pub iso: Option<PathBuf>,
    pub windows: bool,
    /// Android, à télécharger.
    pub android: Option<Android>,
}

/// Téléchargement en cours ; l'abandonner l'arrête.
struct Download {
    result: Receiver<Result<(), String>>,
    process: Arc<Mutex<Option<Child>>>,
}

impl Drop for Download {
    fn drop(&mut self) {
        if let Some(process) = self.process.lock().unwrap().as_mut() {
            let _ = process.kill();
        }
    }
}

enum Activity {
    Off,
    Importing(Receiver<Result<(), String>>),
    Downloading(Download),
    Installing(Session),
    Running(Session),
    /// Libère la place d'anciens instantanés.
    Tidying(Receiver<Result<(), String>>),
}

/// État résumé, pour l'affichage.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Off,
    /// L'installation a échoué ou a été interrompue.
    Incomplete,
    Importing,
    Downloading,
    /// Numéro de l'étape en cours, parmi [`Machine::install_step_count`].
    Installing(usize),
    Running,
    /// Sa mémoire s'écrit sur le disque.
    Pausing,
    Paused,
    Tidying,
}

pub struct Machine {
    dir: PathBuf,
    pub config: Config,
    pub journal: Journal,
    activity: Activity,
    /// Dernier écran, conservé après l'arrêt.
    pub terminal: Option<SharedTerminal>,
    pub screen: Option<Arc<Screen>>,
    /// Fenêtre de la VM, si elle est ouverte.
    window: Option<Window>,
    /// La VM a demandé à redémarrer, mais son ISO est encore insérée.
    pub restart_pending: bool,
    pub error: Option<String>,
    /// Réglages modifiés, pas encore enregistrés.
    pub unsaved: bool,
    usage: Option<(Instant, u64, u64)>,
    /// Taille du fichier où la VM est en pause, si elle l'est.
    paused: Option<u64>,
    /// Instantané à prendre dès que la VM sera en pause.
    pending: Option<Pending>,
}

impl Machine {
    fn load(dir: PathBuf) -> Result<Self, String> {
        let path = dir.join(CONFIG_FILE);
        let text = fs::read_to_string(&path).map_err(|e| format!("{} : {e}", path.display()))?;
        let config = toml::from_str(&text).map_err(|e| format!("{} : {e}", path.display()))?;
        Ok(Self::new(dir, config))
    }

    fn new(dir: PathBuf, mut config: Config) -> Self {
        // Pour une VM d'avant ce réglage, avant que son ISO ne soit éjectée.
        let iso = config.uefi.as_ref().and_then(|uefi| uefi.iso.as_deref());
        let guess = iso.and_then(System::from_file_name);
        config.system = config.system.or(guess);
        Self {
            journal: Journal::open(&dir),
            paused: paused_size(&dir),
            dir,
            config,
            activity: Activity::Off,
            terminal: None,
            screen: None,
            window: None,
            restart_pending: false,
            error: None,
            unsaved: false,
            usage: None,
            pending: None,
        }
    }

    fn save(&self) -> Result<(), String> {
        let text = toml::to_string(&self.config).map_err(|e| e.to_string())?;
        replace_file(&self.dir.join(CONFIG_FILE), &text)
            .map_err(|e| format!("enregistrement des réglages impossible : {e}"))
    }

    pub fn disk(&self) -> PathBuf {
        self.dir.join(&self.config.disk)
    }

    /// ISO insérée dans la VM.
    pub fn iso(&self) -> Option<&Path> {
        self.config.uefi.as_ref()?.iso.as_deref()
    }

    /// L'installateur de Windows a copié ses fichiers : il redémarre de lui-même
    /// et doit continuer depuis le disque.
    fn has_windows_on_disk(&self) -> bool {
        const SMALLEST_WINDOWS: u64 = 2 << 30;
        let is_windows = self.config.uefi.as_ref().is_some_and(|uefi| uefi.windows);
        let used = || snapshots::allocated_by_content(&self.disk()).unwrap_or(0);
        is_windows && used() > SMALLEST_WINDOWS
    }

    fn eject(&mut self) -> Result<(), String> {
        if let Some(uefi) = &mut self.config.uefi {
            uefi.iso = None;
        }
        self.save()
    }

    /// Montre un fichier dans l'explorateur.
    pub fn reveal(file: &Path) -> Result<(), String> {
        // Sans les « .. », que l'explorateur ne comprend pas ici.
        let file = std::path::absolute(file).map_err(|e| e.to_string())?;
        let mut command = Command::new("explorer.exe");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.raw_arg(format!("/select,\"{}\"", file.display()));
        }
        #[cfg(not(windows))]
        command.arg(file);
        let shown = command.spawn().map(|_| ());
        shown.map_err(|e| format!("ouverture du dossier impossible : {e}"))
    }

    pub fn status(&self) -> Status {
        match &self.activity {
            Activity::Off if self.paused.is_some() => Status::Paused,
            Activity::Off if self.config.installed => Status::Off,
            Activity::Off => Status::Incomplete,
            Activity::Importing(_) => Status::Importing,
            Activity::Downloading(_) => Status::Downloading,
            Activity::Installing(session) => {
                let screen = session.terminal.lock().unwrap().text();
                let reached = |&(marker, _): &(&str, &str)| screen.contains(marker);
                Status::Installing(INSTALL_STEPS.iter().rposition(reached).unwrap_or(0))
            }
            Activity::Running(session) if session.is_pausing() => Status::Pausing,
            Activity::Running(_) => Status::Running,
            Activity::Tidying(_) => Status::Tidying,
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.activity, Activity::Off)
    }

    /// Pourquoi la VM ne peut pas changer pour l'instant : elle s'en sert déjà.
    pub fn lock_reason(&self) -> Option<&'static str> {
        match self.status() {
            Status::Paused => {
                Some("La VM est en pause : reprenez-la puis éteignez-la, ou abandonnez sa pause.")
            }
            _ if self.is_active() => Some("Éteignez d'abord la VM."),
            _ => None,
        }
    }

    /// Place prise sur le disque par une VM en pause.
    pub fn paused_size(&self) -> Option<u64> {
        // Le fichier disparaît dès la reprise.
        self.paused.filter(|_| !self.is_active())
    }

    pub fn install_step_count() -> usize {
        INSTALL_STEPS.len()
    }

    pub fn install_step_name(step: usize) -> &'static str {
        INSTALL_STEPS[step].1
    }

    fn session(&self) -> Option<&Session> {
        match &self.activity {
            Activity::Installing(session) | Activity::Running(session) => Some(session),
            _ => None,
        }
    }

    pub fn uptime(&self) -> Option<Duration> {
        self.session().map(|session| session.started.elapsed())
    }

    /// Octets déjà téléchargés d'Android, et leur total.
    pub fn download_progress(&self) -> Option<(u64, u64)> {
        let archives = match self.config.android()? {
            Android::Lineage => &[(ANDROID_ARCHIVE, ANDROID_IMAGE)][..],
            Android::Google => &[
                (ANDROID_ARCHIVE, ANDROID_IMAGE),
                (GOOGLE_ARCHIVE, GOOGLE_IMAGE),
            ],
        };
        let done = archives.iter().map(|&((archive, len), image)| {
            // L'archive disparaît une fois son contenu extrait.
            match self.dir.join(image).exists() {
                true => len,
                false => fs::metadata(self.dir.join(archive)).map_or(0, |file| file.len()),
            }
        });
        Some((done.sum(), archives.iter().map(|((_, len), _)| len).sum()))
    }
    /// Ce que la VM consomme, tant qu'elle tourne.
    pub fn history(&self) -> Option<&History> {
        self.session().map(|session| &session.history)
    }

    /// Vrai si la VM tourne avec une carte sur ce réseau.
    fn uses_network(&self, id: u32) -> bool {
        let mut cards = self.config.cards.iter();
        self.session().is_some() && cards.any(|card| card.link == Link::Network(id))
    }

    fn uses_card(&self, mac: Mac) -> bool {
        let mut cards = self.config.cards.iter();
        self.session().is_some() && cards.any(|card| card.mac == mac)
    }

    fn window_id(&self) -> ViewportId {
        ViewportId::from_hash_of(&self.dir)
    }

    /// Vrai s'il y a un écran ou une console à montrer, même éteints.
    pub fn has_display(&self) -> bool {
        self.screen.is_some() || self.terminal.is_some()
    }

    /// Ouvre la fenêtre de la VM, ou la met devant les autres.
    pub fn open_window(&mut self, ctx: &Context) {
        match &self.window {
            Some(window) => window.bring_to_front(ctx),
            None if self.has_display() => self.window = Some(Window::new(self.window_id())),
            None => {}
        }
    }

    pub fn close_window(&mut self) {
        self.window = None;
    }

    /// À appeler à chaque image, sans quoi la fenêtre se ferme.
    pub fn show_window(&mut self, ctx: &Context) -> Vec<Request> {
        let pausing = self.status() == Status::Pausing;
        let Some(window) = &mut self.window else {
            return Vec::new();
        };
        let uefi = self.config.uefi.as_ref();
        let keys = match &self.activity {
            Activity::Running(session) if !session.is_pausing() => Some(session.keys()),
            // L'installateur, lui, n'attend rien.
            _ => None,
        };
        let has_desktop_link = uefi.is_some_and(|uefi| uefi.clipboard || uefi.resizable);
        let uploads = match &self.activity {
            Activity::Running(session) if keys.is_some() && has_desktop_link => {
                Some(session.uploads.clone())
            }
            _ => None,
        };
        let shown = Shown {
            name: self.config.name.clone(),
            running: keys.is_some(),
            pausing,
            taking_snapshot: self.pending.is_some(),
            is_windows: uefi.is_some_and(|uefi| uefi.windows),
            restart_pending: self.restart_pending,
            can_pause: !self.config.is_accelerated(),
            resolution: uefi.map(|uefi| uefi.resolution),
            screen: self.screen.clone(),
            terminal: self.terminal.clone(),
            keys,
            uploads,
            arrivals: match &self.activity {
                Activity::Running(session) => Some(session.arrivals.clone()),
                _ => None,
            },
            usb: match &self.activity {
                Activity::Running(session) if !session.is_pausing() => Some(session.usb.clone()),
                _ => None,
            },
        };
        window.show(ctx, shown)
    }

    /// Capacité du disque et place réellement occupée, instantanés compris, en
    /// octets.
    pub fn disk_usage(&mut self) -> Option<(u64, u64)> {
        match self.usage {
            Some((when, ..)) if when.elapsed() < USAGE_REFRESH => {}
            _ => {
                let disk = self.disk();
                let usage = DiskImage::usage(&disk)
                    .and_then(|(capacity, _)| Ok((capacity, snapshots::allocated(&disk)?)));
                self.usage = usage
                    .ok()
                    .map(|(capacity, used)| (Instant::now(), capacity, used));
            }
        }
        self.usage.map(|(_, capacity, used)| (capacity, used))
    }

    /// Démarre la VM ou, si elle est incomplète, reprend son installation.
    pub fn start(&mut self, files: &Files, networks: &mut Networks, repaint: &Repaint) {
        if self.is_active() {
            return;
        }
        self.error = None;
        self.restart_pending = false;
        let download = match &self.config.uefi {
            _ if self.paused.is_some() => None,
            Some(_) if self.config.installed => None,
            Some(uefi) => {
                let google = uefi.google.is_some();
                Some(files.download_android(google, &self.dir, &self.disk(), repaint))
            }
            None if files.has_alpine() => None,
            None => Some(files.download_alpine(repaint)),
        };
        let result = match download {
            None => self.launch(files, networks, repaint),
            Some(download) => download.map(|download| {
                self.terminal = None;
                self.screen = None;
                self.window = None;
                self.activity = Activity::Downloading(download);
            }),
        };
        if let Err(error) = result {
            self.report(error);
        }
    }

    fn report(&mut self, error: String) {
        self.journal.write(&format!("Erreur : {error}"));
        self.error = Some(error);
    }

    /// Réglages avec lesquels la VM démarre, pour le journal.
    fn summary(&self, networks: &Networks) -> String {
        let config = &self.config;
        let memory = size_text(config.memory_mib << 20);
        let plural = if config.cpus > 1 { "s" } else { "" };
        let start = match self.paused {
            Some(_) => "Reprise",
            None => "Démarrage",
        };
        let mut text = format!(
            "{start} : {memory} de mémoire, {} processeur{plural}",
            config.cpus
        );
        if let Some(iso) = self.iso() {
            text += &format!("\nISO : {}", iso.display());
        }
        for card in &config.cards {
            text += &format!(
                "\nCarte réseau {} : {}",
                card.mac,
                card_text(card, networks)
            );
            for rule in &card.rules {
                text += &format!("\nPort redirigé : {rule}");
            }
        }
        if let Some(share) = &config.share {
            text += &format!("\nDossier partagé : {}", share.folder.display());
            if !config.can_share() {
                text += " (inaccessible, faute de carte réseau « Internet (NAT) »)";
            }
        }
        text
    }

    fn launch(
        &mut self,
        files: &Files,
        networks: &mut Networks,
        repaint: &Repaint,
    ) -> Result<(), String> {
        if !self.config.installed {
            return self.install(files, repaint);
        }
        self.boot(files, networks, repaint)?;
        let id = self.window_id();
        self.window.get_or_insert_with(|| Window::new(id));
        Ok(())
    }

    pub fn stop(&mut self) {
        self.stay_paused();
        match &mut self.activity {
            Activity::Installing(session) | Activity::Running(session) => session.stop(),
            // Une fois le script fini, le disque se prépare : mieux vaut attendre.
            Activity::Downloading(download) => {
                if download.process.lock().unwrap().is_some() {
                    self.activity = Activity::Off;
                }
            }
            Activity::Off | Activity::Importing(_) | Activity::Tidying(_) => {}
        }
    }

    /// Une VM en 3D ne sait pas se mettre en pause : ses images vivent dans la carte
    /// graphique de l'ordinateur.
    pub fn can_pause(&self) -> bool {
        self.status() == Status::Running && !self.config.is_accelerated()
    }

    /// Fige la VM, qui reprendra au même point même si Kernos ou l'ordinateur
    /// s'éteint entre-temps.
    pub fn pause(&mut self) {
        if self.config.is_accelerated() {
            return;
        }
        if let Activity::Running(session) = &mut self.activity {
            session.pause();
        }
    }

    /// Vrai si la pause en cours ne sert qu'à prendre un instantané.
    pub fn is_taking_snapshot(&self) -> bool {
        self.pending.is_some()
    }

    /// La VM ne reprendra pas après l'instantané en cours.
    fn stay_paused(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.resume = false;
        }
    }

    /// Comme une coupure de courant : la VM redémarrera depuis son disque.
    pub fn discard_pause(&mut self) -> Result<(), String> {
        if self.is_active() || self.paused.is_none() {
            return Ok(());
        }
        fs::remove_file(self.dir.join(PAUSE_FILE))
            .map_err(|e| format!("abandon de la pause impossible : {e}"))?;
        self.paused = None;
        self.terminal = None;
        self.screen = None;
        self.journal.write("Pause abandonnée");
        Ok(())
    }

    fn boot(
        &mut self,
        files: &Files,
        networks: &mut Networks,
        repaint: &Repaint,
    ) -> Result<(), String> {
        let mut options = match &self.config.uefi {
            Some(uefi) => files.uefi_options(uefi, &self.config, &self.dir)?,
            None => {
                let mut options = files.boot_options(&self.config, &self.disk());
                options.extend(["--append".into(), BOOT_OPTIONS.into()]);
                options
            }
        };
        for card in &self.config.cards {
            options.extend(["--nic".into(), card.option(networks)?.into()]);
        }
        if let Some(share) = self
            .config
            .share
            .as_ref()
            .filter(|_| self.config.can_share())
        {
            options.extend(files.share_options(share)?);
        }
        if self.config.inbox && self.config.has_nat() {
            options.push("--inbox".into());
        }
        options.extend(["--state".into(), self.dir.join(PAUSE_FILE).into()]);
        self.journal.write(&self.summary(networks));
        let has_screen = self.config.uefi.is_some();
        let repaint = repaint.with_window(self.window_id());
        let session = Session::start(options, has_screen, self.journal.clone(), repaint)
            .map_err(|e| e.to_string())?;
        self.terminal = Some(session.terminal.clone());
        self.screen = session.screen.clone();
        self.activity = Activity::Running(session);
        Ok(())
    }

    fn install(&mut self, files: &Files, repaint: &Repaint) -> Result<(), String> {
        let disk = self.disk();
        let (capacity, _) =
            DiskImage::usage(&disk).map_err(|e| format!("disque illisible : {e}"))?;
        // Repart d'un disque vide : l'installateur refuse tout autre disque.
        fs::remove_file(&disk)
            .and_then(|()| DiskImage::create(&disk, capacity))
            .map_err(|e| format!("préparation du disque impossible : {e}"))?;
        let mut options = files.boot_options(&self.config, &disk);
        options.extend([
            "--read-only-disk".into(),
            files.iso().into(),
            "--init-script".into(),
            files.install_script.clone().into(),
        ]);
        let repaint = repaint.with_window(self.window_id());
        self.journal.write("Installation d'Alpine Linux");
        let session = Session::start(options, false, self.journal.clone(), repaint)
            .map_err(|e| e.to_string())?;
        self.terminal = Some(session.terminal.clone());
        self.activity = Activity::Installing(session);
        Ok(())
    }

    /// Prend acte de ce qui s'est terminé depuis le dernier appel.
    fn update(&mut self, files: &Files, networks: &mut Networks, repaint: &Repaint) {
        if let Activity::Running(session) = &mut self.activity
            && session.take_refusal()
        {
            self.pending = None;
            let uses_stick = session.usb.is_used();
            let memory = size_text(self.config.memory_mib << 20);
            if uses_stick {
                self.report(
                    "une clé USB est branchée à cette VM. Éjectez-la dans la VM, retirez-la avec \
                     le bouton « Clé USB », puis recommencez."
                        .into(),
                );
                return;
            }
            self.report(format!(
                "la mise en pause a échoué, et la VM continue. Vérifiez qu'il reste un peu plus \
                 de {memory} libres sur le disque du PC ; le journal donne la raison exacte."
            ));
        }
        let result = match &mut self.activity {
            // La bibliothèque suit les importations, qui peuvent retirer la VM.
            Activity::Off | Activity::Importing(_) => return,
            Activity::Downloading(download) => match download.result.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Ok(())) => {
                    // Android est livré tout installé.
                    self.config.installed |= self.config.uefi.is_some();
                    self.activity = Activity::Off;
                    self.usage = None;
                    self.save()
                        .and_then(|()| self.launch(files, networks, repaint))
                }
                Ok(Err(error)) => {
                    self.activity = Activity::Off;
                    Err(error)
                }
                Err(TryRecvError::Disconnected) => {
                    self.activity = Activity::Off;
                    Err("le téléchargement s'est interrompu".into())
                }
            },
            Activity::Tidying(result) => {
                let result = match result.try_recv() {
                    Err(TryRecvError::Empty) => return,
                    Ok(result) => result,
                    Err(TryRecvError::Disconnected) => Err("rangement du disque interrompu".into()),
                };
                self.activity = Activity::Off;
                self.usage = None;
                result
            }
            Activity::Installing(session) => {
                let Some(exit) = session.poll() else { return };
                let screen = session.terminal.lock().unwrap().text();
                self.activity = Activity::Off;
                match exit {
                    Exit::PoweredOff if screen.contains(INSTALL_SUCCESS) => {
                        self.config.installed = true;
                        self.journal.write("Installation réussie");
                        self.save()
                    }
                    Exit::Stopped => Err("installation interrompue".into()),
                    Exit::Failed(error) => Err(error),
                    _ => Err("l'installation a échoué ; la console en donne la raison".into()),
                }
            }
            Activity::Running(session) => {
                let Some(exit) = session.poll() else { return };
                let end = match exit {
                    Exit::PoweredOff => "La VM s'est éteinte",
                    Exit::Reboot => "La VM redémarre",
                    Exit::Stopped => "Arrêt forcé",
                    Exit::Paused => "La VM est en pause",
                    Exit::Failed(_) => "La VM s'est arrêtée brutalement",
                };
                let uptime = duration_text(session.started.elapsed());
                self.journal.write(&format!("{end}, après {uptime}"));
                self.activity = Activity::Off;
                self.paused = paused_size(&self.dir);
                let pending = self.pending.take();
                if pending.is_some() && !matches!(exit, Exit::Paused) {
                    self.report("la VM s'est arrêtée avant la fin de l'instantané".into());
                }
                match exit {
                    Exit::Paused if let Some(pending) = pending => {
                        self.finish_snapshot(&pending, files, networks, repaint)
                    }
                    Exit::Reboot if self.has_windows_on_disk() => self
                        .eject()
                        .and_then(|()| self.boot(files, networks, repaint)),
                    // L'ISO relancerait l'installation : l'utilisateur décide.
                    Exit::Reboot if self.iso().is_some() => {
                        self.restart_pending = true;
                        Ok(())
                    }
                    Exit::Reboot => self.boot(files, networks, repaint),
                    Exit::PoweredOff | Exit::Stopped | Exit::Paused => {
                        self.window = None;
                        Ok(())
                    }
                    Exit::Failed(error) => Err(error),
                }
            }
        };
        if let Err(error) = result {
            self.activity = Activity::Off;
            self.window = None;
            self.report(error);
        }
    }
}

/// Fichiers partagés par toutes les VM.
pub struct Files {
    /// Dossiers des données et du programme, qu'une VM ne doit pas modifier.
    own: [PathBuf; 2],
    alpine: PathBuf,
    alpine_script: PathBuf,
    android_script: PathBuf,
    install_script: PathBuf,
    /// Bibliothèques de l'accélération 3D.
    acceleration: PathBuf,
}

impl Files {
    /// ISO d'Alpine, qui contient aussi le noyau de toutes ses VM.
    fn iso(&self) -> PathBuf {
        let is_iso = |path: &PathBuf| path.extension().is_some_and(|e| e == "iso");
        let entries = fs::read_dir(&self.alpine).into_iter().flatten().flatten();
        let newest = entries.map(|entry| entry.path()).filter(is_iso).max();
        newest.unwrap_or_else(|| self.alpine.join("alpine.iso"))
    }

    pub fn has_alpine(&self) -> bool {
        self.iso().is_file()
    }

    fn boot_options(&self, config: &Config, disk: &Path) -> Vec<OsString> {
        vec![
            "--kernel-iso".into(),
            self.iso().into(),
            "--kernel".into(),
            "boot/vmlinuz-virt".into(),
            "--initrd".into(),
            "boot/initramfs-virt".into(),
            "--memory".into(),
            config.memory_mib.to_string().into(),
            "--cpus".into(),
            config.cpus.to_string().into(),
            "--disk".into(),
            disk.into(),
        ]
    }

    fn uefi_options(
        &self,
        uefi: &Uefi,
        config: &Config,
        dir: &Path,
    ) -> Result<Vec<OsString>, String> {
        let (width, height) = uefi.resolution;
        let mut options = vec![
            "--uefi".into(),
            format!("--display={width}x{height}").into(),
            "--memory".into(),
            config.memory_mib.to_string().into(),
            "--cpus".into(),
            config.cpus.to_string().into(),
            "--disk".into(),
            dir.join(&config.disk).into(),
        ];
        if uefi.windows {
            options.push("--windows".into());
        }
        if let Some(system) = uefi.android {
            options.extend(["--split-disk".into(), system.to_string().into()]);
            if let Some(len) = uefi.google {
                options.extend(["--split-image".into(), len.to_string().into()]);
            }
            options.push("--touch".into());
        }
        if uefi.sound {
            options.push("--sound".into());
        }
        // Android garde la taille de départ, mais veut une carte graphique qui en change.
        if uefi.resizable || uefi.android.is_some() {
            options.push("--resizable".into());
        }
        if config.is_accelerated() {
            options.extend(["--acceleration".into(), self.acceleration.clone().into()]);
            if uefi.nvidia {
                options.push("--nvidia".into());
            }
            if uefi.vulkan {
                options.push("--vulkan".into());
            }
        }
        if uefi.clipboard {
            options.push("--clipboard".into());
        }
        if uefi.security {
            options.extend(["--tpm".into(), dir.join(TPM_FILE).into()]);
            options.push("--secure-boot".into());
        }
        if let Some(iso) = &uefi.iso {
            if !iso.is_file() {
                return Err(format!(
                    "{} est introuvable ; choisissez une autre ISO ou éjectez-la dans \
                     « Configuration »",
                    iso.display()
                ));
            }
            options.extend(["--read-only-disk".into(), iso.into()]);
        }
        Ok(options)
    }

    fn share_options(&self, share: &Share) -> Result<Vec<OsString>, String> {
        let folder = &share.folder;
        let advice = "dans « Configuration »";
        let Ok(real) = fs::canonicalize(folder) else {
            return Err(format!(
                "le dossier partagé {} est introuvable ; choisissez-en un autre ou retirez-le \
                 {advice}",
                folder.display()
            ));
        };
        // Sinon, la VM pourrait changer ses propres réglages, donc son partage.
        let mut own = self.own.iter().filter_map(|own| fs::canonicalize(own).ok());
        if !share.read_only && own.any(|own| own.starts_with(&real) || real.starts_with(&own)) {
            return Err(format!(
                "{} contient des fichiers de Kernos, que la VM pourrait modifier ; cochez « Lecture \
                 seule » ou choisissez un autre dossier {advice}",
                folder.display()
            ));
        }
        let mut options = vec!["--share".into(), folder.into()];
        if share.read_only {
            options.push("--share-read-only".into());
        }
        Ok(options)
    }

    /// Télécharge et vérifie Alpine en arrière-plan.
    fn download_alpine(&self, repaint: &Repaint) -> Result<Download, String> {
        let done = || Ok(());
        let args = [&self.alpine_script, &self.alpine].map(Into::into);
        download("d'Alpine", &args, done, repaint)
    }

    /// Télécharge et vérifie Android dans le dossier de sa VM, puis en fait `disk`, à la
    /// place du disque vide. Avec `google`, y ajoute le système de Google.
    fn download_android(
        &self,
        google: bool,
        dir: &Path,
        disk: &Path,
        repaint: &Repaint,
    ) -> Result<Download, String> {
        let needed = if google { GOOGLE_ROOM } else { ANDROID_ROOM };
        if let Ok(Space { total, used }) = monitor::disk_space(dir)
            && total - used < needed
        {
            let room = size_text(needed);
            return Err(format!(
                "il faut {room} libres sur le disque du PC pour préparer Android"
            ));
        }
        let usage = DiskImage::usage(disk).map_err(|e| format!("disque illisible : {e}"))?;
        let (capacity, _) = usage;
        let image = dir.join(ANDROID_IMAGE);
        let google_image = google.then(|| dir.join(GOOGLE_IMAGE));
        let (partial, disk) = (dir.join(PARTIAL_DISK_FILE), disk.to_owned());
        let convert = move || {
            let _ = fs::remove_file(&partial);
            DiskImage::convert(&image, &partial)?;
            if DiskImage::usage(&partial)?.0 != ANDROID_SYSTEM_MIB << 20 {
                return Err(io::Error::other("image d'une taille inattendue"));
            }
            DiskImage::grow(&partial, capacity)?;
            if let Some(image) = &google_image {
                if fs::metadata(image)?.len() != GOOGLE_LEN {
                    return Err(io::Error::other("image de Google d'une taille inattendue"));
                }
                let system = ANDROID_SYSTEM_MIB << 20;
                DiskImage::insert(&partial, system, image)?;
                google::adapt(&mut DiskImage::open(&partial, false)?, system)?;
            }
            fs::rename(&partial, &disk)?;
            google_image.iter().try_for_each(fs::remove_file)?;
            fs::remove_file(&image)
        };
        let finish =
            move || convert().map_err(|e| format!("préparation du disque impossible : {e}"));
        let mut args: Vec<OsString> = vec![self.android_script.clone().into(), dir.into()];
        if google {
            args.push("-google".into());
        }
        download("d'Android", &args, finish, repaint)
    }
}

/// Lance en arrière-plan un script et ses paramètres, puis `finish` s'il a réussi.
fn download(
    name: &'static str,
    script: &[OsString],
    finish: impl FnOnce() -> Result<(), String> + Send + 'static,
    repaint: &Repaint,
) -> Result<Download, String> {
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .args(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_console(&mut command);
    let mut process = command
        .spawn()
        .map_err(|e| format!("téléchargement {name} impossible : {e}"))?;
    let mut errors = process.stderr.take().expect("sortie redirigée");
    let shared = Arc::new(Mutex::new(Some(process)));
    let (tx, rx) = channel();
    let (process, repaint) = (shared.clone(), repaint.clone());
    thread::spawn(move || {
        let mut details = Vec::new();
        // Jusqu'à la fin du script, même arrêté de force.
        let _ = errors.read_to_end(&mut details);
        let process = process.lock().unwrap().take();
        let result = match process.expect("pris ici seulement").wait() {
            Ok(status) if status.success() => finish(),
            Ok(_) => {
                let details = String::from_utf8_lossy(&details).trim().to_owned();
                Err(format!("téléchargement {name} impossible\n{details}"))
            }
            Err(e) => Err(format!("téléchargement {name} impossible : {e}")),
        };
        // Échoue si l'interface s'est fermée entre-temps.
        let _ = tx.send(result);
        repaint.request();
    });
    Ok(Download {
        result: rx,
        process: shared,
    })
}
pub struct Library {
    dir: PathBuf,
    pub files: Files,
    pub networks: Networks,
    pub machines: Vec<Machine>,
    /// VM illisibles au chargement.
    pub error: Option<String>,
}

impl Library {
    /// `data` contient les VM et les téléchargements.
    pub fn open(data: &Path, scripts: &Path) -> Self {
        let mut library = Self {
            dir: data.join("vms"),
            files: Files {
                own: [
                    data.to_owned(),
                    scripts.parent().unwrap_or(scripts).to_owned(),
                ],
                alpine: data.join("alpine"),
                alpine_script: scripts.join("fetch-alpine.ps1"),
                android_script: scripts.join("fetch-android.ps1"),
                install_script: scripts.join("alpine-install.sh"),
                acceleration: scripts.with_file_name("3d"),
            },
            networks: Networks::open(data),
            machines: Vec::new(),
            error: None,
        };
        library.error = library.networks.error();
        let entries = fs::read_dir(&library.dir).into_iter().flatten().flatten();
        for dir in entries.map(|entry| entry.path()).filter(|dir| dir.is_dir()) {
            if discard_partial_import(&dir) {
                continue;
            }
            match Machine::load(dir) {
                Ok(machine) => library.machines.push(machine),
                Err(error) => library.error = Some(error),
            }
        }
        if let Err(error) = library.adopt_script_machine() {
            library.error = Some(error);
        }
        library.sort();
        library.separate_cards();
        library
    }

    /// Deux cartes d'un même réseau ne peuvent pas avoir la même adresse, comme
    /// celles des VM d'avant ces réglages ou d'un dossier copié à la main.
    fn separate_cards(&mut self) {
        let mut seen = HashSet::new();
        for machine in &mut self.machines {
            for card in &mut machine.config.cards {
                while !seen.insert(card.mac) {
                    card.mac = Mac::random();
                    machine.unsaved = true;
                }
            }
        }
    }

    /// Ajoute la VM installée par `start-alpine.ps1`, sans déplacer son disque.
    fn adopt_script_machine(&mut self) -> Result<(), String> {
        let disk = Path::new("..").join("..").join("alpine").join("alpine.img");
        let exists = self.files.alpine.join("alpine.img").is_file();
        if !exists || self.machines.iter().any(|m| m.config.disk == disk) {
            return Ok(());
        }
        let config = Config {
            name: "Alpine Linux".into(),
            memory_mib: 512,
            cpus: 1,
            disk,
            installed: true,
            system: None,
            cards: vec![Card::new(Link::Nat)],
            uefi: None,
            share: None,
            inbox: false,
            snapshots: Vec::new(),
        };
        self.add(config).map(|_| ())
    }

    /// Ce nom, suivi d'un numéro s'il est déjà pris.
    pub fn free_name(&self, base: &str) -> String {
        let taken = |name: &str| self.machines.iter().any(|m| m.config.name == name);
        let mut name = base.to_owned();
        let mut number = 2;
        while taken(&name) {
            name = format!("{base} {number}");
            number += 1;
        }
        name
    }

    fn sort(&mut self) {
        self.machines
            .sort_by_cached_key(|machine| machine.config.name.to_lowercase());
    }

    /// Enregistre une VM dans un nouveau dossier et renvoie son indice.
    fn add(&mut self, config: Config) -> Result<usize, String> {
        let dir = self
            .create_dir(&config.name)
            .map_err(|e| format!("création du dossier de la VM impossible : {e}"))?;
        let machine = Machine::new(dir, config);
        machine.save()?;
        self.machines.push(machine);
        Ok(self.machines.len() - 1)
    }

    fn create_dir(&self, name: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.dir)?;
        let base = folder_name(name);
        let mut number = 1;
        loop {
            let dir = match number {
                1 => self.dir.join(&base),
                n => self.dir.join(format!("{base}-{n}")),
            };
            match fs::create_dir(&dir) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => number += 1,
                result => return result.map(|()| dir),
            }
        }
    }

    /// Crée une VM et son disque vide ; [`Machine::start`] l'installe.
    pub fn create(&mut self, new: NewMachine) -> Result<usize, String> {
        let is_android = new.android.is_some();
        let system = match is_android {
            true => Some(System::Android),
            false => new.iso.as_deref().and_then(System::of_iso),
        };
        let index = self.add(Config {
            name: new.name.trim().to_owned(),
            memory_mib: new.memory_mib,
            cpus: new.cpus,
            disk: DISK_FILE.into(),
            installed: new.iso.is_some(),
            system,
            cards: new.network.map(Card::new).into_iter().collect(),
            uefi: (new.iso.is_some() || is_android).then(|| Uefi {
                iso: new.iso,
                resolution: RESOLUTIONS[0],
                resizable: !is_android,
                windows: new.windows,
                sound: true,
                clipboard: false,
                security: new.windows,
                // Sans la 3D, Android est lent, et Android-x86 garde un écran noir.
                accelerated: system == Some(System::Android),
                nvidia: false,
                vulkan: false,
                android: is_android.then_some(ANDROID_SYSTEM_MIB),
                google: (new.android == Some(Android::Google)).then_some(GOOGLE_LEN),
            }),
            share: None,
            inbox: false,
            snapshots: Vec::new(),
        })?;
        let machine = &self.machines[index];
        if let Err(e) = DiskImage::create(&machine.disk(), new.disk_mib << 20) {
            let machine = self.machines.remove(index);
            let _ = fs::remove_dir_all(machine.dir);
            return Err(format!("création du disque impossible : {e}"));
        }
        machine.journal.write("VM créée");
        let dir = machine.dir.clone();
        self.sort();
        let position = self.machines.iter().position(|m| m.dir == dir);
        Ok(position.expect("la VM vient d'être ajoutée"))
    }

    /// Copie dans la bibliothèque la VM décrite par ce `vm.toml`, disque compris mais
    /// sans ses instantanés.
    pub fn import(&mut self, file: &Path, repaint: &Repaint) -> Result<usize, String> {
        let source = file.parent().ok_or("fichier introuvable")?;
        let text = fs::read_to_string(file).map_err(|e| format!("{} : {e}", file.display()))?;
        let mut config: Config = toml::from_str(&text)
            .map_err(|_| format!("{} ne décrit pas une VM Kernos", file.display()))?;
        if !config.installed {
            return Err("cette VM n'est pas entièrement installée".into());
        }
        if paused_size(source).is_some() {
            return Err("cette VM est en pause ; reprenez-la et éteignez-la d'abord".into());
        }
        let from = source.join(&config.disk);
        config.disk = DISK_FILE.into();
        config.snapshots.clear();
        // Une VM venue d'ailleurs ne choisit ni ce qu'elle voit de ce PC, ni ses
        // ports ouverts ; et ses réseaux n'existent peut-être pas ici.
        config.share = None;
        config.inbox = false;
        for card in &mut config.cards {
            let link = match card.link {
                Link::Network(_) | Link::Lab => Link::Unplugged,
                link => link,
            };
            *card = Card::new(link);
        }
        if let Some(uefi) = &mut config.uefi {
            // Une ISO restée sur l'autre PC empêcherait la VM de démarrer.
            uefi.iso = uefi.iso.take().filter(|iso| iso.is_file());
        }
        let dir = self
            .create_dir(&config.name)
            .map_err(|e| format!("création du dossier de la VM impossible : {e}"))?;

        let (tx, rx) = channel();
        let (source, to) = (source.to_owned(), dir.clone());
        let repaint = repaint.clone();
        thread::spawn(move || {
            let partial = to.join(PARTIAL_DISK_FILE);
            let result = copy_disk(&from, &partial)
                .and_then(|()| copy_or_remove(&source.join(TPM_FILE), &to.join(TPM_FILE)))
                .and_then(|()| fs::rename(&partial, to.join(DISK_FILE)))
                .map_err(|e| format!("copie de {} impossible : {e}", from.display()));
            // Échoue si l'interface s'est fermée entre-temps.
            let _ = tx.send(result);
            repaint.request();
        });
        // `vm.toml` ne sera écrit qu'une fois le disque entièrement copié.
        let mut machine = Machine::new(dir.clone(), config);
        machine.activity = Activity::Importing(rx);
        self.machines.push(machine);
        self.sort();
        let position = self.machines.iter().position(|m| m.dir == dir);
        Ok(position.expect("la VM vient d'être ajoutée"))
    }

    fn finish_imports(&mut self) {
        for index in (0..self.machines.len()).rev() {
            let machine = &mut self.machines[index];
            let Activity::Importing(result) = &machine.activity else {
                continue;
            };
            let result = match result.try_recv() {
                Err(TryRecvError::Empty) => continue,
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => Err("importation interrompue".into()),
            };
            machine.activity = Activity::Off;
            match result.and_then(|()| machine.save()) {
                Ok(()) => machine.journal.write("VM importée"),
                Err(error) => {
                    let machine = self.machines.remove(index);
                    let _ = fs::remove_dir_all(machine.dir);
                    self.error = Some(error);
                }
            }
        }
    }

    /// Supprime définitivement une VM éteinte, son disque et ses instantanés.
    pub fn delete(&mut self, index: usize) -> Result<(), String> {
        let machine = &self.machines[index];
        if machine.is_active() {
            return Err("arrêtez d'abord cette VM".into());
        }
        snapshots::remove(&machine.disk())
            .and_then(|()| fs::remove_dir_all(&machine.dir))
            .map_err(|e| format!("suppression impossible : {e}"))?;
        self.machines.remove(index);
        Ok(())
    }

    /// Enregistre les réglages modifiés depuis le dernier appel.
    pub fn save_changes(&mut self) {
        for machine in self.machines.iter_mut().filter(|m| m.unsaved) {
            machine.unsaved = false;
            if let Err(error) = machine.save() {
                machine.error = Some(error);
            }
        }
    }

    pub fn update(&mut self, repaint: &Repaint) {
        self.finish_imports();
        for machine in &mut self.machines {
            machine.update(&self.files, &mut self.networks, repaint);
        }
        let machines = &self.machines;
        self.networks
            .unplug_unused(|mac| machines.iter().any(|m| m.uses_card(mac)));
        let is_used = |id| machines.iter().any(|m| m.uses_network(id));
        if let Err(error) = self.networks.stop_unused(is_used) {
            self.error = Some(error);
        }
    }

    /// VM qui a cette carte, et place de la carte parmi les siennes.
    pub fn card_owner(&self, mac: Mac) -> Option<(usize, usize)> {
        let place = |m: &Machine| m.config.cards.iter().position(|card| card.mac == mac);
        let mut machines = self.machines.iter().enumerate();
        machines.find_map(|(index, machine)| Some((index, place(machine)?)))
    }

    /// Carte par laquelle poser cette VM dans un labo : l'une de celles qui y sont
    /// destinées, si elle n'est pas parmi `taken`, ou une nouvelle.
    pub fn lab_card(&mut self, index: usize, taken: &[Mac]) -> Result<Mac, String> {
        let machine = &mut self.machines[index];
        let is_locked = machine.lock_reason().is_some();
        let cards = &mut machine.config.cards;
        let free = |card: &&Card| card.link == Link::Lab && !taken.contains(&card.mac);
        if let Some(card) = cards.iter().find(free) {
            return Ok(card.mac);
        }
        let name = &machine.config.name;
        if is_locked {
            return Err(format!(
                "éteignez d'abord « {name} » : Kernos doit lui ajouter une carte réseau"
            ));
        }
        if cards.len() >= MAX_CARDS {
            return Err(format!(
                "« {name} » a déjà {MAX_CARDS} cartes : reliez l'une d'elles au labo dans la page \
                 « Réseau »"
            ));
        }
        let card = Card::new(Link::Lab);
        let mac = card.mac;
        cards.push(card);
        machine.unsaved = true;
        Ok(mac)
    }

    pub fn start(&mut self, index: usize, repaint: &Repaint) {
        self.machines[index].start(&self.files, &mut self.networks, repaint);
    }

    /// Vrai si une VM en marche est branchée sur ce réseau, qui ne peut alors ni
    /// changer ni disparaître.
    pub fn is_network_busy(&self, id: u32) -> bool {
        self.machines.iter().any(|m| m.uses_network(id))
    }

    /// Crée ou modifie un réseau.
    pub fn store_network(&mut self, form: &NetworkForm) -> Result<(), String> {
        if form.id.is_some_and(|id| self.is_network_busy(id)) {
            return Err("éteignez d'abord les VM de ce réseau".into());
        }
        self.networks.store(form)
    }

    /// Supprime un réseau et débranche les cartes qui y étaient reliées.
    pub fn delete_network(&mut self, id: u32) -> Result<(), String> {
        if self.is_network_busy(id) {
            return Err("éteignez d'abord les VM de ce réseau".into());
        }
        self.networks.remove(id)?;
        for machine in &mut self.machines {
            for card in &mut machine.config.cards {
                if card.link == Link::Network(id) {
                    card.link = Link::Unplugged;
                    machine.unsaved = true;
                }
            }
        }
        Ok(())
    }

    /// Place du disque du PC où sont rangées les VM.
    pub fn disk_space(&self) -> io::Result<Space> {
        monitor::disk_space(self.dir.parent().unwrap_or(&self.dir))
    }

    pub fn active_count(&self) -> usize {
        self.machines.iter().filter(|m| m.is_active()).count()
    }

    /// Met en pause toutes les VM en marche.
    pub fn pause_all(&mut self) {
        for machine in &mut self.machines {
            machine.stay_paused();
            machine.pause();
        }
    }

    pub fn is_any_running(&self) -> bool {
        self.machines.iter().any(|m| m.status() == Status::Running)
    }

    /// Vrai si toutes les VM actives peuvent se mettre en pause.
    pub fn can_pause_all(&self) -> bool {
        let mut active = self.machines.iter().filter(|m| m.is_active());
        active.all(|m| m.can_pause() || m.status() == Status::Pausing)
    }

    /// Nom d'une VM en marche que son accélération 3D empêche de se mettre en pause.
    pub fn accelerated_machine(&self) -> Option<&str> {
        let mut machines = self.machines.iter();
        let found = machines.find(|m| m.status() == Status::Running && !m.can_pause());
        found.map(|machine| machine.config.name.as_str())
    }

    /// Vrai si les seules VM actives rangent leur disque.
    pub fn is_only_tidying(&self) -> bool {
        let mut active = self.machines.iter().filter(|m| m.is_active());
        active.all(|m| m.status() == Status::Tidying)
    }
}

/// Taille de l'état enregistré par la VM de ce dossier, si elle est en pause.
fn paused_size(dir: &Path) -> Option<u64> {
    let metadata = fs::metadata(dir.join(PAUSE_FILE)).ok()?;
    Some(metadata.len())
}

/// Copie un disque sans écrire ses zones vides : la copie reste creuse.
fn copy_disk(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = DiskImage::open_frozen(from)?;
    let size = source.size();
    DiskImage::create(to, size)?;
    let mut target = DiskImage::open(to, false)?;
    let mut buffer = vec![0; 1 << 20];
    let mut offset = 0;
    while offset < size {
        let len = (size - offset).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..len];
        source.read_at(offset, chunk)?;
        if chunk.iter().any(|&byte| byte != 0) {
            target.write_at(offset, chunk)?;
        }
        offset += len as u64;
    }
    target.flush()
}

/// Met `to` dans l'état de `from` : même contenu, ou absent comme lui.
fn copy_or_remove(from: &Path, to: &Path) -> io::Result<()> {
    let absent = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    match fs::copy(from, to) {
        Ok(_) => Ok(()),
        Err(e) if absent(&e) => match fs::remove_file(to) {
            Err(e) if !absent(&e) => Err(e),
            _ => Ok(()),
        },
        Err(e) => Err(e),
    }
}

/// Efface le reste d'une importation coupée par la fermeture de l'interface.
fn discard_partial_import(dir: &Path) -> bool {
    let partial = dir.join(PARTIAL_DISK_FILE);
    if dir.join(CONFIG_FILE).exists() || !partial.exists() {
        return false;
    }
    // `remove_dir` échoue si le dossier contient autre chose : on le garde.
    fs::remove_file(partial)
        .and_then(|()| fs::remove_dir(dir))
        .is_ok()
}

/// Refuse un fichier qui n'est visiblement pas une image de CD ou de DVD.
/// Renvoie vrai si Microsoft en est l'éditeur : c'est alors Windows.
pub fn check_iso(path: &Path) -> Result<bool, String> {
    // Descripteur de volume de la norme ISO 9660, au 17e secteur.
    const DESCRIPTOR: u64 = 16 * 2048;
    const PUBLISHER: usize = 318;
    let mut sector = [0; 2048];
    fs::File::open(path)
        .and_then(|mut file| {
            file.seek(io::SeekFrom::Start(DESCRIPTOR))?;
            file.read_exact(&mut sector)
        })
        .ok()
        .filter(|()| &sector[1..6] == b"CD001")
        .ok_or_else(|| format!("{} n'est pas une image ISO lisible.", path.display()))?;
    Ok(sector[PUBLISHER..].starts_with(b"MICROSOFT"))
}

/// Nom proposé d'après celui d'une ISO : « debian-13.8.0-amd64 » donne « Debian ».
pub fn name_from_iso(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let is_word = |c: char| c.is_alphabetic();
    let word: String = stem.chars().take_while(|&c| is_word(c)).collect();
    let mut letters = word.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => "Nouvelle VM".into(),
    }
}

/// Nom de dossier sûr sur tous les systèmes.
fn folder_name(name: &str) -> String {
    let mut folder = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            folder.push(c.to_ascii_lowercase());
        } else if !folder.is_empty() && !folder.ends_with('-') {
            folder.push('-');
        }
    }
    // Le préfixe évite aussi les noms réservés de Windows, comme « con ».
    format!("vm-{}", folder.trim_end_matches('-'))
        .trim_end_matches('-')
        .to_owned()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub struct TempRoot(pub PathBuf);

    impl TempRoot {
        pub fn new(name: &str) -> Self {
            let name = format!("vmstudio-{}-{name}", std::process::id());
            let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
            let root = std::path::absolute(tests).unwrap().join(name);
            fs::create_dir_all(root.join("images").join("alpine")).unwrap();
            Self(root)
        }
    }

    /// Bibliothèque d'un dossier de projet.
    pub fn open(root: &Path) -> Library {
        Library::open(&root.join("images"), &root.join("scripts"))
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn repaint() -> Repaint {
        Repaint::default()
    }

    pub fn new_machine(name: &str) -> NewMachine {
        NewMachine {
            name: name.into(),
            memory_mib: 1024,
            cpus: 3,
            disk_mib: 64,
            network: None,
            iso: None,
            windows: false,
            android: None,
        }
    }

    #[test]
    fn machines_survive_a_restart_until_deleted() {
        let root = TempRoot::new("bibliotheque");
        let mut library = open(&root.0);
        library.create(new_machine(" Été / test ")).unwrap();
        library.create(new_machine("Été / test")).unwrap();

        let mut library = open(&root.0);
        assert!(library.error.is_none());
        assert_eq!(library.machines.len(), 2);
        let machine = &mut library.machines[0];
        assert_eq!(machine.config.name, "Été / test");
        assert_eq!(machine.config.memory_mib, 1024);
        assert_eq!(machine.config.cpus, 3);
        assert!(machine.status() == Status::Incomplete);
        let (capacity, used) = machine.disk_usage().unwrap();
        assert_eq!(capacity, 64 << 20);
        assert!(used < 1 << 20, "disque non creux : {used}");

        library.delete(1).unwrap();
        library.delete(0).unwrap();
        assert_eq!(open(&root.0).machines.len(), 0);
        assert_eq!(fs::read_dir(&library.dir).unwrap().count(), 0);
    }

    #[test]
    fn older_machines_are_still_read() {
        let root = TempRoot::new("anciennes");
        let mut library = open(&root.0);
        for (name, network) in [("a", true), ("b", true), ("c", false)] {
            let text = format!(
                "name = '{name}'\nmemory_mib = 512\nnetwork = {network}\ndisk = 'd'\ninstalled = true"
            );
            let dir = library.create_dir(name).unwrap();
            fs::write(dir.join(CONFIG_FILE), text).unwrap();
        }
        library = open(&root.0);
        assert!(library.error.is_none());
        library.save_changes();
        let library = open(&root.0);
        let cards = |index: usize| &library.machines[index].config.cards;
        assert_eq!(library.machines[0].config.cpus, 1);
        assert!(cards(0)[0].link == Link::Nat && cards(1)[0].link == Link::Nat);
        assert_ne!(cards(0)[0].mac, cards(1)[0].mac);
        assert!(cards(2).is_empty());
        assert!(library.machines.iter().all(|m| !m.unsaved));
    }

    #[test]
    fn deleted_networks_leave_unplugged_cards() {
        let root = TempRoot::new("reseau-supprime");
        let mut library = open(&root.0);
        library
            .store_network(&library.networks.suggestion())
            .unwrap();
        let link = Link::Network(library.networks.list[0].id);
        let new = NewMachine {
            network: Some(link),
            ..new_machine("Reliée")
        };
        let index = library.create(new).unwrap();
        let mut second = Card::new(Link::Nat);
        second.rules = vec![Rule::suggest(&[], String::new())];
        let config = &mut library.machines[index].config;
        config.cards.push(second);
        config.installed = true;
        library.machines[index].save().unwrap();

        // Une VM importée n'ouvre aucun port et ne rejoint aucun réseau.
        let mut library = open(&root.0);
        assert!(library.machines[0].config.cards[0].link == link);
        assert_eq!(library.machines[0].config.cards[1].rules.len(), 1);
        let file = library.machines[0].dir.join(CONFIG_FILE);
        let copy = library.import(&file, &repaint()).unwrap();
        let cards = &library.machines[copy].config.cards;
        assert!(cards[0].link == Link::Unplugged && cards[1].link == Link::Nat);
        assert!(cards[1].rules.is_empty());
        wait_until_idle(&mut library);

        library.delete_network(1).unwrap();
        library.save_changes();
        let library = open(&root.0);
        assert!(library.networks.list.is_empty());
        let cards = library.machines.iter().map(|m| &m.config.cards);
        assert!(cards.into_iter().all(|c| c[0].link == Link::Unplugged));
    }

    #[test]
    fn script_machine_is_adopted_once() {
        let root = TempRoot::new("adoption");
        let disk = root.0.join("images").join("alpine").join("alpine.img");
        DiskImage::create(&disk, 1 << 20).unwrap();
        for _ in 0..2 {
            let mut library = open(&root.0);
            assert_eq!(library.machines.len(), 1);
            assert!(library.machines[0].status() == Status::Off);
            assert_eq!(library.machines[0].disk_usage().unwrap().0, 1 << 20);
        }
    }

    pub fn wait_until_idle(library: &mut Library) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while library.active_count() > 0 {
            assert!(Instant::now() < deadline, "tâche bloquée");
            library.update(&repaint());
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn imported_machine_is_an_independent_copy() {
        let root = TempRoot::new("importation");
        let mut library = open(&root.0);
        library.create(new_machine("Source")).unwrap();
        let file = library.machines[0].dir.join(CONFIG_FILE);
        assert!(library.import(&file, &repaint()).is_err(), "VM incomplète");

        library.machines[0].config.installed = true;
        library.machines[0].save().unwrap();
        let mut disk = DiskImage::open(&library.machines[0].disk(), false).unwrap();
        disk.write_at(5 << 20, b"kernos").unwrap();
        drop(disk);
        library.import(&file, &repaint()).unwrap();
        wait_until_idle(&mut library);
        assert!(library.error.is_none());

        library.delete(0).unwrap();
        let mut library = open(&root.0);
        assert_eq!(library.machines.len(), 1);
        let machine = &mut library.machines[0];
        assert!(machine.status() == Status::Off);
        assert!(
            machine.disk_usage().unwrap().1 < 4 << 20,
            "copie non creuse"
        );
        let mut text = [0; 6];
        let mut disk = DiskImage::open(&machine.disk(), true).unwrap();
        disk.read_at(5 << 20, &mut text).unwrap();
        assert_eq!(&text, b"kernos");
    }

    #[test]
    fn failed_and_interrupted_imports_leave_nothing() {
        let root = TempRoot::new("importation-ratee");
        let mut library = open(&root.0);
        library.create(new_machine("Source")).unwrap();
        let machine = &mut library.machines[0];
        machine.config.installed = true;
        machine.save().unwrap();
        fs::remove_file(machine.disk()).unwrap();
        let file = machine.dir.join(CONFIG_FILE);
        library.import(&file, &repaint()).unwrap();
        wait_until_idle(&mut library);
        assert!(library.error.is_some());
        assert_eq!(library.machines.len(), 1);

        let cut = library.create_dir("coupée").unwrap();
        fs::write(cut.join(PARTIAL_DISK_FILE), b"debut").unwrap();
        assert!(open(&root.0).error.is_none());
        assert!(!cut.exists());
    }

    #[test]
    fn iso_machine_keeps_its_iso_until_ejected() {
        let root = TempRoot::new("iso");
        let iso = root.0.join("debian-13.8.0-amd64-netinst.iso");
        fs::write(&iso, [0; 40_000]).unwrap();
        assert!(check_iso(&iso).is_err());
        let mut image = [0; 40_000];
        image[32_769..32_774].copy_from_slice(b"CD001");
        fs::write(&iso, image).unwrap();
        assert_eq!(check_iso(&iso), Ok(false));
        image[33_086..33_107].copy_from_slice(b"MICROSOFT CORPORATION");
        fs::write(&iso, image).unwrap();
        assert_eq!(check_iso(&iso), Ok(true));
        assert_eq!(name_from_iso(&iso), "Debian");
        // L'étiquette passe avant le nom du fichier.
        assert_eq!(System::of_iso(&iso), Some(System::Debian));
        image[32_808..32_811].copy_from_slice(b"PVE");
        fs::write(&iso, image).unwrap();
        assert_eq!(System::of_iso(&iso), Some(System::Proxmox));

        let mut library = open(&root.0);
        let new = NewMachine {
            iso: Some(iso.clone()),
            ..new_machine("Debian")
        };
        library.create(new).unwrap();
        assert_eq!(library.free_name("Debian"), "Debian 2");

        // Le logo reste une fois l'ISO éjectée et la VM renommée.
        library.machines[0].eject().unwrap();
        library.machines[0].config.name = "Serveur".into();
        library.machines[0].save().unwrap();
        let mut library = open(&root.0);
        let config = &mut library.machines[0].config;
        assert_eq!(config.system(), Some(System::Proxmox));
        // Pour une VM d'avant ce réglage, il vient du nom de l'ISO, puis du sien.
        config.system = None;
        assert_eq!(config.system(), None);
        config.name = "Ubuntu 2".into();
        assert_eq!(config.system(), Some(System::Ubuntu));
        config.uefi.as_mut().unwrap().iso = Some(iso.clone());
        library.machines[0].save().unwrap();

        let mut library = open(&root.0);
        assert_eq!(library.machines[0].config.system(), Some(System::Debian));
        let options = |library: &Library| {
            let config = &library.machines[0].config;
            let uefi = config.uefi.as_ref().unwrap();
            library.files.uefi_options(uefi, config, "dossier".as_ref())
        };
        assert!(library.machines[0].status() == Status::Off);
        assert!(options(&library).unwrap().contains(&iso.clone().into()));
        assert!(!options(&library).unwrap().contains(&"--windows".into()));
        library.machines[0].config.uefi.as_mut().unwrap().windows = true;
        assert!(options(&library).unwrap().contains(&"--windows".into()));

        // Le son est là d'office, même pour une VM d'avant ce réglage.
        assert!(options(&library).unwrap().contains(&"--sound".into()));
        library.machines[0].config.uefi.as_mut().unwrap().sound = false;
        assert!(!options(&library).unwrap().contains(&"--sound".into()));
        let old = "iso = 'a.iso'\nresolution = [1280, 720]";
        assert!(toml::from_str::<Uefi>(old).unwrap().sound);

        // L'écran suit la fenêtre d'office.
        assert!(toml::from_str::<Uefi>(old).unwrap().resizable);
        let resizable = "--resizable".into();
        assert!(options(&library).unwrap().contains(&resizable), "Windows");

        // Ni puce ni démarrage sécurisé pour une VM d'avant ce réglage.
        assert!(!toml::from_str::<Uefi>(old).unwrap().security);
        let chip = Path::new("dossier").join(TPM_FILE).into();
        assert!(!options(&library).unwrap().contains(&chip));
        library.machines[0].config.uefi.as_mut().unwrap().security = true;
        assert!(options(&library).unwrap().contains(&chip));

        // Le presse-papiers n'est partagé que sur demande.
        assert!(!toml::from_str::<Uefi>(old).unwrap().clipboard);
        let clipboard = "--clipboard".into();
        assert!(!options(&library).unwrap().contains(&clipboard));
        library.machines[0].config.uefi.as_mut().unwrap().clipboard = true;
        assert!(options(&library).unwrap().contains(&clipboard), "Windows");
        library.machines[0].config.uefi.as_mut().unwrap().windows = false;
        assert!(options(&library).unwrap().contains(&clipboard));
        assert!(options(&library).unwrap().contains(&resizable));
        library.machines[0].config.uefi.as_mut().unwrap().resizable = false;
        assert!(!options(&library).unwrap().contains(&resizable));

        // La 3D n'est utilisée que sur demande, et jamais avec Windows.
        assert!(!toml::from_str::<Uefi>(old).unwrap().accelerated);
        let has = |library: &Library, option: &str| {
            let options = options(library).unwrap();
            options.contains(&option.into())
        };
        library.machines[0].config.uefi.as_mut().unwrap().nvidia = true;
        library.machines[0].config.uefi.as_mut().unwrap().vulkan = true;
        assert!(!has(&library, "--vulkan"));
        assert!(!has(&library, "--acceleration") && !has(&library, "--nvidia"));
        library.machines[0]
            .config
            .uefi
            .as_mut()
            .unwrap()
            .accelerated = true;
        assert!(has(&library, "--acceleration") && has(&library, "--nvidia"));
        assert!(has(&library, "--vulkan"));
        assert!(library.machines[0].config.is_accelerated());
        library.machines[0].config.uefi.as_mut().unwrap().windows = true;
        assert!(!has(&library, "--acceleration") && !has(&library, "--nvidia"));

        fs::remove_file(&iso).unwrap();
        assert!(options(&library).is_err(), "ISO disparue");
        library.machines[0].config.uefi.as_mut().unwrap().iso = None;
        assert!(options(&library).is_ok());
    }

    #[test]
    fn android_gets_two_disks_and_a_touch_screen() {
        let root = TempRoot::new("android");
        let mut library = open(&root.0);
        let mut new = new_machine("Téléphone");
        new.android = Some(Android::Lineage);
        new.disk_mib = Android::Lineage.min_disk_mib();
        library.create(new).unwrap();
        let library = open(&root.0);
        let machine = &library.machines[0];
        // Rien n'est encore téléchargé.
        assert!(machine.status() == Status::Incomplete);
        assert_eq!(machine.config.system(), Some(System::Android));
        let uefi = machine.config.uefi.as_ref().unwrap();
        let options = library
            .files
            .uefi_options(uefi, &machine.config, &machine.dir);
        let options = options.unwrap();
        let split = options.iter().position(|option| option == "--split-disk");
        assert_eq!(options[split.unwrap() + 1], "5120");
        for option in ["--touch", "--resizable", "--acceleration"] {
            assert!(options.contains(&option.into()), "{option}");
        }
    }

    #[test]
    fn android_of_google_gets_a_third_disk() {
        let root = TempRoot::new("android-google");
        let mut library = open(&root.0);
        let mut new = new_machine("Téléphone");
        new.android = Some(Android::Google);
        new.disk_mib = Android::Google.min_disk_mib();
        assert_eq!(new.disk_mib, 5120 + 4096 + 3072);
        library.create(new).unwrap();
        let library = open(&root.0);
        let machine = &library.machines[0];
        assert!(machine.status() == Status::Incomplete);
        assert_eq!(machine.config.android(), Some(Android::Google));
        let uefi = machine.config.uefi.as_ref().unwrap();
        let options = library
            .files
            .uefi_options(uefi, &machine.config, &machine.dir);
        let options = options.unwrap();
        let image = options.iter().position(|option| option == "--split-image");
        assert_eq!(options[image.unwrap() + 1], "4197683200");

        // L'avancement suit les deux archives, dont la première est déjà extraite.
        let total = ANDROID_ARCHIVE.1 + GOOGLE_ARCHIVE.1;
        assert_eq!(machine.download_progress(), Some((0, total)));
        fs::write(machine.dir.join(ANDROID_ARCHIVE.0), [0; 10]).unwrap();
        assert_eq!(machine.download_progress(), Some((10, total)));
        fs::write(machine.dir.join(ANDROID_IMAGE), []).unwrap();
        fs::write(machine.dir.join(GOOGLE_ARCHIVE.0), [0; 5]).unwrap();
        let done = ANDROID_ARCHIVE.1 + 5;
        assert_eq!(machine.download_progress(), Some((done, total)));
    }

    #[test]
    fn an_android_iso_is_accelerated() {
        let root = TempRoot::new("android-iso");
        let mut library = open(&root.0);
        for (iso, expected) in [("android-x86_64-16.0.iso", true), ("debian-13.iso", false)] {
            let mut new = new_machine(iso);
            new.iso = Some(iso.into());
            let index = library.create(new).unwrap();
            let config = &library.machines[index].config;
            assert_eq!(config.is_accelerated(), expected, "{iso}");
            assert!(!config.is_android(), "{iso}");
        }
    }

    #[test]
    fn shared_folder_is_checked_before_booting() {
        let root = TempRoot::new("partage");
        let folder = TempRoot::new("partage-dossier");
        let mut library = open(&root.0);
        let index = library.create(new_machine("Partage")).unwrap();
        let share = |folder: &Path, read_only| Share {
            folder: folder.into(),
            read_only,
        };
        let options = |folder: &Path, read_only| {
            let options = library.files.share_options(&share(folder, read_only));
            options.map(|options| options.len())
        };
        assert_eq!(options(&folder.0, false), Ok(2));
        assert_eq!(options(&folder.0, true), Ok(3));
        assert!(options(&folder.0.join("absent"), true).is_err());
        for own in [&root.0, &library.dir, root.0.parent().unwrap()] {
            assert!(options(own, false).is_err(), "{}", own.display());
            assert_eq!(options(own, true), Ok(3));
        }

        let config = &mut library.machines[index].config;
        config.cards = vec![Card::new(Link::Unplugged)];
        assert!(config.can_share());
        config.uefi = Some(Uefi {
            iso: None,
            resolution: RESOLUTIONS[0],
            resizable: true,
            windows: true,
            sound: true,
            clipboard: false,
            security: false,
            accelerated: false,
            nvidia: false,
            vulkan: false,
            android: None,
            google: None,
        });
        assert!(!config.can_share());
        config.cards[0].link = Link::Nat;
        assert!(config.can_share());

        // Une VM importée arrive sans partage.
        let machine = &mut library.machines[index];
        machine.config.share = Some(share(&folder.0, false));
        machine.config.inbox = true;
        machine.config.installed = true;
        machine.save().unwrap();
        let mut library = open(&root.0);
        assert!(library.machines[0].config.share.is_some());
        assert!(library.machines[0].config.inbox);
        let file = library.machines[0].dir.join(CONFIG_FILE);
        library.import(&file, &repaint()).unwrap();
        wait_until_idle(&mut library);
        let shares = library.machines.iter().filter(|m| m.config.share.is_some());
        assert_eq!((library.machines.len(), shares.count()), (2, 1));
        let inboxes = library.machines.iter().filter(|m| m.config.inbox);
        assert_eq!(inboxes.count(), 1);
    }

    #[test]
    fn a_paused_machine_stays_as_it_is_until_resumed_or_given_up() {
        let root = TempRoot::new("pause");
        let mut library = open(&root.0);
        library.create(new_machine("Figée")).unwrap();
        library.machines[0].config.installed = true;
        library.machines[0].save().unwrap();
        fs::write(library.machines[0].dir.join(PAUSE_FILE), [0; 9]).unwrap();

        let mut library = open(&root.0);
        let machine = &mut library.machines[0];
        assert!(machine.status() == Status::Paused && !machine.is_active());
        assert_eq!(machine.paused_size(), Some(9));
        assert!(machine.lock_reason().is_some());
        let file = machine.dir.join(CONFIG_FILE);
        assert!(library.lab_card(0, &[]).is_err());
        assert!(library.import(&file, &repaint()).is_err());

        library.machines[0].discard_pause().unwrap();
        assert!(library.machines[0].lock_reason().is_none());
        let mut library = open(&root.0);
        assert!(library.machines[0].status() == Status::Off);
        library.machines[0].take_snapshot("a", &repaint()).unwrap();
        wait_until_idle(&mut library);
    }

    #[test]
    fn folder_names_are_safe() {
        for (name, folder) in [
            ("Alpine Linux", "vm-alpine-linux"),
            ("../..\\x:?", "vm-x"),
            ("日本", "vm"),
            ("CON", "vm-con"),
        ] {
            assert_eq!(folder_name(name), folder);
        }
    }
}
