//! What the host's daemon does with a request about a thread, from a guest or from its own side, and how threads reach the agent.
//!
//! Every check runs here under the state lock, at the moment the request is applied: whether the guest is in, its role, whether the document is
//! shared and open, and whether it may see the thread. A passage is looked for in the file off the lock (`start_worker`), and all of it is
//! checked again before the thread is kept.
//!
//! A send is a proposal whose text the daemon wrote (an Editor's) or a queued message under a ticket (the host's), so it takes the ways a
//! guest's message takes. `Hosted::sendings` holds the ones under way: the threads count as sent when the message is written for the agent.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};

use ::share::wire::{Can, DiffPoint, DiffSpan, GuestMsg, HostMsg, ThreadRefused};
use ktrlr_ops::agent::share::{MAX_WAITING_PER_GUEST, ProposalState, ShareGuestState, ShareProposal, ShareProposalThreads};
use ktrlr_proto::Topic;
use serde_json::json;

use super::chat::Rate;
use super::diff::{NoRows, SharedDiff, read_files};
use super::diff_threads::{find_rows, span_place};
use super::proposals::{MAX_PROPOSALS_PER_GUEST, digest_of, sent_text};
use super::threads::{Author, Board, Change, Found, Named, Place, Scope, SendBoard, Sending, SharedThreads, Spot, Who, find_again, path_after, place, quote_fits};
use super::{Hosted, ShareRole, Shares, publish_all, roles};
use crate::{Inner, State};

/// The most requests about threads one guest, or the host's side, makes in the window of `Rate`.
const REQUESTS_IN_WINDOW: usize = 12;

/// How long after a failed read of a diff file its threads are looked at again, and how many failed reads in a row are looked past. After
/// that the threads keep their place until the file changes, which looks again too.
const LOOK_AGAIN_MS: u64 = 5_000;
const MAX_FAILED_LOOKS: u32 = 12;

/// Messages written for the agent whose delivery can still fail, kept to take the threads back then.
const KEPT_WRITTEN: usize = 8;

/// A thread to start once its passage was found in the file.
pub(crate) struct Starting {
    pub(super) share: String,
    pub(super) guest: u8,
    pub(super) req: String,
    pub(super) document: String,
    pub(super) path: String,
    pub(super) quote: String,
    pub(super) line: u32,
    pub(super) text: String,
}

/// A thread on rows of the diff, to start once the rows were read and checked.
pub(crate) struct StartingDiff {
    pub(super) share: String,
    pub(super) guest: u8,
    pub(super) req: String,
    /// The file's id, as the guest named it.
    pub(super) file: String,
    pub(super) path: String,
    /// The version of the file the guest saw.
    pub(super) version: String,
    pub(super) span: DiffSpan,
    pub(super) text: String,
}

/// A look at the threads of a diff file that failed: when the next one is due (None while it is handed over), and how many failed in a row.
#[derive(Debug, Default)]
pub(crate) struct LookLater {
    at: Option<u64>,
    failed: u32,
}

pub(crate) enum ThreadWork {
    Start(Box<Starting>),
    StartDiff(Box<StartingDiff>),
    /// The file of the diff at `path` changed or left: its threads may have moved.
    LookDiff {
        share: String,
        path: String,
    },
    /// The file at `path` changed: its threads may have moved.
    Look {
        share: String,
        path: String,
    },
}

/// What applying a guest's request leaves to do.
pub(super) enum Asked {
    Nothing,
    Work(ThreadWork),
    /// The guest's send, as this proposal.
    Send(String),
}

/// A message the host lets through, on its way to the agent: its own send of threads, or the one of an Editor that it approved.
pub(super) struct HostTicket {
    proposal: Option<String>,
    sending: Option<Sending>,
}

/// A send on its way: whose request it answers.
pub(super) struct Underway {
    guest: u8,
    req: String,
    sending: Sending,
}

impl Hosted {
    fn guest_who(&self, guest: u8) -> Option<Who> {
        let guest = self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed)?;
        Some(Who { by: Author::Guest { id: guest.id, name: guest.name.clone() }, sees_from: guest.threads_from })
    }

    fn answer(&self, guest: u8, req: &str, waiting: bool, why: Option<ThreadRefused>) {
        if let Some(out) = self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed).and_then(|g| g.out.as_ref()) {
            out.push(HostMsg::ThreadAnswer { req: req.to_owned(), waiting, why });
        }
    }

    /// A request of guest `guest`. One from a guest that is not in is ignored; any other gets an answer, and its link stays.
    pub(super) fn guest_asks(&mut self, now: u64, guest: u8, msg: GuestMsg) -> Asked {
        let (Some(who), Some(req)) = (self.guest_who(guest), msg.thread_request().map(str::to_owned)) else { return Asked::Nothing };
        match self.guest_does(now, guest, &who, msg) {
            Ok(asked) => {
                if matches!(asked, Asked::Nothing) {
                    self.answer(guest, &req, false, None);
                }
                asked
            }
            Err(why) => {
                self.answer(guest, &req, false, Some(why));
                Asked::Nothing
            }
        }
    }

    fn guest_does(&mut self, now: u64, guest: u8, who: &Who, msg: GuestMsg) -> Result<Asked, ThreadRefused> {
        let needs = if matches!(msg, GuestMsg::SendThreads { .. } | GuestMsg::SendDiffThreads { .. }) { Can::SendThreads } else { Can::Comment };
        self.guest_may(guest, needs)?;
        if !self.thread_rates.entry(guest).or_insert_with(Rate::default).allow(now, REQUESTS_IN_WINDOW) {
            return Err(ThreadRefused::TooFast);
        }
        let change = match msg {
            GuestMsg::StartThread { req, document, quote, line, text } => {
                let path = self.open_path(guest, &document)?;
                if !quote_fits(&quote) || ::share::wire::clean_comment(&text).is_none() {
                    return Err(ThreadRefused::TooLong);
                }
                self.threads.held().has_room(&who.by, quote.len() + text.len(), true)?;
                return Ok(Asked::Work(ThreadWork::Start(Box::new(Starting { share: self.id.clone(), guest, req, document, path, quote, line, text }))));
            }
            GuestMsg::SendThreads { req, document, seen } => {
                let path = self.open_path(guest, &document)?;
                return self.send_for_guest(now, guest, req, SendBoard::Document(path), seen).map(Asked::Send);
            }
            GuestMsg::StartDiffThread { req, file, version, start, end, text } => {
                let path = self.diff_path(guest, &file)?;
                if ::share::wire::clean_comment(&text).is_none() {
                    return Err(ThreadRefused::TooLong);
                }
                self.threads.held().has_room(&who.by, text.len(), true)?;
                let span = DiffSpan { start, end };
                return Ok(Asked::Work(ThreadWork::StartDiff(Box::new(StartingDiff { share: self.id.clone(), guest, req, file, path, version, span, text }))));
            }
            GuestMsg::SendDiffThreads { req, seen } => {
                self.diff_reader(guest)?;
                return self.send_for_guest(now, guest, req, SendBoard::Diff, seen).map(Asked::Send);
            }
            GuestMsg::Reply { thread, text, .. } => self.board_open(who, &thread)?.held().reply(who, &thread, &text, now),
            GuestMsg::EditComment { thread, comment, text, .. } => self.board_open(who, &thread)?.held().edit(who, &thread, &comment, &text, now),
            GuestMsg::DeleteComment { thread, comment, .. } => self.board_open(who, &thread)?.held().delete(who, &thread, &comment, now),
            GuestMsg::ResolveThread { thread, resolved, .. } => self.board_open(who, &thread)?.held().resolve(who, &thread, resolved, now),
            _ => return Ok(Asked::Nothing),
        }?;
        self.threads_changed(now, vec![change]);
        Ok(Asked::Nothing)
    }

    fn guest_may(&self, guest: u8, needs: Can) -> Result<(), ThreadRefused> {
        let role = self.guests.iter().find(|g| g.id == guest).map(|g| g.role);
        if role.is_some_and(|role| roles::can_of(role, false).contains(&needs)) { Ok(()) } else { Err(ThreadRefused::NotAllowed) }
    }

    /// The path of a document guest `guest` has open and that is shared now.
    fn open_path(&self, guest: u8, document: &str) -> Result<String, ThreadRefused> {
        let open = self.guests.iter().any(|g| g.id == guest && g.open_documents.iter().any(|open| open == document));
        self.documents.as_ref().filter(|_| open).and_then(|documents| documents.path_of(document)).ok_or(ThreadRefused::Gone)
    }

    /// The diff, for guest `guest` while it is shared and the guest reads it.
    fn diff_reader(&self, guest: u8) -> Result<Arc<SharedDiff>, ThreadRefused> {
        let reads = self.guests.iter().any(|g| g.id == guest && g.reads_diff);
        self.diff.clone().filter(|diff| reads && diff.on()).ok_or(ThreadRefused::Gone)
    }

    /// The path of file `file` of the diff, for a guest that reads the diff, while the file is listed and not held.
    fn diff_path(&self, guest: u8, file: &str) -> Result<String, ThreadRefused> {
        self.diff_reader(guest)?.path_of(file).ok_or(ThreadRefused::Gone)
    }

    /// Whether `board` is shared now: the document is listed, or the diff is on and the file is listed and not held. For a guest the diff
    /// counts only once it reads it.
    fn board_shown(&self, board: &Board, guest: Option<u8>) -> bool {
        match board {
            Board::Document(path) => self.documents.as_ref().is_some_and(|documents| documents.id_of(path).is_some()),
            Board::Diff(path) => {
                let reads = guest.is_none_or(|guest| self.guests.iter().any(|g| g.id == guest && g.reads_diff));
                reads && self.diff.as_ref().is_some_and(|diff| diff.on() && diff.id_of(path).is_some())
            }
        }
    }

    /// Whether a send of `board` may go: the document is listed, or the diff is on.
    fn shows_send_board(&self, board: &SendBoard) -> bool {
        match board {
            SendBoard::Document(path) => self.documents.as_ref().is_some_and(|documents| documents.id_of(path).is_some()),
            SendBoard::Diff => self.shows_diff(),
        }
    }

    /// The threads, when `thread` is one that `who` may see on a document or a file of the diff that is shared now.
    fn board_open(&self, who: &Who, thread: &str) -> Result<Arc<SharedThreads>, ThreadRefused> {
        let board = self.threads.held().board_of(who, thread)?;
        if !self.board_shown(&board, who.by.guest()) {
            return Err(ThreadRefused::Gone);
        }
        Ok(self.threads.clone())
    }

    /// The passage of `starting` was looked for. The guest, its role, the document and the limits are read again: they can have changed meanwhile.
    /// Answers whether the thread is there now.
    pub(super) fn start_found(&mut self, now: u64, starting: Starting, id: String, found: Result<Place, ThreadRefused>) -> bool {
        let Starting { guest, req, document, path, text, .. } = starting;
        let Some(who) = self.guest_who(guest) else { return false };
        let started = self
            .guest_may(guest, Can::Comment)
            .and_then(|()| self.open_path(guest, &document))
            .and_then(|is_at| if is_at == path { found } else { Err(ThreadRefused::Gone) })
            .and_then(|place| self.threads.held().start(&who, id, &Board::Document(path), place, &text, now));
        let why = started.map(|change| self.threads_changed(now, vec![change])).err();
        self.answer(guest, &req, false, why);
        why.is_none()
    }

    /// The rows of `starting` were read and checked. The guest, its role, the diff and the file are read again, as for a document.
    pub(super) fn start_diff_found(&mut self, now: u64, starting: StartingDiff, id: String, found: Result<Place, ThreadRefused>) -> bool {
        let StartingDiff { guest, req, file, path, text, .. } = starting;
        let Some(who) = self.guest_who(guest) else { return false };
        let started = self
            .guest_may(guest, Can::Comment)
            .and_then(|()| self.diff_path(guest, &file))
            .and_then(|is_at| if is_at == path { found } else { Err(ThreadRefused::Gone) })
            .and_then(|place| self.threads.held().start(&who, id, &Board::Diff(path), place, &text, now));
        let why = started.map(|change| self.threads_changed(now, vec![change])).err();
        self.answer(guest, &req, false, why);
        why.is_none()
    }

    /// The host's own side: its person or an agent. Answers the document. Documents that are off, and a thread nobody can see now, refuse it as they do a guest.
    pub(super) fn host_does(&mut self, now: u64, by: Author, thread: &str, act: HostAct) -> Result<Board, ThreadRefused> {
        let who = Who { by, sees_from: 0 };
        let threads = self.board_open(&who, thread)?;
        self.host_rate(now)?;
        let change = match act {
            HostAct::Reply(text) => threads.held().reply(&who, thread, &text, now),
            HostAct::Edit(comment, text) => threads.held().edit(&who, thread, &comment, &text, now),
            HostAct::Delete(comment) => threads.held().delete(&who, thread, &comment, now),
            HostAct::Resolve(resolved) => threads.held().resolve(&who, thread, resolved, now),
        }?;
        let board = change.board.clone();
        self.threads_changed(now, vec![change]);
        Ok(board)
    }

    pub(super) fn host_starts(&mut self, now: u64, by: Author, id: String, board: &Board, place: Place, text: &str) -> Result<(), ThreadRefused> {
        if !self.board_shown(board, None) {
            return Err(ThreadRefused::Gone);
        }
        self.host_rate(now)?;
        let change = self.threads.held().start(&Who { by, sees_from: 0 }, id, board, place, text, now)?;
        self.threads_changed(now, vec![change]);
        Ok(())
    }

    fn host_rate(&mut self, now: u64) -> Result<(), ThreadRefused> {
        // Guests count from 1.
        if self.thread_rates.entry(0).or_insert_with(Rate::default).allow(now, REQUESTS_IN_WINDOW) { Ok(()) } else { Err(ThreadRefused::TooFast) }
    }

    /// Tells every guest that has the document open and may see the thread, marks the document for the host's own windows, and writes the
    /// sends that wait again.
    pub(super) fn threads_changed(&mut self, now: u64, changes: Vec<Change>) {
        for change in changes {
            self.tell_change(&change);
            self.threads_moved.insert(SendBoard::of(&change.board));
        }
        self.write_sends_again(now);
    }

    /// The id guests know `board` by, while it is shared.
    fn wire_id(&self, board: &Board) -> Option<String> {
        match board {
            Board::Document(path) => self.documents.as_ref()?.id_of(path),
            Board::Diff(path) => self.diff.as_ref().filter(|diff| diff.on())?.id_of(path),
        }
    }

    fn tell_change(&self, change: &Change) {
        let Some(document) = self.wire_id(&change.board) else { return };
        let msg = match &change.now {
            Some((head, comment)) => HostMsg::ThreadChanged { document: document.clone(), head: head.clone(), comment: comment.clone() },
            None => HostMsg::ThreadGone { document: document.clone(), thread: change.thread.clone() },
        };
        let reads = |g: &super::Guest| match &change.board {
            Board::Document(_) => g.open_documents.contains(&document),
            Board::Diff(_) => g.reads_diff,
        };
        for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed && g.threads_from <= change.seq && reads(g)) {
            if let Some(out) = &guest.out {
                out.push(msg.clone());
            }
        }
    }

    /// Whether the words of guest `guest` may go to the agent on another guest's word: it is here and may still comment.
    fn takes_words_of(&self, guest: u8) -> bool {
        self.guests.iter().any(|g| g.id == guest && g.is_here() && g.role != ShareRole::Viewer)
    }

    /// The threads in a send that is under way, but not those of proposal `but`.
    fn under_way(&self, but: Option<&str>) -> HashSet<String> {
        let guests = self.sendings.iter().filter(|(id, _)| Some(id.as_str()) != but).map(|(_, under)| &under.sending);
        guests.chain(self.host_tickets.values().filter_map(|ticket| ticket.sending.as_ref())).flat_map(Sending::ids).map(str::to_owned).collect()
    }

    fn with_named<R>(&self, board: &SendBoard, then: impl FnOnce(&Named) -> R) -> R {
        let file = match board {
            SendBoard::Document(path) => self.documents.as_ref().and_then(|documents| documents.file_of(path)),
            SendBoard::Diff => None,
        };
        then(&Named { board, file: file.as_deref() })
    }

    /// An Editor's send, as a proposal that waits. The caller hands it on when the Editor's messages go straight to the agent.
    fn send_for_guest(&mut self, now: u64, guest: u8, req: String, board: SendBoard, seen: u64) -> Result<String, ThreadRefused> {
        let author = self.guests.iter().find(|g| g.id == guest).ok_or(ThreadRefused::Gone)?;
        let (author_name, sees_from) = (author.name.clone(), author.threads_from);
        let (under_way, takes) = (self.under_way(None), |id| self.takes_words_of(id));
        let shown = |board: &Board| self.board_shown(board, None);
        let scope = Scope { sees_from, takes: &takes, under_way: &under_way, shown: &shown };
        let sending = self.with_named(&board, |named| self.threads.held().to_send(named, seen, &scope))?;
        let made = self.used_ids.values().filter(|by| **by == guest).count();
        if self.waiting_of(guest) >= MAX_WAITING_PER_GUEST || made >= MAX_PROPOSALS_PER_GUEST {
            return Err(ThreadRefused::TooMany);
        }
        // No guest can take this id first: a proposal id of a guest holds no dot.
        let id = format!("threads.{}", self.used_ids.len() + 1);
        let sent = sent_text(&author_name, &sending.text);
        let view = ShareProposal {
            id: id.clone(),
            guest,
            author_name,
            text: sending.text.clone(),
            digest: digest_of(&sent),
            sent,
            at: now,
            state: ProposalState::Waiting,
            decided_by: None,
            decided_at: None,
            item: None,
            from_guest: true,
            // Its sender hears that it waits only when it does.
            by_role: self.editors_straight(),
            declined: None,
            not_sent: None,
            threads: Some(ShareProposalThreads { path: board.label(), count: sending.count(), diff: board == SendBoard::Diff }),
        };
        self.used_ids.insert(id.clone(), guest);
        self.threads_moved.insert(board);
        self.sendings.insert(id.clone(), Underway { guest, req, sending });
        self.keep_proposal(view);
        Ok(id)
    }

    /// Tells the Editor what became of its send `id`, which has moved. The other guests hear nothing of it but the threads.
    pub(super) fn tell_sending(&mut self, view: &ShareProposal) {
        let shown = self.sendings.get(&view.id).is_some_and(|under| self.shows_send_board(&under.sending.board));
        let ended = match view.state {
            ProposalState::Waiting if view.by_role => return,
            ProposalState::Waiting => {
                if let Some(under) = self.sendings.get(&view.id) {
                    self.answer(under.guest, &under.req, true, None);
                }
                return;
            }
            ProposalState::Approved if view.item.is_some() => None,
            ProposalState::Approved if view.not_sent.is_some() => Some(ThreadRefused::NotDelivered),
            ProposalState::Approved => return,
            ProposalState::Rejected => Some(ThreadRefused::TurnedDown),
            ProposalState::Withdrawn | ProposalState::Dropped if !shown => Some(ThreadRefused::Gone),
            ProposalState::Withdrawn | ProposalState::Dropped if self.guest_may(view.guest, Can::SendThreads).is_err() => Some(ThreadRefused::NotAllowed),
            ProposalState::Withdrawn | ProposalState::Dropped => Some(ThreadRefused::NothingNew),
        };
        let Some(under) = self.sendings.remove(&view.id) else { return };
        self.answer(under.guest, &under.req, false, ended);
        self.threads_moved.insert(under.sending.board.clone());
        if let Some(item) = view.item.as_ref().filter(|_| ended.is_none()) {
            self.written(item.clone(), under.sending);
        }
    }

    /// The message that holds `sending` is row `item` of the conversation now.
    fn written(&mut self, item: String, sending: Sending) {
        let changes = self.threads.held().sent(&sending, true, wall_clock());
        for change in changes {
            self.tell_change(&change);
            self.threads_moved.insert(SendBoard::of(&change.board));
        }
        if self.threads_written.len() >= KEPT_WRITTEN {
            self.threads_written.pop_front();
        }
        self.threads_written.push_back((item, sending));
    }

    /// Row `item` did not reach the agent after all: its threads can be sent again. Answers whether it held any.
    pub(super) fn threads_not_delivered(&mut self, item: &str) -> bool {
        let Some(at) = self.threads_written.iter().position(|(written, _)| written == item) else { return false };
        let Some((_, sending)) = self.threads_written.remove(at) else { return false };
        let changes = self.threads.held().sent(&sending, false, wall_clock());
        for change in changes {
            self.tell_change(&change);
            self.threads_moved.insert(SendBoard::of(&change.board));
        }
        true
    }

    /// Writes each send that waits again from the threads as they are, so a card's digest names what the host would send now. One that lost
    /// its sender, its document or all its threads is dropped. An Editor's that is in the queue is taken back when it holds words that may no
    /// longer go. Runs after every change of a thread, a role, a guest or the documents.
    pub(super) fn write_sends_again(&mut self, now: u64) {
        for id in self.sendings.keys().cloned().collect::<Vec<_>>() {
            if self.tickets.values().any(|(_, proposal)| *proposal == id) && !self.sending_holds(&id) {
                self.take_back_tickets(|p| p.id == id);
                self.cards_moved = true;
            }
            let Some(at) = self.proposals.iter().position(|p| p.view.id == id && p.view.state == ProposalState::Waiting) else { continue };
            let (guest, by_role) = (self.proposals[at].view.guest, self.proposals[at].view.by_role);
            let shown = self.sendings.get(&id).is_some_and(|under| self.shows_send_board(&under.sending.board));
            let may = shown && self.takes_words_of(guest) && self.guest_may(guest, Can::SendThreads).is_ok();
            let again = may.then(|| self.written_again(&id, guest, by_role)).flatten();
            let Some(again) = again else {
                self.drop_waiting(now, &id);
                self.cards_moved = true;
                continue;
            };
            let Some(under) = self.sendings.get_mut(&id).filter(|under| under.sending != again) else { continue };
            let view = &mut self.proposals[at].view;
            if under.sending.text != again.text {
                view.sent = sent_text(&view.author_name, &again.text);
                view.digest = digest_of(&view.sent);
                view.text.clone_from(&again.text);
                view.threads = Some(ShareProposalThreads { path: again.board.label(), count: again.count(), diff: again.board == SendBoard::Diff });
                self.cards_moved = true;
            }
            under.sending = again;
        }
    }

    fn written_again(&self, id: &str, guest: u8, by_role: bool) -> Option<Sending> {
        let sending = &self.sendings.get(id)?.sending;
        let sees_from = self.guests.iter().find(|g| g.id == guest)?.threads_from;
        let (under_way, takes, shown) = (HashSet::new(), |id| self.takes_words_of(id), |board: &Board| self.board_shown(board, None));
        self.with_named(&sending.board, |named| self.threads.held().write_again(sending, named, by_role, &Scope { sees_from, takes: &takes, under_way: &under_way, shown: &shown }))
    }

    /// Whether send `id` may still go as it was written: the documents are on, and every comment in it is there and of a guest whose words
    /// may go. True for a proposal that is no send.
    pub(super) fn sending_holds(&self, id: &str) -> bool {
        let Some(under) = self.sendings.get(id) else { return true };
        let (under_way, takes, shown) = (HashSet::new(), |id| self.takes_words_of(id), |board: &Board| self.board_shown(board, None));
        self.shows_send_board(&under.sending.board) && self.threads.held().still_holds(&under.sending, &Scope { sees_from: 0, takes: &takes, under_way: &under_way, shown: &shown })
    }

    /// The host's own send of a document's threads: its text, how many it holds, and the ticket its message goes under.
    pub(super) fn send_for_host(&mut self, board: &SendBoard, seen: u64) -> Result<(String, usize, String), ThreadRefused> {
        if !self.shows_send_board(board) {
            return Err(ThreadRefused::Gone);
        }
        let under_way = self.under_way(None);
        let shown = |board: &Board| self.board_shown(board, None);
        let scope = Scope { sees_from: 0, takes: &|_| true, under_way: &under_way, shown: &shown };
        let sending = self.with_named(board, |named| self.threads.held().to_send(named, seen, &scope))?;
        let (text, count) = (sending.text.clone(), sending.count());
        self.threads_moved.insert(board.clone());
        Ok((text, count, self.host_ticket(None, Some(sending))))
    }

    /// The document or folder at `from` is at `to` now, with its threads and the sends of them that are under way.
    fn threads_moved_to(&mut self, from: &str, to: &str) {
        self.threads.held().moved(from, to);
        let sendings = self.sendings.values_mut().map(|under| &mut under.sending);
        for sending in sendings.chain(self.host_tickets.values_mut().filter_map(|ticket| ticket.sending.as_mut())) {
            if let SendBoard::Document(path) = &sending.board
                && let Some(after) = path_after(path, from, to)
            {
                sending.board = SendBoard::Document(after);
            }
        }
    }

    /// Whether proposal `id` is on its way to the agent: what becomes of it is still to be told.
    pub(super) fn is_under_way(&self, id: &str) -> bool {
        self.sendings.contains_key(id) || self.tickets.values().any(|(_, proposal)| proposal == id) || self.host_tickets.values().any(|ticket| ticket.proposal.as_deref() == Some(id))
    }

    /// How many threads the host's next send of `board` holds.
    pub(super) fn host_would_send(&self, board: &SendBoard) -> usize {
        let under_way = self.under_way(None);
        let shown = |board: &Board| self.board_shown(board, None);
        let scope = Scope { sees_from: 0, takes: &|_| true, under_way: &under_way, shown: &shown };
        self.with_named(board, |named| self.threads.held().to_send(named, u64::MAX, &scope)).map_or(0, |sending| sending.count())
    }

    /// A ticket for a message that the host lets through. It holds until the message is written or taken out: no role takes it back.
    fn host_ticket(&mut self, proposal: Option<String>, sending: Option<Sending>) -> String {
        let ticket = format!("{}{}", super::EDITOR_PROMPT, sessions::new_uuid());
        self.host_tickets.insert(ticket.clone(), HostTicket { proposal, sending });
        ticket
    }

    /// A ticket for proposal `id`, which the host just approved, when it is a send: its threads count as sent only once it is written, and it
    /// can wait in the queue until then.
    pub(super) fn ticket_for_approved(&mut self, id: &str) -> Option<String> {
        self.sendings.contains_key(id).then(|| self.host_ticket(Some(id.to_owned()), None))
    }

    /// The message under the host's ticket `ticket` became row `item`. Answers the proposal it was, if any, or None for a ticket of another kind.
    pub(super) fn host_wrote(&mut self, ticket: &str, item: &str) -> Option<Option<String>> {
        let HostTicket { proposal, sending } = self.host_tickets.remove(ticket)?;
        if let Some(sending) = sending {
            self.written(item.to_owned(), sending);
        }
        if let Some(proposal) = &proposal {
            let _ = self.finish_approval(proposal, Ok(Some(item.to_owned())));
        }
        Some(proposal)
    }

    /// The message under the host's ticket `ticket` does not go: its threads can be sent again. Answers whether the ticket was the host's.
    pub(super) fn host_did_not_send(&mut self, ticket: &str, why: &str) -> bool {
        let Some(HostTicket { proposal, sending }) = self.host_tickets.remove(ticket) else { return false };
        self.threads_moved.extend(sending.map(|sending| sending.board));
        if let Some(proposal) = proposal {
            let _ = self.finish_approval(&proposal, Err(ktrlr_proto::RpcError::new(ktrlr_proto::ErrorKind::Conflict, why)));
        }
        true
    }

    pub(super) fn has_host_ticket(&self, ticket: &str) -> bool {
        self.host_tickets.contains_key(ticket)
    }

    pub(super) fn drop_host_ticket(&mut self, ticket: &str) {
        self.host_tickets.remove(ticket);
    }

    /// Guest `guest` hears again which of its sends wait: it forgot them with its link.
    pub(super) fn tell_waiting_sends_to(&self, guest: u8) {
        let waits = |id: &str| self.proposals.iter().any(|p| p.view.id == id && p.view.state == ProposalState::Waiting && !p.view.by_role);
        for (_, under) in self.sendings.iter().filter(|(id, under)| under.guest == guest && waits(id)) {
            self.answer(guest, &under.req, true, None);
        }
    }

    /// The proposal a message under the host's ticket `ticket` was.
    pub(super) fn proposal_of_host_ticket(&self, ticket: &str) -> Option<&str> {
        self.host_tickets.get(ticket)?.proposal.as_deref()
    }

    /// The share ended: nothing of the threads stays but the host's own messages that are on their way.
    pub(super) fn end_threads(&mut self) {
        self.threads.held().clear();
        self.sendings.clear();
        self.threads_written.clear();
        self.thread_rates.clear();
    }
}

/// Milliseconds since the Unix epoch, for a revision made where no share clock is at hand.
pub(super) fn wall_clock() -> u64 {
    u64::try_from(crate::now_ms()).unwrap_or(0)
}

pub(super) enum HostAct {
    Reply(String),
    Edit(String, String),
    Delete(String),
    Resolve(bool),
}

impl Shares {
    /// An id no thread of any share here has: `ktrl share reply` takes it alone.
    pub(super) fn free_thread_id(&self) -> String {
        let taken = |id: &str| self.hosted.values().any(|hosted| hosted.threads.held().knows(id));
        (0..32).map(|_| ktrlr_kernel::random_chars(4)).find(|id| !taken(id)).unwrap_or_else(|| ktrlr_kernel::random_chars(12))
    }

    /// One look at a document waits at most: it reads the file as it is when its turn comes.
    pub(super) fn look_at_threads(&mut self, share: &str, path: &str) {
        if self.thread_looks.insert((share.to_owned(), path.to_owned())) {
            self.hand_thread_work_over(ThreadWork::Look { share: share.to_owned(), path: path.to_owned() });
        }
    }

    /// A look at the threads of diff file `path` could not read it. Answers whether another look comes.
    pub(super) fn look_at_diff_later(&mut self, share: &str, path: &str, now: u64) -> bool {
        let key = (share.to_owned(), path.to_owned());
        let later = self.diff_looks_later.entry(key.clone()).or_default();
        later.failed += 1;
        if later.failed > MAX_FAILED_LOOKS {
            self.diff_looks_later.remove(&key);
            return false;
        }
        later.at = Some(now + LOOK_AGAIN_MS);
        true
    }

    /// A look at the threads of diff file `path` read it, or found it left or held.
    pub(super) fn diff_looked_at(&mut self, share: &str, path: &str) {
        self.diff_looks_later.remove(&(share.to_owned(), path.to_owned()));
    }

    /// Hands over the looks again that are due. Run by the timers.
    pub(super) fn look_at_diff_again(&mut self, now: u64) {
        let hosted = &self.hosted;
        self.diff_looks_later.retain(|(share, _), _| hosted.get(share).is_some_and(|hosted| hosted.ended.is_none()));
        let mut due = Vec::new();
        for ((share, path), later) in &mut self.diff_looks_later {
            if later.at.is_some_and(|at| at <= now) {
                later.at = None;
                due.push(ThreadWork::LookDiff { share: share.clone(), path: path.clone() });
            }
        }
        for work in due {
            self.hand_thread_work_over(work);
        }
    }

    pub(super) fn hand_thread_work_over(&self, work: ThreadWork) {
        if let Some(tx) = &self.threads_tx {
            let _ = tx.send(work);
        }
    }
}

/// Tells this machine's clients which documents have threads that changed. The event holds no text: `share.threads` reads them.
pub(super) fn publish_threads(state: &mut State) {
    let moved: Vec<(String, SendBoard)> =
        state.shares.hosted.values_mut().flat_map(|hosted| std::mem::take(&mut hosted.threads_moved).into_iter().map(|board| (hosted.id.clone(), board)).collect::<Vec<_>>()).collect();
    for (share, board) in moved {
        let event = match board {
            SendBoard::Document(path) => json!({ "machine": sessions::LOCAL_MACHINE, "share": share, "path": path }),
            SendBoard::Diff => json!({ "machine": sessions::LOCAL_MACHINE, "share": share, "diff": true }),
        };
        state.hub.publish(Topic::Shares, "share.thread", event);
    }
    let cards: Vec<String> = state.shares.hosted.values_mut().filter_map(|hosted| std::mem::take(&mut hosted.cards_moved).then(|| hosted.id.clone())).collect();
    if !cards.is_empty() {
        publish_all(state, cards);
    }
}

/// A document or folder of Drive project `project` moved: the threads on it go along.
pub(crate) fn document_moved(inner: &Inner, project: &str, from: &str, to: &str) {
    for hosted in inner.state().shares.hosted.values_mut().filter(|hosted| hosted.documents.as_ref().is_some_and(|documents| documents.is_of(project))) {
        hosted.threads_moved_to(from, to);
    }
}

/// Starts the thread that looks for passages in files. It ends when the daemon drops its sender (`shutdown`).
pub(super) fn start_worker(inner: &Arc<Inner>, work: mpsc::Receiver<ThreadWork>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("share-threads".into()).spawn(move || {
        for item in work {
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            match item {
                ThreadWork::Start(starting) => start(&inner, *starting),
                ThreadWork::StartDiff(starting) => start_diff(&inner, *starting),
                ThreadWork::Look { share, path } => look(&inner, &share, &path),
                ThreadWork::LookDiff { share, path } => look_diff(&inner, &share, &path),
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot start the share threads thread: {e}");
    }
}

fn start(inner: &Inner, starting: Starting) {
    let documents = inner.state().shares.hosted.get(&starting.share).and_then(|hosted| hosted.documents.clone());
    let Some(documents) = documents else { return };
    let found = documents.markdown(&starting.document).and_then(|text| place(&text, &starting.quote, starting.line));
    let mut state = inner.state();
    let (now, id, share, path) = (state.shares.now(), state.shares.free_thread_id(), starting.share.clone(), starting.path.clone());
    let Some(hosted) = state.shares.hosted.get_mut(&share).filter(|hosted| hosted.ended.is_none()) else { return };
    if hosted.start_found(now, starting, id, found) {
        // The file can have changed after it was read and before the thread was there to be moved.
        state.shares.look_at_threads(&share, &path);
    }
    publish_threads(&mut state);
}

/// The rows a guest named, from the file as it is now. Another version than the guest saw, or rows not in it, refuse the thread.
pub(super) fn diff_place(
    diff: &SharedDiff,
    starting: &StartingDiff,
    read: &dyn Fn(&std::path::Path, &gitdiff::DiffRange, &[gitdiff::ChangedFile]) -> Vec<gitdiff::FileDiff>,
) -> Result<Place, ThreadRefused> {
    place_on_diff(diff, &starting.path, &starting.version, starting.span, read)
}

/// Where a thread on rows of `path` goes, read off every lock: the rows must be the ones of `version`.
pub(super) fn place_on_diff(
    diff: &SharedDiff,
    path: &str,
    version: &str,
    span: DiffSpan,
    read: &dyn Fn(&std::path::Path, &gitdiff::DiffRange, &[gitdiff::ChangedFile]) -> Vec<gitdiff::FileDiff>,
) -> Result<Place, ThreadRefused> {
    let rows = diff.rows_of(path, read).map_err(|_| ThreadRefused::Gone)?;
    if rows.version != version {
        return Err(ThreadRefused::DocumentChanged);
    }
    span_place(&rows.hunks, span)
}

fn start_diff(inner: &Inner, starting: StartingDiff) {
    let diff = inner.state().shares.hosted.get(&starting.share).and_then(|hosted| hosted.diff.clone());
    let Some(diff) = diff else { return };
    let found = diff_place(&diff, &starting, &read_files);
    let mut state = inner.state();
    let (now, id, share, path) = (state.shares.now(), state.shares.free_thread_id(), starting.share.clone(), starting.path.clone());
    let Some(hosted) = state.shares.hosted.get_mut(&share).filter(|hosted| hosted.ended.is_none()) else { return };
    if hosted.start_diff_found(now, starting, id, found) {
        state.shares.hand_thread_work_over(ThreadWork::LookDiff { share, path });
    }
    publish_threads(&mut state);
}

/// Where each thread on the file of the diff at `path` is now. A file that left the diff or is held has none: its threads are outdated.
/// Err when the file could not be read: where its threads are is not known, so they keep their place.
pub(super) fn found_on_diff(
    threads: &SharedThreads,
    diff: &SharedDiff,
    path: &str,
    read: &dyn Fn(&std::path::Path, &gitdiff::DiffRange, &[gitdiff::ChangedFile]) -> Vec<gitdiff::FileDiff>,
) -> Result<Found, NoRows> {
    let quotes = threads.held().quotes(&Board::Diff(path.to_owned()));
    if quotes.is_empty() {
        return Ok(Found::new());
    }
    let rows = match diff.rows_of(path, read) {
        Err(NoRows::Unreadable) => return Err(NoRows::Unreadable),
        rows => rows.ok(),
    };
    let near = |span: Option<DiffSpan>, line| span.unwrap_or(DiffSpan { start: DiffPoint { side: ::share::wire::DiffSide::New, line }, end: DiffPoint { side: ::share::wire::DiffSide::New, line } });
    Ok(quotes
        .into_iter()
        .map(|quote| {
            let found = rows.as_ref().and_then(|rows| find_rows(&rows.hunks, &quote.quote, near(quote.span, quote.line)));
            (quote.thread, found.map(|(span, kinds)| Spot { line: span.start.line, span: Some(span), kinds }))
        })
        .collect())
}

fn look_diff(inner: &Inner, share: &str, path: &str) {
    let (diff, threads) = {
        let mut state = inner.state();
        let Some((diff, threads)) = state.shares.hosted.get(share).and_then(|hosted| Some((hosted.diff.clone()?, hosted.threads.clone()))) else {
            // No look again either: a look handed over for a share without its diff would wait for ever.
            state.shares.diff_looked_at(share, path);
            return;
        };
        (diff, threads)
    };
    let found = found_on_diff(&threads, &diff, path, &read_files);
    let mut state = inner.state();
    let now = state.shares.now();
    let found = match found {
        Ok(found) => {
            state.shares.diff_looked_at(share, path);
            found
        }
        Err(_unreadable) => {
            state.shares.look_at_diff_later(share, path, now);
            return;
        }
    };
    if found.is_empty() {
        return;
    }
    let Some(hosted) = state.shares.hosted.get_mut(share).filter(|hosted| hosted.ended.is_none()) else { return };
    let changes = hosted.threads.held().place_at(&Board::Diff(path.to_owned()), &found, now);
    if !changes.is_empty() {
        hosted.threads_changed(now, changes);
        publish_threads(&mut state);
    }
}

fn look(inner: &Inner, share: &str, path: &str) {
    let (documents, threads) = {
        let mut state = inner.state();
        // Taken before the file is read, so a change after the read makes another look.
        state.shares.thread_looks.remove(&(share.to_owned(), path.to_owned()));
        let Some(hosted) = state.shares.hosted.get(share) else { return };
        (hosted.documents.clone(), hosted.threads.clone())
    };
    let Some(text) = documents.and_then(|documents| documents.markdown(&documents.id_of(path)?).ok()) else { return };
    // The search takes long in a long file with many threads, so no lock is held for it. Only this thread moves a passage.
    let quotes = threads.held().quotes(&Board::Document(path.to_owned()));
    let found = find_again(&text, quotes);
    let mut state = inner.state();
    let now = state.shares.now();
    let Some(hosted) = state.shares.hosted.get_mut(share).filter(|hosted| hosted.ended.is_none()) else { return };
    let changes = hosted.threads.held().place_at(&Board::Document(path.to_owned()), &found, now);
    if !changes.is_empty() {
        hosted.threads_changed(now, changes);
        publish_threads(&mut state);
    }
}

#[cfg(test)]
#[path = "thread_requests_tests.rs"]
mod tests;
