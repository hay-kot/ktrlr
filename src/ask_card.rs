//! The pending asks of one session (`ask.create`) as question cards the person answers in place: in the conversation's
//! transcript and in a strip over the session's agent terminal. The card is the one question card
//! ([`crate::question_card`]); this keeps the asks and sends what the person chose.

use std::collections::HashMap;

use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::question_card::{Answers, Place, QuestionCard, QuestionCardEvent, from_ask_record};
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
    Session(String),
    /// The session whose main agent runs in this terminal, if any: the terminal's session can show up after its pane.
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

    /// The card of `ask`, made on first use. Answer sends `ask.answer` and Decline `ask.cancel`. An ask holds one
    /// question, so its card has no Skip question.
    fn card(&mut self, ask: &Value, cx: &mut Context<Self>) -> Entity<QuestionCard> {
        let id = ask["id"].as_str().unwrap_or_default().to_owned();
        if let Some(card) = self.cards.get(&id) {
            return card.clone();
        }
        let place = if self.shape == Shape::Oldest { Place::OverTerminal } else { Place::Transcript };
        let question = from_ask_record(ask);
        let multi = question.multi;
        let card = cx.new(|_| QuestionCard::new(id.clone(), vec![question], place));
        let asked = id.clone();
        cx.subscribe(&card, move |this, card, event: &QuestionCardEvent, cx| match event {
            QuestionCardEvent::Answered(answers) => {
                let answer = answer_of(multi, answers, &asked);
                if !answer.is_empty() {
                    this.call(card, "ask.answer", json!({ "id": asked, "answer": answer }), cx);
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
        Owner::Session(session) => daemon::asks_of(session),
        Owner::AgentTerminal(address) => main_agent_session(address).map(|session| daemon::asks_of(&session)).unwrap_or_default(),
    }
}

/// The session whose main agent runs in the terminal at `address`: the agent labelled main, else one with no slot.
fn main_agent_session(address: &str) -> Option<String> {
    daemon::with_sessions(|d| {
        d.items.iter().find_map(|(id, session)| {
            let terminals = session["terminals"].as_array()?;
            let agents = || terminals.iter().filter(|t| t["role"] == "agent");
            let main = agents().find(|t| t["slot"] == "main").or_else(|| agents().find(|t| t["slot"].is_null()))?;
            (main["address"].as_str() == Some(address)).then(|| id.clone())
        })
    })
}

/// What an answer sends: the picked labels, then the typed text. A one-answer ask takes the typed text over a pick.
fn answer_of(multi: bool, answers: &Answers, id: &str) -> Vec<String> {
    let picked = answers.picked.get(id).map(Vec::as_slice).unwrap_or_default();
    let typed = answers.typed.get(id).cloned();
    if multi {
        return picked.iter().cloned().chain(typed).collect();
    }
    typed.or_else(|| picked.first().cloned()).into_iter().collect()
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
    use super::answer_of;
    use crate::question_card::Answers;

    #[test]
    fn a_one_answer_ask_sends_the_typed_text_over_a_pick_and_a_multi_ask_sends_both() {
        let with = |picked: &[&str], typed: &str| Answers {
            picked: [("a-1".to_owned(), picked.iter().map(|p| (*p).to_owned()).collect())].into(),
            typed: if typed.is_empty() { Default::default() } else { [("a-1".to_owned(), typed.to_owned())].into() },
        };
        assert_eq!(answer_of(false, &with(&["Join table"], ""), "a-1"), ["Join table"]);
        assert_eq!(answer_of(false, &with(&["Join table"], "a view"), "a-1"), ["a view"]);
        assert_eq!(answer_of(true, &with(&["Join table", "JSON column"], "a view"), "a-1"), ["Join table", "JSON column", "a view"]);
        assert!(answer_of(false, &with(&[], ""), "a-1").is_empty(), "nothing picked or typed sends nothing");
    }
}
