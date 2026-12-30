//! Minimal rotating file log shared with the Rust application and helper modes.
//!
//! Keeps the C# log path `%LOCALAPPDATA%\HonorMagicBookHelper\HonorMagicBookHelper.log`
//! so existing support instructions and log collection keep working.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const LOG_FILE: &str = "HonorMagicBookHelper.log";
const MAX_LOG_BYTES: u64 = 1024 * 1024;

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("HonorMagicBookHelper")
}

pub fn log_path() -> PathBuf {
    data_dir().join(LOG_FILE)
}

fn rotate_if_needed(path: &PathBuf) {
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if metadata.len() < MAX_LOG_BYTES {
        return;
    }
    let rotating = path.with_extension("log.rotating");
    let previous = path.with_extension("log.1");
    let _ = fs::remove_file(&rotating);
    if fs::rename(path, &rotating).is_err() {
        return;
    }
    let _ = fs::remove_file(&previous);
    let _ = fs::rename(&rotating, &previous);
}

pub fn write(level: &str, message: &str) {
    let Ok(_guard) = LOG_LOCK.lock() else {
        return;
    };
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    rotate_if_needed(&path);
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "[{timestamp}] [{level}] {message}");
    }
}

pub fn info(message: &str) {
    write("INFO", message);
}

pub fn error(message: &str) {
    write("ERROR", message);
}
