//! Thème visuel harmonisé avec Kernos (mode sombre & mode clair, polices Windows).

use std::sync::Arc;

use eframe::egui::{
    self, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Sense, Stroke, TextStyle, Theme, Ui, Visuals, vec2,
};

pub const TERMINAL_BG: Color32 = Color32::from_rgb(0x0B, 0x0E, 0x11);

#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Color32,
    pub chrome: Color32,
    pub card: Color32,
    pub strip: Color32,
    pub selected: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub second: Color32,
    pub running: Color32,
    pub paused: Color32,
    pub danger: Color32,
}

const DARK: Palette = Palette {
    background: Color32::from_rgb(0x12, 0x17, 0x22),
    chrome: Color32::from_rgb(0x0B, 0x0F, 0x18),
    card: Color32::from_rgb(0x17, 0x1D, 0x2A),
    strip: Color32::from_rgb(0x1E, 0x26, 0x37),
    selected: Color32::from_rgb(0x1E, 0x33, 0x5C),
    raised: Color32::from_rgb(0x1B, 0x22, 0x31),
    hover: Color32::from_rgb(0x26, 0x30, 0x45),
    line: Color32::from_rgb(0x2A, 0x35, 0x4B),
    text: Color32::from_rgb(0xE8, 0xED, 0xF7),
    muted: Color32::from_rgb(0x9A, 0xA7, 0xBF),
    accent: Color32::from_rgb(0x4C, 0x97, 0xFF),
    on_accent: Color32::from_rgb(0x04, 0x10, 0x26),
    second: Color32::from_rgb(0xE7, 0x66, 0x24),
    running: Color32::from_rgb(0x4F, 0xCB, 0x6B),
    paused: Color32::from_rgb(0xF0, 0xB4, 0x3C),
    danger: Color32::from_rgb(0xF4, 0x80, 0x80),
};

const LIGHT: Palette = Palette {
    background: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    chrome: Color32::from_rgb(0xEC, 0xF1, 0xFB),
    card: Color32::from_rgb(0xF5, 0xF8, 0xFE),
    strip: Color32::from_rgb(0xEA, 0xF0, 0xFB),
    selected: Color32::from_rgb(0xDB, 0xE7, 0xFD),
    raised: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    hover: Color32::from_rgb(0xE2, 0xEA, 0xF9),
    line: Color32::from_rgb(0xD3, 0xDF, 0xF4),
    text: Color32::from_rgb(0x0B, 0x15, 0x33),
    muted: Color32::from_rgb(0x55, 0x60, 0x7C),
    accent: Color32::from_rgb(0x0B, 0x6B, 0xF5),
    on_accent: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    second: Color32::from_rgb(0xF4, 0x72, 0x30),
    running: Color32::from_rgb(0x16, 0x8A, 0x2C),
    paused: Color32::from_rgb(0xB4, 0x6E, 0x00),
    danger: Color32::from_rgb(0xC0, 0x2B, 0x2B),
};

pub fn palette(ctx: &Context) -> Palette {
    match ctx.theme() {
        Theme::Dark => DARK,
        Theme::Light => LIGHT,
    }
}

pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("strong".into()))
}

pub fn install(ctx: &Context, dark_default: bool) {
    egui_extras::install_image_loaders(ctx);
    ctx.set_fonts(fonts());
    ctx.set_theme(if dark_default {
        Theme::Dark
    } else {
        Theme::Light
    });
    ctx.set_visuals_of(Theme::Dark, visuals(Visuals::dark(), &DARK));
    ctx.set_visuals_of(Theme::Light, visuals(Visuals::light(), &LIGHT));
    ctx.all_styles_mut(|style| {
        for (text_style, size) in [
            (TextStyle::Small, 12.5),
            (TextStyle::Body, 14.5),
            (TextStyle::Button, 14.5),
        ] {
            style
                .text_styles
                .insert(text_style, FontId::proportional(size));
        }
        style.text_styles.insert(TextStyle::Heading, strong(23.0));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(13.5));
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(13.0, 6.5);
        style.spacing.interact_size.y = 32.0;
    });
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    let dir = std::env::var_os("SystemRoot")
        .map(|root| std::path::PathBuf::from(root).join("Fonts"))
        .unwrap_or_default();
    let mut load = |name: &str, file: &str| {
        let data = std::fs::read(dir.join(file)).ok()?;
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_owned(data)));
        Some(name.to_owned())
    };
    let regular = load("ui", "segoeui.ttf");
    let strong_f = load("ui-strong", "seguisb.ttf");
    let mono = load("ui-mono", "consola.ttf");
    let fallback: Vec<_> = load("ui-symbols", "seguisym.ttf").into_iter().collect();

    if regular.is_some() {
        fonts.families.insert(
            FontFamily::Name("strong".into()),
            strong_f
                .or_else(|| regular.clone())
                .into_iter()
                .chain(fallback.clone())
                .collect(),
        );
        fonts.families.insert(
            FontFamily::Proportional,
            regular.into_iter().chain(fallback.clone()).collect(),
        );
        fonts.families.insert(
            FontFamily::Monospace,
            mono.into_iter().chain(fallback).collect(),
        );
        fonts
    } else {
        let mut defs = FontDefinitions::default();
        let default_prop = defs
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        defs.families
            .insert(FontFamily::Name("strong".into()), default_prop);
        defs
    }
}

fn visuals(mut visuals: Visuals, palette: &Palette) -> Visuals {
    let radius = CornerRadius::same(6);
    visuals.panel_fill = palette.background;
    visuals.window_fill = palette.background;
    visuals.window_stroke = Stroke::new(1.0, palette.line);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.extreme_bg_color = palette.raised;
    visuals.text_edit_bg_color = Some(palette.raised);
    visuals.selection.bg_fill = palette.accent.gamma_multiply(0.45);
    visuals.selection.stroke = Stroke::new(1.0, palette.accent);
    visuals.error_fg_color = palette.danger;

    let widgets = &mut visuals.widgets;
    for (widget, fill, border) in [
        (&mut widgets.noninteractive, palette.background, palette.line),
        (&mut widgets.inactive, palette.raised, palette.line),
        (&mut widgets.hovered, palette.hover, palette.muted),
        (&mut widgets.active, palette.hover, palette.accent),
        (&mut widgets.open, palette.hover, palette.line),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, border);
        widget.fg_stroke = Stroke::new(1.5, palette.text);
        widget.corner_radius = radius;
        widget.expansion = 0.0;
    }
    widgets.inactive.bg_fill = palette.line;
    visuals
}

pub fn primary_button(ctx: &Context, text: &str) -> egui::Button<'static> {
    let p = palette(ctx);
    let label = egui::RichText::new(text).font(strong(14.5)).color(p.on_accent);
    egui::Button::new(label)
        .fill(p.accent)
        .stroke(Stroke::NONE)
        .min_size(vec2(0.0, 34.0))
}

pub fn danger_button(ctx: &Context, text: &str) -> egui::Button<'static> {
    let p = palette(ctx);
    egui::Button::new(egui::RichText::new(text).color(p.danger))
        .stroke(Stroke::new(1.0, p.danger.gamma_multiply(0.6)))
        .min_size(vec2(0.0, 34.0))
}

pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, color);
}

pub fn card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    let colors = palette(ui.ctx());
    Frame::NONE
        .fill(colors.card)
        .stroke(Stroke::new(1.0, colors.line))
        .corner_radius(9)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}
