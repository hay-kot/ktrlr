//! Starts the sessions of a workflow's start nodes (`chat`, `session`) for the messages a poll offered them.
//!
//! A poll decides under the state lock which messages are new to a node (`inbox::settle`); this module starts them after the lock
//! is released, on a thread per node and poll, because a start can take seconds and may call another machine. One node's starts
//! take turns, so the count of its live sessions is right when the next poll's thread reads it.
//!
//! Each start claims the message id in `inbox.db` before it calls `session.create`: a start is at most once, as a schedule's fire
//! is, and a failed one is not retried. It records a `workflow.start` run, linked to the session when one started.

use std::sync::{Arc, Mutex};

use ::inbox::notify as template;
use ::inbox::workflow::{Chat, SessionStart, Start};
use ktrlr_ops::core::machines::LOCAL;
use runs::{Links, StepStatus};
use serde_json::{Map, Value, json};

use crate::run_service::{self, RunSpec};
use crate::Inner;

pub(crate) const RUN_KIND: &str = "workflow.start";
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

fn node_turn(inner: &Arc<Inner>, address: &str) -> Arc<Mutex<()>> {
    inner.state().inbox.start_turn(address)
}

/// Starts messages until the node's live sessions reach `max_live`. The messages after that stay unclaimed for a later poll. The error
/// is the last start's that failed, or why the live count could not be read.
fn start_within_cap(inner: &Arc<Inner>, job: &Pending, address: &str) -> Result<(), String> {
    let machine = job.start.machine().unwrap_or(LOCAL).to_owned();
    let mut live = live_sessions(inner, &machine, address)?;
    let mut last_error = None;
    for (id, message) in &job.messages {
        if live >= job.start.max_live() {
            break;
        }
        let claimed = inner.state().inbox.store.start_claim(&job.workflow_id, &job.node, id, crate::inbox::now_ms()).map_err(|e| e.to_string())?;
        if !claimed {
            continue;
        }
        match start_one(inner, job, &machine, id, message) {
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
    Ok(sessions
        .iter()
        .filter(|session| matches!(session["state"].as_str(), Some("active" | "creating")))
        .filter(|session| session["props"][NODE_PROP].as_str() == Some(address))
        .count())
}

fn start_one(inner: &Arc<Inner>, job: &Pending, machine: &str, id: &str, message: &Value) -> Result<(), String> {
    let title = message["title"].as_str().filter(|title| !title.trim().is_empty()).unwrap_or(id);
    let mut props = Map::new();
    props.insert(NODE_PROP.to_owned(), json!(job.address()));
    props.insert(ITEM_PROP.to_owned(), json!(id));
    let plugin = crate::plugins::owner_of(inner, crate::plugins::Piece::Workflow(&job.workflow_id));
    let params = match &job.start {
        Start::Chat(chat) => chat_params(inner, plugin.as_deref(), job, chat, machine, title, message, props),
        Start::Session(session) => session_params(inner, plugin.as_deref(), job, session, machine, title, message, props),
    };
    let params = match params {
        Ok(params) => params,
        Err(error) => {
            record_run(inner, job, id, title, None, Err(error.clone()));
            return Err(error);
        }
    };
    let created = crate::call(inner, None, "session.create", Value::Object(params));
    let session = created.as_ref().ok().and_then(|created| created["id"].as_str()).map(str::to_owned);
    let mut outcome = created.map(|_| ()).map_err(|e| e.message);
    if let (Start::Session(start), Some(session)) = (&job.start, &session)
        && let Some(task) = start.task.as_deref().map(|task| template::render(task, message)).filter(|task| !task.trim().is_empty())
    {
        outcome = assign_task(inner, task.trim(), session);
    }
    record_run(inner, job, id, title, session.as_deref(), outcome.clone());
    outcome
}

/// A run per start, linked to the session when one started. A run that cannot be recorded is logged: the session started anyway.
fn record_run(inner: &Arc<Inner>, job: &Pending, id: &str, title: &str, session: Option<&str>, outcome: Result<(), String>) {
    let links = Links { session_id: session.map(str::to_owned), ..Links::default() };
    let spec = RunSpec { kind: RUN_KIND.to_owned(), title: format!("{} in workflow {}: {title}", job.start.type_name(), job.workflow_name), links };
    let handle = match run_service::start(inner, spec) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!(node = %job.address(), error = %error.message, "cannot record a workflow start run");
            return;
        }
    };
    let step = handle.step(&format!("Start {} for {id}", job.start.type_name()));
    match (&outcome, session) {
        (Ok(()), Some(session)) => step.log(&format!("started session {session}")),
        (Err(error), _) => step.log(error),
        (Ok(()), None) => {}
    }
    step.finish(if outcome.is_ok() { StepStatus::Succeeded } else { StepStatus::Failed });
    handle.finish(outcome);
}

/// Assigns the task a session node names to the session it started. The session runs either way; a failure fails the run and shows on
/// the node.
fn assign_task(inner: &Arc<Inner>, task: &str, session: &str) -> Result<(), String> {
    crate::call(inner, None, "task.update", json!({ "id": task, "assign_session": session }))
        .map(|_| ())
        .map_err(|e| format!("started session {session}, but cannot assign task {task}: {}", e.message))
}

/// A prompt goes to an agent and into its transcript, so one that holds a stored secret's value starts nothing. The value can come
/// from the node's own text or from the message it renders, such as a fetched item that echoes a token.
fn refuse_leak(inner: &Inner, prompt: &str) -> Result<(), String> {
    crate::plugin_secrets::leak(inner, "the prompt", prompt).map_or(Ok(()), Err)
}

fn session_params(inner: &Inner, plugin: Option<&str>, job: &Pending, start: &SessionStart, machine: &str, title: &str, message: &Value, props: Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut params = Map::new();
    params.insert("name".into(), json!(crate::actions::session_name(title, &job.node)));
    params.insert("machine".into(), json!(machine));
    params.insert("remote".into(), json!(template::render(&start.remote, message)));
    if let Some(agent) = &start.agent {
        params.insert("agent".into(), json!(agent));
    }
    if let Some(prompt) = &start.prompt {
        let prompt = crate::plugin_bindings::render_refs(inner, plugin, prompt, machine == LOCAL)?;
        let prompt = template::render(&prompt, message);
        refuse_leak(inner, &prompt)?;
        params.insert("prompt".into(), json!(prompt));
    }
    if !start.tags.is_empty() {
        params.insert("tags".into(), json!(start.tags));
    }
    params.insert("props".into(), Value::Object(props));
    Ok(params)
}

fn chat_params(inner: &Inner, plugin: Option<&str>, job: &Pending, chat: &Chat, machine: &str, title: &str, message: &Value, props: Map<String, Value>) -> Result<Map<String, Value>, String> {
    let started_as = format!("the \"{}\" node of the workflow \"{}\"", job.node, job.workflow_name);
    let workspace = crate::plugin_bindings::workspace_key(inner, plugin, &chat.workspace)?;
    let text = crate::plugin_bindings::render_refs(inner, plugin, &chat.prompt, machine == LOCAL)?;
    let prompt = crate::scheduler::unattended_prompt(&started_as, &workspace, &template::render(&text, message), "A chat left active counts against the node's max_live, so it holds up the next one.");
    refuse_leak(inner, &prompt)?;
    let mut params = Map::new();
    params.insert("name".into(), json!(crate::actions::session_name(title, &job.node)));
    params.insert("workspace".into(), json!(format!("{machine}/workspace/{workspace}")));
    params.insert("prompt".into(), json!(prompt));
    params.insert("props".into(), Value::Object(props));
    Ok(params)
}
