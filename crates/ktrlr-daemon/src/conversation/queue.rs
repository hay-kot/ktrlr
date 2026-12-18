//! The prompts a person queued while the agent worked (`conversation.queue`). The daemon keeps them in the sessions store and
//! writes one to the agent each time its turn ends, through `send`, so a prompt the agent never takes ends up as not sent.

use std::sync::Arc;

use ktrlr_ops::agent::conversation::{
    ConversationQueueIn, ConversationQueueItemIn, ConversationQueueMoveIn, ConversationQueueRemoved, ConversationSendIn, ConversationStatus, ConversationView, Item, ItemKind, NotSent, QueuedMessage,
};
use ktrlr_proto::RpcError;
use sessions::{QueueState, QueuedPrompt, Timestamp};

use super::{ConvKey, Inner, adapter, agent_word, now_ms, publish_changed, publish_item, resolve, send, slot, unsent, view_of};
use crate::errors::store_error;

/// The waiting prompts of conversation `key`, as clients see them.
pub(super) fn waiting(state: &crate::State, key: &ConvKey) -> Vec<QueuedMessage> {
    match state.sessions.queue(&key.session, &key.agent) {
        Ok(rows) => rows.into_iter().filter(|row| row.state == QueueState::Waiting).map(message).collect(),
        Err(e) => {
            tracing::warn!(conversation = %key.address(), "cannot read the queued prompts: {e}");
            Vec::new()
        }
    }
}

fn message(row: QueuedPrompt) -> QueuedMessage {
    QueuedMessage { id: row.id, text: row.text, attachments: row.attachments, seq: row.seq }
}

fn key_of(inner: &Arc<Inner>, session: &str, agent: Option<&str>) -> Result<(ConvKey, String, String), RpcError> {
    let session = resolve(&inner.state(), session)?;
    let slot = slot(inner, &session, agent)?;
    Ok((slot.key, session.machine, session.id))
}

/// `conversation.queue`.
pub(super) fn queue(inner: &Arc<Inner>, input: ConversationQueueIn) -> Result<ConversationView, RpcError> {
    let (key, machine, _) = key_of(inner, &input.session, input.terminal.as_deref())?;
    let new = QueuedPrompt {
        id: input.id,
        machine,
        session: key.session.clone(),
        agent: key.agent.clone(),
        seq: 0,
        text: input.text,
        attachments: input.attachments,
        created_at: Timestamp(i64::try_from(now_ms()).unwrap_or(i64::MAX)),
        state: QueueState::Waiting,
    };
    {
        let mut state = inner.state();
        state.sessions.queue_add(&new).map_err(store_error)?;
        publish_changed(&mut state, &key);
    }
    deliver_next(inner, &key);
    let state = inner.state();
    view_of(&state, &key, agent_word(&state, &key), false)
}

/// `conversation.queue_move`.
pub(super) fn move_prompts(inner: &Arc<Inner>, input: ConversationQueueMoveIn) -> Result<ConversationView, RpcError> {
    let (key, ..) = key_of(inner, &input.session, input.terminal.as_deref())?;
    let mut state = inner.state();
    state.sessions.queue_reorder(&key.session, &key.agent, &input.ids).map_err(store_error)?;
    publish_changed(&mut state, &key);
    view_of(&state, &key, agent_word(&state, &key), false)
}

/// `conversation.queue_remove`.
pub(super) fn remove(inner: &Arc<Inner>, input: ConversationQueueItemIn) -> Result<ConversationQueueRemoved, RpcError> {
    let (key, ..) = key_of(inner, &input.session, input.terminal.as_deref())?;
    let mut state = inner.state();
    let removed = state.sessions.queue_remove(&key.session, &key.agent, &input.id).map_err(store_error)?;
    publish_changed(&mut state, &key);
    let view = view_of(&state, &key, agent_word(&state, &key), false)?;
    Ok(ConversationQueueRemoved { view, removed: message(removed) })
}

/// `conversation.queue_send`: writes the prompt now, whatever the turn does.
pub(super) fn send_now(inner: &Arc<Inner>, input: ConversationQueueItemIn) -> Result<ConversationView, RpcError> {
    let (key, ..) = key_of(inner, &input.session, input.terminal.as_deref())?;
    let prompt = {
        let mut state = inner.state();
        let prompt = state.sessions.queue_take(&key.session, &key.agent, &input.id).map_err(store_error)?;
        publish_changed(&mut state, &key);
        prompt
    };
    let outcome = write(inner, &key, &prompt);
    let reached_the_agent_or_not_sent = outcome.as_ref().err().is_none_or(already_not_sent);
    let mut state = inner.state();
    if reached_the_agent_or_not_sent {
        finish(&mut state, &prompt.id);
    } else if let Err(e) = state.sessions.queue_release(&prompt.id) {
        tracing::warn!(conversation = %key.address(), "cannot put a queued prompt back: {e}");
    }
    publish_changed(&mut state, &key);
    drop(state);
    outcome?;
    let state = inner.state();
    view_of(&state, &key, agent_word(&state, &key), false)
}

/// Writes the first waiting prompt when the conversation is idle and its process runs. One prompt goes per idle: the
/// conversation counts as busy from the take until the write ends, so two calls at once cannot send two.
pub(super) fn deliver_next(inner: &Arc<Inner>, key: &ConvKey) {
    let prompt = {
        let mut state = inner.state();
        let ready = state.conversations.by_key.get(key).is_some_and(|c| c.status == ConversationStatus::Idle && c.process.is_some() && !c.replaying && !c.queue_writing);
        if !ready {
            return;
        }
        let prompt = match state.sessions.queue_take_head(&key.session, &key.agent) {
            Ok(Some(prompt)) => prompt,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(conversation = %key.address(), "cannot take the next queued prompt: {e}");
                return;
            }
        };
        if let Some(conversation) = state.conversations.by_key.get_mut(key) {
            conversation.queue_writing = true;
        }
        publish_changed(&mut state, key);
        prompt
    };
    let writer = (Arc::clone(inner), key.clone(), prompt.clone());
    let spawned = std::thread::Builder::new().name("conversation-queue".into()).spawn(move || write_taken(&writer.0, &writer.1, &writer.2));
    if let Err(e) = spawned {
        tracing::warn!(conversation = %key.address(), "cannot write the queued prompt: {e}");
        let mut state = inner.state();
        if let Some(conversation) = state.conversations.by_key.get_mut(key) {
            conversation.queue_writing = false;
        }
        if let Err(e) = state.sessions.queue_release(&prompt.id) {
            tracing::warn!(conversation = %key.address(), "cannot put a queued prompt back: {e}");
        }
        publish_changed(&mut state, key);
    }
}

fn write_taken(inner: &Arc<Inner>, key: &ConvKey, prompt: &QueuedPrompt) {
    let outcome = write(inner, key, prompt);
    let mut state = inner.state();
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        conversation.queue_writing = false;
    }
    finish(&mut state, &prompt.id);
    if let Err(error) = outcome
        && !already_not_sent(&error)
    {
        park_as_not_sent(inner, &mut state, key, prompt, &error.message);
    }
    publish_changed(&mut state, key);
}

fn write(inner: &Arc<Inner>, key: &ConvKey, prompt: &QueuedPrompt) -> Result<(), RpcError> {
    let input = ConversationSendIn {
        session: key.session.clone(),
        terminal: Some(key.agent.clone()),
        agent: None,
        text: prompt.text.clone(),
        attachments: prompt.attachments.clone(),
        start: false,
        replaces: None,
    };
    send(inner, input).map(drop)
}

/// A failed write that began has a message in the conversation, which `deliver_message` gave back as not sent.
fn already_not_sent(error: &RpcError) -> bool {
    error.data.detail.as_ref().is_some_and(|detail| detail.get("not_sent").is_some())
}

fn finish(state: &mut crate::State, id: &str) {
    if let Err(e) = state.sessions.queue_finish(id) {
        tracing::warn!("cannot delete a queued prompt that went out: {e}");
    }
}

/// A prompt that failed before it reached the agent (its files are gone, its process would not start) goes to the person
/// as not sent, as a message that the agent never took does.
fn park_as_not_sent(inner: &Arc<Inner>, state: &mut crate::State, key: &ConvKey, prompt: &QueuedPrompt, reason: &str) {
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    let now = now_ms();
    let item = Item {
        text: prompt.text.clone(),
        started_at: Some(now),
        ended_at: Some(now),
        not_sent: Some(NotSent { reason: reason.to_owned(), hint: None, text: prompt.text.clone(), attachments: prompt.attachments.clone() }),
        ..adapter::item(prompt.id.clone(), ItemKind::User)
    };
    conversation.not_sent.push(item.clone());
    unsent::keep(inner, state, key);
    publish_item(state, key, &item);
}

/// Drops the prompts a daemon wrote before it ended. The agent's host replays what that daemon sent, so a second write would
/// send them twice; one the host did not get shows as not sent through the pending message's own check.
pub(crate) fn drop_written(store: &mut sessions::SessionStore) {
    match store.queue_drop_written() {
        Ok(0) => {}
        Ok(dropped) => tracing::info!(prompts = dropped, "dropped queued prompts that a previous daemon had written"),
        Err(e) => tracing::error!(error = %e, "cannot drop queued prompts that a previous daemon had written"),
    }
}

/// The queue goes with the session's agents: they were recycled away.
pub(super) fn forget_session(state: &mut crate::State, session: &str) {
    if let Err(e) = state.sessions.queue_forget(session, None) {
        tracing::warn!(session, "cannot forget the queued prompts: {e}");
    }
}
