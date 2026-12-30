//! Host-side Win-key hook service (low-level keyboard hook on its own thread).

use std::sync::{Mutex, OnceLock};

use honor_core::settings::{keys, WinKeyLockMode};
use honor_devices::input::{DefaultWinKeyLockHandler, WinKeyLockService};
use std::sync::Arc;

use crate::log;
use crate::store;

struct SharedService {
    service: Mutex<WinKeyLockService>,
}

static SERVICE: OnceLock<SharedService> = OnceLock::new();

fn shared() -> &'static SharedService {
    SERVICE.get_or_init(|| {
        let mode = store::read_string(keys::WIN_KEY_LOCK_MODE)
            .and_then(|text| WinKeyLockMode::parse(&text))
            .unwrap_or(WinKeyLockMode::Normal);
        let last_disabled = store::read_string(keys::WIN_KEY_LAST_DISABLED_MODE)
            .and_then(|text| WinKeyLockMode::parse(&text))
            .unwrap_or(WinKeyLockMode::BlockAll);
        let toggle = store::bool_default_true(keys::WIN_KEY_TOGGLE_SHORTCUT_ENABLED);
        let mut service =
            WinKeyLockService::new(mode, toggle, last_disabled, Arc::new(DefaultWinKeyLockHandler));
        if let Err(error) = service.start() {
            log::error(&format!("Could not start the Windows key hook: {error}"));
        }
        SharedService {
            service: Mutex::new(service),
        }
    })
}

pub fn init() {
    let _ = shared();
}

pub fn set_mode(mode: WinKeyLockMode) -> Result<(), String> {
    let shared = shared();
    let mut service = shared
        .service
        .lock()
        .map_err(|_| "Windows key service lock poisoned.".to_string())?;
    service
        .set_mode(mode, false)
        .map_err(|error| error.to_string())?;
    store::write_enum(keys::WIN_KEY_LOCK_MODE, mode);
    Ok(())
}

pub fn set_toggle_shortcut(enabled: bool) -> Result<(), String> {
    let shared = shared();
    let mut service = shared
        .service
        .lock()
        .map_err(|_| "Windows key service lock poisoned.".to_string())?;
    service
        .set_toggle_shortcut_enabled(enabled)
        .map_err(|error| error.to_string())?;
    store::write_bool(keys::WIN_KEY_TOGGLE_SHORTCUT_ENABLED, enabled);
    Ok(())
}

#[allow(dead_code)]
pub fn current_mode() -> WinKeyLockMode {
    store::read_string(keys::WIN_KEY_LOCK_MODE)
        .and_then(|text| WinKeyLockMode::parse(&text))
        .unwrap_or(WinKeyLockMode::Normal)
}
