//! The new-session dialog (`session.new`): a repository, a name, an agent and
//! a first prompt, sent to the ktrl daemon as `session.create`. Its Chats
//! segment starts a chat instead: a workspace, a name and a prompt. The window
//! owns the entity and closes it on `NewSessionEvent`.

use crate::daemon::LOCAL_MACHINE;
use crate::ui::tokens;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

use crate::sessions::{CHATS_LABEL, WORKSPACE_LABEL};
use crate::settings::{color as c, z};
use crate::ui::form::{error_band, form_field, text_area_field, text_field};
use crate::ui::{self, Button, ButtonKind, Dialog, Icon, Select, SelectEvent, SelectItem};

/// The machine every repository without another `machine` is on.
const NAME_MAX: usize = 60;
const PASTED: &str = "use:";

pub enum NewSessionEvent {
    Close,
    /// The daemon made the session; its id, for showing its space.
    Created(Option<String>),
}

/// A daemon error: its message, and what to do about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub message: String,
    pub hint: String,
    /// Set when the machine did not answer and the create may have applied: the key a retry repeats.
    pub op_id: Option<String>,
}

impl From<ktrlr_proto::RpcError> for Failure {
    fn from(e: ktrlr_proto::RpcError) -> Self {
        Failure {
            op_id: e.retry_op_id().map(str::to_owned),
            message: e.message,
            hint: e.data.hint,
        }
    }
}

/// A repository a session can start in, as `repo.list` reports it, or a remote
/// the person pasted.
#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub machine: String,
    pub name: String,
    pub remote: String,
    pub path: Option<String>,
    pub pasted: bool,
}

impl Repo {
    /// `None` for a repo that does not name its machine: guessing `local` would offer another machine's path here.
    pub fn from_json(v: &Value) -> Option<Repo> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        Some(Repo {
            machine: v["machine"].as_str().filter(|m| !m.is_empty())?.to_owned(),
            name: text("name"),
            remote: text("remote"),
            path: v["path"]
                .as_str()
                .filter(|p| !p.is_empty())
                .map(str::to_owned),
            pasted: false,
        })
    }

    pub fn pasted(text: &str) -> Repo {
        Repo {
            machine: LOCAL_MACHINE.into(),
            name: text.into(),
            remote: text.into(),
            path: None,
            pasted: true,
        }
    }

    fn key(&self) -> String {
        if self.pasted {
            format!("{PASTED}{}", self.remote)
        } else {
            format!(
                "{}\u{1f}{}\u{1f}{}",
                self.machine,
                self.remote,
                self.path.as_deref().unwrap_or_default()
            )
        }
    }

    /// owner/repo for a remote that has one, else the name `repo.list` gives.
    pub fn label(&self) -> String {
        owner_repo(&self.remote).unwrap_or_else(|| {
            if self.name.is_empty() {
                self.remote.clone()
            } else {
                self.name.clone()
            }
        })
    }

    fn base_name(&self) -> String {
        let name = if self.name.is_empty() {
            self.path.as_deref().unwrap_or(&self.remote)
        } else {
            &self.name
        };
        name.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches(".git")
            .to_owned()
    }
}

fn owner_repo(remote: &str) -> Option<String> {
    let hosted = remote.contains("://") && !remote.starts_with("file:")
        || remote
            .split_once('@')
            .is_some_and(|(_, rest)| rest.contains(':'));
    if !hosted {
        return None;
    }
    let trimmed = remote.trim_end_matches('/').trim_end_matches(".git");
    let parts: Vec<&str> = trimmed.rsplit(['/', ':']).take(2).collect();
    (parts.len() == 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && !p.contains('@') && !p.contains('.')))
    .then(|| format!("{}/{}", parts[1], parts[0]))
}

/// An agent workspace a chat can start in, as `workspace.list` reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceChoice {
    /// `<machine>/workspace/<key>`: what `session.create` takes.
    pub id: String,
    pub machine: String,
    pub name: String,
    pub path: String,
    /// Why the workspace cannot start a chat now (a broken manifest).
    pub problems: Vec<String>,
}

impl WorkspaceChoice {
    /// `None` for a row that does not name its machine: guessing `local` would offer another machine's folder here.
    pub fn from_json(v: &Value) -> Option<WorkspaceChoice> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        Some(WorkspaceChoice {
            id: v["id"].as_str().filter(|i| !i.is_empty())?.to_owned(),
            machine: v["machine"].as_str().filter(|m| !m.is_empty())?.to_owned(),
            name: text("name"),
            path: text("path"),
            problems: v["problems"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        })
    }

    fn item(&self) -> SelectItem {
        let item = SelectItem::new(self.id.clone(), self.name.clone())
            .icon(Icon::Chat)
            .detail(self.path.clone());
        if self.problems.is_empty() {
            item
        } else {
            item.disabled(self.problems.join("; "))
        }
    }
}

/// Which kind of session the dialog makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Code,
    Chat,
}

impl Mode {
    fn name_placeholder(self) -> &'static str {
        match self {
            Mode::Code => "Name the session",
            Mode::Chat => "Name the chat",
        }
    }

    fn prompt_placeholder(self) -> &'static str {
        match self {
            Mode::Code => "Describe the task for the agent...",
            Mode::Chat => "What do you want to ask?",
        }
    }
}

/// An active or stopped session, for the duplicate-name check.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRef {
    pub machine: String,
    pub slug: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub name: String,
    /// The program's `run` joined by spaces: what `session.create` takes.
    pub command: String,
    /// The program's mark from the programs table (`path`, `tint`), when it has one.
    pub icon: Option<(String, bool)>,
}

/// Where the dialog's data comes from and where it goes. Every call blocks, so
/// the dialog runs them on the background executor. Tests supply their own.
pub trait Backend: Send + Sync + 'static {
    /// The machines linked to this one, as `machine.list` has them (`name`, `link`, `error`). `local` is not in it.
    fn machines(&self) -> Vec<Value>;
    /// The repositories on `machine` only: a path means nothing on another machine.
    fn repos(&self, machine: &str) -> Result<Vec<Repo>, Failure>;
    fn sessions(&self) -> Result<Vec<SessionRef>, Failure>;
    /// The agents installed on `machine`, the one most picked first.
    fn agents(&self, machine: &str) -> Result<Vec<Agent>, String>;
    /// The agent workspaces on `machine` only: a folder on another machine is no place to chat here.
    fn workspaces(&self, machine: &str) -> Result<Vec<WorkspaceChoice>, Failure>;
    /// `session.create`; the session it made.
    fn create(&self, input: Value) -> Result<Value, Failure>;
    /// `pin.add` for the session with this app id (`s-1`, `box/s-1`): a create has no field for it.
    fn pin(&self, session: &str) -> Result<(), Failure>;
}

pub struct DaemonBackend;

impl Backend for DaemonBackend {
    fn machines(&self) -> Vec<Value> {
        crate::daemon::with_machines(|m| m.list())
    }

    fn repos(&self, machine: &str) -> Result<Vec<Repo>, Failure> {
        let reply = crate::daemon::call("repo.list", json!({ "machine": machine }))?;
        // Rows of another machine are dropped even if the daemon sent them: their paths are not this machine's.
        let repos: Vec<Repo> = reply["repos"]
            .as_array()
            .map(|repos| {
                repos
                    .iter()
                    .filter_map(Repo::from_json)
                    .filter(|r| r.machine == machine)
                    .collect()
            })
            .unwrap_or_default();
        let error = reply["machines"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["name"] == machine)
            .and_then(|m| m["error"].as_str())
            .filter(|e| !e.is_empty());
        match error {
            Some(error) if repos.is_empty() => Err(Failure {
                message: error.to_owned(),
                hint: String::new(),
                op_id: None,
            }),
            _ => Ok(repos),
        }
    }

    fn sessions(&self) -> Result<Vec<SessionRef>, Failure> {
        let reply = crate::daemon::call("session.list", json!({}))?;
        Ok(reply["sessions"]
            .as_array()
            .map(|sessions| {
                sessions
                    .iter()
                    .filter_map(|s| {
                        Some(SessionRef {
                            machine: s["machine"].as_str().filter(|m| !m.is_empty())?.to_owned(),
                            slug: s["slug"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| slugify(s["name"].as_str().unwrap_or_default())),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn agents(&self, machine: &str) -> Result<Vec<Agent>, String> {
        let on = (machine != LOCAL_MACHINE).then(|| machine.to_owned());
        let known = crate::mods::known_agents(on, crate::programs::startable())?;
        Ok(known
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["installed"] == true)
            .map(|a| Agent {
                name: a["name"]
                    .as_str()
                    .or(a["key"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                command: a["run"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                icon: a["icon"]
                    .as_str()
                    .filter(|i| !i.is_empty())
                    .map(|i| (i.to_owned(), a["tint"].as_bool().unwrap_or(true))),
            })
            .collect())
    }

    fn workspaces(&self, machine: &str) -> Result<Vec<WorkspaceChoice>, Failure> {
        let reply = crate::daemon::call("workspace.list", json!({ "machine": machine }))?;
        let rows: Vec<WorkspaceChoice> = reply["workspaces"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(WorkspaceChoice::from_json)
                    .filter(|w| w.machine == machine)
                    .collect()
            })
            .unwrap_or_default();
        let error = reply["machines"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["name"] == machine)
            .and_then(|m| m["error"].as_str())
            .filter(|e| !e.is_empty());
        match error {
            Some(error) if rows.is_empty() => Err(Failure {
                message: error.to_owned(),
                hint: String::new(),
                op_id: None,
            }),
            _ => Ok(rows),
        }
    }

    fn create(&self, input: Value) -> Result<Value, Failure> {
        Ok(crate::daemon::call("session.create", input)?)
    }

    fn pin(&self, session: &str) -> Result<(), Failure> {
        let (machine, target) = crate::daemon::pin_key(session);
        crate::daemon::call(
            "pin.add",
            json!({ "machine": machine, "kind": "session", "target": target }),
        )?;
        Ok(())
    }
}

fn with_op_id(mut input: Value, key: &str) -> Value {
    input["op_id"] = json!(key);
    input
}

/// The daemon's slug rule (crates/sessions name.rs), to compare names before asking it.
pub fn slugify(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for ch in name.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

/// The first line of the prompt as a slug, else the repository's name.
pub fn default_name(repo: Option<&Repo>, prompt: &str) -> String {
    name_from(&repo.map(Repo::base_name).unwrap_or_default(), prompt)
}

/// A session name made from `text`'s first line, as the dialog makes one from a prompt.
pub fn name_for(text: &str) -> String {
    name_from("", text)
}

/// The first line of the prompt as a slug, else `base` (a repository or workspace name).
fn name_from(base: &str, prompt: &str) -> String {
    let first_line = prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    let from_prompt = slugify(first_line);
    let name = if from_prompt.is_empty() {
        slugify(base)
    } else {
        from_prompt
    };
    name.chars()
        .take(NAME_MAX)
        .collect::<String>()
        .trim_end_matches('-')
        .to_owned()
}

/// The name of a chat started without the dialog: the workspace's name, numbered when a session on that machine has it.
pub fn direct_chat_name(workspace: &WorkspaceChoice, sessions: &[SessionRef]) -> String {
    let base = name_from(&workspace.name, "");
    let mut name = base.clone();
    let mut n = 1;
    while name_taken(sessions, &workspace.machine, &name) {
        n += 1;
        name = format!("{base}-{n}");
    }
    name
}

fn name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("A session needs a name.".into());
    }
    let length = name.chars().count();
    if length > NAME_MAX {
        return Some(format!("{length} characters; the most is {NAME_MAX}."));
    }
    let allowed =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | ':' | '/' | '-');
    (!name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(allowed))
        .then(|| "Use letters, digits, spaces and - _ : . / only.".into())
}

/// Whether an active or stopped session on `machine` already has this name's slug.
pub fn name_taken(sessions: &[SessionRef], machine: &str, name: &str) -> bool {
    let slug = slugify(name);
    sessions
        .iter()
        .any(|s| s.machine == machine && s.slug == slug)
}

/// A remote or a path in the search box that no listed repository matches.
pub fn looks_like_remote(text: &str) -> bool {
    text.contains(['/', ':', '.']) && !text.contains(char::is_whitespace)
}

/// One single-line repository row, as in Hive's picker: owner/repo, a hint
/// only when it tells this row apart (a checkout named unlike its repo, or a
/// path when two listed checkouts share a label), and the path on hover.
fn repo_item(repo: &Repo, shared_label: bool) -> SelectItem {
    let label = repo.label();
    let mut item = SelectItem::new(repo.key(), label.clone()).keywords(
        [
            repo.name.clone(),
            repo.remote.clone(),
            repo.path.clone().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|k| !k.is_empty()),
    );
    let place = repo
        .path
        .clone()
        .or_else(|| Some(repo.remote.clone()).filter(|r| !r.is_empty()))
        .filter(|p| *p != label);
    let base = repo.base_name();
    let hint = if shared_label {
        place.clone()
    } else {
        Some(base).filter(|b| !b.is_empty() && label.rsplit('/').next() != Some(b.as_str()))
    };
    if let Some(hint) = hint {
        item = item.hint(hint);
    }
    if let Some(place) = place {
        item = item.tip(place);
    }
    item
}

/// The rows for a repository search: the fuzzy matches, then a "Use <text>"
/// row for what looks like a remote no listed repository already is.
pub fn repo_rows(query: &str, items: &[SelectItem]) -> Vec<SelectItem> {
    let mut rows = ui::select::fuzzy_filter(query, items);
    let listed = items
        .iter()
        .any(|i| i.label == query || i.keywords.iter().any(|k| k == query));
    if looks_like_remote(query) && !listed {
        rows.push(SelectItem::new(
            format!("{PASTED}{query}"),
            format!("Use {query}"),
        ));
    }
    rows
}

#[derive(Debug, PartialEq)]
pub enum Preselect {
    Listed(usize),
    Pasted(String),
    Nothing,
}

/// The repository to start with: the one `want` names (by name, remote,
/// path or owner/repo), a pasted remote when it names none, else the first listed.
pub fn preselect(repos: &[Repo], want: Option<&str>) -> Preselect {
    if let Some(want) = want.filter(|w| !w.is_empty()) {
        let bare = want.strip_suffix("/.git").unwrap_or(want);
        let wanted_label = owner_repo(want);
        let names = |r: &Repo| {
            [
                Some(r.name.as_str()),
                Some(r.remote.as_str()),
                r.path.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|v| !v.is_empty() && (v == want || v == bare))
                || r.label().eq_ignore_ascii_case(want)
                || wanted_label.as_deref().is_some_and(|w| {
                    owner_repo(&r.remote).is_some_and(|l| l.eq_ignore_ascii_case(w))
                })
        };
        if let Some(i) = repos.iter().position(names) {
            return Preselect::Listed(i);
        }
        if looks_like_remote(want) {
            return Preselect::Pasted(want.to_owned());
        }
    }
    if repos.is_empty() {
        Preselect::Nothing
    } else {
        Preselect::Listed(0)
    }
}

#[derive(Debug, PartialEq)]
pub enum Check {
    Ready,
    /// Not ready, and nothing to say yet: no repository, or no name.
    Incomplete,
    Problem(String),
}

pub fn check(
    repo: Option<&Repo>,
    machine: &str,
    name: &str,
    sessions: Option<&[SessionRef]>,
) -> Check {
    check_target(repo.is_some(), machine, name, sessions)
}

/// `has_target`: the repository or the workspace is picked.
fn check_target(
    has_target: bool,
    machine: &str,
    name: &str,
    sessions: Option<&[SessionRef]>,
) -> Check {
    if !has_target {
        return Check::Incomplete;
    }
    if name.is_empty() {
        return Check::Incomplete;
    }
    if let Some(problem) = name_problem(name) {
        return Check::Problem(problem);
    }
    if sessions.is_some_and(|s| name_taken(s, machine, name)) {
        return Check::Problem(format!(
            "A session named \"{name}\" is already taken. Pick another name."
        ));
    }
    Check::Ready
}

/// `session.create` params. A repository with no remote starts by path.
pub fn create_input(
    repo: &Repo,
    machine: &str,
    name: &str,
    agent: Option<&str>,
    prompt: &str,
) -> Value {
    let mut input = json!({ "name": name, "machine": machine });
    if repo.remote.is_empty() {
        input["path"] = json!(repo.path);
    } else {
        input["remote"] = json!(repo.remote);
    }
    if let Some(agent) = agent.filter(|a| !a.is_empty()) {
        input["agent"] = json!(agent);
    }
    if !prompt.trim().is_empty() {
        input["prompt"] = json!(prompt.trim());
    }
    input
}

/// What the dialog starts with when another record opens it, as an inbox item's Start session does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefill {
    /// The repository to preselect: a name, a remote or owner/repo, as `session.new`'s `repo`.
    pub repo: Option<String>,
    pub name: String,
    pub prompt: String,
    /// An existing branch of the repository to start on, such as a pull request's head.
    pub branch: Option<String>,
    /// The inbox item the session is for (`<machine>/i-...`), and how the dialog names it.
    pub source_item: Option<(String, String)>,
}

/// The machine an item id names; a bare id is this machine's.
fn item_machine(item: &str) -> &str {
    item.split_once('/')
        .map_or(LOCAL_MACHINE, |(machine, _)| machine)
}

/// Adds where the session comes from to `session.create` params: the branch to start on, for a repository cloned from a
/// remote, and the item it is for. The item goes only to its own machine: a machine stores an item link as its own item.
pub fn with_origin(
    mut input: Value,
    machine: &str,
    branch: &str,
    source_item: Option<&str>,
) -> Value {
    let branch = branch.trim();
    if !branch.is_empty() && input.get("remote").is_some() {
        input["branch"] = json!(branch);
    }
    if let Some(item) = source_item.filter(|item| item_machine(item) == machine) {
        input["source_item"] = json!(item);
    }
    input
}

/// `session.create` params for a chat. The workspace id names its machine, which `machine` repeats because the daemon checks the two agree.
pub fn chat_input(workspace: &WorkspaceChoice, name: &str, prompt: &str) -> Value {
    let mut input =
        json!({ "name": name, "machine": workspace.machine, "workspace": workspace.id });
    if !prompt.trim().is_empty() {
        input["prompt"] = json!(prompt.trim());
    }
    input
}

/// Creates the chat unless `made` already did, then pins it when asked. An error carries the chat's id once it exists.
fn make_chat(
    backend: &dyn Backend,
    made: Option<String>,
    create: Value,
    pin: bool,
) -> Result<String, (Option<String>, Failure)> {
    let id = match made {
        Some(id) => id,
        None => {
            let session = backend.create(create).map_err(|f| (None, f))?;
            session["id"].as_str().map(str::to_owned).ok_or_else(|| {
                (
                    None,
                    Failure {
                        message: "The daemon made the chat but sent no id.".into(),
                        hint: String::new(),
                        op_id: None,
                    },
                )
            })?
        }
    };
    if pin {
        backend.pin(&id).map_err(|f| (Some(id.clone()), f))?;
    }
    Ok(id)
}

pub fn machine_label(machine: &str) -> &str {
    if machine == LOCAL_MACHINE {
        "This computer"
    } else {
        machine
    }
}

/// The machine picker's rows: this computer, then each linked machine by name. One whose link is not `connected` stays listed, faded, with why.
pub(crate) fn machine_items(linked: &[Value]) -> Vec<SelectItem> {
    let local = SelectItem::new(LOCAL_MACHINE, machine_label(LOCAL_MACHINE)).icon(Icon::Terminal);
    let others = linked
        .iter()
        .filter(|m| m["temporary"] != true)
        .filter_map(|m| {
            let name = m["name"].as_str().filter(|n| !n.is_empty())?;
            let item = SelectItem::new(name.to_owned(), name.to_owned()).icon(Icon::Terminal);
            let link = m["link"].as_str().unwrap_or_default();
            if link == "connected" {
                return Some(item);
            }
            let state = if link.is_empty() {
                "not connected".to_owned()
            } else {
                link.replace('_', " ")
            };
            Some(match m["error"].as_str().filter(|e| !e.is_empty()) {
                Some(error) => item.disabled(format!("{state}: {error}")),
                None => item.disabled(state),
            })
        });
    std::iter::once(local).chain(others).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Repo,
    Workspace,
    Machine,
    Name,
    Branch,
    Prompt,
    Agent,
    Pin,
}

/// What a form list has from the daemon; the list itself lives in its select.
type Load = crate::ui::Load<()>;

pub struct NewSession {
    backend: Arc<dyn Backend>,
    want: Option<String>,
    repos: Vec<Repo>,
    repos_load: Load,
    sessions: Option<Vec<SessionRef>>,
    agents_load: Load,
    machine: String,
    machine_items: Vec<SelectItem>,
    chosen: Option<Repo>,
    mode: Mode,
    workspaces: Vec<WorkspaceChoice>,
    workspaces_load: Load,
    /// The workspace id to start on: the `workspace` arg of `session.new`, until a list has it.
    want_workspace: Option<String>,
    chosen_workspace: Option<WorkspaceChoice>,
    /// Pin the new chat.
    pin: bool,
    pin_focus: FocusHandle,
    /// A chat the daemon made whose pin failed: a retry only pins.
    made: Option<String>,
    repo: Entity<Select>,
    workspace: Entity<Select>,
    machines: Entity<Select>,
    agent: Entity<Select>,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    /// The branch to start on: a field only when a prefill named one.
    branch: Option<Entity<InputState>>,
    /// The inbox item the session is for, and its label.
    source_item: Option<(String, String)>,
    creating: bool,
    failure: Option<Failure>,
    /// The create that may have applied, and its key. The same create sent again repeats the key.
    unanswered: Option<(Value, String)>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NewSessionEvent> for NewSession {}

impl NewSession {
    /// Starts loading from `backend` and puts the keyboard on the repository
    /// select. `want` preselects a repository and `machine` the machine (the
    /// `repo` and `machine` args of `session.new`).
    pub fn new(
        backend: Arc<dyn Backend>,
        want: Option<String>,
        machine: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let repo = cx.new(|cx| {
            let mut select = Select::new("ns-repo", window, cx);
            select.set_leading_icon(Some(Icon::GitBranch));
            select.set_placeholder("Loading repositories...", cx);
            select.searchable(
                "Search repositories, or paste a remote",
                Some(Rc::new(repo_rows)),
                window,
                cx,
            );
            select
        });
        let machines = cx.new(|cx| Select::new("ns-machine", window, cx));
        let workspace = cx.new(|cx| {
            let mut select = Select::new("ns-workspace", window, cx);
            select.set_leading_icon(Some(Icon::Chat));
            select.set_placeholder("Loading workspaces...", cx);
            select
        });
        let agent = cx.new(|cx| {
            let mut select = Select::new("ns-agent", window, cx);
            select.set_placeholder("Checking installed agents...", cx);
            select.set_empty_text(
                "No installed agents found: the session gets only shells.",
                cx,
            );
            select
        });
        let name =
            cx.new(|cx| InputState::new(window, cx).placeholder(Mode::Code.name_placeholder()));
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(Mode::Code.prompt_placeholder())
                .rows(6)
        });
        let mut subscriptions = vec![
            cx.subscribe_in(
                &repo,
                window,
                |this, _, SelectEvent::Change(item), window, cx| this.repo_picked(item, window, cx),
            ),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, SelectEvent::Change(item), window, cx| {
                    this.workspace_picked(item, window, cx)
                },
            ),
            cx.subscribe_in(
                &machines,
                window,
                |this, _, SelectEvent::Change(item), window, cx| {
                    this.machine_picked(item.value.to_string(), window, cx)
                },
            ),
            cx.subscribe_in(&agent, window, |this, _, _: &SelectEvent, _, cx| {
                this.failure = None;
                cx.notify();
            }),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.failure = None;
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &prompt,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Change = event {
                        this.failure = None;
                        this.refresh_name_placeholder(window, cx);
                    }
                },
            ),
        ];
        let weak = cx.entity().downgrade();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if weak
                .update(cx, |this, cx| {
                    this.on_keystroke(&event.keystroke, window, cx)
                })
                .unwrap_or(false)
            {
                cx.stop_propagation();
            }
        }));
        let focus = cx.focus_handle();
        let mut dialog = NewSession {
            backend,
            want,
            repos: Vec::new(),
            repos_load: Load::Loading,
            sessions: None,
            agents_load: Load::Loading,
            machine: machine
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| LOCAL_MACHINE.into()),
            machine_items: Vec::new(),
            chosen: None,
            mode: Mode::Code,
            workspaces: Vec::new(),
            workspaces_load: Load::Loading,
            want_workspace: None,
            chosen_workspace: None,
            pin: false,
            pin_focus: cx.focus_handle(),
            made: None,
            repo,
            workspace,
            machines,
            agent,
            name,
            prompt,
            branch: None,
            source_item: None,
            creating: false,
            failure: None,
            unanswered: None,
            focus,
            _subscriptions: subscriptions,
        };
        dialog.sync_machines(cx);
        // A machine that cannot take a session is no default: the dialog opens on this computer.
        if dialog
            .machine_items
            .iter()
            .any(|i| i.value == dialog.machine && i.disabled)
        {
            dialog.machine = LOCAL_MACHINE.into();
            dialog.sync_machines_selection(cx);
        }
        dialog.load_all(window, cx);
        dialog
    }

    /// Opens on the Chats segment, on `workspace` (an id from `workspace.list`) when given. The workspace's machine becomes the dialog's.
    pub fn opened_on_chats(
        mut self,
        workspace: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let machine = workspace
            .as_deref()
            .and_then(|id| id.split_once('/'))
            .map(|(machine, _)| machine.to_owned());
        if let Some(machine) = machine.filter(|m| {
            *m != self.machine
                && self
                    .machine_items
                    .iter()
                    .any(|i| i.value == *m && !i.disabled)
        }) {
            self.machine = machine;
            self.sync_machines_selection(cx);
            self.load_repos(window, cx);
            self.load_agents(window, cx);
        }
        self.want_workspace = workspace;
        self.set_mode(Mode::Chat, window, cx);
        self
    }

    /// Starts with `prefill`'s repository, name, prompt, branch and item. The repository list may still be loading: it preselects when it arrives.
    pub fn prefilled(
        mut self,
        prefill: Prefill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if prefill.repo.is_some() {
            self.want = prefill.repo;
            if self.repos_load == Load::Ready(()) {
                let repos = std::mem::take(&mut self.repos);
                self.repos_loaded(Ok(repos), window, cx);
            }
        }
        self.name
            .update(cx, |s, cx| s.set_value(prefill.name, window, cx));
        self.prompt
            .update(cx, |s, cx| s.set_value(prefill.prompt, window, cx));
        self.branch = prefill.branch.map(|branch| {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder("The repository's default branch")
            });
            input.update(cx, |s, cx| s.set_value(branch, window, cx));
            input
        });
        self.source_item = prefill.source_item;
        self.failure = None;
        self.refresh_name_placeholder(window, cx);
        self
    }

    fn branch_text(&self, cx: &App) -> String {
        self.branch
            .as_ref()
            .map(|b| b.read(cx).value().trim().to_owned())
            .unwrap_or_default()
    }

    /// The line under the fields that names the item the session is for, or why it will not be linked.
    fn source_line(&self) -> Option<String> {
        let (item, label) = self.source_item.as_ref()?;
        let theirs = item_machine(item);
        let place = if theirs == LOCAL_MACHINE {
            "this computer"
        } else {
            theirs
        };
        Some(if theirs == self.machine {
            format!("For {label}")
        } else {
            format!("For {label}. Not linked to it: the item is on {place}.")
        })
    }

    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        self.failure = None;
        if mode == Mode::Chat && self.workspaces_load != Load::Ready(()) {
            self.load_workspaces(window, cx);
        }
        self.refresh_name_placeholder(window, cx);
        let first = if mode == Mode::Chat {
            Field::Workspace
        } else {
            Field::Repo
        };
        self.focus_field(first, window, cx);
    }

    /// The workspace list is the chosen machine's: a folder on another machine is no place to chat here.
    fn load_workspaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspaces.clear();
        self.workspaces_load = Load::Loading;
        self.chosen_workspace = None;
        self.sync_workspace_select(cx);
        let machine = self.machine.clone();
        let asked = machine.clone();
        self.load(
            window,
            cx,
            move |b| b.workspaces(&asked),
            move |this, result, _, cx| {
                if this.machine != machine {
                    return;
                }
                match result {
                    Ok(rows) => {
                        this.workspaces = rows;
                        this.workspaces_load = Load::Ready(());
                        let usable = |w: &&WorkspaceChoice| w.problems.is_empty();
                        this.chosen_workspace = this
                            .want_workspace
                            .as_deref()
                            .and_then(|want| {
                                this.workspaces.iter().filter(usable).find(|w| w.id == want)
                            })
                            .or_else(|| this.workspaces.iter().find(usable))
                            .cloned();
                    }
                    Err(failure) => this.workspaces_load = Load::Failed(failure.message.into()),
                }
                this.sync_workspace_select(cx);
            },
        );
    }

    fn sync_workspace_select(&mut self, cx: &mut Context<Self>) {
        let items: Vec<SelectItem> = self.workspaces.iter().map(WorkspaceChoice::item).collect();
        let selected = self.chosen_workspace.as_ref().map(WorkspaceChoice::item);
        let none_usable = self.workspaces.iter().all(|w| !w.problems.is_empty());
        let (placeholder, why) = match &self.workspaces_load {
            Load::Loading => ("Loading workspaces...".to_owned(), None),
            Load::Failed(message) => (
                "Could not list workspaces".to_owned(),
                Some(format!("Could not list workspaces: {message}")),
            ),
            Load::Ready(()) if none_usable => (
                format!("No {} here", WORKSPACE_LABEL.to_lowercase()),
                Some(self.no_workspace_reason()),
            ),
            Load::Ready(()) => (format!("Pick a {}", WORKSPACE_LABEL.to_lowercase()), None),
        };
        self.workspace.update(cx, |select, cx| {
            select.set_items(items, cx);
            select.set_selected(selected, cx);
            select.set_placeholder(placeholder, cx);
            select.set_disabled(why.map(Into::into), cx);
        });
        cx.notify();
    }

    fn no_workspace_reason(&self) -> String {
        let word = WORKSPACE_LABEL.to_lowercase();
        format!(
            "{} has no {word} to chat in. A {word} is a folder with an agent-workspace.yaml under its agent_workspaces root.",
            machine_label(&self.machine)
        )
    }

    fn workspace_picked(&mut self, item: &SelectItem, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen_workspace = self
            .workspaces
            .iter()
            .find(|w| w.id == item.value.as_ref())
            .cloned();
        self.failure = None;
        self.refresh_name_placeholder(window, cx);
        let next = self.name.clone();
        next.update(cx, |s, cx| s.focus(window, cx));
    }

    fn load<T: Send + 'static>(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(Arc<dyn Backend>) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let backend = self.backend.clone();
        let fetch = cx.background_executor().spawn(async move { work(backend) });
        cx.spawn_in(window, async move |this, cx| {
            let result = fetch.await;
            this.update_in(cx, |this, window, cx| done(this, result, window, cx))
                .ok();
        })
        .detach();
    }

    fn load_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_repos(window, cx);
        self.load_agents(window, cx);
        self.load(
            window,
            cx,
            |b| b.sessions(),
            |this, result, _, cx| {
                this.sessions = result.ok();
                cx.notify();
            },
        );
    }

    /// The repository list is the chosen machine's: a path listed on another machine is no place to start here.
    fn load_repos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.repos.clear();
        self.repos_load = Load::Loading;
        let machine = self.machine.clone();
        let asked = machine.clone();
        self.load(
            window,
            cx,
            move |b| b.repos(&asked),
            move |this, result, window, cx| {
                if this.machine == machine {
                    this.repos_loaded(result, window, cx);
                }
            },
        );
    }

    fn repos_loaded(
        &mut self,
        result: Result<Vec<Repo>, Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(repos) => {
                self.repos = repos;
                self.repos_load = Load::Ready(());
                self.chosen = match preselect(&self.repos, self.want.as_deref()) {
                    Preselect::Listed(i) => Some(self.repos[i].clone()),
                    Preselect::Pasted(text) => Some(Repo::pasted(&text)),
                    Preselect::Nothing => None,
                };
            }
            Err(failure) => {
                self.repos_load = Load::Failed(failure.message.into());
                self.chosen = self.chosen.take().filter(|r| r.pasted);
            }
        }
        self.sync_repo_select(window, cx);
    }

    fn machine_picked(&mut self, machine: String, window: &mut Window, cx: &mut Context<Self>) {
        if machine == self.machine {
            return;
        }
        self.machine = machine;
        self.failure = None;
        // The same repository on the new machine, when it has one.
        if let Some(chosen) = self.chosen.take() {
            self.want = Some(if chosen.remote.is_empty() {
                chosen.name.clone()
            } else {
                chosen.remote.clone()
            });
            self.chosen = Some(chosen).filter(|r| r.pasted);
        }
        self.load_repos(window, cx);
        self.sync_repo_select(window, cx);
        self.load_agents(window, cx);
        if self.mode == Mode::Chat {
            self.load_workspaces(window, cx);
        } else {
            self.workspaces_load = Load::Loading;
        }
    }

    /// The agent list is the chosen machine's: what is installed here says nothing about another machine.
    fn load_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agents_load = Load::Loading;
        let machine = self.machine.clone();
        let asked = machine.clone();
        self.load(
            window,
            cx,
            move |b| b.agents(&asked),
            move |this, result, window, cx| {
                if this.machine == machine {
                    this.agents_loaded(result, window, cx);
                }
            },
        );
    }

    fn agents_loaded(
        &mut self,
        result: Result<Vec<Agent>, String>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (items, load) = match result {
            Ok(agents) => (
                agents
                    .into_iter()
                    .map(|a| {
                        let item = SelectItem::new(a.command, a.name);
                        match a.icon {
                            Some((path, tint)) => item.program_icon(path, tint),
                            None => item,
                        }
                    })
                    .collect::<Vec<_>>(),
                Load::Ready(()),
            ),
            Err(message) => (Vec::new(), Load::Failed(message.into())),
        };
        self.agent.update(cx, |select, cx| {
            select.set_selected(items.first().cloned(), cx);
            select.set_placeholder(
                if matches!(load, Load::Failed(_)) {
                    "Could not check installed agents"
                } else {
                    "No installed agents"
                },
                cx,
            );
            select.set_items(items, cx);
        });
        self.agents_load = load;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn machine(&self) -> &str {
        &self.machine
    }

    #[cfg(test)]
    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    fn many_machines(&self) -> bool {
        self.machine_items.len() > 1
    }

    /// Reads the link states again, so a machine that went offline or came back shows at once.
    fn sync_machines(&mut self, cx: &mut Context<Self>) {
        let items = machine_items(&self.backend.machines());
        if items == self.machine_items {
            return;
        }
        self.machine_items = items.clone();
        let selected = items.iter().find(|i| i.value == self.machine).cloned();
        self.machines.update(cx, |select, cx| {
            select.set_items(items, cx);
            select.set_selected(selected, cx);
        });
    }

    fn sync_machines_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self
            .machine_items
            .iter()
            .find(|i| i.value == self.machine)
            .cloned();
        self.machines
            .update(cx, |select, cx| select.set_selected(selected, cx));
    }

    fn repo_item(&self, repo: &Repo) -> SelectItem {
        let label = repo.label();
        let shared_label = self.repos.iter().filter(|r| r.label() == label).count() > 1;
        repo_item(repo, shared_label)
    }

    /// Pushes the repositories and the chosen one into the select, and the
    /// default name into the name field.
    fn sync_repo_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<SelectItem> = self.repos.iter().map(|r| self.repo_item(r)).collect();
        let selected = self.chosen.as_ref().map(|r| self.repo_item(r));
        let placeholder = match &self.repos_load {
            Load::Loading => "Loading repositories...",
            Load::Failed(_) => "Paste a remote to start",
            Load::Ready(()) => "Pick a repository",
        };
        let empty = match &self.repos_load {
            Load::Failed(message) => format!("Could not list repositories: {message}"),
            _ => "No repositories yet. Paste a remote.".to_owned(),
        };
        self.repo.update(cx, |select, cx| {
            select.set_items(items, cx);
            select.set_selected(selected, cx);
            select.set_placeholder(placeholder, cx);
            select.set_empty_text(empty, cx);
        });
        self.refresh_name_placeholder(window, cx);
    }

    fn repo_picked(&mut self, item: &SelectItem, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen = match item.value.strip_prefix(PASTED) {
            Some(text) => Some(Repo::pasted(text)),
            None => self
                .repos
                .iter()
                .find(|r| r.key() == item.value.as_ref())
                .cloned(),
        };
        self.failure = None;
        self.refresh_name_placeholder(window, cx);
        let next = self.name.clone();
        next.update(cx, |s, cx| s.focus(window, cx));
    }

    fn default_name(&self, cx: &App) -> String {
        let prompt = self.prompt.read(cx).value();
        match self.mode {
            Mode::Code => default_name(self.chosen.as_ref(), &prompt),
            Mode::Chat => name_from(
                self.chosen_workspace
                    .as_ref()
                    .map_or("", |w| w.name.as_str()),
                &prompt,
            ),
        }
    }

    fn refresh_name_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.default_name(cx);
        let text = if text.is_empty() {
            self.mode.name_placeholder().to_owned()
        } else {
            text
        };
        self.name
            .update(cx, |s, cx| s.set_placeholder(text, window, cx));
        let prompt = self.mode.prompt_placeholder();
        self.prompt
            .update(cx, |s, cx| s.set_placeholder(prompt, window, cx));
        cx.notify();
    }

    fn effective_name(&self, cx: &App) -> String {
        let typed = self.name.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            self.default_name(cx)
        } else {
            typed
        }
    }

    fn check(&self, cx: &App) -> Check {
        let name = self.effective_name(cx);
        match self.mode {
            Mode::Code if !self.branch_text(cx).is_empty() && self.chosen.as_ref().is_some_and(|r| r.remote.is_empty()) => {
                Check::Problem("A branch needs a repository with a remote. Clear Branch to use this folder as it is.".into())
            }
            Mode::Code => check(self.chosen.as_ref(), &self.machine, &name, self.sessions.as_deref()),
            // A made chat keeps its name: only the pin is left to retry.
            Mode::Chat if self.made.is_some() => Check::Ready,
            Mode::Chat if self.workspaces_load == Load::Ready(()) && self.chosen_workspace.is_none() => Check::Problem(self.no_workspace_reason()),
            Mode::Chat => check_target(self.chosen_workspace.is_some(), &self.machine, &name, self.sessions.as_deref()),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating || self.check(cx) != Check::Ready {
            return;
        }
        if self.mode == Mode::Chat {
            return self.submit_chat(window, cx);
        }
        let Some(repo) = self.chosen.clone() else {
            return;
        };
        let agent = self.agent.read(cx).selected().map(|a| a.value.to_string());
        let input = create_input(
            &repo,
            &self.machine,
            &self.effective_name(cx),
            agent.as_deref(),
            &self.prompt.read(cx).value(),
        );
        let input = with_origin(
            input,
            &self.machine,
            &self.branch_text(cx),
            self.source_item.as_ref().map(|(item, _)| item.as_str()),
        );
        let sent = match &self.unanswered {
            Some((same, key)) if *same == input => with_op_id(input.clone(), key),
            _ => input.clone(),
        };
        self.creating = true;
        self.failure = None;
        cx.notify();
        self.load(
            window,
            cx,
            move |b| b.create(sent),
            move |this, result, _, cx| {
                this.creating = false;
                match result {
                    Ok(session) => cx.emit(NewSessionEvent::Created(
                        session["id"].as_str().map(str::to_owned),
                    )),
                    Err(failure) => {
                        this.unanswered = failure.op_id.clone().map(|key| (input, key));
                        this.failure = Some(failure);
                    }
                }
                cx.notify();
            },
        );
    }

    /// Makes the chat, then pins it when asked: the create has no field for it. When the pin fails the chat exists, so the next try only repeats the pin.
    fn submit_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.chosen_workspace.clone() else {
            return;
        };
        let create = chat_input(
            &workspace,
            &self.effective_name(cx),
            &self.prompt.read(cx).value(),
        );
        let (pin, made) = (self.pin, self.made.clone());
        self.creating = true;
        self.failure = None;
        cx.notify();
        self.load(
            window,
            cx,
            move |b| make_chat(b.as_ref(), made, create, pin),
            |this, result, _, cx| {
                this.creating = false;
                match result {
                    Ok(id) => cx.emit(NewSessionEvent::Created(Some(id))),
                    Err((made, failure)) => {
                        this.made = made;
                        this.failure = Some(failure);
                    }
                }
                cx.notify();
            },
        );
    }

    fn fields(&self) -> Vec<Field> {
        let mut fields = Vec::new();
        if self.many_machines() {
            fields.push(Field::Machine);
        }
        match self.mode {
            Mode::Code => {
                fields.extend([Field::Repo, Field::Name]);
                fields.extend(self.branch.as_ref().map(|_| Field::Branch));
                fields.extend([Field::Prompt, Field::Agent]);
            }
            Mode::Chat => fields.extend([Field::Workspace, Field::Name, Field::Prompt, Field::Pin]),
        }
        fields
    }

    fn focused_field(&self, window: &Window, cx: &App) -> Option<Field> {
        self.fields().into_iter().find(|f| match f {
            Field::Repo => self.repo.read(cx).has_focus(window, cx),
            Field::Workspace => self.workspace.read(cx).has_focus(window, cx),
            Field::Pin => self.pin_focus.is_focused(window),
            Field::Machine => self.machines.read(cx).has_focus(window, cx),
            Field::Agent => self.agent.read(cx).has_focus(window, cx),
            Field::Name => self.name.read(cx).focus_handle(cx).is_focused(window),
            Field::Branch => self
                .branch
                .as_ref()
                .is_some_and(|b| b.read(cx).focus_handle(cx).is_focused(window)),
            Field::Prompt => self.prompt.read(cx).focus_handle(cx).is_focused(window),
        })
    }

    /// A select's popover draws deferred, so its search box is not inside the
    /// dialog's focus subtree; ask the fields too.
    fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx) || self.focused_field(window, cx).is_some()
    }

    fn focus_field(&self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match field {
            Field::Repo => self.repo.read(cx).focus_handle().clone(),
            Field::Workspace => self.workspace.read(cx).focus_handle().clone(),
            Field::Pin => self.pin_focus.clone(),
            Field::Machine => self.machines.read(cx).focus_handle().clone(),
            Field::Agent => self.agent.read(cx).focus_handle().clone(),
            Field::Name => self.name.read(cx).focus_handle(cx),
            Field::Branch => match &self.branch {
                Some(branch) => branch.read(cx).focus_handle(cx),
                None => return,
            },
            Field::Prompt => self.prompt.read(cx).focus_handle(cx),
        };
        handle.focus(window, cx);
    }

    fn move_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        for select in [&self.repo, &self.workspace, &self.machines, &self.agent] {
            select.update(cx, |s, cx| s.close(window, cx));
        }
        let fields = self.fields();
        let target = match self
            .focused_field(window, cx)
            .and_then(|f| fields.iter().position(|x| *x == f))
        {
            Some(at) if backwards => fields[(at + fields.len() - 1) % fields.len()],
            Some(at) => fields[(at + 1) % fields.len()],
            None if backwards => fields[fields.len() - 1],
            None => fields[0],
        };
        self.focus_field(target, window, cx);
    }

    /// Whether the key was the dialog's. Runs from a keystroke interceptor
    /// because the inputs bind Tab, Enter and Esc as actions that would
    /// otherwise win.
    fn on_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.holds_focus(window, cx) {
            return false;
        }
        let m = keystroke.modifiers;
        match keystroke.key.as_str() {
            "enter" if m.secondary(cx) => {
                self.submit(window, cx);
                return true;
            }
            "tab" if !m.platform && !m.control && !m.alt => {
                self.move_focus(m.shift, window, cx);
                return true;
            }
            "space" | "enter" if self.pin_focus.is_focused(window) => {
                self.pin = !self.pin;
                cx.notify();
                return true;
            }
            _ => {}
        }
        for select in [
            self.repo.clone(),
            self.workspace.clone(),
            self.machines.clone(),
            self.agent.clone(),
        ] {
            if select.update(cx, |s, cx| s.handle_key(keystroke, window, cx)) {
                return true;
            }
        }
        if keystroke.key == "escape" && !m.platform && !m.control && !m.alt {
            cx.emit(NewSessionEvent::Close);
            return true;
        }
        false
    }
}

impl NewSession {
    /// "Pin": the chat is also pinned to the top of the Code sidebar.
    /// Labelled like the Agent field it replaces, so the panel keeps one height in both modes.
    fn pin_row(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let row = div()
            .id("ns-in-code")
            .track_focus(&self.pin_focus)
            .flex()
            .items_center()
            .gap(z(10.0))
            .h(z(40.0))
            .px(z(12.0))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(ui::form::ring(focused))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pin = !this.pin;
                this.pin_focus.focus(window, cx);
                cx.notify();
            }))
            .child(ui::switch::face(self.pin))
            .child(
                div()
                    .text_size(z(tokens::text::FIELD))
                    .text_color(c("foreground"))
                    .child("Keep this chat in the Pinned list"),
            );
        form_field("Pin", false, row)
    }
}

fn chat_mode(mode: Mode) -> bool {
    mode == Mode::Chat
}

impl Render for NewSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.holds_focus(window, cx) {
            self.focus_field(
                self.fields()
                    .into_iter()
                    .find(|f| *f != Field::Machine)
                    .unwrap_or(Field::Repo),
                window,
                cx,
            );
        }
        self.sync_machines(cx);
        self.name
            .update(cx, |s, _| s.set_editor_style(ui::input_style()));
        self.prompt
            .update(cx, |s, _| s.set_editor_style(ui::input_style()));
        if let Some(branch) = &self.branch {
            branch.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        }
        let branch_field = self
            .branch
            .as_ref()
            .filter(|_| !chat_mode(self.mode))
            .map(|b| {
                text_field(
                    "Branch",
                    true,
                    b,
                    b.read(cx).focus_handle(cx).is_focused(window),
                )
            });
        let source_line = self.source_line().filter(|_| !chat_mode(self.mode));
        let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
        let prompt_focused = self.prompt.read(cx).focus_handle(cx).is_focused(window);
        let check = self.check(cx);
        let band = match (&self.failure, &check) {
            (Some(failure), _) => Some(error_band(
                failure.message.clone(),
                Some(failure.hint.clone().into()),
            )),
            (None, Check::Problem(problem)) => Some(error_band(problem.clone(), None)),
            _ => None,
        };
        let chat = self.mode == Mode::Chat;
        let label = if self.creating {
            "Creating…"
        } else if self.failure.as_ref().is_some_and(|f| f.op_id.is_some()) {
            "Retry"
        } else if self.failure.is_some() {
            "Try again"
        } else if chat {
            "Start chat"
        } else {
            "Create session"
        };
        let pin_focused = self.pin_focus.is_focused(window);
        let keys = if cfg!(target_os = "macos") {
            "⌘↵"
        } else {
            "Ctrl↵"
        };
        let many_machines = self.many_machines();
        div()
            .id("new-session")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .child(
                Dialog::new(
                    "new-session-panel",
                    if chat { "New chat" } else { "New session" },
                    if chat { Icon::Chat } else { Icon::Play },
                )
                .trailing(
                    ui::segmented()
                        .child(
                            ui::icon_segment("ns-code", Icon::Code, "Code", !chat, false).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.set_mode(Mode::Code, window, cx)
                                }),
                            ),
                        )
                        .child(
                            ui::icon_segment("ns-chats", Icon::Chat, CHATS_LABEL, chat, false)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_mode(Mode::Chat, window, cx)
                                })),
                        ),
                )
                .when(many_machines, |d| {
                    d.child(form_field("Machine", false, self.machines.clone()))
                })
                .child(if chat {
                    form_field(WORKSPACE_LABEL, false, self.workspace.clone())
                } else {
                    form_field("Repository", false, self.repo.clone())
                })
                .child(text_field(
                    if chat { "Chat name" } else { "Session name" },
                    false,
                    &self.name,
                    name_focused,
                ))
                .when_some(branch_field, |d, field| d.child(field))
                .child(text_area_field(
                    "Prompt",
                    true,
                    &self.prompt,
                    prompt_focused,
                    150.0,
                ))
                .child(if chat {
                    self.pin_row(pin_focused, cx).into_any_element()
                } else {
                    form_field("Agent", true, self.agent.clone()).into_any_element()
                })
                .when_some(source_line, |d, line| {
                    d.child(
                        div()
                            .debug_selector(|| "ns-source-item".into())
                            .text_size(z(tokens::text::DETAIL))
                            .text_color(c("dim"))
                            .child(line),
                    )
                })
                .error(band)
                .actions(
                    Button::new("ns-cancel", "Cancel", ButtonKind::Secondary)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(NewSessionEvent::Close))),
                    Button::new("ns-create", label, ButtonKind::Primary)
                        .kbd(keys)
                        .disabled(self.creating || check != Check::Ready)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                )
                .on_dismiss({
                    let this = cx.entity().downgrade();
                    move |_, cx| {
                        this.update(cx, |_, cx| cx.emit(NewSessionEvent::Close))
                            .ok();
                    }
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{
        Agent, Backend, Check, Failure, Mode, NewSession, Prefill, Preselect, Repo, SessionRef,
        WorkspaceChoice, check, create_input, default_name, direct_chat_name, looks_like_remote,
        machine_items, name_taken, preselect, repo_item, repo_rows, slugify, with_origin,
    };
    use crate::ui::SelectItem;
    use gpui::{
        AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div,
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn repo(name: &str, remote: &str, path: Option<&str>, machine: &str) -> Repo {
        Repo {
            machine: machine.into(),
            name: name.into(),
            remote: remote.into(),
            path: path.map(str::to_owned),
            pasted: false,
        }
    }

    #[test]
    fn the_name_defaults_to_the_prompts_first_line_else_the_repo() {
        let app = repo("owner/app.git", "", None, "local");
        assert_eq!(default_name(Some(&app), ""), "app");
        assert_eq!(
            default_name(Some(&app), "\n  Fix the Menu bar!\nmore"),
            "fix-the-menu-bar"
        );
        assert_eq!(default_name(None, "   "), "");
        assert_eq!(default_name(Some(&app), &"word ".repeat(30)).len(), 59);
    }

    #[test]
    fn slugs_match_the_daemons_rule() {
        assert_eq!(slugify("Fix/Menu  bar"), "fix-menu-bar");
        assert_eq!(slugify("--x--"), "x");
        assert_eq!(slugify("ktrlr: step 5"), "ktrlr-step-5");
    }

    #[test]
    fn a_repo_without_a_machine_is_dropped_not_taken_as_local() {
        assert_eq!(
            Repo::from_json(&json!({ "name": "app", "path": "/code/app" })),
            None
        );
        assert_eq!(
            Repo::from_json(&json!({ "name": "app", "path": "/code/app", "machine": "" })),
            None
        );
        assert_eq!(
            Repo::from_json(&json!({ "name": "app", "path": "/code/app", "machine": "box" })),
            Some(repo("app", "", Some("/code/app"), "box"))
        );
    }

    #[test]
    fn a_name_is_taken_only_on_its_own_machine() {
        let sessions = vec![SessionRef {
            machine: "local".into(),
            slug: "fix-it".into(),
        }];
        assert!(name_taken(&sessions, "local", "Fix it"));
        assert!(!name_taken(&sessions, "other", "Fix it"));
    }

    #[test]
    fn check_says_what_blocks_creating() {
        let listed = repo("app", "", Some("/code/app"), "local");
        let sessions = [SessionRef {
            machine: "local".into(),
            slug: "app".into(),
        }];
        assert_eq!(check(None, "local", "app", None), Check::Incomplete);
        assert_eq!(check(Some(&listed), "local", "", None), Check::Incomplete);
        assert_eq!(check(Some(&listed), "local", "app", None), Check::Ready);
        assert!(
            matches!(check(Some(&listed), "local", "app", Some(&sessions)), Check::Problem(p) if p.contains("already taken"))
        );
        assert!(matches!(
            check(Some(&listed), "local", "-bad", None),
            Check::Problem(_)
        ));
    }

    #[test]
    fn a_chat_started_without_the_dialog_is_named_after_its_workspace_and_numbered_when_taken() {
        let workspace = |machine: &str| WorkspaceChoice {
            id: format!("{machine}/workspace/homelab"),
            machine: machine.into(),
            name: "Home Lab".into(),
            path: "/ws".into(),
            problems: vec![],
        };
        let taken = |machine: &str, slug: &str| SessionRef {
            machine: machine.into(),
            slug: slug.into(),
        };
        assert_eq!(direct_chat_name(&workspace("local"), &[]), "home-lab");
        let sessions = [
            taken("local", "home-lab"),
            taken("local", "home-lab-2"),
            taken("box", "home-lab"),
        ];
        assert_eq!(
            direct_chat_name(&workspace("local"), &sessions),
            "home-lab-3"
        );
        assert_eq!(direct_chat_name(&workspace("box"), &sessions), "home-lab-2");
        assert_eq!(direct_chat_name(&workspace("other"), &sessions), "home-lab");
    }

    #[test]
    fn search_adds_a_use_row_for_an_unlisted_remote_only() {
        let items = vec![SelectItem::new("a", "app").keywords(["git@github.com:me/app.git"])];
        let rows = repo_rows("git@github.com:me/other.git", &items);
        assert_eq!(
            rows.last().map(|r| (r.value.as_ref(), r.label.as_ref())),
            Some((
                "use:git@github.com:me/other.git",
                "Use git@github.com:me/other.git"
            ))
        );
        assert!(
            repo_rows("git@github.com:me/app.git", &items)
                .iter()
                .all(|r| !r.value.starts_with("use:"))
        );
        assert!(
            repo_rows("ap", &items)
                .iter()
                .all(|r| !r.value.starts_with("use:"))
        );
        assert!(!looks_like_remote("two words/x"));
    }

    #[test]
    fn create_input_uses_the_remote_or_else_the_path() {
        let by_path = repo("app", "", Some("/code/app"), "local");
        assert_eq!(
            create_input(&by_path, "local", "app", Some("claude --x"), "  do it \n"),
            json!({ "name": "app", "machine": "local", "path": "/code/app", "agent": "claude --x", "prompt": "do it" })
        );
        let by_remote = repo("app", "git@h:o/app.git", Some("/code/app"), "local");
        assert_eq!(
            create_input(&by_remote, "box", "app", None, " "),
            json!({ "name": "app", "machine": "box", "remote": "git@h:o/app.git" })
        );
    }

    #[test]
    fn labels_show_owner_and_repo_when_the_remote_has_them() {
        assert_eq!(
            repo("x", "git@github.com:hay-kot/ktrlr.git", None, "local").label(),
            "hay-kot/ktrlr"
        );
        assert_eq!(
            repo("x", "https://github.com/hay-kot/ktrlr", None, "local").label(),
            "hay-kot/ktrlr"
        );
        assert_eq!(
            repo("app", "/var/origins/app.git", None, "local").label(),
            "app"
        );
    }

    #[test]
    fn repo_rows_are_one_line_with_a_hint_only_when_it_tells_them_apart() {
        let plain = repo_item(
            &repo(
                "ktrlr",
                "git@github.com:hay-kot/ktrlr.git",
                Some("/code/ktrlr"),
                "local",
            ),
            false,
        );
        assert_eq!(
            (
                plain.label.as_ref(),
                plain.detail.clone(),
                plain.hint.clone()
            ),
            ("hay-kot/ktrlr", None, None)
        );
        assert_eq!(
            plain.tip.as_deref(),
            Some("/code/ktrlr"),
            "the path shows on hover"
        );
        let renamed = repo_item(
            &repo(
                "ktrlr-hvn9fb",
                "git@github.com:hay-kot/ktrlr.git",
                Some("/hive/ktrlr-hvn9fb"),
                "local",
            ),
            false,
        );
        assert_eq!(
            renamed.hint.as_deref(),
            Some("ktrlr-hvn9fb"),
            "a checkout named unlike its repo"
        );
        let twin = repo_item(
            &repo(
                "ktrlr",
                "git@github.com:hay-kot/ktrlr.git",
                Some("/other/ktrlr"),
                "local",
            ),
            true,
        );
        assert_eq!(
            twin.hint.as_deref(),
            Some("/other/ktrlr"),
            "two checkouts share the label: the path tells them apart"
        );
    }

    #[test]
    fn the_repo_arg_preselects_by_name_remote_or_path() {
        let repos = vec![
            repo("app", "", Some("/code/app"), "local"),
            repo("docs", "git@h:o/docs.git", Some("/code/docs"), "local"),
        ];
        assert_eq!(preselect(&repos, None), Preselect::Listed(0));
        assert_eq!(preselect(&repos, Some("docs")), Preselect::Listed(1));
        assert_eq!(
            preselect(&repos, Some("git@h:o/docs.git")),
            Preselect::Listed(1)
        );
        assert_eq!(
            preselect(&repos, Some("/code/app/.git")),
            Preselect::Listed(0)
        );
        assert_eq!(
            preselect(&repos, Some("git@h:o/new.git")),
            Preselect::Pasted("git@h:o/new.git".into())
        );
        assert_eq!(preselect(&repos, Some("nope")), Preselect::Listed(0));
        assert_eq!(preselect(&[], Some("nope")), Preselect::Nothing);
        let twice = vec![
            repo(
                "hive",
                "git@github.com:hay-kot/hive.git",
                Some("/a/hive"),
                "local",
            ),
            repo(
                "hive",
                "git@github.com:hay-kot/hive.git",
                Some("/b/hive"),
                "box",
            ),
        ];
        assert_eq!(
            preselect(&twice, Some("Hay-Kot/Hive")),
            Preselect::Listed(0),
            "owner/repo, first match"
        );
        assert_eq!(
            preselect(&twice, Some("https://github.com/hay-kot/hive.git")),
            Preselect::Listed(0),
            "a remote in another form names the same repository"
        );
    }

    #[test]
    fn the_origin_adds_a_branch_for_a_remote_and_links_only_an_item_of_the_starting_machine() {
        let by_remote = json!({ "name": "x", "machine": "local", "remote": "git@h:o/app.git" });
        assert_eq!(
            with_origin(by_remote.clone(), "local", " fix/login ", Some("local/i-1")),
            json!({ "name": "x", "machine": "local", "remote": "git@h:o/app.git", "branch": "fix/login", "source_item": "local/i-1" })
        );
        assert_eq!(
            with_origin(by_remote.clone(), "box", "", Some("local/i-1")),
            by_remote,
            "an item of another machine is not linked; an empty branch is the default"
        );
        assert_eq!(
            with_origin(by_remote, "box", "", Some("box/i-1"))["source_item"],
            "box/i-1"
        );
        let by_path = json!({ "name": "x", "machine": "local", "path": "/code/app" });
        assert_eq!(
            with_origin(by_path.clone(), "local", "main", None),
            by_path,
            "a folder keeps its branch"
        );
    }

    struct Fake {
        created: Arc<Mutex<Vec<Value>>>,
        /// The machine of each `repo.list` call.
        asked: Arc<Mutex<Vec<String>>>,
        machines: Vec<Value>,
        taken: Vec<SessionRef>,
        fail: Option<Failure>,
        /// Each session `pin` was asked for.
        pinned: Arc<Mutex<Vec<String>>>,
        fail_pin: bool,
    }

    impl Fake {
        fn alone() -> Fake {
            Fake {
                created: Default::default(),
                asked: Default::default(),
                machines: Vec::new(),
                taken: Vec::new(),
                fail: None,
                pinned: Default::default(),
                fail_pin: false,
            }
        }

        fn with_box() -> Fake {
            Fake {
                machines: vec![json!({ "name": "box", "link": "connected" })],
                ..Fake::alone()
            }
        }
    }

    impl Backend for Fake {
        fn machines(&self) -> Vec<Value> {
            self.machines.clone()
        }
        fn repos(&self, machine: &str) -> Result<Vec<Repo>, Failure> {
            self.asked.lock().unwrap().push(machine.to_owned());
            Ok(match machine {
                "local" => vec![
                    repo("app", "", Some("/code/app"), "local"),
                    repo("docs", "", Some("/code/docs"), "local"),
                ],
                other => vec![
                    repo("app", "", Some("/srv/app"), other),
                    repo("api", "", Some("/srv/api"), other),
                ],
            })
        }
        fn sessions(&self) -> Result<Vec<SessionRef>, Failure> {
            Ok(self.taken.clone())
        }
        fn agents(&self, machine: &str) -> Result<Vec<Agent>, String> {
            Ok(match machine {
                "local" => vec![Agent {
                    name: "Claude".into(),
                    command: "claude".into(),
                    icon: Some(("icons/claude.svg".into(), false)),
                }],
                _ => vec![Agent {
                    name: "Codex".into(),
                    command: "codex".into(),
                    icon: None,
                }],
            })
        }
        fn workspaces(&self, machine: &str) -> Result<Vec<WorkspaceChoice>, Failure> {
            self.asked
                .lock()
                .unwrap()
                .push(format!("workspaces:{machine}"));
            let choice = |name: &str, problems: &[&str]| WorkspaceChoice {
                id: format!("{machine}/workspace/{name}"),
                machine: machine.into(),
                name: name.into(),
                path: format!("/ws/{name}"),
                problems: problems.iter().map(|p| p.to_string()).collect(),
            };
            Ok(match machine {
                "box" => Vec::new(),
                _ => vec![
                    choice("broken", &["manifest does not parse"]),
                    choice("homelab", &[]),
                    choice("gtm", &[]),
                ],
            })
        }
        fn create(&self, input: Value) -> Result<Value, Failure> {
            self.created.lock().unwrap().push(input);
            self.fail.clone().map_or(Ok(json!({ "id": "s-1" })), Err)
        }
        fn pin(&self, session: &str) -> Result<(), Failure> {
            self.pinned.lock().unwrap().push(session.to_owned());
            if self.fail_pin {
                Err(Failure {
                    message: "box went away".into(),
                    hint: String::new(),
                    op_id: None,
                })
            } else {
                Ok(())
            }
        }
    }

    struct Host(Entity<NewSession>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn open<'a>(
        cx: &'a mut TestAppContext,
        backend: Fake,
        machine: Option<&str>,
    ) -> (Entity<NewSession>, &'a mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let machine = machine.map(str::to_owned);
        let (host, cx) = cx.add_window_view(|window, cx| {
            Host(cx.new(|cx| NewSession::new(Arc::new(backend), None, machine, window, cx)))
        });
        cx.run_until_parked();
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        (dialog, cx)
    }

    fn machine_rows(
        dialog: &Entity<NewSession>,
        cx: &mut VisualTestContext,
    ) -> Vec<(String, bool, Option<String>)> {
        cx.read(|cx| {
            dialog
                .read(cx)
                .machine_items
                .iter()
                .map(|i| {
                    (
                        i.value.to_string(),
                        i.disabled,
                        i.note.as_ref().map(|n| n.to_string()),
                    )
                })
                .collect()
        })
    }

    fn repo_labels(dialog: &Entity<NewSession>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read(|cx| {
            dialog
                .read(cx)
                .repos
                .iter()
                .map(|r| format!("{}:{}", r.machine, r.path.clone().unwrap_or_default()))
                .collect()
        })
    }

    #[test]
    fn the_machine_rows_fade_a_link_that_is_not_connected_and_say_why() {
        let linked = vec![
            json!({ "name": "box", "link": "connected" }),
            json!({ "name": "vps", "link": "offline", "error": "ssh timed out" }),
            json!({ "name": "pi", "link": "needs_login" }),
            json!({ "name": "tmp", "link": "connected", "temporary": true }),
        ];
        let items = machine_items(&linked);
        let rows: Vec<(&str, bool, Option<&str>)> = items
            .iter()
            .map(|i| (i.value.as_ref(), i.disabled, i.note.as_deref()))
            .collect();
        assert_eq!(
            rows,
            [
                ("local", false, None),
                ("box", false, None),
                ("vps", true, Some("offline: ssh timed out")),
                ("pi", true, Some("needs login"))
            ]
        );
    }

    #[gpui::test]
    fn typing_picks_a_repo_and_the_secondary_enter_creates(cx: &mut TestAppContext) {
        struct Host(Entity<NewSession>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        cx.update(ktrlr_shell::init);
        let created = Arc::new(Mutex::new(Vec::new()));
        let backend = Fake {
            created: created.clone(),
            ..Fake::alone()
        };
        let (_host, cx) = cx.add_window_view(|window, cx| {
            Host(cx.new(|cx| NewSession::new(Arc::new(backend), None, None, window, cx)))
        });
        cx.run_until_parked();
        let secondary = if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        };

        cx.simulate_keystrokes("d");
        cx.simulate_input("ocs");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Fix the bug");
        cx.simulate_keystrokes(secondary);
        cx.run_until_parked();

        assert_eq!(
            *created.lock().unwrap(),
            vec![
                json!({ "name": "fix-the-bug", "machine": "local", "path": "/code/docs", "agent": "claude", "prompt": "Fix the bug" })
            ]
        );
    }

    #[gpui::test]
    fn a_prefilled_dialog_creates_on_the_items_branch_and_links_the_item(cx: &mut TestAppContext) {
        struct Remotes(Fake);
        impl Backend for Remotes {
            fn machines(&self) -> Vec<Value> {
                self.0.machines()
            }
            fn repos(&self, _: &str) -> Result<Vec<Repo>, Failure> {
                Ok(vec![
                    repo("app", "", Some("/code/app"), "local"),
                    repo(
                        "api",
                        "git@github.com:acme/api.git",
                        Some("/code/api"),
                        "local",
                    ),
                ])
            }
            fn sessions(&self) -> Result<Vec<SessionRef>, Failure> {
                self.0.sessions()
            }
            fn agents(&self, machine: &str) -> Result<Vec<Agent>, String> {
                self.0.agents(machine)
            }
            fn workspaces(&self, machine: &str) -> Result<Vec<WorkspaceChoice>, Failure> {
                self.0.workspaces(machine)
            }
            fn create(&self, input: Value) -> Result<Value, Failure> {
                self.0.create(input)
            }
            fn pin(&self, session: &str) -> Result<(), Failure> {
                self.0.pin(session)
            }
        }
        cx.update(ktrlr_shell::init);
        let created = Arc::new(Mutex::new(Vec::new()));
        let backend = Remotes(Fake {
            created: created.clone(),
            ..Fake::with_box()
        });
        let prefill = Prefill {
            repo: Some("https://github.com/acme/api.git".into()),
            name: "fix-login".into(),
            prompt: "Pull request acme/api #4: Fix login".into(),
            branch: Some("fix/login".into()),
            source_item: Some(("local/i-1a2b3c4d".into(), "acme/api #4".into())),
        };
        let (host, cx) = cx.add_window_view(|window, cx| {
            Host(cx.new(|cx| {
                NewSession::new(Arc::new(backend), None, Some("local".into()), window, cx)
                    .prefilled(prefill, window, cx)
            }))
        });
        cx.run_until_parked();
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        assert_eq!(
            cx.read(|cx| dialog.read(cx).chosen.as_ref().map(|r| r.label())),
            Some("acme/api".into()),
            "the listed checkout of the item's repository"
        );
        assert!(cx.read(|cx| dialog.read(cx).fields().contains(&super::Field::Branch)));
        assert_eq!(
            cx.read(|cx| dialog.read(cx).source_line()),
            Some("For acme/api #4".into())
        );

        dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
        cx.run_until_parked();
        let sent = created.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            (
                sent["remote"].as_str(),
                sent["branch"].as_str(),
                sent["source_item"].as_str(),
                sent["name"].as_str()
            ),
            (
                Some("git@github.com:acme/api.git"),
                Some("fix/login"),
                Some("local/i-1a2b3c4d"),
                Some("fix-login")
            )
        );
        assert_eq!(sent["prompt"], "Pull request acme/api #4: Fix login");

        dialog.update_in(cx, |d, window, cx| {
            d.machine_picked("box".into(), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| dialog.read(cx).source_line()),
            Some("For acme/api #4. Not linked to it: the item is on this computer.".into()),
            "the line says why before the create"
        );
    }

    #[gpui::test]
    fn with_one_machine_there_is_no_picker(cx: &mut TestAppContext) {
        let (dialog, cx) = open(cx, Fake::alone(), None);
        assert_eq!(machine_rows(&dialog, cx).len(), 1);
        assert!(cx.read(|cx| !dialog.read(cx).many_machines()
            && !dialog.read(cx).fields().contains(&super::Field::Machine)));
    }

    #[gpui::test]
    fn two_machines_show_a_picker_that_starts_on_this_computer(cx: &mut TestAppContext) {
        let (dialog, cx) = open(cx, Fake::with_box(), None);
        assert_eq!(
            machine_rows(&dialog, cx),
            [("local".into(), false, None), ("box".into(), false, None)]
        );
        assert!(cx.read(|cx| dialog.read(cx).many_machines()
            && dialog.read(cx).fields().first() == Some(&super::Field::Machine)));
        assert_eq!(
            cx.read(|cx| dialog
                .read(cx)
                .machines
                .read(cx)
                .selected()
                .map(|i| i.value.to_string()))
                .as_deref(),
            Some("local")
        );

        let (dialog, cx) = open(cx, Fake::with_box(), Some("box"));
        assert_eq!(
            cx.read(|cx| dialog
                .read(cx)
                .machines
                .read(cx)
                .selected()
                .map(|i| i.value.to_string()))
                .as_deref(),
            Some("box"),
            "opened from a box repo: box is the default"
        );
    }

    #[gpui::test]
    fn a_machine_that_is_not_connected_is_faded_and_cannot_be_the_default(cx: &mut TestAppContext) {
        let backend = Fake {
            machines: vec![
                json!({ "name": "box", "link": "connected" }),
                json!({ "name": "vps", "link": "offline", "error": "ssh timed out" }),
            ],
            ..Fake::alone()
        };
        let (dialog, cx) = open(cx, backend, Some("vps"));
        let rows = machine_rows(&dialog, cx);
        assert_eq!(
            rows[2],
            ("vps".into(), true, Some("offline: ssh timed out".into())),
            "listed, faded, with the reason"
        );
        assert_eq!(
            cx.read(|cx| dialog.read(cx).machine.clone()),
            "local",
            "an offline machine asked for falls back to this computer"
        );
        assert!(cx.read(|cx| {
            dialog
                .read(cx)
                .machines
                .read(cx)
                .selected()
                .is_some_and(|i| i.value.as_ref() == "local")
        }));
    }

    #[gpui::test]
    fn picking_a_machine_asks_it_for_repos_and_agents(cx: &mut TestAppContext) {
        let backend = Fake::with_box();
        let asked = backend.asked.clone();
        let (dialog, cx) = open(cx, backend, None);
        assert_eq!(
            repo_labels(&dialog, cx),
            ["local:/code/app", "local:/code/docs"]
        );
        assert_eq!(*asked.lock().unwrap(), ["local"]);

        dialog.update_in(cx, |d, window, cx| {
            d.machine_picked("box".into(), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(*asked.lock().unwrap(), ["local", "box"]);
        assert_eq!(
            repo_labels(&dialog, cx),
            ["box:/srv/app", "box:/srv/api"],
            "only box's own paths"
        );
        assert_eq!(
            cx.read(|cx| dialog
                .read(cx)
                .repo
                .read(cx)
                .selected()
                .map(|i| i.tip.clone()))
                .flatten()
                .as_deref(),
            Some("/srv/app")
        );
        assert_eq!(
            cx.read(|cx| dialog
                .read(cx)
                .agent
                .read(cx)
                .selected()
                .map(|a| a.value.to_string()))
                .as_deref(),
            Some("codex")
        );
        assert_eq!(
            cx.read(|cx| dialog
                .read(cx)
                .agent
                .read(cx)
                .selected()
                .map(|a| a.program_icon.clone())),
            Some(None),
            "an agent without a mark has none"
        );
    }

    #[gpui::test]
    fn agents_carry_their_program_mark(cx: &mut TestAppContext) {
        let (dialog, cx) = open(cx, Fake::with_box(), None);
        let icon = cx.read(|cx| {
            dialog
                .read(cx)
                .agent
                .read(cx)
                .selected()
                .and_then(|a| a.program_icon.clone())
        });
        assert_eq!(icon, Some(("icons/claude.svg".into(), false)));
    }

    #[gpui::test]
    fn create_sends_the_picked_machine_and_its_path(cx: &mut TestAppContext) {
        let backend = Fake::with_box();
        let created = backend.created.clone();
        let (dialog, cx) = open(cx, backend, None);
        dialog.update_in(cx, |d, window, cx| {
            d.machine_picked("box".into(), window, cx)
        });
        cx.run_until_parked();
        dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(
            *created.lock().unwrap(),
            vec![json!({ "name": "app", "machine": "box", "path": "/srv/app", "agent": "codex" })]
        );
    }

    #[gpui::test]
    fn a_failed_create_stays_in_the_dialog_plainly(cx: &mut TestAppContext) {
        let backend = Fake {
            fail: Some(Failure {
                message: "box is offline; nothing changed".into(),
                hint: "Reconnect box.".into(),
                op_id: None,
            }),
            ..Fake::with_box()
        };
        let (dialog, cx) = open(cx, backend, Some("box"));
        dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| dialog.read(cx).failure.clone())
                .map(|f| f.message)
                .as_deref(),
            Some("box is offline; nothing changed")
        );
        assert!(!cx.read(|cx| dialog.read(cx).creating));
    }

    #[gpui::test]
    fn a_create_the_machine_did_not_answer_retries_with_the_same_key_and_a_changed_one_does_not(
        cx: &mut TestAppContext,
    ) {
        let unanswered = Failure { message: "box did not answer in 15 s; the change may have applied. Retrying with the same op_id is safe".into(), hint: String::new(), op_id: Some("k-1".into()) };
        let backend = Fake {
            fail: Some(unanswered),
            ..Fake::with_box()
        };
        let created = backend.created.clone();
        let (dialog, cx) = open(cx, backend, Some("box"));
        dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| dialog.read(cx).failure.clone())
                .and_then(|f| f.op_id)
                .as_deref(),
            Some("k-1")
        );
        dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
        cx.run_until_parked();
        dialog.update_in(cx, |d, window, cx| {
            d.name
                .update(cx, |name, cx| name.set_value("other", window, cx))
        });
        dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
        cx.run_until_parked();
        let sent = created.lock().unwrap().clone();
        let keys: Vec<Option<&str>> = sent.iter().map(|input| input["op_id"].as_str()).collect();
        assert_eq!(keys, [None, Some("k-1"), None], "{sent:?}");
    }

    #[gpui::test]
    fn a_taken_name_blocks_only_on_the_machine_that_holds_it(cx: &mut TestAppContext) {
        let backend = Fake {
            taken: vec![SessionRef {
                machine: "local".into(),
                slug: "app".into(),
            }],
            ..Fake::with_box()
        };
        let (dialog, cx) = open(cx, backend, None);
        let check = |dialog: &Entity<NewSession>, cx: &mut VisualTestContext| {
            cx.read(|cx| dialog.read(cx).check(cx))
        };
        assert!(
            matches!(check(&dialog, cx), Check::Problem(p) if p.contains("already taken")),
            "app is taken here"
        );

        dialog.update_in(cx, |d, window, cx| {
            d.machine_picked("box".into(), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            check(&dialog, cx),
            Check::Ready,
            "box has no session named app"
        );
    }

    #[gpui::test]
    fn the_repo_popover_keeps_the_keyboard_in_its_search_until_esc(cx: &mut TestAppContext) {
        struct Host(Entity<NewSession>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        cx.update(ktrlr_shell::init);
        let backend = Fake::alone();
        let (host, cx) = cx.add_window_view(|window, cx| {
            Host(cx.new(|cx| NewSession::new(Arc::new(backend), None, None, window, cx)))
        });
        cx.run_until_parked();
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        let repo = cx.read(|cx| dialog.read(cx).repo.clone());
        let search_focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                repo.read(cx).has_focus(window, cx)
                    && !repo.read(cx).focus_handle().is_focused(window)
            })
        };
        let picked = |cx: &mut VisualTestContext| {
            cx.read(|cx| repo.read(cx).selected().map(|s| s.label.to_string()))
        };

        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert!(
            search_focused(cx),
            "opening by key puts the caret in the search"
        );
        cx.simulate_input("o");
        cx.run_until_parked();
        assert!(
            search_focused(cx),
            "the dialog does not take the keyboard back while the popover is open"
        );
        cx.simulate_keystrokes("down up enter");
        cx.run_until_parked();
        assert_eq!(
            picked(cx).as_deref(),
            Some("docs"),
            "typing filters and the arrows move"
        );
        assert!(
            cx.update(|window, cx| dialog
                .read(cx)
                .name
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)),
            "picking moves on to the name"
        );

        cx.simulate_keystrokes("shift-tab enter");
        cx.simulate_input("zzz");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| repo.read(cx).focus_handle().is_focused(window)),
            "Esc closes back to the select"
        );
        assert_eq!(picked(cx).as_deref(), Some("docs"));
    }

    #[gpui::test]
    fn the_chats_segment_lists_the_machines_workspaces_and_starts_on_the_first_usable_one(
        cx: &mut TestAppContext,
    ) {
        let backend = Fake::alone();
        let asked = backend.asked.clone();
        let (dialog, cx) = open(cx, backend, None);
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|a| a.starts_with("workspaces")),
            "nothing asks for workspaces until the Chats segment"
        );
        dialog.update_in(cx, |d, window, cx| d.set_mode(Mode::Chat, window, cx));
        cx.run_until_parked();
        let rows = cx.read(|cx| {
            dialog
                .read(cx)
                .workspace
                .read(cx)
                .selected()
                .map(|i| i.value.to_string())
        });
        assert_eq!(
            rows.as_deref(),
            Some("local/workspace/homelab"),
            "the broken one is skipped"
        );
        assert!(cx.read(
            |cx| dialog.read(cx).fields().contains(&super::Field::Workspace)
                && !dialog.read(cx).fields().contains(&super::Field::Repo)
        ));
    }

    #[gpui::test]
    fn a_machine_without_workspaces_says_why_instead_of_offering_a_fake_option(
        cx: &mut TestAppContext,
    ) {
        let (dialog, cx) = open(cx, Fake::with_box(), Some("box"));
        dialog.update_in(cx, |d, window, cx| d.set_mode(Mode::Chat, window, cx));
        cx.run_until_parked();
        let check = cx.read(|cx| dialog.read(cx).check(cx));
        assert!(
            matches!(&check, Check::Problem(p) if p.contains("box has no workspace")),
            "{check:?}"
        );
        assert!(cx.read(|cx| dialog.read(cx).workspace.read(cx).selected().is_none()));
    }

    #[gpui::test]
    fn a_chat_is_created_with_its_workspace_and_pinned_when_asked(cx: &mut TestAppContext) {
        let backend = Fake::alone();
        let (created, pinned) = (backend.created.clone(), backend.pinned.clone());
        let (dialog, cx) = open(cx, backend, None);
        dialog.update_in(cx, |d, window, cx| {
            d.set_mode(Mode::Chat, window, cx);
            d.pin = true;
        });
        cx.run_until_parked();
        dialog.update_in(cx, |d, window, cx| {
            d.prompt
                .update(cx, |p, cx| p.set_value("Check the DNS", window, cx))
        });
        dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(
            *created.lock().unwrap(),
            vec![
                json!({ "name": "check-the-dns", "machine": "local", "workspace": "local/workspace/homelab", "prompt": "Check the DNS" })
            ]
        );
        assert_eq!(*pinned.lock().unwrap(), ["s-1"]);
    }

    #[gpui::test]
    fn a_failed_pin_keeps_the_made_chat_and_a_retry_only_repeats_the_pin(cx: &mut TestAppContext) {
        let backend = Fake {
            fail_pin: true,
            ..Fake::alone()
        };
        let (created, pinned) = (backend.created.clone(), backend.pinned.clone());
        let (dialog, cx) = open(cx, backend, None);
        dialog.update_in(cx, |d, window, cx| {
            d.set_mode(Mode::Chat, window, cx);
            d.pin = true;
        });
        cx.run_until_parked();
        for _ in 0..2 {
            dialog.update_in(cx, |d, window, cx| d.submit(window, cx));
            cx.run_until_parked();
        }
        assert_eq!(created.lock().unwrap().len(), 1, "the chat is made once");
        assert_eq!(pinned.lock().unwrap().len(), 2);
        assert_eq!(
            cx.read(|cx| dialog.read(cx).failure.clone())
                .map(|f| f.message)
                .as_deref(),
            Some("box went away")
        );
    }

    #[gpui::test]
    fn the_workspace_arg_opens_on_chats_with_that_workspace_on_its_machine(
        cx: &mut TestAppContext,
    ) {
        cx.update(ktrlr_shell::init);
        let backend = Fake::with_box();
        let asked = backend.asked.clone();
        let (host, cx) = cx.add_window_view(|window, cx| {
            Host(cx.new(|cx| {
                NewSession::new(Arc::new(backend), None, None, window, cx).opened_on_chats(
                    Some("box/workspace/gtm".into()),
                    window,
                    cx,
                )
            }))
        });
        cx.run_until_parked();
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        assert_eq!(
            cx.read(|cx| (dialog.read(cx).mode, dialog.read(cx).machine.clone())),
            (Mode::Chat, "box".to_owned())
        );
        assert!(asked.lock().unwrap().contains(&"workspaces:box".to_owned()));
    }
}
