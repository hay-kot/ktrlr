//! `action.*`: the actions of `<config home>/actions.yml`, run on inbox items and sessions. Each daemon reads its own file and runs its own actions
//! (shell commands live where their scripts are); the hub forwards a call to the machine it names (`machines::route`).
//!
//! The file is watched like a workflow: a bad edit keeps the last good actions and writes `actions.error` beside the file, a good one
//! removes it. Every run is a run of kind `action`.

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::inbox::actions::{self as file, Action, Actions, Kind, LaunchSession, SessionFacts, Shell, Target};
use ::inbox::notify as template;
use ktrlr_ops::core::actions::{ActionInputRow, ActionList, ActionListIn, ActionListOut, ActionRow, ActionRun, ActionRunIn};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::runs::RunOut;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::{RecursiveMode, Watcher};
use runs::{Links, StepStatus};
use serde_json::{Map, Value, json};

use crate::run_service::{self, ExecError, RunSpec};
use crate::{Inner, Router, lock};

pub(crate) const FILE: &str = "actions.yml";
const ERROR_FILE: &str = "actions.error";
const RUN_KIND: &str = "action";
/// Editors save in several steps; one reload after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(100);
/// A session name is at most `sessions::name::MAX_LENGTH`; the suffix keeps two launches from one item apart.
const NAME_SUFFIX_LENGTH: usize = 4;

pub fn action_handlers(router: &mut Router) {
    router.bind_free::<ActionList>(|inner, _, input| list(inner, &input));
    // Free: reading the item may call another machine, and the run it starts takes the state lock itself.
    router.bind_free::<ActionRun>(|inner, _, input| run(inner, input));
}

/// What `Inner` holds for the actions file: what was last read, and the watch.
#[derive(Default)]
pub(crate) struct Runtime {
    loaded: Mutex<Loaded>,
    watch: Mutex<Option<Watch>>,
    /// One reload at a time: the watcher and `start` both reload, and two that read the same edit would apply it twice.
    reloading: Mutex<()>,
}

#[derive(Default)]
struct Loaded {
    /// The last good file.
    actions: Actions,
    /// Why the newest text of the file was refused.
    error: Option<String>,
    /// What the file held when it was last read, so an event that changes nothing reloads nothing.
    read_text: Option<String>,
}

fn path(inner: &Inner) -> PathBuf {
    inner.options.paths.config_home.join(FILE)
}

fn error_path(inner: &Inner) -> PathBuf {
    inner.options.paths.config_home.join(ERROR_FILE)
}

// ---- the file ----------------------------------------------------------------

/// Reads the file now and starts the watch. The actions are in force before the first call.
pub(crate) fn start(inner: &Arc<Inner>) {
    let _ = std::fs::create_dir_all(&inner.options.paths.config_home);
    reload(inner);
    *lock(&inner.actions.watch) = start_watch(inner);
}

fn reload(inner: &Arc<Inner>) {
    let _one_at_a_time = lock(&inner.actions.reloading);
    let text = match std::fs::read_to_string(path(inner)) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return refuse(inner, &format!("cannot read {FILE}: {e}"), None),
    };
    let Some(text) = text else { return forget(inner) };
    if lock(&inner.actions.loaded).read_text.as_ref() == Some(&text) {
        return;
    }
    match file::parse(&text) {
        Ok(actions) => accept(inner, actions, text),
        Err(error) => refuse(inner, &format!("{FILE}: {error}"), Some(text)),
    }
}

fn accept(inner: &Arc<Inner>, actions: Actions, text: String) {
    let _ = std::fs::remove_file(error_path(inner));
    *lock(&inner.actions.loaded) = Loaded { actions, error: None, read_text: Some(text) };
    inner.state().hub.publish(Topic::Inbox, "action.changed", json!({ "machine": LOCAL, "error": null }));
}

/// A file that does not read: the last good actions stay in force, and the reason goes beside the file and to subscribers.
fn refuse(inner: &Arc<Inner>, error: &str, text: Option<String>) {
    tracing::warn!(%error, "actions.yml not applied");
    if let Err(e) = std::fs::write(error_path(inner), format!("{error}\n")) {
        tracing::warn!(error = %e, "cannot write the actions error file");
    }
    {
        let mut loaded = lock(&inner.actions.loaded);
        loaded.error = Some(error.to_owned());
        if text.is_some() {
            loaded.read_text = text;
        }
    }
    let mut state = inner.state();
    state.hub.publish(Topic::Config, "config.invalid", json!({ "file": FILE, "error": error }));
    state.hub.publish(Topic::Inbox, "action.changed", json!({ "machine": LOCAL, "error": error }));
}

/// The file is gone: no actions and no error. A machine that never had one sends nothing.
fn forget(inner: &Arc<Inner>) {
    let _ = std::fs::remove_file(error_path(inner));
    let had_something = {
        let mut loaded = lock(&inner.actions.loaded);
        let had = loaded.read_text.is_some() || loaded.error.is_some();
        *loaded = Loaded::default();
        had
    };
    if had_something {
        inner.state().hub.publish(Topic::Inbox, "action.changed", json!({ "machine": LOCAL, "error": null }));
    }
}

enum Signal {
    Change,
    /// The watch is live: read the file again, because a change before this point produced no event.
    WatchLive,
    Stop,
}

/// Keeps the watch and its reload thread alive. Dropping it stops both.
struct Watch {
    signals: Sender<Signal>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

fn start_watch(inner: &Arc<Inner>) -> Option<Watch> {
    let folder = inner.options.paths.config_home.clone();
    let (tx, rx) = channel::<Signal>();
    let events = tx.clone();
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("actions-watch".into()).spawn(move || {
        let _watcher = watch_file(&folder, events);
        while let Ok(signal) = rx.recv() {
            if matches!(signal, Signal::Stop) {
                return;
            }
            while let Ok(next) = rx.recv_timeout(DEBOUNCE) {
                if matches!(next, Signal::Stop) {
                    return;
                }
            }
            let Some(inner) = reach.upgrade() else { return };
            reload(&inner);
        }
    });
    match spawned {
        Ok(_) => Some(Watch { signals: tx }),
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the actions watcher");
            None
        }
    }
}

/// Watches the config folder, because an editor that saves by renaming a new file over `actions.yml` ends the watch of the old file.
/// Only `actions.yml` counts: the reload writes `actions.error` into the same folder, and reacting to it would loop.
fn watch_file(folder: &std::path::Path, signals: Sender<Signal>) -> Option<notify::RecommendedWatcher> {
    let live = signals.clone();
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && event.paths.iter().any(|path| path.file_name().is_some_and(|name| name == FILE))
        {
            let _ = signals.send(Signal::Change);
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the actions watcher");
            return None;
        }
    };
    if let Err(e) = watcher.watch(folder, RecursiveMode::NonRecursive) {
        tracing::warn!(error = %e, folder = %folder.display(), "cannot watch actions.yml");
        return None;
    }
    let _ = live.send(Signal::WatchLive);
    Some(watcher)
}

// ---- action.list -------------------------------------------------------------

fn row(action: &Action) -> ActionRow {
    ActionRow {
        id: action.id.clone(),
        label: action.label.clone(),
        kind: action.kind.name().to_owned(),
        targets: action.targets.iter().map(|target| target.as_str().to_owned()).collect(),
        applies_to: action.applies_to.clone(),
        icon: action.icon.clone(),
        inputs: action
            .inputs
            .iter()
            .map(|input| ActionInputRow {
                name: input.name.clone(),
                label: input.label.clone(),
                kind: match input.kind {
                    file::InputType::Text => "text",
                    file::InputType::Select => "select",
                    file::InputType::Multiline => "multiline",
                }
                .to_owned(),
                options: input.options.clone(),
                placeholder: input.placeholder.clone(),
                required: input.required,
                default: input.default.clone(),
            })
            .collect(),
    }
}

fn list(inner: &Arc<Inner>, input: &ActionListIn) -> Result<ActionListOut, RpcError> {
    let loaded = lock(&inner.actions.loaded);
    let actions = loaded
        .actions
        .actions
        .iter()
        .filter(|action| input.target.as_deref().is_none_or(|target| action.targets.iter().any(|t| t.as_str() == target)))
        // A kind is an item's: an action with no item target applies to no item.
        .filter(|action| input.kind.as_deref().is_none_or(|kind| action.has_target(Target::Item) && action.applies_to_kind(kind)))
        .map(row)
        .collect();
    Ok(ActionListOut { machine: LOCAL.to_owned(), actions, error: loaded.error.clone() })
}

// ---- action.run --------------------------------------------------------------

fn invalid_params(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::InvalidParams, message)
}

fn internal(what: &str, e: impl std::fmt::Display) -> RpcError {
    tracing::error!(error = %e, "{what}");
    RpcError::new(ErrorKind::Internal, "internal error")
}

/// An item id as `<machine>/<id>`: the hub's own items are `local/<id>`.
fn qualified(item: &str) -> String {
    if item.contains('/') { item.to_owned() } else { format!("{LOCAL}/{item}") }
}

/// What an action needs of its item, read from the item's own machine.
struct ItemFacts {
    qualified_id: String,
    title: String,
    kind: String,
    message: Value,
}

fn read_item(inner: &Arc<Inner>, item: &str) -> Result<ItemFacts, RpcError> {
    // Through the router, so an item of another machine is read there.
    let shown = crate::call(inner, None, "inbox_item.show", json!({ "item": item }))?;
    let text = |key: &str| shown[key].as_str().unwrap_or_default().to_owned();
    Ok(ItemFacts { qualified_id: qualified(item), title: text("title"), kind: text("kind"), message: shown["payload"].clone() })
}

/// What the action acts on, read from the machine that holds it.
enum Subject {
    Item(ItemFacts),
    Session(SessionFacts),
}

impl Subject {
    fn env(&self) -> Vec<(String, String)> {
        match self {
            Subject::Item(item) => file::item_env(&item.message, &item.qualified_id),
            Subject::Session(session) => file::session_env(session),
        }
    }

    fn name(&self) -> &str {
        match self {
            Subject::Item(item) => &item.qualified_id,
            Subject::Session(session) => &session.id,
        }
    }
}

/// The session as a session action sees it. `action.run` with a session runs on the session's machine (`machines::route`), so the session is
/// one of this daemon's.
fn read_session(inner: &Arc<Inner>, session: &str) -> Result<SessionFacts, RpcError> {
    let local = session.strip_prefix(&format!("{LOCAL}/")).unwrap_or(session);
    let shown = crate::call(inner, None, "session.show", json!({ "session": local }))?;
    let text = |key: &str| shown[key].as_str().unwrap_or_default().to_owned();
    let pr = shown["pr"]["url"].as_str().filter(|url| !url.is_empty()).map(str::to_owned);
    let web_url = pr.or_else(|| file::remote_web_url(&text("remote"))).unwrap_or_default();
    Ok(SessionFacts { id: qualified(&text("id")), name: text("name"), path: text("path"), branch: text("branch"), repo: text("repo"), web_url, machine: LOCAL.to_owned() })
}

fn run(inner: &Arc<Inner>, input: ActionRunIn) -> Result<RunOut, RpcError> {
    let action = {
        let loaded = lock(&inner.actions.loaded);
        match loaded.actions.get(&input.action) {
            Some(action) => action.clone(),
            None => {
                let mut error = RpcError::new(ErrorKind::NotFound, format!("no action {:?}", input.action)).hint("action.list shows the actions");
                if let Some(refused) = &loaded.error {
                    error = error.hint(format!("the newest edit of actions.yml was refused: {refused}"));
                }
                return Err(error);
            }
        }
    };
    let targets = || action.targets.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(", ");
    let inputs = action.resolve_inputs(&input.inputs.unwrap_or_default()).map_err(invalid_params)?;
    let subject = match (input.item, input.session) {
        (Some(item), None) => {
            if !action.has_target(Target::Item) {
                return Err(invalid_params(format!("action {:?} is not an item action: its targets are {}", action.id, targets())));
            }
            let facts = read_item(inner, &item)?;
            if !action.applies_to_kind(&facts.kind) {
                return Err(invalid_params(format!("action {:?} applies to {} items, and {} is a {} item", action.id, action.applies_to.join(", "), facts.qualified_id, facts.kind)));
            }
            Subject::Item(facts)
        }
        (None, Some(session)) => {
            if !action.has_target(Target::Session) && !action.has_target(Target::Statusbar) {
                return Err(invalid_params(format!("action {:?} is not a session or statusbar action: its targets are {}", action.id, targets())));
            }
            Subject::Session(read_session(inner, &session)?)
        }
        _ => return Err(invalid_params("give item or session, one of them")),
    };
    let spec = RunSpec { kind: RUN_KIND.to_owned(), title: action.label.clone(), links: Links::default() };
    match &action.kind {
        Kind::Shell(shell) => start_shell(inner, spec, &action, shell, &subject, &inputs),
        Kind::LaunchSession(launch) => start_launch(inner, spec, launch, &subject, &inputs, input.run_on),
    }
    .map(|run| RunOut { run })
}

#[cfg(not(windows))]
fn shell_argv(command: &str) -> Vec<String> {
    vec!["sh".to_owned(), "-c".to_owned(), command.to_owned()]
}

/// Windows has no `sh`; `cmd /C` is its shell for one command line.
#[cfg(windows)]
fn shell_argv(command: &str) -> Vec<String> {
    vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
}

fn start_shell(inner: &Arc<Inner>, spec: RunSpec, action: &Action, shell: &Shell, subject: &Subject, inputs: &std::collections::BTreeMap<String, String>) -> Result<runs::Run, RpcError> {
    let handle = run_service::start(inner, spec)?;
    let run = handle.run().clone();
    let argv = shell_argv(&shell.command);
    // A session action runs in the session's folder, as in Hive; the action's own cwd wins.
    let folder = match subject {
        Subject::Session(session) if !session.path.is_empty() => session.path.as_str(),
        _ => "~",
    };
    let cwd = crate::agent_sessions::expand_home(shell.cwd.as_deref().unwrap_or(folder));
    let recorded: Vec<(String, String)> = shell.env.iter().map(|(name, value)| (name.clone(), value.clone())).collect();
    // After the action's own variables, so a `KTRLR_*` name in `env` cannot hide the item.
    let hidden: Vec<(String, String)> = subject.env().into_iter().chain(file::input_env(inputs)).collect();
    let timeout = shell.timeout;
    let step_title = format!("{} on {}", action.id, subject.name());
    let spawned = std::thread::Builder::new().name("ktrl-action".into()).spawn(move || {
        let step = handle.step(&step_title);
        let outcome = match step.exec_limited(&argv, Some(cwd.as_path()), &recorded, &hidden, timeout) {
            Ok(0) => {
                step.finish(StepStatus::Succeeded);
                Ok(())
            }
            Ok(code) => {
                step.finish(StepStatus::Failed);
                Err(format!("the command exited with code {code}"))
            }
            Err(ExecError::Cancelled) => {
                step.finish(StepStatus::Cancelled);
                Ok(())
            }
            Err(ExecError::Failed(message)) => {
                step.finish(StepStatus::Failed);
                Err(message)
            }
        };
        handle.finish(outcome);
    });
    spawned.map(|_| run).map_err(|e| internal("cannot start an action thread", e))
}

fn start_launch(inner: &Arc<Inner>, spec: RunSpec, launch: &LaunchSession, subject: &Subject, inputs: &std::collections::BTreeMap<String, String>, run_on: Option<String>) -> Result<runs::Run, RpcError> {
    let (root, title, source_item) = match subject {
        Subject::Item(facts) => (json!({ "item": facts.message, "inputs": inputs }), facts.title.as_str(), Some(facts.qualified_id.as_str())),
        Subject::Session(session) => (json!({ "session": session, "inputs": inputs }), session.name.as_str(), None),
    };
    let render = |text: &String| template::render(text, &root);
    let mut params = Map::new();
    params.insert("name".into(), json!(session_name(title, &spec.title)));
    if let Some(machine) = run_on {
        params.insert("machine".into(), json!(machine));
    }
    if let Some(remote) = &launch.remote {
        params.insert("remote".into(), json!(render(remote)));
    }
    if let Some(workspace) = &launch.workspace {
        params.insert("workspace".into(), json!(render(workspace)));
    }
    if let Some(prompt) = &launch.prompt {
        params.insert("prompt".into(), json!(render(prompt)));
    }
    if let Some(agent) = &launch.agent {
        params.insert("agent".into(), json!(agent));
    }
    if !launch.tags.is_empty() {
        params.insert("tags".into(), json!(launch.tags));
    }
    if let Some(item) = source_item {
        params.insert("source_item".into(), json!(item));
    }

    let handle = run_service::start(inner, spec)?;
    let run = handle.run().clone();
    let reach = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("ktrl-action".into()).spawn(move || {
        let step = handle.step("start session");
        let outcome = match crate::call(&reach, None, "session.create", Value::Object(params)) {
            Ok(created) => {
                step.log(&format!("started session {}", created["id"].as_str().unwrap_or("(no id)")));
                step.finish(StepStatus::Succeeded);
                Ok(())
            }
            Err(e) => {
                step.finish(StepStatus::Failed);
                Err(e.message)
            }
        };
        handle.finish(outcome);
    });
    spawned.map(|_| run).map_err(|e| internal("cannot start an action thread", e))
}

/// The item's title as a session name: the characters a name allows, at most `MAX_LENGTH` with a short suffix, so a second launch from the
/// same item does not fail on a name that is taken. An item with no usable title takes the action's label.
fn session_name(title: &str, label: &str) -> String {
    let clean = |text: &str| -> String {
        let spaced: String = text.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-') { c } else { ' ' }).collect();
        let words: Vec<&str> = spaced.split_whitespace().collect();
        words.join(" ").trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).to_owned()
    };
    let base = Some(clean(title)).filter(|name| !name.is_empty()).or_else(|| Some(clean(label)).filter(|name| !name.is_empty())).unwrap_or_else(|| "session".to_owned());
    sessions::name::with_suffix(&base, &sessions::random_chars(NAME_SUFFIX_LENGTH))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_name_keeps_to_the_allowed_characters_and_length() {
        let name = session_name("Fix the (flaky) test: a/b -- caf\u{e9} \u{1f600} #12", "Work");
        assert!(sessions::name::validate(&name).is_ok(), "{name}");
        assert!(name.starts_with("Fix the flaky test: a/b"), "{name}");
        let long = session_name(&"word ".repeat(40), "Work");
        assert!(sessions::name::validate(&long).is_ok() && long.len() <= sessions::name::MAX_LENGTH, "{long}");
        let none = session_name("\u{1f600}", "Work on it");
        assert!(none.starts_with("Work on it-") && sessions::name::validate(&none).is_ok(), "{none}");
        assert!(sessions::name::validate(&session_name("", "!!")).is_ok(), "an empty title and label still name the session");
    }

    #[test]
    fn items_are_named_with_their_machine() {
        assert_eq!(qualified("i-1"), "local/i-1");
        assert_eq!(qualified("local/i-1"), "local/i-1");
        assert_eq!(qualified("box/i-1"), "box/i-1");
    }
}
