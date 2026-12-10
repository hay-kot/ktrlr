//! The order of ktrl versions (`0.1.209`, `1.0.0-rc.1`), shared by the clients that replace an older daemon and the hub
//! that tells an older remote from a newer one.

use std::cmp::Ordering;

/// How `a` compares with `b`. None when either is not a version: a dev build's text, or garbage.
pub fn order(a: &str, b: &str) -> Option<Ordering> {
    Some(parse(a)?.cmp(&parse(b)?))
}

/// Whether `version` reads as a version at all.
pub fn parses(version: &str) -> bool {
    parse(version).is_some()
}

fn parse(version: &str) -> Option<(Vec<u64>, bool)> {
    let (core, pre) = match version.split_once('-') {
        Some((core, _)) => (core, true),
        None => (version, false),
    };
    let numbers = core.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u64>>>()?;
    // A release sorts after its pre-releases.
    Some((numbers, !pre))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_order_by_number_and_a_release_follows_its_prereleases() {
        assert_eq!(order("0.10.0", "0.9.9"), Some(Ordering::Greater));
        assert_eq!(order("1.0.0", "1.0.0-rc.1"), Some(Ordering::Greater));
        assert_eq!(order("1.0.0-rc.1", "1.0.0"), Some(Ordering::Less));
        assert_eq!(order("0.1.1", "0.1.1"), Some(Ordering::Equal));
        assert_eq!(order("garbage", "0.1.0"), None);
        assert!(!parses("garbage") && parses("0.1.209"));
    }
}
