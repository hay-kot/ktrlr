//! The pending asks of one session (`ask.create`) as question cards the person answers in place: in the conversation's
//! transcript and in a strip over the terminal of the agent that asked. The card is the one question card
//! ([`crate::question_card`]); this keeps the asks and sends what the person chose.

use std::collections::{HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::question_card::{self, Answers, AskContext, Place, Question, QuestionCard, QuestionCardEvent, from_ask_record};
use crate::settings::{color as c, z};
use crate::ui::{self, tokens};

const ROW_GAP: f32 = 8.0;

/// How the cards sit: every pending ask in a column (the conversation), or the oldest one with a count of the rest
/// (the strip over a terminal, which must not cover the screen).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    All,
    Oldest,
}

/// Whose asks the cards show: the asks of one agent of a session, by its name, in its conversation or over its terminal. An ask from outside
/// the session's agents shows with the agent that changed last (`daemon::asks_of_agent`).
#[derive(Clone, Debug)]
pub struct Owner {
    pub session: String,
    pub agent: String,
}

pub struct AskCards {
    owner: Owner,
    shape: Shape,
    asks: Vec<Value>,
    cards: HashMap<String, Entity<QuestionCard>>,
    _watch: Task<()>,
}

pub enum AskCardsEvent {
    /// The pending asks changed, or a card changed size, so a list that holds the cards measures them again.
    Changed,
}

impl EventEmitter<AskCardsEvent> for AskCards {}

impl AskCards {
    pub fn new(owner: Owner, shape: Shape, cx: &mut Context<Self>) -> Self {
        let asks = asks_of(&owner);
        let watch = daemon::watch_view(cx, |this: &mut AskCards, cx| this.refresh(cx));
        AskCards { owner, shape, asks, cards: HashMap::new(), _watch: watch }
    }

    /// Shows the asks of `owner` from now on.
    pub fn set_owner(&mut self, owner: Owner, cx: &mut Context<Self>) {
        if self.owner.session == owner.session && self.owner.agent == owner.agent {
            return;
        }
        self.owner = owner;
        self.refresh(cx);
    }

    pub fn is_empty(&self) -> bool {
        self.asks.is_empty()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let asks = asks_of(&self.owner);
        if asks == self.asks {
            return;
        }
        self.cards.retain(|id, _| asks.iter().any(|a| a["id"].as_str() == Some(id)));
        self.asks = asks;
        cx.emit(AskCardsEvent::Changed);
        cx.notify();
    }

    /// The card of the oldest pending ask, the one the conversation's keys answer.
    pub fn first_card(&mut self, cx: &mut Context<Self>) -> Option<Entity<QuestionCard>> {
        let ask = self.asks.first()?.clone();
        Some(self.card(&ask, cx))
    }

    /// The card of `ask`, made on first use.
    fn card(&mut self, ask: &Value, cx: &mut Context<Self>) -> Entity<QuestionCard> {
        let id = ask["id"].as_str().unwrap_or_default().to_owned();
        if let Some(card) = self.cards.get(&id) {
            return card.clone();
        }
        let place = if self.shape == Shape::Oldest { Place::OverTerminal } else { Place::Transcript };
        let card = card_of(ask, place, cx, |_, card, call, cx| match call {
            Some(call) => {
                send(card, call, cx, |_, _| {});
            }
            None => cx.emit(AskCardsEvent::Changed),
        });
        self.cards.insert(id, card.clone());
        card
    }
}

/// What a card's answer, reply or decline sends.
pub struct Call {
    pub ask: String,
    pub method: &'static str,
    pub params: Value,
}

/// The asks with a call on its way. Every card of an ask reads it, so no second view or card sends another before the reply.
#[derive(Default)]
struct Sends {
    flying: HashSet<String>,
    /// A test's calls never reach a daemon.
    #[cfg(test)]
    sent: Vec<(&'static str, Value)>,
    #[cfg(test)]
    hold: bool,
    #[cfg(test)]
    held: Vec<(String, Finish)>,
}

impl Global for Sends {}

type Finish = Box<dyn FnOnce(Result<(), String>, &mut App)>;

fn sending(ask: &str, cx: &App) -> bool {
    cx.try_global::<Sends>().is_some_and(|sends| sends.flying.contains(ask))
}

/// The card of a pending ask. `on_event` gets the call of what the person chose, or None when the card only changed size.
/// Answer on the last question of several sends one `ask.answer` with every question's answer and the note, Send reply
/// sends `ask.reply`, and Decline sends `ask.cancel`.
pub fn card_of<V: 'static>(ask: &Value, place: Place, cx: &mut Context<V>, on_event: impl Fn(&mut V, Entity<QuestionCard>, Option<Call>, &mut Context<V>) + 'static) -> Entity<QuestionCard> {
    let id = ask["id"].as_str().unwrap_or_default().to_owned();
    let questions = from_ask_record(ask);
    let context = AskContext::from_record(ask);
    let card = cx.new(|_| QuestionCard::new(id.clone(), questions.clone(), place).ask(context));
    card.update(cx, |card, cx| {
        card.set_sending(sending(&id, cx), cx);
        let id = id.clone();
        cx.observe_global::<Sends>(move |card, cx| card.set_sending(sending(&id, cx), cx)).detach();
    });
    cx.subscribe(&card, move |this, card, event: &QuestionCardEvent, cx| {
        let call = |method, params| Some(Call { ask: id.clone(), method, params });
        let call = match event {
            QuestionCardEvent::Answered(answers) => match answer_call(&id, &questions, answers) {
                Some(params) => call("ask.answer", params),
                None => return,
            },
            QuestionCardEvent::Replied(words) => call("ask.reply", json!({ "id": id, "text": words })),
            QuestionCardEvent::Declined(note) => call("ask.cancel", with_note(json!({ "id": id }), note.as_deref())),
            QuestionCardEvent::Resized => None,
        };
        on_event(this, card, call, cx);
    })
    .detach();
    card
}

/// Sends a card's call. A refusal shows on the card; on success the ask leaves the list at the next refresh. False when a
/// call for the ask is already on its way: nothing is sent then. `replied` gets whether the daemon took it.
pub fn send(card: Entity<QuestionCard>, call: Call, cx: &mut App, replied: impl FnOnce(bool, &mut App) + 'static) -> bool {
    let Call { ask, method, params } = call;
    if !cx.default_global::<Sends>().flying.insert(ask.clone()) {
        return false;
    }
    let id = ask.clone();
    let finish: Finish = Box::new(move |reply, cx| {
        cx.default_global::<Sends>().flying.remove(&id);
        let ok = reply.is_ok();
        card.update(cx, |card, cx| card.set_error(reply.err(), cx));
        replied(ok, cx);
    });
    #[cfg(test)]
    {
        let sends = cx.default_global::<Sends>();
        sends.sent.push((method, params));
        if sends.hold {
            sends.held.push((ask, finish));
        } else {
            cx.defer(|cx| finish(Ok(()), cx));
        }
    }
    #[cfg(not(test))]
    cx.spawn(async move |cx| {
        let reply = cx.background_executor().spawn(async move { daemon::call(method, params).map(|_| ()).map_err(|e| e.message) }).await;
        cx.update(|cx| finish(reply, cx))
    })
    .detach();
    true
}

#[cfg(test)]
pub fn take_sent(cx: &mut App) -> Vec<(&'static str, Value)> {
    std::mem::take(&mut cx.default_global::<Sends>().sent)
}

/// From now on a test's calls wait for `reply_for_test`.
#[cfg(test)]
pub fn hold_replies_for_test(cx: &mut App) {
    cx.default_global::<Sends>().hold = true;
}

#[cfg(test)]
pub fn reply_for_test(ask: &str, reply: Result<(), String>, cx: &mut App) {
    let held = &mut cx.default_global::<Sends>().held;
    let at = held.iter().position(|(id, _)| id == ask).expect("a call for the ask is held");
    let (_, finish) = held.remove(at);
    finish(reply, cx);
}

fn asks_of(owner: &Owner) -> Vec<Value> {
    daemon::asks_of_agent(&owner.session, &owner.agent)
}

/// What a question's answer sends: the picked labels, then the typed text. A one-answer question takes the typed text
/// over a pick.
fn answer_of(question: &Question, answers: &Answers) -> Vec<String> {
    let picked = answers.picked.get(&question.id).map(Vec::as_slice).unwrap_or_default();
    let typed = answers.typed.get(&question.id).cloned();
    if question.multi {
        return picked.iter().cloned().chain(typed).collect();
    }
    typed.or_else(|| picked.first().cloned()).into_iter().collect()
}

/// The `ask.answer` call for what the person chose, or None when they chose nothing. An ask of one question sends
/// `answer`; an ask of several sends `answers` with each answered question, and the daemon keeps a question that is left
/// out (Skip question) as not answered.
fn answer_call(ask: &str, questions: &[Question], answers: &Answers) -> Option<Value> {
    if let [only] = questions {
        let answer = answer_of(only, answers);
        return (!answer.is_empty()).then(|| with_note(json!({ "id": ask, "answer": answer }), answers.note.as_deref()));
    }
    let each: Vec<Value> = questions.iter().map(|q| (q, answer_of(q, answers))).filter(|(_, answer)| !answer.is_empty()).map(|(q, answer)| json!({ "id": q.id, "answer": answer })).collect();
    (!each.is_empty()).then(|| with_note(json!({ "id": ask, "answers": each }), answers.note.as_deref()))
}

fn with_note(mut params: Value, note: Option<&str>) -> Value {
    if let Some(note) = note {
        params["note"] = note.into();
    }
    params
}

/// What a settled ask says.
#[derive(Debug, PartialEq)]
struct Settled {
    /// Each question with what was picked or typed. None for an ask that nobody answered.
    questions: Vec<(String, Option<String>)>,
    /// The note, the reply or the reason, with its name.
    words: Option<(&'static str, String)>,
    /// What happened, who did it, where and when.
    line: String,
}

fn settled_words(ask: &Value) -> Settled {
    let status = ask["status"].as_str().unwrap_or_default();
    let answered = status == "answered";
    let answer = |id: &Value| {
        let given = ask["answers"].as_array().into_iter().flatten().find(|a| &a["id"] == id);
        let parts: Vec<&str> = given.into_iter().flat_map(|a| a["picked"].as_array().into_iter().flatten().filter_map(Value::as_str).chain(a["other"].as_str())).collect();
        if parts.is_empty() { "Not answered".to_owned() } else { parts.join(", ") }
    };
    let questions = ask["questions"].as_array().into_iter().flatten().map(|q| (q["question"].as_str().unwrap_or_default().to_owned(), answered.then(|| answer(&q["id"])))).collect();
    let by = &ask["settled_by"];
    let who = by.is_object().then(|| {
        let name = by["name"].as_str().unwrap_or(match by["kind"].as_str() {
            Some("person") => "you",
            Some("agent") => "an agent",
            _ => "a command line",
        });
        by["device"].as_str().map_or_else(|| format!(" by {name}"), |device| format!(" by {name} on {device}"))
    });
    let who = who.unwrap_or_default();
    let mut line = match status {
        "answered" => format!("Answered{who}"),
        "replied" => format!("Replied{who}"),
        "cancelled" => format!("Cancelled{who}, nobody answered"),
        "withdrawn" => format!("Withdrawn{who}, nobody answered"),
        "expired" => "Expired, nobody answered".to_owned(),
        _ => "Waiting for an answer".to_owned(),
    };
    if let Some(at) = ask["settled_at"].as_str() {
        line = format!("{line} \u{b7} {}", ui::time::local_date_time(at));
    }
    let name = match status {
        "replied" => "Reply",
        "cancelled" | "withdrawn" => "Reason",
        _ => "Note",
    };
    let words = ask["note"].as_str().filter(|note| !note.is_empty()).map(|note| (name, note.to_owned()));
    Settled { questions, words, line }
}

/// A settled ask on the question card's panel, with nothing to press.
pub fn settled_card(ask: &Value) -> Div {
    let Settled { questions, words, line } = settled_words(ask);
    let id = ask["id"].as_str().unwrap_or_default().to_owned();
    let detail = || div().min_w_0().text_size(z(tokens::text::DETAIL));
    let questions = questions.into_iter().map(|(question, answer)| {
        div().flex().flex_col().min_w_0().child(detail().text_color(c("muted")).child(question)).when_some(answer, |d, answer| d.child(div().min_w_0().text_size(z(tokens::text::BODY)).child(answer)))
    });
    question_card::panel(Place::Transcript)
        .debug_selector(move || format!("ask-settled-{id}"))
        .children(questions)
        .when_some(words, |d, (name, words)| d.child(detail().child(format!("{name}: {words}"))))
        .child(detail().text_color(c("dim")).child(line))
}

impl Render for AskCards {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown: Vec<Value> = match self.shape {
            Shape::All => self.asks.clone(),
            Shape::Oldest => self.asks.first().cloned().into_iter().collect(),
        };
        let more = self.asks.len() - shown.len();
        let mut column = div().flex().flex_col().gap(z(ROW_GAP));
        for ask in &shown {
            let card = self.card(ask, cx);
            card.update(cx, |card, cx| card.set_more(more, cx));
            column = column.child(card);
        }
        column
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{AskCards, Owner, Settled, Shape, answer_call, answer_of, asks_of, settled_card, settled_words};
    use crate::question_card::{Answers, Question, from_ask_record};
    use gpui::{Entity, IntoElement, ParentElement as _, Render, Styled as _, VisualTestContext, px};
    use serde_json::{Value, json};

    fn redraw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} shows")).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        redraw(cx);
    }

    fn type_text(cx: &mut VisualTestContext, text: &str) {
        cx.simulate_input(text);
        redraw(cx);
    }

    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        redraw(cx);
    }

    /// A pending ask of one question, or of two, on screen as the conversation shows it.
    fn shown<'a>(cx: &'a mut gpui::TestAppContext, id: &str, questions: usize) -> (Entity<AskCards>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        let session = format!("s-{id}");
        let asked: Vec<Value> =
            (1..=questions).map(|n| json!({"id": format!("q{n}"), "question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true})).collect();
        crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
            "data": {"id": id, "machine": "local", "session": session, "agent": "claude", "questions": asked, "status": "pending", "created_at": "2026-12-10T18:00:00Z"}}));
        let owner = Owner { session, agent: "claude".into() };
        let (cards, cx) = cx.add_window_view(|_, cx| AskCards::new(owner, Shape::All, cx));
        redraw(cx);
        (cards, cx)
    }

    fn sent(_: &Entity<AskCards>, cx: &mut VisualTestContext) -> Vec<(&'static str, Value)> {
        cx.update(|_, cx| super::take_sent(cx))
    }

    #[gpui::test]
    fn a_note_goes_with_the_answer_in_one_call_by_click_and_by_enter(cx: &mut gpui::TestAppContext) {
        let (cards, cx) = shown(cx, "ask-note", 1);
        click(cx, "question-add-note-ask-note");
        type_text(cx, "only for now");
        click(cx, "question-answer-ask-note");
        press(cx, "enter");
        assert!(sent(&cards, cx).is_empty(), "a note alone is not an answer");

        click(cx, "question-option-ask-note-0-0");
        click(cx, "question-answer-ask-note");
        let expected = ("ask.answer", json!({"id": "ask-note", "answer": ["Join table"], "note": "only for now"}));
        assert_eq!(sent(&cards, cx), [expected.clone()]);

        click(cx, "question-add-note-ask-note");
        click(cx, "question-add-note-ask-note");
        press(cx, "enter");
        assert_eq!(sent(&cards, cx), [expected], "Enter in the field does what Answer does, and the note's words stay");

        click(cx, "question-add-note-ask-note");
        assert!(cx.debug_bounds("question-note-ask-note").is_none());
        click(cx, "question-answer-ask-note");
        assert_eq!(sent(&cards, cx), [("ask.answer", json!({"id": "ask-note", "answer": ["Join table"]}))], "a closed note is not sent");
    }

    #[gpui::test]
    fn decline_takes_an_open_note_along_and_leaves_a_closed_one(cx: &mut gpui::TestAppContext) {
        let (cards, cx) = shown(cx, "ask-decline", 1);
        click(cx, "question-add-note-ask-decline");
        type_text(cx, "not this week");
        click(cx, "question-decline-ask-decline");
        assert_eq!(sent(&cards, cx), [("ask.cancel", json!({"id": "ask-decline", "note": "not this week"}))]);
        click(cx, "question-add-note-ask-decline");
        click(cx, "question-decline-ask-decline");
        assert_eq!(sent(&cards, cx), [("ask.cancel", json!({"id": "ask-decline"}))]);
    }

    #[gpui::test]
    fn a_note_on_several_questions_goes_once_and_enter_in_it_is_next(cx: &mut gpui::TestAppContext) {
        let (cards, cx) = shown(cx, "ask-two", 2);
        click(cx, "question-option-ask-two-0-0");
        click(cx, "question-add-note-ask-two");
        type_text(cx, "both");
        press(cx, "enter");
        assert!(cx.debug_bounds("question-option-ask-two-1-0").is_some() && sent(&cards, cx).is_empty(), "Next");
        click(cx, "question-option-ask-two-1-1");
        click(cx, "question-answer-ask-two");
        let answers = json!([{"id": "q1", "answer": ["Join table"]}, {"id": "q2", "answer": ["JSON column"]}]);
        assert_eq!(sent(&cards, cx), [("ask.answer", json!({"id": "ask-two", "answers": answers, "note": "both"}))]);
    }

    #[gpui::test]
    fn reply_sends_its_words_alone_and_the_options_are_dead(cx: &mut gpui::TestAppContext) {
        let (cards, cx) = shown(cx, "ask-reply", 1);
        click(cx, "question-option-ask-reply-0-0");
        click(cx, "question-write-reply-ask-reply");
        click(cx, "question-answer-ask-reply");
        press(cx, "enter");
        assert!(sent(&cards, cx).is_empty(), "an empty reply sends nothing");

        click(cx, "question-option-ask-reply-0-1");
        click(cx, "question-option-ask-reply-0-2");
        let card = cards.update(cx, |cards, cx| cards.first_card(cx)).unwrap();
        for key in ["2", "3", "s"] {
            let taken = card.update_in(cx, |card, window, cx| card.key(&gpui::Keystroke::parse(key).unwrap(), window, cx));
            assert!(!taken, "{key} is dead while replying");
        }
        assert!(card.update_in(cx, |card, window, cx| card.type_other("a view", window, cx)).is_err());
        click(cx, "question-reply-ask-reply");
        type_text(cx, "ask me tomorrow");
        card.read_with(cx, |card, cx| assert_eq!(card.answers(cx).merged()["q1"], ["Join table"], "no click or key reached the options"));

        card.update(cx, |card, cx| card.set_error(Some("the daemon is away".into()), cx));
        redraw(cx);
        click(cx, "question-answer-ask-reply");
        press(cx, "enter");
        let expected = ("ask.reply", json!({"id": "ask-reply", "text": "ask me tomorrow"}));
        assert_eq!(sent(&cards, cx), [expected.clone(), expected], "by click and by Enter, and the words outlive a failed call");
    }

    #[gpui::test]
    fn leaving_reply_by_its_button_or_esc_brings_the_options_and_picks_back(cx: &mut gpui::TestAppContext) {
        let (cards, cx) = shown(cx, "ask-leave", 1);
        click(cx, "question-option-ask-leave-0-0");
        click(cx, "question-add-note-ask-leave");
        type_text(cx, "kept");
        for leave_by_esc in [false, true] {
            click(cx, "question-write-reply-ask-leave");
            assert!(cx.debug_bounds("question-note-ask-leave").is_none(), "one field at a time");
            if leave_by_esc {
                press(cx, "escape");
            } else {
                click(cx, "question-write-reply-ask-leave");
            }
            assert!(cx.debug_bounds("question-reply-ask-leave").is_none() && cx.debug_bounds("question-note-ask-leave").is_some());
        }
        click(cx, "question-answer-ask-leave");
        assert_eq!(sent(&cards, cx), [("ask.answer", json!({"id": "ask-leave", "answer": ["Join table"], "note": "kept"}))]);
    }

    #[test]
    fn a_settled_ask_says_what_happened_and_who_did_it() {
        let at = "2026-12-28T14:30:00Z";
        let when = crate::ui::time::local_date_time(at);
        let ask = |status: &str, more: Value| {
            let mut ask = json!({"status": status, "questions": [{"id": "q1", "question": "Which store?"}, {"id": "q2", "question": "Which checks?"}]});
            ask.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            settled_words(&ask)
        };
        let by = |kind: &str| json!({"settled_at": at, "settled_by": {"kind": kind}, "note": "later"});
        let unanswered = vec![("Which store?".to_owned(), None), ("Which checks?".to_owned(), None)];
        let says = |words: Option<&'static str>, line: String| Settled { questions: unanswered.clone(), words: words.map(|name| (name, "later".to_owned())), line };

        let answered = ask(
            "answered",
            json!({"settled_at": at, "settled_by": {"kind": "person", "name": "sam", "device": "phone"}, "note": "later",
            "answers": [{"id": "q1", "picked": [], "other": "a view"}]}),
        );
        assert_eq!(
            answered,
            Settled {
                questions: vec![("Which store?".into(), Some("a view".into())), ("Which checks?".into(), Some("Not answered".into()))],
                words: Some(("Note", "later".into())),
                line: format!("Answered by sam on phone \u{b7} {when}"),
            }
        );
        let picked = ask("answered", json!({"answers": [{"id": "q1", "picked": ["Join table"]}, {"id": "q2", "picked": ["Unit", "Box"], "other": "iOS"}]}));
        assert_eq!(picked.questions[0].1.as_deref(), Some("Join table"));
        assert_eq!(picked.questions[1].1.as_deref(), Some("Unit, Box, iOS"));
        assert_eq!(ask("replied", by("person")), says(Some("Reply"), format!("Replied by you \u{b7} {when}")));
        assert_eq!(ask("cancelled", by("agent")), says(Some("Reason"), format!("Cancelled by an agent, nobody answered \u{b7} {when}")));
        assert_eq!(ask("cancelled", json!({})), says(None, "Cancelled, nobody answered".into()));
        assert_eq!(ask("withdrawn", by("unknown")), says(Some("Reason"), format!("Withdrawn by a command line, nobody answered \u{b7} {when}")));
        assert_eq!(ask("expired", json!({"settled_at": at})), says(None, format!("Expired, nobody answered \u{b7} {when}")));
        assert_eq!(ask("pending", json!({})), says(None, "Waiting for an answer".into()));
    }

    struct SettledAsk(Value);

    impl Render for SettledAsk {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            gpui::div().w(px(400.0)).child(settled_card(&self.0))
        }
    }

    #[gpui::test]
    fn a_settled_ask_draws_with_nothing_to_press(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let ask = json!({"id": "ask-done", "status": "replied", "note": "not now", "questions": [{"id": "q1", "question": "Which store?"}]});
        let (_view, cx) = cx.add_window_view(|_, _| SettledAsk(ask));
        redraw(cx);
        assert!(cx.debug_bounds("ask-settled-ask-done").is_some());
        assert!(cx.debug_bounds("question-answer-ask-done").is_none() && cx.debug_bounds("question-decline-ask-done").is_none());
    }

    /// t-rw4h4e61: an agent's ask shows over its own terminal only, whatever the session's terminals are labelled. An ask from outside the
    /// session's agents shows with the agent that changed last.
    #[test]
    fn an_ask_shows_in_the_pane_of_the_agent_that_asked_and_an_outside_ask_in_the_last_active_one() {
        let session = "s-rw4h-ask";
        let agent = |name: &str, active_at: &str| json!({"name": name, "view": "terminal", "state": "running", "terminal": name, "active_at": active_at});
        crate::daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "session.updated",
            "data": {"id": session, "name": "askdemo", "state": "active", "terminals": [],
                "agents": [agent("claude", "2026-12-10T17:00:00.000000000Z"), agent("pi", "2026-12-10T17:30:00.000000000Z")]}}));
        let ask = |id: &str, agent: Option<&str>, at: &str| {
            crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
                "data": {"id": id, "machine": "local", "session": session, "agent": agent, "questions": [{"id": "q1", "question": "Which repo?", "options": [], "other": true}], "status": "pending", "created_at": at}}));
        };
        ask("ask-rw4h-pi", Some("pi"), "2026-12-10T18:00:00Z");
        ask("ask-rw4h-claude", Some("claude"), "2026-12-10T18:00:01Z");
        ask("ask-rw4h-outside", None, "2026-12-10T18:00:02Z");
        let shown = |name: &str| asks_of(&Owner { session: session.into(), agent: name.into() }).iter().map(|a| a["id"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>();
        assert_eq!(shown("claude"), ["ask-rw4h-claude"], "the agent that asked shows its card");
        assert_eq!(shown("pi"), ["ask-rw4h-pi", "ask-rw4h-outside"], "an ask with no agent shows with the agent that changed last");
    }

    /// t-y9ui3hw3: pi's `ktrl ask` showed in claude's conversation.
    #[test]
    fn an_ask_shows_in_the_conversation_of_the_agent_that_asked_only() {
        let session = "s-y9ui-ask";
        let ask = |id: &str, agent: Option<&str>| {
            crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
                "data": {"id": id, "machine": "local", "session": session, "agent": agent, "questions": [{"id": "q1", "question": "Which repo?", "options": [], "other": true}], "status": "pending", "created_at": "2026-12-10T18:00:00Z"}}));
        };
        ask("ask-y9ui-pi", Some("pi"));
        ask("ask-y9ui-claude", Some("claude"));
        let shown = |agent: &str| {
            let owner = Owner { session: session.into(), agent: agent.to_owned() };
            asks_of(&owner).iter().map(|a| a["id"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(shown("pi"), ["ask-y9ui-pi"]);
        assert_eq!(shown("claude"), ["ask-y9ui-claude"]);
    }

    /// The card holds the typed answer, so it must be the same card after the list was read again.
    #[gpui::test]
    fn an_ask_that_still_waits_keeps_its_card_when_the_asks_are_listed_again(cx: &mut gpui::TestAppContext) {
        let session = "s-gap-ask";
        let ask = |id: &str, status: &str| {
            crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
                "data": {"id": id, "machine": "local", "session": session, "agent": "claude", "questions": [{"id": "q1", "question": "Which repo?", "options": [], "other": true}], "status": status, "created_at": "2026-12-10T18:00:00Z"}}));
        };
        ask("ask-gap-1", "pending");
        let owner = Owner { session: session.into(), agent: "claude".into() };
        let cards = cx.update(|cx| gpui::AppContext::new(cx, |cx| super::AskCards::new(owner, super::Shape::Oldest, cx)));
        let before = cards.update(cx, |c, cx| c.first_card(cx)).expect("the ask shows");
        ask("ask-gap-2", "pending");
        cards.update(cx, |c, cx| c.refresh(cx));
        assert_eq!(cards.update(cx, |c, cx| c.first_card(cx)), Some(before), "the person's answer is still on it");
    }

    #[test]
    fn a_one_answer_ask_sends_the_typed_text_over_a_pick_and_a_multi_ask_sends_both() {
        let with = |picked: &[&str], typed: &str| Answers {
            picked: [("q1".to_owned(), picked.iter().map(|p| (*p).to_owned()).collect())].into(),
            typed: if typed.is_empty() { Default::default() } else { [("q1".to_owned(), typed.to_owned())].into() },
            note: None,
        };
        let question = |multi: bool| Question { id: "q1".into(), header: String::new(), question: "Which store?".into(), options: Vec::new(), multi, other: true, long: None };
        assert_eq!(answer_of(&question(false), &with(&["Join table"], "")), ["Join table"]);
        assert_eq!(answer_of(&question(false), &with(&["Join table"], "a view")), ["a view"]);
        assert_eq!(answer_of(&question(true), &with(&["Join table", "JSON column"], "a view")), ["Join table", "JSON column", "a view"]);
        assert!(answer_of(&question(false), &with(&[], "")).is_empty(), "nothing picked or typed sends nothing");
    }

    #[test]
    fn an_ask_of_one_question_sends_answer_and_an_ask_of_several_sends_every_answer_at_once() {
        let option = |label: &str| json!({ "label": label });
        let one = json!({"id": "ask-1", "questions": [{"id": "q1", "question": "Which store?", "options": [option("Join table"), option("JSON column")], "other": true}]});
        let picked = |picks: &[(&str, &[&str])], typed: &[(&str, &str)]| Answers {
            picked: picks.iter().map(|(q, labels)| ((*q).to_owned(), labels.iter().map(|l| (*l).to_owned()).collect())).collect(),
            typed: typed.iter().map(|(q, text)| ((*q).to_owned(), (*text).to_owned())).collect(),
            note: None,
        };
        assert_eq!(answer_call("ask-1", &from_ask_record(&one), &picked(&[("q1", &["Join table"])], &[])), Some(json!({"id": "ask-1", "answer": ["Join table"]})), "one question takes the short form");
        assert_eq!(answer_call("ask-1", &from_ask_record(&one), &picked(&[], &[])), None);

        let three = json!({"id": "ask-3", "questions": [
            {"id": "q1", "question": "Which store?", "options": [option("Join table"), option("JSON column")], "other": true},
            {"id": "q2", "question": "Which checks?", "multi": true, "options": [option("Unit"), option("Box"), option("iOS")], "other": true},
            {"id": "q3", "question": "Ship today?", "options": [option("Yes"), option("No")], "other": false}]});
        let questions = from_ask_record(&three);
        let all = picked(&[("q1", &["Join table"]), ("q2", &["Unit", "iOS"]), ("q3", &["No"])], &[("q1", "a view"), ("q2", "the gate too")]);
        assert_eq!(
            answer_call("ask-3", &questions, &all),
            Some(json!({"id": "ask-3", "answers": [{"id": "q1", "answer": ["a view"]}, {"id": "q2", "answer": ["Unit", "iOS", "the gate too"]}, {"id": "q3", "answer": ["No"]}]}))
        );
        let skipped = picked(&[("q3", &["Yes"])], &[]);
        assert_eq!(answer_call("ask-3", &questions, &skipped), Some(json!({"id": "ask-3", "answers": [{"id": "q3", "answer": ["Yes"]}]})), "a skipped question is left out");
        assert_eq!(answer_call("ask-3", &questions, &picked(&[], &[])), None, "nothing chosen sends nothing");
    }
}
