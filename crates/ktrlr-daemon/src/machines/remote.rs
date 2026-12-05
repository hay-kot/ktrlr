//! What a linked machine's events stream brings in (remote-machines design,
//! Decision 8): its snapshots and events, rewritten to name the machine and
//! republished to this hub's subscribers, and the cache of its sessions that
//! answers while the machine is offline.
//!
//! A remote daemon serves only its own data. Anything it sends that names
//! another machine (it relays one of its own links) is dropped here, so the
//! hub never relays a relay.

use ktrlr_ops::core::machines::LinkState;
use ktrlr_proto::{Event, Message, Missed, Snapshot, Topic, notification};
use ktrlr_tasks::Timestamp;
use serde_json::Value;
use sessions::LOCAL_MACHINE;
use sessions::view::SessionView;

use super::qualify;
use crate::{Inner, State};

/// The cache holds the sessions topic: the remote's session views, as the remote sent them (bare ids).
const SESSIONS: &str = "sessions";

/// The topics the hub asks every machine for.
pub(super) const TOPICS: [&str; 2] = ["sessions", "runs"];

/// The remote's cached session views and when they were true.
pub(crate) fn cached_sessions(state: &State, machine: &str) -> Option<(Timestamp, Vec<Value>)> {
    match state.sessions.snapshot(machine, SESSIONS) {
        Ok(found) => found.and_then(|(as_of, payload)| serde_json::from_str(&payload).ok().map(|rows| (as_of, rows))),
        Err(e) => {
            tracing::error!(machine, error = %e, "cannot read the cache of a machine's sessions");
            None
        }
    }
}

fn save_sessions(state: &mut State, machine: &str, rows: &[Value]) {
    let stored = serde_json::to_string(rows).map_err(|e| e.to_string()).and_then(|payload| state.sessions.put_snapshot(machine, SESSIONS, Timestamp::now(), &payload).map_err(|e| e.to_string()));
    if let Err(e) = stored {
        tracing::error!(machine, error = %e, "cannot cache a machine's sessions");
    }
}

/// Applies one session event to the cache: the row is replaced, or removed when the session no longer holds its name.
fn apply_to_cache(state: &mut State, machine: &str, kind: &str, data: &Value) {
    let Some((_, mut rows)) = cached_sessions(state, machine) else { return };
    let Some(id) = data["id"].as_str() else { return };
    let holds_name = kind != "session.deleted" && serde_json::from_value::<SessionView>(data.clone()).is_ok_and(|view| view.session.state.holds_name());
    rows.retain(|row| row["id"].as_str() != Some(id));
    if holds_name {
        rows.push(data.clone());
    }
    save_sessions(state, machine, &rows);
}

/// The snapshot as this hub's subscribers see it: the machine's name, qualified ids, and only the topics the hub asked for.
fn qualified(machine: &str, mut snapshot: Snapshot) -> Snapshot {
    for row in snapshot.sessions.iter_mut().flatten() {
        qualify::session_view(machine, row);
    }
    for row in snapshot.runs.iter_mut().flatten() {
        qualify::run_detail(machine, row);
    }
    Snapshot { machine: machine.to_owned(), tasks: None, sessions: snapshot.sessions, config: None, runs: snapshot.runs, machines: None, pins: None }
}

/// `method` is `snapshot` for the one a link sends when it comes up, `missed` for one the remote sent after it fell behind.
pub(super) fn apply_snapshot(inner: &Inner, machine: &str, seq: u64, snapshot: Snapshot, method: &str) {
    if snapshot.machine != LOCAL_MACHINE {
        return;
    }
    let mut state = inner.state();
    state.links.seqs.insert(machine.to_owned(), seq);
    if let Some(rows) = &snapshot.sessions {
        save_sessions(&mut state, machine, rows);
    }
    let line = notification(method, serde_json::to_value(Missed { seq, snapshot: qualified(machine, snapshot) }).expect("a snapshot is JSON"));
    state.hub.relay(&[Topic::Sessions, Topic::Runs], line);
}

/// One line of a machine's events stream.
pub(super) fn apply_line(inner: &Inner, machine: &str, text: &str) {
    match Message::parse(text) {
        Ok(Message::Notification { method, params }) if method == "event" => {
            let Ok(event) = serde_json::from_value::<Event>(params) else { return };
            apply_event(inner, machine, event);
        }
        Ok(Message::Notification { method, params }) if method == "missed" => {
            if let Ok(missed) = serde_json::from_value::<Missed>(params) {
                apply_snapshot(inner, machine, missed.seq, missed.snapshot, "missed");
            }
        }
        _ => {}
    }
}

fn apply_event(inner: &Inner, machine: &str, mut event: Event) {
    if event.machine != LOCAL_MACHINE {
        return;
    }
    let topic = if event.kind.starts_with("session.") {
        Topic::Sessions
    } else if event.kind.starts_with("run.") {
        Topic::Runs
    } else {
        return;
    };
    let mut state = inner.state();
    state.links.seqs.insert(machine.to_owned(), event.seq);
    if topic == Topic::Sessions {
        apply_to_cache(&mut state, machine, &event.kind, &event.data);
    }
    qualify::event_data(machine, &event.kind, &mut event.data);
    event.machine = machine.to_owned();
    state.hub.relay(&[topic], notification("event", serde_json::to_value(event).expect("an event is JSON")));
}

/// The cached sessions of every connected machine, as the snapshot each subscriber gets when it starts or falls behind.
/// An offline machine has none: its rows are only in `session.list`, marked stale.
pub(crate) fn remote_snapshots(state: &State, topics: &[Topic]) -> Vec<(u64, Snapshot)> {
    if !(topics.is_empty() || topics.contains(&Topic::Sessions)) {
        return Vec::new();
    }
    state
        .links
        .entries
        .iter()
        .filter(|(_, entry)| entry.link == LinkState::Connected)
        .filter_map(|(name, _)| {
            let (_, rows) = cached_sessions(state, name)?;
            let seq = state.links.seqs.get(name).copied().unwrap_or(0);
            Some((seq, qualified(name, Snapshot { machine: LOCAL_MACHINE.to_owned(), sessions: Some(rows), ..Snapshot::default() })))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_snapshot_keeps_only_the_hubs_topics_and_names_the_machine() {
        let snapshot = Snapshot { machine: "local".into(), tasks: Some(vec![json!({"id": "t-1"})]), sessions: Some(vec![json!({"id": "s-1", "machine": "local", "terminals": []})]), runs: Some(vec![json!({"run": {"id": "r-1", "machine": "local"}, "steps": []})]), ..Snapshot::default() };
        let out = qualified("box", snapshot);
        assert_eq!(out.machine, "box");
        assert!(out.tasks.is_none() && out.config.is_none());
        assert_eq!(out.sessions.unwrap()[0]["id"], "box/s-1");
        assert_eq!(out.runs.unwrap()[0]["run"]["id"], "box/r-1");
    }
}
