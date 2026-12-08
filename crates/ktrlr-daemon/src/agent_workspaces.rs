//! This machine's agent workspaces: the root folder and the workspaces of the
//! enabled plugins, read into a snapshot that a watcher keeps current.
//!
//! The service has its own lock, taken for the length of a read and never while
//! the state lock is held; a reload takes the state lock only after it let go of
//! the service, to publish. `reload_guard` makes two reloads (the folder watcher
//! and the config watcher) run one after the other, so the last one to finish is
//! also the newest.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use ::workspaces::manifest::{OnMissed, Schedule, WORKSPACE_VERSION, Workspace};
use ::workspaces::seed;
use ::workspaces::skills::RenderedSkill;
use ::workspaces::store::{BUILT_IN_PLUGIN, MANIFEST_FILE, PLUGIN_WORKSPACES, PluginFolder, Store, WorkspaceStatus, is_watched_file};
use ::workspaces::template;
use ::workspaces::write::{create_workspace, write_workspace};
use ktrlr_ops::Catalog;
use ktrlr_ops::agent::workspaces::{LibraryMcp, ScheduleIn, WorkspaceCreate, WorkspaceCreateIn, WorkspaceDelete, WorkspaceDeleteIn, WorkspaceDeleteOut, WorkspaceUpdate, WorkspaceUpdateIn, LibraryPackage, LibraryPreset, ScheduleRow, WorkspaceDetail, WorkspaceId, WorkspaceLibrary, WorkspaceLibraryOut, WorkspaceList, WorkspaceListOut, WorkspaceRef, WorkspaceRow, WorkspaceShow};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{Value, json};
use sessions::{ItemKind, LOCAL_MACHINE};

use crate::config::AgentWorkspacesConfig;
use crate::paths::expand_home;
use crate::plugins::Piece;
use crate::{Inner, Router, State, lock};

/// A save is several writes; one reload after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(200);

/// The folder that holds the agent workspaces: `agent_workspaces.root`, else `workspaces` in the config home.
pub(crate) fn workspaces_root(config: &AgentWorkspacesConfig, config_home: &Path) -> PathBuf {
    config.root.as_deref().map_or_else(|| config_home.join("workspaces"), expand_home)
}

/// What the loader reads: the root of daemon.json's `agent_workspaces`, and the enabled plugins and command overrides of `plugins.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Settings {
    root: PathBuf,
    /// The enabled plugins, whose workspaces load with the root's.
    plugins: Vec<PluginFolder>,
    /// This machine's agent command per workspace key, from `overrides` in `plugins.json`.
    commands: BTreeMap<String, String>,
}

impl Settings {
    fn from_config(config: &AgentWorkspacesConfig, config_home: &Path, plugins: Vec<PluginFolder>, commands: BTreeMap<String, String>) -> Settings {
        Settings {
            root: workspaces_root(config, config_home),
            plugins,
            commands,
        }
    }

    fn command(&self, status: &WorkspaceStatus, workspace: &Workspace) -> String {
        self.commands.get(&status.dir).cloned().unwrap_or_else(|| workspace.command.clone())
    }
}

struct Service {
    settings: Option<Settings>,
    store: Option<Store>,
    rows: Vec<WorkspaceRow>,
    watched: Vec<PathBuf>,
    watched_root: Option<PathBuf>,
    watcher: Option<RecommendedWatcher>,
}

pub(crate) struct Workspaces {
    /// Makes a write (read the manifest, change it, write it back) run alone, so two edits never lose each other's change. Taken before `reload_guard`.
    write_guard: Mutex<()>,
    reload_guard: Mutex<()>,
    /// Makes watch setups run one after the other. Taken before `reload_guard`, and never held by a reload.
    watch_guard: Mutex<()>,
    service: Mutex<Service>,
    /// Rendered from the op catalog. `Store::open` installs them into a workspace whose packages select them.
    shipped: Vec<RenderedSkill>,
    /// This machine's `ktrl`, for the `ktrl` MCP server a workspace can enable. Unset: the server is not offered.
    ktrl: Option<PathBuf>,
    /// The other plugins whose skills each workspace takes (`<plugin>:<name>`), by key. Its own lock, held for no other: chats
    /// read it at spawn to put those plugins' `bin` on PATH.
    skill_plugins: Mutex<BTreeMap<String, Vec<String>>>,
    /// Set at start (a new daemon is often a new version): the next read regenerates every workspace that enables a shipped
    /// package, so their installed skills match this build.
    refresh_shipped: AtomicBool,
    /// The built-in plugin's folder, once this daemon wrote it.
    pub(crate) built_in: Mutex<Option<PathBuf>>,
}

impl Workspaces {
    pub(crate) fn new(config_home: &Path) -> Workspaces {
        Workspaces {
            write_guard: Mutex::new(()),
            reload_guard: Mutex::new(()),
            watch_guard: Mutex::new(()),
            service: Mutex::new(Service { settings: None, store: None, rows: Vec::new(), watched: Vec::new(), watched_root: None, watcher: None }),
            shipped: crate::skills::shipped_skills(&Catalog::all(), config_home),
            ktrl: std::env::current_exe().ok(),
            refresh_shipped: AtomicBool::new(true),
            skill_plugins: Mutex::new(BTreeMap::new()),
            built_in: Mutex::new(None),
        }
    }
}

fn schedule_rows(workspace: &::workspaces::manifest::Workspace) -> Vec<ScheduleRow> {
    workspace
        .schedules
        .iter()
        .map(|s| ScheduleRow { id: s.id.clone(), name: s.display_name().to_owned(), cron: s.cron.clone(), prompt: s.prompt.clone(), disabled: s.disabled, on_missed: (if s.on_missed == OnMissed::Skip { "skip" } else { "run" }).to_owned(), tags: Vec::new() })
        .collect()
}

fn row(status: &WorkspaceStatus, store: &Store, settings: &Settings, shipped: &[RenderedSkill]) -> WorkspaceRow {
    let id = WorkspaceId::new(LOCAL, &status.dir).to_string();
    let mut row = WorkspaceRow { id, machine: LOCAL.to_owned(), key: status.dir.clone(), name: status.dir.clone(), external: status.external, plugin: status.plugin.clone(), path: status.path.to_string_lossy().into_owned(), run_path: status.installed.then(|| status.run_path.to_string_lossy().into_owned()), command: String::new(), mcps: Vec::new(), skills: Vec::new(), schedules: Vec::new(), problems: Vec::new(), chats: 0, tags: Vec::new() };
    row.problems.extend(status.error.clone());
    let list_error = if status.plugin.is_some() { None } else { store.root_error().map(|e| format!("{e}; this is the last copy read")) };
    row.problems.extend(list_error);
    row.problems.extend(store.hidden(&status.dir).iter().cloned());
    if let Some(workspace) = &status.workspace {
        if !workspace.name.is_empty() {
            row.name.clone_from(&workspace.name);
        }
        row.command = settings.command(status, workspace);
        row.mcps.clone_from(&workspace.mcps);
        row.skills.clone_from(&workspace.skills);
        row.schedules = schedule_rows(workspace);
        row.problems.extend(store.mcp_problems(&status.dir));
        row.problems.extend(store.skill_problems(&status.dir, shipped));
    }
    row
}

fn rows(store: &Store, settings: &Settings, shipped: &[RenderedSkill]) -> Vec<WorkspaceRow> {
    store.statuses().map(|status| row(status, store, settings, shipped)).collect()
}

/// Ids whose row is new, gone or different.
fn changed_ids(before: &[WorkspaceRow], after: &[WorkspaceRow]) -> Vec<String> {
    let old: BTreeMap<&str, &WorkspaceRow> = before.iter().map(|r| (r.id.as_str(), r)).collect();
    let new: BTreeMap<&str, &WorkspaceRow> = after.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut ids: Vec<String> = new.iter().filter(|(id, row)| old.get(*id) != Some(row)).map(|(id, _)| (*id).to_owned()).collect();
    ids.extend(old.keys().filter(|id| !new.contains_key(*id)).map(|id| (*id).to_owned()));
    ids.sort();
    ids
}

/// Makes the root when its parent is there. A root whose parent is missing (an unmounted volume) is reported and read as empty,
/// never replaced.
fn prepare_root(settings: &Settings) {
    if let Err(e) = seed::ensure_root(&settings.root) {
        tracing::warn!(root = %settings.root.display(), error = %e, "agent workspace root is not usable");
    }
}

/// FSEvents watches a tree natively, but notify rebuilds the whole stream on every `watch` call (seconds under load). One recursive
/// watch on the root replaces a call per workspace folder, so a new folder needs no new watch.
const WATCH_ROOT_RECURSIVELY: bool = cfg!(target_os = "macos");

/// The root, every folder in it (a folder with no manifest yet becomes a workspace when one is written there), and of each plugin
/// its folder, its `workspaces/` and every folder in that.
fn watch_set(settings: &Settings) -> Vec<PathBuf> {
    let subfolders = |dir: &Path| -> Vec<PathBuf> {
        let children = std::fs::read_dir(dir).into_iter().flatten().flatten();
        children.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).collect()
    };
    let mut paths = vec![settings.root.clone()];
    if !WATCH_ROOT_RECURSIVELY {
        paths.extend(subfolders(&settings.root));
    }
    for plugin in &settings.plugins {
        let workspaces = plugin.folder.join(PLUGIN_WORKSPACES);
        paths.push(plugin.folder.clone());
        if workspaces.is_dir() {
            paths.extend(subfolders(&workspaces));
            paths.push(workspaces);
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// Loads the root again. With `publish`, a change goes out as `workspace.changed`.
///
/// Changing a watch is slow: on macOS each `watch` call rebuilds the FSEvents stream and waits for its run loop (seconds under
/// load). So the read never waits for it: a changed watch is set up on its own thread (`settle_watch`), which reads again once
/// the watch is live, so a file written in between is not lost. Holding the service lock or blocking `Daemon::open` on the
/// watch made the daemon miss its callers' deadlines.
fn reload_with(inner: &Arc<Inner>, publish: bool) {
    let _serial = lock(&inner.workspaces.reload_guard);
    let (settings, wanted) = wanted_watch(inner);
    let current = watch_is_current(inner, &settings.root, &wanted);
    read_root(inner, &settings, publish);
    if !current {
        let inner = Arc::downgrade(inner);
        let spawned = std::thread::Builder::new().name("workspaces-watch-setup".into()).spawn(move || {
            if let Some(inner) = inner.upgrade() {
                settle_watch(&inner);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "cannot start the agent workspace watcher");
        }
    }
}

fn wanted_watch(inner: &Arc<Inner>) -> (Settings, Vec<PathBuf>) {
    let (plugins, commands) = (crate::plugins::workspace_folders(inner), crate::plugins::command_overrides(inner));
    let mut settings = Settings::from_config(&lock(&inner.config).agent_workspaces, &inner.options.paths.config_home, plugins, commands);
    if inner.options.built_in_plugin {
        settings.plugins.extend(crate::built_in::folder(inner, &settings.root));
    }
    prepare_root(&settings);
    let wanted = watch_set(&settings);
    (settings, wanted)
}

fn watch_is_current(inner: &Arc<Inner>, root: &Path, wanted: &[PathBuf]) -> bool {
    let service = lock(&inner.workspaces.service);
    service.watcher.is_some() && service.watched_root.as_deref() == Some(root) && service.watched == wanted
}

/// Points the watcher at what the config wants, then reads the root again. The config is read again after each watch change: it
/// can change while a slow watch starts, and a read with the old root would overwrite the newer one.
fn settle_watch(inner: &Arc<Inner>) {
    let _one_watch_at_a_time = lock(&inner.workspaces.watch_guard);
    loop {
        let (settings, wanted) = wanted_watch(inner);
        if watch_is_current(inner, &settings.root, &wanted) {
            // Only the read takes `reload_guard`: it must not wait behind a slow watch, or `workspace.add` and the like would.
            let _serial = lock(&inner.workspaces.reload_guard);
            let (settings, _) = wanted_watch(inner);
            read_root(inner, &settings, true);
            return;
        }
        update_watch(inner, &settings.root, wanted);
    }
}

/// Points the watcher at `wanted`. The same root keeps its watcher and only adds and drops paths. A new root gets a new watcher, because the watcher's event filter names the root.
fn update_watch(inner: &Arc<Inner>, root: &Path, wanted: Vec<PathBuf>) {
    let ws = &inner.workspaces;
    let (watcher, watched, same_root) = {
        let mut service = lock(&ws.service);
        let same_root = service.watched_root.as_deref() == Some(root);
        (service.watcher.take(), std::mem::take(&mut service.watched), same_root)
    };
    let watcher = match watcher {
        Some(mut watcher) if same_root => {
            for path in watched.iter().filter(|path| !wanted.contains(path)) {
                let _ = watcher.unwatch(path);
            }
            for path in wanted.iter().filter(|path| !watched.contains(path)) {
                watch_path(&mut watcher, root, path);
            }
            Some(watcher)
        }
        _ => start_watcher(root, &wanted, Arc::downgrade(inner)),
    };
    let mut service = lock(&ws.service);
    service.watcher = watcher;
    service.watched = wanted;
    service.watched_root = Some(root.to_owned());
}

fn read_root(inner: &Arc<Inner>, settings: &Settings, publish: bool) {
    let ws = &inner.workspaces;
    let (all, changed, server_problems, skill_problems) = {
        let mut service = lock(&ws.service);
        let mut store = Store::load(&settings.root).with_plugins(&settings.plugins).with_ktrl(ws.ktrl.clone());
        if let Some(error) = store.root_error() {
            tracing::warn!(root = %settings.root.display(), %error, "cannot read the agent workspace root; keeping the last good copy");
            // `keep_root_entries` takes only a copy of the same root.
            if let Some(previous) = &service.store {
                store.keep_root_entries(previous);
            }
        }
        service.store = Some(store);
        if let Some(store) = &service.store
            && ws.refresh_shipped.swap(false, Ordering::SeqCst)
        {
            refresh_shipped(store, &ws.shipped);
        }
        let all = service.store.as_ref().map(|store| rows(store, settings, &ws.shipped)).unwrap_or_default();
        let changed = changed_ids(&service.rows, &all);
        service.settings = Some(settings.clone());
        service.rows.clone_from(&all);
        let server_problems = service.store.as_ref().map(Store::plugin_server_problems).unwrap_or_default();
        let skill_problems = service.store.as_ref().map(Store::plugin_skill_problems).unwrap_or_default();
        *lock(&ws.skill_plugins) = service.store.as_ref().map(skill_plugins_of).unwrap_or_default();
        (all, changed, server_problems, skill_problems)
    };
    crate::plugins::set_piece_problems(inner, ::workspaces::store::MCP_PIECE, server_problems);
    crate::plugins::set_piece_problems(inner, ::workspaces::store::SKILLS_PIECE, skill_problems);
    let values: Vec<Value> = all.iter().map(|r| serde_json::to_value(r).expect("a row is JSON")).collect();
    {
        let mut state = inner.state();
        state.workspace_rows.clone_from(&values);
        if publish && !changed.is_empty() {
            let with_chats = snapshot(&state);
            state.hub.publish(Topic::Workspaces, "workspace.changed", json!({ "machine": LOCAL, "ids": changed, "workspaces": with_chats }));
        }
    }
    if !changed.is_empty() {
        crate::drive::ensure_projects_soon(inner);
    }
    // A schedule edit, a root change and a `schedules` switch all pass through here, so the scheduler reads them at once.
    crate::scheduler::wake(inner);
}

fn skill_plugins_of(store: &Store) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for status in store.statuses() {
        let Some(workspace) = &status.workspace else { continue };
        let mut plugins: Vec<String> = workspace.skills.iter().filter_map(|name| name.split_once(':')).map(|(plugin, _)| plugin.to_owned()).filter(|plugin| plugin != "ktrlr" && Some(plugin) != status.plugin.as_ref()).collect();
        plugins.sort();
        plugins.dedup();
        if !plugins.is_empty() {
            out.insert(status.dir.clone(), plugins);
        }
    }
    out
}

/// The other plugins whose skills the workspace `key` takes.
pub(crate) fn skill_plugins(inner: &Inner, key: &str) -> Vec<String> {
    lock(&inner.workspaces.skill_plugins).get(key).cloned().unwrap_or_default()
}

/// Regenerates each workspace that enables a built-in package or skill, so its installed `ktrlr-*` skills are this build's.
/// Generation rewrites only what changed and only what it installed (`.claude/skills/.ktrlr-installed`).
fn refresh_shipped(store: &Store, shipped: &[RenderedSkill]) {
    let built_in = |name: &str| crate::built_in::PACKAGES.contains(&name) || name.strip_prefix(BUILT_IN_PLUGIN).is_some_and(|rest| rest.starts_with(':'));
    let keys: Vec<String> = store.statuses().filter(|s| s.workspace.as_ref().is_some_and(|w| w.skills.iter().any(|p| built_in(p)))).map(|s| s.dir.clone()).collect();
    for key in keys {
        if let Err(e) = store.open(&key, shipped) {
            tracing::warn!(workspace = %key, error = %e, "cannot refresh the shipped skills");
        }
    }
}

/// Called when `daemon.json` changed: a new root or external override takes effect at once.
pub(crate) fn reload(inner: &Arc<Inner>) {
    reload_with(inner, true);
}

/// Reads the root once at daemon start and starts the watcher. Nothing is published: nobody is subscribed yet.
pub(crate) fn start(inner: &Arc<Inner>) {
    reload_with(inner, false);
}

pub(crate) fn snapshot(state: &State) -> Vec<Value> {
    let mut values = state.workspace_rows.clone();
    set_chat_counts(state, &mut values);
    set_tags(state, &mut values);
    values
}

/// This machine's tags of `kind` by target: a workspace's key, or a schedule's `<key>#<id>`. Like chat counts, they are read when a row is sent.
fn tags_of_kind(state: &State, kind: ItemKind) -> BTreeMap<String, Vec<String>> {
    state.sessions.tagged(kind).unwrap_or_default().into_iter().filter(|(machine, _, _)| machine == LOCAL_MACHINE).map(|(_, target, tags)| (target, tags)).collect()
}

/// The item_tags target of a workspace's schedule.
pub(crate) fn schedule_target(key: &str, schedule: &str) -> String {
    format!("{key}#{schedule}")
}

fn set_tags(state: &State, rows: &mut [Value]) {
    let (workspaces, schedules) = (tags_of_kind(state, ItemKind::Workspace), tags_of_kind(state, ItemKind::Schedule));
    for row in rows {
        let key = row.get("key").and_then(Value::as_str).unwrap_or_default().to_owned();
        row["tags"] = json!(workspaces.get(&key).cloned().unwrap_or_default());
        for schedule in row.get_mut("schedules").and_then(Value::as_array_mut).into_iter().flatten() {
            let id = schedule.get("id").and_then(Value::as_str).unwrap_or_default();
            schedule["tags"] = json!(schedules.get(&schedule_target(&key, id)).cloned().unwrap_or_default());
        }
    }
}

fn set_row_tags(state: &State, rows: &mut [WorkspaceRow]) {
    let (workspaces, schedules) = (tags_of_kind(state, ItemKind::Workspace), tags_of_kind(state, ItemKind::Schedule));
    for row in rows {
        row.tags = workspaces.get(&row.key).cloned().unwrap_or_default();
        for schedule in &mut row.schedules {
            schedule.tags = schedules.get(&schedule_target(&row.key, &schedule.id)).cloned().unwrap_or_default();
        }
    }
}

/// Whether this machine has the workspace `key`, and with `schedule`, that schedule in it.
pub(crate) fn has(state: &State, key: &str, schedule: Option<&str>) -> bool {
    state.workspace_rows.iter().filter(|row| row.get("key").and_then(Value::as_str) == Some(key)).any(|row| match schedule {
        None => true,
        Some(id) => row.get("schedules").and_then(Value::as_array).is_some_and(|all| all.iter().any(|s| s.get("id").and_then(Value::as_str) == Some(id))),
    })
}

/// Tells subscribers that workspace `key` changed (its chats, its tags or its schedules' tags), with every row as `workspace.changed` carries them.
pub(crate) fn publish_changed(state: &mut State, key: &str) {
    let values = snapshot(state);
    state.hub.publish(Topic::Workspaces, "workspace.changed", json!({ "machine": LOCAL, "ids": [WorkspaceId::new(LOCAL, key).to_string()], "workspaces": values }));
}

/// Chats per workspace key on this machine. The sessions table is the one source, so a row's count is read when it is sent, not cached with it.
fn chat_counts(state: &State) -> BTreeMap<String, u32> {
    let mut counts = BTreeMap::new();
    for chat in state.sessions.list().unwrap_or_default().into_iter().filter(|s| s.kind == sessions::Kind::Chat) {
        *counts.entry(chat.workspace.unwrap_or_default()).or_default() += 1;
    }
    counts
}

fn set_chat_counts(state: &State, rows: &mut [Value]) {
    let counts = chat_counts(state);
    for row in rows {
        let count = row.get("key").and_then(Value::as_str).and_then(|key| counts.get(key)).copied().unwrap_or(0);
        row["chats"] = json!(count);
    }
}

/// Tells subscribers that `key` has another chat count.
pub(crate) fn chats_changed(inner: &Arc<Inner>, key: &str) {
    publish_changed(&mut inner.state(), key);
}

/// What a chat needs from its workspace: the folder and the agent command this machine runs there.
pub(crate) struct ChatWorkspace {
    pub dir: PathBuf,
    pub command: String,
}

/// The workspace a chat starts in. With `generate`, its agent files are rewritten first, so a chat always starts on the current manifest.
/// Nothing is written when the workspace is missing or broken.
pub(crate) fn chat_workspace(inner: &Arc<Inner>, key: &str, generate: bool) -> Result<ChatWorkspace, RpcError> {
    let id = WorkspaceId::new(LOCAL, key);
    let service = lock(&inner.workspaces.service);
    let (Some(store), Some(settings)) = (&service.store, &service.settings) else { return Err(not_found(&id)) };
    let status = store.status(key).ok_or_else(|| not_found(&id))?;
    let Some(workspace) = &status.workspace else {
        let why = status.error.as_deref().unwrap_or("its manifest cannot be read");
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is not usable: {why}")));
    };
    let command = settings.command(status, workspace);
    if !status.path.is_dir() {
        return Err(RpcError::new(ErrorKind::NotFound, format!("the folder of workspace {id} is gone: {}", status.path.display())));
    }
    let dir = status.run_path.clone();
    if generate {
        let outcome = store.open(key, &inner.workspaces.shipped).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("workspace {id} cannot be opened: {e}")))?;
        for problem in &outcome.problems {
            tracing::warn!(workspace = %id, %problem, "workspace opened with a problem");
        }
    }
    if !dir.is_dir() {
        return Err(RpcError::new(ErrorKind::NotFound, format!("the run folder of workspace {id} is gone: {}", dir.display())).hint("open the workspace to make it again"));
    }
    Ok(ChatWorkspace { dir, command })
}

/// A workspace the scheduler reads, with its schedules.
pub(crate) struct ScheduleSource {
    pub key: String,
    /// The workspace's display name, for the prompt that frames a scheduled chat.
    pub name: String,
    pub path: PathBuf,
    pub schedules: Vec<Schedule>,
}

/// Every workspace with a readable manifest, with its schedules. A workspace with a broken manifest is left out: the scheduler cannot tell which schedules it has.
pub(crate) fn schedule_sources(inner: &Arc<Inner>) -> Vec<ScheduleSource> {
    let service = lock(&inner.workspaces.service);
    let Some(store) = &service.store else { return Vec::new() };
    store
        .statuses()
        .filter_map(|status| {
            let workspace = status.workspace.as_ref()?;
            let name = if workspace.name.is_empty() { status.dir.clone() } else { workspace.name.clone() };
            Some(ScheduleSource { key: status.dir.clone(), name, path: status.path.clone(), schedules: workspace.schedules.clone() })
        })
        .collect()
}

fn relevant(roots: &[PathBuf], event: &notify::Event) -> bool {
    let structural = matches!(event.kind, EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_)));
    event.paths.iter().any(|path| {
        let name = path.file_name().and_then(|n| n.to_str());
        // A plugin's `workspaces/` folder, or a folder made in it. Other entries of a plugin folder, which can be a whole repository, do not matter.
        let in_plugin = name == Some(PLUGIN_WORKSPACES) || path.parent().and_then(Path::file_name).is_some_and(|parent| parent == PLUGIN_WORKSPACES);
        is_watched_file(path) || (structural && (in_plugin || path.parent().is_some_and(|dir| roots.iter().any(|root| root == dir))))
    })
}

fn watch_path(watcher: &mut RecommendedWatcher, root: &Path, path: &Path) {
    let mode = if WATCH_ROOT_RECURSIVELY && path == root { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
    if let Err(e) = watcher.watch(path, mode) {
        tracing::debug!(path = %path.display(), error = %e, "cannot watch a workspace folder");
    }
}

/// Watches the root and each workspace folder (not recursively: a manifest is one level down). The thread reloads after a quiet moment and ends when the watcher is dropped.
fn start_watcher(root: &Path, paths: &[PathBuf], inner: Weak<Inner>) -> Option<RecommendedWatcher> {
    let (tx, rx) = mpsc::channel::<()>();
    // Events carry resolved paths, so a root behind a symlink (/tmp on macOS) is matched by both spellings.
    let roots: Vec<PathBuf> = [Some(root.to_owned()), dunce::canonicalize(root).ok()].into_iter().flatten().collect();
    let mut watcher = match notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && relevant(&roots, &event)
        {
            let _ = tx.send(());
        }
    }) {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!(error = %e, "cannot watch the agent workspaces");
            return None;
        }
    };
    for path in paths {
        watch_path(&mut watcher, root, path);
    }
    let spawned = std::thread::Builder::new().name("workspaces-watch".into()).spawn(move || {
        while rx.recv().is_ok() {
            while rx.recv_timeout(DEBOUNCE).is_ok() {}
            let Some(inner) = inner.upgrade() else { return };
            reload(&inner);
        }
    });
    match spawned {
        Ok(_) => Some(watcher),
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the agent workspace watcher");
            None
        }
    }
}

pub(crate) fn local_id(reference: &str) -> Result<WorkspaceId, RpcError> {
    let id = WorkspaceId::parse(reference)?;
    if !id.is_local() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves {LOCAL}/workspace/<key>, not {reference:?}")).hint("the hub rewrites an id of another machine before it forwards it"));
    }
    Ok(id)
}

/// The id with its key as stored: `<default plugin>:<name>` is the bare `<name>`, which is what the default plugin's pieces are keyed by.
pub(crate) fn canonical(inner: &Inner, mut id: WorkspaceId) -> WorkspaceId {
    id.key = canonical_key(inner, &id.key);
    id
}

/// The key as stored. `<default plugin>:<name>` is the bare `<name>`. A folder path is the key that `external-workspaces.yml` gave
/// the workspace at the top of that folder, before `plugin_migrate` made it an outside-path plugin: scripts and agents keep that id
/// (the orchestrator's `bin/orc` among them), so it stays an alias of `<plugin>:<plugin>` for good.
pub(crate) fn canonical_key(inner: &Inner, key: &str) -> String {
    if let Some(moved) = outside_path_key(inner, key) {
        return moved;
    }
    let bare = crate::plugins::default_plugin(inner).and_then(|default| key.strip_prefix(&format!("{default}:")).map(str::to_owned));
    bare.unwrap_or_else(|| key.to_owned())
}

fn outside_path_key(inner: &Inner, key: &str) -> Option<String> {
    let path = expand_home(key);
    if !path.is_absolute() {
        return None;
    }
    let wanted = crate::plugin_index::canonical(&path);
    let service = lock(&inner.workspaces.service);
    let store = service.store.as_ref()?;
    store.statuses().find(|status| status.external && status.plugin.is_some() && crate::plugin_index::canonical(&status.path) == wanted).map(|status| status.dir.clone())
}

/// A workspace that lives in a plugin's folder is that plugin's: the root's create, rename and the like do not apply to it.
fn plugin_of(inner: &Inner, key: &str) -> Option<String> {
    lock(&inner.workspaces.service).store.as_ref().and_then(|store| store.status(key)).and_then(|status| status.plugin.clone())
}

pub(crate) fn not_found(id: &WorkspaceId) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no workspace {id}")).hint("ktrl workspace list shows them")
}

fn show(inner: &Arc<Inner>, input: &WorkspaceRef) -> Result<WorkspaceDetail, RpcError> {
    let id = canonical(inner, local_id(&input.workspace)?);
    let chats = chat_counts(&inner.state()).get(&id.key).copied().unwrap_or(0);
    let service = lock(&inner.workspaces.service);
    let (Some(store), Some(settings)) = (&service.store, &service.settings) else { return Err(not_found(&id)) };
    let status = store.status(&id.key).ok_or_else(|| not_found(&id))?;
    let missing = if status.workspace.is_some() { store.missing(&id.key, &inner.workspaces.shipped).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))? } else { Default::default() };
    let mut row = row(status, store, settings, &inner.workspaces.shipped);
    row.chats = chats;
    let context = status.workspace.as_ref().map(|w| w.context.clone()).unwrap_or_default();
    drop(service);
    set_row_tags(&inner.state(), std::slice::from_mut(&mut row));
    Ok(WorkspaceDetail { row, context, missing_mcps: missing.mcps, missing_packages: missing.packages })
}

/// The skill packages of the plugin in `folder` (its `skills.yml`), each with the skills it selects there: the plugin's own `skills/`
/// and the shipped ones. Read from the folder, so a plugin that is off lists them too. A missing or broken file selects nothing; the
/// store reports a broken one when the plugin loads.
pub(crate) fn plugin_packages(inner: &Inner, folder: &Path) -> Vec<(String, Vec<String>)> {
    use ::workspaces::skills::{SKILLS_DIR, load_shared_skills, load_skill_library, skill_library_path, skill_names};
    let Ok(library) = load_skill_library(&skill_library_path(folder)) else { return Vec::new() };
    let names = skill_names(&inner.workspaces.shipped, &load_shared_skills(&folder.join(SKILLS_DIR)).unwrap_or_default());
    library.packages.iter().map(|(name, package)| (name.clone(), package.members(&names).into_iter().map(|skill| skill.slug).collect())).collect()
}

/// What the workspace root holds, for the drop-default migration: its own workspaces and its library, with the same names the
/// resolvers see. Empty before the first read.
#[derive(Default)]
pub(crate) struct RootInventory {
    /// Workspaces of the root itself: key and folder. External workspaces and plugin workspaces are not here.
    pub workspaces: Vec<(String, PathBuf)>,
    /// Every workspace key of the store with the plugin that holds it (none for the root's own).
    pub keys: Vec<(String, Option<String>)>,
    /// MCP servers of the root's `mcps.yaml`, and of each plugin as `<plugin>:<name>`. Shipped ones are left out.
    pub mcps: Vec<String>,
    /// Skill packages of the root's `skills.yml`, and of each plugin as `<plugin>:<name>`.
    pub packages: Vec<String>,
    /// Skills in the root's `.shared/skills/`.
    pub shared_skills: Vec<String>,
}

pub(crate) fn root_inventory(inner: &Inner) -> RootInventory {
    use ::workspaces::skills::{load_shared_skills, shared_skills_dir};
    let service = lock(&inner.workspaces.service);
    let (Some(store), Some(settings)) = (&service.store, &service.settings) else { return RootInventory::default() };
    RootInventory {
        workspaces: store.statuses().filter(|status| status.plugin.is_none() && !status.external).map(|status| (status.dir.clone(), status.path.clone())).collect(),
        keys: store.statuses().map(|status| (status.dir.clone(), status.plugin.clone())).collect(),
        mcps: store.catalogue().into_iter().filter(|entry| !entry.shipped).map(|entry| entry.id).collect(),
        packages: store.packages(&inner.workspaces.shipped).into_iter().map(|(name, _)| name).collect(),
        shared_skills: load_shared_skills(&shared_skills_dir(&settings.root)).unwrap_or_default().into_iter().map(|skill| skill.slug).collect(),
    }
}

fn library(inner: &Arc<Inner>, machine: &str) -> Result<WorkspaceLibraryOut, RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a library read to its machine"));
    }
    let ws = &inner.workspaces;
    let service = lock(&ws.service);
    let (mcps, packages) = match &service.store {
        Some(store) => (
            store.catalogue().into_iter().map(|entry| LibraryMcp { id: entry.id, transport: entry.server.transport.as_str().to_owned(), shipped: entry.shipped }).collect(),
            store.packages(&ws.shipped).into_iter().map(|(name, skills)| LibraryPackage { name, skills }).collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    let presets = template::presets().iter().map(|p| LibraryPreset { id: p.id.to_owned(), label: p.label.to_owned(), command: p.command.to_owned() }).collect();
    Ok(WorkspaceLibraryOut { machine: LOCAL.to_owned(), mcps, packages, presets })
}

fn write_error(error: ::workspaces::Error) -> RpcError {
    use ::workspaces::Error;
    match error {
        Error::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        Error::NotFound(_) => RpcError::new(ErrorKind::NotFound, error.to_string()),
        other => RpcError::new(ErrorKind::Unavailable, other.to_string()),
    }
}

fn schedule_from(input: &ScheduleIn) -> Schedule {
    Schedule { id: input.id.clone(), name: input.name.clone(), cron: input.cron.clone(), prompt: input.prompt.clone(), disabled: input.disabled, on_missed: if input.on_missed.as_deref() == Some("skip") { OnMissed::Skip } else { OnMissed::Run } }
}

/// The root of this machine's workspaces, when it can take a write.
fn writable_root(inner: &Arc<Inner>) -> Result<PathBuf, RpcError> {
    let root = lock(&inner.workspaces.service).settings.as_ref().map(|s| s.root.clone());
    let root = root.ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "the agent workspaces are not loaded yet"))?;
    // A missing root is an unmounted volume or a wrong path, so a write must not create it from scratch.
    if !root.is_dir() {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("the agent workspace root is not a folder: {}", root.display())).hint("agent_workspaces.root in daemon.json sets it"));
    }
    Ok(root)
}

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine == LOCAL {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a workspace write to its machine"))
}

/// The row of `key` as the list shows it, after a write.
fn row_of(inner: &Arc<Inner>, key: &str) -> Result<WorkspaceRow, RpcError> {
    let chats = chat_counts(&inner.state()).get(key).copied().unwrap_or(0);
    let mut row = lock(&inner.workspaces.service).rows.iter().find(|r| r.key == key).cloned().ok_or_else(|| not_found(&WorkspaceId::new(LOCAL, key)))?;
    row.chats = chats;
    Ok(row)
}

/// Reloads the root so subscribers and the caller's next read see the write, then regenerates the workspace's agent files.
/// A manifest that cannot generate stays a row with a problem: the write itself worked.
fn written(inner: &Arc<Inner>, key: &str) -> Result<WorkspaceRow, RpcError> {
    reload(inner);
    let generated = {
        let service = lock(&inner.workspaces.service);
        service.store.as_ref().map(|store| store.open(key, &inner.workspaces.shipped))
    };
    let mut row = row_of(inner, key)?;
    match generated {
        Some(Ok(outcome)) => row.problems.extend(outcome.problems),
        Some(Err(e)) => row.problems.push(format!("cannot generate the agent files: {e}")),
        None => {}
    }
    Ok(row)
}

fn create(inner: &Arc<Inner>, input: &WorkspaceCreateIn) -> Result<WorkspaceRow, RpcError> {
    this_machine(&input.machine)?;
    let _write = lock(&inner.workspaces.write_guard);
    let (root, key) = match input.plugin.as_deref() {
        Some(plugin) => {
            let target = crate::plugin_move::create_target(inner, plugin)?;
            let (key, dir) = plugin_target(inner, &input.dir, &target.name, &target.folder)?;
            let root = dir.parent().map(Path::to_path_buf).ok_or_else(|| RpcError::new(ErrorKind::Internal, "internal error"))?;
            std::fs::create_dir_all(&root).map_err(|e| nothing_changed(&format!("make {}", root.display()), &e))?;
            (root, key)
        }
        None => (writable_root(inner)?, input.dir.clone()),
    };
    let workspace = Workspace {
        version: WORKSPACE_VERSION,
        name: input.name.clone(),
        command: input.command.clone(),
        mcps: input.mcps.clone(),
        skills: input.skills.clone(),
        context: input.context.clone().unwrap_or_default(),
        schedules: input.schedules.iter().map(schedule_from).collect(),
        ..Workspace::default()
    };
    create_workspace(&root, &input.dir, &workspace).map_err(write_error)?;
    let row = written(inner, &key)?;
    schedules_written(inner, &key, &[], &workspace);
    Ok(row)
}

fn update(inner: &Arc<Inner>, input: &WorkspaceUpdateIn) -> Result<WorkspaceRow, RpcError> {
    let id = canonical(inner, local_id(&input.workspace)?);
    let _write = lock(&inner.workspaces.write_guard);
    let (external, path, current, plugin) = {
        let service = lock(&inner.workspaces.service);
        let status = service.store.as_ref().and_then(|store| store.status(&id.key)).ok_or_else(|| not_found(&id))?;
        refuse_installed(status, &id)?;
        (status.external, status.path.clone(), status.workspace.clone().ok_or_else(|| status.error.clone()), status.plugin.clone())
    };
    if plugin.as_deref() == Some(BUILT_IN_PLUGIN) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is built in: ktrlr writes it again at each start; nothing changed"))
            .hint(format!("copy it into a plugin of yours with ktrl plugin copy workspace {0} --to <plugin>, or set this machine's command in plugins.json at overrides.{0:?}.command", id.key)));
    }
    if external {
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is external, so ktrlr reads it and never writes it")).hint("edit its agent-workspace.yaml in place"));
    }
    let Ok(mut workspace) = current else {
        let why = current.err().flatten().unwrap_or_else(|| "its manifest cannot be read".to_owned());
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} has a broken manifest: {why}")).hint("fix agent-workspace.yaml first"));
    };
    if let Some(name) = &input.name {
        workspace.name.clone_from(name);
    }
    if let Some(command) = &input.command {
        workspace.command.clone_from(command);
    }
    if let Some(mcps) = &input.mcps {
        workspace.mcps.clone_from(mcps);
    }
    if let Some(skills) = &input.skills {
        workspace.skills.clone_from(skills);
    }
    if let Some(context) = &input.context {
        workspace.context.clone_from(context);
    }
    let before: Vec<String> = workspace.schedules.iter().map(|schedule| schedule.id.clone()).collect();
    if let Some(schedules) = &input.schedules {
        workspace.schedules = schedules.iter().map(schedule_from).collect();
    }
    workspace.validate().map_err(write_error)?;
    write_workspace(&path.join(MANIFEST_FILE), &workspace).map_err(write_error)?;
    let row = written(inner, &id.key)?;
    if input.schedules.is_some() {
        schedules_written(inner, &id.key, &before, &workspace);
    }
    Ok(row)
}

/// An op of this machine wrote the workspace's schedules: the ones it added run here, and the switches of the ones it removed go. The
/// ones it kept keep their switches, or their lack of one.
fn schedules_written(inner: &Arc<Inner>, key: &str, before: &[String], workspace: &Workspace) {
    let kept: Vec<String> = workspace.schedules.iter().map(|schedule| Piece::Schedule { workspace: key, id: &schedule.id }.job()).collect();
    let made: Vec<Piece> = workspace.schedules.iter().filter(|schedule| !before.contains(&schedule.id)).map(|schedule| Piece::Schedule { workspace: key, id: &schedule.id }).collect();
    let prefix = format!("schedule:{key}#");
    crate::plugins::forget_jobs(inner, |job| job.starts_with(&prefix) && !kept.iter().any(|k| k == job));
    crate::plugins::made_here(inner, &made);
}

/// An installed plugin's copy stays as it was fetched: its workspaces change with the plugin, through its inputs or an update.
fn refuse_installed(status: &WorkspaceStatus, id: &WorkspaceId) -> Result<(), RpcError> {
    if !status.installed {
        return Ok(());
    }
    let plugin = status.plugin.as_deref().unwrap_or_default();
    Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} belongs to installed plugin {plugin}, which ktrlr does not edit; nothing changed"))
        .hint(format!("copy it into one of your plugins (ktrl plugin copy workspace {} --to <plugin>), change the plugin's inputs, or remove the plugin with ktrl plugin remove {plugin}", id.key)))
}

fn workspace_chats(inner: &Arc<Inner>, key: &str) -> Vec<sessions::Session> {
    let all = inner.state().sessions.list().unwrap_or_default();
    all.into_iter().filter(|s| s.kind == sessions::Kind::Chat && s.workspace.as_deref() == Some(key)).collect()
}

fn delete(inner: &Arc<Inner>, input: &WorkspaceDeleteIn) -> Result<WorkspaceDeleteOut, RpcError> {
    let id = canonical(inner, local_id(&input.workspace)?);
    let _write = lock(&inner.workspaces.write_guard);
    let (external, path, plugin) = {
        let service = lock(&inner.workspaces.service);
        let status = service.store.as_ref().and_then(|store| store.status(&id.key)).ok_or_else(|| not_found(&id))?;
        refuse_installed(status, &id)?;
        (status.external, status.path.clone(), status.plugin.clone())
    };
    let chats = workspace_chats(inner, &id.key);
    let built_in = (plugin.as_deref() == Some(BUILT_IN_PLUGIN)).then(|| id.key.rsplit_once(':').map_or(id.key.as_str(), |(_, name)| name).to_owned());
    if !input.confirmed {
        let folder = match (external, &plugin) {
            _ if built_in.is_some() => "it is built in, so it stops loading on this machine (built_in.removed in plugins.json)".to_owned(),
            (true, Some(plugin)) => format!("its folder stays and its plugin {plugin} is removed from ktrlr-plugins.yaml"),
            _ => "its folder goes to the Trash on the machine that holds it".to_owned(),
        };
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is not deleted yet: {folder}, and {} chat(s) are deleted", chats.len())).hint("repeat the call with confirmed true"));
    }
    for chat in &chats {
        crate::chats::delete(inner, chat)?;
    }
    let trashed = if let Some(name) = &built_in {
        crate::plugins::write_built_in_removed(inner, &crate::built_in::workspace_piece(name), true)?;
        crate::plugins::reload(inner);
        false
    } else if let (true, Some(plugin)) = (external, &plugin) {
        crate::plugin_index::remove_outside(inner, plugin)?;
        false
    } else if path.exists() {
        (inner.options.trash)(&path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot move {} to the Trash: {e}", path.display())).hint("its chats are already deleted"))?;
        true
    } else {
        false
    };
    crate::scheduler::forget_workspace(inner, &id.key);
    let prefix = format!("schedule:{}#", id.key);
    crate::plugins::forget_jobs(inner, |job| job.starts_with(&prefix));
    forget_tags(inner, &id.key)?;
    reload(inner);
    Ok(WorkspaceDeleteOut { id: id.to_string(), machine: LOCAL.to_owned(), chats_deleted: u32::try_from(chats.len()).unwrap_or(u32::MAX), trashed })
}

/// Changes a workspace's key from `from` to `to` (`piece.rename`): renames its folder in the root and its Drive project, and moves its
/// chats, schedule states, tags and memories. Refused for an external workspace, which is keyed by its path, and while any chat of the
/// workspace could be resumed: the agent keeps a chat's conversation by its folder, so a resume after the move would not find it.
///
/// The write guard, the scheduler's turn and the reload guard are held throughout, so no edit, fire or reload sees the folder moved
/// while its rows are not. Each step is undone when a later one fails.
pub(crate) fn rename_key(inner: &Arc<Inner>, from: &str, to: &str) -> Result<(), RpcError> {
    ::workspaces::write::validate_dir_name(to).map_err(write_error)?;
    {
        let _write = lock(&inner.workspaces.write_guard);
        let _turn = crate::scheduler::hold_turn(inner);
        let _no_reload = lock(&inner.workspaces.reload_guard);
        let id = WorkspaceId::new(LOCAL, from);
        let (external, from_dir) = {
            let service = lock(&inner.workspaces.service);
            let status = service.store.as_ref().and_then(|store| store.status(from)).ok_or_else(|| not_found(&id))?;
            (status.external, status.path.clone())
        };
        if external {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is external: it is keyed by its folder's path, which ktrlr does not rename")));
        }
        if let Some(plugin) = plugin_of(inner, from) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is plugin {plugin}'s: rename its folder under workspaces/ in the plugin")));
        }
        let to_dir = writable_root(inner)?.join(to);
        if to_dir.exists() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} already exists", to_dir.display())).hint("pick another name"));
        }
        refuse_resumable(inner, &id, from, "a rename")?;
        move_workspace(inner, (from, &from_dir), (to, &to_dir))?;
    }
    written(inner, to).map(drop)
}

/// Files and folders the generator and the agents write into a workspace: a copy leaves them behind and makes its own.
const GENERATED: [&str; 10] = ["AGENTS.gen.md", "CLAUDE.md", ".mcp.json", ".codex", ".claude", ".agents", ".pi", ".gemini", ".ktrlr-installed", "docs"];

/// Where a workspace goes in `plugin` (`plugin.move`, `plugin.copy`): its key there and its folder. The default plugin's workspaces
/// stay in the root and keep bare keys.
fn plugin_target(inner: &Arc<Inner>, name: &str, plugin: &str, folder: &Path) -> Result<(String, PathBuf), RpcError> {
    ::workspaces::write::validate_dir_name(name).map_err(write_error)?;
    if crate::plugins::default_plugin(inner).as_deref() == Some(plugin) {
        return Ok((name.to_owned(), writable_root(inner)?.join(name)));
    }
    Ok((format!("{plugin}:{name}"), folder.join(PLUGIN_WORKSPACES).join(name)))
}

/// Moves workspace `from` into `plugin`, whose folder is `folder`, or copies it there. Answers its key there. A move keeps its chats'
/// rows, schedule state, memories and Drive project, as `piece.rename` does, and is refused while a chat could be resumed: the agent finds
/// a conversation by its folder, and backs up the databases first. A copy takes the authored files only, and its schedules start off
/// on every machine. Answers the key there and, for a move, the backup folder.
pub(crate) fn move_into_plugin(inner: &Arc<Inner>, from: &str, plugin: &str, folder: &Path, copy: bool) -> Result<(String, Option<PathBuf>), RpcError> {
    let (to, backup) = {
        let _write = lock(&inner.workspaces.write_guard);
        let _turn = crate::scheduler::hold_turn(inner);
        let _no_reload = lock(&inner.workspaces.reload_guard);
        let id = WorkspaceId::new(LOCAL, from);
        let (external, from_dir, owner) = {
            let service = lock(&inner.workspaces.service);
            let status = service.store.as_ref().and_then(|store| store.status(from)).ok_or_else(|| not_found(&id))?;
            (status.external, status.path.clone(), status.plugin.clone())
        };
        let name = from.rsplit_once(':').map_or(from, |(_, name)| name);
        let (to, to_dir) = plugin_target(inner, name, plugin, folder)?;
        if to == from {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is already in plugin {plugin}; nothing changed")));
        }
        if to_dir.exists() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} already exists; nothing changed", to_dir.display())).hint("rename one of them first"));
        }
        if copy {
            copy_authored(&from_dir, &to_dir).map_err(|e| {
                let _ = std::fs::remove_dir_all(&to_dir);
                RpcError::new(ErrorKind::Unavailable, format!("cannot copy {}: {e}", from_dir.display())).hint("nothing changed")
            })?;
            (to, None)
        } else {
            let writable = owner.as_deref().is_none_or(|owner| crate::plugins::workflow_folders(inner).iter().any(|folder| folder.plugin == owner && folder.writable));
            if external || !writable {
                return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is in a folder ktrlr does not move: another collection's or an outside path; nothing changed")).hint("use plugin copy to take a copy of it"));
            }
            refuse_resumable(inner, &id, from, "a move")?;
            let backup = crate::pieces::back_up(inner, ktrlr_ops::agent::pieces::PieceKind::Workspace, from)?;
            if let Some(parent) = to_dir.parent() {
                std::fs::create_dir_all(parent).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot make {}: {e}", parent.display())).hint("nothing changed"))?;
            }
            move_workspace(inner, (from, &from_dir), (&to, &to_dir))?;
            crate::pieces::move_job_switches(inner, ktrlr_ops::agent::pieces::PieceKind::Workspace, from, &to)?;
            (to, Some(backup))
        }
    };
    written(inner, &to)?;
    Ok((to, backup))
}

fn refuse_resumable(inner: &Arc<Inner>, id: &WorkspaceId, key: &str, what: &str) -> Result<(), RpcError> {
    let resumable: Vec<String> = workspace_chats(inner, key)
        .into_iter()
        .filter(|chat| matches!(chat.state, sessions::State::Active | sessions::State::Stopped | sessions::State::Creating))
        .map(|chat| format!("{} ({})", chat.name, chat.id))
        .collect();
    if resumable.is_empty() {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} has chats that could be resumed: {}", resumable.join(", ")))
        .hint(format!("the agent finds a chat's conversation by its folder, so {what} would cut them off: delete them first with ktrl session delete <id>")))
}

/// Copies `from` into a new folder `to`, leaving out what the generator and the agents write there.
fn copy_authored(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if GENERATED.iter().any(|generated| name == *generated) {
            continue;
        }
        copy_tree(&entry.path(), &to.join(&name))?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if kind.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else if kind.is_file() {
        std::fs::copy(from, to).map(drop)
    } else {
        // A link may point outside the workspace, so a copy into a plugin does not follow it.
        Ok(())
    }
}

fn move_workspace(inner: &Arc<Inner>, (from, from_dir): (&str, &Path), (to, to_dir): (&str, &Path)) -> Result<(), RpcError> {
    let mut state = inner.state();
    std::fs::rename(from_dir, to_dir).map_err(|e| nothing_changed(&format!("rename {}", from_dir.display()), &e))?;
    rekey_rows(inner, &mut state, (from, from_dir), (to, to_dir)).map_err(|step| {
        if let Err(e) = std::fs::rename(to_dir, from_dir) {
            tracing::error!(error = %e, from = %to_dir.display(), "cannot move a workspace folder back after its rename failed");
        }
        step.into_error()
    })
}

/// How a rekey of a workspace's records ended when it changed nothing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Rekeyed {
    Done,
    Skipped(String),
}

/// Moves a workspace's session rows, memories and Drive project from key `from` to key `to`, for a workspace whose folder stays
/// where it is. It does what `move_workspace` does except the folder move, and it does not refuse a chat that could resume.
///
/// When `to` already holds session rows or a Drive project, nothing changes and the answer says why: two workspaces' records never
/// merge.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn rekey_workspace(inner: &Arc<Inner>, from: (&str, &Path), to: (&str, &Path)) -> Result<Rekeyed, RpcError> {
    let mut state = inner.state();
    if state.sessions.list().map_err(crate::errors::session_error)?.iter().any(|s| s.workspace.as_deref() == Some(to.0)) {
        return Ok(Rekeyed::Skipped(format!("workspace {:?} already has chats", to.0)));
    }
    let project = drive_project_of(to.0);
    // An empty folder does not count: a reload may have made it for the new key, and `rename_project` replaces it.
    let in_use = match std::fs::read_dir(crate::drive::root_path(inner).join(&project)) {
        Ok(mut entries) => entries.next().is_some(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    };
    if in_use {
        return Ok(Rekeyed::Skipped(format!("the Drive project {project} already exists")));
    }
    match rekey_rows(inner, &mut state, from, to) {
        Ok(()) => Ok(Rekeyed::Done),
        Err(RekeyStop::Held(why)) => Ok(Rekeyed::Skipped(why)),
        Err(step) => Err(step.into_error()),
    }
}

fn drive_project_of(key: &str) -> String {
    ::workspaces::store::drive_project(key).unwrap_or_else(|| format!("workspaces/{key}"))
}

enum RekeyStop {
    /// The new key already holds schedule state or tags: nothing changed.
    Held(String),
    Failed(RpcError),
}

impl RekeyStop {
    fn into_error(self) -> RpcError {
        match self {
            RekeyStop::Held(why) => RpcError::new(ErrorKind::Conflict, why),
            RekeyStop::Failed(e) => e,
        }
    }
}

fn nothing_changed(what: &str, e: &dyn std::fmt::Display) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("cannot {what}: {e}")).hint("nothing changed")
}

/// The Drive, session and memory steps of a workspace key change, each undone when a later one fails. On `Err` the records are as they
/// were; the caller undoes what it did before.
fn rekey_rows(inner: &Arc<Inner>, state: &mut State, (from, from_dir): (&str, &Path), (to, to_dir): (&str, &Path)) -> Result<(), RekeyStop> {
    let drive = crate::drive::root(inner);
    let (from_project, to_project) = (drive_project_of(from), drive_project_of(to));
    let (from_scope, to_scope) = (format!("workspace/{from}"), format!("workspace/{to}"));
    let failed = |what: &str, e: &dyn std::fmt::Display| RekeyStop::Failed(nothing_changed(what, e));
    let moved_project = drive.rename_project(&from_project, &to_project).map_err(|e| failed("rename the Drive project", &e))?;
    let undo_project = || {
        if moved_project && let Err(e) = drive.rename_project(&to_project, &from_project) {
            tracing::error!(error = %e, project = to_project, "cannot move a Drive project back after a workspace rename failed");
        }
    };
    let dirs = (from_dir.to_string_lossy().into_owned(), to_dir.to_string_lossy().into_owned());
    if let Err(e) = state.sessions.rename_workspace(sessions::LOCAL_MACHINE, (from, &dirs.0), (to, &dirs.1)) {
        undo_project();
        return Err(match e {
            sessions::SessionError::Conflict(why) => RekeyStop::Held(why),
            e => RekeyStop::Failed(crate::errors::session_error(e)),
        });
    }
    let changes = match state.memories.rename_scope(&from_scope, &to_scope, "piece.rename") {
        Ok(changes) => changes,
        Err(e) => {
            if let Err(undo) = state.sessions.rename_workspace(sessions::LOCAL_MACHINE, (to, &dirs.1), (from, &dirs.0)) {
                tracing::error!(error = %undo, from = to, to = from, "cannot move a workspace's session rows back after its rename failed");
            }
            undo_project();
            return Err(failed("move the workspace's memories", &e));
        }
    };
    for change in changes {
        crate::memories::publish(&mut state.hub, change);
    }
    Ok(())
}

/// A deleted workspace's tags go with it, and its schedules' too, as an inbox's go with inbox.delete. A folder that someone
/// removes outside the daemon keeps them, so it finds them again when it comes back.
fn forget_tags(inner: &Arc<Inner>, key: &str) -> Result<(), RpcError> {
    let mut state = inner.state();
    let schedules: Vec<String> = tags_of_kind(&state, ItemKind::Schedule).into_keys().filter(|target| target.strip_prefix(key).is_some_and(|rest| rest.starts_with('#'))).collect();
    state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workspace, key), &[]).map_err(crate::errors::session_error)?;
    for target in schedules {
        state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Schedule, &target), &[]).map_err(crate::errors::session_error)?;
    }
    Ok(())
}

pub fn workspace_handlers(router: &mut Router) {
    router.bind_free::<WorkspaceCreate>(|inner, _, input| create(inner, &input));
    router.bind_free::<WorkspaceUpdate>(|inner, _, input| update(inner, &input));
    router.bind_free::<WorkspaceDelete>(|inner, _, input| delete(inner, &input));
    router.bind_free::<WorkspaceList>(|inner, _, _| {
        let mut workspaces = lock(&inner.workspaces.service).rows.clone();
        let state = inner.state();
        let counts = chat_counts(&state);
        workspaces.iter_mut().for_each(|w| w.chats = counts.get(&w.key).copied().unwrap_or(0));
        set_row_tags(&state, &mut workspaces);
        Ok(WorkspaceListOut { workspaces, machines: Vec::new() })
    });
    router.bind_free::<WorkspaceShow>(|inner, _, input| show(inner, &input));
    router.bind_free::<WorkspaceLibrary>(|inner, _, input| library(inner, &input.machine));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_workspace(root: &Path, dir: &str, extra: &str) {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        std::fs::write(root.join(dir).join("agent-workspace.yaml"), format!("version: 6\nname: {dir} name\ncommand: claude {{{{ if .Prompt }}}}-- {{{{ .Prompt | shq }}}}{{{{ end }}}}\n{extra}")).unwrap();
    }

    #[test]
    fn a_row_names_its_machine_and_an_outside_one_takes_this_machines_command() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write_workspace(root.path(), "home", "mcps: [nope]\nschedules:\n  - id: daily\n    cron: \"0 9 * * *\"\n    prompt: hi\n    on_missed: skip\n");
        write_workspace(outside.path(), "gtm", "");
        let plugins = vec![PluginFolder { plugin: "gtm".into(), folder: outside.path().join("gtm"), default: false, outside: true, mcps: None, removed: Vec::new(), run_root: None }];
        let store = Store::load(root.path()).with_plugins(&plugins);
        let config = AgentWorkspacesConfig { root: Some(root.path().to_string_lossy().into_owned()), ..Default::default() };
        let settings = Settings::from_config(&config, Path::new("/unused"), plugins, BTreeMap::from([("gtm:gtm".to_owned(), "codex".to_owned())]));

        let all = rows(&store, &settings, &[]);
        let home = all.iter().find(|r| r.key == "home").unwrap();
        assert!(home.problems.is_empty(), "{:?}", home.problems);
        assert_eq!((home.id.as_str(), home.machine.as_str(), home.name.as_str(), home.external, home.command.starts_with("claude")), ("local/workspace/home", "local", "home name", false, true));
        assert_eq!((home.schedules[0].id.as_str(), home.schedules[0].on_missed.as_str()), ("daily", "skip"));
        let external = all.iter().find(|r| r.external).unwrap();
        assert_eq!((external.id.as_str(), external.command.as_str(), external.plugin.as_deref()), ("local/workspace/gtm:gtm", "codex", Some("gtm")));
        assert_eq!(WorkspaceId::parse(&external.id).unwrap().key, external.key);
    }

    fn seeded_for_rekey(root: &Path) -> crate::Daemon {
        let daemon = crate::Daemon::open_for_test(root);
        let drive = crate::drive::root_path(&daemon.inner);
        std::fs::create_dir_all(drive.join("workspaces/old")).unwrap();
        std::fs::write(drive.join("workspaces/old/note.md"), "hi").unwrap();
        daemon.inner.state().sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workspace, "old"), &["t".to_owned()]).unwrap();
        daemon
    }

    #[test]
    fn rekeying_a_workspace_moves_its_rows_and_drive_project_and_leaves_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let daemon = seeded_for_rekey(root.path());
        let inner = &daemon.inner;
        let (old_dir, new_dir) = (root.path().join("ws/old"), root.path().join("ws/new"));
        std::fs::create_dir_all(&old_dir).unwrap();

        let done = rekey_workspace(inner, ("old", &old_dir), ("new", &new_dir)).unwrap();

        assert_eq!(done, Rekeyed::Done);
        let drive = crate::drive::root_path(inner);
        assert!(drive.join("workspaces/new/note.md").is_file() && !drive.join("workspaces/old").exists());
        assert_eq!(inner.state().sessions.item_tags((LOCAL_MACHINE, ItemKind::Workspace, "new")).unwrap(), ["t"]);
        assert!(old_dir.is_dir() && !new_dir.exists(), "no folder move");
    }

    #[test]
    fn rekeying_onto_a_key_that_holds_records_skips_and_changes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let daemon = seeded_for_rekey(root.path());
        let inner = &daemon.inner;
        let drive = crate::drive::root_path(inner);
        let dir = root.path().join("ws");

        std::fs::create_dir_all(drive.join("workspaces/taken")).unwrap();
        std::fs::write(drive.join("workspaces/taken/doc.md"), "mine").unwrap();
        let by_drive = rekey_workspace(inner, ("old", &dir), ("taken", &dir)).unwrap();
        assert!(matches!(&by_drive, Rekeyed::Skipped(why) if why.contains("workspaces/taken")), "{by_drive:?}");

        inner.state().sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workspace, "tagged"), &["u".to_owned()]).unwrap();
        let by_rows = rekey_workspace(inner, ("old", &dir), ("tagged", &dir)).unwrap();
        assert!(matches!(by_rows, Rekeyed::Skipped(_)), "{by_rows:?}");

        assert!(drive.join("workspaces/old/note.md").is_file() && !drive.join("workspaces/tagged").exists(), "the Drive step is undone");
        assert_eq!(inner.state().sessions.item_tags((LOCAL_MACHINE, ItemKind::Workspace, "old")).unwrap(), ["t"]);
    }

    #[test]
    fn a_broken_manifest_is_a_row_with_its_reason() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("bad")).unwrap();
        std::fs::write(root.path().join("bad/agent-workspace.yaml"), "version: 6\nfoo: bar\n").unwrap();
        let store = Store::load(root.path());
        let settings = Settings::from_config(&AgentWorkspacesConfig::default(), root.path(), Vec::new(), BTreeMap::new());
        let all = rows(&store, &settings, &[]);
        assert_eq!((all[0].name.as_str(), all[0].command.as_str(), all[0].problems.len()), ("bad", "", 1));
    }

    #[test]
    fn changed_ids_lists_new_gone_and_different_rows() {
        let root = tempfile::tempdir().unwrap();
        write_workspace(root.path(), "a", "");
        write_workspace(root.path(), "b", "");
        let settings = Settings::from_config(&AgentWorkspacesConfig::default(), root.path(), Vec::new(), BTreeMap::new());
        let before = rows(&Store::load(root.path()), &settings, &[]);
        std::fs::remove_dir_all(root.path().join("a")).unwrap();
        write_workspace(root.path(), "b", "mcps: [x]\n");
        write_workspace(root.path(), "c", "");
        let after = rows(&Store::load(root.path()), &settings, &[]);
        assert_eq!(changed_ids(&before, &after), ["local/workspace/a", "local/workspace/b", "local/workspace/c"]);
        assert!(changed_ids(&after, &after).is_empty());
    }
}
