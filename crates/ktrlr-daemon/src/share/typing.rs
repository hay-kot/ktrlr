//! Who is typing a message. A guest's ping lasts `TYPING_MS`, the host's own `share.typing` the same. The host tells every allowed guest who
//! types when that set changes, and not more than twice a second, so a busy typist never uses the frame budget of a link.

use ::share::wire::{Can, HostMsg, Typist};
use ktrlr_ops::agent::share::ShareGuestState;

use super::{Hosted, TYPING_FRAME_GAP_MS, TYPING_MS, roles};

/// The name the guests read for a host whose user name is not one they may show.
pub(super) const HOST_NAME: &str = "The host";

impl Hosted {
    /// The people who type now, the host first: a guest counts while it is allowed in and its ping has not run out.
    fn typists(&self, now: u64) -> Vec<Typist> {
        let host = self.host_typing.iter().filter(|(until, _)| *until > now).map(|(_, name)| Typist { id: 0, name: name.clone() });
        let guests = self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed && g.typing_until.is_some_and(|until| until > now)).map(|g| Typist { id: g.id, name: g.name.clone() });
        host.chain(guests).collect()
    }

    /// A guest's typing ping, or its end (`on` false). A guest whose role does not list typing is ignored, and keeps its link: a role can
    /// drop while the frame is on its way. Answers whether who types changed.
    pub(super) fn guest_typing(&mut self, now: u64, guest: u8, on: bool) -> bool {
        let Some(found) = self.guests.iter_mut().find(|g| g.id == guest && g.state == ShareGuestState::Allowed && roles::can_of(g.role, false).contains(&Can::Typing)) else { return false };
        found.typing_until = on.then(|| now.saturating_add(TYPING_MS));
        self.typing_changed(now)
    }

    /// The host's own ping, as `share.typing` sends it. `name` is the host's user name, which the guests read.
    pub(super) fn host_typing(&mut self, now: u64, on: bool, name: &str) -> bool {
        self.host_typing = on.then(|| (now.saturating_add(TYPING_MS), ::share::wire::clean_name(name).unwrap_or_else(|| HOST_NAME.to_owned())));
        self.typing_changed(now)
    }

    /// Drops pings that ran out or belong to a guest that is no longer in, then tells the guests if who types differs from what they were
    /// told last and the last frame is at least `TYPING_FRAME_GAP_MS` old. A change inside that gap stays unsent until a later call, which
    /// the one-second tick makes. Answers whether who types differs from the last look, so the caller publishes the share.
    pub(super) fn typing_changed(&mut self, now: u64) -> bool {
        for guest in &mut self.guests {
            if guest.typing_until.is_some_and(|until| until <= now || guest.state != ShareGuestState::Allowed) {
                guest.typing_until = None;
            }
        }
        if self.host_typing.as_ref().is_some_and(|(until, _)| *until <= now) {
            self.host_typing = None;
        }
        let who = self.typists(now);
        let ids: Vec<u8> = who.iter().map(|t| t.id).collect();
        let moved = ids != self.typing_seen;
        self.typing_seen.clone_from(&ids);
        let gap_over = self.typing_sent_at.is_none_or(|at| now.saturating_sub(at) >= TYPING_FRAME_GAP_MS);
        if ids != self.typing_told && gap_over {
            for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
                if let Some(out) = &guest.out {
                    out.push(HostMsg::Typing { who: who.clone() });
                }
            }
            self.typing_told = ids;
            self.typing_sent_at = Some(now);
        }
        moved
    }
}
