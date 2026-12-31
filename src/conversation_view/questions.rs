//! The questions the agent went on without: their chip under the composer, and the open card over the transcript
//! ([`crate::ask_card::LaterAsks`]). The composer keeps every key while the card is folded, and Up and Down always.

use gpui::*;
use serde_json::{Value, json};

use super::{COMPOSER_ANCHOR, ChipLook, ChipMenu, ConversationView, DIM_ROW};
use crate::ask_card;
use crate::settings::z;
use crate::ui;

impl ConversationView {
    pub(super) fn later(&self, cx: &App) -> Entity<ask_card::LaterAsks> {
        self.asks.read(cx).later().clone()
    }

    /// Esc on the open card over the transcript: from its answer field to the composer, and from the composer it folds the card.
    /// The card's note and reply close themselves.
    pub(super) fn leave_question(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is_esc = keystroke.key == "escape" && !keystroke.modifiers.modified();
        if !is_esc || self.completion.as_ref().is_some_and(|c| !c.rows.is_empty()) {
            return false;
        }
        let later = self.later(cx);
        let Some(card) = later.update(cx, |later, cx| later.open_card(cx)) else { return false };
        let composer = self.focus_target(cx);
        if card.read(cx).answer_field_focused(window, cx) {
            window.focus(&composer, cx);
            return true;
        }
        if composer.is_focused(window) {
            later.update(cx, |later, cx| later.set_open(false, true, cx));
            return true;
        }
        false
    }

    /// `by_person`: a click or a key opens it, so the keyboard comes along. An agent's command leaves the keyboard where the person has it.
    pub(super) fn toggle_questions(&mut self, by_person: bool, window: &mut Window, cx: &mut Context<Self>) {
        let later = self.later(cx);
        self.chip_menu = None;
        later.update(cx, |later, cx| later.set_open(!later.is_open(), by_person, cx));
        if by_person && later.read(cx).is_open() {
            window.focus(&self.focus_target(cx), cx);
        }
        cx.notify();
    }

    /// `conversation.questions`: shows or folds the card of the questions that hold nothing up (toggles without `shown`) and answers
    /// what waits.
    pub(crate) fn questions_act(&mut self, shown: Option<bool>, by_person: bool, window: &mut Window, cx: &mut Context<Self>) -> Value {
        if shown != Some(self.later(cx).read(cx).is_open()) {
            self.toggle_questions(by_person, window, cx);
        }
        let later = self.later(cx);
        let later = later.read(cx);
        let questions: Vec<Value> = later.asks().iter().map(|ask| json!({ "id": ask["id"], "questions": ask["questions"] })).collect();
        json!({ "shown": later.is_open(), "questions": questions })
    }

    /// The chip of the questions the agent went on without, while any waits.
    pub(super) fn questions_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.later(cx).read(cx).asks().len();
        let tip = "The agent asked and went on. It gets your answer as a message.".to_owned();
        (count > 0).then(|| self.chip(ChipMenu::Questions, ask_card::count_words(count), tip, ChipLook::Needs, true, cx))
    }

    /// The open question over the transcript, on top of the composer at its width. It scrolls inside the feed's height, so it never
    /// leaves the pane.
    pub(super) fn questions_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let later = self.later(cx);
        if !later.read(cx).is_open() {
            return None;
        }
        let covers = self.agent_waits(cx);
        later.update(cx, |later, cx| later.set_covers(covers, cx));
        let anchor = self.anchors.bounds(COMPOSER_ANCHOR)?;
        let room = (anchor.top() - self.feed_bounds.get().top() - z(ui::popover::GAP + ui::popover::MARGIN)).max(z(DIM_ROW));
        let card = div().id("conversation-questions-card").debug_selector(|| "conversation-questions-card".into()).occlude().w(anchor.size.width).max_h(room).overflow_y_scroll().child(later);
        Some(deferred(ui::popover::place(ui::MenuAt::Above(anchor)).child(card)).with_priority(1).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::super::tests::{Pane, redraw};
    use super::ConversationView;
    use crate::{ask_card, daemon};
    use gpui::{AppContext as _, Entity, VisualTestContext};
    use serde_json::{Value, json};

    /// The daemon keeps asks by id for the whole test process, so each test has ids of its own.
    fn ask(session: &str, id: &str, status: &str, nonblocking: bool) {
        daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed", "data": {
            "id": id, "machine": "local", "session": session, "agent": "claude", "status": status, "nonblocking": nonblocking,
            "created_at": format!("2026-12-29T18:00:0{}Z", id.len()),
            "questions": [{"id": "q1", "question": format!("Which one, {id}?"), "options": [{"label": "A"}, {"label": "B"}], "other": true}]}}));
    }

    fn pane<'a>(cx: &'a mut gpui::TestAppContext, session: &str) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        let items = json!([{"id": "u1", "kind": "user", "text": "Add limits"}, {"id": "a1", "kind": "assistant", "text": "Done."}]);
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items}));
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConversationView::from_props(&json!({"session": session, "agent": "claude"}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        view.update_in(cx, |view, window, cx| window.focus(&view.focus_target(cx), cx));
        redraw(cx);
        (view, cx)
    }

    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        redraw(cx);
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} shows")).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        redraw(cx);
    }

    fn typed(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> String {
        view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string())
    }

    fn sent(cx: &mut VisualTestContext) -> Vec<(&'static str, Value)> {
        cx.update(|_, cx| ask_card::take_sent(cx))
    }

    fn answer(id: &str, label: &str) -> (&'static str, Value) {
        ("ask.answer", json!({"id": id, "answer": [label]}))
    }

    /// The daemon's news reaches the view.
    fn reads(view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.asks.update(cx, |asks, cx| asks.refresh(cx)));
        redraw(cx);
    }

    const CHIP: &str = "conversation-context-questions";
    const CARD: &str = "conversation-questions-card";

    #[gpui::test]
    fn a_question_the_agent_went_on_without_is_a_chip_that_moves_nothing_and_takes_no_key(cx: &mut gpui::TestAppContext) {
        let session = "s-later-folded";
        let (view, cx) = pane(cx, session);
        let places = |cx: &mut VisualTestContext| ["conversation-items", "conversation-composer-area", "conversation-context", "conversation-context-session"].map(|part| cx.debug_bounds(part));
        let before = places(cx);
        ask(session, "fa1", "pending", true);
        reads(&view, cx);
        assert!(cx.debug_bounds(CHIP).is_some());
        assert_eq!(places(cx), before);
        assert!(cx.debug_bounds(CARD).is_none() && cx.debug_bounds("question-card-fa1").is_none(), "folded, and not in the transcript");

        press(cx, "1");
        assert!(sent(cx).is_empty());
        assert_eq!(typed(&view, cx), "1");
        press(cx, "backspace");
        ask(session, "fa1", "answered", true);
        reads(&view, cx);
        assert!(cx.debug_bounds(CHIP).is_none());
        assert_eq!(places(cx), before);
    }

    #[gpui::test]
    fn a_click_opens_the_card_over_the_transcript_and_esc_or_a_second_click_folds_it(cx: &mut gpui::TestAppContext) {
        let session = "s-later-open";
        let (view, cx) = pane(cx, session);
        ask(session, "oa1", "pending", true);
        reads(&view, cx);
        let feed = cx.debug_bounds("conversation-items").unwrap();
        click(cx, CHIP);
        let card = cx.debug_bounds(CARD).expect("the open card");
        let area = cx.debug_bounds("conversation-composer-area").unwrap();
        assert!(card.bottom() <= area.top() + gpui::px(1.0) && card.top() >= feed.top(), "{card:?} over {feed:?}");
        assert_eq!(cx.debug_bounds("conversation-items").unwrap(), feed, "it floats");

        click(cx, CHIP);
        assert!(cx.debug_bounds(CARD).is_none());
        click(cx, CHIP);
        cx.simulate_input("half a thought");
        press(cx, "1 escape");
        assert!(cx.debug_bounds(CARD).is_none());
        assert_eq!(typed(&view, cx), "half a thought1", "a key goes to the text that stands there");
    }

    #[gpui::test]
    fn an_open_card_takes_its_keys_while_the_composer_is_empty_and_leaves_up_to_the_history(cx: &mut gpui::TestAppContext) {
        let session = "s-later-keys";
        let (view, cx) = pane(cx, session);
        ask(session, "ka1", "pending", true);
        reads(&view, cx);
        click(cx, CHIP);
        press(cx, "2 enter");
        assert_eq!(sent(cx), [answer("ka1", "B")]);
        press(cx, "up");
        assert_eq!(typed(&view, cx), "Add limits");
    }

    #[gpui::test]
    fn esc_in_the_answer_field_goes_back_to_the_composer_before_it_folds(cx: &mut gpui::TestAppContext) {
        let session = "s-later-esc";
        let (view, cx) = pane(cx, session);
        ask(session, "ea1", "pending", true);
        reads(&view, cx);
        click(cx, CHIP);
        press(cx, "3");
        cx.simulate_input("a view");
        press(cx, "escape");
        assert!(cx.debug_bounds(CARD).is_some());
        assert!(view.update_in(cx, |view, window, cx| view.focus_target(cx).is_focused(window)));
        press(cx, "enter");
        assert_eq!(sent(cx), [answer("ea1", "a view")]);
        press(cx, "escape");
        assert!(cx.debug_bounds(CARD).is_none());
    }

    #[gpui::test]
    fn several_questions_step_and_a_key_never_answers_one_the_person_did_not_see(cx: &mut gpui::TestAppContext) {
        let session = "s-later-several";
        let (view, cx) = pane(cx, session);
        for id in ["sa1", "sa22", "sa333"] {
            ask(session, id, "pending", true);
        }
        reads(&view, cx);
        click(cx, CHIP);
        press(cx, "right 1 enter");
        assert_eq!(sent(cx), [answer("sa22", "A")]);
        ask(session, "sa22", "answered", true);
        reads(&view, cx);
        assert!(cx.debug_bounds("question-card-sa333").is_some(), "the next one opens after the person's own answer");
        press(cx, "2 enter");
        assert_eq!(sent(cx), [answer("sa333", "B")]);
        press(cx, "left 1");

        ask(session, "sa1", "withdrawn", true);
        reads(&view, cx);
        assert!(cx.debug_bounds("question-card-sa333").is_some());
        press(cx, "1");
        assert_eq!(typed(&view, cx), "1", "the card changed by itself, so the key is the composer's");
        press(cx, "backspace");
        click(cx, "question-text-sa333");
        press(cx, "1 enter");
        assert_eq!(sent(cx), [answer("sa333", "A")]);
    }

    #[gpui::test]
    fn a_question_the_agent_waits_on_keeps_its_card_and_the_keys(cx: &mut gpui::TestAppContext) {
        let session = "s-later-blocking";
        let (view, cx) = pane(cx, session);
        ask(session, "ba1", "pending", true);
        ask(session, "bb22", "pending", false);
        reads(&view, cx);
        assert!(cx.debug_bounds("question-card-bb22").is_some());
        press(cx, "1 enter");
        assert_eq!(sent(cx), [answer("bb22", "A")]);
    }

    /// The agent asks with `wait` 0 and waits a moment later, when the person can be in the open card already.
    #[gpui::test]
    fn a_question_the_agent_begins_to_wait_on_moves_into_the_transcript_with_what_the_person_typed(cx: &mut gpui::TestAppContext) {
        let session = "s-later-waited";
        let (view, cx) = pane(cx, session);
        ask(session, "wa1", "pending", true);
        ask(session, "wb22", "pending", true);
        reads(&view, cx);
        click(cx, CHIP);
        press(cx, "3");
        cx.simulate_input("a vi");
        ask(session, "wa1", "pending", false);
        reads(&view, cx);
        assert!(cx.debug_bounds(CARD).is_none() && cx.debug_bounds("question-card-wa1").is_some(), "in the transcript");
        assert!(cx.debug_bounds(CHIP).is_some(), "the other question stays folded");
        cx.simulate_input("ew");
        press(cx, "enter");
        assert_eq!(sent(cx), [answer("wa1", "a view")], "the keyboard stays in the field, and one answer goes");
        assert_eq!(typed(&view, cx), "");
    }

    #[gpui::test]
    fn an_older_question_that_begins_to_wait_does_not_take_the_keys_of_the_first_card(cx: &mut gpui::TestAppContext) {
        let session = "s-waited-keys";
        let (view, cx) = pane(cx, session);
        // The length of an id sets its age: rk1 is older than rk333.
        ask(session, "rk1", "pending", true);
        ask(session, "rk333", "pending", false);
        reads(&view, cx);
        press(cx, "2");
        ask(session, "rk1", "pending", false);
        reads(&view, cx);
        press(cx, "enter");
        assert_eq!(sent(cx), [answer("rk333", "B")]);
        assert!(cx.debug_bounds("question-card-rk333").unwrap().bottom() <= cx.debug_bounds("question-card-rk1").unwrap().top());
    }

    /// A long conversation, scrolled to its start.
    fn scrolled_up(view: &Entity<ConversationView>, session: &str, cx: &mut VisualTestContext) {
        let items: Vec<Value> = (0..80).map(|n| json!({"id": format!("m{n}"), "kind": "assistant", "text": format!("Line {n}.")})).collect();
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items}));
        view.update(cx, |view, cx| view.follow_daemon(cx));
        redraw(cx);
        view.update(cx, |view, cx| {
            view.list.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: gpui::px(0.0) });
            cx.notify();
        });
        redraw(cx);
    }

    fn top_item(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> usize {
        view.read_with(cx, |view, _| view.list.logical_scroll_top().item_ix)
    }

    #[gpui::test]
    fn the_transcript_scrolls_to_an_open_card_that_moves_into_it(cx: &mut gpui::TestAppContext) {
        let session = "s-waited-scrolled";
        let (view, cx) = pane(cx, session);
        // An older one that waits already, and enough of them that the end alone would not show the first.
        for id in ["r1", "r22", "r333"] {
            ask(session, id, "pending", false);
        }
        ask(session, "r4444", "pending", true);
        reads(&view, cx);
        click(cx, CHIP);
        press(cx, "3");
        cx.simulate_input("a vi");
        scrolled_up(&view, session, cx);
        assert_eq!(top_item(&view, cx), 0);
        ask(session, "r4444", "pending", false);
        reads(&view, cx);
        let (card, feed) = (cx.debug_bounds("question-card-r4444").expect("the card is drawn"), cx.debug_bounds("conversation-items").unwrap());
        assert!(cx.debug_bounds(CARD).is_none() && card.top() >= feed.top() && card.bottom() <= feed.bottom(), "{card:?} in {feed:?}");
        cx.simulate_input("ew");
        press(cx, "enter");
        assert_eq!(sent(cx), [answer("r4444", "a view")]);
        assert_eq!(typed(&view, cx), "");
    }

    #[gpui::test]
    fn a_question_nobody_opened_moves_no_transcript_when_the_agent_begins_to_wait(cx: &mut gpui::TestAppContext) {
        let session = "s-waited-folded";
        let (view, cx) = pane(cx, session);
        ask(session, "rf1", "pending", true);
        reads(&view, cx);
        scrolled_up(&view, session, cx);
        let line = cx.debug_bounds("conversation-items");
        ask(session, "rf1", "pending", false);
        reads(&view, cx);
        assert_eq!((top_item(&view, cx), cx.debug_bounds("conversation-items")), (0, line));
        assert!(!view.read_with(cx, |view, _| view.list.is_following_tail()));

        // Opened by an agent's command, so the person did not reach for it.
        ask(session, "rf22", "pending", true);
        reads(&view, cx);
        view.update_in(cx, |view, window, cx| view.questions_act(Some(true), false, window, cx));
        redraw(cx);
        ask(session, "rf22", "pending", false);
        reads(&view, cx);
        assert_eq!(top_item(&view, cx), 0);
    }

    #[gpui::test]
    fn the_open_card_keeps_the_keys_and_says_that_it_covers_a_question_the_agent_waits_on(cx: &mut gpui::TestAppContext) {
        const COVERS: &str = "ask-later-covers";
        let session = "s-later-covers";
        let (view, cx) = pane(cx, session);
        ask(session, "va1", "pending", true);
        reads(&view, cx);
        click(cx, CHIP);
        let open = cx.debug_bounds("question-card-va1").unwrap();
        assert!(cx.debug_bounds(COVERS).is_none());

        ask(session, "vb22", "pending", false);
        reads(&view, cx);
        redraw(cx);
        assert!(cx.debug_bounds(COVERS).is_some_and(|line| line.bottom() <= open.top()));
        assert_eq!(cx.debug_bounds("question-card-va1").unwrap(), open, "nothing moves under the pointer");
        let blocking_has_keys = |cx: &mut VisualTestContext| view.update(cx, |view, cx| view.asks.update(cx, |asks, cx| asks.first_card(cx).unwrap().read(cx).armed()));
        assert!(!blocking_has_keys(cx), "it shows no numbers");
        press(cx, "2 enter");
        assert_eq!(sent(cx), [answer("va1", "B")], "a key on its way goes to the card the person sees");

        click(cx, COVERS);
        assert!(cx.debug_bounds(CARD).is_none());
        redraw(cx);
        assert!(blocking_has_keys(cx));
        press(cx, "1 enter");
        assert_eq!(sent(cx), [answer("vb22", "A")]);
    }

    #[gpui::test]
    fn the_open_card_says_that_it_covers_a_permission(cx: &mut gpui::TestAppContext) {
        let session = "s-later-permission";
        let (view, cx) = pane(cx, session);
        ask(session, "pa1", "pending", true);
        reads(&view, cx);
        click(cx, CHIP);
        let tool = json!({"name": "Bash", "kind": "shell", "status": "asking", "request": "r1", "input": {"command": "make"}});
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": [{"id": "t1", "kind": "tool", "tool": tool}]}));
        view.update(cx, |_, cx| cx.notify());
        redraw(cx);
        assert!(cx.debug_bounds("ask-later-covers").is_some());
    }

    #[gpui::test]
    fn only_an_answer_that_went_through_gives_the_next_question_the_keys(cx: &mut gpui::TestAppContext) {
        let session = "s-later-refused";
        let (view, cx) = pane(cx, session);
        for id in ["xa1", "xb22", "xc333", "xd4444"] {
            ask(session, id, "pending", true);
        }
        reads(&view, cx);
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        let reply = |id: &str, reply: Result<(), String>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| ask_card::reply_for_test(id, reply, cx));
            redraw(cx);
        };
        let key_is_the_composers = |why: &str, cx: &mut VisualTestContext| {
            press(cx, "2");
            assert_eq!(typed(&view, cx), "2", "{why}");
            press(cx, "backspace");
        };
        click(cx, CHIP);
        press(cx, "1 enter");
        assert_eq!(sent(cx), [answer("xa1", "A")]);
        reply("xa1", Err("the daemon is away".into()), cx);
        ask(session, "xa1", "withdrawn", true);
        reads(&view, cx);
        key_is_the_composers("refused before it left", cx);

        click(cx, "question-text-xb22");
        press(cx, "1 enter");
        ask(session, "xb22", "answered", true);
        reads(&view, cx);
        key_is_the_composers("not known yet", cx);
        reply("xb22", Err("already answered".into()), cx);
        key_is_the_composers("refused after it left", cx);

        click(cx, "question-text-xc333");
        press(cx, "1 enter");
        ask(session, "xc333", "answered", true);
        reads(&view, cx);
        reply("xc333", Ok(()), cx);
        sent(cx);
        press(cx, "2 enter");
        assert_eq!(sent(cx), [answer("xd4444", "B")]);
    }

    #[gpui::test]
    fn the_keyboard_goes_to_the_composer_when_the_card_it_is_in_leaves(cx: &mut gpui::TestAppContext) {
        let session = "s-later-left";
        let (view, cx) = pane(cx, session);
        ask(session, "la1", "pending", true);
        reads(&view, cx);
        click(cx, CHIP);
        press(cx, "3");
        cx.simulate_input("a vi");
        let in_composer = |cx: &mut VisualTestContext| view.update_in(cx, |view, window, cx| view.focus_target(cx).is_focused(window));
        assert!(!in_composer(cx));
        ask(session, "la1", "withdrawn", true);
        reads(&view, cx);
        assert!(in_composer(cx));
    }

    #[gpui::test]
    fn a_command_of_an_agent_opens_the_card_and_takes_no_keyboard(cx: &mut gpui::TestAppContext) {
        let session = "s-later-agent";
        let (view, cx) = pane(cx, session);
        ask(session, "ga1", "pending", true);
        reads(&view, cx);
        cx.update(|window, cx| window.blur(cx));
        view.update_in(cx, |view, window, cx| view.questions_act(Some(true), false, window, cx));
        redraw(cx);
        assert!(cx.debug_bounds(CARD).is_some());
        assert!(!view.update_in(cx, |view, window, cx| view.focus_target(cx).is_focused(window)));
        view.update_in(cx, |view, window, cx| window.focus(&view.focus_target(cx), cx));
        press(cx, "2");
        assert_eq!(typed(&view, cx), "2");
        let acted = view.update_in(cx, |view, window, cx| view.question_act(&json!({"key": "1"}), window, cx));
        assert_eq!(acted, Ok(json!({"taken": true})), "the card on screen is the one the command means");
    }

    #[gpui::test]
    fn the_command_shows_folds_and_lists(cx: &mut gpui::TestAppContext) {
        let session = "s-later-command";
        let (view, cx) = pane(cx, session);
        let act = |shown, cx: &mut VisualTestContext| view.update_in(cx, |view, window, cx| view.questions_act(shown, true, window, cx));
        assert_eq!(act(Some(true), cx), json!({"shown": false, "questions": []}), "nothing to open");
        ask(session, "ca1", "pending", true);
        reads(&view, cx);
        let open = act(None, cx);
        assert_eq!((&open["shown"], &open["questions"][0]["id"]), (&json!(true), &json!("ca1")));
        assert_eq!(act(Some(true), cx)["shown"], true);
        assert_eq!(act(Some(false), cx)["shown"], false);
    }

    #[gpui::test]
    fn a_late_answer_to_a_question_of_two_lines_draws(cx: &mut gpui::TestAppContext) {
        let session = "s-later-two-lines";
        let (view, cx) = pane(cx, session);
        let late = json!({"id": "u2", "kind": "user", "text": LATE.replace("store?", "store?\nIt holds the counters.")});
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": [{"id": "u1", "kind": "user", "text": "Add limits"}, late]}));
        view.update(cx, |_, cx| cx.notify());
        redraw(cx);
        assert!(cx.debug_bounds("conversation-bubble-u2").is_some());
    }

    const LATE: &str = "Late answer to ask-1: the person answered your question.\n\nQuestion: Which store?\nAnswer: Join table\n\nNote: with an index";

    #[gpui::test]
    fn the_feed_marks_where_the_agent_asked_and_shows_the_answer_as_a_message(cx: &mut gpui::TestAppContext) {
        let session = "s-later-feed";
        let (view, cx) = pane(cx, session);
        let call = |id: &str, tool: Value| json!({"id": id, "kind": "tool", "tool": tool});
        let read = |id: &str| call(id, json!({"name": "Read", "kind": "read", "status": "done", "input": {"file_path": "a.rs"}}));
        let asks = |status: &str| call("t2", json!({"name": "Bash", "kind": "shell", "status": status, "input": {"command": "ktrl ask create 'Which store?' --wait 0"}}));
        let show = |items: Value, cx: &mut VisualTestContext| {
            daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items}));
            view.update(cx, |_, cx| cx.notify());
            redraw(cx);
        };
        show(json!([{"id": "u1", "kind": "user", "text": "Add limits"}, read("t1"), asks("running"), read("t3")]), cx);
        assert!(cx.debug_bounds("conversation-asked-t2").is_none(), "no question before the call is over");
        assert!(cx.debug_bounds("conversation-run-fold-t3").is_none(), "one run");

        let late = json!({"id": "u2", "kind": "user", "text": LATE});
        show(json!([{"id": "u1", "kind": "user", "text": "Add limits"}, read("t1"), asks("done"), read("t3"), late]), cx);
        let row = |selector, cx: &mut VisualTestContext| cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} shows"));
        let (before, asked, after) = (row("conversation-run-fold-t1", cx), row("conversation-asked-t2", cx), row("conversation-run-fold-t3", cx));
        assert!(before.bottom() <= asked.top() && asked.bottom() <= after.top(), "it stands between the calls before and after it");
        let folded = row("conversation-run-fold-t3", cx).top();
        click(cx, "conversation-asked-t2");
        assert!(row("conversation-run-fold-t3", cx).top() > folded, "it opens to the call");
        assert!(cx.debug_bounds("conversation-bubble-u2").is_some());
        press(cx, "up");
        assert_eq!(typed(&view, cx), "Add limits", "the daemon's text is not one the person typed");
    }

    #[test]
    fn a_late_answer_reads_as_its_words_with_the_question_under_them() {
        use super::super::{Segment, bubble_segments, find};
        let said = [Segment::Text("Join table\n\nwith an index".into()), Segment::Caption("Answer to: Which store?".into())];
        assert_eq!(bubble_segments(LATE), said);
        assert_eq!(find::parts(&json!({"kind": "user", "text": LATE})).len(), 1, "a search counts what the person said");
    }
}
