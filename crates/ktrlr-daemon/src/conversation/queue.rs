//! The prompts a person queued while the agent worked (`conversation.queue`). The daemon keeps them in the sessions store and
//! writes one to the agent each time its turn ends, through `send`, so a prompt the agent never takes ends up as not sent.

use std::sync::Arc;

use ktrlr_ops::agent::conversation::{
    ConversationQueueIn, ConversationQueueItemIn, ConversationQueueMoveIn, ConversationQueueRemoved, ConversationSendIn, ConversationStatus, ConversationView, Item, ItemKind, NotSent, QueuedMessage,
    Steer,
};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::{QueueState, QueuedPrompt, Timestamp};

use super::{ConvKey, HandedBack, Inner, adapter, agent_word, now_ms, publish_changed, publish_item, publish_restarted, resolve, slot, take_unsent, unsent, view_of};
use crate::Caller;
use crate::errors::store_error;

/// The id prefix of a message that `hold_until_turn_ends` queued, as opposed to a prompt the person queued.
const STEER_PREFIX: &str = "steer-";

/// Why a text the agent handed back that is none of the person's messages shows as not sent.
/// For a text that is none of the messages Ktrlr sent: an extension wrote it, or rewrote the person's.
pub(super) const NOT_OURS: &str = "The agent gave this back when it was stopped, and Ktrlr does not know which message it was.";

fn stamp() -> Timestamp {
    Timestamp(i64::try_from(now_ms()).unwrap_or(i64::MAX))
}

/// The waiting prompts of conversation `key`, as clients see them.
pub(super) fn waiting(state: &crate::State, key: &ConvKey) -> Vec<QueuedMessage> {
    match state.sessions.queue(&key.session, &key.agent) {
        // An Editor's message whose ticket the share took back goes nowhere, so it is not shown either (`deliver_next` drops it).
        Ok(rows) => rows
            .into_iter()
            .filter(|row| row.state == QueueState::Waiting && (!crate::share::is_editor_prompt(&row.id) || crate::share::editor_may_write(state, &row.id).is_ok()))
            .map(|row| named(state, &key.session, row))
            .collect(),
        Err(e) => {
            tracing::warn!(conversation = %key.address(), "cannot read the queued prompts: {e}");
            Vec::new()
        }
    }
}

fn message(row: QueuedPrompt) -> QueuedMessage {
    QueuedMessage { id: row.id, text: row.text, attachments: row.attachments, seq: row.seq, from: None }
}

/// Prompt `row` as the strip shows it: a guest's message names the guest and holds the guest's words. The queue keeps the text the agent
/// gets. A host's approval names the prompt in its logged decision (`share::bind_approval`), an Editor's its ticket.
fn named(state: &crate::State, session: &str, row: QueuedPrompt) -> QueuedMessage {
    let mut message = message(row);
    if let Some((from, words)) = crate::share::queued_sender(state, session, &message.id, &message.text) {
        message.text = words;
        message.from = Some(from);
    }
    message
}

pub(super) fn key_of(inner: &Arc<Inner>, session: &str, agent: Option<&str>) -> Result<(ConvKey, String, String), RpcError> {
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
        created_at: stamp(),
        state: QueueState::Waiting,
        verbatim: false,
    };
    {
        let mut state = inner.state();
        let (_, added) = state.sessions.queue_add(&new).map_err(store_error)?;
        // A prompt the person adds after the stop asks the queue to go on. One added while a turn runs waits for that turn's end,
        // and a repeated call asks for nothing new.
        if added && !state.conversations.by_key.get(&key).is_some_and(super::Conversation::turn_runs) {
            set_stopped(&mut state, &key, false);
        }
        publish_changed(&mut state, &key);
    }
    deliver_next(inner, &key);
    let state = inner.state();
    view_of(&state, &key, agent_word(&state, &key), false)
}

/// Whether the conversation's agent has no steer and a turn runs, or a queued prompt is being written and starts one: a
/// message written now would be a second prompt in the turn, so it waits in the queue for the turn's end instead. A question that no
/// turn asked holds it too: its answer sends the queue on, and a prompt would leave the question behind.
pub(super) fn waits_for_turn_end(state: &crate::State, key: &ConvKey) -> bool {
    let writing = state.conversations.by_key.get(key).is_some_and(|c| c.queue_writing && takes_one_prompt_a_turn(c));
    writing || turn_takes_no_prompt(state, key) || owes_mode(state, key)
}

fn takes_one_prompt_a_turn(conversation: &super::Conversation) -> bool {
    conversation.process.is_some() && conversation.driver.as_ref().is_some_and(|d| d.steer() == Steer::AfterTurn)
}

/// As `waits_for_turn_end`, for a prompt the queue itself writes: `queue_writing` can stand for that same prompt, so only a turn counts.
pub(super) fn turn_takes_no_prompt(state: &crate::State, key: &ConvKey) -> bool {
    state.conversations.by_key.get(key).is_some_and(|c| super::in_turn(c.status) && takes_one_prompt_a_turn(c))
}

/// Puts prompt `id`, taken for a write that did not begin, back as the next one that goes.
pub(super) fn wait_again(state: &mut crate::State, key: &ConvKey, id: &str) -> Result<(), RpcError> {
    state.sessions.queue_release(id).map_err(store_error)?;
    // Not `put_first`: the messages the person sent meanwhile came after this prompt was on its way. The prompt waits already, so a
    // failure here is no failed write.
    if let Err(e) = state.sessions.queue_reorder(&key.session, &key.agent, &[id.to_owned()]) {
        tracing::warn!(conversation = %key.address(), "cannot put a prompt that waits again first in the queue: {e}");
    }
    publish_changed(state, key);
    Ok(())
}

/// A running agent between turns that still owes a share its earlier mode starts no turn: it would run in the skip mode. A person's steer
/// into a running turn still goes: that turn ends in the mode it began in, and the share says so.
pub(super) fn owes_mode(state: &crate::State, key: &ConvKey) -> bool {
    state.conversations.by_key.get(key).is_some_and(|c| c.process.is_some() && !super::in_turn(c.status)) && crate::share::skip::owes_earlier_mode(state, key)
}

/// As `owes_mode`, also within a turn: an Editor's message, which no person let into a turn in the skip mode.
pub(super) fn owes_mode_to_editors(state: &crate::State, key: &ConvKey) -> bool {
    state.conversations.by_key.get(key).is_some_and(|c| c.process.is_some()) && crate::share::skip::owes_earlier_mode(state, key)
}

/// Gives waiting prompt `id` the first place in the conversation's queue after the held steers, so it is the next one
/// written and the steers keep the order the person sent them in.
pub(super) fn put_first(state: &mut crate::State, key: &ConvKey, id: &str) -> Result<(), RpcError> {
    let mut order: Vec<String> = state.sessions.queue(&key.session, &key.agent).map_err(store_error)?.into_iter().filter(|row| row.state == QueueState::Waiting).map(|row| row.id).collect();
    let Some(at) = order.iter().position(|waiting| waiting == id) else {
        return Err(RpcError::new(ErrorKind::NotFound, format!("the conversation has no waiting prompt {id}")));
    };
    let first = order.remove(at);
    let steers = order.iter().take_while(|waiting| waiting.starts_with(STEER_PREFIX)).count();
    order.insert(at.min(steers), first);
    state.sessions.queue_reorder(&key.session, &key.agent, &order).map_err(store_error)
}

/// As `put_back`, for messages that were still on their way when their agent was replaced: also before the ones sent after them, which
/// wait at the front for the turn these began.
pub(super) fn put_back_first(inner: &Arc<Inner>, state: &mut crate::State, key: &ConvKey, messages: Vec<HandedBack>) -> Vec<String> {
    let ids = put_back(inner, state, key, messages);
    if ids.is_empty() {
        return ids;
    }
    let is_back = |row: &String| row.strip_prefix(STEER_PREFIX).is_some_and(|id| ids.iter().any(|back| back == id));
    let ordered = waiting(state, key).into_iter().map(|row| row.id).collect::<Vec<String>>();
    let (mut order, others): (Vec<String>, Vec<String>) = ordered.into_iter().partition(is_back);
    order.extend(others);
    if let Err(e) = state.sessions.queue_reorder(&key.session, &key.agent, &order) {
        tracing::warn!(conversation = %key.address(), "cannot put the messages for the next process first in the queue: {e}");
    }
    ids
}

/// `conversation.send` while a turn runs, for an agent whose protocol has no steer (`Steer::AfterTurn`): the message goes to the
/// front of the queue, so it is the next prompt written when the turn ends. A message that replaces an unsent one takes
/// that item out of the conversation, as `send` does. None when `send` writes it as usual: the agent can steer, no turn
/// runs, or the item it replaces is not there (`send` then fails with not_found).
/// `id` is an Editor's ticket (`share::editor_may_write`), which the row takes as its id; none for any other message.
/// `approval` is the share and proposal of a host's approval, whose logged decision then names the queued prompt.
pub(super) fn hold_until_turn_ends(inner: &Arc<Inner>, input: &ConversationSendIn, verbatim: bool, id: Option<&str>, approval: Option<(&str, &str)>) -> Result<Option<ConversationView>, RpcError> {
    let Ok((key, machine, _)) = key_of(inner, &input.session, input.terminal.as_deref()) else { return Ok(None) };
    let new = held(&key, machine, input, verbatim, id);
    let mut state = inner.state();
    // The turn's end writes the head of the queue under the same lock, so a turn that ends after this check finds the row.
    if !waits_for_turn_end(&state, &key) || !replaced_is_there(&state, &key, input) {
        return Ok(None);
    }
    if let Some(id) = id {
        crate::share::editor_may_write(&state, id).map_err(|why| RpcError::new(ErrorKind::Conflict, format!("{why}, so the message was not sent")))?;
    }
    state.sessions.queue_add(&new).map_err(store_error)?;
    put_first(&mut state, &key, &new.id)?;
    if let Some((share, proposal)) = approval {
        crate::share::bind_approval(&state, share, proposal, &new.id);
    }
    if let Some(replaces) = input.replaces.as_deref().filter(|_| verbatim) {
        carry_unsent_guest(&state, &key, replaces, &input.text, &new.id);
    }
    take_replaced(inner, &mut state, &key, input)?;
    go_on_for_message(&mut state, &key, &input.text);
    publish_changed(&mut state, &key);
    view_of(&state, &key, agent_word(&state, &key), false).map(Some)
}

/// `input` as a row of the queue.
fn held(key: &ConvKey, machine: String, input: &ConversationSendIn, verbatim: bool, id: Option<&str>) -> QueuedPrompt {
    QueuedPrompt {
        id: id.map_or_else(|| format!("{STEER_PREFIX}{}", sessions::new_uuid()), str::to_owned),
        machine,
        session: key.session.clone(),
        agent: key.agent.clone(),
        seq: 0,
        text: input.text.clone(),
        attachments: input.attachments.clone(),
        created_at: stamp(),
        state: QueueState::Waiting,
        verbatim,
    }
}

/// A guest's message that was not sent goes again as `to` with `text`: its logged decision names `to` when the text is the one it held,
/// so the guest keeps its name. A different text is someone else's words and stays unnamed.
pub(super) fn carry_unsent_guest(state: &crate::State, key: &ConvKey, replaces: &str, text: &str, to: &str) {
    let unchanged = state.conversations.by_key.get(key).is_some_and(|c| c.not_sent.iter().any(|item| item.id == replaces && item.not_sent.as_ref().is_some_and(|unsent| unsent.text == text)));
    if unchanged {
        crate::share::rebind_approval(state, &key.session, replaces, to);
    }
}

fn replaced_is_there(state: &crate::State, key: &ConvKey, input: &ConversationSendIn) -> bool {
    input.replaces.as_ref().is_none_or(|id| state.conversations.by_key.get(key).is_some_and(|c| c.not_sent.iter().any(|item| item.id == *id)))
}

/// Takes the unsent message that `input` sends again out of the conversation.
fn take_replaced(inner: &Inner, state: &mut crate::State, key: &ConvKey, input: &ConversationSendIn) -> Result<(), RpcError> {
    let Some(replaces) = &input.replaces else { return Ok(()) };
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        take_unsent(conversation, replaces)?;
    }
    unsent::keep(inner, state, key);
    publish_restarted(state, key);
    Ok(())
}

/// Whether queued prompts go to the agent before a message sent now: no turn runs that the message could join, and the agent takes them
/// as soon as it is ready, or takes one at this moment. Not for a queue the person stopped, which waits for just such a message.
pub(super) fn goes_before_a_message(state: &crate::State, key: &ConvKey) -> bool {
    let about_to_take = |c: &super::Conversation| c.process.is_some() && !c.replaying && !super::in_turn(c.status);
    let Some(conversation) = state.conversations.by_key.get(key).filter(|c| about_to_take(c)) else { return false };
    !is_stopped(state, key) && (conversation.queue_writing || !waiting(state, key).is_empty())
}

/// Puts a sent message behind the prompts that wait, and answers its id there. None when the unsent message it replaces is not there:
/// `send` then says so.
pub(super) fn add_last(inner: &Inner, state: &mut crate::State, slot: &super::Slot, input: &ConversationSendIn, verbatim: bool, id: Option<&str>) -> Result<Option<String>, RpcError> {
    if !replaced_is_there(state, &slot.key, input) {
        return Ok(None);
    }
    let new = held(&slot.key, slot.session.machine.clone(), input, verbatim, id);
    state.sessions.queue_add(&new).map_err(store_error)?;
    if let Some(replaces) = input.replaces.as_deref().filter(|_| verbatim) {
        carry_unsent_guest(state, &slot.key, replaces, &input.text, &new.id);
    }
    take_replaced(inner, state, &slot.key, input)?;
    publish_changed(state, &slot.key);
    Ok(Some(new.id))
}

/// Where prompt `id` stands. None when a person took it out.
pub(super) fn state_of(state: &crate::State, key: &ConvKey, id: &str) -> Result<Option<QueueState>, RpcError> {
    Ok(state.sessions.queue(&key.session, &key.agent).map_err(store_error)?.into_iter().find(|row| row.id == id).map(|row| row.state))
}

/// Puts messages the agent handed back when it was stopped first in the queue, in the order they were sent. A stopped turn does
/// not start the queue, so they wait there for the person. One that cannot be queued, or that Ktrlr did not send, shows as not
/// sent instead: the queue goes on by itself, and nobody asked for that text. Answers the ids of all of them.
pub(super) fn put_back(inner: &Arc<Inner>, state: &mut crate::State, key: &ConvKey, messages: Vec<HandedBack>) -> Vec<String> {
    if messages.is_empty() {
        return Vec::new();
    }
    let machine = state.sessions.get(&key.session).map(|session| session.machine).map_err(|e| store_error(e).message);
    let (mut ids, mut runs) = (Vec::new(), Vec::new());
    for HandedBack { message, not_queued } in messages {
        let new = QueuedPrompt {
            id: format!("{STEER_PREFIX}{}", message.id),
            machine: machine.clone().unwrap_or_default(),
            session: key.session.clone(),
            agent: key.agent.clone(),
            seq: 0,
            text: message.draft.text,
            attachments: message.draft.attachments,
            created_at: stamp(),
            state: QueueState::Waiting,
            verbatim: message.verbatim,
        };
        crate::share::rebind_approval(state, &key.session, &message.id, &new.id);
        let refused = match &machine {
            _ if not_queued.is_some() => not_queued,
            Ok(_) => state.sessions.queue_add(&new).err().map(|e| store_error(e).message),
            Err(e) => Some(e.clone()),
        };
        if let Some(reason) = refused {
            let shown = state.conversations.by_key.get(key).is_some_and(|c| c.not_sent.iter().any(|item| item.id == new.id));
            if !shown {
                park_as_not_sent(inner, state, key, &new, &reason);
            }
        } else if let Err(e) = put_first(state, key, &new.id) {
            tracing::warn!(conversation = %key.address(), "cannot put a message the agent handed back first in the queue: {}", e.message);
        }
        ids.push(message.id);
        runs.extend(message.runs);
    }
    if let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|_| !runs.is_empty()) {
        conversation.pending_shell.splice(0..0, runs);
        unsent::keep(inner, state, key);
    }
    ids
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
pub(super) fn remove(inner: &Arc<Inner>, caller: Option<&Caller>, input: ConversationQueueItemIn) -> Result<ConversationQueueRemoved, RpcError> {
    let (key, ..) = key_of(inner, &input.session, input.terminal.as_deref())?;
    let mut state = inner.state();
    let removed = state.sessions.queue_remove(&key.session, &key.agent, &input.id).map_err(store_error)?;
    if crate::share::is_editor_prompt(&input.id) {
        let by = crate::share::caller_decider(&state, caller);
        crate::share::editor_taken_out(&mut state, &input.id, by);
    }
    publish_changed(&mut state, &key);
    let view = view_of(&state, &key, agent_word(&state, &key), false)?;
    Ok(ConversationQueueRemoved { view, removed: message(removed) })
}

/// `conversation.queue_send`: writes the prompt now, whatever the turn does. An agent without a steer and a running turn
/// cannot take it: the prompt goes first in the queue instead. The queue then goes on after a Stop, as it does when the prompt begins a turn.
pub(super) fn send_now(inner: &Arc<Inner>, input: ConversationQueueItemIn) -> Result<ConversationView, RpcError> {
    let (key, ..) = key_of(inner, &input.session, input.terminal.as_deref())?;
    let stops_before = {
        let mut state = inner.state();
        if waits_for_turn_end(&state, &key) {
            put_first(&mut state, &key, &input.id)?;
            go_on_for_waiting(&mut state, &key);
            publish_changed(&mut state, &key);
            return view_of(&state, &key, agent_word(&state, &key), false);
        }
        stop_changes(&state, &key)
    };
    let prompt = {
        let mut state = inner.state();
        let prompt = state.sessions.queue_take(&key.session, &key.agent, &input.id).map_err(store_error)?;
        publish_changed(&mut state, &key);
        prompt
    };
    let outcome = write(inner, &key, &prompt);
    let reached_the_agent_or_not_sent = outcome.as_ref().err().is_none_or(|error| not_sent_item(error).is_some());
    let mut state = inner.state();
    if reached_the_agent_or_not_sent {
        if let Some(item) = item_of(&prompt, &outcome) {
            finish(&mut state, &key, &prompt.id, item);
        }
    } else if let Err(e) = state.sessions.queue_release(&prompt.id) {
        tracing::warn!(conversation = %key.address(), "cannot put a queued prompt back: {e}");
    }
    let waits_again = matches!(outcome, Ok(None));
    if waits_again && stop_changes(&state, &key) == stops_before {
        go_on_for_waiting(&mut state, &key);
    }
    publish_changed(&mut state, &key);
    drop(state);
    outcome?;
    if waits_again {
        // What it waited for can be over already, while the queue was still stopped.
        deliver_next(inner, &key);
    }
    let state = inner.state();
    view_of(&state, &key, agent_word(&state, &key), false)
}

/// Keeps that the person stopped the turn, so the queue waits also after a restart of the daemon or the agent, or that it goes on again.
pub(super) fn set_stopped(state: &mut crate::State, key: &ConvKey, stopped: bool) {
    state.conversations.answered_since_stop.remove(key);
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        conversation.stop_changes += 1;
    }
    if let Err(e) = state.sessions.queue_set_stopped(&key.session, &key.agent, stopped) {
        tracing::warn!(conversation = %key.address(), stopped, "cannot keep whether the queue is stopped: {e}");
    }
}

/// How often the queue of `key` was stopped or let go on. A change since a send began can be a Stop that came after it, which holds.
pub(super) fn stop_changes(state: &crate::State, key: &ConvKey) -> u64 {
    state.conversations.by_key.get(key).map_or(0, |c| c.stop_changes)
}

/// The queue goes on after a Stop for a prompt of the person that waits in it, as it does for one that begins a turn. Not while the stopped
/// turn still ends: that end does not start the next prompt, and a daemon that restarts before it must find the mark.
fn go_on_for_waiting(state: &mut crate::State, key: &ConvKey) {
    let stop_in_progress = state.conversations.by_key.get(key).is_some_and(|c| c.stopping.is_some() || c.stop_waits.is_some());
    if !stop_in_progress {
        set_stopped(state, key, false);
    }
}

/// As `go_on_for_waiting`, for a message with `text`. A late answer asks only for itself.
pub(super) fn go_on_for_message(state: &mut crate::State, key: &ConvKey, text: &str) {
    if !crate::late_answers::is_late_answer(text) {
        go_on_for_waiting(state, key);
    }
}

/// Whether the person stopped the queue. A mark that cannot be read counts as one: they may not want the prompts now.
pub(super) fn is_stopped(state: &crate::State, key: &ConvKey) -> bool {
    state.sessions.queue_stopped(&key.session, &key.agent).unwrap_or_else(|e| {
        tracing::warn!(conversation = %key.address(), "cannot read whether the queue is stopped: {e}");
        true
    })
}

/// Whether prompts wait that go out as soon as the agent can take one.
pub(super) fn goes_on(state: &crate::State, key: &ConvKey) -> bool {
    !is_stopped(state, key) && !waiting(state, key).is_empty()
}

/// Writes the first waiting prompt when the conversation is idle, its process runs and the person did not stop the queue. One
/// prompt goes per idle: the conversation counts as busy from the take until the write ends, so two calls at once cannot send two.
pub(super) fn deliver_next(inner: &Arc<Inner>, key: &ConvKey) {
    let prompt = {
        let mut state = inner.state();
        let ready = state.conversations.by_key.get(key).is_some_and(|c| c.status == ConversationStatus::Idle && c.process.is_some() && !c.replaying && !c.queue_writing);
        if !ready || owes_mode(&state, key) {
            return;
        }
        if is_stopped(&state, key) {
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
    if let Some(item) = item_of(prompt, &outcome) {
        finish(&mut state, key, &prompt.id, item);
    }
    // An Editor's message whose ticket the share took back is a card again, or dropped: it is no message the host failed to send.
    let taken_back = crate::share::is_editor_prompt(&prompt.id) && crate::share::editor_may_write(&state, &prompt.id).is_err();
    if let Err(error) = outcome
        && not_sent_item(&error).is_none()
        && !taken_back
    {
        park_as_not_sent(inner, &mut state, key, prompt, &error.message);
        if crate::share::is_editor_prompt(&prompt.id) {
            crate::share::editor_not_sent(&mut state, &prompt.id, &error.message);
        }
    }
    publish_changed(&mut state, key);
    drop(state);
    // A write that failed leaves the conversation idle with no turn to end, and a turn that ended during the write found
    // the conversation busy: either way nothing else would start the next prompt.
    deliver_next(inner, key);
}

/// Answers the id of the item the prompt became. None when a turn began meanwhile that cannot take it, so it waits in the queue again.
fn write(inner: &Arc<Inner>, key: &ConvKey, prompt: &QueuedPrompt) -> Result<Option<String>, RpcError> {
    let input = ConversationSendIn {
        session: key.session.clone(),
        terminal: Some(key.agent.clone()),
        agent: None,
        text: prompt.text.clone(),
        attachments: prompt.attachments.clone(),
        start: false,
        replaces: None,
    };
    super::send_item(inner, input, prompt.verbatim, super::Sender::Queue { prompt: &prompt.id }).map(|(_, became)| match became {
        super::Became::Item(id) => Some(id),
        super::Became::Queued(_) => None,
    })
}

/// The item that shows `prompt` after a write with `outcome`, none when it waits again. One that failed before it had an item goes by its own id (`park_as_not_sent`).
fn item_of(prompt: &QueuedPrompt, outcome: &Result<Option<String>, RpcError>) -> Option<String> {
    match outcome {
        Ok(item) => item.clone(),
        Err(error) => Some(not_sent_item(error).unwrap_or(&prompt.id).to_owned()),
    }
}

/// A failed write that began has a message in the conversation, which `deliver_message` gave back as not sent.
fn not_sent_item(error: &RpcError) -> Option<&str> {
    error.data.detail.as_ref()?.get("not_sent")?.as_str()
}

fn finish(state: &mut crate::State, key: &ConvKey, id: &str, item: String) {
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        conversation.left_queue_as.insert(id.to_owned(), item);
    }
    if let Err(e) = state.sessions.queue_mark_sent(id, stamp()) {
        tracing::warn!("cannot mark a queued prompt as sent: {e}");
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
    if prompt.verbatim {
        conversation.approved_items.insert(prompt.id.clone());
    }
    conversation.not_sent.push(item.clone());
    unsent::keep(inner, state, key);
    publish_item(state, key, &item);
}

/// Cleans the queue at the daemon's open. It drops the prompts a daemon wrote before it ended: the agent's host replays
/// what that daemon sent, so a second write would send them twice; one the host did not get shows as not sent through the
/// pending message's own check. It also purges the sent rows that are older than a retry can come.
pub(crate) fn clean_at_open(store: &mut sessions::SessionStore) {
    match store.queue_drop_written() {
        Ok(0) => {}
        Ok(dropped) => tracing::info!(prompts = dropped, "dropped queued prompts that a previous daemon had written"),
        Err(e) => tracing::error!(error = %e, "cannot drop queued prompts that a previous daemon had written"),
    }
    if let Err(e) = store.queue_purge_sent(stamp()) {
        tracing::error!(error = %e, "cannot purge the sent queued prompts");
    }
}

/// The queue goes with a conversation that `conversation.new` replaces: its prompts were written for the old one.
pub(super) fn forget_conversation(inner: &Arc<Inner>, key: &ConvKey) {
    if let Err(e) = inner.state().sessions.queue_forget(&key.session, Some(&key.agent)) {
        tracing::warn!(conversation = %key.address(), "cannot forget the queued prompts: {e}");
    }
}

/// The queue goes with the session's agents: they were recycled away.
pub(super) fn forget_session(state: &mut crate::State, session: &str) {
    if let Err(e) = state.sessions.queue_forget(session, None) {
        tracing::warn!(session, "cannot forget the queued prompts: {e}");
    }
}
