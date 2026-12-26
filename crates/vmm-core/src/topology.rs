//! Topologie annoncée à l'invité : une seule puce, un cœur par vCPU.
//!
//! Par défaut, WHP décrit une puce par vCPU ; or les éditions familiales de
//! Windows n'en utilisent qu'une. Seules les fonctions `CPUID` d'Intel sont
//! traitées.

use vmm_hypervisor::CpuidResult;

const FEATURES: u32 = 1;
const CACHES: u32 = 4;
const TOPOLOGY: u32 = 0xB;
const TOPOLOGY_V2: u32 = 0x1F;

/// La puce contient plusieurs processeurs logiques.
const MULTIPLE_CPUS: u32 = 1 << 28;
const LEVEL_THREAD: u32 = 1 << 8;
const LEVEL_CORE: u32 = 2 << 8;

/// Ajuste la réponse de l'hyperviseur au vCPU `cpu`, parmi `cpus`.
///
/// L'identifiant APIC d'un vCPU est son indice, comme dans la table ACPI.
pub fn describe(cpu: u32, cpus: u32, leaf: u32, subleaf: u32, result: &mut CpuidResult) {
    // Les identifiants d'une puce occupent un nombre entier de bits.
    let ids = cpus.next_power_of_two();
    match leaf {
        FEATURES => {
            result.ebx = result.ebx & !0x00FF_0000 | ids << 16;
            if cpus > 1 {
                result.edx |= MULTIPLE_CPUS;
            } else {
                result.edx &= !MULTIPLE_CPUS;
            }
        }
        // Type nul : fin de la liste des caches.
        CACHES if result.eax & 0x1F != 0 => {
            let level = result.eax >> 5 & 0x7;
            // Le cache de niveau 3 est commun, les autres propres à un cœur.
            let sharing = if level >= 3 { ids } else { 1 };
            result.eax = result.eax & 0x3FFF | (sharing - 1) << 14 | (ids - 1) << 26;
        }
        TOPOLOGY | TOPOLOGY_V2 => {
            let (shift, count, level) = match subleaf {
                0 => (0, 1, LEVEL_THREAD),
                1 => (ids.trailing_zeros(), cpus, LEVEL_CORE),
                _ => (0, 0, 0),
            };
            *result = CpuidResult {
                eax: shift,
                ebx: count,
                ecx: level | subleaf & 0xFF,
                edx: cpu,
            };
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(cpu: u32, cpus: u32, leaf: u32, subleaf: u32, eax: u32) -> CpuidResult {
        let mut result = CpuidResult {
            eax,
            ebx: cpu << 24 | 0x0001_0800,
            ..CpuidResult::default()
        };
        describe(cpu, cpus, leaf, subleaf, &mut result);
        result
    }

    #[test]
    fn every_cpu_is_a_core_of_one_package() {
        for cpus in 1..=crate::MAX_CPUS {
            for cpu in 0..cpus {
                let thread = ask(cpu, cpus, TOPOLOGY, 0, 0);
                let core = ask(cpu, cpus, TOPOLOGY, 1, 0);
                assert_eq!((thread.eax, thread.ebx, thread.ecx), (0, 1, 0x100));
                assert_eq!((core.ebx, core.ecx, core.edx), (cpus, 0x201, cpu));
                // Même numéro de puce pour tous.
                assert_eq!(core.edx >> core.eax, 0);
                // Un niveau nul termine la liste.
                assert_eq!(ask(cpu, cpus, TOPOLOGY, 2, 0).ebx, 0);
            }
        }
    }

    #[test]
    fn older_leaves_agree() {
        let features = ask(2, 6, FEATURES, 0, 0);
        assert_eq!(features.ebx, 0x0208_0800);
        assert_ne!(features.edx & MULTIPLE_CPUS, 0);
        assert_eq!(ask(0, 1, FEATURES, 0, 0).edx & MULTIPLE_CPUS, 0);
        // Données de niveau 1, puis cache unifié de niveau 3.
        assert_eq!(ask(0, 6, CACHES, 0, 0x121).eax, 7 << 26 | 0x121);
        assert_eq!(ask(0, 6, CACHES, 3, 0x163).eax, 7 << 26 | 7 << 14 | 0x163);
        assert_eq!(ask(0, 6, CACHES, 4, 0).eax, 0);
    }
}
