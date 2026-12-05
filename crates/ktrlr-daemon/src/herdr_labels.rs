//! Keeps the labels the Herdr phone app reads and writes in step with ktrlr's own state, on the terminals of
//! this machine's core: `herdr.seen` follows `ktrlr.seen`, and `herdr.pinned` follows the daemon's pin list.
//! Either side can change, so each direction is carried over (see docs/labels.md, "Herdr's labels").
//!
//! This module never writes `herdr.space` or `herdr.tab`: stock Herdr would adopt such a terminal into its own
//! workspace and could end ktrlr's terminals with it. `Plan::write` refuses any other key.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use core_client::types::Labels;
use core_client::watch::{Change, EventKind};
use ktrlr_proto::ErrorKind;

use crate::Inner;
use crate::pins;

const KTRLR_SEEN: &str = "ktrlr.seen";
const HERDR_SEEN: &str = "herdr.seen";
const HERDR_PINNED: &str = "herdr.pinned";
const WRITABLE: [&str; 3] = [KTRLR_SEEN, HERDR_SEEN, HERDR_PINNED];
const PINNED: &str = "1";

/// Wakes the pin sync thread when the pin list changes.
#[derive(Default)]
pub(crate) struct Wake {
    flag: Mutex<bool>,
    condvar: Condvar,
}

impl Wake {
    pub(crate) fn notify(&self) {
        *crate::lock(&self.flag) = true;
        self.condvar.notify_all();
    }

    /// True when a notification came in. Also returns, false, after `timeout`, so the caller can check for a stop.
    fn wait(&self, timeout: Duration) -> bool {
        let mut flag = crate::lock(&self.flag);
        if !*flag {
            flag = self.condvar.wait_timeout(flag, timeout).unwrap_or_else(|e| e.into_inner()).0;
        }
        std::mem::take(&mut *flag)
    }
}

/// The label writes and pin changes one batch of watch changes asks for.
#[derive(Default)]
struct Plan {
    writes: BTreeMap<String, Labels>,
    pin_adds: Vec<String>,
    pin_removes: Vec<String>,
}

impl Plan {
    fn write(&mut self, address: &str, key: &str, value: &str) {
        // A release build must not lose the session watcher over this: it refuses the write instead.
        debug_assert!(WRITABLE.contains(&key), "herdr_labels never writes {key}");
        if !WRITABLE.contains(&key) {
            tracing::error!(key, "herdr_labels refused to write a label it does not own");
            return;
        }
        self.writes.entry(address.to_owned()).or_default().insert(key.to_owned(), value.to_owned());
    }
}

/// The raw `(ktrlr.seen, herdr.seen)` values of a terminal.
type SeenPair = (Option<String>, Option<String>);

#[derive(Default)]
struct Tracked {
    /// The pair last seen, or the pair both labels will have once this module's write lands.
    seen: Option<SeenPair>,
    /// The pair before this module's write. Events that were already on the stream still show it.
    seen_before_write: Option<SeenPair>,
    /// `"1"` or `""`, same bookkeeping as `seen`.
    pinned: Option<String>,
    pinned_before_write: Option<String>,
}

#[derive(Default)]
struct Model {
    tracked: BTreeMap<String, Tracked>,
}

fn turn(value: &Option<String>) -> Option<u64> {
    value.as_deref().and_then(|v| v.parse().ok())
}

impl Model {
    fn observe(&mut self, changes: &[Change], pins: &BTreeSet<String>) -> Plan {
        let mut plan = Plan::default();
        for change in changes {
            match change {
                Change::Snapshot(terminals) => {
                    let local: BTreeSet<&str> = terminals.iter().filter(|t| is_local(&t.address)).map(|t| t.address.as_str()).collect();
                    self.tracked.retain(|address, _| local.contains(address.as_str()));
                    for t in terminals.iter().filter(|t| is_local(&t.address)) {
                        self.observe_terminal(&t.address, &t.labels, pins, &mut plan);
                    }
                }
                Change::Event(event) if is_local(&event.terminal) => match &event.kind {
                    EventKind::Created(t) => {
                        // Core hands an address to the next terminal, so the record of the old one must not carry over.
                        self.tracked.remove(&t.address);
                        self.observe_terminal(&t.address, &t.labels, pins, &mut plan);
                    }
                    EventKind::Restarted(t) => self.observe_terminal(&t.address, &t.labels, pins, &mut plan),
                    EventKind::Labels { labels, record } => {
                        self.observe_terminal(&event.terminal, record.as_ref().map_or(labels, |r| &r.labels), pins, &mut plan);
                    }
                    EventKind::Removed => {
                        self.tracked.remove(&event.terminal);
                    }
                    _ => {}
                },
                Change::Event(_) | Change::Closed => {}
            }
        }
        plan
    }

    fn observe_terminal(&mut self, address: &str, labels: &Labels, pins: &BTreeSet<String>, plan: &mut Plan) {
        let tracked = self.tracked.entry(address.to_owned()).or_default();
        observe_seen(tracked, address, labels, plan);
        observe_pinned(tracked, address, labels, pins, plan);
    }

    /// Writes `herdr.pinned` where it disagrees with the pin list. Run after a pin change, and after each batch so a failed write retries.
    fn reconcile(&mut self, pins: &BTreeSet<String>, plan: &mut Plan) {
        for (address, tracked) in &mut self.tracked {
            let wanted = pins.contains(address);
            let differs = match tracked.pinned.as_deref() {
                Some(value) => (value == PINNED) != wanted,
                // Only a failed write leaves this: the label's value is unknown, so ask for the pinned state and leave an unpinned terminal alone.
                None => wanted,
            };
            if differs {
                write_pinned(tracked, address, wanted, plan);
            }
        }
    }

    fn write_failed(&mut self, address: &str, labels: &Labels) {
        let Some(tracked) = self.tracked.get_mut(address) else { return };
        if labels.contains_key(HERDR_SEEN) || labels.contains_key(KTRLR_SEEN) {
            (tracked.seen, tracked.seen_before_write) = (None, None);
        }
        if labels.contains_key(HERDR_PINNED) {
            (tracked.pinned, tracked.pinned_before_write) = (None, None);
        }
    }
}

fn observe_seen(tracked: &mut Tracked, address: &str, labels: &Labels, plan: &mut Plan) {
    let now: SeenPair = (labels.get(KTRLR_SEEN).cloned(), labels.get(HERDR_SEEN).cloned());
    if tracked.seen.as_ref() == Some(&now) {
        tracked.seen_before_write = None;
        return;
    }
    if tracked.seen_before_write.as_ref() == Some(&now) {
        return;
    }
    let (ktrlr, herdr) = (turn(&now.0), turn(&now.1));
    let unreadable = (now.0.is_some() && ktrlr.is_none()) || (now.1.is_some() && herdr.is_none());
    if unreadable || ktrlr == herdr {
        tracked.seen = Some(now);
        tracked.seen_before_write = None;
        return;
    }
    let (ktrlr_changed, herdr_changed) = tracked.seen.as_ref().map_or((true, true), |before| (before.0 != now.0, before.1 != now.1));
    // One side changed since the pair this module saw: that side is the person's latest word, so a lower value (mark unread) carries over too.
    let (target, value) = match (ktrlr_changed, herdr_changed, ktrlr, herdr) {
        (true, false, Some(k), _) => (HERDR_SEEN, k),
        (false, true, _, Some(h)) => (KTRLR_SEEN, h),
        (_, _, Some(k), Some(h)) if k > h => (HERDR_SEEN, k),
        (_, _, Some(_), Some(h)) => (KTRLR_SEEN, h),
        (_, _, Some(k), None) => (HERDR_SEEN, k),
        (_, _, None, Some(h)) => (KTRLR_SEEN, h),
        (_, _, None, None) => return,
    };
    let value = value.to_string();
    plan.write(address, target, &value);
    tracked.seen_before_write = Some(now);
    tracked.seen = Some((Some(value.clone()), Some(value)));
}

fn write_pinned(tracked: &mut Tracked, address: &str, pinned: bool, plan: &mut Plan) {
    let value = if pinned { PINNED } else { "" };
    plan.write(address, HERDR_PINNED, value);
    tracked.pinned_before_write = tracked.pinned.take();
    tracked.pinned = Some(value.to_owned());
}

fn observe_pinned(tracked: &mut Tracked, address: &str, labels: &Labels, pins: &BTreeSet<String>, plan: &mut Plan) {
    // Anything but "1" is "not pinned": Herdr clears the label with an empty value.
    let now = if labels.get(HERDR_PINNED).is_some_and(|v| v == PINNED) { PINNED } else { "" };
    match tracked.pinned.as_deref() {
        // A stale herdr.pinned from before this daemon started must not re-pin a terminal the person unpinned,
        // and nothing can tell it from a phone pin. The pin list is the source, so it wins on first sight.
        None => {
            let wanted = pins.contains(address);
            if wanted == (now == PINNED) {
                tracked.pinned = Some(now.to_owned());
                tracked.pinned_before_write = None;
            } else {
                write_pinned(tracked, address, wanted, plan);
                tracked.pinned_before_write = Some(now.to_owned());
            }
        }
        Some(recorded) if recorded == now => tracked.pinned_before_write = None,
        Some(_) if tracked.pinned_before_write.as_deref() == Some(now) => {}
        Some(_) => {
            tracked.pinned = Some(now.to_owned());
            tracked.pinned_before_write = None;
            if now == PINNED {
                plan.pin_adds.push(address.to_owned());
            } else {
                plan.pin_removes.push(address.to_owned());
            }
        }
    }
}

fn is_local(address: &str) -> bool {
    sessions::machine_of(address) == sessions::LOCAL_MACHINE
}

/// The model of every local terminal the watch has shown, behind the lock that keeps the two threads that feed it in order.
/// Lock order: this lock, then the daemon state; the state is never held while this lock is waited for.
#[derive(Default)]
pub(crate) struct HerdrLabels {
    model: Mutex<Model>,
}

impl HerdrLabels {
    /// Takes one batch of watch changes: carries label changes over, then makes the writes. Called by the session watcher.
    pub(crate) fn follow(&self, inner: &Inner, changes: &[Change]) {
        let plan = {
            let mut model = crate::lock(&self.model);
            let Some(mut pin_set) = pins::local_terminal_pins(&inner.state()) else { return };
            let mut plan = model.observe(changes, &pin_set);
            if !plan.pin_adds.is_empty() || !plan.pin_removes.is_empty() {
                pins::set_terminal_pins(&mut inner.state(), &plan.pin_adds, &plan.pin_removes);
                if let Some(changed) = pins::local_terminal_pins(&inner.state()) {
                    pin_set = changed;
                }
            }
            model.reconcile(&pin_set, &mut plan);
            plan
        };
        self.perform(inner, plan.writes);
    }

    /// Carries the pin list over to `herdr.pinned` after it changed.
    fn sync_pins(&self, inner: &Inner) {
        let writes = {
            let mut model = crate::lock(&self.model);
            let Some(pin_set) = pins::local_terminal_pins(&inner.state()) else { return };
            let mut plan = Plan::default();
            model.reconcile(&pin_set, &mut plan);
            plan.writes
        };
        self.perform(inner, writes);
    }

    fn perform(&self, inner: &Inner, writes: BTreeMap<String, Labels>) {
        for (address, labels) in writes {
            let Err(e) = inner.terminals.label(&address, &labels) else { continue };
            let mut model = crate::lock(&self.model);
            if e.kind() == ErrorKind::NotFound {
                model.tracked.remove(&address);
            } else {
                tracing::warn!(terminal = %address, error = %e.message, "cannot write the herdr labels; the next batch tries again");
                model.write_failed(&address, &labels);
            }
        }
    }
}

/// Starts the thread that follows the pin list. The session watcher cannot do it: it only wakes for core events.
pub(crate) fn start_pin_sync(inner: &Arc<Inner>) {
    let inner = Arc::clone(inner);
    let wake = Arc::clone(&inner.state().pins_changed);
    let spawned = std::thread::Builder::new().name("herdr-pins".into()).spawn(move || {
        while !inner.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            if wake.wait(Duration::from_secs(1)) {
                inner.herdr_labels.sync_pins(&inner);
            }
        }
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the herdr pin sync");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(pairs: &[(&str, &str)]) -> Labels {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn writes_only_the_labels_it_owns() {
        let mut tracked = Tracked::default();
        let mut plan = Plan::default();
        observe_seen(&mut tracked, "t1", &labels(&[("ktrlr.seen", "3"), ("herdr.space", "w"), ("herdr.tab", "x")]), &mut plan);
        observe_pinned(&mut tracked, "t1", &labels(&[("herdr.pinned", "1")]), &BTreeSet::new(), &mut plan);
        let keys: BTreeSet<&str> = plan.writes.values().flat_map(|l| l.keys().map(String::as_str)).collect();
        assert!(keys.is_subset(&WRITABLE.into_iter().collect()), "{keys:?}");
    }

    #[test]
    #[should_panic(expected = "never writes herdr.space")]
    fn refuses_herdr_space() {
        Plan::default().write("t1", "herdr.space", "x");
    }
}
