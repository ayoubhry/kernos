//! Mémoire de la puce TPM d'une VM, dans un fichier.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::Path;

use anyhow::Context;
use vmm_core::Tpm;

/// Allume la puce dont `path` est la mémoire, ou en fabrique une.
pub fn open(path: &Path) -> anyhow::Result<Tpm> {
    let memory = match fs::read(path) {
        Ok(memory) => Some(memory),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("lecture de {} impossible", path.display()));
        }
    };
    let target = path.to_owned();
    let save = move |memory: &[u8]| {
        // La VM ne sait que faire d'un disque plein ; le journal, lui, le dira.
        if let Err(error) = replace(&target, memory) {
            eprintln!("La puce TPM ne s'enregistre pas : {error}");
        }
    };
    Tpm::new(memory, Box::new(save)).with_context(|| path.display().to_string())
}

/// L'ancien contenu reste intact jusqu'au bout : la perte de cette mémoire rendrait
/// illisible un disque chiffré.
fn replace(path: &Path, memory: &[u8]) -> io::Result<()> {
    let partial = path.with_added_extension("partiel");
    let mut file = File::create(&partial)?;
    file.write_all(memory)?;
    file.sync_all()?;
    drop(file);
    fs::rename(partial, path)
}
