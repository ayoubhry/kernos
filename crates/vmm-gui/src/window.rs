//! Fenêtre d'une VM : son écran, ou sa console. Elle se redessine sans attendre
//! la fenêtre principale, qui lui transmet l'état de la VM et exécute ses
//! demandes.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, CentralPanel, Context, Frame, Id, Label, Layout, Margin, Modal, Panel, RichText,
    Sense, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, vec2,
};

use vmm_cli::usb::{self, HostDisk};

use crate::screen::Screen;
use crate::session::{Arrivals, Keys, SharedTerminal, Uploads, Usb};
use crate::theme::{self, danger_button, palette, primary_button};
use crate::widgets::size_text;
use crate::{keyboard, machine_view, picker, titlebar};

/// Barre de boutons et marges, autour de l'image.
const SURROUNDINGS: Vec2 = vec2(16.0, titlebar::HEIGHT + 60.0);
const CONSOLE_SIZE: Vec2 = vec2(900.0, 600.0);
const MIN_SIZE: Vec2 = vec2(640.0, 420.0);

/// Pourquoi le bouton de pause est grisé.
pub const NO_PAUSE: &str = "Une VM avec l'accélération 3D ne peut pas se mettre en pause.";
const PAUSING: &str = "Mise en pause : la mémoire de la VM s'écrit sur le disque…";
const TAKING_SNAPSHOT: &str = "Instantané en cours : la VM reprendra dans un instant…";

/// Ce que la fenêtre montre, renouvelé par la fenêtre principale.
#[derive(Clone, Default)]
pub struct Shown {
    pub name: String,
    pub running: bool,
    pub pausing: bool,
    /// Cette pause ne dure que le temps d'un instantané.
    pub taking_snapshot: bool,
    /// Proposer Ctrl+Alt+Suppr.
    pub is_windows: bool,
    pub restart_pending: bool,
    /// Faux pour une VM en 3D.
    pub can_pause: bool,
    pub resolution: Option<(u32, u32)>,
    pub screen: Option<Arc<Screen>>,
    pub terminal: Option<SharedTerminal>,
    /// Présent si la VM accepte une saisie.
    pub keys: Option<Keys>,
    /// Présent si elle accepte des fichiers.
    pub uploads: Option<Uploads>,
    /// Présent tant qu'elle peut en déposer ici.
    pub arrivals: Option<Arrivals>,
    /// Présent si elle accepte des clés USB.
    pub usb: Option<Usb>,
}

/// Clés USB du PC, cherchées par un thread : un disque en veille peut se faire attendre.
#[derive(Default)]
struct Sticks {
    disks: Vec<HostDisk>,
    search: Option<JoinHandle<Vec<HostDisk>>>,
    searched: Option<Instant>,
}

impl Sticks {
    const INTERVAL: Duration = Duration::from_secs(1);

    /// À appeler tant que la liste est à l'écran.
    fn refresh(&mut self, ctx: &Context) {
        if self.search.as_ref().is_some_and(JoinHandle::is_finished) {
            let search = self.search.take().and_then(|search| search.join().ok());
            self.disks = search.unwrap_or_default();
            self.searched = Some(Instant::now());
        }
        let is_old = self
            .searched
            .is_none_or(|at| at.elapsed() >= Self::INTERVAL);
        if self.search.is_none() && is_old {
            self.search = Some(std::thread::spawn(usb::disks));
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

/// Demande faite dans la fenêtre, exécutée par la fenêtre principale.
pub enum Request {
    Close,
    Pause,
    Stop,
    Restart { eject: bool },
}

#[derive(Default)]
struct State {
    shown: Shown,
    /// Montre le port série d'une VM qui a un écran.
    serial: bool,
    /// Donner le clavier à la VM, dès que la fenêtre l'a.
    take_focus: bool,
    has_titlebar: bool,
    confirm_close: bool,
    /// Choix de fichiers à envoyer, en cours.
    picker: Option<JoinHandle<()>>,
    sticks: Sticks,
    /// La fenêtre peut se redessiner une dernière fois : elle ne doit pas
    /// reprendre le clavier.
    closed: bool,
    requests: Vec<Request>,
}

pub struct Window {
    id: ViewportId,
    /// Taille à l'ouverture ; l'utilisateur la change ensuite librement.
    size: Option<Vec2>,
    state: Arc<Mutex<State>>,
}

impl Window {
    pub fn new(id: ViewportId) -> Self {
        let state = State {
            take_focus: true,
            ..State::default()
        };
        Self {
            id,
            size: None,
            state: Arc::new(Mutex::new(state)),
        }
    }

    /// Garde la fenêtre ouverte jusqu'au prochain appel, et renvoie ce que
    /// l'utilisateur y a demandé.
    pub fn show(&mut self, ctx: &Context, shown: Shown) -> Vec<Request> {
        let size = *self.size.get_or_insert_with(|| match shown.resolution {
            // L'image à sa vraie taille.
            Some((width, height)) => {
                vec2(width as f32, height as f32) / ctx.pixels_per_point() + SURROUNDINGS
            }
            None => CONSOLE_SIZE,
        });
        let builder = ViewportBuilder::default()
            .with_title(format!("{} - Kernos", shown.name))
            .with_inner_size(size)
            .with_min_inner_size(MIN_SIZE)
            .with_clamp_size_to_monitor_size(true);
        let requests = {
            let mut state = self.state.lock().unwrap();
            state.shown = shown;
            std::mem::take(&mut state.requests)
        };
        let state = self.state.clone();
        ctx.show_viewport_deferred(self.id, builder, move |ui, _| {
            let state = &mut *state.lock().unwrap();
            content(ui, state);
            if !state.requests.is_empty() {
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
        });
        requests
    }

    /// Met la fenêtre devant les autres.
    pub fn bring_to_front(&self, ctx: &Context) {
        self.state.lock().unwrap().take_focus = true;
        ctx.send_viewport_cmd_to(self.id, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(self.id, ViewportCommand::Focus);
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        if let Some(screen) = &state.shown.screen {
            keyboard::release(screen);
        }
    }
}

fn content(ui: &mut Ui, state: &mut State) {
    if !state.has_titlebar {
        titlebar::install_on_new_windows();
        state.has_titlebar = true;
    }
    if ui.input(|i| i.viewport().close_requested()) {
        if state.shown.running {
            state.confirm_close = true;
        } else {
            state.requests.push(Request::Close);
        }
    }
    state.confirm_close &= state.shown.running;

    let (is_dropping, files) = ui.input(|i| {
        let files = i
            .raw
            .dropped_files
            .iter()
            .map(|file| file.path().to_owned());
        (!i.raw.hovered_files.is_empty(), files.collect::<Vec<_>>())
    });
    if let Some(uploads) = &state.shown.uploads {
        uploads.send(&files);
    }

    let colors = palette(ui.ctx());
    let name = state.shown.name.clone();
    Panel::top("titre")
        .exact_size(titlebar::HEIGHT)
        .frame(Frame::NONE.fill(colors.chrome))
        .show(ui, |ui| titlebar::show(ui, &name));
    let frame = Frame::NONE
        .fill(colors.background)
        .inner_margin(Margin::same(8));
    CentralPanel::no_frame().frame(frame).show(ui, |ui| {
        if state.shown.restart_pending
            && let Some(eject) = machine_view::restart_prompt(ui)
        {
            state.requests.push(Request::Restart { eject });
        }
        match state.shown.screen.clone() {
            Some(screen) if !state.serial => show_screen(ui, state, &screen),
            _ => show_console(ui, state),
        }
    });
    if is_dropping {
        drop_target(ui.ctx(), state.shown.uploads.is_some());
    }
    if state.confirm_close {
        confirm_close(ui.ctx(), state);
    }
}

/// Dit ce que deviendront les fichiers tenus au-dessus de la fenêtre.
fn drop_target(ctx: &Context, is_accepted: bool) {
    let text = if is_accepted {
        "Lâchez pour copier dans les téléchargements de la VM"
    } else {
        "Cette VM n'accepte pas de fichiers"
    };
    let layer = egui::LayerId::new(egui::Order::Foreground, Id::unique("depot"));
    let (painter, area) = (ctx.layer_painter(layer), ctx.content_rect());
    painter.rect_filled(area, 0.0, egui::Color32::from_black_alpha(190));
    let (center, white) = (area.center(), egui::Color32::WHITE);
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        text,
        theme::strong(20.0),
        white,
    );
}

fn upload_button(ui: &mut Ui, state: &mut State) {
    let Some(uploads) = &state.shown.uploads else {
        return;
    };
    let is_open = state
        .picker
        .as_ref()
        .is_some_and(|picker| !picker.is_finished());
    let response = ui.add_enabled(!is_open, egui::Button::new("Envoyer un fichier"));
    let help = "Vous pouvez aussi glisser des fichiers sur cette fenêtre.";
    if response.on_hover_text(help).clicked() {
        state.picker = Some(picker::upload(uploads.clone()));
    }
}

/// Liste des clés USB du PC, chacune avec son bouton.
fn usb_button(ui: &mut Ui, state: &mut State) {
    let Some(link) = &state.shown.usb else {
        return;
    };
    let sticks = &mut state.sticks;
    let behavior = egui::PopupCloseBehavior::CloseOnClickOutside;
    let config = egui::containers::menu::MenuConfig::default().close_behavior(behavior);
    egui::containers::menu::MenuButton::new("Clé USB")
        .config(config)
        .ui(ui, |ui| {
            sticks.refresh(ui.ctx());
            ui.set_width(360.0);
            if sticks.disks.is_empty() {
                let text = match sticks.searched {
                    None => "Recherche…",
                    Some(_) => "Aucune clé ni aucun disque USB n'est branché à ce PC.",
                };
                ui.label(text);
            }
            for disk in &sticks.disks {
                let letters = disk.letters.iter().map(|letter| format!("{letter}:"));
                let letters = letters.collect::<Vec<_>>().join(" ");
                let size = match disk.size {
                    0 => "vide".into(),
                    size => size_text(size),
                };
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if link.has(disk) {
                            if ui.button("Retirer").clicked() {
                                link.unplug(disk);
                                ui.close();
                            }
                        } else {
                            let button = egui::Button::new("Brancher");
                            let response = ui.add_enabled(disk.size > 0, button);
                            if response
                                .on_disabled_hover_text("Aucune carte insérée")
                                .clicked()
                            {
                                link.plug(disk);
                                ui.close();
                            }
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let text = format!("{} {letters} ({size})", disk.name);
                            ui.add(Label::new(text).truncate());
                        });
                    });
                });
            }
            ui.add_space(4.0);
            let help = "Windows demandera votre accord, puis la clé quittera ce PC pour la VM. \
                        Éjectez-la dans la VM avant de la retirer. Les autres appareils USB \
                        (imprimante, webcam…) ne peuvent pas être prêtés.";
            ui.label(RichText::new(help).small().color(palette(ui.ctx()).muted));
        });
}

/// Nouvelles d'un fichier ou d'une clé USB, à montrer à la place de l'aide.
fn news(ui: &Ui, state: &State) -> Option<String> {
    let uploads = state.shown.uploads.as_ref().and_then(Uploads::news);
    let usb = state.shown.usb.as_ref().and_then(Usb::news);
    let arrivals = state.shown.arrivals.as_ref().and_then(Arrivals::news);
    let (text, left) = usb.or(uploads).or(arrivals)?;
    if let Some(left) = left {
        ui.ctx().request_repaint_after(left);
    }
    Some(text)
}

/// `egui` oublie une demande faite avant que la fenêtre ait le clavier.
fn take_focus(ui: &Ui, state: &mut State) -> bool {
    ui.input(|i| i.focused) && std::mem::take(&mut state.take_focus)
}

/// Explication à gauche, boutons à droite.
fn toolbar(ui: &mut Ui, help: &str, buttons: impl FnOnce(&mut Ui)) {
    let help = RichText::new(help).small().color(palette(ui.ctx()).muted);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            buttons(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(help).truncate());
            });
        });
    });
}

fn pause_button(ui: &mut Ui, state: &mut State) {
    if !state.shown.running {
        return;
    }
    let button = egui::Button::new("Mettre en pause");
    let response = ui.add_enabled(state.shown.can_pause, button);
    if response.on_disabled_hover_text(NO_PAUSE).clicked() {
        state.requests.push(Request::Pause);
    }
}

fn show_screen(ui: &mut Ui, state: &mut State, screen: &Arc<Screen>) {
    let running = state.shown.running;
    let id = ui.scope_id().with("ecran");
    let news = news(ui, state);
    let help = match (running, ui.memory(|m| m.has_focus(id))) {
        _ if state.shown.taking_snapshot => TAKING_SNAPSHOT,
        _ if state.shown.pausing => PAUSING,
        _ if let Some(news) = &news => news,
        (false, _) => "Dernière image de la VM.",
        (true, true) => "La VM a le clavier. Cliquez hors de son écran pour le reprendre.",
        (true, false) => "Cliquez dans l'écran pour donner le clavier à la VM.",
    };
    toolbar(ui, help, |ui| {
        pause_button(ui, state);
        usb_button(ui, state);
        upload_button(ui, state);
        if ui.button("Console série").clicked() {
            state.serial = true;
            state.take_focus = true;
        }
        if running && state.shown.is_windows && ui.button("Ctrl+Alt+Suppr").clicked() {
            screen.ctrl_alt_delete();
            state.take_focus = true;
        }
    });
    let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    if running {
        screen.follow(ui, area);
    }
    let image = screen.paint(ui, area, 4.0);
    let mut captured = false;
    if running && !state.serial && !state.confirm_close {
        let response = ui.interact(image, id, Sense::click_and_drag());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Écran de la VM"));
        // Une tape de pavé tactile peut commencer et finir dans la même image.
        let clicked = response.is_pointer_button_down_on() || response.clicked();
        if take_focus(ui, state) || clicked {
            response.request_focus();
        }
        screen.interact(ui, &response, image);
        captured = !state.closed && response.has_focus() && ui.input(|i| i.focused);
    }
    if captured {
        keyboard::capture(Some(screen.clone()));
    } else {
        keyboard::release(screen);
    }
}

fn show_console(ui: &mut Ui, state: &mut State) {
    if let Some(screen) = &state.shown.screen {
        keyboard::release(screen);
    }
    let Some(terminal) = state.shown.terminal.clone() else {
        return;
    };
    let mut terminal = terminal.lock().unwrap();
    let has_screen = state.shown.screen.is_some();
    let editable = state.shown.keys.is_some() && !state.confirm_close;
    let news = news(ui, state);
    let help = match (state.shown.keys.is_some(), has_screen) {
        _ if state.shown.taking_snapshot => TAKING_SNAPSHOT,
        _ if state.shown.pausing => PAUSING,
        _ if let Some(news) = &news => news,
        (true, true) => "Port série de la VM : beaucoup de systèmes n'y affichent rien.",
        (true, false) => {
            "« poweroff » éteint la VM. Ctrl+V colle, la molette remonte l'historique."
        }
        (false, _) => "Affichage seul : la VM n'attend pas de saisie.",
    };
    toolbar(ui, help, |ui| {
        pause_button(ui, state);
        usb_button(ui, state);
        if ui.button("Copier le texte").clicked() {
            ui.ctx().copy_text(terminal.text());
            state.take_focus = true;
        }
        if has_screen && ui.button("Écran").clicked() {
            state.serial = false;
            state.take_focus = true;
        }
    });
    // Après un clic sur « Écran », le clavier est pour l'écran.
    let leaving = has_screen && !state.serial;
    let take_focus = editable && !leaving && take_focus(ui, state);
    let input = terminal.show(ui, editable, take_focus);
    drop(terminal);
    if let Some(keys) = state.shown.keys.as_ref().filter(|_| !input.is_empty()) {
        keys.send(&input);
    }
}

fn confirm_close(ctx: &Context, state: &mut State) {
    let frame = Frame::window(&ctx.global_style()).inner_margin(24);
    let response = Modal::new(Id::unique("fermeture"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(520.0);
            let title = format!("« {} » est en marche", state.shown.name);
            ui.label(RichText::new(title).font(theme::strong(18.0)));
            let can_pause = state.shown.can_pause;
            let pause = if can_pause {
                "En pause, la VM garde ses programmes ouverts et reprendra au même point. Vous \
                 pouvez aussi la laisser"
            } else {
                "Avec l'accélération 3D, la VM ne peut pas se mettre en pause. Vous pouvez la \
                 laisser"
            };
            ui.label(format!(
                "{pause} tourner sans fenêtre : « Afficher », dans la fenêtre principale, la \
                 rouvrira. Forcer l'arrêt fait perdre le travail non enregistré dans la VM."
            ));
            ui.add_space(16.0);
            let size = vec2(ui.available_width(), 36.0);
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                let button = |text| egui::Button::new(text).min_size(vec2(0.0, 36.0));
                let pause = primary_button(ui.ctx(), "Mettre en pause");
                if can_pause && ui.add(pause).clicked() {
                    state.requests.push(Request::Pause);
                    state.confirm_close = false;
                }
                if ui.add(danger_button(ui.ctx(), "Forcer l'arrêt")).clicked() {
                    state.requests.push(Request::Stop);
                    state.confirm_close = false;
                }
                if ui.add(button("Laisser tourner")).clicked() {
                    state.requests.push(Request::Close);
                    state.confirm_close = false;
                }
                if ui.add(button("Annuler")).clicked() {
                    state.confirm_close = false;
                }
            });
        });
    if response.should_close() {
        state.confirm_close = false;
    }
    state.take_focus |= !state.confirm_close;
}
