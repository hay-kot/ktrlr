//! The pending asks of one session (`ask.create`), as cards the person answers in place: in the conversation's
//! transcript and in a strip over the session's agent terminal. Both draw this one component, so an ask reads and
//! answers the same wherever it shows.

use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::{self, Button, ButtonKind, Icon, sidebar_icons, tokens};

/// Inside a card: around its edge and between its parts.
const CARD_GAP: f32 = 14.0;
const OPTION_GAP: f32 = 4.0;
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
    picked: HashMap<String, Vec<String>>,
    others: HashMap<String, Entity<InputState>>,
    errors: HashMap<String, String>,
    _watch: Task<()>,
}

pub enum AskCardsEvent {
    /// The pending asks changed, so a list that holds the cards measures them again.
    Changed,
}

impl EventEmitter<AskCardsEvent> for AskCards {}

impl AskCards {
    pub fn new(owner: Owner, shape: Shape, cx: &mut Context<Self>) -> Self {
        let asks = asks_of(&owner);
        let watch = daemon::watch_view(cx, |this: &mut AskCards, cx| this.refresh(cx));
        AskCards { owner, shape, asks, picked: HashMap::new(), others: HashMap::new(), errors: HashMap::new(), _watch: watch }
    }

    pub fn is_empty(&self) -> bool {
        self.asks.is_empty()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let asks = asks_of(&self.owner);
        if asks == self.asks {
            return;
        }
        let pending = |id: &String| asks.iter().any(|a| a["id"].as_str() == Some(id));
        self.picked.retain(|id, _| pending(id));
        self.others.retain(|id, _| pending(id));
        self.errors.retain(|id, _| pending(id));
        self.asks = asks;
        cx.emit(AskCardsEvent::Changed);
        cx.notify();
    }

    fn pick(&mut self, ask: &Value, label: &str, cx: &mut Context<Self>) {
        let id = ask["id"].as_str().unwrap_or_default().to_owned();
        let picked = self.picked.entry(id).or_default();
        if ask["multi"] == true {
            match picked.iter().position(|p| p == label) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(label.to_owned()),
            }
        } else {
            *picked = vec![label.to_owned()];
        }
        cx.notify();
    }

    fn other_field(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(field) = self.others.get(id) {
            return field.clone();
        }
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Type an answer"));
        let ask = id.to_owned();
        cx.subscribe(&field, move |this, _, event: &InputEvent, cx| {
            match event {
                InputEvent::PressEnter { .. } => this.submit(&ask, cx),
                // Typing can make the answer ready, which lights the Answer button.
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        })
        .detach();
        self.others.insert(id.to_owned(), field.clone());
        field
    }

    fn typed(&self, id: &str, cx: &App) -> String {
        self.others.get(id).map(|f| f.read(cx).value().trim().to_owned()).unwrap_or_default()
    }

    fn submit(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(ask) = self.asks.iter().find(|a| a["id"].as_str() == Some(id)) else { return };
        let answer = answer_of(ask, self.picked.get(id).map(Vec::as_slice).unwrap_or_default(), &self.typed(id, cx));
        if answer.is_empty() {
            return;
        }
        self.call(id, "ask.answer", json!({ "id": id, "answer": answer }), cx);
    }

    fn call(&mut self, id: &str, method: &'static str, params: Value, cx: &mut Context<Self>) {
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let reply = cx.background_executor().spawn(async move { daemon::call(method, params).map_err(|e| e.message) }).await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(_) => this.errors.remove(&id),
                    Err(message) => this.errors.insert(id, message),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn card(&mut self, ask: &Value, rest: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = ask["id"].as_str().unwrap_or_default().to_owned();
        let picked = self.picked.get(&id).cloned().unwrap_or_default();
        let multi = ask["multi"] == true;
        let header = ask["header"].as_str().filter(|h| !h.is_empty()).map(str::to_owned);
        let mut card = div()
            .id(SharedString::from(format!("ask-{id}")))
            .debug_selector(|| "ask-card".into())
            .flex()
            .flex_col()
            .gap(z(OPTION_GAP))
            .p(z(CARD_GAP))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(c("border"))
            // Over a terminal the card needs a fill the screen cannot show through.
            .bg(if self.shape == Shape::Oldest { c("popover") } else { c("row_step") })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(ROW_GAP))
                    .child(ui::chip("Question", None, ui::Tone::Neutral))
                    .when_some(header, |d, header| d.child(ui::chip(header, None, ui::Tone::Neutral)))
                    .child(div().flex_1())
                    .when(rest > 0, |d| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("{rest} more")))),
            )
            .child(div().pt(z(OPTION_GAP)).pb(z(OPTION_GAP)).text_size(z(tokens::text::FIELD)).child(ask["question"].as_str().unwrap_or_default().to_owned()));
        for (n, option) in ask["options"].as_array().into_iter().flatten().enumerate() {
            let label = option["label"].as_str().unwrap_or_default().to_owned();
            let description = option["description"].as_str().unwrap_or_default().to_owned();
            let on = picked.contains(&label);
            let mark = match (multi, on) {
                (true, true) => Icon::Check,
                (false, true) => Icon::StatusDone,
                _ => Icon::StatusOpen,
            };
            let ask = ask.clone();
            card = card.child(
                div()
                    .id(SharedString::from(format!("ask-option-{id}-{n}")))
                    .flex()
                    .items_start()
                    .gap(z(ROW_GAP))
                    .px(z(8.0))
                    .py(z(6.0))
                    .rounded(z(tokens::radius::MD))
                    .cursor_pointer()
                    .hover(|s| s.bg(c("hover")))
                    .when(on, |d| d.bg(c("selected")))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(&ask, &label, cx)))
                    .child(div().pt(z(2.0)).child(ui::icon(mark, sidebar_icons::ROW_ICON, if on { c("accent") } else { c("dim") })))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().text_size(z(tokens::text::BODY)).child(option["label"].as_str().unwrap_or_default().to_owned()))
                            .when(!description.is_empty(), |d| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(description))),
                    ),
            );
        }
        if ask["other"] != false {
            let field = self.other_field(&id, window, cx);
            card = card.child(
                div().flex().items_center().gap(z(ROW_GAP)).px(z(8.0)).child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("Other")).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(z(tokens::size::LIST_ROW))
                        .flex()
                        .items_center()
                        .px(z(8.0))
                        .rounded(z(tokens::radius::MD))
                        .border_1()
                        .border_color(c("border"))
                        .bg(c("canvas"))
                        .text_size(z(tokens::text::BODY))
                        .child(Input::new(&field)),
                ),
            );
        }
        let ready = !answer_of(ask, &picked, &self.typed(&id, cx)).is_empty();
        let (skip, answer) = (id.clone(), id.clone());
        card.when_some(self.errors.get(&id).cloned(), |d, error| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(error)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(z(ROW_GAP))
                    .pt(z(OPTION_GAP))
                    .child(
                        Button::new(SharedString::from(format!("ask-skip-{id}")), "Skip", ButtonKind::Secondary)
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| this.call(&skip, "ask.cancel", json!({ "id": skip }), cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("ask-answer-{id}")), "Answer", ButtonKind::Primary)
                            .compact()
                            .disabled(!ready)
                            .on_click(cx.listener(move |this, _, _, cx| this.submit(&answer, cx))),
                    ),
            )
            .into_any_element()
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

/// What an answer sends: the picked labels, then the typed text. One-answer asks take the typed text over a pick.
fn answer_of(ask: &Value, picked: &[String], typed: &str) -> Vec<String> {
    let typed = (!typed.is_empty()).then(|| typed.to_owned());
    if ask["multi"] == true {
        return picked.iter().cloned().chain(typed).collect();
    }
    typed.or_else(|| picked.first().cloned()).into_iter().collect()
}

impl Render for AskCards {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown: Vec<Value> = match self.shape {
            Shape::All => self.asks.clone(),
            Shape::Oldest => self.asks.first().cloned().into_iter().collect(),
        };
        let rest = self.asks.len() - shown.len();
        let mut column = div().flex().flex_col().gap(z(ROW_GAP));
        for ask in &shown {
            column = column.child(self.card(ask, rest, window, cx));
        }
        column
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::answer_of;
    use serde_json::json;

    #[test]
    fn a_one_answer_ask_sends_the_typed_text_over_a_pick_and_a_multi_ask_sends_both() {
        let one = json!({"multi": false});
        let many = json!({"multi": true});
        let picked = ["Join table".to_owned(), "JSON column".to_owned()];
        assert_eq!(answer_of(&one, &picked[..1], ""), ["Join table"]);
        assert_eq!(answer_of(&one, &picked[..1], "a view"), ["a view"]);
        assert_eq!(answer_of(&many, &picked, "a view"), ["Join table", "JSON column", "a view"]);
        assert!(answer_of(&one, &[], "").is_empty(), "nothing picked or typed sends nothing");
    }
}
