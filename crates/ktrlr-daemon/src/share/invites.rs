//! Invite links on the host side: one link per share, which lets in up to `uses` guests, each on a nameplate of its own. The task that
//! listens for knocks is `gateway::invite_host`. It asks this module's checks through a report, so every decision runs under the state
//! lock and on the share clock, and no task reads the share's state itself.

use ::share::{Invite, RefuseWhy, Task};
use ktrlr_ops::agent::share::{ShareGuestState, ShareLinkOff, ShareLinkView, ShareRole};

use tokio::sync::oneshot;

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
    /// Someone else holds the room on the code server, so the host's task cannot take it back.
    taken: bool,
    task: Option<Task>,
    stop: Option<oneshot::Sender<()>>,
}

impl InviteLink {
    pub(super) fn new(invite: Invite, role: ShareRole, uses: u8, expires_at: Option<u64>, task: Task, stop: oneshot::Sender<()>) -> InviteLink {
        InviteLink { room: invite.room(), invite, role, uses, used: 0, expires_at, denials: 0, off: None, pairing: 0, taken: false, task: Some(task), stop: Some(stop) }
    }

    /// The text to hand out. `share.link` is the only reader.
    pub(super) fn text(&self) -> String {
        self.invite.link()
    }

    /// Tells the task that listens for knocks to give its room up, and turns the link off. Answers the task, so a caller that is about to
    /// listen on a new room can wait until the old one is gone from the code server. A knock reads as no one answering from then on.
    pub(super) fn stop(&mut self) -> Option<Task> {
        self.off.get_or_insert(ShareLinkOff::Off);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.task.take()
    }

    pub(super) fn room(&self) -> &str {
        &self.room
    }

    /// Whether the host's task should hold the room: the link works and has not been replaced.
    pub(super) fn wants_room(&self, now: u64) -> bool {
        self.off.is_none() && !self.expired(now)
    }

    pub(super) fn set_taken(&mut self, taken: bool) -> bool {
        std::mem::replace(&mut self.taken, taken) != taken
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

    pub(super) fn view(&self, now: u64, unconnected: usize) -> ShareLinkView {
        ShareLinkView {
            role: self.role,
            uses: self.uses,
            used: self.used,
            expires_at: self.expires_at,
            expires_in_ms: self.expires_at.map(|at| at.saturating_sub(now)),
            denials: self.denials,
            off: self.off.or(self.expired(now).then_some(ShareLinkOff::Expired)),
            taken: self.taken,
            unconnected: u8::try_from(unconnected).unwrap_or(u8::MAX),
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
    /// Guests of `room` that asked to join or paired and have not connected: each takes a place once the host allows it.
    fn link_waiting(&self, room: &str) -> usize {
        let asking = self.guests.iter().filter(|g| g.state == ShareGuestState::Requesting && g.from_link.as_deref() == Some(room)).count();
        asking + self.link_peers(room)
    }

    /// Guests that paired by `room` and have not sent their hello.
    pub(super) fn link_peers(&self, room: &str) -> usize {
        self.peers.iter().filter(|p| p.from_link.as_deref() == Some(room)).count()
    }

    /// Whether guests that came by `room` may still get in: the link is the current one and is not off, denied or out of time. A link that
    /// let in all its guests still counts, so its guests keep today's answer from `share.allow`.
    pub(super) fn link_works(&self, room: &str, now: u64) -> bool {
        self.invite.as_ref().is_some_and(|link| link.room == room && !link.expired(now) && matches!(link.off, None | Some(ShareLinkOff::UsedUp)))
    }

    /// Whether `guest`, which waits for the host, came by a link that no longer lets guests in. The host may not allow it.
    pub(super) fn guest_link_dead(&self, guest: u8, now: u64) -> bool {
        self.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Requesting).and_then(|g| g.from_link.as_deref()).is_some_and(|room| !self.link_works(room, now))
    }

    /// Whether the link that `guest` came by let in all its guests: the host may not allow another one by it.
    pub(super) fn guest_link_used_up(&self, guest: u8) -> bool {
        let Some(link) = self.invite.as_ref() else { return false };
        self.guests.iter().any(|g| g.id == guest && g.from_link.as_deref() == Some(link.room.as_str())) && link.used >= link.uses
    }

    /// A knock on `room`: answers whether the host lets the guest pair now, or why not. A knock that is let through holds one of the link's
    /// places until its pairing ends. The bool says the share's view changed.
    pub(super) fn link_knock(&mut self, room: &str, now: u64) -> (Result<(), RefuseWhy>, bool) {
        let occupied = self.occupied();
        let waiting = self.link_waiting(room);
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
        // A guest that asked or paired by this link and is not allowed yet will use a place when the host allows it.
        if usize::from(link.used) + held + waiting >= usize::from(link.uses) || occupied + held >= MAX_GUESTS {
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
    pub(super) fn link_failed(&mut self, room: &str, guest_fault: bool, now: u64, engine: Option<&Engine>) -> bool {
        let Some(link) = self.invite.as_mut().filter(|link| link.room == room) else { return false };
        link.pairing = link.pairing.saturating_sub(1);
        if !guest_fault {
            return false;
        }
        link.denied();
        self.drop_guests_of_a_dead_link(now, engine);
        true
    }

    /// Turns the current link off for good, as a new link replaces it, and drops its guests that did not get in yet. Answers the task that
    /// held its room.
    pub(super) fn stop_invite(&mut self, now: u64, engine: Option<&Engine>) -> Option<Task> {
        let link = self.invite.as_mut()?;
        let room = link.room.clone();
        let task = link.stop();
        self.drop_unadmitted_guests_of(&room, now, engine);
        task
    }

    /// `share.uninvite`. The guests that paired or asked by the link and wait are dropped: a host that turns a link off because it leaked must
    /// not be able to click Allow on a stranger. Answers whether the link was working.
    pub(super) fn uninvite(&mut self, now: u64, engine: Option<&Engine>) -> bool {
        let Some(link) = self.invite.as_mut() else { return false };
        link.settle(now);
        if link.off.is_some() {
            return false;
        }
        link.off = Some(ShareLinkOff::Off);
        self.drop_guests_of_a_dead_link(now, engine);
        true
    }

    /// A link that was turned off, that five denials turned off or that ran out of time takes the guests that paired or asked by it and wait
    /// with it: nobody who got in by a link the host gave up reaches Allow. These denials do not count against the link, which is off already.
    /// A link that let in all its guests is not dead: its guests keep waiting. Answers whether a guest was dropped.
    fn drop_guests_of_a_dead_link(&mut self, now: u64, engine: Option<&Engine>) -> bool {
        let Some(link) = self.invite.as_ref().filter(|link| link.expired(now) || matches!(link.off, Some(ShareLinkOff::Off | ShareLinkOff::Denials | ShareLinkOff::Expired))) else { return false };
        let room = link.room.clone();
        self.drop_unadmitted_guests_of(&room, now, engine)
    }

    /// Closes the pairings of `room` that have not said hello and denies its guests that wait for the host. Guests already allowed stay.
    fn drop_unadmitted_guests_of(&mut self, room: &str, now: u64, engine: Option<&Engine>) -> bool {
        let before = self.peers.len();
        self.peers.retain(|peer| {
            let of_room = peer.from_link.as_deref() == Some(room);
            if of_room && let Some(engine) = engine {
                engine.forget(peer.endpoint);
            }
            !of_room
        });
        let asking: Vec<u8> = self.guests.iter().filter(|g| g.state == ShareGuestState::Requesting && g.from_link.as_deref() == Some(room)).map(|g| g.id).collect();
        let dropped = self.peers.len() != before || !asking.is_empty();
        for id in asking {
            self.deny_without_count(id, now, engine);
        }
        dropped
    }

    /// Paired guests of the link that never sent a hello within `PEER_WAIT_MS` count as failed pairings of it, and each one gives its place back.
    /// Answers whether the link moved.
    pub(super) fn link_peer_gave_up(&mut self, room: &str, now: u64, engine: Option<&Engine>) -> bool {
        let Some(link) = self.invite.as_mut().filter(|link| link.room == room) else { return false };
        link.denied();
        self.drop_guests_of_a_dead_link(now, engine);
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
        let room = self.guests.iter().find(|g| g.id == guest).and_then(|g| g.from_link.clone());
        if !self.deny_without_count(guest, now, engine) {
            return false;
        }
        if let Some(link) = self.invite.as_mut().filter(|link| Some(link.room.as_str()) == room.as_deref()) {
            link.denied();
        }
        self.drop_guests_of_a_dead_link(now, engine);
        true
    }

    fn deny_without_count(&mut self, guest: u8, now: u64, engine: Option<&Engine>) -> bool {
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
        self.settle_waiting(now, |p| p.guest == guest, ktrlr_ops::agent::share::ProposalState::Dropped, true);
        true
    }

    /// The timers of the link: its time, and the guests that came by it and were not answered within `LINK_ASK_MS`. Answers whether anything moved.
    pub(super) fn link_tick(&mut self, now: u64, engine: Option<&Engine>) -> bool {
        let mut moved = self.invite.as_mut().is_some_and(|link| link.settle(now));
        moved |= self.drop_guests_of_a_dead_link(now, engine);
        let lapsed: Vec<u8> = self.guests.iter().filter(|g| g.state == ShareGuestState::Requesting && g.from_link.is_some() && now.saturating_sub(g.asked_at) >= LINK_ASK_MS).map(|g| g.id).collect();
        for id in lapsed {
            moved |= self.deny_requesting(id, now, engine);
        }
        moved
    }
}
