//! Which window holds the tab of each joined share. Every window looks for joined shares that have no tab, so without an owner two
//! windows each open one. The record is app-wide: a window claims a share when it opens the tab, and the claim lasts until the share
//! is no longer live or the window closes. It stays when the person closes the tab, so no other window opens a tab for a share that
//! is being left.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

/// Moves whenever a claim goes, so a window that the joined shares do not tell of the change (the owner closed, another window
/// released a share) looks for tabs again.
static RELEASES: AtomicU64 = AtomicU64::new(0);

pub fn changes() -> u64 {
    RELEASES.load(Ordering::Relaxed)
}

fn note_if_shrunk(before: usize, owners: &HashMap<String, WindowKey>) {
    if owners.len() != before {
        RELEASES.fetch_add(1, Ordering::Relaxed);
    }
}

/// One window of this app, for the length of its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowKey(u64);

impl WindowKey {
    /// The key of a window by its gpui id (`WindowId::as_u64`).
    pub fn of(window_id: u64) -> Self {
        WindowKey(window_id)
    }

    /// A key no real window has, for tests.
    #[cfg(test)]
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        WindowKey(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// The window owns the share now and did not before.
    Taken,
    /// The window owned it already.
    Held,
    /// Another window owns it.
    Elsewhere,
}

static OWNERS: LazyLock<Mutex<HashMap<String, WindowKey>>> = LazyLock::new(Mutex::default);

fn owners() -> std::sync::MutexGuard<'static, HashMap<String, WindowKey>> {
    OWNERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn claim(joined: &str, window: WindowKey) -> Claim {
    match owners().entry(joined.to_owned()) {
        std::collections::hash_map::Entry::Vacant(slot) => {
            slot.insert(window);
            Claim::Taken
        }
        std::collections::hash_map::Entry::Occupied(slot) if *slot.get() == window => Claim::Held,
        std::collections::hash_map::Entry::Occupied(_) => Claim::Elsewhere,
    }
}

/// Whether a window other than `window` owns the share.
#[cfg(test)]
pub fn owned_elsewhere(joined: &str, window: WindowKey) -> bool {
    owners().get(joined).is_some_and(|owner| *owner != window)
}

pub fn release(joined: &str, window: WindowKey) {
    let mut owners = owners();
    if owners.get(joined) == Some(&window) {
        owners.remove(joined);
        RELEASES.fetch_add(1, Ordering::Relaxed);
    }
}

/// A window closed: its claims go, and another window takes its shares on the next look.
pub fn release_window(window: WindowKey) {
    let mut owners = owners();
    let before = owners.len();
    owners.retain(|_, owner| *owner != window);
    note_if_shrunk(before, &owners);
}

/// Drops the claims of every window that is not in `open`. A window's entity can outlive its closing, so a window does not rely on its own
/// drop: each look for joined shares first frees what closed windows owned.
pub fn release_closed(open: impl IntoIterator<Item = WindowKey>) {
    let open: Vec<WindowKey> = open.into_iter().collect();
    let mut owners = owners();
    let before = owners.len();
    owners.retain(|_, owner| open.contains(owner));
    note_if_shrunk(before, &owners);
}

/// Drops the claims of shares that are no longer live or reconnecting: nothing is left to own.
pub fn keep_only(open: &[String]) {
    let mut owners = owners();
    let before = owners.len();
    owners.retain(|id, _| open.contains(id));
    note_if_shrunk(before, &owners);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_window_to_claim_a_share_owns_it_until_it_closes_or_the_share_is_over() {
        let (a, b) = (WindowKey::next(), WindowKey::next());
        assert_eq!(claim("local/sj-own", a), Claim::Taken);
        assert_eq!(claim("local/sj-own", a), Claim::Held);
        assert_eq!(claim("local/sj-own", b), Claim::Elsewhere);
        assert!(owned_elsewhere("local/sj-own", b) && !owned_elsewhere("local/sj-own", a));
        release("local/sj-own", b);
        assert!(owned_elsewhere("local/sj-own", b), "a window cannot release what another owns");
        release_window(a);
        assert_eq!(claim("local/sj-own", b), Claim::Taken, "a closed window frees its shares");
        assert_eq!(claim("local/sj-own", b), Claim::Held);
        release_closed([a]);
        assert_eq!(claim("local/sj-own", a), Claim::Taken, "a window that is not open any more owns nothing");
        keep_only(&[]);
        assert!(!owned_elsewhere("local/sj-own", b), "a share that is over has no owner");
    }
}
