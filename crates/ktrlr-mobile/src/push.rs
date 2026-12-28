//! Push notifications: registering this phone with the hub, and finding what a note that arrived is about. The note carries the
//! machine's name on the hub and bare ids; the snapshot's ids carry the machine. No type here holds a key or a handle.

use crate::hub::Hub;
use crate::model::HubError;
use crate::needs_you::{NeedsYouItem, NeedsYouSource};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ktrlr_proto::{ErrorKind, NeedsRow, RpcError};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

const LOCAL: &str = "local";
/// What `HubError` says for a ktrl without the push ops, so that the app hides push instead of showing a failure.
pub const UNSUPPORTED: &str = "unsupported";
const TOO_OLD: &str = "This hub's ktrl is too old for push notifications. Update it there.";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, uniffi::Record)]
pub struct PushPhone {
    pub device: String,
    pub name: String,
    pub show_question: bool,
    /// Nothing is sent to it until it registers again.
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, uniffi::Record)]
pub struct PushPhones {
    /// Where the phone registers its token. Empty when the hub has push off.
    pub relay: String,
    pub phones: Vec<PushPhone>,
}

/// The fields of an opened note that say what it is about, as the note has them.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct PushTarget {
    pub machine: String,
    pub session: Option<String>,
    pub agent: Option<String>,
    pub terminal: Option<String>,
    /// The row of the hub's history that the note is about.
    #[uniffi(default = None)]
    pub notification: Option<i64>,
}

/// The rows of the hub's history that ask for the person: nobody has read them, and what they are about still waits.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct UnreadNeeds {
    pub ids: Vec<i64>,
    /// How many things they are about that Needs you does not list, such as a pull request.
    pub without_item: u32,
}

/// A note's target in the snapshot's ids.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PushPlace {
    pub machine: String,
    pub session: Option<String>,
    pub agent: Option<String>,
    pub terminal: Option<String>,
    /// The newest item that still waits there. None once it was answered.
    pub item: Option<NeedsYouItem>,
}

fn bare(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn present(id: &Option<String>) -> Option<&str> {
    id.as_deref().filter(|id| !id.is_empty())
}

/// The snapshot names a session with its machine always, and a terminal with it only on a linked machine.
#[uniffi::export]
pub fn push_place(target: PushTarget, items: Vec<NeedsYouItem>) -> PushPlace {
    let machine = if target.machine.is_empty() { LOCAL.to_owned() } else { target.machine.clone() };
    let session = present(&target.session).map(|id| format!("{machine}/{}", bare(id)));
    let terminal = present(&target.terminal).map(|id| if machine == LOCAL { bare(id).to_owned() } else { format!("{machine}/{}", bare(id)) });
    let agent = present(&target.agent).map(str::to_owned);
    let waits = |item: &NeedsYouItem| {
        if item.machine != machine || (session.is_none() && terminal.is_none()) {
            return false;
        }
        let same_session = session.is_none() || item.session == session;
        // The item of a blocked session whose question could not be read names no agent and guesses the terminal.
        if item.source == NeedsYouSource::Blocked && item.agent.is_none() && session.is_some() {
            return same_session;
        }
        match (&terminal, &item.terminal) {
            (Some(wanted), Some(found)) => wanted == found && same_session,
            _ => session.is_some() && same_session && (agent.is_none() || item.agent == agent),
        }
    };
    let item = items.into_iter().filter(waits).max_by_key(|item| item.at_ms);
    PushPlace { machine, session, agent, terminal, item }
}

/// The `notification.read` params for exactly this target. A target with a session alone is read by its row, since a read of the
/// session would take the rows of its agents that still wait. None when the op can name nothing, as for a test note.
fn read_params(target: &PushTarget) -> Option<Value> {
    if present(&target.agent).is_none() && present(&target.terminal).is_none() {
        return target.notification.map(|id| json!({"machine": LOCAL, "ids": [id]}));
    }
    let mut params = Map::new();
    if let Some(session) = present(&target.session) {
        params.insert("session".into(), json!(bare(session)));
        // The daemon refuses an agent without its session.
        if let Some(agent) = present(&target.agent) {
            params.insert("agent".into(), json!(agent));
        }
    }
    if let Some(terminal) = present(&target.terminal) {
        params.insert("terminal".into(), json!(bare(terminal)));
    }
    if params.is_empty() {
        return None;
    }
    params.insert("machine".into(), json!(if target.machine.is_empty() { LOCAL } else { &target.machine }));
    Some(Value::Object(params))
}

fn needs_row(row: &Value) -> NeedsRow<'_> {
    let text = |key: &str| row[key].as_str();
    NeedsRow {
        id: row["id"].as_i64().unwrap_or_default(),
        machine: text("machine").unwrap_or(LOCAL),
        event: text("event").unwrap_or_default(),
        kind: text("kind").unwrap_or_default(),
        source: text("source"),
        title: text("title").unwrap_or_default(),
        session: text("session"),
        agent: text("agent"),
        terminal: text("terminal"),
        task: text("task"),
    }
}

/// What a `notification.list` of the unread rows says.
fn unread_needs(reply: &Value) -> UnreadNeeds {
    let settled = |row: &Value| reply["settled"].as_array().is_some_and(|ids| ids.contains(&row["id"]));
    let rows: Vec<&Value> = reply["notifications"].as_array().into_iter().flatten().filter(|row| row["level"] == "needs" && !settled(row)).collect();
    let (listed, others): (Vec<NeedsRow>, Vec<NeedsRow>) = rows.iter().map(|row| needs_row(row)).partition(NeedsRow::is_listed);
    let listed: BTreeSet<String> = listed.iter().map(NeedsRow::about).collect();
    let without_item: BTreeSet<String> = others.iter().map(NeedsRow::about).filter(|about| !listed.contains(about)).collect();
    UnreadNeeds { ids: rows.iter().filter_map(|row| row["id"].as_i64()).collect(), without_item: without_item.len() as u32 }
}

fn failed(error: RpcError) -> HubError {
    match error.kind() {
        ErrorKind::UnknownMethod => HubError::Failed { kind: UNSUPPORTED.into(), message: TOO_OLD.into() },
        _ => error.into(),
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// The relay the hub uses and the phones registered with it. An older ktrl fails with `unsupported`.
    pub async fn push_list(&self) -> Result<PushPhones, HubError> {
        let reply = self.push_call("push.list", json!({"machine": LOCAL})).await?;
        serde_json::from_value(reply).map_err(|error| HubError::Failed { kind: "internal".into(), message: format!("bad push.list reply: {error}") })
    }

    /// Adds this phone to the hub, or replaces what it had for `device`. `key` is the 32 bytes that notes are sealed with.
    pub async fn push_register(&self, device: String, name: String, handle: String, relay: String, key: Vec<u8>, show_question: bool) -> Result<(), HubError> {
        let params = json!({"machine": LOCAL, "device": device, "name": name, "handle": handle, "relay": relay, "key": STANDARD.encode(key), "show_question": show_question});
        self.push_call("push.register", params).await?;
        Ok(())
    }

    /// Stops the hub's notes to `device`. A phone the hub does not list is not an error.
    pub async fn push_unregister(&self, device: String) -> Result<(), HubError> {
        self.push_call("push.unregister", json!({"machine": LOCAL, "device": device})).await?;
        Ok(())
    }

    pub async fn unread_needs(&self) -> Result<UnreadNeeds, HubError> {
        Ok(unread_needs(&self.push_call("notification.list", json!({"unread": true, "limit": 1000})).await?))
    }

    /// Marks the hub's notifications about this target as read.
    pub async fn mark_seen(&self, target: PushTarget) -> Result<(), HubError> {
        match read_params(&target) {
            Some(params) => self.push_call("notification.read", params).await.map(drop),
            None => Ok(()),
        }
    }
}

impl Hub {
    async fn push_call(&self, method: &str, params: Value) -> Result<Value, HubError> {
        let client = self.inner().client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        client.call(method, params).await.map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::needs_you::NeedsYouSource;

    fn target(machine: &str, session: Option<&str>, agent: Option<&str>, terminal: Option<&str>) -> PushTarget {
        let owned = |id: Option<&str>| id.map(str::to_owned);
        PushTarget { machine: machine.into(), session: owned(session), agent: owned(agent), terminal: owned(terminal), notification: None }
    }

    fn item(id: &str, machine: &str, session: Option<&str>, agent: Option<&str>, terminal: Option<&str>, at_ms: i64) -> NeedsYouItem {
        NeedsYouItem {
            id: id.into(),
            source: NeedsYouSource::Blocked,
            machine: machine.into(),
            session: session.map(str::to_owned),
            title: String::new(),
            repo: String::new(),
            terminal: terminal.map(str::to_owned),
            agent: agent.map(str::to_owned),
            question: String::new(),
            options: Vec::new(),
            header: None,
            multi: false,
            other: false,
            at_ms,
            seen: None,
            round: 0,
            ask: None,
        }
    }

    fn items() -> Vec<NeedsYouItem> {
        vec![
            item("local-terminal", "local", Some("local/s-1"), Some("claude"), Some("t7"), 1),
            item("local-chat", "local", Some("local/s-1"), Some("pi"), None, 2),
            item("box-terminal", "box", Some("box/s-1"), Some("claude"), Some("box/t7"), 3),
            item("loose", "local", None, None, Some("t9"), 4),
            item("approval", "local", None, None, None, 5),
        ]
    }

    #[test]
    fn a_notes_bare_ids_become_the_snapshots_ids() {
        let local = push_place(target("local", Some("s-1"), Some("claude"), Some("t7")), Vec::new());
        assert_eq!((local.session.as_deref(), local.terminal.as_deref()), (Some("local/s-1"), Some("t7")));
        let linked = push_place(target("box", Some("s-1"), None, Some("t7")), Vec::new());
        assert_eq!((linked.session.as_deref(), linked.terminal.as_deref()), (Some("box/s-1"), Some("box/t7")));
    }

    #[test]
    fn the_item_that_still_waits_is_found_on_its_own_machine_only() {
        let cases = [
            (target("local", Some("s-1"), Some("claude"), Some("t7")), Some("local-terminal")),
            (target("box", Some("s-1"), Some("claude"), Some("t7")), Some("box-terminal")),
            (target("local", Some("s-1"), Some("pi"), None), Some("local-chat")),
            (target("local", Some("s-1"), None, None), Some("local-chat")),
            (target("local", None, None, Some("t9")), Some("loose")),
            (target("local", Some("s-1"), Some("codex"), None), None),
            (target("local", Some("s-2"), Some("claude"), None), None),
            (target("local", Some("s-1"), Some("claude"), Some("t8")), None),
            (target("attic", Some("s-1"), None, None), None),
            (target("local", None, None, None), None),
        ];
        for (target, want) in cases {
            let found = push_place(target.clone(), items()).item;
            assert_eq!(found.as_ref().map(|item| item.id.as_str()), want, "{target:?}");
        }
    }

    #[test]
    fn a_blocked_session_whose_question_could_not_be_read_still_waits_for_every_agent_of_it() {
        let blocked = vec![item("session", "local", Some("local/s-1"), None, Some("t1"), 1)];
        for (session, agent, terminal, waits) in [("s-1", Some("claude"), None, true), ("s-1", Some("claude"), Some("t7"), true), ("s-2", Some("claude"), None, false)] {
            assert_eq!(push_place(target("local", Some(session), agent, terminal), blocked.clone()).item.is_some(), waits, "{session} {agent:?} {terminal:?}");
        }
    }

    #[test]
    fn a_session_alone_is_read_by_its_row_so_its_waiting_agents_keep_theirs() {
        let reaction = PushTarget { notification: Some(7), ..target("box", Some("s-1"), None, None) };
        assert_eq!(read_params(&reaction), Some(json!({"machine": "local", "ids": [7]})), "the ids are the hub's own");
        assert_eq!(read_params(&target("box", Some("s-1"), None, None)), None);
    }

    #[test]
    fn unread_rows_about_a_place_with_no_needs_you_item_are_counted_once_per_place() {
        let row = |id: i64, event: &str, source: Option<&str>, session: Option<&str>| json!({"id": id, "machine": "local", "level": "needs", "kind": "agent", "event": event, "source": source, "session": session, "title": "t"});
        let mut info = row(9, "raised", Some("ship"), Some("s-9"));
        info["level"] = json!("info");
        let mut approval = row(5, "raised", Some("orchestration"), None);
        approval["kind"] = json!("mod");
        let rows = json!({"notifications": [info, approval, row(4, "raised", Some("ship"), Some("s-2")), row(3, "raised", Some("ship"), Some("s-1")), row(2, "raised", Some("ship"), Some("s-1")), row(1, "needs_you", None, Some("s-1")), row(6, "raised", Some("ask"), Some("s-1"))]});
        assert_eq!(unread_needs(&rows), UnreadNeeds { ids: vec![5, 4, 3, 2, 1, 6], without_item: 1 }, "only s-2: s-1 has an item, which the hub counts once with its reaction");
    }

    #[test]
    fn unread_rows_are_counted_as_the_hub_counts_its_badge() {
        let row = |id: i64, about: Value| {
            let mut row = json!({"id": id, "machine": "local", "level": "needs", "kind": "agent", "event": "raised", "title": "Review"});
            row.as_object_mut().unwrap().extend(about.as_object().unwrap().clone());
            row
        };
        let cases = [
            ("one per task", json!({"task": "t-a"}), json!({"task": "t-b"}), 2),
            ("one per agent of a session", json!({"session": "s-1", "agent": "claude"}), json!({"session": "s-1", "agent": "pi"}), 2),
            ("one per machine", json!({"session": "s-1", "agent": "pi"}), json!({"session": "s-1", "agent": "pi", "machine": "box"}), 2),
            ("the same thing twice", json!({"session": "s-1", "agent": "pi"}), json!({"session": "s-1", "agent": "pi"}), 1),
            ("an agent that waits has its item", json!({"session": "s-1", "agent": "pi"}), json!({"session": "s-1", "agent": "pi", "event": "needs_you"}), 0),
        ];
        for (name, first, second, count) in cases {
            assert_eq!(unread_needs(&json!({"notifications": [row(2, second), row(1, first)]})).without_item, count, "{name}");
        }
    }

    #[test]
    fn a_row_whose_agent_no_longer_waits_is_not_an_unread_need() {
        let rows = json!([{"id": 2, "level": "needs", "event": "needs_you"}, {"id": 1, "level": "needs", "event": "needs_you"}]);
        assert_eq!(unread_needs(&json!({"notifications": rows, "settled": [1]})).ids, [2]);
        assert_eq!(unread_needs(&json!({"notifications": rows})).ids, [2, 1], "an older ktrl cannot tell");
    }

    #[test]
    fn a_read_names_exactly_the_notes_target() {
        assert_eq!(read_params(&target("box", Some("s-1"), Some("claude"), Some("t7"))), Some(json!({"machine": "box", "session": "s-1", "agent": "claude", "terminal": "t7"})));
        assert_eq!(read_params(&target("local", None, Some("claude"), Some("t9"))), Some(json!({"machine": "local", "terminal": "t9"})));
        assert_eq!(read_params(&target("local", None, None, None)), None);
    }

    #[test]
    fn an_older_ktrl_is_told_apart_from_a_failure() {
        let kind = |error| {
            let HubError::Failed { kind, .. } = failed(error);
            kind
        };
        assert_eq!(kind(RpcError::new(ErrorKind::UnknownMethod, "unknown method push.list")), UNSUPPORTED);
        assert_eq!(kind(RpcError::new(ErrorKind::Internal, "boom")), "internal");
    }
}
