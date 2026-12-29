//! What waits for the person, in one order: first what holds up an agent or a guest, then the questions whose agent went on.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};

use super::{Session, blocked_agents};
use crate::daemon;
use crate::open_requests::OpenRequests;
use crate::sessions::agents;
use crate::sharing::Shares;
use crate::sharing::proposals::{Card, revealed, with_shell_note};
use crate::sharing::state::Share;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A `ktrl ask` record, answered on its card.
    Ask(Value),
    /// A question tool of the agent's own in a conversation, answered on the same card with `conversation.answer`.
    Question { request: String, tool: Value },
    /// A tool call in a conversation that needs a yes.
    Permission { request: String, words: String },
    /// Something only the agent's own view can answer: a terminal's prompt, or a plan to read.
    Elsewhere { words: Option<String> },
    Guest {
        share: String,
        guest: u8,
        words: String,
        /// The words both sides see, so the host can tell who asks.
        check: String,
    },
    /// A message a guest suggests. The digest an answer sends is the one of the text on this card.
    Message(Box<Card>),
    /// A diff file held back from guests. The yes is given in the share's People pane, which warns first.
    HeldFile { share: String, path: String, why: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Stable while the item waits.
    pub key: String,
    pub kind: Kind,
    /// Who waits: the session's name, or the guest's.
    pub name: String,
    pub agent: Option<String>,
    pub machine: String,
    /// Since when, in Unix milliseconds.
    pub at: Option<i64>,
    /// Whether it holds somebody up.
    pub blocking: bool,
    pub session: Session,
    /// `nav.go`'s arguments, for an open session.
    pub target: Value,
    /// Its machine did not answer, so this is what it said before.
    pub unreachable: bool,
}

impl Item {
    pub fn has_card(&self) -> bool {
        matches!(self.kind, Kind::Ask(_) | Kind::Question { .. })
    }

    /// What the item says on one row.
    pub fn words(&self) -> String {
        let question = |questions: Vec<crate::question_card::Question>| questions.first().map(|q| one_line(&q.question)).unwrap_or_default();
        match &self.kind {
            Kind::Ask(ask) => question(crate::question_card::from_ask_record(ask)),
            Kind::Question { tool, .. } => question(crate::question_card::from_agent_tool(tool)),
            Kind::Permission { words, .. } | Kind::Guest { words, .. } => words.clone(),
            Kind::Message(card) => card.title(),
            Kind::HeldFile { path, .. } => format!("Held back from guests: {path}"),
            Kind::Elsewhere { words } => words.clone().unwrap_or_else(|| "Waits for an answer in its own view".to_owned()),
        }
    }

    fn rank(&self) -> u8 {
        match self.kind {
            _ if !self.blocking => 6,
            Kind::Ask(_) | Kind::Question { .. } => 0,
            Kind::Permission { .. } => 1,
            Kind::Elsewhere { .. } => 2,
            Kind::Guest { .. } => 3,
            Kind::Message(_) => 4,
            Kind::HeldFile { .. } => 5,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    pub items: Vec<Item>,
}

/// What the list is made of, read under one lock.
pub struct Sources<'a> {
    pub asks: Vec<Value>,
    pub sessions: &'a BTreeMap<String, Value>,
    pub requests: &'a OpenRequests,
    pub shares: &'a Shares,
    pub unreachable: &'a [(String, String)],
    /// How many finished shell commands of a conversation go to its agent ahead of the next message.
    pub shell_waiting: &'a dyn Fn(&str, &str) -> u64,
}

impl List {
    /// `current` says whether a machine's session list is its own word.
    pub fn build(from: Sources, current: impl Fn(&str) -> bool) -> List {
        let mut items: Vec<Item> = from.asks.iter().filter_map(|ask| ask_item(ask, &from, &current)).collect();
        // An agent that went on after its ask can wait on something else.
        let held: HashSet<(String, String)> = from.asks.iter().filter(|ask| blocks(ask)).filter_map(|ask| asker(ask, from.sessions)).collect();
        for (session, item) in from.sessions.iter().filter(|(_, item)| item["state"] != "stopped") {
            for (agent, words) in blocked_agents(item) {
                agent_items(session, item, &agent, words, &held, &from, &mut items);
            }
        }
        for (share, guest) in from.shares.requesting() {
            let id = share.qualified_id();
            let (name, check) = (guest.shown_name(), guest.shown_words());
            let mut item = share_item(share, format!("guest/{id}/{}", guest.id), None, Kind::Guest { share: id, guest: guest.id, words: String::new(), check }, &from);
            if let Kind::Guest { words, .. } = &mut item.kind {
                *words = format!("{name} wants to join {} as {}", item.name, guest.role.label());
            }
            items.push(Item { name, agent: None, ..item });
        }
        for (share, card) in from.shares.messages_to_answer() {
            let shell = (from.shell_waiting)(&share.session, &share.agent);
            for card in with_shell_note(vec![card], shell) {
                items.push(share_item(share, format!("message/{}", card.key), Some(card.at as i64), Kind::Message(Box::new(card)), &from));
            }
        }
        for (share, file) in from.shares.files_to_show() {
            let id = share.qualified_id();
            let kind = Kind::HeldFile { share: id.clone(), path: revealed(&file.path).replace('\n', "\\u{000A}"), why: file.why.clone() };
            items.push(share_item(share, format!("held/{id}/{}", file.path), None, kind, &from));
        }
        items.sort_by(|a, b| (a.rank(), a.at, &a.key).cmp(&(b.rank(), b.at, &b.key)));
        List { items }
    }

    /// Everything the person still owes an answer, whatever the notification settings let through.
    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn blocking(&self) -> usize {
        self.items.iter().filter(|item| item.blocking).count()
    }

    pub fn spans_machines(&self) -> bool {
        self.items.iter().any(|item| item.machine != self.items[0].machine)
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn one_line(words: &str) -> String {
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn blocks(ask: &Value) -> bool {
    ask["nonblocking"] != true
}

fn is_silent(from: &Sources, machine: &str) -> bool {
    from.unreachable.iter().any(|(silent, _)| silent == machine)
}

/// The agent that asked. An ask that names none is taken as the one the session's row opens.
fn asker(ask: &Value, sessions: &BTreeMap<String, Value>) -> Option<(String, String)> {
    let session = text(&ask["session"])?;
    let agent = text(&ask["agent"]).or_else(|| sessions.get(&session).and_then(agents::last_active))?;
    Some((session, agent))
}

fn ask_item(ask: &Value, from: &Sources, current: &impl Fn(&str) -> bool) -> Option<Item> {
    let id = text(&ask["id"])?;
    let machine = daemon::machine_of(ask).to_owned();
    let session_id = text(&ask["session"]);
    let item = session_id.as_ref().and_then(|s| from.sessions.get(s));
    let agent = text(&ask["agent"]);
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
    Some(Item {
        key: id,
        name,
        agent,
        at: ask["created_at"].as_str().and_then(crate::ui::time::unix_millis),
        blocking: blocks(ask),
        session,
        target,
        unreachable: is_silent(from, &machine),
        machine,
        kind: Kind::Ask(ask.clone()),
    })
}

/// Something a share asks of the host, under the name of the session it shares.
fn share_item(share: &Share, key: String, at: Option<i64>, kind: Kind, from: &Sources) -> Item {
    let machine = daemon::machine_of(&json!({ "machine": share.machine })).to_owned();
    let session = from.sessions.get(&share.session);
    let name = session.and_then(|item| item["name"].as_str()).map(one_line);
    Item {
        key,
        kind,
        at,
        agent: name.is_some().then(|| share.agent.clone()),
        name: name.unwrap_or_else(|| share.agent.clone()),
        blocking: true,
        session: if session.is_some() { Session::Open } else { Session::Unlisted },
        target: json!({ "session": share.session, "agent": share.agent }),
        unreachable: is_silent(from, &machine),
        machine,
    }
}

fn agent_items(session: &str, item: &Value, agent: &str, words: Option<String>, held: &HashSet<(String, String)>, from: &Sources, items: &mut Vec<Item>) {
    let machine = daemon::machine_of(item).to_owned();
    let row = |key: String, at: Option<i64>, kind: Kind| Item {
        key,
        kind,
        at,
        name: text(&item["name"]).unwrap_or_else(|| session.to_owned()),
        agent: Some(agent.to_owned()),
        blocking: true,
        session: Session::Open,
        target: json!({ "session": session, "agent": agent }),
        unreachable: is_silent(from, &machine) || item["stale"] == true,
        machine: machine.clone(),
    };
    let open = from.requests.of(session, agent);
    for asked in open {
        let Some(request) = asked["tool"]["request"].as_str() else { continue };
        items.push(row(format!("request/{session}/{agent}/{request}"), asked["started_at"].as_i64(), request_kind(request, &asked["tool"])));
    }
    if open.is_empty() && !held.contains(&(session.to_owned(), agent.to_owned())) {
        items.push(row(format!("agent/{session}/{agent}"), None, Kind::Elsewhere { words: words.as_deref().map(one_line) }));
    }
}

fn request_kind(request: &str, tool: &Value) -> Kind {
    if !crate::question_card::from_agent_tool(tool).is_empty() {
        return Kind::Question { request: request.to_owned(), tool: tool.clone() };
    }
    if tool["name"] == "ExitPlanMode" {
        return Kind::Elsewhere { words: Some("Wants you to read its plan".to_owned()) };
    }
    let input = |field: &str| tool["input"][field].as_str().map(one_line).filter(|words| !words.is_empty());
    let name = tool["name"].as_str().unwrap_or("a tool");
    let words = match (input("command"), input("file_path").or_else(|| input("path"))) {
        (Some(command), _) => format!("Wants to run: {command}"),
        (None, Some(path)) => format!("Wants to use {name}: {path}"),
        // The row has an Allow button, so it says what the call gets.
        (None, None) => match tool["input"].as_object().filter(|input| !input.is_empty()) {
            Some(_) => format!("Wants to use {name}: {}", tool["input"]),
            None => format!("Wants to use {name}"),
        },
    };
    Kind::Permission { request: request.to_owned(), words }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(id: &str, session: &str, agent: &str, second: u32, nonblocking: bool) -> Value {
        json!({ "id": id, "session": session, "agent": agent, "nonblocking": nonblocking, "created_at": format!("2026-12-29T10:00:{second:02}.000000000Z"), "questions": [{ "id": "q1", "question": "Which store?", "options": [] }] })
    }

    fn session(agents: &[(&str, &str, &str)]) -> Value {
        let agents: Vec<Value> = agents.iter().map(|(name, view, status)| json!({ "name": name, "view": view, "status": status, "state": "running" })).collect();
        json!({ "id": "s-1", "name": "recipe-tags", "state": "active", "agents": agents })
    }

    fn requests(agent: &str, tools: &[Value]) -> OpenRequests {
        let mut open = OpenRequests::default();
        let items: Vec<Value> = tools.iter().enumerate().map(|(n, tool)| json!({ "id": format!("i{n}"), "started_at": n, "tool": tool })).collect();
        open.apply(&("s-1".into(), agent.into()), "conversation.changed", &json!({ "items": items }));
        open
    }

    fn tool(name: &str, request: &str, input: Value) -> Value {
        json!({ "name": name, "status": "asking", "request": request, "input": input })
    }

    fn list(asks: Vec<Value>, item: Value, requests: &OpenRequests, shares: &Shares) -> List {
        let sessions = BTreeMap::from([("s-1".to_owned(), item)]);
        List::build(Sources { asks, sessions: &sessions, requests, shares, unreachable: &[], shell_waiting: &|_, agent| u64::from(agent == "claude") }, |_| true)
    }

    fn keys(list: &List) -> Vec<&str> {
        list.items.iter().map(|item| item.key.as_str()).collect()
    }

    #[test]
    fn what_holds_somebody_up_comes_first_and_every_item_counts() {
        let open =
            requests("claude", &[tool("Bash", "r1", json!({ "command": "cargo test\n  --all" })), tool("AskUserQuestion", "r2", json!({ "questions": [{ "question": "Which?", "options": [] }] }))]);
        let mut shares = Shares::default();
        shares
            .apply(&json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "live", "guests": [{ "id": 2, "name": "Sam", "state": "requesting", "role": "viewer" }] }));
        let item = session(&[("claude", "conversation", "blocked"), ("codex", "terminal", "blocked"), ("pi", "terminal", "idle")]);
        let asks = vec![ask("later", "s-1", "pi", 1, true), ask("newer", "s-1", "pi", 9, false), ask("older", "s-1", "pi", 5, false)];
        let list = list(asks, item, &open, &shares);
        assert_eq!(keys(&list), ["request/s-1/claude/r2", "older", "newer", "request/s-1/claude/r1", "agent/s-1/codex", "guest/local/sh-1/2", "later"]);
        assert_eq!((list.count(), list.blocking()), (7, 6));
        assert_eq!(list.items[3].kind, Kind::Permission { request: "r1".into(), words: "Wants to run: cargo test --all".into() });
        assert_eq!(list.items[5].name, "Sam");
        assert!(matches!(&list.items[5].kind, Kind::Guest { words, .. } if words == "Sam wants to join recipe-tags as Viewer"));
    }

    #[test]
    fn a_shares_messages_and_held_files_come_after_its_join_requests() {
        let mut shares = Shares::default();
        shares.apply(&json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "live",
            "guests": [{ "id": 2, "name": "Sam", "state": "allowed" }, { "id": 3, "name": "Mia", "state": "requesting" }],
            "proposals": [{ "id": "p1", "guest": 2, "author_name": "Sam", "text": "Read @notes.md", "digest": "d1", "at": 7, "state": "waiting" }],
            "diff_held": [{ "path": "ci/.env", "why": "its name is that of a key file", "version": "v1" }] }));
        let list = list(vec![ask("later", "s-1", "pi", 1, true)], session(&[]), &OpenRequests::default(), &shares);
        assert_eq!(keys(&list), ["guest/local/sh-1/3", "message/local/sh-1#p1", "held/local/sh-1/ci/.env", "later"]);
        assert_eq!(list.blocking(), 3);
        assert!(list.items[1..3].iter().all(|item| (item.name.as_str(), item.agent.as_deref()) == ("recipe-tags", Some("claude"))));
        assert_eq!((list.items[1].words().as_str(), list.items[2].words().as_str()), ("Sam wants to send", "Held back from guests: ci/.env"));
        let Kind::Message(card) = &list.items[1].kind else { panic!("{:?}", list.items[1]) };
        assert_eq!((card.text.as_str(), card.digest.as_deref(), card.at), ("Read @notes.md", Some("d1"), 7));
        assert!(card.notes[0].contains("@notes.md") && card.shell.is_some(), "it warns as the conversation's card does");
    }

    /// An agent that went on after a question can stop at a permission: that row must not hide behind the question.
    #[test]
    fn only_an_ask_the_agent_waits_for_takes_the_place_of_its_row() {
        let build = |nonblocking| list(vec![ask("a1", "s-1", "codex", 1, nonblocking)], session(&[("codex", "terminal", "blocked")]), &OpenRequests::default(), &Shares::default());
        assert_eq!(keys(&build(false)), ["a1"]);
        assert_eq!(keys(&build(true)), ["agent/s-1/codex", "a1"]);
    }

    #[test]
    fn a_plan_opens_its_conversation_and_a_request_that_was_not_read_yet_has_a_row() {
        let blocked = || session(&[("claude", "conversation", "blocked")]);
        let plan = list(Vec::new(), blocked(), &requests("claude", &[tool("ExitPlanMode", "r1", json!({ "plan": "1. Add the table" }))]), &Shares::default());
        assert!(matches!(&plan.items[0].kind, Kind::Elsewhere { words: Some(_) }), "{plan:?}");
        let unread = list(Vec::new(), blocked(), &OpenRequests::default(), &Shares::default());
        assert_eq!(keys(&unread), ["agent/s-1/claude"]);
        assert_eq!(unread.items[0].target, json!({ "session": "s-1", "agent": "claude" }));
    }

    #[test]
    fn a_tool_with_no_command_or_path_shows_its_input() {
        let words = |input: Value| list(Vec::new(), session(&[("claude", "conversation", "blocked")]), &requests("claude", &[tool("mcp__db__drop", "r1", input)]), &Shares::default()).items[0].words();
        assert_eq!(words(json!({ "table": "users" })), r#"Wants to use mcp__db__drop: {"table":"users"}"#);
        assert_eq!(words(json!({})), "Wants to use mcp__db__drop");
    }

    #[test]
    fn a_request_of_an_agent_that_waits_no_more_is_not_listed() {
        let open = requests("claude", &[tool("Bash", "r1", json!({ "command": "ls" }))]);
        assert!(list(Vec::new(), session(&[("claude", "conversation", "working")]), &open, &Shares::default()).items.is_empty());
    }
}
