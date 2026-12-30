//! Windows platform adapters for HonorMagicBook Helper.
//!
//! All unsafe Win32, COM, WMI and registry calls belong in this crate; the
//! public surface exposes safe, typed operations to `honor-app`.

mod com;
pub mod elevation;
pub mod gpu;
pub mod privileged;
pub mod registry;
pub mod sensors;
pub mod shell;
pub mod wmi;
pub mod wmi_events;

pub use registry::SettingsStore;

/// Initializes COM security once for the process before any COM object is
/// created. WMI event subscriptions and sensors need impersonation; calling
/// this before audio/UI probes avoids RPC_E_TOO_LATE leaving default security.
pub fn init_process_security() {
    use std::sync::Once;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoInitializeSecurity, COINIT_MULTITHREADED,
        RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE, EOAC_NONE,
    };
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = CoInitializeSecurity(
            None,
            -1,
            None,
            None,
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
            None,
        );
    });
}

/// Win32 error code embedded in a `windows::core::Error` (HRESULT_FROM_WIN32).
pub(crate) fn win32_error_code(error: &windows::core::Error) -> u32 {
    let hr = error.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}
