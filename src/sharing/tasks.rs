//! The Tasks pane of a joined share: the tasks of the host's session as a tree, and the text and comments of the open one. The guest only
//! reads. The daemon that joined gives each task an id made for the share (`share.joined_tasks`). Everything here is a stranger's text, so
//! a loopback link opens nothing on this computer and a picture is never loaded.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_proto::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::conversation_view::space;
use crate::daemon;
use crate::markdown::Body;
use crate::markdown::reader::{self, Surface};
use crate::sessions::calls::SessionCalls;
use crate::settings::{color as c, z};
use crate::sharing::joined::{JoinedState, conversation_session};
use crate::sharing::pictures::Pictures;
use crate::tasks_view::{status_icon, status_label, tree::finished};
use crate::ui::list_nav::{self, ByKeyboard, Edge, Nav, NavItem, nav_key};
use crate::ui::side_width::{OwnSidebar, Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, Load, Place, sidebar_icons, tokens, tree};

pub const VIEW: &str = "share-tasks";

const TREE: Spec = Spec { key: "share.tasks.tree", side: Side::Left, default: Size::Px(ui::shell::SIDEBAR), min: 180.0, max_share: 0.6 };

/// The deepest indent a row takes. A stranger's chain of 500 tasks must not push its titles out of the list.
const MAX_INDENT: usize = 8;

/// 20 px at 13, as in the Tasks view.
const LINE_HEIGHT: f32 = 20.0 / 13.0;

#[derive(Clone, Debug, Deserialize)]
struct Listed {
    id: String,
    #[serde(default)]
    parent: Option<String>,
    title: String,
    state: String,
    #[serde(default)]
    epic: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Task {
    id: String,
    title: String,
    state: String,
    depth: usize,
    parent: bool,
}

/// The tasks under one epic, or the ones under none.
#[derive(Debug, Default, PartialEq)]
struct Group {
    epic: Option<String>,
    /// Each task before what is under it.
    tasks: Vec<Task>,
}

#[derive(Default)]
struct Listing {
    groups: Vec<Group>,
    left_out: usize,
}

impl Listing {
    fn of(answer: &Value) -> Listing {
        let listed: Vec<Listed> = answer["tasks"].as_array().into_iter().flatten().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect();
        let mut at: HashMap<&str, usize> = HashMap::new();
        let mut under: Vec<Vec<usize>> = vec![Vec::new(); listed.len()];
        let mut top = Vec::new();
        for (n, task) in listed.iter().enumerate() {
            if at.contains_key(task.id.as_str()) {
                continue;
            }
            // A parent counts only when it came before, so a loop has no way in.
            match task.parent.as_deref().and_then(|parent| at.get(parent)) {
                Some(&parent) => under[parent].push(n),
                None => top.push(n),
            }
            at.insert(&task.id, n);
        }
        let mut listing = Listing { groups: Vec::new(), left_out: answer["left_out"].as_u64().unwrap_or(0) as usize };
        for first in top {
            let epic = listed[first].epic.clone().filter(|epic| !epic.is_empty());
            let group = listing.groups.iter().position(|group| group.epic == epic).unwrap_or_else(|| {
                listing.groups.push(Group { epic, tasks: Vec::new() });
                listing.groups.len() - 1
            });
            let mut waiting = vec![(first, 0)];
            while let Some((n, depth)) = waiting.pop() {
                let task = &listed[n];
                listing.groups[group].tasks.push(Task { id: task.id.clone(), title: task.title.clone(), state: task.state.clone(), depth, parent: !under[n].is_empty() });
                waiting.extend(under[n].iter().rev().map(|&child| (child, depth + 1)));
            }
        }
        listing.groups.sort_by_key(|group| group.epic.is_none());
        listing
    }

    fn find(&self, id: &str) -> Option<&Task> {
        self.groups.iter().flat_map(|group| &group.tasks).find(|task| task.id == id)
    }

    /// The rows the tree shows. The one group of tasks without an epic needs no heading.
    fn rows<'a>(&'a self, folded: &HashSet<String>) -> Vec<Row<'a>> {
        let mut rows = Vec::new();
        for group in &self.groups {
            if group.epic.is_some() || self.groups.len() > 1 {
                rows.push(Row::Heading(group));
            }
            let mut hidden_below = None;
            for task in &group.tasks {
                if hidden_below.is_some_and(|depth| task.depth > depth) {
                    continue;
                }
                let open = !folded.contains(&task.id);
                hidden_below = (task.parent && !open).then_some(task.depth);
                rows.push(Row::Task { task, open: task.parent.then_some(open) });
            }
        }
        rows
    }
}

enum Row<'a> {
    Heading(&'a Group),
    Task { task: &'a Task, open: Option<bool> },
}

impl Row<'_> {
    fn id(&self) -> Option<&str> {
        match self {
            Row::Heading(_) => None,
            Row::Task { task, .. } => Some(&task.id),
        }
    }
}

impl NavItem for Row<'_> {
    fn depth(&self) -> usize {
        match self {
            Row::Heading(_) => 0,
            Row::Task { task, .. } => task.depth,
        }
    }

    fn expanded(&self) -> Option<bool> {
        match self {
            Row::Heading(_) => None,
            Row::Task { open, .. } => *open,
        }
    }

    fn skip(&self) -> bool {
        matches!(self, Row::Heading(_))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
struct Comment {
    text: String,
    #[serde(default)]
    at: u64,
}

/// The words of one task.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
struct Words {
    text: String,
    #[serde(default)]
    comments: Vec<Comment>,
    #[serde(default)]
    earlier: usize,
    #[serde(default)]
    cut: bool,
}

struct Open {
    /// As it was last listed: the pane keeps the title of a task that is gone.
    task: Task,
    gone: bool,
    /// None until its words came.
    words: Option<Words>,
}

/// The share as this app holds it now.
struct Now {
    on: bool,
    over: bool,
    live: bool,
    host: String,
    revision: u64,
}

pub struct TasksPane {
    share: String,
    calls: Arc<dyn SessionCalls>,
    listing: Load<Listing>,
    open: Option<Open>,
    /// The revision and the task the last read asked for, and whether it is on its way.
    asked: Option<(u64, Option<String>)>,
    reading: bool,
    folded: HashSet<String>,
    cursor: Option<String>,
    by_keyboard: ByKeyboard,
    tree: SideWidth,
    tree_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    words_scroll: ScrollHandle,
    pictures: Pictures,
    _watch: gpui::Task<()>,
}

impl OwnSidebar for TasksPane {
    fn fold_sidebar(&mut self, hidden: Option<bool>, cx: &mut Context<Self>) {
        if hidden != Some(self.tree.hidden()) {
            self.tree.toggle();
            cx.notify();
        }
    }

    #[cfg(test)]
    fn sidebar_hidden(&self) -> bool {
        self.tree.hidden()
    }
}

impl TasksPane {
    pub fn new(share: String, calls: Arc<dyn SessionCalls>, cx: &mut Context<Self>) -> Self {
        let mut view = TasksPane {
            share,
            calls,
            listing: Load::Loading,
            open: None,
            asked: None,
            reading: false,
            folded: HashSet::new(),
            cursor: None,
            by_keyboard: ByKeyboard::default(),
            tree: SideWidth::load(TREE),
            tree_focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            words_scroll: ScrollHandle::new(),
            pictures: Pictures::default(),
            _watch: daemon::watch_view(cx, Self::follow),
        };
        view.follow(cx);
        view
    }

    pub fn share(&self) -> &str {
        &self.share
    }

    pub fn focus_target(&self) -> FocusHandle {
        self.tree_focus.clone()
    }

    fn now(&self) -> Option<Now> {
        daemon::with_joined(|joined| {
            let view = joined.get(&self.share)?;
            Some(Now { on: view.has_part("tasks"), over: view.is_over(), live: view.state == JoinedState::Live, host: view.host_name(), revision: view.tasks_revision })
        })
    }

    /// Reads the list and the open task's words when the news says they moved. One read is on its way at most; news that comes meanwhile
    /// is read after it.
    pub fn follow(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(now) = self.now() else { return };
        if !now.on {
            // The host took the tasks back: nothing of them stays here.
            self.listing = Load::Loading;
            (self.asked, self.open, self.cursor) = (None, None, None);
            self.folded.clear();
            return;
        }
        let ask = (now.revision, self.open.as_ref().filter(|open| !open.gone).map(|open| open.task.id.clone()));
        if self.reading || (self.asked.as_ref() == Some(&ask) && !matches!(self.listing, Load::Failed(_))) {
            return;
        }
        self.reading = true;
        let (calls, input) = (self.calls.clone(), json!({ "joined": self.share, "task": ask.1 }));
        self.asked = Some(ask.clone());
        let read = cx.background_executor().spawn(async move {
            let answer = calls.lifecycle("share.joined_tasks", input)?;
            let words: Option<Words> = serde_json::from_value(answer["task"].clone()).ok();
            Ok((answer["listed"] != false).then(|| (Listing::of(&answer), words)))
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            let _ = this.update(cx, |this, cx| this.came(ask.1.as_deref(), answer, cx));
        })
        .detach();
    }

    fn came(&mut self, asked_for: Option<&str>, answer: Result<Option<(Listing, Option<Words>)>, RpcError>, cx: &mut Context<Self>) {
        self.reading = false;
        // Switched off, and perhaps on again, while this was on its way.
        if self.asked.is_none() {
            return self.follow(cx);
        }
        match answer {
            // The host's list is on its way, and the next revision brings it.
            Ok(None) => self.listing = Load::Loading,
            Ok(Some((listing, words))) => {
                if let Some(open) = &mut self.open {
                    match listing.find(&open.task.id) {
                        Some(task) => {
                            open.task = task.clone();
                            if asked_for == Some(task.id.as_str()) {
                                open.words = words;
                            }
                        }
                        None => (open.gone, open.words) = (true, None),
                    }
                }
                self.folded.retain(|id| listing.find(id).is_some());
                self.listing = Load::Ready(listing);
            }
            // The next news asks again: at once would be a loop.
            Err(e) => {
                self.listing = Load::Failed(e.message.into());
                return cx.notify();
            }
        }
        self.follow(cx);
    }

    fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        let Load::Ready(listing) = &self.listing else { return };
        let Some(task) = listing.find(id) else { return };
        self.cursor = Some(id.to_owned());
        if self.open.as_ref().is_none_or(|open| open.gone || open.task.id != id) {
            self.open = Some(Open { task: task.clone(), gone: false, words: None });
            self.words_scroll.set_offset(Point::default());
        }
        self.follow(cx);
    }

    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.folded.remove(id) {
            self.folded.insert(id.to_owned());
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(key), Load::Ready(listing)) = (nav_key(&event.keystroke.key).filter(|_| !event.keystroke.modifiers.modified()), &self.listing) else { return };
        cx.stop_propagation();
        let rows = listing.rows(&self.folded);
        let from = self.cursor.as_deref().or(self.open.as_ref().map(|open| open.task.id.as_str()));
        let at = from.and_then(|id| rows.iter().position(|row| row.id() == Some(id)));
        let nav = list_nav::step(at, key, &rows, list_nav::PAGE, Edge::Clamp);
        let id = |at: usize| rows[at].id().unwrap_or_default().to_owned();
        self.by_keyboard.key();
        match nav {
            Nav::Move(at) => {
                self.cursor = Some(id(at));
                self.scroll.scroll_to_item(at, ScrollStrategy::Top);
            }
            Nav::Fold(at, _) => {
                let id = id(at);
                self.toggle(&id, cx);
            }
            Nav::Activate(at) => {
                let id = id(at);
                self.open(&id, cx);
            }
            Nav::Stay => {}
        }
        cx.notify();
    }

    fn heading(group: &Group) -> AnyElement {
        let done = group.tasks.iter().filter(|task| finished(&task.state)).count();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::ROW))
            .w_full()
            .h(z(tree::ROW_HEIGHT))
            .pl(z(tree::FILES.indent(0)))
            .pr(z(tree::FILES.right()))
            .child(ui::section_label(group.epic.clone().unwrap_or_else(|| "Other tasks".to_owned())).flex_1().min_w_0().truncate())
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("{done} of {}", group.tasks.len())))
            .into_any_element()
    }

    fn row(&self, task: &Task, open: Option<bool>, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.open.as_ref().is_some_and(|open| open.task.id == task.id && !open.gone);
        let selector = format!("share-tasks-row-{}", task.id);
        let (id, fold) = (task.id.clone(), task.id.clone());
        // The list draws no guides, as in the Tasks view, so the indent is the row's own.
        let chevron = div()
            .id(SharedString::from(format!("{selector}-fold")))
            .debug_selector({
                let selector = format!("{selector}-fold");
                move || selector
            })
            .flex_none()
            .w(z(sidebar_icons::CHEVRON))
            .when_some(open, |d, open| {
                d.child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim"))).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle(&fold, cx);
                }))
            });
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::ROW))
            .w_full()
            .h(z(tree::ROW_HEIGHT))
            .pl(z(tree::FILES.indent(task.depth.min(MAX_INDENT))))
            .pr(z(tree::FILES.right()))
            .text_size(z(tokens::text::BODY))
            .text_color(c(if finished(&task.state) { "muted" } else { "foreground" }))
            .cursor_pointer()
            .child(chevron)
            .child(div().flex_none().child(status_icon(&task.state, sidebar_icons::ROW_ICON)))
            .child(div().flex_1().min_w_0().truncate().child(task.title.clone()))
            .when(!selected, |d| d.hover(|s| s.bg(c("row_step"))))
            .on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)));
        if selected {
            ui::quiet_selection(row)
        } else if self.by_keyboard.shows() && self.cursor.as_deref() == Some(task.id.as_str()) {
            ui::keyboard_focus(row)
        } else {
            row
        }
        .into_any_element()
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(note) = ui::load_note("share-tasks-list", &self.listing, |listing| listing.groups.is_empty(), "No tasks yet", Place::List) {
            return note;
        }
        let Load::Ready(listing) = &self.listing else { return div().into_any_element() };
        let count = listing.rows(&self.folded).len();
        let rows = uniform_list(
            "share-tasks-rows",
            count,
            cx.processor(|this: &mut Self, range: std::ops::Range<usize>, _, cx| {
                let Load::Ready(listing) = &this.listing else { return Vec::new() };
                let rows = listing.rows(&this.folded);
                rows.get(range)
                    .into_iter()
                    .flatten()
                    .map(|row| match row {
                        Row::Heading(group) => Self::heading(group),
                        Row::Task { task, open } => this.row(task, *open, cx),
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        let left_out = (listing.left_out > 0).then(|| ui::empty_hint(format!("{} more are not listed", listing.left_out)));
        div()
            .id("share-tasks-tree")
            .debug_selector(|| "share-tasks-tree".into())
            .track_focus(&self.tree_focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.by_keyboard.pointer();
                    window.focus(&this.tree_focus, cx);
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .py(z(4.0))
            .child(rows)
            .children(left_out)
            .into_any_element()
    }

    fn body(&self, id: String, source: &str) -> Body {
        Body::new(id, source).from_machine(Some(conversation_session(&self.share))).images(self.pictures.resolver())
    }

    fn render_words(&self, task: &Task, words: &Words) -> AnyElement {
        let size = reader::settings_for(Surface::Tasks).text_size;
        let quiet = |words: String| div().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(words);
        let text = if words.text.trim().is_empty() {
            quiet("No description.".to_owned())
        } else {
            div().text_size(z(size)).line_height(relative(LINE_HEIGHT)).child(self.body(format!("share-tasks-text-{}", task.id), &words.text))
        };
        let comments = words.comments.iter().enumerate().map(|(n, comment)| {
            // Counted from the first comment of all, so a body keeps its state when a new one comes.
            let id = format!("share-tasks-comment-{}-{}", task.id, words.earlier.saturating_add(n));
            let ago = i64::try_from(comment.at).ok().filter(|at| *at > 0).map(|at| match ui::ago_ms(at) {
                now if now == "now" => "just now".to_owned(),
                ago => format!("{ago} ago"),
            });
            div().flex().flex_col().gap(z(6.0)).child(quiet(ago.unwrap_or_default())).child(
                div()
                    .px(z(14.0))
                    .py(z(10.0))
                    .rounded(z(tokens::radius::LG))
                    .border_1()
                    .border_color(c("border"))
                    .text_size(z(size))
                    .line_height(relative(LINE_HEIGHT))
                    .child(self.body(id, &comment.text).hard_breaks(true)),
            )
        });
        let earlier = (words.earlier > 0).then(|| quiet(format!("{} earlier comments are not here.", words.earlier)));
        div()
            .id("share-tasks-words")
            .debug_selector(|| "share-tasks-words".into())
            .flex()
            .flex_col()
            .size_full()
            .gap(z(20.0))
            .p(z(20.0))
            .overflow_y_scroll()
            .track_scroll(&self.words_scroll)
            .child(
                div().flex().flex_col().flex_none().gap(z(space::ROW)).child(div().text_size(z(tokens::text::HEADING)).font_weight(FontWeight::SEMIBOLD).child(task.title.clone())).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(space::ROW))
                        .text_size(z(tokens::text::BODY))
                        .text_color(c("muted"))
                        .child(status_icon(&task.state, sidebar_icons::ROW_ICON))
                        .child(status_label(&task.state)),
                ),
            )
            .child(div().flex_none().child(text))
            .when(words.cut, |d| d.child(quiet("Some of the text was too long to send.".to_owned()).flex_none()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(z(14.0))
                    .child(div().text_size(z(tokens::text::BODY)).text_color(c("muted")).font_weight(FontWeight::MEDIUM).child("Comments"))
                    .children(earlier)
                    .when(words.comments.is_empty() && words.earlier == 0, |d| d.child(quiet("No comments yet.".to_owned())))
                    .children(comments),
            )
            .into_any_element()
    }

    fn render_open(&self, now: &Now) -> AnyElement {
        let note = |title: &str, body: String| ui::empty_state(title.to_owned(), Some(body.into())).debug_selector(|| "share-tasks-note".into()).into_any_element();
        let host = &now.host;
        let waiting = |what: &str| {
            if now.over {
                note("This share has ended", format!("{what} did not come in time."))
            } else if !now.live {
                note("Not connected", format!("{what} comes when {host} is back."))
            } else {
                ui::empty_state(ui::load::LOADING, None).into_any_element()
            }
        };
        match (&self.open, &self.listing) {
            (Some(open), _) if open.gone => note("No longer here", format!("This task left what {host} shares.")),
            (Some(Open { task, words: Some(words), .. }), _) => self.render_words(task, words),
            (Some(_), _) => waiting("The text"),
            (None, Load::Ready(listing)) if listing.groups.is_empty() => note("No tasks yet", format!("{host}'s session has no tasks.")),
            (None, Load::Ready(_)) => note("No task open", "Pick one from the list.".to_owned()),
            (None, Load::Failed(e)) => ui::failed_note("share-tasks-failed", e.clone(), Place::Pane, None),
            (None, Load::Loading) => waiting("The list"),
        }
    }

    fn bar(&self, cx: &mut Context<Self>) -> Div {
        let toggle = ui::icon_button("share-tasks-toggle", Icon::Sidebar, false).debug_selector(|| "share-tasks-toggle".into()).tooltip(ui::tip("Show or hide the list")).on_click(cx.listener(
            |this, _, _, cx| {
                this.tree.toggle();
                cx.notify();
            },
        ));
        let title = self.open.as_ref().map(|open| open.task.title.clone()).unwrap_or_default();
        ui::shell::bar().px(z(space::TOP)).gap(z(space::ROW)).child(toggle).child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child(title))
    }
}

impl Render for TasksPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = div().id("share-tasks").debug_selector(|| "share-tasks".into()).size_full();
        let now = self.now();
        let Some(now) = now.filter(|now| now.on) else {
            let body = self.now().map_or_else(|| "This share has ended.".to_owned(), |now| format!("{} no longer shares tasks.", now.host));
            return frame.child(ui::empty_state("No tasks here", Some(body.into())).debug_selector(|| "share-tasks-off".into()));
        };
        let tree = (!self.tree.hidden()).then(|| self.tree.panel("share-tasks-edge", |this: &mut Self| &mut this.tree, cx).child(self.render_tree(cx)));
        let open = self.render_open(&now);
        frame.child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.bar(cx))
                .child(div().relative().flex().flex_1().min_h_0().children(tree).child(div().flex_1().min_w_0().h_full().child(open)))
                .child(SideWidth::drag_listener(|this: &mut Self| &mut this.tree, cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::sync::{Arc, Mutex};

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use ktrlr_proto::{ErrorKind, RpcError};
    use serde_json::{Value, json};

    use super::{Listing, Row, TasksPane};
    use crate::daemon;
    use crate::sessions::calls::SessionCalls;
    use crate::ui::Load;

    /// A daemon that holds one joined share's tasks.
    #[derive(Default)]
    struct Daemon {
        answer: Mutex<Option<Result<Value, RpcError>>>,
        words: Mutex<BTreeMap<String, Value>>,
        asked: Mutex<Vec<Option<String>>>,
    }

    impl SessionCalls for Daemon {
        fn risk(&self, _: &str) -> Result<crate::session_risk::Risk, String> {
            Err("not a session".to_owned())
        }

        fn lifecycle(&self, command: &str, params: Value) -> Result<Value, RpcError> {
            assert_eq!(command, "share.joined_tasks", "a guest only reads");
            let task = params["task"].as_str().map(str::to_owned);
            self.asked.lock().unwrap().push(task.clone());
            let mut answer = self.answer.lock().unwrap().clone().expect("an answer")?;
            if let Some(words) = task.and_then(|task| self.words.lock().unwrap().get(&task).cloned()) {
                answer["task"] = words;
            }
            Ok(answer)
        }
    }

    impl Daemon {
        fn with(list: Value) -> Arc<Daemon> {
            let daemon = Daemon::default();
            daemon.holds(list);
            Arc::new(daemon)
        }

        fn holds(&self, list: Value) {
            *self.answer.lock().unwrap() = Some(Ok(list));
        }

        fn says(&self, id: &str, text: &str, comments: &[&str]) {
            let comments: Vec<Value> = comments.iter().map(|text| json!({ "text": text, "at": 1 })).collect();
            self.words.lock().unwrap().insert(id.to_owned(), json!({ "id": id, "text": text, "comments": comments, "earlier": 0, "cut": false }));
        }

        fn reads(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    fn task(id: &str, parent: Option<&str>, epic: Option<&str>, state: &str) -> Value {
        json!({ "id": id, "title": format!("Title {id}"), "state": state, "parent": parent, "epic": epic })
    }

    fn list() -> Value {
        let tasks = [task("k-1", None, Some("Checkout"), "in_progress"), task("k-2", None, None, "open"), task("k-3", Some("k-1"), None, "done"), task("k-4", Some("k-3"), None, "open")];
        json!({ "tasks": tasks, "left_out": 0, "listed": true })
    }

    fn joined(id: &str, revision: u64, parts: Value) {
        daemon::apply_joined_for_test(
            "local",
            json!({ "id": id, "machine": "local", "state": "live", "host": "Priya", "agent": "claude", "parts": parts, "tasks_revision": revision, "created_at": 1 }),
        );
    }

    fn open<'a>(cx: &'a mut TestAppContext, id: &str, daemon: &Arc<Daemon>) -> (Entity<TasksPane>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        joined(id, 1, json!(["agent", "tasks"]));
        let (share, calls) = (format!("local/{id}"), daemon.clone());
        let (view, cx) = cx.add_window_view(|_, cx| TasksPane::new(share, calls, cx));
        draw(cx);
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn drawn(cx: &mut VisualTestContext, id: &'static str) -> bool {
        cx.debug_bounds(id).is_some()
    }

    fn click(cx: &mut VisualTestContext, id: &'static str) {
        let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn")).center();
        cx.simulate_click(at, Default::default());
        draw(cx);
    }

    fn news(id: &str, revision: u64, view: &Entity<TasksPane>, cx: &mut VisualTestContext) {
        joined(id, revision, json!(["agent", "tasks"]));
        view.update(cx, |view, cx| view.follow(cx));
        draw(cx);
    }

    fn words(view: &Entity<TasksPane>, cx: &mut VisualTestContext) -> Option<String> {
        view.read_with(cx, |view, _| Some(view.open.as_ref()?.words.as_ref()?.text.clone()))
    }

    fn shape(answer: &Value) -> Vec<String> {
        let listing = Listing::of(answer);
        let line = |row: &Row| match row {
            Row::Heading(group) => format!("# {}", group.epic.as_deref().unwrap_or("-")),
            Row::Task { task, .. } => format!("{}{}", " ".repeat(task.depth), task.id),
        };
        listing.rows(&HashSet::new()).iter().map(line).collect()
    }

    #[test]
    fn tasks_group_under_their_epic_and_sit_under_their_parent() {
        assert_eq!(shape(&list()), ["# Checkout", "k-1", " k-3", "  k-4", "# -", "k-2"]);
        let loose_first = [task("k-2", None, None, "open"), task("k-1", None, Some("Checkout"), "open")];
        assert_eq!(shape(&json!({ "tasks": loose_first })), ["# Checkout", "k-1", "# -", "k-2"], "the tasks without an epic come last");
        assert_eq!(shape(&json!({ "tasks": [task("k-2", None, None, "open")] })), ["k-2"], "one group without an epic has no heading");
    }

    #[test]
    fn a_loop_a_double_and_an_unknown_parent_make_a_finite_tree() {
        let tasks = [task("a", Some("b"), None, "open"), task("b", Some("a"), None, "open"), task("c", Some("c"), None, "open"), task("a", None, None, "done"), task("d", Some("gone"), None, "odd")];
        assert_eq!(shape(&json!({ "tasks": tasks })), ["a", " b", "c", "d"]);
        let chain: Vec<Value> = (0..500).map(|n| task(&format!("k-{n}"), (n > 0).then(|| format!("k-{}", n - 1)).as_deref(), None, "open")).collect();
        assert_eq!(shape(&json!({ "tasks": chain })).len(), 500);
    }

    #[gpui::test]
    fn a_click_opens_a_task_and_news_brings_its_new_words(cx: &mut TestAppContext) {
        let daemon = Daemon::with(list());
        let (view, cx) = open(cx, "sj-task-open", &daemon);
        assert!(drawn(cx, "share-tasks-note"), "no task is open yet");
        click(cx, "share-tasks-row-k-1");
        assert!(!drawn(cx, "share-tasks-words"), "its words did not come yet");
        daemon.says("k-1", "first", &["Looks good"]);
        news("sj-task-open", 2, &view, cx);
        assert_eq!(words(&view, cx).as_deref(), Some("first"));
        assert!(drawn(cx, "share-tasks-words") && drawn(cx, "markdown-share-tasks-comment-k-1-0"));

        daemon.says("k-1", "second", &["Looks good", "Ship it"]);
        news("sj-task-open", 3, &view, cx);
        assert_eq!(words(&view, cx).as_deref(), Some("second"));
        assert!(drawn(cx, "markdown-share-tasks-comment-k-1-1"));
        let reads = daemon.reads();
        news("sj-task-open", 3, &view, cx);
        assert_eq!(daemon.reads(), reads, "news of something else reads nothing");
    }

    #[gpui::test]
    fn a_hosts_link_reaches_no_port_here_its_picture_is_a_mark_and_its_count_breaks_nothing(cx: &mut TestAppContext) {
        let daemon = Daemon::with(list());
        let comments = ["[here](http://127.0.0.1:9/a)", "[there](https://example.com/a)", "![](http://127.0.0.1:9/a.png)"].map(|text| json!({ "text": text, "at": 1 }));
        daemon.words.lock().unwrap().insert("k-1".to_owned(), json!({ "text": "", "comments": comments, "earlier": usize::MAX }));
        let (view, cx) = open(cx, "sj-task-hostile", &daemon);
        click(cx, "share-tasks-row-k-1");
        // The Markdown parses in the background, then the next draws lay it out.
        (0..3).for_each(|_| draw(cx));
        let end = "markdown-share-tasks-comment-k-1-18446744073709551615";
        assert!(drawn(cx, end), "the count stops at its end");
        let body = |cx: &mut VisualTestContext, n: usize| {
            let id = format!("markdown-share-tasks-comment-k-1-{n}");
            cx.debug_bounds(id.leak())
        };
        let mut words = daemon.words.lock().unwrap()["k-1"].clone();
        words["earlier"] = json!(0);
        daemon.words.lock().unwrap().insert("k-1".to_owned(), words);
        news("sj-task-hostile", 2, &view, cx);
        (0..3).for_each(|_| draw(cx));
        let click_link = |cx: &mut VisualTestContext, n: usize| {
            let at = body(cx, n).expect("the comment is drawn").origin + gpui::point(gpui::px(8.0), gpui::px(8.0));
            cx.simulate_click(at, Default::default());
            draw(cx);
            cx.opened_url()
        };
        assert_eq!(click_link(cx, 0), None, "an address of the host's computer opens nothing on this one");
        assert_eq!(click_link(cx, 1).as_deref(), Some("https://example.com/a"), "the click lands on the link");
        assert!(body(cx, 2).expect("the comment is drawn").size.height > gpui::px(80.0), "the mark is drawn, not the picture's address asked for");
    }

    #[gpui::test]
    fn a_task_that_left_takes_its_words_away_and_the_pane_says_so(cx: &mut TestAppContext) {
        let daemon = Daemon::with(list());
        daemon.says("k-1", "secret", &[]);
        let (view, cx) = open(cx, "sj-task-left", &daemon);
        click(cx, "share-tasks-row-k-1");
        assert!(drawn(cx, "share-tasks-words"));
        daemon.holds(json!({ "tasks": [task("k-2", None, None, "open")], "left_out": 0, "listed": true }));
        news("sj-task-left", 2, &view, cx);
        assert!(drawn(cx, "share-tasks-note") && !drawn(cx, "share-tasks-words") && !drawn(cx, "share-tasks-row-k-1"));
        assert_eq!(words(&view, cx), None);
        click(cx, "share-tasks-row-k-2");
        view.read_with(cx, |view, _| assert_eq!(view.open.as_ref().map(|open| (open.task.id.as_str(), open.gone)), Some(("k-2", false))));
    }

    #[gpui::test]
    fn tasks_switched_off_leave_nothing_in_the_pane_and_on_again_reads_anew(cx: &mut TestAppContext) {
        let daemon = Daemon::with(list());
        daemon.says("k-1", "secret", &[]);
        let (view, cx) = open(cx, "sj-task-off", &daemon);
        click(cx, "share-tasks-row-k-1");
        joined("sj-task-off", 2, json!(["agent"]));
        view.update(cx, |view, cx| view.follow(cx));
        draw(cx);
        assert!(drawn(cx, "share-tasks-off") && !drawn(cx, "share-tasks-words") && !drawn(cx, "share-tasks-tree"));
        view.read_with(cx, |view, _| assert!(view.open.is_none() && matches!(view.listing, Load::Loading), "the text is not kept"));
        daemon.holds(json!({ "tasks": [], "left_out": 0, "listed": false }));
        news("sj-task-off", 3, &view, cx);
        view.read_with(cx, |view, _| assert!(matches!(view.listing, Load::Loading), "the list is on its way"));
        daemon.holds(json!({ "tasks": [task("k-9", None, None, "open")], "left_out": 0, "listed": true }));
        news("sj-task-off", 4, &view, cx);
        assert!(drawn(cx, "share-tasks-row-k-9"));
    }

    #[gpui::test]
    fn a_failed_read_is_asked_again_at_the_next_news_and_not_at_once(cx: &mut TestAppContext) {
        let daemon = Daemon::with(list());
        *daemon.answer.lock().unwrap() = Some(Err(RpcError::new(ErrorKind::Unavailable, "the daemon is away")));
        let (view, cx) = open(cx, "sj-task-fail", &daemon);
        assert_eq!(daemon.reads(), 1, "a failure is no reason to ask at once");
        daemon.holds(list());
        news("sj-task-fail", 1, &view, cx);
        assert!(drawn(cx, "share-tasks-row-k-1"));
    }

    #[gpui::test]
    fn a_click_on_the_chevron_folds_and_the_arrows_walk_the_tree(cx: &mut TestAppContext) {
        let daemon = Daemon::with(list());
        let (view, cx) = open(cx, "sj-task-keys", &daemon);
        click(cx, "share-tasks-row-k-1-fold");
        assert!(!drawn(cx, "share-tasks-row-k-3") && drawn(cx, "share-tasks-row-k-2"));
        view.read_with(cx, |view, _| assert!(view.open.is_none(), "the chevron opens no task"));
        click(cx, "share-tasks-row-k-1-fold");
        assert!(drawn(cx, "share-tasks-row-k-4"));
        cx.simulate_keystrokes("home left");
        draw(cx);
        assert!(!drawn(cx, "share-tasks-row-k-3"), "Left folds it too");
        cx.simulate_keystrokes("right right enter");
        draw(cx);
        let opened = |view: &Entity<TasksPane>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.open.as_ref().map(|open| open.task.id.clone()));
        assert_eq!(opened(&view, cx).as_deref(), Some("k-3"), "Right enters, Enter opens a parent too");
        cx.simulate_keystrokes("end enter");
        draw(cx);
        assert_eq!(opened(&view, cx).as_deref(), Some("k-2"), "the keys pass the headings");
    }

    #[gpui::test]
    fn the_button_puts_the_list_away_and_back(cx: &mut TestAppContext) {
        let daemon = Daemon::with(list());
        let (view, cx) = open(cx, "sj-task-tree", &daemon);
        let before = view.read_with(cx, |view, _| view.tree.hidden());
        click(cx, "share-tasks-toggle");
        assert_eq!(drawn(cx, "share-tasks-tree"), before);
        click(cx, "share-tasks-toggle");
        assert_eq!(drawn(cx, "share-tasks-tree"), !before);
    }
}
