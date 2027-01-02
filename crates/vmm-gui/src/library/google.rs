//! Android de Google : son image ne contient que le système, et démarre avec le noyau et
//! les pilotes de LineageOS. Deux textes du disque de LineageOS doivent changer pour cela ;
//! ils gardent leur longueur, ce qui évite de toucher aux systèmes de fichiers. L'image de
//! Google, elle, n'est jamais modifiée.

use std::io;

use vmm_core::DiskImage;

/// Sons que LineageOS déclare et que l'Android de Google ne connaît pas : son service audio
/// s'arrête en les lisant, et le système redémarre en boucle.
const UNKNOWN_SOUNDS: [&[u8]; 2] = [
    br#"<Attributes> <Usage value="AUDIO_USAGE_NOTIFICATION_VIBRATION"/> </Attributes>"#,
    br#"<Attributes> <Usage value="AUDIO_USAGE_RINGTONE_VIBRATION"/> </Attributes>"#,
];
/// Entrée que le menu de démarrage choisit d'office, et sa commande.
const MENU_ENTRY: &[u8] = b"--id android {";
const BOOT_COMMAND: &[u8] = b"boot_android";
/// Démarre le système du troisième disque, avec une batterie simulée. L'assistant de Google
/// peut quand même la dire faible au premier démarrage : un second essai passe.
const BOOT_OPTIONS: &[u8] = b" androidboot.fstab_suffix=virtio.gsi.vdc androidboot.fake_battery=1";
/// Commentaire du menu, raccourci pour faire de la place à ces options.
const MENU_COMMENT: &[u8] = b"# Match and set disk name using the ugly way";
/// Distance maximale entre ces textes du menu et son entrée.
const MENU_REACH: u64 = 64 << 10;
const CHUNK: usize = 4 << 20;

/// Prépare le disque de LineageOS, au début de `disk` et long de `system` octets.
pub fn adapt(disk: &mut DiskImage, system: u64) -> io::Result<()> {
    let [first, second] = UNKNOWN_SOUNDS;
    let found = find(disk, system, [first, second, MENU_ENTRY])?;
    if found.iter().any(Vec::is_empty) {
        return Err(unexpected());
    }
    let [firsts, seconds, entries] = found;
    // Avant toute écriture, pour ne rien changer dans une image inattendue.
    let menus: Vec<_> = entries
        .into_iter()
        .map(|entry| menu(disk, system, entry))
        .collect::<Result<_, _>>()?;
    for (sound, places) in UNKNOWN_SOUNDS.iter().zip([firsts, seconds]) {
        for at in places {
            disk.write_at(at, &vec![b' '; sound.len()])?;
        }
    }
    for (at, text) in menus {
        disk.write_at(at, &text)?;
    }
    disk.flush()
}

fn unexpected() -> io::Error {
    io::Error::other("cette version de LineageOS ne convient pas à l'Android de Google")
}

/// Morceau du menu autour de son entrée, une fois les options ajoutées, et sa place.
fn menu(disk: &mut DiskImage, system: u64, entry: u64) -> io::Result<(u64, Vec<u8>)> {
    let start = entry.saturating_sub(MENU_REACH);
    let end = (entry + 1024).min(system);
    let mut text = vec![0; (end - start) as usize];
    disk.read_at(start, &mut text)?;
    let (before, after) = text.split_at((entry - start) as usize);
    let comment = before
        .windows(MENU_COMMENT.len())
        .rposition(|window| window == MENU_COMMENT)
        .ok_or_else(unexpected)?;
    let line = before[comment..].iter().position(|&byte| byte == b'\n');
    let line = line.ok_or_else(unexpected)?;
    let kept = line
        .checked_sub(BOOT_OPTIONS.len())
        .filter(|&kept| kept > 0);
    let kept = kept.ok_or_else(unexpected)?;
    let command = position(after, BOOT_COMMAND).ok_or_else(unexpected)?;
    let insertion = before.len() + command + BOOT_COMMAND.len();
    // Un autre fichier entre les deux morceaux serait décalé lui aussi.
    let is_text = |&byte: &u8| matches!(byte, b'\t' | b'\n' | b'\r' | b' '..=b'~');
    let is_menu = text[comment..insertion].iter().all(is_text)
        && matches!(text[insertion], b'\n' | b'\r')
        && !after[..command].contains(&b'}');
    if !is_menu {
        return Err(unexpected());
    }
    let parts = [
        &text[comment..comment + kept],
        &text[comment + line..insertion],
        BOOT_OPTIONS,
    ];
    Ok((start + comment as u64, parts.concat()))
}

fn position(text: &[u8], needle: &[u8]) -> Option<usize> {
    text.windows(needle.len()).position(|w| w == needle)
}

/// Places de chaque texte dans les `len` premiers octets du disque.
fn find<const N: usize>(
    disk: &mut DiskImage,
    len: u64,
    needles: [&[u8]; N],
) -> io::Result<[Vec<u64>; N]> {
    let longest = needles.iter().map(|needle| needle.len()).max();
    let overlap = longest.unwrap_or_default();
    let mut found = [const { Vec::new() }; N];
    let mut buffer = vec![0; CHUNK + overlap];
    let mut start = 0;
    while start < len {
        let size = (len - start).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..size];
        disk.read_at(start, chunk)?;
        for (needle, places) in needles.iter().zip(&mut found) {
            let mut from = 0;
            // La fin du morceau est relue au début du suivant.
            while let Some(next) = chunk[from..].iter().position(|&b| b == needle[0]) {
                let at = from + next;
                if at >= CHUNK {
                    break;
                }
                if chunk[at..].starts_with(needle) {
                    places.push(start + at as u64);
                }
                from = at + 1;
            }
        }
        start += CHUNK as u64;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::TempRoot;

    const SYSTEM: u64 = 9 << 20;
    /// Comme dans LineageOS 24, en plus court.
    const MENU: &str = "export partition_persist\n\n\
        # Match and set disk name using the ugly way, as there is no way to extract substring \
        from string yet...\nset disk_boot=hd0\n\n\
        menuentry \"LineageOS 24.0\" --class android --id android {\n\
        \tset_android_default android\n\tboot_android\n}\n\n\
        menuentry \"LineageOS 24.0 Recovery\" --class tools {\n\tboot_android_recovery\n}\n";

    fn sounds() -> String {
        let [first, second] = UNKNOWN_SOUNDS.map(|text| str::from_utf8(text).unwrap());
        format!("<Group>\n  {first}\n  {second}\n</Group>\n")
    }

    /// Disque où ces textes sont posés, entre des zones vides.
    fn disk(root: &TempRoot, texts: &[(u64, &str)]) -> DiskImage {
        let path = root.0.join("disque.img");
        DiskImage::create(&path, SYSTEM + (1 << 20)).unwrap();
        let mut disk = DiskImage::open(&path, false).unwrap();
        for (at, text) in texts {
            disk.write_at(*at, text.as_bytes()).unwrap();
        }
        disk
    }

    fn text(disk: &mut DiskImage, at: u64, len: usize) -> String {
        let mut text = vec![0; len];
        disk.read_at(at, &mut text).unwrap();
        String::from_utf8(text).unwrap()
    }

    #[test]
    fn lineage_starts_the_system_of_google() {
        let root = TempRoot::new("google");
        let sounds = sounds();
        // À cheval sur deux morceaux de lecture, et un texte identique après le système.
        let (menu_at, sounds_at) = (1 << 20, CHUNK as u64 - 40);
        let texts = [(menu_at, MENU), (sounds_at, &sounds), (SYSTEM, &sounds)];
        let mut disk = disk(&root, &texts);
        adapt(&mut disk, SYSTEM).unwrap();

        let menu = text(&mut disk, menu_at, MENU.len());
        let options = str::from_utf8(BOOT_OPTIONS).unwrap();
        assert!(
            menu.contains(&format!("\tboot_android{options}\n}}\n")),
            "{menu}"
        );
        assert!(
            menu.contains("\n# Match and set disk name using the"),
            "{menu}"
        );
        assert!(menu.contains("\nset disk_boot=hd0\n\nmenuentry"), "{menu}");
        assert!(menu.ends_with("{\n\tboot_android_recovery\n}\n"), "{menu}");
        let after = text(&mut disk, menu_at + MENU.len() as u64, 8);
        assert_eq!(after, "\0".repeat(8));

        let changed = text(&mut disk, sounds_at, sounds.len());
        assert_eq!(
            changed.split_whitespace().collect::<Vec<_>>(),
            ["<Group>", "</Group>"]
        );
        assert_eq!(
            text(&mut disk, SYSTEM, sounds.len()),
            sounds,
            "image de Google"
        );
    }

    #[test]
    fn an_unexpected_lineage_is_left_alone() {
        let sounds = sounds();
        let short = MENU.replace(
            ", as there is no way to extract substring from string yet...",
            "",
        );
        let cut = MENU.replace("hd0", "\0\0\0");
        let other = MENU.replace("\tboot_android\n", "\tboot_android quiet\n");
        for (name, menu, sounds) in [
            ("sans-son", MENU, ""),
            ("sans-menu", "", sounds.as_str()),
            ("sans-place", &short, &sounds),
            ("coupe", &cut, &sounds),
            ("autre", &other, &sounds),
        ] {
            let root = TempRoot::new(&format!("google-{name}"));
            let mut disk = disk(&root, &[(4096, menu), (1 << 20, sounds)]);
            assert!(adapt(&mut disk, SYSTEM).is_err(), "{name}");
            assert_eq!(text(&mut disk, 4096, menu.len()), menu, "{name}");
            assert_eq!(text(&mut disk, 1 << 20, sounds.len()), sounds, "{name}");
        }
    }
}
