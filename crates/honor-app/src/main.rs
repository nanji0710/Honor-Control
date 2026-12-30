#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "512"]

mod backend;
mod battery_info;
mod cli;
mod devices;
mod dialogs;
mod drivers;
mod gestures;
mod hooks;
mod keepawake;
mod hardware;
mod headless;
mod instance;
mod log;
mod prefs;
mod services;
mod store;
mod updater;
mod updater_bridge;
mod system;

use std::sync::Arc;
use std::time::{Duration, Instant};

use honor_platform::privileged::{self, Elevation};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    backend: Arc<backend::Backend>,
}

#[tauri::command]
fn bootstrap() -> serde_json::Value {
    backend::bootstrap_json()
}

#[tauri::command]
fn get_state() -> serde_json::Value {
    backend::state_json()
}

#[tauri::command]
fn get_page(page_id: String) -> serde_json::Value {
    let full = backend::state_json();
    if page_id == "drivers" {
        full.get("drivers").cloned().unwrap_or(serde_json::Value::Null)
    } else {
        full
    }
}

#[tauri::command]
async fn execute(
    command: String,
    value: Option<serde_json::Value>,
    request_id: Option<String>,
    state: State<'_, AppState>,
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<serde_json::Value, String> {
    let backend = state.backend.clone();
    let command_for_work = command.clone();
    let value_for_work = value.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        backend.execute(&command_for_work, value_for_work.as_ref())
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({
            "outcome": "failed",
            "message": format!("command task failed: {error}")
        })
    });
    let mut result = result;
    if let Some(request_id) = request_id {
        result["requestId"] = serde_json::Value::String(request_id);
    }
    if result.get("outcome").and_then(|v| v.as_str()) == Some("applied") {
        let _ = app.emit("state-changed", serde_json::Value::Null);
        refresh_sensors_in_background();
        if command == "settings.set_placement" {
            if let Some(placement) = value.as_ref().and_then(|v| v.as_str()) {
                apply_window_placement(&window, placement);
            }
        }
        if command == "settings.cleanup_and_exit" {
            let app_handle = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let _ = honor_platform::shell::set_autostart_enabled(false);
                let _ = std::process::Command::new("reg")
                    .args(["delete", r"HKCU\Software\HonorMagicBookHelper", "/f"])
                    .status();
                let _ = std::fs::remove_dir_all(log::data_dir());
                app_handle.exit(0);
            });
        }
    }
    Ok(result)
}

fn refresh_sensors_in_background() {
    std::thread::spawn(|| {
        let _ = privileged::run_privileged_command_short(
            "--read-sensors",
            &honor_platform::shell::new_guid_hex(),
            Elevation::Never,
        );
    });
}

#[tauri::command]
fn window_action(window: tauri::Window, action: String) -> Result<serde_json::Value, String> {
    match action.as_str() {
        "close" => {
            let _ = window.set_skip_taskbar(true);
            window.hide().map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "minimize" => {
            window.minimize().map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "toggle_topmost" => {
            let current = window.is_always_on_top().unwrap_or(false);
            let next = !current;
            window.set_always_on_top(next).map_err(|e| e.to_string())?;
            store::write_bool(honor_core::settings::keys::CONTROL_PANEL_TOP_MOST, next);
            Ok(serde_json::json!({ "ok": true, "topmost": next }))
        }
        "reset_position" => {
            window.center().map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "open_log" => {
            let path = log::data_dir();
            let _ = std::process::Command::new("explorer.exe")
                .arg(path)
                .spawn();
            Ok(serde_json::json!({ "ok": true }))
        }
        "open_drivers" => Ok(serde_json::json!({ "ok": true, "navigate": "drivers" })),
        _ => Err(format!("unknown window action: {action}")),
    }
}

fn apply_window_placement(window: &tauri::WebviewWindow, placement: &str) {
    let _ = window.center();
    if placement == "left" {
        if let (Ok(Some(monitor)), Ok(size)) = (window.current_monitor(), window.outer_size()) {
            let position = monitor.position();
            let monitor_size = monitor.size();
            let y = position.y + ((monitor_size.height as i32 - size.height as i32) / 2).max(0);
            let _ = window.set_position(tauri::PhysicalPosition::new(
                position.x + 24,
                y,
            ));
        }
    }
}

fn show_panel(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_skip_taskbar(false);
        let _ = window.show();
        let _ = window.unminimize();
        let topmost = store::bool_default_true(honor_core::settings::keys::CONTROL_PANEL_TOP_MOST);
        let _ = window.set_always_on_top(topmost);
        let _ = window.set_focus();
    }
}

fn hide_panel(window: &tauri::Window) {
    let _ = window.set_skip_taskbar(true);
    let _ = window.hide();
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开面板", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut builder = TrayIconBuilder::with_id("honor-tray")
        .menu(&menu)
        .tooltip("HonorMagicBook Helper")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_panel(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_panel(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

fn spawn_sensor_poller(app: AppHandle) {
    std::thread::spawn(move || {
        let mut last_refresh = Instant::now() - Duration::from_secs(30);
        let mut seconds = 0u64;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            seconds += 1;
            let _ = app.emit("sensors-changed", serde_json::Value::Null);
            let power = system::read_power_status();
            let stop_on_unplug = store::bool_default_true(
                honor_core::settings::keys::KEEP_AWAKE_STOP_ON_UNPLUG,
            );
            if keepawake::handle_power_status(power.ac_online, stop_on_unplug) {
                let _ = app.emit("state-changed", serde_json::Value::Null);
            }
            if seconds % 10 == 0 {
                backend::check_one_time_restore();
                backend::check_scheduled_settings();
            }
            if last_refresh.elapsed() >= Duration::from_secs(30)
                && privileged::are_tasks_available()
            {
                last_refresh = Instant::now();
                let _ = privileged::run_privileged_command_short(
                    "--read-sensors",
                    &honor_platform::shell::new_guid_hex(),
                    Elevation::Never,
                );
            }
        }
    });
}

fn main() {
    // Headless task/helper modes must run before Tauri or WebView2 are touched.
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = headless::dispatch(&args) {
        std::process::exit(code);
    }

    let guard = match instance::acquire_or_signal() {
        Ok(Some(guard)) => guard,
        Ok(None) => return,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let _ = privileged::ensure_tray_slot_mutex();
    privileged::clear_pending_command();
    backend::init_gpu_cache();

    let state = AppState {
        backend: Arc::new(backend::Backend::new()),
    };

    let builder = tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            get_state,
            get_page,
            execute,
            window_action
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                hide_panel(window);
            }
        })
        .setup(move |app| {
            build_tray(app.handle())?;
            let handle = app.handle().clone();
            instance::spawn_activation_listener(guard, move || {
                let app = handle.clone();
                let show_app = app.clone();
                let _ = app.run_on_main_thread(move || show_panel(&show_app));
            });
            devices::init_device_probe();
            hooks::init();
            std::thread::spawn(|| {
                honor_audio::microphone::start_background_probe_if_needed();
                honor_audio::call_noise::start_background_probe_if_needed();
            });
            let gesture_handle = app.handle().clone();
            gestures::start(move || {
                let handle = gesture_handle.clone();
                let show_handle = handle.clone();
                let _ = handle.run_on_main_thread(move || show_panel(&show_handle));
            });
            spawn_sensor_poller(app.handle().clone());
            // Start with a fresh snapshot if the privileged task can run silently.
            std::thread::spawn(|| {
                let _ = privileged::run_privileged_command_short(
                    "--read-sensors",
                    &honor_platform::shell::new_guid_hex(),
                    Elevation::Never,
                );
                backend::restore_startup_settings();
            });
            Ok(())
        });

    builder
        .run(tauri::generate_context!())
        .expect("error while running HonorMagicBook Helper");
}
