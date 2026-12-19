//! The host's list of messages guests propose. A proposal is text that waits for the host: it is kept, shown to the host and the
//! guests, and turns approved, rejected, withdrawn or dropped. Nothing here sends anything to the agent. `share.approve`
//! (`ops::approve`) is the one place that does, after it has turned a waiting proposal approved under the state lock.

use ::share::wire::{HostMsg, Proposal, ProposalState as Wire};
use ktrlr_ops::agent::share::{MAX_PROPOSAL_BYTES, MAX_WAITING_PER_GUEST, ProposalState, ShareDecider, ShareGuestState, ShareProposal};
use ktrlr_proto::{ErrorKind, RpcError};

use super::{Guest, Hosted};

/// Decided proposals a share keeps for the host and the guests to read; the oldest go first. Waiting ones are never dropped for room.
pub(super) const KEPT_DECIDED: usize = 50;

/// What a proposal's author is called when it gave no name.
const UNNAMED: &str = "a guest";

pub(super) struct Proposed {
    pub(super) view: ShareProposal,
    /// The order proposals came in, for a guest that was let in later and hides history.
    seq: u64,
}

fn wire_state(state: ProposalState) -> Wire {
    match state {
        ProposalState::Waiting => Wire::Waiting,
        ProposalState::Approved => Wire::Approved,
        ProposalState::Rejected => Wire::Rejected,
        ProposalState::Withdrawn => Wire::Withdrawn,
        ProposalState::Dropped => Wire::Dropped,
    }
}

fn wire_of(proposal: &ShareProposal) -> HostMsg {
    HostMsg::Proposal {
        proposal: Proposal {
            id: proposal.id.clone(),
            author: ::share::wire::GuestId(proposal.guest),
            author_name: proposal.author_name.clone(),
            text: proposal.text.clone(),
            at: proposal.at,
            state: wire_state(proposal.state),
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

fn conflict(message: String) -> RpcError {
    RpcError::new(ErrorKind::Conflict, message)
}

impl Guest {
    /// A guest the host can still act for: its link may be lost for a moment, but it did not leave and was not turned away.
    pub(super) fn is_here(&self) -> bool {
        matches!(self.state, ShareGuestState::Allowed | ShareGuestState::Lost)
    }
}

impl Hosted {
    pub(super) fn proposal_views(&self) -> Vec<ShareProposal> {
        self.proposals.iter().map(|p| p.view.clone()).collect()
    }

    /// Every allowed guest hears about `proposal`, unless it was let in later and hides history.
    fn tell(&self, proposal: &Proposed) {
        for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed && g.proposals_from <= proposal.seq) {
            if let Some(out) = &guest.out {
                out.push(wire_of(&proposal.view));
            }
        }
    }

    /// One guest hears every proposal it may see: when it is let in, and when it gets the conversation again after it fell behind.
    pub(super) fn tell_all_to(&self, guest: u8) {
        let Some(guest) = self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed) else { return };
        let Some(out) = &guest.out else { return };
        for proposal in self.proposals.iter().filter(|p| p.seq >= guest.proposals_from) {
            out.push(wire_of(&proposal.view));
        }
    }

    fn waiting_of(&self, guest: u8) -> usize {
        self.proposals.iter().filter(|p| p.view.guest == guest && p.view.state == ProposalState::Waiting).count()
    }

    /// Keeps a proposal a guest sent, when the guest is allowed in, the text and id are within their limits, no proposal of the share has
    /// that id, and the guest has fewer than three waiting. Anything else is ignored: a duplicate id never replaces the first, and the
    /// ids are unique across the share so that `share.approve` names one proposal. Answers whether it was kept.
    pub(super) fn propose(&mut self, now: u64, guest: u8, id: String, text: String) -> bool {
        let Some(author) = self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed) else { return false };
        let valid = !id.trim().is_empty() && id.chars().count() <= ::share::wire::MAX_PROPOSAL_ID_CHARS && !text.trim().is_empty() && text.len() <= MAX_PROPOSAL_BYTES;
        if !valid || self.proposals.iter().any(|p| p.view.id == id) || self.waiting_of(guest) >= MAX_WAITING_PER_GUEST {
            return false;
        }
        let author_name = if author.name.is_empty() { UNNAMED.to_owned() } else { author.name.clone() };
        let view = ShareProposal { id, guest, author_name, text, at: now, state: ProposalState::Waiting, decided_by: None, decided_at: None };
        let proposed = Proposed { view, seq: self.next_proposal };
        self.next_proposal += 1;
        self.tell(&proposed);
        self.proposals.push(proposed);
        true
    }

    /// Moves every waiting proposal that `pick` takes to `state`. `announce` tells the guests. Answers whether any moved.
    pub(super) fn settle_waiting(&mut self, now: u64, pick: impl Fn(&ShareProposal) -> bool, state: ProposalState, announce: bool) -> bool {
        let mut moved = false;
        for at in 0..self.proposals.len() {
            let proposal = &mut self.proposals[at];
            if proposal.view.state != ProposalState::Waiting || !pick(&proposal.view) {
                continue;
            }
            proposal.view.state = state;
            proposal.view.decided_at = Some(now);
            moved = true;
            if announce {
                self.tell(&self.proposals[at]);
            }
        }
        if moved {
            self.trim_decided();
        }
        moved
    }

    /// A guest takes back one of its own waiting proposals.
    pub(super) fn withdraw(&mut self, now: u64, guest: u8, id: &str) -> bool {
        self.guests.iter().any(|g| g.id == guest && g.state == ShareGuestState::Allowed) && self.settle_waiting(now, |p| p.guest == guest && p.id == id, ProposalState::Withdrawn, true)
    }

    fn trim_decided(&mut self) {
        let decided = self.proposals.iter().filter(|p| p.view.state != ProposalState::Waiting).count();
        let mut excess = decided.saturating_sub(KEPT_DECIDED);
        self.proposals.retain(|p| {
            let drop_it = excess > 0 && p.view.state != ProposalState::Waiting;
            excess -= usize::from(drop_it);
            !drop_it
        });
    }

    /// The waiting proposal `id` of a guest who is still here, or why there is none.
    fn waiting_index(&self, share: &str, id: &str) -> Result<usize, RpcError> {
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
    /// text, which the caller sends only when it approved.
    pub(super) fn decide(&mut self, share: &str, id: &str, now: u64, state: ProposalState, by: ShareDecider) -> Result<String, RpcError> {
        let at = self.waiting_index(share, id)?;
        let view = &mut self.proposals[at].view;
        view.state = state;
        view.decided_by = Some(by);
        view.decided_at = Some(now);
        let text = view.text.clone();
        self.tell(&self.proposals[at]);
        self.trim_decided();
        Ok(text)
    }

    /// An approved proposal whose message did not reach the agent's door goes back to waiting, so the host can try again: nothing was
    /// written, so it cannot go twice. If its guest is gone by now it is withdrawn instead.
    pub(super) fn undo_approval(&mut self, now: u64, id: &str) {
        let Some(at) = self.proposals.iter().position(|p| p.view.id == id && p.view.state == ProposalState::Approved) else { return };
        let here = self.guests.iter().any(|g| g.id == self.proposals[at].view.guest && g.is_here());
        let view = &mut self.proposals[at].view;
        view.decided_by = None;
        view.decided_at = None;
        if here {
            view.state = ProposalState::Waiting;
        } else {
            view.state = ProposalState::Withdrawn;
            view.decided_at = Some(now);
        }
        self.tell(&self.proposals[at]);
    }
}
