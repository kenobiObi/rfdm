//! Minimal append-only file logger (the terminal is owned by the TUI).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

pub fn init(path: &Path) {
    // Rotate when the log grows too large.
    if std::fs::metadata(path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = LOG.set(Mutex::new(file));
    }
}

pub fn log(level: &str, message: &str) {
    if let Some(file) = LOG.get() {
        if let Ok(mut f) = file.lock() {
            let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(f, "{now} [{level}] {message}");
        }
    }
}
