//! The tasks pane (`{ "view": "tasks" }`, owned by the tasks feature), after
//! Hive Desktop's tasks view: a Linear-style list or a status board, one
//! search box with Hive's query grammar, and a detail with the activity.
//! It reads the live state `daemon.rs` keeps from the event stream and
//! writes through daemon calls, so `ktrl`, agents and this pane see one list.

mod board;
mod detail;
mod filters;
pub mod group;
mod list;
pub mod query;
pub(crate) mod shown;
pub mod tree;

use crate::ui::tokens;
use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

use crate::daemon::{self, LOCAL_MACHINE, TaskGroups, machine_of};
use crate::new_session::machine_label;
use crate::sessions::Offline;
use crate::settings::{self, color as c, z};
use crate::status::{AgentStatus, Link};
use crate::ui::list_nav::{ByKeyboard, Nav, nav_key};
use crate::ui::mono;
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, MenuEntry, QueryEvent, QueryField, Select, SelectEvent, SelectItem, Switch};
use group::{Display, Group, Seed};
use query::Field;
use tree::Segment;

pub const VIEW: &str = "tasks";
/// The Tasks page's layout. Its tabs keep a tasks search as their query, not a sidebar filter.
pub const PAGE: &str = "tasks";

const STATUS_LABELS: [(&str, &str); 4] = [("open", "Open"), ("in_progress", "In Progress"), ("done", "Done"), ("cancelled", "Cancelled")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    List,
    Board,
}

/// What an open popover menu is for.
#[derive(Clone, PartialEq, Eq)]
enum MenuFor {
    /// The status picker of one task.
    Status(String),
    /// A row's or card's more menu.
    Actions(String),
}

struct OpenMenu {
    kind: MenuFor,
    at: ui::MenuAt,
    list: ui::MenuList,
}

struct Detail {
    id: String,
    /// The comment revision these comments were fetched at.
    rev: Option<u64>,
    comments: Vec<Value>,
    /// The last `task.show` failed: the next daemon news reads it again.
    failed: bool,
}

impl Detail {
    /// Whether the daemon's news at comment revision `now` reads the comments again.
    fn stale(&self, now: Option<u64>) -> bool {
        self.failed || now != self.rev
    }
}

pub enum TasksEvent {
    /// Asks the window to run an app command as the person (so it can confirm first).
    Run(&'static str, Value),
    /// The search text, the list/board or the list's grouping changed, so a page tab can keep them.
    Scope { query: String, mode: &'static str, display: Display },
}

impl EventEmitter<TasksEvent> for TasksView {}

/// The Display popover's width, its label column, and how wide its Group by list may grow.
const DISPLAY_WIDTH: f32 = 320.0;
const DISPLAY_LABELS: f32 = 128.0;
const DISPLAY_LIST_MAX: f32 = 280.0;

pub struct TasksView {
    /// The page tab it belongs to, for its view switcher. None: a tasks pane in a session.
    page: Option<String>,
    mode: Mode,
    segment: Segment,
    /// How the list is sectioned, and which sections are folded. A tab keeps it beside the query.
    display: Display,
    /// The Display popover is open, hanging from its toolbar button.
    display_open: bool,
    group_select: Entity<Select>,
    /// What the next task made in the composer gets besides its title: a section's + sets it.
    seed: Seed,
    /// The Group by select's rows as last set: the namespaces follow the tasks, so they are compared before they are set again.
    group_rows: Vec<SelectItem>,
    query: Entity<QueryField>,
    /// What the last draw showed (`refresh_shown`).
    shown: shown::Shown,
    /// The daemon's sessions as of this render, for the session chips.
    sessions: BTreeMap<String, Value>,
    /// The tag namespaces a machine declared, as of this render: the order and labels of a tag group's sections.
    declared: TaskGroups,
    collapsed: HashSet<String>,
    selected: Option<String>,
    /// The row the arrow keys are on; the detail follows `selected`, not this, until Enter.
    cursor: Option<String>,
    by_keyboard: ByKeyboard,
    scroll: ScrollHandle,
    /// A line the next draw scrolls into view. A far one is not built until then, so the scroll cannot find it before.
    reveal: std::cell::Cell<Option<usize>>,
    /// The task the detail showed when it closed, for `tasks.detail` to reopen.
    last_shown: Option<String>,
    detail: Option<Detail>,
    focus: FocusHandle,
    menu: Option<OpenMenu>,
    detail_width: SideWidth,
    /// How wide the list last drew, unzoomed: which of its table's columns fit (`list::shown_columns`).
    table_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// The list's table columns, each resizable from its edge.
    columns: list::ColumnWidths,
    /// Where the menu buttons are, so their menus hang from them.
    anchors: ui::Anchors,
    new_title: Entity<InputState>,
    /// The word the composer's placeholder shows now, so it is set again only when it changes.
    composer_noun: &'static str,
    /// Where a new epic goes. A new child shows its parent's machine instead.
    machine: Entity<Select>,
    machine_chosen: String,
    /// The window's machine scope `machine_chosen` last followed: a new scope is where new epics go.
    scope_seen: crate::machine_scope::Scope,
    /// What `machine` shows now, so a render only touches the select when that changes.
    machine_shown: Option<MachineSelect>,
    new_comment: Entity<TextareaState>,
    error: Option<String>,
    /// Enter was pressed; handled at the next render, which has the window
    /// the field needs to clear itself.
    pending_create: bool,
    pending_comment: bool,
    _watch: Task<()>,
    _subscriptions: Vec<Subscription>,
}

fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

/// The task the detail shows after `tasks.detail`.
fn detail_after(shown: Option<&str>, last: Option<&str>, open: Option<bool>) -> Option<String> {
    match open.unwrap_or(shown.is_none()) {
        true => shown.or(last).map(str::to_owned),
        false => None,
    }
}

pub(crate) fn status_label(status: &str) -> &'static str {
    STATUS_LABELS.iter().find(|(s, _)| *s == status).map_or("Open", |(_, l)| l)
}

pub(crate) fn status_icon(status: &str, size: f32) -> Svg {
    match status {
        "in_progress" => ui::icon(Icon::StatusInProgress, size, c("accent_text")),
        "done" => ui::icon(Icon::StatusDone, size, c("working")),
        "cancelled" => ui::icon(Icon::StatusCancelled, size, c("dim")),
        _ => ui::icon(Icon::StatusOpen, size, c("muted")),
    }
}

/// "Blocked" means a real blocker: blocker ids, or a leaf the store marks.
/// The store also marks every parent with open children blocked.
pub(crate) fn blocked(item: &Value, children: usize) -> bool {
    item["blocker_ids"].as_array().is_some_and(|b| !b.is_empty()) || (item["blocked"] == true && children == 0)
}

/// The comment field's text without the newline Cmd+Enter typed at `cursor`
/// on its way to posting: the vendored input inserts one before it reports
/// the key (`HERDR (B22)` in gpui-kit's input state).
pub(crate) fn without_newline_before(text: &str, cursor: usize) -> String {
    match cursor.checked_sub(1).filter(|at| text.get(*at..cursor) == Some("\n")) {
        Some(at) => format!("{}{}", &text[..at], &text[cursor..]),
        None => text.to_owned(),
    }
}

/// Values the search field completes for keys the Filter menu does not list.
fn extra_completes() -> HashMap<String, Vec<String>> {
    HashMap::from([("status".into(), query::STATUSES.iter().map(|s| s.to_string()).collect()), ("is".into(), ["blocked", "assigned", "unassigned", "archived"].map(String::from).to_vec())])
}

/// Sessions a task can go to, by name: active ones on the task's machine
/// (a task links only to a session there), those of the task's repo first,
/// then the rest, at most eight so the menu stays short. Ids are as stored:
/// qualified for another machine's.
fn assignable(sessions: &BTreeMap<String, Value>, repo: &str, machine: &str) -> Vec<(String, String)> {
    let mut out: Vec<(bool, String, String)> = sessions
        .iter()
        .filter(|(_, s)| s["state"] == "active" && machine_of(s) == machine)
        .map(|(id, s)| (s["repo"].as_str() != Some(repo) || repo.is_empty(), s["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id).to_owned(), id.clone()))
        .collect();
    out.sort();
    out.into_iter().take(8).map(|(_, name, id)| (id, name)).collect()
}

pub(crate) use crate::ui::tip;

/// The other machines the daemon links to, with each one's link state.
fn linked_machines() -> Vec<Value> {
    daemon::with_machines(|m| m.list())
}

/// Whether the app knows more than one machine. With one, no machine shows anywhere: it could never tell tasks apart.
pub(crate) fn many_machines(items: &BTreeMap<String, Value>, linked: &[Value]) -> bool {
    !linked.is_empty() || items.values().any(|i| machine_of(i) != LOCAL_MACHINE)
}

/// Whether the tasks shown come from more than one machine. Only then does a row or card name its machine: when every
/// task is this computer's, "This computer" on each would only be noise.
pub(crate) fn spans_machines<'a>(shown: impl IntoIterator<Item = &'a Value>) -> bool {
    let mut machines = shown.into_iter().map(machine_of);
    machines.next().is_some_and(|first| machines.any(|m| m != first))
}

/// The machine to name beside a task, when the app knows more than one.
pub(crate) fn machine_tag(item: &Value, many: bool) -> Option<&str> {
    many.then(|| machine_label(machine_of(item)))
}

/// Why a task's write actions are faded: its machine is offline and the row comes from the hub's copy.
pub(crate) fn offline_reason(item: &Value) -> Option<String> {
    Offline::of(item).map(|o| o.reason())
}

/// The new-task machine picker as it should look.
#[derive(Clone, Debug, PartialEq)]
struct MachineSelect {
    items: Vec<SelectItem>,
    selected: SelectItem,
    /// Set for a child: it goes on its parent's machine, so the picker only shows it.
    locked: Option<&'static str>,
}

/// The picker for the machine of a new task, or `None` while the app knows one machine, where it can never apply.
/// A machine whose link is not connected is listed but cannot be picked. A new child (`parent`) shows its parent's machine.
fn machine_select(linked: &[Value], items: &BTreeMap<String, Value>, parent: Option<&Value>, chosen: &str) -> Option<MachineSelect> {
    if !many_machines(items, linked) {
        return None;
    }
    let link_of = |name: &str| linked.iter().find(|m| m["name"] == name).map(|m| m["link"].as_str().unwrap_or_default().to_owned());
    let mut names: Vec<String> = vec![LOCAL_MACHINE.to_owned()];
    for name in linked.iter().filter_map(|m| m["name"].as_str()).chain(items.values().map(machine_of)) {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names[1..].sort();
    let entries: Vec<SelectItem> = names
        .iter()
        .map(|name| {
            let item = SelectItem::new(name.clone(), machine_label(name).to_owned()).icon(Icon::Terminal);
            let why = match link_of(name) {
                _ if name == LOCAL_MACHINE => None,
                Some(link) if link == "connected" => None,
                Some(link) => Some(link.replace('_', " ")),
                None => Some("not linked".to_owned()),
            };
            match why {
                Some(why) => item.disabled(why),
                None => item,
            }
        })
        .collect();
    let pick = |name: &str| entries.iter().find(|i| i.value == name).cloned();
    if let Some(parent) = parent {
        let selected = pick(machine_of(parent)).unwrap_or_else(|| SelectItem::new(machine_of(parent).to_owned(), machine_label(machine_of(parent)).to_owned()));
        return Some(MachineSelect { items: entries, selected, locked: Some("A sub-task goes on its parent's machine") });
    }
    let selected = pick(chosen).filter(|i| !i.disabled).or_else(|| pick(LOCAL_MACHINE)).expect("this computer is always listed");
    Some(MachineSelect { items: entries, selected, locked: None })
}

/// The Group by select's rows: the fixed groups, then one per tag namespace the tasks use or a machine declared, with how many
/// values it has. `current` is listed even when nothing has its namespace, so a saved view keeps its choice.
fn group_items(items: &BTreeMap<String, Value>, current: &Group, declared: &TaskGroups) -> Vec<SelectItem> {
    let mut found = group::namespaces(items.values().flat_map(|item| item["tags"].as_array().into_iter().flatten().filter_map(Value::as_str)), declared);
    if let Group::Tag(namespace) = current
        && !found.iter().any(|(n, _)| n == namespace)
    {
        found.push((namespace.clone(), 0));
        found.sort();
    }
    let fixed = Group::FIXED.iter().map(|(group, _)| group_item(group));
    let namespaces = found.into_iter().map(|(namespace, values)| {
        let hint = match values {
            1 => "1 value".to_owned(),
            n => format!("{n} values"),
        };
        SelectItem::new(Group::Tag(namespace.clone()).key(), namespace).hint(hint).group("Tag namespace")
    });
    fixed.chain(namespaces).collect()
}

fn group_item(group: &Group) -> SelectItem {
    let item = SelectItem::new(group.key(), group.label());
    match group {
        Group::Tag(_) => item.group("Tag namespace"),
        _ => item,
    }
}

/// What the new-task field holds: the title, with `repo:owner/name` and `tag:a,b` written anywhere in it, as in the search box.
#[derive(Debug, Default, PartialEq)]
struct NewTask {
    title: String,
    repo: Option<String>,
    tags: Vec<String>,
}

fn new_task(text: &str) -> NewTask {
    let mut task = NewTask::default();
    let mut words = Vec::new();
    for token in text.split_whitespace() {
        if let Some(repo) = token.strip_prefix("repo:").filter(|r| !r.is_empty()) {
            task.repo = Some(repo.to_owned());
        } else if let Some(tags) = token.strip_prefix("tag:").filter(|t| !t.is_empty()) {
            task.tags.extend(tags.split([',', '+']).filter(|t| !t.is_empty()).map(str::to_owned));
        } else {
            words.push(token);
        }
    }
    task.title = words.join(" ");
    task
}

/// The `task.create` input for the title field: a child of `parent` (the daemon takes its machine from the parent),
/// or an epic, which names its machine only when that is not this computer. A parent of an offline machine is an error with the reason.
/// The repo is the typed one, else the parent's, else `scope_repo`: the one repo the search narrows to.
fn create_params(field: &str, items: &BTreeMap<String, Value>, linked: &[Value], parent: Option<&str>, chosen: &str, scope_repo: Option<&str>) -> Result<Value, String> {
    let typed = new_task(field);
    if typed.title.is_empty() {
        return Err("A task needs a title beside its repo: and tag:".to_owned());
    }
    let parent_item = parent.and_then(|id| items.get(id));
    if let Some(why) = parent_item.and_then(offline_reason) {
        return Err(why);
    }
    let machine = machine_select(linked, items, parent_item, chosen).map_or_else(|| LOCAL_MACHINE.to_owned(), |m| m.selected.value.to_string());
    let mut params = match parent {
        Some(parent) => json!({ "title": typed.title, "parent_id": parent }),
        None if machine == LOCAL_MACHINE => json!({ "title": typed.title, "type": "epic" }),
        None => json!({ "title": typed.title, "type": "epic", "machine": machine }),
    };
    let parent_repo = parent_item.map(|p| text(p, "repo")).filter(|r| !r.is_empty());
    if let Some(repo) = typed.repo.as_deref().or(parent_repo).or(scope_repo) {
        params["repo"] = json!(repo);
    }
    if !typed.tags.is_empty() {
        params["tags"] = json!(typed.tags);
    }
    Ok(params)
}

/// Puts what a section's + stands for on a `task.create` input. A repo typed in the title wins.
fn apply_seed(params: &mut Value, seed: &Seed, typed_repo: bool) {
    if let Some(repo) = seed.repo.as_deref().filter(|_| !typed_repo) {
        params["repo"] = json!(repo);
    }
    if let Some(tag) = &seed.tag {
        let mut tags = params["tags"].as_array().cloned().unwrap_or_default();
        if !tags.iter().any(|t| t.as_str().is_some_and(|t| t.eq_ignore_ascii_case(tag))) {
            tags.push(json!(tag));
        }
        params["tags"] = json!(tags);
    }
}

/// N puts the keyboard in the new-task field, unless a key press is typing.
fn opens_new_task(keystroke: &Keystroke, typing: bool) -> bool {
    let m = keystroke.modifiers;
    !typing && keystroke.key == "n" && !m.platform && !m.control && !m.alt && !m.function && !m.shift
}

/// F opens the filter, unless a key press is typing.
fn opens_filter(keystroke: &Keystroke, typing: bool) -> bool {
    let m = keystroke.modifiers;
    !typing && keystroke.key == "f" && !m.platform && !m.control && !m.alt && !m.function
}

/// The detail panel's width is kept apart for the Tasks page and a Tasks pane in a session. Under
/// 320 px its header wraps; the list keeps at least a quarter of the view.
fn detail_spec(place: &str) -> Spec {
    let key = if place == "pane" { "tasks.detail.pane" } else { "tasks.detail.page" };
    Spec { key, side: Side::Right, default: Size::Share(0.42), min: 320.0, max_share: 0.75 }
}

impl TasksView {
    fn detail_panel(&self, cx: &mut Context<Self>) -> Div {
        self.detail_width.panel("tasks-detail-edge", |v: &mut Self| &mut v.detail_width, cx).bg(c("chrome"))
    }

    /// The kept width (unzoomed px) and the panel's width as drawn, for window tests.
    #[cfg(test)]
    pub(crate) fn detail_widths(&self) -> (Option<f32>, Pixels) {
        self.detail_width.widths()
    }

    /// `place` keeps the detail panel's width apart per kind of place: `page` or `pane`.
    pub fn new(place: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| QueryField::new("tasks", "Search or filter", &query::GRAMMAR, window, cx).hint("Search by title, or filter: repo:owner/name status:open is:blocked tag:a,b"));
        cx.subscribe_in(&query, window, |this, _, event: &QueryEvent, window, cx| match event {
            QueryEvent::Change(_) => this.scope_changed(cx),
            QueryEvent::MenuClosed => window.focus(&this.focus, cx),
            QueryEvent::Escape => {}
        })
        .detach();
        let new_title = cx.new(|cx| InputState::new(window, cx).placeholder(composer_placeholder(None)));
        cx.subscribe(&new_title, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.pending_create = true;
                cx.notify();
            }
        })
        .detach();
        let machine = cx.new(|cx| {
            let mut select = Select::new("tasks-machine", window, cx);
            select.set_compact(true);
            select.set_leading_icon(Some(Icon::Terminal));
            select
        });
        let mut subscriptions = vec![cx.subscribe(&machine, |this, _, SelectEvent::Change(item), cx| {
            this.machine_chosen = item.value.to_string();
            cx.notify();
        })];
        // The select's popover draws deferred, and its search box and arrows take keys as actions, so keys reach it from here.
        let weak = cx.entity().downgrade();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            let handled = weak
                .update(cx, |this, cx| {
                    let group = this.group_select.update(cx, |select, cx| select.handle_key(&event.keystroke, window, cx));
                    group || this.machine.update(cx, |select, cx| select.handle_key(&event.keystroke, window, cx))
                })
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        }));
        let group_select = cx.new(|cx| {
            let mut select = Select::new("tasks-group", window, cx);
            select.set_compact(true);
            // A namespace row carries its value count as a hint, which the control's width would cut.
            select.fit_list(z(DISPLAY_LIST_MAX));
            select.set_items(group_items(&BTreeMap::new(), &Group::None, &TaskGroups::new()), cx);
            select.set_selected(Some(group_item(&Group::None)), cx);
            select
        });
        subscriptions.push(cx.subscribe(&group_select, |this, _, SelectEvent::Change(item), cx| {
            this.display.group = Group::parse(&item.value);
            this.scope_changed(cx);
        }));
        let new_comment = cx.new(|cx| TextareaState::new(window, cx).placeholder("Leave a comment").auto_grow(2, 10));
        // Enter is a newline here; Cmd+Enter (Ctrl+Enter off macOS) posts.
        cx.subscribe(&new_comment, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = event {
                this.pending_comment = true;
                cx.notify();
            }
        })
        .detach();
        let watch = daemon::watch_view(cx, |this, cx| this.changed(cx));
        TasksView {
            shown: shown::Shown::default(),
            sessions: BTreeMap::new(),
            declared: TaskGroups::new(),
            page: None,
            mode: Mode::List,
            segment: Segment::Open,
            display: Display::default(),
            display_open: false,
            group_select,
            seed: Seed::default(),
            group_rows: Vec::new(),
            query,
            collapsed: HashSet::new(),
            selected: None,
            cursor: None,
            by_keyboard: ByKeyboard::default(),
            scroll: ScrollHandle::new(),
            reveal: Default::default(),
            last_shown: None,
            detail: None,
            focus: cx.focus_handle(),
            menu: None,
            detail_width: SideWidth::load(detail_spec(place)),
            table_width: Default::default(),
            columns: list::ColumnWidths::load(place),
            anchors: ui::Anchors::default(),
            new_title,
            composer_noun: composer_noun(None),
            machine,
            machine_chosen: crate::machine_scope::default_machine(),
            scope_seen: crate::machine_scope::get(),
            machine_shown: None,
            new_comment,
            error: None,
            pending_create: false,
            pending_comment: false,
            _watch: watch,
            _subscriptions: subscriptions,
        }
    }

    /// The daemon's state moved: refetch the open task's comments when they changed or the last read failed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = &self.detail {
            let rev = daemon::with_tasks(|t| t.comment_revs.get(&detail.id).copied());
            if detail.stale(rev) {
                self.load_detail(detail.id.clone(), cx);
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn focus_list(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// What the machine picker shows: its items with whether each can be picked, the chosen value, and whether the picker is locked.
    #[cfg(test)]
    pub fn machine_picker(&self) -> Option<(Vec<(String, bool)>, String, bool)> {
        self.machine_shown.as_ref().map(|m| (m.items.iter().map(|i| (i.value.to_string(), !i.disabled)).collect(), m.selected.value.to_string(), m.locked.is_some()))
    }

    /// Takes a tab's or a view's list display. It does not report a scope change: call it before
    /// `show`, whose report then carries it.
    pub fn set_display(&mut self, display: Display, cx: &mut Context<Self>) {
        self.display = display;
        self.sync_group_select(cx);
    }

    /// `tasks.open` with `group` or `show_empty`: changes only what it names.
    pub fn set_grouping(&mut self, group: Option<Group>, show_empty: Option<bool>, cx: &mut Context<Self>) {
        if let Some(group) = group {
            self.display.group = group;
        }
        if let Some(show_empty) = show_empty {
            self.display.show_empty = show_empty;
        }
        self.sync_group_select(cx);
    }

    /// Puts the Group by select on the grouping the view has, touching it only when it differs: a select that notifies in every render never lets the window rest.
    fn sync_group_select(&mut self, cx: &mut Context<Self>) {
        let wanted = group_item(&self.display.group);
        self.group_select.update(cx, |select, cx| {
            if select.selected().map(|s| &s.value) != Some(&wanted.value) {
                select.set_selected(Some(wanted), cx);
            }
        });
        cx.notify();
    }

    #[cfg(test)]
    pub fn display(&self) -> &Display {
        &self.display
    }

    pub fn set_page(&mut self, page: String) {
        self.page = Some(page);
    }

    #[cfg(test)]
    pub fn scope(&self, cx: &App) -> (String, bool) {
        (self.query_text(cx), self.mode == Mode::Board)
    }

    pub fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.seed = Seed::default();
        self.selected = Some(id.clone());
        self.load_detail(id, cx);
        cx.notify();
    }

    /// `tasks.open`: the list or board, and a query for the search box.
    /// `focus`: the caret goes after the query (`tasks.open`), not when a pane
    /// sets its scope as it is made.
    pub fn show(&mut self, mode: Option<&str>, query: Option<String>, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        match mode {
            Some("board") => self.mode = Mode::Board,
            Some("list") => self.mode = Mode::List,
            _ => {}
        }
        if let Some(query) = query {
            self.query.update(cx, |q, cx| q.set_text(query, focus, window, cx));
        }
        // set_text does not report a change: only typing does.
        self.scope_changed(cx);
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            self.scope_changed(cx);
        }
    }

    fn scope_changed(&mut self, cx: &mut Context<Self>) {
        let mode = if self.mode == Mode::Board { "board" } else { "list" };
        cx.emit(TasksEvent::Scope { query: self.query_text(cx), mode, display: self.display.clone() });
        cx.notify();
    }

    fn deselect(&mut self, cx: &mut Context<Self>) {
        self.seed = Seed::default();
        if let Some(id) = self.selected.take() {
            self.last_shown = Some(id);
        }
        self.detail = None;
        cx.notify();
    }

    /// A click on a row or card: the selected one closes the detail again.
    fn clicked(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(id.as_str()) {
            self.deselect(cx);
        } else {
            self.select(id, cx);
        }
    }

    /// `tasks.detail`: show or close the detail (`open`), or flip it.
    /// Reopening shows the task it closed on. Returns whether it is open.
    pub fn toggle_detail(&mut self, open: Option<bool>, cx: &mut Context<Self>) -> bool {
        match detail_after(self.selected.as_deref(), self.last_shown.as_deref(), open) {
            Some(id) if self.selected.as_deref() != Some(id.as_str()) => self.select(id, cx),
            Some(_) => {}
            None => self.deselect(cx),
        }
        self.selected.is_some()
    }

    /// Esc closes the Display popover first, then the open menu, then the detail.
    fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if std::mem::take(&mut self.display_open) {
            cx.notify();
            return true;
        }
        if self.menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.selected.is_some() {
            self.deselect(cx);
            return true;
        }
        false
    }

    fn load_detail(&mut self, id: String, cx: &mut Context<Self>) {
        let rev = daemon::with_tasks(|t| t.comment_revs.get(&id).copied());
        if self.detail.as_ref().is_none_or(|d| d.id != id) {
            self.detail = Some(Detail { id: id.clone(), rev, comments: Vec::new(), failed: false });
        }
        let fetch = cx.background_executor().spawn({
            let id = id.clone();
            async move { daemon::call("task.show", json!({ "id": id })) }
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| {
                let detail = this.detail.as_mut().filter(|d| d.id == id);
                match (result, detail) {
                    (Ok(shown), Some(detail)) => {
                        detail.rev = rev;
                        detail.comments = shown["comments"].as_array().cloned().unwrap_or_default();
                        if std::mem::take(&mut detail.failed) {
                            this.error = None;
                        }
                    }
                    (Ok(_), None) => {}
                    (Err(e), detail) => {
                        if let Some(detail) = detail {
                            detail.failed = true;
                        }
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
        })
        .detach();
    }

    /// Runs a daemon call off the UI thread; the event stream brings the
    /// result back into the list, so only a failure needs handling here.
    fn send(&mut self, method: &'static str, params: Value, after: impl FnOnce(&mut Self, Value, &mut Window, &mut Context<Self>) + 'static, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let call = cx.background_executor().spawn(async move { daemon::call(method, params) });
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(value) => after(this, value, window, cx),
                    Err(e) => this.error = Some(if e.data.hint.is_empty() { e.message } else { format!("{} ({})", e.message, e.data.hint) }),
                }
                cx.notify();
            })
        })
        .detach();
    }

    /// Enter in the title field: a child of the selected task, or a new epic
    /// at the top when nothing is selected (the store keeps only epics as roots).
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.new_title.read(cx).value().trim().to_owned();
        if title.is_empty() {
            return;
        }
        let items = daemon::with_tasks(|t| t.items.clone());
        let query = query::parse(&self.query_text(cx));
        let scope_repo = (query.repo.len() == 1).then(|| query.repo[0].clone());
        let seed = self.seed.clone();
        let scope_session = seed.session.clone().or_else(|| query.session().map(str::to_owned));
        // A section under an epic makes tasks of that epic, whatever is selected.
        let parent = seed.parent.clone().or_else(|| self.selected.clone());
        // A task assigned to a session must live on that session's machine.
        let chosen = match (&scope_session, &seed.machine, &parent) {
            (Some(session), _, None) => crate::address::machine_name(session).to_owned(),
            (None, Some(machine), None) => machine.clone(),
            _ => self.machine_chosen.clone(),
        };
        let params = match create_params(&title, &items, &linked_machines(), parent.as_deref(), &chosen, scope_repo.as_deref()) {
            Ok(mut params) => {
                apply_seed(&mut params, &seed, new_task(&title).repo.is_some());
                params
            }
            Err(why) => {
                self.error = Some(why);
                cx.notify();
                return;
            }
        };
        if let Some(parent) = &parent {
            self.collapsed.remove(parent);
        }
        // task.create takes no status: a section's + sets it with an update, as a scoped pane assigns its session.
        let status = seed.status;
        self.send(
            "task.create",
            params,
            move |this, created, window, cx| {
                this.new_title.update(cx, |s, cx| s.set_value("", window, cx));
                let Some(id) = created["id"].as_str() else { return };
                this.select(id.to_owned(), cx);
                if let Some(status) = status {
                    this.send("task.update", json!({ "id": id, "status": status }), |_, _, _, _| {}, window, cx);
                }
                // task.create assigns only to the caller, so a pane scoped to a session assigns
                // the new task with an update; until it lands the task is outside the scope.
                if let Some(session) = &scope_session {
                    this.send("task.update", json!({ "id": id, "assign_session": session }), |_, _, _, _| {}, window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.new_comment.read(cx);
        let message = without_newline_before(&field.value(), field.cursor()).trim().to_owned();
        let Some(id) = self.selected.clone().filter(|_| !message.is_empty()) else { return };
        if let Some(why) = daemon::with_tasks(|t| t.items.get(&id).and_then(offline_reason)) {
            self.error = Some(why);
            cx.notify();
            return;
        }
        self.send(
            "task.comment",
            json!({ "id": id, "message": message }),
            |this, _, window, cx| {
                this.new_comment.update(cx, |s, cx| s.set_value("", window, cx));
            },
            window,
            cx,
        );
    }

    fn set_status(&mut self, id: String, status: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = daemon::with_tasks(|t| t.items.get(&id).and_then(offline_reason)) {
            self.error = Some(why);
            cx.notify();
            return;
        }
        self.send("task.update", json!({ "id": id, "status": status }), |_, _, _, _| {}, window, cx);
    }

    /// The one-step done action: finished tasks reopen.
    fn toggle_done(&mut self, id: String, status: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_status(id, if tree::finished(status) { "open" } else { "done" }, window, cx);
    }

    /// An arrow, Home, End, Page or Enter key on the list: moves the cursor, folds, or opens the
    /// detail. Returns whether the key was taken.
    fn list_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        if self.mode != Mode::List || keystroke.modifiers.modified() {
            return false;
        }
        let Some(key) = nav_key(&keystroke.key) else { return false };
        let lines = self.refresh_shown(cx).lines;
        let from = self.cursor.clone().or_else(|| self.selected.clone());
        self.by_keyboard.key();
        match tree::cursor_step(&lines, &self.collapsed, from.as_deref(), key) {
            Nav::Move(at) => {
                self.cursor = Some(lines[at].id());
                self.reveal.set(Some(at));
            }
            Nav::Fold(at, open) => {
                self.cursor = Some(lines[at].id());
                match &lines[at] {
                    tree::Line::Header(header) => {
                        self.display.set_folded(&header.key, !open);
                        self.scope_changed(cx);
                    }
                    tree::Line::Task(row) if open => _ = self.collapsed.remove(&row.id),
                    tree::Line::Task(row) => _ = self.collapsed.insert(row.id.clone()),
                }
            }
            Nav::Activate(at) => {
                self.cursor = Some(lines[at].id());
                match &lines[at] {
                    tree::Line::Header(header) => {
                        self.display.toggle_fold(&header.key);
                        self.scope_changed(cx);
                    }
                    tree::Line::Task(row) => self.select(row.id.clone(), cx),
                }
            }
            Nav::Stay => {}
        }
        cx.notify();
        true
    }

    /// A click on a column's header in the list.
    fn sort_by(&mut self, by: group::SortBy, cx: &mut Context<Self>) {
        self.display.sort = group::Sort::clicked(self.display.sort, by);
        self.scope_changed(cx);
    }

    /// A click on a section's band, or Enter on it.
    fn toggle_section(&mut self, key: &str, cx: &mut Context<Self>) {
        self.display.toggle_fold(key);
        self.scope_changed(cx);
    }

    /// A section's +: the composer takes what the section stands for on the next task, and the keyboard.
    /// The selection goes, so the new task lands in the section as its own row (an epic section's +
    /// makes a child of that epic) and never as a hidden child of whatever row was selected.
    fn new_in(&mut self, seed: Seed, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_some() {
            self.deselect(cx);
        }
        self.seed = seed;
        self.new_title.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn toggle_fold(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(id) {
            self.collapsed.insert(id.to_owned());
        }
        cx.notify();
    }

    /// Opens a menu below the button that `anchor` tracks.
    fn open_menu(&mut self, kind: MenuFor, anchor: &str, pointer: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.anchors.below(anchor, pointer);
        self.display_open = false;
        self.menu = Some(OpenMenu { kind, at, list: ui::MenuList::default() });
        self.focus_for_menu_keys(window, cx);
    }

    /// A menu takes its keys through this view's key handler, so the view needs the focus; a field that has it keeps it.
    fn focus_for_menu_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// A right-click on a row or card: the task's menu at the pointer, and not the pane's.
    fn task_context_menu(&self, id: String, cx: &mut Context<Self>) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            this.menu = Some(OpenMenu { kind: MenuFor::Actions(id.clone()), at: ui::MenuAt::Pointer(event.position), list: ui::MenuList::default() });
            this.focus_for_menu_keys(window, cx);
        })
    }

    /// A text field, or the open filter's search box, has the keyboard.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.query.read(cx).typing(window, cx) || self.new_title.read(cx).focus_handle(cx).is_focused(window) || self.new_comment.read(cx).focus_handle(cx).is_focused(window)
    }

    pub(crate) fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).text(cx)
    }

    /// `tasks.filter`: opens the filter under its button, at `field` when given
    /// (status, type, assignee, blocked, repo, tag), or closes it.
    pub fn open_filter(&mut self, open: bool, field: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if !open {
            self.query.update(cx, |q, cx| q.open_filter(false, None, window, cx));
            return Ok(());
        }
        if let Some(field) = field.filter(|f| Field::from_key(f).is_none()) {
            return Err(format!("no filter field {field:?}: status, type, assignee, blocked, repo, machine or tag"));
        }
        self.query.update(cx, |q, cx| q.open_filter(true, field, window, cx));
        Ok(())
    }

    /// `tasks.display`: opens the Display popover, with its Group by list when `list`, or closes it.
    pub fn open_display(&mut self, open: bool, list: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.display_open = open;
        let select = self.group_select.clone();
        match (open && list, select.read(cx).is_open()) {
            // The list hangs from its control, which only has bounds once the popover drew a frame.
            (true, false) => window.on_next_frame(move |window, cx| select.update(cx, |select, cx| select.open("", window, cx))),
            (false, true) => select.update(cx, |select, cx| select.close(window, cx)),
            _ => {}
        }
        cx.notify();
    }

    /// F: opens the filter below its button, or closes it.
    fn toggle_filter_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |q, cx| q.toggle_filter(point(px(0.0), px(0.0)), window, cx));
    }

    /// Puts the Group by select's rows on the tag namespaces the tasks have, touching it only when they differ.
    fn sync_group_rows(&mut self, items: &BTreeMap<String, Value>, cx: &mut Context<Self>) {
        let wanted = group_items(items, &self.display.group, &self.declared);
        if wanted != self.group_rows {
            self.group_select.update(cx, |select, cx| select.set_items(wanted.clone(), cx));
            self.group_rows = wanted;
        }
    }

    /// Keeps the machine picker in step with what the daemon knows. It is touched only when it would change, because a select that notifies in every render never lets the window rest.
    fn sync_machine_select(&mut self, items: &BTreeMap<String, Value>, selected: Option<&Value>, cx: &mut Context<Self>) {
        let scope = crate::machine_scope::get();
        if scope != self.scope_seen {
            self.machine_chosen = crate::machine_scope::default_machine();
            self.scope_seen = scope;
        }
        let wanted = machine_select(&linked_machines(), items, selected, &self.machine_chosen);
        if wanted == self.machine_shown {
            return;
        }
        if let Some(wanted) = &wanted {
            self.machine.update(cx, |select, cx| {
                select.set_items(wanted.items.clone(), cx);
                select.set_selected(Some(wanted.selected.clone()), cx);
                select.set_disabled(wanted.locked.map(SharedString::from), cx);
            });
        }
        self.machine_shown = wanted;
    }

    /// The rows of the open menu: the status picker, or the full actions menu of a task.
    fn menu_entries(&self, kind: &MenuFor, items: &BTreeMap<String, Value>) -> Vec<MenuEntry> {
        let (MenuFor::Status(task) | MenuFor::Actions(task)) = kind;
        let current = items.get(task).map(|i| text(i, "status").to_owned()).unwrap_or_default();
        let why = items.get(task).and_then(offline_reason);
        // A write on a task of an offline machine stays in the menu, faded, with the reason.
        let write = |id: String, label: String, icon: Option<Icon>, checked: bool| match &why {
            Some(why) => MenuEntry::disabled(label, icon, why.clone()),
            None => MenuEntry::item(id, label, icon, checked),
        };
        let mut entries: Vec<MenuEntry> = STATUS_LABELS.iter().map(|(s, l)| write(format!("status:{s}"), (*l).to_owned(), None, *s == current)).collect();
        if matches!(kind, MenuFor::Actions(_)) {
            let item = items.get(task);
            let assigned = item.map(|i| text(i, "session_id").to_owned()).unwrap_or_default();
            entries.insert(0, MenuEntry::Label("Status".into()));
            entries.push(MenuEntry::Separator);
            entries.push(MenuEntry::Label("Assign".into()));
            let sessions = daemon::with_sessions(|d| d.items.clone());
            for (id, name) in assignable(&sessions, item.map_or("", |i| text(i, "repo")), item.map_or(LOCAL_MACHINE, machine_of)) {
                let on = id == assigned;
                entries.push(write(format!("assign:{id}"), name, Some(Icon::Terminal), on));
            }
            if !assigned.is_empty() {
                entries.push(write("unassign".into(), "Unassign".into(), None, false));
            }
            entries.push(MenuEntry::Separator);
            entries.push(MenuEntry::item("open", "Open", None, false));
            entries.push(write("edit".into(), "Edit\u{2026}".into(), None, false));
            entries.push(MenuEntry::item("copy-id", "Copy ID", Some(Icon::Copy), false));
            // Finished work archives; anything archived comes back. An unfinished task offers neither.
            if item.is_some_and(query::is_archived) {
                entries.push(write("restore".into(), "Restore".into(), None, false));
            } else if tree::finished(&current) {
                entries.push(write("archive".into(), "Archive".into(), None, false));
            }
            entries.push(write("delete".into(), "Delete\u{2026}".into(), None, false));
        }
        entries
    }

    /// What picking a row of the open menu does, by click or by Enter.
    fn pick_menu(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(OpenMenu { kind: MenuFor::Status(task) | MenuFor::Actions(task), .. }) = &self.menu else { return };
        let task = task.clone();
        if let Some(status) = id.strip_prefix("status:") {
            self.set_status(task, status, window, cx);
        } else if id == "copy-id" {
            cx.write_to_clipboard(ClipboardItem::new_string(task));
        } else if id == "edit" {
            cx.emit(TasksEvent::Run("task.edit", json!({ "id": task })));
        } else if id == "open" {
            self.select(task, cx);
        } else if let Some(session) = id.strip_prefix("assign:") {
            self.send("task.update", json!({ "id": task, "assign_session": session }), |_, _, _, _| {}, window, cx);
        } else if id == "unassign" {
            self.send("task.update", json!({ "id": task, "unassign": true }), |_, _, _, _| {}, window, cx);
        } else if id == "archive" || id == "restore" {
            let method = if id == "archive" { "task.archive" } else { "task.restore" };
            self.send(method, json!({ "id": task }), |_, _, _, _| {}, window, cx);
        } else if id == "delete" {
            cx.emit(TasksEvent::Run("tasks.delete", json!({ "id": task })));
        }
        cx.notify();
    }

    fn menu_items() -> BTreeMap<String, Value> {
        daemon::with_tasks(|t| t.items.clone())
    }

    /// A key press while a menu is open. Answers whether the menu took it.
    fn menu_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(open) = &self.menu else { return false };
        let entries = self.menu_entries(&open.kind, &Self::menu_items());
        let Some(open) = &mut self.menu else { return false };
        match open.list.handle_key(keystroke, &entries) {
            ui::MenuKey::Pick(id) => {
                self.pick_menu(&id, window, cx);
                self.menu = None;
            }
            ui::MenuKey::Dismiss => self.menu = None,
            ui::MenuKey::Handled => {}
            ui::MenuKey::Ignored => return false,
        }
        cx.notify();
        true
    }

    fn render_menu(&self, items: &BTreeMap<String, Value>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        let dismiss = cx.listener(|this, _: &(), _, cx| {
            this.menu = None;
            cx.notify();
        });
        Some(
            ui::menu(
                "tasks-task-menu",
                open.at,
                &open.list,
                self.menu_entries(&open.kind, items),
                cx.listener(|this, id: &SharedString, window, cx| this.pick_menu(id, window, cx)),
                move |window, cx| dismiss(&(), window, cx),
            )
            .into_any_element(),
        )
    }

    /// Display, beside the search box's Filter: how the list's sections and the board's columns are grouped.
    fn display_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        ui::control("tasks-display", self.display_open)
            .relative()
            .child(self.anchors.track("display"))
            .child(ui::icon(Icon::Rows, 13.0, c("muted")))
            .child("Display")
            .when(self.display.grouped(), |d| d.child(div().flex_none().size(z(6.0)).rounded_full().bg(c("accent"))))
            .on_click(cx.listener(|this, _, _, cx| {
                this.display_open = !this.display_open;
                cx.notify();
            }))
    }

    /// The Display popover: Group by and Show empty groups, hung from its button.
    fn render_display(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.display_open {
            return None;
        }
        let button = self.anchors.bounds("display");
        let at = self.anchors.below("display", point(px(0.0), px(0.0)));
        // Two columns: the labels never wrap or run under a control, and the controls start on one line.
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(z(12.0))
                .h(z(36.0))
                .px(z(8.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("foreground"))
                .child(div().flex_none().w(z(DISPLAY_LABELS)).whitespace_nowrap().child(label))
                .child(div().flex_1().min_w_0().flex().items_center().child(control))
        };
        let weak = cx.entity().downgrade();
        let show_empty = Switch::new("tasks-show-empty", self.display.show_empty).label("Show empty groups").on_change(move |on, _, cx| {
            weak.update(cx, |this, cx| {
                this.display.show_empty = on;
                this.scope_changed(cx);
            })
            .ok();
        });
        let body = ui::select::popover_chrome("tasks-display-popover")
            .w(z(DISPLAY_WIDTH))
            .p(z(6.0))
            // A pick in the Group by list is a click outside this box too, and the button toggles the popover itself.
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if this.group_select.read(cx).is_open() || button.is_some_and(|b| b.contains(&event.position)) {
                    return;
                }
                this.display_open = false;
                cx.notify();
            }))
            .child(row("Group by", div().w_full().child(self.group_select.clone()).into_any_element()))
            .child(row("Show empty groups", show_empty.into_any_element()))
            .child(row("Sub-group", div().text_color(c("dim")).child("None").into_any_element()).opacity(tokens::fade::DISABLED).id("tasks-subgroup").tooltip(tip("Sub-groups are not available yet")));
        Some(deferred(ui::popover::place(at).child(body)).with_priority(ui::select::POPOVER_PRIORITY - 1).into_any_element())
    }

    fn toolbar(&self, counts: [usize; 4], cx: &mut Context<Self>) -> Div {
        let status = daemon::status();
        let link = Link::parse(status.state);
        let (dot, word) = match link {
            Link::Connected if status.newer => (c("warning"), format!("daemon {} (newer than the app)", status.version.unwrap_or_default())),
            Link::Connected => (c(link.token()), String::new()),
            Link::Connecting => (c(link.token()), "starting the daemon\u{2026}".to_owned()),
            Link::Offline => (c(link.token()), status.error.unwrap_or_else(|| "the daemon is not running".into())),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .px(z(12.0))
            .h(z(crate::ui::shell::BAR))
            .border_b_1()
            .border_color(c("border"))
            .child(
                ui::segmented()
                    .child(ui::icon_button("tasks-mode-list", Icon::List, self.mode == Mode::List).on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::List, cx))))
                    .child(ui::icon_button("tasks-mode-board", Icon::Board, self.mode == Mode::Board).on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Board, cx)))),
            )
            .when_some(self.page.clone(), |d, page| {
                let (label, edited) = crate::views::switch_label(&page, "All tasks");
                d.child(ui::view_switch("tasks-view-switch", label.into(), edited).on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(TasksEvent::Run("saved_view.menu", json!({ "id": page })));
                })))
            })
            .child(
                // The field grows to 640 px; the Filter button sits after it.
                div().flex_1().min_w_0().max_w(z(740.0)).child(self.query.clone()),
            )
            .child(self.display_button(cx))
            .child(div().flex_1())
            .when(!word.is_empty() || dot != c(Link::Connected.token()), |d| {
                d.child(div().flex().items_center().gap(z(6.0)).text_size(z(tokens::text::BODY)).text_color(c("dim")).child(div().size(z(7.0)).rounded_full().bg(dot)).child(word))
            })
            .child({
                let resting = status_control_reason(self.mode, &self.display.group);
                let on_board = resting.is_some();
                div().id("tasks-segments").flex_none().when_some(resting, |d, why| d.opacity(tokens::fade::DISABLED).tooltip(tip(why))).child(ui::segmented().children(
                    Segment::ALL.iter().enumerate().map(|(n, (segment, label))| {
                        let segment = *segment;
                        ui::segment(SharedString::from(format!("tasks-segment-{label}")), *label, Some(counts[n]), self.segment == segment && !on_board).when(on_board, |d| d.cursor_default()).when(
                            !on_board,
                            |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    this.segment = segment;
                                    cx.notify();
                                }))
                            },
                        )
                    }),
                ))
            })
    }
}

impl Render for TasksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _view = crate::bench::view("tasks", cx);
        if std::mem::take(&mut self.pending_create) {
            self.create(window, cx);
        }
        if std::mem::take(&mut self.pending_comment) {
            self.comment(window, cx);
        }
        for input in [&self.new_title] {
            input.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        }
        self.new_comment.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let base = div()
            .id("tasks-view")
            .debug_selector(|| "tasks-view".into())
            .track_focus(&self.focus)
            // A click anywhere in the view puts focus here so Esc reaches it;
            // a field the click focused keeps it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.by_keyboard.pointer();
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.menu_key(&event.keystroke, window, cx) {
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() && this.escape(cx) {
                    cx.stop_propagation();
                } else if opens_filter(&event.keystroke, this.typing(window, cx)) {
                    this.toggle_filter_menu(window, cx);
                    cx.stop_propagation();
                } else if opens_new_task(&event.keystroke, this.typing(window, cx)) {
                    this.new_title.update(cx, |input, cx| input.focus(window, cx));
                    cx.stop_propagation();
                } else if this.menu.is_none() && !this.display_open && !this.typing(window, cx) && this.list_key(&event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone());
        if !crate::features::enabled("tasks") {
            return base.child(ui::empty_state(crate::features::refusal(Some("tasks".into())).unwrap_or_default(), None)).into_any_element();
        }
        let shown = self.refresh_shown(cx);
        let (loaded, items) = (shown.loaded, shown.items.clone());
        let selected = self.selected.as_ref().and_then(|id| items.get(id).cloned());
        if self.selected.is_some() && selected.is_none() && loaded {
            self.selected = None;
            self.detail = None;
        }
        // The task the composer's next one goes under: a section of an epic names it, else the selection.
        let parent = self.seed.parent.as_ref().and_then(|id| items.get(id)).or(selected.as_ref()).cloned();
        self.sync_machine_select(&items, parent.as_ref(), cx);
        if self.display_open {
            self.sync_group_rows(&items, cx);
        }
        let noun = composer_noun(parent.as_ref());
        if self.composer_noun != noun {
            self.composer_noun = noun;
            let placeholder = composer_placeholder(parent.as_ref());
            self.new_title.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
        }
        if self.last_shown.as_ref().is_some_and(|id| !items.contains_key(id)) && loaded {
            self.last_shown = None;
        }
        let body = match self.mode {
            Mode::List => self.list(&shown, selected.as_ref(), parent.as_ref(), cx).into_any_element(),
            Mode::Board => self.board(&shown, selected.as_ref(), cx).into_any_element(),
        };
        let menu = self.render_menu(&items, cx);
        let display = self.render_display(cx);
        base.child(self.toolbar(shown.counts, cx))
            .child(div().relative().flex().flex_1().min_h_0().child(body))
            .children(ui::connection_strip::errors("tasks-errors", self.error.clone().into_iter().collect()))
            .children(menu)
            .children(display)
            .when(self.detail_width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.detail_width, cx)))
            .when_some(self.columns.held(), |d, get| d.child(SideWidth::drag_listener(get, cx)))
            .into_any_element()
    }
}

/// A task's session as its chip shows it: the key it has in the daemon's sessions, the
/// session's name and what its agent is doing, and the chip's tone. A session the app
/// has no row for (its machine offline, a deleted session) shows its id, outlined.
struct SessionShown {
    key: String,
    label: String,
    tone: ui::Tone,
}

/// Why the Open / Active / Done / All control is faded and disabled, if it is: the board's status
/// columns already split tasks by status. A board grouped by anything else lets the segment filter, as
/// the list does. It stays in place so nothing in the toolbar moves.
fn status_control_reason(mode: Mode, group: &Group) -> Option<&'static str> {
    (mode == Mode::Board && matches!(group, Group::None | Group::Status)).then_some("The board's columns already group tasks by status")
}

/// What Enter in the composer makes: with nothing selected an epic, else a task under the selection.
pub(super) fn composer_noun(selected: Option<&Value>) -> &'static str {
    if selected.is_some() { "task" } else { "epic" }
}

pub(super) fn composer_label(selected: Option<&Value>) -> String {
    selected.map_or_else(|| format!("New {}", composer_noun(None)), |s| format!("New {} under {}", composer_noun(Some(s)), text(s, "title")))
}

pub(super) fn composer_placeholder(selected: Option<&Value>) -> String {
    format!("New {}  (N)  repo:owner/name tag:a,b", composer_noun(selected))
}

/// What a task's session is called: its name, or its id when the app has no row for it.
fn session_name(item: &Value, sessions: &BTreeMap<String, Value>) -> String {
    let id = text(item, "session_id");
    let session = query::assigned_session(item).and_then(|key| sessions.get(&key));
    session.map(|s| text(s, "name")).filter(|n| !n.is_empty()).unwrap_or(id).to_owned()
}

fn session_shown(item: &Value, sessions: &BTreeMap<String, Value>) -> Option<SessionShown> {
    let key = query::assigned_session(item)?;
    let id = text(item, "session_id");
    let Some(session) = sessions.get(&key) else {
        return Some(SessionShown { key, label: id.to_owned(), tone: ui::Tone::Outline });
    };
    let name = session_name(item, sessions);
    let (state, tone) = match text(session, "state") {
        "active" => {
            let status = AgentStatus::parse(text(session, "status")).unwrap_or(AgentStatus::Idle);
            (status.label().to_lowercase(), status.tone())
        }
        other => (other.to_owned(), ui::Tone::Outline),
    };
    Some(SessionShown { key, label: format!("{name} \u{00b7} {state}"), tone })
}

/// The chip for a task's session, live from the daemon's sessions: a click shows the session.
fn session_chip(item: &Value, sessions: &BTreeMap<String, Value>, row: &str) -> Option<Stateful<Div>> {
    let shown = session_shown(item, sessions)?;
    let element_id = SharedString::from(format!("tasks-session-{row}-{}", shown.key));
    let key = shown.key.clone();
    Some(ui::chip(shown.label.clone(), Some(Icon::Terminal), shown.tone).id(element_id).tooltip(tip(shown.label)).cursor_pointer().on_click(move |_, _, _| {
        crate::mods::request(crate::mods::Request::Run { name: "nav.go".into(), args: json!({ "session": key }) });
    }))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{
        NewTask, TaskGroups, apply_seed, assignable, create_params, detail_after, group_items, machine_select, machine_tag, many_machines, new_task, offline_reason, opens_filter, opens_new_task,
        session_shown, spans_machines, without_newline_before,
    };
    use crate::ui::Tone;
    use gpui::Keystroke;

    #[test]
    fn the_status_control_rests_on_a_status_board_with_a_reason_and_works_in_the_list_and_on_a_grouped_board() {
        use super::group::Group;
        for group in [Group::None, Group::Status] {
            assert!(super::status_control_reason(super::Mode::Board, &group).is_some_and(|why| why.contains("columns")));
        }
        for group in [Group::None, Group::Status, Group::Repo, Group::Tag("stage".into())] {
            assert_eq!(super::status_control_reason(super::Mode::List, &group), None);
        }
        for group in [Group::Epic, Group::Repo, Group::Machine, Group::Session, Group::Tag("stage".into())] {
            assert_eq!(super::status_control_reason(super::Mode::Board, &group), None, "the segment filters a board that is not in status columns");
        }
    }

    struct TaskDetail(gpui::Entity<super::TasksView>, Value);

    impl gpui::Render for TaskDetail {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            self.0.update(cx, |v, cx| v.detail(&self.1, &BTreeMap::new(), &Default::default(), cx))
        }
    }

    #[gpui::test]
    fn a_task_comment_being_typed_stays_when_the_task_reads_again(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        cx.update(ktrlr_shell::init);
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| super::TasksView::new("page", window, cx));
            TaskDetail(view, json!({ "id": "gap-task/t-1", "type": "task", "status": "open", "title": "Try it", "desc": "" }))
        });
        let view = host.read_with(cx, |h, _| h.0.clone());
        view.update_in(cx, |v, window, cx| {
            v.new_comment.update(cx, |s, cx| s.set_value("half a thought", window, cx));
            v.load_detail("gap-task/t-1".into(), cx);
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert!(v.detail.as_ref().is_some_and(|d| d.failed), "no daemon answers here, so the read failed and any news reads again");
            v.changed(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, cx| assert_eq!(v.new_comment.read(cx).value().to_string(), "half a thought"));
    }

    #[gpui::test]
    fn a_link_in_a_task_belongs_to_the_tasks_machine(cx: &mut gpui::TestAppContext) {
        use crate::links::click_tests::{Opened, PREVIEW, PREVIEW_HERE, click_body};
        use gpui::AppContext as _;
        cx.update(ktrlr_shell::init);
        for (id, opened) in [("box/t-1", Opened::On("box".into(), 3000)), ("t-1", Opened::Here(PREVIEW_HERE.into()))] {
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| {
                    let mut view = super::TasksView::new("page", window, cx);
                    view.detail = Some(super::Detail { id: id.into(), rev: None, comments: vec![json!({ "id": "tc-1", "message": PREVIEW })], failed: false });
                    view
                });
                TaskDetail(view, json!({ "id": id, "type": "task", "status": "open", "title": "Try it", "desc": PREVIEW }))
            });
            assert_eq!(click_body(cx, &format!("tasks-desc-{id}")), opened, "the description of {id}");
            assert_eq!(click_body(cx, "tasks-comment-tc-1"), opened, "a comment on {id}");
        }
    }

    #[test]
    fn the_composer_placeholder_uses_the_word_of_its_label() {
        let task = json!({ "title": "Ship it", "type": "task" });
        assert_eq!(super::composer_label(None), "New epic");
        assert!(super::composer_placeholder(None).starts_with("New epic "));
        assert_eq!(super::composer_label(Some(&task)), "New task under Ship it");
        assert!(super::composer_placeholder(Some(&task)).starts_with("New task "));
    }

    #[test]
    fn a_task_detail_reads_again_when_its_comments_moved_or_its_last_read_failed() {
        let mut detail = super::Detail { id: "local/t-1".into(), rev: Some(2), comments: Vec::new(), failed: false };
        assert!(!detail.stale(Some(2)));
        assert!(detail.stale(Some(3)));
        detail.failed = true;
        assert!(detail.stale(Some(2)), "a failed task.show tries again on any news");
    }
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn tasks(rows: Vec<Value>) -> BTreeMap<String, Value> {
        rows.into_iter().map(|r| (r["id"].as_str().unwrap().to_owned(), r)).collect()
    }

    fn linked(rows: &[(&str, &str)]) -> Vec<Value> {
        rows.iter().map(|(name, link)| json!({"name": name, "link": link})).collect()
    }

    #[test]
    fn machines_show_only_when_the_app_knows_more_than_one() {
        let local = tasks(vec![json!({"id": "t-1", "machine": "local"}), json!({"id": "t-2"})]);
        assert!(!many_machines(&local, &[]));
        assert_eq!(machine_tag(&local["t-1"], false), None);
        assert!(machine_select(&[], &local, None, "local").is_none(), "the picker can never apply with one machine");
        assert!(many_machines(&local, &linked(&[("box", "connected")])), "a linked machine counts before it has tasks");
        let remote = tasks(vec![json!({"id": "t-1"}), json!({"id": "box/t-1", "machine": "box"})]);
        assert!(many_machines(&remote, &[]), "so does a task of another machine");
        assert_eq!((machine_tag(&remote["t-1"], true), machine_tag(&remote["box/t-1"], true)), (Some("This computer"), Some("box")));
    }

    #[test]
    fn rows_and_cards_name_their_machine_only_when_the_shown_tasks_span_machines() {
        let mixed = tasks(vec![json!({"id": "t-1"}), json!({"id": "t-2", "machine": "local"}), json!({"id": "box/t-1", "machine": "box"})]);
        assert!(!spans_machines(std::iter::empty()), "nothing shown");
        assert!(!spans_machines([&mixed["t-1"], &mixed["t-2"]]), "every shown task is this computer's, though another machine is linked");
        assert!(spans_machines(mixed.values()));
        assert!(!spans_machines([&mixed["box/t-1"]]), "one machine, even when it is not this computer");
    }

    #[test]
    fn the_machine_picker_lists_machines_and_disables_the_ones_not_connected() {
        let items = tasks(vec![json!({"id": "t-1"}), json!({"id": "gone/t-1", "machine": "gone"})]);
        let links = linked(&[("vps", "needs_login"), ("box", "connected")]);
        let picker = machine_select(&links, &items, None, "box").unwrap();
        let listed: Vec<(&str, bool, Option<&str>)> = picker.items.iter().map(|i| (i.value.as_ref(), i.disabled, i.note.as_deref())).collect();
        assert_eq!(listed, [("local", false, None), ("box", false, None), ("gone", true, Some("not linked")), ("vps", true, Some("needs login"))]);
        assert_eq!((picker.selected.value.as_ref(), picker.locked), ("box", None));
        let fallback = machine_select(&links, &items, None, "vps").unwrap();
        assert_eq!(fallback.selected.value.as_ref(), "local", "a choice that cannot be used any more falls back to this computer");
        assert_eq!(machine_select(&links, &items, None, "nope").unwrap().selected.value.as_ref(), "local");
    }

    #[test]
    fn the_new_task_field_reads_repo_and_tags_and_defaults_the_repo() {
        assert_eq!(new_task("Fix login repo:acme/app tag:ui,bug now"), NewTask { title: "Fix login now".into(), repo: Some("acme/app".into()), tags: vec!["ui".into(), "bug".into()] });
        let items = tasks(vec![json!({"id": "t-1", "repo": "acme/parent"}), json!({"id": "t-2"})]);
        let made = |text: &str, parent: Option<&str>, scope: Option<&str>| create_params(text, &items, &[], parent, "local", scope).unwrap();
        assert_eq!(made("A repo:x/y tag:t", None, Some("s/s")), json!({"title": "A", "type": "epic", "repo": "x/y", "tags": ["t"]}), "a typed repo wins");
        assert_eq!(made("A", Some("t-1"), Some("s/s")), json!({"title": "A", "parent_id": "t-1", "repo": "acme/parent"}), "then the parent's");
        assert_eq!(made("A", Some("t-2"), Some("s/s")), json!({"title": "A", "parent_id": "t-2", "repo": "s/s"}), "then the search's one repo");
        assert!(create_params("repo:x/y", &items, &[], None, "local", None).is_err(), "a title is required");
        let key = |text: &'static str| Keystroke::parse(text).unwrap();
        assert!(opens_new_task(&key("n"), false) && !opens_new_task(&key("n"), true) && !opens_new_task(&key("cmd-n"), false));
    }

    #[test]
    fn a_session_names_its_machine_in_its_key() {
        assert_eq!((crate::address::machine_name("box/c-1"), crate::address::machine_name("c-1")), ("box", crate::daemon::LOCAL_MACHINE));
    }

    #[test]
    fn a_new_epic_names_its_machine_only_when_it_is_not_this_computer() {
        let items = tasks(vec![json!({"id": "t-1"})]);
        let links = linked(&[("box", "connected"), ("vps", "offline")]);
        let epic = |chosen: &str| create_params("Ship it", &items, &links, None, chosen, None).unwrap();
        assert_eq!(epic("local"), json!({"title": "Ship it", "type": "epic"}));
        assert_eq!(epic("box"), json!({"title": "Ship it", "type": "epic", "machine": "box"}));
        assert_eq!(epic("vps"), json!({"title": "Ship it", "type": "epic"}), "a machine that is not connected is not sent");
        assert_eq!(create_params("Ship it", &items, &[], None, "box", None).unwrap(), json!({"title": "Ship it", "type": "epic"}), "with one machine the choice never applies");
    }

    #[test]
    fn a_new_child_goes_by_its_parent_and_shows_the_parents_machine() {
        let items = tasks(vec![json!({"id": "t-1"}), json!({"id": "box/t-1", "machine": "box"}), json!({"id": "far/t-1", "machine": "far", "stale": true, "as_of": "2026-12-05T10:00:00Z"})]);
        let links = linked(&[("box", "connected"), ("far", "offline")]);
        let child = create_params("Step", &items, &links, Some("box/t-1"), "local", None).unwrap();
        assert_eq!(child, json!({"title": "Step", "parent_id": "box/t-1"}), "the daemon takes the machine from the parent; none is sent");
        let picker = machine_select(&links, &items, items.get("box/t-1"), "local").unwrap();
        assert_eq!((picker.selected.value.as_ref(), picker.locked.is_some()), ("box", true));
        assert!(machine_select(&links, &items, items.get("t-1"), "box").unwrap().locked.is_some());
        let why = create_params("Step", &items, &links, Some("far/t-1"), "local", None).unwrap_err();
        assert!(why.starts_with("far is offline, last seen"), "{why}");
        assert_eq!(offline_reason(&items["far/t-1"]).as_deref(), Some(why.as_str()));
        assert_eq!(offline_reason(&items["t-1"]), None);
    }

    #[test]
    fn a_task_assigns_only_to_sessions_on_its_machine() {
        let session = |id: &str, machine: &str, repo: &str, state: &str| (id.to_owned(), json!({"id": id, "machine": machine, "name": id, "repo": repo, "state": state}));
        let sessions: BTreeMap<String, Value> =
            [session("s-1", "local", "a/b", "active"), session("s-2", "local", "c/d", "active"), session("box/s-1", "box", "a/b", "active"), session("box/s-2", "box", "a/b", "stopped")]
                .into_iter()
                .collect();
        let ids = |repo: &str, machine: &str| assignable(&sessions, repo, machine).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids("c/d", "local"), ["s-2", "s-1"], "the repo's sessions first");
        assert_eq!(ids("a/b", "box"), ["box/s-1"], "qualified ids as stored, and only active ones");
        assert!(ids("a/b", "vps").is_empty());
    }

    #[test]
    fn f_opens_the_filter_only_when_nothing_is_typing() {
        let key = |text: &'static str| Keystroke::parse(text).unwrap();
        assert!(opens_filter(&key("f"), false));
        assert!(opens_filter(&key("shift-f"), false));
        assert!(!opens_filter(&key("f"), true));
        assert!(!opens_filter(&key("cmd-f"), false));
        assert!(!opens_filter(&key("g"), false));
    }

    #[test]
    fn the_detail_toggle_reopens_the_task_it_closed_on() {
        assert_eq!(detail_after(Some("t1"), None, None), None, "flip closes");
        assert_eq!(detail_after(None, Some("t1"), None).as_deref(), Some("t1"), "flip reopens the last");
        assert_eq!(detail_after(None, None, None), None, "nothing to reopen");
        assert_eq!(detail_after(Some("t2"), Some("t1"), Some(true)).as_deref(), Some("t2"), "open keeps the shown one");
        assert_eq!(detail_after(None, Some("t1"), Some(false)), None);
    }

    #[test]
    fn posting_drops_only_the_newline_cmd_enter_typed() {
        assert_eq!(without_newline_before("one\ntwo\n", 8), "one\ntwo");
        assert_eq!(without_newline_before("one\n\ntwo", 4), "one\ntwo");
        assert_eq!(without_newline_before("one\ntwo", 7), "one\ntwo", "no newline at the cursor");
        assert_eq!(without_newline_before("", 0), "");
    }

    #[test]
    fn a_task_chip_shows_its_sessions_name_and_agent_state_and_follows_its_machine() {
        let sessions: BTreeMap<String, Value> = [
            ("s-1".to_owned(), json!({"id": "s-1", "name": "ktrlr-gate", "state": "active", "status": "working"})),
            ("s-2".to_owned(), json!({"id": "s-2", "name": "parser", "state": "active", "status": "blocked"})),
            ("s-3".to_owned(), json!({"id": "s-3", "name": "docs", "state": "stopped", "status": "idle"})),
            ("box/s-1".to_owned(), json!({"id": "box/s-1", "name": "on-box", "state": "active", "status": "done"})),
        ]
        .into();
        let shown = |session: &str, machine: &str| session_shown(&json!({"id": "t-1", "session_id": session, "machine": machine}), &sessions).map(|s| (s.key, s.label, s.tone));
        assert_eq!(shown("s-1", "local"), Some(("s-1".into(), "ktrlr-gate \u{00b7} working".into(), Tone::Success)));
        assert_eq!(shown("s-2", "local"), Some(("s-2".into(), "parser \u{00b7} needs you".into(), Tone::Warm)));
        assert_eq!(shown("s-3", "local"), Some(("s-3".into(), "docs \u{00b7} stopped".into(), Tone::Outline)));
        assert_eq!(shown("box/s-1", "box"), Some(("box/s-1".into(), "on-box \u{00b7} done".into(), Tone::Neutral)));
        assert_eq!(shown("s-1", "box"), Some(("box/s-1".into(), "on-box \u{00b7} done".into(), Tone::Neutral)), "a bare id on another machine's task is that machine's session");
        assert_eq!(shown("s-gone", "local"), Some(("s-gone".into(), "s-gone".into(), Tone::Outline)), "unknown: the id, outlined");
        assert_eq!(shown("", "local"), None);
    }

    #[test]
    fn the_group_select_lists_the_fixed_groups_then_the_tag_namespaces_with_their_value_counts() {
        use crate::tasks_view::group::Group;
        let items = tasks(vec![json!({"id": "t-1", "tags": ["stage/a", "stage/b", "area/ui"]}), json!({"id": "t-2", "tags": ["Stage/A", "ui"]})]);
        let rows = |current: &Group| {
            group_items(&items, current, &TaskGroups::new())
                .into_iter()
                .map(|i| (i.value.to_string(), i.label.to_string(), i.hint.map(|h| h.to_string()), i.group.map(|g| g.to_string())))
                .collect::<Vec<_>>()
        };
        let listed = rows(&Group::None);
        assert_eq!(listed[..6].iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["none", "status", "epic", "repo", "machine", "session"]);
        assert!(listed[..6].iter().all(|r| r.3.is_none()), "the fixed groups have no heading");
        let namespace = |value: &str, label: &str, hint: &str| (value.to_owned(), label.to_owned(), Some(hint.to_owned()), Some("Tag namespace".to_owned()));
        assert_eq!(listed[6..], [namespace("tag:area", "area", "1 value"), namespace("tag:stage", "stage", "2 values")], "by name; values compare without case");
        let saved = rows(&Group::Tag("lane".into()));
        assert_eq!(saved[6..].iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["tag:area", "tag:lane", "tag:stage"], "a saved view's namespace stays listed before any task has it");
    }

    #[test]
    fn the_group_select_lists_a_declared_namespace_no_task_carries() {
        use crate::daemon::DeclaredValue;
        use crate::tasks_view::group::Group;
        let declared: TaskGroups = [("lane".to_owned(), vec![DeclaredValue { value: "a".into(), label: None }, DeclaredValue { value: "b".into(), label: None }])].into();
        let rows = group_items(&BTreeMap::new(), &Group::None, &declared);
        let lane = rows.iter().find(|i| i.value == "tag:lane").expect("lane is listed");
        assert_eq!(lane.hint.as_ref().map(|h| h.to_string()), Some("2 values".to_owned()));
    }

    #[test]
    fn a_sections_plus_adds_its_tag_and_repo_to_the_new_task_and_a_typed_repo_wins() {
        use crate::tasks_view::group::Seed;
        let base = json!({"title": "x", "parent_id": "t-1", "repo": "parent/repo", "tags": ["ui"]});
        let seed = Seed { repo: Some("org/r".into()), tag: Some("stage/review".into()), ..Seed::default() };
        let mut params = base.clone();
        apply_seed(&mut params, &seed, false);
        assert_eq!((params["repo"].as_str(), params["tags"].clone()), (Some("org/r"), json!(["ui", "stage/review"])), "the section's repo beats the parent's");
        let mut typed = base.clone();
        apply_seed(&mut typed, &seed, true);
        assert_eq!(typed["repo"], "parent/repo", "a repo typed in the title is already in the params and stays");
        let mut again = json!({"title": "x", "tags": ["Stage/Review"]});
        apply_seed(&mut again, &seed, false);
        assert_eq!(again["tags"], json!(["Stage/Review"]), "a tag the task already has is not added twice");
        let mut plain = json!({"title": "x"});
        apply_seed(&mut plain, &Seed::default(), false);
        assert_eq!(plain, json!({"title": "x"}), "a none section adds nothing");
        let mut bare = json!({"title": "x"});
        apply_seed(&mut bare, &Seed { tag: Some("stage/a".into()), ..Seed::default() }, false);
        assert_eq!(bare["tags"], json!(["stage/a"]));
    }
}
