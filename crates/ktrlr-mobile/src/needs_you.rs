//! What needs the person, from every source the daemon exposes, as the Needs you tab and the Sessions chip show it. Pure: the
//! hub reads the evidence (asks, notifications, terminal screens, conversation requests) and this module turns it into items.
//!
//! Sources, as the design lists them:
//! - a terminal agent that is blocked (its report, and the menu on its screen when it draws one, answered with its keys),
//! - a conversation session's pending question or permission request (`conversation.show`, answered with `conversation.answer`),
//! - a `ktrl ask` question (`ask.list`, answered with `ask.answer` or sent words with `ask.reply`),
//! - a plugin approval, which the daemon only sees as an unread notification: shown, never answered.
//!
//! Every blocked session gets at least one item, except while its terminal shows that the question is answered, so the Sessions "Needs you" chip and this list always agree.

use crate::asks::{Ask, AskAnswerTo, AskOption, decode_ask, decode_options};
use crate::model::{LooseTerminal, Session, SessionAgent, SessionTerminal, Snapshot, parse_rfc3339_ms};
use crate::terminal_question::{self, Screen};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum NeedsYouSource {
    /// A terminal agent that is blocked, with the menu on its screen when it draws one.
    TerminalQuestion,
    /// A conversation session's question tool.
    ConversationQuestion,
    /// A conversation session asks leave to run a tool.
    Permission,
    /// A `ktrl ask` question.
    Ask,
    /// A plugin's approval: read-only on the phone.
    PluginApproval,
    /// A session that reports blocked or error with nothing readable behind it.
    Blocked,
}

/// What answers a question, one variant per way the hub gives it. Swift passes it back to `Hub::answer` untouched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, uniffi::Enum)]
pub enum Answer {
    /// `ask.answer` for an ask of one question.
    Ask {
        id: String,
        options: Vec<String>,
        #[serde(default)]
        note: Option<String>,
    },
    /// `ask.answer` for an ask of several questions: one call answers them all, and one left out counts as not answered.
    AskEach { id: String, answers: Vec<AskAnswerTo>, note: Option<String> },
    /// `ask.reply`: words back in place of an answer.
    AskReply { id: String, text: String },
    /// `conversation.answer` with allow, to the agent whose conversation holds the request.
    Permission { session: String, agent: String, request: String, allow: bool },
    /// `conversation.answer` with answers by question id, to the agent whose conversation holds the request.
    Question { session: String, agent: String, request: String, answers: HashMap<String, Vec<String>> },
    /// The picks or the typed text for the menu in a terminal. `seen` and `picks` are words and no digits (`TerminalQuestion::seen`,
    /// `TerminalOption::words`): the hub finds them on the screen again before it presses a key, because by then the terminal can ask
    /// something else.
    Terminal { terminal: String, seen: String, picks: Vec<String>, text: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct NeedsYouOption {
    pub label: String,
    pub detail: Option<String>,
    /// None when the phone cannot answer it (several questions, a multi-pick, a menu the screen did not show): the row offers
    /// to open the session instead.
    pub answer: Option<Answer>,
    /// Its checkbox is on already, in the terminal.
    #[serde(default)]
    #[uniffi(default = false)]
    pub picked: bool,
    /// The flag of a `ktrl ask`. The other sources only have a mark at the label's end.
    #[serde(default)]
    #[uniffi(default = false)]
    pub recommended: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct NeedsYouItem {
    /// Stable across refreshes and unique across the agents of a session: `terminal:box/t7`, `ask:box/ask-1a2b`, `request:box/s-1:pi:r9`,
    /// `approval:box:12`.
    pub id: String,
    pub source: NeedsYouSource,
    pub machine: String,
    /// The session's id; None for a loose terminal, an ask from outside a session and a plugin approval.
    pub session: Option<String>,
    /// The session's name, the terminal's command, or what raised it.
    pub title: String,
    /// owner/repo, empty without one.
    pub repo: String,
    /// The blocked terminal's address, for "Open terminal".
    pub terminal: Option<String>,
    /// The agent of the session the item is about: its name in the session. None for a shell, a loose terminal, an ask from outside the
    /// session's agents and a plugin approval. The title adds it when the session has several agents that are not closed.
    pub agent: Option<String>,
    pub question: String,
    pub options: Vec<NeedsYouOption>,
    /// A tag shown before the question: the one of a `ktrl ask`, or what keeps the phone from a terminal's whole menu.
    pub header: Option<String>,
    /// The question takes several picks, answered together with `item_answer`.
    pub multi: bool,
    /// The question takes a typed answer of the person's own.
    pub other: bool,
    pub at_ms: i64,
    /// What a terminal's question is told apart by (`Answer::Terminal`). None when the item is no menu of a terminal.
    #[serde(default)]
    #[uniffi(default = None)]
    pub seen: Option<String>,
    /// How many answers the item's terminal has taken from this phone. A question that an agent asks again word for word differs in
    /// nothing else from the one just answered.
    #[serde(default)]
    #[uniffi(default = 0)]
    pub round: u32,
    /// The whole ask of a `ktrl ask`, answered with `ask_answer` and `ask_reply`. The fields above are its first question's.
    #[serde(default)]
    #[uniffi(default = None)]
    pub ask: Option<Ask>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct NeedsYouGroup {
    pub machine: String,
    pub items: Vec<NeedsYouItem>,
}

/// An unread notification a plugin raised with level needs.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Approval {
    pub id: i64,
    pub machine: String,
    pub title: String,
    pub body: Option<String>,
    pub at_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RequestKind {
    Permission { tool: String, summary: String },
    Questions(Vec<RequestQuestion>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestQuestion {
    /// What `conversation.answer` keys the answer by: claude's question text, codex's id.
    pub id: String,
    pub question: String,
    pub options: Vec<AskOption>,
    pub multi: bool,
}

/// A tool call of a conversation that waits for `conversation.answer`.
#[derive(Clone, Debug, PartialEq)]
pub struct ConversationRequest {
    /// The conversation's item that asks.
    pub item: String,
    pub request: String,
    pub kind: RequestKind,
    pub at_ms: Option<i64>,
}

/// What the hub has read, kept between snapshots.
#[derive(Clone, Debug, Default)]
pub struct Evidence {
    pub asks: Vec<Ask>,
    /// Turns given out, each later than the one before: to a read of the session lists when it starts, to the read of the evidence that
    /// follows it or an event, to each session event, and to each `ask.changed`.
    pub turns: u64,
    /// The turn of what `asks` holds. A list with an earlier turn is older and changes nothing.
    pub asks_turn: u64,
    pub approvals: Vec<Approval>,
    /// The turn of what `approvals` holds, as `asks_turn` is for the asks.
    pub approvals_turn: u64,
    /// A blocked terminal's visible text by address.
    pub screens: HashMap<String, ScreenReading>,
    /// `NeedsYouItem::round` by terminal address. Kept when the terminal goes on to work: it can wait again before a snapshot says so.
    pub rounds: HashMap<String, u32>,
    /// A blocked conversation agent's pending requests by session id and agent name.
    pub requests: HashMap<(String, String), Reading<Vec<ConversationRequest>>>,
    /// The turn of the last read of every conversation, counted as in `Reading::turn`. A reading with an earlier turn is older and changes nothing.
    pub requests_turn: u64,
    /// The same for the conversations that changed since: also when the read of one failed, an earlier reading of it is out of date.
    pub changed_turns: HashMap<Changed, u64>,
}

/// The conversations an event is about.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Changed {
    /// The session's id as the hub's lists have it.
    session: String,
    /// None for all agents of the session: an older ktrl does not say which one.
    agent: Option<String>,
}

impl Changed {
    /// None when the event names no session.
    pub fn of(data: &Value) -> Option<Changed> {
        let session = data["session"].as_str()?;
        let session = if session.contains('/') { session.to_owned() } else { format!("local/{session}") };
        Some(Changed { session, agent: data["agent_name"].as_str().map(str::to_owned) })
    }

    pub fn covers(&self, (session, agent): &(String, String)) -> bool {
        self.session == *session && self.agent.as_ref().is_none_or(|changed| changed == agent)
    }
}

/// Which conversations have requests to read again.
#[derive(Clone, Debug, PartialEq)]
pub enum RequestsToRead {
    Of(Vec<Changed>),
    All,
}

impl Default for RequestsToRead {
    fn default() -> RequestsToRead {
        RequestsToRead::Of(Vec::new())
    }
}

impl RequestsToRead {
    pub fn add(&mut self, changed: Option<Changed>) {
        match (self, changed) {
            (RequestsToRead::All, _) => {}
            (this, None) => *this = RequestsToRead::All,
            (RequestsToRead::Of(those), Some(changed)) if !those.contains(&changed) => those.push(changed),
            _ => {}
        }
    }

    pub fn covers(&self, conversation: &(String, String)) -> bool {
        match self {
            RequestsToRead::All => true,
            RequestsToRead::Of(those) => those.iter().any(|changed| changed.covers(conversation)),
        }
    }
}

impl Evidence {
    /// Takes in what was read of `conversations_to_read` in `turn`, where `again` says what was out of date.
    pub fn take_requests(&mut self, turn: u64, again: &RequestsToRead, mut read: Vec<((String, String), Reading<Vec<ConversationRequest>>)>) {
        if self.requests_turn >= turn {
            return;
        }
        self.requests.retain(|conversation, reading| reading.turn > turn || !again.covers(conversation));
        match again {
            RequestsToRead::All => {
                self.requests_turn = turn;
                self.changed_turns.retain(|_, changed| *changed > turn);
            }
            RequestsToRead::Of(those) => self.changed_turns.extend(those.iter().map(|changed| (changed.clone(), turn))),
        }
        read.retain(|(conversation, reading)| !self.changed_turns.iter().any(|(changed, turn)| *turn > reading.turn && changed.covers(conversation)));
        keep_newer(&mut self.requests, read);
    }

    /// Whether a `conversation.item` event changes or closes a request that is held. The daemon sends no `conversation.changed` when an
    /// agent does that itself and still waits.
    pub fn is_outdated_by(&self, data: &Value) -> bool {
        let Some(changed) = Changed::of(data) else { return false };
        let item = &data["item"];
        let now = decode_requests_in(std::slice::from_ref(item)).pop();
        self.requests.iter().any(|(conversation, held)| changed.covers(conversation) && held.value.iter().any(|request| item["id"] == request.item.as_str() && now.as_ref() != Some(request)))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading<T> {
    /// What the reading was taken under: when it changes, read again.
    pub key: String,
    /// The turn of the read. A read of requests that went by newly read session lists has the turn of those lists. It does not replace a reading with a later one.
    pub turn: u64,
    pub value: T,
}

/// What a screen was read under. A change of either reads it again.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ScreenKey {
    /// The terminal's report. Claude's names the first question of an ask until the last one is answered.
    pub report: String,
    pub updated_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenReading {
    pub key: ScreenKey,
    /// As `Reading::turn`.
    pub turn: u64,
    pub text: String,
    /// A screen under the same report showed a menu. With nothing left that asks, the question is answered and the report is late.
    pub asked: bool,
}

impl ScreenReading {
    pub fn new(key: ScreenKey, turn: u64, text: String) -> ScreenReading {
        let asked = matches!(terminal_question::read_screen(&text), Screen::Menu(_));
        ScreenReading { key, turn, text, asked }
    }

    /// Only under the report the screen was read for: a newer one asks something that this screen does not show.
    fn answered(&self, now: &ScreenKey) -> bool {
        self.asked && self.key.report == now.report && terminal_question::read_screen(&self.text) == Screen::Quiet
    }
}

/// Adds the screens that are newer than the ones held.
pub fn keep_newer_screens(held: &mut HashMap<String, ScreenReading>, read: Vec<(String, ScreenReading)>) {
    for (address, mut reading) in read {
        let before = held.get(&address);
        if before.is_none_or(|r| r.turn < reading.turn) {
            reading.asked |= before.is_some_and(|r| r.asked && r.key.report == reading.key.report);
            held.insert(address, reading);
        }
    }
}

/// Adds the readings that are newer than the ones held.
pub fn keep_newer<K: Eq + Hash, T>(held: &mut HashMap<K, Reading<T>>, read: Vec<(K, Reading<T>)>) {
    for (key, reading) in read {
        if held.get(&key).is_none_or(|r| r.turn < reading.turn) {
            held.insert(key, reading);
        }
    }
}

fn is_needing(status: Option<&str>) -> bool {
    matches!(status, Some("blocked" | "error"))
}

fn terminal_key(terminal: &SessionTerminal, session: &Session) -> ScreenKey {
    let report = format!("{}|{}", terminal.report_msg.as_deref().unwrap_or_default(), terminal.report_kind.as_deref().unwrap_or_default());
    ScreenKey { report, updated_ms: session.updated_ms }
}

/// Every blocked terminal and the key to read its screen under. Sessions of a machine that is offline are the hub's last copy and are
/// left alone.
fn blocked_terminals(snapshot: &Snapshot) -> impl Iterator<Item = (&str, ScreenKey)> {
    let sessions =
        snapshot.sessions.iter().filter(|s| !s.stale).flat_map(|s| s.terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")).map(move |t| (t.address.as_str(), terminal_key(t, s))));
    let loose = snapshot.loose_terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")).map(|t| (t.address.as_str(), ScreenKey::default()));
    sessions.chain(loose)
}

/// The key to read a terminal's screen under now, None when the terminal does not wait.
pub fn screen_key(snapshot: &Snapshot, address: &str) -> Option<ScreenKey> {
    blocked_terminals(snapshot).find(|(blocked, _)| *blocked == address).map(|(_, key)| key)
}

/// The blocked terminals whose screens are out of date.
pub fn screens_to_read(snapshot: &Snapshot, evidence: &Evidence) -> Vec<(String, ScreenKey)> {
    blocked_terminals(snapshot).filter(|(address, key)| evidence.screens.get(*address).is_none_or(|r| &r.key != key)).map(|(address, key)| (address.to_owned(), key)).collect()
}

/// The agents of `session` that wait on their conversation: in the conversation view, not closed, and blocked.
fn blocked_in_conversation(session: &Session) -> impl Iterator<Item = &SessionAgent> {
    session.agents.iter().filter(|a| a.is_open() && a.in_conversation() && a.status.as_deref() == Some("blocked"))
}

/// The blocked conversation agents whose requests are out of date: session id, agent name and the key to read them under. A blocked
/// terminal agent beside them does not make them wait less.
pub fn conversations_to_read(snapshot: &Snapshot, evidence: &Evidence) -> Vec<(String, String, String)> {
    snapshot
        .sessions
        .iter()
        .filter(|s| !s.stale)
        .flat_map(|s| blocked_in_conversation(s).map(move |a| (s.id.clone(), a.name.clone(), s.updated_ms.to_string())))
        .filter(|(session, agent, key)| evidence.requests.get(&(session.clone(), agent.clone())).is_none_or(|r| &r.key != key))
        .collect()
}

/// Drops the readings of terminals and sessions that no longer wait.
pub fn prune(snapshot: &Snapshot, evidence: &mut Evidence) {
    let session_terminals = snapshot.sessions.iter().flat_map(|s| s.terminals.iter()).filter(|t| t.status.as_deref() == Some("blocked")).map(|t| t.address.as_str());
    let loose_terminals = snapshot.loose_terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")).map(|t| t.address.as_str());
    let blocked: Vec<&str> = session_terminals.chain(loose_terminals).collect();
    evidence.screens.retain(|address, _| blocked.contains(&address.as_str()));
    evidence.requests.retain(|(session, agent), _| snapshot.sessions.iter().any(|s| &s.id == session && blocked_in_conversation(s).any(|a| &a.name == agent)));
}

/// Every item that needs the person, newest first.
pub fn derive(snapshot: &Snapshot, evidence: &Evidence) -> Vec<NeedsYouItem> {
    let mut items = Vec::new();
    items.extend(evidence.asks.iter().filter_map(|ask| ask_item(ask, snapshot)));
    for session in snapshot.sessions.iter().filter(|s| !s.stale && is_needing(s.status.as_deref())) {
        let before = items.len();
        session_items(session, evidence, &mut items);
        let asked = evidence.asks.iter().any(|a| session_matches(session, a));
        // An answered menu is no reason why a session reports an error.
        let answered = session.status.as_deref() == Some("blocked") && session.terminals.iter().any(|t| evidence.screens.get(&t.address).is_some_and(|r| r.answered(&terminal_key(t, session))));
        if items.len() == before && !asked && !answered {
            items.push(fallback_item(session));
        }
    }
    for terminal in snapshot.loose_terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")) {
        items.extend(loose_item(terminal, evidence));
    }
    for approval in &evidence.approvals {
        items.push(approval_item(approval));
    }
    items.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.id.cmp(&b.id)));
    items
}

/// The answer with the picks (indexes into the item's options) and the typed text, for a `ktrl ask` and a terminal's menu. None when
/// the item is neither, nothing is given, a pick is out of range, typed text is not allowed, or a single-pick question gets more than one
/// answer: the daemon or the terminal would not take those, so the phone does not send them.
#[uniffi::export]
pub fn item_answer(item: NeedsYouItem, picks: Vec<u32>, text: Option<String>) -> Option<Answer> {
    let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if (text.is_some() && !item.other) || picks.len() + usize::from(text.is_some()) == 0 || (!item.multi && picks.len() + usize::from(text.is_some()) > 1) {
        return None;
    }
    // An ask of several questions and a menu that the phone does not see whole are answered elsewhere: their options carry no answer.
    if !item.multi && picks.iter().any(|&i| item.options.get(i as usize).is_some_and(|o| o.answer.is_none())) {
        return None;
    }
    let picked: Vec<&NeedsYouOption> = picks.iter().map(|&i| item.options.get(i as usize)).collect::<Option<_>>()?;
    if let Some(seen) = item.seen {
        let picks = picked.iter().map(|o| terminal_question::option_words(&o.label, o.detail.as_deref())).collect();
        return Some(Answer::Terminal { terminal: item.terminal?, seen, picks, text });
    }
    let id = item.id.strip_prefix("ask:").filter(|_| item.source == NeedsYouSource::Ask)?;
    let mut options: Vec<String> = picked.iter().map(|o| o.label.clone()).collect();
    options.extend(text);
    Some(Answer::Ask { id: id.to_owned(), options, note: None })
}

/// The items by machine, the hub's own first and the others A-Z, each machine's newest first.
#[uniffi::export]
pub fn group_needs_you(items: Vec<NeedsYouItem>) -> Vec<NeedsYouGroup> {
    group_by_machine(items)
}

fn group_by_machine(items: Vec<NeedsYouItem>) -> Vec<NeedsYouGroup> {
    let mut by_machine: BTreeMap<String, Vec<NeedsYouItem>> = BTreeMap::new();
    for item in items {
        by_machine.entry(item.machine.clone()).or_default().push(item);
    }
    let mut groups: Vec<NeedsYouGroup> = by_machine
        .into_iter()
        .map(|(machine, mut items)| {
            items.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.id.cmp(&b.id)));
            NeedsYouGroup { machine, items }
        })
        .collect();
    groups.sort_by_key(|g| g.machine != "local");
    groups
}

fn session_matches(session: &Session, ask: &Ask) -> bool {
    ask.session.as_deref().is_some_and(|id| id == session.id || format!("{}/{id}", ask.machine) == session.id || session.id.rsplit('/').next() == Some(id))
}

fn ask_item(ask: &Ask, snapshot: &Snapshot) -> Option<NeedsYouItem> {
    let first = ask.questions.first()?;
    let session = snapshot.sessions.iter().find(|s| session_matches(s, ask));
    let agent = ask.agent.clone().or_else(|| {
        let address = ask.terminal.as_deref()?;
        let session = session?;
        session.terminals.iter().find(|t| t.address == address).and_then(|t| agent_of_terminal(session, t))
    });
    // One tap answers one question, so an ask of several has its first question's words here and is answered from `ask`.
    let several = ask.questions.len() > 1;
    let one_pick = !first.multi && !several;
    let options = first
        .options
        .iter()
        .map(|o| NeedsYouOption {
            label: o.label.clone(),
            detail: o.description.clone(),
            answer: one_pick.then(|| Answer::Ask { id: ask.id.clone(), options: vec![o.label.clone()], note: None }),
            picked: false,
            recommended: o.recommended,
        })
        .collect();
    let title = session.map(|s| titled(s, agent.as_deref())).or_else(|| ask.session_name.clone()).or_else(|| first.header.clone());
    Some(NeedsYouItem {
        id: format!("ask:{}", ask.id),
        source: NeedsYouSource::Ask,
        machine: ask.machine.clone(),
        session: session.map(|s| s.id.clone()),
        title: title.unwrap_or_else(|| "Question".into()),
        repo: session.map(|s| s.repo.clone()).unwrap_or_default(),
        terminal: ask.terminal.clone(),
        agent,
        question: first.question.clone(),
        options,
        header: if several { Some(format!("{} questions", ask.questions.len())) } else { first.header.clone() },
        multi: first.multi && !several,
        other: first.other && !several,
        at_ms: ask.at_ms,
        seen: None,
        round: 0,
        ask: Some(ask.clone()),
    })
}

/// What each blocked terminal and each blocked conversation agent of the session waits on. Each agent counts for itself: a blocked terminal
/// does not hide a blocked conversation beside it.
fn session_items(session: &Session, evidence: &Evidence, items: &mut Vec<NeedsYouItem>) {
    for terminal in session.terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")) {
        items.extend(terminal_item(session, terminal, evidence));
    }
    for agent in blocked_in_conversation(session) {
        if let Some(reading) = evidence.requests.get(&(session.id.clone(), agent.name.clone())) {
            items.extend(reading.value.iter().map(|request| request_item(session, &agent.name, request)));
        }
    }
}

/// The name of the agent whose terminal is `terminal`. A row with no `agents` names an agent terminal by its own name.
fn agent_of_terminal(session: &Session, terminal: &SessionTerminal) -> Option<String> {
    let listed = session.agents.iter().find(|a| a.terminal.as_deref() == Some(terminal.address.as_str())).map(|a| a.name.clone());
    listed.or_else(|| (terminal.role == "agent").then(|| terminal.name.clone()))
}

/// The session's name, with the agent after it when the session has several that are not closed: the item says which one it is about.
fn titled(session: &Session, agent: Option<&str>) -> String {
    match agent {
        Some(agent) if session.agents.iter().filter(|a| a.is_open()).count() > 1 => format!("{} \u{b7} {agent}", session.name),
        _ => session.name.clone(),
    }
}

/// None once the question on the screen is answered, though the terminal still reports blocked.
fn terminal_item(session: &Session, terminal: &SessionTerminal, evidence: &Evidence) -> Option<NeedsYouItem> {
    let report = terminal_key(terminal, session).report;
    let screen = evidence.screens.get(&terminal.address).filter(|r| r.key.report == report);
    let TerminalAsk { question, options, header, multi, other, seen } = terminal_ask(&terminal.address, terminal.report_msg.as_deref(), screen)?;
    let agent = agent_of_terminal(session, terminal);
    Some(NeedsYouItem {
        id: format!("terminal:{}", terminal.address),
        source: NeedsYouSource::TerminalQuestion,
        machine: terminal.machine.clone(),
        session: Some(session.id.clone()),
        title: titled(session, agent.as_deref()),
        repo: session.repo.clone(),
        terminal: Some(terminal.address.clone()),
        agent,
        question,
        options,
        header,
        multi,
        other,
        at_ms: session.updated_ms,
        seen,
        round: evidence.rounds.get(&terminal.address).copied().unwrap_or_default(),
        ask: None,
    })
}

fn loose_item(terminal: &LooseTerminal, evidence: &Evidence) -> Option<NeedsYouItem> {
    let TerminalAsk { question, options, header, multi, other, seen } = terminal_ask(&terminal.address, None, evidence.screens.get(&terminal.address))?;
    Some(NeedsYouItem {
        id: format!("terminal:{}", terminal.address),
        source: NeedsYouSource::TerminalQuestion,
        machine: terminal.machine.clone(),
        session: None,
        title: terminal.name.clone(),
        repo: String::new(),
        terminal: Some(terminal.address.clone()),
        agent: None,
        question,
        options,
        header,
        multi,
        other,
        at_ms: 0,
        seen,
        round: evidence.rounds.get(&terminal.address).copied().unwrap_or_default(),
        ask: None,
    })
}

/// The part of an item that a terminal's screen decides.
#[derive(Default)]
struct TerminalAsk {
    question: String,
    options: Vec<NeedsYouOption>,
    header: Option<String>,
    multi: bool,
    other: bool,
    seen: Option<String>,
}

/// What a blocked terminal asks: the menu on its screen, else the words of its report with no option the phone could press blindly. None
/// when its question is answered.
fn terminal_ask(address: &str, report: Option<&str>, reading: Option<&ScreenReading>) -> Option<TerminalAsk> {
    let words = |question: String| TerminalAsk { question, ..TerminalAsk::default() };
    let asked = reading.is_some_and(|r| r.asked);
    match reading.map_or(Screen::Quiet, |r| terminal_question::read_screen(&r.text)) {
        Screen::Menu(menu) => {
            // A menu with checkboxes is answered whole, so the phone has to see all of it.
            let whole = !menu.typing && !(menu.multi && menu.hidden > 0);
            let one_tap = whole && !menu.multi;
            let options = menu
                .options
                .iter()
                .map(|o| NeedsYouOption {
                    label: o.label.clone(),
                    detail: o.detail.clone(),
                    answer: one_tap.then(|| Answer::Terminal { terminal: address.to_owned(), seen: menu.seen.clone(), picks: vec![o.words()], text: None }),
                    picked: o.picked == Some(true),
                    recommended: false,
                })
                .collect();
            let header = match menu.hidden {
                _ if menu.typing => Some("typing in the terminal".to_owned()),
                0 if menu.multi && menu.other.is_some() => Some("type your own in the terminal".to_owned()),
                0 => None,
                hidden => Some(format!("+{hidden} in the terminal")),
            };
            Some(TerminalAsk { question: menu.question, options, header, multi: whole && menu.multi, other: one_tap && menu.other.is_some(), seen: Some(menu.seen) })
        }
        Screen::Quiet if asked => None,
        // The report still names the first question of the ask, and that one can be answered by now.
        Screen::Unreadable | Screen::Typing if asked => Some(words("Open the terminal to answer".into())),
        Screen::Quiet | Screen::Unreadable | Screen::Typing => Some(match report.and_then(terminal_question::parse_report) {
            Some((question, labels)) => {
                let options = labels.into_iter().map(|label| NeedsYouOption { label, detail: None, answer: None, picked: false, recommended: false }).collect();
                TerminalAsk { options, ..words(question) }
            }
            None => words(report.filter(|r| !r.is_empty()).map_or_else(|| "Waiting for you".to_owned(), str::to_owned)),
        }),
    }
}

/// What a pending request asks and the taps that answer it, for the Needs you row and the chat's docked ask.
pub fn request_options(session: &str, agent: &str, request: &ConversationRequest) -> (NeedsYouSource, String, Vec<NeedsYouOption>) {
    match &request.kind {
        RequestKind::Permission { tool, summary } => {
            let question = if summary.is_empty() { format!("Allow {tool}?") } else { format!("Allow {tool}: {summary}") };
            let option = |label: &str, allow: bool| NeedsYouOption {
                label: label.into(),
                detail: None,
                answer: Some(Answer::Permission { session: session.to_owned(), agent: agent.to_owned(), request: request.request.clone(), allow }),
                picked: false,
                recommended: false,
            };
            (NeedsYouSource::Permission, question, vec![option("Allow", true), option("Deny", false)])
        }
        RequestKind::Questions(questions) => {
            let single = (questions.len() == 1 && !questions[0].multi).then(|| &questions[0]);
            let first = questions.first();
            let question = first.map_or_else(|| "Waiting for you".to_owned(), |q| q.question.clone());
            let options = first
                .map(|q| {
                    q.options
                        .iter()
                        .map(|o| NeedsYouOption {
                            label: o.label.clone(),
                            detail: o.description.clone(),
                            answer: single.map(|q| Answer::Question {
                                session: session.to_owned(),
                                agent: agent.to_owned(),
                                request: request.request.clone(),
                                answers: HashMap::from([(q.id.clone(), vec![o.label.clone()])]),
                            }),
                            picked: false,
                            recommended: false,
                        })
                        .collect()
                })
                .unwrap_or_default();
            (NeedsYouSource::ConversationQuestion, question, options)
        }
    }
}

fn request_item(session: &Session, agent: &str, request: &ConversationRequest) -> NeedsYouItem {
    let at_ms = request.at_ms.unwrap_or(session.updated_ms);
    let (source, question, options) = request_options(&session.id, agent, request);
    NeedsYouItem {
        // Request ids belong to one conversation, so two agents of a session can hold the same one.
        id: format!("request:{}:{agent}:{}", session.id, request.request),
        source,
        machine: session.machine.clone(),
        session: Some(session.id.clone()),
        title: titled(session, Some(agent)),
        repo: session.repo.clone(),
        terminal: None,
        agent: Some(agent.to_owned()),
        question,
        options,
        header: None,
        multi: false,
        other: false,
        at_ms,
        seen: None,
        round: 0,
        ask: None,
    }
}

fn fallback_item(session: &Session) -> NeedsYouItem {
    let report = session.terminals.iter().find_map(|t| t.report_msg.clone());
    let question = report.unwrap_or_else(|| if session.status.as_deref() == Some("error") { "Something went wrong".into() } else { "Waiting for you".into() });
    NeedsYouItem {
        id: format!("session:{}", session.id),
        source: NeedsYouSource::Blocked,
        machine: session.machine.clone(),
        session: Some(session.id.clone()),
        title: session.name.clone(),
        repo: session.repo.clone(),
        terminal: session.terminals.first().map(|t| t.address.clone()),
        agent: None,
        question,
        options: Vec::new(),
        header: None,
        multi: false,
        other: false,
        at_ms: session.updated_ms,
        seen: None,
        round: 0,
        ask: None,
    }
}

fn approval_item(approval: &Approval) -> NeedsYouItem {
    NeedsYouItem {
        id: format!("approval:{}:{}", approval.machine, approval.id),
        source: NeedsYouSource::PluginApproval,
        machine: approval.machine.clone(),
        session: None,
        title: approval.title.clone(),
        repo: String::new(),
        terminal: None,
        agent: None,
        question: approval.body.clone().unwrap_or_else(|| approval.title.clone()),
        options: Vec::new(),
        header: None,
        multi: false,
        other: false,
        at_ms: approval.at_ms,
        seen: None,
        round: 0,
        ask: None,
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// The pending asks of an `ask.list` reply.
pub fn decode_asks(reply: &Value) -> Vec<Ask> {
    reply["asks"].as_array().into_iter().flatten().filter_map(decode_ask).filter(|ask| ask.end.is_none()).collect()
}

/// The unread rows a plugin raised that ask for action, from a `notification.list` reply.
pub fn decode_approvals(reply: &Value) -> Vec<Approval> {
    reply["notifications"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["kind"] == "mod" && n["level"] == "needs" && n["read_at"].is_null())
        .map(|n| Approval {
            id: n["id"].as_i64().unwrap_or(0),
            machine: n["machine"].as_str().unwrap_or("local").to_owned(),
            title: text(&n["title"]),
            body: n["body"].as_str().filter(|b| !b.is_empty()).map(str::to_owned),
            at_ms: n["at"].as_str().and_then(parse_rfc3339_ms).unwrap_or(0),
        })
        .collect()
}

/// The tool calls of a `conversation.show` reply that wait for an answer.
pub fn decode_requests(reply: &Value) -> Vec<ConversationRequest> {
    decode_requests_in(reply["items"].as_array().map_or(&[], Vec::as_slice))
}

/// The tool calls among `items` that wait for an answer.
pub fn decode_requests_in(items: &[Value]) -> Vec<ConversationRequest> {
    items
        .iter()
        .filter(|item| item["tool"]["status"] == "asking")
        .filter_map(|item| {
            let tool = &item["tool"];
            let request = tool["request"].as_str()?.to_owned();
            let name = text(&tool["name"]);
            let kind = match name.as_str() {
                "AskUserQuestion" | "request_user_input" | "ask_person" => {
                    let codex = name != "AskUserQuestion";
                    RequestKind::Questions(
                        tool["input"]["questions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|q| RequestQuestion {
                                id: if codex { text(&q["id"]) } else { text(&q["question"]) },
                                question: text(&q["question"]),
                                options: decode_options(q),
                                multi: q["multiSelect"] == true,
                            })
                            .collect(),
                    )
                }
                _ => RequestKind::Permission { summary: ["command", "file_path", "description", "path"].iter().find_map(|k| tool["input"][k].as_str()).unwrap_or_default().to_owned(), tool: name },
            };
            Some(ConversationRequest { item: text(&item["id"]), request, kind, at_ms: item["started_at"].as_i64() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn terminal(address: &str, status: &str, msg: Option<&str>) -> SessionTerminal {
        let machine = address.split_once('/').map_or("local", |(m, _)| m);
        SessionTerminal {
            address: address.into(),
            name: "claude".into(),
            role: "agent".into(),
            status: Some(status.into()),
            machine: machine.into(),
            report_kind: msg.map(|_| "question".into()),
            report_msg: msg.map(str::to_owned),
        }
    }

    fn session(id: &str, name: &str, status: &str, terminals: Vec<SessionTerminal>, updated_ms: i64) -> Session {
        let machine = id.split_once('/').map_or("local", |(m, _)| m);
        Session {
            id: id.into(),
            name: name.into(),
            machine: machine.into(),
            status: Some(status.into()),
            repo: "acme/api".into(),
            terminals,
            updated_ms,
            state: "active".into(),
            kind: "code".into(),
            ..Session::default()
        }
    }

    fn snapshot(sessions: Vec<Session>) -> Snapshot {
        Snapshot { as_of_ms: 1, sessions, ..Snapshot::default() }
    }

    fn agent(name: &str, view: &str, state: &str, status: Option<&str>, terminal: Option<&str>) -> SessionAgent {
        SessionAgent { name: name.into(), view: view.into(), state: state.into(), status: status.map(str::to_owned), terminal: terminal.map(str::to_owned), ..SessionAgent::default() }
    }

    /// A session whose agent `name` runs in the conversation view and is blocked.
    fn chat_waiting(id: &str, name: &str, updated_ms: i64) -> Session {
        Session { agents: vec![agent(name, "conversation", "running", Some("blocked"), None)], ..session(id, "chat", "blocked", vec![], updated_ms) }
    }

    fn requests(session: &str, name: &str, reply: &Value) -> ((String, String), Reading<Vec<ConversationRequest>>) {
        ((session.to_owned(), name.to_owned()), Reading { key: "1".into(), turn: 0, value: decode_requests(reply) })
    }

    fn permission(request: &str, command: &str) -> Value {
        json!({"id": "i", "kind": "tool", "started_at": 8_500, "tool": {"name": "Bash", "status": "asking", "request": request, "input": {"command": command}}})
    }

    fn screen(text: &str) -> ScreenReading {
        ScreenReading::new(ScreenKey::default(), 1, text.to_owned())
    }

    fn screen_now(snapshot: &Snapshot, address: &str, text: &str) -> ScreenReading {
        ScreenReading::new(screen_key(snapshot, address).unwrap(), 1, text.to_owned())
    }

    const MENU: &str = "Which lands first: PR #88 or the catalog?
❯ 1. #88 first (Recommended)
  2. Catalog first
";

    #[test]
    fn a_blocked_terminal_with_a_menu_gives_one_tap_digits() {
        let snap =
            snapshot(vec![session("box/s-1", "review", "blocked", vec![terminal("box/t7", "blocked", Some("answer: Which lands first: PR #88 or the catalog? (#88 first · Catalog first)"))], 5_000)]);
        let mut evidence = Evidence::default();
        evidence.screens.insert("box/t7".into(), screen_now(&snap, "box/t7", MENU));
        let items = derive(&snap, &evidence);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!((item.id.as_str(), item.source, item.machine.as_str(), item.title.as_str(), item.repo.as_str()), ("terminal:box/t7", NeedsYouSource::TerminalQuestion, "box", "review", "acme/api"));
        assert_eq!(item.question, "Which lands first: PR #88 or the catalog?");
        assert!(matches!(&item.options[1].answer, Some(Answer::Terminal { terminal, picks, text: None, .. }) if terminal == "box/t7" && picks.len() == 1), "{:?}", item.options[1].answer);
        assert_eq!(item.terminal.as_deref(), Some("box/t7"));
    }

    #[test]
    fn without_a_menu_on_screen_the_report_gives_words_and_no_blind_keys() {
        let snap = snapshot(vec![session("local/s-1", "a", "blocked", vec![terminal("t1", "blocked", Some("answer: Tabs or spaces? (Tabs · Spaces)"))], 1)]);
        let mut evidence = Evidence::default();
        evidence.screens.insert("t1".into(), screen_now(&snap, "t1", ""));
        let item = &derive(&snap, &evidence)[0];
        assert_eq!(item.question, "Tabs or spaces?");
        assert_eq!(item.options.iter().map(|o| (o.label.as_str(), o.answer.is_some())).collect::<Vec<_>>(), [("Tabs", false), ("Spaces", false)]);

        let trust = snapshot(vec![session("local/s-2", "b", "blocked", vec![terminal("t2", "blocked", Some("trust this folder"))], 1)]);
        let item = &derive(&trust, &Evidence::default())[0];
        assert_eq!((item.question.as_str(), item.options.len()), ("trust this folder", 0));
    }

    #[test]
    fn a_session_that_waits_on_its_conversation_lists_its_requests() {
        let snap = snapshot(vec![chat_waiting("local/s-3", "claude", 9_000)]);
        let reply = json!({"items": [
            {"id": "i1", "kind": "assistant", "text": "hi"},
            {"id": "i2", "kind": "tool", "started_at": 8_500, "tool": {"name": "Bash", "status": "asking", "request": "r1", "input": {"command": "rm -rf build"}}},
            {"id": "i3", "kind": "tool", "started_at": 8_700, "tool": {"name": "AskUserQuestion", "status": "asking", "request": "r2", "input": {"questions": [{"question": "Which db?", "options": [{"label": "Postgres", "description": "boring"}, {"label": "SQLite"}], "multiSelect": false}]}}},
            {"id": "i4", "kind": "tool", "tool": {"name": "Bash", "status": "done", "request": "r0", "input": {}}}]});
        let mut evidence = Evidence::default();
        evidence.requests.insert(("local/s-3".into(), "claude".into()), Reading { key: "9000".into(), turn: 0, value: decode_requests(&reply) });
        let items = derive(&snap, &evidence);
        assert_eq!(
            items.iter().map(|i| (i.id.as_str(), i.source)).collect::<Vec<_>>(),
            [("request:local/s-3:claude:r2", NeedsYouSource::ConversationQuestion), ("request:local/s-3:claude:r1", NeedsYouSource::Permission)],
            "newest first"
        );
        assert_eq!(
            items[0].options[0].answer,
            Some(Answer::Question { session: "local/s-3".into(), agent: "claude".into(), request: "r2".into(), answers: HashMap::from([("Which db?".to_owned(), vec!["Postgres".to_owned()])]) })
        );
        assert_eq!(items[0].options[0].detail.as_deref(), Some("boring"));
        assert_eq!(items[1].question, "Allow Bash: rm -rf build");
        assert_eq!(items[1].options[1].answer, Some(Answer::Permission { session: "local/s-3".into(), agent: "claude".into(), request: "r1".into(), allow: false }));
        assert_eq!((items[1].title.as_str(), items[1].agent.as_deref()), ("chat", Some("claude")), "one agent: the words stay as they are");
    }

    #[test]
    fn several_questions_or_a_multi_pick_are_opened_not_answered_on_the_phone() {
        let reply = json!({"items": [{"id": "i", "kind": "tool", "tool": {"name": "AskUserQuestion", "status": "asking", "request": "r", "input": {"questions": [
            {"question": "One?", "options": [{"label": "a"}], "multiSelect": false}, {"question": "Two?", "options": [{"label": "b"}], "multiSelect": false}]}}}]});
        let snap = snapshot(vec![chat_waiting("local/s-1", "claude", 1)]);
        let mut evidence = Evidence::default();
        evidence.requests.extend([requests("local/s-1", "claude", &reply)]);
        let item = &derive(&snap, &evidence)[0];
        assert_eq!((item.question.as_str(), item.options.len(), item.options[0].answer.is_none()), ("One?", 1, true));
    }

    #[test]
    fn an_ask_answers_with_its_label_and_names_its_session_and_machine() {
        let reply = json!({"asks": [
            {"id": "box/ask-1", "machine": "box", "session": "s-9", "questions": [{"id": "q1", "question": "Ship it?", "options": [{"label": "Yes"}, {"label": "No", "description": "wait"}]}], "status": "pending", "created_at": "2026-12-11T09:41:00Z"},
            {"id": "ask-2", "machine": "local", "questions": [{"id": "q1", "question": "Old", "options": []}], "status": "answered", "created_at": "2026-12-11T09:00:00Z"},
            {"id": "ask-3", "machine": "local", "questions": [{"id": "q1", "question": "Pick some", "options": [{"label": "a"}], "multi": true}], "status": "pending", "created_at": "2026-12-11T09:42:00Z"}]});
        let asks = decode_asks(&reply);
        assert_eq!(asks.len(), 2, "an answered ask is not pending");
        let snap = snapshot(vec![session("box/s-9", "deploy", "idle", vec![], 1)]);
        let items = derive(&snap, &Evidence { asks, ..Evidence::default() });
        assert_eq!(items[0].id, "ask:ask-3", "newest first");
        assert!(items[0].options[0].answer.is_none(), "a multi-pick ask is answered on the desktop");
        let ship = &items[1];
        assert_eq!((ship.machine.as_str(), ship.session.as_deref(), ship.title.as_str()), ("box", Some("box/s-9"), "deploy"));
        assert_eq!(ship.options[1].answer, Some(Answer::Ask { id: "box/ask-1".into(), options: vec!["No".into()], note: None }));
    }

    #[test]
    fn an_ask_list_reply_becomes_one_item() {
        let reply = json!({"asks": [{"id": "local/ask-pymnguol", "machine": "local", "session": "local/s-imafz9qr", "questions": [{"id": "q1", "question": "Test from the orchestrator: did this question card reach your phone?",
            "header": "Test", "options": [{"label": "Yes, it shows", "description": "The card arrived and answering works"}, {"label": "Shows, but looks off", "description": "It arrived"}], "other": true}],
            "status": "pending", "created_at": "2026-12-12T18:37:31.780418000Z"}],
            "machines": [{"name": "local", "state": "connected"}]});
        let asks = decode_asks(&reply);
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].at_ms, 1_797_100_651_780);
        let items = derive(&snapshot(vec![]), &Evidence { asks, ..Evidence::default() });
        assert_eq!(items.len(), 1, "an ask whose session is not in the snapshot still shows");
        let item = &items[0];
        assert_eq!((item.id.as_str(), item.machine.as_str(), item.session.as_deref(), item.title.as_str()), ("ask:local/ask-pymnguol", "local", None, "Test"));
        assert_eq!(item.options[0].answer, Some(Answer::Ask { id: "local/ask-pymnguol".into(), options: vec!["Yes, it shows".into()], note: None }));
    }

    /// An ask of one question with `extra` on it, or the questions `extra` gives.
    fn ask_item_of(extra: Value) -> NeedsYouItem {
        let mut question = json!({"id": "q1", "question": "Pick?", "header": "Test", "options": [{"label": "A"}, {"label": "B"}]});
        let mut ask = json!({"id": "local/ask-1", "machine": "local", "status": "pending", "created_at": "2026-12-12T18:37:31Z"});
        if extra.get("questions").is_some() {
            ask["questions"] = extra["questions"].clone();
        } else {
            question.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            ask["questions"] = json!([question]);
        }
        derive(&snapshot(vec![]), &Evidence { asks: decode_asks(&json!({"asks": [ask]})), ..Evidence::default() }).remove(0)
    }

    #[test]
    fn an_ask_without_questions_gives_no_item() {
        let asks = decode_asks(&json!({"asks": [{"id": "local/ask-1", "status": "pending", "questions": []}, {"id": "local/ask-2", "status": "pending"}, {}]}));
        assert_eq!(derive(&snapshot(vec![]), &Evidence { asks, ..Evidence::default() }), []);
    }

    #[test]
    fn an_ask_whose_session_is_gone_has_that_sessions_name() {
        let asks = decode_asks(&json!({"asks": [{"id": "box/ask-1", "machine": "box", "session": "box/s-9", "session_name": "menu photos", "status": "pending",
            "questions": [{"id": "q1", "question": "Go?", "header": "Photos", "options": [{"label": "Yes", "recommended": true}]}]}]}));
        let items = derive(&snapshot(vec![]), &Evidence { asks: asks.clone(), ..Evidence::default() });
        assert_eq!((items[0].title.as_str(), items[0].session.as_deref(), items[0].options[0].recommended), ("menu photos", None, true));
        assert_eq!(items[0].ask.as_ref(), Some(&asks[0]));
    }

    #[test]
    fn an_ask_item_carries_its_header_other_and_multi() {
        let item = ask_item_of(json!({"other": true, "multi": true}));
        assert_eq!((item.header.as_deref(), item.other, item.multi), (Some("Test"), true, true));
        let plain = ask_item_of(json!({}));
        assert_eq!((plain.other, plain.multi), (false, false));
    }

    #[test]
    fn an_ask_of_several_questions_lists_its_first_and_has_no_answer_from_the_phone() {
        let questions = json!([
            {"id": "q1", "question": "Pick?", "header": "Test", "options": [{"label": "A"}, {"label": "B"}], "other": true},
            {"id": "q2", "question": "And then?", "multi": true, "options": [{"label": "C"}, {"label": "D"}], "other": true}]);
        let item = ask_item_of(json!({"questions": questions}));
        assert_eq!((item.question.as_str(), item.header.as_deref(), item.multi, item.other), ("Pick?", Some("2 questions"), false, false));
        assert!(item.options.iter().all(|o| o.answer.is_none()), "one tap would answer one question of two");
        assert_eq!(item_answer(item.clone(), vec![0], None), None);
        assert_eq!(item_answer(item, vec![], Some("mine".into())), None);
        let one = ask_item_of(json!({"questions": [{"id": "q1", "question": "Pick?", "header": "Test", "options": [{"label": "A"}, {"label": "B"}], "other": false}]}));
        assert_eq!(one.header.as_deref(), Some("Test"));
        assert_eq!(one.options[1].answer, Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["B".into()], note: None }), "an ask of one question is unchanged");
    }

    #[test]
    fn item_answer_builds_picks_and_typed_text_and_refuses_what_the_daemon_would() {
        let single = ask_item_of(json!({"other": true}));
        let said = |item: &NeedsYouItem, picks: Vec<u32>, text: Option<&str>| item_answer(item.clone(), picks, text.map(str::to_owned));
        assert_eq!(said(&single, vec![1], None), Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["B".into()], note: None }));
        assert_eq!(said(&single, vec![], Some("  my own  ")), Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["my own".into()], note: None }));
        assert_eq!(said(&single, vec![0], Some("and more")), None, "a single pick takes one answer");
        assert_eq!(said(&single, vec![], Some("   ")), None);
        assert_eq!(said(&single, vec![5], None), None);
        let closed = ask_item_of(json!({}));
        assert_eq!(said(&closed, vec![], Some("text")), None, "an ask with other false refuses typed text");
        let multi = ask_item_of(json!({"multi": true, "other": true}));
        assert_eq!(said(&multi, vec![0, 1], Some("x")), Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["A".into(), "B".into(), "x".into()], note: None }));
        assert_eq!(item_answer(NeedsYouItem { source: NeedsYouSource::Permission, ..single }, vec![0], None), None);
    }

    #[test]
    fn a_plugin_approval_is_read_only_and_only_unread_needs_rows_count() {
        let reply = json!({"notifications": [
            {"id": 12, "machine": "local", "kind": "mod", "level": "needs", "title": "Approve deploy of api", "body": "orc approval 4", "at": "2026-12-11T09:41:00Z", "source": "orchestration:approvals"},
            {"id": 11, "machine": "local", "kind": "mod", "level": "needs", "title": "Read", "at": "2026-12-11T09:40:00Z", "read_at": "2026-12-11T09:41:00Z"},
            {"id": 10, "machine": "local", "kind": "mod", "level": "info", "title": "FYI", "at": "2026-12-11T09:39:00Z"},
            {"id": 9, "machine": "local", "kind": "agent", "level": "needs", "title": "an agent", "at": "2026-12-11T09:38:00Z"}]});
        let items = derive(&snapshot(vec![]), &Evidence { approvals: decode_approvals(&reply), ..Evidence::default() });
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].id.as_str(), items[0].source, items[0].question.as_str(), items[0].options.len()), ("approval:local:12", NeedsYouSource::PluginApproval, "orc approval 4", 0));
    }

    #[test]
    fn a_blocked_session_with_nothing_readable_still_has_an_item_so_the_chip_and_the_list_agree() {
        let snap = snapshot(vec![
            session("local/s-1", "quiet", "blocked", vec![terminal("t1", "blocked", None)], 4),
            session("local/s-2", "broke", "error", vec![], 3),
            session("local/s-3", "fine", "working", vec![], 2),
            Session { stale: true, ..session("nuc/s-4", "cached", "blocked", vec![], 1) },
        ]);
        let items = derive(&snap, &Evidence::default());
        assert_eq!(items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["quiet", "broke"], "a cached row of an offline machine cannot be answered");
        let needing = snap.sessions.iter().filter(|s| !s.stale && is_needing(s.status.as_deref())).count();
        assert_eq!(items.len(), needing);
    }

    #[test]
    fn a_blocked_loose_terminal_is_listed_with_its_command() {
        let snap = Snapshot {
            loose_terminals: vec![
                LooseTerminal { address: "box/t9".into(), name: "bash build.sh".into(), machine: "box".into(), status: Some("blocked".into()), held: None },
                LooseTerminal { address: "t2".into(), name: "htop".into(), machine: "local".into(), status: Some("live".into()), held: None },
            ],
            ..Snapshot::default()
        };
        let mut evidence = Evidence::default();
        evidence.screens.insert(
            "box/t9".into(),
            screen(
                "Overwrite?
1. yes
2. no
",
            ),
        );
        let items = derive(&snap, &evidence);
        assert_eq!(
            (items.len(), items[0].title.as_str(), items[0].session.clone(), items[0].options[0].answer.clone()),
            (1, "bash build.sh", None, Some(Answer::Terminal { terminal: "box/t9".into(), seen: "Overwrite?".into(), picks: vec!["yes".into()], text: None }))
        );
    }

    #[test]
    fn a_session_with_an_ask_does_not_also_get_a_blank_blocked_item() {
        let snap = snapshot(vec![session("local/s-1", "asker", "blocked", vec![], 1)]);
        let asks = decode_asks(&json!({"asks": [{"id": "ask-1", "session": "s-1", "status": "pending", "questions": [{"id": "q1", "question": "Go?", "options": [{"label": "Yes"}]}]}]}));
        let items = derive(&snap, &Evidence { asks, ..Evidence::default() });
        assert_eq!(items.iter().map(|i| i.source).collect::<Vec<_>>(), [NeedsYouSource::Ask]);
    }

    #[test]
    fn the_hub_reads_a_screen_once_per_report_and_drops_it_when_the_terminal_stops_waiting() {
        let mut snap = snapshot(vec![session("local/s-1", "a", "blocked", vec![terminal("t1", "blocked", Some("answer: Q? (a · b)"))], 7)]);
        let mut evidence = Evidence::default();
        let wanted = screens_to_read(&snap, &evidence);
        assert_eq!(wanted.len(), 1);
        evidence.screens.insert(wanted[0].0.clone(), ScreenReading::new(wanted[0].1.clone(), 1, String::new()));
        assert!(screens_to_read(&snap, &evidence).is_empty(), "the same report is not read twice");
        snap.sessions[0].terminals[0].report_msg = Some("answer: Next? (c · d)".into());
        assert_eq!(screens_to_read(&snap, &evidence).len(), 1, "a new question is read");
        snap.sessions[0].terminals[0].status = Some("working".into());
        prune(&snap, &mut evidence);
        assert!(evidence.screens.is_empty());
    }

    #[test]
    fn a_blocked_conversation_agent_is_read_whatever_else_the_session_holds_and_a_cached_row_is_left_alone() {
        let snap = snapshot(vec![
            chat_waiting("local/s-1", "claude", 3),
            Session {
                terminals: vec![terminal("t1", "blocked", None)],
                agents: vec![agent("claude", "terminal", "running", Some("blocked"), Some("t1")), agent("pi", "conversation", "running", Some("blocked"), None)],
                ..session("local/s-2", "mixed", "blocked", vec![], 3)
            },
            Session {
                agents: vec![agent("pi", "conversation", "running", Some("working"), None), agent("old", "conversation", "closed", Some("blocked"), None)],
                ..session("local/s-4", "quiet", "working", vec![], 3)
            },
            Session { stale: true, ..chat_waiting("nuc/s-3", "claude", 3) },
        ]);
        assert_eq!(conversations_to_read(&snap, &Evidence::default()), [("local/s-1".to_owned(), "claude".to_owned(), "3".to_owned()), ("local/s-2".to_owned(), "pi".to_owned(), "3".to_owned())]);
    }

    #[test]
    fn a_reading_is_kept_per_agent_and_dropped_when_that_agent_stops_waiting() {
        let mut snap = snapshot(vec![Session {
            agents: vec![agent("claude", "conversation", "running", Some("blocked"), None), agent("pi", "conversation", "running", Some("blocked"), None)],
            ..session("local/s-1", "two", "blocked", vec![], 7)
        }]);
        let mut evidence = Evidence::default();
        for (session, name, key) in conversations_to_read(&snap, &evidence) {
            evidence.requests.insert((session, name), Reading { key, turn: 0, value: Vec::new() });
        }
        assert!(conversations_to_read(&snap, &evidence).is_empty(), "each agent is read once per change of the session");
        snap.sessions[0].updated_ms = 8;
        assert_eq!(conversations_to_read(&snap, &evidence).len(), 2, "a change of the session reads both again");
        snap.sessions[0].agents[0].status = Some("working".into());
        prune(&snap, &mut evidence);
        assert_eq!(evidence.requests.keys().cloned().collect::<Vec<_>>(), [("local/s-1".to_owned(), "pi".to_owned())], "claude moved on, pi still waits");
        snap.sessions[0].agents[1].state = "closed".into();
        prune(&snap, &mut evidence);
        assert!(evidence.requests.is_empty());
    }

    #[test]
    fn two_blocked_conversation_agents_give_two_sets_of_items_and_each_answer_names_its_agent() {
        let snap = snapshot(vec![Session {
            agents: vec![agent("claude", "conversation", "running", Some("blocked"), None), agent("pi", "conversation", "running", Some("blocked"), None)],
            ..session("local/s-1", "api", "blocked", vec![], 7)
        }]);
        let mut evidence = Evidence::default();
        // Both conversations hold a request with the same id: ids are only unique within one conversation.
        evidence.requests.extend([requests("local/s-1", "claude", &json!({"items": [permission("r1", "rm -rf build")]})), requests("local/s-1", "pi", &json!({"items": [permission("r1", "ls")]}))]);
        let items = derive(&snap, &evidence);
        let mut ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["request:local/s-1:claude:r1", "request:local/s-1:pi:r1"]);
        for item in &items {
            let agent = item.agent.as_deref().unwrap();
            assert_eq!(item.title, format!("api \u{b7} {agent}"), "several agents: the item says which one it is about");
            assert_eq!(item.options[0].answer, Some(Answer::Permission { session: "local/s-1".into(), agent: agent.into(), request: "r1".into(), allow: true }));
            assert_eq!(item.question, if agent == "pi" { "Allow Bash: ls" } else { "Allow Bash: rm -rf build" });
        }
    }

    #[test]
    fn a_blocked_terminal_agent_does_not_hide_a_blocked_conversation_agent() {
        let snap = snapshot(vec![Session {
            agents: vec![
                agent("claude", "terminal", "running", Some("blocked"), Some("t1")),
                agent("pi", "conversation", "running", Some("blocked"), None),
                agent("old", "terminal", "closed", None, None),
            ],
            ..session("local/s-1", "api", "blocked", vec![terminal("t1", "blocked", Some("answer: Q? (a · b)"))], 7)
        }]);
        let mut evidence = Evidence::default();
        evidence.requests.extend([requests("local/s-1", "pi", &json!({"items": [permission("r9", "make")]}))]);
        let items = derive(&snap, &evidence);
        let mut found: Vec<(&str, Option<&str>, &str)> = items.iter().map(|i| (i.id.as_str(), i.agent.as_deref(), i.title.as_str())).collect();
        found.sort();
        assert_eq!(found, [("request:local/s-1:pi:r9", Some("pi"), "api \u{b7} pi"), ("terminal:t1", Some("claude"), "api \u{b7} claude")], "a closed agent is not counted");
    }

    #[test]
    fn a_session_with_one_agent_names_it_in_the_item_but_not_in_the_words() {
        let snap = snapshot(vec![Session {
            agents: vec![agent("claude", "terminal", "running", Some("blocked"), Some("t1")), agent("old", "terminal", "closed", None, None)],
            ..session("local/s-1", "api", "blocked", vec![terminal("t1", "blocked", None)], 1)
        }]);
        let item = &derive(&snap, &Evidence::default())[0];
        assert_eq!((item.title.as_str(), item.agent.as_deref(), item.id.as_str()), ("api", Some("claude"), "terminal:t1"));
        let asking = json!({"asks": [{"id": "ask-1", "machine": "local", "session": "local/s-1", "agent": "claude", "questions": [{"id": "q1", "question": "Q?", "options": [{"label": "A"}]}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"}]});
        let with_ask = derive(&snap, &Evidence { asks: decode_asks(&asking), ..Evidence::default() });
        let ask = with_ask.iter().find(|i| i.source == NeedsYouSource::Ask).unwrap();
        assert_eq!((ask.title.as_str(), ask.agent.as_deref()), ("api", Some("claude")));
    }

    #[test]
    fn an_ask_of_a_session_with_several_agents_says_which_agent_asks() {
        let snap = snapshot(vec![Session {
            agents: vec![agent("claude", "terminal", "running", None, Some("t1")), agent("pi", "conversation", "running", None, None)],
            ..session("local/s-1", "api", "idle", vec![terminal("t1", "idle", None)], 1)
        }]);
        let by_name = json!({"asks": [{"id": "ask-1", "machine": "local", "session": "local/s-1", "agent": "pi", "questions": [{"id": "q1", "question": "Q?", "options": [{"label": "A"}]}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"}]});
        let by_terminal = json!({"asks": [{"id": "ask-2", "machine": "local", "session": "local/s-1", "terminal": "t1", "questions": [{"id": "q1", "question": "Q?", "options": [{"label": "A"}]}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"}]});
        let titles = |asks: &Value| derive(&snap, &Evidence { asks: decode_asks(asks), ..Evidence::default() }).iter().map(|i| (i.title.clone(), i.agent.clone())).collect::<Vec<_>>();
        assert_eq!(titles(&by_name), [("api \u{b7} pi".to_owned(), Some("pi".to_owned()))]);
        assert_eq!(titles(&by_terminal), [("api \u{b7} claude".to_owned(), Some("claude".to_owned()))], "an older ask names its terminal only");
    }

    #[test]
    fn the_groups_put_the_hub_first_and_keep_each_machine_newest_first() {
        let item = |id: &str, machine: &str, at_ms: i64| NeedsYouItem {
            id: id.into(),
            source: NeedsYouSource::Ask,
            machine: machine.into(),
            session: None,
            title: String::new(),
            repo: String::new(),
            terminal: None,
            agent: None,
            question: String::new(),
            options: vec![],
            header: None,
            multi: false,
            other: false,
            at_ms,
            seen: None,
            round: 0,
            ask: None,
        };
        let groups = group_by_machine(vec![item("a", "box", 9), item("b", "local", 1), item("c", "box", 5), item("d", "air", 7), item("e", "local", 3)]);
        assert_eq!(
            groups.iter().map(|g| (g.machine.as_str(), g.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>())).collect::<Vec<_>>(),
            [("local", vec!["e", "b"]), ("air", vec!["d"]), ("box", vec!["a", "c"])]
        );
    }

    fn recorded(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/claude-ask/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn asking(report: &str, updated_ms: i64) -> Snapshot {
        snapshot(vec![session("local/s-1", "api", "blocked", vec![terminal("t1", "blocked", Some(report))], updated_ms)])
    }

    /// The items after the hub read these screens one after the other, each under the row it goes with.
    fn after(reads: &[(&Snapshot, &str)]) -> Vec<NeedsYouItem> {
        let mut evidence = Evidence::default();
        for (turn, (snap, text)) in reads.iter().enumerate() {
            let key = screen_key(snap, "t1").unwrap();
            keep_newer_screens(&mut evidence.screens, vec![("t1".into(), ScreenReading::new(key, turn as u64 + 1, (*text).to_owned()))]);
        }
        derive(reads.last().unwrap().0, &evidence)
    }

    #[test]
    fn an_answered_question_leaves_while_the_terminal_still_reports_it() {
        let (row, later) = (asking("answer: Which lands first? (a · b)", 7), asking("answer: Which lands first? (a · b)", 8));
        assert_eq!(after(&[(&row, &recorded("one"))]).len(), 1);
        assert_eq!(after(&[(&row, &recorded("one")), (&row, "● Working\n")]), [], "nor does the session's own blank item come back");
        assert_eq!(after(&[(&row, &recorded("one")), (&later, "● Working\n")]), [], "another change of the session is no new question");
        let next = asking("approve Bash: make", 9);
        assert_eq!(after(&[(&row, &recorded("one")), (&next, "● Working\n")])[0].question, "approve Bash: make", "a new report is");
    }

    #[test]
    fn a_question_the_terminal_is_too_short_for_still_waits_and_does_not_show_the_first_ones_words() {
        let row = asking("answer: Which lands first? (a · b)", 7);
        let short = "  +5 more options\n  enter to select · esc to cancel\n";
        assert_eq!(after(&[(&row, short)])[0].question, "Which lands first?");
        let items = after(&[(&row, &recorded("three-1-wide")), (&row, short)]);
        assert_eq!((items[0].question.as_str(), items[0].options.len()), ("Open the terminal to answer", 0));
    }

    #[test]
    fn a_menu_with_checkboxes_is_answered_whole_or_not_at_all() {
        let row = asking("answer: Checks? (a · b)", 7);
        let picked = after(&[(&row, &recorded("three-2-multi-picked-wide"))]).remove(0);
        assert!(picked.multi && !picked.other && picked.options.iter().all(|o| o.answer.is_none()));
        assert_eq!(picked.header.as_deref(), Some("type your own in the terminal"));
        assert_eq!(picked.options.iter().map(|o| o.picked).collect::<Vec<_>>(), [true, false, true]);
        let Some(Answer::Terminal { picks, text: None, .. }) = item_answer(picked.clone(), vec![0, 1], None) else { panic!() };
        assert_eq!(picks, ["UnittestsFast", "UItestsSlow"]);
        assert_eq!(item_answer(picked, vec![0], Some("mine".into())), None);
        let clipped = recorded("three-2-multi-wide").replace("       Next", "  +2 more options");
        let cut = after(&[(&row, &clipped)]).remove(0);
        assert_eq!((cut.multi, cut.header.as_deref()), (false, Some("+2 in the terminal")));
        assert_eq!(item_answer(cut, vec![0], None), None, "the phone does not see every checkbox");
    }

    #[test]
    fn a_menu_that_takes_typed_text_now_offers_no_option() {
        let row = asking("answer: Order? (a · b)", 7);
        let typing = after(&[(&row, &recorded("one-typing"))]).remove(0);
        assert!(!typing.other && typing.options.iter().all(|o| o.answer.is_none()));
        let open = after(&[(&row, &recorded("one"))]).remove(0);
        assert!(open.other);
        assert!(matches!(item_answer(open, vec![], Some(" Neither ".into())), Some(Answer::Terminal { picks, text: Some(text), .. }) if picks.is_empty() && text == "Neither"));
    }

    #[test]
    fn an_older_read_of_a_screen_does_not_bring_an_answered_question_back() {
        let row = asking("answer: Q? (a · b)", 7);
        let key = screen_key(&row, "t1").unwrap();
        let mut held = HashMap::from([("t1".to_owned(), ScreenReading { asked: true, ..ScreenReading::new(key.clone(), 5, "● Working\n".into()) })]);
        keep_newer_screens(&mut held, vec![("t1".into(), ScreenReading::new(key, 4, recorded("one")))]);
        assert_eq!(derive(&row, &Evidence { screens: held, ..Evidence::default() }), []);
    }
}
