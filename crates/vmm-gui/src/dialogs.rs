//! Fenêtres posées par-dessus l'interface.

use eframe::egui::{
    self, Align, Context, Frame, Id, Layout, Modal, RichText, ScrollArea, TextEdit, Ui, vec2,
};

use crate::addons::Package;
use crate::app::Action;
use crate::library::{
    Android, Config, Library, Machine, NetworkForm, Networks, NewMachine, RESOLUTIONS, Uefi,
    has_nvidia,
};
use crate::machine_view::resolution_text;
use crate::network_view::{cards_dialog, cards_text, link_choice, network_dialog};
use crate::theme::{self, danger_button, palette, primary_button};
use crate::widgets::{field_label, host_cpus, iso_text, pick_row, resource_sliders, size_slider};

/// Ce que demandent, sous Windows, l'écran adaptatif et le presse-papiers.
const WINDOWS_TOOLS: &str =
    "Une seule fois, dans la VM, ouvrez le CD « Kernos » et lancez « KERNOS ».";
const DISK_RANGE: std::ops::RangeInclusive<u64> = 1024..=131_072;
/// Licence de l'Android de Google, affichée avec ses téléchargements.
const GOOGLE_LICENSE: &str = "https://developer.android.com/topic/generic-system-image/releases";

/// Les nombres sont des indices de VM.
pub enum Dialog {
    New(Creation),
    Settings(usize),
    Stop(usize),
    DiscardPause(usize),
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
    /// Demande l'accord avant de copier une extension.
    ImportAddon {
        package: Box<Package>,
        /// Remplace une version déjà présente.
        update: bool,
    },
    DeleteAddon {
        index: usize,
        name: String,
    },
    Quit,
    /// Kernos quittera quand toutes les VM seront en pause.
    Pausing,
}

/// D'où vient le système d'une nouvelle VM.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Alpine,
    Android(Android),
    Iso,
}

/// Formulaire de création.
#[derive(Clone)]
pub struct Creation {
    pub machine: NewMachine,
    pub source: Source,
    /// La licence de Google est acceptée, ce que son Android demande.
    pub accepts_google: bool,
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

    fn choose_source(&mut self, source: Source) {
        self.source = source;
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
        let (memory_mib, cpus, disk_mib) = match (self.source, self.machine.windows) {
            (Source::Alpine, _) => (512, 1, 4096),
            (Source::Android(_), _) => (4096, 4, 32768),
            (Source::Iso, false) => (2048, 2, 20480),
            (Source::Iso, true) => (4096, 2, 65536),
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
            let wide = matches!(dialog, Dialog::Cards(_) | Dialog::Network(_) | Dialog::Quit);
            ui.set_width(if wide { 480.0 } else { 420.0 });
            content(ui, dialog, library)
        });
    let close = response.should_close();
    response.inner.or(close.then_some(Action::Close))
}

fn content(ui: &mut Ui, dialog: &mut Dialog, library: &mut Library) -> Option<Action> {
    match dialog {
        Dialog::New(new) => {
            let download = !library.files.has_alpine();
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
        Dialog::ImportAddon { package, update } => import_addon(ui, package, *update),
        Dialog::DeleteAddon { index, name } => confirmation(
            ui,
            &format!("Supprimer l'extension « {name} » ?"),
            "Elle sera retirée de Kernos. Le fichier d'origine et ce qu'elle a enregistré restent \
             sur ce PC.",
            "Supprimer",
            Action::DeleteAddon(*index),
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
        Dialog::DiscardPause(index) => confirmation(
            ui,
            &format!(
                "Abandonner la pause de « {} » ?",
                library.machines[*index].config.name
            ),
            "C'est comme débrancher un PC : les programmes ouverts et le travail non enregistré \
             dans la VM seront perdus. Son disque reste, et elle redémarrera normalement.",
            "Abandonner la pause",
            Action::DiscardPause(*index),
        ),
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
            let details = &library.machines[index].config.snapshots[snapshot];
            let name = &details.name;
            let mut text = String::from(
                "Tout ce qui a changé dans la VM depuis cet instantané sera perdu, sauf ce que \
                 garde un autre instantané. Pour conserver l'état actuel, prenez-en d'abord un \
                 instantané.",
            );
            if details.is_live() {
                text += "\n\nLa VM retrouvera ses réglages d'alors et sera en pause : « Reprendre » \
                         la relancera, programmes ouverts.";
            }
            confirmation(
                ui,
                &format!("Revenir à « {name} » ?"),
                &text,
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
        Dialog::Quit => quit_dialog(ui, library),
        Dialog::Pausing => {
            ui.label(RichText::new("Mise en pause…").font(theme::strong(18.0)));
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Kernos se fermera dès que l'état des VM sera enregistré.");
            });
            ui.add_space(16.0);
            buttons(ui, |_| false).map(|_| Action::Close)
        }
    }
}

fn quit_dialog(ui: &mut Ui, library: &Library) -> Option<Action> {
    let title = match library.active_count() {
        0 | 1 => "Une VM est encore active".into(),
        n => format!("{n} VM sont encore actives"),
    };
    let force = "Forcer l'arrêt et quitter";
    if !library.can_pause_all() {
        let mut text = String::from(
            "Quitter Kernos en forcera l'arrêt : le travail non enregistré dans les VM sera perdu.",
        );
        if let Some(name) = library.accelerated_machine() {
            text += &format!(
                " « {name} » utilise l'accélération 3D et ne peut pas se mettre en pause : \
                 éteignez-la plutôt depuis son système."
            );
        }
        return confirmation(ui, &title, &text, force, Action::Quit);
    }
    ui.label(RichText::new(title).font(theme::strong(18.0)));
    ui.label(
        "En pause, une VM garde ses programmes ouverts et reprendra au même point. Forcer l'arrêt \
         fait perdre le travail non enregistré.",
    );
    ui.add_space(16.0);
    let mut action = None;
    let answer = buttons(ui, |ui| {
        let pause = primary_button(ui.ctx(), "Mettre en pause et quitter");
        if ui.add(pause).clicked() {
            action = Some(Action::PauseAndQuit);
        }
        if ui.add(danger_button(ui.ctx(), force)).clicked() {
            action = Some(Action::Quit);
        }
        action.is_some()
    });
    action.or(answer.map(|_| Action::Close))
}

fn settings(
    ui: &mut Ui,
    machine: &mut Machine,
    index: usize,
    networks: &Networks,
) -> Option<Action> {
    let colors = palette(ui.ctx());
    let (active, locked) = (machine.is_active(), machine.lock_reason());
    ui.heading("Configuration");
    if let Some(reason) = locked {
        ui.label(RichText::new(reason).color(colors.muted));
    }
    let mut changed = false;
    let mut action = None;
    // Le titre et les boutons restent visibles dans une petite fenêtre.
    let height = ui.ctx().content_rect().height() - 190.0;
    let fields = |ui: &mut Ui| {
        let config = &mut machine.config;
        field_label(ui, "Nom");
        let edit = TextEdit::singleline(&mut config.name).desired_width(f32::INFINITY);
        changed |= ui.add(edit).changed();
        changed |= resource_sliders(ui, &mut config.memory_mib, &mut config.cpus);
        field_label(ui, "Cartes réseau");
        if pick_row(ui, &cards_text(&config.cards, networks), |_| {}) {
            action = Some(Action::Show(Dialog::Cards(index)));
        }
        // Android n'a pas de quoi lire un dossier partagé.
        if !config.is_android() {
            let (share_changed, pick) = shared_folder(ui, config);
            changed |= share_changed;
            if pick {
                action = Some(Action::PickShare);
            }
        }
        changed |= inbox(ui, config);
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
        let is_android = uefi.android.is_some();
        if !is_android {
            let text = "Adapter ensuite le bureau à la taille de la fenêtre";
            changed |= ui.checkbox(&mut uefi.resizable, text).changed();
        }
        if uefi.windows && uefi.resizable {
            ui.label(RichText::new(WINDOWS_TOOLS).small().color(colors.muted));
        }
        if !uefi.windows {
            field_label(ui, "Accélération 3D");
            changed |= acceleration(ui, uefi);
        }
        field_label(ui, "Son");
        let text = "Entendre la VM sur les haut-parleurs de cet ordinateur";
        changed |= ui.checkbox(&mut uefi.sound, text).changed();
        if is_android {
            return;
        }
        field_label(ui, "Presse-papiers");
        let text = "Copier et coller du texte et des images entre cet ordinateur et la VM";
        changed |= ui.checkbox(&mut uefi.clipboard, text).changed();
        if uefi.clipboard {
            let program = if uefi.windows {
                WINDOWS_TOOLS
            } else {
                "Le paquet spice-vdagent doit y être installé."
            };
            let text = format!("La VM peut lire ce que vous copiez sur cet ordinateur. {program}");
            ui.label(RichText::new(text).small().color(colors.muted));
        }
        field_label(ui, "Sécurité");
        let text = "Puce TPM et démarrage sécurisé, exigés par Windows 11";
        changed |= ui.checkbox(&mut uefi.security, text).changed();
        let help = if uefi.windows {
            "Si le disque de la VM est chiffré (BitLocker), gardez ce réglage : sans lui, Windows \
             demandera sa clé de récupération."
        } else {
            "La VM ne démarre alors que les systèmes signés par Microsoft : la plupart des grands \
             Linux, mais pas Alpine."
        };
        ui.label(RichText::new(help).small().color(colors.muted));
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
    };
    ui.add_enabled_ui(locked.is_none(), |ui| {
        ScrollArea::vertical().max_height(height).show(ui, fields);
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

/// Dit si le réglage a changé.
fn acceleration(ui: &mut Ui, uefi: &mut Uefi) -> bool {
    let muted = palette(ui.ctx()).muted;
    let text = "Dessiner avec la carte graphique de cet ordinateur";
    let mut changed = ui.checkbox(&mut uefi.accelerated, text).changed();
    if !uefi.accelerated {
        return changed;
    }
    if has_nvidia() {
        let name = |nvidia| match nvidia {
            false => "Carte choisie par Windows, plus économe",
            true => "Carte NVIDIA",
        };
        egui::ComboBox::from_id_salt("carte graphique")
            .width(300.0)
            .selected_text(name(uefi.nvidia))
            .show_ui(ui, |ui| {
                for choice in [false, true] {
                    let label = ui.selectable_value(&mut uefi.nvidia, choice, name(choice));
                    changed |= label.changed();
                }
            });
    }
    let text = "Offrir aussi Vulkan aux programmes de la VM (à l'essai)";
    changed |= ui.checkbox(&mut uefi.vulkan, text).changed();
    let help = "La VM ne pourra pas se mettre en pause. Ses programmes atteignent la carte \
                graphique : n'activez pas la 3D pour une VM à laquelle vous ne faites pas \
                confiance.";
    ui.label(RichText::new(help).small().color(muted));
    changed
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

/// Dit si le réglage a changé.
fn inbox(ui: &mut Ui, config: &mut Config) -> bool {
    field_label(ui, "Fichiers de la VM vers cet ordinateur");
    let text = "Recevoir les fichiers que la VM envoie";
    let changed = ui.checkbox(&mut config.inbox, text).changed();
    if config.inbox {
        let colors = palette(ui.ctx());
        let (help, color) = if config.has_nat() {
            let help = "Dans la VM, ouvrez http://10.0.2.2 avec un navigateur et déposez-y vos \
                        fichiers. Ils arrivent ici dans Téléchargements, dossier Kernos.";
            (help, colors.muted)
        } else {
            let help = "Inaccessible : il faut à la VM une carte réseau « Internet (NAT) ».";
            (help, colors.danger)
        };
        ui.label(RichText::new(help).small().color(color));
    }
    changed
}

fn creation_form(
    ui: &mut Ui,
    form: &mut Creation,
    download: bool,
    networks: &Networks,
) -> Option<Action> {
    ui.heading("Nouvelle VM");
    // Les boutons restent visibles dans la plus petite fenêtre.
    let height = ui.ctx().content_rect().height() - 160.0;
    let fields = |ui: &mut Ui| creation_fields(ui, form, download, networks);
    let scroll = ScrollArea::vertical().max_height(height).show(ui, fields);
    let action = scroll.inner;
    let new = &form.machine;

    ui.add_space(16.0);
    let is_google = form.source == Source::Android(Android::Google);
    let valid = !new.name.trim().is_empty()
        && (new.iso.is_some() || form.source != Source::Iso)
        && (form.accepts_google || !is_google);
    let text = match form.source {
        Source::Android(_) | Source::Iso => "Créer et démarrer",
        Source::Alpine => "Créer et installer",
    };
    let answer = buttons(ui, |ui| {
        let create = primary_button(ui.ctx(), text);
        ui.add_enabled(valid, create).clicked()
    });
    match answer {
        Some(true) => {
            let mut new = form.machine.clone();
            new.iso = new.iso.filter(|_| form.source == Source::Iso);
            new.windows &= form.source == Source::Iso;
            new.android = match form.source {
                Source::Android(android) => Some(android),
                Source::Alpine | Source::Iso => None,
            };
            Some(Action::Create(new))
        }
        Some(false) => Some(Action::Close),
        None => action,
    }
}

/// Les réglages du formulaire, sans ses boutons.
fn creation_fields(
    ui: &mut Ui,
    form: &mut Creation,
    download: bool,
    networks: &Networks,
) -> Option<Action> {
    let colors = palette(ui.ctx());
    let mut action = None;
    field_label(ui, "Nom");
    ui.add(TextEdit::singleline(&mut form.machine.name).desired_width(f32::INFINITY));

    field_label(ui, "Système");
    for (source, text) in [
        (
            Source::Alpine,
            "Alpine Linux 3.25, installé automatiquement",
        ),
        (
            Source::Android(Android::Lineage),
            "Android 17 (LineageOS 24), prêt à l'emploi",
        ),
        (
            Source::Android(Android::Google),
            "Android 17 (Google), avec le Play Store, à l'essai",
        ),
        (Source::Iso, "Un autre système, depuis une image ISO"),
    ] {
        if ui.radio(form.source == source, text).clicked() && form.source != source {
            form.choose_source(source);
            action = Some(Action::SuggestName);
        }
    }
    if form.source == Source::Iso {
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
    let note = match (form.source, download) {
        (Source::Android(Android::Google), _) => {
            "3,4 Go seront téléchargés depuis Google et GitHub ; il faut 16 Go libres. Les \
             applications faites seulement pour les téléphones (ARM) ne s'installent pas."
        }
        (Source::Android(Android::Lineage), _) => {
            "1,2 Go seront téléchargés depuis GitHub. C'est une version non officielle, sans les \
             applications de Google."
        }
        (Source::Alpine, true) => "68 Mio seront téléchargés depuis le site officiel.",
        (Source::Alpine, false) => "Sans bureau : il s'utilise en ligne de commande.",
        (Source::Iso, _) => "Linux récent ou Windows, en 64 bits.",
    };
    ui.label(RichText::new(note).small().color(colors.muted));
    let is_google = form.source == Source::Android(Android::Google);
    if is_google {
        ui.horizontal(|ui| {
            let text = "J'ai lu et j'accepte la licence de Google";
            ui.checkbox(&mut form.accepts_google, text);
            ui.hyperlink_to("La lire", GOOGLE_LICENSE);
        });
    }
    let new = &mut form.machine;

    resource_sliders(ui, &mut new.memory_mib, &mut new.cpus);
    field_label(ui, "Taille maximale du disque");
    let range = match form.source {
        Source::Android(android) => android.min_disk_mib()..=*DISK_RANGE.end(),
        Source::Alpine | Source::Iso => DISK_RANGE,
    };
    size_slider(ui, &mut new.disk_mib, range, 1024.0);
    ui.label(
        RichText::new("Le fichier ne grossit qu'au fil des écritures.")
            .small()
            .color(colors.muted),
    );
    field_label(ui, "Réseau");
    link_choice(ui, "reseau", &mut new.network, None, networks);
    action
}

fn import_addon(ui: &mut Ui, package: &Package, update: bool) -> Option<Action> {
    let colors = palette(ui.ctx());
    let addon = &package.manifest;
    let (verb, button) = match update {
        true => ("Remplacer", "Remplacer"),
        false => ("Importer", "Importer"),
    };
    let title = format!("{verb} l'extension « {} » ?", addon.name);
    ui.label(RichText::new(title).font(theme::strong(18.0)));
    let author = match addon.author.as_str() {
        "" => "auteur inconnu",
        author => author,
    };
    let origin = format!("Version {}, {author}", addon.version);
    ui.label(RichText::new(origin).color(colors.muted));
    ui.label(&addon.description);
    ui.add_space(8.0);
    let warning = "Une extension est un programme : elle peut lire et modifier vos fichiers comme \
                   vous. Kernos ne la vérifie pas. N'acceptez que si vous faites confiance à son \
                   auteur.";
    ui.label(RichText::new(warning).color(colors.danger));
    ui.add_space(16.0);
    buttons(ui, |ui| ui.add(primary_button(ui.ctx(), button)).clicked()).map(|confirmed| {
        match confirmed {
            true => Action::ImportAddon,
            false => Action::Close,
        }
    })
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
