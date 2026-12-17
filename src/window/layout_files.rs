//! Layout files and the clicks on them, without the UI thread waiting for a disk: a layout can be in a cloud folder or on
//! a mount that never answers (t-nd19km8e). The window opens a layout from the catalog in memory. One the catalog does
//! not have is read by a thread of its own, with a time limit. Writes go to one thread per file, in order.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use super::layout_facts::{self, LayoutFacts};

#[derive(Debug, PartialEq)]
pub(super) enum OpenError {
    Missing,
    Unreadable(String),
    Silent,
}

type Opened = Result<Arc<LayoutFacts>, OpenError>;

/// Who waits for each file that is being read.
static READS: Mutex<BTreeMap<PathBuf, Vec<mpsc::Sender<Opened>>>> = Mutex::new(BTreeMap::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads the layout at `path`; blocking, for at most `limit`. A read that still runs serves later calls too, so a file
/// that never answers holds one thread however often it is opened.
pub(super) fn open(path: &Path, limit: Duration) -> Opened {
    let (send, opened) = mpsc::channel();
    let first = {
        let mut reads = lock(&READS);
        let waiting = reads.entry(path.to_owned()).or_default();
        waiting.push(send);
        waiting.len() == 1
    };
    if first {
        let path = path.to_owned();
        std::thread::spawn(move || {
            let read = std::fs::read_to_string(&path);
            for waiting in lock(&READS).remove(&path).unwrap_or_default() {
                let opened = match &read {
                    Ok(text) => Ok(Arc::new(layout_facts::facts_of(text))),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(OpenError::Missing),
                    Err(e) => Err(OpenError::Unreadable(e.to_string())),
                };
                let _ = waiting.send(opened);
            }
        });
    }
    opened.recv_timeout(limit).unwrap_or(Err(OpenError::Silent))
}

/// What became of a layout write.
pub(super) struct Written {
    pub name: String,
    pub text: String,
    /// What the file held before, as far as the app knows.
    pub before: String,
    pub result: WriteResult,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum WriteResult {
    Saved,
    /// Someone else changed the file since it was read: theirs stays.
    Conflict,
    Failed,
}

enum Job {
    /// `overwrite`: also when the file no longer holds `before`.
    Layout { name: String, text: String, before: String, overwrite: bool },
    /// None removes the file.
    Clicks { text: Option<String> },
    /// A small file of the app's own; None removes it.
    Own { text: Option<String> },
}

/// The jobs of each file that has a running thread.
static JOBS: Mutex<BTreeMap<PathBuf, VecDeque<Job>>> = Mutex::new(BTreeMap::new());
static JOBS_ENDED: Condvar = Condvar::new();
static WRITTEN: Mutex<Vec<Written>> = Mutex::new(Vec::new());
/// What each file still holds whose last write failed: a later save was made on top of text that never got there.
static UNSAVED: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());
/// The clicks that could not be written, by file stem.
static FAILED_CLICKS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn queue(path: PathBuf, job: Job) {
    let mut jobs = lock(&JOBS);
    if let Some(waiting) = jobs.get_mut(&path) {
        waiting.push_back(job);
        return;
    }
    jobs.insert(path.clone(), VecDeque::from([job]));
    drop(jobs);
    std::thread::spawn(move || {
        loop {
            let job = {
                let mut jobs = lock(&JOBS);
                let Some(job) = jobs.get_mut(&path).and_then(VecDeque::pop_front) else {
                    jobs.remove(&path);
                    JOBS_ENDED.notify_all();
                    return;
                };
                job
            };
            run(&path, job);
        }
    });
}

fn run(path: &Path, job: Job) {
    match job {
        Job::Layout { name, text, mut before, overwrite } => {
            let unsaved = lock(&UNSAVED).remove(path);
            let on_disk = (!overwrite && !before.is_empty()).then(|| std::fs::read_to_string(path).unwrap_or_default());
            let in_the_way = on_disk.is_some_and(|text| text != before && Some(&text) != unsaved.as_ref());
            let result = if in_the_way {
                // Someone (an agent) changed the file since we read it: theirs wins.
                WriteResult::Conflict
            } else if super::write_atomic(path, &text) {
                WriteResult::Saved
            } else {
                before = unsaved.unwrap_or(before);
                lock(&UNSAVED).insert(path.to_owned(), before.clone());
                WriteResult::Failed
            };
            lock(&WRITTEN).push(Written { name, text, before, result });
        }
        Job::Own { text } => {
            let ok = match text {
                Some(text) => super::write_atomic(path, &text),
                None => std::fs::remove_file(path).is_ok() || !path.exists(),
            };
            if !ok {
                tracing::warn!("cannot write {}", path.display());
            }
        }
        Job::Clicks { text } => {
            let ok = match text {
                Some(text) => {
                    let _ = path.parent().map(std::fs::create_dir_all);
                    super::write_atomic(path, &text)
                }
                None => std::fs::remove_file(path).is_ok() || !path.exists(),
            };
            if !ok {
                tracing::warn!("cannot save the clicks in {}", path.display());
                lock(&FAILED_CLICKS).extend(path.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned));
            }
        }
    }
}

/// Queues `text` for the layout `name`, which opens with it from now on. Not written when the file no longer holds
/// `before`, unless `overwrite`; an empty `before` writes whatever is there.
pub(super) fn write_layout(name: &str, text: &str, before: &str, overwrite: bool) {
    layout_facts::writing(name, text);
    queue(super::layout_path(name), Job::Layout { name: name.to_owned(), text: text.to_owned(), before: before.to_owned(), overwrite });
}

/// Queues `text` for the small file `name` in the app's home; None removes it.
pub(super) fn write_own(name: &str, text: Option<String>) {
    queue(super::file(name), Job::Own { text });
}

/// The layout writes that ended since the last call.
pub(super) fn take_written() -> Vec<Written> {
    std::mem::take(&mut *lock(&WRITTEN))
}

/// Waits until every queued write is on disk, for at most `limit`: a folder that does not answer must not hold the quit.
pub(crate) fn finish(limit: Duration) {
    retry_failed_clicks();
    let deadline = Instant::now() + limit;
    let mut jobs = lock(&JOBS);
    while !jobs.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            tracing::warn!(files = ?jobs.keys().collect::<Vec<_>>(), "these layout files do not answer; their last changes are not saved");
            return;
        }
        jobs = JOBS_ENDED.wait_timeout(jobs, left).unwrap_or_else(PoisonError::into_inner).0;
    }
}

thread_local! {
    /// The clicks on each layout and page tab, by file stem: the app is the only one that writes these files.
    static CLICKS: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
}

fn stem(key: &str) -> String {
    key.replace(':', "--")
}

/// Every saved click state on disk; blocking.
pub(super) fn read_all_clicks() -> BTreeMap<String, String> {
    let files = std::fs::read_dir(super::file("layouts/.state")).into_iter().flatten().flatten();
    files.filter_map(|e| Some((e.file_name().to_str()?.strip_suffix(".json")?.to_owned(), std::fs::read_to_string(e.path()).ok()?))).collect()
}

pub(super) fn publish_clicks(clicks: BTreeMap<String, String>) {
    CLICKS.with_borrow_mut(|known| *known = clicks);
}

pub(super) fn clicks(key: &str) -> Option<String> {
    CLICKS.with_borrow(|known| known.get(&stem(key)).cloned())
}

/// Keeps the clicks on a layout or page tab; None forgets them. Clicks that could not be written before are tried again.
pub(super) fn set_clicks(key: &str, text: Option<String>) {
    CLICKS.with_borrow_mut(|known| match &text {
        Some(text) => _ = known.insert(stem(key), text.clone()),
        None => _ = known.remove(&stem(key)),
    });
    queue(super::state_path(key), Job::Clicks { text });
    retry_failed_clicks();
}

fn retry_failed_clicks() {
    let failed = std::mem::take(&mut *lock(&FAILED_CLICKS));
    for failed in failed {
        queue(super::state_path(&failed), Job::Clicks { text: clicks(&failed) });
    }
}

/// Removes a layout's clicks and those of every page tab on it.
pub(super) fn remove_all_clicks(layout: &str) {
    let (own, tabs) = (stem(layout), format!("{}@", stem(layout)));
    let keys: Vec<String> = CLICKS.with_borrow(|known| known.keys().filter(|key| **key == own || key.starts_with(&tabs)).cloned().collect());
    for key in keys {
        set_clicks(&key, None);
    }
}

/// Follows a move of the clicks on disk (`mods::Adopted`). Written again: the move can have missed a write still under way.
pub(super) fn clicks_moved(old: &str, new: &str) {
    if clicks(new).is_none()
        && let Some(text) = clicks(old)
    {
        set_clicks(new, Some(text));
        set_clicks(old, None);
    }
}
