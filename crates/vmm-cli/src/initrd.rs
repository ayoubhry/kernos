//! Ajout d'un script d'init à un initramfs existant.
//!
//! Linux accepte plusieurs archives cpio à la suite : inutile de décompresser
//! ni de modifier l'archive d'origine.

const INIT_NAME: &str = "vmstudio-init";
/// Option du noyau qui lance le script ajouté.
pub const INIT_ARGUMENT: &str = "rdinit=/vmstudio-init";

const REGULAR_EXECUTABLE: u32 = 0o100_755;

/// Script qui ouvre un shell BusyBox sur le port série.
pub const SHELL_INIT: &str = include_str!("shell-init.sh");

pub fn append_init(initrd: &mut Vec<u8>, script: &str) {
    // Un script enregistré sous Windows peut contenir des fins de ligne CRLF.
    let script = script.replace("\r\n", "\n");
    pad(initrd);
    append_file(initrd, INIT_NAME, REGULAR_EXECUTABLE, script.as_bytes());
    append_file(initrd, "TRAILER!!!", 0, &[]);
}

/// Ajoute une entrée cpio au format « newc ».
fn append_file(archive: &mut Vec<u8>, name: &str, mode: u32, data: &[u8]) {
    let mut header = String::from("070701");
    let fields = [
        0, // inode
        mode,
        0, // uid
        0, // gid
        1, // liens
        0, // date
        data.len() as u32,
        0, // périphérique (majeur, mineur)
        0,
        0, // périphérique spécial (majeur, mineur)
        0,
        name.len() as u32 + 1,
        0, // somme de contrôle, inutilisée
    ];
    for field in fields {
        header.push_str(&format!("{field:08x}"));
    }
    archive.extend(header.as_bytes());
    archive.extend(name.as_bytes());
    archive.push(0);
    pad(archive);
    archive.extend(data);
    pad(archive);
}

fn pad(archive: &mut Vec<u8>) {
    archive.resize(archive.len().next_multiple_of(4), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appended_archive_is_aligned_and_complete() {
        let mut initrd = vec![0xFF; 5];
        append_init(&mut initrd, SHELL_INIT);
        assert_eq!(initrd.len() % 4, 0);
        assert_eq!(&initrd[5..8], [0; 3]);

        let archive = &initrd[8..];
        assert!(archive.starts_with(b"070701"));
        let size = std::str::from_utf8(&archive[54..62]).unwrap();
        let size = usize::from_str_radix(size, 16).unwrap();
        // En-tête (110) et nom (14), déjà alignés.
        let script = &archive[124..124 + size];
        assert!(script.starts_with(b"#!/bin/sh\n"));
        assert!(script.ends_with(b"poweroff -f\n"));
        assert!(!script.contains(&b'\r'));
    }
}
