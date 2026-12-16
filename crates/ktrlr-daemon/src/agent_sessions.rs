//! Coding sessions (agent layer): records in the session store, terminals in
//! core. Create and recycle port Hive's session service and run as runs (see
//! `session_runs`). A watcher follows core's events through a `StatusBoard` keyed by
//! the session label and publishes a session whenever its view changes.
//!
//! Git and core calls run outside the state lock; only reads and writes of
//! the store and the published views take it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_client::types::{Labels, RunSpec, Terminal};
use core_client::watch::{Change, StatusBoard};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::conversation::{AgentView, CONVERSATIONS_PROP};
use ktrlr_ops::agent::repos::{RepoCommit, RepoDiff, RepoInfo, RepoList, RepoListOut, RepoStatus};
use ktrlr_ops::agent::sessions::{
    OpenRole, OpenedConversation, PruneSkip, PruneState, SessionCreate, SessionDelete, SessionDeleteOut, SessionEnd, SessionEndOut, SessionList, SessionListOut, SessionOpen, SessionOpenIn,
    SessionOpenOut, SessionPrune, SessionPruneOut, SessionRead, SessionReadOut, SessionRecycle, SessionRevive, SessionReviveIn, SessionReviveOut, SessionRisk, SessionRiskOut, SessionSend,
    SessionShow, SessionStart, SessionStop, SessionUpdate, SessionWait, StateFilter,
};
use ktrlr_ops::agent::workspaces::WorkspaceId;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::Value;
use sessions::git::{GitRunner, SYSTEM};
use sessions::view::{
    AGENT_COMMAND_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, AGENT_SLOT_LABEL, EXTRA_AGENT_SLOT, MAIN_AGENT_SLOT, ROLE_LABEL, Role, SEEN_LABEL, SESSION_LABEL, SPACE_LABEL, SessionAgent,
    SessionTerminal, SessionView, TAB_LABEL, TERMINAL_LABEL, shown_status,
};
use sessions::{AgentState, Identity, Kind, LOCAL_MACHINE, Risk, Session, State as SessionState, TagChanges, discover, git, remote, worktree};

use ::inbox::github_client::BranchRef;

use crate::errors::store_error;
use crate::forge::Forge;
use crate::paths::expand_home;
use crate::repeats::Repeats;
use crate::session_runs::{self, SESSION_RUN_KINDS};
use crate::terminals::{DEFAULT_LINES, send_text, sent};
use crate::{Caller, Inner, Router, State, lock, session_token};
use crate::{chats, pins};

pub(crate) const DEFAULT_AGENT: &str = "claude";
pub(crate) const DEFAULT_SHELL: &str = "shell";

/// What the watcher knows about each session's terminals, and the views last published.
#[derive(Default)]
pub struct LiveSessions {
    /// By session id. Empty until the first core snapshot or listing.
    pub(crate) terminals: BTreeMap<String, Vec<Terminal>>,
    /// The last view sent for each session, so an unchanged one is not sent again.
    pub(crate) published: BTreeMap<String, SessionView>,
    /// Each agent terminal's context use by address, as its screen last showed it.
    pub(crate) context: BTreeMap<String, sessions::context::ContextUse>,
    /// Each agent terminal's input box by address, as its screen last showed it.
    pub(crate) input: BTreeMap<String, sessions::input::InputBox>,
    /// Each agent terminal's conversation by address, as the screen reads last found it.
    pub(crate) about: BTreeMap<String, sessions::view::ConversationAbout>,
    /// Each session's checkout status by session id, as the git status thread last read it.
    pub(crate) git: BTreeMap<String, git::GitStatus>,
    /// Each session's last status read by session id, so the next one can skip the git runs nothing changed for.
    pub(crate) git_reads: BTreeMap<String, git::StatusRead>,
    /// Each session's checkout fingerprint by session id, so `diff.changed` goes out only when it moves.
    pub(crate) diff: BTreeMap<String, String>,
    /// Each session's pull request by session id, as the pull request thread last read it.
    pub(crate) pr: BTreeMap<String, sessions::pr::PullRequest>,
    /// Each session's ship settings, draft and fix rounds by session id, as `ship` last resolved them.
    pub(crate) ship: BTreeMap<String, sessions::ship::ShipState>,
    /// The remote each session in `ship` was resolved for, so a config edit can resolve it again without git.
    pub(crate) ship_remotes: BTreeMap<String, String>,
    /// The watcher has applied a snapshot from core, so `terminals` is current.
    loaded: bool,
}

/// The session a terminal belongs to: an explicit `ktrlr.session` wins, else its `ktrlr.space`
/// when that is the id of a session this daemon stores. External tools (svx) start terminals
/// in a session's space without the session label.
fn session_of<'a>(t: &'a Terminal, stored: &BTreeSet<String>) -> Option<&'a String> {
    let label = |key: &str| t.labels.get(key).filter(|v| !v.is_empty());
    label(SESSION_LABEL).or_else(|| label(SPACE_LABEL).filter(|space| stored.contains(*space)))
}

/// A terminal started without `ktrlr.terminal` is named by its tab, then its program.
fn fallback_name(t: &Terminal) -> String {
    let label = |key: &str| t.labels.get(key).filter(|v| !v.is_empty());
    let from_tab = label(SPACE_LABEL).zip(label(TAB_LABEL)).and_then(|(space, tab)| tab.strip_prefix(space.as_str())?.strip_prefix(':')).filter(|rest| !rest.is_empty());
    let from_argv = t.argv.first().and_then(|program| Path::new(program).file_name()).and_then(|n| n.to_str()).filter(|n| !n.is_empty());
    from_tab.or(from_argv).map_or_else(|| t.address.clone(), str::to_owned)
}

fn session_terminal(t: &Terminal) -> SessionTerminal {
    let label = |key: &str| t.labels.get(key).filter(|v| !v.is_empty());
    let seen = label(SEEN_LABEL).and_then(|v| v.parse().ok());
    SessionTerminal {
        name: label(TERMINAL_LABEL).cloned().unwrap_or_else(|| fallback_name(t)),
        role: if label(ROLE_LABEL).map(String::as_str) == Some(Role::Agent.as_str()) { Role::Agent } else { Role::Shell },
        address: t.address.clone(),
        machine: sessions::machine_of(&t.address).to_owned(),
        status: t.status.as_ref().map(|s| shown_status(&s.state, t.turn, seen).to_owned()),
        report: t.status.as_ref().map(|s| sessions::view::Report { state: s.state.clone(), app: s.app.clone(), kind: s.kind.clone(), msg: s.msg.clone() }),
        turn: t.turn,
        context: None,
        input: None,
        slot: label(AGENT_SLOT_LABEL).cloned(),
        conversation: false,
        conversation_off: None,
        about: None,
    }
}

pub(crate) fn view(state: &State, session: &Session) -> SessionView {
    let terminals = if session.state == SessionState::Active {
        let with_context = |t: &Terminal| {
            let row = session_terminal(t);
            let conversation_off = (row.role == Role::Agent && crate::conversation::Agent::stored(crate::conversation::terminal_identity(t).as_ref()).is_none())
                .then(|| crate::conversation::no_view(&crate::conversation::terminal_program(&row.name)))
                .flatten();
            let conversation = row.role == Role::Agent && conversation_off.is_none();
            let about = state.live.about.get(&t.address).cloned();
            SessionTerminal { context: state.live.context.get(&t.address).cloned(), input: state.live.input.get(&t.address).cloned(), conversation, conversation_off, about, ..row }
        };
        state.live.terminals.get(&session.id).map(|ts| ts.iter().filter(|t| t.is_live()).map(with_context).collect()).unwrap_or_default()
    } else {
        Vec::new()
    };
    // Clients address a workspace by its id; the record keeps the bare key so a moved root keeps its chats.
    let mut record = session.clone();
    record.workspace = record.workspace.map(|key| WorkspaceId::new(LOCAL, key).to_string());
    let mut view = SessionView::new(record, git::branch(Path::new(&session.path)), terminals);
    view.agents = session_agents(state, session);
    view.git = state.live.git.get(&session.id).cloned();
    view.pr = state.live.pr.get(&session.id).cloned();
    view.ship = state.live.ship.get(&session.id).cloned();
    if AgentView::of(&session.props) == AgentView::Conversation {
        view.status = state.conversations.session_status(&session.id).map(str::to_owned);
    }
    view.run_id = state.runs.latest_for_session(&session.id, &SESSION_RUN_KINDS).unwrap_or_else(|e| {
        tracing::error!(session = %session.id, error = %e, "cannot look up a session's run");
        None
    });
    view
}

/// The session's agents: its `session_agents` rows, each with the address of the live terminal of its name, then the running
/// agent terminals that no row names (a terminal-only extra), as running agents derived from their labels.
fn session_agents(state: &State, session: &Session) -> Vec<SessionAgent> {
    let live: &[Terminal] = state.live.terminals.get(&session.id).map_or(&[], Vec::as_slice);
    agents_with_live(state, session, live)
}

/// The session's agents as `session_agents` lists them, with `live` as its terminals.
pub(crate) fn agents_with_live(state: &State, session: &Session, live: &[Terminal]) -> Vec<SessionAgent> {
    let rows = state.sessions.agents(&session.id).unwrap_or_else(|e| {
        tracing::error!(session = %session.id, error = %e, "cannot read a session's agents");
        Vec::new()
    });
    let live: &[Terminal] = if session.state == SessionState::Active { live } else { &[] };
    let mut agents: Vec<SessionAgent> = rows
        .into_iter()
        .map(|row| {
            let terminal = agent_terminal(live, &row.name);
            // A row closes when the session's fields stop naming it, which a terminal agent that no field names meets at once. A terminal that runs is not closed.
            let state = if row.state == AgentState::Closed && terminal.is_some() { AgentState::Running } else { row.state };
            SessionAgent { terminal: terminal.map(|t| t.address.clone()), driver: row.identity.map(|identity| identity.driver), name: row.name, view: row.view, state, conversation: row.conversation }
        })
        .collect();
    let running_agents = live.iter().filter(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str()));
    for terminal in running_agents {
        let name = session_terminal(terminal).name;
        if agents.iter().all(|a| a.name != name) {
            agents.push(SessionAgent {
                driver: crate::conversation::terminal_identity(terminal).map(|identity| identity.driver),
                view: AgentView::Terminal.as_str().to_owned(),
                state: AgentState::Running,
                conversation: terminal.labels.get(AGENT_SESSION_LABEL).filter(|id| !id.is_empty()).cloned(),
                terminal: Some(terminal.address.clone()),
                name,
            });
        }
    }
    agents
}

/// The session's agents from its rows alone, with no terminals: a name in them is an agent of the session without asking core.
pub(crate) fn session_agent_rows(inner: &Inner, session: &Session) -> Vec<SessionAgent> {
    agents_with_live(&inner.state(), session, &[])
}

/// Sends the session's view as `kind` when it differs from the last one sent.
pub(crate) fn publish(state: &mut State, session: &Session, kind: &str) -> SessionView {
    let current = view(state, session);
    if state.live.published.get(&session.id) != Some(&current) || kind == "session.created" {
        match serde_json::to_value(&current) {
            Ok(data) => state.hub.publish(Topic::Sessions, kind, data),
            Err(e) => tracing::error!(error = %e, "cannot serialize a session"),
        }
        state.live.published.insert(session.id.clone(), current.clone());
    }
    current
}

/// The session's main agent terminal among `terminals`: the live one labelled main, else (started before the label)
/// the first live agent terminal with no slot label. An extra agent is never the main one, even once the main one
/// has closed.
pub(crate) fn main_agent(terminals: &[Terminal]) -> Option<&Terminal> {
    let agents = || terminals.iter().filter(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str()));
    agents().find(|t| t.labels.get(AGENT_SLOT_LABEL).is_some_and(|s| s == MAIN_AGENT_SLOT)).or_else(|| agents().find(|t| !t.labels.contains_key(AGENT_SLOT_LABEL)))
}

/// The live agent terminal named `name` among `terminals`.
pub(crate) fn agent_terminal<'a>(terminals: &'a [Terminal], name: &str) -> Option<&'a Terminal> {
    terminals.iter().find(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str()) && t.labels.get(TERMINAL_LABEL).is_some_and(|n| n == name))
}

fn has_live(terminals: Option<&Vec<Terminal>>) -> bool {
    terminals.is_some_and(|ts| ts.iter().any(Terminal::is_live))
}

/// Replaces the live terminals and publishes every session whose view moved.
/// Answers the active sessions that went from some live terminals to none.
fn set_live(state: &mut State, terminals: impl IntoIterator<Item = Terminal>) -> (Vec<String>, Vec<crate::agent_launches::Ended>) {
    let all = state.sessions.list();
    let stored: BTreeSet<String> = all.iter().flatten().map(|s| s.id.clone()).collect();
    let mut by_session: BTreeMap<String, Vec<Terminal>> = BTreeMap::new();
    for t in terminals {
        if let Some(id) = session_of(&t, &stored).cloned() {
            by_session.entry(id).or_default().push(t);
        }
    }
    let before = std::mem::replace(&mut state.live.terminals, by_session);
    state.live.loaded = true;
    let Ok(all) = all else { return (Vec::new(), Vec::new()) };
    let mut ended = Vec::new();
    let mut agents = Vec::new();
    for session in all.iter().filter(|s| s.state == SessionState::Active) {
        let now = state.live.terminals.get(&session.id);
        if has_live(before.get(&session.id)) && !has_live(now) {
            ended.push(session.id.clone());
        }
        agents.extend(ended_agents(session, before.get(&session.id), now));
        publish(state, session, "session.updated");
    }
    (ended, agents)
}

fn ended_agents(session: &Session, before: Option<&Vec<Terminal>>, now: Option<&Vec<Terminal>>) -> Vec<crate::agent_launches::Ended> {
    let is_agent = |t: &&Terminal| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str());
    let live_now: Vec<&Terminal> = now.into_iter().flatten().filter(is_agent).collect();
    before
        .into_iter()
        .flatten()
        .filter(is_agent)
        .filter(|t| !live_now.iter().any(|n| n.address == t.address))
        .map(|t| {
            let main_of_chat = session.kind == Kind::Chat && t.labels.get(AGENT_SLOT_LABEL).is_none_or(|slot| slot != EXTRA_AGENT_SLOT);
            let promote = main_of_chat.then(|| live_now.iter().find(|n| n.labels.get(AGENT_SLOT_LABEL).is_some_and(|s| s == EXTRA_AGENT_SLOT)).map(|n| (*n).clone())).flatten();
            crate::agent_launches::Ended {
                session: session.id.clone(),
                address: t.address.clone(),
                name: t.labels.get(TERMINAL_LABEL).cloned().unwrap_or_default(),
                main_of_chat,
                others_live: live_now.len(),
                promote,
            }
        })
        .collect()
}

/// Marks an active session stopped when its last terminal ended. Only a
/// transition from some terminals to none counts, so a session whose terminals
/// have not started yet is left alone. The watcher's picture can lag a terminal
/// that just started, so core is asked before the session is stopped.
fn stop_ended(inner: &Arc<Inner>, ids: Vec<String>) {
    for id in ids {
        let Ok(session) = inner.state().sessions.get(&id) else { continue };
        if session.state != SessionState::Active || live_terminals(inner, &session).iter().any(Terminal::is_live) {
            continue;
        }
        let mut state = inner.state();
        // A delete or recycle may have taken the record while core answered.
        let Ok(mut current) = state.sessions.get(&id) else { continue };
        // A session in the conversation view closed its agent terminal on purpose.
        if current.state != SessionState::Active || has_live(state.live.terminals.get(&id)) || AgentView::of(&current.props) == AgentView::Conversation {
            continue;
        }
        current.state = SessionState::Stopped;
        current.updated_at = Timestamp::now();
        if let Err(e) = state.sessions.save(&current) {
            tracing::error!(session = %id, error = %e, "cannot save a stopped session");
            continue;
        }
        state.live.terminals.remove(&id);
        tracing::info!(session = %id, "session stopped: its last terminal ended");
        publish(&mut state, &current, "session.updated");
    }
}

/// The active and stopped sessions as the `sessions` snapshot has them.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let all = state.sessions.list().map_err(store_error)?;
    all.iter().filter(|s| s.state.holds_name()).map(|s| serde_json::to_value(view(state, s)).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))).collect()
}

pub(crate) fn has_active(state: &State) -> bool {
    state.sessions.list().is_ok_and(|all| all.iter().any(|s| s.state == SessionState::Active))
}

/// Starts the watcher once. Until its first snapshot, the caller lists core
/// itself so its answer is current.
pub(crate) fn ensure_watching(inner: &Arc<Inner>) {
    if inner.watching.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::herdr_labels::start_pin_sync(inner);
    let inner_for_git = Arc::clone(inner);
    let inner = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("ktrl-sessions".into()).spawn(move || watch(&inner));
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the session watcher");
    }
    let inner = Arc::clone(&inner_for_git);
    let spawned = std::thread::Builder::new().name("ktrl-git-status".into()).spawn(move || watch_git_status(&inner));
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the git status poller");
    }
    let inner = Arc::clone(&inner_for_git);
    let spawned = std::thread::Builder::new().name("ktrl-pr-status".into()).spawn(move || watch_pr_status(&inner));
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the pull request poller");
    }
}

/// Git has no change feed, so the daemon polls. It polls only its own machine's folders; clients take the result from `session.updated` events and never poll.
const GIT_STATUS_INTERVAL: Duration = Duration::from_secs(5);
/// A stopped session's checkout changes only when a person works in it by hand, so the poll checks it less often.
const STOPPED_GIT_STATUS_INTERVAL: Duration = Duration::from_secs(60);

fn watch_git_status(inner: &Arc<Inner>) {
    while !inner.stopping.load(Ordering::SeqCst) {
        read_git_status(inner, STOPPED_GIT_STATUS_INTERVAL, true);
        inner.nap(GIT_STATUS_INTERVAL);
    }
}

/// The stored sessions for a poller's pass. A store that cannot be read is not an empty one: the pass is skipped.
fn sessions_for_pass(inner: &Inner, pass: &str) -> Option<Vec<Session>> {
    match inner.state().sessions.list() {
        Ok(listed) => Some(listed),
        Err(e) => {
            tracing::warn!(pass, error = %e, "cannot read the sessions; skipping this pass");
            None
        }
    }
}

/// Reads every session's checkout status now, in full: a caller that just changed a checkout (a switch, push or sync)
/// wants its counts shown at once, not after the poll's gap between full reads.
pub(crate) fn refresh_git_status(inner: &Arc<Inner>) {
    read_git_status(inner, Duration::ZERO, false);
}

/// Reads the status of every active session's checkout, and of each stopped one last checked `stopped_every` ago or more.
/// `reuse` lets a read build on the last one; without it every read is a full one.
fn read_git_status(inner: &Arc<Inner>, stopped_every: Duration, reuse: bool) {
    // A checkout's status read reuses one index copy (`git::STATUS_INDEX`): the poll and a branch op's refresh must not
    // read the same checkout at once.
    static ONE_PASS: Mutex<()> = Mutex::new(());
    let _pass = crate::lock(&ONE_PASS);
    let Some(listed) = sessions_for_pass(inner, "git status") else { return };
    let tracked: Vec<Session> = listed.into_iter().filter(|s| matches!(s.state, SessionState::Active | SessionState::Stopped) && s.kind != Kind::Chat && Path::new(&s.path).is_dir()).collect();
    let previous: BTreeMap<String, git::StatusRead> = {
        let state = inner.state();
        tracked.iter().filter_map(|s| Some((s.id.clone(), state.live.git_reads.get(&s.id)?.clone()))).collect()
    };
    let now = Instant::now();
    let due = |s: &Session| s.state != SessionState::Stopped || previous.get(&s.id).is_none_or(|read| now.duration_since(read.checked_at) >= stopped_every);
    // Git runs with the state lock released: a slow repository must not stall the daemon's ops.
    let read: Vec<(Session, Option<git::StatusRead>)> = tracked
        .into_iter()
        .map(|s| {
            let last = previous.get(&s.id).filter(|_| reuse);
            let read = if due(&s) { git::read_status(Path::new(&s.path), last) } else { previous.get(&s.id).cloned() };
            (s, read)
        })
        .collect();
    let mut state = inner.state();
    state.live.git.retain(|id, _| read.iter().any(|(s, _)| &s.id == id));
    state.live.git_reads.retain(|id, _| read.iter().any(|(s, _)| &s.id == id));
    state.live.diff.retain(|id, _| read.iter().any(|(s, _)| &s.id == id));
    for (listed, read) in read {
        // Re-read under the lock: a delete or recycle while git ran must not bring the session back in an event.
        let Ok(session) = state.sessions.get(&listed.id) else {
            state.live.git.remove(&listed.id);
            state.live.git_reads.remove(&listed.id);
            state.live.diff.remove(&listed.id);
            continue;
        };
        match read {
            Some(read) if session.path == listed.path => {
                state.live.git.insert(session.id.clone(), read.status.clone());
                diff_changed(&mut state, &session.id, read.fingerprint.clone());
                state.live.git_reads.insert(session.id.clone(), read);
            }
            _ => {
                state.live.git.remove(&session.id);
                state.live.git_reads.remove(&session.id);
                state.live.diff.remove(&session.id);
            }
        };
        if matches!(session.state, SessionState::Active | SessionState::Stopped) {
            publish(&mut state, &session, "session.updated");
        }
    }
}

/// Tells clients a session's diff may have changed. The first reading after a start only sets the
/// baseline: a client that opens a diff reads it then anyway.
fn diff_changed(state: &mut State, session: &str, fingerprint: String) {
    let previous = state.live.diff.insert(session.to_owned(), fingerprint.clone());
    if previous.is_some_and(|previous| previous != fingerprint) {
        state.hub.publish(Topic::Sessions, "diff.changed", serde_json::json!({ "machine": LOCAL, "session": session, "fingerprint": fingerprint }));
    }
}

fn watch_pr_status(inner: &Arc<Inner>) {
    while !inner.stopping.load(Ordering::SeqCst) {
        refresh_pr_status(inner);
        inner.nap(inner.options.pr_poll);
    }
}

/// The forge of a session's remote: the session's own remote, else `origin` of a `path` folder (its record has no remote).
pub(crate) fn forge_of(session: &Session, forges: &BTreeMap<String, String>) -> Option<(Forge, String, String)> {
    let remote = if session.remote.trim().is_empty() {
        let (found, out, _) = crate::repo_info::git(&session.path, &["remote", "get-url", "origin"])?;
        if !found {
            return None;
        }
        out.trim().to_owned()
    } else {
        session.remote.clone()
    };
    let host = remote::host(&remote)?;
    Forge::for_host(&host, forges).map(|forge| (forge, host, remote))
}

/// Reads the pull request of every tracked session's branch. The GitHub ones go out together through the daemon's GitHub client,
/// one lookup per host; Gitea's are one call each. A session whose lookup failed (or whose host is paused for its rate limit)
/// keeps the pull request it showed.
fn refresh_pr_status(inner: &Arc<Inner>) {
    let Some(listed) = sessions_for_pass(inner, "pull request status") else { return };
    let forges = lock(&inner.config).forges.clone();
    let tracked: Vec<(Session, String)> = listed
        .into_iter()
        .filter(|s| matches!(s.state, SessionState::Active | SessionState::Stopped) && s.kind != Kind::Chat && Path::new(&s.path).is_dir())
        .filter_map(|s| git::branch(Path::new(&s.path)).map(|branch| (s, branch)))
        .collect();
    // The forges run with the state lock released: a slow network must not stall the daemon's ops.
    let mut read: Vec<(Session, Option<Option<sessions::pr::PullRequest>>)> = Vec::new();
    let mut on_github: Vec<(usize, Option<String>, BranchRef)> = Vec::new();
    for (s, branch) in tracked {
        let found = match forge_of(&s, &forges) {
            Some((Forge::GitHub, host, remote)) => match crate::forge::github_branch(&host, &remote, &branch) {
                Some((host, branch)) => {
                    on_github.push((read.len(), host, branch));
                    None
                }
                None => Some(None),
            },
            Some((Forge::Gitea, host, remote)) => Some(crate::forge::gitea_pull_request(&host, &remote, &branch, &inner.options)),
            None => Some(None),
        };
        read.push((s, found));
    }
    let remotes: BTreeMap<String, String> = read.iter().map(|(s, _)| (s.id.clone(), crate::ship::remote_of(s))).collect();
    let config = lock(&inner.config).clone();
    let mut hosts: Vec<Option<String>> = Vec::new();
    for (_, host, _) in &on_github {
        if !hosts.contains(host) {
            hosts.push(host.clone());
        }
    }
    for host in hosts {
        let branches: Vec<BranchRef> = on_github.iter().filter(|(_, h, _)| *h == host).map(|(_, _, branch)| branch.clone()).collect();
        let lookup = inner.github.pull_requests(&inner.options.gh_program, host.as_deref(), &branches);
        if let Some(error) = &lookup.error {
            tracing::debug!(host = host.as_deref().unwrap_or("github.com"), %error, "pull request lookup failed");
        }
        for (index, _, branch) in on_github.iter().filter(|(_, h, _)| *h == host) {
            if let Some(pull) = lookup.pulls.get(branch) {
                read[*index].1 = Some(pull.as_ref().and_then(sessions::pr::from_graphql));
            }
        }
    }
    let mut state = inner.state();
    state.live.pr.retain(|id, _| read.iter().any(|(s, _)| &s.id == id));
    crate::ship::retain(&mut state, |id| read.iter().any(|(s, _)| s.id == id));
    let mut due = Vec::new();
    for (listed, found) in read {
        // Re-read under the lock: a delete or recycle while the forge ran must not bring the session back in an event.
        let Ok(session) = state.sessions.get(&listed.id) else {
            state.live.pr.remove(&listed.id);
            continue;
        };
        let before = state.live.pr.get(&session.id).cloned();
        match found {
            Some(Some(pr)) if session.path == listed.path => {
                state.live.pr.insert(session.id.clone(), pr);
            }
            Some(_) => {
                state.live.pr.remove(&session.id);
            }
            None if session.path != listed.path => {
                state.live.pr.remove(&session.id);
            }
            None => {}
        }
        if let Some(remote) = remotes.get(&session.id) {
            crate::ship::refresh(&mut state, &config, &session.id, remote);
        }
        if let Some(now) = state.live.pr.get(&session.id).cloned() {
            due.extend(crate::ship::due(&mut state, &session, before.as_ref(), &now));
        }
        if matches!(session.state, SessionState::Active | SessionState::Stopped) {
            publish(&mut state, &session, "session.updated");
        }
    }
    drop(state);
    crate::ship::react(inner, due);
}

/// A herdr-core event stream open this long before it ended was a working one, so its end starts a new run of failures.
const STREAM_LIVED: Duration = Duration::from_secs(60);

fn watch(inner: &Arc<Inner>) {
    let mut backoff = Duration::from_secs(1);
    // Kept across streams: a terminal that ended while core was unreachable is missing from the next snapshot.
    let mut seen = pins::SeenTerminals::default();
    let mut repeats = Repeats::default();
    while !inner.stopping.load(Ordering::SeqCst) {
        match inner.terminals.watch() {
            Ok(mut stream) => {
                backoff = Duration::from_secs(1);
                if repeats.succeeded() {
                    tracing::info!("watching herdr-core terminals again");
                }
                let opened = Instant::now();
                let mut board = StatusBoard::with_keys(&[SESSION_LABEL, SPACE_LABEL]);
                let mut screens = ScreenReads::default();
                loop {
                    let changes = stream.next();
                    let closed = changes.iter().any(|c| matches!(c, Change::Closed));
                    for change in &changes {
                        board.apply(change);
                    }
                    let (ended, agents) = {
                        let mut state = inner.state();
                        let ended = set_live(&mut state, board.all().cloned());
                        seen.follow(&mut state, &changes);
                        ended
                    };
                    crate::agent_launches::ended(inner, agents);
                    inner.herdr_labels.follow(inner, &changes);
                    screens.follow(inner, board.all());
                    stop_ended(inner, ended);
                    if closed {
                        break;
                    }
                }
                // A stream that ends at once, again and again, is one outage: only its first end is news.
                if opened.elapsed() >= STREAM_LIVED {
                    repeats.succeeded();
                }
                if repeats.failed() {
                    tracing::info!("the herdr-core event stream ended; watching again");
                } else {
                    tracing::debug!("the herdr-core event stream ended again");
                }
            }
            Err(e) if repeats.failed() => tracing::warn!("cannot watch herdr-core terminals: {}", e.message),
            Err(e) => tracing::debug!("still cannot watch herdr-core terminals: {}", e.message),
        }
        inner.nap(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

/// Reads each agent's context use and input box off its screen when its status word or turn moves: the status line and the box change as a turn starts and ends.
#[derive(Default)]
struct ScreenReads {
    /// The status word and turn each agent had when its screen was last read.
    read_at: BTreeMap<String, (String, u64)>,
    /// The first message of each conversation id found so far: it never changes, so its transcript is read once.
    prompts: BTreeMap<String, String>,
}

impl ScreenReads {
    fn follow<'a>(&mut self, inner: &Arc<Inner>, terminals: impl Iterator<Item = &'a Terminal>) {
        let agents: Vec<&Terminal> = terminals.filter(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str())).collect();
        let mut due = Vec::new();
        for t in &agents {
            let mark = (t.status.as_ref().map(|s| s.state.clone()).unwrap_or_default(), t.turn);
            if self.read_at.insert(t.address.clone(), mark.clone()) != Some(mark) {
                due.push(t.address.clone());
            }
        }
        let gone: Vec<String> = self.read_at.keys().filter(|a| !agents.iter().any(|t| &&t.address == a)).cloned().collect();
        if due.is_empty() && gone.is_empty() {
            return;
        }
        let abouts: Vec<(String, Option<sessions::view::ConversationAbout>)> =
            due.iter().filter_map(|address| agents.iter().find(|t| &t.address == address)).map(|t| (t.address.clone(), crate::conversation::about(inner, t, &mut self.prompts))).collect();
        let read: Vec<(String, Option<sessions::context::ContextUse>, Option<sessions::input::InputBox>)> = due
            .into_iter()
            .filter_map(|address| match inner.terminals.screen(&address) {
                Ok(screen) => Some((address, sessions::context::read(&screen.text()), sessions::input::read(&screen))),
                Err(e) => {
                    tracing::debug!(terminal = %address, "cannot read an agent's screen for its context use: {}", e.message);
                    None
                }
            })
            .collect();
        let mut state = inner.state();
        for address in &gone {
            self.read_at.remove(address);
            state.live.context.remove(address);
            state.live.input.remove(address);
            state.live.about.remove(address);
        }
        for (address, about) in abouts {
            match about {
                Some(found) => state.live.about.insert(address, found),
                None => state.live.about.remove(&address),
            };
        }
        for (address, context, input) in read {
            match context {
                Some(found) => state.live.context.insert(address.clone(), found),
                None => state.live.context.remove(&address),
            };
            match input {
                Some(found) => state.live.input.insert(address, found),
                None => state.live.input.remove(&address),
            };
        }
        let Ok(all) = state.sessions.list() else { return };
        for session in all.iter().filter(|s| s.state == SessionState::Active) {
            publish(&mut state, session, "session.updated");
        }
    }
}

/// Lists the session's terminals from core when the watcher has not loaded them yet.
pub(crate) fn refresh_if_cold(inner: &Arc<Inner>) {
    ensure_watching(inner);
    if inner.state().live.loaded {
        return;
    }
    match inner.terminals.list(&Labels::new(), false) {
        Ok(terminals) => drop(set_live(&mut inner.state(), terminals)),
        Err(e) => tracing::debug!("cannot list core terminals: {}", e.message),
    }
}

pub(crate) fn resolve(state: &State, reference: &str) -> Result<Session, RpcError> {
    state.sessions.resolve(reference).map_err(store_error)
}

/// The login shell's argv that runs the agent command in it, then stays as an
/// interactive shell when the agent exits (the app's `unix_agent_argv`). The
/// prompt is a separate argument, so no quoting of it is needed.
/// What an agent terminal does when its agent exits: leave the person's shell open (a code session) or end with it (a chat).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AfterAgent {
    Shell,
    Close,
}

/// The argv of an agent terminal that runs `line`, started through `revivable` so herdr-core can bring the agent back
/// through this daemon's `socket`.
pub(crate) fn agent_terminal_argv(inner: &Inner, shell: &str, cwd: &Path, identity: Option<&Identity>, line: &str, prompt: Option<&str>, after: AfterAgent) -> Result<Vec<String>, RpcError> {
    let socket = &inner.options.paths.socket;
    let (line, prompt) = if identity.is_some_and(|identity| identity.wrapper.is_some()) {
        let line = match prompt {
            Some(prompt) => format!("{line} {}", crate::rules::shell_word(prompt)),
            None => line.to_owned(),
        };
        (crate::agent_wrappers::launch(inner, identity, cwd, &line)?, None)
    } else {
        (line.to_owned(), prompt)
    };
    Ok(match after {
        AfterAgent::Shell => agent_argv(shell, &revivable(shell, &line, true, socket), prompt),
        AfterAgent::Close => command_argv(shell, &revivable(shell, &line, false, socket)),
    })
}

/// `line` started through `ktrl hook agent-launch`, which reports `ktrl hook agent-revive` to herdr-core as the
/// terminal's resume command (OSC 7577) and then becomes the agent. A core that loses the terminal (its holder dies,
/// the core stops, the computer restarts) runs that command in its place, and the daemon starts the agent again on the
/// conversation its place holds then (`session.revive`). An agent that exits clears the report, and a kill is final,
/// so only agents that were running come back. The revive names this daemon's `socket`: a lost terminal's environment
/// need not lead `ktrl` to it (a daemon on its own home). Windows keeps the plain line: PowerShell's resume is untested.
fn revivable(shell: &str, line: &str, with_args: bool, socket: &Path) -> String {
    if cfg!(windows) {
        return line.to_owned();
    }
    let Ok(ktrl) = std::env::current_exe() else { return line.to_owned() };
    let launch = [ktrl.to_string_lossy().into_owned(), "hook".into(), "agent-launch".into(), "--socket".into(), socket.to_string_lossy().into_owned(), "--".into()];
    launch.into_iter().chain(agent_body_argv(shell, line, with_args)).map(|word| crate::rules::shell_word(&word)).collect::<Vec<_>>().join(" ")
}

/// The argv that runs an agent's `line` inside its terminal's login shell: the same shell when it reads POSIX, else
/// `/bin/sh`. It is interactive, as the terminal's own shell is, so an agent installed as an alias in the shell's rc
/// file (claude's local install adds one) still starts. `with_args` passes the words after it on to the line.
pub(crate) fn agent_body_argv(shell: &str, line: &str, with_args: bool) -> Vec<String> {
    let name = Path::new(shell).file_name().and_then(|s| s.to_str()).unwrap_or_default();
    let (program, flags) = if matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh") { (shell, "-ic") } else { ("/bin/sh", "-c") };
    let script = if with_args { format!("{line} \"$@\"") } else { line.to_owned() };
    vec![program.to_owned(), flags.to_owned(), script, program.to_owned()]
}

pub(crate) fn agent_argv(shell: &str, agent: &str, prompt: Option<&str>) -> Vec<String> {
    if cfg!(windows) {
        return crate::powershell::agent_argv(shell, agent, prompt);
    }
    posix_agent_argv(shell, agent, prompt)
}

/// A fish single-quoted word: inside one, fish reads only `\\` and `\'` as escapes.
fn fish_quote(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn posix_agent_argv(shell: &str, agent: &str, prompt: Option<&str>) -> Vec<String> {
    let name = Path::new(shell).file_name().and_then(|s| s.to_str()).unwrap_or_default();
    let mut argv: Vec<String> = match name {
        "sh" | "bash" | "zsh" | "dash" | "ksh" => vec![shell.into(), "-lic".into(), format!("{agent} \"$@\"; exec \"$0\" -li"), shell.into()],
        "fish" => vec![shell.into(), "-lic".into(), format!("{agent} $argv; exec {} -li", fish_quote(shell))],
        // Other shells cannot parse the wrapper: sh runs the agent, then the person's shell takes over.
        _ => vec!["/bin/sh".into(), "-lc".into(), format!("{agent} \"$@\"; exec \"$0\" -i"), shell.into()],
    };
    argv.extend(prompt.map(str::to_owned));
    argv
}

/// The login shell's argv that runs `command` and nothing after it: when the command exits, so does the terminal.
/// `agent_argv` keeps a shell open behind the agent; a chat is the agent, so it uses this.
pub(crate) fn command_argv(shell: &str, command: &str) -> Vec<String> {
    if cfg!(windows) {
        return crate::powershell::command_argv(shell, command);
    }
    posix_command_argv(shell, command)
}

fn posix_command_argv(shell: &str, command: &str) -> Vec<String> {
    let name = Path::new(shell).file_name().and_then(|s| s.to_str()).unwrap_or_default();
    match name {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => vec![shell.into(), "-lic".into(), command.into()],
        _ => vec!["/bin/sh".into(), "-lc".into(), command.into()],
    }
}

/// The terminal name an agent command goes by: its program's file name.
pub(crate) fn agent_name(agent: &str) -> String {
    let program = ::workspaces::command::program_word(agent).unwrap_or(DEFAULT_AGENT);
    let base = Path::new(program).file_name().and_then(|s| s.to_str()).unwrap_or(program);
    let name: String = base.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if name.is_empty() { "agent".into() } else { name }
}

/// Gives the session a new token and answers it for the terminals about to start. The previous token stops working.
/// Stores the hash on the current record, not a caller's copy, so a stale `Session` does not bring the old hash back.
pub(crate) fn issue_token(inner: &Arc<Inner>, id: &str) -> Result<String, RpcError> {
    let token = session_token::mint();
    let mut state = inner.state();
    let mut session = state.sessions.get(id).map_err(store_error)?;
    session.token_hash = Some(session_token::hash(&token));
    state.sessions.save(&session).map_err(store_error)?;
    Ok(token)
}

/// Gives the agent `name` of the session a new token for the process that starts now, and answers it. The agent's previous token
/// stops working; the other agents' tokens and the session's stay. The store keeps a row for an agent that no field of the
/// session names, so its token has a place (`SessionStore::set_agent_token`).
pub(crate) fn issue_agent_token(inner: &Inner, session: &str, name: &str) -> Result<String, RpcError> {
    let token = session_token::mint();
    inner.state().sessions.set_agent_token(session, name, &session_token::hash(&token), Timestamp::now()).map_err(store_error)?;
    Ok(token)
}

/// The name of the agent in the variable `KTRLR_AGENT`: the agent's name in the session, which `ktrl` sends in `hello` and
/// every op that addresses an agent takes in `agent`.
pub(crate) const AGENT_ENV: &str = "KTRLR_AGENT";

/// Tells a process where its agent runs, `conversation` or `terminal`, so the person's own hooks can add context for
/// one view only. A documented contract (defaults/AGENTS.md): ktrlr only sets it and never acts on it.
pub(crate) const VIEW_ENV: &str = "KTRLR_VIEW";

pub(crate) fn run_spec(inner: &Inner, session: &Session, token: Option<&str>, name: &str, role: Role, argv: Vec<String>) -> RunSpec {
    let mut spec = RunSpec::new(argv);
    spec.cwd = Some(session.path.clone());
    spec.env.extend(crate::plugin_bindings::session_env(inner, session));
    spec.env.insert("KTRLR_SESSION".into(), format!("{}/{}", inner.machines.machine_id, session.id));
    spec.env.insert(VIEW_ENV.into(), "terminal".into());
    if let Some(token) = token {
        spec.env.insert("KTRLR_TOKEN".into(), token.to_owned());
    }
    // An agent holds a token of its own: it proves which agent of the session calls. A shell has the session's.
    if role == Role::Agent {
        spec.env.insert(AGENT_ENV.into(), name.to_owned());
        match issue_agent_token(inner, &session.id, name) {
            Ok(own) => drop(spec.env.insert("KTRLR_TOKEN".into(), own)),
            Err(e) => tracing::warn!(session = %session.id, agent = name, error = %e.message, "cannot give the agent its own token; it starts with the session's"),
        }
    }
    // ktrlr.space and ktrlr.tab make the app adopt the terminal into a space
    // named for the session, one tab per terminal.
    let labels = [
        (SESSION_LABEL, session.id.clone()),
        (TERMINAL_LABEL, name.to_owned()),
        (ROLE_LABEL, role.as_str().to_owned()),
        (SPACE_LABEL, session.id.clone()),
        (TAB_LABEL, format!("{}:{name}", session.id)),
        (SEEN_LABEL, "0".to_owned()),
    ];
    spec.labels = labels.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    // The caller that opens an agent beside the main one relabels it extra (`open`).
    if role == Role::Agent {
        spec.labels.insert(AGENT_SLOT_LABEL.to_owned(), MAIN_AGENT_SLOT.to_owned());
    }
    spec
}

pub(crate) fn mark(inner: &Arc<Inner>, session: &Session, to: SessionState) -> SessionView {
    let mut next = session.clone();
    next.state = to;
    if to != SessionState::Active {
        next.token_hash = None;
        if let Err(e) = inner.state().sessions.clear_agent_tokens(&next.id) {
            tracing::error!(session = %next.id, error = %e, "cannot drop a session's agent tokens");
        }
    }
    next.updated_at = Timestamp::now();
    let mut state = inner.state();
    if let Err(e) = state.sessions.save(&next) {
        tracing::error!(session = %next.id, error = %e, "cannot save a session");
    }
    tracing::info!(session = %next.id, kind = next.kind.as_str(), from = session.state.as_str(), to = to.as_str(), "session state changed");
    state.live.terminals.remove(&next.id);
    if !to.holds_name() {
        pins::forget_session(&mut state, LOCAL_MACHINE, &next.id);
    }
    publish(&mut state, &next, "session.updated")
}

/// Changes the stored session and publishes it. Terminals, when given, replace the live ones of an active session.
pub(crate) fn update_record(inner: &Arc<Inner>, id: &str, terminals: Option<Vec<Terminal>>, change: impl FnOnce(&mut Session)) -> Result<SessionView, RpcError> {
    let mut state = inner.state();
    let mut session = state.sessions.get(id).map_err(store_error)?;
    change(&mut session);
    session.updated_at = Timestamp::now();
    state.sessions.save(&session).map_err(store_error)?;
    if session.state == SessionState::Active {
        if let Some(terminals) = terminals {
            state.live.terminals.insert(id.to_owned(), terminals);
        }
    } else {
        state.live.terminals.remove(id);
    }
    Ok(publish(&mut state, &session, "session.updated"))
}

/// Sessions a previous daemon left `creating` will never finish: their thread went with it.
pub(crate) fn fail_leftovers(store: &mut sessions::SessionStore) {
    match store.fail_creating(Timestamp::now()) {
        Ok(failed) if !failed.is_empty() => tracing::warn!(sessions = failed.len(), "marked sessions left creating by a previous daemon as failed"),
        Ok(_) => {}
        Err(e) => tracing::error!(error = %e, "cannot mark leftover sessions as failed"),
    }
}

pub(crate) fn login_shell() -> String {
    // On Windows SHELL comes from Git Bash or MSYS, as a POSIX path core cannot start.
    if cfg!(windows) {
        return crate::powershell::find();
    }
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into())
}

/// Starts the agent and the shells the session was launched with, in its checkout.
/// Each terminal's outcome goes to `log`. Answers what failed to start, as `name: error`.
pub(crate) fn spawn_terminals(inner: &Arc<Inner>, session: &Session, prompt: Option<&str>, log: &mut dyn FnMut(String)) -> Vec<String> {
    let token = match issue_token(inner, &session.id) {
        Ok(token) => token,
        Err(e) => return vec![format!("token: {}", e.message)],
    };
    let shell = login_shell();
    let mut specs = Vec::new();
    // An agent in the conversation view runs as the daemon's own process (`conversation::resume`), not in a terminal.
    if let Some(agent) = session.launch.agent.as_ref().filter(|_| AgentView::of(&session.props) != AgentView::Conversation) {
        let identity = crate::conversation::agent_identity(session, agent);
        let identity = identity.as_ref();
        trust_own_checkout(inner, session, identity);
        let wired = wired_agent(inner, identity, agent, log);
        let (line, id) = main_agent_line(inner, session, identity, &wired, |_| false);
        let line = crate::conversation::terminal_launch(inner, identity, &line);
        let argv = match agent_terminal_argv(inner, &shell, Path::new(&session.path), identity, &line, prompt, AfterAgent::Shell) {
            Ok(argv) => argv,
            Err(error) => {
                log(format!("cannot start agent: {}", error.message));
                return vec![format!("agent: {}", error.message)];
            }
        };
        let mut spec = run_spec(inner, session, Some(&token), &crate::conversation::terminal_name(identity, agent), Role::Agent, argv);
        spec.labels.extend(crate::conversation::identity_labels(identity));
        if let Some(id) = &id {
            spec.labels.insert(AGENT_SESSION_LABEL.to_owned(), id.clone());
        }
        if id != session.agent_session_id {
            hold_main_conversation(inner, &session.id, id);
        }
        specs.push(spec);
    }
    specs.extend(session.launch.terminals.iter().map(|name| {
        let argv = session.launch.commands.get(name).map(|command| agent_argv(&shell, command, None)).unwrap_or_default();
        run_spec(inner, session, Some(&token), name, Role::Shell, argv)
    }));
    let mut failed = Vec::new();
    for spec in &specs {
        let name = &spec.labels[TERMINAL_LABEL];
        match crate::agent_launches::run(inner, spec) {
            Ok(_) => log(format!("started terminal {name}")),
            Err(e) => {
                log(format!("cannot start terminal {name}: {}", e.message));
                failed.push(format!("{name}: {}", e.message));
            }
        }
    }
    failed
}

/// Trusts the session's checkout for its agent when the daemon made it (a clone, a copy or a worktree). A copy on write
/// gets a new random path each time, so without this claude, codex and pi ask whether to trust it and the agent waits
/// before its prompt (t-07e5f4uk). A folder the person gave is theirs to trust.
fn trust_own_checkout(inner: &Inner, session: &Session, identity: Option<&Identity>) {
    if session.owned {
        crate::agent_trust::trust_for(inner, identity, Path::new(&session.path));
    }
}

/// The line the session's main terminal agent starts with, and the conversation id its slot holds after it (rule 1 and 2
/// of the resume model, t-c1l39iu1). It continues the slot's conversation when its transcript exists and no running
/// agent holds it. Otherwise it starts a new one without a word: under the slot's id when the agent never wrote it,
/// else under a new id, for an agent that takes its id up front (claude, pi). An agent that picks its own id (codex,
/// ACP) starts as it is until it holds one, since guessing it from the folder could take another agent's.
fn main_agent_line(inner: &Inner, session: &Session, identity: Option<&Identity>, command: &str, held_elsewhere: impl Fn(&str) -> bool) -> (String, Option<String>) {
    let held = session.agent_session_id.as_deref().filter(|id| !held_elsewhere(id));
    if let Some(id) = held {
        if let Some(line) = crate::conversation::resume_line(inner, session, identity, command, id) {
            return (line, Some(id.to_owned()));
        }
        if let Some(line) = crate::conversation::fresh_line(inner, identity, command, id) {
            return (line, Some(id.to_owned()));
        }
    }
    match crate::conversation::launch_line(inner, identity, command) {
        Some((line, id)) => (line, Some(id)),
        None => (command.to_owned(), held.map(str::to_owned)),
    }
}

/// Keeps `id` as the conversation of the session's main agent.
fn hold_main_conversation(inner: &Arc<Inner>, session: &str, id: Option<String>) {
    let Some(id) = id else { return };
    if let Err(e) = update_record(inner, session, None, move |s| s.agent_session_id = Some(id)) {
        tracing::warn!(session, "cannot keep the main agent's conversation id: {}", e.message);
    }
}

/// The agent's command with this machine's `agent_wiring` added, for a process that has no run log.
pub(crate) fn wired(inner: &Arc<Inner>, identity: Option<&Identity>, agent: &str) -> String {
    wired_agent(inner, identity, agent, &mut |_| {})
}

/// The agent's command with this machine's `agent_wiring` added. Wiring that cannot be written starts the agent
/// without it: a session that runs beats one that fails over its extras.
fn wired_agent(inner: &Arc<Inner>, identity: Option<&Identity>, agent: &str, log: &mut dyn FnMut(String)) -> String {
    let registry = inner.agent_drivers.registry();
    let driver = identity.and_then(|i| registry.get(&i.driver));
    let mut wiring = {
        let config = lock(&inner.config);
        let mut wiring = config.agent_wiring.clone();
        if let Some(driver) = driver {
            let explicit = config.agents.settings.get(&driver.name).and_then(|settings| settings.wire);
            if let Some(explicit) = explicit {
                wiring.insert(driver.name.clone(), crate::config::AgentWiring { mcp: explicit.mcp, skills: explicit.skills });
            } else if !wiring.contains_key(&driver.name)
                && let Some(inherited) = registry.bases(&driver.name).find_map(|base| wiring.get(base).copied())
            {
                wiring.insert(driver.name.clone(), inherited);
            }
        }
        wiring
    };
    if let Some(driver) = driver {
        wiring.values_mut().for_each(|wire| {
            wire.mcp &= !driver.mcp.session_args.is_empty();
            wire.skills &= !driver.skills.session_args.is_empty();
        });
    }
    if wiring.is_empty() {
        return agent.to_owned();
    }
    let Ok(ktrl) = std::env::current_exe() else { return agent.to_owned() };
    let skills = crate::skills::shipped_skills(&ktrlr_ops::Catalog::all(), &inner.options.paths.config_home);
    match crate::agent_wiring::wired(agent, driver, &wiring, &crate::agent_wiring::dir(&inner.options.paths.data_home), &ktrl, &skills) {
        Ok(line) => line,
        Err(e) => {
            tracing::warn!(error = %e, "cannot write the agent's ktrl wiring; it starts without it");
            log(format!("started the agent without ktrl wiring: {e}"));
            agent.to_owned()
        }
    }
}

/// The session's terminals from core, once the watcher runs.
pub(crate) fn live_terminals(inner: &Arc<Inner>, session: &Session) -> Vec<Terminal> {
    ensure_watching(inner);
    session_terminals(inner, &session.id, false).unwrap_or_default()
}

/// Core's terminals of the session: those labeled with its id, plus those in its space that no
/// other session claims (`session_of`'s rule, asked of core by label).
fn session_terminals(inner: &Arc<Inner>, session: &str, include_ended: bool) -> Result<Vec<Terminal>, RpcError> {
    let by = |key: &str| Labels::from([(key.to_owned(), session.to_owned())]);
    let mut terminals = inner.terminals.list(&by(SESSION_LABEL), include_ended)?;
    for t in inner.terminals.list(&by(SPACE_LABEL), include_ended)? {
        let unclaimed = t.labels.get(SESSION_LABEL).is_none_or(String::is_empty);
        if unclaimed && !terminals.iter().any(|known| known.address == t.address) {
            terminals.push(t);
        }
    }
    Ok(terminals)
}

/// Starts the session's terminals and publishes it with them. The session must already be stored as active.
fn start_terminals(inner: &Arc<Inner>, session: &Session, prompt: Option<&str>) -> Result<SessionView, RpcError> {
    let failed = spawn_terminals(inner, session, prompt, &mut |_| {});
    let terminals = live_terminals(inner, session);
    let view = {
        let mut state = inner.state();
        // The start may have given the main agent a conversation id: publish the record as stored.
        let session = state.sessions.get(&session.id).unwrap_or_else(|_| session.clone());
        state.live.terminals.insert(session.id.clone(), terminals);
        publish(&mut state, &session, "session.updated")
    };
    if !failed.is_empty() {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("session {} started without some terminals: {}", session.id, failed.join("; ")))
            .hint(format!("stop it with `ktrl session stop {}`, fix the cause, then start it again", session.id)));
    }
    Ok(view)
}

/// The session prop that names the branch its worktree was made on, kept by the first `branch.switch`: after a switch the
/// checked-out branch is no longer the one a delete may remove.
pub(crate) const WORKTREE_BRANCH_PROP: &str = "ktrlr.worktree_branch";

/// The branch a worktree session starts on.
pub(crate) fn worktree_branch(slug: &str, id: &str) -> String {
    format!("ktrlr/{slug}-{id}")
}

/// A worktree the daemon added, found from its folder: a `.git` file, or for a
/// folder deleted by hand or one a failed create left half made, the `<repo>-wt-<id>`
/// name directly in the repos folder with no `.git` folder (a full clone has one).
/// Answers the shared clone and the branch to delete.
pub(crate) fn added_worktree(inner: &Inner, session: &Session) -> Option<(PathBuf, String)> {
    let path = Path::new(&session.path);
    if !session.owned || session.remote.is_empty() {
        return None;
    }
    let id = path.file_name()?.to_str()?.rsplit_once("-wt-").map(|(_, id)| id.to_owned());
    let named_like_one = path.parent() == Some(inner.repos_dir.as_path()) && id.as_ref().is_some_and(|id| id.len() == 6);
    if !worktree::is_worktree(path) && !(named_like_one && !path.join(".git").is_dir()) {
        return None;
    }
    let kept = session.props.get(WORKTREE_BRANCH_PROP).and_then(|b| b.as_str()).map(str::to_owned);
    let branch = kept.or_else(|| git::branch(path)).or_else(|| id.map(|id| worktree_branch(&session.slug, &id)))?;
    Some((worktree::base_dir(&inner.repos_dir, &session.remote), branch))
}

/// Removes a worktree and its branch under the shared clone's lock. When the
/// shared clone is gone, only the worktree folder is left to delete.
pub(crate) fn remove_worktree(runner: &dyn GitRunner, session: &Session, base: &Path, branch: &str) -> Result<bool, RpcError> {
    let base_lock = worktree::lock(base);
    let _held = crate::lock(&base_lock);
    let existed = Path::new(&session.path).exists();
    if base.join("HEAD").is_file() {
        worktree::remove(runner, base, Path::new(&session.path), Some(branch)).map_err(store_error)?;
    } else if existed {
        std::fs::remove_dir_all(&session.path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot remove {}: {e}", session.path)))?;
    }
    Ok(existed)
}

/// Ends every terminal core has for the session. Core ends a terminal with its
/// sub-agents (docs/commands.md, `terminal.kill`); whether it also ends processes
/// the terminal's programs detached is core's own rule, not enforced here.
pub(crate) fn kill_terminals(inner: &Arc<Inner>, session: &Session) -> Result<(), RpcError> {
    let terminals = session_terminals(inner, &session.id, true)?;
    for t in terminals {
        if let Err(e) = inner.terminals.kill(&t.address)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

/// Points a failed create at another remote, so `run.retry` clones that one
/// (Hive's failed create as a retryable draft, t-mgc4fntk). The failed
/// attempt's checkout goes, and the path moves to one named for the new repo
/// (a worktree keeps its id), as a create of that remote would name it.
fn change_failed_remote(inner: &Arc<Inner>, id: &str, remote: &str) -> Result<(), RpcError> {
    let session = resolve(&inner.state(), id)?;
    if session.kind == Kind::Chat || !session.owned || session.remote.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} does not clone a remote, so it has none to change", session.id)));
    }
    if session.state != SessionState::Failed {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is {}: only a failed create can change its remote", session.id, session.state.as_str()))
            .hint("create another session for another remote"));
    }
    refuse_at_risk(&session, false)?;
    let old = PathBuf::from(&session.path);
    let worktree = added_worktree(inner, &session);
    let name = old.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let copied = copied_clone(inner, &session);
    let new_name = match (name.rsplit_once("-wt-"), name.rsplit_once(COPY_INFIX)) {
        (Some((_, wt)), _) if worktree.is_some() => format!("{}-wt-{wt}", remote::repo_name(remote)),
        (_, Some((_, id))) if copied => format!("{}{COPY_INFIX}{id}", remote::repo_name(remote)),
        _ => format!("{}-{}", remote::repo_name(remote), sessions::random_chars(6)),
    };
    let path = inner.repos_dir.join(new_name).to_string_lossy().into_owned();
    if let Some((base, branch)) = &worktree {
        remove_worktree(&SYSTEM, &session, base, branch)?;
    } else if old.exists() && owned_clone_folder(inner, &session) {
        std::fs::remove_dir_all(&old).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot remove the failed checkout {}: {e}; nothing changed", old.display())))?;
    }
    let remote = remote.to_owned();
    update_record(inner, &session.id, None, move |s| {
        s.repo = remote::owner_repo(&remote);
        s.remote = remote;
        s.path = path;
    })?;
    Ok(())
}

fn risk_out(session: &Session, risk: Risk) -> SessionRiskOut {
    SessionRiskOut { session: session.id.clone(), owned: session.owned, risk, reason: None }
}

/// Refuses to touch a checkout the daemon made while it holds work that would be
/// lost, unless `force`. The risk travels in the error's `detail` for clients.
/// Refuses a command that the session's kind does not support (`sessions::KIND_ONLY`).
pub(crate) fn refuse_for_kind(session: &Session, command: &str) -> Result<(), RpcError> {
    if session.kind.allows(command) {
        return Ok(());
    }
    let (what, hint) = match session.kind {
        Kind::Chat => ("a chat, with no checkout", format!("end it with `ktrl session stop {0}` or `ktrl session delete {0}`", session.id)),
        Kind::Code => ("a code session", format!("{command} applies to chats")),
    };
    Err(RpcError::new(ErrorKind::Invalid, format!("session {} is {what}: {command} does not apply to it", session.id)).hint(hint))
}

pub(crate) fn refuse_at_risk(session: &Session, force: bool) -> Result<(), RpcError> {
    if !session.owned || force {
        return Ok(());
    }
    let risk = git::risk(Path::new(&session.path));
    if risk.is_empty() {
        return Ok(());
    }
    let count = |n: usize, one: &str, many: &str| (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }));
    let found: Vec<String> = [count(risk.dirty.len(), "changed file", "changed files"), count(risk.unpushed.len(), "unpushed commit", "unpushed commits")].into_iter().flatten().collect();
    let message = format!("session {} has {}", session.id, found.join(" and "));
    let detail = serde_json::to_value(risk_out(session, risk)).expect("a risk is JSON");
    Err(RpcError::new(ErrorKind::Conflict, message).hint("force it to discard that work, or push or save it first").detail(detail))
}

pub(crate) fn wrong_state(session: &Session) -> RpcError {
    RpcError::new(ErrorKind::Conflict, format!("session {} is {}", session.id, session.state.as_str()))
}

fn stop(inner: &Arc<Inner>, reference: &str) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.state != SessionState::Active {
        return Err(wrong_state(&session));
    }
    let live = live_terminals(inner, &session);
    kill_terminals(inner, &session)?;
    crate::conversation::stop_session(inner, &session.id);
    crate::asks::session_ended(inner, &session.id);
    // A start brings back the main agent and the extras that ran at the stop, each on its own conversation.
    let mut session = session;
    crate::conversation::keep_running_extras(&mut session.props, |name| agent_terminal(&live, name).is_some());
    Ok(mark(inner, &session, SessionState::Stopped))
}

const DEFAULT_END_DELAY_S: u32 = 10;

/// Ends the caller's own session after `delay_s`, so the agent can finish its reply first.
/// The caller is the session its connection proved with `KTRLR_TOKEN`: a plain `KTRLR_SESSION` claim could end someone else's session.
fn end(inner: &Arc<Inner>, caller: Option<&Caller>, delay_s: u32) -> Result<SessionEndOut, RpcError> {
    let Some(caller) = caller else {
        return Err(RpcError::new(ErrorKind::Invalid, "session.end needs the calling session").hint("run it from a session's terminal, where KTRLR_SESSION and KTRLR_TOKEN are set"));
    };
    if !caller.verified {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} is not proved by a valid KTRLR_TOKEN", caller.id))
            .hint("run it from the session's own terminal; a session that was stopped and started again has a new token, so restart the ktrl process"));
    }
    let session = inner.state().sessions.get(&caller.id).map_err(|_| RpcError::new(ErrorKind::Invalid, format!("session {} does not exist", caller.id)))?;
    if session.state != SessionState::Active {
        return Err(wrong_state(&session));
    }
    let id = session.id.clone();
    tracing::info!(session = %id, delay_s, "session.end stops the session after the delay");
    let inner = Arc::downgrade(inner);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(u64::from(delay_s)));
        let Some(inner) = inner.upgrade() else { return };
        match stop(&inner, &id) {
            Ok(_) => {}
            // The session ended another way during the delay.
            Err(e) if e.kind() == ErrorKind::Conflict || e.kind() == ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(session = %id, error = %e.message, "session.end could not stop the session"),
        }
    });
    let ends_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) + i64::from(delay_s) * 1000;
    Ok(SessionEndOut { session: session.id, delay_s, ends_at })
}

pub(crate) fn start(inner: &Arc<Inner>, reference: &str) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.state != SessionState::Stopped {
        return Err(wrong_state(&session));
    }
    if session.kind == Kind::Chat {
        return chats::start(inner, &session);
    }
    if !Path::new(&session.path).is_dir() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the checkout of session {} is gone: {}", session.id, session.path))
            .hint(format!("delete the session with `ktrl session delete {}`", session.id)));
    }
    mark(inner, &session, SessionState::Active);
    let active = Session { state: SessionState::Active, ..session };
    let view = start_terminals(inner, &active, None);
    crate::conversation::resume(inner, &active);
    crate::conversation::restart_extras(inner, &active.id);
    let record = resolve(&inner.state(), &active.id).unwrap_or(active);
    let terminals = live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    view.map(|_| publish(&mut state, &record, "session.updated"))
}

/// `wanted`, or `wanted-2`, `wanted-3`... when a terminal of the session already has the name, or an agent in the
/// conversation view holds it with no terminal: the main agent (`agent_name` of its command) or an extra
/// (`props.conversations`).
fn unique_name(session: &Session, taken: &[Terminal], wanted: &str) -> String {
    let mut names: Vec<&str> = taken.iter().filter(|t| t.is_live()).filter_map(|t| t.labels.get(TERMINAL_LABEL).map(String::as_str)).collect();
    names.extend(session.props.get(CONVERSATIONS_PROP).and_then(Value::as_object).into_iter().flat_map(|m| m.keys().map(String::as_str)));
    let command = session.launch.agent.as_deref().unwrap_or(DEFAULT_AGENT);
    let main = crate::conversation::terminal_name(crate::conversation::agent_identity(session, command).as_ref(), command);
    if AgentView::of(&session.props) == AgentView::Conversation {
        names.push(&main);
    }
    if !names.contains(&wanted) {
        return wanted.to_owned();
    }
    (2..).map(|n| format!("{wanted}-{n}")).find(|candidate| !names.contains(&candidate.as_str())).expect("an unbounded range has a free name")
}

/// Whether a running agent of the session holds conversation `id`: an extra agent terminal launched on it, or the main
/// agent (in its terminal or in the conversation view) when it runs. A second process on one conversation would write
/// over the first one's transcript.
fn holds_conversation(session: &Session, taken: &[Terminal], main_runs: bool, id: &str) -> bool {
    let extra = taken.iter().any(|t| t.is_live() && t.labels.get(AGENT_SESSION_LABEL).is_some_and(|held| held == id));
    extra || (main_runs && session.agent_session_id.as_deref() == Some(id))
}

fn open(inner: &Arc<Inner>, input: &SessionOpenIn) -> Result<SessionOpenOut, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    if !matches!(session.state, SessionState::Active | SessionState::Stopped) {
        return Err(wrong_state(&session));
    }
    if !Path::new(&session.path).is_dir() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the checkout of session {} is gone: {}", session.id, session.path))
            .hint(format!("delete the session with `ktrl session delete {}`", session.id)));
    }
    let taken = live_terminals(inner, &session);
    let terminal = input.terminal.as_str();
    // A conversation that a conversation view runs already is shown there, not started a second time.
    if let Some(slot) = input.resume.as_deref().filter(|_| terminal == "agent" && input.argv.is_empty()).and_then(|id| crate::conversation::history::conversation_view_holding(inner, &session, id)) {
        let view = publish(&mut inner.state(), &session, "session.updated");
        let agent = slot.clone().or_else(|| sessions::agents::main_agent_name(&session));
        return Ok(SessionOpenOut { session: view, terminal: None, conversation: Some(OpenedConversation { terminal: slot }), agent });
    }
    // A second agent is an extra only beside a main agent that runs, in its terminal or its conversation. A main agent
    // left in the conversation view with nothing running it (a stop, a daemon restart) opens again, in that view
    // whatever agents.open_in says: otherwise every reopen added a claude-2 (t-l1iw411l).
    let main_in_conversation = AgentView::of(&session.props) == AgentView::Conversation;
    // A chat runs its workspace's command as its one main agent; a past conversation resumed in it is an extra tab beside
    // it, run by the bare program.
    let chat_resume = session.kind == Kind::Chat && input.argv.is_empty() && terminal == "agent" && input.resume.is_some();
    let (session_agent, session_identity) = match session.kind {
        Kind::Chat if chat_resume => {
            let command = chats::command(inner, &session)?;
            let identity = crate::conversation::identity_of(&command);
            (crate::conversation::terminal_name(identity.as_ref(), &command).to_lowercase(), identity)
        }
        _ => {
            let command = session.launch.agent.clone().unwrap_or_else(|| DEFAULT_AGENT.to_owned());
            let identity = crate::conversation::agent_identity(&session, &command);
            (command, identity)
        }
    };
    let session_agent = session_agent.as_str();
    let agents = lock(&inner.config).agents.clone();
    let same_agent = |command: &str, identity: &Option<Identity>| match (identity, &session_identity) {
        (Some(theirs), Some(own)) => theirs.driver == own.driver,
        _ => crate::conversation::program(command) == crate::conversation::program(session_agent),
    };
    // The main slot runs the session's own agent: another program (a codex conversation resumed in a claude session)
    // is always an extra beside it. Naming the session's own program keeps the session's line and its flags.
    let chosen = input
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|a| input.argv.is_empty() && terminal == "agent" && !a.is_empty())
        .map(|a| crate::conversation::resolve_agent(inner, &agents, a))
        .transpose()?
        .filter(|(command, identity)| !same_agent(command, identity));
    let other_program = chosen.is_some();
    let extra_agent = chat_resume || other_program || main_agent(&taken).is_some() || (main_in_conversation && crate::conversation::main_runs(inner, &session.id));
    let (agent, identity) = match &chosen {
        Some((command, identity)) => (command.as_str(), identity.as_ref()),
        None => (session_agent, session_identity.as_ref()),
    };
    let in_conversation = crate::conversation::opens_in_conversation(inner, identity) || (main_in_conversation && !extra_agent);
    if input.argv.is_empty() && terminal == "agent" && (session.kind.allows("session.open:agent") || chat_resume) && in_conversation {
        let resume = input.resume.as_deref().filter(|id| !holds_conversation(&session, &taken, main_agent(&taken).is_some() || crate::conversation::main_runs(inner, &session.id), id));
        return open_in_conversation(inner, &session, &taken, extra_agent, agent, identity, resume);
    }
    let mut launch_id = None;
    let mut labeled = None;
    let (name, role, argv) = if !input.argv.is_empty() {
        let role = input.role.map_or(Role::Shell, |r| if r == OpenRole::Agent { Role::Agent } else { Role::Shell });
        // Its own command line says what an agent started from argv runs, else its name, which is its program's.
        let line = input.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()).map_or_else(|| crate::conversation::terminal_program(terminal), str::to_owned);
        labeled = (role == Role::Agent).then(|| crate::conversation::identity_of(&line)).flatten();
        (unique_name(&session, &taken, terminal), role, input.argv.clone())
    } else {
        let (name, implied, argv) = match terminal {
            "agent" if !session.kind.allows("session.open:agent") && !chat_resume => {
                return Err(RpcError::new(ErrorKind::Invalid, format!("chat {} runs its workspace's command; session.start starts it", session.id)));
            }
            "agent" => {
                trust_own_checkout(inner, &session, identity);
                labeled = identity.cloned();
                // A chat's agent takes its tools from its workspace; a session's takes ktrl's wiring at each start.
                let wired = if session.kind == Kind::Code { wired(inner, identity, agent) } else { agent.to_owned() };
                let resumed = input.resume.as_deref().filter(|id| !holds_conversation(&session, &taken, extra_agent, id)).and_then(|id| {
                    let line = crate::conversation::resume_line(inner, &session, identity, &wired, id)?;
                    // The chat's own program resumes through the workspace's command, which carries its MCP config.
                    let own = (chat_resume && !other_program).then(|| chats::agent_line(inner, &session, id, true).ok()).flatten().filter(|(_, named)| *named);
                    Some((own.map_or(line, |(line, _)| line), id.to_owned()))
                });
                // Beside a running agent it is a new extra; otherwise it is the main agent, which continues its slot.
                let line = match resumed.or_else(|| extra_agent.then(|| crate::conversation::launch_line(inner, identity, &wired)).flatten()) {
                    Some((line, id)) => {
                        launch_id = Some(id);
                        line
                    }
                    None if extra_agent => wired,
                    None => {
                        let (line, id) = main_agent_line(inner, &session, identity, &wired, |id| holds_conversation(&session, &taken, false, id));
                        launch_id = id;
                        line
                    }
                };
                let after = if session.kind == Kind::Chat { AfterAgent::Close } else { AfterAgent::Shell };
                let name = crate::conversation::terminal_name(identity, agent);
                let line = crate::conversation::terminal_launch(inner, identity, &line);
                (name, Role::Agent, agent_terminal_argv(inner, &login_shell(), Path::new(&session.path), identity, &line, None, after)?)
            }
            "shell" => (DEFAULT_SHELL.to_owned(), Role::Shell, Vec::new()),
            launch if session.launch.terminals.iter().any(|t| t == launch) => (launch.to_owned(), Role::Shell, Vec::new()),
            other => {
                return Err(RpcError::new(ErrorKind::NotFound, format!("session {} has no launch terminal {other:?}", session.id))
                    .hint("use agent, shell, or the name of a terminal the session was created with"));
            }
        };
        let role = input.role.map_or(implied, |r| if r == OpenRole::Agent { Role::Agent } else { Role::Shell });
        (unique_name(&session, &taken, &name), role, argv)
    };
    let was_stopped = session.state == SessionState::Stopped;
    let active = Session { state: SessionState::Active, ..session.clone() };
    if was_stopped {
        mark(inner, &session, SessionState::Active);
    }
    let token = if was_stopped {
        match issue_token(inner, &active.id) {
            Ok(token) => Some(token),
            Err(e) => {
                mark(inner, &active, SessionState::Stopped);
                return Err(e);
            }
        }
    } else {
        None
    };
    let mut spec = run_spec(inner, &active, token.as_deref(), &name, role, argv);
    if role == Role::Agent && extra_agent {
        spec.labels.insert(AGENT_SLOT_LABEL.to_owned(), EXTRA_AGENT_SLOT.to_owned());
    }
    if role == Role::Agent {
        spec.labels.extend(crate::conversation::identity_labels(labeled.as_ref()));
    }
    if let Some(id) = launch_id.filter(|_| role == Role::Agent) {
        if extra_agent {
            crate::conversation::hold_extra_conversation(inner, &active.id, &name, &id);
        } else if input.argv.is_empty() && session.agent_session_id.as_deref() != Some(id.as_str()) {
            hold_main_conversation(inner, &active.id, Some(id.clone()));
        }
        spec.labels.insert(AGENT_SESSION_LABEL.to_owned(), id);
    }
    let command = if input.argv.is_empty() { (chosen.is_some() || chat_resume).then_some(agent) } else { input.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) };
    if let Some(agent) = command.filter(|_| role == Role::Agent) {
        spec.labels.insert(AGENT_COMMAND_LABEL.to_owned(), agent.to_owned());
    }
    if let Some(tab) = &input.tab {
        spec.labels.insert("ktrlr.tab".into(), tab.clone());
    }
    spec.size = input.size.map(|s| (s.cols, s.rows));
    let address = match crate::agent_launches::run(inner, &spec) {
        Ok(address) => address,
        Err(e) => {
            if was_stopped {
                mark(inner, &active, SessionState::Stopped);
            }
            return Err(e);
        }
    };
    let terminals = live_terminals(inner, &active);
    let mut state = inner.state();
    let active = state.sessions.get(&active.id).unwrap_or(active);
    state.live.terminals.insert(active.id.clone(), terminals);
    Ok(SessionOpenOut { session: publish(&mut state, &active, "session.updated"), terminal: Some(address), conversation: None, agent: (role == Role::Agent).then_some(name) })
}

/// `session.revive`: the argv that brings back the agent of the caller's agent terminal, which herdr-core lost and now
/// runs again in place through `ktrl hook agent-revive` (`revivable`). It continues the conversation the terminal's
/// place holds now, so it follows `/clear`, a codex thread named after the launch and `session.switch`: the main
/// agent through `main_agent_line` as `session.start` does, an extra on the id its terminal carries, a chat through its
/// workspace's command. A stopped session refuses: its terminals were killed, so core brings none of them back.
fn revive(inner: &Arc<Inner>, caller: Option<&Caller>, input: &SessionReviveIn) -> Result<SessionReviveOut, RpcError> {
    let Some(caller) = caller else {
        return Err(RpcError::new(ErrorKind::Invalid, "session.revive needs the calling session").hint("run it in the session's agent terminal, where KTRLR_SESSION is set"));
    };
    let session = resolve(&inner.state(), &caller.id)?;
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is {}: its agent stays stopped", session.id, session.state.as_str())));
    }
    let short = |address: &str| address.rsplit('/').next().unwrap_or(address).to_owned();
    let live = live_terminals(inner, &session);
    let is_agent = |t: &Terminal| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str());
    let by_name = input.terminal.as_deref().is_none_or(|t| t.trim().is_empty());
    let (wanted, terminal) = if by_name {
        let named = crate::agent_address::resolve(inner, Some(caller), &session.id, input.agent.as_deref())?.name;
        let Some(name) = named.or_else(|| sessions::agents::main_agent_name(&session)) else {
            return Err(RpcError::new(ErrorKind::Invalid, "terminal is missing").hint("run it in the agent's terminal, where KTRLR_AGENT and HC_TERMINAL_ID are set"));
        };
        let found = live.iter().find(|t| is_agent(t) && t.labels.get(TERMINAL_LABEL).is_some_and(|n| *n == name));
        (name, found)
    } else {
        let wanted = input.terminal.as_deref().unwrap_or_default().to_owned();
        let found = live.iter().find(|t| is_agent(t) && short(&t.address) == short(&wanted));
        (wanted, found)
    };
    let Some(terminal) = terminal else {
        return Err(RpcError::new(ErrorKind::NotFound, format!("session {} has no running agent terminal {wanted}", session.id)));
    };
    let name = terminal.labels.get(TERMINAL_LABEL).cloned().unwrap_or_default();
    let extra = terminal.labels.get(AGENT_SLOT_LABEL).is_some_and(|s| s == EXTRA_AGENT_SLOT);
    let held_elsewhere = |id: &str| live.iter().any(|t| t.address != terminal.address && is_agent(t) && t.labels.get(AGENT_SESSION_LABEL).is_some_and(|held| held == id));
    let (line, id, identity) = match session.kind {
        Kind::Chat if !extra => {
            let (line, id, identity) = chats::revive_line(inner, &session)?;
            (line, id, identity)
        }
        _ if !extra && AgentView::of(&session.props) == AgentView::Conversation => {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} runs in the conversation view", session.id)));
        }
        _ => {
            let own = terminal.labels.get(AGENT_COMMAND_LABEL).cloned();
            let agent = own.clone().or_else(|| session.launch.agent.clone()).unwrap_or_else(|| DEFAULT_AGENT.to_owned());
            let labeled = own.is_some() || terminal.labels.contains_key(AGENT_DRIVER_LABEL);
            let identity = if labeled { crate::conversation::terminal_identity(terminal) } else { crate::conversation::agent_identity(&session, &agent) };
            let held = terminal.labels.get(AGENT_SESSION_LABEL).filter(|id| !held_elsewhere(id));
            let (line, id) = match held {
                Some(id) if extra => {
                    let resumed = crate::conversation::resume_line(inner, &session, identity.as_ref(), &agent, id);
                    let line = resumed.or_else(|| crate::conversation::fresh_line(inner, identity.as_ref(), &agent, id)).unwrap_or_else(|| agent.clone());
                    (line, Some(id.clone()))
                }
                None if extra => (agent, None),
                _ => main_agent_line(inner, &session, identity.as_ref(), &wired(inner, identity.as_ref(), &agent), held_elsewhere),
            };
            (line, id, identity)
        }
    };
    if let Some(id) = &id {
        if let Err(e) = inner.terminals.label(&terminal.address, &Labels::from([(AGENT_SESSION_LABEL.to_owned(), id.clone())])) {
            tracing::warn!(terminal = %terminal.address, "cannot label the revived agent terminal with its conversation: {}", e.message);
        }
        if !extra && session.agent_session_id.as_deref() != Some(id.as_str()) {
            hold_main_conversation(inner, &session.id, Some(id.clone()));
        }
    }
    tracing::info!(session = %session.id, terminal = %name, "herdr-core brought back a lost agent terminal: its agent starts again");
    let line = crate::conversation::terminal_launch(inner, identity.as_ref(), &line);
    let line = crate::agent_wrappers::launch(inner, identity.as_ref(), Path::new(&session.path), &line)?;
    Ok(SessionReviveOut { session: session.id, terminal: name, argv: agent_body_argv(&login_shell(), &line, false), agent_session_id: id })
}

/// `session.open` of an agent whose program `agents.open_in` opens in the conversation view: no terminal starts, and the
/// agent runs as the daemon's own process, as the session's main agent or, beside a running one, as an extra.
fn open_in_conversation(
    inner: &Arc<Inner>,
    session: &Session,
    taken: &[Terminal],
    extra_agent: bool,
    agent: &str,
    identity: Option<&Identity>,
    resume: Option<&str>,
) -> Result<SessionOpenOut, RpcError> {
    let name = extra_agent.then(|| unique_name(session, taken, &crate::conversation::terminal_name(identity, agent)));
    crate::conversation::place_new(inner, &session.id, name.as_deref(), agent, identity)?;
    match (resume, &name) {
        (Some(id), Some(name)) => crate::conversation::hold_extra_conversation(inner, &session.id, name, id),
        (Some(id), None) if session.agent_session_id.as_deref() != Some(id) => hold_main_conversation(inner, &session.id, Some(id.to_owned())),
        _ => {}
    }
    let session = resolve(&inner.state(), &session.id)?;
    let active = Session { state: SessionState::Active, ..session.clone() };
    if session.state == SessionState::Stopped {
        mark(inner, &session, SessionState::Active);
    }
    crate::conversation::start_new(inner, &active.id, name.as_deref(), None)?;
    let terminals = live_terminals(inner, &active);
    let mut state = inner.state();
    state.live.terminals.insert(active.id.clone(), terminals);
    let view = publish(&mut state, &active, "session.updated");
    let agent = name.clone().or_else(|| sessions::agents::main_agent_name(&session)).unwrap_or_else(|| crate::conversation::terminal_name(identity, agent));
    Ok(SessionOpenOut { session: view, terminal: None, conversation: Some(OpenedConversation { terminal: name }), agent: Some(agent) })
}

fn risk(inner: &Arc<Inner>, reference: &str) -> Result<SessionRiskOut, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.kind == Kind::Chat {
        let reason = "a chat has no checkout: a delete forgets the session and keeps its workspace folder".to_owned();
        return Ok(SessionRiskOut { session: session.id, owned: false, risk: Risk::default(), reason: Some(reason) });
    }
    let risk = git::risk(Path::new(&session.path));
    Ok(risk_out(&session, risk))
}

/// Whether the folder is one the daemon may delete: a clone it made under its own repos folder.
/// What a full clone copied on write is named: `<repo>-cow-<id>`.
pub(crate) const COPY_INFIX: &str = "-cow-";

/// A full clone copied on write from the cache (`copy_on_write.full`), told by its name under the repos folder. Recycle
/// deletes one instead of keeping it for the next session: a new copy takes seconds, and an idle copy that has
/// moved away from the cache only holds disk.
pub(crate) fn copied_clone(inner: &Inner, session: &Session) -> bool {
    let path = Path::new(&session.path);
    let named_like_one = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.rsplit_once(COPY_INFIX)).is_some_and(|(_, id)| id.len() == 6);
    session.owned && !session.remote.is_empty() && named_like_one && path.parent() == Some(inner.repos_dir.as_path())
}

pub(crate) fn owned_clone_folder(inner: &Inner, session: &Session) -> bool {
    let path = Path::new(&session.path);
    session.owned && path != inner.repos_dir && path.starts_with(&inner.repos_dir)
}

pub(crate) fn delete_session(inner: &Arc<Inner>, reference: &str) -> Result<SessionDeleteOut, RpcError> {
    delete(inner, reference, false)
}

fn delete(inner: &Arc<Inner>, reference: &str, force: bool) -> Result<SessionDeleteOut, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.state == SessionState::Creating {
        let run = view(&inner.state(), &session).run_id;
        let hint = run.map_or_else(|| "wait for it to end".to_owned(), |run| format!("cancel its run first: `ktrl run cancel {run}`"));
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is still being created", session.id)).hint(hint));
    }
    crate::conversation::forget(inner, &session.id);
    crate::asks::session_ended(inner, &session.id);
    crate::conversation::delete_attachments(inner, &session.id);
    if session.kind == Kind::Chat {
        chats::delete(inner, &session)?;
        return Ok(SessionDeleteOut { id: session.id, removed: false });
    }
    refuse_at_risk(&session, force)?;
    kill_terminals(inner, &session)?;
    let removed = match added_worktree(inner, &session) {
        Some((base, branch)) => remove_worktree(&SYSTEM, &session, &base, &branch)?,
        None if owned_clone_folder(inner, &session) => {
            let path = Path::new(&session.path);
            let existed = path.exists();
            if existed {
                std::fs::remove_dir_all(path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot remove {}: {e}", session.path)))?;
            }
            existed
        }
        None => false,
    };
    let mut state = inner.state();
    state.sessions.delete(&session.id).map_err(store_error)?;
    state.live.terminals.remove(&session.id);
    state.live.published.remove(&session.id);
    pins::forget_session(&mut state, LOCAL_MACHINE, &session.id);
    crate::reviews::forget_session(&mut state, &session.id);
    state.hub.publish(Topic::Sessions, "session.deleted", serde_json::json!({ "id": session.id }));
    tracing::info!(session = %session.id, removed_folder = removed, "session deleted");
    Ok(SessionDeleteOut { id: session.id, removed })
}

/// The session `session.show` names: the given one, else the caller's own, else the one whose checkout holds `cwd`.
/// A read needs no proof, so an unverified `KTRLR_SESSION` claim is enough here; `session.end` asks for the token.
fn shown_session(state: &State, caller: Option<&Caller>, input: &ktrlr_ops::agent::sessions::SessionShowIn) -> Result<Session, RpcError> {
    if let Some(reference) = &input.session {
        return resolve(state, reference);
    }
    if let Some(caller) = caller.filter(|c| c.foreign_machine.is_none()) {
        return resolve(state, &caller.id);
    }
    let Some(cwd) = &input.cwd else {
        return Err(RpcError::new(ErrorKind::Invalid, "name a session: this caller runs in no session").hint("ktrl session show <session>"));
    };
    session_at(&state.sessions.list().map_err(store_error)?, Path::new(cwd))
        .ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("no session's checkout holds {cwd}")).hint("ktrl session show <session>"))
}

/// The session whose checkout holds `folder`, the deepest one when checkouts nest (a worktree under its clone).
/// Only active and stopped sessions: a recycled clone's folder belongs to whatever takes it next.
pub(crate) fn session_at(sessions: &[Session], folder: &Path) -> Option<Session> {
    let folder = dunce::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    sessions
        .iter()
        .filter(|s| matches!(s.state, SessionState::Active | SessionState::Stopped) && s.kind != Kind::Chat && !s.path.is_empty())
        .filter_map(|s| {
            let path = dunce::canonicalize(&s.path).ok()?;
            folder.starts_with(&path).then(|| (path.components().count(), s))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, s)| s.clone())
}

/// The session and the address of its named terminal (its agent by default),
/// from a fresh core listing.
pub(crate) fn target(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<(String, String, String, Role), RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let terminals = session_terminals(inner, &session.id, false)?;
    let view = SessionView::new(session, None, terminals.iter().map(session_terminal).collect());
    let found = view.terminal(terminal).ok_or_else(|| {
        let what = terminal.map_or_else(|| "no terminal".to_owned(), |t| format!("no terminal {t:?}"));
        RpcError::new(ErrorKind::NotFound, format!("session {} has {what}", view.session.id))
    })?;
    Ok((view.session.id.clone(), found.name.clone(), found.address.clone(), found.role))
}

fn prune(inner: &Arc<Inner>, input: ktrlr_ops::agent::sessions::SessionPruneIn) -> Result<SessionPruneOut, RpcError> {
    use ktrlr_ops::core::tasks::{DEFAULT_PRUNE_AGE, parse_age};
    let age = parse_age(input.older_than.as_deref().unwrap_or(DEFAULT_PRUNE_AGE))?;
    let cutoff = Timestamp::now().0.saturating_sub(i64::try_from(age).unwrap_or(i64::MAX).saturating_mul(1_000_000_000));
    let states = if input.state.is_empty() { vec![PruneState::Recycled] } else { input.state };
    let wanted = |state: SessionState| {
        states.iter().any(|s| matches!((s, state), (PruneState::Recycled, SessionState::Recycled) | (PruneState::Failed, SessionState::Failed) | (PruneState::Corrupted, SessionState::Corrupted)))
    };
    let all = inner.state().sessions.list().map_err(store_error)?;
    let ids: Vec<String> = all.into_iter().filter(|s| wanted(s.state) && s.updated_at.0 < cutoff).map(|s| s.id).collect();
    if input.dry_run {
        return Ok(SessionPruneOut { deleted: ids, skipped: Vec::new(), dry_run: true });
    }
    let (mut deleted, mut skipped) = (Vec::new(), Vec::new());
    for id in ids {
        match delete(inner, &id, false) {
            Ok(_) => deleted.push(id),
            Err(e) => skipped.push(PruneSkip { id, error: e.message }),
        }
    }
    Ok(SessionPruneOut { deleted, skipped, dry_run: false })
}

pub(crate) fn wants(filter: StateFilter, state: SessionState) -> bool {
    match filter {
        StateFilter::All => true,
        StateFilter::Active => state == SessionState::Active,
        StateFilter::Stopped => state == SessionState::Stopped,
        StateFilter::Recycled => state == SessionState::Recycled,
        StateFilter::Corrupted => state == SessionState::Corrupted,
        StateFilter::Creating => state == SessionState::Creating,
        StateFilter::Failed => state == SessionState::Failed,
    }
}

/// The config and the session list are read under their locks; the folder scan runs after both are released.
fn list_repos(inner: &Inner, machine: Option<&str>) -> Result<RepoListOut, RpcError> {
    let config = lock(&inner.config).clone();
    let stored = inner.state().sessions.list().map_err(store_error)?;
    let roots: Vec<PathBuf> = config.workspaces.iter().map(|r| expand_home(r)).collect();
    let scan = discover::scan_roots(&roots);
    for (root, error) in &scan.unreadable {
        tracing::warn!(root = %root.display(), %error, "workspace skipped");
    }
    let configured = config.repos.iter().map(|r| discover::config_repo(&r.remote, r.path.as_deref().map(|p| expand_home(p).to_string_lossy().into_owned()))).collect();
    let mut repos = discover::merge(configured, scan.repos, &stored);
    repos.retain(|r| machine.is_none_or(|m| r.machine == m));
    Ok(RepoListOut { repos, machines: Vec::new() })
}

/// The repository's main folder on this machine, where a rule's `copy` reads from: the folder of its `repos` entry, else a checkout under `workspaces`.
/// A checkout of a session is not it: the daemon resets those.
pub(crate) fn main_folder(inner: &Inner, remote: &str) -> Option<PathBuf> {
    folder_where(inner, |r| remote::equivalent(r, remote))
}

/// The main folder on this machine of the repository a `repo/<owner>/<name>` scope names, as `main_folder` finds it.
pub(crate) fn repo_folder(inner: &Inner, owner_repo: &str) -> Option<PathBuf> {
    folder_where(inner, |r| remote::owner_repo(r).eq_ignore_ascii_case(owner_repo))
}

fn folder_where(inner: &Inner, matches: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let config = lock(&inner.config).clone();
    let configured = config.repos.iter().filter(|r| matches(&r.remote)).filter_map(|r| r.path.as_deref()).map(expand_home).find(|p| p.is_dir());
    configured.or_else(|| {
        let roots: Vec<PathBuf> = config.workspaces.iter().map(|r| expand_home(r)).collect();
        discover::scan_roots(&roots).repos.into_iter().filter(|r| matches(&r.remote)).filter_map(|r| r.path).map(PathBuf::from).find(|p| p.is_dir())
    })
}

pub fn session_handlers(router: &mut Router) {
    router.bind_free::<RepoList>(|inner, _, input| list_repos(inner, input.machine.as_deref()));
    router.bind_free::<RepoInfo>(|_, _, input| crate::repo_info::read(input));
    router.bind_free::<RepoStatus>(|_, _, input| crate::repo_changes::status(input));
    router.bind_free::<RepoDiff>(|_, _, input| crate::repo_changes::diff(input));
    router.bind_free::<RepoCommit>(|_, _, input| crate::repo_changes::commit(input));

    router.bind_free::<SessionCreate>(|inner, _, input| session_runs::create(inner, input));

    router.bind_free::<SessionList>(|inner, _, input| {
        refresh_if_cold(inner);
        let state = inner.state();
        let all = state.sessions.list().map_err(store_error)?;
        let sessions = all
            .iter()
            .filter(|s| {
                input.state.map_or(s.state.holds_name(), |filter| wants(filter, s.state))
                    && input.repo.as_ref().is_none_or(|r| s.repo.eq_ignore_ascii_case(r))
                    && sessions::tags::has_all(&s.tags, &input.tags)
            })
            .map(|s| view(&state, s))
            .collect();
        Ok(SessionListOut { sessions, machines: Vec::new() })
    });

    router.bind_free::<SessionShow>(|inner, caller, input| {
        refresh_if_cold(inner);
        let state = inner.state();
        let session = shown_session(&state, caller, &input)?;
        Ok(view(&state, &session))
    });

    router.bind_free::<SessionUpdate>(|inner, _, input| {
        if let Some(remote) = input.remote.as_deref() {
            change_failed_remote(inner, &input.id, remote.trim())?;
        }
        let mut state = inner.state();
        let updated = state
            .sessions
            .update(&input.id, input.name.as_deref(), &input.props.unwrap_or_default(), &TagChanges { add: input.add_tags, remove: input.remove_tags }, Timestamp::now())
            .map_err(store_error)?;
        Ok(publish(&mut state, &updated, "session.updated"))
    });

    router.bind_free::<SessionStop>(|inner, _, input| stop(inner, &input.session));

    router.bind_free::<SessionEnd>(|inner, caller, input| end(inner, caller, input.delay_s.unwrap_or(DEFAULT_END_DELAY_S)));

    router.bind_free::<SessionStart>(|inner, _, input| start(inner, &input.session));
    router.bind_free::<SessionRevive>(|inner, caller, input| revive(inner, caller, &input));

    router.bind_free::<SessionOpen>(|inner, _, input| open(inner, &input));

    router.bind_free::<SessionRisk>(|inner, _, input| risk(inner, &input.session));

    router.bind_free::<SessionRecycle>(|inner, _, input| session_runs::recycle(inner, &input.session, input.force));

    router.bind_free::<SessionDelete>(|inner, _, input| delete(inner, &input.session, input.force));

    router.bind_free::<SessionRead>(|inner, caller, input| {
        let lines = input.lines.unwrap_or(DEFAULT_LINES);
        let (terminal, conversation) = crate::agent_address::terminal_target(inner, caller, &input.session, input.agent.as_deref(), input.terminal.as_deref())?;
        if let Some(read) = crate::conversation::read::read(inner, &input.session, conversation.as_deref(), lines)? {
            return Ok(read);
        }
        let (session, terminal, address, role) = target(inner, &input.session, terminal.as_deref())?;
        let read = inner.terminals.read(&address, lines)?;
        let input = if role == Role::Agent { sessions::input::read(&inner.terminals.screen(&address)?) } else { None };
        Ok(SessionReadOut { session, terminal, address, text: read.text, complete: read.complete, input })
    });

    router.bind_free::<SessionPrune>(|inner, _, input| prune(inner, input));

    router.bind_free::<SessionWait>(|inner, _, input| crate::machines::session_wait(inner, input));

    router.bind_free::<SessionSend>(|inner, caller, input| {
        let (terminal, conversation) = crate::agent_address::terminal_target(inner, caller, &input.session, input.agent.as_deref(), input.terminal.as_deref())?;
        let terminal = terminal.as_deref();
        let delivered = match &input.text {
            Some(text) => crate::conversation::deliver(inner, &input.session, conversation.as_deref(), text, &input.options)?,
            None => crate::conversation::deliver_keys(inner, &input.session, conversation.as_deref(), &input.keys)?,
        };
        if let Some(out) = delivered {
            return Ok(out);
        }
        let (_, _, address, _) = target(inner, &input.session, terminal)?;
        match &input.text {
            Some(text) => {
                let result = send_text(inner.terminals.as_ref(), &address, text, &input.options)?;
                Ok(sent(&address, result.turn, result.status))
            }
            None => {
                let keys: Vec<&str> = input.keys.iter().map(String::as_str).collect();
                let result = inner.terminals.keys(&address, &keys)?;
                Ok(sent(&address, result.turn, result.status))
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_change_is_published_once_and_a_first_reading_only_sets_the_baseline() {
        let mut state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), runs::RunStore::open_in_memory().unwrap());
        let sub = state.hub.subscribe(Vec::new(), 16);
        diff_changed(&mut state, "s-1", "a".into());
        diff_changed(&mut state, "s-1", "a".into());
        diff_changed(&mut state, "s-1", "b".into());
        diff_changed(&mut state, "s-1", "b".into());
        let kinds: Vec<Value> = std::iter::from_fn(|| sub.rx.try_recv().ok()).map(|line| line["params"].clone()).collect();
        assert_eq!(kinds.len(), 1, "{kinds:?}");
        assert_eq!((kinds[0]["type"].as_str(), kinds[0]["data"]["session"].as_str(), kinds[0]["data"]["machine"].as_str()), (Some("diff.changed"), Some("s-1"), Some("local")));
    }

    fn terminal(address: &str, labels: &[(&str, &str)]) -> Terminal {
        serde_json::from_value(serde_json::json!({"address": address, "state": "live", "labels": labels.iter().copied().collect::<BTreeMap<_, _>>()})).unwrap()
    }

    #[test]
    fn a_view_lists_the_agent_rows_with_their_terminals_and_the_running_agents_that_have_no_row() {
        let mut state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), runs::RunStore::open_in_memory().unwrap());
        let mut session = sessions::new_session("s-1".into(), "one".into(), "/w".into(), String::new(), false, Default::default(), Timestamp(1));
        session.launch.identity = Some(Identity::of("claude"));
        session.props.insert("conversations".into(), serde_json::json!({"pi": {"view": "conversation", "agent_session_id": "pi-id", "driver": "pi"}}));
        session.updated_at = Timestamp(2);
        state.sessions.save(&session).unwrap();
        let claude = terminal("t1", &[(ROLE_LABEL, "agent"), (TERMINAL_LABEL, "claude")]);
        let codex = terminal("t2", &[(ROLE_LABEL, "agent"), (TERMINAL_LABEL, "codex"), (AGENT_DRIVER_LABEL, "codex"), (AGENT_SESSION_LABEL, "codex-id")]);
        let shell = terminal("t3", &[(ROLE_LABEL, "shell"), (TERMINAL_LABEL, "shell")]);
        state.live.terminals.insert("s-1".into(), vec![claude, codex, shell]);

        let agents = view(&state, &session).agents;
        let shown: Vec<_> = agents.iter().map(|a| (a.name.as_str(), a.driver.as_deref(), a.view.as_str(), a.state, a.conversation.as_deref(), a.terminal.as_deref())).collect();
        assert_eq!(
            shown,
            [
                ("claude", Some("claude"), "terminal", AgentState::Running, None, Some("t1")),
                ("pi", Some("pi"), "conversation", AgentState::Running, Some("pi-id"), None),
                ("codex", Some("codex"), "terminal", AgentState::Running, Some("codex-id"), Some("t2")),
            ]
        );

        session.state = SessionState::Stopped;
        state.sessions.save(&session).unwrap();
        let stopped = view(&state, &session).agents;
        assert_eq!(stopped.iter().map(|a| (a.name.as_str(), a.state, a.terminal.as_deref())).collect::<Vec<_>>(), [("claude", AgentState::Stopped, None), ("pi", AgentState::Stopped, None)]);
    }

    #[test]
    fn an_agent_runs_in_the_login_shell_and_leaves_it_open() {
        assert_eq!(posix_agent_argv("/bin/zsh", "claude --verbose", Some("fix it")), ["/bin/zsh", "-lic", "claude --verbose \"$@\"; exec \"$0\" -li", "/bin/zsh", "fix it"]);
        assert_eq!(posix_agent_argv("/opt/fish", "claude", None), ["/opt/fish", "-lic", "claude $argv; exec '/opt/fish' -li"]);
        assert_eq!(posix_agent_argv("/my shells/it's\\/fish", "claude", None)[2], r"claude $argv; exec '/my shells/it\'s\\/fish' -li");
        assert_eq!(posix_agent_argv("/usr/bin/nu", "claude", None)[..2], ["/bin/sh", "-lc"]);
    }

    #[test]
    fn an_agent_terminal_goes_by_its_program() {
        assert_eq!(agent_name("claude --dangerously-skip-permissions"), "claude");
        assert_eq!(agent_name("FOO=1 /usr/local/bin/codex"), "codex");
        assert_eq!(agent_name("..."), "agent");
        assert_eq!(agent_name("K='a b' A=\"x y\" pi --fast"), "pi", "a quoted value is one word");
    }
}
