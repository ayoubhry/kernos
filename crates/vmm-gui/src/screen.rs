//! Écran d'une VM démarrée par UEFI : image, clavier et souris.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    Color32, ColorImage, CursorIcon, Event, MouseWheelUnit, PointerButton, Pos2, Rect, Response,
    TextureHandle, TextureOptions, Ui, Vec2, pos2,
};
use vmm_cli::remote::Input;
use vmm_core::Pointer;
use vmm_core::screen::{Image, Revision};

use crate::session::{Repaint, ScreenSource, SharedInput, write};
use crate::terminal::{self, BACKGROUND};

/// Intervalle entre deux lectures de l'écran, soit environ 60 images par seconde.
const REFRESH: Duration = Duration::from_millis(16);
/// L'interface se redessine au moins toutes les 250 ms quand une VM est active :
/// au-delà de ce délai, plus personne ne regarde cet écran.
const UNSEEN: Duration = Duration::from_secs(1);
const UNSEEN_POLL: Duration = Duration::from_millis(100);
/// Temps sans changement avant que la VM ne prenne la taille de la fenêtre.
const SETTLED: Duration = Duration::from_millis(250);

const WHOLE_TEXTURE: Rect = Rect {
    min: pos2(0.0, 0.0),
    max: pos2(1.0, 1.0),
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Pressed {
    Key(u16),
    Button(vmm_core::PointerButton),
}

/// Lignes de l'image pas encore envoyées à la carte graphique.
struct Update {
    /// Lignes concernées ; `None` si toute l'image est à remplacer.
    rows: Option<Range<usize>>,
    pixels: ColorImage,
}

pub struct Screen {
    input: SharedInput,
    /// Le système de la VM écoute le clavier et la souris.
    ready: AtomicBool,
    /// La VM peut changer la taille de son écran.
    resizable: AtomicBool,
    /// Taille de la place disponible, depuis quand, et si la VM la connaît.
    room: Mutex<Option<([u32; 2], Instant, bool)>>,
    update: Mutex<Option<Update>>,
    texture: Mutex<Option<TextureHandle>>,
    last_seen: Mutex<Instant>,
    /// Touches et boutons enfoncés dans la VM.
    pressed: Mutex<HashSet<Pressed>>,
    /// Fraction de cran de molette pas encore envoyée.
    scrolled: Mutex<Vec2>,
}

impl Screen {
    pub fn new(input: SharedInput) -> Self {
        Self {
            input,
            ready: AtomicBool::new(false),
            resizable: AtomicBool::new(false),
            room: Mutex::default(),
            update: Mutex::default(),
            texture: Mutex::default(),
            last_seen: Mutex::new(Instant::now()),
            pressed: Mutex::default(),
            scrolled: Mutex::default(),
        }
    }

    pub fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::Release);
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Suit l'image de `source` jusqu'à ce que la VM soit terminée.
    pub fn watch(self: Arc<Self>, resizable: bool, source: ScreenSource, repaint: Repaint) {
        self.resizable.store(resizable, Ordering::Release);
        thread::spawn(move || {
            let mut image = Image::default();
            let mut next = Image::default();
            let mut known = Revision::Unknown;
            loop {
                let seen = self.last_seen.lock().unwrap().elapsed() < UNSEEN;
                let Some(revision) = source.revision() else {
                    return;
                };
                if seen && (revision == Revision::Unknown || revision != known) {
                    if !source.read(&mut next) {
                        return;
                    }
                    known = revision;
                    if let Some(rows) = changed_rows(&image, &next) {
                        self.send_rows(&next, rows);
                        std::mem::swap(&mut image, &mut next);
                        repaint.request();
                    }
                }
                thread::sleep(if seen { REFRESH } else { UNSEEN_POLL });
            }
        });
    }

    /// Prépare ces lignes de l'image, et celles qui attendaient encore.
    fn send_rows(&self, image: &Image, rows: Option<Range<usize>>) {
        // Retirée le temps de la conversion : l'interface ne doit pas attendre.
        let waiting = self.update.lock().unwrap().take();
        let rows = match (rows, waiting) {
            (Some(new), Some(Update { rows: old, .. })) => {
                old.map(|old| old.start.min(new.start)..old.end.max(new.end))
            }
            (rows, _) => rows,
        };
        let pixels = convert(image, rows.clone().unwrap_or(0..image.height as usize));
        *self.update.lock().unwrap() = Some(Update { rows, pixels });
    }

    fn send(&self, input: Input) {
        write(&self.input, [input]);
    }

    /// Transmet un changement ; faux si la touche était déjà dans cet état.
    fn set_pressed(&self, input: Pressed, down: bool) -> bool {
        let mut pressed = self.pressed.lock().unwrap();
        let changed = if down {
            pressed.insert(input)
        } else {
            pressed.remove(&input)
        };
        if changed {
            self.send(message(input, down));
        }
        changed
    }

    /// `code` est un `KEY_*` de Linux.
    pub fn key(&self, code: u16, down: bool) -> bool {
        self.set_pressed(Pressed::Key(code), down)
    }

    /// Windows garde cette combinaison pour lui : la VM ne la reçoit pas du
    /// clavier.
    pub fn ctrl_alt_delete(&self) {
        const KEYS: [u16; 3] = [29, 56, 111]; // KEY_LEFTCTRL, KEY_LEFTALT, KEY_DELETE
        self.release_all();
        for code in KEYS {
            self.key(code, true);
        }
        self.release_all();
    }

    /// Relâche tout : une touche relâchée ailleurs n'est pas signalée.
    pub fn release_all(&self) {
        for input in self.pressed.lock().unwrap().drain() {
            self.send(message(input, false));
        }
    }

    /// Dessine l'image sans la déformer et renvoie sa place.
    pub fn paint(&self, ui: &Ui, rect: Rect, rounding: f32) -> Rect {
        *self.last_seen.lock().unwrap() = Instant::now();
        ui.painter().rect_filled(rect, rounding, BACKGROUND);
        let mut texture = self.texture.lock().unwrap();
        let update = self.update.lock().unwrap().take();
        if let Some(Update { rows, pixels }) = update {
            let options = TextureOptions::LINEAR;
            match (&mut *texture, rows) {
                (Some(texture), Some(rows)) => {
                    texture.set_partial([0, rows.start], pixels, options);
                }
                (Some(texture), None) => texture.set(pixels, options),
                // La première image est toujours complète.
                (None, _) => *texture = Some(ui.ctx().load_texture("ecran", pixels, options)),
            }
        }
        let Some(texture) = &*texture else {
            return rect;
        };
        let place = fit(texture.resolution_vec2(), rect, ui.ctx().pixels_per_point());
        eframe::egui::Image::from_texture(texture)
            .uv(WHOLE_TEXTURE)
            .corner_radius(rounding)
            .paint_at(ui, place);
        place
    }

    /// Fait suivre à la VM la taille de sa fenêtre, une fois celle-ci choisie.
    pub fn follow(&self, ui: &Ui, area: Rect) {
        let minimized = ui.input(|i| i.viewport().minimized == Some(true));
        if minimized || !self.resizable.load(Ordering::Acquire) {
            return;
        }
        let pixels = area.size() * ui.ctx().pixels_per_point();
        // Le calcul en points peut tomber juste sous un pixel entier.
        let size = [pixels.x, pixels.y].map(|side| (side + 0.01) as u32);
        let mut room = self.room.lock().unwrap();
        match &mut *room {
            Some((known, _, true)) if *known == size => {}
            Some((known, since, sent)) if *known == size => {
                let left = SETTLED.saturating_sub(since.elapsed());
                if left.is_zero() {
                    *sent = true;
                    self.send(Input::Resize(size[0], size[1]));
                } else {
                    ui.ctx().request_repaint_after(left);
                }
            }
            _ => {
                *room = Some((size, Instant::now(), false));
                ui.ctx().request_repaint_after(SETTLED);
            }
        }
    }

    /// Transmet la souris et, tant que le système n'écoute pas le clavier, les
    /// touches par le port série.
    pub fn interact(&self, ui: &Ui, response: &Response, image: Rect) {
        let hovered = response.contains_pointer();
        if hovered && self.is_ready() {
            // La VM dessine son propre curseur.
            ui.ctx().set_cursor_icon(CursorIcon::None);
        }
        let events = ui.input(|i| i.events.clone());
        for event in &events {
            match *event {
                Event::PointerMoved(position) if hovered || self.is_dragging() => {
                    self.move_pointer(image, position);
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } if hovered || !pressed => {
                    let button = match button {
                        PointerButton::Primary => vmm_core::PointerButton::Left,
                        PointerButton::Secondary => vmm_core::PointerButton::Right,
                        PointerButton::Middle => vmm_core::PointerButton::Middle,
                        _ => continue,
                    };
                    if pressed {
                        self.move_pointer(image, pos);
                    }
                    self.set_pressed(Pressed::Button(button), pressed);
                }
                Event::MouseWheel { unit, delta, .. } if hovered => self.scroll(unit, delta),
                _ => {}
            }
        }
        if response.has_focus() {
            let bytes = terminal::typed(ui, response, false);
            if !self.is_ready() && !bytes.is_empty() {
                write(&self.input, bytes.into_iter().map(Input::Serial));
            }
        }
    }

    fn is_dragging(&self) -> bool {
        let pressed = self.pressed.lock().unwrap();
        pressed.iter().any(|p| matches!(p, Pressed::Button(_)))
    }

    fn move_pointer(&self, image: Rect, position: Pos2) {
        let (x, y) = locate(image, position);
        self.send(Input::Move(x, y));
    }

    fn scroll(&self, unit: MouseWheelUnit, delta: Vec2) {
        const POINTS_PER_NOTCH: f32 = 40.0;
        let notches = match unit {
            MouseWheelUnit::Point => delta / POINTS_PER_NOTCH,
            MouseWheelUnit::Line | MouseWheelUnit::Page => delta,
        };
        let mut scrolled = self.scrolled.lock().unwrap();
        let total = *scrolled + notches;
        let whole = Vec2::new(total.x.trunc(), total.y.trunc());
        *scrolled = total - whole;
        if whole != Vec2::ZERO {
            // Les deux systèmes comptent l'horizontale en sens inverse.
            self.send(Input::Scroll(-whole.x as i32, whole.y as i32));
        }
    }
}

fn message(input: Pressed, down: bool) -> Input {
    match input {
        Pressed::Key(code) => Input::Key(code, down),
        Pressed::Button(button) => Input::Button(button, down),
    }
}

/// Lignes qui diffèrent, de la première à la dernière : `None` s'il n'y en a pas,
/// `Some(None)` si l'image a changé de taille.
fn changed_rows(old: &Image, new: &Image) -> Option<Option<Range<usize>>> {
    if (old.width, old.height) != (new.width, new.height) {
        return Some(None);
    }
    let row_len = new.width as usize * 4;
    if row_len == 0 {
        return None;
    }
    let rows = || {
        let old = old.pixels.chunks_exact(row_len);
        old.zip(new.pixels.chunks_exact(row_len))
    };
    let first = rows().position(|(old, new)| old != new)?;
    let last = rows().rposition(|(old, new)| old != new)?;
    Some(Some(first..last + 1))
}

/// Convertit ces lignes de l'image.
fn convert(image: &Image, rows: Range<usize>) -> ColorImage {
    let row_len = image.width as usize * 4;
    let bytes = &image.pixels[rows.start * row_len..rows.end * row_len];
    let (pixels, _) = bytes.as_chunks::<4>();
    let colors = pixels
        .iter()
        .map(|&[blue, green, red, _]| Color32::from_rgb(red, green, blue))
        .collect();
    ColorImage::new([image.width as usize, rows.len()], colors)
}

/// Plus grande place sans déformer l'image, de `size` pixels. Un léger
/// agrandissement la rendrait floue pour rien : elle reste alors à sa taille.
fn fit(size: Vec2, area: Rect, pixels_per_point: f32) -> Rect {
    const NOT_WORTH_IT: std::ops::Range<f32> = 1.0..1.25;
    let native = size / pixels_per_point;
    let scale = (area.size() / native).min_elem();
    let scale = if NOT_WORTH_IT.contains(&scale) {
        1.0
    } else {
        scale
    };
    let place = Rect::from_center_size(area.center(), native * scale);
    // Sur un pixel entier, sinon l'image est floue même à sa taille.
    let corner = (place.min.to_vec2() * pixels_per_point).round() / pixels_per_point;
    Rect::from_min_size(corner.to_pos2(), place.size())
}

/// Position envoyée à la VM ; hors de l'image, le bord le plus proche.
fn locate(image: Rect, position: Pos2) -> (i32, i32) {
    let ratio = ((position - image.min) / image.size()).clamp(Vec2::ZERO, Vec2::splat(1.0));
    let scale = |ratio: f32| (ratio * Pointer::MAX as f32).round() as i32;
    (scale(ratio.x), scale(ratio.y))
}

#[cfg(test)]
mod tests {
    use eframe::egui::vec2;

    use super::*;

    #[test]
    fn image_keeps_its_shape_and_stays_sharp() {
        let area = Rect::from_min_size(pos2(10.0, 10.0), vec2(1100.0, 640.0));
        let place = fit(vec2(1280.0, 720.0), area, 1.25);
        assert_eq!(place.size(), vec2(1024.0, 576.0));
        let small = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0));
        assert_eq!(
            fit(vec2(1280.0, 720.0), small, 1.0).size(),
            vec2(400.0, 225.0)
        );
    }

    #[test]
    fn pointer_covers_the_whole_image() {
        let image = Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 450.0));
        assert_eq!(locate(image, image.min), (0, 0));
        assert_eq!(locate(image, image.max), (Pointer::MAX, Pointer::MAX));
        assert_eq!(locate(image, pos2(-5.0, 9999.0)), (0, Pointer::MAX));
    }

    #[test]
    fn colors_are_reordered() {
        let image = Image {
            width: 1,
            height: 2,
            pixels: vec![9, 9, 9, 0, 1, 2, 3, 0],
        };
        let image = convert(&image, 1..2);
        assert_eq!(image.pixels(), [Color32::from_rgb(3, 2, 1)]);
    }

    #[test]
    fn only_changed_rows_are_kept() {
        let old = Image {
            width: 2,
            height: 4,
            pixels: vec![0; 32],
        };
        let mut new = old.clone();
        assert_eq!(changed_rows(&old, &new), None);
        new.pixels[9] = 1;
        assert_eq!(changed_rows(&old, &new), Some(Some(1..2)));
        new.pixels[31] = 1;
        assert_eq!(changed_rows(&old, &new), Some(Some(1..4)));
        new.width = 4;
        new.height = 2;
        assert_eq!(changed_rows(&old, &new), Some(None));
        assert_eq!(changed_rows(&Image::default(), &Image::default()), None);
    }
}
