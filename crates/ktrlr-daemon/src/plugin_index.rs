//! `plugin.add` and `plugin.new`: the ops that write entries into this machine's own collection index (`ktrlr-plugins.yaml`), and
//! the removal of an outside-path entry when its workspace is deleted. A plugin made through this machine's ops is switched on here.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ::plugins::edit::{self, NewEntry, Place};
use ::plugins::index::{self, BUILT_IN, SCRATCH, valid_name};
use ::plugins::{INDEX_FILE, Registry};
use ktrlr_ops::agent::plugins::{PluginAdd, PluginAddIn, PluginNew, PluginNewIn, PluginRow};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::paths::expand_home;
use crate::plugins::{refuse_agent, reload, row_of, with_registry, write_switch};
use crate::{Caller, Inner, Router, config, lock};

/// Makes two edits of the index run one after the other, so neither loses the other's entry.
static EDITING: Mutex<()> = Mutex::new(());

pub fn plugin_index_handlers(router: &mut Router) {
    router.bind_free::<PluginAdd>(|inner, caller, input| add(inner, caller, &input));
    router.bind_free::<PluginNew>(|inner, _caller, input| new(inner, &input));
}

fn invalid(message: String) -> RpcError {
    RpcError::new(ErrorKind::Invalid, format!("{message}; nothing changed"))
}

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine == LOCAL {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a plugin op to its machine"))
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

pub(crate) fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The person's own collection: the first of `plugins.collections`, when its index reads.
pub(crate) fn own_collection(registry: &Registry) -> Result<PathBuf, RpcError> {
    let first = registry.collections.first().ok_or_else(|| invalid("this machine lists no plugin collection".into()))?;
    if !first.path.join(INDEX_FILE).is_file() {
        return Err(invalid(format!("the collection {} has no {INDEX_FILE}", first.path.display())));
    }
    Ok(first.path.clone())
}

/// Checks that `name` can be a new plugin's id on this machine.
fn usable_name(registry: &Registry, name: &str) -> Result<(), RpcError> {
    if !valid_name(name) {
        return Err(invalid(format!("{name:?} is not a plugin id: use lowercase letters, digits and single '-'")));
    }
    if name == BUILT_IN || name == SCRATCH || registry.collections.iter().any(|c| c.default.as_deref() == Some(name)) {
        return Err(invalid(format!("{name:?} is reserved")));
    }
    if let Some(holder) = registry.plugins.iter().find(|plugin| plugin.name == name) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("plugin id {name:?} is taken by collection {}; nothing changed", holder.collection)).hint("pass another name"));
    }
    Ok(())
}

/// Rewrites the index of `collection` with `change`, and keeps the old file when the result does not read.
pub(crate) fn edit_index(collection: &Path, change: impl FnOnce(&str) -> Result<String, String>) -> Result<(), RpcError> {
    let _one_edit = lock(&EDITING);
    let _writing = config::writing();
    let path = collection.join(INDEX_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| invalid(format!("cannot read {}: {e}", path.display())))?;
    let written = change(&text).map_err(|e| invalid(format!("{}: {e}", path.display())))?;
    index::parse(&written, &home()).map_err(|e| RpcError::new(ErrorKind::Internal, format!("the edited {INDEX_FILE} would not read ({e}); nothing changed")))?;
    let staged = collection.join(format!(".{INDEX_FILE}.tmp"));
    std::fs::write(&staged, written).and_then(|()| std::fs::rename(&staged, &path)).map_err(|e| invalid(format!("cannot write {}: {e}", path.display())))
}

/// A path as the index shows it: under the home folder as `~/...`, so the entry reads the same on another Mac of the person's.
pub(crate) fn written_path(path: &Path) -> String {
    let home = home();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// The name of the workspace at the folder's top, for the entry's description.
pub(crate) fn top_workspace_name(dir: &Path) -> Option<String> {
    let manifest = ::workspaces::manifest::load_workspace(&dir.join(::workspaces::store::MANIFEST_FILE)).ok()?;
    (!manifest.name.trim().is_empty()).then(|| manifest.name.trim().to_owned())
}

/// Lists `dir` as a plugin of the own collection and switches it on. The caller has already refused agents and other machines.
pub(crate) fn add_outside(inner: &Arc<Inner>, dir: &Path, name: Option<&str>, description: Option<&str>) -> Result<String, RpcError> {
    if !dir.is_absolute() {
        return Err(invalid(format!("{} is not an absolute path on this machine", dir.display())).hint("write the whole path or start it with ~"));
    }
    if !dir.is_dir() {
        return Err(invalid(format!("{} is not a folder on this machine", dir.display())));
    }
    let dir = canonical(dir);
    let registry = with_registry(inner, Clone::clone);
    let collection = own_collection(&registry)?;
    if let Some(inside) = registry.collections.iter().find(|c| dir.starts_with(canonical(&c.path))) {
        return Err(invalid(format!("{} is inside the collection {}: list it with folder instead", dir.display(), inside.name)));
    }
    if let Some(listed) = registry.plugins.iter().find(|plugin| !plugin.folder.as_os_str().is_empty() && canonical(&plugin.folder) == dir) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{} is already the plugin {}; nothing changed", dir.display(), listed.name)));
    }
    let name = match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => name.to_owned(),
        None => {
            let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !valid_name(&folder) {
                return Err(invalid(format!("the folder name {folder:?} is not a plugin id")).hint("pass name: lowercase letters, digits and single '-'"));
            }
            folder
        }
    };
    usable_name(&registry, &name)?;
    let description = description.map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned).or_else(|| top_workspace_name(&dir)).unwrap_or_else(|| format!("The folder {}.", written_path(&dir)));
    let entry = NewEntry { name: name.clone(), place: Place::Path(written_path(&dir)), description };
    edit_index(&collection, |text| edit::append_entry(text, &entry))?;
    switch_on(inner, &name)?;
    Ok(name)
}

fn switch_on(inner: &Arc<Inner>, name: &str) -> Result<(), RpcError> {
    let switched = write_switch(inner, name, true);
    reload(inner);
    switched.map_err(|e| e.hint(format!("the plugin is listed but not switched on: ktrl plugin enable {name}")))
}

fn add(inner: &Arc<Inner>, caller: Option<&Caller>, input: &PluginAddIn) -> Result<PluginRow, RpcError> {
    refuse_agent(caller)?;
    this_machine(&input.machine)?;
    let name = add_outside(inner, &expand_home(input.path.trim()), input.name.as_deref(), input.description.as_deref())?;
    row_of(inner, &name)
}

/// Open to agents, unlike plugin.add: it only makes an empty folder inside the machine's own collection, which an agent could write
/// by hand anyway, and lists no folder from elsewhere on the disk.
fn new(inner: &Arc<Inner>, input: &PluginNewIn) -> Result<PluginRow, RpcError> {
    this_machine(&input.machine)?;
    let name = input.name.trim().to_owned();
    let registry = with_registry(inner, Clone::clone);
    let collection = own_collection(&registry)?;
    usable_name(&registry, &name)?;
    let folder = collection.join(&name);
    if folder.exists() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{} exists; nothing changed", folder.display())).hint("list it with plugin.add, or pick another name"));
    }
    std::fs::create_dir_all(folder.join(::workspaces::store::PLUGIN_WORKSPACES)).map_err(|e| invalid(format!("cannot create {}: {e}", folder.display())))?;
    let description = input.description.as_deref().map(str::trim).filter(|d| !d.is_empty()).unwrap_or("New plugin.").to_owned();
    let entry = NewEntry { name: name.clone(), place: Place::Folder(name.clone()), description };
    if let Err(e) = edit_index(&collection, |text| edit::append_entry(text, &entry)) {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(e);
    }
    switch_on(inner, &name)?;
    row_of(inner, &name)
}

/// Removes the outside-path entry `plugin` from the own collection's index. Its folder stays.
pub(crate) fn remove_outside(inner: &Arc<Inner>, plugin: &str) -> Result<(), RpcError> {
    let registry = with_registry(inner, Clone::clone);
    let collection = own_collection(&registry)?;
    let listed = registry.plugins.iter().find(|p| p.name == plugin && p.collection_path == collection && p.entry.get("path").is_some());
    if listed.is_none() {
        return Err(invalid(format!("plugin {plugin} is no outside path of this machine's own collection")).hint("edit the collection's ktrlr-plugins.yaml"));
    }
    edit_index(&collection, |text| edit::remove_entry(text, plugin))?;
    reload(inner);
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use ktrlr_ops::agent::plugins::PERSON_ONLY;

    #[test]
    fn an_agent_may_make_a_plugin_but_adding_an_outside_folder_is_refused_at_the_hub_and_on_the_machine() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ktrlr_proto::Paths::under(dir.path());
        let collection = dir.path().join("plugins");
        std::fs::create_dir_all(&collection).unwrap();
        let index = "schema: 1\nname: mine\nplugins: []\n";
        std::fs::write(collection.join(INDEX_FILE), index).unwrap();
        std::fs::create_dir_all(&paths.config_home).unwrap();
        std::fs::write(paths.config_home.join(crate::config::FILE), json!({"plugins": {"collections": [collection]}}).to_string()).unwrap();
        let mut options = crate::DaemonOptions::new(paths);
        options.built_in_plugin = false;
        let daemon = crate::Daemon::open(options).unwrap();
        let inner = &daemon.inner;
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let agent = Caller { id: "s-1".into(), verified: true, foreign_machine: None };
        for machine in ["local", "box"] {
            let refused = crate::call(inner, Some(&agent), "plugin.add", json!({"machine": machine, "path": outside})).unwrap_err();
            assert_eq!(refused.message, PERSON_ONLY, "{machine}: the hub refuses before it forwards");
        }
        let here = crate::call_here(inner, Some(&agent), "plugin.add", json!({"path": outside})).unwrap_err();
        assert_eq!(here.message, PERSON_ONLY, "a call that reaches the handler is refused there too");
        assert_eq!(std::fs::read_to_string(collection.join(INDEX_FILE)).unwrap(), index);

        let made = crate::call(inner, Some(&agent), "plugin.new", json!({"name": "lab"})).unwrap();
        assert_eq!((made["name"].as_str(), made["enabled"].as_bool()), (Some("lab"), Some(true)), "{made}");
        assert!(collection.join("lab").join("workspaces").is_dir());
        assert!(std::fs::read_to_string(collection.join(INDEX_FILE)).unwrap().contains("name: lab"));
        let taken = crate::call(inner, Some(&agent), "plugin.new", json!({"name": "lab"})).unwrap_err();
        assert_ne!(taken.message, PERSON_ONLY, "a taken id is refused for its own reason: {}", taken.message);
        for name in ["ktrlr", "scratch", "Bad_Name"] {
            assert!(crate::call(inner, Some(&agent), "plugin.new", json!({"name": name})).is_err(), "{name} is refused for an agent too");
        }
        let added = crate::call(inner, Some(&Caller::free("s-1")), "plugin.add", json!({"path": outside})).unwrap();
        assert_eq!(added["name"], "outside", "an unproved session name is a person's call");
        daemon.stop();
    }

    #[test]
    fn a_path_under_home_is_written_with_a_tilde() {
        let home = home();
        assert_eq!(written_path(&home.join("code/repos/x")), "~/code/repos/x");
        let elsewhere = if cfg!(windows) { "C:\\elsewhere" } else { "/elsewhere/x" };
        assert_eq!(written_path(Path::new(elsewhere)), elsewhere);
    }
}
