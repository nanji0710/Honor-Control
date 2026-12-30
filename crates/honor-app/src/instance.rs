//! Single-instance mutex and activation event compatible with the C# build.
//!
//! Names are part of the cross-version contract:
//! - mutex `HonorMagicBookHelper.SingleInstance`
//! - event `HonorMagicBookHelper.ActivatePanel`

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};

const MUTEX_NAME: &str = "HonorMagicBookHelper.SingleInstance";
const ACTIVATION_EVENT_NAME: &str = "HonorMagicBookHelper.ActivatePanel";

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct SingleInstanceGuard {
    mutex: HANDLE,
    event: HANDLE,
}

// Win32 handles are process-wide kernel object references; the values are only
// passed to CloseHandle in Drop and WaitForSingleObject in the listener thread.
unsafe impl Send for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.event.is_invalid() {
                let _ = CloseHandle(self.event);
            }
            if !self.mutex.is_invalid() {
                let _ = CloseHandle(self.mutex);
            }
        }
    }
}

/// Attempts to become the tray instance.
///
/// Returns `Ok(Some(guard))` when this process owns the single-instance mutex,
/// `Ok(None)` when another instance exists (it is signaled to show the panel), and
/// an error only for unexpected Win32 failures.
pub fn acquire_or_signal() -> Result<Option<SingleInstanceGuard>, String> {
    unsafe {
        let mutex_name = wide(MUTEX_NAME);
        let mutex = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr()))
            .map_err(|e| format!("CreateMutexW failed: {e}"))?;
        let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if already_exists {
            let _ = CloseHandle(mutex);
            signal_existing();
            return Ok(None);
        }

        let event_name = wide(ACTIVATION_EVENT_NAME);
        let event = CreateEventW(None, false, false, PCWSTR(event_name.as_ptr()))
            .map_err(|e| format!("CreateEventW failed: {e}"))?;
        Ok(Some(SingleInstanceGuard { mutex, event }))
    }
}

fn signal_existing() {
    unsafe {
        let name = wide(ACTIVATION_EVENT_NAME);
        // The C# tray creates the event before this is called; retry briefly at startup.
        for _ in 0..30 {
            if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) {
                let _ = SetEvent(event);
                let _ = CloseHandle(event);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Waits on the activation event and invokes `on_activate`. Runs on a background thread.
pub fn spawn_activation_listener<F>(guard: SingleInstanceGuard, on_activate: F) -> std::thread::JoinHandle<()>
where
    F: Fn() + Send + 'static,
{
    let raw_event = guard.event.0 as isize;
    std::mem::forget(guard);
    std::thread::spawn(move || {
        let event = HANDLE(raw_event as *mut core::ffi::c_void);
        loop {
            let wait = unsafe { WaitForSingleObject(event, u32::MAX) };
            if wait == WAIT_OBJECT_0 {
                on_activate();
            } else {
                break;
            }
        }
    })
}
