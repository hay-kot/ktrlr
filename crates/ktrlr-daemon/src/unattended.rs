//! Chats nobody watches: the ones a workspace schedule fires and the ones a workflow's `chat` node starts. Both frame the prompt the
//! same way, start the chat through `session.create`, and record the start as a run linked to the chat. A workflow's `session` node
//! records its start the same way.

use std::sync::Arc;

use ktrlr_proto::{ErrorKind, RpcError};
use runs::{Links, StepStatus};
use serde_json::{Map, Value, json};

use crate::Inner;
use crate::run_service::{self, RunSpec};

/// The first message of a chat nobody watches: `started_as` says what started it (`the scheduled task "x"`), and `left_active` what a
/// chat that does not end holds up.
pub(crate) fn prompt(started_as: &str, workspace: &str, task: &str, left_active: &str) -> String {
    format!(
        "You are running as {started_as} in the \"{workspace}\" workspace. Nobody is watching this chat. Do the task below without asking questions; if something blocks you, say what it is and stop.\n\n{}\n\n\
         When your task is complete you MUST end this session. Run this command, exactly as written, as your last step:\n\n    ktrl session end\n\n\
         ktrlr stops this chat a few seconds later and keeps its record. Anything worth keeping belongs in a file or a document, not in this conversation. {left_active}",
        task.trim_end()
    )
}

pub(crate) struct Chat<'a> {
    pub(crate) name: String,
    pub(crate) machine: &'a str,
    pub(crate) workspace: &'a str,
    pub(crate) prompt: String,
    pub(crate) props: Map<String, Value>,
}

/// Starts the chat and returns its session id.
pub(crate) fn start_chat(inner: &Arc<Inner>, chat: Chat) -> Result<String, RpcError> {
    let params = json!({
        "name": chat.name,
        "workspace": format!("{}/workspace/{}", chat.machine, chat.workspace),
        "prompt": chat.prompt,
        "props": chat.props,
    });
    let created = crate::call(inner, None, "session.create", params)?;
    created["id"].as_str().map(str::to_owned).ok_or_else(|| RpcError::new(ErrorKind::Internal, "session.create answered without a session id"))
}

/// The run kind of every start nobody asked for at that moment: a schedule's fire and a workflow node's start, Run now included.
pub(crate) const RUN_KIND: &str = "unattended.start";

/// What one start records: a run with one step, linked to the session when one started.
pub(crate) struct StartRun<'a> {
    pub(crate) title: String,
    pub(crate) step: String,
    pub(crate) session: Option<&'a str>,
    pub(crate) task: Option<&'a str>,
}

/// Records a start as a finished run and returns its id.
pub(crate) fn record_run(inner: &Arc<Inner>, run: StartRun, outcome: Result<(), String>) -> Result<String, RpcError> {
    let links = Links { session_id: run.session.map(str::to_owned), task_id: run.task.map(str::to_owned), ..Links::default() };
    let handle = run_service::start(inner, RunSpec { kind: RUN_KIND.to_owned(), title: run.title, links })?;
    let id = handle.run().id.clone();
    let step = handle.step(&run.step);
    match (&outcome, run.session) {
        (Ok(()), Some(session)) => step.log(&format!("started session {session}")),
        (Err(error), _) => step.log(error),
        (Ok(()), None) => {
            if let Some(task) = run.task {
                step.log(&format!("filed task {task}"));
            }
        }
    }
    step.finish(if outcome.is_ok() { StepStatus::Succeeded } else { StepStatus::Failed });
    handle.finish(outcome);
    Ok(id)
}
