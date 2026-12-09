//! Chats: a session of kind `chat` is one agent terminal in an agent workspace
//! folder. There is no repository and no clone, so a create finishes before it
//! answers and needs no run. The workspace's command template decides the agent;
//! it is rendered here, on the machine that runs the chat.
//!
//! A chat is the agent: no shell stays behind it, so the agent's exit ends the
//! chat (`stop_ended` marks it stopped). Only `session.start` restarts one, so an
//! agent that crashes at once cannot loop.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::workspaces::template::{self, Template, Vars};
use ktrlr_ops::agent::sessions::SessionSpec;
use ktrlr_ops::agent::workspaces::WorkspaceId;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use ktrlr_kernel::Timestamp;
use serde_json::Value;
use sessions::view::{Role, SessionView};
use sessions::{Kind, Launch, Session, State as SessionState};

use crate::{Inner, pins};
use crate::errors::session_error;
use crate::agent_sessions::{self, agent_name, command_argv, live_terminals, login_shell, publish, run_spec, update_record, wrong_state};
use crate::agent_workspaces::{self, ChatWorkspace};

/// The session prop that says why a start did not resume the conversation.
pub(crate) const NOTE_PROP: &str = "ktrlr.note";

/// The key of a workspace on this machine. The hub rewrites every id to `local/workspace/<key>` before it forwards, so any other machine here is a misroute.
fn local_key(inner: &Inner, workspace: &str) -> Result<String, RpcError> {
    let id = WorkspaceId::parse(workspace)?;
    if !id.is_local() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon runs chats of {LOCAL}/workspace/<key>, not {workspace:?}")).hint("the hub rewrites an id of another machine before it forwards it"));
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
    inner.state().sessions.claim_name(&spec.name, None).map_err(session_error)?;
    Ok(())
}

/// Starts a chat and answers it active, with its terminal. Nothing is saved when the workspace or the terminal fails.
pub(crate) fn create(inner: &Arc<Inner>, spec: &SessionSpec) -> Result<SessionView, RpcError> {
    let key = local_key(inner, spec.workspace.as_deref().unwrap_or_default())?;
    let ChatWorkspace { dir, command } = agent_workspaces::chat_workspace(inner, &key, true)?;
    let template = parse_command(&command, &key)?;
    let agent_session_id = sessions::new_uuid();
    let line = render(&template, &dir, &agent_session_id, false, spec.prompt.as_deref().unwrap_or_default());

    let session = {
        let mut state = inner.state();
        let name = state.sessions.claim_name(&spec.name, None).map_err(session_error)?;
        let mut session = sessions::new_session(sessions::new_id(), name, dir.to_string_lossy().into_owned(), String::new(), false, spec.props.clone().unwrap_or_default(), Timestamp::now());
        session.tags = sessions::tags::check(&spec.tags).map_err(session_error)?;
        session.source_item = crate::session_runs::stored_source_item(spec.source_item.as_deref());
        session.kind = Kind::Chat;
        session.workspace = Some(key.clone());
        session.agent_session_id = Some(agent_session_id);
        session.launch = Launch { agent: None, terminals: Vec::new(), commands: Default::default(), branch: None };
        state.sessions.save(&session).map_err(session_error)?;
        session
    };

    let token = match agent_sessions::issue_token(inner, &session.id) {
        Ok(token) => token,
        Err(e) => {
            let _ = inner.state().sessions.delete(&session.id);
            return Err(e);
        }
    };
    trust_folder(inner, &command, &dir);
    let terminal = run_spec(inner, &session, Some(&token), &agent_name(&command), Role::Agent, command_argv(&login_shell(), &line));
    if let Err(e) = inner.terminals.run(&terminal) {
        let _ = inner.state().sessions.delete(&session.id);
        return Err(e);
    }
    let terminals = live_terminals(inner, &session);
    let view = {
        let mut state = inner.state();
        state.live.terminals.insert(session.id.clone(), terminals);
        publish(&mut state, &session, "session.created")
    };
    agent_workspaces::chats_changed(inner, &key);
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

    let can_resume = template.supports_resume();
    let codex_home = crate::conversation::codex_home(inner);
    let previous = session.agent_session_id.clone().filter(|id| can_resume && has_conversation(&command, id, inner.options.claude_config_dir.as_deref(), codex_home.as_deref()));
    let (agent_session_id, note) = match previous {
        Some(id) => (id, None),
        None if can_resume => (sessions::new_uuid(), Some("started a new conversation: the agent has none to resume")),
        None => (sessions::new_uuid(), Some("started a new conversation: the workspace's command cannot resume")),
    };
    let line = render(&template, &dir, &agent_session_id, note.is_none(), "");

    let folder = dir.to_string_lossy().into_owned();
    let active = {
        let agent_session_id = agent_session_id.clone();
        update_record(inner, &session.id, None, move |s| {
            s.state = SessionState::Active;
            s.path = folder;
            s.agent_session_id = Some(agent_session_id);
            match note {
                Some(note) => drop(s.props.insert(NOTE_PROP.to_owned(), Value::String(note.to_owned()))),
                None => drop(s.props.remove(NOTE_PROP)),
            }
        })?
    };

    let token = match agent_sessions::issue_token(inner, &active.session.id) {
        Ok(token) => token,
        Err(e) => {
            agent_sessions::mark(inner, &active.session, SessionState::Stopped);
            return Err(e);
        }
    };
    trust_folder(inner, &command, &dir);
    let terminal = run_spec(inner, &active.session, Some(&token), &agent_name(&command), Role::Agent, command_argv(&login_shell(), &line));
    if let Err(e) = inner.terminals.run(&terminal) {
        agent_sessions::mark(inner, &active.session, SessionState::Stopped);
        return Err(e);
    }
    let terminals = live_terminals(inner, &active.session);
    let mut state = inner.state();
    state.live.terminals.insert(active.session.id.clone(), terminals);
    Ok(publish(&mut state, &active.session, "session.updated"))
}

/// Ends a chat's terminals and forgets its record. The workspace folder is never touched.
pub(crate) fn delete(inner: &Arc<Inner>, session: &Session) -> Result<(), RpcError> {
    agent_sessions::kill_terminals(inner, session)?;
    {
        let mut state = inner.state();
        state.sessions.delete(&session.id).map_err(session_error)?;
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

/// claude asks whether to trust a folder it has not seen, and the chat's prompt waits behind that question. A failed
/// write only brings the question back, so it is logged and the chat starts anyway.
fn trust_folder(inner: &Inner, command: &str, dir: &Path) {
    if agent_of(command) != "claude" {
        return;
    }
    let Some(file) = crate::claude_trust::config_file(inner.options.claude_config_dir.as_deref()) else { return };
    if let Err(error) = crate::claude_trust::trust(&file, dir) {
        tracing::warn!(file = %file.display(), folder = %dir.display(), %error, "could not mark the chat folder trusted for claude");
    }
}

/// The agent a command runs: the lowercased file name of its first word, as Hive derives it.
fn agent_of(command: &str) -> String {
    let word = command.split_whitespace().next().unwrap_or_default();
    word.rsplit('/').next().unwrap_or_default().to_lowercase()
}

/// Whether the agent holds a conversation under `id`. True when it cannot tell: a wrong "absent" abandons a real conversation without a word, while a wrong "present" only brings back the resume error the agent would show anyway.
/// Only claude has a probe. It writes `<config>/projects/<project>/<id>.jsonl` on the first message, never at launch.
fn has_conversation(command: &str, id: &str, claude_config_dir: Option<&Path>, codex_home: Option<&Path>) -> bool {
    match agent_of(command).as_str() {
        "claude" => claude_conversation_exists(claude_config_dir, id),
        // A chat mints its id before codex starts, and codex picks its own: the id is codex's only once it holds the thread.
        "codex" => codex_home.is_none_or(|home| crate::conversation::codex::has_thread(home, id)),
        _ => true,
    }
}

fn claude_conversation_exists(config_dir: Option<&Path>, id: &str) -> bool {
    let Some(root) = config_dir.map(Path::to_path_buf).or_else(claude_config_dir_from_env) else { return true };
    let Ok(projects) = std::fs::read_dir(root.join("projects")) else { return true };
    let file = format!("{id}.jsonl");
    for project in projects {
        match project {
            Ok(project) if project.path().join(&file).is_file() => return true,
            Ok(_) => {}
            Err(_) => return true,
        }
    }
    false
}

pub(crate) fn claude_config_dir_from_env() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from).or_else(|| std::env::home_dir().map(|home| home.join(".claude")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_is_the_lowercased_file_name_of_the_commands_first_word() {
        assert_eq!(agent_of("/usr/local/bin/Claude --x"), "claude");
        assert_eq!(agent_of("  codex"), "codex");
        assert_eq!(agent_of(""), "");
    }

    #[test]
    fn claude_has_a_conversation_when_a_project_holds_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let id = "11111111-2222-4333-8444-555555555555";
        assert!(claude_conversation_exists(Some(dir.path()), id), "no projects folder: cannot tell, so resume");
        std::fs::create_dir_all(dir.path().join("projects/-work-a")).unwrap();
        assert!(!claude_conversation_exists(Some(dir.path()), id), "a readable projects folder without the file");
        std::fs::write(dir.path().join("projects/-work-a").join(format!("{id}.jsonl")), "{}").unwrap();
        assert!(claude_conversation_exists(Some(dir.path()), id));
        assert!(!claude_conversation_exists(Some(dir.path()), "other"));
    }

    #[test]
    fn an_agent_with_no_probe_is_taken_to_have_a_conversation() {
        assert!(has_conversation("aider --x", "id", None, None));
        assert!(has_conversation("codex --x", "id", None, None), "no codex home: cannot tell, so resume");
    }

    #[test]
    fn codex_has_a_conversation_only_once_it_holds_the_thread() {
        let home = tempfile::tempdir().unwrap();
        assert!(!has_conversation("codex --x", "th-1", None, Some(home.path())), "the id the chat minted is not codex's");
        let day = home.path().join("sessions/2026/12/08");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-12-08T00-00-00-th-1.jsonl"), "{}\n").unwrap();
        assert!(has_conversation("codex --x", "th-1", None, Some(home.path())));
    }
}
