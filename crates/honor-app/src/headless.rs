//! Non-GUI entry points: privileged task worker, helper processes and one-shot
//! `--set-*` / `--apply-*` calls. Runs before Tauri or WebView2 are touched.

use std::process::Command;
use std::time::{Duration, Instant};

use honor_platform::gpu::{self, HnSdk};
use honor_platform::privileged::{self, CommandHandlerResult, Elevation};
use honor_platform::shell;

use crate::cli::{self, CliAction};
use crate::hardware::{self, ApplyError};
use crate::log;

/// Handles `--run-pending-hardware-command` work for one queued command.
fn handle_pending_command(argument: &str, value: &str) -> CommandHandlerResult {
    match hardware::apply_core(argument, value) {
        Ok(()) => CommandHandlerResult::applied(),
        Err(ApplyError::Unparsed) => CommandHandlerResult::unparsed(),
        Err(ApplyError::Failed(message)) => {
            log::error(&format!("Hardware command {argument} failed: {message}"));
            CommandHandlerResult::failed(message)
        }
    }
}

fn report_failure(argument: &str, error: &ApplyError) {
    match error {
        ApplyError::Unparsed => log::error(&format!("Could not parse command line argument: {argument}")),
        ApplyError::Failed(message) => {
            log::error(&format!("Hardware command {argument} failed: {message}"));
        }
    }
}

fn register_privileged_task_best_effort() {
    if let Err(error) = privileged::ensure_registered() {
        log::error(&format!("Could not register the privileged hardware task: {error}"));
    }
}

fn wait_for_previous_process(pid_text: Option<&str>) -> bool {
    let Some(pid) = pid_text.and_then(|text| text.trim().parse::<u32>().ok()) else {
        return true;
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // tasklist exits non-zero or omits the PID once the process is gone.
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        match output {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout);
                if !text.contains(&pid.to_string()) {
                    return true;
                }
            }
            Err(_) => return true,
        }
        if Instant::now() >= deadline {
            log::error(&format!("Previous instance {pid} did not exit before restart"));
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Returns `Some(exit_code)` for one-shot invocations and `None` when the tray
/// window should start.
pub fn dispatch(args: &[String]) -> Option<i32> {
    if args.get(1).map(String::as_str) == Some("--read-gpu-sensors") {
        let gpu = honor_platform::gpu::read_gpu_sensors();
        let value = serde_json::json!({
            "memoryUsedBytes": gpu.memory_used_bytes,
            "memoryTotalBytes": gpu.memory_total_bytes,
            "temperatureC": gpu.temperature_c,
            "utilizationPercent": gpu.utilization_percent,
            "powerWatts": gpu.power_watts,
        });
        println!("{value}");
        return Some(0);
    }
    if args.get(1).map(String::as_str) == Some("--probe-hnsdk") {
        let sdk = HnSdk::load_candidates();
        let gpu_name = gpu::probe_gpu_name();
        let value = match sdk {
            Some(sdk) => serde_json::json!({
                "available": true,
                "fanLevel": sdk.is_fan_level_supported(),
                "fanLevelEnable": sdk.capabilities().fan_level_enable,
                "fanLevelCount": sdk.fan_level_count(),
                "fanLevelMax": sdk.fan_level_max(),
                "systemFan": sdk.is_system_fan_supported(),
                "highPerformanceMode": sdk.supports_high_performance_mode(),
                "hunterMode": sdk.supports_hunter_mode(),
                "modeFlagsAvailable": sdk.mode_flags_available(),
                "basicTuning": sdk.is_basic_tuning_supported(),
                "cpuLimits": sdk.is_cpu_power_limit_supported(),
                "gpuOverclock": sdk.is_gpu_overclock_supported(),
                "is5070Ti": sdk.is_5070ti_gpu(),
                "supportMode": sdk.support_mode(),
                "gpuName": gpu_name,
                "resolvedPath": sdk.resolved_path().to_string_lossy(),
            }),
            None => serde_json::json!({ "available": false, "gpuName": gpu_name }),
        };
        println!("{value}");
        return Some(0);
    }
    if args.get(1).map(String::as_str) == Some("--probe-bios") {
        let mut session =
            honor_platform::wmi::WmiSession::with_timeout(Duration::from_secs(3));
        let probe = honor_platform::sensors::probe_bios_capabilities(&mut session);
        let value = serde_json::to_value(probe).unwrap_or_default();
        println!("{value}");
        return Some(0);
    }
    if args.get(1).map(String::as_str) == Some("--probe-touchpad") {
        let link = honor_devices::input::TouchpadVendorLink::new();
        let value = serde_json::json!({
            "supported": link.is_supported(),
            "forcePad": link.supports_force_pad_feel(),
            "discovery": link.describe_discovery(),
        });
        println!("{value}");
        return Some(0);
    }
    if args.get(1).map(String::as_str) == Some("--probe-capabilities") {
        honor_platform::init_process_security();
        println!("{}", crate::backend::capabilities_json());
        return Some(0);
    }
    let action = cli::parse(args);
    let code = match action {
        CliAction::Tray => return None,
        CliAction::RestartAfter(pid) => {
            if wait_for_previous_process(pid.as_deref()) {
                return None;
            }
            return Some(1);
        }
        CliAction::GpuModeHelper(_) => gpu::run_gpu_mode_helper_from_args(&args[1..]),
        CliAction::CpuPowerLimitsHelper(_) => gpu::run_cpu_power_helper_from_args(&args[1..]),
        CliAction::RunPendingHardwareCommand => {
            privileged::run_pending_command_with(|command| {
                handle_pending_command(&command.argument, &command.value)
            })
        }
        CliAction::Set { argument, value } => {
            let result = hardware::set_core(&argument, &value);
            register_privileged_task_best_effort();
            match result {
                Ok(()) => 0,
                Err(error) => {
                    report_failure(&argument, &error);
                    if error == ApplyError::Unparsed { 2 } else { 1 }
                }
            }
        }
        CliAction::Apply { argument, value } => match hardware::apply_core(&argument, &value) {
            Ok(()) => 0,
            Err(error) => {
                log::error(&format!("Command {argument} failed: {error:?}"));
                if error == ApplyError::Unparsed { 2 } else { 1 }
            }
        },
        CliAction::InstallPrivilegedTasks => match privileged::ensure_registered() {
            Ok(()) => 0,
            Err(error) => {
                log::error(&format!("Could not register the privileged hardware task: {error}"));
                1
            }
        },
        CliAction::UninstallPrivilegedTasks => {
            crate::uninstall::uninstall_privileged_tasks_exit_code()
        }
        CliAction::RemovePrivilegedTask => crate::uninstall::remove_privileged_task_exit_code(),
        CliAction::WriteBatteryReport(path) => {
            let code = write_battery_report(path.as_deref());
            if code == 0 {
                register_privileged_task_best_effort();
            }
            code
        }
        CliAction::EnableDiagnosticPolicy => {
            if let Err(error) = crate::services::enable_diagnostic_service() {
                log::error(&error);
                1
            } else {
                register_privileged_task_best_effort();
                0
            }
        }
        CliAction::GrantBrightnessAccess(_) => {
            if crate::uninstall::grant_acpi_access() {
                register_privileged_task_best_effort();
                0
            } else {
                log::error("Could not grant Honor ACPI access.");
                1
            }
        }
        CliAction::GrantCameraAccess(_) => {
            if crate::uninstall::grant_camera_access() {
                register_privileged_task_best_effort();
                0
            } else {
                log::error("Could not grant camera switch access.");
                1
            }
        }
        CliAction::ExportDrivers { path, run_id } => {
            crate::drivers::export_drivers_cli(path.as_deref(), run_id.as_deref())
        }
        CliAction::ImportDrivers { path, run_id } => {
            crate::drivers::import_drivers_cli(path.as_deref(), run_id.as_deref())
        }
        CliAction::Unknown(argument) => {
            log::error(&format!("Unknown command line argument: {argument}"));
            2
        }
    };
    Some(code)
}


fn write_battery_report(path: Option<&str>) -> i32 {
    let canonical = shell::local_data_dir().join("battery-report.html");
    let output = match path.filter(|value| !value.trim().is_empty()) {
        Some(path) => {
            let candidate = std::path::PathBuf::from(path);
            let direct = candidate
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .eq_ignore_ascii_case(
                    canonical
                        .to_string_lossy()
                        .replace('/', "\\")
                        .trim_end_matches('\\'),
                );
            let canonical_match = candidate
                .canonicalize()
                .ok()
                .zip(canonical.canonicalize().ok())
                .map(|(left, right)| left == right)
                .unwrap_or(false);
            if !direct && !canonical_match {
                log::error("Refusing battery report output outside the application data folder");
                return 2;
            }
            canonical.clone()
        }
        None => canonical,
    };
    let result = Command::new("powercfg")
        .arg("/batteryreport")
        .arg("/duration")
        .arg("14")
        .arg("/output")
        .arg(&output)
        .status();
    match result {
        Ok(status) if status.success() && output.is_file() => 0,
        Ok(status) => {
            log::error(&format!("powercfg /batteryreport exited with {status}"));
            1
        }
        Err(error) => {
            log::error(&format!("Could not start powercfg: {error}"));
            1
        }
    }
}

#[allow(dead_code)]
fn _elevation_type_anchor(_: Elevation) {}
