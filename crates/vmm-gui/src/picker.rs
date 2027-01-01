//! Fenêtres de Windows pour choisir un fichier ou un dossier. Chacune a son thread : ouverte
//! depuis celui de l'interface, elle la figerait, écrans des VM compris.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use crate::session::Repaint;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Iso,
    Import,
    Addon,
    Share,
}

pub struct Picker {
    pub purpose: Purpose,
    answer: Receiver<Option<PathBuf>>,
}

impl Picker {
    pub fn open(purpose: Purpose, parent: &eframe::Frame, repaint: Repaint) -> Self {
        let dialog = rfd::FileDialog::new().set_parent(parent);
        let dialog = match purpose {
            Purpose::Iso => dialog
                .set_title("Choisir une image ISO")
                .add_filter("Image ISO", &["iso"]),
            Purpose::Import => dialog
                .set_title("Importer une VM Kernos")
                .add_filter("VM Kernos (vm.toml)", &["toml"]),
            Purpose::Addon => dialog
                .set_title("Importer une extension Kernos")
                .add_filter("Extension Kernos (addon.toml)", &["toml"]),
            Purpose::Share => dialog.set_title("Choisir le dossier à partager"),
        };
        let (tx, answer) = channel();
        thread::spawn(move || {
            let answer = match purpose {
                Purpose::Share => dialog.pick_folder(),
                Purpose::Iso | Purpose::Import | Purpose::Addon => dialog.pick_file(),
            };
            // Échoue si l'interface s'est fermée entre-temps.
            let _ = tx.send(answer);
            repaint.request();
        });
        Self { purpose, answer }
    }

    /// `None` tant que la fenêtre est ouverte, puis le choix s'il y en a un.
    pub fn poll(&self) -> Option<Option<PathBuf>> {
        match self.answer.try_recv() {
            Ok(file) => Some(file),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }
}

pub fn warn(parent: &eframe::Frame, text: String) {
    let dialog = rfd::MessageDialog::new()
        .set_parent(parent)
        .set_level(rfd::MessageLevel::Warning)
        .set_title("Kernos")
        .set_description(text);
    thread::spawn(move || dialog.show());
}
