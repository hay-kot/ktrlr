//! The new-session dialog (`session.new`): a repository, a name, an agent and
//! a first prompt, sent to the ktrl daemon as `session.create`. The window
//! owns the entity and closes it on `NewSessionEvent`.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

use crate::ui::form::{error_band, form_field, text_area_field, text_field};
use crate::ui::{self, Button, ButtonKind, Dialog, Icon, Select, SelectEvent, SelectItem};

/// The machine every repository without another `machine` is on.
pub const LOCAL: &str = "local";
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
}

impl From<ktrlr_proto::RpcError> for Failure {
    fn from(e: ktrlr_proto::RpcError) -> Self {
        Failure { message: e.message, hint: e.data.hint }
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
            path: v["path"].as_str().filter(|p| !p.is_empty()).map(str::to_owned),
            pasted: false,
        })
    }

    pub fn pasted(text: &str) -> Repo {
        Repo { machine: LOCAL.into(), name: text.into(), remote: text.into(), path: None, pasted: true }
    }

    fn key(&self) -> String {
        if self.pasted { format!("{PASTED}{}", self.remote) } else { format!("{}\u{1f}{}\u{1f}{}", self.machine, self.remote, self.path.as_deref().unwrap_or_default()) }
    }

    /// owner/repo for a remote that has one, else the name `repo.list` gives.
    pub fn label(&self) -> String {
        owner_repo(&self.remote).unwrap_or_else(|| if self.name.is_empty() { self.remote.clone() } else { self.name.clone() })
    }

    fn base_name(&self) -> String {
        let name = if self.name.is_empty() { self.path.as_deref().unwrap_or(&self.remote) } else { &self.name };
        name.trim_end_matches('/').rsplit('/').next().unwrap_or_default().trim_end_matches(".git").to_owned()
    }

    /// A path exists only on its own machine; a remote can be cloned anywhere.
    fn unavailable_on(&self, machine: &str) -> bool {
        !self.pasted && self.remote.is_empty() && self.machine != machine
    }
}

fn owner_repo(remote: &str) -> Option<String> {
    let hosted = remote.contains("://") && !remote.starts_with("file:") || remote.split_once('@').is_some_and(|(_, rest)| rest.contains(':'));
    if !hosted {
        return None;
    }
    let trimmed = remote.trim_end_matches('/').trim_end_matches(".git");
    let parts: Vec<&str> = trimmed.rsplit(['/', ':']).take(2).collect();
    (parts.len() == 2 && parts.iter().all(|p| !p.is_empty() && !p.contains('@') && !p.contains('.'))).then(|| format!("{}/{}", parts[1], parts[0]))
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
}

/// Where the dialog's data comes from and where it goes. Every call blocks, so
/// the dialog runs them on the background executor. Tests supply their own.
pub trait Backend: Send + Sync + 'static {
    fn repos(&self) -> Result<Vec<Repo>, Failure>;
    fn sessions(&self) -> Result<Vec<SessionRef>, Failure>;
    /// The agents installed on `machine`, the one most picked first.
    fn agents(&self, machine: &str) -> Result<Vec<Agent>, String>;
    /// `session.create`; the session it made.
    fn create(&self, input: Value) -> Result<Value, Failure>;
}

pub struct DaemonBackend;

impl Backend for DaemonBackend {
    fn repos(&self) -> Result<Vec<Repo>, Failure> {
        let reply = crate::daemon::call("repo.list", json!({}))?;
        Ok(reply["repos"].as_array().map(|repos| repos.iter().filter_map(Repo::from_json).collect()).unwrap_or_default())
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
                            slug: s["slug"].as_str().filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| slugify(s["name"].as_str().unwrap_or_default())),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn agents(&self, machine: &str) -> Result<Vec<Agent>, String> {
        let on = (machine != LOCAL).then(|| machine.to_owned());
        let known = crate::mods::known_agents(on, crate::programs::startable())?;
        Ok(known
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["installed"] == true)
            .map(|a| Agent {
                name: a["name"].as_str().or(a["key"].as_str()).unwrap_or_default().to_owned(),
                command: a["run"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
            })
            .collect())
    }

    fn create(&self, input: Value) -> Result<Value, Failure> {
        Ok(crate::daemon::call("session.create", input)?)
    }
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
    let first_line = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let from_prompt = slugify(first_line);
    let name = if from_prompt.is_empty() { slugify(&repo.map(Repo::base_name).unwrap_or_default()) } else { from_prompt };
    name.chars().take(NAME_MAX).collect::<String>().trim_end_matches('-').to_owned()
}

fn name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("A session needs a name.".into());
    }
    let length = name.chars().count();
    if length > NAME_MAX {
        return Some(format!("{length} characters; the most is {NAME_MAX}."));
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | ':' | '/' | '-');
    (!name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(allowed)).then(|| "Use letters, digits, spaces and - _ : . / only.".into())
}

/// Whether an active or stopped session on `machine` already has this name's slug.
pub fn name_taken(sessions: &[SessionRef], machine: &str, name: &str) -> bool {
    let slug = slugify(name);
    sessions.iter().any(|s| s.machine == machine && s.slug == slug)
}

/// A remote or a path in the search box that no listed repository matches.
pub fn looks_like_remote(text: &str) -> bool {
    text.contains(['/', ':', '.']) && !text.contains(char::is_whitespace)
}

/// The rows for a repository search: the fuzzy matches, then a "Use <text>"
/// row for what looks like a remote no listed repository already is.
pub fn repo_rows(query: &str, items: &[SelectItem]) -> Vec<SelectItem> {
    let mut rows = ui::select::fuzzy_filter(query, items);
    let listed = items.iter().any(|i| i.label == query || i.keywords.iter().any(|k| k == query));
    if looks_like_remote(query) && !listed {
        rows.push(SelectItem::new(format!("{PASTED}{query}"), format!("Use {query}")).icon(Icon::GitBranch));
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
/// path or owner/repo), the copy on `machine` first, a pasted remote when it
/// names none, else the first listed.
pub fn preselect(repos: &[Repo], want: Option<&str>, machine: &str) -> Preselect {
    if let Some(want) = want.filter(|w| !w.is_empty()) {
        let bare = want.strip_suffix("/.git").unwrap_or(want);
        let names = |r: &Repo| [Some(r.name.as_str()), Some(r.remote.as_str()), r.path.as_deref()].into_iter().flatten().any(|v| !v.is_empty() && (v == want || v == bare)) || r.label().eq_ignore_ascii_case(want);
        let found = repos.iter().position(|r| names(r) && r.machine == machine).or_else(|| repos.iter().position(names));
        if let Some(i) = found {
            return Preselect::Listed(i);
        }
        if looks_like_remote(want) {
            return Preselect::Pasted(want.to_owned());
        }
    }
    if repos.is_empty() { Preselect::Nothing } else { Preselect::Listed(0) }
}

#[derive(Debug, PartialEq)]
pub enum Check {
    Ready,
    /// Not ready, and nothing to say yet: no repository, or no name.
    Incomplete,
    Problem(String),
}

pub fn check(repo: Option<&Repo>, machine: &str, name: &str, sessions: Option<&[SessionRef]>) -> Check {
    let Some(repo) = repo else { return Check::Incomplete };
    if repo.unavailable_on(machine) {
        return Check::Problem(format!("{} is only on {}. Pick a repository with a remote, or change the machine.", repo.label(), machine_label(&repo.machine)));
    }
    if name.is_empty() {
        return Check::Incomplete;
    }
    if let Some(problem) = name_problem(name) {
        return Check::Problem(problem);
    }
    if sessions.is_some_and(|s| name_taken(s, machine, name)) {
        return Check::Problem(format!("A session named \"{name}\" is already taken. Pick another name."));
    }
    Check::Ready
}

/// `session.create` params. A repository with no remote starts by path.
pub fn create_input(repo: &Repo, machine: &str, name: &str, agent: Option<&str>, prompt: &str) -> Value {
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

pub fn machine_label(machine: &str) -> &str {
    if machine == LOCAL { "This computer" } else { machine }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Repo,
    Machine,
    Name,
    Prompt,
    Agent,
}

#[derive(Clone, PartialEq)]
enum Load {
    Loading,
    Ready,
    Failed(String),
}

pub struct NewSession {
    backend: Arc<dyn Backend>,
    want: Option<String>,
    repos: Vec<Repo>,
    repos_load: Load,
    sessions: Option<Vec<SessionRef>>,
    agents_load: Load,
    machine: String,
    chosen: Option<Repo>,
    repo: Entity<Select>,
    machines: Entity<Select>,
    agent: Entity<Select>,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    creating: bool,
    failure: Option<Failure>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NewSessionEvent> for NewSession {}

impl NewSession {
    /// Starts loading from `backend` and puts the keyboard on the repository
    /// select. `want` preselects a repository and `machine` the machine (the
    /// `repo` and `machine` args of `session.new`).
    pub fn new(backend: Arc<dyn Backend>, want: Option<String>, machine: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let repo = cx.new(|cx| {
            let mut select = Select::new("ns-repo", window, cx);
            select.set_leading_icon(Some(Icon::GitBranch));
            select.set_placeholder("Loading repositories...", cx);
            select.searchable("Search repositories, or paste a remote", Some(Rc::new(repo_rows)), window, cx);
            select
        });
        let machines = cx.new(|cx| Select::new("ns-machine", window, cx));
        let agent = cx.new(|cx| {
            let mut select = Select::new("ns-agent", window, cx);
            select.set_placeholder("Checking installed agents...", cx);
            select.set_empty_text("No installed agents found: the session gets only shells.", cx);
            select
        });
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name the session"));
        let prompt = cx.new(|cx| TextareaState::new(window, cx).placeholder("Describe the task for the agent...").rows(6));
        let mut subscriptions = vec![
            cx.subscribe_in(&repo, window, |this, _, SelectEvent::Change(item), window, cx| this.repo_picked(item, window, cx)),
            cx.subscribe_in(&machines, window, |this, _, SelectEvent::Change(item), window, cx| this.machine_picked(item.value.to_string(), window, cx)),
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
            cx.subscribe_in(&prompt, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    this.failure = None;
                    this.refresh_name_placeholder(window, cx);
                }
            }),
        ];
        let weak = cx.entity().downgrade();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if weak.update(cx, |this, cx| this.on_keystroke(&event.keystroke, window, cx)).unwrap_or(false) {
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
            machine: machine.filter(|m| !m.is_empty()).unwrap_or_else(|| LOCAL.into()),
            chosen: None,
            repo,
            machines,
            agent,
            name,
            prompt,
            creating: false,
            failure: None,
            focus,
            _subscriptions: subscriptions,
        };
        dialog.load_all(window, cx);
        dialog
    }

    fn load<T: Send + 'static>(&self, window: &Window, cx: &mut Context<Self>, work: impl FnOnce(Arc<dyn Backend>) -> T + Send + 'static, done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static) {
        let backend = self.backend.clone();
        let fetch = cx.background_executor().spawn(async move { work(backend) });
        cx.spawn_in(window, async move |this, cx| {
            let result = fetch.await;
            this.update_in(cx, |this, window, cx| done(this, result, window, cx)).ok();
        })
        .detach();
    }

    fn load_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load(window, cx, |b| b.repos(), |this, result, window, cx| this.repos_loaded(result, window, cx));
        self.load_agents(window, cx);
        self.load(window, cx, |b| b.sessions(), |this, result, _, cx| {
            this.sessions = result.ok();
            cx.notify();
        });
    }

    fn repos_loaded(&mut self, result: Result<Vec<Repo>, Failure>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Ok(repos) => {
                self.repos = repos;
                self.repos_load = Load::Ready;
                self.chosen = match preselect(&self.repos, self.want.as_deref(), &self.machine) {
                    Preselect::Listed(i) => Some(self.repos[i].clone()),
                    Preselect::Pasted(text) => Some(Repo::pasted(&text)),
                    Preselect::Nothing => None,
                };
            }
            Err(failure) => self.repos_load = Load::Failed(failure.message),
        }
        self.sync_machines(cx);
        self.sync_repo_select(window, cx);
    }

    fn machine_picked(&mut self, machine: String, window: &mut Window, cx: &mut Context<Self>) {
        if machine == self.machine {
            return;
        }
        self.machine = machine;
        self.failure = None;
        self.sync_repo_select(window, cx);
        self.load_agents(window, cx);
    }

    /// The agent list is the chosen machine's: what is installed here says nothing about another machine.
    fn load_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agents_load = Load::Loading;
        let machine = self.machine.clone();
        let asked = machine.clone();
        self.load(window, cx, move |b| b.agents(&asked), move |this, result, window, cx| {
            if this.machine == machine {
                this.agents_loaded(result, window, cx);
            }
        });
    }

    fn agents_loaded(&mut self, result: Result<Vec<Agent>, String>, _: &mut Window, cx: &mut Context<Self>) {
        let (items, load) = match result {
            Ok(agents) => (agents.into_iter().map(|a| SelectItem::new(a.command, a.name)).collect::<Vec<_>>(), Load::Ready),
            Err(message) => (Vec::new(), Load::Failed(message)),
        };
        self.agent.update(cx, |select, cx| {
            select.set_selected(items.first().cloned(), cx);
            select.set_placeholder(if matches!(load, Load::Failed(_)) { "Could not check installed agents" } else { "No installed agents" }, cx);
            select.set_items(items, cx);
        });
        self.agents_load = load;
        cx.notify();
    }

    fn machine_names(&self) -> Vec<String> {
        let mut names = vec![LOCAL.to_owned()];
        // The machine asked for is offered even before it lists a repository.
        for machine in self.repos.iter().map(|r| &r.machine).chain([&self.machine]) {
            if !names.contains(machine) {
                names.push(machine.clone());
            }
        }
        names
    }

    fn sync_machines(&mut self, cx: &mut Context<Self>) {
        let items: Vec<SelectItem> = self.machine_names().iter().map(|m| SelectItem::new(m.clone(), machine_label(m).to_owned())).collect();
        let selected = items.iter().find(|i| i.value == self.machine).cloned();
        self.machines.update(cx, |select, cx| {
            select.set_items(items, cx);
            select.set_selected(selected, cx);
        });
    }

    fn repo_item(&self, repo: &Repo) -> SelectItem {
        let mut item = SelectItem::new(repo.key(), repo.label()).icon(Icon::GitBranch).keywords([repo.name.clone(), repo.remote.clone(), repo.path.clone().unwrap_or_default()].into_iter().filter(|k| !k.is_empty()));
        if let Some(detail) = repo.path.clone().or_else(|| Some(repo.remote.clone()).filter(|r| !r.is_empty())).filter(|d| *d != repo.label()) {
            item = item.detail(detail);
        }
        if repo.unavailable_on(&self.machine) {
            item.disabled(format!("only on {}", machine_label(&repo.machine)))
        } else {
            item
        }
    }

    /// Pushes the repositories and the chosen one into the select, and the
    /// default name into the name field.
    fn sync_repo_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<SelectItem> = self.repos.iter().map(|r| self.repo_item(r)).collect();
        let selected = self.chosen.as_ref().map(|r| self.repo_item(r));
        let placeholder = match &self.repos_load {
            Load::Loading => "Loading repositories...",
            Load::Failed(_) => "Paste a remote to start",
            Load::Ready => "Pick a repository",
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
            None => self.repos.iter().find(|r| r.key() == item.value.as_ref()).cloned(),
        };
        self.failure = None;
        self.refresh_name_placeholder(window, cx);
        let next = self.name.clone();
        next.update(cx, |s, cx| s.focus(window, cx));
    }

    fn default_name(&self, cx: &App) -> String {
        default_name(self.chosen.as_ref(), &self.prompt.read(cx).value())
    }

    fn refresh_name_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.default_name(cx);
        let text = if text.is_empty() { "Name the session".to_owned() } else { text };
        self.name.update(cx, |s, cx| s.set_placeholder(text, window, cx));
        cx.notify();
    }

    fn effective_name(&self, cx: &App) -> String {
        let typed = self.name.read(cx).value().trim().to_owned();
        if typed.is_empty() { self.default_name(cx) } else { typed }
    }

    fn check(&self, cx: &App) -> Check {
        check(self.chosen.as_ref(), &self.machine, &self.effective_name(cx), self.sessions.as_deref())
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating || self.check(cx) != Check::Ready {
            return;
        }
        let Some(repo) = self.chosen.clone() else { return };
        let agent = self.agent.read(cx).selected().map(|a| a.value.to_string());
        let input = create_input(&repo, &self.machine, &self.effective_name(cx), agent.as_deref(), &self.prompt.read(cx).value());
        self.creating = true;
        self.failure = None;
        cx.notify();
        self.load(window, cx, move |b| b.create(input), |this, result, _, cx| {
            this.creating = false;
            match result {
                Ok(session) => cx.emit(NewSessionEvent::Created(session["id"].as_str().map(str::to_owned))),
                Err(failure) => this.failure = Some(failure),
            }
            cx.notify();
        });
    }

    fn fields(&self) -> Vec<Field> {
        let mut fields = vec![Field::Repo];
        if self.machine_names().len() > 1 {
            fields.push(Field::Machine);
        }
        fields.extend([Field::Name, Field::Prompt, Field::Agent]);
        fields
    }

    fn focused_field(&self, window: &Window, cx: &App) -> Option<Field> {
        self.fields().into_iter().find(|f| match f {
            Field::Repo => self.repo.read(cx).has_focus(window, cx),
            Field::Machine => self.machines.read(cx).has_focus(window, cx),
            Field::Agent => self.agent.read(cx).has_focus(window, cx),
            Field::Name => self.name.read(cx).focus_handle(cx).is_focused(window),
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
            Field::Machine => self.machines.read(cx).focus_handle().clone(),
            Field::Agent => self.agent.read(cx).focus_handle().clone(),
            Field::Name => self.name.read(cx).focus_handle(cx),
            Field::Prompt => self.prompt.read(cx).focus_handle(cx),
        };
        handle.focus(window, cx);
    }

    fn move_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        for select in [&self.repo, &self.machines, &self.agent] {
            select.update(cx, |s, cx| s.close(window, cx));
        }
        let fields = self.fields();
        let target = match self.focused_field(window, cx).and_then(|f| fields.iter().position(|x| *x == f)) {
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
    fn on_keystroke(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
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
            _ => {}
        }
        for select in [self.repo.clone(), self.machines.clone(), self.agent.clone()] {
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

impl Render for NewSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.holds_focus(window, cx) {
            self.focus_field(Field::Repo, window, cx);
        }
        self.name.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        self.prompt.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
        let prompt_focused = self.prompt.read(cx).focus_handle(cx).is_focused(window);
        let check = self.check(cx);
        let band = match (&self.failure, &check) {
            (Some(failure), _) => Some(error_band(failure.message.clone(), Some(failure.hint.clone().into()))),
            (None, Check::Problem(problem)) => Some(error_band(problem.clone(), None)),
            _ => None,
        };
        let label = if self.creating {
            "Creating…"
        } else if self.failure.is_some() {
            "Try again"
        } else {
            "Create session"
        };
        let keys = if cfg!(target_os = "macos") { "⌘↵" } else { "Ctrl↵" };
        let many_machines = self.machine_names().len() > 1;
        div().id("new-session").absolute().inset_0().track_focus(&self.focus).child(
            Dialog::new("new-session-panel", "New session", Icon::Play)
                .trailing(ui::segmented().child(ui::icon_segment("ns-code", Icon::Code, "Code", true, false)).child(ui::icon_segment("ns-chats", Icon::Chat, "Chats", false, true)))
                .child(form_field("Repository", false, self.repo.clone()))
                .when(many_machines, |d| d.child(form_field("Machine", false, self.machines.clone())))
                .child(text_field("Session name", false, &self.name, name_focused))
                .child(text_area_field("Prompt", true, &self.prompt, prompt_focused, 150.0))
                .child(form_field("Agent", true, self.agent.clone()))
                .error(band)
                .actions(
                    Button::new("ns-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(NewSessionEvent::Close))),
                    Button::new("ns-create", label, ButtonKind::Primary).kbd(keys).grow().disabled(self.creating || check != Check::Ready).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                )
                .on_dismiss({
                    let this = cx.entity().downgrade();
                    move |_, cx| {
                        this.update(cx, |_, cx| cx.emit(NewSessionEvent::Close)).ok();
                    }
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Agent, Backend, Check, Failure, NewSession, Preselect, Repo, SessionRef, check, create_input, default_name, looks_like_remote, name_taken, preselect, repo_rows, slugify};
    use crate::ui::SelectItem;
    use gpui::{AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn repo(name: &str, remote: &str, path: Option<&str>, machine: &str) -> Repo {
        Repo { machine: machine.into(), name: name.into(), remote: remote.into(), path: path.map(str::to_owned), pasted: false }
    }

    #[test]
    fn the_name_defaults_to_the_prompts_first_line_else_the_repo() {
        let app = repo("owner/app.git", "", None, "local");
        assert_eq!(default_name(Some(&app), ""), "app");
        assert_eq!(default_name(Some(&app), "\n  Fix the Menu bar!\nmore"), "fix-the-menu-bar");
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
        assert_eq!(Repo::from_json(&json!({ "name": "app", "path": "/code/app" })), None);
        assert_eq!(Repo::from_json(&json!({ "name": "app", "path": "/code/app", "machine": "" })), None);
        assert_eq!(Repo::from_json(&json!({ "name": "app", "path": "/code/app", "machine": "box" })), Some(repo("app", "", Some("/code/app"), "box")));
    }

    #[test]
    fn a_name_is_taken_only_on_its_own_machine() {
        let sessions = vec![SessionRef { machine: "local".into(), slug: "fix-it".into() }];
        assert!(name_taken(&sessions, "local", "Fix it"));
        assert!(!name_taken(&sessions, "other", "Fix it"));
    }

    #[test]
    fn check_says_what_blocks_creating() {
        let listed = repo("app", "", Some("/code/app"), "local");
        let sessions = [SessionRef { machine: "local".into(), slug: "app".into() }];
        assert_eq!(check(None, "local", "app", None), Check::Incomplete);
        assert_eq!(check(Some(&listed), "local", "", None), Check::Incomplete);
        assert_eq!(check(Some(&listed), "local", "app", None), Check::Ready);
        assert!(matches!(check(Some(&listed), "local", "app", Some(&sessions)), Check::Problem(p) if p.contains("already taken")));
        assert!(matches!(check(Some(&listed), "local", "-bad", None), Check::Problem(_)));
        let elsewhere = repo("app", "", Some("/code/app"), "box");
        assert!(matches!(check(Some(&elsewhere), "local", "app", None), Check::Problem(p) if p.contains("only on box")));
        assert_eq!(check(Some(&repo("app", "git@h:o/app.git", None, "box")), "local", "app", None), Check::Ready);
    }

    #[test]
    fn search_adds_a_use_row_for_an_unlisted_remote_only() {
        let items = vec![SelectItem::new("a", "app").keywords(["git@github.com:me/app.git"])];
        let rows = repo_rows("git@github.com:me/other.git", &items);
        assert_eq!(rows.last().map(|r| (r.value.as_ref(), r.label.as_ref())), Some(("use:git@github.com:me/other.git", "Use git@github.com:me/other.git")));
        assert!(repo_rows("git@github.com:me/app.git", &items).iter().all(|r| !r.value.starts_with("use:")));
        assert!(repo_rows("ap", &items).iter().all(|r| !r.value.starts_with("use:")));
        assert!(!looks_like_remote("two words/x"));
    }

    #[test]
    fn create_input_uses_the_remote_or_else_the_path() {
        let by_path = repo("app", "", Some("/code/app"), "local");
        assert_eq!(create_input(&by_path, "local", "app", Some("claude --x"), "  do it \n"), json!({ "name": "app", "machine": "local", "path": "/code/app", "agent": "claude --x", "prompt": "do it" }));
        let by_remote = repo("app", "git@h:o/app.git", Some("/code/app"), "local");
        assert_eq!(create_input(&by_remote, "box", "app", None, " "), json!({ "name": "app", "machine": "box", "remote": "git@h:o/app.git" }));
    }

    #[test]
    fn labels_show_owner_and_repo_when_the_remote_has_them() {
        assert_eq!(repo("x", "git@github.com:hay-kot/ktrlr.git", None, "local").label(), "hay-kot/ktrlr");
        assert_eq!(repo("x", "https://github.com/hay-kot/ktrlr", None, "local").label(), "hay-kot/ktrlr");
        assert_eq!(repo("app", "/var/origins/app.git", None, "local").label(), "app");
    }

    #[test]
    fn the_repo_arg_preselects_by_name_remote_or_path() {
        let repos = vec![repo("app", "", Some("/code/app"), "local"), repo("docs", "git@h:o/docs.git", Some("/code/docs"), "local")];
        assert_eq!(preselect(&repos, None, "local"), Preselect::Listed(0));
        assert_eq!(preselect(&repos, Some("docs"), "local"), Preselect::Listed(1));
        assert_eq!(preselect(&repos, Some("git@h:o/docs.git"), "local"), Preselect::Listed(1));
        assert_eq!(preselect(&repos, Some("/code/app/.git"), "local"), Preselect::Listed(0));
        assert_eq!(preselect(&repos, Some("git@h:o/new.git"), "local"), Preselect::Pasted("git@h:o/new.git".into()));
        assert_eq!(preselect(&repos, Some("nope"), "local"), Preselect::Listed(0));
        assert_eq!(preselect(&[], Some("nope"), "local"), Preselect::Nothing);
        let twice = vec![repo("hive", "git@github.com:hay-kot/hive.git", Some("/a/hive"), "local"), repo("hive", "git@github.com:hay-kot/hive.git", Some("/b/hive"), "box")];
        assert_eq!(preselect(&twice, Some("Hay-Kot/Hive"), "box"), Preselect::Listed(1), "owner/repo, on the machine asked for");
        assert_eq!(preselect(&twice, Some("hive"), "local"), Preselect::Listed(0));
    }

    struct Fake {
        created: Arc<Mutex<Vec<Value>>>,
    }

    impl Backend for Fake {
        fn repos(&self) -> Result<Vec<Repo>, Failure> {
            Ok(vec![repo("app", "", Some("/code/app"), "local"), repo("docs", "", Some("/code/docs"), "local")])
        }
        fn sessions(&self) -> Result<Vec<SessionRef>, Failure> {
            Ok(Vec::new())
        }
        fn agents(&self, machine: &str) -> Result<Vec<Agent>, String> {
            Ok(match machine {
                "local" => vec![Agent { name: "Claude".into(), command: "claude".into() }],
                _ => vec![Agent { name: "Codex".into(), command: "codex".into() }],
            })
        }
        fn create(&self, input: Value) -> Result<Value, Failure> {
            self.created.lock().unwrap().push(input);
            Ok(json!({ "id": "s-1" }))
        }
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
        let backend = Arc::new(Fake { created: created.clone() });
        let (_host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| NewSession::new(backend, None, None, window, cx))));
        cx.run_until_parked();
        let secondary = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };

        cx.simulate_keystrokes("d");
        cx.simulate_input("ocs");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Fix the bug");
        cx.simulate_keystrokes(secondary);
        cx.run_until_parked();

        assert_eq!(*created.lock().unwrap(), vec![json!({ "name": "fix-the-bug", "machine": "local", "path": "/code/docs", "agent": "claude", "prompt": "Fix the bug" })]);
    }

    #[gpui::test]
    fn picking_a_machine_lists_that_machines_agents(cx: &mut TestAppContext) {
        struct Host(Entity<NewSession>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        cx.update(ktrlr_shell::init);
        let backend = Arc::new(Fake { created: Arc::new(Mutex::new(Vec::new())) });
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| NewSession::new(backend, None, None, window, cx))));
        cx.run_until_parked();
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        let agent = |cx: &mut VisualTestContext| cx.read(|cx| dialog.read(cx).agent.read(cx).selected().map(|a| a.value.to_string()));
        assert_eq!(agent(cx).as_deref(), Some("claude"));

        dialog.update_in(cx, |d, window, cx| d.machine_picked("box".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(agent(cx).as_deref(), Some("codex"));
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
        let backend = Arc::new(Fake { created: Arc::new(Mutex::new(Vec::new())) });
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| NewSession::new(backend, None, None, window, cx))));
        cx.run_until_parked();
        let dialog = cx.read(|cx| host.read(cx).0.clone());
        let repo = cx.read(|cx| dialog.read(cx).repo.clone());
        let search_focused = |cx: &mut VisualTestContext| cx.update(|window, cx| repo.read(cx).has_focus(window, cx) && !repo.read(cx).focus_handle().is_focused(window));
        let picked = |cx: &mut VisualTestContext| cx.read(|cx| repo.read(cx).selected().map(|s| s.label.to_string()));

        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert!(search_focused(cx), "opening by key puts the caret in the search");
        cx.simulate_input("o");
        cx.run_until_parked();
        assert!(search_focused(cx), "the dialog does not take the keyboard back while the popover is open");
        cx.simulate_keystrokes("down up enter");
        cx.run_until_parked();
        assert_eq!(picked(cx).as_deref(), Some("docs"), "typing filters and the arrows move");
        assert!(cx.update(|window, cx| dialog.read(cx).name.read(cx).focus_handle(cx).is_focused(window)), "picking moves on to the name");

        cx.simulate_keystrokes("shift-tab enter");
        cx.simulate_input("zzz");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.update(|window, cx| repo.read(cx).focus_handle().is_focused(window)), "Esc closes back to the select");
        assert_eq!(picked(cx).as_deref(), Some("docs"));
    }
}
