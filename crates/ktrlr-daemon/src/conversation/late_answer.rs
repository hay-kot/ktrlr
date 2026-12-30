//! What a late answer (`late_answers`) needs of the agent it goes to: whether it is free, the send, and whether it has the message already.

use super::*;

/// Whether `agent` can take a late answer now: it is between turns, or has no process and a send starts one. An agent that waits on the
/// person cannot, and neither can one the person stopped, until its queue goes on.
pub(crate) fn takes_late_answer(inner: &Arc<Inner>, session: &str, agent: &str) -> bool {
    let key = ConvKey::new(session, agent);
    let queued = {
        let state = inner.state();
        let conversation = state.conversations.by_key.get(&key);
        let runs = conversation.is_some_and(|c| c.process.is_some());
        let is_free = conversation.is_none_or(|c| {
            let between_turns = if runs { c.status == ConversationStatus::Idle } else { c.status == ConversationStatus::Stopped };
            between_turns && !c.replaying && !c.queue_writing
        });
        let passes = state.conversations.answered_since_stop.contains(&key);
        if !is_free || inner.conversation_starts.held(&key) || queue::is_stopped(&state, &key) && !passes || queue::owes_mode(&state, &key) {
            return false;
        }
        runs && !passes && !queue::waiting(&state, &key).is_empty()
    };
    // The person's own prompts go first.
    if queued {
        queue::deliver_next(inner, &key);
    }
    !queued
}

pub(crate) fn is_in_turn(state: &State, session: &str, agent: &str) -> bool {
    state.conversations.by_key.get(&ConvKey::new(session, agent)).is_some_and(Conversation::is_in_known_turn)
}

/// A late answer waits for `agent` from now on. The person who answers after they stopped a turn asks the agent to go on with the answer,
/// but not with the prompts they held back.
pub(crate) fn late_answer_came(state: &mut State, session: &str, agent: &str) {
    let key = ConvKey::new(session, agent);
    let shown = agent_rows::row(state, session, agent).is_ok_and(|row| agent_rows::in_conversation(&row));
    if shown && !state.conversations.by_key.get(&key).is_some_and(Conversation::turn_runs) {
        if queue::waiting(state, &key).is_empty() {
            queue::set_stopped(state, &key, false);
        } else if queue::is_stopped(state, &key) {
            state.conversations.answered_since_stop.insert(key);
        }
    }
}

/// Takes the late answers the stopped agent `key` never read out of the person's unsent messages. They go out after its next start.
pub(super) fn owe_unread(state: &mut State, key: &ConvKey) {
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    let unsent = std::mem::take(&mut conversation.not_sent);
    let kept: Vec<Item> = unsent.into_iter().filter(|item| !crate::late_answers::owe_again(state, &item.text)).collect();
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        conversation.not_sent = kept;
    }
}

/// Whether ktrlr can find the input box of `agent` on its terminal's screen, so that a screen without one shows something else.
pub(crate) fn has_readable_box(state: &State, session: &str, agent: &str) -> bool {
    let program = agent_rows::row(state, session, agent).ok().and_then(|row| Agent::stored(row.identity.as_ref()));
    program.is_some_and(|program| program.adapter().has_readable_box())
}

/// Sends a late answer as the person's message. One the agent does not take is the person's, as a message that was not sent: a second try
/// would only fail again. An error means that the answer is still owed: this daemon stops before it knows, or the agent was stopped.
pub(crate) fn send_late_answer(inner: &Arc<Inner>, session: &str, agent: &str, text: &str) -> Result<(), RpcError> {
    let input = ConversationSendIn { session: session.to_owned(), terminal: Some(agent.to_owned()), agent: None, text: text.to_owned(), attachments: Vec::new(), start: false, replaces: None };
    // A turn can have begun since the look, and an agent with no steer takes a message only after it.
    let sent = queue::hold_until_turn_ends(inner, &input, false, None, None).and_then(|held| if held.is_some() { Ok(()) } else { send_with(inner, input, false).map(drop) });
    let Err(error) = sent else { return Ok(()) };
    if inner.stopping.load(Ordering::SeqCst) || !crate::late_answers::runs(&inner.state(), session, agent) {
        return Err(error);
    }
    if error.data.detail.as_ref().is_some_and(|detail| detail.get("not_sent").is_some()) {
        return Ok(());
    }
    let key = ConvKey::new(session, agent);
    let program = agent_rows::row(&inner.state(), session, agent).ok().and_then(|row| Agent::stored(row.identity.as_ref()));
    let Some(program) = program else { return Err(error) };
    unsent::give_back(inner, &key, program, text, &error.message);
    publish_restarted(&mut inner.state(), &key);
    Ok(())
}

/// Whether `agent` has the late answer `text`, which starts with `start`, or the person has it back as not sent. For a send that a
/// stopped daemon, or a core that did not answer, left open.
pub(crate) fn has_late_answer(inner: &Arc<Inner>, session: &str, agent: &str, start: &str, text: &str) -> bool {
    let key = ConvKey::new(session, agent);
    if unsent::holds(inner, &key, text) {
        return true;
    }
    {
        let state = inner.state();
        let shown = state.conversations.by_key.get(&key).is_some_and(|c| c.transcript.items.iter().chain(&c.not_sent).any(|item| item.kind == ItemKind::User && item.text.contains(start)));
        let queued = state.sessions.queue(session, agent).is_ok_and(|rows| rows.iter().any(|row| row.text.contains(start)));
        if shown || queued {
            return true;
        }
    }
    let Ok(record) = resolve(&inner.state(), session) else { return false };
    let Ok(slot) = slot(inner, &record, Some(agent)) else { return false };
    let file = slot.agent().and_then(|program| program.adapter().store(inner)?.file(&record.path, slot.conversation()?));
    if file.and_then(|file| std::fs::read(file).ok()).is_some_and(|bytes| String::from_utf8_lossy(&bytes).contains(start)) {
        return true;
    }
    let live = agent_sessions::live_terminals(inner, &record);
    let terminal = agent_sessions::agent_terminal(&live, agent).filter(|_| slot.view() == AgentView::Terminal);
    terminal.is_some_and(|t| inner.terminals.read(&t.address, crate::terminals::DEFAULT_LINES).is_ok_and(|read| read.text.contains(start)))
}
