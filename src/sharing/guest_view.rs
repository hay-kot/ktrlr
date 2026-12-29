//! The guest tab: a joined share's conversation, read only. It draws the conversation view's own rows (the rows come from the joined
//! share, held as a conversation in `daemon.rs`), under a bar with the host, the agent, the path and Leave. An ended share stays as it
//! was last seen, dimmed, with why it ended, and Leave becomes Close. A share whose link dropped shows the connection strip. The view
//! asks the window to leave or close; the window runs `share.leave`.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::conversation_view::ConversationViewEvent;
use crate::conversation_view::{ConversationView, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::joined::{CONVERSATION_AGENT, JoinedState, JoinedView, conversation_session};
use crate::sharing::proposals::{MAX_BYTES, MAX_WAITING, own_waiting};
use crate::sharing::propose::{Composer, ComposerEvent, Standing};
use crate::sharing::typing::{Pinger, Typist, typing_line};
use crate::sharing::{chat, chat_view};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::{self, Button, ButtonKind, shell, tokens};

/// The pane's `view` id.
pub const VIEW: &str = "shared-conversation";

#[derive(Clone, Debug, PartialEq)]
pub enum GuestViewEvent {
    /// Leave on a live share: the window runs `share.leave`, and the tab stays to show that the share ended.
    Leave(String),
    /// Close on an ended share, or on a tab whose share is gone: the window closes the tab, which forgets the share.
    Close(String),
    /// Send on the composer: the window runs `share.propose` and answers with `propose_finished`.
    Propose { joined: String, text: String },
    /// Withdraw on the guest's own waiting row: the window runs `share.withdraw`.
    Withdraw { joined: String, proposal: String },
    /// The chat button: the share's Chat pane beside this one, or away again.
    ToggleChat(String),
    /// The guest started or stopped typing: the window runs `share.joined_typing` and says nothing if it fails.
    Typing { joined: String, on: bool },
    /// Stop on an Editor's bar: the window runs `share.joined_stop`.
    Stop { joined: String },
    /// An answer on a card of the host's agent: the window runs `share.answer`. How the host took it comes back as the share's `answer_note`.
    Answer { joined: String, ask: String, allow: bool, answers: std::collections::BTreeMap<String, Vec<String>> },
}

impl EventEmitter<GuestViewEvent> for GuestView {}

pub struct GuestView {
    joined: String,
    conversation: Option<Entity<ConversationView>>,
    composer: Entity<Composer>,
    pinger: Pinger,
    _conversation: Option<Subscription>,
    _composer: Subscription,
    /// A Leave is on its way: its button waits so a second click is not a second call.
    leaving: bool,
    /// The Chat pane is on screen, and whether it shows the newest line.
    chat_shown: Option<bool>,
    /// Takes the role note off the bar when its time is up. Dropped when a newer note replaces it.
    _note_clock: Option<Task<()>>,
    /// Added to the clock the role note is timed by: a test moves time on without waiting.
    clock_skew: Duration,
    _watch: Task<()>,
}

impl GuestView {
    pub fn new(joined: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(window, cx));
        let sends = cx.subscribe_in(&composer, window, |this: &mut Self, _, event: &ComposerEvent, _, cx| match event {
            ComposerEvent::Send => this.send(cx),
            ComposerEvent::Edited => this.edited_at(Instant::now(), cx),
            ComposerEvent::Blurred => this.stop_typing(cx),
        });
        let mut view = GuestView {
            joined,
            conversation: None,
            composer,
            pinger: Pinger::default(),
            _conversation: None,
            _composer: sends,
            leaving: false,
            chat_shown: None,
            _note_clock: None,
            clock_skew: Duration::ZERO,
            _watch: daemon::watch_view_in(window, cx, |this: &mut Self, window, cx| this.sync(window, cx)),
        };
        view.sync(window, cx);
        view
    }

    pub fn joined_id(&self) -> &str {
        &self.joined
    }

    fn current(&self) -> Option<JoinedView> {
        daemon::with_joined(|joined| joined.get(&self.joined).cloned())
    }

    /// The share moved: its conversation view follows the host's name. The rows are held under the share's id alone, so the agent's
    /// name arriving later does not change which rows the view reads.
    pub(crate) fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.current() else {
            cx.notify();
            return;
        };
        let host = view.host_name();
        let answers = crate::conversation_view::GuestAnswers { can: view.can_answer() && !view.is_over(), level: view.level, note: view.answer_note.clone() };
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |conversation, cx| {
                conversation.set_host(&host, cx);
                conversation.set_guest_answers(answers, cx);
            });
        } else {
            let session = conversation_session(&self.joined);
            let conversation = cx.new(|cx| ConversationView::guest(&self.joined, &session, CONVERSATION_AGENT, &host, window, cx));
            self._conversation = Some(cx.subscribe_in(&conversation, window, |this: &mut Self, _, event: &ConversationViewEvent, window, cx| match event {
                ConversationViewEvent::WithdrawProposal { proposal } => cx.emit(GuestViewEvent::Withdraw { joined: this.joined.clone(), proposal: proposal.clone() }),
                ConversationViewEvent::EditProposal { text } => this.composer.update(cx, |composer, cx| composer.bring_back(text, window, cx)),
                ConversationViewEvent::GuestAnswer { ask, allow, answers } => {
                    cx.emit(GuestViewEvent::Answer { joined: this.joined.clone(), ask: ask.clone(), allow: *allow, answers: answers.clone() })
                }
                _ => {}
            }));
            conversation.update(cx, |conversation, cx| conversation.set_guest_answers(answers, cx));
            self.conversation = Some(conversation);
        }
        if view.is_over() || self.leaving && view.state != JoinedState::Live {
            self.leaving = false;
        }
        self.time_role_note(&view, cx);
        cx.notify();
    }

    fn now(&self) -> Instant {
        Instant::now() + self.clock_skew
    }

    /// The note is data with an end: a timer redraws the bar when it runs out, since nothing else would.
    fn time_role_note(&mut self, view: &JoinedView, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        self._note_clock = view.role_note_left(self.now()).map(|left| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }

    #[cfg(test)]
    fn move_time_on(&mut self, by: Duration, cx: &mut Context<Self>) {
        self.clock_skew += by;
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.current().filter(|view| view.state == JoinedState::Live && view.can_propose()) else { return };
        let (text, sending) = self.composer.read_with(cx, |composer, cx| (composer.text(cx), composer.is_sending()));
        if text.is_empty() || sending || text.len() > MAX_BYTES || own_waiting(&view.proposals) >= MAX_WAITING {
            return;
        }
        self.stop_typing(cx);
        self.composer.update(cx, |composer, cx| composer.begin_send(text.clone(), cx));
        cx.emit(GuestViewEvent::Propose { joined: self.joined.clone(), text });
    }

    /// Whether the window draws the share's Chat pane beside this one.
    pub fn set_chat_shown(&mut self, shown: Option<bool>, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.chat_shown, shown) != shown {
            cx.notify();
        }
    }

    /// The guest's words changed at `now`: tells the host's daemon they are typing when the role lists it, the first time and then at
    /// most every `REPEAT`, and that they stopped when the box is empty.
    fn edited_at(&mut self, now: Instant, cx: &mut Context<Self>) {
        let allowed = self.current().is_some_and(|view| view.state == JoinedState::Live && view.can_type());
        let empty = self.composer.read(cx).is_empty(cx);
        if let Some(on) = self.pinger.edited(now, empty, allowed) {
            cx.emit(GuestViewEvent::Typing { joined: self.joined.clone(), on });
        }
    }

    fn stop_typing(&mut self, cx: &mut Context<Self>) {
        if let Some(on) = self.pinger.stop() {
            cx.emit(GuestViewEvent::Typing { joined: self.joined.clone(), on });
        }
    }

    /// `share.propose` answered: on success the box empties, on failure its words stay and Send works again.
    pub fn propose_finished(&mut self, ok: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.end_send(ok, window, cx));
    }

    /// `share.withdraw` failed: the row's Withdraw works again.
    pub fn withdraw_failed(&mut self, proposal: &str, cx: &mut Context<Self>) {
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |conversation, cx| conversation.proposal_call_failed(&self.joined, proposal, cx));
        }
    }

    /// `share.leave` failed: Leave works again.
    pub fn leave_failed(&mut self, cx: &mut Context<Self>) {
        self.leaving = false;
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

    fn stop(&self, cx: &mut Context<Self>) {
        if self.current().is_some_and(|view| view.state == JoinedState::Live && view.can_stop()) {
            cx.emit(GuestViewEvent::Stop { joined: self.joined.clone() });
        }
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
        let stop = (view.can_stop() && !over).then(|| {
            let agent = view.agent_name();
            let quiet = !view.working || view.state != JoinedState::Live;
            let button = Button::new("guest-stop", "Stop", ButtonKind::Secondary).compact().disabled(quiet).on_click(cx.listener(|this, _, _, cx| this.stop(cx)));
            if quiet { button.tip(format!("{agent} is not working")) } else { button.tip(format!("Stop {agent}")) }
        });
        let role_chip = view.role.filter(|_| !over).map(|role| div().id("guest-role").debug_selector(|| "guest-role".into()).flex_none().child(ui::chip(role.label(), None, ui::Tone::Neutral)));
        let aside = self.view_aside(view, over);
        let state_chip = if over {
            Some(ui::chip("Share ended", None, ui::Tone::Neutral))
        } else if view.state == JoinedState::Offline {
            Some(ui::chip("Reconnecting", None, ui::Tone::Neutral))
        } else {
            None
        };
        let unread = if self.chat_shown == Some(true) { 0 } else { chat::unread_of(&self.joined) };
        let chat =
            chat_view::button("guest-chat", &view.agent_name(), unread, self.chat_shown.is_some()).on_click(cx.listener(|this, _, _, cx| cx.emit(GuestViewEvent::ToggleChat(this.joined.clone()))));
        // In a narrow pane the words give way and the controls stay: a guest can always leave.
        let words = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(z(space::ROW))
            .overflow_hidden()
            .child(guest_avatar(view.host_initial(), None, ("guest-avatar", 0)))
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
            .children(aside.map(|(id, words)| div().id(id).debug_selector(move || id.into()).min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(words)))
            .children(role_chip)
            .children(state_chip.map(|chip| div().id("guest-state").debug_selector(|| "guest-state".into()).flex_none().child(chip)));
        let controls = div().flex().flex_none().items_center().gap(z(space::ROW)).child(chat).children(stop).child(leave);
        shell::bar().id("guest-bar").debug_selector(|| "guest-bar".into()).child(words).child(controls)
    }

    /// The one line of dim words the bar keeps after the title: what the host just did to the role while the note shows, else the path.
    /// One slot for both, so the bar never gains a row or a width when the note comes.
    fn view_aside(&self, view: &JoinedView, over: bool) -> Option<(&'static str, String)> {
        if over {
            return None;
        }
        view.shown_role_note(self.now()).map(|note| ("guest-role-note", note)).or_else(|| view.path_words().map(|path| ("guest-path", path)))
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
                .flex_none()
                .items_center()
                .gap(z(space::ROW))
                .h(z(shell::FOOTER))
                .px(z(shell::BAR_PAD))
                .border_t_1()
                .border_color(c("border"))
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("muted"))
                .child(div().flex_1().min_w_0().truncate().child(format!("This share has ended. {why}")))
                .child(div().flex_none().text_color(c("dim")).child("This is the last you saw; it is not saved."))
                .into_any_element();
        }
        if view.state == JoinedState::Offline {
            let error = view.error.clone().filter(|e| !e.trim().is_empty()).unwrap_or_else(|| "the link dropped".to_owned());
            if let Some(strip) = ui::connection_strip::strip("guest-offline", vec![ui::connection_strip::line(&host, &error)]) {
                return strip;
            }
        }
        let now = ui::time::now().max(0) as u64 * 1000;
        let lead = lead_words(view);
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
            .child(div().id("guest-info-lead").debug_selector(|| "guest-info-lead".into()).flex_1().min_w_0().truncate().child(lead))
            .child(div().id("guest-approves").debug_selector(|| "guest-approves".into()).flex_none().child(approval_caption(view)))
            .child(div().min_w_0().truncate().child(format!("Shared by {host}{ends}")))
            .into_any_element()
    }
}

/// The footer's first item: whose agent this is.
fn lead_words(view: &JoinedView) -> String {
    format!("{}'s agent {}", view.host_name(), view.agent_name())
}

/// The others who type, as the line above the box draws them: the host on the neutral disc, a guest in its colour. A daemon older than
/// `typists` sends names only, which draw on the neutral disc.
fn typists_of(view: &JoinedView) -> Vec<Typist> {
    if view.typists.is_empty() {
        return view.typing.iter().map(|name| Typist { name: name.clone(), guest: None }).collect();
    }
    view.typists.iter().map(|t| Typist { name: t.name.clone(), guest: Some(t.id).filter(|id| *id > 0) }).collect()
}

/// What the footer says about who decides on a guest's messages.
fn approval_caption(view: &JoinedView) -> String {
    let host = view.host_name();
    if view.can_send() {
        format!("Goes straight to {} on {host}'s computer", view.agent_name())
    } else if view.can_propose() {
        format!("{host} approves each message")
    } else {
        format!("{host} lets you read along")
    }
}

/// Whether the composer can send, and the words that say why it cannot.
fn standing_of(view: &JoinedView) -> Standing {
    match view.state {
        JoinedState::Live if !view.can_propose() => Standing::ReadOnly(format!("{} set you to {}", view.host_name(), view.role.map_or("Viewer", |role| role.label()))),
        JoinedState::Live => Standing::Live,
        JoinedState::Offline => Standing::Closed(format!("Not connected to {}", view.host_name())),
        _ => Standing::Closed("This share has ended".to_owned()),
    }
}

impl Render for GuestView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().id("guest-view").size_full().flex().flex_col().bg(c("surface"));
        let Some(view) = self.current() else {
            if !daemon::with_joined(|joined| joined.listed) {
                return div().id("guest-loading").debug_selector(|| "guest-loading".into()).size_full().bg(c("surface"));
            }
            let close = Button::new("guest-gone-close", "Close", ButtonKind::Secondary).on_click(cx.listener(|this, _, _, cx| this.close(cx)));
            return root
                .child(ui::empty_state("This shared conversation is closed", Some("A share does not survive a restart, and nothing of it is saved.".into())))
                .child(div().flex().flex_none().justify_center().pb(z(space::TURN)).child(close));
        };
        let over = view.is_over();
        let dimmed = over || view.state == JoinedState::Offline;
        let transcript =
            div().id("guest-transcript").debug_selector(|| "guest-transcript".into()).flex_1().min_h_0().when(dimmed, |d| d.opacity(tokens::fade::INACTIVE)).children(self.conversation.clone());
        let host = view.host_name();
        let standing = standing_of(&view);
        let waiting = own_waiting(&view.proposals);
        let agent = view.agent_name();
        let composer = self.composer.update(cx, |composer, cx| composer.render_box(&host, &agent, &standing, view.can_send(), waiting, window, cx));
        let lane = z(crate::markdown::reader::conversation_settings().width);
        let composer_area = div()
            .id("guest-composer-area")
            .debug_selector(|| "guest-composer-area".into())
            .flex()
            .flex_none()
            .justify_center()
            .px(z(space::TOP))
            .pb(z(space::TOP))
            .child(div().w_full().max_w(lane).flex().flex_col().child(typing_line("guest-typing-line", &typists_of(&view))).child(composer));
        root.child(self.bar(&view, over, cx)).child(transcript).child(composer_area).child(self.footer(&view))
    }
}

#[cfg(test)]
mod tests {
    use super::{GuestView, GuestViewEvent};
    use crate::conversation_image::Loaded;
    use crate::daemon;
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div, px};
    use serde_json::{Value, json};
    use std::time::Duration;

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

    fn hold_raw(id: &str, mut reply: Value, rows: Vec<Value>) {
        reply["rows"] = Value::Array(rows);
        daemon::apply_joined_for_test("local", reply.clone());
        daemon::hold_joined_for_test(&format!("local/{id}"), reply);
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

    fn items(id: &str) -> Vec<String> {
        let session = crate::sharing::joined::conversation_session(id);
        daemon::with_conversation(&session, crate::sharing::joined::CONVERSATION_AGENT, |c| c.map(|c| c.items.iter().filter_map(|i| i["id"].as_str().map(str::to_owned)).collect()).unwrap_or_default())
    }

    #[gpui::test]
    fn a_live_share_shows_the_bar_the_info_line_and_the_guests_own_composer_and_leave(cx: &mut TestAppContext) {
        let id = hold("sj-live", "live", json!({}), vec![message("m1", "user", "Fix the QC checkout"), message("m2", "assistant", "On it.")]);
        let (_host, cx) = open(cx, &id);
        for selector in ["guest-bar", "guest-title", "guest-path", "guest-leave", "guest-info", "guest-transcript", "guest-composer-area", "guest-composer", "guest-approves"] {
            assert!(drawn(cx, selector), "{selector} is drawn");
        }
        for selector in ["guest-close", "guest-ended", "guest-offline", "guest-state", "conversation-composer-area", "conversation-live-stop"] {
            assert!(!drawn(cx, selector), "{selector} is not drawn on a live share");
        }
        assert_eq!(items("local/sj-live"), ["m1", "m2"]);
    }

    fn long_history(count: usize) -> Vec<Value> {
        (0..count).map(|i| message(&format!("h{i}"), "assistant", &format!("Reply {i}.\n\nA second paragraph so each reply takes a few lines."))).collect()
    }

    fn end_state(host: &Entity<Host>, cx: &mut VisualTestContext) -> (bool, gpui::Pixels) {
        cx.read(|cx| host.read(cx).view.read(cx).conversation.as_ref().map(|c| c.read(cx).end_state()).expect("the conversation is built"))
    }

    #[gpui::test]
    fn a_long_snapshot_opens_at_the_newest_message_and_a_new_snapshot_and_a_new_row_keep_it_there(cx: &mut TestAppContext) {
        let id = hold("sj-long", "live", json!({}), long_history(400));
        let (host, cx) = open(cx, &id);
        let (following, below) = end_state(&host, cx);
        assert!(following && below <= px(1.0), "the first frame is at the end: following {following}, {below:?} below");

        let mut more = long_history(450);
        more.push(message("fresh", "assistant", "newest"));
        hold("sj-long", "live", json!({ "revision": 2 }), more);
        sync(&host, cx);
        let (following, below) = end_state(&host, cx);
        assert!(following && below <= px(1.0), "a returning guest's snapshot lands at the end: following {following}, {below:?} below");

        daemon::apply_joined_row_for_test("local", "sj-long", message("later", "assistant", "one more"));
        sync(&host, cx);
        let (following, below) = end_state(&host, cx);
        assert!(following && below <= px(1.0), "a new row keeps the end in view");
    }

    #[gpui::test]
    fn a_guest_that_scrolled_up_stays_there_when_a_row_arrives(cx: &mut TestAppContext) {
        let id = hold("sj-up", "live", json!({}), long_history(400));
        let (host, cx) = open(cx, &id);
        cx.read(|cx| host.read(cx).view.read(cx).conversation.as_ref().map(|c| c.read(cx).scroll_feed_by(-px(3000.0))));
        draw(cx);
        let (following, before) = end_state(&host, cx);
        assert!(!following && before > px(1000.0));
        daemon::apply_joined_row_for_test("local", "sj-up", message("later", "assistant", "one more"));
        sync(&host, cx);
        let (following, after) = end_state(&host, cx);
        assert!(!following, "a guest reading older rows is not pulled down");
        assert!(after >= before, "the rows they read stay where they are");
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
        assert_eq!(items("local/sj-rows"), ["m1", "m2"], "share.row puts the row in the tab");
        daemon::apply_joined_row_for_test("local", "sj-rows", message("m2", "assistant", "hello there"));
        assert_eq!(items("local/sj-rows"), ["m1", "m2"], "a row with a known id replaces it where it stands");
        hold("sj-rows", "live", json!({ "revision": 2 }), vec![message("n1", "user", "after the snapshot")]);
        sync(&host, cx);
        assert_eq!(items("local/sj-rows"), ["n1"], "a new revision read again replaces every row");
    }

    #[test]
    fn a_row_that_comes_before_the_read_answers_goes_on_top_of_it() {
        daemon::apply_joined_for_test("local", view("sj-early", "live", json!({})));
        daemon::apply_joined_row_for_test("local", "sj-early", message("late", "assistant", "came during the read"));
        assert!(items("local/sj-early").is_empty(), "nothing is held before the read answers");
        let mut reply = view("sj-early", "live", json!({}));
        reply["rows"] = json!([message("first", "user", "hi")]);
        daemon::hold_joined_for_test("local/sj-early", reply);
        assert_eq!(items("local/sj-early"), ["first", "late"]);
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
        assert_eq!(items("local/sj-end"), ["m1", "t1"], "the transcript stays as it was last seen");
        click(cx, "guest-close");
        assert_eq!(events(&host, cx), [GuestViewEvent::Close("local/sj-end".to_owned())]);
    }

    #[gpui::test]
    fn a_share_the_host_removed_you_from_ends_the_tab_with_the_hosts_name_and_the_time(cx: &mut TestAppContext) {
        let id = hold("sj-removed", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        daemon::apply_joined_for_test("local", view("sj-removed", "ended", json!({ "ended": { "reason": "removed", "at": 1_800_000_000_000u64 } })));
        sync(&host, cx);
        assert!(drawn(cx, "guest-ended") && drawn(cx, "guest-close") && !drawn(cx, "guest-leave"), "the tab shows the end and offers Close");
        let said = daemon::with_joined(|j| j.get("local/sj-removed").and_then(|v| v.ended_words(|_| "10:41".to_owned()))).expect("the share ended");
        assert_eq!(said, "Priya removed you at 10:41");
        let lost = view("sj-lost", "ended", json!({ "ended": { "reason": "host_unreachable", "at": 5 } }));
        daemon::apply_joined_for_test("local", lost);
        assert_eq!(daemon::with_joined(|j| j.get("local/sj-lost").and_then(|v| v.ended_words(|_| "10:41".to_owned()))).as_deref(), Some("Lost the connection to Priya at 10:41"));
    }

    #[gpui::test]
    fn a_tab_whose_share_is_gone_says_so_and_offers_close(cx: &mut TestAppContext) {
        daemon::mark_joined_listed_for_test();
        let (host, cx) = open(cx, "local/sj-nothing");
        assert!(!drawn(cx, "guest-bar"));
        click(cx, "guest-gone-close");
        assert_eq!(events(&host, cx), [GuestViewEvent::Close("local/sj-nothing".to_owned())]);
    }

    #[gpui::test]
    fn leave_works_again_once_the_window_says_it_failed(cx: &mut TestAppContext) {
        let id = hold("sj-fail", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        click(cx, "guest-leave");
        let view = cx.read(|cx| host.read(cx).view.clone());
        cx.update(|_, cx| view.update(cx, |view, cx| view.leave_failed(cx)));
        click(cx, "guest-leave");
        assert_eq!(events(&host, cx).len(), 2, "the second Leave is a call again");
    }

    #[gpui::test]
    fn the_ended_line_is_as_tall_as_the_info_line_and_nothing_moves(cx: &mut TestAppContext) {
        let id = hold("sj-tall", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        let (info, transcript) = (cx.debug_bounds("guest-info").unwrap(), cx.debug_bounds("guest-transcript").unwrap());
        daemon::apply_joined_for_test("local", view("sj-tall", "ended", json!({ "ended": { "reason": "stopped", "at": 1_800_000_000_000u64 } })));
        sync(&host, cx);
        let ended = cx.debug_bounds("guest-ended").unwrap();
        assert_eq!((ended.size.height, ended.origin.y), (info.size.height, info.origin.y), "the same slot, the same height");
        assert_eq!(cx.debug_bounds("guest-transcript"), Some(transcript), "the transcript does not move");
    }

    #[gpui::test]
    fn a_failed_image_is_asked_for_again_once_the_host_has_sent_it(cx: &mut TestAppContext) {
        let with_image = |available: bool| {
            let mut row = message("m1", "user", "look");
            row["images"] = json!([{ "id": "img-1", "name": "shot.png", "media_type": "image/png", "available": available }]);
            row
        };
        let loaded = |host: &Entity<Host>, cx: &mut VisualTestContext| {
            let view = cx.read(|cx| host.read(cx).view.clone());
            cx.read(|cx| view.read(cx).conversation.clone().map(|c| c.read(cx).image_loaded("img-1").cloned()))
        };
        let id = hold("sj-image", "live", json!({ "revision": 1 }), vec![with_image(true)]);
        let (host, cx) = open(cx, &id);
        draw(cx);
        assert!(matches!(loaded(&host, cx), Some(Some(Loaded::Failed))), "no daemon under test: the load failed");
        hold("sj-image", "live", json!({ "revision": 2 }), vec![with_image(false)]);
        sync(&host, cx);
        assert!(matches!(loaded(&host, cx), Some(None)), "an image that is not available again forgets its failed load");
        hold("sj-image", "live", json!({ "revision": 3 }), vec![with_image(true)]);
        sync(&host, cx);
        assert!(matches!(loaded(&host, cx), Some(Some(Loaded::Failed | Loaded::Loading))), "the image is asked for again");
    }

    #[test]
    fn the_rows_stay_under_the_share_when_the_agents_name_arrives_and_forget_removes_them_all() {
        let session = crate::sharing::joined::conversation_session("local/sj-key");
        let held = |agent: &str| daemon::with_conversation(&session, agent, |c| c.is_some());
        let mut early = view("sj-key", "live", json!({}));
        early.as_object_mut().unwrap().remove("agent");
        hold_raw("sj-key", early, vec![message("a", "user", "before the welcome")]);
        hold("sj-key", "live", json!({ "revision": 2 }), vec![message("b", "user", "after it")]);
        assert_eq!(items("local/sj-key"), ["b"]);
        assert!(!held("agent") && !held("claude"), "no copy under a name that changes");
        daemon::forget_joined("local/sj-key");
        assert!(!held(crate::sharing::joined::CONVERSATION_AGENT), "forget removes the rows");
        assert!(daemon::with_joined(|j| j.get("local/sj-key").is_none()));
    }

    #[gpui::test]
    fn every_card_that_asks_is_faded_and_inert_for_a_guest(cx: &mut TestAppContext) {
        let plan = json!({ "id": "plan", "kind": "tool", "tool": { "name": "ExitPlanMode", "input": { "plan": "1. Add the table" }, "output": "", "status": "asking", "request": "r-plan" } });
        let question = json!({ "id": "ask", "kind": "tool", "tool": { "name": "AskUserQuestion", "output": "", "status": "asking", "request": "r-ask",
            "input": { "questions": [{ "question": "Which one?", "header": "Pick", "options": [{ "label": "a", "description": "A" }, { "label": "b", "description": "B" }] }] } } });
        let with_request = json!({ "id": "run", "kind": "tool", "tool": { "name": "Bash", "input": { "command": "ls" }, "output": "", "status": "asking", "request": "r-run" } });
        let id = hold("sj-cards", "live", json!({}), vec![plan, question, with_request, asking("bare")]);
        let (host, cx) = open(cx, &id);
        for selector in ["conversation-guest-asks-plan", "conversation-guest-asks-ask", "conversation-guest-asks-run", "conversation-guest-asks-bare"] {
            assert!(drawn(cx, selector), "{selector} is faded and inert");
        }
        let built = cx.read(|cx| host.read(cx).view.read(cx).conversation.as_ref().map(|c| c.read(cx).answer_cards()));
        assert_eq!(built, Some(0), "no answer card exists for a guest to type into");
    }

    #[gpui::test]
    fn an_editor_that_may_answer_allows_and_declines_and_a_host_only_ask_lets_it_only_decline(cx: &mut TestAppContext) {
        let run = json!({ "id": "run", "kind": "tool", "tool": { "name": "Bash", "input": { "command": "ls" }, "output": "", "status": "asking", "share_ask": "a1", "reason": "List the folder" } });
        let wide = json!({ "id": "wide", "kind": "tool", "tool": { "name": "Bash", "input": { "command": "rm" }, "output": "", "status": "asking", "share_ask": "a2", "host_only": true } });
        let id = hold("sj-answer", "live", json!({ "role": "editor", "can": ["propose", "answer"], "level": "editors" }), vec![run, wide]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "conversation-ask-reason-run"), "the agent's reason shows on the ask");
        assert!(!drawn(cx, "conversation-ask-reason-wide"), "an ask without one shows none");
        click(cx, "conversation-allow-run");
        click(cx, "conversation-allow-wide");
        click(cx, "conversation-decline-wide");
        let answers: Vec<(String, bool)> = events(&host, cx)
            .into_iter()
            .filter_map(|e| match e {
                GuestViewEvent::Answer { ask, allow, answers, .. } if answers.is_empty() => Some((ask, allow)),
                _ => None,
            })
            .collect();
        assert_eq!(answers, [("a1".to_owned(), true), ("a2".to_owned(), false)], "a host-only ask takes a decline and never an allow");
    }

    #[gpui::test]
    fn a_guest_that_may_not_answer_reads_who_can_and_a_refused_answer_says_why(cx: &mut TestAppContext) {
        let run = || json!({ "id": "run", "kind": "tool", "tool": { "name": "Bash", "input": { "command": "ls" }, "output": "", "status": "asking", "share_ask": "a1" } });
        let id = hold("sj-faded", "live", json!({ "role": "participant", "can": ["propose"], "level": "editors" }), vec![run()]);
        let (host, cx) = open(cx, &id);
        click(cx, "conversation-allow-run");
        click(cx, "conversation-decline-run");
        assert!(!events(&host, cx).iter().any(|e| matches!(e, GuestViewEvent::Answer { .. })), "a participant answers nothing");
        assert!(!drawn(cx, "conversation-guest-refused-run"));

        hold("sj-faded", "live", json!({ "role": "editor", "can": ["answer"], "level": "editors", "revision": 2, "answer_note": "Only Priya can answer now" }), vec![run()]);
        sync(&host, cx);
        assert!(drawn(cx, "conversation-guest-refused-run"), "the host's word on the last answer shows under the card");
        let long = "Typed answers need the host's yes for Editors: pick one of the options";
        assert_eq!(crate::conversation_view::refusal_words_for_test(long), long, "the whole reason shows");
    }

    #[gpui::test]
    fn a_question_is_a_live_card_for_an_editor_and_its_answers_go_as_an_allow(cx: &mut TestAppContext) {
        let question = json!({ "id": "ask", "kind": "tool", "tool": { "name": "AskUserQuestion", "output": "", "status": "asking", "share_ask": "a3",
            "input": { "questions": [{ "question": "Which one?", "header": "Pick", "options": [{ "label": "a", "description": "A" }, { "label": "b", "description": "B" }] }] } } });
        let id = hold("sj-question", "live", json!({ "role": "editor", "can": ["answer"], "level": "skip" }), vec![question]);
        let (host, cx) = open(cx, &id);
        let built = cx.read(|cx| host.read(cx).view.read(cx).conversation.as_ref().map(|c| c.read(cx).answer_cards()));
        assert_eq!(built, Some(1), "the Editor gets the card to answer with");
        assert!(drawn(cx, "question-own-words-off-ask-0"), "a guest's typed words need the host, so the row says so before a pick");
    }

    #[test]
    fn a_settled_ask_says_who_answered_it() {
        let tool = |status: &str| json!({ "name": "Bash", "status": status, "answered_by": { "name": "Alex Kim" } });
        assert_eq!(crate::conversation_view::answered_by_words_for_test(&tool("completed")).as_deref(), Some("Allowed by Alex Kim"));
        assert_eq!(crate::conversation_view::answered_by_words_for_test(&tool("denied")).as_deref(), Some("Declined by Alex Kim"));
        assert_eq!(crate::conversation_view::answered_by_words_for_test(&tool("asking")), None);
        assert_eq!(crate::conversation_view::answered_by_words_for_test(&json!({ "status": "completed" })), None, "the host's own answers carry no name");
    }

    fn mine(id: &str, state: &str, text: &str) -> Value {
        json!({ "id": id, "author": 2, "author_name": "Alex", "text": text, "at": 1, "state": state, "mine": true })
    }

    fn mine_as(id: &str, text: &str, item: &str) -> Value {
        let mut raw = mine(id, "approved", text);
        raw["item"] = json!(item);
        raw
    }

    fn theirs(id: &str, state: &str, text: &str) -> Value {
        json!({ "id": id, "author": 3, "author_name": "Sam Ortiz", "text": text, "at": 2, "state": state, "mine": false })
    }

    fn proposals(list: Vec<Value>) -> Value {
        json!({ "proposals": list })
    }

    fn type_in(host: &Entity<Host>, cx: &mut VisualTestContext, text: &str) {
        let composer = cx.read(|cx| host.read(cx).view.read(cx).composer.clone());
        cx.update(|window, cx| composer.update(cx, |composer, cx| composer.set_text(text, window, cx)));
        draw(cx);
    }

    fn composer_text(host: &Entity<Host>, cx: &mut VisualTestContext) -> String {
        let composer = cx.read(|cx| host.read(cx).view.read(cx).composer.clone());
        cx.read(|cx| composer.read(cx).text(cx))
    }

    fn view_of(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<GuestView> {
        cx.read(|cx| host.read(cx).view.clone())
    }

    fn proposal_rows(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<(String, crate::sharing::proposals::GuestLook)> {
        let view = view_of(host, cx);
        cx.read(|cx| view.read(cx).conversation.as_ref().map(|conversation| conversation.read(cx).proposal_rows()).unwrap_or_default())
    }

    fn news(host: &Entity<Host>, cx: &mut VisualTestContext, id: &str, state: &str, extra: Value) {
        daemon::apply_joined_for_test("local", view(id, state, extra));
        sync(host, cx);
    }

    /// t-vyyd89mt: the host says only that its agent works, so the guest's line said Working under an open ask. The open ask among the
    /// rows says it waits, with words for a guest who may answer and one who may not; a host older than the app sends the same rows.
    #[gpui::test]
    fn the_live_line_says_the_agent_waits_for_an_answer_while_an_ask_is_open(cx: &mut TestAppContext) {
        let head = |id: &str| {
            let session = crate::sharing::joined::conversation_session(id);
            daemon::with_conversation(&session, crate::sharing::joined::CONVERSATION_AGENT, |c| c.map(|c| (c.view["status"].clone(), c.view["activity"].clone()))).expect("held")
        };
        let answered = || json!({ "id": "run", "kind": "tool", "tool": { "name": "Bash", "input": { "command": "cargo test" }, "output": "ok", "status": "done" } });
        let waits = (json!("blocked"), json!("Waiting for an answer"));
        for role in [json!({ "role": "editor", "can": ["propose", "send", "stop"], "working": true }), json!({ "role": "viewer", "can": [], "working": true })] {
            let id = hold("sj-waits", "live", role, vec![message("m1", "user", "run the tests"), asking("run")]);
            let (host, cx) = open(cx, &id);
            assert_eq!(head(&id), waits, "an Editor and a Viewer read the same words");
            assert!(drawn(cx, "conversation-live"), "the line shows while the agent waits");

            daemon::apply_joined_row_for_test("local", "sj-waits", answered());
            sync(&host, cx);
            assert_eq!(head(&id), (json!("working"), json!("Working")), "an answered ask leaves the agent working");
            daemon::apply_joined_row_for_test("local", "sj-waits", asking("run-2"));
            assert_eq!(head(&id), waits, "a new ask waits again");
            daemon::apply_joined_row_for_test("local", "sj-waits", message("m2", "user", "go on"));
            assert_eq!(head(&id), (json!("working"), json!("Working")), "an ask cut off in an earlier turn is no wait in the next");
            news(&host, cx, "sj-waits", "live", json!({ "working": false }));
            assert_eq!(head(&id), (json!("idle"), Value::Null), "an ask left over from a turn that ended is no wait");
        }
    }

    #[gpui::test]
    fn the_composer_takes_text_only_and_says_who_approves_before_the_agent_sees_it(cx: &mut TestAppContext) {
        let id = hold("sj-words", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        let view = view_of(&host, cx);
        let composer = cx.read(|cx| view.read(cx).composer.clone());
        assert_eq!(cx.read(|cx| composer.read(cx).placeholder().to_owned()), "Suggest a message. Priya approves it before claude sees it.");
        assert!(drawn(cx, "guest-approves"), "the line under it says who approves each message");
        for selector in ["conversation-composer-area", "conversation-share", "conversation-send-ready", "conversation-attach"] {
            assert!(!drawn(cx, selector), "{selector}: no attachments, model, mode or shell for a guest");
        }
    }

    fn bounds_of(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
    }

    #[gpui::test]
    fn a_viewers_composer_stays_in_place_faded_and_held_with_the_hosts_words_and_the_same_bounds(cx: &mut TestAppContext) {
        let id = hold("sj-role", "live", json!({ "role": "participant", "can": ["propose"] }), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        let (composer_before, area_before, footer_before) = (bounds_of(cx, "guest-composer"), bounds_of(cx, "guest-composer-area"), bounds_of(cx, "guest-info"));
        assert!(drawn(cx, "guest-composer-send-rest") && drawn(cx, "guest-role"), "a participant has the role chip and a send that waits for text");

        news(&host, cx, "sj-role", "live", json!({ "role": "viewer", "can": [], "revision": 1 }));
        assert_eq!(
            (bounds_of(cx, "guest-composer"), bounds_of(cx, "guest-composer-area"), bounds_of(cx, "guest-info")),
            (composer_before, area_before, footer_before),
            "no layout shift: the composer keeps its place and size"
        );
        assert!(drawn(cx, "guest-composer-send-held"), "the send is held, not gone");
        let view = view_of(&host, cx);
        let composer = cx.read(|cx| view.read(cx).composer.clone());
        assert_eq!(cx.read(|cx| composer.read(cx).placeholder().to_owned()), "You are reading along.");
        assert!(drawn(cx, "guest-role"), "the chip stays");
        type_in(&host, cx, "hello");
        assert!(!drawn(cx, "guest-composer-send-ready"), "a viewer's words never make Send ready");
        view.update(cx, |view, cx| view.send(cx));
        assert!(events(&host, cx).is_empty(), "and nothing is proposed");
    }

    const EDITOR: &str = r#"{ "role": "editor", "can": ["propose", "send", "stop", "typing"], "working": true }"#;

    #[gpui::test]
    fn an_editor_gets_stop_and_the_straight_through_caption_without_moving_the_bar_and_a_participant_gets_neither(cx: &mut TestAppContext) {
        let participant = hold("sj-stop", "live", json!({ "role": "participant", "can": ["propose", "typing"], "working": true }), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &participant);
        assert!(!drawn(cx, "guest-stop"), "a participant has no Stop");
        let (bar, leave, composer, transcript) =
            (cx.debug_bounds("guest-bar").unwrap(), cx.debug_bounds("guest-leave").unwrap(), cx.debug_bounds("guest-composer-area").unwrap(), cx.debug_bounds("guest-transcript").unwrap());

        news(&host, cx, "sj-stop", "live", serde_json::from_str(EDITOR).unwrap());
        assert!(drawn(cx, "guest-stop"), "an Editor's can lists stop");
        assert_eq!(
            (cx.debug_bounds("guest-bar"), cx.debug_bounds("guest-leave"), cx.debug_bounds("guest-composer-area"), cx.debug_bounds("guest-transcript")),
            (Some(bar), Some(leave), Some(composer), Some(transcript)),
            "the bar and the box stay put"
        );
        click(cx, "guest-stop");
        assert_eq!(events(&host, cx), [GuestViewEvent::Stop { joined: "local/sj-stop".to_owned() }]);

        news(&host, cx, "sj-stop", "live", json!({ "role": "editor", "can": ["propose", "send", "stop", "typing"], "working": false }));
        click(cx, "guest-stop");
        assert_eq!(events(&host, cx).len(), 1, "while the agent is idle Stop is faded and sends nothing");
        assert_eq!(cx.debug_bounds("guest-bar"), Some(bar));

        news(&host, cx, "sj-stop", "live", json!({ "role": "participant", "can": ["propose", "typing"] }));
        assert!(!drawn(cx, "guest-stop"), "a role that took stop away takes the button");
    }

    #[gpui::test]
    fn a_proposal_the_host_approved_and_could_not_deliver_shows_not_delivered_in_place(cx: &mut TestAppContext) {
        use crate::sharing::proposals::GuestLook;
        let id = hold("sj-undelivered", "live", proposals(vec![mine("p1", "waiting", "Print the rates")]), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        let waiting = cx.debug_bounds("conversation-bubble-proposal-2-p1").unwrap();
        let mut failed = mine("p1", "approved", "Print the rates");
        failed["not_sent"] = json!("codex is not running");
        news(&host, cx, "sj-undelivered", "live", proposals(vec![failed]));
        assert_eq!(proposal_rows(&host, cx), [("p1".to_owned(), GuestLook::NotDelivered)]);
        assert!(drawn(cx, "conversation-proposal-caption-2-p1") && !drawn(cx, "conversation-withdraw-2-p1"), "the caption says so and Withdraw is gone");
        assert_eq!(cx.debug_bounds("conversation-bubble-proposal-2-p1"), Some(waiting), "the bubble stays where it was");
    }

    #[test]
    fn the_footer_says_who_decides_by_what_the_host_lets_the_guest_do() {
        let view = |raw: Value| serde_json::from_value::<crate::sharing::joined::JoinedView>(raw).unwrap();
        assert_eq!(super::approval_caption(&view(json!({ "id": "a", "host": "Priya", "role": "participant", "can": ["propose"] }))), "Priya approves each message");
        assert_eq!(super::approval_caption(&view(json!({ "id": "a", "host": "Priya", "role": "viewer", "can": [] }))), "Priya lets you read along");
        assert_eq!(super::approval_caption(&view(json!({ "id": "a", "host": "Priya" }))), "Priya approves each message", "an older host");
        assert_eq!(
            super::approval_caption(&view(json!({ "id": "a", "host": "Priya", "agent": "codex", "role": "editor", "can": ["propose", "send", "stop", "typing"] }))),
            "Goes straight to codex on Priya's computer"
        );
        assert_eq!(
            super::approval_caption(&view(json!({ "id": "a", "host": "Priya", "role": "editor", "can": ["propose", "stop", "typing"] }))),
            "Priya approves each message",
            "an Editor whose messages wait is told the truth"
        );
        let standing = super::standing_of(&view(json!({ "id": "a", "host": "Priya", "state": "live", "role": "viewer", "can": [] })));
        assert_eq!(standing, crate::sharing::propose::Standing::ReadOnly("Priya set you to Viewer".to_owned()));
    }

    #[gpui::test]
    fn the_role_note_shows_in_the_paths_place_for_five_seconds_and_then_the_path_is_back(cx: &mut TestAppContext) {
        let id = hold("sj-note", "live", json!({ "role": "viewer", "can": [], "role_note": "Priya made you a Viewer", "role_note_at": 5 }), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "guest-role-note") && !drawn(cx, "guest-path"), "the note takes the path's place in the bar");
        let view = view_of(&host, cx);
        view.update(cx, |view, cx| view.move_time_on(std::time::Duration::from_secs(4), cx));
        draw(cx);
        assert!(drawn(cx, "guest-role-note"), "still there at four seconds");
        view.update(cx, |view, cx| view.move_time_on(std::time::Duration::from_secs(2), cx));
        draw(cx);
        assert!(!drawn(cx, "guest-role-note") && drawn(cx, "guest-path"), "gone at six, and the path is back");
    }

    #[gpui::test]
    fn send_proposes_the_text_exactly_as_written_once_and_the_box_empties_when_the_host_took_it(cx: &mut TestAppContext) {
        let id = hold("sj-send", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "guest-composer-send-rest"), "nothing to send yet");
        type_in(&host, cx, "/clear");
        assert!(drawn(cx, "guest-composer-send-ready"));
        click(cx, "guest-composer-send-ready");
        assert_eq!(events(&host, cx), [GuestViewEvent::Propose { joined: "local/sj-send".to_owned(), text: "/clear".to_owned() }], "a leading / is plain text, sent as written");
        assert!(drawn(cx, "guest-composer-send-held"), "a send on its way holds the button");
        click(cx, "guest-composer-send-held");
        assert_eq!(events(&host, cx).len(), 1, "a second click is not a second call");

        let view = view_of(&host, cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.propose_finished(false, window, cx)));
        draw(cx);
        assert_eq!(composer_text(&host, cx), "/clear", "a failed send keeps the words");
        click(cx, "guest-composer-send-ready");
        assert_eq!(events(&host, cx).len(), 2);
        cx.update(|window, cx| view.update(cx, |view, cx| view.propose_finished(true, window, cx)));
        draw(cx);
        assert_eq!(composer_text(&host, cx), "", "a sent message empties the box");
        assert!(drawn(cx, "guest-composer-send-rest"));
    }

    #[gpui::test]
    fn words_written_while_a_send_was_on_its_way_are_not_lost_when_it_lands(cx: &mut TestAppContext) {
        let id = hold("sj-more", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        type_in(&host, cx, "first");
        click(cx, "guest-composer-send-ready");
        type_in(&host, cx, "first and more");
        let view = view_of(&host, cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.propose_finished(true, window, cx)));
        draw(cx);
        assert_eq!(composer_text(&host, cx), "first and more");
    }

    #[gpui::test]
    fn three_waiting_fade_the_send_with_the_hosts_name_in_its_tooltip_and_nothing_is_sent(cx: &mut TestAppContext) {
        let three = proposals(vec![mine("p1", "waiting", "a"), mine("p2", "waiting", "b"), mine("p3", "waiting", "c"), theirs("q1", "waiting", "not mine")]);
        let id = hold("sj-three", "live", three, vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        type_in(&host, cx, "a fourth");
        assert!(drawn(cx, "guest-composer-send-held"), "the send fades at three of the guest's own");
        click(cx, "guest-composer-send-held");
        assert!(events(&host, cx).is_empty());
        let composer = cx.read(|cx| host.read(cx).view.read(cx).composer.clone());
        let tip = cx.read(|cx| composer.read(cx).look("Priya", &crate::sharing::propose::Standing::Live, 3, cx).2);
        assert_eq!(tip, "Three messages are waiting for Priya");
        news(
            &host,
            cx,
            "sj-three",
            "live",
            proposals(vec![mine("p1", "waiting", "a"), mine("p2", "waiting", "b"), theirs("q1", "waiting", "x"), theirs("q2", "waiting", "y"), theirs("q3", "waiting", "z")]),
        );
        assert!(drawn(cx, "guest-composer-send-ready"), "another guest's waiting messages do not count against this guest");
    }

    #[gpui::test]
    fn a_message_over_8_kib_is_refused_in_place_with_a_plain_hint(cx: &mut TestAppContext) {
        let id = hold("sj-long", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        type_in(&host, cx, &"a".repeat(8 * 1024));
        assert!(drawn(cx, "guest-composer-send-ready") && !drawn(cx, "guest-composer-hint"), "exactly 8 KiB is allowed");
        type_in(&host, cx, &"a".repeat(8 * 1024 + 1));
        assert!(drawn(cx, "guest-composer-send-held") && drawn(cx, "guest-composer-hint"), "one byte over is refused where the guest is typing");
        click(cx, "guest-composer-send-held");
        assert!(events(&host, cx).is_empty());
        assert_eq!(crate::sharing::proposals::TOO_LONG, "That message is too long to suggest. The limit is 8 KiB.");
    }

    #[gpui::test]
    fn waiting_rows_are_the_last_rows_faded_with_withdraw_on_the_guests_own_only(cx: &mut TestAppContext) {
        let waiting = proposals(vec![mine("p1", "waiting", "Also check the invoice export"), theirs("q1", "waiting", "Print the rates at startup")]);
        let id = hold("sj-wait", "live", waiting, vec![message("m1", "user", "hi"), message("m2", "assistant", "On it.")]);
        let (host, cx) = open(cx, &id);
        for selector in ["conversation-proposal-2-p1", "conversation-proposal-3-q1", "conversation-proposal-caption-2-p1", "conversation-proposal-caption-3-q1", "conversation-withdraw-2-p1"] {
            assert!(drawn(cx, selector), "{selector}");
        }
        assert!(!drawn(cx, "conversation-withdraw-3-q1"), "another guest's row has no Withdraw");
        let (first, second) = (cx.debug_bounds("conversation-proposal-2-p1").unwrap(), cx.debug_bounds("conversation-proposal-3-q1").unwrap());
        assert!(second.origin.y > first.origin.y, "in the order they came");
        click(cx, "conversation-withdraw-2-p1");
        assert_eq!(events(&host, cx), [GuestViewEvent::Withdraw { joined: "local/sj-wait".to_owned(), proposal: "p1".to_owned() }]);
        click(cx, "conversation-withdraw-2-p1");
        assert_eq!(events(&host, cx).len(), 1, "a second click while the withdraw is on its way does nothing");
        let view = view_of(&host, cx);
        cx.update(|_, cx| view.update(cx, |view, cx| view.withdraw_failed("p1", cx)));
        click(cx, "conversation-withdraw-2-p1");
        assert_eq!(events(&host, cx).len(), 2, "it works again once the window says the call failed");
        news(&host, cx, "sj-wait", "live", proposals(vec![mine("p1", "withdrawn", "Also check the invoice export"), theirs("q1", "waiting", "Print the rates at startup")]));
        assert!(!drawn(cx, "conversation-proposal-2-p1"), "a withdrawn row goes");
        assert!(drawn(cx, "conversation-proposal-3-q1"));
    }

    #[gpui::test]
    fn a_rejected_row_stays_faded_and_edit_puts_its_words_back_while_dismiss_only_hides_it(cx: &mut TestAppContext) {
        use crate::sharing::proposals::GuestLook;
        let two = proposals(vec![mine("p1", "rejected", "Also check the invoice export"), mine("p2", "rejected", "Second try"), theirs("q1", "rejected", "someone else's no")]);
        let id = hold("sj-no", "live", two, vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        assert_eq!(proposal_rows(&host, cx), [("p1".to_owned(), GuestLook::Rejected), ("p2".to_owned(), GuestLook::Rejected)], "only the guest's own rejected rows stay");
        assert!(drawn(cx, "conversation-edit-2-p1") && drawn(cx, "conversation-dismiss-2-p1"));
        click(cx, "conversation-dismiss-2-p2");
        assert_eq!(proposal_rows(&host, cx).len(), 1, "Dismiss hides the row");
        assert_eq!(composer_text(&host, cx), "", "and writes nothing to the box");
        click(cx, "conversation-edit-2-p1");
        assert_eq!(composer_text(&host, cx), "Also check the invoice export", "Edit moves the words back into the box");
        assert!(proposal_rows(&host, cx).is_empty() && !drawn(cx, "conversation-proposal-2-p1"), "and hides the row");
        assert!(events(&host, cx).is_empty(), "neither asks the daemon for anything");
        news(&host, cx, "sj-no", "live", proposals(vec![mine("p1", "rejected", "Also check the invoice export"), mine("p2", "rejected", "Second try")]));
        assert!(proposal_rows(&host, cx).is_empty(), "the hidden rows stay hidden when the daemon repeats them");
    }

    #[gpui::test]
    fn an_approved_message_is_an_ordinary_row_where_it_stood_until_its_real_row_takes_its_place(cx: &mut TestAppContext) {
        use crate::sharing::proposals::GuestLook;
        let text = "Also check the invoice export";
        let id = hold("sj-ok", "live", proposals(vec![mine("p1", "waiting", text)]), vec![message("m1", "user", "hi"), message("m2", "assistant", "Done.")]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "conversation-proposal-caption-2-p1"), "waiting: the caption is under it");
        let waiting = cx.debug_bounds("conversation-bubble-proposal-2-p1").expect("the waiting bubble is drawn");
        news(&host, cx, "sj-ok", "live", proposals(vec![mine_as("p1", text, "m3")]));
        assert_eq!(proposal_rows(&host, cx), [("p1".to_owned(), GuestLook::Sent)]);
        assert!(!drawn(cx, "conversation-proposal-caption-2-p1") && !drawn(cx, "conversation-withdraw-2-p1"), "approved: no caption and no Withdraw");
        let sent = cx.debug_bounds("conversation-bubble-proposal-2-p1").expect("the sent bubble is drawn");
        assert_eq!((sent.origin, sent.size), (waiting.origin, waiting.size), "the bubble does not move when the host approves");
        daemon::apply_joined_row_for_test("local", "sj-ok", message("m0", "user", text));
        sync(&host, cx);
        assert_eq!(proposal_rows(&host, cx), [("p1".to_owned(), GuestLook::Sent)], "an older row with the same words is not the row the proposal became");
        let sent = cx.debug_bounds("conversation-bubble-proposal-2-p1").expect("the stand-in is still drawn");
        let mut became = message("m3", "user", text);
        became["from"] = json!({ "guest": 2, "name": "Alex" });
        daemon::apply_joined_row_for_test("local", "sj-ok", became);
        sync(&host, cx);
        assert!(!drawn(cx, "conversation-proposal-2-p1") && proposal_rows(&host, cx).is_empty(), "the row goes once the transcript has its own");
        assert!(drawn(cx, "conversation-sender-m3"), "it names its sender as the stand-in did");
        let real = cx.debug_bounds("conversation-bubble-m3").expect("the real row is drawn");
        assert_eq!((real.origin, real.size), (sent.origin, sent.size), "the real row stands exactly where the sent one did: no flash and no jump");
    }

    #[gpui::test]
    fn what_waited_when_the_share_ended_is_marked_not_sent_and_cannot_be_withdrawn(cx: &mut TestAppContext) {
        use crate::sharing::proposals::GuestLook;
        let id = hold("sj-gone", "live", proposals(vec![mine("p1", "waiting", "one"), theirs("q1", "waiting", "two")]), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "conversation-withdraw-2-p1"));
        let ended = json!({ "ended": { "reason": "stopped", "at": 1_800_000_000_000u64 }, "proposals": [mine("p1", "dropped", "one"), theirs("q1", "dropped", "two")] });
        news(&host, cx, "sj-gone", "ended", ended);
        assert_eq!(proposal_rows(&host, cx), [("p1".to_owned(), GuestLook::NotSent), ("q1".to_owned(), GuestLook::NotSent)]);
        assert!(drawn(cx, "conversation-proposal-caption-2-p1") && drawn(cx, "conversation-proposal-caption-3-q1"), "Not sent is on the rows");
        assert!(!drawn(cx, "conversation-withdraw-2-p1"), "nothing to withdraw any more");
    }

    #[gpui::test]
    fn offline_and_ended_shares_keep_the_composer_in_place_with_nothing_to_send(cx: &mut TestAppContext) {
        let id = hold("sj-place", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        type_in(&host, cx, "typed before the link dropped");
        let live = cx.debug_bounds("guest-composer-area").unwrap();
        let transcript = cx.debug_bounds("guest-transcript").unwrap();
        news(&host, cx, "sj-place", "offline", json!({ "error": "no route to host" }));
        assert_eq!(cx.debug_bounds("guest-composer-area"), Some(live), "offline: the composer does not move");
        assert_eq!(cx.debug_bounds("guest-transcript"), Some(transcript));
        assert!(drawn(cx, "guest-composer-send-held"));
        click(cx, "guest-composer-send-held");
        assert!(events(&host, cx).is_empty(), "nothing is sent while the host is out of reach");
        news(&host, cx, "sj-place", "ended", json!({ "ended": { "reason": "stopped", "at": 1_800_000_000_000u64 } }));
        assert_eq!(cx.debug_bounds("guest-composer-area"), Some(live), "ended: still in place");
        assert_eq!(cx.debug_bounds("guest-transcript"), Some(transcript));
        click(cx, "guest-composer-send-held");
        assert!(events(&host, cx).is_empty());
        let composer = cx.read(|cx| host.read(cx).view.read(cx).composer.clone());
        let tip = |standing: &crate::sharing::propose::Standing, cx: &mut VisualTestContext| cx.read(|cx| composer.read(cx).look("Priya", standing, 0, cx).2);
        for (state, words) in [("offline", "Not connected to Priya"), ("ended", "This share has ended")] {
            let view = serde_json::from_value(view("sj-x", state, json!({}))).unwrap();
            let standing = super::standing_of(&view);
            assert_eq!(tip(&standing, cx), words, "{state}");
        }
        assert_eq!(cx.read(|cx| composer.read(cx).placeholder().to_owned()), "This share has ended", "the box says so too");
    }

    #[gpui::test]
    fn a_stand_in_whose_row_never_comes_goes_with_the_share_and_with_its_proposal(cx: &mut TestAppContext) {
        use crate::sharing::proposals::GuestLook;
        let queued = || {
            let mut raw = mine("p1", "approved", "queued behind a turn");
            raw.as_object_mut().unwrap().remove("item");
            raw
        };
        let id = hold("sj-stand", "live", proposals(vec![queued()]), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        assert_eq!(proposal_rows(&host, cx), [("p1".to_owned(), GuestLook::Sent)], "no row id yet: the stand-in stays");
        news(&host, cx, "sj-stand", "live", proposals(vec![]));
        assert!(proposal_rows(&host, cx).is_empty(), "the proposal left the share, so its stand-in goes");
        news(&host, cx, "sj-stand", "live", proposals(vec![queued()]));
        assert_eq!(proposal_rows(&host, cx).len(), 1);
        let ended = json!({ "ended": { "reason": "stopped", "at": 1_800_000_000_000u64 }, "proposals": [queued()] });
        news(&host, cx, "sj-stand", "ended", ended);
        assert!(proposal_rows(&host, cx).is_empty(), "the share ended, so the stand-in does not stay for ever");
    }

    #[gpui::test]
    fn another_guests_words_are_plain_text_with_hidden_characters_written_out_and_the_guests_own_stay_a_bubble(cx: &mut TestAppContext) {
        let tricky = "**not bold** \u{200B}/clear \u{3164}";
        let id = hold("sj-plain", "live", proposals(vec![mine("p1", "waiting", "mine"), theirs("q1", "waiting", tricky)]), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "conversation-proposal-text-3-q1"), "another guest's words are plain text");
        assert!(!drawn(cx, "conversation-bubble-proposal-3-q1"), "not a Markdown bubble");
        assert!(drawn(cx, "conversation-bubble-proposal-2-p1"), "the guest's own words are its bubble");
        assert_eq!(crate::sharing::proposals::revealed(tricky), "**not bold** \\u{200B}/clear \\u{3164}");
        let _ = host;
    }

    #[gpui::test]
    fn a_slash_or_a_bang_in_the_guests_box_opens_nothing(cx: &mut TestAppContext) {
        let id = hold("sj-marks", "live", json!({}), vec![message("m1", "user", "hi")]);
        let (host, cx) = open(cx, &id);
        for text in ["/", "/cl", "!", "!ls", "@", "$"] {
            type_in(&host, cx, text);
            for selector in ["conversation-completions", "conversation-shell-hint", "conversation-shells-menu"] {
                assert!(!drawn(cx, selector), "{text}: {selector}");
            }
            assert_eq!(composer_text(&host, cx), text, "the text stays plain");
            assert!(drawn(cx, "guest-composer-send-ready"));
        }
        assert!(events(&host, cx).is_empty());
    }

    fn pings(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<bool> {
        events(host, cx).into_iter().filter_map(|event| if let GuestViewEvent::Typing { on, .. } = event { Some(on) } else { None }).collect()
    }

    fn edited(host: &Entity<Host>, cx: &mut VisualTestContext, now: std::time::Instant) {
        let view = view_of(host, cx);
        view.update(cx, |view, cx| view.edited_at(now, cx));
    }

    const CAN_TYPE: &str = r#"{ "role": "participant", "can": ["propose", "typing"] }"#;

    #[gpui::test]
    fn the_guests_composer_pings_on_the_first_edit_then_every_three_seconds_and_stops_on_empty_blur_and_send(cx: &mut TestAppContext) {
        let extra: Value = serde_json::from_str(CAN_TYPE).unwrap();
        let id = hold("sj-type", "live", extra, vec![]);
        let (host, cx) = open(cx, &id);
        let t0 = std::time::Instant::now();
        type_in(&host, cx, "h");
        edited(&host, cx, t0);
        edited(&host, cx, t0 + Duration::from_millis(2900));
        assert_eq!(pings(&host, cx), [true], "one ping for the first edit, none inside three seconds");
        assert!(events(&host, cx).contains(&GuestViewEvent::Typing { joined: id.clone(), on: true }), "it names the joined share with its machine");
        edited(&host, cx, t0 + Duration::from_secs(60));
        assert_eq!(pings(&host, cx), [true, true], "and one again after three seconds");

        type_in(&host, cx, "");
        edited(&host, cx, t0 + Duration::from_secs(61));
        assert_eq!(pings(&host, cx), [true, true, false], "an empty box stops it");

        type_in(&host, cx, "more");
        edited(&host, cx, t0 + Duration::from_secs(120));
        let view = view_of(&host, cx);
        let composer = cx.read(|cx| view.read(cx).composer.clone());
        cx.update(|_, cx| crate::sharing::propose::Composer::blur_for_test(&composer, cx));
        assert_eq!(pings(&host, cx), [true, true, false, true, false], "a blur stops it");

        edited(&host, cx, t0 + Duration::from_secs(200));
        click(cx, "guest-composer-send-ready");
        let all = events(&host, cx);
        let sent = all.iter().position(|event| matches!(event, GuestViewEvent::Propose { .. })).expect("the send went out");
        assert_eq!(all[sent - 1], GuestViewEvent::Typing { joined: id, on: false }, "a send stops the ping first");
    }

    #[gpui::test]
    fn a_narrow_pane_keeps_the_chat_stop_and_leave_buttons_in_the_bar(cx: &mut TestAppContext) {
        let id = hold("sj-narrow", "live", json!({ "role": "editor", "can": ["propose", "stop", "chat"], "working": true }), vec![]);
        let (_host, cx) = open(cx, &id);
        cx.simulate_resize(gpui::size(px(240.0), px(600.0)));
        draw(cx);
        let bar = cx.debug_bounds("guest-bar").unwrap();
        for button in ["guest-chat", "guest-stop", "guest-leave"] {
            let at = cx.debug_bounds(button).unwrap_or_else(|| panic!("{button} is not drawn"));
            assert!(at.left() >= bar.left() && at.right() <= bar.right(), "{button} at {at:?} is outside {bar:?}");
        }
    }

    #[gpui::test]
    fn the_bar_has_the_chat_button_with_what_is_unread_and_the_feed_draws_no_line(cx: &mut TestAppContext) {
        let chat = json!([{ "id": "c1", "from": 0, "name": "Priya", "text": "wait", "at": 1 }, { "id": "c1", "from": 1, "name": "Alex", "text": "mine", "at": 2 }]);
        let id = hold("sj-chat", "live", json!({ "role": "viewer", "can": [], "you": 1, "chat": chat }), vec![]);
        let (host, cx) = open(cx, &id);
        assert!(drawn(cx, "guest-chat-count"), "a viewer reads the chat too");
        click(cx, "guest-chat");
        assert!(events(&host, cx).contains(&GuestViewEvent::ToggleChat(id)));
        let button = cx.debug_bounds("guest-chat");
        view_of(&host, cx).update(cx, |view, cx| view.set_chat_shown(Some(true), cx));
        draw(cx);
        assert!(!drawn(cx, "guest-chat-count"), "nothing is unread while the pane shows");
        assert_eq!(cx.debug_bounds("guest-chat"), button);
    }

    #[gpui::test]
    fn a_guest_whose_can_lacks_typing_never_pings(cx: &mut TestAppContext) {
        let id = hold("sj-quiet", "live", json!({ "role": "participant", "can": ["propose"] }), vec![]);
        let (host, cx) = open(cx, &id);
        type_in(&host, cx, "hello");
        edited(&host, cx, std::time::Instant::now());
        let view = view_of(&host, cx);
        let composer = cx.read(|cx| view.read(cx).composer.clone());
        cx.update(|_, cx| crate::sharing::propose::Composer::blur_for_test(&composer, cx));
        click(cx, "guest-composer-send-ready");
        assert!(pings(&host, cx).is_empty(), "no typing in can: no call, not even a stop");
    }

    #[gpui::test]
    fn the_line_above_the_box_names_who_types_and_nothing_moves(cx: &mut TestAppContext) {
        let extra: Value = serde_json::from_str(CAN_TYPE).unwrap();
        let id = hold("sj-foot", "live", extra.clone(), vec![]);
        let (host, cx) = open(cx, &id);
        let selectors = ["guest-info", "guest-info-lead", "guest-approves", "guest-composer-area", "guest-typing-line"];
        let rest: Vec<_> = selectors.iter().map(|s| bounds_of(cx, s)).collect();
        let lead = || daemon::with_joined(|joined| joined.get(&id).map(super::lead_words)).unwrap();
        let typists = || daemon::with_joined(|joined| joined.get(&id).map(super::typists_of)).unwrap();
        assert!(!drawn(cx, "guest-typing-line-words"), "nobody types: the line is empty");
        let who = |id: u8, name: &str| json!({ "id": id, "name": name });
        for (typists_in, words) in
            [(vec![who(0, "Priya")], "Priya is typing"), (vec![who(0, "Priya"), who(3, "Sam")], "Priya and Sam are typing"), (vec![who(0, "A"), who(3, "B"), who(4, "C")], "3 people are typing")]
        {
            let mut with = extra.clone();
            with["typing"] = json!(typists_in.iter().map(|t| t["name"].clone()).collect::<Vec<_>>());
            with["typists"] = json!(typists_in);
            news(&host, cx, "sj-foot", "live", with);
            assert!(drawn(cx, "guest-typing-line-words"), "{words}: the line shows it");
            let names: Vec<String> = typists().into_iter().map(|t| t.name).collect();
            assert_eq!(crate::sharing::typing::typing_words(&names).as_deref(), Some(words));
            assert_eq!(typists()[0].guest, None, "the host is on the neutral disc");
            assert_eq!(lead(), "Priya's agent claude", "the footer no longer says who types");
            assert_eq!(selectors.iter().map(|s| bounds_of(cx, s)).collect::<Vec<_>>(), rest, "{words}: nothing moves");
        }
        assert_eq!(typists().iter().map(|t| t.guest).collect::<Vec<_>>(), [None, Some(3), Some(4)], "a guest in its own colour");
        news(&host, cx, "sj-foot", "live", extra);
        assert!(!drawn(cx, "guest-typing-line-words"), "the line empties when the typing stops");
    }

    #[test]
    fn a_daemon_that_sends_names_only_draws_everyone_on_the_neutral_disc() {
        use crate::sharing::typing::Typist;
        let view: crate::sharing::joined::JoinedView = serde_json::from_value(json!({ "id": "sj-1", "machine": "local", "state": "live", "typing": ["Priya", "Sam"] })).unwrap();
        assert_eq!(super::typists_of(&view), [Typist { name: "Priya".into(), guest: None }, Typist { name: "Sam".into(), guest: None }]);
    }
}
