use thiserror::Error;

#[derive(Debug, Error)]
pub enum HypervisorError {
    #[error("L'hyperviseur natif n'est pas disponible sur ce système")]
    NotAvailable,
    #[error("Échec de création de la partition : {0}")]
    PartitionCreation(String),
    #[error("Erreur d'exécution vCPU : {0}")]
    VcpuExecution(String),
}

/// Raison de sortie d'un vCPU vers le VMM (VM-Exit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmExit {
    Halt,
    IoOut { port: u16, data: Vec<u8> },
    IoIn { port: u16, size: u8 },
    MmioWrite { addr: u64, data: Vec<u8> },
    MmioRead { addr: u64, size: u8 },
    Shutdown,
    Unknown,
}

/// Trait d'abstraction multiplateforme (WHP sur Windows, KVM sur Linux, etc.).
pub trait Hypervisor: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_available(&self) -> bool;
}

/// Backend factice permettant de développer et tester l'architecture sur n'importe quel OS.
pub struct MockHypervisor;

impl Hypervisor for MockHypervisor {
    fn name(&self) -> &'static str {
        "MockHypervisor (dev)"
    }

    fn is_available(&self) -> bool {
        true
    }
}
