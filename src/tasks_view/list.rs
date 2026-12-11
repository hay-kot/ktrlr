//! The list: a table with one row per task, epics with their children under
//! them, column headers that sort, and the detail docked on the right.

use crate::ui::tokens;
use std::collections::{BTreeMap, HashMap};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::group::{Group, Sort, SortBy, split_tag};
use super::query::Query;
use super::tree::{self, Header, Line, Row};
use super::{MenuFor, TasksView, blocked, machine_tag, mono, offline_reason, spans_machines, status_icon, text, tip};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, Tone, sidebar_icons};

const ROW: &str = "tasks-row";

/// Between the table's cells, in its header and its rows alike, so they line up.
const CELL_GAP: f32 = 10.0;

/// A column of the list's table. The title takes what the others leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Column {
    Id,
    Title,
    Status,
    Tags,
    Parent,
    Session,
    Updated,
}

impl Column {
    const ALL: [Column; 7] = [Column::Id, Column::Title, Column::Status, Column::Tags, Column::Parent, Column::Session, Column::Updated];

    fn label(self) -> &'static str {
        match self {
            Column::Id => "ID",
            Column::Title => "Title",
            Column::Status => "Status",
            Column::Tags => "Tags",
            Column::Parent => "Parent",
            Column::Session => "Session",
            Column::Updated => "Updated",
        }
    }

    /// Its width, unzoomed; None for the title.
    fn width(self) -> Option<f32> {
        match self {
            Column::Id => Some(92.0),
            Column::Title => None,
            Column::Status => Some(104.0),
            Column::Tags => Some(168.0),
            Column::Parent => Some(200.0),
            Column::Session => Some(184.0),
            Column::Updated => Some(60.0),
        }
    }

    fn sort(self) -> Option<SortBy> {
        match self {
            Column::Id => None,
            Column::Title => Some(SortBy::Title),
            Column::Status => Some(SortBy::Status),
            Column::Tags => Some(SortBy::Tags),
            Column::Parent => Some(SortBy::Parent),
            Column::Session => Some(SortBy::Session),
            Column::Updated => Some(SortBy::Updated),
        }
    }

    /// The narrowest list (unzoomed px) that still shows the column, so the title keeps about 280 px. The
    /// title and the time always show; the status icon stays in the title's cell when Status goes.
    fn shown_from(self) -> f32 {
        match self {
            Column::Title | Column::Updated => 0.0,
            Column::Status => 560.0,
            Column::Id => 680.0,
            Column::Session => 840.0,
            Column::Parent => 1040.0,
            Column::Tags => 1220.0,
        }
    }
}

/// The columns a list `width` px wide shows, in order. Before the first paint (0) it shows them all.
pub(super) fn shown_columns(width: f32) -> Vec<Column> {
    Column::ALL.into_iter().filter(|column| width <= 0.0 || width >= column.shown_from()).collect()
}

/// A cell of the header or a row: the column's width, or what is left for the title.
fn cell(column: Column) -> Div {
    let cell = div().flex().items_center().h_full().overflow_hidden();
    match column.width() {
        Some(width) => cell.flex_none().w(z(width)),
        None => cell.flex_1().min_w_0(),
    }
}

impl TasksView {
    pub(super) fn list(
        &self,
        items: &BTreeMap<String, Value>,
        query: &Query,
        loaded: bool,
        selected: Option<&Value>,
        parent: Option<&Value>,
        progress: &HashMap<String, (usize, usize)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let lines = tree::lines(items, self.segment, query, &self.collapsed, &self.display, &self.sessions, &self.declared);
        let many = spans_machines(lines.iter().filter_map(|line| match line {
            Line::Task(row) => items.get(&row.id),
            Line::Header(_) => None,
        }));
        let empty = loaded && lines.is_empty();
        let columns = shown_columns(self.table_width.get());
        let list = div()
            .id("tasks-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .when(empty, |d| {
                d.child(if items.is_empty() {
                    ui::empty_state("No tasks yet", Some("Type a title below to start an epic, or run `ktrl task create \"Ship it\" --type epic`.".into()))
                } else {
                    ui::empty_state("No tasks match", Some("Change the search, the filter or the segment.".into()))
                })
            })
            .on_click(cx.listener(|this, _, _, cx| this.deselect(cx)))
            .children(lines.iter().filter_map(|line| match line {
                Line::Header(header) => Some(self.header(header, cx)),
                Line::Task(row) => Some(self.row(row, items.get(&row.id)?, items, many, &columns, cx)),
            }));
        let target = match &self.seed.note {
            Some(note) => format!("{} ({note})", super::composer_label(parent)),
            None => super::composer_label(parent),
        };
        let offline_parent = parent.and_then(offline_reason);
        let left = div().relative().flex().flex_col().flex_1().min_w_0().h_full().child(self.width_probe()).when(!empty, |d| d.child(self.table_header(&columns, cx))).child(list).child(
            div()
                .id("tasks-new")
                .flex()
                .flex_col()
                .gap(z(4.0))
                .p(z(10.0))
                .border_t_1()
                .border_color(c("border"))
                .when_some(offline_parent, |d, why| d.opacity(tokens::fade::INACTIVE).tooltip(tip(why)))
                .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(target))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(6.0))
                        .when(self.machine_shown.is_some(), |d| d.child(div().w(z(150.0)).flex_none().child(self.machine.clone())))
                        .child(div().flex_1().min_w_0().child(ui::field(&self.new_title, Some(Icon::Plus)))),
                ),
        );
        div().flex().flex_1().min_w_0().h_full().child(left).when_some(selected, |d, item| d.child(self.detail_panel(cx).child(self.detail(item, items, progress, cx))))
    }

    /// A section's band: its label, the count, a + that starts a task in it, and the fold. Click and Enter fold it.
    fn header(&self, header: &Header, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = header.key.clone();
        let seed = header.seed.clone();
        let plus = sidebar_icons::header_button(SharedString::from(format!("tasks-new-{key}")), Icon::Plus)
            .tooltip(tip(format!("New task in {}", header.label)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.new_in(seed.clone(), window, cx);
            }))
            .into_any_element();
        let band = ui::section_header(SharedString::from(format!("tasks-group-{key}")), header.label.clone(), vec![plus], Some(header.count), header.folded)
            .cursor_pointer()
            .when(header.count == 0, |d| d.opacity(tokens::fade::INACTIVE))
            .on_click(cx.listener({
                let key = key.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_section(&key, cx);
                }
            }));
        let id = Line::Header(header.clone()).id();
        if self.by_keyboard.shows() && self.cursor.as_deref() == Some(id.as_str()) { ui::keyboard_focus(band) } else { band }
    }

    /// Measures the list's width: when another set of columns fits, it asks for one more frame, which draws them.
    fn width_probe(&self) -> impl IntoElement {
        let width = self.table_width.clone();
        canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width) / crate::settings::zoom();
                let was = shown_columns(width.get());
                width.set(measured);
                if shown_columns(measured) != was {
                    // A refresh asked for while this frame paints is dropped with it.
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// The table's header: each column's name, and a click on a sortable one sorts by it, then the other way, then
    /// back to the work order. The sorted column shows its direction.
    fn table_header(&self, columns: &[Column], cx: &mut Context<Self>) -> Stateful<Div> {
        let sort = self.display.sort;
        div()
            .id("tasks-table-header")
            .flex()
            .flex_none()
            .items_center()
            .gap(z(CELL_GAP))
            .h(z(tokens::size::SECTION_HEADER))
            .px(z(14.0))
            .border_b_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .children(columns.iter().map(|&column| {
                let sorted = sort.filter(|s| Some(s.by) == column.sort());
                let label = div()
                    .flex()
                    .items_center()
                    .gap(z(4.0))
                    .when(column == Column::Updated, |d| d.ml_auto())
                    .child(column.label())
                    .children(sorted.map(|s| ui::icon(if s.descending { Icon::ArrowDown } else { Icon::ArrowUp }, 11.0, c("foreground"))));
                let head = cell(column).id(SharedString::from(format!("tasks-head-{}", column.label().to_lowercase()))).when(sorted.is_some(), |d| d.text_color(c("foreground")));
                // The title's name starts where the titles do, past the fold and the status.
                let head = if column == Column::Title { head.pl(z(ui::tree::FILES.indent(0) + ui::sidebar_icons::CHEVRON + 8.0)) } else { head };
                match column.sort() {
                    Some(by) => head.cursor_pointer().hover(|s| s.text_color(c("foreground"))).tooltip(tip(sort_tip(sorted, column))).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.sort_by(by, cx);
                    })),
                    None => head,
                }
                .child(label)
            }))
    }

    fn row(&self, row: &Row, item: &Value, items: &BTreeMap<String, Value>, many: bool, columns: &[Column], cx: &mut Context<Self>) -> Stateful<Div> {
        let id = row.id.clone();
        // A task shown in two sections is two rows with one id: their elements and anchors are told apart by the line.
        let line = row.line_key();
        let offline = offline_reason(item);
        let status = text(item, "status").to_owned();
        let selected = self.selected.as_deref() == Some(id.as_str());
        let open = !self.collapsed.contains(&id);
        let shows = |column| columns.contains(&column);
        // Its parent is in another section and the Parent column is not there to name it: an outline chip does.
        let outside_parent = row.outside_parent.as_deref().filter(|_| !shows(Column::Parent)).and_then(|parent| Some((parent.to_owned(), items.get(parent)?)));
        let epic = text(item, "type") == "epic";
        let fold = {
            let id = id.clone();
            div().id(SharedString::from(format!("tasks-fold-{line}"))).flex().flex_none().items_center().justify_center().w(z(ui::sidebar_icons::CHEVRON)).h_full().when(row.nested > 0, |d| {
                d.cursor_pointer().child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, ui::sidebar_icons::CHEVRON, c("dim"))).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_fold(&id, cx);
                }))
            })
        };
        let status_button = {
            let id = id.clone();
            let anchor = format!("status-{line}");
            let button = div().id(SharedString::from(format!("tasks-status-{line}"))).relative().flex_none().child(status_icon(&status, 15.0)).child(self.anchors.track(anchor.clone()));
            match &offline {
                Some(why) => button.tooltip(tip(why.clone())),
                None => button.cursor_pointer().on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(MenuFor::Status(id.clone()), &anchor, event.position(), window, cx);
                })),
            }
        };
        let done_button = {
            let (id, status) = (id.clone(), status.clone());
            let button = ui::hover_only(ui::icon_button(SharedString::from(format!("tasks-done-{line}")), Icon::Check, false), ROW);
            match &offline {
                Some(why) => button.cursor_default().tooltip(tip(why.clone())),
                None => button.on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_done(id.clone(), &status, window, cx);
                })),
            }
        };
        let more_button = {
            let id = id.clone();
            let anchor = format!("more-{line}");
            ui::hover_only(ui::icon_button(SharedString::from(format!("tasks-more-{line}")), Icon::More, false).relative().child(self.anchors.track(anchor.clone())), ROW).on_click(cx.listener(
                move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(MenuFor::Actions(id.clone()), &anchor, event.position(), window, cx);
                },
            ))
        };
        let finished = tree::finished(&status);
        let title = cell(Column::Title)
            .gap(z(8.0))
            // Indent and chevrons only: Hayden (t-u0z3xytq) didn't want guide lines in the Tasks list.
            .pl(z(ui::tree::FILES.indent(row.depth)))
            .child(fold)
            .child(status_button)
            .when(epic, |d| d.child(ui::icon(Icon::Layers, 15.0, c("accent"))))
            .child(
                div()
                    .flex_1()
                    .min_w(relative(0.5))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(z(tokens::text::FIELD))
                    .when(finished, |d| d.text_color(c("muted")))
                    .child(text(item, "title").to_owned()),
            )
            // The chip gives way before the title does.
            .when_some(outside_parent, |d, (parent, item)| d.child(self.parent_link(&line, &parent, item, cx).flex_shrink_1().min_w(z(48.0)).max_w(z(160.0))))
            .when_some(machine_tag(item, many), |d, machine| d.child(div().flex_none().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(machine.to_owned())))
            .when(row.total > 0, |d| d.child(div().flex_none().text_size(z(tokens::text::BODY)).font_family(mono()).text_color(c("dim")).child(format!("{}/{}", row.done, row.total))))
            .when(blocked(item, row.children), |d| d.child(ui::chip("Blocked", Some(Icon::Ban), Tone::Danger)));
        // The time and the row's actions share one slot: hovering swaps them, as in Hive.
        let updated = cell(Column::Updated)
            .relative()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .text_size(z(tokens::text::BODY))
                    .text_color(c("dim"))
                    .group_hover(ROW, |s| s.opacity(0.0))
                    .child(ui::ago(text(item, "updated_at"))),
            )
            .child(div().absolute().inset_0().flex().items_center().justify_end().gap(z(2.0)).child(done_button).child(more_button));
        let (mut title, mut updated) = (Some(title), Some(updated));
        let mut cells: Vec<AnyElement> = Vec::new();
        for &column in columns {
            let shown = match column {
                Column::Id => Some(cell(column).whitespace_nowrap().text_size(z(tokens::text::BODY)).font_family(mono()).text_color(c("dim")).child(id.clone()).into_any_element()),
                Column::Title => title.take().map(IntoElement::into_any_element),
                Column::Status => Some(cell(column).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(super::status_label(&status)).into_any_element()),
                Column::Tags => {
                    let tags = tags_shown(item, &self.display.group);
                    let all = tags.join(", ");
                    Some(
                        cell(column)
                            .id(SharedString::from(format!("tasks-tags-{line}")))
                            .gap(z(4.0))
                            .when(!tags.is_empty(), |d| d.tooltip(tip(all)))
                            .children(tags.into_iter().map(|tag| ui::chip(tag, None, Tone::Neutral)))
                            .into_any_element(),
                    )
                }
                Column::Parent => {
                    let parent_id = text(item, "parent_id");
                    Some(cell(column).children(items.get(parent_id).map(|parent| self.parent_link(&line, parent_id, parent, cx))).into_any_element())
                }
                Column::Session => Some(cell(column).children(super::session_chip(item, &self.sessions, &line)).into_any_element()),
                Column::Updated => updated.take().map(IntoElement::into_any_element),
            };
            cells.extend(shown);
        }
        let row_box = ui::list_row(SharedString::from(format!("tasks-row-{line}")), ROW, tokens::size::LIST_ROW, selected).gap(z(CELL_GAP));
        let at_cursor = self.by_keyboard.shows() && !selected && self.cursor.as_deref() == Some(line.as_str());
        (if at_cursor { ui::keyboard_focus(row_box) } else { row_box })
            .relative()
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.clicked(id.clone(), cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, self.task_context_menu(id.clone(), cx))
            .children(cells)
            .when_some(offline, |d, why| d.opacity(tokens::fade::INACTIVE).tooltip(tip(why)))
    }

    /// A task's parent as an outline chip that selects it, its full title on hover.
    fn parent_link(&self, line: &str, parent: &str, item: &Value, cx: &mut Context<Self>) -> Stateful<Div> {
        let (parent, title) = (parent.to_owned(), text(item, "title").to_owned());
        ui::chip(title.clone(), (text(item, "type") == "epic").then_some(Icon::Layers), Tone::Outline)
            .id(SharedString::from(format!("tasks-parent-{line}")))
            .tooltip(tip(title))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.select(parent.clone(), cx);
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Column, Group, Sort, SortBy, shown_columns, sort_tip, tags_shown};
    use serde_json::json;

    #[test]
    fn a_narrower_list_drops_columns_by_how_much_they_add_and_keeps_the_title_and_time() {
        use Column::*;
        assert_eq!(shown_columns(0.0), Column::ALL, "before the first paint");
        assert_eq!(shown_columns(1400.0), Column::ALL);
        assert_eq!(shown_columns(1100.0), [Id, Title, Status, Parent, Session, Updated]);
        assert_eq!(shown_columns(900.0), [Id, Title, Status, Session, Updated]);
        assert_eq!(shown_columns(700.0), [Id, Title, Status, Updated]);
        assert_eq!(shown_columns(600.0), [Title, Status, Updated]);
        assert_eq!(shown_columns(400.0), [Title, Updated]);
    }

    #[test]
    fn every_column_leaves_the_title_room_where_it_shows() {
        for width in (400..=1600).step_by(20).map(|w| w as f32) {
            let shown = shown_columns(width);
            let fixed: f32 = shown.iter().filter_map(|c| c.width()).sum::<f32>() + super::CELL_GAP * (shown.len() - 1) as f32 + 28.0;
            assert!(width - fixed >= 240.0, "at {width} px the title gets {} px", width - fixed);
        }
    }

    #[test]
    fn the_tags_column_leaves_out_the_namespace_the_list_is_grouped_by() {
        let item = json!({ "tags": ["stage/review", "UI", "Stage/Blocked", "area/web"] });
        assert_eq!(tags_shown(&item, &Group::None), ["area/web", "Stage/Blocked", "stage/review", "UI"]);
        assert_eq!(tags_shown(&item, &Group::Tag("stage".into())), ["area/web", "UI"]);
        assert_eq!(tags_shown(&json!({}), &Group::Status), Vec::<String>::new());
    }

    #[test]
    fn a_headers_hover_says_what_its_next_click_does() {
        assert_eq!(sort_tip(None, Column::Title), "Sort by title");
        assert_eq!(sort_tip(None, Column::Updated), "Sort by updated, descending");
        assert_eq!(sort_tip(Some(Sort { by: SortBy::Title, descending: false }), Column::Title), "Sort by title, descending");
        assert_eq!(sort_tip(Some(Sort { by: SortBy::Title, descending: true }), Column::Title), "Back to the work order");
    }
}

/// A task's tags as the Tags column shows them: sorted without case, so rows read alike, and without the namespace the
/// list is grouped by, which its section already says.
fn tags_shown(item: &Value, group: &Group) -> Vec<String> {
    let grouped = match group {
        Group::Tag(namespace) => Some(namespace.as_str()),
        _ => None,
    };
    let mut tags: Vec<String> = item["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|tag| grouped.is_none_or(|namespace| split_tag(tag).is_none_or(|(found, _)| found != namespace)))
        .map(str::to_owned)
        .collect();
    tags.sort_by_key(|tag| tag.to_lowercase());
    tags
}

/// What a header's hover says its next click does.
fn sort_tip(sorted: Option<Sort>, column: Column) -> String {
    let name = column.label().to_lowercase();
    match (sorted, Sort::clicked(sorted, column.sort().unwrap_or(SortBy::Title))) {
        (Some(_), None) => "Back to the work order".to_owned(),
        (_, Some(next)) if next.descending => format!("Sort by {name}, descending"),
        _ => format!("Sort by {name}"),
    }
}
