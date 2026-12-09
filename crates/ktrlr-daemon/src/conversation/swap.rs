//! `session.switch`: a session's main agent becomes another agent, with its conversation. The daemon on the session's
//! machine reads the conversation from the old agent's own transcript file (codex's too, never its process), writes
//! it as the new agent's transcript under a new conversation id, ends the old agent and starts the new one in the same
//! place (terminal or conversation view) on that id. The old transcript stays where it is.

use ktrlr_ops::agent::sessions::{SessionSwitchIn, SwitchHow};
use sessions::view::SessionView;

use super::*;

/// The props of a session that name its agent's own choices. They do not carry over: the other agent has its own
/// modes, models and efforts, and starts on its defaults.
const AGENT_CHOICE_PROPS: [&str; 4] = [MODE_PROP, MODEL_PROP, EFFORT_PROP, COMMAND_PROP];

pub(crate) fn switch_agent(inner: &Arc<Inner>, input: SessionSwitchIn) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let invalid = |message: String| RpcError::new(ErrorKind::Invalid, message);
    if input.how.unwrap_or(SwitchHow::Transcript) == SwitchHow::Handoff {
        return Err(invalid("handoff comes in a later version".to_owned()).hint("use how transcript, which works between claude, codex and pi"));
    }
    if session.kind == Kind::Chat {
        return Err(invalid(format!("session {} is a chat, which runs its workspace's agent command: switching its agent does not apply", session.id)));
    }
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    let command = agent_command(inner, &session)?;
    let slot = slot(inner, &session, None, command)?;
    let Some(from) = Agent::of(&slot.command) else {
        return Err(invalid(format!("session {} runs {}, which has no conversation to read", session.id, program(&slot.command))).hint(format!("Ktrlr has one for {VIEW_AGENTS}")));
    };
    let target = input.to.trim().to_owned();
    let Some(to) = Agent::named(&program(&target)) else {
        return Err(invalid(format!("{} is not an agent ktrlr knows", program(&target))).hint(format!("name one of {VIEW_AGENTS}")));
    };
    if from.as_str() == to.as_str() {
        return Err(invalid(format!("session {} runs {} already", session.id, from.as_str())));
    }
    if !from.adapter().reads_history() {
        return Err(invalid(format!("{} keeps its conversation in its own process, which a transcript switch cannot read yet", from.as_str())).hint("a later version adds it"));
    }
    if !to.adapter().writes_history() {
        return Err(invalid(format!("{} has no transcript writer yet", to.as_str())).hint("how transcript works between claude, codex and pi"));
    }
    let view = AgentView::of(&slot.session.props);
    if !input.force {
        refuse_while_working(inner, &session, &slot, view)?;
    }

    let live = agent_sessions::live_terminals(inner, &session);
    let terminal = slot_terminal(&live, &slot.key).cloned();
    let id = slot.session.agent_session_id.clone().or_else(|| guess_id(inner, &slot, from, terminal.as_ref()));
    let Some(id) = id else {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{} holds no conversation of session {} yet", from.as_str(), session.id)).hint("send it a message first"));
    };
    let source = Slot { session: Session { agent_session_id: Some(id), ..slot.session.clone() }, key: slot.key.clone(), command: slot.command.clone() };
    let mut history =
        from.adapter().read_file_history(inner, &source).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot read {}'s conversation of session {}: {e}", from.as_str(), session.id)))?;
    history.items.iter_mut().for_each(|item| adapter::set_tool_kind(from.adapter(), item));
    if history.items.is_empty() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{} holds no conversation of session {} yet", from.as_str(), session.id)).hint("send it a message first"));
    }
    let new_id = to
        .adapter()
        .write_history(inner, &history.items, Path::new(&session.path), from)
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot write {}'s conversation for session {}: {e}", to.as_str(), session.id)).hint("nothing changed"))?;

    // From here the old agent ends. A failure puts the record back, so the session still names the agent it had.
    let before = resolve(&inner.state(), &session.id)?;
    update_record(inner, &session.id, None, |s| {
        s.launch.agent = Some(target.clone());
        s.agent_session_id = Some(new_id.clone());
        AGENT_CHOICE_PROPS.iter().for_each(|prop| drop(s.props.remove(*prop)));
    })?;
    let started = stop_old_and_start_new(inner, &slot, view, terminal.as_ref(), to, &target);
    if let Err(e) = started {
        let restore = before.clone();
        let _ = update_record(inner, &session.id, None, move |s| {
            s.launch = restore.launch.clone();
            s.agent_session_id = restore.agent_session_id.clone();
            for prop in AGENT_CHOICE_PROPS {
                match restore.props.get(prop) {
                    Some(value) => drop(s.props.insert(prop.to_owned(), value.clone())),
                    None => drop(s.props.remove(prop)),
                }
            }
        });
        return Err(e);
    }
    let record = resolve(&inner.state(), &session.id)?;
    let terminals = agent_sessions::live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    Ok(publish(&mut state, &record, "session.updated"))
}

fn refuse_while_working(inner: &Arc<Inner>, session: &Session, slot: &Slot, view: AgentView) -> Result<(), RpcError> {
    let working = || RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, interrupt it, or pass force");
    let state = inner.state();
    match view {
        AgentView::Terminal if agent_terminal_working(&state, session, &slot.key) => Err(working()),
        AgentView::Terminal => Ok(()),
        AgentView::Conversation => match state.conversations.by_key.get(&slot.key) {
            Some(conversation) if in_turn(conversation.status) => Err(working()),
            Some(conversation) => stop_hook_conflict(conversation, &session.id, "switching the agent", "switch after the hook answers, or pass force to end it"),
            None => Ok(()),
        },
    }
}

/// Ends the old agent's process or terminal and starts the target `to`, which `target` is the command of, in the view
/// the session was in. The record already names the target and its new conversation.
fn stop_old_and_start_new(inner: &Arc<Inner>, slot: &Slot, view: AgentView, terminal: Option<&Terminal>, to: Agent, target: &str) -> Result<(), RpcError> {
    // The old agent's runtime goes whole: its models, commands and items belong to the old agent.
    let old = inner.state().conversations.by_key.remove(&slot.key);
    stop_process(old.and_then(|conversation| conversation.process));
    if let Some(terminal) = terminal
        && let Err(e) = inner.terminals.kill(&terminal.address)
        && e.kind() != ErrorKind::NotFound
    {
        tracing::warn!(terminal = %terminal.address, "cannot close the old agent's terminal: {}", e.message);
    }
    let record = resolve(&inner.state(), &slot.key.session)?;
    let fresh = Slot { session: as_slot(&record, &slot.key), key: slot.key.clone(), command: target.to_owned() };
    match view {
        AgentView::Conversation => {
            entry(&mut inner.state(), &fresh.key, to);
            load(inner, &fresh, to)?;
            publish_changed(&mut inner.state(), &fresh.key);
        }
        AgentView::Terminal => drop(to_terminal(inner, fresh, to, true)?),
    }
    Ok(())
}
