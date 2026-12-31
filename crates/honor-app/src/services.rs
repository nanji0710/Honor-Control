//! HONOR PC Manager service and QiAnXin protection control.
//!
//! Disabling changes start types through the SCM (not the registry, which the
//! SCM ignores), stores the captured start states for restoration and stops
//! the services and their companion processes. All mutating methods are meant
//! to run in the elevated task process.

use std::ffi::c_void;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use honor_core::settings::keys;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD,
    REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, StartServiceW,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_STOP, SERVICE_CHANGE_CONFIG,
    SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO,
    SERVICE_DISABLED, SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS, SERVICE_START,
    SERVICE_START_TYPE, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOPPED,
    SERVICE_STOP_PENDING, SERVICE_RUNNING, SERVICE_START_PENDING, ENUM_SERVICE_TYPE,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

use crate::log;
use crate::store;

const CORE_SERVICES: [&str; 5] = [
    "MBAMainService",
    "GuardService",
    "OSDServer",
    "HnUpdateService",
    "HunterCampService",
];
const SECURITY_SERVICES: [&str; 2] = ["QAXDefender.SDK", "QaxEngManager"];
const SERVICE_AUTO_START: SERVICE_START_TYPE = SERVICE_START_TYPE(2);
// QUERY_CONFIG | CHANGE_CONFIG | QUERY_STATUS | START | STOP | INTERROGATE

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_hklm_value(subkey: &str, name: &str) -> Option<(u32, Vec<u8>)> {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(subkey);
        let status = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        );
        if status != ERROR_SUCCESS {
            return None;
        }
        let value_name = wide(name);
        let mut value_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let query = RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        );
        if query != ERROR_SUCCESS {
            let _ = RegCloseKey(key);
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let query = RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buffer.as_mut_ptr()),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        if query != ERROR_SUCCESS {
            return None;
        }
        buffer.truncate(size as usize);
        Some((value_type.0, buffer))
    }
}

fn read_hklm_dword(subkey: &str, name: &str) -> Option<u32> {
    let (ty, bytes) = read_hklm_value(subkey, name)?;
    if ty != REG_DWORD.0 || bytes.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_hklm_string(subkey: &str, name: &str) -> Option<String> {
    let (ty, bytes) = read_hklm_value(subkey, name)?;
    if ty != REG_SZ.0 {
        return None;
    }
    let mut units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    Some(String::from_utf16_lossy(&units))
}

fn service_key(name: &str) -> String {
    format!(r"SYSTEM\CurrentControlSet\Services\{name}")
}

#[derive(Debug, Clone, Copy)]
pub struct ServiceState {
    pub installed: bool,
    pub running: bool,
    pub disabled: bool,
}

pub fn query_service(name: &str) -> ServiceState {
    let mut installed = false;
    let mut disabled = false;
    if let Some(start) = read_hklm_dword(&service_key(name), "Start") {
        installed = true;
        disabled = start == 4;
    }
    let mut running = false;
    unsafe {
        if let Ok(manager) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) {
            let service_name = wide(name);
            if let Ok(service) = OpenServiceW(manager, PCWSTR(service_name.as_ptr()), SERVICE_QUERY_STATUS) {
                installed = true;
                let mut status = SERVICE_STATUS_PROCESS::default();
                let mut needed = 0u32;
                let mut buffer = std::slice::from_raw_parts_mut(
                    (&mut status as *mut SERVICE_STATUS_PROCESS) as *mut u8,
                    std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
                );
                if QueryServiceStatusEx(
                    service,
                    SC_STATUS_PROCESS_INFO,
                    Some(&mut buffer),
                    &mut needed,
                )
                .is_ok()
                {
                    running = status.dwCurrentState == SERVICE_RUNNING
                        || status.dwCurrentState == SERVICE_START_PENDING;
                }
                let _ = CloseServiceHandle(service);
            }
            let _ = CloseServiceHandle(manager);
        }
    }
    ServiceState {
        installed,
        running,
        disabled,
    }
}

pub fn core_states() -> Vec<ServiceState> {
    CORE_SERVICES.iter().map(|name| query_service(name)).collect()
}

pub fn security_states() -> Vec<ServiceState> {
    SECURITY_SERVICES
        .iter()
        .map(|name| query_service(name))
        .collect()
}

static SERVICE_STATE_CACHE: OnceLock<Mutex<Option<(Vec<ServiceState>, Vec<ServiceState>, Instant)>>> =
    OnceLock::new();

/// Service-manager queries wake SCM and open each service; the UI state poll
/// runs once per second, so share one snapshot for a few seconds and
/// invalidate it explicitly after service commands.
fn cached_states() -> (Vec<ServiceState>, Vec<ServiceState>) {
    let cache = SERVICE_STATE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((core, security, at)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(5) {
                return (core.clone(), security.clone());
            }
        }
    }
    let core = core_states();
    let security = security_states();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((core.clone(), security.clone(), Instant::now()));
    }
    (core, security)
}

pub fn invalidate_state_cache() {
    if let Some(cache) = SERVICE_STATE_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

fn set_start_type(name: &str, start_type: u32, delayed: bool) -> bool {
    unsafe {
        let manager = match OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) {
            Ok(manager) => manager,
            Err(error) => {
                log::error(&format!(
                    "Could not open the service manager to configure {name}: {error}"
                ));
                return false;
            }
        };
        let service_name = wide(name);
        let result = match OpenServiceW(
            manager,
            PCWSTR(service_name.as_ptr()),
            SERVICE_CHANGE_CONFIG | SERVICE_START,
        ) {
            Ok(service) => {
                let changed = match ChangeServiceConfigW(
                    service,
                    ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                    SERVICE_START_TYPE(start_type),
                    SERVICE_ERROR(SERVICE_NO_CHANGE),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                ) {
                    Ok(()) => true,
                    Err(error) => {
                        log::error(&format!(
                            "Could not change the start type of service {name} to {start_type}: {error}"
                        ));
                        false
                    }
                };
                // Delayed auto-start only applies to automatic services. Setting it
                // for a disabled/manual service is rejected by SCM, and clearing an
                // already-off delayed flag is unnecessary; only restore it when needed.
                if changed && start_type == SERVICE_AUTO_START.0 && delayed {
                    let info = SERVICE_DELAYED_AUTO_START_INFO {
                        fDelayedAutostart: true.into(),
                    };
                    if let Err(error) = ChangeServiceConfig2W(
                        service,
                        SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                        Some((&info as *const SERVICE_DELAYED_AUTO_START_INFO) as *const c_void),
                    ) {
                        log::error(&format!(
                            "Could not restore delayed auto-start for service {name}: {error}"
                        ));
                    }
                }
                let _ = CloseServiceHandle(service);
                changed
            }
            Err(error) => {
                log::error(&format!(
                    "Could not open service {name} for configuration: {error}"
                ));
                false
            }
        };
        let _ = CloseServiceHandle(manager);
        result
    }
}

fn service_status(name: &str) -> Option<(u32, u32, bool)> {
    unsafe {
        let manager = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
        let service_name = wide(name);
        let service = OpenServiceW(
            manager,
            PCWSTR(service_name.as_ptr()),
            SERVICE_QUERY_STATUS | SERVICE_STOP | SERVICE_START,
        );
        let result = match service {
            Ok(service) => {
                let mut status = SERVICE_STATUS_PROCESS::default();
                let mut needed = 0u32;
                let mut buffer = std::slice::from_raw_parts_mut(
                    (&mut status as *mut SERVICE_STATUS_PROCESS) as *mut u8,
                    std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
                );
                let query = QueryServiceStatusEx(
                    service,
                    SC_STATUS_PROCESS_INFO,
                    Some(&mut buffer),
                    &mut needed,
                );
                let value = query.ok().map(|()| {
                    (
                        status.dwCurrentState.0,
                        status.dwProcessId,
                        (status.dwControlsAccepted & SERVICE_ACCEPT_STOP) != 0,
                    )
                });
                let _ = CloseServiceHandle(service);
                value
            }
            Err(_) => None,
        };
        let _ = CloseServiceHandle(manager);
        result
    }
}

fn stop_service(name: &str) -> bool {
    unsafe {
        let Ok(manager) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return false;
        };
        let service_name = wide(name);
        let result = match OpenServiceW(manager, PCWSTR(service_name.as_ptr()), SERVICE_STOP | SERVICE_QUERY_STATUS) {
            Ok(service) => {
                let mut status = SERVICE_STATUS::default();
                let stopped = ControlService(
                    service,
                    SERVICE_CONTROL_STOP,
                    &mut status,
                )
                .is_ok();
                let _ = CloseServiceHandle(service);
                stopped
            }
            Err(_) => false,
        };
        let _ = CloseServiceHandle(manager);
        result
    }
}

fn start_service(name: &str) -> bool {
    unsafe {
        let manager = match OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) {
            Ok(manager) => manager,
            Err(error) => {
                log::error(&format!("Could not open the service manager to start {name}: {error}"));
                return false;
            }
        };
        let service_name = wide(name);
        let result = match OpenServiceW(manager, PCWSTR(service_name.as_ptr()), SERVICE_START) {
            Ok(service) => {
                let started = match StartServiceW(service, None) {
                    Ok(()) => true,
                    Err(error) => {
                        // ERROR_SERVICE_ALREADY_RUNNING is not a failure.
                        if error.code().0 != (0x8007_0420u32 as i32) {
                            log::error(&format!("Could not start service {name}: {error}"));
                        }
                        false
                    }
                };
                let _ = CloseServiceHandle(service);
                started
            }
            Err(error) => {
                log::error(&format!("Could not open service {name} to start it: {error}"));
                false
            }
        };
        let _ = CloseServiceHandle(manager);
        result
    }
}

fn wait_stopped(names: &[&str], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let mut pending = false;
        for name in names {
            if let Some((state, _, _)) = service_status(name) {
                if state == SERVICE_STOPPED.0 || state == SERVICE_STOP_PENDING.0 {
                    pending |= state == SERVICE_STOP_PENDING.0;
                } else if state == SERVICE_RUNNING.0 || state == SERVICE_START_PENDING.0 {
                    pending = true;
                }
            }
        }
        if !pending || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Saved start states: `name=start,delayed;name2=...`.
fn read_saved_states() -> Vec<(String, u32, bool)> {
    let Some(raw) = store::read_string(keys::HONOR_SERVICE_START_STATE) else {
        return Vec::new();
    };
    raw.split(';')
        .filter_map(|entry| {
            let (name, rest) = entry.split_once('=')?;
            let mut parts = rest.split(',');
            let start = parts.next()?.parse::<u32>().ok()?;
            let delayed = parts.next().map(|v| v == "1").unwrap_or(false);
            Some((name.to_string(), start, delayed))
        })
        .collect()
}

fn write_saved_states(states: &[(String, u32, bool)]) {
    if states.is_empty() {
        store::delete_value(keys::HONOR_SERVICE_START_STATE);
        return;
    }
    let text = states
        .iter()
        .map(|(name, start, delayed)| format!("{name}={start},{}", if *delayed { "1" } else { "0" }))
        .collect::<Vec<_>>()
        .join(";");
    store::write_string(keys::HONOR_SERVICE_START_STATE, &text);
}

fn record_result(
    target: &str,
    enabled: bool,
    services: usize,
    stopped: usize,
    remaining: usize,
    error: Option<&str>,
) {
    let timestamp = chrono_like_timestamp();
    let text = format!(
        "{timestamp}|{target}|{}|{services}|{stopped}|{remaining}|{}",
        if enabled { 1 } else { 0 },
        error.unwrap_or("").replace('|', "/").replace(['\r', '\n'], " ")
    );
    store::write_string(keys::HONOR_SERVICE_ACTION_RESULT, &text);
}

pub fn last_operation_json() -> Option<serde_json::Value> {
    let raw = store::read_string(keys::HONOR_SERVICE_ACTION_RESULT)?;
    let parts: Vec<&str> = raw.split('|').collect();
    if parts.len() < 5 {
        return None;
    }
    let timestamp = parts[0];
    let enabled = parts[2] == "1";
    let target = parts[1];
    let remaining: i32 = parts
        .get(5)
        .and_then(|value| value.parse().ok())
        .unwrap_or(-1);
    let error = parts.get(6).copied().filter(|text| !text.is_empty());
    let text = if let Some(error) = error {
        error.to_string()
    } else if target == "security" {
        if enabled {
            "QiAnXin protection re-enabled.".to_string()
        } else {
            "QiAnXin protection disabled.".to_string()
        }
    } else if enabled {
        "HONOR services re-enabled.".to_string()
    } else {
        "HONOR services disabled.".to_string()
    };
    let text_key = if error.is_some() {
        ""
    } else if target == "security" {
        if enabled {
            "services.last.qianxinEnabled"
        } else {
            "services.last.qianxinDisabled"
        }
    } else if enabled {
        "services.last.honorEnabled"
    } else {
        "services.last.honorDisabled"
    };
    let time = timestamp
        .split('T')
        .nth(1)
        .map(|part| part.chars().take(5).collect::<String>())
        .unwrap_or_default();
    // `parts[4]` is the count of processes stopped during a successful disable;
    // only an explicit error or leftover processes make the operation a failure.
    let outcome = if operation_failed(error, remaining) {
        "failed"
    } else {
        "applied"
    };
    Some(serde_json::json!({
        "time": time,
        "outcome": outcome,
        "text": text,
        "textKey": text_key,
    }))
}

fn operation_failed(error: Option<&str>, remaining: i32) -> bool {
    error.is_some() || remaining > 0
}

fn chrono_like_timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // RFC 3339-like value is enough for the result record; the UI only shows HH:MM.
    let days = now / 86_400;
    let seconds = now % 86_400;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    // Civil date from days since Unix epoch.
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hours:02}:{minutes:02}:{secs:02}Z")
}

fn parse_image_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").to_string()
    } else if let Some(index) = trimmed.to_ascii_lowercase().find(".exe") {
        trimmed[..index + 4].to_string()
    } else {
        trimmed.to_string()
    };
    if path.starts_with(r"\??\") || path.starts_with(r"\SystemRoot\") {
        return None;
    }
    Some(path)
}

fn installation_root(image_path: &str) -> Option<String> {
    let path = Path::new(image_path);
    let dir = path.parent()?.to_string_lossy().to_string();
    let mut current = Some(Path::new(&dir));
    while let Some(candidate) = current {
        if candidate
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("HONOR"))
        {
            return Some(candidate.to_string_lossy().to_string());
        }
        current = candidate.parent();
    }
    Some(dir)
}

fn service_roots(names: &[&str]) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    for name in names {
        let Some(raw) = read_hklm_string(&service_key(name), "ImagePath") else {
            continue;
        };
        let Some(image) = parse_image_path(&raw) else {
            continue;
        };
        if !Path::new(&image).is_file() {
            continue;
        }
        if let Some(root) = installation_root(&image) {
            if !roots.iter().any(|existing| existing.eq_ignore_ascii_case(&root)) {
                roots.push(root);
            }
        }
    }
    roots
}

fn is_kept_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains(r"\pcmanager\qspublic\")
        || lower.contains(r"\hnlcdenhancement\")
        || lower.contains(r"\driver\")
}

fn path_under(path: &str, roots: &[String]) -> bool {
    let lower = path.to_ascii_lowercase();
    roots.iter().any(|root| {
        let root_lower = root.to_ascii_lowercase();
        lower == root_lower || lower.starts_with(&format!("{root_lower}\\"))
    })
}

fn kill_processes(roots: &[String], known_names: &[&str]) -> (usize, usize) {
    let mut killed = 0usize;
    let mut remaining = 0usize;
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return (0, 0);
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut targets: Vec<(u32, String)> = Vec::new();
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name_len = entry
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
                if entry.th32ProcessID != std::process::id() {
                    let known = known_names
                        .iter()
                        .any(|known| exe_name.eq_ignore_ascii_case(known));
                    if known || !roots.is_empty() {
                        if let Ok(process) = OpenProcess(
                            PROCESS_QUERY_LIMITED_INFORMATION,
                            false,
                            entry.th32ProcessID,
                        ) {
                            let mut buffer = [0u16; 1024];
                            let mut size = buffer.len() as u32;
                            let path_ok = QueryFullProcessImageNameW(
                                process,
                                PROCESS_NAME_WIN32,
                                windows::core::PWSTR(buffer.as_mut_ptr()),
                                &mut size,
                            )
                            .is_ok();
                            let path = if path_ok {
                                String::from_utf16_lossy(&buffer[..size as usize])
                            } else {
                                String::new()
                            };
                            let keep = path.is_empty() || is_kept_path(&path);
                            if (known || (!path.is_empty() && path_under(&path, roots))) && !keep {
                                targets.push((entry.th32ProcessID, exe_name.clone()));
                            }
                            let _ = CloseHandle(HANDLE(process.0));
                        }
                    }
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        for (pid, _) in targets {
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if TerminateProcess(process, 1).is_ok() {
                    killed += 1;
                }
                let _ = CloseHandle(HANDLE(process.0));
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        // Count remaining matching processes.
        if let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let name_len = entry
                        .szExeFile
                        .iter()
                        .position(|c| *c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
                    if entry.th32ProcessID != std::process::id()
                        && known_names
                            .iter()
                            .any(|known| exe_name.eq_ignore_ascii_case(known))
                    {
                        remaining += 1;
                    }
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
        }
    }
    (killed, remaining)
}

fn merge_saved_entry(states: &mut Vec<(String, u32, bool)>, name: &str, start: u32, delayed: bool) {
    if let Some(entry) = states.iter_mut().find(|(n, _, _)| n.eq_ignore_ascii_case(name)) {
        // Keep the first captured original state across retries. Only repair a
        // backup that recorded the disabled marker itself (from a partial disable).
        if entry.1 == SERVICE_DISABLED.0 && start != SERVICE_DISABLED.0 {
            entry.1 = start;
            entry.2 = delayed;
        }
    } else {
        states.push((name.to_string(), start, delayed));
    }
}

fn merge_saved(name: &str, start: u32, delayed: bool) {
    let mut states = read_saved_states();
    merge_saved_entry(&mut states, name, start, delayed);
    write_saved_states(&states);
}

fn disable_group(names: &[&str], is_security: bool) -> bool {
    let installed: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| query_service(name).installed)
        .collect();
    if installed.is_empty() {
        return true;
    }
    let roots = service_roots(names);
    let mut all_disabled = true;
    for name in &installed {
        let key = service_key(name);
        let start = read_hklm_dword(&key, "Start").unwrap_or(2);
        let delayed = read_hklm_dword(&key, "DelayedAutostart").unwrap_or(0) != 0;
        merge_saved(name, start, delayed);
        if !set_start_type(name, SERVICE_DISABLED.0, false) {
            all_disabled = false;
            log::error(&format!("Could not disable the autostart of service {name}"));
        }
    }
    // Mark ownership only when the start types were actually disabled; a
    // failed configuration must not leave the UI stuck on "disabled".
    if all_disabled {
        if is_security {
            store::write_bool(keys::HONOR_SECURITY_SERVICES_DISABLED, true);
        } else {
            store::write_bool(keys::HONOR_CORE_SERVICES_DISABLED, true);
        }
    }

    let mut stopped_all = true;
    for name in &installed {
        let _ = stop_service(name);
        if !is_security && *name == "MBAMainService" {
            let _ = kill_processes(&[], &&["MBAProcessWatcher.exe"][..]);
        }
    }
    let known: &[&str] = if is_security {
        &["QaxEngManager.exe", "QAXDefender.exe", "QAXDefender.SDK.exe"][..]
    } else {
        &["MBAProcessWatcher.exe"][..]
    };
    let (killed, remaining) = kill_processes(&roots, &known);
    wait_stopped(&installed, Duration::from_secs(4));
    for name in &installed {
        if let Some((state, _, _)) = service_status(name) {
            if state != SERVICE_STOPPED.0 && state != SERVICE_STOP_PENDING.0 {
                stopped_all = false;
                log::error(&format!("Service {name} did not stop (state {state})"));
            }
        }
    }
    let ok = all_disabled && stopped_all && remaining == 0;
    record_result(
        if is_security { "security" } else { "core" },
        false,
        installed.len(),
        killed,
        remaining,
        if ok {
            None
        } else {
            Some("Some services or processes could not be stopped.")
        },
    );
    ok
}

fn service_is_running_or_pending(name: &str) -> bool {
    matches!(
        service_status(name).map(|state| state.0),
        Some(state) if state == SERVICE_RUNNING.0 || state == SERVICE_START_PENDING.0
    )
}

fn enable_group(names: &[&str], is_security: bool) -> bool {
    let installed: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| query_service(name).installed)
        .collect();
    if installed.is_empty() {
        return true;
    }
    let saved = read_saved_states();
    let mut ok = true;
    let mut handled = 0usize;
    let mut start_names: Vec<&str> = Vec::new();
    let ordered: Vec<&str> = if is_security {
        installed.iter().rev().copied().collect()
    } else {
        installed.clone()
    };
    for name in &ordered {
        let entry = saved
            .iter()
            .find(|(saved_name, _, _)| saved_name.eq_ignore_ascii_case(name));
        let (start, delayed) = match entry {
            Some((_, start, delayed)) => (*start, *delayed),
            None => (SERVICE_AUTO_START.0, false),
        };
        if !set_start_type(name, start, delayed) {
            ok = false;
            continue;
        }
        handled += 1;
        if start == SERVICE_AUTO_START.0 || is_security {
            start_names.push(name);
        }
    }

    // Start each restored service once. A service that starts and then exits
    // on its own (for example GuardService) is still a successful start
    // request; only an explicit StartServiceW failure leaves it in `failed`.
    let mut failed: Vec<&str> = Vec::new();
    for name in &start_names {
        if service_is_running_or_pending(name) {
            continue;
        }
        if !start_service(name) && !service_is_running_or_pending(name) {
            failed.push(name);
        }
    }
    if !failed.is_empty() {
        std::thread::sleep(Duration::from_millis(1000));
        failed.retain(|name| {
            if service_is_running_or_pending(name) {
                return false;
            }
            if start_service(name) || service_is_running_or_pending(name) {
                return false;
            }
            true
        });
    }
    for name in failed {
        ok = false;
        let state = service_status(name).map(|status| status.0).unwrap_or(0);
        log::error(&format!("Service {name} could not be started (state {state})"));
    }

    if ok {
        let remaining_saved: Vec<(String, u32, bool)> = saved
            .iter()
            .filter(|(name, _, _)| !names.iter().any(|target| target.eq_ignore_ascii_case(name)))
            .cloned()
            .collect();
        write_saved_states(&remaining_saved);
        if is_security {
            store::delete_value(keys::HONOR_SECURITY_SERVICES_DISABLED);
            store::delete_value(keys::HONOR_SECURITY_SERVICES_CHANGED);
        } else {
            store::delete_value(keys::HONOR_CORE_SERVICES_DISABLED);
            store::delete_value(keys::HONOR_CORE_SERVICES_CHANGED);
        }
    }
    // Keep the original backup on failure so a retry can restore the same states.
    record_result(
        if is_security { "security" } else { "core" },
        true,
        handled,
        0,
        0,
        if ok {
            None
        } else {
            Some("Not all HONOR services could be re-enabled.")
        },
    );
    ok
}

pub fn set_enabled(enabled: bool) -> bool {
    if enabled {
        enable_group(&CORE_SERVICES, false)
    } else {
        disable_group(&CORE_SERVICES, false)
    }
}

pub fn set_security_sdk_enabled(enabled: bool) -> bool {
    if enabled {
        enable_group(&SECURITY_SERVICES, true)
    } else {
        disable_group(&SECURITY_SERVICES, true)
    }
}

pub fn services_json() -> serde_json::Value {
    let (core, security) = cached_states();
    let installed: Vec<&ServiceState> = core.iter().filter(|state| state.installed).collect();
    let running = installed.iter().filter(|state| state.running).count();
    let disabled = store::bool_default_false(keys::HONOR_CORE_SERVICES_DISABLED);
    let sec_installed: Vec<&ServiceState> =
        security.iter().filter(|state| state.installed).collect();
    let sec_disabled = sec_installed
        .iter()
        .all(|state| state.disabled)
        || store::bool_default_false(keys::HONOR_SECURITY_SERVICES_DISABLED);
    serde_json::json!({
        "honor": {
            "installed": !installed.is_empty(),
            "running": running,
            "total": installed.len(),
            "disabled": disabled,
        },
        "qianxin": {
            "installed": !sec_installed.is_empty(),
            "enabled": !sec_installed.is_empty() && !sec_disabled,
        },
        "hotkeysEnabled": store::bool_default_true(keys::FUNCTION_HOTKEYS_ENABLED),
        "lastOperation": last_operation_json(),
    })
}

pub fn capabilities() -> (bool, bool) {
    let (core, security) = cached_states();
    let core_installed = core.iter().any(|state| state.installed);
    let security_installed = security.iter().any(|state| state.installed);
    (core_installed, security_installed)
}

/// Repairs the Windows Diagnostic Policy Service (start=auto + start) for battery reports.
pub fn enable_diagnostic_service() -> Result<(), String> {
    if !set_start_type("DPS", SERVICE_AUTO_START.0, false) {
        return Err("Could not enable the Windows Diagnostic Policy Service.".to_string());
    }
    let _ = start_service("DPS");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_state_keeps_original_across_retries() {
        let mut states = vec![("MBAMainService".to_string(), 2u32, false)];
        merge_saved_entry(&mut states, "mbamainservice", SERVICE_DISABLED.0, false);
        assert_eq!(states, vec![("MBAMainService".to_string(), 2, false)]);
    }

    #[test]
    fn saved_state_repairs_disabled_marker() {
        let mut states = vec![("GuardService".to_string(), SERVICE_DISABLED.0, false)];
        merge_saved_entry(&mut states, "GuardService", 2, true);
        assert_eq!(states, vec![("GuardService".to_string(), 2, true)]);
    }

    #[test]
    fn saved_state_appends_missing_service() {
        let mut states = Vec::new();
        merge_saved_entry(&mut states, "OSDServer", 2, false);
        assert_eq!(states, vec![("OSDServer".to_string(), 2, false)]);
    }

    #[test]
    fn stopped_process_count_does_not_mark_operation_failed() {
        assert!(!operation_failed(None, 0));
        assert!(operation_failed(Some("failed"), 0));
        assert!(operation_failed(None, 2));
    }
}
