//! The guest tab: a joined share's conversation, read only. It draws the conversation view's own rows (the rows come from the joined
//! share, held as a conversation in `daemon.rs`), under a bar with the host, the agent, the path and Leave. An ended share stays as it
//! was last seen, dimmed, with why it ended, and Leave becomes Close. A share whose link dropped shows the connection strip. The view
//! asks the window to leave or close; the window runs `share.leave`.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::conversation_view::{ConversationView, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::joined::{JoinedState, JoinedView, conversation_session};
use crate::ui::{self, Button, ButtonKind, shell, tokens};

/// The pane's `view` id.
pub const VIEW: &str = "shared-conversation";

#[derive(Clone, Debug, PartialEq)]
pub enum GuestViewEvent {
    /// Leave on a live share: the window runs `share.leave`, and the tab stays to show that the share ended.
    Leave(String),
    /// Close on an ended share, or on a tab whose share is gone: the window closes the tab, which forgets the share.
    Close(String),
}

impl EventEmitter<GuestViewEvent> for GuestView {}

pub struct GuestView {
    joined: String,
    conversation: Option<(String, Entity<ConversationView>)>,
    /// A Leave is on its way: its button waits so a second click is not a second call.
    leaving: bool,
    _watch: Task<()>,
}

impl GuestView {
    pub fn new(joined: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = GuestView { joined, conversation: None, leaving: false, _watch: daemon::watch_view_in(window, cx, |this: &mut Self, window, cx| this.sync(window, cx)) };
        view.sync(window, cx);
        view
    }

    pub fn joined_id(&self) -> &str {
        &self.joined
    }

    fn current(&self) -> Option<JoinedView> {
        daemon::with_joined(|joined| joined.get(&self.joined).cloned())
    }

    /// The share moved: the conversation view exists once the welcome named the agent, and its host name follows the share.
    pub(crate) fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.current() else {
            cx.notify();
            return;
        };
        let agent = view.agent_name();
        if self.conversation.as_ref().is_none_or(|(held, _)| *held != agent) {
            let session = conversation_session(&self.joined);
            let host = view.host_name();
            let conversation = cx.new(|cx| ConversationView::guest(&session, &agent, &host, window, cx));
            self.conversation = Some((agent, conversation));
        } else if let Some((_, conversation)) = &self.conversation {
            let host = view.host_name();
            conversation.update(cx, |conversation, cx| conversation.set_host(&host, cx));
        }
        if view.is_over() || self.leaving && view.state != JoinedState::Live {
            self.leaving = false;
        }
        cx.notify();
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        if self.leaving {
            return;
        }
        self.leaving = true;
        cx.emit(GuestViewEvent::Leave(self.joined.clone()));
        cx.notify();
    }

    fn close(&self, cx: &mut Context<Self>) {
        cx.emit(GuestViewEvent::Close(self.joined.clone()));
    }

    fn bar(&self, view: &JoinedView, over: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let host = view.host_name();
        let leave = if over {
            Button::new("guest-close", "Close", ButtonKind::Secondary).compact().on_click(cx.listener(|this, _, _, cx| this.close(cx)))
        } else {
            Button::new("guest-leave", "Leave", ButtonKind::Secondary).compact().disabled(self.leaving).on_click(cx.listener(|this, _, _, cx| this.leave(cx)))
        };
        let state_chip = if over {
            Some(ui::chip("Share ended", None, ui::Tone::Neutral))
        } else if view.state == JoinedState::Offline {
            Some(ui::chip("Reconnecting", None, ui::Tone::Neutral))
        } else {
            None
        };
        shell::bar()
            .id("guest-bar")
            .debug_selector(|| "guest-bar".into())
            .child(
                div()
                    .id("guest-avatar")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(z(22.0))
                    .rounded_full()
                    .bg(c("selected"))
                    .text_size(z(tokens::text::CAPTION))
                    .text_color(c("foreground"))
                    .child(view.host_initial()),
            )
            .child(
                div()
                    .id("guest-title")
                    .debug_selector(|| "guest-title".into())
                    .min_w_0()
                    .truncate()
                    .text_size(z(tokens::text::FIELD))
                    .text_color(c("foreground"))
                    .child(format!("{host} / {}", view.agent_name())),
            )
            .children(
                view.path_words()
                    .filter(|_| !over)
                    .map(|path| div().id("guest-path").debug_selector(|| "guest-path".into()).flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(path)),
            )
            .children(state_chip.map(|chip| div().id("guest-state").debug_selector(|| "guest-state".into()).flex_none().child(chip)))
            .child(div().flex_1())
            .child(leave)
    }

    fn footer(&self, view: &JoinedView) -> AnyElement {
        let host = view.host_name();
        if view.is_over() {
            let at = |ms: u64| ui::time::clock_ms(ms as i64);
            let why = view.ended_words(at).map_or_else(String::new, |words| format!("{words}."));
            return div()
                .id("guest-ended")
                .debug_selector(|| "guest-ended".into())
                .flex()
                .flex_col()
                .flex_none()
                .gap(z(space::TIGHT))
                .px(z(shell::BAR_PAD))
                .py(z(space::ROW))
                .border_t_1()
                .border_color(c("border"))
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("muted"))
                .child(format!("This share has ended. {why}"))
                .child(div().text_color(c("dim")).child("This is the last you saw; it is not saved."))
                .into_any_element();
        }
        if view.state == JoinedState::Offline {
            let error = view.error.clone().filter(|e| !e.trim().is_empty()).unwrap_or_else(|| "the link dropped".to_owned());
            if let Some(strip) = ui::connection_strip::strip("guest-offline", vec![ui::connection_strip::line(&host, &error)]) {
                return strip;
            }
        }
        let now = ui::time::now().max(0) as u64 * 1000;
        let ends = view.ends_in_words(now).map(|words| format!(" \u{b7} {words}")).unwrap_or_default();
        div()
            .id("guest-info")
            .debug_selector(|| "guest-info".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::ROW))
            .h(z(shell::FOOTER))
            .px(z(shell::BAR_PAD))
            .border_t_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(div().flex_1().min_w_0().truncate().child(format!("{host}'s agent {}", view.agent_name())))
            .child(div().flex_none().child(format!("Shared by {host}{ends}")))
            .into_any_element()
    }
}

impl Render for GuestView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().id("guest-view").size_full().flex().flex_col().bg(c("surface"));
        let Some(view) = self.current() else {
            let close = Button::new("guest-gone-close", "Close", ButtonKind::Secondary).on_click(cx.listener(|this, _, _, cx| this.close(cx)));
            return root
                .child(ui::empty_state("This shared conversation is closed", Some("A share does not survive a restart, and nothing of it is saved.".into())))
                .child(div().flex().flex_none().justify_center().pb(z(space::TURN)).child(close));
        };
        let over = view.is_over();
        let dimmed = over || view.state == JoinedState::Offline;
        let transcript = div()
            .id("guest-transcript")
            .debug_selector(|| "guest-transcript".into())
            .flex_1()
            .min_h_0()
            .when(dimmed, |d| d.opacity(tokens::fade::INACTIVE))
            .children(self.conversation.as_ref().map(|(_, conversation)| conversation.clone()));
        root.child(self.bar(&view, over, cx)).child(transcript).child(self.footer(&view))
    }
}

#[cfg(test)]
mod tests {
    use super::{GuestView, GuestViewEvent};
    use crate::daemon;
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::{Value, json};

    struct Host {
        view: Entity<GuestView>,
        events: Vec<GuestViewEvent>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.view.clone())
        }
    }

    fn view(id: &str, state: &str, extra: Value) -> Value {
        let mut raw = json!({
            "id": id, "machine": "local", "state": state, "name": "Alex", "host": "Priya", "agent": "claude", "working": false, "revision": 1, "created_at": 1,
            "path": { "direct": true, "rtt_ms": 12 }, "ends_at": 4_000_000_000_000u64,
        });
        raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        raw
    }

    fn message(id: &str, kind: &str, text: &str) -> Value {
        json!({ "id": id, "kind": kind, "text": text })
    }

    fn asking(id: &str) -> Value {
        json!({ "id": id, "kind": "tool", "tool": { "name": "Bash", "input": { "command": "cargo test" }, "output": "", "status": "asking" } })
    }

    /// The share `id` as the daemon holds it: its view and its rows.
    fn hold(id: &str, state: &str, extra: Value, rows: Vec<Value>) -> String {
        let qualified = format!("local/{id}");
        let mut reply = view(id, state, extra);
        reply["rows"] = Value::Array(rows);
        daemon::apply_joined_for_test("local", reply.clone());
        daemon::hold_joined_for_test(&qualified, reply);
        qualified
    }

    fn open<'a>(cx: &'a mut TestAppContext, joined: &str) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        let joined = joined.to_owned();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| GuestView::new(joined, window, cx));
            let events = cx.subscribe(&view, |this: &mut Host, _, event: &GuestViewEvent, _| this.events.push(event.clone()));
            Host { view, events: Vec::new(), _events: events }
        });
        draw(cx);
        (host, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn events(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<GuestViewEvent> {
        cx.read(|cx| host.read(cx).events.clone())
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn sync(host: &Entity<Host>, cx: &mut VisualTestContext) {
        let view = cx.read(|cx| host.read(cx).view.clone());
        cx.update(|window, cx| view.update(cx, |view, cx| view.sync(window, cx)));
        draw(cx);
    }

    fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
        cx.debug_bounds(selector).is_some()
    }

    fn items(id: &str, agent: &str) -> Vec<String> {
        let session = crate::sharing::joined::conversation_session(id);
        daemon::with_conversation(&session, agent, |c| c.map(|c| c.items.iter().filter_map(|i| i["id"].as_str().map(str::to_owned)).collect()).unwrap_or_default())
    }

    #[gpui::test]
    fn a_live_share_shows_the_bar_the_info_line_and_leave_with_no_composer(cx: &mut TestAppContext) {
        let id = hold("sj-live", "live", json!({}), vec![message("m1", "user", "Fix the QC checkout"), message("m2", "assistant", "On it.")]);
        let (_host, cx) = open(cx, &id);
        for selector in ["guest-bar", "guest-title", "guest-path", "guest-leave", "guest-info", "guest-transcript"] {
            assert!(drawn(cx, selector), "{selector} is drawn");
        }
        for selector in ["guest-close", "guest-ended", "guest-offline", "guest-state", "conversation-composer-area", "conversation-live-stop"] {
            assert!(!drawn(cx, selector), "{selector} is not drawn on a live share");
        }
        assert_eq!(items("local/sj-live", "claude"), ["m1", "m2"]);
    }

    #[gpui::test]
    fn leave_asks_the_window_once_and_a_second_click_does_nothing(cx: &mut TestAppContext) {
        let id = hold("sj-leave", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        click(cx, "guest-leave");
        assert_eq!(events(&host, cx), [GuestViewEvent::Leave("local/sj-leave".to_owned())]);
        click(cx, "guest-leave");
        assert_eq!(events(&host, cx).len(), 1, "a second click while the leave is on its way is not a second call");
    }

    #[gpui::test]
    fn a_row_from_the_host_joins_the_tab_and_a_new_revision_replaces_all_rows(cx: &mut TestAppContext) {
        let id = hold("sj-rows", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        daemon::apply_joined_row_for_test("local", "sj-rows", message("m2", "assistant", "hello"));
        sync(&host, cx);
        assert_eq!(items("local/sj-rows", "claude"), ["m1", "m2"], "share.row puts the row in the tab");
        daemon::apply_joined_row_for_test("local", "sj-rows", message("m2", "assistant", "hello there"));
        assert_eq!(items("local/sj-rows", "claude"), ["m1", "m2"], "a row with a known id replaces it where it stands");
        hold("sj-rows", "live", json!({ "revision": 2 }), vec![message("n1", "user", "after the snapshot")]);
        sync(&host, cx);
        assert_eq!(items("local/sj-rows", "claude"), ["n1"], "a new revision read again replaces every row");
    }

    #[test]
    fn a_row_that_comes_before_the_read_answers_goes_on_top_of_it() {
        daemon::apply_joined_for_test("local", view("sj-early", "live", json!({})));
        daemon::apply_joined_row_for_test("local", "sj-early", message("late", "assistant", "came during the read"));
        assert!(items("local/sj-early", "claude").is_empty(), "nothing is held before the read answers");
        let mut reply = view("sj-early", "live", json!({}));
        reply["rows"] = json!([message("first", "user", "hi")]);
        daemon::hold_joined_for_test("local/sj-early", reply);
        assert_eq!(items("local/sj-early", "claude"), ["first", "late"]);
    }

    #[gpui::test]
    fn an_offline_share_dims_in_place_and_the_strip_takes_the_info_lines_place(cx: &mut TestAppContext) {
        let id = hold("sj-off", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        let before = cx.debug_bounds("guest-transcript").expect("the transcript is drawn");
        assert!(drawn(cx, "guest-info") && !drawn(cx, "guest-offline"));
        daemon::apply_joined_for_test("local", view("sj-off", "offline", json!({ "error": "no route to host" })));
        sync(&host, cx);
        assert!(drawn(cx, "guest-offline"), "the strip says Couldn't connect to the host");
        assert!(!drawn(cx, "guest-info"), "the strip is the bottom line now");
        assert!(drawn(cx, "guest-state") && drawn(cx, "guest-leave"), "the bar says Reconnecting and keeps Leave");
        assert_eq!(cx.debug_bounds("guest-transcript"), Some(before), "nothing moved");
    }

    #[gpui::test]
    fn an_ended_share_stays_as_last_seen_with_its_reason_and_close_in_place_of_leave(cx: &mut TestAppContext) {
        let id = hold("sj-end", "live", json!({}), vec![message("m1", "user", "hi"), asking("t1")]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "conversation-guest-asks-t1"), "a card that asks keeps its buttons in place, faded");
        daemon::apply_joined_for_test("local", view("sj-end", "ended", json!({ "ended": { "reason": "stopped", "at": 1_800_000_000_000u64 } })));
        sync(&host, cx);
        assert!(drawn(cx, "guest-ended") && drawn(cx, "guest-state"));
        assert!(drawn(cx, "guest-close") && !drawn(cx, "guest-leave"), "Leave becomes Close");
        assert!(!drawn(cx, "guest-info"));
        assert_eq!(items("local/sj-end", "claude"), ["m1", "t1"], "the transcript stays as it was last seen");
        click(cx, "guest-close");
        assert_eq!(events(&host, cx), [GuestViewEvent::Close("local/sj-end".to_owned())]);
    }

    #[gpui::test]
    fn a_tab_whose_share_is_gone_says_so_and_offers_close(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, "local/sj-nothing");
        assert!(!drawn(cx, "guest-bar"));
        click(cx, "guest-gone-close");
        assert_eq!(events(&host, cx), [GuestViewEvent::Close("local/sj-nothing".to_owned())]);
    }
}
