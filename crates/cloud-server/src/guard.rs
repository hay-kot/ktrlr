//! Request guards that need no HTTP: a bounded keyed rate limiter and the client-address rule
//! (after Hive's `internal/guard`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;

/// An address range from `trusted_proxies`: a CIDR, or one address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefix {
    addr: IpAddr,
    bits: u8,
}

impl Prefix {
    pub fn parse(text: &str) -> Option<Prefix> {
        let text = text.trim();
        let (addr, bits) = match text.split_once('/') {
            Some((addr, bits)) => (addr.parse::<IpAddr>().ok()?, Some(bits.parse::<u8>().ok()?)),
            None => (text.parse::<IpAddr>().ok()?, None),
        };
        let addr = unmap(addr);
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let bits = bits.unwrap_or(max);
        (bits <= max).then_some(Prefix { addr, bits })
    }

    pub fn contains(&self, addr: IpAddr) -> bool {
        match (self.addr, unmap(addr)) {
            (IpAddr::V4(net), IpAddr::V4(a)) => {
                let mask = u32::MAX.checked_shl(32 - self.bits as u32).unwrap_or(0);
                u32::from(net) & mask == u32::from(a) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(a)) => {
                let mask = u128::MAX.checked_shl(128 - self.bits as u32).unwrap_or(0);
                u128::from(net) & mask == u128::from(a) & mask
            }
            _ => false,
        }
    }
}

fn unmap(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(addr),
        v4 => v4,
    }
}

/// The client behind a request. When the peer is a trusted proxy, walks `X-Forwarded-For` from the right and takes
/// the first entry that is not one; a bad entry stops the walk at the peer. With no trusted proxies the header is
/// ignored.
pub fn client_ip<'a>(
    peer: IpAddr,
    forwarded_for: impl DoubleEndedIterator<Item = &'a str>,
    trusted: &[Prefix],
) -> IpAddr {
    let peer = unmap(peer);
    let is_trusted = |a: IpAddr| trusted.iter().any(|p| p.contains(a));
    if !is_trusted(peer) {
        return peer;
    }
    let entries: Vec<&str> = forwarded_for.flat_map(|v| v.split(',')).collect();
    for entry in entries.iter().rev() {
        let Ok(addr) = entry.trim().parse::<IpAddr>() else {
            return peer;
        };
        let addr = unmap(addr);
        if !is_trusted(addr) {
            return addr;
        }
    }
    peer
}

/// The key a per-client limit counts an address under. An IPv6 host usually holds a whole /64 and can send from
/// any address in it, so IPv6 counts by its /64.
pub fn limit_key(addr: IpAddr) -> String {
    match unmap(addr) {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let net = Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64));
            format!("{net}/64")
        }
    }
}

/// A keyed token bucket that admits `count` events per `window_ms`. The key map is bounded and idle keys are
/// dropped, so a flood of distinct keys (addresses, emails) cannot grow memory without limit.
pub struct Limiter {
    count: f64,
    per_ms: f64,
    max_keys: usize,
    idle_ms: i64,
    state: Mutex<State>,
}

struct State {
    buckets: HashMap<String, Bucket>,
    last_sweep: i64,
}

struct Bucket {
    tokens: f64,
    at: i64,
}

const MAX_KEYS: usize = 10_000;

impl Limiter {
    pub fn new(count: u32, window_ms: i64) -> Limiter {
        Limiter {
            count: count as f64,
            per_ms: count as f64 / window_ms as f64,
            max_keys: MAX_KEYS,
            // A bucket idle for a whole window is full again, so dropping it changes nothing.
            idle_ms: window_ms,
            state: Mutex::new(State {
                buckets: HashMap::new(),
                last_sweep: 0,
            }),
        }
    }

    /// Ok when `key` may go ahead at `now` (unix ms). Otherwise the whole seconds, at least one, until it may:
    /// the value for `Retry-After`. A refused call spends nothing.
    pub fn allow(&self, key: &str, now: i64) -> Result<(), u64> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if now - state.last_sweep >= self.idle_ms {
            state.last_sweep = now;
            let (count, per_ms) = (self.count, self.per_ms);
            state
                .buckets
                .retain(|_, b| b.tokens + (now - b.at) as f64 * per_ms < count);
        }
        if !state.buckets.contains_key(key)
            && state.buckets.len() >= self.max_keys
            && let Some(oldest) = state
                .buckets
                .iter()
                .min_by_key(|(_, b)| b.at)
                .map(|(k, _)| k.clone())
        {
            state.buckets.remove(&oldest);
        }
        let bucket = state.buckets.entry(key.to_owned()).or_insert(Bucket {
            tokens: self.count,
            at: now,
        });
        let tokens =
            (bucket.tokens + (now - bucket.at).max(0) as f64 * self.per_ms).min(self.count);
        if tokens >= 1.0 {
            bucket.tokens = tokens - 1.0;
            bucket.at = now;
            return Ok(());
        }
        let wait_ms = (1.0 - tokens) / self.per_ms;
        Err(((wait_ms / 1000.0).ceil() as u64).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn prefixes_parse_addresses_and_cidrs() {
        let net = Prefix::parse("10.1.0.0/16").unwrap();
        assert!(net.contains(ip("10.1.200.3")));
        assert!(!net.contains(ip("10.2.0.1")));
        assert!(
            net.contains(ip("::ffff:10.1.0.9")),
            "a v4-mapped address is its v4 address"
        );
        let one = Prefix::parse("192.168.1.5").unwrap();
        assert!(one.contains(ip("192.168.1.5")) && !one.contains(ip("192.168.1.6")));
        assert!(Prefix::parse("fd00::/8").unwrap().contains(ip("fd12::1")));
        assert!(Prefix::parse("0.0.0.0/0").unwrap().contains(ip("8.8.8.8")));
        for bad in ["10.0.0.0/33", "fd00::/129", "proxy", "10.0.0.0/x", ""] {
            assert_eq!(Prefix::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn forwarded_for_counts_only_behind_a_trusted_proxy() {
        let proxies = [Prefix::parse("10.0.0.0/8").unwrap()];
        let xff = ["1.2.3.4, 10.0.0.7", "10.0.0.8"];
        assert_eq!(
            client_ip(ip("10.0.0.9"), xff.into_iter(), &proxies),
            ip("1.2.3.4")
        );
        assert_eq!(
            client_ip(ip("5.6.7.8"), xff.into_iter(), &proxies),
            ip("5.6.7.8"),
            "an untrusted peer cannot name its own address"
        );
        assert_eq!(
            client_ip(ip("10.0.0.9"), xff.into_iter(), &[]),
            ip("10.0.0.9"),
            "no trusted proxies ignores the header"
        );
        assert_eq!(
            client_ip(
                ip("10.0.0.9"),
                ["9.9.9.9, junk, 10.0.0.1"].into_iter(),
                &proxies
            ),
            ip("10.0.0.9"),
            "a bad entry stops at the peer"
        );
        assert_eq!(
            client_ip(ip("10.0.0.9"), std::iter::empty(), &proxies),
            ip("10.0.0.9")
        );
    }

    #[test]
    fn ipv6_counts_by_its_64() {
        assert_eq!(
            limit_key(ip("2001:db8:1:2:aaaa::1")),
            limit_key(ip("2001:db8:1:2:bbbb::9"))
        );
        assert_ne!(
            limit_key(ip("2001:db8:1:2::1")),
            limit_key(ip("2001:db8:1:3::1"))
        );
        assert_eq!(limit_key(ip("::ffff:1.2.3.4")), "1.2.3.4");
    }

    #[test]
    fn the_limiter_refills_over_its_window_and_keys_are_separate() {
        let limiter = Limiter::new(3, 60_000);
        for _ in 0..3 {
            limiter.allow("a", 0).unwrap();
        }
        assert_eq!(
            limiter.allow("a", 0),
            Err(20),
            "one token comes back every 20s"
        );
        assert_eq!(limiter.allow("a", 19_500), Err(1), "Retry-After rounds up");
        limiter.allow("b", 0).unwrap();
        limiter.allow("a", 20_000).unwrap();
        assert!(limiter.allow("a", 20_000).is_err());
        for _ in 0..3 {
            limiter.allow("a", 200_000).unwrap();
        }
    }

    #[test]
    fn the_key_map_stays_bounded() {
        let mut limiter = Limiter::new(1, 60_000);
        limiter.max_keys = 3;
        for key in ["a", "b", "c", "d"] {
            limiter.allow(key, 1).unwrap();
        }
        assert_eq!(limiter.state.lock().unwrap().buckets.len(), 3);
    }
}
