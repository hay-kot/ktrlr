//! `session.switch`: a session's main agent becomes another agent, with its conversation. The daemon on the session's
//! machine reads the conversation from the old agent's own transcript file (codex's too, never its process), ends the
//! old agent and starts the new one in the same place (terminal or conversation view). The old transcript stays where
//! it is.
//!
//! How the conversation moves: `transcript` writes it as the new agent's own transcript under a new conversation id
//! and starts the new agent resumed on it. `handoff` starts the new agent on a new conversation whose first message
//! is a summary (`handoff`). An agent with no writer or no readable file (ACP) can only take a handoff.

use ktrlr_ops::agent::sessions::{SessionSwitchIn, SessionSwitched, SwitchHow, SwitchSummary};

use super::handoff;

use super::*;

/// The props of a session that name its agent's own choices. They do not carry over: the other agent has its own
/// modes, models and efforts, and starts on its defaults.
pub(super) const AGENT_CHOICE_PROPS: [&str; 7] = [MODE_PROP, MODEL_PROP, EFFORT_PROP, RUNS_PROPS[0], RUNS_PROPS[1], RUNS_PROPS[2], RUNS_PROPS[3]];

pub(crate) fn switch_agent(inner: &Arc<Inner>, input: SessionSwitchIn) -> Result<SessionSwitched, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let invalid = |message: String| RpcError::new(ErrorKind::Invalid, message);
    if session.kind == Kind::Chat {
        return Err(invalid(format!("session {} is a chat, which runs its workspace's agent command: switching its agent does not apply", session.id)));
    }
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    let command = agent_command(inner, &session)?;
    let slot = slot(inner, &session, None, command)?;
    let Some(from) = slot.agent() else {
        return Err(invalid(format!("session {} runs {}, which has no conversation to read", session.id, slot.program())).hint(format!("Ktrlr has one for {VIEW_AGENTS}")));
    };
    let preserve_wrap = slot.identity.as_ref().and_then(|identity| identity.wrapper.as_deref());
    let (target, target_identity) = super::resolve_agent_with_wrapper(inner, &crate::lock(&inner.config).agents, input.to.trim(), preserve_wrap)?;
    let Some(to) = Agent::stored(target_identity.as_ref()) else {
        return Err(invalid(format!("{} is not an agent ktrlr knows", program(&target))).hint(format!("name one of {VIEW_AGENTS}")));
    };
    if from.as_str() == to.as_str() {
        return Err(invalid(format!("session {} runs {} already", session.id, from.as_str())));
    }
    let mut how = input.how.unwrap_or_else(|| default_how(from, to));
    if how == SwitchHow::Transcript {
        if !from.adapter().reads_history() {
            return Err(invalid(format!("{} keeps its conversation in its own process, which a transcript switch cannot read", from.as_str())).hint("how handoff sends the new agent a summary"));
        }
        if !to.adapter().writes_history() {
            return Err(invalid(format!("{} has no transcript writer", to.as_str())).hint("how handoff sends the new agent a summary"));
        }
    }
    let view = AgentView::of(&slot.session.props);
    if !input.force {
        refuse_while_working(inner, &session, &slot, view)?;
    }

    let live = agent_sessions::live_terminals(inner, &session);
    let terminal = slot_terminal(&live, &slot.key).cloned();
    let id = slot.session.agent_session_id.clone().or_else(|| guess_id(inner, &slot, from, terminal.as_ref()));
    let source = Slot { session: Session { agent_session_id: id.clone(), ..slot.session.clone() }, key: slot.key.clone(), command: slot.command.clone(), identity: slot.identity.clone() };
    let history = read_source(inner, &session, &source, from, id.as_deref())?;

    let mut notes: Vec<String> = Vec::new();
    let mut new_id = None;
    if how == SwitchHow::Transcript {
        match to.adapter().write_history(inner, &history.items, Path::new(&session.path), from) {
            Ok(written) => new_id = Some(written),
            Err(e) => {
                notes.push(format!("cannot write {}'s transcript, so the conversation went as a handoff: {e}", to.as_str()));
                how = SwitchHow::Handoff;
            }
        }
    }
    let handoff = (how == SwitchHow::Handoff).then(|| build_handoff(inner, &session, &source, from, id.as_deref(), &history, &mut notes));

    // From here the old agent ends. A failure puts the record back, so the session still names the agent it had.
    let before = resolve(&inner.state(), &session.id)?;
    update_record(inner, &session.id, None, |s| {
        s.launch.agent = Some(target.clone());
        s.launch.identity = target_identity.clone();
        s.agent_session_id = new_id.clone();
        AGENT_CHOICE_PROPS.iter().for_each(|prop| drop(s.props.remove(*prop)));
    })?;
    let started = stop_old_and_start_new(inner, &slot, view, terminal.as_ref(), to, &target);
    let address = match started {
        Ok(address) => address,
        Err(e) => {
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
    };
    let summary = handoff.as_ref().map(|h| h.by);
    if let Some(handoff) = handoff {
        let sent = match (view, address) {
            (AgentView::Conversation, _) => {
                send(inner, ConversationSendIn { session: session.id.clone(), terminal: None, agent: None, text: handoff.text, attachments: Vec::new(), start: false }).map(drop)
            }
            (AgentView::Terminal, Some(address)) => {
                send_when_ready(inner, address, handoff.text);
                Ok(())
            }
            (AgentView::Terminal, None) => Ok(()),
        };
        if let Err(e) = sent {
            notes.push(format!("{} did not take the handoff message: {}", to.as_str(), e.message));
        }
    }
    let record = resolve(&inner.state(), &session.id)?;
    let terminals = agent_sessions::live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    let session = publish(&mut state, &record, "session.updated");
    Ok(SessionSwitched { session, how, summary, fallback: (!notes.is_empty()).then(|| notes.join("; ")) })
}

/// How `session.switch` would move a session that runs `from_command` to `to_command` by default. None when it could
/// not: the target is the session's own agent, or either has no conversation view.
pub(crate) fn offered_how(from: Option<&Identity>, to: Option<&Identity>) -> Option<SwitchHow> {
    let from = Agent::stored(from)?;
    let to = Agent::stored(to)?;
    (from.as_str() != to.as_str()).then(|| default_how(from, to))
}

/// How a switch moves the conversation when the caller does not say: through a transcript file when both agents
/// keep one, otherwise as a handoff.
fn default_how(from: Agent, to: Agent) -> SwitchHow {
    if from.adapter().reads_history() && to.adapter().writes_history() { SwitchHow::Transcript } else { SwitchHow::Handoff }
}

/// The old agent's conversation: its items, and where its transcript file is when it has one.
struct SourceHistory {
    items: Vec<Item>,
    transcript: Option<PathBuf>,
}

fn read_source(inner: &Arc<Inner>, session: &Session, source: &Slot, from: Agent, id: Option<&str>) -> Result<SourceHistory, RpcError> {
    let empty = |hint: &str| RpcError::new(ErrorKind::Conflict, format!("{} holds no conversation of session {} that ktrlr can read yet", from.as_str(), session.id)).hint(hint.to_owned());
    if !from.adapter().reads_history() {
        // An ACP agent keeps its conversation in its own process. The conversation view holds what it replayed.
        let items = inner.state().conversations.by_key.get(&source.key).map(|c| c.transcript.items.clone()).unwrap_or_default();
        if items.is_empty() {
            return Err(empty("open the session's conversation view and let its history load, or send the agent a message first"));
        }
        return Ok(SourceHistory { items, transcript: None });
    }
    let Some(id) = id else { return Err(empty("send it a message first")) };
    let mut history =
        from.adapter().read_file_history(inner, source).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot read {}'s conversation of session {}: {e}", from.as_str(), session.id)))?;
    history.items.iter_mut().for_each(|item| adapter::set_tool_kind(from.adapter(), item));
    if history.items.is_empty() {
        return Err(empty("send it a message first"));
    }
    let transcript = from.adapter().store(inner).and_then(|store| store.file(&session.path, id));
    Ok(SourceHistory { items: history.items, transcript })
}

/// The first message of the new agent.
struct Handoff {
    text: String,
    by: SwitchSummary,
}

/// The handoff message: the old agent's own summary when it can write one, else a digest. Why the digest went in
/// place of a summary the agent could have written goes to `notes`.
fn build_handoff(inner: &Arc<Inner>, session: &Session, source: &Slot, from: Agent, id: Option<&str>, history: &SourceHistory, notes: &mut Vec<String>) -> Handoff {
    let (body, by) = match summary_from_agent(inner, session, source, from, id) {
        Ok(Some(text)) => (text, SwitchSummary::Agent),
        Ok(None) => (digest_of(history, session), SwitchSummary::Digest),
        Err(e) => {
            tracing::warn!(session = %session.id, agent = from.as_str(), "the old agent's summary failed, so the handoff holds a digest: {e}");
            notes.push(format!("{} could not write a summary ({e}), so the handoff holds a digest", from.as_str()));
            (digest_of(history, session), SwitchSummary::Digest)
        }
    };
    Handoff { text: handoff::message(from.as_str(), history.transcript.as_deref(), by, &body), by }
}

fn digest_of(history: &SourceHistory, session: &Session) -> String {
    let digest = handoff::digest(&history.items, &session.path, handoff::DIGEST_LIMIT);
    if digest.is_empty() { "The conversation holds no messages yet.".to_owned() } else { digest }
}

/// What the old agent says when asked once for a summary of conversation `id`. None for an agent that has no such
/// run (ACP) or a conversation with no id. The run leaves the conversation's transcript as it is and has no tools.
fn summary_from_agent(inner: &Arc<Inner>, session: &Session, source: &Slot, from: Agent, id: Option<&str>) -> Result<Option<String>, String> {
    let Some(id) = id else { return Ok(None) };
    if source.identity.as_ref().is_some_and(|identity| identity.wrapper.is_some()) {
        return Ok(None);
    }
    let settings = settings_of(&source.session);
    let command = from.adapter().with_choice(&source.command, settings.model, settings.effort);
    let file = from.adapter().store(inner).and_then(|store| store.file(&session.path, id));
    let scratch = handoff::Scratch::new().map_err(|e| format!("cannot make a scratch folder: {e}"))?;
    let Some(line) = from.adapter().summary_line(&command, id, handoff::SUMMARY_PROMPT, file.as_deref(), scratch.path()) else { return Ok(None) };
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), &line);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&session.path);
    cmd.envs(super::agent_env(inner, session, Some(&source.agent_name())));
    let kept = file.as_deref().map(handoff::KeptLength::of);
    let said = handoff::run_bounded(&mut cmd, handoff::SUMMARY_TIMEOUT);
    if let Some(kept) = kept {
        kept.restore();
    }
    handoff::clean_summary(&said?).map(Some).ok_or_else(|| "it printed nothing".to_owned())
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
/// the session was in. The record already names the target and its new conversation, if it has one. Answers the
/// address of the new agent's terminal, when it runs in one.
fn stop_old_and_start_new(inner: &Arc<Inner>, slot: &Slot, view: AgentView, terminal: Option<&Terminal>, to: Agent, target: &str) -> Result<Option<String>, RpcError> {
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
    let fresh = Slot { session: as_slot(&record, &slot.key), key: slot.key.clone(), command: target.to_owned(), identity: Some(Identity::of(to.as_str())) };
    match view {
        AgentView::Conversation => {
            entry(&mut inner.state(), &fresh.key, to);
            load(inner, &fresh, to)?;
            publish_changed(&mut inner.state(), &fresh.key);
            Ok(None)
        }
        AgentView::Terminal => to_terminal(inner, fresh, to, true).map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str) -> Agent {
        Agent::named(name).unwrap_or_else(|| panic!("{name} is an agent"))
    }

    #[test]
    fn the_default_how_is_transcript_between_file_agents_and_handoff_when_an_acp_agent_is_on_either_end() {
        for (from, to, how) in [
            ("claude", "pi", SwitchHow::Transcript),
            ("pi", "codex", SwitchHow::Transcript),
            ("codex", "claude", SwitchHow::Transcript),
            ("claude", "gemini", SwitchHow::Handoff),
            ("opencode", "claude", SwitchHow::Handoff),
            ("gemini", "copilot", SwitchHow::Handoff),
        ] {
            assert_eq!(default_how(agent(from), agent(to)), how, "{from} to {to}");
        }
    }

    #[test]
    fn a_switch_is_offered_to_every_other_agent_with_a_conversation_view_and_the_default_how() {
        assert_eq!(offered_how(identity_of("claude --model opus").as_ref(), identity_of("pi").as_ref()), Some(SwitchHow::Transcript));
        assert_eq!(offered_how(identity_of("").as_ref(), identity_of("codex").as_ref()), Some(SwitchHow::Transcript), "a launch that names no agent runs claude");
        assert_eq!(offered_how(identity_of("codex").as_ref(), identity_of("gemini").as_ref()), Some(SwitchHow::Handoff));
        assert_eq!(offered_how(identity_of("opencode").as_ref(), identity_of("claude").as_ref()), Some(SwitchHow::Handoff));
        assert_eq!(offered_how(identity_of("claude").as_ref(), identity_of("claude --model opus").as_ref()), None, "the session's own agent");
        assert_eq!(offered_how(identity_of("claude").as_ref(), identity_of("agent").as_ref()), None, "an agent with no conversation view");
        assert_eq!(offered_how(identity_of("aider").as_ref(), identity_of("claude").as_ref()), None, "a session whose agent has no conversation to read");
    }

    #[test]
    fn the_file_agents_write_a_one_shot_summary_run_that_leaves_their_transcript_alone_and_acp_agents_have_none() {
        let (file, scratch) = (std::path::Path::new("/s/a b.jsonl"), std::path::Path::new("/tmp/x"));
        let asked = |name: &str, line: &str| agent(name).adapter().summary_line(line, "id-1", "say hi", Some(file), scratch);
        assert_eq!(asked("claude", "claude --model m --continue").as_deref(), Some("claude --model m --resume id-1 --fork-session --no-session-persistence -p 'say hi' --tools ''"));
        assert_eq!(asked("codex", "codex --model m").as_deref(), Some("codex --model m exec resume id-1 --skip-git-repo-check -c 'sandbox_mode=\"read-only\"' 'say hi'"));
        assert_eq!(asked("pi", "pi --session old --model m").as_deref(), Some("pi --model m --fork '/s/a b.jsonl' --session-dir /tmp/x --no-tools -p 'say hi'"));
        assert_eq!(agent("pi").adapter().summary_line("pi", "id-1", "say hi", None, scratch), None, "pi forks from the file, so without one the handoff takes a digest");
        for acp in ["gemini", "copilot", "opencode"] {
            assert_eq!(asked(acp, acp), None, "{acp} takes only a prompt over its protocol");
        }
        assert!(handoff::SUMMARY_PROMPT.chars().all(|c| c != '\''), "the prompt is one shell word without a quote to escape");
    }
}
