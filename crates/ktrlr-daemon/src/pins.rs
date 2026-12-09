//! Pins: the terminals and sessions a person keeps in the Pinned list.
//! They are records of this daemon, one per machine-qualified target, and
//! every change goes out as a `pins` event with the whole list.

use std::collections::BTreeSet;
use std::sync::Arc;

use core_client::labels::labels_opt_out_of_keep;
use core_client::types::Labels;
use core_client::watch::{Change, EventKind};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::pins::{PinAdd, PinAddIn, PinList, PinListIn, PinMove, PinMoveIn, PinRef, PinRemove, PinRemoveIn, PinsOut};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};
use sessions::{LOCAL_MACHINE, Pin, PinKind};

use crate::errors::session_error;
use crate::{Ctx, Inner, Router, State};

/// The core label that kept pins before the daemon did.
const LEGACY_LABEL: &str = "ktrlr.pinned";

fn publish(state: &mut State, pins: &[Pin]) {
    state.hub.publish(Topic::Pins, "pins", json!({ "pins": pins }));
    state.pins_changed.notify();
}

/// The addresses of the pinned local terminals. None when the store cannot say, so a caller never mistakes that for an empty list.
pub(crate) fn local_terminal_pins(state: &State) -> Option<BTreeSet<String>> {
    match state.sessions.pins() {
        Ok(pins) => Some(pins.into_iter().filter(|p| p.kind == PinKind::Terminal && p.machine == LOCAL_MACHINE).map(|p| p.target).collect()),
        Err(e) => {
            tracing::warn!(error = %e, "cannot read the pins");
            None
        }
    }
}

/// Pins and unpins local terminals the way `pin.add` and `pin.remove` do: a new pin goes to the end.
pub(crate) fn set_terminal_pins(state: &mut State, add: &[String], remove: &[String]) {
    let mut changed = false;
    let now = Timestamp::now();
    for address in add {
        changed |= state.sessions.pin((LOCAL_MACHINE, PinKind::Terminal, address), None, now).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "cannot pin a terminal the herdr label pinned");
            false
        });
    }
    for address in remove {
        changed |= state.sessions.unpin((LOCAL_MACHINE, PinKind::Terminal, address)).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "cannot unpin a terminal the herdr label unpinned");
            false
        });
    }
    if changed {
        if let Ok(pins) = state.sessions.pins() {
            publish(state, &pins);
        }
    }
}

pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let pins = state.sessions.pins().map_err(session_error)?;
    pins.iter().map(|p| serde_json::to_value(p).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))).collect()
}

fn parse_before(before: &Option<String>) -> Result<Option<PinRef>, RpcError> {
    before.as_deref().map(PinRef::parse).transpose()
}

// A pin is the person's choice of what to keep in view, so this daemon keeps
// it for a target on any machine, named by that machine: pinning a remote
// terminal or session needs no link to its machine.
fn add_pin(state: &mut State, input: &PinAddIn) -> Result<PinsOut, RpcError> {
    let before = parse_before(&input.before)?;
    let changed = state.sessions.pin(input.target.key(), before.as_ref().map(PinRef::key), Timestamp::now()).map_err(session_error)?;
    finish(state, changed)
}

fn remove_pin(state: &mut State, input: &PinRemoveIn) -> Result<PinsOut, RpcError> {
    let changed = state.sessions.unpin(input.target.key()).map_err(session_error)?;
    finish(state, changed)
}

fn move_pin(state: &mut State, input: &PinMoveIn) -> Result<PinsOut, RpcError> {
    let before = parse_before(&input.before)?;
    let changed = state.sessions.move_pin(input.target.key(), before.as_ref().map(PinRef::key)).map_err(session_error)?;
    finish(state, changed)
}

fn finish(state: &mut State, changed: bool) -> Result<PinsOut, RpcError> {
    let pins = state.sessions.pins().map_err(session_error)?;
    if changed {
        publish(state, &pins);
    }
    Ok(PinsOut { pins })
}

fn list_pins(state: &State, input: &PinListIn) -> Result<PinsOut, RpcError> {
    let mut pins = state.sessions.pins().map_err(session_error)?;
    if let Some(machine) = &input.machine {
        pins.retain(|p| &p.machine == machine);
    }
    Ok(PinsOut { pins })
}

pub fn pin_handlers(router: &mut Router) {
    router.bind::<PinAdd>(|ctx: &mut Ctx, input| add_pin(ctx.state, &input));
    router.bind::<PinRemove>(|ctx: &mut Ctx, input| remove_pin(ctx.state, &input));
    router.bind::<PinMove>(|ctx: &mut Ctx, input| move_pin(ctx.state, &input));
    router.bind::<PinList>(|ctx: &mut Ctx, input| list_pins(ctx.state, &input));
}

/// Drops the pin of a session that is deleted or no longer holds its name (recycled, corrupted). A stopped session keeps it: the Pinned list shows it dimmed.
/// Callers pass only what the session's own machine reported, never a machine that merely went quiet.
pub(crate) fn forget_session(state: &mut State, machine: &str, id: &str) {
    forget(state, (machine, PinKind::Session, id));
}

/// Drops the pins of local terminals that ended. Core hands an address to the next terminal, so a pin that outlived its terminal would land on a stranger.
fn forget_terminals(state: &mut State, addresses: &BTreeSet<String>) {
    for address in addresses {
        forget(state, (LOCAL_MACHINE, PinKind::Terminal, address));
    }
}

fn forget(state: &mut State, key: sessions::PinKey<'_>) {
    match state.sessions.unpin(key) {
        Ok(true) => {
            if let Ok(pins) = state.sessions.pins() {
                publish(state, &pins);
            }
        }
        Ok(false) => {}
        Err(e) => tracing::warn!(error = %e, "cannot drop a pin whose target is gone"),
    }
}

/// The local terminals the core watch has seen live. A terminal pin ends only
/// for an address in this set: a pin made before the watch learned of its
/// terminal, or for a terminal it never lists, is never dropped here. Remote
/// addresses (`box/t7`) are left out, because the local core losing its link to
/// a machine looks the same as that machine's terminals ending.
#[derive(Default)]
pub(crate) struct SeenTerminals {
    live: BTreeSet<String>,
    /// Live addresses labeled `ktrlr.keep=0`: core never restarts them, so their exit ends the pin.
    unkept: BTreeSet<String>,
}

impl SeenTerminals {
    /// Takes one batch of changes. Answers the seen addresses that ended in it.
    /// An address that ended and came back inside the batch counts as live.
    fn apply(&mut self, changes: &[Change]) -> BTreeSet<String> {
        let mut ended = BTreeSet::new();
        for change in changes {
            match change {
                Change::Snapshot(terminals) => {
                    let local = || terminals.iter().filter(|t| is_local(&t.address));
                    let listed: BTreeSet<String> = local().map(|t| t.address.clone()).collect();
                    ended.extend(self.live.difference(&listed).cloned());
                    self.live = listed;
                    self.unkept = local().filter(|t| labels_opt_out_of_keep(&t.labels)).map(|t| t.address.clone()).collect();
                }
                Change::Event(event) if is_local(&event.terminal) => match &event.kind {
                    EventKind::Created(t) | EventKind::Restarted(t) if is_local(&t.address) => {
                        self.live.insert(t.address.clone());
                        self.label(&t.address, &t.labels);
                    }
                    EventKind::Labels { labels, record } => {
                        self.label(&event.terminal, record.as_ref().map_or(labels, |r| &r.labels));
                    }
                    // A kept terminal holds its address after it exits and can be restarted, so its pin stays until core removes it.
                    EventKind::Finished { .. } if self.unkept.remove(&event.terminal) && self.live.remove(&event.terminal) => {
                        ended.insert(event.terminal.clone());
                    }
                    EventKind::Removed if self.live.remove(&event.terminal) => {
                        self.unkept.remove(&event.terminal);
                        ended.insert(event.terminal.clone());
                    }
                    _ => {}
                },
                Change::Event(_) | Change::Closed => {}
            }
        }
        ended.retain(|address| !self.live.contains(address));
        ended
    }

    fn label(&mut self, address: &str, labels: &Labels) {
        if labels_opt_out_of_keep(labels) {
            self.unkept.insert(address.to_owned());
        } else {
            self.unkept.remove(address);
        }
    }

    /// Drops the pins of the terminals that ended in `changes`.
    /// Also drops their tags, and on a snapshot the tags of every local address core no longer lists.
    pub(crate) fn follow(&mut self, state: &mut State, changes: &[Change]) {
        let ended = self.apply(changes);
        forget_terminals(state, &ended);
        crate::item_tags::forget_terminals(state, &ended);
        if let Some(terminals) = changes.iter().rev().find_map(|c| match c {
            Change::Snapshot(terminals) => Some(terminals),
            _ => None,
        }) {
            let listed: BTreeSet<String> = terminals.iter().filter(|t| is_local(&t.address)).map(|t| t.address.clone()).collect();
            crate::item_tags::keep_terminals(state, &listed);
        }
    }
}

fn is_local(address: &str) -> bool {
    sessions::machine_of(address) == LOCAL_MACHINE
}

/// Pins used to be the core label `ktrlr.pinned` on a terminal. Moves each one
/// on this machine's core into the daemon's list, then clears the label.
/// A label ended with its terminal; a stored pin does not, so local pins
/// whose terminal is gone are dropped here too, before core can hand the
/// address to a new terminal.
/// Runs on its own thread so an unreachable core does not delay the start.
pub(crate) fn start_migration(inner: &Arc<Inner>) {
    let inner = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("pins-migration".into()).spawn(move || {
        if let Err(e) = migrate_core_labels(&inner) {
            tracing::warn!(error = %e.message, "cannot move pins off the core labels; the next start tries again");
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the pin migration");
    }
}

fn migrate_core_labels(inner: &Arc<Inner>) -> Result<(), RpcError> {
    // A pin made after this list was taken may name a terminal the list predates.
    let listed_at = Timestamp::now();
    let terminals = inner.terminals.list(&Labels::new(), false)?;
    let labeled: Vec<_> = terminals.iter().filter(|t| sessions::machine_of(&t.address) == LOCAL_MACHINE && t.labels.get(LEGACY_LABEL).is_some_and(|v| !v.is_empty())).collect();
    let mut changed = false;
    let stale: Vec<Pin> = inner
        .state()
        .sessions
        .pins()
        .map_err(session_error)?
        .into_iter()
        .filter(|p| p.kind == PinKind::Terminal && p.machine == LOCAL_MACHINE && p.pinned_at < listed_at && !terminals.iter().any(|t| t.address == p.target))
        .collect();
    for pin in &stale {
        changed |= inner.state().sessions.unpin((&pin.machine, pin.kind, &pin.target)).map_err(session_error)?;
    }
    let now = Timestamp::now();
    for terminal in &labeled {
        changed |= inner.state().sessions.pin((LOCAL_MACHINE, PinKind::Terminal, &terminal.address), None, now).map_err(session_error)?;
    }
    if changed {
        let mut state = inner.state();
        let pins = state.sessions.pins().map_err(session_error)?;
        publish(&mut state, &pins);
    }
    let cleared = Labels::from([(LEGACY_LABEL.to_owned(), String::new())]);
    for terminal in labeled {
        // A terminal that ended in between has nothing left to clear.
        if let Err(e) = inner.terminals.label(&terminal.address, &cleared) {
            if e.kind() != ErrorKind::NotFound {
                return Err(e);
            }
        }
    }
    Ok(())
}
