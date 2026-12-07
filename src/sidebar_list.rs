//! A Code sidebar section of flat rows under machine labels, for the kinds that come from a daemon cache
//! and follow the tab's filter: tasks now, and the next taggable kinds the same way. Each kind turns its
//! records into `Entry`s; `lines` groups them, and the window draws the section heading and the rows.

use serde_json::Value;

use crate::daemon::machine_of;
use crate::sessions::filter::Filter;
use crate::ui::Icon;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The id the kind's commands take.
    pub id: String,
    pub machine: String,
    pub title: String,
    pub icon: Icon,
    /// The theme token the icon is drawn in.
    pub tone: &'static str,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Machine(String),
    Entry(Entry),
}

/// Each machine as a label, this computer first, then its entries in the order given.
/// A machine with no entries has no label.
pub fn lines(entries: Vec<Entry>) -> Vec<Line> {
    let mut machines: Vec<String> = Vec::new();
    for e in &entries {
        if !machines.contains(&e.machine) {
            machines.push(e.machine.clone());
        }
    }
    machines.sort_by_key(|m| m != crate::daemon::LOCAL_MACHINE);
    let mut out = Vec::new();
    for machine in machines {
        out.push(Line::Machine(machine.clone()));
        out.extend(entries.iter().filter(|e| e.machine == machine).cloned().map(Line::Entry));
    }
    out
}

/// Whether a task belongs in the Tasks section: one that is still to do. Done and cancelled tasks stay on the Tasks page.
fn open_task(task: &Value) -> bool {
    !matches!(task["status"].as_str(), Some("done" | "cancelled"))
}

/// The tasks still to do that `filter` lets through, in progress first, then the newest.
pub fn tasks<'a>(items: impl IntoIterator<Item = (&'a String, &'a Value)>, filter: &Filter) -> Vec<Entry> {
    let mut picked: Vec<(&String, &Value)> = items
        .into_iter()
        .filter(|(_, t)| open_task(t))
        .filter(|(_, t)| filter.matches_task(machine_of(t), t["repo"].as_str().filter(|r| !r.is_empty()), &crate::session_tags::tags_of(&t["tags"]), t["title"].as_str().unwrap_or_default()))
        .collect();
    picked.sort_by(|(a_id, a), (b_id, b)| {
        let started = |t: &Value| t["status"] != "in_progress";
        let updated = |t: &Value| t["updated_at"].as_str().unwrap_or_default().to_owned();
        (started(a), std::cmp::Reverse(updated(a)), *a_id).cmp(&(started(b), std::cmp::Reverse(updated(b)), *b_id))
    });
    picked
        .into_iter()
        .map(|(id, t)| {
            let status = t["status"].as_str().unwrap_or("open");
            Entry {
                id: id.clone(),
                machine: machine_of(t).to_owned(),
                title: t["title"].as_str().unwrap_or(id).to_owned(),
                icon: if status == "in_progress" { Icon::StatusInProgress } else { Icon::StatusOpen },
                tone: if status == "in_progress" { "accent" } else { "muted" },
                tags: crate::session_tags::tags_of(&t["tags"]),
            }
        })
        .collect()
}

/// How many tasks the Filter dropdown counts: every task still to do, filtered or not, with its machine and tags.
pub fn task_facts<'a>(items: impl IntoIterator<Item = &'a Value>) -> Vec<crate::sessions::filter::InboxFacts> {
    items.into_iter().filter(|t| open_task(t)).map(|t| crate::sessions::filter::InboxFacts { machine: machine_of(t).to_owned(), tags: crate::session_tags::tags_of(&t["tags"]) }).collect()
}

#[cfg(test)]
mod tests {
    use super::{Line, lines, task_facts, tasks};
    use crate::sessions::filter::Filter;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn items() -> BTreeMap<String, Value> {
        BTreeMap::from([
            ("t-old".to_owned(), json!({ "id": "t-old", "title": "Old plan", "status": "open", "updated_at": "2026-12-01T00:00:00Z", "tags": ["project/demo"], "repo": "acme/api" })),
            ("t-new".to_owned(), json!({ "id": "t-new", "title": "New idea", "status": "open", "updated_at": "2026-12-05T00:00:00Z", "tags": [] })),
            ("t-wip".to_owned(), json!({ "id": "t-wip", "title": "Wire it up", "status": "in_progress", "updated_at": "2026-11-01T00:00:00Z", "tags": ["Project/Demo"] })),
            ("t-done".to_owned(), json!({ "id": "t-done", "title": "Shipped", "status": "done", "tags": ["project/demo"] })),
            ("box/t-far".to_owned(), json!({ "id": "box/t-far", "machine": "box", "title": "On the box", "status": "open", "tags": ["project/demo"] })),
        ])
    }

    fn ids(q: &str) -> Vec<String> {
        let items = items();
        lines(tasks(&items, &Filter::parse(q)))
            .into_iter()
            .map(|l| match l {
                Line::Machine(m) => format!("machine {m}"),
                Line::Entry(e) => e.id,
            })
            .collect()
    }

    #[test]
    fn the_section_lists_tasks_to_do_in_progress_first_then_newest_under_their_machine() {
        assert_eq!(ids(""), ["machine local", "t-wip", "t-new", "t-old", "machine box", "box/t-far"], "done tasks stay on the Tasks page");
    }

    #[test]
    fn the_code_filter_narrows_tasks_by_tag_machine_repo_and_title() {
        assert_eq!(ids("tag:project/demo"), ["machine local", "t-wip", "t-old", "machine box", "box/t-far"]);
        assert_eq!(ids("machine:box"), ["machine box", "box/t-far"]);
        assert_eq!(ids("repo:api"), ["machine local", "t-old"], "repo: narrows tasks that name a repo and drops those without one");
        assert_eq!(ids("wire"), ["machine local", "t-wip"]);
        assert_eq!(ids("kind:session"), Vec::<String>::new(), "another kind hides tasks");
        assert_eq!(ids("kind:task status:stopped").len(), 6, "a session status passes tasks through");
    }

    #[test]
    fn the_dropdown_counts_every_task_to_do() {
        let items = items();
        let facts = task_facts(items.values());
        assert_eq!(facts.len(), 4);
        assert_eq!(facts.iter().filter(|f| f.machine == "box").count(), 1);
    }
}
