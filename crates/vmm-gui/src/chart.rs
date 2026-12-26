//! Courbe des deux dernières minutes, la mesure la plus récente à droite.

use eframe::egui::{
    Align2, Color32, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, pos2,
    vec2,
};

use crate::monitor::HISTORY_LEN;
use crate::theme::{self, palette};
use crate::widgets::{dot, text_row};

pub struct Series<'a> {
    pub name: &'a str,
    pub values: Vec<f64>,
}

pub struct Chart<'a> {
    pub title: &'a str,
    /// Une ou deux.
    pub series: Vec<Series<'a>>,
    /// Précision ajoutée à la valeur d'une série seule.
    pub note: String,
    /// Valeur en haut de l'échelle.
    pub max: f64,
    pub text: fn(f64) -> String,
}

/// Double `least` jusqu'à couvrir toutes les mesures.
pub fn round_max(series: &[Series], least: f64) -> f64 {
    let values = series.iter().flat_map(|series| &series.values);
    let highest = values.copied().fold(0.0, f64::max);
    let mut max = least;
    while max < highest {
        max *= 2.0;
    }
    max
}

pub fn show(ui: &mut Ui, chart: &Chart, height: f32) {
    let colors = palette(ui.ctx());
    let series_colors = [colors.accent, colors.second];
    Frame::NONE
        .stroke(Stroke::new(1.0, colors.line))
        .corner_radius(9)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(RichText::new(chart.title).font(theme::strong(14.5)));
            text_row(ui, |ui| {
                let latest = |values: &[f64]| match values.last() {
                    Some(&value) => (chart.text)(value),
                    None => "Mesure en cours…".into(),
                };
                if let [only] = &chart.series[..] {
                    ui.label(latest(&only.values));
                    ui.label(RichText::new(&chart.note).color(colors.muted));
                    return;
                }
                for (series, color) in chart.series.iter().zip(series_colors) {
                    dot(ui, color);
                    ui.label(RichText::new(series.name).color(colors.muted));
                    ui.label(latest(&series.values));
                    ui.add_space(8.0);
                }
            });
            plot(ui, chart, height, series_colors);
        });
}

fn plot(ui: &mut Ui, chart: &Chart, height: f32, series_colors: [Color32; 2]) {
    const SCALE_HEIGHT: f32 = 16.0;
    let colors = palette(ui.ctx());
    let size = vec2(ui.available_width(), height);
    let (area, response) = ui.allocate_exact_size(size, Sense::hover());
    let plot = Rect::from_min_max(
        area.min + vec2(0.0, SCALE_HEIGHT),
        area.max - vec2(0.0, SCALE_HEIGHT),
    );
    let painter = ui.painter_at(area.expand(6.0));
    let small = FontId::proportional(11.5);
    for (at, align, text) in [
        (area.left_top(), Align2::LEFT_TOP, (chart.text)(chart.max)),
        (area.left_bottom(), Align2::LEFT_BOTTOM, "2 min".into()),
        (area.right_bottom(), Align2::RIGHT_BOTTOM, "0 s".into()),
    ] {
        painter.text(at, align, text, small.clone(), colors.muted);
    }
    for share in [0.0, 0.5, 1.0] {
        let y = plot.bottom() - share * plot.height();
        painter.hline(plot.x_range(), y, Stroke::new(1.0, colors.line));
    }

    let step = plot.width() / (HISTORY_LEN - 1) as f32;
    // `age` : nombre de mesures plus récentes.
    let point = |age: usize, value: f64| {
        let share = (value / chart.max).clamp(0.0, 1.0) as f32;
        pos2(
            plot.right() - age as f32 * step,
            plot.bottom() - share * plot.height(),
        )
    };
    for (series, color) in chart.series.iter().zip(series_colors) {
        let count = series.values.len();
        let values = series.values.iter().enumerate();
        let line: Vec<Pos2> = values.map(|(i, &v)| point(count - 1 - i, v)).collect();
        if chart.series.len() == 1 {
            // Tranche par tranche : `egui` ne remplit que des formes convexes.
            for pair in line.windows(2) {
                let below = |p: Pos2| pos2(p.x, plot.bottom());
                let slice = vec![pair[0], pair[1], below(pair[1]), below(pair[0])];
                let fill = color.gamma_multiply(0.1);
                painter.add(Shape::convex_polygon(slice, fill, Stroke::NONE));
            }
        }
        painter.add(Shape::line(line, Stroke::new(2.0, color)));
    }

    let count = chart.series.iter().map(|s| s.values.len()).min();
    let Some(pointer) = response.hover_pos().filter(|_| count > Some(0)) else {
        return;
    };
    let age = ((plot.right() - pointer.x) / step).round().max(0.0) as usize;
    if age >= count.unwrap_or(0) {
        return;
    }
    let x = plot.right() - age as f32 * step;
    painter.vline(x, plot.y_range(), Stroke::new(1.0, colors.muted));
    let value = |series: &Series| series.values[series.values.len() - 1 - age];
    for (series, color) in chart.series.iter().zip(series_colors) {
        let at = point(age, value(series));
        painter.circle(at, 4.0, color, Stroke::new(2.0, colors.background));
    }
    response.on_hover_ui_at_pointer(|ui| {
        ui.label(RichText::new(format!("Il y a {age} s")).color(colors.muted));
        for (series, color) in chart.series.iter().zip(series_colors) {
            text_row(ui, |ui| {
                dot(ui, color);
                let text = (chart.text)(value(series));
                ui.label(format!("{} : {text}", series.name));
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_covers_every_value() {
        let series = |values: &[f64]| {
            [Series {
                name: "",
                values: values.to_vec(),
            }]
        };
        assert_eq!(round_max(&series(&[]), 64.0), 64.0);
        assert_eq!(round_max(&series(&[3.0, 64.0]), 64.0), 64.0);
        assert_eq!(round_max(&series(&[100.0, 300.0, 0.0]), 64.0), 512.0);
    }
}
