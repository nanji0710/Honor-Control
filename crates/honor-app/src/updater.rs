//! Application self-update workflow for the Tauri app.
//!
//! Networking, download validation and the in-place replacement primitives live in
//! `honor_net::update`. This module adds the process-level pieces that need the app
//! runtime: shared UI status, the elevated PowerShell fallback for protected install
//! directories, and restarting into the new build before the caller exits Tauri.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use honor_net::update::{
    self, ApplicationUpdate, ApplicationUpdateCheck, ApplicationUpdateProgress, ReplaceStatus,
    Version,
};
use honor_platform::elevation::{
    self, ElevationError, ElevationOutcome,
};
use serde::Serialize;
use serde_json::{json, Value};

/// Error returned when the user dismisses the UAC prompt (`ERROR_CANCELLED` = 1223).
pub const DECLINED_ERROR: &str = "declined";
/// Error returned when another install/update operation is already running.
pub const UPDATE_BUSY_ERROR: &str = "An update is already being downloaded.";
/// Maximum time the elevated replacement script may run.
pub const ELEVATED_REPLACE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Machine-readable status names mirrored to the settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateStatusKind {
    #[default]
    Idle,
    Checking,
    Available,
    Latest,
    Downloading,
    Failed,
}

impl UpdateStatusKind {
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::Available => "available",
            Self::Latest => "latest",
            Self::Downloading => "downloading",
            Self::Failed => "failed",
        }
    }
}

/// Snapshot of what the updater is doing; serialized with camelCase field names.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub status: UpdateStatusKind,
    pub latest_version: Option<String>,
    pub progress: Option<u32>,
    pub message: Option<String>,
}

impl UpdateStatus {
    #[allow(dead_code)]
    pub fn status_name(&self) -> &'static str {
        self.status.as_str()
    }
}

struct SharedState {
    status: UpdateStatus,
    /// Last update returned by [`check`], so a command without a payload can install it.
    available: Option<ApplicationUpdate>,
}

static STATE: OnceLock<Mutex<SharedState>> = OnceLock::new();
static INSTALLING: AtomicBool = AtomicBool::new(false);

fn lock_state() -> MutexGuard<'static, SharedState> {
    STATE
        .get_or_init(|| {
            Mutex::new(SharedState {
                status: UpdateStatus::default(),
                available: None,
            })
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn update_status<R>(f: impl FnOnce(&mut UpdateStatus) -> R) -> R {
    let mut guard = lock_state();
    f(&mut guard.status)
}

/// The version embedded in this executable (`CARGO_PKG_VERSION`).
pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

/// Current persisted-update state (safe to read from UI commands).
pub fn status() -> UpdateStatus {
    lock_state().status.clone()
}

/// The update details from the last successful check, if an update is available.
pub fn available_update() -> Option<ApplicationUpdate> {
    lock_state().available.clone()
}

/// Serialized update state ready to place in the settings JSON (`updates` field).
pub fn update_state_json() -> Value {
    serde_json::to_value(status()).unwrap_or_else(|_| {
        json!({
            "status": "idle",
            "latestVersion": null,
            "progress": null,
            "message": null,
        })
    })
}

/// Checks the latest GitHub release and stores the result in the shared state.
///
/// The state lock is held only while transitioning status, never during the network
/// request. Returns both the latest release version and the installable update (the
/// latter is `None` when the current version is already the latest).
pub fn check(current_version: Version) -> Result<ApplicationUpdateCheck, String> {
    {
        let mut shared = lock_state();
        if INSTALLING.load(Ordering::SeqCst) {
            return Err(UPDATE_BUSY_ERROR.to_string());
        }
        // Clear the previous result so a failed re-check cannot leave a stale update.
        shared.available = None;
        shared.status = UpdateStatus {
            status: UpdateStatusKind::Checking,
            latest_version: None,
            progress: None,
            message: None,
        };
    }

    match update::check_for_update(current_version) {
        Ok(check) => {
            let latest_version = check.latest_version.map(|version| version.to_string());
            let has_update = check.update.is_some();
            {
                let mut shared = lock_state();
                // An install may have started while the network request was in flight;
                // its downloading progress must not be overwritten by the check result.
                if !INSTALLING.load(Ordering::SeqCst) {
                    shared.available = check.update.clone();
                    shared.status = UpdateStatus {
                        status: if has_update {
                            UpdateStatusKind::Available
                        } else {
                            UpdateStatusKind::Latest
                        },
                        latest_version,
                        progress: None,
                        message: None,
                    };
                }
            }
            crate::log::info(&format!(
                "application update check: latest={} available={has_update}",
                check
                    .latest_version
                    .map(|version| version.to_string())
                    .unwrap_or_else(|| "unknown".to_string())
            ));
            Ok(check)
        }
        Err(error) => {
            let message = error.to_string();
            crate::log::error(&format!("application update check failed: {message}"));
            {
                let mut shared = lock_state();
                // Do not overwrite an install that started while this check was in flight.
                if !INSTALLING.load(Ordering::SeqCst) {
                    shared.available = None;
                    shared.status = UpdateStatus {
                        status: UpdateStatusKind::Failed,
                        latest_version: None,
                        progress: None,
                        message: Some(message.clone()),
                    };
                }
            }
            Err(message)
        }
    }
}

/// Convenience wrapper using the executable's own version.
pub fn check_current() -> Result<ApplicationUpdateCheck, String> {
    check(current_version())
}

/// Installs an already-checked update, restarts into it, and calls `on_exit` only
/// after the replacement and spawn succeeded.
///
/// `on_progress` receives the download/verify phases and also updates the shared
/// status; pass `|_| {}` when no extra reporting is needed.
pub fn install<P, E>(
    update: &ApplicationUpdate,
    mut on_progress: P,
    on_exit: E,
) -> Result<(), String>
where
    P: FnMut(ApplicationUpdateProgress),
    E: FnOnce(),
{
    let _busy = {
        let mut shared = lock_state();
        if INSTALLING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(UPDATE_BUSY_ERROR.to_string());
        }
        shared.status = UpdateStatus {
            status: UpdateStatusKind::Downloading,
            latest_version: Some(update.version.to_string()),
            progress: Some(0),
            message: None,
        };
        InstallBusyGuard
    };

    match install_inner(update, &mut on_progress) {
        Ok(()) => {
            {
                let mut shared = lock_state();
                shared.available = None;
                shared.status = UpdateStatus {
                    status: UpdateStatusKind::Latest,
                    latest_version: Some(update.version.to_string()),
                    progress: None,
                    message: None,
                };
            }
            crate::log::info(&format!("application update to {} installed", update.version));
            on_exit();
            Ok(())
        }
        Err(error) => {
            crate::log::error(&format!("application update failed: {error}"));
            update_status(|status| {
                *status = UpdateStatus {
                    status: UpdateStatusKind::Failed,
                    latest_version: Some(update.version.to_string()),
                    progress: None,
                    message: Some(error.clone()),
                };
            });
            Err(error)
        }
    }
}

/// Installs the update retained by the last successful [`check`].
pub fn install_available<P, E>(on_progress: P, on_exit: E) -> Result<(), String>
where
    P: FnMut(ApplicationUpdateProgress),
    E: FnOnce(),
{
    let update = available_update().ok_or_else(|| "No update is available.".to_string())?;
    install(&update, on_progress, on_exit)
}

struct InstallBusyGuard;

impl Drop for InstallBusyGuard {
    fn drop(&mut self) {
        INSTALLING.store(false, Ordering::SeqCst);
    }
}

fn install_inner<P>(update: &ApplicationUpdate, on_progress: &mut P) -> Result<(), String>
where
    P: FnMut(ApplicationUpdateProgress),
{
    let target = update::current_target_path().map_err(|error| error.to_string())?;
    let downloaded = update::update_download_path(update.version);
    let version_text = update.version.to_string();

    update_status(|status| {
        status.status = UpdateStatusKind::Downloading;
        status.latest_version = Some(version_text.clone());
        status.progress = Some(0);
        status.message = None;
    });

    update::download_and_verify_update(
        update,
        &downloaded,
        Some(|progress: ApplicationUpdateProgress| {
            let percent = progress.percent.min(100);
            update_status(|status| {
                status.status = UpdateStatusKind::Downloading;
                status.latest_version = Some(version_text.clone());
                status.progress = Some(percent);
                status.message = None;
            });
            on_progress(progress);
        }),
    )
    .map_err(|error| error.to_string())?;

    update_status(|status| {
        status.status = UpdateStatusKind::Downloading;
        status.progress = Some(100);
        status.message = None;
    });

    // Restore an orphaned backup before choosing the backup name; otherwise a retry
    // after an interrupted replacement could delete the only copy of the old exe.
    // C# names the backup with the three-component installed version.
    let target_version = three_part_version(current_version());
    let default_backup = update::backup_path(&target, &target_version);
    let mut restore_backup: Option<PathBuf> = None;
    if let Some(candidate) = update::find_restore_candidate(
        &target,
        &default_backup,
        &|path| path.exists(),
        &|path| update::enumerate_backups(path),
    ) {
        match fs::rename(&candidate, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                // Protected folder: keep the backup intact and let the elevated script restore it.
                restore_backup = Some(candidate);
            }
            Err(error) => {
                return Err(format!(
                    "could not restore the previous application build before updating: {error}"
                ));
            }
        }
    }

    let backup = match &restore_backup {
        Some(path) => path.clone(),
        None => {
            let exists = |path: &Path| path.exists();
            let mut try_delete = |path: &Path| update::try_delete_file(path);
            update::select_backup_path(
                &target,
                &target_version,
                &backup_tick_suffix(),
                target.exists(),
                &mut try_delete,
                &exists,
            )
        }
    };

    let replace_status = if restore_backup.is_some() {
        // The previous build could not be restored without elevation; the elevated
        // script restores it first and then moves it aside as the backup.
        ReplaceStatus::NeedsElevation {
            error_code: None,
            message: "could not restore the previous application build before updating".into(),
        }
    } else {
        update::replace_executable(&downloaded, &target, &backup)
    };

    match replace_status {
        ReplaceStatus::Replaced | ReplaceStatus::ReplacedByRename => {}
        ReplaceStatus::NeedsElevation { message, .. } => {
            crate::log::info(&format!(
                "in-place application update is unavailable ({message}); using elevated fallback"
            ));
            replace_elevated(
                &downloaded,
                &target,
                &backup,
                &update.sha256,
                restore_backup.as_deref(),
            )?;
        }
        ReplaceStatus::Failed { message, .. } => return Err(message),
    }

    update::hide_backup(&backup);
    if let Some(directory) = downloaded.parent() {
        let _ = fs::remove_dir_all(directory);
    }

    // The old process still owns the single-instance mutex; the new build waits for
    // this pid and exits with an error if the old process never releases it.
    update::spawn_updated_application(&target, std::process::id())
        .map_err(|error| format!("Could not restart the application: {error}"))?;
    Ok(())
}

fn three_part_version(version: Version) -> String {
    format!("{}.{}.{}", version.major, version.minor, version.build)
}

fn backup_tick_suffix() -> String {
    let ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    format!("{ticks:x}")
}

/// Replaces a protected executable through an elevated PowerShell script.
///
/// The downloaded file lives under the user profile, so another process running as
/// the same user could swap it between validation and the elevated copy. The script
/// therefore copies it next to the target, re-checks the SHA-256 hash inside the
/// protected folder, and only then moves the existing executable aside.
fn replace_elevated(
    downloaded: &Path,
    target: &Path,
    backup: &Path,
    sha256: &str,
    restore_backup: Option<&Path>,
) -> Result<(), String> {
    let script = build_elevated_replace_script(downloaded, target, backup, sha256, restore_backup);
    let arguments = encoded_powershell_arguments(&script);
    match elevation::run_elevated_and_wait(
        Path::new("powershell.exe"),
        &arguments,
        ELEVATED_REPLACE_TIMEOUT,
    ) {
        Ok(ElevationOutcome::Exited { exit_code: 0 }) => Ok(()),
        Ok(ElevationOutcome::Exited { .. }) => {
            restore_missing_target(backup, target);
            Err("Could not replace the application file.".to_string())
        }
        Ok(ElevationOutcome::Declined) => Err(DECLINED_ERROR.to_string()),
        Ok(ElevationOutcome::Timeout) => {
            Err("Replacing the application file timed out.".to_string())
        }
        Err(error) => {
            if let ElevationError::Launch { code, .. } = &error {
                if elevation::is_elevation_cancelled(*code) {
                    return Err(DECLINED_ERROR.to_string());
                }
            }
            Err(format!("Could not start the application updater: {error}"))
        }
    }
}

fn restore_missing_target(backup: &Path, target: &Path) {
    if backup.exists() && !target.exists() {
        if let Err(error) = fs::rename(backup, target) {
            crate::log::error(&format!(
                "Rolling back the application update failed: {error}"
            ));
        }
    }
}

/// PowerShell single-quoted literal: doubling embedded quotes is the only escape.
fn ps_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn build_elevated_replace_script(
    downloaded: &Path,
    target: &Path,
    backup: &Path,
    sha256: &str,
    restore_backup: Option<&Path>,
) -> String {
    let temp_path = update::staging_path(target);
    let downloaded = downloaded.to_string_lossy();
    let target = target.to_string_lossy();
    let backup = backup.to_string_lossy();
    let temp = temp_path.to_string_lossy();
    let target_lit = ps_literal(&target);
    let backup_lit = ps_literal(&backup);
    let temp_lit = ps_literal(&temp);

    let mut script = String::from("$ErrorActionPreference='Stop';try {");
    if let Some(restore) = restore_backup {
        let restore = restore.to_string_lossy();
        let restore_lit = ps_literal(&restore);
        script.push_str(&format!(
            "if (-not (Test-Path -LiteralPath {target_lit}) -and (Test-Path -LiteralPath {restore_lit})) {{ Move-Item -LiteralPath {restore_lit} -Destination {target_lit} -Force }};"
        ));
        script.push_str(&format!(
            "if (-not (Test-Path -LiteralPath {target_lit})) {{ throw 'missing-target' }};"
        ));
    }
    script.push_str(&format!(
        "Copy-Item -LiteralPath {} -Destination {temp_lit} -Force;",
        ps_literal(&downloaded)
    ));
    script.push_str(&format!(
        "if ((Get-FileHash -LiteralPath {temp_lit} -Algorithm SHA256).Hash -ne {}) {{ throw 'hash' }};",
        ps_literal(&sha256.to_ascii_uppercase())
    ));
    script.push_str(&format!(
        "Move-Item -LiteralPath {target_lit} -Destination {backup_lit} -Force;"
    ));
    script.push_str("try {");
    script.push_str(&format!(
        "Move-Item -LiteralPath {temp_lit} -Destination {target_lit} -Force"
    ));
    script.push_str("} catch {");
    script.push_str(&format!(
        "if (Test-Path -LiteralPath {backup_lit}) {{ Move-Item -LiteralPath {backup_lit} -Destination {target_lit} -Force }};"
    ));
    script.push_str("throw }");
    script.push_str("} catch {");
    script.push_str(&format!(
        "Remove-Item -LiteralPath {temp_lit} -Force -ErrorAction SilentlyContinue;"
    ));
    script.push_str("throw }");
    script
}

fn encoded_powershell_arguments(script: &str) -> Vec<String> {
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    vec![
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-WindowStyle".to_string(),
        "Hidden".to_string(),
        "-EncodedCommand".to_string(),
        base64_encode(&bytes),
    ]
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let packed = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((packed >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((packed >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((packed >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(packed & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_dotnet_utf16_encoding() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        // Encoding.Unicode.GetBytes("abc") = 61 00 62 00 63 00
        assert_eq!(base64_encode(&[0x61, 0x00, 0x62, 0x00, 0x63, 0x00]), "YQBiAGMA");
    }

    #[test]
    fn powershell_literal_doubles_quotes() {
        assert_eq!(ps_literal(r"C:\Apps\Honor.exe"), r"'C:\Apps\Honor.exe'");
        assert_eq!(ps_literal(r"C:\O'Brien\Honor.exe"), r"'C:\O''Brien\Honor.exe'");
        assert_eq!(ps_literal("a'b'c"), "'a''b''c'");
    }

    #[test]
    fn elevated_script_has_restore_and_rollback_clauses() {
        let target = Path::new(r"C:\Program Files\Honor\Honor.exe");
        let downloaded = Path::new(r"C:\Users\me\AppData\Local\Honor\new.exe");
        let backup = Path::new(r"C:\Program Files\Honor\Honor.exe.3.3.0.old");
        let restore = Path::new(r"C:\Program Files\Honor\Honor.exe.3.2.0.old");
        let script = build_elevated_replace_script(
            downloaded,
            target,
            backup,
            "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
            Some(restore),
        );
        assert!(script.starts_with("$ErrorActionPreference='Stop';try {"));
        assert!(script.contains(
            "if (-not (Test-Path -LiteralPath 'C:\\Program Files\\Honor\\Honor.exe') -and (Test-Path -LiteralPath 'C:\\Program Files\\Honor\\Honor.exe.3.2.0.old')) { Move-Item -LiteralPath 'C:\\Program Files\\Honor\\Honor.exe.3.2.0.old' -Destination 'C:\\Program Files\\Honor\\Honor.exe' -Force };"
        ));
        assert!(script.contains("throw 'missing-target' };"));
        assert!(script.contains("Copy-Item -LiteralPath 'C:\\Users\\me\\AppData\\Local\\Honor\\new.exe'"));
        assert!(script.contains("Get-FileHash -LiteralPath 'C:\\Program Files\\Honor\\Honor.exe.new' -Algorithm SHA256"));
        assert!(script.contains("-ne 'ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789'"));
        assert!(script.contains("Move-Item -LiteralPath 'C:\\Program Files\\Honor\\Honor.exe' -Destination 'C:\\Program Files\\Honor\\Honor.exe.3.3.0.old' -Force;"));
        assert!(script.contains("Remove-Item -LiteralPath 'C:\\Program Files\\Honor\\Honor.exe.new' -Force -ErrorAction SilentlyContinue;"));
        assert!(script.ends_with("throw }"));

        let without_restore =
            build_elevated_replace_script(downloaded, target, backup, "00", None);
        assert!(!without_restore.contains("missing-target"));
        assert!(!without_restore.contains("3.2.0.old"));
    }

    #[test]
    fn encoded_arguments_match_encoded_command_shape() {
        let arguments = encoded_powershell_arguments("abc");
        assert_eq!(
            arguments,
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                "YQBiAGMA",
            ]
        );
    }
}
