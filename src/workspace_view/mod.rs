//! The workspace editor as a pane (`{ "view": "workspace", "props": { "workspace": id } }`):
//! an agent workspace's name, command, MCP servers, skill packages and context,
//! saved through `workspace.update`. With `props.machine` and no workspace it
//! makes one (`workspace.create`), or with `props.existing` registers a folder
//! (`workspace.add`), and then shows the new workspace. The daemon owns
//! everything; the view only reads and writes through `Backend`. The window
//! owns the Delete flow, since it asks first and closes panes.

mod data;
mod schedules;
pub mod strings;
mod timing;

use schedules::ScheduleEdit;

use crate::ui::tokens;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

/// The params key of an idempotent write (the daemon's `op_ids::KEY`).
const KEY_PARAM: &str = "op_id";
/// The op behind a schedule's switch on its machine.
const SWITCH_OP: &str = "plugin_job.set";

/// The machine of a workspace id (`<machine>/workspace/<key>`).
fn machine_of(workspace: &str) -> &str {
    workspace.split('/').next().unwrap_or(workspace)
}

pub use data::{Backend, DaemonBackend, Detail, Form, Library, NoDaemon, Schedule};

use crate::daemon::LOCAL_MACHINE;
use crate::new_session::{Failure, machine_items};
use crate::plugin_picker::{PluginPickEvent, PluginPicker, own_plugins};
use crate::settings::{self, color as c, z};
use crate::ui::form::{error_band, form_field, text_area_field, text_field};
use crate::ui::form_section::{self, Columns, Section};
use crate::ui::{self, Button, ButtonKind, Icon, Select, SelectEvent, SelectItem};
use ktrlr_proto::slug::slugify;

pub const VIEW: &str = "workspace";

/// What the view tells the window.
pub enum WorkspaceViewEvent {
    /// The workspace at `id` is called `name`: a create made it, or a save renamed it.
    Changed { id: String, name: String },
    /// The Delete button: the window asks first.
    Delete(String),
    /// A create went out with this plugin (None: loose) on `machine`, which the window keeps as that machine's next default.
    PluginUsed { machine: String, plugin: Option<String> },
    /// One of the workspace's chats, picked from its Chats row: the window shows it.
    OpenChat(String),
    /// New chat: the window starts one in the workspace.
    NewChat(String),
    /// The plugin chip in the header: the window opens the plugin's Settings page on `machine`.
    OpenPlugin { machine: String, plugin: String },
}

impl EventEmitter<WorkspaceViewEvent> for WorkspaceView {}

/// What a pane's props ask the view to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Edit(String),
    Create { machine: Option<String>, existing: bool },
}

impl Target {
    pub fn from_props(props: &Value) -> Target {
        match props["workspace"].as_str().filter(|w| !w.is_empty()) {
            Some(id) => Target::Edit(id.to_owned()),
            None => Target::Create { machine: props["machine"].as_str().filter(|m| !m.is_empty()).map(str::to_owned), existing: props["existing"] == true },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Edit,
    Create,
    Add,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Machine,
    Plugin,
    Dir,
    Path,
    Name,
    Preset,
    Command,
    /// The filter over the MCP and skill lists.
    Filter,
    /// The switch of a checklist row, by its place in the list.
    Toggle(Pick, usize),
    Context,
}

/// What a form list has from the daemon; the list itself lives in its select.
type Load = crate::ui::Load<()>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Pick {
    Mcp,
    Skill,
}

/// One row of a checklist.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub id: String,
    pub detail: String,
    pub checked: bool,
    /// Checked in the manifest, but this machine has no such entry.
    pub missing: bool,
}

/// The library's entries, then what the workspace names that the machine lacks, so nothing it asks for is hidden.
pub fn checks(options: &[(String, String)], selected: &[String], missing: &[String]) -> Vec<Check> {
    let row = |id: &str, detail: &str, missing: bool| Check { id: id.to_owned(), detail: detail.to_owned(), checked: selected.iter().any(|s| s == id), missing };
    options.iter().map(|(id, detail)| row(id, detail, false)).chain(missing.iter().filter(|m| options.iter().all(|(id, _)| id != *m)).map(|id| row(id, "", true))).collect()
}

pub struct WorkspaceView {
    backend: Arc<dyn Backend>,
    mode: Mode,
    id: Option<String>,
    machine: String,
    machine_items: Vec<SelectItem>,
    detail: Option<Detail>,
    library: Library,
    load: Load,
    library_load: Load,
    mcps: Vec<String>,
    skills: Vec<String>,
    machines: Entity<Select>,
    plugin: Entity<PluginPicker>,
    /// The plugin last chosen for each machine, from the window.
    remembered_plugins: BTreeMap<String, String>,
    plugins_load: Load,
    /// Every machine's own plugins, as `plugin.list` gave them: (machine, name).
    plugin_rows: Vec<(String, String)>,
    preset: Entity<Select>,
    dir: Entity<InputState>,
    path: Entity<InputState>,
    name: Entity<InputState>,
    command: Entity<TextareaState>,
    /// The command editor shows: the person asked, or the command is no preset's.
    command_open: bool,
    tool_filter: Entity<InputState>,
    /// The filter's text, lowercased, kept so the row lists need no context to read it.
    tool_query: String,
    context: Entity<TextareaState>,
    busy: bool,
    failure: Option<Failure>,
    /// A write the machine did not answer, as sent without its key, and the key: sending the same write again repeats
    /// the key, so a write that did apply is not done twice or refused (t-5bu7d5ay).
    unanswered: Option<(Value, String)>,
    /// The same for a schedule action: its op, its input without the key, and the key.
    schedule_unanswered: Option<(String, Value, String)>,
    schedule_edits: Vec<ScheduleEdit>,
    /// A schedule `workspace.open` asked to show unfolded, held until the manifest's schedules load.
    schedule_to_open: Option<String>,
    /// The schedule to scroll to on the next paint, once its row has a place on screen.
    reveal_schedule: std::rc::Rc<std::cell::Cell<Option<u64>>>,
    next_schedule_key: u64,
    schedules: Vec<Schedule>,
    schedules_load: Load,
    /// Schedules with an action in flight: their buttons wait.
    schedules_acting: BTreeSet<String>,
    /// The daemon's change count for this workspace's schedules at the last fetch.
    schedule_changes_seen: u64,
    scroll: ScrollHandle,
    /// The form's width, which decides whether its sections stack.
    columns: Columns,
    /// The checklist switches' focus handles, by list and entry, made as rows first show.
    toggle_focus: RefCell<HashMap<(Pick, String), FocusHandle>>,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceView {
    pub fn new(backend: Arc<dyn Backend>, target: Target, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let machines = cx.new(|cx| Select::new("ws-machine", window, cx));
        let plugin = cx.new(|cx| PluginPicker::new("ws-plugin", LOCAL_MACHINE, window, cx));
        let preset = cx.new(|cx| {
            let mut select = Select::new("ws-preset", window, cx);
            select.set_placeholder("Loading\u{2026}", cx);
            select
        });
        let dir = cx.new(|cx| InputState::new(window, cx).placeholder("Named after the workspace"));
        let path = cx.new(|cx| InputState::new(window, cx).placeholder(strings::PATH_PLACEHOLDER));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name the workspace"));
        let command = cx.new(|cx| TextareaState::new(window, cx).placeholder("The agent command, for example claude").rows(6));
        let tool_filter = cx.new(|cx| InputState::new(window, cx).placeholder(strings::FILTER_TOOLS));
        let context = cx.new(|cx| TextareaState::new(window, cx).placeholder("Standing instructions for the agent. They become its AGENTS.md.").rows(8));
        let changed = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| {
            if let InputEvent::Change = event {
                this.failure = None;
                cx.notify();
            }
        };
        let mut subscriptions = vec![
            cx.subscribe_in(&machines, window, |this, _, SelectEvent::Change(item), window, cx| this.machine_picked(item.value.to_string(), window, cx)),
            cx.subscribe_in(&plugin, window, |this, _, PluginPickEvent::New { machine, name, title }, window, cx| this.make_plugin(machine.clone(), name.clone(), title.clone(), window, cx)),
            cx.subscribe_in(&preset, window, |this, _, SelectEvent::Change(item), window, cx| this.preset_picked(item, window, cx)),
            cx.subscribe_in(&dir, window, move |this, _, event: &InputEvent, _, cx| changed(this, event, cx)),
            cx.subscribe_in(&path, window, move |this, _, event: &InputEvent, _, cx| changed(this, event, cx)),
            cx.subscribe_in(&name, window, move |this, _, event: &InputEvent, _, cx| changed(this, event, cx)),
            cx.subscribe_in(&context, window, move |this, _, event: &InputEvent, _, cx| changed(this, event, cx)),
            cx.subscribe_in(&tool_filter, window, |this, state, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.tool_query = state.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
            }),
            cx.subscribe_in(&command, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.failure = None;
                    this.sync_preset(cx);
                    cx.notify();
                }
            }),
        ];
        let weak = cx.entity().downgrade();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if weak.update(cx, |this, cx| this.on_keystroke(&event.keystroke, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        }));
        let (mode, id, machine) = match target {
            Target::Edit(id) => (Mode::Edit, Some(id), LOCAL_MACHINE.to_owned()),
            Target::Create { machine, existing } => (if existing { Mode::Add } else { Mode::Create }, None, machine.unwrap_or_else(|| LOCAL_MACHINE.to_owned())),
        };
        let mut view = WorkspaceView {
            backend,
            mode,
            id,
            machine,
            machine_items: Vec::new(),
            detail: None,
            library: Library::default(),
            load: if mode == Mode::Edit { Load::Loading } else { Load::Ready(()) },
            library_load: Load::Loading,
            mcps: Vec::new(),
            skills: Vec::new(),
            machines,
            plugin,
            remembered_plugins: BTreeMap::new(),
            plugins_load: Load::Loading,
            plugin_rows: Vec::new(),
            preset,
            dir,
            path,
            name,
            command,
            command_open: false,
            tool_filter,
            tool_query: String::new(),
            context,
            busy: false,
            failure: None,
            unanswered: None,
            schedule_unanswered: None,
            schedule_edits: Vec::new(),
            schedule_to_open: None,
            reveal_schedule: Default::default(),
            next_schedule_key: 0,
            schedules: Vec::new(),
            schedules_load: Load::Loading,
            schedules_acting: BTreeSet::new(),
            schedule_changes_seen: 0,
            scroll: ScrollHandle::new(),
            columns: Columns::default(),
            toggle_focus: RefCell::default(),
            _subscriptions: subscriptions,
        };
        crate::daemon::watch_view_in(window, cx, |this, window, cx| this.on_daemon_news(window, cx)).detach();
        if mode == Mode::Edit {
            view.load_detail(window, cx);
        } else {
            view.sync_machines(cx);
            // A machine that cannot take a workspace is no default: the form opens on this computer.
            if view.machine_items.iter().any(|i| i.value == view.machine && i.disabled) {
                view.machine = LOCAL_MACHINE.to_owned();
                view.sync_machines_selection(cx);
            }
            view.plugin.update(cx, |p, cx| p.set_machine(&view.machine, cx));
            view.load_library(window, cx);
            view.load_plugins(window, cx);
        }
        view
    }

    /// The plugin last chosen for each machine, which the Plugin picker starts on.
    pub fn set_remembered_plugins(&mut self, remembered: BTreeMap<String, String>, cx: &mut Context<Self>) {
        self.remembered_plugins = remembered.clone();
        let plugins = self.plugin_rows.clone();
        self.plugin.update(cx, |p, cx| p.set_plugins(plugins, remembered, cx));
    }

    /// Every machine's own plugins, read once: the picker shows the chosen machine's.
    fn load_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.plugins_load = Load::Loading;
        self.load(
            window,
            cx,
            |b| b.plugins(),
            |this, result, _, cx| {
                match result {
                    Ok(list) => {
                        this.plugin_rows = own_plugins(&list);
                        this.plugins_load = Load::Ready(());
                        let (rows, remembered) = (this.plugin_rows.clone(), this.remembered_plugins.clone());
                        this.plugin.update(cx, |p, cx| p.set_plugins(rows, remembered, cx));
                    }
                    Err(failure) => this.plugins_load = Load::Failed(failure.message.into()),
                }
                cx.notify();
            },
        );
    }

    /// The picker's "New plugin..." row: `plugin.new` on the machine, then the picker lists and chooses it.
    fn make_plugin(&mut self, machine: String, name: String, title: String, window: &mut Window, cx: &mut Context<Self>) {
        self.failure = None;
        let input = json!({ "machine": machine, "name": name, "title": title });
        self.load(
            window,
            cx,
            move |b| b.new_plugin(input),
            move |this, result, window, cx| {
                match result {
                    Ok(row) => {
                        let name = row["name"].as_str().unwrap_or(&name).to_owned();
                        this.plugin.update(cx, |p, cx| p.made(&machine, &name, window, cx));
                        this.plugin_rows.push((machine, name));
                    }
                    Err(failure) => {
                        this.plugin.update(cx, |p, cx| p.failed(cx));
                        this.failure = Some(failure);
                    }
                }
                cx.notify();
            },
        );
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
            this.update_in(cx, |this, window, cx| done(this, result, window, cx)).ok();
        })
        .detach();
    }

    fn load_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.id.clone() else { return };
        self.load = Load::Loading;
        self.load(
            window,
            cx,
            move |b| b.show(&id),
            |this, result, window, cx| {
                match result {
                    Ok(detail) => {
                        let first = this.detail.is_none();
                        this.machine = detail.machine.clone();
                        this.apply_detail(detail, window, cx);
                        this.load = Load::Ready(());
                        this.load_schedules(window, cx);
                        if first || this.library_load != Load::Ready(()) {
                            this.load_library(window, cx);
                        }
                    }
                    Err(failure) => this.load = Load::Failed(failure.message.into()),
                }
                cx.notify();
            },
        );
    }

    /// Runs on every daemon change. A tab restored with the window loads before the daemon answers, or before its scan
    /// lists the workspace: a failed load tries again on the next news, and the daemon's answer to the app's connect is
    /// news. A schedule change for this workspace (a pause, a resume or a fire from the CLI or the scheduler) refetches
    /// the rows. Tests call this themselves (`daemon::watch_view`).
    fn on_daemon_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.load, Load::Failed(_)) {
            self.load_detail(window, cx);
            return;
        }
        if matches!(self.library_load, Load::Failed(_)) {
            self.load_library(window, cx);
        }
        let moved = self.id.as_deref().is_some_and(|id| crate::daemon::schedule_changes(id) != self.schedule_changes_seen);
        if self.detail.is_some() && (moved || matches!(self.schedules_load, Load::Failed(_))) {
            self.load_schedules(window, cx);
        }
        // The Chats row reads the daemon's session list, which any news may have changed.
        cx.notify();
    }

    /// The machine's schedule rows, kept for this workspace. A refetch keeps the rows on screen until the answer comes.
    fn load_schedules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.id.clone() else { return };
        self.schedule_changes_seen = crate::daemon::schedule_changes(&id);
        let machine = self.machine.clone();
        self.load(
            window,
            cx,
            move |b| b.schedules(&machine),
            move |this, result, _, cx| {
                if this.id.as_deref() != Some(id.as_str()) {
                    return;
                }
                match result {
                    Ok(mut rows) => {
                        rows.retain(|r| r.workspace == id);
                        rows.sort_by_key(|r| r.name.to_lowercase());
                        this.schedules = rows;
                        this.schedules_load = Load::Ready(());
                    }
                    Err(failure) => this.schedules_load = Load::Failed(failure.message.into()),
                }
                cx.notify();
            },
        );
    }

    /// Whether the Pause and Run now buttons of a schedule take clicks: not for one the manifest disables, and not while one of its actions runs.
    fn schedule_actionable(&self, schedule: &Schedule) -> bool {
        !schedule.disabled && !self.schedules_acting.contains(&schedule.id)
    }

    /// The switch row flips the schedule's switch on the workspace's machine.
    fn schedule_switchable(&self, schedule: &Schedule) -> bool {
        !schedule.job.is_empty() && !self.schedules_acting.contains(&schedule.id)
    }

    fn schedule_action(&mut self, op: &'static str, schedule_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(workspace), Some(schedule)) = (self.id.clone(), self.schedules.iter().find(|s| s.id == schedule_id).cloned()) else { return };
        let allowed = if op == SWITCH_OP { self.schedule_switchable(&schedule) } else { self.schedule_actionable(&schedule) };
        if !allowed {
            return;
        }
        self.schedules_acting.insert(schedule.id.clone());
        self.failure = None;
        cx.notify();
        let input = if op == SWITCH_OP { json!({ "machine": machine_of(&workspace), "job": schedule.job, "on": !schedule.on }) } else { json!({ "workspace": workspace, "schedule": schedule.id }) };
        let mut sent = input.clone();
        if let Some((_, _, key)) = self.schedule_unanswered.as_ref().filter(|(same_op, same, _)| same_op == op && *same == input) {
            sent[KEY_PARAM] = json!(key);
        }
        self.load(
            window,
            cx,
            move |b| b.schedule_action(op, sent),
            move |this, result, window, cx| {
                this.schedules_acting.remove(&schedule.id);
                this.schedule_unanswered = result.as_ref().err().and_then(|f| f.op_id.clone()).map(|key| (op.to_owned(), input, key));
                if let Err(failure) = result {
                    this.failure = Some(failure);
                }
                this.load_schedules(window, cx);
                cx.notify();
            },
        );
    }

    /// Unfolds the schedule with this id, now or once the manifest has loaded.
    pub fn open_schedule(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.is_none() {
            self.schedule_to_open = Some(id.to_owned());
            return;
        }
        let key = self.schedule_edits.iter().find(|e| e.saved && e.id.read(cx).value().trim() == id).map(|e| e.key);
        let Some(key) = key else { return };
        if !self.schedule_edits.iter().any(|e| e.key == key && e.open) {
            self.toggle_schedule(key, window, cx);
        }
        self.reveal_schedule.set(Some(key));
    }

    /// Whether the edit differs from what the daemon last sent.
    fn dirty(&self, cx: &App) -> bool {
        self.mode == Mode::Edit && self.detail.as_ref().is_some_and(|d| data::update_input(d, &self.form(cx)).is_some())
    }

    /// Discard: the form goes back to what the daemon last sent.
    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(detail) = self.detail.clone() {
            self.apply_detail(detail, window, cx);
            self.failure = None;
            cx.notify();
        }
    }

    /// The preset whose command the text is, if any.
    fn chosen_preset(&self, cx: &App) -> Option<&data::Preset> {
        let current = self.command.read(cx).value().trim().to_owned();
        self.library.presets.iter().find(|p| p.command.trim() == current)
    }

    /// The command editor shows when the person opened it, and always for a command that is no preset's, once the presets are known.
    fn command_shown(&self, cx: &App) -> bool {
        self.command_open || (self.library_load == Load::Ready(()) && self.chosen_preset(cx).is_none())
    }

    fn apply_detail(&mut self, detail: Detail, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(detail.name.clone(), window, cx));
        self.command.update(cx, |s, cx| s.set_value(detail.command.clone(), window, cx));
        self.context.update(cx, |s, cx| s.set_value(detail.context.clone(), window, cx));
        self.mcps = detail.mcps.clone();
        self.skills = detail.skills.clone();
        self.schedule_edits = detail.schedules.iter().map(|spec| self.new_schedule_edit(spec, true, window, cx)).collect();
        self.detail = Some(detail);
        if let Some(id) = self.schedule_to_open.take() {
            self.open_schedule(&id, window, cx);
        }
        self.sync_preset(cx);
    }

    /// The library is the machine's: what one machine offers says nothing about another.
    fn load_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library_load = Load::Loading;
        let machine = self.machine.clone();
        let asked = machine.clone();
        self.load(
            window,
            cx,
            move |b| b.library(&asked),
            move |this, result, window, cx| {
                if this.machine != machine {
                    return;
                }
                match result {
                    Ok(library) => {
                        this.library = library;
                        this.library_load = Load::Ready(());
                        if this.mode != Mode::Edit
                            && this.command.read(cx).value().trim().is_empty()
                            && let Some(first) = this.library.presets.first().map(|p| p.command.clone())
                        {
                            this.command.update(cx, |s, cx| s.set_value(first, window, cx));
                        }
                    }
                    Err(failure) => this.library_load = Load::Failed(failure.message.into()),
                }
                this.sync_preset(cx);
                cx.notify();
            },
        );
    }

    fn read_only(&self) -> bool {
        self.mode == Mode::Edit && self.detail.as_ref().is_some_and(|d| d.external)
    }

    /// Whether the fields take typing: not while the workspace loads, and never for an external one.
    fn editable(&self) -> bool {
        !self.read_only() && self.load == Load::Ready(())
    }

    fn form(&self, cx: &App) -> Form {
        Form {
            name: self.name.read(cx).value().trim().to_owned(),
            command: self.command.read(cx).value().trim().to_owned(),
            mcps: self.mcps.clone(),
            skills: self.skills.clone(),
            context: self.context.read(cx).value().to_string(),
            schedules: self.schedule_specs(cx),
        }
    }

    /// The folder name: typed, else the workspace name as a slug.
    fn effective_dir(&self, form: &Form, cx: &App) -> String {
        let typed = self.dir.read(cx).value().trim().to_owned();
        if typed.is_empty() { slugify(&form.name) } else { typed }
    }

    fn ready(&self, cx: &App) -> bool {
        if self.busy || !self.editable() {
            return false;
        }
        let form = self.form(cx);
        match self.mode {
            Mode::Edit => !form.name.is_empty() && !form.command.is_empty() && self.detail.as_ref().is_some_and(|d| data::update_input(d, &form).is_some()) && !self.schedules_blocked(cx),
            Mode::Create => !form.name.is_empty() && !form.command.is_empty() && !self.effective_dir(&form, cx).is_empty() && self.plugin.read(cx).chosen().is_some(),
            Mode::Add => !self.path.read(cx).value().trim().is_empty(),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        let form = self.form(cx);
        self.busy = true;
        self.failure = None;
        cx.notify();
        match self.mode {
            Mode::Edit => {
                let Some(input) = self.detail.as_ref().and_then(|d| data::update_input(d, &form)) else { return };
                let id = self.id.clone().unwrap_or_default();
                let sent = self.keyed(&input);
                self.load(
                    window,
                    cx,
                    move |b| b.update(sent),
                    move |this, result, window, cx| {
                        this.busy = false;
                        this.answered(&input, &result);
                        match result {
                            Ok(_) => {
                                cx.emit(WorkspaceViewEvent::Changed { id, name: form.name });
                                this.load_detail(window, cx);
                            }
                            Err(failure) => this.failure = Some(failure),
                        }
                        cx.notify();
                    },
                );
            }
            Mode::Create => {
                let plugin = self.plugin.read(cx).chosen().map(str::to_owned);
                let input = data::create_input(&self.machine, &self.effective_dir(&form, cx), plugin.as_deref(), &form);
                cx.emit(WorkspaceViewEvent::PluginUsed { machine: self.machine.clone(), plugin });
                let sent = self.keyed(&input);
                self.load(window, cx, move |b| b.create(sent), move |this, result, window, cx| this.made(&input, result, window, cx));
            }
            Mode::Add => {
                let input = json!({ "machine": self.machine, "path": self.path.read(cx).value().trim() });
                let sent = self.keyed(&input);
                self.load(window, cx, move |b| b.add(sent), move |this, result, window, cx| this.made(&input, result, window, cx));
            }
        }
    }

    /// `input` as it goes to the daemon: with the unanswered write's key when it is that write again.
    fn keyed(&self, input: &Value) -> Value {
        match &self.unanswered {
            Some((same, key)) if same == input => {
                let mut sent = input.clone();
                sent[KEY_PARAM] = json!(key);
                sent
            }
            _ => input.clone(),
        }
    }

    /// Keeps the key of a write that may have applied; any other answer ends the retry.
    fn answered(&mut self, input: &Value, result: &Result<Value, Failure>) {
        self.unanswered = result.as_ref().err().and_then(|f| f.op_id.clone()).map(|key| (input.clone(), key));
    }

    /// A create or an add answered: the view now edits the workspace it made.
    fn made(&mut self, input: &Value, result: Result<Value, Failure>, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = false;
        self.answered(input, &result);
        match result {
            Ok(row) => match row["id"].as_str() {
                Some(id) => {
                    self.id = Some(id.to_owned());
                    self.mode = Mode::Edit;
                    self.detail = None;
                    cx.emit(WorkspaceViewEvent::Changed { id: id.to_owned(), name: row["name"].as_str().unwrap_or_default().to_owned() });
                    self.load_detail(window, cx);
                }
                None => self.failure = Some(Failure { message: "The daemon made the workspace but sent no id.".into(), hint: String::new(), op_id: None }),
            },
            Err(failure) => self.failure = Some(failure),
        }
        cx.notify();
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode == Mode::Edit || self.mode == mode {
            return;
        }
        self.mode = mode;
        self.failure = None;
        cx.notify();
    }

    fn machine_picked(&mut self, machine: String, window: &mut Window, cx: &mut Context<Self>) {
        if machine == self.machine || self.mode == Mode::Edit {
            return;
        }
        self.machine = machine;
        self.plugin.update(cx, |p, cx| p.set_machine(&self.machine, cx));
        self.failure = None;
        self.library = Library::default();
        self.mcps.clear();
        self.skills.clear();
        self.load_library(window, cx);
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
        let selected = self.machine_items.iter().find(|i| i.value == self.machine).cloned();
        self.machines.update(cx, |select, cx| select.set_selected(selected, cx));
    }

    /// The preset whose command the text holds, else Custom.
    fn sync_preset(&mut self, cx: &mut Context<Self>) {
        let current = self.command.read(cx).value().trim().to_owned();
        let mut items: Vec<SelectItem> = self.library.presets.iter().map(preset_item).collect();
        items.push(SelectItem::new("", strings::CUSTOM).icon(Icon::Code));
        let chosen = self.library.presets.iter().find(|p| p.command.trim() == current).map_or("", |p| p.id.as_str()).to_owned();
        let selected = items.iter().find(|i| i.value.as_ref() == chosen).cloned();
        let placeholder = if self.library_load == Load::Loading { "Loading\u{2026}" } else { "Pick an agent" };
        self.preset.update(cx, |select, cx| {
            select.set_items(items, cx);
            select.set_selected(selected, cx);
            select.set_placeholder(placeholder, cx);
        });
    }

    fn preset_picked(&mut self, item: &SelectItem, window: &mut Window, cx: &mut Context<Self>) {
        self.failure = None;
        match self.library.presets.iter().find(|p| p.id == item.value.as_ref()).map(|p| p.command.clone()) {
            Some(command) => self.command.update(cx, |s, cx| s.set_value(command, window, cx)),
            None => {
                self.command_open = true;
                self.command.read(cx).focus_handle(cx).focus(window, cx);
            }
        }
        self.sync_preset(cx);
        cx.notify();
    }

    fn toggle(&mut self, pick: Pick, id: &str, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let list = if pick == Pick::Mcp { &mut self.mcps } else { &mut self.skills };
        match list.iter().position(|e| e == id) {
            Some(at) => {
                list.remove(at);
            }
            None => list.push(id.to_owned()),
        }
        self.failure = None;
        cx.notify();
    }

    fn fields(&self, cx: &App) -> Vec<Field> {
        let mut fields = Vec::new();
        if self.mode != Mode::Edit && self.many_machines() {
            fields.push(Field::Machine);
        }
        if self.mode == Mode::Add {
            fields.push(Field::Path);
            return fields;
        }
        if self.mode == Mode::Create {
            fields.push(Field::Plugin);
            fields.push(Field::Dir);
        }
        fields.extend([Field::Name, Field::Preset]);
        if self.command_shown(cx) {
            fields.push(Field::Command);
        }
        fields.push(Field::Filter);
        fields.extend((0..self.mcp_rows().len()).map(|i| Field::Toggle(Pick::Mcp, i)));
        fields.extend((0..self.skill_rows().len()).map(|i| Field::Toggle(Pick::Skill, i)));
        fields.push(Field::Context);
        fields
    }

    fn focus_handle_of(&self, field: Field, cx: &App) -> FocusHandle {
        match field {
            Field::Machine => self.machines.read(cx).focus_handle().clone(),
            Field::Plugin => self.plugin.read(cx).focus_handle(cx),
            Field::Preset => self.preset.read(cx).focus_handle().clone(),
            Field::Dir => self.dir.read(cx).focus_handle(cx),
            Field::Path => self.path.read(cx).focus_handle(cx),
            Field::Name => self.name.read(cx).focus_handle(cx),
            Field::Command => self.command.read(cx).focus_handle(cx),
            Field::Filter => self.tool_filter.read(cx).focus_handle(cx),
            Field::Context => self.context.read(cx).focus_handle(cx),
            Field::Toggle(pick, at) => {
                let rows = if pick == Pick::Mcp { self.mcp_rows() } else { self.skill_rows() };
                rows.get(at).map_or_else(|| cx.focus_handle(), |row| self.toggle_handle(pick, &row.id, cx))
            }
        }
    }

    fn toggle_handle(&self, pick: Pick, id: &str, cx: &App) -> FocusHandle {
        self.toggle_focus.borrow_mut().entry((pick, id.to_owned())).or_insert_with(|| cx.focus_handle()).clone()
    }

    fn focused_field(&self, window: &Window, cx: &App) -> Option<Field> {
        self.fields(cx).into_iter().find(|f| match f {
            Field::Machine => self.machines.read(cx).has_focus(window, cx),
            Field::Plugin => self.plugin.read(cx).has_focus(window, cx),
            Field::Preset => self.preset.read(cx).has_focus(window, cx),
            other => self.focus_handle_of(*other, cx).is_focused(window),
        })
    }

    fn move_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        for select in [&self.machines, &self.preset] {
            select.update(cx, |s, cx| s.close(window, cx));
        }
        self.plugin.update(cx, |p, cx| p.close_list(window, cx));
        let fields = self.fields(cx);
        let target = match self.focused_field(window, cx).and_then(|f| fields.iter().position(|x| *x == f)) {
            Some(at) if backwards => fields[(at + fields.len() - 1) % fields.len()],
            Some(at) => fields[(at + 1) % fields.len()],
            None => fields[0],
        };
        self.focus_handle_of(target, cx).focus(window, cx);
    }

    /// Whether the key was the view's. Runs from a keystroke interceptor because the inputs bind Tab, Enter and Esc as actions that would otherwise win.
    fn on_keystroke(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let in_schedule = self.schedule_focused(window, cx);
        if self.focused_field(window, cx).is_none() && !in_schedule {
            return false;
        }
        let m = keystroke.modifiers;
        match keystroke.key.as_str() {
            "enter" if m.secondary(cx) => {
                self.submit(window, cx);
                return true;
            }
            "tab" if !in_schedule && !m.platform && !m.control && !m.alt => {
                self.move_focus(m.shift, window, cx);
                return true;
            }
            _ => {}
        }
        if in_schedule {
            return false;
        }
        self.plugin.update(cx, |p, cx| p.handle_key(keystroke, window, cx))
            || [self.machines.clone(), self.preset.clone()].into_iter().any(|select| select.update(cx, |s, cx| s.handle_key(keystroke, window, cx)))
    }

    fn checklist(&self, group: &'static str, pick: Pick, rows: Vec<Check>, empty: &'static str, load: &Load, cx: &mut Context<Self>) -> Div {
        let editable = self.editable();
        let quiet = |text: SharedString| div().px(z(4.0)).text_size(z(tokens::text::BODY)).text_color(c("dim")).child(text).into_any_element();
        let grouped = rows.iter().any(|r| !plugin_of(&r.id).is_empty());
        let body = match load {
            Load::Failed(message) => quiet(format!("Could not list them: {message}").into()),
            Load::Loading if rows.is_empty() => quiet("Loading\u{2026}".into()),
            _ if rows.is_empty() && !self.tool_query.is_empty() => quiet(strings::NO_MATCH.into()),
            _ if rows.is_empty() => quiet(empty.into()),
            _ => {
                let mut cells: Vec<AnyElement> = Vec::new();
                let mut last_plugin: Option<String> = None;
                for (i, row) in rows.into_iter().enumerate() {
                    let plugin = plugin_of(&row.id).to_owned();
                    if grouped && last_plugin.as_deref() != Some(plugin.as_str()) {
                        let title = if plugin.is_empty() { strings::OWN_TOOLS.to_owned() } else { plugin.clone() };
                        cells.push(div().px(z(ui::setting::PAD_X)).pt(z(8.0)).pb(z(4.0)).bg(c("surface")).child(ui::section_label(title)).into_any_element());
                        last_plugin = Some(plugin);
                    }
                    cells.push(self.check_row(group, pick, i, row, editable, cx));
                }
                ui::setting::card(cells).into_any_element()
            }
        };
        div().flex().flex_col().child(body)
    }

    /// One switch of a tool list: its readable name, then what it is and its full id.
    fn check_row(&self, group: &'static str, pick: Pick, i: usize, row: Check, editable: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = row.id.clone();
        let key = format!("{group}-{}", row.id);
        let switch_id = row.id.clone();
        let switch = ui::Switch::new((SharedString::from(format!("{group}-switch-{}", row.id)), i), row.checked)
            .disabled(!editable)
            .label(row.id.clone())
            .track_focus(&self.toggle_handle(pick, &row.id, cx))
            .on_change({
                let view = cx.entity();
                move |_, _, cx| view.update(cx, |this, cx| this.toggle(pick, &switch_id, cx))
            });
        let name = row.id.split_once(':').map_or(row.id.as_str(), |(_, name)| name).to_owned();
        let qualified = name != row.id;
        // The switch fades itself when disabled; the words fade here, so nothing fades twice.
        let about = (!row.detail.is_empty() || row.missing || qualified).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_x(z(8.0))
                .when(!row.detail.is_empty(), |d| d.child(row.detail.clone()))
                .when(qualified, |d| d.child(div().font_family(ui::mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(row.id.clone())))
                .when(row.missing, |d| d.child(div().text_color(ui::danger()).child(strings::MISSING_NOTE)))
                .when(!editable, |d| d.opacity(tokens::fade::DISABLED))
                .into_any_element()
        });
        let words = div().min_w_0().truncate().when(!editable, |d| d.opacity(tokens::fade::DISABLED)).child(name);
        div()
            .id((group, i))
            .debug_selector(move || key.clone())
            .when(editable, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))))
            .when(!editable, |d| d.cursor(CursorStyle::OperationNotAllowed))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(pick, &id, cx)))
            .child(ui::setting::row(words, about, switch))
            .into_any_element()
    }

    /// A list's rows as the filter shows them, each plugin's entries together.
    fn shown(&self, mut rows: Vec<Check>) -> Vec<Check> {
        if !self.tool_query.is_empty() {
            rows.retain(|r| r.id.to_lowercase().contains(&self.tool_query) || r.detail.to_lowercase().contains(&self.tool_query));
        }
        rows.sort_by(|a, b| plugin_of(&a.id).cmp(plugin_of(&b.id)));
        rows
    }

    fn mcp_rows(&self) -> Vec<Check> {
        self.shown(self.all_mcp_rows())
    }

    fn skill_rows(&self) -> Vec<Check> {
        self.shown(self.all_skill_rows())
    }

    fn all_mcp_rows(&self) -> Vec<Check> {
        let options: Vec<(String, String)> = self.library.mcps.iter().map(|m| (m.id.clone(), if m.shipped { format!("{}, built in", m.transport) } else { m.transport.clone() })).collect();
        checks(&options, &self.mcps, self.detail.as_ref().map_or(&[], |d| d.missing_mcps.as_slice()))
    }

    fn all_skill_rows(&self) -> Vec<Check> {
        let options: Vec<(String, String)> = self.library.packages.iter().map(|p| (p.name.clone(), crate::confirm::count(p.skills.len(), "skill"))).collect();
        checks(&options, &self.skills, self.detail.as_ref().map_or(&[], |d| d.missing_packages.as_slice()))
    }

    /// Where the page sits, as a breadcrumb: the workspace under Chats, then its plugin, its folder and machine; then
    /// the unsaved state and Save, where a settings page keeps them.
    fn header(&self, save: Option<AnyElement>, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dim = |text: SharedString| div().flex_none().text_color(c("dim")).child(text);
        let crumbs = match (self.mode, self.detail.as_ref()) {
            (Mode::Edit, detail) => div()
                .flex()
                .items_center()
                .gap(z(6.0))
                .min_w_0()
                .child(dim(strings::CHATS.into()))
                .child(dim("\u{203a}".into()))
                .child(div().min_w_0().truncate().text_color(c("foreground")).font_weight(FontWeight::MEDIUM).child(detail.map_or_else(strings::edit_item, |d| d.name.clone())))
                .child(dim("\u{203a}".into()))
                .child(dim(strings::SETTINGS.into())),
            (Mode::Create, _) => div().flex_none().font_weight(FontWeight::MEDIUM).child(strings::new_item()),
            (Mode::Add, _) => div().flex_none().font_weight(FontWeight::MEDIUM).child(strings::add_title()),
        };
        let place = self.detail.as_ref().filter(|_| self.mode == Mode::Edit).map(|d| {
            let plugin = d.id.split_once("/workspace/").map_or("", |(_, key)| plugin_of(key)).to_owned();
            let machine = (d.machine != LOCAL_MACHINE).then(|| crate::new_session::machine_label(&d.machine));
            let full = SharedString::from(d.path.clone());
            let tip = full.clone();
            div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .min_w_0()
                .when(!plugin.is_empty(), |el| {
                    let (machine, open) = (d.machine.clone(), plugin.clone());
                    let tip = SharedString::from(strings::open_plugin(&plugin));
                    el.child(
                        ui::chip(plugin, None, ui::Tone::Neutral)
                            .id("ws-plugin-chip")
                            .cursor_pointer()
                            .hover(|s| s.bg(c("hover")))
                            .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone())).into())
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(WorkspaceViewEvent::OpenPlugin { machine: machine.clone(), plugin: open.clone() }))),
                    )
                })
                .when_some(machine, |el, m| el.child(ui::chip(m, Some(Icon::Monitor), ui::Tone::Neutral).flex_none()))
                .child(
                    div()
                        .id("ws-path")
                        .min_w_0()
                        .truncate()
                        .font_family(ui::mono())
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("dim"))
                        .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone())).into())
                        .child(short_path(&d.path)),
                )
                .child(ui::copy_button::copy_button("ws-path", full, window, cx))
        });
        ui::shell::bar()
            .gap(z(12.0))
            .px(z(20.0))
            .text_size(z(tokens::text::TITLE))
            .child(ui::icon(Icon::Chat, 15.0, c("muted")))
            .child(crumbs)
            .children(place)
            .child(div().flex_1())
            .when(self.mode != Mode::Edit, |d| {
                d.child(
                    ui::segmented()
                        .text_size(z(tokens::text::BODY))
                        .child(ui::icon_segment("ws-new", Icon::Plus, strings::NEW_FOLDER, self.mode == Mode::Create, false).on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Create, cx))))
                        .child(
                            ui::icon_segment("ws-existing", Icon::Folder, strings::EXISTING_FOLDER, self.mode == Mode::Add, false).on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Add, cx))),
                        ),
                )
            })
            .children(save)
    }

    /// The chats this workspace started, newest active first, each one a click away, and New chat.
    fn chats_section(&self, cx: &mut Context<Self>) -> Option<Section> {
        let id = self.id.clone().filter(|_| self.mode == Mode::Edit)?;
        let mut chats: Vec<(bool, String, String, String)> = crate::daemon::with_sessions(|d| {
            d.items
                .iter()
                .filter(|(_, s)| s["kind"] == "chat" && s["workspace"] == id.as_str() && matches!(s["state"].as_str(), Some("active" | "stopped")))
                .map(|(sid, s)| (s["state"] == "active", s["created_at"].as_str().unwrap_or_default().to_owned(), sid.clone(), s["name"].as_str().unwrap_or(sid).to_owned()))
                .collect()
        });
        chats.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
        let buttons = chats.into_iter().enumerate().map(|(i, (active, _, sid, name))| {
            Button::new(("ws-chat", i), name, ButtonKind::Secondary)
                .compact()
                .with_icon(if active { Icon::Chat } else { Icon::Sleeping })
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(WorkspaceViewEvent::OpenChat(sid.clone()))))
                .into_any_element()
        });
        let row = div().flex().flex_wrap().items_center().gap(z(8.0)).children(buttons).child(
            Button::new("ws-chat-new", strings::NEW_CHAT, ButtonKind::Secondary)
                .compact()
                .with_icon(Icon::Plus)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(WorkspaceViewEvent::NewChat(id.clone())))),
        );
        Some(Section::new("ws-section-chats", strings::CHATS, strings::CHATS_ABOUT, row))
    }

    /// The agent's command: folded behind Customise command while it is a preset's, a monospace editor otherwise.
    fn command_block(&self, focused: bool, cx: &mut Context<Self>) -> Div {
        let link = |id: &'static str, label: &'static str, open: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex_none()
                .cursor_pointer()
                .text_size(z(tokens::text::BODY))
                .text_color(c("accent"))
                .hover(|s| s.underline())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.command_open = open;
                    if open {
                        this.command.read(cx).focus_handle(cx).focus(window, cx);
                    }
                    cx.notify();
                }))
                .child(label)
        };
        if !self.command_shown(cx) {
            let text = self.command.read(cx).value().to_string();
            return div()
                .flex()
                .items_center()
                .gap(z(10.0))
                .min_w_0()
                .child(link("ws-command-open", strings::CUSTOMISE_COMMAND, true, cx))
                .child(div().min_w_0().truncate().font_family(ui::mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(text));
        }
        let foldable = self.command_open && self.chosen_preset(cx).is_some();
        div().flex().flex_col().gap(z(6.0)).child(div().id("ws-command").font_family(ui::mono()).child(text_area_field(strings::COMMAND, false, &self.command, focused, 132.0))).child(
            div()
                .flex()
                .items_start()
                .gap(z(12.0))
                .child(div().flex_1().min_w_0().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(strings::COMMAND_HINT))
                .when(foldable, |d| d.child(link("ws-command-hide", strings::HIDE_COMMAND, false, cx))),
        )
    }
}

/// The plugin of a namespaced id (`ktrlr:ktrlr-mcp-only`), or "" for one that names none.
fn plugin_of(id: &str) -> &str {
    id.split_once(':').map_or("", |(plugin, _)| plugin)
}

/// The last three folders of a path, which tell workspaces apart; the full path is on hover and the copy button.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    if parts.len() <= 4 { path.to_owned() } else { format!("\u{2026}/{}", parts[parts.len() - 3..].join("/")) }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode != Mode::Edit {
            self.sync_machines(cx);
        }
        let editable = self.editable();
        let reason: Option<SharedString> = if self.read_only() {
            Some(strings::external_reason().into())
        } else if !editable {
            Some("Loading\u{2026}".into())
        } else {
            None
        };
        for input in [&self.dir, &self.path, &self.name] {
            input.update(cx, |s, cx| {
                s.set_editor_style(ui::input_style());
                s.set_disabled(!editable, cx);
            });
        }
        for area in [&self.command, &self.context] {
            area.update(cx, |s, cx| {
                s.set_editor_style(ui::input_style());
                s.set_disabled(!editable, cx);
            });
        }
        self.tool_filter.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        for edit in &self.schedule_edits {
            for (input, fixed) in [(&edit.id, edit.saved), (&edit.name, false), (&edit.cron, false), (&edit.at, false), (&edit.minute, false), (&edit.day, false)] {
                input.update(cx, |s, cx| {
                    s.set_editor_style(ui::input_style());
                    s.set_disabled(!editable || fixed, cx);
                });
            }
            edit.prompt.update(cx, |s, cx| {
                s.set_editor_style(ui::input_style());
                s.set_disabled(!editable, cx);
            });
        }
        self.preset.update(cx, |s, cx| s.set_disabled(reason.clone(), cx));
        let focused = |field: Field| self.focus_handle_of(field, cx).is_focused(window);
        let (dir_focused, path_focused, name_focused, command_focused, context_focused) =
            (focused(Field::Dir), focused(Field::Path), focused(Field::Name), focused(Field::Command), focused(Field::Context));
        let band = match (&self.failure, &self.load) {
            (Some(failure), _) => Some(error_band(failure.message.clone(), Some(failure.hint.clone().into()))),
            (None, Load::Failed(message)) => Some(error_band(message.clone(), None)),
            _ => None,
        };
        let problems: Vec<String> = self.detail.as_ref().filter(|_| self.mode == Mode::Edit).map(|d| d.problems.clone()).unwrap_or_default();
        let (mcp_rows, skill_rows) = (self.mcp_rows(), self.skill_rows());
        let (mcps, skills) =
            (self.checklist("ws-mcp", Pick::Mcp, mcp_rows, strings::NO_MCPS, &self.library_load, cx), self.checklist("ws-skill", Pick::Skill, skill_rows, strings::NO_SKILLS, &self.library_load, cx));
        let add = self.mode == Mode::Add;
        let unanswered = self.failure.as_ref().is_some_and(|f| f.op_id.is_some());
        let label = match (self.mode, self.busy, self.failure.is_some()) {
            (_, false, true) if unanswered => strings::RETRY_UNANSWERED,
            (_, false, true) => strings::RETRY,
            (Mode::Edit, true, _) => strings::SAVING,
            (Mode::Edit, false, _) => strings::SAVE,
            (Mode::Create, true, _) => strings::CREATING,
            (Mode::Create, false, _) => strings::CREATE,
            (Mode::Add, true, _) => strings::ADDING,
            (Mode::Add, false, _) => strings::ADD,
        };
        let keys = if cfg!(target_os = "macos") { "\u{2318}\u{21b5}" } else { "Ctrl\u{21b5}" };
        let ready = self.ready(cx);
        let schedules = (self.mode == Mode::Edit).then(|| self.schedule_section(window, cx));
        let delete_id = self.id.clone().filter(|_| self.mode == Mode::Edit);
        let dirty = self.dirty(cx);
        let save = (!self.read_only()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(z(10.0))
                .text_size(z(tokens::text::BODY))
                .when(dirty, |d| {
                    d.child(div().debug_selector(|| "ws-unsaved".into()).text_size(z(tokens::text::DETAIL)).text_color(ui::warm()).child(strings::UNSAVED))
                        .child(Button::new("ws-discard", strings::DISCARD, ButtonKind::Secondary).compact().disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.discard(window, cx))))
                })
                .child(Button::new("ws-save", label, ButtonKind::Primary).compact().kbd(keys).disabled(!ready).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
                .into_any_element()
        });
        let chats = self.chats_section(cx);
        let command = self.command_block(command_focused, cx);
        let (all_mcps, all_skills) = (self.all_mcp_rows(), self.all_skill_rows());
        let on = |rows: &[Check]| rows.iter().filter(|r| r.checked).count();
        let (mcp_label, skill_label) = (strings::counted(strings::MCPS, on(&all_mcps), all_mcps.len()), strings::counted(strings::SKILLS, on(&all_skills), all_skills.len()));
        let filter_focused = self.tool_filter.read(cx).focus_handle(cx).is_focused(window);
        let machine = (self.mode != Mode::Edit && self.many_machines()).then(|| form_field(strings::MACHINE, false, self.machines.clone()));
        let mut sections = Vec::new();
        if !problems.is_empty() {
            let list = div().flex().flex_col().gap(z(4.0)).children(problems.iter().map(|p| div().text_size(z(tokens::text::BODY)).text_color(ui::danger()).child(p.clone())));
            sections.push(Section::new("ws-section-problems", strings::PROBLEMS, strings::PROBLEMS_ABOUT, list));
        }
        sections.extend(chats);
        if add {
            let fields = div().flex().flex_col().gap(z(16.0)).children(machine).child(text_field(strings::PATH, false, &self.path, path_focused));
            sections.push(Section::new("ws-section-workspace", strings::FOLDER, strings::FOLDER_ABOUT, fields));
        } else {
            let fields = div()
                .flex()
                .flex_col()
                .gap(z(16.0))
                .children(machine)
                .when(self.mode == Mode::Create, |d| d.child(form_field(strings::PLUGIN, false, self.plugin.clone())))
                .when(self.mode == Mode::Create, |d| d.child(text_field(strings::DIR, true, &self.dir, dir_focused)))
                .child(text_field(strings::NAME, false, &self.name, name_focused))
                .child(div().flex().flex_col().gap(z(10.0)).child(form_field(strings::PRESET, false, self.preset.clone())).child(command));
            sections.push(Section::new("ws-section-workspace", strings::WORKSPACE_LABEL, strings::WORKSPACE_ABOUT, fields));
            let filter = div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .h(z(32.0))
                .px(z(10.0))
                .rounded(z(tokens::radius::CONTROL))
                .border_1()
                .border_color(ui::form::ring(filter_focused))
                .bg(c("canvas"))
                .child(ui::icon(Icon::Search, 13.0, c("dim")))
                .child(div().flex_1().min_w_0().text_size(z(tokens::text::BODY)).child(gpui_base::input::Input::new(&self.tool_filter)));
            let tools = div().flex().flex_col().gap(z(16.0)).child(filter).child(form_field(mcp_label, false, mcps)).child(form_field(skill_label, false, skills));
            sections.push(Section::new("ws-section-tools", strings::TOOLS, strings::TOOLS_ABOUT, tools));
            let context = div().id("ws-context").child(text_area_field(strings::CONTEXT, true, &self.context, context_focused, 200.0));
            sections.push(Section::new("ws-section-instructions", strings::INSTRUCTIONS, strings::INSTRUCTIONS_ABOUT, context));
        }
        sections.extend(schedules);
        if let Some(id) = delete_id {
            let external = self.detail.as_ref().is_some_and(|d| d.external);
            let button = div().flex().child(
                Button::new("ws-delete", format!("{}\u{2026}", strings::delete_item()), ButtonKind::Secondary)
                    .danger_ink()
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(WorkspaceViewEvent::Delete(id.clone())))),
            );
            sections.push(Section::new("ws-section-danger", strings::delete_item(), strings::danger_about(external), button));
        }
        let form = div()
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .max_w(z(form_section::MAX_WIDTH))
            .mx_auto()
            .px(z(20.0))
            .child(self.columns.probe())
            .when_some(reason.filter(|_| self.read_only()), |d, why| d.child(div().pt(z(20.0)).text_size(z(tokens::text::BODY)).text_color(c("dim")).child(why)))
            .child(form_section::sections(self.columns.stacked(), sections));
        div()
            .id("workspace-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.header(save, window, cx))
            .child(div().id("workspace-body").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).child(form))
            .children(band.map(|b| b.mt(z(12.0))))
    }
}

/// A preset wears its program's mark; the terminal icon stands in for a command the programs table does not know.
fn preset_item(preset: &data::Preset) -> SelectItem {
    let item = SelectItem::new(preset.id.clone(), preset.label.clone()).detail(preset.command.clone());
    let argv: Vec<String> = preset.command.split_whitespace().map(str::to_owned).collect();
    let program = crate::programs::of(None, &argv);
    // The table's fallback row for an unlisted command is keyed "program" and carries a generic icon.
    match program["icon"].as_str().filter(|i| !i.is_empty() && program["key"] != "program") {
        Some(path) => item.program_icon(path.to_owned(), program["tint"].as_bool().unwrap_or(true)),
        None => item.icon(Icon::Terminal),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::data::ScheduleSpec;
    use super::data::{McpOption, PackageOption, Preset};
    use super::{Backend, Check, Detail, Failure, Field, Library, Mode, Pick, Schedule, Target, WorkspaceView, checks, preset_item};
    use crate::ui::Icon;
    use gpui::{AppContext as _, Bounds, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, px, size};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn detail(id: &str, external: bool) -> Detail {
        let (machine, key) = id.split_once("/workspace/").unwrap();
        Detail {
            id: id.into(),
            machine: machine.into(),
            name: key.into(),
            external,
            path: format!("/ws/{key}"),
            command: "claude".into(),
            mcps: vec!["dns".into(), "gone".into()],
            skills: vec!["ops".into()],
            problems: vec!["skill package ops is not defined".into()],
            context: "Be careful.".into(),
            missing_mcps: vec!["gone".into()],
            missing_packages: Vec::new(),
            schedules: Vec::new(),
        }
    }

    fn library() -> Library {
        Library {
            mcps: vec![McpOption { id: "dns".into(), transport: "stdio".into(), shipped: true }, McpOption { id: "git".into(), transport: "http".into(), shipped: false }],
            packages: vec![PackageOption { name: "ops".into(), skills: vec!["a".into(), "b".into()] }],
            presets: vec![Preset { id: "claude".into(), label: "Claude".into(), command: "claude".into() }, Preset { id: "codex".into(), label: "Codex".into(), command: "codex --x".into() }],
        }
    }

    #[derive(Default)]
    struct Fake {
        updated: Arc<Mutex<Vec<Value>>>,
        created: Arc<Mutex<Vec<Value>>>,
        added: Arc<Mutex<Vec<Value>>>,
        /// The machine of each `workspace.library` call.
        libraries: Arc<Mutex<Vec<String>>>,
        external: bool,
        fail_update: bool,
        /// How many of the next creates the machine does not answer: they fail with an op_id to retry with.
        unanswered_creates: Arc<Mutex<u32>>,
        /// Every schedule the fake machine lists, across workspaces.
        schedules: Vec<Schedule>,
        /// `(op, workspace, schedule)` of each schedule action.
        actions: Arc<Mutex<Vec<(String, String, String)>>>,
        /// The op_id each schedule action sent, if any.
        action_keys: Arc<Mutex<Vec<Option<String>>>>,
        /// How many of the next schedule actions the machine does not answer.
        unanswered_actions: Arc<Mutex<u32>>,
        /// What `workspace.show` says the manifest holds.
        specs: Vec<ScheduleSpec>,
        /// How many times `schedule.list` was asked.
        listed: Arc<Mutex<Vec<String>>>,
        /// Every read fails, as it does before the daemon answers.
        no_daemon: Arc<Mutex<bool>>,
        /// What `plugin.list` answers.
        plugin_list: Value,
        /// Each `plugin.new` input.
        made_plugins: Arc<Mutex<Vec<Value>>>,
        /// `(machine, cron)` of each `schedule.preview`.
        previews: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl Fake {
        fn answer(&self) -> Result<(), Failure> {
            if *self.no_daemon.lock().unwrap() {
                return Err(Failure { message: "no ktrl daemon answers on daemon.sock".into(), hint: String::new(), op_id: None });
            }
            Ok(())
        }
    }

    fn schedule(workspace: &str, id: &str, name: &str) -> Schedule {
        let key = workspace.rsplit('/').next().unwrap_or_default();
        Schedule {
            workspace: workspace.into(),
            id: id.into(),
            name: name.into(),
            cron: "0 3 * * *".into(),
            paused: false,
            disabled: false,
            job: format!("schedule:{key}#{id}"),
            on: true,
            new: false,
            stopped: None,
            next: None,
            last: None,
        }
    }

    impl Backend for Fake {
        fn machines(&self) -> Vec<Value> {
            vec![json!({ "name": "box", "link": "connected" })]
        }
        fn show(&self, id: &str) -> Result<Detail, Failure> {
            self.answer()?;
            Ok(Detail { schedules: self.specs.clone(), ..detail(id, self.external) })
        }
        fn plugins(&self) -> Result<Value, Failure> {
            Ok(self.plugin_list.clone())
        }
        fn new_plugin(&self, input: Value) -> Result<Value, Failure> {
            self.made_plugins.lock().unwrap().push(input.clone());
            Ok(json!({ "machine": input["machine"], "name": input["name"], "origin": "mine", "enabled": true }))
        }
        fn library(&self, machine: &str) -> Result<Library, Failure> {
            self.libraries.lock().unwrap().push(machine.to_owned());
            self.answer()?;
            Ok(library())
        }
        fn create(&self, input: Value) -> Result<Value, Failure> {
            self.created.lock().unwrap().push(input.clone());
            let mut lost = self.unanswered_creates.lock().unwrap();
            if *lost > 0 {
                *lost -= 1;
                let key = input["op_id"].as_str().unwrap_or("k-1").to_owned();
                return Err(Failure { message: "box did not answer in 15 s; the change may have applied. Retrying with the same op_id is safe".into(), hint: String::new(), op_id: Some(key) });
            }
            Ok(json!({ "id": format!("{}/workspace/{}", input["machine"].as_str().unwrap(), input["dir"].as_str().unwrap()), "name": input["name"] }))
        }
        fn update(&self, input: Value) -> Result<Value, Failure> {
            self.updated.lock().unwrap().push(input);
            if self.fail_update { Err(Failure { message: "the manifest is invalid".into(), hint: "Fix the command.".into(), op_id: None }) } else { Ok(json!({})) }
        }
        fn add(&self, input: Value) -> Result<Value, Failure> {
            self.added.lock().unwrap().push(input);
            Ok(json!({ "id": "box/workspace//srv/gtm", "name": "gtm" }))
        }
        fn schedules(&self, machine: &str) -> Result<Vec<Schedule>, Failure> {
            self.listed.lock().unwrap().push(machine.to_owned());
            self.answer()?;
            Ok(self.schedules.clone())
        }
        fn schedule_action(&self, op: &str, input: Value) -> Result<Value, Failure> {
            let field = |name: &str| input[name].as_str().unwrap_or_default().to_owned();
            let target = if op == "plugin_job.set" { (field("machine"), format!("{}={}", field("job"), input["on"])) } else { (field("workspace"), field("schedule")) };
            self.actions.lock().unwrap().push((op.into(), target.0, target.1));
            self.action_keys.lock().unwrap().push(input[super::KEY_PARAM].as_str().map(str::to_owned));
            let mut lost = self.unanswered_actions.lock().unwrap();
            if *lost > 0 {
                *lost -= 1;
                let key = input[super::KEY_PARAM].as_str().unwrap_or("s-1").to_owned();
                return Err(Failure { message: "box did not answer in 15 s; the change may have applied".into(), hint: String::new(), op_id: Some(key) });
            }
            Ok(json!({}))
        }
        fn schedule_preview(&self, machine: &str, cron: &str) -> Result<super::data::SchedulePreview, Failure> {
            self.previews.lock().unwrap().push((machine.to_owned(), cron.to_owned()));
            Ok(if cron.split_whitespace().count() == 5 && !cron.contains('x') {
                super::data::SchedulePreview { next: vec!["2026-12-14T09:00:00Z".into()], error: None }
            } else {
                super::data::SchedulePreview { next: Vec::new(), error: Some(format!("cron {cron:?} is not valid")) }
            })
        }
    }

    struct Host(Entity<WorkspaceView>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn open(cx: &mut TestAppContext, backend: Fake, target: Target) -> (Entity<WorkspaceView>, &mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| WorkspaceView::new(Arc::new(backend), target, window, cx))));
        cx.run_until_parked();
        let view = cx.read(|cx| host.read(cx).0.clone());
        (view, cx)
    }

    fn edit(id: &str) -> Target {
        Target::Edit(id.into())
    }

    #[test]
    fn what_a_workspace_names_but_the_machine_lacks_stays_listed_checked_and_marked() {
        let options = vec![("dns".to_owned(), "stdio".to_owned()), ("git".to_owned(), "http".to_owned())];
        let rows = checks(&options, &["dns".into(), "gone".into()], &["gone".into()]);
        let row = |id: &str, checked: bool, missing: bool, detail: &str| Check { id: id.into(), detail: detail.into(), checked, missing };
        assert_eq!(rows, [row("dns", true, false, "stdio"), row("git", false, false, "http"), row("gone", true, true, "")]);
    }

    #[test]
    fn props_say_which_form_opens() {
        assert_eq!(Target::from_props(&json!({ "workspace": "local/workspace/a", "machine": "local" })), edit("local/workspace/a"));
        assert_eq!(Target::from_props(&json!({ "machine": "box", "existing": true })), Target::Create { machine: Some("box".into()), existing: true });
        assert_eq!(Target::from_props(&json!({ "machine": null })), Target::Create { machine: None, existing: false });
    }

    #[gpui::test]
    fn save_sends_exactly_the_edited_fields(cx: &mut TestAppContext) {
        let backend = Fake::default();
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/homelab"));
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "nothing changed, nothing to save");

        view.update_in(cx, |v, window, cx| v.name.update(cx, |s, cx| s.set_value("Home lab", window, cx)));
        view.update_in(cx, |v, window, cx| v.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(*updated.lock().unwrap(), vec![json!({ "workspace": "local/workspace/homelab", "name": "Home lab" })]);

        view.update_in(cx, |v, window, cx| {
            v.toggle(super::Pick::Mcp, "git", cx);
            v.toggle(super::Pick::Skill, "ops", cx);
            v.command.update(cx, |s, cx| s.set_value("codex --x", window, cx));
            v.context.update(cx, |s, cx| s.set_value("", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        let second = updated.lock().unwrap()[1].clone();
        assert_eq!(second, json!({ "workspace": "local/workspace/homelab", "command": "codex --x", "mcps": ["dns", "gone", "git"], "skills": [], "context": "" }));
    }

    #[gpui::test]
    fn picking_a_preset_fills_the_command_and_the_command_picks_the_preset(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake::default(), edit("local/workspace/homelab"));
        let selected = |view: &Entity<WorkspaceView>, cx: &mut VisualTestContext| cx.read(|cx| view.read(cx).preset.read(cx).selected().map(|i| i.value.to_string()));
        assert_eq!(selected(&view, cx).as_deref(), Some("claude"));
        view.update_in(cx, |v, window, cx| v.command.update(cx, |s, cx| s.set_value("my-agent --go", window, cx)));
        view.update_in(cx, |v, _, cx| v.sync_preset(cx));
        assert_eq!(selected(&view, cx).as_deref(), Some(""), "a command no preset has is Custom");
        let marks = cx.read(|cx| view.read(cx).preset.read(cx).selected().map(|i| (i.program_icon.clone(), i.icon)));
        assert_eq!(marks, Some((None, Some(Icon::Code))), "Custom keeps the generic icon");
        let codex = crate::ui::SelectItem::new("codex", "Codex");
        view.update_in(cx, |v, window, cx| v.preset_picked(&codex, window, cx));
        assert_eq!(cx.read(|cx| view.read(cx).command.read(cx).value().to_string()), "codex --x");
        assert_eq!(selected(&view, cx).as_deref(), Some("codex"));
    }

    #[test]
    fn a_preset_of_a_known_agent_wears_its_mark_and_an_unknown_one_the_generic_icon() {
        let known = preset_item(&Preset { id: "claude".into(), label: "Claude".into(), command: "claude --x".into() });
        assert_eq!(known.program_icon.as_ref().map(|(p, _)| p.as_ref()), Some("icons/claude.svg"));
        assert_eq!(known.icon, None);
        let custom = preset_item(&Preset { id: "mine".into(), label: "Mine".into(), command: "my-agent --go".into() });
        assert_eq!((custom.program_icon, custom.icon), (None, Some(Icon::Terminal)));
    }

    #[gpui::test]
    fn a_failed_save_shows_the_daemons_error_and_keeps_the_edit(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { fail_update: true, ..Fake::default() }, edit("local/workspace/homelab"));
        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("x", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        let failure = cx.read(|cx| view.read(cx).failure.clone()).unwrap();
        assert_eq!((failure.message.as_str(), failure.hint.as_str()), ("the manifest is invalid", "Fix the command."));
        assert!(cx.read(|cx| view.read(cx).ready(cx)), "the edit is still there to retry");
    }

    #[gpui::test]
    fn an_external_workspace_is_read_only(cx: &mut TestAppContext) {
        let backend = Fake { external: true, ..Fake::default() };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace//srv/gtm"));
        assert!(cx.read(|cx| view.read(cx).read_only() && !view.read(cx).editable()));
        view.update_in(cx, |v, window, cx| {
            v.toggle(super::Pick::Mcp, "git", cx);
            v.name.update(cx, |s, cx| s.set_value("x", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert!(updated.lock().unwrap().is_empty(), "no save for an external workspace");
        assert_eq!(cx.read(|cx| view.read(cx).mcps.clone()), ["dns", "gone"], "its checklist does not toggle");
        assert!(cx.read(|cx| view.read(cx).preset.read(cx).selected().is_some()), "the fields still show their values");
    }

    /// A Run now the machine did not answer may have started the chat: Run now again on that schedule repeats its key,
    /// so the daemon answers with the first chat instead of a conflict. Another action or schedule is a new write.
    #[gpui::test]
    fn an_unanswered_schedule_action_repeats_its_op_id_only_on_the_same_action(cx: &mut TestAppContext) {
        let schedules = vec![schedule("box/workspace/ops", "a", "A"), schedule("box/workspace/ops", "b", "B")];
        let backend = Fake { schedules, unanswered_actions: Arc::new(Mutex::new(2)), ..Fake::default() };
        let keys = backend.action_keys.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        let act = |cx: &mut VisualTestContext, op: &'static str, id: &str| {
            view.update_in(cx, |v, window, cx| v.schedule_action(op, id, window, cx));
            cx.run_until_parked();
        };
        act(cx, "schedule.run", "a");
        assert_eq!(cx.read(|cx| view.read(cx).failure.clone()).and_then(|f| f.op_id).as_deref(), Some("s-1"));
        act(cx, "schedule.run", "a");
        act(cx, "schedule.run", "a");
        act(cx, "schedule.run", "b");
        act(cx, "schedule.pause", "a");
        let s1 = Some("s-1".to_owned());
        assert_eq!(*keys.lock().unwrap(), [None, s1.clone(), s1, None, None], "the same action repeats the key until one is answered; others send none");
    }

    /// A create the machine did not answer may have made the folder: Retry repeats its key, so the daemon answers with
    /// the first reply instead of "the folder exists"; a changed form is a new write with no key.
    #[gpui::test]
    fn retry_after_an_unanswered_create_repeats_its_op_id(cx: &mut TestAppContext) {
        let backend = Fake { unanswered_creates: Arc::new(Mutex::new(2)), plugin_list: plugin_rows(), ..Fake::default() };
        let created = backend.created.clone();
        let (view, cx) = open(cx, backend, Target::Create { machine: Some("box".into()), existing: false });
        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("GTM plan", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| view.read(cx).failure.clone()).and_then(|f| f.op_id).as_deref(), Some("k-1"));
        assert_eq!(cx.read(|cx| view.read(cx).mode), Mode::Create, "nothing was made yet as far as the view knows");

        view.update_in(cx, |v, window, cx| v.submit(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("Other plan", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        let keys: Vec<Option<String>> = created.lock().unwrap().iter().map(|input| input["op_id"].as_str().map(str::to_owned)).collect();
        assert_eq!(keys, [None, Some("k-1".to_owned()), None], "the same write repeats the key; a new one does not");
        assert_eq!(cx.read(|cx| view.read(cx).mode), Mode::Edit);
    }

    #[gpui::test]
    fn create_sends_the_machine_and_its_plugin_and_then_edits_the_new_workspace(cx: &mut TestAppContext) {
        let backend = Fake { plugin_list: plugin_rows(), ..Fake::default() };
        let (created, libraries) = (backend.created.clone(), backend.libraries.clone());
        let (view, cx) = open(cx, backend, Target::Create { machine: Some("box".into()), existing: false });
        assert_eq!(*libraries.lock().unwrap(), ["box"], "the picks are the chosen machine's");
        assert_eq!(cx.read(|cx| view.read(cx).command.read(cx).value().to_string()), "claude", "the first preset fills an empty command");
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "a name is needed");
        view.update_in(cx, |v, window, cx| v.name.update(cx, |s, cx| s.set_value("GTM plan", window, cx)));
        assert!(cx.read(|cx| view.read(cx).ready(cx)), "the box's only plugin is chosen");
        view.update_in(cx, |v, window, cx| v.machine_picked("lonely".into(), window, cx));
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "a machine with no plugin of its own makes nothing");
        view.update_in(cx, |v, window, cx| v.machine_picked("box".into(), window, cx));

        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("GTM plan", window, cx));
            v.toggle(super::Pick::Mcp, "git", cx);
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(*created.lock().unwrap(), vec![json!({ "machine": "box", "plugin": "lab", "dir": "gtm-plan", "name": "GTM plan", "command": "claude", "mcps": ["git"], "skills": [] })]);
        assert_eq!(cx.read(|cx| (view.read(cx).mode, view.read(cx).id.clone())), (Mode::Edit, Some("box/workspace/gtm-plan".to_owned())));
        assert_eq!(cx.read(|cx| view.read(cx).detail.as_ref().map(|d| d.machine.clone())).as_deref(), Some("box"));
    }

    fn plugin_rows() -> Value {
        json!({ "plugins": [
            { "machine": "local", "name": "home", "origin": "mine", "enabled": true },
            { "machine": "local", "name": "off", "origin": "mine", "enabled": false },
            { "machine": "local", "name": "team", "origin": "collection", "enabled": true },
            { "machine": "box", "name": "lab", "origin": "mine", "enabled": true },
        ] })
    }

    fn listed(view: &Entity<WorkspaceView>, cx: &VisualTestContext) -> Vec<String> {
        cx.read(|cx| view.read(cx).plugin.read(cx).listed(cx))
    }

    #[gpui::test]
    fn the_plugin_picker_lists_the_machines_own_enabled_plugins_and_follows_the_machine(cx: &mut TestAppContext) {
        let backend = Fake { plugin_list: plugin_rows(), ..Fake::default() };
        let (view, cx) = open(cx, backend, Target::Create { machine: None, existing: false });
        assert_eq!(listed(&view, cx), ["home", "+new"], "this computer's own plugins that are on, then the new row");
        assert_eq!(cx.read(|cx| view.read(cx).plugin.read(cx).chosen().map(str::to_owned)), Some("home".to_owned()), "nothing remembered: the only plugin");
        view.update_in(cx, |v, window, cx| v.machine_picked("box".into(), window, cx));
        assert_eq!(listed(&view, cx), ["lab", "+new"], "another machine, its own list");
    }

    #[gpui::test]
    fn each_machine_starts_on_the_plugin_last_used_there_and_create_sends_the_choice(cx: &mut TestAppContext) {
        let backend = Fake { plugin_list: plugin_rows(), ..Fake::default() };
        let created = backend.created.clone();
        let (view, cx) = open(cx, backend, Target::Create { machine: None, existing: false });
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &super::WorkspaceViewEvent, _| {
                if let super::WorkspaceViewEvent::PluginUsed { machine, plugin } = event {
                    seen.borrow_mut().push((machine.clone(), plugin.clone()));
                }
            })
        });
        view.update(cx, |v, cx| v.set_remembered_plugins(std::collections::BTreeMap::from([("local".to_owned(), "home".to_owned()), ("box".to_owned(), "gone".to_owned())]), cx));
        let chosen = |cx: &VisualTestContext| cx.read(|cx| view.read(cx).plugin.read(cx).chosen().map(str::to_owned));
        assert_eq!(chosen(cx), Some("home".to_owned()));
        view.update_in(cx, |v, window, cx| v.machine_picked("box".into(), window, cx));
        assert_eq!(chosen(cx), Some("lab".to_owned()), "a remembered plugin the machine no longer lists gives way to its only one");
        view.update_in(cx, |v, window, cx| v.machine_picked("local".into(), window, cx));
        assert_eq!(chosen(cx), Some("home".to_owned()), "back on the machine, its choice is back");

        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("GTM plan", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(created.lock().unwrap()[0]["plugin"], "home");
        assert_eq!(*events.borrow(), [("local".to_owned(), Some("home".to_owned()))]);
    }

    #[gpui::test]
    fn the_new_plugin_row_makes_a_plugin_on_the_machine_and_chooses_it(cx: &mut TestAppContext) {
        let backend = Fake { plugin_list: plugin_rows(), ..Fake::default() };
        let made = backend.made_plugins.clone();
        let (view, cx) = open(cx, backend, Target::Create { machine: Some("box".into()), existing: false });
        view.update_in(cx, |v, window, cx| {
            v.plugin.update(cx, |p, cx| {
                p.pick_for_test("+new", window, cx);
                assert!(p.is_naming(), "the name field takes the picker's place");
                p.type_name_for_test("Notes", window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(*made.lock().unwrap(), [json!({ "machine": "box", "name": "notes", "title": "Notes" })]);
        assert_eq!(listed(&view, cx), ["lab", "notes", "+new"]);
        assert_eq!(cx.read(|cx| view.read(cx).plugin.read(cx).chosen().map(str::to_owned)), Some("notes".to_owned()));
        assert!(!cx.read(|cx| view.read(cx).plugin.read(cx).is_naming()));
    }

    #[gpui::test]
    fn picking_another_machine_asks_that_machines_library(cx: &mut TestAppContext) {
        let backend = Fake::default();
        let libraries = backend.libraries.clone();
        let (view, cx) = open(cx, backend, Target::Create { machine: None, existing: false });
        view.update_in(cx, |v, window, cx| v.machine_picked("box".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(*libraries.lock().unwrap(), ["local", "box"]);
    }

    #[gpui::test]
    fn adding_an_existing_folder_sends_the_machine_and_path(cx: &mut TestAppContext) {
        let backend = Fake::default();
        let added = backend.added.clone();
        let (view, cx) = open(cx, backend, Target::Create { machine: Some("box".into()), existing: true });
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "a path is needed");
        view.update_in(cx, |v, window, cx| {
            v.path.update(cx, |s, cx| s.set_value(" /srv/gtm ", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(*added.lock().unwrap(), vec![json!({ "machine": "box", "path": "/srv/gtm" })]);
        assert_eq!(cx.read(|cx| view.read(cx).mode), Mode::Edit);
    }

    #[gpui::test]
    fn the_editor_lists_its_own_workspaces_schedules_by_name_from_its_machine(cx: &mut TestAppContext) {
        let backend =
            Fake { schedules: vec![schedule("box/workspace/ops", "z", "Zebra"), schedule("box/workspace/other", "o", "Other"), schedule("box/workspace/ops", "a", "alpha")], ..Fake::default() };
        let listed = backend.listed.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        assert_eq!(*listed.lock().unwrap(), ["box"], "the schedules are the workspace's machine's");
        assert_eq!(cx.read(|cx| view.read(cx).schedules.iter().map(|s| s.name.clone()).collect::<Vec<_>>()), ["alpha", "Zebra"]);
        assert_eq!(cx.read(|cx| view.read(cx).schedules_load.clone()), super::Load::Ready(()));
    }

    #[gpui::test]
    fn pause_and_resume_call_the_op_for_the_schedule_and_then_the_list_reloads(cx: &mut TestAppContext) {
        let mut paused = schedule("local/workspace/ops", "nightly", "Nightly");
        paused.paused = true;
        let backend = Fake { schedules: vec![schedule("local/workspace/ops", "a", "A"), paused], ..Fake::default() };
        let (actions, listed) = (backend.actions.clone(), backend.listed.clone());
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            v.schedule_action("schedule.pause", "a", window, cx);
            assert!(!v.schedule_actionable(&v.schedules[0]), "its buttons wait while the action runs");
        });
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.schedule_action("schedule.resume", "nightly", window, cx));
        cx.run_until_parked();
        assert_eq!(
            *actions.lock().unwrap(),
            [("schedule.pause".to_owned(), "local/workspace/ops".to_owned(), "a".to_owned()), ("schedule.resume".to_owned(), "local/workspace/ops".to_owned(), "nightly".to_owned())]
        );
        assert_eq!(listed.lock().unwrap().len(), 3, "the load, then one reload per action");
        assert!(cx.read(|cx| view.read(cx).schedules_acting.is_empty()));
    }

    #[gpui::test]
    fn run_here_and_stop_here_flip_the_schedules_switch_on_the_workspaces_machine(cx: &mut TestAppContext) {
        let mut fresh = schedule("box/workspace/ops", "fresh", "Fresh");
        (fresh.on, fresh.new, fresh.stopped) = (false, true, Some("it is new on this machine and not switched on here".into()));
        let backend = Fake { schedules: vec![fresh, schedule("box/workspace/ops", "mine", "Mine")], ..Fake::default() };
        let (actions, listed) = (backend.actions.clone(), backend.listed.clone());
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        let rows = cx.read(|cx| view.read(cx).schedules.iter().map(|s| (s.id.clone(), super::strings::runs_on(super::machine_of(&s.workspace), s.stopped.as_deref()))).collect::<Vec<_>>());
        assert_eq!(rows, [("fresh".to_owned(), "Not on box: it is new on this machine and not switched on here".to_owned()), ("mine".to_owned(), "Runs on box".to_owned()),]);
        assert_eq!(super::strings::runs_on("local", None), "Runs on this computer");
        view.update_in(cx, |v, window, cx| v.schedule_action(super::SWITCH_OP, "fresh", window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.schedule_action(super::SWITCH_OP, "mine", window, cx));
        cx.run_until_parked();
        assert_eq!(
            *actions.lock().unwrap(),
            [("plugin_job.set".to_owned(), "box".to_owned(), "schedule:ops#fresh=true".to_owned()), ("plugin_job.set".to_owned(), "box".to_owned(), "schedule:ops#mine=false".to_owned()),]
        );
        assert_eq!(listed.lock().unwrap().len(), 3, "the list reloads after each switch");
    }

    #[gpui::test]
    fn the_switch_row_says_why_a_schedule_is_off_on_its_machine(cx: &mut TestAppContext) {
        let mut fresh = schedule("box/workspace/ops", "fresh", "Fresh");
        (fresh.on, fresh.new, fresh.stopped) = (false, true, Some("it is new on this machine and not switched on here".into()));
        let mut stopped = schedule("local/workspace/ops", "mine", "Mine");
        stopped.on = false;
        let reason = |s: &Schedule| crate::sidebar_list::off_reason(super::machine_of(&s.workspace), s.on, s.new, s.stopped.as_deref());
        assert_eq!(reason(&fresh).as_deref(), Some("New: off until you turn it on"));
        assert_eq!(reason(&stopped).as_deref(), Some("Off on this computer"));
        assert_eq!(reason(&schedule("box/workspace/ops", "on", "On")), None);
        assert_eq!(super::strings::run_on("box"), "Run on box");
        assert_eq!(super::strings::open_plugin("ops"), "Open ops in Settings");
        let backend = Fake { schedules: vec![fresh], ..Fake::default() };
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        cx.read(|cx| assert!(view.read(cx).schedule_switchable(&view.read(cx).schedules[0]), "the switch takes clicks for a saved job"));
    }

    #[gpui::test]
    fn a_schedule_the_manifest_disables_takes_no_action_and_run_now_calls_schedule_run(cx: &mut TestAppContext) {
        let mut off = schedule("local/workspace/ops", "off", "Off");
        off.disabled = true;
        let backend = Fake { schedules: vec![schedule("local/workspace/ops", "on", "On"), off], ..Fake::default() };
        let actions = backend.actions.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        assert_eq!(cx.read(|cx| view.read(cx).schedules.iter().map(|s| view.read(cx).schedule_actionable(s)).collect::<Vec<_>>()), [false, true]);
        view.update_in(cx, |v, window, cx| {
            v.schedule_action("schedule.run", "off", window, cx);
            v.schedule_action("schedule.run", "on", window, cx);
        });
        cx.run_until_parked();
        assert_eq!(*actions.lock().unwrap(), [("schedule.run".to_owned(), "local/workspace/ops".to_owned(), "on".to_owned())]);
    }

    #[gpui::test]
    fn a_schedule_changed_event_for_this_workspace_reloads_the_list(cx: &mut TestAppContext) {
        let backend = Fake { schedules: vec![schedule("box/workspace/ops", "a", "A")], ..Fake::default() };
        let listed = backend.listed.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        assert_eq!(listed.lock().unwrap().len(), 1);
        let event = |workspace: &str, seq: u64| json!({ "seq": seq, "machine": "box", "type": "schedule.changed", "data": { "machine": "local", "workspace": workspace, "schedule": "a" } });
        crate::daemon::apply_event_for_test(event("local/workspace/elsewhere", 1));
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(listed.lock().unwrap().len(), 1, "another workspace's change is not ours");
        crate::daemon::apply_event_for_test(event("local/workspace/ops", 2));
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(listed.lock().unwrap().len(), 2);
    }

    /// A tab restored with the window opens before the daemon answers. The daemon's next news (its connect) loads it
    /// again, though nothing about the workspace changed.
    #[gpui::test]
    fn an_editor_that_opened_before_the_daemon_answered_loads_on_the_next_news(cx: &mut TestAppContext) {
        let backend = Fake { schedules: vec![schedule("box/workspace/ops", "a", "A")], ..Fake::default() };
        *backend.no_daemon.lock().unwrap() = true;
        let no_daemon = backend.no_daemon.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        assert!(matches!(cx.read(|cx| view.read(cx).load.clone()), super::Load::Failed(_)), "no daemon, no workspace");
        *no_daemon.lock().unwrap() = false;
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!((v.load.clone(), v.library_load.clone(), v.schedules_load.clone()), (super::Load::Ready(()), super::Load::Ready(()), super::Load::Ready(())));
            assert_eq!(v.schedules.len(), 1);
        });
    }

    #[gpui::test]
    fn a_create_form_that_opened_before_the_daemon_answered_lists_its_picks_on_the_next_news(cx: &mut TestAppContext) {
        let backend = Fake::default();
        *backend.no_daemon.lock().unwrap() = true;
        let (no_daemon, libraries) = (backend.no_daemon.clone(), backend.libraries.clone());
        let (view, cx) = open(cx, backend, Target::Create { machine: None, existing: false });
        assert!(matches!(cx.read(|cx| view.read(cx).library_load.clone()), super::Load::Failed(_)));
        *no_daemon.lock().unwrap() = false;
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| view.read(cx).library_load.clone()), super::Load::Ready(()));
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(libraries.lock().unwrap().len(), 2, "a loaded library is not asked again");
    }

    fn spec(id: &str) -> ScheduleSpec {
        ScheduleSpec { id: id.into(), name: String::new(), cron: "0 9 * * 1-5".into(), prompt: "Review the inbox".into(), disabled: false, skip_missed: false }
    }

    fn entry(id: &str) -> Value {
        json!({ "id": id, "cron": "0 9 * * 1-5", "prompt": "Review the inbox", "disabled": false, "on_missed": "run" })
    }

    /// Clears a field and types `text` into it, so its Change subscriptions run as they do for a person.
    fn type_into(cx: &mut VisualTestContext, view: &Entity<WorkspaceView>, field: impl Fn(&WorkspaceView) -> Entity<gpui_base::input::InputState>, text: &str) {
        // Only a drawn field takes the keyboard.
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            let state = field(v);
            state.update(cx, |s, cx| s.set_value("", window, cx));
            state.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    /// Names the row, types a Custom cron and writes its prompt.
    fn fill(cx: &mut VisualTestContext, view: &Entity<WorkspaceView>, at: usize, name: &str, cron: &str, prompt: &str) {
        view.update_in(cx, |v, window, cx| {
            let key = v.schedule_edits[at].key;
            v.pick_repeat(key, super::timing::Repeat::Custom, window, cx);
            v.schedule_edits[at].prompt.update(cx, |s, cx| s.set_value(prompt, window, cx));
        });
        type_into(cx, view, |v| v.schedule_edits[at].name.clone(), name);
        type_into(cx, view, |v| v.schedule_edits[at].cron.clone(), cron);
    }

    #[gpui::test]
    fn the_editor_lists_each_manifest_schedule_with_its_timing_picked(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![spec("daily")], schedules: vec![schedule("local/workspace/ops", "daily", "daily")], ..Fake::default() };
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        let (count, saved, spec_now, typed_cron) = cx.read(|cx| {
            let v = view.read(cx);
            let e = &v.schedule_edits[0];
            (v.schedule_edits.len(), e.saved, e.spec(cx), e.cron.read(cx).value().to_string())
        });
        assert_eq!((count, saved), (1, true));
        assert_eq!(spec_now, spec("daily"), "the picker writes back the cron it read");
        assert_eq!(typed_cron, "", "a weekday cron opens on the Weekdays preset, not the cron field");
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "an untouched load has nothing to save");
        assert!(!cx.read(|cx| view.read(cx).dirty(cx)));
    }

    #[gpui::test]
    fn add_schedule_waits_for_a_valid_row_and_save_sends_the_whole_list(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![spec("daily")], ..Fake::default() };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| v.add_schedule(window, cx));
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| (view.read(cx).schedule_edits.len(), view.read(cx).schedule_edits[1].saved, view.read(cx).schedule_edits[1].open)), (2, false, true));
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "the new row has no name");
        fill(cx, &view, 1, "Weekly digest", "0 9 * *", "Summarise");
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "four cron fields");
        fill(cx, &view, 1, "Weekly digest", "0 9 * * 1", "");
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "no prompt");
        fill(cx, &view, 1, "Weekly digest", "0 9 * * 1", "Summarise");
        view.update_in(cx, |v, _, _| v.schedule_edits[1].skip_missed = true);
        view.update_in(cx, |v, window, cx| v.submit(window, cx));
        cx.run_until_parked();
        let sent = updated.lock().unwrap().clone();
        assert_eq!(
            sent,
            vec![json!({ "workspace": "local/workspace/ops", "schedules": [
            entry("daily"),
            { "id": "weekly-digest", "name": "Weekly digest", "cron": "0 9 * * 1", "prompt": "Summarise", "disabled": false, "on_missed": "skip" },
        ] })]
        );
    }

    #[gpui::test]
    fn a_new_schedules_id_follows_its_name_until_the_id_is_typed(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake::default(), edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| v.add_schedule(window, cx));
        let id = |cx: &mut VisualTestContext| cx.read(|cx| view.read(cx).schedule_edits[0].id.read(cx).value().to_string());
        type_into(cx, &view, |v| v.schedule_edits[0].name.clone(), "Morning review");
        assert_eq!(id(cx), "morning-review");
        view.update_in(cx, |v, _, cx| {
            v.schedule_edits[0].advanced = true;
            cx.notify();
        });
        type_into(cx, &view, |v| v.schedule_edits[0].id.clone(), "am");
        type_into(cx, &view, |v| v.schedule_edits[0].name.clone(), "Morning review 2");
        assert_eq!(id(cx), "am", "a typed ID stays");
    }

    #[gpui::test]
    fn the_weekly_picker_writes_its_cron_and_the_machine_previews_it(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![spec("daily")], ..Fake::default() };
        let previews = backend.previews.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            let key = v.schedule_edits[0].key;
            v.toggle_schedule(key, window, cx);
            v.pick_repeat(key, super::timing::Repeat::Weekly, window, cx);
        });
        type_into(cx, &view, |v| v.schedule_edits[0].at.clone(), "18:30");
        assert_eq!(cx.read(|cx| view.read(cx).schedule_edits[0].spec(cx).cron), "30 18 * * 1");
        assert_eq!(previews.lock().unwrap().last().cloned(), Some(("box".to_owned(), "30 18 * * 1".to_owned())), "the workspace's machine says when it comes due");
        type_into(cx, &view, |v| v.schedule_edits[0].at.clone(), "7pm");
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "a time that does not parse blocks Save");
    }

    #[gpui::test]
    fn open_schedule_unfolds_that_schedule_once_the_manifest_loads(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![spec("daily"), spec("weekly")], ..Fake::default() };
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            v.detail = None;
            v.open_schedule("weekly", window, cx);
            v.load_detail(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| view.read(cx).schedule_edits.iter().map(|e| e.open).collect::<Vec<_>>()), vec![false, true]);
    }

    #[gpui::test]
    fn a_cron_the_machine_refuses_blocks_save(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![spec("daily")], ..Fake::default() };
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            let key = v.schedule_edits[0].key;
            v.toggle_schedule(key, window, cx);
        });
        fill(cx, &view, 0, "Daily", "x 9 * * *", "Review");
        let problems = cx.read(|cx| {
            let v = view.read(cx);
            v.schedule_edits[0].problems(&v.schedule_specs(cx), cx)
        });
        assert_eq!(problems.when, Some(("cron \"x 9 * * *\" is not valid".to_owned(), false)));
        assert!(!cx.read(|cx| view.read(cx).ready(cx)));
    }

    #[gpui::test]
    fn an_edit_marks_the_page_unsaved_and_discard_restores_it(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![spec("daily")], ..Fake::default() };
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("Ops 2", window, cx));
            v.schedule_edits[0].disabled = true;
        });
        assert!(cx.read(|cx| view.read(cx).dirty(cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("ws-unsaved").is_some(), "the header says so");
        view.update_in(cx, |v, window, cx| v.discard(window, cx));
        assert!(!cx.read(|cx| view.read(cx).dirty(cx)));
        assert_eq!(cx.read(|cx| (view.read(cx).name.read(cx).value().to_string(), view.read(cx).schedule_edits[0].disabled)), ("ops".to_owned(), false));
    }

    #[gpui::test]
    fn the_tool_filter_narrows_both_lists_and_packages_group_by_plugin(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake::default(), edit("local/workspace/ops"));
        type_into(cx, &view, |v| v.tool_filter.clone(), "DN");
        let ids = |rows: Vec<Check>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(cx.read(|cx| (ids(view.read(cx).mcp_rows()), ids(view.read(cx).skill_rows()))), (vec!["dns".to_owned()], Vec::<String>::new()));
        assert_eq!(super::plugin_of("ktrlr:ktrlr-mcp-only"), "ktrlr");
        assert_eq!(super::plugin_of("dns"), "");
        assert_eq!(super::short_path("/Users/me/plugins/personal/workspaces/3d"), "\u{2026}/personal/workspaces/3d");
        assert_eq!(super::short_path("/ws/ops"), "/ws/ops");
    }

    #[gpui::test]
    fn removing_the_saved_schedule_sends_the_list_without_it(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![spec("daily")], ..Fake::default() };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            let key = v.schedule_edits[0].key;
            v.remove_schedule(key, cx);
            assert!(v.schedule_edits.is_empty());
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(*updated.lock().unwrap(), vec![json!({ "workspace": "local/workspace/ops", "schedules": [] })]);
    }

    #[gpui::test]
    fn an_edit_of_the_name_alone_sends_no_schedules(cx: &mut TestAppContext) {
        let backend = Fake { specs: vec![ScheduleSpec { name: String::new(), ..spec("daily") }], ..Fake::default() };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("Ops", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(*updated.lock().unwrap(), vec![json!({ "workspace": "local/workspace/ops", "name": "Ops" })]);
    }

    /// The title column and the fields of the Workspace section, after a frame at `width`.
    fn workspace_section(cx: &mut VisualTestContext, width: f32) -> (Bounds<Pixels>, Bounds<Pixels>) {
        cx.simulate_resize(size(px(width), px(900.0)));
        cx.run_until_parked();
        // The first frame measures the width; the second draws the layout it picks.
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
        let aside = cx.debug_bounds("ws-section-workspace-aside").expect("the section title is drawn");
        let body = cx.debug_bounds("ws-section-workspace-body").expect("the section fields are drawn");
        (aside, body)
    }

    #[gpui::test]
    fn a_wide_pane_sets_each_section_title_beside_its_fields_and_a_narrow_one_above(cx: &mut TestAppContext) {
        let (_, cx) = open(cx, Fake::default(), edit("local/workspace/homelab"));
        let (aside, body) = workspace_section(cx, 1000.0);
        assert!(body.left() >= aside.right() && body.top() == aside.top(), "two columns: {aside:?} {body:?}");
        let (aside, body) = workspace_section(cx, 480.0);
        assert!(body.top() >= aside.bottom() && body.left() == aside.left(), "stacked: {aside:?} {body:?}");
    }

    #[gpui::test]
    fn the_new_workspace_form_uses_the_same_sections(cx: &mut TestAppContext) {
        let (_, cx) = open(cx, Fake::default(), Target::Create { machine: None, existing: false });
        let (aside, body) = workspace_section(cx, 1000.0);
        assert!(body.left() >= aside.right(), "two columns: {aside:?} {body:?}");
        assert!(cx.debug_bounds("ws-section-tools-aside").is_some(), "MCP servers and skills sit in Tools");
    }

    #[gpui::test]
    fn tab_reaches_each_mcp_and_skill_switch_and_space_flips_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake::default(), edit("local/workspace/homelab"));
        let fields = cx.read(|cx| view.read(cx).fields(cx));
        let at = |f: Field| fields.iter().position(|x| *x == f).unwrap();
        assert!(!fields.contains(&Field::Command), "a preset's command stays folded");
        assert!(at(Field::Filter) < at(Field::Toggle(Pick::Mcp, 0)) && at(Field::Toggle(Pick::Skill, 0)) < at(Field::Context), "the switches sit between the filter and the context");
        view.update_in(cx, |v, window, cx| v.focus_handle_of(Field::Filter, cx).focus(window, cx));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert!(cx.update(|window, cx| view.read(cx).focus_handle_of(Field::Toggle(Pick::Mcp, 0), cx).is_focused(window)), "Tab moves from the filter onto the first switch");
        assert_eq!(cx.read(|cx| view.read(cx).mcps.clone()), vec!["dns", "gone"]);
        crate::ui::switch::tests::press(cx, "space");
        assert_eq!(cx.read(|cx| view.read(cx).mcps.clone()), vec!["gone"], "space turned dns off");
    }

    #[test]
    fn the_delete_question_names_the_machine_and_what_goes() {
        use super::strings::delete_detail;
        assert_eq!(delete_detail("homelab", "This computer", false, 3), "homelab: its folder moves to the Trash on This computer and 3 chats are deleted.");
        assert_eq!(delete_detail("gtm", "box", true, 2), "gtm is only unregistered on box. Its folder and files stay where they are.");
    }
}
