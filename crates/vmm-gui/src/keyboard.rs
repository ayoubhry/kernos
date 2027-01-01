//! Clavier donné à l'écran d'une VM.
//!
//! `egui` ne distingue pas toutes les touches (Alt Gr, pavé numérique…) et
//! garde certains raccourcis. Les messages de Windows sont donc pris avant lui.

use std::sync::{Arc, Mutex};

use crate::screen::Screen;

static TARGET: Mutex<Option<Arc<Screen>>> = Mutex::new(None);

/// Donne le clavier à cet écran, ou le rend à l'interface.
pub fn capture(screen: Option<Arc<Screen>>) {
    let mut target = TARGET.lock().unwrap();
    let same = match (&*target, &screen) {
        (Some(old), Some(new)) => Arc::ptr_eq(old, new),
        (old, new) => old.is_none() && new.is_none(),
    };
    if !same {
        if let Some(old) = &*target {
            old.release_all();
        }
        *target = screen;
    }
}

/// Reprend le clavier à cet écran, s'il l'a.
pub fn release(screen: &Arc<Screen>) {
    let target = TARGET.lock().unwrap().clone();
    if target.is_some_and(|target| Arc::ptr_eq(&target, screen)) {
        capture(None);
    }
}

/// Traite un message d'une fenêtre ; vrai si l'interface ne doit pas le voir.
#[cfg(windows)]
pub fn handle(
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_F4};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WM_CHAR, WM_DEADCHAR, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_SYSCHAR, WM_SYSDEADCHAR,
        WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    if message == WM_KILLFOCUS {
        capture(None);
        return false;
    }
    // Avant de prendre le verrou : `PeekMessageW` traite aussi les messages envoyés
    // par Windows (WM_NCHITTEST, WM_KILLFOCUS…), qui rappellent cette fonction.
    let fake = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN)
        && wparam == usize::from(VK_CONTROL)
        && lparam & (1 << 24) == 0
        && alt_gr_follows();
    let target = TARGET.lock().unwrap();
    // Avant le démarrage du système, l'interface traduit les touches pour le
    // port série.
    let Some(screen) = target.as_ref().filter(|screen| screen.is_ready()) else {
        return false;
    };
    let extended = lparam & (1 << 24) != 0;
    let scancode = (lparam >> 16) as u32 & 0xFF | if extended { 0xE000 } else { 0 };
    let code = vmm_cli::linux_key(scancode);
    match message {
        // Alt+F4 ferme la fenêtre de la VM, qui demande confirmation.
        WM_SYSKEYDOWN if wparam == usize::from(VK_F4) => false,
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if let Some(code) = code.filter(|_| !fake) {
                screen.key(code, true);
            }
            true
        }
        // Une touche enfoncée avant la capture appartient à l'interface.
        WM_KEYUP | WM_SYSKEYUP => code.is_some_and(|code| screen.key(code, false)),
        WM_CHAR | WM_DEADCHAR | WM_SYSCHAR | WM_SYSDEADCHAR => true,
        _ => false,
    }
}

/// Windows fait précéder Alt Gr d'un faux Ctrl gauche, au même instant.
#[cfg(windows)]
fn alt_gr_follows() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_MENU;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageTime, MSG, PM_NOREMOVE, PeekMessageW, WM_KEYDOWN, WM_KEYFIRST, WM_KEYLAST,
        WM_SYSKEYDOWN,
    };

    // SAFETY: `next` est valide pendant l'appel, et une structure de zéros est
    // un `MSG` correct.
    unsafe {
        let mut next: MSG = core::mem::zeroed();
        let found = PeekMessageW(
            &mut next,
            core::ptr::null_mut(),
            WM_KEYFIRST,
            WM_KEYLAST,
            PM_NOREMOVE,
        );
        found != 0
            && matches!(next.message, WM_KEYDOWN | WM_SYSKEYDOWN)
            && next.wParam == usize::from(VK_MENU)
            && next.lParam & (1 << 24) != 0
            && next.time == GetMessageTime() as u32
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_WNDPROC, SendMessageW,
        SetWindowLongPtrW, WM_KEYDOWN, WM_NCHITTEST,
    };

    use super::*;

    static CALLED_BACK: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        handle(message, wparam, lparam);
        if message == WM_NCHITTEST {
            CALLED_BACK.store(true, Ordering::Release);
        }
        // SAFETY: arguments donnés par Windows.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    #[test]
    fn left_control_survives_a_message_sent_meanwhile() {
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: la classe existe toujours, et son nom finit par un zéro. La
            // procédure respecte la forme attendue par Windows.
            let window = unsafe {
                let none = std::ptr::null_mut;
                let name = class.as_ptr();
                let window =
                    CreateWindowExW(0, name, name, 0, 0, 0, 9, 9, none(), none(), none(), none());
                let procedure = procedure as *const () as isize;
                SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as _);
                window
            };
            assert!(!window.is_null());
            let screen = Arc::new(Screen::new(Arc::default(), false));
            screen.set_ready(true);
            capture(Some(screen));
            let address = window as usize;
            // SAFETY: au pire, la fenêtre n'existe plus et l'envoi échoue.
            thread::spawn(move || unsafe { SendMessageW(address as HWND, WM_NCHITTEST, 0, 0) });
            while !CALLED_BACK.load(Ordering::Acquire) {
                assert!(handle(WM_KEYDOWN, VK_CONTROL.into(), 0x1D << 16));
            }
            capture(None);
            // SAFETY: fenêtre créée par ce fil.
            unsafe { DestroyWindow(window) };
            done.send(()).unwrap();
        });
        let result = finished.recv_timeout(Duration::from_secs(10));
        result.expect("le clavier s'attend lui-même");
    }
}
