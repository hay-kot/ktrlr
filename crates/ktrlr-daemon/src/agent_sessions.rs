//! Coding sessions (agent layer): records in the session store, terminals in
//! core. Create and recycle port Hive's session service with the full-clone
//! strategy. A watcher follows core's events through a `StatusBoard` keyed by
//! the session label and publishes a session whenever its view changes.
//!
//! Git and core calls run outside the state lock; only reads and writes of
//! the store and the published views take it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use core_client::types::{Labels, RunSpec, Terminal};
use core_client::watch::{Change, StatusBoard};
use ktrlr_ops::agent::repos::{RepoList, RepoListOut};
use ktrlr_ops::agent::sessions::{CloneStrategy, SessionCreate, SessionCreateIn, SessionDelete, SessionDeleteOut, SessionList, SessionListOut, SessionRead, SessionReadOut, SessionRecycle, SessionRisk, SessionRiskOut, SessionSend, SessionShow, SessionStart, SessionStop, SessionUpdate, StateFilter};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use ktrlr_tasks::Timestamp;
use serde_json::Value;
use sessions::view::{ROLE_LABEL, Role, SEEN_LABEL, SESSION_LABEL, SessionTerminal, SessionView, TERMINAL_LABEL, shown_status};
use sessions::{Launch, Risk, Session, SessionError, State as SessionState, discover, git, remote, worktree};

use crate::terminals::{DEFAULT_LINES, send_options, sent};
use crate::{Inner, Router, State, lock};

const DEFAULT_AGENT: &str = "claude";
const DEFAULT_SHELL: &str = "shell";

/// What the watcher knows about each session's terminals, and the views last published.
#[derive(Default)]
pub struct LiveSessions {
    /// By session id. Empty until the first core snapshot or listing.
    terminals: BTreeMap<String, Vec<Terminal>>,
    /// The last view sent for each session, so an unchanged one is not sent again.
    published: BTreeMap<String, SessionView>,
    /// The watcher has applied a snapshot from core, so `terminals` is current.
    loaded: bool,
}

pub(crate) fn session_error(error: SessionError) -> RpcError {
    match error {
        SessionError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        SessionError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        SessionError::Conflict(message) => RpcError::new(ErrorKind::Conflict, message),
        SessionError::Git(message) => RpcError::new(ErrorKind::Unavailable, message),
        SessionError::TooNew => RpcError::new(ErrorKind::Unavailable, error.to_string()),
        SessionError::Db(cause) => {
            tracing::error!(error = %cause, "session store failed");
            RpcError::new(ErrorKind::Internal, "internal error")
        }
    }
}

fn session_terminal(t: &Terminal) -> SessionTerminal {
    let label = |key: &str| t.labels.get(key).filter(|v| !v.is_empty());
    let seen = label(SEEN_LABEL).and_then(|v| v.parse().ok());
    SessionTerminal {
        name: label(TERMINAL_LABEL).cloned().unwrap_or_else(|| t.address.clone()),
        role: if label(ROLE_LABEL).map(String::as_str) == Some(Role::Agent.as_str()) { Role::Agent } else { Role::Shell },
        address: t.address.clone(),
        status: t.status.as_ref().map(|s| shown_status(&s.state, t.turn, seen).to_owned()),
        report: t.status.as_ref().map(|s| sessions::view::Report { state: s.state.clone(), app: s.app.clone(), kind: s.kind.clone(), msg: s.msg.clone() }),
        turn: t.turn,
    }
}

fn view(live: &LiveSessions, session: &Session) -> SessionView {
    let terminals = if session.state == SessionState::Active {
        live.terminals.get(&session.id).map(|ts| ts.iter().filter(|t| t.state.is_empty() || t.state == "live").map(session_terminal).collect()).unwrap_or_default()
    } else {
        Vec::new()
    };
    SessionView::new(session.clone(), git::branch(Path::new(&session.path)), terminals)
}

/// Sends the session's view as `kind` when it differs from the last one sent.
fn publish(state: &mut State, session: &Session, kind: &str) -> SessionView {
    let current = view(&state.live, session);
    if state.live.published.get(&session.id) != Some(&current) || kind == "session.created" {
        match serde_json::to_value(&current) {
            Ok(data) => state.hub.publish(Topic::Sessions, kind, data),
            Err(e) => tracing::error!(error = %e, "cannot serialize a session"),
        }
        state.live.published.insert(session.id.clone(), current.clone());
    }
    current
}

/// Replaces the live terminals and publishes every session whose view moved.
fn set_live(state: &mut State, terminals: impl IntoIterator<Item = Terminal>) {
    let mut by_session: BTreeMap<String, Vec<Terminal>> = BTreeMap::new();
    for t in terminals {
        if let Some(id) = t.labels.get(SESSION_LABEL).filter(|v| !v.is_empty()) {
            by_session.entry(id.clone()).or_default().push(t);
        }
    }
    state.live.terminals = by_session;
    state.live.loaded = true;
    let Ok(all) = state.sessions.list() else { return };
    for session in all.iter().filter(|s| s.state == SessionState::Active) {
        publish(state, session, "session.updated");
    }
}

/// The active and stopped sessions as the `sessions` snapshot has them.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let all = state.sessions.list().map_err(session_error)?;
    all.iter()
        .filter(|s| s.state.holds_name())
        .map(|s| serde_json::to_value(view(&state.live, s)).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string())))
        .collect()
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
    let inner = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("ktrl-sessions".into()).spawn(move || watch(&inner));
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the session watcher");
    }
}

fn watch(inner: &Arc<Inner>) {
    let mut backoff = Duration::from_secs(1);
    while !inner.stopping.load(Ordering::SeqCst) {
        match inner.terminals.watch() {
            Ok(mut stream) => {
                backoff = Duration::from_secs(1);
                let mut board = StatusBoard::new(SESSION_LABEL);
                loop {
                    let changes = stream.next();
                    let closed = changes.iter().any(|c| matches!(c, Change::Closed));
                    for change in &changes {
                        board.apply(change);
                    }
                    set_live(&mut inner.state(), board.all().cloned());
                    if closed {
                        break;
                    }
                }
                tracing::info!("the herdr-core event stream ended; watching again");
            }
            Err(e) => tracing::warn!("cannot watch herdr-core terminals: {}", e.message),
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

/// Lists the session's terminals from core when the watcher has not loaded them yet.
fn refresh_if_cold(inner: &Arc<Inner>) {
    ensure_watching(inner);
    if inner.state().live.loaded {
        return;
    }
    match inner.terminals.list(&Labels::new(), false) {
        Ok(terminals) => set_live(&mut inner.state(), terminals),
        Err(e) => tracing::debug!("cannot list core terminals: {}", e.message),
    }
}

fn resolve(state: &State, reference: &str) -> Result<Session, RpcError> {
    state.sessions.resolve(reference).map_err(session_error)
}

/// The login shell's argv that runs the agent command in it, then stays as an
/// interactive shell when the agent exits (the app's `unix_agent_argv`). The
/// prompt is a separate argument, so no quoting of it is needed.
pub(crate) fn agent_argv(shell: &str, agent: &str, prompt: Option<&str>) -> Vec<String> {
    let name = Path::new(shell).file_name().and_then(|s| s.to_str()).unwrap_or_default();
    let mut argv: Vec<String> = match name {
        "sh" | "bash" | "zsh" | "dash" | "ksh" => vec![shell.into(), "-lic".into(), format!("{agent} \"$@\"; exec \"$0\" -li"), shell.into()],
        "fish" => vec![shell.into(), "-lic".into(), format!("{agent} $argv; exec {shell} -li")],
        // Other shells cannot parse the wrapper: sh runs the agent, then the person's shell takes over.
        _ => vec!["/bin/sh".into(), "-lc".into(), format!("{agent} \"$@\"; exec \"$0\" -i"), shell.into()],
    };
    argv.extend(prompt.map(str::to_owned));
    argv
}

/// The terminal name an agent command goes by: its program's file name.
pub(crate) fn agent_name(agent: &str) -> String {
    let program = agent.split_whitespace().find(|w| !w.contains('=')).unwrap_or(DEFAULT_AGENT);
    let base = Path::new(program).file_name().and_then(|s| s.to_str()).unwrap_or(program);
    let name: String = base.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if name.is_empty() { "agent".into() } else { name }
}

fn run_spec(session: &Session, name: &str, role: Role, argv: Vec<String>) -> RunSpec {
    let mut spec = RunSpec::new(argv);
    spec.cwd = Some(session.path.clone());
    spec.env.insert("KTRLR_SESSION".into(), session.id.clone());
    // ktrlr.space and ktrlr.tab make the app adopt the terminal into a space
    // named for the session, one tab per terminal.
    let labels = [
        (SESSION_LABEL, session.id.clone()),
        (TERMINAL_LABEL, name.to_owned()),
        (ROLE_LABEL, role.as_str().to_owned()),
        ("ktrlr.space", session.id.clone()),
        ("ktrlr.tab", format!("{}:{name}", session.id)),
        (SEEN_LABEL, "0".to_owned()),
    ];
    spec.labels = labels.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    spec
}

/// Hive's `refreshRecycled`: point the clone at `remote` and pull. None when
/// it cannot be reused. A pull failure against an unchanged remote marks it
/// corrupted; a failure after rewriting origin restores the old URL and leaves
/// it recycled, since a wrong URL says nothing about the clone.
fn refresh_recycled(inner: &Arc<Inner>, old: &Session, remote: &str) -> bool {
    let path = Path::new(&old.path);
    let rewritten = old.remote != remote;
    if rewritten && git::set_remote_url(path, remote).is_err() {
        let _ = git::set_remote_url(path, &old.remote);
        return false;
    }
    match git::pull(path) {
        Ok(()) => true,
        Err(e) if rewritten => {
            tracing::warn!(session = %old.id, "pull failed with a new remote, keeping the clone recycled: {e}");
            let _ = git::set_remote_url(path, &old.remote);
            false
        }
        Err(e) => {
            tracing::warn!(session = %old.id, "pull failed, marking the clone corrupted: {e}");
            mark(inner, old, SessionState::Corrupted);
            false
        }
    }
}

fn mark(inner: &Arc<Inner>, session: &Session, to: SessionState) -> SessionView {
    let mut next = session.clone();
    next.state = to;
    next.updated_at = Timestamp::now();
    let mut state = inner.state();
    if let Err(e) = state.sessions.save(&next) {
        tracing::error!(session = %next.id, error = %e, "cannot save a session");
    }
    state.live.terminals.remove(&next.id);
    publish(&mut state, &next, "session.updated")
}

fn create(inner: &Arc<Inner>, input: SessionCreateIn) -> Result<SessionView, RpcError> {
    if let Some(machine) = input.machine.as_deref().filter(|m| *m != sessions::LOCAL_MACHINE) {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("machine {machine:?} is not connected")).hint("only local sessions can start until remote daemons land"));
    }
    let agent = (!input.no_agent).then(|| input.agent.clone().unwrap_or_else(|| DEFAULT_AGENT.into()));
    let shells = if input.terminals.is_empty() { vec![DEFAULT_SHELL.to_owned()] } else { input.terminals.clone() };
    let agent_terminal = agent.as_deref().map(agent_name);
    if let Some(name) = agent_terminal.as_ref().filter(|n| shells.contains(n)) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("terminal {name:?} is the agent's name; give the shell another")));
    }

    let strategy = match &input.remote {
        Some(r) => input.clone.or_else(|| lock(&inner.config).repos.iter().find(|e| remote::equivalent(&e.remote, r)).and_then(|e| e.clone)).unwrap_or_default(),
        None => CloneStrategy::Full,
    };
    let (name, recyclable) = {
        let state = inner.state();
        let name = state.sessions.claim_name(&input.name, None).map_err(session_error)?;
        let recyclable = match &input.remote {
            Some(r) if strategy == CloneStrategy::Full => state.sessions.list().map_err(session_error)?.into_iter().find(|s| {
                let path = Path::new(&s.path);
                s.state == SessionState::Recycled && s.owned && remote::equivalent(&s.remote, r) && path.is_dir() && !worktree::is_worktree(path)
            }),
            _ => None,
        };
        (name, recyclable)
    };
    let mut added_worktree = None;

    let (path, remote, owned, replaces) = match (input.path, input.remote) {
        (Some(path), _) => {
            let path = std::fs::canonicalize(&path).ok().filter(|p| p.is_dir()).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{path} is not a folder on this machine")))?;
            let origin = git::origin(&path).unwrap_or_default();
            (path, origin, false, None)
        }
        (None, Some(remote)) if strategy == CloneStrategy::Worktree => {
            let id = sessions::random_chars(6);
            let dest = inner.repos_dir.join(format!("{}-wt-{id}", remote::repo_name(&remote)));
            let branch = worktree_branch(&sessions::name::slugify(&name), &id);
            let base = worktree::base_dir(&inner.repos_dir, &remote);
            let base_lock = worktree::lock(&base);
            let _held = base_lock.lock().unwrap_or_else(|e| e.into_inner());
            let default = worktree::ensure_base(&base, &remote).map_err(session_error)?;
            worktree::add(&base, &dest, &branch, &default).map_err(session_error)?;
            added_worktree = Some((base, dest.clone(), branch));
            (dest, remote, true, None)
        }
        (None, Some(remote)) => match recyclable.filter(|old| refresh_recycled(inner, old, &remote)) {
            Some(old) => (PathBuf::from(&old.path), remote, true, Some(old.id)),
            None => {
                let dest = inner.repos_dir.join(format!("{}-{}", remote::repo_name(&remote), sessions::random_chars(6)));
                git::clone(&remote, &dest).map_err(session_error)?;
                (dest, remote, true, None)
            }
        },
        (None, None) => unreachable!("validate requires remote or path"),
    };

    let mut session = sessions::new_session(sessions::new_id(), name, path.to_string_lossy().into_owned(), remote, owned, input.props.unwrap_or_default(), Timestamp::now());
    session.launch = Launch { agent: agent.clone(), terminals: shells.clone() };
    let stored = {
        let mut state = inner.state();
        // Another create may have taken the name while this one cloned.
        let stored = state.sessions.claim_name(&session.name, None).and_then(|_| match &replaces {
            Some(old) => state.sessions.replace(old, &session),
            None => state.sessions.save(&session),
        });
        if stored.is_ok() {
            publish(&mut state, &session, "session.created");
        }
        stored
    };
    if let Err(e) = stored {
        if let Some((base, path, branch)) = &added_worktree {
            let base_lock = worktree::lock(base);
            let _held = base_lock.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(cleanup) = worktree::remove(base, path, Some(branch)) {
                tracing::warn!(path = %path.display(), "cannot remove the worktree of a session that was not saved: {cleanup}");
            }
        }
        return Err(session_error(e));
    }

    start_terminals(inner, &session, input.prompt.as_deref())
}

/// Starts the agent and shells the session was launched with, in its checkout, and
/// publishes the session with them. The session must already be stored as active.
fn start_terminals(inner: &Arc<Inner>, session: &Session, prompt: Option<&str>) -> Result<SessionView, RpcError> {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let mut specs = Vec::new();
    if let Some(agent) = &session.launch.agent {
        specs.push(run_spec(session, &agent_name(agent), Role::Agent, agent_argv(&shell, agent, prompt)));
    }
    specs.extend(session.launch.terminals.iter().map(|name| run_spec(session, name, Role::Shell, Vec::new())));
    let failed: Vec<String> = specs.iter().filter_map(|spec| inner.terminals.run(spec).err().map(|e| format!("{}: {}", spec.labels[TERMINAL_LABEL], e.message))).collect();

    ensure_watching(inner);
    let terminals = inner.terminals.list(&Labels::from([(SESSION_LABEL.to_owned(), session.id.clone())]), false).unwrap_or_default();
    let view = {
        let mut state = inner.state();
        state.live.terminals.insert(session.id.clone(), terminals);
        publish(&mut state, session, "session.updated")
    };
    if !failed.is_empty() {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("session {} started without some terminals: {}", session.id, failed.join("; "))).hint(format!("stop it with `ktrl session stop {}`, fix the cause, then start it again", session.id)));
    }
    Ok(view)
}

/// The branch a worktree session starts on.
fn worktree_branch(slug: &str, id: &str) -> String {
    format!("ktrlr/{slug}-{id}")
}

/// A worktree the daemon added, found from its folder: a `.git` file, or for a
/// folder deleted by hand, the `<repo>-wt-<id>` name directly in the repos folder.
/// Answers the shared clone and the branch to delete.
fn added_worktree(inner: &Inner, session: &Session) -> Option<(PathBuf, String)> {
    let path = Path::new(&session.path);
    if !session.owned || session.remote.is_empty() {
        return None;
    }
    let id = path.file_name()?.to_str()?.rsplit_once("-wt-").map(|(_, id)| id.to_owned());
    let gone_worktree = !path.exists() && path.parent() == Some(inner.repos_dir.as_path()) && id.as_ref().is_some_and(|id| id.len() == 6);
    if !worktree::is_worktree(path) && !gone_worktree {
        return None;
    }
    let branch = git::branch(path).or_else(|| id.map(|id| worktree_branch(&session.slug, &id)))?;
    Some((worktree::base_dir(&inner.repos_dir, &session.remote), branch))
}

/// Removes a worktree and its branch under the shared clone's lock. When the
/// shared clone is gone, only the worktree folder is left to delete.
fn remove_worktree(session: &Session, base: &Path, branch: &str) -> Result<bool, RpcError> {
    let base_lock = worktree::lock(base);
    let _held = base_lock.lock().unwrap_or_else(|e| e.into_inner());
    let existed = Path::new(&session.path).exists();
    if base.join("HEAD").is_file() {
        worktree::remove(base, Path::new(&session.path), Some(branch)).map_err(session_error)?;
    } else if existed {
        std::fs::remove_dir_all(&session.path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot remove {}: {e}", session.path)))?;
    }
    Ok(existed)
}

/// Ends a worktree session's terminals, then removes its worktree and branch.
/// Unlike a clone it is not kept for reuse: the shared clone already makes the next create fast.
fn recycle_worktree(inner: &Arc<Inner>, session: &Session, base: &Path, branch: &str) -> Result<SessionView, RpcError> {
    kill_terminals(inner, session)?;
    remove_worktree(session, base, branch)?;
    Ok(mark(inner, session, SessionState::Recycled))
}

/// Ends every terminal core has for the session. Core ends a terminal with its
/// sub-agents (docs/commands.md, `terminal.kill`); whether it also ends processes
/// the terminal's programs detached is core's own rule, not enforced here.
fn kill_terminals(inner: &Arc<Inner>, session: &Session) -> Result<(), RpcError> {
    let terminals = inner.terminals.list(&Labels::from([(SESSION_LABEL.to_owned(), session.id.clone())]), true)?;
    for t in terminals {
        if let Err(e) = inner.terminals.kill(&t.address)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

fn risk_out(session: &Session, risk: Risk) -> SessionRiskOut {
    SessionRiskOut { session: session.id.clone(), owned: session.owned, risk }
}

/// Refuses to touch a checkout the daemon made while it holds work that would be
/// lost, unless `force`. The risk travels in the error's `detail` for clients.
fn refuse_at_risk(session: &Session, force: bool) -> Result<(), RpcError> {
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

fn wrong_state(session: &Session) -> RpcError {
    RpcError::new(ErrorKind::Conflict, format!("session {} is {}", session.id, session.state.as_str()))
}

fn recycle(inner: &Arc<Inner>, reference: &str, force: bool) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if !session.state.holds_name() {
        return Err(wrong_state(&session));
    }
    refuse_at_risk(&session, force)?;
    if let Some((base, branch)) = added_worktree(inner, &session) {
        return recycle_worktree(inner, &session, &base, &branch);
    }
    let path = Path::new(&session.path);
    if session.owned {
        if let Err(e) = git::is_valid_repo(path) {
            mark(inner, &session, SessionState::Corrupted);
            return Err(RpcError::new(ErrorKind::Conflict, format!("session {} has a broken checkout and is now corrupted: {e}", session.id)));
        }
        git::recycle(path).map_err(session_error)?;
    }
    kill_terminals(inner, &session)?;
    Ok(mark(inner, &session, SessionState::Recycled))
}

fn stop(inner: &Arc<Inner>, reference: &str) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.state != SessionState::Active {
        return Err(wrong_state(&session));
    }
    kill_terminals(inner, &session)?;
    Ok(mark(inner, &session, SessionState::Stopped))
}

fn start(inner: &Arc<Inner>, reference: &str) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if session.state != SessionState::Stopped {
        return Err(wrong_state(&session));
    }
    if !Path::new(&session.path).is_dir() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the checkout of session {} is gone: {}", session.id, session.path)).hint(format!("delete the session with `ktrl session delete {}`", session.id)));
    }
    mark(inner, &session, SessionState::Active);
    let active = Session { state: SessionState::Active, ..session };
    start_terminals(inner, &active, None)
}

fn risk(inner: &Arc<Inner>, reference: &str) -> Result<SessionRiskOut, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let risk = git::risk(Path::new(&session.path));
    Ok(risk_out(&session, risk))
}

/// Whether the folder is one the daemon may delete: a clone it made under its own repos folder.
fn owned_clone_folder(inner: &Inner, session: &Session) -> bool {
    let path = Path::new(&session.path);
    session.owned && path != inner.repos_dir && path.starts_with(&inner.repos_dir)
}

fn delete(inner: &Arc<Inner>, reference: &str, force: bool) -> Result<SessionDeleteOut, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    refuse_at_risk(&session, force)?;
    kill_terminals(inner, &session)?;
    let removed = match added_worktree(inner, &session) {
        Some((base, branch)) => remove_worktree(&session, &base, &branch)?,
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
    state.sessions.delete(&session.id).map_err(session_error)?;
    state.live.terminals.remove(&session.id);
    state.live.published.remove(&session.id);
    state.hub.publish(Topic::Sessions, "session.deleted", serde_json::json!({ "id": session.id }));
    Ok(SessionDeleteOut { id: session.id, removed })
}

/// The session and the address of its named terminal (its agent by default),
/// from a fresh core listing.
fn target(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<(String, String, String), RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let terminals = inner.terminals.list(&Labels::from([(SESSION_LABEL.to_owned(), session.id.clone())]), false)?;
    let view = SessionView::new(session, None, terminals.iter().map(session_terminal).collect());
    let found = view.terminal(terminal).ok_or_else(|| {
        let what = terminal.map_or_else(|| "no terminal".to_owned(), |t| format!("no terminal {t:?}"));
        RpcError::new(ErrorKind::NotFound, format!("session {} has {what}", view.session.id))
    })?;
    Ok((view.session.id.clone(), found.name.clone(), found.address.clone()))
}

fn wants(filter: StateFilter, state: SessionState) -> bool {
    match filter {
        StateFilter::All => true,
        StateFilter::Active => state == SessionState::Active,
        StateFilter::Stopped => state == SessionState::Stopped,
        StateFilter::Recycled => state == SessionState::Recycled,
        StateFilter::Corrupted => state == SessionState::Corrupted,
    }
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => std::env::home_dir().unwrap_or_else(|| "/".into()),
        Some(rest) if rest.starts_with('/') => std::env::home_dir().unwrap_or_else(|| "/".into()).join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

/// The config and the session list are read under their locks; the folder scan runs after both are released.
fn list_repos(inner: &Inner, machine: Option<&str>) -> Result<RepoListOut, RpcError> {
    let config = lock(&inner.config).clone();
    let stored = inner.state().sessions.list().map_err(session_error)?;
    let roots: Vec<PathBuf> = config.workspaces.iter().map(|r| expand_home(r)).collect();
    let scan = discover::scan_roots(&roots);
    for (root, error) in &scan.unreadable {
        tracing::warn!(root = %root.display(), %error, "workspace skipped");
    }
    let configured = config.repos.iter().map(|r| discover::config_repo(&r.remote, r.path.as_deref().map(|p| expand_home(p).to_string_lossy().into_owned()))).collect();
    let mut repos = discover::merge(configured, scan.repos, &stored);
    repos.retain(|r| machine.is_none_or(|m| r.machine == m));
    Ok(RepoListOut { repos })
}

pub fn session_handlers(router: &mut Router) {
    router.bind_free::<RepoList>(|inner, _, input| list_repos(inner, input.machine.as_deref()));

    router.bind_free::<SessionCreate>(|inner, _, input| create(inner, input));

    router.bind_free::<SessionList>(|inner, _, input| {
        refresh_if_cold(inner);
        let state = inner.state();
        let all = state.sessions.list().map_err(session_error)?;
        let sessions = all.iter().filter(|s| input.state.map_or(s.state.holds_name(), |filter| wants(filter, s.state)) && input.repo.as_ref().is_none_or(|r| s.repo.eq_ignore_ascii_case(r))).map(|s| view(&state.live, s)).collect();
        Ok(SessionListOut { sessions })
    });

    router.bind_free::<SessionShow>(|inner, _, input| {
        refresh_if_cold(inner);
        let state = inner.state();
        let session = resolve(&state, &input.session)?;
        Ok(view(&state.live, &session))
    });

    router.bind_free::<SessionUpdate>(|inner, _, input| {
        let mut state = inner.state();
        let updated = state.sessions.update(&input.id, input.name.as_deref(), &input.props.unwrap_or_default(), Timestamp::now()).map_err(session_error)?;
        Ok(publish(&mut state, &updated, "session.updated"))
    });

    router.bind_free::<SessionStop>(|inner, _, input| stop(inner, &input.session));

    router.bind_free::<SessionStart>(|inner, _, input| start(inner, &input.session));

    router.bind_free::<SessionRisk>(|inner, _, input| risk(inner, &input.session));

    router.bind_free::<SessionRecycle>(|inner, _, input| recycle(inner, &input.session, input.force));

    router.bind_free::<SessionDelete>(|inner, _, input| delete(inner, &input.session, input.force));

    router.bind_free::<SessionRead>(|inner, _, input| {
        let (session, terminal, address) = target(inner, &input.session, input.terminal.as_deref())?;
        let read = inner.terminals.read(&address, input.lines.unwrap_or(DEFAULT_LINES))?;
        Ok(SessionReadOut { session, terminal, address, text: read.text, complete: read.complete })
    });

    router.bind_free::<SessionSend>(|inner, _, input| {
        let (_, _, address) = target(inner, &input.session, input.terminal.as_deref())?;
        match &input.text {
            Some(text) => {
                let result = inner.terminals.send(&address, text, &send_options(&input.options))?;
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
    fn an_agent_runs_in_the_login_shell_and_leaves_it_open() {
        assert_eq!(agent_argv("/bin/zsh", "claude --verbose", Some("fix it")), ["/bin/zsh", "-lic", "claude --verbose \"$@\"; exec \"$0\" -li", "/bin/zsh", "fix it"]);
        assert_eq!(agent_argv("/opt/fish", "claude", None), ["/opt/fish", "-lic", "claude $argv; exec /opt/fish -li"]);
        assert_eq!(agent_argv("/usr/bin/nu", "claude", None)[..2], ["/bin/sh", "-lc"]);
    }

    #[test]
    fn an_agent_terminal_goes_by_its_program() {
        assert_eq!(agent_name("claude --dangerously-skip-permissions"), "claude");
        assert_eq!(agent_name("FOO=1 /usr/local/bin/codex"), "codex");
        assert_eq!(agent_name("..."), "agent");
    }
}
