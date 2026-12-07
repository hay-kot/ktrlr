//! The board: a column per status, cards most recently updated first, and
//! the detail as a panel beside it, as in the list.

use crate::ui::tokens;
use std::collections::{BTreeMap, HashMap};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::query::Query;
use super::tree;
use super::{
    MenuFor, TasksView, blocked, machine_tag, many_machines, mono, offline_reason, status_icon,
    status_label, text, tip,
};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, Tone};

/// The hover group of a card, whose "more" button shows only while the card is hovered.
const CARD: &str = "tasks-card";

/// The narrowest a column gets: past this the board scrolls sideways, so the detail panel never hides a column.
/// At 160 the four columns fit beside the panel's default width (42%) in a 1280 px window.
const COLUMN_MIN: f32 = 160.0;

/// Done alone can hold thousands of cards; past this a column says how many more.
const CARDS_PER_COLUMN: usize = 200;

impl TasksView {
    pub(super) fn board(
        &self,
        items: &BTreeMap<String, Value>,
        query: &Query,
        selected: Option<&Value>,
        progress: &HashMap<String, (usize, usize)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let columns = tree::columns(items, query);
        let many = many_machines(items, &super::linked_machines());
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
            .children(columns.into_iter().map(|column| {
                let total = column.ids.len();
                let cards: Vec<_> = column
                    .ids
                    .iter()
                    .take(CARDS_PER_COLUMN)
                    .filter_map(|id| Some(self.card(items.get(id)?, items, progress, many, cx)))
                    .collect();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(z(COLUMN_MIN))
                    .h_full()
                    .rounded(z(tokens::radius::XL))
                    .bg(c("chrome"))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(z(8.0))
                            .px(z(12.0))
                            .h(z(40.0))
                            .child(status_icon(column.status, 14.0))
                            .child(
                                div()
                                    .text_size(z(tokens::text::FIELD))
                                    .child(status_label(column.status)),
                            )
                            .child(
                                div()
                                    .text_size(z(tokens::text::BODY))
                                    .font_family(mono())
                                    .text_color(c("dim"))
                                    .child(total.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "tasks-column-{}",
                                column.status
                            )))
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .gap(z(8.0))
                            .px(z(8.0))
                            .pb(z(8.0))
                            .overflow_y_scroll()
                            .when(total == 0, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .justify_center()
                                        .py(z(18.0))
                                        .rounded(z(tokens::radius::LG))
                                        .border_1()
                                        .border_dashed()
                                        .border_color(c("border"))
                                        .text_size(z(tokens::text::BODY))
                                        .text_color(c("dim"))
                                        .child(format!(
                                            "No {} tasks",
                                            status_label(column.status).to_lowercase()
                                        )),
                                )
                            })
                            .children(cards)
                            .when(total > CARDS_PER_COLUMN, |d| {
                                d.child(
                                    div()
                                        .py(z(8.0))
                                        .text_center()
                                        .text_size(z(tokens::text::BODY))
                                        .text_color(c("dim"))
                                        .child(format!(
                                            "{} more; narrow the search to see them",
                                            total - CARDS_PER_COLUMN
                                        )),
                                )
                            }),
                    )
            }));
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(board)
            .when_some(selected, |d, item| {
                d.child(
                    self.detail_panel(cx)
                        .child(self.detail(item, items, progress, cx)),
                )
            })
    }

    fn card(
        &self,
        item: &Value,
        items: &BTreeMap<String, Value>,
        progress: &HashMap<String, (usize, usize)>,
        many: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = text(item, "id").to_owned();
        let offline = offline_reason(item);
        let selected = self.selected.as_deref() == Some(id.as_str());
        let epic = text(item, "type") == "epic";
        let parent = items.get(text(item, "parent_id"));
        let children = progress.get(&id).copied();
        let mut chips: Vec<Div> = Vec::new();
        if epic {
            let label = children.map_or_else(
                || "Epic".to_owned(),
                |(done, total)| format!("Epic \u{00b7} {done}/{total}"),
            );
            chips.push(ui::chip(label, Some(Icon::Layers), Tone::Accent));
        }
        if let Some(parent) = parent {
            chips.push(ui::chip(
                text(parent, "title").to_owned(),
                Some(Icon::Layers),
                Tone::Outline,
            ));
        }
        if blocked(item, children.map_or(0, |(_, t)| t)) {
            chips.push(ui::chip("Blocked", Some(Icon::Ban), Tone::Danger));
        }
        let more_button = {
            let id = id.clone();
            let anchor = format!("card-more-{id}");
            ui::hover_only(
                ui::icon_button(
                    SharedString::from(format!("tasks-card-more-{id}")),
                    Icon::More,
                    false,
                )
                .relative()
                .child(self.anchors.track(anchor.clone())),
                CARD,
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.open_menu(
                    MenuFor::Actions(id.clone()),
                    &anchor,
                    event.position(),
                    window,
                    cx,
                );
            }))
        };
        div()
            .id(SharedString::from(format!("tasks-card-{id}")))
            .group(CARD)
            .on_mouse_down(
                MouseButton::Right,
                self.task_context_menu(id.to_string(), cx),
            )
            .flex()
            .flex_col()
            .flex_none()
            .gap(z(6.0))
            .p(z(12.0))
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
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .child(
                        div()
                            .flex()
                            .gap(z(8.0))
                            .child(div().font_family(mono()).child(id.clone()))
                            .children(machine_tag(item, many).map(|m| div().child(m.to_owned()))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(z(4.0))
                            .child(ui::ago(text(item, "updated_at")))
                            .child(more_button),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(z(8.0))
                    .child(
                        div()
                            .pt(z(2.0))
                            .child(status_icon(text(item, "status"), 14.0)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(z(tokens::text::FIELD))
                            .line_height(z(19.0))
                            .child(text(item, "title").to_owned()),
                    ),
            )
            .when(
                !chips.is_empty() || !text(item, "session_id").is_empty(),
                |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(z(6.0))
                            .children(chips)
                            .children(super::session_chip(item, &self.sessions)),
                    )
                },
            )
            .when_some(offline, |d, why| {
                d.opacity(tokens::fade::INACTIVE).tooltip(tip(why))
            })
    }
}
