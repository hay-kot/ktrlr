//! Watches a set of folders that changes over time, so that a change to the set never restarts the watch of a folder that stays.
//!
//! On macOS each `watch` or `unwatch` on a notify 7 watcher stops its FSEvents stream and starts a new one, and a start took
//! 30-760 ms on a loaded fseventsd (.hive/research/2026-12-09-fseventsd.md). So there each root folder gets a stream of its own
//! and keeps it while it stays in the set. A stream sees its whole subtree whatever the mode (notify filters a non-recursive watch
//! in the process), so a folder under a watched one needs no stream: the root is watched recursively, and events are kept only
//! for the folders asked for and their direct entries, as a non-recursive watch would. Elsewhere a watch is one inotify or
//! ReadDirectoryChangesW handle that adds and drops without a restart, so one watcher holds every folder: a watcher per folder
//! would use up Linux's per-user inotify instances.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use ktrlr_config_watch::start_in_turn;
use notify::Watcher;

type Handler = Arc<dyn Fn(notify::Event) + Send + Sync>;

pub(crate) struct Roots {
    handler: Handler,
    file_events: bool,
    /// The folders asked for, as given and as the OS names them (FSEvents reports `/private/tmp` for `/tmp`).
    wanted: Arc<RwLock<BTreeSet<PathBuf>>>,
    os: os::Watches,
    /// Runs where a slow fseventsd would block, so a test can hold a start there.
    #[cfg(test)]
    pub(crate) before_start: Option<Box<dyn Fn() + Send>>,
}

impl Roots {
    /// With `file_events` false nothing is watched, so a test sees what its caller's own look applies.
    pub(crate) fn new(file_events: bool, handler: impl Fn(notify::Event) + Send + Sync + 'static) -> Self {
        let wanted: Arc<RwLock<BTreeSet<PathBuf>>> = Arc::default();
        let filter = Arc::clone(&wanted);
        let handler: Handler = Arc::new(move |mut event: notify::Event| {
            if !event.paths.is_empty() {
                let wanted = filter.read().unwrap_or_else(|e| e.into_inner());
                event.paths.retain(|path| wanted.contains(path) || path.parent().is_some_and(|parent| wanted.contains(parent)));
                if event.paths.is_empty() {
                    return;
                }
            }
            handler(event);
        });
        Roots {
            handler,
            file_events,
            wanted,
            os: os::Watches::default(),
            #[cfg(test)]
            before_start: None,
        }
    }

    /// Watches `dirs` and their direct entries from now on. Blocks while a new watch starts, which takes seconds on a loaded macOS,
    /// so call it off any path a caller waits on. No watch starts any more once `wanted` says no.
    /// True when a new watch started: a change before it made no event, so read again.
    pub(crate) fn set(&mut self, dirs: &BTreeSet<PathBuf>, wanted: &dyn Fn() -> bool) -> bool {
        if !self.file_events {
            return false;
        }
        *self.wanted.write().unwrap_or_else(|e| e.into_inner()) = dirs.iter().flat_map(|dir| [dir.clone(), std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone())]).collect();
        #[cfg(test)]
        if let Some(before_start) = &self.before_start {
            before_start();
        }
        self.os.set(dirs, &self.handler, wanted)
    }

    /// How many OS streams this has started: on macOS one per root that joined the set, elsewhere one for the shared watcher.
    #[cfg(test)]
    pub(crate) fn streams_started(&self) -> usize {
        self.os.started
    }
}

fn watcher(handler: &Handler) -> Option<notify::RecommendedWatcher> {
    let handler = Arc::clone(handler);
    notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            handler(event);
        }
    })
    .inspect_err(|e| tracing::warn!(error = %e, "cannot start a folder watcher"))
    .ok()
}

/// The folders of `dirs` that no other folder of it holds.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn roots(dirs: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    dirs.iter().filter(|dir| !dirs.iter().any(|other| other != *dir && dir.starts_with(other))).cloned().collect()
}

#[cfg(target_os = "macos")]
mod os {
    use std::collections::BTreeMap;

    use ktrlr_config_watch::StopsApart;

    use super::*;

    #[derive(Default)]
    pub(super) struct Watches {
        streams: BTreeMap<PathBuf, Option<StopsApart<notify::RecommendedWatcher>>>,
        pub(super) started: usize,
    }

    impl Watches {
        pub(super) fn set(&mut self, dirs: &BTreeSet<PathBuf>, handler: &Handler, wanted: &dyn Fn() -> bool) -> bool {
            let roots = roots(dirs);
            self.streams.retain(|root, _| roots.contains(root));
            let mut started = false;
            for root in roots {
                if self.streams.contains_key(&root) {
                    continue;
                }
                // A root that cannot be watched keeps its empty place, so the next change to the set does not try it again.
                let start = || watcher(handler).and_then(|mut watcher| watch(&mut watcher, &root, notify::RecursiveMode::Recursive).then_some(watcher));
                let stream = start_in_turn(wanted, start).map(StopsApart::new);
                started |= stream.is_some();
                self.started += usize::from(stream.is_some());
                self.streams.insert(root, stream);
            }
            started
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod os {
    use super::*;

    #[derive(Default)]
    pub(super) struct Watches {
        watcher: Option<notify::RecommendedWatcher>,
        watched: BTreeSet<PathBuf>,
        pub(super) started: usize,
    }

    impl Watches {
        pub(super) fn set(&mut self, dirs: &BTreeSet<PathBuf>, handler: &Handler, wanted: &dyn Fn() -> bool) -> bool {
            if self.watcher.is_none() {
                self.watcher = watcher(handler);
                self.started += usize::from(self.watcher.is_some());
            }
            let Some(watcher) = &mut self.watcher else { return false };
            for gone in self.watched.difference(dirs) {
                let _ = watcher.unwatch(gone);
            }
            let mut started = false;
            for dir in dirs.difference(&self.watched) {
                started |= start_in_turn(wanted, || watch(watcher, dir, notify::RecursiveMode::NonRecursive).then_some(())).is_some();
            }
            // The set asked for, not the one watched: a folder that cannot be watched is not tried again on every change.
            self.watched = dirs.clone();
            started
        }
    }
}

fn watch(watcher: &mut notify::RecommendedWatcher, dir: &Path, mode: notify::RecursiveMode) -> bool {
    watcher.watch(dir, mode).inspect_err(|e| tracing::debug!(error = %e, dir = %dir.display(), "cannot watch a folder")).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(dirs: &[&Path]) -> BTreeSet<PathBuf> {
        dirs.iter().map(|dir| dir.to_path_buf()).collect()
    }

    #[test]
    fn a_folder_under_another_is_no_root() {
        let dirs = set(&[Path::new("/p/a"), Path::new("/p/a/workspaces"), Path::new("/p/a/workspaces/w"), Path::new("/p/ab"), Path::new("/q")]);
        assert_eq!(roots(&dirs), set(&[Path::new("/p/a"), Path::new("/p/ab"), Path::new("/q")]));
    }

    #[test]
    fn a_changed_set_starts_streams_only_for_new_roots() {
        let dir = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let (a, a_inner, b, c) = (folder("a"), folder("a/workspaces"), folder("b"), folder("c"));
        let mut watched = Roots::new(true, |_| {});

        assert!(watched.set(&set(&[&a, &a_inner, &b]), &|| true));
        let first = if cfg!(target_os = "macos") { 2 } else { 1 };
        assert_eq!(watched.streams_started(), first, "one stream per root on macOS, one watcher elsewhere");

        assert!(watched.set(&set(&[&a, &a_inner, &b, &c]), &|| true));
        assert!(!watched.set(&set(&[&a, &b, &c]), &|| true), "dropping a folder starts nothing");
        assert!(!watched.set(&set(&[&b, &c]), &|| true));
        assert_eq!(watched.streams_started(), first + usize::from(cfg!(target_os = "macos")), "only the new root c started a stream; a and b kept theirs");
    }

    #[test]
    fn without_file_events_nothing_is_watched() {
        let dir = tempfile::tempdir().unwrap();
        let mut watched = Roots::new(false, |_| {});
        assert!(!watched.set(&set(&[dir.path()]), &|| true));
        assert_eq!(watched.streams_started(), 0);
    }
}
