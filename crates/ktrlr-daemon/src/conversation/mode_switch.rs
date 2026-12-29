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

/// Switches the running agent of `key` to `mode` (an agent that takes a mode live), or starts it again so its launch reads the owed mode.
pub(crate) fn switch(inner: &Arc<Inner>, key: &ConvKey, mode: &str) -> Switched {
    let starting = hold_start(inner, key);
    let mut state = inner.state();
    // Level changes pick their mode and then let go of the lock, so a later one can land first: what the share owes now wins.
    let owed = crate::share::skip::owed_live_mode(&state, key);
    let mode = owed.as_deref().unwrap_or(mode);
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

/// Runs the switch that waited for the turn's end. The launch reads the owed mode, so the mode itself is not needed here.
pub(super) fn at_turn_end(inner: &Arc<Inner>, key: &ConvKey) {
    let mode = crate::share::skip::owed_live_mode(&inner.state(), key);
    let switched = switch(inner, key, mode.as_deref().unwrap_or_default());
    crate::share::skip::switched(inner, key, switched);
}
