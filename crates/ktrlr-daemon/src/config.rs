//! `<config home>/daemon.json`: the daemon's own settings, reloaded while it runs.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use serde::Deserialize;
use tracing_subscriber::EnvFilter;

const FILE: &str = "daemon.json";
const ERROR_FILE: &str = "daemon.error";
/// Editors save in several steps (truncate, write, rename); one load after the
/// burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// A `tracing` env-filter string.
    pub log: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { log: "info".into() }
    }
}

/// Reads `daemon.json` in `home`. A missing file is the default config. A file
/// that cannot be read or parsed, has an unknown key or has an invalid `log`
/// filter returns `previous` and writes the reason to `daemon.error`; any other
/// outcome removes `daemon.error`.
pub fn load(home: &Path, previous: &Config) -> Config {
    match read(home) {
        Ok(config) => {
            remove_if_present(&home.join(ERROR_FILE));
            config
        }
        Err(reason) => {
            tracing::warn!(%reason, "daemon.json not applied");
            if let Err(e) = fs::write(home.join(ERROR_FILE), format!("{reason}\n")) {
                tracing::warn!(error = %e, "cannot write daemon.error");
            }
            previous.clone()
        }
    }
}

fn read(home: &Path) -> Result<Config, String> {
    let path = home.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let config: Config = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    EnvFilter::try_new(&config.log).map_err(|e| format!("{}: invalid log filter {:?}: {e}", path.display(), config.log))?;
    Ok(config)
}

fn remove_if_present(path: &Path) {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(error = %e, path = %path.display(), "cannot remove stale error file");
    }
}

/// Watches `home` (created when missing) and calls `on_change` with the config
/// after each change to `daemon.json`, starting from `initial` as the last good
/// config. Dropping the watcher ends the reload thread.
pub fn watch(home: &Path, initial: Config, on_change: impl Fn(Config) + Send + 'static) -> notify::Result<notify::RecommendedWatcher> {
    fs::create_dir_all(home)?;
    let (tx, rx) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // Only `daemon.json`: the reload writes `daemon.error` into the same
        // directory, and reacting to it would loop.
        if let Ok(event) = event
            && event.paths.iter().any(|p| p.file_name().is_some_and(|n| n == FILE))
        {
            let _ = tx.send(());
        }
    })?;
    watcher.watch(home, RecursiveMode::NonRecursive)?;
    let home = home.to_path_buf();
    std::thread::spawn(move || {
        let mut current = initial;
        while rx.recv().is_ok() {
            while rx.recv_timeout(DEBOUNCE).is_ok() {}
            current = load(&home, &current);
            on_change(current.clone());
        }
    });
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use super::*;

    fn write(home: &Path, text: &str) {
        fs::write(home.join(FILE), text).unwrap();
    }

    fn error_file(home: &Path) -> Option<String> {
        fs::read_to_string(home.join(ERROR_FILE)).ok()
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_missing_file_is_the_default_and_clears_a_stale_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(ERROR_FILE), "old").unwrap();
        assert_eq!(load(dir.path(), &Config { log: "debug".into() }), Config::default());
        assert_eq!(error_file(dir.path()), None);
    }

    #[test]
    fn invalid_json_keeps_the_previous_config_and_writes_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "{ nope");
        let previous = Config { log: "debug".into() };
        assert_eq!(load(dir.path(), &previous), previous);
        assert!(error_file(dir.path()).unwrap().contains("daemon.json"));
    }

    #[test]
    fn a_valid_file_applies_and_removes_the_error() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "{ nope");
        load(dir.path(), &Config::default());
        write(dir.path(), r#"{"log": "ktrlr_daemon=debug"}"#);
        assert_eq!(load(dir.path(), &Config::default()).log, "ktrlr_daemon=debug");
        assert_eq!(error_file(dir.path()), None);
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), r#"{"logg": "debug"}"#);
        assert_eq!(load(dir.path(), &Config::default()), Config::default());
        assert!(error_file(dir.path()).unwrap().contains("logg"));
    }

    #[test]
    fn a_bad_filter_string_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), r#"{"log": "info,foo=notalevel"}"#);
        assert_eq!(load(dir.path(), &Config::default()), Config::default());
        assert!(error_file(dir.path()).unwrap().contains("invalid log filter"));
    }

    #[test]
    fn the_watcher_reports_errors_and_applies_the_next_good_file() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let _watcher = watch(dir.path(), Config::default(), move |c| sink.lock().unwrap().push(c.log)).unwrap();

        write(dir.path(), "{ nope");
        wait_for("daemon.error", || error_file(dir.path()).is_some());

        write(dir.path(), r#"{"log": "debug"}"#);
        wait_for("daemon.error to go", || error_file(dir.path()).is_none());
        wait_for("on_change with debug", || seen.lock().unwrap().last().is_some_and(|l| l == "debug"));
    }
}
