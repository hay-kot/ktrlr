//! `action.*`: the actions of `<config home>/actions.yml`, run on inbox items and sessions. Each daemon reads its own file and runs its own actions
//! (shell commands live where their scripts are); the hub forwards a call to the machine it names (`machines::route`).
//!
//! The file is watched like a workflow: a bad edit keeps the last good actions and writes `actions.error` beside the file, a good one
//! removes it. Every run is a run of kind `action`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ::inbox::actions::{self as file, Action, Actions, Kind, LaunchSession, Open, Program, Shell, Target};
use ::inbox::context::{Context, MachineContext, PrContext, RepoContext, SessionContext};
use ::inbox::template;
use ktrlr_ops::agent::actions::{ActionInputRow, ActionList, ActionListIn, ActionListOut, ActionRow, ActionRun, ActionRunIn, ActionRunOut};
use ktrlr_ops::core::inbox::InboxItemShowOut;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use runs::{Links, StepStatus};
use serde_json::{Map, Value, json};

use crate::config_file::{self, Watch};
use crate::run_service::{self, ExecError, RunSpec};
use crate::{Inner, Router, lock};

pub(crate) const FILE: &str = "actions.yml";
const ERROR_FILE: &str = "actions.error";
const RUN_KIND: &str = "action";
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
    /// The SVG of each action whose `icon` is a file, as a data URL, by action id.
    icon_files: BTreeMap<String, String>,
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

fn file_path(inner: &Inner) -> PathBuf {
    inner.options.paths.config_home.join(FILE)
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
    let read = file::parse(&text).and_then(|actions| Ok((icon_files(&actions, &inner.options.paths.config_home)?, actions)));
    match read {
        Ok((icon_files, actions)) => accept(inner, actions, icon_files, text),
        Err(error) => refuse(inner, &format!("{FILE}: {error}"), Some(text)),
    }
}

/// Reads the SVG that each path `icon` names, here, so a machine's actions draw on whichever machine shows them. A path is absolute,
/// `~/...`, or relative to the folder of the actions file. The files are not watched: an edit to one shows at the next edit of
/// the actions file.
fn icon_files(actions: &Actions, config_home: &Path) -> Result<BTreeMap<String, String>, String> {
    use base64::Engine as _;
    let mut found = BTreeMap::new();
    for action in &actions.actions {
        let Some(icon) = action.icon.as_deref().filter(|icon| ktrlr_proto::icons::is_icon_file(icon)) else { continue };
        let expanded = crate::paths::expand_home(icon);
        let file = if expanded.is_absolute() { expanded } else { config_home.join(expanded) };
        let why = |reason: String| format!("action {}: icon {icon}: {reason}", action.id);
        let bytes = std::fs::read(&file).map_err(|e| why(format!("cannot read {}: {e}", file.display())))?;
        if bytes.len() > ktrlr_proto::icons::MAX_ICON_FILE_BYTES {
            return Err(why(format!("{} bytes is more than an icon may have ({})", bytes.len(), ktrlr_proto::icons::MAX_ICON_FILE_BYTES)));
        }
        if let Some(refused) = ktrlr_proto::icons::svg_refusal(&String::from_utf8_lossy(&bytes)) {
            return Err(why(refused));
        }
        found.insert(action.id.clone(), format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)));
    }
    Ok(found)
}

fn accept(inner: &Arc<Inner>, actions: Actions, icon_files: BTreeMap<String, String>, text: String) {
    config_file::clear_error(&file_path(inner), &error_path(inner));
    *lock(&inner.actions.loaded) = Loaded { actions, icon_files, error: None, read_text: Some(text) };
    inner.state().hub.publish(Topic::Inbox, "action.changed", json!({ "machine": LOCAL, "error": null }));
}

/// A file that does not read: the last good actions stay in force, and the reason goes beside the file and to subscribers.
fn refuse(inner: &Arc<Inner>, error: &str, text: Option<String>) {
    config_file::write_error(&file_path(inner), &error_path(inner), error);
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
    config_file::clear_error(&file_path(inner), &error_path(inner));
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

/// Ends the watch of `actions.yml` and waits for its thread until `until`.
pub(crate) fn stop(inner: &Inner, until: std::time::Instant) {
    let watch = lock(&inner.actions.watch).take();
    if let Some(watch) = watch {
        watch.stop(until);
    }
}

fn start_watch(inner: &Arc<Inner>) -> Option<Watch> {
    let reach = Arc::downgrade(inner);
    let watch = config_file::start("actions-watch", &inner.options.paths.config_home, FILE, inner.options.file_events, move || {
        let Some(inner) = reach.upgrade() else { return false };
        reload(&inner);
        true
    });
    match watch {
        Ok(watch) => Some(watch),
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the actions watcher");
            None
        }
    }
}

// ---- action.list -------------------------------------------------------------

fn row(action: &Action, icon_files: &BTreeMap<String, String>) -> ActionRow {
    ActionRow {
        id: action.id.clone(),
        label: action.label.clone(),
        kind: action.kind.name().to_owned(),
        targets: action.targets.iter().map(|target| target.as_str().to_owned()).collect(),
        applies_to: action.applies_to.clone(),
        icon: action.icon.clone(),
        icon_svg: icon_files.get(&action.id).cloned(),
        statusbar_label: action.statusbar_label,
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
        .map(|action| row(action, &loaded.icon_files))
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
    let shown: InboxItemShowOut = serde_json::from_value(crate::call(inner, None, "inbox_item.show", json!({ "item": item }))?).map_err(|e| internal("an inbox item did not read", e))?;
    let message = ::inbox::card::Card::from(shown.card).to_message(&shown.key_id);
    let text = |key: &str| message[key].as_str().unwrap_or_default().to_owned();
    Ok(ItemFacts { qualified_id: qualified(item), title: text("title"), kind: text("kind"), message })
}

/// What the action acts on, read from the machine that holds it.
enum Subject {
    Item(ItemFacts),
    Session(SessionContext),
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
fn read_session(inner: &Arc<Inner>, session: &str) -> Result<SessionContext, RpcError> {
    let local = session.strip_prefix(&format!("{LOCAL}/")).unwrap_or(session);
    let shown = crate::call(inner, None, "session.show", json!({ "session": local }))?;
    let text = |key: &str| shown[key].as_str().unwrap_or_default().to_owned();
    let pr = &shown["pr"];
    let pr = pr["url"].as_str().filter(|url| !url.is_empty()).map(|url| PrContext {
        number: pr["number"].as_u64().unwrap_or_default(),
        url: url.to_owned(),
        title: pr["title"].as_str().unwrap_or_default().to_owned(),
        state: pr["state"].as_str().unwrap_or_default().to_owned(),
        draft: pr["draft"].as_bool().unwrap_or_default(),
        checks: pr["checks"].as_str().map(str::to_owned),
    });
    Ok(SessionContext {
        id: qualified(&text("id")),
        name: text("name"),
        path: text("path"),
        branch: text("branch"),
        machine: LOCAL.to_owned(),
        repo: RepoContext::new(&text("repo"), &text("remote")),
        pr,
    })
}

/// What the action's templates render over.
fn template_context(subject: &Subject, inputs: &std::collections::BTreeMap<String, String>) -> Value {
    let (session, item) = match subject {
        Subject::Item(facts) => (None, Some(facts.message.clone())),
        Subject::Session(session) => (Some(session.clone()), None),
    };
    Context { machine: MachineContext { name: ktrlr_proto::host_name() }, session, item, inputs: inputs.clone() }.to_value()
}

fn run(inner: &Arc<Inner>, input: ActionRunIn) -> Result<ActionRunOut, RpcError> {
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
        Kind::Shell(shell) => start_shell(inner, spec, &action, shell, &subject, &inputs).map(|run| ActionRunOut { run, url: None }),
        Kind::LaunchSession(launch) => start_launch(inner, spec, launch, &subject, &inputs, input.run_on).map(|run| ActionRunOut { run, url: None }),
        Kind::Open(open) => open_page(inner, spec, open, &subject, &inputs),
    }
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
    let argv = match &shell.program {
        Program::Command(command) => shell_argv(command),
        Program::Args(args) => file::render_args(args, &template_context(subject, inputs)).map_err(|error| invalid_params(format!("the action's {error}")))?,
    };
    let handle = run_service::start(inner, spec)?;
    let run = handle.run().clone();
    // A session action runs in the session's folder, as in Hive; the action's own cwd wins.
    let folder = match subject {
        Subject::Session(session) if !session.path.is_empty() => session.path.as_str(),
        _ => "~",
    };
    let cwd = crate::paths::expand_home(shell.cwd.as_deref().unwrap_or(folder));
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

/// Renders the page and answers it for the app to open on the person's computer: the daemon may be on another machine, where
/// opening it would show nobody anything. The run records which page, and ends at once.
fn open_page(inner: &Arc<Inner>, spec: RunSpec, open: &Open, subject: &Subject, inputs: &std::collections::BTreeMap<String, String>) -> Result<ActionRunOut, RpcError> {
    let rendered = template::render(&open.url, &template_context(subject, inputs)).map_err(|error| invalid_params(format!("the action's url template: {error}")))?;
    let url = file::openable_url(&rendered).map_err(invalid_params)?;
    let handle = run_service::start(inner, spec)?;
    let run = handle.run().clone();
    let step = handle.step("open page");
    step.log(&url);
    step.finish(StepStatus::Succeeded);
    handle.finish(Ok(()));
    Ok(ActionRunOut { run, url: Some(url) })
}

fn start_launch(
    inner: &Arc<Inner>,
    spec: RunSpec,
    launch: &LaunchSession,
    subject: &Subject,
    inputs: &std::collections::BTreeMap<String, String>,
    run_on: Option<String>,
) -> Result<runs::Run, RpcError> {
    let root = template_context(subject, inputs);
    let (title, source_item) = match subject {
        Subject::Item(facts) => (facts.title.as_str(), Some(facts.qualified_id.as_str())),
        Subject::Session(session) => (session.name.as_str(), None),
    };
    let mut params = Map::new();
    params.insert("name".into(), json!(session_name(title, &spec.title)));
    if let Some(machine) = run_on {
        params.insert("machine".into(), json!(machine));
    }
    for (field, text) in [("remote", &launch.remote), ("workspace", &launch.workspace), ("prompt", &launch.prompt)] {
        if let Some(text) = text {
            let rendered = template::render(text, &root).map_err(|error| invalid_params(format!("the action's {field} template: {error}")))?;
            params.insert(field.into(), json!(rendered));
        }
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
pub(crate) fn session_name(title: &str, label: &str) -> String {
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
