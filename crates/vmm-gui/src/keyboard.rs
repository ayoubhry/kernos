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
            let fake = wparam == usize::from(VK_CONTROL) && !extended && alt_gr_follows();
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
