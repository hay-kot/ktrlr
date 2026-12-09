//! The mechanics of a config file the daemon watches while it runs (`daemon.json`, `actions.yml`).
//! A file's own parsing, last-good value and events stay with the file; the watch and its debounce come from
//! `ktrlr-config-watch`, shared with the Ktrlr Cloud server, and this module owns the `<name>.error` file.

use std::io;
use std::path::Path;

pub use ktrlr_config_watch::{Watch, start};

/// Records why the newest text of `file` was refused, in `error_file` beside it, and logs it.
pub fn write_error(file: &Path, error_file: &Path, reason: &str) {
    tracing::warn!(path = %file.display(), reason = %ktrlr_proto::log::redact(reason), "config file not applied; the last good one stays");
    if let Err(e) = std::fs::write(error_file, format!("{reason}\n")) {
        tracing::warn!(error = %e, path = %error_file.display(), "cannot write the config error file");
    }
}

/// Removes the error file after a good edit, or when the file is gone. An error file that was there means `file` was refused
/// before, so its removal is logged: the log then shows when a bad edit was fixed.
pub fn clear_error(file: &Path, error_file: &Path) {
    match std::fs::remove_file(error_file) {
        Ok(()) => tracing::info!(path = %file.display(), "config file error cleared: the file applies or is gone"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, path = %error_file.display(), "cannot remove stale error file"),
    }
}
