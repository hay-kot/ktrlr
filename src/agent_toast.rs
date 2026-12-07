//! What an agent's "finished" or "needs you" toast says (t-8mbryxol): the session by its name, not the
//! checkout folder; what it finished or what it waits on; and its repo, agent and, off this computer,
//! its machine. Built from what the app already holds (core's terminal record and the daemon's sessions
//! and tasks), so a toast never waits on a round trip.

use crate::model::Alert;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What is known about the agent when it finishes or blocks.
#[derive(Default)]
pub struct Facts<'a> {
    /// The program's name ("Claude"), or the terminal's own name.
    pub agent: &'a str,
    /// The daemon session that owns the terminal.
    pub session: Option<&'a Value>,
    /// The title of the session's task in progress.
    pub task: Option<&'a str>,
    /// The agent's own status line: on a block, what it waits on ("approve Bash: rm x").
    pub msg: Option<&'a str>,
    /// The terminal's title, which agents set to what the conversation is about.
    pub topic: Option<&'a str>,
    /// Where the pane is ("ktrlr-9iijiy / 1"), for an agent outside any session.
    pub place: Option<&'a str>,
    /// The machine, when it is not this computer.
    pub machine: Option<&'a str>,
}

/// The toast: `{title, body, detail, level}`.
pub fn notification(alert: Alert, f: &Facts) -> Value {
    let text = |s: Option<&str>| s.map(clean).filter(|s| !s.is_empty());
    let session = f
        .session
        .and_then(|s| s["name"].as_str())
        .filter(|s| !s.is_empty());
    let who = session.unwrap_or(f.agent);
    let (title, level, body) = match alert {
        Alert::Blocked => (
            format!("{who} needs you"),
            "needs",
            text(f.msg).or_else(|| text(f.task)),
        ),
        Alert::Done => (
            format!("{who} finished"),
            "info",
            text(f.task).or_else(|| text(f.topic)),
        ),
        Alert::Exited => (
            format!("{who} stopped"),
            "info",
            text(f.task).or_else(|| text(f.topic)),
        ),
    };
    let repo = f
        .session
        .and_then(|s| s["repo"].as_str())
        .filter(|s| !s.is_empty());
    let detail: Vec<&str> = if session.is_some() {
        repo.into_iter().chain([f.agent]).chain(f.machine).collect()
    } else {
        f.machine.into_iter().collect()
    };
    let body = body.or_else(|| {
        session
            .is_none()
            .then(|| f.place.map(str::to_owned))
            .flatten()
    });
    json!({ "title": title, "body": body, "detail": (!detail.is_empty()).then(|| detail.join(" · ")), "level": level })
}

/// Drops the status glyph an agent puts before its title ("✳ Fix the build"), as the tab bars do.
fn clean(s: &str) -> String {
    s.trim_start_matches(|c: char| !c.is_alphanumeric() && !"([{\"'`~/".contains(c))
        .trim()
        .to_owned()
}

/// The session that owns a terminal (its `ktrlr.session` label, named on the terminal's machine), and that
/// session's task in progress, from the daemon's caches.
pub fn session_and_task(
    record: Option<&Value>,
    machine: Option<&str>,
) -> (Option<Value>, Option<String>) {
    crate::daemon::with_sessions_and_tasks(|s, t| find(record, machine, &s.items, &t.items))
}

fn find(
    record: Option<&Value>,
    machine: Option<&str>,
    sessions: &BTreeMap<String, Value>,
    tasks: &BTreeMap<String, Value>,
) -> (Option<Value>, Option<String>) {
    let Some(id) = record
        .and_then(|r| r.pointer("/labels/ktrlr.session"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return (None, None);
    };
    let Some(session) = sessions.get(&crate::mirror::qualify(id, machine)).cloned() else {
        return (None, None);
    };
    let on = machine.unwrap_or(crate::daemon::LOCAL_MACHINE);
    let task = tasks
        .values()
        .filter(|t| {
            t["session_id"].as_str() == Some(id)
                && t["status"] == "in_progress"
                && t["machine"]
                    .as_str()
                    .unwrap_or(crate::daemon::LOCAL_MACHINE)
                    == on
        })
        .max_by_key(|t| t["updated_at"].as_str().unwrap_or_default().to_owned())
        .and_then(|t| t["title"].as_str().map(str::to_owned));
    (Some(session), task)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Value {
        json!({ "id": "s-1", "name": "ktrlr-gate", "repo": "hay-kot/ktrlr", "machine": "local" })
    }

    #[test]
    fn a_finished_session_says_its_name_its_work_and_its_repo() {
        let s = session();
        let f = Facts {
            agent: "Claude",
            session: Some(&s),
            task: Some("Fix the sidebar rows"),
            topic: Some("✳ Sidebar pass"),
            place: Some("ktrlr-9iijiy / 1"),
            ..Default::default()
        };
        assert_eq!(
            notification(Alert::Done, &f),
            json!({ "title": "ktrlr-gate finished", "body": "Fix the sidebar rows", "detail": "hay-kot/ktrlr · Claude", "level": "info" })
        );
        let f = Facts { task: None, ..f };
        assert_eq!(
            notification(Alert::Done, &f)["body"],
            "Sidebar pass",
            "the conversation's title, without its glyph"
        );
        assert_eq!(
            notification(Alert::Exited, &f)["title"],
            "ktrlr-gate stopped",
            "an agent that ended mid-work"
        );
    }

    #[test]
    fn a_blocked_session_says_what_it_waits_on_and_looks_different() {
        let s = session();
        let f = Facts {
            agent: "Claude",
            session: Some(&s),
            task: Some("Fix the sidebar rows"),
            msg: Some("approve Bash: rm -rf target"),
            ..Default::default()
        };
        let n = notification(Alert::Blocked, &f);
        assert_eq!(
            (n["title"].as_str(), n["body"].as_str(), n["level"].as_str()),
            (
                Some("ktrlr-gate needs you"),
                Some("approve Bash: rm -rf target"),
                Some("needs")
            )
        );
        assert_ne!(n["level"], notification(Alert::Done, &f)["level"]);
    }

    #[test]
    fn another_machines_session_names_its_machine() {
        let s = session();
        let f = Facts {
            agent: "Claude",
            session: Some(&s),
            machine: Some("box"),
            ..Default::default()
        };
        assert_eq!(
            notification(Alert::Done, &f)["detail"],
            "hay-kot/ktrlr · Claude · box"
        );
    }

    #[test]
    fn an_agent_outside_any_session_keeps_its_place() {
        let f = Facts {
            agent: "Claude",
            place: Some("~ / 2"),
            ..Default::default()
        };
        assert_eq!(
            notification(Alert::Done, &f),
            json!({ "title": "Claude finished", "body": "~ / 2", "detail": null, "level": "info" })
        );
    }

    #[test]
    fn the_session_and_its_task_in_progress_come_by_the_terminals_label() {
        let sessions = BTreeMap::from([
            ("s-1".to_owned(), session()),
            (
                "box/s-1".to_owned(),
                json!({ "id": "s-1", "name": "remote", "machine": "box" }),
            ),
        ]);
        let tasks = BTreeMap::from([
            (
                "t-1".to_owned(),
                json!({ "machine": "local", "title": "Old", "status": "done", "session_id": "s-1", "updated_at": "2026-12-05T10:00:00Z" }),
            ),
            (
                "t-2".to_owned(),
                json!({ "machine": "local", "title": "Fix the sidebar rows", "status": "in_progress", "session_id": "s-1", "updated_at": "2026-12-05T11:00:00Z" }),
            ),
            (
                "box/t-3".to_owned(),
                json!({ "machine": "box", "title": "Remote work", "status": "in_progress", "session_id": "s-1", "updated_at": "2026-12-05T12:00:00Z" }),
            ),
        ]);
        let record = json!({ "labels": { "ktrlr.session": "s-1" } });
        let (s, task) = find(Some(&record), None, &sessions, &tasks);
        assert_eq!(
            (s.map(|s| s["name"].clone()), task.as_deref()),
            (Some(json!("ktrlr-gate")), Some("Fix the sidebar rows"))
        );
        let (s, task) = find(Some(&record), Some("box"), &sessions, &tasks);
        assert_eq!(
            (s.map(|s| s["name"].clone()), task.as_deref()),
            (Some(json!("remote")), Some("Remote work")),
            "the same id on another machine is another session"
        );
        assert_eq!(
            find(Some(&json!({ "labels": {} })), None, &sessions, &tasks),
            (None, None)
        );
    }
}
