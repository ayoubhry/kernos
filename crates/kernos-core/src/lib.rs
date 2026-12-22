use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// État actuel du cycle de vie d'une machine virtuelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VmState {
    #[default]
    Stopped,
    Starting,
    Running,
    Paused,
    Error,
}

/// Type de firmware utilisé au démarrage de la VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FirmwareType {
    #[default]
    Uefi,
    DirectKernel,
}

/// Configuration d'un disque virtuel attaché à la VM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskConfig {
    pub path: PathBuf,
    pub read_only: bool,
}

/// Configuration complète d'une machine virtuelle Kernos.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmConfig {
    pub id: Uuid,
    pub name: String,
    pub vcpus: u32,
    /// Quantité de RAM allouée en mégaoctets (Mo).
    pub memory_mb: u64,
    pub firmware: FirmwareType,
    pub disks: Vec<DiskConfig>,
    pub iso_path: Option<PathBuf>,
}

impl VmConfig {
    pub fn new(name: impl Into<String>, vcpus: u32, memory_mb: u64) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            vcpus: vcpus.max(1),
            memory_mb: memory_mb.max(128),
            firmware: FirmwareType::default(),
            disks: Vec::new(),
            iso_path: None,
        }
    }

    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    pub fn from_toml(content: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_vm_config_toml() {
        let cfg = VmConfig::new("Ubuntu Desktop", 4, 4096);
        let serialized = cfg.to_toml().expect("sérialisation TOML");
        let parsed = VmConfig::from_toml(&serialized).expect("désérialisation TOML");
        assert_eq!(parsed.name, "Ubuntu Desktop");
        assert_eq!(parsed.vcpus, 4);
        assert_eq!(parsed.memory_mb, 4096);
    }
}
