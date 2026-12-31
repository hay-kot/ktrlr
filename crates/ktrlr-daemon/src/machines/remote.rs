//! What a linked machine's events stream brings in (remote-machines design,
//! Decision 8): its snapshots and events, rewritten to name the machine and
//! republished to this hub's subscribers, and the cache of its sessions and
//! tasks that answers while the machine is offline.
//!
//! A remote daemon serves only its own data. Anything it sends that names
//! another machine (it relays one of its own links) is dropped here, so the
//! hub never relays a relay.

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::machines::LinkState;
use ktrlr_proto::{Event, Message, Missed, Snapshot, Topic, notification};
use serde_json::{Value, json};
use sessions::view::SessionView;
use sessions::{LOCAL_MACHINE, NewNotification, NotificationKind, NotificationLevel, NotificationTarget};

use super::{older_agents, qualify};
use crate::{Inner, State, pins};

/// The cache holds a topic's rows as the remote sent them (bare ids). The topic names are the ones of the events stream.
const SESSIONS: &str = "sessions";
const TASKS: &str = "tasks";
const WORKSPACES: &str = "workspaces";
const RUNS: &str = "runs";
const REPOS: &str = "repos";
const TAGS: &str = "tags";
const REVIEWS: &str = "reviews";
const INBOX: &str = "inbox";
const MEMORIES: &str = "memories";
const KV: &str = "kv";
const PLUGINS: &str = "plugins";
const SHARES: &str = "shares";

/// The topics the hub asks every machine for.
const TOPICS: [&str; 5] = ["sessions", "runs", "tasks", "workspaces", "drive"];

/// The topics to ask a machine for: `tags`, `reviews`, `inbox`, `memories`, `kv`, `plugins` and `shares` only from a ktrl that says it has them, since an older one refuses a topic it does not know.
pub(super) fn topics(features: &[String]) -> Vec<&'static str> {
    let mut topics = TOPICS.to_vec();
    for topic in [TAGS, REVIEWS, INBOX, MEMORIES, KV, PLUGINS, SHARES] {
        if features.iter().any(|f| f == topic) {
            topics.push(topic);
        }
    }
    topics
}

fn cached_rows(state: &State, machine: &str, topic: &str) -> Option<(Timestamp, Vec<Value>)> {
    match state.sessions.snapshot(machine, topic) {
        Ok(found) => found.and_then(|(as_of, payload)| serde_json::from_str(&payload).ok().map(|rows| (as_of, rows))),
        Err(e) => {
            tracing::error!(machine, topic, error = %e, "cannot read the cache of a machine");
            None
        }
    }
}

pub(super) fn save_rows(state: &mut State, machine: &str, topic: &str, rows: &[Value]) {
    let stored = serde_json::to_string(rows).map_err(|e| e.to_string()).and_then(|payload| state.sessions.put_snapshot(machine, topic, Timestamp::now(), &payload).map_err(|e| e.to_string()));
    if let Err(e) = stored {
        tracing::error!(machine, topic, error = %e, "cannot cache a machine's rows");
    }
}

/// The remote's cached session views and when they were true.
pub(crate) fn cached_sessions(state: &State, machine: &str) -> Option<(Timestamp, Vec<Value>)> {
    cached_rows(state, machine, SESSIONS)
}

/// The remote's cached run rows and when they were true.
pub(crate) fn cached_runs(state: &State, machine: &str) -> Option<(Timestamp, Vec<Value>)> {
    cached_rows(state, machine, RUNS)
}

/// The remote's cached repositories and when they were true.
pub(crate) fn cached_repos(state: &State, machine: &str) -> Option<(Timestamp, Vec<Value>)> {
    cached_rows(state, machine, REPOS)
}

/// The cache topic whose rows each live answer of `method` replaces whole. Sessions and tasks are kept by their events instead.
pub(super) fn saved_topic(method: &str) -> Option<&'static str> {
    match method {
        "run.list" => Some(RUNS),
        "repo.list" => Some(REPOS),
        _ => None,
    }
}

/// Puts run rows into the cached run list, newest first and no longer than a list can be.
/// `start_one` makes the cache from these rows when the machine has none: a snapshot carries only the runs that have not ended, which beats nothing for a machine that never listed.
fn upsert_runs(state: &mut State, machine: &str, rows: Vec<Value>, start_one: bool) {
    let mut cached = match cached_rows(state, machine, RUNS) {
        Some((_, cached)) => cached,
        None if start_one => Vec::new(),
        None => return,
    };
    for row in rows.into_iter().filter(|row| row["id"].is_string()) {
        cached.retain(|old| old["id"] != row["id"]);
        cached.push(row);
    }
    cached.sort_by(|a, b| (b["created_at"].as_str(), b["id"].as_str()).cmp(&(a["created_at"].as_str(), a["id"].as_str())));
    cached.truncate(ktrlr_ops::core::runs::MAX_LIST_LIMIT);
    save_rows(state, machine, RUNS, &cached);
}

/// The remote's cached tasks and epics and when they were true.
pub(crate) fn cached_tasks(state: &State, machine: &str) -> Option<(Timestamp, Vec<Value>)> {
    cached_rows(state, machine, TASKS)
}

/// The remote's cached memories, as `memory.list` rows of every status and owner, and when they were true.
pub(crate) fn cached_memories(state: &State, machine: &str) -> Option<(Timestamp, Vec<Value>)> {
    cached_rows(state, machine, MEMORIES)
}

/// The repositories the remote tags with `tag`, as its last `tag.changed` events had them.
pub(crate) fn cached_repos_tagged(state: &State, machine: &str, tag: &str) -> Vec<String> {
    let rows = cached_rows(state, machine, TAGS).map(|(_, rows)| rows).unwrap_or_default();
    let tagged = |row: &Value| row["tags"].as_array().is_some_and(|tags| tags.iter().filter_map(Value::as_str).any(|t| t.eq_ignore_ascii_case(tag.trim())));
    rows.iter().filter(|row| row["kind"] == "repo" && tagged(row)).filter_map(|row| row["id"].as_str().map(str::to_owned)).collect()
}

/// The remote's cached workspaces and when they were true.
pub(crate) fn cached_workspaces(state: &State, machine: &str) -> Option<(Timestamp, Vec<Value>)> {
    cached_rows(state, machine, WORKSPACES)
}

/// Applies one session event to the cache: the row is replaced, or removed when the session no longer holds its name.
fn apply_to_cache(state: &mut State, machine: &str, kind: &str, data: &Value) {
    let Some(id) = data["id"].as_str() else { return };
    let view = serde_json::from_value::<SessionView>(data.clone()).ok();
    let holds_name = kind != "session.deleted" && view.as_ref().is_some_and(|view| view.session.state.holds_name());
    // Only the machine's own word ends a pin: a delete event, or a view that parsed and no longer holds the name. The pin is the hub's, so it goes even when the session cache was never filled. A link that is down sends no event, so it never gets here.
    if kind == "session.deleted" || view.as_ref().is_some_and(|view| !view.session.state.holds_name()) {
        pins::forget_session(state, machine, id);
    }
    let Some((_, mut rows)) = cached_sessions(state, machine) else { return };
    rows.retain(|row| row["id"].as_str() != Some(id));
    if holds_name {
        rows.push(data.clone());
    }
    save_rows(state, machine, SESSIONS, &rows);
}

/// Applies one task event to the cache. Comments are not cached: a stale list shows no comments.
fn apply_task_to_cache(state: &mut State, machine: &str, kind: &str, data: &Value) {
    if !matches!(kind, "task.created" | "task.updated" | "task.deleted") {
        return;
    }
    let Some((_, mut rows)) = cached_tasks(state, machine) else { return };
    let Some(id) = data["id"].as_str() else { return };
    rows.retain(|row| row["id"].as_str() != Some(id));
    if kind != "task.deleted" {
        rows.push(data.clone());
    }
    save_rows(state, machine, TASKS, &rows);
}

/// Applies one memory event to the cache. The event carries the memory's whole list row.
fn apply_memory_to_cache(state: &mut State, machine: &str, kind: &str, data: &Value) {
    if !matches!(kind, "memory.created" | "memory.updated" | "memory.deleted") {
        return;
    }
    let Some((_, mut rows)) = cached_memories(state, machine) else { return };
    let Some(id) = data["id"].as_str() else { return };
    rows.retain(|row| row["id"].as_str() != Some(id));
    if kind != "memory.deleted" {
        rows.push(data.clone());
    }
    save_rows(state, machine, MEMORIES, &rows);
}

/// A `tag.changed` of the machine, in the cache of its tagged terminals: the row is replaced, or dropped when it has no tags left.
fn apply_tags_to_cache(state: &mut State, machine: &str, data: &Value) {
    let Some(id) = data["id"].as_str() else { return };
    let mut rows = cached_rows(state, machine, TAGS).map(|(_, rows)| rows).unwrap_or_default();
    rows.retain(|row| row["id"].as_str() != Some(id) || row["kind"] != data["kind"]);
    if data["tags"].as_array().is_some_and(|tags| !tags.is_empty()) {
        rows.push(data.clone());
    }
    save_rows(state, machine, TAGS, &rows);
}

/// A `review.changed` of the machine, in the cache of its session summaries: the session's row is replaced, or dropped when nothing waits.
fn apply_reviews_to_cache(state: &mut State, machine: &str, data: &Value) {
    let Some(session) = data["session"].as_str() else { return };
    let mut rows = cached_rows(state, machine, REVIEWS).map(|(_, rows)| rows).unwrap_or_default();
    rows.retain(|row| row["session"].as_str() != Some(session));
    if data["open"].as_u64().is_some_and(|open| open > 0) || data["unseen"].as_bool() == Some(true) {
        rows.push(json!({ "machine": LOCAL_MACHINE, "session": session, "open": data["open"], "unseen": data["unseen"] }));
    }
    save_rows(state, machine, REVIEWS, &rows);
}

/// An `inbox.changed` of the machine, in the cache of its inbox counts: the inbox's row is replaced.
fn apply_inbox_to_cache(state: &mut State, machine: &str, data: &Value) {
    let Some(inbox) = data["inbox"].as_str() else { return };
    let mut rows = cached_rows(state, machine, INBOX).map(|(_, rows)| rows).unwrap_or_default();
    rows.retain(|row| row["inbox"].as_str() != Some(inbox));
    rows.push(json!({ "machine": LOCAL_MACHINE, "inbox": inbox, "unread": data["unread"], "open": data["open"] }));
    save_rows(state, machine, INBOX, &rows);
}

fn drop_inbox_from_cache(state: &mut State, machine: &str, data: &Value) {
    let Some(inbox) = data["inbox"].as_str() else { return };
    let Some((_, mut rows)) = cached_rows(state, machine, INBOX) else { return };
    rows.retain(|row| row["inbox"].as_str() != Some(inbox));
    save_rows(state, machine, INBOX, &rows);
}

/// A card or a notify node on the machine raised a notification. This daemon's history keeps the row, under the machine's name, so the apps of this
/// daemon show it and its unread count includes it. The machine's own app list is not used: `deliver_to` is the app the machine was told about. `target_url` is validated again, since the hub opens it in the person's browser.
fn append_notify_row(state: &mut State, machine: &str, data: &Value) {
    let Some(title) = data["title"].as_str() else { return };
    let level = data["level"].as_str().and_then(NotificationLevel::parse).unwrap_or(NotificationLevel::Info);
    let text = |key: &str| data[key].as_str().map(str::to_owned);
    // A row keeps bare ids; the machine is its own column.
    let id = |key: &str| text(key).map(|id| id.rsplit('/').next().unwrap_or_default().to_owned());
    let target = NotificationTarget { inbox: id("inbox"), item: id("item"), ..NotificationTarget::default() };
    let new = NewNotification::raised(machine, NotificationKind::Inbox, level, title, text("body"), text("source"), target)
        .delivered_to(text("deliver_to"))
        .opening(text("target_url").and_then(|url| ::inbox::notify::http_url(&url)));
    if let Err(error) = crate::notifications::append(state, &new) {
        tracing::warn!(%machine, error = %error.message, "cannot keep a notification a machine raised");
    }
}

/// A pull request reaction, or a switch summary that did not reach its agent, raised a notification on the machine. This hub keeps its own
/// row, as for an inbox's notify node. An older machine sends no source: its rows are all pull request ones.
fn append_ship_row(state: &mut State, machine: &str, data: &Value) {
    let (Some(title), Some(session)) = (data["title"].as_str(), data["session"].as_str()) else { return };
    let level = data["level"].as_str().and_then(NotificationLevel::parse).unwrap_or(NotificationLevel::Info);
    let source = data["source"].as_str().unwrap_or(crate::ship::SOURCE).to_owned();
    let target = NotificationTarget { agent: data["agent"].as_str().map(str::to_owned), ..NotificationTarget::session(session) };
    let new = NewNotification::raised(machine, NotificationKind::Agent, level, title, data["body"].as_str().map(str::to_owned), Some(source), target)
        .opening(data["target_url"].as_str().and_then(::inbox::notify::http_url));
    if let Err(error) = crate::notifications::append(state, &new) {
        tracing::warn!(%machine, error = %error.message, "cannot keep a pull request notification of a machine");
    }
}

/// The alerts of a session's conversation agents on `machine`. An older ktrl's row has its agents only in its terminals and props.
fn watch_agents(state: &mut State, machine: &str, row: &Value, quiet: bool) {
    let mut row = row.clone();
    older_agents::list_agents(&mut row);
    crate::agent_alerts::linked_session(state, machine, &row, quiet);
}

/// The snapshot as this hub's subscribers see it: the machine's name, qualified ids, and only the topics the hub asked for.
fn qualified(machine: &str, mut snapshot: Snapshot) -> Snapshot {
    for row in snapshot.sessions.iter_mut().flatten() {
        qualify::session_view(machine, row);
    }
    for row in snapshot.runs.iter_mut().flatten() {
        qualify::run_detail(machine, row);
    }
    for row in snapshot.tasks.iter_mut().flatten() {
        qualify::task_item(machine, row);
    }
    for row in snapshot.workspaces.iter_mut().flatten() {
        qualify::workspace_row(machine, row);
    }
    for row in snapshot.tags.iter_mut().flatten() {
        qualify::tag_item(machine, row);
    }
    for row in snapshot.reviews.iter_mut().flatten() {
        qualify::review_summary(machine, row);
    }
    for row in snapshot.inbox.iter_mut().flatten() {
        qualify::inbox_summary(machine, row);
    }
    for row in snapshot.memories.iter_mut().flatten() {
        qualify::memory_row(machine, row);
    }
    Snapshot {
        machine: machine.to_owned(),
        tasks: snapshot.tasks,
        sessions: snapshot.sessions,
        config: None,
        runs: snapshot.runs,
        machines: None,
        pins: None,
        workspaces: snapshot.workspaces,
        tags: snapshot.tags,
        reviews: snapshot.reviews,
        inbox: snapshot.inbox,
        memories: snapshot.memories,
        // The hub's own rows stand for them.
        ship: None,
        inbox_notify: None,
        newest_notification: None,
        asks: None,
    }
}

/// `method` is `snapshot` for the one a link sends when it comes up, `missed` for one the remote sent after it fell behind.
pub(super) fn apply_snapshot(inner: &Inner, machine: &str, seq: u64, snapshot: Snapshot, method: &str) {
    if snapshot.machine != LOCAL_MACHINE {
        return;
    }
    let mut state = inner.state();
    // A link's thread can still hold a line of a machine that was just removed, whose state must not come back.
    if !state.links.entries.contains_key(machine) {
        return;
    }
    state.links.seqs.insert(machine.to_owned(), seq);
    if let Some(rows) = &snapshot.sessions {
        save_rows(&mut state, machine, SESSIONS, rows);
        let listed: Vec<&str> = rows.iter().filter_map(|row| row["id"].as_str()).collect();
        let quiet = state.linked_agents.first_look(machine);
        crate::agent_alerts::keep_linked_sessions(&mut state, machine, |session| listed.contains(&session));
        if method == "snapshot" {
            state.linked_agents.forget_starts(machine);
        }
        for row in rows {
            watch_agents(&mut state, machine, row, quiet);
        }
    }
    if let Some(rows) = &snapshot.ship {
        for row in state.linked_agents.ship_rows.missed(machine, rows, snapshot.newest_notification) {
            append_ship_row(&mut state, machine, &row);
        }
    }
    if let Some(rows) = &snapshot.inbox_notify {
        for row in state.linked_agents.notify_rows.missed(machine, rows, snapshot.newest_notification) {
            append_notify_row(&mut state, machine, &row);
        }
    }
    if let Some(asks) = &snapshot.asks {
        crate::asks::remote_snapshot(&mut state, machine, asks);
    }
    if let Some(rows) = &snapshot.tasks {
        save_rows(&mut state, machine, TASKS, rows);
    }
    if let Some(rows) = &snapshot.workspaces {
        save_rows(&mut state, machine, WORKSPACES, rows);
    }
    if let Some(rows) = &snapshot.tags {
        save_rows(&mut state, machine, TAGS, rows);
    }
    if let Some(rows) = &snapshot.reviews {
        save_rows(&mut state, machine, REVIEWS, rows);
    }
    if let Some(rows) = &snapshot.inbox {
        save_rows(&mut state, machine, INBOX, rows);
    }
    if let Some(rows) = &snapshot.memories {
        save_rows(&mut state, machine, MEMORIES, rows);
    }
    if let Some(details) = &snapshot.runs {
        upsert_runs(&mut state, machine, details.iter().map(|detail| detail["run"].clone()).collect(), true);
    }
    let line = notification(method, serde_json::to_value(Missed { seq, snapshot: qualified(machine, snapshot) }).expect("a snapshot is JSON"));
    state.hub.relay(&[Topic::Sessions, Topic::Runs, Topic::Tasks, Topic::Workspaces, Topic::Tags, Topic::Reviews, Topic::Inbox, Topic::Memories, Topic::Kv], line);
}

/// One line of a machine's events stream.
pub(super) fn apply_line(inner: &Inner, machine: &str, text: &str) {
    match Message::parse(text) {
        Ok(Message::Notification { method, params }) if method == "event" => {
            let Ok(mut event) = serde_json::from_value::<Event>(params) else { return };
            qualify::from_remote(&mut event.data);
            apply_event(inner, machine, event);
        }
        Ok(Message::Notification { method, params }) if method == "missed" => {
            if let Ok(mut missed) = serde_json::from_value::<Missed>(params) {
                qualify::snapshot_from_remote(&mut missed.snapshot);
                apply_snapshot(inner, machine, missed.seq, missed.snapshot, "missed");
            }
        }
        _ => {}
    }
}

/// The topic a machine publishes `kind` under. None for a kind the hub does not relay, such as those of its own `machines` and `pins`.
fn topic_of(kind: &str) -> Option<Topic> {
    let topic = if kind.starts_with("session.") || kind.starts_with("diff.") || kind.starts_with("conversation.") || kind.starts_with("ask.") {
        Topic::Sessions
    } else if kind.starts_with("run.") {
        Topic::Runs
    } else if kind.starts_with("task.") || kind == "task_group.changed" {
        Topic::Tasks
    } else if kind.starts_with("workspace.") || kind.starts_with("schedule.") {
        Topic::Workspaces
    } else if kind.starts_with("drive.") || kind.starts_with("file.") {
        Topic::Drive
    } else if kind.starts_with("tag.") {
        Topic::Tags
    } else if kind.starts_with("review.") {
        Topic::Reviews
    } else if kind.starts_with("inbox.") || kind.starts_with("workflow.") || kind.starts_with("action.") {
        Topic::Inbox
    } else if kind.starts_with("memory.") {
        Topic::Memories
    } else if kind == "ship.notify" {
        Topic::Sessions
    } else if kind.starts_with("kv.") {
        Topic::Kv
    } else if kind.starts_with("plugin.") {
        Topic::Plugins
    } else if kind.starts_with("share.") {
        Topic::Shares
    } else {
        return None;
    };
    Some(topic)
}

fn apply_event(inner: &Inner, machine: &str, mut event: Event) {
    if event.machine != LOCAL_MACHINE {
        return;
    }
    let Some(topic) = topic_of(&event.kind) else { return };
    let mut state = inner.state();
    if !state.links.entries.contains_key(machine) {
        return;
    }
    state.links.seqs.insert(machine.to_owned(), event.seq);
    match topic {
        // A diff event names a session but changes nothing the hub caches about it.
        Topic::Sessions if event.kind == "session.deleted" => {
            apply_to_cache(&mut state, machine, &event.kind, &event.data);
            if let Some(session) = event.data["id"].as_str() {
                crate::agent_alerts::keep_linked_sessions(&mut state, machine, |known| known != session);
            }
        }
        Topic::Sessions if event.kind.starts_with("session.") => {
            apply_to_cache(&mut state, machine, &event.kind, &event.data);
            watch_agents(&mut state, machine, &event.data, false);
        }
        Topic::Sessions if event.kind == "conversation.changed" => state.linked_agents.conversation(machine, &event.data),
        Topic::Sessions if event.kind == "ship.notify" => {
            append_ship_row(&mut state, machine, &event.data);
            state.linked_agents.ship_rows.took(machine, event.data["notification"].as_i64());
        }
        Topic::Sessions if event.kind == "ask.changed" => crate::asks::remote_event(&mut state, machine, &event.data),
        Topic::Tasks => apply_task_to_cache(&mut state, machine, &event.kind, &event.data),
        // The event carries the machine's whole list, so the cache is replaced, not patched.
        Topic::Workspaces => {
            if let Some(Value::Array(rows)) = event.data.get("workspaces") {
                save_rows(&mut state, machine, WORKSPACES, rows);
            }
        }
        Topic::Runs if event.kind != "run.log" => upsert_runs(&mut state, machine, vec![event.data["run"].clone()], false),
        Topic::Tags => apply_tags_to_cache(&mut state, machine, &event.data),
        Topic::Reviews => apply_reviews_to_cache(&mut state, machine, &event.data),
        Topic::Inbox if event.kind == "inbox.changed" => apply_inbox_to_cache(&mut state, machine, &event.data),
        Topic::Inbox if event.kind == "inbox.deleted" => drop_inbox_from_cache(&mut state, machine, &event.data),
        Topic::Inbox if event.kind == "inbox.notify" => {
            append_notify_row(&mut state, machine, &event.data);
            state.linked_agents.notify_rows.took(machine, event.data["notification"].as_i64());
        }
        Topic::Memories => apply_memory_to_cache(&mut state, machine, &event.kind, &event.data),
        _ => {}
    }
    qualify::event_data(machine, &event.kind, &mut event.data);
    event.machine = machine.to_owned();
    state.hub.relay(&[topic], notification("event", serde_json::to_value(event).expect("an event is JSON")));
}

/// The cached sessions and tasks of every connected machine, as the snapshot each subscriber gets when it starts or falls behind.
/// An offline machine has none: its rows are only in `session.list` and `task.list`, marked stale.
pub(crate) fn remote_snapshots(state: &State, topics: &[Topic]) -> Vec<(u64, Snapshot)> {
    let wants = |topic: Topic| topics.is_empty() || topics.contains(&topic);
    // As in a daemon's own snapshot, only a subscriber that names `memories` gets them.
    let wants_memories = topics.contains(&Topic::Memories);
    if !(wants(Topic::Sessions) || wants(Topic::Tasks) || wants(Topic::Workspaces) || wants(Topic::Tags) || wants(Topic::Reviews) || wants(Topic::Inbox) || wants_memories) {
        return Vec::new();
    }
    state
        .links
        .entries
        .iter()
        .filter(|(_, entry)| entry.link == LinkState::Connected)
        .filter_map(|(name, _)| {
            let sessions = wants(Topic::Sessions).then(|| cached_sessions(state, name)).flatten().map(|(_, rows)| rows);
            let tasks = wants(Topic::Tasks).then(|| cached_tasks(state, name)).flatten().map(|(_, rows)| rows);
            let workspaces = wants(Topic::Workspaces).then(|| cached_workspaces(state, name)).flatten().map(|(_, rows)| rows);
            let tags = wants(Topic::Tags).then(|| cached_rows(state, name, TAGS)).flatten().map(|(_, rows)| rows);
            let reviews = wants(Topic::Reviews).then(|| cached_rows(state, name, REVIEWS)).flatten().map(|(_, rows)| rows);
            let inbox = wants(Topic::Inbox).then(|| cached_rows(state, name, INBOX)).flatten().map(|(_, rows)| rows);
            let memories = wants_memories.then(|| cached_memories(state, name)).flatten().map(|(_, rows)| rows);
            if sessions.is_none() && tasks.is_none() && workspaces.is_none() && tags.is_none() && reviews.is_none() && inbox.is_none() && memories.is_none() {
                return None;
            }
            let seq = state.links.seqs.get(name).copied().unwrap_or(0);
            Some((seq, qualified(name, Snapshot { machine: LOCAL_MACHINE.to_owned(), sessions, tasks, workspaces, tags, reviews, inbox, memories, ..Snapshot::default() })))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_snapshot_keeps_only_the_hubs_topics_and_names_the_machine() {
        let snapshot = Snapshot {
            machine: "local".into(),
            tasks: Some(vec![json!({"id": "t-1", "machine": "local", "epic_id": "", "blocker_ids": []})]),
            config: Some(json!({"file": "daemon.json"})),
            sessions: Some(vec![json!({"id": "s-1", "machine": "local", "terminals": []})]),
            runs: Some(vec![json!({"run": {"id": "r-1", "machine": "local"}, "steps": []})]),
            ..Snapshot::default()
        };
        let out = qualified("box", snapshot);
        assert_eq!(out.machine, "box");
        assert!(out.config.is_none());
        let task = &out.tasks.as_ref().unwrap()[0];
        assert_eq!((task["id"].as_str(), task["machine"].as_str(), task["epic_id"].as_str()), (Some("box/t-1"), Some("box"), Some("")));
        assert_eq!(out.sessions.unwrap()[0]["id"], "box/s-1");
        assert_eq!(out.runs.unwrap()[0]["run"]["id"], "box/r-1");
    }

    /// An older ktrl names no row in its `inbox.notify` and lists neither notifications nor asks in its snapshot.
    #[test]
    fn an_older_machines_notifications_and_asks_come_once_also_after_its_update() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        daemon.inner.state().links.entries.insert("box".into(), super::super::Entry::new(None, false));
        let send = |method: &str, params: Value| apply_line(&daemon.inner, "box", &notification(method, params).to_string());
        let event = |kind: &str, data: Value| send("event", json!({"seq": 1, "machine": "local", "type": kind, "data": data}));
        let missed = |snapshot: Value| send("missed", json!({"seq": 2, "snapshot": snapshot}));
        let rows = || {
            let rows = daemon.inner.state().sessions.notifications(None, 100, false, None, Some("box")).unwrap();
            rows.into_iter().rev().map(|row| (row.title, row.read_at.is_none())).collect::<Vec<_>>()
        };
        let row = |title: &str, unread: bool| (title.to_owned(), unread);
        let listed = |id: i64, title: &str| json!({"machine": "local", "title": title, "level": "info", "notification": id});
        let ask = json!({"id": "local/ask-1", "machine": "local", "questions": [{"id": "q1", "question": "Ship it?", "options": [], "other": true}], "status": "pending", "created_at": "2026-12-24T10:00:00Z"});

        // The machine ran a ktrl that lists them before it went back to the older one.
        missed(json!({"machine": "local", "inbox_notify": []}));
        event("inbox.notify", json!({"machine": "local", "title": "First", "level": "info"}));
        event("ask.changed", ask.clone());
        missed(json!({"machine": "local"}));
        let had = [row("First", true), row("An agent asks: Ship it?", true)];
        assert_eq!(rows(), had, "a snapshot that lists no asks ends none");

        missed(json!({"machine": "local", "inbox_notify": [listed(1, "First")], "asks": [ask]}));
        assert_eq!(rows(), had, "the updated machine lists what this hub had");
        missed(json!({"machine": "local", "inbox_notify": [listed(1, "First"), listed(2, "Second")], "asks": []}));
        let after = [row("First", true), row("An agent asks: Ship it?", false), row("Second", true)];
        assert_eq!(rows(), after);
        missed(json!({"machine": "local", "inbox_notify": [listed(1, "First")]}));
        missed(json!({"machine": "local", "inbox_notify": [listed(1, "First"), listed(2, "Second")]}));
        assert_eq!(rows(), after, "a row one list left out is not new in the next");
    }

    #[test]
    fn a_machines_summary_notification_keeps_its_source_and_agent_and_an_older_ones_is_a_pull_requests() {
        let (_dir, daemon) = hub_of_box();
        let event = |data: Value| apply_line(&daemon.inner, "box", &notification("event", json!({"seq": 1, "machine": "local", "type": "ship.notify", "data": data})).to_string());
        event(json!({"machine": "local", "session": "s-1", "agent": "gemini", "source": "switch", "title": "The summary did not reach gemini", "level": "needs", "notification": 1}));
        event(json!({"machine": "local", "session": "s-1", "title": "Checks failed on #4", "level": "error", "notification": 2}));
        let rows = daemon.inner.state().sessions.notifications(None, 100, false, None, Some("box")).unwrap();
        let rows: Vec<_> = rows.into_iter().rev().map(|row| (row.title, row.source, row.target.agent)).collect();
        assert_eq!(rows, [("The summary did not reach gemini".to_owned(), Some("switch".to_owned()), Some("gemini".to_owned())), ("Checks failed on #4".to_owned(), Some("ship".to_owned()), None)]);
    }

    fn hub_of_box() -> (tempfile::TempDir, crate::TestDaemon) {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        daemon.inner.state().links.entries.insert("box".into(), super::super::Entry::new(None, false));
        (dir, daemon)
    }

    fn from_box(daemon: &crate::Daemon, method: &str, mut snapshot: Value) {
        snapshot["machine"] = json!("local");
        apply_snapshot(&daemon.inner, "box", 1, serde_json::from_value(snapshot).unwrap(), method);
    }

    fn titles_of_box(daemon: &crate::Daemon) -> Vec<String> {
        daemon.inner.state().sessions.notifications(None, 100, false, None, Some("box")).unwrap().into_iter().rev().map(|row| row.title).collect()
    }

    fn row_of_box(id: i64, title: &str) -> Value {
        json!({"machine": "local", "title": title, "level": "info", "notification": id})
    }

    fn ask_of_box(id: &str) -> Value {
        json!({"id": id, "machine": "local", "questions": [{"id": "q1", "question": "Ship it?", "options": [], "other": true}], "status": "pending", "created_at": "2026-12-24T10:00:00Z"})
    }

    /// A kind with no topic is dropped without a word, so a view of the hub keeps a linked machine's old rows (t-1xihsdu1).
    #[test]
    fn every_event_of_a_topic_the_hub_asks_for_is_relayed_under_it() {
        fn sources(dir: &std::path::Path, out: &mut Vec<String>) {
            for path in std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(std::fs::read_to_string(path).unwrap());
                }
            }
        }
        let mut texts = Vec::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut texts);
        let every_feature = [TAGS, REVIEWS, INBOX, MEMORIES, KV, PLUGINS, SHARES].map(str::to_owned);
        let asked = topics(&every_feature);
        let mut checked = std::collections::BTreeSet::new();
        for call in texts.iter().flat_map(|text| text.split(".publish(").skip(1)) {
            let Some((topic, rest)) = call.trim_start().strip_prefix("Topic::").and_then(|call| call.split_once(',')) else { continue };
            // A kind held in a variable is not readable here.
            let Some((kind, _)) = rest.trim_start().strip_prefix('"').and_then(|rest| rest.split_once('"')) else { continue };
            if asked.contains(&topic.to_lowercase().as_str()) {
                assert_eq!(topic_of(kind).map(|topic| format!("{topic:?}")).as_deref(), Some(topic), "the hub does not relay {kind} of a linked machine under its topic");
                checked.insert(kind.to_owned());
            }
        }
        assert!(checked.contains("workflow.changed") && checked.contains("inbox.changed"), "the scan found no publish calls: {checked:?}");
    }

    #[test]
    fn a_deleted_inbox_of_a_machine_leaves_its_cached_counts() {
        let (_dir, daemon) = hub_of_box();
        let row = |id: &str| json!({"machine": "local", "inbox": id, "unread": 1, "open": 2});
        from_box(&daemon, "snapshot", json!({"inbox": [row("in-1"), row("in-2")]}));
        apply_line(&daemon.inner, "box", &notification("event", json!({"seq": 2, "machine": "local", "type": "inbox.deleted", "data": {"machine": "local", "inbox": "in-1"}})).to_string());
        let left: Vec<Value> = cached_rows(&daemon.inner.state(), "box", INBOX).unwrap().1.iter().map(|row| row["inbox"].clone()).collect();
        assert_eq!(left, [json!("in-2")]);
    }

    /// The app draws a schedule with no `on` as running, so the hub must not make one up for a daemon that does not send it.
    #[test]
    fn a_schedule_from_a_daemon_that_does_not_send_its_switch_stays_without_one() {
        let (_dir, daemon) = hub_of_box();
        let rows = json!([{"id": "local/workspace/home", "machine": "local", "key": "home", "name": "Home", "schedules": [{"id": "daily", "name": "Daily", "new": false}]}]);
        let schedule = || cached_workspaces(&daemon.inner.state(), "box").unwrap().1[0]["schedules"][0].clone();
        from_box(&daemon, "snapshot", json!({"workspaces": rows}));
        assert_eq!((schedule()["id"].as_str(), schedule().get("on")), (Some("daily"), None));
        let mut renamed = rows.clone();
        renamed[0]["schedules"][0]["name"] = json!("Nightly");
        let changed = json!({"machine": "local", "ids": ["local/workspace/home"], "workspaces": renamed});
        apply_line(&daemon.inner, "box", &notification("event", json!({"seq": 2, "machine": "local", "type": "workspace.changed", "data": changed})).to_string());
        assert_eq!((schedule()["name"].as_str(), schedule().get("on")), (Some("Nightly"), None));
    }

    #[test]
    fn a_link_that_comes_back_brings_what_was_raised_while_it_was_down() {
        let (_dir, daemon) = hub_of_box();
        from_box(&daemon, "snapshot", json!({"inbox_notify": [row_of_box(1, "Old")], "asks": []}));
        from_box(&daemon, "snapshot", json!({"inbox_notify": [row_of_box(1, "Old"), row_of_box(2, "New")], "asks": [ask_of_box("ask-1")]}));
        assert_eq!(titles_of_box(&daemon), ["New", "An agent asks: Ship it?"]);
    }

    #[test]
    fn a_machine_whose_ids_started_again_loses_no_new_notification_and_repeats_no_old_one() {
        let (_dir, daemon) = hub_of_box();
        let listed = |rows: &[(i64, &str)], newest: i64| json!({"inbox_notify": rows.iter().map(|(id, title)| row_of_box(*id, title)).collect::<Vec<_>>(), "newest_notification": newest});
        from_box(&daemon, "snapshot", listed(&[(30, "Had"), (50, "Had too")], 50));
        from_box(&daemon, "snapshot", listed(&[(30, "Had")], 30));
        assert_eq!(titles_of_box(&daemon), [""; 0], "a restored backup lists what the hub had");
        from_box(&daemon, "missed", listed(&[(30, "Had"), (31, "After a restore")], 31));
        from_box(&daemon, "snapshot", listed(&[], 0));
        from_box(&daemon, "missed", listed(&[(1, "After a rebuild")], 1));
        assert_eq!(titles_of_box(&daemon), ["After a restore", "After a rebuild"]);
    }

    #[test]
    fn an_ask_that_waits_is_raised_once_also_when_its_row_left_the_history() {
        let (_dir, daemon) = hub_of_box();
        from_box(&daemon, "snapshot", json!({"asks": [ask_of_box("ask-1")]}));
        for n in 0..1000 {
            let new = NewNotification::raised(LOCAL_MACHINE, NotificationKind::Agent, NotificationLevel::Info, format!("n{n}"), None, None, NotificationTarget::default());
            crate::notifications::append(&mut daemon.inner.state(), &new).unwrap();
        }
        assert_eq!(titles_of_box(&daemon), [""; 0], "the history dropped the row");
        from_box(&daemon, "missed", json!({"asks": [ask_of_box("ask-1")]}));
        assert_eq!(titles_of_box(&daemon), [""; 0], "the ask alerted again");
    }

    #[test]
    fn a_list_longer_than_the_history_raises_only_its_newest_rows() {
        let (_dir, daemon) = hub_of_box();
        let last_row = || daemon.inner.state().sessions.newest_notification().unwrap();
        from_box(&daemon, "snapshot", json!({"asks": (0..1200).map(|n| ask_of_box(&format!("ask-{n}"))).collect::<Vec<_>>()}));
        assert_eq!(last_row(), 1000);
        from_box(&daemon, "snapshot", json!({"inbox_notify": [], "asks": []}));
        from_box(&daemon, "missed", json!({"inbox_notify": (1..=1200).map(|n| row_of_box(n, &format!("n{n}"))).collect::<Vec<_>>()}));
        assert_eq!(last_row(), 2000);
        assert_eq!(titles_of_box(&daemon).last().unwrap(), "n1200");
    }

    #[test]
    fn the_mark_is_the_machines_last_id_also_when_it_is_not_listed() {
        let (_dir, daemon) = hub_of_box();
        from_box(&daemon, "snapshot", json!({"inbox_notify": [row_of_box(30, "Had")], "newest_notification": 50}));
        from_box(&daemon, "snapshot", json!({"inbox_notify": [row_of_box(30, "Had"), row_of_box(35, "Restored")], "newest_notification": 40}));
        assert_eq!(titles_of_box(&daemon), [""; 0]);
    }
}
