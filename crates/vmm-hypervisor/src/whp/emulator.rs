//! Émulateur d'instructions fourni par Windows (`WinHvEmulation.dll`).
//!
//! Il décode les instructions d'E/S et de MMIO, y compris les formes `rep`,
//! met à jour les registres et fait avancer RIP.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{E_INVALIDARG, S_OK};
use windows_sys::Win32::System::Hypervisor::*;
use windows_sys::core::HRESULT;

use super::VpId;
use super::api::{Api, check};
use crate::{Error, ExitHandler, Result};

/// Bit `EmulationSuccessful` de `WHV_EMULATOR_STATUS`.
const EMULATION_SUCCESSFUL: u32 = 1;

pub struct Emulator {
    api: &'static Api,
    handle: *mut c_void,
}

// SAFETY: l'émulateur n'est lié à aucun thread ; il n'est utilisé que par le
// vCPU qui le possède.
unsafe impl Send for Emulator {}

/// Contexte transmis aux fonctions de rappel, valable le temps d'un appel.
struct Context<'a> {
    vp: &'a VpId,
    handler: &'a dyn ExitHandler,
}

impl Emulator {
    pub fn new(api: &'static Api) -> Result<Self> {
        let callbacks = WHV_EMULATOR_CALLBACKS {
            Size: size_of::<WHV_EMULATOR_CALLBACKS>() as u32,
            Reserved: 0,
            WHvEmulatorIoPortCallback: Some(on_port_io),
            WHvEmulatorMemoryCallback: Some(on_memory),
            WHvEmulatorGetVirtualProcessorRegisters: Some(on_get_registers),
            WHvEmulatorSetVirtualProcessorRegisters: Some(on_set_registers),
            WHvEmulatorTranslateGvaPage: Some(on_translate_gva),
        };
        let mut handle = null_mut();
        // SAFETY: table de rappels complète et emplacement de sortie valide.
        check("WHvEmulatorCreateEmulator", unsafe {
            (api.create_emulator)(&callbacks, &mut handle)
        })?;
        Ok(Self { api, handle })
    }

    pub fn port_io(
        &mut self,
        vp: &VpId,
        handler: &dyn ExitHandler,
        exit: &WHV_VP_EXIT_CONTEXT,
        access: &WHV_X64_IO_PORT_ACCESS_CONTEXT,
    ) -> Result<()> {
        let context = Context { vp, handler };
        let mut status = WHV_EMULATOR_STATUS { AsUINT32: 0 };
        // SAFETY: `context` survit à l'appel, qui est synchrone.
        check("WHvEmulatorTryIoEmulation", unsafe {
            (self.api.try_io)(
                self.handle,
                (&raw const context).cast(),
                exit,
                access,
                &mut status,
            )
        })?;
        check_status(exit.Rip, status)
    }

    pub fn mmio(
        &mut self,
        vp: &VpId,
        handler: &dyn ExitHandler,
        exit: &WHV_VP_EXIT_CONTEXT,
        access: &WHV_MEMORY_ACCESS_CONTEXT,
    ) -> Result<()> {
        let context = Context { vp, handler };
        let mut status = WHV_EMULATOR_STATUS { AsUINT32: 0 };
        // SAFETY: `context` survit à l'appel, qui est synchrone.
        check("WHvEmulatorTryMmioEmulation", unsafe {
            (self.api.try_mmio)(
                self.handle,
                (&raw const context).cast(),
                exit,
                access,
                &mut status,
            )
        })?;
        check_status(exit.Rip, status)
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        // SAFETY: poignée créée par `new` et détruite une seule fois.
        unsafe { (self.api.destroy_emulator)(self.handle) };
    }
}

fn check_status(rip: u64, status: WHV_EMULATOR_STATUS) -> Result<()> {
    // SAFETY: les deux variantes de l'union couvrent les mêmes 32 bits.
    let status = unsafe { status.AsUINT32 };
    if status & EMULATION_SUCCESSFUL != 0 {
        Ok(())
    } else {
        Err(Error::Emulation { rip, status })
    }
}

/// # Safety
///
/// `context` doit être le pointeur vers [`Context`] fourni à l'émulateur.
unsafe fn context<'a>(context: *const c_void) -> &'a Context<'a> {
    // SAFETY: garanti par l'appelant.
    unsafe { &*context.cast::<Context>() }
}

unsafe extern "system" fn on_port_io(
    ctx: *const c_void,
    access: *mut WHV_EMULATOR_IO_ACCESS_INFO,
) -> HRESULT {
    // SAFETY: pointeurs fournis par l'émulateur, valides pendant l'appel.
    let (ctx, access) = unsafe { (context(ctx), &mut *access) };
    let size = usize::from(access.AccessSize);
    let mut bytes = access.Data.to_le_bytes();
    let Some(data) = bytes.get_mut(..size) else {
        return E_INVALIDARG;
    };
    if access.Direction == 0 {
        ctx.handler.pio_read(access.Port, data);
        access.Data = u32::from_le_bytes(bytes);
    } else {
        ctx.handler.pio_write(access.Port, data);
    }
    S_OK
}

unsafe extern "system" fn on_memory(
    ctx: *const c_void,
    access: *mut WHV_EMULATOR_MEMORY_ACCESS_INFO,
) -> HRESULT {
    // SAFETY: pointeurs fournis par l'émulateur, valides pendant l'appel.
    let (ctx, access) = unsafe { (context(ctx), &mut *access) };
    let Some(data) = access.Data.get_mut(..usize::from(access.AccessSize)) else {
        return E_INVALIDARG;
    };
    if access.Direction == 0 {
        ctx.handler.mem_read(access.GpaAddress, data);
    } else {
        ctx.handler.mem_write(access.GpaAddress, data);
    }
    S_OK
}

unsafe extern "system" fn on_get_registers(
    ctx: *const c_void,
    names: *const WHV_REGISTER_NAME,
    count: u32,
    values: *mut WHV_REGISTER_VALUE,
) -> HRESULT {
    // SAFETY: tableaux de `count` éléments fournis par l'émulateur.
    unsafe {
        let vp = context(ctx).vp;
        let partition = &vp.partition;
        (partition.api.get_registers)(partition.handle, vp.index, names, count, values)
    }
}

unsafe extern "system" fn on_set_registers(
    ctx: *const c_void,
    names: *const WHV_REGISTER_NAME,
    count: u32,
    values: *const WHV_REGISTER_VALUE,
) -> HRESULT {
    // SAFETY: tableaux de `count` éléments fournis par l'émulateur.
    unsafe {
        let vp = context(ctx).vp;
        let partition = &vp.partition;
        (partition.api.set_registers)(partition.handle, vp.index, names, count, values)
    }
}

unsafe extern "system" fn on_translate_gva(
    ctx: *const c_void,
    gva: u64,
    flags: WHV_TRANSLATE_GVA_FLAGS,
    code: *mut WHV_TRANSLATE_GVA_RESULT_CODE,
    gpa: *mut u64,
) -> HRESULT {
    let mut result = WHV_TRANSLATE_GVA_RESULT::default();
    // SAFETY: emplacements de sortie fournis par l'émulateur.
    unsafe {
        let vp = context(ctx).vp;
        let partition = &vp.partition;
        let hr =
            (partition.api.translate_gva)(partition.handle, vp.index, gva, flags, &mut result, gpa);
        if hr >= 0 {
            *code = result.ResultCode;
        }
        hr
    }
}
