//! Backend Windows Hypervisor Platform.

mod api;
mod emulator;
mod state;

use std::any::Any;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::System::Hypervisor::*;

use self::api::{Api, check};
use self::emulator::Emulator;
use self::state::{freeze_time, restore, save};
use crate::{
    CardWindow, ClockFrequencies, CpuidResult, Error, ExitHandler, GuestRam, Hypervisor, Interrupt,
    InterruptController, MovableRam, Regs, Result, Segment, SpecialRegs, Table, Vcpu, VcpuExit,
    VcpuHandle, Vm, VmConfig,
};

/// Bits `X64CpuidExit` et `X64MsrExit` de `WHV_EXTENDED_VM_EXITS`.
const EXTENDED_EXIT_CPUID: u64 = 1;
const EXTENDED_EXIT_MSR: u64 = 1 << 1;

/// Fonctions Hyper-V offertes à Windows, bits 0 à 11 de
/// `WHV_SYNTHETIC_PROCESSOR_FEATURES` : présence, temps de référence, minuteries
/// et leurs interruptions, fréquences.
const SYNTHETIC_FEATURES: u64 = 0xFFF;

/// `ERROR_VID_PARTITION_ALREADY_EXISTS` : WHP n'associe de la mémoire qu'à une
/// seule partition par processus. Faire tourner plusieurs VM demande donc un
/// processus par VM.
const VID_PARTITION_ALREADY_EXISTS: u32 = 0xC037_0008;

/// Le SDK Windows aligne ces structures sur 16 octets, pas `windows-sys`.
#[repr(C, align(16))]
struct Aligned<T>(T);

pub struct Whp {
    api: &'static Api,
}

impl Whp {
    pub fn open() -> Result<Self> {
        let api = Api::get()?;
        let whp = Self { api };
        if whp.capability::<i32>(WHvCapabilityCodeHypervisorPresent)? == 0 {
            return Err(Error::HypervisorNotRunning);
        }
        Ok(whp)
    }

    fn capability<T: Copy + Default>(&self, code: WHV_CAPABILITY_CODE) -> Result<T> {
        let mut value = T::default();
        let mut written = 0;
        // SAFETY: le tampon fait exactement la taille annoncée, et les types
        // demandés (entiers) acceptent n'importe quels octets.
        check("WHvGetCapability", unsafe {
            (self.api.get_capability)(
                code,
                (&raw mut value).cast(),
                size_of::<T>() as u32,
                &mut written,
            )
        })?;
        Ok(value)
    }
}

impl Hypervisor for Whp {
    fn name(&self) -> &'static str {
        "Windows Hypervisor Platform"
    }

    fn clock_frequencies(&self) -> Result<ClockFrequencies> {
        Ok(ClockFrequencies {
            tsc_hz: self.capability(WHvCapabilityCodeProcessorClockFrequency)?,
            apic_hz: self.capability(WHvCapabilityCodeInterruptClockFrequency)?,
        })
    }

    fn create_vm(&self, config: VmConfig) -> Result<Box<dyn Vm>> {
        let mut handle = 0;
        // SAFETY: `handle` est un emplacement de sortie valide.
        check("WHvCreatePartition", unsafe {
            (self.api.create_partition)(&mut handle)
        })?;
        // À partir d'ici, `Drop` détruit la partition en cas d'erreur.
        let partition = Partition {
            api: self.api,
            handle,
            ram_owners: Mutex::new(Vec::new()),
        };
        partition.set_property(WHvPartitionPropertyCodeProcessorCount, &config.vcpu_count)?;
        if config.local_apic {
            partition.set_property(
                WHvPartitionPropertyCodeLocalApicEmulationMode,
                &WHvX64LocalApicEmulationModeXApic,
            )?;
        }
        let mut exits = EXTENDED_EXIT_CPUID;
        if config.hyper_v {
            exits |= EXTENDED_EXIT_MSR;
            // Nombre de banques, puis première banque.
            let mut features: [u64; 2] =
                self.capability(WHvCapabilityCodeSyntheticProcessorFeaturesBanks)?;
            features[1] &= SYNTHETIC_FEATURES;
            partition.set_property(
                WHvPartitionPropertyCodeSyntheticProcessorFeaturesBanks,
                &features,
            )?;
        }
        partition.set_property(WHvPartitionPropertyCodeExtendedVmExits, &exits)?;
        // SAFETY: la partition est valide et pas encore initialisée.
        check("WHvSetupPartition", unsafe {
            (self.api.setup_partition)(handle)
        })?;
        Ok(Box::new(WhpVm(Arc::new(partition))))
    }
}

struct Partition {
    api: &'static Api,
    handle: WHV_PARTITION_HANDLE,
    ram_owners: Mutex<Vec<Arc<dyn Any + Send + Sync>>>,
}

impl Partition {
    fn set_property<T: Copy>(&self, code: WHV_PARTITION_PROPERTY_CODE, value: &T) -> Result<()> {
        // SAFETY: le tampon et sa taille proviennent de la même valeur.
        check("WHvSetPartitionProperty", unsafe {
            (self.api.set_partition_property)(
                self.handle,
                code,
                (&raw const *value).cast(),
                size_of::<T>() as u32,
            )
        })
    }
}

impl Drop for Partition {
    fn drop(&mut self) {
        // La partition disparaît avant `ram_owners`, donc avant la RAM mappée.
        // SAFETY: les vCPUs tiennent un `Arc<Partition>` : il n'en reste aucun.
        unsafe { (self.api.delete_partition)(self.handle) };
    }
}

/// Voir [`Vm::movable_ram`].
struct WhpMovableRam {
    partition: Arc<Partition>,
    ram: GuestRam,
    placed: Mutex<Option<u64>>,
}

// SAFETY: `host_addr` n'est jamais lu ici, seulement transmis à l'hyperviseur.
unsafe impl Send for WhpMovableRam {}
// SAFETY: idem.
unsafe impl Sync for WhpMovableRam {}

impl MovableRam for WhpMovableRam {
    fn place(&self, guest_addr: Option<u64>) -> Result<()> {
        let mut placed = self.placed.lock().unwrap();
        if *placed == guest_addr {
            return Ok(());
        }
        let Partition { api, handle, .. } = &*self.partition;
        if let Some(old) = placed.take() {
            // SAFETY: cette plage a été mappée par l'appel précédent.
            check("WHvUnmapGpaRange", unsafe {
                (api.unmap_gpa_range)(*handle, old, self.ram.len)
            })?;
        }
        if let Some(new) = guest_addr {
            let flags = WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite;
            // SAFETY: validité garantie par l'appelant de `movable_ram` ; la
            // partition garde un propriétaire de cette RAM.
            check("WHvMapGpaRange", unsafe {
                (api.map_gpa_range)(*handle, self.ram.host_addr.cast(), new, self.ram.len, flags)
            })?;
            *placed = guest_addr;
        }
        Ok(())
    }
}

/// Voir [`Vm::card_window`].
struct WhpCardWindow {
    partition: Arc<Partition>,
    state: Mutex<WindowState>,
}

#[derive(Default)]
struct WindowState {
    base: Option<u64>,
    parts: Vec<Part>,
}

struct Part {
    offset: u64,
    host_addr: *mut u8,
    len: u64,
    /// Adresse chez l'invité, si elle y est associée.
    placed: Option<u64>,
}

// SAFETY: `host_addr` n'est jamais lu ici, seulement transmis à l'hyperviseur.
unsafe impl Send for Part {}

impl Part {
    fn place(&mut self, partition: &Partition, guest_addr: Option<u64>) -> Result<()> {
        if self.placed == guest_addr {
            return Ok(());
        }
        let Partition { api, handle, .. } = partition;
        if let Some(old) = self.placed {
            // SAFETY: cette plage a été associée par un appel précédent.
            check("WHvUnmapGpaRange", unsafe {
                (api.unmap_gpa_range)(*handle, old, self.len)
            })?;
            self.placed = None;
        }
        if let Some(new) = guest_addr {
            let flags = WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite;
            // SAFETY: validité garantie par l'appelant de `show`.
            check("WHvMapGpaRange", unsafe {
                (api.map_gpa_range)(*handle, self.host_addr.cast(), new, self.len, flags)
            })?;
            self.placed = guest_addr;
        }
        Ok(())
    }
}

impl MovableRam for WhpCardWindow {
    fn place(&self, guest_addr: Option<u64>) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let WindowState { base, parts } = &mut *state;
        if *base == guest_addr {
            return Ok(());
        }
        *base = guest_addr;
        let mut result = Ok(());
        for part in parts {
            let addr = guest_addr.map(|base| base + part.offset);
            result = result.and(part.place(&self.partition, addr));
        }
        result
    }
}

impl CardWindow for WhpCardWindow {
    unsafe fn show(&self, offset: u64, host_addr: *mut u8, len: u64) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let mut part = Part {
            offset,
            host_addr,
            len,
            placed: None,
        };
        part.place(&self.partition, state.base.map(|base| base + offset))?;
        state.parts.push(part);
        Ok(())
    }

    fn hide(&self, offset: u64) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let found = state.parts.iter().position(|part| part.offset == offset);
        if let Some(index) = found {
            state.parts[index].place(&self.partition, None)?;
            state.parts.swap_remove(index);
        }
        Ok(())
    }
}

struct WhpVm(Arc<Partition>);

impl Vm for WhpVm {
    unsafe fn map_ram(&self, ram: GuestRam) -> Result<()> {
        let flags = WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute;
        // SAFETY: validité de la plage garantie par l'appelant ; `owner` la
        // maintient en vie jusqu'à la destruction de la partition.
        check("WHvMapGpaRange", unsafe {
            (self.0.api.map_gpa_range)(
                self.0.handle,
                ram.host_addr.cast(),
                ram.guest_addr,
                ram.len,
                flags,
            )
        })
        .map_err(|e| match e {
            Error::Api {
                code: VID_PARTITION_ALREADY_EXISTS,
                ..
            } => Error::VmAlreadyActive,
            e => e,
        })?;
        self.0.ram_owners.lock().unwrap().push(ram.owner);
        Ok(())
    }

    unsafe fn movable_ram(&self, ram: GuestRam) -> Arc<dyn MovableRam> {
        self.0.ram_owners.lock().unwrap().push(ram.owner.clone());
        Arc::new(WhpMovableRam {
            partition: self.0.clone(),
            ram,
            placed: Mutex::new(None),
        })
    }

    fn card_window(&self) -> Arc<dyn CardWindow> {
        Arc::new(WhpCardWindow {
            partition: self.0.clone(),
            state: Mutex::default(),
        })
    }

    fn create_vcpu(&self, index: u32) -> Result<Box<dyn Vcpu>> {
        let emulator = Emulator::new(self.0.api)?;
        // SAFETY: la partition est initialisée.
        check("WHvCreateVirtualProcessor", unsafe {
            (self.0.api.create_vp)(self.0.handle, index, 0)
        })?;
        Ok(Box::new(WhpVcpu {
            id: VpId {
                partition: self.0.clone(),
                index,
            },
            emulator,
        }))
    }

    fn interrupt_controller(&self) -> Arc<dyn InterruptController> {
        self.0.clone()
    }

    fn freeze_time(&self) -> Result<u64> {
        freeze_time(&self.0)
    }

    fn restore_time(&self, time: u64) -> Result<()> {
        freeze_time(&self.0)?;
        self.0
            .set_property(WHvPartitionPropertyCodeReferenceTime, &time)
    }
}

impl InterruptController for Partition {
    fn request(&self, interrupt: Interrupt) -> Result<()> {
        // Champs de bits : type (0-7), mode de destination (8-11), puis mode
        // de déclenchement (12-15), 0 pour un front et 1 pour un niveau.
        let kind = if interrupt.lowest_priority {
            WHvX64InterruptTypeLowestPriority
        } else {
            WHvX64InterruptTypeFixed
        };
        let control = WHV_INTERRUPT_CONTROL {
            _bitfield: kind as u64
                | u64::from(interrupt.logical) << 8
                | u64::from(interrupt.level) << 12,
            Destination: interrupt.destination.into(),
            Vector: interrupt.vector.into(),
        };
        // SAFETY: structure complète, de la taille annoncée.
        check("WHvRequestInterrupt", unsafe {
            (self.api.request_interrupt)(
                self.handle,
                &control,
                size_of::<WHV_INTERRUPT_CONTROL>() as u32,
            )
        })
    }
}

/// Désigne un processeur virtuel d'une partition.
#[derive(Clone)]
struct VpId {
    partition: Arc<Partition>,
    index: u32,
}

impl VpId {
    /// Comme [`Self::get`], pour une liste de n'importe quelle taille.
    fn read(&self, names: &[WHV_REGISTER_NAME]) -> Result<Vec<Aligned<WHV_REGISTER_VALUE>>> {
        // SAFETY: une union d'entiers est valide une fois mise à zéro.
        let zero = || Aligned(unsafe { zeroed() });
        let mut values: Vec<_> = names.iter().map(|_| zero()).collect();
        // SAFETY: les deux listes ont la même longueur, et l'alignement n'ajoute
        // aucun octet entre les valeurs.
        check("WHvGetVirtualProcessorRegisters", unsafe {
            (self.partition.api.get_registers)(
                self.partition.handle,
                self.index,
                names.as_ptr(),
                names.len() as u32,
                values.as_mut_ptr().cast(),
            )
        })?;
        Ok(values)
    }

    fn write(
        &self,
        names: &[WHV_REGISTER_NAME],
        values: &[Aligned<WHV_REGISTER_VALUE>],
    ) -> Result<()> {
        assert_eq!(names.len(), values.len());
        // SAFETY: même longueur, comme ci-dessus.
        check("WHvSetVirtualProcessorRegisters", unsafe {
            (self.partition.api.set_registers)(
                self.partition.handle,
                self.index,
                names.as_ptr(),
                names.len() as u32,
                values.as_ptr().cast(),
            )
        })
    }

    fn get<const N: usize>(
        &self,
        names: &[WHV_REGISTER_NAME; N],
    ) -> Result<[WHV_REGISTER_VALUE; N]> {
        // SAFETY: une union d'entiers est valide une fois mise à zéro.
        let mut values: Aligned<[WHV_REGISTER_VALUE; N]> = unsafe { zeroed() };
        // SAFETY: les deux tableaux ont N éléments.
        check("WHvGetVirtualProcessorRegisters", unsafe {
            (self.partition.api.get_registers)(
                self.partition.handle,
                self.index,
                names.as_ptr(),
                N as u32,
                values.0.as_mut_ptr(),
            )
        })?;
        Ok(values.0)
    }

    fn set<const N: usize>(
        &self,
        names: &[WHV_REGISTER_NAME; N],
        values: [WHV_REGISTER_VALUE; N],
    ) -> Result<()> {
        let values = Aligned(values);
        // SAFETY: les deux tableaux ont N éléments.
        check("WHvSetVirtualProcessorRegisters", unsafe {
            (self.partition.api.set_registers)(
                self.partition.handle,
                self.index,
                names.as_ptr(),
                N as u32,
                values.0.as_ptr(),
            )
        })
    }
}

impl VcpuHandle for VpId {
    fn cancel(&self) -> Result<()> {
        // SAFETY: appel autorisé depuis n'importe quel thread.
        check("WHvCancelRunVirtualProcessor", unsafe {
            (self.partition.api.cancel_run_vp)(self.partition.handle, self.index, 0)
        })
    }

    fn runtime(&self) -> Result<Duration> {
        let mut counters = WHV_PROCESSOR_RUNTIME_COUNTERS::default();
        // SAFETY: le tampon et sa taille viennent de la même structure ; appel
        // autorisé depuis n'importe quel thread.
        check("WHvGetVirtualProcessorCounters", unsafe {
            (self.partition.api.get_vp_counters)(
                self.partition.handle,
                self.index,
                WHvProcessorCounterSetRuntime,
                (&raw mut counters).cast(),
                size_of_val(&counters) as u32,
                null_mut(),
            )
        })?;
        Ok(Duration::from_nanos(counters.TotalRuntime100ns * 100))
    }
}

struct WhpVcpu {
    id: VpId,
    emulator: Emulator,
}

impl Drop for WhpVcpu {
    fn drop(&mut self) {
        // SAFETY: `&mut self` prouve que le vCPU n'est pas en cours d'exécution.
        unsafe { (self.id.partition.api.delete_vp)(self.id.partition.handle, self.id.index) };
    }
}

const GENERAL_NAMES: [WHV_REGISTER_NAME; 18] = [
    WHvX64RegisterRax,
    WHvX64RegisterRbx,
    WHvX64RegisterRcx,
    WHvX64RegisterRdx,
    WHvX64RegisterRsi,
    WHvX64RegisterRdi,
    WHvX64RegisterRsp,
    WHvX64RegisterRbp,
    WHvX64RegisterR8,
    WHvX64RegisterR9,
    WHvX64RegisterR10,
    WHvX64RegisterR11,
    WHvX64RegisterR12,
    WHvX64RegisterR13,
    WHvX64RegisterR14,
    WHvX64RegisterR15,
    WHvX64RegisterRip,
    WHvX64RegisterRflags,
];

const SPECIAL_NAMES: [WHV_REGISTER_NAME; 14] = [
    WHvX64RegisterCs,
    WHvX64RegisterDs,
    WHvX64RegisterEs,
    WHvX64RegisterFs,
    WHvX64RegisterGs,
    WHvX64RegisterSs,
    WHvX64RegisterTr,
    WHvX64RegisterLdtr,
    WHvX64RegisterGdtr,
    WHvX64RegisterIdtr,
    WHvX64RegisterCr0,
    WHvX64RegisterCr3,
    WHvX64RegisterCr4,
    WHvX64RegisterEfer,
];

impl Vcpu for WhpVcpu {
    fn regs(&self) -> Result<Regs> {
        // SAFETY: WHP remplit `Reg64` pour tous les registres généraux.
        let v = self.id.get(&GENERAL_NAMES)?.map(|v| unsafe { v.Reg64 });
        let [
            rax,
            rbx,
            rcx,
            rdx,
            rsi,
            rdi,
            rsp,
            rbp,
            r8,
            r9,
            r10,
            r11,
            r12,
            r13,
            r14,
            r15,
            rip,
            rflags,
        ] = v;
        Ok(Regs {
            rax,
            rbx,
            rcx,
            rdx,
            rsi,
            rdi,
            rsp,
            rbp,
            r8,
            r9,
            r10,
            r11,
            r12,
            r13,
            r14,
            r15,
            rip,
            rflags,
        })
    }

    fn set_regs(&mut self, r: &Regs) -> Result<()> {
        let values = [
            r.rax, r.rbx, r.rcx, r.rdx, r.rsi, r.rdi, r.rsp, r.rbp, r.r8, r.r9, r.r10, r.r11,
            r.r12, r.r13, r.r14, r.r15, r.rip, r.rflags,
        ];
        self.id.set(&GENERAL_NAMES, values.map(reg64))
    }

    fn special_regs(&self) -> Result<SpecialRegs> {
        let v = self.id.get(&SPECIAL_NAMES)?;
        // SAFETY: chaque champ lu correspond au registre demandé à cet indice.
        unsafe {
            Ok(SpecialRegs {
                cs: from_segment(&v[0].Segment),
                ds: from_segment(&v[1].Segment),
                es: from_segment(&v[2].Segment),
                fs: from_segment(&v[3].Segment),
                gs: from_segment(&v[4].Segment),
                ss: from_segment(&v[5].Segment),
                tr: from_segment(&v[6].Segment),
                ldtr: from_segment(&v[7].Segment),
                gdtr: from_table(&v[8].Table),
                idtr: from_table(&v[9].Table),
                cr0: v[10].Reg64,
                cr3: v[11].Reg64,
                cr4: v[12].Reg64,
                efer: v[13].Reg64,
            })
        }
    }

    fn set_special_regs(&mut self, r: &SpecialRegs) -> Result<()> {
        // Un seul appel : CR0, CR4 et EFER doivent changer ensemble.
        self.id.set(
            &SPECIAL_NAMES,
            [
                to_segment(&r.cs),
                to_segment(&r.ds),
                to_segment(&r.es),
                to_segment(&r.fs),
                to_segment(&r.gs),
                to_segment(&r.ss),
                to_segment(&r.tr),
                to_segment(&r.ldtr),
                to_table(&r.gdtr),
                to_table(&r.idtr),
                reg64(r.cr0),
                reg64(r.cr3),
                reg64(r.cr4),
                reg64(r.efer),
            ],
        )
    }

    fn run(&mut self, handler: &dyn ExitHandler) -> Result<VcpuExit> {
        // SAFETY: structure C sans invariant, valide une fois mise à zéro.
        let mut exit: Aligned<WHV_RUN_VP_EXIT_CONTEXT> = unsafe { zeroed() };
        // SAFETY: tampon de la taille annoncée ; `&mut self` interdit deux
        // exécutions simultanées du même vCPU.
        check("WHvRunVirtualProcessor", unsafe {
            (self.id.partition.api.run_vp)(
                self.id.partition.handle,
                self.id.index,
                (&raw mut exit.0).cast::<c_void>(),
                size_of::<WHV_RUN_VP_EXIT_CONTEXT>() as u32,
            )
        })?;
        let exit = &exit.0;
        let rip = exit.VpContext.Rip;

        // SAFETY (accès à l'union) : le champ lu est celui qui correspond à
        // `ExitReason`.
        #[allow(clippy::undocumented_unsafe_blocks, non_upper_case_globals)]
        match exit.ExitReason {
            WHvRunVpExitReasonX64IoPortAccess => {
                let access = unsafe { &exit.Anonymous.IoPortAccess };
                self.emulator
                    .port_io(&self.id, handler, &exit.VpContext, access)?;
                Ok(VcpuExit::Handled)
            }
            WHvRunVpExitReasonMemoryAccess => {
                let access = unsafe { &exit.Anonymous.MemoryAccess };
                self.emulator
                    .mmio(&self.id, handler, &exit.VpContext, access)?;
                Ok(VcpuExit::Handled)
            }
            WHvRunVpExitReasonX64Cpuid => {
                let access = unsafe { &exit.Anonymous.CpuidAccess };
                self.cpuid(handler, &exit.VpContext, access)?;
                Ok(VcpuExit::Handled)
            }
            WHvRunVpExitReasonX64MsrAccess => {
                let access = unsafe { &exit.Anonymous.MsrAccess };
                self.unknown_msr(&exit.VpContext, access)?;
                Ok(VcpuExit::Handled)
            }
            WHvRunVpExitReasonX64ApicEoi => {
                let end = unsafe { &exit.Anonymous.ApicEoi };
                handler.end_of_interrupt(end.InterruptVector as u8);
                Ok(VcpuExit::Handled)
            }
            WHvRunVpExitReasonX64Halt => Ok(VcpuExit::Halted),
            WHvRunVpExitReasonCanceled => Ok(VcpuExit::Canceled),
            WHvRunVpExitReasonUnrecoverableException => Ok(VcpuExit::Shutdown),
            reason => Err(Error::UnexpectedExit { rip, reason }),
        }
    }

    fn handle(&self) -> Arc<dyn VcpuHandle> {
        Arc::new(self.id.clone())
    }

    fn save(&self) -> Result<Vec<u8>> {
        save(&self.id)
    }

    fn restore(&mut self, state: &[u8]) -> Result<()> {
        restore(&self.id, state)
    }
}

impl WhpVcpu {
    /// Registre que l'hyperviseur ne gère pas : zéro en lecture, ignoré en
    /// écriture.
    fn unknown_msr(
        &self,
        vp: &WHV_VP_EXIT_CONTEXT,
        access: &WHV_X64_MSR_ACCESS_CONTEXT,
    ) -> Result<()> {
        const IS_WRITE: u32 = 1;
        // SAFETY: les deux variantes de l'union couvrent les mêmes 32 bits.
        let is_write = unsafe { access.AccessInfo.AsUINT32 } & IS_WRITE != 0;
        let next_rip = reg64(next_rip(vp));
        if is_write {
            self.id.set(&[WHvX64RegisterRip], [next_rip])
        } else {
            let names = [WHvX64RegisterRax, WHvX64RegisterRdx, WHvX64RegisterRip];
            self.id.set(&names, [reg64(0), reg64(0), next_rip])
        }
    }

    fn cpuid(
        &self,
        handler: &dyn ExitHandler,
        vp: &WHV_VP_EXIT_CONTEXT,
        access: &WHV_X64_CPUID_ACCESS_CONTEXT,
    ) -> Result<()> {
        let mut result = CpuidResult {
            eax: access.DefaultResultRax as u32,
            ebx: access.DefaultResultRbx as u32,
            ecx: access.DefaultResultRcx as u32,
            edx: access.DefaultResultRdx as u32,
        };
        handler.cpuid(
            self.id.index,
            access.Rax as u32,
            access.Rcx as u32,
            &mut result,
        );

        let next_rip = next_rip(vp);

        self.id.set(
            &[
                WHvX64RegisterRax,
                WHvX64RegisterRbx,
                WHvX64RegisterRcx,
                WHvX64RegisterRdx,
                WHvX64RegisterRip,
            ],
            [
                reg64(result.eax.into()),
                reg64(result.ebx.into()),
                reg64(result.ecx.into()),
                reg64(result.edx.into()),
                reg64(next_rip),
            ],
        )
    }
}

/// Les 4 bits de poids faible donnent la longueur de l'instruction.
fn next_rip(vp: &WHV_VP_EXIT_CONTEXT) -> u64 {
    vp.Rip + u64::from(vp._bitfield & 0xF)
}

fn reg64(value: u64) -> WHV_REGISTER_VALUE {
    // Écrit les 128 bits pour ne laisser aucun octet non initialisé.
    WHV_REGISTER_VALUE {
        Reg128: WHV_UINT128 {
            Dword: [value as u32, (value >> 32) as u32, 0, 0],
        },
    }
}

fn to_segment(s: &Segment) -> WHV_REGISTER_VALUE {
    WHV_REGISTER_VALUE {
        Segment: WHV_X64_SEGMENT_REGISTER {
            Base: s.base,
            Limit: s.limit,
            Selector: s.selector,
            Anonymous: WHV_X64_SEGMENT_REGISTER_0 {
                Attributes: s.attributes,
            },
        },
    }
}

fn from_segment(s: &WHV_X64_SEGMENT_REGISTER) -> Segment {
    Segment {
        base: s.Base,
        limit: s.Limit,
        selector: s.Selector,
        // SAFETY: les deux variantes de l'union couvrent les mêmes 16 bits.
        attributes: unsafe { s.Anonymous.Attributes },
    }
}

fn to_table(t: &Table) -> WHV_REGISTER_VALUE {
    WHV_REGISTER_VALUE {
        Table: WHV_X64_TABLE_REGISTER {
            Pad: [0; 3],
            Limit: t.limit,
            Base: t.base,
        },
    }
}

fn from_table(t: &WHV_X64_TABLE_REGISTER) -> Table {
    Table {
        base: t.Base,
        limit: t.Limit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_values_round_trip() {
        let segment = Segment {
            base: 0x1234_5678_9ABC,
            limit: 0xF_FFFF,
            selector: 0x8,
            attributes: 0xA09B,
        };
        let table = Table {
            base: 0x500,
            limit: 0x17,
        };
        // SAFETY: on relit le champ qui vient d'être écrit.
        unsafe {
            assert_eq!(from_segment(&to_segment(&segment).Segment), segment);
            assert_eq!(from_table(&to_table(&table).Table), table);
            assert_eq!(reg64(0x1122_3344_5566_7788).Reg64, 0x1122_3344_5566_7788);
        }
    }

    /// Tailles fixées par `WinHvPlatformDefs.h`.
    #[test]
    fn abi_sizes_match_the_sdk() {
        assert_eq!(size_of::<WHV_REGISTER_VALUE>(), 16);
        assert_eq!(size_of::<WHV_VP_EXIT_CONTEXT>(), 40);
        assert_eq!(size_of::<WHV_MEMORY_ACCESS_CONTEXT>(), 40);
        assert_eq!(size_of::<WHV_X64_IO_PORT_ACCESS_CONTEXT>(), 96);
        assert_eq!(align_of::<Aligned<WHV_REGISTER_VALUE>>(), 16);
    }
}
