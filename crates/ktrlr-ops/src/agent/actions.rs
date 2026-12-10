//! Actions: the commands and session launches of `actions.yml` in a machine's config home, run on an inbox item or a session. Each machine
//! reads its own file: the app lists item actions from the machine where the person clicks, and session actions from the session's machine. Every run is a run of kind `action` (`run.*` shows it).

use crate::invalid;
use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::tasks::parse_props;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "actions";

/// What an action can be started from: an inbox item, a session's row menu, or the session status bar (which acts on its session).
pub const TARGETS: &[&str] = &["item", "session", "statusbar"];

fn check_machine(machine: &Option<String>, name: &str) -> Result<(), RpcError> {
    match machine {
        Some(machine) if machine.trim().is_empty() => Err(invalid(format!("{name} is empty"))),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ActionListIn {
    /// The machine whose `actions.yml` to read. Default: `local`, the daemon's own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only actions with this target: `item`, `session` or `statusbar`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub target: Option<String>,
    /// Only actions that apply to items of this kind (`pr`, `issue`, ...), compared without case. An action with no `applies_to` applies to every kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub kind: Option<String>,
}

impl Validate for ActionListIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine, "machine")?;
        if let Some(target) = self.target.as_deref().filter(|target| !TARGETS.contains(target)) {
            return Err(invalid(format!("target {target:?} is one of {}", TARGETS.join(", "))));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionInputRow {
    pub name: String,
    pub label: String,
    /// `text`, `select` or `multiline`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The choices of a `select`; empty for the others.
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub required: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionRow {
    pub id: String,
    pub label: String,
    /// `shell` or `launch-session`.
    #[serde(rename = "type")]
    pub kind: String,
    /// `item`, `session` or `statusbar`.
    pub targets: Vec<String>,
    /// The item kinds it applies to, lowercase. Empty: every item.
    pub applies_to: Vec<String>,
    /// As the file has it: a name from the app's `icons/ui` set, or a path to an `.svg` file on the action's machine. Null: the type's icon.
    pub icon: Option<String>,
    /// For an `icon` that is a path: the file as a `data:image/svg+xml;base64,...` URL, which `svg()` draws. The action's daemon reads it,
    /// so the app needs no access to that machine's disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    /// Whether its status bar button shows the label; false draws the icon alone with the label as its tooltip.
    pub statusbar_label: bool,
    pub inputs: Vec<ActionInputRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActionListOut {
    pub machine: String,
    pub actions: Vec<ActionRow>,
    /// Why the newest edit of `actions.yml` was refused; the last good version stays in force. Null when the file is fine or missing.
    pub error: Option<String>,
}

pub struct ActionList;

impl Op for ActionList {
    const SPEC: Spec = Spec {
        name: "action.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the actions of a machine's actions.yml, filtered by target and item kind",
        guidance: "Each machine reads its own `actions.yml` from its config home and reloads it when it changes. A file the daemon refuses keeps its last good version and shows its error here. \
                   A missing file has no actions and no error. Filter with target (item, session or statusbar) and kind (an item's kind, such as pr).",
    };
    type In = ActionListIn;
    type Out = ActionListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ActionRunIn {
    /// The action's id, as action.list shows it.
    #[arg(index = 1)]
    pub action: String,
    /// The machine that runs the action, with its `actions.yml`: where the person clicks. Default: `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The inbox item to act on, as `<machine>/<id>`. It may be on another machine than the one that runs the action: the item is read from its own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub item: Option<String>,
    /// The session to act on, as `<machine>/<id>`, for a `session` or `statusbar` action. The action runs on the session's machine with that machine's
    /// `actions.yml`, so `machine` may be left out. Give item or session, not both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// The values of the action's inputs, by name, as a JSON object of strings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub inputs: Option<Map<String, Value>>,
    /// For a launch-session action: the machine that starts the session. Default: `local`. A session made from an item is started on the machine that holds the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub run_on: Option<String>,
}

impl Validate for ActionRunIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine, "machine")?;
        check_machine(&self.run_on, "run_on")?;
        if self.action.trim().is_empty() {
            return Err(invalid("give the action's id"));
        }
        if self.item.as_deref().is_some_and(|item| item.trim().is_empty()) {
            return Err(invalid("item is empty"));
        }
        if self.session.as_deref().is_some_and(|session| session.trim().is_empty()) {
            return Err(invalid("session is empty"));
        }
        if self.item.is_some() && self.session.is_some() {
            return Err(invalid("give item or session, not both"));
        }
        Ok(())
    }
}

/// The run an action started, and for an `open` action the page to open.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActionRunOut {
    pub run: runs::Run,
    /// An `open` action's page, rendered and checked (http, https or mailto). The caller opens it where the person is: the app on
    /// its own computer. Absent for the other types.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

pub struct ActionRun;

impl Op for ActionRun {
    const SPEC: Spec = Spec {
        name: "action.run",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Run an action of actions.yml on an inbox item or a session, as a run",
        guidance: "Starts a run of kind `action` titled with the action's label and answers it at once: follow it with `run.logs`. \
                   A shell action runs `sh -c <shell>` on the machine that takes the call, in its own process group, with the item and the inputs in environment variables and never in the command text: \
                   KTRLR_ITEM (the item's message as JSON), KTRLR_ITEM_ID_QUALIFIED, KTRLR_ITEM_<FIELD> for each top-level string, number or boolean of the message (KTRLR_ITEM_URL, KTRLR_ITEM_NUM), and KTRLR_INPUT_<NAME> for each input. \
                   A shell action with args instead runs its program with no shell, each argument after the program a template rendered on its own and passed as one argument. \
                   With session (a `session` or `statusbar` action) it runs on the session's machine with that machine's actions.yml, in the session's folder unless the action sets cwd, \
                   with KTRLR_SESSION_ID, _NAME, _PATH, _BRANCH, _REPO, _WEB_URL (the branch's pull request, else the repository's page) and _MACHINE instead of the item's variables. \
                   The run fails when the command exits with a code that is not 0, and when it does not finish within its timeout, which stops the whole process group. \
                   A launch-session action renders its remote, workspace and prompt as minijinja templates over item (or session), inputs and machine (`{{ item.url }}`, `{{ session.pr.url or session.repo.web_url }}`), starts a session with session.create on run_on, and keeps the item's id on the session as `source_item`. \
                   An open action renders its url the same way, refuses one that is not http, https or mailto, and answers it as `url` with a run that has already ended: the caller opens it. \
                   The call is refused with invalid_params, and starts nothing, when the action does not exist for the target (item, or session and statusbar), does not apply to the item's kind, lacks a required input, gets a select value outside its options or gets an input it does not declare, \
                   and when a template prints a value that is not there.",
    };
    type In = ActionRunIn;
    type Out = ActionRunOut;
}
