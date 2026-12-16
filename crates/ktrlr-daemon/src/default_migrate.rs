//! The drop-default migration (`.hive/plans/2026-12-08-drop-the-default-plugin.md`): every piece gets a `<plugin>:<name>` id, and
//! loose pieces move into one target plugin. It runs once per machine, on this machine's daemon, after a backup:
//!
//! 1. The old default plugin's pieces get their `<plugin>:` id in place: their rows, job switches and overrides move to the new
//!    id, and their files stay where they are. Drive bindings need nothing: a plugin's Drive folders never name a workspace project.
//! 2. Every loose piece moves into the target plugin: the root workspaces (with their chats' transcripts), the own workflows folder,
//!    the root `mcps.yaml`, `skills.yml` and shared skills, and the person's own mods and layouts.
//!
//! A workspace with a running chat waits for a later reload, and so does a piece whose move failed. Until nothing is left the
//! migration is not done, and the root stays in `daemon.json` so the next run finds it. The id map grows in `plugin_meta` as pieces
//! move, and `plugin.migration` shows it.
//!
//! The collection index is never written here: both Macs read one shared index, and the other may run an older ktrlr that still
//! reads `default:`. New code ignores the line.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use ktrlr_ops::agent::pieces::PieceKind;
use ktrlr_ops::agent::plugins::{MigrationIn, MigrationMove, MigrationOut, MigrationSkip, PluginMigration, PluginNewIn};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use sessions::{Kind, State};

use crate::inbox::{DIR as WORKFLOWS_DIR, WORKFLOW_EXTENSION};
use crate::paths::expand_home;
use crate::plugin_mods::{PLUGIN_LAYOUTS, PLUGIN_MODS, valid_name};
use crate::plugins::{PLUGIN_WORKFLOWS, with_db, with_registry};
use crate::{Inner, Router, config, lock};

/// The `plugin_meta` key that marks the migration as done on this machine. Its value is the final `plugin.migration` answer.
pub(crate) const DONE_KEY: &str = "default_migrated";
/// The `plugin_meta` key of the id map so far, while the migration is not done.
const PROGRESS_KEY: &str = "default_migrate.progress";

/// The name of the plugin that takes the loose pieces when there is no old default to take them.
const PERSONAL: &str = "personal";
const MCP_LIBRARY: &str = "mcps.yaml";
const SKILL_LIBRARY: &str = "skills.yml";
const PLUGIN_MANIFEST: &str = "plugin.yaml";
const PLUGIN_SKILLS: &str = "skills";
const SKILL_FILE: &str = "SKILL.md";

/// The migration's state in the daemon.
#[derive(Default)]
pub(crate) struct Runtime {
    /// Set once the daemon's start ran the migration, and cleared when it is done: while set, each plugin reload runs what is left.
    armed: AtomicBool,
    pass: Mutex<Pass>,
    /// The id map so far, as (kind, old id, new id), for the hint on an old bare id. Its own lock, held for no other, so a not-found
    /// error can read it under any other lock.
    moved: Mutex<Vec<(String, String, String)>>,
    /// The backup this daemon's first pass made. A later pass adds the files it moves to it instead of making another, so a move that
    /// keeps failing does not leave a backup per reload.
    backup: Mutex<Option<PathBuf>>,
}

/// The pass that runs now, and whether it needs another one after it.
#[derive(Default)]
struct Pass {
    /// The thread that runs it. Its own writes reload the plugins on that thread, and those reloads must not ask for another pass: a
    /// move that keeps failing would then never stop.
    thread: Option<ThreadId>,
    /// Another thread reloaded the plugins meanwhile. The pass may have read what the reload replaced, such as an index that had not
    /// loaded yet, and no later reload is sure to come.
    missed: bool,
}

impl Pass {
    /// Whether the caller's pass may start. One that runs already takes the request instead, unless it made the request itself.
    fn start(&mut self) -> bool {
        let this = std::thread::current().id();
        if let Some(runs) = self.thread {
            self.missed |= runs != this;
            return false;
        }
        *self = Pass { thread: Some(this), missed: false };
        true
    }

    /// Ends the pass. True when another one is due.
    fn end(&mut self) -> bool {
        std::mem::take(self).missed
    }
}

/// The old workspace root: `agent_workspaces.root` of `daemon.json`, else `workspaces` in the config home. Only migrations read it.
pub(crate) fn legacy_root(inner: &Inner) -> PathBuf {
    let configured = lock(&inner.config).agent_workspaces.root.clone();
    configured.as_deref().map_or_else(|| inner.options.paths.config_home.join("workspaces"), expand_home)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kinds {
    Workflow,
    Workspace,
    Mod,
    Layout,
}

impl Kinds {
    fn label(self) -> &'static str {
        match self {
            Kinds::Workflow => "workflow",
            Kinds::Workspace => "workspace",
            Kinds::Mod => "mod",
            Kinds::Layout => "layout",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Existing { name: String, folder: PathBuf },
    New(String),
}

impl Target {
    pub(crate) fn name(&self) -> &str {
        match self {
            Target::Existing { name, .. } | Target::New(name) => name,
        }
    }
}

/// A piece of the old default plugin that gets its `<plugin>:` id where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IdMove {
    pub kind: Kinds,
    pub from: String,
    pub to: String,
    /// The workspace's folder, for a workspace.
    pub dir: Option<PathBuf>,
}

/// A loose piece and the id it gets in the target plugin. `name` is the name it gets there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LooseMove {
    Workspace { key: String, dir: PathBuf, name: String },
    Workflow { stem: String, file: PathBuf, name: String },
    Mcp { name: String, to: String },
    Package { name: String, to: String },
    SharedSkill { name: String, dir: PathBuf, to: String },
    Mod { name: String, dir: PathBuf, to: String },
    Layout { name: String, file: PathBuf, to: String },
}

impl LooseMove {
    fn shown(&self, plugin: &str) -> MigrationMove {
        let qualified = |name: &str| format!("{plugin}:{name}");
        let (kind, from, to) = match self {
            LooseMove::Workspace { key, name, .. } => ("workspace", key.clone(), qualified(name)),
            LooseMove::Workflow { stem, name, .. } => ("workflow", stem.clone(), qualified(name)),
            LooseMove::Mcp { name, to } => ("mcp", name.clone(), qualified(to)),
            LooseMove::Package { name, to } => ("skill-package", name.clone(), qualified(to)),
            LooseMove::SharedSkill { name, to, .. } => ("shared-skill", name.clone(), qualified(to)),
            LooseMove::Mod { name, to, .. } => ("mod", name.clone(), qualified(to)),
            LooseMove::Layout { name, to, .. } => ("layout", name.clone(), qualified(to)),
        };
        MigrationMove { kind: kind.to_owned(), from, to }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Skip {
    pub id: String,
    pub why: String,
    /// A later pass may move it (a running chat, a move that failed, a library that does not read): the migration is not done
    /// until it does. Otherwise the skip is final, such as a shadowed piece that starts fresh.
    pub waits: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub target: Target,
    /// The old default's name, when it has pieces with bare ids.
    pub old: Option<String>,
    pub ids: Vec<IdMove>,
    pub loose: Vec<LooseMove>,
    pub skipped: Vec<Skip>,
    /// `agent_workspaces.root` is set in `daemon.json`: the last step has work.
    pub leftovers: bool,
    /// The own collection's index has loaded. Until it has, nothing runs: an index that syncs late may name the old default, which
    /// decides the target and which pieces have bare ids.
    pub ready: bool,
}

impl Plan {
    fn is_empty(&self) -> bool {
        self.old.is_none() && self.loose.is_empty() && self.skipped.is_empty() && !self.leftovers
    }
}

/// The first collection's old `default:` plugin, when it is the person's own and loads: its pieces have bare ids.
struct OldDefault {
    name: String,
    folder: PathBuf,
    /// A folder plugin of the collection, which can take the loose pieces. An outside `path:` cannot.
    can_take_pieces: bool,
}

fn old_default(inner: &Inner) -> Option<OldDefault> {
    let name = with_registry(inner, |registry| registry.collections.first()?.legacy_default.clone())?;
    own_plugin(inner, &name)
}

/// Own plugin `name` when it loads, and whether its folder can take pieces: a folder plugin can, an outside `path:` cannot.
fn own_plugin(inner: &Inner, name: &str) -> Option<OldDefault> {
    with_registry(inner, |registry| {
        let plugin = registry.plugin(name)?;
        if plugin.origin != ::plugins::Origin::Mine || !plugin.loadable {
            return None;
        }
        Some(OldDefault { name: name.to_owned(), folder: plugin.folder.clone(), can_take_pieces: plugin.entry.get("path").is_none() && plugin.folder.is_dir() })
    })
}

/// A plugin name that no plugin holds yet: `personal`, `personal-2`, and so on.
fn free_plugin_name(inner: &Inner) -> String {
    let taken: BTreeSet<String> = with_registry(inner, |registry| registry.plugins.iter().map(|plugin| plugin.name.clone()).collect());
    let mut name = PERSONAL.to_owned();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{PERSONAL}-{n}");
        n += 1;
    }
    name
}

/// File stems of `dir` with `extension`, sorted. Hidden files and folders are not pieces.
fn stems(dir: &Path, extension: &str) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if name.starts_with('.') || path.is_dir() || path.extension()? != extension {
                return None;
            }
            Some((path.file_stem()?.to_str()?.to_owned(), path))
        })
        .collect();
    out.sort();
    out
}

/// Folders of `dir` (not links), sorted, whose name is a piece name. With `marker`, only those holding that file.
fn folders(dir: &Path, marker: Option<&str>) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, path)| !name.starts_with('.') && valid_name(name) && marker.is_none_or(|file| path.join(file).is_file()))
        .collect();
    out.sort();
    out
}

/// The keys of mapping `key` in a YAML file. A missing file has none; one that does not read is an error.
fn yaml_keys(file: &Path, key: &str) -> Result<Vec<String>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let document: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(document.get(key).and_then(serde_yaml::Value::as_mapping).map(|map| map.keys().filter_map(|k| k.as_str().map(str::to_owned)).collect()).unwrap_or_default())
}

/// The name a loose piece gets in the target: its own, else `<name>-root`, `<name>-root-2`, and so on. The name is then taken.
fn free_name(taken: &mut BTreeSet<String>, name: &str) -> String {
    let mut chosen = name.to_owned();
    let mut n = 1;
    while taken.contains(&chosen) {
        n += 1;
        chosen = if n == 2 { format!("{name}-root") } else { format!("{name}-root-{}", n - 1) };
    }
    taken.insert(chosen.clone());
    chosen
}

/// Workspace keys with a chat that is running or being made. A chat counts as running when its session is Active or Creating: the
/// sessions store has no finer sign of a live agent process.
fn live_chat_workspaces(inner: &Inner) -> BTreeSet<String> {
    let state = inner.state();
    state
        .sessions
        .list()
        .unwrap_or_default()
        .into_iter()
        .filter(|session| session.kind == Kind::Chat && matches!(session.state, State::Active | State::Creating))
        .filter_map(|session| session.workspace)
        .collect()
}

/// The person's own mods and layouts in the config home: the folders and files `installed.json` does not record as shipped. The app
/// writes that file into the same home the daemon reads (`mods::app_dir` is `daemon_paths`). With no record, nothing was shipped there.
fn personal_mods(config_home: &Path) -> (Vec<(String, PathBuf)>, Vec<(String, PathBuf)>) {
    let record: BTreeSet<String> = std::fs::read_to_string(config_home.join("installed.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Map<String, Value>>(&text).ok())
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    let mods = folders(&config_home.join(PLUGIN_MODS), None).into_iter().filter(|(name, _)| !record.contains(name)).collect();
    let layouts = stems(&config_home.join(PLUGIN_LAYOUTS), "json").into_iter().filter(|(name, _)| valid_name(name) && !record.contains(&format!("layout:{name}"))).collect();
    (mods, layouts)
}

fn meta(inner: &Inner, key: &str) -> Option<String> {
    with_db(inner, |db| db.meta(key)).ok().flatten()
}

fn set_meta(inner: &Inner, key: &str, value: Option<&str>) -> Result<(), RpcError> {
    with_db(inner, |db| db.set_meta(key, value)).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot write plugins.db: {e}")))
}

/// What already moved, as the `plugin.migration` answer has it.
fn progress(inner: &Inner) -> Option<MigrationOut> {
    meta(inner, PROGRESS_KEY).and_then(|text| serde_json::from_str(&text).ok())
}

/// What the migration would do on this machine now. Pieces that already moved are not in it.
pub(crate) fn plan(inner: &Inner) -> Plan {
    let done_before = progress(inner);
    let old = old_default(inner);
    let target = match (&done_before, &old) {
        (Some(before), _) => {
            let folder = with_registry(inner, |registry| registry.plugin(&before.target).map(|plugin| plugin.folder.clone()));
            folder.map_or_else(|| Target::New(before.target.clone()), |folder| Target::Existing { name: before.target.clone(), folder })
        }
        (None, Some(old)) if old.can_take_pieces => Target::Existing { name: old.name.clone(), folder: old.folder.clone() },
        // The first-run index makes an own `personal`; a machine that has one uses it rather than a second.
        _ => match own_plugin(inner, PERSONAL).filter(|personal| personal.can_take_pieces) {
            Some(personal) => Target::Existing { name: personal.name, folder: personal.folder },
            None => Target::New(free_plugin_name(inner)),
        },
    };
    let config_home = inner.options.paths.config_home.clone();
    let root = legacy_root(inner);
    let live = live_chat_workspaces(inner);
    let mut skipped = Vec::new();
    // An index that read once keeps its last good copy through a bad edit, and its plugins stay listed: that is loaded too.
    let ready = with_registry(inner, |registry| registry.collections.first().is_some_and(|own| own.problems.is_empty() || registry.plugins.iter().any(|plugin| plugin.collection_path == own.path)));
    if !ready {
        skipped.push(Skip { id: "plugin index".to_owned(), why: "this machine's own plugin index has not loaded yet; the migration waits for it".to_owned(), waits: true });
    }

    let root_workspaces = folders(&root, Some(::workspaces::store::MANIFEST_FILE));
    let loose_workflows = stems(&config_home.join(WORKFLOWS_DIR), WORKFLOW_EXTENSION);
    let mut keys = |file: &Path, key: &str| {
        yaml_keys(file, key).unwrap_or_else(|why| {
            skipped.push(Skip { id: file.display().to_string(), why: format!("{why}; fix it and the next reload moves it"), waits: true });
            Vec::new()
        })
    };
    let root_mcps = keys(&root.join(MCP_LIBRARY), "servers");
    let root_packages = keys(&root.join(SKILL_LIBRARY), "packages");
    let shared_skills = folders(&::workspaces::skills::shared_skills_dir(&root), Some(SKILL_FILE));
    let (mods, layouts) = personal_mods(&config_home);

    // Names the target holds already, by kind. A new plugin holds none.
    let (mut held_workflows, mut held_workspaces, mut held_mcps, mut held_packages, mut held_skills, mut held_mods, mut held_layouts) = Default::default();
    if let Target::Existing { folder, .. } = &target {
        let names = |found: Vec<(String, PathBuf)>| -> BTreeSet<String> { found.into_iter().map(|(name, _)| name).collect() };
        held_workflows = names(stems(&folder.join(PLUGIN_WORKFLOWS), WORKFLOW_EXTENSION));
        held_workspaces = names(folders(&folder.join(::workspaces::store::PLUGIN_WORKSPACES), None));
        held_mcps = yaml_keys(&folder.join(PLUGIN_MANIFEST), "mcps").unwrap_or_default().into_iter().collect();
        held_packages = yaml_keys(&folder.join(SKILL_LIBRARY), "packages").unwrap_or_default().into_iter().collect();
        held_skills = names(folders(&folder.join(PLUGIN_SKILLS), None));
        held_mods = names(folders(&folder.join(PLUGIN_MODS), None));
        held_layouts = names(stems(&folder.join(PLUGIN_LAYOUTS), "json"));
    }

    let mut loose = Vec::new();
    for (key, dir) in &root_workspaces {
        if live.contains(key) {
            skipped.push(Skip { id: key.clone(), why: "a chat is running; it moves on a later reload".to_owned(), waits: true });
            held_workspaces.insert(key.clone());
            continue;
        }
        loose.push(LooseMove::Workspace { key: key.clone(), dir: dir.clone(), name: free_name(&mut held_workspaces, key) });
    }
    for (stem, file) in &loose_workflows {
        loose.push(LooseMove::Workflow { stem: stem.clone(), file: file.clone(), name: free_name(&mut held_workflows, stem) });
    }
    // The root library stays as it was until the run ends, so an entry copied on an earlier pass is still there: it is not loose.
    let copied = |kind: &str, name: &str| done_before.as_ref().is_some_and(|out| out.loose.iter().any(|m| m.kind == kind && m.from == name));
    for name in root_mcps.iter().filter(|name| !copied("mcp", name)) {
        loose.push(LooseMove::Mcp { name: name.clone(), to: free_name(&mut held_mcps, name) });
    }
    for name in root_packages.iter().filter(|name| !copied("skill-package", name)) {
        loose.push(LooseMove::Package { name: name.clone(), to: free_name(&mut held_packages, name) });
    }
    for (name, dir) in &shared_skills {
        loose.push(LooseMove::SharedSkill { name: name.clone(), dir: dir.clone(), to: free_name(&mut held_skills, name) });
    }
    for (name, dir) in &mods {
        loose.push(LooseMove::Mod { name: name.clone(), dir: dir.clone(), to: free_name(&mut held_mods, name) });
    }
    for (name, file) in &layouts {
        loose.push(LooseMove::Layout { name: name.clone(), file: file.clone(), to: free_name(&mut held_layouts, name) });
    }

    // Step 1: the old default's pieces. A loose piece of the same name kept the bare rows, so the default's one starts fresh.
    let mut ids = Vec::new();
    let step1_done = done_before.is_some();
    let old_name = old.as_ref().filter(|_| !step1_done).map(|old| old.name.clone());
    if let Some(old) = old.as_ref().filter(|_| !step1_done) {
        let root_keys: BTreeSet<&str> = root_workspaces.iter().map(|(key, _)| key.as_str()).collect();
        let loose_stems: BTreeSet<&str> = loose_workflows.iter().map(|(stem, _)| stem.as_str()).collect();
        let mod_names: BTreeSet<&str> = mods.iter().map(|(name, _)| name.as_str()).collect();
        let layout_names: BTreeSet<&str> = layouts.iter().map(|(name, _)| name.as_str()).collect();
        let mut add = |kind: Kinds, name: &str, dir: Option<PathBuf>, shadowed: bool| {
            let to = format!("{}:{name}", old.name);
            if shadowed {
                skipped.push(Skip { id: to.clone(), why: format!("a loose {} of that name kept the old id's records; {to} starts fresh", kind.label()), waits: false });
            } else {
                ids.push(IdMove { kind, from: name.to_owned(), to, dir });
            }
        };
        for (name, _) in stems(&old.folder.join(PLUGIN_WORKFLOWS), WORKFLOW_EXTENSION) {
            add(Kinds::Workflow, &name, None, loose_stems.contains(name.as_str()));
        }
        for (name, dir) in folders(&old.folder.join(::workspaces::store::PLUGIN_WORKSPACES), Some(::workspaces::store::MANIFEST_FILE)) {
            add(Kinds::Workspace, &name, Some(dir), root_keys.contains(name.as_str()));
        }
        for (name, _) in folders(&old.folder.join(PLUGIN_MODS), None) {
            add(Kinds::Mod, &name, None, mod_names.contains(name.as_str()));
        }
        for (name, _) in stems(&old.folder.join(PLUGIN_LAYOUTS), "json") {
            if valid_name(&name) {
                add(Kinds::Layout, &name, None, layout_names.contains(name.as_str()));
            }
        }
    }
    let leftovers = lock(&inner.config).agent_workspaces.root.is_some();
    Plan { target, old: old_name, ids, loose, skipped, leftovers, ready }
}

fn done(inner: &Inner) -> Option<MigrationOut> {
    meta(inner, DONE_KEY).map(|text| serde_json::from_str(&text).unwrap_or_else(|_| empty_out(String::new())))
}

fn empty_out(target: String) -> MigrationOut {
    MigrationOut { machine: LOCAL.to_owned(), done: false, backup: None, target, ids: Vec::new(), loose: Vec::new(), skipped: Vec::new() }
}

/// Keeps the id map in memory for `moved_hint`.
fn remember(inner: &Inner, out: &MigrationOut) {
    *lock(&inner.plugins.migration.moved) = out.ids.iter().chain(&out.loose).map(|m| (m.kind.clone(), m.from.clone(), m.to.clone())).collect();
}

/// The hint for an old bare id that an op no longer finds: the id the migration gave it. None for an id with a plugin, and for a
/// path.
pub(crate) fn moved_hint(inner: &Inner, kind: &str, id: &str) -> Option<String> {
    if id.contains(':') || id.starts_with('/') {
        return None;
    }
    let to = lock(&inner.plugins.migration.moved).iter().find(|(k, from, _)| k == kind && from == id).map(|(_, _, to)| to.clone());
    Some(match to {
        Some(to) => format!("{kind} {id:?} moved to {to:?} when its plugin got its id: use {to:?}"),
        None => format!("every {kind} id is <plugin>:<name> now: ktrl {kind} list shows them"),
    })
}

/// The problem with `daemon.json` once the migration is done and `agent_workspaces.root` is set again (by hand, or by an older ktrlr
/// on a config folder that two machines share). Before then the migration still needs the key, so it is no problem.
pub(crate) fn leftover_root_problem(inner: &Inner) -> Option<String> {
    let root = lock(&inner.config).agent_workspaces.root.clone()?;
    meta(inner, DONE_KEY)?;
    Some(format!("agent_workspaces.root ({root}) is set, but ktrlr does not read a workspace root anymore: every workspace is in a plugin; delete the key"))
}

fn shown(inner: &Inner, input: &MigrationIn) -> Result<MigrationOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a read to its machine"));
    }
    if let Some(mut out) = done(inner) {
        out.done = true;
        if lock(&inner.config).agent_workspaces.root.is_some() {
            out.skipped.push(MigrationSkip { id: "agent_workspaces.root".to_owned(), why: "daemon.json sets it, but ktrlr does not read a workspace root anymore: delete the key".to_owned() });
        }
        return Ok(out);
    }
    let plan = plan(inner);
    let mut out = progress(inner).unwrap_or_else(|| empty_out(plan.target.name().to_owned()));
    let pending: Vec<MigrationMove> = plan.loose.iter().map(|m| m.shown(plan.target.name())).collect();
    // A move that failed on the last pass is still pending: its reason shows until a pass moves it.
    let failed: Vec<MigrationSkip> = std::mem::take(&mut out.skipped).into_iter().filter(|skip| pending.iter().any(|m| m.from == skip.id)).collect();
    out.ids.extend(plan.ids.iter().map(|m| MigrationMove { kind: m.kind.label().to_owned(), from: m.from.clone(), to: m.to.clone() }));
    out.loose.extend(pending);
    out.skipped = plan.skipped.iter().map(|s| MigrationSkip { id: s.id.clone(), why: s.why.clone() }).chain(failed).collect();
    Ok(out)
}

pub(crate) fn handlers(router: &mut Router) {
    router.bind_free::<PluginMigration>(|inner, _, input| shown(inner, &input));
}

// ---- Applying ----------------------------------------------------------------------------------------------------------------

/// Runs what is left of the migration, unless it is done or already running. Called at start, once the stores and the plugins are
/// read and before the scheduler and the poller start, and after every plugin reload from then on, so an index that syncs late
/// or a chat that ends still gets its turn.
fn run(inner: &Arc<Inner>) {
    let state = &inner.plugins.migration;
    while state.armed.load(Ordering::SeqCst) && lock(&state.pass).start() {
        let outcome = apply(inner);
        let missed_a_reload = lock(&state.pass).end();
        match outcome {
            Ok(true) => {
                // This reload sets off the next pass.
                crate::plugins::reload(inner);
                crate::agent_workspaces::reload(inner);
                crate::inbox::reread(inner);
                crate::plugins::publish_changed(inner);
                return;
            }
            Ok(false) => {}
            Err(e) => tracing::error!(error = %e.message, "the drop-default migration stopped; the next reload tries again"),
        }
        if !missed_a_reload {
            return;
        }
    }
}

/// Runs the migration at start, and from then on lets plugin reloads run what is left of it.
pub(crate) fn arm(inner: &Arc<Inner>) {
    repair_repeated_copies(inner);
    if let Some(out) = done(inner) {
        remember(inner, &out);
        return;
    }
    if let Some(out) = progress(inner) {
        remember(inner, &out);
    }
    inner.plugins.migration.armed.store(true, Ordering::SeqCst);
    run(inner);
}

/// v0.1.183 copied a root MCP server or skill package again on every reload while a running chat held the run open, as
/// `<name>-root`, `<name>-root-2` and so on. This removes each later copy whose definition is the same as the first copy, and
/// keeps only the first move of each piece in the progress or done record. A copy that differs stays: someone edited it. The
/// record stays as it is until the target's files are clean, so a target that has not loaded yet is repaired on a later start.
fn repair_repeated_copies(inner: &Inner) {
    for key in [PROGRESS_KEY, DONE_KEY] {
        let Some(mut out) = meta(inner, key).and_then(|text| serde_json::from_str::<MigrationOut>(&text).ok()) else { continue };
        let mut first: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut repeats = Vec::new();
        for (at, piece) in out.loose.iter().enumerate() {
            match first.get(&(piece.kind.clone(), piece.from.clone())) {
                Some(kept) => repeats.push((at, kept.clone())),
                None => {
                    first.insert((piece.kind.clone(), piece.from.clone()), piece.to.clone());
                }
            }
        }
        if repeats.is_empty() {
            continue;
        }
        let Some(folder) = with_registry(inner, |registry| registry.plugin(&out.target).map(|plugin| plugin.folder.clone())) else { continue };
        let prefix = format!("{}:", out.target);
        let mut extra: BTreeMap<(PathBuf, &str), Vec<(String, String)>> = BTreeMap::new();
        for (at, kept) in &repeats {
            let piece = &out.loose[*at];
            let file = match piece.kind.as_str() {
                "mcp" => (folder.join(PLUGIN_MANIFEST), "mcps"),
                "skill-package" => (folder.join(SKILL_LIBRARY), "packages"),
                _ => continue,
            };
            if let (Some(copy), Some(kept)) = (piece.to.strip_prefix(&prefix), kept.strip_prefix(&prefix)) {
                extra.entry(file).or_default().push((copy.to_owned(), kept.to_owned()));
            }
        }
        for ((file, map_key), copies) in extra {
            if let Err(e) = remove_same_copies(&file, map_key, &copies) {
                tracing::warn!(error = %e, "cannot remove repeated copies from the drop-default migration; the next start tries again");
                return;
            }
        }
        let repeated: BTreeSet<usize> = repeats.iter().map(|(at, _)| *at).collect();
        out.loose = out.loose.into_iter().enumerate().filter(|(at, _)| !repeated.contains(at)).map(|(_, piece)| piece).collect();
        if let Err(e) = set_meta(inner, key, Some(&serde_json::to_string(&out).expect("the answer renders"))) {
            tracing::warn!(error = %e.message, "cannot save the repaired drop-default record");
        }
    }
}

/// Removes each `(copy, kept)` copy from mapping `key` of a YAML file when its definition equals `kept`'s. Writes only on a change.
fn remove_same_copies(file: &Path, key: &str, copies: &[(String, String)]) -> Result<(), String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let mut document: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    let Some(map) = document.get_mut(key).and_then(serde_yaml::Value::as_mapping_mut) else { return Ok(()) };
    let mut removed = false;
    for (copy, kept) in copies {
        let same = map.get(copy.as_str()).is_some_and(|definition| map.get(kept.as_str()) == Some(definition));
        if same {
            map.remove(copy.as_str());
            removed = true;
        }
    }
    if removed {
        std::fs::write(file, serde_yaml::to_string(&document).map_err(|e| e.to_string())?).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    Ok(())
}

/// A plugin reload ran: what is left runs on its own thread. The reload's caller may hold a lock the migration takes (a workspace
/// op's write guard reaches a reload through its job switches), so running it here could wait on itself.
pub(crate) fn after_reload(inner: &Arc<Inner>) {
    let state = &inner.plugins.migration;
    if !state.armed.load(Ordering::SeqCst) || lock(&state.pass).thread == Some(std::thread::current().id()) {
        return;
    }
    let inner = Arc::clone(inner);
    if let Err(e) = std::thread::Builder::new().name("default-migrate".into()).spawn(move || run(&inner)) {
        tracing::warn!(error = %e, "cannot start the drop-default migration after a reload");
    }
}

/// One pass. True when it changed something.
fn apply(inner: &Arc<Inner>) -> Result<bool, RpcError> {
    let plan = plan(inner);
    if !plan.ready {
        return Ok(false);
    }
    let mut out = progress(inner).unwrap_or_else(|| empty_out(plan.target.name().to_owned()));
    if plan.is_empty() {
        out.done = true;
        out.skipped.clear();
        finish(inner, &out)?;
        return Ok(false);
    }
    if plan.old.is_none() && plan.loose.is_empty() && plan.skipped.iter().any(|skip| skip.waits) {
        // Nothing can move until a running chat ends or a broken file is fixed: no backup for a pass that changes nothing.
        return Ok(false);
    }
    let backup = back_up(inner, &plan)?;
    out.backup = Some(backup.to_string_lossy().into_owned());
    let target = ensure_target(inner, &plan.target)?;
    out.target = target.name.clone();
    let mut skipped: Vec<Skip> = plan.skipped.clone();
    let mut changed = false;
    let mut failed = Vec::new();

    if !plan.ids.is_empty() || plan.old.is_some() {
        step_one(inner, &plan.ids, &mut skipped)?;
        changed = true;
        out.ids.extend(plan.ids.iter().map(|m| MigrationMove { kind: m.kind.label().to_owned(), from: m.from.clone(), to: m.to.clone() }));
        save_progress(inner, &out)?;
    }
    for piece in &plan.loose {
        match move_loose(inner, &target, piece, &plan) {
            Ok(()) => {
                changed = true;
                out.loose.push(piece.shown(&target.name));
                save_progress(inner, &out)?;
            }
            Err(e) => {
                tracing::warn!(error = %e.message, piece = ?piece, "a loose piece did not move; the next reload tries again");
                let id = piece.shown(&target.name).from;
                failed.push(MigrationSkip { id: id.clone(), why: format!("{}; the next reload tries again", e.message) });
                skipped.push(Skip { id, why: e.message, waits: true });
            }
        }
    }
    rewrite_moved_references(&target, &out);
    if skipped.iter().any(|skip| skip.waits) {
        out.skipped = failed;
        save_progress(inner, &out)?;
        // Only a move reloads: a pass whose every move failed must not set off the next one at once.
        return Ok(changed);
    }
    drop_root_setting(inner)?;
    out.done = true;
    out.skipped = skipped.into_iter().map(|s| MigrationSkip { id: s.id, why: s.why }).collect();
    let _ = std::fs::write(backup.join("migration.json"), serde_json::to_string_pretty(&out).unwrap_or_default());
    finish(inner, &out)?;
    Ok(true)
}

fn save_progress(inner: &Inner, out: &MigrationOut) -> Result<(), RpcError> {
    remember(inner, out);
    set_meta(inner, PROGRESS_KEY, Some(&serde_json::to_string(out).expect("the answer renders")))
}

fn finish(inner: &Inner, out: &MigrationOut) -> Result<(), RpcError> {
    remember(inner, out);
    inner.plugins.migration.armed.store(false, Ordering::SeqCst);
    set_meta(inner, DONE_KEY, Some(&serde_json::to_string(out).expect("the answer renders")))?;
    set_meta(inner, PROGRESS_KEY, None)
}

/// The target plugin, made when it is a new one.
struct Taker {
    name: String,
    folder: PathBuf,
}

fn ensure_target(inner: &Arc<Inner>, target: &Target) -> Result<Taker, RpcError> {
    match target {
        Target::Existing { name, folder } => Ok(Taker { name: name.clone(), folder: folder.clone() }),
        Target::New(name) => {
            let row = crate::plugin_index::new_plugin(
                inner,
                &PluginNewIn { machine: LOCAL.to_owned(), name: name.clone(), title: None, description: Some("Your own workspaces and workflows.".to_owned()) },
            )?;
            Ok(Taker { name: row.name, folder: PathBuf::from(row.path) })
        }
    }
}

const DATABASES: [&str; 4] = ["inbox.db", "sessions.db", "memories.db", "plugins.db"];

/// Copies what the pass may change to `<data_home>/migrations/<stamp>-plugins-default/`: the databases, `plugins.json`,
/// `daemon.json`, the index, and every file a loose piece moves out of.
fn back_up(inner: &Inner, plan: &Plan) -> Result<PathBuf, RpcError> {
    let paths = &inner.options.paths;
    let failed = |e: &dyn std::fmt::Display| RpcError::new(ErrorKind::Unavailable, format!("cannot back up before the drop-default migration: {e}")).hint("nothing changed");
    let mut made = lock(&inner.plugins.migration.backup);
    let folder = match made.as_ref() {
        Some(folder) => folder.clone(),
        None => {
            let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%S%.3fZ");
            let folder = paths.data_home.join("migrations").join(format!("{stamp}-plugins-default"));
            std::fs::create_dir_all(&folder).map_err(|e| failed(&e))?;
            folder
        }
    };
    let first = made.is_none();
    for name in DATABASES.iter().filter(|_| first) {
        let source = paths.data_home.join(name);
        if source.is_file() {
            crate::pieces::vacuum_into(&source, &folder.join(name)).map_err(|e| failed(&e))?;
        }
    }
    let index = with_registry(inner, |registry| registry.collections.first().map(|collection| collection.path.join(::plugins::INDEX_FILE)));
    let files = [paths.config_home.join("plugins.json"), paths.config_home.join(config::FILE)].into_iter().chain(index);
    for file in files.filter(|file| first && file.is_file()) {
        std::fs::copy(&file, folder.join(file.file_name().expect("a file has a name"))).map_err(|e| failed(&e))?;
    }
    let root = legacy_root(inner);
    for piece in &plan.loose {
        let (source, place) = match piece {
            LooseMove::Workspace { dir, key, .. } => (dir.clone(), PathBuf::from("root").join(key)),
            LooseMove::Workflow { file, stem, .. } => (file.clone(), PathBuf::from(WORKFLOWS_DIR).join(format!("{stem}.{WORKFLOW_EXTENSION}"))),
            LooseMove::Mcp { .. } => (root.join(MCP_LIBRARY), PathBuf::from("root").join(MCP_LIBRARY)),
            LooseMove::Package { .. } => (root.join(SKILL_LIBRARY), PathBuf::from("root").join(SKILL_LIBRARY)),
            LooseMove::SharedSkill { dir, name, .. } => (dir.clone(), PathBuf::from("root/.shared/skills").join(name)),
            LooseMove::Mod { dir, name, .. } => (dir.clone(), PathBuf::from(PLUGIN_MODS).join(name)),
            LooseMove::Layout { file, name, .. } => (file.clone(), PathBuf::from(PLUGIN_LAYOUTS).join(format!("{name}.json"))),
        };
        let place = folder.join(place);
        if !place.exists() {
            copy_tree(&source, &place).map_err(|e| failed(&format!("{}: {e}", source.display())))?;
        }
    }
    *made = Some(folder.clone());
    Ok(folder)
}

/// Copies files and folders, not links: a link may point outside what moves.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if kind.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if kind.is_file() {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Moves a file or folder, copying when the two are on different volumes.
fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} already exists", to.display())));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_tree(from, to)?;
            if from.is_dir() { std::fs::remove_dir_all(from) } else { std::fs::remove_file(from) }
        }
    }
}

// ---- Step 1 -------------------------------------------------------------------------------------------------------------------

fn step_one(inner: &Arc<Inner>, ids: &[IdMove], skipped: &mut Vec<Skip>) -> Result<(), RpcError> {
    for id in ids {
        match id.kind {
            Kinds::Workflow => {
                crate::inbox::rename_workflow_rows(inner, &id.from, &id.to)?;
                crate::pieces::move_job_switches(inner, PieceKind::Workflow, &id.from, &id.to)?;
            }
            Kinds::Workspace => {
                let dir = id.dir.clone().unwrap_or_default();
                match crate::agent_workspaces::rekey_workspace(inner, (&id.from, &dir), (&id.to, &dir))? {
                    crate::agent_workspaces::Rekeyed::Done => {}
                    crate::agent_workspaces::Rekeyed::Skipped(why) => skipped.push(Skip { id: id.to.clone(), why: format!("{why}; its old records stay under {}", id.from), waits: false }),
                }
                crate::pieces::move_job_switches(inner, PieceKind::Workspace, &id.from, &id.to)?;
            }
            // The app moves a mod's data and a layout's clicks from the id map.
            Kinds::Mod | Kinds::Layout => {}
        }
    }
    Ok(())
}

// ---- Step 2 -------------------------------------------------------------------------------------------------------------------

fn move_loose(inner: &Arc<Inner>, target: &Taker, piece: &LooseMove, plan: &Plan) -> Result<(), RpcError> {
    let unavailable = |what: String| RpcError::new(ErrorKind::Unavailable, what);
    let root = legacy_root(inner);
    match piece {
        LooseMove::Workspace { key, dir, name } => {
            let to = format!("{}:{name}", target.name);
            let to_dir = target.folder.join(::workspaces::store::PLUGIN_WORKSPACES).join(name);
            crate::agent_workspaces::move_loose_workspace(inner, (key, dir), (&to, &to_dir))?;
            crate::pieces::move_job_switches(inner, PieceKind::Workspace, key, &to)?;
            rename_library_refs(&to_dir, plan);
            Ok(())
        }
        LooseMove::Workflow { stem, file, name } => {
            let to = format!("{}:{name}", target.name);
            crate::plugin_move::move_loose_workflow(inner, stem, file, &target.name, &to)?;
            crate::pieces::move_job_switches(inner, PieceKind::Workflow, stem, &to)
        }
        LooseMove::Mcp { name, to } => {
            let definition = yaml_entry(&root.join(MCP_LIBRARY), "servers", name).map_err(unavailable)?;
            add_yaml_entry(&target.folder.join(PLUGIN_MANIFEST), "mcps", to, definition, Some("schema: 1\n")).map_err(unavailable)
        }
        LooseMove::Package { name, to } => {
            let definition = yaml_entry(&root.join(SKILL_LIBRARY), "packages", name).map_err(unavailable)?;
            add_yaml_entry(&target.folder.join(SKILL_LIBRARY), "packages", to, definition, Some("version: 1\n")).map_err(unavailable)
        }
        LooseMove::SharedSkill { dir, to, .. } => move_path(dir, &target.folder.join(PLUGIN_SKILLS).join(to)).map_err(|e| unavailable(format!("cannot move {}: {e}", dir.display()))),
        LooseMove::Mod { dir, to, .. } => move_path(dir, &target.folder.join(PLUGIN_MODS).join(to)).map_err(|e| unavailable(format!("cannot move {}: {e}", dir.display()))),
        LooseMove::Layout { file, to, .. } => move_path(file, &target.folder.join(PLUGIN_LAYOUTS).join(format!("{to}.json"))).map_err(|e| unavailable(format!("cannot move {}: {e}", file.display()))),
    }
}

/// The definition of `name` in mapping `key` of a YAML file.
fn yaml_entry(file: &Path, key: &str, name: &str) -> Result<serde_yaml::Value, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let document: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    document.get(key).and_then(|map| map.get(name)).cloned().ok_or_else(|| format!("{} has no {key}.{name}", file.display()))
}

/// Adds `name: definition` under mapping `key` of a YAML file. A file without the key gets it appended as text, so its comments
/// stay; a file that has the key is written again from its parsed form. A missing file starts as `start`.
fn add_yaml_entry(file: &Path, key: &str, name: &str, definition: serde_yaml::Value, start: Option<&str>) -> Result<(), String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && start.is_some() => start.unwrap_or_default().to_owned(),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let mut document: serde_yaml::Value =
        if text.trim().is_empty() { serde_yaml::Value::Mapping(Default::default()) } else { serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))? };
    let has_key = document.get(key).is_some_and(|value| !value.is_null());
    let written = if has_key {
        let Some(map) = document.get_mut(key).and_then(serde_yaml::Value::as_mapping_mut) else { return Err(format!("{}: {key} is not a mapping", file.display())) };
        if map.contains_key(name) {
            return Ok(());
        }
        map.insert(serde_yaml::Value::String(name.to_owned()), definition);
        serde_yaml::to_string(&document).map_err(|e| e.to_string())?
    } else {
        let mut block = serde_yaml::Mapping::new();
        block.insert(serde_yaml::Value::String(name.to_owned()), definition);
        let mut wrapped = serde_yaml::Mapping::new();
        wrapped.insert(serde_yaml::Value::String(key.to_owned()), serde_yaml::Value::Mapping(block));
        let without_empty: String = text.lines().filter(|line| line.trim_end() != format!("{key}:") && line.trim_end() != format!("{key}: {{}}")).map(|line| format!("{line}\n")).collect();
        format!("{without_empty}{}", serde_yaml::to_string(&wrapped).map_err(|e| e.to_string())?)
    };
    crate::paths::write_atomic(file, written).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

/// In a moved workspace's manifest, a root MCP server or skill package that moved under another name (`<name>-root`) is named so.
fn rename_library_refs(dir: &Path, plan: &Plan) {
    let renamed: BTreeMap<(&str, &str), &str> = plan
        .loose
        .iter()
        .filter_map(|piece| match piece {
            LooseMove::Mcp { name, to } if name != to => Some((("mcps", name.as_str()), to.as_str())),
            LooseMove::Package { name, to } | LooseMove::SharedSkill { name, to, .. } if name != to => Some((("skills", name.as_str()), to.as_str())),
            _ => None,
        })
        .collect();
    if renamed.is_empty() {
        return;
    }
    let manifest = dir.join(::workspaces::store::MANIFEST_FILE);
    let Ok(mut workspace) = ::workspaces::manifest::load_workspace(&manifest) else { return };
    let mut changed = false;
    for (list, kind) in [(&mut workspace.mcps, "mcps"), (&mut workspace.skills, "skills")] {
        for name in list.iter_mut() {
            if let Some(to) = renamed.get(&(kind, name.as_str())) {
                *name = (*to).to_owned();
                changed = true;
            }
        }
    }
    if changed && let Err(e) = ::workspaces::write::write_workspace(&manifest, &workspace) {
        tracing::warn!(error = %e, file = %manifest.display(), "cannot rename the moved library entries in a moved workspace");
    }
}

/// Points what names a moved piece at its new id: a chat node's literal `workspace:` in the target's workflow files becomes
/// `$workspace.<name>`, and a `mod` in the target's layouts the mod's new id.
fn rewrite_moved_references(target: &Taker, out: &MigrationOut) {
    let by_kind = |kind: &str| -> BTreeMap<String, String> { out.ids.iter().chain(&out.loose).filter(|m| m.kind == kind).map(|m| (m.from.clone(), m.to.clone())).collect() };
    let workspaces = by_kind("workspace");
    let mods = by_kind("mod");
    if !workspaces.is_empty() {
        for (_, file) in stems(&target.folder.join(PLUGIN_WORKFLOWS), WORKFLOW_EXTENSION) {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let rewritten = rewrite_workspace_fields(&text, &workspaces, &target.name);
            if rewritten != text
                && let Err(e) = std::fs::write(&file, rewritten)
            {
                tracing::warn!(error = %e, file = %file.display(), "cannot point a workflow at its moved workspaces");
            }
        }
    }
    if !mods.is_empty() {
        for (_, file) in stems(&target.folder.join(PLUGIN_LAYOUTS), "json") {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let Ok(mut layout) = serde_json::from_str::<Value>(&text) else { continue };
            if rename_mods(&mut layout, &mods) {
                let written = serde_json::to_string_pretty(&layout).expect("a layout renders") + "\n";
                if let Err(e) = std::fs::write(&file, written) {
                    tracing::warn!(error = %e, file = %file.display(), "cannot point a layout at its moved mods");
                }
            }
        }
    }
}

/// `workspace: <old key>` lines, as a chat node writes its workspace, with the old key's new id: `$workspace.<name>` when the new id
/// is in `plugin`, the id itself otherwise. Quotes around the key are kept out of the new value.
fn rewrite_workspace_fields(text: &str, moved: &BTreeMap<String, String>, plugin: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let ending = &line[body.len()..];
        let rewritten = body.split_once("workspace:").and_then(|(before, value)| {
            if !before.trim_start_matches("- ").trim().is_empty() {
                return None;
            }
            let key = value.trim().trim_matches(['"', '\'']);
            let to = moved.get(key)?;
            let reference = to.strip_prefix(&format!("{plugin}:")).map_or_else(|| to.clone(), |name| format!("$workspace.{name}"));
            Some(format!("{before}workspace: {reference}"))
        });
        out.push_str(rewritten.as_deref().unwrap_or(body));
        out.push_str(ending);
    }
    out
}

fn rename_mods(value: &mut Value, moved: &BTreeMap<String, String>) -> bool {
    match value {
        Value::Object(object) => {
            let mut changed = false;
            if let Some(Value::String(name)) = object.get_mut("mod")
                && let Some(to) = moved.get(name.as_str())
            {
                *name = to.clone();
                changed = true;
            }
            for child in object.values_mut() {
                changed |= rename_mods(child, moved);
            }
            changed
        }
        Value::Array(items) => items.iter_mut().fold(false, |changed, item| rename_mods(item, moved) || changed),
        _ => false,
    }
}

/// Takes `agent_workspaces.root` out of `daemon.json`: nothing reads a workspace root anymore.
fn drop_root_setting(inner: &Arc<Inner>) -> Result<(), RpcError> {
    let config_home = &inner.options.paths.config_home;
    let text = std::fs::read_to_string(config_home.join(config::FILE)).unwrap_or_default();
    let Ok(Value::Object(document)) = serde_json::from_str::<Value>(&text) else { return Ok(()) };
    let Some(Value::Object(mut workspaces)) = document.get("agent_workspaces").cloned() else { return Ok(()) };
    if workspaces.remove("root").is_none() {
        return Ok(());
    }
    config::write_key(config_home, "agent_workspaces", &json!(workspaces), |applied| *lock(&inner.config) = applied.clone())
        .map(drop)
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot take agent_workspaces.root out of daemon.json: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_gets_root_in_it() {
        let mut taken: BTreeSet<String> = ["mealie".to_owned()].into();
        assert_eq!(free_name(&mut taken, "mealie"), "mealie-root");
        assert_eq!(free_name(&mut taken, "mealie"), "mealie-root-2");
        assert_eq!(free_name(&mut taken, "notes"), "notes");
    }

    #[test]
    fn a_chat_nodes_literal_workspace_points_at_the_moved_one() {
        let moved: BTreeMap<String, String> = [("notes".to_owned(), "core:notes".to_owned()), ("lab".to_owned(), "lab:lab".to_owned())].into();
        let text = "nodes:\n  - id: a\n    type: chat\n    workspace: notes\n  - id: b\n    workspace: \"lab\"\n  - id: c\n    workspace: other\n    prompt: \"workspace: notes\"\n";
        assert_eq!(
            rewrite_workspace_fields(text, &moved, "core"),
            "nodes:\n  - id: a\n    type: chat\n    workspace: $workspace.notes\n  - id: b\n    workspace: lab:lab\n  - id: c\n    workspace: other\n    prompt: \"workspace: notes\"\n"
        );
    }

    #[test]
    fn an_entry_goes_under_its_key_and_a_file_without_the_key_keeps_its_comments() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plugin.yaml");
        std::fs::write(&file, "# mine\nschema: 1\n").unwrap();
        add_yaml_entry(&file, "mcps", "home", serde_yaml::from_str("{type: http, url: http://h}").unwrap(), None).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# mine\nschema: 1\nmcps:\n  home:"), "{text}");
        add_yaml_entry(&file, "mcps", "two", serde_yaml::from_str("{type: stdio, command: x}").unwrap(), None).unwrap();
        assert_eq!(yaml_keys(&file, "mcps").unwrap(), ["home", "two"]);
        let skills = dir.path().join("skills.yml");
        add_yaml_entry(&skills, "packages", "infra", serde_yaml::from_str("{include: [a]}").unwrap(), Some("version: 1\n")).unwrap();
        assert_eq!(yaml_keys(&skills, "packages").unwrap(), ["infra"]);
    }

    #[test]
    fn a_mod_in_a_layout_takes_its_new_id() {
        let moved: BTreeMap<String, String> = [("plain".to_owned(), "core:plain".to_owned())].into();
        let mut layout = json!({"children": [{"mod": "plain"}, {"mod": "menu"}]});
        assert!(rename_mods(&mut layout, &moved));
        assert_eq!(layout, json!({"children": [{"mod": "core:plain"}, {"mod": "menu"}]}));
    }

    #[test]
    fn shipped_mods_and_layouts_are_not_personal() {
        let home = tempfile::tempdir().unwrap();
        for name in ["menu", "plain", "menu-edited"] {
            std::fs::create_dir_all(home.path().join("mods").join(name)).unwrap();
        }
        std::fs::create_dir_all(home.path().join("layouts/.state")).unwrap();
        for name in ["main", "board"] {
            std::fs::write(home.path().join("layouts").join(format!("{name}.json")), "{}").unwrap();
        }
        std::fs::write(home.path().join("installed.json"), r#"{"menu": {}, "layout:main": {}}"#).unwrap();
        let (mods, layouts) = personal_mods(home.path());
        assert_eq!(mods.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["menu-edited", "plain"]);
        assert_eq!(layouts.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["board"]);
    }

    fn chat_in(workspace: &str, state: State) -> sessions::Session {
        sessions::Session {
            id: "s-chat".into(),
            machine: LOCAL.into(),
            name: "Cleanup".into(),
            slug: "cleanup".into(),
            remote: String::new(),
            repo: String::new(),
            path: String::new(),
            owned: false,
            state,
            launch: Default::default(),
            props: Default::default(),
            tags: Vec::new(),
            created_at: ktrlr_kernel::Timestamp(1),
            updated_at: ktrlr_kernel::Timestamp(1),
            kind: Kind::Chat,
            workspace: Some(workspace.to_owned()),
            source_item: None,
            token_hash: None,
        }
    }

    /// 0.1.183 looped here: a root MCP server or skill package is copied, not moved, so while a running chat holds a root workspace
    /// every reload found it loose again and added it under the next `-root-N` name, and that write set off the next reload.
    #[test]
    fn a_run_that_waits_on_a_live_chat_copies_root_packages_and_servers_once() {
        let home = tempfile::tempdir().unwrap();
        let paths = ktrlr_proto::Paths::under(home.path());
        let root = paths.config_home.join("workspaces");
        std::fs::create_dir_all(root.join("ktrlr")).unwrap();
        std::fs::write(root.join("ktrlr").join(::workspaces::store::MANIFEST_FILE), "version: 6\nname: K\ncommand: claude\n").unwrap();
        std::fs::write(root.join(SKILL_LIBRARY), "version: 1\npackages:\n  tools:\n    include: [tool-*]\n").unwrap();
        std::fs::write(root.join(MCP_LIBRARY), "version: 1\nservers:\n  tool:\n    command: npx\n").unwrap();
        std::fs::create_dir_all(&paths.data_home).unwrap();
        sessions::SessionStore::open(&paths.data_home.join("sessions.db")).unwrap().save(&chat_in("ktrlr", State::Active)).unwrap();

        let daemon = crate::Daemon::open_for_test(home.path());
        let inner = &daemon.inner;
        let target = progress(inner).expect("the run waits on the chat").target;
        let folder = with_registry(inner, |registry| registry.plugin(&target).map(|p| p.folder.clone())).unwrap();
        let read = || (std::fs::read_to_string(folder.join(SKILL_LIBRARY)).unwrap(), std::fs::read_to_string(folder.join(PLUGIN_MANIFEST)).unwrap());
        let first = read();
        assert_eq!(yaml_keys(&folder.join(SKILL_LIBRARY), "packages").unwrap(), ["tools"], "{first:?}");
        assert_eq!(yaml_keys(&folder.join(PLUGIN_MANIFEST), "mcps").unwrap(), ["tool"], "{first:?}");

        for _ in 0..5 {
            assert!(!apply(inner).unwrap(), "a pass that only waits on the chat moves nothing and asks for no reload");
            assert_eq!(read(), first, "the target's files stay the same while the chat runs");
        }
        let loose = progress(inner).unwrap().loose;
        assert_eq!(loose.iter().filter(|m| m.kind == "skill-package" || m.kind == "mcp").count(), 2, "{loose:?}");
        assert!(root.join("ktrlr").is_dir(), "the workspace waits for its chat");

        inner.state().sessions.save(&chat_in("ktrlr", State::Stopped)).unwrap();
        // As in a daemon: a reload sets off the pass. The folder watch may have set one off already, so a pass called from here could
        // find the work done.
        crate::plugins::reload(inner);
        let started = std::time::Instant::now();
        while done(inner).is_none() && started.elapsed() < std::time::Duration::from_secs(60) {
            std::thread::yield_now();
        }
        let out = done(inner).expect("the run finishes once the chat ends");
        assert!(out.loose.iter().any(|m| m.kind == "workspace" && m.from == "ktrlr"), "{out:?}");
        assert_eq!(read().0, first.0, "finishing adds no package");
    }

    #[test]
    fn a_reload_during_a_pass_asks_for_another_unless_the_pass_made_it() {
        let pass = Mutex::new(Pass::default());
        assert!(lock(&pass).start());
        assert!(!lock(&pass).start(), "one pass at a time");
        assert!(!lock(&pass).end(), "its own reload asks for none");
        assert!(lock(&pass).start());
        std::thread::scope(|scope| scope.spawn(|| assert!(!lock(&pass).start())).join().unwrap());
        assert!(lock(&pass).end(), "another thread's reload is not lost");
        assert!(lock(&pass).start());
        assert!(!lock(&pass).end(), "the next pass starts clean");
    }

    /// What v0.1.183 left on a machine whose run a chat held open: the same package and server copied under `-root-N` names.
    #[test]
    fn a_start_removes_the_same_repeated_copies_and_keeps_the_first_move_of_each_piece() {
        let home = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(home.path());
        let inner = &daemon.inner;
        let folder = with_registry(inner, |registry| registry.plugin(PERSONAL).map(|p| p.folder.clone())).expect("the first-run personal plugin");
        let tools = "{include: [tool-*]}";
        std::fs::write(
            folder.join(SKILL_LIBRARY),
            format!("version: 1\npackages:\n  mine: {{include: [x]}}\n  tools: {tools}\n  tools-root: {tools}\n  tools-root-2: {tools}\n  tools-root-3: {{include: [edited]}}\n"),
        )
        .unwrap();
        std::fs::write(folder.join(PLUGIN_MANIFEST), "schema: 1\nmcps:\n  tool: {command: npx}\n  tool-root: {command: npx}\n").unwrap();
        let moved = |kind: &str, from: &str, to: &str| MigrationMove { kind: kind.into(), from: from.into(), to: format!("{PERSONAL}:{to}") };
        let mut out = empty_out(PERSONAL.to_owned());
        out.loose = vec![
            moved("skill-package", "tools", "tools"),
            moved("mcp", "tool", "tool"),
            moved("layout", "board", "board"),
            moved("skill-package", "tools", "tools-root"),
            moved("mcp", "tool", "tool-root"),
            moved("skill-package", "tools", "tools-root-2"),
            moved("skill-package", "tools", "tools-root-3"),
        ];
        set_meta(inner, PROGRESS_KEY, Some(&serde_json::to_string(&out).unwrap())).unwrap();

        repair_repeated_copies(inner);

        assert_eq!(yaml_keys(&folder.join(SKILL_LIBRARY), "packages").unwrap(), ["mine", "tools", "tools-root-3"], "an edited copy stays");
        assert_eq!(yaml_keys(&folder.join(PLUGIN_MANIFEST), "mcps").unwrap(), ["tool"]);
        let kept = progress(inner).unwrap().loose;
        assert_eq!(kept, [moved("skill-package", "tools", "tools"), moved("mcp", "tool", "tool"), moved("layout", "board", "board")]);
        let files = (std::fs::read_to_string(folder.join(SKILL_LIBRARY)).unwrap(), std::fs::read_to_string(folder.join(PLUGIN_MANIFEST)).unwrap());
        repair_repeated_copies(inner);
        assert_eq!((std::fs::read_to_string(folder.join(SKILL_LIBRARY)).unwrap(), std::fs::read_to_string(folder.join(PLUGIN_MANIFEST)).unwrap()), files, "a second start changes nothing");
    }
}
