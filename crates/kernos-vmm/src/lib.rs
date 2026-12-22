use kernos_core::{VmConfig, VmState};
use kernos_hypervisor::{Hypervisor, HypervisorError};
use tracing::info;

/// Orchestrateur d'une instance de machine virtuelle.
pub struct VirtualMachine<H: Hypervisor> {
    config: VmConfig,
    state: VmState,
    hypervisor: H,
}

impl<H: Hypervisor> VirtualMachine<H> {
    pub fn new(config: VmConfig, hypervisor: H) -> Result<Self, HypervisorError> {
        if !hypervisor.is_available() {
            return Err(HypervisorError::NotAvailable);
        }

        Ok(Self {
            config,
            state: VmState::Stopped,
            hypervisor,
        })
    }

    pub fn config(&self) -> &VmConfig {
        &self.config
    }

    pub fn state(&self) -> VmState {
        self.state
    }

    pub fn start(&mut self) -> Result<(), HypervisorError> {
        info!(
            vm = %self.config.name,
            backend = %self.hypervisor.name(),
            vcpus = self.config.vcpus,
            memory_mb = self.config.memory_mb,
            "Démarrage de la machine virtuelle"
        );
        self.state = VmState::Running;
        Ok(())
    }

    pub fn stop(&mut self) {
        info!(vm = %self.config.name, "Arrêt de la machine virtuelle");
        self.state = VmState::Stopped;
    }
}
