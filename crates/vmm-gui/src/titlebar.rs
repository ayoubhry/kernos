//! Barre de titre dessinée par l'interface, à la place de celle de Windows.
//!
//! La fenêtre reste une fenêtre Windows ordinaire : ombre, coins arrondis,
//! bords redimensionnables et ancrage sont ceux du système.

use eframe::egui::{
    self, Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportCommand, pos2, vec2,
};

use crate::icons;
use crate::theme::{self, palette};

pub const HEIGHT: f32 = 36.0;
const BUTTON_WIDTH: f32 = 48.0;

pub fn show(ui: &mut Ui) {
    let colors = palette(ui.ctx());
    let ctx = ui.ctx().clone();
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let bar = ui.max_rect();

    // Posée avant les boutons, qui restent donc prioritaires.
    let drag = ui.interact(bar, ui.scope_id().with("titre"), Sense::click_and_drag());
    if drag.double_clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if drag.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }

    let logo = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), Vec2::splat(25.0));
    icons::logo().paint_at(ui, logo);
    ui.painter().text(
        pos2(bar.left() + 51.0, bar.center().y),
        Align2::LEFT_CENTER,
        "Kernos",
        theme::strong(15.5),
        colors.text,
    );

    let resize = if maximized { "Restaurer" } else { "Agrandir" };
    let commands = [
        ("Fermer", ViewportCommand::Close),
        (resize, ViewportCommand::Maximized(!maximized)),
        ("Réduire", ViewportCommand::Minimized(true)),
    ];
    for (index, (name, command)) in commands.into_iter().enumerate() {
        let right = bar.right() - BUTTON_WIDTH * index as f32;
        let rect = Rect::from_min_max(
            pos2(right - BUTTON_WIDTH, bar.top()),
            pos2(right, bar.bottom()),
        );
        let response = ui.interact(rect, ui.scope_id().with(("bouton", index)), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let (fill, line) = match (response.hovered() || response.has_focus(), index) {
            (true, 0) => (Color32::from_rgb(0xC4, 0x2B, 0x1C), Color32::WHITE),
            (true, _) => (colors.hover, colors.text),
            (false, _) => (Color32::TRANSPARENT, colors.text),
        };
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, fill);
        let stroke = Stroke::new(1.3, line);
        let mark = Rect::from_center_size(rect.center(), vec2(11.0, 11.0));
        match index {
            0 => {
                painter.line_segment([mark.left_top(), mark.right_bottom()], stroke);
                painter.line_segment([mark.right_top(), mark.left_bottom()], stroke);
            }
            1 if maximized => {
                // Deux carrés superposés.
                let front =
                    Rect::from_min_max(mark.min + vec2(0.0, 3.0), mark.max - vec2(3.0, 0.0));
                let (left, bottom) = (front.left() + 3.0, front.bottom() - 3.0);
                painter.line_segment([pos2(left, mark.top()), mark.right_top()], stroke);
                painter.line_segment([mark.right_top(), pos2(mark.right(), bottom)], stroke);
                painter.rect_stroke(front, 1.0, stroke, StrokeKind::Middle);
            }
            1 => {
                painter.rect_stroke(mark, 1.0, stroke, StrokeKind::Middle);
            }
            _ => {
                painter.hline(mark.x_range(), mark.center().y, stroke);
            }
        }
        if response.clicked() {
            ctx.send_viewport_cmd(command);
        }
    }
}

/// Retire la barre de titre de Windows en gardant le reste du cadre.
#[cfg(windows)]
pub fn install(window: &impl raw_window_handle::HasWindowHandle) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };

    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else {
        return;
    };
    let hwnd = handle.hwnd.get() as *mut core::ffi::c_void;
    let flags = SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
    // SAFETY: la fenêtre existe et appartient à ce thread ; `frame` ne garde
    // aucune donnée, et Windows l'oublie avec la fenêtre.
    unsafe {
        if SetWindowSubclass(hwnd, Some(native::frame), 1, 0) != 0 {
            SetWindowPos(hwnd, core::ptr::null_mut(), 0, 0, 0, 0, flags);
        }
    }
}

#[cfg(not(windows))]
pub fn install<T>(_: &T) {}

#[cfg(windows)]
mod native {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, HTCLIENT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed, NCCALCSIZE_PARAMS,
        SM_CXPADDEDBORDER, SM_CYSIZEFRAME, WM_NCCALCSIZE, WM_NCHITTEST,
    };

    /// Épaisseur du bord qui sert à redimensionner, en pixels.
    fn border(hwnd: HWND) -> i32 {
        // SAFETY: simples lectures ; une fenêtre invalide donnerait 0.
        unsafe {
            let dpi = GetDpiForWindow(hwnd);
            GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
                + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
        }
    }

    pub unsafe extern "system" fn frame(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        // SAFETY: Windows appelle cette fonction avec les arguments propres à
        // chaque message ; `lparam` désigne ici un `NCCALCSIZE_PARAMS`.
        unsafe {
            if crate::keyboard::handle(message, wparam, lparam) {
                return 0;
            }
            match message {
                WM_NCCALCSIZE if wparam != 0 => {
                    let area = &raw mut (*(lparam as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                    let top = (*area).top;
                    let result = DefSubclassProc(hwnd, message, wparam, lparam);
                    // Agrandie, la fenêtre déborde de l'écran de l'épaisseur du bord.
                    let hidden = if IsZoomed(hwnd) != 0 { border(hwnd) } else { 0 };
                    (*area).top = top + hidden;
                    result
                }
                WM_NCHITTEST => {
                    let result = DefSubclassProc(hwnd, message, wparam, lparam);
                    if result != HTCLIENT as LRESULT || IsZoomed(hwnd) != 0 {
                        return result;
                    }
                    let x = i32::from(lparam as i16);
                    let y = i32::from((lparam >> 16) as i16);
                    let mut rect: RECT = core::mem::zeroed();
                    GetWindowRect(hwnd, &mut rect);
                    let border = border(hwnd);
                    if y >= rect.top + border {
                        result
                    } else if x < rect.left + 2 * border {
                        HTTOPLEFT as LRESULT
                    } else if x >= rect.right - 2 * border {
                        HTTOPRIGHT as LRESULT
                    } else {
                        HTTOP as LRESULT
                    }
                }
                _ => DefSubclassProc(hwnd, message, wparam, lparam),
            }
        }
    }
}
