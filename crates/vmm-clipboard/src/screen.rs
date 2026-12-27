//! Taille de l'écran d'une VM Windows, que l'hôte demande.

use std::ptr::null_mut;
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig, SDC_ALLOW_CHANGES, SDC_APPLY, SDC_SAVE_TO_DATABASE,
    SDC_USE_SUPPLIED_DISPLAY_CONFIG, SetDisplayConfig,
};
use windows_sys::Win32::Graphics::Gdi::{
    DEVMODEW, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW,
    EnumDisplaySettingsW,
};

/// Carte de Kernos, quand Windows en a le pilote. Un autre pilote n'a qu'une taille.
const CARD: &str = r"PCI\VEN_1AF4&DEV_1050";
/// Le pilote apprend la nouvelle taille de son côté, parfois un peu après nous.
const ATTEMPTS: u32 = 5;
const INTERVAL: Duration = Duration::from_millis(500);

/// Taille demandée, tant que Windows ne l'a pas prise.
#[derive(Default)]
pub struct Screen {
    wanted: Option<(u32, u32)>,
    attempts: u32,
    next: Option<Instant>,
}

impl Screen {
    pub fn want(&mut self, size: (u32, u32)) {
        *self = Self {
            wanted: Some(size),
            attempts: ATTEMPTS,
            next: None,
        };
    }

    /// À appeler souvent : essaie de temps en temps, jusqu'à ce que Windows accepte.
    pub fn try_apply(&mut self) {
        let Some(size) = self.wanted else {
            return;
        };
        if self.next.is_some_and(|next| Instant::now() < next) {
            return;
        }
        if self.attempts == 0 || current() == Some(size) || !is_our_card() {
            self.wanted = None;
            return;
        }
        apply(size);
        self.attempts -= 1;
        self.next = Some(Instant::now() + INTERVAL);
    }
}

fn current() -> Option<(u32, u32)> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` a la taille annoncée.
    let found = unsafe { EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut mode) };
    (found != 0).then_some((mode.dmPelsWidth, mode.dmPelsHeight))
}

fn is_our_card() -> bool {
    let card = |index| {
        let mut card = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: `card` a la taille annoncée.
        let found = unsafe { EnumDisplayDevicesW(null_mut(), index, &mut card, 0) };
        (found != 0).then_some(card)
    };
    (0..).map_while(card).any(|card| {
        card.StateFlags & DISPLAY_DEVICE_ACTIVE != 0
            && String::from_utf16_lossy(&card.DeviceID).starts_with(CARD)
    })
}

/// Demande cette taille sans la chercher parmi celles que Windows connaît : sa liste
/// ne suit pas celle du pilote.
fn apply((width, height): (u32, u32)) {
    let (mut path_count, mut mode_count) = (0, 0);
    // SAFETY: les tableaux ont les tailles données, que Windows réduit au besoin. Le
    // genre de chaque mode dit quelle partie de l'union il remplit.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count) != 0
        {
            return;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let result = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            null_mut(),
        );
        // La carte n'a qu'un écran.
        let source = paths
            .first()
            .map(|path| path.sourceInfo.Anonymous.modeInfoIdx);
        let source = source.and_then(|index| modes.get_mut(index as usize));
        let (0, Some(source)) = (result, source) else {
            return;
        };
        source.Anonymous.sourceMode.width = width;
        source.Anonymous.sourceMode.height = height;
        SetDisplayConfig(
            path_count,
            paths.as_ptr(),
            mode_count,
            modes.as_ptr(),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
    }
}
