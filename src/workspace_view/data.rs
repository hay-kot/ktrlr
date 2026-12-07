//! What the editor reads from the daemon and what it sends back. Every call
//! blocks, so the view runs them on the background executor; tests supply
//! their own `Backend`.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::new_session::Failure;

/// `workspace.show`: the row, its context and what it names that the machine lacks.
#[derive(Clone, Debug, PartialEq)]
pub struct Detail {
    pub id: String,
    pub machine: String,
    pub name: String,
    pub external: bool,
    pub path: String,
    pub command: String,
    pub mcps: Vec<String>,
    pub skills: Vec<String>,
    pub problems: Vec<String>,
    pub context: String,
    pub missing_mcps: Vec<String>,
    pub missing_packages: Vec<String>,
    pub schedules: Vec<ScheduleSpec>,
}

/// One schedule as the manifest holds it: what the editor writes back, not the runtime state `schedule.list` has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScheduleSpec {
    pub id: String,
    /// Empty when the manifest names none, so an untouched row never writes its id back as a name.
    pub name: String,
    pub cron: String,
    pub prompt: String,
    pub disabled: bool,
    pub skip_missed: bool,
}

impl ScheduleSpec {
    fn from_json(v: &Value) -> Option<ScheduleSpec> {
        let id = v["id"].as_str().filter(|i| !i.is_empty())?.to_owned();
        // Trimmed as the form reads its fields: a YAML block prompt ends in a newline, and keeping it would make an untouched workspace look edited.
        let trimmed = |key: &str| v[key].as_str().unwrap_or_default().trim().to_owned();
        Some(ScheduleSpec {
            name: unnamed(&id, trimmed("name")),
            cron: trimmed("cron"),
            prompt: trimmed("prompt"),
            id,
            disabled: v["disabled"] == true,
            skip_missed: v["on_missed"] == "skip",
        })
    }
}

/// The name a row keeps: none when it is only the id, which the daemon shows anyway.
pub fn unnamed(id: &str, name: String) -> String {
    if name == id { String::new() } else { name }
}

/// The first thing wrong with the list, in the order a person fills a row, or `None` when the daemon can take it.
pub fn schedule_problem(list: &[ScheduleSpec]) -> Option<String> {
    for (at, s) in list.iter().enumerate() {
        if s.id.is_empty() {
            return Some(super::strings::SCHEDULE_NEEDS_ID.to_owned());
        }
        if !s
            .id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        {
            return Some(super::strings::schedule_bad_id(&s.id));
        }
        if list[..at].iter().any(|o| o.id == s.id) {
            return Some(super::strings::schedule_duplicate_id(&s.id));
        }
        if s.cron.split_whitespace().count() != 5 {
            return Some(super::strings::schedule_bad_cron(&s.id));
        }
        if s.prompt.trim().is_empty() {
            return Some(super::strings::schedule_needs_prompt(&s.id));
        }
    }
    None
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}

impl Detail {
    /// `None` without an id and a machine: guessing `local` would edit another machine's folder.
    pub fn from_json(v: &Value) -> Option<Detail> {
        Some(Detail {
            id: v["id"].as_str().filter(|i| !i.is_empty())?.to_owned(),
            machine: v["machine"].as_str().filter(|m| !m.is_empty())?.to_owned(),
            name: text(v, "name"),
            external: v["external"] == true,
            path: text(v, "path"),
            command: text(v, "command"),
            mcps: strings(v, "mcps"),
            skills: strings(v, "skills"),
            problems: strings(v, "problems"),
            context: text(v, "context"),
            missing_mcps: strings(v, "missing_mcps"),
            missing_packages: strings(v, "missing_packages"),
            schedules: v["schedules"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(ScheduleSpec::from_json)
                .collect(),
        })
    }
}

/// How a schedule's newest fire went, from `schedule.list`.
#[derive(Clone, Debug, PartialEq)]
pub struct LastFire {
    /// RFC 3339, as the daemon writes it.
    pub at: String,
    /// `running`, `ended` or `failed`.
    pub status: String,
    pub error: Option<String>,
}

/// One row of `schedule.list`: only what the editor shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub workspace: String,
    pub id: String,
    pub name: String,
    pub cron: String,
    pub paused: bool,
    /// Off in the manifest: it never fires and the actions do not apply.
    pub disabled: bool,
    pub enabled_here: bool,
    /// The host name of the machine that fires it; absent until a machine has taken the schedule.
    pub owner: Option<String>,
    /// Whether the machine that answered is the owner.
    pub owned_here: bool,
    /// The first of the times it comes due, as the daemon writes it.
    pub next: Option<String>,
    pub last: Option<LastFire>,
}

impl Schedule {
    /// `None` without a workspace and an id: a row that names neither cannot be matched or acted on.
    pub fn from_json(v: &Value) -> Option<Schedule> {
        let id = v["id"].as_str().filter(|i| !i.is_empty())?.to_owned();
        let last = v["last"].as_object().and_then(|_| {
            Some(LastFire {
                at: v["last"]["at"].as_str()?.to_owned(),
                status: text(&v["last"], "status"),
                error: v["last"]["error"]
                    .as_str()
                    .filter(|e| !e.is_empty())
                    .map(str::to_owned),
            })
        });
        Some(Schedule {
            workspace: v["workspace"]
                .as_str()
                .filter(|w| !w.is_empty())?
                .to_owned(),
            name: v["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map_or_else(|| id.clone(), str::to_owned),
            id,
            cron: text(v, "cron"),
            paused: v["paused"] == true,
            disabled: v["disabled"] == true,
            // A daemon that does not say it is off here still fires it.
            enabled_here: v["enabled_here"] != false,
            owner: v["owner"]
                .as_str()
                .filter(|o| !o.is_empty())
                .map(str::to_owned),
            owned_here: v["owned_here"] == true,
            next: v["next"]
                .as_array()
                .and_then(|t| t.first())
                .and_then(Value::as_str)
                .map(str::to_owned),
            last,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpOption {
    pub id: String,
    pub transport: String,
    pub shipped: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PackageOption {
    pub name: String,
    pub skills: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub id: String,
    pub label: String,
    pub command: String,
}

/// `workspace.library`: what a workspace on one machine can pick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub mcps: Vec<McpOption>,
    pub packages: Vec<PackageOption>,
    pub presets: Vec<Preset>,
}

impl Library {
    pub fn from_json(v: &Value) -> Library {
        let rows = |key: &str| v[key].as_array().cloned().unwrap_or_default();
        Library {
            mcps: rows("mcps")
                .iter()
                .map(|m| McpOption {
                    id: text(m, "id"),
                    transport: text(m, "transport"),
                    shipped: m["shipped"] == true,
                })
                .filter(|m| !m.id.is_empty())
                .collect(),
            packages: rows("packages")
                .iter()
                .map(|p| PackageOption {
                    name: text(p, "name"),
                    skills: strings(p, "skills"),
                })
                .filter(|p| !p.name.is_empty())
                .collect(),
            presets: rows("presets")
                .iter()
                .map(|p| Preset {
                    id: text(p, "id"),
                    label: text(p, "label"),
                    command: text(p, "command"),
                })
                .filter(|p| !p.id.is_empty())
                .collect(),
        }
    }
}

/// What the form holds, to compare with what the daemon sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    pub name: String,
    pub command: String,
    pub mcps: Vec<String>,
    pub skills: Vec<String>,
    pub context: String,
    pub schedules: Vec<ScheduleSpec>,
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.iter().collect::<BTreeSet<_>>() == b.iter().collect::<BTreeSet<_>>()
}

fn schedule_input(s: &ScheduleSpec) -> Value {
    let mut row = json!({ "id": s.id, "cron": s.cron, "prompt": s.prompt, "disabled": s.disabled, "on_missed": if s.skip_missed { "skip" } else { "run" } });
    if !s.name.trim().is_empty() {
        row["name"] = json!(s.name.trim());
    }
    row
}

/// `workspace.update` params with only the fields the person changed, or `None` when nothing changed.
pub fn update_input(base: &Detail, form: &Form) -> Option<Value> {
    let mut input = json!({ "workspace": base.id });
    let mut changed = false;
    let mut set = |key: &str, value: Value| {
        input[key] = value;
        changed = true;
    };
    if form.name != base.name {
        set("name", json!(form.name));
    }
    if form.command != base.command {
        set("command", json!(form.command));
    }
    if !same_set(&form.mcps, &base.mcps) {
        set("mcps", json!(form.mcps));
    }
    if !same_set(&form.skills, &base.skills) {
        set("skills", json!(form.skills));
    }
    if form.context != base.context {
        set("context", json!(form.context));
    }
    if form.schedules != base.schedules {
        set(
            "schedules",
            Value::Array(form.schedules.iter().map(schedule_input).collect()),
        );
    }
    changed.then_some(input)
}

/// `workspace.create` params. The context is left out when empty.
pub fn create_input(machine: &str, dir: &str, form: &Form) -> Value {
    let mut input = json!({ "machine": machine, "dir": dir, "name": form.name, "command": form.command, "mcps": form.mcps, "skills": form.skills });
    if !form.context.trim().is_empty() {
        input["context"] = json!(form.context);
    }
    input
}

pub trait Backend: Send + Sync + 'static {
    /// The machines linked to this one, as `machine.list` has them. `local` is not in it.
    fn machines(&self) -> Vec<Value>;
    fn show(&self, id: &str) -> Result<Detail, Failure>;
    fn library(&self, machine: &str) -> Result<Library, Failure>;
    fn create(&self, input: Value) -> Result<Value, Failure>;
    fn update(&self, input: Value) -> Result<Value, Failure>;
    fn add(&self, input: Value) -> Result<Value, Failure>;
    /// Every schedule on `machine`; the view keeps the rows of its own workspace.
    fn schedules(&self, machine: &str) -> Result<Vec<Schedule>, Failure>;
    /// `schedule.pause`, `schedule.resume`, `schedule.run` or `schedule.own` with `input` (workspace, schedule and
    /// an op_id when it repeats an unanswered action).
    fn schedule_action(&self, op: &str, input: Value) -> Result<Value, Failure>;
}

pub struct DaemonBackend;

impl Backend for DaemonBackend {
    fn machines(&self) -> Vec<Value> {
        crate::daemon::with_machines(|m| m.list())
    }

    fn show(&self, id: &str) -> Result<Detail, Failure> {
        let reply = crate::daemon::call("workspace.show", json!({ "workspace": id }))?;
        Detail::from_json(&reply).ok_or_else(|| Failure {
            message: "The daemon sent a workspace with no id or machine.".into(),
            hint: String::new(),
            op_id: None,
        })
    }

    fn library(&self, machine: &str) -> Result<Library, Failure> {
        Ok(Library::from_json(&crate::daemon::call(
            "workspace.library",
            json!({ "machine": machine }),
        )?))
    }

    fn create(&self, input: Value) -> Result<Value, Failure> {
        Ok(crate::daemon::call("workspace.create", input)?)
    }

    fn update(&self, input: Value) -> Result<Value, Failure> {
        Ok(crate::daemon::call("workspace.update", input)?)
    }

    fn add(&self, input: Value) -> Result<Value, Failure> {
        Ok(crate::daemon::call("workspace.add", input)?)
    }

    fn schedules(&self, machine: &str) -> Result<Vec<Schedule>, Failure> {
        let reply = crate::daemon::call("schedule.list", json!({ "machine": machine }))?;
        Ok(reply["schedules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Schedule::from_json)
            .collect())
    }

    fn schedule_action(&self, op: &str, input: Value) -> Result<Value, Failure> {
        Ok(crate::daemon::call(op, input)?)
    }
}

/// What window tests use: they run no daemon, and a call to the real one would wait for a connection.
pub struct NoDaemon;

impl NoDaemon {
    fn refuse<T>() -> Result<T, Failure> {
        Err(Failure {
            message: "no daemon in this test".into(),
            hint: String::new(),
            op_id: None,
        })
    }
}

impl Backend for NoDaemon {
    fn machines(&self) -> Vec<Value> {
        Vec::new()
    }
    fn show(&self, _: &str) -> Result<Detail, Failure> {
        Self::refuse()
    }
    fn library(&self, _: &str) -> Result<Library, Failure> {
        Self::refuse()
    }
    fn create(&self, _: Value) -> Result<Value, Failure> {
        Self::refuse()
    }
    fn update(&self, _: Value) -> Result<Value, Failure> {
        Self::refuse()
    }
    fn add(&self, _: Value) -> Result<Value, Failure> {
        Self::refuse()
    }
    fn schedules(&self, _: &str) -> Result<Vec<Schedule>, Failure> {
        Self::refuse()
    }
    fn schedule_action(&self, _: &str, _: Value) -> Result<Value, Failure> {
        Self::refuse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_row_parses_in_full() {
        let row = json!({
            "workspace": "box/workspace/ops", "machine": "box", "id": "nightly", "name": "Nightly", "cron": "0 3 * * *", "paused": true, "disabled": false, "on_missed": "skip", "enabled_here": false, "owner": "studio", "owned_here": true,
            "next": ["2026-12-06T03:00:00.000000000Z", "2026-12-07T03:00:00.000000000Z"],
            "last": { "at": "2026-12-05T03:00:00.000000000Z", "status": "failed", "error": "no agent" }
        });
        let s = Schedule::from_json(&row).unwrap();
        assert_eq!(
            (
                s.workspace.as_str(),
                s.id.as_str(),
                s.name.as_str(),
                s.cron.as_str()
            ),
            ("box/workspace/ops", "nightly", "Nightly", "0 3 * * *")
        );
        assert!(s.paused && !s.disabled && !s.enabled_here);
        assert_eq!((s.owner.as_deref(), s.owned_here), (Some("studio"), true));
        assert_eq!(s.next.as_deref(), Some("2026-12-06T03:00:00.000000000Z"));
        assert_eq!(
            s.last,
            Some(LastFire {
                at: "2026-12-05T03:00:00.000000000Z".into(),
                status: "failed".into(),
                error: Some("no agent".into())
            })
        );
    }

    #[test]
    fn a_minimal_schedule_row_takes_defaults_and_a_row_without_ids_is_dropped() {
        let s = Schedule::from_json(&json!({ "workspace": "local/workspace/a", "id": "tick" }))
            .unwrap();
        assert_eq!(
            (
                s.name.as_str(),
                s.paused,
                s.disabled,
                s.enabled_here,
                s.next,
                s.last,
                s.owner,
                s.owned_here
            ),
            ("tick", false, false, true, None, None, None, false)
        );
        assert!(Schedule::from_json(&json!({ "id": "tick" })).is_none());
        assert!(Schedule::from_json(&json!({ "workspace": "local/workspace/a" })).is_none());
    }
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    fn spec(id: &str) -> ScheduleSpec {
        ScheduleSpec {
            id: id.into(),
            cron: "0 9 * * 1-5".into(),
            prompt: "Review".into(),
            ..ScheduleSpec::default()
        }
    }

    fn base(schedules: Vec<ScheduleSpec>) -> Detail {
        Detail::from_json(&json!({ "id": "local/workspace/a", "machine": "local", "name": "A", "command": "claude" })).map(|d| Detail { schedules, ..d }).unwrap()
    }

    fn form(d: &Detail) -> Form {
        Form {
            name: d.name.clone(),
            command: d.command.clone(),
            mcps: d.mcps.clone(),
            skills: d.skills.clone(),
            context: d.context.clone(),
            schedules: d.schedules.clone(),
        }
    }

    #[test]
    fn show_parses_schedules_and_a_name_equal_to_the_id_is_empty() {
        let d = Detail::from_json(&json!({ "id": "local/workspace/a", "machine": "local", "schedules": [
            { "id": "daily", "name": "daily", "cron": "0 9 * * *", "prompt": "Go\n", "disabled": true, "on_missed": "skip" },
            { "id": "weekly", "name": "Weekly", "cron": "0 9 * * 1", "prompt": "Again", "disabled": false, "on_missed": "run" },
            { "name": "no id" }
        ] })).unwrap();
        assert_eq!(
            d.schedules,
            [
                ScheduleSpec {
                    id: "daily".into(),
                    name: String::new(),
                    cron: "0 9 * * *".into(),
                    prompt: "Go".into(),
                    disabled: true,
                    skip_missed: true
                },
                ScheduleSpec {
                    id: "weekly".into(),
                    name: "Weekly".into(),
                    cron: "0 9 * * 1".into(),
                    prompt: "Again".into(),
                    disabled: false,
                    skip_missed: false
                },
            ]
        );
    }

    #[test]
    fn update_sends_schedules_only_when_they_changed() {
        let d = base(vec![spec("a")]);
        let mut f = form(&d);
        f.name = "B".into();
        f.command = "codex".into();
        assert_eq!(
            update_input(&d, &f),
            Some(json!({ "workspace": "local/workspace/a", "name": "B", "command": "codex" }))
        );
        f.schedules.push(ScheduleSpec {
            name: " Nightly ".into(),
            skip_missed: true,
            disabled: true,
            ..spec("b")
        });
        let sent = update_input(&d, &f).unwrap();
        assert_eq!(
            sent["schedules"],
            json!([
                { "id": "a", "cron": "0 9 * * 1-5", "prompt": "Review", "disabled": false, "on_missed": "run" },
                { "id": "b", "name": "Nightly", "cron": "0 9 * * 1-5", "prompt": "Review", "disabled": true, "on_missed": "skip" },
            ])
        );
        assert!(
            sent["schedules"][0].get("name").is_none(),
            "an empty name is left out"
        );
    }

    #[test]
    fn removing_every_schedule_sends_an_empty_list_and_a_reorder_counts() {
        let d = base(vec![spec("a"), spec("b")]);
        let mut f = form(&d);
        f.schedules.clear();
        assert_eq!(
            update_input(&d, &f),
            Some(json!({ "workspace": "local/workspace/a", "schedules": [] }))
        );
        f.schedules = vec![spec("b"), spec("a")];
        assert!(update_input(&d, &f).is_some());
    }

    #[test]
    fn schedule_problem_names_the_first_problem() {
        let with = |f: &dyn Fn(&mut ScheduleSpec)| {
            let mut s = spec("ok");
            f(&mut s);
            schedule_problem(&[s])
        };
        assert_eq!(schedule_problem(&[spec("a"), spec("b-2")]), None);
        assert_eq!(schedule_problem(&[]), None);
        assert_eq!(
            with(&|s| s.id.clear()).as_deref(),
            Some("Every schedule needs an ID")
        );
        assert_eq!(
            with(&|s| s.id = "Bad_Id".into()).as_deref(),
            Some("Schedule IDs use lowercase letters, digits and hyphens: Bad_Id")
        );
        assert_eq!(
            schedule_problem(&[spec("a"), spec("a")]).as_deref(),
            Some("Two schedules share the ID a")
        );
        assert_eq!(
            with(&|s| s.cron = "0 9 * *".into()).as_deref(),
            Some("ok: cron takes five fields, like 0 9 * * 1-5")
        );
        assert_eq!(
            with(&|s| s.prompt = "  ".into()).as_deref(),
            Some("ok: give the prompt it starts with")
        );
    }
}
