//! Small Windows shell/path helpers shared by the platform modules.
//!
//! Everything here is intentionally narrow: current exe, the application's
//! LocalAppData/ProgramData directories, principal names, and the HKCU Run
//! autostart entry that the C# build writes under the same value name.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows::core::PCWSTR;

use crate::registry::{self, RegistryError};

pub const AUTOSTART_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const STARTUP_APPROVED_RUN_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
pub const AUTOSTART_VALUE_NAME: &str = "HonorMagicBookHelper";

#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error("could not determine the application path: {0}")]
    CurrentExe(#[source] std::io::Error),
    #[error(transparent)]
    Registry(#[from] RegistryError),
}

/// Full path of the running executable (`Environment.ProcessPath`).
pub fn current_exe_path() -> Result<PathBuf, ShellError> {
    std::env::current_exe().map_err(ShellError::CurrentExe)
}

/// Lexically normalizes a Windows path for case-insensitive comparison.
///
/// Mirrors the C# `Path.GetFullPath(...)` + `OrdinalIgnoreCase` comparison for
/// paths that are already absolute: forward slashes become backslashes, a
/// trailing slash is dropped except for a drive root, and case is folded.
pub fn normalize_path_for_compare(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let trimmed = raw.trim_end_matches('\\');
    let normalized = if trimmed.is_empty() {
        "\\".to_string()
    } else if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    };
    normalized.to_lowercase()
}

/// Case-insensitive path equality, matching the C# task binding check.
pub fn paths_equal(left: &Path, right: &Path) -> bool {
    normalize_path_for_compare(left) == normalize_path_for_compare(right)
}

fn env_path(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `%LOCALAPPDATA%\HonorMagicBookHelper`; falls back to a temp-relative path
/// when the environment variable is missing.
pub fn local_data_dir() -> PathBuf {
    if let Some(base) = env_path("LOCALAPPDATA") {
        return base.join("HonorMagicBookHelper");
    }
    if let Some(profile) = env_path("USERPROFILE") {
        return profile
            .join("AppData")
            .join("Local")
            .join("HonorMagicBookHelper");
    }
    std::env::temp_dir().join("HonorMagicBookHelper")
}

/// `%ProgramData%\HonorMagicBookHelper`.
pub fn program_data_dir() -> PathBuf {
    if let Some(base) = env_path("ProgramData") {
        return base.join("HonorMagicBookHelper");
    }
    PathBuf::from(r"C:\ProgramData\HonorMagicBookHelper")
}

/// Program Files directory used when looking for HONOR installations.
///
/// Prefer the 64-bit view (`ProgramW6432`) so a 32-bit process still sees
/// 64-bit HONOR installs; `ProgramFiles(x86)` is only a fallback on machines
/// with an unusual layout.
pub fn program_files_dir() -> PathBuf {
    env_path("ProgramW6432")
        .or_else(|| env_path("ProgramFiles"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

/// All plausible Program Files roots in priority order, deduplicated.
pub fn program_files_dirs() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for variable in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(path) = env_path(variable) {
            if !roots.iter().any(|existing: &PathBuf| {
                normalize_path_for_compare(existing) == normalize_path_for_compare(&path)
            }) {
                roots.push(path);
            }
        }
    }
    let standard = PathBuf::from(r"C:\Program Files");
    if !roots.iter().any(|existing| {
        normalize_path_for_compare(existing) == normalize_path_for_compare(&standard)
    }) {
        roots.push(standard);
    }
    roots
}

/// `DOMAIN\user` or `COMPUTER\user`, the same shape as
/// `WindowsIdentity.GetCurrent().Name` and the task principal stored by C#.
pub fn current_user_name() -> String {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    if user.is_empty() {
        return String::new();
    }
    match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!("{domain}\\{user}"),
        _ => user,
    }
}

/// Current user's string SID (`S-1-5-...`), or `None` when the token query fails.
pub fn current_user_sid() -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{
        GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;

        let result = (|| {
            let mut length = 0u32;
            // First call learns the required buffer size; ERROR_INSUFFICIENT_BUFFER is
            // expected here, so the error itself is ignored.
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut length);
            if length == 0 {
                return None;
            }
            let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
            GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                length,
                &mut length,
            )
            .ok()?;
            let token_user = &*(buffer.as_ptr() as *const TOKEN_USER);
            let mut string_sid = windows::core::PWSTR::null();
            ConvertSidToStringSidW(token_user.User.Sid, &mut string_sid).ok()?;
            if string_sid.is_null() {
                return None;
            }
            let sid = string_sid.to_string().ok();
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(string_sid.0.cast()),
            ));
            sid
        })();

        let _ = CloseHandle(token);
        result
    }
}

fn wide_null_terminated(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Translates a local/domain account name (`user`, `DOMAIN\user`, ...) into its
/// string SID, the equivalent of `NTAccount.Translate(typeof(SecurityIdentifier))`.
pub fn resolve_account_to_sid(account: &str) -> Option<String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{LookupAccountNameW, PSID, SID_NAME_USE};

    let account = account.trim();
    if account.is_empty() {
        return None;
    }
    let account_wide = wide_null_terminated(account);
    let account_pcstr = PCWSTR(account_wide.as_ptr());
    let mut sid_size = 0u32;
    let mut domain_size = 0u32;
    let mut use_type = SID_NAME_USE(0);

    // First call learns the SID/domain buffer sizes; the expected error is ignored.
    let _ = unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            account_pcstr,
            None,
            &mut sid_size,
            None,
            &mut domain_size,
            &mut use_type,
        )
    };
    if sid_size == 0 {
        return None;
    }

    let mut sid_buffer = vec![0u64; (sid_size as usize).div_ceil(8)];
    let mut domain_buffer = vec![0u16; domain_size as usize];
    let mut sid_size_actual = sid_size;
    let mut domain_size_actual = domain_size;
    unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            account_pcstr,
            Some(PSID(sid_buffer.as_mut_ptr().cast())),
            &mut sid_size_actual,
            if domain_buffer.is_empty() {
                None
            } else {
                Some(windows::core::PWSTR(domain_buffer.as_mut_ptr()))
            },
            &mut domain_size_actual,
            &mut use_type,
        )
    }
    .ok()?;

    let mut string_sid = windows::core::PWSTR::null();
    unsafe {
        ConvertSidToStringSidW(
            PSID(sid_buffer.as_mut_ptr().cast()),
            &mut string_sid,
        )
    }
    .ok()?;
    if string_sid.is_null() {
        return None;
    }
    let sid = unsafe { string_sid.to_string().ok() };
    let _ = unsafe {
        windows::Win32::Foundation::LocalFree(Some(
            windows::Win32::Foundation::HLOCAL(string_sid.0.cast()),
        ))
    };
    sid
}

/// 32 lowercase hex characters, the same shape as `Guid.NewGuid().ToString("N")`.
pub fn new_guid_hex() -> String {
    if let Ok(guid) = unsafe { windows::Win32::System::Com::CoCreateGuid() } {
        return format!(
            "{:08x}{:04x}{:04x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            guid.data1,
            guid.data2,
            guid.data3,
            guid.data4[0],
            guid.data4[1],
            guid.data4[2],
            guid.data4[3],
            guid.data4[4],
            guid.data4[5],
            guid.data4[6],
            guid.data4[7],
        );
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:016x}{seq:016x}")
}

/// Task Manager keeps a separate enabled/disabled byte array under StartupApproved.
/// A missing entry, an empty array, or a first byte whose low bit is clear means enabled.
pub fn is_startup_approved_enabled(raw: Option<&[u8]>) -> bool {
    match raw {
        None => true,
        Some(bytes) => bytes.is_empty() || (bytes[0] & 1) == 0,
    }
}

pub fn should_enable_autostart_by_default(
    default_applied: bool,
    has_existing_run_entry: bool,
) -> bool {
    !default_applied && !has_existing_run_entry
}

fn read_run_value() -> Option<String> {
    registry::read_string_value(AUTOSTART_RUN_KEY, AUTOSTART_VALUE_NAME)
}

/// True when the HKCU Run value points at this executable and Task Manager has
/// not disabled it.
pub fn is_autostart_enabled() -> bool {
    let Some(value) = read_run_value() else {
        return false;
    };
    let registered = value.trim().trim_matches('"');
    let Ok(exe) = current_exe_path() else {
        return false;
    };
    if !paths_equal(Path::new(registered), &exe) {
        return false;
    }
    let approved = registry::read_binary_value(STARTUP_APPROVED_RUN_KEY, AUTOSTART_VALUE_NAME);
    is_startup_approved_enabled(approved.as_deref())
}

fn clear_startup_approved_override() {
    let _ = registry::delete_value(STARTUP_APPROVED_RUN_KEY, AUTOSTART_VALUE_NAME);
}

/// Writes or removes the HKCU Run entry exactly like `StartupManager.SetEnabled`.
pub fn set_autostart_enabled(enabled: bool) -> Result<(), ShellError> {
    if enabled {
        let exe = current_exe_path()?;
        let command = format!("\"{}\"", exe.display());
        registry::write_string_value(AUTOSTART_RUN_KEY, AUTOSTART_VALUE_NAME, Some(&command))?;
        clear_startup_approved_override();
    } else {
        registry::write_string_value(AUTOSTART_RUN_KEY, AUTOSTART_VALUE_NAME, None)?;
        clear_startup_approved_override();
    }
    Ok(())
}

/// True when an existing Run entry is present, regardless of whether it points
/// at this executable (used for first-launch default handling).
pub fn has_existing_autostart_entry() -> bool {
    read_run_value()
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_equal_ignores_case_and_separators() {
        assert!(paths_equal(
            Path::new(r"C:\Program Files\Honor\App.exe"),
            Path::new("c:/program files/honor/app.exe")
        ));
        assert!(paths_equal(Path::new(r"C:\"), Path::new("c:/")));
        assert!(!paths_equal(Path::new(r"C:\a"), Path::new(r"C:\b")));
    }

    #[test]
    fn trailing_separator_normalization_keeps_drive_root() {
        assert_eq!(normalize_path_for_compare(Path::new(r"C:\foo\")), r"c:\foo");
        assert_eq!(normalize_path_for_compare(Path::new(r"C:\")), r"c:\");
        assert_eq!(normalize_path_for_compare(Path::new("C:/")), r"c:\");
    }

    #[test]
    fn startup_approved_defaults_to_enabled() {
        assert!(is_startup_approved_enabled(None));
        assert!(is_startup_approved_enabled(Some(&[])));
        assert!(is_startup_approved_enabled(Some(&[0x02, 0, 0, 0])));
        assert!(!is_startup_approved_enabled(Some(&[0x03, 0, 0, 0])));
        assert!(!is_startup_approved_enabled(Some(&[0x01])));
    }

    #[test]
    fn autostart_default_only_on_fresh_install() {
        assert!(should_enable_autostart_by_default(false, false));
        assert!(!should_enable_autostart_by_default(true, false));
        assert!(!should_enable_autostart_by_default(false, true));
    }
}
