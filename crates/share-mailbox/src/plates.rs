use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

use crate::proto::{ErrorKind, MAX_BODY, MAX_MESSAGES, ServerMsg};
use crate::rate::RateKey;
use crate::{Nameplate, Phase, Side};

/// Nameplates are 1 to 999: three digits keep a code short to say. A full server answers `rate_limited`, as at `max_plates`.
pub(crate) const MAX_NAMEPLATE: u32 = 999;

fn random_below(len: usize) -> usize {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("the OS random source works");
    // The bias of the modulo is under one in four million for 999 values.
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
}

impl Plates {
    /// Claims a random free number from `1..=MAX_NAMEPLATE` for the host. `owner` may hold `max_per_owner` live nameplates.
    ///
    /// The number is random so that a code does not reveal how many live codes the server holds, and a guesser cannot aim
    /// at the newest nameplate. The pool is the whole range: `max_plates` above it changes nothing.
    pub(crate) fn allocate(&mut self, host: Tx, owner: RateKey, ttl: Duration, limits: AllocateLimits, now: Instant) -> Result<Claim, ErrorKind> {
        if self.plates.len() >= limits.max_plates.min(MAX_NAMEPLATE as usize) || self.live_per_owner.get(&owner).copied().unwrap_or(0) >= limits.max_per_owner {
            return Err(ErrorKind::RateLimited);
        }
        *self.live_per_owner.entry(owner).or_default() += 1;
        let free: Vec<u32> = (1..=MAX_NAMEPLATE).filter(|n| !self.plates.contains_key(n)).collect();
        let number = free[random_below(free.len())];
        self.next_generation += 1;
        let (generation, expires) = (self.next_generation, now + ttl);
        self.plates.insert(number, Plate { generation, owner, expires, host, guest: None, backlog: Vec::new(), messages: 0 });
        Ok(Claim { nameplate: Nameplate(number), side: Side::Host, expires, generation })
    }

    /// Claims the guest side and answers `opened`, then hands it what the host already sent.
    pub(crate) fn open(&mut self, nameplate: Nameplate, guest: Tx) -> Result<Claim, ErrorKind> {
        let plate = self.plates.get_mut(&nameplate.0).ok_or(ErrorKind::Unknown)?;
        if plate.guest.is_some() {
            // The same answer as for a nameplate that does not exist: a guesser must not tell a live code from a dead one.
            return Err(ErrorKind::Unknown);
        }
        let _ = guest.send(ServerMsg::Opened);
        for msg in plate.backlog.drain(..) {
            let _ = guest.send(msg);
        }
        plate.guest = Some(guest);
        Ok(Claim { nameplate, side: Side::Guest, expires: plate.expires, generation: plate.generation })
    }

    /// Passes a message to the other side. Past the limits the nameplate dies and the other side hears `closed`.
    pub(crate) fn add(&mut self, claim: &Claim, phase: Phase, body: String, body_len: usize) -> Result<(), ErrorKind> {
        let plate = self.live(claim).ok_or(ErrorKind::Closed)?;
        plate.messages += 1;
        if plate.messages > MAX_MESSAGES || body_len > MAX_BODY {
            self.kill(claim, ErrorKind::Closed, false);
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

    /// Forgets the nameplate and tells the other side `error`, and this side too with `include_self`.
    /// Does nothing when the nameplate is already gone or has been reused.
    pub(crate) fn kill(&mut self, claim: &Claim, error: ErrorKind, include_self: bool) {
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
        let msg = ServerMsg::Error { error };
        let (mine, other) = match claim.side {
            Side::Host => (Some(&plate.host), plate.guest.as_ref()),
            Side::Guest => (plate.guest.as_ref(), Some(&plate.host)),
        };
        if let Some(other) = other {
            let _ = other.send(msg.clone());
        }
        if let (true, Some(mine)) = (include_self, mine) {
            let _ = mine.send(msg);
        }
    }

    fn live(&mut self, claim: &Claim) -> Option<&mut Plate> {
        self.plates.get_mut(&claim.nameplate.0).filter(|plate| plate.generation == claim.generation)
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    const LIMITS: AllocateLimits = AllocateLimits { max_plates: 10_000, max_per_owner: 10_000 };

    fn allocate(plates: &mut Plates) -> Result<Claim, ErrorKind> {
        let (host, _rx) = tokio::sync::mpsc::unbounded_channel();
        plates.allocate(host, RateKey::new(IpAddr::V4(Ipv4Addr::LOCALHOST)), Duration::from_secs(60), LIMITS, Instant::now())
    }

    #[tokio::test]
    async fn the_range_fills_once_with_no_repeat_and_then_the_server_is_full() {
        let mut plates = Plates::default();
        let mut numbers: Vec<u32> = (0..MAX_NAMEPLATE).map(|_| allocate(&mut plates).unwrap().nameplate.0).collect();
        assert_ne!(numbers, (1..=MAX_NAMEPLATE).collect::<Vec<_>>(), "the numbers do not come in order");
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=MAX_NAMEPLATE).collect::<Vec<_>>());
        assert_eq!(allocate(&mut plates).err(), Some(ErrorKind::RateLimited));
    }

    #[tokio::test]
    async fn a_claimed_nameplate_and_an_unknown_one_get_the_same_answer() {
        let mut plates = Plates::default();
        let claim = allocate(&mut plates).unwrap();
        let (guest, _rx) = tokio::sync::mpsc::unbounded_channel();
        plates.open(claim.nameplate, guest).unwrap();
        let (second, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (other, _rx) = tokio::sync::mpsc::unbounded_channel();
        let taken = plates.open(claim.nameplate, second).err();
        let unknown = plates.open(Nameplate(claim.nameplate.0 % MAX_NAMEPLATE + 1), other).err();
        assert_eq!((taken, unknown), (Some(ErrorKind::Unknown), Some(ErrorKind::Unknown)));
    }
}
