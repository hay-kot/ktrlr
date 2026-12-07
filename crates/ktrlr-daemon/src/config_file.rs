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

enum Signal {
    Edit,
    /// The watch is live: read the file again, because an edit before this point produced no event.
    WatchLive,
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
/// `reload` gets `settled`: true when the burst held only the watch-live signal and no edit, so the
/// caller may skip a read that finds nothing new. It returns false to end the thread.
///
/// Returns at once: on macOS notify's `watch` rebuilds the FSEvents stream and waits for its run loop,
/// which takes seconds when fseventsd is busy, and the daemon must not wait for that before it serves.
/// The thread sets the watch up, then reloads, so an edit made before the watch was live still applies.
pub fn watch(thread_name: &str, folder: &Path, file: &'static str, mut reload: impl FnMut(bool) -> bool + Send + 'static) -> io::Result<Watch> {
    let (tx, rx) = mpsc::channel::<Signal>();
    let folder = folder.to_path_buf();
    let events = tx.clone();
    std::thread::Builder::new().name(thread_name.into()).spawn(move || {
        let _watcher = watch_folder(&folder, file, events);
        while let Ok(signal) = rx.recv() {
            let mut settled = matches!(signal, Signal::WatchLive);
            if matches!(signal, Signal::Stop) {
                return;
            }
            while let Ok(next) = rx.recv_timeout(DEBOUNCE) {
                match next {
                    Signal::Stop => return,
                    Signal::Edit => settled = false,
                    Signal::WatchLive => {}
                }
            }
            if !reload(settled) {
                return;
            }
        }
    })?;
    Ok(Watch { signals: tx })
}

/// Watches the folder, because an editor that saves by renaming a new file over `file` ends the watch of the old file.
/// Only `file` counts: a reload writes `<name>.error` into the same folder, and reacting to it would loop.
fn watch_folder(folder: &Path, file: &'static str, signals: mpsc::Sender<Signal>) -> Option<notify::RecommendedWatcher> {
    let live = signals.clone();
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
    let _ = live.send(Signal::WatchLive);
    Some(watcher)
}

/// Records why the newest text of the file was refused, beside the file.
pub fn write_error(error_file: &Path, reason: &str) {
    if let Err(e) = std::fs::write(error_file, format!("{reason}\n")) {
        tracing::warn!(error = %e, path = %error_file.display(), "cannot write the config error file");
    }
}

/// Removes the error file after a good edit, or when the file is gone.
pub fn clear_error(error_file: &Path) {
    if let Err(e) = std::fs::remove_file(error_file)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(error = %e, path = %error_file.display(), "cannot remove stale error file");
    }
}
