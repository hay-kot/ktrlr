//! `file.watch`: sends `file.changed` on the `drive` topic when a file of this machine changes, for a
//! view that shows a file outside Drive (a ktrlr://file link).
//!
//! A watch is a lease: it ends `LEASE` after the last `file.watch` for the file, so a view that closes,
//! or an app that dies or loses its link to this machine, leaves nothing behind. A view renews it while
//! it is open.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant};

use ktrlr_ops::core::drive::{FileWatch as FileWatchOp, FileWatchOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;

use crate::{Inner, Router, lock};

pub(crate) const LEASE: Duration = Duration::from_secs(10 * 60);
/// More open file views than anyone keeps; it bounds what a caller in a loop can make the daemon watch.
const MAX_FILES: usize = 256;
/// Editors write a file in several steps; one event covers them.
const DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(crate) struct FileWatch {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    watcher: Option<RecommendedWatcher>,
    /// By the path as the caller gave it, which `file.changed` sends back.
    files: HashMap<PathBuf, Watched>,
    /// How many watched files each watched folder holds.
    dirs: HashMap<PathBuf, usize>,
}

struct Watched {
    until: Instant,
    dir: PathBuf,
    /// The spellings an event can use for the file: as given, and through resolved folders (/tmp is /private/tmp on macOS).
    names: Vec<PathBuf>,
}

pub(crate) fn handlers(router: &mut Router) {
    router.bind_free::<FileWatchOp>(|inner, _, input| {
        watch(inner, Path::new(&input.path))?;
        Ok(FileWatchOut { machine: LOCAL.to_owned(), path: input.path, lease_secs: LEASE.as_secs() })
    });
}

/// The folder is watched, not the file: an editor that saves by writing a new file and renaming it over the old
/// one replaces the file, and a watch on the old file would see nothing after the first save.
fn watch(inner: &Arc<Inner>, path: &Path) -> Result<(), RpcError> {
    if !path.is_absolute() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not an absolute path", path.display())));
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} names no file", path.display())));
    };
    if path.is_dir() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is a folder", path.display())));
    }
    let dir = dunce::canonicalize(parent).map_err(|e| RpcError::new(ErrorKind::NotFound, format!("{}: {e}", parent.display())))?;
    let mut state = lock(&inner.file_watch.state);
    prune(&mut state, Instant::now());
    let until = Instant::now() + LEASE;
    if let Some(watched) = state.files.get_mut(path) {
        watched.until = until;
        return Ok(());
    }
    if state.files.len() >= MAX_FILES {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this machine already watches {MAX_FILES} files")));
    }
    if state.watcher.is_none() {
        state.watcher = Some(start(Arc::downgrade(inner))?);
    }
    if !state.dirs.contains_key(&dir) {
        let watcher = state.watcher.as_mut().expect("made above");
        watcher.watch(&dir, RecursiveMode::NonRecursive).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("cannot watch {}: {e}", dir.display())))?;
    }
    *state.dirs.entry(dir.clone()).or_default() += 1;
    let names = vec![path.to_owned(), parent.join(name), dir.join(name)];
    state.files.insert(path.to_owned(), Watched { until, dir, names });
    Ok(())
}

/// Ends the leases that ran out, and the folder watches no file needs any more.
fn prune(state: &mut State, now: Instant) {
    let expired: Vec<PathBuf> = state.files.iter().filter(|(_, w)| w.until <= now).map(|(path, _)| path.clone()).collect();
    for path in expired {
        let Some(watched) = state.files.remove(&path) else { continue };
        let left = state.dirs.get_mut(&watched.dir).map(|n| {
            *n -= 1;
            *n
        });
        if left == Some(0) {
            state.dirs.remove(&watched.dir);
            if let Some(watcher) = state.watcher.as_mut() {
                let _ = watcher.unwatch(&watched.dir);
            }
        }
    }
}

fn start(inner: Weak<Inner>) -> Result<RecommendedWatcher, RpcError> {
    let (tx, rx) = mpsc::channel::<PathBuf>();
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        for path in event.paths {
            let _ = tx.send(path);
        }
    })
    .map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot watch files: {e}")))?;
    // The thread ends when the watcher, and with it the sender, is dropped with the daemon.
    std::thread::Builder::new()
        .name("file-watch".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut paths = vec![first];
                while let Ok(path) = rx.recv_timeout(DEBOUNCE) {
                    paths.push(path);
                }
                let Some(inner) = inner.upgrade() else { return };
                for path in changed(&inner, &paths) {
                    inner.state().hub.publish(Topic::Drive, "file.changed", json!({ "machine": LOCAL, "path": path }));
                }
            }
        })
        .map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot start the file watcher: {e}")))?;
    Ok(watcher)
}

/// The watched files, as their callers gave them, that `paths` from the watcher name.
fn changed(inner: &Inner, paths: &[PathBuf]) -> Vec<String> {
    let mut state = lock(&inner.file_watch.state);
    prune(&mut state, Instant::now());
    let mut hits: Vec<String> = state.files.iter().filter(|(_, w)| w.names.iter().any(|name| paths.contains(name))).map(|(path, _)| path.display().to_string()).collect();
    hits.sort();
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watched(state: &mut State, path: &str, dir: &str, until: Instant) {
        *state.dirs.entry(PathBuf::from(dir)).or_default() += 1;
        state.files.insert(PathBuf::from(path), Watched { until, dir: PathBuf::from(dir), names: vec![PathBuf::from(path)] });
    }

    #[test]
    fn a_lease_that_ran_out_ends_and_frees_its_folder_once_no_file_needs_it() {
        let now = Instant::now();
        let mut state = State::default();
        watched(&mut state, "/a/one.md", "/a", now);
        watched(&mut state, "/a/two.md", "/a", now + LEASE);
        watched(&mut state, "/b/three.md", "/b", now);
        prune(&mut state, now);
        assert_eq!(state.files.keys().collect::<Vec<_>>(), vec![Path::new("/a/two.md")]);
        assert_eq!(state.dirs, HashMap::from([(PathBuf::from("/a"), 1)]));
    }
}
