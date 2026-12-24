//! Bibliothèque de VM : un dossier par VM, avec sa configuration et son disque.

use std::ffi::OsString;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use serde::{Deserialize, Serialize};
use vmm_core::DiskImage;

use crate::screen::Screen;
use crate::session::{Exit, Repaint, Session, SharedTerminal, hide_console};

const CONFIG_FILE: &str = "vm.toml";
const DISK_FILE: &str = "disque.img";
/// Disque en cours de copie ; sans `vm.toml` à côté, l'importation a été coupée.
const PARTIAL_DISK_FILE: &str = "disque.partiel";
/// Affiché par `alpine-install.sh` quand tout s'est bien passé.
const INSTALL_SUCCESS: &str = "INSTALLATION REUSSIE";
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
    pub network: bool,
    /// Relatif au dossier de la VM.
    disk: PathBuf,
    /// Faux tant que l'installation automatique d'Alpine n'est pas finie.
    installed: bool,
    /// Présent pour une VM créée depuis une ISO ; sinon, c'est Alpine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uefi: Option<Uefi>,
}

/// Réglages d'une VM démarrée par le firmware UEFI, avec un écran.
#[derive(Clone, Serialize, Deserialize)]
pub struct Uefi {
    /// ISO insérée, démarrée avant le disque.
    pub iso: Option<PathBuf>,
    pub resolution: (u32, u32),
    /// Matériel dont Windows a les pilotes. Un système installé ne supporterait
    /// pas d'en changer.
    #[serde(default)]
    pub windows: bool,
}

/// Résolutions proposées, au format de l'aperçu.
pub const RESOLUTIONS: [(u32, u32); 3] = [(1280, 720), (1600, 900), (1920, 1080)];

/// Ce que l'utilisateur choisit à la création.
#[derive(Clone)]
pub struct NewMachine {
    pub name: String,
    pub memory_mib: u64,
    pub disk_mib: u64,
    pub network: bool,
    /// ISO à démarrer ; sinon, Alpine est installé automatiquement.
    pub iso: Option<PathBuf>,
    pub windows: bool,
}

enum Activity {
    Off,
    Importing(Receiver<Result<(), String>>),
    Downloading(Receiver<Result<(), String>>),
    Installing(Session),
    Running(Session),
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
}

pub struct Machine {
    dir: PathBuf,
    pub config: Config,
    activity: Activity,
    /// Dernier écran, conservé après l'arrêt.
    pub terminal: Option<SharedTerminal>,
    pub screen: Option<Arc<Screen>>,
    /// La VM a demandé à redémarrer, mais son ISO est encore insérée.
    pub restart_pending: bool,
    pub error: Option<String>,
    /// Réglages modifiés, pas encore enregistrés.
    pub unsaved: bool,
    usage: Option<(Instant, u64, u64)>,
}

impl Machine {
    fn load(dir: PathBuf) -> Result<Self, String> {
        let path = dir.join(CONFIG_FILE);
        let text = fs::read_to_string(&path).map_err(|e| format!("{} : {e}", path.display()))?;
        let config = toml::from_str(&text).map_err(|e| format!("{} : {e}", path.display()))?;
        Ok(Self::new(dir, config))
    }

    fn new(dir: PathBuf, config: Config) -> Self {
        Self {
            dir,
            config,
            activity: Activity::Off,
            terminal: None,
            screen: None,
            restart_pending: false,
            error: None,
            unsaved: false,
            usage: None,
        }
    }

    fn save(&self) -> Result<(), String> {
        let text = toml::to_string(&self.config).map_err(|e| e.to_string())?;
        // Un fichier complet remplace l'ancien : jamais de configuration à moitié écrite.
        let temporary = self.dir.join("vm.toml.nouveau");
        fs::write(&temporary, text)
            .and_then(|()| fs::rename(&temporary, self.dir.join(CONFIG_FILE)))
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
        let used = DiskImage::usage(&self.disk()).map_or(0, |(_, used)| used);
        is_windows && used > SMALLEST_WINDOWS
    }

    fn eject(&mut self) -> Result<(), String> {
        if let Some(uefi) = &mut self.config.uefi {
            uefi.iso = None;
        }
        self.save()
    }

    /// Montre le disque dans l'explorateur de fichiers.
    pub fn reveal_disk(&self) -> Result<(), String> {
        // Sans les « .. », que l'explorateur ne comprend pas ici.
        let disk = std::path::absolute(self.disk()).map_err(|e| e.to_string())?;
        let mut command = Command::new("explorer.exe");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.raw_arg(format!("/select,\"{}\"", disk.display()));
        }
        #[cfg(not(windows))]
        command.arg(disk);
        let shown = command.spawn().map(|_| ());
        shown.map_err(|e| format!("ouverture du dossier impossible : {e}"))
    }

    pub fn status(&self) -> Status {
        match &self.activity {
            Activity::Off if self.config.installed => Status::Off,
            Activity::Off => Status::Incomplete,
            Activity::Importing(_) => Status::Importing,
            Activity::Downloading(_) => Status::Downloading,
            Activity::Installing(session) => {
                let screen = session.terminal.lock().unwrap().text();
                let reached = |&(marker, _): &(&str, &str)| screen.contains(marker);
                Status::Installing(INSTALL_STEPS.iter().rposition(reached).unwrap_or(0))
            }
            Activity::Running(_) => Status::Running,
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.activity, Activity::Off)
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

    /// Envoie une saisie à la VM ; l'installateur, lui, n'attend rien.
    pub fn send(&self, bytes: &[u8]) {
        if let Activity::Running(session) = &self.activity {
            session.send(bytes);
        }
    }

    /// Capacité du disque et place réellement occupée, en octets.
    pub fn disk_usage(&mut self) -> Option<(u64, u64)> {
        match self.usage {
            Some((when, ..)) if when.elapsed() < USAGE_REFRESH => {}
            _ => {
                self.usage = DiskImage::usage(&self.disk())
                    .ok()
                    .map(|(capacity, used)| (Instant::now(), capacity, used));
            }
        }
        self.usage.map(|(_, capacity, used)| (capacity, used))
    }

    /// Démarre la VM ou, si elle est incomplète, reprend son installation.
    pub fn start(&mut self, files: &Files, repaint: &Repaint) {
        if self.is_active() {
            return;
        }
        self.error = None;
        self.restart_pending = false;
        let result = if files.are_present(self.config.uefi.is_some()) {
            self.launch(files, repaint)
        } else {
            self.terminal = None;
            self.screen = None;
            let result = files.download(self.config.uefi.is_some(), repaint.clone());
            self.activity = Activity::Downloading(result);
            Ok(())
        };
        if let Err(error) = result {
            self.error = Some(error);
        }
    }

    fn launch(&mut self, files: &Files, repaint: &Repaint) -> Result<(), String> {
        if self.config.installed {
            self.boot(files, repaint)
        } else {
            self.install(files, repaint)
        }
    }

    pub fn stop(&mut self) {
        match &mut self.activity {
            Activity::Installing(session) | Activity::Running(session) => session.stop(),
            Activity::Off | Activity::Importing(_) | Activity::Downloading(_) => {}
        }
    }

    fn boot(&mut self, files: &Files, repaint: &Repaint) -> Result<(), String> {
        let mut options = match &self.config.uefi {
            Some(uefi) => files.uefi_options(uefi, &self.config, &self.disk())?,
            None => {
                let mut options = files.boot_options(&self.config, &self.disk());
                options.extend(["--append".into(), BOOT_OPTIONS.into()]);
                options
            }
        };
        if self.config.network {
            options.push("--net".into());
        }
        let has_screen = self.config.uefi.is_some();
        let session =
            Session::start(options, has_screen, repaint.clone()).map_err(|e| e.to_string())?;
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
        let session = Session::start(options, false, repaint.clone()).map_err(|e| e.to_string())?;
        self.terminal = Some(session.terminal.clone());
        self.activity = Activity::Installing(session);
        Ok(())
    }

    /// Prend acte de ce qui s'est terminé depuis le dernier appel.
    pub fn update(&mut self, files: &Files, repaint: &Repaint) {
        let result = match &mut self.activity {
            // La bibliothèque suit les importations, qui peuvent retirer la VM.
            Activity::Off | Activity::Importing(_) => return,
            Activity::Downloading(result) => match result.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Ok(())) => self.launch(files, repaint),
                Ok(Err(error)) => {
                    self.activity = Activity::Off;
                    Err(error)
                }
                Err(TryRecvError::Disconnected) => {
                    self.activity = Activity::Off;
                    Err("le téléchargement s'est interrompu".into())
                }
            },
            Activity::Installing(session) => {
                let Some(exit) = session.poll() else { return };
                let screen = session.terminal.lock().unwrap().text();
                self.activity = Activity::Off;
                match exit {
                    Exit::PoweredOff if screen.contains(INSTALL_SUCCESS) => {
                        self.config.installed = true;
                        self.save()
                    }
                    Exit::Stopped => Err("installation interrompue".into()),
                    Exit::Failed(error) => Err(error),
                    _ => Err("l'installation a échoué ; la console en donne la raison".into()),
                }
            }
            Activity::Running(session) => {
                let Some(exit) = session.poll() else { return };
                self.activity = Activity::Off;
                match exit {
                    Exit::Reboot if self.has_windows_on_disk() => {
                        self.eject().and_then(|()| self.boot(files, repaint))
                    }
                    // L'ISO relancerait l'installation : l'utilisateur décide.
                    Exit::Reboot if self.iso().is_some() => {
                        self.restart_pending = true;
                        Ok(())
                    }
                    Exit::Reboot => self.boot(files, repaint),
                    Exit::PoweredOff | Exit::Stopped => Ok(()),
                    Exit::Failed(error) => Err(error),
                }
            }
        };
        if let Err(error) = result {
            self.activity = Activity::Off;
            self.error = Some(error);
        }
    }
}

/// Fichiers partagés par toutes les VM.
pub struct Files {
    alpine: PathBuf,
    firmware: PathBuf,
    download_script: PathBuf,
    firmware_script: PathBuf,
    install_script: PathBuf,
}

impl Files {
    fn kernel(&self) -> PathBuf {
        self.alpine.join("vmlinuz-virt")
    }

    fn initrd(&self) -> PathBuf {
        self.alpine.join("initramfs-virt")
    }

    fn iso(&self) -> PathBuf {
        let is_iso = |path: &PathBuf| path.extension().is_some_and(|e| e == "iso");
        let entries = fs::read_dir(&self.alpine).into_iter().flatten().flatten();
        let newest = entries.map(|entry| entry.path()).filter(is_iso).max();
        newest.unwrap_or_else(|| self.alpine.join("alpine.iso"))
    }

    /// Vrai si une VM UEFI, ou Alpine, peut démarrer sans rien télécharger.
    pub fn are_present(&self, uefi: bool) -> bool {
        if uefi {
            return self.firmware.is_file();
        }
        [self.kernel(), self.initrd(), self.iso()]
            .iter()
            .all(|path| path.is_file())
    }

    fn boot_options(&self, config: &Config, disk: &Path) -> Vec<OsString> {
        vec![
            "--kernel".into(),
            self.kernel().into(),
            "--initrd".into(),
            self.initrd().into(),
            "--memory".into(),
            config.memory_mib.to_string().into(),
            "--disk".into(),
            disk.into(),
        ]
    }

    fn uefi_options(
        &self,
        uefi: &Uefi,
        config: &Config,
        disk: &Path,
    ) -> Result<Vec<OsString>, String> {
        let (width, height) = uefi.resolution;
        let mut options = vec![
            "--firmware".into(),
            self.firmware.clone().into(),
            format!("--display={width}x{height}").into(),
            "--memory".into(),
            config.memory_mib.to_string().into(),
            "--disk".into(),
            disk.into(),
        ];
        if uefi.windows {
            options.push("--windows".into());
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

    /// Télécharge et vérifie le firmware UEFI, ou Alpine, en arrière-plan.
    fn download(&self, uefi: bool, repaint: Repaint) -> Receiver<Result<(), String>> {
        let (script, what) = match uefi {
            true => (&self.firmware_script, "du firmware UEFI"),
            false => (&self.download_script, "d'Alpine"),
        };
        let mut command = Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script);
        hide_console(&mut command);
        let (tx, rx) = channel();
        thread::spawn(move || {
            let result = match command.output() {
                Ok(output) if output.status.success() => Ok(()),
                Ok(output) => {
                    let details = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                    Err(format!("téléchargement {what} impossible\n{details}"))
                }
                Err(e) => Err(format!("téléchargement {what} impossible : {e}")),
            };
            // Échoue si l'interface s'est fermée entre-temps.
            let _ = tx.send(result);
            repaint();
        });
        rx
    }
}

pub struct Library {
    dir: PathBuf,
    pub files: Files,
    pub machines: Vec<Machine>,
    /// VM illisibles au chargement.
    pub error: Option<String>,
}

impl Library {
    /// `root` est le dossier du projet, qui contient `images` et `scripts`.
    pub fn open(root: &Path) -> Self {
        let mut library = Self {
            dir: root.join("images").join("vms"),
            files: Files {
                alpine: root.join("images").join("alpine"),
                firmware: root.join("images").join("firmware").join("CLOUDHV.fd"),
                firmware_script: root.join("scripts").join("fetch-firmware.ps1"),
                download_script: root.join("scripts").join("fetch-alpine.ps1"),
                install_script: root.join("scripts").join("alpine-install.sh"),
            },
            machines: Vec::new(),
            error: None,
        };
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
        library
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
            network: true,
            disk,
            installed: true,
            uefi: None,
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
        let index = self.add(Config {
            name: new.name.trim().to_owned(),
            memory_mib: new.memory_mib,
            network: new.network,
            disk: DISK_FILE.into(),
            installed: new.iso.is_some(),
            uefi: new.iso.map(|iso| Uefi {
                iso: Some(iso),
                resolution: RESOLUTIONS[0],
                windows: new.windows,
            }),
        })?;
        let machine = &self.machines[index];
        if let Err(e) = DiskImage::create(&machine.disk(), new.disk_mib << 20) {
            let machine = self.machines.remove(index);
            let _ = fs::remove_dir_all(machine.dir);
            return Err(format!("création du disque impossible : {e}"));
        }
        let dir = machine.dir.clone();
        self.sort();
        let position = self.machines.iter().position(|m| m.dir == dir);
        Ok(position.expect("la VM vient d'être ajoutée"))
    }

    /// Copie dans la bibliothèque la VM décrite par ce `vm.toml`, disque compris.
    pub fn import(&mut self, file: &Path, repaint: &Repaint) -> Result<usize, String> {
        let source = file.parent().ok_or("fichier introuvable")?;
        let text = fs::read_to_string(file).map_err(|e| format!("{} : {e}", file.display()))?;
        let mut config: Config = toml::from_str(&text)
            .map_err(|_| format!("{} ne décrit pas une VM Kernos", file.display()))?;
        if !config.installed {
            return Err("cette VM n'est pas entièrement installée".into());
        }
        let from = source.join(&config.disk);
        config.disk = DISK_FILE.into();
        if let Some(uefi) = &mut config.uefi {
            // Une ISO restée sur l'autre PC empêcherait la VM de démarrer.
            uefi.iso = uefi.iso.take().filter(|iso| iso.is_file());
        }
        let dir = self
            .create_dir(&config.name)
            .map_err(|e| format!("création du dossier de la VM impossible : {e}"))?;

        let (tx, rx) = channel();
        let (to, repaint) = (dir.clone(), repaint.clone());
        thread::spawn(move || {
            let partial = to.join(PARTIAL_DISK_FILE);
            let result = copy_disk(&from, &partial)
                .and_then(|()| fs::rename(&partial, to.join(DISK_FILE)))
                .map_err(|e| format!("copie de {} impossible : {e}", from.display()));
            // Échoue si l'interface s'est fermée entre-temps.
            let _ = tx.send(result);
            repaint();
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
            if let Err(error) = result.and_then(|()| machine.save()) {
                let machine = self.machines.remove(index);
                let _ = fs::remove_dir_all(machine.dir);
                self.error = Some(error);
            }
        }
    }

    /// Supprime définitivement une VM éteinte et son disque.
    pub fn delete(&mut self, index: usize) -> Result<(), String> {
        let machine = &self.machines[index];
        if machine.is_active() {
            return Err("arrêtez d'abord cette VM".into());
        }
        let remove_disk = match fs::remove_file(machine.disk()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        remove_disk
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
            machine.update(&self.files, repaint);
        }
    }

    pub fn active_count(&self) -> usize {
        self.machines.iter().filter(|m| m.is_active()).count()
    }
}

/// Copie un disque sans écrire ses zones vides : la copie reste creuse.
fn copy_disk(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = DiskImage::open(from, true)?;
    let size = source.sectors() * 512;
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
mod tests {
    use super::*;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(name: &str) -> Self {
            let name = format!("vmstudio-{}-{name}", std::process::id());
            let root = std::env::temp_dir().join(name);
            fs::create_dir_all(root.join("images").join("alpine")).unwrap();
            Self(root)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn new_machine(name: &str) -> NewMachine {
        NewMachine {
            name: name.into(),
            memory_mib: 1024,
            disk_mib: 64,
            network: false,
            iso: None,
            windows: false,
        }
    }

    #[test]
    fn machines_survive_a_restart_until_deleted() {
        let root = TempRoot::new("bibliotheque");
        let mut library = Library::open(&root.0);
        library.create(new_machine(" Été / test ")).unwrap();
        library.create(new_machine("Été / test")).unwrap();

        let mut library = Library::open(&root.0);
        assert!(library.error.is_none());
        assert_eq!(library.machines.len(), 2);
        let machine = &mut library.machines[0];
        assert_eq!(machine.config.name, "Été / test");
        assert_eq!(machine.config.memory_mib, 1024);
        assert!(machine.status() == Status::Incomplete);
        let (capacity, used) = machine.disk_usage().unwrap();
        assert_eq!(capacity, 64 << 20);
        assert!(used < 1 << 20, "disque non creux : {used}");

        library.delete(1).unwrap();
        library.delete(0).unwrap();
        assert_eq!(Library::open(&root.0).machines.len(), 0);
        assert_eq!(fs::read_dir(&library.dir).unwrap().count(), 0);
    }

    #[test]
    fn script_machine_is_adopted_once() {
        let root = TempRoot::new("adoption");
        let disk = root.0.join("images").join("alpine").join("alpine.img");
        DiskImage::create(&disk, 1 << 20).unwrap();
        for _ in 0..2 {
            let mut library = Library::open(&root.0);
            assert_eq!(library.machines.len(), 1);
            assert!(library.machines[0].status() == Status::Off);
            assert_eq!(library.machines[0].disk_usage().unwrap().0, 1 << 20);
        }
    }

    fn wait_for_imports(library: &mut Library) {
        let repaint: Repaint = std::sync::Arc::new(|| ());
        let deadline = Instant::now() + Duration::from_secs(20);
        while library.active_count() > 0 {
            assert!(Instant::now() < deadline, "importation bloquée");
            library.update(&repaint);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn imported_machine_is_an_independent_copy() {
        let root = TempRoot::new("importation");
        let repaint: Repaint = std::sync::Arc::new(|| ());
        let mut library = Library::open(&root.0);
        library.create(new_machine("Source")).unwrap();
        let file = library.machines[0].dir.join(CONFIG_FILE);
        assert!(library.import(&file, &repaint).is_err(), "VM incomplète");

        library.machines[0].config.installed = true;
        library.machines[0].save().unwrap();
        let mut disk = DiskImage::open(&library.machines[0].disk(), false).unwrap();
        disk.write_at(5 << 20, b"kernos").unwrap();
        drop(disk);
        library.import(&file, &repaint).unwrap();
        wait_for_imports(&mut library);
        assert!(library.error.is_none());

        library.delete(0).unwrap();
        let mut library = Library::open(&root.0);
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
        let repaint: Repaint = std::sync::Arc::new(|| ());
        let mut library = Library::open(&root.0);
        library.create(new_machine("Source")).unwrap();
        let machine = &mut library.machines[0];
        machine.config.installed = true;
        machine.save().unwrap();
        fs::remove_file(machine.disk()).unwrap();
        let file = machine.dir.join(CONFIG_FILE);
        library.import(&file, &repaint).unwrap();
        wait_for_imports(&mut library);
        assert!(library.error.is_some());
        assert_eq!(library.machines.len(), 1);

        let cut = library.create_dir("coupée").unwrap();
        fs::write(cut.join(PARTIAL_DISK_FILE), b"debut").unwrap();
        assert!(Library::open(&root.0).error.is_none());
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

        let mut library = Library::open(&root.0);
        let new = NewMachine {
            iso: Some(iso.clone()),
            ..new_machine("Debian")
        };
        library.create(new).unwrap();
        assert_eq!(library.free_name("Debian"), "Debian 2");

        let mut library = Library::open(&root.0);
        let options = |library: &Library| {
            let config = &library.machines[0].config;
            let uefi = config.uefi.as_ref().unwrap();
            library.files.uefi_options(uefi, config, "d".as_ref())
        };
        assert!(library.machines[0].status() == Status::Off);
        assert!(options(&library).unwrap().contains(&iso.clone().into()));
        assert!(!options(&library).unwrap().contains(&"--windows".into()));
        library.machines[0].config.uefi.as_mut().unwrap().windows = true;
        assert!(options(&library).unwrap().contains(&"--windows".into()));
        fs::remove_file(&iso).unwrap();
        assert!(options(&library).is_err(), "ISO disparue");
        library.machines[0].config.uefi.as_mut().unwrap().iso = None;
        assert!(options(&library).is_ok());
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
