//! Abstraction commune au-dessus des hyperviseurs natifs de l'hôte.
//!
//! Le reste du VMM ne connaît que les traits [`Hypervisor`], [`Vm`] et [`Vcpu`].
//! Seul le backend Windows (WHP) existe pour l'instant ; KVM et
//! Hypervisor.framework s'ajouteront derrière [`platform_hypervisor`].

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

mod regs;
#[cfg(all(windows, target_arch = "x86_64"))]
mod whp;

pub use regs::{Regs, Segment, SpecialRegs, Table};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("aucun backend de virtualisation pour ce système d'exploitation")]
    UnsupportedHost,
    #[error(
        "la fonctionnalité « Plateforme de l'hyperviseur Windows » est absente ({0} introuvable)"
    )]
    PlatformMissing(&'static str),
    #[error(
        "l'hyperviseur Windows n'est pas démarré ; vérifiez la virtualisation dans le BIOS/UEFI \
         et « hypervisorlaunchtype » dans bcdedit"
    )]
    HypervisorNotRunning,
    #[error("une VM est déjà active dans ce processus ; Windows n'en accepte qu'une par processus")]
    VmAlreadyActive,
    #[error("{call} a échoué (HRESULT {code:#010x})")]
    Api { call: &'static str, code: u32 },
    #[error("l'état enregistré d'un processeur est illisible")]
    InvalidState,
    #[error("instruction non émulable à RIP={rip:#x} (statut {status:#x})")]
    Emulation { rip: u64, status: u32 },
    #[error("sortie de VM inattendue à RIP={rip:#x} (raison {reason:#x})")]
    UnexpectedExit { rip: u64, reason: i32 },
}

/// Résultat d'une instruction `CPUID`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuidResult {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
}

/// Bloc de RAM hôte à exposer à l'invité.
pub struct GuestRam {
    pub guest_addr: u64,
    pub host_addr: *mut u8,
    pub len: u64,
    /// Propriétaire de l'allocation : le backend le conserve tant que le
    /// mappage existe, ce qui empêche la RAM d'être libérée trop tôt.
    pub owner: Arc<dyn Any + Send + Sync>,
}

/// Traitement des accès de l'invité que le processeur ne résout pas seul.
pub trait ExitHandler {
    fn pio_read(&self, port: u16, data: &mut [u8]);
    fn pio_write(&self, port: u16, data: &[u8]);
    /// Lecture physique. L'adresse peut aussi désigner de la RAM : émuler une
    /// instruction (`rep outsb`, par exemple) oblige à lire ses opérandes.
    fn mem_read(&self, addr: u64, data: &mut [u8]);
    /// Écriture physique, avec la même remarque que [`Self::mem_read`].
    fn mem_write(&self, addr: u64, data: &[u8]);
    /// L'invité a fini de traiter une interruption sur niveau.
    fn end_of_interrupt(&self, vector: u8);
    /// `CPUID` exécuté par le vCPU d'indice `cpu`. `result` contient la
    /// réponse par défaut de l'hyperviseur, à ajuster.
    fn cpuid(&self, cpu: u32, leaf: u32, subleaf: u32, result: &mut CpuidResult);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcpuExit {
    /// Sortie traitée : il suffit de relancer le vCPU.
    Handled,
    Halted,
    /// Triple faute : l'invité est irrécupérable.
    Shutdown,
    Canceled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmConfig {
    pub vcpu_count: u32,
    /// Fournit un APIC local par vCPU. `HLT` attend alors une interruption au
    /// lieu de provoquer [`VcpuExit::Halted`].
    pub local_apic: bool,
    /// Offre à l'invité les horloges de Hyper-V, que Windows préfère à toute
    /// autre. Les registres (MSR) inconnus se lisent alors comme zéro.
    pub hyper_v: bool,
}

/// Fréquences que l'invité ne peut pas mesurer sans horloge de référence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockFrequencies {
    pub tsc_hz: u64,
    pub apic_hz: u64,
}

/// Interruption à livrer aux APIC locaux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupt {
    pub vector: u8,
    pub destination: u8,
    /// Destination logique plutôt que physique.
    pub logical: bool,
    pub lowest_priority: bool,
    /// Sur niveau plutôt que sur front : [`ExitHandler::end_of_interrupt`] en
    /// signale alors la fin.
    pub level: bool,
}

/// Livre des interruptions à l'invité, depuis n'importe quel thread.
pub trait InterruptController: Send + Sync {
    fn request(&self, interrupt: Interrupt) -> Result<()>;
}

pub trait Hypervisor: Send + Sync {
    fn name(&self) -> &'static str;
    fn clock_frequencies(&self) -> Result<ClockFrequencies>;
    fn create_vm(&self, config: VmConfig) -> Result<Box<dyn Vm>>;
}

pub trait Vm: Send + Sync {
    /// # Safety
    ///
    /// `host_addr` doit être aligné sur une page et désigner `len` octets
    /// accessibles en lecture et écriture tant que `owner` est vivant.
    unsafe fn map_ram(&self, ram: GuestRam) -> Result<()>;
    /// Prépare de la RAM que l'invité placera où il veut. Elle est d'abord absente.
    ///
    /// # Safety
    ///
    /// Comme [`Self::map_ram`], dont l'adresse chez l'invité est ici ignorée.
    unsafe fn movable_ram(&self, ram: GuestRam) -> Arc<dyn MovableRam>;
    /// Prépare une zone vide, que l'invité placera où il veut.
    fn card_window(&self) -> Arc<dyn CardWindow>;
    fn create_vcpu(&self, index: u32) -> Result<Box<dyn Vcpu>>;
    /// Utilisable seulement avec [`VmConfig::local_apic`].
    fn interrupt_controller(&self) -> Arc<dyn InterruptController>;
    /// Fige les horloges de l'invité et renvoie son temps de référence, en
    /// centaines de nanosecondes. Elles repartent avec le premier vCPU.
    fn freeze_time(&self) -> Result<u64>;
    /// Fige les horloges sur ce temps. À appeler avant [`Vcpu::restore`].
    fn restore_time(&self, time: u64) -> Result<()>;
}

/// RAM d'une carte, à l'adresse que l'invité lui donne.
pub trait MovableRam: Send + Sync {
    /// `None` la retire.
    fn place(&self, guest_addr: Option<u64>) -> Result<()>;
}

/// Zone d'une carte où l'hôte montre à l'invité des morceaux de sa mémoire.
pub trait CardWindow: MovableRam {
    /// Montre `len` octets à partir de `offset`, sans recouvrir un autre morceau.
    ///
    /// # Safety
    ///
    /// `host_addr` et `len` doivent être alignés sur une page, et désigner de la
    /// mémoire accessible en lecture et écriture jusqu'à la réussite de
    /// [`Self::hide`].
    unsafe fn show(&self, offset: u64, host_addr: *mut u8, len: u64) -> Result<()>;
    /// Retire le morceau montré à partir de `offset`, s'il existe.
    fn hide(&self, offset: u64) -> Result<()>;
}

pub trait Vcpu: Send {
    fn regs(&self) -> Result<Regs>;
    fn set_regs(&mut self, regs: &Regs) -> Result<()>;
    fn special_regs(&self) -> Result<SpecialRegs>;
    fn set_special_regs(&mut self, regs: &SpecialRegs) -> Result<()>;
    /// Exécute l'invité jusqu'à la prochaine sortie.
    fn run(&mut self, handler: &dyn ExitHandler) -> Result<VcpuExit>;
    fn handle(&self) -> Arc<dyn VcpuHandle>;
    /// Tout l'état du processeur, APIC local compris, pour [`Self::restore`].
    /// À appeler après [`Vm::freeze_time`].
    fn save(&self) -> Result<Vec<u8>>;
    fn restore(&mut self, state: &[u8]) -> Result<()>;
}

/// Agit sur un vCPU pendant [`Vcpu::run`], depuis un autre thread.
pub trait VcpuHandle: Send + Sync {
    /// Interrompt [`Vcpu::run`].
    fn cancel(&self) -> Result<()>;
    /// Temps passé par le processeur de l'hôte à exécuter ce vCPU.
    fn runtime(&self) -> Result<Duration>;
}

/// Ouvre l'hyperviseur natif, ou explique pourquoi il est inutilisable.
pub fn platform_hypervisor() -> Result<Box<dyn Hypervisor>> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    return Ok(Box::new(whp::Whp::open()?));
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    return Err(Error::UnsupportedHost);
}
