//! Chat between the people of a share, drawn in the conversation. A line is its own kind of row: quiet, with the writer's name, the words
//! as plain text and a mark that the agent does not get it. It sits after the row that was last when this view first saw the line, so
//! chat stays where it was said while the agent goes on. The host's Chat switch sends what is typed to the people here instead of the
//! agent. The conversation never sees chat: no op of `conversation.*` gets a line, and the daemon holds no place for one.

use gpui::*;

use super::proposals::slug;
use super::{ConversationView, ConversationViewEvent, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::chat::{self, Anchors, ChatLine};
use crate::ui::{self, Switch, tokens};

/// What a view keeps of chat beside what the daemons hold.
#[derive(Default)]
pub(super) struct Chat {
    anchors: Anchors,
    /// The host's Chat switch. Off by default, and off again when the share ends.
    pub on: bool,
}

/// A line's text is this tall at most, in design px: a line is at most 1000 bytes, so this is about eight wrapped lines, and a daemon that
/// sent more still cannot grow a row past it.
const CHAT_TEXT_CAP: f32 = 140.0;

/// A line to draw, with who wrote it as this view reads it.
struct Row {
    key: String,
    line: ChatLine,
    mine: bool,
}

impl ConversationView {
    /// Every chat line this view shows, oldest first: the host's view reads the lines of each live share of its conversation, a guest's
    /// view those of its joined share.
    fn chat_rows(&self) -> Vec<Row> {
        if let Some(id) = self.joined_share() {
            let Some(view) = daemon::with_joined(|joined| joined.get(&id).cloned()) else { return Vec::new() };
            return view.chat.into_iter().map(|line| Row { key: format!("{id}/{}/{}", line.from, line.id), mine: Some(line.from) == view.you, line }).collect();
        }
        if self.guest.is_some() {
            return Vec::new();
        }
        let mut rows: Vec<Row> = self
            .live_shares()
            .into_iter()
            .flat_map(|share| {
                let owner = share.qualified_id();
                share.chat.into_iter().map(move |line| Row { key: format!("{owner}/{}/{}", line.from, line.id), mine: line.from == 0, line })
            })
            .collect();
        rows.sort_by_key(|row| row.line.at);
        rows
    }

    /// The name the agent has in the mark under each line.
    fn chat_agent(&self) -> String {
        if let Some(id) = self.joined_share() {
            return daemon::with_joined(|joined| joined.get(&id).map(|view| view.agent_name())).unwrap_or_else(|| "the agent".to_owned());
        }
        daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.view["agent"].as_str().filter(|a| !a.is_empty()).map(crate::programs::name)))
            .unwrap_or_else(|| "the agent".to_owned())
    }

    /// Whether any chat line is held: the feed has something to draw even when the conversation has no rows.
    pub(super) fn has_chat_rows(&self) -> bool {
        !self.chat.anchors.is_empty()
    }

    /// Takes the daemons' chat in: anchors each new line on the row that is last now and measures the rows whose lines changed. Whether
    /// anything did. The host's switch goes back off when its share is gone.
    pub(super) fn sync_chat(&mut self) -> bool {
        let mut moved = false;
        if self.chat.on && (self.guest.is_some() || self.live_share().is_none()) {
            self.chat.on = false;
            moved = true;
        }
        let keys: Vec<String> = self.chat_rows().into_iter().map(|row| row.key).collect();
        if keys.is_empty() && self.chat.anchors.is_empty() {
            return moved;
        }
        let last = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.last().and_then(|item| item["id"].as_str().map(str::to_owned))));
        let touched = self.chat.anchors.follow(&keys, last.as_deref());
        let tail = self.seen_items.len();
        for anchor in &touched {
            let row =
                anchor.as_deref().and_then(|id| daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.iter().position(|item| item["id"] == id)))).unwrap_or(0).min(tail);
            self.list.remeasure_items(row..row + 1);
        }
        moved || !touched.is_empty()
    }

    /// `row` of the list with the chat lines that sit before it and after it. A row with no chat is returned as it is.
    pub(super) fn with_chat(&self, ix: usize, row: AnyElement) -> AnyElement {
        if self.chat.anchors.is_empty() {
            return row;
        }
        let tail = ix == self.seen_items.len();
        let item = (!tail).then(|| daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.get(ix).and_then(|item| item["id"].as_str().map(str::to_owned))))).flatten();
        let agent = self.chat_agent();
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for row in self.chat_rows() {
            let Some(anchor) = self.chat.anchors.anchor(&row.key) else { continue };
            let sits_here = match anchor {
                None => ix == 0,
                Some(id) if tail => !self.has_row(id),
                Some(id) => item.as_deref() == Some(id.as_str()),
            };
            if !sits_here {
                continue;
            }
            let drawn = self.chat_row(&row, &agent);
            if anchor.is_none() || tail { before.push(drawn) } else { after.push(drawn) }
        }
        if before.is_empty() && after.is_empty() {
            return row;
        }
        let row = match item {
            Some(id) => {
                let selector = format!("conversation-row-{}", slug(&id));
                div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).child(row).into_any_element()
            }
            None => row,
        };
        div().flex().flex_col().children(before).child(row).children(after).into_any_element()
    }

    fn chat_row(&self, row: &Row, agent: &str) -> AnyElement {
        let slug = row.key.replace(['/', ':'], "-");
        let name = if row.mine { "You".to_owned() } else { row.line.shown_name() };
        let (line_id, mark_id, host_id) = (format!("conversation-chat-{slug}"), format!("conversation-chat-mark-{slug}"), format!("conversation-chat-host-{slug}"));
        // Who wrote a line comes from `from`, never from the name: a guest may pick the host's name.
        let host = (row.line.from == 0).then(|| div().id(SharedString::from(host_id.clone())).debug_selector(move || host_id.clone()).flex_none().text_color(c("dim")).child("Host"));
        div()
            .px(self.lane_padding())
            .pt(z(space::BLOCK))
            .child(
                div()
                    .id(SharedString::from(line_id.clone()))
                    .debug_selector(move || line_id.clone())
                    .flex()
                    .flex_col()
                    .gap(z(space::HAIR))
                    .pl(z(space::ROW))
                    .border_l_2()
                    .border_color(c("border"))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(z(space::ROW))
                            .text_size(z(tokens::text::DETAIL))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(c("muted")).child(name))
                            .children(host)
                            .child(div().flex_1())
                            .child(div().id(SharedString::from(mark_id.clone())).debug_selector(move || mark_id.clone()).flex_none().text_color(c("dim")).child(chat::not_sent_words(agent))),
                    )
                    .child(div().min_w_0().max_h(z(CHAT_TEXT_CAP)).overflow_hidden().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(row.line.shown_text())),
            )
            .into_any_element()
    }

    /// The Chat switch in the composer's control row, while the conversation has a live share of its own. It keeps its place and its
    /// size on and off, so the composer never moves.
    pub(super) fn chat_switch(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.live_share().filter(|_| self.guest.is_none())?;
        let this = cx.entity().downgrade();
        let agent = self.chat_agent();
        Some(
            div()
                .id("conversation-chat-switch")
                .debug_selector(|| "conversation-chat-switch".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(z(space::TIGHT))
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .tooltip(ui::tip(format!("Chat with the people here. {agent} does not see it.")))
                .child("Chat")
                .child(Switch::new("conversation-chat-toggle", self.chat.on).label("Chat").on_change(move |on, window, cx| {
                    let _ = this.update(cx, |this, cx| this.set_chat(on, window, cx));
                }))
                .into_any_element(),
        )
    }

    fn set_chat(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.on == on {
            return;
        }
        self.chat.on = on;
        self.composer.update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }

    /// The composer's placeholder while Chat is on.
    pub(super) fn chat_placeholder(&self) -> String {
        chat::placeholder(&self.chat_agent())
    }

    /// The share Enter would chat to: the live share of this conversation while the switch is on.
    pub(super) fn chat_target(&self) -> Option<String> {
        if !self.chat.on || self.guest.is_some() {
            return None;
        }
        self.live_share().map(|share| share.qualified_id())
    }

    /// Enter with Chat on: the words go to `share.chat` and the box empties. A line the daemon refuses comes back through
    /// `chat_failed`.
    pub(super) fn send_chat(&mut self, share: String, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() || text.len() > chat::MAX_BYTES {
            if text.len() > chat::MAX_BYTES {
                self.error = Some(chat::TOO_LONG.to_owned());
                cx.notify();
            }
            return;
        }
        self.error = None;
        self.composer.update(cx, |field, cx| field.set_value("", window, cx));
        self.keep_draft(cx);
        cx.emit(ConversationViewEvent::Chat { share, text });
    }

    /// `share.chat` failed: the words are back in the box unless something else is there now.
    pub fn chat_failed(&mut self, share: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_share().is_none_or(|own| own.qualified_id() != share) {
            return;
        }
        self.restore(text.to_owned(), Vec::new(), Vec::new(), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use crate::conversation_view::{ConversationView, ConversationViewEvent, queue};
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div, point, px};
    use gpui_base::input::InputEvent;
    use serde_json::{Value, json};

    struct Host {
        view: Entity<ConversationView>,
        asked: Vec<String>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.view.clone())
        }
    }

    fn rows(session: &str, ids: &[&str]) {
        let items: Vec<Value> = ids.iter().map(|id| json!({ "id": id, "kind": "assistant", "text": format!("words of {id}") })).collect();
        crate::daemon::set_conversation(session, "claude", json!({ "session": session, "view": "conversation", "agent": "claude", "status": "idle", "items": items }));
    }

    fn line(id: &str, from: u8, name: &str, text: &str, at: u64) -> Value {
        json!({ "id": id, "from": from, "name": name, "text": text, "at": at })
    }

    fn share(session: &str, chat: Vec<Value>) -> Value {
        json!({ "id": format!("sh-{session}"), "machine": "local", "session": session, "agent": "claude", "state": "live", "history": true, "created_at": 1, "guests": [], "chat": chat })
    }

    fn open<'a>(cx: &'a mut TestAppContext, session: &str, ids: &[&str], chat: Vec<Value>) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        rows(session, ids);
        let props = json!({ "session": session, "agent": "claude" });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConversationView::from_props(&props, window, cx));
            let events = cx.subscribe(&view, |this: &mut Host, _, event: &ConversationViewEvent, _| {
                if let ConversationViewEvent::Chat { share, text } = event {
                    this.asked.push(format!("chat {share} {text}"));
                }
            });
            Host { view, asked: Vec::new(), _events: events }
        });
        cx.run_until_parked();
        news(&host, cx, session, chat);
        (host, cx)
    }

    fn news(host: &Entity<Host>, cx: &mut VisualTestContext, session: &str, chat: Vec<Value>) {
        crate::daemon::apply_share_for_test(share(session, chat));
        follow(host, cx);
    }

    fn follow(host: &Entity<Host>, cx: &mut VisualTestContext) {
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow_daemon(cx)));
        draw(cx);
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn asked(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read(|cx| host.read(cx).asked.clone())
    }

    fn y(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Pixels {
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn")).origin.y
    }

    fn press_enter_with(host: &Entity<Host>, cx: &mut VisualTestContext, text: &str) {
        let view = host.read_with(cx, |host, _| host.view.clone());
        cx.update(|window, cx| {
            let composer = view.read(cx).composer.clone();
            composer.update(cx, |field, cx| field.set_value(text, window, cx));
        });
        let composer = view.read_with(cx, |view, _| view.composer.clone());
        composer.update(cx, |_, cx| cx.emit(InputEvent::PressEnter { secondary: false, shift: false }));
        draw(cx);
    }

    fn switch_chat(cx: &mut VisualTestContext) {
        draw(cx);
        let bounds = cx.debug_bounds("conversation-chat-switch").expect("the Chat switch is drawn");
        cx.simulate_click(point(bounds.right() - px(8.0), bounds.center().y), Modifiers::none());
        draw(cx);
    }

    #[gpui::test]
    fn a_chat_line_shows_inline_with_the_not_sent_mark(cx: &mut TestAppContext) {
        let chat = vec![line("c1", 0, "Priya", "wait, do not approve that", 1), line("c2", 1, "Alex", "ok **waiting** [x](http://example.com)", 2)];
        let (_host, cx) = open(cx, "chat-inline", &["a1"], chat);
        for selector in [
            "conversation-chat-local-sh-chat-inline-0-c1",
            "conversation-chat-mark-local-sh-chat-inline-0-c1",
            "conversation-chat-local-sh-chat-inline-1-c2",
            "conversation-chat-mark-local-sh-chat-inline-1-c2",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        assert!(cx.debug_bounds("conversation-chat-host-local-sh-chat-inline-0-c1").is_some(), "the host's line carries the Host marker");
        assert!(cx.debug_bounds("conversation-chat-host-local-sh-chat-inline-1-c2").is_none(), "a guest's line does not");
    }

    #[gpui::test]
    fn a_chat_line_stays_after_the_row_that_was_last_when_it_arrived(cx: &mut TestAppContext) {
        let session = "chat-order";
        let (host, cx) = open(cx, session, &["a1", "a2"], vec![line("c1", 0, "Priya", "first", 1)]);
        rows(session, &["a1", "a2", "a3"]);
        follow(&host, cx);
        news(&host, cx, session, vec![line("c1", 0, "Priya", "first", 1), line("c2", 0, "Priya", "second", 2), line("c3", 0, "Priya", "third", 3)]);
        let (a2, c1, a3, c2, c3) = (
            y(cx, "conversation-row-a2"),
            y(cx, "conversation-chat-local-sh-chat-order-0-c1"),
            y(cx, "conversation-row-a3"),
            y(cx, "conversation-chat-local-sh-chat-order-0-c2"),
            y(cx, "conversation-chat-local-sh-chat-order-0-c3"),
        );
        assert!(a2 < c1 && c1 < a3, "the first line stays under the row that was last, above the row that came later");
        assert!(a3 < c2 && c2 < c3, "lines first seen together keep their own order, after the newer row");
    }

    #[gpui::test]
    fn the_chat_switch_sends_to_share_chat_and_never_to_the_agent(cx: &mut TestAppContext) {
        let session = "chat-switch";
        let (host, cx) = open(cx, session, &["a1"], vec![]);
        queue::fake::install(session, |_, _| Ok(json!({ "session": "chat-switch", "view": "conversation", "agent": "claude", "status": "idle", "items": [] })));
        assert!(cx.debug_bounds("conversation-chat-switch").is_some(), "a live share shows the switch");
        press_enter_with(&host, cx, "hello agent");
        assert!(asked(&host, cx).is_empty(), "off: Enter does what it did");
        assert!(queue::fake::calls(session).iter().any(|(method, _)| method == "conversation.send"), "off: the words go to the agent");

        switch_chat(cx);
        let before = queue::fake::calls(session).len();
        press_enter_with(&host, cx, "hello people");
        assert_eq!(asked(&host, cx), ["chat local/sh-chat-switch hello people"], "on: Enter asks for share.chat on the share's machine");
        assert_eq!(queue::fake::calls(session).len(), before, "and no call reaches the agent");
        let view = host.read_with(cx, |host, _| host.view.clone());
        assert_eq!(view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string()), "", "the box empties");
        view.update_in(cx, |view, window, cx| view.chat_failed("local/sh-chat-switch", "hello people", window, cx));
        assert_eq!(view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string()), "hello people", "a failed send puts the words back");

        crate::daemon::apply_share_for_test(json!({ "id": "sh-chat-switch", "machine": "local", "session": "chat-switch", "agent": "claude", "state": "ended", "created_at": 1 }));
        follow(&host, cx);
        assert!(cx.debug_bounds("conversation-chat-switch").is_none(), "no live share: no switch");
        assert!(!view.read_with(cx, |view, _| view.chat.on), "and it is off again");
    }

    #[gpui::test]
    fn the_composer_keeps_its_bounds_with_the_chat_switch_on_and_off(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, "chat-bounds", &["a1"], vec![]);
        let off = (cx.debug_bounds("conversation-composer-area"), cx.debug_bounds("conversation-items"));
        switch_chat(cx);
        assert!(host.read_with(cx, |host, cx| host.view.read(cx).chat.on), "the switch is on");
        assert_eq!((cx.debug_bounds("conversation-composer-area"), cx.debug_bounds("conversation-items")), off);
    }
}
