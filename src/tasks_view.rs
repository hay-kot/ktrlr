//! The tasks pane (`{ "view": "tasks" }`, owned by the tasks feature): the
//! daemon's tasks as a tree with a detail column. It reads the live state
//! `daemon.rs` keeps from the event stream and writes through daemon calls,
//! so `ktrl`, agents and this pane see one list.

use std::collections::{BTreeMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEditorStyle, InputEvent, InputState};
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{self, color as c, z};

pub const VIEW: &str = "tasks";

const STATUSES: [(&str, &str); 4] = [("open", "Open"), ("in_progress", "In progress"), ("done", "Done"), ("cancelled", "Cancelled")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Active,
    All,
}

/// One visible row of the tree.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    id: String,
    depth: usize,
    children: usize,
}

struct Detail {
    id: String,
    /// The comment revision these comments were fetched at.
    rev: Option<u64>,
    comments: Vec<Value>,
}

pub struct TasksView {
    filter: Filter,
    collapsed: HashSet<String>,
    selected: Option<String>,
    detail: Option<Detail>,
    new_title: Entity<InputState>,
    new_comment: Entity<InputState>,
    error: Option<String>,
    /// Enter was pressed; handled at the next render, which has the window
    /// the field needs to clear itself.
    pending_create: bool,
    pending_comment: bool,
    _watch: Task<()>,
}

fn input_style() -> InputEditorStyle {
    InputEditorStyle {
        foreground: c("foreground"),
        muted_foreground: c("dim"),
        background: c("input"),
        border: c("border"),
        selection: c("selection"),
        caret: c("foreground"),
        ..InputEditorStyle::default()
    }
}

fn field_box() -> Div {
    div().h(z(32.0)).px(z(8.0)).flex().items_center().rounded(z(7.0)).border_1().border_color(c("border")).bg(c("input"))
}

/// `2026-12-05T02:21:49.17Z` as `2026-12-05 02:21` (UTC, as stored).
fn when(stamp: &str) -> String {
    stamp.get(..16).map_or_else(|| stamp.to_owned(), |s| s.replacen('T', " ", 1))
}

fn active(status: &str) -> bool {
    matches!(status, "open" | "in_progress")
}

/// The tree in display order: roots and siblings oldest first. With the
/// active filter an item shows when it or something under it is open or in
/// progress, so a done epic with open work keeps its place.
fn rows(items: &BTreeMap<String, Value>, filter: Filter, collapsed: &HashSet<String>) -> Vec<Row> {
    let mut children: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for item in items.values() {
        let parent = item["parent_id"].as_str().filter(|p| items.contains_key(*p)).unwrap_or("");
        children.entry(parent).or_default().push(item);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()).then(a["id"].as_str().cmp(&b["id"].as_str())));
    }
    fn shown(id: &str, children: &BTreeMap<&str, Vec<&Value>>, items: &BTreeMap<String, Value>) -> bool {
        active(items[id]["status"].as_str().unwrap_or_default()) || children.get(id).is_some_and(|c| c.iter().any(|k| shown(k["id"].as_str().unwrap_or_default(), children, items)))
    }
    fn walk(parent: &str, depth: usize, children: &BTreeMap<&str, Vec<&Value>>, items: &BTreeMap<String, Value>, filter: Filter, collapsed: &HashSet<String>, out: &mut Vec<Row>) {
        for item in children.get(parent).into_iter().flatten() {
            let id = item["id"].as_str().unwrap_or_default();
            if filter == Filter::Active && !shown(id, children, items) {
                continue;
            }
            out.push(Row { id: id.to_owned(), depth, children: children.get(id).map_or(0, Vec::len) });
            if !collapsed.contains(id) {
                walk(id, depth + 1, children, items, filter, collapsed, out);
            }
        }
    }
    let mut out = Vec::new();
    walk("", 0, &children, items, filter, collapsed, &mut out);
    out
}

fn status_color(status: &str) -> Hsla {
    match status {
        "in_progress" => c("working"),
        "done" => c("done"),
        "cancelled" => c("idle"),
        _ => c("accent"),
    }
}

fn status_label(status: &str) -> &'static str {
    STATUSES.iter().find(|(s, _)| *s == status).map_or("Open", |(_, l)| l)
}

impl TasksView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let new_title = cx.new(|cx| InputState::new(window, cx).placeholder("New task"));
        cx.subscribe(&new_title, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.pending_create = true;
                cx.notify();
            }
        })
        .detach();
        let new_comment = cx.new(|cx| InputState::new(window, cx).placeholder("Comment"));
        cx.subscribe(&new_comment, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.pending_comment = true;
                cx.notify();
            }
        })
        .detach();
        let changes = daemon::watch();
        let watch = cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.changed(cx)).is_err() {
                    break;
                }
            }
        });
        TasksView { filter: Filter::Active, collapsed: HashSet::new(), selected: None, detail: None, new_title, new_comment, error: None, _watch: watch, pending_create: false, pending_comment: false }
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
        let message = self.new_comment.read(cx).value().trim().to_owned();
        let Some(id) = self.selected.clone().filter(|_| !message.is_empty()) else { return };
        self.send("task.comment", json!({ "id": id, "message": message }), |this, _, window, cx| {
            this.new_comment.update(cx, |s, cx| s.set_value("", window, cx));
        }, window, cx);
    }

    fn set_status(&mut self, id: String, status: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.send("task.update", json!({ "id": id, "status": status }), |_, _, _, _| {}, window, cx);
    }

    fn header(&self, total: usize, cx: &mut Context<Self>) -> Div {
        let status = daemon::status();
        let (dot, word) = match status.state {
            "connected" if status.newer => (c("blocked"), format!("daemon {} (newer than the app)", status.version.unwrap_or_default())),
            "connected" => (c("working"), format!("daemon {}", status.version.unwrap_or_default())),
            "starting" => (c("blocked"), "starting the daemon\u{2026}".to_owned()),
            _ => (c("idle"), status.error.unwrap_or_else(|| "the daemon is not running".into())),
        };
        let toggle = |id: &'static str, label: &'static str, filter: Filter, current: Filter| {
            div()
                .id(id)
                .px(z(10.0))
                .py(z(3.0))
                .rounded(z(6.0))
                .cursor_pointer()
                .text_size(z(12.5))
                .when(filter == current, |d| d.bg(c("raised")).text_color(c("foreground")))
                .when(filter != current, |d| d.text_color(c("muted")).hover(|s| s.bg(c("hover"))))
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .gap(z(12.0))
            .px(z(16.0))
            .h(z(44.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(c("border"))
            .child(div().text_size(z(15.0)).font_weight(FontWeight::SEMIBOLD).child("Tasks"))
            .child(div().text_size(z(12.5)).text_color(c("dim")).child(format!("{total}")))
            .child(
                div()
                    .flex()
                    .gap(z(2.0))
                    .child(toggle("tasks-filter-active", "Active", Filter::Active, self.filter).on_click(cx.listener(|this, _, _, cx| {
                        this.filter = Filter::Active;
                        cx.notify();
                    })))
                    .child(toggle("tasks-filter-all", "All", Filter::All, self.filter).on_click(cx.listener(|this, _, _, cx| {
                        this.filter = Filter::All;
                        cx.notify();
                    }))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(6.0))
                    .text_size(z(12.0))
                    .text_color(c("dim"))
                    .child(div().size(z(7.0)).rounded_full().bg(dot))
                    .child(word),
            )
    }

    fn row(&self, row: &Row, item: &Value, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = row.id.clone();
        let status = item["status"].as_str().unwrap_or("open");
        let selected = self.selected.as_deref() == Some(id.as_str());
        let open = !self.collapsed.contains(&id);
        let epic = item["type"] == "epic";
        let toggle_id = id.clone();
        let chevron = div()
            .id(SharedString::from(format!("tasks-fold-{id}")))
            .w(z(14.0))
            .flex_shrink_0()
            .text_size(z(10.0))
            .text_color(c("dim"))
            .when(row.children > 0, |d| {
                d.cursor_pointer().child(if open { "\u{25be}" } else { "\u{25b8}" }).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.collapsed.remove(&toggle_id) {
                        this.collapsed.insert(toggle_id.clone());
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
            });
        let done = matches!(status, "done" | "cancelled");
        div()
            .id(SharedString::from(format!("tasks-row-{id}")))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(30.0))
            .pl(z(12.0 + 18.0 * row.depth as f32))
            .pr(z(12.0))
            .mx(z(6.0))
            .rounded(z(6.0))
            .cursor_pointer()
            .when(selected, |d| d.bg(c("selected")))
            .when(!selected, |d| d.hover(|s| s.bg(c("hover"))))
            .on_click(cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)))
            .child(chevron)
            .child(div().size(z(8.0)).flex_shrink_0().rounded_full().when(status == "open", |d| d.border_1().border_color(status_color(status))).when(status != "open", |d| d.bg(status_color(status))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(z(13.5))
                    .when(epic, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .text_color(if done { c("dim") } else { c("foreground") })
                    .when(done, |d| d.line_through())
                    .child(item["title"].as_str().unwrap_or_default().to_owned()),
            )
            .when(item["blocked"] == true && row.children == 0, |d| d.child(div().text_size(z(11.5)).text_color(c("blocked")).child("blocked")))
            .when(row.children > 0, |d| d.child(div().text_size(z(11.5)).text_color(c("dim")).child(format!("{}", row.children))))
            .child(div().text_size(z(11.5)).text_color(c("dim")).font_family(settings::get().font_family.clone()).child(item["id"].as_str().unwrap_or_default().to_owned()))
    }

    fn detail(&self, item: &Value, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = item["id"].as_str().unwrap_or_default().to_owned();
        let status = item["status"].as_str().unwrap_or("open");
        let field = |label: &'static str, value: String| {
            div()
                .flex()
                .gap(z(10.0))
                .text_size(z(12.5))
                .child(div().w(z(72.0)).flex_shrink_0().text_color(c("dim")).child(label))
                .child(div().flex_1().min_w_0().text_color(c("muted")).child(value))
        };
        let text = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
        let tags = item["tags"].as_array().map(|t| t.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        let props = item["props"].as_object().filter(|p| !p.is_empty()).map(|p| serde_json::to_string_pretty(p).unwrap_or_default());
        let comments = self.detail.as_ref().filter(|d| d.id == id).map(|d| d.comments.clone()).unwrap_or_default();
        div()
            .id("tasks-detail")
            .flex()
            .flex_col()
            .gap(z(14.0))
            .p(z(18.0))
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .text_size(z(12.0))
                    .text_color(c("dim"))
                    .child(text("type"))
                    .child("\u{00b7}")
                    .child(id.clone()),
            )
            .child(div().text_size(z(17.0)).font_weight(FontWeight::SEMIBOLD).child(text("title")))
            .child(div().flex().flex_wrap().gap(z(6.0)).children(STATUSES.iter().map(|(value, label)| {
                let on = *value == status;
                let task = id.clone();
                let value: &'static str = value;
                div()
                    .id(SharedString::from(format!("tasks-status-{value}")))
                    .flex()
                    .items_center()
                    .gap(z(6.0))
                    .px(z(10.0))
                    .py(z(4.0))
                    .rounded(z(6.0))
                    .border_1()
                    .text_size(z(12.5))
                    .cursor_pointer()
                    .when(on, |d| d.border_color(status_color(value)).text_color(c("foreground")).bg(c("raised")))
                    .when(!on, |d| d.border_color(c("border")).text_color(c("muted")).hover(|s| s.bg(c("hover"))))
                    .child(div().size(z(7.0)).rounded_full().bg(status_color(value)))
                    .child(*label)
                    .on_click(cx.listener(move |this, _, window, cx| this.set_status(task.clone(), value, window, cx)))
            })))
            .when(!text("desc").is_empty(), |d| d.child(div().text_size(z(13.5)).line_height(z(20.0)).text_color(c("foreground")).child(text("desc"))))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(4.0))
                    .when(!text("session_id").is_empty(), |d| d.child(field("Assigned", text("session_id"))))
                    .when(!text("repo").is_empty(), |d| d.child(field("Repo", text("repo"))))
                    .when(!tags.is_empty(), |d| d.child(field("Tags", tags)))
                    .child(field("Status", status_label(status).to_owned()))
                    .child(field("Updated", when(&text("updated_at")))),
            )
            .when_some(props, |d, props| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(z(4.0))
                        .child(div().text_size(z(12.0)).text_color(c("dim")).child("Props"))
                        .child(div().p(z(8.0)).rounded(z(6.0)).bg(c("raised")).text_size(z(12.0)).font_family(settings::get().font_family.clone()).text_color(c("muted")).child(props)),
                )
            })
            .child(div().text_size(z(12.0)).text_color(c("dim")).child(format!("Comments ({})", comments.len())))
            .children(comments.iter().map(|comment| {
                div()
                    .flex()
                    .flex_col()
                    .gap(z(3.0))
                    .p(z(10.0))
                    .rounded(z(8.0))
                    .bg(c("raised"))
                    .child(div().text_size(z(11.5)).text_color(c("dim")).child(when(comment["created_at"].as_str().unwrap_or_default())))
                    .child(div().text_size(z(13.0)).line_height(z(19.0)).text_color(c("foreground")).child(comment["message"].as_str().unwrap_or_default().to_owned()))
            }))
            .child(field_box().child(Input::new(&self.new_comment)))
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
        for input in [&self.new_title, &self.new_comment] {
            input.update(cx, |s, _| s.set_editor_style(input_style()));
        }
        let base = div().size_full().flex().flex_col().bg(c("surface")).text_color(c("foreground")).font_family(settings::get().ui_font_family.clone());
        if !crate::features::enabled("tasks") {
            return base
                .items_center()
                .justify_center()
                .text_color(c("dim"))
                .text_size(z(13.0))
                .child(crate::features::refusal(Some("tasks".into())).unwrap_or_default())
                .into_any_element();
        }
        let (loaded, rows, items) = daemon::with_tasks(|t| {
            let rows = rows(&t.items, self.filter, &self.collapsed);
            let items: BTreeMap<String, Value> = rows.iter().filter_map(|r| Some((r.id.clone(), t.items.get(&r.id)?.clone()))).collect();
            let selected = self.selected.as_ref().and_then(|id| t.items.get(id).cloned());
            (t.loaded, rows, (items, selected))
        });
        let (items, selected) = items;
        if self.selected.is_some() && selected.is_none() && loaded {
            self.selected = None;
            self.detail = None;
        }
        let target = selected.as_ref().map_or_else(|| "New epic".to_owned(), |s| format!("New task under {}", s["title"].as_str().unwrap_or_default()));
        let mut row_elements = Vec::with_capacity(rows.len());
        for row in &rows {
            if let Some(item) = items.get(&row.id) {
                row_elements.push(self.row(row, item, cx));
            }
        }
        let list = div()
            .id("tasks-list")
            .flex_1()
            .min_h_0()
            .py(z(6.0))
            .overflow_y_scroll()
            .when(loaded && rows.is_empty(), |d| {
                d.child(div().p(z(24.0)).text_size(z(13.0)).text_color(c("dim")).child(if self.filter == Filter::Active {
                    "Nothing open. Type a title below to start an epic, or run `ktrl task create \"Ship it\" --type epic`."
                } else {
                    "No tasks yet. Type a title below to start an epic."
                }))
            })
            .children(row_elements);
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(4.0))
                    .p(z(10.0))
                    .border_t_1()
                    .border_color(c("border"))
                    .child(div().text_size(z(11.5)).text_color(c("dim")).child(target))
                    .child(field_box().child(Input::new(&self.new_title))),
            );
        base.child(self.header(rows.len(), cx))
            .when_some(self.error.clone(), |d, e| d.child(div().px(z(16.0)).py(z(6.0)).text_size(z(12.5)).text_color(c("blocked")).child(e)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(left)
                    .when_some(selected, |d, item| {
                        d.child(div().w(relative(0.42)).h_full().flex_shrink_0().border_l_1().border_color(c("border")).child(self.detail(&item, cx)))
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Filter, Row, rows};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, HashSet};

    fn items(list: &[(&str, &str, &str)]) -> BTreeMap<String, Value> {
        list.iter()
            .enumerate()
            .map(|(n, (id, parent, status))| (id.to_string(), json!({"id": id, "parent_id": parent, "status": status, "created_at": format!("2026-01-01T00:00:0{n}Z")})))
            .collect()
    }

    fn ids(rows: &[Row]) -> Vec<(&str, usize)> {
        rows.iter().map(|r| (r.id.as_str(), r.depth)).collect()
    }

    #[test]
    fn the_tree_nests_children_in_creation_order() {
        let items = items(&[("t-b", "", "open"), ("t-a", "", "open"), ("t-c", "t-b", "in_progress"), ("t-d", "t-c", "open")]);
        let rows = rows(&items, Filter::All, &HashSet::new());
        assert_eq!(ids(&rows), [("t-b", 0), ("t-c", 1), ("t-d", 2), ("t-a", 0)]);
        assert_eq!(rows[0].children, 1);
    }

    #[test]
    fn active_keeps_finished_parents_of_open_work_and_folding_hides_children() {
        let items = items(&[("t-e", "", "done"), ("t-1", "t-e", "done"), ("t-2", "t-e", "open"), ("t-x", "", "cancelled")]);
        assert_eq!(ids(&rows(&items, Filter::Active, &HashSet::new())), [("t-e", 0), ("t-2", 1)]);
        assert_eq!(ids(&rows(&items, Filter::All, &HashSet::from(["t-e".to_owned()]))), [("t-e", 0), ("t-x", 0)]);
    }

    #[test]
    fn an_orphan_shows_at_the_top() {
        let items = items(&[("t-1", "t-gone", "open")]);
        assert_eq!(ids(&rows(&items, Filter::All, &HashSet::new())), [("t-1", 0)]);
    }
}
