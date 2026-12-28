//! The demo's state, the rows it answers with and the events it publishes when the state changes.

use super::document::Document;
use super::feeds::Feeds;
use super::terminals::Consoles;
use ktrlr_proto::{ErrorKind, RpcError, notification};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

/// The hub's own machine, as every client names it.
pub(super) const LOCAL: &str = "local";
pub(super) const BOX: &str = "demo-box";
pub(super) const HOME: &str = "/Users/demo";

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub(super) fn rfc3339(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let (days, clock) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days, the inverse of the client's date reading.
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", clock / 3600, clock / 60 % 60, clock % 60, ms.rem_euclid(1000))
}

pub(super) fn not_found(what: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("{what} is not in the demo"))
}

pub(super) fn text<'a>(params: &'a Value, key: &str) -> &'a str {
    params[key].as_str().unwrap_or_default()
}

pub(super) struct Agent {
    pub name: String,
    pub driver: String,
    pub closed: bool,
    /// What the session row says of it: idle, working, blocked or done.
    pub status: &'static str,
    pub items: Vec<Value>,
    pub model: String,
    pub effort: String,
    pub mode: String,
    pub activity: Option<String>,
    pub turn_started_at: Option<i64>,
    /// Which turn is current: a script that plays an older one stops.
    pub turn: u64,
}

impl Agent {
    pub(super) fn new(name: &str, driver: &str) -> Agent {
        Agent {
            name: name.into(),
            driver: driver.into(),
            closed: false,
            status: "idle",
            items: Vec::new(),
            model: "opus".into(),
            effort: "medium".into(),
            mode: "default".into(),
            activity: None,
            turn_started_at: None,
            turn: 0,
        }
    }

    pub(super) fn begin_turn(&mut self, activity: &str) -> u64 {
        self.turn += 1;
        self.status = "working";
        self.activity = Some(activity.into());
        self.turn_started_at = Some(now_ms());
        self.turn
    }

    pub(super) fn end_turn(&mut self, status: &'static str) {
        self.turn += 1;
        self.status = status;
        self.activity = None;
        self.turn_started_at = None;
    }

    /// Settles what the current turn left open, as a cut off turn does.
    pub(super) fn cut_off(&mut self) {
        for item in &mut self.items {
            if item["streaming"] == true {
                item["streaming"] = json!(false);
            }
            if matches!(item["tool"]["status"].as_str(), Some("running" | "asking")) {
                item["tool"]["status"] = json!("lost");
                if let Some(tool) = item["tool"].as_object_mut() {
                    tool.remove("request");
                }
            }
        }
        self.end_turn("idle");
    }

    pub(super) fn put(&mut self, item: Value) {
        match self.items.iter_mut().find(|held| held["id"] == item["id"]) {
            Some(held) => *held = item,
            None => self.items.push(item),
        }
    }
}

pub(super) struct Session {
    pub id: String,
    pub name: String,
    pub machine: &'static str,
    /// code or chat.
    pub kind: &'static str,
    pub stopped: bool,
    pub repo: String,
    pub workspace: Option<String>,
    pub branch: Option<String>,
    pub agents: Vec<Agent>,
    /// The addresses of its plain terminals.
    pub shells: Vec<String>,
    pub updated_ms: i64,
}

impl Session {
    fn status(&self) -> Option<&'static str> {
        if self.stopped {
            return None;
        }
        let open = || self.agents.iter().filter(|a| !a.closed).map(|a| a.status);
        ["blocked", "working", "done"].into_iter().find(|wanted| open().any(|status| status == *wanted)).or(Some("idle"))
    }

    fn agent_row(&self, agent: &Agent) -> Value {
        let state = match (agent.closed, self.stopped) {
            (true, _) => "closed",
            (false, true) => "stopped",
            (false, false) => "running",
        };
        let status = (state == "running").then_some(agent.status);
        json!({"name": agent.name, "driver": agent.driver, "view": "conversation", "state": state, "status": status, "active_at": rfc3339(self.updated_ms)})
    }

    pub(super) fn row(&self) -> Value {
        let terminals: Vec<Value> = self.shells.iter().map(|address| json!({"address": address, "name": "shell", "role": "shell", "status": "idle", "machine": self.machine})).collect();
        let refuses: &[&str] = if self.kind == "chat" { &["session.recycle"] } else { &[] };
        json!({
            "id": self.id, "name": self.name, "machine": self.machine, "kind": self.kind,
            "state": if self.stopped { "stopped" } else { "active" }, "status": self.status(), "repo": self.repo,
            "workspace": self.workspace, "branch": self.branch, "tags": [], "terminals": terminals,
            "agents": self.agents.iter().map(|a| self.agent_row(a)).collect::<Vec<_>>(), "refuses": refuses,
            "updated_at": rfc3339(self.updated_ms),
        })
    }

    pub(super) fn agent(&mut self, name: &str) -> Result<&mut Agent, RpcError> {
        self.agents.iter_mut().find(|a| a.name == name && !a.closed).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{} has no open agent {name}", self.name)))
    }

    /// The name a new agent of `driver` takes: `claude`, then `claude-2`.
    pub(super) fn free_agent_name(&self, driver: &str) -> String {
        let taken = |name: &str| self.agents.iter().any(|a| a.name == name);
        std::iter::once(driver.to_owned()).chain((2..).map(|n| format!("{driver}-{n}"))).find(|name| !taken(name)).expect("an endless list of names")
    }
}

#[derive(Default)]
pub(super) struct World {
    pub sessions: Vec<Session>,
    /// `ask.list` rows that still wait.
    pub asks: Vec<Value>,
    /// Terminals that no session owns, as `terminal.list` rows.
    pub terminals: Vec<Value>,
    pub notifications: Vec<Value>,
    pub feeds: Feeds,
    pub consoles: Consoles,
    /// The layout document of each machine.
    pub documents: BTreeMap<String, Document>,
    subscribers: Vec<mpsc::UnboundedSender<Value>>,
    seq: u64,
    last_id: u64,
}

impl World {
    pub(super) fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    pub(super) fn seq(&self) -> u64 {
        self.seq
    }

    pub(super) fn terminal_address(&mut self, machine: &str) -> String {
        let id = self.next_id();
        if machine == LOCAL { format!("t{id}") } else { format!("{machine}/t{id}") }
    }

    pub(super) fn subscribe(&mut self) -> mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.subscribers.push(tx);
        rx
    }

    pub(super) fn publish(&mut self, machine: &str, kind: &str, data: Value) {
        self.seq += 1;
        let event = notification("event", json!({"seq": self.seq, "machine": machine, "type": kind, "data": data}));
        self.subscribers.retain(|subscriber| subscriber.send(event.clone()).is_ok());
    }

    pub(super) fn session(&mut self, id: &str) -> Result<&mut Session, RpcError> {
        self.sessions.iter_mut().find(|s| s.id == id).ok_or_else(|| not_found("that session"))
    }

    pub(super) fn agent(&mut self, session: &str, agent: &str) -> Result<&mut Agent, RpcError> {
        self.session(session)?.agent(agent)
    }

    /// Stamps the session and publishes its row as `kind`.
    pub(super) fn changed(&mut self, id: &str, kind: &str) {
        let Ok(session) = self.session(id) else { return };
        session.updated_ms = now_ms();
        let (machine, row) = (session.machine, session.row());
        self.publish(machine, kind, row);
    }

    pub(super) fn item_changed(&mut self, session: &str, agent: &str, item: Value) {
        let Ok(owner) = self.session(session) else { return };
        let machine = owner.machine;
        let data = json!({"session": session, "machine": machine, "agent_name": agent, "terminal": agent, "item": item});
        self.publish(machine, "conversation.item", data);
    }

    /// Publishes the conversation's view and then the session row, as the daemon does for a status that moved. `with_items`
    /// makes a client replace every item it holds.
    pub(super) fn conversation_changed(&mut self, session: &str, agent: &str, with_items: bool) {
        let Ok(view) = super::conversation::view(self, session, agent, with_items) else { return };
        let Ok(owner) = self.session(session) else { return };
        let machine = owner.machine;
        self.publish(machine, "conversation.changed", view);
        self.changed(session, "session.updated");
    }

    /// Drops the asks of a session, or of one of its agents, whose turn ended.
    pub(super) fn withdraw_asks(&mut self, session: &str, agent: Option<&str>) {
        let before = self.asks.len();
        self.asks.retain(|ask| ask["session"] != session || agent.is_some_and(|name| ask["agent"] != name));
        if self.asks.len() != before {
            self.publish(LOCAL, "ask.changed", json!({}));
        }
    }

    pub(super) fn notify_done(&mut self, session: &str) {
        let Ok(owner) = self.session(session) else { return };
        let (machine, title) = (owner.machine, owner.name.clone());
        let id = self.next_id();
        let row = json!({"id": id, "machine": machine, "kind": "agent", "level": "done", "title": title, "session": session, "at": rfc3339(now_ms()), "read_at": null});
        self.notifications.push(row.clone());
        self.publish(machine, "notification", row);
    }
}
