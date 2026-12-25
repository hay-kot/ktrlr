//! The move from `external-workspaces.yml` to plugin entries (plugin design, "Migration", slice 4). It runs at every start, before
//! the workspace loader, and does only what is left to do:
//!
//! 1. Each folder in the root's `external-workspaces.yml` becomes an entry with `path:` in the machine's own collection index, and
//!    the file goes. A folder the index already lists keeps that entry and its name.
//! 2. Each outside-path plugin whose folder has a workspace at its top takes over what this machine kept under the folder's path,
//!    the old key: chats, schedule state, tags, memories and its schedules' job switches move to `<plugin>:<plugin>`, and the plugin
//!    is switched on here because it ran here. This step reads the index, not the file, so a second Mac whose root synced the file away still moves its own rows.
//! 3. This machine's command per workspace (`overrides` in `plugins.json`, `agent_workspaces.external.<key>.command` in `daemon.json`)
//!    is dropped and reported: a version 7 workspace names no agent.
//!
//! Before it changes anything it copies the files and databases it writes into `migrations/<time>-plugins-workspaces/` in the data
//! home, and it writes `migration.json` there saying what it did. A step that cannot run keeps everything as it was and says why in
//! the log; the next start tries again.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::plugins::edit::{self, NewEntry, Place};
use ::plugins::index::{BUILT_IN, valid_name};
use ::plugins::{INDEX_FILE, Registry};
use ::workspaces::external::{EXTERNAL_FILE, load_external};
use ::workspaces::store::{MANIFEST_FILE, plugin_key};
use serde_json::{Value, json};
use sessions::LOCAL_MACHINE;

use crate::default_migrate::legacy_root;
use crate::plugin_index::{canonical, edit_index, own_collection, top_workspace_name, written_path};
use crate::plugins::{JobEdit, Piece};
use crate::{Inner, config, lock};
use ktrlr_proto::slug::slugify;

/// Who the moved memories' revisions name.
const BY: &str = "plugin migration";

/// The copies taken before the first change of a run, and what the run did.
struct Run<'a> {
    inner: &'a Inner,
    folder: Option<PathBuf>,
    done: serde_json::Map<String, Value>,
}

impl Run<'_> {
    /// Copies everything a step may write, once per run. `Err` stops the step: nothing is changed without a copy.
    fn back_up(&mut self, own: Option<&Path>) -> Result<(), String> {
        if self.folder.is_some() {
            return Ok(());
        }
        let paths = &self.inner.options.paths;
        let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%S%.3fZ");
        let folder = paths.data_home.join("migrations").join(format!("{stamp}-plugins-workspaces"));
        std::fs::create_dir_all(&folder).map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
        let root = legacy_root(self.inner);
        let files = [(root.join(EXTERNAL_FILE), EXTERNAL_FILE), (paths.config_home.join(config::FILE), config::FILE), (paths.config_home.join("plugins.json"), "plugins.json")];
        let index = own.map(|dir| (dir.join(INDEX_FILE), INDEX_FILE));
        for (source, name) in files.into_iter().chain(index) {
            if source.is_file() {
                std::fs::copy(&source, folder.join(name)).map_err(|e| format!("cannot copy {}: {e}", source.display()))?;
            }
        }
        for name in ["sessions.db", "memories.db"] {
            let source = paths.data_home.join(name);
            if source.is_file() {
                crate::pieces::vacuum_into(&source, &folder.join(name)).map_err(|e| format!("cannot copy {}: {e}", source.display()))?;
            }
        }
        tracing::info!(backup = %folder.display(), "moving external workspaces into plugins");
        self.folder = Some(folder);
        Ok(())
    }

    fn note(&mut self, step: &str, what: Value) {
        self.done.entry(step).or_insert_with(|| json!([])).as_array_mut().expect("a step is a list").push(what);
    }

    fn finish(self) {
        let Some(folder) = self.folder else { return };
        let marker = json!({ "migration": "plugins-workspaces", "at": jiff::Timestamp::now().to_string(), "done": self.done });
        if let Err(e) = std::fs::write(folder.join("migration.json"), serde_json::to_string_pretty(&marker).expect("JSON renders") + "\n") {
            tracing::warn!(error = %e, "cannot write the migration marker");
        }
    }
}

pub(crate) fn run(inner: &Arc<Inner>) {
    let mut run = Run { inner, folder: None, done: serde_json::Map::new() };
    if let Err(e) = move_registered_folders(inner, &mut run) {
        tracing::warn!(error = %e, "external-workspaces.yml is not moved into the plugin index yet; it stays as it is");
    }
    move_path_keys(inner, &mut run);
    if let Err(e) = drop_command_overrides(inner, &mut run) {
        tracing::warn!(error = %e, "the workspace command overrides stay in plugins.json and daemon.json, where nothing reads them");
    }
    run.finish();
}

fn registry(inner: &Inner) -> Registry {
    crate::plugins::with_registry(inner, Clone::clone)
}

// ---- 1. external-workspaces.yml into the index --------------------------------------------------------------------------------

fn move_registered_folders(inner: &Arc<Inner>, run: &mut Run) -> Result<(), String> {
    let root = legacy_root(inner);
    let file = root.join(EXTERNAL_FILE);
    if !file.is_file() {
        return Ok(());
    }
    let registered = load_external(&root).map_err(|e| e.to_string())?;
    let registry = registry(inner);
    let own = own_collection(&registry).map_err(|e| e.message)?;
    let mut listed: Vec<(PathBuf, String)> = Vec::new();
    let mut fresh: Vec<PathBuf> = Vec::new();
    for path in &registered.paths {
        let wanted = canonical(path);
        match registry.plugins.iter().find(|plugin| !plugin.folder.as_os_str().is_empty() && canonical(&plugin.folder) == wanted) {
            Some(plugin) => listed.push((path.clone(), plugin.name.clone())),
            None => fresh.push(path.clone()),
        }
    }
    let taken: BTreeSet<String> = registry.plugins.iter().map(|plugin| plugin.name.clone()).collect();
    let names = names_for(&fresh, &taken);
    let entries: Vec<NewEntry> =
        fresh.iter().zip(&names).map(|(path, name)| NewEntry { name: name.clone(), title: None, place: Place::Path(written_path(path)), description: description_of(path) }).collect();
    run.back_up(Some(&own))?;
    if !entries.is_empty() {
        edit_index(&own, |text| entries.iter().try_fold(text.to_owned(), |text, entry| edit::append_entry(&text, entry))).map_err(|e| e.message)?;
    }
    for (path, name) in fresh.iter().zip(&names) {
        run.note("index_entries", json!({ "path": path, "plugin": name, "added": true }));
    }
    for (path, name) in &listed {
        run.note("index_entries", json!({ "path": path, "plugin": name, "added": false }));
    }
    for rejected in &registered.rejected {
        run.note("dropped_entries", json!({ "entry": rejected.entry, "why": rejected.error }));
    }
    // Every registered folder ran here, so its plugin is on here unless the person already chose.
    for name in names.iter().chain(listed.iter().map(|(_, name)| name)) {
        if !crate::plugins::has_switch(inner, name)
            && let Err(e) = crate::plugins::write_switch(inner, name, true)
        {
            tracing::warn!(plugin = %name, error = %e.message, "cannot switch a moved external workspace's plugin on");
        }
    }
    std::fs::remove_file(&file).map_err(|e| format!("the index lists the folders, but {} cannot be removed: {e}", file.display()))?;
    crate::plugins::reload(inner);
    Ok(())
}

/// The nearest folder above `path` that names something, for a prefix: `workspaces` names only the convention.
fn owner_folder(path: &Path) -> Option<String> {
    path.ancestors().skip(1).filter_map(|dir| dir.file_name()).map(|name| slugify(&name.to_string_lossy())).find(|name| !name.is_empty() && name != "workspaces")
}

/// Each folder's plugin id: its folder name, and when two folders share a name (both GTM folders are `gtm`) or the name is taken
/// or reserved, the name of the folder that holds it in front (`recipinned-gtm`, `ktrlr-gtm`).
fn names_for(paths: &[PathBuf], taken: &BTreeSet<String>) -> Vec<String> {
    let bases: Vec<String> = paths.iter().map(|path| path.file_name().map(|name| slugify(&name.to_string_lossy())).unwrap_or_default()).collect();
    let mut used = taken.clone();
    let reserved = |name: &str| name == BUILT_IN || !valid_name(name);
    bases
        .iter()
        .zip(paths)
        .map(|(base, path)| {
            let shared = bases.iter().filter(|other| *other == base).count() > 1;
            let mut name = if shared || used.contains(base) || reserved(base) {
                match owner_folder(path) {
                    Some(owner) if !base.is_empty() => format!("{owner}-{base}"),
                    Some(owner) => owner,
                    None => "workspace".to_owned(),
                }
            } else {
                base.clone()
            };
            let stem = name.clone();
            let mut n = 2;
            while used.contains(&name) || reserved(&name) {
                name = format!("{stem}-{n}");
                n += 1;
            }
            used.insert(name.clone());
            name
        })
        .collect()
}

fn description_of(path: &Path) -> String {
    top_workspace_name(path).unwrap_or_else(|| format!("The folder {}.", written_path(path)))
}

// ---- 2. Path keys to <plugin>:<plugin> ----------------------------------------------------------------------------------------

/// The keys this machine may have kept a folder's rows under: the path as `external-workspaces.yml` held it (resolved when it was
/// registered) and as the index spells it.
fn old_keys(folder: &Path) -> BTreeSet<String> {
    [folder.to_path_buf(), canonical(folder)].iter().map(|path| path.to_string_lossy().into_owned()).collect()
}

fn move_path_keys(inner: &Arc<Inner>, run: &mut Run) {
    let registry = registry(inner);
    let Ok(own) = own_collection(&registry) else { return };
    let outside = registry.plugins.iter().filter(|plugin| plugin.collection_path == own && plugin.entry.get("path").is_some() && plugin.folder.join(MANIFEST_FILE).is_file());
    for plugin in outside {
        let to = plugin_key(&plugin.name, &plugin.name);
        for from in old_keys(&plugin.folder) {
            if let Err(e) = move_job_switches(inner, run, &own, &from, &to) {
                tracing::warn!(error = %e, from = %from, "the job switches of an external workspace stay under its path");
            }
            let held = {
                let state = inner.state();
                let sessions = state.sessions.holds_workspace(LOCAL_MACHINE, &from).unwrap_or(false);
                let memories = state.memories.holds_scope(&format!("workspace/{from}")).unwrap_or(false);
                sessions || memories
            };
            if !held {
                continue;
            }
            if let Err(e) = run.back_up(Some(&own)) {
                tracing::warn!(error = %e, from = %from, "the rows of an external workspace stay under its path");
                return;
            }
            match move_key(inner, &from, &to, &plugin.folder) {
                Ok(moved) => {
                    run.note("moved_keys", json!({ "from": from, "to": to, "rows": moved.0, "memories": moved.1 }));
                    if !crate::plugins::has_switch(inner, &plugin.name)
                        && let Err(e) = crate::plugins::write_switch(inner, &plugin.name, true)
                    {
                        tracing::warn!(plugin = %plugin.name, error = %e.message, "cannot switch a moved external workspace's plugin on");
                    }
                }
                Err(e) => tracing::warn!(error = %e, from = %from, to = %to, "the rows of an external workspace stay under its path"),
            }
        }
    }
}

/// Moves the switches of `from`'s schedules (`schedule:<path>#<id>`, which belong to no plugin) under the plugin, keyed by `to`, so
/// a schedule that ran here keeps running and one switched off stays off. A switch already kept under `to` wins.
fn move_job_switches(inner: &Arc<Inner>, run: &mut Run, own: &Path, from: &str, to: &str) -> Result<(), String> {
    let prefix = format!("schedule:{from}#");
    let switched = crate::plugins::switched_jobs(inner);
    let mut edits = Vec::new();
    for (job, on) in crate::plugins::legacy_job_switches(inner) {
        let Some(id) = job.strip_prefix(&prefix) else { continue };
        let moved = Piece::Schedule { workspace: to, id }.job();
        if !switched.contains(&moved) {
            edits.push(JobEdit { job: moved, on: Some(on) });
        }
        edits.push(JobEdit { job, on: None });
    }
    if edits.is_empty() {
        return Ok(());
    }
    run.back_up(Some(own))?;
    crate::plugins::write_jobs(inner, &edits).map_err(|e| e.message)?;
    run.note("moved_job_switches", json!({ "from": from, "to": to }));
    Ok(())
}

/// Moves the session rows and then the memories of `from` to `to`. The folder stays, so the chats' paths stay.
fn move_key(inner: &Inner, from: &str, to: &str, folder: &Path) -> Result<(usize, usize), String> {
    let dir = folder.to_string_lossy();
    let mut state = inner.state();
    let rows = if state.sessions.holds_workspace(LOCAL_MACHINE, from).map_err(|e| e.to_string())? {
        state.sessions.rename_workspace(LOCAL_MACHINE, (from, &dir), (to, &dir)).map_err(|e| e.to_string())?
    } else {
        0
    };
    let changes = match state.memories.rename_scope(&format!("workspace/{from}"), &format!("workspace/{to}"), BY) {
        Ok(changes) => changes,
        Err(e) => {
            if rows > 0
                && let Err(undo) = state.sessions.rename_workspace(LOCAL_MACHINE, (to, &dir), (from, &dir))
            {
                tracing::error!(error = %undo, from = to, to = from, "cannot move a workspace's session rows back after its memories did not move");
            }
            return Err(format!("cannot move the memories: {e}"));
        }
    };
    let memories = changes.len();
    for change in changes {
        crate::memories::publish(&mut state.hub, change);
    }
    Ok((rows, memories))
}

// ---- 3. Command overrides are dropped -----------------------------------------------------------------------------------------

/// A version 7 workspace names no agent, so a machine's own command for one workspace has nothing left to replace. Each one
/// (`overrides` in `plugins.json`, and `agent_workspaces.external.<key>.command` in `daemon.json` before that) goes, and its text is
/// kept in `migration.json` and the log. When they all ran one agent and `agents.default` is not set, that agent becomes the
/// default, so those chats start with the agent they had. Hayden chose the drop over a per-workspace agent pin (approval #313).
fn drop_command_overrides(inner: &Arc<Inner>, run: &mut Run) -> Result<(), String> {
    let external: Vec<(String, String)> = lock(&inner.config).agent_workspaces.external.iter().filter_map(|(key, entry)| Some((key.clone(), entry.command.clone()?))).collect();
    let dropped: Vec<(String, String)> = external.iter().cloned().chain(crate::plugins::command_overrides(inner)).collect();
    if dropped.is_empty() {
        return Ok(());
    }
    run.back_up(own_collection(&registry(inner)).ok().as_deref())?;
    for (workspace, command) in &dropped {
        tracing::warn!(%workspace, %command, "this machine's command for the workspace is dropped: a workspace no longer names its agent. Set agents.default, or pick the agent when a chat starts");
        run.note("dropped_command_overrides", json!({ "workspace": workspace, "command": command }));
    }
    let config_home = &inner.options.paths.config_home;
    let section = |key: &str| {
        let file = config::read_past_a_save(&config_home.join(config::FILE)).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        file.and_then(|file| file.get(key).cloned()).unwrap_or_else(|| json!({}))
    };
    if !external.is_empty() {
        let mut workspaces = section("agent_workspaces");
        if let Some(entries) = workspaces.get_mut("external").and_then(Value::as_object_mut) {
            entries.values_mut().filter_map(Value::as_object_mut).for_each(|entry| drop(entry.remove("command")));
            entries.retain(|_, entry| entry.as_object().is_none_or(|fields| !fields.is_empty()));
            if entries.is_empty()
                && let Some(fields) = workspaces.as_object_mut()
            {
                fields.remove("external");
            }
        }
        config::write_key(config_home, "agent_workspaces", &workspaces, |applied| *lock(&inner.config) = applied.clone())?;
    }
    let ran: BTreeSet<String> = dropped.iter().map(|(_, command)| ::workspaces::migrate::convert_command(command).map(|converted| converted.driver).unwrap_or_default()).collect();
    let unset = lock(&inner.config).agents.default.is_none();
    if let (true, Some(agent), 1) = (unset, ran.first().filter(|agent| !agent.is_empty()), ran.len()) {
        let mut agents = section("agents");
        agents["default"] = json!(agent);
        config::write_key(config_home, "agents", &agents, |applied| *lock(&inner.config) = applied.clone())?;
        run.note("default_agent", json!(agent));
    }
    crate::plugins::drop_command_overrides(inner).map_err(|e| e.message)?;
    crate::plugins::reload(inner);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_named_by_their_folder_and_a_shared_name_gets_its_owner_in_front() {
        let paths: Vec<PathBuf> =
            ["/Users/me/code/repos/ktrlr/workspaces/gtm", "/Users/me/Library/Mobile Documents/com~apple~CloudDocs/Hive/Shared/ktrlr-orchestrator", "/Users/me/code/repos/recipinned/workspaces/gtm"]
                .iter()
                .map(PathBuf::from)
                .collect();
        assert_eq!(names_for(&paths, &BTreeSet::from(["scratch".to_owned()])), ["ktrlr-gtm", "ktrlr-orchestrator", "recipinned-gtm"]);
    }

    #[test]
    fn a_taken_reserved_or_unusable_name_is_made_unique() {
        let paths: Vec<PathBuf> = ["/a/lab", "/b/ktrlr", "/c/My Folder", "/d/x/lab"].iter().map(PathBuf::from).collect();
        let taken = BTreeSet::from(["lab".to_owned(), "a-lab".to_owned()]);
        assert_eq!(names_for(&paths, &taken), ["a-lab-2", "b-ktrlr", "my-folder", "x-lab"]);
        assert_eq!(slugify("Ktrlr GTM!"), "ktrlr-gtm");
        assert_eq!(slugify("--"), "");
    }
}
