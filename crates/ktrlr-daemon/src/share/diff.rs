//! The diff guests of a share read: the changed files of the shared session's checkout, against the same target the Code page starts on.
//! The host makes an id per path for this share, and a guest names a file only by it. An id becomes hunks in one place, `SharedDiff::read`,
//! when the writer of a guest's link is ready to send them, so a switch, a held file or a change between the request and that moment counts.
//!
//! A file that looks like a key is held back, name and all, until a person at the host says yes for the file as it is (`share.diff_show`).
//! Every changed file is looked at by name, new ones also by their first bytes, when the list is made, and every file by all the rows and
//! hunk headers a guest would get each time it goes out: a deletion or a context row can carry a key as well as an addition.
//!
//! Git runs on a thread of its own (`start_worker`) and in each guest's feed, never under the state lock.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ::share::MAX_FRAME;
use ::share::wire::{DiffFileRef, DiffFileState, DiffHunk, DiffRow, DiffRowKind, DiffStatus, HostMsg, MAX_DIFF_ASK, MAX_DIFF_FILES, clean_diff_path};
use gitdiff::{Base, ChangedFile, Changes, DiffRange, FileDiff, FileState, FileStatus, Repo, RowKind, Target};
use ktrlr_ops::agent::share::ShareGuestState;
use tokio::sync::mpsc::{Sender, UnboundedReceiver};
use tokio::sync::oneshot;

use super::diff_keys::{holds_a_key, named_like_a_key};
use super::gateway::Outbox;
use super::thread_requests::ThreadWork;
use super::threads::Board;
use super::{Hosted, Shares, changed};
use crate::{Inner, State, lock};

/// The most new files whose first bytes are looked at in one read of the list. A new file past it is held as not looked at.
const MAX_SNIFFED: usize = 2_000;
/// How much of a new file is looked at when the list is made.
const SNIFF_BYTES: u64 = 64 * 1024;
/// The most files whose rows one read of the list reads to check a hold or a yes. A file past it stays held, and a yes cannot cover it.
const MAX_CHECKED: usize = 200;
/// The most bytes of frames kept for other guests at one revision. Past it a read is not kept.
const MAX_KEPT_BYTES: usize = 32 * 1024 * 1024;
/// The entries one list frame carries, in bytes of JSON.
const LIST_BUDGET: usize = 512 * 1024;
/// How long one batch of files may take before the guest is told they cannot be read.
const READ_WAIT: Duration = Duration::from_secs(20);
/// The most open files a guest has at once, as for documents.
pub(super) const MAX_OPEN_DIFF_FILES: usize = ::share::wire::MAX_OPEN_DOCUMENTS;

const NOT_LOOKED_AT: &str = "there were too many new files to look at";
const UNREADABLE: &str = "it could not be read to look for keys";

/// What guests see: what the Code page shows first, the branch against the default branch, or the uncommitted changes when there is none.
fn target() -> Target {
    Target { base: Base::Branch, ..Target::default() }
}

/// What a person's yes is for: the size and modified time of a file in the checkout, and for a file git tracks `base`, the commit its
/// deleted and context rows come from. A file that is not there (deleted) shows only the lines of `base`.
fn stamp_of(checkout: &Path, path: &str, base: &str, tracked: bool) -> String {
    let Ok(meta) = std::fs::symlink_metadata(checkout.join(path)) else { return format!("gone-{base}") };
    let modified = meta.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |at| at.as_nanos());
    if tracked { format!("{}-{modified}-{base}", meta.len()) } else { format!("{}-{modified}", meta.len()) }
}

/// The commit the old side of `range` comes from: the merge base of a branch read, else HEAD.
fn base_of(changes: &Changes, range: &DiffRange) -> String {
    range.start().filter(|start| *start != "HEAD").unwrap_or(&changes.head).to_owned()
}

fn is_new(file: &ChangedFile) -> bool {
    matches!(file.status, FileStatus::Added | FileStatus::Untracked)
}

/// A file held back from guests, for the host's eyes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeldFile {
    pub(crate) path: String,
    pub(crate) why: &'static str,
    /// The file as it is now. A yes is for this; a file that changes is looked at again.
    pub(crate) version: String,
}

/// The diff of one share. The daemon's state, the worker and the feed of each guest hold it. Its lock is never held while git runs or a
/// file is read.
pub(crate) struct SharedDiff {
    session: String,
    held: Mutex<Held>,
    /// Asks the worker to read the list again, when a read found a key.
    nudge: Option<mpsc::Sender<Look>>,
    share: String,
}

#[derive(Default)]
struct Held {
    on: bool,
    /// Counts the switches, so a list made before one is told from a list made after it.
    switches: u64,
    checkout: Option<PathBuf>,
    range: Option<DiffRange>,
    /// `base_of` the last read, for `stamp_of`.
    base: String,
    /// The listed files by path, as git named them.
    files: HashMap<String, Listing>,
    /// The id of each path that was ever listed since the last switch, so a file that comes back keeps its id.
    ids: HashMap<String, String>,
    by_id: HashMap<String, String>,
    list: Option<Listed>,
    revision: u64,
    held_back: BTreeMap<String, HeldFile>,
    /// The paths a person said yes to, with the patch version (`FileDiff::version`) they were shown at: the yes is for that content.
    shown: HashSet<(String, String)>,
    /// Files whose rows held a key when a guest read them. They stay held at later versions until their rows read clean or a person says
    /// yes, so an edit does not put the name back on the list.
    content_held: HashMap<String, &'static str>,
    /// What the rows of a file that is held, held for its rows or has a yes showed at a version (`stamp_of`): its patch version and
    /// whether the rows hold a key.
    checked: HashMap<String, (String, String, Option<&'static str>)>,
    /// Paths a read held since the last `take`: the host's view and the threads must hear of them.
    held_by_read: Vec<String>,
    kept_bytes: usize,
    /// What the first bytes of a new file showed, by path, with the version they were read at.
    sniffed: HashMap<String, (String, Option<&'static str>)>,
    /// Frames read at `revision`, for the other guests.
    kept: HashMap<String, HostMsg>,
    problem: Option<String>,
}

#[derive(Clone)]
struct Listing {
    file: ChangedFile,
    version: Option<String>,
    /// Listed only because a person said yes to its content: rows of any other content must not go.
    by_yes: bool,
}

impl Listing {
    fn mark(&self) -> impl PartialEq + '_ {
        (&self.file, &self.version)
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Listed {
    files: Arc<Vec<DiffFileRef>>,
    left_out: usize,
    pub(crate) revision: u64,
    switches: u64,
}

#[cfg(test)]
impl Listed {
    pub(super) fn files(&self) -> &[DiffFileRef] {
        &self.files
    }
}

/// A read of the checkout, made off every lock.
pub(super) struct Read {
    pub(super) checkout: PathBuf,
    pub(super) changes: Changes,
    pub(super) range: DiffRange,
    pub(super) base: String,
    /// The version of each listed file, and what its first bytes showed for a new one that was looked at now.
    pub(super) versions: HashMap<String, String>,
    pub(super) sniffed: HashMap<String, (String, Option<&'static str>)>,
    /// The new entries of `Held::checked`.
    pub(super) checked: HashMap<String, (String, String, Option<&'static str>)>,
}

/// What a new read changed.
#[derive(Default)]
pub(super) struct Moved {
    pub(super) list: Option<Listed>,
    /// Ids whose file changed or went: a guest that has one open gets it again.
    pub(super) touched: Vec<String>,
    /// Paths that left the list or were held: the threads on them go from guests.
    pub(super) gone: Vec<String>,
    /// Paths whose rows may have moved: their threads are looked for again.
    pub(super) again: Vec<String>,
    /// Paths listed now that were not before: their threads go to the guests again.
    pub(super) came: Vec<String>,
    /// The held files changed, so the host's view must be sent again.
    pub(super) held_moved: bool,
}

fn status_of(status: FileStatus) -> DiffStatus {
    match status {
        FileStatus::Added | FileStatus::Untracked => DiffStatus::Added,
        FileStatus::Modified => DiffStatus::Modified,
        FileStatus::Deleted => DiffStatus::Deleted,
        FileStatus::Renamed => DiffStatus::Renamed,
        FileStatus::TypeChanged => DiffStatus::TypeChanged,
    }
}

fn unreadable(id: &str, revision: u64) -> HostMsg {
    HostMsg::DiffFile { id: id.to_owned(), revision, version: String::new(), state: DiffFileState::Unavailable, hunks: Vec::new() }
}

fn gone(id: &str, revision: u64) -> HostMsg {
    HostMsg::DiffFile { id: id.to_owned(), revision, version: String::new(), state: DiffFileState::Gone, hunks: Vec::new() }
}

fn state_of(state: FileState) -> DiffFileState {
    match state {
        FileState::Text => DiffFileState::Text,
        FileState::Binary => DiffFileState::Binary,
        FileState::Truncated => DiffFileState::Truncated,
        FileState::Gone => DiffFileState::Gone,
        FileState::Unavailable | FileState::Error => DiffFileState::Unavailable,
    }
}

fn hunks_of(diff: &FileDiff) -> Vec<DiffHunk> {
    let kind = |kind: RowKind| match kind {
        RowKind::Context => DiffRowKind::Context,
        RowKind::Addition => DiffRowKind::Addition,
        RowKind::Deletion => DiffRowKind::Deletion,
    };
    diff.hunks
        .iter()
        .map(|hunk| DiffHunk {
            header: hunk.header.clone(),
            rows: hunk.rows.iter().map(|row| DiffRow { kind: kind(row.kind), old: row.old_line, new: row.new_line, text: row.text.clone() }).collect(),
        })
        .collect()
}

/// Every line of a file that would go to a guest: the rows of each kind and the hunk headers, which git ends with a line of the file.
fn outgoing_text(diff: &FileDiff) -> String {
    let lines = diff.hunks.iter().flat_map(|hunk| std::iter::once(hunk.header.as_str()).chain(hunk.rows.iter().map(|row| row.text.as_str())));
    lines.collect::<Vec<_>>().join("\n")
}

/// The diffs of `files`, in order: tracked ones through git, untracked ones read here without following a link at any segment.
pub(super) fn read_files(checkout: &Path, range: &DiffRange, files: &[ChangedFile]) -> Vec<FileDiff> {
    let tracked: Vec<ChangedFile> = files.iter().filter(|file| file.status != FileStatus::Untracked).cloned().collect();
    let paths: Vec<String> = tracked.iter().map(|file| file.path.clone()).collect();
    let mut read = Repo::new(checkout).file_diffs(range, &tracked, &paths).into_iter();
    files
        .iter()
        .map(|file| {
            if file.status != FileStatus::Untracked {
                return read.next().unwrap_or_else(|| FileDiff { path: file.path.clone(), state: FileState::Gone, version: String::new(), hunks: Vec::new(), error: None });
            }
            let state = |state| FileDiff { path: file.path.clone(), state, version: String::new(), hunks: Vec::new(), error: None };
            if file.binary {
                return state(FileState::Binary);
            }
            match ktrlr_drive::read_in_folder(checkout, &file.path, gitdiff::MAX_UNTRACKED_BYTES as u64 + 1) {
                Ok(bytes) => gitdiff::untracked_file_diff(file, &bytes),
                Err(ktrlr_drive::DriveError::TooLarge { .. }) => state(FileState::Truncated),
                Err(ktrlr_drive::DriveError::NotFound(_)) => state(FileState::Gone),
                Err(_) => state(FileState::Unavailable),
            }
        })
        .collect()
}

/// The first bytes of a new file, read without following a link at its last segment, and never from a pipe. A link in a folder above it
/// only decides whether the file is held; nothing read here goes to a guest.
fn sniff(checkout: &Path, path: &str) -> Option<&'static str> {
    let Ok(meta) = std::fs::symlink_metadata(checkout.join(path)) else { return None };
    if !meta.is_file() {
        return None;
    }
    match ktrlr_drive::read_head_in_folder(checkout, path, SNIFF_BYTES) {
        Ok(head) => holds_a_key(&String::from_utf8_lossy(&head)),
        Err(_) => Some(UNREADABLE),
    }
}

impl SharedDiff {
    pub(super) fn new(share: String, session: String, on: bool, nudge: Option<mpsc::Sender<Look>>) -> SharedDiff {
        SharedDiff { session, share, held: Mutex::new(Held { on, ..Held::default() }), nudge }
    }

    pub(super) fn on(&self) -> bool {
        lock(&self.held).on
    }

    pub(super) fn session(&self) -> &str {
        &self.session
    }

    /// Off forgets every id and every yes, so an id from before a later on opens nothing. Answers whether it changed.
    pub(super) fn switch(&self, on: bool) -> bool {
        let mut held = lock(&self.held);
        if held.on == on {
            return false;
        }
        *held = Held { on, switches: held.switches + 1, revision: held.revision, ..Held::default() };
        true
    }

    pub(super) fn problem(&self) -> Option<String> {
        lock(&self.held).problem.clone()
    }

    /// Answers whether it changed.
    pub(super) fn set_problem(&self, problem: Option<String>) -> bool {
        let mut held = lock(&self.held);
        let problem = problem.filter(|_| held.on);
        std::mem::replace(&mut held.problem, problem.clone()) != problem
    }

    pub(super) fn listed(&self) -> Option<Listed> {
        lock(&self.held).list.clone()
    }

    pub(crate) fn held_back(&self) -> Vec<HeldFile> {
        let held = lock(&self.held);
        if held.on { held.held_back.values().cloned().collect() } else { Vec::new() }
    }

    /// The path of listed file `id`, while the diff is on and the file is not held.
    pub(super) fn path_of(&self, id: &str) -> Option<String> {
        let held = lock(&self.held);
        held.by_id.get(id).filter(|path| held.on && held.files.contains_key(*path)).cloned()
    }

    pub(super) fn id_of(&self, path: &str) -> Option<String> {
        let held = lock(&self.held);
        held.ids.get(path).filter(|_| held.on && held.files.contains_key(path)).cloned()
    }

    pub(super) fn knows(&self, id: &str) -> bool {
        self.path_of(id).is_some()
    }

    /// A person said yes to `path` as it is at `version`. Answers whether that was the file held now: a yes for a version
    /// that changed is a yes to nothing.
    pub(super) fn show(&self, path: &str, version: &str) -> bool {
        let mut held = lock(&self.held);
        if !held.on || version.is_empty() || held.held_back.get(path).is_none_or(|file| file.version != version) {
            return false;
        }
        held.shown.insert((path.to_owned(), version.to_owned()));
        true
    }

    /// The new files whose first bytes must be looked at for `changes`: those not looked at in this version yet, at most `MAX_SNIFFED`.
    fn to_sniff(&self, changes: &Changes, versions: &HashMap<String, String>) -> Vec<String> {
        let held = lock(&self.held);
        let fresh = |file: &&ChangedFile| held.sniffed.get(&file.path).is_none_or(|(at, _)| Some(at) != versions.get(&file.path));
        changes.files.iter().filter(|file| is_new(file)).filter(fresh).map(|file| file.path.clone()).collect()
    }

    /// The changed files whose rows must be read to decide a hold or a yes at their version now: named like a key, new with a key in
    /// their first bytes, held for their rows before, held now or with a yes, and not read at this version yet. At most `MAX_CHECKED`.
    fn to_check<'a>(&self, changes: &'a Changes, versions: &HashMap<String, String>, sniffed: &HashMap<String, (String, Option<&'static str>)>) -> Vec<&'a ChangedFile> {
        let held = lock(&self.held);
        let yes: HashSet<&str> = held.shown.iter().map(|(path, _)| path.as_str()).collect();
        let wanted = |file: &&ChangedFile| {
            let path = file.path.as_str();
            named_like_a_key(path, file.old_path.as_deref()).is_some()
                || sniffed.get(path).or_else(|| held.sniffed.get(path)).is_some_and(|(_, found)| found.is_some())
                || held.content_held.contains_key(path)
                || held.held_back.contains_key(path)
                || yes.contains(path)
        };
        let fresh = |file: &&ChangedFile| held.checked.get(&file.path).is_none_or(|(at, _, _)| Some(at) != versions.get(&file.path));
        changes.files.iter().filter(wanted).filter(fresh).take(MAX_CHECKED).collect()
    }

    /// Takes in a new read. None while the diff is off.
    pub(super) fn take(&self, read: Read) -> Option<Moved> {
        let mut held = lock(&self.held);
        if !held.on {
            return None;
        }
        let held = &mut *held;
        held.checkout = Some(read.checkout);
        held.range = Some(read.range);
        held.base = read.base;
        held.sniffed.extend(read.sniffed);
        held.checked.extend(read.checked);
        let mut moved = Moved::default();
        let mut clean = Vec::new();
        let mut files = HashMap::new();
        let mut held_back = BTreeMap::new();
        let mut listed = Vec::new();
        let mut left_out = 0;
        let mut sniffed_count = 0;
        for file in read.changes.files {
            let Some(path) = clean_diff_path(&file.path) else {
                left_out += 1;
                continue;
            };
            let version = read.versions.get(&path).cloned();
            let checked = version.as_ref().and_then(|at| held.checked.get(&path).filter(|(was, _, _)| was == at)).map(|(_, patch, rows)| (patch.clone(), *rows));
            let patch = checked.as_ref().map(|(patch, _)| patch.clone());
            let yes = patch.as_ref().is_some_and(|patch| held.shown.contains(&(path.clone(), patch.clone())));
            let named = || named_like_a_key(&path, file.old_path.as_deref());
            let held_before = held.held_back.get(&path).filter(|before| Some(&before.version) == patch.as_ref()).map(|before| before.why);
            let why = if yes {
                None
            } else if let Some(why) = held_before.or_else(named) {
                Some(why)
            } else if let Some(why) = held.content_held.get(&path).copied() {
                match checked {
                    Some((_, Some(rows))) => Some(rows),
                    Some((_, None)) => {
                        clean.push(path.clone());
                        None
                    }
                    None => Some(why),
                }
            } else if is_new(&file) {
                sniffed_count += 1;
                match held.sniffed.get(&path) {
                    Some((at, found)) if Some(at) == version.as_ref() => *found,
                    _ if sniffed_count > MAX_SNIFFED => Some(NOT_LOOKED_AT),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(why) = why {
                // Without a read of its rows there is no content for a yes to cover, so the version is empty and a yes is refused.
                held_back.insert(path.clone(), HeldFile { path, why, version: patch.unwrap_or_default() });
                continue;
            }
            if listed.len() >= MAX_DIFF_FILES {
                left_out += 1;
                continue;
            }
            let id = held.ids.entry(path.clone()).or_insert_with_key(|_| free_id(&held.by_id)).clone();
            held.by_id.insert(id.clone(), path.clone());
            let entry =
                DiffFileRef { id, path: path.clone(), old_path: file.old_path.clone(), status: status_of(file.status), additions: file.additions, deletions: file.deletions, binary: file.binary };
            if let Some(entry) = entry.cleaned() {
                listed.push(entry);
                files.insert(path, Listing { file, version, by_yes: yes });
            } else {
                left_out += 1;
            }
        }
        for (path, before) in &held.files {
            match files.get(path) {
                None => {
                    moved.gone.push(path.clone());
                    moved.touched.extend(held.ids.get(path).cloned());
                }
                Some(now) if now.mark() != before.mark() => {
                    moved.again.push(path.clone());
                    moved.touched.extend(held.ids.get(path).cloned());
                }
                Some(_) => {}
            }
        }
        for path in clean {
            held.content_held.remove(&path);
        }
        let by_read = std::mem::take(&mut held.held_by_read);
        for path in &by_read {
            moved.touched.extend(held.ids.get(path).cloned());
        }
        moved.gone.extend(by_read.iter().cloned());
        moved.came.extend(files.keys().filter(|path| !held.files.contains_key(*path)).cloned());
        moved.again.extend(moved.came.iter().cloned());
        moved.held_moved = held.held_back != held_back || !by_read.is_empty();
        held.held_back = held_back;
        let changed = held.list.as_ref().is_none_or(|list| list.files.as_slice() != listed.as_slice() || list.left_out != left_out) || !moved.touched.is_empty();
        held.files = files;
        if changed {
            held.revision += 1;
            held.kept.clear();
            held.kept_bytes = 0;
            let list = Listed { files: Arc::new(listed), left_out, revision: held.revision, switches: held.switches };
            held.list = Some(list.clone());
            moved.list = Some(list);
        }
        Some(moved)
    }

    /// The frames of `ids` as a guest may read them now, one per id. `read_files` runs git, or a test's stand-in. A file whose added
    /// rows hold a key is held there and then, and its reader is told it is gone. Blocks: call it where that is fine.
    pub(super) fn read(&self, ids: &[String], read_files: &dyn Fn(&Path, &DiffRange, &[ChangedFile]) -> Vec<FileDiff>) -> Vec<HostMsg> {
        let (checkout, range, mut out, to_read) = {
            let held = lock(&self.held);
            let Some((checkout, range)) = held.checkout.clone().zip(held.range.clone()).filter(|_| held.on) else {
                return ids.iter().map(|id| gone(id, held.revision)).collect();
            };
            let mut out: Vec<Option<HostMsg>> = vec![None; ids.len()];
            let mut to_read = Vec::new();
            for (at, id) in ids.iter().enumerate() {
                match held.by_id.get(id).and_then(|path| held.files.get(path)) {
                    None => out[at] = Some(gone(id, held.revision)),
                    Some(listing) => match held.kept.get(&listing.file.path) {
                        Some(kept) => out[at] = Some(kept.clone()),
                        None => to_read.push((at, listing.clone())),
                    },
                }
            }
            (checkout, range, out, to_read)
        };
        let files: Vec<ChangedFile> = to_read.iter().map(|(_, listing)| listing.file.clone()).collect();
        let diffs = if files.is_empty() { Vec::new() } else { read_files(&checkout, &range, &files) };
        let mut look_again = false;
        {
            let mut held = lock(&self.held);
            let held = &mut *held;
            for ((at, listing), diff) in to_read.into_iter().zip(diffs) {
                let id = &ids[at];
                let path = &listing.file.path;
                // A new list that left this file as it was does not make the read stale.
                let still = held.on && held.by_id.get(id) == Some(path) && held.files.get(path).is_some_and(|now| now.mark() == listing.mark());
                let yes = held.shown.contains(&(path.clone(), diff.version.clone()));
                if listing.by_yes && !yes {
                    // The content changed since the yes: the next list holds it again, with this version for a new yes.
                    look_again = true;
                    out[at] = Some(gone(id, held.revision));
                    continue;
                }
                let why = if yes { None } else { holds_a_key(&outgoing_text(&diff)) };
                if let Some(why) = why.filter(|_| still) {
                    Self::hold_read(held, path, why, &diff.version);
                    look_again = true;
                    out[at] = Some(gone(id, held.revision));
                    continue;
                }
                if !still {
                    out[at] = Some(gone(id, held.revision));
                    continue;
                }
                let revision = held.revision;
                let msg = HostMsg::DiffFile { id: id.clone(), revision, version: diff.version.clone(), state: state_of(diff.state), hunks: hunks_of(&diff) };
                // JSON writes some characters as six bytes, so a patch under git's limits can still pass the frame.
                let size = serde_json::to_vec(&msg).map_or(usize::MAX, |frame| frame.len());
                let msg = if size <= MAX_FRAME as usize { msg } else { HostMsg::DiffFile { id: id.clone(), revision, version: String::new(), state: DiffFileState::TooBig, hunks: Vec::new() } };
                if held.kept_bytes.saturating_add(size) <= MAX_KEPT_BYTES {
                    held.kept_bytes += size;
                    held.kept.insert(path.clone(), msg.clone());
                }
                out[at] = Some(msg);
            }
        }
        if look_again && let Some(nudge) = &self.nudge {
            let _ = nudge.send(Look::Share(self.share.clone()));
        }
        out.into_iter().flatten().collect()
    }

    /// A read found a key in the rows of `path` at patch `version`: it is held from now on, also at later versions until its rows read
    /// clean, and leaves the list at once, so a guest let in before the next read of the list does not get its name.
    fn hold_read(held: &mut Held, path: &str, why: &'static str, version: &str) {
        held.files.remove(path);
        held.held_back.insert(path.to_owned(), HeldFile { path: path.to_owned(), why, version: version.to_owned() });
        held.content_held.insert(path.to_owned(), why);
        held.held_by_read.push(path.to_owned());
        held.kept.clear();
        held.kept_bytes = 0;
        if let Some(list) = held.list.as_mut() {
            held.revision += 1;
            let files = list.files.iter().filter(|file| file.path != path).cloned().collect();
            *list = Listed { files: Arc::new(files), left_out: list.left_out, revision: held.revision, switches: list.switches };
        }
    }

    /// The rows of listed `path` as they are now, for a thread. Blocks.
    /// `NoRows::NotShown` for a file that is not listed, has no text, or holds a key nobody said yes to: a thread must not quote one.
    pub(super) fn rows_of(&self, path: &str, read_files: &dyn Fn(&Path, &DiffRange, &[ChangedFile]) -> Vec<FileDiff>) -> Result<FileDiff, NoRows> {
        let (checkout, range, listing) = {
            let held = lock(&self.held);
            let listing = held.files.get(path).filter(|_| held.on).ok_or(NoRows::NotShown)?.clone();
            (held.checkout.clone().ok_or(NoRows::NotShown)?, held.range.clone().ok_or(NoRows::NotShown)?, listing)
        };
        let diff = read_files(&checkout, &range, std::slice::from_ref(&listing.file)).pop().ok_or(NoRows::Unreadable)?;
        let held = lock(&self.held);
        if !held.on || !held.files.contains_key(path) {
            return Err(NoRows::NotShown);
        }
        if matches!(diff.state, FileState::Unavailable | FileState::Error) {
            return Err(NoRows::Unreadable);
        }
        let yes = held.shown.contains(&(path.to_owned(), diff.version.clone()));
        if listing.by_yes && !yes {
            return Err(NoRows::NotShown);
        }
        let fine = diff.state == FileState::Text && (yes || holds_a_key(&outgoing_text(&diff)).is_none());
        if fine { Ok(diff) } else { Err(NoRows::NotShown) }
    }

    /// Whether `listed`, queued a while ago, may still go out.
    pub(super) fn may_list(&self, listed: &Listed) -> bool {
        let held = lock(&self.held);
        held.on && held.switches == listed.switches
    }

    /// Whether `msg`, read a moment ago, may still go out: hunks only while their file is listed and not held, and nothing once the diff is off.
    pub(super) fn may_send(&self, msg: &HostMsg) -> bool {
        let held = lock(&self.held);
        match msg {
            HostMsg::DiffFile { id, state: DiffFileState::Gone, .. } => held.on && !id.is_empty(),
            HostMsg::DiffFile { id, .. } => held.on && held.by_id.get(id).is_some_and(|path| held.files.contains_key(path)),
            _ => true,
        }
    }
}

fn free_id(taken: &HashMap<String, String>) -> String {
    loop {
        let id = ktrlr_kernel::random_id("f-");
        if !taken.contains_key(&id) {
            return id;
        }
    }
}

/// The list as frames that each stay under `LIST_BUDGET`. An empty list is one frame.
pub(super) fn list_frames(listed: &Listed) -> Vec<HostMsg> {
    let total = listed.files.len();
    let mut frames = Vec::new();
    let (mut part, mut from, mut size) = (Vec::new(), 0, 0);
    for (at, file) in listed.files.iter().enumerate() {
        let bytes = serde_json::to_vec(file).map_or(0, |json| json.len());
        if !part.is_empty() && size + bytes > LIST_BUDGET {
            frames.push(HostMsg::DiffFiles { revision: listed.revision, from, total, files: std::mem::take(&mut part), left_out: listed.left_out });
            (from, size) = (at, 0);
        }
        size += bytes;
        part.push(file.clone());
    }
    frames.push(HostMsg::DiffFiles { revision: listed.revision, from, total, files: part, left_out: listed.left_out });
    frames
}

/// Files that were read for the writer. The next batch is read once `sent` is dropped, so one batch per guest is under way.
pub(super) struct ReadFiles {
    pub(super) msgs: Vec<HostMsg>,
    pub(super) sent: oneshot::Sender<()>,
}

/// Reads what `asked` names for one guest, up to `MAX_DIFF_ASK` files at a time, and hands them to the guest's writer. An id leaves
/// `waiting` before its read, so a change during the read has it sent again.
pub(super) async fn feed(diff: Arc<SharedDiff>, asked: UnboundedReceiver<String>, waiting: Arc<Mutex<HashSet<String>>>, to_writer: Sender<ReadFiles>) {
    feed_with(diff, asked, waiting, to_writer, read_files).await;
}

/// `feed` with `read` in place of git, for a test.
pub(super) async fn feed_with(
    diff: Arc<SharedDiff>,
    mut asked: UnboundedReceiver<String>,
    waiting: Arc<Mutex<HashSet<String>>>,
    to_writer: Sender<ReadFiles>,
    read: fn(&Path, &DiffRange, &[ChangedFile]) -> Vec<FileDiff>,
) {
    let mut due: VecDeque<String> = VecDeque::new();
    loop {
        if due.is_empty() {
            tokio::select! {
                id = asked.recv() => match id {
                    Some(id) => due.push_back(id),
                    None => return,
                },
                () = to_writer.closed() => return,
            }
        }
        while let Ok(id) = asked.try_recv() {
            due.push_back(id);
        }
        let ids: Vec<String> = due.drain(..due.len().min(MAX_DIFF_ASK)).collect();
        {
            let mut waiting = lock(&waiting);
            ids.iter().for_each(|id| {
                waiting.remove(id);
            });
        }
        let asked_at = diff.listed().map_or(0, |listed| listed.revision);
        let work = tokio::task::spawn_blocking({
            let (diff, ids) = (diff.clone(), ids.clone());
            move || diff.read(&ids, &read)
        });
        let mut work = work;
        let (msgs, late) = match tokio::time::timeout(READ_WAIT, &mut work).await {
            Ok(Ok(msgs)) => (msgs, false),
            Ok(Err(_)) => (ids.iter().map(|id| unreadable(id, asked_at)).collect(), false),
            // The list revision it was asked at: a guest drops an answer older than the rows it holds.
            Err(_) => (ids.iter().map(|id| unreadable(id, asked_at)).collect(), true),
        };
        let (sent, done) = oneshot::channel();
        if to_writer.send(ReadFiles { msgs, sent }).await.is_err() {
            return;
        }
        let _ = done.await;
        // One git run per guest at a time: a slow one is waited for before the next batch starts.
        if late {
            let _ = work.await;
        }
    }
}

impl Hosted {
    pub(super) fn shows_diff(&self) -> bool {
        self.diff.as_ref().is_some_and(|diff| diff.on())
    }

    /// The list and what the guest has open, for a guest that was let in, came back or fell behind and reads the diff.
    /// Every guest let in gets the list: a guest needs its ids to ask for a file, and an older one skips the frame. Files and threads go
    /// only to a guest that asked for a file, which only a guest of this version does.
    pub(super) fn tell_diff_to(&self, open: &[String], reads: bool, threads_from: u64, out: &Outbox) {
        if let Some(listed) = self.diff.as_ref().filter(|diff| diff.on()).and_then(|diff| diff.listed()) {
            out.push_diff_list(listed);
            if reads {
                out.push_diff_files(open);
                self.tell_diff_threads(out, None, threads_from);
            }
        }
    }

    /// The ids of the listed files of the diff that have threads, of `only` those paths when given. A guest gets the threads of the whole
    /// diff: it shows every file.
    fn diff_thread_ids(&self, only: Option<&[String]>) -> Vec<String> {
        let Some(diff) = self.diff.as_ref() else { return Vec::new() };
        let paths: Vec<String> = self.threads.held().boards().filter_map(|board| if let Board::Diff(path) = board { Some(path.clone()) } else { None }).collect();
        paths.iter().filter(|path| only.is_none_or(|only| only.contains(path))).filter_map(|path| diff.id_of(path)).collect()
    }

    fn tell_diff_threads(&self, out: &Outbox, only: Option<&[String]>, sees_from: u64) {
        for id in self.diff_thread_ids(only) {
            out.push_diff_threads(self.threads.clone(), &id, sees_from);
        }
    }

    /// The paths of the diff whose threads must be looked for again after `moved`: the ones that changed, came or left, and have threads.
    pub(super) fn diff_threads_to_look(&self, moved: &Moved) -> Vec<String> {
        let held = self.threads.held();
        let has = |path: &&String| held.boards().any(|board| *board == Board::Diff((*path).clone()));
        moved.again.iter().chain(&moved.gone).filter(has).cloned().collect()
    }

    /// Guest `guest` shows `ids`. Ignored, and the link stays, for a guest that is not let in and while the diff is off: a switch
    /// can cross the request. The first such frame is how the host learns that this guest reads the diff, so it gets the list from then on.
    /// An id this share does not list gets the answer of a file that went. Past `MAX_OPEN_DIFF_FILES` the rest is not taken.
    pub(super) fn guest_opens_diff(&mut self, guest: u8, ids: &[String]) {
        let Some(diff) = self.diff.clone().filter(|diff| diff.on()) else { return };
        let (with_threads, threads) = (self.diff_thread_ids(None), self.threads.clone());
        let Some(guest) = self.guests.iter_mut().find(|g| g.id == guest && g.state == ShareGuestState::Allowed) else { return };
        let Some(out) = guest.out.as_ref() else { return };
        let first = !std::mem::replace(&mut guest.reads_diff, true);
        let threads_from = guest.threads_from;
        let revision = diff.listed().map_or(0, |listed| listed.revision);
        let mut asked = Vec::new();
        for id in ids {
            if !diff.knows(id) {
                out.push(gone(id, revision));
                continue;
            }
            if !guest.open_diff.contains(id) {
                if guest.open_diff.len() >= MAX_OPEN_DIFF_FILES {
                    continue;
                }
                guest.open_diff.push(id.clone());
            }
            asked.push(id.clone());
        }
        out.push_diff_files(&asked);
        if first {
            with_threads.iter().for_each(|id| out.push_diff_threads(threads.clone(), id, threads_from));
        }
    }

    pub(super) fn guest_closes_diff(&mut self, guest: u8, ids: &[String]) {
        if let Some(guest) = self.guests.iter_mut().find(|g| g.id == guest) {
            guest.open_diff.retain(|open| !ids.contains(open));
        }
    }

    /// Switches the diff for every guest at once. Answers whether that changed anything.
    pub(super) fn switch_diff(&mut self, on: bool) -> bool {
        if !self.diff.as_ref().is_some_and(|diff| diff.switch(on)) {
            return false;
        }
        let about = self.about();
        for guest in &mut self.guests {
            guest.open_diff.clear();
            if let Some(out) = guest.out.as_ref().filter(|_| guest.state == ShareGuestState::Allowed) {
                out.push(about.clone());
            }
        }
        self.write_sends_again(crate::share::thread_requests::wall_clock());
        true
    }

    /// The guests that read the diff hear of what a new read found.
    pub(super) fn diff_moved(&mut self, moved: &Moved) {
        let Some(diff) = self.diff.clone() else { return };
        let (came, threads) = (self.diff_thread_ids(Some(&moved.came)), self.threads.clone());
        for guest in self.guests.iter_mut().filter(|g| g.state == ShareGuestState::Allowed) {
            let Some(out) = &guest.out else { continue };
            if let Some(listed) = &moved.list {
                out.push_diff_list(listed.clone());
            }
            if !guest.reads_diff {
                continue;
            }
            // Before the ones that went leave the open set: a guest with one open hears that it is gone.
            let again: Vec<String> = moved.touched.iter().filter(|id| guest.open_diff.contains(id)).cloned().collect();
            guest.open_diff.retain(|id| diff.knows(id));
            out.push_diff_files(&again);
            came.iter().for_each(|id| out.push_diff_threads(threads.clone(), id, guest.threads_from));
        }
    }
}

/// Why a listed file gave no rows for a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoRows {
    /// The file left the list, is held, or has no text: its threads are outdated at once.
    NotShown,
    /// The read failed (git's index lock, a file that could not be opened): the rows may be back on the next read.
    Unreadable,
}

/// Whose diff to read again.
pub(crate) enum Look {
    Share(String),
    Session(String),
}

impl Shares {
    pub(super) fn look_at_diff(&self, look: Look) {
        if let Some(tx) = self.diff_tx.as_ref() {
            let _ = tx.send(look);
        }
    }

    pub(super) fn diff_nudge(&self) -> Option<mpsc::Sender<Look>> {
        self.diff_tx.clone()
    }

    fn shares_to_read(&self, asked: &[Look]) -> Vec<String> {
        let wants = |hosted: &Hosted, look: &Look| match look {
            Look::Share(id) => hosted.id == *id,
            Look::Session(session) => hosted.session == *session,
        };
        self.hosted.values().filter(|hosted| hosted.ended.is_none() && hosted.shows_diff() && asked.iter().any(|look| wants(hosted, look))).map(|hosted| hosted.id.clone()).collect()
    }
}

/// The checkout of `session` moved: its shares read their diff again. Called where `diff.changed` goes out.
pub(crate) fn checkout_moved(state: &State, session: &str) {
    if state.shares.hosted.values().any(|hosted| hosted.session == session && hosted.shows_diff()) {
        state.shares.look_at_diff(Look::Session(session.to_owned()));
    }
}

/// Starts the thread that reads the diff of each share. It ends when the daemon drops its sender (`shutdown`).
pub(super) fn start_worker(inner: &Arc<Inner>, looks: mpsc::Receiver<Look>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("share-diff".into()).spawn(move || {
        while let Ok(first) = looks.recv() {
            let asked: Vec<Look> = std::iter::once(first).chain(looks.try_iter()).collect();
            let Some(inner) = reach.upgrade() else { return };
            let shares = inner.state().shares.shares_to_read(&asked);
            for share in shares {
                read_share(&inner, &share);
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot start the share diff thread: {e}");
    }
}

/// What `take` needs of a checkout, read off every lock: the version of each file and the first bytes of the new ones not looked at yet.
pub(super) fn read_of(diff: &SharedDiff, checkout: PathBuf, changes: Changes, range: DiffRange) -> Read {
    let base = base_of(&changes, &range);
    let versions: HashMap<String, String> = changes.files.iter().map(|file| (file.path.clone(), stamp_of(&checkout, &file.path, &base, !is_new(file)))).collect();
    let sniffed: HashMap<String, (String, Option<&'static str>)> =
        diff.to_sniff(&changes, &versions).into_iter().take(MAX_SNIFFED).filter_map(|path| Some((path.clone(), (versions.get(&path)?.clone(), sniff(&checkout, &path))))).collect();
    let to_check: Vec<ChangedFile> = diff.to_check(&changes, &versions, &sniffed).into_iter().cloned().collect();
    let read = if to_check.is_empty() { Vec::new() } else { read_files(&checkout, &range, &to_check) };
    let checked =
        to_check.iter().zip(read).filter_map(|(file, rows)| Some((file.path.clone(), (versions.get(&file.path)?.clone(), rows.version.clone(), holds_a_key(&outgoing_text(&rows)))))).collect();
    Read { checkout, changes, range, base, versions, sniffed, checked }
}

fn read_share(inner: &Arc<Inner>, share: &str) {
    let diff = inner.state().shares.hosted.get(share).and_then(|hosted| hosted.diff.clone());
    let Some(diff) = diff else { return };
    let read = crate::diff::checkout_and_changes(inner, diff.session(), &target()).map(|(checkout, changes, range)| read_of(&diff, checkout, changes, range));
    let mut state = inner.state();
    let problem = read.as_ref().err().cloned();
    let mut moved_share = diff.set_problem(problem);
    if let Ok(read) = read
        && let Some(moved) = diff.take(read)
        && let Some(hosted) = state.shares.hosted.get_mut(share)
    {
        hosted.diff_moved(&moved);
        moved_share |= moved.held_moved;
        for path in hosted.diff_threads_to_look(&moved) {
            // A file that changed starts its count of failed reads over.
            state.shares.diff_looked_at(share, &path);
            state.shares.hand_thread_work_over(ThreadWork::LookDiff { share: share.to_owned(), path });
        }
    }
    if moved_share {
        changed(&mut state, vec![share.to_owned()]);
    }
}

#[cfg(test)]
#[path = "diff_tests.rs"]
mod tests;
