use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::RangeInclusive;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

use crate::proto::{ErrorKind, MAX_BODY, MAX_MESSAGES, ServerMsg};
use crate::rate::RateKey;
use crate::{Activity, Mood, Nameplate, Phase, Side, WidenAt};

/// Where new nameplates come from. Three digits keep a code short to say; the wider ranges make it cost more addresses to
/// hit the live codes by opening every number. A new nameplate comes only from the range in use, because the narrower ones
/// are the ones being swept.
const RANGES: [RangeInclusive<u32>; 3] = [1..=999, 1_000..=9_999, 10_000..=99_999];
/// Random picks in one range before the next wider one is tried. In a half full range all of them miss once in 2^64.
const PICKS: usize = 64;
/// How long a missed open counts toward a wider range.
pub(crate) const MISS_WINDOW: Duration = Duration::from_secs(10 * 60);
/// The missed opens it remembers, the newest ones, so that a flood of them takes no memory. No `WidenAt::misses` above it is ever reached.
const MISSES_KEPT: usize = 500;

fn random_below(len: usize) -> usize {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("the OS random source works");
    // The bias of the modulo is under one in 40,000 for the widest range.
    u32::from_le_bytes(bytes) as usize % len
}

pub(crate) type Tx = UnboundedSender<ServerMsg>;

struct Plate {
    generation: u64,
    /// The rate key of the host that allocated it, for the per-key cap.
    owner: RateKey,
    expires: Instant,
    host: Tx,
    guest: Option<Tx>,
    /// What the host sent before a guest opened the nameplate.
    backlog: Vec<ServerMsg>,
    messages: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct AllocateLimits {
    pub(crate) max_plates: usize,
    pub(crate) max_per_owner: usize,
    pub(crate) four_digits_at: WidenAt,
    pub(crate) five_digits_at: WidenAt,
}

/// One side's hold on a nameplate. The generation tells it apart from a later plate that reuses the number.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Claim {
    pub(crate) nameplate: Nameplate,
    pub(crate) side: Side,
    pub(crate) expires: Instant,
    generation: u64,
}

#[derive(Default)]
pub(crate) struct Plates {
    plates: BTreeMap<u32, Plate>,
    next_generation: u64,
    live_per_owner: HashMap<RateKey, usize>,
    /// When the newest missed opens came, oldest first.
    misses: VecDeque<Instant>,
    activity: Activity,
}

impl Plates {
    /// Claims a random free number for the host, from the range that the live codes and the missed opens call for. `owner` may hold `max_per_owner` live nameplates.
    ///
    /// The number is random so that a code does not reveal how many live codes the server holds, and a guesser cannot aim
    /// at the newest nameplate.
    pub(crate) fn allocate(&mut self, host: Tx, owner: RateKey, ttl: Duration, limits: AllocateLimits, now: Instant) -> Result<Claim, ErrorKind> {
        if self.plates.len() >= limits.max_plates || self.live_per_owner.get(&owner).copied().unwrap_or(0) >= limits.max_per_owner {
            return Err(ErrorKind::RateLimited);
        }
        let narrowest = self.narrowest_range(limits, now);
        let number = RANGES[narrowest..].iter().find_map(|range| self.free_number(range)).ok_or(ErrorKind::RateLimited)?;
        *self.live_per_owner.entry(owner).or_default() += 1;
        self.next_generation += 1;
        let (generation, expires) = (self.next_generation, now + ttl);
        self.plates.insert(number, Plate { generation, owner, expires, host, guest: None, backlog: Vec::new(), messages: 0 });
        Ok(Claim { nameplate: Nameplate(number), side: Side::Host, expires, generation })
    }

    /// The index in `RANGES`. Burned codes do not count here: a guest can end a burned code with a happy close.
    fn narrowest_range(&mut self, limits: AllocateLimits, now: Instant) -> usize {
        let old = self.misses.partition_point(|at| now.saturating_duration_since(*at) >= MISS_WINDOW);
        self.misses.drain(..old);
        let reached = |at: WidenAt| self.plates.len() >= at.live || self.misses.len() >= at.misses;
        if reached(limits.five_digits_at) {
            2
        } else if reached(limits.four_digits_at) {
            1
        } else {
            0
        }
    }

    fn free_number(&self, range: &RangeInclusive<u32>) -> Option<u32> {
        let size = (range.end() - range.start() + 1) as usize;
        (0..PICKS).map(|_| range.start() + random_below(size) as u32).find(|number| !self.plates.contains_key(number))
    }

    /// Claims the guest side and answers `opened`, then hands it what the host already sent.
    pub(crate) fn open(&mut self, nameplate: Nameplate, guest: Tx, now: Instant) -> Result<Claim, ErrorKind> {
        self.activity.opens += 1;
        // A taken nameplate gets the same answer as one that does not exist: a guesser must not tell a live code from a dead one.
        let Some(plate) = self.plates.get_mut(&nameplate.0).filter(|plate| plate.guest.is_none()) else {
            self.missed(now);
            return Err(ErrorKind::Unknown);
        };
        let _ = guest.send(ServerMsg::Opened);
        for msg in plate.backlog.drain(..) {
            let _ = guest.send(msg);
        }
        plate.guest = Some(guest);
        Ok(Claim { nameplate, side: Side::Guest, expires: plate.expires, generation: plate.generation })
    }

    fn missed(&mut self, now: Instant) {
        self.activity.misses += 1;
        if self.misses.len() == MISSES_KEPT {
            self.misses.pop_front();
        }
        self.misses.push_back(now);
    }

    /// The counts since the last call.
    pub(crate) fn take_activity(&mut self) -> Activity {
        std::mem::take(&mut self.activity)
    }

    /// Passes a message to the other side. Past the limits the nameplate dies and the other side hears `closed`.
    pub(crate) fn add(&mut self, claim: &Claim, phase: Phase, body: String, body_len: usize) -> Result<(), ErrorKind> {
        let plate = self.live(claim).ok_or(ErrorKind::Closed)?;
        plate.messages += 1;
        if plate.messages > MAX_MESSAGES || body_len > MAX_BODY {
            self.kill(claim, ErrorKind::Closed);
            return Err(ErrorKind::Closed);
        }
        let msg = ServerMsg::Message { side: claim.side, phase, body };
        match (claim.side, &plate.guest) {
            (Side::Host, None) => plate.backlog.push(msg),
            (Side::Host, Some(guest)) => {
                let _ = guest.send(msg);
            }
            (Side::Guest, _) => {
                let _ = plate.host.send(msg);
            }
        }
        Ok(())
    }

    /// Forgets the nameplate because one side is done with it, and tells the other side `closed`.
    pub(crate) fn close(&mut self, claim: &Claim, mood: Mood) {
        self.end(claim, ErrorKind::Closed, mood == Mood::Happy);
    }

    /// Forgets the nameplate and tells the other side `error`.
    pub(crate) fn kill(&mut self, claim: &Claim, error: ErrorKind) {
        self.end(claim, error, false);
    }

    /// Does nothing when the nameplate is already gone or has been reused.
    fn end(&mut self, claim: &Claim, error: ErrorKind, paired: bool) {
        if self.live(claim).is_none() {
            return;
        }
        let plate = self.plates.remove(&claim.nameplate.0).expect("live checked");
        if let Some(count) = self.live_per_owner.get_mut(&plate.owner) {
            *count -= 1;
            if *count == 0 {
                self.live_per_owner.remove(&plate.owner);
            }
        }
        if plate.guest.is_some() && !paired {
            self.activity.burns += 1;
        }
        let other = match claim.side {
            Side::Host => plate.guest.as_ref(),
            Side::Guest => Some(&plate.host),
        };
        if let Some(other) = other {
            let _ = other.send(ServerMsg::Error { error });
        }
    }

    fn live(&mut self, claim: &Claim) -> Option<&mut Plate> {
        self.plates.get_mut(&claim.nameplate.0).filter(|plate| plate.generation == claim.generation)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;
    use crate::MailboxConfig;

    fn limits() -> AllocateLimits {
        let MailboxConfig { four_digits_at, five_digits_at, .. } = MailboxConfig::default();
        AllocateLimits { max_plates: 10_000, max_per_owner: 10_000, four_digits_at, five_digits_at }
    }

    fn channel() -> Tx {
        tokio::sync::mpsc::unbounded_channel().0
    }

    fn allocate_with(plates: &mut Plates, limits: AllocateLimits, now: Instant) -> Result<Claim, ErrorKind> {
        plates.allocate(channel(), RateKey::new(IpAddr::V4(Ipv4Addr::LOCALHOST)), Duration::from_secs(600), limits, now)
    }

    fn allocate(plates: &mut Plates, now: Instant) -> Claim {
        allocate_with(plates, limits(), now).unwrap()
    }

    fn digits(claim: &Claim) -> usize {
        claim.nameplate.0.to_string().len()
    }

    /// Opens a number that no range holds, `times` times.
    fn miss(plates: &mut Plates, times: usize, now: Instant) {
        for _ in 0..times {
            assert_eq!(plates.open(Nameplate(0), channel(), now).err(), Some(ErrorKind::Unknown));
        }
    }

    #[test]
    fn many_live_codes_widen_the_range_and_it_goes_back_when_they_end() {
        let (mut plates, now) = (Plates::default(), Instant::now());
        let claims: Vec<Claim> = (0..501).map(|_| allocate(&mut plates, now)).collect();
        assert!(claims[..100].iter().all(|claim| digits(claim) <= 3));
        assert!(claims[100..500].iter().all(|claim| digits(claim) == 4), "from 100 live codes on");
        assert_eq!(digits(&claims[500]), 5, "at 500 live codes");

        for claim in &claims[..402] {
            plates.kill(claim, ErrorKind::Closed);
        }
        assert!(digits(&allocate(&mut plates, now)) <= 3, "99 live codes are few again");
        assert_eq!(digits(&allocate(&mut plates, now)), 4);
    }

    #[test]
    fn many_missed_opens_widen_the_range_until_they_are_ten_minutes_old() {
        let (mut plates, now) = (Plates::default(), Instant::now());
        miss(&mut plates, 49, now);
        assert!(digits(&allocate(&mut plates, now)) <= 3);
        miss(&mut plates, 1, now);
        assert_eq!(digits(&allocate(&mut plates, now)), 4);
        let later = now + MISS_WINDOW / 2;
        miss(&mut plates, 5_000, later);
        assert_eq!(digits(&allocate(&mut plates, later)), 5);
        assert!(plates.misses.len() <= MISSES_KEPT);

        assert_eq!(digits(&allocate(&mut plates, later + MISS_WINDOW - Duration::from_secs(1))), 5);
        assert!(digits(&allocate(&mut plates, later + MISS_WINDOW)) <= 3);
    }

    #[test]
    fn an_open_of_a_taken_code_is_a_miss_and_a_burned_code_does_not_widen_the_range() {
        let (mut plates, now) = (Plates::default(), Instant::now());
        for _ in 0..600 {
            let claim = allocate(&mut plates, now);
            plates.open(claim.nameplate, channel(), now).unwrap();
            plates.close(&claim, Mood::Scary);
        }
        let taken = allocate(&mut plates, now);
        assert!(digits(&taken) <= 3, "600 burned codes");
        plates.open(taken.nameplate, channel(), now).unwrap();
        for _ in 0..50 {
            assert_eq!(plates.open(taken.nameplate, channel(), now).err(), Some(ErrorKind::Unknown));
        }
        assert_eq!(digits(&allocate(&mut plates, now)), 4);
    }

    #[test]
    fn no_live_number_is_handed_out_twice_even_when_a_range_fills_up() {
        let never = WidenAt { live: usize::MAX, misses: usize::MAX };
        let limits = AllocateLimits { max_plates: 1_500, four_digits_at: never, five_digits_at: never, ..limits() };
        let (mut plates, now) = (Plates::default(), Instant::now());
        let numbers: Vec<u32> = (0..1_500).map(|_| allocate_with(&mut plates, limits, now).unwrap().nameplate.0).collect();
        assert_eq!(numbers.iter().collect::<HashSet<_>>().len(), 1_500);
        assert!(!numbers.is_sorted(), "the numbers do not come in order");
        assert_eq!(allocate_with(&mut plates, limits, now).err(), Some(ErrorKind::RateLimited));
    }

    #[test]
    fn a_code_is_burned_when_a_guest_opened_it_and_no_side_closed_it_happy() {
        let (mut plates, now) = (Plates::default(), Instant::now());
        let opened = |plates: &mut Plates| {
            let host = allocate(plates, now);
            (host, plates.open(host.nameplate, channel(), now).unwrap())
        };
        let (host, guest) = opened(&mut plates);
        plates.close(&host, Mood::Happy);
        plates.close(&guest, Mood::Scary);
        let unopened = allocate(&mut plates, now);
        plates.close(&unopened, Mood::Lonely);
        assert_eq!(plates.take_activity(), Activity { opens: 1, misses: 0, burns: 0 });

        let (_, guest) = opened(&mut plates);
        plates.close(&guest, Mood::Scary);
        let (host, guest) = opened(&mut plates);
        plates.kill(&host, ErrorKind::Expired);
        plates.kill(&guest, ErrorKind::Expired);
        miss(&mut plates, 3, now);
        assert_eq!(plates.take_activity(), Activity { opens: 5, misses: 3, burns: 2 });
        assert_eq!(plates.take_activity(), Activity::default(), "a take starts the counts again");
    }

    #[test]
    fn a_claimed_nameplate_and_an_unknown_one_get_the_same_answer() {
        let (mut plates, now) = (Plates::default(), Instant::now());
        let claim = allocate(&mut plates, now);
        plates.open(claim.nameplate, channel(), now).unwrap();
        let taken = plates.open(claim.nameplate, channel(), now).err();
        let unknown = plates.open(Nameplate(0), channel(), now).err();
        assert_eq!((taken, unknown), (Some(ErrorKind::Unknown), Some(ErrorKind::Unknown)));
    }
}
