//! The list: one Linear-style row per task, epics with their children under
//! them, and the detail docked on the right.

use crate::ui::tokens;
use std::collections::{BTreeMap, HashMap};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::query::Query;
use super::tree::{self, Header, Line, Row};
use super::{MenuFor, TasksView, blocked, machine_tag, mono, offline_reason, spans_machines, status_icon, text, tip};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, Tone, sidebar_icons};

const ROW: &str = "tasks-row";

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
                Line::Task(row) => Some(self.row(row, items.get(&row.id)?, items, many, cx)),
            }));
        let target = match &self.seed.note {
            Some(note) => format!("{} ({note})", super::composer_label(parent)),
            None => super::composer_label(parent),
        };
        let offline_parent = parent.and_then(offline_reason);
        let left = div().flex().flex_col().flex_1().min_w_0().h_full().child(list).child(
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

    fn row(&self, row: &Row, item: &Value, items: &BTreeMap<String, Value>, many: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = row.id.clone();
        // A task shown in two sections is two rows with one id: their elements and anchors are told apart by the line.
        let line = row.line_key();
        let offline = offline_reason(item);
        let status = text(item, "status").to_owned();
        let selected = self.selected.as_deref() == Some(id.as_str());
        let open = !self.collapsed.contains(&id);
        let outside_parent = row.outside_parent.as_deref().and_then(|parent| Some((parent.to_owned(), items.get(parent)?)));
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
        let row_box = ui::list_row(SharedString::from(format!("tasks-row-{line}")), ROW, tokens::size::LIST_ROW, selected);
        let at_cursor = self.by_keyboard.shows() && !selected && self.cursor.as_deref() == Some(line.as_str());
        (if at_cursor { ui::keyboard_focus(row_box) } else { row_box })
            .relative()
            // Indent and chevrons only: Hayden (t-u0z3xytq) didn't want guide lines in the Tasks list.
            .pl(z(ui::tree::FILES.indent(row.depth)))
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.clicked(id.clone(), cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, self.task_context_menu(id.clone(), cx))
            .child(fold)
            .child(div().w(z(96.0)).flex_none().overflow_hidden().whitespace_nowrap().text_size(z(tokens::text::BODY)).font_family(mono()).text_color(c("dim")).child(id.clone()))
            .child(status_button)
            .when(epic, |d| d.child(ui::icon(Icon::Layers, 15.0, c("accent"))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(z(tokens::text::FIELD))
                    .when(finished, |d| d.text_color(c("muted")))
                    .child(text(item, "title").to_owned()),
            )
            .when_some(outside_parent, |d, (parent, item)| {
                // Its parent is in another section: an outline chip names it, and a click goes there.
                let title = text(item, "title").to_owned();
                d.child(
                    ui::chip(title, (text(item, "type") == "epic").then_some(Icon::Layers), Tone::Outline)
                        .id(SharedString::from(format!("tasks-parent-{line}")))
                        .max_w(z(160.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.select(parent.clone(), cx);
                        })),
                )
            })
            .when_some(machine_tag(item, many), |d, machine| d.child(div().flex_none().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(machine.to_owned())))
            .when(row.total > 0, |d| d.child(div().flex_none().text_size(z(tokens::text::BODY)).font_family(mono()).text_color(c("dim")).child(format!("{}/{}", row.done, row.total))))
            .when(blocked(item, row.children), |d| d.child(ui::chip("Blocked", Some(Icon::Ban), Tone::Danger)))
            .children(super::session_chip(item, &self.sessions, &line))
            // The time and the row's actions share one slot: hovering swaps them, as in Hive.
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(z(52.0))
                    .h_full()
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
                    .child(div().absolute().inset_0().flex().items_center().justify_end().gap(z(2.0)).child(done_button).child(more_button)),
            )
            .when_some(offline, |d, why| d.opacity(tokens::fade::INACTIVE).tooltip(tip(why)))
    }
}
