//! Fenêtre principale : barre latérale, liste des VM et volet de la VM choisie.

use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{
    self, Align, CentralPanel, Color32, Context, CursorIcon, Frame, Image, Layout, Margin, OpenUrl,
    Panel, Rect, Response, RichText, ScrollArea, Sense, Theme, Ui, Vec2, ViewportCommand,
    ViewportId, pos2, vec2,
};
use vmm_hypervisor::platform_hypervisor;

use crate::addons::{Addons, Package};
use crate::dialogs::{self, Creation, Dialog, Source};
use crate::icons::{self, Icon};
use crate::lab::LabPage;
use crate::library::{
    Library, Link, Machine, NetworkForm, NewMachine, Share, Status, check_iso, name_from_iso,
};
use crate::machine_view::Tab;
use crate::monitor::{self, History};
use crate::picker::{self, Picker, Purpose};
use crate::session::Repaint;
use crate::system::System;
use crate::theme::{self, palette};
use crate::widgets::{banner, dot, status_color, status_text, text_row, tool_button};
use crate::window::{NO_PAUSE, Request};
use crate::{machine_view, network_view, pages, snapshot_view, titlebar, usage_view};

const GITHUB_URL: &str = "https://github.com/ayoubhry/kernos";
const RAIL_WIDTH: f32 = 69.0;
const RAIL_BUTTON: f32 = 54.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Machines,
    Components,
    Network,
    Lab,
    Storage,
    Usage,
}

/// Décision prise pendant le dessin, appliquée ensuite. Les nombres sont des
/// indices de VM.
pub enum Action {
    Select(usize),
    /// Ouvre la fenêtre de la VM, ou la met devant.
    Open(usize),
    Show(Dialog),
    Close,
    Create(NewMachine),
    /// Pour la fenêtre ouverte : création ou réglages.
    PickIso,
    PickShare,
    SuggestName,
    Import,
    Start(usize),
    Restart {
        index: usize,
        eject: bool,
    },
    Stop(usize),
    Pause(usize),
    DiscardPause(usize),
    Delete(usize),
    TakeSnapshot {
        index: usize,
        name: String,
    },
    RestoreSnapshot {
        index: usize,
        snapshot: usize,
    },
    DeleteSnapshot {
        index: usize,
        snapshot: usize,
    },
    StoreNetwork(NetworkForm),
    /// Numéro du réseau.
    DeleteNetwork(u32),
    /// Le labo réseau ouvert.
    DeleteLab,
    /// Fait d'un appareil du labo ouvert l'une des VM.
    JoinLab {
        index: usize,
        device: u32,
    },
    /// Choisir un fichier `addon.toml` à importer dans Kernos.
    PickAddon,
    /// Accord donné par l'utilisateur.
    ImportAddon,
    LaunchAddon(usize),
    TogglePinAddon(usize),
    DeleteAddon(usize),
    /// Met les VM en pause, puis quitte.
    PauseAndQuit,
    Quit,
}

pub struct App {
    library: Library,
    page: Page,
    tab: Tab,
    selected: usize,
    /// Nom tapé pour le prochain instantané.
    snapshot_name: Option<String>,
    host: History,
    lab: LabPage,
    addons: Addons,
    dialog: Option<Dialog>,
    picker: Option<Picker>,
    hypervisor: Result<&'static str, String>,
    error: Option<String>,
    repaint: Repaint,
    quitting: bool,
}

impl App {
    pub fn new(ctx: &Context, data: &Path, scripts: &Path) -> Self {
        theme::install(ctx);
        let mut lab = LabPage::new(data);
        let mut addons = Addons::open(data);
        Self {
            error: lab.take_error().or_else(|| addons.error.take()),
            lab,
            addons,
            library: Library::open(data, scripts),
            page: Page::Machines,
            tab: Tab::Details,
            snapshot_name: None,
            host: monitor::watch_host(),
            selected: 0,
            dialog: None,
            picker: None,
            hypervisor: check_hypervisor(),
            repaint: Repaint::new(ctx),
            quitting: false,
        }
    }

    fn apply(&mut self, action: Action, ctx: &Context, frame: &eframe::Frame) {
        let result = match action {
            Action::Select(index) => {
                self.selected = index;
                self.snapshot_name = None;
                Ok(())
            }
            Action::Open(index) => {
                self.library.machines[index].open_window(ctx);
                Ok(())
            }
            Action::Show(dialog) => {
                self.dialog = Some(dialog);
                Ok(())
            }
            Action::Close => {
                self.dialog = None;
                Ok(())
            }
            Action::Create(new) => {
                self.dialog = None;
                self.library.create(new).map(|index| self.start(index))
            }
            Action::PickIso => {
                self.pick(Purpose::Iso, frame);
                Ok(())
            }
            Action::PickShare => {
                self.pick(Purpose::Share, frame);
                Ok(())
            }
            Action::SuggestName => {
                self.suggest_name();
                Ok(())
            }
            Action::Import => {
                self.pick(Purpose::Import, frame);
                Ok(())
            }
            Action::Start(index) => {
                self.start(index);
                Ok(())
            }
            Action::Restart { index, eject } => {
                let machine = &mut self.library.machines[index];
                if let Some(uefi) = machine.config.uefi.as_mut().filter(|_| eject) {
                    uefi.iso = None;
                    machine.unsaved = true;
                }
                self.start(index);
                Ok(())
            }
            Action::Stop(index) => {
                self.dialog = None;
                self.library.machines[index].stop();
                Ok(())
            }
            Action::Pause(index) => {
                self.library.machines[index].pause();
                Ok(())
            }
            Action::DiscardPause(index) => {
                self.dialog = None;
                self.library.machines[index].discard_pause()
            }
            Action::Delete(index) => {
                self.dialog = None;
                self.selected = self.selected.min(index.saturating_sub(1));
                self.library.delete(index)
            }
            Action::TakeSnapshot { index, name } => {
                self.snapshot_name = None;
                self.library.machines[index].take_snapshot(&name, &self.repaint)
            }
            Action::RestoreSnapshot { index, snapshot } => {
                let machine = &mut self.library.machines[index];
                self.dialog = None;
                machine.restore_snapshot(snapshot, &self.repaint)
            }
            Action::DeleteSnapshot { index, snapshot } => {
                let machine = &mut self.library.machines[index];
                self.dialog = None;
                machine.delete_snapshot(snapshot, &self.repaint)
            }
            Action::StoreNetwork(form) => {
                self.dialog = None;
                self.library.store_network(&form)
            }
            Action::DeleteNetwork(id) => {
                self.dialog = None;
                self.library.delete_network(id)
            }
            Action::DeleteLab => {
                self.dialog = None;
                self.lab.delete_current()
            }
            Action::JoinLab { index, device } => {
                let taken = self.lab.taken_cards();
                self.library.lab_card(index, &taken).map(|card| {
                    let name = &self.library.machines[index].config.name;
                    self.lab.set_vm(device, card, name);
                })
            }
            Action::PickAddon => {
                self.pick(Purpose::Addon, frame);
                Ok(())
            }
            Action::ImportAddon => match self.dialog.take() {
                Some(Dialog::ImportAddon { package, .. }) => self.addons.import(*package),
                _ => Ok(()),
            },
            Action::LaunchAddon(index) => self.addons.launch(index),
            Action::TogglePinAddon(index) => self.addons.toggle_pin(index),
            Action::DeleteAddon(index) => {
                self.dialog = None;
                self.addons.delete(index)
            }
            Action::PauseAndQuit => {
                self.library.pause_all();
                self.dialog = Some(Dialog::Pausing);
                Ok(())
            }
            Action::Quit => {
                self.quit(ctx);
                Ok(())
            }
        };
        self.error = result.err().or(self.error.take());
    }

    fn quit(&mut self, ctx: &Context) {
        self.dialog = None;
        self.quitting = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// Quitte dès que toutes les VM sont en pause, sauf si l'une n'a pas pu.
    fn finish_pausing(&mut self, ctx: &Context) {
        if !matches!(self.dialog, Some(Dialog::Pausing)) {
            return;
        }
        if self.library.active_count() == 0 {
            self.quit(ctx);
        } else if self.library.is_any_running() {
            self.dialog = None;
        }
    }

    fn start(&mut self, index: usize) {
        // Vérifié à chaque fois : l'hyperviseur a pu changer d'état.
        self.hypervisor = check_hypervisor();
        self.snapshot_name = None;
        self.selected = index;
        self.library.start(index, &self.repaint);
    }

    /// Dessine les fenêtres des VM et relève ce qui y a été demandé.
    fn show_windows(&mut self, ctx: &Context) -> Vec<Action> {
        let mut actions = Vec::new();
        for (index, machine) in self.library.machines.iter_mut().enumerate() {
            for request in machine.show_window(ctx) {
                match request {
                    Request::Close => machine.close_window(),
                    Request::Pause => machine.pause(),
                    Request::Stop => machine.stop(),
                    Request::Restart { eject } => actions.push(Action::Restart { index, eject }),
                }
            }
        }
        actions
    }

    /// Met la fenêtre principale devant, pour une question ou une erreur.
    fn bring_to_front(ctx: &Context) {
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
    }

    fn pick(&mut self, purpose: Purpose, frame: &eframe::Frame) {
        if self.picker.is_none() {
            self.picker = Some(Picker::open(purpose, frame, self.repaint.clone()));
        }
    }

    /// Applique le choix fait dans une fenêtre de fichier, une fois fermée.
    fn finish_picking(&mut self, frame: &eframe::Frame) {
        let Some(picker) = &self.picker else { return };
        let Some(file) = picker.poll() else { return };
        let purpose = picker.purpose;
        self.picker = None;
        let Some(file) = file else { return };
        match purpose {
            Purpose::Iso => match check_iso(&file) {
                Ok(windows) => self.insert_iso(file, windows, frame),
                Err(error) => picker::warn(frame, error),
            },
            Purpose::Import => match self.library.import(&file, &self.repaint) {
                Ok(index) => {
                    self.selected = index;
                }
                Err(error) => self.error = Some(error),
            },
            Purpose::Addon => match Package::open(&file) {
                Ok(package) => {
                    let update = self.addons.is_installed(&package.manifest.id);
                    let package = Box::new(package);
                    self.dialog = Some(Dialog::ImportAddon { package, update });
                }
                Err(error) => self.error = Some(error),
            },
            Purpose::Share => {
                if let Some(Dialog::Settings(index)) = self.dialog {
                    let machine = &mut self.library.machines[index];
                    let old = machine.config.share.take();
                    machine.config.share = Some(Share {
                        folder: file,
                        read_only: old.is_some_and(|share| share.read_only),
                    });
                    machine.unsaved = true;
                }
            }
        }
    }

    fn insert_iso(&mut self, file: PathBuf, windows: bool, frame: &eframe::Frame) {
        match &mut self.dialog {
            Some(Dialog::New(form)) => {
                form.machine.iso = Some(file);
                form.choose_windows(windows);
                self.suggest_name();
            }
            Some(Dialog::Settings(index)) => {
                let machine = &mut self.library.machines[*index];
                if let Some(uefi) = &mut machine.config.uefi {
                    if windows && !uefi.windows {
                        let text = "Cette VM n'a pas le matériel attendu par Windows. Créez une \
                                    nouvelle VM depuis cette ISO.";
                        return picker::warn(frame, text.into());
                    }
                    let system = &mut machine.config.system;
                    *system = system.or_else(|| System::of_iso(&file));
                    uefi.iso = Some(file);
                    machine.unsaved = true;
                }
            }
            _ => {}
        }
    }

    /// Adapte le nom proposé au système choisi.
    fn suggest_name(&mut self) {
        if let Some(Dialog::New(form)) = &mut self.dialog {
            let base = match (form.source, &form.machine.iso) {
                (Source::Alpine, _) => "Alpine".into(),
                (Source::Android(_), _) => "Android".into(),
                (Source::Iso, Some(_)) if form.machine.windows => "Windows".into(),
                (Source::Iso, Some(iso)) => name_from_iso(iso),
                (Source::Iso, None) => "Nouvelle VM".into(),
            };
            form.suggest_name(self.library.free_name(&base));
        }
    }

    /// Demande confirmation avant de fermer s'il reste des VM en marche.
    fn guard_close(&mut self, ctx: &Context) {
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing && !self.quitting && self.library.active_count() > 0 {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if !matches!(self.dialog, Some(Dialog::Pausing)) {
                self.dialog = Some(Dialog::Quit);
            }
            Self::bring_to_front(ctx);
        }
    }

    fn rail(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        for (page, icon, name) in [
            (Page::Machines, Icon::Machines, "Machines"),
            (
                Page::Components,
                Icon::Components,
                "Composants & Extensions",
            ),
            (Page::Network, Icon::Network, "Réseau"),
            (Page::Lab, Icon::Lab, "Labo réseau"),
            (Page::Storage, Icon::Storage, "Stockage"),
            (Page::Usage, Icon::Usage, "Utilisation du PC"),
        ] {
            if rail_button(
                ui,
                icon.image(27.0, Color32::WHITE),
                name,
                self.page == page,
            )
            .clicked()
            {
                if page == Page::Lab {
                    self.lab.sync();
                }
                self.page = page;
            }
        }
        // Raccourcis vers les extensions importées et épinglées.
        for (index, addon) in self.addons.list.iter_mut().enumerate() {
            // Garde la place du bouton du bas.
            if !addon.manifest.pinned || ui.available_height() < 2.0 * RAIL_BUTTON {
                continue;
            }
            let running = addon.is_running();
            let tip = if running {
                format!("{} (en marche)", addon.manifest.name)
            } else {
                format!("Lancer {}", addon.manifest.name)
            };
            if rail_button(ui, icons::addon(addon, 27.0, Color32::WHITE), &tip, running).clicked() {
                action = Some(Action::LaunchAddon(index));
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if rail_button(
                ui,
                Icon::GitHub.image(27.0, Color32::WHITE),
                "Kernos sur GitHub",
                false,
            )
            .clicked()
            {
                ui.ctx().open_url(OpenUrl::new_tab(GITHUB_URL));
            }
        });
        action
    }

    fn status_bar(&self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        // La barre est plus basse qu'un bouton ordinaire.
        ui.spacing_mut().interact_size.y = 0.0;
        ui.spacing_mut().button_padding.y = 0.0;
        ui.horizontal_centered(|ui| {
            let (color, text) = match &self.hypervisor {
                Ok(name) => (colors.running, format!("{name} actif")),
                Err(_) => (colors.danger, "Virtualisation indisponible".into()),
            };
            dot(ui, color);
            let label = ui.label(RichText::new(text).small().color(colors.muted));
            if let Err(error) = &self.hypervisor {
                label.on_hover_text(error);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (name, theme) = match ui.ctx().theme() {
                    Theme::Dark => ("Thème clair", Theme::Light),
                    Theme::Light => ("Thème sombre", Theme::Dark),
                };
                let text = RichText::new(name).small().color(colors.muted);
                if ui.add(egui::Button::new(text).frame(false)).clicked() {
                    ui.ctx().set_theme(theme);
                }
            });
        });
    }

    fn toolbar(&self, ui: &mut Ui, list_width: f32) -> Option<Action> {
        let colors = palette(ui.ctx());
        let bar = ui.max_rect();
        let index = self.selected;
        let machine = self.library.machines.get(index);
        let mut action = None;

        let split = bar.left() + list_width;
        let half = |x_range: std::ops::RangeInclusive<f32>| {
            egui::UiBuilder::new()
                .max_rect(Rect::from_x_y_ranges(x_range, bar.y_range()))
                .layout(Layout::left_to_right(Align::Center))
        };
        let left = &mut ui.new_child(half(bar.left() + 10.0..=split));
        if tool_button(left, Icon::New, colors.accent, "Nouvelle", true).clicked() {
            action = Some(Action::Show(Dialog::New(self.suggestion())));
        }
        if tool_button(left, Icon::Import, colors.accent, "Importer", true)
            .on_hover_text("Copier une VM Kernos venue d'un autre dossier ou d'un autre PC")
            .clicked()
        {
            action = Some(Action::Import);
        }
        let configure = "Configuration";
        if tool_button(
            left,
            Icon::Settings,
            colors.accent,
            configure,
            machine.is_some(),
        )
        .clicked()
        {
            action = Some(Action::Show(Dialog::Settings(index)));
        }

        ui.painter().vline(
            split,
            bar.shrink2(vec2(0.0, 12.0)).y_range(),
            egui::Stroke::new(1.0, colors.line),
        );
        let right = &mut ui.new_child(half(split + 12.0..=bar.right()));
        let status = machine.map(Machine::status);
        match status {
            Some(Status::Downloading) => {
                let cancel = "Interrompre";
                if tool_button(right, Icon::Stop, colors.danger, cancel, true).clicked() {
                    action = Some(Action::Stop(index));
                }
            }
            Some(Status::Running | Status::Installing(_)) => {
                let stop = "Forcer l'arrêt…";
                if tool_button(right, Icon::Stop, colors.danger, stop, true).clicked() {
                    action = Some(Action::Show(Dialog::Stop(index)));
                }
                let can_pause = machine.is_some_and(Machine::can_pause);
                if status == Some(Status::Running)
                    && tool_button(
                        right,
                        Icon::Pause,
                        colors.paused,
                        "Mettre en pause",
                        can_pause,
                    )
                    .on_hover_text("Figer la VM pour la reprendre plus tard au même point")
                    .on_disabled_hover_text(NO_PAUSE)
                    .clicked()
                {
                    action = Some(Action::Pause(index));
                }
                let has_screen = machine.is_some_and(|m| m.config.uefi.is_some());
                let icon = match has_screen {
                    true => Icon::Machines,
                    false => Icon::Console,
                };
                if tool_button(right, icon, colors.accent, "Afficher", true)
                    .on_hover_text("Ouvrir la fenêtre de la VM, ou la mettre devant")
                    .clicked()
                {
                    action = Some(Action::Open(index));
                }
            }
            _ => {
                let is_android = machine.is_some_and(|machine| machine.config.is_android());
                let text = match status {
                    Some(Status::Incomplete) if is_android => "Reprendre le téléchargement",
                    Some(Status::Incomplete) => "Relancer l'installation",
                    Some(Status::Paused) => "Reprendre",
                    Some(Status::Pausing) => "Mise en pause…",
                    _ => "Démarrer",
                };
                let ready = matches!(
                    status,
                    Some(Status::Off | Status::Incomplete | Status::Paused)
                );
                if tool_button(right, Icon::Start, colors.running, text, ready).clicked() {
                    action = Some(Action::Start(index));
                }
                let discard = "Abandonner la pause…";
                if status == Some(Status::Paused)
                    && tool_button(right, Icon::Stop, colors.danger, discard, true).clicked()
                {
                    action = Some(Action::Show(Dialog::DiscardPause(index)));
                }
            }
        }
        action
    }

    /// Valeurs proposées à la création, avec un nom encore libre.
    fn suggestion(&self) -> Creation {
        let name = self.library.free_name("Alpine");
        Creation {
            suggested_name: name.clone(),
            source: Source::Alpine,
            accepts_google: false,
            machine: NewMachine {
                name,
                memory_mib: 512,
                cpus: 1,
                disk_mib: 4096,
                network: Some(Link::Nat),
                iso: None,
                windows: false,
                android: None,
            },
        }
    }

    fn list(&self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        ScrollArea::vertical().show(ui, |ui| {
            for (index, machine) in self.library.machines.iter().enumerate() {
                if machine_row(ui, machine, index == self.selected).clicked() {
                    action = Some(Action::Select(index));
                }
            }
        });
        action
    }

    fn banners(&mut self, ui: &mut Ui) {
        if let Err(error) = &self.hypervisor {
            banner(ui, error);
        }
        if let Some(error) = self.error.clone()
            && banner(ui, &error)
        {
            self.error = None;
        }
    }

    fn machine_pane(&mut self, ui: &mut Ui) -> Option<Action> {
        self.banners(ui);
        let index = self.selected;
        let Some(machine) = self.library.machines.get_mut(index) else {
            welcome(ui);
            return None;
        };
        if let Some(error) = machine.error.clone()
            && banner(ui, &error)
        {
            machine.error = None;
        }
        let answer = match machine.restart_pending {
            true => machine_view::restart_prompt(ui),
            false => None,
        };
        let restart = answer.map(|eject| Action::Restart { index, eject });
        if let Some(tab) = machine_view::tab_bar(ui, self.tab) {
            self.tab = tab;
        }
        let action = match self.tab {
            Tab::Details => machine_view::overview(ui, machine, index, &self.library.networks),
            Tab::Snapshots => snapshot_view::snapshots(ui, machine, index, &mut self.snapshot_name),
            Tab::Usage => {
                usage_view::machine_usage(ui, machine);
                None
            }
            Tab::Journal => {
                machine_view::journal(ui, machine);
                None
            }
        };
        restart.or(action)
    }

    fn machines_page(&mut self, ui: &mut Ui) -> Vec<Action> {
        let colors = palette(ui.ctx());
        let list_width = (ui.available_width() * 0.35).clamp(376.0, 480.0);
        let toolbar = Panel::top("outils")
            .exact_size(48.0)
            .frame(Frame::NONE.fill(colors.background))
            .show(ui, |ui| self.toolbar(ui, list_width))
            .inner;
        let list = Panel::left("liste")
            .exact_size(list_width)
            .resizable(false)
            .frame(Frame::NONE.fill(colors.background).inner_margin(8))
            .show(ui, |ui| self.list(ui))
            .inner;
        let pane = CentralPanel::no_frame()
            .frame(
                Frame::NONE
                    .fill(colors.background)
                    .inner_margin(Margin::symmetric(11, 8)),
            )
            .show(ui, |ui| self.machine_pane(ui))
            .inner;
        [toolbar, list, pane].into_iter().flatten().collect()
    }

    fn lab_page(&mut self, ui: &mut Ui) -> Option<Action> {
        if self.error.is_some() || self.hypervisor.is_err() {
            let frame = Frame::NONE
                .fill(palette(ui.ctx()).background)
                .inner_margin(Margin::symmetric(10, 6));
            Panel::top("avis-labo")
                .frame(frame)
                .show(ui, |ui| self.banners(ui));
        }
        let (action, result) = self.lab.show(ui, self.dialog.is_some(), &self.library);
        self.error = result.err().or(self.error.take());
        action
    }

    fn other_page(&mut self, ui: &mut Ui) -> Option<Action> {
        let frame = Frame::NONE
            .fill(palette(ui.ctx()).background)
            .inner_margin(Margin::symmetric(24, 18));
        let page = CentralPanel::no_frame().frame(frame).show(ui, |ui| {
            self.banners(ui);
            match self.page {
                Page::Components => {
                    return pages::components(
                        ui,
                        &self.library,
                        &self.hypervisor,
                        &mut self.addons,
                    );
                }
                Page::Network => return network_view::network_page(ui, &self.library),
                Page::Storage => pages::storage(ui, &mut self.library),
                Page::Usage => usage_view::host_usage(ui, &self.library, &self.host),
                Page::Machines | Page::Lab => {}
            }
            None
        });
        page.inner
    }
}

impl eframe::App for App {
    /// Seule partie exécutée quand la fenêtre est réduite : les VM doivent
    /// pouvoir redémarrer, et la fermeture rester gardée.
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let count = self.library.machines.len();
        let failures = |library: &Library| {
            let failed = library.machines.iter().filter(|m| m.error.is_some());
            failed.count()
        };
        let failed = failures(&self.library);
        self.library.update(&self.repaint);
        self.lab.follow(&self.library.networks);
        if failures(&self.library) > failed {
            // La fenêtre de la VM vient de se fermer : l'explication est ici.
            Self::bring_to_front(ctx);
        }
        if self.library.machines.len() != count {
            // Importation échouée : les indices ont changé.
            self.selected = 0;
            self.dialog = None;
        }
        self.error = self.library.error.take().or(self.error.take());
        self.finish_pausing(ctx);
        self.guard_close(ctx);
        if self.library.active_count() > 0 {
            // Durée de marche, et fin du processus d'une VM.
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.finish_picking(frame);

        let colors = palette(&ctx);
        let chrome = Frame::NONE.fill(colors.chrome);
        Panel::top("titre")
            .exact_size(titlebar::HEIGHT)
            .frame(chrome)
            .show(ui, |ui| titlebar::show(ui, "Kernos"));
        Panel::bottom("etat")
            .exact_size(26.0)
            .frame(chrome.inner_margin(Margin::symmetric(12, 0)))
            .show(ui, |ui| self.status_bar(ui));
        let rail_action = Panel::left("navigation")
            .exact_size(RAIL_WIDTH)
            .resizable(false)
            .frame(chrome)
            .show(ui, |ui| self.rail(ui))
            .inner;

        let mut actions = self.show_windows(&ctx);
        actions.extend(rail_action);
        match self.page {
            Page::Machines => actions.extend(self.machines_page(ui)),
            Page::Lab => actions.extend(self.lab_page(ui)),
            _ => actions.extend(self.other_page(ui)),
        }
        if let Some(dialog) = &mut self.dialog {
            actions.extend(dialogs::show(&ctx, dialog, &mut self.library));
        }
        // Un curseur qu'on fait glisser change à chaque image : on attend la fin.
        if !ctx.input(|i| i.pointer.any_down()) {
            self.library.save_changes();
            if let Err(error) = self.lab.save_changes(&ctx) {
                self.error = Some(error);
            }
        }
        for action in actions {
            self.apply(action, &ctx, frame);
            ctx.request_repaint();
        }
    }
}

fn check_hypervisor() -> Result<&'static str, String> {
    match platform_hypervisor() {
        Ok(_) => Ok("Hyperviseur Windows"),
        Err(error) => Err(error.to_string()),
    }
}

fn rail_button(ui: &mut Ui, icon: Image<'static>, name: &str, selected: bool) -> Response {
    let colors = palette(ui.ctx());
    let size = vec2(ui.available_width(), RAIL_BUTTON);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, name));
    let fill = if selected {
        colors.selected
    } else if response.hovered() || response.has_focus() {
        colors.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    let color = if selected { colors.accent } else { colors.text };
    let color = color.gamma_multiply(if selected { 1.0 } else { 0.85 });
    let place = Rect::from_center_size(rect.center(), Vec2::splat(27.0));
    icon.tint(color).paint_at(ui, place);
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(name)
}

fn machine_row(ui: &mut Ui, machine: &Machine, selected: bool) -> Response {
    let colors = palette(ui.ctx());
    let size = vec2(ui.available_width(), 70.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        let name = machine.config.name.as_str();
        egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, name)
    });
    let fill = if selected {
        colors.selected
    } else if response.hovered() || response.has_focus() {
        colors.hover.gamma_multiply(0.6)
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    let logo = Rect::from_center_size(pos2(rect.left() + 41.0, rect.center().y), Vec2::splat(50.0));
    icons::paint_system(ui, logo, machine.config.system());

    let text = Rect::from_min_max(
        pos2(rect.left() + 88.0, rect.top() + 13.0),
        rect.max - vec2(12.0, 8.0),
    );
    let mut content = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text)
            .layout(Layout::top_down(Align::Min)),
    );
    content.spacing_mut().item_spacing.y = 1.0;
    let label = |text: RichText| egui::Label::new(text).truncate().selectable(false);
    content.add(label(
        RichText::new(&machine.config.name).font(theme::strong(16.5)),
    ));
    text_row(&mut content, |ui| {
        dot(ui, status_color(ui.ctx(), machine.status()));
        ui.add(label(RichText::new(status_text(machine))));
    });
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn welcome(ui: &mut Ui) {
    ui.add_space(ui.available_height() * 0.36);
    ui.vertical_centered(|ui| {
        ui.heading("Aucune VM pour l'instant");
        ui.label(
            RichText::new(
                "Créez-en une avec « Nouvelle » : Alpine Linux, Android ou une image ISO.",
            )
            .color(palette(ui.ctx()).muted),
        );
    });
}
