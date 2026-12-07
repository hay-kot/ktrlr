//! A session's agent as a conversation (`{ "view": "conversation", "props": { "session": id } }`), experimental behind
//! the `conversation` feature: messages, the agent's answers as Markdown, tool calls as rows that open to their input
//! and output, and Allow and Decline on a tool that asks. The agent stays its CLI (claude, codex or pi), run by the daemon in its structured
//! mode (`conversation.*` ops); this view only draws what the daemon holds and sends what the person writes.
//! "Open in terminal" hands the conversation back to the agent's terminal (`conversation.switch`).

use std::collections::HashSet;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, TextareaState};
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{color as c, z};
use crate::status::AgentStatus;
use crate::ui::{self, Button, ButtonKind, Icon, mono, sidebar_icons, tokens};

pub const VIEW: &str = "conversation";

/// Tool output lines drawn when a row is open. The daemon keeps 16 KiB of it.
const OUTPUT_LINES: usize = 40;

pub struct ConversationView {
    session: String,
    composer: Entity<TextareaState>,
    pending_send: bool,
    /// Tool rows the person opened.
    open: HashSet<String>,
    scroll: ScrollHandle,
    /// How many items the list showed last, so a new one scrolls the list to its end.
    shown: usize,
    /// The first `conversation.show`: the pane shows its note until the daemon answers.
    load: ui::Load<()>,
    /// The last failed call, shown above the composer until the next one.
    error: Option<String>,
    _watch: Task<()>,
    _composer: Subscription,
}

fn text(item: &Value, key: &str) -> String {
    item[key].as_str().unwrap_or_default().to_owned()
}

/// What a tool row says after the tool's name: the command, path or pattern it was given.
pub fn tool_summary(input: &Value) -> String {
    for key in ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"] {
        if let Some(value) = input[key].as_str().filter(|v| !v.trim().is_empty()) {
            return value.lines().next().unwrap_or_default().to_owned();
        }
    }
    String::new()
}

impl ConversationView {
    pub fn from_props(props: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = props["session"].as_str().unwrap_or_default().to_owned();
        let composer = cx.new(|cx| TextareaState::new(window, cx).placeholder("Write to the agent").auto_grow(2, 10));
        // Enter is a newline; Cmd+Enter (Ctrl+Enter off macOS) sends.
        let subscription = cx.subscribe(&composer, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = event {
                this.pending_send = true;
                cx.notify();
            }
        });
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| {
            if this.read_again() {
                this.load(cx);
            }
            cx.notify();
        });
        let mut view = ConversationView { session, composer, pending_send: false, open: HashSet::new(), scroll: ScrollHandle::new(), shown: 0, load: ui::Load::Loading, error: None, _watch: watch, _composer: subscription };
        view.load(cx);
        view
    }

    /// A failed first read tries again on the next news.
    fn read_again(&self) -> bool {
        matches!(self.load, ui::Load::Failed(_))
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.session.is_empty() {
            return;
        }
        self.load = ui::Load::Loading;
        let session = self.session.clone();
        cx.spawn(async move |this, cx| {
            let shown = cx.background_executor().spawn({ let session = session.clone(); async move { daemon::call("conversation.show", json!({ "session": session })) } }).await;
            let _ = this.update(cx, |this, cx| {
                this.load = ui::Load::from_result(shown.map(|reply| daemon::set_conversation(&session, reply)).map_err(|e| e.message));
                cx.notify();
            });
        })
        .detach();
    }

    /// Calls a `conversation.*` op off the main thread. A switch answers the whole conversation, the rest its view.
    fn call(&mut self, method: &'static str, mut params: Value, cx: &mut Context<Self>) {
        params["session"] = json!(self.session);
        let session = self.session.clone();
        cx.spawn(async move |this, cx| {
            let reply = cx.background_executor().spawn(async move { daemon::call(method, params) }).await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(reply) if method == "conversation.switch" => {
                        daemon::set_conversation(&session, reply);
                        this.error = None;
                    }
                    Ok(reply) => {
                        daemon::update_conversation_view(&session, reply);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.composer.read(cx);
        let message = crate::tasks_view::without_newline_before(&field.value(), field.cursor()).trim().to_owned();
        if message.is_empty() {
            return;
        }
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        self.call("conversation.send", json!({ "text": message }), cx);
    }

    pub fn switch(&mut self, view: &str, cx: &mut Context<Self>) {
        self.call("conversation.switch", json!({ "view": view }), cx);
    }

    fn render_item(&mut self, item: &Value, cx: &mut Context<Self>) -> AnyElement {
        let id = text(item, "id");
        match item["kind"].as_str().unwrap_or_default() {
            "user" => div()
                .flex()
                .justify_end()
                .child(div().max_w(relative(0.85)).px(z(12.0)).py(z(8.0)).rounded(z(tokens::radius::LG)).bg(c("row_step")).text_size(z(tokens::text::FIELD)).child(text(item, "text")))
                .into_any_element(),
            "assistant" => div().w_full().child(crate::markdown::Body::new(format!("conversation-answer-{id}"), text(item, "text")).long_form()).into_any_element(),
            "thinking" => div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).italic().child(text(item, "text")).into_any_element(),
            "tool" => self.render_tool(&id, &item["tool"], cx),
            _ => div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(text(item, "text")).into_any_element(),
        }
    }

    fn render_tool(&self, id: &str, tool: &Value, cx: &mut Context<Self>) -> AnyElement {
        let status = tool["status"].as_str().unwrap_or_default();
        let open = self.open.contains(id);
        let mark: AnyElement = match status {
            "running" => ui::status_mark(AgentStatus::Working, sidebar_icons::ROW_ICON),
            "asking" => ui::status_mark(AgentStatus::Blocked, sidebar_icons::ROW_ICON),
            "failed" | "denied" => ui::icon(Icon::Close, sidebar_icons::ROW_ICON, ui::danger()).into_any_element(),
            _ => ui::icon(Icon::Check, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
        };
        let toggle_id = id.to_owned();
        let header = div()
            .id(SharedString::from(format!("conversation-tool-{id}")))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(tokens::size::LIST_ROW))
            .px(z(8.0))
            .rounded(z(tokens::radius::MD))
            .cursor_pointer()
            .hover(|s| s.bg(c("row_step")))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.open.remove(&toggle_id) {
                    this.open.insert(toggle_id.clone());
                }
                cx.notify();
            }))
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")))
            .child(div().flex_none().font_family(mono()).text_size(z(tokens::text::DETAIL)).font_weight(FontWeight::MEDIUM).child(tool["name"].as_str().unwrap_or_default().to_owned()))
            .child(div().flex_1().min_w_0().truncate().font_family(mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(tool_summary(&tool["input"])))
            .child(div().flex_none().child(mark));
        let asking = (status == "asking").then(|| tool["request"].as_str().map(str::to_owned)).flatten();
        div()
            .flex()
            .flex_col()
            .gap(z(4.0))
            .child(header)
            .when_some(asking, |d, request| {
                let (allow, decline) = (request.clone(), request);
                let allow_view = cx.entity().downgrade();
                let decline_view = allow_view.clone();
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(8.0))
                        .pl(z(28.0))
                        .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("The agent asks to run this."))
                        .child(Button::new(SharedString::from(format!("conversation-decline-{id}")), "Decline", ButtonKind::Secondary).compact().on_click(move |_, _, cx| {
                            let _ = decline_view.update(cx, |this, cx| this.call("conversation.answer", json!({ "request": decline, "allow": false }), cx));
                        }))
                        .child(Button::new(SharedString::from(format!("conversation-allow-{id}")), "Allow", ButtonKind::Primary).compact().on_click(move |_, _, cx| {
                            let _ = allow_view.update(cx, |this, cx| this.call("conversation.answer", json!({ "request": allow, "allow": true }), cx));
                        })),
                )
            })
            .when(open, |d| {
                let input = serde_json::to_string_pretty(&tool["input"]).unwrap_or_default();
                let output = tool["output"].as_str().unwrap_or_default();
                let lines: Vec<&str> = output.lines().collect();
                let hidden = lines.len().saturating_sub(OUTPUT_LINES);
                let shown = lines[..lines.len() - hidden].join("\n");
                d.child(
                    div()
                        .ml(z(28.0))
                        .flex()
                        .flex_col()
                        .gap(z(6.0))
                        .p(z(8.0))
                        .rounded(z(tokens::radius::MD))
                        .border_1()
                        .border_color(c("border"))
                        .bg(c("code"))
                        .text_color(c("code_foreground"))
                        .font_family(mono())
                        .text_size(z(tokens::text::DETAIL))
                        .child(div().child(input))
                        .when(!shown.is_empty(), |d| d.child(div().pt(z(6.0)).border_t_1().border_color(c("border")).child(shown)))
                        .when(hidden > 0, |d| d.child(div().text_color(c("dim")).child(format!("{hidden} more lines"))))
                )
            })
            .into_any_element()
    }

    fn header(&self, view: &Value, cx: &mut Context<Self>) -> impl IntoElement {
        let name = daemon::with_sessions(|d| d.items.get(&self.session).and_then(|s| s["name"].as_str().map(str::to_owned))).unwrap_or_else(|| self.session.clone());
        let status = view["status"].as_str().unwrap_or("stopped");
        let in_conversation = view["view"] == "conversation";
        let working = matches!(status, "working" | "starting" | "blocked");
        let mark = AgentStatus::parse(if status == "starting" { "working" } else { status });
        let words = match (status, mark) {
            ("starting", _) => "Starting",
            (_, Some(mark)) => mark.label(),
            _ => "Not running",
        };
        ui::shell::bar()
            .child(ui::icon(Icon::Chat, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::MEDIUM).child(name))
            .child(div().flex().items_center().gap(z(6.0)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).when_some(mark, |d, m| d.child(ui::status_mark(m, sidebar_icons::ROW_ICON))).child(words))
            .child(div().flex_1())
            .child(Button::new("conversation-interrupt", "Interrupt", ButtonKind::Secondary).compact().disabled(!(in_conversation && working)).on_click(cx.listener(|this, _, _, cx| this.call("conversation.interrupt", json!({}), cx))))
            .child(Button::new("conversation-to-terminal", "Open in terminal", ButtonKind::Secondary).compact().disabled(!in_conversation || working).on_click(cx.listener(|this, _, _, cx| this.switch("terminal", cx))))
    }
}

impl Render for ConversationView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pending_send) {
            self.send(window, cx);
        }
        self.composer.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let held = daemon::with_conversation(&self.session, |c| c.cloned());
        let Some(conversation) = held else {
            let note = ui::load_note("conversation-load", &self.load, |_| false, "", ui::Place::Pane);
            return div().id("conversation-view").size_full().children(note).into_any_element();
        };
        let view = conversation.view.clone();
        let agent = view["agent"].as_str().unwrap_or_default();
        let body: AnyElement = if agent.is_empty() {
            ui::empty_state("No conversation view for this agent", Some("Only claude and pi sessions and codex coding sessions can show their agent as a conversation so far.".into())).into_any_element()
        } else if view["view"] != "conversation" {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(z(12.0))
                .child(ui::empty_state("The agent runs in its terminal", Some("Move it here to read the conversation as messages and answer its tool calls with buttons. It keeps the conversation either way.".into())).size_auto())
                .child(Button::new("conversation-to-here", "Move the agent here", ButtonKind::Primary).on_click(cx.listener(|this, _, _, cx| this.switch("conversation", cx))))
                .into_any_element()
        } else {
            if conversation.items.len() != self.shown {
                self.shown = conversation.items.len();
                self.scroll.scroll_to_bottom();
            }
            let items: Vec<AnyElement> = conversation.items.iter().map(|item| self.render_item(item, cx)).collect();
            div()
                .id("conversation-items")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().flex().flex_col().gap(z(12.0)).px(z(20.0)).py(z(16.0)).children(items))
                .into_any_element()
        };
        let error = self.error.clone().or_else(|| view["error"].as_str().map(str::to_owned));
        let can_write = view["view"] == "conversation" && !agent.is_empty();
        div()
            .id("conversation-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .child(self.header(&view, cx))
            .child(body)
            .when_some(error, |d, error| d.child(div().flex_none().px(z(20.0)).py(z(6.0)).text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(error)))
            .child(
                div()
                    .flex_none()
                    .px(z(20.0))
                    .pb(z(16.0))
                    .pt(z(8.0))
                    .when(!can_write, |d| d.opacity(tokens::fade::DISABLED))
                    .child(ui::text_area(&self.composer, if cfg!(target_os = "macos") { "Cmd+Enter to send" } else { "Ctrl+Enter to send" })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::tool_summary;
    use serde_json::json;

    #[test]
    fn a_tool_row_names_what_the_tool_was_given() {
        assert_eq!(tool_summary(&json!({"command": "cargo test\n--all", "description": "run tests"})), "cargo test");
        assert_eq!(tool_summary(&json!({"file_path": "/w/a.rs", "content": "x"})), "/w/a.rs");
        assert_eq!(tool_summary(&json!({"pattern": "fn main"})), "fn main");
        assert_eq!(tool_summary(&json!({"other": 1})), "");
    }
}
