//! The `drive.*` handlers: this machine's Drive root, read from disk on every call, and the
//! watcher that sends `drive.changed` when documents change under it.
//!
//! The only cache is the watcher's last scan, which `drive.projects` and `drive.resolve` use while no write has made it stale
//! and it is of the current root, so an edit of `drive.root` in daemon.json applies to the next call.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak, mpsc};
use std::time::Duration;

use ktrlr_config_watch::{LOOK_WHEN_PROVEN, LookPace, Running, Stamp, stamp_of, start_in_turn};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ktrlr_drive::{DriveError, EntryKind as DriveKind, Index, Located, ProjectFiles, Root};
use ktrlr_ops::agent::drive::{DriveInit, DriveInitOut, DrivePath, DrivePathOut, DriveShow, DriveShowOut, LinkState};
use ktrlr_ops::core::drive::{
    DriveDelete, DriveDeleteOut, DriveEntry, DriveFile, DriveFileOut, DriveHit, DriveList, DriveListOut, DriveMkdir, DriveMkdirOut, DriveMove, DriveMoveOut, DriveProject, DriveProjects,
    DriveProjectsOut, DriveRead, DriveReadIn, DriveReadOut, DriveResolve, DriveResolveOut, DriveSearch, DriveSearchOut, DriveTarget, DriveUpload, DriveUploadOut, EntryKind, FILE_LIST_LIMIT,
    FileBytes, FileBytesOut, FileList, FileListEntry, FileListOut, FileRead, FileReadOut, ProjectKind,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::paths::WatchState;
use ktrlr_proto::Topic;
use ktrlr_proto::{ErrorKind, RpcError};
use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;

use crate::agent_sessions::resolve;
use crate::paths::expand_home;
use crate::{Caller, Inner, Router, lock};

/// Editors write a document in several steps; one event covers them.
const DEBOUNCE: Duration = Duration::from_millis(200);

pub(crate) const DEFAULT_SEARCH_LIMIT: u32 = 20;
pub(crate) const MAX_SEARCH_LIMIT: u32 = 100;

/// FSEvents watches a tree natively. inotify (Linux) would add a watch for every folder, the
/// vault's virtual environments included, so there each shown folder gets its own watch.
const WATCH_RECURSIVELY: bool = cfg!(target_os = "macos");

#[derive(Default)]
pub(crate) struct DriveWatch {
    current: Mutex<Option<Watching>>,
    /// Makes watch setups run one after the other.
    setup: Mutex<()>,
    /// Held by the watcher from the start of a look until its changes are announced, and by an op write from its first change on disk
    /// until its own event. A look in the middle of a move would report the old path as gone with no word of the move, and that drops
    /// the item's tags. So would the event of another write, such as the delete of the folder the move emptied, or one for the whole
    /// Drive. Taken before the state lock, never under it. Each root has its own: a look that hangs on a dead mount must not stop
    /// writes to the root that replaces it.
    order: Mutex<Arc<Mutex<()>>>,
    /// The watcher's latest scan, which `drive.projects` and `drive.resolve` read instead of walking the tree.
    scanned: Mutex<Option<Scanned>>,
    /// How many op writes finished. A scan holds the count read before it began, so a write that finished after that makes it
    /// stale, with no window where a scan that missed a write counts as fresh.
    writes: AtomicU64,
}

impl DriveWatch {
    fn order(&self) -> Arc<Mutex<()>> {
        Arc::clone(&lock(&self.order))
    }
}

struct Scanned {
    root: PathBuf,
    files: Arc<BTreeMap<PathBuf, Stamp>>,
    writes: u64,
}

struct Watching {
    root: PathBuf,
    /// Dropping it ends the watch. None: the root is missing and could not be made.
    watch: Option<RootWatch>,
}

/// The thread that follows one root. It scans the tree and publishes what differs from its last scan: when a file event
/// comes, when the file watch goes live, and besides as often as its `LookPace` says: every second until the events prove that
/// they name what changes, then every minute. On a loaded macOS FSEvents can take seconds to start a watch and to deliver an
/// event (t-8gb3ncx8), so the scan is what makes a change seen; the events only make it sooner.
/// Its first scan is done before it exists, so every change from then on is published.
struct RootWatch {
    signals: mpsc::Sender<Signal>,
}

impl Drop for RootWatch {
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

enum Signal {
    /// Something changed under the root: the paths the event named, none when it only says that events were lost. `came`: they were
    /// made or moved there.
    Event {
        named: Vec<PathBuf>,
        came: bool,
    },
    /// The file watch is live, so scan now: an edit made while it started produced no event. The thread keeps the watch.
    Watching(TreeWatch),
    Stop,
}

struct TreeWatch {
    watcher: RecommendedWatcher,
    /// Every folder of the tree is watched. Linux can refuse one: it limits how many a user watches.
    whole: bool,
    /// When the whole tree was last watched.
    whole_at: std::time::Instant,
    /// Each folder in the order it was watched, for tests.
    #[cfg(test)]
    set: Vec<PathBuf>,
}

impl TreeWatch {
    fn new(watcher: RecommendedWatcher) -> Self {
        TreeWatch {
            watcher,
            whole: false,
            whole_at: std::time::Instant::now(),
            #[cfg(test)]
            set: Vec::new(),
        }
    }

    fn watch_root(&mut self, root: &Path) {
        self.whole = self.watch_tree(root).unwrap_or(false);
        self.whole_at = std::time::Instant::now();
    }

    /// Watches `dir` and every shown folder below it. Answers whether each one is watched.
    fn watch_tree(&mut self, dir: &Path) -> notify::Result<bool> {
        if WATCH_RECURSIVELY {
            return self.watcher.watch(dir, RecursiveMode::Recursive).map(|()| true);
        }
        self.watch_folder(dir)?;
        let mut whole = true;
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let shown = entry.file_name().to_str().is_some_and(|name| !ktrlr_drive::is_skipped(name));
            if shown && entry.file_type().is_ok_and(|t| t.is_dir()) {
                let path = entry.path();
                whole &= self.watch_tree(&path).unwrap_or_else(|_| !path.is_dir());
            }
        }
        Ok(whole)
    }

    fn watch_folder(&mut self, dir: &Path) -> notify::Result<()> {
        if cfg!(windows) {
            // A second watch of a folder leaves the first one running on Windows, with its handle and its events. The scan after a
            // new watch finds what came between the two.
            let _ = self.watcher.unwatch(dir);
        }
        #[cfg(test)]
        self.set.push(dir.to_owned());
        self.watcher.watch(dir, RecursiveMode::NonRecursive)
    }
}

/// A scan waits at least this many times as long as the last one took, so a large Drive costs a small share of a core.
const SCAN_SPACING: u32 = 10;
/// The longest that spacing grows. A scan that a loaded machine slowed down must not push the next one out of reach.
const SCAN_AT_MOST: Duration = Duration::from_secs(5);

/// Watches the root `drive.root` names now, when it is not watched yet. Called at start and on
/// every config change. A changed root sends `drive.changed` with no project, as the whole Drive
/// can differ. The setup runs on its own thread, so a config reload never waits on the disk.
pub(crate) fn rewatch(inner: &Arc<Inner>) {
    if is_current(inner, &root_path(inner)) {
        return;
    }
    let inner = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("drive-watch-setup".into()).spawn(move || {
        if let Some(inner) = inner.upgrade() {
            settle(&inner);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the drive watcher");
    }
}

fn is_current(inner: &Inner, root: &Path) -> bool {
    lock(&inner.drive_watch.current).as_ref().is_some_and(|w| w.root == root && w.watch.is_some())
}

/// Whether changes under `root` are seen yet, for `daemon.paths`.
pub(crate) fn watch_state(inner: &Inner, root: &Path) -> WatchState {
    if is_current(inner, root) { WatchState::Live } else { WatchState::Starting }
}

/// The config can change while a watch starts, so it is read again after each one.
fn settle(inner: &Arc<Inner>) {
    let _one_at_a_time = lock(&inner.drive_watch.setup);
    loop {
        let root = root_path(inner);
        if is_current(inner, &root) {
            return;
        }
        // Before the watch, so its first scan holds them.
        let made = make_projects(inner);
        let order = Arc::new(Mutex::new(()));
        *lock(&inner.drive_watch.order) = Arc::clone(&order);
        let watch = start(&root, order, Arc::downgrade(inner), inner.options.file_events);
        let failed = watch.is_none();
        let before = lock(&inner.drive_watch.current).replace(Watching { root: root.clone(), watch });
        let moved = before.as_ref().is_none_or(|w| w.root != root);
        // Only after the first scan: a client reads the Drive again on this event, and a write after its read must
        // differ from that scan, or nothing reports it (t-vtxff91a).
        if made || before.is_some_and(|w| w.root != root) {
            publish(inner, None, vec!["*".to_owned()]);
        }
        // The first sync after start can have run on a root that the config replaced since, with no event to say so.
        if moved {
            inner.drive_index.queue(None);
        }
        // A root that cannot be made would fail again at once: looping on it spins a core and holds `setup` from the next root.
        // The next config change retries.
        if failed && root_path(inner) == root {
            return;
        }
    }
}

/// Makes `shared`, `personal` and one `workspaces/<key>` folder per agent workspace of this machine, so each is
/// a Drive project before anything is written to it. A removed workspace keeps its folder and
/// documents. An external workspace (its key is a path) has no project, as `default_project` decides.
/// Sends `drive.changed` for the whole Drive only when a folder was made.
pub(crate) fn ensure_projects(inner: &Inner) {
    if make_projects(inner) {
        publish(inner, None, vec!["*".to_owned()]);
    }
}

/// `ensure_projects` without the event. Answers whether a folder was made.
fn make_projects(inner: &Inner) -> bool {
    let root = root(inner);
    // A mistyped `drive.root` must not make a deep folder tree: only a root whose parent exists is made.
    if !root.path().exists() && !root.path().parent().is_some_and(Path::exists) {
        return false;
    }
    let projects: Vec<String> = inner
        .state()
        .workspace_rows
        .iter()
        .filter(|row| row.get("external").and_then(serde_json::Value::as_bool) != Some(true) || row.get("plugin").is_some_and(|plugin| !plugin.is_null()))
        .filter_map(|row| ::workspaces::store::drive_project(row.get("key")?.as_str()?))
        .collect();
    let wanted = ["shared", ktrlr_drive::PERSONAL].map(str::to_owned).into_iter().chain(projects);
    let mut made = false;
    for project in wanted {
        match root.ensure_projects(std::slice::from_ref(&project)) {
            Ok(created) => made |= !created.is_empty(),
            Err(e) => tracing::warn!(%project, error = %e, "cannot make the drive project"),
        }
    }
    made
}

/// `ensure_projects` for a caller that must not wait on the disk, such as a workspace reload.
pub(crate) fn ensure_projects_soon(inner: &Arc<Inner>) {
    let inner = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("drive-ensure-projects".into()).spawn(move || {
        if let Some(inner) = inner.upgrade() {
            ensure_projects(&inner);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot make the drive projects");
    }
}

fn start(root: &Path, order: Arc<Mutex<()>>, inner: Weak<Inner>, file_events: bool) -> Option<RootWatch> {
    // The default root is made when its parent exists, so a first document written there is seen.
    if !root.exists() && root.parent().is_some_and(Path::exists) {
        let _ = std::fs::create_dir(root);
    }
    if !root.is_dir() {
        tracing::debug!(root = %root.display(), "cannot watch the drive root: it is not a folder");
        return None;
    }
    let (signals, received) = mpsc::channel::<Signal>();
    let mut tree = TreeScan::default();
    let seen = scan_and_share(root, &mut tree, &inner);
    let followed = root.to_owned();
    let running = Running::default();
    let wanted = running.wanted();
    let spawned = std::thread::Builder::new().name("drive-watch".into()).spawn(move || {
        let _running = running;
        follow(&followed, &order, seen, tree, &received, &inner);
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the drive watcher");
        return None;
    }
    if !file_events {
        return Some(RootWatch { signals });
    }
    // Set up apart: on macOS a new watch can take many seconds, and the scans must run meanwhile.
    let (watched, events) = (root.to_owned(), signals.clone());
    let spawned = std::thread::Builder::new().name("drive-file-watch".into()).spawn(move || {
        if let Some(watch) = start_in_turn(wanted, || file_watch(&watched, events.clone())) {
            let _ = events.send(Signal::Watching(watch));
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the drive file watch");
    }
    Some(RootWatch { signals })
}

fn file_watch(root: &Path, signals: mpsc::Sender<Signal>) -> Option<TreeWatch> {
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let (named, came) = match event {
            Ok(event) if !event.need_rescan() && matches!(event.kind, EventKind::Access(_)) => return,
            Ok(event) if !event.need_rescan() => (event.paths, matches!(event.kind, EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_)))),
            _ => (Vec::new(), false),
        };
        let _ = signals.send(Signal::Event { named, came });
    });
    let mut watch = match watcher {
        Ok(watcher) => TreeWatch::new(watcher),
        Err(e) => {
            tracing::warn!(error = %e, "cannot watch the drive root");
            return None;
        }
    };
    match watch.watch_tree(root) {
        Ok(whole) => {
            watch.whole = whole;
            Some(watch)
        }
        Err(e) => {
            tracing::debug!(root = %root.display(), error = %e, "cannot watch the drive root; changes are seen by its scans only");
            None
        }
    }
}

fn follow(root: &Path, order: &Mutex<()>, seen: Arc<BTreeMap<PathBuf, Stamp>>, tree: TreeScan, signals: &mpsc::Receiver<Signal>, inner: &Weak<Inner>) {
    // Events carry resolved paths, so a root behind a symlink (/tmp on macOS) is matched by both spellings.
    let roots: Vec<PathBuf> = [Some(root.to_owned()), dunce::canonicalize(root).ok()].into_iter().flatten().collect();
    let mut scans = Scans::new(root, seen, tree);
    loop {
        let event = match signals.recv_timeout(scans.wait()) {
            Ok(Signal::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Ok(Signal::Event { named, came }) => {
                scans.event(named, came);
                true
            }
            Ok(Signal::Watching(live)) => {
                scans.watch_is_live(live);
                false
            }
            Err(mpsc::RecvTimeoutError::Timeout) => false,
        };
        // Editors write a document in several steps; one scan covers the burst.
        if event {
            while let Ok(next) = signals.recv_timeout(DEBOUNCE) {
                match next {
                    Signal::Stop => return,
                    Signal::Event { named, came } => scans.event(named, came),
                    Signal::Watching(live) => scans.watch_is_live(live),
                }
            }
        }
        let _in_order = lock(order);
        let changed = scans.next(event, inner);
        if changed.is_empty() {
            continue;
        }
        let Some(inner) = inner.upgrade() else { return };
        for (project, paths) in changes(&roots, &changed) {
            announce(&inner, project, paths, &[]);
        }
    }
}

/// The scans of one root: what the last one saw, the file watch beside them, and when the next one is due.
struct Scans {
    root: PathBuf,
    seen: Arc<BTreeMap<PathBuf, Stamp>>,
    tree: TreeScan,
    /// None until the file watch is live.
    watch: Option<TreeWatch>,
    /// What events said was made or moved since the last scan. A folder removed and made again between two scans reads as unchanged,
    /// but its watch went with the old one.
    came: Vec<PathBuf>,
    pace: LookPace,
    spacing: Duration,
}

impl Scans {
    fn new(root: &Path, seen: Arc<BTreeMap<PathBuf, Stamp>>, tree: TreeScan) -> Self {
        Scans { root: root.to_owned(), seen, tree, watch: None, came: Vec::new(), pace: LookPace::new(root), spacing: Duration::ZERO }
    }

    fn event(&mut self, named: Vec<PathBuf>, came: bool) {
        self.pace.event(&named);
        // Among the lost events can be the one of a folder that was removed and made again.
        if named.is_empty()
            && let Some(watch) = &mut self.watch
        {
            watch.whole = false;
        }
        if came && !WATCH_RECURSIVELY {
            self.came.extend(named);
        }
    }

    fn watch_is_live(&mut self, mut watch: TreeWatch) {
        if !WATCH_RECURSIVELY {
            // A folder made while the watch was set up can be in a scan already, so no later scan would report it.
            watch.watch_root(&self.root);
        }
        self.watch = Some(watch);
        // Linux watches folder by folder, so an event that came before this spoke for a part of the tree.
        self.pace.doubt();
    }

    fn wait(&self) -> Duration {
        self.pace.wait().max(self.spacing)
    }

    /// Scans the root and answers what changed since the last scan.
    fn next(&mut self, after_event: bool, inner: &Weak<Inner>) -> Vec<PathBuf> {
        // A scan a minute can afford to list every folder, and it is then the only one that can find what the events missed.
        if after_event || self.pace.is_proven() {
            self.tree.forget();
        }
        let started = std::time::Instant::now();
        // Stored before the changes are published: a client that reads on the event must see this scan.
        let now = scan_and_share(&self.root, &mut self.tree, inner);
        self.spacing = (started.elapsed() * SCAN_SPACING).min(SCAN_AT_MOST);
        let before = std::mem::replace(&mut self.seen, now);
        let now = &self.seen;
        let changed: Vec<PathBuf> =
            before.iter().filter(|(path, stamp)| now.get(*path) != Some(*stamp)).map(|(path, _)| path.clone()).chain(now.keys().filter(|path| !before.contains_key(*path)).cloned()).collect();
        let was_proven = self.pace.is_proven();
        let unnamed: Vec<&PathBuf> = self.pace.looked(&changed);
        let mut came = std::mem::take(&mut self.came);
        let is_folder = |path: &PathBuf| matches!(self.seen.get(path), Some(None));
        came.retain(is_folder);
        came.extend(changed.iter().filter(|path| is_folder(path)).cloned());
        if !WATCH_RECURSIVELY {
            self.watch_again(&came, &unnamed);
        }
        if self.pace.is_proven() != was_proven {
            tracing::debug!(root = %self.root.display(), proven = self.pace.is_proven(), "the drive file watch");
        }
        changed
    }

    /// Watches the folders that came, and those that may have lost their watch. Never the whole tree on each look: on Windows a folder
    /// makes no event between its old watch and its new one, so a tree that keeps changing would never prove its watch.
    fn watch_again(&mut self, came: &[PathBuf], unnamed: &[&PathBuf]) {
        let Some(watch) = &mut self.watch else { return };
        if !watch.whole {
            self.pace.doubt();
            if watch.whole_at.elapsed() >= LOOK_WHEN_PROVEN {
                watch.watch_root(&self.root);
                return;
            }
        }
        let came: BTreeSet<&PathBuf> = came.iter().filter(|path| path.is_dir() && !path.is_symlink()).collect();
        let mut trees: Vec<&PathBuf> = Vec::new();
        for dir in came {
            // A folder sorts right before all it holds, and its watch covers them.
            if trees.last().is_some_and(|above| dir.starts_with(above)) {
                continue;
            }
            watch.whole &= watch.watch_tree(dir).unwrap_or_else(|_| !dir.is_dir());
            // What was written into the folder before its watch made no event.
            self.pace.doubt();
            trees.push(dir);
        }
        // The folder of a change no event named can have lost its watch: one removed and made again between two scans does.
        let silent: BTreeSet<&Path> = unnamed.iter().filter_map(|path| path.parent()).filter(|dir| dir.is_dir() && !trees.iter().any(|above| dir.starts_with(above))).collect();
        for dir in silent {
            watch.whole &= watch.watch_folder(dir).is_ok() || !dir.is_dir();
        }
    }
}

/// Scans `root` and keeps the result for the handlers that would otherwise walk the tree.
fn scan_and_share(root: &Path, tree: &mut TreeScan, inner: &Weak<Inner>) -> Arc<BTreeMap<PathBuf, Stamp>> {
    let writes = inner.upgrade().map_or(0, |inner| inner.drive_watch.writes.load(Ordering::Acquire));
    let files = Arc::new(tree.scan(root));
    if let Some(inner) = inner.upgrade() {
        *lock(&inner.drive_watch.scanned) = Some(Scanned { root: root.to_owned(), files: Arc::clone(&files), writes });
    }
    files
}

/// The watcher's scan of `root`, when it is of this root and no op write has finished since it began.
fn shared_scan(inner: &Inner, root: &Path) -> Option<Arc<BTreeMap<PathBuf, Stamp>>> {
    let scanned = lock(&inner.drive_watch.scanned);
    let scanned = scanned.as_ref().filter(|s| s.root == root && s.writes == inner.drive_watch.writes.load(Ordering::Acquire))?;
    Some(Arc::clone(&scanned.files))
}

/// The scanned entries below a project folder with their paths relative to it. None when the scan has no such folder, such as
/// a project made after it, so the caller walks it.
fn project_entries<'a>(files: &'a BTreeMap<PathBuf, Stamp>, root: &'a Path, project: &'a str) -> Option<impl Iterator<Item = (String, &'a PathBuf, &'a Stamp)> + 'a> {
    let dir = root.join(project);
    if !matches!(files.get(&dir), Some(None)) {
        return None;
    }
    // A path sorts right after its folder and before anything outside it, so a folder's entries are one range.
    Some(files.range(dir.clone()..).skip(1).take_while(move |(path, _)| path.starts_with(&dir)).map(move |(path, stamp)| {
        let relative = path.strip_prefix(root.join(project)).unwrap_or(path);
        let relative = relative.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        (relative, path, stamp)
    }))
}

fn scanned_documents(files: &BTreeMap<PathBuf, Stamp>, root: &Path, project: &str) -> Option<u32> {
    let count = project_entries(files, root, project)?.filter(|(_, path, stamp)| stamp.is_some() && matches!(ktrlr_drive::kind_of(path), DriveKind::Markdown | DriveKind::Html)).count();
    Some(u32::try_from(count).unwrap_or(u32::MAX))
}

fn scanned_files(files: &BTreeMap<PathBuf, Stamp>, root: &Path, project: &str) -> Option<ProjectFiles> {
    let mut found = ProjectFiles { project: project.to_owned(), files: Vec::new(), documents: Vec::new() };
    for (relative, path, stamp) in project_entries(files, root, project)? {
        if stamp.is_none() {
            continue;
        }
        if matches!(ktrlr_drive::kind_of(path), DriveKind::Markdown | DriveKind::Html) {
            found.documents.push(relative.clone());
        }
        found.files.push(relative);
    }
    Some(found)
}

/// Scans the Drive again and again. Listing a folder is the larger part of a scan (a Drive of 5,000 entries in 750 folders
/// took 25 ms of CPU every second, t-6i0axz8z), and a folder's modified time moves when an entry comes, goes or is renamed.
/// So a folder whose time stands still is not listed again; every file is still looked at in every scan.
struct TreeScan {
    folders: BTreeMap<PathBuf, Listed>,
    /// When the scans last began to list every folder.
    listed_all: std::time::Instant,
    settles: Duration,
    /// How many folders were listed, for tests.
    #[cfg(test)]
    listed: usize,
}

/// A folder's shown entries, as they were when its modified time was `modified`.
struct Listed {
    modified: std::time::SystemTime,
    entries: Vec<PathBuf>,
}

/// A folder that changed less than this before it was listed can change again without its time moving: some file systems
/// keep times only to two seconds.
const LISTING_SETTLES: Duration = Duration::from_secs(3);
/// Every folder is listed again after this long, however far apart the scans are: a network drive whose clock runs behind can give a
/// fresh change a time that looks settled.
const LIST_ALL_AFTER: Duration = Duration::from_secs(60);
/// Windows can write a folder's time late, and its listing already carries each entry's time and size.
const REUSE_LISTINGS: bool = cfg!(not(windows));

impl Default for TreeScan {
    fn default() -> Self {
        Self {
            folders: BTreeMap::new(),
            listed_all: std::time::Instant::now(),
            settles: LISTING_SETTLES,
            #[cfg(test)]
            listed: 0,
        }
    }
}

impl TreeScan {
    /// Lists every folder in the next scan.
    fn forget(&mut self) {
        self.folders.clear();
        self.listed_all = std::time::Instant::now();
    }

    /// Every shown file and folder under `root`. A link is left out, as the walks leave it out.
    fn scan(&mut self, root: &Path) -> BTreeMap<PathBuf, Stamp> {
        if self.listed_all.elapsed() >= LIST_ALL_AFTER {
            self.forget();
        }
        let mut before = std::mem::take(&mut self.folders);
        let mut found = BTreeMap::new();
        let mut pending = vec![(root.to_owned(), std::fs::metadata(root).ok())];
        while let Some((dir, meta)) = pending.pop() {
            // Read before the listing: an entry that comes in between moves the time past this one.
            let modified = meta.and_then(|meta| meta.modified().ok()).filter(|_| REUSE_LISTINGS);
            let kept = before.remove(&dir).filter(|listed| Some(listed.modified) == modified);
            let mut see = |path: &Path, meta: std::fs::Metadata| {
                if meta.file_type().is_symlink() {
                    return;
                }
                // A folder counts by being there: its own time changes with every entry, which would report the folder instead
                // of the document that changed.
                if meta.is_dir() {
                    found.insert(path.to_owned(), None);
                    pending.push((path.to_owned(), Some(meta)));
                } else {
                    found.insert(path.to_owned(), Some(stamp_of(&meta)));
                }
            };
            if let Some(listed) = kept {
                for path in &listed.entries {
                    if let Ok(meta) = std::fs::symlink_metadata(path) {
                        see(path, meta);
                    }
                }
                self.folders.insert(dir, listed);
                continue;
            }
            #[cfg(test)]
            {
                self.listed += 1;
            }
            let settled = modified.filter(|at| at.elapsed().is_ok_and(|age| age >= self.settles));
            let Ok(read) = std::fs::read_dir(&dir) else { continue };
            let mut entries = Vec::new();
            let mut whole = true;
            for entry in read {
                let Ok(entry) = entry else {
                    whole = false;
                    continue;
                };
                if entry.file_name().to_str().is_none_or(ktrlr_drive::is_skipped) {
                    continue;
                }
                let path = entry.path();
                if let Ok(meta) = entry.metadata() {
                    see(&path, meta);
                }
                entries.push(path);
            }
            if let Some(modified) = settled.filter(|_| whole) {
                self.folders.insert(dir, Listed { modified, entries });
            }
        }
        found
    }
}

/// Changed paths grouped by project id. A project with `*` in it is read again whole.
fn changes(roots: &[PathBuf], paths: &[PathBuf]) -> BTreeMap<Option<String>, Vec<String>> {
    let mut grouped: BTreeMap<Option<String>, BTreeSet<String>> = BTreeMap::new();
    for path in paths {
        let Some(relative) = roots.iter().find_map(|root| path.strip_prefix(root).ok()) else { continue };
        let (project, path) = match ktrlr_drive::locate(relative) {
            Located::Project { project, path } => (Some(project_id(&project)), path.unwrap_or_else(|| "*".to_owned())),
            Located::Projects => (None, "*".to_owned()),
            Located::Ignored => continue,
        };
        grouped.entry(project).or_default().insert(path);
    }
    grouped
        .into_iter()
        .map(|(project, paths)| {
            let paths = if paths.contains("*") { vec!["*".to_owned()] } else { paths.into_iter().collect() };
            (project, paths)
        })
        .collect()
}

fn publish(inner: &Inner, project: Option<String>, paths: Vec<String>) {
    let order = inner.drive_watch.order();
    publish_with(inner, &lock(&order), project, paths, &[]);
}

/// `moves` is added only for a move: a client cannot tell a rename from a delete and a create by the paths alone.
/// `_in_order` is the guard of `DriveWatch::order`.
fn publish_with(inner: &Inner, _in_order: &MutexGuard<'_, ()>, project: Option<String>, paths: Vec<String>, moves: &[(String, String)]) {
    // The write is done, and the watcher's last scan may predate it.
    inner.drive_watch.writes.fetch_add(1, Ordering::AcqRel);
    announce(inner, project, paths, moves);
}

/// What the watcher publishes after it stored the scan that holds the change, so the scan stays fresh.
fn announce(inner: &Inner, project: Option<String>, paths: Vec<String>, moves: &[(String, String)]) {
    // Op writes, the watcher and a root change all publish here, so the index follows the same stream a client sees.
    inner.drive_index.queue(project.as_deref().and_then(|id| id.strip_prefix(&format!("{LOCAL}/drive/"))));
    crate::drive_tags::follow_changes(inner, project.as_deref(), &paths, moves);
    let mut data = json!({ "machine": LOCAL, "project": project, "paths": paths });
    if let Some(project) = project.as_deref().and_then(|id| id.strip_prefix(&format!("{LOCAL}/drive/"))) {
        moves.iter().for_each(|(from, to)| crate::share::document_moved(inner, project, from, to));
    }
    if !moves.is_empty() {
        data["moves"] = moves.iter().map(|(from, to)| json!({ "from": from, "to": to })).collect();
    }
    inner.state().hub.publish(Topic::Drive, "drive.changed", data);
    crate::share::drive_changed(inner, project.as_deref().and_then(|id| id.strip_prefix(&format!("{LOCAL}/drive/"))));
}

/// The folder `drive.root` names, or `drive` in the data home.
pub(crate) fn root_path(inner: &Inner) -> PathBuf {
    match &lock(&inner.config).drive.root {
        Some(root) => expand_home(root),
        None => inner.options.paths.data_home.join("drive"),
    }
}

pub(crate) fn root(inner: &Inner) -> Root {
    Root::new(root_path(inner))
}

pub(crate) fn error(error: DriveError) -> RpcError {
    logged_error(error, None, None)
}

/// As `error`, for a call on one document or folder: a fault's log line names the project and the path, which an index
/// error's text does not.
pub(crate) fn error_at<'a>(project: &'a str, path: &'a str) -> impl FnOnce(DriveError) -> RpcError + 'a {
    move |error| logged_error(error, Some(project), Some(path))
}

fn logged_error(error: DriveError, project: Option<&str>, path: Option<&str>) -> RpcError {
    match error {
        DriveError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message).hint("drive.list shows the documents of a project"),
        DriveError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        DriveError::Conflict(message) => RpcError::new(ErrorKind::Conflict, message),
        DriveError::TooLarge { .. } => RpcError::new(ErrorKind::Invalid, error.to_string()).hint("drive.read with offset reads a large text a page at a time"),
        DriveError::Io { .. } | DriveError::Index(_) => {
            tracing::error!(project, path, error = %ktrlr_proto::log::redact(&error.to_string()), "drive operation failed");
            RpcError::new(ErrorKind::Internal, error.to_string())
        }
    }
}

/// `drive.read` with offset or length: one page of the raw text, for a file of any size.
fn read_page(inner: &Arc<Inner>, project: &str, input: DriveReadIn) -> Result<DriveReadOut, RpcError> {
    let page = root(inner).read_range(project, &input.path, input.offset.unwrap_or(0), input.length.unwrap_or(ktrlr_drive::MAX_READ_BYTES)).map_err(error_at(project, &input.path))?;
    let terms = match input.terms && page.kind == ktrlr_drive::EntryKind::Markdown {
        true => Some(crate::drive_glossary::document_terms(inner, project, &input.path, &page.text)?),
        false => None,
    };
    Ok(DriveReadOut {
        project: input.project,
        path: input.path,
        kind: entry_kind(page.kind),
        title: None,
        front_matter: None,
        body: page.text,
        body_line: None,
        modified: page.modified,
        width: None,
        height: None,
        terms,
        offset: Some(page.offset),
        next_offset: page.next_offset,
        size: Some(page.size),
    })
}

/// The path is the caller's, so a file it cannot read is its error, not the daemon's.
fn file_error(e: DriveError) -> RpcError {
    match e {
        DriveError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        DriveError::Io { .. } | DriveError::TooLarge { .. } => RpcError::new(ErrorKind::Invalid, e.to_string()),
        other => error(other),
    }
}

/// The entries of the folder at `full`, at most `FILE_LIST_LIMIT`, and whether there were more.
/// `.git` is left out, and a symlink is a folder when its target is, as the files panel always showed it.
fn list_folder(full: &Path) -> Result<(Vec<FileListEntry>, bool), RpcError> {
    if !full.is_absolute() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not an absolute path", full.display())));
    }
    let io_error = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => RpcError::new(ErrorKind::NotFound, format!("{} does not exist", full.display())),
        _ => RpcError::new(ErrorKind::Invalid, format!("{}: {e}", full.display())),
    };
    if !std::fs::metadata(full).map_err(io_error)?.is_dir() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not a folder", full.display())));
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(full).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        if entries.len() == FILE_LIST_LIMIT {
            return Ok((entries, true));
        }
        let dir = std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir());
        entries.push(FileListEntry { name, dir });
    }
    Ok((entries, false))
}

pub(crate) fn only_local(machine: &str) -> Result<(), RpcError> {
    if machine == LOCAL {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::NotFound, format!("no linked machine {machine:?}")).hint("ktrl machine list shows the machines"))
}

/// `<machine>/drive/<project>` to its project folder. A bare project has no machine and is invalid:
/// a missing machine is never read as local.
pub(crate) fn local_project(id: &str) -> Result<&str, RpcError> {
    let Some((machine, project)) = crate::machines::drive_route::split(id) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{id:?} is not a project id")).hint("use the id drive.projects gives: <machine>/drive/<project>"));
    };
    only_local(machine)?;
    Ok(project)
}

/// `local_project` for a project the session's machine must own: another machine's is invalid, not missing.
fn show_project(id: &str) -> Result<&str, RpcError> {
    local_project(id).map_err(|e| match e.kind() {
        ErrorKind::NotFound => {
            RpcError::new(ErrorKind::Invalid, format!("project {id:?} is not on the session's machine")).hint("the document must be in the Drive of the machine the session runs on")
        }
        _ => e,
    })
}

pub(crate) fn project_id(project: &str) -> String {
    format!("{LOCAL}/drive/{project}")
}

/// The session `op` is for: the one named, else the caller's. A caller of another machine
/// has no session here, so it must name one.
fn session_target(inner: &Inner, caller: Option<&Caller>, session: Option<&str>, op: &str) -> Result<sessions::Session, RpcError> {
    let reference = match (session, caller) {
        (Some(reference), _) => reference,
        (None, Some(caller)) => caller.assignee().map_err(|e| RpcError::new(ErrorKind::Invalid, e.message).hint("name the session: --session <session>"))?,
        (None, None) => return Err(RpcError::new(ErrorKind::Invalid, format!("{op} needs a session")).hint("run it from a session's terminal, or pass --session")),
    };
    resolve(&inner.state(), reference)
}

/// The checkout `op` is about and its Drive project folder: the named session's, else the calling
/// session's, else the git checkout that holds `cwd` with the owner/repo of its origin remote.
/// A session's checkout is `None` when it has no folder.
fn checkout_project(inner: &Inner, caller: Option<&Caller>, session: Option<&str>, cwd: Option<&str>, op: &str) -> Result<(Option<PathBuf>, String), RpcError> {
    let cwd = match cwd {
        Some(cwd) if session.is_none() && caller.is_none() => cwd,
        _ => {
            let session = session_target(inner, caller, session, op)?;
            let folder = local_project(&default_project(&session)?)?.to_owned();
            return Ok(((!session.path.is_empty()).then(|| PathBuf::from(&session.path)), folder));
        }
    };
    use sessions::git::GitRunner as _;
    let run = |args: &[&str]| sessions::git::SYSTEM.run(Some(Path::new(cwd)), args).map(|out| out.trim().to_owned());
    let top = run(&["rev-parse", "--show-toplevel"])
        .map_err(|_| RpcError::new(ErrorKind::Invalid, format!("{cwd} is in no git checkout")).hint("run it in a checkout, or name a session: --session <session>"))?;
    let remote = run(&["remote", "get-url", "origin"]).unwrap_or_default();
    let repo = sessions::remote::owner_repo(&remote);
    if repo.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{top} has no origin remote of the form owner/repo, so it has no Drive project")));
    }
    Ok((Some(PathBuf::from(top)), repo))
}

/// The Drive project of a session: `<owner>/<repo>`, or `workspaces/<name>` for a chat.
fn default_project(session: &sessions::Session) -> Result<String, RpcError> {
    let folder = match (&session.workspace, session.repo.as_str()) {
        (Some(key), _) => ::workspaces::store::drive_project(key),
        (None, repo) if !repo.is_empty() => Some(repo.to_owned()),
        (None, _) => None,
    };
    let folder = folder.ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("session {} has no Drive project of its own", session.id)).hint("pass --project <machine>/drive/<project>"))?;
    Ok(project_id(&folder))
}

fn entry_kind(kind: ktrlr_drive::EntryKind) -> EntryKind {
    match kind {
        ktrlr_drive::EntryKind::Dir => EntryKind::Dir,
        ktrlr_drive::EntryKind::Markdown => EntryKind::Markdown,
        ktrlr_drive::EntryKind::Html => EntryKind::Html,
        ktrlr_drive::EntryKind::Image => EntryKind::Image,
        ktrlr_drive::EntryKind::Other => EntryKind::Other,
    }
}

fn project_kind(kind: ktrlr_drive::ProjectKind) -> ProjectKind {
    match kind {
        ktrlr_drive::ProjectKind::Repo => ProjectKind::Repo,
        ktrlr_drive::ProjectKind::Shared => ProjectKind::Shared,
        ktrlr_drive::ProjectKind::Workspace => ProjectKind::Workspace,
        ktrlr_drive::ProjectKind::Personal => ProjectKind::Personal,
    }
}

/// The full-text index of this machine's Drive, and the thread that keeps it current.
///
/// A sync walks a whole project and holds the write connection for that time, so searches read
/// through a second connection of the same WAL file and never wait for a walk.
pub(crate) struct Indexer {
    shared: Arc<IndexShared>,
}

struct IndexShared {
    writer: Mutex<Index>,
    reader: Mutex<Index>,
    pending: Mutex<Pending>,
    wake: Condvar,
    /// The first full sync after start has run.
    first_done: AtomicBool,
    closed: AtomicBool,
}

/// Syncs not run yet. `all` covers every project, so it absorbs the project jobs.
#[derive(Default)]
struct Pending {
    all: bool,
    projects: BTreeSet<String>,
}

impl Indexer {
    /// The index is derived from the Drive folders, so a file that will not open or has an old schema is deleted and made again.
    pub(crate) fn open(path: &Path) -> anyhow::Result<Indexer> {
        let open = || -> Result<(Index, Index), DriveError> { Ok((Index::open(path)?, Index::open(path)?)) };
        let (writer, reader) = match open() {
            Ok(pair) => pair,
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "the drive index cannot be used: building it again");
                for suffix in ["", "-wal", "-shm"] {
                    let mut name = path.as_os_str().to_owned();
                    name.push(suffix);
                    let _ = std::fs::remove_file(PathBuf::from(name));
                }
                open()?
            }
        };
        let shared =
            IndexShared { writer: Mutex::new(writer), reader: Mutex::new(reader), pending: Mutex::default(), wake: Condvar::new(), first_done: AtomicBool::new(false), closed: AtomicBool::new(false) };
        Ok(Indexer { shared: Arc::new(shared) })
    }

    /// Asks for a sync of one project, or of everything with None.
    pub(crate) fn queue(&self, project: Option<&str>) {
        {
            let mut pending = lock(&self.shared.pending);
            match project {
                Some(project) => {
                    pending.projects.insert(project.to_owned());
                }
                None => pending.all = true,
            }
        }
        self.shared.wake.notify_one();
    }

    /// True until the first full sync after start finished.
    pub(crate) fn indexing(&self) -> bool {
        !self.shared.first_done.load(Ordering::Acquire)
    }

    fn search(&self, query: &str, project: Option<&str>, limit: u32) -> Result<Vec<ktrlr_drive::Hit>, DriveError> {
        lock(&self.shared.reader).search(query, project, limit)
    }

    pub(crate) fn read<T>(&self, f: impl FnOnce(&Index) -> Result<T, DriveError>) -> Result<T, DriveError> {
        f(&lock(&self.shared.reader))
    }
}

impl Drop for Indexer {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.wake.notify_all();
    }
}

/// Starts the indexer thread and queues the first full sync. Syncs run one after the other, off every request thread.
pub(crate) fn start_indexer(inner: &Arc<Inner>) {
    let shared = inner.drive_index.shared.clone();
    inner.drive_index.queue(None);
    let inner = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("drive-index".into()).spawn(move || index_loop(&shared, &inner));
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the drive indexer");
    }
}

fn index_loop(shared: &IndexShared, inner: &Weak<Inner>) {
    loop {
        let job = {
            let mut pending = lock(&shared.pending);
            loop {
                if shared.closed.load(Ordering::Acquire) {
                    return;
                }
                if pending.all || !pending.projects.is_empty() {
                    break std::mem::take(&mut *pending);
                }
                pending = shared.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(inner) = inner.upgrade() else { return };
        let root = root(&inner);
        drop(inner);
        let mut index = lock(&shared.writer);
        let result = if job.all {
            index.sync_all(&root)
        } else {
            job.projects.iter().try_fold(ktrlr_drive::Synced::default(), |total, project| {
                index.sync_project(&root, project).map(|s| ktrlr_drive::Synced { indexed: total.indexed + s.indexed, removed: total.removed + s.removed })
            })
        };
        drop(index);
        if let Err(e) = result {
            tracing::warn!(error = %e, root = %root.path().display(), "the drive index could not sync");
        }
        if job.all {
            shared.first_done.store(true, Ordering::Release);
        }
    }
}

pub fn drive_handlers(router: &mut Router) {
    router.bind_free::<DriveProjects>(|inner, _, input| {
        if let Some(machine) = input.machine.as_deref() {
            only_local(machine)?;
        }
        let drive = root(inner);
        let scan = shared_scan(inner, drive.path());
        let found = drive.projects_counted(|project| scanned_documents(scan.as_deref()?, drive.path(), project)).map_err(error)?;
        let tags: Vec<Vec<String>> = {
            let state = inner.state();
            found.iter().map(|p| crate::drive_tags::of_project(&state, &p.path).0).collect()
        };
        let projects = found
            .into_iter()
            .zip(tags)
            .map(|(p, tags)| {
                let folder = drive.project_path(&p.path).ok().map(|path| path.to_string_lossy().into_owned());
                DriveProject { id: project_id(&p.path), machine: LOCAL.to_owned(), kind: project_kind(p.kind), name: p.name, documents: p.documents, root: folder, tags }
            })
            .collect();
        Ok(DriveProjectsOut { projects, machines: Vec::new() })
    });

    router.bind_free::<DriveList>(|inner, _, input| {
        let project = local_project(&input.project)?;
        let listed = root(inner).list(project).map_err(error_at(project, ""))?;
        let (_, mut tags) = crate::drive_tags::of_project(&inner.state(), project);
        let entries = listed
            .into_iter()
            .map(|e| DriveEntry { tags: tags.remove(&e.path).unwrap_or_default(), path: e.path, kind: entry_kind(e.kind), title: e.title, modified: e.modified, size: e.size })
            .collect();
        Ok(DriveListOut { project: input.project, entries })
    });

    router.bind_free::<DriveRead>(|inner, _, input| {
        let project = local_project(&input.project)?;
        if input.ranged() {
            let project = project.to_owned();
            return read_page(inner, &project, input);
        }
        let doc = root(inner).read(project, &input.path).map_err(error_at(project, &input.path))?;
        let terms = match input.terms && doc.kind == ktrlr_drive::EntryKind::Markdown {
            true => Some(crate::drive_glossary::document_terms(inner, project, &input.path, &doc.body)?),
            false => None,
        };
        let (width, height) = doc.pixels.unzip();
        Ok(DriveReadOut {
            project: input.project,
            path: input.path,
            kind: entry_kind(doc.kind),
            title: doc.title,
            front_matter: doc.front_matter,
            body: doc.body,
            body_line: (doc.kind != ktrlr_drive::EntryKind::Image).then_some(doc.body_offset + 1),
            modified: doc.modified,
            width,
            height,
            terms,
            offset: None,
            next_offset: None,
            size: None,
        })
    });

    router.bind_free::<FileRead>(|_, _, input| {
        let doc = ktrlr_drive::read_file(Path::new(&input.path)).map_err(file_error)?;
        Ok(FileReadOut { machine: LOCAL.to_owned(), path: input.path, kind: entry_kind(doc.kind), title: doc.title, front_matter: doc.front_matter, body: doc.body, modified: doc.modified })
    });

    router.bind_free::<FileList>(|_, _, input| {
        let (entries, truncated) = list_folder(Path::new(&input.path))?;
        Ok(FileListOut { machine: LOCAL.to_owned(), path: input.path, entries, truncated })
    });

    router.bind_free::<FileBytes>(|_, _, input| {
        let file = ktrlr_drive::file_bytes(Path::new(&input.path)).map_err(file_error)?;
        Ok(FileBytesOut { machine: LOCAL.to_owned(), path: input.path, mime: file.mime.to_owned(), size: file.bytes.len() as u64, modified: file.modified, data: BASE64.encode(&file.bytes) })
    });

    router.bind_free::<DriveFile>(|inner, _, input| {
        let project = local_project(&input.project)?;
        let file = root(inner).file(project, &input.path).map_err(error_at(project, &input.path))?;
        Ok(DriveFileOut { project: input.project, path: input.path, mime: file.mime.to_owned(), size: file.bytes.len() as u64, modified: file.modified, data: BASE64.encode(&file.bytes) })
    });

    router.bind_free::<DriveUpload>(|inner, _, input| {
        let project = local_project(&input.project)?;
        let bytes = BASE64.decode(input.data.trim()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("data is not base64: {e}")))?;
        let path = input.path.trim().trim_matches('/').to_owned();
        let order = inner.drive_watch.order();
        let in_order = lock(&order);
        let kind = root(inner).put(project, &path, &bytes).map_err(error_at(project, &path))?;
        publish_with(inner, &in_order, Some(project_id(project)), vec![path.clone()], &[]);
        Ok(DriveUploadOut { project: input.project, path, kind: entry_kind(kind), size: bytes.len() as u64 })
    });

    router.bind_free::<DriveMkdir>(|inner, _, input| {
        let project = local_project(&input.project)?;
        let order = inner.drive_watch.order();
        let in_order = lock(&order);
        let created = root(inner).mkdir(project, &input.path).map_err(error_at(project, &input.path))?;
        publish_with(inner, &in_order, Some(project_id(project)), created.clone(), &[]);
        Ok(DriveMkdirOut { project: input.project, path: input.path, created })
    });

    router.bind_free::<DriveMove>(|inner, _, input| {
        let project = local_project(&input.project)?;
        let order = inner.drive_watch.order();
        let in_order = lock(&order);
        let moved = root(inner).move_to(project, &input.path, &input.to, input.rename).map_err(error_at(project, &input.path))?;
        if moved.moved {
            if let Some(hook) = &inner.options.during_drive_move {
                hook();
            }
            crate::drive_comments::follow_move(inner, project, &moved.from, &moved.to);
            publish_with(inner, &in_order, Some(project_id(project)), vec![moved.from.clone(), moved.to.clone()], &[(moved.from.clone(), moved.to.clone())]);
        }
        Ok(DriveMoveOut { project: input.project, from: moved.from, to: moved.to, kind: entry_kind(moved.kind), moved: moved.moved })
    });

    router.bind_free::<DriveDelete>(|inner, _, input| {
        let project = local_project(&input.project)?;
        let order = inner.drive_watch.order();
        let in_order = lock(&order);
        let deleted = root(inner).delete(project, &input.path).map_err(error_at(project, &input.path))?;
        if matches!(deleted.kind, ktrlr_drive::EntryKind::Markdown | ktrlr_drive::EntryKind::Image) {
            crate::drive_comments::follow_delete(inner, project, &deleted.path);
        }
        publish_with(inner, &in_order, Some(project_id(project)), vec![deleted.path.clone()], &[]);
        Ok(DriveDeleteOut { project: input.project, path: deleted.path, kind: entry_kind(deleted.kind) })
    });

    router.bind_free::<DriveSearch>(|inner, _, input| {
        let project = match input.project.as_deref() {
            Some(id) => Some(local_project(id)?),
            None => {
                if let Some(machine) = input.machine.as_deref() {
                    only_local(machine)?;
                }
                None
            }
        };
        let limit = input.limit.unwrap_or(DEFAULT_SEARCH_LIMIT).clamp(1, MAX_SEARCH_LIMIT);
        let hits = inner
            .drive_index
            .search(&input.query, project, limit)
            .map_err(error)?
            .into_iter()
            .map(|hit| DriveHit {
                project: project_id(&hit.project),
                machine: LOCAL.to_owned(),
                path: hit.path,
                kind: entry_kind(hit.kind),
                title: hit.title,
                snippet: hit.snippet,
                ranges: hit.ranges.into_iter().map(|(start, end)| [start, end]).collect(),
                modified: hit.modified,
            })
            .collect();
        Ok(DriveSearchOut { query: input.query, hits, machines: Vec::new(), indexing: inner.drive_index.indexing() })
    });

    router.bind_free::<DriveResolve>(|inner, caller, input| {
        let project = match input.project {
            Some(project) => project,
            None => default_project(&session_target(inner, caller, input.session.as_deref(), "drive.resolve")?)?,
        };
        let project = local_project(&project)?;
        let drive = root(inner);
        let scan = shared_scan(inner, drive.path());
        let resolved = drive
            .resolve_links_with(project, input.from.as_deref(), &input.names, &input.paths, |project| scanned_files(scan.as_deref()?, drive.path(), project))
            .map_err(error_at(project, input.from.as_deref().unwrap_or_default()))?;
        let targets = |links: Vec<String>, found: Vec<Option<ktrlr_drive::Found>>| -> Vec<DriveTarget> {
            links.into_iter().zip(found).map(|(link, found)| DriveTarget { link, project: found.as_ref().map(|f| project_id(&f.project)), path: found.map(|f| f.path) }).collect()
        };
        Ok(DriveResolveOut { names: targets(input.names, resolved.names), paths: targets(input.paths, resolved.paths) })
    });

    router.bind_free::<DrivePath>(|inner, caller, input| {
        let project = match input.project {
            Some(project) => project,
            None => project_id(&checkout_project(inner, caller, input.session.as_deref(), input.cwd.as_deref(), "drive.path")?.1),
        };
        let folder = local_project(&project)?;
        let (path, created) = root(inner).project_folder(folder).map_err(error)?;
        Ok(DrivePathOut { project: project_id(folder), root: path.to_string_lossy().into_owned(), created })
    });

    router.bind_free::<DriveInit>(|inner, caller, input| {
        let (checkout, project) = checkout_project(inner, caller, input.session.as_deref(), input.cwd.as_deref(), "drive.init")?;
        let checkout = checkout.ok_or_else(|| RpcError::new(ErrorKind::Invalid, "the session has no checkout to link"))?;
        let (target, created) = root(inner).project_folder(&project).map_err(error)?;
        let state = match ktrlr_drive::link_folder(&checkout, &input.link, &target, input.force).map_err(error)? {
            ktrlr_drive::LinkState::Created => LinkState::Created,
            ktrlr_drive::LinkState::Kept => LinkState::Kept,
            ktrlr_drive::LinkState::Replaced => LinkState::Replaced,
        };
        let link = checkout.join(&input.link).to_string_lossy().into_owned();
        Ok(DriveInitOut { project: project_id(&project), root: target.to_string_lossy().into_owned(), link, state, created })
    });

    router.bind_free::<DriveShow>(|inner, caller, input| {
        let session = session_target(inner, caller, input.session.as_deref(), "drive.show")?;
        let project = match input.project {
            Some(project) => project,
            None => default_project(&session)?,
        };
        let folder = show_project(&project)?;
        let doc = root(inner).read(folder, &input.path).map_err(error_at(folder, &input.path))?;
        let shown = DriveShowOut { session: session.id, project, path: input.path, title: doc.title };
        inner.state().hub.publish(Topic::Drive, "drive.show", json!({ "machine": LOCAL, "session": shown.session, "project": shown.project, "path": shown.path, "title": shown.title }));
        Ok(shown)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_group_by_project_and_a_folder_change_reads_it_again() {
        let root = PathBuf::from("/vault");
        let paths: Vec<PathBuf> =
            ["/vault/hay-kot/ktrlr/b.md", "/vault/hay-kot/ktrlr/a.md", "/vault/hay-kot/ktrlr/a.md", "/vault/shared", "/vault/shared/x.md", "/vault/hay-kot", "/vault/x/.venv/y", "/elsewhere/a.md"]
                .into_iter()
                .map(PathBuf::from)
                .collect();
        let got = changes(&[root], &paths);
        let want: BTreeMap<Option<String>, Vec<String>> =
            [(None, vec!["*".to_owned()]), (Some("local/drive/hay-kot/ktrlr".to_owned()), vec!["a.md".to_owned(), "b.md".to_owned()]), (Some("local/drive/shared".to_owned()), vec!["*".to_owned()])]
                .into_iter()
                .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn an_index_file_that_will_not_open_or_has_an_old_schema_is_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drive-index.db");
        std::fs::write(&path, "not a database, and long enough to be read as a broken header ......................").unwrap();
        assert!(Indexer::open(&path).is_ok(), "a corrupt file");
        drop(Indexer::open(&path).unwrap());

        rusqlite::Connection::open(&path).unwrap().execute("UPDATE meta SET value = '0' WHERE key = 'schema'", []).unwrap();
        assert!(Indexer::open(&path).is_ok(), "an old schema");
        assert!(Indexer::open(&path).is_ok(), "the rebuilt file opens again");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_scan_lists_again_only_the_folders_that_changed_and_still_sees_every_edit() {
        let root = tempfile::tempdir().unwrap();
        let folders: Vec<PathBuf> = ["", "a", "a/deep", "b"].into_iter().map(|name| root.path().join(name)).collect();
        for dir in &folders {
            std::fs::create_dir_all(dir).unwrap();
        }
        for dir in &folders {
            std::fs::write(dir.join("doc.md"), "one").unwrap();
        }
        let an_hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        for dir in &folders {
            std::fs::File::open(dir).unwrap().set_modified(an_hour_ago).unwrap();
        }
        // Between the folders' hour and the age of the changes below, however slow the machine is.
        let mut tree = TreeScan { settles: Duration::from_secs(1800), ..TreeScan::default() };
        let first = tree.scan(root.path());
        assert_eq!((first.len(), tree.listed), (7, 4));
        assert_eq!(tree.scan(root.path()), first);
        assert_eq!(tree.listed, 4, "nothing changed, so no folder is listed again");

        let edited = root.path().join("a/deep/doc.md");
        std::fs::write(&edited, "one, edited").unwrap();
        let second = tree.scan(root.path());
        assert_ne!(second[&edited], first[&edited], "an edit in place moves no folder time");
        assert_eq!(tree.listed, 4);

        std::fs::write(root.path().join("b/new.md"), "new").unwrap();
        std::fs::remove_file(root.path().join("a/doc.md")).unwrap();
        let third = tree.scan(root.path());
        assert!(third.contains_key(&root.path().join("b/new.md")) && !third.contains_key(&root.path().join("a/doc.md")));
        assert_eq!(tree.listed, 6, "only the two folders that changed");
        tree.scan(root.path());
        assert_eq!(tree.listed, 8, "a folder that changed a moment ago can change again within the same time");

        std::fs::remove_dir_all(root.path().join("a")).unwrap();
        assert!(!tree.scan(root.path()).keys().any(|path| path.starts_with(root.path().join("a"))));
        tree.forget();
        assert_eq!(tree.scan(root.path()), TreeScan::default().scan(root.path()));
    }

    #[test]
    fn scans_wait_a_minute_once_events_name_the_changes_and_a_second_again_after_one_they_missed() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("shared")).unwrap();
        let (doc, other) = (root.path().join("shared/doc.md"), root.path().join("shared/other.md"));
        let mut tree = TreeScan::default();
        let seen = Arc::new(tree.scan(root.path()));
        let mut scans = Scans::new(root.path(), seen, tree);
        let no_daemon = Weak::new();
        assert!(scans.next(false, &no_daemon).is_empty());
        assert!(scans.wait() <= SCAN_AT_MOST, "nothing proves the watch yet");

        std::fs::write(&doc, "one").unwrap();
        assert_eq!(scans.next(false, &no_daemon), std::slice::from_ref(&doc), "the scan alone finds it");
        assert!(scans.wait() <= SCAN_AT_MOST);

        std::fs::write(&doc, "one, edited").unwrap();
        scans.pace.event(std::slice::from_ref(&doc));
        assert_eq!(scans.next(true, &no_daemon), std::slice::from_ref(&doc));
        assert_eq!(scans.wait(), LOOK_WHEN_PROVEN);
        assert!(scans.next(false, &no_daemon).is_empty());
        assert_eq!(scans.wait(), LOOK_WHEN_PROVEN, "a quiet minute keeps the proof");

        std::fs::write(&other, "no event names this").unwrap();
        assert_eq!(scans.next(false, &no_daemon), [other]);
        assert!(scans.wait() <= SCAN_AT_MOST);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_folder_removed_and_made_again_between_two_scans_is_watched_again() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("shared/notes");
        std::fs::create_dir_all(&folder).unwrap();
        let doc = root.path().join("shared/doc.md");
        let mut tree = TreeScan::default();
        let seen = Arc::new(tree.scan(root.path()));
        let mut scans = Scans::new(root.path(), seen, tree);
        let no_daemon = Weak::new();
        scans.watch_is_live(TreeWatch::new(notify::recommended_watcher(|_| {}).unwrap()));
        assert!(scans.watch.as_ref().unwrap().whole, "the folders are watched again when the watch goes live");
        assert!(scans.next(false, &no_daemon).is_empty());
        std::fs::write(&doc, "one").unwrap();
        scans.event(vec![doc.clone()], true);
        assert_eq!(scans.next(true, &no_daemon), [doc]);
        assert_eq!(scans.wait(), LOOK_WHEN_PROVEN);

        std::fs::remove_dir(&folder).unwrap();
        std::fs::create_dir(&folder).unwrap();
        scans.watch.as_mut().unwrap().set.clear();
        scans.event(vec![folder.clone()], true);
        assert!(scans.next(true, &no_daemon).is_empty(), "the scan sees no difference");
        assert_eq!(scans.watch.as_ref().unwrap().set, [folder]);
        assert!(scans.wait() <= SCAN_AT_MOST, "what was written before the new watch made no event");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_drive_that_changes_on_every_look_proves_its_watch_and_only_folders_that_need_it_are_watched_again() {
        let root = tempfile::tempdir().unwrap();
        let (shared, notes) = (root.path().join("shared"), root.path().join("shared/notes"));
        std::fs::create_dir_all(&notes).unwrap();
        let mut tree = TreeScan::default();
        let seen = Arc::new(tree.scan(root.path()));
        let mut scans = Scans::new(root.path(), seen, tree);
        let no_daemon = Weak::new();
        scans.watch_is_live(TreeWatch::new(notify::recommended_watcher(|_| {}).unwrap()));
        let watched = |scans: &mut Scans| std::mem::take(&mut scans.watch.as_mut().unwrap().set);
        assert_eq!(watched(&mut scans), [root.path(), &shared, &notes]);

        let doc = shared.join("doc.md");
        for text in ["one", "one, two"] {
            std::fs::write(&doc, text).unwrap();
            scans.event(vec![doc.clone()], false);
            assert_eq!(scans.next(true, &no_daemon), std::slice::from_ref(&doc));
        }
        assert_eq!(scans.wait(), LOOK_WHEN_PROVEN, "the first look after the watch went live proves nothing, the second does");
        assert_eq!(watched(&mut scans), Vec::<PathBuf>::new());

        std::fs::write(notes.join("silent.md"), "no event names this").unwrap();
        scans.next(false, &no_daemon);
        assert_eq!(watched(&mut scans), std::slice::from_ref(&notes), "only the folder of the change no event named");

        let made = shared.join("made");
        std::fs::create_dir_all(made.join("deep/deeper")).unwrap();
        scans.event(vec![made.clone()], true);
        scans.next(true, &no_daemon);
        assert_eq!(watched(&mut scans), [made.clone(), made.join("deep"), made.join("deep/deeper")], "each new folder once");

        scans.event(Vec::new(), false);
        scans.next(true, &no_daemon);
        assert_eq!(watched(&mut scans), Vec::<PathBuf>::new(), "events were lost, but the whole tree was watched less than a minute ago");
        let watch = scans.watch.as_mut().unwrap();
        watch.whole_at = watch.whole_at.checked_sub(LOOK_WHEN_PROVEN).unwrap();
        scans.next(false, &no_daemon);
        assert_eq!(watched(&mut scans).len(), 6, "the root and the five folders below it");
        assert!(scans.watch.as_ref().unwrap().whole && scans.wait() <= SCAN_AT_MOST);
    }

    // Linux only: one inotify queue keeps the order of the events, so the last write's event proves that an earlier one is missing.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_made_while_the_watch_is_set_up_sends_events_once_it_is_live() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        let mut tree = TreeScan::default();
        let seen = Arc::new(tree.scan(root.path()));
        let mut scans = Scans::new(root.path(), seen, tree);
        let (signals, events) = mpsc::channel();
        let live = file_watch(root.path(), signals).unwrap();

        let late = shared.join("late");
        std::fs::create_dir(&late).unwrap();
        assert_eq!(scans.next(false, &Weak::new()), std::slice::from_ref(&late), "this scan reports the folder, so no later one does");
        scans.watch_is_live(live);

        let (doc, last) = (late.join("doc.md"), shared.join("last.md"));
        std::fs::write(&doc, "in the late folder").unwrap();
        std::fs::write(&last, "in a folder watched from the start").unwrap();
        let mut named = Vec::new();
        while !named.contains(&last) {
            if let Signal::Event { named: paths, .. } = events.recv_timeout(Duration::from_secs(60)).expect("an event for the last write") {
                named.extend(paths);
            }
        }
        assert!(named.contains(&doc), "no event names the document in the late folder: {named:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_that_lost_its_watch_sends_events_again_after_a_change_no_event_named() {
        let root = tempfile::tempdir().unwrap();
        let (shared, notes) = (root.path().join("shared"), root.path().join("shared/notes"));
        std::fs::create_dir_all(&notes).unwrap();
        let mut tree = TreeScan::default();
        let seen = Arc::new(tree.scan(root.path()));
        let mut scans = Scans::new(root.path(), seen, tree);
        let (signals, events) = mpsc::channel();
        scans.watch_is_live(file_watch(root.path(), signals).unwrap());
        scans.watch.as_mut().unwrap().watcher.unwatch(&notes).unwrap();
        let silent = notes.join("silent.md");
        std::fs::write(&silent, "its folder has no watch").unwrap();
        assert_eq!(scans.next(false, &Weak::new()), [silent]);

        let (doc, last) = (notes.join("doc.md"), shared.join("last.md"));
        std::fs::write(&doc, "in the folder that is watched again").unwrap();
        std::fs::write(&last, "in a folder watched from the start").unwrap();
        let mut named = Vec::new();
        while !named.contains(&last) {
            if let Signal::Event { named: paths, .. } = events.recv_timeout(Duration::from_secs(60)).expect("an event for the last write") {
                named.extend(paths);
            }
        }
        assert!(named.contains(&doc), "no event names the document in the folder that lost its watch: {named:?}");
    }

    #[cfg(not(windows))]
    #[test]
    fn every_folder_is_listed_again_after_a_while_even_when_no_time_moved() {
        let root = tempfile::tempdir().unwrap();
        std::fs::File::open(root.path()).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(3600)).unwrap();
        let mut tree = TreeScan::default();
        tree.scan(root.path());
        tree.scan(root.path());
        assert_eq!(tree.listed, 1);
        tree.listed_all = tree.listed_all.checked_sub(LIST_ALL_AFTER).unwrap();
        tree.scan(root.path());
        assert_eq!(tree.listed, 2);
    }

    #[test]
    fn project_ids_need_a_machine() {
        assert_eq!(local_project("local/drive/hay-kot/ktrlr").unwrap(), "hay-kot/ktrlr");
        assert_eq!(local_project("local/drive/shared").unwrap(), "shared");
        for bare in ["hay-kot/ktrlr", "shared", "local/drive/", "local/drive", "local/hay-kot/ktrlr", ""] {
            assert_eq!(local_project(bare).unwrap_err().kind(), ErrorKind::Invalid, "{bare}");
        }
        assert_eq!(local_project("box/drive/shared").unwrap_err().kind(), ErrorKind::NotFound);
    }
}
