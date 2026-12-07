//! One task in full: where it sits, its status, its description and the
//! activity under it. Docked beside the list, or slid over the board.

use crate::ui::tokens;
use std::collections::{BTreeMap, HashMap};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::tree;
use super::{
    MenuFor, TasksView, blocked, machine_tag, many_machines, mono, offline_reason, status_icon,
    status_label, text, tip,
};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, Tone};

fn section(label: &'static str) -> Div {
    div()
        .text_size(z(tokens::text::BODY))
        .text_color(c("muted"))
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

// 21 and 20 px at the 13 pt the Tasks Markdown had before it had its own size.
const DESC_LINE_HEIGHT: f32 = 21.0 / 13.0;
const COMMENT_LINE_HEIGHT: f32 = 20.0 / 13.0;

fn markdown_size() -> f32 {
    crate::markdown::reader::settings_for(crate::markdown::reader::Surface::Tasks).text_size
}

fn markdown(id: String, source: &str) -> crate::markdown::Body {
    crate::markdown::Body::new(id, source)
}

impl TasksView {
    pub(super) fn detail(
        &self,
        item: &Value,
        items: &BTreeMap<String, Value>,
        progress: &HashMap<String, (usize, usize)>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = text(item, "id").to_owned();
        let offline = offline_reason(item);
        let machine =
            machine_tag(item, many_machines(items, &super::linked_machines())).map(str::to_owned);
        let status = text(item, "status").to_owned();
        let epic = text(item, "type") == "epic";
        let desc = text(item, "desc");
        let parent = items.get(text(item, "parent_id"));
        let children: Vec<&Value> = {
            let mut kids: Vec<&Value> = items
                .values()
                .filter(|i| text(i, "parent_id") == id)
                .collect();
            kids.sort_by_key(|k| text(k, "created_at"));
            kids
        };
        let comments = self
            .detail
            .as_ref()
            .filter(|d| d.id == id)
            .map(|d| d.comments.clone())
            .unwrap_or_default();
        let tags = crate::session_tags::tags_of(&item["tags"]);
        let props = item["props"]
            .as_object()
            .filter(|p| !p.is_empty())
            .map(|p| serde_json::to_string_pretty(p).unwrap_or_default());
        let status_open = self
            .menu
            .as_ref()
            .is_some_and(|m| m.kind == MenuFor::Status(id.clone()));

        let breadcrumb = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(z(6.0))
            .text_size(z(tokens::text::BODY))
            .text_color(c("muted"))
            .child(div().flex_none().child(if text(item, "repo").is_empty() {
                "Tasks".to_owned()
            } else {
                text(item, "repo").to_owned()
            }))
            .when_some(parent, |d, parent| {
                let parent_id = text(parent, "id").to_owned();
                d.child(ui::icon(Icon::ChevronRight, 11.0, c("dim"))).child(
                    div()
                        .id("tasks-detail-parent")
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(z(5.0))
                        .cursor_pointer()
                        .hover(|s| s.text_color(c("foreground")))
                        .child(ui::icon(Icon::Layers, 12.0, ui::warm()))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(text(parent, "title").to_owned()),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select(parent_id.clone(), cx)),
                        ),
                )
            });
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .px(z(20.0))
            .h(z(crate::ui::shell::BAR))
            .border_b_1()
            .border_color(c("border"))
            .child(breadcrumb)
            .when_some(machine, |d, machine| {
                d.child(
                    div()
                        .id("tasks-detail-machine")
                        .flex_none()
                        .text_size(z(tokens::text::BODY))
                        .text_color(c("dim"))
                        .child(machine)
                        .when_some(offline.clone(), |d, why| d.tooltip(tip(why))),
                )
            })
            .child(
                div()
                    .text_size(z(tokens::text::BODY))
                    .font_family(mono())
                    .text_color(c("dim"))
                    .child(id.clone()),
            )
            .child({
                let id = id.clone();
                ui::icon_button("tasks-detail-copy", Icon::Copy, false).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(id.clone()))
                })
            })
            .child({
                let id = id.clone();
                ui::icon_button("tasks-detail-more", Icon::More, false)
                    .relative()
                    .child(self.anchors.track("detail-more"))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.open_menu(
                            MenuFor::Actions(id.clone()),
                            "detail-more",
                            event.position(),
                            window,
                            cx,
                        )
                    }))
            })
            .child(
                ui::icon_button("tasks-detail-close", Icon::Close, false)
                    .on_click(cx.listener(|this, _, _, cx| this.deselect(cx))),
            );

        let status_picker = {
            let id = id.clone();
            let control = ui::control("tasks-detail-status", status_open)
                .relative()
                .child(self.anchors.track("detail-status"))
                .min_w(z(150.0))
                .child(status_icon(&status, 14.0))
                .child(div().flex_1().child(status_label(&status)))
                .child(ui::icon(Icon::ChevronDown, 12.0, c("dim")));
            match &offline {
                Some(why) => control
                    .cursor_default()
                    .opacity(tokens::fade::DISABLED)
                    .tooltip(tip(why.clone())),
                None => {
                    control.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.open_menu(
                            MenuFor::Status(id.clone()),
                            "detail-status",
                            event.position(),
                            window,
                            cx,
                        )
                    }))
                }
            }
        };
        let facts = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(z(8.0))
            .child(status_picker)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(6.0))
                    .h(z(28.0))
                    .px(z(9.0))
                    .rounded(z(tokens::radius::CONTROL))
                    .border_1()
                    .border_color(c("border"))
                    .text_size(z(tokens::text::BODY))
                    .child(if epic {
                        ui::icon(Icon::Layers, 13.0, ui::warm())
                    } else {
                        ui::icon(Icon::StatusOpen, 13.0, c("muted"))
                    })
                    .child(if epic { "Epic" } else { "Task" }),
            )
            .children(super::session_chip(item, &self.sessions))
            .when(blocked(item, children.len()), |d| {
                d.child(ui::chip("Blocked", Some(Icon::Ban), Tone::Danger))
            })
            .children(tags.into_iter().map(|t| ui::chip(t, None, Tone::Neutral)));

        let stamps = div()
            .flex()
            .gap(z(6.0))
            .text_size(z(tokens::text::BODY))
            .text_color(c("dim"))
            .child(format!(
                "Created {}",
                ui::ago_long(text(item, "created_at"))
            ))
            .child("\u{00b7}")
            .child(format!(
                "Updated {}",
                ui::ago_long(text(item, "updated_at"))
            ));

        let description = div()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .child(section("Description"))
            .child(if desc.trim().is_empty() {
                div()
                    .text_size(z(tokens::text::FIELD))
                    .text_color(c("dim"))
                    .child("No description.")
                    .into_any_element()
            } else {
                div()
                    .text_size(z(markdown_size()))
                    .line_height(relative(DESC_LINE_HEIGHT))
                    .text_color(c("foreground"))
                    .child(markdown(format!("tasks-desc-{id}"), desc))
                    .into_any_element()
            });

        let subtasks = (!children.is_empty()).then(|| {
            let (done, total) = progress.get(&id).copied().unwrap_or_default();
            div()
                .flex()
                .flex_col()
                .gap(z(6.0))
                .child(
                    div().flex().gap(z(8.0)).child(section("Sub-tasks")).child(
                        div()
                            .text_size(z(tokens::text::BODY))
                            .font_family(mono())
                            .text_color(c("dim"))
                            .child(format!("{done}/{total}")),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .rounded(z(tokens::radius::LG))
                        .border_1()
                        .border_color(c("border"))
                        .overflow_hidden()
                        .children(children.iter().map(|kid| {
                            let kid_id = text(kid, "id").to_owned();
                            div()
                                .id(SharedString::from(format!("tasks-detail-child-{kid_id}")))
                                .flex()
                                .items_center()
                                .gap(z(8.0))
                                .h(z(32.0))
                                .px(z(10.0))
                                .border_b_1()
                                .border_color(c("border"))
                                .cursor_pointer()
                                .hover(|s| s.bg(c("hover")))
                                .child(status_icon(text(kid, "status"), 13.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(z(tokens::text::FIELD))
                                        .text_color(if tree::finished(text(kid, "status")) {
                                            c("muted")
                                        } else {
                                            c("foreground")
                                        })
                                        .child(text(kid, "title").to_owned()),
                                )
                                .child(
                                    div()
                                        .text_size(z(tokens::text::DETAIL))
                                        .font_family(mono())
                                        .text_color(c("dim"))
                                        .child(kid_id.clone()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select(kid_id.clone(), cx)
                                }))
                        })),
                )
        });

        let activity = div()
            .flex()
            .flex_col()
            .gap(z(10.0))
            .child(section("Activity"))
            .when(comments.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(z(tokens::text::FIELD))
                        .text_color(c("dim"))
                        .child("No activity yet."),
                )
            })
            .children(comments.iter().enumerate().map(|(n, comment)| {
                let last = n + 1 == comments.len();
                div()
                    .flex()
                    .gap(z(12.0))
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(z(9.0))
                            .child(
                                div()
                                    .absolute()
                                    .top(z(6.0))
                                    .left(z(1.0))
                                    .size(z(7.0))
                                    .rounded_full()
                                    .bg(c("ring")),
                            )
                            .when(!last, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(z(16.0))
                                        .bottom(z(-14.0))
                                        .left(z(4.0))
                                        .w(px(1.0))
                                        .bg(c("border")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(z(6.0))
                            .child(
                                div()
                                    .text_size(z(tokens::text::BODY))
                                    .text_color(c("dim"))
                                    .child(ui::ago_long(text(comment, "created_at"))),
                            )
                            .child(
                                div()
                                    .px(z(14.0))
                                    .py(z(10.0))
                                    .rounded(z(tokens::radius::LG))
                                    .border_1()
                                    .border_color(c("border"))
                                    .bg(c("surface"))
                                    .text_size(z(markdown_size()))
                                    .line_height(relative(COMMENT_LINE_HEIGHT))
                                    .child(
                                        markdown(
                                            format!("tasks-comment-{}", text(comment, "id")),
                                            text(comment, "message"),
                                        )
                                        .hard_breaks(true),
                                    ),
                            ),
                    )
            }))
            .child(
                div()
                    .id("tasks-comment-box")
                    .mt(z(4.0))
                    .when_some(offline.clone(), |d, why| {
                        d.opacity(tokens::fade::INACTIVE).tooltip(tip(why))
                    })
                    .child(ui::text_area(
                        &self.new_comment,
                        if cfg!(target_os = "macos") {
                            "Cmd+Enter to post"
                        } else {
                            "Ctrl+Enter to post"
                        },
                    )),
            );

        div()
            .id("tasks-detail")
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(
                div()
                    .id("tasks-detail-body")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(z(20.0))
                    .px(z(20.0))
                    .py(z(20.0))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(z(12.0))
                            .child(
                                div()
                                    .text_size(z(tokens::text::HEADING))
                                    .line_height(z(26.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(text(item, "title").to_owned()),
                            )
                            .child(facts)
                            .child(stamps),
                    )
                    .child(description)
                    .children(subtasks)
                    .when_some(props, |d, props| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(z(8.0))
                                .child(section("Props"))
                                .child(
                                    div()
                                        .p(z(10.0))
                                        .rounded(z(tokens::radius::LG))
                                        .bg(c("raised"))
                                        .text_size(z(tokens::text::BODY))
                                        .font_family(mono())
                                        .text_color(c("muted"))
                                        .child(props),
                                ),
                        )
                    })
                    .child(activity),
            )
    }
}
