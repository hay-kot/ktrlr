//! Moves a running agent into the mode a share's command level owes it: the skip mode while a share is at Skip, the earlier mode after. This
//! is not `conversation.mode`: the agent's stored mode does not change (`share::skip` owns it), and a terminal view, a closed row or a
//! replay do not stop it. claude switches at once, also mid-turn. codex takes its approval policy only when its process starts, so it gets a
//! new process between turns: mid-turn the switch waits for the turn's end (`at_turn_end`), before the queue goes on.

use std::sync::Arc;

use ktrlr_proto::RpcError;

use super::input::Ticket;
use super::{ConvKey, end_unless_ready, hold_start, note_failed_start, publish_changed, publish_restarted, queue, start_process, stop_process, unsent};
use crate::Inner;

/// How a switch went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Switched {
    /// The agent got the switch; its report of the mode confirms it.
    Live,
    /// A turn runs: codex switches when it ends.
    AtTurnEnd,
    /// A new process started, or starts with the next prompt, in the mode the launch reads.
    Restarted,
    /// No process runs: the next launch reads the mode.
    NotRunning,
}

/// Switches the running agent of `key` to the mode its share owes now (an agent that takes a mode live), or starts it again so its launch reads
/// that mode. Nothing owed, nothing switched.
pub(crate) fn switch(inner: &Arc<Inner>, key: &ConvKey) -> Switched {
    let starting = hold_start(inner, key);
    let mut state = inner.state();
    // Level changes and restores let go of the lock before they switch, so a later one can land first: the mode is read here, under it.
    let Some(owed) = crate::share::skip::owed_live_mode(&state, key) else {
        if let Some(conversation) = state.conversations.by_key.get_mut(key) {
            conversation.switch_at_turn_end = false;
        }
        return Switched::NotRunning;
    };
    let mode = owed.as_str();
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return Switched::NotRunning };
    let Some(agent) = conversation.agent else { return Switched::NotRunning };
    if conversation.process.is_none() {
        conversation.switch_at_turn_end = false;
        return Switched::NotRunning;
    }
    if agent.adapter().sets_mode_live() {
        let Some(stdin) = conversation.process.as_ref().map(|p| Arc::clone(&p.stdin)) else { return Switched::NotRunning };
        let records = conversation.driver.as_mut().map(|driver| driver.set_mode(mode)).unwrap_or_default();
        conversation.mode_before = conversation.reported_mode.clone();
        let tickets: Vec<Ticket> = records.iter().map(|record| stdin.push(record, None)).collect();
        let limits = stdin.limits();
        drop(state);
        if let Err(refused) = super::input::wait_all(&tickets, limits) {
            tracing::warn!(session = %key.session, agent = %key.agent, "the mode switch a share owes did not reach the agent: {refused:?}");
        }
        return Switched::Live;
    }
    if conversation.turn_runs() || conversation.replaying {
        conversation.switch_at_turn_end = true;
        return Switched::AtTurnEnd;
    }
    conversation.switch_at_turn_end = false;
    let (process, items_changed) = conversation.take_process_between_turns();
    if process.is_some() {
        unsent::keep(inner, &state, key);
    }
    if items_changed {
        publish_restarted(&mut state, key);
    }
    publish_changed(&mut state, key);
    drop(state);
    stop_process(process);
    if let Err(e) = restart_for_queue(inner, key, &starting) {
        note_failed_start(&mut inner.state(), key, e);
    }
    Switched::Restarted
}

/// An agent that did not confirm the earlier mode a share owes it while prompts wait: between turns its process starts again, and the launch
/// reads the stored mode, which the restore wrote. Does nothing when nothing waits, no process runs, or a turn runs (the turn ends in the mode
/// it has).
pub(crate) fn restart_unconfirmed(inner: &Arc<Inner>, key: &ConvKey) -> Option<()> {
    let starting = hold_start(inner, key);
    let mut state = inner.state();
    if !crate::share::skip::owes_earlier_mode(&state, key) || !queue::goes_on(&state, key) {
        return None;
    }
    let conversation = state.conversations.by_key.get_mut(key)?;
    if conversation.process.is_none() || conversation.turn_runs() || conversation.replaying {
        return None;
    }
    conversation.switch_at_turn_end = false;
    let (process, items_changed) = conversation.take_process_between_turns();
    if process.is_some() {
        unsent::keep(inner, &state, key);
    }
    if items_changed {
        publish_restarted(&mut state, key);
    }
    publish_changed(&mut state, key);
    drop(state);
    stop_process(process);
    // The row goes before the start: the new process runs in the stored mode, and the queue holds nothing back from it.
    crate::share::skip::switched(inner, key, Switched::Restarted);
    if let Err(e) = restart_for_queue(inner, key, &starting) {
        note_failed_start(&mut inner.state(), key, e);
    }
    Some(())
}

/// A process ended for a new mode starts again at once when prompts wait: only a running one takes them.
fn restart_for_queue(inner: &Arc<Inner>, key: &ConvKey, starting: &super::Starting) -> Result<(), RpcError> {
    if !queue::goes_on(&inner.state(), key) {
        return Ok(());
    }
    let started = start_process(inner, key, starting);
    end_unless_ready(inner, key);
    started.map(drop)
}

/// Whether a switch waits for the turn that just ended.
pub(super) fn due(inner: &Inner, key: &ConvKey) -> bool {
    inner.state().conversations.by_key.get(key).is_some_and(|c| c.switch_at_turn_end && !c.turn_runs() && !c.replaying)
}

/// Runs the switch that waited for the turn's end.
pub(super) fn at_turn_end(inner: &Arc<Inner>, key: &ConvKey) {
    let switched = switch(inner, key);
    crate::share::skip::switched(inner, key, switched);
}
