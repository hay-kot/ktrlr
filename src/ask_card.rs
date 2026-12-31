//! The pending asks of one session (`ask.create`) as question cards the person answers in place: in the conversation's
//! transcript and in a strip over the terminal of the agent that asked. An ask whose agent went on (`nonblocking`) stays
//! folded until the person opens it ([`LaterAsks`]): over the transcript, or from one line of the strip. The card is the one question card
//! ([`crate::question_card`]); this keeps the asks and sends what the person chose.

use std::collections::{HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_card::Settled;
use serde_json::{Value, json};

use crate::daemon;
use crate::question_card::{self, Answers, AskContext, Place, Question, QuestionCard, QuestionCardEvent, from_ask_record};
use crate::settings::{color as c, z};
use crate::status::{AgentStatus, Level};
use crate::ui::{self, Icon, sidebar_icons, tokens};

const ROW_GAP: f32 = 8.0;

/// How the cards of the asks an agent waits on sit: every one in a column (the conversation), or the first one with a count of
/// the rest (the strip over a terminal, which must not cover the screen).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    All,
    First,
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
    later: Entity<LaterAsks>,
    _later: Subscription,
    _watch: Task<()>,
}

pub enum AskCardsEvent {
    /// The pending asks changed, or a card changed size, so a list that holds the cards measures them again.
    Changed,
    /// The card the person had open in [`LaterAsks`] is the first one here now. An owner that scrolls brings it into view before the next
    /// frame: a field that is not drawn loses the keyboard, and the rest of an answer goes to the agent.
    OpenCardCame,
}

impl EventEmitter<AskCardsEvent> for AskCards {}

impl AskCards {
    pub fn new(owner: Owner, shape: Shape, cx: &mut Context<Self>) -> Self {
        let (asks, later) = split(asks_of(&owner));
        let place = if shape == Shape::First { Place::OverTerminal } else { Place::OverChat };
        let later = cx.new(|_| LaterAsks::new(later, place));
        let observed = cx.observe(&later, |_, _, cx| cx.notify());
        let watch = daemon::watch_view(cx, |this: &mut AskCards, cx| this.refresh(cx));
        AskCards { owner, shape, asks, cards: HashMap::new(), later, _later: observed, _watch: watch }
    }

    /// Shows the asks of `owner` from now on.
    pub fn set_owner(&mut self, owner: Owner, cx: &mut Context<Self>) {
        if self.owner.session == owner.session && self.owner.agent == owner.agent {
            return;
        }
        self.owner = owner;
        self.refresh(cx);
    }

    /// Whether no agent waits on an ask.
    pub fn is_empty(&self) -> bool {
        self.asks.is_empty()
    }

    /// How many asks an agent waits on.
    pub fn len(&self) -> usize {
        self.asks.len()
    }

    /// The asks whose agent went on.
    pub fn later(&self) -> &Entity<LaterAsks> {
        &self.later
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let (asks, later) = split(asks_of(&self.owner));
        let (moved, in_hand) = self.later.update(cx, |shown, cx| {
            let in_hand = shown.in_hand().filter(|id| asks.iter().any(|ask| id_of(ask) == *id));
            let moved = shown.hand_over(&asks);
            shown.set_asks(later, cx);
            (moved, in_hand)
        });
        for (ask, card) in moved {
            self.adopt(&ask, card, cx);
        }
        let asks = in_shown_order(asks, &self.asks, in_hand.as_deref());
        if asks == self.asks {
            return;
        }
        self.cards.retain(|id, _| asks.iter().any(|a| a["id"].as_str() == Some(id)));
        self.asks = asks;
        cx.emit(AskCardsEvent::Changed);
        if in_hand.is_some() {
            cx.emit(AskCardsEvent::OpenCardCame);
        }
        cx.notify();
    }

    /// The card of the first ask an agent waits on, the one the conversation's keys answer.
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
        let card = card_of(ask, self.place(), cx, Self::on_card);
        self.cards.insert(id, card.clone());
        card
    }

    /// Takes over the card of an ask its agent waits on now, with what the person chose and typed on it.
    fn adopt(&mut self, ask: &Value, card: Entity<QuestionCard>, cx: &mut Context<Self>) {
        let place = self.place();
        card.update(cx, |card, cx| {
            card.set_place(place, cx);
            card.set_turn(None, cx);
        });
        listen(id_of(ask), &card, ask_calls(ask), cx, Self::on_card);
        self.cards.insert(id_of(ask), card);
    }

    fn place(&self) -> Place {
        if self.shape == Shape::First { Place::OverTerminal } else { Place::Transcript }
    }

    fn on_card(&mut self, card: Entity<QuestionCard>, call: Option<Call>, cx: &mut Context<Self>) {
        match call {
            Some(call) => {
                send(card, call, cx, |_, _| {});
            }
            None => cx.emit(AskCardsEvent::Changed),
        }
    }
}

/// The asks an agent waits on, and the ones it went on without, each oldest first.
fn split(asks: Vec<Value>) -> (Vec<Value>, Vec<Value>) {
    asks.into_iter().partition(|ask| ask["nonblocking"] != true)
}

/// `asks` with the ones in `shown` where they are and the others after them, so none comes in front of a card the person uses. An ask can
/// be older than those before it, when its agent began to wait on it later. The one `in_hand` goes first.
fn in_shown_order(mut asks: Vec<Value>, shown: &[Value], in_hand: Option<&str>) -> Vec<Value> {
    asks.sort_by_key(|ask| {
        let id = ask["id"].as_str();
        (id != in_hand, shown.iter().position(|other| other["id"].as_str() == id).unwrap_or(shown.len()))
    });
    asks
}

/// The asks of one agent that hold nothing up, folded until the person opens them, and then one card with steps to the others.
pub struct LaterAsks {
    asks: Vec<Value>,
    cards: HashMap<String, Entity<QuestionCard>>,
    place: Place,
    open: bool,
    /// The place of the shown ask in `asks`.
    at: usize,
    /// Whether the person knows which ask is shown. An ask that left by itself brings another one under their hands, and a key on
    /// its way must not answer that one.
    armed: bool,
    /// The agent waits on something this card can cover.
    covers: bool,
    /// The ask the person sent something for last, and whether the daemon took it.
    sent: Option<(String, bool)>,
    /// The shown ask left before the reply to its call came. Only a call that went through gives the next card the keys.
    awaiting: Option<String>,
}

/// The shown card went, by a step, a fold or its end: its fields can hold the keyboard still.
pub struct LeftCard(pub Entity<QuestionCard>);

impl EventEmitter<LeftCard> for LaterAsks {}

impl LaterAsks {
    fn new(asks: Vec<Value>, place: Place) -> Self {
        LaterAsks { asks, cards: HashMap::new(), place, open: false, at: 0, armed: false, covers: false, sent: None, awaiting: None }
    }

    pub fn asks(&self) -> &[Value] {
        &self.asks
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `by_person`: the keys go to the card. One that a command opened waits for a click or a step.
    pub fn set_open(&mut self, open: bool, by_person: bool, cx: &mut Context<Self>) {
        let open = open && !self.asks.is_empty();
        self.armed = open && by_person;
        self.awaiting = None;
        if self.open != open {
            self.leave_card(cx);
            self.open = open;
            cx.notify();
        }
    }

    fn leave_card(&self, cx: &mut Context<Self>) {
        if let Some(card) = self.asks.get(self.at).filter(|_| self.open).and_then(|ask| self.cards.get(&id_of(ask))) {
            cx.emit(LeftCard(card.clone()));
        }
    }

    /// The ask whose card the person has open. One that a command opened, or that came by itself, is not in their hands yet.
    fn in_hand(&self) -> Option<String> {
        self.asks.get(self.at).filter(|_| self.open && self.armed).map(id_of)
    }

    /// Gives up the cards of the asks in `waited`. The open card folds without `LeftCard` when its ask is one of them: its new owner shows it
    /// in the same frame, so the keyboard stays in its fields.
    fn hand_over(&mut self, waited: &[Value]) -> Vec<(Value, Entity<QuestionCard>)> {
        let shown = self.asks.get(self.at).map(id_of);
        if waited.iter().any(|ask| Some(id_of(ask)) == shown) {
            (self.open, self.armed) = (false, false);
        }
        waited.iter().filter_map(|ask| Some((ask.clone(), self.cards.remove(&id_of(ask))?))).collect()
    }

    fn set_asks(&mut self, asks: Vec<Value>, cx: &mut Context<Self>) {
        if asks == self.asks {
            return;
        }
        let shown = self.asks.get(self.at).map(id_of);
        let still = shown.as_ref().and_then(|shown| asks.iter().position(|ask| id_of(ask) == *shown));
        if still.is_none() {
            self.leave_card(cx);
            let sent = self.sent.take().filter(|(ask, _)| Some(ask) == shown.as_ref());
            let taken = matches!(sent, Some((_, true)));
            self.awaiting = sent.filter(|_| self.armed && !taken).map(|(ask, _)| ask);
            self.armed &= taken;
        }
        self.at = still.unwrap_or(self.at).min(asks.len().saturating_sub(1));
        self.open &= !asks.is_empty();
        self.cards.retain(|id, _| asks.iter().any(|ask| id_of(ask) == *id));
        self.asks = asks;
        cx.notify();
    }

    fn turn(&mut self, forward: bool, cx: &mut Context<Self>) {
        let at = if forward { (self.at + 1).min(self.asks.len().saturating_sub(1)) } else { self.at.saturating_sub(1) };
        if at != self.at {
            self.leave_card(cx);
        }
        (self.at, self.armed, self.awaiting) = (at, true, None);
        cx.notify();
    }

    fn replied(&mut self, ask: &str, ok: bool, cx: &mut Context<Self>) {
        if self.awaiting.take_if(|awaited| awaited == ask).is_some() {
            self.armed |= ok && self.open;
            cx.notify();
        } else if self.sent.as_ref().is_some_and(|(sent, _)| sent == ask) {
            self.sent = ok.then(|| (ask.to_owned(), true));
        }
    }

    /// Whether the agent waits on something the open card can cover. The card says so and keeps the keys: the person sees this one, and
    /// another card under their hands would take a key meant for it.
    pub fn set_covers(&mut self, covers: bool, cx: &mut Context<Self>) {
        if self.covers != covers {
            self.covers = covers;
            cx.notify();
        }
    }

    /// The open card, whether or not the keys reach it.
    pub fn open_card(&mut self, cx: &mut Context<Self>) -> Option<Entity<QuestionCard>> {
        let ask = self.asks.get(self.at).filter(|_| self.open)?.clone();
        Some(self.card(&ask, cx))
    }

    /// The open card, when the owner's keys are for it.
    pub fn keyed_card(&mut self, cx: &mut Context<Self>) -> Option<Entity<QuestionCard>> {
        self.armed.then(|| self.open_card(cx)).flatten()
    }

    fn card(&mut self, ask: &Value, cx: &mut Context<Self>) -> Entity<QuestionCard> {
        let id = id_of(ask);
        if let Some(card) = self.cards.get(&id) {
            return card.clone();
        }
        let card = card_of(ask, self.place, cx, |this: &mut Self, card, call, cx| match call {
            // Its new owner sends it (`hand_over`).
            Some(call) if !this.cards.contains_key(&call.ask) => {}
            Some(call) => {
                let ask = call.ask.clone();
                let (later, asked) = (cx.weak_entity(), ask.clone());
                let replied = move |ok: bool, cx: &mut App| {
                    let _ = later.update(cx, |this, cx| this.replied(&asked, ok, cx));
                };
                if send(card, call, cx, replied) {
                    this.sent = Some((ask, false));
                }
            }
            None => cx.notify(),
        });
        cx.subscribe(&card, |this, _, event: &QuestionCardEvent, cx| {
            if let QuestionCardEvent::Turned { forward } = event {
                this.turn(*forward, cx);
            }
        })
        .detach();
        self.cards.insert(id, card.clone());
        card
    }
}

impl Render for LaterAsks {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let turn = (self.asks.len() > 1).then_some((self.at, self.asks.len()));
        let armed = self.armed;
        let card = self.open_card(cx);
        if let Some(card) = &card {
            card.update(cx, |card, cx| {
                card.set_turn(turn, cx);
                card.set_armed(armed, cx);
            });
        }
        let arm = cx.listener(|this, _: &MouseDownEvent, _, cx| {
            if !this.armed {
                this.armed = true;
                cx.notify();
            }
        });
        let covers = (self.covers && card.is_some()).then(|| {
            let words = "The agent waits for you on something else".to_owned();
            line("ask-later-covers", words, "Show").on_click(cx.listener(|this, _, _, cx| this.set_open(false, true, cx)))
        });
        div().flex().flex_col().gap(z(ROW_GAP)).children(covers).child(div().on_mouse_down(MouseButton::Left, arm).children(card))
    }
}

/// The one line over a terminal for the asks that hold nothing up. A click opens their card above it, and folds it again.
fn later_line(count: usize, open: bool, later: &Entity<LaterAsks>) -> impl IntoElement + use<> {
    let later = later.clone();
    line("ask-later-line", format!("{} for you, not blocking", count_words(count)), if open { "Hide" } else { "Show" })
        .on_click(move |_, _, cx| later.update(cx, |later, cx| later.set_open(!open, true, cx)))
}

fn line(id: &'static str, words: String, action: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .gap(z(ROW_GAP))
        .h(z(tokens::size::MENU_ROW))
        .px(z(ROW_GAP))
        .rounded(z(tokens::radius::LG))
        .border_1()
        .border_color(c("border"))
        .bg(c("popover"))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("muted"))
        .cursor_pointer()
        .hover(|s| s.text_color(c("foreground")))
        .child(ui::status_mark(AgentStatus::Blocked, sidebar_icons::ROW_ICON))
        .child(div().flex_1().min_w_0().truncate().child(words))
        .child(div().flex_none().child(action))
}

/// "1 question", "2 questions": how many asks wait, for the chip and the line.
pub fn count_words(count: usize) -> String {
    if count == 1 { "1 question".to_owned() } else { format!("{count} questions") }
}

fn id_of(ask: &Value) -> String {
    ask["id"].as_str().unwrap_or_default().to_owned()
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

/// Whether a call for the ask, or for another thing in the Needs you list, is on its way.
pub fn sending(ask: &str, cx: &App) -> bool {
    cx.try_global::<Sends>().is_some_and(|sends| sends.flying.contains(ask))
}

/// The card of a pending ask. `on_event` gets the call of what the person chose, or None when the card only changed size.
/// Answer on the last question of several sends one `ask.answer` with every question's answer and the note, Send reply
/// sends `ask.reply`, and Decline sends `ask.cancel`.
pub fn card_of<V: 'static>(ask: &Value, place: Place, cx: &mut Context<V>, on_event: impl Fn(&mut V, Entity<QuestionCard>, Option<Call>, &mut Context<V>) + 'static) -> Entity<QuestionCard> {
    let card = QuestionCard::new(id_of(ask), from_ask_record(ask), place).ask(AskContext::from_record(ask));
    wire(id_of(ask), card, ask_calls(ask), cx, on_event)
}

/// The op and params that each event of an ask's card sends.
fn ask_calls(ask: &Value) -> impl Fn(&QuestionCardEvent) -> Option<(&'static str, Value)> + 'static {
    let (ask, questions) = (id_of(ask), from_ask_record(ask));
    move |event| match event {
        QuestionCardEvent::Answered(answers) => Some(("ask.answer", answer_call(&ask, &questions, answers)?)),
        QuestionCardEvent::Replied(words) => Some(("ask.reply", json!({ "id": ask, "text": words }))),
        QuestionCardEvent::Declined(note) => Some(("ask.cancel", with_note(json!({ "id": ask }), note.as_deref()))),
        QuestionCardEvent::Resized | QuestionCardEvent::Turned { .. } => None,
    }
}

/// The card of a question an agent asks with its own tool in a conversation, on the `key` it has in a list. `agent` names the
/// session and the agent. Its calls are `conversation.answer`, as the conversation's own card sends them.
pub fn tool_card_of<V: 'static>(
    key: &str,
    request: &str,
    tool: &Value,
    agent: &Value,
    cx: &mut Context<V>,
    on_event: impl Fn(&mut V, Entity<QuestionCard>, Option<Call>, &mut Context<V>) + 'static,
) -> Entity<QuestionCard> {
    let card = QuestionCard::new(key, question_card::from_agent_tool(tool), Place::List);
    let (request, agent) = (request.to_owned(), agent.clone());
    let calls = move |event: &QuestionCardEvent| {
        let answer = match event {
            // The daemon takes empty answers as an answer, so an Enter with nothing picked must send none.
            QuestionCardEvent::Answered(answers) if answers.merged().is_empty() => return None,
            QuestionCardEvent::Answered(answers) => json!({ "request": request, "answers": answers.merged() }),
            QuestionCardEvent::Declined(_) => crate::conversation_view::decline_answer(&request),
            QuestionCardEvent::Replied(_) | QuestionCardEvent::Resized | QuestionCardEvent::Turned { .. } => return None,
        };
        Some(("conversation.answer", to_agent(&agent, answer)))
    };
    wire(key.to_owned(), card, calls, cx, on_event)
}

/// `params` of a conversation op, for the session and agent that `agent` names.
pub fn to_agent(agent: &Value, mut params: Value) -> Value {
    params["session"] = agent["session"].clone();
    params["agent"] = agent["agent"].clone();
    params
}

fn wire<V: 'static>(
    key: String,
    card: QuestionCard,
    calls: impl Fn(&QuestionCardEvent) -> Option<(&'static str, Value)> + 'static,
    cx: &mut Context<V>,
    on_event: impl Fn(&mut V, Entity<QuestionCard>, Option<Call>, &mut Context<V>) + 'static,
) -> Entity<QuestionCard> {
    let card = cx.new(|_| card);
    card.update(cx, |card, cx| {
        card.set_sending(sending(&key, cx), cx);
        let key = key.clone();
        cx.observe_global::<Sends>(move |card, cx| card.set_sending(sending(&key, cx), cx)).detach();
    });
    listen(key, &card, calls, cx, on_event);
    card
}

fn listen<V: 'static>(
    key: String,
    card: &Entity<QuestionCard>,
    calls: impl Fn(&QuestionCardEvent) -> Option<(&'static str, Value)> + 'static,
    cx: &mut Context<V>,
    on_event: impl Fn(&mut V, Entity<QuestionCard>, Option<Call>, &mut Context<V>) + 'static,
) {
    cx.subscribe(card, move |this, card, event: &QuestionCardEvent, cx| match calls(event) {
        Some((method, params)) => on_event(this, card, Some(Call { ask: key.clone(), method, params }), cx),
        None if matches!(event, QuestionCardEvent::Resized) => on_event(this, card, None, cx),
        None => {}
    })
    .detach();
}

/// Sends a card's call. A refusal shows on the card; on success the ask leaves the list at the next refresh. False when a
/// call for the ask is already on its way: nothing is sent then. `replied` gets whether the daemon took it.
pub fn send(card: Entity<QuestionCard>, call: Call, cx: &mut App, replied: impl FnOnce(bool, &mut App) + 'static) -> bool {
    send_call(call, cx, move |reply, cx| {
        let ok = reply.is_ok();
        card.update(cx, |card, cx| card.set_error(reply.err(), cx));
        replied(ok, cx);
    })
}

/// [`send`] for a call with no card: `replied` gets the refusal, to show it where the person pressed.
pub fn send_call(call: Call, cx: &mut App, replied: impl FnOnce(Result<(), String>, &mut App) + 'static) -> bool {
    let Call { ask, method, params } = call;
    if !cx.default_global::<Sends>().flying.insert(ask.clone()) {
        return false;
    }
    let id = ask.clone();
    let finish: Finish = Box::new(move |reply, cx| {
        cx.default_global::<Sends>().flying.remove(&id);
        replied(reply, cx);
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
/// out (Skip) as not answered.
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

/// A settled ask on the question card's panel, with nothing to press: each question, its answers with a tick, the words, then who and when.
pub fn settled_card(ask: &Value) -> Div {
    let Settled { questions, words, line, at } = ktrlr_card::settled(ask);
    let line = at.map_or_else(|| line.clone(), |at| format!("{line} \u{b7} {}", ui::time::local_date_time(&at)));
    let id = ask["id"].as_str().unwrap_or_default().to_owned();
    let quiet = |text: String| div().min_w_0().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(text);
    let answered = |selector: String, answer: String| {
        let tick = ui::icon(Icon::Check, sidebar_icons::ROW_ICON, c(Level::Success.token()));
        // The tick stays on the first line of an answer that wraps.
        let tick = div().flex_none().pt(z(ROW_GAP / 2.0)).child(tick);
        let words = div().flex_1().min_w_0().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::MEDIUM).child(answer);
        div().flex().debug_selector(move || selector).items_start().gap(z(ROW_GAP)).child(tick).child(words)
    };
    let selector = format!("ask-settled-{id}");
    let questions = questions.into_iter().enumerate().map(|(q, (question, answers))| {
        let skipped = answers.as_ref().is_some_and(Vec::is_empty);
        question_card::inset()
            .flex()
            .flex_col()
            .child(div().min_w_0().text_size(z(tokens::text::BODY)).child(question))
            .children(answers.unwrap_or_default().into_iter().enumerate().map(|(a, answer)| answered(format!("ask-settled-answer-{id}-{q}-{a}"), answer)))
            .when(skipped, |d| d.child(quiet(ktrlr_card::NOT_ANSWERED.to_owned())))
    });
    question_card::panel(Place::Transcript)
        .debug_selector(move || selector)
        .children(questions)
        .when_some(words, |d, (name, words)| {
            let name = quiet(name.to_owned()).flex_none();
            let words = div().flex_1().min_w_0().child(words);
            d.child(question_card::inset().flex().items_baseline().gap(z(ROW_GAP)).text_size(z(tokens::text::BODY)).child(name).child(words))
        })
        .child(question_card::inset().child(quiet(line)))
}

impl Render for AskCards {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown: Vec<Value> = match self.shape {
            Shape::All => self.asks.clone(),
            Shape::First => self.asks.first().cloned().into_iter().collect(),
        };
        let more = self.asks.len() - shown.len();
        let mut column = div().flex().flex_col().gap(z(ROW_GAP));
        let later = self.later.read(cx);
        let (count, open) = (later.asks.len(), later.open);
        let line = (self.shape == Shape::First && count > 0).then(|| later_line(count, open, &self.later));
        // One card at a time over a terminal: the one the person opened, and the agent's own is back once they fold it.
        if line.is_some() && open {
            self.later.update(cx, |later, cx| later.set_covers(!shown.is_empty(), cx));
            return column.child(self.later.clone()).children(line);
        }
        for ask in &shown {
            let card = self.card(ask, cx);
            card.update(cx, |card, cx| {
                card.set_more(more, cx);
                card.set_armed(!open, cx);
            });
            column = column.child(card);
        }
        column.children(line)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{AskCards, Owner, Shape, answer_call, answer_of, asks_of, settled_card};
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

    #[gpui::test]
    fn over_a_terminal_a_question_nobody_waits_on_is_one_line_that_opens_its_card(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let ask = |id: &str, nonblocking: bool| {
            crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
                "data": {"id": id, "machine": "local", "session": "s-line", "agent": "claude", "nonblocking": nonblocking, "status": "pending", "created_at": "2026-12-29T18:00:00Z",
                    "questions": [{"id": "q1", "question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true}]}}));
        };
        ask("later-1", true);
        ask("later-2", true);
        let owner = Owner { session: "s-line".into(), agent: "claude".into() };
        let (cards, cx) = cx.add_window_view(|_, cx| AskCards::new(owner, Shape::First, cx));
        redraw(cx);
        assert!(cx.debug_bounds("ask-later-line").is_some() && cx.debug_bounds("question-card-later-1").is_none());
        click(cx, "ask-later-line");
        let (card, line) = (cx.debug_bounds("question-card-later-1").expect("open"), cx.debug_bounds("ask-later-line").unwrap());
        assert!(card.bottom() <= line.top());
        assert!(cx.debug_bounds("question-number-later-1-0-0").is_none(), "the terminal has the keys");
        click(cx, "question-next-later-1");
        click(cx, "question-option-later-2-0-1");
        click(cx, "question-answer-later-2");
        assert_eq!(sent(&cards, cx), [("ask.answer", json!({"id": "later-2", "answer": ["JSON column"]}))]);

        ask("blocks", false);
        cards.update(cx, |cards, cx| cards.refresh(cx));
        redraw(cx);
        assert!(cx.debug_bounds("question-card-blocks").is_none(), "one card at a time covers the screen");
        click(cx, "ask-later-line");
        assert!(cx.debug_bounds("question-card-blocks").is_some() && cx.debug_bounds("question-card-later-2").is_none());
    }

    #[gpui::test]
    fn over_a_terminal_a_question_the_agent_begins_to_wait_on_opens_with_the_persons_pick(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let ask = |nonblocking: bool| {
            crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
                "data": {"id": "strip-1", "machine": "local", "session": "s-strip-waited", "agent": "pi", "nonblocking": nonblocking, "status": "pending", "created_at": "2026-12-29T18:00:00Z",
                    "questions": [{"id": "q1", "question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true}]}}));
        };
        ask(true);
        let owner = Owner { session: "s-strip-waited".into(), agent: "pi".into() };
        let (cards, cx) = cx.add_window_view(|_, cx| AskCards::new(owner, Shape::First, cx));
        redraw(cx);
        click(cx, "ask-later-line");
        click(cx, "question-option-strip-1-0-1");
        ask(false);
        cards.update(cx, |cards, cx| cards.refresh(cx));
        redraw(cx);
        assert!(cx.debug_bounds("ask-later-line").is_none());
        click(cx, "question-answer-strip-1");
        assert_eq!(sent(&cards, cx), [("ask.answer", json!({"id": "strip-1", "answer": ["JSON column"]}))]);
    }

    fn waits_ask(session: &str, id: &str, nonblocking: bool, second: u32) {
        crate::daemon::apply_event_for_test(json!({"seq": 2, "machine": "local", "type": "ask.changed",
            "data": {"id": id, "machine": "local", "session": session, "agent": "pi", "nonblocking": nonblocking, "status": "pending", "created_at": format!("2026-12-29T18:00:0{second}Z"),
                "questions": [{"id": "q1", "question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true}]}}));
    }

    #[gpui::test]
    fn over_a_terminal_the_open_card_stays_on_screen_when_an_older_question_waits_too(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let session = "s-strip-open";
        waits_ask(session, "so-older", false, 0);
        waits_ask(session, "so-open", true, 1);
        let owner = Owner { session: session.into(), agent: "pi".into() };
        let (cards, cx) = cx.add_window_view(|_, cx| AskCards::new(owner, Shape::First, cx));
        redraw(cx);
        click(cx, "ask-later-line");
        click(cx, "question-option-so-open-0-2");
        type_text(cx, "a vi");
        waits_ask(session, "so-open", false, 1);
        cards.update(cx, |cards, cx| cards.refresh(cx));
        redraw(cx);
        type_text(cx, "ew");
        press(cx, "enter");
        assert_eq!(sent(&cards, cx), [("ask.answer", json!({"id": "so-open", "answer": ["a view"]}))]);
    }

    #[gpui::test]
    fn over_a_terminal_an_older_question_that_begins_to_wait_comes_after_the_shown_one(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let session = "s-strip-after";
        waits_ask(session, "sa-older", true, 0);
        waits_ask(session, "sa-shown", false, 1);
        let owner = Owner { session: session.into(), agent: "pi".into() };
        let (cards, cx) = cx.add_window_view(|_, cx| AskCards::new(owner, Shape::First, cx));
        redraw(cx);
        click(cx, "question-option-sa-shown-0-2");
        type_text(cx, "a vi");
        waits_ask(session, "sa-older", false, 0);
        cards.update(cx, |cards, cx| cards.refresh(cx));
        redraw(cx);
        assert!(cx.debug_bounds("question-card-sa-older").is_none());
        type_text(cx, "ew");
        press(cx, "enter");
        assert_eq!(sent(&cards, cx), [("ask.answer", json!({"id": "sa-shown", "answer": ["a view"]}))]);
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
        let cards = cx.update(|cx| gpui::AppContext::new(cx, |cx| super::AskCards::new(owner, super::Shape::First, cx)));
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
