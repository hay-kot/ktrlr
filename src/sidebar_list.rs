//! A Code sidebar section of flat rows under machine labels, for the kinds that come from a daemon cache
//! and follow the tab's filter: tasks now, and the next taggable kinds the same way. Each kind turns its
//! records into `Entry`s; `lines` groups them, and the window draws the section heading and the rows.

use serde_json::Value;

use crate::daemon::machine_of;
use crate::sessions::filter::{Filter, InboxFacts};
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
pub fn task_facts<'a>(items: impl IntoIterator<Item = &'a Value>) -> Vec<InboxFacts> {
    items.into_iter().filter(|t| open_task(t)).map(|t| InboxFacts { machine: machine_of(t).to_owned(), tags: crate::session_tags::tags_of(&t["tags"]) }).collect()
}

/// The tags of a workspace row of `workspace.list` (or the workspaces topic).
fn tags_of(row: &Value) -> Vec<String> {
    crate::session_tags::tags_of(&row["tags"])
}

/// Every workspace's schedules that `filter` lets through, a schedule by its own tags or its workspace's, by workspace and then
/// by name. A schedule's id is `<workspace id>#<schedule id>`, as `tag.edit` takes it.
pub fn schedules<'a>(workspaces: impl IntoIterator<Item = &'a Value>, filter: &Filter) -> Vec<Entry> {
    let mut out: Vec<(String, Entry)> = Vec::new();
    for row in workspaces {
        let (Some(workspace), machine) = (row["id"].as_str(), machine_of(row)) else { continue };
        let inherited = tags_of(row);
        let place = row["name"].as_str().filter(|n| !n.is_empty()).or(row["key"].as_str()).unwrap_or(workspace).to_owned();
        for schedule in row["schedules"].as_array().into_iter().flatten() {
            let Some(id) = schedule["id"].as_str() else { continue };
            let own = crate::session_tags::tags_of(&schedule["tags"]);
            let both: Vec<String> = own.iter().chain(&inherited).cloned().collect();
            let name = schedule["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id);
            if !filter.matches_schedule(machine, &both, name) {
                continue;
            }
            let disabled = schedule["disabled"].as_bool() == Some(true);
            out.push((
                place.to_lowercase(),
                Entry { id: format!("{workspace}#{id}"), machine: machine.to_owned(), title: format!("{name} \u{b7} {place}"), icon: Icon::Clock, tone: if disabled { "dim" } else { "muted" }, tags: own },
            ));
        }
    }
    out.sort_by(|(a_place, a), (b_place, b)| (a_place, a.title.to_lowercase()).cmp(&(b_place, b.title.to_lowercase())));
    out.into_iter().map(|(_, e)| e).collect()
}

/// The workspaces and their schedules as the Filter dropdown counts them: a workspace by its own tags (it is no kind of its own:
/// its tags reach its chats and schedules), and each schedule.
pub fn workspace_facts<'a>(workspaces: impl IntoIterator<Item = &'a Value>) -> (Vec<InboxFacts>, Vec<InboxFacts>) {
    let (mut own, mut schedules) = (Vec::new(), Vec::new());
    for row in workspaces {
        let machine = machine_of(row).to_owned();
        own.push(InboxFacts { machine: machine.clone(), tags: tags_of(row) });
        for schedule in row["schedules"].as_array().into_iter().flatten() {
            schedules.push(InboxFacts { machine: machine.clone(), tags: crate::session_tags::tags_of(&schedule["tags"]) });
        }
    }
    (own, schedules)
}

/// A schedule id as the Schedules section has it, split into its workspace id and its own id.
pub fn split_schedule(id: &str) -> Option<(&str, &str)> {
    id.rsplit_once('#').filter(|(w, s)| !w.is_empty() && !s.is_empty())
}

/// The `workspace.update` that renames one schedule: the manifest's schedules list is replaced as a whole, so every schedule goes
/// with it as `workspace.list` has it, the one renamed. None when the row has no such schedule.
pub fn rename_schedule(workspace: &Value, schedule: &str, name: &str) -> Option<Value> {
    let all = workspace["schedules"].as_array()?;
    all.iter().any(|s| s["id"] == schedule).then_some(())?;
    let schedules: Vec<Value> = all
        .iter()
        .map(|s| {
            let mut kept = serde_json::json!({ "id": s["id"], "name": s["name"], "cron": s["cron"], "prompt": s["prompt"], "disabled": s["disabled"], "on_missed": s["on_missed"] });
            if s["id"] == schedule {
                kept["name"] = serde_json::json!(name);
            }
            kept
        })
        .collect();
    Some(serde_json::json!({ "workspace": workspace["id"], "schedules": schedules }))
}

#[cfg(test)]
mod tests {
    use super::{Line, lines, rename_schedule, schedules, split_schedule, task_facts, tasks, workspace_facts};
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

    fn workspaces() -> Vec<Value> {
        vec![
            json!({ "id": "local/workspace/home", "machine": "local", "key": "home", "name": "Home", "tags": ["project/demo"], "schedules": [
                { "id": "daily", "name": "Daily", "cron": "0 8 * * *", "prompt": "p", "disabled": false, "on_missed": "run", "tags": [] },
                { "id": "weekly", "name": "", "cron": "0 8 * * 1", "prompt": "q", "disabled": true, "on_missed": "skip", "tags": ["ci"] }] }),
            json!({ "id": "box/workspace/ops", "machine": "box", "key": "ops", "name": "Ops", "tags": [], "schedules": [
                { "id": "backup", "name": "Backup", "cron": "0 2 * * *", "prompt": "b", "disabled": false, "on_missed": "run", "tags": ["project/demo"] },
                { "id": "noise", "name": "Noise", "cron": "* * * * *", "prompt": "n", "disabled": false, "on_missed": "run", "tags": [] }] }),
        ]
    }

    fn schedule_ids(q: &str) -> Vec<String> {
        schedules(&workspaces(), &Filter::parse(q)).into_iter().map(|e| e.id).collect()
    }

    #[test]
    fn a_schedule_matches_by_its_own_tags_or_its_workspaces() {
        assert_eq!(schedule_ids(""), ["local/workspace/home#daily", "local/workspace/home#weekly", "box/workspace/ops#backup", "box/workspace/ops#noise"]);
        assert_eq!(schedule_ids("tag:project/demo"), ["local/workspace/home#daily", "local/workspace/home#weekly", "box/workspace/ops#backup"], "a tagged workspace brings all its schedules");
        assert_eq!(schedule_ids("tag:ci"), ["local/workspace/home#weekly"]);
        assert_eq!(schedule_ids("machine:box backup"), ["box/workspace/ops#backup"]);
        assert_eq!(schedule_ids("kind:chat"), Vec::<String>::new());
        let entries = schedules(&workspaces(), &Filter::default());
        assert_eq!((entries[1].title.as_str(), entries[1].tone), ("weekly \u{b7} Home", "dim"), "a schedule with no name shows its id; a disabled one is dim");
        assert_eq!(entries[1].tags, ["ci"], "the row's tag mark shows its own tags");
    }

    #[test]
    fn workspace_facts_count_each_workspace_and_each_schedule() {
        let (own, schedules) = workspace_facts(&workspaces());
        assert_eq!((own.len(), schedules.len()), (2, 4));
        assert_eq!(own[0].tags, ["project/demo"]);
    }

    #[test]
    fn a_schedule_rename_sends_every_schedule_with_one_name_changed() {
        assert_eq!(split_schedule("box/workspace//srv/gtm#daily"), Some(("box/workspace//srv/gtm", "daily")));
        assert_eq!(split_schedule("box/workspace/ops"), None);
        let update = rename_schedule(&workspaces()[0], "weekly", "Weekly report").unwrap();
        assert_eq!(update["workspace"], "local/workspace/home");
        assert_eq!(update["schedules"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Daily", "Weekly report"]);
        assert_eq!(update["schedules"][1]["on_missed"], "skip", "the rest of each schedule stays");
        assert!(update["schedules"][0].get("tags").is_none(), "tags are not part of the manifest");
        assert_eq!(rename_schedule(&workspaces()[0], "nope", "x"), None);
    }
}
