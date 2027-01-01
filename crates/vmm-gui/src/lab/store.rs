//! Labos enregistrés : un fichier chacun, dans le dossier `labos`.

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};
use vmm_lab::{Lab, Mac, Topology, Wire};

use crate::library::replace_file;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Stored {
    pub name: String,
    #[serde(default)]
    pub topology: Topology,
}

struct Entry {
    path: PathBuf,
    stored: Stored,
    /// Garde les VM reliées, même quand un autre labo est affiché.
    lab: Lab,
    /// Vrai si le fichier n'a pas reçu la dernière modification.
    unsaved: bool,
}

impl Entry {
    fn new(path: PathBuf, stored: Stored) -> Self {
        let lab = Lab::new(stored.topology.clone());
        Self {
            path,
            stored,
            lab,
            unsaved: false,
        }
    }
}

pub struct Store {
    dir: PathBuf,
    /// Jamais vide.
    labs: Vec<Entry>,
    pub index: usize,
    pub error: Option<String>,
}

fn load(path: &Path) -> Result<Stored, String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    toml::from_str(&text).map_err(|e| e.to_string())
}

impl Store {
    pub fn open(data: &Path) -> Self {
        let mut store = Self {
            dir: data.join("labos"),
            labs: Vec::new(),
            index: 0,
            error: None,
        };
        let entries = fs::read_dir(&store.dir).into_iter().flatten().flatten();
        for path in entries.map(|entry| entry.path()) {
            if path.extension().is_none_or(|extension| extension != "toml") {
                continue;
            }
            match load(&path) {
                Ok(lab) => store.labs.push(Entry::new(path, lab)),
                Err(error) => {
                    store.error = Some(format!("{} est illisible : {error}", path.display()));
                }
            }
        }
        store
            .labs
            .sort_by_cached_key(|lab| (lab.stored.name.to_lowercase(), lab.path.clone()));
        if store.labs.is_empty() {
            store.add();
        }
        store
    }

    pub fn current(&self) -> &Stored {
        &self.labs[self.index].stored
    }

    /// Le labo choisi, à modifier puis à enregistrer.
    pub fn open_current(&self) -> Lab {
        let entry = &self.labs[self.index];
        entry.lab.editor(entry.stored.topology.clone())
    }

    /// Cartes des VM posées dans tous les labos.
    pub fn vm_cards(&self) -> impl Iterator<Item = Mac> {
        self.labs
            .iter()
            .flat_map(|lab| lab.stored.topology.vm_cards())
    }

    /// Labo où cette VM est posée.
    pub fn home_of(&self, vm: Mac) -> Option<Wire> {
        let mut labs = self.labs.iter();
        let home = labs.find(|lab| lab.stored.topology.vm_device(vm).is_some());
        home.map(|lab| lab.lab.wire())
    }

    pub fn expire(&self) {
        self.labs.iter().for_each(|lab| lab.lab.expire());
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.labs.iter().map(|lab| lab.stored.name.as_str())
    }

    /// Ajoute un labo vide et le choisit, sans rien écrire.
    fn add(&mut self) {
        let free_name = (1..)
            .map(|n| format!("Labo {n}"))
            .find(|name| self.names().all(|used| used != name));
        let free_path = (1..)
            .map(|n| self.dir.join(format!("labo-{n}.toml")))
            // Un fichier illisible garde sa place.
            .find(|path| !path.exists() && self.labs.iter().all(|lab| lab.path != *path));
        if let (Some(name), Some(path)) = (free_name, free_path) {
            let topology = Topology::default();
            self.labs.push(Entry::new(path, Stored { name, topology }));
            self.index = self.labs.len() - 1;
        }
    }

    pub fn create(&mut self) -> Result<(), String> {
        self.add();
        self.write()
    }

    /// Relit les labos qu'une extension a déposés ou modifiés. Renvoie vrai si le labo
    /// choisi n'est plus le même : un nouveau est choisi d'office.
    pub fn sync(&mut self) -> bool {
        let mut changed = false;
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        for path in entries.map(|entry| entry.path()) {
            if path.extension().is_none_or(|extension| extension != "toml") {
                continue;
            }
            let Ok(fresh) = load(&path) else { continue };
            match self.labs.iter().position(|lab| lab.path == path) {
                None => {
                    self.labs.push(Entry::new(path, fresh));
                    self.index = self.labs.len() - 1;
                    changed = true;
                }
                Some(index) => {
                    let lab = &mut self.labs[index];
                    if !lab.unsaved && lab.stored != fresh {
                        lab.stored = fresh;
                        changed |= index == self.index;
                    }
                }
            }
        }
        changed
    }
    pub fn save(&mut self, name: &str, topology: &Topology) -> Result<(), String> {
        self.labs[self.index].stored = Stored {
            name: name.to_owned(),
            topology: topology.clone(),
        };
        self.write()
    }

    fn write(&mut self) -> Result<(), String> {
        let result = self.write_file();
        self.labs[self.index].unsaved = result.is_err();
        result
    }

    fn write_file(&self) -> Result<(), String> {
        let Entry { path, stored, .. } = &self.labs[self.index];
        let text = toml::to_string(stored).map_err(|e| e.to_string())?;
        fs::create_dir_all(&self.dir)
            .and_then(|()| replace_file(path, &text))
            .map_err(|e| format!("enregistrement du labo impossible : {e}"))
    }

    pub fn delete_current(&mut self) -> Result<(), String> {
        match fs::remove_file(&self.labs[self.index].path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(format!("suppression du labo impossible : {e}"));
            }
            _ => {}
        }
        self.labs.remove(self.index);
        self.index = self.index.saturating_sub(1);
        if self.labs.is_empty() {
            self.add();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::TempRoot;
    use vmm_lab::Kind;

    #[test]
    fn labs_are_kept_and_damaged_ones_left_alone() {
        let root = TempRoot::new("labos");
        let mut store = Store::open(&root.0);
        assert_eq!(store.current().name, "Labo 1");
        assert!(!root.0.join("labos").exists(), "rien à écrire encore");

        let mut topology = Topology::default();
        topology.add(Kind::router(), 1.5, -2.0);
        store.save("Agence", &topology).unwrap();
        store.create().unwrap();
        assert_eq!((store.current().name.as_str(), store.index), ("Labo 1", 1));

        let damaged = root.0.join("labos").join("labo-3.toml");
        fs::write(&damaged, "name = 3").unwrap();
        let mut store = Store::open(&root.0);
        assert!(store.error.is_some());
        assert_eq!(store.names().collect::<Vec<_>>(), ["Agence", "Labo 1"]);
        assert!(store.current().topology == topology);
        store.create().unwrap();
        assert_eq!(fs::read_to_string(&damaged).unwrap(), "name = 3");

        store.index = 0;
        store.delete_current().unwrap();
        let store = Store::open(&root.0);
        assert_eq!(store.names().collect::<Vec<_>>(), ["Labo 1", "Labo 2"]);
    }

    #[test]
    fn labs_written_by_an_addon_appear_without_losing_changes() {
        let root = TempRoot::new("labos-extension");
        let mut store = Store::open(&root.0);
        store.save("Mien", &Topology::default()).unwrap();
        assert!(!store.sync());

        let file = root.0.join("labos").join("nordalis.toml");
        fs::write(&file, "name = 'Ticket 1'").unwrap();
        assert!(store.sync());
        assert_eq!(store.current().name, "Ticket 1");

        // Un autre labo que celui affiché ne le dérange pas.
        store.index = 0;
        fs::write(&file, "name = 'Ticket 2'").unwrap();
        assert!(!store.sync());
        assert_eq!(store.names().collect::<Vec<_>>(), ["Mien", "Ticket 2"]);

        // Une modification qui n'a pas pu être écrite est gardée.
        store.labs[0].stored.name = "Modifié".into();
        store.labs[0].unsaved = true;
        assert!(!store.sync());
        assert_eq!(store.current().name, "Modifié");
    }
}
