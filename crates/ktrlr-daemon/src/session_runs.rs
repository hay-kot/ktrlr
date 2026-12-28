//! The session work that takes time, as runs. `session.create` saves the
//! session as `creating`, answers, and does the checkout and the terminals on a
//! thread as steps of a `session.create` run. `session.recycle` is a
//! `session.recycle` run too, but the call waits for it. A list create is a
//! `session.batch` run with a step per session, and each session still has its
//! own `session.create` run.
//!
//! The session record stays the source of truth for a retry: the pipeline reads
//! the checkout's kind (adopted folder, full clone or worktree) back from it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::channel;

use core_client::types::Terminal;
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_ops::agent::rules::{AgentSource, RulesResolveOut};
use ktrlr_ops::agent::sessions::{BatchStatus, CloneStrategy, CopyOnWrite, SessionBatchOut, SessionBatchResult, SessionCreateIn, SessionCreateOut, SessionCreated, SessionSpec};
use ktrlr_proto::{ErrorKind, RpcError};
use runs::{Links, Run, StepStatus};
use sessions::git::{self, GitRunner, SYSTEM};
use sessions::view::SessionView;
use sessions::{AgentRecord, Launch, Session, SessionError, State as SessionState, cow, remote, worktree};

use crate::agent_rows;
use crate::agent_sessions::{
    self, COPY_INFIX, DEFAULT_SHELL, added_worktree, copied_clone, kill_terminals, live_terminals, main_folder, owned_clone_folder, publish, refuse_at_risk, refuse_for_kind, remove_worktree, resolve,
    spawn_terminals, update_record, worktree_branch, wrong_state,
};
use crate::chats;
use crate::errors::store_error;
use crate::rules::{self, BranchParts};
use crate::rules_copy::copy_matching;
use crate::run_service::{ExecError, RunHandle, RunSpec, StepHandle, start};
use crate::session_setup;
use crate::{Inner, lock};

pub(crate) const CREATE_KIND: &str = "session.create";
/// The run of a list create: one step per session.
pub(crate) const BATCH_KIND: &str = "session.batch";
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

pub(crate) fn cancelled() -> RpcError {
    RpcError::new(ErrorKind::Conflict, "the run was cancelled")
}

fn check_cancel(run: &RunHandle) -> Result<(), RpcError> {
    if run.is_cancelled() { Err(cancelled()) } else { Ok(()) }
}

/// Runs `work` as the next step of the run and ends the step with its outcome.
pub(crate) fn in_step<T, E>(run: &RunHandle, title: &str, work: impl FnOnce(&StepHandle) -> Result<T, E>) -> Result<T, E> {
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
impl Checkout {
    fn kind(&self) -> &'static str {
        match self {
            Checkout::Adopt => "adopt",
            Checkout::Clone { .. } => "clone",
            Checkout::Copy { .. } => "copy",
            Checkout::Worktree { cache: None, .. } => "worktree",
            Checkout::Worktree { cache: Some(_), .. } => "worktree copy",
        }
    }
}

enum Checkout {
    /// A folder the person gave: nothing to check out.
    Adopt,
    /// A full clone at the record's path. `reuse` is the recycled session whose clone this record took over, to refresh first.
    Clone { reuse: Option<Session> },
    /// A full clone at the record's path, copied on write from the cached clone at `cache` (`copy_on_write.full`).
    Copy { cache: PathBuf },
    /// A worktree at the record's path on `branch`, off the shared clone at `base`. `existing`: `branch` is the
    /// remote's own branch (`session.create`'s `branch`), so it starts from `origin/<branch>`, not the default branch.
    /// `cache`: its files are copied on write from that cached worktree (`copy_on_write.worktree`).
    Worktree { base: PathBuf, branch: String, existing: bool, cache: Option<PathBuf> },
}

fn checkout_of(inner: &Inner, session: &Session) -> Checkout {
    if !session.owned {
        return Checkout::Adopt;
    }
    let cow = copy_on_write(inner, &session.remote, None);
    match added_worktree(inner, session) {
        Some((base, branch)) => {
            let cache = cow.applies(CloneStrategy::Worktree).then(|| cow::worktree_cache_dir(&inner.repos_dir, &session.remote));
            match &session.launch.branch {
                Some(existing) => Checkout::Worktree { base, branch: existing.clone(), existing: true, cache },
                None => Checkout::Worktree { base, branch, existing: false, cache },
            }
        }
        None if copied_clone(inner, session) => Checkout::Copy { cache: cow::clone_cache_dir(&inner.repos_dir, &session.remote) },
        None => Checkout::Clone { reuse: None },
    }
}

/// The repository's `copy_on_write`: its `repos` entry's fields over the rules' (`resolved`, else resolved here).
fn copy_on_write(inner: &Inner, remote: &str, resolved: Option<&RulesResolveOut>) -> CopyOnWrite {
    let config = lock(&inner.config);
    let entry = config.repos.iter().find(|e| remote::equivalent(&e.remote, remote)).map(|e| e.copy_on_write).unwrap_or_default();
    let rules = match resolved {
        Some(resolved) => resolved.copy_on_write,
        None => rules::resolve(&config.rules, &config.agents, sessions::LOCAL_MACHINE, remote).copy_on_write,
    };
    entry.over(rules)
}

struct Create {
    inner: Arc<Inner>,
    session_id: String,
    checkout: Checkout,
    /// A retry finds the failed attempt's leftovers in the checkout's place.
    retrying: bool,
    prompt: Option<String>,
    rules: RuleWork,
}

/// What the matching rules ask of one create, decided before any state changes so a bad template refuses the call.
struct RuleWork {
    /// What the "Apply rules" step logs. Empty when no rule matched and no agent profile applies.
    notes: Vec<String>,
    /// The branch a full clone moves to. A worktree gets its own in `Checkout::Worktree`; an adopted folder keeps its branch.
    branch: Option<String>,
    copy: Vec<String>,
    setup: Vec<String>,
}

fn rule_work(resolved: &RulesResolveOut, name: &str, slug: &str, agent_note: Option<String>) -> Result<RuleWork, RpcError> {
    let (owner, repo) = resolved.repo.split_once('/').unwrap_or_default();
    let branch = resolved
        .branch_template
        .as_deref()
        .map(|template| rules::render_branch(template, &BranchParts { slug, name, owner, repo }))
        .transpose()
        .map_err(|e| RpcError::new(ErrorKind::Invalid, format!("the rules for {}: {e}", resolved.repo)))?;
    let mut notes = Vec::new();
    if !resolved.matched.is_empty() {
        let matched: Vec<String> = resolved.matched.iter().map(|m| format!("#{} {}", m.index, if m.pattern.is_empty() { "(all)" } else { &m.pattern })).collect();
        notes.push(format!("matched rules for {}: {}", if resolved.repo.is_empty() { "a remote with no owner/repo" } else { &resolved.repo }, matched.join(", ")));
    }
    notes.extend(agent_note);
    if notes.is_empty() {
        return Ok(RuleWork { notes, branch, copy: Vec::new(), setup: Vec::new() });
    }
    notes.extend(branch.as_ref().map(|b| format!("branch: {b}")));
    notes.extend((!resolved.copy.is_empty()).then(|| format!("copy: {}", resolved.copy.join(", "))));
    notes.extend((!resolved.setup.is_empty()).then(|| format!("setup: {}", resolved.setup.join("; "))));
    Ok(RuleWork { notes, branch, copy: resolved.copy.clone(), setup: resolved.setup.clone() })
}

/// The rules of a stored session, for a retry.
fn rule_work_for(inner: &Inner, session: &Session) -> Result<RuleWork, RpcError> {
    let config = lock(&inner.config).clone();
    let resolved = rules::resolve(&config.rules, &config.agents, sessions::LOCAL_MACHINE, &session.remote);
    rule_work(&resolved, &session.name, &session.slug, None)
}

/// What a create decides from its input before it touches any state: the checkout, and where it goes.
struct Plan {
    /// The agent's command line, profile expanded.
    agent: Option<String>,
    /// What that command runs.
    identity: Option<sessions::Identity>,
    shells: Vec<String>,
    /// The command of each shell a rule gave one.
    commands: std::collections::BTreeMap<String, String>,
    checkout: Checkout,
    remote: String,
    path: PathBuf,
    rules: RuleWork,
}

/// Checks everything about one entry that does not depend on the other entries or on a name claim.
fn plan(inner: &Arc<Inner>, spec: &SessionSpec) -> Result<Plan, RpcError> {
    let config = lock(&inner.config).clone();
    let adopted = match &spec.path {
        Some(path) => Some(dunce::canonicalize(path).ok().filter(|p| p.is_dir()).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{path} is not a folder on this machine")))?),
        None => None,
    };
    let origin = adopted.as_ref().map(|path| git::origin(&SYSTEM, path).unwrap_or_default());
    let resolved = rules::resolve(&config.rules, &config.agents, sessions::LOCAL_MACHINE, spec.remote.as_deref().or(origin.as_deref()).unwrap_or_default());

    let agent_name = (!spec.no_agent).then(|| spec.agent.as_deref().map_or_else(|| resolved.agent.name.clone(), |explicit| explicit.trim().to_owned()));
    let wrap = spec.wrap.as_deref().or(resolved.wrap.as_deref());
    let (agent, identity) = agent_name.as_deref().map(|name| crate::conversation::resolve_agent_with_wrapper(inner, &config.agents, name, wrap)).transpose()?.unzip();
    let identity = identity.flatten();
    if let (Some(id), Some(command)) = (&spec.resume, &agent) {
        crate::conversation::check_resume(inner, identity.as_ref(), command, id)?;
    }
    let agent_note = agent_name.as_deref().filter(|name| config.agents.profiles.contains_key(*name) || (spec.agent.is_none() && resolved.agent.source != AgentSource::Builtin)).map(|name| {
        let from = if spec.agent.is_some() {
            "session.create"
        } else if resolved.agent.source == AgentSource::Rule {
            "a rule"
        } else {
            "agents.default"
        };
        format!("agent: {name} from {from}: {}", agent.as_deref().unwrap_or_default())
    });
    let (shells, commands) = rules::launch_terminals(&spec.terminals, resolved.terminals.as_deref(), DEFAULT_SHELL);
    if let Some(name) = agent.as_deref().map(|command| crate::conversation::terminal_name(identity.as_ref(), command)).filter(|n| shells.contains(n)) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("terminal {name:?} is the agent's name; give the shell another")));
    }
    if agent.is_none() && shells.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "nothing to start: no agent and no terminals").hint("a rule with an empty terminals list starts none; give terminal or leave no_agent out"));
    }

    let strategy = match &spec.remote {
        Some(r) => spec.clone.or_else(|| config.repos.iter().find(|e| remote::equivalent(&e.remote, r)).and_then(|e| e.clone)).or(resolved.clone_strategy).unwrap_or_default(),
        None => CloneStrategy::Full,
    };
    let wanted = spec.name.trim();
    let slug = ktrlr_proto::slug::slugify(wanted);
    let rules = rule_work(&resolved, wanted, &slug, agent_note)?;
    let (checkout, remote, path) = match (adopted, &spec.remote) {
        (Some(path), _) => (Checkout::Adopt, origin.unwrap_or_default(), path),
        (None, Some(remote)) if strategy == CloneStrategy::Worktree => {
            let id = sessions::random_chars(6);
            let dest = inner.repos_dir.join(format!("{}-wt-{id}", remote::repo_name(remote)));
            let (branch, existing) = match &spec.branch {
                Some(branch) => (branch.clone(), true),
                None => (rules.branch.clone().unwrap_or_else(|| worktree_branch(&slug, &id)), false),
            };
            let cache = copy_on_write(inner, remote, Some(&resolved)).applies(strategy).then(|| cow::worktree_cache_dir(&inner.repos_dir, remote));
            (Checkout::Worktree { base: worktree::base_dir(&inner.repos_dir, remote), branch, existing, cache }, remote.clone(), dest)
        }
        (None, Some(remote)) if copy_on_write(inner, remote, Some(&resolved)).applies(strategy) => {
            let dest = inner.repos_dir.join(format!("{}{COPY_INFIX}{}", remote::repo_name(remote), sessions::random_chars(6)));
            (Checkout::Copy { cache: cow::clone_cache_dir(&inner.repos_dir, remote) }, remote.clone(), dest)
        }
        (None, Some(remote)) => (Checkout::Clone { reuse: None }, remote.clone(), inner.repos_dir.join(format!("{}-{}", remote::repo_name(remote), sessions::random_chars(6)))),
        (None, None) => unreachable!("validate requires remote or path"),
    };
    Ok(Plan { agent, identity, shells, commands, checkout, remote, path, rules })
}

/// A session saved as `creating` with its run started, and the pipeline that finishes it.
struct Accepted {
    created: SessionView,
    pipeline: Create,
    handle: RunHandle,
}

/// Claims the name, saves the session as `creating` and starts its `session.create` run. The pipeline has not started.
fn accept(inner: &Arc<Inner>, spec: SessionSpec, plan: Plan, batch_id: Option<&str>) -> Result<Accepted, RpcError> {
    let Plan { agent, identity, shells, commands, mut checkout, remote, mut path, rules } = plan;
    let owned = !matches!(checkout, Checkout::Adopt);
    let remote_wanted = spec.remote.clone();

    let id = sessions::new_id();
    let replaced = {
        let mut state = inner.state();
        let name = state.sessions.claim_name(&spec.name, None).map_err(store_error)?;
        // A recycled clone can hold an older copy of the conversation to resume, which the agent would continue in place of the newest.
        let holds_resumed = |s: &Session| spec.resume.as_deref().is_some_and(|id| crate::conversation::has_own_copy(inner, identity.as_ref(), &s.path, id));
        // The replace shares this lock with the name claim, so two creates cannot take the same recycled clone.
        let recyclable = match (&checkout, &remote_wanted) {
            (Checkout::Clone { .. }, Some(r)) => state.sessions.list().map_err(store_error)?.into_iter().find(|s| {
                let candidate = Path::new(&s.path);
                s.state == SessionState::Recycled
                    && s.owned
                    && remote::equivalent(&s.remote, r)
                    && candidate.is_dir()
                    && !worktree::is_worktree(candidate)
                    && !copied_clone(inner, s)
                    && !holds_resumed(s)
            }),
            _ => None,
        };
        if let Some(old) = &recyclable {
            path = PathBuf::from(&old.path);
            checkout = Checkout::Clone { reuse: Some(old.clone()) };
        }
        let mut session = sessions::new_session(id.clone(), name, path.to_string_lossy().into_owned(), remote, owned, spec.props.clone().unwrap_or_default(), Timestamp::now());
        session.tags = sessions::tags::check(&spec.tags).map_err(store_error)?;
        session.source_item = stored_source_item(spec.source_item.as_deref());
        session.state = SessionState::Creating;
        session.launch = Launch { terminals: shells, commands, branch: spec.branch.clone() };
        match &recyclable {
            Some(old) => state.sessions.replace(&old.id, &session),
            None => state.sessions.save(&session),
        }
        .map_err(store_error)?;
        // The agent the create names is the session's first agent. It starts, in the view its program opens in, with the session.
        if let Some(command) = &agent {
            let view = if crate::conversation::opens_in_conversation(inner, identity.as_ref()) { AgentView::Conversation } else { AgentView::Terminal };
            let first =
                AgentRecord { conversation: spec.resume.clone(), ..agent_rows::new_row(&id, &crate::conversation::terminal_name(identity.as_ref(), command), command, identity.as_ref(), view) };
            if let Err(e) = state.sessions.upsert_agent(&first) {
                let _ = state.sessions.delete(&id);
                return Err(store_error(e));
            }
        }
        recyclable
    };

    let session = inner.state().sessions.get(&id).map_err(store_error)?;
    let links = Links { session_id: Some(id.clone()), batch_id: batch_id.map(str::to_owned), ..Links::default() };
    let handle = match start(inner, RunSpec { kind: CREATE_KIND.to_owned(), title: format!("Create session {}", session.name), links }) {
        Ok(handle) => handle,
        Err(e) => {
            let mut state = inner.state();
            if let Err(gone) = state.sessions.delete(&id) {
                tracing::warn!(session = %id, error = %gone, "cannot take back the record of a session whose create did not start");
            }
            crate::inbox::forget_session(&mut state, &id);
            if let Some(old) = &replaced
                && let Err(back) = state.sessions.save(old)
            {
                tracing::warn!(session = %id, recycled = %old.id, error = %back, "cannot put back the recycled session a create took");
            }
            return Err(e);
        }
    };
    tracing::info!(
        session = %id,
        name = %session.name,
        agent = agent.as_deref().map(agent_sessions::agent_name).as_deref(),
        checkout = checkout.kind(),
        recycled = replaced.as_ref().map(|old| old.id.as_str()),
        batch = batch_id,
        "session create started"
    );
    let created = publish(&mut inner.state(), &session, "session.created");
    let pipeline = Create { inner: Arc::clone(inner), session_id: id, checkout, retrying: false, prompt: spec.prompt, rules };
    Ok(Accepted { created, pipeline, handle })
}

/// The item id as the record keeps it: an item of this machine is bare, one of another machine keeps its machine (`box/i-1a2b3c4d`).
pub(crate) fn stored_source_item(item: Option<&str>) -> Option<String> {
    item.map(|item| item.strip_prefix("local/").unwrap_or(item).to_owned())
}

pub(crate) fn create(inner: &Arc<Inner>, input: SessionCreateIn) -> Result<SessionCreateOut, RpcError> {
    let wait = input.wait;
    let (mut specs, is_list) = input.specs()?;
    if is_list {
        return create_batch(inner, specs, wait).map(SessionCreateOut::Batch);
    }
    let spec = specs.remove(0);
    if spec.workspace.is_some() {
        return chats::create(inner, &spec).map(created_out);
    }
    let plan = plan(inner, &spec)?;
    let Accepted { created, pipeline, handle } = accept(inner, spec, plan, None)?;
    let outcome = spawn(pipeline, handle)?;
    if wait {
        outcome.recv().map_err(|_| RpcError::new(ErrorKind::Internal, "internal error"))??;
        let state = inner.state();
        let session = state.sessions.get(&created.session.id).map_err(store_error)?;
        return Ok(created_out(agent_sessions::view(&state, &session)));
    }
    Ok(created_out(created))
}

/// A single create's answer: the session, and the name of the agent it starts.
fn created_out(session: SessionView) -> SessionCreateOut {
    let agent = session.agents.first().map(|agent| agent.name.clone());
    SessionCreateOut::One(Box::new(SessionCreated { session, agent }))
}

/// What a list entry became: its session and create run, or why none was made.
struct Entry {
    name: String,
    session_id: Option<String>,
    run_id: Option<String>,
    accept_error: Option<String>,
}

/// One entry's turn in the batch thread.
struct Job {
    name: String,
    work: Work,
}

enum Work {
    /// A code session: its create runs in the batch thread.
    Run(Create, RunHandle),
    /// A chat: it finished when the batch accepted it, so it has no create to run.
    Started(String),
    Rejected(String),
}

const MAX_BATCH_FAILURES: usize = 3;
const SKIPPED: &str = "skipped: the batch stopped after 3 failures";

/// Checks every entry before anything is made: each entry as a single create is checked, its name is free, and no two entries share a slug.
/// A chat has no checkout to plan, so its plan is None.
fn check_entries(inner: &Arc<Inner>, specs: &[SessionSpec]) -> Result<Vec<Option<Plan>>, RpcError> {
    let mut bad: Vec<(usize, String)> = Vec::new();
    let mut plans = Vec::with_capacity(specs.len());
    let mut slugs: HashMap<String, usize> = HashMap::new();
    for (index, spec) in specs.iter().enumerate() {
        let planned = if spec.workspace.is_some() {
            spec.validate().and_then(|()| chats::check(inner, spec)).map(|()| None).map_err(|e| e.message)
        } else {
            spec.validate()
                .and_then(|()| plan(inner, spec))
                .map_err(|e| e.message)
                .and_then(|p| inner.state().sessions.claim_name(&spec.name, None).map(|_| Some(p)).map_err(|e| store_error(e).message))
        };
        match planned {
            Ok(planned) => plans.push(planned),
            Err(message) => bad.push((index, message)),
        }
        let slug = ktrlr_proto::slug::slugify(spec.name.trim());
        if let Some(first) = slugs.insert(slug, index) {
            bad.push((index, format!("{:?} has the same slug as entry {first}", spec.name)));
        }
    }
    if bad.is_empty() { Ok(plans) } else { Err(ktrlr_ops::agent::sessions::invalid_entries(bad, specs.len())) }
}

fn create_batch(inner: &Arc<Inner>, specs: Vec<SessionSpec>, wait: bool) -> Result<SessionBatchOut, RpcError> {
    let plans = check_entries(inner, &specs)?;
    let count = specs.len();
    let title = if count == 1 { "Create 1 session".to_owned() } else { format!("Create {count} sessions") };
    let batch = start(inner, RunSpec { kind: BATCH_KIND.to_owned(), title, links: Links::default() })?;
    let batch_id = batch.run().id.clone();

    let mut entries = Vec::with_capacity(count);
    let mut jobs = Vec::with_capacity(count);
    for (spec, plan) in specs.into_iter().zip(plans) {
        let name = spec.name.trim().to_owned();
        let Some(plan) = plan else {
            match chats::create(inner, &spec) {
                Ok(view) => {
                    entries.push(Entry { name: name.clone(), session_id: Some(view.session.id.clone()), run_id: None, accept_error: None });
                    jobs.push(Job { name, work: Work::Started(view.session.id) });
                }
                Err(e) => {
                    entries.push(Entry { name: name.clone(), session_id: None, run_id: None, accept_error: Some(e.message.clone()) });
                    jobs.push(Job { name, work: Work::Rejected(e.message) });
                }
            }
            continue;
        };
        match accept(inner, spec, plan, Some(&batch_id)) {
            Ok(Accepted { created, pipeline, handle }) => {
                entries.push(Entry { name: name.clone(), session_id: Some(created.session.id.clone()), run_id: Some(handle.run().id.clone()), accept_error: None });
                jobs.push(Job { name, work: Work::Run(pipeline, handle) });
            }
            Err(e) => {
                entries.push(Entry { name: name.clone(), session_id: None, run_id: None, accept_error: Some(e.message.clone()) });
                jobs.push(Job { name, work: Work::Rejected(e.message) });
            }
        }
    }

    let session_ids: Vec<String> = entries.iter().filter_map(|e| e.session_id.clone()).collect();
    let (tx, rx) = channel();
    let thread_inner = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("ktrl-session-batch".into()).spawn(move || {
        run_batch(&thread_inner, batch, jobs);
        let _ = tx.send(());
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start a session batch thread");
        for id in &session_ids {
            fail_session(inner, id);
        }
        return Err(RpcError::new(ErrorKind::Internal, "internal error"));
    }
    if wait {
        rx.recv().map_err(|_| RpcError::new(ErrorKind::Internal, "internal error"))?;
    }
    Ok(SessionBatchOut { batch_id: batch_id.clone(), results: batch_results(inner, &batch_id, &entries) })
}

/// Runs the creates one after another, one batch step each. After `MAX_BATCH_FAILURES` failures the sessions not started are skipped.
fn run_batch(inner: &Arc<Inner>, batch: RunHandle, jobs: Vec<Job>) {
    let total = jobs.len();
    let mut failures = 0;
    for job in jobs {
        let step = batch.step(&format!("Create {}", job.name));
        match job.work {
            Work::Rejected(message) => {
                step.log(&format!("not created: {message}"));
                step.finish(StepStatus::Failed);
                failures += 1;
            }
            Work::Started(session_id) => {
                step.log(&format!("chat {session_id} started"));
                step.finish(StepStatus::Succeeded);
            }
            Work::Run(pipeline, handle) if failures >= MAX_BATCH_FAILURES => {
                step.log(&format!("session {}, run {}: {SKIPPED}", pipeline.session_id, handle.run().id));
                fail_session(inner, &pipeline.session_id);
                let skipped = handle.step("Skipped");
                skipped.log(SKIPPED);
                skipped.finish(StepStatus::Skipped);
                handle.cancel();
                step.finish(StepStatus::Skipped);
            }
            Work::Run(pipeline, handle) => {
                step.log(&format!("session {}, run {}", pipeline.session_id, handle.run().id));
                match pipeline.run(handle) {
                    Ok(()) => step.finish(StepStatus::Succeeded),
                    Err(e) => {
                        step.log(&format!("failed: {}", e.message));
                        step.finish(StepStatus::Failed);
                        failures += 1;
                    }
                }
            }
        }
    }
    batch.finish(if failures == 0 { Ok(()) } else { Err(format!("{failures} of {total} sessions failed")) });
}

/// One result per entry, from the sessions and runs as they are now.
fn batch_results(inner: &Arc<Inner>, batch_id: &str, entries: &[Entry]) -> Vec<SessionBatchResult> {
    let state = inner.state();
    let steps = state.runs.steps(batch_id).unwrap_or_default();
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let result = |status, session, error| SessionBatchResult { index, name: entry.name.clone(), status, session, run_id: entry.run_id.clone(), error };
            if let Some(error) = &entry.accept_error {
                return result(BatchStatus::Failed, None, Some(error.clone()));
            }
            let Some(session) = entry.session_id.as_deref().and_then(|id| state.sessions.get(id).ok()) else {
                return result(BatchStatus::Failed, None, Some("the session no longer exists".to_owned()));
            };
            let view = agent_sessions::view(&state, &session);
            let skipped = steps.iter().any(|s| s.idx as usize == index && s.status == StepStatus::Skipped);
            let run_error = || entry.run_id.as_deref().and_then(|id| state.runs.get_run(id).ok()).and_then(|run| run.error);
            match session.state {
                _ if skipped => result(BatchStatus::Skipped, Some(view), Some(SKIPPED.to_owned())),
                SessionState::Creating => result(BatchStatus::Creating, Some(view), None),
                SessionState::Failed => result(BatchStatus::Failed, Some(view), run_error()),
                _ => result(BatchStatus::Active, Some(view), None),
            }
        })
        .collect()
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
        match &outcome {
            Ok(()) => tracing::info!(session = %self.session_id, "session created"),
            Err(_) if handle.is_cancelled() => tracing::info!(session = %self.session_id, "session create cancelled"),
            Err(e) => tracing::warn!(session = %self.session_id, kind = e.kind().as_str(), "session create failed: {}", ktrlr_proto::log::redact(&e.message)),
        }
        if outcome.is_err() {
            fail_session(&self.inner, &self.session_id);
        }
        handle.finish(outcome.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
        outcome
    }

    fn load(&self) -> Result<Session, RpcError> {
        self.inner.state().sessions.get(&self.session_id).map_err(store_error)
    }

    fn execute(&self, run: &RunHandle) -> Result<(), RpcError> {
        let session = self.load()?;
        self.log_rules(run)?;
        match &self.checkout {
            Checkout::Adopt => {}
            Checkout::Clone { reuse } => self.check_out_clone(run, &session, reuse.as_ref())?,
            Checkout::Copy { cache } => self.check_out_copy(run, &session, cache)?,
            Checkout::Worktree { base, branch, existing, cache } => self.check_out_worktree(run, &session, base, branch, *existing, cache.as_deref())?,
        }
        check_cancel(run)?;
        let session = self.load()?;
        self.create_branch(run, &session)?;
        self.copy_files(run, &session)?;
        self.run_setup(run, &session)?;
        self.bring_conversations(run, &session)?;
        let in_conversation: Vec<String> =
            agent_rows::rows(&self.inner.state(), &session.id).into_iter().filter(|row| row.state == sessions::AgentState::Running && agent_rows::in_conversation(row)).map(|row| row.name).collect();
        let terminals = self.start_terminals(run, &session)?;
        if run.is_cancelled() {
            if let Err(e) = kill_terminals(&self.inner, &session) {
                tracing::warn!(session = %session.id, "cannot end the terminals of a cancelled create: {}", e.message);
            }
            return Err(cancelled());
        }
        update_record(&self.inner, &session.id, Some(terminals), |s| s.state = SessionState::Active)?;
        if !in_conversation.is_empty() {
            // The session is active and its agents placed: a start that fails shows in the conversation view, which the
            // person can retry from, so it does not fail the create. The prompt goes to the first agent.
            in_step(run, "Open conversation", |step| {
                step.log("agents.open_in opens this agent in the conversation view");
                for (at, name) in in_conversation.iter().enumerate() {
                    let prompt = self.prompt.as_deref().filter(|_| at == 0);
                    if let Err(e) = crate::conversation::start_new(&self.inner, &session.id, name, prompt) {
                        step.log(&format!("the conversation did not start: {}", e.message));
                    }
                }
                Ok::<(), RpcError>(())
            })?;
        }
        Ok(())
    }

    /// Writes what the rules decided to the run, so a person reading it sees what was applied and why.
    fn log_rules(&self, run: &RunHandle) -> Result<(), RpcError> {
        if self.rules.notes.is_empty() {
            return Ok(());
        }
        in_step(run, "Apply rules", |step| {
            self.rules.notes.iter().for_each(|note| step.log(note));
            match &self.checkout {
                Checkout::Adopt if self.rules.branch.is_some() => step.log("the branch is not applied: an adopted folder keeps its branch"),
                _ if self.rules.branch.is_some() && self.existing_branch().is_some() => step.log("the branch template is not applied: the create named an existing branch"),
                Checkout::Adopt if !self.rules.copy.is_empty() => step.log("copy is not applied: an adopted folder is used as it is"),
                _ => {}
            }
            Ok::<_, RpcError>(())
        })
    }

    /// The remote's branch this create checks out, when `session.create` named one.
    fn existing_branch(&self) -> Option<String> {
        self.load().ok()?.launch.branch
    }

    /// A full clone moves to the branch the create named, else to the rules' branch. A worktree already started on its own.
    fn create_branch(&self, run: &RunHandle, session: &Session) -> Result<(), RpcError> {
        if !matches!(self.checkout, Checkout::Clone { .. } | Checkout::Copy { .. }) {
            return Ok(());
        }
        if let Some(branch) = &session.launch.branch {
            check_cancel(run)?;
            return in_step(run, &format!("Check out branch {branch}"), |step| {
                let git = StepGit(step);
                let dir = Some(Path::new(&session.path));
                // A recycled clone was refreshed with a pull, and a fresh one or a copy fetched every branch, but a branch made since needs its own fetch.
                git.run(dir, &["fetch", "origin", &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}")]).map_err(store_error)?;
                git.run(dir, &["checkout", "-B", branch, "--track", &format!("origin/{branch}")]).map(drop).map_err(store_error)
            });
        }
        let Some(branch) = &self.rules.branch else { return Ok(()) };
        check_cancel(run)?;
        in_step(run, &format!("Create branch {branch}"), |step| {
            // -B so a retry over a clone that already moved to the branch is not an error.
            StepGit(step).run(Some(Path::new(&session.path)), &["checkout", "-B", branch]).map(drop).map_err(store_error)
        })
    }

    /// Copies the rules' `copy` files from the repository's main folder into a checkout the daemon made.
    fn copy_files(&self, run: &RunHandle, session: &Session) -> Result<(), RpcError> {
        if self.rules.copy.is_empty() || matches!(self.checkout, Checkout::Adopt) {
            return Ok(());
        }
        check_cancel(run)?;
        let step = run.step("Copy files");
        let outcome = match main_folder(&self.inner, &session.remote) {
            None => {
                step.log(&format!("no main folder of {} on this machine, so nothing is copied; set its path in the repos of daemon.json or put it under workspaces", session.repo));
                step.finish(StepStatus::Skipped);
                return Ok(());
            }
            Some(source) => {
                step.log(&format!("from {} into {}", source.display(), session.path));
                copy_matching(&source, Path::new(&session.path), &self.rules.copy)
            }
        };
        match outcome {
            Ok(report) => {
                report.lines.iter().for_each(|line| step.log(line));
                step.finish(StepStatus::Succeeded);
                Ok(())
            }
            Err(e) => {
                step.log(&format!("copy failed: {e}"));
                step.finish(if run.is_cancelled() { StepStatus::Cancelled } else { StepStatus::Failed });
                Err(RpcError::new(ErrorKind::Unavailable, format!("cannot copy the rules' files into {}: {e}", session.path)))
            }
        }
    }

    /// Runs the rules' setup commands in a `setup` terminal and waits for them, so the agent never starts before them.
    /// A failed command fails its step only: the session still goes active.
    fn run_setup(&self, run: &RunHandle, session: &Session) -> Result<(), RpcError> {
        if self.rules.setup.is_empty() {
            return Ok(());
        }
        check_cancel(run)?;
        session_setup::run(&self.inner, run, session, &self.rules.setup, matches!(self.checkout, Checkout::Adopt))
    }

    /// Copies a conversation that an agent of the session resumes from the folder it ran in. A retry finds it on the agent's row.
    fn bring_conversations(&self, run: &RunHandle, session: &Session) -> Result<(), RpcError> {
        let rows = agent_rows::rows(&self.inner.state(), &session.id);
        for row in rows {
            let Some(id) = &row.conversation else { continue };
            let brought = crate::conversation::bring_transcript(&self.inner, session, agent_rows::runs(&row).1.as_ref(), id);
            if matches!(brought, Ok(None)) {
                continue;
            }
            in_step(run, "Copy conversation", |step| {
                let file = brought?;
                file.iter().for_each(|file| step.log(&format!("copied {} for this checkout; the original stays", file.display())));
                Ok::<_, RpcError>(())
            })?;
        }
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
            git::clone(&StepGit(step), &session.remote, &dest).map_err(store_error)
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

    /// A full clone copied on write from the cached clone, which is fetched and cleaned first under its lock. Where files
    /// cannot be cloned (not macOS, not APFS) the step says why and the session gets a plain clone of the remote.
    fn check_out_copy(&self, run: &RunHandle, session: &Session, cache: &Path) -> Result<(), RpcError> {
        let dest = PathBuf::from(&session.path);
        if self.retrying && git::has_commits(&dest) {
            return in_step(run, "Reuse checkout", |step| {
                step.log(&format!("{} is a complete checkout, so the retry keeps it", dest.display()));
                Ok(())
            });
        }
        if self.retrying {
            in_step(run, "Clean up", |step| self.remove_partial_clone(step, &dest))?;
        }
        if !cow::supported() {
            return in_step(run, "Clone", |step| {
                step.log(&format!("{}, so this is a plain clone", cow::UNSUPPORTED_OS));
                git::clone(&StepGit(step), &session.remote, &dest).map_err(store_error)
            });
        }
        let cache_lock = worktree::lock(cache);
        let _held = crate::lock(&cache_lock);
        in_step(run, "Fetch cache", |step| {
            step.log(&format!("the cached clone is {}", cache.display()));
            cow::ensure_clone_cache(&StepGit(step), cache, &session.remote).map(drop).map_err(store_error)
        })?;
        check_cancel(run)?;
        let copied = in_step(run, "Copy clone", |step| match cow::copy_clone(&StepGit(step), cache, &dest) {
            Ok(adopted) => {
                step.log(&format!("copied {} on write to {}; {adopted} index entries kept their stat data", cache.display(), dest.display()));
                Ok(true)
            }
            Err(cow::CopyError::Unsupported(why)) => {
                step.log(&format!("{why}; a plain clone follows"));
                Ok(false)
            }
            Err(cow::CopyError::Failed(e)) => Err(store_error(e)),
        })?;
        if copied {
            return Ok(());
        }
        check_cancel(run)?;
        in_step(run, "Clone", |step| git::clone(&StepGit(step), &session.remote, &dest).map_err(store_error))
    }

    fn check_out_worktree(&self, run: &RunHandle, session: &Session, base: &Path, branch: &str, existing: bool, cache: Option<&Path>) -> Result<(), RpcError> {
        let dest = Path::new(&session.path);
        if self.retrying && worktree::is_worktree(dest) && git::has_commits(dest) {
            return in_step(run, "Reuse checkout", |step| {
                step.log(&format!("{} is a complete worktree, so the retry keeps it", dest.display()));
                Ok(())
            });
        }
        let base_lock = worktree::lock(base);
        let _held = crate::lock(&base_lock);
        let default = in_step(run, "Fetch", |step| worktree::ensure_base(&StepGit(step), base, &session.remote).map_err(store_error))?;
        check_cancel(run)?;
        if self.retrying {
            // Removes the folder and the branch of the failed attempt, whichever of them exist.
            in_step(run, "Clean up", |step| worktree::remove(&StepGit(step), base, dest, Some(branch)).map_err(store_error))?;
        }
        let start = format!("origin/{}", if existing { branch } else { default.as_str() });
        let cache = match cache {
            Some(_) if !cow::supported() => {
                let step = run.step("Copy worktree");
                step.log(&format!("{}, so the worktree is checked out the plain way", cow::UNSUPPORTED_OS));
                step.finish(StepStatus::Skipped);
                None
            }
            other => other,
        };
        let Some(cache) = cache else {
            return in_step(run, "Add worktree", |step| {
                let git = StepGit(step);
                if existing { worktree::add_existing(&git, base, dest, branch) } else { worktree::add(&git, base, dest, branch, &default) }.map_err(store_error)
            });
        };
        in_step(run, "Update cache", |step| {
            step.log(&format!("the cached worktree is {}, on {start}", cache.display()));
            cow::ensure_worktree_cache(&StepGit(step), base, cache, &start).map_err(store_error)
        })?;
        check_cancel(run)?;
        in_step(run, "Copy worktree", |step| match cow::add_worktree_copy(&StepGit(step), base, cache, dest, branch, &start, existing) {
            Ok(adopted) => {
                step.log(&format!("copied the files of {} on write to {}; {adopted} index entries kept their stat data", cache.display(), dest.display()));
                Ok(())
            }
            Err(cow::CopyError::Unsupported(why)) => {
                step.log(&format!("{why}; the worktree was checked out the plain way"));
                Ok(())
            }
            Err(cow::CopyError::Failed(e)) => Err(store_error(e)),
        })
    }

    /// Starts the agent and the shells. A terminal that does not start fails the step and ends the ones that did.
    fn start_terminals(&self, run: &RunHandle, session: &Session) -> Result<Vec<Terminal>, RpcError> {
        check_cancel(run)?;
        in_step(run, "Start terminals", |step| {
            let since = crate::conversation::session_since(&self.inner, &session.id);
            let failed = spawn_terminals(&self.inner, session, since, self.prompt.as_deref(), &mut |line| step.log(&line))?;
            if !failed.is_empty() {
                if let Err(e) = kill_terminals(&self.inner, session) {
                    tracing::warn!(session = %session.id, "cannot end the terminals of a failed create: {}", e.message);
                }
                return Err(RpcError::new(ErrorKind::Unavailable, format!("session {} started without some terminals: {}", session.id, failed.join("; ")))
                    .hint(format!("fix the cause, then `ktrl run retry` its create run, or delete session {}", session.id)));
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
    let rules = rule_work_for(inner, &inner.state().sessions.get(&id).map_err(store_error)?)?;
    let session = {
        let mut state = inner.state();
        let mut session = state.sessions.get(&id).map_err(store_error)?;
        if session.state != SessionState::Failed {
            return Err(RpcError::new(ErrorKind::Conflict, format!("session {id} is {}: only a failed session can repeat its create", session.state.as_str())));
        }
        session.state = SessionState::Creating;
        session.updated_at = Timestamp::now();
        state.sessions.save(&session).map_err(store_error)?;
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
    let pipeline = Create { inner: Arc::clone(inner), session_id: id, checkout: checkout_of(inner, &session), retrying: true, prompt: None, rules };
    spawn(pipeline, handle)?;
    Ok(run)
}

pub(crate) fn recycle(inner: &Arc<Inner>, reference: &str, force: bool) -> Result<SessionView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if !matches!(session.state, SessionState::Active | SessionState::Stopped) {
        return Err(wrong_state(&session));
    }
    refuse_for_kind(&session, "session.recycle")?;
    refuse_at_risk(inner, &session, force)?;
    let handle =
        start(inner, RunSpec { kind: RECYCLE_KIND.to_owned(), title: format!("Recycle session {}", session.name), links: Links { session_id: Some(session.id.clone()), ..Links::default() } })?;
    let outcome = recycle_steps(inner, &handle, &session);
    handle.finish(outcome.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
    outcome
}

fn recycle_steps(inner: &Arc<Inner>, run: &RunHandle, session: &Session) -> Result<SessionView, RpcError> {
    in_step(run, "Stop terminals", |step| {
        // The checkout goes to another session next, so nothing may still start in it: this waits for core too.
        // Nothing is told that it ended before core ended the terminals: a recycle that fails leaves the session as it was.
        crate::conversation::settle_starts(inner, &session.id);
        kill_terminals(inner, session)?;
        // Until the new state is saved an agent can still move.
        crate::conversation::end_starts(inner, &session.id);
        crate::conversation::settle_starts(inner, &session.id);
        crate::conversation::stop_session(inner, &session.id);
        crate::asks::session_ended(inner, &session.id);
        agent_sessions::end_late_terminals(inner, session);
        crate::conversation::wait_for_ends(inner, &session.id)?;
        step.log("ended the session's terminals");
        Ok::<_, RpcError>(())
    })?;
    if let Some((base, branch)) = added_worktree(inner, session) {
        in_step(run, "Remove worktree", |step| remove_worktree(&StepGit(step), session, &base, &branch).map(drop))?;
    } else if copied_clone(inner, session) {
        in_step(run, "Remove copy", |step| {
            let path = Path::new(&session.path);
            if path.exists() {
                std::fs::remove_dir_all(path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot remove {}: {e}", session.path)))?;
            }
            step.log(&format!("removed {}: a copy-on-write clone is copied again for the next session, not kept", session.path));
            Ok::<_, RpcError>(())
        })?;
    } else if session.owned {
        in_step(run, "Reset clone", |step| {
            let path = Path::new(&session.path);
            if let Err(e) = git::is_valid_repo(path) {
                agent_sessions::mark(inner, session, SessionState::Corrupted);
                return Err(RpcError::new(ErrorKind::Conflict, format!("session {} has a broken checkout and is now corrupted: {e}", session.id)));
            }
            git::recycle(&StepGit(step), path).map_err(store_error)
        })?;
    }
    let view = agent_sessions::mark(inner, session, SessionState::Recycled);
    crate::conversation::forget_unsent(inner, &session.id);
    agent_sessions::end_terminals_of_ended(inner, session);
    if session.owned && added_worktree(inner, session).is_none() && !copied_clone(inner, session) {
        // Too many idle clones only cost disk, so a failure here shows on its step and the recycle still succeeds.
        let _ = in_step(run, "Cap idle clones", |step| cap_idle_clones(inner, step, &session.remote));
    }
    Ok(view)
}

/// Deletes the oldest recycled clones of `remote` above `max_idle_clones`.
/// Only clones a create could reuse count (the filter `create` uses).
fn cap_idle_clones(inner: &Arc<Inner>, step: &StepHandle, remote: &str) -> Result<(), RpcError> {
    let cap = lock(&inner.config).max_idle_clones;
    let mut idle: Vec<Session> = inner
        .state()
        .sessions
        .list()
        .map_err(store_error)?
        .into_iter()
        .filter(|s| {
            let path = Path::new(&s.path);
            s.state == SessionState::Recycled && s.owned && remote::equivalent(&s.remote, remote) && path.is_dir() && !worktree::is_worktree(path) && !copied_clone(inner, s)
        })
        .collect();
    step.log(&format!("{} idle clones of {remote}, max_idle_clones {cap}", idle.len()));
    if idle.len() <= cap {
        return Ok(());
    }
    idle.sort_by_key(|s| s.updated_at.0);
    let excess = idle.len() - cap;
    let mut failed = None;
    for old in idle.into_iter().take(excess) {
        match agent_sessions::delete_session(inner, &old.id) {
            Ok(_) => step.log(&format!("deleted {} ({})", old.id, old.path)),
            Err(e) => {
                step.log(&format!("cannot delete {}: {}", old.id, e.message));
                failed = Some(e);
            }
        }
    }
    failed.map_or(Ok(()), Err)
}
