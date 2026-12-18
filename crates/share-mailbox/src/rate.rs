use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::time::Duration;

use tokio::time::Instant;

/// A token bucket per address: `burst` requests at once, then one more every `refill_every`.
#[derive(Clone, Copy, Debug)]
pub struct RateLimit {
    pub burst: u32,
    pub refill_every: Duration,
}

impl Default for RateLimit {
    fn default() -> Self {
        Self { burst: 10, refill_every: Duration::from_secs(6) }
    }
}

/// What rate limits and caps count by. An IPv6 customer holds a whole /64, so one machine could otherwise make a
/// fresh address per request; those share a key. An IPv4-mapped IPv6 address is the IPv4 address it wraps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RateKey(IpAddr);

impl RateKey {
    /// The key of a client address. The caller decides which address that is: behind a proxy, the one the proxy saw.
    pub fn new(ip: IpAddr) -> Self {
        Self(match ip {
            IpAddr::V4(_) => ip,
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !u128::from(u64::MAX))),
            },
        })
    }

    pub fn addr(self) -> IpAddr {
        self.0
    }
}

struct Bucket {
    tokens: u32,
    last_refill: Instant,
}

pub(crate) struct Limiter {
    limit: RateLimit,
    buckets: HashMap<RateKey, Bucket>,
    calls_since_prune: usize,
}

/// Past this many keys the limiter forgets the ones that have refilled completely, once per this many calls: a flood of
/// new keys then costs a scan per batch, not per request.
const PRUNE_ABOVE: usize = 4096;

impl Limiter {
    pub(crate) fn new(limit: RateLimit) -> Self {
        Self { limit, buckets: HashMap::new(), calls_since_prune: 0 }
    }

    pub(crate) fn allow(&mut self, key: RateKey, now: Instant) -> bool {
        let RateLimit { burst, refill_every } = self.limit;
        self.calls_since_prune += 1;
        if self.buckets.len() > PRUNE_ABOVE && self.calls_since_prune >= PRUNE_ABOVE {
            self.calls_since_prune = 0;
            self.buckets.retain(|_, bucket| now.saturating_duration_since(bucket.last_refill) < refill_every.saturating_mul(burst));
        }
        let bucket = self.buckets.entry(key).or_insert(Bucket { tokens: burst, last_refill: now });
        let gained = match refill_every.as_nanos() {
            0 => u128::from(burst),
            nanos => now.saturating_duration_since(bucket.last_refill).as_nanos() / nanos,
        };
        if gained > 0 {
            let refilled = u128::from(bucket.tokens) + gained;
            bucket.tokens = refilled.min(u128::from(burst)) as u32;
            bucket.last_refill = if bucket.tokens == burst { now } else { bucket.last_refill + refill_every * gained as u32 };
        }
        match bucket.tokens.checked_sub(1) {
            Some(left) => {
                bucket.tokens = left;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFILL: Duration = Duration::from_secs(6);

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn key(text: &str) -> RateKey {
        RateKey::new(ip(text))
    }

    fn limiter(burst: u32) -> Limiter {
        Limiter::new(RateLimit { burst, refill_every: REFILL })
    }

    #[test]
    fn an_address_gets_its_burst_and_then_waits_for_a_refill() {
        let start = Instant::now();
        let mut limiter = limiter(3);
        let me = key("203.0.113.1");
        assert!([0; 3].iter().all(|_| limiter.allow(me, start)));
        assert!(!limiter.allow(me, start));
        assert!(!limiter.allow(me, start + REFILL - Duration::from_millis(1)));
        assert!(limiter.allow(me, start + REFILL));
        assert!(!limiter.allow(me, start + REFILL));
    }

    #[test]
    fn a_long_wait_refills_to_the_burst_and_no_further() {
        let start = Instant::now();
        let mut limiter = limiter(2);
        let me = key("203.0.113.1");
        assert!(limiter.allow(me, start) && limiter.allow(me, start));
        let later = start + REFILL * 100;
        assert!(limiter.allow(me, later) && limiter.allow(me, later));
        assert!(!limiter.allow(me, later));
    }

    #[test]
    fn a_partial_wait_keeps_its_progress_toward_the_next_token() {
        let start = Instant::now();
        let mut limiter = limiter(1);
        let me = key("203.0.113.1");
        assert!(limiter.allow(me, start));
        assert!(!limiter.allow(me, start + REFILL * 3 / 2 - REFILL));
        assert!(limiter.allow(me, start + REFILL));
        assert!(!limiter.allow(me, start + REFILL * 3 / 2));
        assert!(limiter.allow(me, start + REFILL * 2));
    }

    #[test]
    fn addresses_in_one_ipv6_64_share_a_key_and_a_bucket() {
        let start = Instant::now();
        let mut limiter = limiter(3);
        assert_eq!(key("2001:db8:1:2::1"), key("2001:db8:1:2:ffff:ffff:ffff:ffff"));
        assert_ne!(key("2001:db8:1:2::1"), key("2001:db8:1:3::1"));
        assert!(limiter.allow(key("2001:db8:1:2::1"), start));
        assert!(limiter.allow(key("2001:db8:1:2::2"), start));
        assert!(limiter.allow(key("2001:db8:1:2:aaaa::3"), start));
        assert!(!limiter.allow(key("2001:db8:1:2::4"), start));
        assert!(limiter.allow(key("2001:db8:1:3::1"), start));
    }

    #[test]
    fn ipv4_stays_per_address_and_a_mapped_address_is_its_ipv4() {
        assert_eq!(key("203.0.113.7").addr(), ip("203.0.113.7"));
        assert_ne!(key("203.0.113.7"), key("203.0.113.8"));
        assert_eq!(key("::ffff:203.0.113.7"), key("203.0.113.7"));
    }

    #[test]
    fn pruning_forgets_refilled_keys_and_runs_once_per_batch() {
        let start = Instant::now();
        let mut limiter = limiter(1);
        for n in 0..PRUNE_ABOVE as u32 + 10 {
            limiter.allow(RateKey::new(IpAddr::V4(n.into())), start);
        }
        let grown = limiter.buckets.len();
        assert!(grown > PRUNE_ABOVE);
        let later = start + REFILL * 2;
        for _ in 0..PRUNE_ABOVE {
            limiter.allow(key("203.0.113.1"), later);
        }
        assert!(limiter.buckets.len() < grown, "refilled keys are gone: {} of {grown}", limiter.buckets.len());
    }

    #[test]
    fn addresses_have_separate_buckets() {
        let start = Instant::now();
        let mut limiter = limiter(1);
        assert!(limiter.allow(key("203.0.113.1"), start));
        assert!(!limiter.allow(key("203.0.113.1"), start));
        assert!(limiter.allow(key("203.0.113.2"), start));
    }
}
