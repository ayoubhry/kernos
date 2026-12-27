//! Priorité des threads de la VM auprès de l'hôte.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    #[default]
    Normal,
    /// Juste devant les autres programmes.
    Raised,
    /// Pour un travail bref et régulier.
    Highest,
}

impl Priority {
    /// S'applique au thread qui appelle. Un refus est sans conséquence.
    pub fn apply(self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL,
            };
            let level = match self {
                Self::Normal => THREAD_PRIORITY_NORMAL,
                Self::Raised => THREAD_PRIORITY_ABOVE_NORMAL,
                Self::Highest => THREAD_PRIORITY_HIGHEST,
            };
            // SAFETY: ne concerne que le thread courant, forcément valide.
            unsafe { SetThreadPriority(GetCurrentThread(), level) };
        }
    }
}
