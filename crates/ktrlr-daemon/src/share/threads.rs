//! The threads people of a share write on its documents: who may do what, the limits, and what a send to the agent holds. Memory and rules
//! only, with no network and no disk. They live as long as the share does.
//!
//! Every request names its author as the daemon knows it (`Who`), never as a message says it. A thread the author may not see answers as one
//! that is not there.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use ::share::wire::{GuestId, HostMsg, MAX_QUOTE_CHARS, MAX_THREAD_BYTES, MAX_THREAD_COMMENTS, Thread, ThreadAuthor, ThreadComment, ThreadHead, ThreadRefused, clean_comment};
use ktrlr_cloud_proto::anchor::Passages;

use super::proposals::shown_name;
use super::thread_text::{self, Piece};
use crate::lock;

/// What one comment and one thread count on top of their words, so that many empty ones cost too.
const COST: usize = 200;

/// What the host and its agent may write in one share, apart from the guests, so guests cannot fill it up for them.
const HOST_ROOM: Room = Room { threads: 100, bytes: 1024 * 1024 };
/// What one guest may write. It depends on the guest's own number alone: a room shared by all would tell a guest of threads it cannot see.
const GUEST_ROOM: Room = Room { threads: 100, bytes: 512 * 1024 };
/// For the guests past the first `FULL_ROOMS` of a share, so that coming in again and again does not add up.
const LATER_ROOM: Room = Room { threads: 20, bytes: 64 * 1024 };
const FULL_ROOMS: u8 = 8;

/// The threads one frame carries, in bytes of JSON. One thread always fits (`MAX_THREAD_BYTES`).
const FRAME_BUDGET: usize = 512 * 1024;

#[derive(Clone, Copy)]
struct Room {
    threads: usize,
    bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Author {
    Host { name: String },
    Agent { name: String },
    Guest { id: u8, name: String },
}

impl Author {
    fn guest(&self) -> Option<u8> {
        match self {
            Author::Guest { id, .. } => Some(*id),
            Author::Host { .. } | Author::Agent { .. } => None,
        }
    }

    fn is_agent(&self) -> bool {
        matches!(self, Author::Agent { .. })
    }

    /// Whether both are the same writer. A name says nothing: two guests can have one name.
    fn is(&self, other: &Author) -> bool {
        match (self, other) {
            (Author::Guest { id, .. }, Author::Guest { id: other, .. }) => id == other,
            (Author::Host { .. }, Author::Host { .. }) | (Author::Agent { .. }, Author::Agent { .. }) => true,
            _ => false,
        }
    }

    fn on_the_wire(&self) -> ThreadAuthor {
        let (Author::Host { name } | Author::Agent { name } | Author::Guest { name, .. }) = self;
        ThreadAuthor { guest: self.guest().map(GuestId), name: shown_name(name), agent: self.is_agent() }
    }
}

/// Who asks, and the first thread (by `Held::seq`) it may see.
#[derive(Clone, Debug)]
pub(super) struct Who {
    pub(super) by: Author,
    pub(super) sees_from: u64,
}

struct Comment {
    id: String,
    by: Author,
    text: String,
    at: u64,
    edited: bool,
    deleted: bool,
    /// The revision that brought the text as it is.
    words: u64,
}

impl Comment {
    fn on_the_wire(&self) -> ThreadComment {
        ThreadComment { id: self.id.clone(), by: self.by.on_the_wire(), text: self.text.clone(), at: self.at, edited: self.edited, deleted: self.deleted }
    }

    fn cost(&self) -> usize {
        COST + self.text.len()
    }
}

struct Held {
    id: String,
    seq: u64,
    quote: String,
    line: u32,
    outdated: bool,
    by: Author,
    resolved_by: Option<Author>,
    comments: Vec<Comment>,
    made: u32,
    revision: u64,
    /// The agent has the words up to this revision.
    sent: u64,
}

impl Held {
    /// Whether a person wrote something the agent did not get.
    fn has_news(&self) -> bool {
        self.live().any(|comment| !comment.by.is_agent() && comment.words > self.sent)
    }

    fn live(&self) -> impl Iterator<Item = &Comment> {
        self.comments.iter().filter(|comment| !comment.deleted)
    }

    fn head(&self) -> ThreadHead {
        ThreadHead {
            id: self.id.clone(),
            revision: self.revision,
            quote: self.quote.clone(),
            line: self.line,
            outdated: self.outdated,
            by: self.by.on_the_wire(),
            resolved_by: self.resolved_by.as_ref().map(Author::on_the_wire),
            sent: !self.has_news(),
            span: None,
        }
    }

    fn bytes(&self) -> usize {
        self.comments.iter().map(|comment| comment.text.len()).sum()
    }

    fn on_the_wire(&self) -> Thread {
        Thread { head: self.head(), comments: self.comments.iter().map(Comment::on_the_wire).collect() }
    }

    fn comment_mut(&mut self, id: &str) -> Result<&mut Comment, ThreadRefused> {
        self.comments.iter_mut().find(|comment| comment.id == id && !comment.deleted).ok_or(ThreadRefused::Gone)
    }

    fn write(&mut self, by: Author, text: String, at: u64, revision: u64) -> ThreadComment {
        self.made += 1;
        self.revision = revision;
        let comment = Comment { id: format!("c{}", self.made), by, text, at, edited: false, deleted: false, words: revision };
        let shown = comment.on_the_wire();
        self.comments.push(comment);
        shown
    }
}

/// One thread changed, for the ones who may see it.
#[derive(Debug)]
pub(super) struct Change {
    pub(super) path: String,
    pub(super) seq: u64,
    pub(super) thread: String,
    /// None when the thread is gone.
    pub(super) now: Option<(ThreadHead, Option<ThreadComment>)>,
}

/// A passage of a document, as the host's file has it.
#[derive(Clone, Debug)]
pub(super) struct Place {
    pub(super) quote: String,
    pub(super) line: u32,
}

/// Finds the passage a guest or the host named in the text of the file. A very long one is cut: it only has to be found again.
pub(super) fn place(text: &str, quote: &str, line: u32) -> Result<Place, ThreadRefused> {
    let found = Passages::new(text).find(quote, line).ok_or(ThreadRefused::DocumentChanged)?;
    Ok(Place { quote: found.text.chars().take(MAX_QUOTE_CHARS).collect(), line: found.line })
}

/// The passage a thread is on, to be looked for in a new text of the file.
pub(super) struct Quote {
    thread: String,
    quote: String,
    line: u32,
}

/// The line each passage is on in `text`, by the thread's id. None for one that is not there.
pub(super) fn find_again(text: &str, quotes: Vec<Quote>) -> HashMap<String, Option<u32>> {
    let passages = Passages::new(text);
    quotes.into_iter().map(|Quote { thread, quote, line }| (thread, passages.find(&quote, line).map(|passage| passage.line))).collect()
}

/// Where `path` is once the document or folder at `from` is at `to`. None when it does not move.
pub(super) fn path_after(path: &str, from: &str, to: &str) -> Option<String> {
    let rest = path.strip_prefix(from)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
}

/// Whether `quote` can be asked for at all, before a file is read for it.
pub(super) fn quote_fits(quote: &str) -> bool {
    !::share::wire::is_blank(quote) && quote.chars().count() <= MAX_QUOTE_CHARS
}

/// One thread of a send, as it was when the text was written.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sent {
    id: String,
    /// The thread's revision then.
    revision: u64,
    /// What the agent had of it before.
    before: u64,
    comments: Vec<String>,
}

/// The threads of one document that go to the agent together, and the text it gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sending {
    pub(super) path: String,
    pub(super) text: String,
    threads: Vec<Sent>,
}

impl Sending {
    pub(super) fn count(&self) -> usize {
        self.threads.len()
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &str> {
        self.threads.iter().map(|thread| thread.id.as_str())
    }
}

/// What a send may hold.
pub(super) struct Scope<'a> {
    /// The first thread the sender sees.
    pub(super) sees_from: u64,
    /// Whether the words of this guest may go along.
    pub(super) takes: &'a dyn Fn(u8) -> bool,
    /// The threads that are on their way in another send.
    pub(super) under_way: &'a HashSet<String>,
}

impl Scope<'_> {
    fn takes_all_of(&self, thread: &Held) -> bool {
        thread.live().all(|comment| comment.by.guest().is_none_or(self.takes))
    }
}

/// What the text for the agent calls the document.
pub(super) struct Named<'a> {
    pub(super) path: &'a str,
    /// The file on this computer, when it is known.
    pub(super) file: Option<&'a str>,
}

#[derive(Default)]
pub(super) struct Threads {
    by_path: BTreeMap<String, Vec<Held>>,
    revision: u64,
    started: u64,
}

/// The threads of one share. The daemon's state and the writer of each guest hold it.
#[derive(Default)]
pub(crate) struct SharedThreads(Mutex<Threads>);

impl SharedThreads {
    pub(super) fn held(&self) -> MutexGuard<'_, Threads> {
        lock(&self.0)
    }
}

impl Threads {
    /// A revision is the time, or one more than the last: a gap in it tells a guest nothing about threads it does not see.
    fn next(&mut self, now: u64) -> u64 {
        self.revision = now.max(self.revision + 1);
        self.revision
    }

    /// How many threads were started so far: what a guest who may not see the earlier ones sees from.
    pub(super) fn started(&self) -> u64 {
        self.started
    }

    pub(super) fn clear(&mut self) {
        self.by_path.clear();
    }

    pub(super) fn knows(&self, id: &str) -> bool {
        self.all().any(|thread| thread.id == id)
    }

    pub(super) fn paths(&self) -> impl Iterator<Item = &String> {
        self.by_path.keys()
    }

    fn all(&self) -> impl Iterator<Item = &Held> {
        self.by_path.values().flatten()
    }

    fn find(&mut self, who: &Who, id: &str) -> Result<(&String, &mut Held), ThreadRefused> {
        self.by_path.iter_mut().find_map(|(path, threads)| threads.iter_mut().find(|thread| thread.id == id && thread.seq >= who.sees_from).map(|thread| (path, thread))).ok_or(ThreadRefused::Gone)
    }

    /// The document of thread `id`, for one who may see the thread.
    pub(super) fn path_of(&self, who: &Who, id: &str) -> Result<String, ThreadRefused> {
        let on = |threads: &Vec<Held>| threads.iter().any(|thread| thread.id == id && thread.seq >= who.sees_from);
        self.by_path.iter().find(|(_, threads)| on(threads)).map(|(path, _)| path.clone()).ok_or(ThreadRefused::Gone)
    }

    /// Whether `by` has room for `bytes` more words, and for one more thread when `thread` is set. Only what `by` itself wrote counts.
    pub(super) fn has_room(&self, by: &Author, bytes: usize, thread: bool) -> Result<(), ThreadRefused> {
        let room = match by.guest() {
            None => HOST_ROOM,
            Some(id) if id <= FULL_ROOMS => GUEST_ROOM,
            Some(_) => LATER_ROOM,
        };
        let mine = |other: &Author| other.guest() == by.guest();
        let quotes: Vec<usize> = self.all().filter(|held| mine(&held.by)).map(|held| COST + held.quote.len()).collect();
        let words: usize = self.all().flat_map(|held| &held.comments).filter(|comment| mine(&comment.by)).map(Comment::cost).sum();
        let fits = quotes.len() + usize::from(thread) <= room.threads && quotes.iter().sum::<usize>() + words + bytes <= room.bytes;
        if fits { Ok(()) } else { Err(ThreadRefused::TooMany) }
    }

    pub(super) fn start(&mut self, who: &Who, id: String, path: &str, place: Place, text: &str, now: u64) -> Result<Change, ThreadRefused> {
        let text = clean_comment(text).ok_or(ThreadRefused::TooLong)?;
        self.has_room(&who.by, 2 * COST + place.quote.len() + text.len(), true)?;
        let revision = self.next(now);
        let mut thread = Held { id, seq: self.started, quote: place.quote, line: place.line, outdated: false, by: who.by.clone(), resolved_by: None, comments: Vec::new(), made: 0, revision, sent: 0 };
        self.started += 1;
        let comment = thread.write(who.by.clone(), text, now, revision);
        let change = Change { path: path.to_owned(), seq: thread.seq, thread: thread.id.clone(), now: Some((thread.head(), Some(comment))) };
        self.by_path.entry(path.to_owned()).or_default().push(thread);
        Ok(change)
    }

    /// Changes thread `id` by `act`, which answers the comment that moved. The revision moves only when `act` did not refuse.
    fn change(&mut self, who: &Who, id: &str, now: u64, act: impl FnOnce(&mut Held, u64) -> Result<Option<ThreadComment>, ThreadRefused>) -> Result<Change, ThreadRefused> {
        let revision = now.max(self.revision + 1);
        let (path, thread) = self.find(who, id)?;
        let comment = act(thread, revision)?;
        thread.revision = revision;
        let change = Change { path: path.clone(), seq: thread.seq, thread: id.to_owned(), now: Some((thread.head(), comment)) };
        self.revision = revision;
        Ok(change)
    }

    pub(super) fn reply(&mut self, who: &Who, id: &str, text: &str, now: u64) -> Result<Change, ThreadRefused> {
        self.path_of(who, id)?;
        let text = clean_comment(text).ok_or(ThreadRefused::TooLong)?;
        self.has_room(&who.by, COST + text.len(), false)?;
        self.change(who, id, now, |thread, revision| {
            if thread.comments.len() >= MAX_THREAD_COMMENTS || thread.bytes() + text.len() > MAX_THREAD_BYTES {
                return Err(ThreadRefused::TooMany);
            }
            Ok(Some(thread.write(who.by.clone(), text, now, revision)))
        })
    }

    /// Only the author edits a comment: the host does not rewrite a guest's words either.
    pub(super) fn edit(&mut self, who: &Who, id: &str, comment: &str, text: &str, now: u64) -> Result<Change, ThreadRefused> {
        let (_, thread) = self.find(who, id)?;
        let before = thread.comment_mut(comment)?;
        if !before.by.is(&who.by) {
            return Err(ThreadRefused::NotAllowed);
        }
        let had = before.text.len();
        let text = clean_comment(text).ok_or(ThreadRefused::TooLong)?;
        self.has_room(&who.by, text.len().saturating_sub(had), false)?;
        self.change(who, id, now, |thread, revision| {
            if thread.bytes() - had + text.len() > MAX_THREAD_BYTES {
                return Err(ThreadRefused::TooMany);
            }
            let comment = thread.comment_mut(comment)?;
            (comment.text, comment.edited, comment.words) = (text, true, revision);
            Ok(Some(comment.on_the_wire()))
        })
    }

    /// The author takes a comment away, or the host's side any. A first comment with others after it stays as deleted; a thread with no
    /// comment left is gone.
    pub(super) fn delete(&mut self, who: &Who, id: &str, comment: &str, now: u64) -> Result<Change, ThreadRefused> {
        let mut change = self.change(who, id, now, |thread, _| {
            let found = thread.comment_mut(comment)?;
            if who.by.guest().is_some() && !found.by.is(&who.by) {
                return Err(ThreadRefused::NotAllowed);
            }
            (found.deleted, found.text) = (true, String::new());
            let shown = found.on_the_wire();
            let first = thread.comments[0].id.clone();
            thread.comments.retain(|comment| !comment.deleted || comment.id == first);
            Ok(Some(shown))
        })?;
        let threads = self.by_path.get_mut(&change.path).expect("the thread was just changed");
        threads.retain(|thread| thread.id != id || thread.live().next().is_some());
        if !threads.iter().any(|thread| thread.id == id) {
            change.now = None;
        }
        if threads.is_empty() {
            self.by_path.remove(&change.path);
        }
        Ok(change)
    }

    /// The host's side resolves and reopens any thread, a guest the ones it started.
    pub(super) fn resolve(&mut self, who: &Who, id: &str, resolved: bool, now: u64) -> Result<Change, ThreadRefused> {
        self.change(who, id, now, |thread, _| {
            if who.by.guest().is_some() && !thread.by.is(&who.by) {
                return Err(ThreadRefused::NotAllowed);
            }
            if thread.resolved_by.is_some() != resolved {
                thread.resolved_by = resolved.then(|| who.by.clone());
            }
            Ok(None)
        })
    }

    /// The passage of each thread on `path`, for `find_again`.
    pub(super) fn quotes(&self, path: &str) -> Vec<Quote> {
        self.by_path.get(path).into_iter().flatten().map(|thread| Quote { thread: thread.id.clone(), quote: thread.quote.clone(), line: thread.line }).collect()
    }

    /// Each thread of `found` moves to the line its passage is on now, or is outdated when it is on none. Answers the ones that moved.
    pub(super) fn place_at(&mut self, path: &str, found: &HashMap<String, Option<u32>>, now: u64) -> Vec<Change> {
        let mut revision = self.revision;
        let Some(threads) = self.by_path.get_mut(path) else { return Vec::new() };
        let mut changes = Vec::new();
        for thread in threads {
            let Some(&found) = found.get(&thread.id) else { continue };
            let (line, outdated) = (found.unwrap_or(thread.line), found.is_none());
            if (thread.line, thread.outdated) == (line, outdated) {
                continue;
            }
            revision = now.max(revision + 1);
            (thread.line, thread.outdated, thread.revision) = (line, outdated, revision);
            changes.push(Change { path: path.to_owned(), seq: thread.seq, thread: thread.id.clone(), now: Some((thread.head(), None)) });
        }
        self.revision = revision;
        changes
    }

    /// The document or folder at `from` is at `to` now, and the threads with it.
    pub(super) fn moved(&mut self, from: &str, to: &str) {
        for (path, after) in self.by_path.keys().filter_map(|path| Some((path.clone(), path_after(path, from, to)?))).collect::<Vec<_>>() {
            let threads = self.by_path.remove(&path).unwrap_or_default();
            self.by_path.entry(after).or_default().extend(threads);
        }
    }

    /// The threads of `path` one who sees from thread `sees_from` on may read, oldest first, and the highest revision among them.
    pub(super) fn list(&self, path: &str, sees_from: u64) -> (Vec<Thread>, u64) {
        let threads: Vec<Thread> = self.seen(path, sees_from).map(Held::on_the_wire).collect();
        let revision = threads.iter().map(|thread| thread.head.revision).max().unwrap_or(0);
        (threads, revision)
    }

    fn seen(&self, path: &str, sees_from: u64) -> impl Iterator<Item = &Held> {
        self.by_path.get(path).into_iter().flatten().filter(move |thread| thread.seq >= sees_from)
    }

    /// What a send of the document's open threads holds: the ones with something new, but none that changed after `seen`, the revision the
    /// sender's window showed.
    pub(super) fn to_send(&self, named: &Named, seen: u64, scope: &Scope) -> Result<Sending, ThreadRefused> {
        let news: Vec<&Held> = self.seen(named.path, scope.sees_from).filter(|thread| thread.resolved_by.is_none() && thread.has_news()).collect();
        let ready: Vec<&Held> = news.iter().copied().filter(|thread| thread.revision <= seen && !scope.under_way.contains(&thread.id) && scope.takes_all_of(thread)).collect();
        written(named, ready).ok_or(if news.iter().any(|thread| scope.under_way.contains(&thread.id)) { ThreadRefused::AlreadyWaiting } else { ThreadRefused::NothingNew })
    }

    /// `sending` with the words as they are now, without the threads that no longer belong in it. With `as_seen` a thread that has words from
    /// after the send is left out too: nobody reads the text again before it goes. None when nothing is left.
    pub(super) fn write_again(&self, sending: &Sending, named: &Named, as_seen: bool, scope: &Scope) -> Option<Sending> {
        let still = |sent: &Sent| {
            let thread = self.seen(named.path, scope.sees_from).find(|thread| thread.id == sent.id)?;
            let unread = as_seen && thread.live().any(|comment| comment.words > sent.revision);
            (thread.resolved_by.is_none() && thread.has_news() && scope.takes_all_of(thread) && !unread).then_some(thread)
        };
        written(named, sending.threads.iter().filter_map(still).collect())
    }

    /// Whether every comment that `sending` holds is still there and may still go.
    pub(super) fn still_holds(&self, sending: &Sending, scope: &Scope) -> bool {
        sending.threads.iter().all(|sent| {
            let thread = self.all().find(|thread| thread.id == sent.id);
            thread.is_some_and(|thread| sent.comments.iter().all(|id| thread.live().any(|comment| comment.id == *id && comment.by.guest().is_none_or(scope.takes))))
        })
    }

    /// The agent got `sending`, or with `got` false it did not after all and the threads can be sent again.
    pub(super) fn sent(&mut self, sending: &Sending, got: bool, now: u64) -> Vec<Change> {
        let mut revision = self.revision;
        let mut changes = Vec::new();
        for (path, threads) in &mut self.by_path {
            for thread in threads {
                let Some(sent) = sending.threads.iter().find(|sent| sent.id == thread.id) else { continue };
                revision = now.max(revision + 1);
                thread.sent = if got { thread.sent.max(sent.revision) } else { thread.sent.min(sent.before) };
                thread.revision = revision;
                changes.push(Change { path: path.clone(), seq: thread.seq, thread: thread.id.clone(), now: Some((thread.head(), None)) });
            }
        }
        self.revision = revision;
        changes
    }
}

fn written(named: &Named, threads: Vec<&Held>) -> Option<Sending> {
    let piece = |thread: &&Held| Piece {
        id: thread.id.clone(),
        line: thread.line,
        outdated: thread.outdated,
        quote: thread.quote.clone(),
        comments: thread.live().map(|comment| (comment.by.clone(), comment.text.clone())).collect(),
    };
    let (text, count) = thread_text::write(named, threads.iter().map(piece));
    let threads = threads
        .into_iter()
        .take(count)
        .map(|thread| Sent { id: thread.id.clone(), revision: thread.revision, before: thread.sent, comments: thread.live().map(|comment| comment.id.clone()).collect() })
        .collect();
    (count > 0).then(|| Sending { path: named.path.to_owned(), text, threads })
}

/// The threads of document `document` (at `path`) as frames that each stay under the budget. No threads are one frame.
pub(super) fn frames(threads: &SharedThreads, document: &str, path: &str, sees_from: u64) -> Vec<HostMsg> {
    let (threads, revision) = threads.held().list(path, sees_from);
    let total = threads.len();
    let mut frames = Vec::new();
    let (mut part, mut from, mut size) = (Vec::new(), 0, 0);
    let frame = |from, threads| HostMsg::Threads { document: document.to_owned(), revision, from, total, threads };
    for (at, thread) in threads.into_iter().enumerate() {
        let bytes = serde_json::to_vec(&thread).map_or(0, |json| json.len());
        if !part.is_empty() && size + bytes > FRAME_BUDGET {
            frames.push(frame(from, std::mem::take(&mut part)));
            (from, size) = (at, 0);
        }
        size += bytes;
        part.push(thread);
    }
    frames.push(frame(from, part));
    frames
}

#[cfg(test)]
#[path = "threads_tests.rs"]
mod tests;
