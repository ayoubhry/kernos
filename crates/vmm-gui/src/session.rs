//! Une VM en marche. L'hyperviseur de Windows n'accepte qu'une VM par
//! processus : chacune a donc le sien, relié à l'interface par des tubes.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui::{Context, ViewportId};
use vmm_cli::remote::{Event, Input};
use vmm_core::screen::{self, Area, Image, Revision};

use crate::journal::Journal;
use crate::monitor::{History, Recorder};
use crate::screen::Screen;
use crate::terminal::Terminal;

/// Délai laissé à la VM pour ranger ses disques avant de tuer son processus.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Une pause écrit toute la mémoire de la VM : la tuer avant la fin perdrait tout.
const PAUSE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Écrit par Rust devant l'erreur qui termine un programme.
const ERROR_MARK: &str = "Error: ";

/// Prévient l'interface qu'il y a du nouveau à dessiner.
#[derive(Clone, Default)]
pub struct Repaint {
    ctx: Context,
    /// Fenêtre de la VM concernée.
    window: Option<ViewportId>,
}

impl Repaint {
    /// Laisse à Windows le temps de redessiner la fenêtre principale entre deux
    /// images : il servirait sinon toujours celle d'une VM qui change sans arrêt.
    const WINDOW_INTERVAL: Duration = Duration::from_millis(10);
    /// L'aperçu, réduit, n'a pas besoin de toutes les images de la VM.
    const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);

    pub fn new(ctx: &Context) -> Self {
        Self {
            ctx: ctx.clone(),
            window: None,
        }
    }

    pub fn with_window(&self, window: ViewportId) -> Self {
        Self {
            ctx: self.ctx.clone(),
            window: Some(window),
        }
    }

    pub fn request(&self) {
        // Désignée explicitement : une autre fenêtre peut être en cours de dessin.
        let main = ViewportId::ROOT;
        match self.window {
            Some(window) => {
                self.ctx
                    .request_repaint_after_for(Self::WINDOW_INTERVAL, window);
                self.ctx
                    .request_repaint_after_for(Self::PREVIEW_INTERVAL, main);
            }
            None => self.ctx.request_repaint_of(main),
        }
    }
}

pub type SharedTerminal = Arc<Mutex<Terminal>>;

/// Entrée du processus d'une VM ; la fermer demande son arrêt immédiat.
pub type SharedInput = Arc<Mutex<Option<ChildStdin>>>;

/// Saisie sur le port série d'une VM.
#[derive(Clone)]
pub struct Keys(SharedInput);

impl Keys {
    pub fn send(&self, bytes: &[u8]) {
        write(&self.0, bytes.iter().map(|&byte| Input::Serial(byte)));
    }
}

pub enum Exit {
    PoweredOff,
    Reboot,
    Stopped,
    Paused,
    Failed(String),
}

pub struct Session {
    process: Child,
    input: SharedInput,
    pub terminal: SharedTerminal,
    /// Écran de la VM, si elle en a un.
    pub screen: Option<Arc<Screen>>,
    output: Option<JoinHandle<()>>,
    errors: Option<JoinHandle<String>>,
    pub history: History,
    pub started: Instant,
    stopping_since: Option<Instant>,
    is_pausing: bool,
    /// La VM n'a pas pu se mettre en pause, et continue.
    refused: Arc<AtomicBool>,
}

impl Session {
    /// Lance `boot` avec ces options, dans un nouveau processus. `has_screen`
    /// accompagne l'option `--display`. Les messages de la VM vont au journal.
    pub fn start(
        options: Vec<OsString>,
        has_screen: bool,
        journal: Journal,
        repaint: Repaint,
    ) -> io::Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["boot", "--supervised"])
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console(&mut command);
        let mut process = command.spawn()?;

        let mut stdout = process.stdout.take().expect("sortie redirigée");
        let stderr = process.stderr.take().expect("sortie redirigée");
        let input = Arc::new(Mutex::new(process.stdin.take()));
        let screen = has_screen.then(|| Arc::new(Screen::new(input.clone())));
        let memory = ProcessMemory::of(&process)?;
        let terminal = SharedTerminal::default();
        let output = {
            let (terminal, keys) = (terminal.clone(), Keys(input.clone()));
            let repaint = repaint.clone();
            thread::spawn(move || {
                let mut buffer = [0; 16 * 1024];
                while let Ok(len @ 1..) = stdout.read(&mut buffer) {
                    let reply = terminal.lock().unwrap().process(&buffer[..len]);
                    keys.send(&reply);
                    repaint.request();
                }
                repaint.request();
            })
        };
        let refused = Arc::new(AtomicBool::new(false));
        let mut recorder = Recorder::default();
        let history = recorder.history.clone();
        let errors = {
            let (screen, refused) = (screen.clone(), refused.clone());
            thread::spawn(move || {
                let mut memory = Some(memory);
                let mut text = String::new();
                for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line);
                    match (Event::parse(line.trim_end()), &screen) {
                        (Some(Event::Usage { at, total, memory }), _) => {
                            recorder.record(at, total, memory);
                        }
                        (Some(Event::PauseRefused), _) => {
                            refused.store(true, Ordering::Release);
                            repaint.request();
                        }
                        (Some(event), Some(screen)) => {
                            follow(screen, event, &mut memory, &repaint);
                        }
                        _ => {
                            text.extend([&line, "\n"]);
                            // L'erreur finale est rapportée par `poll`.
                            if !text.contains(ERROR_MARK) && !line.trim().is_empty() {
                                journal.write(&line);
                            }
                        }
                    }
                }
                text
            })
        };
        Ok(Self {
            process,
            input,
            terminal,
            screen,
            output: Some(output),
            errors: Some(errors),
            history,
            started: Instant::now(),
            stopping_since: None,
            is_pausing: false,
            refused,
        })
    }

    pub fn keys(&self) -> Keys {
        Keys(self.input.clone())
    }

    /// Fige la VM dans le fichier donné par l'option `--state`.
    pub fn pause(&mut self) {
        self.is_pausing = true;
        write(&self.input, [Input::Pause]);
    }

    pub fn is_pausing(&self) -> bool {
        self.is_pausing
    }

    /// Vrai une seule fois si la pause demandée n'a pas pu se faire.
    pub fn take_refusal(&mut self) -> bool {
        let refused = self.refused.swap(false, Ordering::AcqRel);
        self.is_pausing &= !refused;
        refused
    }

    fn stop_timeout(&self) -> Duration {
        match self.is_pausing {
            true => PAUSE_TIMEOUT,
            false => STOP_TIMEOUT,
        }
    }

    /// Coupe la VM, comme en débranchant un PC.
    pub fn stop(&mut self) {
        *self.input.lock().unwrap() = None;
        self.stopping_since.get_or_insert_with(Instant::now);
    }

    /// Résultat de la VM, une fois terminée.
    pub fn poll(&mut self) -> Option<Exit> {
        if self
            .stopping_since
            .is_some_and(|since| since.elapsed() > self.stop_timeout())
        {
            let _ = self.process.kill();
        }
        let status = self.process.try_wait().ok()??;
        // Les tubes sont fermés : ces threads se terminent aussitôt.
        if let Some(output) = self.output.take() {
            let _ = output.join();
        }
        let errors = self.errors.take().and_then(|thread| thread.join().ok());
        Some(match status.code() {
            Some(0) => Exit::PoweredOff,
            Some(code) if code == i32::from(vmm_cli::EXIT_REBOOT) => Exit::Reboot,
            Some(code) if code == i32::from(vmm_cli::EXIT_STOPPED) => Exit::Stopped,
            Some(code) if code == i32::from(vmm_cli::EXIT_PAUSED) => Exit::Paused,
            _ if self.stopping_since.is_some() => Exit::Stopped,
            _ => Exit::Failed(error_message(&errors.unwrap_or_default())),
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Fermer l'interface arrête ses VM : aucune ne doit rester orpheline.
        self.stop();
        let deadline = Instant::now() + self.stop_timeout();
        while matches!(self.process.try_wait(), Ok(None)) {
            if Instant::now() > deadline {
                let _ = self.process.kill();
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn follow(
    screen: &Arc<Screen>,
    event: Event,
    memory: &mut Option<ProcessMemory>,
    repaint: &Repaint,
) {
    match event {
        Event::Screen {
            address,
            width,
            height,
            live,
            resizable,
        } => {
            if let Some(memory) = memory.take() {
                let source = ScreenSource {
                    memory,
                    boot: address,
                    boot_size: (width, height),
                    live,
                };
                let screen = screen.clone();
                screen.watch(resizable, source, repaint.clone());
            }
        }
        Event::InputReady(ready) => {
            screen.set_ready(ready);
            repaint.request();
        }
        Event::Usage { .. } | Event::PauseRefused => {}
    }
}

/// Écran d'une VM, lu dans la mémoire de son processus.
pub struct ScreenSource {
    memory: ProcessMemory,
    /// Adresse et taille de l'image du démarrage.
    boot: usize,
    boot_size: (u32, u32),
    /// Adresse de l'image d'un système qui pilote la carte.
    live: usize,
}

impl ScreenSource {
    fn fetch(&self, area: Area, offset: usize, target: &mut [u8]) -> bool {
        let start = match area {
            Area::Boot => self.boot,
            Area::Live => self.live,
        };
        self.memory.read(start + offset, target)
    }

    /// `None` une fois la VM terminée.
    pub fn revision(&self) -> Option<Revision> {
        screen::revision(|area, offset, target| self.fetch(area, offset, target))
    }

    /// Faux une fois la VM terminée.
    pub fn read(&self, image: &mut Image) -> bool {
        screen::read(self.boot_size, image, |area, offset, target| {
            self.fetch(area, offset, target)
        })
    }
}

/// Accès en lecture à la mémoire du processus d'une VM, où se trouve son écran.
struct ProcessMemory(#[cfg(windows)] std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl ProcessMemory {
    fn of(process: &Child) -> io::Result<Self> {
        use std::os::windows::io::AsHandle;
        process.as_handle().try_clone_to_owned().map(Self)
    }

    /// Faux une fois le processus terminé.
    fn read(&self, address: usize, target: &mut [u8]) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;

        // SAFETY: Windows vérifie l'adresse lue dans l'autre processus, et
        // `target` peut recevoir `target.len()` octets.
        unsafe {
            ReadProcessMemory(
                self.0.as_raw_handle(),
                address as *const _,
                target.as_mut_ptr().cast(),
                target.len(),
                core::ptr::null_mut(),
            ) != 0
        }
    }
}

/// Aucun backend n'existe encore ailleurs que sous Windows.
#[cfg(not(windows))]
impl ProcessMemory {
    fn of(_: &Child) -> io::Result<Self> {
        Ok(Self())
    }

    fn read(&self, _: usize, _: &mut [u8]) -> bool {
        false
    }
}

pub fn write(input: &Mutex<Option<ChildStdin>>, messages: impl IntoIterator<Item = Input>) {
    let messages = messages.into_iter().flat_map(|message| message.encode());
    let bytes: Vec<u8> = messages.collect();
    if bytes.is_empty() {
        return;
    }
    if let Some(input) = input.lock().unwrap().as_mut() {
        // Échoue si la VM vient de s'éteindre : `poll` le dira.
        let _ = input.write_all(&bytes).and_then(|()| input.flush());
    }
}

/// Garde le message d'erreur final, sans les messages d'état qui précèdent.
fn error_message(stderr: &str) -> String {
    let start = stderr
        .rfind(ERROR_MARK)
        .map_or(0, |at| at + ERROR_MARK.len());
    let message = stderr[start..].trim();
    if message.is_empty() {
        "le processus de la VM s'est arrêté brutalement".into()
    } else {
        message.into()
    }
}

/// Évite l'apparition d'une fenêtre de console sous Windows.
pub fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_final_error_is_kept() {
        let stderr = "Démarrage de Linux\nError: ouverture impossible\n\nCaused by:\n    refusé\n";
        assert_eq!(
            error_message(stderr),
            "ouverture impossible\n\nCaused by:\n    refusé"
        );
        assert!(error_message("  \n").contains("brutalement"));
    }
}
