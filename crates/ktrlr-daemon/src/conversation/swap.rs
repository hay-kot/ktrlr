//! `session.switch`: an agent of a session becomes another agent, with its conversation. The daemon on the session's
//! machine reads the conversation from the old agent's own transcript file (codex's too, never its process), starts the
//! new agent in the same place (terminal or conversation view) and then ends the old one. The old transcript stays where
//! it is. The new agent is a new row, named for its driver, that takes the old row's place among the agents, and the old
//! row closes.
//!
//! How the conversation moves: `transcript` writes it as the new agent's own transcript under a new conversation id
//! and starts the new agent resumed on it. `handoff` starts the new agent on a new conversation whose first message
//! is a summary (`handoff`). An agent with no writer or no readable file (ACP) can only take a handoff.

use ktrlr_ops::agent::sessions::{SessionSwitchIn, SessionSwitched, SwitchHow, SwitchSummary};

use super::cut_switch::{self, Replaces, UnderWay};
use super::handoff;

use super::*;
use sessions::view::REPLACES_LABEL;

/// Switches agent `agent` of the session to the agent `input.to` names. The op names the agent (`agent_address`); with none, the session must have one that is not closed.
pub(crate) fn switch_agent(inner: &Arc<Inner>, input: SessionSwitchIn, agent: Option<&str>) -> Result<SessionSwitched, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let invalid = |message: String| RpcError::new(ErrorKind::Invalid, message);
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    let slot = slot(inner, &session, agent)?;
    let old_since = since(inner, &session.id, slot.agent_name());
    let Some(from) = slot.agent() else {
        return Err(invalid(format!("session {} runs {}, which has no conversation to read", session.id, slot.program())).hint(format!("Ktrlr has one for {VIEW_AGENTS}")));
    };
    let preserve_wrap = slot.identity.as_ref().and_then(|identity| identity.wrapper.as_deref());
    let (target, target_identity) = super::resolve_agent_with_wrapper(inner, &crate::lock(&inner.config).agents, input.to.trim(), preserve_wrap)?;
    let Some(to) = Agent::stored(target_identity.as_ref()) else {
        return Err(invalid(format!("{} is not an agent ktrlr knows", program(&target))).hint(format!("name one of {VIEW_AGENTS}")));
    };
    if from.as_str() == to.as_str() {
        return Err(invalid(format!("agent {} of session {} runs {} already", slot.agent_name(), session.id, from.as_str())));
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
    let view = slot.view();
    if !input.force {
        refuse_while_working(inner, &session, &slot, view)?;
    }

    let live = agent_sessions::live_terminals(inner, &session);
    let terminal = slot_terminal(&live, &slot.key).cloned();
    if let (AgentView::Terminal, Some(terminal), Some(held)) = (view, &terminal, slot.conversation())
        && let Some(later) = later_conversation(inner, &slot, from, terminal, held)
    {
        let agent = slot.agent_name();
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!("cannot tell which conversation agent {agent} of session {} runs: it holds {held}, and {} wrote {later} in the same folder after it", session.id, from.as_str()),
        )
        .hint(format!(
            "if {agent} runs {later}, run `KTRLR_SESSION={} ktrl conversation adopt {later} --terminal {}` on the session's machine; if it runs {held}, send it a message there. Then switch again",
            session.id, terminal.address
        )));
    }
    let id = slot.conversation().map(str::to_owned).or_else(|| guess_id(inner, &slot, from, terminal.as_ref()));
    let source = Slot {
        session: slot.session.clone(),
        agent: AgentRecord { conversation: id.clone(), ..slot.agent.clone() },
        key: slot.key.clone(),
        command: slot.command.clone(),
        identity: slot.identity.clone(),
    };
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

    let before = slot.agent.clone();
    let rows = agent_rows::rows(&inner.state(), &session.id);
    let name = agent_rows::free_name(&rows, &live, &terminal_name(target_identity.as_ref(), &target));
    let new_key = ConvKey::new(&session.id, &name);
    // The old agent as it is now: the summary can take a while.
    let (_under_way, replaces) = UnderWay::begin(inner, new_key.clone(), &before.name)?;
    // A chat's agent keeps the name it was asked for, which its workspace's command is rendered from.
    let command = if session.kind == Kind::Chat { input.to.trim().to_owned() } else { target.clone() };
    let next = AgentRecord {
        command,
        identity: target_identity.clone(),
        conversation: new_id.clone(),
        mode: None,
        model: None,
        effort: None,
        state: AgentState::Running,
        ..AgentRecord { name: name.clone(), created_at: before.created_at, active_at: replaces.new_active_at(), ..before.clone() }
    };
    agent_rows::put(inner, &session.id, &next)?;
    let new_since = since(inner, &session.id, &name);
    // Before the new agent runs: from then on a restart can leave it as the only one.
    let kept = handoff.as_ref().map(|handoff| cut_switch::keep_handoff(inner, &new_key, &before.name, &handoff.text));
    // The new agent runs before the old one ends: the watcher stops a session that has no live terminal, and an agent that does not
    // start leaves the old one as it was (t-rh1vifuu).
    let address = match start_new_agent(inner, &session.id, &name, new_since, view, to, &replaces) {
        Ok(address) => address,
        Err(e) => {
            kept.iter().for_each(|path| cut_switch::remove_handoff(path));
            take_back(inner, &session.id, &name, new_since);
            return Err(e);
        }
    };
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Replacing);
    }
    // Another call ended the old agent meanwhile, or switched it to another one: the agent it became here is not wanted, and an old one that
    // runs again is not this call's to end. An old agent that exited by itself is no reason to stop.
    if !inner.conversation_starts.end_agent_of(&slot.key, old_since) {
        kept.iter().for_each(|path| cut_switch::remove_handoff(path));
        // Nor is a new agent that something ended, such as a stop: the person may have opened it again.
        if inner.conversation_starts.end_agent_of(&new_key, new_since) {
            // It can have exited by itself, which closed its row.
            close(inner, ConversationCloseIn { session: session.id.clone(), terminal: Some(name.clone()), agent: None })
                .map(drop)
                .or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
        } else {
            agent_rows::close_stopped_new(inner, &session.id, &name)?;
        }
        return Err(crate::agent_launches::ended_meanwhile());
    }
    if let Err(e) = agent_rows::close_replaced(inner, &session.id, &before.name, &name) {
        // The old agent runs on, so no later daemon may decide between the two for this switch.
        switch_over(inner, &new_key, address.as_deref());
        kept.iter().for_each(|path| cut_switch::remove_handoff(path));
        return Err(e);
    }
    if let Err(e) = agent_rows::change(inner, &session.id, &name, |_| {}) {
        tracing::warn!(session = %session.id, agent = %name, "cannot keep when the agent was active: {}", e.message);
    }
    if end_old_agent(inner, &session, &slot) {
        switch_over(inner, &new_key, address.as_deref());
    }
    agent_sessions::after_close(inner, &session.id);
    let summary = handoff.as_ref().map(|h| h.by);
    if let Some(handoff) = handoff {
        let sent = match (view, address) {
            (AgentView::Conversation, _) => {
                send(inner, ConversationSendIn { session: session.id.clone(), terminal: Some(name.clone()), agent: None, text: handoff.text, attachments: Vec::new(), start: false, replaces: None })
                    .map(drop)
            }
            (AgentView::Terminal, Some(address)) => {
                cut_switch::send_summary_when_ready(inner, address, &session.id, &name, handoff.text, kept.iter().cloned().collect());
                Ok(())
            }
            (AgentView::Terminal, None) => Ok(()),
        };
        if view == AgentView::Conversation {
            kept.iter().for_each(|path| cut_switch::remove_handoff(path));
        }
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
    let settings = settings_of(&source.agent);
    let command = from.adapter().with_choice(&source.command, settings.model, settings.effort);
    let file = from.adapter().store(inner).and_then(|store| store.file(&session.path, id));
    let scratch = handoff::Scratch::new().map_err(|e| format!("cannot make a scratch folder: {e}"))?;
    let Some(line) = from.adapter().summary_line(&command, id, handoff::SUMMARY_PROMPT, file.as_deref(), scratch.path()) else { return Ok(None) };
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), &line);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&session.path);
    cmd.envs(super::agent_env(inner, session, Some(source.agent_name())));
    let said = handoff::run_bounded(&mut cmd, handoff::SUMMARY_TIMEOUT)?;
    handoff::clean_summary(&said).map(Some).ok_or_else(|| "it printed nothing".to_owned())
}

fn refuse_while_working(inner: &Arc<Inner>, session: &Session, slot: &Slot, view: AgentView) -> Result<(), RpcError> {
    let working = || RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, interrupt it, or pass force");
    let state = inner.state();
    match view {
        AgentView::Terminal if agent_terminal_working(&state, session, &slot.key) => Err(working()),
        AgentView::Terminal => Ok(()),
        AgentView::Conversation => match state.conversations.by_key.get(&slot.key) {
            Some(conversation) if conversation.turn_runs() => Err(working()),
            Some(conversation) => stop_hook_conflict(conversation, &session.id, "switching the agent", "switch after the hook answers, or pass force to end it"),
            None => Ok(()),
        },
    }
}

/// Starts the new agent `name` (agent `to`) in the view the old one is in. Its row is there already, with its new conversation, if it
/// has one. What runs of it is marked with `replaces` until `switch_over`. Answers the address of its terminal, when it runs in one.
fn start_new_agent(inner: &Arc<Inner>, session: &str, name: &str, since: Since, view: AgentView, to: Agent, replaces: &Replaces) -> Result<Option<String>, RpcError> {
    let record = resolve(&inner.state(), session)?;
    match view {
        AgentView::Conversation => {
            let fresh = slot(inner, &record, Some(name))?;
            entry(&mut inner.state(), &fresh.key, to).replaces = Some(replaces.clone());
            load(inner, &fresh, to)?;
            publish_changed(&mut inner.state(), &fresh.key);
            Ok(None)
        }
        AgentView::Terminal => {
            let row = agent_rows::row(&inner.state(), session, name)?;
            agent_sessions::start_agent_terminal(inner, &record, &row, since, None, None, &mut |_| {}, |spec| {
                spec.labels.insert(REPLACES_LABEL.to_owned(), replaces.label());
            })
            .map(Some)
        }
    }
}

/// The old agent ended, so the new one no longer takes over from it: a later daemon has nothing to decide.
fn switch_over(inner: &Arc<Inner>, new: &ConvKey, terminal: Option<&str>) {
    let link = {
        let mut state = inner.state();
        state.conversations.by_key.get_mut(new).and_then(|conversation| {
            conversation.replaces = None;
            conversation.process.as_ref().and_then(|process| process.host.clone())
        })
    };
    link.iter().for_each(host::Link::switch_over);
    if let Some(address) = terminal {
        crate::agent_launches::switch_over(inner, address);
    }
}

/// Removes the new agent `name` of a switch that could not start it. Not once the session was ended and started again, which brought the
/// agent back.
fn take_back(inner: &Arc<Inner>, session: &str, name: &str, since: Since) {
    let key = ConvKey::new(session, name);
    let starting = hold_start(inner, &key);
    if ended_since(inner, session, name, since) && agent_sessions::still_runs(inner, session, name) {
        return;
    }
    let mut state = inner.state();
    if let Err(e) = state.sessions.delete_agent(session, name) {
        tracing::warn!(session, agent = name, error = %e, "cannot take back the row of an agent whose switch failed");
    }
    stop_process(remove(&mut state, &key).and_then(|conversation| conversation.process));
    drop(starting);
    if let Ok(record) = resolve(&state, session) {
        publish(&mut state, &record, "session.updated");
    }
}

/// Ends the process and the terminal of the agent a switch replaced. Its row is closed. Answers whether core ended the terminal.
fn end_old_agent(inner: &Arc<Inner>, session: &Session, old: &Slot) -> bool {
    // The old agent's runtime goes whole: its models, commands and items belong to the old agent.
    let runtime = {
        let _starting = hold_closed(inner, &old.key);
        let mut state = inner.state();
        // A share of the old agent's conversation ends with it: the new agent's conversation is another one.
        crate::share::conversation_closed(&mut state, Some(&old.key));
        remove(&mut state, &old.key)
    };
    stop_process(runtime.and_then(|conversation| conversation.process));
    end_closed_terminals(inner, session, &old.key)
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
        assert_eq!(asked("codex", "codex --model m").as_deref(), Some("codex --model m exec --sandbox read-only fork id-1 --ephemeral --skip-git-repo-check 'say hi'"));
        for full in ["codex --dangerously-bypass-approvals-and-sandbox", "codex --yolo"] {
            assert_eq!(asked("codex", full).as_deref(), Some("codex exec --sandbox read-only fork id-1 --ephemeral --skip-git-repo-check 'say hi'"), "a bypass flag would win over exec's sandbox");
        }
        assert_eq!(asked("pi", "pi --session old --model m").as_deref(), Some("pi --model m --fork '/s/a b.jsonl' --session-dir /tmp/x --no-tools -p 'say hi'"));
        assert_eq!(agent("pi").adapter().summary_line("pi", "id-1", "say hi", None, scratch), None, "pi forks from the file, so without one the handoff takes a digest");
        for acp in ["gemini", "copilot", "opencode"] {
            assert_eq!(asked(acp, acp), None, "{acp} takes only a prompt over its protocol");
        }
        assert!(handoff::SUMMARY_PROMPT.chars().all(|c| c != '\''), "the prompt is one shell word without a quote to escape");
    }
}
