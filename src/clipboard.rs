//! Clipboard helpers: copying text and watching for copied links.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::util::looks_like_url;

/// Copies text to the system clipboard.
pub fn copy(text: &str) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_text(text.to_string()).map_err(|e| e.to_string())
}

/// Reads text from the system clipboard.
pub fn paste() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

/// Spawns a thread that sends every newly copied link to `tx` while `enabled` is true.
pub fn watch(enabled: Arc<AtomicBool>, tx: UnboundedSender<String>) {
    std::thread::spawn(move || {
        let mut last = String::new();
        loop {
            std::thread::sleep(Duration::from_millis(1000));
            if !enabled.load(Ordering::Relaxed) {
                continue;
            }
            let Some(text) = paste() else { continue };
            if text != last {
                last = text.clone();
                if looks_like_url(text.split_whitespace().next().unwrap_or("")) && tx.send(text).is_err() {
                    return;
                }
            }
        }
    });
}
