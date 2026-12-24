//! Fenêtre principale : barre latérale, liste des VM et volet de la VM choisie.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align, CentralPanel, Color32, Context, CursorIcon, Frame, Layout, Margin, OpenUrl, Panel,
    Rect, Response, RichText, ScrollArea, Sense, Theme, Ui, Vec2, ViewportCommand, pos2, vec2,
};
use vmm_hypervisor::platform_hypervisor;

use crate::dialogs::{self, Creation, Dialog};
use crate::icons::{self, Icon};
use crate::library::{Library, Machine, NewMachine, Status, check_iso, name_from_iso};
use crate::machine_view::View;
use crate::picker::{self, Picker, Purpose};
use crate::screen::Screen;
use crate::session::Repaint;
use crate::theme::{self, palette};
use crate::widgets::{banner, dot, status_color, status_text, text_row, tool_button};
use crate::{keyboard, machine_view, pages, titlebar};

const GITHUB_URL: &str = "https://github.com/ayoubhry/kernos";
const RAIL_WIDTH: f32 = 69.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Machines,
    Components,
    Network,
    Storage,
}

/// Décision prise pendant le dessin, appliquée ensuite. Les nombres sont des
/// indices de VM.
pub enum Action {
    Select(usize),
    Open(View),
    Show(Dialog),
    Close,
    Create(NewMachine),
    /// Pour la fenêtre ouverte : création ou réglages.
    PickIso,
    SuggestName,
    Import,
    Start(usize),
    Restart {
        index: usize,
        eject: bool,
    },
    Stop(usize),
    Delete(usize),
    Quit,
}

pub struct App {
    library: Library,
    page: Page,
    selected: usize,
    view: View,
    /// Donne le clavier à la VM à la prochaine image.
    focus_view: bool,
    /// Écran qui reçoit le clavier, décidé à chaque image.
    keyboard: Option<Arc<Screen>>,
    dialog: Option<Dialog>,
    picker: Option<Picker>,
    hypervisor: Result<&'static str, String>,
    error: Option<String>,
    repaint: Repaint,
    quitting: bool,
}

impl App {
    pub fn new(ctx: &Context, root: &Path) -> Self {
        theme::install(ctx);
        let repaint = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        Self {
            library: Library::open(root),
            page: Page::Machines,
            selected: 0,
            view: View::Overview,
            focus_view: false,
            keyboard: None,
            dialog: None,
            picker: None,
            hypervisor: check_hypervisor(),
            error: None,
            repaint,
            quitting: false,
        }
    }

    fn apply(&mut self, action: Action, ctx: &Context, frame: &eframe::Frame) {
        let result = match action {
            Action::Select(index) => {
                self.selected = index;
                if self.view != View::Overview {
                    self.view = View::main(&self.library.machines[index]);
                    self.focus_view = true;
                }
                Ok(())
            }
            Action::Open(view) => {
                self.view = view;
                self.focus_view = true;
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
            Action::Delete(index) => {
                self.dialog = None;
                self.view = View::Overview;
                self.selected = self.selected.min(index.saturating_sub(1));
                self.library.delete(index)
            }
            Action::Quit => {
                self.dialog = None;
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                Ok(())
            }
        };
        self.error = result.err().or(self.error.take());
    }

    fn start(&mut self, index: usize) {
        // Vérifié à chaque fois : l'hyperviseur a pu changer d'état.
        self.hypervisor = check_hypervisor();
        self.selected = index;
        let machine = &mut self.library.machines[index];
        machine.start(&self.library.files, &self.repaint);
        self.view = match machine.status() {
            Status::Running => View::main(machine),
            _ => View::Overview,
        };
        self.focus_view = true;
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
                    self.view = View::Overview;
                }
                Err(error) => self.error = Some(error),
            },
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
            let base = match &form.machine.iso {
                Some(_) if form.from_iso && form.machine.windows => "Windows".into(),
                Some(iso) if form.from_iso => name_from_iso(iso),
                None if form.from_iso => "Nouvelle VM".into(),
                _ => "Alpine".into(),
            };
            form.suggest_name(self.library.free_name(&base));
        }
    }

    /// Demande confirmation avant de fermer s'il reste des VM en marche.
    fn guard_close(&mut self, ctx: &Context) {
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing && !self.quitting && self.library.active_count() > 0 {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Quit);
            // La question doit être visible.
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    fn rail(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (page, icon, name) in [
            (Page::Machines, Icon::Machines, "Machines"),
            (Page::Components, Icon::Components, "Composants"),
            (Page::Network, Icon::Network, "Réseau"),
            (Page::Storage, Icon::Storage, "Stockage"),
        ] {
            if rail_button(ui, icon, name, self.page == page).clicked() {
                self.page = page;
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if rail_button(ui, Icon::GitHub, "Kernos sur GitHub", false).clicked() {
                ui.ctx().open_url(OpenUrl::new_tab(GITHUB_URL));
            }
        });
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
            Some(Status::Running | Status::Installing(_)) => {
                let stop = "Forcer l'arrêt…";
                if tool_button(right, Icon::Stop, colors.danger, stop, true).clicked() {
                    action = Some(Action::Show(Dialog::Stop(index)));
                }
                let main = machine.map_or(View::Overview, View::main);
                let (icon, name) = match main {
                    View::Screen => (Icon::Machines, "Écran"),
                    _ => (Icon::Console, "Console"),
                };
                let closed = self.view != main;
                if tool_button(right, icon, colors.accent, name, closed).clicked() {
                    action = Some(Action::Open(main));
                }
            }
            _ => {
                let text = match status {
                    Some(Status::Incomplete) => "Relancer l'installation",
                    _ => "Démarrer",
                };
                let ready = matches!(status, Some(Status::Off | Status::Incomplete));
                if tool_button(right, Icon::Start, colors.running, text, ready).clicked() {
                    action = Some(Action::Start(index));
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
            from_iso: false,
            machine: NewMachine {
                name,
                memory_mib: 512,
                disk_mib: 4096,
                network: true,
                iso: None,
                windows: false,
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
            true => machine_view::restart_prompt(ui, index),
            false => None,
        };
        let take_focus = std::mem::take(&mut self.focus_view);
        let action = match self.view.available(machine) {
            View::Overview => machine_view::overview(ui, machine),
            View::Console => machine_view::console(ui, machine, take_focus),
            View::Screen => {
                let (action, keyboard) = machine_view::screen(ui, machine, take_focus);
                self.keyboard = keyboard;
                action
            }
        };
        answer.or(action)
    }

    fn machines_page(&mut self, ui: &mut Ui) -> Vec<Action> {
        let colors = palette(ui.ctx());
        let list_width = (ui.available_width() * 0.35).clamp(376.0, 480.0);
        let toolbar = Panel::top("outils")
            .exact_size(48.0)
            .frame(Frame::NONE.fill(colors.background))
            .show(ui, |ui| self.toolbar(ui, list_width))
            .inner;
        let selected = self.library.machines.get(self.selected);
        // L'écran d'une VM a besoin de toute la largeur.
        let wide = selected.is_some_and(|m| self.view.available(m) == View::Screen);
        let list = if wide {
            None
        } else {
            Panel::left("liste")
                .exact_size(list_width)
                .resizable(false)
                .frame(Frame::NONE.fill(colors.background).inner_margin(8))
                .show(ui, |ui| self.list(ui))
                .inner
        };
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

    fn other_page(&mut self, ui: &mut Ui) {
        let frame = Frame::NONE
            .fill(palette(ui.ctx()).background)
            .inner_margin(Margin::symmetric(24, 18));
        CentralPanel::no_frame().frame(frame).show(ui, |ui| {
            self.banners(ui);
            match self.page {
                Page::Components => pages::components(ui, &self.library, &self.hypervisor),
                Page::Network => pages::network(ui, &mut self.library),
                Page::Storage => pages::storage(ui, &mut self.library),
                Page::Machines => {}
            }
        });
    }
}

impl eframe::App for App {
    /// Seule partie exécutée quand la fenêtre est réduite : les VM doivent
    /// pouvoir redémarrer, et la fermeture rester gardée.
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let count = self.library.machines.len();
        self.library.update(&self.repaint);
        if self.library.machines.len() != count {
            // Importation échouée : les indices ont changé.
            self.selected = 0;
            self.view = View::Overview;
            self.dialog = None;
        }
        self.error = self.library.error.take().or(self.error.take());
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
            .show(ui, titlebar::show);
        Panel::bottom("etat")
            .exact_size(26.0)
            .frame(chrome.inner_margin(Margin::symmetric(12, 0)))
            .show(ui, |ui| self.status_bar(ui));
        Panel::left("navigation")
            .exact_size(RAIL_WIDTH)
            .resizable(false)
            .frame(chrome)
            .show(ui, |ui| self.rail(ui));

        self.keyboard = None;
        let mut actions = Vec::new();
        if self.page == Page::Machines {
            actions = self.machines_page(ui);
        } else {
            self.other_page(ui);
        }
        if let Some(dialog) = &mut self.dialog {
            actions.extend(dialogs::show(&ctx, dialog, &mut self.library));
        }
        let focused = ctx.input(|i| i.focused) && self.dialog.is_none();
        keyboard::capture(self.keyboard.take().filter(|_| focused));
        // Un curseur qu'on fait glisser change à chaque image : on attend la fin.
        if !ctx.input(|i| i.pointer.any_down()) {
            self.library.save_changes();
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

fn rail_button(ui: &mut Ui, icon: Icon, name: &str, selected: bool) -> Response {
    let colors = palette(ui.ctx());
    let size = vec2(ui.available_width(), 54.0);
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
    icon.paint(
        ui,
        rect,
        27.0,
        color.gamma_multiply(if selected { 1.0 } else { 0.85 }),
    );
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
    icons::system(machine.config.uefi.is_some()).paint_at(ui, logo);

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
            RichText::new("Créez-en une avec « Nouvelle » : Alpine Linux, ou une image ISO.")
                .color(palette(ui.ctx()).muted),
        );
    });
}
