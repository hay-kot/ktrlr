//! The list: a table with one row per task, epics with their children under
//! them, column headers that sort, and the detail docked on the right.

use crate::ui::tokens;
use std::collections::BTreeMap;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::group::{Group, Sort, SortBy, split_tag};
use super::shown::Shown;
use super::tree::{self, Header, Line, Row};
use super::{MenuFor, TasksView, blocked, machine_tag, mono, offline_reason, spans_machines, status_icon, text, tip};
use crate::settings::{color as c, z};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, Tone, row_window, sidebar_icons};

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

    /// Its width until someone drags it, and the narrowest it gets, unzoomed; None for the title.
    fn default_width(self) -> Option<(f32, f32)> {
        match self {
            Column::Id => Some((92.0, 56.0)),
            Column::Title => None,
            Column::Status => Some((104.0, 64.0)),
            Column::Tags => Some((168.0, 72.0)),
            Column::Parent => Some((200.0, 80.0)),
            Column::Session => Some((184.0, 80.0)),
            Column::Updated => Some((60.0, 48.0)),
        }
    }

    /// Where its width is kept: apart for the Tasks page and a Tasks pane, as the detail panel's is.
    fn key(self, pane: bool) -> Option<&'static str> {
        Some(match (self, pane) {
            (Column::Title, _) => return None,
            (Column::Id, false) => "tasks.column.page.id",
            (Column::Status, false) => "tasks.column.page.status",
            (Column::Tags, false) => "tasks.column.page.tags",
            (Column::Parent, false) => "tasks.column.page.parent",
            (Column::Session, false) => "tasks.column.page.session",
            (Column::Updated, false) => "tasks.column.page.updated",
            (Column::Id, true) => "tasks.column.pane.id",
            (Column::Status, true) => "tasks.column.pane.status",
            (Column::Tags, true) => "tasks.column.pane.tags",
            (Column::Parent, true) => "tasks.column.pane.parent",
            (Column::Session, true) => "tasks.column.pane.session",
            (Column::Updated, true) => "tasks.column.pane.updated",
        })
    }

    /// Its resize edge sits between it and the title: ID, left of the title, drags from its right edge; the
    /// columns after the title drag from their left edge. Every boundary has one edge.
    fn spec(self, pane: bool) -> Option<Spec> {
        let ((default, min), key) = (self.default_width()?, self.key(pane)?);
        let side = if self == Column::Id { Side::Left } else { Side::Right };
        Some(Spec { key, side, default: Size::Px(default), min, max_share: 0.5 })
    }

    /// Finds the column's width in the view, for the resize helper.
    fn width_in(self) -> Option<fn(&mut TasksView) -> &mut SideWidth> {
        Some(match self {
            Column::Title => return None,
            Column::Id => |v: &mut TasksView| &mut v.columns.id,
            Column::Status => |v: &mut TasksView| &mut v.columns.status,
            Column::Tags => |v: &mut TasksView| &mut v.columns.tags,
            Column::Parent => |v: &mut TasksView| &mut v.columns.parent,
            Column::Session => |v: &mut TasksView| &mut v.columns.session,
            Column::Updated => |v: &mut TasksView| &mut v.columns.updated,
        })
    }

    fn edge_id(self) -> &'static str {
        match self {
            Column::Id => "tasks-column-edge-id",
            Column::Title => "tasks-column-edge-title",
            Column::Status => "tasks-column-edge-status",
            Column::Tags => "tasks-column-edge-tags",
            Column::Parent => "tasks-column-edge-parent",
            Column::Session => "tasks-column-edge-session",
            Column::Updated => "tasks-column-edge-updated",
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
}

/// The widths of the table's columns, each resizable from its edge (`SideWidth`) and kept in shared.json.
pub(super) struct ColumnWidths {
    id: SideWidth,
    status: SideWidth,
    tags: SideWidth,
    parent: SideWidth,
    session: SideWidth,
    updated: SideWidth,
}

impl ColumnWidths {
    /// `place` is `page` or `pane`.
    pub(super) fn load(place: &str) -> Self {
        let pane = place == "pane";
        let load = |column: Column| SideWidth::load(column.spec(pane).expect("a fixed column"));
        ColumnWidths { id: load(Column::Id), status: load(Column::Status), tags: load(Column::Tags), parent: load(Column::Parent), session: load(Column::Session), updated: load(Column::Updated) }
    }

    fn get(&self, column: Column) -> Option<&SideWidth> {
        match column {
            Column::Title => None,
            Column::Id => Some(&self.id),
            Column::Status => Some(&self.status),
            Column::Tags => Some(&self.tags),
            Column::Parent => Some(&self.parent),
            Column::Session => Some(&self.session),
            Column::Updated => Some(&self.updated),
        }
    }

    /// The column's width, unzoomed; None for the title.
    fn width(&self, column: Column) -> Option<f32> {
        self.get(column)?.fixed_width()
    }

    /// The column whose edge is held, whose drag the view follows.
    pub(super) fn held(&self) -> Option<fn(&mut TasksView) -> &mut SideWidth> {
        Column::ALL.into_iter().find(|c| self.get(*c).is_some_and(SideWidth::resizing)).and_then(Column::width_in)
    }
}

/// The title never gets narrower than this while a column it can drop is shown.
const TITLE_MIN: f32 = 240.0;
/// A row's and the header's padding on each side.
const ROW_PAD: f32 = 14.0;
/// The order a narrowing list drops its columns in: what adds least first. The title and the time always show,
/// and the status icon stays in the title's cell when Status goes.
const DROP_ORDER: [Column; 5] = [Column::Tags, Column::Parent, Column::Session, Column::Id, Column::Status];

/// The columns a list `width` px wide shows, in order, with each fixed column at `widths`: the next in
/// `DROP_ORDER` goes while the title would get under `TITLE_MIN`. Before the first paint (0) it shows them all.
pub(super) fn shown_columns(width: f32, widths: impl Fn(Column) -> Option<f32>) -> Vec<Column> {
    let mut shown = Column::ALL.to_vec();
    if width <= 0.0 {
        return shown;
    }
    let room = |shown: &[Column]| width - 2.0 * ROW_PAD - CELL_GAP * (shown.len() - 1) as f32 - shown.iter().filter_map(|c| widths(*c)).sum::<f32>();
    for column in DROP_ORDER {
        if room(&shown) >= TITLE_MIN {
            break;
        }
        shown.retain(|c| *c != column);
    }
    shown
}

/// Inside a fixed column's left side, clear of the header's divider.
const CELL_PAD: f32 = 6.0;

/// A row's cell at its column's width, or the rest for the title. The header draws the same width with its edge.
fn cell(width: Option<f32>) -> Div {
    let cell = div().flex().items_center().h_full().overflow_hidden();
    match width {
        Some(width) => cell.flex_none().w(z(width)).max_w(relative(0.5)).pl(z(CELL_PAD)),
        None => cell.flex_1().min_w_0(),
    }
}

impl TasksView {
    pub(super) fn list(&self, shown: &Shown, selected: Option<&Value>, parent: Option<&Value>, cx: &mut Context<Self>) -> Div {
        let (items, lines, progress) = (&*shown.items, &*shown.lines, &*shown.progress);
        let many = spans_machines(lines.iter().filter_map(|line| match line {
            Line::Task(row) => items.get(&row.id),
            Line::Header(_) => None,
        }));
        let empty = shown.loaded && lines.is_empty();
        let span = self.lines_in_view(lines);
        let columns = shown_columns(self.table_width.get(), |c| self.columns.width(c));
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
            .child(div().flex_none().h(px(span.above)))
            .children(lines[span.rows].iter().filter_map(|line| match line {
                Line::Header(header) => Some(self.header(header, cx)),
                Line::Task(row) => Some(self.row(row, items.get(&row.id)?, items, many, &columns, cx)),
            }))
            .child(div().flex_none().h(px(span.below)));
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

    /// The lines to build (`ui::row_window`): those near the scroll position, or near a line waiting to scroll into view.
    fn lines_in_view(&self, lines: &[Line]) -> row_window::InView {
        let heights: Vec<f32> = lines
            .iter()
            .map(|line| {
                f32::from(z(match line {
                    Line::Header(_) => tokens::size::SECTION_HEADER,
                    Line::Task(_) => tokens::size::LIST_ROW,
                }))
            })
            .collect();
        let viewport = f32::from(self.scroll.bounds().size.height);
        let viewport = if viewport > 0.0 { viewport } else { row_window::FIRST_VIEWPORT * crate::settings::zoom() };
        let Some(at) = self.reveal.take().filter(|at| *at < lines.len()) else {
            return row_window::in_view(&heights, -f32::from(self.scroll.offset().y), viewport);
        };
        let span = row_window::in_view(&heights, heights[..at].iter().sum::<f32>() - viewport / 2.0, viewport);
        // The spacer above is the first child.
        self.scroll.scroll_to_item(1 + at - span.rows.start);
        span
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
        let widths: Vec<(Column, Option<f32>)> = Column::ALL.into_iter().map(|c| (c, self.columns.width(c))).collect();
        let at = move |c: Column| widths.iter().find(|(found, _)| *found == c).and_then(|(_, w)| *w);
        canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width) / crate::settings::zoom();
                let was = shown_columns(width.get(), &at);
                width.set(measured);
                if shown_columns(measured, &at) != was {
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
            .px(z(ROW_PAD))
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
                // A fixed column's header is the resize helper's box: its edge resizes the column, and the rows take its width.
                let head = match (self.columns.get(column), column.width_in()) {
                    (Some(width), Some(get)) => width.panel(column.edge_id(), get, cx).flex().flex_none().items_center().overflow_hidden().pl(z(CELL_PAD)).max_w(relative(0.5)),
                    _ => cell(None),
                }
                .id(SharedString::from(format!("tasks-head-{}", column.label().to_lowercase())))
                .when(sorted.is_some(), |d| d.text_color(c("foreground")));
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
        let title = cell(None)
            .gap(z(8.0))
            // Indent and chevrons only: Hayden (t-u0z3xytq) didn't want guide lines in the Tasks list.
            .pl(z(ui::tree::FILES.indent(row.depth)))
            .child(fold)
            .child(status_button)
            .when(epic, |d| d.child(ui::icon(Icon::Layers, 15.0, c("accent_text"))))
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
        let updated = cell(self.columns.width(Column::Updated))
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
                Column::Id => Some(cell(self.columns.width(column)).whitespace_nowrap().text_size(z(tokens::text::BODY)).font_family(mono()).text_color(c("dim")).child(id.clone()).into_any_element()),
                Column::Title => title.take().map(IntoElement::into_any_element),
                Column::Status => Some(cell(self.columns.width(column)).text_size(z(tokens::text::BODY)).text_color(c("muted")).child(super::status_label(&status)).into_any_element()),
                Column::Tags => {
                    let tags = tags_shown(item, &self.display.group);
                    let all = tags.join(", ");
                    Some(
                        cell(self.columns.width(column))
                            .id(SharedString::from(format!("tasks-tags-{line}")))
                            .gap(z(4.0))
                            .when(!tags.is_empty(), |d| d.tooltip(tip(all)))
                            .children(tags.into_iter().map(|tag| ui::chip(tag, None, Tone::Neutral)))
                            .into_any_element(),
                    )
                }
                Column::Parent => {
                    let parent_id = text(item, "parent_id");
                    Some(cell(self.columns.width(column)).children(items.get(parent_id).map(|parent| self.parent_link(&line, parent_id, parent, cx))).into_any_element())
                }
                Column::Session => Some(cell(self.columns.width(column)).children(super::session_chip(item, &self.sessions, &line)).into_any_element()),
                Column::Updated => updated.take().map(IntoElement::into_any_element),
            };
            cells.extend(shown);
        }
        let row_box = ui::list_row(SharedString::from(format!("tasks-row-{line}")), ROW, tokens::size::LIST_ROW, selected).debug_selector(|| format!("tasks-row-{line}")).gap(z(CELL_GAP));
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
    use super::{Column, Group, Side, Sort, SortBy, shown_columns, sort_tip, tags_shown};
    use serde_json::json;

    fn defaults(column: Column) -> Option<f32> {
        column.default_width().map(|(width, _)| width)
    }

    #[test]
    fn a_narrower_list_drops_columns_by_how_much_they_add_and_keeps_the_title_and_time() {
        use Column::*;
        assert_eq!(shown_columns(0.0, defaults), Column::ALL, "before the first paint");
        assert_eq!(shown_columns(1400.0, defaults), Column::ALL);
        assert_eq!(shown_columns(1000.0, defaults), [Id, Title, Status, Parent, Session, Updated]);
        assert_eq!(shown_columns(800.0, defaults), [Id, Title, Status, Session, Updated]);
        assert_eq!(shown_columns(600.0, defaults), [Id, Title, Status, Updated]);
        assert_eq!(shown_columns(500.0, defaults), [Title, Status, Updated]);
        assert_eq!(shown_columns(400.0, defaults), [Title, Updated]);
    }

    #[test]
    fn a_column_dragged_wider_takes_its_room_from_the_columns_that_drop_first() {
        use Column::*;
        let wide_session = |c: Column| if c == Session { Some(400.0) } else { defaults(c) };
        assert_eq!(shown_columns(1300.0, defaults), Column::ALL);
        assert_eq!(shown_columns(1300.0, wide_session), [Id, Title, Status, Parent, Session, Updated], "Tags goes for the wider Session");
        let narrow = |c: Column| c.default_width().map(|(_, min)| min);
        assert_eq!(shown_columns(800.0, narrow), Column::ALL, "columns dragged to their minimum all fit");
    }

    #[test]
    fn the_title_keeps_its_room_wherever_a_column_shows() {
        for width in (400..=1600).step_by(20).map(|w| w as f32) {
            let shown = shown_columns(width, defaults);
            let fixed: f32 = shown.iter().filter_map(|c| defaults(*c)).sum::<f32>() + super::CELL_GAP * (shown.len() - 1) as f32 + 2.0 * super::ROW_PAD;
            let droppable = shown.iter().any(|c| super::DROP_ORDER.contains(c));
            assert!(!droppable || width - fixed >= super::TITLE_MIN, "at {width} px the title gets {} px", width - fixed);
        }
    }

    #[test]
    fn a_kept_column_width_comes_back_and_changes_which_columns_fit() {
        crate::mods::install_check_policy();
        crate::mods::set_shared("tasks.column.pane.tags".to_owned(), serde_json::json!({ "width": 500.0, "hidden": false }));
        crate::mods::set_shared("tasks.column.pane.status".to_owned(), serde_json::json!({ "width": 10.0, "hidden": false }));
        let widths = super::ColumnWidths::load("pane");
        assert_eq!(widths.width(Column::Tags), Some(500.0));
        assert_eq!(widths.width(Column::Status), Some(64.0), "never under the column's minimum");
        assert_eq!(widths.width(Column::Title), None);
        assert_eq!(super::ColumnWidths::load("page").width(Column::Tags), Some(168.0), "the page keeps its own");
        assert!(!shown_columns(1300.0, |c| widths.width(c)).contains(&Column::Tags), "a wider Tags drops first");
    }

    #[test]
    fn every_fixed_column_resizes_from_the_edge_it_shares_with_the_title_side_and_keeps_its_width_per_place() {
        let mut keys = std::collections::HashSet::new();
        for column in Column::ALL {
            for pane in [false, true] {
                match column.spec(pane) {
                    None => assert_eq!(column, Column::Title, "only the title takes the rest"),
                    Some(spec) => {
                        assert!(keys.insert(spec.key), "{} is kept apart", spec.key);
                        let toward_title = if column == Column::Id { Side::Left } else { Side::Right };
                        assert!(spec.side == toward_title, "{column:?}'s edge faces the title");
                        assert!(column.width_in().is_some());
                    }
                }
            }
        }
        assert_eq!(keys.len(), 12);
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
