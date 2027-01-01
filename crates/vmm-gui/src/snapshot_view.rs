//! Onglet « Instantanés » d'une VM.

use eframe::egui::{Align, Button, Label, Layout, RichText, ScrollArea, TextEdit, Ui};

use crate::app::Action;
use crate::dialogs::Dialog;
use crate::library::{Machine, Status};
use crate::theme::{self, palette};
use crate::widgets::{card, field_label};

/// `new_name` : nom tapé pour le prochain instantané, s'il a été modifié.
pub fn snapshots(
    ui: &mut Ui,
    machine: &Machine,
    index: usize,
    new_name: &mut Option<String>,
) -> Option<Action> {
    let colors = palette(ui.ctx());
    let muted = |text: &str| RichText::new(text).color(colors.muted);
    let mut action = None;
    ui.label(muted(
        "Un instantané garde l'état de la VM, pour y revenir plus tard. Éteinte, il n'occupe de \
         la place que pour ce qui change ensuite ; en marche ou en pause, il garde aussi sa \
         mémoire.",
    ));
    let status = machine.status();
    match status {
        Status::Off => {}
        Status::Tidying => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Rangement du disque…");
            });
        }
        Status::Running if machine.can_pause() => {
            ui.label(
                "La VM se figera le temps d'écrire sa mémoire sur le disque, puis reprendra seule. \
                 Éteignez-la ou mettez-la en pause pour revenir à un instantané.",
            );
        }
        Status::Running => {
            ui.label("Avec l'accélération 3D, éteignez d'abord la VM.");
        }
        Status::Pausing if machine.is_taking_snapshot() => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Instantané en cours…");
            });
        }
        Status::Pausing => {
            ui.label("Mise en pause…");
        }
        Status::Paused => {
            ui.label("La VM est en pause : l'instantané la gardera dans cet état.");
        }
        _ => {
            ui.label("Disponible une fois la VM installée.");
        }
    }
    let is_still = matches!(status, Status::Off | Status::Paused);
    ui.add_enabled_ui(is_still || machine.can_pause(), |ui| {
        field_label(ui, "Nouvel instantané");
        let mut name = new_name
            .clone()
            .unwrap_or_else(|| machine.free_snapshot_name());
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let valid = !name.trim().is_empty();
                if ui.add_enabled(valid, Button::new("Créer")).clicked() {
                    let name = name.clone();
                    action = Some(Action::TakeSnapshot { index, name });
                }
                let edit = TextEdit::singleline(&mut name).desired_width(f32::INFINITY);
                if ui.add(edit).changed() {
                    *new_name = Some(name.clone());
                }
            });
        });
        field_label(ui, "Instantanés de cette VM");
        if machine.config.snapshots.is_empty() {
            ui.label(muted("Aucun pour l'instant."));
        }
        ScrollArea::vertical().show(ui, |ui| {
            // Le plus récent en premier.
            for (snapshot, details) in machine.config.snapshots.iter().enumerate().rev() {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Hauteur du nom et de la date, pour centrer les boutons.
                        ui.set_height(44.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let button = |text| Button::new(text);
                            if ui.add_enabled(is_still, button("Supprimer…")).clicked() {
                                let dialog = Dialog::DeleteSnapshot { index, snapshot };
                                action = Some(Action::Show(dialog));
                            }
                            if ui.add_enabled(is_still, button("Y revenir…")).clicked() {
                                let dialog = Dialog::RestoreSnapshot { index, snapshot };
                                action = Some(Action::Show(dialog));
                            }
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let name = RichText::new(&details.name).font(theme::strong(14.5));
                                ui.add(Label::new(name).truncate());
                                let mut created = details.created.clone();
                                if details.is_live() {
                                    created += " · avec la mémoire";
                                }
                                let created = RichText::new(created).small();
                                ui.label(created.color(colors.muted));
                            });
                        });
                    });
                });
            }
        });
    });
    action
}
