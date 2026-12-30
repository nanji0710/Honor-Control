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

pub use registry::SettingsStore;

/// Win32 error code embedded in a `windows::core::Error` (HRESULT_FROM_WIN32).
pub(crate) fn win32_error_code(error: &windows::core::Error) -> u32 {
    let hr = error.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}
