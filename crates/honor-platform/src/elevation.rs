//! Process launch helpers: the interactive UAC (`runas`) fallback through
//! `ShellExecuteExW`, and a plain `std::process` wait for non-elevated tools.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_CANCELLED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};

use crate::com::ComInit;
use crate::win32_error_code;

const SW_SHOWNORMAL: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationOutcome {
    /// The elevated process exited with this code.
    Exited { exit_code: u32 },
    /// The user dismissed the UAC prompt (`ERROR_CANCELLED` = 1223).
    Declined,
    /// The timeout elapsed; the process was not killed (it may still be running).
    Timeout,
}

#[derive(Debug, thiserror::Error)]
pub enum ElevationError {
    #[error("could not start elevated process (Win32 {code}): {message}")]
    Launch { code: u32, message: String },
    #[error("could not wait for elevated process: {0}")]
    Wait(String),
}

/// True when a launch error code means the UAC prompt was cancelled.
pub fn is_elevation_cancelled(code: u32) -> bool {
    code == ERROR_CANCELLED.0
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Quotes one argument using the Windows `CommandLineToArgvW` rules.
pub fn quote_windows_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quotes = arg
        .chars()
        .any(|c| c == ' ' || c == '\t' || c == '"' || c == '\n' || c == '\r');
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// Joins arguments into a single Windows command line.
pub fn join_windows_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote_windows_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Launches `exe` with `args` through the `runas` verb and waits for it.
///
/// `ERROR_CANCELLED` (1223) from the UAC prompt is reported as
/// `ElevationOutcome::Declined`, not as an error.
pub fn run_elevated_and_wait(
    exe: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<ElevationOutcome, ElevationError> {
    let exe_wide = wide(&exe.to_string_lossy());
    let verb_wide = wide("runas");
    let arguments = join_windows_args(args);
    let args_wide = wide(&arguments);

    // ShellExecuteEx works best in an STA; an already-initialized apartment is fine.
    let _com = ComInit::init_sta().ok();

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // SEE_MASK_NOASYNC mirrors UseShellExecute's synchronous creation so the
        // UAC result and process handle are available on return.
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb_wide.as_ptr()),
        lpFile: PCWSTR(exe_wide.as_ptr()),
        lpParameters: if arguments.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(args_wide.as_ptr())
        },
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };

    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        let code = win32_error_code(&error);
        if is_elevation_cancelled(code) {
            return Ok(ElevationOutcome::Declined);
        }
        // Some shell paths report the Win32 error directly through GetLastError.
        let last = unsafe { GetLastError() };
        if is_elevation_cancelled(last.0) {
            return Ok(ElevationOutcome::Declined);
        }
        return Err(ElevationError::Launch {
            code: if code == 0 { last.0 } else { code },
            message: error.message(),
        });
    }

    if info.hProcess.is_invalid() {
        return Err(ElevationError::Launch {
            code: 0,
            message: "ShellExecuteEx did not return a process handle".to_string(),
        });
    }

    let timeout_ms = timeout.as_millis().min((u32::MAX - 1) as u128) as u32;
    let wait = unsafe { WaitForSingleObject(info.hProcess, timeout_ms) };
    let outcome = if wait == WAIT_OBJECT_0 {
        let mut exit_code = 0u32;
        match unsafe { GetExitCodeProcess(info.hProcess, &mut exit_code) } {
            Ok(()) => Ok(ElevationOutcome::Exited { exit_code }),
            Err(error) => Err(ElevationError::Wait(error.message())),
        }
    } else if wait == WAIT_TIMEOUT {
        Ok(ElevationOutcome::Timeout)
    } else {
        Err(ElevationError::Wait(format!(
            "WaitForSingleObject returned {}",
            wait.0
        )))
    };
    unsafe {
        let _ = CloseHandle(info.hProcess);
    }
    outcome
}

/// Non-elevated variant used for helper processes: launches with
/// `std::process::Command`, waits up to `timeout`, and kills the child on
/// timeout.
pub fn run_and_wait(
    exe: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<ElevationOutcome, ElevationError> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| ElevationError::Launch {
            code: error.raw_os_error().unwrap_or(0) as u32,
            message: error.to_string(),
        })?;

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Ok(ElevationOutcome::Exited {
                    exit_code: status.code().unwrap_or(-1) as u32,
                });
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(ElevationOutcome::Timeout);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(ElevationError::Wait(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_matches_windows_rules() {
        assert_eq!(quote_windows_arg("--set-fn-lock"), "--set-fn-lock");
        assert_eq!(quote_windows_arg("a b"), "\"a b\"");
        assert_eq!(quote_windows_arg(""), "\"\"");
        assert_eq!(quote_windows_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_windows_arg(r"C:\dir with space\"), "\"C:\\dir with space\\\\\"");
        assert_eq!(quote_windows_arg(r"a\\b"), r"a\\b");
    }

    #[test]
    fn joining_keeps_argument_boundaries() {
        let args = vec![
            "--set-keyboard-backlight".to_string(),
            "High".to_string(),
            "with space".to_string(),
        ];
        assert_eq!(
            join_windows_args(&args),
            "--set-keyboard-backlight High \"with space\""
        );
        assert_eq!(join_windows_args(&[]), "");
    }

    #[test]
    fn cancelled_code_maps_to_declined_predicate() {
        assert!(is_elevation_cancelled(1223));
        assert!(!is_elevation_cancelled(5));
        assert!(!is_elevation_cancelled(0));
    }
}
