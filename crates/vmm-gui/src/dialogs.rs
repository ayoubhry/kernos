//! Fenêtres posées par-dessus l'interface.

use eframe::egui::{self, Align, Context, Frame, Id, Layout, Modal, RichText, TextEdit, Ui, vec2};

use crate::app::Action;
use crate::library::{Config, Library, Machine, NetworkForm, Networks, NewMachine, RESOLUTIONS};
use crate::machine_view::resolution_text;
use crate::network_view::{cards_dialog, cards_text, link_choice, network_dialog};
use crate::theme::{self, danger_button, palette, primary_button};
use crate::widgets::{field_label, host_cpus, iso_text, pick_row, resource_sliders, size_slider};

const DISK_RANGE: std::ops::RangeInclusive<u64> = 1024..=131_072;

/// Les nombres sont des indices de VM.
pub enum Dialog {
    New(Creation),
    Settings(usize),
    Stop(usize),
    Delete(usize),
    RestoreSnapshot {
        index: usize,
        snapshot: usize,
    },
    DeleteSnapshot {
        index: usize,
        snapshot: usize,
    },
    /// Cartes réseau d'une VM.
    Cards(usize),
    Network(NetworkForm),
    /// Numéro du réseau.
    DeleteNetwork(u32),
    /// Nom du labo réseau ouvert.
    DeleteLab(String),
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
        let (memory_mib, cpus, disk_mib) = match (self.from_iso, self.machine.windows) {
            (false, _) => (512, 1, 4096),
            (true, false) => (2048, 2, 20480),
            (true, true) => (4096, 2, 65536),
        };
        self.machine.memory_mib = memory_mib;
        self.machine.cpus = host_cpus().min(cpus);
        self.machine.disk_mib = disk_mib;
    }
}

pub fn show(ctx: &Context, dialog: &mut Dialog, library: &mut Library) -> Option<Action> {
    let frame = Frame::window(&ctx.global_style()).inner_margin(24);
    let response = Modal::new(Id::unique("dialogue"))
        .frame(frame)
        .show(ctx, |ui| {
            let wide = matches!(dialog, Dialog::Cards(_) | Dialog::Network(_));
            ui.set_width(if wide { 480.0 } else { 420.0 });
            content(ui, dialog, library)
        });
    let close = response.should_close();
    response.inner.or(close.then_some(Action::Close))
}

fn content(ui: &mut Ui, dialog: &mut Dialog, library: &mut Library) -> Option<Action> {
    match dialog {
        Dialog::New(new) => {
            let download = !library.files.are_present(new.from_iso);
            creation_form(ui, new, download, &library.networks)
        }
        Dialog::Settings(index) => {
            let machine = &mut library.machines[*index];
            settings(ui, machine, *index, &library.networks)
        }
        Dialog::Cards(index) => cards_dialog(ui, &mut library.machines[*index], &library.networks),
        Dialog::Network(form) => network_dialog(ui, form, &library.networks),
        Dialog::DeleteNetwork(id) => {
            let name = library.networks.get(*id).map_or("", |n| n.name.as_str());
            confirmation(
                ui,
                &format!("Supprimer le réseau « {name} » ?"),
                "Les cartes des VM qui y sont reliées seront débranchées. Les VM elles-mêmes ne \
                 changent pas.",
                "Supprimer",
                Action::DeleteNetwork(*id),
            )
        }
        Dialog::DeleteLab(name) => confirmation(
            ui,
            &format!("Supprimer le labo « {name} » ?"),
            "Ses appareils et leurs réglages seront effacés définitivement.",
            "Supprimer",
            Action::DeleteLab,
        ),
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
            "Son disque, ses instantanés et tous les fichiers qu'ils contiennent seront effacés \
             définitivement.",
            "Supprimer",
            Action::Delete(*index),
        ),
        Dialog::RestoreSnapshot { index, snapshot } => {
            let (index, snapshot) = (*index, *snapshot);
            let name = &library.machines[index].config.snapshots[snapshot].name;
            confirmation(
                ui,
                &format!("Revenir à « {name} » ?"),
                "Tout ce qui a changé sur le disque depuis cet instantané sera perdu, sauf ce que \
                 garde un autre instantané. Pour conserver l'état actuel, prenez-en d'abord un \
                 instantané.",
                "Revenir à cet instantané",
                Action::RestoreSnapshot { index, snapshot },
            )
        }
        Dialog::DeleteSnapshot { index, snapshot } => {
            let (index, snapshot) = (*index, *snapshot);
            let name = &library.machines[index].config.snapshots[snapshot].name;
            confirmation(
                ui,
                &format!("Supprimer l'instantané « {name} » ?"),
                "Vous ne pourrez plus y revenir. L'état actuel de la VM et ses autres instantanés ne \
                 changent pas.",
                "Supprimer",
                Action::DeleteSnapshot { index, snapshot },
            )
        }
        Dialog::Quit if library.is_only_tidying() => confirmation(
            ui,
            "Kernos range un disque",
            "Il libère la place d'un ancien instantané. Quitter maintenant est sans danger pour la \
             VM : le rangement reprendra au prochain instantané.",
            "Quitter quand même",
            Action::Quit,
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

fn settings(
    ui: &mut Ui,
    machine: &mut Machine,
    index: usize,
    networks: &Networks,
) -> Option<Action> {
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
        changed |= resource_sliders(ui, &mut config.memory_mib, &mut config.cpus);
        field_label(ui, "Cartes réseau");
        if pick_row(ui, &cards_text(&config.cards, networks), |_| {}) {
            action = Some(Action::Show(Dialog::Cards(index)));
        }
        let (share_changed, pick) = shared_folder(ui, config);
        changed |= share_changed;
        if pick {
            action = Some(Action::PickShare);
        }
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
        if pick_row(ui, &iso_text(uefi.iso.as_deref()), |ui| {
            eject = uefi.iso.is_some() && ui.button("Éjecter").clicked();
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

/// Dit si le réglage a changé, et s'il faut ouvrir le choix d'un dossier.
fn shared_folder(ui: &mut Ui, config: &mut Config) -> (bool, bool) {
    field_label(ui, "Dossier partagé avec la VM");
    let mut remove = false;
    let folder = config.share.as_ref().map(|share| share.folder.display());
    let text = folder.map_or("Aucun".into(), |folder| folder.to_string());
    let pick = pick_row(ui, &text, |ui| {
        remove = config.share.is_some() && ui.button("Retirer").clicked();
    });
    let mut changed = remove;
    if remove {
        config.share = None;
    }
    if let Some(share) = &mut config.share {
        let text = "Lecture seule : la VM ne peut rien y modifier";
        changed |= ui.checkbox(&mut share.read_only, text).changed();
        let colors = palette(ui.ctx());
        let (help, color) = if !config.can_share() {
            let help = "Inaccessible : il faut à la VM une carte réseau « Internet (NAT) ».";
            (help, colors.danger)
        } else if config.is_windows() {
            let help = "À ouvrir dans l'Explorateur de la VM : \\\\10.0.2.2\\partage\nNom \
                        d'utilisateur et mot de passe : kernos";
            (help, colors.muted)
        } else if config.uefi.is_some() {
            let help = "À taper dans la VM, en administrateur : mount -t virtiofs partage /mnt";
            (help, colors.muted)
        } else {
            ("Dans la VM, il apparaît dans /mnt/partage.", colors.muted)
        };
        ui.label(RichText::new(help).small().color(color));
    }
    (changed, pick)
}

fn creation_form(
    ui: &mut Ui,
    form: &mut Creation,
    download: bool,
    networks: &Networks,
) -> Option<Action> {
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
        if pick_row(ui, &iso_text(form.machine.iso.as_deref()), |_| {}) {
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

    resource_sliders(ui, &mut new.memory_mib, &mut new.cpus);
    field_label(ui, "Taille maximale du disque");
    size_slider(ui, &mut new.disk_mib, DISK_RANGE, 1024.0);
    ui.label(
        RichText::new("Le fichier ne grossit qu'au fil des écritures.")
            .small()
            .color(colors.muted),
    );
    field_label(ui, "Réseau");
    link_choice(ui, "reseau", &mut new.network, None, networks);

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
pub fn buttons(ui: &mut Ui, action: impl FnOnce(&mut Ui) -> bool) -> Option<bool> {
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
