//! Chargement dynamique de WHP.
//!
//! Une liaison statique empêcherait l'application de démarrer quand la
//! fonctionnalité Windows est désactivée, donc d'expliquer le problème.

use std::ffi::{CString, c_void};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Hypervisor::*;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::core::HRESULT;

use crate::{Error, Result};

const PLATFORM_DLL: &str = "WinHvPlatform.dll";
const EMULATION_DLL: &str = "WinHvEmulation.dll";

type Handle = WHV_PARTITION_HANDLE;

macro_rules! api {
    ($name:ident { $($field:ident = $dll:ident :: $symbol:ident ($($arg:ty),*);)* }) => {
        pub struct $name {
            $(pub $field: unsafe extern "system" fn($($arg),*) -> HRESULT,)*
        }

        impl $name {
            pub fn get() -> Result<&'static Self> {
                static API: OnceLock<$name> = OnceLock::new();
                if let Some(api) = API.get() {
                    return Ok(api);
                }
                let api = Self::load()?;
                Ok(API.get_or_init(|| api))
            }

            fn load() -> Result<Self> {
                Ok(Self {
                    $($field: {
                        let symbol = find_symbol($dll, stringify!($symbol))?;
                        // SAFETY: signature conforme à la déclaration de
                        // `windows-sys` pour ce symbole.
                        unsafe {
                            std::mem::transmute::<
                                unsafe extern "system" fn() -> isize,
                                unsafe extern "system" fn($($arg),*) -> HRESULT,
                            >(symbol)
                        }
                    },)*
                })
            }
        }
    };
}

api! { Api {
    get_capability = PLATFORM_DLL::WHvGetCapability(WHV_CAPABILITY_CODE, *mut c_void, u32, *mut u32);
    create_partition = PLATFORM_DLL::WHvCreatePartition(*mut Handle);
    setup_partition = PLATFORM_DLL::WHvSetupPartition(Handle);
    delete_partition = PLATFORM_DLL::WHvDeletePartition(Handle);
    set_partition_property = PLATFORM_DLL::WHvSetPartitionProperty(Handle, WHV_PARTITION_PROPERTY_CODE, *const c_void, u32);
    map_gpa_range = PLATFORM_DLL::WHvMapGpaRange(Handle, *const c_void, u64, u64, WHV_MAP_GPA_RANGE_FLAGS);
    unmap_gpa_range = PLATFORM_DLL::WHvUnmapGpaRange(Handle, u64, u64);
    create_vp = PLATFORM_DLL::WHvCreateVirtualProcessor(Handle, u32, u32);
    delete_vp = PLATFORM_DLL::WHvDeleteVirtualProcessor(Handle, u32);
    run_vp = PLATFORM_DLL::WHvRunVirtualProcessor(Handle, u32, *mut c_void, u32);
    cancel_run_vp = PLATFORM_DLL::WHvCancelRunVirtualProcessor(Handle, u32, u32);
    get_vp_counters = PLATFORM_DLL::WHvGetVirtualProcessorCounters(Handle, u32, WHV_PROCESSOR_COUNTER_SET, *mut c_void, u32, *mut u32);
    get_registers = PLATFORM_DLL::WHvGetVirtualProcessorRegisters(Handle, u32, *const WHV_REGISTER_NAME, u32, *mut WHV_REGISTER_VALUE);
    set_registers = PLATFORM_DLL::WHvSetVirtualProcessorRegisters(Handle, u32, *const WHV_REGISTER_NAME, u32, *const WHV_REGISTER_VALUE);
    request_interrupt = PLATFORM_DLL::WHvRequestInterrupt(Handle, *const WHV_INTERRUPT_CONTROL, u32);
    translate_gva = PLATFORM_DLL::WHvTranslateGva(Handle, u32, u64, WHV_TRANSLATE_GVA_FLAGS, *mut WHV_TRANSLATE_GVA_RESULT, *mut u64);
    create_emulator = EMULATION_DLL::WHvEmulatorCreateEmulator(*const WHV_EMULATOR_CALLBACKS, *mut *mut c_void);
    destroy_emulator = EMULATION_DLL::WHvEmulatorDestroyEmulator(*const c_void);
    try_io = EMULATION_DLL::WHvEmulatorTryIoEmulation(*const c_void, *const c_void, *const WHV_VP_EXIT_CONTEXT, *const WHV_X64_IO_PORT_ACCESS_CONTEXT, *mut WHV_EMULATOR_STATUS);
    try_mmio = EMULATION_DLL::WHvEmulatorTryMmioEmulation(*const c_void, *const c_void, *const WHV_VP_EXIT_CONTEXT, *const WHV_MEMORY_ACCESS_CONTEXT, *mut WHV_EMULATOR_STATUS);
}}

// À part : un Windows 10 ancien, qui ne les a pas, fait quand même tourner des VM.
api! { StateApi {
    get_partition_property = PLATFORM_DLL::WHvGetPartitionProperty(Handle, WHV_PARTITION_PROPERTY_CODE, *mut c_void, u32, *mut u32);
    suspend_time = PLATFORM_DLL::WHvSuspendPartitionTime(Handle);
    get_apic = PLATFORM_DLL::WHvGetVirtualProcessorInterruptControllerState2(Handle, u32, *mut c_void, u32, *mut u32);
    set_apic = PLATFORM_DLL::WHvSetVirtualProcessorInterruptControllerState2(Handle, u32, *const c_void, u32);
    get_xsave = PLATFORM_DLL::WHvGetVirtualProcessorXsaveState(Handle, u32, *mut c_void, u32, *mut u32);
    set_xsave = PLATFORM_DLL::WHvSetVirtualProcessorXsaveState(Handle, u32, *const c_void, u32);
}}

api! { SynicApi {
    get_state = PLATFORM_DLL::WHvGetVirtualProcessorState(Handle, u32, WHV_VIRTUAL_PROCESSOR_STATE_TYPE, *mut c_void, u32, *mut u32);
    set_state = PLATFORM_DLL::WHvSetVirtualProcessorState(Handle, u32, WHV_VIRTUAL_PROCESSOR_STATE_TYPE, *const c_void, u32);
}}

fn find_symbol(
    dll: &'static str,
    symbol: &'static str,
) -> Result<unsafe extern "system" fn() -> isize> {
    let module = load_system_dll(dll);
    if module.is_null() {
        return Err(Error::PlatformMissing(dll));
    }
    let name = CString::new(symbol).expect("nom de symbole sans octet nul");
    // SAFETY: module valide et jamais déchargé, nom terminé par un octet nul.
    unsafe { GetProcAddress(module, name.as_ptr().cast()) }.ok_or(Error::PlatformMissing(symbol))
}

fn load_system_dll(name: &str) -> HMODULE {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // Recherche limitée à System32 pour écarter une DLL piégée à côté de l'exe.
    // SAFETY: chaîne UTF-16 terminée par un zéro.
    unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
}

pub fn check(call: &'static str, hr: HRESULT) -> Result<()> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(Error::Api {
            call,
            code: hr as u32,
        })
    }
}
