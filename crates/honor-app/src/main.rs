#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "512"]

mod backend;
mod background;
mod battery_info;
mod cli;
mod devices;
mod dialogs;
mod drivers;
mod events;
mod gestures;
mod hooks;
mod keepawake;
mod hardware;
mod headless;
mod instance;
mod log;
mod native;
mod notifications;
mod prefs;
mod services;
mod store;
mod system;
mod tray;
mod uninstall;
mod updater;
mod updater_bridge;

use std::sync::Arc;

use honor_platform::privileged;

fn main() {
    log::install_panic_hook();
    // Headless task/helper modes must run before any UI or WebView-free window code.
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

    let backend = Arc::new(backend::Backend::new());
    native::run(backend, guard);
}
