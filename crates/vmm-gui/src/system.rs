//! Reconnaît le système d'une VM, pour montrer son logo.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Enregistré avec la VM : son ISO sera éjectée après l'installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum System {
    Windows,
    Alpine,
    Debian,
    Ubuntu,
    Proxmox,
    MacOs,
    Android,
    /// Une distribution dont Kernos n'a pas le logo.
    Linux,
    /// Écrit par une version plus récente de Kernos.
    #[serde(other)]
    Other,
}

impl System {
    /// Reconnaît le contenu d'une ISO à son étiquette, sinon à son nom de fichier.
    pub fn of_iso(path: &Path) -> Option<Self> {
        let label = label(path).ok();
        label
            .and_then(|label| Self::from_text(&label))
            .or_else(|| Self::from_file_name(path))
    }

    pub fn from_file_name(path: &Path) -> Option<Self> {
        Self::from_text(&path.file_stem()?.to_string_lossy())
    }

    /// Cherche un nom de système, par exemple dans « debian-13.8.0-amd64 ».
    pub fn from_text(text: &str) -> Option<Self> {
        /// Noms assez longs pour être cherchés partout, comme dans « Kubuntu ».
        const NAMES: [(&str, System); 23] = [
            ("proxmox", System::Proxmox),
            ("ubuntu", System::Ubuntu),
            ("debian", System::Debian),
            ("alpine", System::Alpine),
            ("windows", System::Windows),
            ("macos", System::MacOs),
            ("mac os", System::MacOs),
            ("android", System::Android),
            ("lineage", System::Android),
            ("linux", System::Linux),
            ("fedora", System::Linux),
            ("centos", System::Linux),
            ("almalinux", System::Linux),
            ("opensuse", System::Linux),
            ("manjaro", System::Linux),
            ("gentoo", System::Linux),
            ("nixos", System::Linux),
            ("endeavouros", System::Linux),
            ("cachyos", System::Linux),
            ("slackware", System::Linux),
            ("zorin", System::Linux),
            ("red hat", System::Linux),
            ("elementaryos", System::Linux),
        ];
        /// Noms courts, qui doivent être un mot entier.
        const WORDS: [(&str, System); 10] = [
            ("pve", System::Proxmox),
            ("arch", System::Linux),
            ("kali", System::Linux),
            ("mint", System::Linux),
            ("lmde", System::Linux),
            ("rocky", System::Linux),
            ("rhel", System::Linux),
            ("suse", System::Linux),
            ("mx", System::Linux),
            ("tails", System::Linux),
        ];
        let text = text.to_lowercase();
        let named = NAMES.iter().find(|(name, _)| text.contains(name));
        let mut words = text.split(|c: char| !c.is_alphabetic());
        let found =
            named.or_else(|| words.find_map(|word| WORDS.iter().find(|(name, _)| *name == word)));
        found.map(|&(_, system)| system)
    }
}

/// Étiquette d'une image ISO, comme « Debian 13.8.0 amd64 n ».
fn label(path: &Path) -> io::Result<String> {
    const LABEL: u64 = 16 * 2048 + 40;
    let mut file = File::open(path)?;
    file.seek(io::SeekFrom::Start(LABEL))?;
    let mut label = [0; 32];
    file.read_exact(&mut label)?;
    Ok(String::from_utf8_lossy(&label).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_are_recognised_by_name() {
        for (text, system) in [
            ("debian-13.8.0-amd64-netinst", Some(System::Debian)),
            ("Ubuntu 26.04 LTS amd64", Some(System::Ubuntu)),
            ("kubuntu-26.04-desktop", Some(System::Ubuntu)),
            ("proxmox-ve_9.1-1", Some(System::Proxmox)),
            ("PVE", Some(System::Proxmox)),
            ("alpine-virt-3.25.1-x86_64", Some(System::Alpine)),
            ("Fedora-WS-Live-43", Some(System::Linux)),
            ("ARCH_202612", Some(System::Linux)),
            ("Install macOS Tahoe", Some(System::MacOs)),
            ("Windows11_Client_x64_fr-fr", Some(System::Windows)),
            ("FreeBSD-15.0-RELEASE", None),
            ("recherche", None),
            ("", None),
        ] {
            assert_eq!(System::from_text(text), system, "{text}");
        }
    }
}
