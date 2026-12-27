//! Éléments d'interface partagés, et mise en forme des valeurs.

use std::ops::RangeInclusive;
use std::path::Path;
use std::time::Duration;

use eframe::egui::{
    self, Align, Color32, Context, CursorIcon, Frame, Label, Layout, Margin, Response, RichText,
    Sense, Slider, Ui, vec2,
};

use vmm_core::MAX_CPUS;

use crate::icons::Icon;
use crate::library::{Machine, Status};
use crate::theme::{self, palette};

const MEMORY_RANGE: RangeInclusive<u64> = 256..=8192;

pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, color);
}

pub fn status_color(ctx: &Context, status: Status) -> Color32 {
    let colors = palette(ctx);
    match status {
        Status::Off => colors.muted.gamma_multiply(0.7),
        Status::Incomplete => colors.danger,
        Status::Importing | Status::Downloading | Status::Installing(_) | Status::Tidying => {
            colors.accent
        }
        Status::Pausing | Status::Paused => colors.paused,
        Status::Running => colors.running,
    }
}

pub fn status_text(machine: &Machine) -> String {
    match machine.status() {
        Status::Off => "Éteinte".into(),
        Status::Incomplete => "Installation incomplète".into(),
        Status::Importing => "Importation…".into(),
        Status::Downloading => "Téléchargement…".into(),
        Status::Installing(_) => "Installation…".into(),
        Status::Tidying => "Rangement du disque…".into(),
        Status::Pausing => "Mise en pause…".into(),
        Status::Paused => "En pause".into(),
        Status::Running => {
            let uptime = machine.uptime().unwrap_or_default();
            format!("En marche depuis {}", duration_text(uptime))
        }
    }
}

pub fn duration_text(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) => format!("{seconds} s"),
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes:02}"),
    }
}

/// Taille lisible, à partir d'un nombre d'octets.
pub fn size_text(bytes: u64) -> String {
    let mib = bytes as f64 / f64::from(1 << 20);
    if mib < 1024.0 {
        format!("{mib:.0} Mio")
    } else {
        let gib = format!("{:.1}", mib / 1024.0).replace('.', ",");
        format!("{} Gio", gib.trim_end_matches(",0"))
    }
}

/// Fichier ou dossier choisi ; renvoie vrai si l'utilisateur veut en changer.
pub fn pick_row(ui: &mut Ui, choice: &str, others: impl FnOnce(&mut Ui)) -> bool {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let choose = ui.button("Choisir…").clicked();
            others(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(choice).truncate());
            });
            choose
        })
        .inner
    })
    .inner
}

/// Nom de fichier d'une ISO.
pub fn iso_text(iso: Option<&Path>) -> String {
    let name = iso.map(|iso| iso.file_name().unwrap_or(iso.as_os_str()));
    name.map_or("Aucune".into(), |name| name.to_string_lossy().into_owned())
}

/// Bouton sans cadre de la barre d'outils.
pub fn tool_button(ui: &mut Ui, icon: Icon, color: Color32, text: &str, enabled: bool) -> Response {
    let button = egui::Button::image_and_text(icon.image(20.0, color), text)
        .frame_when_inactive(false)
        .min_size(vec2(0.0, 36.0));
    ui.add_enabled(enabled, button)
        .on_hover_cursor(CursorIcon::PointingHand)
}

/// Rangée de texte, moins haute qu'une rangée de boutons.
pub fn text_row(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), 20.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.set_height(20.0);
        content(ui);
    });
}

/// Titre sur un bandeau, précédé d'une icône.
pub fn strip(ui: &mut Ui, icon: Icon, title: &str) {
    let colors = palette(ui.ctx());
    Frame::NONE
        .fill(colors.strip)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(9, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            title_row(ui, icon, colors.text, title);
        });
}

pub fn title_row(ui: &mut Ui, icon: Icon, color: Color32, title: &str) {
    text_row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.add(icon.image(18.0, color));
        ui.label(RichText::new(title).font(theme::strong(14.5)));
    });
}

/// Encadré clair qui regroupe des informations.
pub fn card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    let colors = palette(ui.ctx());
    Frame::NONE
        .stroke(egui::Stroke::new(1.0, colors.line))
        .corner_radius(9)
        .inner_margin(8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}

/// Ligne « nom : valeur » d'une fiche.
pub fn property(ui: &mut Ui, name: &str, value: &str) {
    text_row(ui, |ui| {
        let start = ui.cursor().left();
        let column = ui.available_width() * 0.385;
        ui.add_space(8.0);
        ui.label(format!("{name} :"));
        ui.add_space((start + column - ui.cursor().left()).max(8.0));
        ui.add(Label::new(value).truncate());
    });
}

/// Message d'erreur ; renvoie vrai quand l'utilisateur le ferme.
pub fn banner(ui: &mut Ui, message: &str) -> bool {
    let colors = palette(ui.ctx());
    let closed = Frame::NONE
        .fill(colors.danger.gamma_multiply(0.12))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(14, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let width = ui.available_width() - 80.0;
                ui.scope(|ui| {
                    ui.set_width(width);
                    ui.add(Label::new(RichText::new(message).color(colors.danger)).wrap());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(egui::Button::new("Fermer").frame(false)).clicked()
                })
                .inner
            })
            .inner
        })
        .inner;
    ui.add_space(4.0);
    closed
}

pub fn field_label(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).font(theme::strong(14.5)));
}

/// Mémoire et processeurs, côte à côte. Renvoie vrai si l'un a changé.
pub fn resource_sliders(ui: &mut Ui, memory_mib: &mut u64, cpus: &mut u32) -> bool {
    ui.columns_const(|[left, right]| {
        for column in [&mut *left, &mut *right] {
            column.spacing_mut().slider_width = 100.0;
        }
        field_label(left, "Mémoire vive");
        field_label(right, "Processeurs");
        size_slider(left, memory_mib, MEMORY_RANGE, 256.0) | cpu_slider(right, cpus)
    })
}

/// Processeurs que l'hôte peut réellement donner à une VM.
pub fn host_cpus() -> u32 {
    let count = std::thread::available_parallelism().map_or(1, usize::from);
    (count as u32).min(MAX_CPUS)
}

fn cpu_slider(ui: &mut Ui, cpus: &mut u32) -> bool {
    // Une VM venue d'un plus gros PC garde sa valeur tant qu'on n'y touche pas.
    let most = host_cpus().max(*cpus);
    ui.add(Slider::new(cpus, 1..=most)).changed()
}

pub fn size_slider(ui: &mut Ui, mib: &mut u64, range: RangeInclusive<u64>, step: f64) -> bool {
    ui.add(
        Slider::new(mib, range)
            .step_by(step)
            .logarithmic(true)
            .custom_formatter(|mib, _| size_text((mib as u64) << 20))
            .custom_parser(parse_mib),
    )
    .changed()
}

/// Lit « 512 », « 512 Mio » ou « 1,5 Gio ».
fn parse_mib(text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase().replace(',', ".");
    let number = text.trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace());
    let factor = if text[number.len()..].trim().starts_with('g') {
        1024.0
    } else {
        1.0
    };
    number.parse::<f64>().ok().map(|n| n * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_written_and_read_in_french() {
        assert_eq!(size_text(512 << 20), "512 Mio");
        assert_eq!(size_text(4 << 30), "4 Gio");
        assert_eq!(size_text(1536 << 20), "1,5 Gio");
        assert_eq!(parse_mib("1,5 Gio"), Some(1536.0));
        assert_eq!(parse_mib(" 768 "), Some(768.0));
        assert_eq!(parse_mib("beaucoup"), None);
    }

    #[test]
    fn durations_stay_short() {
        for (seconds, text) in [(5, "5 s"), (125, "2 min"), (3900, "1 h 05")] {
            assert_eq!(duration_text(Duration::from_secs(seconds)), text);
        }
    }
}
