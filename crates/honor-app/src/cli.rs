//! Command-line contract shared with the C# release.
//!
//! One-shot elevated commands keep their exact flag names so the registered
//! scheduled task, UAC fallback and external scripts continue to work.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    Tray,
    Set {
        argument: String,
        value: String,
    },
    Apply {
        argument: String,
        value: String,
    },
    WriteBatteryReport(Option<String>),
    EnableDiagnosticPolicy,
    GrantBrightnessAccess(Option<String>),
    GrantCameraAccess(Option<String>),
    ExportDrivers {
        path: Option<String>,
        run_id: Option<String>,
    },
    ImportDrivers {
        path: Option<String>,
        run_id: Option<String>,
    },
    InstallPrivilegedTasks,
    UninstallPrivilegedTasks,
    RemovePrivilegedTask,
    RunPendingHardwareCommand,
    GpuModeHelper(Vec<String>),
    CpuPowerLimitsHelper(Vec<String>),
    RestartAfter(Option<String>),
    Unknown(String),
}

pub fn parse(args: &[String]) -> CliAction {
    if args.len() <= 1 {
        return CliAction::Tray;
    }
    let flag = args[1].as_str();
    let value = args.get(2).cloned().unwrap_or_default();
    match flag {
        "--set-battery-mode"
        | "--set-battery-thresholds"
        | "--set-power-unlock"
        | "--set-noise-mode"
        | "--set-fan-level"
        | "--set-performance-tuning"
        | "--set-cpu-power-limits"
        | "--set-gpu-overclock"
        | "--set-keyboard-backlight"
        | "--set-keyboard-backlight-timeout"
        | "--set-fn-lock"
        | "--set-lid-open-power-on"
        | "--set-camera-off"
        | "--set-touchscreen-off"
        | "--set-honor-services"
        | "--set-honor-security-sdk"
        | "--set-audio-profile"
        | "--set-microphone-scene"
        | "--read-sensors" => CliAction::Set {
            argument: flag.to_string(),
            value,
        },
        "--apply-power-unlock-elevated" => CliAction::Set {
            argument: flag.to_string(),
            value,
        },
        "--apply-battery-mode"
        | "--apply-battery-thresholds"
        | "--apply-power-unlock"
        | "--apply-keyboard-backlight"
        | "--apply-keyboard-backlight-timeout"
        | "--apply-fn-lock"
        | "--apply-lid-open-power-on"
        | "--apply-honor-services"
        | "--apply-camera-off"
        | "--apply-touchscreen-off"
        | "--apply-honor-security-sdk"
        | "--apply-audio-profile"
        | "--apply-microphone-scene"
        | "--apply-noise-mode"
        | "--apply-fan-level"
        | "--apply-performance-tuning"
        | "--apply-cpu-power-limits"
        | "--apply-gpu-overclock"
        | "--apply-bios-color-profile"
        | "--read-charger-watts" => CliAction::Apply {
            argument: flag.to_string(),
            value,
        },
        "--set-bios-color-profile" => CliAction::Set {
            argument: flag.to_string(),
            value,
        },
        "--write-battery-report" => CliAction::WriteBatteryReport(Some(value)),
        "--enable-diagnostic-policy" => CliAction::EnableDiagnosticPolicy,
        "--grant-brightness-access" => {
            CliAction::GrantBrightnessAccess(args.get(2).cloned())
        }
        "--grant-camera-access" => CliAction::GrantCameraAccess(args.get(2).cloned()),
        "--export-drivers" => CliAction::ExportDrivers {
            path: args.get(2).cloned(),
            run_id: args.get(3).cloned(),
        },
        "--import-drivers" => CliAction::ImportDrivers {
            path: args.get(2).cloned(),
            run_id: args.get(3).cloned(),
        },
        "--install-privileged-tasks" => CliAction::InstallPrivilegedTasks,
        "--uninstall-privileged-tasks" => CliAction::UninstallPrivilegedTasks,
        "--remove-privileged-task" => CliAction::RemovePrivilegedTask,
        "--run-pending-hardware-command" => CliAction::RunPendingHardwareCommand,
        "--gpu-mode-helper" => CliAction::GpuModeHelper(args[1..].to_vec()),
        "--cpu-power-limits-helper" => CliAction::CpuPowerLimitsHelper(args[1..].to_vec()),
        "--restart-after" => CliAction::RestartAfter(args.get(2).cloned()),
        _ => CliAction::Unknown(flag.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn parses_known_modes() {
        assert_eq!(parse(&args(&["app"])), CliAction::Tray);
        assert_eq!(
            parse(&args(&["app", "--set-battery-mode", "Office"])),
            CliAction::Set {
                argument: "--set-battery-mode".into(),
                value: "Office".into()
            }
        );
        assert_eq!(
            parse(&args(&["app", "--apply-cpu-power-limits", "155,210,56,104"])),
            CliAction::Apply {
                argument: "--apply-cpu-power-limits".into(),
                value: "155,210,56,104".into()
            }
        );
        assert_eq!(
            parse(&args(&["app", "--export-drivers", "a.zip", "abc"])),
            CliAction::ExportDrivers {
                path: Some("a.zip".into()),
                run_id: Some("abc".into())
            }
        );
        assert_eq!(
            parse(&args(&["app", "--bogus"])),
            CliAction::Unknown("--bogus".into())
        );
    }

    #[test]
    fn parses_camera_charger_and_grant_flags() {
        assert_eq!(
            parse(&args(&["app", "--set-camera-off", "true"])),
            CliAction::Set {
                argument: "--set-camera-off".into(),
                value: "true".into()
            }
        );
        assert_eq!(
            parse(&args(&["app", "--apply-camera-off", "false"])),
            CliAction::Apply {
                argument: "--apply-camera-off".into(),
                value: "false".into()
            }
        );
        assert_eq!(
            parse(&args(&["app", "--read-charger-watts", "1"])),
            CliAction::Apply {
                argument: "--read-charger-watts".into(),
                value: "1".into()
            }
        );
        assert_eq!(
            parse(&args(&["app", "--read-charger-watts"])),
            CliAction::Apply {
                argument: "--read-charger-watts".into(),
                value: String::new()
            }
        );
        assert_eq!(
            parse(&args(&["app", "--grant-camera-access", "1"])),
            CliAction::GrantCameraAccess(Some("1".into()))
        );
        assert_eq!(
            parse(&args(&["app", "--grant-brightness-access", "1"])),
            CliAction::GrantBrightnessAccess(Some("1".into()))
        );
    }
}
