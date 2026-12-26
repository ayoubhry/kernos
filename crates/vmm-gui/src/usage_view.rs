//! Utilisation des ressources, par une VM et par le PC.

use eframe::egui::{Grid, ProgressBar, RichText, ScrollArea, Ui};

use crate::chart::{self, Chart, Series, round_max};
use crate::icons::Icon;
use crate::library::{Library, Machine};
use crate::monitor::{self, History, Sample};
use crate::pages::page;
use crate::theme::{self, palette};
use crate::widgets::{card, size_text, title_row};

const CHART_HEIGHT: f32 = 130.0;
/// Plus petite échelle d'un débit, pour qu'un octet ne remplisse pas la courbe.
const LEAST_RATE: f64 = 65536.0;

fn percent_text(share: f64) -> String {
    format!("{:.0} %", share * 100.0)
}

fn bytes_text(bytes: f64) -> String {
    size_text(bytes as u64)
}

/// Débit lisible, à partir d'octets par seconde.
fn rate_text(rate: f64) -> String {
    const KIB: f64 = 1024.0;
    if rate < KIB * KIB {
        return format!("{:.0} Kio/s", rate / KIB);
    }
    let mib = rate / KIB / KIB;
    let text = format!("{mib:.*}", usize::from(mib < 10.0));
    format!("{} Mio/s", text.replace('.', ","))
}

fn series<'a>(name: &'a str, samples: &[Sample], value: impl Fn(&Sample) -> f64) -> Series<'a> {
    Series {
        name,
        values: samples.iter().map(value).collect(),
    }
}

fn cpu_chart<'a>(title: &'a str, samples: &[Sample], cpus: usize) -> Chart<'a> {
    let share = |s: &Sample| (s.cpus / cpus as f64).min(1.0);
    Chart {
        title,
        series: vec![series("Processeur", samples, share)],
        note: match cpus {
            1 => "de son processeur".into(),
            _ => format!("de ses {cpus} processeurs"),
        },
        max: 1.0,
        text: percent_text,
    }
}

fn memory_chart<'a>(title: &'a str, samples: &[Sample], note: String, total: u64) -> Chart<'a> {
    let series = vec![series("Mémoire", samples, |s| s.memory as f64)];
    Chart {
        title,
        max: total as f64,
        series,
        note,
        text: bytes_text,
    }
}

fn rate_chart<'a>(title: &'a str, series: Vec<Series<'a>>) -> Chart<'a> {
    Chart {
        title,
        max: round_max(&series, LEAST_RATE),
        series,
        note: String::new(),
        text: rate_text,
    }
}

/// Deux courbes côte à côte.
fn pair(ui: &mut Ui, left: &Chart, right: &Chart) {
    ui.columns_const(|[a, b]| {
        chart::show(a, left, CHART_HEIGHT);
        chart::show(b, right, CHART_HEIGHT);
    });
}

/// Onglet « Ressources » d'une VM.
pub fn machine_usage(ui: &mut Ui, machine: &Machine) {
    let colors = palette(ui.ctx());
    let Some(history) = machine.history() else {
        ui.add_space(8.0);
        let text = "Démarrez la VM pour suivre ce qu'elle utilise.";
        ui.label(RichText::new(text).color(colors.muted));
        return;
    };
    let samples = history.samples();
    let memory = machine.config.memory_mib << 20;
    ScrollArea::vertical().show(ui, |ui| {
        let cpus = machine.config.cpus as usize;
        let note = format!("occupés, pour {} accordés", size_text(memory));
        // Le programme de la VM occupe aussi un peu de mémoire.
        let peak = samples.iter().map(|s| s.memory).max().unwrap_or(0);
        pair(
            ui,
            &cpu_chart("Processeur", &samples, cpus),
            &memory_chart("Mémoire du PC", &samples, note, memory.max(peak)),
        );
        ui.add_space(2.0);
        pair(
            ui,
            &rate_chart(
                "Disques",
                vec![
                    series("Lecture", &samples, |s| s.disk_read),
                    series("Écriture", &samples, |s| s.disk_written),
                ],
            ),
            &rate_chart(
                "Réseau",
                vec![
                    series("Réception", &samples, |s| s.net_received),
                    series("Envoi", &samples, |s| s.net_sent),
                ],
            ),
        );
        ui.add_space(2.0);
        let text = "Une VM garde la mémoire qu'elle a déjà utilisée, même si son système n'en a \
                    plus besoin.";
        ui.label(RichText::new(text).small().color(colors.muted));
    });
}

/// Page « Utilisation du PC ».
pub fn host_usage(ui: &mut Ui, library: &Library, host: &History) {
    let colors = palette(ui.ctx());
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(500));
    let text = "Ce qu'utilisent Windows, vos programmes et vos VM réunis.";
    page(ui, "Utilisation du PC", text, |ui| {
        let samples = host.samples();
        let total = monitor::host_memory();
        let note = format!("utilisés sur {}", size_text(total));
        pair(
            ui,
            &cpu_chart("Processeur", &samples, monitor::host_cpus()),
            &memory_chart("Mémoire", &samples, note, total),
        );
        ui.add_space(2.0);
        card(ui, |ui| {
            title_row(ui, Icon::Storage, colors.text, "Disque où sont les VM");
            match library.disk_space() {
                Ok(space) => {
                    let free = size_text(space.total - space.used);
                    ui.label(format!("{free} libres sur {}", size_text(space.total)));
                    let share = space.used as f32 / space.total.max(1) as f32;
                    let bar = ProgressBar::new(share).desired_height(6.0);
                    ui.add(bar.fill(colors.accent));
                }
                Err(error) => {
                    ui.label(format!("Place inconnue : {error}"));
                }
            }
        });
        ui.add_space(2.0);
        card(ui, |ui| {
            title_row(ui, Icon::Machines, colors.text, "VM en marche");
            machine_table(ui, library);
        });
    });
}

fn machine_table(ui: &mut Ui, library: &Library) {
    let colors = palette(ui.ctx());
    let running: Vec<_> = library
        .machines
        .iter()
        .filter_map(|machine| Some((machine, machine.history()?)))
        .collect();
    if running.is_empty() {
        ui.label(RichText::new("Aucune pour l'instant.").color(colors.muted));
        return;
    }
    let width = (ui.available_width() - 60.0) / 5.0;
    Grid::new("vm en marche")
        .num_columns(5)
        .min_col_width(width)
        .max_col_width(width)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            for title in ["Nom", "Processeur du PC", "Mémoire", "Disques", "Réseau"] {
                ui.label(RichText::new(title).font(theme::strong(13.0)));
            }
            ui.end_row();
            for (machine, history) in running {
                ui.add(eframe::egui::Label::new(&machine.config.name).truncate());
                let sample = history.latest().unwrap_or_default();
                for text in [
                    percent_text(sample.cpus / monitor::host_cpus() as f64),
                    bytes_text(sample.memory as f64),
                    rate_text(sample.disk_read + sample.disk_written),
                    rate_text(sample.net_received + sample.net_sent),
                ] {
                    ui.label(text);
                }
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_stay_short() {
        for (rate, text) in [
            (0.0, "0 Kio/s"),
            (300.0 * 1024.0, "300 Kio/s"),
            (1.5 * 1024.0 * 1024.0, "1,5 Mio/s"),
            (120.0 * 1024.0 * 1024.0, "120 Mio/s"),
        ] {
            assert_eq!(rate_text(rate), text);
        }
        assert_eq!(percent_text(0.256), "26 %");
    }
}
