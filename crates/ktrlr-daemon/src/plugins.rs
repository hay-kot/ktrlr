//! This machine's plugins: the collections `plugins.collections` lists, read into a registry that a watcher keeps current, the per-machine
//! switches in `plugins.json`, and the ops that show and change them.
//!
//! A reload reads everything again: the collections, the switches, the database of what this machine has seen. It runs on one thread
//! after a burst of edits (`daemon.json`, `plugins.json`, an index, a `plugin.yaml`) and after an op that changed one of them. A part
//! that does not read keeps its last good copy and shows a problem, so one bad collection, entry or file never takes the rest down.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::plugins::index::{self, BUILT_IN};
use ::plugins::scan::Plugin;
use ::plugins::{INDEX_FILE, Index, MANIFEST_FILE, Problem, Registry, Source, problem::kind};
use ktrlr_ops::agent::plugins::{
    CollectionAddIn, CollectionListIn, CollectionListOut, CollectionRemoveIn, CollectionRemoveOut, CollectionRow, InstalledFrom, PluginCollectionAdd, PluginCollectionList, PluginCollectionRemove,
    PluginDetail, PluginDisable, PluginEnable, PluginList, PluginListIn, PluginListOut, PluginOrigin, PluginProblem, PluginRef, PluginRow, PluginShow, PluginState, section, settings_target,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::config_file::{self, Watch};
use crate::paths::expand_home;
use crate::plugin_db::{Defaults, Install, PluginDb, Seen};
use crate::watch_roots::Roots;
use crate::{Inner, Router, config, lock};

const STATE_FILE: &str = "plugins.json";
const STATE_ERROR_FILE: &str = "plugins.error";
/// A save is several writes, and a sync brings many files at once: one reload after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// The first-run collection. It has a plugin, because every workspace and workflow is made in one.
const DEFAULT_INDEX: &str = "schema: 1\nname: personal\nplugins:\n  - name: personal\n    folder: personal\n    description: Your own workspaces and workflows.\n";
const FIRST_PLUGIN: &str = "personal";
const BUILT_IN_DESCRIPTION: &str = "The daemon's own pieces.";

/// `plugins.json`: what this machine switched on or off. A key that this build does not know is refused, so a typo shows at once.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StateFile {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    plugins: BTreeMap<String, Switch>,
    /// Switches of jobs that belonged to no plugin, from before every piece had one. Only the drop-default migration reads them: it moves
    /// each under its plugin and drops this map.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    jobs: BTreeMap<String, bool>,
    /// This machine's changes to a workspace, keyed by its key (`orchestration:orchestration`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    overrides: BTreeMap<String, Override>,
    /// What this machine did to the built-in plugin. None: never written, so the old root's seed marker is still read once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    built_in: Option<BuiltIn>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BuiltIn {
    /// The built-in pieces removed here, as `<kind>:<name>` (`workspace:ktrlr`). They stop loading until their entry goes.
    #[serde(default)]
    removed: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Override {
    /// The agent command template this machine runs instead of the manifest's.
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Switch {
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    /// Which of the plugin's jobs run on this machine, by job id. A job with no entry is off.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    jobs: BTreeMap<String, bool>,
    /// This machine's values of the plugin's inputs, by key. A key with no value takes the default of `plugin.yaml`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    inputs: BTreeMap<String, Value>,
}

#[derive(Default)]
struct View {
    registry: Registry,
    /// The newest index of each collection folder that read.
    last_good: BTreeMap<PathBuf, Index>,
    switches: StateFile,
    switches_error: Option<String>,
    defaults: Defaults,
    /// What this machine installed, by id, as `plugins.db` has it.
    installs: BTreeMap<String, Install>,
    /// A job that failed, by plugin and piece. Part of the rows, set by the part of the daemon that runs the job.
    job_problems: BTreeMap<(String, String), String>,
    /// A piece file that does not load, by plugin and piece. The loader of that kind of piece replaces all of its own at once.
    piece_problems: BTreeMap<(String, String), String>,
    /// The rows as the last `plugin.changed` (or the first read) saw them.
    published: Option<String>,
    /// The built-in plugin's folder on this machine, for its row.
    built_in_folder: String,
    /// The last update check's finds, by installed plugin id.
    updates: BTreeMap<String, crate::plugin_updates::Checked>,
    /// The keys of the sources this machine trusts, so an installed plugin's row can say that its source lost the trust.
    trusted_sources: BTreeSet<String>,
}

#[derive(Default)]
struct Watching {
    /// Asks the reload thread to run. `daemon.json` reloads send here instead of reloading themselves: they run under the lock of the
    /// config writes, which a reload takes again when it writes the default collection into the file.
    wake: Option<mpsc::Sender<()>>,
    /// The thread `wake` runs, which writes the default collection: a stop waits for it.
    reloader: Option<std::thread::JoinHandle<()>>,
    switches: Option<Watch>,
    /// The folders the newest reload wants watched.
    wanted: Option<BTreeSet<PathBuf>>,
    /// The paths an event may name for a reload to matter, as the newest reload found them.
    interesting: Arc<Mutex<BTreeSet<PathBuf>>>,
    /// Taken only by the thread that changes the watch, never by a reload: a new watch can take seconds.
    roots: Arc<Mutex<Option<Roots>>>,
    /// What the once-a-second check stamps: each watched folder's index and `plugin.yaml`, and each plugin folder.
    checked: Vec<PathBuf>,
}

pub(crate) struct Runtime {
    /// Makes reloads run one after the other, so the last to finish is the newest.
    reloading: Mutex<()>,
    view: Mutex<View>,
    db: Mutex<PluginDb>,
    watching: Mutex<Watching>,
    /// Makes binding passes and binding ops run one after the other, so two never adopt or make the same inbox.
    pub(crate) binding_turn: Mutex<()>,
    pub(crate) migration: crate::default_migrate::Runtime,
}

impl Runtime {
    pub(crate) fn open(data_home: &Path) -> anyhow::Result<Self> {
        Ok(Runtime {
            reloading: Mutex::default(),
            view: Mutex::default(),
            db: Mutex::new(PluginDb::open(&data_home.join("plugins.db"))?),
            watching: Mutex::default(),
            binding_turn: Mutex::default(),
            migration: Default::default(),
        })
    }
}

/// Runs `f` on this machine's `plugins.db`.
pub(crate) fn with_db<T>(inner: &Inner, f: impl FnOnce(&mut PluginDb) -> T) -> T {
    f(&mut lock(&inner.plugins.db))
}

pub(crate) fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

// ---- What the rest of the daemon asks ------------------------------------------------------------------------------------------

/// Reads this machine's registry: the collections, in order (the first is the person's own), and every plugin they list.
pub(crate) fn with_registry<R>(inner: &Inner, read: impl FnOnce(&Registry) -> R) -> R {
    read(&lock(&inner.plugins.view).registry)
}

/// Every workspace's command override of this machine, by workspace key.
pub(crate) fn command_overrides(inner: &Inner) -> BTreeMap<String, String> {
    lock(&inner.plugins.view).switches.overrides.iter().filter_map(|(key, o)| Some((key.clone(), o.command.clone()?))).collect()
}

/// The built-in pieces this machine removed (`built_in.removed` of `plugins.json`); None when the file has no `built_in` yet.
pub(crate) fn built_in_removed(inner: &Inner) -> Option<BTreeSet<String>> {
    lock(&inner.plugins.view).switches.built_in.as_ref().map(|built_in| built_in.removed.clone())
}

/// Whether `plugins.json` switches the plugin on or off here, rather than leaving it to the default.
pub(crate) fn has_switch(inner: &Inner, name: &str) -> bool {
    explicit(&lock(&inner.plugins.view), name).is_some()
}

/// A plugin that loads, with what its `plugin.yaml` declares, for the bindings.
pub(crate) struct Bindable {
    pub name: String,
    pub enabled: bool,
    pub folder: PathBuf,
    pub provides: ::plugins::Provides,
}

/// The id of every plugin the collections of this machine list, whether it loads or not.
pub(crate) fn listed_ids(inner: &Inner) -> BTreeSet<String> {
    lock(&inner.plugins.view).registry.plugins.iter().map(|plugin| plugin.name.clone()).collect()
}

/// Every plugin of this machine that loads, switched on or not.
pub(crate) fn bindable(inner: &Inner) -> Vec<Bindable> {
    let view = lock(&inner.plugins.view);
    view.registry
        .plugins
        .iter()
        .filter(|plugin| plugin.loadable && view.registry.plugin(&plugin.name).is_some_and(|holder| std::ptr::eq(holder, *plugin)))
        .map(|plugin| Bindable { name: plugin.name.clone(), enabled: is_enabled(&view, plugin), folder: plugin.folder.clone(), provides: plugin.provides.clone() })
        .collect()
}

/// The load problem of one piece of a plugin, such as a binding (`binding:inbox.alerts`).
pub(crate) fn piece_problem(inner: &Inner, plugin: &str, piece: &str) -> Option<String> {
    lock(&inner.plugins.view).piece_problems.get(&(plugin.to_owned(), piece.to_owned())).cloned()
}

/// This machine's values of a plugin's inputs, as `plugins.json` holds them.
pub(crate) fn input_values(inner: &Inner, plugin: &str) -> BTreeMap<String, Value> {
    lock(&inner.plugins.view).switches.plugins.get(plugin).map(|switch| switch.inputs.clone()).unwrap_or_default()
}

/// The plugin's row as `plugin.list` shows it now.
pub(crate) fn row_of(inner: &Inner, name: &str) -> Result<PluginRow, RpcError> {
    let row = find(&lock(&inner.plugins.view), name).map(|(row, _, _)| row).ok_or_else(|| not_found(name))?;
    Ok(crate::plugin_installs::with_live_chats(inner, row))
}

/// The folders of this machine's enabled plugins, for the workspace loader. A plugin that is switched off, or has a blocking
/// problem, offers no workspaces here.
pub(crate) fn workspace_folders(inner: &Inner) -> Vec<::workspaces::store::PluginFolder> {
    let view = lock(&inner.plugins.view);
    view.registry
        .plugins
        .iter()
        .filter(|plugin| is_enabled(&view, plugin))
        .map(|plugin| ::workspaces::store::PluginFolder {
            plugin: plugin.name.clone(),
            folder: plugin.folder.clone(),
            outside: plugin.entry.get("path").is_some(),
            mcps: plugin.manifest.as_ref().and_then(|manifest| manifest.get("mcps")).cloned(),
            removed: Vec::new(),
            run_root: (plugin.origin == ::plugins::Origin::Installed).then(|| run_root(inner, &plugin.name)),
        })
        .collect()
}

pub(crate) fn agent_driver_folders(inner: &Inner) -> Vec<PathBuf> {
    let view = lock(&inner.plugins.view);
    view.registry.plugins.iter().filter(|plugin| !plugin.folder.as_os_str().is_empty() && is_enabled(&view, plugin)).map(|plugin| plugin.folder.join("agents")).collect()
}

/// Where the workspaces of installed plugin `id` run on this machine: `plugin-state/<id>/workspaces`. Its path stays the same across
/// updates, so a chat that ended before an update still resumes in its folder.
pub(crate) fn run_root(inner: &Inner, id: &str) -> PathBuf {
    crate::plugin_bindings::state_folder(inner, id).join(::workspaces::store::PLUGIN_WORKSPACES)
}

/// A job the daemon runs on a timer, as the plugin that owns it sees it.
#[derive(Clone, Copy)]
pub(crate) enum Piece<'a> {
    Workflow(&'a str),
    /// `workspace` is the workspace key, `<plugin>:<name>`.
    Schedule {
        workspace: &'a str,
        id: &'a str,
    },
}

impl Piece<'_> {
    /// The job's id: the key of its switch in `plugins.json`, and the piece a job problem names in `plugin.list`.
    pub(crate) fn job(self) -> String {
        match self {
            Piece::Workflow(id) => format!("workflow:{id}"),
            Piece::Schedule { workspace, id } => format!("schedule:{workspace}#{id}"),
        }
    }
}

/// The plugin a piece belongs to: `<plugin>` of its `<plugin>:<name>` id. A bare id, which no piece has since the drop-default
/// migration, belongs to none.
pub(crate) fn owner_of(piece: Piece) -> Option<String> {
    let id = match piece {
        Piece::Workflow(id) => id,
        Piece::Schedule { workspace, .. } => workspace,
    };
    id.split_once(':').map(|(plugin, _)| plugin.to_owned())
}

/// The plugin a workspace key belongs to.
pub(crate) fn workspace_owner(key: &str) -> Option<String> {
    owner_of(Piece::Schedule { workspace: key, id: "" })
}

/// The plugin of a job id (`workflow:core:mealie`, `schedule:core:notes#daily`).
fn job_owner(job: &str) -> Option<String> {
    let (_, id) = job.split_once(':')?;
    id.split_once(':').map(|(plugin, _)| plugin.to_owned())
}

/// A folder of workflow files: `workflows/` of a plugin.
pub(crate) struct WorkflowFolder {
    pub plugin: String,
    pub folder: PathBuf,
    /// Ops may write here: a folder plugin of this machine's own collection. Another collection's checkout and an outside path stay as
    /// their owner left them.
    pub writable: bool,
}

/// The plugin folder of workflow files.
pub(crate) const PLUGIN_WORKFLOWS: &str = "workflows";

/// The `workflows/` folder of every plugin this machine lists, switched on or not: a switched-off plugin's workflows stay loaded and
/// stopped (`stopped`), so switching it off and on keeps their script state. A plugin that does not load has none.
pub(crate) fn workflow_folders(inner: &Inner) -> Vec<WorkflowFolder> {
    let view = lock(&inner.plugins.view);
    view.registry
        .plugins
        .iter()
        .filter(|plugin| plugin.loadable)
        .map(|plugin| WorkflowFolder {
            plugin: plugin.name.clone(),
            folder: plugin.folder.join(PLUGIN_WORKFLOWS),
            writable: plugin.origin == ::plugins::Origin::Mine && plugin.entry.get("path").is_none(),
        })
        .collect()
}

/// Where a job stands on this machine.
#[derive(PartialEq)]
pub(crate) struct JobState {
    /// The job's own switch.
    pub on: bool,
    /// It has no switch: it came by a sync or a hand edit, not through an op of this machine.
    pub new: bool,
    /// Why a new job is new, as `JobRow::new_reason` words it. None when it is not new.
    pub new_reason: Option<&'static str>,
    /// Its plugin is switched off here, which stops it whatever its own switch says.
    pub plugin_off: Option<String>,
}

impl JobState {
    /// Why the job starts nothing on this machine. None when it runs.
    pub(crate) fn stopped(&self) -> Option<String> {
        if let Some(why) = &self.plugin_off {
            return Some(why.clone());
        }
        match (self.on, self.new) {
            (true, _) => None,
            (false, true) => Some("it is new on this machine and not switched on here".to_owned()),
            (false, false) => Some("it is switched off on this machine".to_owned()),
        }
    }
}

pub(crate) fn job_state(inner: &Inner, piece: Piece) -> JobState {
    job_state_in(&lock(&inner.plugins.view), piece)
}

fn job_state_in(view: &View, piece: Piece) -> JobState {
    let owner = owner_of(piece);
    let plugin_off = owner.as_deref().filter(|plugin| switched_off(view, plugin)).map(|plugin| format!("plugin {plugin} is disabled on this machine"));
    let switch = find_job(&view.switches, owner.as_deref(), &piece.job());
    let new_reason = switch.is_none().then(|| new_job_reason(&view.switches, owner.as_deref()));
    JobState { on: switch == Some(true), new: switch.is_none(), new_reason, plugin_off }
}

/// Why the piece does not start anything on this machine: its plugin is switched off here, or the job is not switched on.
pub(crate) fn stopped(inner: &Inner, piece: Piece) -> Option<String> {
    job_state(inner, piece).stopped()
}

/// Installs and updates through this machine's ops switch their jobs on, so a job with no switch came with a plugin none of whose
/// jobs was ever switched here (an added collection or folder, a synced folder's new plugin), or appeared beside switched ones in its
/// plugin's folder by a sync or a hand edit. The daemon cannot tell a sync from a hand edit, so both are `folder`.
fn new_job_reason(file: &StateFile, owner: Option<&str>) -> &'static str {
    let known = owner.and_then(|plugin| file.plugins.get(plugin)).is_some_and(|switch| !switch.jobs.is_empty());
    if known { "folder" } else { "plugin_new" }
}

/// A job's switch, under its plugin only.
fn find_job(file: &StateFile, owner: Option<&str>, job: &str) -> Option<bool> {
    owner.and_then(|plugin| file.plugins.get(plugin)).and_then(|switch| switch.jobs.get(job)).copied()
}

/// Only the person's switch stops a plugin's pieces, never a problem on it: an index that has not synced yet, or lost its entry, must
/// not stop every workflow and schedule of the plugin.
fn switched_off(view: &View, plugin: &str) -> bool {
    view.registry.plugin(plugin).is_some_and(|found| explicit(view, &found.name).or_else(|| default_enabled(view, found)) == Some(false))
}

/// Records how one run of a piece ended: its panic as the piece's job problem, a run without one as the end of that problem.
pub(crate) fn report_job(inner: &Inner, piece: Piece, panic: Option<String>) {
    if let Some(plugin) = owner_of(piece) {
        set_job_problem(inner, &plugin, &piece.job(), panic);
    }
}

/// Replaces the load problems of every piece whose id starts with `prefix` (`workflow:`) with `problems`: (plugin, piece, message).
/// Like `set_job_problem` it never takes the state lock, and a call that changes nothing wakes nothing.
pub(crate) fn set_piece_problems(inner: &Inner, prefix: &str, problems: Vec<(String, String, String)>) {
    let changed = {
        let mut view = lock(&inner.plugins.view);
        let next: BTreeMap<(String, String), String> = problems.into_iter().map(|(plugin, piece, message)| ((plugin, piece), message)).collect();
        let before: BTreeMap<(String, String), String> = view.piece_problems.iter().filter(|((_, piece), _)| piece.starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect();
        view.piece_problems.retain(|(_, piece), _| !piece.starts_with(prefix));
        view.piece_problems.extend(next.clone());
        before != next
    };
    if changed {
        wake(inner);
    }
}

/// Sets, or with `None` clears, the problem of one job of a plugin. It shows on the plugin's rows with kind `job` and the piece's name.
/// It never takes the state lock, so a loader may call it while it holds that lock; the reload thread publishes the change. A call that
/// changes nothing wakes nothing, because every run of every job that works clears its problem.
fn set_job_problem(inner: &Inner, plugin: &str, piece: &str, message: Option<String>) {
    let changed = note_job(&mut lock(&inner.plugins.view), plugin, piece, message);
    if changed {
        wake(inner);
    }
}

/// True when the problem of the piece is not what it was.
fn note_job(view: &mut View, plugin: &str, piece: &str, message: Option<String>) -> bool {
    let key = (plugin.to_owned(), piece.to_owned());
    match message {
        Some(message) => view.job_problems.insert(key, message.clone()).is_none_or(|before| before != message),
        None => view.job_problems.remove(&key).is_some(),
    }
}

fn wake(inner: &Inner) {
    if let Some(wake) = &lock(&inner.plugins.watching).wake {
        let _ = wake.send(());
    }
}

/// The workspaces read each plugin's MCP servers from the registry, and their watcher sees a plugin.yaml edit too. When it reads first,
/// it gets the old manifest, and a new manifest changes no plugin row: without this read the workspaces keep the old servers and
/// problems until some other edit (t-n5qx7ikz). It runs on its own thread: a workspace op holds the workspaces' reload guard while
/// its job switches reload the plugins on its thread, so reading the workspaces here would wait on itself.
fn reread_workspaces(inner: &Arc<Inner>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("workspaces-reread".into()).spawn(move || {
        if let Some(inner) = reach.upgrade() {
            crate::agent_workspaces::reload(&inner);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot read the workspaces again after a plugin change");
    }
}

/// Something a binding points at changed (an inbox was deleted): run a binding pass soon.
pub(crate) fn rebind_soon(inner: &Inner) {
    wake(inner);
}

/// `daemon.json` changed: the collections may have too.
pub(crate) fn config_changed(inner: &Inner) {
    wake(inner);
}

/// Ends the watch of `plugins.json` and the reload thread, and waits for both: after a stop nothing here writes into the config home,
/// which a test removes next. A reload that runs ends first, unless `until` passes. Called once `stopping` is set, which the thread
/// reads after a wake.
pub(crate) fn stop(inner: &Inner, until: std::time::Instant) {
    let (switches, wake, reloader) = {
        let mut watching = lock(&inner.plugins.watching);
        (watching.switches.take(), watching.wake.take(), watching.reloader.take())
    };
    if let Some(switches) = switches {
        switches.stop(until);
    }
    // The folder watches keep senders of their own, so the channel stays open: this wake is what ends the thread.
    if let Some(wake) = wake {
        let _ = wake.send(());
    }
    if let Some(reloader) = reloader {
        ktrlr_config_watch::ended_by(&reloader, until);
    }
}

// ---- Rows ---------------------------------------------------------------------------------------------------------------------

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Where on the plugin's Settings page a problem gets fixed. The page shows every problem at its top, so a kind with no section of
/// its own points there.
/// Piece problems of what a plugin adds, which its page shows under What it adds: mods, layouts, MCP servers, skills and workflows.
const ADDED_PIECES: &[&str] = &["mod:", "layout:", "mcp:", "skills:", "workflow:"];

fn problem_section(problem: &Problem) -> &'static str {
    match problem.kind.as_str() {
        kind::JOB => section::JOBS,
        kind::PIECE if problem.piece.as_deref().is_some_and(|piece| piece.starts_with(crate::plugin_bindings::PIECE_PREFIX)) => section::BINDINGS,
        kind::PIECE if problem.piece.as_deref().is_some_and(|piece| piece.starts_with(crate::plugin_bindings::INPUT_PIECE)) => section::INPUTS,
        kind::PIECE if problem.piece.as_deref().is_some_and(|piece| ADDED_PIECES.iter().any(|prefix| piece.starts_with(prefix))) => section::ADDS,
        kind::PIECE | kind::REQUIRES_PLUGIN => section::PROBLEMS,
        _ => section::SOURCE,
    }
}

/// The file a plugin_yaml or index problem is fixed in. `folder` is the plugin's folder (none for a collection's problem or an installed copy), `collection`
/// the collection's folder. A collection entry that is not an absolute path has no index file to name.
fn problem_file(problem: &Problem, folder: Option<&Path>, collection: &Path) -> Option<String> {
    match problem.kind.as_str() {
        kind::PLUGIN_YAML => folder.filter(|folder| !folder.as_os_str().is_empty()).map(|folder| path_text(&folder.join(MANIFEST_FILE))),
        kind::INDEX => collection.is_absolute().then(|| path_text(&collection.join(INDEX_FILE))),
        _ => None,
    }
}

/// A problem as a row shows it. `plugin` is the plugin whose page fixes it, none for a collection's problem.
fn to_row_problem(problem: &Problem, plugin: Option<&str>, file: Option<String>) -> PluginProblem {
    let section = problem_section(problem);
    PluginProblem {
        kind: problem.kind.clone(),
        message: problem.message.clone(),
        piece: problem.piece.clone(),
        section: section.to_owned(),
        settings: plugin.map(|plugin| settings_target(plugin, section, LOCAL)),
        file,
    }
}

fn explicit(view: &View, name: &str) -> Option<bool> {
    view.switches.plugins.get(name).and_then(|switch| switch.enabled)
}

fn default_enabled(view: &View, plugin: &Plugin) -> Option<bool> {
    // Installing is the person's act, so a copy with no switch of its own runs.
    if plugin.origin == ::plugins::Origin::Installed {
        return Some(true);
    }
    view.defaults.get(&(path_text(&plugin.collection_path), plugin.name.clone())).copied()
}

fn is_enabled(view: &View, plugin: &Plugin) -> bool {
    plugin.loadable && explicit(view, &plugin.name).or_else(|| default_enabled(view, plugin)).unwrap_or(false)
}

fn plugin_row(view: &View, plugin: &Plugin) -> PluginRow {
    let enabled = is_enabled(view, plugin);
    // An installed copy is read-only and an update replaces it, so its plugin.yaml is no file to fix.
    let editable = (plugin.origin != ::plugins::Origin::Installed).then_some(plugin.folder.as_path());
    let row_problem = |problem: &Problem| to_row_problem(problem, Some(&plugin.name), problem_file(problem, editable, &plugin.collection_path));
    let mut problems: Vec<PluginProblem> = plugin.problems.iter().map(row_problem).collect();
    if plugin.loadable {
        problems.extend(
            view.piece_problems.iter().filter(|((name, _), _)| *name == plugin.name).map(|((_, piece), message)| row_problem(&Problem::new(kind::PIECE, message.clone()).piece(piece.clone()))),
        );
        problems
            .extend(view.job_problems.iter().filter(|((name, _), _)| *name == plugin.name).map(|((_, piece), message)| row_problem(&Problem::new(kind::JOB, message.clone()).piece(piece.clone()))));
    }
    let state = if !plugin.loadable {
        PluginState::Problem
    } else if !enabled {
        PluginState::Disabled
    } else if problems.is_empty() {
        PluginState::Ok
    } else {
        PluginState::Problem
    };
    PluginRow {
        machine: LOCAL.to_owned(),
        name: plugin.name.clone(),
        title: plugin.title.clone(),
        collection: Some(plugin.collection.clone()),
        origin: match plugin.origin {
            ::plugins::Origin::Mine => PluginOrigin::Mine,
            ::plugins::Origin::Collection => PluginOrigin::Collection,
            ::plugins::Origin::Installed => PluginOrigin::Installed,
        },
        version: plugin.version.clone(),
        description: plugin.description.clone(),
        path: if plugin.folder.as_os_str().is_empty() { String::new() } else { path_text(&plugin.folder) },
        enabled,
        can_toggle: plugin.loadable,
        new: explicit(view, &plugin.name).is_none() && default_enabled(view, plugin) == Some(false),
        state,
        problems,
        installed: (plugin.origin == ::plugins::Origin::Installed).then(|| view.installs.get(&plugin.name)).flatten().map(|install| InstalledFrom {
            source: install.source.clone(),
            plugin: install.plugin.clone(),
            git_ref: install.git_ref.clone(),
            commit: install.commit.clone(),
            pinned: install.pinned,
            live_chats: Vec::new(),
            update: view.updates.get(&install.id).and_then(|checked| checked.about(install)),
            untrusted: !view.trusted_sources.contains(&install.source_key),
        }),
    }
}

fn built_in_row(view: &View) -> PluginRow {
    PluginRow {
        machine: LOCAL.to_owned(),
        name: BUILT_IN.to_owned(),
        title: None,
        collection: None,
        origin: PluginOrigin::BuiltIn,
        version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        description: BUILT_IN_DESCRIPTION.to_owned(),
        path: view.built_in_folder.clone(),
        enabled: true,
        can_toggle: false,
        new: false,
        state: PluginState::Ok,
        problems: Vec::new(),
        installed: None,
    }
}

fn plugin_rows(view: &View) -> Vec<PluginRow> {
    let mut rows: Vec<PluginRow> = view.registry.plugins.iter().map(|plugin| plugin_row(view, plugin)).collect();
    rows.push(built_in_row(view));
    rows
}

fn collection_rows(view: &View) -> Vec<CollectionRow> {
    view.registry
        .collections
        .iter()
        .map(|collection| CollectionRow {
            machine: LOCAL.to_owned(),
            name: collection.name.clone(),
            path: path_text(&collection.path),
            own: collection.own,
            problems: collection.problems.iter().map(|problem| to_row_problem(problem, None, problem_file(problem, None, &collection.path))).collect(),
            plugins: view.registry.plugins.iter().filter(|plugin| plugin.collection_path == collection.path && plugin.collection == collection.name).count() as u32,
        })
        .collect()
}

/// The row of the plugin an id names, with the part of `plugin.show` that the list leaves out.
fn find(view: &View, name: &str) -> Option<(PluginRow, Value, Value)> {
    if name == BUILT_IN {
        return Some((built_in_row(view), Value::Null, Value::Null));
    }
    let plugin = view.registry.plugin(name)?;
    Some((plugin_row(view, plugin), plugin.entry.clone(), plugin.manifest.clone().unwrap_or(Value::Null)))
}

// ---- Reading everything -------------------------------------------------------------------------------------------------------

/// `<CloudDocs>/<top>/plugins/personal` when the workspace root lies in an iCloud Drive folder (so a second Mac on the same iCloud finds
/// the same collection), else `<config home>/plugins/personal`.
pub(crate) fn default_collection_dir(workspaces_root: Option<&Path>, home: &Path, config_home: &Path) -> PathBuf {
    let cloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
    let top = workspaces_root.and_then(|root| root.strip_prefix(&cloud).ok()).and_then(|inside| inside.components().next()).and_then(|first| match first {
        std::path::Component::Normal(name) => Some(name.to_owned()),
        _ => None,
    });
    match top {
        Some(top) => cloud.join(top).join("plugins").join("personal"),
        None => config_home.join("plugins").join("personal"),
    }
}

/// Makes the collection folder, its first plugin's folder and its index, unless the index is there: an index is never overwritten.
fn create_default_collection(dir: &Path) -> io::Result<()> {
    let index = dir.join(INDEX_FILE);
    if index.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir.join(FIRST_PLUGIN))?;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&index) {
        Ok(mut file) => io::Write::write_all(&mut file, DEFAULT_INDEX.as_bytes()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// Writes `plugins.collections` into `daemon.json` in `home`, keeping every other key of the file and of `plugins`.
fn write_collections_in(home: &Path, list: &[String], apply: impl FnOnce(&Config)) -> Result<Config, String> {
    config::merge_fields(home, "plugins", std::iter::once(("collections".to_owned(), json!(list))).collect(), apply)
}

fn write_collections(inner: &Inner, list: &[String]) -> Result<(), String> {
    write_collections_in(&inner.options.paths.config_home, list, |applied| *lock(&inner.config) = applied.clone()).map(drop)
}

/// Makes the default collection (see `default_collection_dir`) and answers its folder. `None` when it cannot be made.
fn make_default_collection(workspaces_root: Option<&str>, config_home: &Path) -> Option<String> {
    let root = workspaces_root.map(expand_home);
    let dir = default_collection_dir(root.as_deref(), &home(), config_home);
    match create_default_collection(&dir) {
        Ok(()) => Some(path_text(&dir)),
        Err(e) => {
            tracing::warn!(error = %e, dir = %dir.display(), "cannot make the default plugin collection");
            None
        }
    }
}

/// A config with no `plugins.collections` gets the default collection written into `daemon.json`, so the choice sticks when
/// `agent_workspaces.root` changes later. The daemon does this before it starts watching `daemon.json`: its own write must not come
/// back as a `config.changed` event of a person's edit. Any failure leaves the config as it was; the default is then used from memory.
pub(crate) fn pin_default_collection(config_home: &Path, config: Config) -> Config {
    if config.plugins.collections.is_some() {
        return config;
    }
    let Some(dir) = make_default_collection(config.agent_workspaces.root.as_deref(), config_home) else { return config };
    write_collections_in(config_home, &[dir], |_| {}).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "the default plugin collection is in use but not written to daemon.json");
        config
    })
}

/// The list the machine loads: `plugins.collections`, else the default collection. After a person removes the key from a running
/// daemon's `daemon.json` the default stays in use from memory and is not written back: the write would answer the person's edit with
/// an edit of the daemon's own.
fn listed(inner: &Inner) -> Vec<String> {
    let (collections, root) = {
        let config = lock(&inner.config);
        (config.plugins.collections.clone(), config.agent_workspaces.root.clone())
    };
    collections.unwrap_or_else(|| make_default_collection(root.as_deref(), &inner.options.paths.config_home).into_iter().collect())
}

fn collection_problem(raw: &str, message: String) -> Source {
    Source { path: PathBuf::from(raw), index: None, problems: vec![Problem::new(kind::INDEX, message)] }
}

fn sources(raw_list: &[String], last_good: &mut BTreeMap<PathBuf, Index>) -> Vec<Source> {
    let home = home();
    let mut taken: Vec<PathBuf> = Vec::new();
    let mut sources = Vec::new();
    for raw in raw_list {
        let text = raw.trim();
        if text.is_empty() {
            sources.push(collection_problem(raw, "plugins.collections has an empty entry".into()));
            continue;
        }
        let dir = expand_home(text);
        if !dir.is_absolute() {
            sources.push(collection_problem(raw, format!("plugins.collections entry {raw:?} must be an absolute path or start with ~")));
            continue;
        }
        if taken.contains(&dir) {
            sources.push(Source { path: dir, index: None, problems: vec![Problem::new(kind::DUPLICATE, format!("{raw:?} is listed twice in plugins.collections"))] });
            continue;
        }
        taken.push(dir.clone());
        match index::load(&dir, &home) {
            Ok(index) => {
                last_good.insert(dir.clone(), index.clone());
                sources.push(Source { path: dir, index: Some(index), problems: Vec::new() });
            }
            Err(problem) => {
                let kept = last_good.get(&dir).cloned();
                sources.push(Source { path: dir, index: kept, problems: vec![problem] });
            }
        }
    }
    last_good.retain(|dir, _| taken.contains(dir));
    sources
}

fn read_switches(config_home: &Path, previous: &StateFile) -> (StateFile, Option<String>) {
    let path = config_home.join(STATE_FILE);
    let error_file = config_home.join(STATE_ERROR_FILE);
    // An empty file is a bad edit, not a reset: an editor that saves in place truncates first, and a reload that reads the file then
    // would switch every plugin and job back to its default. A file that is gone keeps the last good switches too, since some editors
    // delete before they write; with none read yet (a machine that never had the file) the defaults apply. `{}` resets.
    let parsed = match std::fs::read_to_string(&path) {
        Ok(text) if text.trim().is_empty() => Err(format!("{} is empty; write {{}} to reset the switches", path.display())),
        Ok(text) => serde_json::from_str::<StateFile>(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound && *previous == StateFile::default() => Ok(StateFile::default()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(format!("{} is gone; this machine keeps the switches it read last: write {{}} to reset them", path.display())),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    };
    match parsed {
        Ok(file) => {
            config_file::clear_error(&path, &error_file);
            (file, None)
        }
        Err(reason) => {
            config_file::write_error(&path, &error_file, &reason);
            (previous.clone(), Some(reason))
        }
    }
}

/// Reads the collections, the switches and the database again, replaces the registry, and sends `plugin.changed` when what a client
/// sees is not what the last reload saw.
pub(crate) fn reload(inner: &Arc<Inner>) {
    read_again(inner);
    crate::default_migrate::after_reload(inner);
}

fn read_again(inner: &Arc<Inner>) {
    let runtime = &inner.plugins;
    let _one_at_a_time = lock(&runtime.reloading);
    let raw_list = listed(inner);
    let (mut last_good, previous_switches) = {
        let view = lock(&runtime.view);
        (view.last_good.clone(), view.switches.clone())
    };
    let sources = sources(&raw_list, &mut last_good);
    let installs: BTreeMap<String, Install> = lock(&runtime.db)
        .installs()
        .unwrap_or_else(|e| {
            tracing::error!(error = %e, "cannot read the installs in plugins.db");
            Vec::new()
        })
        .into_iter()
        .map(|install| (install.id.clone(), install))
        .collect();
    let trusted_sources = trusted_sources(&runtime.db);
    let mut registry = ::plugins::scan::scan_all(&sources, &installs.values().map(installed_copy).collect::<Vec<_>>());
    ::plugins::requires::check(&mut registry, env!("CARGO_PKG_VERSION"));
    let (switches, switches_error) = read_switches(&inner.options.paths.config_home, &previous_switches);
    let defaults = {
        let listed: Vec<(String, String, Vec<String>)> = sources
            .iter()
            .zip(&registry.collections)
            .filter_map(|(source, collection)| {
                let names = source.index.as_ref()?.entries.iter().filter_map(|entry| if let ::plugins::Parsed::Good(entry) = entry { Some(entry.name.clone()) } else { None });
                Some((path_text(&source.path), collection.name.clone(), names.collect()))
            })
            .collect();
        let seen: Vec<Seen> = listed.iter().map(|(path, name, plugins)| Seen { path, name, plugins: plugins.iter().map(String::as_str).collect() }).collect();
        lock(&runtime.db).sync(&seen).unwrap_or_else(|e| {
            tracing::error!(error = %e, "cannot read or write plugins.db");
            Defaults::new()
        })
    };
    let watched = watch_targets(&sources, &registry);
    let (changed, inputs_changed, before) = {
        let mut view = lock(&runtime.view);
        let inputs_changed = view.published.is_some() && (view.switches != switches || view.registry != registry);
        view.last_good = last_good;
        // Only what `job_state_in` reads.
        let before = View {
            registry: std::mem::replace(&mut view.registry, registry),
            switches: std::mem::replace(&mut view.switches, switches),
            defaults: std::mem::replace(&mut view.defaults, defaults),
            ..View::default()
        };
        let before = view.published.is_some().then_some(before);
        view.switches_error = switches_error;
        view.installs = installs;
        view.trusted_sources = trusted_sources;
        view.built_in_folder = path_text(&crate::built_in::folder_in(&inner.options.paths.data_home));
        (note_view(&mut view), inputs_changed, before)
    };
    rewatch(inner, watched);
    crate::plugin_bindings::reconcile(inner);
    crate::plugin_mods::check(inner);
    if changed {
        publish_changed(inner);
    } else if inputs_changed {
        reread_workspaces(inner);
    }
    if let Some(before) = before {
        publish_moved_jobs(inner, &before, changed);
    }
    if inputs_changed {
        // An input value or a plugin.yaml can change what a workflow reads (a `$inputs.<key>` schedule), and the poller reads the files
        // again only when its folders change.
        crate::inbox::reread(inner);
    }
}

/// Sends the event of each workflow and schedule whose switch, or whose plugin's switch, is not what it was `before`: their lists carry
/// that state. `plugin.changed` goes first, for the job list, unless the reload `announced` it already. It goes out bare, not through
/// `publish_changed`, whose read of the workspaces would wait on itself under a workspace op (`reread_workspaces`).
///
/// The jobs are listed after the new switches are in force: one that loads later is read with them, and its own event says so.
fn publish_moved_jobs(inner: &Arc<Inner>, before: &View, announced: bool) {
    let workflows = crate::inbox::workflow_ids(&inner.state());
    let schedules: Vec<(String, String)> =
        crate::agent_workspaces::schedule_sources(inner).into_iter().flat_map(|source| source.schedules.into_iter().map(move |schedule| (source.key.clone(), schedule.id))).collect();
    let (workflows, schedules, workspaces) = {
        let view = lock(&inner.plugins.view);
        let moved = |piece: Piece| job_state_in(before, piece) != job_state_in(&view, piece);
        let workflows: Vec<String> = workflows.into_iter().filter(|id| moved(Piece::Workflow(id))).collect();
        let schedules: Vec<(String, String)> = schedules.into_iter().filter(|(workspace, id)| moved(Piece::Schedule { workspace, id })).collect();
        // A plugin's own switch adds or removes its workspaces, which the reload sent already with these fields.
        let row_moved = |piece: Piece| {
            let (before, now) = (job_state_in(before, piece), job_state_in(&view, piece));
            before.plugin_off == now.plugin_off && (before.on, before.new) != (now.on, now.new)
        };
        let mut workspaces: Vec<String> = schedules.iter().filter(|(workspace, id)| row_moved(Piece::Schedule { workspace, id })).map(|(workspace, _)| workspace.clone()).collect();
        workspaces.dedup();
        (workflows, schedules, workspaces)
    };
    if workflows.is_empty() && schedules.is_empty() {
        return;
    }
    if !announced {
        inner.state().hub.publish(Topic::Plugins, "plugin.changed", json!({ "machine": LOCAL }));
    }
    for id in &workflows {
        crate::inbox::publish_workflow(&mut inner.state(), id);
    }
    for (workspace, id) in &schedules {
        crate::scheduler::publish_changed(inner, workspace, id);
    }
    if !workspaces.is_empty() {
        crate::agent_workspaces::publish_changed(inner, &mut inner.state(), &workspaces);
    }
}

fn installed_copy(install: &Install) -> ::plugins::scan::Installed {
    ::plugins::scan::Installed {
        name: install.id.clone(),
        collection: install.collection.clone(),
        folder: PathBuf::from(&install.path),
        description: install.description.clone(),
        version: install.version.clone(),
        entry: serde_json::from_str(&install.entry).unwrap_or(Value::Null),
    }
}

/// The folder `plugin.install` puts copies in: `plugins.installed` of daemon.json, else `plugins` in the data home.
pub(crate) fn installed_dir(inner: &Inner) -> PathBuf {
    let configured = lock(&inner.config).plugins.installed.clone();
    configured.map_or_else(|| inner.options.paths.data_home.join("plugins"), |raw| expand_home(raw.trim()))
}

/// Remembers what the view shows now. True when a client that read it before would read something else.
fn note_view(view: &mut View) -> bool {
    // The overrides and the removed built-in pieces change workspace rows, which a reload after `plugin.changed` reads again.
    let overrides: BTreeMap<&String, &Option<String>> = view.switches.overrides.iter().map(|(key, o)| (key, &o.command)).collect();
    let removed = view.switches.built_in.as_ref().map(|built_in| &built_in.removed);
    let shown = json!({ "plugins": plugin_rows(view), "collections": collection_rows(view), "switches_error": view.switches_error, "overrides": overrides, "built_in_removed": removed }).to_string();
    let first = view.published.is_none();
    let changed = view.published.as_deref() != Some(&shown);
    view.published = Some(shown);
    changed && !first
}

/// Every plugin this machine installed, as `plugins.db` has them.
pub(crate) fn installs(inner: &Inner) -> Vec<Install> {
    lock(&inner.plugins.view).installs.values().cloned().collect()
}

fn trusted_sources(db: &Mutex<PluginDb>) -> BTreeSet<String> {
    let trusted = lock(db).trusted().unwrap_or_else(|e| {
        tracing::error!(error = %e, "cannot read the trusted sources in plugins.db");
        Vec::new()
    });
    trusted.into_iter().map(|t| t.source_key).collect()
}

/// Reads the trusted sources again after a trust or an untrust, and sends `plugin.changed` when the rows read differently.
pub(crate) fn trust_changed(inner: &Inner) {
    // A reload in flight read the trusted set before its scan; waiting for it keeps its older set from landing after this one.
    let _one_at_a_time = lock(&inner.plugins.reloading);
    let trusted = trusted_sources(&inner.plugins.db);
    let changed = {
        let mut view = lock(&inner.plugins.view);
        view.trusted_sources = trusted;
        note_view(&mut view)
    };
    if changed {
        inner.state().hub.publish(Topic::Plugins, "plugin.changed", json!({ "machine": LOCAL }));
    }
}

/// Replaces the update check's finds, and sends `plugin.changed` when the rows read differently.
pub(crate) fn set_updates(inner: &Inner, updates: BTreeMap<String, crate::plugin_updates::Checked>) {
    let changed = {
        let mut view = lock(&inner.plugins.view);
        view.updates = updates;
        note_view(&mut view)
    };
    if changed {
        inner.state().hub.publish(Topic::Plugins, "plugin.changed", json!({ "machine": LOCAL }));
    }
}

/// A switch changes which pieces run, so the poller and the scheduler look now instead of at their next turn.
pub(crate) fn publish_changed(inner: &Arc<Inner>) {
    inner.state().hub.publish(Topic::Plugins, "plugin.changed", json!({ "machine": LOCAL }));
    crate::agent_workspaces::reload(inner);
    crate::inbox::wake(inner);
    crate::scheduler::wake(inner);
}

// ---- Watching the folders -----------------------------------------------------------------------------------------------------

struct Targets {
    /// The folders to watch: each collection and each plugin folder that exists.
    dirs: BTreeSet<PathBuf>,
    /// The paths an event may name for the reload to matter: plugin folders (also missing ones, which a collection folder may gain).
    interesting: BTreeSet<PathBuf>,
}

fn watch_targets(sources: &[Source], registry: &Registry) -> Targets {
    let mut dirs = BTreeSet::new();
    let mut interesting = BTreeSet::new();
    for source in sources.iter().filter(|source| source.path.is_absolute()) {
        if source.path.is_dir() {
            dirs.insert(source.path.clone());
        }
        interesting.insert(source.path.clone());
    }
    for plugin in registry.plugins.iter().filter(|plugin| !plugin.folder.as_os_str().is_empty()) {
        if plugin.folder.is_dir() {
            dirs.insert(plugin.folder.clone());
        }
        interesting.insert(plugin.folder.clone());
    }
    Targets { dirs, interesting }
}

/// Watches the plugin folders on a thread of its own: a new watch takes seconds on a loaded macOS, and the first reload runs while
/// the daemon starts. The folders that stay keep their watch (`watch_roots`). Once a new watch is live the thread asks for one more
/// reload, which reads every file again and sees an edit made before it.
fn rewatch(inner: &Arc<Inner>, targets: Targets) {
    let (wake, roots) = {
        let mut watching = lock(&inner.plugins.watching);
        watching.checked = targets.dirs.iter().flat_map(|dir| [dir.join(INDEX_FILE), dir.join(MANIFEST_FILE)]).chain(targets.interesting.iter().cloned()).collect();
        *lock(&watching.interesting) = targets.interesting;
        // The wanted set, not the watched one: a folder that cannot be watched (an unreadable one) is not tried again on every reload.
        if watching.wanted.as_ref() == Some(&targets.dirs) {
            return;
        }
        let Some(wake) = watching.wake.clone() else { return };
        watching.wanted = Some(targets.dirs);
        (wake, Arc::clone(&watching.roots))
    };
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("plugins-watch".into()).spawn(move || {
        let mut roots = lock(&roots);
        // The newest set, read after the wait: a thread that waited behind a slower one must not put an older set back.
        let Some(inner) = reach.upgrade() else { return };
        let (wanted, interesting, file_events) = {
            let watching = lock(&inner.plugins.watching);
            (watching.wanted.clone().unwrap_or_default(), Arc::clone(&watching.interesting), inner.options.file_events)
        };
        drop(inner);
        let roots = roots.get_or_insert_with(|| Roots::new(file_events, folder_events(interesting, wake.clone())));
        if roots.set(&wanted, &|| crate::is_running(&reach)) {
            let _ = wake.send(());
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the plugin folder watcher");
    }
}

/// Only the top level of a plugin folder matters: one at an outside path can be a whole repository. An event counts when it names an
/// index, a `plugin.yaml` or a plugin folder itself, so the churn of a repository's own files does not reload.
fn folder_events(interesting: Arc<Mutex<BTreeSet<PathBuf>>>, wake: mpsc::Sender<()>) -> impl Fn(notify::Event) + Send + Sync + 'static {
    move |event| {
        let matters = event.paths.iter().any(|path| path.file_name().is_some_and(|name| name == INDEX_FILE || name == MANIFEST_FILE) || lock(&interesting).contains(path));
        if matters {
            let _ = wake.send(());
        }
    }
}

/// How often the plugin files are stamped. On a loaded macOS FSEvents can take many seconds to start a watch or deliver an
/// event (t-8gb3ncx8), so this check is what makes an edit seen; the folder watch only makes it sooner.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// Wakes the reload when a checked file's modified time or size, or the set of checked paths, differs from the last look. A new
/// set wakes it too: the reload that chose the set read the files before this look, and an edit in between would be lost.
fn check_every_second(reach: &std::sync::Weak<Inner>) {
    // Empty, so the first look wakes one reload: the start's own read came before it.
    let mut last = (Vec::new(), Vec::new());
    loop {
        std::thread::sleep(CHECK_EVERY);
        let Some(inner) = reach.upgrade() else { return };
        if inner.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let (checked, wake) = {
            let watching = lock(&inner.plugins.watching);
            (watching.checked.clone(), watching.wake.clone())
        };
        drop(inner);
        let stamps: Vec<_> = checked.iter().map(|path| std::fs::metadata(path).ok().map(|meta| (meta.is_dir(), meta.is_file().then(|| (meta.modified().ok(), meta.len()))))).collect();
        let now = (checked, stamps);
        if last != now
            && let Some(wake) = wake
        {
            let _ = wake.send(());
        }
        last = now;
    }
}

/// Reads everything once and starts the watches and the thread that reloads after them.
pub(crate) fn start(inner: &Arc<Inner>) {
    // Without the records the sweep cannot tell which copies are in use, so it waits for a start that can read them.
    if let Ok(installs) = lock(&inner.plugins.db).installs() {
        let recorded: Vec<PathBuf> = installs.iter().map(|install| PathBuf::from(&install.path)).collect();
        crate::plugin_installs::sweep(&installed_dir(inner), &recorded);
    }
    let (wake, requests) = mpsc::channel::<()>();
    lock(&inner.plugins.watching).wake = Some(wake);
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("plugins-reload".into()).spawn(move || {
        while requests.recv().is_ok() {
            while requests.recv_timeout(DEBOUNCE).is_ok() {}
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            reload(&inner);
        }
    });
    match spawned {
        Ok(thread) => lock(&inner.plugins.watching).reloader = Some(thread),
        Err(e) => tracing::error!(error = %e, "cannot start the plugin reload thread"),
    }
    let reach = Arc::downgrade(inner);
    if let Err(e) = std::thread::Builder::new().name("plugins-check".into()).spawn(move || check_every_second(&reach)) {
        tracing::error!(error = %e, "cannot start the plugin file check");
    }
    reload(inner);
    let reach = Arc::downgrade(inner);
    let switches = config_file::start("plugins-state-watch", &inner.options.paths.config_home, STATE_FILE, inner.options.file_events, move || {
        let Some(inner) = reach.upgrade() else { return false };
        reload(&inner);
        true
    });
    match switches {
        Ok(watch) => lock(&inner.plugins.watching).switches = Some(watch),
        Err(e) => tracing::warn!(error = %e, "cannot watch plugins.json"),
    }
}

// ---- Ops ----------------------------------------------------------------------------------------------------------------------

pub(crate) fn check_this_machine(machine: &str) -> Result<(), RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a plugin op to its machine"));
    }
    Ok(())
}

fn only_local(machine: Option<&str>) -> Result<(), RpcError> {
    machine.map_or(Ok(()), check_this_machine)
}

fn not_found(name: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no plugin {name:?} on this machine")).hint("ktrl plugin list shows the plugins")
}

/// Where one plugin's pieces are, for `plugin.pieces`.
pub(crate) struct PieceSource {
    pub folder: PathBuf,
    pub enabled: bool,
    pub manifest: Value,
    /// Workspaces this machine removed from the built-in plugin (`built_in.removed`): they stay in its folder and do not load.
    pub removed: BTreeSet<String>,
}

/// The plugin `name` names on this machine: None when it does not load (it adds nothing), an error when no collection lists it. The
/// built-in plugin's folder is the one this daemon writes, always on.
pub(crate) fn piece_source(inner: &Inner, name: &str) -> Result<Option<PieceSource>, RpcError> {
    let view = lock(&inner.plugins.view);
    if name == BUILT_IN {
        let removed = view.switches.built_in.as_ref().map(|built_in| built_in.removed.iter().filter_map(|piece| piece.strip_prefix("workspace:")).map(str::to_owned).collect()).unwrap_or_default();
        let folder = crate::built_in::folder_in(&inner.options.paths.data_home);
        return Ok(Some(PieceSource { folder, enabled: true, manifest: Value::Null, removed }));
    }
    let plugin = view.registry.plugin(name).ok_or_else(|| not_found(name))?;
    if !plugin.loadable {
        return Ok(None);
    }
    Ok(Some(PieceSource { folder: plugin.folder.clone(), enabled: is_enabled(&view, plugin), manifest: plugin.manifest.clone().unwrap_or(Value::Null), removed: BTreeSet::new() }))
}

fn show(inner: &Inner, input: &PluginRef) -> Result<PluginDetail, RpcError> {
    check_this_machine(&input.machine)?;
    let (row, index_entry, manifest) = find(&lock(&inner.plugins.view), input.plugin.trim()).ok_or_else(|| not_found(input.plugin.trim()))?;
    Ok(PluginDetail { row, index_entry, manifest })
}

/// Changes `plugins.json` and keeps everything the edit does not touch. A file that does not read is refused, not replaced. The file is
/// replaced by a rename, so the watcher never reads half of it.
///
/// An empty or missing file starts from the switches this daemon holds, which `read_switches` kept from the last good read: an op
/// that writes then keeps them, where starting from nothing would switch every other plugin and job back to its default.
fn edit_state_file(inner: &Inner, edit: impl FnOnce(&mut Value)) -> Result<(), RpcError> {
    let config_home = &inner.options.paths.config_home;
    let refuse = |reason: String| RpcError::new(ErrorKind::Invalid, format!("{reason}; nothing changed"));
    let path = config_home.join(STATE_FILE);
    let _writing = config::writing();
    let kept = || serde_json::to_value(&lock(&inner.plugins.view).switches).expect("the switches render as JSON");
    let mut document = match std::fs::read_to_string(&path) {
        Ok(text) if text.trim().is_empty() => kept(),
        Ok(text) => {
            serde_json::from_str::<StateFile>(&text).map_err(|e| refuse(format!("{} does not read ({e}): fix or delete it first", path.display())))?;
            serde_json::from_str::<Value>(&text).map_err(|e| refuse(format!("{}: {e}", path.display())))?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => kept(),
        Err(e) => return Err(refuse(format!("cannot read {}: {e}", path.display()))),
    };
    edit(&mut document);
    let text = serde_json::to_string_pretty(&document).expect("a JSON value renders") + "\n";
    std::fs::create_dir_all(config_home).map_err(|e| refuse(format!("cannot create {}: {e}", config_home.display())))?;
    crate::paths::write_atomic(&path, text).map_err(|e| refuse(format!("cannot write {}: {e}", path.display())))
}

/// Writes `plugins.<plugin>.inputs.<key>`, or with `None` removes it, keeping every other entry of the file.
pub(crate) fn write_input(inner: &Inner, plugin: &str, key: &str, value: Option<Value>) -> Result<(), RpcError> {
    edit_state_file(inner, |document| match value {
        Some(value) => document["plugins"][plugin]["inputs"][key] = value,
        None => {
            if let Some(inputs) = document.get_mut("plugins").and_then(|plugins| plugins.get_mut(plugin)).and_then(|switch| switch.get_mut("inputs")).and_then(Value::as_object_mut) {
                inputs.remove(key);
            }
        }
    })
}

/// Drops everything `plugins.json` keeps for a plugin: its switch, its jobs' switches and its inputs.
pub(crate) fn forget_plugin(inner: &Inner, name: &str) -> Result<(), RpcError> {
    edit_state_file(inner, |document| {
        if let Some(plugins) = document.get_mut("plugins").and_then(Value::as_object_mut) {
            plugins.remove(name);
        }
    })
}

pub(crate) fn write_switch(inner: &Inner, name: &str, enabled: bool) -> Result<(), RpcError> {
    edit_state_file(inner, |document| document["plugins"][name]["enabled"] = json!(enabled))
}

/// Takes `overrides` out of `plugins.json`, keeping every other entry of the file.
pub(crate) fn drop_command_overrides(inner: &Inner) -> Result<(), RpcError> {
    edit_state_file(inner, |document| {
        if let Some(fields) = document.as_object_mut() {
            fields.remove("overrides");
        }
    })
}

/// Adds `piece` to `built_in.removed` in `plugins.json`, or with `removed` false takes it out, keeping every other entry of the file.
pub(crate) fn write_built_in_removed(inner: &Inner, piece: &str, removed: bool) -> Result<(), RpcError> {
    edit_state_file(inner, |document| {
        let list = document["built_in"]["removed"].as_array().cloned().unwrap_or_default();
        let mut pieces: BTreeSet<String> = list.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        if removed {
            pieces.insert(piece.to_owned());
        } else {
            pieces.remove(piece);
        }
        document["built_in"]["removed"] = json!(pieces);
    })
}

/// Writes `built_in.removed` as `pieces` only when the file has no `built_in` yet: a one-time adoption, which a later edit by the
/// person (an entry taken out) always wins over.
pub(crate) fn adopt_built_in_removed(inner: &Inner, pieces: &BTreeSet<String>) -> Result<(), RpcError> {
    edit_state_file(inner, |document| {
        if document.get("built_in").is_none() {
            document["built_in"]["removed"] = json!(pieces);
        }
    })
}

/// One change to a job's switch: `Some` sets it under the job's plugin, `None` removes it.
pub(crate) struct JobEdit {
    pub job: String,
    pub on: Option<bool>,
}

/// Removes the job from every map of the file, so a job's switch is in one place only.
fn remove_job(document: &mut Value, job: &str) {
    if let Some(jobs) = document.get_mut("jobs").and_then(Value::as_object_mut) {
        jobs.remove(job);
    }
    if let Some(plugins) = document.get_mut("plugins").and_then(Value::as_object_mut) {
        for switch in plugins.values_mut() {
            if let Some(jobs) = switch.get_mut("jobs").and_then(Value::as_object_mut) {
                jobs.remove(job);
            }
        }
    }
}

fn apply_job_edit(document: &mut Value, edit: &JobEdit) {
    remove_job(document, &edit.job);
    let Some(on) = edit.on else { return };
    match job_owner(&edit.job) {
        Some(plugin) => document["plugins"][plugin.as_str()]["jobs"][edit.job.as_str()] = json!(on),
        // Only the jobs migration writes a bare id, for a loose workflow of an old machine: the switch waits in the old top-level map,
        // which nothing runs from, until the drop-default migration moves it to the workflow's new id.
        None => document["jobs"][edit.job.as_str()] = json!(on),
    }
}

/// Writes job switches into `plugins.json` and reloads, so the scheduler and the poller see them at once.
pub(crate) fn write_jobs(inner: &Arc<Inner>, edits: &[JobEdit]) -> Result<(), RpcError> {
    if edits.is_empty() {
        return Ok(());
    }
    edit_state_file(inner, |document| edits.iter().for_each(|edit| apply_job_edit(document, edit)))?;
    reload(inner);
    Ok(())
}

/// The switches of the old top-level `jobs` map, which only migrations read.
pub(crate) fn legacy_job_switches(inner: &Inner) -> Vec<(String, bool)> {
    lock(&inner.plugins.view).switches.jobs.iter().map(|(job, on)| (job.clone(), *on)).collect()
}

/// Every job id that has a switch, in whatever map holds it.
pub(crate) fn switched_jobs(inner: &Inner) -> Vec<String> {
    let view = lock(&inner.plugins.view);
    view.switches.jobs.keys().chain(view.switches.plugins.values().flat_map(|switch| switch.jobs.keys())).cloned().collect()
}

/// The pieces an op of this machine just made run here: each one that has no switch yet is switched on. One that has a switch keeps it, so
/// a workspace edit never turns back on a schedule that the person switched off. Answers the jobs it switched on.
pub(crate) fn made_here(inner: &Arc<Inner>, pieces: &[Piece]) -> Vec<String> {
    let edits: Vec<JobEdit> = {
        let view = lock(&inner.plugins.view);
        pieces
            .iter()
            .filter_map(|piece| {
                let job = piece.job();
                find_job(&view.switches, owner_of(*piece).as_deref(), &job).is_none().then_some(JobEdit { job, on: Some(true) })
            })
            .collect()
    };
    if let Err(e) = write_jobs(inner, &edits) {
        tracing::warn!(error = %e.message, "cannot switch on the jobs this machine made; they show as new");
        return Vec::new();
    }
    edits.into_iter().map(|edit| edit.job).collect()
}

/// Drops the switches of jobs that an op deleted, so a piece made again later under the same id does not inherit one.
pub(crate) fn forget_jobs(inner: &Arc<Inner>, gone: impl Fn(&str) -> bool) {
    let edits: Vec<JobEdit> = switched_jobs(inner).into_iter().filter(|job| gone(job)).map(|job| JobEdit { job, on: None }).collect();
    if let Err(e) = write_jobs(inner, &edits) {
        tracing::warn!(error = %e.message, "cannot drop the switches of deleted jobs");
    }
}

/// Moves switches to new job ids after a rename: `rename` answers the new id of a job it moves. A failure is the rename's failure.
pub(crate) fn rename_jobs(inner: &Arc<Inner>, rename: impl Fn(&str) -> Option<String>) -> Result<(), RpcError> {
    let edits: Vec<JobEdit> = {
        let view = lock(&inner.plugins.view);
        let file = &view.switches;
        let all = file.jobs.iter().chain(file.plugins.values().flat_map(|switch| switch.jobs.iter()));
        all.filter_map(|(job, on)| rename(job).map(|to| [JobEdit { job: job.clone(), on: None }, JobEdit { job: to, on: Some(*on) }])).flatten().collect()
    };
    write_jobs(inner, &edits)
}

fn switch(inner: &Arc<Inner>, input: &PluginRef, enabled: bool) -> Result<PluginRow, RpcError> {
    check_this_machine(&input.machine)?;
    let name = input.plugin.trim();
    if name == BUILT_IN {
        return Err(RpcError::new(ErrorKind::Invalid, "ktrlr is the built-in plugin and is always on").hint("only plugins of a collection can be switched"));
    }
    {
        let view = lock(&inner.plugins.view);
        let plugin = view.registry.plugin(name).ok_or_else(|| not_found(name))?;
        if let Some(blocking) = plugin.problems.iter().find(|problem| problem.blocks()) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("plugin {name:?} has a problem that blocks it: {}", blocking.message)).hint("fix it, then switch the plugin"));
        }
    }
    write_switch(inner, name, enabled)?;
    reload(inner);
    row_of(inner, name)
}

/// The list as `plugins.collections` would hold it now.
fn current_list(inner: &Inner) -> Vec<String> {
    listed(inner)
}

fn same_folder(a: &str, b: &str) -> bool {
    let canonical = |path: &str| {
        let expanded = expand_home(path.trim());
        dunce::canonicalize(&expanded).unwrap_or(expanded)
    };
    canonical(a) == canonical(b)
}

fn collection_add(inner: &Arc<Inner>, input: &CollectionAddIn) -> Result<CollectionRow, RpcError> {
    check_this_machine(&input.machine)?;
    let given = input.path.trim();
    let dir = expand_home(given);
    if !dir.is_absolute() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{given:?} is not an absolute path on this machine")).hint("write the whole path or start it with ~"));
    }
    if !dir.is_dir() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not a folder on this machine; nothing changed", dir.display())));
    }
    if !dir.join(INDEX_FILE).is_file() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} has no {INDEX_FILE}; nothing changed", dir.display()))
            .hint(format!("create {INDEX_FILE} there (schema: 1, name, plugins), or use the default collection")));
    }
    let mut list = current_list(inner);
    if list.iter().any(|listed| same_folder(listed, given)) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{given} is already a collection of this machine; nothing changed")));
    }
    list.push(given.to_owned());
    write_collections(inner, &list).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    reload(inner);
    let view = lock(&inner.plugins.view);
    collection_rows(&view).into_iter().find(|row| same_folder(&row.path, given)).ok_or_else(|| RpcError::new(ErrorKind::Internal, "the collection was added but is not in the list"))
}

fn collection_remove(inner: &Arc<Inner>, input: &CollectionRemoveIn) -> Result<CollectionRemoveOut, RpcError> {
    check_this_machine(&input.machine)?;
    let wanted = input.collection.trim();
    let rows = collection_rows(&lock(&inner.plugins.view));
    let by_path: Vec<&CollectionRow> = rows.iter().filter(|row| row.path == wanted || same_folder(&row.path, wanted)).collect();
    let by_name: Vec<&CollectionRow> = rows.iter().filter(|row| row.name == wanted).collect();
    let row = match (by_path.as_slice(), by_name.as_slice()) {
        ([row], _) | ([], [row]) => (*row).clone(),
        ([], []) => return Err(RpcError::new(ErrorKind::NotFound, format!("no collection {wanted:?} on this machine")).hint("ktrl plugin collection list shows them")),
        _ => return Err(RpcError::new(ErrorKind::Invalid, format!("{wanted:?} names more than one collection")).hint("give the collection's folder")),
    };
    let list = current_list(inner);
    let kept: Vec<String> = list.iter().filter(|listed| !(listed.trim() == row.path || same_folder(listed, &row.path))).cloned().collect();
    if kept.len() == list.len() {
        return Err(RpcError::new(ErrorKind::NotFound, format!("collection {wanted:?} is not in plugins.collections")));
    }
    write_collections(inner, &kept).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    reload(inner);
    Ok(CollectionRemoveOut { machine: LOCAL.to_owned(), name: row.name, path: row.path })
}

pub fn plugin_handlers(router: &mut Router) {
    router.bind_free::<PluginList>(|inner, _, input: PluginListIn| {
        only_local(input.machine.as_deref())?;
        let rows = plugin_rows(&lock(&inner.plugins.view));
        Ok(PluginListOut { plugins: rows.into_iter().map(|row| crate::plugin_installs::with_live_chats(inner, row)).collect(), machines: Vec::new() })
    });
    router.bind_free::<PluginCollectionList>(|inner, _, input: CollectionListIn| {
        only_local(input.machine.as_deref())?;
        Ok(CollectionListOut { collections: collection_rows(&lock(&inner.plugins.view)), machines: Vec::new() })
    });
    router.bind_free::<PluginShow>(|inner, _, input| show(inner, &input));
    router.bind_free::<ktrlr_ops::agent::plugins::PluginPieces>(|inner, _, input| crate::plugin_pieces::pieces(inner, &input));
    router.bind_free::<PluginEnable>(|inner, _, input| switch(inner, &input, true));
    router.bind_free::<PluginDisable>(|inner, _, input| switch(inner, &input, false));
    router.bind_free::<PluginCollectionAdd>(|inner, _, input| collection_add(inner, &input));
    router.bind_free::<PluginCollectionRemove>(|inner, _, input| collection_remove(inner, &input));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_collection_follows_the_workspace_root_into_icloud_drive() {
        let home = Path::new("/Users/me");
        let config_home = Path::new("/Users/me/.config/ktrlr");
        let cloud = "/Users/me/Library/Mobile Documents/com~apple~CloudDocs";
        for (root, expected) in [
            (Some(format!("{cloud}/Ktrlr/workspaces")), format!("{cloud}/Ktrlr/plugins/personal")),
            (Some(format!("{cloud}/Hive/Shared/ws")), format!("{cloud}/Hive/plugins/personal")),
            (Some(format!("{cloud}/Ktrlr")), format!("{cloud}/Ktrlr/plugins/personal")),
            (Some(cloud.to_owned()), "/Users/me/.config/ktrlr/plugins/personal".to_owned()),
            (Some("/Users/me/code/workspaces".to_owned()), "/Users/me/.config/ktrlr/plugins/personal".to_owned()),
            (Some("/Users/other/Library/Mobile Documents/com~apple~CloudDocs/X".to_owned()), "/Users/me/.config/ktrlr/plugins/personal".to_owned()),
            (None, "/Users/me/.config/ktrlr/plugins/personal".to_owned()),
        ] {
            assert_eq!(default_collection_dir(root.as_deref().map(Path::new), home, config_home), Path::new(&expected), "{root:?}");
        }
    }

    /// A test removes its daemon's home after the daemon. The plugin reload, woken by the daemon.json watch or the plugin check, made
    /// `config/plugins/personal` there again, and test runs left dozens of such folders in TMPDIR (t-14xchxd5). A stop waits for both.
    #[test]
    fn a_stopped_daemon_does_not_make_its_removed_home_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        drop(crate::Daemon::open_for_test(&root));
        drop(dir);
        let window = std::time::Instant::now() + std::time::Duration::from_secs(3); // timing: nothing may come back; both looks run each second.
        while std::time::Instant::now() < window {
            assert!(!root.exists(), "the stopped daemon made {} again", root.display());
            std::thread::sleep(std::time::Duration::from_millis(20)); // timing: part of the window above.
        }
    }

    #[test]
    fn the_first_collection_gets_an_index_and_a_personal_plugin_and_an_existing_index_stays() {
        let dir = tempfile::tempdir().unwrap();
        let collection = dir.path().join("plugins/personal");
        create_default_collection(&collection).unwrap();
        assert!(collection.join(FIRST_PLUGIN).is_dir());
        let index = index::load(&collection, Path::new("/home")).unwrap();
        assert_eq!((index.name.as_str(), index.legacy_default.as_deref(), index.entries.len()), ("personal", None, 1));

        std::fs::write(collection.join(INDEX_FILE), "schema: 1\nname: mine\n").unwrap();
        std::fs::remove_dir(collection.join(FIRST_PLUGIN)).unwrap();
        create_default_collection(&collection).unwrap();
        assert_eq!(std::fs::read_to_string(collection.join(INDEX_FILE)).unwrap(), "schema: 1\nname: mine\n");
        assert!(!collection.join(FIRST_PLUGIN).exists(), "nothing is made when the index is there");
    }

    #[test]
    fn a_bad_collection_entry_is_a_problem_row_and_the_rest_load() {
        let (good, again) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for dir in [&good, &again] {
            std::fs::write(dir.path().join(INDEX_FILE), "schema: 1\nname: c\n").unwrap();
        }
        let good_path = good.path().to_str().unwrap().to_owned();
        let list = vec![String::new(), "relative/dir".to_owned(), good_path.clone(), format!("{good_path}/"), "/no/such/collection".to_owned(), again.path().to_str().unwrap().to_owned()];
        let mut last_good = BTreeMap::new();
        let found = sources(&list, &mut last_good);
        let summary: Vec<(bool, Option<&str>)> = found.iter().map(|s| (s.index.is_some(), s.problems.first().map(|p| p.kind.as_str()))).collect();
        assert_eq!(summary, [(false, Some("index")), (false, Some("index")), (true, None), (false, Some("duplicate")), (false, Some("index")), (true, None)]);
        assert!(found[0].problems[0].message.contains("empty"));
        assert!(found[1].problems[0].message.contains("absolute"));
    }

    #[test]
    fn a_collection_whose_index_stops_reading_keeps_its_last_good_copy() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(INDEX_FILE), "schema: 1\nname: c\nplugins:\n  - {name: a, folder: a, description: d}\n").unwrap();
        let list = vec![dir.path().to_str().unwrap().to_owned()];
        let mut last_good = BTreeMap::new();
        assert_eq!(sources(&list, &mut last_good)[0].index.as_ref().unwrap().entries.len(), 1);
        std::fs::write(dir.path().join(INDEX_FILE), "schema: 1\nname: [broken\n").unwrap();
        let found = sources(&list, &mut last_good);
        assert_eq!((found[0].index.as_ref().map(|i| i.entries.len()), found[0].problems[0].kind.as_str()), (Some(1), "index"));
        assert_eq!(sources(&[], &mut last_good).len(), 0);
        assert!(last_good.is_empty(), "a collection that left the list is forgotten");
    }

    #[test]
    fn the_switch_file_refuses_what_it_does_not_know_and_keeps_the_last_good_copy() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(STATE_FILE), r#"{"plugins": {"lab": {"enabled": false}}}"#).unwrap();
        let (good, error) = read_switches(home.path(), &StateFile::default());
        assert_eq!((good.plugins["lab"].enabled, error), (Some(false), None));
        for bad in [r#"{"plugins": {"lab": {"enabled": "yes"}}}"#, r#"{"plugins": {"lab": {"nope": 1}}}"#, r#"{"nope": 1}"#, "{ nope"] {
            std::fs::write(home.path().join(STATE_FILE), bad).unwrap();
            let (kept, error) = read_switches(home.path(), &good);
            assert_eq!((&kept, error.is_some()), (&good, true), "{bad}");
            assert!(home.path().join(STATE_ERROR_FILE).is_file());
        }
        std::fs::write(home.path().join(STATE_FILE), "{}").unwrap();
        assert_eq!(read_switches(home.path(), &good), (StateFile::default(), None));
        assert!(!home.path().join(STATE_ERROR_FILE).exists());
    }

    #[test]
    fn an_empty_or_deleted_switch_file_keeps_the_last_good_switches_and_a_machine_without_one_has_the_defaults() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(STATE_FILE);
        assert_eq!(read_switches(home.path(), &StateFile::default()), (StateFile::default(), None), "never written: the defaults");
        assert!(!home.path().join(STATE_ERROR_FILE).exists());

        std::fs::write(&file, r#"{"plugins": {"lab": {"enabled": false, "jobs": {"workflow:lab:sweep": true}}}}"#).unwrap();
        let (good, _) = read_switches(home.path(), &StateFile::default());
        for (what, change) in [("empty", Some("")), ("blank", Some("  \n")), ("deleted", None)] {
            match change {
                Some(text) => std::fs::write(&file, text).unwrap(),
                None => std::fs::remove_file(&file).unwrap(),
            }
            let (kept, error) = read_switches(home.path(), &good);
            assert_eq!(kept, good, "{what}");
            assert!(error.as_deref().is_some_and(|why| why.contains("write {} to reset")), "{what}: {error:?}");
            assert!(home.path().join(STATE_ERROR_FILE).is_file(), "{what}");
        }
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(read_switches(home.path(), &good), (StateFile::default(), None), "{{}} resets");
        assert!(!home.path().join(STATE_ERROR_FILE).exists());
    }

    #[test]
    fn writing_a_switch_keeps_the_other_entries_and_refuses_a_file_that_does_not_read() {
        let collection = tempfile::tempdir().unwrap();
        let (_dir, daemon) = open_daemon(json!({}), collection.path());
        let inner = &daemon.inner;
        let file = inner.options.paths.config_home.join(STATE_FILE);
        write_switch(inner, "lab", true).unwrap();
        write_switch(inner, "other", false).unwrap();
        write_switch(inner, "lab", false).unwrap();
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(written, json!({"plugins": {"lab": {"enabled": false}, "other": {"enabled": false}}}));
        std::fs::write(&file, "{ nope").unwrap();
        let error = write_switch(inner, "lab", true).unwrap_err();
        assert!(error.message.contains("nothing changed"), "{}", error.message);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ nope");
    }

    #[test]
    fn an_op_that_writes_a_missing_or_empty_switch_file_keeps_the_switches_the_daemon_holds() {
        let collection = tempfile::tempdir().unwrap();
        let (_dir, daemon) = open_daemon(json!({}), collection.path());
        let inner = &daemon.inner;
        let file = inner.options.paths.config_home.join(STATE_FILE);
        let held = json!({"plugins": {"lab": {"enabled": false, "jobs": {"workflow:lab:sweep": true}, "inputs": {"host": "box"}}}, "jobs": {"schedule:/ext#daily": true}, "overrides": {"gtm:gtm": {"command": "codex"}}, "built_in": {"removed": ["workspace:ktrlr"]}});
        for (what, gone) in [("missing", None), ("empty", Some(""))] {
            std::fs::write(&file, held.to_string()).unwrap();
            reload(inner);
            match gone {
                Some(text) => std::fs::write(&file, text).unwrap(),
                None => std::fs::remove_file(&file).unwrap(),
            }
            reload(inner);
            write_switch(inner, "other", true).unwrap();
            let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            let mut want = held.clone();
            want["plugins"]["other"] = json!({"enabled": true});
            assert_eq!(written, want, "{what}: the held switches plus the op's change");
        }
    }

    fn view_with(registry: Registry) -> View {
        View { registry, ..View::default() }
    }

    fn one_plugin(loadable: bool) -> Plugin {
        Plugin {
            name: "lab".into(),
            title: None,
            collection: "c".into(),
            collection_path: "/c".into(),
            origin: ::plugins::Origin::Mine,
            folder: "/c/lab".into(),
            description: "d".into(),
            version: None,
            problems: if loadable { vec![] } else { vec![Problem::new("folder_missing", "folder missing")] },
            loadable,
            entry: json!({"name": "lab"}),
            manifest: None,
            provides: Default::default(),
        }
    }

    #[test]
    fn a_row_is_new_until_it_is_switched_and_a_job_problem_shows_on_its_plugin() {
        let mut view = view_with(Registry { collections: vec![], plugins: vec![one_plugin(true)] });
        view.defaults.insert(("/c".into(), "lab".into()), false);
        let row = plugin_row(&view, &view.registry.plugins[0]);
        assert_eq!((row.enabled, row.new, row.state), (false, true, PluginState::Disabled));

        view.switches.plugins.insert("lab".into(), Switch { enabled: Some(true), ..Switch::default() });
        let row = plugin_row(&view, &view.registry.plugins[0]);
        assert_eq!((row.enabled, row.new, row.state, row.problems.len()), (true, false, PluginState::Ok, 0));

        view.job_problems.insert(("lab".into(), "workflow:lab:sweep".into()), "panicked".into());
        let row = plugin_row(&view, &view.registry.plugins[0]);
        assert_eq!((row.state, row.problems.len()), (PluginState::Problem, 1));
        assert_eq!((row.problems[0].kind.as_str(), row.problems[0].piece.as_deref(), row.problems[0].message.as_str()), ("job", Some("workflow:lab:sweep"), "panicked"));
        assert_eq!((row.problems[0].section.as_str(), row.problems[0].settings.as_deref()), ("jobs", Some("app.settings:plugin:lab#jobs@local")));
    }

    /// The Settings mod's list of plugin page sections, as its source writes it.
    fn page_anchors() -> Vec<String> {
        let main = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../defaults/frame/settings/main.js")).unwrap();
        let line = main.lines().find(|line| line.starts_with("const PLUGIN_ANCHORS = [")).expect("PLUGIN_ANCHORS in the Settings mod");
        line.split('"').skip(1).step_by(2).map(str::to_owned).collect()
    }

    #[test]
    fn every_problem_kind_points_at_a_section_its_plugin_page_has() {
        let anchors = page_anchors();
        for section in section::ALL {
            assert!(anchors.iter().any(|anchor| anchor == section), "{section} is not a section of the plugin page: {anchors:?}");
        }
        let binding = format!("{}inbox.alerts", crate::plugin_bindings::PIECE_PREFIX);
        for kind in kind::ALL {
            for piece in [None, Some("workflow:lab:sweep"), Some(binding.as_str()), Some("input:schedule")] {
                let problem = Problem { kind: (*kind).to_owned(), message: String::new(), piece: piece.map(str::to_owned) };
                assert!(section::ALL.contains(&problem_section(&problem)), "{kind} {piece:?}");
            }
        }
        let section_of = |kind: &str, piece: Option<&str>| to_row_problem(&Problem { kind: kind.to_owned(), message: String::new(), piece: piece.map(str::to_owned) }, Some("lab"), None).section;
        assert_eq!(
            [
                section_of(kind::JOB, Some("workflow:lab:sweep")),
                section_of(kind::PIECE, Some(&binding)),
                section_of(kind::PIECE, Some("input:schedule")),
                section_of(kind::PIECE, Some("mod:panel")),
                section_of(kind::PIECE, Some("skills:skills.yml")),
                section_of(kind::REQUIRES_PLUGIN, None),
                section_of(kind::FOLDER_MISSING, None),
                section_of(kind::PLUGIN_YAML, None)
            ],
            ["jobs", "bindings", "inputs", "adds", "adds", "problems", "source", "source"],
        );
        let collection = to_row_problem(&Problem::new(kind::INDEX, "bad"), None, None);
        assert_eq!((collection.section.as_str(), collection.settings), ("source", None), "a collection has no plugin page to open");
    }

    #[test]
    fn a_plugin_with_a_blocking_problem_is_never_enabled_even_when_switched_on() {
        let mut view = view_with(Registry { collections: vec![], plugins: vec![one_plugin(false)] });
        view.defaults.insert(("/c".into(), "lab".into()), true);
        view.switches.plugins.insert("lab".into(), Switch { enabled: Some(true), ..Switch::default() });
        let row = plugin_row(&view, &view.registry.plugins[0]);
        assert_eq!((row.enabled, row.can_toggle, row.state, row.problems[0].kind.as_str()), (false, false, PluginState::Problem, "folder_missing"));
    }

    #[test]
    fn the_built_in_plugin_is_always_on_and_cannot_be_toggled() {
        let view = View { built_in_folder: "/data/built-in/ktrlr".into(), ..View::default() };
        let row = built_in_row(&view);
        assert_eq!((row.enabled, row.can_toggle, row.origin, row.collection, row.path.as_str()), (true, false, PluginOrigin::BuiltIn, None, "/data/built-in/ktrlr"));
        assert_eq!(row.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    }

    fn open_daemon(config: Value, collection: &Path) -> (tempfile::TempDir, crate::TestDaemon) {
        let dir = tempfile::tempdir().unwrap();
        let paths = ktrlr_proto::Paths::under(dir.path());
        std::fs::create_dir_all(&paths.config_home).unwrap();
        let mut config = config;
        config["plugins"] = json!({"collections": [collection]});
        std::fs::write(paths.config_home.join(config::FILE), config.to_string()).unwrap();
        let mut options = crate::DaemonOptions::new(paths);
        options.built_in_plugin = false;
        (dir, crate::TestDaemon(crate::Daemon::open(options).unwrap()))
    }

    #[test]
    fn a_job_problem_shows_on_its_plugin_until_it_is_cleared_and_only_a_switch_stops_pieces() {
        let collection = tempfile::tempdir().unwrap();
        std::fs::create_dir(collection.path().join("lab")).unwrap();
        std::fs::write(collection.path().join(INDEX_FILE), "schema: 1\nname: c\nplugins:\n  - {name: lab, folder: lab, description: d}\n  - {name: gone, folder: gone, description: d}\n").unwrap();
        let (_dir, daemon) = open_daemon(json!({}), collection.path());
        let inner = &daemon.inner;
        let off = |plugin: &str| switched_off(&lock(&inner.plugins.view), plugin);
        assert_eq!((off("lab"), off("gone"), off("nothing")), (false, false, false), "a missing folder or an unknown id stops nothing");
        assert_eq!(owner_of(Piece::Workflow("lab:sweep")).as_deref(), Some("lab"));

        set_job_problem(inner, "lab", "workflow:lab:sweep", Some("panicked: boom".into()));
        let rows = plugin_rows(&lock(&inner.plugins.view));
        let lab = rows.iter().find(|row| row.name == "lab").unwrap();
        assert_eq!((lab.state, lab.problems.len(), lab.problems[0].kind.as_str(), lab.problems[0].piece.as_deref()), (PluginState::Problem, 1, "job", Some("workflow:lab:sweep")));
        assert!(!off("lab"), "a failed job does not switch its plugin off");
        set_job_problem(inner, "lab", "workflow:lab:sweep", None);
        let rows = plugin_rows(&lock(&inner.plugins.view));
        assert_eq!(rows.iter().find(|row| row.name == "lab").unwrap().state, PluginState::Ok);
    }

    #[test]
    fn a_job_problem_that_does_not_change_is_not_a_change() {
        let mut view = View::default();
        assert!(!note_job(&mut view, "lab", "workflow:a", None), "a job that works has nothing to clear");
        assert!(note_job(&mut view, "lab", "workflow:a", Some("boom".into())));
        assert!(!note_job(&mut view, "lab", "workflow:a", Some("boom".into())));
        assert!(note_job(&mut view, "lab", "workflow:a", Some("bang".into())));
        assert!(note_job(&mut view, "lab", "workflow:a", None));
        assert!(!note_job(&mut view, "lab", "workflow:a", None));
    }

    #[test]
    fn a_piece_belongs_to_the_plugin_its_id_names_and_a_bare_id_to_none() {
        let owners: Vec<Option<String>> = [Piece::Workflow("lab:ci"), Piece::Schedule { workspace: "lab:home", id: "daily" }, Piece::Workflow("ci")].into_iter().map(owner_of).collect();
        assert_eq!(owners, [Some("lab".to_owned()), Some("lab".to_owned()), None]);
        assert_eq!(Piece::Workflow("lab:ci").job(), "workflow:lab:ci");
        assert_eq!(Piece::Schedule { workspace: "lab:home", id: "daily" }.job(), "schedule:lab:home#daily");
        assert_eq!((job_owner("workflow:lab:ci").as_deref(), job_owner("schedule:lab:home#daily").as_deref(), job_owner("workflow:ci")), (Some("lab"), Some("lab"), None));
    }

    #[test]
    fn a_job_runs_only_once_switched_on_and_its_plugin_switch_still_stops_it() {
        let collection = tempfile::tempdir().unwrap();
        std::fs::create_dir(collection.path().join("lab")).unwrap();
        std::fs::write(collection.path().join(INDEX_FILE), "schema: 1\nname: c\nplugins:\n  - {name: lab, folder: lab, description: d}\n").unwrap();
        let (_dir, daemon) = open_daemon(json!({}), collection.path());
        let inner = &daemon.inner;
        let ci = Piece::Workflow("lab:ci");
        assert_eq!(stopped(inner, ci).as_deref(), Some("it is new on this machine and not switched on here"), "a job nobody switched is off");
        made_here(inner, &[ci]);
        assert_eq!(stopped(inner, ci), None);
        let file: Value = serde_json::from_str(&std::fs::read_to_string(inner.options.paths.config_home.join(STATE_FILE)).unwrap()).unwrap();
        assert_eq!(file["plugins"]["lab"]["jobs"]["workflow:lab:ci"], json!(true), "a switch sits under the plugin its id names");

        write_jobs(inner, &[JobEdit { job: "workflow:lab:ci".into(), on: Some(false) }]).unwrap();
        made_here(inner, &[ci]);
        assert_eq!(stopped(inner, ci).as_deref(), Some("it is switched off on this machine"), "an op that writes the piece again keeps the person's switch");

        write_jobs(inner, &[JobEdit { job: "workflow:lab:ci".into(), on: Some(true) }]).unwrap();
        write_switch(inner, "lab", false).unwrap();
        reload(inner);
        assert_eq!(stopped(inner, ci).as_deref(), Some("plugin lab is disabled on this machine"));
    }

    #[test]
    fn a_switch_is_found_under_its_plugin_and_a_rename_moves_it() {
        let file: StateFile = serde_json::from_value(json!({"plugins": {"lab": {"jobs": {"workflow:lab:ci": true}}}, "jobs": {"workflow:top": false}})).unwrap();
        assert_eq!(find_job(&file, Some("lab"), "workflow:lab:ci"), Some(true));
        assert_eq!(find_job(&file, None, "workflow:top"), None, "the old top-level map is only for the migration");
        assert_eq!(find_job(&file, Some("lab"), "workflow:lab:none"), None);

        let mut document = json!({"plugins": {"lab": {"enabled": true, "jobs": {"workflow:lab:ci": true}}}});
        apply_job_edit(&mut document, &JobEdit { job: "workflow:lab:ci".into(), on: None });
        apply_job_edit(&mut document, &JobEdit { job: "workflow:core:renamed".into(), on: Some(true) });
        apply_job_edit(&mut document, &JobEdit { job: "workflow:bare".into(), on: Some(true) });
        assert_eq!(
            document,
            json!({"plugins": {"lab": {"enabled": true, "jobs": {}}, "core": {"jobs": {"workflow:core:renamed": true}}}, "jobs": {"workflow:bare": true}}),
            "a bare id waits at the top level for the migration"
        );
    }

    #[test]
    fn a_view_reports_a_change_only_after_the_first_read() {
        let mut view = View::default();
        assert!(!note_view(&mut view), "the first read is not a change");
        assert!(!note_view(&mut view));
        view.job_problems.insert(("lab".into(), "x".into()), "p".into());
        view.registry.plugins.push(one_plugin(true));
        assert!(note_view(&mut view));
        assert!(!note_view(&mut view));
    }
}
