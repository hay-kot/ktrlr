//! Bindings: what the inbox and Drive keys of each plugin's `plugin.yaml` mean on this machine (plugin design doc, "Bindings, inputs and
//! secrets"; review B2). A plugin's files name `$inbox.<key>`; each machine keeps its own key-to-inbox map in `plugins.db`, so nothing
//! per machine is ever written into a plugin folder that two machines share.
//!
//! A pass runs after every plugin reload. Each key of an enabled plugin that has no binding yet takes over the person's inbox with the
//! same title in a folder of the declared name (top level when none) when exactly one such inbox is free, so a workflow that moves into
//! a plugin keeps its items and unread marks; else the pass makes the inbox. A Drive key makes its folder under `drive.root`. A key whose
//! inbox was deleted stays bound and shows a problem until `plugin_binding.set` points it elsewhere: making a new one silently would
//! hide that the old items are gone.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use ::plugins::{DriveSpec, InboxSpec};

use crate::plugin_db::Binding;
use crate::plugins::{self, Bindable};
use crate::{Inner, lock};

pub(crate) const INBOX: &str = "inbox";
pub(crate) const DRIVE: &str = "drive";
/// The piece a binding problem names on its plugin: `binding:inbox.alerts`.
const PIECE_PREFIX: &str = "binding:";

fn piece(kind: &str, key: &str) -> String {
    format!("{PIECE_PREFIX}{kind}.{key}")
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
    let plugins = plugins::bindable(inner);
    let mut bindings = plugins::with_db(inner, |db| db.bindings()).unwrap_or_else(|e| {
        tracing::error!(error = %e, "cannot read the plugin bindings");
        Vec::new()
    });
    let mut problems: Vec<(String, String, String)> = Vec::new();
    let mut made: Vec<(String, String, String, String, bool)> = Vec::new();
    {
        let mut state = inner.state();
        let (inboxes, folders) = match crate::inbox::inboxes_and_folders(&state) {
            Ok(found) => found,
            Err(e) => {
                tracing::error!(error = %e, "cannot read the inboxes for the plugin bindings");
                return bindings;
            }
        };
        let mut taken: BTreeSet<String> = bindings.iter().filter(|binding| binding.kind == INBOX).map(|binding| binding.target.clone()).collect();
        for plugin in &plugins {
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
            for (plugin, kind, key, target, adopted) in &made {
                db.set_binding(plugin, kind, key, target, *adopted)?;
            }
            db.bindings()
        });
        match written {
            Ok(now) => bindings = now,
            Err(e) => tracing::error!(error = %e, "cannot write the plugin bindings"),
        }
        for (plugin, kind, key, target, adopted) in &made {
            tracing::info!(%plugin, %kind, %key, %target, adopted, "bound a plugin key");
        }
    }
    publish_inbox_map(inner, &plugins, &bindings);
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

/// `alerts` is `ALERTS`, as env names take it.
fn env_key(key: &str) -> String {
    key.to_ascii_uppercase()
}

fn input_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// What a process of a plugin gets on this machine: `KTRLR_PLUGIN_PATH`, `KTRLR_PLUGIN_STATE`, `KTRLR_INBOX_<KEY>` (the bound inbox's
/// id), `KTRLR_DRIVE_<KEY>` (the bound folder), and `KTRLR_INPUT_<KEY>` for each non-secret input that has a value here or a default.
/// Answers the plugin's folder beside, None for a plugin that does not load.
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
    let values = plugins::input_values(inner, plugin);
    for input in found.provides.inputs.values().filter(|input| input.kind != ::plugins::InputType::Secret) {
        let value = values.get(&input.key).filter(|value| input.kind.accepts(value)).or(input.default.as_ref());
        if let Some(value) = value {
            env.push((::plugins::secrets::env_name(&input.key), input_text(value)));
        }
    }
    Some((env, found.folder))
}
