//! The Chat pane of a share: what its people write to each other, with a box of its own. The agent never reads it, and the pane says so.
//! The lines are the daemon's; the pane asks the window to send one and hears how it ended (`sent`).

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, TextareaState};
use serde_json::{Value, json};

use super::chat::{self, ChatLine, MAX_BYTES, TOO_LONG};
use super::joined::JoinedState;
use super::propose::{READING_ALONG, SendLook, frame};
use super::state::initials_of;
use crate::conversation_view::space;
use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::{self, Icon, sidebar_icons, tokens};

/// The view name in layouts.
pub const VIEW: &str = "share-chat";
const PLACEHOLDER: &str = "Message the people here";
/// How far from the end the list may be and still follow new lines.
const NEAR_END: f32 = 24.0;

#[derive(Clone, Debug, PartialEq)]
pub enum ChatEvent {
    Send(String),
}

impl EventEmitter<ChatEvent> for ChatView {}

/// The share as this pane reads it.
struct Shown {
    lines: Vec<ChatLine>,
    me: Option<u8>,
    agent: String,
    /// Why nothing can be written now.
    closed: Option<String>,
}

pub struct ChatView {
    /// With its machine: `local/sh-1` hosted, `local/sj-1` joined.
    share: String,
    field: Entity<TextareaState>,
    /// The line on its way: a second Send waits, and the box keeps its words until the daemon took them.
    sending: Option<String>,
    placeholder: String,
    scroll: ScrollHandle,
    /// The newest line at the last draw.
    newest: Option<String>,
    /// The end of the list is on screen, so the newest line is too.
    follows: bool,
    _field: Subscription,
    _watch: Task<()>,
}

impl ChatView {
    pub fn new(share: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 6).submit_on_enter(true));
        let events = cx.subscribe(&field, |this: &mut Self, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { secondary: false, shift: false } => this.send(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        ChatView {
            share,
            field,
            sending: None,
            placeholder: String::new(),
            scroll: ScrollHandle::new(),
            newest: None,
            follows: true,
            _field: events,
            _watch: daemon::watch_view(cx, |_: &mut Self, cx| cx.notify()),
        }
    }

    pub fn share(&self) -> &str {
        &self.share
    }

    pub fn focus_target(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }

    pub fn follows(&self) -> bool {
        self.follows
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.focus(window, cx));
    }

    fn shown(&self) -> Option<Shown> {
        let ended = || "This share has ended".to_owned();
        daemon::with_sharing(|shares, joined| {
            if let Some(share) = shares.get(&self.share) {
                return Some(Shown { lines: share.chat.clone(), me: Some(0), agent: crate::programs::name(&share.agent), closed: share.is_over().then(ended) });
            }
            let view = joined.get(&self.share)?;
            let closed = if view.is_over() {
                Some(ended())
            } else if view.state != JoinedState::Live {
                Some(format!("Not connected to {}", view.host_name()))
            } else {
                (!view.can_chat()).then(|| READING_ALONG.to_owned())
            };
            Some(Shown { lines: view.chat.clone(), me: view.you, agent: view.agent_name(), closed })
        })
    }

    fn text(&self, cx: &App) -> String {
        self.field.read(cx).value().trim().to_owned()
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let open = self.shown().is_some_and(|shown| shown.closed.is_none());
        if !open || text.is_empty() || text.len() > MAX_BYTES || self.sending.is_some() {
            return;
        }
        self.sending = Some(text.clone());
        self.scroll.scroll_to_bottom();
        cx.emit(ChatEvent::Send(text));
        cx.notify();
    }

    /// The line went out, or did not: then its words stay in the box for another try.
    pub fn sent(&mut self, ok: bool, window: &mut Window, cx: &mut Context<Self>) {
        let sent = self.sending.take();
        if ok && sent.is_some_and(|sent| sent == self.text(cx)) {
            self.field.update(cx, |field, cx| field.set_value("", window, cx));
        }
        cx.notify();
    }

    fn look(&self, closed: Option<&str>, cx: &App) -> (SendLook, Option<String>, String) {
        let text = self.text(cx);
        match closed {
            Some(why) => (SendLook::Held, None, why.to_owned()),
            None if self.sending.is_some() => (SendLook::Held, None, "Sending".to_owned()),
            None if text.len() > MAX_BYTES => (SendLook::Held, Some(TOO_LONG.to_owned()), TOO_LONG.to_owned()),
            None if text.is_empty() => (SendLook::Rest, None, "Send: write a line first".to_owned()),
            None => (SendLook::Ready, None, "Send (Enter) \u{b7} Shift+Enter for a new line".to_owned()),
        }
    }

    fn line(&self, at: usize, line: &ChatLine, me: Option<u8>) -> AnyElement {
        let mine = me == Some(line.from);
        let name = if mine { "You".to_owned() } else { line.shown_name() };
        // Who wrote a line comes from `from`, never from the name: a guest may pick the host's name.
        let host = line.from == 0;
        div()
            .id(("share-chat-line", at))
            .debug_selector(move || format!("share-chat-line-{at}"))
            .flex()
            .flex_none()
            .items_start()
            .gap(z(space::ROW))
            .child(guest_avatar(initials_of(&line.shown_name()), (!host).then_some(line.from), ("share-chat-tile", at)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(z(space::HAIR))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(z(space::STACK))
                            .text_size(z(tokens::text::DETAIL))
                            .text_color(c("dim"))
                            .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(name))
                            .when(host, |d| d.child(div().flex_none().debug_selector(move || format!("share-chat-host-{at}")).child("Host")))
                            .child(div().flex_none().child(ui::time::clock_ms(line.at as i64))),
                    )
                    .child(div().min_w_0().text_size(z(tokens::text::FIELD)).text_color(c("foreground")).child(line.shown_text())),
            )
            .into_any_element()
    }

    fn near_end(&self) -> bool {
        self.scroll.max_offset().y + self.scroll.offset().y <= z(NEAR_END)
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown().unwrap_or_else(|| Shown { lines: Vec::new(), me: None, agent: "The agent".to_owned(), closed: Some("This share has ended".to_owned()) });
        let newest = shown.lines.last().map(ChatLine::key);
        self.follows = self.newest.is_none() || self.near_end();
        if newest != self.newest {
            if self.follows {
                self.scroll.scroll_to_bottom();
            }
            self.newest = newest;
        }
        // Drawn is seen, for the pane is on screen only when its tab is. A line that came below what the person reads is not drawn yet.
        if self.follows {
            chat::mark_seen(&self.share);
        }
        let words = shown.closed.as_deref().unwrap_or(PLACEHOLDER);
        if words != self.placeholder {
            self.placeholder = words.to_owned();
            let words = self.placeholder.clone();
            self.field.update(cx, |field, cx| field.set_placeholder(words, window, cx));
        }
        let live = shown.closed.is_none();
        self.field.update(cx, |field, cx| field.set_disabled(!live, cx));
        let (look, hint, tip) = self.look(shown.closed.as_deref(), cx);
        let lines: Vec<AnyElement> = shown.lines.iter().enumerate().map(|(at, line)| self.line(at, line, shown.me)).collect();
        let empty = lines.is_empty().then(|| div().text_size(z(tokens::text::BODY)).text_color(c("dim")).child("Nobody has written yet."));
        let send = cx.listener(|this, _: &ClickEvent, _, cx| this.send(cx));
        div()
            .id("share-chat")
            .debug_selector(|| "share-chat".into())
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "share-chat-not-read".into())
                    .px(z(space::TOP))
                    .pb(z(space::ROW))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .child(chat::not_read_words(&shown.agent)),
            )
            .child(
                div()
                    .id("share-chat-lines")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap(z(space::BLOCK))
                    .px(z(space::TOP))
                    .py(z(space::ROW))
                    .children(lines)
                    .children(empty),
            )
            .child(div().flex_none().px(z(space::TOP)).pt(z(space::ROW)).pb(z(space::TOP)).child(frame("share-chat-box", &self.field, look, tip, hint, live, send)))
    }
}

/// The chat button of a shared conversation's bar, with how many lines the person has not seen. The count has its room beside the
/// buttons, so nothing moves when it comes.
pub fn button(id: &'static str, agent: &str, unread: usize, shown: bool) -> Stateful<Div> {
    sidebar_icons::header_button(id, Icon::Message)
        .debug_selector(move || id.into())
        .relative()
        .mr(z(space::ROW))
        .when(shown, |d| d.bg(c("selected")))
        .tooltip(ui::tip(chat::button_tip(agent)))
        .when(unread > 0, |d| d.child(ui::shell::badge(unread).debug_selector(move || format!("{id}-count"))))
}

pub fn props(share: &str) -> Value {
    json!({ "share": share })
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use gpui_base::input::InputEvent;
    use serde_json::{Value, json};

    use super::{ChatEvent, ChatView, READING_ALONG};
    use crate::daemon;

    struct Host {
        view: Entity<ChatView>,
        sent: Vec<ChatEvent>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.view.clone())
        }
    }

    fn open<'a>(cx: &'a mut TestAppContext, share: &str) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        let share = share.to_owned();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ChatView::new(share, window, cx));
            let events = cx.subscribe(&view, |this: &mut Host, _, event: &ChatEvent, _| this.sent.push(event.clone()));
            Host { view, sent: Vec::new(), _events: events }
        });
        draw(cx);
        (host, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn view_of(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<ChatView> {
        cx.read(|cx| host.read(cx).view.clone())
    }

    fn enter(host: &Entity<Host>, cx: &mut VisualTestContext, text: &str) {
        let field = view_of(host, cx).read_with(cx, |view, _| view.field.clone());
        cx.update(|window, cx| field.update(cx, |field, cx| field.set_value(text, window, cx)));
        field.update(cx, |_, cx| cx.emit(InputEvent::PressEnter { secondary: false, shift: false }));
        draw(cx);
    }

    fn sent(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<ChatEvent> {
        host.update(cx, |host, _| std::mem::take(&mut host.sent))
    }

    fn drawn(cx: &mut VisualTestContext, id: &'static str) -> bool {
        cx.debug_bounds(id).is_some()
    }

    fn line(id: &str, from: u8, name: &str, at: u64) -> Value {
        json!({ "id": id, "from": from, "name": name, "text": "hello", "at": at })
    }

    #[gpui::test]
    fn a_line_goes_to_the_people_once_and_a_failed_one_keeps_its_words(cx: &mut TestAppContext) {
        let share = |chat: Value| json!({ "id": "sh-chat-pane", "machine": "local", "session": "s-1", "agent": "claude", "state": "live", "created_at": 1, "guests": [], "chat": chat });
        daemon::apply_share_for_test(share(json!([line("c1", 0, "Priya", 1), line("c2", 1, "Priya", 2)])));
        let (host, cx) = open(cx, "local/sh-chat-pane");
        assert!(drawn(cx, "share-chat-not-read"), "the pane says that the agent does not read it");
        assert!(drawn(cx, "share-chat-host-0") && !drawn(cx, "share-chat-host-1"), "a guest who took the host's name is not marked as the host");

        enter(&host, cx, "hello people");
        enter(&host, cx, "hello people");
        assert_eq!(sent(&host, cx), [ChatEvent::Send("hello people".into())], "a second Enter while the first is on its way sends nothing");
        let view = view_of(&host, cx);
        view.update_in(cx, |view, window, cx| view.sent(false, window, cx));
        assert_eq!(view.read_with(cx, |view, cx| view.text(cx)), "hello people");
        enter(&host, cx, "hello people");
        view.update_in(cx, |view, window, cx| view.sent(true, window, cx));
        assert_eq!(view.read_with(cx, |view, cx| view.text(cx)), "");

        sent(&host, cx);
        enter(&host, cx, &"x".repeat(1001));
        assert!(sent(&host, cx).is_empty() && drawn(cx, "share-chat-box-hint"), "a line over the limit is held, with the reason");

        let mut ended = share(json!([]));
        ended["state"] = json!("ended");
        daemon::apply_share_for_test(ended);
        enter(&host, cx, "too late");
        assert!(sent(&host, cx).is_empty() && drawn(cx, "share-chat-box-send-held"));
    }

    #[gpui::test]
    fn a_guest_whose_role_has_no_chat_reads_along(cx: &mut TestAppContext) {
        let joined = |can: Value| json!({ "id": "sj-chat-pane", "machine": "local", "state": "live", "name": "Mia", "host": "Priya", "agent": "claude", "you": 1, "can": can, "created_at": 1, "chat": [line("c1", 0, "Priya", 1)] });
        daemon::apply_joined_for_test("local", joined(json!([])));
        let (host, cx) = open(cx, "local/sj-chat-pane");
        assert!(drawn(cx, "share-chat-line-0"));
        enter(&host, cx, "hi");
        assert!(sent(&host, cx).is_empty());
        assert_eq!(view_of(&host, cx).read_with(cx, |view, _| view.placeholder.clone()), READING_ALONG);
        daemon::apply_joined_for_test("local", joined(json!(["chat"])));
        enter(&host, cx, "hi");
        assert_eq!(sent(&host, cx), [ChatEvent::Send("hi".into())]);
    }

    #[gpui::test]
    fn a_pane_of_a_share_that_is_gone_says_so_and_sends_nothing(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, "local/sh-never-was");
        enter(&host, cx, "anyone");
        assert!(sent(&host, cx).is_empty() && drawn(cx, "share-chat-box-send-held"));
    }
}
