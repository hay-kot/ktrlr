//! Chats nobody watches: the ones a workspace schedule fires and the ones a workflow's `chat` node starts. Both frame the prompt the
//! same way, start the chat through `session.create`, and record the start as a run linked to the chat.

use std::sync::Arc;

use ktrlr_proto::{ErrorKind, RpcError};
use runs::{Links, StepStatus};
use serde_json::{Map, Value, json};

use crate::run_service::{self, RunSpec};
use crate::Inner;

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
    /// How a refusal names the prompt, such as `the schedule's prompt`.
    pub(crate) prompt_label: &'a str,
}

/// Starts the chat and returns its session id.
pub(crate) fn start_chat(inner: &Arc<Inner>, chat: Chat) -> Result<String, RpcError> {
    refuse_leak(inner, chat.prompt_label, &chat.prompt)?;
    let params = json!({
        "name": chat.name,
        "workspace": format!("{}/workspace/{}", chat.machine, chat.workspace),
        "prompt": chat.prompt,
        "props": chat.props,
    });
    let created = crate::call(inner, None, "session.create", params)?;
    created["id"].as_str().map(str::to_owned).ok_or_else(|| RpcError::new(ErrorKind::Internal, "session.create answered without a session id"))
}

/// A prompt goes to an agent and into its transcript, so one that holds a stored secret's value starts nothing. The value can come
/// from the node's own text or from the message it renders, such as a fetched item that echoes a token.
pub(crate) fn refuse_leak(inner: &Inner, label: &str, prompt: &str) -> Result<(), RpcError> {
    crate::plugin_secrets::leak(inner, label, prompt).map_or(Ok(()), |why| Err(RpcError::new(ErrorKind::Invalid, why)))
}

/// What one start records: a run of `kind` with one step, linked to the session when one started.
pub(crate) struct StartRun<'a> {
    pub(crate) kind: &'a str,
    pub(crate) title: String,
    pub(crate) step: String,
    pub(crate) session: Option<&'a str>,
}

/// Records a start as a finished run and returns its id.
pub(crate) fn record_run(inner: &Arc<Inner>, run: StartRun, outcome: Result<(), String>) -> Result<String, RpcError> {
    let links = Links { session_id: run.session.map(str::to_owned), ..Links::default() };
    let handle = run_service::start(inner, RunSpec { kind: run.kind.to_owned(), title: run.title, links })?;
    let id = handle.run().id.clone();
    let step = handle.step(&run.step);
    match (&outcome, run.session) {
        (Ok(()), Some(session)) => step.log(&format!("started session {session}")),
        (Err(error), _) => step.log(error),
        (Ok(()), None) => {}
    }
    step.finish(if outcome.is_ok() { StepStatus::Succeeded } else { StepStatus::Failed });
    handle.finish(outcome);
    Ok(id)
}
