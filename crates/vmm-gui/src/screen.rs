//! Écran d'une VM démarrée par UEFI : image, clavier et souris.

use std::collections::HashSet;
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
use vmm_core::screen::Image;

use crate::session::{Repaint, SharedInput, write};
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

pub struct Screen {
    input: SharedInput,
    /// Le système de la VM écoute le clavier et la souris.
    ready: AtomicBool,
    /// La VM peut changer la taille de son écran.
    resizable: AtomicBool,
    /// Taille de la place disponible, depuis quand, et si la VM la connaît.
    room: Mutex<Option<([u32; 2], Instant, bool)>>,
    /// Image pas encore envoyée à la carte graphique.
    next_image: Mutex<Option<ColorImage>>,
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
            next_image: Mutex::default(),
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

    /// Suit l'image avec `read`, jusqu'à ce que cette fonction échoue parce que
    /// la VM est terminée.
    pub fn watch(
        self: Arc<Self>,
        resizable: bool,
        read: impl Fn(&mut Image) -> bool + Send + 'static,
        repaint: Repaint,
    ) {
        self.resizable.store(resizable, Ordering::Release);
        thread::spawn(move || {
            let mut image = Image::default();
            let mut next = Image::default();
            loop {
                let seen = self.last_seen.lock().unwrap().elapsed() < UNSEEN;
                if !read(&mut next) {
                    return;
                }
                if seen && next != image {
                    *self.next_image.lock().unwrap() = Some(convert(&next));
                    std::mem::swap(&mut image, &mut next);
                    repaint.request();
                }
                thread::sleep(if seen { REFRESH } else { UNSEEN_POLL });
            }
        });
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
        if let Some(image) = self.next_image.lock().unwrap().take() {
            match &mut *texture {
                Some(texture) => texture.set(image, TextureOptions::LINEAR),
                None => {
                    let options = TextureOptions::LINEAR;
                    *texture = Some(ui.ctx().load_texture("ecran", image, options));
                }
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

fn convert(image: &Image) -> ColorImage {
    let (pixels, _) = image.pixels.as_chunks::<4>();
    let colors = pixels
        .iter()
        .map(|&[blue, green, red, _]| Color32::from_rgb(red, green, blue))
        .collect();
    ColorImage::new([image.width as usize, image.height as usize], colors)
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
        let image = convert(&Image {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 0],
        });
        assert_eq!(image.pixels(), [Color32::from_rgb(3, 2, 1)]);
    }
}
