//! The board: a column per status, or per section of the view's group, cards most recently updated
//! first, and the detail as a panel beside it, as in the list. A drag between columns moves the task
//! the way the group says: its status, its tag in the namespace, or its epic.

use crate::ui::tokens;
use std::collections::{BTreeMap, HashMap};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::group::{Group, split_tag};
use super::query::{Query, STATUSES};
use super::tree::{self, BoardColumn};
use super::{MenuFor, TasksView, blocked, machine_tag, mono, offline_reason, spans_machines, status_icon, text, tip};
use crate::settings::{self, color as c, z};
use crate::ui::{self, Icon, Tone};

/// The hover group of a card, whose "more" button shows only while the card is hovered.
const CARD: &str = "tasks-card";

/// A column with cards shares the page's width between these: wide enough that a title reads in two or three
/// lines, narrow enough that a wide window does not stretch cards into long lines. Past the minimum the board
/// scrolls sideways, so the detail panel never squeezes a column.
const COLUMN_MIN: f32 = 248.0;
const COLUMN_MAX: f32 = 360.0;

/// A card's title stops after this many lines; the detail has the rest.
const TITLE_LINES: usize = 3;

/// Done alone can hold thousands of cards; past this a column says how many more.
const CARDS_PER_COLUMN: usize = 200;

impl TasksView {
    pub(super) fn board(&self, items: &BTreeMap<String, Value>, query: &Query, selected: Option<&Value>, progress: &HashMap<String, (usize, usize)>, cx: &mut Context<Self>) -> Div {
        let columns = tree::board_columns(items, self.segment, query, &self.display, &self.sessions, &self.declared);
        let many = spans_machines(columns.iter().flat_map(|column| column.ids.iter().take(CARDS_PER_COLUMN)).filter_map(|id| items.get(id)));
        let group = self.display.group.clone();
        let board = div()
            .id("tasks-board")
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(z(12.0))
            .p(z(12.0))
            .overflow_x_scroll()
            .on_click(cx.listener(|this, _, _, cx| this.deselect(cx)))
            .children(columns.into_iter().map(|column| self.column(column, &group, items, progress, many, cx)));
        div().flex().flex_1().min_w_0().h_full().child(board).when_some(selected, |d, item| d.child(self.detail_panel(cx).child(self.detail(item, items, progress, cx))))
    }

    fn column(&self, column: BoardColumn, group: &Group, items: &BTreeMap<String, Value>, progress: &HashMap<String, (usize, usize)>, many: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let total = column.ids.len();
        let cards: Vec<_> = column.ids.iter().take(CARDS_PER_COLUMN).filter_map(|id| Some(self.card(items.get(id)?, &column.key, items, progress, many, cx))).collect();
        let refusal = drop_refusal(group, &column.key);
        let key = column.key.clone();
        let (over_group, over_key, drop_key) = (group.clone(), column.key.clone(), column.key.clone());
        let slim = total == 0;
        let drop_hint = refusal.map(str::to_owned).unwrap_or_else(|| empty_column_hint(&column));
        div()
            .id(SharedString::from(format!("tasks-lane-{key}")))
            .flex()
            .flex_col()
            // An empty column is only its header, so the columns with cards get the width; it still takes a drop.
            .map(|d| if slim { d.flex_none() } else { d.flex_1().min_w(z(COLUMN_MIN)).max_w(z(COLUMN_MAX)) })
            .h_full()
            .rounded(z(tokens::radius::XL))
            .bg(c("chrome"))
            // The border is there at rest, clear, so a drop's outline shifts nothing.
            .border_1()
            .border_color(transparent_black())
            .drag_over::<CardDrag>(move |style, drag, _, _| {
                if refusal.is_some() {
                    style.opacity(tokens::fade::INACTIVE).cursor(CursorStyle::OperationNotAllowed)
                } else if drop_update(&over_group, &drag.item, &drag.from, &over_key).is_some() {
                    style.border_color(c(settings::DRAG))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, drag: &CardDrag, window, cx| this.drop_card(drag, &drop_key, window, cx)))
            .child(
                div()
                    .id(SharedString::from(format!("tasks-column-head-{key}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(8.0))
                    .px(z(12.0))
                    .h(z(40.0))
                    .when_some(column.status, |d, status| d.child(status_icon(status, 14.0)))
                    .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).child(column.label.clone()))
                    .child(div().text_size(z(tokens::text::BODY)).font_family(mono()).text_color(c("dim")).when(total == 0, |d| d.opacity(tokens::fade::INACTIVE)).child(total.to_string()))
                    .when_some(refusal, |d, why| d.tooltip(tip(why))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("tasks-column-{key}")))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(z(8.0))
                    .px(z(8.0))
                    .pb(z(8.0))
                    .overflow_y_scroll()
                    .when(slim, |d| d.tooltip(tip(drop_hint)))
                    .children(cards)
                    .when(total > CARDS_PER_COLUMN, |d| {
                        d.child(div().py(z(8.0)).text_center().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(format!("{} more; narrow the search to see them", total - CARDS_PER_COLUMN)))
                    }),
            )
    }

    /// A card dropped on a column: the task is changed the way the group's drop says, through the daemon.
    fn drop_card(&mut self, drag: &CardDrag, to: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(params) = drop_update(&self.display.group, &drag.item, &drag.from, to) else { return };
        if let Some(why) = offline_reason(&drag.item) {
            self.error = Some(why);
            cx.notify();
            return;
        }
        self.send("task.update", params, |_, _, _, _| {}, window, cx);
    }

    fn card(&self, item: &Value, column: &str, items: &BTreeMap<String, Value>, progress: &HashMap<String, (usize, usize)>, many: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = text(item, "id").to_owned();
        // A task with two values is a card in two columns: their elements and anchors are told apart by the column.
        let place = format!("{column}-{id}");
        let offline = offline_reason(item);
        let draggable = offline.is_none();
        let selected = self.selected.as_deref() == Some(id.as_str());
        let more_button = {
            let id = id.clone();
            let anchor = format!("card-more-{place}");
            ui::hover_only(ui::icon_button(SharedString::from(format!("tasks-card-more-{place}")), Icon::More, false).relative().child(self.anchors.track(anchor.clone())), CARD).on_click(cx.listener(
                move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(MenuFor::Actions(id.clone()), &anchor, event.position(), window, cx);
                },
            ))
        };
        let drag = CardDrag { id: id.clone(), item: item.clone(), from: column.to_owned(), width: None };
        let (anchors, grab) = (self.anchors.clone(), format!("card-grab-{place}"));
        div()
            .id(SharedString::from(format!("tasks-card-{place}")))
            .relative()
            .group(CARD)
            .on_mouse_down(MouseButton::Right, self.task_context_menu(id.to_string(), cx))
            .flex()
            .flex_col()
            .flex_none()
            .gap(z(8.0))
            .px(z(12.0))
            .py(z(10.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(if selected { ui::warm() } else { c("border") })
            .bg(c("surface"))
            .cursor_pointer()
            .hover(|s| s.bg(c("raised")))
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.clicked(id.clone(), cx);
                }
            }))
            .child(card_title(item))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(z(6.0))
                    .child(div().flex().flex_1().min_w_0().flex_wrap().items_center().gap(z(6.0)).children(self.card_meta(item, &place, items, progress, many)))
                    // The time and the card's menu share one slot: hovering swaps them, as in the list.
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(z(28.0))
                            .h(z(20.0))
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .text_size(z(tokens::text::DETAIL))
                                    .text_color(c("dim"))
                                    .group_hover(CARD, |s| s.opacity(0.0))
                                    .child(ui::ago(text(item, "updated_at"))),
                            )
                            .child(div().absolute().inset_0().flex().items_center().justify_end().child(more_button)),
                    ),
            )
            .child(self.anchors.track(grab.clone()))
            .when_some(offline, |d, why| d.opacity(tokens::fade::INACTIVE).tooltip(tip(why)))
            .when(draggable, |d| {
                d.on_drag(drag, move |drag, _, _, cx| {
                    let width = anchors.bounds(&grab).map(|b| b.size.width);
                    cx.new(|_| CardDrag { width, ..drag.clone() })
                })
            })
    }

    /// A card's one meta line, wrapping only when the card is too narrow: the id, the machine when cards come from
    /// more than one, the epic's progress, Blocked, the parent and the session. Long names end in an ellipsis and
    /// say themselves in full on hover.
    fn card_meta(&self, item: &Value, place: &str, items: &BTreeMap<String, Value>, progress: &HashMap<String, (usize, usize)>, many: bool) -> Vec<AnyElement> {
        let id = text(item, "id");
        let children = progress.get(id).copied();
        let mut meta: Vec<AnyElement> = vec![div().flex_none().font_family(mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(id.to_owned()).into_any_element()];
        if let Some(machine) = machine_tag(item, many) {
            meta.push(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(machine.to_owned()).into_any_element());
        }
        if text(item, "type") == "epic" {
            let label = children.map_or_else(|| "Epic".to_owned(), |(done, total)| format!("Epic \u{00b7} {done}/{total}"));
            meta.push(ui::chip(label, Some(Icon::Layers), Tone::Accent).into_any_element());
        }
        if blocked(item, children.map_or(0, |(_, t)| t)) {
            meta.push(ui::chip("Blocked", Some(Icon::Ban), Tone::Danger).into_any_element());
        }
        if let Some(parent) = items.get(text(item, "parent_id")) {
            let title = text(parent, "title").to_owned();
            meta.push(ui::chip(title.clone(), Some(Icon::Layers), Tone::Outline).id(SharedString::from(format!("tasks-card-parent-{place}"))).tooltip(tip(title)).into_any_element());
        }
        meta.extend(super::session_chip(item, &self.sessions, place).map(IntoElement::into_any_element));
        meta
    }
}

/// A card's status and title, the title stopped at `TITLE_LINES`. The drag image draws the same.
fn card_title(item: &Value) -> Div {
    div()
        .flex()
        .items_start()
        .gap(z(8.0))
        .child(div().flex_none().pt(z(2.0)).child(status_icon(text(item, "status"), 14.0)))
        .child(div().flex_1().min_w_0().text_size(z(tokens::text::FIELD)).line_height(z(18.0)).line_clamp(TITLE_LINES).child(text(item, "title").to_owned()))
}

/// What an empty column says on hover: what a card dropped there gets.
fn empty_column_hint(column: &BoardColumn) -> String {
    match (&column.tag, column.status) {
        (Some(tag), _) => format!("Drop a card here to tag it {tag}"),
        (None, Some(_)) => format!("Drop a card here to set it to {}", column.label),
        (None, None) => format!("Drop a card here to move it to {}", column.label),
    }
}

/// A card in hand, and the column it was picked up from. A type of its own, so nothing else takes it.
/// It is drawn as the card itself, lifted (`ui::lifted_row`).
#[derive(Clone)]
struct CardDrag {
    id: String,
    /// The task as it was when picked up, which the drop's change is worked out from.
    item: Value,
    /// The section key of the column it came from.
    from: String,
    width: Option<Pixels>,
}

impl Render for CardDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let card = div()
            .debug_selector(|| "tasks-card-drag".into())
            .flex()
            .flex_col()
            .gap(z(8.0))
            .px(z(12.0))
            .py(z(10.0))
            .rounded(z(tokens::radius::LG))
            .when_some(self.width, |d, w| d.w(w))
            .text_color(c("foreground"))
            .child(card_title(&self.item))
            .child(div().font_family(mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(self.id.clone()));
        ui::lifted_row(card)
    }
}

/// Why a column takes no card at all in this group, or None when a drop can change a task there. The
/// daemon has no way to move a task's repo, machine or session by drag, and a task only moves under an epic.
pub(super) fn drop_refusal(group: &Group, column: &str) -> Option<&'static str> {
    match group {
        Group::None | Group::Status | Group::Tag(_) => None,
        Group::Repo => Some("A task's repo can't change from the board"),
        Group::Machine => Some("A task stays on its machine"),
        Group::Session => Some("Assign a task to a session from its menu"),
        Group::Epic => (column == "epic:").then_some("Drag a task onto an epic to move it there"),
    }
}

/// The `task.update` params a card dropped from column `from` onto column `to` (section keys) makes, or
/// None when the drop changes nothing or the column takes no card.
/// - Status: the column's status.
/// - Tag namespace: the dragged copy's value leaves and the column's value joins, so a task with two values keeps the other one. The
///   "No <namespace>" column removes every tag of the namespace. A tag the task already has is not added again.
/// - Epic: `parent_id` becomes the epic. An epic cannot move, and a task stays on its machine.
pub(super) fn drop_update(group: &Group, item: &Value, from: &str, to: &str) -> Option<Value> {
    if from == to || drop_refusal(group, to).is_some() {
        return None;
    }
    let id = text(item, "id");
    match group {
        Group::None | Group::Status => {
            let status = to.strip_prefix("status:").filter(|s| STATUSES.contains(s))?;
            Some(json!({ "id": id, "status": status }))
        }
        Group::Tag(namespace) => {
            let prefix = format!("tag:{namespace}/");
            let (target, source) = (to.strip_prefix(&prefix)?.to_lowercase(), from.strip_prefix(&prefix)?.to_lowercase());
            let held: Vec<(&str, String)> = item["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(|tag| split_tag(tag).filter(|(found, _)| found == namespace).map(|(_, value)| (tag, value.to_lowercase())))
                .collect();
            let leaving = |value: &str| if target.is_empty() { true } else { value == source && value != target };
            let remove: Vec<&str> = held.iter().filter(|(_, value)| leaving(value)).map(|(tag, _)| *tag).collect();
            let add = (!target.is_empty() && !held.iter().any(|(_, value)| *value == target)).then(|| format!("{namespace}/{target}"));
            if remove.is_empty() && add.is_none() {
                return None;
            }
            let mut params = json!({ "id": id });
            if let Some(tag) = add {
                params["add_tag"] = json!([tag]);
            }
            if !remove.is_empty() {
                params["remove_tag"] = json!(remove);
            }
            Some(params)
        }
        Group::Epic => {
            let epic = to.strip_prefix("epic:").filter(|e| !e.is_empty())?;
            let same_machine = crate::address::machine_name(epic) == crate::daemon::machine_of(item);
            (text(item, "type") != "epic" && epic != id && text(item, "parent_id") != epic && same_machine).then(|| json!({ "id": id, "parent_id": epic }))
        }
        Group::Repo | Group::Machine | Group::Session => None,
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{BoardColumn, Group, Value, drop_refusal, drop_update, empty_column_hint, json};

    fn task(id: &str, kind: &str, tags: &[&str]) -> Value {
        json!({ "id": id, "type": kind, "status": "open", "title": id, "tags": tags, "parent_id": "" })
    }

    fn stage() -> Group {
        Group::Tag("stage".into())
    }

    #[test]
    fn a_status_drop_sets_the_columns_status() {
        let item = task("t-1", "task", &[]);
        for group in [Group::None, Group::Status] {
            assert_eq!(drop_update(&group, &item, "status:open", "status:done"), Some(json!({ "id": "t-1", "status": "done" })));
            assert_eq!(drop_update(&group, &item, "status:open", "status:open"), None, "the same column changes nothing");
            assert_eq!(drop_update(&group, &item, "status:open", "status:weird"), None);
        }
    }

    #[test]
    fn a_tag_drop_swaps_the_dragged_value_and_leaves_the_others() {
        let one = task("t-1", "task", &["stage/ready", "area/ui"]);
        assert_eq!(
            drop_update(&stage(), &one, "tag:stage/ready", "tag:stage/review"),
            Some(json!({ "id": "t-1", "add_tag": ["stage/review"], "remove_tag": ["stage/ready"] })),
            "other namespaces stay"
        );
        let cased = task("t-1", "task", &["Stage/Ready"]);
        assert_eq!(
            drop_update(&stage(), &cased, "tag:stage/ready", "tag:stage/review"),
            Some(json!({ "id": "t-1", "add_tag": ["stage/review"], "remove_tag": ["Stage/Ready"] })),
            "the tag leaves as the task spells it; the new one is the column's lowercase value"
        );
        let two = task("t-2", "task", &["stage/review", "stage/blocked"]);
        assert_eq!(
            drop_update(&stage(), &two, "tag:stage/review", "tag:stage/done"),
            Some(json!({ "id": "t-2", "add_tag": ["stage/done"], "remove_tag": ["stage/review"] })),
            "only the dragged copy moves: blocked stays"
        );
        assert_eq!(
            drop_update(&stage(), &two, "tag:stage/review", "tag:stage/blocked"),
            Some(json!({ "id": "t-2", "remove_tag": ["stage/review"] })),
            "a value the task has is not added twice, nor removed"
        );
        let untagged = task("t-3", "task", &[]);
        assert_eq!(drop_update(&stage(), &untagged, "tag:stage/", "tag:stage/ready"), Some(json!({ "id": "t-3", "add_tag": ["stage/ready"] })), "from No stage there is nothing to remove");
        assert_eq!(drop_update(&stage(), &one, "tag:stage/ready", "tag:stage/ready"), None);
    }

    #[test]
    fn dropping_on_no_namespace_removes_every_tag_of_it() {
        let two = task("t-2", "task", &["stage/review", "Stage/blocked", "area/ui", "ui"]);
        assert_eq!(drop_update(&stage(), &two, "tag:stage/review", "tag:stage/"), Some(json!({ "id": "t-2", "remove_tag": ["stage/review", "Stage/blocked"] })));
        let none = task("t-3", "task", &["area/ui"]);
        assert_eq!(drop_update(&stage(), &none, "tag:stage/ready", "tag:stage/"), None, "nothing of the namespace to remove");
    }

    #[test]
    fn an_epic_drop_moves_a_task_under_the_epic() {
        let mut item = task("t-1", "task", &[]);
        item["parent_id"] = json!("t-old");
        assert_eq!(drop_update(&Group::Epic, &item, "epic:t-old", "epic:t-new"), Some(json!({ "id": "t-1", "parent_id": "t-new" })));
        assert_eq!(drop_update(&Group::Epic, &item, "epic:t-old", "epic:"), None, "No epic takes no card");
        assert_eq!(drop_update(&Group::Epic, &item, "epic:t-old", "epic:t-old"), None);
        item["parent_id"] = json!("t-new");
        assert_eq!(drop_update(&Group::Epic, &item, "epic:t-old", "epic:t-new"), None, "already its child");
        assert_eq!(drop_update(&Group::Epic, &task("t-sub", "epic", &[]), "epic:t-old", "epic:t-new"), None, "an epic cannot move into another");
        assert_eq!(drop_update(&Group::Epic, &item, "epic:t-old", "epic:box/t-9"), None, "a task stays on its machine");
        item["id"] = json!("box/t-1");
        item["machine"] = json!("box");
        item["parent_id"] = json!("box/t-old");
        assert_eq!(drop_update(&Group::Epic, &item, "epic:box/t-old", "epic:box/t-9"), Some(json!({ "id": "box/t-1", "parent_id": "box/t-9" })));
    }

    #[test]
    fn an_empty_column_says_what_a_card_dropped_there_gets() {
        let column = |label: &str, status, tag: Option<&str>| BoardColumn { key: String::new(), label: label.into(), status, ids: Vec::new(), tag: tag.map(str::to_owned) };
        assert_eq!(empty_column_hint(&column("Research", None, Some("stage/research"))), "Drop a card here to tag it stage/research");
        assert_eq!(empty_column_hint(&column("Done", Some("done"), None)), "Drop a card here to set it to Done");
        assert_eq!(empty_column_hint(&column("No stage", None, None)), "Drop a card here to move it to No stage");
    }

    #[test]
    fn repo_machine_and_session_columns_take_no_card_and_say_why() {
        let item = task("t-1", "task", &[]);
        for (group, from, to) in
            [(Group::Repo, "repo:a/b", "repo:c/d"), (Group::Repo, "repo:a/b", "repo:"), (Group::Machine, "machine:local", "machine:box"), (Group::Session, "session:", "session:s-1")]
        {
            assert!(drop_refusal(&group, to).is_some_and(|why| !why.is_empty()), "{group:?} {to}");
            assert_eq!(drop_update(&group, &item, from, to), None, "{group:?} {to}");
        }
        assert!(drop_refusal(&Group::Epic, "epic:").is_some(), "No epic is not a target");
        assert_eq!([drop_refusal(&Group::Epic, "epic:t-1"), drop_refusal(&stage(), "tag:stage/"), drop_refusal(&Group::Status, "status:done"), drop_refusal(&Group::None, "status:open")], [None; 4]);
    }
}
