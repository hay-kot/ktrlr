//! What a guest is told about the share itself: the session's name and which parts it has. The name is the host's, cleaned and cut before
//! it leaves; no path, repo or session id goes with it.

use ::share::wire::{HostMsg, SharePart, clean_session};
use ktrlr_ops::agent::share::ShareGuestState;

use super::Hosted;
use crate::State;

/// Every share has these three: its conversation, its chat and its people. The documents and the tasks come with a switch (`share.parts`).
const PARTS: [SharePart; 3] = [SharePart::Agent, SharePart::Chat, SharePart::People];

pub(super) fn part_word(part: SharePart) -> Option<&'static str> {
    match part {
        SharePart::Agent => Some("agent"),
        SharePart::Chat => Some("chat"),
        SharePart::People => Some("people"),
        SharePart::Documents => Some("documents"),
        SharePart::Tasks => Some("tasks"),
        SharePart::Diff => Some("diff"),
        SharePart::Other => None,
    }
}

impl Hosted {
    pub(super) fn about(&self) -> HostMsg {
        let documents = self.shows_documents().then_some(SharePart::Documents);
        let tasks = self.tasks.on().then_some(SharePart::Tasks);
        let diff = self.shows_diff().then_some(SharePart::Diff);
        HostMsg::About { session: self.session_name.clone(), parts: PARTS.into_iter().chain(documents).chain(tasks).chain(diff).collect() }
    }

    pub(super) fn rename(&mut self, name: &str) {
        let name = clean_session(name).unwrap_or_default();
        if self.ended.is_some() || self.session_name == name {
            return;
        }
        self.session_name = name;
        for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
            if let Some(out) = &guest.out {
                out.push(self.about());
            }
        }
    }
}

/// The name of `session` is `name` now: the guests of its shares read the new one.
pub(crate) fn session_named(state: &mut State, session: &str, name: &str) {
    for hosted in state.shares.hosted.values_mut().filter(|h| h.session == session) {
        hosted.rename(name);
    }
}
