//! This machine's agent workspaces: the root folder and the external folders
//! registered in it, read into a snapshot that a watcher keeps current.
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

use ::workspaces::external::{self, EXTERNAL_FILE, External};
use ::workspaces::manifest::{OnMissed, Schedule, WORKSPACE_VERSION, Workspace, load_workspace};
use ::workspaces::seed;
use ::workspaces::skills::{RenderedSkill, SkillPackage};
use ::workspaces::store::{MANIFEST_FILE, PLUGIN_WORKSPACES, PluginFolder, Store, WorkspaceStatus, is_watched_file};
use ::workspaces::template;
use ::workspaces::write::{create_workspace, write_workspace};
use ktrlr_ops::Catalog;
use ktrlr_ops::agent::workspaces::{LibraryMcp, ScheduleIn, WorkspaceAdd, WorkspaceAddIn, WorkspaceCreate, WorkspaceCreateIn, WorkspaceDelete, WorkspaceDeleteIn, WorkspaceDeleteOut, WorkspaceUpdate, WorkspaceUpdateIn, LibraryPackage, LibraryPreset, ScheduleRow, WorkspaceDetail, WorkspaceId, WorkspaceLibrary, WorkspaceLibraryOut, WorkspaceList, WorkspaceListOut, WorkspaceRef, WorkspaceRow, WorkspaceShow};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{Value, json};
use sessions::{ItemKind, LOCAL_MACHINE};

use crate::config::{AgentWorkspacesConfig, ExternalOverride};
use crate::paths::expand_home;
use crate::{Inner, Router, State, lock};

/// A save is several writes; one reload after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(200);

/// The folder that holds the agent workspaces: `agent_workspaces.root`, else `workspaces` in the config home.
pub(crate) fn workspaces_root(config: &AgentWorkspacesConfig, config_home: &Path) -> PathBuf {
    config.root.as_deref().map_or_else(|| config_home.join("workspaces"), expand_home)
}

/// `agent_workspaces` of daemon.json with the root and the override keys expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Settings {
    root: PathBuf,
    /// Keyed by an absolute folder path or a folder name.
    external: BTreeMap<String, ExternalOverride>,
    /// The enabled plugins, whose workspaces load with the root's.
    plugins: Vec<PluginFolder>,
}

impl Settings {
    fn from_config(config: &AgentWorkspacesConfig, config_home: &Path, plugins: Vec<PluginFolder>) -> Settings {
        Settings {
            root: workspaces_root(config, config_home),
            external: config.external.iter().map(|(key, entry)| (expand_home(key).to_string_lossy().into_owned(), entry.clone())).collect(),
            plugins,
        }
    }

    fn override_for(&self, status: &WorkspaceStatus) -> Option<&ExternalOverride> {
        if !status.external {
            return None;
        }
        let name = status.path.file_name().and_then(|n| n.to_str());
        let path = status.path.to_string_lossy();
        self.external.get(&status.dir).or_else(|| self.external.get(path.as_ref())).or_else(|| name.and_then(|n| self.external.get(n)))
    }
}

struct Service {
    settings: Option<Settings>,
    store: Option<Store>,
    /// The last `external-workspaces.yml` that read, with its root: kept while an edit of it does not read.
    registered: Option<(PathBuf, External)>,
    /// Why the newest read of `external-workspaces.yml` failed.
    registered_error: Option<String>,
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
    /// Set at start (a new daemon is often a new version) and when the Ktrlr workspace was just seeded: the next read
    /// regenerates every workspace that enables a shipped package, so their installed skills match this build.
    refresh_shipped: AtomicBool,
}

/// The built-in config workspace's folder name. See `seed_builtins` for when it is created.
const KTRLR_WORKSPACE: &str = "ktrlr";
const KTRLR_AGENTS_MD: &str = include_str!("ktrlr_workspace.md");

/// The skill packages ktrlr seeds into `skills.yml`: every `ktrlr-*` skill, and the MCP skill alone.
fn shipped_packages() -> Vec<(&'static str, SkillPackage)> {
    let package = |title: &str, description: &str, include: &str| SkillPackage { title: title.into(), description: description.into(), include: vec![include.into()], exclude: Vec::new() };
    vec![
        ("ktrlr", package("Ktrlr", "Configure ktrlr itself: settings, layouts, keys, themes, mods, machines, the daemon and its MCP server.", "ktrlr-*")),
        ("ktrlr-mcp-only", package("Ktrlr MCP", "Drive ktrlr through its ktrl MCP server, without the config skills.", "ktrlr-mcp")),
    ]
}

fn ktrlr_workspace() -> Workspace {
    let ask = template::presets().iter().find(|p| p.id == "claude-ask").expect("the claude-ask preset ships");
    Workspace { version: WORKSPACE_VERSION, name: "Ktrlr".into(), command: ask.command.into(), mcps: vec!["ktrl".into()], skills: vec!["ktrlr".into()], ..Workspace::default() }
}

/// Seeds the Ktrlr workspace and the shipped packages into `root`, each once per root (`.ktrlr-seeded` records it), so a
/// person who deletes or renames one keeps that choice. Reports whether the workspace folder was created.
fn seed_builtins(root: &Path) -> bool {
    if let Err(e) = seed::seed_skill_packages(root, &shipped_packages()) {
        tracing::warn!(root = %root.display(), error = %e, "cannot seed the ktrlr skill packages");
    }
    seed::seed_workspace_once(root, KTRLR_WORKSPACE, &ktrlr_workspace(), KTRLR_AGENTS_MD).unwrap_or_else(|e| {
        tracing::warn!(root = %root.display(), error = %e, "cannot seed the Ktrlr workspace");
        false
    })
}

impl Workspaces {
    pub(crate) fn new(config_home: &Path) -> Workspaces {
        Workspaces {
            write_guard: Mutex::new(()),
            reload_guard: Mutex::new(()),
            watch_guard: Mutex::new(()),
            service: Mutex::new(Service { settings: None, store: None, registered: None, registered_error: None, rows: Vec::new(), watched: Vec::new(), watched_root: None, watcher: None }),
            shipped: crate::skills::shipped_skills(&Catalog::all(), config_home),
            ktrl: std::env::current_exe().ok(),
            refresh_shipped: AtomicBool::new(true),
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

/// The registered external folders, and why `external-workspaces.yml` did not read when it did not: then the folders are the last good list.
struct Registered {
    external: External,
    error: Option<String>,
}

fn row(status: &WorkspaceStatus, store: &Store, settings: &Settings, registered_error: Option<&str>) -> WorkspaceRow {
    let id = WorkspaceId::new(LOCAL, &status.dir).to_string();
    let mut row = WorkspaceRow { id, machine: LOCAL.to_owned(), key: status.dir.clone(), name: status.dir.clone(), external: status.external, plugin: status.plugin.clone(), path: status.path.to_string_lossy().into_owned(), command: String::new(), mcps: Vec::new(), skills: Vec::new(), schedules: Vec::new(), problems: Vec::new(), chats: 0, tags: Vec::new() };
    row.problems.extend(status.error.clone());
    let list_error = match (&status.plugin, status.external) {
        (Some(_), _) => None,
        (None, true) => registered_error.map(|e| format!("{e}; this is the last good list")),
        (None, false) => store.root_error().map(|e| format!("{e}; this is the last copy read")),
    };
    row.problems.extend(list_error);
    row.problems.extend(store.hidden(&status.dir).iter().cloned());
    if let Some(workspace) = &status.workspace {
        if !workspace.name.is_empty() {
            row.name.clone_from(&workspace.name);
        }
        row.command = settings.override_for(status).and_then(|o| o.command.clone()).unwrap_or_else(|| workspace.command.clone());
        row.mcps.clone_from(&workspace.mcps);
        row.skills.clone_from(&workspace.skills);
        row.schedules = schedule_rows(workspace);
        if !workspace.mcps.is_empty() {
            row.problems.extend(store.library_error().map(str::to_owned));
        }
        if !workspace.skills.is_empty() {
            row.problems.extend(store.skills_error().map(str::to_owned));
        }
    }
    row
}

fn rows(store: &Store, settings: &Settings, registered_error: Option<&str>) -> Vec<WorkspaceRow> {
    store.statuses().map(|status| row(status, store, settings, registered_error)).collect()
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

/// The registered external folders. A root whose parent is missing (an unmounted volume) is reported and read as empty, never replaced.
/// A registry file that does not read keeps the last good list, so one bad edit does not drop every external workspace.
fn prepare_root(inner: &Inner, settings: &Settings) -> Registered {
    match seed::ensure_root(&settings.root) {
        Ok(_) if !inner.options.seed_builtins => {}
        Ok(_) => {
            if seed_builtins(&settings.root) {
                inner.workspaces.refresh_shipped.store(true, Ordering::SeqCst);
            }
        }
        Err(e) => tracing::warn!(root = %settings.root.display(), error = %e, "agent workspace root is not usable"),
    }
    match external::load_external(&settings.root) {
        Ok(external) => {
            lock(&inner.workspaces.service).registered = Some((settings.root.clone(), external.clone()));
            Registered { external, error: None }
        }
        Err(e) => {
            tracing::warn!(error = %e, "cannot read {EXTERNAL_FILE}; keeping the last good list");
            let last_good = lock(&inner.workspaces.service).registered.clone().filter(|(root, _)| *root == settings.root).map(|(_, external)| external);
            Registered { external: last_good.unwrap_or_default(), error: Some(e.to_string()) }
        }
    }
}

/// FSEvents watches a tree natively, but notify rebuilds the whole stream on every `watch` call (seconds under load). One recursive
/// watch on the root replaces a call per workspace folder, so a new folder needs no new watch.
const WATCH_ROOT_RECURSIVELY: bool = cfg!(target_os = "macos");

/// The root, every folder in it (a folder with no manifest yet becomes a workspace when one is written there), each external folder,
/// and of each plugin its folder, its `workspaces/` and every folder in that.
fn watch_set(settings: &Settings, external: &[PathBuf], plugins: &[PluginFolder]) -> Vec<PathBuf> {
    let subfolders = |dir: &Path| -> Vec<PathBuf> {
        let children = std::fs::read_dir(dir).into_iter().flatten().flatten();
        children.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).collect()
    };
    let mut paths = vec![settings.root.clone()];
    if !WATCH_ROOT_RECURSIVELY {
        paths.extend(subfolders(&settings.root));
    }
    paths.extend(external.iter().cloned());
    for plugin in plugins {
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
    let (settings, registered, wanted) = wanted_watch(inner);
    let current = watch_is_current(inner, &settings.root, &wanted);
    read_root(inner, &settings, &registered, publish);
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

fn wanted_watch(inner: &Arc<Inner>) -> (Settings, Registered, Vec<PathBuf>) {
    let plugins = crate::plugins::workspace_folders(inner);
    let settings = Settings::from_config(&lock(&inner.config).agent_workspaces, &inner.options.paths.config_home, plugins);
    let registered = prepare_root(inner, &settings);
    let wanted = watch_set(&settings, &registered.external.paths, &settings.plugins);
    (settings, registered, wanted)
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
        let (settings, _, wanted) = wanted_watch(inner);
        if watch_is_current(inner, &settings.root, &wanted) {
            // Only the read takes `reload_guard`: it must not wait behind a slow watch, or `workspace.add` and the like would.
            let _serial = lock(&inner.workspaces.reload_guard);
            let (settings, registered, _) = wanted_watch(inner);
            read_root(inner, &settings, &registered, true);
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

fn read_root(inner: &Arc<Inner>, settings: &Settings, registered: &Registered, publish: bool) {
    let ws = &inner.workspaces;
    let (all, changed) = {
        let mut service = lock(&ws.service);
        let mut store = Store::load(&settings.root, &registered.external).with_plugins(&settings.plugins).with_ktrl(ws.ktrl.clone());
        if let Some(error) = store.root_error() {
            tracing::warn!(root = %settings.root.display(), %error, "cannot read the agent workspace root; keeping the last good copy");
            // `keep_root_entries` takes only a copy of the same root.
            if let Some(previous) = &service.store {
                store.keep_root_entries(previous);
            }
        }
        service.store = Some(store);
        service.registered_error.clone_from(&registered.error);
        if let Some(store) = &service.store
            && ws.refresh_shipped.swap(false, Ordering::SeqCst)
        {
            refresh_shipped(store, &ws.shipped);
        }
        let all = service.store.as_ref().map(|store| rows(store, settings, registered.error.as_deref())).unwrap_or_default();
        let changed = changed_ids(&service.rows, &all);
        service.settings = Some(settings.clone());
        service.rows.clone_from(&all);
        (all, changed)
    };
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

/// Regenerates each workspace that enables a shipped package, so its installed `ktrlr-*` skills are this build's.
/// Generation rewrites only what changed and only what it installed (`.claude/skills/.ktrlr-installed`).
fn refresh_shipped(store: &Store, shipped: &[RenderedSkill]) {
    let packages: Vec<&str> = shipped_packages().iter().map(|(name, _)| *name).collect();
    let keys: Vec<String> = store.statuses().filter(|s| s.workspace.as_ref().is_some_and(|w| w.skills.iter().any(|p| packages.contains(&p.as_str())))).map(|s| s.dir.clone()).collect();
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
    let command = settings.override_for(status).and_then(|o| o.command.clone()).unwrap_or_else(|| workspace.command.clone());
    let dir = status.path.clone();
    if !dir.is_dir() {
        return Err(RpcError::new(ErrorKind::NotFound, format!("the folder of workspace {id} is gone: {}", dir.display())));
    }
    if generate {
        let outcome = store.open(key, &inner.workspaces.shipped).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("workspace {id} cannot be opened: {e}")))?;
        for problem in &outcome.problems {
            tracing::warn!(workspace = %id, %problem, "workspace opened with a problem");
        }
    }
    Ok(ChatWorkspace { dir, command })
}

/// A workspace the scheduler reads: its schedules and whether this machine fires them.
pub(crate) struct ScheduleSource {
    pub key: String,
    /// The workspace's display name, for the prompt that frames a scheduled chat.
    pub name: String,
    pub path: PathBuf,
    pub schedules: Vec<Schedule>,
    /// `agent_workspaces.schedules`, or the external workspace's own override of it.
    pub enabled: bool,
}

/// Every workspace with a readable manifest, with its schedules. A workspace with a broken manifest is left out: the scheduler cannot tell which schedules it has.
pub(crate) fn schedule_sources(inner: &Arc<Inner>) -> Vec<ScheduleSource> {
    let machine_switch = lock(&inner.config).agent_workspaces.schedules;
    let service = lock(&inner.workspaces.service);
    let (Some(store), Some(settings)) = (&service.store, &service.settings) else { return Vec::new() };
    store
        .statuses()
        .filter_map(|status| {
            let workspace = status.workspace.as_ref()?;
            let enabled = settings.override_for(status).and_then(|o| o.schedules).unwrap_or(machine_switch);
            let name = if workspace.name.is_empty() { status.dir.clone() } else { workspace.name.clone() };
            Some(ScheduleSource { key: status.dir.clone(), name, path: status.path.clone(), schedules: workspace.schedules.clone(), enabled })
        })
        .collect()
}

fn relevant(roots: &[PathBuf], event: &notify::Event) -> bool {
    let structural = matches!(event.kind, EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_)));
    event.paths.iter().any(|path| {
        let name = path.file_name().and_then(|n| n.to_str());
        // A plugin's `workspaces/` folder, or a folder made in it. Other entries of a plugin folder, which can be a whole repository, do not matter.
        let in_plugin = name == Some(PLUGIN_WORKSPACES) || path.parent().and_then(Path::file_name).is_some_and(|parent| parent == PLUGIN_WORKSPACES);
        is_watched_file(path) || name == Some(EXTERNAL_FILE) || (structural && (in_plugin || path.parent().is_some_and(|dir| roots.iter().any(|root| root == dir))))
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

pub(crate) fn canonical_key(inner: &Inner, key: &str) -> String {
    let bare = crate::plugins::default_plugin(inner).and_then(|default| key.strip_prefix(&format!("{default}:")).map(str::to_owned));
    bare.unwrap_or_else(|| key.to_owned())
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
    let missing = if status.workspace.is_some() { store.missing(&id.key).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))? } else { Default::default() };
    let mut row = row(status, store, settings, service.registered_error.as_deref());
    row.chats = chats;
    let context = status.workspace.as_ref().map(|w| w.context.clone()).unwrap_or_default();
    drop(service);
    set_row_tags(&inner.state(), std::slice::from_mut(&mut row));
    Ok(WorkspaceDetail { row, context, missing_mcps: missing.mcps, missing_packages: missing.packages })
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
    let root = writable_root(inner)?;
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
    let path = create_workspace(&root, &input.dir, &workspace).map_err(write_error)?;
    crate::scheduler::own_written(inner, &path, &schedule_ids(&workspace));
    written(inner, &input.dir)
}

fn update(inner: &Arc<Inner>, input: &WorkspaceUpdateIn) -> Result<WorkspaceRow, RpcError> {
    let id = canonical(inner, local_id(&input.workspace)?);
    let _write = lock(&inner.workspaces.write_guard);
    let (external, path, current) = {
        let service = lock(&inner.workspaces.service);
        let status = service.store.as_ref().and_then(|store| store.status(&id.key)).ok_or_else(|| not_found(&id))?;
        (status.external, status.path.clone(), status.workspace.clone().ok_or_else(|| status.error.clone()))
    };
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
    if let Some(schedules) = &input.schedules {
        workspace.schedules = schedules.iter().map(schedule_from).collect();
    }
    workspace.validate().map_err(write_error)?;
    write_workspace(&path.join(MANIFEST_FILE), &workspace).map_err(write_error)?;
    if input.schedules.is_some() {
        crate::scheduler::own_written(inner, &path, &schedule_ids(&workspace));
    }
    written(inner, &id.key)
}

fn schedule_ids(workspace: &Workspace) -> Vec<String> {
    workspace.schedules.iter().map(|s| s.id.clone()).collect()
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
        (status.external, status.path.clone(), status.plugin.clone())
    };
    if let (true, Some(plugin)) = (external, &plugin) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is plugin {plugin}'s outside path: ktrlr does not delete that folder")).hint(format!("remove the entry {plugin} from ktrlr-plugins.yaml, or switch the plugin off: ktrl plugin disable {plugin}")));
    }
    let root = writable_root(inner)?;
    let chats = workspace_chats(inner, &id.key);
    if !input.confirmed {
        let folder = if external { "its folder stays and it is removed from external-workspaces.yml" } else { "its folder goes to the Trash on the machine that holds it" };
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is not deleted yet: {folder}, and {} chat(s) are deleted", chats.len())).hint("repeat the call with confirmed true"));
    }
    for chat in &chats {
        crate::chats::delete(inner, chat)?;
    }
    let trashed = if external {
        external::remove_external(&root, Path::new(&id.key)).map_err(write_error)?;
        false
    } else if path.exists() {
        (inner.options.trash)(&path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot move {} to the Trash: {e}", path.display())).hint("its chats are already deleted"))?;
        true
    } else {
        false
    };
    crate::scheduler::forget_workspace(inner, &id.key);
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
        let resumable: Vec<String> = workspace_chats(inner, from)
            .into_iter()
            .filter(|chat| matches!(chat.state, sessions::State::Active | sessions::State::Stopped | sessions::State::Creating))
            .map(|chat| format!("{} ({})", chat.name, chat.id))
            .collect();
        if !resumable.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} has chats that could be resumed: {}", resumable.join(", ")))
                .hint("the agent finds a chat's conversation by its folder, so a rename would cut them off: delete them first with ktrl session delete <id>"));
        }
        move_workspace(inner, (from, &from_dir), (to, &to_dir))?;
    }
    written(inner, to).map(drop)
}

fn move_workspace(inner: &Arc<Inner>, (from, from_dir): (&str, &Path), (to, to_dir): (&str, &Path)) -> Result<(), RpcError> {
    let drive = crate::drive::root(inner);
    let project = |key: &str| ::workspaces::store::drive_project(key).unwrap_or_else(|| format!("workspaces/{key}"));
    let (from_project, to_project) = (project(from), project(to));
    let (from_scope, to_scope) = (format!("workspace/{from}"), format!("workspace/{to}"));
    let unavailable = |what: &str, e: &dyn std::fmt::Display| RpcError::new(ErrorKind::Unavailable, format!("cannot {what}: {e}")).hint("nothing changed");
    let mut state = inner.state();
    std::fs::rename(from_dir, to_dir).map_err(|e| unavailable(&format!("rename {}", from_dir.display()), &e))?;
    let undo_folder = || {
        if let Err(e) = std::fs::rename(to_dir, from_dir) {
            tracing::error!(error = %e, from = %to_dir.display(), "cannot move a workspace folder back after its rename failed");
        }
    };
    let moved_project = match drive.rename_project(&from_project, &to_project) {
        Ok(moved) => moved,
        Err(e) => {
            undo_folder();
            return Err(unavailable("rename the Drive project", &e));
        }
    };
    let undo_project = || {
        if moved_project && let Err(e) = drive.rename_project(&to_project, &from_project) {
            tracing::error!(error = %e, project = to_project, "cannot move a Drive project back after a workspace rename failed");
        }
    };
    let dirs = (from_dir.to_string_lossy().into_owned(), to_dir.to_string_lossy().into_owned());
    if let Err(e) = state.sessions.rename_workspace(sessions::LOCAL_MACHINE, (from, &dirs.0), (to, &dirs.1)) {
        undo_project();
        undo_folder();
        return Err(crate::errors::session_error(e));
    }
    let changes = match state.memories.rename_scope(&from_scope, &to_scope, "piece.rename") {
        Ok(changes) => changes,
        Err(e) => {
            if let Err(undo) = state.sessions.rename_workspace(sessions::LOCAL_MACHINE, (to, &dirs.1), (from, &dirs.0)) {
                tracing::error!(error = %undo, from = to, to = from, "cannot move a workspace's session rows back after its rename failed");
            }
            undo_project();
            undo_folder();
            return Err(unavailable("move the workspace's memories", &e));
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

fn add(inner: &Arc<Inner>, input: &WorkspaceAddIn) -> Result<WorkspaceRow, RpcError> {
    this_machine(&input.machine)?;
    let _write = lock(&inner.workspaces.write_guard);
    let root = writable_root(inner)?;
    let path = expand_home(input.path.trim());
    if !path.is_absolute() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not an absolute path", path.display())));
    }
    if !path.is_dir() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not a folder on this machine", path.display())));
    }
    // A broken manifest would list as a broken workspace nobody can fix from here, so it is refused up front.
    if path.join(MANIFEST_FILE).is_file() {
        load_workspace(&path.join(MANIFEST_FILE)).map_err(write_error)?;
    }
    let stored = external::add_external(&root, &path).map_err(write_error)?;
    // An external folder is read-only to ktrlr: it is listed here, and its agent files are written when a chat opens it.
    reload(inner);
    row_of(inner, &stored.to_string_lossy())
}

pub fn workspace_handlers(router: &mut Router) {
    router.bind_free::<WorkspaceCreate>(|inner, _, input| create(inner, &input));
    router.bind_free::<WorkspaceUpdate>(|inner, _, input| update(inner, &input));
    router.bind_free::<WorkspaceDelete>(|inner, _, input| delete(inner, &input));
    router.bind_free::<WorkspaceAdd>(|inner, _, input| add(inner, &input));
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
    fn a_row_names_its_machine_and_an_external_one_takes_this_machines_command() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write_workspace(root.path(), "home", "mcps: [nope]\nschedules:\n  - id: daily\n    cron: \"0 9 * * *\"\n    prompt: hi\n    on_missed: skip\n");
        write_workspace(outside.path(), "gtm", "");
        let gtm = outside.path().join("gtm");
        let store = Store::load(root.path(), &External { paths: vec![gtm.clone()], rejected: Vec::new() });
        let config = AgentWorkspacesConfig { external: BTreeMap::from([("gtm".to_owned(), ExternalOverride { command: Some("codex".into()), schedules: None })]), ..Default::default() };
        let settings = Settings::from_config(&AgentWorkspacesConfig { root: Some(root.path().to_string_lossy().into_owned()), ..config }, Path::new("/unused"), Vec::new());

        let all = rows(&store, &settings, None);
        let home = all.iter().find(|r| r.key == "home").unwrap();
        assert!(home.problems.is_empty(), "{:?}", home.problems);
        assert_eq!((home.id.as_str(), home.machine.as_str(), home.name.as_str(), home.external, home.command.starts_with("claude")), ("local/workspace/home", "local", "home name", false, true));
        assert_eq!((home.schedules[0].id.as_str(), home.schedules[0].on_missed.as_str()), ("daily", "skip"));
        let external = all.iter().find(|r| r.external).unwrap();
        assert_eq!((external.id.clone(), external.command.as_str()), (format!("local/workspace/{}", gtm.display()), "codex"));
        assert_eq!(WorkspaceId::parse(&external.id).unwrap().key, external.key);
    }

    #[test]
    fn a_broken_manifest_is_a_row_with_its_reason() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("bad")).unwrap();
        std::fs::write(root.path().join("bad/agent-workspace.yaml"), "version: 6\nfoo: bar\n").unwrap();
        let store = Store::load(root.path(), &External::default());
        let settings = Settings::from_config(&AgentWorkspacesConfig::default(), root.path(), Vec::new());
        let all = rows(&store, &settings, None);
        assert_eq!((all[0].name.as_str(), all[0].command.as_str(), all[0].problems.len()), ("bad", "", 1));
    }

    #[test]
    fn changed_ids_lists_new_gone_and_different_rows() {
        let root = tempfile::tempdir().unwrap();
        write_workspace(root.path(), "a", "");
        write_workspace(root.path(), "b", "");
        let settings = Settings::from_config(&AgentWorkspacesConfig::default(), root.path(), Vec::new());
        let before = rows(&Store::load(root.path(), &External::default()), &settings, None);
        std::fs::remove_dir_all(root.path().join("a")).unwrap();
        write_workspace(root.path(), "b", "mcps: [x]\n");
        write_workspace(root.path(), "c", "");
        let after = rows(&Store::load(root.path(), &External::default()), &settings, None);
        assert_eq!(changed_ids(&before, &after), ["local/workspace/a", "local/workspace/b", "local/workspace/c"]);
        assert!(changed_ids(&after, &after).is_empty());
    }
}
