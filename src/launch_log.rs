//! With KTRLR_APP_LAUNCH_LOG=<file>, one JSON line per launch step goes there: `{"ms": <since main>, "step": ..., "detail": ...}`.
//! It times the path from app start to each terminal's first painted content. Steps that repeat (a pane's attach, a
//! later core reconnect) are logged each time; a reader takes the first of each.

use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();
static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn start() {
    START.get_or_init(Instant::now);
    let Some(path) = std::env::var_os("KTRLR_APP_LAUNCH_LOG") else { return };
    if let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
        mark("main", "");
    }
}

pub fn enabled() -> bool {
    FILE.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub fn mark(step: &str, detail: &str) {
    let mut file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(f) = file.as_mut() else { return };
    let ms = START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
    let line = serde_json::json!({ "ms": (ms * 10.0).round() / 10.0, "step": step, "detail": detail });
    let _ = writeln!(f, "{line}");
}
