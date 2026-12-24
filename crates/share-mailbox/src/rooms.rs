//! Rooms: where a host's invite link waits. A room has one listener (the host), lasts the time the host asked for, and
//! hands each knocker a nameplate, one knocker at a time. The room id is derived from the link's secret, so the
//! server learns the id and never the secret.

use std::collections::HashMap;
use std::time::Duration;

use tokio::time::Instant;

use crate::Nameplate;
use crate::plates::Tx;
use crate::proto::{ErrorKind, MAX_ROOM_TTL_S, RefuseWhy, ServerMsg};
use crate::rate::RateKey;

/// How long a room outlives its dropped listener, for the holder of its token: a host whose network blinked comes back to
/// the same link.
pub(crate) const KEEP: Duration = Duration::from_secs(120);
/// The least time between two knocks on one room. A guesser who knows a room id gets one try per gap.
pub(crate) const KNOCK_GAP: Duration = Duration::from_secs(2);
/// How long a knock waits for the host before it ends. A host stuck on one knock would block the room for everyone.
pub(crate) const KNOCK_WAIT: Duration = Duration::from_secs(30);

const ROOM_ID_LEN: usize = 32;

pub(crate) fn is_room_id(room: &str) -> bool {
    room.len() == ROOM_ID_LEN && room.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

struct Listener {
    tx: Tx,
    attach: u64,
}

struct Knock {
    visit: u32,
    tx: Tx,
}

struct Room {
    generation: u64,
    owner: RateKey,
    token: String,
    expires: Instant,
    listener: Option<Listener>,
    /// When a room with no listener goes, once its listener dropped.
    kept_until: Option<Instant>,
    knock: Option<Knock>,
    last_knock: Option<Instant>,
    /// Until when the host's next `allocate` is free: the host answers a knock with a nameplate, and the knocker has
    /// paid for that knock already.
    host_credit_until: Option<Instant>,
    visits: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct RoomLimits {
    pub(crate) max_rooms: usize,
    pub(crate) max_per_owner: usize,
}

/// A listener connection's hold on a room. The ids tell it apart from a later room, or a later listener of the same room.
#[derive(Clone, Debug)]
pub(crate) struct ListenClaim {
    room: String,
    generation: u64,
    attach: u64,
    pub(crate) expires: Instant,
}

#[derive(Clone, Debug)]
pub(crate) struct KnockClaim {
    room: String,
    generation: u64,
    visit: u32,
    pub(crate) deadline: Instant,
}

pub(crate) enum KnockRefusal {
    NoListener,
    Busy,
}

#[derive(Default)]
pub(crate) struct Rooms {
    rooms: HashMap<String, Room>,
    next_id: u64,
    per_owner: HashMap<RateKey, usize>,
}

fn new_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random source works");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

impl Rooms {
    /// Makes `room`, or takes it back for the holder of `token`. A room that exists answers only to its token, whether
    /// or not a listener holds it, and a refusal looks like an unknown room. A taken-over listener hears `closed`.
    /// A returning listener keeps the room's first expiry: `ttl_s` sets it only for a new room. A token for a room the
    /// server forgot starts a new room with a new token.
    pub(crate) fn listen(&mut self, room: &str, token: Option<&str>, ttl_s: u32, tx: Tx, owner: RateKey, limits: RoomLimits, now: Instant) -> Result<(ListenClaim, String), ErrorKind> {
        self.sweep(now);
        self.next_id += 1;
        let attach = self.next_id;
        if let Some(existing) = self.rooms.get_mut(room) {
            if !token.is_some_and(|given| same_token(given, &existing.token)) {
                return Err(ErrorKind::Unknown);
            }
            if let Some(old) = existing.listener.replace(Listener { tx, attach }) {
                let _ = old.tx.send(ServerMsg::Error { error: ErrorKind::Closed });
            }
            // The new listener never hears a knock sent to the old one, and the knocker would wait for it.
            if let Some(knock) = existing.knock.take() {
                let _ = knock.tx.send(ServerMsg::Error { error: ErrorKind::NoListener });
            }
            existing.kept_until = None;
            let claim = ListenClaim { room: room.to_owned(), generation: existing.generation, attach, expires: existing.expires };
            return Ok((claim, existing.token.clone()));
        }
        if self.rooms.len() >= limits.max_rooms || self.per_owner.get(&owner).copied().unwrap_or(0) >= limits.max_per_owner {
            return Err(ErrorKind::RateLimited);
        }
        *self.per_owner.entry(owner).or_default() += 1;
        self.next_id += 1;
        let generation = self.next_id;
        let expires = now + Duration::from_secs(u64::from(ttl_s.clamp(1, MAX_ROOM_TTL_S)));
        let token = new_token();
        self.rooms.insert(
            room.to_owned(),
            Room { generation, owner, token: token.clone(), expires, listener: Some(Listener { tx, attach }), kept_until: None, knock: None, last_knock: None, host_credit_until: None, visits: 0 },
        );
        Ok((ListenClaim { room: room.to_owned(), generation, attach, expires }, token))
    }

    /// The listener's connection ended. The room stays for `KEEP`, or until it expires if that comes first.
    pub(crate) fn listener_gone(&mut self, claim: &ListenClaim, now: Instant) {
        let Some(room) = self.rooms.get_mut(&claim.room).filter(|r| r.generation == claim.generation) else { return };
        if room.listener.as_ref().is_none_or(|l| l.attach != claim.attach) {
            return;
        }
        room.listener = None;
        room.kept_until = Some((now + KEEP).min(room.expires));
        if let Some(knock) = room.knock.take() {
            let _ = knock.tx.send(ServerMsg::Error { error: ErrorKind::NoListener });
        }
    }

    /// The listener gives its room up: the room goes at once and its key may make another. A knock in flight ends as it does at expiry.
    pub(crate) fn release(&mut self, claim: &ListenClaim) {
        let current = self.rooms.get(&claim.room).is_some_and(|r| r.generation == claim.generation && r.listener.as_ref().is_some_and(|l| l.attach == claim.attach));
        if current {
            self.remove(&claim.room);
        }
    }

    /// The room ran out of time while its listener held it.
    pub(crate) fn expire(&mut self, claim: &ListenClaim) {
        if self.rooms.get(&claim.room).is_some_and(|r| r.generation == claim.generation) {
            self.remove(&claim.room);
        }
    }

    /// Puts one knock in the room and tells the listener. A room nobody holds answers `NoListener`, as one that never was.
    pub(crate) fn knock(&mut self, room: &str, tx: Tx, now: Instant) -> Result<KnockClaim, KnockRefusal> {
        self.sweep(now);
        let room_state = self.rooms.get_mut(room).ok_or(KnockRefusal::NoListener)?;
        let listener = room_state.listener.as_ref().ok_or(KnockRefusal::NoListener)?;
        let gap_open = room_state.last_knock.is_none_or(|at| now.saturating_duration_since(at) >= KNOCK_GAP);
        if room_state.knock.is_some() || !gap_open {
            return Err(KnockRefusal::Busy);
        }
        room_state.visits += 1;
        let visit = room_state.visits;
        room_state.last_knock = Some(now);
        room_state.host_credit_until = Some(now + KNOCK_WAIT);
        let _ = listener.tx.send(ServerMsg::Knocked { visit });
        room_state.knock = Some(Knock { visit, tx });
        Ok(KnockClaim { room: room.to_owned(), generation: room_state.generation, visit, deadline: now + KNOCK_WAIT })
    }

    /// Whether `owner` holds a room whose knock earned a free `allocate`, and takes it. One knock earns one, and a knock
    /// comes once per `KNOCK_GAP` per room, so the host's cost of answering knocks never exceeds what knockers pay.
    pub(crate) fn take_host_credit(&mut self, owner: RateKey, now: Instant) -> bool {
        let credited = self.rooms.values_mut().find(|room| room.owner == owner && room.host_credit_until.is_some_and(|until| now < until));
        credited.is_some_and(|room| room.host_credit_until.take().is_some())
    }

    /// The knocker's connection ended or ran out of patience. The room takes the next knock after its gap.
    pub(crate) fn knock_gone(&mut self, claim: &KnockClaim) {
        if let Some(room) = self.rooms.get_mut(&claim.room).filter(|r| r.generation == claim.generation) {
            if room.knock.as_ref().is_some_and(|k| k.visit == claim.visit) {
                room.knock = None;
            }
        }
    }

    /// The listener answers its knock. A visit that is not in flight is ignored: the knocker may have left.
    pub(crate) fn answer(&mut self, claim: &ListenClaim, visit: u32, answer: ServerMsg) {
        let Some(room) = self.rooms.get_mut(&claim.room).filter(|r| r.generation == claim.generation) else { return };
        if room.knock.as_ref().is_some_and(|k| k.visit == visit) {
            let knock = room.knock.take().expect("checked");
            let _ = knock.tx.send(answer);
        }
    }

    pub(crate) fn meet(&mut self, claim: &ListenClaim, visit: u32, nameplate: Nameplate) {
        self.answer(claim, visit, ServerMsg::Met { nameplate });
    }

    pub(crate) fn refuse(&mut self, claim: &ListenClaim, visit: u32, why: RefuseWhy) {
        self.answer(claim, visit, ServerMsg::Refused { why });
    }

    fn sweep(&mut self, now: Instant) {
        let gone: Vec<String> = self.rooms.iter().filter(|(_, r)| now >= r.expires || r.kept_until.is_some_and(|until| now >= until)).map(|(id, _)| id.clone()).collect();
        for id in gone {
            self.remove(&id);
        }
    }

    fn remove(&mut self, id: &str) {
        let Some(room) = self.rooms.remove(id) else { return };
        if let Some(count) = self.per_owner.get_mut(&room.owner) {
            *count -= 1;
            if *count == 0 {
                self.per_owner.remove(&room.owner);
            }
        }
        if let Some(knock) = room.knock {
            let _ = knock.tx.send(ServerMsg::Error { error: ErrorKind::NoListener });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;

    const ROOM: &str = "0123456789abcdef0123456789abcdef";
    const LIMITS: RoomLimits = RoomLimits { max_rooms: 999, max_per_owner: 3 };

    fn owner(n: u8) -> RateKey {
        RateKey::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, n)))
    }

    fn channel() -> (Tx, UnboundedReceiver<ServerMsg>) {
        unbounded_channel()
    }

    fn listen(rooms: &mut Rooms, room: &str, token: Option<&str>, now: Instant) -> Result<(ListenClaim, String), ErrorKind> {
        rooms.listen(room, token, 600, channel().0, owner(1), LIMITS, now)
    }

    #[test]
    fn a_room_id_is_32_lowercase_hex_digits() {
        assert!(is_room_id(ROOM));
        assert!(!is_room_id(&ROOM.to_uppercase()));
        assert!(!is_room_id(&ROOM[1..]));
        assert!(!is_room_id(&ROOM.replace('0', "g")));
    }

    #[tokio::test]
    async fn a_room_lasts_its_ttl_and_no_more_than_four_hours() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let (claim, _) = rooms.listen(ROOM, None, u32::MAX, channel().0, owner(1), LIMITS, start).unwrap();
        assert_eq!(claim.expires, start + Duration::from_secs(14_400));
        let (short, _) = rooms.listen("f".repeat(32).as_str(), None, 60, channel().0, owner(1), LIMITS, start).unwrap();
        assert_eq!(short.expires, start + Duration::from_secs(60));
        rooms.sweep(start + Duration::from_secs(60));
        assert!(rooms.knock(&"f".repeat(32), channel().0, start + Duration::from_secs(61)).is_err());
    }

    #[tokio::test]
    async fn a_held_room_refuses_a_listen_without_its_token_and_a_taken_over_listener_hears_closed() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let (first_tx, mut first_rx) = channel();
        let (_, token) = rooms.listen(ROOM, None, 600, first_tx, owner(1), LIMITS, start).unwrap();
        assert_eq!(listen(&mut rooms, ROOM, None, start).err(), Some(ErrorKind::Unknown));
        assert_eq!(listen(&mut rooms, ROOM, Some("wrong"), start).err(), Some(ErrorKind::Unknown));
        listen(&mut rooms, ROOM, Some(&token), start).unwrap();
        assert_eq!(first_rx.try_recv().unwrap(), ServerMsg::Error { error: ErrorKind::Closed });
    }

    #[tokio::test]
    async fn a_dropped_listener_ends_a_knock_in_flight_and_keeps_the_room_for_two_minutes() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let (claim, token) = listen(&mut rooms, ROOM, None, start).unwrap();
        let (knocker, mut knocker_rx) = channel();
        rooms.knock(ROOM, knocker, start).ok().unwrap();
        rooms.listener_gone(&claim, start);
        assert_eq!(knocker_rx.try_recv().unwrap(), ServerMsg::Error { error: ErrorKind::NoListener });
        assert!(matches!(rooms.knock(ROOM, channel().0, start + KNOCK_GAP), Err(KnockRefusal::NoListener)));
        assert_eq!(listen(&mut rooms, ROOM, None, start + KEEP - Duration::from_secs(1)).err(), Some(ErrorKind::Unknown));
        listen(&mut rooms, ROOM, Some(&token), start + KEEP - Duration::from_secs(1)).unwrap();
        let (claim, _) = listen(&mut rooms, ROOM, Some(&token), start + KEEP - Duration::from_secs(1)).unwrap();
        rooms.listener_gone(&claim, start + KEEP);
        assert_eq!(listen(&mut rooms, ROOM, Some(&token), start + KEEP * 2 + Duration::from_secs(1)).map(|(_, again)| again == token), Ok(false), "a forgotten room starts again with a new token");
    }

    #[tokio::test]
    async fn the_keep_never_outlasts_the_room() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let (claim, token) = rooms.listen(ROOM, None, 30, channel().0, owner(1), LIMITS, start).unwrap();
        rooms.listener_gone(&claim, start + Duration::from_secs(10));
        assert_eq!(listen(&mut rooms, ROOM, Some(&token), start + Duration::from_secs(31)).map(|(_, again)| again == token), Ok(false));
    }

    #[tokio::test]
    async fn a_key_holds_three_rooms_and_the_server_999() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let id = |n: usize| format!("{n:032x}");
        for n in 0..3 {
            rooms.listen(&id(n), None, 600, channel().0, owner(1), LIMITS, start).unwrap();
        }
        assert_eq!(rooms.listen(&id(3), None, 600, channel().0, owner(1), LIMITS, start).err(), Some(ErrorKind::RateLimited));
        let roomy = RoomLimits { max_rooms: 999, max_per_owner: 10_000 };
        for n in 3..999 {
            rooms.listen(&id(n), None, 600, channel().0, owner(2), roomy, start).unwrap();
        }
        assert_eq!(rooms.listen(&id(999), None, 600, channel().0, owner(3), roomy, start).err(), Some(ErrorKind::RateLimited));
    }

    #[tokio::test]
    async fn an_expired_room_gives_its_place_back_to_its_key() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let id = |n: usize| format!("{n:032x}");
        for n in 0..3 {
            rooms.listen(&id(n), None, 60, channel().0, owner(1), LIMITS, start).unwrap();
        }
        rooms.listen(&id(3), None, 60, channel().0, owner(1), LIMITS, start + Duration::from_secs(60)).unwrap();
    }

    #[tokio::test]
    async fn a_token_takeover_ends_the_knock_in_flight_at_once() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let (_, token) = listen(&mut rooms, ROOM, None, start).unwrap();
        let (knocker, mut knocker_rx) = channel();
        rooms.knock(ROOM, knocker, start).ok().unwrap();
        listen(&mut rooms, ROOM, Some(&token), start).unwrap();
        assert_eq!(knocker_rx.try_recv().unwrap(), ServerMsg::Error { error: ErrorKind::NoListener });
        let (second, _second_rx) = channel();
        assert!(rooms.knock(ROOM, second, start + KNOCK_GAP).is_ok(), "the room is free for the next knock");
    }

    #[tokio::test]
    async fn one_knock_earns_the_owner_one_free_allocate_for_a_while() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        listen(&mut rooms, ROOM, None, start).unwrap();
        assert!(!rooms.take_host_credit(owner(1), start), "no knock, no credit");
        let first = rooms.knock(ROOM, channel().0, start).ok().unwrap();
        assert!(!rooms.take_host_credit(owner(2), start), "another key has none");
        assert!(rooms.take_host_credit(owner(1), start + Duration::from_secs(1)));
        assert!(!rooms.take_host_credit(owner(1), start + Duration::from_secs(1)), "one knock, one credit");
        rooms.knock_gone(&first);
        rooms.knock(ROOM, channel().0, start + KNOCK_GAP).ok().unwrap();
        assert!(!rooms.take_host_credit(owner(1), start + KNOCK_GAP + KNOCK_WAIT), "a credit lapses with its knock");
    }

    #[tokio::test]
    async fn an_answer_for_a_visit_that_is_not_in_flight_is_ignored() {
        let start = Instant::now();
        let mut rooms = Rooms::default();
        let (claim, _) = listen(&mut rooms, ROOM, None, start).unwrap();
        let (knocker, mut knocker_rx) = channel();
        let knock = rooms.knock(ROOM, knocker, start).ok().unwrap();
        rooms.meet(&claim, knock.visit + 1, Nameplate(5));
        assert!(knocker_rx.try_recv().is_err());
        rooms.knock_gone(&knock);
        rooms.meet(&claim, knock.visit, Nameplate(5));
        assert!(knocker_rx.try_recv().is_err());
    }
}
