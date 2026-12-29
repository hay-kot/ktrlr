//! The comment threads on the documents this guest has open, as the host tells of them, and what a person here does with them. The host is a
//! stranger's machine: names, texts and ids are held to the limits an honest host keeps. The host decides every request.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;

use ::share::wire::{
    Can, GuestMsg, MAX_DIFF_SPAN_ROWS, MAX_QUOTE_CHARS, MAX_THREAD_BYTES, MAX_THREAD_COMMENTS, MAX_THREADS, SharePart, Thread, ThreadAuthor, ThreadComment, ThreadHead, ThreadRefused, clean_chat_text,
    clean_comment, clean_name, valid_diff_version, valid_document_id, valid_thread_id,
};
use ktrlr_ops::agent::share::JoinedState;
use ktrlr_ops::agent::share_threads::{JoinedSend, JoinedSendState, JoinedThreadAct, JoinedThreadDone, JoinedThreadIn, JoinedThreads, JoinedThreadsIn, ThreadView};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::LOCAL_MACHINE as LOCAL;

use super::chat::Rate;
use super::guest::{Applied, Event, Joined, not_found};
use super::ops::{conflict, own_id};
use super::thread_ops::{refused, span_of, thread_view};
use super::threads::quote_fits;
use crate::Inner;

/// What the threads of one joined share may weigh together, in bytes. An honest host's limits come to less.
const MAX_HELD: usize = 16 * 1024 * 1024;

/// The requests this guest makes in `chat::RATE_WINDOW_MS`: a few under what the host takes, because each side counts on its own clock.
const REQUESTS_IN_WINDOW: usize = 10;

/// How long a request waits for the host's answer.
const ANSWER_WAIT: Duration = Duration::from_secs(10);

/// Sends whose outcome is kept: one for each document that can be open.
const KEPT_SENDS: usize = ::share::wire::MAX_OPEN_DOCUMENTS;

#[derive(Clone, Debug)]
pub(crate) struct HeldThread {
    thread: Arc<Thread>,
    bytes: usize,
}

impl HeldThread {
    fn of(thread: Thread) -> HeldThread {
        let author = |by: &ThreadAuthor| by.name.len();
        let head = &thread.head;
        let comments: usize = thread.comments.iter().map(|c| size_of::<ThreadComment>() + c.id.len() + author(&c.by) + c.text.len()).sum();
        let bytes = size_of::<HeldThread>() + size_of::<Thread>() + head.id.len() + head.quote.len() + author(&head.by) + head.resolved_by.as_ref().map_or(0, author) + comments;
        HeldThread { thread: Arc::new(thread), bytes }
    }
}

pub(super) fn weight(threads: &[HeldThread]) -> usize {
    threads.iter().map(|held| held.bytes).sum()
}

/// The threads of one open document, or of one file of the diff.
#[derive(Debug, Default)]
pub(super) struct OnDocument {
    /// The host's list came on the link that runs now.
    listed: bool,
    revision: u64,
    threads: Vec<HeldThread>,
}

#[cfg(test)]
impl OnDocument {
    pub(super) fn threads_for_test(&self) -> Vec<Thread> {
        self.threads.iter().map(|held| (*held.thread).clone()).collect()
    }
}

/// What a send takes: the threads of one document, or of the whole diff.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SendOn {
    Document(String),
    Diff,
}

impl SendOn {
    fn applied(&self) -> Applied {
        match self {
            SendOn::Document(document) => Applied::Threads(document.clone()),
            SendOn::Diff => Applied::DiffThreads,
        }
    }
}

struct Send {
    req: String,
    on: SendOn,
    state: JoinedSendState,
    why: Option<ThreadRefused>,
    /// The link was lost since: whether it still waits shows once the host tells of it again.
    unsure: bool,
}

type Answer = Result<(), ThreadRefused>;

/// What this guest asked of the host about threads.
#[derive(Default)]
pub(super) struct Requests {
    /// Dropped with no answer when the link or the share ends.
    waiting: HashMap<String, SyncSender<Answer>>,
    sends: Vec<Send>,
    rate: Rate,
}

fn author(by: ThreadAuthor) -> ThreadAuthor {
    let guest = by.guest.filter(|_| !by.agent);
    let nobody = match (by.agent, &guest) {
        (true, _) => "the agent",
        (false, Some(_)) => "a guest",
        (false, None) => "the host",
    };
    ThreadAuthor { guest, name: clean_name(&by.name).unwrap_or_else(|| nobody.to_owned()), agent: by.agent }
}

/// A head as this guest keeps it. The quote of a thread on the diff is rows, so it keeps up to `MAX_DIFF_SPAN_ROWS` line breaks; a document's
/// quote is held as a chat line is.
fn head(head: ThreadHead) -> Option<ThreadHead> {
    if !valid_thread_id(&head.id) || head.span.is_some_and(|span| !span.valid()) {
        return None;
    }
    let quote = match head.span {
        None => clean_chat_text(&head.quote),
        Some(_) => head.quote.split('\n').take(MAX_DIFF_SPAN_ROWS).map(|row| clean_chat_text(row).replace('\n', " ")).collect::<Vec<_>>().join("\n"),
    };
    let quote: String = quote.chars().take(MAX_QUOTE_CHARS).collect();
    Some(ThreadHead { quote, by: author(head.by), resolved_by: head.resolved_by.map(author), ..head })
}

fn comment(comment: ThreadComment) -> Option<ThreadComment> {
    let text = if comment.deleted { String::new() } else { clean_comment(&comment.text)? };
    valid_thread_id(&comment.id).then(|| ThreadComment { text, by: author(comment.by), ..comment })
}

fn fits(comments: &[ThreadComment]) -> bool {
    comments.len() <= MAX_THREAD_COMMENTS && comments.iter().map(|c| c.text.len()).sum::<usize>() <= MAX_THREAD_BYTES
}

fn thread(thread: Thread) -> Option<HeldThread> {
    let head = head(thread.head)?;
    // Not `collect`: it reuses the room of the host's list, which can be a whole frame long.
    let mut comments: Vec<ThreadComment> = Vec::new();
    for one in thread.comments.into_iter().take(MAX_THREAD_COMMENTS).filter_map(comment) {
        if !comments.iter().any(|held| held.id == one.id) {
            comments.push(one);
        }
    }
    (!comments.is_empty() && fits(&comments)).then(|| HeldThread::of(Thread { head, comments }))
}

/// A list the host is still sending.
pub(super) struct Listing {
    document: String,
    revision: u64,
    total: usize,
    seen: usize,
    bytes: usize,
    ids: HashSet<String>,
    threads: Vec<HeldThread>,
}

/// Takes one frame of a document's threads into `pending`, and answers the whole list once its last frame came. A frame that does not
/// continue the pending list ends it: the host sends lists whole and in order.
pub(super) fn take_frame(pending: &mut Option<Listing>, document: String, revision: u64, from: usize, total: usize, threads: Vec<Thread>) -> Option<Event> {
    let mut listing = match pending.take() {
        _ if from == 0 => Listing { document, revision, total, seen: 0, bytes: 0, ids: HashSet::new(), threads: Vec::new() },
        Some(listing) if listing.document == document && listing.seen == from && listing.total == total && listing.revision == revision => listing,
        _ => return None,
    };
    if !valid_document_id(&listing.document) || total > MAX_THREADS || threads.len() > total - listing.seen || (threads.is_empty() && total > 0) {
        return None;
    }
    listing.seen += threads.len();
    for held in threads.into_iter().filter_map(thread) {
        listing.bytes += held.bytes;
        if listing.bytes > MAX_HELD {
            return None;
        }
        if listing.ids.insert(held.thread.head.id.clone()) {
            listing.threads.push(held);
        }
    }
    if listing.seen < total {
        *pending = Some(listing);
        return None;
    }
    Some(Event::Threads { document: listing.document, revision: listing.revision, threads: listing.threads })
}

/// A changed thread as an event, or none for one no honest host sends.
pub(super) fn changed_event(document: String, changed: ThreadHead, new: Option<ThreadComment>) -> Option<Event> {
    let new = match new {
        Some(new) => Some(comment(new)?),
        None => None,
    };
    Some(Event::ThreadChanged { document, head: Box::new(head(changed)?), comment: new.map(Box::new) })
}

/// `comments` with `new` put where it belongs. A deleted comment goes, but for the first while others answer it.
fn put(comments: &mut Vec<ThreadComment>, new: ThreadComment) {
    match comments.iter().position(|held| held.id == new.id) {
        Some(at) if new.deleted && (at > 0 || comments.len() == 1) => {
            comments.remove(at);
        }
        Some(at) => comments[at] = new,
        None if new.deleted => {}
        None => comments.push(new),
    }
}

impl Joined {
    /// The host forgot what this guest had open, and tells again of the sends that still wait.
    pub(super) fn threads_welcomed(&mut self) {
        for opened in self.documents.opened_mut() {
            opened.threads.listed = false;
        }
        self.requests.sends.iter_mut().filter(|send| send.state != JoinedSendState::Refused).for_each(|send| send.unsure = true);
    }

    /// The requests that wait get no answer any more.
    pub(super) fn forget_requests(&mut self) {
        self.requests.waiting.clear();
    }

    /// The threads frames about `document` change: of a file the diff lists once this guest reads the diff, else of an open document.
    /// `make` starts the threads of a file of the diff that had none: the host tells of its first thread with a change alone.
    fn board(&mut self, document: &str, make: bool) -> Option<(&mut OnDocument, bool)> {
        if self.diff.reads && self.diff.lists(document) {
            if make {
                return Some((self.diff.threads.entry(document.to_owned()).or_insert_with(|| OnDocument { listed: true, ..OnDocument::default() }), true));
            }
            return self.diff.threads.get_mut(document).map(|on| (on, true));
        }
        self.documents.opened_mut().find(|opened| opened.id == document).map(|opened| (&mut opened.threads, false))
    }

    fn held_threads(&mut self) -> usize {
        let documents: usize = self.documents.opened_mut().map(|opened| weight(&opened.threads.threads)).sum();
        documents + self.diff.threads.values().map(|on| weight(&on.threads)).sum::<usize>()
    }

    fn applied(document: String, diff: bool) -> Applied {
        if diff { Applied::DiffThreads } else { Applied::Threads(document) }
    }

    pub(super) fn threads_listed(&mut self, document: String, revision: u64, threads: Vec<HeldThread>) -> Applied {
        let held = self.held_threads();
        let Some((on, diff)) = self.board(&document, true) else { return Applied::Ignored };
        if held - weight(&on.threads) + weight(&threads) > MAX_HELD {
            return Applied::Ignored;
        }
        *on = OnDocument { listed: true, revision, threads };
        Self::applied(document, diff)
    }

    pub(super) fn thread_changed(&mut self, document: String, head: ThreadHead, comment: Option<ThreadComment>) -> Applied {
        let held = self.held_threads();
        let Some((on, diff)) = self.board(&document, true) else { return Applied::Ignored };
        if !on.listed || head.revision <= on.revision {
            return Applied::Ignored;
        }
        let at = on.threads.iter().position(|held| held.thread.head.id == head.id);
        let mut comments = at.map(|at| on.threads[at].thread.comments.clone()).unwrap_or_default();
        if let Some(comment) = comment {
            put(&mut comments, comment);
        }
        if comments.is_empty() || !fits(&comments) || (at.is_none() && on.threads.len() >= MAX_THREADS) {
            return Applied::Ignored;
        }
        let revision = head.revision;
        let new = HeldThread::of(Thread { head, comments });
        if held + new.bytes > MAX_HELD {
            return Applied::Ignored;
        }
        match at {
            Some(at) => on.threads[at] = new,
            None => on.threads.push(new),
        }
        on.revision = revision;
        Self::applied(document, diff)
    }

    pub(super) fn thread_gone(&mut self, document: String, thread: &str) -> Applied {
        let Some((on, diff)) = self.board(&document, false) else { return Applied::Ignored };
        let before = on.threads.len();
        on.threads.retain(|held| held.thread.head.id != thread);
        if on.threads.len() == before { Applied::Ignored } else { Self::applied(document, diff) }
    }

    pub(super) fn thread_answered(&mut self, req: &str, waiting: bool, why: Option<ThreadRefused>) -> Applied {
        if let Some(asker) = self.requests.waiting.remove(req) {
            let _ = asker.try_send(why.map_or(Ok(()), Err));
            return Applied::Ignored;
        }
        let Some(at) = self.requests.sends.iter().position(|send| send.req == req) else { return Applied::Ignored };
        let send = &mut self.requests.sends[at];
        let applied = send.on.applied();
        send.unsure = false;
        match (waiting, why) {
            (true, _) => send.state = JoinedSendState::Waiting,
            (false, Some(why)) => (send.state, send.why) = (JoinedSendState::Refused, Some(why)),
            (false, None) => {
                self.requests.sends.remove(at);
            }
        }
        applied
    }

    /// Request `req` never went out: the link was down.
    pub(super) fn thread_unsent(&mut self, req: &str) -> Applied {
        self.requests.waiting.remove(req);
        let Some(at) = self.requests.sends.iter().position(|send| send.req == req) else { return Applied::Ignored };
        self.requests.sends.remove(at).on.applied()
    }

    /// The frame for `input` and the document or file it is about, or why the host would refuse it.
    fn thread_frame(&mut self, input: &JoinedThreadIn, now: u64) -> Result<(String, GuestMsg), RpcError> {
        if self.state() != JoinedState::Live {
            return Err(conflict("the share is not live, so nothing can be sent now").hint("wait until the host lets you in, or until the link is back"));
        }
        let sends = matches!(input.act, JoinedThreadAct::Send | JoinedThreadAct::SendDiff);
        let (needs, cannot) = if sends { (Can::SendThreads, "send comments to the agent") } else { (Can::Comment, "comment") };
        if !self.can(needs) {
            return Err(conflict(format!("you cannot {cannot} in this share")).hint("the host sets what a guest may do: share.role; an older host has no comments"));
        }
        match input.act {
            JoinedThreadAct::StartDiff => return self.start_diff_frame(input, now),
            JoinedThreadAct::SendDiff => return self.send_diff_frame(input, now),
            _ => {}
        }
        let thread = input.thread.clone().unwrap_or_default();
        let of_thread = |opened: &&mut super::joined_documents::Opened| opened.threads.threads.iter().any(|held| held.thread.head.id == thread);
        let on_document = matches!(input.act, JoinedThreadAct::Start | JoinedThreadAct::Send);
        let on_diff = (!on_document).then(|| self.diff.threads.iter().find(|(_, on)| on.threads.iter().any(|held| held.thread.head.id == thread)).map(|(id, _)| id.clone())).flatten();
        let (document, revision) = match on_diff {
            Some(file) => (file, 0),
            None => {
                let found = if on_document { self.documents.opened_mut().find(|opened| Some(&opened.id) == input.document.as_ref()) } else { self.documents.opened_mut().find(of_thread) };
                let Some(opened) = found else {
                    let what = if on_document { "the document is not open here" } else { "no open document or file of the diff has this thread" };
                    return Err(RpcError::new(ErrorKind::NotFound, what).hint("read the document with share.joined_document first"));
                };
                if !opened.threads.listed {
                    return Err(conflict("the comments of this document have not come yet").hint("try again in a moment"));
                }
                (opened.id.clone(), opened.threads.revision)
            }
        };
        let text = input.text.clone().unwrap_or_default();
        let quote = input.quote.clone().unwrap_or_default();
        let writes = matches!(input.act, JoinedThreadAct::Start | JoinedThreadAct::Reply | JoinedThreadAct::Edit);
        if (writes && clean_comment(&text).is_none()) || (input.act == JoinedThreadAct::Start && !quote_fits(&quote)) {
            return Err(refused(ThreadRefused::TooLong));
        }
        let comment = input.comment.clone().unwrap_or_default();
        if matches!(input.act, JoinedThreadAct::Edit | JoinedThreadAct::Delete) && !valid_thread_id(&comment) {
            return Err(super::guest::invalid("give the comment's id"));
        }
        if input.act == JoinedThreadAct::Send && self.send_waits(&SendOn::Document(document.clone())) {
            return Err(refused(ThreadRefused::AlreadyWaiting));
        }
        if !self.requests.rate.allow(now, REQUESTS_IN_WINDOW) {
            return Err(refused(ThreadRefused::TooFast));
        }
        let req = ktrlr_kernel::random_id("tr-");
        let msg = match input.act {
            JoinedThreadAct::Start => GuestMsg::StartThread { req, document: document.clone(), quote, line: input.line, text },
            JoinedThreadAct::Reply => GuestMsg::Reply { req, thread, text },
            JoinedThreadAct::Edit => GuestMsg::EditComment { req, thread, comment, text },
            JoinedThreadAct::Delete => GuestMsg::DeleteComment { req, thread, comment },
            JoinedThreadAct::Resolve | JoinedThreadAct::Reopen => GuestMsg::ResolveThread { req, thread, resolved: input.act == JoinedThreadAct::Resolve },
            JoinedThreadAct::Send => GuestMsg::SendThreads { req, document: document.clone(), seen: input.seen.unwrap_or(revision) },
            JoinedThreadAct::StartDiff | JoinedThreadAct::SendDiff => unreachable!("handled above"),
        };
        Ok((document, msg))
    }

    fn diff_shown(&self) -> Result<(), RpcError> {
        if self.parts.contains(&SharePart::Diff) { Ok(()) } else { Err(conflict("the host shares no diff")) }
    }

    fn start_diff_frame(&mut self, input: &JoinedThreadIn, now: u64) -> Result<(String, GuestMsg), RpcError> {
        self.diff_shown()?;
        let file = input.file.clone().unwrap_or_default();
        if !self.diff.lists(&file) {
            return Err(RpcError::new(ErrorKind::NotFound, "the diff lists no such file").hint("share.joined_diff lists them"));
        }
        let version = input.diff_version.clone().unwrap_or_default();
        if !valid_diff_version(&version) {
            return Err(super::guest::invalid("give the version share.joined_diff_files gave for the file"));
        }
        let span = span_of(input.start, input.end).ok_or_else(|| super::guest::invalid("give the first row in start"))?;
        let text = input.text.clone().unwrap_or_default();
        if clean_comment(&text).is_none() {
            return Err(refused(ThreadRefused::TooLong));
        }
        if !self.requests.rate.allow(now, REQUESTS_IN_WINDOW) {
            return Err(refused(ThreadRefused::TooFast));
        }
        let req = ktrlr_kernel::random_id("tr-");
        Ok((file.clone(), GuestMsg::StartDiffThread { req, file, version, start: span.start, end: span.end, text }))
    }

    fn send_diff_frame(&mut self, input: &JoinedThreadIn, now: u64) -> Result<(String, GuestMsg), RpcError> {
        self.diff_shown()?;
        if self.send_waits(&SendOn::Diff) {
            return Err(refused(ThreadRefused::AlreadyWaiting));
        }
        if !self.requests.rate.allow(now, REQUESTS_IN_WINDOW) {
            return Err(refused(ThreadRefused::TooFast));
        }
        let seen = input.seen.unwrap_or_else(|| self.diff.threads.values().map(|on| on.revision).max().unwrap_or(0));
        Ok((String::new(), GuestMsg::SendDiffThreads { req: ktrlr_kernel::random_id("tr-"), seen }))
    }

    #[cfg(test)]
    pub(super) fn thread_frame_for_test(&mut self, input: &JoinedThreadIn) -> Result<(String, GuestMsg), RpcError> {
        self.thread_frame(input, 0)
    }

    fn send_waits(&self, on: &SendOn) -> bool {
        self.requests.sends.iter().any(|send| send.on == *on && !send.unsure && send.state != JoinedSendState::Refused)
    }

    fn keep_send(&mut self, req: String, on: SendOn) {
        self.requests.sends.retain(|send| send.on != on);
        if self.requests.sends.len() >= KEPT_SENDS {
            self.requests.sends.remove(0);
        }
        self.requests.sends.push(Send { req, on, state: JoinedSendState::Sending, why: None, unsure: false });
    }
}

/// `share.joined_threads`.
pub(super) fn read(inner: &Inner, input: &JoinedThreadsIn) -> Result<JoinedThreads, RpcError> {
    let id = own_id(&input.joined);
    let on = if input.diff { SendOn::Diff } else { SendOn::Document(input.document.clone()) };
    let (listed, revision, threads, send) = {
        let mut state = inner.state();
        let joined = state.shares.joined.get_mut(id).ok_or_else(|| not_found(id))?;
        let send = joined.requests.sends.iter().find(|send| send.on == on && !send.unsure);
        let send = send.map(|send| JoinedSend { state: send.state, why: send.why.and_then(|why| serde_json::to_value(why).ok()?.as_str().map(str::to_owned)) });
        if input.diff {
            let held = &joined.diff;
            let threads: Vec<(Option<String>, HeldThread)> = held.threads.iter().flat_map(|(file, on)| on.threads.iter().map(|held| (Some(file.clone()), held.clone()))).collect();
            (held.reads, held.threads.values().map(|on| on.revision).max().unwrap_or(0), threads, send)
        } else {
            let on = joined.documents.opened_mut().find(|opened| opened.id == input.document).map(|opened| &opened.threads);
            on.map_or((false, 0, Vec::new(), None), |on| (on.listed, on.revision, on.threads.iter().map(|held| (None, held.clone())).collect(), send))
        }
    };
    let threads = threads.into_iter().map(|(file, held)| ThreadView { file, ..thread_view(Arc::unwrap_or_clone(held.thread)) }).collect();
    let document = if input.diff { String::new() } else { input.document.clone() };
    Ok(JoinedThreads { joined: id.to_owned(), machine: LOCAL.to_owned(), document, diff: input.diff, listed, revision, threads, send })
}

/// `share.joined_thread`: asks the host and waits for its answer with no lock held. A send answers at once, since the host may leave it as a card.
pub(super) fn act(inner: &Inner, input: &JoinedThreadIn) -> Result<JoinedThreadDone, RpcError> {
    let id = own_id(&input.joined).to_owned();
    let (document, answer) = {
        let mut state = inner.state();
        let now = state.shares.now();
        let joined = state.shares.joined.get_mut(&id).ok_or_else(|| not_found(&id))?;
        let (document, msg) = joined.thread_frame(input, now)?;
        let req = msg.thread_request().unwrap_or_default().to_owned();
        let answer = if matches!(input.act, JoinedThreadAct::Send | JoinedThreadAct::SendDiff) {
            let on = if input.act == JoinedThreadAct::SendDiff { SendOn::Diff } else { SendOn::Document(document.clone()) };
            joined.keep_send(req, on);
            None
        } else {
            let (asker, answer) = sync_channel(1);
            joined.requests.waiting.insert(req, asker);
            Some(answer)
        };
        joined.send(msg);
        (document, answer)
    };
    if let Some(answer) = answer {
        match answer.recv_timeout(ANSWER_WAIT) {
            Ok(Ok(())) => {}
            Ok(Err(ThreadRefused::Gone)) => return Err(RpcError::new(ErrorKind::NotFound, "the host no longer has this, or no longer shares it")),
            Ok(Err(why)) => return Err(refused(why)),
            Err(_) => return Err(conflict("the host did not answer, so this may not have arrived").hint("look at the thread before you try again")),
        }
    }
    Ok(JoinedThreadDone { joined: id, machine: LOCAL.to_owned(), document })
}

#[cfg(test)]
#[path = "joined_threads_tests.rs"]
mod tests;
