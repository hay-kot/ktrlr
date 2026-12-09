//! The mechanics of a config file the daemon watches while it runs (`daemon.json`, `actions.yml`).
//! A file's own parsing, last-good value and events stay with the file; this module owns the watch,
//! the debounce and the `<name>.error` file.

use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};

/// Editors save in several steps (truncate, write, rename); one load after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// How often the thread looks at the file's modified time and size. A file event can come seconds late on a loaded macOS
/// (6.4 s measured with many daemons running, t-0cvzvf00), or not at all when the watch could not start; this check applies
/// the edit anyway.
const STAT_EVERY: Duration = Duration::from_secs(1);

enum Signal {
    Edit,
    /// Read the file again, and let the reload skip when nothing is new: the file's modified time or size changed.
    Check,
    /// The file watch is live, so read the file again: an edit before this point produced no event. The thread keeps the watcher.
    Watching(notify::RecommendedWatcher),
    Stop,
}

/// Keeps a file's watch and its reload thread alive. Dropping it stops both.
pub struct Watch {
    signals: mpsc::Sender<Signal>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

/// Starts a thread that watches `folder` and calls `reload` once per burst of edits to `file`.
/// `reload` gets `settled`: true when the burst held only a check and no file event, so the caller may skip a read that finds
/// nothing new. It returns false to end the thread.
///
/// Returns at once, and the file watch is set up on a thread of its own: on macOS notify's `watch` rebuilds the FSEvents
/// stream and waits for its run loop, which takes seconds when fseventsd is busy. Meanwhile, and after, the thread checks the
/// file's modified time and size every `STAT_EVERY`, so an edit applies within about a second even when no file event comes.
/// When the watch goes live the thread reads the file again, so an edit made before it still applies.
pub fn watch(thread_name: &str, folder: &Path, file: &'static str, reload: impl FnMut(bool) -> bool + Send + 'static) -> io::Result<Watch> {
    start(thread_name, folder, file, true, reload)
}

fn start(thread_name: &str, folder: &Path, file: &'static str, file_events: bool, mut reload: impl FnMut(bool) -> bool + Send + 'static) -> io::Result<Watch> {
    let (tx, rx) = mpsc::channel::<Signal>();
    let folder = folder.to_path_buf();
    let events = tx.clone();
    let setup_name = format!("{thread_name}-setup");
    std::thread::Builder::new().name(thread_name.into()).spawn(move || {
        let path = folder.join(file);
        // Set up apart: it can take longer than a test waits for an edit to apply, and the stat check must run meanwhile.
        if file_events {
            let spawned = std::thread::Builder::new().name(setup_name).spawn(move || {
                if let Some(watcher) = watch_folder(&folder, file, events.clone()) {
                    let _ = events.send(Signal::Watching(watcher));
                }
            });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, file, "cannot start the config file watcher");
            }
        }
        let mut _watcher = None;
        let mut signal = Signal::Check;
        loop {
            let mut settled = true;
            if !take(signal, &mut settled, &mut _watcher) {
                return;
            }
            while let Ok(next) = rx.recv_timeout(DEBOUNCE) {
                if !take(next, &mut settled, &mut _watcher) {
                    return;
                }
            }
            let seen = stamp(&path);
            if !reload(settled) {
                return;
            }
            signal = loop {
                match rx.recv_timeout(STAT_EVERY) {
                    Ok(next) => break next,
                    Err(mpsc::RecvTimeoutError::Timeout) if stamp(&path) != seen => break Signal::Check,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            };
        }
    })?;
    Ok(Watch { signals: tx })
}

/// Folds one signal into the burst: false on stop. An edit unsettles the burst, and a live watcher is kept.
fn take(signal: Signal, settled: &mut bool, watcher: &mut Option<notify::RecommendedWatcher>) -> bool {
    match signal {
        Signal::Stop => false,
        Signal::Edit => {
            *settled = false;
            true
        }
        Signal::Check => true,
        Signal::Watching(live) => {
            *watcher = Some(live);
            true
        }
    }
}

/// The file's modified time and size, or None when it is missing: a change in either is an edit.
fn stamp(path: &Path) -> Option<(Option<std::time::SystemTime>, u64)> {
    std::fs::metadata(path).ok().map(|meta| (meta.modified().ok(), meta.len()))
}

/// Watches the folder, because an editor that saves by renaming a new file over `file` ends the watch of the old file.
/// Only `file` counts: a reload writes `<name>.error` into the same folder, and reacting to it would loop.
fn watch_folder(folder: &Path, file: &'static str, signals: mpsc::Sender<Signal>) -> Option<notify::RecommendedWatcher> {
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && event.paths.iter().any(|p| p.file_name().is_some_and(|n| n == file))
        {
            let _ = signals.send(Signal::Edit);
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!(error = %e, file, "cannot start the config file watcher");
            return None;
        }
    };
    if let Err(e) = watcher.watch(folder, RecursiveMode::NonRecursive) {
        tracing::warn!(error = %e, file, folder = %folder.display(), "cannot watch the config file");
        return None;
    }
    Some(watcher)
}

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

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn an_edit_applies_without_a_file_event() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        std::fs::write(&file, "{}").unwrap();
        let (tx, rx) = mpsc::channel();
        let read = file.clone();
        let _watch = start("config-file-test", dir.path(), "daemon.json", false, move |settled| tx.send((settled, std::fs::read_to_string(&read).unwrap_or_default())).is_ok()).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(first, (true, "{}".to_owned()), "the thread reads the file once it starts");

        std::fs::write(&file, r#"{"log": "debug"}"#).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let (_, text) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("the stat check saw the edit");
            if text.contains("debug") {
                break;
            }
        }
    }
}
