//! Traduction des touches de l'hôte.

use winit::keyboard::{Key, NamedKey, PhysicalKey, SmolStr};
use winit::platform::scancode::PhysicalKeyExtScancode;

/// Code `KEY_*` de Linux : la VM reçoit la position de la touche et applique sa
/// propre disposition (AZERTY, etc.).
pub fn to_linux(key: PhysicalKey) -> Option<u16> {
    from_scancode(key.to_scancode()?)
}

/// Code `KEY_*` de Linux d'une touche. Linux a repris la numérotation des
/// claviers PC, sauf pour les touches « étendues », de code 0xE0xx.
pub fn from_scancode(scancode: u32) -> Option<u16> {
    Some(match scancode {
        0x45 => 119,  // Pause
        0xE045 => 69, // Verr. num.
        0x01..=0x58 => scancode as u16,
        0x64..=0x6E => scancode as u16 + 83, // F13 à F23
        0x76 => 194,                         // F24
        0xE010 => 165,                       // piste précédente
        0xE019 => 163,                       // piste suivante
        0xE01C => 96,                        // Entrée du pavé numérique
        0xE01D => 97,                        // Ctrl droit
        0xE020 => 113,                       // muet
        0xE022 => 164,                       // lecture
        0xE024 => 166,                       // arrêt
        0xE02E => 114,                       // volume moins
        0xE030 => 115,                       // volume plus
        0xE035 => 98,                        // division du pavé numérique
        0xE037 => 99,                        // Impr. écran
        0xE038 => 100,                       // Alt Gr
        0xE047 => 102,                       // Origine
        0xE048 => 103,                       // haut
        0xE049 => 104,                       // page précédente
        0xE04B => 105,                       // gauche
        0xE04D => 106,                       // droite
        0xE04F => 107,                       // Fin
        0xE050 => 108,                       // bas
        0xE051 => 109,                       // page suivante
        0xE052 => 110,                       // Inser
        0xE053 => 111,                       // Suppr
        0xE05B => 125,                       // Windows gauche
        0xE05C => 126,                       // Windows droite
        0xE05D => 127,                       // menu
        _ => return None,
    })
}

/// Équivalent d'une touche sur un terminal, pour les menus d'avant le système.
pub fn to_serial(key: &Key, text: &Option<SmolStr>) -> Option<String> {
    let sequence = match key {
        Key::Named(NamedKey::ArrowUp) => "\x1b[A",
        Key::Named(NamedKey::ArrowDown) => "\x1b[B",
        Key::Named(NamedKey::ArrowRight) => "\x1b[C",
        Key::Named(NamedKey::ArrowLeft) => "\x1b[D",
        Key::Named(NamedKey::Home) => "\x1b[H",
        Key::Named(NamedKey::End) => "\x1b[F",
        Key::Named(NamedKey::Delete) => "\x1b[3~",
        Key::Named(NamedKey::PageUp) => "\x1b[5~",
        Key::Named(NamedKey::PageDown) => "\x1b[6~",
        Key::Named(NamedKey::F2) => "\x1bOQ",
        Key::Named(NamedKey::F10) => "\x1b[21~",
        _ => return text.as_ref().map(|text| text.to_string()),
    };
    Some(sequence.to_owned())
}

#[cfg(test)]
mod tests {
    use winit::keyboard::KeyCode;

    use super::*;

    #[test]
    fn keys_keep_their_position() {
        for (key, code) in [
            (KeyCode::Escape, 1),
            (KeyCode::KeyQ, 16), // le A d'un clavier AZERTY
            (KeyCode::IntlBackslash, 86),
            (KeyCode::F12, 88),
            (KeyCode::NumLock, 69),
            (KeyCode::Pause, 119),
            (KeyCode::AltRight, 100),
            (KeyCode::ArrowDown, 108),
            (KeyCode::NumpadEnter, 96),
            (KeyCode::F13, 183),
        ] {
            assert_eq!(to_linux(PhysicalKey::Code(key)), Some(code), "{key:?}");
        }
    }

    #[test]
    fn menus_receive_terminal_keys() {
        let down = to_serial(&Key::Named(NamedKey::ArrowDown), &None);
        assert_eq!(down.as_deref(), Some("\x1b[B"));
        let enter = to_serial(&Key::Named(NamedKey::Enter), &Some("\r".into()));
        assert_eq!(enter.as_deref(), Some("\r"));
        assert_eq!(to_serial(&Key::Named(NamedKey::Shift), &None), None);
    }
}
