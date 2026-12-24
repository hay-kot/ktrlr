//! Chat between the people of a share. A line goes from the host or an allowed guest to every allowed guest, and the host keeps the last
//! `KEPT_LINES` in memory until the share ends. Nothing is stored, and nothing here reaches the agent: a line is never a proposal, never an
//! item of the conversation and never in the decision log.

use std::collections::VecDeque;

use ::share::wire::{Can, ChatLine, HostMsg, MAX_CHAT_BYTES, clean_chat_text, is_blank, valid_proposal_id};
use ktrlr_ops::agent::share::{ChatLineView, ShareGuestState};

use super::proposals::shown_name;
use super::typing::HOST_NAME;
use super::{Hosted, roles};

/// Lines a share keeps for the host's view, and a joined share for its guest's.
pub(crate) const KEPT_LINES: usize = 200;

/// The most lines one sender may add in `RATE_WINDOW_MS`: one a second. With a typing ping on top this stays under the link's frame
/// refill (`gateway::Timing::refill`, two a second), so a guest that chats as fast as it may never breaks its own link (audit A54).
pub(crate) const MAX_LINES_IN_WINDOW: usize = 10;
pub(crate) const RATE_WINDOW_MS: u64 = 10_000;

/// When one sender's recent lines were added, on the share clock.
#[derive(Default)]
pub(crate) struct Rate {
    at: VecDeque<u64>,
}

impl Rate {
    /// Whether a line at `now` fits the window, and counts it when it does.
    pub(crate) fn allow(&mut self, now: u64) -> bool {
        while self.at.front().is_some_and(|at| now.saturating_sub(*at) >= RATE_WINDOW_MS) {
            self.at.pop_front();
        }
        if self.at.len() >= MAX_LINES_IN_WINDOW {
            return false;
        }
        self.at.push_back(now);
        true
    }
}

pub(crate) fn valid_text(text: &str) -> bool {
    !is_blank(text) && text.len() <= MAX_CHAT_BYTES
}

/// Why the host's own line was not kept.
pub(crate) enum HostChatRefused {
    Invalid,
    TooFast,
}

pub(crate) fn view_of(line: &ChatLine) -> ChatLineView {
    ChatLineView { id: line.id.clone(), from: line.from, name: line.name.clone(), text: line.text.clone(), at: line.at }
}

impl Hosted {
    pub(super) fn chat_views(&self) -> Vec<ChatLineView> {
        self.chat.iter().map(view_of).collect()
    }

    /// Keeps a line from guest `guest` and tells every allowed guest, the sender included: its copy is the sender's confirmation. A line from a guest that
    /// is not allowed in or whose role does not list chat, with an id or text outside the limits, with an id the guest used before, or over
    /// the guest's rate is dropped, and the guest keeps its link: a role can drop while the frame is on its way. Answers whether it was kept.
    pub(super) fn guest_chat(&mut self, now: u64, guest: u8, id: String, text: String) -> bool {
        let Some(sender) = self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed && roles::can_of(g.role, false).contains(&Can::Chat)) else { return false };
        if !valid_proposal_id(&id) || !valid_text(&text) || self.chat.iter().any(|line| line.from == guest && line.id == id) {
            return false;
        }
        let name = shown_name(&sender.name);
        let text = clean_chat_text(&text);
        if is_blank(&text) || !self.chat_rates.entry(guest).or_default().allow(now) {
            return false;
        }
        self.add_line(ChatLine { id, from: guest, name, text, at: now });
        true
    }

    /// The host's own line, as `share.chat` sends it. `user` is the host's user name, which the guests read. The host has the same rate
    /// as a guest: an agent that calls `share.chat` in a loop must not fill the guests' queues (audit A58).
    pub(super) fn host_chat(&mut self, now: u64, user: &str, text: String) -> Result<(), HostChatRefused> {
        let text = clean_chat_text(&text);
        if !valid_text(&text) {
            return Err(HostChatRefused::Invalid);
        }
        if !self.chat_rates.entry(0).or_default().allow(now) {
            return Err(HostChatRefused::TooFast);
        }
        self.host_lines += 1;
        let id = format!("h-{}-{}", now, self.host_lines);
        let name = ::share::wire::clean_name(user).unwrap_or_else(|| HOST_NAME.to_owned());
        self.add_line(ChatLine { id, from: 0, name, text, at: now });
        Ok(())
    }

    fn add_line(&mut self, line: ChatLine) {
        for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
            if let Some(out) = &guest.out {
                out.push(HostMsg::Chat { line: line.clone() });
            }
        }
        self.chat.push_back(line);
        while self.chat.len() > KEPT_LINES {
            self.chat.pop_front();
        }
    }
}
