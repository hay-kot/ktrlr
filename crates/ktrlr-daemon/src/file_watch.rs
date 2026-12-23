//! `file.watch`: sends `file.changed` on the `drive` topic when a file of this machine changes, for a
//! view that shows a file outside Drive (a ktrlr://file link).
//!
//! A watch is a lease: it ends `LEASE` after the last `file.watch` for the file, so a view that closes,
//! or an app that dies or loses its link to this machine, leaves nothing behind. A view renews it while
//! it is open.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant};

use ktrlr_config_watch::{Stamp, StopsApart, stamp, start_in_turn};

use ktrlr_ops::core::drive::{FileWatch as FileWatchOp, FileWatchOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;

use crate::{Inner, Router, lock};

pub(crate) const LEASE: Duration = Duration::from_secs(10 * 60);
/// More open file views than anyone keeps; it bounds what a caller in a loop can make the daemon watch.
const MAX_FILES: usize = 256;
/// Editors write a file in several steps; one look covers them.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// How often the watched files are looked at. On a loaded macOS FSEvents can take many seconds to start a watch or deliver an
/// event (t-8gb3ncx8), so this look is what makes a change seen; the folder watches only make it sooner.
const CHECK_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct FileWatch {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Wakes the thread that looks at the files. None until the first watch starts it.
    look: Option<mpsc::Sender<()>>,
    /// By the path as the caller gave it, which `file.changed` sends back.
    files: HashMap<PathBuf, Watched>,
    /// How many watched files each watched folder holds.
    dirs: HashMap<PathBuf, usize>,
    /// Each folder's file watch, once it is live.
    watchers: HashMap<PathBuf, StopsApart<RecommendedWatcher>>,
}

struct Watched {
    until: Instant,
    dir: PathBuf,
    /// The file's modified time and size at the last look, or None while it is missing.
    stamp: Stamp,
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
    let Some(parent) = path.parent().filter(|_| path.file_name().is_some()) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} names no file", path.display())));
    };
    if path.is_dir() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is a folder", path.display())));
    }
    let dir = dunce::canonicalize(parent).map_err(|e| RpcError::new(ErrorKind::NotFound, format!("{}: {e}", parent.display())))?;
    let seen = stamp(path);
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
    let look = match &state.look {
        Some(look) => look.clone(),
        None => {
            let look = start_looking(Arc::downgrade(inner))?;
            state.look = Some(look.clone());
            look
        }
    };
    if !state.dirs.contains_key(&dir) && inner.options.file_events {
        watch_folder_soon(inner, dir.clone(), look);
    }
    *state.dirs.entry(dir.clone()).or_default() += 1;
    state.files.insert(path.to_owned(), Watched { until, dir, stamp: seen });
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
            state.watchers.remove(&watched.dir);
        }
    }
}

/// Sets up the folder's file watch on a thread of its own: on macOS a new watch can take many seconds, and `file.watch` must
/// answer at once. The watch is kept only if a file still needs the folder once it is live.
fn watch_folder_soon(inner: &Arc<Inner>, dir: PathBuf, look: mpsc::Sender<()>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("file-watch-setup".into()).spawn(move || {
        let Some(watcher) = start_in_turn(|| needs_folder(&reach, &dir), || watch_folder(&dir, look.clone())) else { return };
        let Some(inner) = reach.upgrade() else { return };
        let mut state = lock(&inner.file_watch.state);
        if state.dirs.contains_key(&dir) {
            state.watchers.insert(dir, StopsApart::new(watcher));
        }
        drop(state);
        // An edit made while the watch started produced no event.
        let _ = look.send(());
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start a file watch");
    }
}

/// Whether the daemon runs and a lease still holds the folder: the last one can end while the start waits for its turn.
fn needs_folder(reach: &Weak<Inner>, dir: &Path) -> bool {
    crate::is_running(reach) && reach.upgrade().is_some_and(|inner| lock(&inner.file_watch.state).dirs.contains_key(dir))
}

fn watch_folder(dir: &Path, look: mpsc::Sender<()>) -> Option<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|event| !matches!(event.kind, EventKind::Access(_))) {
            let _ = look.send(());
        }
    })
    .inspect_err(|e| tracing::warn!(error = %e, "cannot watch files; changes are seen by the once-a-second look only"))
    .ok()?;
    watcher
        .watch(dir, RecursiveMode::NonRecursive)
        .inspect_err(|e| tracing::debug!(dir = %dir.display(), error = %e, "cannot watch a folder; changes are seen by the once-a-second look only"))
        .ok()?;
    Some(watcher)
}

/// The thread that looks at the watched files: when a folder watch reports something, and every `CHECK_EVERY` besides. Only a
/// file whose modified time or size differs from the last look sends `file.changed`, so an event and a look never send two.
fn start_looking(inner: Weak<Inner>) -> Result<mpsc::Sender<()>, RpcError> {
    let (look, wakes) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("file-watch".into())
        .spawn(move || {
            loop {
                match wakes.recv_timeout(CHECK_EVERY) {
                    Ok(()) => while wakes.recv_timeout(DEBOUNCE).is_ok() {},
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                let Some(inner) = inner.upgrade() else { return };
                if inner.stopping.load(Ordering::SeqCst) {
                    return;
                }
                for path in changed(&inner) {
                    inner.state().hub.publish(Topic::Drive, "file.changed", json!({ "machine": LOCAL, "path": path }));
                }
            }
        })
        .map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot start the file watcher: {e}")))?;
    Ok(look)
}

/// The watched files, as their callers gave them, that changed since the last look.
fn changed(inner: &Inner) -> Vec<String> {
    let known: Vec<(PathBuf, Stamp)> = {
        let mut state = lock(&inner.file_watch.state);
        prune(&mut state, Instant::now());
        state.files.iter().map(|(path, watched)| (path.clone(), watched.stamp)).collect()
    };
    // Looked at without the lock: a file that does not answer must not hold up `file.watch`.
    let looks: Vec<(PathBuf, Stamp, Stamp)> = known.into_iter().map(|(path, before)| (path.clone(), before, stamp(&path))).collect();
    let mut state = lock(&inner.file_watch.state);
    let mut hits = Vec::new();
    for (path, before, now) in &looks {
        // A watch that started during the look has a newer stamp than the look.
        let Some(watched) = state.files.get_mut(path).filter(|watched| watched.stamp == *before) else { continue };
        if now != &watched.stamp {
            watched.stamp = *now;
            hits.push(path.display().to_string());
        }
    }
    hits.sort();
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watched(state: &mut State, path: &str, dir: &str, until: Instant) {
        *state.dirs.entry(PathBuf::from(dir)).or_default() += 1;
        state.files.insert(PathBuf::from(path), Watched { until, dir: PathBuf::from(dir), stamp: None });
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

    #[test]
    fn a_folder_is_needed_while_a_lease_holds_it_and_the_daemon_runs() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let (reach, now) = (Arc::downgrade(&daemon.inner), Instant::now());
        watched(&mut lock(&daemon.inner.file_watch.state), "/a/one.md", "/a", now + LEASE);
        assert!(needs_folder(&reach, Path::new("/a")));
        assert!(!needs_folder(&reach, Path::new("/b")));

        prune(&mut lock(&daemon.inner.file_watch.state), now + LEASE);
        assert!(!needs_folder(&reach, Path::new("/a")), "the lease ended");

        watched(&mut lock(&daemon.inner.file_watch.state), "/a/one.md", "/a", now + LEASE);
        daemon.stop();
        assert!(!needs_folder(&reach, Path::new("/a")), "the daemon stopped");
    }
}
