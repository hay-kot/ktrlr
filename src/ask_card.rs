//! The pending asks of one session (`ask.create`) as question cards the person answers in place: in the conversation's
//! transcript and in a strip over the terminal that asked. The card is the one question card
//! ([`crate::question_card`]); this keeps the asks and sends what the person chose.

use std::collections::HashMap;

use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::question_card::{Answers, Place, Question, QuestionCard, QuestionCardEvent, from_ask_record};
use crate::settings::z;

const ROW_GAP: f32 = 8.0;

/// How the cards sit: every pending ask in a column (the conversation), or the oldest one with a count of the rest
/// (the strip over a terminal, which must not cover the screen).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    All,
    Oldest,
}

/// Whose asks the cards show.
#[derive(Clone, Debug)]
pub enum Owner {
    /// The asks of an agent of the session, shown in its conversation. `agent` is its name in the session; None is the session's first agent.
    Agent { session: String, agent: Option<String> },
    /// The asks that came from this terminal, by its address: an agent's ask shows over its own terminal only, and an
    /// ask from outside the session's terminals over none (t-rw4h4e61).
    AgentTerminal(String),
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

    /// The card of `ask`, made on first use: a stepper when the ask has several questions. Answer on the last one sends
    /// one `ask.answer` with every question's answer, and Decline sends `ask.cancel`.
    fn card(&mut self, ask: &Value, cx: &mut Context<Self>) -> Entity<QuestionCard> {
        let id = ask["id"].as_str().unwrap_or_default().to_owned();
        if let Some(card) = self.cards.get(&id) {
            return card.clone();
        }
        let place = if self.shape == Shape::Oldest { Place::OverTerminal } else { Place::Transcript };
        let questions = from_ask_record(ask);
        let card = cx.new(|_| QuestionCard::new(id.clone(), questions.clone(), place));
        let asked = id.clone();
        cx.subscribe(&card, move |this, card, event: &QuestionCardEvent, cx| match event {
            QuestionCardEvent::Answered(answers) => {
                if let Some(params) = answer_call(&asked, &questions, answers) {
                    this.call(card, "ask.answer", params, cx);
                }
            }
            QuestionCardEvent::Declined => this.call(card, "ask.cancel", json!({ "id": asked }), cx),
            QuestionCardEvent::Resized => cx.emit(AskCardsEvent::Changed),
        })
        .detach();
        self.cards.insert(id, card.clone());
        card
    }

    /// Sends the card's answer. A refusal shows on the card; on success the ask leaves the list at the next refresh.
    fn call(&mut self, card: Entity<QuestionCard>, method: &'static str, params: Value, cx: &mut Context<Self>) {
        cx.spawn(async move |_, cx| {
            let reply = cx.background_executor().spawn(async move { daemon::call(method, params).map_err(|e| e.message) }).await;
            let _ = card.update(cx, |card, cx| card.set_error(reply.err(), cx));
        })
        .detach();
    }
}

fn asks_of(owner: &Owner) -> Vec<Value> {
    match owner {
        Owner::Agent { session, agent } => daemon::asks_of_agent(session, agent.as_deref()),
        Owner::AgentTerminal(address) => daemon::asks_from_terminal(address),
    }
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
/// `answer`, which every daemon takes; an ask of several sends `answers` with each answered question, and the daemon
/// keeps a question that is left out (Skip question) as not answered.
fn answer_call(ask: &str, questions: &[Question], answers: &Answers) -> Option<Value> {
    if let [only] = questions {
        let answer = answer_of(only, answers);
        return (!answer.is_empty()).then(|| json!({ "id": ask, "answer": answer }));
    }
    let each: Vec<Value> = questions.iter().map(|q| (q, answer_of(q, answers))).filter(|(_, answer)| !answer.is_empty()).map(|(q, answer)| json!({ "id": q.id, "answer": answer })).collect();
    (!each.is_empty()).then(|| json!({ "id": ask, "answers": each }))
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
    use super::{Owner, answer_call, answer_of, asks_of};
    use crate::question_card::{Answers, Question, from_ask_record};
    use serde_json::json;

    /// t-rw4h4e61: after a restart the session's main agent terminal ran a shell, and an extra agent's ask showed over
    /// that shell. The strip follows the terminal that asked, whatever the session's terminals are labelled.
    #[test]
    fn an_ask_shows_over_the_terminal_that_asked_and_an_outside_ask_over_none() {
        let session = "s-rw4h-ask";
        let terminal = |address: &str, slot: &str| json!({"name": address, "role": "agent", "address": address, "machine": "local", "slot": slot, "turn": 0});
        crate::daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "session.updated",
            "data": {"id": session, "name": "askdemo", "state": "active", "terminals": [terminal("rw4h-shell", "main"), terminal("rw4h-agent", "extra")]}}));
        let ask = |id: &str, terminal: Option<&str>| {
            crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
                "data": {"id": id, "machine": "local", "session": session, "terminal": terminal, "question": "Which repo?", "options": [], "other": true, "status": "pending", "created_at": "2026-12-10T18:00:00Z"}}));
        };
        ask("ask-rw4h-agent", Some("rw4h-agent"));
        ask("ask-rw4h-outside", None);
        let shown = |address: &str| asks_of(&Owner::AgentTerminal(address.into())).iter().map(|a| a["id"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>();
        assert_eq!(shown("rw4h-agent"), ["ask-rw4h-agent"], "the agent that asked shows its card");
        assert!(shown("rw4h-shell").is_empty(), "the session's main agent terminal does not take another terminal's ask");
        let in_conversation = asks_of(&Owner::Agent { session: session.into(), agent: None });
        assert_eq!(in_conversation.len(), 2, "an ask with no agent and the first agent's own both show in its conversation");
    }

    /// t-y9ui3hw3: pi's `ktrl ask` showed in claude's conversation.
    #[test]
    fn an_ask_shows_in_the_conversation_of_the_agent_that_asked_only() {
        let session = "s-y9ui-ask";
        let ask = |id: &str, agent: Option<&str>| {
            crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
                "data": {"id": id, "machine": "local", "session": session, "agent": agent, "question": "Which repo?", "options": [], "other": true, "status": "pending", "created_at": "2026-12-10T18:00:00Z"}}));
        };
        ask("ask-y9ui-pi", Some("pi"));
        ask("ask-y9ui-claude", Some("claude"));
        let shown = |agent: &str| {
            let owner = Owner::Agent { session: session.into(), agent: Some(agent.to_owned()) };
            asks_of(&owner).iter().map(|a| a["id"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(shown("pi"), ["ask-y9ui-pi"]);
        assert_eq!(shown("claude"), ["ask-y9ui-claude"]);
    }

    #[test]
    fn a_pane_with_no_agent_is_the_first_one_that_is_not_closed() {
        let agent = |name: &str, state: &str| json!({"name": name, "view": "conversation", "state": state});
        let session = json!({"agents": [agent("codex", "closed"), agent("claude", "running"), agent("pi", "running")]});
        assert_eq!(crate::daemon::first_open_agent(&session).as_deref(), Some("claude"));
        assert_eq!(crate::daemon::first_open_agent(&json!({"agents": []})), None);
    }

    #[test]
    fn a_one_answer_ask_sends_the_typed_text_over_a_pick_and_a_multi_ask_sends_both() {
        let with = |picked: &[&str], typed: &str| Answers {
            picked: [("q1".to_owned(), picked.iter().map(|p| (*p).to_owned()).collect())].into(),
            typed: if typed.is_empty() { Default::default() } else { [("q1".to_owned(), typed.to_owned())].into() },
        };
        let question = |multi: bool| Question { id: "q1".into(), header: String::new(), question: "Which store?".into(), options: Vec::new(), multi, other: true };
        assert_eq!(answer_of(&question(false), &with(&["Join table"], "")), ["Join table"]);
        assert_eq!(answer_of(&question(false), &with(&["Join table"], "a view")), ["a view"]);
        assert_eq!(answer_of(&question(true), &with(&["Join table", "JSON column"], "a view")), ["Join table", "JSON column", "a view"]);
        assert!(answer_of(&question(false), &with(&[], "")).is_empty(), "nothing picked or typed sends nothing");
    }

    #[test]
    fn an_ask_of_one_question_sends_answer_and_an_ask_of_several_sends_every_answer_at_once() {
        let option = |label: &str| json!({ "label": label });
        let one = json!({"id": "ask-1", "question": "Which store?", "options": [option("Join table"), option("JSON column")], "other": true,
            "questions": [{"id": "q1", "question": "Which store?", "options": [option("Join table"), option("JSON column")], "other": true}]});
        let picked = |picks: &[(&str, &[&str])], typed: &[(&str, &str)]| Answers {
            picked: picks.iter().map(|(q, labels)| ((*q).to_owned(), labels.iter().map(|l| (*l).to_owned()).collect())).collect(),
            typed: typed.iter().map(|(q, text)| ((*q).to_owned(), (*text).to_owned())).collect(),
        };
        assert_eq!(
            answer_call("ask-1", &from_ask_record(&one), &picked(&[("q1", &["Join table"])], &[])),
            Some(json!({"id": "ask-1", "answer": ["Join table"]})),
            "the call an older daemon takes too"
        );
        let old = json!({"id": "ask-0", "question": "Go?", "options": [option("Yes"), option("No")]});
        assert_eq!(answer_call("ask-0", &from_ask_record(&old), &picked(&[("q1", &["Yes"])], &[])), Some(json!({"id": "ask-0", "answer": ["Yes"]})), "a record without questions");
        assert_eq!(answer_call("ask-1", &from_ask_record(&one), &picked(&[], &[])), None);

        let three = json!({"id": "ask-3", "question": "Which store?", "options": [], "questions": [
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
