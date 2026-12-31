//! A Drive project's Memories page: the Memories row at the top of the tree opens it in the
//! reader's place, with the memories of the project's scope in a list on the left and the one
//! selected on the right, its body rendered as Markdown. A person has the controls agents have
//! through `ktrl memory`: add one where it applies, edit in place, approve (it records whether a person or an agent did), say
//! whether it is accurate or wrong, read its history and restore it to before a change, move it to another scope or
//! copy it to another machine, retire or restore, and delete after the window's confirm. Every write is a daemon op on the memory's own
//! machine, and a `memory.*` event from any machine reads the list again.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::data::User;
use super::memory_data::{
    FeedbackRow, MemoryDetail, MemoryDraft, MemoryList, MemoryQuery, MemoryRow, Relocation, RevisionRow, ScopeChoice, UseRow, add_params, edit_params, relocations, scope_choices, verdict_weight,
};
use super::memory_form::{FeedbackEvent, FeedbackForm, MemoryForm, MemoryFormEvent, RelocateEvent, RelocateForm, RetireEvent, RetireForm};
use super::memory_query::{self, Query};
use super::{DriveView, Load, ROW, ROW_HEIGHT, TOP_BAR_HEIGHT, retry_button};
use crate::markdown;
use crate::settings::{color as c, z};
use crate::ui::list_nav::{self, Edge, Nav, NavKey, PAGE, nav_key, step};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Button, ButtonKind, Icon, QueryEvent, QueryField, SelectItem, sidebar_icons, tokens};
use serde_json::{Value, json};

const LIST: Spec = Spec { key: "drive.memories.list", side: Side::Left, default: Size::Px(ui::shell::SIDEBAR), min: 180.0, max_share: 0.6 };
const LIST_ROW_GROUP: &str = "drive-memory-row";

pub(super) struct Memories {
    /// The page is shown in the reader's place.
    pub(super) open: bool,
    /// The scope the list was read for, and the list: None until the project's record is known.
    pub(super) list: Option<(MemoryQuery, Load<MemoryList>)>,
    selected: Option<String>,
    detail: Option<Load<MemoryDetail>>,
    pub(super) width: SideWidth,
    scroll: ScrollHandle,
    /// The user who owns the person's own list (`user.show`), read with that list only.
    user: Option<User>,
    /// `daemon::memory_changes()`, `daemon::connects()` and `daemon::daemon_config_changes()` at the last read.
    seen: (u64, u64, u64),
    /// The selected memory's Edit form, or a new memory's, in the detail pane in place of the memory.
    edit: Option<(Entity<MemoryForm>, Subscription)>,
    /// Retire's reason, under the memory's actions.
    retire: Option<(Entity<RetireForm>, Subscription)>,
    /// Move or copy's picker, under the memory's actions.
    relocate: Option<(Entity<RelocateForm>, Subscription)>,
    /// Accurate or Wrong with a note, under the selected memory: a fresh one for each memory selected.
    feedback: Option<(Entity<FeedbackForm>, Subscription)>,
    /// The selected memory's changes while History is open: None while it is closed.
    history: Option<Load<Vec<RevisionRow>>>,
    /// The filter over the list, made when the page first opens (it needs a window).
    search: Option<(Entity<QueryField>, Subscription)>,
    query: Query,
    /// A write of the selected memory is with the daemon: its actions wait.
    writing: bool,
    /// The selected memory's newest uses (`memory.uses`), read from its own machine.
    uses: Option<Load<Vec<UseRow>>>,
    /// A row's Retire was clicked: the retire form opens once this memory has loaded.
    retire_after: Option<String>,
}

impl Memories {
    pub(super) fn new() -> Self {
        Memories {
            open: false,
            list: None,
            selected: None,
            detail: None,
            width: SideWidth::load(LIST),
            scroll: ScrollHandle::new(),
            user: None,
            seen: (0, 0, 0),
            edit: None,
            retire: None,
            relocate: None,
            feedback: None,
            history: None,
            search: None,
            query: Query::default(),
            writing: false,
            uses: None,
            retire_after: None,
        }
    }

    /// No list read yet: the project's record was not known when it opened.
    pub(super) fn list_unread(&self) -> bool {
        self.list.is_none()
    }

    fn rows(&self) -> &[MemoryRow] {
        match &self.list {
            Some((_, Load::Ready(list))) => &list.rows,
            _ => &[],
        }
    }

    /// The rows the filter lets through, in the list's order.
    fn shown_rows(&self) -> impl Iterator<Item = &MemoryRow> {
        self.rows().iter().filter(|r| self.query.matches(r))
    }
}

impl DriveView {
    /// The query for the shown project, once its record has come with the project list.
    fn memory_query(&self) -> Option<MemoryQuery> {
        self.project_record(self.project.as_deref()?).map(MemoryQuery::of)
    }

    /// Reads the shown project's memories again, or for the first time. Nothing to read before the project's record is known.
    pub(super) fn load_memories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(query) = self.memory_query() else {
            self.memories.list = None;
            return;
        };
        self.memories.seen = seen();
        if query.mine {
            self.load(
                window,
                cx,
                |b| b.user(),
                |this, user, _, cx| {
                    this.memories.user = user.ok();
                    cx.notify();
                },
            );
        } else {
            self.memories.user = None;
        }
        match &mut self.memories.list {
            Some((asked, load)) if *asked == query => {
                if !matches!(load, Load::Ready(_)) {
                    *load = Load::Loading;
                }
            }
            // Another project's list drops its selection. A first list keeps it: `drive.open {memory}` can select
            // before the project list has said what scope the project has.
            Some(_) => {
                self.memories.list = Some((query.clone(), Load::Loading));
                self.memories.selected = None;
                self.memories.detail = None;
            }
            None => self.memories.list = Some((query.clone(), Load::Loading)),
        }
        let asked = query.clone();
        self.load(
            window,
            cx,
            move |b| b.memories(&query),
            move |this, result, window, cx| {
                let Some((query, load)) = &mut this.memories.list else { return };
                if *query != asked {
                    return;
                }
                *load = Load::from_result(result.map_err(SharedString::from));
                let ready = matches!(load, Load::Ready(_));
                this.refresh_memory_filter(cx);
                // A memory that left the list (deleted, retired, moved to another scope) is not shown on, unless the
                // person is typing in one of its forms. A list without its machine says nothing about it.
                let selected = this.memories.selected.clone();
                let keeps = this.typing_on_memory(cx) || this.memory_unreachable();
                match selected {
                    Some(id) if ready && !keeps && !this.memories.rows().iter().any(|r| r.id == id) => {
                        this.memories.selected = None;
                        this.memories.detail = None;
                    }
                    Some(id) => this.read_memory(id, window, cx),
                    None => {}
                }
                cx.notify();
            },
        );
    }

    /// A memory event, a reconnect, a failed read or a machine back since the list was read: read the list again.
    pub(super) fn memories_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, load)) = &self.memories.list else {
            if self.project.is_some() && self.memory_query().is_some() {
                self.load_memories(window, cx);
            }
            return;
        };
        let came_back = matches!(load, Load::Ready(list) if list.unreachable.iter().any(|(m, _)| crate::daemon::machine_connected(m)));
        if matches!(load, Load::Failed(_)) || came_back || self.memories.seen != seen() {
            self.load_memories(window, cx);
        }
    }

    /// Shows the page in the reader's place, with `memory` selected when given.
    pub fn open_memories(&mut self, memory: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.start(window, cx);
        self.memories.open = true;
        self.ensure_memory_search(window, cx);
        if self.memories.list.is_none() {
            self.load_memories(window, cx);
        }
        if let Some(id) = memory {
            self.select_memory(crate::daemon::own_id(&id), window, cx);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn memories_open(&self) -> bool {
        self.memories.open
    }

    pub fn selected_memory(&self) -> Option<&str> {
        self.memories.selected.as_deref()
    }

    /// The title of a listed memory, for the delete confirm.
    pub fn memory_title(&self, id: &str) -> Option<String> {
        let own = crate::daemon::own_id(id);
        self.memories.rows().iter().find(|r| crate::daemon::own_id(&r.id) == own).map(|r| r.title.clone())
    }

    /// The ids the list shows, top to bottom: the filter's.
    pub fn listed_memories(&self) -> Vec<String> {
        self.memories.shown_rows().map(|r| r.id.clone()).collect()
    }

    fn ensure_memory_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.memories.search.is_some() {
            return;
        }
        let field = cx.new(|cx| QueryField::new("drive-memories-search", "Filter", &memory_query::GRAMMAR, window, cx).sidebar(memory_query::HINT));
        let subscription = cx.subscribe_in(&field, window, |this, field, event: &QueryEvent, window, cx| match event {
            QueryEvent::Change(text) => this.set_memory_filter(text, cx),
            QueryEvent::MenuClosed => {}
            QueryEvent::Escape => {
                field.update(cx, |f, cx| f.set_text(String::new(), false, window, cx));
                this.set_memory_filter("", cx);
            }
        });
        self.memories.search = Some((field, subscription));
        self.refresh_memory_filter(cx);
    }

    fn set_memory_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        self.memories.query = Query::parse(text);
        self.refresh_memory_filter(cx);
        cx.notify();
    }

    /// The Filter dropdown's values follow the rows read and the text.
    fn refresh_memory_filter(&mut self, cx: &mut Context<Self>) {
        let Some((field, _)) = &self.memories.search else { return };
        let text = field.read(cx).text(cx);
        let fields = memory_query::fields(self.memories.rows(), &text);
        let extra = std::collections::HashMap::from([("is".to_owned(), memory_query::IS.iter().map(|w| (*w).to_owned()).collect())]);
        field.update(cx, |f, cx| f.set_fields(fields, extra, cx));
    }

    #[cfg(test)]
    pub fn filter_memories_for_test(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.memories.search.as_ref().expect("the page made its filter").0.clone();
        field.update(cx, |f, cx| f.set_text(text.to_owned(), false, window, cx));
        // Text set from code sends no Change, as a person's typing does.
        self.set_memory_filter(text, cx);
    }

    fn select_memory(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let adding = self.memories.edit.as_ref().is_some_and(|(form, _)| form.read(cx).is_new());
        if !adding && self.memories.selected.as_deref() == Some(id.as_str()) && matches!(self.memories.detail, Some(Load::Ready(_))) {
            return;
        }
        self.memories.selected = Some(id.clone());
        self.memories.detail = Some(Load::Loading);
        self.close_memory_forms();
        self.memories.history = None;
        self.memories.uses = Some(Load::Loading);
        self.open_feedback(id.clone(), window, cx);
        self.read_memory(id, window, cx);
        cx.notify();
    }

    /// A row's Retire: select the memory, then ask why once it has loaded, as its own Retire does.
    fn retire_from_row(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.memories.selected.as_deref() == Some(id.as_str()) && self.shown_memory().is_some() {
            self.ask_retire_memory(window, cx);
            return;
        }
        self.memories.retire_after = Some(id.clone());
        self.select_memory(id, window, cx);
    }

    /// Reads the selected memory's newest uses. A read again that fails keeps the uses that were shown.
    fn load_memory_uses(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let asked = id.clone();
        self.load(
            window,
            cx,
            move |b| b.memory_uses(&id),
            move |this, result, _, cx| {
                if this.memories.selected.as_deref() != Some(asked.as_str()) {
                    return;
                }
                if result.is_ok() || !matches!(this.memories.uses, Some(Load::Ready(_))) {
                    this.memories.uses = Some(Load::from_result(result.map_err(SharedString::from)));
                }
                cx.notify();
            },
        );
    }

    fn read_memory(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let asked = id.clone();
        self.load_memory_uses(id.clone(), window, cx);
        self.load(
            window,
            cx,
            move |b| b.memory(&id),
            move |this, result, window, cx| {
                if this.memories.selected.as_deref() != Some(asked.as_str()) {
                    return;
                }
                let loaded = result.is_ok();
                // A read again that fails keeps the memory that was shown: the list marks its machine as unreachable.
                if loaded || !matches!(this.memories.detail, Some(Load::Ready(_))) {
                    this.memories.detail = Some(Load::from_result(result.map_err(SharedString::from)));
                }
                if let (Some(memory), Some((form, _))) = (this.shown_memory(), &this.memories.feedback) {
                    let summary = feedback_summary(memory);
                    form.update(cx, |f, cx| f.set_summary(summary, cx));
                }
                if this.memories.retire_after.as_deref() == Some(asked.as_str()) {
                    this.memories.retire_after = None;
                    if loaded {
                        this.ask_retire_memory(window, cx);
                    }
                }
                cx.notify();
            },
        );
    }

    /// Up, Down, Home, End and the Page keys move the selection itself while the page has the keyboard: the
    /// list has a detail pane, so the row that is selected is the row that is open (as in Runs and the Inbox).
    pub(super) fn memories_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let typing = self.memories.search.as_ref().is_some_and(|(f, _)| f.read(cx).typing(window, cx));
        if !self.memories.open
            || typing
            || keystroke.modifiers.modified()
            || self.tree_focus.contains_focused(window, cx)
            || self.memories.edit.is_some()
            || self.memories.retire.is_some()
            || self.memories.relocate.is_some()
        {
            return false;
        }
        let key = match nav_key(&keystroke.key) {
            Some(key @ (NavKey::Up | NavKey::Down | NavKey::Home | NavKey::End | NavKey::PageUp | NavKey::PageDown)) => key,
            _ => return false,
        };
        let ids = self.listed_memories();
        let at = self.memories.selected.as_ref().and_then(|id| ids.iter().position(|i| i == id));
        if let Nav::Move(to) = step(at, key, &list_nav::flat(ids.len()), PAGE, Edge::Clamp) {
            self.select_memory(ids[to].clone(), window, cx);
            self.memories.scroll.scroll_to_item(to);
        }
        true
    }

    /// The Memories row, the tree's first: it opens the page, and shows how many memories the project has. Its icon is not a
    /// bookmark, which read as a pin (Hayden, t-k73ybt64).
    pub(super) fn memories_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = match &self.memories.list {
            Some((_, Load::Ready(list))) => list.rows.len().to_string(),
            _ => String::new(),
        };
        let row = div()
            .id("drive-memories")
            .group(ROW)
            .debug_selector(|| "drive-memories".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(ROW_HEIGHT))
            .pl(z(16.0))
            .pr(z(12.0))
            .text_size(z(tokens::text::BODY))
            .text_color(c("foreground"))
            .cursor_pointer()
            .when(!self.memories.open, |d| d.hover(|s| s.bg(c("row_step"))))
            .child(ui::icon(Icon::Lightbulb, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().flex_1().min_w_0().truncate().child("Memories"))
            // The count keeps its place while the list loads, so the label never moves.
            .child(div().flex_none().min_w(z(sidebar_icons::ROW_BUTTON)).flex().justify_end().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(count))
            .on_click(cx.listener(|this, _, window, cx| this.open_memories(None, window, cx)));
        if self.memories.open { ui::quiet_selection(row) } else { row }.into_any_element()
    }

    pub(super) fn shows_name_hint(&self) -> bool {
        self.memories.user.as_ref().is_some_and(|u| !u.configured)
    }

    /// Under the personal project's Memories row while this machine's daemon.json names no user: its memories are
    /// filed under the OS login name, which two people sharing machines may both have. A click opens the welcome,
    /// whose first step sets the name.
    pub(super) fn name_hint(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.shows_name_hint() {
            return None;
        }
        let user = self.memories.user.as_ref()?;
        let why = format!("Your memories are filed as {}, this computer's login name, until you set a name", user.name);
        Some(
            div()
                .id("drive-personal-name")
                .debug_selector(|| "drive-personal-name".into())
                .flex_none()
                .h(z(ROW_HEIGHT))
                .flex()
                .items_center()
                .pl(z(16.0))
                .pr(z(12.0))
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .cursor_pointer()
                .hover(|s| s.text_color(c("foreground")))
                .child(div().min_w_0().truncate().child("Set your name to own these memories"))
                .tooltip(move |_, cx| cx.new(|_| ui::Tip(why.clone().into())).into())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(super::DriveEvent::Run { name: "app.welcome", args: serde_json::json!({}) })))
                .into_any_element(),
        )
    }

    /// The page's top bar, in the reader's: the tree toggle when the view has one, "Memories", the scope and New memory.
    pub(super) fn memories_top_bar(&self, toggle: Option<Stateful<Div>>, cx: &mut Context<Self>) -> Div {
        let scope = self.memories.list.as_ref().map(|(q, _)| q.label()).unwrap_or_default();
        let mono = crate::settings::get().font_family.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(TOP_BAR_HEIGHT))
            .pl(z(10.0))
            .pr(z(20.0))
            .border_b_1()
            .border_color(c("border"))
            .children(toggle)
            .child(div().flex_none().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child("Memories"))
            .child(div().min_w_0().truncate().font_family(mono).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(scope))
            .child(div().flex_1())
            .child(
                Button::new("drive-memory-new", "New memory", ButtonKind::Secondary)
                    .compact()
                    .disabled(self.memory_places().is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.new_memory(window, cx))),
            )
    }

    /// The page: the list on the left, resizable from its edge, and the selected memory on the right.
    pub(super) fn render_memories(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty_text = match &self.memories.list {
            Some((query, _)) if query.mine => "None of your memories yet. Agents keep one about you with `ktrl memory add --scope user`.".to_owned(),
            Some((query, _)) => format!("No memories in {} yet.", query.scope),
            None => "No memories yet.".to_owned(),
        };
        let note = match &self.memories.list {
            None if let Some(id) = self.missing_project() => Some(ui::empty_hint(super::missing_project_text(id)).into_any_element()),
            None => Some(ui::empty_hint(ui::load::LOADING).into_any_element()),
            Some((_, load @ Load::Failed(e))) if self.shown_failure(load).is_some() => {
                Some(ui::failed_note("drive-memories-failed", e.clone(), ui::Place::List, Some(retry_button("drive-memories-retry", cx))))
            }
            Some((_, Load::Failed(_))) => Some(ui::empty_hint(ui::load::LOADING).into_any_element()),
            Some((_, Load::Ready(list))) if !list.rows.is_empty() && self.memories.shown_rows().next().is_none() => Some(ui::empty_hint("No memory matches the filter.").into_any_element()),
            Some((_, load)) => ui::load_note("drive-memories-note", load, |list| list.rows.is_empty(), &empty_text, ui::Place::List),
        };
        let rows: Vec<AnyElement> = self.memories.shown_rows().map(|row| self.memory_row(row, cx)).collect();
        let search = self.memories.search.as_ref().map(|(field, _)| {
            div()
                .debug_selector(|| "drive-memories-search-row".into())
                .flex()
                .flex_none()
                .items_center()
                .h(z(ui::shell::BAR))
                .pl(z(16.0))
                .pr(z(8.0))
                .border_b_1()
                .border_color(c("border"))
                .child(div().flex_1().min_w_0().child(field.clone()))
        });
        let strip_lines = match &self.memories.list {
            Some((_, Load::Ready(list))) => list.unreachable.iter().map(|(m, e)| ui::connection_strip::line(m, e)).collect(),
            _ => Vec::new(),
        };
        let list =
            div().id("drive-memories-list").debug_selector(|| "drive-memories-list".into()).flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.memories.scroll).children(rows).children(note);
        let left = self
            .memories
            .width
            .panel("drive-memories-edge", |v: &mut Self| &mut v.memories.width, cx)
            .flex()
            .flex_col()
            .children(search)
            .child(list)
            .children(ui::connection_strip::strip("drive-memories-machine-errors", strip_lines));
        let adding = self.memories.edit.as_ref().filter(|(form, _)| form.read(cx).is_new()).map(|(form, _)| form.clone().into_any_element());
        let right = match &self.memories.detail {
            _ if adding.is_some() => adding.unwrap_or_else(|| div().into_any_element()),
            None => ui::empty_state("No memory selected", Some("Pick one in the list to read it here.".into())).into_any_element(),
            Some(Load::Loading) => ui::empty_state(ui::load::LOADING, None).into_any_element(),
            Some(Load::Failed(e)) => ui::failed_note("drive-memory-failed", e.clone(), ui::Place::Pane, None),
            Some(Load::Ready(_)) if self.memories.edit.is_some() => self.memories.edit.as_ref().map(|(form, _)| form.clone().into_any_element()).unwrap_or_else(|| div().into_any_element()),
            Some(Load::Ready(memory)) => self.memory_detail(memory, cx),
        };
        div()
            .debug_selector(|| "drive-memories-page".into())
            .flex()
            .size_full()
            .child(left)
            .child(div().debug_selector(|| "drive-memory-detail".into()).flex_1().min_w_0().h_full().child(right))
            .into_any_element()
    }

    fn memory_row(&self, row: &MemoryRow, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.memories.selected.as_deref() == Some(row.id.as_str());
        let selector = format!("drive-memory-{}", row.id);
        let status = (row.status != "active" && !row.status.is_empty()).then(|| row.status.clone()).unwrap_or_default();
        let meta = [status, row.cites_stale.then(|| "stale".to_owned()).unwrap_or_default(), row.scope.clone(), row.author.clone(), score(row.score)]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        let offline = row.stale.then(|| format!("{} is offline: this is the memory as it was last seen", row.machine));
        let retired = row.status == "retired";
        let id = row.id.clone();
        // Candidates for retiring (`is:unused`) each carry Retire, which asks why as the memory's own Retire does.
        let retire = (self.memories.query.wants_unused() && row.status == "active" && !row.stale).then(|| {
            let id = row.id.clone();
            Button::new(SharedString::from(format!("drive-memory-retire-row-{}", row.id)), "Retire", ButtonKind::Secondary).compact().disabled(self.memories.writing).on_click(cx.listener(
                move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.retire_from_row(id.clone(), window, cx);
                },
            ))
        });
        ui::list_row(SharedString::from(selector.clone()), LIST_ROW_GROUP, tokens::size::LIST_ROW_TALL, selected)
            .debug_selector(move || selector.clone())
            .when(retired && offline.is_none(), |d| d.opacity(tokens::fade::INACTIVE))
            .when_some(offline, |d, why| d.opacity(tokens::fade::INACTIVE).tooltip(move |_, cx| cx.new(|_| ui::Tip(why.clone().into())).into()))
            .on_click(cx.listener(move |this, _, window, cx| this.select_memory(id.clone(), window, cx)))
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
                            .items_center()
                            .gap(z(6.0))
                            .min_w_0()
                            .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::MEDIUM).child(row.title.clone()))
                            .when(row.approved, |d| d.child(verified_mark(SharedString::from(format!("drive-memory-verified-{}", row.id))))),
                    )
                    .child(div().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(meta)),
            )
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(ui::time::ago(&row.updated_at)))
            .children(retire)
            .into_any_element()
    }
}

fn score(score: i64) -> String {
    format!("score {score}")
}

fn seen() -> (u64, u64, u64) {
    (crate::daemon::memory_changes(), crate::daemon::connects(), crate::daemon::daemon_config_changes())
}

/// Someone approved the memory: a check and "Approved" in the success tone, beside its title everywhere it is listed.
fn verified_mark(id: SharedString) -> Stateful<Div> {
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .flex_none()
        .child(ui::chip("Approved", Some(Icon::Check), ui::Tone::Success))
        .tooltip(|_, cx| cx.new(|_| ui::Tip("A person approved it: recall ranks it above unapproved memories".into())).into())
}

/// What a write does, in the words of its failure toast ("Couldn't approve the memory").
fn verb(method: &str) -> &'static str {
    match method {
        "memory.add" => "add",
        "memory.edit" => "save",
        "memory.approve" => "change the approval of",
        "memory.retire" => "retire",
        "memory.restore" | "memory.restore_revision" => "restore",
        "memory.delete" => "delete",
        _ => "change",
    }
}

impl DriveView {
    fn close_memory_forms(&mut self) {
        self.memories.edit = None;
        self.memories.retire = None;
        self.memories.relocate = None;
    }

    fn typing_on_memory(&self, cx: &App) -> bool {
        let memories = &self.memories;
        memories.edit.is_some() || memories.retire.is_some() || memories.relocate.is_some() || memories.feedback.as_ref().is_some_and(|(form, _)| form.read(cx).has_note(cx))
    }

    /// A form that closes no longer keeps a memory that left the list.
    fn leave_gone_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gone = self.memories.selected.as_ref().is_some_and(|id| !self.memories.rows().iter().any(|r| r.id == *id));
        if gone && !self.memory_unreachable() {
            self.load_memories(window, cx);
        }
    }

    /// Whether the machine of the shown memory did not answer the last list.
    fn memory_unreachable(&self) -> bool {
        let (Some(memory), Some((_, Load::Ready(list)))) = (self.shown_memory(), &self.memories.list) else { return false };
        list.unreachable.iter().any(|(machine, _)| *machine == memory.machine)
    }

    fn shown_memory(&self) -> Option<&MemoryDetail> {
        match &self.memories.detail {
            Some(Load::Ready(memory)) => Some(memory),
            _ => None,
        }
    }

    /// Runs a memory write on the daemon, then reads the list and the memory again: the event that follows would too,
    /// but a write answers sooner. `done` hears the result first, so a form can keep what was typed when it fails.
    fn write_memory(
        &mut self,
        method: &'static str,
        params: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<Value, String>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.memories.writing = true;
        cx.notify();
        self.load(
            window,
            cx,
            move |b| b.memory_write(method, params),
            move |this, result, window, cx| {
                this.memories.writing = false;
                let result = result.map_err(|e| e.message);
                done(this, result, window, cx);
                this.load_memories(window, cx);
                // Every write is a revision, so an open history reads again.
                if this.memories.history.is_some() {
                    this.load_memory_history(window, cx);
                }
                cx.notify();
            },
        );
    }

    /// Where a new memory can go: one place per Drive project.
    fn memory_places(&self) -> Vec<ScopeChoice> {
        match &self.projects {
            Load::Ready(p) => scope_choices(&p.projects),
            _ => Vec::new(),
        }
    }

    /// Opens a new memory's form in the detail pane, in the shown project's scope.
    pub(super) fn new_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let places = self.memory_places();
        let here = self.project.as_deref().and_then(|p| self.project_record(p)).map(ScopeChoice::of);
        let Some(chosen) = here.or_else(|| places.first().cloned()) else { return };
        self.memories.retire = None;
        let form = cx.new(|cx| MemoryForm::create(places, chosen, window, cx));
        let subscription = cx.subscribe_in(&form, window, move |this, form, event: &MemoryFormEvent, window, cx| match event {
            MemoryFormEvent::Cancel => {
                this.memories.edit = None;
                this.leave_gone_memory(window, cx);
                cx.notify();
            }
            MemoryFormEvent::Save(draft) => this.add_memory(form.clone(), draft, window, cx),
        });
        self.memories.edit = Some((form, subscription));
        cx.notify();
    }

    /// Adds the memory, then shows it: selected when it lands in this page's list, which a memory in another
    /// project's scope does not.
    fn add_memory(&mut self, form: Entity<MemoryForm>, draft: &MemoryDraft, window: &mut Window, cx: &mut Context<Self>) {
        let params = match add_params(draft) {
            Ok(params) => params,
            Err(e) => return form.update(cx, |f, cx| f.failed(e, cx)),
        };
        form.update(cx, |f, cx| f.saving(cx));
        self.write_memory("memory.add", params, window, cx, move |this, result, window, cx| match result {
            Ok(memory) => {
                this.memories.edit = None;
                if let Some(id) = memory["id"].as_str().filter(|id| !id.is_empty()) {
                    this.select_memory(crate::daemon::own_id(id), window, cx);
                }
            }
            Err(e) => form.update(cx, |f, cx| f.failed(e, cx)),
        });
    }

    fn open_feedback(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| FeedbackForm::new(window, cx));
        let subscription = cx.subscribe_in(&form, window, move |this, form, FeedbackEvent::Send { verdict, note }, window, cx| {
            let mut params = json!({ "id": id, "verdict": verdict });
            if let Some(note) = note {
                params["note"] = json!(note);
            }
            let (form, id) = (form.clone(), id.clone());
            this.write_memory("memory.feedback", params, window, cx, move |this, result, window, cx| match result {
                Ok(_) => {
                    form.update(cx, |f, cx| f.sent(window, cx));
                    this.read_memory(id, window, cx);
                }
                Err(e) => form.update(cx, |f, cx| f.failed(e, cx)),
            });
        });
        self.memories.feedback = Some((form, subscription));
    }

    /// `drive.memory_verdict`: picks Accurate or Wrong on the shown memory as a click does, puts `note` in the note,
    /// and with `send` sends the verdict as Send does.
    pub fn memory_verdict(&mut self, verdict: &str, note: Option<&str>, send: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let Some(verdict) = FeedbackForm::verdict(verdict) else { return Err(format!("verdict is accurate or wrong, not {verdict:?}")) };
        let id = self.shown_memory().map(|m| m.id.clone()).ok_or("no memory is shown: open one with drive.open {memory}")?;
        let (form, _) = self.memories.feedback.as_ref().ok_or("the shown memory takes no feedback yet")?;
        form.update(cx, |f, cx| {
            f.pick(verdict, window, cx);
            if let Some(note) = note {
                f.set_note(note, window, cx);
            }
            if send {
                f.send(cx);
            }
        });
        Ok(json!({ "id": id, "verdict": verdict, "sent": send }))
    }

    fn toggle_memory_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.memories.history.take().is_none() {
            self.memories.history = Some(Load::Loading);
            self.load_memory_history(window, cx);
        }
        cx.notify();
    }

    /// Reads the selected memory's changes. A read again that fails keeps the list that was shown.
    fn load_memory_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.memories.selected.clone() else { return };
        let asked = id.clone();
        self.load(
            window,
            cx,
            move |b| b.memory_revisions(&id),
            move |this, result, _, cx| {
                if this.memories.selected.as_deref() != Some(asked.as_str()) || this.memories.history.is_none() {
                    return;
                }
                if result.is_ok() || !matches!(this.memories.history, Some(Load::Ready(_))) {
                    this.memories.history = Some(Load::from_result(result.map_err(SharedString::from)));
                }
                cx.notify();
            },
        );
    }

    /// Undoes `rev` and every change after it, as one new change: so a restore can itself be undone, and needs no confirm.
    fn restore_revision(&mut self, rev: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown_memory().map(|m| m.id.clone()) else { return };
        self.write_memory("memory.edit", json!({ "id": id, "revert_to": rev }), window, cx, move |this, result, window, cx| {
            this.memory_write_failed("memory.restore_revision", &result, cx);
            this.read_memory(id, window, cx);
        });
    }

    /// The toast a failed write raises when no form is there to hold its error.
    fn memory_write_failed(&self, method: &str, result: &Result<Value, String>, cx: &mut Context<Self>) {
        if let Err(e) = result {
            self.notice(&format!("Couldn't {} the memory", verb(method)), e, true, cx);
        }
    }

    pub(super) fn edit_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(memory) = self.shown_memory().cloned() else { return };
        self.memories.retire = None;
        let form = cx.new(|cx| MemoryForm::new(&memory, window, cx));
        let subscription = cx.subscribe_in(&form, window, move |this, form, event: &MemoryFormEvent, window, cx| match event {
            MemoryFormEvent::Cancel => {
                this.memories.edit = None;
                this.leave_gone_memory(window, cx);
                cx.notify();
            }
            MemoryFormEvent::Save(draft) => this.save_memory(form.clone(), &memory, draft, window, cx),
        });
        self.memories.edit = Some((form, subscription));
        cx.notify();
    }

    fn save_memory(&mut self, form: Entity<MemoryForm>, was: &MemoryDetail, draft: &MemoryDraft, window: &mut Window, cx: &mut Context<Self>) {
        let params = match edit_params(was, draft) {
            Ok(Some(params)) => params,
            Ok(None) => {
                self.memories.edit = None;
                return cx.notify();
            }
            Err(e) => return form.update(cx, |f, cx| f.failed(e, cx)),
        };
        form.update(cx, |f, cx| f.saving(cx));
        let id = was.id.clone();
        self.write_memory("memory.edit", params, window, cx, move |this, result, window, cx| match result {
            Ok(_) => {
                this.memories.edit = None;
                this.read_memory(id, window, cx);
            }
            Err(e) => form.update(cx, |f, cx| f.failed(e, cx)),
        });
    }

    pub(super) fn set_memory_approval(&mut self, approve: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown_memory().map(|m| m.id.clone()) else { return };
        let mut params = json!({ "id": id });
        if !approve {
            params["remove"] = json!(true);
        }
        self.write_memory("memory.approve", params, window, cx, move |this, result, window, cx| {
            this.memory_write_failed("memory.approve", &result, cx);
            this.read_memory(id, window, cx);
        });
    }

    pub(super) fn ask_retire_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown_memory().map(|m| m.id.clone()) else { return };
        self.memories.relocate = None;
        let form = cx.new(|cx| RetireForm::new(window, cx));
        let subscription = cx.subscribe_in(&form, window, move |this, form, event: &RetireEvent, window, cx| match event {
            RetireEvent::Cancel => {
                this.memories.retire = None;
                this.leave_gone_memory(window, cx);
                cx.notify();
            }
            RetireEvent::Retire(reason) => {
                let form = form.clone();
                let id = id.clone();
                this.write_memory("memory.retire", json!({ "id": id, "reason": reason }), window, cx, move |this, result, window, cx| match result {
                    Ok(_) => {
                        this.memories.retire = None;
                        this.read_memory(id, window, cx);
                    }
                    Err(e) => form.update(cx, |f, cx| f.failed(e, cx)),
                });
            }
        });
        self.memories.retire = Some((form, subscription));
        cx.notify();
    }

    /// Where the shown memory can go from here.
    fn memory_relocations(&self) -> Vec<Relocation> {
        self.shown_memory().map(|m| relocations(m, &self.memory_places())).unwrap_or_default()
    }

    pub(super) fn ask_relocate_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(memory) = self.shown_memory().cloned() else { return };
        let options = self.memory_relocations();
        if options.is_empty() {
            return;
        }
        self.memories.retire = None;
        let items = options
            .iter()
            .map(|option| match option {
                Relocation::Move(place) => SelectItem::new(option.key(), place.label.clone()).detail(place.scope.clone()).group("Move to"),
                Relocation::Copy(machine) => SelectItem::new(option.key(), machine.clone()).detail("A copy in the same scope, linked to this one").group("Copy to another machine"),
            })
            .collect();
        let form = cx.new(|cx| RelocateForm::new(items, window, cx));
        let subscription = cx.subscribe_in(&form, window, move |this, form, event: &RelocateEvent, window, cx| match event {
            RelocateEvent::Cancel => {
                this.memories.relocate = None;
                this.leave_gone_memory(window, cx);
                cx.notify();
            }
            RelocateEvent::Go(key) => {
                let Some(option) = options.iter().find(|o| o.key() == *key).cloned() else { return };
                let (method, params) = option.params(&memory);
                let form = form.clone();
                let id = memory.id.clone();
                this.write_memory(method, params, window, cx, move |this, result, window, cx| match result {
                    Ok(answer) => {
                        this.memories.relocate = None;
                        match &option {
                            Relocation::Move(place) => {
                                this.notice("Moved the memory", &format!("It now applies to {} ({})", place.label, place.scope), false, cx);
                                this.read_memory(id, window, cx);
                            }
                            Relocation::Copy(machine) => {
                                this.notice("Copied the memory", &format!("The copy on {machine} links back to this one"), false, cx);
                                if let Some(copy) = answer["id"].as_str().filter(|c| !c.is_empty()) {
                                    this.select_memory(crate::daemon::own_id(copy), window, cx);
                                }
                            }
                        }
                    }
                    Err(e) => form.update(cx, |f, cx| f.failed(e, cx)),
                });
            }
        });
        self.memories.relocate = Some((form, subscription));
        cx.notify();
    }

    pub(super) fn restore_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown_memory().map(|m| m.id.clone()) else { return };
        self.write_memory("memory.restore", json!({ "id": id }), window, cx, move |this, result, window, cx| {
            this.memory_write_failed("memory.restore", &result, cx);
            this.read_memory(id, window, cx);
        });
    }

    /// `drive.memory_delete` after the window's confirm, or an agent's call: removes the memory for good. Answers the
    /// command with the id, or the daemon's refusal.
    pub fn delete_memory(&mut self, id: String, done: super::Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let asked = id.clone();
        self.write_memory("memory.delete", json!({ "id": id }), window, cx, move |this, result, _, cx| {
            if toast {
                this.memory_write_failed("memory.delete", &result, cx);
            }
            if result.is_ok() && this.memories.selected.as_deref().is_some_and(|s| crate::daemon::own_id(s) == crate::daemon::own_id(&asked)) {
                this.memories.selected = None;
                this.memories.detail = None;
                this.close_memory_forms();
            }
            done(result.map(|_| json!({ "id": asked })));
        });
    }

    /// The memory's actions, icons in one toolbar beside its title, each named by its tooltip: Edit, the one filled
    /// button, then Approve or Remove approval, Move or copy, Retire or Restore, and Delete set apart in red. They stay in
    /// place and fade while a write is with the daemon.
    fn memory_actions(&self, memory: &MemoryDetail, cx: &mut Context<Self>) -> Div {
        let busy = self.memories.writing;
        let approve = if memory.approved() {
            Button::icon("drive-memory-unapprove", Icon::Ban, "Remove approval", ButtonKind::Secondary)
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.set_memory_approval(false, window, cx)))
        } else {
            Button::icon("drive-memory-approve", Icon::Check, "Approve: recall ranks it above unapproved memories", ButtonKind::Secondary)
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.set_memory_approval(true, window, cx)))
        };
        let retire = if memory.status == "retired" {
            Button::icon("drive-memory-restore", Icon::Retry, "Restore", ButtonKind::Secondary).disabled(busy).on_click(cx.listener(|this, _, window, cx| this.restore_memory(window, cx)))
        } else {
            Button::icon("drive-memory-retire-open", Icon::Archive, "Retire", ButtonKind::Secondary)
                .disabled(busy || self.memories.retire.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.ask_retire_memory(window, cx)))
        };
        let can_relocate = !self.memory_relocations().is_empty();
        let relocate = Button::icon(
            "drive-memory-relocate-open",
            Icon::Copy,
            if can_relocate { "Move or copy" } else { "Move or copy: no other scope on its machine and no other machine to copy it to" },
            ButtonKind::Secondary,
        )
        .disabled(busy || !can_relocate || self.memories.relocate.is_some())
        .on_click(cx.listener(|this, _, window, cx| this.ask_relocate_memory(window, cx)));
        let id = memory.id.clone();
        let delete = Button::icon("drive-memory-delete", Icon::Trash, "Delete", ButtonKind::Secondary).danger_ink().disabled(busy).on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(super::DriveEvent::Run { name: "drive.memory_delete", args: json!({ "id": id }) });
        }));
        div()
            .debug_selector(|| "drive-memory-actions".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(6.0))
            .child(Button::icon("drive-memory-edit", Icon::Pencil, "Edit", ButtonKind::Primary).disabled(busy).on_click(cx.listener(|this, _, window, cx| this.edit_memory(window, cx))))
            .child(approve)
            .child(relocate)
            .child(retire)
            .child(div().w(px(1.0)).h(z(16.0)).mx(z(2.0)).bg(c("border")))
            .child(delete)
    }

    /// The selected memory: its title with the toolbar, a line of facts, where it applies, its body, then Feedback, Uses
    /// and History under one kind of header.
    fn memory_detail(&self, memory: &MemoryDetail, cx: &mut Context<Self>) -> AnyElement {
        let mono = crate::settings::get().font_family.clone();
        let quiet = |text: String| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(text);
        let fact = |glyph: Option<Icon>, text: String| div().flex().items_center().gap(z(5.0)).children(glyph.map(|g| ui::icon(g, 12.0, c("dim")))).child(text);
        let author = [Some(memory.author.clone()).filter(|a| !a.is_empty()), memory.approval_text()].into_iter().flatten().collect::<Vec<_>>().join(", ");
        let facts = div()
            .debug_selector(|| "drive-memory-facts".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(z(16.0))
            .gap_y(z(4.0))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(fact(Some(Icon::Folder), memory.scope.clone()).font_family(mono.clone()))
            .when(!memory.kind.is_empty(), |d| d.child(fact(None, memory.kind.clone())))
            .when(!author.is_empty(), |d| d.child(fact(Some(Icon::User), author)))
            .child(fact(Some(Icon::Clock), ui::time::ago(&memory.updated_at)))
            .child(fact(Some(Icon::Monitor), memory.machine.clone()));
        let retired = (memory.status != "active").then(|| ui::chip(memory.status.clone(), None, ui::Tone::Neutral));
        let reason = memory.retired_reason.clone().map(|r| quiet(format!("Retired: {r}")));
        let stale_mark = memory.stale.then(|| ui::chip("Stale", Some(Icon::Alert), ui::Tone::Neutral));
        let stale_note = memory.stale.then(|| {
            div()
                .debug_selector(|| "drive-memory-stale".into())
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("foreground"))
                .child("A quote it cites is gone from its repository's main folder on its machine. Check it, then Edit its cites, or Retire it.")
        });
        let verified = memory.approved().then(|| verified_mark("drive-memory-verified".into()));
        let head = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_x(z(16.0))
            .gap_y(z(8.0))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_wrap()
                    .items_center()
                    .gap(z(8.0))
                    .min_w(z(220.0))
                    .child(div().min_w_0().text_size(z(tokens::text::HEADING)).font_weight(FontWeight::SEMIBOLD).child(memory.title.clone()))
                    .children(verified)
                    .children(stale_mark)
                    .children(retired),
            )
            .child(self.memory_actions(memory, cx));
        div()
            .id("drive-memory-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(8.0))
                    .px(z(32.0))
                    .py(z(24.0))
                    .child(head)
                    .child(facts)
                    .children(reason)
                    .children(stale_note)
                    .children(self.memories.retire.as_ref().map(|(form, _)| div().pt(z(6.0)).child(form.clone())))
                    .children(self.memories.relocate.as_ref().map(|(form, _)| div().pt(z(6.0)).child(form.clone())))
                    .children(applies_to(memory, mono.into()))
                    // An empty body draws nothing.
                    .when(!memory.body.trim().is_empty(), |d| {
                        d.child(
                            div().pt(z(8.0)).child(
                                markdown::Body::new(SharedString::from(format!("drive-memory-body-{}", memory.id)), memory.body.clone())
                                    .from_machine(Some(memory.machine.clone()))
                                    .long_form(markdown::reader::settings_for(markdown::reader::Surface::Memories)),
                            ),
                        )
                    })
                    .child(self.memory_feedback(memory))
                    .child(self.memory_uses(memory, cx))
                    .child(self.memory_history(memory, cx)),
            )
            .into_any_element()
    }

    /// Under the body: Accurate and Wrong in the section's header with the score, a note once one is picked, and every
    /// verdict so far, newest first.
    fn memory_feedback(&self, memory: &MemoryDetail) -> Div {
        section("drive-memory-feedback")
            .mt(z(8.0))
            .children(self.memories.feedback.as_ref().map(|(form, _)| form.clone()))
            .children(memory.feedback.iter().rev().enumerate().map(|(i, f)| feedback_row(i, f)))
    }
}

/// The score and how many verdicts gave it, as the Feedback header says them.
fn feedback_summary(memory: &MemoryDetail) -> String {
    let count = match memory.feedback.len() {
        0 => "no verdicts yet".to_owned(),
        1 => "1 verdict".to_owned(),
        n => format!("{n} verdicts"),
    };
    format!("{} \u{b7} {count}", score(memory.score))
}

/// Tags, paths and cites in one labelled well under the header, a row for each that the memory has.
fn applies_to(memory: &MemoryDetail, mono: SharedString) -> Option<Div> {
    let row = |label: &'static str, values: Div| {
        div()
            .flex()
            .items_start()
            .gap(z(12.0))
            .child(div().flex_none().w(z(56.0)).h(z(20.0)).flex().items_center().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(label))
            .child(values.flex_1().min_w_0())
    };
    let chips = |values: &[String], glyph: Option<Icon>, mono: Option<SharedString>| {
        div()
            .flex()
            .flex_wrap()
            .gap(z(6.0))
            .children(values.iter().map(|v| ui::chip(v.clone(), glyph, ui::Tone::Neutral).when_some(mono.clone(), |d, font| d.font_family(font).rounded(z(tokens::radius::CONTROL_SM)))))
    };
    let rows: Vec<Div> = [
        (!memory.tags.is_empty()).then(|| row("Tags", chips(&memory.tags, Some(Icon::Tag), None))),
        (!memory.paths.is_empty()).then(|| row("Paths", chips(&memory.paths, None, Some(mono.clone())))),
        (!memory.cites.is_empty()).then(|| {
            row(
                "Cites",
                div()
                    .flex()
                    .flex_col()
                    .gap(z(2.0))
                    .font_family(mono.clone())
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("muted"))
                    .children(memory.cites.iter().map(|cite| div().truncate().child(cite.clone()))),
            )
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!rows.is_empty())
        .then(|| div().debug_selector(|| "drive-memory-applies".into()).mt(z(6.0)).flex().flex_col().gap(z(8.0)).px(z(12.0)).py(z(10.0)).rounded(z(tokens::radius::LG)).bg(c("chrome")).children(rows))
}

/// A section under the body: a rule, then its header and rows.
fn section(selector: &'static str) -> Div {
    div().debug_selector(move || selector.into()).flex().flex_col().mt(z(6.0)).pt(z(6.0)).border_t_1().border_color(c("border"))
}

/// A section's header row: its name, then what the caller adds (a count, controls at the right).
pub(super) fn section_head(name: &'static str) -> Div {
    div().flex().items_center().gap(z(8.0)).h(z(tokens::size::DETAIL_ROW)).child(ui::section_label(name).flex_none())
}

impl DriveView {
    /// Under the feedback: how often a recall, search or show returned the memory, and the newest of those calls, each
    /// with the session that made it as a link that opens it. They are read from the memory's own machine; when that
    /// machine cannot be reached, the strip says so and the count stays.
    fn memory_uses(&self, memory: &MemoryDetail, cx: &mut Context<Self>) -> Div {
        let count = match (memory.recalled_count, &memory.last_recalled_at) {
            (0, _) | (_, None) => "no recall, search or show returned it yet".to_owned(),
            (1, Some(at)) => format!("returned once \u{b7} {}", ui::time::ago(at)),
            (n, Some(at)) => format!("returned {n} times \u{b7} last {}", ui::time::ago(at)),
        };
        let body = match &self.memories.uses {
            None | Some(Load::Loading) => Some(ui::empty_hint(ui::load::LOADING).into_any_element()),
            Some(Load::Ready(rows)) => Some(div().flex().flex_col().children(rows.iter().enumerate().map(|(i, row)| use_row(i, row, cx))).into_any_element()),
            Some(Load::Failed(e)) if memory.machine != crate::daemon::LOCAL_MACHINE => ui::connection_strip::strip("drive-memory-uses-strip", vec![ui::connection_strip::line(&memory.machine, e)]),
            Some(Load::Failed(e)) => Some(ui::failed_note("drive-memory-uses-failed", e.clone(), ui::Place::List, None)),
        };
        section("drive-memory-uses")
            .child(
                section_head("Uses").child(div().debug_selector(|| "drive-memory-use-count".into()).flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(count)),
            )
            .children(body)
    }

    /// Under the uses: how many changes the memory has had, and while open each one, newest first, with a
    /// Restore that undoes it and everything after it.
    fn memory_history(&self, memory: &MemoryDetail, cx: &mut Context<Self>) -> Div {
        let count = match memory.revisions {
            0 => "no changes since it was added".to_owned(),
            1 => "1 change".to_owned(),
            n => format!("{n} changes"),
        };
        let open = self.memories.history.is_some();
        let toggle = Button::new("drive-memory-history-toggle", if open { "Hide" } else { "Show" }, ButtonKind::Secondary)
            .compact()
            .with_icon(if open { Icon::ChevronDown } else { Icon::ChevronRight })
            .disabled(memory.revisions == 0)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_memory_history(window, cx)));
        let body = match &self.memories.history {
            None => None,
            Some(Load::Ready(rows)) => Some(div().flex().flex_col().gap(z(10.0)).pt(z(4.0)).children(rows.iter().map(|row| self.revision_row(row, cx))).into_any_element()),
            Some(Load::Failed(e)) => Some(ui::failed_note("drive-memory-history-failed", e.clone(), ui::Place::List, None)),
            Some(Load::Loading) => Some(ui::empty_hint(ui::load::LOADING).into_any_element()),
        };
        section("drive-memory-history")
            .child(section_head("History").child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(count)).child(toggle))
            .children(body)
    }

    fn revision_row(&self, row: &RevisionRow, cx: &mut Context<Self>) -> Div {
        let what = if row.changed.is_empty() { "changed it".to_owned() } else { format!("changed {}", row.changed.join(", ")) };
        let who = [Some(what), (!row.by.is_empty()).then(|| row.by.clone()), Some(ui::time::ago(&row.at))].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
        let rev = row.rev;
        let selector = format!("drive-memory-revision-{rev}");
        div()
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .gap(z(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(z(2.0))
                    .child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(format!("Change {rev}")))
                    .child(div().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(who))
                    .children(row.old_title.clone().map(|t| div().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("Title was: {t}")))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("drive-memory-revert-{rev}-tip")))
                    .child(
                        Button::new(SharedString::from(format!("drive-memory-revert-{rev}")), "Restore before this", ButtonKind::Secondary)
                            .compact()
                            .disabled(self.memories.writing)
                            .on_click(cx.listener(move |this, _, window, cx| this.restore_revision(rev, window, cx))),
                    )
                    .tooltip(|_, cx| cx.new(|_| ui::Tip("Undo this change and every later one, as a new change you can undo too".into())).into()),
            )
    }
}

/// One use as a table row with fixed columns: the op, the session that made it as a link that opens it (mono), its
/// repository or workspace, what came of it, and when at the right.
fn use_row(i: usize, row: &UseRow, cx: &mut Context<DriveView>) -> Div {
    let mono = crate::settings::get().font_family.clone();
    let session = div().flex_none().w(z(USE_SESSION_COLUMN)).min_w_0().truncate().font_family(mono).text_color(c("foreground")).child(row.session.clone());
    let session = match row.space() {
        Some(space) => session
            .id(SharedString::from(format!("drive-memory-use-session-{i}")))
            .debug_selector(move || format!("drive-memory-use-session-{i}"))
            .cursor_pointer()
            .hover(|s| s.underline())
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(super::DriveEvent::Run { name: "nav.go", args: json!({ "session": space }) })))
            .into_any_element(),
        None => session.into_any_element(),
    };
    div()
        .debug_selector(move || format!("drive-memory-use-{i}"))
        .flex()
        .items_center()
        .gap(z(10.0))
        .h(z(tokens::size::DETAIL_ROW))
        .border_t_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::DETAIL))
        .child(div().flex_none().w(z(USE_OP_COLUMN)).child(ui::chip(row.op.clone(), None, ui::Tone::Neutral)))
        .child(session)
        .child(div().flex_1().min_w_0().truncate().text_color(c("dim")).child(row.place.clone()))
        .children(row.acted.iter().map(|verdict| ui::chip(verdict.clone(), None, if verdict == "used" { ui::Tone::Success } else { ui::Tone::Neutral })))
        .child(div().flex_none().text_color(c("dim")).child(ui::time::ago(&row.at)))
}

/// The Uses table's fixed columns, wide enough for the longest op chip and a session id.
const USE_OP_COLUMN: f32 = 56.0;
const USE_SESSION_COLUMN: f32 = 96.0;

/// One verdict: what it said and did to the score, who gave it and when, then its note.
fn feedback_row(i: usize, f: &FeedbackRow) -> Div {
    let weight = match verdict_weight(&f.verdict) {
        0 => String::new(),
        w if w > 0 => format!("+{w}"),
        w => format!("\u{2212}{}", -w),
    };
    let who = [f.by.clone(), ui::time::ago(&f.at)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    div()
        .debug_selector(move || format!("drive-memory-feedback-{i}"))
        .flex()
        .flex_col()
        .gap(z(2.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .child(ui::chip(f.verdict.clone(), None, ui::Tone::Neutral))
                .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(weight))
                .child(div().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(who)),
        )
        .when(!f.note.is_empty(), |d| d.child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(f.note.clone())))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};

    use super::super::data::{Document, Entry, FileBytes, FileError, Moved, Project, ProjectKind, Projects, ReadError, WriteError};
    use super::super::memory_data::{MemoryDetail, MemoryList, MemoryQuery};
    use super::super::{Backend, DriveEvent, DriveView};

    /// One repository memory whose approval and status follow the writes, and every write made.
    #[derive(Default)]
    struct Store {
        writes: Mutex<Vec<(String, Value)>>,
        approved: Mutex<bool>,
        retired: Mutex<Option<String>>,
        title: Mutex<String>,
        refuse: Mutex<Option<String>>,
        /// Memories added in the page's scope, listed after `mem-a`.
        added: Mutex<Vec<String>>,
        /// `mem-a`'s verdicts, oldest first.
        feedback: Mutex<Vec<Value>>,
        /// A quote `mem-a` cites is gone, until an edit gives it new cites.
        stale: Mutex<bool>,
        /// `mem-a`'s scope once a move changed it.
        moved_to: Mutex<Option<String>>,
        /// `mem-a`'s changes, oldest first, as `memory.revisions` answers them: edits of the title only.
        revisions: Mutex<Vec<Value>>,
        /// `mem-a` lives on box, and box cannot be reached for its uses.
        uses_unreachable: Mutex<bool>,
        /// `mem-a`'s text when it is not the usual one.
        body: Mutex<Option<String>>,
        /// The ids `memory.uses` was asked for.
        uses_asked: Mutex<Vec<String>>,
        /// The memory's machine does not answer: the list has its error and none of its rows, and a memory does not load.
        offline: Mutex<bool>,
        /// The memory was deleted elsewhere.
        deleted: Mutex<bool>,
    }

    impl Backend for Store {
        fn projects(&self) -> Result<Projects, String> {
            let project = |machine: &str, kind, name: &str| Project { id: format!("{machine}/drive/{name}"), machine: machine.into(), kind, name: name.into(), documents: 0, root: None };
            Ok(Projects {
                projects: vec![project("local", ProjectKind::Repo, "acme/app"), project("local", ProjectKind::Personal, "personal"), project("box", ProjectKind::Repo, "acme/app")],
                unreachable: vec![],
            })
        }
        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            Ok(vec![])
        }
        fn read(&self, _: &str, path: &str) -> Result<Document, ReadError> {
            Err(ReadError::Other(format!("no {path}")))
        }
        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            Err(FileError::NotFound(path.into()))
        }
        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!()
        }
        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!()
        }
        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!()
        }
        fn memories(&self, query: &MemoryQuery) -> Result<MemoryList, String> {
            if *self.offline.lock().unwrap() {
                return Ok(MemoryList::from_json(&json!({ "memories": [], "machines": [{ "name": "local", "state": "offline", "error": "connection refused" }] })));
            }
            if *self.deleted.lock().unwrap() {
                return Ok(MemoryList::from_json(&json!({ "memories": [], "machines": [{ "name": "local", "state": "connected" }] })));
            }
            let status = if self.retired.lock().unwrap().is_some() { "retired" } else { "active" };
            // Last returned long ago: `is:unused` finds it.
            let row = json!({ "id": "mem-a", "machine": "local", "scope": query.scope, "title": *self.title.lock().unwrap(), "kind": "lesson", "status": status, "author_kind": "agent", "user": "sam", "score": 1, "approved": *self.approved.lock().unwrap(), "updated_at": "2026-12-05T12:00:00Z", "stale": *self.stale.lock().unwrap(), "last_recalled_at": "2026-01-01T00:00:00Z" });
            let moved = self.moved_to.lock().unwrap().clone();
            let mut rows = if moved.is_some_and(|scope| scope != query.scope) { vec![] } else { vec![row] };
            let fresh = crate::ui::time::stamp(crate::ui::time::now() * 1000);
            rows.extend(self.added.lock().unwrap().iter().map(|id| json!({ "id": id, "machine": "local", "scope": query.scope, "title": "Added", "kind": "lesson", "status": "active", "author_kind": "human", "user": "sam", "score": 0, "updated_at": "2026-12-07T12:00:00Z", "last_recalled_at": fresh })));
            Ok(MemoryList::from_json(&json!({ "memories": rows, "machines": [{ "name": "local", "state": "connected" }] })))
        }
        fn memory(&self, id: &str) -> Result<MemoryDetail, String> {
            if *self.offline.lock().unwrap() || *self.deleted.lock().unwrap() {
                return Err("connection refused".into());
            }
            let scope = self.moved_to.lock().unwrap().clone().unwrap_or_else(|| "repo/acme/app".into());
            let mut memory = json!({ "id": id, "machine": "local", "scope": scope, "title": *self.title.lock().unwrap(), "body": "Run cargo through `just`.", "kind": "lesson", "status": "active", "tags": ["build"], "paths": [], "author": { "kind": "agent", "agent": "claude", "user": "sam" }, "score": 1, "updated_at": "2026-12-05T12:00:00Z" });
            let feedback = self.feedback.lock().unwrap().clone();
            memory["score"] = json!(feedback.iter().map(|f| super::verdict_weight(f["verdict"].as_str().unwrap_or_default())).sum::<i64>());
            if *self.approved.lock().unwrap() {
                memory["approved"] = json!({ "at": "2026-12-06T12:00:00Z", "by": "sam" });
            }
            if let Some(reason) = &*self.retired.lock().unwrap() {
                memory["status"] = json!("retired");
                memory["retired"] = json!({ "at": "2026-12-06T12:00:00Z", "reason": reason });
            }
            let revisions = self.revisions.lock().unwrap().len();
            let stale = *self.stale.lock().unwrap();
            if stale {
                memory["cites"] = json!([{ "path": "justfile", "quote": "cargo:" }]);
            }
            if let Some(body) = &*self.body.lock().unwrap() {
                memory["body"] = json!(body);
            }
            if *self.uses_unreachable.lock().unwrap() || id.starts_with("box/") {
                memory["machine"] = json!("box");
            }
            Ok(MemoryDetail::from_json(&json!({ "memory": memory, "feedback": feedback, "revisions": revisions, "stale": stale, "recalled_count": 2, "last_recalled_at": "2026-12-07T12:00:00Z" }))
                .unwrap())
        }
        fn memory_revisions(&self, _: &str) -> Result<Vec<super::RevisionRow>, String> {
            Ok(super::RevisionRow::list_from_json(&json!({ "revisions": *self.revisions.lock().unwrap() })))
        }
        fn memory_uses(&self, id: &str) -> Result<Vec<super::UseRow>, String> {
            self.uses_asked.lock().unwrap().push(id.to_owned());
            if *self.uses_unreachable.lock().unwrap() {
                return Err("connection refused".into());
            }
            Ok(super::UseRow::list_from_json(&json!({ "uses": [
                { "id": "box/mu-2", "op": "recall", "session": "box/s-1a2b", "repo": "acme/app", "created_at": "2026-12-07T12:00:00Z", "acted": ["used"] },
                { "id": "local/mu-1", "op": "show", "session": "local/s-9", "workspace": "home", "created_at": "2026-12-06T12:00:00Z" },
                { "id": "local/mu-0", "op": "search", "created_at": "2026-12-05T12:00:00Z" },
            ] })))
        }
        fn memory_write(&self, method: &str, params: Value) -> Result<Value, WriteError> {
            self.writes.lock().unwrap().push((method.to_owned(), params.clone()));
            if let Some(message) = self.refuse.lock().unwrap().clone() {
                return Err(WriteError { kind: ktrlr_proto::ErrorKind::Invalid, message });
            }
            match method {
                "memory.approve" => *self.approved.lock().unwrap() = params.get("remove").is_none(),
                "memory.retire" => *self.retired.lock().unwrap() = params["reason"].as_str().map(str::to_owned),
                "memory.restore" => *self.retired.lock().unwrap() = None,
                "memory.feedback" => self
                    .feedback
                    .lock()
                    .unwrap()
                    .push(json!({ "verdict": params["verdict"], "note": params.get("note").cloned().unwrap_or(json!("")), "by_kind": "human", "by": "sam", "created_at": "2026-12-07T12:00:00Z" })),
                "memory.add" => {
                    if params["scope"] == "repo/acme/app" {
                        self.added.lock().unwrap().push("mem-new".into());
                    }
                    return Ok(json!({ "id": "local/mem-new", "scope": params["scope"] }));
                }
                "memory.copy" => {
                    self.added.lock().unwrap().push("box/mem-copy".into());
                    return Ok(json!({ "id": "box/mem-copy" }));
                }
                "memory.edit" if params.get("cites").is_some() => *self.stale.lock().unwrap() = false,
                "memory.edit" if params.get("scope").is_some() => *self.moved_to.lock().unwrap() = params["scope"].as_str().map(str::to_owned),
                "memory.edit" => {
                    let mut revisions = self.revisions.lock().unwrap();
                    let mut title = self.title.lock().unwrap();
                    let next = match params["revert_to"].as_u64() {
                        Some(rev) => revisions.iter().find(|r| r["rev"] == rev).and_then(|r| r["before"]["title"].as_str()).map(str::to_owned),
                        None => params["title"].as_str().map(str::to_owned),
                    };
                    if let Some(next) = next {
                        let rev = revisions.len() + 1;
                        revisions.push(json!({ "rev": rev, "by": "sam", "before": { "title": *title }, "created_at": "2026-12-07T12:00:00Z" }));
                        *title = next;
                    }
                }
                _ => {}
            }
            Ok(json!({}))
        }
    }

    type Events = Rc<RefCell<Vec<DriveEvent>>>;

    fn page(cx: &mut TestAppContext) -> (Arc<Store>, Entity<DriveView>, Events, &mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let store = Arc::new(Store { title: Mutex::new("Build through just".into()), ..Store::default() });
        let backend: Arc<dyn Backend> = store.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.open(Some("local/drive/acme/app".into()), None, window, cx);
            view
        });
        let events: Events = Rc::default();
        let log = events.clone();
        cx.update(|_, cx| cx.subscribe(&view, move |_, event: &DriveEvent, _| log.borrow_mut().push(event.clone())).detach());
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.open_memories(Some("local/mem-a".into()), window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (store, view, events, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn writes(store: &Store) -> Vec<(String, Value)> {
        store.writes.lock().unwrap().clone()
    }

    fn runs(events: &Events) -> Vec<(String, Value)> {
        events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                DriveEvent::Run { name, args } => Some((name.to_string(), args.clone())),
                _ => None,
            })
            .collect()
    }

    #[gpui::test]
    fn a_link_in_a_memory_belongs_to_the_memorys_machine(cx: &mut TestAppContext) {
        use crate::links::click_tests::{Opened, PREVIEW, PREVIEW_HERE, click_body};
        let (store, view, _, cx) = page(cx);
        *store.body.lock().unwrap() = Some(PREVIEW.to_owned());
        for (id, shown, opened) in [("box/mem-b", "box/mem-b", Opened::On("box".into(), 3000)), ("local/mem-c", "mem-c", Opened::Here(PREVIEW_HERE.into()))] {
            view.update_in(cx, |v, window, cx| v.open_memories(Some(id.into()), window, cx));
            assert_eq!(click_body(cx, &format!("drive-memory-body-{shown}")), opened, "{id}");
        }
    }

    #[gpui::test]
    fn uses_show_the_count_and_each_call_and_a_session_opens_from_its_link(cx: &mut TestAppContext) {
        let (store, view, events, cx) = page(cx);
        assert_eq!(*store.uses_asked.lock().unwrap(), ["mem-a"], "the uses are asked by the memory's own id, which names its machine");
        let rows = view.read_with(cx, |v, _| match &v.memories.uses {
            Some(super::Load::Ready(rows)) => rows.iter().map(|r| (r.op.clone(), r.session.clone(), r.place.clone(), r.acted.clone())).collect::<Vec<_>>(),
            other => panic!("the uses read: {other:?}"),
        });
        assert_eq!(
            rows,
            [
                ("recall".to_owned(), "box/s-1a2b".to_owned(), "acme/app".to_owned(), vec!["used".to_owned()]),
                ("show".to_owned(), "local/s-9".to_owned(), "home".to_owned(), vec![]),
                ("search".to_owned(), String::new(), String::new(), vec![]),
            ]
        );
        for drawn in ["drive-memory-uses", "drive-memory-use-count", "drive-memory-use-0", "drive-memory-use-2"] {
            assert!(cx.debug_bounds(drawn).is_some(), "{drawn}");
        }
        assert!(cx.debug_bounds("drive-memory-use-session-2").is_none(), "a call with no session has no link");
        click(cx, "drive-memory-use-session-0");
        click(cx, "drive-memory-use-session-1");
        assert_eq!(
            runs(&events),
            [("nav.go".to_owned(), json!({ "session": "box/s-1a2b" })), ("nav.go".to_owned(), json!({ "session": "s-9" }))],
            "this machine's session is named bare, as its space is"
        );
    }

    #[gpui::test]
    fn uses_of_a_machine_that_cannot_be_reached_show_in_the_strip(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        *store.uses_unreachable.lock().unwrap() = true;
        view.update_in(cx, |v, window, cx| v.read_memory("mem-a".into(), window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("drive-memory-use-0").is_some(), "a read again that fails keeps the uses that were shown");
        view.update_in(cx, |v, _, _| v.memories.uses = Some(super::Load::Loading));
        view.update_in(cx, |v, window, cx| v.read_memory("mem-a".into(), window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("drive-memory-uses-strip").is_some(), "Couldn't connect to box, in the strip");
        assert!(cx.debug_bounds("drive-memory-use-count").is_some(), "the count from the memory stays");
    }

    #[gpui::test]
    fn unused_memories_carry_retire_and_it_asks_why(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        assert!(cx.debug_bounds("drive-memory-retire-row-mem-a").is_none(), "Retire shows on the rows only for is:unused");
        view.update_in(cx, |v, _, cx| v.set_memory_filter("is:unused", cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.listed_memories()), ["mem-a"], "no recall in 60 days");
        click(cx, "drive-memory-retire-row-mem-a");
        assert!(view.read_with(cx, |v, _| v.memories.retire.is_some()), "it asks why, as the memory's own Retire does");
        assert!(writes(&store).is_empty(), "nothing retires before the reason");
    }

    #[gpui::test]
    fn edit_opens_the_form_in_place_and_saves_only_what_changed(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        click(cx, "drive-memory-edit");
        assert!(cx.debug_bounds("drive-memory-form").is_some(), "the form takes the memory's place");
        let form = view.read_with(cx, |v, _| v.memories.edit.as_ref().unwrap().0.clone());
        form.update_in(cx, |f, window, cx| f.set_for_test("Build only through just", "Run **cargo** through `just`.", window, cx));
        click(cx, "drive-memory-form-save");
        assert_eq!(writes(&store), [("memory.edit".to_owned(), json!({ "id": "mem-a", "title": "Build only through just", "body": "Run **cargo** through `just`." }))]);
        assert!(cx.debug_bounds("drive-memory-form").is_none(), "a save closes the form");
        view.read_with(cx, |v, _| assert_eq!(v.memory_title("local/mem-a").as_deref(), Some("Build only through just"), "the list is read again"));
    }

    #[gpui::test]
    fn a_refused_save_keeps_the_form_and_says_why(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        click(cx, "drive-memory-edit");
        let form = view.read_with(cx, |v, _| v.memories.edit.as_ref().unwrap().0.clone());
        *store.refuse.lock().unwrap() = Some("the body looks like it holds a secret".into());
        form.update_in(cx, |f, window, cx| f.set_for_test("Build through just", "token ghp_x", window, cx));
        click(cx, "drive-memory-form-save");
        assert_eq!(form.read_with(cx, |f, _| f.error().map(str::to_owned)).as_deref(), Some("the body looks like it holds a secret"));
        assert!(cx.debug_bounds("drive-memory-form").is_some(), "what was typed stays");

        form.update_in(cx, |f, window, cx| f.set_for_test("  ", "", window, cx));
        click(cx, "drive-memory-form-save");
        assert_eq!(form.read_with(cx, |f, _| f.error().map(str::to_owned)).as_deref(), Some("A memory needs a title"), "an empty title never reaches the daemon");
        assert_eq!(writes(&store).len(), 1);

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.memories.edit.is_none(), "Esc cancels"));
    }

    #[gpui::test]
    fn approve_marks_the_memory_verified_and_remove_takes_it_back(cx: &mut TestAppContext) {
        let (store, _, _, cx) = page(cx);
        assert!(cx.debug_bounds("drive-memory-verified").is_none());
        click(cx, "drive-memory-approve");
        assert_eq!(writes(&store), [("memory.approve".to_owned(), json!({ "id": "mem-a" }))]);
        assert!(cx.debug_bounds("drive-memory-verified").is_some(), "the detail shows the mark");
        assert!(cx.debug_bounds("drive-memory-verified-mem-a").is_some(), "and so does its row");
        click(cx, "drive-memory-unapprove");
        assert_eq!(writes(&store)[1], ("memory.approve".to_owned(), json!({ "id": "mem-a", "remove": true })));
        assert!(cx.debug_bounds("drive-memory-verified-mem-a").is_none());
        assert!(cx.debug_bounds("drive-memory-approve").is_some(), "Approve is back in its place");
    }

    #[gpui::test]
    fn retire_asks_why_and_restore_brings_it_back(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        click(cx, "drive-memory-retire-open");
        let form = view.read_with(cx, |v, _| v.memories.retire.as_ref().unwrap().0.clone());
        form.update(cx, |f, cx| f.submit_for_test(cx));
        cx.run_until_parked();
        assert!(writes(&store).is_empty(), "no reason, no retire");
        form.update_in(cx, |f, window, cx| f.set_reason_for_test("just went away", window, cx));
        click(cx, "drive-memory-retire-confirm");
        assert_eq!(writes(&store), [("memory.retire".to_owned(), json!({ "id": "mem-a", "reason": "just went away" }))]);
        view.read_with(cx, |v, _| {
            assert!(v.memories.retire.is_none());
            assert_eq!(v.listed_memories(), ["mem-a"], "a retired memory stays listed, so it can come back");
        });
        click(cx, "drive-memory-restore");
        assert_eq!(writes(&store)[1], ("memory.restore".to_owned(), json!({ "id": "mem-a" })));
        assert!(cx.debug_bounds("drive-memory-retire-open").is_some());
    }

    #[gpui::test]
    fn delete_asks_the_window_and_a_confirmed_delete_clears_the_memory(cx: &mut TestAppContext) {
        let (store, view, events, cx) = page(cx);
        click(cx, "drive-memory-delete");
        assert!(writes(&store).is_empty(), "the window confirms first");
        assert!(matches!(events.borrow().last(), Some(DriveEvent::Run { name: "drive.memory_delete", args }) if args["id"] == "mem-a"), "{:?}", events.borrow());
        let answer: Rc<RefCell<Option<Result<Value, String>>>> = Rc::default();
        let got = answer.clone();
        view.update_in(cx, |v, window, cx| v.delete_memory("local/mem-a".into(), Box::new(move |r| *got.borrow_mut() = Some(r)), true, window, cx));
        cx.run_until_parked();
        assert_eq!(writes(&store), [("memory.delete".to_owned(), json!({ "id": "local/mem-a" }))]);
        assert_eq!(*answer.borrow(), Some(Ok(json!({ "id": "local/mem-a" }))));
        view.read_with(cx, |v, _| assert_eq!(v.selected_memory(), None, "the deleted memory is no longer shown"));
    }

    fn new_form(cx: &mut VisualTestContext, view: &Entity<DriveView>) -> Entity<super::MemoryForm> {
        click(cx, "drive-memory-new");
        assert!(cx.debug_bounds("drive-memory-form").is_some(), "the form takes the detail pane");
        view.read_with(cx, |v, cx| {
            let form = v.memories.edit.as_ref().expect("a form is open").0.clone();
            assert!(form.read(cx).is_new());
            form
        })
    }

    #[gpui::test]
    fn new_memory_adds_in_the_pages_scope_and_selects_it(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        let form = new_form(cx, &view);
        form.update_in(cx, |f, window, cx| f.set_for_test("Run the gate after a push", "Use `just test`.", window, cx));
        click(cx, "drive-memory-form-save");
        assert_eq!(
            writes(&store),
            [("memory.add".to_owned(), json!({ "title": "Run the gate after a push", "kind": "lesson", "scope": "repo/acme/app", "machine": "local", "body": "Use `just test`." }))]
        );
        view.read_with(cx, |v, _| {
            assert!(v.memories.edit.is_none(), "an add closes the form");
            assert_eq!(v.selected_memory(), Some("mem-new"), "and shows the new memory");
            assert_eq!(v.listed_memories(), ["mem-a", "mem-new"]);
        });
    }

    #[gpui::test]
    fn new_memory_can_go_to_your_own_scope_as_private(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        let form = new_form(cx, &view);
        form.update_in(cx, |f, window, cx| {
            f.set_for_test("Prefers hyphens", "", window, cx);
            f.pick_place_for_test("repo/acme/app", "local", true, cx);
        });
        assert_eq!(form.read_with(cx, |f, cx| f.draft(cx).private), false, "a repository's memory is never private");
        form.update(cx, |f, cx| f.pick_place_for_test("user", "local", true, cx));
        click(cx, "drive-memory-form-save");
        assert_eq!(writes(&store), [("memory.add".to_owned(), json!({ "title": "Prefers hyphens", "kind": "lesson", "scope": "user", "machine": "local", "visibility": "private" }))]);
        view.read_with(cx, |v, _| assert_eq!(v.listed_memories(), ["mem-a"], "a memory in another scope is not this page's"));
    }

    #[gpui::test]
    fn a_refused_add_keeps_the_form_and_cancel_brings_the_memory_back(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        let form = new_form(cx, &view);
        click(cx, "drive-memory-form-save");
        assert_eq!(form.read_with(cx, |f, _| f.error().map(str::to_owned)).as_deref(), Some("A memory needs a title"));
        assert!(writes(&store).is_empty());
        *store.refuse.lock().unwrap() = Some("the body looks like it holds a secret".into());
        form.update_in(cx, |f, window, cx| f.set_for_test("Token", "ghp_x", window, cx));
        click(cx, "drive-memory-form-save");
        assert_eq!(form.read_with(cx, |f, _| f.error().map(str::to_owned)).as_deref(), Some("the body looks like it holds a secret"));
        click(cx, "drive-memory-form-cancel");
        assert!(cx.debug_bounds("drive-memory-actions").is_some(), "the selected memory is back");
        view.read_with(cx, |v, _| assert_eq!(v.selected_memory(), Some("mem-a")));
    }

    fn feedback_form(cx: &mut VisualTestContext, view: &Entity<DriveView>) -> Entity<super::FeedbackForm> {
        view.read_with(cx, |v, _| v.memories.feedback.as_ref().expect("the selected memory takes feedback").0.clone())
    }

    fn score_shown(cx: &mut VisualTestContext, view: &Entity<DriveView>) -> i64 {
        view.read_with(cx, |v, _| v.shown_memory().expect("a memory is shown").score)
    }

    #[gpui::test]
    fn a_pick_opens_the_note_and_send_gives_the_verdict_with_it(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        assert!(cx.debug_bounds("drive-memory-score").is_some(), "the score shows in the Feedback header");
        assert!(cx.debug_bounds("drive-memory-feedback-send").is_none(), "no note at rest");
        assert!(cx.debug_bounds("drive-memory-feedback-0").is_none(), "no verdicts yet");
        click(cx, "drive-memory-accurate");
        assert!(writes(&store).is_empty(), "a pick sends nothing yet");
        let form = feedback_form(cx, &view);
        assert_eq!(form.read_with(cx, |f, _| f.picked_for_test()), Some("accurate"));
        assert!(cx.update(|window, cx| form.read(cx).note_focused_for_test(window, cx)), "the note takes the keyboard");
        click(cx, "drive-memory-feedback-send");
        assert_eq!(writes(&store), [("memory.feedback".to_owned(), json!({ "id": "mem-a", "verdict": "accurate" }))], "a note is optional");
        assert_eq!(score_shown(cx, &view), 1);
        assert!(cx.debug_bounds("drive-memory-feedback-send").is_none(), "a sent verdict closes the note");

        click(cx, "drive-memory-accurate");
        click(cx, "drive-memory-wrong");
        assert_eq!(form.read_with(cx, |f, _| f.picked_for_test()), Some("wrong"), "the other pick switches");
        form.update_in(cx, |f, window, cx| f.set_note("  the recipe was renamed  ", window, cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(writes(&store)[1], ("memory.feedback".to_owned(), json!({ "id": "mem-a", "verdict": "wrong", "note": "the recipe was renamed" })), "Enter sends");
        assert_eq!(score_shown(cx, &view), -1);
        assert_eq!(form.read_with(cx, |f, cx| f.note_for_test(cx)), "", "a sent note clears");
        assert!(cx.debug_bounds("drive-memory-feedback-1").is_some(), "both verdicts are listed");
        view.read_with(cx, |v, _| assert_eq!(v.shown_memory().unwrap().feedback.last().map(|f| f.note.as_str()), Some("the recipe was renamed")));
    }

    #[gpui::test]
    fn esc_closes_the_note_without_a_verdict(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        click(cx, "drive-memory-wrong");
        let form = feedback_form(cx, &view);
        form.update_in(cx, |f, window, cx| f.set_note("not sure", window, cx));
        cx.simulate_keystrokes("escape");
        assert!(writes(&store).is_empty());
        assert_eq!(form.read_with(cx, |f, _| f.picked_for_test()), None);
        assert_eq!(form.read_with(cx, |f, cx| f.note_for_test(cx)), "", "the note goes with the pick");
        assert!(cx.debug_bounds("drive-memory-feedback-send").is_none());
        assert_eq!(score_shown(cx, &view), 0);
    }

    #[gpui::test]
    fn a_refused_verdict_keeps_the_note_and_says_why(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        click(cx, "drive-memory-wrong");
        let form = feedback_form(cx, &view);
        form.update_in(cx, |f, window, cx| f.set_note("password = hunter2hunter2", window, cx));
        *store.refuse.lock().unwrap() = Some("the note looks like it holds a secret".into());
        click(cx, "drive-memory-feedback-send");
        assert!(cx.debug_bounds("drive-memory-feedback-send").is_some(), "the note stays open");
        assert_eq!(form.read_with(cx, |f, cx| f.note_for_test(cx)), "password = hunter2hunter2", "what was typed stays");
        assert_eq!(form.read_with(cx, |f, _| f.picked_for_test()), Some("wrong"));
        assert_eq!(score_shown(cx, &view), 0);
    }

    #[gpui::test]
    fn the_toolbar_is_icons_named_by_tooltips_and_tab_reaches_them(cx: &mut TestAppContext) {
        let (store, _, _, cx) = page(cx);
        let edit = cx.debug_bounds("drive-memory-edit").expect("Edit shows");
        assert_eq!(edit.size.width, edit.size.height, "an icon button is square");
        for id in ["drive-memory-approve", "drive-memory-relocate-open", "drive-memory-retire-open", "drive-memory-delete"] {
            let b = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} shows"));
            assert_eq!((b.size.width, b.origin.y), (edit.size.width, edit.origin.y), "{id} sits in Edit's row at Edit's size");
        }
        cx.simulate_mouse_move(edit.center(), None, Modifiers::default());
        cx.executor().advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tip: Edit").is_some(), "hovering Edit names it");
        let mut stops = 0;
        while cx.debug_bounds("drive-memory-form").is_none() && stops < 8 {
            cx.update(|window, cx| window.focus_next(cx));
            cx.run_until_parked();
            stops += 1;
            crate::ui::switch::tests::press(cx, "enter");
        }
        assert!(cx.debug_bounds("drive-memory-form").is_some(), "Tab reaches Edit and Enter opens the form");
        assert!(writes(&store).is_empty());
    }

    #[gpui::test]
    fn history_lists_the_changes_and_restore_undoes_one_and_every_later_one(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        assert!(view.read_with(cx, |v, _| v.memories.history.is_none()));
        for title in ["Second", "Third"] {
            click(cx, "drive-memory-edit");
            let form = view.read_with(cx, |v, _| v.memories.edit.as_ref().unwrap().0.clone());
            form.update_in(cx, |f, window, cx| f.set_for_test(title, "Run cargo through `just`.", window, cx));
            click(cx, "drive-memory-form-save");
        }
        click(cx, "drive-memory-history-toggle");
        assert!(cx.debug_bounds("drive-memory-revision-2").is_some() && cx.debug_bounds("drive-memory-revision-1").is_some(), "both changes are listed");
        view.read_with(cx, |v, _| {
            let Some(super::Load::Ready(rows)) = &v.memories.history else { panic!("the history is read") };
            assert_eq!(rows.iter().map(|r| (r.rev, r.old_title.as_deref())).collect::<Vec<_>>(), [(2, Some("Second")), (1, Some("Build through just"))], "newest first");
        });

        click(cx, "drive-memory-revert-1");
        assert_eq!(writes(&store).last().cloned(), Some(("memory.edit".to_owned(), json!({ "id": "mem-a", "revert_to": 1 }))));
        view.read_with(cx, |v, _| assert_eq!(v.memory_title("local/mem-a").as_deref(), Some("Build through just"), "the title is back"));
        assert!(cx.debug_bounds("drive-memory-revision-3").is_some(), "the restore is a change too, and the open history shows it");

        click(cx, "drive-memory-history-toggle");
        assert!(cx.debug_bounds("drive-memory-revision-3").is_none(), "Hide closes it");
    }

    fn relocate_form(cx: &mut VisualTestContext, view: &Entity<DriveView>) -> Entity<super::RelocateForm> {
        click(cx, "drive-memory-relocate-open");
        view.read_with(cx, |v, _| v.memories.relocate.as_ref().expect("the picker opens under the actions").0.clone())
    }

    fn notices(events: &Events) -> Vec<String> {
        events.borrow().iter().filter_map(|e| if let DriveEvent::Notice { title, .. } = e { Some(title.clone()) } else { None }).collect()
    }

    #[gpui::test]
    fn move_changes_the_scope_on_its_machine_and_the_memory_leaves_the_list(cx: &mut TestAppContext) {
        let (store, view, events, cx) = page(cx);
        let form = relocate_form(cx, &view);
        assert_eq!(form.read_with(cx, |f, cx| f.values_for_test(cx)), ["move\tlocal\tuser", "copy\tbox"], "the moves on its machine, then the other machines");
        form.update(cx, |f, cx| f.pick_for_test("move\tlocal\tuser", cx));
        click(cx, "drive-memory-relocate-go");
        assert_eq!(writes(&store), [("memory.edit".to_owned(), json!({ "id": "mem-a", "scope": "user" }))]);
        assert_eq!(notices(&events), ["Moved the memory"]);
        view.read_with(cx, |v, _| {
            assert!(v.memories.relocate.is_none());
            assert!(v.listed_memories().is_empty(), "it now belongs to another page");
            assert_eq!(v.selected_memory(), None);
        });
    }

    #[gpui::test]
    fn copy_makes_one_on_another_machine_and_shows_it(cx: &mut TestAppContext) {
        let (store, view, events, cx) = page(cx);
        let form = relocate_form(cx, &view);
        form.update(cx, |f, cx| f.pick_for_test("copy\tbox", cx));
        click(cx, "drive-memory-relocate-go");
        assert_eq!(writes(&store), [("memory.copy".to_owned(), json!({ "id": "mem-a", "to": "box" }))]);
        assert_eq!(notices(&events), ["Copied the memory"]);
        view.read_with(cx, |v, _| {
            assert_eq!(v.listed_memories(), ["mem-a", "box/mem-copy"], "a repository's memories list from every machine");
            assert_eq!(v.selected_memory(), Some("box/mem-copy"));
        });
    }

    #[gpui::test]
    fn a_refused_move_keeps_the_picker_and_esc_closes_it(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        let form = relocate_form(cx, &view);
        *store.refuse.lock().unwrap() = Some("a memory with globs keeps a repo/ scope".into());
        click(cx, "drive-memory-relocate-go");
        assert!(cx.debug_bounds("drive-memory-relocate").is_some());
        click(cx, "drive-memory-relocate-cancel");
        view.read_with(cx, |v, _| assert!(v.memories.relocate.is_none()));
        let _ = form;
    }

    #[gpui::test]
    fn the_filter_narrows_the_list_and_says_when_nothing_matches(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        store.added.lock().unwrap().push("mem-b".into());
        view.update_in(cx, |v, window, cx| v.load_memories(window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("drive-memories-search-row").is_some(), "the filter sits over the list");
        view.update_in(cx, |v, window, cx| v.filter_memories_for_test("author:person", window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.listed_memories(), ["mem-b"], "the added one is a person's"));
        view.update_in(cx, |v, window, cx| v.filter_memories_for_test("-author:person build", window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.listed_memories(), ["mem-a"], "words match the title"));
        view.update_in(cx, |v, window, cx| v.filter_memories_for_test("status:retired", window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| assert!(v.listed_memories().is_empty()));
        assert!(cx.debug_bounds("drive-memories-note").is_none() && cx.debug_bounds("drive-memory-mem-a").is_none(), "no row, and no 'no memories yet'");
        view.update_in(cx, |v, window, cx| v.filter_memories_for_test("", window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.listed_memories(), ["mem-a", "mem-b"]));
    }

    #[gpui::test]
    fn a_stale_memory_says_so_and_new_cites_in_edit_fix_it(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        *store.stale.lock().unwrap() = true;
        view.update_in(cx, |v, window, cx| {
            v.load_memories(window, cx);
            v.read_memory("mem-a".into(), window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("drive-memory-stale").is_some(), "the detail says what is wrong and how to fix it");
        view.update_in(cx, |v, window, cx| v.filter_memories_for_test("is:stale", window, cx));
        view.read_with(cx, |v, _| assert_eq!(v.listed_memories(), ["mem-a"], "is:stale finds it"));

        click(cx, "drive-memory-edit");
        let form = view.read_with(cx, |v, _| v.memories.edit.as_ref().unwrap().0.clone());
        form.update_in(cx, |f, window, cx| f.set_cites_for_test("justfile:cargo *args:", window, cx));
        click(cx, "drive-memory-form-save");
        assert_eq!(writes(&store), [("memory.edit".to_owned(), json!({ "id": "mem-a", "cites": [{ "path": "justfile", "quote": "cargo *args:" }] }))]);
        assert!(cx.debug_bounds("drive-memory-stale").is_none(), "new cites that hold clear it");
        view.read_with(cx, |v, _| assert!(v.listed_memories().is_empty(), "and it leaves the is:stale list"));
    }

    /// Every way the page reads again after a gap: with the machine there, with it gone, with it back.
    fn gaps(store: &Store, view: &Entity<DriveView>, cx: &mut VisualTestContext, mut check: impl FnMut(&str, &mut VisualTestContext)) {
        for (when, offline, deleted) in
            [("after a gap", false, false), ("while the machine does not answer", true, false), ("once the machine is back", false, false), ("after the memory was deleted elsewhere", false, true)]
        {
            *store.offline.lock().unwrap() = offline;
            *store.deleted.lock().unwrap() = deleted;
            crate::daemon::count_gap_for_test("gap-memory");
            view.update_in(cx, |v, window, cx| v.memories_changed(window, cx));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            check(when, cx);
        }
    }

    #[gpui::test]
    fn a_memory_edit_stays_when_the_page_reads_again_after_a_gap(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        click(cx, "drive-memory-edit");
        let form = view.read_with(cx, |v, _| v.memories.edit.as_ref().unwrap().0.clone());
        form.update_in(cx, |f, window, cx| f.set_for_test("Half a title", "Half a body", window, cx));
        gaps(&store, &view, cx, |when, cx| {
            view.read_with(cx, |v, cx| {
                let draft = v.memories.edit.as_ref().unwrap_or_else(|| panic!("the form closed {when}")).0.read(cx).draft(cx);
                assert_eq!((draft.title.as_str(), draft.body.as_str()), ("Half a title", "Half a body"), "{when}");
            });
            assert!(cx.debug_bounds("drive-memory-form").is_some(), "the form is drawn {when}");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.memories.edit.is_none() && v.selected_memory().is_none(), "the deleted memory leaves with the form"));
    }

    #[gpui::test]
    fn a_new_memory_stays_when_the_page_reads_again_after_a_gap(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        let form = new_form(cx, &view);
        form.update_in(cx, |f, window, cx| f.set_for_test("Half a title", "Half a body", window, cx));
        gaps(&store, &view, cx, |when, cx| {
            assert_eq!(form.read_with(cx, |f, cx| f.draft(cx).title), "Half a title", "{when}");
            view.read_with(cx, |v, _| assert!(v.memories.edit.as_ref().is_some_and(|(shown, _)| *shown == form), "the form is open {when}"));
            assert!(cx.debug_bounds("drive-memory-form").is_some(), "the form is drawn {when}");
        });
    }

    #[gpui::test]
    fn a_retire_reason_stays_when_the_page_reads_again_after_a_gap(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        click(cx, "drive-memory-retire-open");
        let form = view.read_with(cx, |v, _| v.memories.retire.as_ref().unwrap().0.clone());
        form.update_in(cx, |f, window, cx| f.set_reason_for_test("half a reason", window, cx));
        gaps(&store, &view, cx, |when, cx| {
            view.read_with(cx, |v, _| assert!(v.memories.retire.as_ref().is_some_and(|(shown, _)| *shown == form), "the form is open {when}"));
            assert!(cx.debug_bounds("drive-memory-retire-confirm").is_some(), "the form is drawn {when}");
        });
        *store.deleted.lock().unwrap() = false;
        click(cx, "drive-memory-retire-confirm");
        assert_eq!(writes(&store), [("memory.retire".to_owned(), json!({ "id": "mem-a", "reason": "half a reason" }))]);
    }

    #[gpui::test]
    fn a_feedback_note_stays_when_the_page_reads_again_after_a_gap(cx: &mut TestAppContext) {
        let (store, view, _, cx) = page(cx);
        let form = feedback_form(cx, &view);
        form.update_in(cx, |f, window, cx| f.set_note("half a note", window, cx));
        gaps(&store, &view, cx, |when, cx| {
            assert_eq!(feedback_form(cx, &view).read_with(cx, |f, cx| f.note_for_test(cx)), "half a note", "{when}");
            view.read_with(cx, |v, _| assert!(v.shown_memory().is_some(), "the memory with the note is shown {when}"));
        });
    }
}
