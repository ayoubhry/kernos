//! Icônes vectorielles, blanches et teintées au dessin.

use eframe::egui::{Color32, Image, ImageSource, Rect, Ui, Vec2, include_image};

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

pub fn logo() -> Image<'static> {
    Image::new(include_image!("../assets/kernos.svg"))
}

/// Logo d'Alpine, ou un disque pour une VM créée depuis une ISO.
pub fn system(uefi: bool) -> Image<'static> {
    Image::new(match uefi {
        true => include_image!("../assets/iso.svg"),
        false => include_image!("../assets/alpine.svg"),
    })
}
