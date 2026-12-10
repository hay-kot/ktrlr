//! `actions.yml`: the commands and session launches a person runs on an inbox item, on a session (its row menu) or from the status bar.
//! This module only reads and checks the file, and builds the environment of a shell action. The daemon runs them.
//!
//! ```yaml
//! version: 1
//! actions:
//!   - id: merge
//!     label: Merge
//!     type: shell
//!     applies_to: [pr]
//!     command: gh pr merge "$KTRLR_ITEM_URL" --squash
//!   - id: work-on
//!     label: Work on it
//!     type: launch-session
//!     remote: "git@github.com:{{item.repo}}.git"
//!     prompt: "Look at {{item.url}}. {{inputs.notes}}"
//!     inputs:
//!       - {name: notes, label: Notes, type: multiline}
//! ```
//!
//! A shell command is never templated: values reach it as environment variables, so a title like `$(rm -rf ~)` stays data.
//! `args` runs a program with no shell instead, each argument a template rendered on its own, so a value is always exactly one
//! argument: `args: [gh, pr, merge, "{{ item.url }}", --squash]`.
//! A launch-session `remote`, `workspace` and `prompt` are text templates (`template.rs`), like the text fields of workflow nodes.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::context::SessionContext;
use crate::workflow::parse_timeout;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const MAX_ENV: usize = 32;
/// The environment variables a shell action gets for its item and inputs.
pub const ITEM_ENV: &str = "KTRLR_ITEM";
pub const ITEM_ID_ENV: &str = "KTRLR_ITEM_ID_QUALIFIED";
pub const ITEM_FIELD_ENV_PREFIX: &str = "KTRLR_ITEM_";
pub const INPUT_ENV_PREFIX: &str = "KTRLR_INPUT_";
/// The variables a shell action gets for its session: `KTRLR_SESSION_ID`, `_NAME`, `_PATH`, `_BRANCH`, `_REPO`, `_WEB_URL`, `_MACHINE`.
pub const SESSION_ENV_PREFIX: &str = "KTRLR_SESSION_";
/// One environment string is limited to 128 KiB on Linux (`MAX_ARG_STRLEN`), and a process that does not start is worse than a missing variable.
pub const MAX_VALUE_BYTES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Target {
    Item,
    Session,
    Statusbar,
}

impl Target {
    pub fn as_str(self) -> &'static str {
        match self {
            Target::Item => "item",
            Target::Session => "session",
            Target::Statusbar => "statusbar",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum InputType {
    Text,
    Select,
    Multiline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Input {
    pub name: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: InputType,
    /// The choices of a `select`. Empty for the other types.
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub required: bool,
    pub default: Option<String>,
}

/// What a shell action runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// Run by `sh -c` (`cmd /C` on Windows). Never templated.
    Command(String),
    /// A program and its arguments, run with no shell. The program is literal; each argument after it is a template.
    Args(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub program: Program,
    /// Absolute or `~/...`, on the machine that runs the action.
    pub cwd: Option<String>,
    pub timeout: Duration,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSession {
    /// A template for the git remote to clone. Exactly one of `remote` and `workspace` is set.
    pub remote: Option<String>,
    pub workspace: Option<String>,
    /// A template.
    pub prompt: Option<String>,
    pub agent: Option<String>,
    pub tags: Vec<String>,
}

/// Opens a page on the person's computer: the daemon renders `url` and answers it, and the app opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    /// A template, such as `{{ session.pr.url or session.repo.web_url }}`.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Shell(Shell),
    LaunchSession(LaunchSession),
    Open(Open),
}

impl Kind {
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Shell(_) => "shell",
            Kind::LaunchSession(_) => "launch-session",
            Kind::Open(_) => "open",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub targets: Vec<Target>,
    /// Item kinds the action applies to, lowercase. Empty: every item.
    pub applies_to: Vec<String>,
    pub icon: Option<String>,
    /// Whether its status bar button shows the label next to the icon; without it, the label is the tooltip.
    pub statusbar_label: bool,
    pub inputs: Vec<Input>,
}

impl Action {
    pub fn has_target(&self, target: Target) -> bool {
        self.targets.contains(&target)
    }

    /// Whether the action applies to an item of `kind`, compared without case.
    pub fn applies_to_kind(&self, kind: &str) -> bool {
        self.applies_to.is_empty() || self.applies_to.iter().any(|k| k.eq_ignore_ascii_case(kind))
    }

    /// Checks `given` against the declared inputs and returns every input's value by name: a missing optional input is empty and
    /// a missing one with a default takes it.
    pub fn resolve_inputs(&self, given: &Map<String, Value>) -> Result<BTreeMap<String, String>, String> {
        if let Some(unknown) = given.keys().find(|name| !self.inputs.iter().any(|input| &input.name == *name)) {
            let known: Vec<&str> = self.inputs.iter().map(|input| input.name.as_str()).collect();
            return Err(if known.is_empty() {
                format!("action {:?} takes no inputs, and {unknown:?} was given", self.id)
            } else {
                format!("no input {unknown:?} in action {:?}: its inputs are {}", self.id, known.join(", "))
            });
        }
        let mut values = BTreeMap::new();
        for input in &self.inputs {
            let value = match given.get(&input.name) {
                None | Some(Value::Null) => input.default.clone().unwrap_or_default(),
                Some(Value::String(text)) => text.clone(),
                Some(_) => return Err(format!("input {:?} is text", input.name)),
            };
            if input.required && value.trim().is_empty() {
                return Err(format!("input {:?} is required", input.name));
            }
            if input.kind == InputType::Select && !value.is_empty() && !input.options.contains(&value) {
                return Err(format!("input {:?} is one of {}, not {value:?}", input.name, input.options.join(", ")));
            }
            values.insert(input.name.clone(), value);
        }
        Ok(values)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Actions {
    pub actions: Vec<Action>,
}

impl Actions {
    pub fn get(&self, id: &str) -> Option<&Action> {
        self.actions.iter().find(|action| action.id == id)
    }
}

/// An actions.yml file.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFile {
    /// The file version. Must be 1 when given.
    #[schemars(extend("const" = 1))]
    pub(crate) version: Option<u32>,
    /// The actions, each with a unique id.
    #[serde(default)]
    pub(crate) actions: Vec<RawAction>,
    /// Refused with a message: launchers live in settings.json under "launchers".
    #[schemars(skip)]
    pub(crate) launchers: Option<Value>,
}

/// One action. A shell action takes command, cwd, timeout and env. A launch-session action takes remote or workspace (exactly one), prompt, agent and tags.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawAction {
    /// Unique in the file. Lowercase letters, digits and hyphens.
    #[schemars(extend("pattern" = "^[a-z0-9-]+$"))]
    pub(crate) id: String,
    /// The name people see. Not blank.
    pub(crate) label: String,
    /// `shell` runs a command. `launch-session` starts a code session. `open` opens a page.
    #[serde(rename = "type")]
    pub(crate) kind: RawType,
    /// Where the action shows: on an inbox `item` (default), on a `session` row, or in the `statusbar`. At least one.
    #[schemars(extend("minItems" = 1))]
    pub(crate) targets: Option<Vec<Target>>,
    /// Item kinds the action applies to, such as `pr`, compared without case. Empty or missing: every item.
    pub(crate) applies_to: Option<Vec<String>>,
    /// The icon its menu row and status bar button draw: a name from the app's `icons/ui` set, such as `globe` or `github`, or a path to an `.svg` file (absolute, `~/...`, or relative to this file's folder), drawn in one colour like the shipped icons. Missing: `play` for a launch-session action, `globe` for an open one, `terminal` for a shell one.
    pub(crate) icon: Option<String>,
    /// How its status bar button looks. Only for an action whose targets include `statusbar`.
    pub(crate) statusbar: Option<RawStatusbar>,
    /// Values the person fills in before the action runs. A shell action gets them as `KTRLR_INPUT_<NAME>`, and a launch-session action as `{{inputs.<name>}}` in remote and prompt.
    pub(crate) inputs: Option<Vec<RawInput>>,
    /// Shell only; give command or args. Run by the shell, never templated: the item and the inputs reach it as environment variables, so a title like `$(rm -rf ~)` stays data.
    pub(crate) command: Option<String>,
    /// Shell only; give command or args. A program and its arguments, run with no shell, such as `[gh, pr, merge, "{{ item.url }}", --squash]`. The program is literal; each argument after it is a template rendered on its own and passed as exactly one argument.
    #[schemars(extend("minItems" = 1))]
    pub(crate) args: Option<Vec<String>>,
    /// Shell only. The directory to run in, on the machine that runs the action: an absolute path, or one that starts with `~/`.
    pub(crate) cwd: Option<String>,
    /// Shell only. An integer and a unit, ms, s or m, more than 0 and at most 30m. Default 60s.
    #[schemars(extend("pattern" = "^[0-9]+(ms|s|m)$"))]
    pub(crate) timeout: Option<String>,
    /// Shell only. Added to the command's environment. Literal values, at most 32 entries.
    #[schemars(extend("maxProperties" = 32))]
    pub(crate) env: Option<BTreeMap<String, String>>,
    /// Launch-session only. A template for the git remote to clone, such as `git@github.com:{{item.repo}}.git`. Give remote or workspace, not both.
    pub(crate) remote: Option<String>,
    /// Launch-session only. The key of an agent workspace to start the session in. Give remote or workspace, not both.
    pub(crate) workspace: Option<String>,
    /// Launch-session only. The first prompt, a template such as `Look at {{item.url}}. {{inputs.notes}}`.
    pub(crate) prompt: Option<String>,
    /// Launch-session only. The agent command to run.
    pub(crate) agent: Option<String>,
    /// Launch-session only. Tags for the session.
    pub(crate) tags: Option<Vec<String>>,
    /// Open only, required. A template for the page to open on the person's computer, such as `{{ session.pr.url or session.repo.web_url }}`. It must render to an http, https or mailto address.
    pub(crate) url: Option<String>,
}

/// How a status bar action's button looks.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawStatusbar {
    /// `false` draws the button as its icon alone, with the label as its tooltip. Default true.
    pub(crate) label: Option<bool>,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum RawType {
    Shell,
    LaunchSession,
    Open,
}

/// One value the person fills in before the action runs.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawInput {
    /// Lowercase letters, digits and `_`. Unique in the action.
    #[schemars(extend("pattern" = "^[a-z0-9_]+$"))]
    pub(crate) name: String,
    /// The name people see. Not blank.
    pub(crate) label: String,
    /// `text` is one line, `multiline` is several, and `select` is a choice from `options`.
    #[serde(rename = "type")]
    pub(crate) kind: InputType,
    /// The choices of a `select`: required for it, at least one, none empty or repeated. Not allowed for the other types.
    pub(crate) options: Option<Vec<String>>,
    /// Hint text shown in an empty field.
    pub(crate) placeholder: Option<String>,
    /// Whether the value may be blank. Default false.
    #[serde(default)]
    pub(crate) required: bool,
    /// The value when none is given. For a `select`, one of its options.
    pub(crate) default: Option<String>,
}

/// Reads the text of `actions.yml`. An empty file holds no actions. The first problem is the error, with the action it is in.
pub fn parse(text: &str) -> Result<Actions, String> {
    if text.trim().is_empty() {
        return Ok(Actions::default());
    }
    let raw: RawFile = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    if raw.launchers.is_some() {
        return Err("launchers are not part of actions.yml: they live in settings.json under \"launchers\"".into());
    }
    if raw.version.is_some_and(|version| version != 1) {
        return Err(format!("version {} is not known: this file is version 1", raw.version.unwrap_or_default()));
    }
    let mut actions: Vec<Action> = Vec::new();
    for (index, action) in raw.actions.into_iter().enumerate() {
        let at = if action.id.is_empty() { format!("actions[{index}]") } else { format!("action {:?}", action.id) };
        let action = check_action(action).map_err(|e| format!("{at}: {e}"))?;
        if actions.iter().any(|known| known.id == action.id) {
            return Err(format!("actions[{index}]: two actions are named {:?}", action.id));
        }
        actions.push(action);
    }
    Ok(Actions { actions })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_input_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn given<T>(field: &str, value: &Option<T>, kind: &str) -> Result<(), String> {
    match value {
        Some(_) => Err(format!("{field} belongs to a different type of action, not {kind}")),
        None => Ok(()),
    }
}

fn check_action(raw: RawAction) -> Result<Action, String> {
    if !valid_id(&raw.id) {
        return Err(format!("id {:?} is lowercase letters, digits and '-'", raw.id));
    }
    if raw.label.trim().is_empty() {
        return Err("label is empty".into());
    }
    let mut targets = raw.targets.unwrap_or_else(|| vec![Target::Item]);
    if targets.is_empty() {
        return Err("targets is empty: leave it out for item".into());
    }
    targets.sort();
    targets.dedup();
    let applies_to: Vec<String> = raw.applies_to.unwrap_or_default().into_iter().map(|kind| kind.trim().to_lowercase()).collect();
    if applies_to.iter().any(String::is_empty) {
        return Err("applies_to holds an empty kind".into());
    }
    let icon = raw.icon.map(|i| i.trim().to_owned()).filter(|i| !i.is_empty());
    if let Some(icon) = &icon
        && !ktrlr_proto::icons::is_ui_icon(icon)
        && !ktrlr_proto::icons::is_icon_file(icon)
    {
        return Err(format!("icon {icon:?} is not an icon the app has: use one of {}, or a path to an .svg file", ktrlr_proto::icons::UI_ICONS.join(", ")));
    }
    if raw.statusbar.is_some() && !targets.contains(&Target::Statusbar) {
        return Err("statusbar is only for an action whose targets include statusbar".into());
    }
    let statusbar_label = raw.statusbar.and_then(|s| s.label).unwrap_or(true);
    let inputs = raw.inputs.unwrap_or_default().into_iter().map(check_input).collect::<Result<Vec<_>, _>>()?;
    let mut names = BTreeSet::new();
    if let Some(twice) = inputs.iter().find(|input| !names.insert(input.name.as_str())) {
        return Err(format!("two inputs are named {:?}", twice.name));
    }
    let kind = match raw.kind {
        RawType::Shell => {
            given("remote", &raw.remote, "shell")?;
            given("workspace", &raw.workspace, "shell")?;
            given("prompt", &raw.prompt, "shell")?;
            given("agent", &raw.agent, "shell")?;
            given("tags", &raw.tags, "shell")?;
            given("url", &raw.url, "shell")?;
            Kind::Shell(check_shell(raw.command, raw.args, raw.cwd, raw.timeout, raw.env)?)
        }
        RawType::LaunchSession => {
            given("command", &raw.command, "launch-session")?;
            given("args", &raw.args, "launch-session")?;
            given("cwd", &raw.cwd, "launch-session")?;
            given("timeout", &raw.timeout, "launch-session")?;
            given("env", &raw.env, "launch-session")?;
            given("url", &raw.url, "launch-session")?;
            let text = |value: Option<String>| value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
            let (remote, workspace) = (text(raw.remote), text(raw.workspace));
            if remote.is_some() == workspace.is_some() {
                return Err("give remote (a git remote to clone) or workspace, not both and not neither".into());
            }
            let prompt = raw.prompt.filter(|p| !p.trim().is_empty());
            for (field, template) in [("remote", &remote), ("workspace", &workspace), ("prompt", &prompt)] {
                if let Some(template) = template {
                    crate::template::check(template).map_err(|error| format!("{field} is not a valid template: {error}"))?;
                }
            }
            Kind::LaunchSession(LaunchSession { remote, workspace, prompt, agent: text(raw.agent), tags: raw.tags.unwrap_or_default() })
        }
        RawType::Open => {
            for (field, value) in
                [("command", &raw.command), ("cwd", &raw.cwd), ("timeout", &raw.timeout), ("remote", &raw.remote), ("workspace", &raw.workspace), ("prompt", &raw.prompt), ("agent", &raw.agent)]
            {
                given(field, value, "open")?;
            }
            given("env", &raw.env, "open")?;
            given("args", &raw.args, "open")?;
            given("tags", &raw.tags, "open")?;
            let url = raw.url.map(|url| url.trim().to_owned()).filter(|url| !url.is_empty()).ok_or("an open action needs url: the page to open, a template")?;
            crate::template::check(&url).map_err(|error| format!("url is not a valid template: {error}"))?;
            Kind::Open(Open { url })
        }
    };
    Ok(Action { id: raw.id, label: raw.label.trim().to_owned(), kind, targets, applies_to, icon, statusbar_label, inputs })
}

fn check_shell(command: Option<String>, args: Option<Vec<String>>, cwd: Option<String>, timeout: Option<String>, env: Option<BTreeMap<String, String>>) -> Result<Shell, String> {
    let program = match (command, args) {
        (Some(_), Some(_)) => return Err("give command (run by the shell) or args (a program and its arguments), not both".into()),
        (None, None) => return Err("a shell action needs command: the command to run, or args: a program and its arguments".into()),
        (Some(command), None) if command.trim().is_empty() => return Err("command is empty".into()),
        (Some(command), None) => Program::Command(command),
        (None, Some(args)) => Program::Args(check_args(args)?),
    };
    let timeout = match timeout {
        None => DEFAULT_TIMEOUT,
        Some(text) => parse_timeout(&text)?,
    };
    if timeout.is_zero() || timeout > MAX_TIMEOUT {
        return Err(format!("timeout is more than 0 and at most {}m", MAX_TIMEOUT.as_secs() / 60));
    }
    let cwd = cwd.map(|cwd| cwd.trim().to_owned()).filter(|cwd| !cwd.is_empty());
    if let Some(cwd) = &cwd
        && !(cwd.starts_with("~/") || std::path::Path::new(cwd).is_absolute())
    {
        return Err(format!("cwd {cwd:?} is an absolute path or starts with ~/"));
    }
    let env = env.unwrap_or_default();
    if env.len() > MAX_ENV {
        return Err(format!("env has at most {MAX_ENV} entries"));
    }
    if let Some(name) = env.keys().find(|name| name.is_empty() || name.contains('=') || name.contains('\0')) {
        return Err(format!("env name {name:?} is not a variable name"));
    }
    if env.values().any(|value| value.contains('\0')) {
        return Err("env holds a NUL character, which a process environment cannot carry".into());
    }
    Ok(Shell { program, cwd, timeout, env })
}

fn check_args(args: Vec<String>) -> Result<Vec<String>, String> {
    let Some(program) = args.first() else { return Err("args is empty: give the program first".into()) };
    if program.trim().is_empty() || program.trim() != program {
        return Err(format!("args starts with {program:?}: the program's name, with no spaces around it"));
    }
    // A value that picked the program could run anything; only the arguments take values.
    if program.contains("{{") || program.contains("{%") {
        return Err("the program, the first of args, is not a template: put values in the arguments after it".into());
    }
    if let Some(arg) = args.iter().find(|arg| arg.contains('\0')) {
        return Err(format!("args holds {arg:?}, with a NUL character, which a program argument cannot carry"));
    }
    for (index, arg) in args.iter().enumerate().skip(1) {
        crate::template::check(arg).map_err(|error| format!("args[{index}] is not a valid template: {error}"))?;
    }
    Ok(args)
}

/// Each argument after the program rendered over `context`, the program as it is. An error names the argument that failed.
pub fn render_args(args: &[String], context: &Value) -> Result<Vec<String>, String> {
    let mut rendered = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        if index == 0 {
            rendered.push(arg.clone());
            continue;
        }
        let value = crate::template::render(arg, context).map_err(|error| format!("args[{index}]: {error}"))?;
        if value.contains('\0') {
            return Err(format!("args[{index}] rendered a NUL character, which a program argument cannot carry"));
        }
        rendered.push(value);
    }
    Ok(rendered)
}

fn check_input(raw: RawInput) -> Result<Input, String> {
    let name = raw.name;
    if !valid_input_name(&name) {
        return Err(format!("input name {name:?} is lowercase letters, digits and '_'"));
    }
    if raw.label.trim().is_empty() {
        return Err(format!("input {name:?} has no label"));
    }
    let options = raw.options.unwrap_or_default();
    match raw.kind {
        InputType::Select => {
            if options.is_empty() {
                return Err(format!("input {name:?} is a select and needs options"));
            }
            if options.iter().any(|option| option.trim().is_empty()) {
                return Err(format!("input {name:?} has an empty option"));
            }
            let mut seen = BTreeSet::new();
            if let Some(twice) = options.iter().find(|option| !seen.insert(option.as_str())) {
                return Err(format!("input {name:?} lists option {twice:?} twice"));
            }
            if let Some(default) = raw.default.as_ref().filter(|default| !options.contains(default)) {
                return Err(format!("input {name:?} has default {default:?}, which is not one of its options"));
            }
        }
        InputType::Text | InputType::Multiline => {
            if !options.is_empty() {
                return Err(format!("input {name:?} has options, which only a select takes"));
            }
        }
    }
    Ok(Input { name, label: raw.label.trim().to_owned(), kind: raw.kind, options, placeholder: raw.placeholder, required: raw.required, default: raw.default })
}

/// `url` as `URL`, `html_url` as `HTML_URL`, `a.b` as `A_B`. None when nothing is left, so a field named `"-"` makes no variable.
fn env_suffix(name: &str) -> Option<String> {
    let suffix: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    (!suffix.trim_matches('_').is_empty()).then_some(suffix)
}

/// The variables an item gives a shell action: `KTRLR_ITEM` (the message as JSON), `KTRLR_ITEM_ID_QUALIFIED`, and `KTRLR_ITEM_<FIELD>`
/// for each top-level string, number or boolean of the message. The special names win over a field that maps to the same name.
pub fn item_env(message: &Value, qualified_id: &str) -> Vec<(String, String)> {
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in message.as_object().into_iter().flatten() {
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => continue,
        };
        let Some(suffix) = env_suffix(name) else { continue };
        fields.insert(format!("{ITEM_FIELD_ENV_PREFIX}{suffix}"), text);
    }
    fields.insert(ITEM_ENV.to_owned(), message.to_string());
    fields.insert(ITEM_ID_ENV.to_owned(), qualified_id.to_owned());
    fields.into_iter().filter(|(_, value)| fits(value)).collect()
}

/// A value a process environment can carry: no NUL, and short enough to start the process.
fn fits(value: &str) -> bool {
    value.len() <= MAX_VALUE_BYTES && !value.contains('\0')
}

/// `KTRLR_INPUT_<NAME>` for each input.
pub fn input_env(inputs: &BTreeMap<String, String>) -> Vec<(String, String)> {
    inputs.iter().filter(|(_, value)| fits(value)).map(|(name, value)| (format!("{INPUT_ENV_PREFIX}{}", name.to_ascii_uppercase()), value.clone())).collect()
}

/// `KTRLR_SESSION_<FIELD>` for each field, an empty field as an empty variable, so a script can test for it.
pub fn session_env(session: &SessionContext) -> Vec<(String, String)> {
    let repo = session.repo.as_ref().map_or("", |repo| repo.full_name.as_str());
    let fields =
        [("ID", session.id.as_str()), ("NAME", &session.name), ("PATH", &session.path), ("BRANCH", &session.branch), ("REPO", repo), ("WEB_URL", session.web_url()), ("MACHINE", &session.machine)];
    fields.into_iter().filter(|(_, value)| fits(value)).map(|(name, value)| (format!("{SESSION_ENV_PREFIX}{name}"), value.to_owned())).collect()
}

/// `url` trimmed, when an open action may open it: an http or https address with a host, or a mailto address. A rendered value
/// that names a file, an app or a script (`file:`, `ssh:`, `javascript:`) is refused, whoever wrote it.
pub fn openable_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("url rendered empty".into());
    }
    if let Some(page) = crate::notify::http_url(url) {
        return Ok(page);
    }
    match url.split_once(':') {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("mailto") && !rest.is_empty() && !url.contains(char::is_whitespace) => Ok(url.to_owned()),
        _ => Err(format!("url {url:?} is not an http, https or mailto address")),
    }
}

/// The web page of a git remote: `git@host:o/r.git`, `ssh://git@host/o/r.git` and `https://host/o/r.git` give `https://host/o/r`.
/// A local path or anything else gives `None`.
pub fn remote_web_url(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let (host, path) = if let Some(rest) = remote.strip_prefix("https://").or_else(|| remote.strip_prefix("http://")) {
        rest.split_once('/')?
    } else if let Some(rest) = remote.strip_prefix("ssh://") {
        let rest = rest.rsplit_once('@').map_or(rest, |(_, after)| after);
        let (host, path) = rest.split_once('/')?;
        (host.split(':').next()?, path)
    } else {
        let (user_host, path) = remote.split_once(':')?;
        if user_host.contains('/') {
            return None;
        }
        (user_host.rsplit_once('@').map_or(user_host, |(_, host)| host), path)
    };
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let path = path.trim_end_matches('/').trim_end_matches(".git").trim_matches('/');
    (!host.is_empty() && path.contains('/')).then(|| format!("https://{host}/{path}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_session_gives_every_variable_and_a_remote_gives_its_web_page() {
        let repo = crate::context::RepoContext::new("acme/api", "/code/origin");
        let session = SessionContext { id: "box/s-1".into(), name: "api".into(), path: "/code/api".into(), branch: "fix".into(), machine: "box".into(), repo, pr: None };
        let env = session_env(&session);
        assert_eq!(env.len(), 7, "{env:?}");
        assert!(env.contains(&("KTRLR_SESSION_ID".into(), "box/s-1".into())) && env.contains(&("KTRLR_SESSION_WEB_URL".into(), String::new())));
        assert!(env.contains(&("KTRLR_SESSION_REPO".into(), "acme/api".into())));
        for remote in ["git@github.com:acme/api.git", "ssh://git@github.com:22/acme/api.git", "https://github.com/acme/api.git", "https://user@github.com/acme/api/"] {
            assert_eq!(remote_web_url(remote).as_deref(), Some("https://github.com/acme/api"), "{remote}");
        }
        assert_eq!(remote_web_url("/code/api"), None);
        assert_eq!(remote_web_url("../api"), None);
    }

    const GOOD: &str = r#"
version: 1
actions:
  - id: merge
    label: Merge
    type: shell
    applies_to: [PR, issue]
    icon: git-merge
    command: gh pr merge "$KTRLR_ITEM_URL" --squash
    cwd: ~/code
    timeout: 5m
    env: {A: "1"}
    inputs:
      - {name: how, label: How, type: select, options: [squash, rebase], default: squash}
      - {name: notes, label: Notes, type: multiline, placeholder: why, required: true}
  - id: work-on
    label: Work on it
    type: launch-session
    targets: [item, session, item]
    remote: "git@github.com:{{item.repo}}.git"
    prompt: "Do {{inputs.notes}}"
    agent: claude
    tags: [from-inbox]
"#;

    #[test]
    fn a_good_file_reads_with_its_defaults() {
        let actions = parse(GOOD).unwrap();
        assert_eq!(actions.actions.len(), 2);
        let merge = actions.get("merge").unwrap();
        assert_eq!(merge.targets, vec![Target::Item]);
        assert_eq!(merge.applies_to, vec!["pr", "issue"]);
        let Kind::Shell(shell) = &merge.kind else { panic!("shell") };
        assert_eq!(shell.timeout, Duration::from_secs(300));
        assert_eq!(shell.cwd.as_deref(), Some("~/code"));
        assert_eq!(merge.inputs[0].default.as_deref(), Some("squash"));
        let work = actions.get("work-on").unwrap();
        assert_eq!(work.targets, vec![Target::Item, Target::Session], "sorted and deduplicated");
        assert!(matches!(&work.kind, Kind::LaunchSession(l) if l.remote.is_some() && l.tags == ["from-inbox"]));
        let plain = parse("actions:\n  - {id: a, label: A, type: shell, command: true}\n").unwrap();
        let Kind::Shell(shell) = &plain.actions[0].kind else { panic!("shell") };
        assert_eq!(shell.timeout, DEFAULT_TIMEOUT);
        assert_eq!(plain.actions[0].targets, vec![Target::Item]);
    }

    #[test]
    fn an_empty_file_and_a_file_without_actions_are_fine() {
        assert!(parse("").unwrap().actions.is_empty());
        assert!(parse("version: 1\n").unwrap().actions.is_empty());
    }

    fn refused(text: &str, needle: &str) {
        match parse(text) {
            Ok(_) => panic!("{text:?} should be refused"),
            Err(error) => assert!(error.contains(needle), "{error:?} should mention {needle:?} for {text:?}"),
        }
    }

    fn shell(extra: &str) -> String {
        format!("actions:\n  - {{id: a, label: A, type: shell, command: x{extra}}}\n")
    }

    #[test]
    fn bad_files_say_what_is_wrong() {
        refused("version: 2\n", "version");
        refused("launchers: []\n", "settings.json");
        refused("what: 1\n", "unknown field");
        refused("actions:\n  - {id: a, label: A, type: run, command: x}\n", "unknown variant");
        refused("actions:\n  - {id: a, label: A, type: shell, command: x, color: red}\n", "unknown field");
        refused("actions:\n  - {id: A, label: A, type: shell, command: x}\n", "lowercase");
        refused("actions:\n  - {id: a_b, label: A, type: shell, command: x}\n", "lowercase");
        refused("actions:\n  - {id: '', label: A, type: shell, command: x}\n", "lowercase");
        refused("actions:\n  - {id: a, label: ' ', type: shell, command: x}\n", "label");
        refused("actions:\n  - {id: a, label: A, type: shell, command: x}\n  - {id: a, label: B, type: shell, command: y}\n", "two actions");
        refused("actions:\n  - {id: a, label: A, type: shell}\n", "needs command");
        refused(&shell("").replace("command: x", "command: ' '"), "command is empty");
        refused(&shell(", targets: []"), "targets");
        refused(&shell(", targets: [menu]"), "unknown variant");
        refused(&shell(", applies_to: ['']"), "applies_to");
        refused(&shell(", timeout: 0s"), "timeout");
        refused(&shell(", timeout: 31m"), "timeout");
        refused(&shell(", timeout: soon"), "timeout");
        refused(&shell(", cwd: work"), "cwd");
        refused(&shell(", env: {A: [1]}"), "string");
        refused(&shell(", env: {'A=B': x}"), "variable name");
        refused(&shell(", remote: r"), "remote");
        refused(&shell(", prompt: p"), "prompt");
        refused("actions:\n  - {id: a, label: A, type: launch-session}\n", "remote");
        refused("actions:\n  - {id: a, label: A, type: launch-session, remote: r, workspace: w}\n", "not both");
        refused("actions:\n  - {id: a, label: A, type: launch-session, remote: r, command: x}\n", "command belongs to a different type");
        refused("actions:\n  - {id: a, label: A, type: launch-session, remote: r, timeout: 5s}\n", "timeout");
        refused("actions:\n  - {id: a, label: A, type: launch-session, remote: r, cwd: /x}\n", "cwd");
        refused("actions:\n  - {id: a, label: A, type: launch-session, remote: \"{{item.repo}\"}\n", "remote is not a valid template");
        refused("actions:\n  - {id: a, label: A, type: open}\n", "needs url");
        refused("actions:\n  - {id: a, label: A, type: open, url: \" \"}\n", "needs url");
        refused("actions:\n  - {id: a, label: A, type: open, url: \"{{ x\"}\n", "url is not a valid template");
        refused("actions:\n  - {id: a, label: A, type: open, url: u, command: x}\n", "command belongs to a different type of action, not open");
        refused("actions:\n  - {id: a, label: A, type: open, url: u, remote: r}\n", "remote belongs");
        refused(&shell(", url: u"), "url belongs");
        refused(&shell(", args: [x]"), "not both");
        refused("actions:\n  - {id: a, label: A, type: shell, args: []}\n", "args is empty");
        refused("actions:\n  - {id: a, label: A, type: shell, args: [\" gh\"]}\n", "program's name");
        refused("actions:\n  - {id: a, label: A, type: shell, args: [\"{{ item.cmd }}\", x]}\n", "is not a template");
        refused("actions:\n  - {id: a, label: A, type: shell, args: [gh, \"{{ x\"]}\n", "args[1] is not a valid template");
        refused("actions:\n  - {id: a, label: A, type: launch-session, remote: r, args: [x]}\n", "args belongs");
        refused("actions:\n  - {id: a, label: A, type: launch-session, workspace: w, prompt: \"{% if x %}\"}\n", "prompt is not a valid template");
    }

    #[test]
    fn args_run_a_literal_program_and_render_each_argument_on_its_own() {
        let file = parse("actions:\n  - {id: m, label: M, type: shell, args: [gh, pr, merge, \"{{ item.url }}\", \"--{{ inputs.method or 'squash' }}\"]}\n").unwrap();
        let Kind::Shell(shell) = &file.actions[0].kind else { panic!("shell") };
        let Program::Args(args) = &shell.program else { panic!("args") };
        let context = serde_json::json!({"item": {"url": "https://x/1; rm -rf ~"}, "inputs": {"method": ""}});
        assert_eq!(render_args(args, &context).unwrap(), ["gh", "pr", "merge", "https://x/1; rm -rf ~", "--squash"]);
        let error = render_args(&["echo".into(), "{{ item.ulr }}".into()], &context).unwrap_err();
        assert!(error.starts_with("args[1]:") && error.contains("item.ulr"), "{error}");
    }

    #[test]
    fn an_open_action_keeps_its_url_template_and_opens_only_web_and_mail_addresses() {
        let file = parse("actions:\n  - {id: web, label: Web, type: open, targets: [statusbar], url: \" {{ session.pr.url or session.repo.web_url }} \"}\n").unwrap();
        assert_eq!(file.actions[0].kind, Kind::Open(Open { url: "{{ session.pr.url or session.repo.web_url }}".into() }));
        assert_eq!(file.actions[0].kind.name(), "open");
        assert_eq!(openable_url(" https://github.com/acme/api ").as_deref(), Ok("https://github.com/acme/api"));
        assert_eq!(openable_url("mailto:a@example.com").as_deref(), Ok("mailto:a@example.com"));
        assert_eq!(openable_url(" ").unwrap_err(), "url rendered empty");
        for refused in ["file:///etc/passwd", "javascript:alert(1)", "ssh://box", "ktrlr://x", "github.com/acme", "https://a b", "mailto:"] {
            assert!(openable_url(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn an_icon_is_one_the_app_has_and_a_statusbar_button_can_drop_its_label() {
        refused(&shell(", icon: world"), "icon \"world\" is not an icon the app has: use one of archive,");
        refused(&shell(", icon: world"), "github, globe");
        refused(&shell(", icon: world"), "or a path to an .svg file");
        assert_eq!(parse(&shell(", icon: github")).unwrap().actions[0].icon.as_deref(), Some("github"));
        assert_eq!(parse(&shell(", icon: ./icons/repo.SVG")).unwrap().actions[0].icon.as_deref(), Some("./icons/repo.SVG"), "the daemon reads the file");
        let globe = parse(&shell(", icon: ' globe ', targets: [statusbar], statusbar: {label: false}")).unwrap();
        assert_eq!(globe.actions[0].icon.as_deref(), Some("globe"));
        assert!(!globe.actions[0].statusbar_label);
        assert!(parse(&shell(", targets: [statusbar], statusbar: {}")).unwrap().actions[0].statusbar_label, "the label shows by default");
        assert!(parse(&shell("")).unwrap().actions[0].statusbar_label);
        refused(&shell(", statusbar: {label: false}"), "statusbar is only for an action whose targets include statusbar");
        refused(&shell(", targets: [statusbar], statusbar: {label: no-thanks}"), "invalid type");
        refused(&shell(", targets: [statusbar], statusbar: {icon: x}"), "unknown field");
    }

    #[test]
    fn too_many_env_entries_are_refused() {
        let env: Vec<String> = (0..=MAX_ENV).map(|i| format!("V{i}: x")).collect();
        refused(&shell(&format!(", env: {{{}}}", env.join(", "))), "env has at most");
    }

    #[test]
    fn bad_inputs_say_what_is_wrong() {
        let with = |input: &str| shell(&format!(", inputs: [{input}]"));
        refused(&with("{name: Notes, label: N, type: text}"), "lowercase");
        refused(&with("{name: a-b, label: N, type: text}"), "lowercase");
        refused(&with("{name: n, label: ' ', type: text}"), "label");
        refused(&with("{name: n, label: N, type: radio}"), "unknown variant");
        refused(&with("{name: n, label: N, type: text, size: 3}"), "unknown field");
        refused(&with("{name: n, label: N, type: select}"), "options");
        refused(&with("{name: n, label: N, type: select, options: []}"), "options");
        refused(&with("{name: n, label: N, type: select, options: [a, a]}"), "twice");
        refused(&with("{name: n, label: N, type: select, options: [a], default: b}"), "default");
        refused(&with("{name: n, label: N, type: text, options: [a]}"), "only a select");
        refused(&with("{name: n, label: N, type: text}, {name: n, label: M, type: multiline}"), "two inputs");
    }

    fn merge() -> Action {
        parse(GOOD).unwrap().get("merge").unwrap().clone()
    }

    fn given(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn inputs_are_checked_against_the_declaration() {
        let action = merge();
        let ok = action.resolve_inputs(&given(json!({"notes": "go"}))).unwrap();
        assert_eq!(ok["how"], "squash", "the default fills a missing input");
        assert_eq!(ok["notes"], "go");
        assert_eq!(action.resolve_inputs(&given(json!({"notes": "go", "how": "rebase"}))).unwrap()["how"], "rebase");
        for (bad, needle) in [
            (json!({}), "required"),
            (json!({"notes": "  "}), "required"),
            (json!({"notes": "x", "how": "merge"}), "one of"),
            (json!({"notes": "x", "extra": "y"}), "no input"),
            (json!({"notes": 3}), "text"),
        ] {
            let error = action.resolve_inputs(&given(bad.clone())).unwrap_err();
            assert!(error.contains(needle), "{bad}: {error}");
        }
        let none = parse(&shell("")).unwrap().actions.remove(0);
        assert!(none.resolve_inputs(&given(json!({"x": "y"}))).unwrap_err().contains("takes no inputs"));
    }

    #[test]
    fn kinds_match_without_case_and_no_list_matches_all() {
        let action = merge();
        assert!(action.applies_to_kind("pr") && action.applies_to_kind("Issue") && !action.applies_to_kind("build"));
        assert!(parse(&shell("")).unwrap().actions[0].applies_to_kind("anything"));
    }

    #[test]
    fn an_item_becomes_variables_and_its_text_is_data() {
        let message = json!({"title": "fix $(touch pwned)", "num": 7, "draft": false, "html_url": "https://x/1", "labels": ["a"], "owner": {"login": "o"}, "-": "dash", "kind": "pr"});
        let env: BTreeMap<String, String> = item_env(&message, "box/i-1a2b3c4d").into_iter().collect();
        assert_eq!(env["KTRLR_ITEM_TITLE"], "fix $(touch pwned)");
        assert_eq!(env["KTRLR_ITEM_NUM"], "7");
        assert_eq!(env["KTRLR_ITEM_DRAFT"], "false");
        assert_eq!(env["KTRLR_ITEM_HTML_URL"], "https://x/1");
        assert_eq!(env["KTRLR_ITEM_ID_QUALIFIED"], "box/i-1a2b3c4d");
        assert_eq!(serde_json::from_str::<Value>(&env["KTRLR_ITEM"]).unwrap(), message);
        assert!(!env.contains_key("KTRLR_ITEM_LABELS") && !env.contains_key("KTRLR_ITEM_OWNER"), "only scalars");
        assert!(env.keys().all(|name| name.starts_with("KTRLR_ITEM")) && !env.contains_key("KTRLR_ITEM_"), "a field with no usable name makes none");
    }

    #[test]
    fn a_field_cannot_replace_the_whole_message_or_the_qualified_id() {
        let env: BTreeMap<String, String> = item_env(&json!({"id": "x", "id_qualified": "y"}), "local/i-1").into_iter().collect();
        assert_eq!(env["KTRLR_ITEM_ID_QUALIFIED"], "local/i-1");
        assert_eq!(env["KTRLR_ITEM_ID"], "x");
        let env: BTreeMap<String, String> = item_env(&json!({"": "x"}), "local/i-1").into_iter().collect();
        assert!(!env.contains_key("KTRLR_ITEM_"));
    }

    #[test]
    fn a_value_too_long_for_an_environment_is_left_out_and_the_rest_stays() {
        let message = json!({"title": "t", "body": "x".repeat(MAX_VALUE_BYTES + 1)});
        let env: BTreeMap<String, String> = item_env(&message, "local/i-1").into_iter().collect();
        assert_eq!(env["KTRLR_ITEM_TITLE"], "t");
        assert!(!env.contains_key("KTRLR_ITEM_BODY") && !env.contains_key("KTRLR_ITEM"));
    }

    #[test]
    fn inputs_become_uppercase_variables() {
        let values = BTreeMap::from([("notes".to_owned(), "a b".to_owned()), ("how_to".to_owned(), "x".to_owned())]);
        let env: BTreeMap<String, String> = input_env(&values).into_iter().collect();
        assert_eq!(env["KTRLR_INPUT_NOTES"], "a b");
        assert_eq!(env["KTRLR_INPUT_HOW_TO"], "x");
    }
}
