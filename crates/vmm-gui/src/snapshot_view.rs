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
        "Un instantané garde l'état du disque, pour y revenir plus tard. Il n'occupe de la place \
         que pour ce qui change ensuite.",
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
        Status::Running | Status::Pausing => {
            ui.label("Éteignez la VM pour prendre un instantané ou y revenir.");
        }
        Status::Paused => {
            ui.label(machine.lock_reason().unwrap_or_default());
        }
        _ => {
            ui.label("Disponible une fois la VM installée.");
        }
    }
    ui.add_enabled_ui(status == Status::Off, |ui| {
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
                            if ui.button("Supprimer…").clicked() {
                                let dialog = Dialog::DeleteSnapshot { index, snapshot };
                                action = Some(Action::Show(dialog));
                            }
                            if ui.button("Y revenir…").clicked() {
                                let dialog = Dialog::RestoreSnapshot { index, snapshot };
                                action = Some(Action::Show(dialog));
                            }
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let name = RichText::new(&details.name).font(theme::strong(14.5));
                                ui.add(Label::new(name).truncate());
                                let created = RichText::new(&details.created).small();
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
