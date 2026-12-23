//! Watching the home folder for the files people and agents edit (settings,
//! keys, programs, themes, layouts, mods), so changes apply live. One OS
//! watcher (FSEvents, inotify) makes a change seen soon; a look at the files'
//! modified times and sizes every second makes it seen when the OS events
//! come late, which on a loaded Mac can be minutes.

use notify::{RecursiveMode, Watcher as _};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant, SystemTime};

/// What changed, relative to the home folder.
pub type Changed = Vec<PathBuf>;

#[derive(Clone)]
pub struct FileEvents {
    pub changes: async_channel::Receiver<Changed>,
    root: PathBuf,
    revisions: Arc<Mutex<Revisions>>,
    /// The look thread runs while any copy of this lives.
    _alive: Arc<()>,
    #[cfg(test)]
    looking: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Default)]
struct Revisions {
    next: u64,
    all: u64,
    roots: std::collections::BTreeMap<PathBuf, u64>,
}

impl Revisions {
    fn changed(&mut self, changed: &Changed, rescan: bool) {
        if rescan {
            self.next += 1;
            self.all = self.next;
        }
        for root in changed.iter().filter_map(|path| mod_of(path).map(|name| PathBuf::from("mods").join(name))).collect::<HashSet<_>>() {
            self.next += 1;
            self.roots.insert(root, self.next);
        }
    }
}

impl FileEvents {
    #[cfg(test)]
    pub fn for_test(root: PathBuf) -> Self {
        let (_, changes) = async_channel::unbounded();
        Self { changes, root, revisions: Arc::new(Mutex::new(Revisions::default())), _alive: Arc::new(()), looking: Default::default() }
    }

    pub fn revision_provider(&self) -> impl Fn(&Path) -> Option<u64> + 'static {
        let base = self.root.clone();
        let revisions = self.revisions.clone();
        move |root| {
            let relative = root.strip_prefix(&base).ok()?;
            if relative.components().count() != 2 || !relative.starts_with("mods") {
                return None;
            }
            let mut revisions = revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let all = revisions.all;
            Some((*revisions.roots.entry(relative.to_path_buf()).or_insert(all)).max(all))
        }
    }
}

fn changes(base: &Path, event: notify::Result<notify::Event>) -> (Changed, bool) {
    let Ok(event) = event else { return (Vec::new(), true) };
    if !event.need_rescan() && matches!(event.kind, notify::EventKind::Access(_)) {
        return (Vec::new(), false);
    }
    let rescan =
        event.need_rescan() || event.paths.iter().any(|path| base.starts_with(path) || path.strip_prefix(base).is_ok_and(|relative| relative.starts_with("mods") && mod_of(relative).is_none()));
    let changed = event.paths.iter().filter_map(|path| path.strip_prefix(base).ok()).filter(|path| watched(path)).map(Path::to_path_buf).collect();
    (changed, rescan)
}

/// How often the home files are looked at when no event comes.
const CHECK_EVERY: Duration = Duration::from_secs(1);
/// A look waits this many times its own length before the next, so a large home costs at most a tenth of a core.
const CHECK_SPACING: u32 = 10;
const CHECK_AT_MOST: Duration = Duration::from_secs(5);
/// Editors write a file in several steps; one look covers them.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// A home with more watched entries than this is not looked at; the OS events alone cover it.
const MAX_LOOKED: usize = 20_000;
const MAX_LOOK_DEPTH: usize = 16;

/// Starts watching `home`. The OS watch starts on a thread of its own, since FSEvents can take seconds to start on a loaded
/// Mac, and a change is seen by the look until it is live. None if no thread can start (the app then polls as before).
/// `file_events: false` leaves the OS watch out, so tests see what the look alone delivers.
pub fn watch(home: &Path, file_events: bool, #[cfg(test)] executor: gpui::BackgroundExecutor) -> Option<FileEvents> {
    let (tx, rx) = async_channel::unbounded();
    #[cfg(test)]
    let send = {
        let pending = test_notifications(tx, executor);
        move |changed| pending.send(changed).is_ok()
    };
    #[cfg(not(test))]
    let send = move |changed| tx.send_blocking(changed).is_ok();
    let root = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let events = FileEvents {
        changes: rx,
        root: root.clone(),
        revisions: Arc::new(Mutex::new(Revisions::default())),
        _alive: Arc::new(()),
        #[cfg(test)]
        looking: Default::default(),
    };
    let (signals, received) = mpsc::channel();
    let look = HomeLook {
        root: root.clone(),
        revisions: events.revisions.clone(),
        alive: Arc::downgrade(&events._alive),
        #[cfg(test)]
        looking: events.looking.clone(),
    };
    std::thread::Builder::new().name("home-look".into()).spawn(move || look.run(&received, send)).map_err(|e| tracing::warn!("cannot look at the home folder ({e}); polling instead")).ok()?;
    if file_events {
        let revisions = events.revisions.clone();
        let spawned = std::thread::Builder::new().name("home-watch-setup".into()).spawn(move || {
            if let Some(watcher) = home_watch(&root, revisions, signals.clone()) {
                let _ = signals.send(HomeSignal::Watching(watcher));
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("cannot start the home file watch ({e}); changes are seen by the once-a-second look only");
        }
    }
    Some(events)
}

enum HomeSignal {
    Event,
    Watching(notify::RecommendedWatcher),
}

fn home_watch(root: &Path, revisions: Arc<Mutex<Revisions>>, signals: mpsc::Sender<HomeSignal>) -> Option<notify::RecommendedWatcher> {
    let base = root.to_owned();
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let (changed, rescan) = changes(&base, event);
        if rescan {
            revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changed(&Vec::new(), true);
        }
        if rescan || !changed.is_empty() {
            let _ = signals.send(HomeSignal::Event);
        }
    });
    let mut watcher = watcher.map_err(|e| tracing::warn!("file watching unavailable ({e}); changes are seen by the once-a-second look only")).ok()?;
    watcher.watch(root, RecursiveMode::Recursive).map_err(|e| tracing::warn!("cannot watch {} ({e}); changes are seen by the once-a-second look only", root.display())).ok()?;
    Some(watcher)
}

struct HomeLook {
    root: PathBuf,
    revisions: Arc<Mutex<Revisions>>,
    alive: Weak<()>,
    #[cfg(test)]
    looking: Arc<std::sync::atomic::AtomicBool>,
}

impl HomeLook {
    /// Sends the watched files whose modified time or size differ from the last look: every `CHECK_EVERY`, after an OS event,
    /// and once the OS watch is live. Events only wake the look, so an event and a look never send one change twice.
    fn run(self, signals: &mpsc::Receiver<HomeSignal>, send: impl Fn(Changed) -> bool) {
        let mut seen = home_stamps(&self.root);
        #[cfg(test)]
        self.looking.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut _watcher = None;
        let mut wait = CHECK_EVERY;
        loop {
            match signals.recv_timeout(wait) {
                Ok(HomeSignal::Event) => {
                    while let Ok(next) = signals.recv_timeout(DEBOUNCE) {
                        if let HomeSignal::Watching(live) = next {
                            _watcher = Some(live);
                        }
                    }
                }
                // An edit made while the watch started produced no event.
                Ok(HomeSignal::Watching(live)) => _watcher = Some(live),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                // No OS watch: the look alone runs.
                Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(wait),
            }
            if self.alive.strong_count() == 0 {
                return;
            }
            let started = Instant::now();
            let now = home_stamps(&self.root);
            wait = (started.elapsed() * CHECK_SPACING).clamp(CHECK_EVERY, CHECK_AT_MOST);
            let (Some(before), Some(after)) = (&seen, &now) else {
                seen = now;
                continue;
            };
            let changed: Changed = differing(before, after);
            seen = now;
            if changed.is_empty() {
                continue;
            }
            self.revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changed(&changed, false);
            if !send(changed) {
                return;
            }
        }
    }
}

/// A file's modified time and size. A folder counts by being there: its own time changes with every entry.
type Stamp = Option<(Option<SystemTime>, u64)>;

fn differing(before: &BTreeMap<PathBuf, Stamp>, after: &BTreeMap<PathBuf, Stamp>) -> Vec<PathBuf> {
    before.iter().filter(|(path, stamp)| after.get(*path) != Some(*stamp)).map(|(path, _)| path.clone()).chain(after.keys().filter(|path| !before.contains_key(*path)).cloned()).collect()
}

/// Every watched file and folder under `root`, by stat only, relative to it. None past `MAX_LOOKED` entries.
fn home_stamps(root: &Path) -> Option<BTreeMap<PathBuf, Stamp>> {
    let mut found = BTreeMap::new();
    for name in ["settings.json", "keys.json", "programs.json", "features.json"] {
        if let Ok(meta) = std::fs::metadata(root.join(name)) {
            found.insert(PathBuf::from(name), meta.is_file().then(|| (meta.modified().ok(), meta.len())));
        }
    }
    let mut pending: Vec<(PathBuf, usize)> = ["layouts", "themes", "mods"].into_iter().map(|dir| (PathBuf::from(dir), 0)).collect();
    while let Some((dir, depth)) = pending.pop() {
        for entry in std::fs::read_dir(root.join(&dir)).into_iter().flatten().flatten() {
            let relative = dir.join(entry.file_name());
            if !watched(&relative) {
                continue;
            }
            // Followed like a mod's own scan (`mod_stamp`): a mod folder can be a link to where it is developed.
            let Ok(meta) = std::fs::metadata(entry.path()) else { continue };
            if meta.is_dir() {
                if depth < MAX_LOOK_DEPTH {
                    pending.push((relative.clone(), depth + 1));
                }
                found.insert(relative, None);
            } else {
                found.insert(relative, Some((meta.modified().ok(), meta.len())));
            }
            if found.len() > MAX_LOOKED {
                return None;
            }
        }
    }
    Some(found)
}

// Native callbacks cannot wake GPUI's deterministic test scheduler directly.
#[cfg(test)]
fn test_notifications(tx: async_channel::Sender<Changed>, executor: gpui::BackgroundExecutor) -> std::sync::mpsc::Sender<Changed> {
    let (pending, events) = std::sync::mpsc::channel();
    let clock = executor.clone();
    executor
        .spawn(async move {
            while !tx.is_closed() {
                clock.timer(std::time::Duration::from_millis(10)).await;
                while let Ok(changed) = events.try_recv() {
                    if tx.try_send(changed).is_err() {
                        return;
                    }
                }
            }
        })
        .detach();
    pending
}

/// The files that change what the app shows. The app's own state files
/// (view.json, shared.json, data/) change all the time and aren't.
fn watched(rel: &Path) -> bool {
    let mut parts = rel.components();
    let first = parts.next().and_then(|c| c.as_os_str().to_str()).unwrap_or_default();
    match first {
        "mods" => mod_file_counts(parts),
        "layouts" | "themes" => true,
        "settings.json" | "keys.json" | "programs.json" | "features.json" => parts.next().is_none(),
        _ => false,
    }
}

/// A change inside `mods/` that should reload a mod. The runtime writes its
/// typings and jsconfig into each mod on load, and editors drop hidden and
/// backup files: none of those are the mod's code.
fn mod_file_counts(rest: std::path::Components) -> bool {
    let mut rest = rest;
    let Some(name) = rest.next() else { return true };
    ktrlr_shell::application_file_counts(Path::new(name.as_os_str())) && ktrlr_shell::application_file_counts(rest.as_path())
}

/// Folders mods watch (`watchFolder`): one OS watcher and one look each, shared
/// by every mod waiting on it. Bounded invalidations collect even while nobody
/// waits.
struct Folder {
    _watcher: std::sync::mpsc::Sender<()>,
    generation: Arc<()>,
    waiters: Vec<async_channel::Sender<Result<Vec<String>, String>>>,
    pending: HashSet<String>,
    /// The worker has taken the look's first stamps: a change on disk from now on is seen.
    looking: bool,
}

static FOLDERS: OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Folder>>> = OnceLock::new();
/// Changes are batched this long (an editor's save is several events).
const BATCH: std::time::Duration = std::time::Duration::from_millis(150);
/// At most this many folders watched for mods at once.
const MAX_FOLDERS: usize = 64;
const MAX_PENDING: usize = 1024;
const MAX_DIRECTORIES: usize = 4096;
/// A folder with more entries than this is not looked at; the OS events alone cover it.
const MAX_FOLDER_LOOKED: usize = 50_000;

fn folders() -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, Folder>> {
    let registry = FOLDERS.get_or_init(Default::default);
    registry.lock().unwrap_or_else(|poisoned| {
        tracing::warn!("recovering poisoned folder watch registry");
        registry.clear_poison();
        poisoned.into_inner()
    })
}

/// The next changes under `path` (recursive), as absolute paths: at once if
/// some came since the last call, else when the next batch lands.
pub async fn next_change(path: String) -> Result<Vec<String>, String> {
    let host = crate::wsl::host_path_if_active(Path::new(&path))?;
    let root = host.canonicalize().map_err(|e| format!("{path}: {e}"))?;
    let guest = crate::wsl::active().is_some() && path.starts_with('/') && !path.starts_with("//");
    let (starting, pending) = {
        let mut all = folders();
        let starting = if all.contains_key(&root) {
            None
        } else {
            if all.len() >= MAX_FOLDERS {
                reclaim_idle(&mut all);
            }
            if all.len() >= MAX_FOLDERS {
                return Err(format!("already watching {MAX_FOLDERS} folders"));
            }
            let generation = Arc::new(());
            let (stop, stopped) = std::sync::mpsc::channel();
            all.insert(root.clone(), Folder { _watcher: stop, generation: generation.clone(), waiters: Vec::new(), pending: HashSet::new(), looking: false });
            Some((generation, stopped))
        };
        let f = all.get_mut(&root).expect("present or inserted above");
        // The waiter is in place before the worker starts, so a failure to start reaches it with its reason.
        let pending = if f.pending.is_empty() {
            f.waiters.retain(|w| !w.is_closed());
            let (tx, rx) = async_channel::bounded(1);
            let sender = tx.downgrade();
            f.waiters.push(tx);
            Err((rx, sender))
        } else {
            Ok(f.pending.drain().collect())
        };
        (starting, pending)
    };
    // The OS watch starts on the worker's thread: FSEvents setup can take seconds on a loaded Mac, and this future runs on
    // the mods' executor.
    if let Some((generation, stopped)) = starting
        && let Err(e) = start_folder(&root, generation.clone(), stopped, true)
    {
        remove_folder(&root, &generation);
        return Err(e);
    }
    let paths = match pending {
        Ok(paths) => paths,
        Err((rx, sender)) => {
            let _waiting = FolderWait { root: root.clone(), sender };
            rx.recv().await.map_err(|_| "stopped watching".to_owned())??
        }
    };
    if !guest {
        return Ok(paths);
    }
    let mut changed = Vec::with_capacity(paths.len());
    for host in paths {
        let Ok(relative) = Path::new(&host).strip_prefix(&root) else {
            return Ok(vec![path]);
        };
        if relative.as_os_str().is_empty() {
            return Ok(vec![path]);
        }
        let relative = relative.to_string_lossy().replace('\\', "/");
        changed.push(format!("{}/{}", path.trim_end_matches('/'), relative));
    }
    Ok(changed)
}

/// Weak: when the folder's watcher fails and lets go of its waiters, this wait
/// must end with an error, not hang on a sender it keeps alive itself.
struct FolderWait {
    root: PathBuf,
    sender: async_channel::WeakSender<Result<Vec<String>, String>>,
}

impl Drop for FolderWait {
    fn drop(&mut self) {
        let Some(sender) = self.sender.upgrade() else { return };
        let mut all = folders();
        if let Some(folder) = all.get_mut(&self.root) {
            let pending = folder.waiters.iter().any(|waiter| waiter.same_channel(&sender));
            folder.waiters.retain(|waiter| !waiter.same_channel(&sender));
            if pending && folder.waiters.is_empty() {
                all.remove(&self.root);
            }
        }
    }
}

fn reclaim_idle(all: &mut std::collections::HashMap<PathBuf, Folder>) {
    all.retain(|_, folder| {
        folder.waiters.retain(|waiter| !waiter.is_closed());
        !folder.waiters.is_empty()
    });
}

/// Git supplies its own ignore semantics, including global and nested rules.
fn ignored_directories(root: &Path) -> HashSet<PathBuf> {
    let Ok(output) = crate::spawn::output(
        std::process::Command::new("git").arg("-C").arg(root).args(["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"]).stdin(std::process::Stdio::null()),
    ) else {
        return HashSet::new();
    };
    if !output.status.success() {
        return HashSet::new();
    }
    output.stdout.split(|b| *b == 0).filter(|p| p.ends_with(b"/")).map(|p| root.join(path_from_bytes(p))).collect()
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    // Git prints UTF-8 paths on Windows.
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).trim_end_matches('/').to_owned())
    }
}

/// Every directory under `root` that is not git-ignored, with the git metadata folders but not their object store.
fn tree_directories(root: &Path) -> Result<HashSet<PathBuf>, String> {
    let ignored = ignored_directories(root);
    let mut paths = HashSet::from([root.to_path_buf()]);
    let mut git_roots = HashSet::new();
    if let Ok(output) =
        crate::spawn::output(std::process::Command::new("git").arg("-C").arg(root).args(["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).stdin(std::process::Stdio::null()))
        && output.status.success()
    {
        for line in output.stdout.split(|b| *b == b'\n').filter(|p| !p.is_empty()) {
            git_roots.insert(path_from_bytes(line.strip_suffix(b"\r").unwrap_or(line)));
        }
    }
    let mut todo = vec![root.to_path_buf()];
    for dir in &git_roots {
        if paths.insert(dir.clone()) {
            todo.push(dir.clone());
        }
    }
    while let Some(dir) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) || ignored.contains(&entry.path()) {
                continue;
            }
            // Git's object database can dwarf the working tree. HEAD/index and refs
            // still invalidate git panels; objects themselves cannot change status.
            if (git_roots.contains(&dir) || dir.file_name().is_some_and(|n| n == ".git")) && entry.file_name() != "refs" && entry.file_name() != "info" {
                continue;
            }
            if paths.insert(entry.path()) {
                if paths.len() > MAX_DIRECTORIES {
                    return Err(format!("{} exceeds {MAX_DIRECTORIES} watch directories; live folder updates unavailable, use periodic refresh", root.display()));
                }
                todo.push(entry.path());
            }
        }
    }
    Ok(paths)
}

/// The directories the OS watch registers. Over `MAX_DIRECTORIES` on Linux the watch is refused.
fn watch_directories(root: &Path) -> Result<HashSet<PathBuf>, String> {
    if cfg!(target_os = "linux") { tree_directories(root) } else { Ok(HashSet::from([root.to_path_buf()])) }
}

/// The directories the look reads. On Linux they are the watched ones; elsewhere the OS watch recurses by itself, and a tree
/// too big to look at is left to its events.
fn look_directories(root: &Path, watched: &HashSet<PathBuf>) -> Option<HashSet<PathBuf>> {
    if cfg!(target_os = "linux") {
        return Some(watched.clone());
    }
    tree_directories(root).inspect_err(|e| tracing::debug!("{e}; changes are seen by the OS events only")).ok()
}

/// Each entry of `directories`, by stat only: a file's modified time and size, a folder by being there. None past
/// `MAX_FOLDER_LOOKED` entries.
fn folder_stamps(directories: &HashSet<PathBuf>) -> Option<BTreeMap<PathBuf, Stamp>> {
    let mut found = BTreeMap::new();
    for dir in directories {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Some(stamp) = entry_stamp(entry.metadata().ok()) else { continue };
            found.insert(entry.path(), stamp);
            if found.len() > MAX_FOLDER_LOOKED {
                return None;
            }
        }
    }
    Some(found)
}

/// None for an entry that is gone; Some(None) for a folder.
fn entry_stamp(meta: Option<std::fs::Metadata>) -> Option<Stamp> {
    let meta = meta?;
    Some(if meta.is_dir() { None } else { Some((meta.modified().ok(), meta.len())) })
}

fn folder_watch_mode() -> RecursiveMode {
    // Inotify consumes a watch per directory; FSEvents and Windows recurse natively.
    if cfg!(target_os = "linux") { RecursiveMode::NonRecursive } else { RecursiveMode::Recursive }
}

fn add_pending(pending: &mut HashSet<String>, root: &Path, paths: impl IntoIterator<Item = PathBuf>) {
    let root = root.to_string_lossy().into_owned();
    for path in paths {
        if pending.contains(&root) {
            break;
        }
        if pending.len() >= MAX_PENDING {
            // A root invalidation means refresh everything, not a partial path list.
            pending.clear();
            pending.insert(root.clone());
            break;
        }
        pending.insert(path.to_string_lossy().into_owned());
    }
}

/// Files in a git folder whose writes change nothing a view shows: the object database, which every commit, fetch and gc
/// fills, and the copy of the index the daemon's status read keeps beside the real one (`STATUS_INDEX` in
/// crates/sessions/src/git.rs). Reporting the copy made each status read wake the views, which then asked for the status again.
struct GitNoise {
    /// The object database of a watched folder that is itself a git folder.
    objects: Option<PathBuf>,
}

impl GitNoise {
    fn of(root: &Path) -> Self {
        let objects = root.join("objects");
        Self { objects: (objects.is_dir() && root.join("HEAD").is_file()).then_some(objects) }
    }

    fn covers(&self, path: &Path) -> bool {
        if path.file_name().is_some_and(|name| name == "ktrlr-status-index" || name == "ktrlr-status-index.lock") {
            return true;
        }
        if self.objects.as_ref().is_some_and(|objects| path.starts_with(objects)) {
            return true;
        }
        let mut inside_git = false;
        path.components().any(|part| {
            let objects = inside_git && part.as_os_str() == "objects";
            inside_git = part.as_os_str() == ".git";
            objects
        })
    }
}

fn collect_event(mut event: notify::Event, root: &Path, noise: &GitNoise, directories: &HashSet<PathBuf>, pending: &mut HashSet<String>, removed: &mut HashSet<PathBuf>) -> bool {
    if event.need_rescan() {
        pending.clear();
        pending.insert(root.to_string_lossy().into_owned());
        // With dropped events any directory may have been replaced.
        removed.extend(directories.iter().cloned());
        return true;
    }
    if !event.paths.is_empty() {
        event.paths.retain(|path| !noise.covers(path));
        if event.paths.is_empty() {
            return false;
        }
    }
    if matches!(event.kind, notify::EventKind::Remove(_) | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))) {
        removed.extend(event.paths.iter().filter(|p| directories.contains(*p)).cloned());
    }
    let refresh = event.paths.iter().any(|p| {
        p.file_name().is_some_and(|n| n == ".gitignore" || n == "exclude")
            || (matches!(event.kind, notify::EventKind::Create(_)) && p.is_dir())
            || (matches!(event.kind, notify::EventKind::Remove(_)) && directories.contains(p))
    }) || matches!(event.kind, notify::EventKind::Modify(notify::event::ModifyKind::Name(_)));
    add_pending(pending, root, event.paths);
    refresh
}

/// Watches `root` and delivers its changes to the registry entry of `generation` until `stopped` disconnects. Returns once
/// the worker thread runs; the OS watch and the look start on it. `file_events: false` leaves the OS watch out, so tests
/// see what the look alone delivers.
fn start_folder(root: &Path, generation: Arc<()>, stopped: std::sync::mpsc::Receiver<()>, file_events: bool) -> Result<(), String> {
    let root = root.to_path_buf();
    std::thread::Builder::new().name("folder-watch".into()).spawn(move || follow_folder(&root, &generation, &stopped, file_events)).map_err(|e| format!("cannot watch: {e}"))?;
    Ok(())
}

fn folder_stopped(stopped: &std::sync::mpsc::Receiver<()>) -> bool {
    matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected))
}

/// Ends the folder's watch and gives its waiters the reason.
fn fail_folder(root: &Path, generation: &Arc<()>, error: String) {
    tracing::warn!("{error}");
    let mut all = folders();
    if all.get(root).is_some_and(|f| Arc::ptr_eq(&f.generation, generation))
        && let Some(folder) = all.remove(root)
    {
        for waiter in folder.waiters {
            let _ = waiter.try_send(Err(error.clone()));
        }
    }
}

type FolderEvent = notify::Result<notify::Event>;

fn folder_os_watch(directories: &HashSet<PathBuf>, tx: std::sync::mpsc::SyncSender<FolderEvent>, lost: Arc<std::sync::atomic::AtomicBool>) -> Result<notify::RecommendedWatcher, String> {
    let mut watcher = notify::recommended_watcher(move |event: FolderEvent| {
        if event.as_ref().is_ok_and(|e| !e.need_rescan() && matches!(e.kind, notify::EventKind::Access(_))) {
            return;
        }
        if tx.try_send(event).is_err() {
            lost.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    })
    .map_err(|e| format!("cannot watch: {e}"))?;
    for path in directories {
        watcher.watch(path, folder_watch_mode()).map_err(|e| format!("cannot watch {}: {e}", path.display()))?;
    }
    Ok(watcher)
}

/// The worker of one watched folder. OS events give changes soon; a look at every entry's modified time and size, every
/// `CHECK_EVERY` or slower for a big tree, gives the ones whose events come late or never. An event restamps the paths it
/// names, so the look does not send them again.
fn follow_folder(root: &Path, generation: &Arc<()>, stopped: &std::sync::mpsc::Receiver<()>, file_events: bool) {
    let mut directories = match watch_directories(root) {
        Ok(directories) => directories,
        Err(e) => return fail_folder(root, generation, e),
    };
    let noise = GitNoise::of(root);
    let mut looked = look_directories(root, &directories);
    let mut seen = looked.as_ref().and_then(folder_stamps);
    {
        let mut all = folders();
        match all.get_mut(root) {
            Some(f) if Arc::ptr_eq(&f.generation, generation) => f.looking = true,
            _ => return,
        }
    }
    let (tx, events) = std::sync::mpsc::sync_channel(1024);
    let overflow = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Kept so the batch waits its full time when there is no OS watch, instead of returning at once.
    let _sender = tx.clone();
    let mut watcher = None;
    if file_events && !folder_stopped(stopped) {
        match folder_os_watch(&directories, tx, overflow.clone()) {
            Ok(live) => watcher = Some(live),
            Err(e) => tracing::warn!("{e}; changes in {} are seen by the once-a-second look only", root.display()),
        }
    }
    // The first look runs at once: an edit made while the OS watch started produced no event.
    let mut next_look = Instant::now();
    loop {
        if folder_stopped(stopped) {
            break;
        }
        let deadline = Instant::now() + BATCH;
        let mut pending = HashSet::new();
        let mut refresh = false;
        let mut removed = HashSet::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(Ok(event)) => {
                    refresh |= collect_event(event, root, &noise, &directories, &mut pending, &mut removed);
                }
                Ok(Err(_)) => {
                    removed.extend(directories.iter().cloned());
                    refresh = true;
                    pending.clear();
                    pending.insert(root.to_string_lossy().into_owned());
                }
                Err(_) => break,
            }
        }
        if overflow.swap(false, std::sync::atomic::Ordering::Relaxed) {
            removed.extend(directories.iter().cloned());
            refresh = true;
            pending.clear();
            pending.insert(root.to_string_lossy().into_owned());
        }
        if let (Some(seen), Some(looked)) = (seen.as_mut(), looked.as_ref()) {
            for path in pending.iter().map(PathBuf::from) {
                if path.parent().is_some_and(|parent| looked.contains(parent)) {
                    match entry_stamp(std::fs::symlink_metadata(&path).ok()) {
                        Some(stamp) => seen.insert(path, stamp),
                        None => seen.remove(&path),
                    };
                }
            }
        }
        if Instant::now() >= next_look {
            let started = Instant::now();
            let now = looked.as_ref().and_then(folder_stamps);
            if let (Some(before), Some(after)) = (&seen, &now) {
                let mut changed = differing(before, after);
                changed.retain(|path| !noise.covers(path));
                // A folder that came or went changes what is watched and looked at.
                refresh |= changed.iter().any(|path| before.get(path).is_some_and(Option::is_none) || after.get(path).is_some_and(Option::is_none));
                add_pending(&mut pending, root, changed);
            }
            seen = now;
            next_look = Instant::now() + (started.elapsed() * CHECK_SPACING).clamp(CHECK_EVERY, CHECK_AT_MOST);
        }
        if refresh {
            // Rescan off the notify callback thread: adding watches blocks on it.
            match watch_directories(root) {
                Ok(next) => {
                    if cfg!(target_os = "linux")
                        && let Some(live) = watcher.as_mut()
                    {
                        let (stale, fresh) = rewatch(&directories, &next, &removed);
                        for path in &stale {
                            let _ = live.unwatch(path);
                        }
                        if let Some(e) = fresh.iter().find_map(|path| live.watch(path, folder_watch_mode()).err().map(|e| format!("cannot watch {}: {e}", path.display()))) {
                            tracing::warn!("{e}; changes in {} are seen by the once-a-second look only", root.display());
                            watcher = None;
                        }
                    }
                    directories = next;
                    looked = look_directories(root, &directories);
                }
                Err(e) => return fail_folder(root, generation, e),
            }
        }
        if pending.is_empty() {
            continue;
        }
        if !deliver_pending(root, generation, pending) {
            break;
        }
    }
}

/// The watches a rescan drops and the ones it adds, going from `directories` to `next`. A removed inode can return at the same
/// path before the batch finishes, and its descendants lost their inotify watches with it, so those are watched again.
fn rewatch(directories: &HashSet<PathBuf>, next: &HashSet<PathBuf>, removed: &HashSet<PathBuf>) -> (HashSet<PathBuf>, HashSet<PathBuf>) {
    let replaced = |path: &PathBuf| path.ancestors().any(|p| removed.contains(p));
    let stale = directories.iter().filter(|path| !next.contains(*path) || replaced(path)).cloned().collect();
    let fresh = next.iter().filter(|path| !directories.contains(*path) || replaced(path)).cloned().collect();
    (stale, fresh)
}

fn remove_folder(root: &Path, generation: &Arc<()>) {
    let mut all = folders();
    if all.get(root).is_some_and(|f| Arc::ptr_eq(&f.generation, generation)) {
        all.remove(root);
    }
}

fn deliver_pending(root: &Path, generation: &Arc<()>, pending: HashSet<String>) -> bool {
    let mut all = folders();
    let Some(f) = all.get_mut(root) else { return false };
    // A reclaimed path can already have a new watcher while the old worker exits.
    if !Arc::ptr_eq(&f.generation, generation) {
        return false;
    }
    add_pending(&mut f.pending, root, pending.into_iter().map(PathBuf::from));
    f.waiters.retain(|w| !w.is_closed());
    if !f.waiters.is_empty() {
        let batch: Vec<_> = f.pending.drain().collect();
        for w in f.waiters.drain(..) {
            let _ = w.try_send(Ok(batch.clone()));
        }
    }
    true
}

/// Source file metadata, excluding generated editor helpers and directory mtimes.
pub type ModStamp = Option<std::collections::BTreeMap<PathBuf, (u64, Option<std::time::SystemTime>)>>;

pub fn mod_stamp(root: &Path) -> ModStamp {
    let mut stamp = std::collections::BTreeMap::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    let mut count = 0;
    while let Some((dir, depth)) = pending.pop() {
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            count += 1;
            if count > 4096 {
                return None;
            }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(root) else { continue };
            if !ktrlr_shell::application_file_counts(relative) {
                continue;
            }
            let meta = std::fs::metadata(&path).ok()?;
            if meta.is_dir() {
                if depth >= 8 {
                    return None;
                }
                pending.push((path, depth + 1));
            } else if meta.is_file() {
                stamp.insert(relative.to_path_buf(), (meta.len(), meta.modified().ok()));
            }
        }
    }
    Some(stamp)
}

/// The mod a changed path belongs to (`mods/<name>/...`).
pub fn mod_of(rel: &Path) -> Option<String> {
    let mut parts = rel.components();
    (parts.next()?.as_os_str() == "mods").then_some(())?;
    parts.next()?.as_os_str().to_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_revisions_survive_closed_copies_and_rescan_invalidates_all() {
        let (_, changes) = async_channel::unbounded();
        let events = FileEvents { changes, ..FileEvents::for_test(PathBuf::from("/home/probe")) };
        let revision = events.revision_provider();
        let first = Path::new("/home/probe/mods/one");
        let other = Path::new("/home/probe/mods/other");
        assert_eq!(revision(first), Some(0));
        assert_eq!(revision(other), Some(0));
        events.revisions.lock().unwrap().changed(&vec!["mods/one/main.js".into()], false);
        assert_eq!(revision(first), Some(1));
        assert_eq!(revision(other), Some(0));
        // No copy registration is needed for a root edited while closed.
        events.revisions.lock().unwrap().changed(&vec!["mods/closed/main.js".into()], false);
        assert_eq!(revision(Path::new("/home/probe/mods/closed")), Some(2));
        let changed = Vec::new();
        events.revisions.lock().unwrap().changed(&changed, true);
        assert!(revision(first).unwrap() > 2);
        assert!(revision(other).unwrap() > 2);
        assert!(changed.is_empty(), "a rescan must not request mod hot reloads");
        assert_eq!(revision(Path::new("/outside")), None);
    }

    #[test]
    fn unattributed_events_revalidate_code_without_reloading_mods() {
        let base = Path::new("/home/probe");
        let mut paths = vec![base.to_path_buf(), base.join("mods"), base.parent().unwrap().to_path_buf()];
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            paths.push(base.join("mods").join(std::ffi::OsString::from_vec(vec![0xff])));
        }
        let mut events: Vec<notify::Result<notify::Event>> = paths.into_iter().map(|path| Ok(notify::Event::new(notify::EventKind::Any).add_path(path))).collect();
        events.push(Err(notify::Error::generic("missed events")));
        events.push(Ok(notify::Event::new(notify::EventKind::Any).set_flag(notify::event::Flag::Rescan)));
        for event in events {
            let mut revisions = Revisions::default();
            revisions.roots.insert("mods/one".into(), 0);
            revisions.roots.insert("mods/two".into(), 0);
            let (changed, rescan) = changes(base, event);
            revisions.changed(&changed, rescan);
            assert!(revisions.all > 0);
            assert!(!changed.contains(&PathBuf::from("mods/one")));
            assert!(!changed.contains(&PathBuf::from("mods/two")));
        }
    }

    #[test]
    fn rescan_keeps_real_edits_without_reloading_other_mods() {
        let base = Path::new("/home/probe");
        let mut revisions = Revisions::default();
        revisions.roots.insert("mods/one".into(), 0);
        revisions.roots.insert("mods/two".into(), 0);
        let event = notify::Event::new(notify::EventKind::Any).set_flag(notify::event::Flag::Rescan).add_path(base.join("mods/one/main.js"));
        let (changed, rescan) = changes(base, Ok(event));
        revisions.changed(&changed, rescan);
        assert_eq!(changed, vec![PathBuf::from("mods/one/main.js")]);
        assert!(revisions.all > 0);
        assert!(revisions.roots[Path::new("mods/one")] > revisions.all);
        assert_eq!(revisions.roots[Path::new("mods/two")], 0);
    }

    #[test]
    fn revision_provider_does_not_keep_receiver_alive_and_recovers_poison() {
        let (tx, changes) = async_channel::unbounded();
        let events = FileEvents { changes, ..FileEvents::for_test(PathBuf::from("/home/probe")) };
        let revision = events.revision_provider();
        let state = events.revisions.clone();
        drop(events);
        assert!(tx.is_closed());
        assert!(
            std::panic::catch_unwind(|| {
                let _lock = state.lock().unwrap();
                panic!("poison revision state");
            })
            .is_err()
        );
        assert_eq!(revision(Path::new("/home/probe/mods/one")), Some(0));
    }

    #[gpui::test]
    fn a_wait_ends_with_an_error_when_its_watcher_stops(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ktrlr-watch-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let result = std::sync::Arc::new(std::sync::Mutex::new(None));
        let received = result.clone();
        let path = dir.to_string_lossy().into_owned();
        cx.background_executor
            .spawn(async move {
                *received.lock().unwrap() = Some(next_change(path).await);
            })
            .detach();
        cx.run_until_parked();
        let (root, generation) = {
            let all = folders();
            let (root, folder) = all.iter().find(|(root, _)| root.ends_with(dir.file_name().unwrap())).expect("the wait registered its folder");
            (root.clone(), folder.generation.clone())
        };
        assert!(result.lock().unwrap().is_none(), "nothing changed yet");
        // What a failed native watcher does.
        remove_folder(&root, &generation);
        cx.run_until_parked();
        assert_eq!(*result.lock().unwrap(), Some(Err("stopped watching".to_owned())));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn native_notifications_reach_a_waiting_test_receiver(cx: &mut gpui::TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let pending = test_notifications(tx, cx.background_executor.clone());
        let result = std::sync::Arc::new(std::sync::Mutex::new(None));
        let received = result.clone();
        cx.background_executor
            .spawn(async move {
                *received.lock().unwrap() = rx.recv().await.ok();
            })
            .detach();
        cx.run_until_parked();
        let paths = vec![PathBuf::from("settings.json")];
        let sent = paths.clone();
        std::thread::spawn(move || pending.send(sent).unwrap()).join().unwrap();
        cx.executor().advance_clock(std::time::Duration::from_millis(10));
        cx.run_until_parked();
        assert_eq!(*result.lock().unwrap(), Some(paths));
    }

    /// Real edits on disk with the OS events off: only the once-a-second look can deliver them, so this runs on every
    /// platform, also a loaded Mac whose FSEvents come minutes late.
    #[gpui::test]
    fn the_look_alone_delivers_settings_theme_and_mod_edits(cx: &mut gpui::TestAppContext) {
        let home = std::env::temp_dir().join(format!("ktrlr-home-look-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("mods/probe")).unwrap();
        std::fs::create_dir_all(home.join("themes")).unwrap();
        std::fs::write(home.join("settings.json"), "{}").unwrap();
        std::fs::write(home.join("themes/dusk.json"), "{}").unwrap();
        std::fs::write(home.join("mods/probe/main.js"), "").unwrap();
        let events = watch(&home, false, cx.background_executor.clone()).unwrap();
        let deadline = std::time::Instant::now() + DELIVERY;
        while !events.looking.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(std::time::Instant::now() < deadline, "the look never took its first stamps");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let revision = events.revision_provider();
        let probe = events.root.join("mods/probe");
        let before = revision(&probe).unwrap();
        // Each write changes the size too, so a coarse modified time cannot hide it.
        for (relative, content) in [("settings.json", "{\"theme\": \"dusk\"}"), ("themes/dusk.json", "{\"name\": \"dusk\"}"), ("mods/probe/main.js", "export default 1;")] {
            std::fs::write(home.join(relative), content).unwrap();
            wait_for_home_change(cx, &events, Path::new(relative));
        }
        assert!(revision(&probe).unwrap() > before, "a mod edit seen by the look reloads the mod");
        drop(events);
        std::fs::remove_dir_all(home).unwrap();
    }

    fn wait_for_home_change(cx: &mut gpui::TestAppContext, events: &FileEvents, relative: &Path) {
        let deadline = std::time::Instant::now() + DELIVERY;
        loop {
            cx.executor().advance_clock(std::time::Duration::from_millis(10));
            cx.run_until_parked();
            while let Ok(changed) = events.changes.try_recv() {
                if changed.iter().any(|path| path == relative) {
                    return;
                }
            }
            assert!(std::time::Instant::now() < deadline, "{} never arrived", relative.display());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn home_stamps_skip_what_does_not_count() {
        let home = std::env::temp_dir().join(format!("ktrlr-home-stamps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("mods/probe/node_modules/x")).unwrap();
        std::fs::create_dir_all(home.join("data")).unwrap();
        std::fs::write(home.join("mods/probe/main.js"), "").unwrap();
        std::fs::write(home.join("mods/probe/jsconfig.json"), "").unwrap();
        std::fs::write(home.join("mods/probe/node_modules/x/index.js"), "").unwrap();
        std::fs::write(home.join("view.json"), "").unwrap();
        std::fs::write(home.join("data/x"), "").unwrap();
        std::fs::write(home.join("keys.json"), "[]").unwrap();
        let stamps = home_stamps(&home).unwrap();
        let paths: Vec<_> = stamps.keys().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(paths, ["keys.json", "mods/probe", "mods/probe/main.js"]);
        assert_eq!(stamps[Path::new("mods/probe")], None, "a folder counts by being there");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn only_what_people_edit_counts() {
        assert!(watched(Path::new("settings.json")));
        assert!(watched(Path::new("mods/sidebar/main.js")));
        assert!(watched(Path::new("layouts/main.json")));
        assert!(watched(Path::new("features.json")));
        assert!(!watched(Path::new("view.json")));
        assert!(!watched(Path::new("shared.json")));
        assert!(!watched(Path::new("data/x")));
        assert_eq!(mod_of(Path::new("mods/sidebar/main.js")).as_deref(), Some("sidebar"));
    }

    #[test]
    fn files_the_runtime_or_an_editor_writes_into_a_mod_do_not_reload_it() {
        assert!(watched(Path::new("mods/probe")));
        assert!(watched(Path::new("mods/probe/ui.js")));
        assert!(watched(Path::new("mods/probe/target/output.js")));
        assert!(watched(Path::new("mods/probe/lib/jsconfig.json")));
        assert!(!watched(Path::new("mods/probe/jsconfig.json")));
        assert!(!watched(Path::new("mods/probe/gpui-kit.d.ts")));
        assert!(!watched(Path::new("mods/probe/.main.js.swp")));
        assert!(!watched(Path::new("mods/probe/.vscode/settings.json")));
        assert!(!watched(Path::new("mods/probe/main.js~")));
        assert!(!watched(Path::new("mods/probe/lib/gpui-kit.d.ts")));
        assert!(!watched(Path::new("mods/probe/node_modules/x/index.js")));
        assert!(!watched(Path::new("mods/probe/.git/HEAD")));
        assert!(watched(Path::new("mods/probe/mod.json")));
        assert_eq!(mod_of(Path::new("layouts/main.json")), None);
    }

    #[test]
    fn pending_paths_deduplicate_and_overflow_to_a_root_invalidation() {
        let root = Path::new("/project");
        let mut pending = HashSet::new();
        add_pending(&mut pending, root, [root.join("same"), root.join("same")]);
        assert_eq!(pending.len(), 1);
        add_pending(&mut pending, root, (0..MAX_PENDING * 10).map(|i| root.join(i.to_string())));
        assert_eq!(pending, HashSet::from(["/project".to_owned()]));
    }

    fn test_repo(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ktrlr-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert!(std::process::Command::new("git").arg("init").arg("-q").arg(&root).status().unwrap().success());
        root.canonicalize().unwrap()
    }

    // Backends may invalidate a parent rather than name every changed child.
    fn invalidates(changes: &[String], path: &Path) -> bool {
        changes.iter().any(|changed| path.starts_with(changed))
    }

    fn install_watch(root: &Path, file_events: bool) {
        // These event tests need an idle watch that buffers between calls.
        let generation = Arc::new(());
        let (stop, stopped) = std::sync::mpsc::channel();
        folders().insert(root.to_owned(), Folder { _watcher: stop, generation: generation.clone(), waiters: Vec::new(), pending: HashSet::new(), looking: false });
        start_folder(root, generation, stopped, file_events).unwrap();
        wait_until_looking(root);
    }

    /// A change on disk before the look's first stamps is not one the watch can see.
    fn wait_until_looking(root: &Path) {
        let deadline = std::time::Instant::now() + DELIVERY;
        while !folders().get(root).is_some_and(|f| f.looking) {
            assert!(std::time::Instant::now() < deadline, "the folder watch never started looking");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Only bounds a hang: a test waits on what it can see. Tests that need real delivery run on Linux; the rest inject their
    /// changes (`deliver_pending`).
    const DELIVERY: std::time::Duration = std::time::Duration::from_secs(120);

    fn wait_for_change(root: &Path, path: &Path) {
        let deadline = std::time::Instant::now() + DELIVERY;
        loop {
            let changes = block_on_until(next_change(root.to_string_lossy().into_owned()), deadline).unwrap();
            if invalidates(&changes, path) {
                return;
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn git_ignored_directories_are_pruned_but_tracked_files_and_refs_stay_watched() {
        let root = test_repo("ignore");
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::create_dir_all(root.join("tracked")).unwrap();
        std::fs::write(root.join("tracked/keep"), "tracked").unwrap();
        assert!(std::process::Command::new("git").arg("-C").arg(&root).args(["add", "tracked/keep"]).status().unwrap().success());
        std::fs::write(root.join(".gitignore"), "target/\ntracked/\n").unwrap();
        let paths = watch_directories(&root).unwrap();
        assert!(!paths.contains(&root.join("target")));
        assert!(paths.contains(&root.join("src/nested")));
        assert!(paths.contains(&root.join("tracked")));
        assert!(paths.contains(&root.join(".git/refs/heads")));
        assert!(!paths.contains(&root.join(".git/objects")));
        assert!(paths.contains(&root.join(".git/info")));
        // Starting directly in an ignored folder still watches what was requested.
        assert!(watch_directories(&root.join("target")).unwrap().contains(&root.join("target/deep")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn new_directories_and_changed_ignore_rules_update_live_watches() {
        use std::time::Instant;
        let root = test_repo("dynamic");
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        // Poll once to install the watch, then abandon the waiter like a closed mod.
        install_watch(&root, true);
        std::fs::create_dir_all(root.join("fresh/nested")).unwrap();
        // Delivery follows watch registration, not an assumed backend delay.
        wait_for_change(&root, &root.join("fresh/nested"));
        std::fs::write(root.join("fresh/nested/file"), "one").unwrap();
        let deadline = Instant::now() + DELIVERY;
        loop {
            if folders().get(&root).unwrap().pending.iter().any(|p| p.ends_with("nested/file")) {
                break;
            }
            assert!(Instant::now() < deadline, "new directory was not watched");
            std::thread::sleep(BATCH);
        }
        folders().get_mut(&root).unwrap().pending.clear();
        std::fs::write(root.join("target/deep/ignored"), "ignored").unwrap();
        std::thread::sleep(BATCH * 3);
        assert!(folders().get(&root).unwrap().pending.is_empty());
        std::fs::write(root.join(".gitignore"), "").unwrap();
        wait_for_change(&root, &root.join(".gitignore"));
        std::fs::write(root.join("target/deep/now-visible"), "yes").unwrap();
        let deadline = Instant::now() + DELIVERY;
        loop {
            if folders().get(&root).unwrap().pending.iter().any(|p| p.ends_with("now-visible")) {
                break;
            }
            assert!(Instant::now() < deadline, "ignore change did not update watches");
            std::thread::sleep(BATCH);
        }
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancelled_waits_release_quiet_folders_without_stopping_other_callers() {
        use std::task::{Context, Waker};
        let root = test_repo("cancel");
        let path = root.to_string_lossy().into_owned();
        let mut first = Box::pin(next_change(path.clone()));
        let mut second = Box::pin(next_change(path.clone()));
        let mut context = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut context).is_pending());
        assert!(second.as_mut().poll(&mut context).is_pending());
        drop(first);
        assert_eq!(folders().get(&root).unwrap().waiters.len(), 1);
        let generation = folders().get(&root).unwrap().generation.clone();
        assert!(deliver_pending(&root, &generation, HashSet::from([root.join("changed").to_string_lossy().into_owned()])));
        // A late batch from git init, which ran before the watch, can reach the waiter first.
        if !invalidates(&block_on(second).unwrap(), &root.join("changed")) {
            wait_for_change(&root, &root.join("changed"));
        }
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
        let root = test_repo("cancel-quiet");
        let path = root.to_string_lossy().into_owned();
        for _ in 0..75 {
            let mut wait = Box::pin(next_change(path.clone()));
            assert!(wait.as_mut().poll(&mut context).is_pending());
            drop(wait);
            assert!(!folders().contains_key(&root));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reclaiming_idle_folders_keeps_live_waiters_and_stops_idle_workers() {
        let mut all = std::collections::HashMap::new();
        let mut live = Vec::new();
        let mut workers = Vec::new();
        for i in 0..MAX_FOLDERS {
            let (stop, stopped) = std::sync::mpsc::channel();
            let (tx, rx) = async_channel::bounded(1);
            if i % 3 == 0 {
                drop(rx); // A mod copy closed or its host future was cancelled.
            } else if i % 3 == 1 {
                live.push(rx);
            } else {
                tx.try_send(Ok(vec!["changed".into()])).unwrap();
                drop(tx); // The batch was delivered; nothing awaits more changes.
                all.insert(PathBuf::from(i.to_string()), Folder { _watcher: stop, generation: Arc::new(()), waiters: Vec::new(), pending: HashSet::from(["another change".into()]), looking: true });
                workers.push(stopped);
                continue;
            }
            all.insert(PathBuf::from(i.to_string()), Folder { _watcher: stop, generation: Arc::new(()), waiters: vec![tx], pending: HashSet::new(), looking: true });
            workers.push(stopped);
        }
        reclaim_idle(&mut all);
        assert_eq!(all.len(), live.len());
        for (i, stopped) in workers.iter().enumerate() {
            assert_eq!(stopped.try_recv().unwrap_err(), if i % 3 == 1 { std::sync::mpsc::TryRecvError::Empty } else { std::sync::mpsc::TryRecvError::Disconnected });
        }
        // Genuine demand remains bounded; reclamation must not interrupt it.
        reclaim_idle(&mut all);
        assert_eq!(all.len(), live.len());
        drop(live);
        reclaim_idle(&mut all);
        assert!(all.is_empty());
    }

    #[test]
    fn retired_folder_workers_cannot_touch_replacements() {
        let root = test_repo("replacement");
        let retired = Arc::new(());
        let generation = Arc::new(());
        let (stop, _stopped) = std::sync::mpsc::channel();
        let (tx, rx) = async_channel::bounded(1);
        folders().insert(root.clone(), Folder { _watcher: stop, generation: generation.clone(), waiters: vec![tx], pending: HashSet::new(), looking: true });
        remove_folder(&root, &retired);
        assert!(!deliver_pending(&root, &retired, HashSet::from(["stale".into()])));
        assert!(rx.try_recv().is_err());
        assert!(deliver_pending(&root, &generation, HashSet::from(["fresh".into()])));
        assert_eq!(rx.try_recv().unwrap(), Ok(vec!["fresh".to_owned()]));
        remove_folder(&root, &generation);
        assert!(!folders().contains_key(&root));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn abandoned_waiters_do_not_leave_an_unbounded_queue() {
        let root = test_repo("overflow");
        install_watch(&root, true);
        // Inject worker batches: native backends may coalesce real writes, so a
        // filesystem flood cannot deterministically exercise queue overflow.
        let generation = folders().get(&root).unwrap().generation.clone();
        for i in 0..6000 {
            assert!(deliver_pending(&root, &generation, HashSet::from([root.join(format!("file-{i}")).to_string_lossy().into_owned()])));
        }
        let (pending, waiters) = {
            let all = folders();
            let folder = all.get(&root).unwrap();
            (folder.pending.clone(), folder.waiters.len())
        };
        assert_eq!(pending, HashSet::from([root.to_string_lossy().into_owned()]));
        assert_eq!(waiters, 0, "closed waiters must be removed on delivery");
        assert!(invalidates(&block_on(next_change(root.to_string_lossy().into_owned())).unwrap(), &root));
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn separate_git_metadata_is_watched_without_its_object_tree() {
        let root = test_repo("separate");
        let git = root.with_extension("metadata");
        let _ = std::fs::remove_dir_all(&git);
        assert!(std::process::Command::new("git").arg("init").arg("-q").arg("--separate-git-dir").arg(&git).arg(&root).status().unwrap().success());
        let paths = watch_directories(&root).unwrap();
        assert!(paths.contains(&git));
        assert!(paths.contains(&git.join("refs/heads")));
        assert!(!paths.contains(&git.join("objects")));
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(git).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn oversized_trees_reject_instead_of_silently_missing_nested_changes() {
        let root = std::env::temp_dir().join(format!("ktrlr-watch-limit-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..MAX_DIRECTORIES {
            std::fs::create_dir_all(root.join(i.to_string())).unwrap();
        }
        assert!(watch_directories(&root).unwrap_err().contains("live folder updates unavailable"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn native_recursive_backends_register_only_the_root() {
        let root = test_repo("native-recursive");
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        assert_eq!(folder_watch_mode(), RecursiveMode::Recursive);
        assert_eq!(watch_directories(&root).unwrap(), HashSet::from([root.clone()]));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backend_rescan_invalidates_root_and_refreshes_watches() {
        let root = Path::new("/project");
        let mut pending = HashSet::from(["/project/stale".to_owned()]);
        let directories = HashSet::from([root.to_path_buf(), root.join("sub"), PathBuf::from("/external/git")]);
        let mut removed = HashSet::new();
        let event = notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan).add_path(root.join("partial"));
        assert!(collect_event(event, root, &GitNoise::of(root), &directories, &mut pending, &mut removed));
        assert_eq!(pending, HashSet::from(["/project".to_owned()]));
        assert_eq!(removed, directories);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn exact_cap_counts_each_git_directory_once() {
        let root = test_repo("exact-cap");
        let count = watch_directories(&root).unwrap().len();
        for i in count..MAX_DIRECTORIES {
            std::fs::create_dir(root.join(format!("dir-{i}"))).unwrap();
        }
        assert_eq!(watch_directories(&root).unwrap().len(), MAX_DIRECTORIES);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The rename and replace cases below with injected events, so every platform runs the logic that keeps a renamed or replaced
    /// directory and its descendants watched.
    #[test]
    fn renamed_or_replaced_directories_are_watched_again_with_their_descendants() {
        let root = Path::new("/project");
        let directories = HashSet::from([root.to_path_buf(), root.join("sub"), root.join("sub/deep"), root.join("other")]);
        let renamed = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Name(notify::event::RenameMode::From))).add_path(root.join("sub"));
        let deleted = notify::Event::new(notify::EventKind::Remove(notify::event::RemoveKind::Folder)).add_path(root.join("sub"));
        for event in [renamed, deleted] {
            let (mut pending, mut removed) = (HashSet::new(), HashSet::new());
            assert!(collect_event(event, root, &GitNoise::of(root), &directories, &mut pending, &mut removed), "a rename or a removed directory rescans");
            assert_eq!(removed, HashSet::from([root.join("sub")]));
            assert!(invalidates(&pending.into_iter().collect::<Vec<_>>(), &root.join("sub/deep/after")));

            // The same path came back before the rescan, or moved away for good.
            for next in [directories.clone(), HashSet::from([root.to_path_buf(), root.join("other")])] {
                let (stale, fresh) = rewatch(&directories, &next, &removed);
                assert_eq!(stale, HashSet::from([root.join("sub"), root.join("sub/deep")]), "the old inodes' watches go");
                let back: HashSet<_> = next.iter().filter(|path| path.starts_with(root.join("sub"))).cloned().collect();
                assert_eq!(fresh, back, "whatever is at the path now is watched, descendants too");
            }
        }
        let after = root.join("sub/deep/after");
        let created = notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::File)).add_path(after.clone());
        let (mut pending, mut removed) = (HashSet::new(), HashSet::new());
        assert!(!collect_event(created, root, &GitNoise::of(root), &directories, &mut pending, &mut removed), "a file in a watched directory needs no rescan");
        assert_eq!(pending, HashSet::from([after.to_string_lossy().into_owned()]));
        assert_eq!(rewatch(&directories, &directories, &removed), (HashSet::new(), HashSet::new()));
    }

    /// Real delivery: Linux only, as for the test of changes between waits.
    #[cfg(target_os = "linux")]
    #[test]
    fn renamed_directory_and_descendants_keep_reporting_changes() {
        check_replaced_directory(true);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replaced_directory_and_descendants_keep_reporting_changes() {
        check_replaced_directory(false);
    }

    #[cfg(target_os = "linux")]
    fn check_replaced_directory(rename: bool) {
        let root = test_repo(if rename { "renamed" } else { "replaced" });
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        install_watch(&root, true);
        // The old paths survive in the selected set, but now name new inodes.
        if rename {
            std::fs::rename(root.join("sub"), root.join("moved")).unwrap();
        } else {
            std::fs::remove_dir_all(root.join("sub")).unwrap();
        }
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        wait_for_change(&root, &root.join("sub"));
        std::fs::write(root.join("sub/deep/after"), "yes").unwrap();
        wait_for_change(&root, &root.join("sub/deep/after"));
        if rename {
            std::fs::write(root.join("moved/deep/after"), "yes").unwrap();
            wait_for_change(&root, &root.join("moved/deep/after"));
        }
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Drives a future to its end on this thread (the tests have no executor).
    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        block_on_until(f, std::time::Instant::now() + DELIVERY)
    }

    fn block_on_until<F: std::future::Future>(f: F, deadline: std::time::Instant) -> F::Output {
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(std::sync::Arc::new(Unpark(std::thread::current())));
        let mut f = std::pin::pin!(f);
        loop {
            match f.as_mut().poll(&mut Context::from_waker(&waker)) {
                Poll::Ready(v) => return v,
                Poll::Pending => {
                    assert!(std::time::Instant::now() < deadline, "timed out waiting for a folder invalidation");
                    std::thread::park_timeout(std::time::Duration::from_millis(10));
                }
            }
        }
    }

    /// The registry half of the test below, with injected batches, so every platform runs it.
    #[test]
    fn a_folder_keeps_the_changes_that_land_between_waits() {
        let dir = test_repo("between-injected");
        let path = dir.to_string_lossy().into_owned();
        let mut first = Box::pin(next_change(path.clone()));
        assert!(first.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
        let generation = folders().get(&dir).unwrap().generation.clone();
        let inject = |name: &str| assert!(deliver_pending(&dir, &generation, HashSet::from([dir.join(name).to_string_lossy().into_owned()])));
        inject("a.md");
        // A late batch from git init, which ran before the watch, can reach the waiter first.
        if !invalidates(&block_on(first).unwrap(), &dir.join("a.md")) {
            wait_for_change(&dir, &dir.join("a.md"));
        }
        inject("b.md");
        assert!(folders().get(&dir).unwrap().waiters.is_empty(), "b.md landed while nobody waited");
        wait_for_change(&dir, &dir.join("b.md"));
        folders().remove(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Real delivery end to end. Linux only: under heavy disk load fseventsd delivered events minutes late, past any bound a
    /// test can wait.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_watched_folder_reports_changes_and_misses_none_between_waits() {
        let dir = test_repo("between-waits");
        let mut first = Box::pin(next_change(dir.to_string_lossy().into_owned()));
        assert!(first.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
        wait_until_looking(&dir);
        std::fs::write(dir.join("a.md"), "one").unwrap();
        let changes = block_on(first).unwrap();
        if !invalidates(&changes, &dir.join("a.md")) {
            wait_for_change(&dir, &dir.join("a.md"));
        }
        // No waiter exists during this write. Wait for its actual delivery,
        // not a fixed sleep or an unrelated leftover batch from the first save.
        std::fs::write(dir.join("b.md"), "two").unwrap();
        wait_for_change(&dir, &dir.join("b.md"));
        folders().remove(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Real edits on disk with the OS events off: only the look can deliver them, so this runs on every platform, also a
    /// loaded Mac whose FSEvents come minutes late.
    #[test]
    fn the_look_alone_reports_folder_changes_also_in_new_folders_and_between_waits() {
        let root = test_repo("look-only");
        install_watch(&root, false);
        std::fs::write(root.join("a.md"), "one").unwrap();
        wait_for_change(&root, &root.join("a.md"));
        std::fs::create_dir(root.join("sub")).unwrap();
        wait_for_change(&root, &root.join("sub"));
        // Nobody waits during this write; the look keeps it for the next call.
        std::fs::write(root.join("sub/b.md"), "two").unwrap();
        let deadline = std::time::Instant::now() + DELIVERY;
        while !folders().get(&root).unwrap().pending.iter().any(|p| p.ends_with("b.md")) {
            assert!(std::time::Instant::now() < deadline, "a file in a new folder was not seen");
            std::thread::sleep(BATCH);
        }
        wait_for_change(&root, &root.join("sub/b.md"));
        std::fs::write(root.join("a.md"), "one, edited").unwrap();
        wait_for_change(&root, &root.join("a.md"));
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A status read and a commit write these; a view that asked for the status again on them would run git for nothing.
    #[test]
    fn git_objects_and_the_status_index_copy_reach_nobody_and_start_no_rescan() {
        let root = test_repo("git-noise");
        let git_dir = root.join(".git");
        let create = |path: PathBuf| notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::Any)).add_path(path);
        let rename = |from: PathBuf, to: PathBuf| notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Name(notify::event::RenameMode::Both))).add_path(from).add_path(to);
        std::fs::create_dir_all(git_dir.join("objects/ab")).unwrap();
        for watched in [&root, &git_dir] {
            let mut pending = HashSet::new();
            let mut collect = |event| {
                pending.clear();
                let rescan = collect_event(event, watched, &GitNoise::of(watched), &HashSet::from([watched.clone()]), &mut pending, &mut HashSet::new());
                (rescan, pending.iter().cloned().collect::<Vec<_>>())
            };
            assert_eq!(collect(create(git_dir.join("objects/ab"))), (false, vec![]));
            assert_eq!(collect(create(git_dir.join("ktrlr-status-index"))), (false, vec![]));
            assert_eq!(collect(rename(git_dir.join("ktrlr-status-index.lock"), git_dir.join("ktrlr-status-index"))), (false, vec![]));
            assert_eq!(collect(rename(git_dir.join("objects/ab/tmp"), git_dir.join("objects/ab/cd"))), (false, vec![]));
            let (rescan, reported) = collect(rename(git_dir.join("HEAD.lock"), git_dir.join("HEAD")));
            assert!(rescan && reported.contains(&git_dir.join("HEAD").to_string_lossy().into_owned()), "{reported:?}");
        }
        let plain = GitNoise::of(&root);
        assert!(!plain.covers(&root.join("objects/a.md")) && !plain.covers(&root.join("src/.github/objects")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn folder_stamps_see_files_by_stat_and_folders_by_being_there() {
        let root = test_repo("stamps");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/file"), "x").unwrap();
        let before = folder_stamps(&HashSet::from([root.clone(), root.join("sub")])).unwrap();
        assert_eq!(before[&root.join("sub")], None);
        assert!(before[&root.join("sub/file")].is_some_and(|(_, len)| len == 1));
        std::fs::write(root.join("sub/file"), "xy").unwrap();
        let after = folder_stamps(&HashSet::from([root.clone(), root.join("sub")])).unwrap();
        assert_eq!(differing(&before, &after), vec![root.join("sub/file")]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
