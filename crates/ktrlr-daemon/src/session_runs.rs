//! The session work that takes time, as runs. `session.create` saves the
//! session as `creating`, answers, and does the checkout and the terminals on a
//! thread as steps of a `session.create` run. `session.recycle` is a
//! `session.recycle` run too, but the call waits for it.
//!
//! The session record stays the source of truth for a retry: the pipeline reads
//! the checkout's kind (adopted folder, full clone or worktree) back from it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::channel;

use core_client::types::Terminal;
use ktrlr_ops::agent::sessions::{CloneStrategy, SessionCreateIn};
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_tasks::Timestamp;
use runs::{Links, Run, StepStatus};
use sessions::git::{self, GitRunner, SYSTEM};
use sessions::view::SessionView;
use sessions::{Launch, Session, SessionError, State as SessionState, remote, worktree};

use crate::agent_sessions::{self, DEFAULT_AGENT, DEFAULT_SHELL, added_worktree, agent_name, kill_terminals, live_terminals, owned_clone_folder, publish, refuse_at_risk, remove_worktree, resolve, session_error, spawn_terminals, update_record, worktree_branch, wrong_state};
use crate::run_service::{ExecError, RunHandle, RunSpec, StepHandle, start};
use crate::{Inner, lock};

pub(crate) const CREATE_KIND: &str = "session.create";
pub(crate) const RECYCLE_KIND: &str = "session.recycle";
/// The runs a session view points at.
pub(crate) const SESSION_RUN_KINDS: [&str; 2] = [CREATE_KIND, RECYCLE_KIND];

/// Git through a run step: each command is written to the step's log with its output.
struct StepGit<'a>(&'a StepHandle);

impl GitRunner for StepGit<'_> {
    fn run(&self, dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError> {
        let argv = git::git_argv(dir, args);
        self.0.log(&format!("$ {}", argv.join(" ")));
        let env: Vec<(String, String)> = git::GIT_ENV.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        match self.0.exec_capture(&argv, None, &env) {
            Ok(done) if done.code == 0 => Ok(done.stdout),
            Ok(done) => Err(git::git_failure(args, &done.stderr)),
            Err(ExecError::Cancelled) => Err(SessionError::Git("cancelled".to_owned())),
            Err(ExecError::Failed(message)) => Err(SessionError::Git(message)),
        }
    }
}

fn cancelled() -> RpcError {
    RpcError::new(ErrorKind::Conflict, "the run was cancelled")
}

fn check_cancel(run: &RunHandle) -> Result<(), RpcError> {
    if run.is_cancelled() { Err(cancelled()) } else { Ok(()) }
}

/// Runs `work` as the next step of the run and ends the step with its outcome.
fn in_step<T, E>(run: &RunHandle, title: &str, work: impl FnOnce(&StepHandle) -> Result<T, E>) -> Result<T, E> {
    let step = run.step(title);
    let result = work(&step);
    step.finish(match (&result, run.is_cancelled()) {
        (Ok(_), _) => StepStatus::Succeeded,
        (Err(_), true) => StepStatus::Cancelled,
        (Err(_), false) => StepStatus::Failed,
    });
    result
}

/// How a create gets its checkout, which is also how a retry finds it again.
enum Checkout {
    /// A folder the person gave: nothing to check out.
    Adopt,
    /// A full clone at the record's path. `reuse` is the recycled session whose clone this record took over, to refresh first.
    Clone { reuse: Option<Session> },
    /// A worktree at the record's path on `branch`, off the shared clone at `base`.
    Worktree { base: PathBuf, branch: String },
}

fn checkout_of(inner: &Inner, session: &Session) -> Checkout {
    if !session.owned {
        return Checkout::Adopt;
    }
    match added_worktree(inner, session) {
        Some((base, branch)) => Checkout::Worktree { base, branch },
        None => Checkout::Clone { reuse: None },
    }
}

struct Create {
    inner: Arc<Inner>,
    session_id: String,
    checkout: Checkout,
    /// A retry finds the failed attempt's leftovers in the checkout's place.
    retrying: bool,
    prompt: Option<String>,
}

pub(crate) fn create(inner: &Arc<Inner>, input: SessionCreateIn) -> Result<SessionView, RpcError> {
    if let Some(machine) = input.machine.as_deref().filter(|m| *m != sessions::LOCAL_MACHINE) {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("machine {machine:?} is not connected")).hint("only local sessions can start until remote daemons land"));
    }
    let agent = (!input.no_agent).then(|| input.agent.clone().unwrap_or_else(|| DEFAULT_AGENT.into()));
    let shells = if input.terminals.is_empty() { vec![DEFAULT_SHELL.to_owned()] } else { input.terminals.clone() };
    if let Some(name) = agent.as_deref().map(agent_name).filter(|n| shells.contains(n)) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("terminal {name:?} is the agent's name; give the shell another")));
    }

    let strategy = match &input.remote {
        Some(r) => input.clone.or_else(|| lock(&inner.config).repos.iter().find(|e| remote::equivalent(&e.remote, r)).and_then(|e| e.clone)).unwrap_or_default(),
        None => CloneStrategy::Full,
    };
    let wanted = input.name.trim();
    let (mut checkout, remote, mut path) = match (&input.path, &input.remote) {
        (Some(path), _) => {
            let path = std::fs::canonicalize(path).ok().filter(|p| p.is_dir()).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{path} is not a folder on this machine")))?;
            let origin = git::origin(&SYSTEM, &path).unwrap_or_default();
            (Checkout::Adopt, origin, path)
        }
        (None, Some(remote)) if strategy == CloneStrategy::Worktree => {
            let id = sessions::random_chars(6);
            let dest = inner.repos_dir.join(format!("{}-wt-{id}", remote::repo_name(remote)));
            let branch = worktree_branch(&sessions::name::slugify(wanted), &id);
            (Checkout::Worktree { base: worktree::base_dir(&inner.repos_dir, remote), branch }, remote.clone(), dest)
        }
        (None, Some(remote)) => (Checkout::Clone { reuse: None }, remote.clone(), inner.repos_dir.join(format!("{}-{}", remote::repo_name(remote), sessions::random_chars(6)))),
        (None, None) => unreachable!("validate requires remote or path"),
    };
    let owned = !matches!(checkout, Checkout::Adopt);

    let id = sessions::new_id();
    let replaced = {
        let mut state = inner.state();
        let name = state.sessions.claim_name(&input.name, None).map_err(session_error)?;
        // The replace shares this lock with the name claim, so two creates cannot take the same recycled clone.
        let recyclable = match (&checkout, &input.remote) {
            (Checkout::Clone { .. }, Some(r)) => state.sessions.list().map_err(session_error)?.into_iter().find(|s| {
                let candidate = Path::new(&s.path);
                s.state == SessionState::Recycled && s.owned && remote::equivalent(&s.remote, r) && candidate.is_dir() && !worktree::is_worktree(candidate)
            }),
            _ => None,
        };
        if let Some(old) = &recyclable {
            path = PathBuf::from(&old.path);
            checkout = Checkout::Clone { reuse: Some(old.clone()) };
        }
        let mut session = sessions::new_session(id.clone(), name, path.to_string_lossy().into_owned(), remote, owned, input.props.clone().unwrap_or_default(), Timestamp::now());
        session.state = SessionState::Creating;
        session.launch = Launch { agent: agent.clone(), terminals: shells };
        match &recyclable {
            Some(old) => state.sessions.replace(&old.id, &session),
            None => state.sessions.save(&session),
        }
        .map_err(session_error)?;
        recyclable
    };

    let session = inner.state().sessions.get(&id).map_err(session_error)?;
    let handle = match start(inner, RunSpec { kind: CREATE_KIND.to_owned(), title: format!("Create session {}", session.name), links: Links { session_id: Some(id.clone()), ..Links::default() } }) {
        Ok(handle) => handle,
        Err(e) => {
            let mut state = inner.state();
            let _ = state.sessions.delete(&id);
            if let Some(old) = &replaced {
                let _ = state.sessions.save(old);
            }
            return Err(e);
        }
    };
    let created = publish(&mut inner.state(), &session, "session.created");

    let pipeline = Create { inner: Arc::clone(inner), session_id: id, checkout, retrying: false, prompt: input.prompt };
    let outcome = spawn(pipeline, handle)?;
    if input.wait {
        outcome.recv().map_err(|_| RpcError::new(ErrorKind::Internal, "internal error"))??;
        let state = inner.state();
        let session = state.sessions.get(&created.session.id).map_err(session_error)?;
        return Ok(agent_sessions::view(&state, &session));
    }
    Ok(created)
}

/// Runs the pipeline on a thread. The receiver answers once the run has ended.
fn spawn(pipeline: Create, handle: RunHandle) -> Result<std::sync::mpsc::Receiver<Result<(), RpcError>>, RpcError> {
    let (tx, rx) = channel();
    let (inner, id) = (Arc::clone(&pipeline.inner), pipeline.session_id.clone());
    let spawned = std::thread::Builder::new().name("ktrl-session-create".into()).spawn(move || {
        let outcome = pipeline.run(handle);
        let _ = tx.send(outcome);
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start a session create thread");
        fail_session(&inner, &id);
        return Err(RpcError::new(ErrorKind::Internal, "internal error"));
    }
    Ok(rx)
}

fn fail_session(inner: &Arc<Inner>, id: &str) {
    if let Err(e) = update_record(inner, id, None, |s| s.state = SessionState::Failed) {
        tracing::error!(session = id, error = %e.message, "cannot mark a session failed");
    }
}

impl Create {
    /// Does the create and ends the run. The session is active or failed before the run ends.
    fn run(self, handle: RunHandle) -> Result<(), RpcError> {
        let outcome = self.execute(&handle).map_err(|e| if handle.is_cancelled() { cancelled() } else { e });
        if outcome.is_err() {
            fail_session(&self.inner, &self.session_id);
        }
        handle.finish(outcome.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
        outcome
    }

    fn load(&self) -> Result<Session, RpcError> {
        self.inner.state().sessions.get(&self.session_id).map_err(session_error)
    }

    fn execute(&self, run: &RunHandle) -> Result<(), RpcError> {
        let session = self.load()?;
        match &self.checkout {
            Checkout::Adopt => {}
            Checkout::Clone { reuse } => self.check_out_clone(run, &session, reuse.as_ref())?,
            Checkout::Worktree { base, branch } => self.check_out_worktree(run, &session, base, branch)?,
        }
        check_cancel(run)?;
        let session = self.load()?;
        let terminals = self.start_terminals(run, &session)?;
        if run.is_cancelled() {
            if let Err(e) = kill_terminals(&self.inner, &session) {
                tracing::warn!(session = %session.id, "cannot end the terminals of a cancelled create: {}", e.message);
            }
            return Err(cancelled());
        }
        update_record(&self.inner, &session.id, Some(terminals), |s| s.state = SessionState::Active)?;
        Ok(())
    }

    fn check_out_clone(&self, run: &RunHandle, session: &Session, reuse: Option<&Session>) -> Result<(), RpcError> {
        let path = PathBuf::from(&session.path);
        if self.retrying && git::has_commits(&path) {
            return in_step(run, "Reuse checkout", |step| {
                step.log(&format!("{} is a complete checkout, so the retry keeps it", path.display()));
                Ok(())
            });
        }
        let mut dest = path;
        if let Some(old) = reuse {
            match in_step(run, "Refresh clone", |step| refresh_recycled(step, old, &session.remote)) {
                Ok(()) => return Ok(()),
                Err(refresh) => {
                    self.restore_recycled(old, refresh.state);
                    check_cancel(run)?;
                    // The refreshed clone is not usable, so this session gets a clone of its own.
                    dest = self.inner.repos_dir.join(format!("{}-{}", remote::repo_name(&session.remote), sessions::random_chars(6)));
                    let new_path = dest.to_string_lossy().into_owned();
                    update_record(&self.inner, &session.id, None, |s| s.path = new_path)?;
                }
            }
        }
        check_cancel(run)?;
        in_step(run, "Clone", |step| {
            if self.retrying {
                self.remove_partial_clone(step, &dest)?;
            }
            git::clone(&StepGit(step), &session.remote, &dest).map_err(session_error)
        })
    }

    /// The recycled session whose clone this create took over goes back, with the state its refresh left it in.
    fn restore_recycled(&self, old: &Session, state: SessionState) {
        let mut restored = old.clone();
        restored.state = state;
        restored.updated_at = Timestamp::now();
        let mut locked = self.inner.state();
        match locked.sessions.save(&restored) {
            Ok(()) => {
                publish(&mut locked, &restored, "session.updated");
            }
            Err(e) => tracing::error!(session = %old.id, error = %e, "cannot restore a recycled session"),
        }
    }

    /// A failed attempt can leave a half-made clone where the retry clones. Only a folder the daemon owns under its repos folder is removed.
    fn remove_partial_clone(&self, step: &StepHandle, dest: &Path) -> Result<(), RpcError> {
        if !dest.exists() {
            return Ok(());
        }
        let owned = Session { path: dest.to_string_lossy().into_owned(), owned: true, ..self.load()? };
        if !owned_clone_folder(&self.inner, &owned) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("{} is in the way and is not a folder ktrlr made", dest.display())));
        }
        step.log(&format!("removing the incomplete checkout at {}", dest.display()));
        std::fs::remove_dir_all(dest).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot remove {}: {e}", dest.display())))
    }

    fn check_out_worktree(&self, run: &RunHandle, session: &Session, base: &Path, branch: &str) -> Result<(), RpcError> {
        let dest = Path::new(&session.path);
        if self.retrying && worktree::is_worktree(dest) && git::has_commits(dest) {
            return in_step(run, "Reuse checkout", |step| {
                step.log(&format!("{} is a complete worktree, so the retry keeps it", dest.display()));
                Ok(())
            });
        }
        let base_lock = worktree::lock(base);
        let _held = base_lock.lock().unwrap_or_else(|e| e.into_inner());
        let default = in_step(run, "Fetch", |step| worktree::ensure_base(&StepGit(step), base, &session.remote).map_err(session_error))?;
        check_cancel(run)?;
        in_step(run, "Add worktree", |step| {
            let git = StepGit(step);
            if self.retrying {
                // Removes the folder and the branch of the failed attempt, whichever of them exist.
                worktree::remove(&git, base, dest, Some(branch)).map_err(session_error)?;
            }
            worktree::add(&git, base, dest, branch, &default).map_err(session_error)
        })
    }

    /// Starts the agent and the shells. A terminal that does not start fails the step and ends the ones that did.
    fn start_terminals(&self, run: &RunHandle, session: &Session) -> Result<Vec<Terminal>, RpcError> {
        check_cancel(run)?;
        in_step(run, "Start terminals", |step| {
            let failed = spawn_terminals(&self.inner, session, self.prompt.as_deref(), &mut |line| step.log(&line));
            if !failed.is_empty() {
                if let Err(e) = kill_terminals(&self.inner, session) {
                    tracing::warn!(session = %session.id, "cannot end the terminals of a failed create: {}", e.message);
                }
                return Err(RpcError::new(ErrorKind::Unavailable, format!("session {} started without some terminals: {}", session.id, failed.join("; "))).hint(format!("fix the cause, then `ktrl run retry` its create run, or delete session {}", session.id)));
            }
            Ok(live_terminals(&self.inner, session))
        })
    }
}

/// Why a recycled clone could not be refreshed, as the state it stays in.
struct RefreshFailed {
    state: SessionState,
}

/// Hive's `refreshRecycled`: point the clone at `remote` and pull. A pull failure
/// against an unchanged remote leaves the clone corrupted; a failure after
/// rewriting origin restores the old URL and leaves it recycled, since a wrong
/// URL says nothing about the clone.
fn refresh_recycled(step: &StepHandle, old: &Session, remote: &str) -> Result<(), RefreshFailed> {
    let git = StepGit(step);
    let path = Path::new(&old.path);
    let rewritten = old.remote != remote;
    if rewritten && git::set_remote_url(&git, path, remote).is_err() {
        let _ = git::set_remote_url(&git, path, &old.remote);
        return Err(RefreshFailed { state: SessionState::Recycled });
    }
    match git::pull(&git, path) {
        Ok(()) => Ok(()),
        Err(e) if rewritten => {
            step.log(&format!("pull failed with a new remote, keeping the clone recycled: {e}"));
            let _ = git::set_remote_url(&git, path, &old.remote);
            Err(RefreshFailed { state: SessionState::Recycled })
        }
        Err(e) => {
            step.log(&format!("pull failed, marking the clone corrupted: {e}"));
            Err(RefreshFailed { state: SessionState::Corrupted })
        }
    }
}

/// `run.retry` on a create run: only a session that is still failed starts over.
pub(crate) fn retry_create(inner: &Arc<Inner>, old: &Run) -> Result<Run, RpcError> {
    let Some(id) = old.links.session_id.clone() else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("run {} is not linked to a session", old.id)));
    };
    let session = {
        let mut state = inner.state();
        let mut session = state.sessions.get(&id).map_err(session_error)?;
        if session.state != SessionState::Failed {
            return Err(RpcError::new(ErrorKind::Conflict, format!("session {id} is {}: only a failed session can repeat its create", session.state.as_str())));
        }
        session.state = SessionState::Creating;
        session.updated_at = Timestamp::now();
        state.sessions.save(&session).map_err(session_error)?;
        session
    };
    let spec = RunSpec { kind: CREATE_KIND.to_owned(), title: old.title.clone(), links: Links { session_id: Some(id.clone()), retry_of: Some(old.id.clone()), ..Links::default() } };
    let handle = match start(inner, spec) {
        Ok(handle) => handle,
        Err(e) => {
            fail_session(inner, &id);
            return Err(e);
        }
    };
    let run = handle.run().clone();
    publish(&mut inner.state(), &session, "session.updated");
    let pipeline = Create { inner: Arc::clone(inner), session_id: id, checkout: checkout_of(inner, &session), retrying: true, prompt: None };
    spawn(pipeline, handle)?;
    Ok(run)
}

pub(crate) fn recycle(inner: &Arc<Inner>, reference: &str, force: bool) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if !matches!(session.state, SessionState::Active | SessionState::Stopped) {
        return Err(wrong_state(&session));
    }
    refuse_at_risk(&session, force)?;
    let handle = start(inner, RunSpec { kind: RECYCLE_KIND.to_owned(), title: format!("Recycle session {}", session.name), links: Links { session_id: Some(session.id.clone()), ..Links::default() } })?;
    let outcome = recycle_steps(inner, &handle, &session);
    handle.finish(outcome.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
    outcome
}

fn recycle_steps(inner: &Arc<Inner>, run: &RunHandle, session: &Session) -> Result<SessionView, RpcError> {
    in_step(run, "Stop terminals", |step| {
        kill_terminals(inner, session)?;
        step.log("ended the session's terminals");
        Ok::<_, RpcError>(())
    })?;
    if let Some((base, branch)) = added_worktree(inner, session) {
        in_step(run, "Remove worktree", |step| remove_worktree(&StepGit(step), session, &base, &branch).map(drop))?;
    } else if session.owned {
        in_step(run, "Reset clone", |step| {
            let path = Path::new(&session.path);
            if let Err(e) = git::is_valid_repo(path) {
                agent_sessions::mark(inner, session, SessionState::Corrupted);
                return Err(RpcError::new(ErrorKind::Conflict, format!("session {} has a broken checkout and is now corrupted: {e}", session.id)));
            }
            git::recycle(&StepGit(step), path).map_err(session_error)
        })?;
    }
    Ok(agent_sessions::mark(inner, session, SessionState::Recycled))
}
