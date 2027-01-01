//! Fenêtre montrant l'écran de la VM, et qui lui envoie clavier et souris.

mod keys;
mod scale;

use std::collections::HashSet;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use softbuffer::Surface;
use vmm_core::screen::Image;
use vmm_core::{Display, Pointer, PointerButton, RunningMachine};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

pub use self::keys::from_scancode as linux_key;
use self::scale::Viewport;
use crate::Resizer;

/// Intervalle entre deux lectures de l'écran, soit environ 60 images par seconde.
const REFRESH: Duration = Duration::from_millis(16);

/// Temps sans changement avant que la VM ne prenne la taille de la fenêtre.
const SETTLED: Duration = Duration::from_millis(250);

/// Affiche la VM jusqu'à ce qu'elle s'arrête. Fermer la fenêtre l'arrête de
/// force, après confirmation. À appeler depuis le thread principal.
pub(crate) fn show(
    running: &RunningMachine,
    display: Display,
    resizer: Option<Resizer>,
) -> anyhow::Result<()> {
    let event_loop = EventLoop::new().context("création de la fenêtre impossible")?;
    let mut screen = Screen {
        running,
        display,
        output: None,
        resizer,
        new_size: None,
        image: Image::default(),
        next_image: Image::default(),
        pressed: HashSet::new(),
        scrolled: (0.0, 0.0),
        next_refresh: Instant::now(),
        error: None,
    };
    event_loop.run_app(&mut screen)?;
    screen.error.map_or(Ok(()), Err)
}

struct Output {
    window: Rc<Window>,
    surface: Surface<Rc<Window>, Rc<Window>>,
}

struct Screen<'a> {
    running: &'a RunningMachine,
    display: Display,
    output: Option<Output>,
    resizer: Option<Resizer>,
    /// Taille de la fenêtre que la VM n'a pas encore, et depuis quand.
    new_size: Option<(PhysicalSize<u32>, Instant)>,
    /// Image affichée, et tampon où lire la suivante.
    image: Image,
    next_image: Image,
    /// Touches et boutons enfoncés dans la VM.
    pressed: HashSet<Pressed>,
    /// Fractions de cran de molette pas encore envoyées.
    scrolled: (f64, f64),
    next_refresh: Instant,
    error: Option<anyhow::Error>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Pressed {
    Key(u16),
    Button(u16),
}

impl Screen<'_> {
    fn open(&self, event_loop: &ActiveEventLoop) -> anyhow::Result<Output> {
        let framebuffer = &self.display.framebuffer;
        let mut size = PhysicalSize::new(framebuffer.width, framebuffer.height);
        if let Some(monitor) = event_loop.primary_monitor() {
            // Laisse de la place à la barre des tâches et au cadre.
            let room = monitor.size();
            let ratio = f64::min(
                f64::from(room.width) * 0.95 / f64::from(size.width),
                f64::from(room.height) * 0.85 / f64::from(size.height),
            );
            if ratio < 1.0 {
                size.width = (f64::from(size.width) * ratio) as u32;
                size.height = (f64::from(size.height) * ratio) as u32;
            }
        }
        let attributes = Window::default_attributes()
            .with_title("Kernos")
            .with_inner_size(size);
        let window = Rc::new(event_loop.create_window(attributes)?);
        let error = |e: softbuffer::SoftBufferError| anyhow!("affichage impossible : {e}");
        let context = softbuffer::Context::new(window.clone()).map_err(error)?;
        let surface = Surface::new(&context, window.clone()).map_err(error)?;
        Ok(Output { window, surface })
    }

    /// Lit l'écran et indique s'il a changé.
    fn refresh(&mut self) -> bool {
        self.display.framebuffer.read(&mut self.next_image);
        if self.next_image == self.image {
            return false;
        }
        std::mem::swap(&mut self.image, &mut self.next_image);
        true
    }

    fn viewport(&self, window: PhysicalSize<u32>) -> Viewport {
        // Pas encore d'image : une forme quelconque, dont rien ne sera dessiné.
        let source = (self.image.width.max(1), self.image.height.max(1));
        Viewport::fit(source, (window.width, window.height))
    }

    /// Donne à la VM la taille de la fenêtre, une fois celle-ci choisie.
    fn follow_window(&mut self) {
        let settled = self.new_size.take_if(|(_, at)| at.elapsed() > SETTLED);
        if let (Some((size, _)), Some(resizer)) = (settled, &self.resizer) {
            resizer.resize(size.width, size.height);
        }
    }

    fn draw(&mut self) -> anyhow::Result<()> {
        let Some(size) = self.output.as_ref().map(|o| o.window.inner_size()) else {
            return Ok(());
        };
        let viewport = self.viewport(size);
        let (Some(output), Some(width), Some(height)) = (
            &mut self.output,
            NonZeroU32::new(size.width),
            NonZeroU32::new(size.height),
        ) else {
            return Ok(()); // fenêtre réduite
        };
        let error = |e: softbuffer::SoftBufferError| anyhow!("affichage impossible : {e}");
        output.surface.resize(width, height).map_err(error)?;
        let mut target = output.surface.buffer_mut().map_err(error)?;
        viewport.draw(&self.image.pixels, &mut target);
        target.present().map_err(error)
    }

    fn key(&mut self, event: &KeyEvent) {
        let pressed = event.state == ElementState::Pressed;
        let keyboard = &self.display.keyboard;
        if !keyboard.is_active() {
            // Le firmware et le chargeur n'écoutent que le port série.
            if pressed && let Some(input) = keys::to_serial(&event.logical_key, &event.text) {
                self.running.control().send_serial(input.as_bytes());
            }
            return;
        }
        // La VM répète elle-même les touches maintenues.
        if let Some(code) = keys::to_linux(event.physical_key).filter(|_| !event.repeat) {
            let code = self.ctrl_alt_end(code, pressed);
            self.set_pressed(Pressed::Key(code), pressed);
        }
    }

    /// Windows garde Ctrl+Alt+Suppr pour lui : Ctrl+Alt+Fin le remplace.
    fn ctrl_alt_end(&self, code: u16, pressed: bool) -> u16 {
        const CTRL: [u16; 2] = [29, 97];
        const ALT: [u16; 2] = [56, 100];
        const END: u16 = 107;
        const DELETE: u16 = 111;
        let held = |code| self.pressed.contains(&Pressed::Key(code));
        let replace = if pressed {
            CTRL.into_iter().any(held) && ALT.into_iter().any(held)
        } else {
            !held(END) && held(DELETE)
        };
        if code == END && replace { DELETE } else { code }
    }

    fn set_pressed(&mut self, input: Pressed, pressed: bool) {
        let changed = if pressed {
            self.pressed.insert(input)
        } else {
            self.pressed.remove(&input)
        };
        if changed {
            self.send(input, pressed);
        }
    }

    fn send(&self, input: Pressed, pressed: bool) {
        match input {
            Pressed::Key(code) => self.display.keyboard.send(code, pressed),
            Pressed::Button(code) => {
                let buttons = [
                    PointerButton::Left,
                    PointerButton::Right,
                    PointerButton::Middle,
                ];
                if let Some(button) = buttons.into_iter().find(|&b| b as u16 == code) {
                    self.display.pointer.button(button, pressed);
                }
            }
        }
    }

    /// Relâche tout : Windows ne signale pas une touche relâchée ailleurs.
    fn release_all(&mut self) {
        for input in std::mem::take(&mut self.pressed) {
            self.send(input, false);
        }
    }

    fn move_pointer(&self, position: PhysicalPosition<f64>) {
        let Some(output) = &self.output else { return };
        let pointer = &self.display.pointer;
        // La VM dessine son propre curseur dès qu'elle connaît la souris.
        let is_drawn = pointer.is_active() && !self.display.touch;
        output.window.set_cursor_visible(!is_drawn);
        let (x, y) = self
            .viewport(output.window.inner_size())
            .locate(position.x, position.y);
        let scale = |ratio: f64| (ratio * f64::from(Pointer::MAX)).round() as i32;
        pointer.move_to(scale(x), scale(y));
    }

    fn scroll(&mut self, delta: MouseScrollDelta) {
        const PIXELS_PER_NOTCH: f64 = 40.0;
        let (x, y) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
            MouseScrollDelta::PixelDelta(p) => (p.x / PIXELS_PER_NOTCH, p.y / PIXELS_PER_NOTCH),
        };
        let total = (self.scrolled.0 + x, self.scrolled.1 + y);
        let notches = (total.0.trunc(), total.1.trunc());
        self.scrolled = (total.0 - notches.0, total.1 - notches.1);
        // Les deux systèmes comptent l'horizontale en sens inverse.
        let pointer = &self.display.pointer;
        pointer.scroll(-notches.0 as i32, notches.1 as i32);
    }

    fn close(&mut self, event_loop: &ActiveEventLoop) {
        self.release_all();
        if !self.running.is_finished() && !confirm_stop() {
            return;
        }
        if let Err(e) = self.running.stop() {
            self.fail(event_loop, e.into());
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.error = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for Screen<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.output.is_none() {
            match self.open(event_loop) {
                Ok(output) => self.output = Some(output),
                Err(error) => self.fail(event_loop, error),
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_finished() {
            event_loop.exit();
            return;
        }
        let now = Instant::now();
        if now >= self.next_refresh {
            self.next_refresh = now + REFRESH;
            self.follow_window();
            let changed = self.refresh();
            if let Some(output) = self.output.as_ref().filter(|_| changed) {
                output.window.request_redraw();
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_refresh));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::RedrawRequested => {
                if let Err(error) = self.draw() {
                    self.fail(event_loop, error);
                }
            }
            WindowEvent::Resized(size) => {
                // Une fenêtre réduite n'a pas de taille.
                if size.width > 0 && size.height > 0 {
                    self.new_size = Some((size, Instant::now()));
                }
                if let Some(output) = &self.output {
                    output.window.request_redraw();
                }
            }
            WindowEvent::CloseRequested => self.close(event_loop),
            WindowEvent::Focused(false) => self.release_all(),
            // Les appuis synthétiques décrivent les touches déjà enfoncées à
            // l'arrivée dans la fenêtre, souvent celles d'un raccourci.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                if !is_synthetic || event.state == ElementState::Released {
                    self.key(&event);
                }
            }
            WindowEvent::CursorMoved { position, .. } => self.move_pointer(position),
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => PointerButton::Left,
                    MouseButton::Right => PointerButton::Right,
                    MouseButton::Middle => PointerButton::Middle,
                    _ => return,
                };
                let pressed = state == ElementState::Pressed;
                self.set_pressed(Pressed::Button(button as u16), pressed);
            }
            WindowEvent::MouseWheel { delta, .. } => self.scroll(delta),
            _ => {}
        }
    }
}

#[cfg(windows)]
fn confirm_stop() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    use windows_sys::w;

    // SAFETY: textes constants terminés par un zéro, sans fenêtre parente.
    let answer = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            w!(
                "Fermer la fenêtre arrête la VM de force, comme une coupure de courant.\n\nL'arrêter maintenant ?"
            ),
            w!("Kernos"),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TASKMODAL | MB_SETFOREGROUND,
        )
    };
    answer == IDYES
}

/// Aucun backend n'existe encore ailleurs que sous Windows.
#[cfg(not(windows))]
fn confirm_stop() -> bool {
    true
}
