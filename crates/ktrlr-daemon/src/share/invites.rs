//! Invite links on the host side: one link per share, which lets in up to `uses` guests, each on a nameplate of its own. The task that
//! listens for knocks is `gateway::invite_host`. It asks this module's checks through a report, so every decision runs under the state
//! lock and on the share clock, and no task reads the share's state itself.

use ::share::{Invite, RefuseWhy, Task};
use ktrlr_ops::agent::share::{ShareGuestState, ShareLinkOff, ShareLinkView, ShareRole};

use super::{Engine, Hosted, MAX_GUESTS};

/// Denied guests and failed pairings after which the link turns itself off. Anyone who has the room id can knock and fail, so this is a
/// nuisance a host answers with a new link, never a way in.
pub(super) const DENIALS_TO_OFF: u8 = 5;

/// How long a guest that came by link may wait to be allowed before it is denied. The host may be away, and a link is out in the open.
pub(super) const LINK_ASK_MS: u64 = 2 * 60 * 1000;

pub(super) struct InviteLink {
    invite: Invite,
    room: String,
    role: ShareRole,
    uses: u8,
    used: u8,
    expires_at: Option<u64>,
    denials: u8,
    off: Option<ShareLinkOff>,
    /// Knocks the host answered with a nameplate whose pairing has not ended yet. They count against the places the link has left.
    pairing: u8,
    task: Option<Task>,
}

impl InviteLink {
    pub(super) fn new(invite: Invite, role: ShareRole, uses: u8, expires_at: Option<u64>, task: Task) -> InviteLink {
        InviteLink { room: invite.room(), invite, role, uses, used: 0, expires_at, denials: 0, off: None, pairing: 0, task: Some(task) }
    }

    /// Ends the task that listens for knocks. Its room has no listener from then on, so a knock reads as no one answering.
    pub(super) fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }

    fn expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|at| now >= at)
    }

    /// Turns the link off for a time that ran out. Answers whether it did.
    fn settle(&mut self, now: u64) -> bool {
        if self.off.is_none() && self.expired(now) {
            self.off = Some(ShareLinkOff::Expired);
            return true;
        }
        false
    }

    pub(super) fn view(&self, now: u64) -> ShareLinkView {
        ShareLinkView {
            link: self.invite.link(),
            role: self.role,
            uses: self.uses,
            used: self.used,
            expires_at: self.expires_at,
            expires_in_ms: self.expires_at.map(|at| at.saturating_sub(now)),
            denials: self.denials,
            off: self.off.or(self.expired(now).then_some(ShareLinkOff::Expired)),
        }
    }

    /// A guest was denied, or a pairing on this link failed.
    pub(super) fn denied(&mut self) {
        self.denials = self.denials.saturating_add(1);
        if self.denials >= DENIALS_TO_OFF && self.off.is_none() {
            self.off = Some(ShareLinkOff::Denials);
        }
    }

    /// A guest of this link was allowed in.
    pub(super) fn allowed(&mut self) {
        self.used = self.used.saturating_add(1);
        if self.used >= self.uses && self.off.is_none() {
            self.off = Some(ShareLinkOff::UsedUp);
        }
    }
}

fn refusal(off: ShareLinkOff) -> RefuseWhy {
    match off {
        ShareLinkOff::Expired => RefuseWhy::Expired,
        ShareLinkOff::UsedUp => RefuseWhy::UsedUp,
        ShareLinkOff::Off | ShareLinkOff::Denials => RefuseWhy::Off,
    }
}

impl Hosted {
    /// A knock on `room`: answers whether the host lets the guest pair now, or why not. A knock that is let through holds one of the link's
    /// places until its pairing ends. The bool says the share's view changed.
    pub(super) fn link_knock(&mut self, room: &str, now: u64) -> (Result<(), RefuseWhy>, bool) {
        let occupied = self.occupied();
        let Some(link) = self.invite.as_mut().filter(|link| link.room == room) else { return (Err(RefuseWhy::Off), false) };
        let moved = link.settle(now);
        if let Some(off) = link.off {
            return (Err(refusal(off)), moved);
        }
        if link.used >= link.uses {
            link.off = Some(ShareLinkOff::UsedUp);
            return (Err(RefuseWhy::UsedUp), true);
        }
        let held = usize::from(link.pairing);
        if usize::from(link.used) + held >= usize::from(link.uses) || occupied + held >= MAX_GUESTS {
            return (Err(RefuseWhy::Busy), moved);
        }
        link.pairing += 1;
        (Ok(()), moved)
    }

    /// A pairing on `room` ended with a guest. Answers its role, or none when the link was replaced, turned off or the share ended meanwhile:
    /// the caller then gives the guest's place on the allow list back.
    pub(super) fn link_paired(&mut self, room: &str, now: u64) -> Option<ShareRole> {
        let link = self.invite.as_mut().filter(|link| link.room == room)?;
        link.pairing = link.pairing.saturating_sub(1);
        link.settle(now);
        link.off.is_none().then_some(link.role)
    }

    /// A pairing on `room` ended with no guest. `guest_fault`: the guest or someone who knows the link broke it (a wrong secret, a name that
    /// cannot be used, no answer in time), which counts toward turning the link off. Answers whether the view changed.
    pub(super) fn link_failed(&mut self, room: &str, guest_fault: bool) -> bool {
        let Some(link) = self.invite.as_mut().filter(|link| link.room == room) else { return false };
        link.pairing = link.pairing.saturating_sub(1);
        if !guest_fault {
            return false;
        }
        link.denied();
        true
    }

    /// `share.uninvite`. Answers whether the link was working.
    pub(super) fn uninvite(&mut self, now: u64) -> bool {
        let Some(link) = self.invite.as_mut() else { return false };
        link.settle(now);
        if link.off.is_some() {
            return false;
        }
        link.off = Some(ShareLinkOff::Off);
        true
    }

    /// A guest that came by `room` was allowed in.
    pub(super) fn link_guest_allowed(&mut self, room: Option<&str>) {
        if let Some(link) = self.invite.as_mut().filter(|link| Some(link.room.as_str()) == room) {
            link.allowed();
        }
    }

    /// Denies a guest that is requesting: it hears so, its link closes and its endpoint id is forgotten. A guest that came by the current link
    /// counts toward its denials. Answers whether the guest was requesting.
    pub(super) fn deny_requesting(&mut self, guest: u8, now: u64, engine: Option<&Engine>) -> bool {
        let Some(found) = self.guests.iter_mut().find(|g| g.id == guest && g.state == ShareGuestState::Requesting) else { return false };
        if let Some(out) = found.out.as_mut() {
            out.finish(Some(::share::wire::HostMsg::Denied));
        }
        found.out = None;
        found.state = ShareGuestState::Denied;
        if std::mem::take(&mut found.held)
            && let Some(engine) = engine
        {
            engine.forget(found.endpoint);
        }
        let room = found.from_link.clone();
        self.settle_waiting(now, |p| p.guest == guest, ktrlr_ops::agent::share::ProposalState::Dropped, true);
        if let Some(link) = self.invite.as_mut().filter(|link| Some(link.room.as_str()) == room.as_deref()) {
            link.denied();
        }
        true
    }

    /// The timers of the link: its time, and the guests that came by it and were not answered within `LINK_ASK_MS`. Answers whether anything moved.
    pub(super) fn link_tick(&mut self, now: u64, engine: Option<&Engine>) -> bool {
        let mut moved = self.invite.as_mut().is_some_and(|link| link.settle(now));
        let lapsed: Vec<u8> = self.guests.iter().filter(|g| g.state == ShareGuestState::Requesting && g.from_link.is_some() && now.saturating_sub(g.asked_at) >= LINK_ASK_MS).map(|g| g.id).collect();
        for id in lapsed {
            moved |= self.deny_requesting(id, now, engine);
        }
        moved
    }
}
