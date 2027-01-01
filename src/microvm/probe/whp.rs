use super::*;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{ERROR_MOD_NOT_FOUND, FreeLibrary};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

pub(super) fn readings() -> (Reading, Reading) {
    if !cfg!(target_arch = "x86_64") {
        return (
            (Unknown, "The Windows smolvm release requires x64."),
            (Unknown, "Hypervisor access was not tested on this architecture."),
        );
    }
    let dll: Vec<u16> = "WinHvPlatform.dll".encode_utf16().chain([0]).collect();
    // Restrict the search to System32. A missing optional component must not prevent hexu-ui starting.
    let module =
        unsafe { LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        let absent = io::Error::last_os_error().raw_os_error() == Some(ERROR_MOD_NOT_FOUND as i32);
        return (
            if absent {
                (
                    Missing,
                    "Windows Hypervisor Platform could not be loaded. Check Windows Features.",
                )
            } else {
                (Unknown, "The Windows Hypervisor Platform library could not be opened.")
            },
            (Unknown, "Hypervisor access could not be tested without Windows Hypervisor Platform."),
        );
    }
    let result = (|| {
        let (Some(capability), Some(create), Some(set), Some(setup), Some(delete)) = (unsafe {
            (
                GetProcAddress(module, c"WHvGetCapability".as_ptr().cast()),
                GetProcAddress(module, c"WHvCreatePartition".as_ptr().cast()),
                GetProcAddress(module, c"WHvSetPartitionProperty".as_ptr().cast()),
                GetProcAddress(module, c"WHvSetupPartition".as_ptr().cast()),
                GetProcAddress(module, c"WHvDeletePartition".as_ptr().cast()),
            )
        }) else {
            return windows_readings(None, || unreachable!());
        };
        type Handle = *mut c_void;
        // These signatures match WinHvPlatform.h. The capability writes a Windows BOOL.
        let capability: unsafe extern "system" fn(u32, *mut i32, u32, *mut u32) -> i32 =
            unsafe { std::mem::transmute(capability) };
        let create: unsafe extern "system" fn(*mut Handle) -> i32 =
            unsafe { std::mem::transmute(create) };
        let set: unsafe extern "system" fn(Handle, i32, *const u32, u32) -> i32 =
            unsafe { std::mem::transmute(set) };
        let setup: unsafe extern "system" fn(Handle) -> i32 = unsafe { std::mem::transmute(setup) };
        let delete: unsafe extern "system" fn(Handle) -> i32 =
            unsafe { std::mem::transmute(delete) };
        const HYPERVISOR_PRESENT: u32 = 0; // WHvCapabilityCodeHypervisorPresent
        const PROCESSOR_COUNT: i32 = 0x1fff; // WHvPartitionPropertyCodeProcessorCount
        let mut present = 0;
        let status =
            unsafe { capability(HYPERVISOR_PRESENT, &mut present, 4, std::ptr::null_mut()) };
        windows_readings((status == 0).then_some(present != 0), || {
            // Set up an empty partition to check access. No vCPU or guest code is run.
            let mut partition = std::ptr::null_mut();
            let status = unsafe { create(&mut partition) };
            if status != 0 {
                return status as u32;
            }
            let status = unsafe {
                let status = set(partition, PROCESSOR_COUNT, &1u32, 4);
                let status = if status == 0 { setup(partition) } else { status };
                delete(partition);
                status
            };
            status as u32
        })
    })();
    unsafe { FreeLibrary(module) };
    result
}
