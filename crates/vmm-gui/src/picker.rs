//! Fenêtres de Windows pour choisir un fichier. Chacune a son thread : ouverte
//! depuis celui de l'interface, elle la figerait, écrans des VM compris.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use crate::session::Repaint;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Iso,
    Import,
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
        };
        let (tx, answer) = channel();
        thread::spawn(move || {
            // Échoue si l'interface s'est fermée entre-temps.
            let _ = tx.send(dialog.pick_file());
            repaint();
        });
        Self { purpose, answer }
    }

    /// `None` tant que la fenêtre est ouverte, puis le fichier s'il y en a un.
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
