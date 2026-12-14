//! Chats: a session of kind `chat` is one agent terminal in an agent workspace
//! folder. There is no repository and no clone, so a create finishes before it
//! answers and needs no run. The workspace's command template decides the agent;
//! it is rendered here, on the machine that runs the chat.
//!
//! A chat is the agent: no shell stays behind it, so the agent's exit ends the
//! chat (`stop_ended` marks it stopped). Only `session.start` restarts one, so an
//! agent that crashes at once cannot loop.

use std::path::Path;
use std::sync::Arc;

use ::workspaces::template::{self, Template, Vars};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::sessions::SessionSpec;
use ktrlr_ops::agent::workspaces::WorkspaceId;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::Value;
use sessions::view::{Role, SessionView};
use sessions::{Identity, Kind, Launch, Session, State as SessionState};

use crate::agent_sessions::{self, AfterAgent, agent_terminal_argv, live_terminals, login_shell, publish, run_spec, update_record, wrong_state};
use crate::agent_workspaces::{self, ChatWorkspace};
use crate::errors::store_error;
use crate::{Inner, pins};

/// The session prop that says why a start did not resume the conversation.
pub(crate) const NOTE_PROP: &str = "ktrlr.note";

/// The key of a workspace on this machine. The hub rewrites every id to `local/workspace/<key>` before it forwards, so any other machine here is a misroute.
fn local_key(inner: &Inner, workspace: &str) -> Result<String, RpcError> {
    let id = WorkspaceId::parse(workspace)?;
    if !id.is_local() {
        return Err(
            RpcError::new(ErrorKind::Invalid, format!("this daemon runs chats of {LOCAL}/workspace/<key>, not {workspace:?}")).hint("the hub rewrites an id of another machine before it forwards it")
        );
    }
    Ok(agent_workspaces::canonical_key(inner, &id.key))
}

fn parse_command(command: &str, key: &str) -> Result<Template, RpcError> {
    template::parse(command).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("the command of workspace {} is not usable: {e}", WorkspaceId::new(LOCAL, key))))
}

fn render(template: &Template, dir: &Path, agent_session_id: &str, resume: bool, prompt: &str) -> String {
    let dir_text = dir.to_string_lossy();
    let mcp_config = dir.join(".mcp.json");
    template.render(&Vars { dir: &dir_text, mcp_config: &mcp_config.to_string_lossy(), session_id: agent_session_id, resume, prompt })
}

/// The workspace command a chat runs, unrendered.
pub(crate) fn command(inner: &Arc<Inner>, session: &Session) -> Result<String, RpcError> {
    let key = session.workspace.clone().ok_or_else(|| RpcError::new(ErrorKind::Conflict, format!("chat {} has no workspace", session.id)))?;
    Ok(agent_workspaces::chat_workspace(inner, &key, false)?.command)
}

/// A chat's command rendered for conversation `id`, with no prompt. The bool says whether the line names the conversation already;
/// a workspace command without `{{ .SessionID }}` leaves that to the caller.
pub(crate) fn agent_line(inner: &Arc<Inner>, session: &Session, id: &str, resume: bool) -> Result<(String, bool), RpcError> {
    let key = session.workspace.clone().ok_or_else(|| RpcError::new(ErrorKind::Conflict, format!("chat {} has no workspace", session.id)))?;
    let ChatWorkspace { dir, command } = agent_workspaces::chat_workspace(inner, &key, false)?;
    let template = parse_command(&command, &key)?;
    Ok((render(&template, &dir, id, resume, ""), template.supports_resume()))
}

/// Checks what a create can check without writing anything: the workspace exists and has a usable command, and the name is free.
pub(crate) fn check(inner: &Arc<Inner>, spec: &SessionSpec) -> Result<(), RpcError> {
    let key = local_key(inner, spec.workspace.as_deref().unwrap_or_default())?;
    let target = agent_workspaces::chat_workspace(inner, &key, false)?;
    parse_command(&target.command, &key)?;
    inner.state().sessions.claim_name(&spec.name, None).map_err(store_error)?;
    Ok(())
}

/// Starts a chat and answers it active, with its terminal. Nothing is saved when the workspace or the terminal fails.
pub(crate) fn create(inner: &Arc<Inner>, spec: &SessionSpec) -> Result<SessionView, RpcError> {
    let key = local_key(inner, spec.workspace.as_deref().unwrap_or_default())?;
    let ChatWorkspace { dir, command } = agent_workspaces::chat_workspace(inner, &key, true)?;
    let template = parse_command(&command, &key)?;
    let identity = crate::conversation::identity_of(&command);
    let identity = identity.as_ref();
    let agent_session_id = (!crate::conversation::agent_picks_its_id(identity)).then(sessions::new_uuid);
    let line = render(&template, &dir, agent_session_id.as_deref().unwrap_or_default(), false, spec.prompt.as_deref().unwrap_or_default());

    let session = {
        let mut state = inner.state();
        let name = state.sessions.claim_name(&spec.name, None).map_err(store_error)?;
        let mut session = sessions::new_session(sessions::new_id(), name, dir.to_string_lossy().into_owned(), String::new(), false, spec.props.clone().unwrap_or_default(), Timestamp::now());
        session.tags = sessions::tags::check(&spec.tags).map_err(store_error)?;
        session.source_item = crate::session_runs::stored_source_item(spec.source_item.as_deref());
        session.kind = Kind::Chat;
        session.workspace = Some(key.clone());
        session.agent_session_id = agent_session_id;
        session.launch = Launch { agent: None, identity: None, terminals: Vec::new(), commands: Default::default(), branch: None };
        state.sessions.save(&session).map_err(store_error)?;
        session
    };

    let token = match agent_sessions::issue_token(inner, &session.id) {
        Ok(token) => token,
        Err(e) => {
            let _ = inner.state().sessions.delete(&session.id);
            return Err(e);
        }
    };
    crate::agent_trust::trust_for_claude(inner, identity, &dir);
    let in_view = crate::conversation::opens_in_conversation(inner, identity);
    if in_view {
        if let Err(e) = crate::conversation::place_new(inner, &session.id, None, "", None) {
            let _ = inner.state().sessions.delete(&session.id);
            return Err(e);
        }
    } else {
        let argv = agent_terminal_argv(inner, &login_shell(), &crate::conversation::terminal_launch(inner, identity, &line), None, AfterAgent::Close);
        let mut terminal = run_spec(inner, &session, Some(&token), &crate::conversation::terminal_name(identity, &command), Role::Agent, argv);
        terminal.labels.extend(crate::conversation::identity_labels(identity));
        if let Err(e) = inner.terminals.run(&terminal) {
            let _ = inner.state().sessions.delete(&session.id);
            return Err(e);
        }
    }
    let session = inner.state().sessions.get(&session.id).map_err(store_error)?;
    let terminals = live_terminals(inner, &session);
    let view = {
        let mut state = inner.state();
        state.live.terminals.insert(session.id.clone(), terminals);
        publish(&mut state, &session, "session.created")
    };
    agent_workspaces::chats_changed(inner, &key);
    if in_view {
        // As for a checkout's session: the chat exists and its agent is placed, so a start that fails shows in the
        // conversation view, where the person can retry, and does not fail the create.
        if let Err(e) = crate::conversation::start_new(inner, &session.id, None, spec.prompt.as_deref()) {
            tracing::warn!(session = %session.id, "the chat's conversation did not start: {}", e.message);
        }
    }
    Ok(view)
}

/// Starts a stopped chat again. The workspace's files are regenerated and its command rendered from the current manifest, so a change to the workspace reaches the chat.
/// Any problem with the workspace fails the call before the record changes.
pub(crate) fn start(inner: &Arc<Inner>, session: &Session) -> Result<SessionView, RpcError> {
    if session.state != SessionState::Stopped {
        return Err(wrong_state(session));
    }
    let key = session.workspace.clone().ok_or_else(|| RpcError::new(ErrorKind::Conflict, format!("chat {} has no workspace", session.id)))?;
    let ChatWorkspace { dir, command } = agent_workspaces::chat_workspace(inner, &key, true)?;
    let template = parse_command(&command, &key)?;

    // A chat in the conversation view resumes through its agent's adapter, whatever the workspace's terminal line can do.
    let in_view = AgentView::of(&session.props) == AgentView::Conversation;
    let can_resume = in_view || template.supports_resume();
    let codex_home = crate::conversation::codex_home(inner);
    let identity = crate::conversation::identity_of(&command);
    let identity = identity.as_ref();
    let previous = session.agent_session_id.clone().filter(|id| can_resume && has_conversation(identity, id, inner.options.claude_config_dir.as_deref(), codex_home.as_deref()));
    let fresh = || (!crate::conversation::agent_picks_its_id(identity)).then(sessions::new_uuid);
    let (agent_session_id, note) = match previous {
        Some(id) => (Some(id), None),
        None if can_resume => (fresh(), Some("started a new conversation: the agent has none to resume")),
        None => (fresh(), Some("started a new conversation: the workspace's command cannot resume")),
    };
    let line = render(&template, &dir, agent_session_id.as_deref().unwrap_or_default(), note.is_none(), "");

    let folder = dir.to_string_lossy().into_owned();
    let active = {
        let agent_session_id = agent_session_id.clone();
        update_record(inner, &session.id, None, move |s| {
            s.state = SessionState::Active;
            s.path = folder;
            s.agent_session_id = agent_session_id;
            match note {
                Some(note) => drop(s.props.insert(NOTE_PROP.to_owned(), Value::String(note.to_owned()))),
                None => drop(s.props.remove(NOTE_PROP)),
            }
        })?
    };
    // Every other state change logs through `mark`; without this line a chat that came back showed no cause.
    tracing::info!(session = %session.id, kind = session.kind.as_str(), from = session.state.as_str(), to = "active", "session state changed");

    let token = match agent_sessions::issue_token(inner, &active.session.id) {
        Ok(token) => token,
        Err(e) => {
            agent_sessions::mark(inner, &active.session, SessionState::Stopped);
            return Err(e);
        }
    };
    crate::agent_trust::trust_for_claude(inner, identity, &dir);
    // A chat in the conversation view resumes as the daemon's own process, not in a terminal.
    if !in_view {
        let argv = agent_terminal_argv(inner, &login_shell(), &crate::conversation::terminal_launch(inner, identity, &line), None, AfterAgent::Close);
        let mut terminal = run_spec(inner, &active.session, Some(&token), &crate::conversation::terminal_name(identity, &command), Role::Agent, argv);
        terminal.labels.extend(crate::conversation::identity_labels(identity));
        if let Err(e) = inner.terminals.run(&terminal) {
            agent_sessions::mark(inner, &active.session, SessionState::Stopped);
            return Err(e);
        }
    }
    let terminals = live_terminals(inner, &active.session);
    let view = {
        let mut state = inner.state();
        state.live.terminals.insert(active.session.id.clone(), terminals);
        publish(&mut state, &active.session, "session.updated")
    };
    crate::conversation::resume(inner, &active.session);
    Ok(view)
}

/// The line that runs a running chat's agent again in its terminal after herdr-core lost it (`session.revive`), and the
/// conversation it runs: the chat's own when the workspace's command can resume it and the agent has it, else a new
/// one, as `start` decides.
pub(crate) fn revive_line(inner: &Arc<Inner>, session: &Session) -> Result<(String, Option<String>), RpcError> {
    let key = session.workspace.clone().ok_or_else(|| RpcError::new(ErrorKind::Conflict, format!("chat {} has no workspace", session.id)))?;
    let ChatWorkspace { dir, command } = agent_workspaces::chat_workspace(inner, &key, true)?;
    let template = parse_command(&command, &key)?;
    let codex_home = crate::conversation::codex_home(inner);
    let identity = crate::conversation::identity_of(&command);
    let previous =
        session.agent_session_id.clone().filter(|id| template.supports_resume() && has_conversation(identity.as_ref(), id, inner.options.claude_config_dir.as_deref(), codex_home.as_deref()));
    let resume = previous.is_some();
    let id = previous.or_else(|| (!crate::conversation::agent_picks_its_id(identity.as_ref())).then(sessions::new_uuid));
    Ok((render(&template, &dir, id.as_deref().unwrap_or_default(), resume, ""), id))
}

/// Ends a chat's terminals and forgets its record. The workspace folder is never touched.
pub(crate) fn delete(inner: &Arc<Inner>, session: &Session) -> Result<(), RpcError> {
    agent_sessions::kill_terminals(inner, session)?;
    {
        let mut state = inner.state();
        state.sessions.delete(&session.id).map_err(store_error)?;
        state.live.terminals.remove(&session.id);
        state.live.published.remove(&session.id);
        pins::forget_session(&mut state, sessions::LOCAL_MACHINE, &session.id);
        crate::reviews::forget_session(&mut state, &session.id);
        state.hub.publish(Topic::Sessions, "session.deleted", serde_json::json!({ "id": session.id }));
    }
    if let Some(key) = &session.workspace {
        agent_workspaces::chats_changed(inner, key);
    }
    Ok(())
}

/// Whether the agent holds a conversation under `id`. True when it cannot tell: a wrong "absent" abandons a real conversation without a word, while a wrong "present" only brings back the resume error the agent would show anyway.
/// Only claude has a probe. It writes `<config>/projects/<project>/<id>.jsonl` on the first message, never at launch.
fn has_conversation(identity: Option<&Identity>, id: &str, claude_config_dir: Option<&Path>, codex_home: Option<&Path>) -> bool {
    use crate::conversation::store::TranscriptStore;
    match identity.map_or("", |identity| identity.driver.as_str()) {
        "claude" => claude_config_dir.map(Path::to_path_buf).or_else(crate::conversation::claude::config_dir_from_env).is_none_or(|dir| crate::conversation::claude::Store(dir).has(None, id)),
        // A chat mints its id before codex starts, and codex picks its own: the id is codex's only once it holds the thread.
        "codex" => codex_home.is_none_or(|home| crate::conversation::codex::Store(home.to_path_buf()).has(None, id)),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_behind_an_env_prefix_is_still_probed_for_its_conversation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("projects/-work-a")).unwrap();
        assert!(!has_conversation(crate::conversation::identity_of("FOO=1 /usr/local/bin/Claude --x").as_ref(), "missing", Some(dir.path()), None));
    }

    #[test]
    fn claude_has_a_conversation_when_a_project_holds_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let id = "11111111-2222-4333-8444-555555555555";
        assert!(has_conversation(crate::conversation::identity_of("claude").as_ref(), id, Some(dir.path()), None), "no projects folder: cannot tell, so resume");
        std::fs::create_dir_all(dir.path().join("projects/-work-a")).unwrap();
        assert!(!has_conversation(crate::conversation::identity_of("claude").as_ref(), id, Some(dir.path()), None), "a readable projects folder without the file");
        std::fs::write(dir.path().join("projects/-work-a").join(format!("{id}.jsonl")), "{}").unwrap();
        assert!(has_conversation(crate::conversation::identity_of("claude").as_ref(), id, Some(dir.path()), None));
        assert!(!has_conversation(crate::conversation::identity_of("claude").as_ref(), "other", Some(dir.path()), None));
    }

    #[test]
    fn an_agent_with_no_probe_is_taken_to_have_a_conversation() {
        assert!(has_conversation(crate::conversation::identity_of("aider --x").as_ref(), "id", None, None));
        assert!(has_conversation(crate::conversation::identity_of("codex --x").as_ref(), "id", None, None), "no codex home: cannot tell, so resume");
    }

    #[test]
    fn codex_has_a_conversation_only_once_it_holds_the_thread() {
        let home = tempfile::tempdir().unwrap();
        assert!(!has_conversation(crate::conversation::identity_of("codex --x").as_ref(), "th-1", None, Some(home.path())), "the id the chat minted is not codex's");
        let day = home.path().join("sessions/2026/12/08");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-12-08T00-00-00-th-1.jsonl"), "{}\n").unwrap();
        assert!(has_conversation(crate::conversation::identity_of("codex --x").as_ref(), "th-1", None, Some(home.path())));
    }
}
