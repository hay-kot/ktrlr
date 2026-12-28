//! Starting, closing and renaming one part of a session, and the names people gave the parts.
//!
//! A name lives where the desktop keeps it: in the core document `ktrlr` of the part's machine, on the tab when the terminal is alone in
//! it, else on the pane (`tree_rename_command` in `src/window/session_tree.rs`). The document is the desktop's layout, so a write goes
//! through its version and leaves every field it does not name as it was read. A part no desktop app has put in the document yet has no
//! place for a name, and the phone offers no Rename for it.

use crate::hub::{Hub, Inner};
use crate::model::{HubError, Session, Snapshot, UNANSWERED};
use crate::new_session::{AgentChoice, HUB_MACHINE, decode_agents, display_names, machine_label, not_connected};
use crate::past_conversations::{PastConversations, decode_history};
use core_client::{Core, NoReply, RpcError, error_kind};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const DOCUMENT: &str = "ktrlr";
/// The name of a tab nobody named (`DEFAULT_TAB_NAME` in `src/terminal_name.rs`).
const DEFAULT_TAB_NAME: &str = "shell";
/// The desktop's view of a conversation, and the name its first tab gets, which is no one's choice either.
const CONVERSATION_VIEW: &str = "conversation";
const CONVERSATION_TITLE: &str = "Conversation";
/// How often a rename reads the document again after someone else wrote it.
const TRIES: usize = 3;
const NAMES_TIMEOUT: Duration = Duration::from_secs(5);

/// A part that the desktop's document holds, so it can be renamed.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct HeldPart {
    /// `TreePart.id`.
    pub id: String,
    /// The name a person gave it.
    pub name: Option<String>,
}

/// What a pane of the document shows. An address is the machine's own, without its name.
#[derive(Clone, Debug, PartialEq)]
enum Shows {
    Terminal(String),
    Conversation { session: String, agent: String },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HeldPane {
    shows: Shows,
    name: Option<String>,
}

/// The panes of each machine's document, for the machines whose document was read.
pub(crate) type Names = HashMap<String, Vec<HeldPane>>;

/// `box/t7` on `box` is `t7`; the hub's own rows carry `local/` or nothing.
fn bare<'a>(id: &'a str, machine: &str) -> &'a str {
    let after = |prefix: &str| id.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('/'));
    after(machine).or_else(|| after(HUB_MACHINE)).unwrap_or(id)
}

fn shows(node: &Value, machine: &str) -> Option<Shows> {
    let content = &node["content"];
    if let Some(address) = content["terminal"].as_str() {
        return Some(Shows::Terminal(bare(address, machine).to_owned()));
    }
    let props = &content["props"];
    let (session, agent) = (props["session"].as_str()?, props["agent"].as_str().filter(|a| !a.is_empty())?);
    (content["view"] == CONVERSATION_VIEW).then(|| Shows::Conversation { session: bare(session, machine).to_owned(), agent: agent.to_owned() })
}

/// The panes of a tab: its terminals, mods and views.
fn panes(node: &Value) -> Vec<&Value> {
    if node["type"] == "block" {
        let content = &node["content"];
        return if ["terminal", "mod", "view"].iter().any(|kind| content[kind].is_string()) { vec![node] } else { Vec::new() };
    }
    node["children"].as_array().into_iter().flatten().flat_map(panes).collect()
}

fn pane_mut<'a>(node: &'a mut Value, wanted: &dyn Fn(&Value) -> bool) -> Option<&'a mut Value> {
    if node["type"] == "block" {
        return wanted(node).then_some(node);
    }
    node.get_mut("children")?.as_array_mut()?.iter_mut().find_map(|child| pane_mut(child, wanted))
}

fn tabs(document: &Value) -> impl Iterator<Item = &Value> {
    document["spaces"].as_array().into_iter().flatten().flat_map(|space| space["tabs"].as_array().into_iter().flatten())
}

fn given(name: &Value, shows: &Shows) -> Option<String> {
    let name = name.as_str()?.trim();
    let unnamed = name.is_empty() || name == DEFAULT_TAB_NAME || (matches!(shows, Shows::Conversation { .. }) && name == CONVERSATION_TITLE);
    (!unnamed).then(|| name.to_owned())
}

/// Every agent and terminal the document of `machine` holds, with its name as the desktop shows it.
pub(crate) fn held_panes(document: &Value, machine: &str) -> Vec<HeldPane> {
    tabs(document)
        .flat_map(|tab| {
            let panes = panes(&tab["root"]);
            let alone = panes.len() == 1;
            panes.into_iter().filter_map(move |pane| {
                let shows = shows(pane, machine)?;
                let name = given(&pane["title"], &shows).or_else(|| alone.then(|| given(&tab["name"], &shows)).flatten());
                Some(HeldPane { shows, name })
            })
        })
        .collect()
}

/// Writes `name` where the desktop keeps it. False when no pane of the document shows any of `targets`.
fn rename_in(document: &mut Value, machine: &str, targets: &[Shows], name: &str) -> bool {
    let wanted = |node: &Value| shows(node, machine).is_some_and(|shown| targets.contains(&shown));
    let spaces = document.get_mut("spaces").and_then(Value::as_array_mut).into_iter().flatten();
    for tab in spaces.filter_map(|space| space.get_mut("tabs")?.as_array_mut()).flatten() {
        let alone = panes(&tab["root"]).len() == 1;
        let Some(pane) = tab.get_mut("root").and_then(|root| pane_mut(root, &wanted)) else { continue };
        // A pane that was named while it shared its tab keeps that name over the tab's, so it takes the new one too.
        if !alone || pane["title"].is_string() {
            pane["title"] = json!(name);
        }
        if alone {
            tab["name"] = json!(name);
        }
        return true;
    }
    false
}

fn read_error(error: anyhow::Error) -> HubError {
    HubError::Failed { kind: error_kind(&error).unwrap_or("unavailable").to_owned(), message: error.root_cause().to_string() }
}

/// The failure of a call that changes something: with no reply it may have done so. The core client answers a call that was in flight
/// when the link dropped with an error without a kind.
fn write_error(error: anyhow::Error) -> HubError {
    let dropped = error.downcast_ref::<RpcError>().is_some_and(|e| e.kind().is_none());
    if dropped || error.is::<NoReply>() { HubError::Failed { kind: UNANSWERED.into(), message: "the hub did not answer".into() } } else { read_error(error) }
}

fn on(machine: &str) -> Option<&str> {
    (machine != HUB_MACHINE).then_some(machine)
}

fn read_document(core: &Core, machine: &str, timeout: Duration) -> Result<(Value, u64), HubError> {
    let reply = core.call_timeout("doc.get", json!({"name": DOCUMENT, "on": on(machine)}), timeout).map_err(read_error)?;
    let version = reply["version"].as_u64().ok_or_else(|| HubError::Failed { kind: "internal".into(), message: "the layout document has no version".into() })?;
    Ok((reply["value"].clone(), version))
}

/// Renames in the document of `machine` and answers the document as written. A write that lost to another one reads again.
fn rename_document(core: &Core, machine: &str, targets: &[Shows], name: &str) -> Result<Value, HubError> {
    for _ in 0..TRIES {
        let (mut document, version) = read_document(core, machine, Duration::from_secs(10))?;
        if !rename_in(&mut document, machine, targets, name) {
            return Err(HubError::Failed { kind: "not_found".into(), message: "The desktop app has not opened it yet, so there is no place to keep a name.".into() });
        }
        match core.call("doc.set", json!({"name": DOCUMENT, "on": on(machine), "version": version, "value": document})) {
            Ok(_) => return Ok(document),
            Err(error) if error_kind(&error) == Some("conflict") => {}
            Err(error) => return Err(write_error(error)),
        }
    }
    Err(HubError::Failed { kind: "conflict".into(), message: format!("The layout on {} kept changing.", machine_label(machine)) })
}

/// The parts of a session as the document's panes name them: an agent by its terminal or its conversation, a terminal by its address.
fn targets_of(session: &Session, part: &str) -> Vec<Shows> {
    let terminal = |address: &str| Shows::Terminal(bare(address, &session.machine).to_owned());
    match part.split_once(':') {
        Some(("agent", name)) => {
            let address = session.agents.iter().find(|a| a.name == name).and_then(|a| a.terminal.as_deref());
            let conversation = Shows::Conversation { session: bare(&session.id, &session.machine).to_owned(), agent: name.to_owned() };
            address.map(terminal).into_iter().chain([conversation]).collect()
        }
        Some(("terminal", address)) => vec![terminal(address)],
        _ => Vec::new(),
    }
}

/// Puts the names on the snapshot's rows. A machine whose document was not read yet keeps what `before` (the last snapshot, or the cache) had.
pub(crate) fn apply_names(snapshot: &mut Snapshot, before: &Snapshot, names: &Names) {
    for session in &mut snapshot.sessions {
        session.held = match names.get(&session.machine) {
            Some(held) => {
                let parts = session.agents.iter().filter(|a| a.is_open()).map(|a| format!("agent:{}", a.name)).chain(session.terminals.iter().map(|t| format!("terminal:{}", t.address)));
                parts
                    .filter_map(|id| {
                        let targets = targets_of(session, &id);
                        let pane = held.iter().find(|pane| targets.contains(&pane.shows))?;
                        Some(HeldPart { id, name: pane.name.clone() })
                    })
                    .collect()
            }
            None => before.sessions.iter().find(|s| s.id == session.id).map(|s| s.held.clone()).unwrap_or_default(),
        };
    }
    for terminal in &mut snapshot.loose_terminals {
        let id = format!("terminal:{}", terminal.address);
        terminal.held = match names.get(&terminal.machine) {
            Some(held) => {
                let target = Shows::Terminal(bare(&terminal.address, &terminal.machine).to_owned());
                held.iter().find(|pane| pane.shows == target).map(|pane| HeldPart { id, name: pane.name.clone() })
            }
            None => before.loose_terminals.iter().find(|t| t.address == terminal.address).and_then(|t| t.held.clone()),
        };
    }
}

/// Whether the rows hold a part that `before` did not, whose name nobody has read yet.
pub(crate) fn has_new_parts(snapshot: &Snapshot, before: &Snapshot) -> bool {
    let parts = |snapshot: &Snapshot| -> std::collections::HashSet<String> {
        let of =
            |s: &Session| s.agents.iter().filter(|a| a.is_open()).map(|a| format!("{}/{}/{:?}", s.id, a.name, a.terminal)).chain(s.terminals.iter().map(|t| t.address.clone())).collect::<Vec<_>>();
        snapshot.sessions.iter().flat_map(of).chain(snapshot.loose_terminals.iter().map(|t| t.address.clone())).collect()
    };
    !parts(snapshot).is_subset(&parts(before))
}

/// What to start in a session.
#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum NewPart {
    Terminal,
    Agent {
        /// The program, as `AgentChoice.command` names it.
        agent: String,
        /// The id of the past conversation it goes on with.
        resume: Option<String>,
    },
}

fn open_params(session: &str, part: &NewPart) -> Value {
    match part {
        NewPart::Terminal => json!({"session": session, "terminal": "shell"}),
        NewPart::Agent { agent, resume } => {
            let mut params = json!({"session": session, "terminal": "agent", "agent": agent});
            if let Some(id) = resume {
                params["resume"] = json!(id);
            }
            params
        }
    }
}

/// The `TreePart.id` of what `session.open` started.
fn opened_part(reply: &Value) -> Option<String> {
    let agent = reply["agent"].as_str().map(|name| format!("agent:{name}"));
    agent.or_else(|| reply["terminal"].as_str().map(|address| format!("terminal:{address}")))
}

/// Whether the session's kind takes a new agent. A terminal starts in every session that can be written to.
#[uniffi::export]
pub fn takes_new_agent(session: &Session) -> bool {
    !session.refuses.iter().any(|op| op == "session.open:agent" || op == "session.open")
}

/// Whether a new part can start in the session now.
#[uniffi::export]
pub fn takes_new_part(session: &Session) -> bool {
    !session.stale && matches!(session.state.as_str(), "active" | "stopped") && !session.refuses.iter().any(|op| op == "session.open")
}

/// The question before a part closes.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CloseQuestion {
    pub title: String,
    pub message: String,
    pub confirm: String,
    /// The part is a chat's last agent, so the chat ends with it.
    pub ends_chat: bool,
}

/// What closing the part ends. The daemon stops a chat when its last agent closes, so that close says so first. None for a part the
/// session does not have.
#[uniffi::export]
pub fn close_question(session: &Session, part: String, name: String) -> Option<CloseQuestion> {
    let Some(agent) = part.strip_prefix("agent:") else {
        return Some(close_terminal_question(name));
    };
    let mut open = session.agents.iter().filter(|a| a.is_open());
    if !open.clone().any(|a| a.name == agent) {
        return None;
    }
    let ends_chat = session.kind == "chat" && open.all(|a| a.name == agent);
    Some(if ends_chat {
        CloseQuestion {
            title: "End this chat?".into(),
            message: format!("{name} is its only agent, so closing it ends the chat, and a turn in progress is cut off. The conversation stays, and Start runs the chat again."),
            confirm: "End chat".into(),
            ends_chat,
        }
    } else {
        CloseQuestion {
            title: format!("Close {name}?"),
            message: "A turn in progress is cut off. The conversation stays, and a new agent here can go on with it.".into(),
            confirm: "Close agent".into(),
            ends_chat,
        }
    })
}

#[uniffi::export]
pub fn close_terminal_question(name: String) -> CloseQuestion {
    CloseQuestion { title: format!("Close {name}?"), message: "What runs in it ends.".into(), confirm: "Close terminal".into(), ends_chat: false }
}

impl Inner {
    /// Reads the names of every machine the hub reaches and pushes a snapshot that has them. A machine that does not answer keeps the names
    /// it had: they are a convenience, and the rows show without them.
    pub(crate) async fn read_names(self: &Arc<Inner>) {
        if !self.has_cores() {
            return;
        }
        let inner = self.clone();
        let snapshot = self.snapshot();
        let machines: std::collections::BTreeSet<String> = snapshot
            .sessions
            .iter()
            .filter(|s| !s.stale)
            .map(|s| s.machine.clone())
            .chain(snapshot.loose_terminals.iter().map(|t| t.machine.clone()))
            .filter(|name| !snapshot.machines.iter().any(|m| m.name == *name && m.stale))
            .collect();
        if machines.is_empty() {
            return;
        }
        let read = tokio::task::spawn_blocking(move || {
            let Ok(lease) = inner.core_link() else { return Names::new() };
            machines
                .into_iter()
                .filter_map(|machine| {
                    let (document, _) = read_document(&lease.core, &machine, NAMES_TIMEOUT).ok()?;
                    let held = held_panes(&document, &machine);
                    Some((machine, held))
                })
                .collect()
        })
        .await
        .unwrap_or_default();
        self.learn_names(read);
    }

    async fn rename(self: &Arc<Inner>, machine: String, targets: Vec<Shows>, name: String) -> Result<(), HubError> {
        self.client().ok_or_else(not_connected)?;
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(HubError::Failed { kind: "invalid".into(), message: "It needs a name.".into() });
        }
        let inner = self.clone();
        let held = tokio::task::spawn_blocking(move || {
            let lease = inner.core_link()?;
            let document = rename_document(&lease.core, &machine, &targets, &name)?;
            Ok::<_, HubError>(Names::from([(machine.clone(), held_panes(&document, &machine))]))
        })
        .await
        .map_err(|e| HubError::unavailable(e.to_string()))??;
        self.learn_names(held);
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// Starts an agent or a terminal in the session's checkout and answers its part id. Fails with `unavailable` while the hub is not
    /// connected, and nothing is sent then.
    pub async fn open_part(&self, session: String, part: NewPart) -> Result<String, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        let reply = client.call("session.open", open_params(&session, &part)).await?;
        let opened = opened_part(&reply).ok_or_else(|| HubError::Failed { kind: "internal".into(), message: "the hub started it but did not say what it is called".into() })?;
        // It runs whatever this read says: the next one lists it.
        let _ = self.refresh().await;
        Ok(opened)
    }

    /// Closes one part: an agent with the terminal it runs in, or a plain terminal. One that is already gone counts as closed.
    pub async fn close_part(&self, session: String, part: String) -> Result<(), HubError> {
        match part.split_once(':') {
            Some(("agent", agent)) => {
                let client = self.inner().client().ok_or_else(not_connected)?;
                match client.call("conversation.close", json!({"session": session, "agent": agent})).await {
                    Err(error) if error.kind() != ktrlr_proto::ErrorKind::NotFound => return Err(error.into()),
                    _ => {}
                }
                let _ = self.refresh().await;
                Ok(())
            }
            Some(("terminal", address)) => self.close_terminal(address.to_owned()).await,
            _ => Err(HubError::Failed { kind: "invalid".into(), message: format!("{part} is no agent or terminal") }),
        }
    }

    /// Ends a plain terminal. One that is already gone counts as closed.
    pub async fn close_terminal(&self, address: String) -> Result<(), HubError> {
        self.inner().client().ok_or_else(not_connected)?;
        let inner = self.inner();
        tokio::task::spawn_blocking(move || match inner.core_link()?.core.call("terminal.kill", json!({"terminal": address})) {
            Err(error) if error_kind(&error) != Some("not_found") => Err(write_error(error)),
            _ => Ok(()),
        })
        .await
        .map_err(|e| HubError::unavailable(e.to_string()))??;
        // The hub sends no event for a plain terminal.
        let _ = self.refresh().await;
        Ok(())
    }

    /// Names a part where the desktop keeps its name, so both show it. Fails with `not_found` for a part the document does not hold.
    pub async fn rename_part(&self, session: String, part: String, name: String) -> Result<(), HubError> {
        let snapshot = self.snapshot();
        let session = snapshot.sessions.iter().find(|s| s.id == session).ok_or_else(|| HubError::Failed { kind: "not_found".into(), message: "The session is gone.".into() })?;
        self.inner().rename(session.machine.clone(), targets_of(session, &part), name).await
    }

    /// Names a terminal no session owns.
    pub async fn rename_terminal(&self, machine: String, address: String, name: String) -> Result<(), HubError> {
        let target = Shows::Terminal(bare(&address, &machine).to_owned());
        self.inner().rename(machine, vec![target], name).await
    }

    /// The agents installed on `machine`, for a new one in a session there.
    pub async fn agents_on(&self, machine: String) -> Result<Vec<AgentChoice>, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        Ok(decode_agents(&client.call("agent.check", json!({"machine": machine})).await?, &display_names()))
    }

    /// The past conversations of `agent` that the session could go on with, with every word of `query` in the title, branch or id.
    pub async fn session_conversations(&self, session: String, agent: String, query: String) -> Result<PastConversations, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        let machine = self.snapshot().sessions.iter().find(|s| s.id == session).map_or_else(|| HUB_MACHINE.to_owned(), |s| s.machine.clone());
        let reply = client.call("conversation.history", json!({"session": session, "agent": agent, "query": query.trim(), "limit": crate::past_conversations::LIMIT})).await?;
        Ok(decode_history(&reply, &machine, &query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{LooseTerminal, SessionAgent, SessionTerminal};
    use std::sync::Mutex;

    fn terminal(id: &str, address: &str) -> Value {
        json!({"id": id, "type": "block", "content": {"terminal": address}, "size": {"weight": 1.5}, "from_a_newer_build": {"x": [1, null]}})
    }

    /// A tab with one terminal, a split tab, and a conversation alone in its tab.
    fn document() -> Value {
        json!({"spaces": [
            {"id": "terminals", "name": "Terminals", "folder": "~", "tabs": [{"id": "tb0", "name": "shell", "root": terminal("p0", "t9")}]},
            {"id": "s-1", "name": "api", "folder": "/srv/api", "session": true, "kept": 7, "tabs": [
                {"id": "tb1", "name": "dev server", "root": terminal("p1", "t1"), "color": "teal"},
                {"id": "tb2", "name": "split", "root": {"id": "r", "type": "row", "children": [
                    terminal("p2", "t2"),
                    {"id": "c", "type": "stack", "active": "p3", "children": [terminal("p3", "t3")]}]}},
                {"id": "tb3", "name": "Conversation", "root": {"id": "p4", "type": "block", "content": {"view": "conversation", "props": {"session": "box/s-1", "agent": "pi"}}}}]}],
            "top": "kept"})
    }

    fn session() -> Session {
        let terminal = |address: &str, name: &str| SessionTerminal { address: address.into(), name: name.into(), ..SessionTerminal::default() };
        let agent = |name: &str, address: Option<&str>| SessionAgent { name: name.into(), state: "running".into(), terminal: address.map(str::to_owned), ..SessionAgent::default() };
        Session {
            id: "box/s-1".into(),
            name: "api".into(),
            machine: "box".into(),
            kind: "code".into(),
            state: "active".into(),
            terminals: vec![terminal("box/t1", "shell"), terminal("box/t2", "claude"), terminal("box/t3", "shell-2"), terminal("box/t8", "shell-3")],
            agents: vec![agent("claude", Some("box/t2")), agent("pi", None)],
            ..Session::default()
        }
    }

    /// `(path, old, new)` of every value that differs.
    fn changes(old: &Value, new: &Value, path: String, out: &mut Vec<(String, Value, Value)>) {
        match (old, new) {
            (Value::Object(a), Value::Object(b)) => {
                let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
                keys.into_iter().for_each(|k| changes(&old[k], &new[k], format!("{path}/{k}"), out));
            }
            (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().for_each(|(i, (a, b))| changes(a, b, format!("{path}/{i}"), out)),
            _ if old != new => out.push((path, old.clone(), new.clone())),
            _ => {}
        }
    }

    #[test]
    fn a_rename_names_the_tab_of_a_lone_part_else_the_pane_and_changes_nothing_else() {
        let cases = [
            ("terminal:box/t1", "/spaces/1/tabs/0/name", json!("dev server")),
            ("agent:claude", "/spaces/1/tabs/1/root/children/0/title", Value::Null),
            ("terminal:box/t3", "/spaces/1/tabs/1/root/children/1/children/0/title", Value::Null),
            ("agent:pi", "/spaces/1/tabs/2/name", json!("Conversation")),
        ];
        for (part, path, old) in cases {
            let (before, mut after) = (document(), document());
            assert!(rename_in(&mut after, "box", &targets_of(&session(), part), "new"), "{part}");
            let mut changed = Vec::new();
            changes(&before, &after, String::new(), &mut changed);
            assert_eq!(changed, [(path.to_owned(), old, json!("new"))], "{part}");
        }
        let mut untouched = document();
        assert!(!rename_in(&mut untouched, "box", &targets_of(&session(), "terminal:box/t8"), "new"), "no pane shows it");
        assert_eq!(untouched, document());
    }

    /// The desktop names a session of the layout's own machine without the machine; older versions wrote it with one.
    #[test]
    fn a_conversation_is_found_by_its_session_with_or_without_the_machine() {
        let mut bare = document();
        bare["spaces"][1]["tabs"][2]["root"]["content"]["props"]["session"] = json!("s-1");
        assert_eq!(held_panes(&bare, "box"), held_panes(&document(), "box"));
        assert!(rename_in(&mut bare, "box", &targets_of(&session(), "agent:pi"), "new"));
    }

    /// A layout names a session of any other machine by that machine's stable id. The session of the same number on the layout's own
    /// machine must not take that pane's name, and a new name for it must not go to that pane.
    #[test]
    fn a_conversation_of_another_machine_is_not_the_session_of_the_same_number_here() {
        let mut foreign = document();
        let root = &mut foreign["spaces"][1]["tabs"][2]["root"];
        root["content"]["props"]["session"] = json!("m-0123456789abcdef/s-1");
        root["title"] = json!("another machine's pi");
        let before = foreign.clone();
        for machine in ["box", HUB_MACHINE] {
            let own = Shows::Conversation { session: "s-1".into(), agent: "pi".into() };
            assert!(held_panes(&foreign, machine).iter().all(|pane| pane.shows != own), "{machine}");
        }
        assert!(!rename_in(&mut foreign, "box", &targets_of(&session(), "agent:pi"), "new"));
        assert_eq!(foreign, before);
    }

    #[test]
    fn a_lone_pane_with_a_name_of_its_own_takes_the_new_one_too() {
        let mut document = document();
        document["spaces"][1]["tabs"][0]["root"]["title"] = json!("old pane name");
        assert!(rename_in(&mut document, "box", &targets_of(&session(), "terminal:box/t1"), "web"));
        let held = held_panes(&document, "box");
        assert_eq!(held.iter().find(|p| p.shows == Shows::Terminal("t1".into())).unwrap().name.as_deref(), Some("web"));
    }

    #[test]
    fn rows_carry_the_names_the_desktop_shows_and_keep_them_until_the_document_is_read() {
        let loose = LooseTerminal { address: "box/t9".into(), name: "zsh".into(), machine: "box".into(), ..LooseTerminal::default() };
        let fresh = Snapshot { sessions: vec![session()], loose_terminals: vec![loose], ..Snapshot::default() };
        let held = |id: &str, name: Option<&str>| HeldPart { id: id.into(), name: name.map(str::to_owned) };
        let mut named = fresh.clone();
        apply_names(&mut named, &Snapshot::default(), &Names::from([("box".into(), held_panes(&document(), "box"))]));
        let want = [held("agent:claude", None), held("agent:pi", None), held("terminal:box/t1", Some("dev server")), held("terminal:box/t2", None), held("terminal:box/t3", None)];
        assert_eq!(named.sessions[0].held, want, "a shared tab's name and the default names are no part's name");
        assert_eq!(named.loose_terminals[0].held, Some(held("terminal:box/t9", None)));

        let mut later = fresh;
        apply_names(&mut later, &named, &Names::new());
        assert_eq!((&later.sessions[0].held, &later.loose_terminals[0].held), (&named.sessions[0].held, &named.loose_terminals[0].held));
    }

    #[test]
    fn a_hub_row_matches_its_own_document_with_and_without_the_machine_name() {
        for (id, machine, want) in [("local/s-1", "local", "s-1"), ("t7", "local", "t7"), ("box/t7", "box", "t7"), ("local/s-1", "box", "s-1"), ("boxer/t7", "box", "boxer/t7")] {
            assert_eq!(bare(id, machine), want, "{id} on {machine}");
        }
    }

    /// A core whose document someone else writes `losses` times just before the phone does.
    fn contested(losses: usize) -> (Arc<Core>, Arc<Mutex<(Value, u64, Vec<String>)>>) {
        let state = Arc::new(Mutex::new((document(), 3, Vec::new())));
        let shared = state.clone();
        let left = std::cell::Cell::new(losses);
        let core = Core::scripted(move |method, params| {
            let mut state = shared.lock().unwrap();
            state.2.push(format!("{method} {}", params["on"].as_str().unwrap_or("-")));
            match method {
                "doc.get" => Ok(json!({"value": state.0, "version": state.1})),
                "doc.set" if left.get() > 0 => {
                    left.set(left.get() - 1);
                    state.1 += 1;
                    state.0["spaces"][0]["tabs"][0]["name"] = json!(format!("desktop {}", state.1));
                    Err(json!({"message": "version is old", "data": {"kind": "conflict"}}))
                }
                "doc.set" => {
                    assert_eq!(params["version"], json!(state.1));
                    state.0 = params["value"].clone();
                    state.1 += 1;
                    Ok(json!({"version": state.1}))
                }
                other => panic!("{other}"),
            }
        });
        (core, state)
    }

    #[test]
    fn a_rename_that_lost_to_the_desktop_reads_again_and_keeps_the_desktops_change() {
        let (core, state) = contested(2);
        rename_document(&core, "box", &targets_of(&session(), "terminal:box/t1"), "web").unwrap();
        let state = state.lock().unwrap();
        assert_eq!((&state.0["spaces"][0]["tabs"][0]["name"], &state.0["spaces"][1]["tabs"][0]["name"]), (&json!("desktop 5"), &json!("web")));
        assert_eq!(state.2, ["doc.get box", "doc.set box"].repeat(3));
    }

    #[test]
    fn a_rename_gives_up_after_three_conflicts() {
        let (core, state) = contested(9);
        let HubError::Failed { kind, message } = rename_document(&core, "local", &[Shows::Terminal("t1".into())], "web").unwrap_err();
        assert_eq!((kind.as_str(), message.as_str()), ("conflict", "The layout on Hub kept changing."));
        assert_eq!(state.lock().unwrap().2, ["doc.get -", "doc.set -"].repeat(3));
    }

    #[test]
    fn only_a_write_without_a_reply_may_have_happened() {
        let no_reply = || anyhow::Error::from(NoReply { method: "terminal.kill".into(), after: Duration::from_secs(10) });
        let kind = |error: HubError| match error {
            HubError::Failed { kind, .. } => kind,
        };
        assert_eq!((kind(write_error(no_reply())), kind(read_error(no_reply()))), ("unanswered".to_owned(), "unavailable".to_owned()));
        let answered = |data: Value| anyhow::Error::from(RpcError(data)).context("terminal.kill");
        assert_eq!(kind(write_error(answered(json!({"message": "lost the core"})))), "unanswered", "the link dropped during the call");
        assert_eq!(kind(write_error(answered(json!({"message": "busy", "data": {"kind": "conflict"}})))), "conflict");
        assert_eq!(kind(write_error(anyhow::anyhow!("terminal.kill: lost the core"))), "unavailable", "nothing was sent");
    }

    #[test]
    fn a_part_the_document_does_not_hold_is_not_written() {
        let (core, state) = contested(0);
        let HubError::Failed { kind, .. } = rename_document(&core, "box", &[Shows::Terminal("t8".into())], "web").unwrap_err();
        assert_eq!((kind.as_str(), state.lock().unwrap().2.len()), ("not_found", 1));
    }

    #[test]
    fn each_start_is_one_session_open_and_its_answer_names_the_part() {
        let agent = |resume: Option<&str>| NewPart::Agent { agent: "codex".into(), resume: resume.map(str::to_owned) };
        assert_eq!(open_params("box/s-1", &NewPart::Terminal), json!({"session": "box/s-1", "terminal": "shell"}));
        assert_eq!(open_params("box/s-1", &agent(None)), json!({"session": "box/s-1", "terminal": "agent", "agent": "codex"}));
        assert_eq!(open_params("box/s-1", &agent(Some("c-9"))), json!({"session": "box/s-1", "terminal": "agent", "agent": "codex", "resume": "c-9"}));
        let cases = [
            (json!({"session": {}, "terminal": "box/t4"}), Some("terminal:box/t4")),
            (json!({"session": {}, "agent": "codex", "terminal": "box/t4"}), Some("agent:codex")),
            (json!({"session": {}, "agent": "pi-2", "conversation": {}}), Some("agent:pi-2")),
            (json!({"session": {}}), None),
        ];
        for (reply, want) in cases {
            assert_eq!(opened_part(&reply).as_deref(), want, "{reply}");
        }
    }

    #[test]
    fn only_the_last_agent_of_a_chat_says_that_the_chat_ends() {
        let chat = |names: &[(&str, &str)]| Session {
            kind: "chat".into(),
            agents: names.iter().map(|(name, state)| SessionAgent { name: name.to_string(), state: state.to_string(), ..SessionAgent::default() }).collect(),
            ..session()
        };
        let asked = |session: &Session, part: &str| close_question(session, part.into(), "reviewer".into()).map(|q| (q.title, q.confirm, q.ends_chat));
        let ends = Some(("End this chat?".to_owned(), "End chat".to_owned(), true));
        let closes = |what: &str| Some(("Close reviewer?".to_owned(), format!("Close {what}"), false));
        assert_eq!(asked(&chat(&[("claude", "running")]), "agent:claude"), ends);
        assert_eq!(asked(&chat(&[("claude", "running"), ("pi", "closed")]), "agent:claude"), ends, "a closed agent does not hold the chat");
        assert_eq!(asked(&chat(&[("claude", "running"), ("pi", "running")]), "agent:claude"), closes("agent"));
        assert_eq!(asked(&chat(&[("claude", "running")]), "terminal:t1"), closes("terminal"));
        assert_eq!(asked(&session(), "agent:pi"), closes("agent"));
        assert_eq!(asked(&Session { agents: session().agents[..1].to_vec(), ..session() }, "agent:claude"), closes("agent"), "a coding session stays without agents");
        assert_eq!(asked(&session(), "agent:gone"), None);
    }

    #[test]
    fn a_session_takes_a_part_only_while_the_daemon_would() {
        let with = |state: &str, refuses: &[&str], stale: bool| Session { state: state.into(), refuses: refuses.iter().map(|r| r.to_string()).collect(), stale, ..session() };
        for (session, part, agent) in [
            (with("active", &[], false), true, true),
            (with("stopped", &[], false), true, true),
            (with("creating", &[], false), false, true),
            (with("active", &[], true), false, true),
            (with("active", &["session.open:agent"], false), true, false),
        ] {
            assert_eq!((takes_new_part(&session), takes_new_agent(&session)), (part, agent), "{} {:?}", session.state, session.refuses);
        }
    }

    #[test]
    fn only_a_part_nobody_read_yet_asks_for_the_names_again() {
        let before = Snapshot { sessions: vec![session()], ..Snapshot::default() };
        let mut after = before.clone();
        after.sessions[0].terminals.pop();
        after.sessions[0].agents[0].status = Some("working".into());
        assert!(!has_new_parts(&after, &before));
        after.sessions[0].terminals.push(SessionTerminal { address: "box/t12".into(), ..SessionTerminal::default() });
        assert!(has_new_parts(&after, &before));
    }
}
