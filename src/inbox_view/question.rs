//! A question card: the daemon makes one in a session's inbox for each `ask.create`, and joins the ask as it is now. An open ask
//! shows the one question card ([`crate::question_card`]) and is answered there, a settled one says how it ended. Only the card's own
//! buttons and keys answer: to read, archive or close the inbox's card sends nothing. A click on its text or empty space goes on to the
//! row, as on any other card.

use std::collections::{HashMap, HashSet};

use gpui::*;
use serde_json::Value;

use super::{InboxView, Item};
use crate::ask_card::{self, Call};
use crate::question_card::{Place, QuestionCard};
use crate::settings::{color as c, z};
use crate::ui::tokens;

/// An ask's card in the list, or in the panel beside it. Both can show at once, and one element cannot draw twice.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Key {
    ask: String,
    panel: bool,
}

/// An open ask's card. It takes keys only while it has the focus, so the list keeps its own.
#[derive(Clone)]
pub(super) struct Question {
    card: Entity<QuestionCard>,
    focus: FocusHandle,
}

impl Question {
    fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx) || self.card.read(cx).field_focused(window, cx)
    }
}

pub(super) type Questions = HashMap<Key, Question>;

/// The joined ask of a row, when it has something to show. It has the id every other view gives it, so one call per ask is on its way.
pub(super) fn ask_of(row: &Value) -> Option<Value> {
    row["ask"]["questions"].as_array().filter(|questions| !questions.is_empty())?;
    let mut ask = row["ask"].clone();
    crate::daemon::own_ids(&mut ask);
    Some(ask)
}

fn open_ask(item: &Item) -> Option<&str> {
    item.ask.as_ref().filter(|ask| ask["status"] == "pending").and_then(|ask| ask["id"].as_str())
}

/// Who asks. A question that is gone has only its title.
pub(super) fn headline(item: &Item) -> String {
    item.ask.as_ref().map_or_else(|| item.title.clone(), ktrlr_card::who_asks)
}

impl InboxView {
    pub(super) fn question(&mut self, item: &Item, panel: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(ask) = &item.ask else {
            return div().debug_selector(|| "inbox-question-gone".into()).text_size(z(tokens::text::BODY)).text_color(c("dim")).child("This question is gone").into_any_element();
        };
        let Some(id) = open_ask(item) else { return ask_card::settled_card(ask).into_any_element() };
        let key = Key { ask: id.to_owned(), panel };
        let Question { card, focus } = self.question_card(&key, ask, cx);
        let selector = format!("inbox-question-{}-{id}", if panel { "panel" } else { "card" });
        let escaped = key.clone();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .track_focus(&focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| this.question_key(&key, &event.keystroke, window, cx)))
            .on_action(cx.listener(move |this, _: &gpui_base::input::Escape, window, cx| this.leave_question(&escaped, window, cx)))
            .child(card)
            .into_any_element()
    }

    fn question_card(&mut self, key: &Key, ask: &Value, cx: &mut Context<Self>) -> Question {
        if let Some(question) = self.questions.get(key) {
            return question.clone();
        }
        let id = key.ask.clone();
        let card = ask_card::card_of(ask, Place::List, cx, move |this: &mut Self, card, call, cx| match call {
            Some(call) => this.send_answer(card, call, cx),
            None => this.question_resized(&id, cx),
        });
        card.update(cx, |card, cx| card.set_armed(false, cx));
        let question = Question { card, focus: cx.focus_handle().tab_stop(true) };
        self.questions.insert(key.clone(), question.clone());
        question
    }

    fn send_answer(&mut self, card: Entity<QuestionCard>, call: Call, cx: &mut Context<Self>) {
        let (ask, view) = (call.ask.clone(), cx.weak_entity());
        let refused = ask.clone();
        let replied = move |ok: bool, cx: &mut App| {
            if !ok {
                let _ = view.update(cx, |this, _| this.answered.remove(&refused));
            }
        };
        if ask_card::send(card, call, cx, replied) {
            self.answered.insert(ask);
        }
    }

    /// Gives the list its keys back after typing was cut off, by a click, Esc or an arrow.
    pub(super) fn heed_keys(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.cut_off) {
            cx.notify();
        }
    }

    fn question_resized(&mut self, ask: &str, cx: &mut Context<Self>) {
        let row = self.items.iter().chain(&self.archived).find(|i| open_ask(i) == Some(ask)).and_then(|i| self.row_of(&i.id));
        if let Some(at) = row {
            self.list.remeasure_items(at..at + 1);
        }
        cx.notify();
    }

    fn question_key(&mut self, key: &Key, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        if keystroke.key == "escape" {
            return self.leave_question(key, window, cx);
        }
        // A text field or a button of the card has the keyboard.
        let Some(question) = self.questions.get(key).filter(|question| question.focus.is_focused(window)) else { return };
        if question.card.clone().update(cx, |card, cx| card.key(keystroke, window, cx)) {
            cx.stop_propagation();
        }
    }

    /// Esc goes from a field to its card, and from the card to the list. It sends nothing.
    fn leave_question(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.questions.get(key) else { return };
        let to = if question.focus.is_focused(window) { &self.focus } else { &question.focus };
        window.focus(to, cx);
        cx.stop_propagation();
    }

    /// Drops the cards of asks that settled, and answers whether one of the rest has the keyboard. A card that goes, or is not drawn
    /// any more, gives the keyboard back to the list.
    pub(super) fn sync_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let open: HashSet<&str> = self.items.iter().chain(&self.archived).filter_map(open_ask).collect();
        let opened = self.opened();
        let (in_panel, list_hidden) = (opened.and_then(open_ask), self.narrow_pane && opened.is_some());
        let drawn = |key: &Key| open.contains(key.ask.as_str()) && if key.panel { in_panel == Some(key.ask.as_str()) } else { !list_hidden };
        let holder = self.questions.iter().find(|(_, question)| question.has_keys(window, cx)).map(|(key, _)| key.clone());
        let lost = holder.as_ref().is_some_and(|key| !drawn(key));
        if let Some(key) = holder.as_ref().filter(|key| lost && !self.answered.contains(&key.ask)) {
            self.cut_off = self.questions[key].card.read(cx).field_focused(window, cx);
        }
        self.answered.retain(|ask| open.contains(ask.as_str()));
        self.questions.retain(|key, _| open.contains(key.ask.as_str()));
        if lost {
            window.focus(&self.focus, cx);
        }
        let holder = holder.filter(|_| !lost);
        for (key, question) in &self.questions {
            question.card.update(cx, |card, cx| card.set_armed(holder.as_ref() == Some(key), cx));
        }
        holder.is_some()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::super::{Feed, InboxView, Item, Loaded, SETTLED_HOLD};
    use super::headline;
    use crate::ask_card;
    use gpui::{Entity, Focusable as _, VisualTestContext};
    use serde_json::{Value, json};

    fn row(ask: Value) -> Item {
        Item::from_row(
            &json!({"id": "box/i-1", "title": "Which store?", "kind": "question", "level": "info", "state": "open", "last_event_at": 5, "unread": true, "data": {"ask": "ask-1"}, "ask": ask}),
        )
        .unwrap()
    }

    fn pending() -> Value {
        json!({"id": "box/ask-1", "machine": "box", "session": "box/s-1", "agent": "claude", "status": "pending", "created_at": "2026-12-20T10:00:00Z",
            "questions": [{"id": "q1", "question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true}]})
    }

    fn settled() -> Value {
        let mut ask = pending();
        ask["status"] = "answered".into();
        ask["answers"] = json!([{"id": "q1", "question": "Which store?", "picked": ["JSON column"]}]);
        ask["settled_by"] = json!({"kind": "person", "device": "phone"});
        ask
    }

    fn redraw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    fn apply(view: &Entity<InboxView>, cx: &mut VisualTestContext, cards: &str, items: Vec<Item>) {
        let feed = Feed { cards: Some(cards.into()), ..Feed::default() };
        view.update(cx, |v, cx| v.apply(Loaded { feed: Some(feed), items: Ok(items), actions: None }, cx));
        redraw(cx);
    }

    fn show<'a>(cx: &'a mut gpui::TestAppContext, cards: &str, ask: Value) -> (Entity<InboxView>, &'a mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let (view, cx) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-1", "details": false}), window, cx));
        cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(800.0)));
        cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
        apply(&view, cx, cards, vec![row(ask)]);
        redraw(cx);
        (view, cx)
    }

    fn drawn(cx: &mut VisualTestContext, part: &'static str) -> bool {
        cx.debug_bounds(part).is_some()
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} shows")).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        redraw(cx);
    }

    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        redraw(cx);
    }

    fn sent(cx: &mut VisualTestContext) -> Vec<(&'static str, Value)> {
        cx.update(|_, cx| ask_card::take_sent(cx))
    }

    fn list_has_keys(view: &Entity<InboxView>, cx: &mut VisualTestContext) -> bool {
        view.update_in(cx, |v, window, cx| v.focus_handle(cx).is_focused(window))
    }

    fn answer(label: &str) -> (&'static str, Value) {
        ("ask.answer", json!({"id": "box/ask-1", "answer": [label]}))
    }

    #[gpui::test]
    fn an_open_question_is_answered_on_its_machine_in_a_full_and_a_short_list(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, "full", pending());
        for cards in ["full", "short"] {
            apply(&view, cx, cards, vec![row(pending())]);
            click(cx, "question-option-box/ask-1-0-1");
            assert!(!drawn(cx, "inbox-opened"), "{cards}: a click on an answer does not open the inbox's card");
            click(cx, "question-answer-box/ask-1");
            assert_eq!(sent(cx), [answer("JSON column")], "{cards}");
            click(cx, "question-option-box/ask-1-0-1");
        }
    }

    /// Hayden (t-edmmurvj): the daemon archives an answered question. Its card shows the answer a moment, and stays while the pointer is
    /// over the list, then goes. One archived from this window goes at once.
    #[gpui::test]
    fn a_settled_question_shows_its_answer_a_moment_before_it_leaves(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, "full", pending());
        view.update(cx, |v, _| v.title = Some("Builds".into()));
        let note = Item::from_row(&json!({"id": "box/i-2", "title": "Build passed", "kind": "note", "level": "info", "last_event_at": 4, "data": {}})).unwrap();
        apply(&view, cx, "full", vec![row(pending()), note.clone()]);
        apply(&view, cx, "full", vec![note.clone()]);
        assert!(drawn(cx, "inbox-card-box/i-1"), "the answered card stays a moment");
        let archived = Item { archived_at: Some(9), archived_reason: Some("answered".into()), ..row(settled()) };
        view.update(cx, |v, cx| v.apply_archived(Ok(vec![archived]), cx));
        redraw(cx);
        assert!(drawn(cx, "ask-settled-box/ask-1") && drawn(cx, "ask-settled-answer-box/ask-1-0-0"), "answered elsewhere, it shows the answer the daemon has");
        let list = cx.debug_bounds("inbox-cards").unwrap().center();
        cx.simulate_mouse_move(list, None, gpui::Modifiers::none());
        cx.executor().advance_clock(SETTLED_HOLD * 3);
        redraw(cx);
        assert!(drawn(cx, "inbox-card-box/i-1") && drawn(cx, "ask-settled-answer-box/ask-1-0-0"), "nothing leaves from under the pointer");
        let bar = cx.debug_bounds("inbox-name").unwrap().center();
        cx.simulate_mouse_move(bar, None, gpui::Modifiers::none());
        redraw(cx);
        assert!(!drawn(cx, "inbox-card-box/i-1"), "it goes once the pointer leaves the list");

        apply(&view, cx, "full", vec![row(settled()), note.clone()]);
        cx.simulate_mouse_move(bar, None, gpui::Modifiers::none());
        apply(&view, cx, "full", vec![note.clone()]);
        cx.executor().advance_clock(SETTLED_HOLD);
        redraw(cx);
        assert!(!drawn(cx, "inbox-card-box/i-1"), "and after the moment with the pointer elsewhere");

        apply(&view, cx, "full", vec![row(settled()), note.clone()]);
        view.update(cx, |v, _| v.archived_here(&["box/i-1".to_owned()]));
        apply(&view, cx, "full", vec![note]);
        assert!(!drawn(cx, "inbox-card-box/i-1"), "a card archived here goes at once");
    }

    #[gpui::test]
    fn a_click_on_the_text_of_a_question_reaches_the_row_and_one_on_a_control_does_not(cx: &mut gpui::TestAppContext) {
        let mut ask = pending();
        ask["links"] = json!([{"title": "Plan", "url": "https://example.com/plan"}]);
        let (view, cx) = show(cx, "full", ask.clone());
        let selected = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.selected.is_some());
        let clear = |cx: &mut VisualTestContext| {
            view.update(cx, |v, cx| {
                v.show_details(false, cx);
                v.selected = None;
            });
            redraw(cx);
        };
        for cards in ["full", "short"] {
            apply(&view, cx, cards, vec![row(ask.clone())]);
            clear(cx);
            // The last two open a field. While the reply is open, an answer and Send reply are disabled, and still no way to the row.
            for control in [
                "link-box/ask-1-0",
                "option-box/ask-1-0-0",
                "option-box/ask-1-0-2",
                "add-note-box/ask-1",
                "note-box/ask-1",
                "write-reply-box/ask-1",
                "reply-box/ask-1",
                "option-box/ask-1-0-1",
                "answer-box/ask-1",
            ] {
                click(cx, format!("question-{control}").leak());
                assert!(!selected(cx), "{cards}: {control}");
            }
            click(cx, "question-write-reply-box/ask-1");
            click(cx, "question-add-note-box/ask-1");
            assert!(!selected(cx) && sent(cx).is_empty(), "{cards}");

            click(cx, "question-text-box/ask-1");
            assert!(selected(cx), "{cards}: the question's words");
            assert!(drawn(cx, "inbox-opened"), "{cards}: it opens the side panel, as a click on the rest of the row");
            clear(cx);
            let card = cx.debug_bounds("question-card-box/ask-1").unwrap();
            cx.simulate_click(card.origin + gpui::point(gpui::px(6.0), gpui::px(6.0)), gpui::Modifiers::none());
            redraw(cx);
            assert!(selected(cx) && drawn(cx, "inbox-opened"), "{cards}: the card's empty space");
        }
    }

    #[gpui::test]
    fn the_panel_answers_too(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, "short", pending());
        cx.simulate_resize(gpui::size(gpui::px(500.0), gpui::px(800.0)));
        redraw(cx);
        view.update(cx, |v, cx| v.open_card("box/i-1", cx));
        redraw(cx);
        assert!(drawn(cx, "inbox-question-panel-box/ask-1") && !drawn(cx, "inbox-question-card-box/ask-1"));
        click(cx, "question-option-box/ask-1-0-0");
        press(cx, "enter");
        assert_eq!(sent(cx), [answer("Join table")]);
    }

    #[gpui::test]
    fn the_card_takes_keys_only_with_the_focus_and_esc_gives_them_back(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, "full", pending());
        press(cx, "1 enter");
        assert!(sent(cx).is_empty() && list_has_keys(&view, cx), "the list has the keyboard");

        click(cx, "question-text-box/ask-1");
        press(cx, "1 enter");
        assert_eq!(sent(cx), [answer("Join table")]);
        press(cx, "n");
        cx.simulate_input("e1");
        press(cx, "escape");
        assert!(!drawn(cx, "question-note-box/ask-1") && !list_has_keys(&view, cx), "from the field to the card");
        press(cx, "escape");
        assert!(list_has_keys(&view, cx), "from the card to the list");
        press(cx, "2 enter");
        assert!(sent(cx).is_empty());
    }

    #[gpui::test]
    fn a_question_settled_elsewhere_says_how_and_gives_the_keyboard_back(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, "full", pending());
        click(cx, "question-text-box/ask-1");
        apply(&view, cx, "full", vec![row(settled())]);
        redraw(cx);
        assert!(drawn(cx, "ask-settled-box/ask-1") && !drawn(cx, "question-card-box/ask-1"));
        assert!(list_has_keys(&view, cx));
        press(cx, "1 enter");
        assert!(sent(cx).is_empty());
    }

    gpui::actions!(inbox_question_test, [ListKey]);

    #[gpui::test]
    fn text_typed_into_a_field_that_went_is_no_list_key(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, "full", pending());
        let heard = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = heard.clone();
        cx.update(|_, cx| {
            cx.bind_keys([gpui::KeyBinding::new("e", ListKey, Some("view == inbox"))]);
            cx.on_action(move |_: &ListKey, _| count.set(count.get() + 1));
        });
        press(cx, "e");
        assert_eq!(heard.take(), 1, "the list has its keys");

        click(cx, "question-text-box/ask-1");
        press(cx, "n");
        cx.simulate_input("ok ");
        apply(&view, cx, "full", vec![row(settled())]);
        press(cx, "e e");
        assert_eq!(heard.take(), 0, "the rest of the note");
        press(cx, "down e");
        assert_eq!(heard.take(), 1, "an arrow gives them back");

        apply(&view, cx, "full", vec![row(pending())]);
        click(cx, "question-text-box/ask-1");
        press(cx, "3");
        cx.simulate_input("a view");
        press(cx, "enter");
        assert_eq!(sent(cx), [answer("a view")]);
        apply(&view, cx, "full", vec![row(settled())]);
        press(cx, "e");
        assert_eq!(heard.take(), 1, "their own answer ended the typing");
    }

    #[gpui::test]
    fn a_question_that_is_gone_says_so_and_has_no_buttons(cx: &mut gpui::TestAppContext) {
        let (_, cx) = show(cx, "full", Value::Null);
        assert!(drawn(cx, "inbox-question-gone") && !drawn(cx, "question-card-box/ask-1") && !drawn(cx, "ask-settled-box/ask-1"));
    }

    #[gpui::test]
    fn to_read_open_close_or_archive_a_question_answers_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, "full", pending());
        click(cx, "question-option-box/ask-1-0-0");
        view.update_in(cx, |v, window, cx| {
            v.act("inbox.mark", &json!({"item": "box/i-1", "read": true}), window, cx).unwrap();
            v.open_card("box/i-1", cx);
        });
        redraw(cx);
        view.update(cx, |v, cx| v.show_details(false, cx));
        redraw(cx);
        let archived = Item { archived_at: Some(9), archived_reason: Some("manual".into()), ..row(pending()) };
        // As the window's inbox.archive tells it.
        view.update(cx, |v, _| v.archived_here(&["box/i-1".to_owned()]));
        apply(&view, cx, "full", Vec::new());
        view.update(cx, |v, cx| {
            v.apply_archived(Ok(vec![archived]), cx);
            v.toggle_archived(cx);
        });
        redraw(cx);
        assert!(sent(cx).is_empty(), "no ask.answer and no ask.cancel");
        click(cx, "question-option-box/ask-1-0-1");
        click(cx, "question-answer-box/ask-1");
        assert_eq!(sent(cx), [answer("JSON column")], "archived, it still waits for its answer");
    }

    #[test]
    fn an_ask_of_this_machine_has_the_id_the_other_views_know() {
        let mut ask = pending();
        ask["id"] = "local/ask-1".into();
        assert_eq!(row(ask).ask.unwrap()["id"], "ask-1");
        assert_eq!(row(pending()).ask.unwrap()["id"], "box/ask-1");
    }

    #[test]
    fn the_title_says_who_asks_and_keeps_the_question_of_an_ask_that_is_gone() {
        let mut two = pending();
        two["questions"] = json!([two["questions"][0], two["questions"][0]]);
        let mut outside = pending();
        outside["agent"] = Value::Null;
        let titles = [pending(), settled(), two, outside, Value::Null].map(|ask| headline(&row(ask)));
        assert_eq!(titles, ["claude asks", "claude asked", "claude asks 2 questions", "Question", "Which store?"]);
    }
}
