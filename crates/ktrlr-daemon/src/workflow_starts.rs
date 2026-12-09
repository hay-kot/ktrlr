//! Starts the sessions of a workflow's start nodes (`chat`, `session`) for the messages a poll offered them.
//!
//! A poll decides under the state lock which messages are new to a node (`inbox::settle`); this module starts them after the lock
//! is released, on a thread per node and poll, because a start can take seconds and may call another machine. One node's starts
//! take turns, so the count of its live sessions is right when the next poll's thread reads it.
//!
//! Each start claims the message id in `inbox.db` before it calls `session.create`: a start is at most once, as a schedule's fire
//! is, and a failed one is not retried. It records an `unattended.start` run, linked to the session when one started.

use std::sync::{Arc, LazyLock, Mutex};

use ::inbox::template;
use ::inbox::workflow::{Chat, SessionStart, Start};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Map, Value, json};

use crate::Inner;
use crate::repeats::KeyedRepeats;
use crate::unattended::{self, StartRun};

/// The session prop that names the start node a session came from, as `<workflow>/<node>`. The live count reads it.
pub(crate) const NODE_PROP: &str = "ktrlr.workflow";
/// The session prop that holds the id of the message a session was started for.
pub(crate) const ITEM_PROP: &str = "ktrlr.workflow_item";

/// The messages one poll leaves for one start node to start.
pub(crate) struct Pending {
    pub(crate) workflow_id: String,
    pub(crate) workflow_name: String,
    pub(crate) node: String,
    pub(crate) start: Start,
    /// (message id, message), in the order the messages arrived.
    pub(crate) messages: Vec<(String, Value)>,
    /// A message that finds the node at `max_live` is dropped instead of left for a later poll. A cron source's due time is one: a
    /// later poll would start it late, or lose it to the next due time, so it is skipped as a schedule's is.
    pub(crate) skip_at_cap: bool,
}

impl Pending {
    fn address(&self) -> String {
        format!("{}/{}", self.workflow_id, self.node)
    }
}

/// Starts each pending node's messages on a thread of its own.
pub(crate) fn spawn(inner: &Arc<Inner>, pending: Vec<Pending>) {
    for job in pending.into_iter().filter(|job| !job.messages.is_empty()) {
        let inner = Arc::clone(inner);
        let address = job.address();
        if let Err(error) = std::thread::Builder::new().name("ktrl-workflow-start".into()).spawn(move || run(&inner, &job)) {
            tracing::warn!(node = %address, %error, "cannot start a workflow start thread");
        }
    }
}

fn run(inner: &Arc<Inner>, job: &Pending) {
    let address = job.address();
    let turn = node_turn(inner, &address);
    let _turn = turn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let outcome = start_within_cap(inner, job, &address);
    let mut state = inner.state();
    match outcome {
        Ok(()) => state.inbox.set_start_error(&address, None),
        Err(error) => {
            tracing::warn!(node = %address, %error, "a workflow start node failed");
            state.inbox.set_start_error(&address, Some(error));
        }
    }
}

/// The nodes whose due times are skipped at `max_live` now, by address. A node that stays at its cap skips a due time at every
/// tick, so only the first skip and the first start after it log at info. A static, not daemon state: two daemons in one test
/// process share it, which changes only a log level.
static AT_CAP: LazyLock<Mutex<KeyedRepeats>> = LazyLock::new(Mutex::default);

fn node_turn(inner: &Arc<Inner>, address: &str) -> Arc<Mutex<()>> {
    inner.state().inbox.start_turn(address)
}

/// Starts messages until the node's live sessions reach `max_live`. The messages after that stay unclaimed for a later poll, or are
/// claimed without a start when `skip_at_cap`. The error is the last start's that failed, or why the live count could not be read.
fn start_within_cap(inner: &Arc<Inner>, job: &Pending, address: &str) -> Result<(), String> {
    let machine = job.start.machine().unwrap_or(LOCAL).to_owned();
    let mut live = live_sessions(inner, &machine, address)?;
    let mut last_error = None;
    for (id, message) in &job.messages {
        let at_cap = live >= job.start.max_live();
        if at_cap && !job.skip_at_cap {
            break;
        }
        let claimed = inner.state().inbox.store.start_claim(&job.workflow_id, &job.node, id, crate::inbox::now_ms()).map_err(|e| e.to_string())?;
        if !claimed {
            continue;
        }
        if at_cap {
            if crate::lock(&AT_CAP).failed(address) {
                tracing::info!(node = %address, item = %id, "skipped a due time: the node is at max_live");
            } else {
                tracing::debug!(node = %address, item = %id, "skipped a due time: the node is still at max_live");
            }
            continue;
        }
        if crate::lock(&AT_CAP).succeeded(address) {
            tracing::info!(node = %address, "the node is below max_live again and starts due times");
        }
        match start_one(inner, job, &machine, id, message).outcome {
            Ok(()) => live += 1,
            Err(error) => last_error = Some(error),
        }
    }
    last_error.map_or(Ok(()), Err)
}

/// How many sessions the node started that are active or still creating, on the machine it starts them on.
fn live_sessions(inner: &Arc<Inner>, machine: &str, address: &str) -> Result<usize, String> {
    let listed = crate::call(inner, None, "session.list", json!({ "machine": machine })).map_err(|e| format!("cannot count the node's live sessions on {machine}: {}", e.message))?;
    let sessions = listed["sessions"].as_array().map_or(&[][..], Vec::as_slice);
    Ok(sessions.iter().filter(|session| matches!(session["state"].as_str(), Some("active" | "creating"))).filter(|session| session["props"][NODE_PROP].as_str() == Some(address)).count())
}

/// Run now: starts the job's one message whatever the node's live count, and answers the session and its run. The message id is
/// claimed first, so a second run in the same minute, or one after the cron started that minute, is a conflict.
pub(crate) fn run_now(inner: &Arc<Inner>, job: &Pending) -> Result<(String, String), RpcError> {
    let address = job.address();
    let turn = node_turn(inner, &address);
    let _turn = turn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some((id, message)) = job.messages.first() else {
        return Err(RpcError::new(ErrorKind::Internal, "run now has no message to start"));
    };
    let claimed = inner.state().inbox.store.start_claim(&job.workflow_id, &job.node, id, crate::inbox::now_ms()).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    if !claimed {
        return Err(RpcError::new(ErrorKind::Conflict, format!("node {:?} already started for {id}", job.node)).hint("wait a minute to run it again"));
    }
    let machine = job.start.machine().unwrap_or(LOCAL).to_owned();
    let started = start_one(inner, job, &machine, id, message);
    match (started.outcome, started.session, started.run_id) {
        (Ok(()), Some(session), Some(run_id)) => Ok((session, run_id)),
        (Ok(()), Some(session), None) => Err(RpcError::new(ErrorKind::Internal, format!("started session {session}, but cannot record its run"))),
        (Ok(()), None, _) => Err(RpcError::new(ErrorKind::Internal, "the start answered no session")),
        (Err(error), _, _) => Err(RpcError::new(ErrorKind::Invalid, error)),
    }
}

/// What one start did: its outcome, the session when one started, and the run that records it when that could be written.
struct Started {
    outcome: Result<(), String>,
    session: Option<String>,
    run_id: Option<String>,
}

fn start_one(inner: &Arc<Inner>, job: &Pending, machine: &str, id: &str, message: &Value) -> Started {
    let title = message["title"].as_str().filter(|title| !title.trim().is_empty()).unwrap_or(id);
    let mut props = Map::new();
    props.insert(NODE_PROP.to_owned(), json!(job.address()));
    props.insert(ITEM_PROP.to_owned(), json!(id));
    let plugin = crate::plugins::owner_of(crate::plugins::Piece::Workflow(&job.workflow_id));
    let created = match &job.start {
        Start::Chat(chat) => start_chat(inner, plugin.as_deref(), job, chat, machine, title, message, props),
        Start::Session(session) => start_session(inner, plugin.as_deref(), job, session, machine, title, message, props),
    };
    let session = created.as_ref().ok().cloned();
    let mut outcome = created.map(|_| ());
    if let (Start::Session(start), Some(session)) = (&job.start, &session)
        && let Some(task) = &start.task
    {
        outcome = match template::render(task, message) {
            Ok(task) if task.trim().is_empty() => Ok(()),
            Ok(task) => assign_task(inner, task.trim(), session),
            Err(error) => Err(format!("started session {session}, but the task template failed: {error}")),
        };
    }
    let run_id = record_run(inner, job, id, title, session.as_deref(), outcome.clone());
    Started { outcome, session, run_id }
}

/// A run per start, linked to the session when one started. A run that cannot be recorded is logged: the session started anyway.
fn record_run(inner: &Arc<Inner>, job: &Pending, id: &str, title: &str, session: Option<&str>, outcome: Result<(), String>) -> Option<String> {
    let kind = job.start.type_name();
    let run = StartRun { title: format!("{kind} in workflow {}: {title}", job.workflow_name), step: format!("Start {kind} for {id}"), session };
    unattended::record_run(inner, run, outcome).map_err(|error| tracing::warn!(node = %job.address(), error = %error.message, "cannot record a workflow start run")).ok()
}

/// Assigns the task a session node names to the session it started. The session runs either way; a failure fails the run and shows on
/// the node.
fn assign_task(inner: &Arc<Inner>, task: &str, session: &str) -> Result<(), String> {
    crate::call(inner, None, "task.update", json!({ "id": task, "assign_session": session }))
        .map(|_| ())
        .map_err(|e| format!("started session {session}, but cannot assign task {task}: {}", e.message))
}

fn start_session(inner: &Arc<Inner>, plugin: Option<&str>, job: &Pending, start: &SessionStart, machine: &str, title: &str, message: &Value, props: Map<String, Value>) -> Result<String, String> {
    let mut params = Map::new();
    params.insert("name".into(), json!(crate::actions::session_name(title, &job.node)));
    params.insert("machine".into(), json!(machine));
    params.insert("remote".into(), json!(template::render(&start.remote, message).map_err(|error| format!("remote template: {error}"))?));
    if let Some(agent) = &start.agent {
        params.insert("agent".into(), json!(agent));
    }
    if let Some(prompt) = &start.prompt {
        let refs = crate::plugin_bindings::plugin_refs(inner, plugin, prompt, machine == LOCAL)?;
        let prompt = template::render(prompt, &crate::plugin_bindings::with_refs(message, refs)).map_err(|error| format!("prompt template: {error}"))?;
        params.insert("prompt".into(), json!(prompt));
    }
    if !start.tags.is_empty() {
        params.insert("tags".into(), json!(start.tags));
    }
    params.insert("props".into(), Value::Object(props));
    let created = crate::call(inner, None, "session.create", Value::Object(params)).map_err(|e| e.message)?;
    created["id"].as_str().map(str::to_owned).ok_or_else(|| "session.create answered without a session id".to_owned())
}

fn start_chat(inner: &Arc<Inner>, plugin: Option<&str>, job: &Pending, chat: &Chat, machine: &str, title: &str, message: &Value, props: Map<String, Value>) -> Result<String, String> {
    let started_as = format!("the \"{}\" node of the workflow \"{}\"", job.node, job.workflow_name);
    let workspace = crate::plugin_bindings::workspace_key(plugin, &chat.workspace)?;
    let refs = crate::plugin_bindings::plugin_refs(inner, plugin, &chat.prompt, machine == LOCAL)?;
    let text = template::render(&chat.prompt, &crate::plugin_bindings::with_refs(message, refs)).map_err(|error| format!("prompt template: {error}"))?;
    let prompt = unattended::prompt(&started_as, &workspace, &text, "A chat left active counts against the node's max_live, so it holds up the next one.");
    let chat = unattended::Chat { name: crate::actions::session_name(title, &job.node), machine, workspace: &workspace, prompt, props };
    unattended::start_chat(inner, chat).map_err(|e| e.message)
}
