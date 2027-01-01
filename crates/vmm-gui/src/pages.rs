//! Pages de la barre latérale autres que les machines.

use eframe::egui::{Align, Color32, Label, Layout, ProgressBar, RichText, ScrollArea, Ui};

use crate::addons::Addons;
use crate::app::Action;
use crate::dialogs::Dialog;
use crate::icons::{self, Icon};
use crate::library::{Library, Machine};
use crate::theme::{self, danger_button, palette, primary_button};
use crate::widgets::{card, dot, size_text, tool_button};

pub fn page(ui: &mut Ui, title: &str, text: &str, content: impl FnOnce(&mut Ui)) {
    ScrollArea::vertical().show(ui, |ui| {
        ui.heading(title);
        ui.label(RichText::new(text).color(palette(ui.ctx()).muted));
        ui.add_space(8.0);
        content(ui);
    });
}

fn component(ui: &mut Ui, color: Color32, name: &str, state: &str, note: &str) {
    let muted = palette(ui.ctx()).muted;
    card(ui, |ui| {
        ui.horizontal(|ui| {
            dot(ui, color);
            ui.label(RichText::new(name).font(theme::strong(15.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(state));
        });
        ui.add(Label::new(RichText::new(note).color(muted)).wrap());
    });
}

pub fn components(
    ui: &mut Ui,
    library: &Library,
    hypervisor: &Result<&'static str, String>,
    addons: &mut Addons,
) -> Option<Action> {
    let colors = palette(ui.ctx());
    let mut action = None;
    let presence = |present: bool, absent: &'static str| match present {
        true => (colors.running, "Présent"),
        false => (colors.muted, absent),
    };
    page(
        ui,
        "Composants & Extensions",
        "Ce dont Kernos a besoin pour faire tourner les VM, et les extensions que vous importez.",
        |ui| {
            match hypervisor {
                Ok(name) => component(
                    ui,
                    colors.running,
                    name,
                    "Actif",
                    "Fait tourner les VM directement sur le processeur.",
                ),
                Err(error) => component(
                    ui,
                    colors.danger,
                    "Hyperviseur Windows",
                    "Indisponible",
                    error,
                ),
            }
            let (color, state) = presence(library.files.has_alpine(), "Pas encore téléchargé");
            component(
                ui,
                color,
                "Alpine Linux 3.25",
                state,
                "Système installé dans les nouvelles VM. Téléchargé une seule fois, à la première \
             création.",
            );
            component(
                ui,
                colors.running,
                "Firmware UEFI",
                "Présent",
                "Démarre les VM créées depuis une ISO. Fourni avec Kernos.",
            );

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Extensions").font(theme::strong(17.5)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tool_button(
                        ui,
                        Icon::Import,
                        colors.accent,
                        "Importer une extension…",
                        true,
                    )
                    .on_hover_text("Choisir le fichier addon.toml d'une extension Kernos")
                    .clicked()
                    {
                        action = Some(Action::PickAddon);
                    }
                });
            });

            if addons.list.is_empty() {
                card(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "Aucune extension importée. Cliquez sur « Importer une extension… » et \
                             sélectionnez le fichier addon.toml d'un module externe.",
                        )
                        .color(colors.muted),
                    );
                });
            }

            for (index, addon) in addons.list.iter_mut().enumerate() {
                let running = addon.is_running();
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        dot(
                            ui,
                            if running {
                                colors.running
                            } else {
                                colors.accent
                            },
                        );
                        ui.add(icons::addon(addon, 18.0, colors.accent));
                        ui.label(RichText::new(&addon.manifest.name).font(theme::strong(15.0)));
                        ui.label(
                            RichText::new(format!("v{}", addon.manifest.version))
                                .small()
                                .color(colors.muted),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(danger_button(ui.ctx(), "Supprimer…")).clicked() {
                                action = Some(Action::Show(Dialog::DeleteAddon {
                                    index,
                                    name: addon.manifest.name.clone(),
                                }));
                            }
                            let pin_text = if addon.manifest.pinned {
                                "Retirer de la barre"
                            } else {
                                "Épingler à la barre"
                            };
                            if ui.button(pin_text).clicked() {
                                action = Some(Action::TogglePinAddon(index));
                            }
                            let launch_label = if running { "En marche" } else { "Lancer" };
                            if ui
                                .add_enabled(!running, primary_button(ui.ctx(), launch_label))
                                .clicked()
                            {
                                action = Some(Action::LaunchAddon(index));
                            }
                        });
                    });
                    ui.add(
                        Label::new(RichText::new(&addon.manifest.description).color(colors.muted))
                            .wrap(),
                    );
                });
            }
        },
    );
    action
}

pub fn storage(ui: &mut Ui, library: &mut Library) {
    let colors = palette(ui.ctx());
    let text = "Le fichier d'un disque ne grossit qu'au fil des écritures de la VM.";
    page(ui, "Stockage", text, |ui| {
        if library.machines.is_empty() {
            ui.label(RichText::new("Aucun disque pour l'instant.").color(colors.muted));
        }
        for machine in &mut library.machines {
            let usage = machine.disk_usage();
            let disk = machine.disk();
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(Icon::Storage.image(18.0, colors.text));
                    ui.label(RichText::new(&machine.config.name).font(theme::strong(15.0)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Ouvrir le dossier").clicked()
                            && let Err(error) = Machine::reveal(&disk)
                        {
                            machine.error = Some(error);
                        }
                        let text = match usage {
                            Some((capacity, used)) => {
                                format!("{} utilisés sur {}", size_text(used), size_text(capacity))
                            }
                            None => "Introuvable".into(),
                        };
                        ui.label(text);
                    });
                });
                let path = RichText::new(disk.display().to_string()).small();
                ui.add(Label::new(path.color(colors.muted)).truncate());
                if let Some((capacity, used)) = usage {
                    ui.add(
                        ProgressBar::new(used as f32 / capacity as f32)
                            .desired_height(6.0)
                            .fill(colors.accent),
                    );
                }
            });
        }
    });
}
