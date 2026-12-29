//! The threads people of a share write on its documents: who may do what, the limits, and what a send to the agent holds. Memory and rules
//! only, with no network and no disk. They live as long as the share does.
//!
//! Every request names its author as the daemon knows it (`Who`), never as a message says it. A thread the author may not see answers as one
//! that is not there.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use ::share::wire::{DiffSpan, GuestId, HostMsg, MAX_QUOTE_CHARS, MAX_THREAD_BYTES, MAX_THREAD_COMMENTS, Thread, ThreadAuthor, ThreadComment, ThreadHead, ThreadRefused, clean_comment};
use gitdiff::RowKind;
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
    pub(super) fn guest(&self) -> Option<u8> {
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

/// What a thread is on: a document of the share, by its path in the project, or a file of the shared diff, by its path in the checkout.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Board {
    Document(String),
    Diff(String),
}

impl Board {
    pub(super) fn path(&self) -> &str {
        let (Board::Document(path) | Board::Diff(path)) = self;
        path
    }

    pub(super) fn document(&self) -> Option<&str> {
        match self {
            Board::Document(path) => Some(path),
            Board::Diff(_) => None,
        }
    }
}

/// What one send covers: the threads of one document, or of the whole diff.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum SendBoard {
    Document(String),
    Diff,
}

impl SendBoard {
    pub(super) fn of(board: &Board) -> SendBoard {
        match board {
            Board::Document(path) => SendBoard::Document(path.clone()),
            Board::Diff(_) => SendBoard::Diff,
        }
    }

    fn holds(&self, board: &Board) -> bool {
        match (self, board) {
            (SendBoard::Document(path), Board::Document(other)) => path == other,
            (SendBoard::Diff, Board::Diff(_)) => true,
            _ => false,
        }
    }

    /// The words a card and the host's windows use for it. An older app reads a send of the diff as one of a document with this name.
    pub(super) fn label(&self) -> String {
        match self {
            SendBoard::Document(path) => path.clone(),
            SendBoard::Diff => "the diff".to_owned(),
        }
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
    /// The rows of the diff the thread is on. None on a document.
    span: Option<DiffSpan>,
    /// The kind of each row of `quote` on the diff, for the agent's text. Empty on a document.
    kinds: Vec<RowKind>,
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
            span: self.span,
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
    pub(super) board: Board,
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
    /// The rows of a thread on the diff, which `quote` holds.
    pub(super) span: Option<DiffSpan>,
    /// The kind of each of those rows. Empty on a document.
    pub(super) kinds: Vec<RowKind>,
}

/// Finds the passage a guest or the host named in the text of the file. A very long one is cut: it only has to be found again.
pub(super) fn place(text: &str, quote: &str, line: u32) -> Result<Place, ThreadRefused> {
    let found = Passages::new(text).find(quote, line).ok_or(ThreadRefused::DocumentChanged)?;
    Ok(Place { quote: found.text.chars().take(MAX_QUOTE_CHARS).collect(), line: found.line, span: None, kinds: Vec::new() })
}

/// The passage a thread is on, to be looked for in a new text of the file.
pub(super) struct Quote {
    pub(super) thread: String,
    pub(super) quote: String,
    pub(super) line: u32,
    pub(super) span: Option<DiffSpan>,
}

/// Where a thread is in a new text of its file: its line, and on the diff its rows and their kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Spot {
    pub(super) line: u32,
    pub(super) span: Option<DiffSpan>,
    pub(super) kinds: Vec<RowKind>,
}

/// Where each thread is now, by its id. None for one that is not there.
pub(super) type Found = HashMap<String, Option<Spot>>;

/// The line each passage is on in `text`, by the thread's id. None for one that is not there.
pub(super) fn find_again(text: &str, quotes: Vec<Quote>) -> Found {
    let passages = Passages::new(text);
    quotes.into_iter().map(|Quote { thread, quote, line, .. }| (thread, passages.find(&quote, line).map(|passage| Spot { line: passage.line, span: None, kinds: Vec::new() }))).collect()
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
    pub(super) board: SendBoard,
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
    /// Whether the share shows `board` now. A send holds no thread of a file that left the diff or is held back: nobody reads it.
    pub(super) shown: &'a dyn Fn(&Board) -> bool,
}

impl Scope<'_> {
    fn takes_all_of(&self, thread: &Held) -> bool {
        thread.live().all(|comment| comment.by.guest().is_none_or(self.takes))
    }
}

/// What the text for the agent calls the document, or the diff.
pub(super) struct Named<'a> {
    pub(super) board: &'a SendBoard,
    /// The file on this computer, when it is known.
    pub(super) file: Option<&'a str>,
}

#[derive(Default)]
pub(super) struct Threads {
    by_board: BTreeMap<Board, Vec<Held>>,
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
        self.by_board.clear();
    }

    pub(super) fn knows(&self, id: &str) -> bool {
        self.all().any(|thread| thread.id == id)
    }

    pub(super) fn boards(&self) -> impl Iterator<Item = &Board> {
        self.by_board.keys()
    }

    fn all(&self) -> impl Iterator<Item = &Held> {
        self.by_board.values().flatten()
    }

    fn find(&mut self, who: &Who, id: &str) -> Result<(&Board, &mut Held), ThreadRefused> {
        self.by_board.iter_mut().find_map(|(board, threads)| threads.iter_mut().find(|thread| thread.id == id && thread.seq >= who.sees_from).map(|thread| (board, thread))).ok_or(ThreadRefused::Gone)
    }

    /// The document or diff file of thread `id`, for one who may see the thread.
    pub(super) fn board_of(&self, who: &Who, id: &str) -> Result<Board, ThreadRefused> {
        let on = |threads: &Vec<Held>| threads.iter().any(|thread| thread.id == id && thread.seq >= who.sees_from);
        self.by_board.iter().find(|(_, threads)| on(threads)).map(|(board, _)| board.clone()).ok_or(ThreadRefused::Gone)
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

    pub(super) fn start(&mut self, who: &Who, id: String, board: &Board, place: Place, text: &str, now: u64) -> Result<Change, ThreadRefused> {
        let text = clean_comment(text).ok_or(ThreadRefused::TooLong)?;
        self.has_room(&who.by, 2 * COST + place.quote.len() + text.len(), true)?;
        let revision = self.next(now);
        let mut thread = Held {
            id,
            seq: self.started,
            quote: place.quote,
            line: place.line,
            span: place.span,
            kinds: place.kinds,
            outdated: false,
            by: who.by.clone(),
            resolved_by: None,
            comments: Vec::new(),
            made: 0,
            revision,
            sent: 0,
        };
        self.started += 1;
        let comment = thread.write(who.by.clone(), text, now, revision);
        let change = Change { board: board.clone(), seq: thread.seq, thread: thread.id.clone(), now: Some((thread.head(), Some(comment))) };
        self.by_board.entry(board.clone()).or_default().push(thread);
        Ok(change)
    }

    /// Changes thread `id` by `act`, which answers the comment that moved. The revision moves only when `act` did not refuse.
    fn change(&mut self, who: &Who, id: &str, now: u64, act: impl FnOnce(&mut Held, u64) -> Result<Option<ThreadComment>, ThreadRefused>) -> Result<Change, ThreadRefused> {
        let revision = now.max(self.revision + 1);
        let (board, thread) = self.find(who, id)?;
        let comment = act(thread, revision)?;
        thread.revision = revision;
        let change = Change { board: board.clone(), seq: thread.seq, thread: id.to_owned(), now: Some((thread.head(), comment)) };
        self.revision = revision;
        Ok(change)
    }

    pub(super) fn reply(&mut self, who: &Who, id: &str, text: &str, now: u64) -> Result<Change, ThreadRefused> {
        self.board_of(who, id)?;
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
        let threads = self.by_board.get_mut(&change.board).expect("the thread was just changed");
        threads.retain(|thread| thread.id != id || thread.live().next().is_some());
        if !threads.iter().any(|thread| thread.id == id) {
            change.now = None;
        }
        if threads.is_empty() {
            self.by_board.remove(&change.board);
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

    /// The passage of each thread on `board`, for `find_again` or `diff_threads::find_rows`.
    pub(super) fn quotes(&self, board: &Board) -> Vec<Quote> {
        self.by_board.get(board).into_iter().flatten().map(|thread| Quote { thread: thread.id.clone(), quote: thread.quote.clone(), line: thread.line, span: thread.span }).collect()
    }

    /// Each thread of `found` moves to where its passage is now, or is outdated when it is nowhere. Answers the ones that moved.
    pub(super) fn place_at(&mut self, board: &Board, found: &Found, now: u64) -> Vec<Change> {
        let mut revision = self.revision;
        let Some(threads) = self.by_board.get_mut(board) else { return Vec::new() };
        let mut changes = Vec::new();
        for thread in threads {
            let Some(found) = found.get(&thread.id) else { continue };
            let (line, span, outdated) = match found {
                Some(spot) => {
                    // The kinds only shape the agent's text, which a send writes as they are then: no revision, so guests hear nothing.
                    if !spot.kinds.is_empty() {
                        thread.kinds.clone_from(&spot.kinds);
                    }
                    (spot.line, spot.span.or(thread.span), false)
                }
                None => (thread.line, thread.span, true),
            };
            if (thread.line, thread.span, thread.outdated) == (line, span, outdated) {
                continue;
            }
            revision = now.max(revision + 1);
            (thread.line, thread.span, thread.outdated, thread.revision) = (line, span, outdated, revision);
            changes.push(Change { board: board.clone(), seq: thread.seq, thread: thread.id.clone(), now: Some((thread.head(), None)) });
        }
        self.revision = revision;
        changes
    }

    /// The document or folder at `from` is at `to` now, and the threads with it.
    pub(super) fn moved(&mut self, from: &str, to: &str) {
        let moving = self.by_board.keys().filter_map(|board| Some((board.clone(), path_after(board.document()?, from, to)?))).collect::<Vec<_>>();
        for (board, after) in moving {
            let threads = self.by_board.remove(&board).unwrap_or_default();
            self.by_board.entry(Board::Document(after)).or_default().extend(threads);
        }
    }

    /// The threads of `board` one who sees from thread `sees_from` on may read, oldest first, and the highest revision among them.
    pub(super) fn list(&self, board: &Board, sees_from: u64) -> (Vec<Thread>, u64) {
        let threads: Vec<Thread> = self.seen(board, sees_from).map(Held::on_the_wire).collect();
        let revision = threads.iter().map(|thread| thread.head.revision).max().unwrap_or(0);
        (threads, revision)
    }

    fn seen(&self, board: &Board, sees_from: u64) -> impl Iterator<Item = &Held> {
        self.by_board.get(board).into_iter().flatten().filter(move |thread| thread.seq >= sees_from)
    }

    /// The threads a send of `board` can hold, by board and then oldest first. `written` orders a send of the diff by line.
    fn seen_in<'a>(&'a self, board: &'a SendBoard, scope: &'a Scope) -> impl Iterator<Item = (&'a Board, &'a Held)> {
        self.by_board
            .iter()
            .filter(move |(on, _)| board.holds(on) && (scope.shown)(on))
            .flat_map(move |(on, threads)| threads.iter().filter(move |thread| thread.seq >= scope.sees_from).map(move |thread| (on, thread)))
    }

    /// What a send of the document's open threads holds: the ones with something new, but none that changed after `seen`, the revision the
    /// sender's window showed.
    pub(super) fn to_send(&self, named: &Named, seen: u64, scope: &Scope) -> Result<Sending, ThreadRefused> {
        let news: Vec<(&Board, &Held)> = self.seen_in(named.board, scope).filter(|(_, thread)| thread.resolved_by.is_none() && thread.has_news()).collect();
        let ready: Vec<(&Board, &Held)> = news.iter().copied().filter(|(_, thread)| thread.revision <= seen && !scope.under_way.contains(&thread.id) && scope.takes_all_of(thread)).collect();
        written(named, ready).ok_or(if news.iter().any(|(_, thread)| scope.under_way.contains(&thread.id)) { ThreadRefused::AlreadyWaiting } else { ThreadRefused::NothingNew })
    }

    /// `sending` with the words as they are now, without the threads that no longer belong in it. With `as_seen` a thread that has words from
    /// after the send is left out too: nobody reads the text again before it goes. None when nothing is left.
    pub(super) fn write_again(&self, sending: &Sending, named: &Named, as_seen: bool, scope: &Scope) -> Option<Sending> {
        let still = |sent: &Sent| {
            let (board, thread) = self.seen_in(named.board, scope).find(|(_, thread)| thread.id == sent.id)?;
            let unread = as_seen && thread.live().any(|comment| comment.words > sent.revision);
            (thread.resolved_by.is_none() && thread.has_news() && scope.takes_all_of(thread) && !unread).then_some((board, thread))
        };
        written(named, sending.threads.iter().filter_map(still).collect())
    }

    /// Whether every comment that `sending` holds is still there and may still go.
    pub(super) fn still_holds(&self, sending: &Sending, scope: &Scope) -> bool {
        sending.threads.iter().all(|sent| {
            let thread = self.by_board.iter().filter(|(on, _)| (scope.shown)(on)).flat_map(|(_, threads)| threads).find(|thread| thread.id == sent.id);
            thread.is_some_and(|thread| sent.comments.iter().all(|id| thread.live().any(|comment| comment.id == *id && comment.by.guest().is_none_or(scope.takes))))
        })
    }

    /// The agent got `sending`, or with `got` false it did not after all and the threads can be sent again.
    pub(super) fn sent(&mut self, sending: &Sending, got: bool, now: u64) -> Vec<Change> {
        let mut revision = self.revision;
        let mut changes = Vec::new();
        for (board, threads) in &mut self.by_board {
            for thread in threads {
                let Some(sent) = sending.threads.iter().find(|sent| sent.id == thread.id) else { continue };
                revision = now.max(revision + 1);
                thread.sent = if got { thread.sent.max(sent.revision) } else { thread.sent.min(sent.before) };
                thread.revision = revision;
                changes.push(Change { board: board.clone(), seq: thread.seq, thread: thread.id.clone(), now: Some((thread.head(), None)) });
            }
        }
        self.revision = revision;
        changes
    }
}

/// A send of the diff goes by file, then by line, as a review reads; a document's goes oldest first.
fn written(named: &Named, mut threads: Vec<(&Board, &Held)>) -> Option<Sending> {
    if *named.board == SendBoard::Diff {
        threads.sort_by_key(|(board, thread)| (board.path().to_owned(), thread.line, thread.seq));
    }
    let piece = |(board, thread): &(&Board, &Held)| Piece {
        id: thread.id.clone(),
        path: board.path().to_owned(),
        line: thread.line,
        span: thread.span,
        kinds: thread.kinds.clone(),
        outdated: thread.outdated,
        quote: thread.quote.clone(),
        comments: thread.live().map(|comment| (comment.by.clone(), comment.text.clone())).collect(),
    };
    let (text, count) = thread_text::write(named, threads.iter().map(piece));
    let threads = threads
        .into_iter()
        .take(count)
        .map(|(_, thread)| Sent { id: thread.id.clone(), revision: thread.revision, before: thread.sent, comments: thread.live().map(|comment| comment.id.clone()).collect() })
        .collect();
    (count > 0).then(|| Sending { board: named.board.clone(), text, threads })
}

/// The threads of `board` as frames that each stay under the budget, under `document`, the id the guest knows it by. No threads are one frame.
pub(super) fn frames(threads: &SharedThreads, document: &str, board: &Board, sees_from: u64) -> Vec<HostMsg> {
    let (threads, revision) = threads.held().list(board, sees_from);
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
