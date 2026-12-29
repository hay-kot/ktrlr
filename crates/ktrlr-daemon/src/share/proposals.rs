//! The host's list of messages guests propose. A proposal is text that waits for the host: it is kept, shown to the host and the
//! guests, and turns approved, rejected, withdrawn (the guest took it back) or dropped (the guest left, was turned away or broke the
//! protocol, or the share ended, so it was never sent). Nothing here sends anything to the agent. `share.approve`
//! (`ops::approve`) is the one place that does, after it has turned a waiting proposal approved under the state lock.

use ::share::wire::{Can, HostMsg, Proposal, ProposalState as Wire};
use ktrlr_ops::agent::share::{MAX_PROPOSAL_BYTES, MAX_WAITING_PER_GUEST, ProposalState, ShareDecider, ShareDeciderKind, ShareGuestState, ShareProposal};
use ktrlr_proto::{ErrorKind, RpcError};
use sha2::{Digest, Sha256};

use super::{Guest, Hosted, roles};

/// Decided proposals a share keeps for the host and the guests to read; the ones that settled first go first. Waiting ones are never dropped for room.
pub(super) const KEPT_DECIDED: usize = 20;

/// The most proposals one guest may make in a share, kept or trimmed. It bounds `Hosted::used_ids`, which keeps every id for the share's life.
pub(super) const MAX_PROPOSALS_PER_GUEST: usize = 1000;

/// What a proposal's author is called when it gave no name.
const UNNAMED: &str = "a guest";

pub(super) struct Proposed {
    pub(super) view: ShareProposal,
    /// The order proposals came in, for a guest that was let in later and hides history.
    seq: u64,
    /// The order proposals stopped waiting in, none while it waits. The trim goes by it and not by `seq`: a guest could otherwise propose
    /// and withdraw enough to push out an older proposal at the moment the host approves it, before the approve is logged.
    settled: Option<u64>,
}

/// What the author of an approved message that never reached the agent reads. The host's own reason can name its computer, so it stays with the host.
const NOT_DELIVERED: &str = "The agent did not get it";

fn wire_state(state: ProposalState) -> Wire {
    match state {
        ProposalState::Waiting => Wire::Waiting,
        ProposalState::Approved => Wire::Approved,
        ProposalState::Rejected => Wire::Rejected,
        ProposalState::Withdrawn => Wire::Withdrawn,
        ProposalState::Dropped => Wire::Dropped,
    }
}

/// What `to` hears of `proposal`. A proposal that never reached the agent (withdrawn, rejected, dropped) tells its words to its author
/// only: another guest learns that the proposal ended, and nothing of what it said.
fn wire_of(proposal: &ShareProposal, to: u8) -> HostMsg {
    let hidden = matches!(proposal.state, ProposalState::Withdrawn | ProposalState::Rejected | ProposalState::Dropped) && proposal.guest != to;
    HostMsg::Proposal {
        proposal: Proposal {
            id: proposal.id.clone(),
            author: ::share::wire::GuestId(proposal.guest),
            author_name: proposal.author_name.clone(),
            text: if hidden { String::new() } else { proposal.text.clone() },
            at: proposal.at,
            state: wire_state(proposal.state),
            row: proposal.item.clone(),
            not_sent: proposal.not_sent.as_ref().filter(|_| proposal.guest == to).map(|_| NOT_DELIVERED.to_owned()),
        },
    }
}

fn state_word(state: ProposalState) -> &'static str {
    match state {
        ProposalState::Waiting => "waiting",
        ProposalState::Approved => "approved",
        ProposalState::Rejected => "rejected",
        ProposalState::Withdrawn => "withdrawn",
        ProposalState::Dropped => "dropped",
    }
}

/// Characters that draw nothing or turn the text around them. The same set as `is_invisible` in the app's `sharing/state.rs`: the host's card
/// and the author line the agent gets must show one name, and the app cannot link this crate (`the_author_name_is_the_one_the_app_shows` holds the two together).
pub(super) fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

const MAX_SHOWN_NAME: usize = 40;

/// The name the host's app shows for a guest (`shown_name` in `sharing/state.rs`): no control or invisible characters, at most 40 characters,
/// trimmed, and "A guest" when nothing is left.
pub(super) fn shown_name(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| !c.is_control() && !is_invisible(*c)).take(MAX_SHOWN_NAME).collect();
    let clean = clean.trim();
    if clean.is_empty() { "A guest".to_owned() } else { clean.to_owned() }
}

/// The name the host keeps for a guest who asks to join as `asked`, with the host's own name `host`. A name that reads as "You", which
/// names the viewer on every screen, or as the host gets " (guest)" after it, so a name line never passes a guest off as the viewer or the
/// host. Any other name stays as asked.
pub(super) fn guest_name(asked: &str, host: Option<&str>) -> String {
    let shown = shown_name(asked);
    let host = host.map(shown_name);
    let taken = |name: &str| name.eq_ignore_ascii_case("you") || name.eq_ignore_ascii_case(super::typing::HOST_NAME) || host.as_deref().is_some_and(|host| name.to_lowercase() == host.to_lowercase());
    if !taken(&shown) {
        return asked.to_owned();
    }
    const MARK: &str = " (guest)";
    let room = MAX_SHOWN_NAME - MARK.chars().count();
    format!("{}{MARK}", shown.chars().take(room).collect::<String>().trim_end())
}

/// `text` with every `<guest` and `</guest` (any case) turned into `&lt;guest` and `&lt;/guest`, so a guest cannot close its own block or open
/// another one under a name it chose. A fullwidth `<` (U+FF1C) counts as `<`, and invisible characters between the parts do not hide a tag:
/// the agent reads the text without them. Everything else stays as typed.
pub(super) fn escape_guest_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (at, &c) in chars.iter().enumerate() {
        if (c == '<' || c == '\u{FF1C}') && starts_guest_tag(&chars[at + 1..]) {
            out.push_str("&lt;");
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether `after` (the characters after a `<`) reads `guest` or `/guest`, skipping invisible characters, in any case.
fn starts_guest_tag(after: &[char]) -> bool {
    let mut visible = after.iter().filter(|c| !is_invisible(**c));
    let mut next = visible.clone().next();
    if next == Some(&'/') {
        visible.next();
        next = visible.clone().next();
    }
    next.is_some() && visible.take(5).map(char::to_ascii_lowercase).eq("guest".chars())
}

pub(super) fn escape_attribute(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The text the agent gets when the host approves a proposal of `author_name`: the guest's words in a block that names the author, as a
/// plain message. The digest names this text, and the card shows it, so the host approves what the agent reads.
pub(super) fn sent_text(author_name: &str, text: &str) -> String {
    let name = escape_attribute(&shown_name(author_name));
    crate::conversation::plain_for_agent(&format!("<guest name=\"{name}\">\n{}\n</guest>", escape_guest_tags(text)))
}

/// The guest's words in `sent`, a text `sent_text` made: the block taken off and each `&lt;` that `escape_guest_tags` put before a tag
/// turned back into `<`. None for text of any other shape. This reads the shape only: it is for text the daemon already knows it sent
/// (`super::sender_of`), never a reason on its own to believe a name. A guest who typed `&lt;guest` itself gets `<guest` back.
pub(super) fn words_of(sent: &str) -> Option<String> {
    // `sent_text` puts the block behind the one plain-text character of `plain_for_agent`.
    let rest = sent.strip_prefix('\u{200B}')?.strip_prefix("<guest name=\"")?;
    let (_, rest) = rest.split_once("\">\n")?;
    let body = rest.strip_suffix("\n</guest>")?;
    let chars: Vec<char> = body.chars().collect();
    let mut out = String::with_capacity(body.len());
    let mut at = 0;
    while at < chars.len() {
        if chars[at..].starts_with(&['&', 'l', 't', ';']) && starts_guest_tag(&chars[at + 4..]) {
            out.push('<');
            at += 4;
        } else {
            out.push(chars[at]);
            at += 1;
        }
    }
    Some(out)
}

/// The digest of a proposal's exact text: SHA-256, in lower-case hex. A host that approves with the digest it was shown can never send other text.
pub(super) fn digest_of(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn conflict(message: String) -> RpcError {
    RpcError::new(ErrorKind::Conflict, message)
}

impl Guest {
    /// A guest the host can still act for: its link may be lost for a moment, but it did not leave, was not turned away and did not
    /// break the protocol (a link that broke it is as gone as a removed guest).
    pub(super) fn is_here(&self) -> bool {
        self.state == ShareGuestState::Allowed || self.state == ShareGuestState::Lost
    }
}

impl Hosted {
    pub(super) fn proposal_views(&self) -> Vec<ShareProposal> {
        self.proposals.iter().map(|p| p.view.clone()).collect()
    }

    /// Every allowed guest hears about `proposal`, unless it was let in later and hides history.
    fn tell(&self, proposal: &Proposed) {
        debug_assert!(proposal.view.threads.is_none(), "a send of threads goes to no guest as a proposal");
        for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed && g.proposals_from <= proposal.seq) {
            if let Some(out) = &guest.out {
                out.push(wire_of(&proposal.view, guest.id));
            }
        }
    }

    /// Tells of proposal `at`, which moved: every guest, or for a send of threads its sender alone, in an answer that holds no text. A send can hold
    /// threads that other guests may not see.
    pub(super) fn tell_at(&mut self, at: usize) {
        if self.proposals[at].view.threads.is_some() {
            let view = self.proposals[at].view.clone();
            self.tell_sending(&view);
        } else {
            self.tell(&self.proposals[at]);
        }
    }

    /// Keeps a new proposal and tells of it.
    pub(super) fn keep_proposal(&mut self, view: ShareProposal) {
        self.proposals.push(Proposed { view, seq: self.next_proposal, settled: None });
        self.next_proposal += 1;
        self.tell_at(self.proposals.len() - 1);
    }

    /// One guest hears where the share stands -- every proposal it may see, the earlier chat and the tasks: when it is let in, when it comes back, and when it gets the conversation again after it fell behind.
    pub(super) fn tell_all_to(&self, guest: u8) {
        let Some(guest) = self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed) else { return };
        let Some(out) = &guest.out else { return };
        for proposal in self.proposals.iter().filter(|p| p.seq >= guest.proposals_from && p.view.threads.is_none()) {
            out.push(wire_of(&proposal.view, guest.id));
        }
        self.tell_waiting_sends_to(guest.id);
        let lines = self.chat_since(guest.chat_from);
        if !lines.is_empty() {
            out.push(HostMsg::ChatHistory { lines });
        }
        self.tell_documents_to(&guest.open_documents, out);
        self.tell_diff_to(&guest.open_diff, guest.reads_diff, guest.threads_from, out);
        self.tell_threads_to(guest, out);
        self.tell_tasks_to(out);
    }

    pub(super) fn waiting_of(&self, guest: u8) -> usize {
        self.proposals.iter().filter(|p| p.view.guest == guest && p.view.state == ProposalState::Waiting).count()
    }

    /// Keeps a proposal a guest sent, when the guest is allowed in, the text and id are within their limits, the share never used
    /// that id (a decided and trimmed proposal keeps its id taken), and the guest has fewer than three waiting. The ids are unique across the share so that `share.approve` names one
    /// proposal. A proposal that is refused is never kept and no one else hears of it, but its author hears it back as dropped, so it
    /// does not wait for an answer that never comes (a duplicate id of its own tells it that proposal's state instead). Answers whether it was kept.
    pub(super) fn propose(&mut self, now: u64, guest: u8, id: String, text: String) -> bool {
        let Some(author) = self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed && roles::can_of(g.role, false).contains(&Can::Propose)) else {
            self.echo_dropped(now, guest, id, text);
            return false;
        };
        let valid = ::share::wire::valid_proposal_id(&id) && !::share::wire::is_blank(&text) && text.len() <= MAX_PROPOSAL_BYTES;
        let made = self.used_ids.values().filter(|by| **by == guest).count();
        let taken = self.proposals.iter().find(|p| p.view.id == id);
        if !valid || self.used_ids.contains_key(&id) || made >= MAX_PROPOSALS_PER_GUEST || self.waiting_of(guest) >= MAX_WAITING_PER_GUEST {
            match taken.filter(|p| p.view.guest == guest) {
                Some(own) => self.tell_author(guest, wire_of(&own.view, guest)),
                None => self.echo_dropped(now, guest, id, text),
            }
            return false;
        }
        let author_name = if author.name.is_empty() { UNNAMED.to_owned() } else { author.name.clone() };
        self.used_ids.insert(id.clone(), guest);
        let sent = sent_text(&author_name, &text);
        let digest = digest_of(&sent);
        let view = ShareProposal {
            id,
            guest,
            author_name,
            text,
            sent,
            digest,
            at: now,
            state: ProposalState::Waiting,
            decided_by: None,
            decided_at: None,
            item: None,
            from_guest: true,
            by_role: false,
            declined: None,
            not_sent: None,
            threads: None,
        };
        self.keep_proposal(view);
        true
    }

    fn tell_author(&self, guest: u8, msg: HostMsg) {
        if let Some(out) = self.guests.iter().find(|g| g.id == guest).and_then(|g| g.out.as_ref()) {
            out.push(msg);
        }
    }

    /// Tells the author of a refused proposal, and no one else, that it was dropped.
    fn echo_dropped(&self, now: u64, guest: u8, id: String, text: String) {
        let author_name = self.guests.iter().find(|g| g.id == guest).map_or_else(|| UNNAMED.to_owned(), |g| if g.name.is_empty() { UNNAMED.to_owned() } else { g.name.clone() });
        let digest = digest_of(&text);
        let view = ShareProposal {
            id,
            guest,
            author_name,
            text,
            sent: String::new(),
            digest,
            at: now,
            state: ProposalState::Dropped,
            decided_by: None,
            decided_at: Some(now),
            item: None,
            from_guest: true,
            by_role: false,
            declined: None,
            not_sent: None,
            threads: None,
        };
        self.tell_author(guest, wire_of(&view, guest));
    }

    /// Moves every waiting proposal that `pick` takes to `state`. `announce` tells the guests. Answers whether any moved.
    pub(super) fn settle_waiting(&mut self, now: u64, pick: impl Fn(&ShareProposal) -> bool, state: ProposalState, announce: bool) -> bool {
        // A dropped guest's or share's messages that wait for the agent under a ticket are dropped with the cards.
        if state == ProposalState::Dropped {
            self.take_back_tickets(&pick);
        }
        let mut moved = false;
        for at in 0..self.proposals.len() {
            let settled = self.next_settled();
            let proposal = &mut self.proposals[at];
            if proposal.view.state != ProposalState::Waiting || !pick(&proposal.view) {
                continue;
            }
            proposal.view.state = state;
            proposal.view.decided_at = Some(now);
            proposal.settled = Some(settled);
            moved = true;
            if announce {
                self.tell_at(at);
            }
        }
        if moved {
            self.trim_decided();
        }
        moved
    }

    /// Takes back the tickets of the proposals `pick` names. Each message that has not reached the agent is a card again, waiting for the
    /// host, and its author hears it. Answers whether a ticket was taken.
    pub(super) fn take_back_tickets(&mut self, pick: impl Fn(&ShareProposal) -> bool) -> bool {
        let taken: Vec<String> = self.tickets.iter().filter(|(_, (_, proposal))| self.proposals.iter().any(|p| p.view.id == *proposal && pick(&p.view))).map(|(ticket, _)| ticket.clone()).collect();
        for ticket in &taken {
            let Some((_, proposal)) = self.tickets.remove(ticket) else { continue };
            let Some(at) = self.proposals.iter().position(|p| p.view.id == proposal && p.view.state == ProposalState::Approved && p.view.item.is_none()) else { continue };
            let back = &mut self.proposals[at];
            back.settled = None;
            back.view.state = ProposalState::Waiting;
            back.view.by_role = false;
            back.view.decided_by = None;
            back.view.decided_at = None;
            back.view.not_sent = None;
            self.tell_at(at);
        }
        self.queue_moved |= !taken.is_empty();
        !taken.is_empty()
    }

    /// The host took the Editor's message with ticket `ticket` out of the queue before it reached the agent: Remove, or Edit, which sends the
    /// words as the host's own message. The proposal is turned down by `by`, so it reads neither as approved nor as sent, and no lowering
    /// brings it back as a card. Answers the proposal, none when the ticket is not this share's.
    pub(super) fn turn_down_ticket(&mut self, ticket: &str, now: u64, by: ShareDecider) -> Option<String> {
        let (_, proposal) = self.tickets.remove(ticket)?;
        self.queue_moved = true;
        let at = self.proposals.iter().position(|p| p.view.id == proposal && p.view.state == ProposalState::Approved && p.view.item.is_none())?;
        self.proposals[at].settled = Some(self.next_settled());
        let view = &mut self.proposals[at].view;
        view.state = ProposalState::Rejected;
        view.by_role = false;
        view.not_sent = None;
        view.decided_by = Some(by);
        view.decided_at = Some(now);
        self.tell_at(at);
        Some(proposal)
    }

    /// The write of the Editor's message with ticket `ticket` failed before the message had a row: the conversation shows it to the host as
    /// not sent. The ticket goes, so a later lowering brings no second copy as a card, and the proposal stays approved with `not_sent`, as a
    /// failed `share.approve` leaves it. Answers whether the ticket was this share's.
    pub(super) fn ticket_not_sent(&mut self, ticket: &str, why: &str) -> bool {
        let Some((_, proposal)) = self.tickets.remove(ticket) else { return false };
        if let Some(at) = self.proposals.iter().position(|p| p.view.id == proposal && p.view.state == ProposalState::Approved && p.view.item.is_none()) {
            self.proposals[at].view.not_sent = Some(why.to_owned());
            self.tell_at(at);
        }
        true
    }

    /// A guest takes back one of its own waiting proposals.
    pub(super) fn withdraw(&mut self, now: u64, guest: u8, id: &str) -> bool {
        self.guests.iter().any(|g| g.id == guest && g.state == ShareGuestState::Allowed) && self.settle_waiting(now, |p| p.guest == guest && p.id == id, ProposalState::Withdrawn, true)
    }

    /// Drops waiting proposal `id` and tells of it.
    pub(super) fn drop_waiting(&mut self, now: u64, id: &str) {
        self.settle_waiting(now, |p| p.id == id, ProposalState::Dropped, true);
    }

    fn next_settled(&self) -> u64 {
        self.proposals.iter().filter_map(|p| p.settled).max().map_or(0, |last| last + 1)
    }

    /// Keeps the `KEPT_DECIDED` proposals that settled last, every waiting one, and every one that is still on its way to the agent.
    fn trim_decided(&mut self) {
        let mut settled: Vec<u64> = self.proposals.iter().filter_map(|p| p.settled).collect();
        settled.sort_unstable_by(|a, b| b.cmp(a));
        if let Some(&newest_to_drop) = settled.get(KEPT_DECIDED) {
            let under_way: Vec<String> = self.proposals.iter().filter(|p| self.is_under_way(&p.view.id)).map(|p| p.view.id.clone()).collect();
            self.proposals.retain(|p| p.settled.is_none_or(|at| at > newest_to_drop) || under_way.contains(&p.view.id));
        }
    }

    /// The waiting proposal `id` of a guest who is still here, or why there is none.
    pub(super) fn waiting_index(&self, share: &str, id: &str) -> Result<usize, RpcError> {
        if self.ended.is_some() {
            return Err(conflict(format!("share {share} has ended")));
        }
        let Some(at) = self.proposals.iter().position(|p| p.view.id == id) else {
            return Err(RpcError::new(ErrorKind::NotFound, format!("share {share} has no proposal {id}")).hint("ktrl share show lists the proposals"));
        };
        let (state, guest) = (self.proposals[at].view.state, self.proposals[at].view.guest);
        if state != ProposalState::Waiting {
            return Err(conflict(format!("proposal {id} is not waiting: it is {}", state_word(state))).hint("only a waiting proposal can be approved or rejected"));
        }
        if !self.guests.iter().any(|g| g.id == guest && g.is_here()) {
            return Err(conflict(format!("the guest who proposed {id} is gone")).hint("what a guest who left proposed is never sent"));
        }
        Ok(at)
    }

    /// Turns the waiting proposal `id` to `state` and tells the guests; `approve` and `reject` call it under the state lock. Answers the
    /// text the agent gets (`ShareProposal.sent`), which the caller sends only when it approved.
    #[cfg(test)]
    pub(super) fn decide(&mut self, share: &str, id: &str, now: u64, state: ProposalState, by: ShareDecider) -> Result<String, RpcError> {
        self.decide_checked(share, id, None, now, state, by)
    }

    /// The waiting proposal `id`, when its text is the one `digest` names (any digest, when none is given). A stale digest is a conflict:
    /// the host decided on text that is not the text the proposal has now.
    pub(super) fn approvable(&self, share: &str, id: &str, digest: Option<&str>) -> Result<usize, RpcError> {
        let at = self.waiting_index(share, id)?;
        if let Some(digest) = digest
            && !digest.trim().eq_ignore_ascii_case(&self.proposals[at].view.digest)
        {
            return Err(conflict(format!("the text of proposal {id} is not the text that digest names")).hint("read the proposal again with share.show"));
        }
        Ok(at)
    }

    /// `decide`, for a call that carries the digest of the text it saw (`ShareProposal.sent`).
    pub(super) fn decide_checked(&mut self, share: &str, id: &str, digest: Option<&str>, now: u64, state: ProposalState, by: ShareDecider) -> Result<String, RpcError> {
        let at = self.approvable(share, id, digest)?;
        self.proposals[at].settled = Some(self.next_settled());
        let view = &mut self.proposals[at].view;
        view.state = state;
        // Only a decision of the daemon's own rule keeps the mark: a host that won the race against the worker approved it by hand.
        view.by_role = by.kind == ShareDeciderKind::Role;
        view.declined = None;
        view.decided_by = Some(by);
        view.decided_at = Some(now);
        let sent = view.sent.clone();
        self.tell_at(at);
        self.trim_decided();
        Ok(sent)
    }

    /// The log row for proposal `id`, which `decide_checked` has just settled. It holds the digest and the length of the text the agent got, never the text.
    pub(super) fn decision_row(&self, id: &str, on_behalf_of: Option<&str>) -> Option<sessions::share_decisions::ShareDecisionRow> {
        let view = &self.proposals.iter().find(|p| p.view.id == id)?.view;
        let by = view.decided_by.as_ref()?;
        Some(sessions::share_decisions::ShareDecisionRow {
            machine: sessions::LOCAL_MACHINE.to_owned(),
            share: self.id.clone(),
            session: self.session.clone(),
            agent: self.agent.clone(),
            conversation: self.conversation.clone(),
            guest: view.guest,
            guest_name: view.author_name.clone(),
            proposal: view.id.clone(),
            digest: view.digest.clone(),
            text_len: view.sent.len() as u64,
            decision: state_word(view.state).to_owned(),
            decided_kind: by.kind.word().to_owned(),
            decided_by: by.name.clone(),
            on_behalf_of: on_behalf_of.map(str::to_owned),
            decided_at: view.decided_at.unwrap_or_default(),
            item: None,
            guest_role: self.guests.iter().find(|g| g.id == view.guest).map(|g| g.role.word().to_owned()),
        })
    }

    /// The conversation row proposal `id` became, once `finish_approval` has it.
    pub(super) fn item_of(&self, id: &str) -> Option<String> {
        self.proposals.iter().find(|p| p.view.id == id).and_then(|p| p.view.item.clone())
    }

    /// What `share.approve` does once its send ended. The proposal is approved already and stays so, whatever the send answered: an error
    /// may come after the agent got the message, and approving it again would send it twice. A sent message records the row it became (none
    /// for one queued behind a running turn) and the guests hear it; a failed one gives the host an error that says what became of the proposal.
    pub(super) fn finish_approval(&mut self, id: &str, sent: Result<Option<String>, RpcError>) -> Result<(), RpcError> {
        match sent {
            Ok(item) => {
                if let Some(at) = self.proposals.iter().position(|p| p.view.id == id && p.view.state == ProposalState::Approved)
                    && let Some(item) = item
                {
                    self.proposals[at].view.item = Some(item);
                    self.tell_at(at);
                }
                Ok(())
            }
            Err(error) => {
                if let Some(proposal) = self.proposals.iter_mut().find(|p| p.view.id == id && p.view.state == ProposalState::Approved) {
                    proposal.view.not_sent = Some(error.message.clone());
                }
                if let Some(at) = self.proposals.iter().position(|p| p.view.id == id && p.view.not_sent.is_some()) {
                    self.tell_at(at);
                }
                Err(RpcError::new(error.data.kind, format!("proposal {id} is approved, but sending it failed and it may not have reached the agent: {}", error.message))
                    .hint("it is not sent again; ask the guest to propose it again if the agent did not get it"))
            }
        }
    }
}
