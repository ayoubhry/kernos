//! Volet de la VM choisie : aperçu et fiche, ou écran ou console en grand.

use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Layout, Margin, Panel, ProgressBar,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, vec2,
};

use crate::app::Action;
use crate::icons::Icon;
use crate::library::{Machine, Status};
use crate::screen::Screen;
use crate::terminal::BACKGROUND;
use crate::theme::{self, palette, primary_button};
use crate::widgets::{card, iso_text, property, size_text, strip, text_row, title_row};

const SCREEN_RATIO: f32 = 16.0 / 9.0;
/// Place laissée sous l'aperçu pour que la fiche tienne sans défiler.
const DETAILS_HEIGHT: f32 = 400.0;
/// Celle d'une VM créée depuis une ISO a une ligne de plus.
const UEFI_DETAILS_HEIGHT: f32 = 423.0;
/// Bord clair autour de l'écran, dans l'aperçu.
const BEZEL: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Overview,
    Screen,
    /// Port série.
    Console,
}

impl View {
    /// Vue où l'on se sert de cette VM.
    pub fn main(machine: &Machine) -> Self {
        match machine.config.uefi {
            Some(_) => Self::Screen,
            None => Self::Console,
        }
    }

    /// Cette vue, ou l'aperçu si la VM n'a rien à y montrer.
    pub fn available(self, machine: &Machine) -> Self {
        let shown = match self {
            Self::Overview => true,
            Self::Screen => machine.screen.is_some(),
            Self::Console => machine.terminal.is_some(),
        };
        if shown { self } else { Self::Overview }
    }
}

/// Plus grand écran 16:9 qui tient dans cet espace.
fn screen_size(available: Vec2) -> Vec2 {
    let width = available.x.min(available.y * SCREEN_RATIO);
    vec2(width, width / SCREEN_RATIO)
}

pub fn overview(ui: &mut Ui, machine: &mut Machine) -> Option<Action> {
    let mut action = None;
    if preview(ui, machine) {
        action = Some(Action::Open(View::main(machine)));
    }
    ui.add_space(4.0);
    ScrollArea::vertical().show(ui, |ui| details(ui, machine));
    action
}

/// Renvoie vrai si l'utilisateur veut ouvrir l'écran ou la console.
fn preview(ui: &mut Ui, machine: &Machine) -> bool {
    let colors = palette(ui.ctx());
    let status = machine.status();
    let main = View::main(machine);
    let details = match main {
        View::Screen => UEFI_DETAILS_HEIGHT,
        _ => DETAILS_HEIGHT,
    };
    let height = (ui.available_height() - details).clamp(170.0, 520.0);
    Frame::NONE
        .fill(colors.card)
        .corner_radius(9)
        .inner_margin(Margin::symmetric(9, 8))
        .show(ui, |ui| {
            title_row(ui, Icon::Machines, colors.text, "Aperçu");
            let space = vec2(ui.available_width(), height);
            let (area, _) = ui.allocate_exact_size(space, Sense::hover());
            let size = screen_size(area.size() - Vec2::splat(2.0 * BEZEL));
            let screen = Rect::from_center_size(area.center(), size);
            let frame = screen.expand(BEZEL);
            ui.painter().rect(
                frame,
                9.0,
                colors.background,
                Stroke::new(1.0, colors.line),
                StrokeKind::Inside,
            );
            paint_screen(ui, machine, screen);
            install_progress(ui, machine, status);
            main.available(machine) != View::Overview
                && ui
                    .interact(screen, ui.scope_id().with("ecran"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(match main {
                        View::Screen => "Ouvrir l'écran",
                        _ => "Ouvrir la console",
                    })
                    .clicked()
        })
        .inner
}

fn paint_screen(ui: &Ui, machine: &Machine, screen: Rect) {
    match (&machine.screen, &machine.terminal) {
        (Some(display), _) => {
            display.paint(ui, screen, 8.0);
        }
        (None, Some(terminal)) => terminal.lock().unwrap().preview(ui, screen),
        (None, None) => {
            ui.painter().rect_filled(screen, 8.0, BACKGROUND);
            ui.painter().text(
                screen.center(),
                Align2::CENTER_CENTER,
                "Écran éteint",
                FontId::proportional(17.0),
                Color32::from_rgb(0xD8, 0xDC, 0xE4),
            );
            return;
        }
    }
    if !machine.is_active() {
        // Dernière image d'une VM éteinte.
        let veil = BACKGROUND.gamma_multiply(0.6);
        ui.painter().rect_filled(screen, 8.0, veil);
    }
}

fn install_progress(ui: &mut Ui, machine: &Machine, status: Status) {
    if status == Status::Downloading && machine.config.uefi.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Téléchargement du firmware UEFI (4 Mio)");
        });
        return;
    }
    let (step, name) = match status {
        Status::Downloading => (0, "Téléchargement d'Alpine Linux (68 Mio)"),
        Status::Installing(step) => (step + 1, Machine::install_step_name(step)),
        _ => return,
    };
    let total = Machine::install_step_count() + 1;
    ui.label(format!("{name} — étape {} sur {total}", step + 1));
    ui.add(
        ProgressBar::new((step as f32 + 0.5) / total as f32)
            .desired_height(6.0)
            .fill(palette(ui.ctx()).accent),
    );
}

fn details(ui: &mut Ui, machine: &mut Machine) {
    let colors = palette(ui.ctx());
    card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        text_row(ui, |ui| {
            ui.add_space(8.0);
            title_row(ui, Icon::Info, colors.accent, "Détails");
        });
        ui.add_space(2.0);

        strip(ui, Icon::Info, "Général");
        property(ui, "Nom", &machine.config.name);
        if let Some(uefi) = &machine.config.uefi {
            let system = if uefi.windows {
                "Windows, démarrage UEFI"
            } else {
                "Depuis une image ISO, démarrage UEFI"
            };
            property(ui, "Système", system);
        } else {
            property(ui, "Système", "Alpine Linux 64 bits");
            property(ui, "Connexion", "« root », sans mot de passe");
        }

        strip(ui, Icon::Settings, "Système");
        let memory = size_text(machine.config.memory_mib << 20);
        property(ui, "Mémoire vive", &memory);
        property(ui, "Processeurs", "1");
        if let Some(uefi) = &machine.config.uefi {
            property(ui, "Écran", &resolution_text(uefi.resolution));
        }

        strip(ui, Icon::Storage, "Stockage");
        let disk = match machine.disk_usage() {
            Some((capacity, used)) => {
                format!("{}, {} utilisés", size_text(capacity), size_text(used))
            }
            None => "Introuvable".into(),
        };
        property(ui, "Disque", &disk);
        if machine.config.uefi.is_some() {
            property(ui, "ISO insérée", &iso_text(machine.iso()));
        }

        strip(ui, Icon::Network, "Réseau");
        let network = if machine.config.network {
            "NAT"
        } else {
            "Aucun"
        };
        property(ui, "Mode réseau", network);
        ui.add_space(2.0);
    });
}

/// Proposé quand la VM veut redémarrer alors que son ISO est insérée.
pub fn restart_prompt(ui: &mut Ui, index: usize) -> Option<Action> {
    let mut action = None;
    card(ui, |ui| {
        ui.label(RichText::new("La VM demande à redémarrer").font(theme::strong(15.0)));
        ui.label(
            "Si l'installation est finie, éjectez l'ISO : la VM démarrera sur son disque. Sinon, \
             l'ISO démarrera de nouveau.",
        );
        ui.horizontal(|ui| {
            let eject = primary_button(ui.ctx(), "Éjecter l'ISO et redémarrer");
            if ui.add(eject).clicked() {
                action = Some(Action::Restart { index, eject: true });
            }
            let keep = egui::Button::new("Redémarrer sur l'ISO").min_size(vec2(0.0, 36.0));
            if ui.add(keep).clicked() {
                action = Some(Action::Restart {
                    index,
                    eject: false,
                });
            }
        });
    });
    ui.add_space(4.0);
    action
}

/// Écran en grand. Renvoie aussi l'écran qui doit recevoir le clavier.
pub fn screen(
    ui: &mut Ui,
    machine: &Machine,
    take_focus: bool,
) -> (Option<Action>, Option<Arc<Screen>>) {
    let colors = palette(ui.ctx());
    let Some(screen) = &machine.screen else {
        return (Some(Action::Open(View::Overview)), None);
    };
    let running = machine.status() == Status::Running;
    let id = ui.scope_id().with("ecran");
    let focused = running && ui.memory(|m| m.has_focus(id));
    let windows = machine
        .config
        .uefi
        .as_ref()
        .is_some_and(|uefi| uefi.windows);
    let mut take_focus = take_focus;
    let mut action = None;
    ui.horizontal(|ui| {
        ui.add(Icon::Machines.image(18.0, colors.text));
        ui.label(RichText::new(&machine.config.name).font(theme::strong(14.5)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Revenir à l'aperçu").clicked() {
                action = Some(Action::Open(View::Overview));
            }
            if ui.button("Console série").clicked() {
                action = Some(Action::Open(View::Console));
            }
            if running && windows && ui.button("Ctrl+Alt+Suppr").clicked() {
                screen.ctrl_alt_delete();
                take_focus = true;
            }
            let help = match (running, focused) {
                (false, _) => "Dernière image de la VM.",
                (true, true) => "La VM a le clavier. Cliquez hors de son écran pour le reprendre.",
                (true, false) => "Cliquez dans l'écran pour donner le clavier à la VM.",
            };
            let help = RichText::new(help).small().color(colors.muted);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(12.0);
                ui.add(egui::Label::new(help).truncate());
            });
        });
    });
    let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let image = screen.paint(ui, area, 4.0);
    if !running {
        return (action, None);
    }
    let response = ui.interact(image, id, Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Écran de la VM"));
    // Une tape de pavé tactile peut commencer et finir dans la même image.
    if take_focus || response.is_pointer_button_down_on() || response.clicked() {
        response.request_focus();
    }
    screen.interact(ui, &response, image);
    (action, response.has_focus().then(|| screen.clone()))
}

pub fn resolution_text((width, height): (u32, u32)) -> String {
    format!("{width} × {height}")
}

/// Console en grand, à la place de l'aperçu et de la fiche.
pub fn console(ui: &mut Ui, machine: &Machine, take_focus: bool) -> Option<Action> {
    let colors = palette(ui.ctx());
    let mut action = None;
    ui.horizontal(|ui| {
        title_row(ui, Icon::Console, colors.text, "Console");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Revenir à l'aperçu").clicked() {
                action = Some(Action::Open(View::Overview));
            }
            if machine.screen.is_some() && ui.button("Écran").clicked() {
                action = Some(Action::Open(View::Screen));
            }
        });
    });
    let Some(terminal) = &machine.terminal else {
        return Some(Action::Open(View::Overview));
    };
    let running = machine.status() == Status::Running;
    let mut terminal = terminal.lock().unwrap();
    Panel::bottom("aide_console")
        .frame(Frame::NONE)
        .show_separator_line(false)
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Copier l'écran").clicked() {
                        ui.ctx().copy_text(terminal.text());
                    }
                    let help = if running && machine.screen.is_some() {
                        "Port série de la VM : beaucoup de systèmes n'y affichent rien."
                    } else if running {
                        "« poweroff » éteint la VM. Ctrl+V colle, la molette remonte l'historique."
                    } else {
                        "Dernier affichage de la VM."
                    };
                    let help = RichText::new(help).small().color(colors.muted);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(help).truncate());
                    });
                });
            });
        });
    let input = terminal.show(ui, running, take_focus);
    drop(terminal);
    if !input.is_empty() {
        machine.send(&input);
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_always_16_by_9() {
        for available in [vec2(950.0, 210.0), vec2(300.0, 900.0), vec2(1600.0, 900.0)] {
            let size = screen_size(available);
            assert!((size.x / size.y - 16.0 / 9.0).abs() < 1e-3);
            assert!(size.x <= available.x + 0.01 && size.y <= available.y + 0.01);
        }
    }
}
