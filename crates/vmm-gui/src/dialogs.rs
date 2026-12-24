//! Fenêtres posées par-dessus l'interface.

use eframe::egui::{self, Align, Context, Frame, Id, Layout, Modal, RichText, TextEdit, Ui, vec2};

use crate::app::Action;
use crate::library::{Library, Machine, NewMachine, RESOLUTIONS};
use crate::machine_view::resolution_text;
use crate::theme::{self, danger_button, palette, primary_button};
use crate::widgets::{field_label, iso_row, memory_slider, size_slider};

const DISK_RANGE: std::ops::RangeInclusive<u64> = 1024..=131_072;

/// Les nombres sont des indices de VM.
pub enum Dialog {
    New(Creation),
    Settings(usize),
    Stop(usize),
    Delete(usize),
    Quit,
}

/// Formulaire de création.
#[derive(Clone)]
pub struct Creation {
    pub machine: NewMachine,
    /// Une ISO à choisir, plutôt qu'Alpine.
    pub from_iso: bool,
    /// Nom proposé, remplacé avec le système tant qu'il n'a pas été modifié.
    pub suggested_name: String,
}

impl Creation {
    pub fn suggest_name(&mut self, name: String) {
        if self.machine.name == self.suggested_name {
            self.machine.name.clone_from(&name);
        }
        self.suggested_name = name;
    }

    fn choose_system(&mut self, from_iso: bool) {
        self.from_iso = from_iso;
        self.suggest_size();
    }

    pub fn choose_windows(&mut self, windows: bool) {
        if self.machine.windows != windows {
            self.machine.windows = windows;
            self.suggest_size();
        }
    }

    fn suggest_size(&mut self) {
        // Un bureau demande bien plus qu'Alpine en console, et Windows plus encore.
        let (memory_mib, disk_mib) = match (self.from_iso, self.machine.windows) {
            (false, _) => (512, 4096),
            (true, false) => (2048, 20480),
            (true, true) => (4096, 65536),
        };
        self.machine.memory_mib = memory_mib;
        self.machine.disk_mib = disk_mib;
    }
}

pub fn show(ctx: &Context, dialog: &mut Dialog, library: &mut Library) -> Option<Action> {
    let frame = Frame::window(&ctx.global_style()).inner_margin(24);
    let response = Modal::new(Id::unique("dialogue"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(420.0);
            content(ui, dialog, library)
        });
    let close = response.should_close();
    response.inner.or(close.then_some(Action::Close))
}

fn content(ui: &mut Ui, dialog: &mut Dialog, library: &mut Library) -> Option<Action> {
    match dialog {
        Dialog::New(new) => {
            let download = !library.files.are_present(new.from_iso);
            creation_form(ui, new, download)
        }
        Dialog::Settings(index) => settings(ui, &mut library.machines[*index], *index),
        Dialog::Stop(index) => {
            let config = &library.machines[*index].config;
            let proper = match config.uefi {
                Some(_) => "passez par le menu de son système.",
                None => "tapez « poweroff » dans sa console.",
            };
            confirmation(
                ui,
                &format!("Forcer l'arrêt de « {} » ?", config.name),
                &format!(
                    "C'est comme débrancher un PC : le travail non enregistré dans la VM sera \
                     perdu. Pour l'éteindre proprement, {proper}"
                ),
                "Forcer l'arrêt",
                Action::Stop(*index),
            )
        }
        Dialog::Delete(index) => confirmation(
            ui,
            &format!("Supprimer « {} » ?", library.machines[*index].config.name),
            "Son disque et tous les fichiers qu'il contient seront effacés définitivement.",
            "Supprimer",
            Action::Delete(*index),
        ),
        Dialog::Quit => {
            let title = match library.active_count() {
                0 | 1 => "Une VM est encore active".into(),
                n => format!("{n} VM sont encore actives"),
            };
            confirmation(
                ui,
                &title,
                "Quitter Kernos en forcera l'arrêt : le travail non enregistré dans les VM sera \
                 perdu.",
                "Forcer l'arrêt et quitter",
                Action::Quit,
            )
        }
    }
}

fn settings(ui: &mut Ui, machine: &mut Machine, index: usize) -> Option<Action> {
    let colors = palette(ui.ctx());
    let active = machine.is_active();
    ui.heading("Configuration");
    if active {
        ui.label(RichText::new("Éteignez la VM pour la modifier.").color(colors.muted));
    }
    let mut changed = false;
    let mut action = None;
    ui.add_enabled_ui(!active, |ui| {
        let config = &mut machine.config;
        field_label(ui, "Nom");
        let edit = TextEdit::singleline(&mut config.name).desired_width(f32::INFINITY);
        changed |= ui.add(edit).changed();
        field_label(ui, "Mémoire vive");
        changed |= memory_slider(ui, &mut config.memory_mib);
        field_label(ui, "Réseau");
        changed |= ui
            .checkbox(&mut config.network, "Accès à Internet et au réseau local")
            .changed();
        let Some(uefi) = &mut config.uefi else { return };
        field_label(ui, "Résolution de l'écran");
        egui::ComboBox::from_id_salt("resolution")
            .selected_text(resolution_text(uefi.resolution))
            .show_ui(ui, |ui| {
                for choice in RESOLUTIONS {
                    let text = resolution_text(choice);
                    changed |= ui
                        .selectable_value(&mut uefi.resolution, choice, text)
                        .changed();
                }
            });
        field_label(ui, "ISO insérée");
        let mut eject = false;
        if iso_row(ui, uefi.iso.as_deref(), |ui| {
            eject = ui.button("Éjecter").clicked();
        }) {
            action = Some(Action::PickIso);
        }
        if eject {
            uefi.iso = None;
            changed = true;
        }
    });
    machine.unsaved |= changed;

    ui.add_space(16.0);
    let size = vec2(ui.available_width(), 36.0);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        if ui.add(primary_button(ui.ctx(), "Terminé")).clicked() {
            action = Some(Action::Close);
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let delete = danger_button(ui.ctx(), "Supprimer la VM…");
            if ui.add_enabled(!active, delete).clicked() {
                action = Some(Action::Show(Dialog::Delete(index)));
            }
        });
    });
    action
}

fn creation_form(ui: &mut Ui, form: &mut Creation, download: bool) -> Option<Action> {
    let colors = palette(ui.ctx());
    let mut action = None;
    ui.heading("Nouvelle VM");
    field_label(ui, "Nom");
    ui.add(TextEdit::singleline(&mut form.machine.name).desired_width(f32::INFINITY));

    field_label(ui, "Système");
    for (from_iso, text) in [
        (false, "Alpine Linux 3.25, installé automatiquement"),
        (true, "Un autre système, depuis une image ISO"),
    ] {
        if ui.radio(form.from_iso == from_iso, text).clicked() && form.from_iso != from_iso {
            form.choose_system(from_iso);
            action = Some(Action::SuggestName);
        }
    }
    if form.from_iso {
        if iso_row(ui, form.machine.iso.as_deref(), |_| {}) {
            action = Some(Action::PickIso);
        }
        let mut windows = form.machine.windows;
        if ui
            .checkbox(&mut windows, "C'est une version de Windows")
            .changed()
        {
            form.choose_windows(windows);
            action = Some(Action::SuggestName);
        }
    }
    let note = match (form.from_iso, download) {
        (false, true) => "68 Mio seront téléchargés depuis le site officiel.",
        (false, false) => "Sans bureau : il s'utilise en ligne de commande.",
        (true, true) => {
            "Linux récent ou Windows, en 64 bits. Windows 11 exige plus que cette VM. Le firmware \
             UEFI (4 Mio) sera téléchargé."
        }
        (true, false) => "Linux récent ou Windows, en 64 bits. Windows 11 exige plus que cette VM.",
    };
    ui.label(RichText::new(note).small().color(colors.muted));
    let new = &mut form.machine;

    field_label(ui, "Mémoire vive");
    memory_slider(ui, &mut new.memory_mib);
    field_label(ui, "Taille maximale du disque");
    size_slider(ui, &mut new.disk_mib, DISK_RANGE, 1024.0);
    ui.label(
        RichText::new("Le fichier ne grossit qu'au fil des écritures.")
            .small()
            .color(colors.muted),
    );
    field_label(ui, "Réseau");
    ui.checkbox(&mut new.network, "Accès à Internet et au réseau local");

    ui.add_space(16.0);
    let valid = !new.name.trim().is_empty() && (new.iso.is_some() || !form.from_iso);
    let text = match form.from_iso {
        true => "Créer et démarrer",
        false => "Créer et installer",
    };
    let answer = buttons(ui, |ui| {
        let create = primary_button(ui.ctx(), text);
        ui.add_enabled(valid, create).clicked()
    });
    match answer {
        Some(true) => {
            let mut new = form.machine.clone();
            new.iso = new.iso.filter(|_| form.from_iso);
            new.windows &= form.from_iso;
            Some(Action::Create(new))
        }
        Some(false) => Some(Action::Close),
        None => action,
    }
}

fn confirmation(
    ui: &mut Ui,
    title: &str,
    text: &str,
    button: &str,
    action: Action,
) -> Option<Action> {
    ui.label(RichText::new(title).font(theme::strong(18.0)));
    ui.label(text);
    ui.add_space(16.0);
    buttons(ui, |ui| ui.add(danger_button(ui.ctx(), button)).clicked())
        .map(|confirmed| if confirmed { action } else { Action::Close })
}

/// Boutons d'une fenêtre : `Some(true)` pour l'action, `Some(false)` pour
/// « Annuler ».
fn buttons(ui: &mut Ui, action: impl FnOnce(&mut Ui) -> bool) -> Option<bool> {
    // Hauteur imposée : sinon la rangée prend toute celle de la fenêtre.
    let size = vec2(ui.available_width(), 36.0);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        let confirmed = action(ui);
        let cancel = egui::Button::new("Annuler").min_size(vec2(0.0, 36.0));
        let canceled = ui.add(cancel).clicked();
        (confirmed || canceled).then_some(confirmed)
    })
    .inner
}
