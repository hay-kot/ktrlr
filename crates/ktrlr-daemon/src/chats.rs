//! Chats: a session of kind `chat` is agents in an agent workspace folder. There is no repository and no clone, so a
//! create finishes before it answers and needs no run. The workspace's command template and its context (MCP file,
//! skills, permission, the driver's extras) apply to every agent the chat starts: each is rendered for that agent's
//! driver, on the machine that runs the chat.
//!
//! A chat is its agents: no shell stays behind them, so the exit of an agent closes it, and the chat stops when its last
//! agent closes (`agent_sessions::after_close`). Only `session.start` restarts a chat, so an agent that crashes at once
//! cannot loop.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::workspaces::template::{self, Template, Vars};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::sessions::SessionSpec;
use ktrlr_ops::agent::workspaces::WorkspaceId;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::Value;
use sessions::view::SessionView;
use sessions::{AgentRecord, AgentState, Identity, Kind, Launch, Session, State as SessionState};

use crate::agent_sessions::{self, live_terminals, publish, update_record, wrong_state};
use crate::agent_workspaces::{self, ChatWorkspace};
use crate::errors::store_error;
use crate::{Inner, agent_rows, pins};

/// The session prop that says why a start did not resume the conversation.
pub(crate) const NOTE_PROP: &str = "ktrlr.note";

/// What a chat's workspace resolves agent `row` from: the agent the person chose for it, else its driver. None leaves it to the
/// machine's default agent.
fn choice(row: &AgentRecord) -> Option<&str> {
    Some(row.command.trim()).filter(|command| !command.is_empty()).or_else(|| row.identity.as_ref().map(|identity| identity.driver.as_str()))
}

fn wrap_of(row: &AgentRecord) -> Option<&str> {
    row.identity.as_ref().map(|identity| identity.wrapper.as_deref().unwrap_or("none"))
}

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

/// The key and the folder of a workspace on this machine, as its chats have them.
pub(crate) fn folder_of(inner: &Arc<Inner>, workspace: &str) -> Result<(String, PathBuf), RpcError> {
    let key = local_key(inner, workspace)?;
    let dir = agent_workspaces::chat_workspace(inner, &key, None, None, false)?.dir;
    Ok((key, dir))
}

/// Refuses a conversation the chat's agent could not continue.
fn check_resume(inner: &Arc<Inner>, spec: &SessionSpec, template: &Template, command: &str, identity: Option<&Identity>) -> Result<(), RpcError> {
    let Some(id) = &spec.resume else { return Ok(()) };
    if !template.supports_resume() && !crate::conversation::opens_in_conversation(inner, identity) {
        return Err(RpcError::new(ErrorKind::Invalid, "the workspace's command cannot resume a conversation"));
    }
    crate::conversation::check_resume(inner, identity, command, id)
}

fn parse_command(command: &str, key: &str) -> Result<Template, RpcError> {
    template::parse(command).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("the command of workspace {} is not usable: {e}", WorkspaceId::new(LOCAL, key))))
}

fn render(template: &Template, dir: &Path, mcp_config: &Path, agent_session_id: &str, resume: bool, prompt: &str) -> String {
    let dir_text = dir.to_string_lossy();
    template.render(&Vars { dir: &dir_text, mcp_config: &mcp_config.to_string_lossy(), session_id: agent_session_id, resume, prompt })
}

pub(crate) fn preview(workspace: &ChatWorkspace, key: &str, id: &str) -> Result<String, RpcError> {
    let template = parse_command(&workspace.command, key)?;
    Ok(render(&template, &workspace.dir, &workspace.mcp_file, id, false, ""))
}

fn workspace_key(session: &Session) -> Result<String, RpcError> {
    session.workspace.clone().ok_or_else(|| RpcError::new(ErrorKind::Conflict, format!("chat {} has no workspace", session.id)))
}

/// The workspace command a chat runs for agent `row`, unrendered.
pub(crate) fn command(inner: &Arc<Inner>, session: &Session, row: &AgentRecord) -> Result<String, RpcError> {
    Ok(agent_workspaces::chat_workspace(inner, &workspace_key(session)?, choice(row), wrap_of(row), false)?.command)
}

/// The workspace command a chat runs for the machine's default agent, unrendered.
pub(crate) fn default_command(inner: &Arc<Inner>, session: &Session) -> Result<String, RpcError> {
    Ok(agent_workspaces::chat_workspace(inner, &workspace_key(session)?, None, None, false)?.command)
}

/// A chat's command for agent `row` rendered for conversation `id`, with no prompt. The bool says whether the line names the conversation already;
/// a workspace command without `{{ .SessionID }}` leaves that to the caller.
pub(crate) fn agent_line(inner: &Arc<Inner>, session: &Session, row: &AgentRecord, id: &str, resume: bool) -> Result<(String, bool), RpcError> {
    let key = workspace_key(session)?;
    let ChatWorkspace { dir, command, mcp_file, .. } = agent_workspaces::chat_workspace(inner, &key, choice(row), wrap_of(row), false)?;
    let template = parse_command(&command, &key)?;
    Ok((render(&template, &dir, &mcp_file, id, resume, ""), template.supports_resume()))
}

/// How a chat starts agent `row`: the line, and the conversation it starts on.
pub(crate) struct Plan {
    /// The workspace's folder.
    pub dir: PathBuf,
    pub line: String,
    /// The conversation id the agent holds once it runs. None for an agent that picks its own.
    pub id: Option<String>,
    pub resumed: bool,
    /// Whether the line can resume a conversation at all.
    pub can_resume: bool,
    pub identity: Option<Identity>,
}

impl Plan {
    /// Why the start did not resume the conversation, for the chat's note; None when it did.
    pub(crate) fn note(&self) -> Option<&'static str> {
        match (self.resumed, self.can_resume) {
            (true, _) => None,
            (false, true) => Some("started a new conversation: the agent has none to resume"),
            (false, false) => Some("started a new conversation: the workspace's command cannot resume"),
        }
    }
}

/// Plans the start of agent `row` in the chat's workspace, with the workspace's context rendered for the agent's driver. The agent resumes its
/// own conversation when its store has it under the workspace's folder; one it holds that has no transcript yet starts new under that
/// id; an agent that picks its own id starts with none. With `generate`, the workspace's agent files are rewritten first, so a chat
/// starts on the current manifest. Nothing is written when the workspace is missing or broken.
pub(crate) fn plan_start(inner: &Arc<Inner>, session: &Session, row: &AgentRecord, generate: bool, prompt: &str) -> Result<Plan, RpcError> {
    let key = workspace_key(session)?;
    let ChatWorkspace { dir, command, identity, mcp_file } = agent_workspaces::chat_workspace(inner, &key, choice(row), wrap_of(row), generate)?;
    let template = parse_command(&command, &key)?;
    // A chat agent in the conversation view resumes through its adapter, whatever the workspace's terminal line can do.
    let can_resume = agent_rows::in_conversation(row) || template.supports_resume();
    let held = row.conversation.as_deref();
    let cwd = dir.to_string_lossy();
    let dirs = AgentDirs { claude: inner.options.claude_config_dir.clone(), codex: crate::conversation::codex_home(inner), pi: inner.options.pi_sessions_dir.clone() };
    let resumed = held.filter(|id| can_resume && has_conversation(identity.as_ref(), id, &cwd, &dirs));
    let id = match resumed {
        Some(id) => Some(id.to_owned()),
        None if crate::conversation::agent_picks_its_id(inner, identity.as_ref()) => None,
        None => Some(held.map_or_else(sessions::new_uuid, str::to_owned)),
    };
    let line = render(&template, &dir, &mcp_file, id.as_deref().unwrap_or_default(), resumed.is_some(), prompt);
    Ok(Plan { dir, line, id, resumed: resumed.is_some(), can_resume, identity })
}

/// Checks what a create can check without writing anything: the workspace exists and has a usable command, and the name is free.
pub(crate) fn check(inner: &Arc<Inner>, spec: &SessionSpec) -> Result<(), RpcError> {
    let key = local_key(inner, spec.workspace.as_deref().unwrap_or_default())?;
    let target = agent_workspaces::chat_workspace(inner, &key, spec.agent.as_deref(), spec.wrap.as_deref(), false)?;
    let template = parse_command(&target.command, &key)?;
    check_resume(inner, spec, &template, &target.command, target.identity.as_ref())?;
    inner.state().sessions.claim_name(&spec.name, None).map_err(store_error)?;
    Ok(())
}

/// Takes back the record of a chat whose create failed.
fn drop_record(inner: &Arc<Inner>, session: &str) {
    let mut state = inner.state();
    let _ = state.sessions.delete(session);
    crate::inbox::forget_session(&mut state, session);
}

/// Starts a chat and answers it active, with its agent's terminal. Nothing is saved when the workspace or the terminal fails.
pub(crate) fn create(inner: &Arc<Inner>, spec: &SessionSpec) -> Result<SessionView, RpcError> {
    let key = local_key(inner, spec.workspace.as_deref().unwrap_or_default())?;
    let ChatWorkspace { dir, command, identity, mcp_file: _ } = agent_workspaces::chat_workspace(inner, &key, spec.agent.as_deref(), spec.wrap.as_deref(), true)?;
    let template = parse_command(&command, &key)?;
    let identity = identity.as_ref();
    let prompt = spec.prompt.as_deref().unwrap_or_default();
    // An agent ktrlr has no driver for gets no prompt on its line: a scheduled chat would start it idle with nobody watching.
    if !prompt.is_empty() && !template.supports_prompt() && !crate::conversation::opens_in_conversation(inner, identity) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("the chat's agent ({}) takes no prompt when it starts in a terminal", ::workspaces::command::program(&command)))
            .hint("start the chat with an agent ktrlr has a driver for, or without a prompt"));
    }
    check_resume(inner, spec, &template, &command, identity)?;
    let in_view = crate::conversation::opens_in_conversation(inner, identity);

    let (session, row, planned) = {
        let mut state = inner.state();
        let name = state.sessions.claim_name(&spec.name, None).map_err(store_error)?;
        let mut session = sessions::new_session(sessions::new_id(), name, dir.to_string_lossy().into_owned(), String::new(), false, spec.props.clone().unwrap_or_default(), Timestamp::now());
        session.tags = sessions::tags::check(&spec.tags).map_err(store_error)?;
        session.source_item = crate::session_runs::stored_source_item(spec.source_item.as_deref());
        session.kind = Kind::Chat;
        session.workspace = Some(key.clone());
        session.launch = Launch { terminals: Vec::new(), commands: Default::default(), branch: None };
        state.sessions.save(&session).map_err(store_error)?;
        // The chat's agent is named by its driver, and keeps the agent the person chose: its workspace's command is rendered from it.
        let mut row = agent_rows::new_row(
            &session.id,
            &crate::conversation::terminal_name(identity, &command),
            spec.agent.as_deref().map_or("", str::trim),
            identity,
            if in_view { AgentView::Conversation } else { AgentView::Terminal },
        );
        // A terminal agent takes the id its start makes (`plan_start`). One in the conversation view holds it from the create, as the chat shows it.
        row.conversation = spec.resume.clone().or_else(|| (in_view && !crate::conversation::agent_picks_its_id(inner, identity)).then(sessions::new_uuid));
        let planned = crate::conversation::plan_starts(inner, std::slice::from_ref(&row));
        state.sessions.upsert_agent(&row).map_err(store_error)?;
        (session, row, planned)
    };

    if let Some(id) = &spec.resume
        && let Err(e) = crate::conversation::bring_transcript(inner, &session, identity, id)
    {
        drop_record(inner, &session.id);
        return Err(e);
    }
    let since = crate::conversation::since(inner, &session.id, &row.name);
    let token = match agent_sessions::issue_token(inner, &session.id) {
        Ok(token) => token,
        Err(e) => {
            drop_record(inner, &session.id);
            return Err(e);
        }
    };
    crate::agent_trust::trust_for_claude(inner, identity, &dir);
    // A person who ended the agent meanwhile still has the chat. A stop writes that the agent does not run before it counts as an end.
    if !in_view
        && let Err(e) = agent_sessions::start_agent_terminal(inner, &session, &row, since, Some(&token), Some(prompt), &mut |_| {}, |_| {})
        && !crate::conversation::ended_since(inner, &session.id, &row.name, since)
        && agent_sessions::still_runs(inner, &session.id, &row.name)
    {
        drop_record(inner, &session.id);
        return Err(e);
    }
    drop(planned);
    let terminals = live_terminals(inner, &session);
    let (session, view) = {
        let mut state = inner.state();
        // Core can take long to answer, and the chat can be stopped or deleted meanwhile: the event says how it is now.
        let session = state.sessions.get(&session.id).map_err(store_error)?;
        if session.state == SessionState::Active {
            state.live.terminals.insert(session.id.clone(), terminals);
        }
        let view = publish(&mut state, &session, "session.created");
        (session, view)
    };
    agent_workspaces::chats_changed(inner, &key);
    if in_view {
        // As for a checkout's session: the chat exists and its agent is placed, so a start that fails shows in the
        // conversation view, where the person can retry, and does not fail the create.
        if let Err(e) = crate::conversation::start_new(inner, &session.id, &row.name, spec.prompt.as_deref()) {
            tracing::warn!(session = %session.id, "the chat's conversation did not start: {}", e.message);
        }
    } else {
        // One that exited before the plan was dropped was left alone then.
        agent_sessions::settle_exited_agents(inner, &session);
        agent_sessions::after_close(inner, &session.id);
    }
    Ok(view)
}

/// Starts a stopped chat again: every agent that ran when it stopped, each on its own conversation, with the workspace's context for its
/// driver. A chat whose last agent closed has none that ran: its newest agent starts. The workspace's files are regenerated and its
/// command rendered from the current manifest, so a change to the workspace reaches the chat. Any problem with the workspace fails
/// the call before the record changes.
pub(crate) fn start(inner: &Arc<Inner>, session: &Session) -> Result<SessionView, RpcError> {
    if session.state != SessionState::Stopped {
        return Err(wrong_state(session));
    }
    let key = workspace_key(session)?;
    let mut bring_back: Vec<AgentRecord> = agent_rows::rows(&inner.state(), &session.id).into_iter().filter(|row| row.state == AgentState::Stopped).collect();
    if bring_back.is_empty() {
        bring_back.extend(agent_rows::rows(&inner.state(), &session.id).into_iter().max_by_key(|row| (row.active_at, row.created_at)));
    }
    if bring_back.is_empty() {
        let ChatWorkspace { command, identity, .. } = agent_workspaces::chat_workspace(inner, &key, None, None, true)?;
        let view = if crate::conversation::opens_in_conversation(inner, identity.as_ref()) { AgentView::Conversation } else { AgentView::Terminal };
        bring_back.push(agent_rows::new_row(&session.id, &crate::conversation::terminal_name(identity.as_ref(), &command), "", identity.as_ref(), view));
    }
    let mut plans = Vec::new();
    for (at, row) in bring_back.iter().enumerate() {
        plans.push(plan_start(inner, session, row, at == 0, "")?);
    }
    agent_sessions::end_leftover_agents(inner, session)?;
    let folder = plans[0].dir.to_string_lossy().into_owned();
    let note = plans[0].note();
    let planned = crate::conversation::plan_starts(inner, &bring_back);
    for (row, plan) in bring_back.iter().zip(&plans) {
        let revived = AgentRecord { state: AgentState::Running, identity: row.identity.clone().or_else(|| plan.identity.clone()), ..row.clone() };
        agent_rows::put(inner, &session.id, &revived)?;
    }
    update_record(inner, &session.id, None, move |s| {
        s.state = SessionState::Active;
        s.path = folder;
        match note {
            Some(note) => drop(s.props.insert(NOTE_PROP.to_owned(), Value::String(note.to_owned()))),
            None => drop(s.props.remove(NOTE_PROP)),
        }
    })?;
    let since = crate::conversation::session_since(inner, &session.id);
    let agents_since: Vec<_> = bring_back.iter().map(|row| crate::conversation::since(inner, &session.id, &row.name)).collect();
    // The stored record, not the published view: the view qualifies `workspace` with its machine, and a chat's command lookup takes the bare key.
    let active = inner.state().sessions.get(&session.id).map_err(store_error)?;
    // Every other state change logs through `mark`; without this line a chat that came back showed no cause.
    tracing::info!(session = %session.id, kind = session.kind.as_str(), from = session.state.as_str(), to = "active", "session state changed");

    let token = match agent_sessions::issue_token(inner, &active.id) {
        Ok(token) => token,
        Err(e) => {
            agent_sessions::undo_start(inner, &active);
            return Err(e);
        }
    };
    // A chat agent in the conversation view resumes as the daemon's own process, not in a terminal.
    for (at, row) in bring_back.iter().enumerate().filter(|(_, row)| !agent_rows::in_conversation(row)) {
        crate::agent_trust::trust_for_claude(inner, plans[at].identity.as_ref(), &plans[at].dir);
        let row = agent_rows::row(&inner.state(), &session.id, &row.name)?;
        let started = agent_sessions::start_agent_terminal(inner, &active, &row, agents_since[at], Some(&token), None, &mut |_| {}, |_| {});
        if crate::conversation::session_ended_since(inner, &session.id, since) {
            return Err(crate::agent_launches::ended_meanwhile());
        }
        match started {
            Ok(_) => {}
            // Something ended the agent while it started, and wrote how it is now.
            Err(_) if crate::conversation::ended_since(inner, &session.id, &row.name, agents_since[at]) || !agent_sessions::still_runs(inner, &session.id, &row.name) => {}
            Err(e) if at == 0 => {
                agent_sessions::undo_start(inner, &active);
                return Err(e);
            }
            Err(e) => {
                tracing::warn!(session = %session.id, agent = %row.name, "cannot bring back the chat's agent: {}", e.message);
                agent_rows::set_state(inner, &session.id, &row.name, AgentState::Stopped);
            }
        }
    }
    drop(planned);
    // One that exited while the others still started was left alone then.
    agent_sessions::settle_exited_agents(inner, &active);
    agent_sessions::after_close(inner, &session.id);
    let record = inner.state().sessions.get(&session.id).map_err(store_error)?;
    let terminals = live_terminals(inner, &record);
    let view = {
        let mut state = inner.state();
        state.live.terminals.insert(record.id.clone(), terminals);
        publish(&mut state, &record, "session.updated")
    };
    crate::conversation::resume(inner, &record);
    Ok(view)
}

/// Ends a chat's terminals and forgets its record. The workspace folder is never touched.
pub(crate) fn delete(inner: &Arc<Inner>, session: &Session) -> Result<(), RpcError> {
    agent_sessions::kill_terminals(inner, session)?;
    {
        let mut state = inner.state();
        state.sessions.delete(&session.id).map_err(store_error)?;
        crate::inbox::forget_session(&mut state, &session.id);
        state.live.terminals.remove(&session.id);
        state.live.published.remove(&session.id);
        pins::forget_session(&mut state, sessions::LOCAL_MACHINE, &session.id);
        crate::reviews::forget_session(&mut state, &session.id);
        crate::share::session_deleted(&mut state, &session.id);
        state.hub.publish(Topic::Sessions, "session.deleted", serde_json::json!({ "id": session.id }));
    }
    if let Some(key) = &session.workspace {
        agent_workspaces::chats_changed(inner, key);
    }
    Ok(())
}

/// Whether the agent holds a conversation under `id`. True when it cannot tell: a wrong "absent" abandons a real conversation without a word, while a wrong "present" only brings back the resume error the agent would show anyway.
/// claude writes `<config>/projects/<project>/<id>.jsonl` on the first message, never at launch.
fn has_conversation(identity: Option<&Identity>, id: &str, cwd: &str, dirs: &AgentDirs) -> bool {
    use crate::conversation::store::TranscriptStore;
    match identity.map_or("", Identity::adapter_name) {
        "claude" => dirs.claude.clone().or_else(crate::conversation::claude::config_dir_from_env).is_none_or(|dir| crate::conversation::claude::Store(dir).has(None, id)),
        // A chat mints its id before codex starts, and codex picks its own: the id is codex's only once it holds the thread.
        "codex" => dirs.codex.as_ref().is_none_or(|home| crate::conversation::codex::Store(home.clone()).has(None, id)),
        // pi makes a session for any id it is given, so an id that is not pi's would start an empty one without a word.
        "pi" => dirs.pi.clone().or_else(crate::conversation::pi::sessions_dir_from_env).is_none_or(|dir| crate::conversation::pi::Store(dir).has(Some(cwd), id)),
        _ => true,
    }
}

/// Where each agent keeps its conversations, as the daemon's options set them.
#[derive(Default)]
struct AgentDirs {
    claude: Option<std::path::PathBuf>,
    codex: Option<std::path::PathBuf>,
    pi: Option<std::path::PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_at(dir: &Path) -> AgentDirs {
        AgentDirs { claude: Some(dir.to_path_buf()), ..AgentDirs::default() }
    }

    #[test]
    fn claude_behind_an_env_prefix_is_still_probed_for_its_conversation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("projects/-work-a")).unwrap();
        assert!(!has_conversation(crate::conversation::identity_of("FOO=1 /usr/local/bin/Claude --x").as_ref(), "missing", "/work", &claude_at(dir.path())));
    }

    #[test]
    fn claude_has_a_conversation_when_a_project_holds_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let id = "11111111-2222-4333-8444-555555555555";
        assert!(has_conversation(crate::conversation::identity_of("claude").as_ref(), id, "/work", &claude_at(dir.path())), "no projects folder: cannot tell, so resume");
        std::fs::create_dir_all(dir.path().join("projects/-work-a")).unwrap();
        assert!(!has_conversation(crate::conversation::identity_of("claude").as_ref(), id, "/work", &claude_at(dir.path())), "a readable projects folder without the file");
        std::fs::write(dir.path().join("projects/-work-a").join(format!("{id}.jsonl")), "{}").unwrap();
        assert!(has_conversation(crate::conversation::identity_of("claude").as_ref(), id, "/work", &claude_at(dir.path())));
        assert!(!has_conversation(crate::conversation::identity_of("claude").as_ref(), "other", "/work", &claude_at(dir.path())));
    }

    #[test]
    fn an_agent_with_no_probe_is_taken_to_have_a_conversation() {
        assert!(has_conversation(crate::conversation::identity_of("aider --x").as_ref(), "id", "/work", &AgentDirs::default()));
        assert!(has_conversation(crate::conversation::identity_of("codex --x").as_ref(), "id", "/work", &AgentDirs::default()), "no codex home: cannot tell, so resume");
    }

    #[test]
    fn codex_has_a_conversation_only_once_it_holds_the_thread() {
        let home = tempfile::tempdir().unwrap();
        assert!(
            !has_conversation(crate::conversation::identity_of("codex --x").as_ref(), "th-1", "/work", &AgentDirs { codex: Some(home.path().to_path_buf()), ..AgentDirs::default() }),
            "the id the chat minted is not codex's"
        );
        let day = home.path().join("sessions/2026/12/08");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-12-08T00-00-00-th-1.jsonl"), "{}\n").unwrap();
        assert!(has_conversation(crate::conversation::identity_of("codex --x").as_ref(), "th-1", "/work", &AgentDirs { codex: Some(home.path().to_path_buf()), ..AgentDirs::default() }));
    }
}
