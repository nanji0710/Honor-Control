//! Bridge between the Tauri backend and the application updater.

use crate::updater;

pub fn check_update() -> Result<Option<String>, String> {
    updater::check_current().map(|_| None)
}

pub fn install_update() -> Result<Option<String>, String> {
    updater::install_available(
        |progress| {
            crate::log::info(&format!(
                "Application update: {:?} {}%",
                progress.phase, progress.percent
            ));
        },
        || std::process::exit(0),
    )
    .map(|()| None)
}
