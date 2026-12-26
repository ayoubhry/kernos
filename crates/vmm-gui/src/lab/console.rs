//! Console d'un appareil du labo.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use eframe::egui::{
    Color32, FontId, Frame, Key, Label, Margin, RichText, ScrollArea, Sense, TextEdit, TextStyle,
    Ui, vec2,
};
use vmm_lab::{Hop, Lab, Output, Session};

const TEXT: Color32 = Color32::from_rgb(0xD5, 0xDB, 0xE1);
const PROMPT: Color32 = Color32::from_rgb(0x8F, 0xBE, 0xFF);
/// Lignes gardées.
const LINES: usize = 2000;

pub struct Console {
    session: Session,
    lines: Vec<String>,
    input: String,
    history: Vec<String>,
    /// Commande rappelée avec les flèches.
    recalled: usize,
    /// Commande en cours, quand une VM peut le faire attendre.
    running: Option<Receiver<Output>>,
}

impl Console {
    pub fn new(device: u32) -> Self {
        Self {
            session: Session::new(device),
            lines: vec!["Tapez « ? » pour voir les commandes. Tab complète un mot.".into()],
            input: String::new(),
            history: Vec::new(),
            recalled: 0,
            running: None,
        }
    }

    /// Renvoie les trames qui ont circulé, si la commande est finie.
    fn submit(&mut self, ui: &Ui, lab: &mut Lab) -> Option<Vec<Hop>> {
        let line = std::mem::take(&mut self.input);
        let prompt = self.session.prompt(lab);
        self.lines.push(format!("{prompt}{line}"));
        if !line.trim().is_empty() && self.history.last() != Some(&line) {
            self.history.push(line.clone());
        }
        self.recalled = self.history.len();
        if line.trim().eq_ignore_ascii_case("cls") {
            self.lines.clear();
            return None;
        }
        if lab.has_vms() && self.session.is_slow(lab, &line) {
            let (tx, output) = channel();
            let (mut session, mut lab) = (self.session.clone(), lab.follower());
            let ctx = ui.ctx().clone();
            thread::spawn(move || {
                // Échoue si la console a été fermée.
                let _ = tx.send(session.run(&mut lab, &line));
                ctx.request_repaint();
            });
            self.running = Some(output);
            return None;
        }
        let output = self.session.run(lab, &line);
        Some(self.print(output))
    }

    fn print(&mut self, output: Output) -> Vec<Hop> {
        self.lines.extend(output.text.lines().map(str::to_owned));
        let extra = self.lines.len().saturating_sub(LINES);
        self.lines.drain(..extra);
        output.hops
    }

    #[cfg(test)]
    pub fn is_waiting(&self) -> bool {
        self.running.is_some()
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    fn recall(&mut self, back: bool) {
        self.recalled = match back {
            true => self.recalled.saturating_sub(1),
            false => (self.recalled + 1).min(self.history.len()),
        };
        self.input = self.history.get(self.recalled).cloned().unwrap_or_default();
    }

    /// Renvoie les trames que la commande a fait circuler.
    pub fn show(&mut self, ui: &mut Ui, lab: &mut Lab) -> Option<Vec<Hop>> {
        let mut hops = None;
        let mut field_id = None;
        match self.running.as_ref().map(Receiver::try_recv) {
            Some(Ok(output)) => {
                self.running = None;
                hops = Some(self.print(output));
            }
            Some(Err(TryRecvError::Disconnected)) => self.running = None,
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        let waiting = self.running.is_some();
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        // Pas plus haute qu'une ligne de texte.
        ui.spacing_mut().interact_size.y = 0.0;
        let width = ui.available_width();
        ScrollArea::both()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.lines {
                    let text = RichText::new(line).monospace().color(TEXT);
                    ui.add(Label::new(text).extend());
                }
                ui.horizontal(|ui| {
                    let prompt = match waiting {
                        true => "En cours… ".into(),
                        false => self.session.prompt(lab),
                    };
                    ui.label(RichText::new(prompt).monospace().color(PROMPT));
                    let size = TextStyle::Monospace.resolve(ui.style()).size;
                    // Tab arrive dans le texte au lieu de changer de champ.
                    let field = TextEdit::singleline(&mut self.input)
                        .id_salt("commande")
                        .font(FontId::monospace(size))
                        .text_color(TEXT)
                        .frame(Frame::NONE)
                        .margin(Margin::ZERO)
                        .lock_focus(true)
                        .desired_width(
                            (width - ui.cursor().left() + ui.min_rect().left() - 20.0).max(80.0),
                        );
                    let response = ui.add(field);
                    field_id = Some(response.id);
                    let pressed = |key| ui.input(|i| i.key_pressed(key));
                    if response.has_focus() {
                        for (key, back) in [(Key::ArrowUp, true), (Key::ArrowDown, false)] {
                            if pressed(key) {
                                self.recall(back);
                                move_to_end(ui, response.id, self.input.chars().count());
                            }
                        }
                    }
                    if self.input.contains('\t') {
                        self.input = self.input.replace('\t', "");
                        if let Some(line) = self.session.complete(lab, &self.input) {
                            self.input = line;
                            move_to_end(ui, response.id, self.input.chars().count());
                        }
                    }
                    if response.lost_focus() && pressed(Key::Enter) {
                        // La ligne tapée pendant ce temps attend sa fin.
                        if !waiting {
                            hops = self.submit(ui, lab);
                        }
                        response.request_focus();
                    }
                });
                // Un clic dans la console donne le clavier à la commande.
                let rest = ui.available_size().max(vec2(0.0, 8.0));
                let (_, blank) = ui.allocate_exact_size(rest, Sense::click());
                if let Some(id) = field_id.filter(|_| blank.clicked()) {
                    ui.memory_mut(|memory| memory.request_focus(id));
                }
            });
        hops
    }
}

fn move_to_end(ui: &Ui, id: eframe::egui::Id, end: usize) {
    use eframe::egui::text::{CCursor, CCursorRange};
    if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
        let end = CCursorRange::one(CCursor::new(end));
        state.cursor.set_char_range(Some(end));
        state.store(ui.ctx(), id);
    }
}
