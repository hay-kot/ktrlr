//! The tasks pane (`{ "view": "tasks" }`, owned by the tasks feature), after
//! Hive Desktop's tasks view: a Linear-style list or a status board, one
//! search box with Hive's query grammar, and a detail with the activity.
//! It reads the live state `daemon.rs` keeps from the event stream and
//! writes through daemon calls, so `ktrl`, agents and this pane see one list.

mod board;
mod detail;
mod filters;
mod list;
pub mod query;
mod resize;
pub mod tree;

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextDecoration, TextareaState};
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{self, color as c, z};
use crate::ui::{self, FilterEvent, FilterMenu, Icon, MenuEntry};
use query::{Completion, Field, Part, Query};
use tree::Segment;

pub const VIEW: &str = "tasks";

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
}

struct Detail {
    id: String,
    /// The comment revision these comments were fetched at.
    rev: Option<u64>,
    comments: Vec<Value>,
}

/// Asks the window to run an app command as the person (so it can confirm first).
pub enum TasksEvent {
    Run(&'static str, Value),
}

impl EventEmitter<TasksEvent> for TasksView {}

pub struct TasksView {
    mode: Mode,
    segment: Segment,
    search: Entity<InputState>,
    collapsed: HashSet<String>,
    selected: Option<String>,
    /// The task the detail showed when it closed, for `tasks.detail` to reopen.
    last_shown: Option<String>,
    detail: Option<Detail>,
    focus: FocusHandle,
    filter: Entity<FilterMenu>,
    menu: Option<OpenMenu>,
    /// The values the search field completes, by query key, from the last render's filter fields.
    completes: HashMap<String, Vec<String>>,
    /// The completion row the keyboard is on.
    completion_at: usize,
    /// Esc closed the completions for this text; they come back once it changes.
    completion_closed: Option<String>,
    /// The query text whose tokens the field colors now.
    decorated: Option<String>,
    detail_width: resize::DetailWidth,
    /// Where the menu buttons are, so their menus hang from them.
    anchors: ui::Anchors,
    new_title: Entity<InputState>,
    new_comment: Entity<TextareaState>,
    error: Option<String>,
    /// Enter was pressed; handled at the next render, which has the window
    /// the field needs to clear itself.
    pending_create: bool,
    pending_comment: bool,
    _watch: Task<()>,
    _filter_events: Subscription,
    _keys: Subscription,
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
        "in_progress" => ui::icon(Icon::StatusInProgress, size, c("accent")),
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
fn without_newline_before(text: &str, cursor: usize) -> String {
    match cursor.checked_sub(1).filter(|at| text.get(*at..cursor) == Some("\n")) {
        Some(at) => format!("{}{}", &text[..at], &text[cursor..]),
        None => text.to_owned(),
    }
}

/// Markdown joins single newlines into one paragraph. A comment keeps the
/// lines it was typed with, so each line break outside a code fence becomes
/// a hard break.
pub(crate) fn hard_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        out.push_str(line);
        if let Some(next) = lines.peek() {
            let breaks = !fenced && !line.trim().is_empty() && !next.trim().is_empty() && !line.ends_with("  ");
            out.push_str(if breaks { "  \n" } else { "\n" });
        }
    }
    out
}

/// The values each query key completes: the filter's own lists, so typing and
/// the dropdown offer the same things.
fn completes(fields: &[ui::FilterField]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = fields.iter().map(|f| (f.key.to_string(), f.values.iter().map(|v| v.value.to_string()).collect())).collect();
    out.insert("status".into(), query::STATUSES.iter().map(|s| s.to_string()).collect());
    out.insert("is".into(), ["blocked", "assigned", "unassigned"].map(String::from).to_vec());
    out
}

/// Sessions a task can go to, by name: active ones of the task's repo first,
/// then the rest, at most eight so the menu stays short.
fn assignable(repo: &str) -> Vec<(String, String)> {
    let mut out: Vec<(bool, String, String)> = daemon::with_sessions(|d| {
        d.items
            .iter()
            .filter(|(_, s)| s["state"] == "active")
            .map(|(id, s)| (s["repo"].as_str() != Some(repo) || repo.is_empty(), s["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id).to_owned(), id.clone()))
            .collect()
    });
    out.sort();
    out.into_iter().take(8).map(|(_, name, id)| (id, name)).collect()
}

/// F opens the filter, unless a key press is typing.
fn opens_filter(keystroke: &Keystroke, typing: bool) -> bool {
    let m = keystroke.modifiers;
    !typing && keystroke.key == "f" && !m.platform && !m.control && !m.alt && !m.function
}

fn mono() -> SharedString {
    settings::get().font_family.clone().into()
}

impl TasksView {
    /// `place` keeps the detail panel's width apart per kind of place: `page` or `pane`.
    pub fn new(place: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search or filter: repo:owner/name status:open is:blocked"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        })
        .detach();
        let new_title = cx.new(|cx| InputState::new(window, cx).placeholder("New task"));
        cx.subscribe(&new_title, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.pending_create = true;
                cx.notify();
            }
        })
        .detach();
        let new_comment = cx.new(|cx| TextareaState::new(window, cx).placeholder("Leave a comment").auto_grow(2, 10));
        // Enter is a newline here; Cmd+Enter (Ctrl+Enter off macOS) posts.
        cx.subscribe(&new_comment, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = event {
                this.pending_comment = true;
                cx.notify();
            }
        })
        .detach();
        let filter = cx.new(|cx| FilterMenu::new("tasks-filter-menu", window, cx));
        let filter_events = cx.subscribe_in(&filter, window, |this, filter, event: &FilterEvent, window, cx| match event {
            FilterEvent::Toggle { field, value } => this.toggle_filter(field, value, window, cx),
            FilterEvent::Close => {
                if filter.read(cx).has_focus(window, cx) {
                    window.focus(&this.focus, cx);
                }
            }
        });
        let weak = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let handled = weak
                .update(cx, |this, cx| this.filter.update(cx, |filter, cx| filter.handle_key(&event.keystroke, window, cx)) || this.completion_key(&event.keystroke, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        let changes = daemon::watch();
        let watch = cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.changed(cx)).is_err() {
                    break;
                }
            }
        });
        TasksView {
            mode: Mode::List,
            segment: Segment::Open,
            search,
            collapsed: HashSet::new(),
            selected: None,
            last_shown: None,
            detail: None,
            focus: cx.focus_handle(),
            filter,
            menu: None,
            completes: HashMap::new(),
            detail_width: resize::DetailWidth::load(place),
            completion_at: 0,
            completion_closed: None,
            decorated: None,
            anchors: ui::Anchors::default(),
            new_title,
            new_comment,
            error: None,
            pending_create: false,
            pending_comment: false,
            _watch: watch,
            _filter_events: filter_events,
            _keys: keys,
        }
    }

    /// The daemon's state moved: refetch the open task's comments when they changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = &self.detail {
            let rev = daemon::with_tasks(|t| t.comment_revs.get(&detail.id).copied());
            if rev != detail.rev {
                self.load_detail(detail.id.clone(), cx);
            }
        }
        cx.notify();
    }

    pub fn select(&mut self, id: String, cx: &mut Context<Self>) {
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
            let end = query.len();
            self.search.update(cx, |s, cx| {
                s.set_value(query, window, cx);
                s.set_selected_range(end..end, cx);
            });
            if focus {
                window.focus(&self.search.read(cx).focus_handle(cx), cx);
            }
        }
        cx.notify();
    }

    fn deselect(&mut self, cx: &mut Context<Self>) {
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

    /// Esc closes the open menu first, then the detail.
    fn escape(&mut self, cx: &mut Context<Self>) -> bool {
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
            self.detail = Some(Detail { id: id.clone(), rev, comments: Vec::new() });
        }
        let fetch = cx.background_executor().spawn({
            let id = id.clone();
            async move { daemon::call("task.show", json!({ "id": id })) }
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(shown) => {
                        if let Some(detail) = this.detail.as_mut().filter(|d| d.id == id) {
                            detail.rev = rev;
                            detail.comments = shown["comments"].as_array().cloned().unwrap_or_default();
                        }
                    }
                    Err(e) => this.error = Some(e.message),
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
        let params = match &self.selected {
            Some(parent) => json!({ "title": title, "parent_id": parent }),
            None => json!({ "title": title, "type": "epic" }),
        };
        if let Some(parent) = &self.selected {
            self.collapsed.remove(parent);
        }
        self.send("task.create", params, |this, created, window, cx| {
            this.new_title.update(cx, |s, cx| s.set_value("", window, cx));
            if let Some(id) = created["id"].as_str() {
                this.select(id.to_owned(), cx);
            }
        }, window, cx);
    }

    fn comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.new_comment.read(cx);
        let message = without_newline_before(&field.value(), field.cursor()).trim().to_owned();
        let Some(id) = self.selected.clone().filter(|_| !message.is_empty()) else { return };
        self.send("task.comment", json!({ "id": id, "message": message }), |this, _, window, cx| {
            this.new_comment.update(cx, |s, cx| s.set_value("", window, cx));
        }, window, cx);
    }

    fn set_status(&mut self, id: String, status: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.send("task.update", json!({ "id": id, "status": status }), |_, _, _, _| {}, window, cx);
    }

    /// The one-step done action: finished tasks reopen.
    fn toggle_done(&mut self, id: String, status: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_status(id, if tree::finished(status) { "open" } else { "done" }, window, cx);
    }

    fn toggle_fold(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(id) {
            self.collapsed.insert(id.to_owned());
        }
        cx.notify();
    }

    /// Opens a menu below the button that `anchor` tracks.
    fn open_menu(&mut self, kind: MenuFor, anchor: &str, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.anchors.below(anchor, pointer);
        self.menu = Some(OpenMenu { kind, at });
        cx.notify();
    }

    /// A right-click on a row or card: the task's menu at the pointer, and not the pane's.
    fn task_context_menu(&self, id: String, cx: &mut Context<Self>) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            this.menu = Some(OpenMenu { kind: MenuFor::Actions(id.clone()), at: ui::MenuAt::Pointer(event.position) });
            cx.notify();
        })
    }

    /// A text field, or the open filter's search box, has the keyboard.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.filter.read(cx).is_open() || self.search.read(cx).focus_handle(cx).is_focused(window) || self.new_title.read(cx).focus_handle(cx).is_focused(window) || self.new_comment.read(cx).focus_handle(cx).is_focused(window)
    }

    fn query_text(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    fn toggle_filter(&mut self, field: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = Field::from_key(field) else { return };
        let next = query::toggle(&self.query_text(cx), field, value);
        self.search.update(cx, |s, cx| s.set_value(next, window, cx));
        cx.notify();
    }

    /// `tasks.filter`: opens the filter under its button, at `field` when given
    /// (status, type, assignee, blocked, repo, tag), or closes it.
    pub fn open_filter(&mut self, open: bool, field: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if !open {
            self.filter.update(cx, |filter, cx| filter.close(window, cx));
            return Ok(());
        }
        if let Some(field) = field.filter(|f| Field::from_key(f).is_none()) {
            return Err(format!("no filter field {field:?}: status, type, assignee, blocked, repo or tag"));
        }
        let at = self.anchors.below("filter", point(px(0.0), px(0.0)));
        self.filter.update(cx, |filter, cx| filter.open(at, field, window, cx));
        Ok(())
    }

    /// The Filter button: opens the filter below it, or closes it.
    fn toggle_filter_menu(&mut self, pointer: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.anchors.below("filter", pointer);
        self.filter.update(cx, |filter, cx| if filter.is_open() { filter.close(window, cx) } else { filter.open(at, None, window, cx) });
    }

    /// What completes the word at the search field's caret, unless Esc closed it for this text.
    fn completion(&self, cx: &App) -> Option<Completion> {
        let search = self.search.read(cx);
        let text = search.value().to_string();
        if self.completion_closed.as_deref() == Some(text.as_str()) {
            return None;
        }
        query::complete(&text, search.cursor(), |key| self.completes.get(key).cloned().unwrap_or_default())
    }

    /// Arrows, Tab, Enter and Esc for the completions while the search field types.
    fn completion_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.search.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let Some(completion) = self.completion(cx) else { return false };
        let m = keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return false;
        }
        let last = completion.items.len() - 1;
        match keystroke.key.as_str() {
            "down" => self.completion_at = (self.completion_at + 1).min(last),
            "up" => self.completion_at = self.completion_at.saturating_sub(1),
            "tab" | "enter" => self.accept_completion(&completion, self.completion_at.min(last), window, cx),
            "escape" => self.completion_closed = Some(self.query_text(cx)),
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Puts the item in place of the typed word. A value at the end of the
    /// query gets a space after it, so the next token can start.
    fn accept_completion(&mut self, completion: &Completion, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = completion.items.get(at) else { return };
        let text = self.query_text(cx);
        let range = completion.range.clone();
        let mut next = format!("{}{item}{}", &text[..range.start], &text[range.end..]);
        let mut caret = range.start + item.len();
        if !item.ends_with(':') && caret == next.len() {
            next.push(' ');
            caret += 1;
        }
        self.completion_at = 0;
        self.search.update(cx, |s, cx| {
            s.set_value(next, window, cx);
            s.set_selected_range(caret..caret, cx);
        });
        window.focus(&self.search.read(cx).focus_handle(cx), cx);
    }

    /// Colors the query's tokens when its text changed: keys dim, unknown keys underlined.
    fn decorate_query(&mut self, cx: &mut Context<Self>) {
        let text = self.query_text(cx);
        if self.decorated.as_deref() == Some(text.as_str()) {
            return;
        }
        let decorations = query::parts(&text)
            .into_iter()
            .filter_map(|(range, part)| {
                let style = match part {
                    Part::Key => HighlightStyle { color: Some(c("dim")), ..Default::default() },
                    Part::Value => return None,
                    Part::Unknown => HighlightStyle { underline: Some(UnderlineStyle { thickness: px(1.0), color: Some(ui::danger()), wavy: true }), ..Default::default() },
                };
                Some(TextDecoration::new(range, style))
            })
            .collect();
        self.search.update(cx, |s, cx| s.set_decorations(decorations, cx));
        self.decorated = Some(text);
    }

    /// The completions under the search field, while it has the keyboard.
    fn render_completion(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.search.read(cx).focus_handle(cx).is_focused(window) {
            return None;
        }
        let completion = self.completion(cx)?;
        let field = self.anchors.bounds("search")?;
        let at = self.completion_at.min(completion.items.len() - 1);
        let rows = completion.items.iter().enumerate().map(|(n, item)| {
            let accepted = completion.range.clone();
            let items = completion.items.clone();
            ui::select::row(SharedString::from(format!("tasks-complete-{n}")), n == at, true)
                .cursor_pointer()
                .font_family(mono())
                .text_size(z(12.5))
                .child(item.clone())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.accept_completion(&Completion { range: accepted.clone(), items: items.clone() }, n, window, cx);
                    }),
                )
        });
        let list = ui::select::popover_chrome("tasks-completion").min_w(z(220.0)).max_w(field.size.width).p(z(4.0)).children(rows);
        Some(deferred(ui::placed(ui::MenuAt::Below(field)).child(list)).with_priority(40).into_any_element())
    }

    fn render_menu(&self, items: &BTreeMap<String, Value>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        let dismiss = cx.listener(|this, _: &(), _, cx| {
            this.menu = None;
            cx.notify();
        });
        let dismiss = move |window: &mut Window, cx: &mut App| dismiss(&(), window, cx);
        let element = match &open.kind {
            MenuFor::Status(task) | MenuFor::Actions(task) => {
                let current = items.get(task).map(|i| text(i, "status").to_owned()).unwrap_or_default();
                let mut entries: Vec<MenuEntry> = STATUS_LABELS.iter().map(|(s, l)| MenuEntry::item(format!("status:{s}"), *l, None, *s == current)).collect();
                if matches!(open.kind, MenuFor::Actions(_)) {
                    let item = items.get(task);
                    let assigned = item.map(|i| text(i, "session_id").to_owned()).unwrap_or_default();
                    entries.insert(0, MenuEntry::Label("Status".into()));
                    entries.push(MenuEntry::Separator);
                    entries.push(MenuEntry::Label("Assign".into()));
                    for (id, name) in assignable(item.map_or("", |i| text(i, "repo"))) {
                        let on = id == assigned;
                        entries.push(MenuEntry::item(format!("assign:{id}"), name, Some(Icon::Terminal), on));
                    }
                    if !assigned.is_empty() {
                        entries.push(MenuEntry::item("unassign", "Unassign", None, false));
                    }
                    entries.push(MenuEntry::Separator);
                    entries.push(MenuEntry::item("open", "Open", None, false));
                    entries.push(MenuEntry::item("copy-id", "Copy ID", Some(Icon::Copy), false));
                    entries.push(MenuEntry::item("delete", "Delete\u{2026}", None, false));
                }
                let task = task.clone();
                ui::menu(
                    "tasks-task-menu",
                    open.at,
                    entries,
                    cx.listener(move |this, id: &SharedString, window, cx| {
                        this.menu = None;
                        if let Some(status) = id.strip_prefix("status:") {
                            this.set_status(task.clone(), status, window, cx);
                        } else if id == "copy-id" {
                            cx.write_to_clipboard(ClipboardItem::new_string(task.clone()));
                        } else if id == "open" {
                            this.select(task.clone(), cx);
                        } else if let Some(session) = id.strip_prefix("assign:") {
                            this.send("task.update", json!({ "id": task, "assign_session": session }), |_, _, _, _| {}, window, cx);
                        } else if id == "unassign" {
                            this.send("task.update", json!({ "id": task, "unassign": true }), |_, _, _, _| {}, window, cx);
                        } else if id == "delete" {
                            cx.emit(TasksEvent::Run("tasks.delete", json!({ "id": task })));
                        }
                        cx.notify();
                    }),
                    dismiss,
                )
                .into_any_element()
            }
        };
        Some(element)
    }

    /// The X in the search field: clears the whole query. Faded, not gone, when there is nothing to clear.
    fn clear_button(&self, empty: &bool, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = *empty;
        div()
            .id("tasks-search-clear")
            .flex_none()
            .rounded(z(4.0))
            .when(empty, |d| d.opacity(0.35))
            .when(!empty, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))))
            .child(ui::icon(Icon::Close, 12.0, c("dim")))
            .when(!empty, |d| {
                d.on_click(cx.listener(|this, _, window, cx| {
                    this.search.update(cx, |s, cx| s.set_value("", window, cx));
                    window.focus(&this.search.read(cx).focus_handle(cx), cx);
                    cx.notify();
                }))
            })
    }

    fn toolbar(&self, query: &Query, counts: [usize; 4], cx: &mut Context<Self>) -> Div {
        let status = daemon::status();
        let (dot, word) = match status.state {
            "connected" if status.newer => (c("blocked"), format!("daemon {} (newer than the app)", status.version.unwrap_or_default())),
            "connected" => (c("working"), String::new()),
            "starting" => (c("blocked"), "starting the daemon\u{2026}".to_owned()),
            _ => (c("idle"), status.error.unwrap_or_else(|| "the daemon is not running".into())),
        };
        let filters = query.active_filters();
        let query_empty = self.query_text(cx).is_empty();
        let filter_open = self.filter.read(cx).is_open();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .px(z(12.0))
            .h(z(48.0))
            .border_b_1()
            .border_color(c("border"))
            .child(
                ui::segmented()
                    .child(ui::icon_button("tasks-mode-list", Icon::List, self.mode == Mode::List).on_click(cx.listener(|this, _, _, cx| {
                        this.mode = Mode::List;
                        cx.notify();
                    })))
                    .child(ui::icon_button("tasks-mode-board", Icon::Board, self.mode == Mode::Board).on_click(cx.listener(|this, _, _, cx| {
                        this.mode = Mode::Board;
                        cx.notify();
                    }))),
            )
            .child(
                ui::search_field(&self.search)
                    .relative()
                    .flex_1()
                    .max_w(z(640.0))
                    .child(self.anchors.track("search"))
                    .child(self.clear_button(&query_empty, cx)),
            )
            .child(
                ui::control("tasks-filter", filter_open)
                    .relative()
                    .child(self.anchors.track("filter"))
                    .child(ui::icon(Icon::Filter, 13.0, c("muted")))
                    .child("Filter")
                    .when(filters > 0, |d| d.child(div().px(z(5.0)).rounded(z(4.0)).bg(c("accent")).text_color(c("accent_foreground")).text_size(z(11.0)).font_family(mono()).child(filters.to_string())))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.toggle_filter_menu(event.position(), window, cx))),
            )
            .child(div().flex_1())
            .when(!word.is_empty() || dot != c("working"), |d| {
                d.child(div().flex().items_center().gap(z(6.0)).text_size(z(12.0)).text_color(c("dim")).child(div().size(z(7.0)).rounded_full().bg(dot)).child(word))
            })
            .when(self.mode == Mode::List, |d| {
                d.child(ui::segmented().children(Segment::ALL.iter().enumerate().map(|(n, (segment, label))| {
                    let segment = *segment;
                    ui::segment(SharedString::from(format!("tasks-segment-{label}")), *label, Some(counts[n]), self.segment == segment).on_click(cx.listener(move |this, _, _, cx| {
                        this.segment = segment;
                        cx.notify();
                    }))
                })))
            })
    }
}

impl Render for TasksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pending_create) {
            self.create(window, cx);
        }
        if std::mem::take(&mut self.pending_comment) {
            self.comment(window, cx);
        }
        for input in [&self.search, &self.new_title] {
            input.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        }
        self.new_comment.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let base = div()
            .id("tasks-view")
            .track_focus(&self.focus)
            // A click anywhere in the view puts focus here so Esc reaches it;
            // a field the click focused keeps it.
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                if !this.focus.contains_focused(window, cx) {
                    window.focus(&this.focus, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() && this.escape(cx) {
                    cx.stop_propagation();
                } else if opens_filter(&event.keystroke, this.typing(window, cx)) {
                    this.toggle_filter_menu(point(px(0.0), px(0.0)), window, cx);
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full().flex().flex_col().bg(c("surface")).text_color(c("foreground")).font_family(settings::get().ui_font_family.clone());
        if !crate::features::enabled("tasks") {
            return base
                .items_center()
                .justify_center()
                .text_color(c("dim"))
                .text_size(z(13.0))
                .child(crate::features::refusal(Some("tasks".into())).unwrap_or_default())
                .into_any_element();
        }
        let query = query::parse(&self.query_text(cx));
        let (loaded, items) = daemon::with_tasks(|t| (t.loaded, t.items.clone()));
        let selected = self.selected.as_ref().and_then(|id| items.get(id).cloned());
        if self.selected.is_some() && selected.is_none() && loaded {
            self.selected = None;
            self.detail = None;
        }
        if self.last_shown.as_ref().is_some_and(|id| !items.contains_key(id)) && loaded {
            self.last_shown = None;
        }
        let counts = tree::segment_counts(&items, &query);
        let progress = tree::progress(&items);
        let body = match self.mode {
            Mode::List => self.list(&items, &query, loaded, selected.as_ref(), &progress, cx).into_any_element(),
            Mode::Board => self.board(&items, &query, &progress, cx).into_any_element(),
        };
        let fields = filters::fields(&items, &query);
        self.completes = completes(&fields);
        self.decorate_query(cx);
        self.filter.update(cx, |filter, cx| filter.set_fields(fields, cx));
        let menu = self.render_menu(&items, cx);
        let completion = self.render_completion(window, cx);
        base.child(self.toolbar(&query, counts, cx))
            .when_some(self.error.clone(), |d, e| d.child(div().px(z(16.0)).py(z(6.0)).text_size(z(12.5)).text_color(ui::danger()).child(e)))
            .child(div().relative().flex().flex_1().min_h_0().child(body).when_some(selected.filter(|_| self.mode == Mode::Board), |d, item| d.child(self.slide_over(&item, &items, &progress, cx))))
            .children(menu)
            .children(completion)
            .child(self.resize_listener(cx))
            .child(self.filter.clone())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{detail_after, hard_breaks, opens_filter, without_newline_before};
    use gpui::Keystroke;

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
    fn typed_lines_stay_lines_outside_code_fences() {
        assert_eq!(hard_breaks("a\nb\n\nc"), "a  \nb\n\nc");
        assert_eq!(hard_breaks("```\nx\ny\n```\nz"), "```\nx\ny\n```  \nz");
        assert_eq!(hard_breaks("one line"), "one line");
    }
}
