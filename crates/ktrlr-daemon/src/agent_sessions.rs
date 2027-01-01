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
use ktrlr_ops::agent::conversation::AgentView;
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
    AGENT_COMMAND_LABEL, AGENT_SESSION_LABEL, ROLE_LABEL, Role, SEEN_LABEL, SESSION_LABEL, SPACE_LABEL, SessionAgent, SessionTerminal, SessionView, TAB_LABEL, TERMINAL_LABEL, shown_status,
};
use sessions::{AgentRecord, AgentState, Identity, Kind, LOCAL_MACHINE, Risk, Session, State as SessionState, TagChanges, discover, git, remote, worktree};

use ::inbox::github_client::BranchRef;

use crate::agent_rows;
use crate::conversation::{Since, Starting};
use crate::errors::store_error;
use crate::forge::Forge;
use crate::paths::expand_home;
use crate::repeats::Repeats;
use crate::session_runs::{self, SESSION_RUN_KINDS};
use crate::terminals::{DEFAULT_LINES, SLOW_AGENT_READ, ScreenSteps, send_text_last, sent};
use crate::{Caller, Inner, Router, State, lock, session_token};
use crate::{chats, pins};

pub(crate) const DEFAULT_AGENT: &str = "claude";
pub(crate) const DEFAULT_SHELL: &str = "shell";

/// What the watcher knows about each session's terminals, and the views last published.
#[derive(Default)]
pub struct LiveSessions {
    /// By session id. Empty until the first core snapshot or listing.
    pub(crate) terminals: BTreeMap<String, Vec<Terminal>>,
    /// Counts the pull request writes ops make (`write_pr`), and where each session's last one falls in that count. A
    /// pull request poll that began before a write may have read GitHub before the write reached it, so it keeps out.
    pub(crate) pr_writes: u64,
    pub(crate) pr_written_at: BTreeMap<String, u64>,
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
    /// How many checks in a row found a session's checkout as it was, by session id: the next check waits longer (`quiet_gap`).
    pub(crate) git_quiet: BTreeMap<String, u32>,
    /// Each session's checkout fingerprint by session id, so `diff.changed` goes out only when it moves.
    pub(crate) diff: BTreeMap<String, String>,
    /// Each session's pull request by session id, as the pull request thread last read it.
    pub(crate) pr: BTreeMap<String, sessions::pr::PullRequest>,
    /// Each session's ship settings, draft and fix rounds by session id, as `ship` last resolved them.
    pub(crate) ship: BTreeMap<String, sessions::ship::ShipState>,
    /// The remote each session in `ship` was resolved for, so a config edit can resolve it again without git.
    pub(crate) ship_remotes: BTreeMap<String, String>,
    /// The status word each agent in the conversation view last had, and whether it then waited for an answer no turn asked for, by
    /// session and agent name, for its alerts (`agent_alerts::view_agent_moved`).
    pub(crate) view_agent_words: BTreeMap<(String, String), (&'static str, bool)>,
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
        conversation: false,
        conversation_off: None,
        about: None,
    }
}

pub(crate) fn view(state: &State, session: &Session) -> SessionView {
    let rows = agent_rows::rows(state, &session.id);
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
    let live: &[Terminal] = state.live.terminals.get(&session.id).map_or(&[], Vec::as_slice);
    let agents = agents_of(rows.clone(), session, live, state.started, &state.conversations);
    let mut view = SessionView::new(record, git::branch(Path::new(&session.path)), terminals).with_agents(agents);
    view.git = state.live.git.get(&session.id).cloned();
    view.pr = state.live.pr.get(&session.id).cloned();
    view.ship = state.live.ship.get(&session.id).cloned();
    view.run_id = state.runs.latest_for_session(&session.id, &SESSION_RUN_KINDS).unwrap_or_else(|e| {
        tracing::error!(session = %session.id, error = %e, "cannot look up a session's run");
        None
    });
    view
}

/// The session's agents as `session_agents` lists them, with `live` as its terminals.
pub(crate) fn agents_with_live(state: &State, session: &Session, live: &[Terminal]) -> Vec<SessionAgent> {
    agents_of(agent_rows::rows(state, &session.id), session, live, state.started, &state.conversations)
}

/// The session's agents: its `session_agents` rows, each with the address of the live terminal of its name, then the running
/// agent terminals that no row names (one not adopted yet), as running agents derived from their labels. An agent's status comes from its
/// terminal, or from its conversation while it runs in the conversation view.
fn agents_of(rows: Vec<AgentRecord>, session: &Session, live: &[Terminal], started: Timestamp, conversations: &crate::conversation::Conversations) -> Vec<SessionAgent> {
    let live: &[Terminal] = if session.state == SessionState::Active { live } else { &[] };
    let mut agents: Vec<SessionAgent> = rows
        .into_iter()
        .map(|row| {
            let terminal = agent_terminal(live, &row.name);
            // A row an earlier daemon closed while its terminal runs is one the watcher has not adopted yet (`agent_rows::adopt_live`). A row this
            // daemon stopped or closed stays as it is: the terminal that still shows is one core has not reported ended yet.
            let unadopted = row.state == AgentState::Closed && row.active_at < started && terminal.is_some();
            let state = if unadopted { AgentState::Running } else { row.state };
            let status = if state != AgentState::Running {
                None
            } else if agent_rows::in_conversation(&row) {
                conversations.session_status(&session.id, &row.name).map(str::to_owned)
            } else {
                terminal.and_then(|t| session_terminal(t).status)
            };
            SessionAgent {
                terminal: terminal.map(|t| t.address.clone()),
                question: if agent_rows::in_conversation(&row) { conversations.question(&session.id, &row.name) } else { None },
                wait: if agent_rows::in_conversation(&row) { conversations.wait(&session.id, &row.name) } else { None },
                outside_turn: if agent_rows::in_conversation(&row) { conversations.waits_outside_turn(&session.id, &row.name) } else { None },
                replaying: agent_rows::in_conversation(&row) && conversations.is_replaying(&session.id, &row.name),
                driver: row.identity.map(|identity| identity.driver),
                name: row.name,
                view: row.view,
                state,
                conversation: row.conversation,
                status,
                active_at: Some(row.active_at),
            }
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
                status: session_terminal(terminal).status,
                question: None,
                wait: None,
                outside_turn: None,
                replaying: false,
                active_at: None,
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
    // A turn can start and end between two checks, so a move of any agent makes the next check due soon.
    if state.live.published.get(&session.id).is_some_and(|before| agents_at(before) != agents_at(&current)) {
        state.live.git_quiet.remove(&session.id);
    }
    if state.live.published.get(&session.id) != Some(&current) || kind == "session.created" {
        match serde_json::to_value(&current) {
            Ok(data) => state.hub.publish(Topic::Sessions, kind, data),
            Err(e) => tracing::error!(error = %e, "cannot serialize a session"),
        }
        state.live.published.insert(session.id.clone(), current.clone());
        crate::share::session_named(state, &session.id, &session.name);
    }
    current
}

/// Where each agent and terminal of a session is in its work.
fn agents_at(view: &SessionView) -> Vec<(&str, Option<&str>, u64)> {
    let terminals = view.terminals.iter().map(|t| (t.address.as_str(), t.status.as_deref(), t.turn));
    terminals.chain(view.agents.iter().map(|a| (a.name.as_str(), a.status.as_deref(), 0))).collect()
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
        if let Some(live) = now.cloned() {
            agent_rows::adopt_live(state, session, &live);
        }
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
            let name = t.labels.get(TERMINAL_LABEL).cloned().unwrap_or_default();
            let replaced = live_now.iter().any(|n| n.labels.get(TERMINAL_LABEL).is_some_and(|other| *other == name));
            crate::agent_launches::Ended { session: session.id.clone(), address: t.address.clone(), name, replaced }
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
        // An agent in the conversation view runs with no terminal: the session is not over while one runs.
        let in_view = agent_rows::rows(&state, &id).iter().any(|agent| agent.state == AgentState::Running && agent_rows::in_conversation(agent));
        if current.state != SessionState::Active || has_live(state.live.terminals.get(&id)) {
            continue;
        }
        // An agent on its way to its terminal has none yet, and may never get one.
        if inner.conversation_starts.any_held(&id) {
            stop_ended_once_settled(inner, id);
            continue;
        }
        if in_view {
            continue;
        }
        current.state = SessionState::Stopped;
        current.updated_at = Timestamp::now();
        if let Err(e) = state.sessions.save(&current) {
            tracing::error!(session = %id, error = %e, "cannot save a stopped session");
            continue;
        }
        agent_rows::stop_running(&mut state, &id);
        state.live.terminals.remove(&id);
        tracing::info!(session = %id, "session stopped: its last terminal ended");
        publish(&mut state, &current, "session.updated");
    }
}

/// Looks at session `id` again when none of its agents starts or switches: its last terminal ends only once, so no later event asks. On a
/// thread of its own, because the watcher serves every session. While core does not answer, nobody knows what runs, so it waits.
fn stop_ended_once_settled(inner: &Arc<Inner>, id: String) {
    let inner = Arc::clone(inner);
    std::thread::spawn(move || {
        while !inner.stopping.load(Ordering::SeqCst) {
            crate::conversation::settle_starts(&inner, &id);
            if session_terminals(&inner, &id, false).is_ok() {
                return stop_ended(&inner, vec![id]);
            }
            inner.nap(Duration::from_secs(1));
        }
    });
}

/// What follows an agent closing: a chat whose last agent closed stops. A code session keeps its shells and never stops on its own because an agent closed.
pub(crate) fn after_close(inner: &Arc<Inner>, session_id: &str) {
    let Ok(session) = inner.state().sessions.get(session_id) else { return };
    if session.state != SessionState::Active {
        return;
    }
    let rows = agent_rows::rows(&inner.state(), session_id);
    if session.kind == Kind::Chat && rows.iter().all(|row| row.state != AgentState::Running) {
        tracing::info!(session = %session.id, "the chat's last agent closed: it stops");
        crate::conversation::stop_session(inner, &session.id);
        crate::asks::session_stopped(inner, &session.id);
        mark(inner, &session, SessionState::Stopped);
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

/// A stopped session's checkout changes only when a person works in it by hand, so the poll checks it less often.
const STOPPED_GIT_STATUS_INTERVAL: Duration = Duration::from_secs(60);
/// The longest wait between two checks of a quiet session nobody looks at (Hayden, 2026-12-16: its counts may be a minute late).
const QUIET_GIT_STATUS_INTERVAL: Duration = Duration::from_secs(60);

/// How long to wait after `unchanged` checks in a row that found nothing new: 5, 10, 20, 40, then 60 s with the default `poll`.
fn quiet_gap(poll: Duration, unchanged: u32) -> Duration {
    poll.saturating_mul(1 << unchanged.min(6)).min(QUIET_GIT_STATUS_INTERVAL)
}

/// Whether a session's counts must stay current: an agent works in it, or an app shows it.
fn watched_closely(state: &State, session: &str) -> bool {
    state.apps.shows(session) || state.live.published.get(session).is_some_and(|view| agents_at(view).iter().any(|(_, status, _)| *status == Some("working")))
}

fn git_status_gap(state: &State, session: &Session, poll: Duration) -> Duration {
    if session.state == SessionState::Stopped {
        STOPPED_GIT_STATUS_INTERVAL
    } else if watched_closely(state, &session.id) {
        poll
    } else {
        quiet_gap(poll, state.live.git_quiet.get(&session.id).copied().unwrap_or(0))
    }
}

/// Git has no change feed, so the daemon polls. It polls only its own machine's folders; clients take the result from `session.updated` events and never poll.
/// A session an agent works in or an app shows is checked every `DaemonOptions::git_status_poll`; a quiet one waits longer (`quiet_gap`).
fn watch_git_status(inner: &Arc<Inner>) {
    while !inner.stopping.load(Ordering::SeqCst) {
        read_git_status(inner);
        inner.nap_until_git_check(inner.options.git_status_poll);
    }
}

/// Sets a session's pull request from an op, such as `pr.open`. A poll that began before this call does not overwrite it (t-1gi2ygv4).
pub(crate) fn write_pr(state: &mut State, session: &str, pr: sessions::pr::PullRequest) {
    state.live.pr_writes += 1;
    state.live.pr_written_at.insert(session.to_owned(), state.live.pr_writes);
    state.live.pr.insert(session.to_owned(), pr);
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

/// Reads one session's checkout status now, in full: a caller that just changed that checkout (a switch, push or sync)
/// wants its counts shown at once, not after the poll's gap between full reads. It waits for no other checkout, so a
/// slow repository does not hold up the caller's answer. Worktrees that share the clone show a fetch at the next poll.
pub(crate) fn refresh_git_status(inner: &Arc<Inner>, id: &str) {
    let session = inner.state().sessions.get(id);
    match session {
        Ok(session) if has_git_status(&session) => read_checkout(inner, &session, Reading::Full),
        Ok(_) => {}
        Err(e) => tracing::warn!(session = id, error = %e, "cannot read the session; its git status waits for the next pass"),
    }
}

/// One turn per checkout for its status reads. They reuse one index copy (`git::STATUS_INDEX`), and the read that started
/// last must be the one that stays. Each daemon has its own turns, because tests run many daemons in one process.
#[derive(Default)]
pub(crate) struct CheckoutTurns(Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>);

impl CheckoutTurns {
    fn of(&self, checkout: &Path) -> Arc<Mutex<()>> {
        lock(&self.0).entry(checkout.to_path_buf()).or_default().clone()
    }

    /// Forgets the checkouts that are not in `tracked` and that nobody reads now.
    fn keep(&self, tracked: &[Session]) {
        let paths: BTreeSet<&Path> = tracked.iter().map(|s| Path::new(&s.path)).collect();
        lock(&self.0).retain(|path, turn| paths.contains(path.as_path()) || Arc::strong_count(turn) > 1);
    }
}

fn has_git_status(session: &Session) -> bool {
    matches!(session.state, SessionState::Active | SessionState::Stopped) && session.kind != Kind::Chat && Path::new(&session.path).is_dir()
}

/// Reads the status of every session's checkout that is due.
fn read_git_status(inner: &Arc<Inner>) {
    let Some(listed) = sessions_for_pass(inner, "git status") else { return };
    let tracked: Vec<Session> = listed.into_iter().filter(has_git_status).collect();
    inner.checkout_turns.keep(&tracked);
    {
        let ids: BTreeSet<&str> = tracked.iter().map(|s| s.id.as_str()).collect();
        let mut state = inner.state();
        state.live.git.retain(|id, _| ids.contains(id.as_str()));
        state.live.git_reads.retain(|id, _| ids.contains(id.as_str()));
        state.live.git_quiet.retain(|id, _| ids.contains(id.as_str()));
        state.live.diff.retain(|id, _| ids.contains(id.as_str()));
    }
    for session in &tracked {
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        read_checkout(inner, session, Reading::IfDue);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Reading {
    /// Only when the session's gap has passed, and built on the last read.
    IfDue,
    /// Now, and everything again.
    Full,
}

/// Reads `listed`'s checkout and publishes what it found.
fn read_checkout(inner: &Arc<Inner>, listed: &Session, reading: Reading) {
    let turn = inner.checkout_turns.of(Path::new(&listed.path));
    let _turn = lock(&turn);
    let (previous, due) = next_read(&inner.state(), listed, inner.options.git_status_poll);
    let due = due || reading == Reading::Full;
    // Git runs with the state lock released: a slow repository must not stall the daemon's ops.
    let read = if due { git::read_status(Path::new(&listed.path), previous.as_ref().filter(|_| reading == Reading::IfDue)) } else { previous.clone() };
    let mut state = inner.state();
    if due {
        count_quiet(&mut state, &listed.id, previous.as_ref(), read.as_ref());
    }
    record_read(&mut state, listed, read);
}

/// The last read of `listed`'s checkout, and whether the next one is due.
fn next_read(state: &State, listed: &Session, poll: Duration) -> (Option<git::StatusRead>, bool) {
    let previous = state.live.git_reads.get(&listed.id).cloned();
    let gap = git_status_gap(state, listed, poll);
    // Passes are a little more or less than their interval apart: half of one is close enough to count.
    let due = previous.as_ref().is_none_or(|read| read.checked_at.elapsed() + poll / 2 >= gap);
    (previous, due)
}

fn count_quiet(state: &mut State, session: &str, previous: Option<&git::StatusRead>, read: Option<&git::StatusRead>) {
    let unchanged = matches!((previous, read), (Some(before), Some(now)) if now.same_as(before));
    if unchanged && !watched_closely(state, session) {
        *state.live.git_quiet.entry(session.to_owned()).or_default() += 1;
    } else {
        state.live.git_quiet.remove(session);
    }
}

fn record_read(state: &mut State, listed: &Session, read: Option<git::StatusRead>) {
    // Re-read: a delete or recycle while git ran must not bring the session back in an event.
    let session = state.sessions.get(&listed.id).ok();
    match (read, &session) {
        (Some(read), Some(session)) if session.path == listed.path => {
            state.live.git.insert(session.id.clone(), read.status.clone());
            diff_changed(state, &session.id, read.fingerprint.clone());
            state.live.git_reads.insert(session.id.clone(), read);
        }
        _ => {
            state.live.git.remove(&listed.id);
            state.live.git_reads.remove(&listed.id);
            state.live.git_quiet.remove(&listed.id);
            state.live.diff.remove(&listed.id);
        }
    }
    if let Some(session) = session.filter(|s| matches!(s.state, SessionState::Active | SessionState::Stopped)) {
        publish(state, &session, "session.updated");
    }
}

/// Tells clients a session's diff may have changed. The first reading after a start only sets the
/// baseline: a client that opens a diff reads it then anyway.
fn diff_changed(state: &mut State, session: &str, fingerprint: String) {
    let previous = state.live.diff.insert(session.to_owned(), fingerprint.clone());
    if previous.is_some_and(|previous| previous != fingerprint) {
        state.hub.publish(Topic::Sessions, "diff.changed", serde_json::json!({ "machine": LOCAL, "session": session, "fingerprint": fingerprint }));
        crate::share::diff::checkout_moved(state, session);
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
    forge_at(crate::ship::remote_of(session), forges)
}

fn forge_at(remote: String, forges: &BTreeMap<String, String>) -> Option<(Forge, String, String)> {
    let host = remote::host(&remote)?;
    Forge::for_host(&host, forges).map(|forge| (forge, host, remote))
}

/// Reads the pull request of every tracked session's branch. The GitHub ones go out together through the daemon's GitHub client,
/// one lookup per host; Gitea's are one call each. A session whose lookup failed (or whose host is paused for its rate limit)
/// keeps the pull request it showed.
fn refresh_pr_status(inner: &Arc<Inner>) {
    let Some(listed) = sessions_for_pass(inner, "pull request status") else { return };
    let started = inner.state().live.pr_writes;
    let forges = lock(&inner.config).forges.clone();
    let tracked: Vec<(Session, String)> = listed
        .into_iter()
        .filter(|s| matches!(s.state, SessionState::Active | SessionState::Stopped) && s.kind != Kind::Chat && Path::new(&s.path).is_dir())
        .filter_map(|s| git::branch(Path::new(&s.path)).map(|branch| (s, branch)))
        .collect();
    // The forges run with the state lock released: a slow network must not stall the daemon's ops.
    let mut read: Vec<(Session, Option<Option<sessions::pr::PullRequest>>)> = Vec::new();
    let mut on_github: Vec<(usize, Option<String>, BranchRef)> = Vec::new();
    let mut remotes: BTreeMap<String, String> = BTreeMap::new();
    for (s, branch) in tracked {
        let remote = crate::ship::remote_of(&s);
        remotes.insert(s.id.clone(), remote.clone());
        let found = match forge_at(remote, &forges) {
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
    state.live.pr_written_at.retain(|id, _| read.iter().any(|(s, _)| &s.id == id));
    crate::ship::retain(&mut state, |id| read.iter().any(|(s, _)| s.id == id));
    let mut due = Vec::new();
    for (listed, found) in read {
        // Re-read under the lock: a delete or recycle while the forge ran must not bring the session back in an event.
        let Ok(session) = state.sessions.get(&listed.id) else {
            state.live.pr.remove(&listed.id);
            continue;
        };
        let before = state.live.pr.get(&session.id).cloned();
        let written_since = state.live.pr_written_at.get(&session.id).is_some_and(|at| *at > started);
        match found {
            _ if written_since => {}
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
    let mut in_front = crate::agent_exits::AgentsInFront::default();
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
                    let known = crate::agent_launches::without_lost(inner, board.all().cloned().collect());
                    if changes.iter().any(|c| matches!(c, Change::Snapshot(_))) {
                        crate::conversation::cut_switch::settle_terminals(inner, &known);
                    }
                    let (ended, agents) = {
                        let mut state = inner.state();
                        let ended = set_live(&mut state, known);
                        seen.follow(&mut state, &changes);
                        ended
                    };
                    crate::agent_launches::ended(inner, agents);
                    inner.herdr_labels.follow(inner, &changes);
                    screens.follow(inner, board.all());
                    in_front.follow(inner, board.all());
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
        Ok(terminals) => {
            let known = crate::agent_launches::without_lost(inner, terminals);
            crate::conversation::cut_switch::settle_terminals(inner, &known);
            let mut state = inner.state();
            // The watcher can have loaded them meanwhile. This list is older then, and what ended since would never be seen to end.
            if !state.live.loaded {
                drop(set_live(&mut state, known));
            }
        }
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
        (crate::agent_wrappers::launch(inner, identity, cwd, &line, crate::agent_wrappers::Io::Terminal)?, None)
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
    let mut state = inner.state();
    let active_at = state.starts.takeovers.active_at(session, name);
    state.sessions.set_agent_token(session, name, &session_token::hash(&token), active_at).map_err(store_error)?;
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
    spec
}

pub(crate) fn mark(inner: &Arc<Inner>, session: &Session, to: SessionState) -> SessionView {
    let mut next = session.clone();
    next.state = to;
    if to != SessionState::Active {
        next.token_hash = None;
        let mut state = inner.state();
        if let Err(e) = state.sessions.clear_agent_tokens(&next.id) {
            tracing::error!(session = %next.id, error = %e, "cannot drop a session's agent tokens");
        }
        agent_rows::stop_running(&mut state, &next.id);
    }
    next.updated_at = Timestamp::now();
    let mut state = inner.state();
    match state.sessions.save(&next) {
        Ok(()) if !to.holds_name() => crate::inbox::forget_session(&mut state, &next.id),
        Ok(()) => {}
        Err(e) => tracing::error!(session = %next.id, error = %e, "cannot save a session"),
    }
    tracing::info!(session = %next.id, kind = next.kind.as_str(), from = session.state.as_str(), to = to.as_str(), "session state changed");
    state.live.terminals.remove(&next.id);
    if !to.holds_name() {
        pins::forget_session(&mut state, LOCAL_MACHINE, &next.id);
    }
    let view = publish(&mut state, &next, "session.updated");
    drop(state);
    if !matches!(to, SessionState::Active | SessionState::Creating) {
        end_late_agents(inner, &next);
    }
    view
}

/// Ends what an agent of `session` started, in either view, until the session's ended state was saved. The session may start again
/// meanwhile, and what it starts then stays: a start saves the session as active before it starts anything, so what was there before a
/// look that still finds the session ended is not from a later start.
fn end_late_agents(inner: &Arc<Inner>, session: &Session) {
    crate::conversation::stop_ended_session(inner, &session.id);
    // The ended state is saved, so a stop of the daemon need not wait for core here.
    let there = crate::server::waiting(|| live_terminals(inner, session));
    if may_run(&inner.state(), &session.id) {
        return;
    }
    if let Err(e) = end_agent_terminals(inner, session, &there) {
        tracing::warn!(session = %session.id, "cannot end an agent terminal that started while the session ended: {}", e.message);
    }
}

/// Whether `session` is one that agents and shells may start in now.
pub(crate) fn may_run(state: &State, session: &str) -> bool {
    state.sessions.get(session).is_ok_and(|now| matches!(now.state, SessionState::Active | SessionState::Creating))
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

/// Publishes session `id` with the `terminals` that core answered. Core can take long, and the session can be stopped or deleted meanwhile:
/// the event says how it is now, and one that is not active keeps no terminals.
pub(crate) fn publish_with_terminals(state: &mut State, id: &str, terminals: Vec<Terminal>, kind: &str) -> Result<SessionView, RpcError> {
    let session = state.sessions.get(id).map_err(store_error)?;
    if session.state == SessionState::Active {
        state.live.terminals.insert(session.id.clone(), terminals);
    }
    Ok(publish(state, &session, kind))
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

/// Starts the agents that run in a terminal and the shells the session was launched with, in its checkout. An agent in the
/// conversation view runs as the daemon's own process (`conversation::resume`), not in a terminal.
/// Each terminal's outcome goes to `log`. Answers what failed to start, as `name: error`. An agent that something ended meanwhile is no
/// failure. It fails, and starts nothing more, when something ended the session after `since`.
pub(crate) fn spawn_terminals(inner: &Arc<Inner>, session: &Session, since: Since, prompt: Option<&str>, log: &mut dyn FnMut(String)) -> Result<Vec<String>, RpcError> {
    let token = match issue_token(inner, &session.id) {
        Ok(token) => token,
        Err(e) => return Ok(vec![format!("token: {}", e.message)]),
    };
    let shell = login_shell();
    let mut failed = Vec::new();
    // The prompt goes to the first agent, the oldest.
    let mut prompt = prompt;
    let agents = agent_rows::rows(&inner.state(), &session.id);
    let agents: Vec<_> =
        agents.iter().filter(|row| row.state == AgentState::Running && !agent_rows::in_conversation(row)).map(|row| (row, crate::conversation::since(inner, &session.id, &row.name))).collect();
    for (row, agent_since) in agents {
        let started = start_agent_terminal(inner, session, row, agent_since, Some(&token), prompt.take(), log, |_| {});
        if crate::conversation::session_ended_since(inner, &session.id, since) {
            return Err(crate::agent_launches::ended_meanwhile());
        }
        match started {
            Ok(_) => log(format!("started terminal {}", row.name)),
            Err(_) if crate::conversation::ended_since(inner, &session.id, &row.name, agent_since) => log(format!("agent {} was closed while it started", row.name)),
            Err(e) => {
                log(format!("cannot start terminal {}: {}", row.name, e.message));
                failed.push(format!("{}: {}", row.name, e.message));
            }
        }
    }
    let specs: Vec<RunSpec> = session
        .launch
        .terminals
        .iter()
        .map(|name| {
            let argv = session.launch.commands.get(name).map(|command| agent_argv(&shell, command, None)).unwrap_or_default();
            run_spec(inner, session, Some(&token), name, Role::Shell, argv)
        })
        .collect();
    for spec in &specs {
        let name = &spec.labels[TERMINAL_LABEL];
        let started = run_shell(inner, &session.id, since, spec);
        if crate::conversation::session_ended_since(inner, &session.id, since) {
            return Err(crate::agent_launches::ended_meanwhile());
        }
        match started {
            Ok(_) => log(format!("started terminal {name}")),
            Err(e) => {
                log(format!("cannot start terminal {name}: {}", e.message));
                failed.push(format!("{name}: {}", e.message));
            }
        }
    }
    Ok(failed)
}

/// Starts a terminal that holds no agent. Core can take long to answer, and a terminal of a session that ended after `since` goes again.
fn run_shell(inner: &Arc<Inner>, session: &str, since: Since, spec: &RunSpec) -> Result<String, RpcError> {
    let ended = || crate::conversation::session_ended_since(inner, session, since) || !may_run(&inner.state(), session);
    if ended() {
        return Err(crate::agent_launches::ended_meanwhile());
    }
    let terminal = crate::agent_launches::run(inner, spec)?;
    if ended() {
        crate::agent_launches::end_own(inner, terminal);
        return Err(crate::agent_launches::ended_meanwhile());
    }
    crate::agent_launches::over(inner, &terminal.address);
    Ok(terminal.address)
}

/// The start of agent `name`'s terminal, for a caller that saved the agent as running before `since`. It fails when something ended the
/// agent or its session after that.
fn hold_launch<'a>(inner: &'a Inner, session: &str, name: &str, since: Since) -> Result<Starting<'a>, RpcError> {
    let starting = crate::conversation::hold_launch(inner, session, name, since)?;
    let state = inner.state();
    if may_run(&state, session) && agent_rows::row(&state, session, name).is_ok_and(|row| row.state == AgentState::Running) {
        return Ok(starting);
    }
    drop(state);
    Err(crate::agent_launches::ended_meanwhile())
}

/// Takes back the start of a session whose terminal did not come up: it stops again. Not for a call that was ended (`ended_since`).
pub(crate) fn undo_start(inner: &Arc<Inner>, session: &Session) {
    if may_run(&inner.state(), &session.id) {
        mark(inner, session, SessionState::Stopped);
    }
}

/// Starts agent `row` of an active session in a terminal and answers the terminal's address. The agent runs the conversation its row
/// holds: it resumes it when its store has it under the session's folder, starts a new one under that id when it never wrote it, and
/// starts a new one under a new id when the row holds none. A chat's agent runs the workspace's command for its driver. The row then
/// holds the conversation the agent starts on. `configure` changes the terminal's spec before it starts.
pub(crate) fn start_agent_terminal(
    inner: &Arc<Inner>,
    session: &Session,
    row: &AgentRecord,
    since: Since,
    session_token: Option<&str>,
    prompt: Option<&str>,
    log: &mut dyn FnMut(String),
    configure: impl FnOnce(&mut RunSpec),
) -> Result<String, RpcError> {
    let starting = hold_launch(inner, &session.id, &row.name, since)?;
    crate::conversation::wait_for_end_of(inner, &session.id, &row.name)?;
    let (command, identity) = agent_rows::runs(row);
    let (line, id, identity, code_prompt, after) = match session.kind {
        Kind::Code => {
            trust_own_checkout(inner, session, identity.as_ref());
            let wired = wired_agent(inner, identity.as_ref(), &command, log);
            let (line, id) = agent_line(inner, session, row.conversation.as_deref(), identity.as_ref(), &wired);
            (line, id, identity, prompt, AfterAgent::Shell)
        }
        Kind::Chat => {
            let plan = chats::plan_start(inner, session, row, false, prompt.unwrap_or_default())?;
            crate::agent_trust::trust_for_claude(inner, plan.identity.as_ref().or(identity.as_ref()), &plan.dir);
            (plan.line, plan.id, plan.identity.or(identity), None, AfterAgent::Close)
        }
    };
    let line = crate::conversation::terminal_launch(inner, identity.as_ref(), &line);
    let argv = agent_terminal_argv(inner, &login_shell(), Path::new(&session.path), identity.as_ref(), &line, code_prompt, after)
        .inspect_err(|error| log(format!("cannot start agent: {}", error.message)))?;
    let mut spec = run_spec(inner, session, session_token, &row.name, Role::Agent, argv);
    spec.labels.extend(crate::conversation::identity_labels(identity.as_ref()));
    if session.kind == Kind::Code {
        spec.labels.insert(AGENT_COMMAND_LABEL.to_owned(), command);
    }
    if let Some(id) = &id {
        spec.labels.insert(AGENT_SESSION_LABEL.to_owned(), id.clone());
    }
    if id != row.conversation {
        hold_conversation(inner, &session.id, &row.name, id);
    }
    configure(&mut spec);
    if starting.ended() {
        return Err(crate::agent_launches::ended_meanwhile());
    }
    let terminal = crate::agent_launches::run_checked(inner, &spec, identity.as_ref(), &line)?;
    crate::agent_launches::finish(inner, starting, terminal)
}

/// Trusts the session's checkout for its agent when the daemon made it (a clone, a copy or a worktree). A copy on write
/// gets a new random path each time, so without this claude, codex and pi ask whether to trust it and the agent waits
/// before its prompt (t-07e5f4uk). A folder the person gave is theirs to trust.
fn trust_own_checkout(inner: &Inner, session: &Session, identity: Option<&Identity>) {
    if session.owned {
        crate::agent_trust::trust_for(inner, identity, Path::new(&session.path));
    }
}

/// The line an agent terminal starts with, and the conversation id its agent holds after it (rule 1 and 2 of the resume model,
/// t-c1l39iu1): `held` is the id its row holds. It continues the conversation when its transcript exists in the session's folder.
/// Otherwise it starts a new one without a word: under the held id when the agent never wrote it, else under a new id, for an agent
/// that takes its id up front (claude, pi). An agent that picks its own id (codex, ACP) starts as it is until it holds one, since
/// guessing it from the folder could take another agent's.
fn agent_line(inner: &Inner, session: &Session, held: Option<&str>, identity: Option<&Identity>, command: &str) -> (String, Option<String>) {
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

/// Keeps `id` as the conversation of agent `name`.
fn hold_conversation(inner: &Arc<Inner>, session: &str, name: &str, id: Option<String>) {
    let Some(id) = id else { return };
    if let Err(e) = agent_rows::change(inner, session, name, move |row| row.conversation = Some(id)) {
        tracing::warn!(session, agent = name, "cannot keep the agent's conversation id: {}", e.message);
    }
}

/// The agent's command with this machine's wiring for it added, for a process that has no run log.
pub(crate) fn wired(inner: &Arc<Inner>, identity: Option<&Identity>, agent: &str) -> String {
    wired_agent(inner, identity, agent, &mut |_| {})
}

/// The agent's command with this machine's wiring for it added (`agents::wiring_in_use`). Wiring that cannot be written starts the agent
/// without it: a session that runs beats one that fails over its extras.
fn wired_agent(inner: &Arc<Inner>, identity: Option<&Identity>, agent: &str, log: &mut dyn FnMut(String)) -> String {
    let registry = inner.agent_drivers.registry();
    let Some((identity, driver)) = identity.and_then(|i| Some((i, registry.get(&i.driver)?))) else { return agent.to_owned() };
    let wiring = crate::agents::wiring_in_use(&lock(&inner.config), &registry, &driver.name, identity.adapter_name());
    if !wiring.mcp && !wiring.skills {
        return agent.to_owned();
    }
    let Ok(ktrl) = std::env::current_exe() else { return agent.to_owned() };
    let skills = crate::skills::shipped_skills(&ktrlr_ops::Catalog::all(), &inner.options.paths.config_home);
    match crate::agent_wiring::wired(agent, driver, wiring, &crate::agent_wiring::dir(&inner.options.paths.data_home), &ktrl, &skills) {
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
    let live = session_terminals(inner, &session.id, false).unwrap_or_default();
    // A caller can come before the watcher, and the agents it sees must not be ones that a restart left to end.
    crate::agent_launches::sort_left_behind(inner, &live);
    live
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
fn start_terminals(inner: &Arc<Inner>, session: &Session, since: Since, prompt: Option<&str>) -> Result<SessionView, RpcError> {
    let failed = spawn_terminals(inner, session, since, prompt, &mut |_| {})?;
    let terminals = live_terminals(inner, session);
    let view = publish_with_terminals(&mut inner.state(), &session.id, terminals, "session.updated")?;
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

pub(crate) fn remove_checkout_folder(path: &Path) -> Result<(), RpcError> {
    worktree::remove_folder(path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot remove {}: {e}", path.display())))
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
        remove_checkout_folder(Path::new(&session.path))?;
    }
    Ok(existed)
}

/// Ends every terminal core has for the session. Core ends a terminal with its
/// sub-agents (docs/commands.md, `terminal.kill`); whether it also ends processes
/// the terminal's programs detached is core's own rule, not enforced here.
pub(crate) fn kill_terminals(inner: &Arc<Inner>, session: &Session) -> Result<(), RpcError> {
    kill_all(inner, &session_terminals(inner, &session.id, true)?)
}

fn kill_all(inner: &Arc<Inner>, terminals: &[Terminal]) -> Result<(), RpcError> {
    for t in terminals {
        if let Err(e) = inner.terminals.kill(&t.address)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

/// Ends the agent terminals a stopped session still has in core, before its agents start again: an agent runs in one terminal, and the
/// stop dropped the token a leftover one holds (t-rh1vifuu). The session's shells stay.
pub(crate) fn end_leftover_agents(inner: &Arc<Inner>, session: &Session) -> Result<(), RpcError> {
    end_agent_terminals(inner, session, &live_terminals(inner, session))
}

fn end_agent_terminals(inner: &Arc<Inner>, session: &Session, terminals: &[Terminal]) -> Result<(), RpcError> {
    for t in terminals.iter().filter(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str())) {
        tracing::warn!(session = %session.id, terminal = %t.address, "an agent terminal outlived its stopped session: it ends now");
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
    refuse_at_risk(inner, &session, false)?;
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

/// What recycling or deleting the session would lose: a worktree loses only its HEAD and the branch its removal deletes.
fn checkout_risk(inner: &Inner, session: &Session) -> Risk {
    let worktree = added_worktree(inner, session);
    git::risk(Path::new(&session.path), worktree.as_ref().map(|(_, branch)| branch.as_str()))
}

pub(crate) fn refuse_at_risk(inner: &Inner, session: &Session, force: bool) -> Result<(), RpcError> {
    if !session.owned || force {
        return Ok(());
    }
    let risk = checkout_risk(inner, session);
    if risk.is_empty() {
        return Ok(());
    }
    let count = |n: usize, one: &str, many: &str| (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }));
    let found: Vec<String> = [count(risk.dirty.len(), "changed file", "changed files"), count(risk.unpushed.len(), "unpushed commit", "unpushed commits")].into_iter().flatten().collect();
    let elsewhere: Vec<String> = risk.other_refs.iter().map(|r| if r == "refs/stash" { "in the stash".to_owned() } else { format!("on branch {r}") }).collect();
    let mut message = format!("session {} has {}", session.id, found.join(" and "));
    if !elsewhere.is_empty() {
        message.push_str(&format!(", {}", elsewhere.join(" and ")));
    }
    let detail = serde_json::to_value(risk_out(session, risk)).expect("a risk is JSON");
    Err(RpcError::new(ErrorKind::Conflict, message).hint("force it to discard that work, or push or save it first").detail(detail))
}

pub(crate) fn wrong_state(session: &Session) -> RpcError {
    RpcError::new(ErrorKind::Conflict, format!("session {} is {}", session.id, session.state.as_str()))
}

/// Closes the agents whose terminal core no longer has: they exited, and the watcher has not said so yet. An agent on its way to its
/// terminal has none yet either and is not gone, so an agent that seems gone is looked at again while it cannot move.
pub(crate) fn settle_exited_agents(inner: &Arc<Inner>, session: &Session) {
    let gone = || session_terminals(inner, &session.id, false).map(|live| agent_rows::without_terminal(&inner.state(), &session.id, &live)).unwrap_or_default();
    for agent in gone() {
        if let Some(_starting) = crate::conversation::hold_unless_launch(inner, &session.id, &agent)
            && gone().contains(&agent)
        {
            agent_rows::close_exited(inner, &session.id, &agent);
        }
    }
}

/// Whether core has no live terminal of agent `name`. Not when core does not answer: nobody knows then, and the next call that acts on the
/// session's agents settles it.
pub(crate) fn lacks_agent_terminal(inner: &Arc<Inner>, session: &str, name: &str) -> bool {
    session_terminals(inner, session, false).is_ok_and(|live| agent_terminal(&live, name).is_none())
}

fn stop(inner: &Arc<Inner>, reference: &str) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.state != SessionState::Active {
        return Err(wrong_state(&session));
    }
    settle_exited_agents(inner, &session);
    let Some(session) = still_to_stop(inner, &session.id)? else { return shown(inner, &session.id) };
    // A start brings back the agents that ran at the stop, each on its own conversation. They are stopped before their terminals end, so
    // the end of a terminal is no agent closing. A start under way is told only after core ended the terminals (`stop_session`): a stop that
    // fails leaves the session as it was.
    let stopped = agent_rows::stop_running(&mut inner.state(), &session.id);
    if let Err(e) = kill_terminals(inner, &session) {
        for name in &stopped {
            agent_rows::set_state(inner, &session.id, name, AgentState::Running);
        }
        return Err(e);
    }
    crate::conversation::stop_session(inner, &session.id);
    crate::asks::session_stopped(inner, &session.id);
    // The terminals that started late are looked for only once the stopped state is saved: a daemon that stops may leave that look,
    // and then the session must not stay active with its agents ended.
    let stopped = match still_to_stop(inner, &session.id)? {
        Some(session) => mark(inner, &session, SessionState::Stopped),
        None => shown(inner, &session.id)?,
    };
    end_terminals_of_ended(inner, &session);
    Ok(stopped)
}

/// The session as it is now, for a stop that looked at it before: another call may have ended or deleted it meanwhile. None when it is
/// stopped already.
fn still_to_stop(inner: &Inner, id: &str) -> Result<Option<Session>, RpcError> {
    let session = resolve(&inner.state(), id)?;
    match session.state {
        SessionState::Active => Ok(Some(session)),
        SessionState::Stopped => Ok(None),
        _ => Err(wrong_state(&session)),
    }
}

fn shown(inner: &Inner, id: &str) -> Result<SessionView, RpcError> {
    let state = inner.state();
    Ok(view(&state, &resolve(&state, id)?))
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
    agent_rows::close_cut_off(inner, &session.id)?;
    if session.kind == Kind::Chat {
        return chats::start(inner, &session);
    }
    if !Path::new(&session.path).is_dir() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the checkout of session {} is gone: {}", session.id, session.path))
            .hint(format!("delete the session with `ktrl session delete {}`", session.id)));
    }
    end_leftover_agents(inner, &session)?;
    // As it is now: saving the copy read before core answered would bring back a session deleted meanwhile.
    let session = resolve(&inner.state(), &session.id)?;
    let stopped: Vec<AgentRecord> = agent_rows::rows(&inner.state(), &session.id).into_iter().filter(|row| row.state == AgentState::Stopped).collect();
    let planned = crate::conversation::plan_starts(inner, &stopped);
    mark(inner, &session, SessionState::Active);
    let since = crate::conversation::session_since(inner, &session.id);
    // Every agent that ran at the stop comes back, each in its own view on its own conversation.
    agent_rows::run_stopped(&mut inner.state(), &session.id);
    let active = Session { state: SessionState::Active, ..session };
    let view = start_terminals(inner, &active, since, None);
    if crate::conversation::session_ended_since(inner, &active.id, since) {
        return Err(crate::agent_launches::ended_meanwhile());
    }
    drop(planned);
    if view.is_ok() {
        // One that exited while the others still started was left alone then.
        settle_exited_agents(inner, &active);
    }
    crate::conversation::resume(inner, &active);
    let terminals = live_terminals(inner, &active);
    let shown = publish_with_terminals(&mut inner.state(), &active.id, terminals, "session.updated");
    view.and(shown)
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
    if session.state == SessionState::Stopped {
        agent_rows::close_cut_off(inner, &session.id)?;
    }
    let live = live_terminals(inner, &session);
    if input.argv.is_empty() && input.terminal == "agent" {
        return open_agent(inner, input, session, &live);
    }
    open_terminal(inner, input, session, &live)
}

/// Makes a stopped session active again for an open: its other agents stay stopped, and only what the open starts runs.
fn activate_for_open(inner: &Arc<Inner>, session: &Session) -> Result<(Option<String>, Session), RpcError> {
    if session.state != SessionState::Stopped {
        return Ok((None, Session { state: SessionState::Active, ..session.clone() }));
    }
    end_leftover_agents(inner, session)?;
    // As it is now: saving the copy read before core answered would bring back a session deleted meanwhile.
    let session = resolve(&inner.state(), &session.id)?;
    let active = Session { state: SessionState::Active, ..session.clone() };
    mark(inner, &session, SessionState::Active);
    match issue_token(inner, &active.id) {
        Ok(token) => Ok((Some(token), active)),
        Err(e) => {
            undo_start(inner, &active);
            Err(e)
        }
    }
}

/// `session.open` of a shell, a launch terminal or a terminal that runs the caller's own argv.
fn open_terminal(inner: &Arc<Inner>, input: &SessionOpenIn, session: Session, live: &[Terminal]) -> Result<SessionOpenOut, RpcError> {
    let rows = agent_rows::rows(&inner.state(), &session.id);
    let terminal = input.terminal.as_str();
    let given = input.agent.as_deref().map(str::trim).filter(|a| !a.is_empty());
    let (name, role, argv, identity) = if !input.argv.is_empty() {
        let role = input.role.map_or(Role::Shell, |r| if r == OpenRole::Agent { Role::Agent } else { Role::Shell });
        // Its own command line says what an agent started from argv runs, else its name, which is its program's.
        let line = given.map_or_else(|| crate::conversation::terminal_program(terminal), str::to_owned);
        let identity = (role == Role::Agent).then(|| crate::conversation::identity_of(&line)).flatten();
        (agent_rows::free_name(&rows, live, terminal), role, input.argv.clone(), identity)
    } else {
        let (name, implied) = match terminal {
            "shell" => (DEFAULT_SHELL, Role::Shell),
            launch if session.launch.terminals.iter().any(|t| t == launch) => (launch, Role::Shell),
            other => {
                return Err(RpcError::new(ErrorKind::NotFound, format!("session {} has no launch terminal {other:?}", session.id))
                    .hint("use agent, shell, or the name of a terminal the session was created with"));
            }
        };
        let role = input.role.map_or(implied, |r| if r == OpenRole::Agent { Role::Agent } else { Role::Shell });
        (agent_rows::free_name(&rows, live, name), role, Vec::new(), None)
    };
    let (token, active) = activate_for_open(inner, &session)?;
    let was_stopped = token.is_some();
    // An agent the caller starts from its own argv is an agent of the session like any other: it has a row, which closes when the terminal ends.
    let row = (role == Role::Agent).then(|| {
        let command = given.map_or_else(|| crate::conversation::terminal_program(&name), str::to_owned);
        agent_rows::new_row(&active.id, &name, &command, identity.as_ref(), AgentView::Terminal)
    });
    if let Some(row) = &row {
        agent_rows::put(inner, &active.id, row)?;
    }
    let since = if row.is_some() { crate::conversation::since(inner, &active.id, &name) } else { crate::conversation::session_since(inner, &active.id) };
    let mut spec = run_spec(inner, &active, token.as_deref(), &name, role, argv);
    if role == Role::Agent {
        spec.labels.extend(crate::conversation::identity_labels(identity.as_ref()));
        if let Some(given) = given.filter(|_| !input.argv.is_empty()) {
            spec.labels.insert(AGENT_COMMAND_LABEL.to_owned(), given.to_owned());
        }
    }
    if let Some(tab) = &input.tab {
        spec.labels.insert("ktrlr.tab".into(), tab.clone());
    }
    spec.size = input.size.map(|s| (s.cols, s.rows));
    let run = || match role {
        Role::Agent => {
            let starting = hold_launch(inner, &active.id, &name, since)?;
            let terminal = crate::agent_launches::run(inner, &spec)?;
            crate::agent_launches::finish(inner, starting, terminal)
        }
        Role::Shell => run_shell(inner, &active.id, since, &spec),
    };
    let address = match run() {
        Ok(address) => address,
        Err(e) if row.is_some() && crate::conversation::ended_since(inner, &active.id, &name, since) => return Err(e),
        Err(e) if row.is_none() && crate::conversation::session_ended_since(inner, &active.id, since) => return Err(e),
        Err(e) => {
            if row.is_some()
                && still_runs(inner, &active.id, &name)
                && let Err(gone) = inner.state().sessions.delete_agent(&active.id, &name)
            {
                tracing::warn!(session = %active.id, agent = %name, error = %gone, "cannot take back the row of an agent that did not start");
            }
            if was_stopped {
                undo_start(inner, &active);
            }
            return Err(e);
        }
    };
    let terminals = live_terminals(inner, &active);
    let session = publish_with_terminals(&mut inner.state(), &active.id, terminals, "session.updated")?;
    Ok(SessionOpenOut { session, terminal: Some(address), conversation: None, agent: (role == Role::Agent).then_some(name) })
}

/// `session.open` of an agent. The program is the one `agent` names, else the session's own. An agent of that program that does not run
/// is brought back under its name and resumes its conversation; the one that holds the conversation `resume` names, when the call names one.
/// Otherwise a new agent starts, named for its program, on that conversation or a new one. An agent of that program that runs is never reused.
/// It opens in the view its program's `agents.open_in` says; an agent that was not closed keeps the view it had.
fn open_agent(inner: &Arc<Inner>, input: &SessionOpenIn, session: Session, live: &[Terminal]) -> Result<SessionOpenOut, RpcError> {
    // A conversation that a conversation view runs already is shown there, not started a second time.
    if let Some(name) = input.resume.as_deref().and_then(|id| crate::conversation::history::conversation_view_holding(inner, &session, id)) {
        let view = publish(&mut inner.state(), &session, "session.updated");
        return Ok(SessionOpenOut { session: view, terminal: None, conversation: Some(OpenedConversation { terminal: name.clone() }), agent: Some(name) });
    }
    let session = if session.state == SessionState::Active {
        settle_exited_agents(inner, &session);
        // The session may have ended, or gone, meanwhile.
        resolve(&inner.state(), &session.id)?
    } else {
        session
    };
    if !matches!(session.state, SessionState::Active | SessionState::Stopped) {
        return Err(wrong_state(&session));
    }
    let rows = agent_rows::rows(&inner.state(), &session.id);
    let agents = lock(&inner.config).agents.clone();
    let chosen = input.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()).map(|a| crate::conversation::resolve_agent(inner, &agents, a).map(|runs| (a, runs))).transpose()?;
    let (default_row, default_command, default_identity) = crate::conversation::default_agent(inner, &session)?;
    let (command, identity) = match (chosen, session.kind) {
        (Some((_, (line, identity))), Kind::Code) => {
            let driver = identity.as_ref().map_or_else(|| crate::conversation::program(&line), |identity| identity.driver.clone());
            // Naming a program an agent of the session runs already keeps that agent's line and its flags.
            match rows.iter().filter(|row| agent_rows::driver_of(row) == driver).max_by_key(|row| (row.active_at, row.created_at)) {
                Some(same) => agent_rows::runs(same),
                None => (line, identity),
            }
        }
        // A chat's agent keeps the agent the person chose: its workspace's command is rendered from it.
        (Some((chosen, (_, identity))), Kind::Chat) => (chosen.to_owned(), identity),
        (None, Kind::Code) => (default_command, default_identity),
        (None, Kind::Chat) => (default_row.as_ref().map(|row| row.command.clone()).unwrap_or_default(), default_row.and_then(|row| row.identity).or(default_identity)),
    };
    let driver = identity.as_ref().map_or_else(|| crate::conversation::program(&command), |identity| identity.driver.clone());
    // An agent runs when its terminal does, or its process in the conversation view. One in the view whose process is gone (it crashed, the daemon
    // restarted) does not, and an open brings it back instead of adding a second agent (t-l1iw411l).
    let runs = |row: &AgentRecord| row.state == AgentState::Running && (!agent_rows::in_conversation(row) || crate::conversation::runs_in_view(inner, &session.id, &row.name));
    // A conversation that a running agent holds is not started a second time: the call opens an agent on a new one.
    let resume = input.resume.as_deref().filter(|id| agent_rows::running_conversation(&rows, id, &runs).is_none());
    if let Some(id) = resume {
        crate::conversation::bring_transcript(inner, &session, identity.as_ref(), id)?;
    }
    let back = agent_rows::reopened(&rows, &driver, resume, &runs);
    let in_view = match &back {
        Some(row) if row.state != AgentState::Closed => agent_rows::in_conversation(row),
        _ => crate::conversation::opens_in_conversation(inner, identity.as_ref()),
    };
    // An agent in a terminal resumes only a conversation its store has under the session's folder (#16), where one of another checkout was
    // copied above; the conversation view takes any.
    let assign = resume
        .filter(|id| back.as_ref().is_none_or(|row| row.conversation.as_deref() != Some(*id)))
        .filter(|_| in_view || input.resume.as_deref().is_some_and(|id| crate::conversation::resume_line(inner, &session, identity.as_ref(), &command, id).is_some()));
    let view = if in_view { AgentView::Conversation } else { AgentView::Terminal };
    let mut row = match &back {
        // A closed row reads as the terminal (`agent_rows::close`), whatever view this open chose.
        Some(row) => AgentRecord { command: command.clone(), identity: identity.clone().or_else(|| row.identity.clone()), state: AgentState::Running, view: view.as_str().to_owned(), ..row.clone() },
        None => {
            let name = agent_rows::free_name(&rows, live, &crate::conversation::terminal_name(identity.as_ref(), &command));
            agent_rows::new_row(&session.id, &name, &command, identity.as_ref(), view)
        }
    };
    if let Some(id) = assign {
        row.conversation = Some(id.to_owned());
    }
    let (token, active) = activate_for_open(inner, &session)?;
    let was_stopped = token.is_some();
    if let Err(e) = agent_rows::put_opened(inner, &active.id, &row) {
        if was_stopped {
            undo_start(inner, &active);
        }
        return Err(e);
    }
    if let Some(before) = &back {
        // Whoever knew the agent from before, such as a switch that is to end it, has no say in the one that runs from here on.
        crate::conversation::end_agent_starts(inner, before);
    }
    let since = crate::conversation::since(inner, &active.id, &row.name);
    let undo = |inner: &Arc<Inner>| {
        // What ended the agent wrote how it is now, and a later open may have it by now.
        if crate::conversation::ended_since(inner, &active.id, &row.name, since) {
            return;
        }
        if still_runs(inner, &active.id, &row.name) {
            match &back {
                Some(before) => drop(agent_rows::put(inner, &active.id, before)),
                None => drop(inner.state().sessions.delete_agent(&active.id, &row.name)),
            }
        }
        if was_stopped {
            undo_start(inner, &active);
        }
    };
    if in_view {
        if let Err(e) = crate::conversation::start_new(inner, &active.id, &row.name, None) {
            undo(inner);
            return Err(e);
        }
        let terminals = live_terminals(inner, &active);
        let session = publish_with_terminals(&mut inner.state(), &active.id, terminals, "session.updated")?;
        return Ok(SessionOpenOut { session, terminal: None, conversation: Some(OpenedConversation { terminal: row.name.clone() }), agent: Some(row.name) });
    }
    let configure = |spec: &mut RunSpec| {
        if let Some(tab) = &input.tab {
            spec.labels.insert("ktrlr.tab".into(), tab.clone());
        }
        spec.size = input.size.map(|s| (s.cols, s.rows));
    };
    let address = match start_agent_terminal(inner, &active, &row, since, token.as_deref(), None, &mut |_| {}, configure) {
        Ok(address) => address,
        Err(e) => {
            undo(inner);
            return Err(e);
        }
    };
    let terminals = live_terminals(inner, &active);
    let session = publish_with_terminals(&mut inner.state(), &active.id, terminals, "session.updated")?;
    Ok(SessionOpenOut { session, terminal: Some(address), conversation: None, agent: Some(row.name) })
}

/// Whether agent `name` is one of the session's running agents. Not once the session is gone or something ended the agent.
pub(crate) fn still_runs(inner: &Inner, session: &str, name: &str) -> bool {
    let state = inner.state();
    state.sessions.get(session).is_ok() && agent_rows::row(&state, session, name).is_ok_and(|row| row.state == AgentState::Running)
}

/// `session.revive`: the argv that brings back the agent of the caller's agent terminal, which herdr-core lost and now
/// runs again in place through `ktrl hook agent-revive` (`revivable`). It continues the conversation the agent's row holds
/// now, so it follows `/clear`, a codex thread named after the launch and `session.switch`, the way `session.start` starts it. A
/// chat's agent starts through its workspace's command. A stopped session refuses: its terminals were killed, so core brings
/// none of them back.
fn revive(inner: &Arc<Inner>, caller: Option<&Caller>, input: &SessionReviveIn) -> Result<SessionReviveOut, RpcError> {
    let Some(caller) = caller else {
        return Err(RpcError::new(ErrorKind::Invalid, "session.revive needs the calling session").hint("run it in the session's agent terminal, where KTRLR_SESSION is set"));
    };
    let session = resolve(&inner.state(), &caller.id)?;
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is {}: its agent stays stopped", session.id, session.state.as_str())));
    }
    // Core starts a lost terminal in the home folder when its own is gone, where the agent would find none of its conversations.
    if !Path::new(&session.path).is_dir() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the folder of session {} is gone ({}): its agent stays closed", session.id, session.path)));
    }
    let short = |address: &str| address.rsplit('/').next().unwrap_or(address).to_owned();
    let live = live_terminals(inner, &session);
    let is_agent = |t: &Terminal| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str());
    let by_name = input.terminal.as_deref().is_none_or(|t| t.trim().is_empty());
    let (wanted, terminal) = if by_name {
        let named = crate::agent_address::resolve(inner, Some(caller), &session.id, input.agent.as_deref())?.name;
        let Some(name) = named else {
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
    if agent_rows::adopt_live(&mut inner.state(), &session, std::slice::from_ref(terminal)) {
        tracing::debug!(session = %session.id, agent = %name, "the lost agent terminal had no running row");
    }
    let row = agent_rows::row(&inner.state(), &session.id, &name)?;
    if agent_rows::in_conversation(&row) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("agent {name} of session {} runs in the conversation view", session.id)));
    }
    let (command, identity) = agent_rows::runs(&row);
    let (line, id, identity) = match session.kind {
        Kind::Chat => {
            let plan = chats::plan_start(inner, &session, &row, true, "")?;
            (plan.line, plan.id, plan.identity.or(identity))
        }
        Kind::Code => {
            let (line, id) = agent_line(inner, &session, row.conversation.as_deref(), identity.as_ref(), &wired(inner, identity.as_ref(), &command));
            (line, id, identity)
        }
    };
    if let Some(id) = &id {
        if let Err(e) = inner.terminals.label(&terminal.address, &Labels::from([(AGENT_SESSION_LABEL.to_owned(), id.clone())])) {
            tracing::warn!(terminal = %terminal.address, "cannot label the revived agent terminal with its conversation: {}", e.message);
        }
        if row.conversation.as_deref() != Some(id.as_str()) {
            hold_conversation(inner, &session.id, &name, Some(id.clone()));
        }
    }
    tracing::info!(session = %session.id, terminal = %name, "herdr-core brought back a lost agent terminal: its agent starts again");
    let line = crate::conversation::terminal_launch(inner, identity.as_ref(), &line);
    let line = crate::agent_wrappers::launch(inner, identity.as_ref(), Path::new(&session.path), &line, crate::agent_wrappers::Io::Terminal)?;
    Ok(SessionReviveOut { session: session.id, terminal: name, argv: agent_body_argv(&login_shell(), &line, false), agent_session_id: id })
}

fn risk(inner: &Arc<Inner>, reference: &str) -> Result<SessionRiskOut, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.kind == Kind::Chat {
        let reason = "a chat has no checkout: a delete forgets the session and keeps its workspace folder".to_owned();
        return Ok(SessionRiskOut { session: session.id, owned: false, risk: Risk::default(), reason: Some(reason) });
    }
    let risk = checkout_risk(inner, &session);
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

/// Ends what core started for a session after its end listed the terminals, and before the starts were told of that end. The rest of the
/// session has ended by then, so a failure is no failure of the end.
pub(crate) fn end_late_terminals(inner: &Arc<Inner>, session: &Session) {
    if let Err(e) = kill_terminals(inner, session) {
        tracing::warn!(session = %session.id, "cannot end a terminal that started while the session ended: {}", e.message);
    }
}

/// As `end_late_terminals`, once the session's ended state is saved: until then it took new shells. A session that runs again keeps them all,
/// for the reason `end_late_agents` gives.
pub(crate) fn end_terminals_of_ended(inner: &Arc<Inner>, session: &Session) {
    // The end is saved, so a stop of the daemon need not wait for core here.
    let there = crate::server::waiting(|| session_terminals(inner, &session.id, true));
    let ended = there.and_then(|there| if may_run(&inner.state(), &session.id) { Ok(()) } else { kill_all(inner, &there) });
    if let Err(e) = ended {
        tracing::warn!(session = %session.id, "cannot end a terminal that started before the session's end was saved: {}", e.message);
    }
}

fn delete(inner: &Arc<Inner>, reference: &str, force: bool) -> Result<SessionDeleteOut, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.state == SessionState::Creating {
        let run = view(&inner.state(), &session).run_id;
        let hint = run.map_or_else(|| "wait for it to end".to_owned(), |run| format!("cancel its run first: `ktrl run cancel {run}`"));
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is still being created", session.id)).hint(hint));
    }
    // A delete that is refused, or that core does not carry out, leaves the session as it was: nothing is told that it ended before.
    if session.kind == Kind::Code {
        refuse_at_risk(inner, &session, force)?;
    }
    let _deleting = crate::conversation::cut_switch::Deleting::begin(inner, &session.id);
    kill_terminals(inner, &session)?;
    crate::conversation::forget(inner, &session.id);
    crate::asks::session_ended(inner, &session.id);
    crate::conversation::delete_attachments(inner, &session.id);
    if session.kind == Kind::Chat {
        chats::delete(inner, &session)?;
        crate::conversation::forget(inner, &session.id);
        end_late_terminals(inner, &session);
        return Ok(SessionDeleteOut { id: session.id, removed: false });
    }
    // An agent that got its terminal since the first look.
    kill_terminals(inner, &session)?;
    crate::conversation::wait_for_ends(inner, &session.id)?;
    let removed = match added_worktree(inner, &session) {
        Some((base, branch)) => remove_worktree(&SYSTEM, &session, &base, &branch)?,
        None if owned_clone_folder(inner, &session) => {
            let path = Path::new(&session.path);
            let existed = path.exists();
            if existed {
                remove_checkout_folder(path)?;
            }
            existed
        }
        None => false,
    };
    let mut state = inner.state();
    state.sessions.delete(&session.id).map_err(store_error)?;
    crate::inbox::forget_session(&mut state, &session.id);
    state.live.terminals.remove(&session.id);
    state.live.published.remove(&session.id);
    pins::forget_session(&mut state, LOCAL_MACHINE, &session.id);
    crate::reviews::forget_session(&mut state, &session.id);
    crate::share::session_deleted(&mut state, &session.id);
    state.hub.publish(Topic::Sessions, "session.deleted", serde_json::json!({ "id": session.id }));
    drop(state);
    // An agent could start until the record was gone.
    crate::conversation::forget(inner, &session.id);
    end_late_terminals(inner, &session);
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

/// Refuses text that names no terminal when it would go to a shell of a session whose agents all ended: it was meant for the agent, and
/// the shell would run it as a command. A session started with no agent still sends it to its shell.
pub(crate) fn refuse_shell_for_agent(inner: &Arc<Inner>, session: &str, role: Role) -> Result<(), RpcError> {
    if role == Role::Agent {
        return Ok(());
    }
    let rows = agent_rows::rows(&inner.state(), session);
    let Some(last) = rows.iter().max_by_key(|row| (row.active_at, row.created_at)) else { return Ok(()) };
    Err(RpcError::new(ErrorKind::Conflict, format!("session {session} has no agent that runs ({} is {}), so nothing was typed", last.name, last.state.as_str()))
        .hint(format!("ktrl session open {session} agent brings it back; name a terminal (--terminal shell) to type into a shell")))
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

/// A read as slow as a slow op logs where its time went, beside the server's slow-op line: finding the terminal (core's
/// terminal lists), core's `terminal.read` of `lines`, and for an agent the screen paint (attach, the wait for quiet frames,
/// how the paint ended, and the plain read after a paint with no frame).
/// An agent's read has a line from `SLOW_AGENT_READ` on.
#[allow(clippy::too_many_arguments)]
fn log_slow_read(took: Duration, caller: Option<&Caller>, terminal: &str, role: Role, lines: usize, find: Duration, read: Duration, screen: Option<&ScreenSteps>) {
    let caller = caller.map_or("-", |c| c.id.as_str());
    let took_ms = took.as_millis() as u64;
    match read_line_level(took, role) {
        Some(tracing::Level::WARN) => tracing::warn!(%terminal, caller, took_ms, "slow session.read: {}", read_steps(lines, find, read, screen)),
        Some(_) => tracing::info!(%terminal, caller, took_ms, "session.read of an agent: {}", read_steps(lines, find, read, screen)),
        None => {}
    }
}

fn read_line_level(took: Duration, role: Role) -> Option<tracing::Level> {
    if took >= crate::server::SLOW_OP {
        return Some(tracing::Level::WARN);
    }
    (role == Role::Agent && took >= SLOW_AGENT_READ).then_some(tracing::Level::INFO)
}

fn read_steps(lines: usize, find: Duration, read: Duration, screen: Option<&ScreenSteps>) -> String {
    let ms = |d: Duration| d.as_millis();
    let mut line = format!("find_ms={} read_ms={} lines={lines}", ms(find), ms(read));
    if let Some(s) = screen {
        let opt = |d: Option<Duration>| d.map_or_else(|| "-".to_owned(), |d| d.as_millis().to_string());
        let ended = if s.ended.is_empty() { "-" } else { s.ended };
        line.push_str(&format!(" screen_ms={} attach_ms={} paint_wait_ms={} paint_ended={ended} plain_read_ms={}", ms(s.total), opt(s.attach), opt(s.wait), opt(s.plain_read)));
    }
    line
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
        let started = Instant::now();
        let lines = input.lines.unwrap_or(DEFAULT_LINES);
        let (terminal, conversation) = crate::agent_address::terminal_target(inner, caller, &input.session, input.agent.as_deref(), input.terminal.as_deref())?;
        if let Some(read) = crate::conversation::read::read(inner, &input.session, conversation.as_deref(), lines)? {
            return Ok(read);
        }
        let (session, terminal, address, role) = target(inner, &input.session, terminal.as_deref())?;
        let found = started.elapsed();
        let read_at = Instant::now();
        let read = inner.terminals.read(&address, lines)?;
        let read_took = read_at.elapsed();
        let (input, screen) = if role == Role::Agent {
            let (screen, steps) = inner.terminals.screen_timed(&address);
            (sessions::input::read(&screen?), Some(steps))
        } else {
            (None, None)
        };
        log_slow_read(started.elapsed(), caller, &address, role, lines, found, read_took, screen.as_ref());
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
        let (session, _, address, role) = target(inner, &input.session, terminal)?;
        crate::terminals::note_typed(&mut inner.state(), &address);
        match &input.text {
            Some(text) => {
                if input.agent.is_none() && input.terminal.is_none() {
                    refuse_shell_for_agent(inner, &session, role)?;
                }
                crate::terminals::refuse_shell_at(inner.terminals.as_ref(), &address, &session)?;
                let result = send_text_last(inner.terminals.as_ref(), &address, text, &input.options)?;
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
    fn a_read_of_an_agent_has_a_line_long_before_a_slow_op_has_one() {
        let level = |ms, role| read_line_level(Duration::from_millis(ms), role);
        assert_eq!(level(249, Role::Agent), None);
        assert_eq!(level(250, Role::Agent), Some(tracing::Level::INFO));
        assert_eq!(level(1999, Role::Shell), None);
        assert_eq!(level(2000, Role::Shell), Some(tracing::Level::WARN));
        assert_eq!(level(2000, Role::Agent), Some(tracing::Level::WARN));
    }

    #[test]
    fn a_slow_read_names_each_step_and_how_the_paint_ended() {
        let ms = Duration::from_millis;
        let screen = ScreenSteps { total: ms(2010), attach: Some(ms(4)), wait: Some(ms(2003)), ended: "busy", plain_read: None };
        assert_eq!(read_steps(50, ms(30), ms(120), Some(&screen)), "find_ms=30 read_ms=120 lines=50 screen_ms=2010 attach_ms=4 paint_wait_ms=2003 paint_ended=busy plain_read_ms=-");
        assert_eq!(read_steps(50, ms(30), ms(2600), None), "find_ms=30 read_ms=2600 lines=50", "a shell has no screen step");
    }

    /// A branch switch answers after this refresh, so a checkout whose git hangs, in this daemon or (in tests) in another
    /// one of the process, must not hold it up.
    #[test]
    fn a_refresh_waits_for_no_other_checkout_and_no_other_daemon() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| {
            let home = root.path().join(name);
            let daemon = crate::Daemon::open_for_test(&home);
            for id in ["s-slow", "s-quick"] {
                let checkout = home.join(id);
                std::fs::create_dir_all(&checkout).unwrap();
                test_support::repo_with_commit(&checkout);
                std::fs::write(checkout.join("new.txt"), "x").unwrap();
            }
            (daemon, home)
        };
        let add_sessions = |daemon: &crate::Daemon, home: &Path| {
            for id in ["s-slow", "s-quick"] {
                let checkout = home.join(id);
                let session = sessions::new_session(id.into(), id.into(), checkout.to_string_lossy().into_owned(), String::new(), false, Default::default(), Timestamp(1));
                daemon.inner.state().sessions.save(&session).unwrap();
            }
        };
        let ((one, home), (two, other_home)) = (open("one"), open("two"));
        let slow = one.inner.checkout_turns.of(&home.join("s-slow"));
        let _reading = lock(&slow);
        // Only now: the daemon's own git poll reads every session it has, and would read the slow one before its checkout is held.
        add_sessions(&one, &home);
        add_sessions(&two, &other_home);

        for (daemon, id) in [(&one, "s-quick"), (&two, "s-slow")] {
            let inner = Arc::clone(&daemon.inner);
            std::thread::spawn(move || refresh_git_status(&inner, id));
            test_support::wait_for("the refreshed status", || daemon.inner.state().live.git.get(id).is_some_and(|git| git.dirty == 1));
        }
        assert!(!one.inner.state().live.git.contains_key("s-slow"), "a refresh reads only its own session");
        one.stop();
        two.stop();
    }

    #[test]
    fn a_quiet_checkouts_next_check_waits_longer_each_time_up_to_a_minute() {
        let gaps: Vec<u64> = [0, 1, 2, 3, 4, 5, 500].map(|unchanged| quiet_gap(Duration::from_secs(5), unchanged).as_secs()).into();
        assert_eq!(gaps, [5, 10, 20, 40, 60, 60, 60]);
    }

    /// One session in a repository, whose last check a test can make as old as it likes. No daemon, so no thread polls beside the test.
    struct Polled {
        state: State,
        session: Session,
        checkout: tempfile::TempDir,
    }

    impl Polled {
        fn new() -> Self {
            let checkout = tempfile::tempdir().unwrap();
            test_support::repo_with_commit(checkout.path());
            let mut state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), runs::RunStore::open_in_memory().unwrap());
            let session = sessions::new_session("s-1".into(), "one".into(), checkout.path().to_string_lossy().into_owned(), String::new(), false, Default::default(), Timestamp(1));
            state.sessions.save(&session).unwrap();
            let mut polled = Polled { state, session, checkout };
            assert!(polled.pass(), "a session with no read yet is due");
            polled
        }

        /// One pass of the poll. Whether it ran git.
        fn pass(&mut self) -> bool {
            let (previous, due) = next_read(&self.state, &self.session, Duration::from_secs(5));
            if due {
                let read = git::read_status(self.checkout.path(), previous.as_ref());
                count_quiet(&mut self.state, "s-1", previous.as_ref(), read.as_ref());
                record_read(&mut self.state, &self.session, read);
            }
            due
        }

        /// Whether a pass `secs` after the last check runs git for the session.
        fn checks_after(&mut self, secs: u64) -> bool {
            self.state.live.git_reads.get_mut("s-1").unwrap().checked_at = Instant::now().checked_sub(Duration::from_secs(secs)).unwrap();
            self.pass()
        }

        fn rest(&mut self) {
            for secs in [5, 10, 20, 40] {
                assert!(self.checks_after(secs), "{secs} s");
            }
            assert!(!self.checks_after(40), "a minute from now on");
        }

        fn dirty(&self) -> u32 {
            self.state.live.git["s-1"].dirty
        }
    }

    #[test]
    fn a_quiet_session_is_checked_less_often_until_its_checkout_changes() {
        let mut polled = Polled::new();
        assert!(polled.checks_after(5));
        assert!(!polled.checks_after(5), "one check found nothing new: 10 s now");
        assert!(polled.checks_after(10) && polled.checks_after(20) && polled.checks_after(40));
        std::fs::write(polled.checkout.path().join("new.txt"), "x").unwrap();
        assert!(!polled.checks_after(40));
        assert_eq!(polled.dirty(), 0, "late by at most a minute");
        assert!(polled.checks_after(60));
        assert_eq!(polled.dirty(), 1);
        assert!(polled.checks_after(5), "a change brings the short gap back");
    }

    #[test]
    fn a_session_on_screen_is_checked_at_once_and_stays_current() {
        let mut polled = Polled::new();
        polled.rest();
        let shown = |ids: &[&str]| Some(ids.iter().map(|id| (*id).to_owned()).collect());
        assert!(polled.state.apps.report("app-a", false, shown(&["s-1"])));
        for _ in 0..4 {
            assert!(polled.checks_after(5));
        }
        polled.state.apps.report("app-a", false, shown(&[]));
        assert!(polled.checks_after(5) && !polled.checks_after(5), "off screen it rests again");
    }

    #[test]
    fn a_working_agents_session_stays_current_and_the_end_of_its_turn_is_checked_soon() {
        let mut polled = Polled::new();
        let at = |polled: &mut Polled, status: &str, turn: u64| {
            let mut agent = terminal("t1", &[(SESSION_LABEL, "s-1"), (ROLE_LABEL, "agent"), (TERMINAL_LABEL, "claude")]);
            agent.status = serde_json::from_value(serde_json::json!({ "state": status })).unwrap();
            agent.turn = turn;
            set_live(&mut polled.state, [agent]);
        };
        at(&mut polled, "working", 1);
        for _ in 0..4 {
            assert!(polled.checks_after(5));
        }
        at(&mut polled, "idle", 2);
        polled.rest();
        at(&mut polled, "idle", 3);
        assert!(polled.checks_after(5), "a turn that started and ended between two checks counts too");
    }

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
        use sessions::view::AGENT_DRIVER_LABEL;
        let mut state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), runs::RunStore::open_in_memory().unwrap());
        let mut session = sessions::new_session("s-1".into(), "one".into(), "/w".into(), String::new(), false, Default::default(), Timestamp(1));
        session.updated_at = Timestamp(2);
        state.sessions.save(&session).unwrap();
        let row = |name: &str, driver: &str, view: AgentView, conversation: Option<&str>, at: i64| AgentRecord {
            conversation: conversation.map(str::to_owned),
            created_at: Timestamp(at),
            ..agent_rows::new_row("s-1", name, driver, Some(&Identity::of(driver)), view)
        };
        state.sessions.upsert_agent(&row("claude", "claude", AgentView::Terminal, None, 1)).unwrap();
        state.sessions.upsert_agent(&row("pi", "pi", AgentView::Conversation, Some("pi-id"), 2)).unwrap();
        let claude = terminal("t1", &[(ROLE_LABEL, "agent"), (TERMINAL_LABEL, "claude")]);
        let codex = terminal("t2", &[(ROLE_LABEL, "agent"), (TERMINAL_LABEL, "codex"), (AGENT_DRIVER_LABEL, "codex"), (AGENT_SESSION_LABEL, "codex-id")]);
        let shell = terminal("t3", &[(ROLE_LABEL, "shell"), (TERMINAL_LABEL, "shell")]);
        state.live.terminals.insert("s-1".into(), vec![claude, codex, shell]);

        let shown = view(&state, &session);
        let rows: Vec<_> = shown.agents.iter().map(|a| (a.name.as_str(), a.driver.as_deref(), a.view.as_str(), a.state, a.conversation.as_deref(), a.terminal.as_deref())).collect();
        assert_eq!(
            rows,
            [
                ("claude", Some("claude"), "terminal", AgentState::Running, None, Some("t1")),
                ("pi", Some("pi"), "conversation", AgentState::Running, Some("pi-id"), None),
                ("codex", Some("codex"), "terminal", AgentState::Running, Some("codex-id"), Some("t2")),
            ]
        );
        assert!(shown.session.props.get("conversations").is_none(), "the record carries no extras: each agent is in `agents`");

        session.state = SessionState::Stopped;
        state.sessions.save(&session).unwrap();
        state.sessions.set_agent_state("s-1", "claude", AgentState::Stopped, Timestamp(3)).unwrap();
        state.sessions.set_agent_state("s-1", "pi", AgentState::Stopped, Timestamp(3)).unwrap();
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
