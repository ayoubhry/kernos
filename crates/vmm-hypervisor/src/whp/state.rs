//! État complet d'un processeur virtuel, pour mettre une VM en pause.
//!
//! Suite d'éléments : nature, longueur, puis contenu. Ils se restaurent dans l'ordre
//! où ils ont été enregistrés, qui n'est pas indifférent.

use windows_sys::Win32::System::Hypervisor::*;

use super::api::{StateApi, SynicApi, check};
use super::{Aligned, GENERAL_NAMES, Partition, SPECIAL_NAMES, VpId};
use crate::{Error, Result};

const REGISTERS: u32 = 0;
const XSAVE: u32 = 1;
const APIC: u32 = 2;
/// Suivi du numéro `WHV_VIRTUAL_PROCESSOR_STATE_TYPE`.
const SYNIC: u32 = 3;

/// Les autres registres que tout processeur possède.
const COMMON_NAMES: [WHV_REGISTER_NAME; 20] = [
    WHvX64RegisterCr2,
    WHvX64RegisterCr8,
    WHvX64RegisterDr0,
    WHvX64RegisterDr1,
    WHvX64RegisterDr2,
    WHvX64RegisterDr3,
    WHvX64RegisterDr6,
    WHvX64RegisterDr7,
    WHvX64RegisterApicBase,
    WHvX64RegisterKernelGsBase,
    WHvX64RegisterStar,
    WHvX64RegisterLstar,
    WHvX64RegisterCstar,
    WHvX64RegisterSfmask,
    WHvX64RegisterSysenterCs,
    WHvX64RegisterSysenterEip,
    WHvX64RegisterSysenterEsp,
    WHvX64RegisterPat,
    WHvX64RegisterMsrMtrrDefType,
    WHvX64RegisterXCr0,
];

/// Registres que l'hyperviseur refuse sur certains processeurs, ou à une VM qui
/// n'a pas les fonctions Hyper-V.
const OPTIONAL_NAMES: &[WHV_REGISTER_NAME] = &[
    WHvX64RegisterTscAux,
    WHvX64RegisterTscAdjust,
    WHvX64RegisterSpecCtrl,
    WHvX64RegisterTsxCtrl,
    WHvX64RegisterUmwaitControl,
    WHvX64RegisterXss,
    WHvX64RegisterXfd,
    WHvX64RegisterXfdErr,
    WHvX64RegisterUCet,
    WHvX64RegisterSCet,
    WHvX64RegisterSsp,
    WHvX64RegisterPl0Ssp,
    WHvX64RegisterPl1Ssp,
    WHvX64RegisterPl2Ssp,
    WHvX64RegisterPl3Ssp,
    WHvX64RegisterInterruptSspTableAddr,
    WHvX64RegisterMsrMtrrFix64k00000,
    WHvX64RegisterMsrMtrrFix16k80000,
    WHvX64RegisterMsrMtrrFix16kA0000,
    WHvX64RegisterMsrMtrrFix4kC0000,
    WHvX64RegisterMsrMtrrFix4kC8000,
    WHvX64RegisterMsrMtrrFix4kD0000,
    WHvX64RegisterMsrMtrrFix4kD8000,
    WHvX64RegisterMsrMtrrFix4kE0000,
    WHvX64RegisterMsrMtrrFix4kE8000,
    WHvX64RegisterMsrMtrrFix4kF0000,
    WHvX64RegisterMsrMtrrFix4kF8000,
    // Hyper-V.
    WHvRegisterGuestOsId,
    WHvX64RegisterHypercall,
    WHvRegisterVpAssistPage,
    WHvRegisterReferenceTsc,
    WHvRegisterScontrol,
    WHvRegisterSiefp,
    WHvRegisterSimp,
];

/// À restaurer en dernier : l'échéance se compare au TSC, et un processeur en
/// attente ne doit pas l'être avant d'avoir le reste.
const FINAL_NAMES: [WHV_REGISTER_NAME; 6] = [
    WHvX64RegisterTsc,
    WHvX64RegisterTscDeadline,
    WHvRegisterPendingInterruption,
    WHvRegisterInterruptState,
    WHvRegisterPendingEvent,
    WHvRegisterInternalActivityState,
];

const SYNIC_STATES: [WHV_VIRTUAL_PROCESSOR_STATE_TYPE; 3] = [
    WHvVirtualProcessorStateTypeSynicMessagePage,
    WHvVirtualProcessorStateTypeSynicEventFlagPage,
    WHvVirtualProcessorStateTypeSynicTimerState,
];

/// Plus que n'en demande l'état XSAVE le plus gros, celui d'AMX.
#[repr(C, align(64))]
struct Buffer([u8; 16 << 10]);

pub fn freeze_time(partition: &Partition) -> Result<u64> {
    let api = StateApi::get()?;
    // SAFETY: la partition est valide.
    check("WHvSuspendPartitionTime", unsafe {
        (api.suspend_time)(partition.handle)
    })?;
    let mut time = 0u64;
    let mut written = 0;
    // SAFETY: tampon de la taille annoncée, où tous les octets sont permis.
    check("WHvGetPartitionProperty", unsafe {
        (api.get_partition_property)(
            partition.handle,
            WHvPartitionPropertyCodeReferenceTime,
            (&raw mut time).cast(),
            size_of_val(&time) as u32,
            &mut written,
        )
    })?;
    Ok(time)
}

pub fn save(vp: &VpId) -> Result<Vec<u8>> {
    let api = StateApi::get()?;
    let handle = vp.partition.handle;
    let mut state = Vec::new();

    let core = [&GENERAL_NAMES[..], &SPECIAL_NAMES, &COMMON_NAMES].concat();
    push_registers(&mut state, &core, vp)?;
    for index in 0..16 {
        let names = [
            WHvX64RegisterMsrMtrrPhysBase0 + index,
            WHvX64RegisterMsrMtrrPhysMask0 + index,
        ];
        push_optional(&mut state, &names, vp);
    }
    for name in OPTIONAL_NAMES {
        push_optional(&mut state, &[*name], vp);
    }
    for index in 0..16 {
        push_optional(&mut state, &[WHvRegisterSint0 + index], vp);
    }

    let mut buffer = Box::new(Buffer([0; _]));
    let mut len = 0;
    let size = size_of::<Buffer>() as u32;
    // SAFETY: tampon de la taille annoncée, pour les trois appels.
    check("WHvGetVirtualProcessorXsaveState", unsafe {
        (api.get_xsave)(
            handle,
            vp.index,
            buffer.0.as_mut_ptr().cast(),
            size,
            &mut len,
        )
    })?;
    push(&mut state, XSAVE, &buffer.0[..len as usize]);
    // SAFETY: voir plus haut.
    check("WHvGetVirtualProcessorInterruptControllerState2", unsafe {
        (api.get_apic)(
            handle,
            vp.index,
            buffer.0.as_mut_ptr().cast(),
            size,
            &mut len,
        )
    })?;
    push(&mut state, APIC, &buffer.0[..len as usize]);
    if let Ok(synic) = SynicApi::get() {
        for kind in SYNIC_STATES {
            // Refusé à une VM sans les fonctions Hyper-V.
            // SAFETY: voir plus haut.
            let result = unsafe {
                (synic.get_state)(
                    handle,
                    vp.index,
                    kind,
                    buffer.0.as_mut_ptr().cast(),
                    size,
                    &mut len,
                )
            };
            if result >= 0 {
                push(&mut state, SYNIC + kind as u32, &buffer.0[..len as usize]);
            }
        }
    }
    for name in FINAL_NAMES {
        push_optional(&mut state, &[name], vp);
    }
    Ok(state)
}

pub fn restore(vp: &VpId, mut state: &[u8]) -> Result<()> {
    let api = StateApi::get()?;
    let handle = vp.partition.handle;
    while !state.is_empty() {
        let kind = take_word(&mut state)?;
        let len = take_word(&mut state)? as usize;
        let content = state.split_off(..len).ok_or(Error::InvalidState)?;
        if kind == REGISTERS {
            set_registers(vp, content)?;
            continue;
        }
        let mut buffer = Box::new(Buffer([0; _]));
        buffer
            .0
            .get_mut(..len)
            .ok_or(Error::InvalidState)?
            .copy_from_slice(content);
        let pointer = buffer.0.as_ptr().cast();
        let len = len as u32;
        // SAFETY: le tampon contient au moins `len` octets, pour les trois appels.
        #[allow(clippy::undocumented_unsafe_blocks)]
        match kind {
            XSAVE => check("WHvSetVirtualProcessorXsaveState", unsafe {
                (api.set_xsave)(handle, vp.index, pointer, len)
            }),
            APIC => check("WHvSetVirtualProcessorInterruptControllerState2", unsafe {
                (api.set_apic)(handle, vp.index, pointer, len)
            }),
            _ => check("WHvSetVirtualProcessorState", unsafe {
                let kind = (kind - SYNIC) as WHV_VIRTUAL_PROCESSOR_STATE_TYPE;
                (SynicApi::get()?.set_state)(handle, vp.index, kind, pointer, len)
            }),
        }?;
    }
    Ok(())
}

fn push(state: &mut Vec<u8>, kind: u32, content: &[u8]) {
    state.extend(kind.to_le_bytes());
    state.extend((content.len() as u32).to_le_bytes());
    state.extend(content);
}

/// Noms, puis valeurs : ces registres seront restaurés en un seul appel.
fn push_registers(state: &mut Vec<u8>, names: &[WHV_REGISTER_NAME], vp: &VpId) -> Result<()> {
    let values = vp.read(names)?;
    let mut content: Vec<u8> = names.iter().flat_map(|name| name.to_le_bytes()).collect();
    for Aligned(value) in &values {
        content.extend(words(value).iter().flat_map(|word| word.to_le_bytes()));
    }
    push(state, REGISTERS, &content);
    Ok(())
}

/// Ces registres ne sont pas enregistrés si l'hyperviseur ne les connaît pas.
fn push_optional(state: &mut Vec<u8>, names: &[WHV_REGISTER_NAME], vp: &VpId) {
    let _ = push_registers(state, names, vp);
}

fn set_registers(vp: &VpId, content: &[u8]) -> Result<()> {
    const NAME: usize = size_of::<WHV_REGISTER_NAME>();
    const VALUE: usize = size_of::<WHV_REGISTER_VALUE>();
    if !content.len().is_multiple_of(NAME + VALUE) {
        return Err(Error::InvalidState);
    }
    let count = content.len() / (NAME + VALUE);
    let (names, values) = content.split_at(count * NAME);
    let names: Vec<_> = names
        .as_chunks()
        .0
        .iter()
        .copied()
        .map(i32::from_le_bytes)
        .collect();
    let values: Vec<_> = values
        .as_chunks::<VALUE>()
        .0
        .iter()
        .map(|value| {
            let word = |i: usize| u32::from_le_bytes([0, 1, 2, 3].map(|j| value[i * 4 + j]));
            Aligned(WHV_REGISTER_VALUE {
                Reg128: WHV_UINT128 {
                    Dword: [0, 1, 2, 3].map(word),
                },
            })
        })
        .collect();
    vp.write(&names, &values).or_else(|error| {
        // La page des appels Hyper-V est commune à toute la VM, et Windows la
        // verrouille : le premier processeur l'a déjà remise en place.
        let same = |(a, b): (&Aligned<_>, &Aligned<_>)| words(&a.0) == words(&b.0);
        match vp.read(&names) {
            Ok(current) if current.iter().zip(&values).all(same) => Ok(()),
            _ => Err(error),
        }
    })
}

fn words(value: &WHV_REGISTER_VALUE) -> [u32; 4] {
    // SAFETY: l'union ne contient que des entiers, tous initialisés.
    unsafe { value.Reg128.Dword }
}

fn take_word(state: &mut &[u8]) -> Result<u32> {
    let word = state.split_off(..4).ok_or(Error::InvalidState)?;
    Ok(u32::from_le_bytes(word.try_into().expect("4 octets")))
}

#[cfg(test)]
mod tests {
    use super::super::Whp;
    use super::*;
    use crate::{Hypervisor, VmConfig};

    #[test]
    #[ignore = "nécessite un hyperviseur actif"]
    fn a_register_locked_for_the_whole_machine_is_restored_once() {
        const ENABLED_AND_LOCKED: u32 = 3;
        let saved = |page: u32| {
            let mut state = Vec::new();
            for (name, value) in [
                (WHvRegisterGuestOsId, 1),
                (WHvX64RegisterHypercall, page << 12 | ENABLED_AND_LOCKED),
            ] {
                let mut content = name.to_le_bytes().to_vec();
                content.extend(u128::from(value).to_le_bytes());
                push(&mut state, REGISTERS, &content);
            }
            state
        };
        let config = VmConfig {
            vcpu_count: 2,
            local_apic: true,
            hyper_v: true,
        };
        let vm = Whp::open().unwrap().create_vm(config).unwrap();
        let mut cpus = [0, 1].map(|index| vm.create_vcpu(index).unwrap());
        cpus[0].restore(&saved(5)).unwrap();
        cpus[1].restore(&saved(5)).unwrap();
        assert!(cpus[1].restore(&saved(6)).is_err());
    }
}
