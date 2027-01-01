//! Icônes vectorielles, blanches et teintées au dessin.

use std::hash::{DefaultHasher, Hash, Hasher};

use eframe::egui::{
    Color32, Image, ImageSource, Rect, Stroke, StrokeKind, Ui, Vec2, include_image,
};

use crate::addons::Addon;
use crate::system::System;
use crate::theme::palette;

#[derive(Clone, Copy)]
pub enum Icon {
    Machines,
    Components,
    Network,
    Storage,
    GitHub,
    New,
    Import,
    Settings,
    Start,
    Pause,
    Stop,
    Console,
    Info,
    Snapshot,
    Usage,
    Journal,
    Lab,
    Addon,
    Vm,
    Switch,
    Router,
    Server,
    Cable,
    Ping,
    Undo,
    Delete,
}

impl Icon {
    fn source(self) -> ImageSource<'static> {
        match self {
            Self::Machines => include_image!("../assets/machines.svg"),
            Self::Components => include_image!("../assets/composants.svg"),
            Self::Network => include_image!("../assets/reseau.svg"),
            Self::Storage => include_image!("../assets/stockage.svg"),
            Self::GitHub => include_image!("../assets/github.svg"),
            Self::New => include_image!("../assets/nouvelle.svg"),
            Self::Import => include_image!("../assets/importer.svg"),
            Self::Settings => include_image!("../assets/configuration.svg"),
            Self::Start => include_image!("../assets/demarrer.svg"),
            Self::Pause => include_image!("../assets/pause.svg"),
            Self::Stop => include_image!("../assets/arreter.svg"),
            Self::Console => include_image!("../assets/console.svg"),
            Self::Info => include_image!("../assets/details.svg"),
            Self::Snapshot => include_image!("../assets/instantane.svg"),
            Self::Usage => include_image!("../assets/ressources.svg"),
            Self::Journal => include_image!("../assets/journal.svg"),
            Self::Lab => include_image!("../assets/labo.svg"),
            Self::Addon => include_image!("../assets/extension.svg"),
            Self::Vm => include_image!("../assets/vm.svg"),
            Self::Switch => include_image!("../assets/switch.svg"),
            Self::Router => include_image!("../assets/routeur.svg"),
            Self::Server => include_image!("../assets/serveur.svg"),
            Self::Cable => include_image!("../assets/cable.svg"),
            Self::Ping => include_image!("../assets/ping.svg"),
            Self::Undo => include_image!("../assets/annuler.svg"),
            Self::Delete => include_image!("../assets/supprimer.svg"),
        }
    }

    pub fn image(self, size: f32, color: Color32) -> Image<'static> {
        Image::new(self.source())
            .fit_to_exact_size(Vec2::splat(size))
            .tint(color)
    }

    /// Dessine l'icône au centre de `rect`.
    pub fn paint(self, ui: &Ui, rect: Rect, size: f32, color: Color32) {
        let rect = Rect::from_center_size(rect.center(), Vec2::splat(size));
        self.image(size, color).paint_at(ui, rect);
    }
}

/// Icône d'une extension, ou une manette si elle n'en a pas.
pub fn addon(addon: &Addon, size: f32, color: Color32) -> Image<'static> {
    let Some(icon) = &addon.icon else {
        return Icon::Addon.image(size, color);
    };
    // Change avec le dessin, qui est gardé en mémoire sous ce nom.
    let mut hash = DefaultHasher::new();
    icon.hash(&mut hash);
    let name = format!("bytes://extension-{:x}.svg", hash.finish());
    Image::from_bytes(name, icon.clone())
        .fit_to_exact_size(Vec2::splat(size))
        .tint(color)
}

pub fn logo() -> Image<'static> {
    Image::new(include_image!("../assets/kernos.svg"))
}

/// Dessine le logo d'un système, ou un disque s'il est inconnu.
pub fn paint_system(ui: &Ui, rect: Rect, system: Option<System>) {
    let logo = match system {
        Some(System::Windows) => include_image!("../assets/systemes/windows.svg"),
        Some(System::Debian) => include_image!("../assets/systemes/debian.svg"),
        Some(System::Ubuntu) => include_image!("../assets/systemes/ubuntu.svg"),
        Some(System::Proxmox) => include_image!("../assets/systemes/proxmox.svg"),
        Some(System::MacOs) => include_image!("../assets/systemes/macos.svg"),
        Some(System::Android) => include_image!("../assets/systemes/android.svg"),
        Some(System::Linux) => include_image!("../assets/systemes/linux.svg"),
        // Ces deux images ont déjà leur fond.
        Some(System::Alpine) => {
            let image = Image::new(include_image!("../assets/alpine.svg"));
            return image.paint_at(ui, rect);
        }
        Some(System::Other) | None => {
            return Image::new(include_image!("../assets/iso.svg")).paint_at(ui, rect);
        }
    };
    // Toujours clair : plusieurs de ces logos ont du noir.
    let line = Stroke::new(1.0, palette(ui.ctx()).line);
    ui.painter()
        .rect(rect, 9.0, Color32::WHITE, line, StrokeKind::Inside);
    Image::new(logo).paint_at(ui, rect.shrink(7.0));
}
