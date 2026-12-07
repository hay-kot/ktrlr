//! A session's agent as a conversation (`{ "view": "conversation", "props": { "session": id } }`), experimental behind
//! the `conversation` feature: messages, the agent's answers as Markdown, tool calls as rows that open to their input
//! and output, and Allow and Decline on a tool that asks. The agent stays its CLI (claude, codex or pi), run by the daemon in its structured
//! mode (`conversation.*` ops); this view only draws what the daemon holds and sends what the person writes.
//! The pane's right-click menu switches it with the agent's terminal in place (`conversation.switch`).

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

/// What the view asks the window to do: the window owns the pane, so it switches it back to the terminal.
pub enum ConversationViewEvent {
    ToTerminal,
}

impl EventEmitter<ConversationViewEvent> for ConversationView {}

/// Tool output lines drawn when a row is open. The daemon keeps 16 KiB of it.
const OUTPUT_LINES: usize = 40;

pub struct ConversationView {
    session: String,
    composer: Entity<TextareaState>,
    pending_send: bool,
    /// Tool rows the person opened.
    open: HashSet<String>,
    /// Lays out only the items in view, so a long conversation costs what the pane shows. It follows the end while
    /// the person has not scrolled up.
    list: ListState,
    /// The held conversation's `revision` the list matches, and each item's, so a change remeasures only what moved.
    seen_revision: u64,
    seen_items: Vec<u64>,
    /// The session's name the header drew: a rename is news for this view, other sessions' changes are not.
    seen_name: Option<String>,
    /// Items that arrived while the person read further up; the jump button shows a dot for them.
    unseen: usize,
    /// Whether the last draw showed the jump button, so a scroll redraws the cached pane only when it should change.
    jump_shown: std::rc::Rc<std::cell::Cell<bool>>,
    /// The first `conversation.show`: the pane shows its note until the daemon answers.
    load: ui::Load<()>,
    /// The last failed call, shown above the composer until the next one.
    error: Option<String>,
    _watch: Task<()>,
    _composer: Subscription,
    _keys: Subscription,
}

fn text(item: &Value, key: &str) -> String {
    item[key].as_str().unwrap_or_default().to_owned()
}

/// What a tool row says after the tool's name: the command, path or pattern it was given.
pub fn tool_summary(input: &Value) -> String {
    for key in [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ] {
        if let Some(value) = input[key].as_str().filter(|v| !v.trim().is_empty()) {
            return value.lines().next().unwrap_or_default().to_owned();
        }
    }
    String::new()
}

impl ConversationView {
    pub fn from_props(props: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = props["session"].as_str().unwrap_or_default().to_owned();
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Write to the agent")
                .auto_grow(2, 10)
        });
        // Enter is a newline; Cmd+Enter (Ctrl+Enter off macOS) sends.
        let subscription = cx.subscribe(&composer, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter {
                secondary: true, ..
            } = event
            {
                this.pending_send = true;
                cx.notify();
            }
        });
        // The pane is drawn cached: it draws again only when its own conversation or its session's name moved.
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| {
            if this.read_again() {
                this.load(cx);
            }
            if this.sync_list() | this.sync_name() {
                cx.notify();
            }
        });
        let composer_focus = composer.read(cx).focus_handle(cx);
        let this = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes({
            move |event, window, cx| {
                if !composer_focus.is_focused(window) {
                    return;
                }
                let Some(this) = this.upgrade() else { return };
                let session = this.read(cx).session.clone();
                if daemon::with_conversation(&session, |c| {
                    c.is_some_and(|c| interrupts_on(&event.keystroke, &c.view))
                }) {
                    this.update(cx, |this, cx| this.interrupt(cx));
                    cx.stop_propagation();
                }
            }
        });
        let list = ListState::new(0, ListAlignment::Top, px(1000.0));
        list.set_follow_mode(FollowMode::Tail);
        let jump_shown = std::rc::Rc::new(std::cell::Cell::new(false));
        // The pane is drawn cached, so a scroll redraws it only when the jump button may come or go. The handler runs
        // while the list holds its state: it reads the event, never the list.
        list.set_scroll_handler({
            let (this, shown) = (cx.entity().downgrade(), std::rc::Rc::clone(&jump_shown));
            move |event, _, cx| {
                let at_end = event.visible_range.end >= event.count;
                if shown.get() == event.is_following_tail || (shown.get() && at_end) {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            }
        });
        let mut view = ConversationView {
            session,
            composer,
            pending_send: false,
            open: HashSet::new(),
            list,
            seen_revision: 0,
            seen_items: Vec::new(),
            seen_name: None,
            unseen: 0,
            jump_shown,
            load: ui::Load::Loading,
            error: None,
            _watch: watch,
            _composer: subscription,
            _keys: keys,
        };
        view.load(cx);
        view
    }

    /// Brings the list up to the held conversation: new items are added, changed ones remeasured, and a conversation
    /// read again from the start replaces them all. Whether anything moved.
    fn sync_list(&mut self) -> bool {
        let Some((revision, items)) = daemon::with_conversation(&self.session, |c| {
            c.filter(|c| c.revision != self.seen_revision)
                .map(|c| (c.revision, c.item_revisions.clone()))
        }) else {
            return false;
        };
        let old = self.seen_items.len();
        if items.len() < old {
            self.list.reset(items.len());
        } else {
            let changed = || {
                items
                    .iter()
                    .zip(&self.seen_items)
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .map(|(ix, _)| ix)
            };
            // One range: each remeasure rebuilds the list's tree, and a stream changes only the last items anyway.
            if let (Some(first), Some(last)) = (changed().next(), changed().last()) {
                self.list.remeasure_items(first..last + 1);
            }
            if items.len() > old {
                self.list.splice(old..old, items.len() - old);
                if !self.list.is_following_tail() && old > 0 {
                    self.unseen += items.len() - old;
                }
            }
        }
        self.seen_revision = revision;
        self.seen_items = items;
        true
    }

    fn sync_name(&mut self) -> bool {
        let name = daemon::with_sessions(|d| {
            d.items
                .get(&self.session)
                .and_then(|s| s["name"].as_str().map(str::to_owned))
        });
        let moved = name != self.seen_name;
        self.seen_name = name;
        moved
    }

    /// The list's item at `ix`, read from the held conversation: one item, not the whole conversation, per draw.
    fn render_item_at(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) =
            daemon::with_conversation(&self.session, |c| c.and_then(|c| c.items.get(ix).cloned()))
        else {
            return div().into_any_element();
        };
        div()
            .px(z(20.0))
            .pb(z(12.0))
            .when(ix == 0, |d| d.pt(z(16.0)))
            .child(self.render_item(&item, cx))
            .into_any_element()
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
            let shown = cx
                .background_executor()
                .spawn({
                    let session = session.clone();
                    async move { daemon::call("conversation.show", json!({ "session": session })) }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.load = ui::Load::from_result(
                    shown
                        .map(|reply| daemon::set_conversation(&session, reply))
                        .map_err(|e| e.message),
                );
                this.sync_list();
                cx.notify();
            });
        })
        .detach();
    }

    /// Calls a `conversation.*` op off the main thread; it answers the conversation's view.
    fn call(&mut self, method: &'static str, mut params: Value, cx: &mut Context<Self>) {
        params["session"] = json!(self.session);
        let session = self.session.clone();
        cx.spawn(async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move { daemon::call(method, params) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(reply) => {
                        daemon::update_conversation_view(&session, reply);
                        this.sync_list();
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
        let message = crate::tasks_view::without_newline_before(&field.value(), field.cursor())
            .trim()
            .to_owned();
        if message.is_empty() {
            return;
        }
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.call("conversation.send", json!({ "text": message }), cx);
    }

    fn render_item(&mut self, item: &Value, cx: &mut Context<Self>) -> AnyElement {
        let id = text(item, "id");
        match item["kind"].as_str().unwrap_or_default() {
            "user" => div()
                .flex()
                .justify_end()
                .child(
                    div()
                        .max_w(relative(0.85))
                        .px(z(12.0))
                        .py(z(8.0))
                        .rounded(z(tokens::radius::LG))
                        .bg(c("row_step"))
                        .text_size(z(tokens::text::FIELD))
                        .child(text(item, "text")),
                )
                .into_any_element(),
            "assistant" => div()
                .w_full()
                .child(
                    crate::markdown::Body::new(
                        format!("conversation-answer-{id}"),
                        text(item, "text"),
                    )
                    .long_form(crate::markdown::reader::settings_for(
                        crate::markdown::reader::Surface::Conversation,
                    )),
                )
                .into_any_element(),
            "thinking" => {
                let thought = text(item, "text");
                let thought = if thought.trim().is_empty() && item["streaming"] == true {
                    "Thinking\u{2026}".to_owned()
                } else {
                    thought
                };
                div()
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .italic()
                    .child(thought)
                    .into_any_element()
            }
            "tool" => self.render_tool(&id, &item["tool"], cx),
            _ => div()
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .child(text(item, "text"))
                .into_any_element(),
        }
    }

    fn render_tool(&self, id: &str, tool: &Value, cx: &mut Context<Self>) -> AnyElement {
        let status = tool["status"].as_str().unwrap_or_default();
        let open = self.open.contains(id);
        let mark: AnyElement = match status {
            "running" => ui::status_mark(AgentStatus::Working, sidebar_icons::ROW_ICON),
            "asking" => ui::status_mark(AgentStatus::Blocked, sidebar_icons::ROW_ICON),
            "failed" | "denied" => {
                ui::icon(Icon::Close, sidebar_icons::ROW_ICON, ui::danger()).into_any_element()
            }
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
            .child(ui::icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                sidebar_icons::CHEVRON,
                c("dim"),
            ))
            .child(
                div()
                    .flex_none()
                    .font_family(mono())
                    .text_size(z(tokens::text::DETAIL))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tool["name"].as_str().unwrap_or_default().to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono())
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .child(tool_summary(&tool["input"])),
            )
            .child(div().flex_none().child(mark));
        let asking = (status == "asking")
            .then(|| tool["request"].as_str().map(str::to_owned))
            .flatten();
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
                        .child(
                            div()
                                .text_size(z(tokens::text::DETAIL))
                                .text_color(c("dim"))
                                .child("The agent asks to run this."),
                        )
                        .child(
                            Button::new(
                                SharedString::from(format!("conversation-decline-{id}")),
                                "Decline",
                                ButtonKind::Secondary,
                            )
                            .compact()
                            .on_click(move |_, _, cx| {
                                let _ = decline_view.update(cx, |this, cx| {
                                    this.call(
                                        "conversation.answer",
                                        json!({ "request": decline, "allow": false }),
                                        cx,
                                    )
                                });
                            }),
                        )
                        .child(
                            Button::new(
                                SharedString::from(format!("conversation-allow-{id}")),
                                "Allow",
                                ButtonKind::Primary,
                            )
                            .compact()
                            .on_click(move |_, _, cx| {
                                let _ = allow_view.update(cx, |this, cx| {
                                    this.call(
                                        "conversation.answer",
                                        json!({ "request": allow, "allow": true }),
                                        cx,
                                    )
                                });
                            }),
                        ),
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
                        .when(!shown.is_empty(), |d| {
                            d.child(
                                div()
                                    .pt(z(6.0))
                                    .border_t_1()
                                    .border_color(c("border"))
                                    .child(shown),
                            )
                        })
                        .when(hidden > 0, |d| {
                            d.child(
                                div()
                                    .text_color(c("dim"))
                                    .child(format!("{hidden} more lines")),
                            )
                        }),
                )
            })
            .into_any_element()
    }

    fn header(&self, view: &Value, cx: &mut Context<Self>) -> impl IntoElement {
        let name = daemon::with_sessions(|d| {
            d.items
                .get(&self.session)
                .and_then(|s| s["name"].as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| self.session.clone());
        let status = view["status"].as_str().unwrap_or("stopped");
        let can_interrupt = interruptible(view);
        let mark = AgentStatus::parse(if status == "starting" {
            "working"
        } else {
            status
        });
        let words = match (status, mark) {
            ("starting", _) => "Starting",
            (_, Some(mark)) => mark.label(),
            _ => "Not running",
        };
        let interrupt_tip = if can_interrupt {
            "Interrupt (Esc)"
        } else {
            "Interrupt: the agent isn't working"
        };
        ui::shell::bar()
            .child(ui::icon(Icon::Chat, sidebar_icons::ROW_ICON, c("dim")))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(z(tokens::text::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(6.0))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .when_some(mark, |d, m| {
                        d.child(ui::status_mark(m, sidebar_icons::ROW_ICON))
                    })
                    .child(words)
                    .when_some(view["turn_started_at"].as_u64(), |d, start| {
                        d.child(turn_clock("conversation-header-clock", start))
                    }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(2.0))
                    .child(
                        sidebar_icons::header_button("conversation-interrupt", Icon::Stop)
                            .tooltip(ui::tip(interrupt_tip))
                            .when(!can_interrupt, |d| {
                                d.opacity(tokens::fade::DISABLED).cursor_default()
                            })
                            .when(can_interrupt, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| this.interrupt(cx)))
                            }),
                    )
                    // Always enabled: the way back must work even when the agent's status is stuck; the window asks before it cuts a turn off.
                    .child(
                        sidebar_icons::header_button("conversation-to-terminal", Icon::Terminal)
                            .tooltip(ui::tip("Terminal View"))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ConversationViewEvent::ToTerminal)
                            })),
                    ),
            )
    }

    fn interrupt(&mut self, cx: &mut Context<Self>) {
        self.call("conversation.interrupt", json!({}), cx);
    }

    /// The live line under the transcript: what the agent does now, how long the turn has run, and Stop. It keeps its
    /// height when no turn runs, so the transcript never jumps when one starts or ends.
    fn live_line(&self, view: &Value, cx: &mut Context<Self>) -> impl IntoElement {
        let line = div()
            .id("conversation-live")
            .flex_none()
            .h(z(tokens::size::LIST_ROW))
            .px(z(20.0))
            .flex()
            .items_center()
            .gap(z(8.0))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("muted"));
        let Some(words) = view["activity"].as_str().map(str::to_owned) else {
            return line;
        };
        let mark = if view["status"] == "blocked" {
            AgentStatus::Blocked
        } else {
            AgentStatus::Working
        };
        line.child(ui::status_mark(mark, sidebar_icons::ROW_ICON))
            .child(div().min_w_0().truncate().child(words))
            .when_some(view["turn_started_at"].as_u64(), |d, start| {
                d.child(turn_clock("conversation-live-clock", start))
            })
            .child(div().flex_1())
            .when(interruptible(view), |d| {
                d.child(
                    div()
                        .id("conversation-live-stop")
                        .flex_none()
                        .px(z(6.0))
                        .rounded(z(tokens::radius::CONTROL_SM))
                        .text_color(c("dim"))
                        .cursor_pointer()
                        .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                        .tooltip(ui::tip("Interrupt the turn (Esc)"))
                        .child("Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
                )
            })
    }

    /// The round button that scrolls back to the latest message, over the transcript's bottom edge while the person
    /// reads further up, with a dot for messages that arrived meanwhile.
    fn jump_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let shown = !self.list.is_following_tail() && self.list.is_scrolled_to_end() == Some(false);
        self.jump_shown.set(shown);
        if !shown {
            return None;
        }
        let size = z(ui::shell::BUTTON);
        Some(
            div()
                .absolute()
                .bottom(z(12.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("conversation-jump")
                        .relative()
                        .size(size)
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(c("popover"))
                        .border_1()
                        .border_color(c("border"))
                        .shadow(vec![BoxShadow {
                            color: c("shadow"),
                            offset: point(px(0.0), px(2.0)),
                            blur_radius: px(8.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .cursor_pointer()
                        .hover(|s| s.bg(c("hover")))
                        .tooltip(ui::tip("Jump to the latest"))
                        .child(ui::icon(
                            Icon::ArrowDown,
                            sidebar_icons::HEADER_ICON,
                            c("foreground"),
                        ))
                        .when(self.unseen > 0, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(z(-2.0))
                                    .right(z(-2.0))
                                    .size(z(8.0))
                                    .rounded_full()
                                    .bg(c("accent")),
                            )
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.list.set_follow_mode(FollowMode::Tail);
                            this.unseen = 0;
                            cx.notify();
                        })),
                ),
        )
    }
}

/// A turn's elapsed time, counted from the daemon's start instant. The animation redraws it once a second; the view
/// keeps no timer.
fn turn_clock(id: &'static str, started_at: u64) -> impl IntoElement {
    let started_at = i64::try_from(started_at).unwrap_or(i64::MAX);
    div().flex_none().text_color(c("dim")).with_animation(
        id,
        Animation::new(std::time::Duration::from_secs(1))
            .repeat()
            .with_max_fps(1.0),
        move |d, _| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |n| i64::try_from(n.as_millis()).unwrap_or(i64::MAX));
            d.child(ui::time::running(now.saturating_sub(started_at)))
        },
    )
}

/// Whether the agent in `view` (a `conversation.show` answer) has a turn to interrupt.
fn interruptible(view: &Value) -> bool {
    view["view"] == "conversation"
        && matches!(
            view["status"].as_str(),
            Some("working" | "starting" | "blocked")
        )
}

/// Esc in the composer interrupts a working agent, as it does in the agent's own terminal.
fn interrupts_on(keystroke: &Keystroke, view: &Value) -> bool {
    keystroke.key == "escape" && !keystroke.modifiers.modified() && interruptible(view)
}

impl Render for ConversationView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pending_send) {
            self.send(window, cx);
        }
        self.composer
            .update(cx, |s, _| s.set_editor_style(ui::input_style()));
        self.sync_list();
        let Some(view) = daemon::with_conversation(&self.session, |c| c.map(|c| c.view.clone()))
        else {
            let note = ui::load_note(
                "conversation-load",
                &self.load,
                |_| false,
                "",
                ui::Place::Pane,
            );
            return div()
                .id("conversation-view")
                .size_full()
                .children(note)
                .into_any_element();
        };
        let agent = view["agent"].as_str().unwrap_or_default();
        let body: AnyElement = if agent.is_empty() {
            ui::empty_state("No conversation view for this agent", Some("Only claude and pi sessions and codex coding sessions can show their agent as a conversation so far.".into())).into_any_element()
        } else if view["view"] != "conversation" {
            ui::empty_state(
                "The agent is going back to its terminal",
                Some("This pane shows it as soon as it runs again.".into()),
            )
            .into_any_element()
        } else {
            if self.list.is_following_tail() {
                self.unseen = 0;
            }
            div()
                .id("conversation-items")
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    list(
                        self.list.clone(),
                        cx.processor(|this, ix, _, cx| this.render_item_at(ix, cx)),
                    )
                    .size_full(),
                )
                .children(self.jump_button(cx))
                .into_any_element()
        };
        let error = self
            .error
            .clone()
            .or_else(|| view["error"].as_str().map(str::to_owned));
        let can_write = view["view"] == "conversation" && !agent.is_empty();
        div()
            .id("conversation-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .child(self.header(&view, cx))
            .child(body)
            .child(self.live_line(&view, cx))
            .when_some(error, |d, error| {
                d.child(
                    div()
                        .flex_none()
                        .px(z(20.0))
                        .py(z(6.0))
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(ui::danger())
                        .child(error),
                )
            })
            .child(
                div()
                    .flex_none()
                    .px(z(20.0))
                    .pb(z(16.0))
                    .pt(z(8.0))
                    .when(!can_write, |d| d.opacity(tokens::fade::DISABLED))
                    .child(ui::text_area(
                        &self.composer,
                        if cfg!(target_os = "macos") {
                            "Cmd+Enter to send"
                        } else {
                            "Ctrl+Enter to send"
                        },
                    )),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{interrupts_on, tool_summary};
    use gpui::Keystroke;
    use serde_json::json;

    #[test]
    fn esc_interrupts_only_a_working_agent_in_the_conversation_view() {
        let esc = Keystroke::parse("escape").unwrap();
        assert!(interrupts_on(
            &esc,
            &json!({"view": "conversation", "status": "working"})
        ));
        assert!(interrupts_on(
            &esc,
            &json!({"view": "conversation", "status": "blocked"})
        ));
        assert!(!interrupts_on(
            &esc,
            &json!({"view": "conversation", "status": "idle"})
        ));
        assert!(!interrupts_on(
            &esc,
            &json!({"view": "terminal", "status": "working"})
        ));
        assert!(!interrupts_on(
            &Keystroke::parse("cmd-escape").unwrap(),
            &json!({"view": "conversation", "status": "working"})
        ));
        assert!(!interrupts_on(
            &Keystroke::parse("enter").unwrap(),
            &json!({"view": "conversation", "status": "working"})
        ));
    }

    #[test]
    fn a_tool_row_names_what_the_tool_was_given() {
        assert_eq!(
            tool_summary(&json!({"command": "cargo test\n--all", "description": "run tests"})),
            "cargo test"
        );
        assert_eq!(
            tool_summary(&json!({"file_path": "/w/a.rs", "content": "x"})),
            "/w/a.rs"
        );
        assert_eq!(tool_summary(&json!({"pattern": "fn main"})), "fn main");
        assert_eq!(tool_summary(&json!({"other": 1})), "");
    }
}
