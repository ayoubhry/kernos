//! Instantanés d'une VM : son disque et, si elle n'est pas éteinte, sa mémoire. Une
//! VM en marche se met pour cela en pause, puis reprend aussitôt.
//!
//! Le disque garde toujours le même nom. Prendre un instantané fige son fichier
//! sous un autre nom et pose dessus une couche vide, qui devient le disque. Chaque
//! étape laisse un disque utilisable si l'ordinateur s'arrête au milieu ; les
//! restes sont rangés à l'opération suivante.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::{fs, io, thread};

use serde::{Deserialize, Serialize};
use vmm_core::DiskImage;

use super::{
    Activity, Config, Files, Machine, Networks, PAUSE_FILE, Status, TPM_FILE, copy_or_remove,
    paused_size,
};
use crate::journal::now;
use crate::session::Repaint;

/// Les fichiers figés s'appellent `disque-1.instantane`, `disque-2.instantane`…
const EXTENSION: &str = "instantane";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub name: String,
    /// Date et heure locales, prêtes à afficher.
    pub created: String,
    /// À côté du disque.
    file: String,
    /// Réglages de la VM, au format de `vm.toml`, si l'instantané contient sa
    /// mémoire : elle ne peut reprendre qu'avec le même matériel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<String>,
}

impl Snapshot {
    /// Vrai si la VM y reprendra avec ses programmes ouverts.
    pub fn is_live(&self) -> bool {
        self.settings.is_some()
    }
}

/// Instantané demandé à une VM en marche, qui se met d'abord en pause.
pub struct Pending {
    name: String,
    /// Faux si l'utilisateur a entre-temps demandé l'arrêt ou la pause.
    pub resume: bool,
}

impl Machine {
    /// Nom proposé pour le prochain instantané.
    pub fn free_snapshot_name(&self) -> String {
        let taken = |name: &String| self.config.snapshots.iter().any(|s| s.name == *name);
        let mut names = (1..).map(|number| format!("Instantané {number}"));
        names.find(|name| !taken(name)).expect("suite infinie")
    }

    pub fn take_snapshot(&mut self, name: &str, repaint: &Repaint) -> Result<(), String> {
        if self.status() == Status::Running {
            if !self.can_pause() {
                return Err("une VM avec l'accélération 3D doit d'abord être éteinte".into());
            }
            self.check_list()?;
            self.pending = Some(Pending {
                name: name.to_owned(),
                resume: true,
            });
            self.pause();
            return Ok(());
        }
        self.check_ready()?;
        let taken = self.freeze(name);
        self.tidy(repaint);
        taken
    }

    /// La VM s'est mise en pause pour cet instantané.
    pub(super) fn finish_snapshot(
        &mut self,
        pending: &Pending,
        files: &Files,
        networks: &mut Networks,
        repaint: &Repaint,
    ) -> Result<(), String> {
        // Même sans instantané, la VM reprend son travail.
        if let Err(error) = self.freeze(&pending.name) {
            self.report(error);
        }
        self.usage = None;
        if pending.resume {
            return self.boot(files, networks, repaint);
        }
        self.window = None;
        Ok(())
    }

    /// Fige l'état d'une VM éteinte ou en pause.
    fn freeze(&mut self, name: &str) -> Result<(), String> {
        let settings = match self.paused {
            Some(_) => {
                let mut config = self.config.clone();
                config.snapshots.clear();
                Some(toml::to_string(&config).map_err(|e| e.to_string())?)
            }
            None => None,
        };
        let disk = self.disk();
        let error = |e: io::Error| format!("création de l'instantané impossible : {e}");
        let number = next_number(&disk).map_err(error)?;
        let frozen = frozen_path(&disk, number);
        // Le fichier a un instant deux noms : le disque ne manque jamais.
        fs::hard_link(&disk, &frozen)
            .and_then(|()| copy_or_remove(&self.dir.join(TPM_FILE), &tpm_path(&frozen)))
            .and_then(|()| link_or_remove(&self.dir.join(PAUSE_FILE), &state_path(&frozen)))
            .and_then(|()| {
                replace_with_layer(&disk, &frozen, number + 1).inspect_err(|_| {
                    let _ = fs::remove_file(&frozen);
                })
            })
            .map_err(error)?;
        self.config.snapshots.push(Snapshot {
            name: name.trim().to_owned(),
            created: local_time(),
            file: file_name(&frozen).to_string_lossy().into_owned(),
            settings,
        });
        let saved = self.save();
        match saved {
            Ok(()) => {
                let message = format!("Instantané « {} » créé", name.trim());
                self.journal.write(&message);
            }
            // Absent de la liste, il sera fondu dans le disque au rangement.
            Err(_) => drop(self.config.snapshots.pop()),
        }
        saved
    }

    /// Remet la VM dans l'état d'un instantané : éteinte, ou en pause s'il contient
    /// sa mémoire. Ce qui a changé depuis est perdu ; l'instantané reste.
    pub fn restore_snapshot(&mut self, index: usize, repaint: &Repaint) -> Result<(), String> {
        self.check_ready()?;
        let disk = self.disk();
        let snapshot = &self.config.snapshots[index];
        let frozen = disk.with_file_name(&snapshot.file);
        let settings = snapshot.settings.as_ref();
        let settings = settings.map(|text| toml::from_str::<Config>(text));
        let settings = settings
            .transpose()
            .map_err(|e| format!("réglages de l'instantané illisibles : {e}"))?;
        if settings.is_some() && !state_path(&frozen).is_file() {
            return Err("le fichier qui garde la mémoire de cet instantané a disparu".into());
        }
        next_number(&disk)
            .and_then(|number| replace_with_layer(&disk, &frozen, number))
            .and_then(|()| copy_or_remove(&tpm_path(&frozen), &self.dir.join(TPM_FILE)))
            .and_then(|()| link_or_remove(&state_path(&frozen), &self.dir.join(PAUSE_FILE)))
            .map_err(|e| format!("retour à l'instantané impossible : {e}"))?;
        let name = &self.config.snapshots[index].name;
        self.journal
            .write(&format!("Retour à l'instantané « {name} »"));
        self.paused = paused_size(&self.dir);
        let saved = match settings {
            Some(settings) => {
                let current = self.config.clone();
                self.config = Config {
                    name: current.name,
                    disk: current.disk,
                    snapshots: current.snapshots,
                    ..settings
                };
                self.save()
            }
            None => Ok(()),
        };
        // Leur contenu ne correspond plus au disque.
        self.terminal = None;
        self.screen = None;
        self.window = None;
        self.restart_pending = false;
        self.tidy(repaint);
        saved
    }

    /// Le disque et les autres instantanés ne changent pas.
    pub fn delete_snapshot(&mut self, index: usize, repaint: &Repaint) -> Result<(), String> {
        self.check_ready()?;
        let removed = self.config.snapshots.remove(index);
        if let Err(error) = self.save() {
            self.config.snapshots.insert(index, removed);
            return Err(error);
        }
        let message = format!("Instantané « {} » supprimé", removed.name);
        self.journal.write(&message);
        self.tidy(repaint);
        Ok(())
    }

    fn check_ready(&self) -> Result<(), String> {
        if self.is_active() {
            return Err("éteignez d'abord la VM, ou mettez-la en pause".into());
        }
        self.check_list()?;
        // Échoue si un autre programme utilise ce disque.
        DiskImage::open(&self.disk(), false)
            .map(drop)
            .map_err(|e| format!("disque inutilisable : {e}"))
    }

    fn check_list(&self) -> Result<(), String> {
        if !self.config.installed {
            return Err("cette VM n'est pas entièrement installée".into());
        }
        let saved = Self::load(self.dir.clone())?;
        if saved.config.snapshots != self.config.snapshots {
            return Err(
                "les instantanés ont changé dans une autre fenêtre ; relancez Kernos".into(),
            );
        }
        Ok(())
    }

    /// Libère en arrière-plan la place de ce qui ne sert plus.
    fn tidy(&mut self, repaint: &Repaint) {
        self.usage = None;
        let disk = self.disk();
        let files = self.config.snapshots.iter().map(|s| s.file.clone().into());
        let listed = files.collect();
        let repaint = repaint.clone();
        let (tx, rx) = channel();
        thread::spawn(move || {
            let result = remove_unlisted_companions(&disk, &listed);
            let result = result.and_then(|()| tidy(&disk, &listed)).map_err(|e| {
                format!(
                    "la place des anciens instantanés n'a pas pu être libérée : {e}. La VM \
                     reste utilisable ; Kernos réessaiera au prochain instantané."
                )
            });
            // Échoue si l'interface s'est fermée entre-temps.
            let _ = tx.send(result);
            repaint.request();
        });
        self.activity = Activity::Tidying(rx);
    }
}

fn file_name(path: &Path) -> OsString {
    path.file_name().unwrap_or_default().to_owned()
}

fn frozen_path(disk: &Path, number: u64) -> PathBuf {
    let stem = disk.file_stem().unwrap_or_default().to_string_lossy();
    disk.with_file_name(format!("{stem}-{number}.{EXTENSION}"))
}

/// Puce TPM telle qu'elle était avec ce fichier figé.
fn tpm_path(frozen: &Path) -> PathBuf {
    frozen.with_extension("tpm")
}

/// Mémoire de la VM telle qu'elle était avec ce fichier figé.
fn state_path(frozen: &Path) -> PathBuf {
    frozen.with_extension("etat")
}

/// Donne à `to` le contenu de `from`, sans le copier, ou le retire si `from`
/// n'existe pas. Ces fichiers ne sont jamais modifiés, seulement remplacés.
fn link_or_remove(from: &Path, to: &Path) -> io::Result<()> {
    remove_if_present(to)?;
    match fs::hard_link(from, to) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Remplace d'un coup le disque par une couche vide posée sur `frozen`.
fn replace_with_layer(disk: &Path, frozen: &Path, number: u64) -> io::Result<()> {
    let layer = frozen_path(disk, number);
    DiskImage::create_layer(&layer, frozen)?;
    fs::rename(&layer, disk).inspect_err(|_| {
        let _ = fs::remove_file(&layer);
    })
}

/// Fichiers figés de ce disque, avec leur numéro. Tout autre fichier du dossier
/// est ignoré.
fn frozen_files(disk: &Path) -> io::Result<Vec<(u64, PathBuf)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(disk.parent().unwrap_or(Path::new(".")))? {
        let path = entry?.path();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let number = stem.rsplit_once('-').and_then(|(_, n)| n.parse().ok());
        if let Some(number) = number
            && file_name(&path) == file_name(&frozen_path(disk, number))
        {
            files.push((number, path));
        }
    }
    Ok(files)
}

fn next_number(disk: &Path) -> io::Result<u64> {
    let numbers = frozen_files(disk)?.into_iter().map(|(number, _)| number);
    Ok(numbers.max().unwrap_or(0) + 1)
}

/// Place occupée par un disque et tous ses instantanés.
pub fn allocated(disk: &Path) -> io::Result<u64> {
    let mut total = DiskImage::usage(disk)?.1;
    for (_, path) in frozen_files(disk)? {
        // Un rangement en cours peut retirer un fichier entre-temps.
        total += DiskImage::usage(&path).map_or(0, |(_, used)| used);
        total += fs::metadata(state_path(&path)).map_or(0, |state| state.len());
    }
    Ok(total)
}

/// Place occupée par ce que le disque contient en ce moment.
pub fn allocated_by_content(disk: &Path) -> io::Result<u64> {
    let mut total = 0;
    let mut next = Some(disk.to_owned());
    while let Some(path) = next {
        total += DiskImage::usage(&path)?.1;
        next = DiskImage::parent(&path)?;
    }
    Ok(total)
}

/// Efface un disque et tous ses instantanés.
pub fn remove(disk: &Path) -> io::Result<()> {
    let frozen = match frozen_files(disk) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        files => files.unwrap_or_default(),
    };
    let frozen = frozen.into_iter().map(|(_, path)| path);
    for path in std::iter::once(disk.to_owned()).chain(frozen) {
        remove_if_present(&state_path(&path))?;
        remove_if_present(&path)?;
    }
    Ok(())
}

/// Efface les puces TPM et les mémoires des instantanés supprimés.
fn remove_unlisted_companions(disk: &Path, listed: &HashSet<OsString>) -> io::Result<()> {
    for entry in fs::read_dir(disk.parent().unwrap_or(Path::new(".")))? {
        let path = entry?.path();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let number = stem.rsplit_once('-').and_then(|(_, n)| n.parse().ok());
        if let Some(frozen) = number.map(|number| frozen_path(disk, number))
            && [tpm_path(&frozen), state_path(&frozen)].contains(&path)
            && !listed.contains(&file_name(&frozen))
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Efface les fichiers figés dont rien ne dépend, et fond dans son unique
/// successeur chacun de ceux qui ne sont plus dans la liste.
fn tidy(disk: &Path, listed: &HashSet<OsString>) -> io::Result<()> {
    loop {
        // Au moindre fichier illisible, on ne touche à rien.
        let mut successors: HashMap<OsString, Vec<PathBuf>> = HashMap::new();
        let mut needed = HashSet::new();
        let listed_paths = listed.iter().map(|name| disk.with_file_name(name));
        for start in std::iter::once(disk.to_owned()).chain(listed_paths) {
            let mut next = Some(start);
            while let Some(path) = next.take_if(|path| needed.insert(file_name(path))) {
                next = DiskImage::parent(&path)?;
                if let Some(parent) = &next {
                    successors.entry(file_name(parent)).or_default().push(path);
                }
            }
        }
        for (_, path) in frozen_files(disk)? {
            if !needed.contains(&file_name(&path)) {
                fs::remove_file(path)?;
            }
        }
        let lone = successors.into_iter().find_map(|(parent, successors)| {
            let [only] = &successors[..] else { return None };
            (!listed.contains(&parent)).then(|| only.clone())
        });
        match lone {
            Some(successor) => DiskImage::merge_into_parent(&successor)?,
            None => return Ok(()),
        }
    }
}

fn local_time() -> String {
    let [year, month, day, hour, minute, _] = now();
    format!("{day:02}/{month:02}/{year} à {hour:02}:{minute:02}")
}

#[cfg(test)]
mod tests {
    use super::super::tests::{TempRoot, new_machine, open, repaint, wait_until_idle};
    use super::super::{CONFIG_FILE, Library};
    use super::*;

    const TEXT_AT: u64 = 5 << 20;

    /// Bibliothèque d'une VM installée, dont le disque contient un mot.
    struct Bench {
        root: TempRoot,
        library: Library,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let root = TempRoot::new(name);
            let mut library = open(&root.0);
            library.create(new_machine("Essai")).unwrap();
            library.machines[0].config.installed = true;
            library.machines[0].save().unwrap();
            Self { root, library }
        }

        fn machine(&mut self) -> &mut Machine {
            &mut self.library.machines[0]
        }

        fn write(&mut self, word: &[u8; 4]) {
            let mut disk = DiskImage::open(&self.machine().disk(), false).unwrap();
            disk.write_at(TEXT_AT, word).unwrap();
        }

        fn word(&mut self) -> [u8; 4] {
            let mut word = [0; 4];
            let mut disk = DiskImage::open(&self.machine().disk(), false).unwrap();
            disk.read_at(TEXT_AT, &mut word).unwrap();
            word
        }

        fn wait(&mut self) {
            wait_until_idle(&mut self.library);
            assert_eq!(self.machine().error, None);
        }

        fn take(&mut self, name: &str) {
            self.machine().take_snapshot(name, &repaint()).unwrap();
            self.wait();
        }

        fn restore(&mut self, index: usize) {
            self.machine().restore_snapshot(index, &repaint()).unwrap();
            self.wait();
        }

        fn delete(&mut self, index: usize) {
            self.machine().delete_snapshot(index, &repaint()).unwrap();
            self.wait();
        }

        fn frozen_count(&mut self) -> usize {
            frozen_files(&self.machine().disk()).unwrap().len()
        }
    }

    #[test]
    fn snapshots_are_taken_restored_and_deleted() {
        let mut bench = Bench::new("instantanes");
        bench.write(b"un  ");
        bench.take(" Premier ");
        assert_eq!(bench.machine().free_snapshot_name(), "Instantané 1");
        bench.write(b"deux");
        bench.take("Instantané 1");
        assert_eq!(bench.machine().free_snapshot_name(), "Instantané 2");
        bench.write(b"tri ");

        // Relus depuis `vm.toml`.
        bench.library = open(&bench.root.0);
        let names = bench.machine().config.snapshots.iter().map(|s| &s.name);
        assert!(names.eq(["Premier", "Instantané 1"]));
        assert_eq!(&bench.word(), b"tri ");
        assert_eq!(bench.machine().disk_usage().unwrap().0, 64 << 20);

        bench.restore(0);
        assert_eq!(&bench.word(), b"un  ");
        bench.write(b"bis ");
        bench.restore(1);
        assert_eq!(&bench.word(), b"deux");
        assert_eq!(bench.frozen_count(), 2);

        // Deux états dépendent du premier : le disque, et l'autre instantané.
        bench.restore(0);
        bench.write(b"bis ");
        bench.delete(0);
        assert_eq!(&bench.word(), b"bis ");
        assert_eq!(bench.frozen_count(), 2);
        bench.restore(0);
        assert_eq!(&bench.word(), b"deux");
        assert_eq!(bench.frozen_count(), 1, "la base est fondue");
        bench.write(b"fin ");
        bench.delete(0);
        assert_eq!(&bench.word(), b"fin ");
        assert_eq!(bench.frozen_count(), 0);
        assert_eq!(DiskImage::parent(&bench.machine().disk()).unwrap(), None);
    }

    #[test]
    fn the_security_chip_follows_the_disk() {
        let mut bench = Bench::new("puce");
        let dir = bench.machine().dir.clone();
        let chip = dir.join(TPM_FILE);
        bench.take("Sans puce");
        fs::write(&chip, "un").unwrap();
        bench.take("Avec puce");
        fs::write(&chip, "deux").unwrap();

        bench.restore(1);
        assert_eq!(fs::read(&chip).unwrap(), b"un");
        bench.restore(0);
        assert!(!chip.exists());
        bench.restore(1);
        assert_eq!(fs::read(&chip).unwrap(), b"un");

        bench.delete(1);
        bench.delete(0);
        assert!(chip.exists());
        let kept = fs::read_dir(&dir).unwrap().flatten();
        let kept = kept.filter(|e| e.file_name().to_string_lossy().starts_with("disque-"));
        assert_eq!(kept.count(), 0);
    }

    #[test]
    fn a_paused_machine_comes_back_with_its_memory_and_settings() {
        let mut bench = Bench::new("memoire");
        let pause = bench.machine().dir.join(PAUSE_FILE);
        let date = |bench: &mut Bench| {
            let file = fs::metadata(bench.machine().disk()).unwrap();
            file.modified().unwrap()
        };
        bench.write(b"un  ");
        bench.take("Éteinte");
        bench.write(b"deux");
        fs::write(&pause, "memoire").unwrap();
        bench.library = open(&bench.root.0);
        let old = date(&mut bench);
        thread::sleep(std::time::Duration::from_millis(50));
        bench.take("En pause");
        assert!(bench.machine().status() == Status::Paused);
        // Sinon, la reprise refuserait ce disque.
        assert_eq!(date(&mut bench), old);
        let live = |bench: &mut Bench| {
            let snapshots = bench.machine().config.snapshots.iter();
            snapshots.map(Snapshot::is_live).collect::<Vec<_>>()
        };
        assert_eq!(live(&mut bench), [false, true]);

        // La VM a repris, changé, puis s'est éteinte.
        fs::remove_file(&pause).unwrap();
        bench.library = open(&bench.root.0);
        bench.write(b"tri ");
        bench.machine().config.memory_mib = 4096;
        bench.machine().config.name = "Renommée".into();
        bench.machine().save().unwrap();
        bench.restore(1);
        assert_eq!(fs::read(&pause).unwrap(), b"memoire");
        assert!(bench.machine().status() == Status::Paused);
        assert_eq!(date(&mut bench), old);
        bench.library = open(&bench.root.0);
        assert_eq!(bench.machine().config.memory_mib, 1024);
        assert_eq!(bench.machine().config.name, "Renommée");
        assert_eq!(live(&mut bench), [false, true]);
        assert_eq!(&bench.word(), b"deux");

        // Un rangement ne change pas la date non plus, même pour une VM en pause.
        bench.delete(0);
        assert_eq!(date(&mut bench), old);
        assert_eq!(fs::read(&pause).unwrap(), b"memoire");
        bench.take("Encore");
        bench.delete(0);
        bench.delete(0);
        assert_eq!(date(&mut bench), old);
        assert_eq!(bench.frozen_count(), 0);
        let states = fs::read_dir(&bench.machine().dir).unwrap().flatten();
        let states = states.filter(|e| e.path().extension().is_some_and(|e| e == "etat"));
        assert_eq!(states.count(), 1, "celui de la pause");
    }

    #[test]
    fn leftovers_of_a_power_cut_are_tidied() {
        let mut bench = Bench::new("coupure");
        bench.write(b"un  ");
        let disk = bench.machine().disk();
        let kept = disk.with_file_name("disque-1.txt");
        fs::write(&kept, b"fichier de l'utilisateur").unwrap();

        // Coupée après le second nom, puis avant l'enregistrement de la liste.
        fs::hard_link(&disk, frozen_path(&disk, 1)).unwrap();
        assert_eq!(&bench.word(), b"un  ");
        bench.take("a");
        bench.write(b"deux");
        bench.machine().config.snapshots.clear();
        bench.machine().save().unwrap();
        assert_eq!(&bench.word(), b"deux");

        bench.take("b");
        assert_eq!(bench.frozen_count(), 1);
        assert_eq!(&bench.word(), b"deux");
        bench.write(b"tri ");
        bench.restore(0);
        assert_eq!(&bench.word(), b"deux");
        assert!(kept.exists());
    }

    #[test]
    fn a_missing_file_never_makes_things_worse() {
        let mut bench = Bench::new("manquant");
        bench.write(b"un  ");
        bench.take("a");
        bench.write(b"deux");
        bench.take("b");
        let disk = bench.machine().disk();
        let first = disk.with_file_name(&bench.machine().config.snapshots[0].file);
        let aside = disk.with_file_name("ailleurs");
        fs::rename(&first, &aside).unwrap();
        for attempt in 0..3 {
            let machine = bench.machine();
            let result = match attempt {
                0 => machine.take_snapshot("c", &repaint()),
                1 => machine.restore_snapshot(1, &repaint()),
                _ => machine.delete_snapshot(1, &repaint()),
            };
            assert!(result.is_err());
        }
        fs::rename(&aside, &first).unwrap();
        assert_eq!(&bench.word(), b"deux");
        assert_eq!(bench.machine().config.snapshots.len(), 2);
        assert_eq!(bench.frozen_count(), 2);
    }

    #[test]
    fn copies_are_flat_and_deletion_removes_everything() {
        let mut bench = Bench::new("copie");
        bench.write(b"un  ");
        bench.take("a");
        bench.write(b"deux");
        let file = bench.machine().dir.join(CONFIG_FILE);
        let copy = bench.library.import(&file, &repaint()).unwrap();
        bench.wait();
        assert_eq!(bench.library.error, None);
        let machine = &bench.library.machines[copy];
        assert!(machine.config.snapshots.is_empty());
        assert_eq!(DiskImage::parent(&machine.disk()).unwrap(), None);

        bench.library.machines.swap(0, copy);
        assert_eq!(&bench.word(), b"deux");
        bench.library.delete(1).unwrap();
        bench.library.delete(0).unwrap();
        assert_eq!(fs::read_dir(&bench.library.dir).unwrap().count(), 0);
    }

    #[test]
    fn script_machine_keeps_its_disk_name() {
        let root = TempRoot::new("instantane-script");
        let folder = root.0.join("images").join("alpine");
        let disk = folder.join("alpine.img");
        DiskImage::create(&disk, 1 << 20).unwrap();
        let mut library = open(&root.0);
        for name in ["a", "b"] {
            library.machines[0].take_snapshot(name, &repaint()).unwrap();
            wait_until_idle(&mut library);
        }
        // `start-alpine.ps1` ouvre toujours ce même fichier.
        assert!(DiskImage::open(&disk, false).is_ok());
        let mut library = open(&root.0);
        assert_eq!(library.machines.len(), 1, "adoptée deux fois");
        library.delete(0).unwrap();
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
}
