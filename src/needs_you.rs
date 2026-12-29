//! What the "Needs you" button opens: everything that waits for the person, on every machine, in one keyboard list. One question is
//! open on the shared question card and the rest are rows, first what holds an agent or a guest up, then what does not block.
//! It only draws what the app already holds from the daemon ([`daemon::needs_you`]).

mod list;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

pub use self::list::{Item, Kind, List, Sources};
use crate::ask_card::{self, Call};
use crate::conversation_view::marked_text;
use crate::daemon;
use crate::question_card::{Place, QuestionCard, is_shift_tab};
use crate::sessions::agents;
use crate::settings::{color as c, z};
use crate::sharing::proposals::{Card, NOT_SENT, STALE};
use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::{self, Button, ButtonKind, Load, tokens};

/// The id of the overlay that shows the view.
pub const OVERLAY: &str = "needs-you";
pub const WIDTH: f32 = 460.0;
pub const MAX_HEIGHT: f32 = 640.0;

const EDGE: f32 = 12.0;
const ROW_HEIGHT: f32 = 44.0;
const ROW_GAP: f32 = 6.0;
const LINE_GAP: f32 = 8.0;
const EMPTY_HEIGHT: f32 = 140.0;
/// How long a press can still be meant for what the list showed before it changed.
const SETTLE: Duration = Duration::from_millis(500);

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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// None before the first `ask.list` answered.
    pub read: Option<Result<(), String>>,
    pub list: List,
    /// The machines that did not answer, each with why.
    pub unreachable: Vec<(String, String)>,
}

impl Snapshot {
    fn item(&self, key: &str) -> Option<&Item> {
        self.list.items.iter().find(|item| item.key == key)
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.list.items.iter().position(|item| item.key == key)
    }

    fn has_card(&self, key: &str) -> bool {
        self.item(key).is_some_and(Item::has_card)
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

#[derive(Clone)]
pub enum NeedsYouEvent {
    /// Go to a session or one of its agents: `nav.go`'s arguments.
    Open(Value),
    /// Go to a part of a share: `share.show`'s arguments.
    ShowShare(Value),
    /// A toast for what failed when its row is gone, so no row can say it.
    Failed { title: &'static str, why: String },
}

impl EventEmitter<NeedsYouEvent> for NeedsYouView {}

pub struct NeedsYouView {
    snapshot: Snapshot,
    cards: HashMap<String, Entity<QuestionCard>>,
    /// The one question that shows its card.
    open: Option<String>,
    /// The item the keys reach: the open card, or a row the arrows went to. None until the person picks again, after the item left
    /// for a reason that was not their answer: a key already on its way must not answer another question.
    at: Option<String>,
    /// The first list was shown, after which only the person gives a card the keys.
    settled: bool,
    /// Items with a call from this view on its way, and those the daemon took.
    flying: HashSet<String>,
    answered: HashSet<String>,
    /// Why the daemon refused what the person pressed on a row.
    refused: HashMap<String, String>,
    /// The item with the keys left before the reply to its call did: what left and what to open if the call went through.
    awaiting: Option<(String, Option<String>)>,
    /// An ask `needs_you.open` named before it was listed, and whether a person named it.
    wanted: Option<(String, bool)>,
    /// The person's typing lost its field with its card. The letters still to come are text, so they are no keys until the
    /// person picks an item or presses Esc.
    cut_off: bool,
    /// When items last moved under the pointer, and whether the person's own click moved them.
    moved: Option<(Instant, bool)>,
    /// When the person's answer gave the next question the keys.
    handed_on: Option<Instant>,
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
        let watch = daemon::watch_view_in(window, cx, |this: &mut Self, window, cx| this.apply(daemon::needs_you(), window, cx));
        let mut view = NeedsYouView {
            snapshot: Snapshot::default(),
            cards: HashMap::new(),
            open: None,
            at: None,
            settled: false,
            flying: HashSet::new(),
            answered: HashSet::new(),
            refused: HashMap::new(),
            awaiting: None,
            wanted: None,
            cut_off: false,
            moved: None,
            handed_on: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _watch: watch,
        };
        // A test gives its own lists: the daemon's state is one per test process.
        if !cfg!(test) {
            view.apply(daemon::needs_you(), window, cx);
        }
        view
    }

    /// The pop-over comes up. A person's click or key gives the open question the keys. One that a command opened waits for a click
    /// or an arrow, since the person can be typing somewhere else.
    pub fn shown(&mut self, person: bool, cx: &mut Context<Self>) {
        if self.open.is_none() {
            self.open = self.first_card();
        }
        let at = self.open.clone().filter(|_| person);
        self.settled = !person || at.is_some() || self.snapshot.read.is_some();
        self.go(at, cx);
        self.cut_off = !person;
        self.scroll_to(self.open.clone());
    }

    fn first_card(&self) -> Option<String> {
        self.snapshot.list.items.iter().find(|item| item.has_card()).map(|item| item.key.clone())
    }

    pub fn apply(&mut self, next: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        if next == self.snapshot {
            return;
        }
        let listed: HashSet<&str> = next.list.items.iter().map(|item| item.key.as_str()).collect();
        let kept_places = self.snapshot.list.items.iter().map(|item| &item.key).eq(next.list.items.iter().map(|item| &item.key).take(self.snapshot.list.items.len()));
        let rewritten = next.list.items.iter().any(|item| !item.has_card() && self.snapshot.item(&item.key).is_some_and(|old| old.kind != item.kind));
        let was_open = self.open.clone();
        let gone = |key: &String| !listed.contains(key.as_str());
        // The last frame's elements still know who holds the keyboard. A field or button that goes with its item would leave it nowhere.
        let typing = self.typing_in(window, cx).filter(|key| gone(key));
        let held_by_gone = self.open.as_ref().is_some_and(gone) && self.typing_in(window, cx).is_none();
        if typing.is_some() || held_by_gone && self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        if let Some(left) = &typing {
            // An answer the person sent from the field ended their typing.
            self.cut_off = !self.answered.contains(left) && !self.flying.contains(left);
        }
        // A button of a row can have the keyboard. If it goes, the list gets the keyboard, and the Enter meant for the button must not
        // answer the open question.
        let on_button = self.focus.contains_focused(window, cx) && !self.focus.is_focused(window) && self.typing_in(window, cx).is_none();
        if on_button && !held_by_gone && self.snapshot.list.items.iter().any(|item| gone(&item.key)) {
            self.at = None;
        }
        let following = self.at.as_ref().filter(|at| gone(at)).map(|at| self.following(at, &listed));
        self.open.take_if(|open| gone(open));
        if let Some(following) = following
            && let Some(left) = self.at.take()
        {
            if self.answered.contains(&left) {
                self.open = self.open.take().or(following);
                self.at = self.open.clone();
                self.handed_on = Some(cx.background_executor().now());
            } else if self.flying.contains(&left) {
                self.awaiting = Some((left, following));
            }
        }
        self.cards.retain(|key, _| listed.contains(key.as_str()));
        self.answered.retain(|key| listed.contains(key.as_str()));
        // An approved message leaves the list even when its send failed, and that news can come right after the refusal.
        let unread = self.moved.is_some_and(|(at, _)| Self::is_fresh(at, cx));
        for (key, why) in self.refused.extract_if(|key, _| !listed.contains(key.as_str())) {
            if unread && self.snapshot.item(&key).is_some_and(|item| matches!(item.kind, Kind::Message(_))) {
                cx.emit(NeedsYouEvent::Failed { title: NOT_SENT, why });
            }
        }
        let was_empty = self.snapshot.list.items.is_empty();
        self.snapshot = next;
        for item in self.snapshot.list.items.clone() {
            if !self.cards.contains_key(&item.key)
                && let Some(card) = self.new_card(&item, cx)
            {
                self.cards.insert(item.key, card);
            }
        }
        if let Some((wanted, person)) = self.wanted.take_if(|(wanted, _)| self.snapshot.has_card(wanted)) {
            let typing = self.typing_in(window, cx).is_some();
            if typing {
                window.focus(&self.focus, cx);
            }
            self.unfold(wanted, person && !typing, cx);
        } else if !self.settled && self.wanted.is_none() {
            self.open = self.first_card();
            self.at = self.open.clone();
        }
        if was_empty && self.open.is_none() {
            self.open = self.first_card();
        }
        self.settled |= !self.snapshot.list.items.is_empty() || matches!(self.snapshot.read, Some(Ok(())));
        if !kept_places || rewritten || self.open != was_open {
            self.moved = Some((cx.background_executor().now(), false));
        }
        self.mark_keyed(cx);
        cx.notify();
    }

    /// The question after `left` that stays, else the one before it. Never a row: a key on its way does nothing on a new card, but it
    /// would press a row.
    fn following(&self, left: &str, listed: &HashSet<&str>) -> Option<String> {
        let at = self.snapshot.position(left)?;
        let stays = |item: &&Item| item.has_card() && listed.contains(item.key.as_str());
        let (before, after) = self.snapshot.list.items.split_at(at);
        after.iter().skip(1).find(stays).or_else(|| before.iter().rev().find(stays)).map(|item| item.key.clone())
    }

    fn new_card(&mut self, item: &Item, cx: &mut Context<Self>) -> Option<Entity<QuestionCard>> {
        let on_event = |this: &mut Self, card: Entity<QuestionCard>, call: Option<Call>, cx: &mut Context<Self>| match call {
            Some(call) => this.send(card, call, cx),
            None => cx.notify(),
        };
        match &item.kind {
            Kind::Ask(ask) => Some(ask_card::card_of(ask, Place::List, cx, on_event)),
            Kind::Question { request, tool } => Some(ask_card::tool_card_of(&item.key, request, tool, &item.target, cx, on_event)),
            Kind::Permission { .. } | Kind::Elsewhere { .. } | Kind::Guest { .. } | Kind::Message(_) | Kind::HeldFile { .. } => None,
        }
    }

    fn send(&mut self, card: Entity<QuestionCard>, call: Call, cx: &mut Context<Self>) {
        let (key, view) = (call.ask.clone(), cx.weak_entity());
        let replied = {
            let key = key.clone();
            move |ok: bool, cx: &mut App| {
                let _ = view.update(cx, |this, cx| this.replied(&key, ok, cx));
            }
        };
        if ask_card::send(card, call, cx, replied) {
            self.flying.insert(key);
        }
    }

    /// What a row's button sends. A refusal shows under the row. The list takes the keyboard back, since the button goes with its
    /// row. After a key press nothing has the keys: a second Enter must not answer something else.
    fn press(&mut self, key: &str, method: &'static str, params: Value, by_key: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The button keeps the keyboard, or the mouse that went down on it, when the words beside it change. So the press can be meant
        // for the words before.
        if self.moved.is_some_and(|(at, own)| !own && Self::is_fresh(at, cx)) {
            return;
        }
        window.focus(&self.focus, cx);
        if by_key {
            self.go(None, cx);
        }
        if self.answered.contains(key) {
            return;
        }
        let (view, pressed) = (cx.weak_entity(), key.to_owned());
        let sent = ask_card::send_call(Call { ask: key.to_owned(), method, params }, cx, move |reply, cx| {
            let _ = view.update(cx, |this, cx| {
                let ok = reply.is_ok();
                if let Err(why) = reply {
                    if this.snapshot.item(&pressed).is_some() {
                        let why = if method.starts_with("share.") && why.contains("digest") { STALE.to_owned() } else { why };
                        this.refused.insert(pressed.clone(), why);
                        this.moved = Some((cx.background_executor().now(), false));
                    } else if method == "share.approve" {
                        cx.emit(NeedsYouEvent::Failed { title: NOT_SENT, why });
                    }
                }
                this.replied(&pressed, ok, cx);
                cx.notify();
            });
        });
        if sent {
            self.refused.remove(key);
            self.flying.insert(key.to_owned());
        }
        cx.notify();
    }

    fn replied(&mut self, key: &str, ok: bool, cx: &mut Context<Self>) {
        self.flying.remove(key);
        if let Some((_, following)) = self.awaiting.take_if(|(left, _)| left == key) {
            if ok && self.at.is_none() {
                let following = self.open.clone().or(following).filter(|key| self.snapshot.has_card(key));
                self.go(following.clone(), cx);
                let now = cx.background_executor().now();
                (self.moved, self.handed_on) = (Some((now, false)), Some(now));
                self.scroll_to(following);
            }
        } else if ok && self.snapshot.item(key).is_some() {
            self.answered.insert(key.to_owned());
        }
    }

    /// The question whose card takes the keys.
    #[cfg(test)]
    pub fn armed(&self) -> Option<&str> {
        self.at.as_deref().filter(|at| self.snapshot.has_card(at))
    }

    /// Gives an item the keys. A question opens, and a row leaves the open card as it is.
    fn go(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if let Some(card) = key.as_ref().filter(|key| self.snapshot.has_card(key)) {
            self.open = Some(card.clone());
        }
        self.at = key;
        self.awaiting = None;
        self.cut_off = false;
        self.mark_keyed(cx);
        cx.notify();
    }

    fn is_fresh(at: Instant, cx: &App) -> bool {
        cx.background_executor().now().saturating_duration_since(at) < SETTLE
    }

    /// Whether a mouse press was aimed at what stood here before the list changed: a click on a row that left would allow the next one.
    fn hits_what_moved(&self, press: &MouseDownEvent, cx: &App) -> bool {
        self.moved.is_some_and(|(at, own)| Self::is_fresh(at, cx) && (!own || press.click_count > 1))
    }

    fn mark_keyed(&mut self, cx: &mut Context<Self>) {
        for (key, card) in &self.cards {
            let keyed = self.at.as_ref() == Some(key);
            card.update(cx, |card, cx| card.set_armed(keyed, cx));
        }
    }

    fn scroll_to(&self, key: Option<String>) {
        let Some(at) = key.and_then(|key| self.snapshot.position(&key)) else { return };
        // A heading stands over each group.
        let second = !self.snapshot.list.items[at].blocking && self.snapshot.list.blocking() > 0;
        self.scroll.scroll_to_item(at + 1 + usize::from(second));
    }

    /// Opens the card of `ask`, now or once it is listed. False when the list was read and has no such ask.
    pub fn show_ask(&mut self, ask: &str, person: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The app keeps this machine's ids bare.
        let ask = ask.strip_prefix("local/").unwrap_or(ask);
        let person = person && self.typing_in(window, cx).is_none();
        self.wanted = None;
        if self.snapshot.has_card(ask) {
            if person || self.focus.contains_focused(window, cx) {
                window.focus(&self.focus, cx);
            }
            self.unfold(ask.to_owned(), person, cx);
            return true;
        }
        self.go(None, cx);
        let read = matches!(self.snapshot.read, Some(Ok(())));
        self.wanted = (!read).then(|| (ask.to_owned(), person));
        !read
    }

    fn unfold(&mut self, key: String, person: bool, cx: &mut Context<Self>) {
        self.open = Some(key.clone());
        self.go(Some(key.clone()).filter(|_| person), cx);
        self.cut_off = !person;
        self.scroll_to(Some(key));
    }

    fn step(&mut self, key: NavKey, cx: &mut Context<Self>) {
        let at = self.at.as_ref().and_then(|at| self.snapshot.position(at));
        if let Nav::Move(to) = list_nav::step(at, key, &list_nav::flat(self.snapshot.list.items.len()), list_nav::PAGE, Edge::Clamp) {
            self.wanted = None;
            self.go(self.snapshot.list.items.get(to).map(|item| item.key.clone()), cx);
        }
        self.scroll_to(self.at.clone());
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" {
            self.cut_off = false;
            return self.leave_field(window, cx);
        }
        // A text field or a button has the keyboard.
        if !self.focus.is_focused(window) {
            return;
        }
        // The Enter that answered can be held or pressed twice, and a question with text to edit has an answer before the person reads it.
        if keystroke.key == "enter" && (event.is_held || self.handed_on.is_some_and(|at| Self::is_fresh(at, cx))) {
            cx.stop_propagation();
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
                self.step(key, cx);
                cx.stop_propagation();
                return;
            }
        }
        let Some(item) = self.at.as_ref().and_then(|at| self.snapshot.item(at)) else { return };
        if let Some(card) = self.cards.get(&item.key).cloned() {
            if card.update(cx, |card, cx| card.key(keystroke, window, cx)) {
                cx.stop_propagation();
            }
        } else if keystroke.key == "enter" && !keystroke.modifiers.modified() {
            if let Ok(way) = way_to(item) {
                cx.emit(way);
            }
            cx.stop_propagation();
        }
    }

    /// The question with a field that has the keyboard.
    fn typing_in(&self, window: &Window, cx: &App) -> Option<String> {
        self.cards.iter().find(|(_, card)| card.read(cx).field_focused(window, cx)).map(|(key, _)| key.clone())
    }

    /// Esc in a card's field gives the keyboard back to the list. It sends nothing.
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(held) = self.typing_in(window, cx) {
            self.go(Some(held), cx);
            window.focus(&self.focus, cx);
            cx.stop_propagation();
        }
    }

    /// A click on another item. A field in the card that folds would keep the keyboard out of sight.
    fn pick(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.wanted = None;
        if self.typing_in(window, cx).is_some_and(|held| held != key) {
            window.focus(&self.focus, cx);
        }
        self.moved = Some((cx.background_executor().now(), true));
        self.go(Some(key), cx);
    }

    fn open_button(&self, item: &Item, cx: &mut Context<Self>) -> Button {
        let button = Button::new(format!("needs-you-open-{}", item.key), "Open", ButtonKind::Secondary).compact().tab_stop();
        match way_to(item) {
            Ok(way) => button.on_click(cx.listener(move |_, _, _, cx| cx.emit(way.clone()))),
            Err(why) => button.disabled(true).tip(why),
        }
    }

    /// The open question: who asks over its card.
    fn open_item(&self, item: &Item, card: Entity<QuestionCard>, spans: bool, cx: &mut Context<Self>) -> AnyElement {
        let name = match item.session {
            Session::Stopped => format!("{}, stopped", item.name),
            Session::Gone => format!("{}, gone", item.name),
            _ => item.name.clone(),
        };
        let detail = |text: String| div().flex_none().child(text);
        let header = div()
            .flex()
            .items_center()
            .gap(z(LINE_GAP))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("muted"))
            .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(name))
            .children(item.agent.clone().map(detail))
            .children(machine_of(item, spans).map(detail))
            .children(age_of(item).map(detail))
            .child(div().flex_1())
            .child(self.open_button(item, cx));
        let key = item.key.clone();
        div()
            .flex()
            .flex_col()
            .gap(z(ROW_GAP))
            .when(item.unreachable, |d| d.opacity(tokens::fade::INACTIVE))
            .debug_selector({
                let key = key.clone();
                move || format!("needs-you-card-{key}")
            })
            .capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
                this.wanted = None;
                this.go(Some(key.clone()), cx);
            }))
            .child(header)
            .child(card)
            .into_any_element()
    }

    fn row(&self, item: &Item, spans: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = item.key.clone();
        let who = match &item.kind {
            Kind::Guest { check, .. } => vec!["Sharing".to_owned(), if check.is_empty() { String::new() } else { format!("Words: {check}") }],
            Kind::HeldFile { why, .. } => vec!["Sharing".to_owned(), item.name.clone(), why.clone()],
            Kind::Message(_) => vec!["Sharing".to_owned(), item.name.clone(), item.agent.clone().unwrap_or_default()],
            _ => vec![item.name.clone(), item.agent.clone().unwrap_or_default()],
        };
        let about = who.into_iter().chain(machine_of(item, spans)).chain(age_of(item)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
        // What the person allows here shows whole.
        let whole = matches!(item.kind, Kind::Permission { .. } | Kind::Guest { .. } | Kind::Message(_) | Kind::HeldFile { .. });
        let words = div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(item.words());
        let words = if whole { words.whitespace_normal() } else { words.truncate() };
        let message = match &item.kind {
            Kind::Message(card) => Some(message_body(&key, card)),
            _ => None,
        };
        let stacked = message.is_some();
        let text = div().min_w_0().map(|d| if stacked { d.w_full() } else { d.flex_1() }).child(words).child(div().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(about));
        let row = div()
            .id(SharedString::from(format!("needs-you-row-{key}")))
            .debug_selector({
                let key = key.clone();
                move || format!("needs-you-row-{key}")
            })
            .flex()
            .items_center()
            .gap(z(LINE_GAP))
            .w_full()
            .min_h(z(ROW_HEIGHT))
            .px(z(10.0))
            .py(z(ROW_GAP))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .overflow_hidden()
            .bg(c("surface"))
            .cursor_pointer()
            .hover(|row| row.bg(c("hover")))
            .when(item.unreachable, |d| d.opacity(tokens::fade::INACTIVE));
        let row = if self.at.as_ref() == Some(&key) { ui::keyboard_focus(row) } else { row };
        let way = way_to(item).ok();
        let row = row.on_click(cx.listener({
            let (key, has_card) = (key.clone(), item.has_card());
            move |this, _, window, cx| match &way {
                _ if has_card => this.pick(key.clone(), window, cx),
                Some(way) => cx.emit(way.clone()),
                None => {}
            }
        }));
        // The answers of a message stand under its text, so the whole of it is over them however long it is.
        let row = if stacked { row.flex_col() } else { row }.child(text).children(message);
        let actions = self.actions(item, cx);
        let row = row.child(if stacked { div().w_full().flex().justify_end().child(actions).into_any_element() } else { actions });
        let refused = self.refused.get(&key).map(|why| {
            div()
                .debug_selector({
                    let key = key.clone();
                    move || format!("needs-you-refused-{key}")
                })
                .px(z(10.0))
                .text_size(z(tokens::text::DETAIL))
                .text_color(ui::danger())
                .whitespace_normal()
                .child(why.clone())
        });
        div().flex().flex_col().gap(z(ROW_GAP)).child(row).children(refused).into_any_element()
    }

    fn actions(&self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let pair = |no: &'static str, yes: &'static str, answer: &dyn Fn(bool) -> (&'static str, Value)| {
            let button = |label: &'static str, allow: bool| {
                let (method, params) = answer(allow);
                let key = item.key.clone();
                let busy = ask_card::sending(&key, cx) || self.answered.contains(&key);
                Button::new(format!("needs-you-{}-{key}", if allow { "allow" } else { "decline" }), label, ButtonKind::Secondary)
                    .compact()
                    .tab_stop()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| this.press(&key, method, params.clone(), matches!(event, ClickEvent::Keyboard(_)), window, cx)))
            };
            vec![button(no, false), button(yes, true)]
        };
        let buttons = match &item.kind {
            Kind::Ask(_) | Kind::Question { .. } => return ui::icon(ui::Icon::ChevronRight, ui::sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
            Kind::Permission { request, .. } => pair("Decline", "Allow", &|allow| ("conversation.answer", ask_card::to_agent(&item.target, json!({ "request": request, "allow": allow })))),
            Kind::Guest { share, guest, .. } => pair("Deny", "Allow", &|allow| (if allow { "share.allow" } else { "share.deny" }, json!({ "share": share, "guest": guest }))),
            Kind::Message(card) => pair("Reject", "Approve", &|approve| {
                let mut params = json!({ "share": card.share, "proposal": card.id });
                if let Some(digest) = &card.digest {
                    params["digest"] = json!(digest);
                }
                (if approve { "share.approve" } else { "share.reject" }, params)
            }),
            Kind::Elsewhere { .. } | Kind::HeldFile { .. } => vec![self.open_button(item, cx)],
        };
        // A click on a button is its own: the row under it opens the session.
        let own = SharedString::from(format!("needs-you-actions-{}", item.key));
        div().id(own).flex().flex_none().gap(z(ROW_GAP)).on_click(|_, _, cx| cx.stop_propagation()).children(buttons).into_any_element()
    }
}

/// A guest's whole message as plain text, never Markdown, with what the conversation's own card warns about.
fn message_body(key: &str, card: &Card) -> AnyElement {
    let selector = format!("needs-you-message-{key}");
    let declined = card.declined.as_ref().map(|why| format!("Waits for you: {why}"));
    let notes = card.notes.iter().cloned().chain(declined).chain(card.shell.clone());
    div()
        .debug_selector(move || selector)
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(z(ROW_GAP))
        .child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).whitespace_normal().child(marked_text(&card.text)))
        .children(notes.map(|note| div().text_size(z(tokens::text::DETAIL)).text_color(c("warning")).whitespace_normal().child(note)))
        .into_any_element()
}

/// Where an item opens, or why nothing can be opened.
fn way_to(item: &Item) -> Result<NeedsYouEvent, String> {
    if let Kind::HeldFile { share, .. } = &item.kind {
        return Ok(NeedsYouEvent::ShowShare(json!({ "share": share, "part": "people" })));
    }
    match item.session {
        Session::Open => Ok(NeedsYouEvent::Open(item.target.clone())),
        Session::None => Err("This question is not from a session".to_owned()),
        Session::Stopped => Err("The session is stopped".to_owned()),
        Session::Gone => Err("The session no longer exists".to_owned()),
        Session::Unlisted => Err(format!("{} has not listed its sessions", crate::new_session::machine_label(&item.machine))),
    }
}

fn machine_of(item: &Item, spans: bool) -> Option<String> {
    spans.then(|| crate::new_session::machine_label(&item.machine).to_string())
}

fn age_of(item: &Item) -> Option<String> {
    item.at.map(ui::time::ago_ms)
}

/// "2 waiting, 1 not blocking", beside the title.
fn summary(list: &List) -> String {
    let (waiting, later) = (list.blocking(), list.count() - list.blocking());
    let part = |count: usize, words: &str| (count > 0).then(|| format!("{count} {words}"));
    [part(waiting, "waiting"), part(later, "not blocking")].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

impl Render for NeedsYouView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let spans = self.snapshot.list.spans_machines();
        let load = match &self.snapshot.read {
            None => Load::Loading,
            Some(Ok(())) => Load::Ready(()),
            Some(Err(e)) => Load::Failed(e.clone().into()),
        };
        let body = if self.snapshot.list.items.is_empty() {
            let note = match load {
                Load::Ready(()) => ui::empty_state("Nothing needs you", Some("Questions from your agents show up here.".into())).debug_selector(|| "needs-you-empty".into()).into_any_element(),
                load => div().size_full().children(ui::load_note("needs-you-load", &load, |_| false, "", ui::load::Place::Pane)).into_any_element(),
            };
            div().h(z(EMPTY_HEIGHT)).child(note).into_any_element()
        } else {
            let heading = |words: &'static str| ui::section_label(words).flex_none().pt(z(LINE_GAP)).font_weight(FontWeight::SEMIBOLD).into_any_element();
            let mut rows: Vec<AnyElement> = Vec::new();
            for (at, item) in self.snapshot.list.items.iter().enumerate() {
                if at == 0 || self.snapshot.list.items[at - 1].blocking != item.blocking {
                    rows.push(heading(if item.blocking { "Waiting for you" } else { "Not blocking" }));
                }
                let open = self.cards.get(&item.key).filter(|_| self.open.as_ref() == Some(&item.key));
                rows.push(match open {
                    Some(card) => self.open_item(item, card.clone(), spans, cx),
                    None => self.row(item, spans, cx),
                });
            }
            // After the items, so a place in the list stays its item's.
            if matches!(load, Load::Failed(_)) {
                rows.extend(ui::load_note("needs-you-load", &load, |_| false, "", ui::load::Place::List));
            }
            div()
                .id("needs-you-list")
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .capture_any_mouse_down(cx.listener(|this, press, _, cx| {
                    if this.hits_what_moved(press, cx) {
                        cx.stop_propagation();
                    }
                }))
                .flex()
                .flex_col()
                .gap(z(ROW_GAP))
                .px(z(EDGE))
                .pb(z(EDGE))
                .children(rows.into_iter().map(|row| div().flex_none().w_full().child(row)))
                .into_any_element()
        };
        let title = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(LINE_GAP))
            .h(z(ui::shell::BAR))
            .px(z(EDGE))
            .border_b_1()
            .border_color(c("border"))
            .child(div().text_size(z(tokens::text::TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child("Needs you"))
            .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(summary(&self.snapshot.list)));
        let lines = self.snapshot.unreachable.iter().map(|(machine, why)| ui::connection_strip::line(&crate::new_session::machine_label(machine), why)).collect();
        div()
            .debug_selector(|| "needs-you".into())
            .key_context("NeedsYou")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &gpui_base::input::Escape, window, cx| this.leave_field(window, cx)))
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(title)
            .child(body)
            .children(ui::connection_strip::strip("needs-you-connection", lines))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Item, Kind, List, NeedsYouEvent, NeedsYouView, Session, Snapshot, Sources, summary};
    use crate::ask_card;
    use crate::open_requests::OpenRequests;
    use crate::sharing::Shares;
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
        built(asks, &sessions(), &OpenRequests::default(), &Shares::default(), &[], |_| true)
    }

    fn built(asks: Vec<Value>, sessions: &BTreeMap<String, Value>, requests: &OpenRequests, shares: &Shares, unreachable: &[(String, String)], current: impl Fn(&str) -> bool) -> Snapshot {
        Snapshot { read: Some(Ok(())), list: List::build(Sources { asks, sessions, requests, shares, unreachable, shell_waiting: &|_, _| 0 }, current), unreachable: unreachable.to_vec() }
    }

    /// One question, a command that needs a yes, a terminal's prompt, a guest and a question that does not block, in that order.
    fn every_kind() -> Snapshot {
        let agent = |name: &str, view: &str, status: &str| json!({ "name": name, "view": view, "state": "running", "status": status });
        let agents = json!([agent("claude", "conversation", "blocked"), agent("codex", "terminal", "blocked"), agent("pi", "terminal", "idle")]);
        let sessions = BTreeMap::from([("s-1".to_owned(), json!({ "id": "s-1", "name": "api", "state": "active", "agents": agents }))]);
        let mut requests = OpenRequests::default();
        let tool = |name: &str, request: &str, input: Value| json!({ "id": request, "started_at": 1, "tool": { "name": name, "status": "asking", "request": request, "input": input } });
        let question = json!({ "questions": [{ "question": "Which version?", "options": [{ "label": "Latest" }, { "label": "2.4" }] }] });
        let items = json!({ "items": [tool("AskUserQuestion", "r1", question), tool("Bash", "r2", json!({ "command": "git push" }))] });
        requests.apply(&("s-1".into(), "claude".into()), "conversation.changed", &items);
        let mut shares = Shares::default();
        shares.apply(&json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "live",
            "guests": [{ "id": 2, "name": "Sam", "state": "requesting", "role": "viewer", "words": ["amber", "tiger"] }] }));
        let mut later = ask("later", Some("s-1"), "pi");
        later["nonblocking"] = true.into();
        built(vec![later], &sessions, &requests, &shares, &[], |_| true)
    }

    fn without(from: &Snapshot, key: &str) -> Snapshot {
        let mut next = from.clone();
        next.list.items.retain(|item| item.key != key);
        next
    }

    fn opened(view: &Entity<NeedsYouView>, cx: &mut VisualTestContext) -> std::rc::Rc<std::cell::RefCell<Vec<Value>>> {
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(view, move |_, event: &NeedsYouEvent, _| {
                seen.borrow_mut().push(match event {
                    NeedsYouEvent::Open(args) | NeedsYouEvent::ShowShare(args) => args.clone(),
                    NeedsYouEvent::Failed { title, why } => json!([title, why]),
                });
            })
            .detach();
        });
        opened
    }

    fn three() -> Snapshot {
        snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("a2", Some("s-1"), "pi"), ask("a3", Some("s-1"), "codex")])
    }

    /// Draws, and lets the time pass in which a press can still be meant for the list before.
    fn redraw(cx: &mut VisualTestContext) {
        redraw_at_once(cx);
        cx.executor().advance_clock(super::SETTLE);
    }

    fn redraw_at_once(cx: &mut VisualTestContext) {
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
        assert!(!one.list.spans_machines());
        let two = snapshot(vec![ask("a1", Some("s-1"), "claude"), ask("box/a9", Some("box/s-9"), "pi")]);
        assert!(two.list.spans_machines());
        assert_eq!(two.list.items.iter().map(|a| (a.key.as_str(), a.machine.as_str())).collect::<Vec<_>>(), [("a1", "local"), ("box/a9", "box")]);
        let (view, cx) = show(cx, two);
        let (first, second) = (cx.debug_bounds("needs-you-card-a1").unwrap(), cx.debug_bounds("needs-you-row-box/a9").unwrap());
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
        click(cx, "needs-you-row-a3");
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
        apply(&view, cx, snapshot(["a1", "a2", "a3", "a4"].map(|id| ask(id, Some("s-1"), "claude")).to_vec()));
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
        let built = built(asks, &sessions(), &OpenRequests::default(), &Shares::default(), &[], |machine| machine == "local");
        let read = |a: &Item| (a.name.clone(), a.agent.clone(), a.session);
        assert_eq!(
            built.list.items.iter().map(read).collect::<Vec<_>>(),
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
        assert_eq!(built.list.items.iter().map(|a| a.target.clone()).collect::<Vec<_>>(), [json!({"session": "s-1", "agent": "claude"}), json!({"session": "s-1"})]);
    }

    #[gpui::test]
    fn open_goes_to_a_live_session_only_and_a_stopped_ones_ask_is_still_answerable(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, snapshot(vec![ask("a1", Some("s-2"), "claude"), ask("a2", Some("s-1"), "pi")]));
        let opened = opened(&view, cx);
        click(cx, "needs-you-open-a1");
        assert!(opened.borrow().is_empty());
        click(cx, "needs-you-row-a2");
        click(cx, "needs-you-open-a2");
        assert_eq!(opened.borrow().as_slice(), [json!({"session": "s-1"})]);
        click(cx, "needs-you-row-a1");
        click(cx, "question-option-a1-0-0");
        click(cx, "question-answer-a1");
        assert_eq!(sent(cx), [answered("a1", "Join table")]);
    }

    #[test]
    fn a_stopped_session_waits_on_nothing() {
        let mut sessions = sessions();
        sessions.get_mut("s-2").unwrap()["agents"][0]["status"] = "blocked".into();
        assert!(built(Vec::new(), &sessions, &OpenRequests::default(), &Shares::default(), &[], |_| true).list.items.is_empty());
    }

    #[gpui::test]
    fn machines_that_do_not_answer_show_in_the_strip_and_an_empty_list_says_so(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, snapshot(Vec::new()));
        assert!(cx.debug_bounds("needs-you-empty").is_some() && cx.debug_bounds("needs-you-connection").is_none());
        let silent = vec![("box".to_owned(), "box did not answer in time".to_owned())];
        let built = built(vec![ask("box/a1", Some("box/s-1"), "pi")], &sessions(), &OpenRequests::default(), &Shares::default(), &silent, |_| false);
        assert!(built.list.items[0].unreachable);
        apply(&view, cx, built);
        assert!(cx.debug_bounds("needs-you-connection").is_some() && cx.debug_bounds("question-card-box/a1").is_some());
        apply(&view, cx, Snapshot { read: Some(Err("no daemon".into())), ..Snapshot::default() });
        assert!(cx.debug_bounds("needs-you-empty").is_none(), "a failed read is not an empty list");
    }

    #[gpui::test]
    fn an_ask_named_before_it_is_listed_is_armed_when_it_shows(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, Snapshot::default());
        let named = |cx: &mut VisualTestContext, ask: &str| view.update_in(cx, |view, window, cx| view.show_ask(ask, true, window, cx));
        assert!(named(cx, "local/a2"));
        apply(&view, cx, three());
        assert_eq!(armed(&view, cx).as_deref(), Some("a2"));
        assert!(!named(cx, "nope"));
    }

    #[gpui::test]
    fn one_question_is_open_and_the_rest_are_rows_in_two_groups(cx: &mut gpui::TestAppContext) {
        let all = every_kind();
        assert_eq!(summary(&all.list), "4 waiting, 1 not blocking");
        assert!(matches!(&all.list.items[3].kind, Kind::Guest { check, .. } if check == "amber-tiger"));
        let (view, cx) = show(cx, all);
        assert_eq!(armed(&view, cx).as_deref(), Some("request/s-1/claude/r1"));
        for row in ["needs-you-row-request/s-1/claude/r2", "needs-you-row-agent/s-1/codex", "needs-you-row-guest/local/sh-1/2", "needs-you-row-later"] {
            assert!(cx.debug_bounds(row).is_some(), "{row}");
        }
        click(cx, "needs-you-row-later");
        assert!(cx.debug_bounds("needs-you-card-later").is_some() && cx.debug_bounds("needs-you-row-request/s-1/claude/r1").is_some());
    }

    #[gpui::test]
    fn an_agents_own_question_is_answered_in_its_conversation(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, every_kind());
        press(cx, "2 enter");
        assert_eq!(sent(cx), [("conversation.answer", json!({ "session": "s-1", "agent": "claude", "request": "r1", "answers": { "Which version?": ["2.4"] } }))]);
        apply(&view, cx, without(&every_kind(), "request/s-1/claude/r1"));
        assert_eq!(armed(&view, cx).as_deref(), Some("later"), "the next question, never a row");
    }

    #[gpui::test]
    fn a_row_answers_only_with_its_own_buttons(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, every_kind());
        let opened = opened(&view, cx);
        press(cx, "down");
        assert_eq!(armed(&view, cx), None);
        press(cx, "1 y a space");
        assert!(sent(cx).is_empty() && opened.borrow().is_empty());
        assert!(cx.debug_bounds("needs-you-card-request/s-1/claude/r1").is_some(), "the open question stays as it is");
        assert!(picks(&view, cx, "request/s-1/claude/r1").is_empty());
        press(cx, "enter");
        assert_eq!(opened.borrow().as_slice(), [json!({ "session": "s-1", "agent": "claude" })]);

        click(cx, "needs-you-allow-request/s-1/claude/r2");
        click(cx, "needs-you-decline-guest/local/sh-1/2");
        let answer = json!({ "session": "s-1", "agent": "claude", "request": "r2", "allow": true });
        assert_eq!(sent(cx), [("conversation.answer", answer), ("share.deny", json!({ "share": "local/sh-1", "guest": 2 }))]);
        assert_eq!(opened.borrow().len(), 1, "a button opens nothing");
    }

    #[gpui::test]
    fn a_refused_row_says_why_and_can_be_pressed_again(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = show(cx, every_kind());
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        let allow = "needs-you-allow-request/s-1/claude/r2";
        click(cx, allow);
        click(cx, allow);
        assert_eq!(sent(cx).len(), 1, "one call at a time");
        cx.update(|_, cx| ask_card::reply_for_test("request/s-1/claude/r2", Err("the daemon is away".into()), cx));
        redraw(cx);
        assert!(cx.debug_bounds("needs-you-refused-request/s-1/claude/r2").is_some());
        click(cx, allow);
        assert_eq!(sent(cx).len(), 1);
        assert!(cx.debug_bounds("needs-you-refused-request/s-1/claude/r2").is_none());
    }

    #[gpui::test]
    fn the_keyboard_stays_in_the_list_when_the_pressed_row_goes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, every_kind());
        click(cx, "needs-you-allow-request/s-1/claude/r2");
        apply(&view, cx, without(&every_kind(), "request/s-1/claude/r2"));
        assert!(cx.update(|window, cx| view.focus_handle(cx).contains_focused(window, cx)));
        assert_eq!(armed(&view, cx).as_deref(), Some("request/s-1/claude/r1"), "the open question keeps its keys");
        press(cx, "1");
        assert_eq!(view.read_with(cx, |view, cx| view.cards["request/s-1/claude/r1"].read(cx).answers(cx).merged().len()), 1);
    }

    #[gpui::test]
    fn a_list_a_command_opened_takes_no_key_until_the_person_picks(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, three());
        view.update(cx, |view, cx| view.shown(false, cx));
        redraw(cx);
        press(cx, "j 1 enter");
        assert_eq!((armed(&view, cx), sent(cx)), (None, vec![]));
        press(cx, "down 1");
        assert_eq!(picks(&view, cx, "a1"), ["Join table"]);
        view.update(cx, |view, cx| view.shown(true, cx));
        assert_eq!((armed(&view, cx).as_deref(), picks(&view, cx, "a1")), (Some("a1"), vec!["Join table".to_owned()]), "and a pick is still there the next time");
    }

    #[gpui::test]
    fn a_click_on_a_row_that_left_does_not_allow_the_one_that_took_its_place(cx: &mut gpui::TestAppContext) {
        let mut all = every_kind();
        all.list.items.retain(|item| item.key.ends_with("/r2"));
        let mut second = all.list.items[0].clone();
        second.key = "request/s-1/claude/r3".into();
        second.kind = Kind::Permission { request: "r3".into(), words: "Wants to run: rm -rf build".into() };
        all.list.items.push(second);
        let (view, cx) = show(cx, all.clone());
        let at = cx.debug_bounds("needs-you-allow-request/s-1/claude/r2").expect("Allow").center();
        view.update_in(cx, |view, window, cx| view.apply(without(&all, "request/s-1/claude/r2"), window, cx));
        redraw_at_once(cx);
        assert!(cx.debug_bounds("needs-you-allow-request/s-1/claude/r3").unwrap().contains(&at), "the next Allow is under the pointer");
        cx.simulate_click(at, gpui::Modifiers::none());
        redraw(cx);
        assert!(sent(cx).is_empty());
        cx.simulate_click(at, gpui::Modifiers::none());
        redraw(cx);
        assert_eq!(sent(cx).len(), 1, "a click after the person could see it counts");
    }

    fn message(id: &str, text: &str, digest: &str) -> Value {
        json!({ "id": id, "guest": 2, "author_name": "Sam Ortiz", "text": text, "sent": format!("<guest>{text}</guest>"), "digest": digest, "at": 5, "state": "waiting" })
    }

    fn shared(proposals: Value, held: Value) -> Snapshot {
        let mut shares = Shares::default();
        shares.apply(&json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "live", "proposals": proposals, "diff_held": held,
            "guests": [{ "id": 2, "name": "Sam Ortiz", "state": "allowed", "role": "participant" }] }));
        built(Vec::new(), &sessions(), &OpenRequests::default(), &shares, &[], |_| true)
    }

    #[gpui::test]
    fn a_guests_message_is_answered_with_the_digest_of_the_text_on_its_row(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, shared(json!([message("p1", "Cover tabs too", "d1"), message("p2", "Drop the flag", "d2")]), json!([])));
        let opened = opened(&view, cx);
        assert!(cx.debug_bounds("needs-you-message-message/local/sh-1#p1").is_some(), "the row shows the text");
        click(cx, "needs-you-allow-message/local/sh-1#p1");
        click(cx, "needs-you-decline-message/local/sh-1#p2");
        let answer = |proposal: &str, digest: &str| json!({ "share": "local/sh-1", "proposal": proposal, "digest": digest });
        assert_eq!(sent(cx), [("share.approve", answer("p1", "d1")), ("share.reject", answer("p2", "d2"))]);
        assert!(opened.borrow().is_empty());
    }

    #[gpui::test]
    fn no_key_approves_a_guests_message(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, shared(json!([message("p1", "Cover tabs too", "d1")]), json!([])));
        let opened = opened(&view, cx);
        press(cx, "down 1 y a space");
        assert!(sent(cx).is_empty() && opened.borrow().is_empty());
        press(cx, "enter");
        assert_eq!(opened.borrow().as_slice(), [json!({ "session": "s-1", "agent": "claude" })], "Enter opens the conversation");
        assert!(sent(cx).is_empty());
    }

    #[gpui::test]
    fn a_press_meant_for_the_text_before_does_not_approve_the_text_that_replaced_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, shared(json!([message("p1", "Cover tabs too", "d1")]), json!([])));
        let key = "message/local/sh-1#p1";
        let next = shared(json!([message("p1", "Delete the tests", "d2")]), json!([]));
        view.update_in(cx, |view, window, cx| view.apply(next, window, cx));
        redraw_at_once(cx);
        let approve = json!({ "share": "local/sh-1", "proposal": "p1", "digest": "d2" });
        let at = cx.debug_bounds("needs-you-allow-message/local/sh-1#p1").expect("Approve").center();
        cx.simulate_click(at, gpui::Modifiers::none());
        view.update_in(cx, |view, window, cx| view.press(key, "share.approve", approve.clone(), true, window, cx));
        assert!(sent(cx).is_empty(), "neither a click nor Enter on the button");
        redraw(cx);
        click(cx, "needs-you-allow-message/local/sh-1#p1");
        assert_eq!(sent(cx), [("share.approve", approve)]);
    }

    #[gpui::test]
    fn a_stale_approve_says_that_the_message_changed(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, shared(json!([message("p1", "Cover tabs too", "d1")]), json!([])));
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        click(cx, "needs-you-allow-message/local/sh-1#p1");
        cx.update(|_, cx| ask_card::reply_for_test("message/local/sh-1#p1", Err("the text of proposal p1 is not the text that digest names".into()), cx));
        redraw(cx);
        let refused = view.read_with(cx, |view, _| view.refused.get("message/local/sh-1#p1").cloned());
        assert_eq!(refused.as_deref(), Some("This message changed. Read it again."));
    }

    #[gpui::test]
    fn a_held_diff_file_opens_the_people_of_its_share(cx: &mut gpui::TestAppContext) {
        let held = json!([{ "path": ".env", "why": "its name is that of a key file", "version": "v1" }, { "path": "deploy.p12", "why": "its name is that of a key file", "version": "" }]);
        let (view, cx) = show(cx, shared(json!([]), held));
        let opened = opened(&view, cx);
        assert_eq!(view.read_with(cx, |view, _| view.snapshot.list.count()), 1, "a file with no lines cannot get a yes");
        click(cx, "needs-you-open-held/local/sh-1/.env");
        assert_eq!(opened.borrow().as_slice(), [json!({ "share": "local/sh-1", "part": "people" })]);
        assert!(sent(cx).is_empty(), "the yes is given there, with its warning");
    }

    #[gpui::test]
    fn a_failed_approve_is_said_whichever_of_reply_and_event_comes_first(cx: &mut gpui::TestAppContext) {
        let waiting = || shared(json!([message("p1", "Cover tabs too", "d1")]), json!([]));
        let mut decided = message("p1", "Cover tabs too", "d1");
        decided["state"] = "approved".into();
        decided["not_sent"] = "claude is not running".into();
        let left = shared(json!([decided]), json!([]));
        let (view, cx) = show(cx, waiting());
        let said = opened(&view, cx);
        let fail = |cx: &mut VisualTestContext| cx.update(|_, cx| ask_card::reply_for_test("message/local/sh-1#p1", Err("sending it failed".into()), cx));
        let toast = json!(["Couldn't send the message to the agent", "sending it failed"]);

        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        click(cx, "needs-you-allow-message/local/sh-1#p1");
        apply(&view, cx, left.clone());
        fail(cx);
        redraw(cx);
        assert_eq!(said.borrow().as_slice(), [toast.clone()], "event first");

        apply(&view, cx, waiting());
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        click(cx, "needs-you-allow-message/local/sh-1#p1");
        fail(cx);
        apply(&view, cx, left.clone());
        assert_eq!(said.borrow().as_slice(), [toast.clone(), toast.clone()], "reply first");

        apply(&view, cx, waiting());
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        click(cx, "needs-you-allow-message/local/sh-1#p1");
        fail(cx);
        redraw(cx);
        apply(&view, cx, left);
        assert_eq!(said.borrow().len(), 2, "the row said it before it left");
    }

    /// GPUI ends a click on the button that is there when the mouse comes up, with that button's new digest.
    #[gpui::test]
    fn a_click_held_while_the_text_changes_approves_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, shared(json!([message("p1", "Cover tabs too", "d1")]), json!([])));
        let at = cx.debug_bounds("needs-you-allow-message/local/sh-1#p1").expect("Approve").center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        view.update_in(cx, |view, window, cx| view.apply(shared(json!([message("p1", "Delete the tests", "d2")]), json!([])), window, cx));
        redraw_at_once(cx);
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        redraw(cx);
        assert_eq!(sent(cx), []);
    }

    #[gpui::test]
    fn a_message_row_marks_blank_lines_and_draws_its_warnings_above_its_buttons(cx: &mut gpui::TestAppContext) {
        let tall = format!("a{}b", "\n".repeat(40));
        let (view, cx) = show(cx, shared(json!([message("p1", &tall, "d1")]), json!([])));
        let body = |cx: &mut VisualTestContext| cx.debug_bounds("needs-you-message-message/local/sh-1#p1").expect("text");
        let marked = body(cx);
        assert!(marked.size.height < gpui::px(200.0), "blank lines are counted, not drawn: {marked:?}");
        let approve = cx.debug_bounds("needs-you-allow-message/local/sh-1#p1").expect("Approve");
        assert!(approve.top() >= marked.bottom(), "{approve:?} under {marked:?}");
        apply(&view, cx, shared(json!([message("p1", "Read notes.md", "d2")]), json!([])));
        let plain = body(cx).size.height;
        apply(&view, cx, shared(json!([message("p1", "Read @notes.md", "d3")]), json!([])));
        assert!(body(cx).size.height > plain, "the warning takes a line");
    }

    #[gpui::test]
    fn another_refusal_of_approve_keeps_its_own_words(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, shared(json!([message("p1", "Cover tabs too", "d1")]), json!([])));
        cx.update(|_, cx| ask_card::hold_replies_for_test(cx));
        click(cx, "needs-you-allow-message/local/sh-1#p1");
        cx.update(|_, cx| ask_card::reply_for_test("message/local/sh-1#p1", Err("box is offline; nothing changed".into()), cx));
        redraw(cx);
        let refused = view.read_with(cx, |view, _| view.refused.get("message/local/sh-1#p1").cloned());
        assert_eq!(refused.as_deref(), Some("box is offline; nothing changed"));
    }

    #[test]
    fn a_held_file_shows_its_exact_path_and_leaves_with_its_share() {
        let listed = |state: &str| {
            let mut shares = Shares::default();
            shares.apply(&json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": state, "guests": [],
                "diff_held": [{ "path": "a  \u{202e}b\n.env", "why": "its name is that of a key file", "version": "v1" }] }));
            built(Vec::new(), &sessions(), &OpenRequests::default(), &shares, &[], |_| true).list
        };
        assert_eq!(listed("live").items.iter().map(Item::words).collect::<Vec<_>>(), ["Held back from guests: a \\u{0020}\\u{202E}b\\u{000A}.env"]);
        assert_eq!(listed("ended").items.len(), 0);
    }

    #[test]
    fn only_messages_that_the_host_can_answer_are_listed() {
        let mut by_role = message("p2", "Ship it", "d2");
        by_role["by_role"] = true.into();
        let mut approved = message("p3", "Done", "d3");
        approved["state"] = "approved".into();
        let mut stranger = message("p4", "Bye", "d4");
        stranger["guest"] = 3.into();
        let mut shares = Shares::default();
        shares.apply(&json!({ "id": "sh-1", "machine": "box", "session": "box/s-1", "agent": "claude", "state": "live",
            "proposals": [message("p1", "Cover tabs too", "d1"), by_role, approved, stranger],
            "guests": [{ "id": 2, "name": "Sam Ortiz", "state": "allowed" }, { "id": 3, "name": "Jo", "state": "left" }] }));
        let listed = built(Vec::new(), &sessions(), &OpenRequests::default(), &shares, &[], |_| true);
        assert_eq!(listed.list.items.iter().map(|item| (item.key.as_str(), item.machine.as_str())).collect::<Vec<_>>(), [("message/box/sh-1#p1", "box")]);
    }

    #[gpui::test]
    fn enter_alone_or_twice_answers_no_question(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, every_kind());
        press(cx, "enter");
        assert!(sent(cx).is_empty(), "nothing is picked on the agent's own question");

        let mut two = every_kind();
        two.list.items.truncate(1);
        let mut edit = two.list.items[0].clone();
        edit.key = "request/s-1/pi/r5".into();
        let questions = json!([{ "id": "answer", "question": "Edit", "options": [], "isOther": true, "multiline": true, "prefill": "drop the table" }]);
        edit.kind = Kind::Question { request: "r5".into(), tool: json!({ "name": "ask_person", "input": { "questions": questions } }) };
        two.list.items.push(edit);
        apply(&view, cx, two.clone());
        press(cx, "1 enter");
        assert_eq!(sent(cx).len(), 1);
        view.update_in(cx, |view, window, cx| view.apply(without(&two, "request/s-1/claude/r1"), window, cx));
        redraw_at_once(cx);
        assert_eq!(armed(&view, cx).as_deref(), Some("request/s-1/pi/r5"));
        press(cx, "enter");
        assert!(sent(cx).is_empty(), "its text is an answer before anyone read it");
        cx.simulate_event(gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("enter").unwrap(), is_held: true, prefer_character_input: false });
        assert!(sent(cx).is_empty(), "a held Enter");
        press(cx, "enter");
        assert_eq!(sent(cx).len(), 1);
    }

    #[gpui::test]
    fn an_enter_for_a_row_button_that_went_does_not_answer_the_open_question(cx: &mut gpui::TestAppContext) {
        let (view, cx) = show(cx, every_kind());
        press(cx, "1");
        for _ in 0..40 {
            cx.update(|window, cx| window.focus_next(cx));
            redraw(cx);
            let on_a_button = cx.update(|window, cx| {
                let focus = view.focus_handle(cx);
                focus.contains_focused(window, cx) && !focus.is_focused(window)
            });
            if on_a_button {
                break;
            }
        }
        assert!(cx.update(|window, cx| !view.focus_handle(cx).is_focused(window)), "a button has the keyboard");
        apply(&view, cx, without(&every_kind(), "request/s-1/claude/r2"));
        // What the window does when nothing has the keyboard.
        cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
        press(cx, "enter");
        assert!(sent(cx).is_empty());
        assert_eq!(armed(&view, cx), None);
    }
}
