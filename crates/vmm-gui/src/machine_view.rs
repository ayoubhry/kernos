//! Volet de la VM choisie : aperçu et fiche.

use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Layout, Margin, ProgressBar, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, vec2,
};

use crate::app::Action;
use crate::icons::Icon;
use crate::library::{Machine, Networks, Share, Status, has_nvidia};
use crate::network_view::card_text;
use crate::terminal::BACKGROUND;
use crate::theme::{self, palette, primary_button};
use crate::widgets::{card, iso_text, property, size_text, strip, title_row, tool_button};

const SCREEN_RATIO: f32 = 16.0 / 9.0;
/// Place laissée sous l'aperçu pour que la fiche tienne sans défiler.
const DETAILS_HEIGHT: f32 = 398.0;
/// Hauteur d'une ligne qui n'existe pas pour toutes les VM.
const DETAILS_ROW: f32 = 23.0;
/// Bord clair autour de l'écran, dans l'aperçu.
const BEZEL: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Details,
    Snapshots,
    Usage,
    Journal,
}

/// Onglets de la VM choisie. Renvoie celui qui vient d'être choisi.
pub fn tab_bar(ui: &mut Ui, current: Tab) -> Option<Tab> {
    let colors = palette(ui.ctx());
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding.x = 10.0;
        for (tab, icon, name) in [
            (Tab::Details, Icon::Info, "Détails"),
            (Tab::Snapshots, Icon::Snapshot, "Instantanés"),
            (Tab::Usage, Icon::Usage, "Ressources"),
            (Tab::Journal, Icon::Journal, "Journal"),
        ] {
            let selected = tab == current;
            let color = if selected {
                colors.accent
            } else {
                colors.muted
            };
            let response = tool_button(ui, icon, color, name, true);
            response
                .widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, name));
            if selected {
                let rect = response.rect;
                let line = Stroke::new(2.0, colors.accent);
                ui.painter().hline(rect.x_range(), rect.bottom(), line);
            }
            if response.clicked() {
                chosen = Some(tab);
            }
        }
    });
    ui.add_space(4.0);
    chosen
}

/// Onglet « Journal » : le plus récent en bas.
pub fn journal(ui: &mut Ui, machine: &mut Machine) {
    let colors = palette(ui.ctx());
    let journal = machine.journal.clone();
    let is_empty = journal.with_lines(<[String]>::is_empty);
    ui.horizontal(|ui| {
        let text = "Ce qui est arrivé à cette VM, vu depuis Kernos.";
        ui.label(RichText::new(text).color(colors.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(!is_empty, |ui| {
                if ui.button("Ouvrir le dossier").clicked()
                    && let Err(error) = Machine::reveal(journal.path())
                {
                    machine.error = Some(error);
                }
                if ui.button("Copier").clicked() {
                    ui.ctx()
                        .copy_text(journal.with_lines(|lines| lines.join("\n")));
                }
            });
        });
    });
    if is_empty {
        ui.label("Rien pour l'instant.");
        return;
    }
    card(ui, |ui| {
        let row = ui.text_style_height(&egui::TextStyle::Monospace);
        ui.spacing_mut().item_spacing.y = 3.0;
        journal.with_lines(|lines| {
            ScrollArea::both()
                .auto_shrink(false)
                .stick_to_bottom(true)
                .show_rows(ui, row, lines.len(), |ui, rows| {
                    for line in &lines[rows] {
                        let text = RichText::new(line).monospace();
                        ui.add(egui::Label::new(text).extend());
                    }
                });
        });
    });
}

/// Plus grand écran 16:9 qui tient dans cet espace.
fn screen_size(available: Vec2) -> Vec2 {
    let width = available.x.min(available.y * SCREEN_RATIO);
    vec2(width, width / SCREEN_RATIO)
}

pub fn overview(
    ui: &mut Ui,
    machine: &mut Machine,
    index: usize,
    networks: &Networks,
) -> Option<Action> {
    let action = preview(ui, machine).then_some(Action::Open(index));
    ui.add_space(4.0);
    ScrollArea::vertical().show(ui, |ui| details(ui, machine, networks));
    action
}

/// Renvoie vrai si l'utilisateur veut ouvrir la fenêtre de la VM.
fn preview(ui: &mut Ui, machine: &Machine) -> bool {
    let colors = palette(ui.ctx());
    let status = machine.status();
    let more_cards = machine.config.cards.len().saturating_sub(1);
    let rows = usize::from(machine.config.uefi.is_some()) + more_cards;
    let details = DETAILS_HEIGHT + rows as f32 * DETAILS_ROW;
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
            match machine.download_progress() {
                Some(progress) if status == Status::Downloading => android_progress(ui, progress),
                _ => install_progress(ui, status),
            }
            machine.has_display()
                && ui
                    .interact(screen, ui.scope_id().with("ecran"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Ouvrir la fenêtre de la VM")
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
                match machine.status() {
                    Status::Paused => "En pause",
                    _ => "Écran éteint",
                },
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

fn install_progress(ui: &mut Ui, status: Status) {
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

fn android_progress(ui: &mut Ui, (done, total): (u64, u64)) {
    let fraction = done as f32 / total as f32;
    ui.label(if done < total {
        let (done, total) = (size_text(done), size_text(total));
        format!("Téléchargement d'Android : {done} sur {total}")
    } else {
        "Vérification et préparation d'Android".into()
    });
    ui.add(
        ProgressBar::new(fraction)
            .desired_height(6.0)
            .fill(palette(ui.ctx()).accent),
    );
    // Rien d'autre ne prévient que le fichier a grossi.
    ui.ctx().request_repaint_after(Duration::from_millis(500));
}

fn share_text(share: Option<&Share>) -> String {
    match share {
        Some(share) if share.read_only => format!("Lecture seule, {}", share.folder.display()),
        Some(share) => share.folder.display().to_string(),
        None => "Aucun".into(),
    }
}

fn details(ui: &mut Ui, machine: &mut Machine, networks: &Networks) {
    card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        strip(ui, Icon::Info, "Général");
        property(ui, "Nom", &machine.config.name);
        if let Some(uefi) = &machine.config.uefi {
            let system = if uefi.windows {
                "Windows, démarrage UEFI"
            } else if uefi.google.is_some() {
                "Android (Google), démarrage UEFI"
            } else if uefi.android.is_some() {
                "Android (LineageOS), démarrage UEFI"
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
        property(ui, "Processeurs", &machine.config.cpus.to_string());
        if let Some(uefi) = &machine.config.uefi {
            let mut screen = resolution_text(uefi.resolution);
            if uefi.resizable {
                screen += " au démarrage, puis la taille de la fenêtre";
            }
            property(ui, "Écran", &screen);
            if !uefi.windows {
                let acceleration = match (uefi.accelerated, uefi.nvidia && has_nvidia()) {
                    (false, _) => "Désactivée",
                    (true, false) => "Activée",
                    (true, true) => "Activée, carte NVIDIA",
                };
                let vulkan = if uefi.accelerated && uefi.vulkan {
                    ", avec Vulkan"
                } else {
                    ""
                };
                property(ui, "Accélération 3D", &format!("{acceleration}{vulkan}"));
            }
            let sound = if uefi.sound { "Activé" } else { "Désactivé" };
            property(ui, "Son", sound);
        }
        if machine.config.is_android() {
            let mouse = "Clic droit : Retour. Clic de la molette : Accueil";
            property(ui, "Souris", mouse);
        }
        // Le reste n'existe pas pour Android.
        let uefi = machine.config.uefi.as_ref();
        if let Some(uefi) = uefi.filter(|uefi| uefi.android.is_none()) {
            let clipboard = if uefi.clipboard {
                "Partagé"
            } else {
                "Séparé"
            };
            property(ui, "Presse-papiers", clipboard);
            let security = if uefi.security {
                "Puce TPM et démarrage sécurisé"
            } else {
                "Aucune"
            };
            property(ui, "Sécurité", security);
        }

        strip(ui, Icon::Storage, "Stockage");
        let disk = match machine.disk_usage() {
            Some((capacity, used)) => {
                format!("{}, {} utilisés", size_text(capacity), size_text(used))
            }
            None => "Introuvable".into(),
        };
        property(ui, "Disque", &disk);
        if let Some(size) = machine.paused_size() {
            property(ui, "Mémoire en pause", &size_text(size));
        }
        if !machine.config.is_android() {
            if machine.config.uefi.is_some() {
                property(ui, "ISO insérée", &iso_text(machine.iso()));
            }
            let share = share_text(machine.config.share.as_ref());
            property(ui, "Dossier partagé", &share);
        }

        strip(ui, Icon::Network, "Réseau");
        let cards = &machine.config.cards;
        if cards.is_empty() {
            property(ui, "Carte", "Aucune");
        }
        for (index, card) in cards.iter().enumerate() {
            let name = match cards.len() {
                1 => "Carte".into(),
                _ => format!("Carte {}", index + 1),
            };
            property(ui, &name, &card_text(card, networks));
        }
        ui.add_space(2.0);
    });
}

/// Proposé quand la VM veut redémarrer alors que son ISO est insérée. Répond s'il
/// faut l'éjecter.
pub fn restart_prompt(ui: &mut Ui) -> Option<bool> {
    let mut eject = None;
    card(ui, |ui| {
        ui.label(RichText::new("La VM demande à redémarrer").font(theme::strong(15.0)));
        ui.label(
            "Si l'installation est finie, éjectez l'ISO : la VM démarrera sur son disque. Sinon, \
             l'ISO démarrera de nouveau.",
        );
        ui.horizontal(|ui| {
            let button = primary_button(ui.ctx(), "Éjecter l'ISO et redémarrer");
            if ui.add(button).clicked() {
                eject = Some(true);
            }
            let keep = egui::Button::new("Redémarrer sur l'ISO").min_size(vec2(0.0, 36.0));
            if ui.add(keep).clicked() {
                eject = Some(false);
            }
        });
    });
    ui.add_space(4.0);
    eject
}

pub fn resolution_text((width, height): (u32, u32)) -> String {
    format!("{width} × {height}")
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
