//! What needs the person, from every source the daemon exposes, as the Needs you tab and the Sessions chip show it. Pure: the
//! hub reads the evidence (asks, notifications, terminal screens, conversation requests) and this module turns it into items.
//!
//! Sources, as the design lists them:
//! - a terminal agent that is blocked (its report, and the menu on its screen when it draws one: one tap sends the digit),
//! - a conversation session's pending question or permission request (`conversation.show`, answered with `conversation.answer`),
//! - a `ktrl ask` question (`ask.list`, answered with `ask.answer`),
//! - a plugin approval, which the daemon only sees as an unread notification: shown, never answered.
//!
//! Every blocked session gets at least one item, so the Sessions "Needs you" chip and this list always agree.

use crate::model::{LooseTerminal, Session, SessionAgent, SessionTerminal, Snapshot, parse_rfc3339_ms};
use crate::terminal_question::{self, TerminalQuestion};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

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

/// What one tap on an option does, one variant per op that takes the answer. Swift passes it back to `Hub::answer` untouched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, uniffi::Enum)]
pub enum Answer {
    /// `ask.answer`.
    Ask { id: String, options: Vec<String> },
    /// `conversation.answer` with allow, to the agent whose conversation holds the request.
    Permission { session: String, agent: String, request: String, allow: bool },
    /// `conversation.answer` with answers by question id, to the agent whose conversation holds the request.
    Question { session: String, agent: String, request: String, answers: HashMap<String, Vec<String>> },
    /// `terminal.keys` with one digit.
    TerminalDigit { terminal: String, digit: u8 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct NeedsYouOption {
    pub label: String,
    pub detail: Option<String>,
    /// None when the phone cannot answer it (several questions, a multi-pick, a menu the screen did not show): the row offers
    /// to open the session instead.
    pub answer: Option<Answer>,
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
    /// A `ktrl ask` tag shown before the question.
    pub header: Option<String>,
    /// The ask takes several picks, answered together with `ask_answer`.
    pub multi: bool,
    /// The ask takes a typed answer of the person's own.
    pub other: bool,
    pub at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct NeedsYouGroup {
    pub machine: String,
    pub items: Vec<NeedsYouItem>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct AskOption {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Ask {
    pub id: String,
    pub machine: String,
    pub session: Option<String>,
    /// The agent that asks, by its name in the session.
    pub agent: Option<String>,
    pub terminal: Option<String>,
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<AskOption>,
    pub multi: bool,
    pub other: bool,
    /// How many questions the ask holds. The fields above are its first.
    pub questions: usize,
    pub at_ms: i64,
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
    pub request: String,
    pub kind: RequestKind,
    pub at_ms: Option<i64>,
}

/// What the hub has read, kept between snapshots.
#[derive(Clone, Debug, Default)]
pub struct Evidence {
    pub asks: Vec<Ask>,
    pub approvals: Vec<Approval>,
    /// A blocked terminal's visible text by address, with the key it was read under.
    pub screens: HashMap<String, Reading<Option<String>>>,
    /// A blocked conversation agent's pending requests by session id and agent name.
    pub requests: HashMap<(String, String), Reading<Vec<ConversationRequest>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading<T> {
    /// What the reading was taken under: when it changes, read again.
    pub key: String,
    pub value: T,
}

fn is_needing(status: Option<&str>) -> bool {
    matches!(status, Some("blocked" | "error"))
}

fn terminal_key(terminal: &SessionTerminal, session: &Session) -> String {
    format!("{}|{}|{}", terminal.report_msg.as_deref().unwrap_or_default(), terminal.report_kind.as_deref().unwrap_or_default(), session.updated_ms)
}

/// The blocked terminals whose screens are out of date: address and the key to read them under. Sessions of a machine that
/// is offline are the hub's last copy and are left alone.
pub fn screens_to_read(snapshot: &Snapshot, evidence: &Evidence) -> Vec<(String, String)> {
    let sessions =
        snapshot.sessions.iter().filter(|s| !s.stale).flat_map(|s| s.terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")).map(move |t| (t.address.clone(), terminal_key(t, s))));
    let loose = snapshot.loose_terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")).map(|t| (t.address.clone(), String::new()));
    sessions.chain(loose).filter(|(address, key)| evidence.screens.get(address).is_none_or(|r| &r.key != key)).collect()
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
    for ask in &evidence.asks {
        items.push(ask_item(ask, snapshot));
    }
    for session in snapshot.sessions.iter().filter(|s| !s.stale && is_needing(s.status.as_deref())) {
        let before = items.len();
        session_items(session, evidence, &mut items);
        let asked = evidence.asks.iter().any(|a| session_matches(session, a));
        if items.len() == before && !asked {
            items.push(fallback_item(session));
        }
    }
    for terminal in snapshot.loose_terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")) {
        items.push(loose_item(terminal, evidence));
    }
    for approval in &evidence.approvals {
        items.push(approval_item(approval));
    }
    items.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.id.cmp(&b.id)));
    items
}

/// The `ask.answer` call for the picks (indexes into the item's options) and the typed text of a `ktrl ask` item. None when the item
/// is no ask, nothing is given, a pick is out of range, typed text is not allowed, or a single-pick ask gets more than one answer:
/// the daemon would refuse each of those, so the phone does not send them.
#[uniffi::export]
pub fn ask_answer(item: NeedsYouItem, picks: Vec<u32>, text: Option<String>) -> Option<Answer> {
    let id = item.id.strip_prefix("ask:").filter(|_| item.source == NeedsYouSource::Ask)?;
    let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if (text.is_some() && !item.other) || picks.len() + usize::from(text.is_some()) == 0 || (!item.multi && picks.len() + usize::from(text.is_some()) > 1) {
        return None;
    }
    // An ask of several questions is answered on the desktop: its one-pick options carry no answer.
    if !item.multi && picks.iter().any(|&i| item.options.get(i as usize).is_some_and(|o| o.answer.is_none())) {
        return None;
    }
    let mut options: Vec<String> = picks.iter().map(|&i| item.options.get(i as usize).map(|o| o.label.clone())).collect::<Option<_>>()?;
    options.extend(text);
    Some(Answer::Ask { id: id.to_owned(), options })
}

/// The items that belong inside one session's own screen. `chat_agent` is the agent whose conversation is on screen: its own requests
/// are left out, because the chat docks them from its own view. Another agent's request stays, since nothing else on that screen says
/// the agent waits.
#[uniffi::export]
pub fn session_needs(items: Vec<NeedsYouItem>, session: String, chat_agent: Option<String>) -> Vec<NeedsYouItem> {
    items
        .into_iter()
        .filter(|item| item.session.as_deref() == Some(session.as_str()))
        .filter(|item| match item.source {
            NeedsYouSource::Ask | NeedsYouSource::TerminalQuestion => true,
            NeedsYouSource::ConversationQuestion | NeedsYouSource::Permission => item.agent.is_none() || item.agent != chat_agent,
            NeedsYouSource::PluginApproval | NeedsYouSource::Blocked => false,
        })
        .collect()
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

fn ask_item(ask: &Ask, snapshot: &Snapshot) -> NeedsYouItem {
    let session = snapshot.sessions.iter().find(|s| session_matches(s, ask));
    let agent = ask.agent.clone().or_else(|| {
        let address = ask.terminal.as_deref()?;
        let session = session?;
        session.terminals.iter().find(|t| t.address == address).and_then(|t| agent_of_terminal(session, t))
    });
    // One tap answers one question, so an ask of several lists its first question's words and opens the session.
    let several = ask.questions > 1;
    let one_pick = !ask.multi && !several;
    let options = ask
        .options
        .iter()
        .map(|o| NeedsYouOption { label: o.label.clone(), detail: o.description.clone(), answer: one_pick.then(|| Answer::Ask { id: ask.id.clone(), options: vec![o.label.clone()] }) })
        .collect();
    NeedsYouItem {
        id: format!("ask:{}", ask.id),
        source: NeedsYouSource::Ask,
        machine: ask.machine.clone(),
        session: session.map(|s| s.id.clone()),
        title: session.map(|s| titled(s, agent.as_deref())).or_else(|| ask.header.clone()).unwrap_or_else(|| "Question".into()),
        repo: session.map(|s| s.repo.clone()).unwrap_or_default(),
        terminal: ask.terminal.clone(),
        agent,
        question: ask.question.clone(),
        options,
        header: if several { Some(format!("{} questions", ask.questions)) } else { ask.header.clone() },
        multi: ask.multi && !several,
        other: ask.other && !several,
        at_ms: ask.at_ms,
    }
}

/// What each blocked terminal and each blocked conversation agent of the session waits on. Each agent counts for itself: a blocked terminal
/// does not hide a blocked conversation beside it.
fn session_items(session: &Session, evidence: &Evidence, items: &mut Vec<NeedsYouItem>) {
    for terminal in session.terminals.iter().filter(|t| t.status.as_deref() == Some("blocked")) {
        let screen = evidence.screens.get(&terminal.address).and_then(|r| r.value.as_deref());
        items.push(terminal_item(session, terminal, screen));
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

fn terminal_item(session: &Session, terminal: &SessionTerminal, screen: Option<&str>) -> NeedsYouItem {
    let (question, options) = terminal_menu(&terminal.address, terminal.report_msg.as_deref(), screen);
    let agent = agent_of_terminal(session, terminal);
    NeedsYouItem {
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
        header: None,
        multi: false,
        other: false,
        at_ms: session.updated_ms,
    }
}

fn loose_item(terminal: &LooseTerminal, evidence: &Evidence) -> NeedsYouItem {
    let screen = evidence.screens.get(&terminal.address).and_then(|r| r.value.as_deref());
    let (question, options) = terminal_menu(&terminal.address, None, screen);
    NeedsYouItem {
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
        header: None,
        multi: false,
        other: false,
        at_ms: 0,
    }
}

/// The question and tappable options of a blocked terminal: the menu on its screen, else the words of its report with no
/// option the phone could press blindly.
fn terminal_menu(address: &str, report: Option<&str>, screen: Option<&str>) -> (String, Vec<NeedsYouOption>) {
    if let Some(TerminalQuestion { question, options }) = screen.and_then(terminal_question::parse_screen) {
        let options = options.into_iter().map(|o| NeedsYouOption { label: o.label, detail: o.detail, answer: Some(Answer::TerminalDigit { terminal: address.to_owned(), digit: o.digit }) }).collect();
        return (question, options);
    }
    match report.and_then(terminal_question::parse_report) {
        Some((question, labels)) => (question, labels.into_iter().map(|label| NeedsYouOption { label, detail: None, answer: None }).collect()),
        None => (report.filter(|r| !r.is_empty()).map_or_else(|| "Waiting for you".to_owned(), str::to_owned), Vec::new()),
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
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn options_of(value: &Value) -> Vec<AskOption> {
    value["options"].as_array().into_iter().flatten().map(|o| AskOption { label: text(&o["label"]), description: o["description"].as_str().filter(|d| !d.is_empty()).map(str::to_owned) }).collect()
}

/// The pending asks of an `ask.list` reply.
pub fn decode_asks(reply: &Value) -> Vec<Ask> {
    reply["asks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["status"].as_str().is_none_or(|s| s == "pending"))
        .map(|a| Ask {
            id: text(&a["id"]),
            machine: a["machine"].as_str().unwrap_or("local").to_owned(),
            session: a["session"].as_str().map(str::to_owned),
            agent: a["agent"].as_str().filter(|n| !n.is_empty()).map(str::to_owned),
            terminal: a["terminal"].as_str().map(str::to_owned),
            header: a["header"].as_str().filter(|h| !h.is_empty()).map(str::to_owned),
            question: text(&a["question"]),
            options: options_of(a),
            multi: a["multi"] == true,
            other: a["other"] == true,
            questions: a["questions"].as_array().map_or(1, Vec::len).max(1),
            at_ms: a["created_at"].as_str().and_then(parse_rfc3339_ms).unwrap_or(0),
        })
        .collect()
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
                                options: options_of(q),
                                multi: q["multiSelect"] == true,
                            })
                            .collect(),
                    )
                }
                _ => RequestKind::Permission { summary: ["command", "file_path", "description", "path"].iter().find_map(|k| tool["input"][k].as_str()).unwrap_or_default().to_owned(), tool: name },
            };
            Some(ConversationRequest { request, kind, at_ms: item["started_at"].as_i64() })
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
        ((session.to_owned(), name.to_owned()), Reading { key: "1".into(), value: decode_requests(reply) })
    }

    fn permission(request: &str, command: &str) -> Value {
        json!({"id": "i", "kind": "tool", "started_at": 8_500, "tool": {"name": "Bash", "status": "asking", "request": request, "input": {"command": command}}})
    }

    fn screen(text: &str) -> Reading<Option<String>> {
        Reading { key: String::new(), value: Some(text.to_owned()) }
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
        evidence.screens.insert("box/t7".into(), screen(MENU));
        let items = derive(&snap, &evidence);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!((item.id.as_str(), item.source, item.machine.as_str(), item.title.as_str(), item.repo.as_str()), ("terminal:box/t7", NeedsYouSource::TerminalQuestion, "box", "review", "acme/api"));
        assert_eq!(item.question, "Which lands first: PR #88 or the catalog?");
        assert_eq!(item.options[1].answer, Some(Answer::TerminalDigit { terminal: "box/t7".into(), digit: 2 }));
        assert_eq!(item.terminal.as_deref(), Some("box/t7"));
    }

    #[test]
    fn without_a_menu_on_screen_the_report_gives_words_and_no_blind_keys() {
        let snap = snapshot(vec![session("local/s-1", "a", "blocked", vec![terminal("t1", "blocked", Some("answer: Tabs or spaces? (Tabs · Spaces)"))], 1)]);
        let mut evidence = Evidence::default();
        evidence.screens.insert("t1".into(), Reading { key: String::new(), value: None });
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
        evidence.requests.insert(("local/s-3".into(), "claude".into()), Reading { key: "9000".into(), value: decode_requests(&reply) });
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
            {"id": "box/ask-1", "machine": "box", "session": "s-9", "question": "Ship it?", "options": [{"label": "Yes"}, {"label": "No", "description": "wait"}], "status": "pending", "created_at": "2026-12-11T09:41:00Z", "multi": false},
            {"id": "ask-2", "machine": "local", "question": "Old", "options": [], "status": "answered", "created_at": "2026-12-11T09:00:00Z"},
            {"id": "ask-3", "machine": "local", "question": "Pick some", "options": [{"label": "a"}], "status": "pending", "multi": true, "created_at": "2026-12-11T09:42:00Z"}]});
        let asks = decode_asks(&reply);
        assert_eq!(asks.len(), 2, "an answered ask is not pending");
        let snap = snapshot(vec![session("box/s-9", "deploy", "idle", vec![], 1)]);
        let items = derive(&snap, &Evidence { asks, ..Evidence::default() });
        assert_eq!(items[0].id, "ask:ask-3", "newest first");
        assert!(items[0].options[0].answer.is_none(), "a multi-pick ask is answered on the desktop");
        let ship = &items[1];
        assert_eq!((ship.machine.as_str(), ship.session.as_deref(), ship.title.as_str()), ("box", Some("box/s-9"), "deploy"));
        assert_eq!(ship.options[1].answer, Some(Answer::Ask { id: "box/ask-1".into(), options: vec!["No".into()] }));
    }

    #[test]
    fn the_ask_list_reply_of_ktrl_0_1_290_becomes_one_item() {
        let reply = json!({"asks": [{"id": "local/ask-pymnguol", "machine": "local", "session": "local/s-imafz9qr", "question": "Test from the orchestrator: did this question card reach your phone?",
            "header": "Test", "options": [{"label": "Yes, it shows", "description": "The card arrived and answering works"}, {"label": "Shows, but looks off", "description": "It arrived"}],
            "other": true, "status": "pending", "created_at": "2026-12-12T18:37:31.780418000Z"}],
            "machines": [{"name": "local", "state": "connected"}]});
        let asks = decode_asks(&reply);
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].at_ms, 1_797_100_651_780);
        let items = derive(&snapshot(vec![]), &Evidence { asks, ..Evidence::default() });
        assert_eq!(items.len(), 1, "an ask whose session is not in the snapshot still shows");
        let item = &items[0];
        assert_eq!((item.id.as_str(), item.machine.as_str(), item.session.as_deref(), item.title.as_str()), ("ask:local/ask-pymnguol", "local", None, "Test"));
        assert_eq!(item.options[0].answer, Some(Answer::Ask { id: "local/ask-pymnguol".into(), options: vec!["Yes, it shows".into()] }));
    }

    fn ask_item_of(extra: Value) -> NeedsYouItem {
        let mut ask = json!({"id": "local/ask-1", "machine": "local", "question": "Pick?", "header": "Test", "options": [{"label": "A"}, {"label": "B"}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"});
        ask.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        derive(&snapshot(vec![]), &Evidence { asks: decode_asks(&json!({"asks": [ask]})), ..Evidence::default() }).remove(0)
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
        let item = ask_item_of(json!({"other": true, "questions": questions}));
        assert_eq!((item.question.as_str(), item.header.as_deref(), item.multi, item.other), ("Pick?", Some("2 questions"), false, false));
        assert!(item.options.iter().all(|o| o.answer.is_none()), "one tap would answer one question of two");
        assert_eq!(ask_answer(item.clone(), vec![0], None), None);
        assert_eq!(ask_answer(item, vec![], Some("mine".into())), None);
        let one = ask_item_of(json!({"questions": [{"id": "q1", "question": "Pick?", "header": "Test", "options": [{"label": "A"}, {"label": "B"}], "other": false}]}));
        assert_eq!(one.header.as_deref(), Some("Test"));
        assert_eq!(one.options[1].answer, Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["B".into()] }), "an ask of one question is unchanged");
    }

    #[test]
    fn ask_answer_builds_picks_and_typed_text_and_refuses_what_the_daemon_would() {
        let single = ask_item_of(json!({"other": true}));
        let said = |item: &NeedsYouItem, picks: Vec<u32>, text: Option<&str>| ask_answer(item.clone(), picks, text.map(str::to_owned));
        assert_eq!(said(&single, vec![1], None), Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["B".into()] }));
        assert_eq!(said(&single, vec![], Some("  my own  ")), Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["my own".into()] }));
        assert_eq!(said(&single, vec![0], Some("and more")), None, "a single pick takes one answer");
        assert_eq!(said(&single, vec![], Some("   ")), None);
        assert_eq!(said(&single, vec![5], None), None);
        let closed = ask_item_of(json!({}));
        assert_eq!(said(&closed, vec![], Some("text")), None, "an ask with other false refuses typed text");
        let multi = ask_item_of(json!({"multi": true, "other": true}));
        assert_eq!(said(&multi, vec![0, 1], Some("x")), Some(Answer::Ask { id: "local/ask-1".into(), options: vec!["A".into(), "B".into(), "x".into()] }));
        assert_eq!(ask_answer(NeedsYouItem { source: NeedsYouSource::TerminalQuestion, ..single }, vec![0], None), None);
    }

    #[test]
    fn a_session_screen_gets_its_asks_and_terminal_menus_and_the_requests_of_agents_whose_chat_is_not_shown() {
        let ask = json!({"asks": [{"id": "ask-1", "machine": "local", "session": "local/s-1", "question": "Q?", "options": [{"label": "A"}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"},
            {"id": "ask-2", "machine": "local", "session": "local/s-2", "question": "Other?", "options": [{"label": "B"}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"}]});
        let snap = snapshot(vec![chat_waiting("local/s-1", "claude", 5), session("local/s-2", "two", "idle", vec![], 5)]);
        let mut evidence = Evidence { asks: decode_asks(&ask), ..Evidence::default() };
        let request = json!({"items": [{"tool": {"status": "asking", "request": "r1", "name": "AskUserQuestion", "input": {"questions": [{"question": "Which?", "options": [{"label": "X"}]}]}}}]});
        evidence.requests.extend([requests("local/s-1", "claude", &request)]);
        let items = derive(&snap, &evidence);
        assert_eq!(items.len(), 3);
        let on_screen = |agent: Option<&str>| session_needs(items.clone(), "local/s-1".into(), agent.map(str::to_owned)).into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(on_screen(Some("claude")), ["ask:ask-1"], "the chat docks its own agent's request");
        for other in [Some("pi"), None] {
            let shown = on_screen(other);
            assert_eq!(shown.len(), 2, "{shown:?}");
            assert!(shown.contains(&"request:local/s-1:claude:r1".to_owned()), "{shown:?}");
        }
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
                LooseTerminal { address: "box/t9".into(), name: "bash build.sh".into(), machine: "box".into(), status: Some("blocked".into()) },
                LooseTerminal { address: "t2".into(), name: "htop".into(), machine: "local".into(), status: Some("live".into()) },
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
            (1, "bash build.sh", None, Some(Answer::TerminalDigit { terminal: "box/t9".into(), digit: 1 }))
        );
    }

    #[test]
    fn a_session_with_an_ask_does_not_also_get_a_blank_blocked_item() {
        let snap = snapshot(vec![session("local/s-1", "asker", "blocked", vec![], 1)]);
        let asks = vec![Ask {
            id: "ask-1".into(),
            machine: "local".into(),
            session: Some("s-1".into()),
            question: "Go?".into(),
            options: vec![AskOption { label: "Yes".into(), description: None }],
            ..Ask::default()
        }];
        let items = derive(&snap, &Evidence { asks, ..Evidence::default() });
        assert_eq!(items.iter().map(|i| i.source).collect::<Vec<_>>(), [NeedsYouSource::Ask]);
    }

    #[test]
    fn the_hub_reads_a_screen_once_per_report_and_drops_it_when_the_terminal_stops_waiting() {
        let mut snap = snapshot(vec![session("local/s-1", "a", "blocked", vec![terminal("t1", "blocked", Some("answer: Q? (a · b)"))], 7)]);
        let mut evidence = Evidence::default();
        let wanted = screens_to_read(&snap, &evidence);
        assert_eq!(wanted.len(), 1);
        evidence.screens.insert(wanted[0].0.clone(), Reading { key: wanted[0].1.clone(), value: None });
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
            evidence.requests.insert((session, name), Reading { key, value: Vec::new() });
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
        let asking = json!({"asks": [{"id": "ask-1", "machine": "local", "session": "local/s-1", "agent": "claude", "question": "Q?", "options": [{"label": "A"}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"}]});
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
        let by_name = json!({"asks": [{"id": "ask-1", "machine": "local", "session": "local/s-1", "agent": "pi", "question": "Q?", "options": [{"label": "A"}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"}]});
        let by_terminal = json!({"asks": [{"id": "ask-2", "machine": "local", "session": "local/s-1", "terminal": "t1", "question": "Q?", "options": [{"label": "A"}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"}]});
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
        };
        let groups = group_by_machine(vec![item("a", "box", 9), item("b", "local", 1), item("c", "box", 5), item("d", "air", 7), item("e", "local", 3)]);
        assert_eq!(
            groups.iter().map(|g| (g.machine.as_str(), g.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>())).collect::<Vec<_>>(),
            [("local", vec!["e", "b"]), ("air", vec!["d"]), ("box", vec!["a", "c"])]
        );
    }
}
