//! Extensions : des programmes à part, importés dans `extensions/<id>` avec leur
//! description, `addon.toml`.
//!
//! Une extension a tous les droits de l'utilisateur : Kernos ne l'importe qu'après
//! son accord, et ne la lance que s'il le demande.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::library::replace_file;

const MANIFEST_FILE: &str = "addon.toml";
const ICON_FILE: &str = "icone.svg";
const MAX_ICON_LEN: u64 = 64 << 10;

fn yes() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Nom de son dossier : lettres sans accent, chiffres, « - » et « _ ».
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    pub description: String,
    executable: PathBuf,
    /// Autres fichiers à copier, à côté du programme.
    #[serde(default)]
    files: Vec<PathBuf>,
    /// A son bouton dans la barre latérale.
    #[serde(default = "yes")]
    pub pinned: bool,
    /// Reçoit `--kernos-data DOSSIER`, par exemple pour y déposer des labos.
    #[serde(default = "yes")]
    pass_kernos_data: bool,
    #[serde(default)]
    args: Vec<String>,
}

impl Manifest {
    fn read(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{} : {e}", path.display()))?;
        let manifest: Self = toml::from_str(&text)
            .map_err(|e| format!("{} ne décrit pas une extension : {e}", path.display()))?;
        let is_safe = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        let id = &manifest.id;
        if id.is_empty() || id.len() > 48 || !id.chars().all(is_safe) {
            return Err(format!("identifiant d'extension « {id} » refusé"));
        }
        let outside = manifest.files.iter().find(|path| !is_inside(path));
        let program = Some(&manifest.executable).filter(|path| !is_inside(path));
        if let Some(path) = program.or(outside) {
            return Err(format!("fichier d'extension refusé : {}", path.display()));
        }
        Ok(manifest)
    }

    fn write(&self, dir: &Path) -> Result<(), String> {
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        replace_file(&dir.join(MANIFEST_FILE), &text)
            .map_err(|e| format!("enregistrement de l'extension impossible : {e}"))
    }
}

/// Vrai pour un chemin qui ne sort pas de son dossier.
fn is_inside(path: &Path) -> bool {
    let mut parts = path.components().peekable();
    parts.peek().is_some() && parts.all(|part| matches!(part, Component::Normal(_)))
}

/// Extension choisie par l'utilisateur, avant son accord.
pub struct Package {
    pub manifest: Manifest,
    /// Où sont ses fichiers.
    dir: PathBuf,
}

impl Package {
    /// Lit la description d'une extension, dont les fichiers sont à côté ou dans
    /// `addon`.
    pub fn open(file: &Path) -> Result<Self, String> {
        let manifest = Manifest::read(file)?;
        let beside = file.parent().ok_or("fichier introuvable")?;
        let mut places = [beside.to_owned(), beside.join("addon")].into_iter();
        let dir = places
            .find(|dir| dir.join(&manifest.executable).is_file())
            .ok_or_else(|| {
                let program = manifest.executable.display();
                format!("le programme de l'extension, « {program} », est introuvable")
            })?;
        Ok(Self { manifest, dir })
    }
}

pub struct Addon {
    dir: PathBuf,
    pub manifest: Manifest,
    /// Dessin blanc, teinté à l'affichage.
    pub icon: Option<Arc<[u8]>>,
    child: Option<Child>,
}

impl Addon {
    fn load(dir: PathBuf) -> Result<Self, String> {
        let manifest = Manifest::read(&dir.join(MANIFEST_FILE))?;
        let icon = dir.join(ICON_FILE);
        let is_small = fs::metadata(&icon).is_ok_and(|icon| icon.len() <= MAX_ICON_LEN);
        let icon = is_small.then(|| fs::read(&icon).ok()).flatten();
        Ok(Self {
            dir,
            manifest,
            icon: icon.map(Arc::from),
            child: None,
        })
    }

    pub fn is_running(&mut self) -> bool {
        let running = |child: &mut Child| matches!(child.try_wait(), Ok(None));
        self.child.as_mut().is_some_and(running)
    }

    /// Efface son programme, ce que Windows refuse tant qu'il tourne.
    fn remove_program(&self) -> Result<(), String> {
        let program = self.dir.join(&self.manifest.executable);
        match fs::remove_file(program) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                let name = &self.manifest.name;
                Err(format!("fermez d'abord l'extension « {name} » ({e})"))
            }
            _ => Ok(()),
        }
    }
}

pub struct Addons {
    /// Données de Kernos.
    data: PathBuf,
    pub list: Vec<Addon>,
    pub error: Option<String>,
}

impl Addons {
    pub fn open(data: &Path) -> Self {
        let mut addons = Self {
            data: data.to_owned(),
            list: Vec::new(),
            error: None,
        };
        let entries = fs::read_dir(addons.dir()).into_iter().flatten().flatten();
        for dir in entries.map(|entry| entry.path()) {
            // Sans description, l'importation ou la suppression a été coupée.
            if !dir.join(MANIFEST_FILE).is_file() {
                continue;
            }
            match Addon::load(dir) {
                Ok(addon) => addons.list.push(addon),
                Err(error) => addons.error = Some(error),
            }
        }
        addons.sort();
        addons
    }

    fn dir(&self) -> PathBuf {
        self.data.join("extensions")
    }

    fn sort(&mut self) {
        self.list
            .sort_by_cached_key(|addon| addon.manifest.name.to_lowercase());
    }

    pub fn is_installed(&self, id: &str) -> bool {
        self.position(id).is_some()
    }

    fn position(&self, id: &str) -> Option<usize> {
        let same = |addon: &Addon| addon.manifest.id.eq_ignore_ascii_case(id);
        self.list.iter().position(same)
    }

    /// Copie l'extension, ou remplace la version déjà présente.
    pub fn import(&mut self, package: Package) -> Result<(), String> {
        let Package {
            manifest,
            dir: from,
        } = package;
        let to = self.dir().join(&manifest.id);
        if from.starts_with(self.dir()) {
            return Err("cette extension est déjà importée".into());
        }
        if let Some(old) = self.position(&manifest.id) {
            self.delete(old)?;
        }
        let copy = |file: &Path| {
            let target = to.join(file);
            target.parent().map_or(Ok(()), fs::create_dir_all)?;
            fs::copy(from.join(file), target).map(|_| ())
        };
        let mut files = manifest.files.iter().chain([&manifest.executable]);
        files
            .try_for_each(|file| copy(file).map_err(|e| (file, e)))
            .map_err(|(file, e)| format!("copie de {} impossible : {e}", file.display()))?;
        // Facultative.
        let _ = copy(ICON_FILE.as_ref());
        // En dernier : sans elle, l'extension n'est pas prise en compte.
        manifest.write(&to)?;
        self.list.push(Addon::load(to)?);
        self.sort();
        Ok(())
    }

    pub fn launch(&mut self, index: usize) -> Result<(), String> {
        let addon = &mut self.list[index];
        if addon.is_running() {
            return Ok(());
        }
        let manifest = &addon.manifest;
        // Le programme change de dossier : un chemin relatif ne voudrait plus rien dire.
        let absolute = |path: &Path| std::path::absolute(path).map_err(|e| e.to_string());
        let dir = absolute(&addon.dir)?;
        let mut command = Command::new(dir.join(&manifest.executable));
        command.current_dir(&dir);
        if manifest.pass_kernos_data {
            command.arg("--kernos-data").arg(absolute(&self.data)?);
        }
        command.args(&manifest.args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let child = command
            .spawn()
            .map_err(|e| format!("lancement de « {} » impossible : {e}", manifest.name))?;
        addon.child = Some(child);
        Ok(())
    }

    pub fn toggle_pin(&mut self, index: usize) -> Result<(), String> {
        let Addon { manifest, dir, .. } = &mut self.list[index];
        manifest.pinned = !manifest.pinned;
        manifest.write(dir)
    }

    /// Efface l'extension. Elle reste dans la liste si Windows refuse.
    pub fn delete(&mut self, index: usize) -> Result<(), String> {
        let addon = &self.list[index];
        addon.remove_program()?;
        fs::remove_dir_all(&addon.dir)
            .map_err(|e| format!("suppression de l'extension impossible : {e}"))?;
        self.list.remove(index);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::TempRoot;

    fn package(root: &Path, extra: &str) -> PathBuf {
        let dir = root.join("paquet");
        fs::create_dir_all(dir.join("donnees")).unwrap();
        fs::write(dir.join("outil.exe"), "programme").unwrap();
        fs::write(dir.join("donnees").join("carte.txt"), "carte").unwrap();
        fs::write(dir.join(ICON_FILE), "<svg/>").unwrap();
        let text =
            format!("id = 'outil'\nname = 'Outil'\nversion = '1'\ndescription = ''\n{extra}\n");
        fs::write(dir.join(MANIFEST_FILE), text).unwrap();
        dir.join(MANIFEST_FILE)
    }

    #[test]
    fn addons_are_imported_replaced_then_deleted() {
        let root = TempRoot::new("extensions");
        let extra = "executable = 'outil.exe'\nfiles = ['donnees/carte.txt']";
        let file = package(&root.0, extra);
        let mut addons = Addons::open(&root.0);
        assert!(addons.list.is_empty());
        addons.import(Package::open(&file).unwrap()).unwrap();
        addons.toggle_pin(0).unwrap();

        let mut addons = Addons::open(&root.0);
        assert!(addons.is_installed("Outil"));
        assert!(!addons.list[0].manifest.pinned && addons.list[0].icon.is_some());
        let dir = addons.list[0].dir.clone();
        assert!(dir.join("donnees").join("carte.txt").is_file());
        let own = Package::open(&dir.join(MANIFEST_FILE)).unwrap();
        assert!(addons.import(own).is_err());

        addons.import(Package::open(&file).unwrap()).unwrap();
        assert_eq!(addons.list.len(), 1);
        assert!(addons.list[0].manifest.pinned);
        addons.delete(0).unwrap();
        assert!(!dir.exists() && Addons::open(&root.0).list.is_empty());
    }

    #[test]
    fn addons_cannot_reach_other_folders() {
        let root = TempRoot::new("extensions-refusees");
        for extra in [
            "executable = '../outil.exe'",
            "executable = 'C:/Windows/notepad.exe'",
            "executable = ''",
            "executable = 'outil.exe'\nfiles = ['donnees/../../secret']",
            "executable = 'absent.exe'",
        ] {
            assert!(Package::open(&package(&root.0, extra)).is_err(), "{extra}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_running_addon_is_kept() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = TempRoot::new("extensions-en-marche");
        let file = package(&root.0, "executable = 'outil.exe'");
        let mut addons = Addons::open(&root.0);
        addons.import(Package::open(&file).unwrap()).unwrap();
        let program = addons.list[0].dir.join("outil.exe");
        let busy = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(program)
            .unwrap();
        assert!(addons.delete(0).is_err());
        assert!(addons.import(Package::open(&file).unwrap()).is_err());
        drop(busy);
        assert_eq!(Addons::open(&root.0).list.len(), 1);
        addons.delete(0).unwrap();
    }
}
