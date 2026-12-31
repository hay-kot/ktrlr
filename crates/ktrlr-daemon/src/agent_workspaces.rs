//! This machine's agent workspaces: the workspaces of the enabled plugins, read
//! into a snapshot that a watcher keeps current.
//!
//! The service has its own lock, taken for the length of a read and never while
//! the state lock is held; a reload takes the state lock only after it let go of
//! the service, to publish. `reload_guard` makes two reloads (the folder watcher
//! and the config watcher) run one after the other, so the last one to finish is
//! also the newest.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use ::workspaces::manifest::{AgentExtras, AgentRules, OnMissed, Sandbox, Schedule, WORKSPACE_VERSION, Workspace};
use ::workspaces::skills::RenderedSkill;
use ::workspaces::store::{BUILT_IN_PLUGIN, MANIFEST_FILE, PLUGIN_WORKSPACES, PluginFolder, Store, WorkspaceStatus, is_watched_file};
use ::workspaces::template;
use ::workspaces::write::{create_workspace, write_workspace};
use ktrlr_ops::Catalog;
use ktrlr_ops::agent::workspaces::{
    LibraryMcp, LibraryPackage, ScheduleIn, ScheduleRow, WorkspaceAgent, WorkspaceCreate, WorkspaceCreateIn, WorkspaceDelete, WorkspaceDeleteIn, WorkspaceDeleteOut, WorkspaceDetail, WorkspaceId,
    WorkspaceLibrary, WorkspaceLibraryOut, WorkspaceList, WorkspaceListOut, WorkspaceRef, WorkspaceRow, WorkspaceShow, WorkspaceUpdate, WorkspaceUpdateIn,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::EventKind;
use serde_json::{Value, json};
use sessions::{ItemKind, LOCAL_MACHINE};

use crate::paths::expand_home;
use crate::plugins::Piece;
use crate::watch_roots::Roots;
use crate::{Inner, Router, State, lock};

/// A save is several writes; one reload after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(200);

/// What the loader reads: the enabled plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Settings {
    /// The enabled plugins, whose workspaces load.
    plugins: Vec<PluginFolder>,
}

struct Service {
    settings: Option<Settings>,
    store: Option<Store>,
    rows: Vec<WorkspaceRow>,
    /// The folders the watch was last pointed at; None before the first.
    watched: Option<Vec<PathBuf>>,
}

pub(crate) struct Workspaces {
    /// Makes a write (read the manifest, change it, write it back) run alone, so two edits never lose each other's change. Taken before `reload_guard`.
    write_guard: Mutex<()>,
    reload_guard: Mutex<()>,
    /// The folder watch. Its lock makes watch setups run one after the other; taken before `reload_guard`, and never held by a reload.
    /// Shared, so a setup thread reaches it without holding the daemon (`settle_watch`).
    roots: Arc<Mutex<Option<Roots>>>,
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
            roots: Arc::default(),
            service: Mutex::new(Service { settings: None, store: None, rows: Vec::new(), watched: None }),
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
        .map(|s| ScheduleRow {
            id: s.id.clone(),
            name: s.display_name().to_owned(),
            cron: s.cron.clone(),
            prompt: s.prompt.clone(),
            disabled: s.disabled,
            on_missed: (if s.on_missed == OnMissed::Skip { "skip" } else { "run" }).to_owned(),
            tags: Vec::new(),
            on: None,
            new: false,
            stopped: None,
        })
        .collect()
}

/// The job state of each schedule, read when a row is sent, as the Schedules list reads it. The rows are cached, and a
/// `plugin_job.set` does not re-read them, so a cached switch would stay stale.
fn set_job_state(inner: &Inner, rows: &mut [WorkspaceRow]) {
    for row in rows {
        for schedule in &mut row.schedules {
            let job = crate::plugins::job_state(inner, Piece::Schedule { workspace: &row.key, id: &schedule.id });
            schedule.on = Some(job.on);
            schedule.new = job.new;
            schedule.stopped = job.stopped();
        }
    }
}

fn row(status: &WorkspaceStatus, store: &Store, shipped: &[RenderedSkill]) -> WorkspaceRow {
    let id = WorkspaceId::new(LOCAL, &status.dir).to_string();
    let mut row = WorkspaceRow {
        id,
        machine: LOCAL.to_owned(),
        key: status.dir.clone(),
        name: status.dir.clone(),
        external: status.external,
        plugin: status.plugin.clone(),
        path: status.path.to_string_lossy().into_owned(),
        run_path: status.installed.then(|| status.run_path.to_string_lossy().into_owned()),
        permission: None,
        agent: WorkspaceAgent::default(),
        mcps: Vec::new(),
        skills: Vec::new(),
        schedules: Vec::new(),
        problems: Vec::new(),
        chats: 0,
        tags: Vec::new(),
    };
    row.problems.extend(status.error.clone());
    row.problems.extend(store.hidden(&status.dir).iter().cloned());
    if let Some(workspace) = &status.workspace {
        if !workspace.name.is_empty() {
            row.name.clone_from(&workspace.name);
        }
        row.permission = (!workspace.permission.is_empty()).then(|| workspace.permission.clone());
        row.agent = agent_row(&workspace.agent);
        row.mcps.clone_from(&workspace.mcps);
        row.skills.clone_from(&workspace.skills);
        row.schedules = schedule_rows(workspace);
        row.problems.extend(store.mcp_problems(&status.dir));
        row.problems.extend(store.skill_problems(&status.dir, shipped));
    }
    row
}

fn rows(store: &Store, shipped: &[RenderedSkill]) -> Vec<WorkspaceRow> {
    store.statuses().map(|status| row(status, store, shipped)).collect()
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

/// Of each plugin its folder, its `workspaces/` and every folder in that (a folder with no manifest yet becomes a workspace when one
/// is written there).
fn watch_set(settings: &Settings) -> Vec<PathBuf> {
    let subfolders = |dir: &Path| -> Vec<PathBuf> {
        let children = std::fs::read_dir(dir).into_iter().flatten().flatten();
        children.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).collect()
    };
    let mut paths = Vec::new();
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

/// Loads the workspaces again. With `publish`, a change goes out as `workspace.changed`.
///
/// Changing a watch is slow: on macOS each `watch` call starts a new FSEvents stream and waits for fseventsd (seconds under
/// load). So the read never waits for it: a changed watch is set up on its own thread (`settle_watch`), which reads again once
/// the watch is live, so a file written in between is not lost. Holding the service lock or blocking `Daemon::open` on the
/// watch made the daemon miss its callers' deadlines.
fn reload_with(inner: &Arc<Inner>, publish: bool) {
    let _serial = lock(&inner.workspaces.reload_guard);
    let (settings, wanted) = wanted_watch(inner);
    let current = watch_is_current(inner, &wanted);
    read_workspaces(inner, &settings, publish);
    if !current {
        let (reach, roots) = (Arc::downgrade(inner), Arc::clone(&inner.workspaces.roots));
        let spawned = std::thread::Builder::new().name("workspaces-watch-setup".into()).spawn(move || settle_watch(&reach, &roots));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "cannot start the agent workspace watcher");
        }
    }
}

fn wanted_watch(inner: &Arc<Inner>) -> (Settings, Vec<PathBuf>) {
    let mut settings = Settings { plugins: crate::plugins::workspace_folders(inner) };
    if inner.options.built_in_plugin {
        settings.plugins.extend(crate::built_in::folder(inner));
    }
    let wanted = watch_set(&settings);
    (settings, wanted)
}

fn watch_is_current(inner: &Arc<Inner>, wanted: &[PathBuf]) -> bool {
    let service = lock(&inner.workspaces.service);
    service.watched.as_deref() == Some(wanted)
}

/// Points the watcher at what the plugins want, then reads the workspaces again. The plugins are read again after each watch change:
/// they can change while a slow watch starts, and a read with the old list would overwrite the newer one.
///
/// It holds the daemon only between the slow steps, never while it waits for its turn or for a watch: a stopped daemon would stay
/// open, with every database file it has, until fseventsd answered (t-1rxif1kc).
fn settle_watch(reach: &Weak<Inner>, roots: &Mutex<Option<Roots>>) {
    let mut roots = lock(roots);
    loop {
        let (wanted, file_events) = {
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            let (_, wanted) = wanted_watch(&inner);
            if watch_is_current(&inner, &wanted) {
                // Only the read takes `reload_guard`: it must not wait behind a slow watch, or `workspace.add` and the like would.
                let _serial = lock(&inner.workspaces.reload_guard);
                let (settings, _) = wanted_watch(&inner);
                read_workspaces(&inner, &settings, true);
                return;
            }
            (wanted, inner.options.file_events)
        };
        // The folders that stay keep their watch (`watch_roots`).
        roots.get_or_insert_with(|| folder_watch(reach.clone(), file_events)).set(&wanted.iter().cloned().collect(), &|| crate::is_running(reach));
        let Some(inner) = reach.upgrade() else { return };
        lock(&inner.workspaces.service).watched = Some(wanted);
    }
}

fn read_workspaces(inner: &Arc<Inner>, settings: &Settings, publish: bool) {
    let ws = &inner.workspaces;
    let store = Store::new().with_plugins(&settings.plugins).with_ktrl(ws.ktrl.clone());
    let (all, changed, server_problems, skill_problems) = {
        let mut service = lock(&ws.service);
        service.store = Some(store);
        if let Some(store) = &service.store
            && ws.refresh_shipped.swap(false, Ordering::SeqCst)
        {
            refresh_shipped(store, &ws.shipped);
        }
        let all = service.store.as_ref().map(|store| rows(store, &ws.shipped)).unwrap_or_default();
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
            let with_chats = snapshot(inner, &state);
            state.hub.publish(Topic::Workspaces, "workspace.changed", json!({ "machine": LOCAL, "ids": changed, "workspaces": with_chats }));
        }
    }
    if !changed.is_empty() {
        crate::drive::ensure_projects_soon(inner);
    }
    // A schedule edit, a plugin change and a `schedules` switch all pass through here, so the scheduler reads them at once.
    crate::scheduler::wake(inner);
}

fn skill_plugins_of(store: &Store) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for status in store.statuses() {
        let Some(workspace) = &status.workspace else { continue };
        let mut plugins: Vec<String> =
            workspace.skills.iter().filter_map(|name| name.split_once(':')).map(|(plugin, _)| plugin.to_owned()).filter(|plugin| plugin != "ktrlr" && Some(plugin) != status.plugin.as_ref()).collect();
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

/// Called when `daemon.json` or the plugins changed: the change takes effect at once.
pub(crate) fn reload(inner: &Arc<Inner>) {
    reload_with(inner, true);
}

/// Reads the workspaces once at daemon start and starts the watcher. Nothing is published: nobody is subscribed yet.
pub(crate) fn start(inner: &Arc<Inner>) {
    reload_with(inner, false);
    let reach = Arc::downgrade(inner);
    if let Err(e) = std::thread::Builder::new().name("workspaces-check".into()).spawn(move || check_every_second(&reach)) {
        tracing::warn!(error = %e, "cannot start the agent workspace check");
    }
}

/// How often the watched folders are looked at. On a loaded macOS FSEvents can take many seconds to start a watch or deliver an
/// event (t-8gb3ncx8), so this check is what makes a change seen; the watcher only makes it sooner.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// Reloads when what the watcher would report differs from the last look: a manifest's modified time or size, or a folder made or
/// removed in a plugin's `workspaces/`. The first look always reloads, as the start's own read came before it.
fn check_every_second(reach: &Weak<Inner>) {
    let mut last = None;
    loop {
        std::thread::sleep(CHECK_EVERY);
        let Some(inner) = reach.upgrade() else { return };
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        // What the plugins want watched, not what is: the watch of a new folder can take many seconds to start.
        let (_, wanted) = wanted_watch(&inner);
        let now = Some(look(&wanted));
        if last != now {
            reload(&inner);
        }
        last = now;
    }
}

type Look = Vec<(PathBuf, Option<(Option<std::time::SystemTime>, u64)>)>;

/// The entries of the folders that `relevant` counts, each manifest with its modified time and size.
fn look(watched: &[PathBuf]) -> Look {
    let mut seen = Vec::new();
    for dir in watched {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let in_plugin = entry.file_name() == PLUGIN_WORKSPACES || dir.file_name().is_some_and(|name| name == PLUGIN_WORKSPACES);
            if is_watched_file(&path) {
                let meta = entry.metadata().ok();
                seen.push((path, meta.map(|meta| ktrlr_config_watch::stamp_of(&meta))));
            } else if in_plugin {
                seen.push((path, None));
            }
        }
    }
    seen.sort();
    seen
}

pub(crate) fn snapshot(inner: &Inner, state: &State) -> Vec<Value> {
    let mut values = state.workspace_rows.clone();
    set_chat_counts(state, &mut values);
    set_tags(state, &mut values);
    set_job_fields(inner, &mut values);
    values
}

/// `set_job_state` for rows that are JSON already.
fn set_job_fields(inner: &Inner, rows: &mut [Value]) {
    for row in rows {
        let key = row.get("key").and_then(Value::as_str).unwrap_or_default().to_owned();
        for schedule in row.get_mut("schedules").and_then(Value::as_array_mut).into_iter().flatten() {
            let id = schedule.get("id").and_then(Value::as_str).unwrap_or_default();
            let job = crate::plugins::job_state(inner, Piece::Schedule { workspace: &key, id });
            schedule["on"] = json!(job.on);
            schedule["new"] = json!(job.new);
            if let Some(why) = job.stopped() {
                schedule["stopped"] = json!(why);
            }
        }
    }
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

/// Tells subscribers that the workspaces `keys` changed (their chats, their tags, or their schedules' tags or switches), with every row as
/// `workspace.changed` carries them.
pub(crate) fn publish_changed(inner: &Inner, state: &mut State, keys: &[String]) {
    let values = snapshot(inner, state);
    let ids: Vec<String> = keys.iter().map(|key| WorkspaceId::new(LOCAL, key).to_string()).collect();
    state.hub.publish(Topic::Workspaces, "workspace.changed", json!({ "machine": LOCAL, "ids": ids, "workspaces": values }));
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
    publish_changed(inner, &mut inner.state(), &[key.to_owned()]);
}

/// What a chat needs from its workspace: the folder and the agent command this machine runs there.
pub(crate) struct ChatWorkspace {
    pub dir: PathBuf,
    /// The command template of the chat's agent in this workspace (`template::workspace_command`).
    pub command: String,
    pub identity: Option<sessions::Identity>,
    pub mcp_file: PathBuf,
}

/// The command template a chat of `workspace` runs with agent `agent`: the chat's own choice, else the machine's
/// default agent (`agents.default`), as a session with no repo rule gets it. Fails when the workspace refuses that agent.
fn chat_command(inner: &Arc<Inner>, id: &WorkspaceId, workspace: &Workspace, agent: Option<&str>, wrap: Option<&str>) -> Result<(String, Option<sessions::Identity>), RpcError> {
    let agents = lock(&inner.config).agents.clone();
    let name = agent.or(agents.default.as_deref()).unwrap_or(crate::agent_sessions::DEFAULT_AGENT);
    let (line, identity) = crate::conversation::resolve_agent_with_wrapper(inner, &agents, name, wrap)?;
    let registry = inner.agent_drivers.registry();
    let driver = identity.as_ref().and_then(|identity| registry.get(&identity.driver));
    let known = identity.as_ref().map_or_else(|| ::workspaces::command::program(&line), |identity| identity.driver.clone());
    let refused =
        |why: String| RpcError::new(ErrorKind::Invalid, format!("workspace {id} does not run with agent {name}: {why}")).hint("pick another agent for the chat, or change the workspace's agent key");
    let bases = || registry.bases(&known);
    if let Some(why) = workspace.agent.refusal(&known).filter(|_| bases().all(|base| workspace.agent.refusal(base).is_some())) {
        return Err(refused(why));
    }
    // A profile named after its agent can run it inside something else: the agent's program is then a later word of its line.
    let inside = |driver: &::workspaces::driver::Driver| ::workspaces::command::split_words(&line).iter().skip(1).any(|word| word.rsplit('/').next() == Some(driver.command.as_str()));
    let wrapped = identity.as_ref().is_some_and(|identity| identity.wrapper.is_some()) || (::workspaces::driver::for_command(&line).is_none() && driver.is_some_and(inside));
    if wrapped && workspace.agent.sandbox == Some(Sandbox::Incompatible) {
        return Err(refused(format!("it does not work inside a sandbox, and {name} runs as {line}")));
    }
    let extras = std::iter::once(known.as_str()).chain(bases()).find_map(|name| workspace.agent.extras.get(name)).map_or(&[][..], |extra| extra.args.as_slice());
    let command = template::workspace_command(&line, driver, &workspace.permission, extras).map_err(|e| refused(e.to_string()))?;
    Ok((command, identity))
}

/// The workspace a chat starts in. With `generate`, its agent files are rewritten first, so a chat always starts on the current manifest.
/// Nothing is written when the workspace is missing or broken.
pub(crate) fn chat_workspace(inner: &Arc<Inner>, key: &str, agent: Option<&str>, wrap: Option<&str>, generate: bool) -> Result<ChatWorkspace, RpcError> {
    let id = WorkspaceId::new(LOCAL, key);
    let workspace = {
        let service = lock(&inner.workspaces.service);
        service.store.as_ref().and_then(|store| store.status(key)).and_then(|status| status.workspace.clone())
    };
    // Resolved outside the service lock: it reads the config.
    let command = workspace.as_ref().map(|workspace| chat_command(inner, &id, workspace, agent, wrap)).transpose()?;
    let service = lock(&inner.workspaces.service);
    let Some(store) = &service.store else { return Err(not_found(inner, &id)) };
    let status = store.status(key).ok_or_else(|| not_found(inner, &id))?;
    let (Some(_), Some((command, identity))) = (&status.workspace, command) else {
        let why = status.error.as_deref().unwrap_or("its manifest cannot be read");
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is not usable: {why}")));
    };
    if !status.path.is_dir() {
        return Err(RpcError::new(ErrorKind::NotFound, format!("the folder of workspace {id} is gone: {}", status.path.display())));
    }
    let dir = status.run_path.clone();
    let registry = inner.agent_drivers.registry();
    let mcp_file = identity.as_ref().and_then(|identity| registry.get(&identity.driver)).map(|driver| driver.mcp.file.as_str()).filter(|file| !file.is_empty()).unwrap_or(".mcp.json");
    let mcp_file = dir.join(mcp_file);
    if generate {
        let outcome =
            store.open_for(key, &inner.workspaces.shipped, &registry.iter().collect::<Vec<_>>()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("workspace {id} cannot be opened: {e}")))?;
        for problem in &outcome.problems {
            tracing::warn!(workspace = %id, %problem, "workspace opened with a problem");
        }
    }
    if !dir.is_dir() {
        return Err(RpcError::new(ErrorKind::NotFound, format!("the run folder of workspace {id} is gone: {}", dir.display())).hint("open the workspace to make it again"));
    }
    Ok(ChatWorkspace { dir, command, identity, mcp_file })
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

fn relevant(event: &notify::Event) -> bool {
    let structural = matches!(event.kind, EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_)));
    event.paths.iter().any(|path| {
        let name = path.file_name().and_then(|n| n.to_str());
        // A plugin's `workspaces/` folder, or a folder made in it. Other entries of a plugin folder, which can be a whole repository, do not matter.
        let in_plugin = name == Some(PLUGIN_WORKSPACES) || path.parent().and_then(Path::file_name).is_some_and(|parent| parent == PLUGIN_WORKSPACES);
        is_watched_file(path) || (structural && in_plugin)
    })
}

/// Watches each plugin's workspace folders (not recursively: a manifest is one level down). The thread reloads after a quiet moment
/// and ends when the watch is dropped.
fn folder_watch(inner: Weak<Inner>, file_events: bool) -> Roots {
    let (tx, rx) = mpsc::channel::<()>();
    let roots = Roots::new(file_events, move |event| {
        if relevant(&event) {
            let _ = tx.send(());
        }
    });
    let spawned = std::thread::Builder::new().name("workspaces-watch".into()).spawn(move || {
        while rx.recv().is_ok() {
            while rx.recv_timeout(DEBOUNCE).is_ok() {}
            let Some(inner) = inner.upgrade() else { return };
            reload(&inner);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the agent workspace watcher");
    }
    roots
}

pub(crate) fn local_id(reference: &str) -> Result<WorkspaceId, RpcError> {
    let id = WorkspaceId::parse(reference)?;
    if !id.is_local() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves {LOCAL}/workspace/<key>, not {reference:?}")).hint("the hub rewrites an id of another machine before it forwards it"));
    }
    Ok(id)
}

/// The id with its key as stored (see `canonical_key`).
pub(crate) fn canonical(inner: &Inner, mut id: WorkspaceId) -> WorkspaceId {
    id.key = canonical_key(inner, &id.key);
    id
}

/// The key as stored. A folder path is the key that `external-workspaces.yml` gave the workspace at the top of that folder, before
/// `plugin_migrate` made it an outside-path plugin: scripts and agents keep that id (the orchestrator's `bin/orc` among them), so it
/// stays an alias of `<plugin>:<plugin>` for good.
pub(crate) fn canonical_key(inner: &Inner, key: &str) -> String {
    outside_path_key(inner, key).unwrap_or_else(|| key.to_owned())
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

pub(crate) fn not_found(inner: &Inner, id: &WorkspaceId) -> RpcError {
    let hint = crate::default_migrate::moved_hint(inner, "workspace", &id.key).unwrap_or_else(|| "ktrl workspace list shows them".to_owned());
    RpcError::new(ErrorKind::NotFound, format!("no workspace {id}")).hint(hint)
}

fn show(inner: &Arc<Inner>, input: &WorkspaceRef) -> Result<WorkspaceDetail, RpcError> {
    let id = canonical(inner, local_id(&input.workspace)?);
    let chats = chat_counts(&inner.state()).get(&id.key).copied().unwrap_or(0);
    let service = lock(&inner.workspaces.service);
    let Some(store) = &service.store else { return Err(not_found(inner, &id)) };
    let status = store.status(&id.key).ok_or_else(|| not_found(inner, &id))?;
    let missing = if status.workspace.is_some() { store.missing(&id.key, &inner.workspaces.shipped).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))? } else { Default::default() };
    let mut row = row(status, store, &inner.workspaces.shipped);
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
    let permissions = ::workspaces::permissions::LEVELS.iter().map(|level| (*level).to_owned()).collect();
    let agents = inner.agent_drivers.registry().iter().map(|driver| driver.name.clone()).collect();
    Ok(WorkspaceLibraryOut { machine: LOCAL.to_owned(), mcps, packages, permissions, agents })
}

fn agent_row(agent: &AgentRules) -> WorkspaceAgent {
    WorkspaceAgent {
        requires: agent.requires.clone(),
        sandbox: agent.sandbox.map(|Sandbox::Incompatible| "incompatible".to_owned()),
        extras: agent.extras.iter().map(|(name, extras)| (name.clone(), extras.args.clone())).collect(),
    }
}

/// An agent with no arguments left has no entry: the file then holds no empty key.
fn agent_rules(agent: &WorkspaceAgent) -> AgentRules {
    AgentRules {
        requires: agent.requires.clone(),
        sandbox: agent.sandbox.as_ref().map(|_| Sandbox::Incompatible),
        extras: agent.extras.iter().filter(|(_, args)| !args.is_empty()).map(|(name, args)| (name.clone(), AgentExtras { args: args.clone() })).collect(),
    }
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
    Schedule {
        id: input.id.clone(),
        name: input.name.clone(),
        cron: input.cron.clone(),
        prompt: input.prompt.clone(),
        disabled: input.disabled,
        on_missed: if input.on_missed.as_deref() == Some("skip") { OnMissed::Skip } else { OnMissed::Run },
    }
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
    let mut row = lock(&inner.workspaces.service).rows.iter().find(|r| r.key == key).cloned().ok_or_else(|| not_found(inner, &WorkspaceId::new(LOCAL, key)))?;
    row.chats = chats;
    Ok(row)
}

/// Reloads the workspaces so subscribers and the caller's next read see the write, then regenerates the workspace's agent files.
/// A manifest that cannot generate stays a row with a problem: the write itself worked.
fn written(inner: &Arc<Inner>, key: &str) -> Result<WorkspaceRow, RpcError> {
    reload(inner);
    let generated = {
        let service = lock(&inner.workspaces.service);
        service.store.as_ref().map(|store| store.open_for(key, &inner.workspaces.shipped, &inner.agent_drivers.registry().iter().collect::<Vec<_>>()))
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
    let target = crate::plugin_move::create_target(inner, input.plugin.as_deref())?;
    let (key, dir) = plugin_target(&input.dir, &target.name, &target.folder)?;
    let root = dir.parent().map(Path::to_path_buf).ok_or_else(|| RpcError::new(ErrorKind::Internal, "internal error"))?;
    std::fs::create_dir_all(&root).map_err(|e| nothing_changed(&format!("make {}", root.display()), &e))?;
    let workspace = Workspace {
        version: WORKSPACE_VERSION,
        name: input.name.clone(),
        permission: input.permission.clone().unwrap_or_default(),
        agent: input.agent.as_ref().map(agent_rules).unwrap_or_default(),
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
        let status = service.store.as_ref().and_then(|store| store.status(&id.key)).ok_or_else(|| not_found(inner, &id))?;
        refuse_installed(status, &id)?;
        (status.external, status.path.clone(), status.workspace.clone().ok_or_else(|| status.error.clone()), status.plugin.clone())
    };
    if plugin.as_deref() == Some(BUILT_IN_PLUGIN) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is built in: ktrlr writes it again at each start; nothing changed"))
            .hint(format!("copy it into a plugin of yours with ktrl plugin copy workspace {0} --to <plugin>", id.key)));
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
    if let Some(permission) = &input.permission {
        workspace.permission.clone_from(permission);
    }
    if let Some(agent) = &input.agent {
        workspace.agent = agent_rules(agent);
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
        let status = service.store.as_ref().and_then(|store| store.status(&id.key)).ok_or_else(|| not_found(inner, &id))?;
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

/// Changes a workspace's key from `from` to `to` (`piece.rename`), both `<plugin>:<name>` of one plugin: renames its folder in the
/// plugin's `workspaces/` and its Drive project, and moves its chats, schedule states, tags and memories. Refused for an outside path's
/// workspace and for a plugin ktrlr does not write, and while any chat of the workspace could be resumed: the agent keeps a chat's
/// conversation by its folder, so a resume after the move would not find it.
///
/// The write guard, the scheduler's turn and the reload guard are held throughout, so no edit, fire or reload sees the folder moved
/// while its rows are not. Each step is undone when a later one fails.
pub(crate) fn rename_key(inner: &Arc<Inner>, from: &str, to: &str) -> Result<(), RpcError> {
    let (Some((plugin, _)), Some((to_plugin, to_name))) = (from.split_once(':'), to.split_once(':')) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("a workspace key is <plugin>:<name>, not {from:?} to {to:?}")));
    };
    if plugin != to_plugin {
        return Err(RpcError::new(ErrorKind::Invalid, format!("a rename keeps workspace {from} in plugin {plugin}")).hint(format!("move it with ktrl plugin move workspace {from} --to {to_plugin}")));
    }
    ::workspaces::write::validate_dir_name(to_name).map_err(write_error)?;
    {
        let _write = lock(&inner.workspaces.write_guard);
        let _turn = crate::scheduler::hold_turn(inner);
        let _no_reload = lock(&inner.workspaces.reload_guard);
        let id = WorkspaceId::new(LOCAL, from);
        let (external, from_dir) = {
            let service = lock(&inner.workspaces.service);
            let status = service.store.as_ref().and_then(|store| store.status(from)).ok_or_else(|| not_found(inner, &id))?;
            (status.external, status.path.clone())
        };
        if external {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is external: it is keyed by its folder's path, which ktrlr does not rename")));
        }
        if !crate::plugins::workflow_folders(inner).iter().any(|folder| folder.plugin == plugin && folder.writable) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is in plugin {plugin}, which ktrlr does not write into"))
                .hint("copy it into a plugin of yours with ktrl plugin copy workspace"));
        }
        let to_dir = from_dir.parent().map_or_else(|| PathBuf::from(to_name), |parent| parent.join(to_name));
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

/// Where a workspace goes in `plugin` (`workspace.create`, `plugin.move`, `plugin.copy`): its key there and its folder.
fn plugin_target(name: &str, plugin: &str, folder: &Path) -> Result<(String, PathBuf), RpcError> {
    ::workspaces::write::validate_dir_name(name).map_err(write_error)?;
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
            let status = service.store.as_ref().and_then(|store| store.status(from)).ok_or_else(|| not_found(inner, &id))?;
            (status.external, status.path.clone(), status.plugin.clone())
        };
        let name = from.rsplit_once(':').map_or(from, |(_, name)| name);
        let (to, to_dir) = plugin_target(name, plugin, folder)?;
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
                return Err(RpcError::new(ErrorKind::Invalid, format!("workspace {id} is in a folder ktrlr does not move: another collection's or an outside path; nothing changed"))
                    .hint("use plugin copy to take a copy of it"));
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

/// Moves a loose workspace (one of the old root's) into a plugin for the drop-default migration: its folder, its records, and its
/// chats' transcripts, so they still resume in the new folder. Unlike `move_into_plugin` it does not refuse a chat that could resume;
/// the migration leaves a workspace with a running chat for later. A transcript that cannot move is logged, and its chat then starts
/// fresh: the folder and the records have moved by then.
pub(crate) fn move_loose_workspace(inner: &Arc<Inner>, (from, from_dir): (&str, &Path), (to, to_dir): (&str, &Path)) -> Result<(), RpcError> {
    let _write = lock(&inner.workspaces.write_guard);
    let _turn = crate::scheduler::hold_turn(inner);
    let _no_reload = lock(&inner.workspaces.reload_guard);
    if to_dir.exists() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} already exists; nothing changed", to_dir.display())));
    }
    if let Some(parent) = to_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| nothing_changed(&format!("make {}", parent.display()), &e))?;
    }
    let chats = workspace_chats(inner, from);
    move_workspace(inner, (from, from_dir), (to, to_dir))?;
    if let Err(e) = crate::conversation::carry_transcripts(inner, &chats, from_dir, to_dir) {
        tracing::warn!(error = %e.message, workspace = to, "the chats of a moved workspace keep their transcripts at the old folder");
    }
    Ok(())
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
pub(crate) fn rekey_workspace(inner: &Arc<Inner>, from: (&str, &Path), to: (&str, &Path)) -> Result<Rekeyed, RpcError> {
    let mut state = inner.state();
    if state.sessions.list().map_err(crate::errors::store_error)?.iter().any(|s| s.workspace.as_deref() == Some(to.0)) {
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
            e => RekeyStop::Failed(crate::errors::store_error(e)),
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
    state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workspace, key), &[]).map_err(crate::errors::store_error)?;
    for target in schedules {
        state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Schedule, &target), &[]).map_err(crate::errors::store_error)?;
    }
    Ok(())
}

pub fn workspace_handlers(router: &mut Router) {
    router.bind_free::<WorkspaceCreate>(|inner, _, input| create(inner, &input));
    router.bind_free::<WorkspaceUpdate>(|inner, _, input| update(inner, &input));
    router.bind_free::<WorkspaceDelete>(|inner, _, input| delete(inner, &input));
    router.bind_free::<WorkspaceList>(|inner, _, _| {
        let mut workspaces = lock(&inner.workspaces.service).rows.clone();
        set_job_state(inner, &mut workspaces);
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
        std::fs::write(root.join(dir).join("agent-workspace.yaml"), format!("version: 7\nname: {dir} name\n{extra}")).unwrap();
    }

    /// Plugin `p` with its workspaces in `<folder>/workspaces`.
    fn plugin_p(folder: &Path, more: Vec<PluginFolder>) -> Store {
        let mut plugins = vec![PluginFolder { plugin: "p".into(), folder: folder.to_path_buf(), outside: false, mcps: None, removed: Vec::new(), run_root: None }];
        plugins.extend(more);
        Store::new().with_plugins(&plugins)
    }

    #[test]
    fn a_row_names_its_machine_and_holds_what_the_manifest_lets_and_tells_its_agent() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write_workspace(&root.path().join("workspaces"), "home", "mcps: [nope]\nschedules:\n  - id: daily\n    cron: \"0 9 * * *\"\n    prompt: hi\n    on_missed: skip\n");
        write_workspace(outside.path(), "gtm", "permission: full\nagent: { requires: [claude], sandbox: incompatible, extras: { claude: { args: [--settings, hooks.json] } } }\n");
        let gtm = PluginFolder { plugin: "gtm".into(), folder: outside.path().join("gtm"), outside: true, mcps: None, removed: Vec::new(), run_root: None };
        let store = plugin_p(root.path(), vec![gtm]);

        let all = rows(&store, &[]);
        let home = all.iter().find(|r| r.key == "p:home").unwrap();
        assert!(home.problems.is_empty(), "{:?}", home.problems);
        assert_eq!((home.id.as_str(), home.machine.as_str(), home.name.as_str(), home.external, home.permission.as_deref()), ("local/workspace/p:home", "local", "home name", false, None));
        assert_eq!(home.agent, WorkspaceAgent::default());
        assert_eq!((home.schedules[0].id.as_str(), home.schedules[0].on_missed.as_str()), ("daily", "skip"));
        let external = all.iter().find(|r| r.external).unwrap();
        assert_eq!((external.id.as_str(), external.permission.as_deref(), external.plugin.as_deref()), ("local/workspace/gtm:gtm", Some("full"), Some("gtm")));
        let agent =
            WorkspaceAgent { requires: vec!["claude".into()], sandbox: Some("incompatible".into()), extras: [("claude".to_owned(), vec!["--settings".to_owned(), "hooks.json".to_owned()])].into() };
        assert_eq!(external.agent, agent);
        assert_eq!(agent_row(&agent_rules(&agent)), agent, "an op's agent key and the manifest's are the same thing");
        assert_eq!(WorkspaceId::parse(&external.id).unwrap().key, external.key);
    }

    #[test]
    fn a_watch_that_is_slow_to_start_does_not_keep_a_stopped_daemon_open() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let (entered, starts) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let mut slow = Roots::new(true, |_| {});
        slow.before_start = Some(Box::new(move || {
            let _ = entered.send(());
            let _ = held.recv();
        }));
        *lock(&daemon.inner.workspaces.roots) = Some(slow);
        lock(&daemon.inner.workspaces.service).watched = None;
        reload(&daemon.inner);
        starts.recv_timeout(test_support::PATIENCE).expect("the setup reached the slow start");

        let open = Arc::downgrade(&daemon.inner);
        daemon.stop();
        drop(daemon);
        test_support::wait_for("the stopped daemon to close", || open.strong_count() == 0);
        drop(release);
    }

    fn seeded_for_rekey(root: &Path) -> crate::TestDaemon {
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
        std::fs::create_dir_all(root.path().join("workspaces/bad")).unwrap();
        std::fs::write(root.path().join("workspaces/bad/agent-workspace.yaml"), "version: 6\nfoo: bar\n").unwrap();
        let all = rows(&plugin_p(root.path(), Vec::new()), &[]);
        assert_eq!((all[0].name.as_str(), all[0].permission.as_deref(), all[0].problems.len()), ("p:bad", None, 1));
    }

    #[test]
    fn changed_ids_lists_new_gone_and_different_rows() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("workspaces");
        write_workspace(&dir, "a", "");
        write_workspace(&dir, "b", "");
        let before = rows(&plugin_p(root.path(), Vec::new()), &[]);
        std::fs::remove_dir_all(dir.join("a")).unwrap();
        write_workspace(&dir, "b", "mcps: [x]\n");
        write_workspace(&dir, "c", "");
        let after = rows(&plugin_p(root.path(), Vec::new()), &[]);
        assert_eq!(changed_ids(&before, &after), ["local/workspace/p:a", "local/workspace/p:b", "local/workspace/p:c"]);
        assert!(changed_ids(&after, &after).is_empty());
    }
}
