//! Agent pins: the terminals a person keeps at the top of the agent lists.
//! They are records of this daemon, one per machine-qualified terminal, and
//! every change goes out as a `pins` event with the whole list.

use std::sync::Arc;

use core_client::types::Labels;
use ktrlr_ops::agent::pins::{AgentPin, AgentPinIn, AgentPins, AgentPinsIn, AgentPinsOut};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use ktrlr_tasks::Timestamp;
use serde_json::{Value, json};
use sessions::{LOCAL_MACHINE, Pin};

use crate::agent_sessions::session_error;
use crate::{Ctx, Inner, Router, State};

/// The core label that kept pins before the daemon did.
const LEGACY_LABEL: &str = "ktrlr.pinned";

fn publish(state: &mut State, pins: &[Pin]) {
    state.hub.publish(Topic::Pins, "pins", json!({ "pins": pins }));
}

pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let pins = state.sessions.pins().map_err(session_error)?;
    pins.iter().map(|p| serde_json::to_value(p).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))).collect()
}

// A pin is the person's choice of what to keep in view, so this daemon keeps
// it for a terminal on any machine, named by that machine: pinning a remote
// agent needs no link to its machine.
fn set_pin(state: &mut State, input: &AgentPinIn) -> Result<AgentPinsOut, RpcError> {
    let changed = if input.pinned {
        state.sessions.pin(&input.machine, &input.terminal, Timestamp::now())
    } else {
        state.sessions.unpin(&input.machine, &input.terminal)
    }
    .map_err(session_error)?;
    let pins = state.sessions.pins().map_err(session_error)?;
    if changed {
        publish(state, &pins);
    }
    Ok(AgentPinsOut { pins })
}

fn list_pins(state: &State, input: &AgentPinsIn) -> Result<AgentPinsOut, RpcError> {
    let mut pins = state.sessions.pins().map_err(session_error)?;
    if let Some(machine) = &input.machine {
        pins.retain(|p| &p.machine == machine);
    }
    Ok(AgentPinsOut { pins })
}

pub fn pin_handlers(router: &mut Router) {
    router.bind::<AgentPin>(|ctx: &mut Ctx, input| set_pin(ctx.state, &input));
    router.bind::<AgentPins>(|ctx: &mut Ctx, input| list_pins(ctx.state, &input));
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
    let stale: Vec<Pin> = inner.state().sessions.pins().map_err(session_error)?.into_iter()
        .filter(|p| p.machine == LOCAL_MACHINE && p.pinned_at < listed_at && !terminals.iter().any(|t| t.address == p.terminal))
        .collect();
    for pin in &stale {
        changed |= inner.state().sessions.unpin(&pin.machine, &pin.terminal).map_err(session_error)?;
    }
    let now = Timestamp::now();
    for terminal in &labeled {
        changed |= inner.state().sessions.pin(LOCAL_MACHINE, &terminal.address, now).map_err(session_error)?;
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
