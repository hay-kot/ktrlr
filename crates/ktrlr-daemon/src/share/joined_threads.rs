//! The comment threads on the documents this guest has open, as the host tells of them, and what a person here does with them. The host is a
//! stranger's machine: names, texts and ids are held to the limits an honest host keeps. The host decides every request.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;

use ::share::wire::{
    Can, GuestMsg, MAX_QUOTE_CHARS, MAX_THREAD_BYTES, MAX_THREAD_COMMENTS, MAX_THREADS, Thread, ThreadAuthor, ThreadComment, ThreadHead, ThreadRefused, clean_chat_text, clean_comment, clean_name,
    valid_document_id, valid_thread_id,
};
use ktrlr_ops::agent::share::JoinedState;
use ktrlr_ops::agent::share_threads::{JoinedSend, JoinedSendState, JoinedThreadAct, JoinedThreadDone, JoinedThreadIn, JoinedThreads, JoinedThreadsIn};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::LOCAL_MACHINE as LOCAL;

use super::chat::Rate;
use super::guest::{Applied, Event, Joined, not_found};
use super::ops::{conflict, own_id};
use super::thread_ops::{refused, thread_view};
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

/// The threads of one open document.
#[derive(Debug, Default)]
pub(super) struct OnDocument {
    /// The host's list came on the link that runs now.
    listed: bool,
    revision: u64,
    threads: Vec<HeldThread>,
}

struct Send {
    req: String,
    document: String,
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

fn head(head: ThreadHead) -> Option<ThreadHead> {
    let quote: String = clean_chat_text(&head.quote).chars().take(MAX_QUOTE_CHARS).collect();
    valid_thread_id(&head.id).then(|| ThreadHead { quote, by: author(head.by), resolved_by: head.resolved_by.map(author), ..head })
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

    pub(super) fn threads_listed(&mut self, document: String, revision: u64, threads: Vec<HeldThread>) -> Applied {
        let others: usize = self.documents.opened_mut().filter(|opened| opened.id != document).map(|opened| weight(&opened.threads.threads)).sum();
        let Some(opened) = self.documents.opened_mut().find(|opened| opened.id == document) else { return Applied::Ignored };
        if others + weight(&threads) > MAX_HELD {
            return Applied::Ignored;
        }
        opened.threads = OnDocument { listed: true, revision, threads };
        Applied::Threads(document)
    }

    pub(super) fn thread_changed(&mut self, document: String, head: ThreadHead, comment: Option<ThreadComment>) -> Applied {
        let held: usize = self.documents.opened_mut().map(|opened| weight(&opened.threads.threads)).sum();
        let Some(on) = self.documents.opened_mut().find(|opened| opened.id == document).map(|opened| &mut opened.threads) else { return Applied::Ignored };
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
        Applied::Threads(document)
    }

    pub(super) fn thread_gone(&mut self, document: String, thread: &str) -> Applied {
        let Some(on) = self.documents.opened_mut().find(|opened| opened.id == document).map(|opened| &mut opened.threads) else { return Applied::Ignored };
        let before = on.threads.len();
        on.threads.retain(|held| held.thread.head.id != thread);
        if on.threads.len() == before { Applied::Ignored } else { Applied::Threads(document) }
    }

    pub(super) fn thread_answered(&mut self, req: &str, waiting: bool, why: Option<ThreadRefused>) -> Applied {
        if let Some(asker) = self.requests.waiting.remove(req) {
            let _ = asker.try_send(why.map_or(Ok(()), Err));
            return Applied::Ignored;
        }
        let Some(at) = self.requests.sends.iter().position(|send| send.req == req) else { return Applied::Ignored };
        let send = &mut self.requests.sends[at];
        let document = send.document.clone();
        send.unsure = false;
        match (waiting, why) {
            (true, _) => send.state = JoinedSendState::Waiting,
            (false, Some(why)) => (send.state, send.why) = (JoinedSendState::Refused, Some(why)),
            (false, None) => {
                self.requests.sends.remove(at);
            }
        }
        Applied::Threads(document)
    }

    /// Request `req` never went out: the link was down.
    pub(super) fn thread_unsent(&mut self, req: &str) -> Applied {
        self.requests.waiting.remove(req);
        let Some(at) = self.requests.sends.iter().position(|send| send.req == req) else { return Applied::Ignored };
        Applied::Threads(self.requests.sends.remove(at).document)
    }

    /// The frame for `input` and the document it is about, or why the host would refuse it.
    fn thread_frame(&mut self, input: &JoinedThreadIn, now: u64) -> Result<(String, GuestMsg), RpcError> {
        if self.state() != JoinedState::Live {
            return Err(conflict("the share is not live, so nothing can be sent now").hint("wait until the host lets you in, or until the link is back"));
        }
        let (needs, cannot) = if input.act == JoinedThreadAct::Send { (Can::SendThreads, "send comments to the agent") } else { (Can::Comment, "comment") };
        if !self.can(needs) {
            return Err(conflict(format!("you cannot {cannot} in this share")).hint("the host sets what a guest may do: share.role; an older host has no comments"));
        }
        let thread = input.thread.clone().unwrap_or_default();
        let of_thread = |opened: &&mut super::joined_documents::Opened| opened.threads.threads.iter().any(|held| held.thread.head.id == thread);
        let on_document = matches!(input.act, JoinedThreadAct::Start | JoinedThreadAct::Send);
        let found = if on_document { self.documents.opened_mut().find(|opened| Some(&opened.id) == input.document.as_ref()) } else { self.documents.opened_mut().find(of_thread) };
        let Some(opened) = found else {
            let what = if on_document { "the document is not open here" } else { "no open document has this thread" };
            return Err(RpcError::new(ErrorKind::NotFound, what).hint("read the document with share.joined_document first"));
        };
        if !opened.threads.listed {
            return Err(conflict("the comments of this document have not come yet").hint("try again in a moment"));
        }
        let (document, revision) = (opened.id.clone(), opened.threads.revision);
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
        if input.act == JoinedThreadAct::Send && self.requests.sends.iter().any(|send| send.document == document && !send.unsure && send.state != JoinedSendState::Refused) {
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
        };
        Ok((document, msg))
    }

    fn keep_send(&mut self, req: String, document: String) {
        self.requests.sends.retain(|send| send.document != document);
        if self.requests.sends.len() >= KEPT_SENDS {
            self.requests.sends.remove(0);
        }
        self.requests.sends.push(Send { req, document, state: JoinedSendState::Sending, why: None, unsure: false });
    }
}

/// `share.joined_threads`.
pub(super) fn read(inner: &Inner, input: &JoinedThreadsIn) -> Result<JoinedThreads, RpcError> {
    let id = own_id(&input.joined);
    let (listed, revision, threads, send) = {
        let mut state = inner.state();
        let joined = state.shares.joined.get_mut(id).ok_or_else(|| not_found(id))?;
        let send = joined.requests.sends.iter().find(|send| send.document == input.document && !send.unsure);
        let send = send.map(|send| JoinedSend { state: send.state, why: send.why.and_then(|why| serde_json::to_value(why).ok()?.as_str().map(str::to_owned)) });
        let on = joined.documents.opened_mut().find(|opened| opened.id == input.document).map(|opened| &opened.threads);
        on.map_or((false, 0, Vec::new(), None), |on| (on.listed, on.revision, on.threads.clone(), send))
    };
    let threads = threads.into_iter().map(|held| thread_view(Arc::unwrap_or_clone(held.thread))).collect();
    Ok(JoinedThreads { joined: id.to_owned(), machine: LOCAL.to_owned(), document: input.document.clone(), listed, revision, threads, send })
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
        let answer = if input.act == JoinedThreadAct::Send {
            joined.keep_send(req, document.clone());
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
