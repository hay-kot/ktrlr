//! The nodes that start work: `chat` starts an unattended chat in an agent workspace, `session` starts a code session, and `task`
//! files a task for agents to pick up.
//!
//! Each takes the messages that reach it and starts once per message `id`, ever. Its first poll only records the ids it sees, so
//! wiring a node to a source that already holds items starts nothing. A node keeps at most `max_live` of its sessions active or
//! creating; a message over the cap stays unrecorded, so a later poll starts it, except a cron due time, which the daemon skips. A
//! cron due time that came while the workflow was off starts nothing either. A task is not live work, so a task node has no
//! `max_live`. A start does not wait for the session to end, and
//! the node has no output port: the run and the session record are what it leaves.
//!
//! This crate reads the node and keeps the record of what it started; the daemon starts the sessions.

/// The `max_live` of a chat node with none: one at a time, as a schedule runs.
pub const DEFAULT_CHAT_MAX_LIVE: usize = 1;
pub const DEFAULT_SESSION_MAX_LIVE: usize = 3;
pub const MAX_LIVE: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub enum Start {
    Chat(Chat),
    Session(SessionStart),
    Task(TaskStart),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chat {
    /// The workspace's key: the last part of its id (`box/workspace/homelab` is `homelab`).
    pub workspace: String,
    /// The machine the workspace is on. None: the workflow's own.
    pub machine: Option<String>,
    /// A template over the message: see `template.rs`.
    pub prompt: String,
    pub max_live: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionStart {
    /// A template for the git remote to clone.
    pub remote: String,
    /// The machine to start the session on. None: the workflow's own.
    pub machine: Option<String>,
    /// The agent command. None: what `session.create` picks.
    pub agent: Option<String>,
    /// A template for the agent's first message.
    pub prompt: Option<String>,
    /// A template for the id of a task the session is assigned to. An empty result assigns none.
    pub task: Option<String>,
    pub tags: Vec<String>,
    pub max_live: usize,
}

/// A task filed for each message. Every text but `parent` and `tags` is a template over the message.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskStart {
    pub title: String,
    pub desc: Option<String>,
    /// `owner/repo`. An empty result files the task with no repo.
    pub repo: Option<String>,
    /// The id of the epic or task to file it under, as written. None: the task is a root item, an epic, since a task needs a parent.
    pub parent: Option<String>,
    pub tags: Vec<String>,
    /// The id of a session to assign the task to. An empty result assigns none.
    pub assignee: Option<String>,
    /// The machine to file it on. None: the parent's, else the workflow's.
    pub machine: Option<String>,
}

impl Start {
    pub fn type_name(&self) -> &'static str {
        match self {
            Start::Chat(_) => "chat",
            Start::Session(_) => "session",
            Start::Task(_) => "task",
        }
    }

    /// The most sessions the node keeps live at once. None for a task node: a task is not live work.
    pub fn max_live(&self) -> Option<usize> {
        match self {
            Start::Chat(chat) => Some(chat.max_live),
            Start::Session(session) => Some(session.max_live),
            Start::Task(_) => None,
        }
    }

    pub fn machine(&self) -> Option<&str> {
        match self {
            Start::Chat(chat) => chat.machine.as_deref(),
            Start::Session(session) => session.machine.as_deref(),
            Start::Task(task) => task.machine.as_deref(),
        }
    }
}

/// `max_live` as written, or the default; between 1 and `MAX_LIVE`.
pub(crate) fn max_live(written: Option<usize>, default: usize) -> Result<usize, String> {
    match written {
        None => Ok(default),
        Some(count) if (1..=MAX_LIVE).contains(&count) => Ok(count),
        Some(_) => Err(format!("max_live is between 1 and {MAX_LIVE}")),
    }
}

/// A machine name as written: trimmed, None when empty, and refused when it holds a `/`.
pub(crate) fn machine(written: Option<String>) -> Result<Option<String>, String> {
    let machine = written.map(|machine| machine.trim().to_owned()).filter(|machine| !machine.is_empty());
    if machine.as_deref().is_some_and(|machine| machine.contains('/') || machine.contains(char::is_whitespace)) {
        return Err(format!("machine {:?} is a machine's name, as machine.list shows it", machine.unwrap_or_default()));
    }
    Ok(machine)
}

/// The messages a start node takes from one poll, in order, with the first of each id. A message with no id is left out: there is
/// nothing to dedupe it on.
pub fn candidates<'a>(messages: &'a [serde_json::Value], started: &std::collections::HashSet<String>) -> Vec<(String, &'a serde_json::Value)> {
    let mut seen = std::collections::HashSet::new();
    messages.iter().filter_map(|message| crate::notify::occurrence(message).map(|(id, _)| (id, message))).filter(|(id, _)| !started.contains(id) && seen.insert(id.clone())).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::*;

    #[test]
    fn candidates_drop_started_ids_repeats_and_messages_with_no_id() {
        let messages = [json!({"id": "a"}), json!({"id": "b"}), json!({"id": "a", "title": "again"}), json!({"title": "no id"}), json!({"id": "c"})];
        let started = HashSet::from(["b".to_owned()]);
        let ids: Vec<String> = candidates(&messages, &started).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["a", "c"]);
    }

    #[test]
    fn max_live_has_a_default_and_bounds() {
        assert_eq!(max_live(None, 3), Ok(3));
        assert_eq!(max_live(Some(1), 3), Ok(1));
        assert!(max_live(Some(0), 3).is_err() && max_live(Some(MAX_LIVE + 1), 3).is_err());
    }
}
