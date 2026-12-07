//! The workspace editor as a pane (`{ "view": "workspace", "props": { "workspace": id } }`):
//! an agent workspace's name, command, MCP servers, skill packages and context,
//! saved through `workspace.update`. With `props.machine` and no workspace it
//! makes one (`workspace.create`), or with `props.existing` registers a folder
//! (`workspace.add`), and then shows the new workspace. The daemon owns
//! everything; the view only reads and writes through `Backend`. The window
//! owns the Delete flow, since it asks first and closes panes.

mod data;
pub mod strings;

use crate::ui::tokens;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

/// The params key of an idempotent write (the daemon's `op_ids::KEY`).
const KEY_PARAM: &str = "op_id";

pub use data::{Backend, DaemonBackend, Detail, Form, Library, NoDaemon, Schedule, ScheduleSpec};

use crate::daemon::LOCAL_MACHINE;
use crate::new_session::{Failure, machine_items, slugify};
use crate::settings::{self, color as c, z};
use crate::ui::form::{error_band, form_field, text_area_field, text_field};
use crate::ui::form_section::{self, Columns, Section};
use crate::ui::{self, Button, ButtonKind, Icon, Select, SelectEvent, SelectItem};

pub const VIEW: &str = "workspace";

/// What the view tells the window.
pub enum WorkspaceViewEvent {
    /// The workspace at `id` is called `name`: a create made it, or a save renamed it.
    Changed { id: String, name: String },
    /// The Delete button: the window asks first.
    Delete(String),
}

impl EventEmitter<WorkspaceViewEvent> for WorkspaceView {}

/// What a pane's props ask the view to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Edit(String),
    Create {
        machine: Option<String>,
        existing: bool,
    },
}

impl Target {
    pub fn from_props(props: &Value) -> Target {
        match props["workspace"].as_str().filter(|w| !w.is_empty()) {
            Some(id) => Target::Edit(id.to_owned()),
            None => Target::Create {
                machine: props["machine"]
                    .as_str()
                    .filter(|m| !m.is_empty())
                    .map(str::to_owned),
                existing: props["existing"] == true,
            },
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
    Dir,
    Path,
    Name,
    Preset,
    Command,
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
    let row = |id: &str, detail: &str, missing: bool| Check {
        id: id.to_owned(),
        detail: detail.to_owned(),
        checked: selected.iter().any(|s| s == id),
        missing,
    };
    options
        .iter()
        .map(|(id, detail)| row(id, detail, false))
        .chain(
            missing
                .iter()
                .filter(|m| options.iter().all(|(id, _)| id != *m))
                .map(|id| row(id, "", true)),
        )
        .collect()
}

/// One schedule row of the manifest while it is being edited.
struct ScheduleEdit {
    /// Stable across removals, so element ids and handlers keep pointing at their row.
    key: u64,
    /// It came from the daemon: its ID names a schedule that exists, so it is fixed.
    saved: bool,
    id: Entity<InputState>,
    name: Entity<InputState>,
    cron: Entity<InputState>,
    prompt: Entity<TextareaState>,
    disabled: bool,
    skip_missed: bool,
    _subscriptions: Vec<Subscription>,
}

impl ScheduleEdit {
    fn spec(&self, cx: &App) -> ScheduleSpec {
        let id = self.id.read(cx).value().trim().to_owned();
        ScheduleSpec {
            name: data::unnamed(&id, self.name.read(cx).value().trim().to_owned()),
            id,
            cron: self.cron.read(cx).value().trim().to_owned(),
            prompt: self.prompt.read(cx).value().trim().to_owned(),
            disabled: self.disabled,
            skip_missed: self.skip_missed,
        }
    }

    fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.id.read(cx).focus_handle(cx).is_focused(window)
            || self.name.read(cx).focus_handle(cx).is_focused(window)
            || self.cron.read(cx).focus_handle(cx).is_focused(window)
            || self.prompt.read(cx).focus_handle(cx).is_focused(window)
    }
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
    preset: Entity<Select>,
    dir: Entity<InputState>,
    path: Entity<InputState>,
    name: Entity<InputState>,
    command: Entity<TextareaState>,
    context: Entity<TextareaState>,
    busy: bool,
    failure: Option<Failure>,
    /// A write the machine did not answer, as sent without its key, and the key: sending the same write again repeats
    /// the key, so a write that did apply is not done twice or refused (t-5bu7d5ay).
    unanswered: Option<(Value, String)>,
    /// The same for a schedule action: its op, its input without the key, and the key.
    schedule_unanswered: Option<(String, Value, String)>,
    schedule_edits: Vec<ScheduleEdit>,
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
    pub fn new(
        backend: Arc<dyn Backend>,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let machines = cx.new(|cx| Select::new("ws-machine", window, cx));
        let preset = cx.new(|cx| {
            let mut select = Select::new("ws-preset", window, cx);
            select.set_placeholder("Loading\u{2026}", cx);
            select
        });
        let dir = cx.new(|cx| InputState::new(window, cx).placeholder("Named after the workspace"));
        let path = cx.new(|cx| InputState::new(window, cx).placeholder(strings::PATH_PLACEHOLDER));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name the workspace"));
        let command = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("The agent command, for example claude")
                .rows(3)
        });
        let context = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Standing instructions for the agent. They become its AGENTS.md.")
                .rows(8)
        });
        let changed = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| {
            if let InputEvent::Change = event {
                this.failure = None;
                cx.notify();
            }
        };
        let mut subscriptions = vec![
            cx.subscribe_in(
                &machines,
                window,
                |this, _, SelectEvent::Change(item), window, cx| {
                    this.machine_picked(item.value.to_string(), window, cx)
                },
            ),
            cx.subscribe_in(
                &preset,
                window,
                |this, _, SelectEvent::Change(item), window, cx| {
                    this.preset_picked(item, window, cx)
                },
            ),
            cx.subscribe_in(&dir, window, move |this, _, event: &InputEvent, _, cx| {
                changed(this, event, cx)
            }),
            cx.subscribe_in(&path, window, move |this, _, event: &InputEvent, _, cx| {
                changed(this, event, cx)
            }),
            cx.subscribe_in(&name, window, move |this, _, event: &InputEvent, _, cx| {
                changed(this, event, cx)
            }),
            cx.subscribe_in(
                &context,
                window,
                move |this, _, event: &InputEvent, _, cx| changed(this, event, cx),
            ),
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
            if weak
                .update(cx, |this, cx| {
                    this.on_keystroke(&event.keystroke, window, cx)
                })
                .unwrap_or(false)
            {
                cx.stop_propagation();
            }
        }));
        let (mode, id, machine) = match target {
            Target::Edit(id) => (Mode::Edit, Some(id), LOCAL_MACHINE.to_owned()),
            Target::Create { machine, existing } => (
                if existing { Mode::Add } else { Mode::Create },
                None,
                machine.unwrap_or_else(|| LOCAL_MACHINE.to_owned()),
            ),
        };
        let mut view = WorkspaceView {
            backend,
            mode,
            id,
            machine,
            machine_items: Vec::new(),
            detail: None,
            library: Library::default(),
            load: if mode == Mode::Edit {
                Load::Loading
            } else {
                Load::Ready(())
            },
            library_load: Load::Loading,
            mcps: Vec::new(),
            skills: Vec::new(),
            machines,
            preset,
            dir,
            path,
            name,
            command,
            context,
            busy: false,
            failure: None,
            unanswered: None,
            schedule_unanswered: None,
            schedule_edits: Vec::new(),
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
        crate::daemon::watch_view_in(window, cx, |this, window, cx| {
            this.on_daemon_news(window, cx)
        })
        .detach();
        if mode == Mode::Edit {
            view.load_detail(window, cx);
        } else {
            view.sync_machines(cx);
            // A machine that cannot take a workspace is no default: the form opens on this computer.
            if view
                .machine_items
                .iter()
                .any(|i| i.value == view.machine && i.disabled)
            {
                view.machine = LOCAL_MACHINE.to_owned();
                view.sync_machines_selection(cx);
            }
            view.load_library(window, cx);
        }
        view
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
        let moved = self
            .id
            .as_deref()
            .is_some_and(|id| crate::daemon::schedule_changes(id) != self.schedule_changes_seen);
        if self.detail.is_some() && (moved || matches!(self.schedules_load, Load::Failed(_))) {
            self.load_schedules(window, cx);
        }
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

    /// Run here moves a schedule to the machine that serves this workspace. The manifest's disabled flag does not matter: the owner is who would fire it once enabled.
    fn schedule_ownable(&self, schedule: &Schedule) -> bool {
        !schedule.owned_here && !self.schedules_acting.contains(&schedule.id)
    }

    fn schedule_action(
        &mut self,
        op: &'static str,
        schedule_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(workspace), Some(schedule)) = (
            self.id.clone(),
            self.schedules.iter().find(|s| s.id == schedule_id).cloned(),
        ) else {
            return;
        };
        let allowed = if op == "schedule.own" {
            self.schedule_ownable(&schedule)
        } else {
            self.schedule_actionable(&schedule)
        };
        if !allowed {
            return;
        }
        self.schedules_acting.insert(schedule.id.clone());
        self.failure = None;
        cx.notify();
        let input = json!({ "workspace": workspace, "schedule": schedule.id });
        let mut sent = input.clone();
        if let Some((_, _, key)) = self
            .schedule_unanswered
            .as_ref()
            .filter(|(same_op, same, _)| same_op == op && *same == input)
        {
            sent[KEY_PARAM] = json!(key);
        }
        self.load(
            window,
            cx,
            move |b| b.schedule_action(op, sent),
            move |this, result, window, cx| {
                this.schedules_acting.remove(&schedule.id);
                this.schedule_unanswered = result
                    .as_ref()
                    .err()
                    .and_then(|f| f.op_id.clone())
                    .map(|key| (op.to_owned(), input, key));
                if let Err(failure) = result {
                    this.failure = Some(failure);
                }
                this.load_schedules(window, cx);
                cx.notify();
            },
        );
    }

    fn schedule_row(&self, index: usize, schedule: &Schedule, cx: &mut Context<Self>) -> Div {
        let actionable = self.schedule_actionable(schedule);
        let state = if schedule.disabled {
            Some(strings::STATE_DISABLED)
        } else if !schedule.enabled_here {
            Some(strings::STATE_OFF_HERE)
        } else if schedule.paused {
            Some(strings::STATE_PAUSED)
        } else {
            None
        };
        let next = schedule.next.as_deref().map_or_else(
            || strings::NO_NEXT.to_owned(),
            |at| format!("Next: {}", ui::time::local_date_time(at)),
        );
        let last = match &schedule.last {
            None => strings::NEVER_RUN.to_owned(),
            Some(last) => match last.error.as_deref().filter(|_| last.status == "failed") {
                Some(error) => format!("Last: {} failed, {error}", ui::ago_long(&last.at)),
                None => format!("Last: {} {}", ui::ago_long(&last.at), last.status),
            },
        };
        let (pause_op, pause_label) = if schedule.paused {
            ("schedule.resume", strings::RESUME)
        } else {
            ("schedule.pause", strings::PAUSE)
        };
        let (pause_id, run_id, own_id) = (
            schedule.id.clone(),
            schedule.id.clone(),
            schedule.id.clone(),
        );
        let owner = strings::runs_on(schedule.owner.as_deref(), schedule.owned_here);
        let ownable = self.schedule_ownable(schedule);
        let dim = |text: String| {
            div()
                .min_w_0()
                .truncate()
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .child(text)
        };
        div()
            .flex()
            .items_center()
            .gap(z(10.0))
            .px(z(8.0))
            .py(z(6.0))
            .rounded(z(tokens::radius::LG))
            .when(schedule.disabled, |d| d.opacity(tokens::fade::INACTIVE))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(z(2.0))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(z(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(z(tokens::text::FIELD))
                                    .text_color(c("foreground"))
                                    .child(schedule.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(z(tokens::text::CAPTION))
                                    .text_color(c("dim"))
                                    .font_family(settings::get().font_family.clone())
                                    .child(schedule.cron.clone()),
                            )
                            .when_some(state, |d, state| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(z(tokens::text::CAPTION))
                                        .text_color(c("muted"))
                                        .child(state),
                                )
                            }),
                    )
                    .child(dim(owner))
                    .child(dim(next))
                    .child(dim(last)),
            )
            // Pause and Resume differ in width: a fixed slot keeps Run now in place when the label flips.
            .child(
                div().flex().flex_none().w(z(104.0)).child(
                    Button::new(
                        ("ws-schedule-pause", index),
                        pause_label,
                        ButtonKind::Secondary,
                    )
                    .grow()
                    .disabled(!actionable)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.schedule_action(pause_op, &pause_id, window, cx)
                    })),
                ),
            )
            .child(
                Button::new(
                    ("ws-schedule-own", index),
                    strings::RUN_HERE,
                    ButtonKind::Secondary,
                )
                .disabled(!ownable)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.schedule_action("schedule.own", &own_id, window, cx)
                })),
            )
            .child(
                Button::new(
                    ("ws-schedule-run", index),
                    strings::RUN_NOW,
                    ButtonKind::Secondary,
                )
                .disabled(!actionable)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.schedule_action("schedule.run", &run_id, window, cx)
                })),
            )
    }

    fn new_schedule_edit(
        &mut self,
        spec: &ScheduleSpec,
        saved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ScheduleEdit {
        let key = self.next_schedule_key;
        self.next_schedule_key += 1;
        let field =
            |placeholder: String, value: &str, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut state = InputState::new(window, cx).placeholder(placeholder);
                    state.set_value(value.to_owned(), window, cx);
                    state
                })
            };
        let id = field(
            strings::SCHEDULE_ID_PLACEHOLDER.to_owned(),
            &spec.id,
            window,
            cx,
        );
        let name_placeholder = if saved {
            spec.id.clone()
        } else {
            strings::SCHEDULE_NAME_PLACEHOLDER.to_owned()
        };
        let name = field(name_placeholder, &spec.name, window, cx);
        let cron = field(
            strings::SCHEDULE_CRON_PLACEHOLDER.to_owned(),
            &spec.cron,
            window,
            cx,
        );
        let prompt = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .placeholder(strings::SCHEDULE_PROMPT_PLACEHOLDER)
                .rows(3);
            state.set_value(spec.prompt.clone(), window, cx);
            state
        });
        let changed = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| {
            if let InputEvent::Change = event {
                this.failure = None;
                cx.notify();
            }
        };
        let _subscriptions = vec![
            cx.subscribe_in(&id, window, move |this, _, event: &InputEvent, _, cx| {
                changed(this, event, cx)
            }),
            cx.subscribe_in(&name, window, move |this, _, event: &InputEvent, _, cx| {
                changed(this, event, cx)
            }),
            cx.subscribe_in(&cron, window, move |this, _, event: &InputEvent, _, cx| {
                changed(this, event, cx)
            }),
            cx.subscribe_in(
                &prompt,
                window,
                move |this, _, event: &InputEvent, _, cx| changed(this, event, cx),
            ),
        ];
        ScheduleEdit {
            key,
            saved,
            id,
            name,
            cron,
            prompt,
            disabled: spec.disabled,
            skip_missed: spec.skip_missed,
            _subscriptions,
        }
    }

    fn schedule_specs(&self, cx: &App) -> Vec<ScheduleSpec> {
        self.schedule_edits.iter().map(|e| e.spec(cx)).collect()
    }

    fn schedule_focused(&self, window: &Window, cx: &App) -> bool {
        self.schedule_edits.iter().any(|e| e.has_focus(window, cx))
    }

    fn add_schedule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let edit = self.new_schedule_edit(&ScheduleSpec::default(), false, window, cx);
        edit.id.read(cx).focus_handle(cx).focus(window, cx);
        self.schedule_edits.push(edit);
        self.failure = None;
        cx.notify();
    }

    fn remove_schedule(&mut self, key: u64, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.schedule_edits.retain(|e| e.key != key);
        self.failure = None;
        cx.notify();
    }

    fn edit_schedule(
        &mut self,
        key: u64,
        change: impl FnOnce(&mut ScheduleEdit),
        cx: &mut Context<Self>,
    ) {
        if !self.editable() {
            return;
        }
        if let Some(edit) = self.schedule_edits.iter_mut().find(|e| e.key == key) {
            change(edit);
            self.failure = None;
            cx.notify();
        }
    }

    fn schedule_card(
        &self,
        index: usize,
        edit: &ScheduleEdit,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = edit.key;
        let editable = self.editable();
        let runtime = self
            .schedules
            .iter()
            .find(|s| edit.saved && s.id == edit.id.read(cx).value().trim());
        let (id_focused, name_focused, cron_focused) = (
            edit.id.read(cx).focus_handle(cx).is_focused(window),
            edit.name.read(cx).focus_handle(cx).is_focused(window),
            edit.cron.read(cx).focus_handle(cx).is_focused(window),
        );
        let prompt_focused = edit.prompt.read(cx).focus_handle(cx).is_focused(window);
        let runtime_row = runtime.map(|schedule| self.schedule_row(index, schedule, cx));
        let missed = ui::segmented()
            .child(
                ui::segment(
                    ("ws-schedule-missed-run", key),
                    strings::MISSED_RUN,
                    None,
                    !edit.skip_missed,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit_schedule(key, |e| e.skip_missed = false, cx)
                })),
            )
            .child(
                ui::segment(
                    ("ws-schedule-missed-skip", key),
                    strings::MISSED_SKIP,
                    None,
                    edit.skip_missed,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit_schedule(key, |e| e.skip_missed = true, cx)
                })),
            );
        div()
            .flex()
            .flex_col()
            .gap(z(10.0))
            .p(z(12.0))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(c("border"))
            .children(runtime_row)
            .child(
                div()
                    .flex()
                    .gap(z(10.0))
                    .child(div().flex_1().min_w_0().child(text_field(
                        strings::SCHEDULE_ID,
                        false,
                        &edit.id,
                        id_focused,
                    )))
                    .child(div().flex_1().min_w_0().child(text_field(
                        strings::NAME,
                        true,
                        &edit.name,
                        name_focused,
                    )))
                    .child(div().flex_1().min_w_0().child(text_field(
                        strings::SCHEDULE_CRON,
                        false,
                        &edit.cron,
                        cron_focused,
                    ))),
            )
            .child(div().id(("ws-schedule-prompt", key)).child(text_area_field(
                strings::SCHEDULE_PROMPT,
                false,
                &edit.prompt,
                prompt_focused,
                76.0,
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(12.0))
                    .child(
                        div()
                            .text_size(z(tokens::text::BODY))
                            .text_color(c("muted"))
                            .child(strings::ON_MISSED),
                    )
                    .child(missed)
                    .child(
                        div()
                            .id(("ws-schedule-disabled", key))
                            .flex()
                            .items_center()
                            .gap(z(8.0))
                            .h(z(30.0))
                            .px(z(8.0))
                            .rounded(z(tokens::radius::LG))
                            .when(editable, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))))
                            .when(!editable, |d| d.cursor(CursorStyle::OperationNotAllowed))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_schedule(key, |e| e.disabled = !e.disabled, cx)
                            }))
                            .child(
                                ui::Switch::new(
                                    ("ws-schedule-disabled-switch", key),
                                    edit.disabled,
                                )
                                .disabled(!editable)
                                .label(strings::SCHEDULE_DISABLED)
                                .on_change({
                                    let view = cx.entity();
                                    move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.edit_schedule(
                                                key,
                                                |e| e.disabled = !e.disabled,
                                                cx,
                                            )
                                        })
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .text_size(z(tokens::text::FIELD))
                                    .text_color(c("foreground"))
                                    .when(!editable, |d| d.opacity(tokens::fade::DISABLED))
                                    .child(strings::SCHEDULE_DISABLED),
                            ),
                    )
                    .child(div().flex_1())
                    .when(!self.read_only(), |d| {
                        d.child(
                            Button::new(
                                ("ws-schedule-remove", key),
                                strings::REMOVE_SCHEDULE,
                                ButtonKind::Secondary,
                            )
                            .disabled(!editable)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_schedule(key, cx)),
                            ),
                        )
                    }),
            )
    }

    fn schedule_section(&self, window: &Window, cx: &mut Context<Self>) -> Section {
        let quiet = |text: String| {
            div()
                .px(z(4.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("dim"))
                .child(text)
        };
        let now = self.schedule_specs(cx);
        let problem = self
            .detail
            .as_ref()
            .filter(|d| d.schedules != now)
            .and_then(|_| data::schedule_problem(&now));
        let status = match &self.schedules_load {
            Load::Failed(message) => Some(quiet(format!("Could not list their state: {message}"))),
            _ => None,
        };
        let empty = self.schedule_edits.is_empty().then(|| {
            quiet(
                if self.load == Load::Ready(()) {
                    strings::NO_SCHEDULES
                } else {
                    strings::SCHEDULES_LOADING
                }
                .to_owned(),
            )
        });
        let cards = div().flex().flex_col().gap(z(10.0)).children(
            self.schedule_edits
                .iter()
                .enumerate()
                .map(|(i, e)| self.schedule_card(i, e, window, cx)),
        );
        let body = div()
            .flex()
            .flex_col()
            .gap(z(10.0))
            .children(status)
            .children(empty)
            .child(cards)
            .children(problem.map(quiet))
            .when(!self.read_only(), |d| {
                d.child(
                    div().flex().child(
                        Button::new(
                            "ws-schedule-add",
                            strings::ADD_SCHEDULE,
                            ButtonKind::Secondary,
                        )
                        .disabled(!self.editable())
                        .on_click(cx.listener(|this, _, window, cx| this.add_schedule(window, cx))),
                    ),
                )
            });
        Section::new(
            "ws-section-schedules",
            strings::SCHEDULES,
            strings::SCHEDULES_ABOUT,
            body,
        )
    }

    fn apply_detail(&mut self, detail: Detail, window: &mut Window, cx: &mut Context<Self>) {
        self.name
            .update(cx, |s, cx| s.set_value(detail.name.clone(), window, cx));
        self.command
            .update(cx, |s, cx| s.set_value(detail.command.clone(), window, cx));
        self.context
            .update(cx, |s, cx| s.set_value(detail.context.clone(), window, cx));
        self.mcps = detail.mcps.clone();
        self.skills = detail.skills.clone();
        self.schedule_edits = detail
            .schedules
            .iter()
            .map(|spec| self.new_schedule_edit(spec, true, window, cx))
            .collect();
        self.detail = Some(detail);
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
                            && let Some(first) =
                                this.library.presets.first().map(|p| p.command.clone())
                        {
                            this.command
                                .update(cx, |s, cx| s.set_value(first, window, cx));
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
        if typed.is_empty() {
            slugify(&form.name)
        } else {
            typed
        }
    }

    fn ready(&self, cx: &App) -> bool {
        if self.busy || !self.editable() {
            return false;
        }
        let form = self.form(cx);
        match self.mode {
            Mode::Edit => {
                !form.name.is_empty()
                    && !form.command.is_empty()
                    && self
                        .detail
                        .as_ref()
                        .is_some_and(|d| data::update_input(d, &form).is_some())
                    && data::schedule_problem(&form.schedules).is_none()
            }
            Mode::Create => {
                !form.name.is_empty()
                    && !form.command.is_empty()
                    && !self.effective_dir(&form, cx).is_empty()
            }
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
                let Some(input) = self
                    .detail
                    .as_ref()
                    .and_then(|d| data::update_input(d, &form))
                else {
                    return;
                };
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
                                cx.emit(WorkspaceViewEvent::Changed {
                                    id,
                                    name: form.name,
                                });
                                this.load_detail(window, cx);
                            }
                            Err(failure) => this.failure = Some(failure),
                        }
                        cx.notify();
                    },
                );
            }
            Mode::Create => {
                let input =
                    data::create_input(&self.machine, &self.effective_dir(&form, cx), &form);
                let sent = self.keyed(&input);
                self.load(
                    window,
                    cx,
                    move |b| b.create(sent),
                    move |this, result, window, cx| this.made(&input, result, window, cx),
                );
            }
            Mode::Add => {
                let input =
                    json!({ "machine": self.machine, "path": self.path.read(cx).value().trim() });
                let sent = self.keyed(&input);
                self.load(
                    window,
                    cx,
                    move |b| b.add(sent),
                    move |this, result, window, cx| this.made(&input, result, window, cx),
                );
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
        self.unanswered = result
            .as_ref()
            .err()
            .and_then(|f| f.op_id.clone())
            .map(|key| (input.clone(), key));
    }

    /// A create or an add answered: the view now edits the workspace it made.
    fn made(
        &mut self,
        input: &Value,
        result: Result<Value, Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        self.answered(input, &result);
        match result {
            Ok(row) => match row["id"].as_str() {
                Some(id) => {
                    self.id = Some(id.to_owned());
                    self.mode = Mode::Edit;
                    self.detail = None;
                    cx.emit(WorkspaceViewEvent::Changed {
                        id: id.to_owned(),
                        name: row["name"].as_str().unwrap_or_default().to_owned(),
                    });
                    self.load_detail(window, cx);
                }
                None => {
                    self.failure = Some(Failure {
                        message: "The daemon made the workspace but sent no id.".into(),
                        hint: String::new(),
                        op_id: None,
                    })
                }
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
        let selected = self
            .machine_items
            .iter()
            .find(|i| i.value == self.machine)
            .cloned();
        self.machines
            .update(cx, |select, cx| select.set_selected(selected, cx));
    }

    /// The preset whose command the text holds, else Custom.
    fn sync_preset(&mut self, cx: &mut Context<Self>) {
        let current = self.command.read(cx).value().trim().to_owned();
        let mut items: Vec<SelectItem> = self.library.presets.iter().map(preset_item).collect();
        items.push(SelectItem::new("", strings::CUSTOM).icon(Icon::Code));
        let chosen = self
            .library
            .presets
            .iter()
            .find(|p| p.command.trim() == current)
            .map_or("", |p| p.id.as_str())
            .to_owned();
        let selected = items.iter().find(|i| i.value.as_ref() == chosen).cloned();
        let placeholder = if self.library_load == Load::Loading {
            "Loading\u{2026}"
        } else {
            "Pick an agent"
        };
        self.preset.update(cx, |select, cx| {
            select.set_items(items, cx);
            select.set_selected(selected, cx);
            select.set_placeholder(placeholder, cx);
        });
    }

    fn preset_picked(&mut self, item: &SelectItem, window: &mut Window, cx: &mut Context<Self>) {
        self.failure = None;
        match self
            .library
            .presets
            .iter()
            .find(|p| p.id == item.value.as_ref())
            .map(|p| p.command.clone())
        {
            Some(command) => self
                .command
                .update(cx, |s, cx| s.set_value(command, window, cx)),
            None => self.command.read(cx).focus_handle(cx).focus(window, cx),
        }
        self.sync_preset(cx);
        cx.notify();
    }

    fn toggle(&mut self, pick: Pick, id: &str, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let list = if pick == Pick::Mcp {
            &mut self.mcps
        } else {
            &mut self.skills
        };
        match list.iter().position(|e| e == id) {
            Some(at) => {
                list.remove(at);
            }
            None => list.push(id.to_owned()),
        }
        self.failure = None;
        cx.notify();
    }

    fn fields(&self) -> Vec<Field> {
        let mut fields = Vec::new();
        if self.mode != Mode::Edit && self.many_machines() {
            fields.push(Field::Machine);
        }
        if self.mode == Mode::Add {
            fields.push(Field::Path);
            return fields;
        }
        if self.mode == Mode::Create {
            fields.push(Field::Dir);
        }
        fields.extend([Field::Name, Field::Preset, Field::Command]);
        fields.extend((0..self.mcp_rows().len()).map(|i| Field::Toggle(Pick::Mcp, i)));
        fields.extend((0..self.skill_rows().len()).map(|i| Field::Toggle(Pick::Skill, i)));
        fields.push(Field::Context);
        fields
    }

    fn focus_handle_of(&self, field: Field, cx: &App) -> FocusHandle {
        match field {
            Field::Machine => self.machines.read(cx).focus_handle().clone(),
            Field::Preset => self.preset.read(cx).focus_handle().clone(),
            Field::Dir => self.dir.read(cx).focus_handle(cx),
            Field::Path => self.path.read(cx).focus_handle(cx),
            Field::Name => self.name.read(cx).focus_handle(cx),
            Field::Command => self.command.read(cx).focus_handle(cx),
            Field::Context => self.context.read(cx).focus_handle(cx),
            Field::Toggle(pick, at) => {
                let rows = if pick == Pick::Mcp {
                    self.mcp_rows()
                } else {
                    self.skill_rows()
                };
                rows.get(at).map_or_else(
                    || cx.focus_handle(),
                    |row| self.toggle_handle(pick, &row.id, cx),
                )
            }
        }
    }

    fn toggle_handle(&self, pick: Pick, id: &str, cx: &App) -> FocusHandle {
        self.toggle_focus
            .borrow_mut()
            .entry((pick, id.to_owned()))
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn focused_field(&self, window: &Window, cx: &App) -> Option<Field> {
        self.fields().into_iter().find(|f| match f {
            Field::Machine => self.machines.read(cx).has_focus(window, cx),
            Field::Preset => self.preset.read(cx).has_focus(window, cx),
            other => self.focus_handle_of(*other, cx).is_focused(window),
        })
    }

    fn move_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        for select in [&self.machines, &self.preset] {
            select.update(cx, |s, cx| s.close(window, cx));
        }
        let fields = self.fields();
        let target = match self
            .focused_field(window, cx)
            .and_then(|f| fields.iter().position(|x| *x == f))
        {
            Some(at) if backwards => fields[(at + fields.len() - 1) % fields.len()],
            Some(at) => fields[(at + 1) % fields.len()],
            None => fields[0],
        };
        self.focus_handle_of(target, cx).focus(window, cx);
    }

    /// Whether the key was the view's. Runs from a keystroke interceptor because the inputs bind Tab, Enter and Esc as actions that would otherwise win.
    fn on_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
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
        !in_schedule
            && [self.machines.clone(), self.preset.clone()]
                .into_iter()
                .any(|select| select.update(cx, |s, cx| s.handle_key(keystroke, window, cx)))
    }

    fn checklist(
        &self,
        group: &'static str,
        pick: Pick,
        rows: Vec<Check>,
        empty: &'static str,
        load: &Load,
        cx: &mut Context<Self>,
    ) -> Div {
        let editable = self.editable();
        let body = match load {
            Load::Failed(message) => div()
                .px(z(4.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("dim"))
                .child(format!("Could not list them: {message}"))
                .into_any_element(),
            Load::Loading if rows.is_empty() => div()
                .px(z(4.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("dim"))
                .child("Loading\u{2026}")
                .into_any_element(),
            _ if rows.is_empty() => div()
                .px(z(4.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("dim"))
                .child(empty)
                .into_any_element(),
            _ => ui::setting::card(rows.into_iter().enumerate().map(|(i, row)| {
                let id = row.id.clone();
                let key = format!("{group}-{}", row.id);
                let switch_id = row.id.clone();
                let switch = ui::Switch::new(
                    (SharedString::from(format!("{group}-switch-{}", row.id)), i),
                    row.checked,
                )
                .disabled(!editable)
                .label(row.id.clone())
                .track_focus(&self.toggle_handle(pick, &row.id, cx))
                .on_change({
                    let view = cx.entity();
                    move |_, _, cx| view.update(cx, |this, cx| this.toggle(pick, &switch_id, cx))
                });
                let about = (!row.detail.is_empty() || row.missing).then(|| {
                    div()
                        .flex()
                        .gap(z(8.0))
                        .when(!row.detail.is_empty(), |d| d.child(row.detail.clone()))
                        .when(row.missing, |d| {
                            d.child(div().text_color(ui::danger()).child(strings::MISSING_NOTE))
                        })
                        .when(!editable, |d| d.opacity(tokens::fade::DISABLED))
                        .into_any_element()
                });
                // The switch fades itself when disabled; the words fade here, so nothing fades twice.
                let words = div()
                    .min_w_0()
                    .truncate()
                    .when(!editable, |d| d.opacity(tokens::fade::DISABLED))
                    .child(row.id.clone());
                div()
                    .id((group, i))
                    .debug_selector(move || key.clone())
                    .when(editable, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))))
                    .when(!editable, |d| d.cursor(CursorStyle::OperationNotAllowed))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(pick, &id, cx)))
                    .child(ui::setting::row(words, about, switch))
                    .into_any_element()
            }))
            .into_any_element(),
        };
        div().flex().flex_col().child(body)
    }

    fn mcp_rows(&self) -> Vec<Check> {
        let options: Vec<(String, String)> = self
            .library
            .mcps
            .iter()
            .map(|m| {
                (
                    m.id.clone(),
                    if m.shipped {
                        format!("{}, built in", m.transport)
                    } else {
                        m.transport.clone()
                    },
                )
            })
            .collect();
        checks(
            &options,
            &self.mcps,
            self.detail
                .as_ref()
                .map_or(&[], |d| d.missing_mcps.as_slice()),
        )
    }

    fn skill_rows(&self) -> Vec<Check> {
        let options: Vec<(String, String)> = self
            .library
            .packages
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    crate::confirm::count(p.skills.len(), "skill"),
                )
            })
            .collect();
        checks(
            &options,
            &self.skills,
            self.detail
                .as_ref()
                .map_or(&[], |d| d.missing_packages.as_slice()),
        )
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.mode {
            Mode::Edit => self
                .detail
                .as_ref()
                .map_or_else(strings::edit_item, |d| d.name.clone()),
            Mode::Create => strings::new_item(),
            Mode::Add => strings::add_title(),
        };
        let place = self
            .detail
            .as_ref()
            .filter(|_| self.mode == Mode::Edit)
            .map(|d| {
                format!(
                    "{} \u{b7} {}",
                    d.path,
                    crate::new_session::machine_label(&d.machine)
                )
            });
        ui::shell::bar()
            .gap(z(10.0))
            .px(z(20.0))
            .child(ui::icon(Icon::Chat, 15.0, c("muted")))
            .child(
                div()
                    .flex_none()
                    .text_size(z(tokens::text::TITLE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when_some(place, |d, place| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("dim"))
                        .child(place),
                )
            })
            .child(div().flex_1())
            .when(self.mode != Mode::Edit, |d| {
                d.child(
                    ui::segmented()
                        .child(
                            ui::icon_segment(
                                "ws-new",
                                Icon::Plus,
                                strings::NEW_FOLDER,
                                self.mode == Mode::Create,
                                false,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_mode(Mode::Create, cx)),
                            ),
                        )
                        .child(
                            ui::icon_segment(
                                "ws-existing",
                                Icon::Folder,
                                strings::EXISTING_FOLDER,
                                self.mode == Mode::Add,
                                false,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Add, cx))),
                        ),
                )
            })
    }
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
        for edit in &self.schedule_edits {
            for (input, fixed) in [
                (&edit.id, edit.saved),
                (&edit.name, false),
                (&edit.cron, false),
            ] {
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
        self.preset
            .update(cx, |s, cx| s.set_disabled(reason.clone(), cx));
        let focused = |field: Field| self.focus_handle_of(field, cx).is_focused(window);
        let (dir_focused, path_focused, name_focused, command_focused, context_focused) = (
            focused(Field::Dir),
            focused(Field::Path),
            focused(Field::Name),
            focused(Field::Command),
            focused(Field::Context),
        );
        let band = match (&self.failure, &self.load) {
            (Some(failure), _) => Some(error_band(
                failure.message.clone(),
                Some(failure.hint.clone().into()),
            )),
            (None, Load::Failed(message)) => Some(error_band(message.clone(), None)),
            _ => None,
        };
        let problems: Vec<String> = self
            .detail
            .as_ref()
            .filter(|_| self.mode == Mode::Edit)
            .map(|d| d.problems.clone())
            .unwrap_or_default();
        let (mcp_rows, skill_rows) = (self.mcp_rows(), self.skill_rows());
        let (mcps, skills) = (
            self.checklist(
                "ws-mcp",
                Pick::Mcp,
                mcp_rows,
                strings::NO_MCPS,
                &self.library_load,
                cx,
            ),
            self.checklist(
                "ws-skill",
                Pick::Skill,
                skill_rows,
                strings::NO_SKILLS,
                &self.library_load,
                cx,
            ),
        );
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
        let keys = if cfg!(target_os = "macos") {
            "\u{2318}\u{21b5}"
        } else {
            "Ctrl\u{21b5}"
        };
        let ready = self.ready(cx);
        let schedules = (self.mode == Mode::Edit).then(|| self.schedule_section(window, cx));
        let delete_id = self.id.clone().filter(|_| self.mode == Mode::Edit);
        let machine = (self.mode != Mode::Edit && self.many_machines())
            .then(|| form_field(strings::MACHINE, false, self.machines.clone()));
        let mut sections = Vec::new();
        if !problems.is_empty() {
            let list = div()
                .flex()
                .flex_col()
                .gap(z(4.0))
                .children(problems.iter().map(|p| {
                    div()
                        .text_size(z(tokens::text::BODY))
                        .text_color(ui::danger())
                        .child(p.clone())
                }));
            sections.push(Section::new(
                "ws-section-problems",
                strings::PROBLEMS,
                strings::PROBLEMS_ABOUT,
                list,
            ));
        }
        if add {
            let fields = div()
                .flex()
                .flex_col()
                .gap(z(16.0))
                .children(machine)
                .child(text_field(strings::PATH, false, &self.path, path_focused));
            sections.push(Section::new(
                "ws-section-workspace",
                strings::FOLDER,
                strings::FOLDER_ABOUT,
                fields,
            ));
        } else {
            let fields = div()
                .flex()
                .flex_col()
                .gap(z(16.0))
                .children(machine)
                .when(self.mode == Mode::Create, |d| {
                    d.child(text_field(strings::DIR, true, &self.dir, dir_focused))
                })
                .child(text_field(strings::NAME, false, &self.name, name_focused))
                .child(form_field(strings::PRESET, false, self.preset.clone()))
                .child(div().id("ws-command").child(text_area_field(
                    strings::COMMAND,
                    false,
                    &self.command,
                    command_focused,
                    76.0,
                )));
            sections.push(Section::new(
                "ws-section-workspace",
                strings::WORKSPACE_LABEL,
                strings::WORKSPACE_ABOUT,
                fields,
            ));
            let tools = div()
                .flex()
                .flex_col()
                .gap(z(16.0))
                .child(form_field(strings::MCPS, true, mcps))
                .child(form_field(strings::SKILLS, true, skills));
            sections.push(Section::new(
                "ws-section-tools",
                strings::TOOLS,
                strings::TOOLS_ABOUT,
                tools,
            ));
            let context = div().id("ws-context").child(text_area_field(
                strings::CONTEXT,
                true,
                &self.context,
                context_focused,
                200.0,
            ));
            sections.push(Section::new(
                "ws-section-instructions",
                strings::INSTRUCTIONS,
                strings::INSTRUCTIONS_ABOUT,
                context,
            ));
        }
        sections.extend(schedules);
        let form = div()
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .max_w(z(form_section::MAX_WIDTH))
            .mx_auto()
            .px(z(20.0))
            .child(self.columns.probe())
            .when_some(reason.filter(|_| self.read_only()), |d, why| {
                d.child(
                    div()
                        .pt(z(20.0))
                        .text_size(z(tokens::text::BODY))
                        .text_color(c("dim"))
                        .child(why),
                )
            })
            .child(form_section::sections(self.columns.stacked(), sections));
        div()
            .id("workspace-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.header(cx))
            .child(
                div()
                    .id("workspace-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(form),
            )
            .children(band.map(|b| b.mt(z(12.0))))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(12.0))
                    .h(z(56.0))
                    .px(z(20.0))
                    .border_t_1()
                    .border_color(c("border"))
                    .when_some(delete_id, |d, id| {
                        d.child(
                            Button::new("ws-delete", strings::delete_item(), ButtonKind::Secondary)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(WorkspaceViewEvent::Delete(id.clone()))
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .when(!self.read_only(), |d| {
                        d.child(
                            Button::new("ws-save", label, ButtonKind::Primary)
                                .kbd(keys)
                                .disabled(!ready)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                ),
                        )
                    }),
            )
    }
}

/// A preset wears its program's mark; the terminal icon stands in for a command the programs table does not know.
fn preset_item(preset: &data::Preset) -> SelectItem {
    let item =
        SelectItem::new(preset.id.clone(), preset.label.clone()).detail(preset.command.clone());
    let argv: Vec<String> = preset
        .command
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let program = crate::programs::of(None, &argv);
    // The table's fallback row for an unlisted command is keyed "program" and carries a generic icon.
    match program["icon"]
        .as_str()
        .filter(|i| !i.is_empty() && program["key"] != "program")
    {
        Some(path) => item.program_icon(path.to_owned(), program["tint"].as_bool().unwrap_or(true)),
        None => item.icon(Icon::Terminal),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::data::{McpOption, PackageOption, Preset};
    use super::{
        Backend, Check, Detail, Failure, Field, Library, Mode, Pick, Schedule, ScheduleSpec,
        Target, WorkspaceView, checks, preset_item,
    };
    use crate::ui::Icon;
    use gpui::{
        AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Pixels, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
    };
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
            mcps: vec![
                McpOption {
                    id: "dns".into(),
                    transport: "stdio".into(),
                    shipped: true,
                },
                McpOption {
                    id: "git".into(),
                    transport: "http".into(),
                    shipped: false,
                },
            ],
            packages: vec![PackageOption {
                name: "ops".into(),
                skills: vec!["a".into(), "b".into()],
            }],
            presets: vec![
                Preset {
                    id: "claude".into(),
                    label: "Claude".into(),
                    command: "claude".into(),
                },
                Preset {
                    id: "codex".into(),
                    label: "Codex".into(),
                    command: "codex --x".into(),
                },
            ],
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
    }

    impl Fake {
        fn answer(&self) -> Result<(), Failure> {
            if *self.no_daemon.lock().unwrap() {
                return Err(Failure {
                    message: "no ktrl daemon answers on daemon.sock".into(),
                    hint: String::new(),
                    op_id: None,
                });
            }
            Ok(())
        }
    }

    fn schedule(workspace: &str, id: &str, name: &str) -> Schedule {
        Schedule {
            workspace: workspace.into(),
            id: id.into(),
            name: name.into(),
            cron: "0 3 * * *".into(),
            paused: false,
            disabled: false,
            enabled_here: true,
            owner: Some("studio".into()),
            owned_here: true,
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
            Ok(Detail {
                schedules: self.specs.clone(),
                ..detail(id, self.external)
            })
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
            Ok(
                json!({ "id": format!("{}/workspace/{}", input["machine"].as_str().unwrap(), input["dir"].as_str().unwrap()), "name": input["name"] }),
            )
        }
        fn update(&self, input: Value) -> Result<Value, Failure> {
            self.updated.lock().unwrap().push(input);
            if self.fail_update {
                Err(Failure {
                    message: "the manifest is invalid".into(),
                    hint: "Fix the command.".into(),
                    op_id: None,
                })
            } else {
                Ok(json!({}))
            }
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
            self.actions
                .lock()
                .unwrap()
                .push((op.into(), field("workspace"), field("schedule")));
            self.action_keys
                .lock()
                .unwrap()
                .push(input[super::KEY_PARAM].as_str().map(str::to_owned));
            let mut lost = self.unanswered_actions.lock().unwrap();
            if *lost > 0 {
                *lost -= 1;
                let key = input[super::KEY_PARAM].as_str().unwrap_or("s-1").to_owned();
                return Err(Failure {
                    message: "box did not answer in 15 s; the change may have applied".into(),
                    hint: String::new(),
                    op_id: Some(key),
                });
            }
            Ok(json!({}))
        }
    }

    struct Host(Entity<WorkspaceView>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn open(
        cx: &mut TestAppContext,
        backend: Fake,
        target: Target,
    ) -> (Entity<WorkspaceView>, &mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let (host, cx) = cx.add_window_view(|window, cx| {
            Host(cx.new(|cx| WorkspaceView::new(Arc::new(backend), target, window, cx)))
        });
        cx.run_until_parked();
        let view = cx.read(|cx| host.read(cx).0.clone());
        (view, cx)
    }

    fn edit(id: &str) -> Target {
        Target::Edit(id.into())
    }

    #[test]
    fn what_a_workspace_names_but_the_machine_lacks_stays_listed_checked_and_marked() {
        let options = vec![
            ("dns".to_owned(), "stdio".to_owned()),
            ("git".to_owned(), "http".to_owned()),
        ];
        let rows = checks(&options, &["dns".into(), "gone".into()], &["gone".into()]);
        let row = |id: &str, checked: bool, missing: bool, detail: &str| Check {
            id: id.into(),
            detail: detail.into(),
            checked,
            missing,
        };
        assert_eq!(
            rows,
            [
                row("dns", true, false, "stdio"),
                row("git", false, false, "http"),
                row("gone", true, true, "")
            ]
        );
    }

    #[test]
    fn props_say_which_form_opens() {
        assert_eq!(
            Target::from_props(&json!({ "workspace": "local/workspace/a", "machine": "local" })),
            edit("local/workspace/a")
        );
        assert_eq!(
            Target::from_props(&json!({ "machine": "box", "existing": true })),
            Target::Create {
                machine: Some("box".into()),
                existing: true
            }
        );
        assert_eq!(
            Target::from_props(&json!({ "machine": null })),
            Target::Create {
                machine: None,
                existing: false
            }
        );
    }

    #[gpui::test]
    fn save_sends_exactly_the_edited_fields(cx: &mut TestAppContext) {
        let backend = Fake::default();
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/homelab"));
        assert!(
            !cx.read(|cx| view.read(cx).ready(cx)),
            "nothing changed, nothing to save"
        );

        view.update_in(cx, |v, window, cx| {
            v.name
                .update(cx, |s, cx| s.set_value("Home lab", window, cx))
        });
        view.update_in(cx, |v, window, cx| v.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(
            *updated.lock().unwrap(),
            vec![json!({ "workspace": "local/workspace/homelab", "name": "Home lab" })]
        );

        view.update_in(cx, |v, window, cx| {
            v.toggle(super::Pick::Mcp, "git", cx);
            v.toggle(super::Pick::Skill, "ops", cx);
            v.command
                .update(cx, |s, cx| s.set_value("codex --x", window, cx));
            v.context.update(cx, |s, cx| s.set_value("", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        let second = updated.lock().unwrap()[1].clone();
        assert_eq!(
            second,
            json!({ "workspace": "local/workspace/homelab", "command": "codex --x", "mcps": ["dns", "gone", "git"], "skills": [], "context": "" })
        );
    }

    #[gpui::test]
    fn picking_a_preset_fills_the_command_and_the_command_picks_the_preset(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = open(cx, Fake::default(), edit("local/workspace/homelab"));
        let selected = |view: &Entity<WorkspaceView>, cx: &mut VisualTestContext| {
            cx.read(|cx| {
                view.read(cx)
                    .preset
                    .read(cx)
                    .selected()
                    .map(|i| i.value.to_string())
            })
        };
        assert_eq!(selected(&view, cx).as_deref(), Some("claude"));
        view.update_in(cx, |v, window, cx| {
            v.command
                .update(cx, |s, cx| s.set_value("my-agent --go", window, cx))
        });
        view.update_in(cx, |v, _, cx| v.sync_preset(cx));
        assert_eq!(
            selected(&view, cx).as_deref(),
            Some(""),
            "a command no preset has is Custom"
        );
        let marks = cx.read(|cx| {
            view.read(cx)
                .preset
                .read(cx)
                .selected()
                .map(|i| (i.program_icon.clone(), i.icon))
        });
        assert_eq!(
            marks,
            Some((None, Some(Icon::Code))),
            "Custom keeps the generic icon"
        );
        let codex = crate::ui::SelectItem::new("codex", "Codex");
        view.update_in(cx, |v, window, cx| v.preset_picked(&codex, window, cx));
        assert_eq!(
            cx.read(|cx| view.read(cx).command.read(cx).value().to_string()),
            "codex --x"
        );
        assert_eq!(selected(&view, cx).as_deref(), Some("codex"));
    }

    #[test]
    fn a_preset_of_a_known_agent_wears_its_mark_and_an_unknown_one_the_generic_icon() {
        let known = preset_item(&Preset {
            id: "claude".into(),
            label: "Claude".into(),
            command: "claude --x".into(),
        });
        assert_eq!(
            known.program_icon.as_ref().map(|(p, _)| p.as_ref()),
            Some("icons/claude.svg")
        );
        assert_eq!(known.icon, None);
        let custom = preset_item(&Preset {
            id: "mine".into(),
            label: "Mine".into(),
            command: "my-agent --go".into(),
        });
        assert_eq!(
            (custom.program_icon, custom.icon),
            (None, Some(Icon::Terminal))
        );
    }

    #[gpui::test]
    fn a_failed_save_shows_the_daemons_error_and_keeps_the_edit(cx: &mut TestAppContext) {
        let (view, cx) = open(
            cx,
            Fake {
                fail_update: true,
                ..Fake::default()
            },
            edit("local/workspace/homelab"),
        );
        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("x", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        let failure = cx.read(|cx| view.read(cx).failure.clone()).unwrap();
        assert_eq!(
            (failure.message.as_str(), failure.hint.as_str()),
            ("the manifest is invalid", "Fix the command.")
        );
        assert!(
            cx.read(|cx| view.read(cx).ready(cx)),
            "the edit is still there to retry"
        );
    }

    #[gpui::test]
    fn an_external_workspace_is_read_only(cx: &mut TestAppContext) {
        let backend = Fake {
            external: true,
            ..Fake::default()
        };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace//srv/gtm"));
        assert!(cx.read(|cx| view.read(cx).read_only() && !view.read(cx).editable()));
        view.update_in(cx, |v, window, cx| {
            v.toggle(super::Pick::Mcp, "git", cx);
            v.name.update(cx, |s, cx| s.set_value("x", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert!(
            updated.lock().unwrap().is_empty(),
            "no save for an external workspace"
        );
        assert_eq!(
            cx.read(|cx| view.read(cx).mcps.clone()),
            ["dns", "gone"],
            "its checklist does not toggle"
        );
        assert!(
            cx.read(|cx| view.read(cx).preset.read(cx).selected().is_some()),
            "the fields still show their values"
        );
    }

    /// A Run now the machine did not answer may have started the chat: Run now again on that schedule repeats its key,
    /// so the daemon answers with the first chat instead of a conflict. Another action or schedule is a new write.
    #[gpui::test]
    fn an_unanswered_schedule_action_repeats_its_op_id_only_on_the_same_action(
        cx: &mut TestAppContext,
    ) {
        let schedules = vec![
            schedule("box/workspace/ops", "a", "A"),
            schedule("box/workspace/ops", "b", "B"),
        ];
        let backend = Fake {
            schedules,
            unanswered_actions: Arc::new(Mutex::new(2)),
            ..Fake::default()
        };
        let keys = backend.action_keys.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        let act = |cx: &mut VisualTestContext, op: &'static str, id: &str| {
            view.update_in(cx, |v, window, cx| v.schedule_action(op, id, window, cx));
            cx.run_until_parked();
        };
        act(cx, "schedule.run", "a");
        assert_eq!(
            cx.read(|cx| view.read(cx).failure.clone())
                .and_then(|f| f.op_id)
                .as_deref(),
            Some("s-1")
        );
        act(cx, "schedule.run", "a");
        act(cx, "schedule.run", "a");
        act(cx, "schedule.run", "b");
        act(cx, "schedule.pause", "a");
        let s1 = Some("s-1".to_owned());
        assert_eq!(
            *keys.lock().unwrap(),
            [None, s1.clone(), s1, None, None],
            "the same action repeats the key until one is answered; others send none"
        );
    }

    /// A create the machine did not answer may have made the folder: Retry repeats its key, so the daemon answers with
    /// the first reply instead of "the folder exists"; a changed form is a new write with no key.
    #[gpui::test]
    fn retry_after_an_unanswered_create_repeats_its_op_id(cx: &mut TestAppContext) {
        let backend = Fake {
            unanswered_creates: Arc::new(Mutex::new(2)),
            ..Fake::default()
        };
        let created = backend.created.clone();
        let (view, cx) = open(
            cx,
            backend,
            Target::Create {
                machine: Some("box".into()),
                existing: false,
            },
        );
        view.update_in(cx, |v, window, cx| {
            v.name
                .update(cx, |s, cx| s.set_value("GTM plan", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| view.read(cx).failure.clone())
                .and_then(|f| f.op_id)
                .as_deref(),
            Some("k-1")
        );
        assert_eq!(
            cx.read(|cx| view.read(cx).mode),
            Mode::Create,
            "nothing was made yet as far as the view knows"
        );

        view.update_in(cx, |v, window, cx| v.submit(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            v.name
                .update(cx, |s, cx| s.set_value("Other plan", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        let keys: Vec<Option<String>> = created
            .lock()
            .unwrap()
            .iter()
            .map(|input| input["op_id"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            keys,
            [None, Some("k-1".to_owned()), None],
            "the same write repeats the key; a new one does not"
        );
        assert_eq!(cx.read(|cx| view.read(cx).mode), Mode::Edit);
    }

    #[gpui::test]
    fn create_sends_the_machine_and_then_edits_the_new_workspace(cx: &mut TestAppContext) {
        let backend = Fake::default();
        let (created, libraries) = (backend.created.clone(), backend.libraries.clone());
        let (view, cx) = open(
            cx,
            backend,
            Target::Create {
                machine: Some("box".into()),
                existing: false,
            },
        );
        assert_eq!(
            *libraries.lock().unwrap(),
            ["box"],
            "the picks are the chosen machine's"
        );
        assert_eq!(
            cx.read(|cx| view.read(cx).command.read(cx).value().to_string()),
            "claude",
            "the first preset fills an empty command"
        );
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "a name is needed");

        view.update_in(cx, |v, window, cx| {
            v.name
                .update(cx, |s, cx| s.set_value("GTM plan", window, cx));
            v.toggle(super::Pick::Mcp, "git", cx);
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *created.lock().unwrap(),
            vec![
                json!({ "machine": "box", "dir": "gtm-plan", "name": "GTM plan", "command": "claude", "mcps": ["git"], "skills": [] })
            ]
        );
        assert_eq!(
            cx.read(|cx| (view.read(cx).mode, view.read(cx).id.clone())),
            (Mode::Edit, Some("box/workspace/gtm-plan".to_owned()))
        );
        assert_eq!(
            cx.read(|cx| view.read(cx).detail.as_ref().map(|d| d.machine.clone()))
                .as_deref(),
            Some("box")
        );
    }

    #[gpui::test]
    fn picking_another_machine_asks_that_machines_library(cx: &mut TestAppContext) {
        let backend = Fake::default();
        let libraries = backend.libraries.clone();
        let (view, cx) = open(
            cx,
            backend,
            Target::Create {
                machine: None,
                existing: false,
            },
        );
        view.update_in(cx, |v, window, cx| {
            v.machine_picked("box".into(), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(*libraries.lock().unwrap(), ["local", "box"]);
    }

    #[gpui::test]
    fn adding_an_existing_folder_sends_the_machine_and_path(cx: &mut TestAppContext) {
        let backend = Fake::default();
        let added = backend.added.clone();
        let (view, cx) = open(
            cx,
            backend,
            Target::Create {
                machine: Some("box".into()),
                existing: true,
            },
        );
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "a path is needed");
        view.update_in(cx, |v, window, cx| {
            v.path
                .update(cx, |s, cx| s.set_value(" /srv/gtm ", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *added.lock().unwrap(),
            vec![json!({ "machine": "box", "path": "/srv/gtm" })]
        );
        assert_eq!(cx.read(|cx| view.read(cx).mode), Mode::Edit);
    }

    #[gpui::test]
    fn the_editor_lists_its_own_workspaces_schedules_by_name_from_its_machine(
        cx: &mut TestAppContext,
    ) {
        let backend = Fake {
            schedules: vec![
                schedule("box/workspace/ops", "z", "Zebra"),
                schedule("box/workspace/other", "o", "Other"),
                schedule("box/workspace/ops", "a", "alpha"),
            ],
            ..Fake::default()
        };
        let listed = backend.listed.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        assert_eq!(
            *listed.lock().unwrap(),
            ["box"],
            "the schedules are the workspace's machine's"
        );
        assert_eq!(
            cx.read(|cx| view
                .read(cx)
                .schedules
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()),
            ["alpha", "Zebra"]
        );
        assert_eq!(
            cx.read(|cx| view.read(cx).schedules_load.clone()),
            super::Load::Ready(())
        );
    }

    #[gpui::test]
    fn pause_and_resume_call_the_op_for_the_schedule_and_then_the_list_reloads(
        cx: &mut TestAppContext,
    ) {
        let mut paused = schedule("local/workspace/ops", "nightly", "Nightly");
        paused.paused = true;
        let backend = Fake {
            schedules: vec![schedule("local/workspace/ops", "a", "A"), paused],
            ..Fake::default()
        };
        let (actions, listed) = (backend.actions.clone(), backend.listed.clone());
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            v.schedule_action("schedule.pause", "a", window, cx);
            assert!(
                !v.schedule_actionable(&v.schedules[0]),
                "its buttons wait while the action runs"
            );
        });
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| {
            v.schedule_action("schedule.resume", "nightly", window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            *actions.lock().unwrap(),
            [
                (
                    "schedule.pause".to_owned(),
                    "local/workspace/ops".to_owned(),
                    "a".to_owned()
                ),
                (
                    "schedule.resume".to_owned(),
                    "local/workspace/ops".to_owned(),
                    "nightly".to_owned()
                )
            ]
        );
        assert_eq!(
            listed.lock().unwrap().len(),
            3,
            "the load, then one reload per action"
        );
        assert!(cx.read(|cx| view.read(cx).schedules_acting.is_empty()));
    }

    #[gpui::test]
    fn run_here_owns_a_schedule_another_machine_runs_and_is_off_for_one_this_machine_runs(
        cx: &mut TestAppContext,
    ) {
        let mut theirs = schedule("box/workspace/ops", "theirs", "Theirs");
        (theirs.owner, theirs.owned_here) = (Some("laptop".into()), false);
        let mut unowned = schedule("box/workspace/ops", "free", "Free");
        (unowned.owner, unowned.owned_here) = (None, false);
        let backend = Fake {
            schedules: vec![
                schedule("box/workspace/ops", "mine", "Mine"),
                theirs,
                unowned,
            ],
            ..Fake::default()
        };
        let (actions, listed) = (backend.actions.clone(), backend.listed.clone());
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        let rows = cx.read(|cx| {
            view.read(cx)
                .schedules
                .iter()
                .map(|s| {
                    (
                        s.id.clone(),
                        super::strings::runs_on(s.owner.as_deref(), s.owned_here),
                        view.read(cx).schedule_ownable(s),
                    )
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(
            rows,
            [
                ("free".to_owned(), "No owner yet".to_owned(), true),
                (
                    "mine".to_owned(),
                    "Runs on studio (this machine)".to_owned(),
                    false
                ),
                ("theirs".to_owned(), "Runs on laptop".to_owned(), true),
            ]
        );
        view.update_in(cx, |v, window, cx| {
            v.schedule_action("schedule.own", "mine", window, cx);
            v.schedule_action("schedule.own", "theirs", window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *actions.lock().unwrap(),
            [(
                "schedule.own".to_owned(),
                "box/workspace/ops".to_owned(),
                "theirs".to_owned()
            )]
        );
        assert_eq!(
            listed.lock().unwrap().len(),
            2,
            "the list reloads after the op"
        );
    }

    #[gpui::test]
    fn a_schedule_the_manifest_disables_takes_no_action_and_run_now_calls_schedule_run(
        cx: &mut TestAppContext,
    ) {
        let mut off = schedule("local/workspace/ops", "off", "Off");
        off.disabled = true;
        let backend = Fake {
            schedules: vec![schedule("local/workspace/ops", "on", "On"), off],
            ..Fake::default()
        };
        let actions = backend.actions.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        assert_eq!(
            cx.read(|cx| view
                .read(cx)
                .schedules
                .iter()
                .map(|s| view.read(cx).schedule_actionable(s))
                .collect::<Vec<_>>()),
            [false, true]
        );
        view.update_in(cx, |v, window, cx| {
            v.schedule_action("schedule.run", "off", window, cx);
            v.schedule_action("schedule.run", "on", window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *actions.lock().unwrap(),
            [(
                "schedule.run".to_owned(),
                "local/workspace/ops".to_owned(),
                "on".to_owned()
            )]
        );
    }

    #[gpui::test]
    fn a_schedule_changed_event_for_this_workspace_reloads_the_list(cx: &mut TestAppContext) {
        let backend = Fake {
            schedules: vec![schedule("box/workspace/ops", "a", "A")],
            ..Fake::default()
        };
        let listed = backend.listed.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        assert_eq!(listed.lock().unwrap().len(), 1);
        let event = |workspace: &str, seq: u64| json!({ "seq": seq, "machine": "box", "type": "schedule.changed", "data": { "machine": "local", "workspace": workspace, "schedule": "a" } });
        crate::daemon::apply_event_for_test(event("local/workspace/elsewhere", 1));
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(
            listed.lock().unwrap().len(),
            1,
            "another workspace's change is not ours"
        );
        crate::daemon::apply_event_for_test(event("local/workspace/ops", 2));
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(listed.lock().unwrap().len(), 2);
    }

    /// A tab restored with the window opens before the daemon answers. The daemon's next news (its connect) loads it
    /// again, though nothing about the workspace changed.
    #[gpui::test]
    fn an_editor_that_opened_before_the_daemon_answered_loads_on_the_next_news(
        cx: &mut TestAppContext,
    ) {
        let backend = Fake {
            schedules: vec![schedule("box/workspace/ops", "a", "A")],
            ..Fake::default()
        };
        *backend.no_daemon.lock().unwrap() = true;
        let no_daemon = backend.no_daemon.clone();
        let (view, cx) = open(cx, backend, edit("box/workspace/ops"));
        assert!(
            matches!(
                cx.read(|cx| view.read(cx).load.clone()),
                super::Load::Failed(_)
            ),
            "no daemon, no workspace"
        );
        *no_daemon.lock().unwrap() = false;
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!(
                (
                    v.load.clone(),
                    v.library_load.clone(),
                    v.schedules_load.clone()
                ),
                (
                    super::Load::Ready(()),
                    super::Load::Ready(()),
                    super::Load::Ready(())
                )
            );
            assert_eq!(v.schedules.len(), 1);
        });
    }

    #[gpui::test]
    fn a_create_form_that_opened_before_the_daemon_answered_lists_its_picks_on_the_next_news(
        cx: &mut TestAppContext,
    ) {
        let backend = Fake::default();
        *backend.no_daemon.lock().unwrap() = true;
        let (no_daemon, libraries) = (backend.no_daemon.clone(), backend.libraries.clone());
        let (view, cx) = open(
            cx,
            backend,
            Target::Create {
                machine: None,
                existing: false,
            },
        );
        assert!(matches!(
            cx.read(|cx| view.read(cx).library_load.clone()),
            super::Load::Failed(_)
        ));
        *no_daemon.lock().unwrap() = false;
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| view.read(cx).library_load.clone()),
            super::Load::Ready(())
        );
        view.update_in(cx, |v, window, cx| v.on_daemon_news(window, cx));
        cx.run_until_parked();
        assert_eq!(
            libraries.lock().unwrap().len(),
            2,
            "a loaded library is not asked again"
        );
    }

    fn spec(id: &str) -> ScheduleSpec {
        ScheduleSpec {
            id: id.into(),
            name: String::new(),
            cron: "0 9 * * 1-5".into(),
            prompt: "Review the inbox".into(),
            disabled: false,
            skip_missed: false,
        }
    }

    fn entry(id: &str) -> Value {
        json!({ "id": id, "cron": "0 9 * * 1-5", "prompt": "Review the inbox", "disabled": false, "on_missed": "run" })
    }

    fn fill(
        v: &mut WorkspaceView,
        key_index: usize,
        id: &str,
        cron: &str,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<WorkspaceView>,
    ) {
        let edit = &v.schedule_edits[key_index];
        edit.id.update(cx, |s, cx| s.set_value(id, window, cx));
        edit.cron.update(cx, |s, cx| s.set_value(cron, window, cx));
        edit.prompt
            .update(cx, |s, cx| s.set_value(prompt, window, cx));
    }

    #[gpui::test]
    fn the_editor_shows_a_card_for_each_manifest_schedule(cx: &mut TestAppContext) {
        let backend = Fake {
            specs: vec![spec("daily")],
            schedules: vec![schedule("local/workspace/ops", "daily", "daily")],
            ..Fake::default()
        };
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        let (count, saved, id, cron, prompt) = cx.read(|cx| {
            let v = view.read(cx);
            let e = &v.schedule_edits[0];
            (
                v.schedule_edits.len(),
                e.saved,
                e.id.read(cx).value().to_string(),
                e.cron.read(cx).value().to_string(),
                e.prompt.read(cx).value().to_string(),
            )
        });
        assert_eq!(
            (count, saved, id.as_str(), cron.as_str(), prompt.as_str()),
            (1, true, "daily", "0 9 * * 1-5", "Review the inbox")
        );
        assert!(
            !cx.read(|cx| view.read(cx).ready(cx)),
            "an untouched load has nothing to save"
        );
    }

    #[gpui::test]
    fn add_schedule_waits_for_a_valid_row_and_save_sends_the_whole_list(cx: &mut TestAppContext) {
        let backend = Fake {
            specs: vec![spec("daily")],
            ..Fake::default()
        };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| v.add_schedule(window, cx));
        assert_eq!(
            cx.read(|cx| (
                view.read(cx).schedule_edits.len(),
                view.read(cx).schedule_edits[1].saved
            )),
            (2, false)
        );
        assert!(
            !cx.read(|cx| view.read(cx).ready(cx)),
            "the new row has no ID"
        );
        view.update_in(cx, |v, window, cx| {
            fill(v, 1, "weekly", "0 9 * *", "Summarise", window, cx)
        });
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "four cron fields");
        view.update_in(cx, |v, window, cx| {
            fill(v, 1, "weekly", "0 9 * * 1", "", window, cx)
        });
        assert!(!cx.read(|cx| view.read(cx).ready(cx)), "no prompt");
        view.update_in(cx, |v, window, cx| {
            fill(v, 1, "weekly", "0 9 * * 1", "Summarise", window, cx);
            v.schedule_edits[1].skip_missed = true;
            v.submit(window, cx);
        });
        cx.run_until_parked();
        let sent = updated.lock().unwrap().clone();
        assert_eq!(
            sent,
            vec![json!({ "workspace": "local/workspace/ops", "schedules": [
            entry("daily"),
            { "id": "weekly", "cron": "0 9 * * 1", "prompt": "Summarise", "disabled": false, "on_missed": "skip" },
        ] })]
        );
    }

    #[gpui::test]
    fn removing_the_saved_schedule_sends_the_list_without_it(cx: &mut TestAppContext) {
        let backend = Fake {
            specs: vec![spec("daily")],
            ..Fake::default()
        };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            let key = v.schedule_edits[0].key;
            v.remove_schedule(key, cx);
            assert!(v.schedule_edits.is_empty());
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *updated.lock().unwrap(),
            vec![json!({ "workspace": "local/workspace/ops", "schedules": [] })]
        );
    }

    #[gpui::test]
    fn an_edit_of_the_name_alone_sends_no_schedules(cx: &mut TestAppContext) {
        let backend = Fake {
            specs: vec![ScheduleSpec {
                name: String::new(),
                ..spec("daily")
            }],
            ..Fake::default()
        };
        let updated = backend.updated.clone();
        let (view, cx) = open(cx, backend, edit("local/workspace/ops"));
        view.update_in(cx, |v, window, cx| {
            v.name.update(cx, |s, cx| s.set_value("Ops", window, cx));
            v.submit(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *updated.lock().unwrap(),
            vec![json!({ "workspace": "local/workspace/ops", "name": "Ops" })]
        );
    }

    /// The title column and the fields of the Workspace section, after a frame at `width`.
    fn workspace_section(
        cx: &mut VisualTestContext,
        width: f32,
    ) -> (Bounds<Pixels>, Bounds<Pixels>) {
        cx.simulate_resize(size(px(width), px(900.0)));
        cx.run_until_parked();
        // The first frame measures the width; the second draws the layout it picks.
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
        let aside = cx
            .debug_bounds("ws-section-workspace-aside")
            .expect("the section title is drawn");
        let body = cx
            .debug_bounds("ws-section-workspace-body")
            .expect("the section fields are drawn");
        (aside, body)
    }

    #[gpui::test]
    fn a_wide_pane_sets_each_section_title_beside_its_fields_and_a_narrow_one_above(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = open(cx, Fake::default(), edit("local/workspace/homelab"));
        let (aside, body) = workspace_section(cx, 1000.0);
        assert!(
            body.left() >= aside.right() && body.top() == aside.top(),
            "two columns: {aside:?} {body:?}"
        );
        let (aside, body) = workspace_section(cx, 480.0);
        assert!(
            body.top() >= aside.bottom() && body.left() == aside.left(),
            "stacked: {aside:?} {body:?}"
        );
    }

    #[gpui::test]
    fn the_new_workspace_form_uses_the_same_sections(cx: &mut TestAppContext) {
        let (_, cx) = open(
            cx,
            Fake::default(),
            Target::Create {
                machine: None,
                existing: false,
            },
        );
        let (aside, body) = workspace_section(cx, 1000.0);
        assert!(
            body.left() >= aside.right(),
            "two columns: {aside:?} {body:?}"
        );
        assert!(
            cx.debug_bounds("ws-section-tools-aside").is_some(),
            "MCP servers and skills sit in Tools"
        );
    }

    #[gpui::test]
    fn tab_reaches_each_mcp_and_skill_switch_and_space_flips_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake::default(), edit("local/workspace/homelab"));
        let fields = cx.read(|cx| view.read(cx).fields());
        let at = |f: Field| fields.iter().position(|x| *x == f).unwrap();
        assert!(
            at(Field::Command) < at(Field::Toggle(Pick::Mcp, 0))
                && at(Field::Toggle(Pick::Skill, 0)) < at(Field::Context),
            "the switches sit between the command and the context"
        );
        view.update_in(cx, |v, window, cx| {
            v.focus_handle_of(Field::Command, cx).focus(window, cx)
        });
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| view
                .read(cx)
                .focus_handle_of(Field::Toggle(Pick::Mcp, 0), cx)
                .is_focused(window)),
            "Tab moves from the command onto the first switch"
        );
        assert_eq!(
            cx.read(|cx| view.read(cx).mcps.clone()),
            vec!["dns", "gone"]
        );
        crate::ui::switch::tests::press(cx, "space");
        assert_eq!(
            cx.read(|cx| view.read(cx).mcps.clone()),
            vec!["gone"],
            "space turned dns off"
        );
    }

    #[test]
    fn the_delete_question_names_the_machine_and_what_goes() {
        use super::strings::delete_detail;
        assert_eq!(
            delete_detail("homelab", "This computer", false, 3),
            "homelab: its folder moves to the Trash on This computer and 3 chats are deleted."
        );
        assert_eq!(
            delete_detail("gtm", "box", true, 2),
            "gtm is only unregistered on box. Its folder and files stay where they are."
        );
    }
}
