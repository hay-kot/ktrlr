//! Bindings: what the inbox and Drive keys of each plugin's `plugin.yaml` mean on this machine (plugin design doc, "Bindings, inputs and
//! secrets"; review B2). A plugin's files name `$inbox.<key>`; each machine keeps its own key-to-inbox map in `plugins.db`, so nothing
//! per machine is ever written into a plugin folder that two machines share.
//!
//! A pass runs after every plugin reload. Each key of an enabled plugin that has no binding yet takes over the person's inbox with the
//! same title in a folder of the declared name (top level when none) when exactly one such inbox is free, so a workflow that moves into
//! a plugin keeps its items and unread marks; else the pass makes the inbox. A Drive key makes its folder under `drive.root`. A key whose
//! inbox was deleted stays bound and shows a problem until `plugin_binding.set` points it elsewhere: making a new one silently would
//! hide that the old items are gone.
//!
//! A binding is orphaned when its plugin left the index, or its plugin loads and no longer declares the key (a rename in
//! plugin.yaml). An orphan stops holding its inbox at once, so another key can take that inbox over, which drops the orphan's row. The
//! row itself is not deleted on a reload: a plugin that is gone only for a while (a branch switch, a sync) finds its keys bound as
//! before. A plugin that is listed but does not load (a broken plugin.yaml) keeps its bindings held, since what it declares is unknown.
//! `plugin_binding.unset` releases an orphan for good.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use ::plugins::{DriveSpec, InboxSpec, InputType};
use ktrlr_ops::agent::plugin_bindings::{BindingListIn, BindingListOut, BindingRow, BindingSetIn, BindingUnsetIn, InputListIn, InputListOut, InputRow, InputSetIn, PluginBindingList, PluginBindingSet, PluginBindingUnset, PluginInputList, PluginInputSet};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;

use crate::plugin_db::Binding;
use crate::plugins::{self, Bindable};
use crate::{Inner, Router, lock};

pub(crate) const INBOX: &str = "inbox";
pub(crate) const DRIVE: &str = "drive";
/// The piece a binding problem names on its plugin: `binding:inbox.alerts`.
pub(crate) const PIECE_PREFIX: &str = "binding:";

fn piece(kind: &str, key: &str) -> String {
    format!("{PIECE_PREFIX}{kind}.{key}")
}

/// Which plugins declare which keys on this machine, to tell an orphaned binding from a held one.
struct Declared {
    loading: Vec<Bindable>,
    listed: BTreeSet<String>,
}

impl Declared {
    fn of(inner: &Inner) -> Self {
        Declared { loading: plugins::bindable(inner), listed: plugins::listed_ids(inner) }
    }

    fn orphaned(&self, binding: &Binding) -> bool {
        match self.loading.iter().find(|plugin| plugin.name == binding.plugin) {
            Some(plugin) => match binding.kind.as_str() {
                INBOX => plugin.provides.inbox(&binding.key).is_none(),
                DRIVE => plugin.provides.drive(&binding.key).is_none(),
                _ => true,
            },
            None => !self.listed.contains(&binding.plugin),
        }
    }
}

/// The bindings among `bindings` whose plugin or key is no longer declared: they hold no inbox.
pub(crate) fn orphans(inner: &Inner, bindings: &[Binding]) -> Vec<Binding> {
    let declared = Declared::of(inner);
    bindings.iter().filter(|binding| declared.orphaned(binding)).cloned().collect()
}

/// What a pass decided for one inbox key.
enum Decision {
    Adopt(String),
    Make,
    Ambiguous(usize),
}

/// Picks the person's inbox a key takes over: same title, in a folder named `spec.folder` (or at the top), held by no binding.
fn decide(spec: &InboxSpec, inboxes: &[::inbox::InboxRecord], folders: &[::inbox::FolderRecord], taken: &BTreeSet<String>) -> Decision {
    let in_folder = |folder: &Option<String>| match (&spec.folder, folder) {
        (None, None) => true,
        (Some(name), Some(id)) => folders.iter().any(|known| known.id == *id && known.name == *name),
        _ => false,
    };
    let free: Vec<&::inbox::InboxRecord> = inboxes.iter().filter(|inbox| inbox.title == spec.title && in_folder(&inbox.folder) && !taken.contains(&inbox.id)).collect();
    match free.as_slice() {
        [] => Decision::Make,
        [one] => Decision::Adopt(one.id.clone()),
        many => Decision::Ambiguous(many.len()),
    }
}

/// `<project>/<path>`: where a Drive key points inside the Drive root.
pub(crate) fn drive_target(spec: &DriveSpec) -> String {
    match &spec.path {
        Some(path) => format!("{}/{path}", spec.project),
        None => spec.project.clone(),
    }
}

/// The folder a Drive binding names on this machine.
pub(crate) fn drive_folder(inner: &Inner, target: &str) -> PathBuf {
    crate::drive::root_path(inner).join(target)
}

/// Brings the bindings in line with what the plugins declare, and hands the inbox map to the poller. Returns the bindings after the pass.
pub(crate) fn reconcile(inner: &Arc<Inner>) -> Vec<Binding> {
    let _turn = lock(&inner.plugins.binding_turn);
    let declared = Declared::of(inner);
    let plugins = &declared.loading;
    let mut bindings = plugins::with_db(inner, |db| db.bindings()).unwrap_or_else(|e| {
        tracing::error!(error = %e, "cannot read the plugin bindings");
        Vec::new()
    });
    let mut problems: Vec<(String, String, String)> = Vec::new();
    let mut made: Vec<(String, String, String, String, bool)> = Vec::new();
    let mut released: Vec<Binding> = Vec::new();
    {
        let mut state = inner.state();
        let (inboxes, folders) = match crate::inbox::inboxes_and_folders(&state) {
            Ok(found) => found,
            Err(e) => {
                tracing::error!(error = %e, "cannot read the inboxes for the plugin bindings");
                return bindings;
            }
        };
        let mut taken: BTreeSet<String> = bindings.iter().filter(|binding| binding.kind == INBOX && !declared.orphaned(binding)).map(|binding| binding.target.clone()).collect();
        for plugin in plugins {
            for spec in &plugin.provides.inboxes {
                let bound = bindings.iter().find(|binding| binding.plugin == plugin.name && binding.kind == INBOX && binding.key == spec.key);
                if let Some(bound) = bound {
                    if !inboxes.iter().any(|inbox| inbox.id == bound.target) {
                        problems.push((plugin.name.clone(), piece(INBOX, &spec.key), format!("inboxes.{}: inbox {} is gone on this machine: bind the key to another inbox or a new one with ktrl plugin binding set {} inbox.{}", spec.key, bound.target, plugin.name, spec.key)));
                    }
                    continue;
                }
                if !plugin.enabled {
                    continue;
                }
                match decide(spec, &inboxes, &folders, &taken) {
                    Decision::Adopt(id) => {
                        taken.insert(id.clone());
                        released.extend(bindings.iter().filter(|binding| binding.kind == INBOX && binding.target == id && declared.orphaned(binding)).cloned());
                        made.push((plugin.name.clone(), INBOX.to_owned(), spec.key.clone(), id, true));
                    }
                    Decision::Make => match crate::inbox::make_inbox(&mut state, &spec.title, spec.folder.as_deref()) {
                        Ok(id) => {
                            taken.insert(id.clone());
                            made.push((plugin.name.clone(), INBOX.to_owned(), spec.key.clone(), id, false));
                        }
                        Err(e) => problems.push((plugin.name.clone(), piece(INBOX, &spec.key), format!("inboxes.{}: cannot make the inbox: {e}", spec.key))),
                    },
                    Decision::Ambiguous(count) => problems.push((
                        plugin.name.clone(),
                        piece(INBOX, &spec.key),
                        format!("inboxes.{}: {count} inboxes titled {:?} could be it: pick one with ktrl plugin binding set {} inbox.{} --to <inbox>", spec.key, spec.title, plugin.name, spec.key),
                    )),
                }
            }
        }
    }
    for plugin in plugins.iter().filter(|plugin| plugin.enabled) {
        for spec in &plugin.provides.drive {
            let target = drive_target(spec);
            let folder = drive_folder(inner, &target);
            if let Err(e) = std::fs::create_dir_all(&folder) {
                problems.push((plugin.name.clone(), piece(DRIVE, &spec.key), format!("drive.{}: cannot make {}: {e}", spec.key, folder.display())));
                continue;
            }
            let current = bindings.iter().find(|binding| binding.plugin == plugin.name && binding.kind == DRIVE && binding.key == spec.key);
            if current.is_none_or(|binding| binding.target != target) {
                made.push((plugin.name.clone(), DRIVE.to_owned(), spec.key.clone(), target, false));
            }
        }
    }
    if !made.is_empty() {
        let written = plugins::with_db(inner, |db| {
            for orphan in &released {
                db.remove_binding(&orphan.plugin, &orphan.kind, &orphan.key)?;
            }
            for (plugin, kind, key, target, adopted) in &made {
                db.set_binding(plugin, kind, key, target, *adopted)?;
            }
            db.bindings()
        });
        match written {
            Ok(now) => bindings = now,
            Err(e) => tracing::error!(error = %e, "cannot write the plugin bindings"),
        }
        for orphan in &released {
            tracing::info!(plugin = %orphan.plugin, key = %orphan.key, target = %orphan.target, "released an orphaned binding: another key took its inbox");
        }
        for (plugin, kind, key, target, adopted) in &made {
            tracing::info!(%plugin, %kind, %key, %target, adopted, "bound a plugin key");
        }
    }
    publish_inbox_map(inner, plugins, &bindings);
    plugins::set_piece_problems(inner, PIECE_PREFIX, problems);
    bindings
}

/// Hands the poller the inbox each loading plugin's keys point at. A key its plugin no longer declares resolves to nothing.
fn publish_inbox_map(inner: &Arc<Inner>, plugins: &[Bindable], bindings: &[Binding]) {
    let mut map: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for binding in bindings.iter().filter(|binding| binding.kind == INBOX) {
        let declared = plugins.iter().any(|plugin| plugin.name == binding.plugin && plugin.provides.inbox(&binding.key).is_some());
        if declared {
            map.entry(binding.plugin.clone()).or_default().insert(binding.key.clone(), binding.target.clone());
        }
    }
    let changed = inner.state().inbox.set_bound(map);
    if changed {
        crate::inbox::wake(inner);
    }
}

/// The folder of a plugin's own state on this machine: `<data_home>/plugin-state/<plugin>`.
pub(crate) fn state_folder(inner: &Inner, plugin: &str) -> PathBuf {
    inner.options.paths.data_home.join("plugin-state").join(plugin)
}

/// The folders that put a plugin's `bin` entries on PATH. On Unix that is one folder of links, `<data_home>/plugin-bin/<plugin>/`,
/// brought in step with the list each time a process of the plugin starts, so a file next to a listed one stays off PATH. Windows
/// has no links an ordinary user may make, so there it is the entries' own folders.
fn bin_dirs(inner: &Inner, plugin: &Bindable) -> Vec<PathBuf> {
    let links = inner.options.paths.data_home.join("plugin-bin").join(&plugin.name);
    if plugin.provides.bin.is_empty() {
        let _ = std::fs::remove_dir_all(&links);
        return Vec::new();
    }
    if cfg!(windows) {
        let mut dirs: Vec<PathBuf> = plugin.provides.bin.iter().filter_map(|entry| plugin.folder.join(entry).parent().map(PathBuf::from)).collect();
        dirs.dedup();
        return dirs;
    }
    if let Err(e) = sync_links(&links, &plugin.folder, &plugin.provides.bin) {
        tracing::warn!(error = %e, plugin = %plugin.name, "cannot link the plugin's bin entries");
    }
    vec![links]
}

#[cfg(unix)]
fn sync_links(links: &std::path::Path, folder: &std::path::Path, entries: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(links)?;
    let wanted: BTreeMap<String, PathBuf> = entries.iter().map(|entry| (entry.rsplit('/').next().unwrap_or(entry).to_owned(), folder.join(entry))).collect();
    for existing in std::fs::read_dir(links)?.flatten() {
        let name = existing.file_name().to_string_lossy().into_owned();
        let keep = wanted.get(&name).is_some_and(|target| std::fs::read_link(existing.path()).is_ok_and(|held| &held == target));
        if !keep {
            std::fs::remove_file(existing.path())?;
        }
    }
    for (name, target) in &wanted {
        let link = links.join(name);
        if std::fs::symlink_metadata(&link).is_err() {
            std::os::unix::fs::symlink(target, &link)?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn sync_links(_: &std::path::Path, _: &std::path::Path, _: &[String]) -> std::io::Result<()> {
    Ok(())
}

/// `PATH` with `dirs` in front of the daemon's own, which the app set from the person's login shell.
fn path_env(dirs: &[PathBuf]) -> Option<(String, String)> {
    if dirs.is_empty() {
        return None;
    }
    let current = std::env::var_os("PATH").unwrap_or_default();
    let joined = std::env::join_paths(dirs.iter().cloned().chain(std::env::split_paths(&current))).ok()?;
    Some(("PATH".to_owned(), joined.to_string_lossy().into_owned()))
}

/// `alerts` is `ALERTS`, as env names take it.
fn env_key(key: &str) -> String {
    key.to_ascii_uppercase()
}

fn input_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// What a process of a plugin gets on this machine: `KTRLR_PLUGIN_PATH`, `KTRLR_PLUGIN_STATE`, `KTRLR_INBOX_<KEY>` (the bound inbox's
/// id), `KTRLR_DRIVE_<KEY>` (the bound folder), `KTRLR_INPUT_<KEY>` for each non-secret input that has a value here or a default, and
/// `KTRLR_INPUT_<KEY>` for each declared secret stored on this machine. Answers the plugin's folder beside, None for a plugin that does
/// not load. The result holds secret values: it goes to a process's env and nowhere else.
pub(crate) fn process_env(inner: &Inner, plugin: &str) -> Option<(Vec<(String, String)>, PathBuf)> {
    let found = plugins::bindable(inner).into_iter().find(|candidate| candidate.name == plugin)?;
    let state = state_folder(inner, plugin);
    if let Err(e) = std::fs::create_dir_all(&state) {
        tracing::warn!(error = %e, %plugin, "cannot make the plugin's state folder");
    }
    let mut env = vec![("KTRLR_PLUGIN_PATH".to_owned(), found.folder.to_string_lossy().into_owned()), ("KTRLR_PLUGIN_STATE".to_owned(), state.to_string_lossy().into_owned())];
    let bindings = plugins::with_db(inner, |db| db.bindings()).unwrap_or_default();
    for binding in bindings.iter().filter(|binding| binding.plugin == plugin) {
        match binding.kind.as_str() {
            INBOX if found.provides.inbox(&binding.key).is_some() => env.push((format!("KTRLR_INBOX_{}", env_key(&binding.key)), binding.target.clone())),
            DRIVE if found.provides.drive(&binding.key).is_some() => env.push((format!("KTRLR_DRIVE_{}", env_key(&binding.key)), drive_folder(inner, &binding.target).to_string_lossy().into_owned())),
            _ => {}
        }
    }
    env.extend(path_env(&bin_dirs(inner, &found)));
    let values = plugins::input_values(inner, plugin);
    for input in found.provides.inputs.values().filter(|input| input.kind != ::plugins::InputType::Secret) {
        let value = values.get(&input.key).filter(|value| input.check(value).is_ok()).or(input.default.as_ref());
        if let Some(value) = value {
            env.push((::plugins::secrets::env_name(&input.key), input_text(value)));
        }
    }
    env.extend(secret_env(inner, &found));
    Some((env, found.folder))
}

/// The stored secrets of the plugin's declared secret inputs. A value stored under a key the plugin no longer declares stays out.
fn secret_env(inner: &Inner, plugin: &Bindable) -> Vec<(String, String)> {
    let declared: Vec<String> = plugin.provides.inputs.values().filter(|input| input.kind == InputType::Secret).map(|input| ::plugins::secrets::env_name(&input.key)).collect();
    if declared.is_empty() {
        return Vec::new();
    }
    match ::plugins::secrets::Secrets::new(&inner.options.paths.data_home).env(&plugin.name) {
        Ok(env) => env.into_iter().filter(|(name, _)| declared.contains(name)).collect(),
        Err(e) => {
            tracing::warn!(error = %e, plugin = %plugin.name, "cannot read the plugin's secrets; its processes start without them");
            Vec::new()
        }
    }
}

// ---- Ops ----------------------------------------------------------------------------------------------------------------------

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a plugin op to its machine"));
    }
    Ok(())
}

fn not_found(plugin: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no plugin {plugin:?} that loads on this machine; nothing changed")).hint("ktrl plugin list shows the plugins and their problems")
}

fn find_plugin(inner: &Inner, plugin: &str) -> Result<Bindable, RpcError> {
    plugins::bindable(inner).into_iter().find(|candidate| candidate.name == plugin).ok_or_else(|| not_found(plugin))
}

fn binding_row(inner: &Inner, plugin: &Bindable, kind: &str, key: &str, bindings: &[Binding], inboxes: &[::inbox::InboxRecord]) -> BindingRow {
    let bound = bindings.iter().find(|binding| binding.plugin == plugin.name && binding.kind == kind && binding.key == key);
    let label = bound.and_then(|binding| match kind {
        INBOX => inboxes.iter().find(|inbox| inbox.id == binding.target).map(|inbox| inbox.title.clone()),
        _ => Some(drive_folder(inner, &binding.target).to_string_lossy().into_owned()),
    });
    let problem = plugins::piece_problem(inner, &plugin.name, &piece(kind, key)).or_else(|| (bound.is_none() && !plugin.enabled).then(|| format!("plugin {} is disabled on this machine, so the key is not bound here", plugin.name)));
    BindingRow {
        machine: LOCAL.to_owned(),
        plugin: plugin.name.clone(),
        binding: format!("{kind}.{key}"),
        target: bound.map(|binding| binding.target.clone()),
        label,
        adopted: bound.is_some_and(|binding| binding.adopted),
        problem,
        orphaned: false,
    }
}

fn orphan_row(inner: &Inner, binding: &Binding, declared: &Declared, inboxes: &[::inbox::InboxRecord]) -> BindingRow {
    let label = match binding.kind.as_str() {
        INBOX => inboxes.iter().find(|inbox| inbox.id == binding.target).map(|inbox| inbox.title.clone()),
        _ => Some(drive_folder(inner, &binding.target).to_string_lossy().into_owned()),
    };
    let why = if declared.loading.iter().any(|plugin| plugin.name == binding.plugin) {
        format!("plugin {} no longer declares {}.{}", binding.plugin, binding.kind, binding.key)
    } else {
        format!("plugin {} is no longer in any collection of this machine", binding.plugin)
    };
    let what = if binding.kind == INBOX { "its inbox is free for another key" } else { "its folder stays" };
    BindingRow {
        machine: LOCAL.to_owned(),
        plugin: binding.plugin.clone(),
        binding: format!("{}.{}", binding.kind, binding.key),
        target: Some(binding.target.clone()),
        label,
        adopted: binding.adopted,
        problem: Some(format!("{why}; {what}: release the binding with ktrl plugin binding unset {} {}.{}", binding.plugin, binding.kind, binding.key)),
        orphaned: true,
    }
}

fn binding_rows(inner: &Inner, wanted: Option<&str>) -> Vec<BindingRow> {
    let bindings = plugins::with_db(inner, |db| db.bindings()).unwrap_or_default();
    let inboxes = crate::inbox::inboxes_and_folders(&inner.state()).map(|(inboxes, _)| inboxes).unwrap_or_default();
    let declared = Declared::of(inner);
    let mut rows = Vec::new();
    for plugin in declared.loading.iter().filter(|plugin| wanted.is_none_or(|name| name == plugin.name)) {
        rows.extend(plugin.provides.inboxes.iter().map(|spec| binding_row(inner, plugin, INBOX, &spec.key, &bindings, &inboxes)));
        rows.extend(plugin.provides.drive.iter().map(|spec| binding_row(inner, plugin, DRIVE, &spec.key, &bindings, &inboxes)));
    }
    rows.extend(bindings.iter().filter(|binding| wanted.is_none_or(|name| name == binding.plugin) && declared.orphaned(binding)).map(|binding| orphan_row(inner, binding, &declared, &inboxes)));
    rows.sort_by(|a, b| (&a.plugin, &a.binding).cmp(&(&b.plugin, &b.binding)));
    rows
}

fn list_bindings(inner: &Arc<Inner>, input: &BindingListIn) -> Result<BindingListOut, RpcError> {
    if let Some(machine) = input.machine.as_deref() {
        this_machine(machine)?;
    }
    Ok(BindingListOut { bindings: binding_rows(inner, input.plugin.as_deref()), machines: Vec::new() })
}

fn set_binding(inner: &Arc<Inner>, input: &BindingSetIn) -> Result<BindingRow, RpcError> {
    this_machine(&input.machine)?;
    let name = input.plugin.trim();
    let key = input.binding.trim().trim_start_matches("inbox.");
    let plugin = find_plugin(inner, name)?;
    let spec = plugin.provides.inbox(key).cloned().ok_or_else(|| {
        let declared: Vec<String> = plugin.provides.inboxes.iter().map(|inbox| format!("inbox.{}", inbox.key)).collect();
        RpcError::new(ErrorKind::Invalid, format!("plugin {name:?} declares no inbox {key:?}; it has {}; nothing changed", if declared.is_empty() { "none".to_owned() } else { declared.join(", ") }))
            .hint("declare it in the plugin's plugin.yaml: inboxes: [{ key, title, folder }]")
    })?;
    {
        let _turn = lock(&inner.plugins.binding_turn);
        let bindings = plugins::with_db(inner, |db| db.bindings()).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot read plugins.db: {e}")))?;
        let declared = Declared::of(inner);
        let mut released: Vec<&Binding> = Vec::new();
        let (target, adopted) = match input.to.as_deref().map(|to| to.trim().rsplit_once('/').map_or(to.trim(), |(_, id)| id).to_owned()) {
            Some(to) => {
                if !inner.state().inbox.has_inbox(&to) {
                    return Err(RpcError::new(ErrorKind::NotFound, format!("no inbox {to:?} on this machine; nothing changed")).hint("inbox.list shows the inboxes"));
                }
                let others = bindings.iter().filter(|binding| binding.kind == INBOX && binding.target == to && !(binding.plugin == name && binding.key == key));
                let (orphans, holders): (Vec<&Binding>, Vec<&Binding>) = others.partition(|binding| declared.orphaned(binding));
                released = orphans;
                if let Some(holder) = holders.first() {
                    return Err(RpcError::new(ErrorKind::Conflict, format!("inbox {to} is bound to inbox.{} of plugin {}; nothing changed", holder.key, holder.plugin)).hint("an inbox takes one key: bind the other key elsewhere first"));
                }
                (to, true)
            }
            None => (crate::inbox::make_inbox(&mut inner.state(), &spec.title, spec.folder.as_deref()).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot make the inbox: {e}; nothing changed")))?, false),
        };
        plugins::with_db(inner, |db| {
            for orphan in &released {
                db.remove_binding(&orphan.plugin, &orphan.kind, &orphan.key)?;
            }
            db.set_binding(name, INBOX, key, &target, adopted)
        })
        .map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot write plugins.db: {e}")))?;
    }
    reconcile(inner);
    binding_rows(inner, Some(name)).into_iter().find(|row| row.binding == format!("inbox.{key}")).ok_or_else(|| not_found(name))
}

fn unset_binding(inner: &Arc<Inner>, input: &BindingUnsetIn) -> Result<BindingRow, RpcError> {
    this_machine(&input.machine)?;
    let name = input.plugin.trim();
    let Some((kind, key)) = input.binding.trim().split_once('.') else { return Err(RpcError::new(ErrorKind::Invalid, "use inbox.<key> or drive.<key>; nothing changed")) };
    let row = {
        let _turn = lock(&inner.plugins.binding_turn);
        let bindings = plugins::with_db(inner, |db| db.bindings()).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot read plugins.db: {e}")))?;
        let binding = bindings
            .iter()
            .find(|binding| binding.plugin == name && binding.kind == kind && binding.key == key)
            .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("plugin {name:?} has no binding {kind}.{key} on this machine; nothing changed")).hint("ktrl plugin binding list shows the bindings"))?;
        let declared = Declared::of(inner);
        if !declared.orphaned(binding) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("plugin {name:?} still declares {kind}.{key}, so this machine would bind it again at once; nothing changed"))
                .hint(format!("point it at another inbox with ktrl plugin binding set {name} inbox.{key} --to <inbox>, or drop the key from plugin.yaml first")));
        }
        let inboxes = crate::inbox::inboxes_and_folders(&inner.state()).map(|(inboxes, _)| inboxes).unwrap_or_default();
        let row = orphan_row(inner, binding, &declared, &inboxes);
        plugins::with_db(inner, |db| db.remove_binding(name, kind, key)).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot write plugins.db: {e}")))?;
        tracing::info!(plugin = %name, %kind, %key, target = %binding.target, "released an orphaned binding");
        row
    };
    reconcile(inner);
    Ok(BindingRow { problem: None, ..row })
}

fn input_rows(inner: &Inner, wanted: Option<&str>) -> Vec<InputRow> {
    let secrets = ::plugins::secrets::Secrets::new(&inner.options.paths.data_home);
    let mut rows = Vec::new();
    for plugin in plugins::bindable(inner).iter().filter(|plugin| wanted.is_none_or(|name| name == plugin.name)) {
        let values = plugins::input_values(inner, &plugin.name);
        let stored = secrets.names(&plugin.name).unwrap_or_default();
        for input in plugin.provides.inputs.values() {
            let secret = input.kind == InputType::Secret;
            let value = if secret { Value::Null } else { values.get(&input.key).cloned().unwrap_or(Value::Null) };
            let unused = if value.is_null() { None } else { input.check(&value).err() };
            let set = if secret { stored.contains(&input.key) } else { (!value.is_null() && unused.is_none()) || input.default.is_some() };
            rows.push(InputRow {
                machine: LOCAL.to_owned(),
                plugin: plugin.name.clone(),
                key: input.key.clone(),
                kind: input.kind.name().to_owned(),
                title: input.title.clone(),
                about: input.about.clone(),
                default: input.default.clone().unwrap_or(Value::Null),
                options: input.options.clone(),
                min: input.min,
                max: input.max,
                value,
                unused,
                set,
                env: ::plugins::secrets::env_name(&input.key),
            });
        }
    }
    rows
}

fn list_inputs(inner: &Arc<Inner>, input: &InputListIn) -> Result<InputListOut, RpcError> {
    if let Some(machine) = input.machine.as_deref() {
        this_machine(machine)?;
    }
    Ok(InputListOut { inputs: input_rows(inner, input.plugin.as_deref()), machines: Vec::new() })
}

/// The value as the input's type takes it: the command line reads `15` as a number, which a string input takes as text.
fn typed(kind: InputType, value: Value) -> Result<Value, String> {
    match (kind, value) {
        (InputType::String | InputType::Cron, Value::Number(n)) => Ok(Value::String(n.to_string())),
        (InputType::String | InputType::Cron, Value::Bool(b)) => Ok(Value::String(b.to_string())),
        (InputType::Cron, Value::String(text)) => ktrlr_kernel::cron::Cron::parse(text.trim()).map(|_| Value::String(text.trim().to_owned())).map_err(|e| format!("not a cron expression: {e}")),
        (InputType::Number, Value::String(text)) => text.trim().parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).ok_or_else(|| format!("{text:?} is not a number")),
        (InputType::Bool, Value::String(text)) => match text.trim() {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(format!("{text:?} is not true or false")),
        },
        (kind, value) if kind.accepts(&value) => Ok(value),
        (kind, value) => Err(format!("{value} is not a {}", kind.name())),
    }
}

fn set_input(inner: &Arc<Inner>, input: &InputSetIn) -> Result<InputRow, RpcError> {
    this_machine(&input.machine)?;
    let (name, key) = (input.plugin.trim(), input.key.trim());
    let plugin = find_plugin(inner, name)?;
    let declared = plugin.provides.inputs.get(key).ok_or_else(|| {
        let keys: Vec<&str> = plugin.provides.inputs.keys().map(String::as_str).collect();
        RpcError::new(ErrorKind::Invalid, format!("plugin {name:?} has no input {key:?}; it has {}; nothing changed", if keys.is_empty() { "none".to_owned() } else { keys.join(", ") })).hint("plugin_input.list shows the inputs")
    })?;
    if declared.kind == InputType::Secret {
        return Err(RpcError::new(ErrorKind::Invalid, format!("input {key:?} of plugin {name:?} is a secret; nothing changed")).hint("the person sets it: ktrl plugin secret set <plugin> <key> reads the value from stdin"));
    }
    let value = input.value.clone().map(|value| typed(declared.kind, value).and_then(|value| declared.check(&value).map(|()| value))).transpose().map_err(|e| RpcError::new(ErrorKind::Invalid, format!("input {key:?}: {e}; nothing changed")))?;
    plugins::write_input(inner, name, key, value)?;
    plugins::reload(inner);
    input_rows(inner, Some(name)).into_iter().find(|row| row.key == key).ok_or_else(|| not_found(name))
}

pub fn handlers(router: &mut Router) {
    router.bind_free::<PluginBindingList>(|inner, _, input| list_bindings(inner, &input));
    router.bind_free::<PluginBindingSet>(|inner, _, input| set_binding(inner, &input));
    router.bind_free::<PluginBindingUnset>(|inner, _, input| unset_binding(inner, &input));
    router.bind_free::<PluginInputList>(|inner, _, input| list_inputs(inner, &input));
    router.bind_free::<PluginInputSet>(|inner, _, input| set_input(inner, &input));
}

/// What a chat of a workspace gets beside its own env: its plugin's env (`process_env`) and `KTRLR_WORKSPACE_PATH`, the folder it
/// runs in, which a plugin's MCP server definitions refer to instead of a path. A session that is no workspace's chat gets nothing.
pub(crate) fn session_env(inner: &Inner, session: &sessions::Session) -> Vec<(String, String)> {
    let Some(key) = session.workspace.as_deref() else { return Vec::new() };
    let owner = plugins::workspace_owner(inner, key);
    let mut env = owner.as_deref().and_then(|plugin| process_env(inner, plugin)).map(|(env, _)| env).unwrap_or_default();
    env.push(("KTRLR_WORKSPACE_PATH".to_owned(), session.path.clone()));
    // A workspace that takes another plugin's skill gets that plugin's commands too: the skill is how the agent learns to run them.
    let others = crate::agent_workspaces::skill_plugins(inner, key);
    if !others.is_empty() {
        let loaded = plugins::bindable(inner);
        let mut dirs = Vec::new();
        for name in owner.iter().chain(&others) {
            if let Some(plugin) = loaded.iter().find(|plugin| &plugin.name == name && plugin.enabled) {
                dirs.extend(bin_dirs(inner, plugin).into_iter().filter(|dir| !dirs.contains(dir)).collect::<Vec<_>>());
            }
        }
        if let Some(path) = path_env(&dirs) {
            env.retain(|(name, _)| name != "PATH");
            env.push(path);
        }
    }
    env
}

/// The prefix of a chat node's reference to a workspace of its own plugin.
const WORKSPACE_REF: &str = "$workspace.";

/// A chat node's `workspace` as a key: `$workspace.<name>` is `<plugin>:<name>` of the workflow's plugin (bare for the default plugin).
pub(crate) fn workspace_key(inner: &Inner, plugin: Option<&str>, workspace: &str) -> Result<String, String> {
    let Some(name) = workspace.strip_prefix(WORKSPACE_REF) else { return Ok(workspace.to_owned()) };
    let Some(plugin) = plugin else { return Err(format!("{workspace} needs the workflow to belong to a plugin")) };
    if plugins::default_plugin(inner).as_deref() == Some(plugin) { Ok(name.to_owned()) } else { Ok(format!("{plugin}:{name}")) }
}

/// One `{{inputs.<key>}}`, `{{inbox.<key>}}` or `{{drive.<key>}}` of a prompt, as this machine fills it in.
fn prompt_ref(inner: &Inner, plugin: &Bindable, kind: &str, key: &str, here: bool) -> Result<String, String> {
    match kind {
        "inputs" => {
            let input = plugin.provides.inputs.get(key).ok_or_else(|| format!("plugin {} has no input {key}", plugin.name))?;
            if input.kind == InputType::Secret {
                return Err(format!("{{{{inputs.{key}}}}} is a secret, and a secret never goes into a prompt: the chat has it as ${}", ::plugins::secrets::env_name(key)));
            }
            let values = plugins::input_values(inner, &plugin.name);
            values.get(key).filter(|value| input.check(value).is_ok()).or(input.default.as_ref()).map(input_text).ok_or_else(|| format!("input {key} of plugin {} has no value on this machine: ktrl plugin input set {} {key} <value>", plugin.name, plugin.name))
        }
        "inbox" | "drive" if !here => Err(format!("{{{{{kind}.{key}}}}} names an inbox or folder of this machine, and the chat runs on another: use ${} there, which that machine binds", if kind == "inbox" { format!("KTRLR_INBOX_{}", env_key(key)) } else { format!("KTRLR_DRIVE_{}", env_key(key)) })),
        "inbox" | "drive" => {
            let kind_name = if kind == "inbox" { INBOX } else { DRIVE };
            let bindings = plugins::with_db(inner, |db| db.bindings()).unwrap_or_default();
            let bound = bindings.iter().find(|binding| binding.plugin == plugin.name && binding.kind == kind_name && binding.key == key).ok_or_else(|| format!("plugin {} binds no {kind_name} {key} on this machine", plugin.name))?;
            Ok(if kind == "inbox" { bound.target.clone() } else { drive_folder(inner, &bound.target).to_string_lossy().into_owned() })
        }
        _ => unreachable!("only the three kinds reach here"),
    }
}

/// Fills in the plugin references of a start node's prompt: `{{inputs.<key>}}` (never a secret), and on the machine that binds them
/// `{{inbox.<key>}}` (the inbox id) and `{{drive.<key>}}` (the folder). Every other `{{...}}` stays for the message template.
pub(crate) fn render_refs(inner: &Inner, plugin: Option<&str>, text: &str, here: bool) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    let mut found: Option<Bindable> = None;
    while let Some(open) = rest.find("{{") {
        let Some(close) = rest[open + 2..].find("}}") else { break };
        let inside = rest[open + 2..open + 2 + close].trim();
        let reference = inside.split_once('.').filter(|(kind, key)| matches!(*kind, "inputs" | "inbox" | "drive") && !key.is_empty());
        out.push_str(&rest[..open]);
        match reference {
            Some((kind, key)) => {
                let Some(name) = plugin else { return Err(format!("{{{{{inside}}}}} needs the workflow to belong to a plugin")) };
                if found.is_none() {
                    found = Some(plugins::bindable(inner).into_iter().find(|candidate| candidate.name == name).ok_or_else(|| format!("plugin {name} does not load on this machine"))?);
                }
                out.push_str(&prompt_ref(inner, found.as_ref().expect("set above"), kind, key, here)?);
            }
            None => out.push_str(&rest[open..open + 2 + close + 2]),
        }
        rest = &rest[open + 2 + close + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The plugin's declared inputs and this machine's values of them, as text that changes when either does.
pub(crate) fn input_signature(inner: &Inner, plugin: &str) -> String {
    let declared = plugins::bindable(inner).into_iter().find(|candidate| candidate.name == plugin).map(|found| found.provides.inputs);
    format!("{declared:?}{:?}", plugins::input_values(inner, plugin))
}

/// Fills in each cron node whose schedule is `$inputs.<key>` with this machine's value of that input, or its default. A schedule that
/// has no value here, or does not parse, refuses the workflow with the reason, like any other error in it.
pub(crate) fn fill_inputs(inner: &Inner, plugin: Option<&str>, mut workflow: ::inbox::workflow::Workflow) -> Result<::inbox::workflow::Workflow, String> {
    use ::inbox::workflow::{NodeKind, Source};
    let wanted = workflow.nodes.iter().any(|node| matches!(&node.kind, NodeKind::Source(Source::Cron(cron)) if cron.input().is_some()));
    if !wanted {
        return Ok(workflow);
    }
    let Some(name) = plugin else { return Err("$inputs.<key> needs the workflow to belong to a plugin".to_owned()) };
    let found = plugins::bindable(inner).into_iter().find(|candidate| candidate.name == name).ok_or_else(|| format!("plugin {name} does not load on this machine"))?;
    let values = plugins::input_values(inner, name);
    for node in &mut workflow.nodes {
        let NodeKind::Source(Source::Cron(cron)) = &mut node.kind else { continue };
        let Some(key) = cron.input().map(str::to_owned) else { continue };
        let input = found.provides.inputs.get(&key).ok_or_else(|| format!("node {:?}: plugin {name} has no input {key}", node.id))?;
        if !matches!(input.kind, InputType::Cron | InputType::String) {
            return Err(format!("node {:?}: input {key} is a {}, not a cron expression", node.id, input.kind.name()));
        }
        let value = values.get(&key).filter(|value| value.is_string()).or(input.default.as_ref()).and_then(Value::as_str).ok_or_else(|| format!("node {:?}: input {key} has no value on this machine: ktrl plugin input set {name} {key} \"<cron>\"", node.id))?;
        cron.cron = Some(ktrlr_kernel::cron::Cron::parse(value.trim()).map_err(|e| format!("node {:?}: input {key} {value:?} is not a cron expression: {e}", node.id))?);
    }
    Ok(workflow)
}
