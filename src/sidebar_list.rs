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
    /// What the row's tooltip says, when the row has something to explain.
    pub tip: Option<String>,
    /// It is off, so the row draws faded, as an off workflow does.
    pub off: bool,
}

/// Why a plugin job does not fire on its machine, in the words a row's tooltip and the editor's switch row use. None while it runs.
/// `stopped` is the daemon's reason; it only matters for a job whose own switch is on, since a job that is off or new says so itself.
pub fn off_reason(machine: &str, on: bool, new: bool, stopped: Option<&str>) -> Option<String> {
    match (on, new, stopped) {
        (true, _, None) => None,
        (true, _, Some(why)) => Some(format!("Stopped: {why}")),
        (false, true, _) => Some("New: off until you turn it on".to_owned()),
        (false, false, _) => Some(format!("Off on {}", if machine == crate::daemon::LOCAL_MACHINE { "this computer" } else { machine })),
    }
}

/// The reason a row of `workflow.list` or a schedule of `schedule.list` is off on its machine. None when the row carries no job state
/// (`on` missing), so a row from a daemon that does not send it stays as it was.
pub fn off_reason_of(machine: &str, row: &Value) -> Option<String> {
    let on = row["on"].as_bool()?;
    off_reason(machine, on, row["new"].as_bool() == Some(true), row["stopped"].as_str().filter(|s| !s.is_empty()))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Machine(String),
    Entry(Entry),
}

/// Whether a sidebar section labels its machines, given the ones that have rows. It does when there is more than one, or when the
/// only one is not this computer, so another machine's rows are never taken for this computer's and "This computer" never stands
/// alone. Under a one-machine scope the picker already says which machine every row is on.
pub fn labels_machines<'a>(with_rows: impl IntoIterator<Item = &'a str>, one_machine: bool) -> bool {
    let mut names = with_rows.into_iter();
    let (first, second) = (names.next(), names.next());
    !one_machine && (second.is_some() || first.is_some_and(|name| name != crate::daemon::LOCAL_MACHINE))
}

/// The rows of each machine under its `label`, when `labels_machines` says so. A machine that does not answer and has no rows then
/// shows only in the connection strip.
pub fn under_machines<M, R>(groups: Vec<(M, Vec<R>)>, one_machine: bool, name: impl Fn(&M) -> &str, label: impl Fn(M) -> R) -> Vec<R> {
    let labelled = labels_machines(groups.iter().filter(|(_, rows)| !rows.is_empty()).map(|(machine, _)| name(machine)), one_machine);
    groups.into_iter().flat_map(|(machine, rows)| labelled.then(|| label(machine)).into_iter().chain(rows)).collect()
}

/// The entries in the order given, this computer's first, under their machines (`under_machines`).
pub fn lines(entries: Vec<Entry>) -> Vec<Line> {
    let mut machines: Vec<String> = Vec::new();
    for e in &entries {
        if !machines.contains(&e.machine) {
            machines.push(e.machine.clone());
        }
    }
    machines.sort_by_key(|m| m != crate::daemon::LOCAL_MACHINE);
    let of = |machine: &str| entries.iter().filter(|e| e.machine == machine).cloned().map(Line::Entry).collect();
    let groups = machines.into_iter().map(|m| (m.clone(), of(&m))).collect();
    under_machines(groups, crate::machine_scope::one_machine(), |m: &String| m.as_str(), Line::Machine)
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
                tip: None,
                off: false,
            }
        })
        .collect()
}

/// How many tasks the Filter dropdown counts: every task still to do, filtered or not, with its machine and tags.
pub fn task_facts<'a>(items: impl IntoIterator<Item = &'a Value>) -> Vec<InboxFacts> {
    items.into_iter().filter(|t| open_task(t)).map(|t| InboxFacts { machine: machine_of(t).to_owned(), tags: crate::session_tags::tags_of(&t["tags"]) }).collect()
}

/// The most runs the Runs section lists: the daemon keeps 200 finished runs per machine, too many for a sidebar.
pub const RUNS_SHOWN: usize = 50;

/// The id the sessions cache keys a run's session by: bare on this machine, `<machine>/<id>` on another.
fn run_session_key(run: &Value) -> Option<String> {
    let session = run["links"]["session_id"].as_str()?;
    let machine = machine_of(run);
    Some(if machine == crate::daemon::LOCAL_MACHINE || session.contains('/') { session.to_owned() } else { format!("{machine}/{session}") })
}

/// A run's own tags and its session's: a run of a session on a project page is part of that project.
fn run_tags(run: &Value, session_tags: &dyn Fn(&str) -> Vec<String>) -> (Vec<String>, Vec<String>) {
    let own = crate::session_tags::tags_of(&run["tags"]);
    let both = own.iter().cloned().chain(run_session_key(run).map(|k| session_tags(&k)).unwrap_or_default()).collect();
    (own, both)
}

/// The newest runs (`runs`, newest first) that `filter` lets through, at most `RUNS_SHOWN`. `session_tags` gives a session's tags
/// by the key the sessions cache uses.
pub fn runs<'a>(runs: impl IntoIterator<Item = &'a Value>, session_tags: &dyn Fn(&str) -> Vec<String>, filter: &Filter) -> Vec<Entry> {
    runs.into_iter()
        .filter_map(|run| {
            let id = run["id"].as_str()?;
            let status = run["status"].as_str().unwrap_or("queued");
            let title = run["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(id);
            let (own, both) = run_tags(run, session_tags);
            filter.matches_run(machine_of(run), &both, status, title).then(|| Entry {
                id: id.to_owned(),
                machine: machine_of(run).to_owned(),
                title: title.to_owned(),
                icon: Icon::Play,
                tone: crate::status::RunStatus::parse(status).map_or("dim", crate::status::RunStatus::token),
                tags: own,
                tip: None,
                off: false,
            })
        })
        .take(RUNS_SHOWN)
        .collect()
}

/// The runs as the Filter dropdown counts them, by their own tags and their session's.
pub fn run_facts<'a>(runs: impl IntoIterator<Item = &'a Value>, session_tags: &dyn Fn(&str) -> Vec<String>) -> Vec<InboxFacts> {
    runs.into_iter().map(|run| InboxFacts { machine: machine_of(run).to_owned(), tags: run_tags(run, session_tags).1 }).collect()
}

/// A Drive project's repository: `owner/repo` for a repo's project, None for `shared`, `personal` and `workspaces/<name>`.
fn drive_repo(project: &str) -> Option<&str> {
    let project = project.split_once("/drive/").map_or(project, |(_, p)| p);
    (project != "shared" && project != "personal" && !project.starts_with("workspaces/")).then_some(project)
}

/// Whether a tagged Drive path is a document rather than a folder. A tag row does not say, and Drive's documents carry an extension
/// (`.md`, `.html`, a picture's), so a name with one is a document.
pub fn is_drive_document(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|name| name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty()))
}

/// The tagged Drive documents and folders that `filter` lets through, by machine and then by path. A Drive item is listed only once
/// it has a tag, so an empty filter lists every tagged one. Its title is its file name, or its project's for the project folder.
pub fn drive<'a>(items: impl IntoIterator<Item = (&'a String, &'a crate::daemon::DriveTagged)>, filter: &Filter) -> Vec<Entry> {
    items
        .into_iter()
        .filter_map(|(id, item)| {
            let project = item.project.split_once("/drive/").map_or(item.project.as_str(), |(_, p)| p);
            let title = if item.path.is_empty() { project } else { item.path.rsplit('/').next().unwrap_or(&item.path) };
            let name = if item.path.is_empty() { project.to_owned() } else { format!("{project}/{}", item.path) };
            filter.matches_drive(&item.machine, drive_repo(&item.project), &item.tags, &name).then(|| Entry {
                id: id.clone(),
                machine: item.machine.clone(),
                title: title.to_owned(),
                icon: if is_drive_document(&item.path) { Icon::Document } else { Icon::Folder },
                tone: "dim",
                tags: item.tags.clone(),
                tip: None,
                off: false,
            })
        })
        .collect()
}

/// The tagged Drive items as the Filter dropdown counts them.
pub fn drive_facts<'a>(items: impl IntoIterator<Item = &'a crate::daemon::DriveTagged>) -> Vec<InboxFacts> {
    items.into_iter().map(|item| InboxFacts { machine: item.machine.clone(), tags: item.tags.clone() }).collect()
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
            let tip = off_reason_of(machine, schedule);
            out.push((
                place.to_lowercase(),
                Entry {
                    id: format!("{workspace}#{id}"),
                    machine: machine.to_owned(),
                    title: format!("{name} \u{b7} {place}"),
                    icon: Icon::Clock,
                    tone: "muted",
                    tags: own,
                    off: schedule["disabled"].as_bool() == Some(true) || tip.is_some(),
                    tip,
                },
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
    use super::{Line, RUNS_SHOWN, drive, is_drive_document, lines, rename_schedule, run_facts, runs, schedules, split_schedule, task_facts, tasks, workspace_facts};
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
        assert_eq!(ids("machine:box"), ["machine box", "box/t-far"], "another machine's rows always say whose they are");
        assert_eq!(ids("repo:api"), ["t-old"], "repo: narrows tasks that name a repo and drops those without one");
        assert_eq!(ids("wire"), ["t-wip"]);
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
    fn a_job_that_is_off_on_its_machine_fades_with_the_reason_as_its_tooltip() {
        let rows = [
            json!({ "id": "local/workspace/home", "machine": "local", "key": "home", "name": "Home", "schedules": [
            { "id": "a", "name": "A", "on": true, "new": false },
            { "id": "b", "name": "B", "on": false, "new": false, "stopped": "it is switched off on this machine" },
            { "id": "c", "name": "C", "on": false, "new": true, "stopped": "it is new on this machine and not switched on here" },
            { "id": "d", "name": "D", "on": true, "new": false, "stopped": "plugin ops is disabled on this machine" },
            { "id": "e", "name": "E" },
            { "id": "f", "name": "F", "disabled": true, "on": true, "new": false }] }),
            json!({ "id": "box/workspace/ops", "machine": "box", "key": "ops", "name": "Ops", "schedules": [
            { "id": "g", "name": "G", "on": false, "new": false, "stopped": "it is switched off on this machine" }] }),
        ];
        let shown: Vec<(String, bool, Option<String>)> = schedules(&rows, &Filter::default()).into_iter().map(|e| (e.id, e.off, e.tip)).collect();
        let row = |id: &str| shown.iter().find(|(i, _, _)| i == id).unwrap().clone();
        assert_eq!(row("local/workspace/home#a"), ("local/workspace/home#a".to_owned(), false, None));
        assert!(row("local/workspace/home#b").1);
        assert_eq!(row("local/workspace/home#b").2.as_deref(), Some("Off on this computer"));
        assert_eq!(row("local/workspace/home#c").2.as_deref(), Some("New: off until you turn it on"));
        assert_eq!(row("local/workspace/home#d").2.as_deref(), Some("Stopped: plugin ops is disabled on this machine"));
        assert_eq!((row("local/workspace/home#e").1, row("local/workspace/home#e").2), (false, None), "a row with no job state, from an older daemon, is not faded");
        assert_eq!((row("local/workspace/home#f").1, row("local/workspace/home#f").2), (true, None), "the manifest's disabled flag fades it with no tooltip");
        assert_eq!(row("box/workspace/ops#g").2.as_deref(), Some("Off on box"));
    }

    #[test]
    fn a_schedule_matches_by_its_own_tags_or_its_workspaces() {
        assert_eq!(schedule_ids(""), ["local/workspace/home#daily", "local/workspace/home#weekly", "box/workspace/ops#backup", "box/workspace/ops#noise"]);
        assert_eq!(schedule_ids("tag:project/demo"), ["local/workspace/home#daily", "local/workspace/home#weekly", "box/workspace/ops#backup"], "a tagged workspace brings all its schedules");
        assert_eq!(schedule_ids("tag:ci"), ["local/workspace/home#weekly"]);
        assert_eq!(schedule_ids("machine:box backup"), ["box/workspace/ops#backup"]);
        assert_eq!(schedule_ids("kind:chat"), Vec::<String>::new());
        let entries = schedules(&workspaces(), &Filter::default());
        assert_eq!((entries[1].title.as_str(), entries[1].off), ("weekly \u{b7} Home", true), "a schedule with no name shows its id; a disabled one is faded");
        assert_eq!(entries[1].tags, ["ci"], "the row's tag mark shows its own tags");
    }

    #[test]
    fn workspace_facts_count_each_workspace_and_each_schedule() {
        let (own, schedules) = workspace_facts(&workspaces());
        assert_eq!((own.len(), schedules.len()), (2, 4));
        assert_eq!(own[0].tags, ["project/demo"]);
    }

    #[test]
    fn a_tagged_drive_item_matches_by_its_tags_machine_and_its_projects_repo() {
        use crate::daemon::DriveTagged;
        let item = |machine: &str, project: &str, path: &str, tags: &[&str]| DriveTagged {
            machine: machine.into(),
            project: format!("{machine}/drive/{project}"),
            path: path.into(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        };
        let items: BTreeMap<String, DriveTagged> = [
            ("local/drive/hay-kot/ktrlr/plans/a.md", item("local", "hay-kot/ktrlr", "plans/a.md", &["project/demo"])),
            ("box/drive/shared/plans", item("box", "shared", "plans", &["project/demo"])),
            ("local/drive/workspaces/home", item("local", "workspaces/home", "", &["home"])),
        ]
        .into_iter()
        .map(|(id, i)| (id.to_owned(), i))
        .collect();
        let shown = |filter: &str| drive(items.iter(), &Filter::parse(filter)).into_iter().map(|e| (e.id, e.title)).collect::<Vec<_>>();
        assert_eq!(shown("tag:project/demo"), [("box/drive/shared/plans".to_owned(), "plans".to_owned()), ("local/drive/hay-kot/ktrlr/plans/a.md".to_owned(), "a.md".to_owned())]);
        assert_eq!(shown("repo:hay-kot/ktrlr"), [("local/drive/hay-kot/ktrlr/plans/a.md".to_owned(), "a.md".to_owned())], "only a repo's project has a repo");
        assert_eq!(shown("tag:home"), [("local/drive/workspaces/home".to_owned(), "workspaces/home".to_owned())], "a project folder shows its project");
        assert!(shown("kind:run").is_empty());
        assert!(is_drive_document("plans/a.md") && !is_drive_document("plans") && !is_drive_document(".hidden") && !is_drive_document(""));
    }

    #[test]
    fn a_run_matches_by_its_own_tags_or_its_sessions_and_the_newest_are_shown() {
        let run = |id: &str, machine: &str, status: &str, tags: &[&str], session: Option<&str>| json!({ "id": id, "machine": machine, "title": format!("run {id}"), "status": status, "tags": tags, "links": { "session_id": session } });
        let all = [
            run("r-own", "local", "failed", &["project/demo"], None),
            run("r-here", "local", "succeeded", &[], Some("s-1")),
            run("box/r-far", "box", "running", &[], Some("s-1")),
            run("r-plain", "local", "succeeded", &[], None),
        ];
        let session_tags = |key: &str| if key == "s-1" || key == "box/s-9" { vec!["project/demo".to_owned()] } else { Vec::new() };
        let ids = |filter: &str| runs(all.iter(), &session_tags, &Filter::parse(filter)).into_iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids("tag:project/demo"), ["r-own", "r-here"], "box's s-1 is box/s-1, not this machine's s-1");
        assert_eq!(ids("status:failed"), ["r-own"]);
        assert_eq!(ids("kind:task"), Vec::<String>::new());
        let shown = runs(all.iter(), &session_tags, &Filter::parse(""));
        assert_eq!((shown[0].tone, shown[0].tags.clone(), shown[2].tone), ("danger", vec!["project/demo".to_owned()], "working"), "a run's own tags, never its session's, show on its row");
        let many: Vec<Value> = (0..RUNS_SHOWN + 5).map(|i| run(&format!("r-{i}"), "local", "succeeded", &[], None)).collect();
        assert_eq!(runs(many.iter(), &session_tags, &Filter::parse("")).len(), RUNS_SHOWN);
        let facts = run_facts(all.iter(), &session_tags);
        assert_eq!(facts.iter().map(|f| (f.machine.as_str(), f.tags.len())).collect::<Vec<_>>(), [("local", 1), ("local", 1), ("box", 0), ("local", 0)]);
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
