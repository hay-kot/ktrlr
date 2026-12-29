//! The host's ops on the comment threads of a share.

use std::sync::Arc;

use ::share::wire::{DiffPoint, DiffSide, DiffSpan, Thread, ThreadAuthor, ThreadRefused};
use ktrlr_ops::agent::share::{ShareDecider, ShareDeciderKind};
use ktrlr_ops::agent::share_threads::{
    CommentView, DocumentThreads, ShareCommentIn, ShareSendThreadsIn, ShareThreadOut, ShareThreadsIn, ShareThreadsOut, ShareThreadsSent, ThreadAuthorKind, ThreadBy, ThreadPoint, ThreadSide,
    ThreadSpan, ThreadView,
};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::LOCAL_MACHINE as LOCAL;

use super::ops::{conflict, decider, not_found, own_id};
use super::thread_requests::HostAct;
use super::threads::{Author, Board, SendBoard, place, quote_fits};
use super::{Hosted, changed};
use crate::conversation::LetThrough;
use crate::{Caller, Inner, State};

pub(super) fn refused(why: ThreadRefused) -> RpcError {
    let not_found = |message: &str| RpcError::new(ErrorKind::NotFound, message);
    match why {
        ThreadRefused::Gone => not_found("the thread or its document is not there, or is no longer shared").hint("ktrl share threads lists the threads"),
        ThreadRefused::NotAllowed => conflict("only its author can do that"),
        ThreadRefused::DocumentChanged => conflict("the document does not have these words").hint("read the document again and quote the words as they are now"),
        ThreadRefused::TooLong => {
            RpcError::new(ErrorKind::Invalid, format!("the text is empty or over {} bytes, or the quote is over {} characters", ::share::wire::MAX_THREAD_TEXT_BYTES, ::share::wire::MAX_QUOTE_CHARS))
        }
        ThreadRefused::TooMany => conflict("there is no room for more comments").hint("delete some first"),
        ThreadRefused::TooFast => conflict("too many comments in a few seconds").hint("wait a few seconds"),
        ThreadRefused::AlreadyWaiting => conflict("these threads are on their way to the agent already"),
        ThreadRefused::NothingNew => conflict("no open thread has anything new for the agent"),
        ThreadRefused::TurnedDown | ThreadRefused::NotDelivered | ThreadRefused::Other => conflict("this document takes no comments"),
    }
}

/// Who writes: a person at the host only when the call is a person's. Any other call shows as the agent, so no agent's words read as the host's.
/// Guests read the name, so it holds the agent's program and never its session.
fn author(state: &State, caller: Option<&Caller>, on_behalf_of: Option<&ShareDecider>) -> Author {
    let (by, _) = decider(state, caller, on_behalf_of);
    if by.kind == ShareDeciderKind::Person {
        return Author::Host { name: state.user.clone() };
    }
    let program = crate::memories::caller_author(state, caller).agent;
    let program = if program.is_empty() { by.name.split(' ').next().unwrap_or_default().to_owned() } else { program };
    let known = !program.is_empty() && program.chars().all(|c| c.is_ascii_alphabetic());
    Author::Agent { name: if known { program } else { "agent".to_owned() } }
}

pub(super) fn by_view(by: ThreadAuthor) -> ThreadBy {
    let kind = match (by.agent, by.guest) {
        (true, _) => ThreadAuthorKind::Agent,
        (false, Some(_)) => ThreadAuthorKind::Guest,
        (false, None) => ThreadAuthorKind::Host,
    };
    ThreadBy { kind, guest: by.guest.map(|guest| guest.0), name: by.name }
}

fn point_view(point: DiffPoint) -> Option<ThreadPoint> {
    let side = match point.side {
        DiffSide::New => ThreadSide::New,
        DiffSide::Old => ThreadSide::Old,
        DiffSide::Other => return None,
    };
    Some(ThreadPoint { side, line: point.line })
}

pub(super) fn point_of(point: ThreadPoint) -> DiffPoint {
    let side = match point.side {
        ThreadSide::New => DiffSide::New,
        ThreadSide::Old => DiffSide::Old,
    };
    DiffPoint { side, line: point.line }
}

/// The span a call names: from `start` to `end`, or the one row `start` when there is no end.
pub(super) fn span_of(start: Option<ThreadPoint>, end: Option<ThreadPoint>) -> Option<DiffSpan> {
    let start = point_of(start?);
    Some(DiffSpan { start, end: end.map_or(start, point_of) })
}

pub(super) fn thread_view(thread: Thread) -> ThreadView {
    let Thread { head, comments } = thread;
    let span = head.span.and_then(|span| Some(ThreadSpan { start: point_view(span.start)?, end: point_view(span.end)? }));
    ThreadView {
        id: head.id,
        revision: head.revision,
        quote: head.quote,
        line: head.line,
        span,
        file: None,
        outdated: head.outdated,
        by: by_view(head.by),
        resolved_by: head.resolved_by.map(by_view),
        sent: head.sent,
        comments: comments.into_iter().map(|c| CommentView { id: c.id, by: by_view(c.by), text: c.text, at: c.at, edited: c.edited, deleted: c.deleted }).collect(),
    }
}

fn live<'a>(state: &'a mut State, id: &str) -> Result<&'a mut Hosted, RpcError> {
    let hosted = state.shares.hosted.get_mut(id).ok_or_else(|| not_found(id))?;
    if hosted.ended.is_some() { Err(conflict(format!("share {id} has ended"))) } else { Ok(hosted) }
}

pub(super) fn threads(state: &State, input: &ShareThreadsIn) -> Result<ShareThreadsOut, RpcError> {
    let id = own_id(&input.share);
    let hosted = state.shares.hosted.get(id).ok_or_else(|| not_found(id))?;
    if input.diff {
        return Ok(ShareThreadsOut { share: id.to_owned(), machine: LOCAL.to_owned(), documents: diff_threads(hosted, input.document.as_deref()) });
    }
    let held: Vec<String> = hosted.threads.held().boards().filter_map(Board::document).map(str::to_owned).collect();
    let wanted = |path: &String| input.document.as_ref().is_none_or(|document| document == path) && hosted.documents.as_ref().is_some_and(|documents| documents.id_of(path).is_some());
    let documents = held.into_iter().filter(wanted).map(|path| {
        let (threads, revision) = hosted.threads.held().list(&Board::Document(path.clone()), 0);
        DocumentThreads { to_send: hosted.host_would_send(&SendBoard::Document(path.clone())), revision, threads: threads.into_iter().map(thread_view).collect(), document: path, diff: false }
    });
    Ok(ShareThreadsOut { share: id.to_owned(), machine: LOCAL.to_owned(), documents: documents.collect() })
}

/// The threads on the files the diff lists now, by path. One send takes them all, so each entry has the revision and the count of the whole diff.
fn diff_threads(hosted: &Hosted, only: Option<&str>) -> Vec<DocumentThreads> {
    let Some(diff) = hosted.diff.as_ref().filter(|diff| diff.on()) else { return Vec::new() };
    let held = hosted.threads.held();
    let lists: Vec<(String, Vec<Thread>, u64)> = held
        .boards()
        .filter_map(|board| if let Board::Diff(path) = board { Some(path.clone()) } else { None })
        .filter(|path| diff.id_of(path).is_some())
        .map(|path| {
            let (threads, revision) = held.list(&Board::Diff(path.clone()), 0);
            (path, threads, revision)
        })
        .collect();
    drop(held);
    let revision = lists.iter().map(|(_, _, revision)| *revision).max().unwrap_or(0);
    let to_send = hosted.host_would_send(&SendBoard::Diff);
    let wanted = |path: &String| only.is_none_or(|only| only == path);
    lists
        .into_iter()
        .filter(|(path, _, _)| wanted(path))
        .map(|(path, threads, _)| DocumentThreads { document: path, diff: true, revision, to_send, threads: threads.into_iter().map(thread_view).collect() })
        .collect()
}

fn thread_out(hosted: &Hosted, board: &Board, thread: &str) -> ShareThreadOut {
    let found = hosted.threads.held().list(board, 0).0.into_iter().find(|held| held.head.id == thread);
    ShareThreadOut { share: hosted.id.clone(), machine: LOCAL.to_owned(), document: board.path().to_owned(), thread: found.map(thread_view) }
}

/// `share.comment`: the file is read with no lock held, as for a guest's thread.
pub(super) fn comment(inner: &Inner, caller: Option<&Caller>, input: &ShareCommentIn) -> Result<ShareThreadOut, RpcError> {
    if input.diff {
        return comment_on_diff(inner, caller, input);
    }
    let id = own_id(&input.share).to_owned();
    let gone = || refused(ThreadRefused::Gone);
    let documents = live(&mut inner.state(), &id)?.documents.clone().ok_or_else(gone)?;
    if !quote_fits(&input.quote) || ::share::wire::clean_comment(&input.text).is_none() {
        return Err(refused(ThreadRefused::TooLong));
    }
    let document = documents.id_of(&input.document).ok_or_else(gone)?;
    let place = documents.markdown(&document).and_then(|text| place(&text, &input.quote, input.line)).map_err(refused)?;
    let mut state = inner.state();
    let (now, thread, by) = (state.shares.now(), state.shares.free_thread_id(), author(&state, caller, input.on_behalf_of.as_ref()));
    let hosted = live(&mut state, &id)?;
    let board = Board::Document(input.document.clone());
    hosted.host_starts(now, by, thread.clone(), &board, place, &input.text).map_err(refused)?;
    let out = thread_out(hosted, &board, &thread);
    state.shares.look_at_threads(&id, &input.document);
    changed(&mut state, vec![id]);
    Ok(out)
}

/// `share.comment --diff`: the rows are read with no lock held, and the quote is the daemon's own, of rows that passed the check for keys.
fn comment_on_diff(inner: &Inner, caller: Option<&Caller>, input: &ShareCommentIn) -> Result<ShareThreadOut, RpcError> {
    let id = own_id(&input.share).to_owned();
    let gone = || refused(ThreadRefused::Gone);
    let diff = live(&mut inner.state(), &id)?.diff.clone().filter(|diff| diff.on()).ok_or_else(gone)?;
    if ::share::wire::clean_comment(&input.text).is_none() {
        return Err(refused(ThreadRefused::TooLong));
    }
    let span = span_of(input.start, input.end).ok_or_else(|| super::guest::invalid("give the first row in start"))?;
    let version = input.diff_version.as_deref().unwrap_or_default();
    let place = super::thread_requests::place_on_diff(&diff, &input.document, version, span, &super::diff::read_files).map_err(|why| match why {
        ThreadRefused::DocumentChanged => {
            conflict("the file's diff is not at this version, or the rows are not in one hunk of it").hint("read the diff again (ktrl diff) and name rows of one hunk, at most 200")
        }
        why => refused(why),
    })?;
    let mut state = inner.state();
    let (now, thread, by) = (state.shares.now(), state.shares.free_thread_id(), author(&state, caller, input.on_behalf_of.as_ref()));
    let hosted = live(&mut state, &id)?;
    let board = Board::Diff(input.document.clone());
    hosted.host_starts(now, by, thread.clone(), &board, place, &input.text).map_err(refused)?;
    let out = thread_out(hosted, &board, &thread);
    changed(&mut state, vec![id]);
    Ok(out)
}

/// Does `act` on thread `thread` of whichever share has it: an id is one thread on this machine.
pub(super) fn act(state: &mut State, caller: Option<&Caller>, on_behalf_of: Option<&ShareDecider>, thread: &str, act: HostAct) -> Result<ShareThreadOut, RpcError> {
    let thread = own_id(thread.trim());
    let (now, by) = (state.shares.now(), author(state, caller, on_behalf_of));
    let hosted = state.shares.hosted.values_mut().find(|hosted| hosted.ended.is_none() && hosted.threads.held().knows(thread)).ok_or_else(|| refused(ThreadRefused::Gone))?;
    let board = hosted.host_does(now, by, thread, act).map_err(refused)?;
    let out = thread_out(hosted, &board, thread);
    let id = hosted.id.clone();
    changed(state, vec![id]);
    Ok(out)
}

/// `share.send_threads`. The text is the daemon's own and goes the way of an approved message, under a ticket that tells when it is written.
pub(super) fn send(inner: &Arc<Inner>, input: &ShareSendThreadsIn) -> Result<ShareThreadsSent, RpcError> {
    let id = own_id(&input.share).to_owned();
    let (session, agent, conversation) = {
        let mut state = inner.state();
        let hosted = live(&mut state, &id)?;
        (hosted.session.clone(), hosted.agent.clone(), hosted.conversation.clone())
    };
    crate::conversation::can_take_message(inner, &session, &agent)?;
    let (text, count, ticket) = {
        let mut state = inner.state();
        crate::conversation::still_holds(&state, &session, &agent, conversation.as_deref())?;
        let board = if input.diff { SendBoard::Diff } else { SendBoard::Document(input.document.clone()) };
        let sent = live(&mut state, &id)?.send_for_host(&board, input.seen.unwrap_or(u64::MAX)).map_err(refused)?;
        changed(&mut state, vec![id.clone()]);
        sent
    };
    let sent = crate::conversation::send_approved(inner, &session, &agent, conversation.as_deref(), &text, &LetThrough::Yes(ticket.clone()));
    let mut state = inner.state();
    if let (Err(error), Some(hosted)) = (&sent, state.shares.hosted.get_mut(&id)) {
        hosted.host_did_not_send(&ticket, &error.message);
    }
    changed(&mut state, vec![id.clone()]);
    let document = if input.diff { String::new() } else { input.document.clone() };
    Ok(ShareThreadsSent { share: id, machine: LOCAL.to_owned(), document, diff: input.diff, threads: count, item: sent? })
}
