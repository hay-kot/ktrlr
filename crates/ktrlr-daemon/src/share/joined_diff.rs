//! The diff a host shares, as this guest holds it: the list of changed files, the files a person here opened, and the threads on them. A
//! file is asked for by the id the host gave it. The host is a stranger's machine: the list and the rows are held to the limits an honest
//! host keeps, and a file nobody here asked for is dropped.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use ::share::wire::{DiffFileRef, DiffFileState, DiffHunk, DiffRowKind, DiffStatus, GuestMsg, MAX_DIFF_FILES, MAX_OPEN_DOCUMENTS, SharePart, clean_diff_hunks, valid_diff_version, valid_document_id};
use ktrlr_ops::agent::share_diff::{
    JoinedDiff, JoinedDiffFile, JoinedDiffFileRead, JoinedDiffFiles, JoinedDiffFilesIn, JoinedDiffHunk, JoinedDiffRow, JoinedDiffRowKind, JoinedDiffState, JoinedDiffStatus,
};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::LOCAL_MACHINE as LOCAL;

use super::guest::{Applied, Event, Joined, not_found};
use super::joined_threads::OnDocument;
use super::ops::{conflict, own_id};
use crate::{Inner, State};

/// What the open files of one joined share may weigh together, in bytes. A file past it reads as too big.
const MAX_HELD: usize = 16 * 1024 * 1024;

/// A list the host is still sending.
pub(super) struct Listing {
    revision: u64,
    total: usize,
    seen: usize,
    ids: HashSet<String>,
    files: Vec<DiffFileRef>,
}

/// Takes one frame of a list into `pending` and answers the whole list once its last frame came. A frame that does not continue the
/// pending list ends it: the host sends lists whole and in order.
pub(super) fn take_frame(pending: &mut Option<Listing>, revision: u64, from: usize, total: usize, files: Vec<DiffFileRef>, left_out: usize) -> Option<Event> {
    let mut listing = match pending.take() {
        _ if from == 0 => Listing { revision, total, seen: 0, ids: HashSet::new(), files: Vec::new() },
        Some(listing) if listing.seen == from && listing.total == total && listing.revision == revision => listing,
        _ => return None,
    };
    if total > MAX_DIFF_FILES || files.len() > total - listing.seen || (files.is_empty() && total > 0) {
        return None;
    }
    listing.seen += files.len();
    for file in files.into_iter().filter_map(DiffFileRef::cleaned) {
        if listing.ids.insert(file.id.clone()) {
            listing.files.push(file);
        }
    }
    if listing.seen < total {
        *pending = Some(listing);
        return None;
    }
    Some(Event::DiffFiles { files: listing.files, left_out })
}

/// A file the host sent, as an event, or none for one no honest host sends: rows a diff cannot have, a version that is not one, or rows
/// with a state that has none.
pub(super) fn file_event(id: String, revision: u64, version: String, state: DiffFileState, hunks: Vec<DiffHunk>) -> Option<Event> {
    let text = state == DiffFileState::Text;
    if !valid_document_id(&id) || text != valid_diff_version(&version) || (!text && !hunks.is_empty()) {
        return None;
    }
    let hunks = clean_diff_hunks(hunks)?;
    Some(Event::DiffFile { id, revision, version, state, hunks })
}

/// What an event that holds a list weighs while it waits for the daemon thread.
pub(super) fn list_weight(files: &[DiffFileRef]) -> usize {
    files.iter().map(|file| size_of::<DiffFileRef>() + file.id.len() + file.path.len() + file.old_path.as_ref().map_or(0, String::len)).sum()
}

pub(super) fn hunks_weight(hunks: &[DiffHunk]) -> usize {
    hunks.iter().map(|hunk| size_of::<DiffHunk>() + hunk.header.len() + hunk.rows.iter().map(|row| size_of::<::share::wire::DiffRow>() + row.text.len()).sum::<usize>()).sum()
}

struct Opened {
    id: String,
    state: JoinedDiffState,
    version: String,
    hunks: Arc<Vec<DiffHunk>>,
    /// The host's list revision the rows were read at: an older read that comes late is dropped.
    host_revision: u64,
    /// How often the host sent it.
    sent: u64,
    bytes: usize,
}

impl Opened {
    fn read(&self) -> JoinedDiffFileRead {
        JoinedDiffFileRead { id: self.id.clone(), state: self.state, version: self.version.clone(), hunks: self.hunks.iter().map(hunk_view).collect(), revision: self.sent }
    }
}

#[derive(Default)]
pub(super) struct Held {
    /// The host's list came since it last named the diff.
    listed: bool,
    list: Arc<Vec<DiffFileRef>>,
    left_out: usize,
    pub(super) revision: u64,
    /// The files read last at the end, at most `MAX_OPEN_DOCUMENTS`, as the host holds them open for this guest.
    opened: Vec<Opened>,
    /// The threads of each file of the list that has any, by its id.
    pub(super) threads: BTreeMap<String, OnDocument>,
    /// This guest asked for a file on the link that runs now: from then on the host sends the threads of the diff.
    pub(super) reads: bool,
    /// Set by a welcome: the host forgot what was open on the link before, so the next list asks for it again.
    ask_again: bool,
}

impl Held {
    pub(super) fn lists(&self, id: &str) -> bool {
        self.list.iter().any(|file| file.id == id)
    }

    fn held_bytes(&self, but: &str) -> usize {
        self.opened.iter().filter(|opened| opened.id != but).map(|opened| opened.bytes).sum()
    }
}

fn state_of(state: DiffFileState) -> JoinedDiffState {
    match state {
        DiffFileState::Text => JoinedDiffState::Text,
        DiffFileState::Binary => JoinedDiffState::Binary,
        DiffFileState::Truncated => JoinedDiffState::Truncated,
        DiffFileState::TooBig => JoinedDiffState::TooBig,
        DiffFileState::Unavailable => JoinedDiffState::Unavailable,
        DiffFileState::Gone => JoinedDiffState::Gone,
        DiffFileState::Other => JoinedDiffState::Other,
    }
}

fn hunk_view(hunk: &DiffHunk) -> JoinedDiffHunk {
    let kind = |kind| match kind {
        DiffRowKind::Addition => JoinedDiffRowKind::Addition,
        DiffRowKind::Deletion => JoinedDiffRowKind::Deletion,
        DiffRowKind::Context | DiffRowKind::Other => JoinedDiffRowKind::Context,
    };
    let rows = hunk.rows.iter().map(|row| JoinedDiffRow { kind: kind(row.kind), old: row.old, new: row.new, text: row.text.clone() }).collect();
    JoinedDiffHunk { header: hunk.header.clone(), rows }
}

fn file_view(file: &DiffFileRef) -> JoinedDiffFile {
    let status = match file.status {
        DiffStatus::Added => JoinedDiffStatus::Added,
        DiffStatus::Modified => JoinedDiffStatus::Modified,
        DiffStatus::Deleted => JoinedDiffStatus::Deleted,
        DiffStatus::Renamed => JoinedDiffStatus::Renamed,
        DiffStatus::TypeChanged => JoinedDiffStatus::TypeChanged,
        DiffStatus::Other => JoinedDiffStatus::Other,
    };
    JoinedDiffFile { id: file.id.clone(), path: file.path.clone(), old_path: file.old_path.clone(), status, additions: file.additions, deletions: file.deletions, binary: file.binary }
}

impl Joined {
    pub(super) fn diff_welcomed(&mut self) {
        self.diff.ask_again = true;
        self.diff.reads = false;
        self.diff.threads.clear();
    }

    /// The parts of the share as the host names them now. Without the diff, this guest drops the list, the files and their threads.
    pub(super) fn diff_named(&mut self, parts: &[SharePart]) {
        let held = &self.diff;
        if !parts.contains(&SharePart::Diff) && (held.listed || !held.opened.is_empty() || !held.threads.is_empty()) {
            self.diff = Held { revision: self.diff.revision + 1, ..Held::default() };
        }
    }

    /// A new list. A file that left it goes with its rows and its threads: the host forgot them too.
    pub(super) fn diff_listed(&mut self, files: Vec<DiffFileRef>, left_out: usize) -> Applied {
        if !self.parts.contains(&SharePart::Diff) {
            return Applied::Ignored;
        }
        let held = &mut self.diff;
        held.list = Arc::new(files);
        held.listed = true;
        held.left_out = left_out;
        held.revision += 1;
        let listed: HashSet<&str> = held.list.iter().map(|file| file.id.as_str()).collect();
        held.opened.retain(|opened| listed.contains(opened.id.as_str()));
        held.threads.retain(|id, _| listed.contains(id.as_str()));
        if std::mem::take(&mut held.ask_again) && !held.opened.is_empty() {
            held.reads = true;
            let ids = held.opened.iter().map(|opened| opened.id.clone()).collect();
            self.send(GuestMsg::OpenDiffFiles { ids });
        }
        Applied::Diff
    }

    pub(super) fn diff_file_came(&mut self, id: String, host_revision: u64, version: String, state: DiffFileState, hunks: Vec<DiffHunk>) -> Applied {
        let others = self.diff.held_bytes(&id);
        let Some(opened) = self.diff.opened.iter_mut().find(|opened| opened.id == id) else { return Applied::Ignored };
        if host_revision < opened.host_revision {
            return Applied::Ignored;
        }
        let bytes = hunks_weight(&hunks);
        let (state, version, hunks, bytes) = if others + bytes > MAX_HELD { (JoinedDiffState::TooBig, String::new(), Vec::new(), 0) } else { (state_of(state), version, hunks, bytes) };
        (opened.state, opened.version, opened.hunks, opened.bytes, opened.host_revision) = (state, version, Arc::new(hunks), bytes, host_revision);
        opened.sent += 1;
        self.diff.revision += 1;
        Applied::Diff
    }

    /// The files as held, asked of the host when they are not. The oldest go when more than `MAX_OPEN_DOCUMENTS` would be open.
    pub(super) fn read_diff_files(&mut self, ids: &[String]) -> Result<Vec<JoinedDiffFileRead>, RpcError> {
        if !self.parts.contains(&SharePart::Diff) {
            return Err(conflict("the host shares no diff"));
        }
        if self.is_over() {
            return Err(conflict("the share is over"));
        }
        let mut asked: Vec<&String> = Vec::new();
        for id in ids {
            if !asked.contains(&id) {
                asked.push(id);
            }
        }
        if asked.len() > MAX_OPEN_DOCUMENTS {
            return Err(RpcError::new(ErrorKind::Invalid, format!("ask for at most {MAX_OPEN_DOCUMENTS} files at once")));
        }
        let (mut answer, mut open, mut close) = (Vec::new(), Vec::new(), Vec::new());
        for id in asked {
            let held = &mut self.diff;
            if let Some(at) = held.opened.iter().position(|opened| opened.id == *id) {
                let opened = held.opened.remove(at);
                answer.push(opened.read());
                held.opened.push(opened);
                continue;
            }
            if !held.lists(id) {
                answer.push(JoinedDiffFileRead { id: id.clone(), state: JoinedDiffState::Gone, version: String::new(), hunks: Vec::new(), revision: 0 });
                continue;
            }
            if held.opened.len() >= MAX_OPEN_DOCUMENTS {
                close.push(held.opened.remove(0).id);
            }
            let opened = Opened { id: id.clone(), state: JoinedDiffState::Loading, version: String::new(), hunks: Arc::default(), host_revision: 0, sent: 0, bytes: 0 };
            answer.push(opened.read());
            held.opened.push(opened);
            open.push(id.clone());
        }
        close.retain(|id| !open.contains(id));
        if !close.is_empty() {
            self.send(GuestMsg::CloseDiffFiles { ids: close });
        }
        if !open.is_empty() {
            self.diff.reads = true;
            self.send(GuestMsg::OpenDiffFiles { ids: open });
        }
        Ok(answer)
    }
}

/// `share.joined_diff`.
pub(super) fn list(state: &State, joined: &str) -> Result<JoinedDiff, RpcError> {
    let id = own_id(joined);
    let held = &state.shares.joined.get(id).ok_or_else(|| not_found(id))?.diff;
    Ok(JoinedDiff { joined: id.to_owned(), machine: LOCAL.to_owned(), files: held.list.iter().map(file_view).collect(), left_out: held.left_out, listed: held.listed, revision: held.revision })
}

/// `share.joined_diff_files`.
pub(super) fn read(inner: &Inner, input: &JoinedDiffFilesIn) -> Result<JoinedDiffFiles, RpcError> {
    let id = own_id(&input.joined);
    let files = inner.state().shares.joined.get_mut(id).ok_or_else(|| not_found(id))?.read_diff_files(&input.files)?;
    Ok(JoinedDiffFiles { joined: id.to_owned(), machine: LOCAL.to_owned(), files })
}

#[cfg(test)]
#[path = "joined_diff_tests.rs"]
mod tests;
