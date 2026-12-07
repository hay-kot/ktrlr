//! What the tab area shows when there is nothing to show in it: a session with
//! no open tabs (its daemon state is `stopped`, or `active` with every tab
//! closed in this window), and no space at all. Both give a way to start a
//! terminal, so closing the last tab never leaves a person stuck.

use super::{AppWindow, c};
use crate::settings::{self, z};
use crate::ui::tokens;
use crate::ui::{Button, ButtonKind};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

/// The session row the person picked while it had no space, and what the
/// window showed then. Any later change of space or tab ends it.
pub(super) struct EmptySession {
    id: String,
    active: Option<String>,
    tab: Option<String>,
}

impl AppWindow {
    /// Picks a session that has no open tabs: its pane area shows `render_empty_session`.
    pub(super) fn show_empty_session(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.empty_session = Some(EmptySession {
            id,
            active: self.model.active.clone(),
            tab: self.model.active_tab().map(|t| t.id.clone()),
        });
        self.empty_focus.focus(window, cx);
        cx.notify();
    }

    /// The session whose empty view the pane area shows, if any.
    pub(super) fn shown_empty_session(&self) -> Option<String> {
        let shown = self.empty_session.as_ref()?;
        let unmoved = shown.active == self.model.active
            && shown.tab == self.model.active_tab().map(|t| t.id.clone());
        let opens = crate::daemon::with_sessions(|d| {
            d.items
                .get(&shown.id)
                .is_some_and(|s| matches!(s["state"].as_str(), Some("active" | "stopped")))
        });
        (unmoved && opens && self.model.space(&shown.id).is_none()).then(|| shown.id.clone())
    }

    /// `session.open`: starts one terminal in the session's checkout. The
    /// window adopts it by its labels, and `pending_space` shows its space.
    pub(super) fn session_open(
        &mut self,
        id: String,
        terminal: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let calls = self.session_calls.clone();
        let params = json!({ "session": id, "terminal": terminal });
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { calls.lifecycle("session.open", params) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    this.pending_space = Some((id, std::time::Instant::now()));
                    cx.notify();
                }
                Err(e) => {
                    let hint = if e.data.hint.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", e.data.hint)
                    };
                    this.command_error("session.open", &format!("{}{hint}", e.message), window, cx);
                }
            });
        })
        .detach();
    }

    /// The empty session view: who the session is, and what to start in it.
    pub(super) fn render_empty_session(
        &self,
        id: &str,
        radius: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item =
            crate::daemon::with_sessions(|d| d.items.get(id).cloned()).unwrap_or(Value::Null);
        let text = |key: &str| {
            item[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let name = text("name").unwrap_or_else(|| id.to_owned());
        let facts: Vec<String> = [text("repo"), text("branch"), text("machine")]
            .into_iter()
            .flatten()
            .collect();
        let stopped = item["state"] == "stopped";
        let session = id.to_owned();
        let button = |key: &str, label: &str, kind: ButtonKind| {
            Button::new(
                SharedString::from(format!("empty-session-{key}")),
                label.to_owned(),
                kind,
            )
        };
        // A chat's agent is its workspace's command, which only session.start starts.
        let offers = |command: &str| Self::kind_refusal(id, command).is_none();
        let (primary, label, args) = if offers("session.open:agent") {
            (
                "session.open",
                "Start agent",
                json!({ "id": session, "terminal": "agent" }),
            )
        } else {
            ("session.start", "Start", json!({ "id": session }))
        };
        let start = {
            let args = args.clone();
            button("agent", label, ButtonKind::Primary)
                .kbd("\u{21b5}")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run(primary, args.clone(), window, cx)
                }))
        };
        let terminal = {
            let session = session.clone();
            button("terminal", "New terminal", ButtonKind::Secondary).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.run(
                        "session.open",
                        json!({ "id": session, "terminal": "shell" }),
                        window,
                        cx,
                    )
                },
            ))
        };
        let tasks = {
            let session = session.clone();
            button("tasks", "Tasks", ButtonKind::Secondary).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.run("session.tasks", json!({ "id": session }), window, cx)
                },
            ))
        };
        let recycle = button("recycle", "Recycle", ButtonKind::Secondary).on_click(cx.listener(
            move |this, _, window, cx| {
                this.run("session.recycle", json!({ "id": session }), window, cx)
            },
        ));
        let (tasks, recycle) = (
            offers("session.tasks").then_some(tasks),
            offers("session.recycle").then_some(recycle),
        );
        let body = div()
            .id("empty-session")
            .track_focus(&self.empty_focus)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    this.run(primary, args.clone(), window, cx);
                }
            }))
            .w_full()
            .max_w(z(480.0))
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(z(8.0))
            .p(z(12.0))
            .text_center()
            .whitespace_normal()
            .child(
                div()
                    .text_size(z(tokens::text::HEADING))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c("foreground"))
                    .child(name),
            )
            .child(
                div()
                    .w_full()
                    .text_size(z(tokens::text::FIELD))
                    .text_color(c("muted"))
                    .child(facts.join("  \u{b7}  ")),
            )
            .child(
                div()
                    .w_full()
                    .text_size(z(tokens::text::FIELD))
                    .text_color(c("dim"))
                    .child(if stopped {
                        "Stopped: no terminals are running."
                    } else {
                        "No tabs are open."
                    }),
            )
            .child(
                div()
                    .mt(z(8.0))
                    .debug_selector(|| "empty-session-buttons".into())
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .child(start)
                    .child(terminal)
                    .children(tasks)
                    .when(recycle.is_some(), |row| row.child(div().w(z(8.0))))
                    .children(recycle),
            );
        empty_surface(radius).child(body).into_any_element()
    }

    /// The tab area with no space open: a hint, and a way to start a terminal.
    pub(super) fn render_no_space(
        &self,
        hint: String,
        radius: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let surface = c("surface");
        let opacity = settings::get().terminal_opacity;
        let new_terminal = Button::new("empty-new-terminal", "New terminal", ButtonKind::Primary)
            .on_click(
                cx.listener(|this, _, window, cx| this.run("tab.new", json!({}), window, cx)),
            );
        empty_surface(radius)
            .child(
                div()
                    .w_full()
                    .max_w(z(420.0))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(z(8.0))
                    .p(z(12.0))
                    .text_center()
                    .whitespace_normal()
                    .when(opacity < 1.0, |d| d.bg(surface).rounded(radius))
                    .child(
                        div()
                            .text_size(z(tokens::text::HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c("foreground"))
                            .child("No terminals open"),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(z(tokens::text::FIELD))
                            .text_color(c("muted"))
                            .child(hint),
                    )
                    .child(
                        div()
                            .mt(z(8.0))
                            .debug_selector(|| "empty-new-terminal".into())
                            .child(new_terminal),
                    ),
            )
            .into_any_element()
    }
}

fn empty_surface(radius: Pixels) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(c("surface").opacity(settings::get().terminal_opacity))
        .rounded(radius)
}
