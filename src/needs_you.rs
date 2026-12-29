//! The "Needs you" view: every open question of every machine in one keyboard list, oldest first, each on the shared
//! question card, and under them the agents that wait on something a card cannot answer. It only draws what the app
//! already holds from the daemon (`ask.list` with its events, and the sessions).

mod list;

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::ask_card::{self, Call};
use crate::daemon;
use crate::question_card::{Place, QuestionCard, is_shift_tab};
use crate::sessions::agents;
use crate::settings::{color as c, z};
use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::{self, Button, ButtonKind, Load, tokens};

pub const VIEW: &str = "needs-you";

const COLUMN_WIDTH: f32 = 680.0;
const ROW_GAP: f32 = 16.0;
const PART_GAP: f32 = 4.0;
const LINE_GAP: f32 = 8.0;

/// Whether the ask's or agent's session can be gone to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Session {
    /// The ask came from outside every session.
    None,
    Open,
    Stopped,
    Gone,
    /// Its machine has not listed its sessions, so it may still be there.
    Unlisted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub ask: Value,
    pub id: String,
    pub name: String,
    pub agent: Option<String>,
    pub machine: String,
    pub session: Session,
    /// `nav.go`'s arguments, for an open session: with the agent while the session lists it.
    pub target: Value,
    /// Its machine did not answer, so the card shows what it said before.
    pub unreachable: bool,
}

/// An agent that waits on something no card can answer: its own question tool or a permission.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub session: String,
    pub agent: String,
    pub name: String,
    pub machine: String,
    pub words: Option<String>,
    pub unreachable: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// None before the first `ask.list` answered.
    pub read: Option<Result<(), String>>,
    pub asks: Vec<Ask>,
    pub waiting: Vec<Waiting>,
    pub unreachable: Vec<(String, String)>,
}

impl Snapshot {
    /// `asks` are the answerable ones, oldest first. `current` says whether a machine's session list is its own word.
    pub fn build(read: Option<Result<(), String>>, unreachable: Vec<(String, String)>, asks: Vec<Value>, sessions: &BTreeMap<String, Value>, current: impl Fn(&str) -> bool) -> Snapshot {
        let silent = |machine: &str| unreachable.iter().any(|(m, _)| m == machine);
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let mut asked = HashSet::new();
        let asks: Vec<Ask> = asks
            .into_iter()
            .filter_map(|ask| {
                let id = text(&ask["id"])?;
                let machine = daemon::machine_of(&ask).to_owned();
                let session_id = text(&ask["session"]);
                let item = session_id.as_ref().and_then(|s| sessions.get(s));
                let agent = text(&ask["agent"]);
                if let (Some(s), Some(a)) = (&session_id, agent.clone().or_else(|| item.and_then(agents::last_active))) {
                    asked.insert((s.clone(), a));
                }
                let session = match (&session_id, item) {
                    (None, _) => Session::None,
                    (Some(_), Some(item)) if item["state"] == "stopped" => Session::Stopped,
                    (Some(_), Some(_)) => Session::Open,
                    (Some(_), None) if current(&machine) => Session::Gone,
                    (Some(_), None) => Session::Unlisted,
                };
                let listed = item.and_then(|item| text(&item["name"])).or_else(|| text(&ask["session_name"]));
                let name = match &session_id {
                    Some(session_id) => listed.unwrap_or_else(|| session_id.clone()),
                    None => listed.or_else(|| agent.clone()).unwrap_or_else(|| "Outside a session".to_owned()),
                };
                let agent = agent.filter(|a| session_id.is_some() || *a != name);
                let target = match &agent {
                    Some(agent) if item.is_some_and(|item| agents::named(item, agent).is_some()) => json!({ "session": session_id, "agent": agent }),
                    _ => json!({ "session": session_id }),
                };
                Some(Ask { unreachable: silent(&machine), id, name, agent, machine, session, target, ask })
            })
            .collect();
        let mut waiting = Vec::new();
        for (session, item) in sessions.iter().filter(|(_, item)| item["state"] != "stopped") {
            let machine = daemon::machine_of(item).to_owned();
            for (agent, words) in blocked_agents(item) {
                if !asked.contains(&(session.clone(), agent.clone())) {
                    let unreachable = silent(&machine) || item["stale"] == true;
                    let name = text(&item["name"]).unwrap_or_else(|| session.clone());
                    waiting.push(Waiting { session: session.clone(), agent, name, machine: machine.clone(), words, unreachable });
                }
            }
        }
        Snapshot { read, asks, waiting, unreachable }
    }

    fn read() -> Snapshot {
        let (read, unreachable) = daemon::ask_list();
        let asks = daemon::open_asks();
        daemon::with_sessions(|s| Snapshot::build(read, unreachable, asks, &s.items, |machine| s.current(Some(machine))))
    }

    fn spans_machines(&self) -> bool {
        let mut machines = self.asks.iter().map(|a| &a.machine).chain(self.waiting.iter().map(|w| &w.machine));
        let first = machines.next();
        machines.any(|m| Some(m) != first)
    }

    fn position(&self, ask: &str) -> Option<usize> {
        self.asks.iter().position(|a| a.id == ask)
    }
}

/// Each blocked agent of a session with what it waits for, when the daemon says. A machine whose ktrl predates
/// `agents` lists only terminals.
fn blocked_agents(item: &Value) -> Vec<(String, Option<String>)> {
    let terminals = || item["terminals"].as_array().into_iter().flatten();
    let report = |address: &Value| terminals().find(|t| !address.is_null() && t["address"] == *address).and_then(|t| t["report"]["msg"].as_str());
    let words = |w: Option<&str>| w.filter(|w| !w.is_empty()).map(str::to_owned);
    if agents::of(item).is_empty() {
        return terminals().filter(|t| t["role"] == "agent" && t["status"] == "blocked").filter_map(|t| Some((t["name"].as_str()?.to_owned(), words(t["report"]["msg"].as_str())))).collect();
    }
    agents::of(item)
        .iter()
        .filter(|a| a["status"] == "blocked" && agents::is_running(a))
        .filter_map(|a| Some((a["name"].as_str()?.to_owned(), words(a["question"].as_str().or_else(|| report(&a["terminal"]))))))
        .collect()
}

pub enum NeedsYouEvent {
    /// Go to a session or one of its agents: `nav.go`'s arguments.
    Open(Value),
}

impl EventEmitter<NeedsYouEvent> for NeedsYouView {}

pub struct NeedsYouView {
    snapshot: Snapshot,
    cards: HashMap<String, Entity<QuestionCard>>,
    /// The one card the keys reach. None until the person picks again, after the armed ask left for a reason that was
    /// not their answer: a key already on its way must not answer another question.
    armed: Option<String>,
    /// The first list was shown, after which only the person arms a card.
    settled: bool,
    /// Asks with a call from this view on its way, and those the daemon took.
    flying: HashSet<String>,
    answered: HashSet<String>,
    /// The armed ask left before the reply to its call did: what left and what to arm if the call went through.
    awaiting: Option<(String, Option<String>)>,
    /// An ask `needs_you.open` named before it was listed.
    wanted: Option<String>,
    /// The person's typing lost its field with its card. The letters still to come are text, so they are no keys until the
    /// person arms a card or presses Esc.
    cut_off: bool,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _watch: Task<()>,
}

impl Focusable for NeedsYouView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl NeedsYouView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let watch = daemon::watch_view_in(window, cx, |this: &mut Self, window, cx| this.apply(Snapshot::read(), window, cx));
        let mut view = NeedsYouView {
            snapshot: Snapshot::default(),
            cards: HashMap::new(),
            armed: None,
            settled: false,
            flying: HashSet::new(),
            answered: HashSet::new(),
            awaiting: None,
            wanted: None,
            cut_off: false,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _watch: watch,
        };
        // A test gives its own lists: the daemon's state is one per test process.
        if !cfg!(test) {
            view.apply(Snapshot::read(), window, cx);
        }
        view
    }

    pub fn apply(&mut self, next: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        if next == self.snapshot {
            return;
        }
        let listed: HashSet<&str> = next.asks.iter().map(|a| a.id.as_str()).collect();
        if let Some(armed) = self.armed.take_if(|armed| !listed.contains(armed.as_str())) {
            let at = self.snapshot.position(&armed).unwrap_or_default();
            let stays = |a: &&Ask| listed.contains(a.id.as_str());
            let after = self.snapshot.asks.iter().skip(at + 1).find(stays);
            let following = after.or_else(|| self.snapshot.asks.iter().take(at).rev().find(stays)).map(|a| a.id.clone());
            if self.answered.contains(&armed) {
                self.armed = following;
            } else if self.flying.contains(&armed) {
                self.awaiting = Some((armed, following));
            }
        }
        // A field that goes with its card would leave the keyboard nowhere.
        if let Some((left, _)) = self.cards.iter().find(|(id, card)| !listed.contains(id.as_str()) && card.read(cx).field_focused(window, cx)) {
            window.focus(&self.focus, cx);
            // An answer the person sent from the field ended their typing.
            self.cut_off = !self.answered.contains(left) && !self.flying.contains(left);
        }
        self.cards.retain(|id, _| listed.contains(id.as_str()));
        self.answered.retain(|id| listed.contains(id.as_str()));
        self.snapshot = next;
        for ask in self.snapshot.asks.clone() {
            if !self.cards.contains_key(&ask.id) {
                let card = self.new_card(&ask.ask, cx);
                self.cards.insert(ask.id, card);
            }
        }
        if let Some(wanted) = self.wanted.take_if(|wanted| self.snapshot.position(wanted).is_some()) {
            self.arm(Some(wanted), cx);
            self.scroll_to_armed();
        } else if !self.settled && self.wanted.is_none() {
            self.armed = self.snapshot.asks.first().map(|a| a.id.clone());
        }
        self.settled |= !self.snapshot.asks.is_empty() || matches!(self.snapshot.read, Some(Ok(())));
        self.mark_armed(cx);
        cx.notify();
    }

    fn new_card(&mut self, ask: &Value, cx: &mut Context<Self>) -> Entity<QuestionCard> {
        ask_card::card_of(ask, Place::List, cx, |this, card, call, cx| match call {
            Some(call) => this.send(card, call, cx),
            None => cx.notify(),
        })
    }

    fn send(&mut self, card: Entity<QuestionCard>, call: Call, cx: &mut Context<Self>) {
        let (ask, view) = (call.ask.clone(), cx.weak_entity());
        let replied = {
            let ask = ask.clone();
            move |ok: bool, cx: &mut App| {
                let _ = view.update(cx, |this, cx| this.replied(&ask, ok, cx));
            }
        };
        if ask_card::send(card, call, cx, replied) {
            self.flying.insert(ask);
        }
    }

    fn replied(&mut self, ask: &str, ok: bool, cx: &mut Context<Self>) {
        self.flying.remove(ask);
        if let Some((_, following)) = self.awaiting.take_if(|(left, _)| left == ask) {
            if ok && self.armed.is_none() {
                self.arm(following.filter(|id| self.snapshot.position(id).is_some()), cx);
                self.scroll_to_armed();
            }
        } else if ok && self.snapshot.position(ask).is_some() {
            self.answered.insert(ask.to_owned());
        }
    }

    #[cfg(test)]
    pub fn armed(&self) -> Option<&str> {
        self.armed.as_deref()
    }

    fn arm(&mut self, ask: Option<String>, cx: &mut Context<Self>) {
        self.armed = ask;
        self.awaiting = None;
        self.cut_off = false;
        self.mark_armed(cx);
        cx.notify();
    }

    fn mark_armed(&mut self, cx: &mut Context<Self>) {
        for (id, card) in &self.cards {
            let armed = self.armed.as_ref() == Some(id);
            card.update(cx, |card, cx| card.set_armed(armed, cx));
        }
    }

    fn scroll_to_armed(&self) {
        if let Some(at) = self.armed.as_ref().and_then(|id| self.snapshot.position(id)) {
            self.scroll.scroll_to_item(at);
        }
    }

    /// Arms the card of `ask`, now or once it is listed. False when the list was read and has no such ask.
    pub fn focus_ask(&mut self, ask: &str, cx: &mut Context<Self>) -> bool {
        // The app keeps this machine's ids bare.
        let ask = ask.strip_prefix("local/").unwrap_or(ask);
        if self.snapshot.position(ask).is_some() {
            self.wanted = None;
            self.arm(Some(ask.to_owned()), cx);
            self.scroll_to_armed();
            return true;
        }
        self.arm(None, cx);
        let read = matches!(self.snapshot.read, Some(Ok(())));
        self.wanted = (!read).then(|| ask.to_owned());
        !read
    }

    fn move_armed(&mut self, key: NavKey, cx: &mut Context<Self>) {
        let at = self.armed.as_ref().and_then(|id| self.snapshot.position(id));
        if let Nav::Move(to) = list_nav::step(at, key, &list_nav::flat(self.snapshot.asks.len()), list_nav::PAGE, Edge::Clamp) {
            self.wanted = None;
            self.arm(self.snapshot.asks.get(to).map(|a| a.id.clone()), cx);
        }
        self.scroll_to_armed();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" {
            self.cut_off = false;
            return self.leave_field(window, cx);
        }
        // A text field or a button in a card has the keyboard.
        if !self.focus.is_focused(window) {
            return;
        }
        if !keystroke.modifiers.modified() && (!keystroke.modifiers.shift || is_shift_tab(keystroke)) {
            let moved = match keystroke.key.as_str() {
                "j" | "k" | "enter" | "space" if self.cut_off => None,
                "j" => Some(NavKey::Down),
                "k" => Some(NavKey::Up),
                "enter" | "space" => None,
                key => list_nav::nav_key(key).filter(|key| !matches!(key, NavKey::Left | NavKey::Right)),
            };
            if let Some(key) = moved {
                self.move_armed(key, cx);
                cx.stop_propagation();
                return;
            }
        }
        let Some(card) = self.armed.as_ref().and_then(|id| self.cards.get(id)).cloned() else { return };
        if card.update(cx, |card, cx| card.key(keystroke, window, cx)) {
            cx.stop_propagation();
        }
    }

    /// Esc in a card's field gives the keyboard back to the list. It sends nothing.
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.cards.iter().find(|(_, card)| card.read(cx).field_focused(window, cx)).map(|(id, _)| id.clone());
        if held.is_some() {
            self.arm(held, cx);
            window.focus(&self.focus, cx);
            cx.stop_propagation();
        }
    }

    /// The line over a card, and the whole of a waiting agent's row. `words` take the room left before Open.
    #[allow(clippy::too_many_arguments)]
    fn header(&self, id: SharedString, name: &str, agent: Option<&str>, machine: Option<&str>, age: Option<String>, words: Option<String>, open: Result<Value, String>, cx: &mut Context<Self>) -> Div {
        let detail = |text: String| div().flex_none().child(text);
        let mut line = div()
            .flex()
            .items_center()
            .gap(z(LINE_GAP))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("muted"))
            .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(name.to_owned()));
        if let Some(agent) = agent {
            line = line.child(detail(agent.to_owned()));
        }
        if let Some(machine) = machine {
            line = line.child(detail(crate::new_session::machine_label(machine).into()));
        }
        if let Some(age) = age {
            line = line.child(detail(age).text_color(c("dim")));
        }
        let button = Button::new(id, "Open", ButtonKind::Secondary).compact().tab_stop();
        let button = match open {
            Ok(args) => button.on_click(cx.listener(move |_, _, _, cx| cx.emit(NeedsYouEvent::Open(args.clone())))),
            Err(why) => button.disabled(true).tip(why),
        };
        line.child(div().flex_1().min_w_0().truncate().text_color(c("dim")).children(words)).child(button)
    }

    fn ask_row(&self, ask: &Ask, spans: bool, cx: &mut Context<Self>) -> Option<Div> {
        let card = self.cards.get(&ask.id)?.clone();
        let name = match ask.session {
            Session::Stopped => format!("{}, stopped", ask.name),
            Session::Gone => format!("{}, gone", ask.name),
            _ => ask.name.clone(),
        };
        let open = match ask.session {
            Session::Open => Ok(ask.target.clone()),
            Session::None => Err("This question is not from a session".to_owned()),
            Session::Stopped => Err("The session is stopped".to_owned()),
            Session::Gone => Err("The session no longer exists".to_owned()),
            Session::Unlisted => Err(format!("{} has not listed its sessions", crate::new_session::machine_label(&ask.machine))),
        };
        let age = ask.ask["created_at"].as_str().map(ui::time::ago);
        let machine = spans.then_some(ask.machine.as_str());
        let header = self.header(format!("needs-you-open-{}", ask.id).into(), &name, ask.agent.as_deref(), machine, age, None, open, cx);
        let id = ask.id.clone();
        let selector = format!("needs-you-ask-{id}");
        Some(row(ask.unreachable, header.into_any_element(), Some(card.into_any_element())).debug_selector(move || selector).capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
            this.wanted = None;
            this.arm(Some(id.clone()), cx);
        })))
    }

    fn waiting_row(&self, waiting: &Waiting, spans: bool, cx: &mut Context<Self>) -> Div {
        let key = format!("{}-{}", waiting.session, waiting.agent);
        let open = Ok(json!({ "session": waiting.session, "agent": waiting.agent }));
        let machine = spans.then_some(waiting.machine.as_str());
        let words = waiting.words.as_deref().map(|words| words.split_whitespace().collect::<Vec<_>>().join(" "));
        let header = self.header(format!("needs-you-open-{key}").into(), &waiting.name, Some(&waiting.agent), machine, None, words, open, cx);
        row(waiting.unreachable, header.into_any_element(), None).debug_selector(move || format!("needs-you-waiting-{key}"))
    }
}

/// One entry of the list, centred in a column of a readable width.
fn row(unreachable: bool, header: AnyElement, body: Option<AnyElement>) -> Div {
    let column = div().flex().flex_col().w_full().min_w_0().max_w(z(COLUMN_WIDTH)).gap(z(PART_GAP)).when(unreachable, |d| d.opacity(tokens::fade::INACTIVE)).child(header).children(body);
    div().flex().justify_center().w_full().px(z(ROW_GAP)).pt(z(ROW_GAP)).child(column)
}

impl Render for NeedsYouView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let spans = self.snapshot.spans_machines();
        let load = match &self.snapshot.read {
            None => Load::Loading,
            Some(Ok(())) => Load::Ready(()),
            Some(Err(e)) => Load::Failed(e.clone().into()),
        };
        let nothing = self.snapshot.asks.is_empty() && self.snapshot.waiting.is_empty();
        let body = if nothing {
            match load {
                Load::Ready(()) => ui::empty_state("Nothing needs you", Some("Questions from your agents show up here.".into())).debug_selector(|| "needs-you-empty".into()).into_any_element(),
                load => div().size_full().children(ui::load_note("needs-you-load", &load, |_| false, "", ui::load::Place::Pane)).into_any_element(),
            }
        } else {
            let mut rows: Vec<AnyElement> = self.snapshot.asks.iter().filter_map(|ask| Some(self.ask_row(ask, spans, cx)?.into_any_element())).collect();
            rows.extend(self.snapshot.waiting.iter().map(|w| self.waiting_row(w, spans, cx).into_any_element()));
            // After the asks, so a row's place in the list stays its ask's.
            if self.snapshot.asks.is_empty() && matches!(load, Load::Failed(_)) {
                rows.extend(ui::load_note("needs-you-load", &load, |_| false, "", ui::load::Place::List));
            }
            div().id("needs-you-list").size_full().overflow_y_scroll().track_scroll(&self.scroll).pb(z(ROW_GAP)).children(rows).into_any_element()
        };
        let lines = self.snapshot.unreachable.iter().map(|(machine, why)| ui::connection_strip::line(&crate::new_session::machine_label(machine), why)).collect();
        div()
            .debug_selector(|| "needs-you".into())
            .key_context("NeedsYou")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &gpui_base::input::Escape, window, cx| this.leave_field(window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(body))
            .children(ui::connection_strip::strip("needs-you-connection", lines))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Ask, NeedsYouEvent, NeedsYouView, Session, Snapshot};
    use crate::ask_card;
    use gpui::{AppContext as _, Entity, Focusable as _, VisualTestContext};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn ask(id: &str, session: Option<&str>, agent: &str) -> Value {
        let questions = json!([{"id": "q1", "question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": true}]);
        let mut ask = json!({"id": id, "session": session, "agent": agent, "questions": questions, "status": "pending", "created_at": "2026-12-20T10:00:00Z"});
        if let Some((machine, _)) = id.split_once('/') {
            ask["machine"] = machine.into();
        }
        ask
    }

    fn sessions() -> BTreeMap<String, Value> {
        let agent = |name: &str| json!({"name": name, "view": "terminal", "state": "running"});
        [
            ("s-1", json!({"id": "s-1", "name": "api", "state": "active", "agents": [agent("claude")]})),
            ("s-2", json!({"id": "s-2", "name": "fix-login", "state": "stopped", "agents": [agent("claude")]})),
        ]
        .into_iter()
        .map(|(id, item)| (id.to_owned(), item))
        .collect()
    }

    fn snapshot(asks: Vec<Value>) -> Snapshot {
        Snapshot::build(Some(Ok(())), Vec::new(), asks, &sessions(), |_| true)
    }

    fn three() -> Snapshot {
        snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("a2", Some("s-1"), "pi"), ask("a3", Some("s-1"), "codex")])
    }

    fn redraw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    fn show<'a>(cx: &'a mut gpui::TestAppContext, first: Snapshot) -> (Entity<NeedsYouView>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        let (view, cx) = cx.add_window_view(NeedsYouView::new);
        apply(&view, cx, first);
        cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
        redraw(cx);
        (view, cx)
    }

    fn apply(view: &Entity<NeedsYouView>, cx: &mut VisualTestContext, next: Snapshot) {
        view.update_in(cx, |view, window, cx| view.apply(next, window, cx));
        redraw(cx);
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

    fn armed(view: &Entity<NeedsYouView>, cx: &mut VisualTestContext) -> Option<String> {
        view.read_with(cx, |view, _| view.armed().map(str::to_owned))
    }

    fn sent(cx: &mut VisualTestContext) -> Vec<(&'static str, Value)> {
        cx.update(|_, cx| ask_card::take_sent(cx))
    }

    fn picks(view: &Entity<NeedsYouView>, cx: &mut VisualTestContext, id: &str) -> Vec<String> {
        view.read_with(cx, |view, cx| view.cards[id].read(cx).answers(cx).merged().remove("q1").unwrap_or_default())
    }

    fn answered(id: &str, label: &str) -> (&'static str, Value) {
        ("ask.answer", json!({"id": id, "answer": [label]}))
    }

    #[gpui::test]
    fn asks_keep_their_order_and_name_machines_only_when_they_differ(cx: &mut gpui::TestAppContext) {
        let one = snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("a2", Some("s-1"), "pi")]);
        assert!(!one.spans_machines());
        let two = snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("box/a9", Some("box/s-9"), "pi")]);
        assert!(two.spans_machines());
        assert_eq!(two.asks.iter().map(|a| (a.id.as_str(), a.machine.as_str())).collect::<Vec<_>>(), [("a1", "local"), ("box/a9", "box")]);
        let (view, cx) = show(cx, two);
        let (first, second) = (cx.debug_bounds("needs-you-ask-a1").unwrap(), cx.debug_bounds("needs-you-ask-box/a9").unwrap());
        assert!(first.bottom() <= second.top(), "oldest first");
        assert_eq!(armed(&view, cx).as_deref(), Some("a1"));
    }

    #[gpui::test]
    fn keys_reach_only_the_armed_card_and_arming_moves_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        let before = cx.debug_bounds("question-card-a1").unwrap();
        press(cx, "2");
        assert_eq!(picks(&view, cx, "a1"), ["JSON column"]);
        assert!(picks(&view, cx, "a2").is_empty() && picks(&view, cx, "a3").is_empty());
        press(cx, "down");
        press(cx, "1");
        assert_eq!((armed(&view, cx).as_deref(), picks(&view, cx, "a2")), (Some("a2"), vec!["Join table".to_owned()]));
        press(cx, "j");
        press(cx, "j");
        assert_eq!(armed(&view, cx).as_deref(), Some("a3"), "the list clamps at its end");
        press(cx, "k");
        press(cx, "up");
        assert_eq!(armed(&view, cx).as_deref(), Some("a1"));
        assert_eq!(cx.debug_bounds("question-card-a1").unwrap(), before, "an armed and an unarmed card are one size");
        assert_eq!(view.read_with(cx, |view, cx| view.cards.values().filter(|c| c.read(cx).armed()).count()), 1);
        assert!(sent(cx).is_empty());
    }

    #[gpui::test]
    fn the_persons_answer_arms_the_next_card_whichever_of_reply_and_event_comes_first(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        press(cx, "1 enter");
        assert_eq!(sent(cx), [answered("a1", "Join table")]);
        cx.update(|_, cx| ask_card::reply_for_test("a1", Ok(()), cx));
        apply(&view, cx, snapshot(vec![ask("a2", Some("s-1"), "pi"), ask("a3", Some("s-1"), "codex")]));
        assert_eq!(armed(&view, cx).as_deref(), Some("a2"), "reply first");

        press(cx, "1 enter");
        apply(&view, cx, snapshot(vec![ask("a3", Some("s-1"), "codex")]));
        assert_eq!(armed(&view, cx), None, "not known yet whether the answer went through");
        press(cx, "2 enter");
        cx.update(|_, cx| ask_card::reply_for_test("a2", Ok(()), cx));
        redraw(cx);
        assert_eq!(armed(&view, cx).as_deref(), Some("a3"), "event first");
        assert_eq!(sent(cx), [answered("a2", "Join table")]);
        assert!(picks(&view, cx, "a3").is_empty());
    }

    #[gpui::test]
    fn an_ask_that_leaves_for_another_reason_arms_nothing_until_the_person_picks(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        press(cx, "down");
        apply(&view, cx, snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("a3", Some("s-1"), "codex")]));
        assert_eq!(armed(&view, cx), None);
        press(cx, "1 enter s n r");
        assert!(sent(cx).is_empty());
        assert!(picks(&view, cx, "a1").is_empty() && picks(&view, cx, "a3").is_empty());
        assert!(cx.debug_bounds("question-note-a1").is_none() && cx.debug_bounds("question-reply-a1").is_none());
        press(cx, "down");
        assert_eq!(armed(&view, cx).as_deref(), Some("a1"));

        // The call was on its way when somebody else answered: the daemon refuses it.
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        press(cx, "1 enter");
        apply(&view, cx, snapshot(vec![ask("a3", Some("s-1"), "codex")]));
        cx.update(|_, cx| ask_card::reply_for_test("a1", Err("already answered".into()), cx));
        redraw(cx);
        assert_eq!(armed(&view, cx), None);
    }

    #[gpui::test]
    fn text_typed_into_a_field_that_went_answers_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        let two = || snapshot(vec![ask("a2", Some("s-1"), "pi"), ask("a3", Some("s-1"), "codex")]);
        press(cx, "n");
        cx.simulate_input("ok ");
        apply(&view, cx, two());
        assert_eq!(armed(&view, cx), None);
        press(cx, "j u s t space 2 enter");
        assert_eq!((sent(cx), armed(&view, cx)), (vec![], None));
        press(cx, "down 2");
        assert_eq!((armed(&view, cx).as_deref(), picks(&view, cx, "a2")), (Some("a2"), vec!["JSON column".to_owned()]), "an arrow starts the keys again");

        press(cx, "n");
        apply(&view, cx, snapshot(vec![ask("a3", Some("s-1"), "codex")]));
        press(cx, "j");
        assert_eq!(armed(&view, cx), None);
        press(cx, "escape j");
        assert_eq!(armed(&view, cx).as_deref(), Some("a3"), "and so does Esc");
        assert!(sent(cx).is_empty());
    }

    #[gpui::test]
    fn an_ask_that_comes_to_an_empty_list_is_not_armed(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, snapshot(Vec::new()));
        apply(&view, cx, three());
        assert_eq!(armed(&view, cx), None);
        press(cx, "1 enter");
        assert!(sent(cx).is_empty());
    }

    #[gpui::test]
    fn an_answer_to_the_last_ask_arms_the_one_before_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        press(cx, "end 1 enter");
        assert_eq!(sent(cx), [answered("a3", "Join table")]);
        apply(&view, cx, snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("a2", Some("s-1"), "pi")]));
        assert_eq!(armed(&view, cx).as_deref(), Some("a2"));
    }

    #[gpui::test]
    fn a_click_arms_a_card(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        apply(&view, cx, snapshot(vec![ask("a2", Some("s-1"), "pi"), ask("a3", Some("s-1"), "codex")]));
        assert_eq!(armed(&view, cx), None);
        click(cx, "question-text-a3");
        assert_eq!(armed(&view, cx).as_deref(), Some("a3"));
        press(cx, "2");
        assert_eq!(picks(&view, cx, "a3"), ["JSON column"]);
    }

    #[gpui::test]
    fn an_answer_on_its_way_is_sent_once_from_any_view_and_a_refusal_shows_on_its_card(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        press(cx, "1 enter enter");
        click(cx, "question-answer-a1");
        click(cx, "question-decline-a1");
        assert_eq!(sent(cx), [answered("a1", "Join table")]);

        let second = cx.update(|window, cx| cx.new(|cx| NeedsYouView::new(window, cx)));
        second.update_in(cx, |second, window, cx| {
            second.apply(three(), window, cx);
            let card = second.cards["a1"].clone();
            card.update(cx, |card, cx| {
                card.key(&gpui::Keystroke::parse("2").unwrap(), window, cx);
                card.key(&gpui::Keystroke::parse("enter").unwrap(), window, cx);
            });
        });
        redraw(cx);
        assert!(sent(cx).is_empty(), "a reopened view sends no second answer");

        let height = cx.debug_bounds("question-card-a1").unwrap().size.height;
        cx.update(|_, cx| ask_card::reply_for_test("a1", Err("the daemon is away".into()), cx));
        redraw(cx);
        assert!(cx.debug_bounds("question-card-a1").unwrap().size.height > height, "the card says why");
        assert_eq!(picks(&view, cx, "a1"), ["Join table"], "and keeps the pick");
        press(cx, "enter");
        assert_eq!(sent(cx), [answered("a1", "Join table")]);
    }

    #[gpui::test]
    fn esc_leaves_a_field_first_and_sends_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        press(cx, "n");
        cx.simulate_input("j1");
        press(cx, "escape");
        assert!(cx.debug_bounds("question-note-a1").is_none());
        press(cx, "3");
        cx.simulate_input("kj2");
        redraw(cx);
        assert_eq!((armed(&view, cx).as_deref(), picks(&view, cx, "a1")), (Some("a1"), vec!["kj2".to_owned()]), "the field takes the letters");
        press(cx, "escape");
        press(cx, "down");
        assert_eq!(armed(&view, cx).as_deref(), Some("a2"), "the list has the keyboard again");
        press(cx, "escape");
        assert!(sent(cx).is_empty());
    }

    #[gpui::test]
    fn a_field_keeps_its_text_while_the_list_refreshes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        press(cx, "3");
        cx.simulate_input("a view");
        redraw(cx);
        let mut more = three();
        more.asks.push(snapshot(vec![ask("a4", Some("s-1"), "claude")]).asks.remove(0));
        apply(&view, cx, more);
        assert_eq!(picks(&view, cx, "a1"), ["a view"]);
    }

    #[gpui::test]
    fn shift_tab_and_s_reach_the_armed_card_and_answering_from_a_field_hands_the_keyboard_on(cx: &mut gpui::TestAppContext) {
        let mut two = ask("a1", Some("s-1"), "claude");
        two["questions"] = json!([
            {"id": "q1", "question": "Which store?", "options": [{"label": "Join table"}], "other": true},
            {"id": "q2", "question": "Ship today?", "options": [{"label": "Yes"}], "other": true}]);
        let (view, cx) = show(cx, snapshot(vec![two, ask("a2", Some("s-1"), "pi")]));
        press(cx, "s");
        assert!(cx.debug_bounds("question-option-a1-1-0").is_some());
        press(cx, "shift-tab");
        assert!(cx.debug_bounds("question-option-a1-0-0").is_some());
        press(cx, "s 2");
        cx.simulate_input("later");
        press(cx, "enter");
        assert_eq!(sent(cx), [("ask.answer", json!({"id": "a1", "answers": [{"id": "q2", "answer": ["later"]}]}))]);
        apply(&view, cx, snapshot(vec![ask("a2", Some("s-1"), "pi")]));
        press(cx, "1");
        assert_eq!((armed(&view, cx).as_deref(), picks(&view, cx, "a2")), (Some("a2"), vec!["Join table".to_owned()]));
    }

    #[test]
    fn a_header_names_stopped_gone_and_outside_sessions() {
        let mut gone = ask("a2", Some("s-9"), "claude");
        gone["session_name"] = "old-work".into();
        let asks = vec![ask("a1", Some("s-2"), "claude"), gone, ask("a3", None, "pi"), ask("box/a4", Some("box/s-1"), "pi")];
        let built = Snapshot::build(Some(Ok(())), Vec::new(), asks, &sessions(), |machine| machine == "local");
        let read = |a: &Ask| (a.name.clone(), a.agent.clone(), a.session);
        assert_eq!(
            built.asks.iter().map(read).collect::<Vec<_>>(),
            [
                ("fix-login".to_owned(), Some("claude".to_owned()), Session::Stopped),
                ("old-work".to_owned(), Some("claude".to_owned()), Session::Gone),
                ("pi".to_owned(), None, Session::None),
                ("box/s-1".to_owned(), Some("pi".to_owned()), Session::Unlisted),
            ]
        );
    }

    #[test]
    fn open_names_the_agent_while_its_session_lists_it() {
        let built = snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("a2", Some("s-1"), "pi")]);
        assert_eq!(built.asks.iter().map(|a| a.target.clone()).collect::<Vec<_>>(), [json!({"session": "s-1", "agent": "claude"}), json!({"session": "s-1"})]);
    }

    #[gpui::test]
    fn open_goes_to_a_live_session_only_and_a_stopped_ones_ask_is_still_answerable(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, snapshot(vec![ask("a1", Some("s-2"), "claude"), ask("a2", Some("s-1"), "pi")]));
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &NeedsYouEvent, _| {
                let NeedsYouEvent::Open(args) = event;
                seen.borrow_mut().push(args.clone());
            })
            .detach();
        });
        click(cx, "needs-you-open-a1");
        assert!(opened.borrow().is_empty());
        click(cx, "needs-you-open-a2");
        assert_eq!(opened.borrow().as_slice(), [json!({"session": "s-1"})]);
        click(cx, "question-option-a1-0-0");
        click(cx, "question-answer-a1");
        assert_eq!(sent(cx), [answered("a1", "Join table")]);
    }

    #[test]
    fn a_blocked_agent_has_a_row_until_it_has_an_ask() {
        let mut sessions = sessions();
        sessions.get_mut("s-1").unwrap()["agents"] = json!([
            {"name": "claude", "view": "conversation", "state": "running", "status": "blocked", "question": "Run rm -rf target?"},
            {"name": "pi", "view": "terminal", "state": "running", "status": "working"},
        ]);
        sessions.get_mut("s-2").unwrap()["agents"][0]["status"] = "blocked".into();
        let build = |asks| Snapshot::build(Some(Ok(())), Vec::new(), asks, &sessions, |_| true);
        let rows = build(Vec::new()).waiting;
        assert_eq!(
            rows.iter().map(|w| (w.name.as_str(), w.agent.as_str(), w.words.as_deref())).collect::<Vec<_>>(),
            [("api", "claude", Some("Run rm -rf target?"))],
            "a stopped session waits on nothing"
        );
        assert!(build(vec![ask("a1", Some("s-1"), "claude")]).waiting.is_empty());
        assert_eq!(build(vec![ask("a1", Some("s-1"), "pi")]).waiting.len(), 1, "another agent's ask");
    }

    #[gpui::test]
    fn machines_that_do_not_answer_show_in_the_strip_and_an_empty_list_says_so(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, snapshot(Vec::new()));
        assert!(cx.debug_bounds("needs-you-empty").is_some() && cx.debug_bounds("needs-you-connection").is_none());
        let silent = vec![("box".to_owned(), "box did not answer in time".to_owned())];
        let built = Snapshot::build(Some(Ok(())), silent, vec![ask("box/a1", Some("box/s-1"), "pi")], &sessions(), |_| false);
        assert!(built.asks[0].unreachable);
        apply(&view, cx, built);
        assert!(cx.debug_bounds("needs-you-connection").is_some() && cx.debug_bounds("question-card-box/a1").is_some());
        apply(&view, cx, Snapshot { read: Some(Err("no daemon".into())), ..Snapshot::default() });
        assert!(cx.debug_bounds("needs-you-empty").is_none(), "a failed read is not an empty list");
    }

    #[gpui::test]
    fn an_ask_named_before_it_is_listed_is_armed_when_it_shows(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, Snapshot::default());
        assert!(view.update(cx, |view, cx| view.focus_ask("local/a2", cx)));
        apply(&view, cx, three());
        assert_eq!(armed(&view, cx).as_deref(), Some("a2"));
        assert!(!view.update(cx, |view, cx| view.focus_ask("nope", cx)));
    }
}
