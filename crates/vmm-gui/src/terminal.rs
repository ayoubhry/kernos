//! Terminal relié au port série : interprétation par `vt100`, dessin et clavier.

use std::num::NonZeroU16;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Color32, Event, EventFilter, FontId, Key, Modifiers, Rect, Sense, Stroke, StrokeKind,
    Vec2, pos2, vec2,
};
use vt100::{Callbacks, Color, Parser, Screen};

/// Un port série ne transmet pas sa taille : l'invité suppose 80 × 24.
const COLUMNS: u16 = 80;
const ROWS: u16 = 24;
const SCROLLBACK: usize = 5000;
const MARGIN: f32 = 12.0;

pub const BACKGROUND: Color32 = Color32::from_rgb(0x0B, 0x0E, 0x11);
const FOREGROUND: Color32 = Color32::from_rgb(0xD5, 0xDB, 0xE1);
const CURSOR: Color32 = Color32::from_rgb(0x4C, 0x97, 0xFF);

/// Noir, rouge, vert, jaune, bleu, magenta, cyan, blanc ; puis versions vives.
const PALETTE: [u32; 16] = [
    0x2A_333D, 0xE5_6B6F, 0x5F_C58B, 0xE0_B252, 0x6C_A4E8, 0xC4_8BE0, 0x5B_BFC7, 0xC9_D1D9,
    0x6B_7885, 0xFF_8A8D, 0x83_E0A8, 0xFF_CF70, 0x8F_BEFF, 0xDD_A9F5, 0x80_DCE3, 0xFF_FFFF,
];

/// Réponses aux questions que l'invité pose au terminal.
#[derive(Default)]
struct Replies(Vec<u8>);

impl Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut Screen,
        prefix: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        // Position du curseur, que BusyBox demande à chaque invite.
        if (prefix, command) == (None, 'n') && params == [[6]] {
            let (row, column) = screen.cursor_position();
            let reply = format!("\x1b[{};{}R", row + 1, column + 1);
            self.0.extend(reply.into_bytes());
        }
    }
}

pub struct Terminal(Parser<Replies>);

impl Default for Terminal {
    fn default() -> Self {
        let size = |n| NonZeroU16::new(n).expect("taille non nulle");
        Self(Parser::new_with_callbacks(
            size(ROWS),
            size(COLUMNS),
            SCROLLBACK,
            Replies::default(),
        ))
    }
}

impl Terminal {
    /// Interprète la sortie de l'invité ; renvoie ce qu'il faut lui répondre.
    pub fn process(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.0.process(bytes);
        std::mem::take(&mut self.0.callbacks_mut().0)
    }

    /// Texte visible à l'écran.
    pub fn text(&self) -> String {
        self.0.screen().contents()
    }

    /// Aperçu réduit, sans interaction.
    pub fn preview(&self, ui: &egui::Ui, rect: Rect) {
        paint(ui, rect, self.0.screen(), false);
    }

    /// Terminal complet. Renvoie la saisie à envoyer à l'invité ; `editable`
    /// est faux quand la VM est éteinte.
    pub fn show(&mut self, ui: &mut egui::Ui, editable: bool, take_focus: bool) -> Vec<u8> {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
        // Texte de l'écran, pour les lecteurs d'écran.
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Terminal, editable, self.text()));
        if response.clicked() || take_focus {
            response.request_focus();
        }
        if response.hovered() {
            let line = ui.text_style_height(&egui::TextStyle::Monospace);
            let lines = (ui.input(|i| i.smooth_scroll_delta().y) / line).round() as isize;
            let position = self.0.screen().scrollback();
            self.0
                .screen_mut()
                .set_scrollback(position.saturating_add_signed(lines));
        }

        let mut input = Vec::new();
        if editable && response.has_focus() {
            input = typed(ui, &response, self.0.screen().application_cursor());
            if !input.is_empty() {
                self.0.screen_mut().set_scrollback(0);
            }
        }
        paint(ui, rect, self.0.screen(), editable && response.has_focus());
        input
    }
}

/// Saisie destinée à l'invité, quand `response` a le clavier.
pub fn typed(ui: &egui::Ui, response: &egui::Response, application_cursor: bool) -> Vec<u8> {
    // Ces touches servent à l'invité, pas à changer de bouton.
    let filter = EventFilter {
        tab: true,
        horizontal_arrows: true,
        vertical_arrows: true,
        escape: true,
    };
    ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
    let mut input = Vec::new();
    ui.input(|i| {
        for event in &i.events {
            encode(event, application_cursor, &mut input);
        }
    });
    input
}

/// Traduit un événement du clavier en octets, comme le ferait un xterm.
fn encode(event: &Event, application_cursor: bool, output: &mut Vec<u8>) {
    match event {
        Event::Text(text) => output.extend(text.as_bytes()),
        Event::Paste(text) => {
            output.extend(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
        }
        // egui réserve ces raccourcis au presse-papiers.
        Event::Copy => output.push(0x03),
        Event::Cut => output.push(0x18),
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => encode_key(*key, *modifiers, application_cursor, output),
        _ => {}
    }
}

fn encode_key(key: Key, modifiers: Modifiers, application_cursor: bool, output: &mut Vec<u8>) {
    let cursor = |letter: u8| [0x1B, if application_cursor { b'O' } else { b'[' }, letter];
    match key {
        Key::Enter => output.push(b'\r'),
        Key::Backspace => output.push(0x7F),
        Key::Tab if modifiers.shift => output.extend(b"\x1b[Z"),
        Key::Tab => output.push(b'\t'),
        Key::Escape => output.push(0x1B),
        Key::ArrowUp => output.extend(cursor(b'A')),
        Key::ArrowDown => output.extend(cursor(b'B')),
        Key::ArrowRight => output.extend(cursor(b'C')),
        Key::ArrowLeft => output.extend(cursor(b'D')),
        Key::Home => output.extend(cursor(b'H')),
        Key::End => output.extend(cursor(b'F')),
        Key::Insert => output.extend(b"\x1b[2~"),
        Key::Delete => output.extend(b"\x1b[3~"),
        Key::PageUp => output.extend(b"\x1b[5~"),
        Key::PageDown => output.extend(b"\x1b[6~"),
        // AltGr vaut Ctrl+Alt sous Windows : il compose un caractère, reçu en
        // texte, et non une commande.
        _ if modifiers.ctrl && !modifiers.alt => {
            if let [letter @ b'A'..=b'Z'] = key.name().as_bytes() {
                output.push(letter - b'A' + 1);
            }
        }
        _ => {}
    }
}

fn paint(ui: &egui::Ui, rect: Rect, screen: &Screen, focused: bool) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, BACKGROUND);

    let area = rect.shrink(MARGIN.min(rect.width() * 0.03));
    let (font, cell) = fit(&painter, area.size());
    let grid = vec2(cell.x * f32::from(COLUMNS), cell.y * f32::from(ROWS));
    // Centré en largeur, mais calé en haut comme un vrai terminal.
    let origin = pos2(area.center().x - grid.x / 2.0, area.top());

    for row in 0..ROWS {
        let mut job = LayoutJob::default();
        for column in 0..COLUMNS {
            let Some(cell) = screen.cell(row, column) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let text = if cell.has_contents() {
                cell.contents()
            } else {
                " "
            };
            job.append(text, 0.0, format(cell, &font));
        }
        let galley = painter.layout_job(job);
        let position = origin + vec2(0.0, cell.y * f32::from(row));
        painter.galley(position, galley, FOREGROUND);
    }

    // Décalé vers le bas quand on remonte dans l'historique.
    let (row, column) = screen.cursor_position();
    let row = usize::from(row) + screen.scrollback();
    if !screen.hide_cursor() && row < usize::from(ROWS) {
        let position = origin + vec2(cell.x * f32::from(column), cell.y * row as f32);
        let cursor = Rect::from_min_size(position, cell);
        if focused {
            painter.rect_filled(cursor, 1.0, CURSOR.gamma_multiply(0.75));
        } else {
            let stroke = Stroke::new(1.0, CURSOR.gamma_multiply(0.6));
            painter.rect_stroke(cursor, 1.0, stroke, StrokeKind::Inside);
        }
    }
}

/// Plus grande police qui fait tenir l'écran entier, et taille d'une case.
fn fit(painter: &egui::Painter, available: Vec2) -> (FontId, Vec2) {
    let measure = |size: f32| {
        let font = FontId::monospace(size);
        let line = "M".repeat(COLUMNS.into());
        let galley = painter.layout_no_wrap(line, font.clone(), FOREGROUND);
        (font, galley.size() / vec2(COLUMNS.into(), 1.0))
    };
    const REFERENCE: f32 = 16.0;
    let (_, cell) = measure(REFERENCE);
    let grid = cell * vec2(COLUMNS.into(), ROWS.into());
    let scale = (available / grid).min_elem();
    // Par quarts de point, pour ne pas remplir l'atlas pendant un
    // redimensionnement.
    let size = (REFERENCE * scale * 4.0).floor() / 4.0;
    measure(size.clamp(2.0, 22.0))
}

fn format(cell: &vt100::Cell, font: &FontId) -> TextFormat {
    let bright = if cell.bold() { 8 } else { 0 };
    let mut color = match cell.fgcolor() {
        Color::Default if cell.bold() => Color32::WHITE,
        Color::Idx(index @ 0..8) => indexed(index + bright),
        other => resolve(other, FOREGROUND),
    };
    let mut background = resolve(cell.bgcolor(), Color32::TRANSPARENT);
    if cell.inverse() {
        let old = std::mem::replace(&mut color, BACKGROUND);
        if background != Color32::TRANSPARENT {
            color = background;
        }
        background = old;
    }
    let underline = if cell.underline() {
        Stroke::new(1.0, color)
    } else {
        Stroke::NONE
    };
    TextFormat {
        font_id: font.clone(),
        color,
        background,
        underline,
        ..TextFormat::default()
    }
}

fn resolve(color: Color, default: Color32) -> Color32 {
    match color {
        Color::Default => default,
        Color::Idx(index) => indexed(index),
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

/// Palette xterm : 16 couleurs nommées, un cube 6 × 6 × 6, puis des gris.
fn indexed(index: u8) -> Color32 {
    match index {
        0..16 => {
            let [_, r, g, b] = PALETTE[usize::from(index)].to_be_bytes();
            Color32::from_rgb(r, g, b)
        }
        16..232 => {
            let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            let n = index - 16;
            Color32::from_rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        232.. => Color32::from_gray(8 + 10 * (index - 232)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_position_requests_are_answered() {
        let mut terminal = Terminal::default();
        assert_eq!(terminal.process(b"vm:~# \x1b[6n"), b"\x1b[1;7R");
        assert!(terminal.process(b"ls\r\n").is_empty());
        assert_eq!(terminal.text().trim_end(), "vm:~# ls");
    }

    fn sequence(key: Key, modifiers: Modifiers, application_cursor: bool) -> Vec<u8> {
        let mut output = Vec::new();
        encode_key(key, modifiers, application_cursor, &mut output);
        output
    }

    #[test]
    fn keys_become_terminal_sequences() {
        assert_eq!(sequence(Key::D, Modifiers::CTRL, false), [4]);
        assert_eq!(sequence(Key::ArrowUp, Modifiers::NONE, false), b"\x1b[A");
        assert_eq!(sequence(Key::ArrowUp, Modifiers::NONE, true), b"\x1bOA");
        assert_eq!(sequence(Key::A, Modifiers::NONE, false), b"");
        // AltGr+E donne « € » en texte, jamais Ctrl+E.
        let alt_gr = Modifiers::CTRL | Modifiers::ALT;
        assert_eq!(sequence(Key::E, alt_gr, false), b"");

        let mut output = Vec::new();
        encode(&Event::Paste("a\r\nb\n".into()), false, &mut output);
        encode(&Event::Copy, false, &mut output);
        assert_eq!(output, b"a\rb\r\x03");
    }

    #[test]
    fn extended_colors_follow_xterm() {
        assert_eq!(indexed(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(indexed(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(indexed(255), Color32::from_gray(238));
    }
}
