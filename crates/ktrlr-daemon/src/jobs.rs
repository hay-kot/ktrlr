//! Jobs: the workflows and workspace schedules this machine can run, each with this machine's own switch (`plugins.json`). A folder that
//! two machines share (an iCloud root) runs a job only where the person switched it on. A job made through an op of this machine starts
//! on; one that arrives any other way (a sync, a hand edit) starts off and shows as new.
//!
//! The switches replace the scheduler's owner and claim files and the `agent_workspaces.schedules` keys of `daemon.json`. `migrate_once`
//! carries both over the first time this build starts.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ktrlr_ops::agent::plugins::{JobKind, JobListIn, JobListOut, JobRow, JobSetIn, PluginJobList, PluginJobSet};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent_workspaces::schedule_sources;
use crate::paths::expand_home;
use crate::plugin_db::PluginDb;
use crate::plugins::{self, JobEdit, Piece};
use crate::{Inner, Router, config};

/// The `plugins.db` mark of a machine whose owner files and schedule keys were carried into job switches.
const MIGRATED: &str = "jobs.migrated";
/// The `agent_workspaces` schedule keys lifted out of `daemon.json`, kept until the migration uses them.
const LEGACY: &str = "jobs.legacy_schedule_switches";
const OWNERS_DIR: &str = ".ktrlr/owners";
const CLAIMS_DIR: &str = ".ktrlr/claims";

/// A job as this machine has it.
enum Job {
    Workflow { id: String, title: String, trigger: Option<String> },
    Schedule { workspace: String, id: String, title: String, cron: String },
}

impl Job {
    fn piece(&self) -> Piece<'_> {
        match self {
            Job::Workflow { id, .. } => Piece::Workflow(id),
            Job::Schedule { workspace, id, .. } => Piece::Schedule { workspace, id },
        }
    }
}

fn all_jobs(inner: &Arc<Inner>) -> Vec<Job> {
    let mut jobs: Vec<Job> = crate::inbox::workflow_triggers(&inner.state()).into_iter().map(|(id, title, trigger)| Job::Workflow { id, title, trigger }).collect();
    for source in schedule_sources(inner) {
        jobs.extend(source.schedules.iter().map(|schedule| Job::Schedule {
            workspace: source.key.clone(),
            id: schedule.id.clone(),
            title: format!("{} in {}", schedule.display_name(), source.name),
            cron: schedule.cron.clone(),
        }));
    }
    jobs
}

/// Switches on every job of `plugin` that has no switch here yet: an install or update through this machine's op is the person's act.
pub(crate) fn switch_on_jobs_of(inner: &Arc<Inner>, plugin: &str) {
    let jobs = all_jobs(inner);
    let pieces: Vec<Piece> = jobs.iter().map(Job::piece).filter(|piece| plugins::owner_of(*piece).as_deref() == Some(plugin)).collect();
    plugins::made_here(inner, &pieces);
}

fn row(inner: &Inner, job: &Job) -> JobRow {
    let piece = job.piece();
    let state = plugins::job_state(inner, piece);
    let (kind, title, trigger) = match job {
        Job::Workflow { title, trigger, .. } => (JobKind::Workflow, title.clone(), trigger.clone()),
        Job::Schedule { title, cron, .. } => (JobKind::Schedule, title.clone(), Some(ktrlr_kernel::cron::describe(cron).unwrap_or_else(|| format!("Cron {}", cron.trim())))),
    };
    JobRow {
        machine: LOCAL.to_owned(),
        plugin: plugins::owner_of(piece),
        job: piece.job(),
        kind,
        title,
        trigger,
        on: state.on,
        new: state.new,
        new_reason: state.new_reason.map(str::to_owned),
        stopped: state.plugin_off,
    }
}

fn list(inner: &Arc<Inner>, input: &JobListIn) -> Result<JobListOut, RpcError> {
    if let Some(machine) = input.machine.as_deref().filter(|m| *m != LOCAL) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a job list to its machine"));
    }
    let mut jobs: Vec<JobRow> = all_jobs(inner).iter().map(|job| row(inner, job)).filter(|row| input.plugin.as_deref().is_none_or(|plugin| row.plugin.as_deref() == Some(plugin))).collect();
    jobs.sort_by(|a, b| (&a.plugin, &a.job).cmp(&(&b.plugin, &b.job)));
    Ok(JobListOut { jobs, machines: Vec::new() })
}

fn set(inner: &Arc<Inner>, input: &JobSetIn) -> Result<JobRow, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a job switch to its machine"));
    }
    let wanted = input.job.trim();
    let jobs = all_jobs(inner);
    let job = jobs
        .iter()
        .find(|job| job.piece().job() == wanted)
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no job {wanted:?} on this machine")).hint("ktrl plugin job list shows the jobs"))?;
    plugins::write_jobs(inner, &[JobEdit { job: wanted.to_owned(), on: Some(input.on) }])?;
    Ok(row(inner, job))
}

pub fn job_handlers(router: &mut Router) {
    router.bind_free::<PluginJobList>(|inner, _, input| list(inner, &input));
    router.bind_free::<PluginJobSet>(|inner, _, input| set(inner, &input));
}

// ---- The move from owner files and schedule keys -------------------------------------------------------------------------------

/// The schedule switches `daemon.json` had: `agent_workspaces.schedules` and each `agent_workspaces.external.<key>.schedules`.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct LegacySwitches {
    machine: Option<bool>,
    external: BTreeMap<String, bool>,
}

impl LegacySwitches {
    /// Whether this machine ran the schedules of a workspace: its external override, else the machine switch, else yes. An external
    /// workspace's key is its path, or `<plugin>:<name>` once `plugin_migrate` (which runs first) made it an outside-path plugin.
    fn runs(&self, key: &str, path: &Path) -> bool {
        let name = path.file_name().and_then(|n| n.to_str());
        let was_external = Path::new(key).is_absolute() || key.contains(':');
        let external =
            was_external.then(|| self.external.iter().find(|(entry, _)| expand_home(entry) == path || expand_home(entry).to_string_lossy() == key || Some(entry.as_str()) == name)).flatten();
        external.map(|(_, on)| *on).or(self.machine).unwrap_or(true)
    }
}

/// Takes the schedule keys out of `daemon.json` before the config is read (the config no longer has them, and refuses a key it does not
/// know) and keeps them in `plugins.db` until `migrate_once` uses them. The values are saved before the file changes, so a crash in
/// between loses nothing: the next start lifts them again.
pub(crate) fn lift_legacy_switches(config_home: &Path, data_home: &Path) {
    let path = config_home.join(config::FILE);
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    let Ok(Value::Object(document)) = serde_json::from_str::<Value>(&text) else { return };
    let Some(Value::Object(mut workspaces)) = document.get("agent_workspaces").cloned() else { return };
    let mut found = LegacySwitches::default();
    let mut touched = false;
    if let Some(value) = workspaces.remove("schedules") {
        found.machine = value.as_bool();
        touched = true;
    }
    if let Some(Value::Object(external)) = workspaces.get_mut("external") {
        for (key, entry) in external.iter_mut() {
            if let Some(value) = entry.as_object_mut().and_then(|entry| entry.remove("schedules")) {
                if let Some(on) = value.as_bool() {
                    found.external.insert(key.clone(), on);
                }
                touched = true;
            }
        }
    }
    if !touched {
        return;
    }
    let saved = PluginDb::open(&data_home.join("plugins.db")).and_then(|db| {
        let mut kept: LegacySwitches = db.meta(LEGACY)?.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        kept.machine = found.machine.or(kept.machine);
        kept.external.extend(found.external);
        db.set_meta(LEGACY, Some(&serde_json::to_string(&kept)?))?;
        Ok(())
    });
    if let Err(e) = saved {
        return tracing::error!(error = %e, "cannot keep the agent_workspaces schedule switches in plugins.db; daemon.json keeps them");
    }
    if let Err(e) = config::write_key(config_home, "agent_workspaces", &Value::Object(workspaces), |_| {}) {
        tracing::error!(error = %e, "cannot take the schedule switches out of daemon.json");
    }
}

/// What an owner file said about a schedule, for the move to switches.
#[derive(Debug, PartialEq)]
enum OldOwner {
    ThisMachine,
    Elsewhere,
    /// No file, or one without a machine id: nobody can say where it ran.
    Unknown,
}

fn old_owner(workspace: &Path, schedule: &str, machine_id: &str) -> OldOwner {
    match std::fs::read_to_string(workspace.join(OWNERS_DIR).join(schedule)) {
        Ok(text) => match text.lines().next().map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) if id == machine_id => OldOwner::ThisMachine,
            Some(_) => OldOwner::Elsewhere,
            None => OldOwner::Unknown,
        },
        Err(_) => OldOwner::Unknown,
    }
}

/// The switch a schedule gets: on where it ran, off where another machine owned it or this machine ran no schedules, and none (new,
/// off, shown for the person to decide) when no owner file says where it ran.
fn migrated_switch(owner: &OldOwner, ran_schedules: bool) -> Option<bool> {
    match owner {
        _ if !ran_schedules => Some(false),
        OldOwner::ThisMachine => Some(true),
        OldOwner::Elsewhere => Some(false),
        OldOwner::Unknown => None,
    }
}

/// Removes this machine's owner files and the claim files. Owner files that name another machine stay: that machine's own migration
/// reads them to switch its schedules on, however long its daemon takes to start, and deletes them then.
fn remove_old_files(workspace: &Path, machine_id: &str) {
    let owners = workspace.join(OWNERS_DIR);
    if let Ok(entries) = std::fs::read_dir(&owners) {
        for entry in entries.flatten() {
            let mine = std::fs::read_to_string(entry.path()).is_ok_and(|text| text.lines().next().map(str::trim) == Some(machine_id));
            if mine {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let _ = std::fs::remove_dir(&owners);
    let _ = std::fs::remove_dir_all(workspace.join(CLAIMS_DIR));
    let _ = std::fs::remove_dir(workspace.join(".ktrlr"));
}

fn workflow_files(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut ids: Vec<String> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == crate::inbox::WORKFLOW_EXTENSION))
        .filter_map(|path| path.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned))
        .filter(|id| ::inbox::workflow::valid_id(id))
        .collect();
    ids.sort();
    ids
}

/// Once per machine: every workflow in this machine's folder goes on (the folder is this machine's own, so each ran here), and each
/// schedule gets the switch its owner file and the old keys give it. Then this machine's owner files and the claim files go. Runs after
/// the workspaces and the plugins load and before the scheduler and the poller start. A failure leaves the mark unset, so the next start
/// tries again; until then the jobs without a switch show as new and do not run.
pub(crate) fn migrate_once(inner: &Arc<Inner>) {
    let mark = plugins::with_db(inner, |db| db.meta(MIGRATED));
    match mark {
        Ok(Some(_)) => return,
        Ok(None) => {}
        Err(e) => return tracing::error!(error = %e, "cannot read plugins.db; the jobs are not migrated"),
    }
    let legacy: LegacySwitches = plugins::with_db(inner, |db| db.meta(LEGACY)).ok().flatten().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let machine_id = inner.machines.machine_id.clone();
    let switched = plugins::switched_jobs(inner);
    let mut edits = Vec::new();
    let mut keep = |piece: Piece, on: Option<bool>| {
        let job = piece.job();
        if let Some(on) = on.filter(|_| !switched.contains(&job)) {
            edits.push(JobEdit { job, on: Some(on) });
        }
    };
    for id in workflow_files(&inner.options.paths.config_home.join(crate::inbox::DIR)) {
        keep(Piece::Workflow(&id), Some(true));
    }
    let sources = schedule_sources(inner);
    for source in &sources {
        let ran_schedules = legacy.runs(&source.key, &source.path);
        for schedule in &source.schedules {
            let owner = old_owner(&source.path, &schedule.id, &machine_id);
            keep(Piece::Schedule { workspace: &source.key, id: &schedule.id }, migrated_switch(&owner, ran_schedules));
        }
    }
    if let Err(e) = plugins::write_jobs(inner, &edits) {
        return tracing::error!(error = %e.message, "cannot write the job switches; the jobs are not migrated");
    }
    for source in &sources {
        remove_old_files(&source.path, &machine_id);
    }
    let marked = plugins::with_db(inner, |db| db.set_meta(MIGRATED, Some("1")).and_then(|()| db.set_meta(LEGACY, None)));
    match marked {
        Ok(()) => tracing::info!(switches = edits.len(), "moved the schedule owners and switches to job switches"),
        Err(e) => tracing::error!(error = %e, "cannot mark the jobs as migrated; the next start migrates again"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_file_switches_the_schedule_on_only_on_the_machine_it_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(OWNERS_DIR)).unwrap();
        std::fs::write(dir.path().join(OWNERS_DIR).join("mine"), "m-1\nmac-a\n").unwrap();
        std::fs::write(dir.path().join(OWNERS_DIR).join("theirs"), "m-2\nmac-b\n").unwrap();
        std::fs::write(dir.path().join(OWNERS_DIR).join("blank"), "\n").unwrap();
        let switch = |schedule: &str, ran: bool| migrated_switch(&old_owner(dir.path(), schedule, "m-1"), ran);
        assert_eq!((switch("mine", true), switch("theirs", true), switch("blank", true), switch("missing", true)), (Some(true), Some(false), None, None));
        assert_eq!(switch("mine", false), Some(false), "a machine that ran no schedules keeps them off");
    }

    #[test]
    fn only_this_machines_owner_files_and_the_claims_go() {
        let dir = tempfile::tempdir().unwrap();
        let (owners, claims) = (dir.path().join(OWNERS_DIR), dir.path().join(CLAIMS_DIR));
        std::fs::create_dir_all(&owners).unwrap();
        std::fs::create_dir_all(&claims).unwrap();
        std::fs::write(owners.join("mine"), "m-1\n").unwrap();
        std::fs::write(owners.join("theirs"), "m-2\n").unwrap();
        std::fs::write(claims.join("mine@1"), "m-1\n").unwrap();
        remove_old_files(dir.path(), "m-1");
        assert!(!owners.join("mine").exists() && owners.join("theirs").exists() && !claims.exists());
        remove_old_files(dir.path(), "m-2");
        assert!(!dir.path().join(".ktrlr").exists(), "the folder goes with its last file");
    }

    #[test]
    fn the_old_keys_decide_per_workspace_with_the_external_override_first() {
        let legacy = LegacySwitches { machine: Some(false), external: BTreeMap::from([("gtm".to_owned(), true)]) };
        assert!(!legacy.runs("home", Path::new("/root/home")));
        let gtm = std::env::temp_dir().join("gtm");
        assert!(legacy.runs(&gtm.to_string_lossy(), &gtm));
        assert!(LegacySwitches::default().runs("home", Path::new("/root/home")), "no keys: every machine ran its schedules");
    }

    #[test]
    fn lifting_moves_the_schedule_keys_into_plugins_db_and_keeps_the_rest_of_the_file() {
        let (config_home, data_home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(config_home.path().join(config::FILE), r#"{"agent_workspaces": {"root": "~/ws", "schedules": false, "external": {"gtm": {"command": "claude", "schedules": true}}}}"#).unwrap();
        lift_legacy_switches(config_home.path(), data_home.path());
        let text = std::fs::read_to_string(config_home.path().join(config::FILE)).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["agent_workspaces"], serde_json::json!({"root": "~/ws", "external": {"gtm": {"command": "claude"}}}));
        let db = PluginDb::open(&data_home.path().join("plugins.db")).unwrap();
        let kept: LegacySwitches = serde_json::from_str(&db.meta(LEGACY).unwrap().unwrap()).unwrap();
        assert_eq!(kept, LegacySwitches { machine: Some(false), external: BTreeMap::from([("gtm".to_owned(), true)]) });
        lift_legacy_switches(config_home.path(), data_home.path());
        assert_eq!(std::fs::read_to_string(config_home.path().join(config::FILE)).unwrap(), text, "a file with no keys left is not written again");
    }
}
