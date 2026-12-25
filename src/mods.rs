//! Mods: folders of JavaScript under ~/.config/ktrlr/mods that agents write and
//! Ktrlr runs live (gpui-shell), plus the `ktrlr` module they import.

use crate::{layout::Node, links};
use gpui::App;
use ktrlr_shell::{Capabilities, ExecuteGrant, HostError, HostModule, HostObject, HostValue, NetworkGrant, SharedValue};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

include!(concat!(env!("OUT_DIR"), "/default_mods.rs"));
include!(concat!(env!("OUT_DIR"), "/frame_mods.rs"));

#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod render_tests;
mod spawned;

/// The frame's own mods (welcome, ...): the app's, not the person's. They run from the binary, so no edit or broken
/// mod can break them. Loaded as `frame-<name>`.
pub fn frame_dir() -> PathBuf {
    embedded_root("frame", FRAME_MODS)
}

/// The shipped mods, as they run: from the binary, never from copies on disk (t-4k7mdgku). A folder of the same name in
/// `mods/` shadows one, which is how a person runs their own version of it (`mod.clone`) or a developer runs a checkout's
/// `defaults/mods/<name>` through a link (`scripts/dev-mods`).
pub fn shipped_mods_dir() -> PathBuf {
    embedded_root("mods", DEFAULT_MODS)
}

/// A path that exists only in the shell's embedded files. It sits under the app home and names this build's version,
/// so module names and log lines read like a real folder and two builds never share one.
fn embedded_root(kind: &str, files: &'static [(&'static str, &'static [u8])]) -> PathBuf {
    static REGISTERED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    let root = app_dir().join(".shipped").join(env!("CARGO_PKG_VERSION")).join(kind);
    if REGISTERED.lock().unwrap().insert(root.clone()) {
        ktrlr_shell::embedded::register(root.clone(), files);
    }
    root
}

/// Whether a mod of this bare name loads: a folder in `mods/`, else a shipped mod.
pub fn mod_exists(name: &str) -> bool {
    let dir = mod_dir(name);
    dir.is_dir() || ktrlr_shell::embedded::is_dir(&dir)
}

const MAX_PALETTE_ROWS: usize = 200;

/// Every shown copy's run-time palette rows, each with its `mod`, in copy order;
/// a mod whose feature is off adds none.
fn palette_rows() -> Value {
    PALETTE_ROWS.with_borrow_mut(|all| {
        all.retain(|_, (alive, _, _)| alive.strong_count() > 0);
        Value::Array(
            all.values()
                .filter(|(_, name, _)| crate::features::mod_enabled(name))
                .flat_map(|(_, name, rows)| {
                    rows.iter().map(move |row| {
                        let mut row = row.clone();
                        row["mod"] = json!(name);
                        row
                    })
                })
                .collect(),
        )
    })
}

/// Where a mod's files live: the frame folder for the app's own `frame-` mods, its plugin's `mods/` for `<plugin>:<name>`, else `mods/`.
pub fn mod_dir(name: &str) -> PathBuf {
    if let Some(frame) = name.strip_prefix("frame-") {
        return frame_dir().join(frame);
    }
    mod_dir_in(name, &plugin_roots())
}

fn mod_dir_in(name: &str, roots: &[PluginRoot]) -> PathBuf {
    if let Some((plugin, rest)) = name.split_once(':') {
        return match roots.iter().find(|root| root.plugin == plugin).and_then(|root| root.mods.as_ref()) {
            Some(mods) => mods.join(rest),
            None => PathBuf::from(format!("<no enabled plugin {plugin} with mods>")),
        };
    }
    let own = mods_dir().join(name);
    if !own.exists() && ships(name) { shipped_mods_dir().join(name) } else { own }
}

/// Where an asset path such as `mods/probe/icon.svg` points when the mod that draws it loads from a plugin. `svg()` and `image()`
/// read from `~/.config/ktrlr`, and a plugin mod's folder is not there (t-koak80oe). The rule follows the mod names:
/// `mods/<plugin>:<name>/...` is that plugin's mod; a bare `mods/<name>/...` is `~/.config/ktrlr/mods/<name>`, and a name no such
/// folder has falls to the first enabled plugin with a mod of that name, so a plugin mod that names its own icons bare still draws
/// them. `None`: read the path from `~/.config/ktrlr`.
///
/// Shipped and frame mods run from the binary, so their asset paths (`mods/sidebar/x.svg` with no `mods/sidebar` folder,
/// `frame/welcome/ktrlr.png`, or a view icon's path under the app home) point at their embedded files.
pub fn plugin_asset(path: &str) -> Option<PathBuf> {
    let under_home = app_dir().join(path);
    if ktrlr_shell::embedded::contains(&under_home) {
        return Some(under_home);
    }
    if let Some(rest) = path.strip_prefix("frame/") {
        return Some(frame_dir().join(rest));
    }
    let (name, rest) = asset_parts(path)?;
    ASSET_FOLDERS.read().ok()?.get(name).map(|dir| dir.join(rest))
}

fn asset_parts(path: &str) -> Option<(&str, &str)> {
    let (name, rest) = path.strip_prefix("mods/")?.split_once('/')?;
    let plain = |p: &str| !p.is_empty() && Path::new(p).components().all(|c| matches!(c, std::path::Component::Normal(_)));
    if !plain(rest) || name.is_empty() {
        return None;
    }
    Some((name, rest))
}

static ASSET_FOLDERS: std::sync::RwLock<BTreeMap<String, PathBuf>> = std::sync::RwLock::new(BTreeMap::new());

/// Every name in the mods folder `dir` that `takes` accepts, and whether it is a folder.
pub(crate) fn read_folders(dir: &Path, takes: impl Fn(&str) -> bool) -> BTreeMap<String, bool> {
    folder_names(dir).into_iter().filter(|name| takes(name)).filter_map(|name| std::fs::metadata(dir.join(&name)).ok().map(|meta| (name, meta.is_dir()))).collect()
}

/// Where each mod's assets are, from the names in `mods/` and in each plugin's. Read with the mods: an asset lookup must
/// never stat a folder on a draw.
pub(crate) fn asset_folders<'a>(own: &BTreeMap<String, bool>, shipped: &Path, plugins: impl Iterator<Item = (&'a PluginRoot, &'a BTreeMap<String, bool>)>) -> BTreeMap<String, PathBuf> {
    let mut found: BTreeMap<String, PathBuf> = folder_names(shipped).into_iter().filter(|name| !own.contains_key(name)).map(|name| (name.clone(), shipped.join(name))).collect();
    for (root, folders) in plugins {
        let Some(dir) = &root.mods else { continue };
        for name in folders.iter().filter(|(_, is_folder)| **is_folder).map(|(name, _)| name) {
            found.insert(format!("{}{}", root.prefix(), name), dir.join(name));
            if !own.contains_key(name) {
                found.entry(name.clone()).or_insert_with(|| dir.join(name));
            }
        }
    }
    found
}

/// Makes `found` what asset lookups use; true when it differs from before.
pub(crate) fn publish_asset_folders(found: BTreeMap<String, PathBuf>) -> bool {
    let mut published = ASSET_FOLDERS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let changed = *published != found;
    *published = found;
    changed
}

#[cfg(test)]
fn plugin_asset_in(path: &str, roots: &[PluginRoot], mods: &Path) -> Option<PathBuf> {
    let (name, rest) = asset_parts(path)?;
    let plugins: Vec<_> = roots.iter().map(|root| (root, root.mods.as_ref().map(|dir| read_folders(dir, |_| true)).unwrap_or_default())).collect();
    asset_folders(&read_folders(mods, |_| true), &shipped_mods_dir(), plugins.iter().map(|(root, folders)| (*root, folders))).get(name).map(|dir| dir.join(rest))
}

/// The `mods/` and `layouts/` folders of one enabled plugin on this computer, as the daemon's `plugin.mod_roots` names them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PluginRoot {
    pub plugin: String,
    #[serde(default)]
    pub mods: Option<PathBuf>,
    #[serde(default)]
    pub layouts: Option<PathBuf>,
}

impl PluginRoot {
    /// How names from this plugin start: `<plugin>:`.
    pub fn prefix(&self) -> String {
        format!("{}:", self.plugin)
    }
}

/// None until the daemon first answers.
static PLUGIN_ROOTS: std::sync::Mutex<Option<Vec<PluginRoot>>> = std::sync::Mutex::new(None);

pub fn plugin_roots() -> Vec<PluginRoot> {
    known_plugin_roots().unwrap_or_default()
}

/// The plugin folders, None until the daemon named them.
pub fn known_plugin_roots() -> Option<Vec<PluginRoot>> {
    PLUGIN_ROOTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// Whether the daemon has named the plugin folders since the app started.
pub fn plugin_roots_known() -> bool {
    PLUGIN_ROOTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
}

/// Replaces the plugin folders; true when they changed.
pub fn set_plugin_roots(roots: Vec<PluginRoot>) -> bool {
    let mut slot = PLUGIN_ROOTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let changed = slot.as_ref() != Some(&roots);
    *slot = Some(roots);
    changed
}

/// Asks the daemon for this computer's plugin folders. Blocking: run it off the UI thread. A daemon that does not answer keeps the
/// folders the app has, so a restart of the daemon does not unload every plugin mod for a moment.
pub fn fetch_plugin_roots() -> Option<Vec<PluginRoot>> {
    let reply = crate::daemon::call("plugin.mod_roots", json!({ "machine": "local" })).map_err(|e| tracing::warn!("cannot list the plugins' mods: {e}")).ok()?;
    serde_json::from_value(reply["roots"].clone()).map_err(|e| tracing::warn!("plugin.mod_roots: {e}")).ok()
}

/// The file or folder name of a mod's data or a layout's clicks: `<plugin>--<name>` for a plugin's, since `:` is not allowed in a
/// Windows file name.
pub fn data_name(name: &str) -> String {
    name.replacen(':', "--", 1)
}

/// A mod or layout name: `<name>`, or `<plugin>:<name>` for a plugin's.
pub fn valid_piece_name(name: &str) -> bool {
    valid_name(name) || name.split_once(':').is_some_and(|(plugin, rest)| valid_name(plugin) && valid_name(rest))
}

/// The file of a plugin's layout: `<plugin>:<name>` in that plugin's `layouts/` (a path that does not exist when the plugin is off).
/// None: the app's own `layouts/`.
pub fn plugin_layout_file(name: &str) -> Option<PathBuf> {
    plugin_layout_file_in(name, &plugin_roots())
}

fn plugin_layout_file_in(name: &str, roots: &[PluginRoot]) -> Option<PathBuf> {
    if let Some((plugin, rest)) = name.split_once(':') {
        let dir = roots.iter().find(|root| root.plugin == plugin).and_then(|root| root.layouts.clone());
        return Some(dir.unwrap_or_else(|| PathBuf::from(format!("<no enabled plugin {plugin} with layouts>"))).join(format!("{rest}.json")));
    }
    None
}

/// What [`adopt_plugin_links`] renamed: old name to new, for mods and for layouts.
#[derive(Debug, Default, PartialEq)]
pub struct Adopted {
    pub mods: Vec<(String, String)>,
    pub layouts: Vec<(String, String)>,
}

/// Moves a mod's data folder to its new name. False: the move failed, and the caller keeps the old name.
pub(crate) fn move_mod_data(home: &Path, old: &str, new: &str) -> bool {
    let (old_data, new_data) = (home.join("data").join(data_name(old)), home.join("data").join(data_name(new)));
    if !old_data.exists() {
        return true;
    }
    if new_data.exists() {
        tracing::warn!("data/{} exists: data/{} stays where it is", data_name(new), data_name(old));
        return true;
    }
    match std::fs::rename(&old_data, &new_data) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("cannot move data/{} to data/{}: {e}", data_name(old), data_name(new));
            false
        }
    }
}

/// Moves a layout's saved clicks to its new name. False: the move failed.
fn move_layout_state(home: &Path, old: &str, new: &str) -> bool {
    let states = home.join("layouts/.state");
    let (old_state, new_state) = (states.join(format!("{}.json", data_name(old))), states.join(format!("{}.json", data_name(new))));
    if !old_state.exists() || new_state.exists() {
        return true;
    }
    match std::fs::rename(&old_state, &new_state) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("cannot move the clicks of layout {old}: {e}");
            false
        }
    }
}

/// Applies renames the daemon's drop-default migration made to mods and layouts (`plugin.migration`): each mod's data folder, each
/// layout's clicks and the `mod` names in the app's own layouts move to the new name. A move that fails leaves that piece out of the
/// result. Running it again changes nothing on disk.
pub fn adopt_moves(home: &Path, mods: &[(String, String)], layouts: &[(String, String)]) -> Adopted {
    let adopted = Adopted {
        mods: mods.iter().filter(|(old, new)| move_mod_data(home, old, new)).cloned().collect(),
        layouts: layouts.iter().filter(|(old, new)| move_layout_state(home, old, new)).cloned().collect(),
    };
    if !adopted.mods.is_empty() {
        rename_layout_mods(&home.join("layouts"), &adopted.mods);
    }
    adopted
}

/// Before plugins, a mod or layout from elsewhere was a symlink in the app's `mods/` or `layouts/` (the orchestrator's `board` and
/// `approvals`). Once that folder is an enabled plugin's, its own copy loads as `<plugin>:<name>`, so the link goes: the mod's data
/// folder, the `mod` names in the app's own layouts and a layout's clicks move to the new name first. A link that points anywhere else,
/// or whose new name has data already, stays as it is.
///
/// Links into the `silent` folders stay for a later call: following one would wait for a folder that does not answer.
pub(crate) fn adopt_plugin_links(home: &Path, roots: &[PluginRoot], silent: &[PathBuf]) -> Adopted {
    let owner = |target: &Path, folder: fn(&PluginRoot) -> Option<&PathBuf>| {
        let parent = target.parent()?.canonicalize().ok()?;
        roots.iter().find(|root| folder(root).and_then(|dir| dir.canonicalize().ok()).as_deref() == Some(parent.as_path())).map(|root| root.plugin.clone())
    };
    let links = |dir: &Path| -> Vec<(String, PathBuf, PathBuf)> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_symlink()))
            .filter(|e| !std::fs::read_link(e.path()).is_ok_and(|to| silent.iter().any(|folder| dir.join(&to).starts_with(folder))))
            .filter_map(|e| Some((e.file_name().to_str()?.to_owned(), e.path(), e.path().canonicalize().ok()?)))
            .collect()
    };
    let mut adopted = Adopted::default();
    for (name, link, target) in links(&home.join("mods")) {
        let Some(plugin) = owner(&target, |root| root.mods.as_ref()) else { continue };
        let Some(new) = target.file_name().and_then(|n| n.to_str()).map(|n| format!("{plugin}:{n}")) else { continue };
        let (old_data, new_data) = (home.join("data").join(&name), home.join("data").join(data_name(&new)));
        if new_data.exists() && old_data.exists() {
            tracing::warn!("mods/{name} links into plugin {plugin}, but data/{} exists: the link stays", data_name(&new));
            continue;
        }
        if old_data.exists()
            && let Err(e) = std::fs::rename(&old_data, &new_data)
        {
            tracing::warn!("cannot move data/{name} to data/{}: {e}", data_name(&new));
            continue;
        }
        if let Err(e) = std::fs::remove_file(&link) {
            tracing::warn!("cannot remove the link mods/{name}: {e}");
            continue;
        }
        adopted.mods.push((name, new));
    }
    for (file, link, target) in links(&home.join("layouts")) {
        let Some(name) = file.strip_suffix(".json") else { continue };
        let Some(plugin) = owner(&target, |root| root.layouts.as_ref()) else { continue };
        let Some(new) = target.file_stem().and_then(|n| n.to_str()).map(|n| format!("{plugin}:{n}")) else { continue };
        let states = home.join("layouts/.state");
        let (old_state, new_state) = (states.join(format!("{name}.json")), states.join(format!("{}.json", new.replace(':', "--"))));
        if old_state.exists()
            && !new_state.exists()
            && let Err(e) = std::fs::rename(&old_state, &new_state)
        {
            tracing::warn!("cannot move the clicks of layout {name}: {e}");
            continue;
        }
        if let Err(e) = std::fs::remove_file(&link) {
            tracing::warn!("cannot remove the link layouts/{file}: {e}");
            continue;
        }
        adopted.layouts.push((name.to_owned(), new));
    }
    if !adopted.mods.is_empty() {
        rename_layout_mods(&home.join("layouts"), &adopted.mods);
    }
    adopted
}

/// Renames the `mod` blocks of every layout file in `dir` (not links: those belong to someone else).
fn rename_layout_mods(dir: &Path, renames: &[(String, String)]) {
    fn walk(value: &mut Value, renames: &[(String, String)]) -> bool {
        match value {
            Value::Object(object) => {
                let mut changed = false;
                if let Some(Value::String(name)) = object.get_mut("content").and_then(|c| c.get_mut("mod"))
                    && let Some((_, new)) = renames.iter().find(|(old, _)| old == name)
                {
                    *name = new.clone();
                    changed = true;
                }
                object.values_mut().fold(changed, |changed, v| walk(v, renames) | changed)
            }
            Value::Array(items) => items.iter_mut().fold(false, |changed, v| walk(v, renames) | changed),
            _ => false,
        }
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_file()) || path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(mut layout) = serde_json::from_str::<Value>(&text) else { continue };
        if walk(&mut layout, renames) {
            let text = serde_json::to_string_pretty(&layout).unwrap_or_default() + "\n";
            if let Err(e) = crate::persist::write_atomic(&path, text) {
                tracing::warn!("cannot rename the mods in {}: {e}", path.display());
            }
        }
    }
}

/// The person's home: HOME, or the profile folder on Windows. Tests get a
/// folder in their scratch app home, so nothing they install (the pinned core
/// under `~/.local/share/ktrlr`) or look up lands in a real home.
fn os_home() -> PathBuf {
    #[cfg(test)]
    return test_app_dir().join("home");
    #[cfg(not(test))]
    std::env::home_dir().unwrap_or_else(|| "/".into())
}

pub fn home() -> PathBuf {
    crate::wsl::home().unwrap_or_else(os_home)
}

thread_local! {
    static CHECKING: Cell<bool> = const { Cell::new(false) };
}

/// True while `ktrlr check` loads a mod: `init()` runs there with live
/// exec and write capabilities, so mods can see it (`ktrlr.checking()`) and
/// those side effects warn.
fn checking() -> bool {
    CHECKING.with(|c| c.get())
}

/// The fonts on this machine (`fonts()`): listed at launch (`settings::list_fonts_in_background`) and
/// again when the home brings new ones.
static FONTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn note_fonts(all: &[String]) {
    // Names starting with "." are the system's private UI fonts (macOS).
    let mut names: Vec<String> = all.iter().filter(|n| !n.starts_with('.')).cloned().collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    *FONTS.lock().unwrap() = names;
}

/// The app's home: `$KTRLR_APP_HOME` (experiments), else
/// `$XDG_CONFIG_HOME/ktrlr`, else `~/.config/ktrlr`, on every OS. Tests
/// always get a scratch home (`test_app_dir`).
pub fn app_dir() -> PathBuf {
    #[cfg(test)]
    return test_app_dir().clone();
    #[cfg(not(test))]
    {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        env("KTRLR_APP_HOME").unwrap_or_else(|| env("XDG_CONFIG_HOME").unwrap_or_else(|| os_home().join(".config")).join("ktrlr"))
    }
}

/// Where the app finds its daemon: the same home as `app_dir`.
pub fn daemon_paths() -> ktrlr_proto::Paths {
    #[cfg(test)]
    return ktrlr_proto::Paths::from_lookup(|k| (k == "KTRLR_APP_HOME").then(|| test_app_dir().into()), Path::new("/nonexistent-test-home"));
    #[cfg(not(test))]
    ktrlr_proto::Paths::from_env()
}

/// Set by a test that runs another test in a child process on a home of its own.
#[cfg(test)]
pub const TEST_APP_HOME: &str = "KTRLR_TEST_APP_HOME";

/// The test process's app home, and `home` inside it. A test must never read or write a real home: a
/// terminal of a ktrlr window exports `KTRLR_APP_HOME`, and a developer's own
/// features.json once turned the Drive view off under the gate's tests. So the
/// environment's `KTRLR_APP_HOME`, `XDG_CONFIG_HOME` and `HOME` never count
/// here; only `KTRLR_TEST_APP_HOME` does.
#[cfg(test)]
pub fn test_app_dir() -> &'static PathBuf {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let home = std::env::var_os(TEST_APP_HOME).filter(|v| !v.is_empty()).map_or_else(fresh_test_app_dir, PathBuf::from);
        // `home` is the OS home in tests (`os_home`); commands start in it, so it must exist.
        std::fs::create_dir_all(home.join("home")).expect("create the test app home");
        home
    })
}

#[cfg(test)]
fn fresh_test_app_dir() -> PathBuf {
    // A test process that was killed ran no exit hook, so each one clears the homes of runs over a day old.
    let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
    for old in std::fs::read_dir(crate::test_tmp()).into_iter().flatten().flatten() {
        let stale = old.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < day_ago);
        if stale && old.file_name().to_string_lossy().starts_with("ktrlr-test-home-") {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    let home = crate::test_tmp().join(format!("ktrlr-test-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    #[cfg(unix)]
    {
        extern "C" fn remove_home() {
            let _ = std::fs::remove_dir_all(test_app_dir());
        }
        // SAFETY: `remove_home` takes nothing and lives as long as the process.
        unsafe { libc::atexit(remove_home) };
    }
    home
}

pub fn mods_dir() -> PathBuf {
    app_dir().join("mods")
}

const AGENTS_MD: &str = include_str!("../defaults/AGENTS.md");

/// Writes the agent guide and API types, and retires the copies of shipped mods that older builds wrote to `mods/`
/// ([`retire_shipped_copies`]). Shipped and frame mods themselves are not written: they run from the binary.
/// Each file is its own step: one that fails is reported and the rest still go.
/// Returns what failed, also kept for [`take_sync_problems`].
pub fn write_workspace() -> Vec<String> {
    let dir = app_dir();
    let mut problems = Vec::new();
    let mut step = |what: &str, done: std::io::Result<()>| {
        if let Err(e) = done {
            problems.push(format!("{what}: {e}"));
        }
    };
    step("the mods folder", std::fs::create_dir_all(mods_dir()));
    step("AGENTS.md", write_if_changed(&dir.join("AGENTS.md"), AGENTS_MD));
    // Agents read AGENTS.md now; the pointer file we used to write goes (only ours).
    if std::fs::read_to_string(dir.join("CLAUDE.md")).is_ok_and(|s| s == "@AGENTS.md\n") {
        let _ = std::fs::remove_file(dir.join("CLAUDE.md"));
    }
    step("ktrlr.d.ts", write_if_changed(&dir.join("ktrlr.d.ts"), DECLARATIONS));
    step("ktrlr-ui.d.ts", write_if_changed(&dir.join("ktrlr-ui.d.ts"), UI_DECLARATIONS));
    let types = ktrlr_shell::type_declarations();
    step("gpui-kit.d.ts", write_if_changed(&dir.join("gpui-kit.d.ts"), &types));
    // Older builds wrote the frame mods here; the folder was always ours.
    let _ = std::fs::remove_dir_all(dir.join("frame"));
    problems.extend(retire_shipped_copies(&mods_dir(), &dir.join("installed.json"), DEFAULT_MODS));
    SYNC_PROBLEMS.lock().unwrap().extend(problems.iter().cloned());
    problems
}

static SYNC_PROBLEMS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Whether this build ships a mod called `name`.
pub fn ships(name: &str) -> bool {
    DEFAULT_MODS.iter().any(|(path, _)| path.split('/').next() == Some(name))
}

/// What the last [`write_workspace`] could not write, once, for the window to show.
pub fn take_sync_problems() -> Vec<String> {
    std::mem::take(&mut *SYNC_PROBLEMS.lock().unwrap())
}

static SYNC_NOTES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn take_sync_notes() -> Vec<String> {
    std::mem::take(&mut *SYNC_NOTES.lock().unwrap())
}

fn edited_note(clone: &str) {
    SYNC_NOTES.lock().unwrap().push(clone.to_owned());
}

pub(crate) fn available_name(parent: &Path, base: &str, suffix: &str, reserved: impl Fn(&str) -> bool) -> String {
    (1..).map(|i| if i == 1 { base.to_owned() } else { format!("{base}-{i}") }).find(|name| !reserved(name) && std::fs::symlink_metadata(parent.join(format!("{name}{suffix}"))).is_err()).unwrap()
}

/// Removes the copies of shipped mods that older builds installed in `mods/`, so none shadows the mod that runs from the
/// binary. Only folders `installed.json` records are touched: a folder of a shipped name with no record is the person's own
/// version and stays. A copy as installed goes. An edited copy of a mod this build still ships moves to `<name>-edited`,
/// which the window reports; an edited copy of a mod no longer shipped stays as the person's mod. A link is a developer's
/// checkout and stays. The record goes only after its folder did: the daemon treats a `mods/` folder with no record as
/// the person's mod, so a failed removal keeps the record and the next start tries again. Layout records stay.
fn retire_shipped_copies(mods: &Path, installed_path: &Path, shipped_mods: &[(&str, &[u8])]) -> Vec<String> {
    let text = std::fs::read_to_string(installed_path).unwrap_or_default();
    let mut installed: Installed = serde_json::from_str(&text).unwrap_or_default();
    let recorded: Vec<String> = installed.keys().filter(|name| !name.starts_with("layout:")).cloned().collect();
    if recorded.is_empty() {
        return Vec::new();
    }
    let mut problems = Vec::new();
    for name in recorded {
        let target = mods.join(&name);
        let shipped: Files = shipped_mods.iter().filter_map(|(p, bytes)| Some((p.strip_prefix(&format!("{name}/"))?.to_owned(), fingerprint(bytes)))).collect();
        let is_link = std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.file_type().is_symlink());
        let retired = if is_link || !target.is_dir() {
            Ok(())
        } else if as_shipped(&target, &installed[&name]) || (!shipped.is_empty() && as_shipped(&target, &shipped)) {
            std::fs::remove_dir_all(&target)
        } else if !shipped.is_empty() {
            let clone = available_name(mods, &format!("{name}-edited"), "", |_| false);
            std::fs::rename(&target, mods.join(&clone)).map(|()| edited_note(&clone))
        } else {
            Ok(())
        };
        match retired {
            Ok(()) => {
                installed.remove(&name);
            }
            Err(e) => problems.push(format!("mod {name}: cannot remove the old copy: {e}")),
        }
    }
    if let Err(e) = write_if_changed(installed_path, serde_json::to_string_pretty(&installed).unwrap() + "\n") {
        problems.push(format!("installed.json: {e}"));
    }
    problems
}

pub fn sync_layouts(home: &Path, layouts: &[(&str, &str)]) -> std::io::Result<()> {
    let record = home.join("installed.json");
    let mut installed: Installed = serde_json::from_str(&std::fs::read_to_string(&record).unwrap_or_default()).unwrap_or_default();
    let dir = home.join("layouts");
    std::fs::create_dir_all(&dir)?;
    if dir.join(".base").exists() {
        std::fs::remove_dir_all(dir.join(".base"))?;
    }
    let dropped: Vec<String> = installed.keys().filter(|k| k.strip_prefix("layout:").is_some_and(|n| !layouts.iter().any(|(name, _)| *name == n))).cloned().collect();
    for key in dropped {
        let path = dir.join(format!("{}.json", &key["layout:".len()..]));
        if std::fs::read_to_string(&path).is_ok_and(|text| layout_fingerprint(&text).matches(&installed[&key])) {
            std::fs::remove_file(path)?;
            let _ = std::fs::remove_file(dir.join(".state").join(format!("{}.json", &key["layout:".len()..])));
        }
        installed.remove(&key);
    }
    for (name, text) in layouts {
        let key = format!("layout:{name}");
        let hash = layout_fingerprint(text);
        let path = dir.join(format!("{name}.json"));
        if path.exists() {
            let current = layout_fingerprint(&std::fs::read_to_string(&path)?);
            if current != hash {
                match installed.get(&key).filter(|entry| entry.contains_key("json")) {
                    None => {
                        // Without an installed fingerprint there is no way to tell
                        // if the layout was edited. Keep it aside quietly.
                        std::fs::rename(&path, dir.join(format!("{name}.json.before-{}", env!("CARGO_PKG_VERSION"))))?;
                    }
                    Some(was) if !current.matches(was) => {
                        let reserved = crate::settings::saved_layout_names(home);
                        let clone = available_name(&dir, &format!("{name}-edited"), ".json", |name| reserved.as_ref().is_some_and(|names| names.contains(name)));
                        copy_layout_state(home, name, &clone)?;
                        std::fs::rename(&path, dir.join(format!("{clone}.json")))?;
                        if let Err(error) = crate::settings::copy_layout_options(home, name, &clone) {
                            tracing::warn!("cannot copy layout options from {name} to {clone}: {}", error.error);
                        }
                        edited_note(&clone);
                    }
                    Some(_) => {}
                }
            }
        }
        std::fs::write(&path, text)?;
        installed.insert(key, [("json".into(), hash.sorted), ("json_ordered".into(), hash.ordered)].into());
    }
    write_if_changed(&record, serde_json::to_string_pretty(&installed).unwrap() + "\n")
}

#[derive(PartialEq, Eq)]
struct LayoutFingerprint {
    sorted: String,
    ordered: String,
}

impl LayoutFingerprint {
    fn matches(&self, installed: &Files) -> bool {
        // 0.1.18 used the sorted hash and preview builds used the ordered
        // hash. Once both are recorded, reordering options counts as an edit.
        if let Some(ordered) = installed.get("json_ordered") { ordered == &self.ordered } else { installed.get("json").is_some_and(|hash| hash == &self.sorted || hash == &self.ordered) }
    }
}

fn layout_fingerprint(text: &str) -> LayoutFingerprint {
    let Ok(mut value) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        let sorted = fingerprint(text.as_bytes());
        return LayoutFingerprint { ordered: sorted.clone(), sorted };
    };
    crate::layout_sync::normalize(&mut value);
    let options = value.get("options").and_then(Value::as_object).cloned();
    value.sort_all_objects();
    let sorted = fingerprint(value.to_string().as_bytes());
    let ordered = if let Some(options) = options {
        value["options"] = Value::Object(
            options
                .into_iter()
                .map(|(key, mut option)| {
                    option.sort_all_objects();
                    (key, option)
                })
                .collect(),
        );
        fingerprint(value.to_string().as_bytes())
    } else {
        sorted.clone()
    };
    LayoutFingerprint { sorted, ordered }
}

pub fn copy_layout_state(home: &Path, name: &str, to: &str) -> std::io::Result<()> {
    let dir = home.join("layouts/.state");
    let from = dir.join(format!("{}.json", data_name(name)));
    match std::fs::copy(&from, dir.join(format!("{to}.json"))) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !from.exists() => match std::fs::remove_file(dir.join(format!("{to}.json"))) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    }
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn clone_mod(name: &str, to: &str) -> std::io::Result<()> {
    clone_mod_at(&mods_dir(), &mod_dir(name), name, to)
}

/// Copies the mod `name`, whose files are in `source` (a folder, or a shipped mod's embedded files), to `mods/<to>`, with
/// its own paths and name in the text renamed.
fn clone_mod_at(mods: &Path, source: &Path, name: &str, to: &str) -> std::io::Result<()> {
    if !valid_name(name) || !valid_name(to) {
        return Err(std::io::Error::other("names use letters, digits, - or _"));
    }
    let files = mod_files(source)?;
    if files.is_empty() {
        return Err(std::io::Error::other("no such mod"));
    }
    let target = mods.join(to);
    std::fs::create_dir_all(mods)?;
    std::fs::create_dir(&target)?;
    let rename = |text: &str| {
        let mut text =
            text.replace(&format!("mods/{name}/"), &format!("mods/{to}/")).replace(&format!("\"mods/{name}\""), &format!("\"mods/{to}\"")).replace(&format!("'mods/{name}'"), &format!("'mods/{to}'"));
        for key in ["mod", "\"mod\"", "'mod'"] {
            for space in ["", " "] {
                for quote in ["\"", "'"] {
                    text = text.replace(&format!("{key}:{space}{quote}{name}{quote}"), &format!("{key}:{space}{quote}{to}{quote}"));
                }
            }
        }
        text
    };
    let result = (|| {
        for (path, bytes) in &files {
            let dest = target.join(path);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            match std::str::from_utf8(bytes) {
                Ok(text) => std::fs::write(&dest, rename(text))?,
                Err(_) => std::fs::write(&dest, bytes)?,
            }
        }
        let path = target.join("mod.json");
        let mut meta: Value = if path.exists() { serde_json::from_str(&std::fs::read_to_string(&path)?)? } else { json!({}) };
        let Some(object) = meta.as_object_mut() else {
            return Err(std::io::Error::other("mod.json must be an object"));
        };
        object.insert("cloned_from".into(), json!({ "name": name, "version": env!("CARGO_PKG_VERSION") }));
        std::fs::write(path, serde_json::to_string_pretty(&meta)?)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(target);
    }
    result
}

/// Every file of a mod, relative path to bytes: a shipped mod's from the binary, any other's from its folder.
fn mod_files(dir: &Path) -> std::io::Result<Vec<(String, Vec<u8>)>> {
    if ktrlr_shell::embedded::contains(dir) {
        return Ok(ktrlr_shell::embedded::files_under(dir).into_iter().map(|(path, bytes)| (path, bytes.to_vec())).collect());
    }
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                walk(root, &path, out)?;
            } else if let Ok(relative) = path.strip_prefix(root) {
                out.push((relative.to_string_lossy().replace('\\', "/"), std::fs::read(&path)?));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    if dir.is_dir() {
        walk(dir, dir, &mut files)?;
    }
    Ok(files)
}

/// Exactly as installed: every file unchanged and none added.
fn as_shipped(dir: &Path, files: &Files) -> bool {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = e.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found);
    // gpui-shell writes these editor helpers when it loads a mod.
    found.retain(|f| !matches!(f.as_str(), "gpui-kit.d.ts" | "jsconfig.json") || files.contains_key(f));
    found.len() == files.len() && found.iter().all(|f| files.contains_key(f)) && untouched(dir, files)
}

/// File path (inside the mod) to content fingerprint.
type Files = std::collections::BTreeMap<String, String>;
/// Default mods Ktrlr installed, with the files as installed.
type Installed = std::collections::BTreeMap<String, Files>;

/// FNV-1a: stable across builds, unlike std's hasher.
fn fingerprint(bytes: &[u8]) -> String {
    let h = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    format!("{h:016x}")
}

/// Whether every file Ktrlr installed is still there as installed.
fn untouched(dir: &Path, files: &Files) -> bool {
    files.iter().all(|(path, want)| std::fs::read(dir.join(path)).is_ok_and(|b| fingerprint(&b) == *want))
}

fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) -> std::io::Result<()> {
    let content = content.as_ref();
    if std::fs::read(path).ok().as_deref() != Some(content) {
        std::fs::write(path, content)?;
    }
    Ok(())
}

/// Where a mod would like to go the first time it appears (mod.json).
#[derive(Deserialize, Default, Clone, schemars::JsonSchema)]
pub struct Hint {
    /// Where the app docks one copy the first time it sees the mod: right (the default), left, top, bottom, or none (only where a layout or another mod puts it).
    #[serde(default)]
    #[schemars(extend("enum" = ["right", "left", "top", "bottom", "none"]))]
    pub place: Option<String>,
    /// Its width or height there, in px. Default 320.
    #[serde(default)]
    pub size: Option<f32>,
    /// `pane.go` can give it the keyboard.
    #[serde(default)]
    pub focusable: bool,
    /// The feature it belongs to (features.rs); none: always shown.
    #[serde(default)]
    pub feature: Option<String>,
    /// View kinds it draws as a pane (`viewKinds()`, `tab.new {view}`).
    #[serde(default)]
    pub views: Vec<crate::features::SessionView>,
    /// The pages it ships and the group each lists under (`pageKinds()`).
    #[serde(default)]
    pub pages: Vec<crate::features::ModPage>,
    /// The layout slot it fills, wherever a layout has one: `"bar"` (the page bar's right end) or `"footer"` (the sidebar
    /// footer, left of the settings button).
    #[serde(default)]
    pub slot: Option<String>,
    /// Its content's width in that slot, in px (a `BarButton` is `shell().button.size`). The app puts the bar's one
    /// gap between it and its neighbours. Wins over `slot_size`.
    #[serde(default)]
    pub slot_width: Option<f32>,
    /// Its whole cell in that slot, in px, its own padding included: the app adds no gap beside it. Default 40. Prefer
    /// `slot_width`.
    #[serde(default)]
    pub slot_size: Option<f32>,
}

impl Hint {
    /// How this mod fills its slot: its content width, spaced by the slot, or its whole cell.
    pub fn slot_fill(&self, name: &str) -> crate::layout::SlotMod {
        let px = |v: Option<f32>| v.filter(|px| px.is_finite() && *px > 0.0);
        match (px(self.slot_width), px(self.slot_size)) {
            (Some(width), _) => crate::layout::SlotMod { name: name.to_owned(), width, cell: false },
            (None, size) => crate::layout::SlotMod { name: name.to_owned(), width: size.unwrap_or(SLOT_SIZE), cell: true },
        }
    }
}

/// A slotted mod's cell when its mod.json gives no width.
pub const SLOT_SIZE: f32 = 40.0;

fn parse_link_rules(source: &std::io::Result<String>, link_manifest: bool) -> Result<Vec<links::Rule>, String> {
    let manifest: Value = match source {
        Ok(source) => match serde_json::from_str(source) {
            Ok(manifest) => manifest,
            Err(e) if link_manifest => return Err(format!("mod.json: {e}")),
            Err(_) => return Ok(Vec::new()),
        },
        Err(e) if link_manifest && e.kind() != std::io::ErrorKind::NotFound => return Err(format!("mod.json: {e}")),
        Err(_) => return Ok(Vec::new()),
    };
    if link_manifest && !manifest.is_object() {
        return Err("mod.json: expected a top-level object".into());
    }
    match manifest.get("link_handlers") {
        Some(rules) => serde_json::from_value(rules.clone()).map_err(|e| format!("mod.json link_handlers: {e}")),
        None => Ok(Vec::new()),
    }
}

#[derive(Clone)]
pub struct Found {
    pub dir: PathBuf,
    pub hint: Hint,
    pub has_view: bool,
    pub link_rules: Arc<[links::Rule]>,
    pub stamp: SystemTime,
    pub manifest_error: Option<String>,
    /// Old words the mod.json still uses. The file is not written (a plugin's is not ours), so the mod loads as if it said the new word and these name the file and what to change.
    pub renamed: Vec<String>,
    /// A shipped or frame mod running from the binary, not from a folder.
    pub embedded: bool,
    /// Its source files when a scan found them changed. A copy that loads later compares file events with this: at worst it
    /// is older than the code that loaded, and one event reloads the same code.
    pub source: crate::files::ModStamp,
}

/// `ktrlr check`'s warnings about a mod folder's mod.json `views`: each kind whose icon draws the plain page because
/// neither the folder, the page bar nor `icons/ui/` has it.
pub fn view_icon_warnings(dir: &Path) -> Vec<String> {
    let Ok(source) = read_mod_file(&dir.join("mod.json")) else { return Vec::new() };
    let Ok(hint) = serde_json::from_str::<Hint>(&source) else { return Vec::new() };
    hint.views
        .iter()
        .filter(|v| !crate::features::view_icon_resolves(dir, &v.icon))
        .map(|v| match v.icon.as_str() {
            "" => format!("view {:?} names no icon and the folder has no icon.svg: it shows the plain page icon", v.kind),
            icon => format!("view {:?} icon {icon:?} is not {icon}.svg in the mod's folder, a page-bar icon or an icons/ui icon: it shows the plain page icon", v.kind),
        })
        .collect()
}

/// A mod.json's `Hint`, read as if it used the current words, and a note for each old word it still uses. A file that does
/// not parse gives the default hint and no note.
fn read_hint(source: &str, path: &Path) -> (Hint, Vec<String>) {
    let Ok(mut manifest) = serde_json::from_str::<Value>(source) else { return (Hint::default(), Vec::new()) };
    let renamed = crate::renames::migrate_manifest_in_memory(&mut manifest).into_iter().map(|note| format!("{}: {note}", path.display())).collect();
    (serde_json::from_value(manifest).unwrap_or_default(), renamed)
}

/// The frame's own mods.
pub(crate) fn scan_frame(previous: &BTreeMap<String, Found>) -> BTreeMap<String, Found> {
    scan_dir(&frame_dir(), "frame-", |_| true, previous)
}

/// `own`, and each shipped mod that none of them shadows.
pub(crate) fn with_shipped(mut own: BTreeMap<String, Found>, shipped: impl IntoIterator<Item = (String, Found)>) -> BTreeMap<String, Found> {
    for (name, found) in shipped {
        own.entry(name).or_insert(found);
    }
    own
}

/// The folder names in `root`, a folder or the embedded files of the shipped or frame mods.
fn folder_names(root: &Path) -> Vec<String> {
    if ktrlr_shell::embedded::contains(root) {
        let mut names: Vec<String> = ktrlr_shell::embedded::files_under(root).into_iter().filter_map(|(path, _)| Some(path.split_once('/')?.0.to_owned())).collect();
        names.sort();
        names.dedup();
        return names;
    }
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries.flatten().filter_map(|e| e.file_name().to_str().map(str::to_owned)).collect()
}

/// Whether a mod's file is there, in a folder or in the binary.
pub fn mod_file_exists(path: &Path) -> bool {
    path.is_file() || ktrlr_shell::embedded::is_file(path)
}

/// A mod's text file, from a folder or from the binary.
pub fn read_mod_file(path: &Path) -> std::io::Result<String> {
    match ktrlr_shell::embedded::read(path) {
        Some(bytes) => String::from_utf8(bytes.to_vec()).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        None => std::fs::read_to_string(path),
    }
}

/// The mods in `root` whose folder name `takes` accepts, each name with `prefix` in front.
pub(crate) fn scan_dir(root: &Path, prefix: &str, takes: impl Fn(&str) -> bool, previous: &BTreeMap<String, Found>) -> BTreeMap<String, Found> {
    folder_names(root)
        .into_iter()
        .filter(|name| takes(name))
        .filter_map(|name| {
            if name.starts_with('.') {
                return None;
            }
            let id = format!("{prefix}{name}");
            let dir = root.join(&name);
            let has_view = mod_file_exists(&dir.join("main.js"));
            let has_link = mod_file_exists(&dir.join("link.js"));
            let manifest_path = dir.join("mod.json");
            if !has_view && !has_link && !mod_file_exists(&manifest_path) {
                return None;
            }
            let source = read_mod_file(&manifest_path);
            let (hint, renamed) = source.as_ref().ok().map(|s| read_hint(s, &dir.join("mod.json"))).unwrap_or_default();
            if !renamed.is_empty() && previous.get(&id).is_none_or(|old| old.renamed != renamed) {
                tracing::warn!("{}", renamed.join("; "));
            }
            let previous_rules = previous.get(&id).filter(|old| old.dir == dir).map(|old| &old.link_rules);
            let link_manifest = (has_link && !has_view) || previous_rules.is_some_and(|rules| !rules.is_empty());
            let (link_rules, manifest_error) = match parse_link_rules(&source, link_manifest) {
                Ok(rules) => {
                    let error = (!rules.is_empty() && !has_link).then(|| "mod.json declares link_handlers but link.js is missing".to_owned());
                    (rules.into(), error)
                }
                Err(error) => (previous_rules.cloned().unwrap_or_default(), Some(error)),
            };
            if !has_view && !has_link && link_rules.is_empty() && manifest_error.is_none() {
                return None;
            }
            let stamp = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|f| f.metadata().ok()?.modified().ok()).max().unwrap_or(SystemTime::UNIX_EPOCH);
            let embedded = ktrlr_shell::embedded::contains(&dir);
            let source = match previous.get(&id).filter(|old| old.dir == dir && old.stamp == stamp) {
                Some(old) => old.source.clone(),
                None if embedded => None,
                None => crate::files::mod_stamp(&dir),
            };
            Some((id, Found { dir, hint, has_view, link_rules, stamp, manifest_error, renamed, embedded, source }))
        })
        .collect()
}

/// What mods ask of the window.
pub enum Request {
    Run {
        name: String,
        args: Value,
    },
    OpenOverlay {
        id: String,
        spec: Value,
    },
    /// A mod's `notify`: the window sends it to the daemon's history as `notification.raise` params, and the row comes back as a toast.
    RaiseNotification {
        params: Value,
    },
    /// `from`: the copy that asked, when the overlay it names is the one it was opened in.
    CloseOverlay {
        id: String,
        from: Option<u64>,
    },
    /// The OS window's title; `None` restores the default.
    SetWindowTitle(Option<String>),
    /// The app icon's badge (the Dock on macOS); `None` clears it.
    SetBadge(Option<String>),
    /// A copy says whether its block has nothing to show; the window hides the block
    /// when its layout node has `hide_when_empty`.
    SectionEmpty {
        copy: u64,
        empty: bool,
    },
    /// A copy says how tall its block is with every row shown (window px), for auto height.
    SectionHeight {
        copy: u64,
        height: f32,
    },
    Refresh,
    /// From `ktrlr do` / `ktrlr status` (control.rs); answer on `reply`.
    Control {
        cmd: Value,
        reply: std::sync::mpsc::Sender<Value>,
    },
}

static REQUESTS: OnceLock<async_channel::Sender<Request>> = OnceLock::new();

thread_local! {
    static FINAL_KILLS: RefCell<Option<(std::sync::Arc<core_client::Core>, std::time::Instant)>> = const { RefCell::new(None) };
}

/// The event loop stops before queued commands run at quit. Send final terminal
/// kills to the core now, bounded by the same deadline as the mod's cleanup.
pub fn final_cleanup(core: std::sync::Arc<core_client::Core>, deadline: std::time::Instant, body: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            FINAL_KILLS.with_borrow_mut(|slot| {
                slot.take();
            });
        }
    }
    FINAL_KILLS.with_borrow_mut(|slot| {
        assert!(slot.is_none(), "nested final cleanup");
        *slot = Some((core, deadline));
    });
    let _reset = Reset;
    body();
}

/// Navigation order set by the mod that lists agents, with stale entries removed and new agents appended.
pub fn agent_order(available: Vec<String>) -> Vec<String> {
    AGENT_ORDER.with(|s| {
        let mut order = Vec::new();
        for addr in s.borrow().iter().chain(available.iter()) {
            if available.contains(addr) && !order.contains(addr) {
                order.push(addr.clone());
            }
        }
        order
    })
}

pub fn shared(key: &str) -> Option<Value> {
    with_shared(|s| s.values.get(key).cloned())
}

/// Sets a value every mod can read (persisted in shared.json); mods re-render.
pub fn set_shared(key: String, value: Value) {
    if with_shared(|s| s.set(key, value)) {
        request(Request::Refresh);
    }
}

fn with_shared<R>(f: impl FnOnce(&mut SharedStore) -> R) -> R {
    SHARED.with_borrow_mut(|slot| f(slot.get_or_insert_with(first_shared_store)))
}

#[cfg(not(test))]
fn first_shared_store() -> SharedStore {
    SharedStore::load(app_dir().join("shared.json"))
}

/// Unit tests run on many threads that share one app dir. With the file, one test that folded
/// Drive's tree folded it in every view another thread built meanwhile (t-0m7iu3fq), so each test
/// thread keeps its shared values in memory only.
#[cfg(test)]
fn first_shared_store() -> SharedStore {
    SharedStore { values: Default::default(), path: app_dir().join("shared.json"), writable: false, writer: None }
}

/// Called after mod close handlers, so their last changes reach disk before exit.
pub fn finish_shared() {
    SHARED.with_borrow_mut(|slot| {
        if let Some(store) = slot {
            store.finish();
        }
    });
}

struct SharedStore {
    values: serde_json::Map<String, Value>,
    path: PathBuf,
    writable: bool,
    writer: Option<(std::sync::mpsc::Sender<String>, std::thread::JoinHandle<()>)>,
}

impl SharedStore {
    fn load(path: PathBuf) -> Self {
        let mut writable = true;
        let values = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(values) => values,
                Err(error) => {
                    let backup = crate::window::aside(&path, "corrupt");
                    match std::fs::rename(&path, &backup) {
                        Ok(()) => tracing::warn!("{} is invalid ({error}); kept in {}", path.display(), backup.display()),
                        Err(e) => {
                            writable = false;
                            tracing::warn!("{} is invalid ({error}); cannot keep it aside: {e}; shared persistence disabled", path.display());
                        }
                    }
                    serde_json::Map::new()
                }
            },
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    writable = false;
                    tracing::warn!("cannot read {}: {error}; shared persistence disabled", path.display());
                }
                serde_json::Map::new()
            }
        };
        Self { values, path, writable, writer: None }
    }

    fn set(&mut self, key: String, value: Value) -> bool {
        if self.values.get(&key) == Some(&value) {
            return false;
        }
        self.values.insert(key, value);
        if self.writable {
            let (writer, _) = self.writer.get_or_insert_with(|| shared_writer(self.path.clone(), || {}));
            if let Err(error) = writer.send(serde_json::to_string(&self.values).expect("shared values encode as JSON")) {
                tracing::warn!("shared writer stopped: {error}");
            }
        }
        true
    }

    fn finish(&mut self) {
        if let Some((sender, worker)) = self.writer.take() {
            drop(sender);
            if worker.join().is_err() {
                tracing::warn!("shared writer stopped before saving finished");
            }
        }
    }
}

/// Writes each text sent to `path`, newest last. `failed` hears of a write that did not work.
pub(crate) fn shared_writer(path: PathBuf, failed: fn()) -> (std::sync::mpsc::Sender<String>, std::thread::JoinHandle<()>) {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let worker = std::thread::spawn(move || {
        while let Ok(mut text) = rx.recv() {
            // A burst needs only its newest snapshot. Never let an older write land last.
            for newer in rx.try_iter() {
                text = newer;
            }
            if let Err(error) = crate::persist::write_atomic(&path, text) {
                tracing::warn!("cannot write {}: {error}", path.display());
                failed();
            }
        }
    });
    (tx, worker)
}

pub fn request_sender() -> Option<async_channel::Sender<Request>> {
    REQUESTS.get().cloned()
}

pub fn request(r: Request) {
    if let Some(tx) = REQUESTS.get() {
        let _ = tx.try_send(r);
    }
}

thread_local! {
    /// Snapshots the window publishes; mods read them synchronously and
    /// re-render when they change.
    static SNAPSHOT: RefCell<Snapshot> = RefCell::new(Snapshot::default());
    static PANE_VIEWS: RefCell<HashMap<String, gpui::WeakEntity<crate::terminal::TerminalView>>> = RefCell::new(HashMap::new());
    static AGENT_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static SHARED: RefCell<Option<SharedStore>> = const { RefCell::new(None) };
    /// Where key commands for each loaded copy go: (copy, mod, sender).
    static COMMANDS: RefCell<Vec<(u64, String, async_channel::Sender<String>)>> = const { RefCell::new(Vec::new()) };
    /// The copies on screen: only they get commands (a hidden copy kept alive must
    /// not act on the person's keys).
    static SHOWN_COPIES: RefCell<std::collections::HashSet<u64>> = RefCell::new(std::collections::HashSet::new());
    static LIVE_READS: RefCell<HashMap<u64, Weak<RefCell<LiveReads>>>> = RefCell::new(HashMap::new());
    /// Palette rows a copy added at run time (`setPaletteEntries`), with its mod's
    /// name; they go when the copy does (its `LiveReads` is the copy's lifetime).
    static PALETTE_ROWS: RefCell<std::collections::BTreeMap<u64, (Weak<RefCell<LiveReads>>, String, Vec<Value>)>> = RefCell::new(std::collections::BTreeMap::new());
    static REVISIONS: RefCell<HashMap<&'static str, u64>> = RefCell::new(HashMap::new());
    static COPY_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static OVERLAY_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub struct Snapshot {
    pub layout: Value,
    pub layout_options: Value,
    page_sidebar: Value,
    unavailable_layout_options: Value,
    features: Value,
    pub spaces: Value,
    pub machines: Value,
    /// The machines the daemon links to, each as `machine.list` has it.
    pub daemon_machines: Value,
    /// The surface hashes the app has read, so `supports()` answers again when one arrives.
    surfaces: Value,
    /// The agent workspaces of every machine that can start a chat now: { id, machine, name }.
    pub workspaces: Value,
    /// { unread, changed } of the daemon's notification history.
    notifications: Value,
    /// { changed } counts the daemon's `plugin.changed` events and connects.
    plugins: Value,
    /// { changed } counts the share events of every machine, this machine's daemon.json edits and connects.
    sharing: Value,
    pub agents: Value,
    /// Every pane: { pane, terminal, tab, title, cwd, branch, status, app, focused, zoomed }.
    pub panes: Value,
    program_backgrounds: HashMap<String, crate::vt::Rgb>,
    pub terminals: Value,
    pub focused: Value,
    /// Floating blocks by id: { edge, align, vertical }.
    pub floats: Value,
    /// { platform, titlebar, buttons, maximized, fullscreen, active, visible, dev }.
    pub window: Value,
    /// The daemon status last published, so a change to it (the daemon connecting) redraws the mods that read `updates()`.
    updates: Value,
}

impl Default for Snapshot {
    /// Lists start empty, never null, so mods can map over them right away.
    fn default() -> Self {
        Snapshot {
            layout: Value::Null,
            layout_options: json!({}),
            page_sidebar: Value::Null,
            unavailable_layout_options: json!({}),
            features: json!([]),
            spaces: json!([]),
            machines: json!([]),
            daemon_machines: json!([]),
            surfaces: json!([]),
            workspaces: json!([]),
            notifications: json!({ "unread": 0, "badge": 0, "changed": 0 }),
            plugins: json!({ "changed": 0 }),
            sharing: json!({ "changed": 0, "waiting": 0, "on": false }),
            agents: json!([]),
            panes: json!([]),
            program_backgrounds: HashMap::new(),
            terminals: json!([]),
            focused: Value::Null,
            floats: json!({}),
            window: Value::Null,
            updates: Value::Null,
        }
    }
}

/// Replaces one part of the snapshot; returns whether it changed.
fn publish(key: &'static str, set: impl FnOnce(&mut Snapshot) -> (Value, Value)) -> bool {
    publish_changed(key, |snapshot| {
        let (old, new) = set(snapshot);
        old != new
    })
}

fn publish_changed(key: &'static str, set: impl FnOnce(&mut Snapshot) -> bool) -> bool {
    let changed = SNAPSHOT.with(|s| set(&mut s.borrow_mut()));
    if changed {
        REVISIONS.with_borrow_mut(|r| *r.entry(key).or_default() += 1);
    }
    changed
}

pub fn publish_layout(layout: &Node) -> bool {
    let v = serde_json::to_value(layout).unwrap_or(Value::Null);
    fn keys(layout: &Value) -> impl Iterator<Item = &String> {
        layout.get("options").and_then(Value::as_object).into_iter().flat_map(|options| options.keys())
    }
    publish_changed("layout", |snapshot| {
        let old = std::mem::replace(&mut snapshot.layout, v);
        // Object equality ignores the order that Settings shows.
        old != snapshot.layout || keys(&old).ne(keys(&snapshot.layout))
    })
}
/// The shown page's own foldable sidebar, `{ hidden }`, or null when the page has none of its own.
pub fn publish_page_sidebar(v: Value) -> bool {
    publish("pageSidebar", |s| (std::mem::replace(&mut s.page_sidebar, v.clone()), v))
}
pub fn publish_layout_options(v: Value) -> bool {
    publish("layoutOptions", |s| (std::mem::replace(&mut s.layout_options, v.clone()), v))
}
pub fn publish_unavailable_layout_options(v: Value) -> bool {
    publish("unavailableLayoutOptions", |s| (std::mem::replace(&mut s.unavailable_layout_options, v.clone()), v))
}
pub fn publish_features(v: Value) -> bool {
    publish("features", |s| (std::mem::replace(&mut s.features, v.clone()), v))
}
pub fn publish_machines(v: Value) -> bool {
    publish("machines", |s| (std::mem::replace(&mut s.machines, v.clone()), v))
}
pub fn publish_daemon_machines(v: Value) -> bool {
    publish("daemonMachines", |s| (std::mem::replace(&mut s.daemon_machines, v.clone()), v))
}
pub fn publish_surfaces(v: Value) -> bool {
    publish("surfaces", |s| (std::mem::replace(&mut s.surfaces, v.clone()), v))
}
pub fn publish_workspaces(v: Value) -> bool {
    publish("workspaces", |s| (std::mem::replace(&mut s.workspaces, v.clone()), v))
}
/// `updates()` reads the status live; this takes its `daemon` part and only marks a change, so mods that read it redraw.
pub fn publish_updates(v: Value) -> bool {
    publish("updates", |s| (std::mem::replace(&mut s.updates, v.clone()), v))
}
pub fn publish_notifications(v: Value) -> bool {
    publish("notifications", |s| (std::mem::replace(&mut s.notifications, v.clone()), v))
}
/// What mods read as `notifications()` now.
#[cfg(test)]
pub fn published_notifications() -> Value {
    SNAPSHOT.with(|s| s.borrow().notifications.clone())
}
pub fn publish_plugins(changed: u64) -> bool {
    let v = json!({ "changed": changed });
    publish("plugins", |s| (std::mem::replace(&mut s.plugins, v.clone()), v))
}
/// What mods read as `plugins()` now.
#[cfg(test)]
pub fn published_plugins() -> Value {
    SNAPSHOT.with(|s| s.borrow().plugins.clone())
}
pub fn publish_sharing(changed: u64, waiting: usize, on: bool) -> bool {
    let v = json!({ "changed": changed, "waiting": waiting, "on": on });
    publish("sharing", |s| (std::mem::replace(&mut s.sharing, v.clone()), v))
}
/// What mods read as `sharing()` now.
#[cfg(test)]
pub fn published_sharing() -> Value {
    SNAPSHOT.with(|s| s.borrow().sharing.clone())
}
pub fn publish_spaces(v: Value) -> bool {
    publish("spaces", |s| (std::mem::replace(&mut s.spaces, v.clone()), v))
}
pub fn publish_agents(v: Value) -> bool {
    publish("agents", |s| (std::mem::replace(&mut s.agents, v.clone()), v))
}
pub fn panes_scrolled() {
    REVISIONS.with_borrow_mut(|r| *r.entry("panes").or_default() += 1);
}

pub fn track_pane_view(pane: String, view: &gpui::Entity<crate::terminal::TerminalView>) {
    PANE_VIEWS.with_borrow_mut(|views| {
        views.insert(pane, view.downgrade());
    });
}

pub fn untrack_pane_view(pane: &str) {
    PANE_VIEWS.with_borrow_mut(|views| {
        views.remove(pane);
    });
}

pub fn publish_program_backgrounds(backgrounds: HashMap<String, crate::vt::Rgb>) -> bool {
    let changed = SNAPSHOT.with_borrow_mut(|s| {
        if s.program_backgrounds == backgrounds {
            return false;
        }
        s.program_backgrounds = backgrounds;
        true
    });
    if changed {
        REVISIONS.with_borrow_mut(|r| *r.entry("panes").or_default() += 1);
    }
    changed
}

pub fn publish_pane_program_background(pane: &str, color: Option<crate::vt::Rgb>) -> bool {
    let changed = SNAPSHOT.with_borrow_mut(|s| {
        if s.program_backgrounds.get(pane).copied() == color {
            return false;
        }
        if let Some(color) = color {
            s.program_backgrounds.insert(pane.to_owned(), color);
        } else {
            s.program_backgrounds.remove(pane);
        }
        true
    });
    if changed {
        REVISIONS.with_borrow_mut(|r| *r.entry("panes").or_default() += 1);
    }
    changed
}

pub fn publish_panes(v: Value) -> bool {
    publish("panes", |s| (std::mem::replace(&mut s.panes, v.clone()), v))
}
pub fn publish_terminals(mut v: Value) -> bool {
    publish("terminals", |s| {
        let selections: HashMap<_, _> = s.terminals.as_array().into_iter().flatten().filter_map(|t| Some((t["address"].as_str()?, t["selection"].clone()))).collect();
        for terminal in v.as_array_mut().into_iter().flatten() {
            terminal["selection"] = terminal["address"].as_str().and_then(|address| selections.get(address)).cloned().unwrap_or(Value::Null);
        }
        (std::mem::replace(&mut s.terminals, v.clone()), v)
    })
}
/// Only selection changes refresh readers; output and cursor motion do not.
pub fn publish_selection(address: &str, selection: Value) -> bool {
    publish("terminals", |s| {
        let old = s.terminals.clone();
        if let Some(terminal) = s.terminals.as_array_mut().and_then(|list| list.iter_mut().find(|t| t["address"] == address)) {
            terminal["selection"] = selection.clone();
        }
        (old, s.terminals.clone())
    })
}

pub fn publish_focused_selection(selection: Value) -> bool {
    publish("focused", |s| {
        let old = s.focused.clone();
        if s.focused.is_object() {
            s.focused["selection"] = selection;
        }
        (old, s.focused.clone())
    })
}

pub fn terminal_address(word: &str, source: &str) -> Option<String> {
    SNAPSHOT.with(|s| {
        let s = s.borrow();
        let live = s.terminals.as_array()?;
        crate::links::terminal_address(word, source, live.iter().filter_map(|t| t["address"].as_str()))
    })
}

pub fn publish_floats(v: Value) -> bool {
    publish("floats", |s| (std::mem::replace(&mut s.floats, v.clone()), v))
}
pub fn publish_window(v: Value) -> bool {
    publish("window", |s| (std::mem::replace(&mut s.window, v.clone()), v))
}
pub fn publish_focused(mut v: Value) -> bool {
    publish("focused", |s| {
        if v.is_object() {
            v["selection"] = s.focused["selection"].clone();
        }
        (std::mem::replace(&mut s.focused, v.clone()), v)
    })
}

#[derive(Default)]
struct LiveReads(HashMap<&'static str, u64>);

impl LiveReads {
    fn record(&mut self, key: &'static str, revisions: &HashMap<&'static str, u64>) {
        self.0.entry(key).or_insert_with(|| revisions.get(key).copied().unwrap_or(0));
    }

    fn changed(&mut self, revisions: &HashMap<&'static str, u64>) -> bool {
        let mut changed = false;
        for (key, seen) in &mut self.0 {
            let revision = revisions.get(key).copied().unwrap_or(0);
            changed |= *seen != revision;
            *seen = revision;
        }
        changed
    }
}

/// A snapshot value for Rust-side use, recorded as read like `read`.
/// What mods read as `spaces()` now.
#[cfg(test)]
pub fn spaces_for_test() -> Value {
    SNAPSHOT.with(|s| s.borrow().spaces.clone())
}

#[cfg(test)]
pub fn agents_for_test() -> Value {
    SNAPSHOT.with(|s| s.borrow().agents.clone())
}

#[cfg(test)]
pub fn panes_for_test() -> Value {
    SNAPSHOT.with(|s| s.borrow().panes.clone())
}

fn read_value(reads: &RefCell<LiveReads>, key: &'static str, f: impl FnOnce(&Snapshot) -> &Value) -> Value {
    REVISIONS.with_borrow(|r| reads.borrow_mut().record(key, r));
    SNAPSHOT.with(|s| f(&s.borrow()).clone())
}

fn read(reads: &RefCell<LiveReads>, key: &'static str, f: impl FnOnce(&Snapshot) -> &Value) -> HostValue {
    REVISIONS.with_borrow(|r| reads.borrow_mut().record(key, r));
    SNAPSHOT.with(|s| to_host(f(&s.borrow())))
}

/// Records the read and answers with the revision the value has now.
fn read_revision(reads: &RefCell<LiveReads>, key: &'static str) -> HostValue {
    REVISIONS.with_borrow(|r| {
        reads.borrow_mut().record(key, r);
        HostValue::Number(r.get(key).copied().unwrap_or(0) as f64)
    })
}

/// A list all mods read from one locked copy until it is published again.
fn shared_reader(reads: Rc<RefCell<LiveReads>>, key: &'static str, f: fn(&Snapshot) -> &Value) -> impl Fn(&ktrlr_shell::HostArguments) -> Result<SharedValue, HostError> {
    move |_| Ok(SharedValue::new(key, read_revision(&reads, key), move || SNAPSHOT.with_borrow(|s| to_host(f(s)))))
}

/// `panes()`: output and resizing move the scroll numbers without a new revision, so they are part of the version.
/// The program background is not: every change to it counts a revision.
fn shared_panes(reads: &RefCell<LiveReads>) -> SharedValue {
    let revision = read_revision(reads, "panes");
    let scrolls = pane_scrolls();
    let version = HostValue::Array(vec![revision, to_host(&Value::Object(scrolls.clone()))]);
    SharedValue::new("panes", version, move || {
        SNAPSHOT.with_borrow(|snapshot| {
            let mut panes = snapshot.panes.clone();
            for pane in panes.as_array_mut().into_iter().flatten() {
                let id = pane["pane"].as_str().unwrap_or_default();
                let background = snapshot.program_backgrounds.get(id).map(|&crate::vt::Rgb(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"));
                let scroll = scrolls.get(id).cloned();
                pane["program_background"] = json!(background);
                if let Some(scroll) = scroll {
                    pane["scroll"] = scroll;
                }
            }
            to_host(&panes)
        })
    })
}

/// Where each pane with an attached terminal view is scrolled to, null on the alternate screen.
fn pane_scrolls() -> serde_json::Map<String, Value> {
    ktrlr_shell::with_current_app(|cx| {
        PANE_VIEWS.with_borrow(|views| {
            scrolls_by_pane(views.iter().filter_map(|(slot, view)| {
                let view = view.upgrade()?;
                Some((slot.as_str(), view.read(cx).scroll_metrics().map_or(Value::Null, |m| m.json())))
            }))
        })
    })
    .unwrap_or_default()
}

/// A terminal shown in a pane in place of its own (`<pane>#swap`) answers for the pane, in whatever order the slots come.
fn scrolls_by_pane<'a>(slots: impl IntoIterator<Item = (&'a str, Value)>) -> serde_json::Map<String, Value> {
    let mut scrolls = serde_json::Map::new();
    for (slot, scroll) in slots {
        match slot.strip_suffix("#swap") {
            Some(pane) => {
                scrolls.insert(pane.to_owned(), scroll);
            }
            None => {
                scrolls.entry(slot).or_insert(scroll);
            }
        }
    }
    scrolls
}

fn terminal_rows(args: &ktrlr_shell::HostArguments) -> ktrlr_shell::HostResult {
    let terminal = args.string(0)?;
    let from = u64::try_from(args.integer(1)?).map_err(|_| HostError::new("from must be nonnegative"))?;
    let count = u64::try_from(args.integer(2)?).map_err(|_| HostError::new("count must be nonnegative"))?;
    let rows = ktrlr_shell::with_current(|window, cx| {
        let view = SNAPSHOT.with_borrow(|snapshot| {
            let own_pane = snapshot.panes.as_array().into_iter().flatten().find(|p| p["terminal"].as_str() == Some(terminal)).and_then(|p| p["pane"].as_str());
            PANE_VIEWS.with_borrow(|views| {
                views
                    .iter()
                    .filter_map(|(pane, view)| {
                        let view = view.upgrade()?;
                        (view.read(cx).address == terminal).then_some((pane, view))
                    })
                    .max_by_key(|(pane, view)| {
                        let view = view.read(cx);
                        (view.owns_keyboard_focus(window, cx), view.on_screen_this_frame(), own_pane == Some(pane.as_str()))
                    })
                    .map(|(_, view)| view)
            })
        })?;
        // Outside the borrows: a replay can publish, which reads both again.
        Some(view.update(cx, |view, cx| {
            view.replay(cx);
            view.text_rows(from, count)
        }))
    })
    .flatten();

    let Some(rows) = rows else { return Ok(HostValue::Null) };
    let rows_value = rows
        .rows
        .into_iter()
        .map(|row| {
            HostValue::Object(vec![
                (
                    "cells".into(),
                    HostValue::Array(row.cells.into_iter().map(|cell| HostValue::Object(vec![("text".into(), HostValue::Str(cell.text)), ("wide".into(), HostValue::Bool(cell.wide))])).collect()),
                ),
                ("wrapped".into(), HostValue::Bool(row.wrapped)),
            ])
        })
        .collect();
    Ok(HostValue::Object(vec![("total".into(), HostValue::Number(rows.total as f64)), ("rows".into(), HostValue::Array(rows_value))]))
}

/// `updates()`: read live, and recorded so a `publish_updates` change redraws the mod.
fn read_updates(reads: &RefCell<LiveReads>) -> HostValue {
    REVISIONS.with_borrow(|r| reads.borrow_mut().record("updates", r));
    to_host(&crate::update::status())
}

thread_local! {
    static THEMES_SHOWN: RefCell<Option<(Arc<crate::settings::ThemeFiles>, ktrlr_shell::HostValue)>> = const { RefCell::new(None) };
}

/// `themes()` for mods, made again only when a file in the themes folder changes. Settings calls it on every render,
/// whose CPU budget is 50 ms, and reading and resolving every theme file there ran past that on Windows CI
/// (t-7y479lkq), which left Settings showing a stale tree.
fn themes_for_mods() -> ktrlr_shell::HostValue {
    let files = crate::settings::theme_files();
    THEMES_SHOWN.with_borrow_mut(|shown| {
        if let Some((seen, list)) = shown.as_ref()
            && Arc::ptr_eq(seen, &files)
        {
            return list.clone();
        }
        let list: Vec<Value> = crate::settings::themes().into_iter().map(|(name, colors)| json!({ "light": crate::settings::theme_is_light(&name), "name": name, "colors": colors })).collect();
        let list = to_host(&Value::Array(list));
        *shown = Some((files, list.clone()));
        list
    })
}

fn reader(reads: Rc<RefCell<LiveReads>>, key: &'static str, f: fn(&Snapshot) -> &Value) -> impl Fn(&ktrlr_shell::HostArguments) -> ktrlr_shell::HostResult {
    move |_| Ok(read(&reads, key, f))
}

/// Reads in callbacks and child views count too: keep their dependencies until the copy unloads.
pub fn snapshot_changed(copy: u64) -> bool {
    LIVE_READS.with_borrow(|copies| copies.get(&copy).and_then(Weak::upgrade).is_some_and(|reads| REVISIONS.with_borrow(|r| reads.borrow_mut().changed(r))))
}

/// Delivers `command` to every shown copy of `mod`. Returns whether any listens.
pub fn send_command(name: &str, command: &str) -> bool {
    let shown = SHOWN_COPIES.with(|s| s.borrow().clone());
    COMMANDS.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(_, _, tx)| !tx.is_closed());
        let mut any = false;
        for (copy, p, tx) in c.iter() {
            if p == name && shown.contains(copy) {
                any |= tx.try_send(command.to_owned()).is_ok();
            }
        }
        any
    })
}

/// Delivers `command` to one shown copy (the block given the keyboard, not
/// every copy of its mod).
pub fn send_command_to(copy: u64, command: &str) -> bool {
    if !SHOWN_COPIES.with(|s| s.borrow().contains(&copy)) {
        return false;
    }
    COMMANDS.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(_, _, tx)| !tx.is_closed());
        c.iter().any(|(id, _, tx)| *id == copy && tx.try_send(command.to_owned()).is_ok())
    })
}

/// The copies on screen now (`prepare_load` numbers them).
pub fn set_shown_copies(copies: std::collections::HashSet<u64>) {
    SHOWN_COPIES.with(|s| *s.borrow_mut() = copies);
}

pub fn new_overlay_id() -> String {
    OVERLAY_SEQ.with(|s| {
        s.set(s.get() + 1);
        format!("o{}", s.get())
    })
}

/// One loaded copy of a mod: which folder, with which props.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    pub name: String,
    pub props: Value,
}

impl Instance {
    pub fn key(&self) -> String {
        if self.props.is_null() { self.name.clone() } else { format!("{}{}", self.name, self.props) }
    }
}

pub fn to_host(v: &Value) -> HostValue {
    match v {
        Value::Null => HostValue::Null,
        Value::Bool(b) => HostValue::Bool(*b),
        Value::Number(n) => HostValue::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => HostValue::Str(s.clone()),
        Value::Array(a) => HostValue::Array(a.iter().map(to_host).collect()),
        Value::Object(o) => HostValue::Object(o.iter().map(|(k, v)| (k.clone(), to_host(v))).collect()),
    }
}

pub fn from_host(v: &HostValue) -> Value {
    match v {
        HostValue::Null => Value::Null,
        HostValue::Bool(b) => Value::Bool(*b),
        HostValue::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => Value::from(*n as i64),
        HostValue::Number(n) => serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number),
        HostValue::Str(s) => Value::String(s.clone()),
        HostValue::Array(a) => Value::Array(a.iter().map(from_host).collect()),
        HostValue::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), from_host(v))).collect()),
    }
}

pub const DECLARATIONS: &str = include_str!("../defaults/ktrlr.d.ts");

const UI_MODULE: &str = "ktrlr-ui";
const UI_SOURCE: &str = include_str!("../defaults/ktrlr-ui/ktrlr-ui.js");
pub const UI_DECLARATIONS: &str = include_str!("../defaults/ktrlr-ui/ktrlr-ui.d.ts");

/// Gives a mod's policy the shared `ktrlr-ui` helpers, importable from any of its files.
fn with_ui_module(policy: ktrlr_shell::policy::Policy) -> ktrlr_shell::policy::Policy {
    policy.with_source_module(UI_MODULE, UI_SOURCE, UI_DECLARATIONS).expect("ktrlr-ui module is valid")
}

fn strings(v: Option<&HostValue>) -> Vec<String> {
    v.and_then(HostValue::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn opt_str(v: Option<&HostValue>, key: &str) -> Option<String> {
    v.and_then(|o| o.get(key)).and_then(HostValue::as_str).map(str::to_owned)
}

const EXEC_LIMIT: Duration = Duration::from_secs(30);
const EXEC_MAX: Duration = Duration::from_secs(600);
const EXEC_OUTPUT: u64 = 8 << 20;

fn exec_limit(options: Option<&HostValue>) -> Result<Duration, HostError> {
    match options.and_then(|o| o.get("timeout")) {
        // `timeout: undefined` reaches here as Null: both mean the default, as omitting it does.
        None | Some(HostValue::Null) => Ok(EXEC_LIMIT),
        Some(HostValue::Number(ms)) if ms.is_finite() && *ms > 0.0 => Ok(Duration::from_secs_f64(ms.min(EXEC_MAX.as_millis() as f64) / 1000.0)),
        _ => Err(HostError::new("timeout must be a positive number of milliseconds")),
    }
}

fn exec_env(options: Option<&HostValue>) -> Result<Vec<(String, String)>, HostError> {
    let bad = || HostError::new("env must be an object of strings");
    match options.and_then(|o| o.get("env")) {
        None | Some(HostValue::Null) => Ok(Vec::new()),
        Some(HostValue::Object(map)) => map
            .iter()
            .map(|(k, v)| {
                let v = v.as_str().ok_or_else(bad)?;
                if k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
                    return Err(bad());
                }
                Ok((k.clone(), v.to_owned()))
            })
            .collect(),
        Some(_) => Err(bad()),
    }
}

fn wsl_host_command(args: &[String], cwd: Option<&str>) -> Result<std::process::Command, String> {
    let cwd = match cwd {
        Some(path) => crate::wsl::host_path_if_active(Path::new(path))?,
        None => os_home(),
    };
    let mut c = crate::wsl::host_command();
    c.args(args).current_dir(cwd);
    Ok(c)
}

fn exec_output(bytes: &[u8], wsl_list: bool) -> String {
    if wsl_list { crate::wsl::decode_output(bytes) } else { String::from_utf8_lossy(bytes).into_owned() }
}

/// How a mod's `exec` runs one program.
pub(crate) struct ExecOptions {
    pub cwd: Option<String>,
    pub limit: Duration,
    pub stdin: Option<String>,
    pub env: Vec<(String, String)>,
    /// Start from the person's shell environment (`core_bin::login_env`), as a mod's
    /// programs do. The app's own programs and `hc` keep the app's environment, so
    /// HC_SESSION and HOME stay what the app set.
    pub login_env: bool,
}

/// How long a mod's first exec waits for the shell environment before it runs without.
const LOGIN_ENV_WAIT: Duration = Duration::from_secs(5);

impl ExecOptions {
    pub fn new(cwd: Option<String>, limit: Duration) -> Self {
        Self { cwd, limit, stdin: None, env: Vec::new(), login_env: false }
    }
}

/// A program on this computer, in its own session, as a mod runs it.
fn local_command(program: PathBuf, args: &[String], cwd: Option<String>, env: Vec<(String, String)>, login_env: bool) -> std::process::Command {
    let mut c = crate::spawn::detached_command(program);
    if login_env && let Some(shell) = crate::core_bin::login_env(LOGIN_ENV_WAIT) {
        c.envs(shell.iter().map(|(k, v)| (k, v)));
    }
    c.args(args).current_dir(cwd.map(PathBuf::from).unwrap_or_else(home)).envs(env);
    c
}

pub(crate) fn run_blocking(command: &str, args: &[String], cwd: Option<String>, limit: Duration) -> Result<(i32, String, String), String> {
    run_with(command, args, ExecOptions::new(cwd, limit))
}

pub(crate) fn run_with(command: &str, args: &[String], opts: ExecOptions) -> Result<(i32, String, String), String> {
    use std::io::{Read, Write};
    let ExecOptions { cwd, limit, stdin, env, login_env } = opts;
    let wsl_host = cfg!(windows) && (command.eq_ignore_ascii_case("wsl.exe") || command.eq_ignore_ascii_case("wsl"));
    let wsl = wsl_host || crate::wsl::active().is_some();
    if wsl && (stdin.is_some() || !env.is_empty()) {
        return Err("exec's stdin and env are not supported with WSL yet".into());
    }
    // The core may have no `hc` link beside it (a Windows zip has only herdr-core.exe).
    let program = if command == "hc" { crate::core_bin::path() } else { PathBuf::from(command) };
    let mut cmd = if wsl_host {
        wsl_host_command(args, cwd.as_deref())?
    } else if crate::wsl::active().is_some() {
        let mut c = crate::wsl::command(program, cwd.as_deref());
        c.args(args);
        c
    } else {
        local_command(program, args, cwd, env, login_env && command != "hc")
    };
    // Only distro listings use wsl.exe's legacy UTF-16 output. Guest programs
    // return their own bytes, including legitimate UTF-8 NULs and CRLFs.
    let wsl_list = wsl_host && args.first().is_some_and(|a| a == "--list" || a == "-l");
    let mut child =
        crate::spawn::spawn(cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped())).map_err(|e| format!("cannot run {command}: {e}"))?;
    // Its own thread: a child that writes before it reads would fill its output
    // pipe while we block on a full stdin pipe. A child that exits without
    // reading everything is not an error, so a broken pipe is dropped.
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    // Bounded: a chatty command can't fill memory; the rest is drained and dropped.
    let drain = move |r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut r = r;
            let _ = (&mut r).take(EXEC_OUTPUT).read_to_end(&mut buf);
            let _ = std::io::copy(&mut r, &mut std::io::sink());
            exec_output(&buf, wsl_list)
        })
    };
    let out = drain(Box::new(child.stdout.take().unwrap()));
    let err = drain(Box::new(child.stderr.take().unwrap()));
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{command} took longer than {} s and was stopped", limit.as_secs_f64()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    Ok((status.code().unwrap_or(-1), out.join().unwrap_or_default(), err.join().unwrap_or_default()))
}

/// Runs a program on another machine through the core's exec: its exact output.
pub fn run_remote(machine: &str, command: &str, args: &[String], cwd: Option<String>) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    run_remote_with(machine, command, args, ExecOptions::new(cwd, EXEC_LIMIT))
}

/// The `hc exec` arguments that run `command` on `machine`: stdin goes through `-i`, env through `--env`.
fn remote_exec_args(machine: &str, command: &str, args: &[String], opts: &ExecOptions) -> Vec<String> {
    let mut hc_args: Vec<String> = vec!["exec".into(), "--json".into(), "--on".into(), machine.into(), "--timeout".into(), opts.limit.as_secs_f64().to_string()];
    if let Some(c) = &opts.cwd {
        hc_args.extend(["--cwd".into(), c.clone()]);
    }
    for (k, v) in &opts.env {
        hc_args.extend(["--env".into(), format!("{k}={v}")]);
    }
    if opts.stdin.is_some() {
        hc_args.push("--stdin".into());
    }
    hc_args.push("--".into());
    hc_args.push(command.into());
    hc_args.extend(args.iter().cloned());
    hc_args
}

fn run_remote_with(machine: &str, command: &str, args: &[String], opts: ExecOptions) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    use base64::Engine;
    let limit = opts.limit;
    let hc_args = remote_exec_args(machine, command, args, &opts);
    // Let the remote timeout end the program and deliver its result before the wrapper expires.
    let hc = ExecOptions { stdin: opts.stdin, ..ExecOptions::new(None, limit + Duration::from_secs(5)) };
    let (_, out, err) = run_with("hc", &hc_args, hc)?;
    let v: Value = serde_json::from_str(out.trim()).or_else(|_| serde_json::from_str(err.trim())).map_err(|_| format!("hc exec: {}", err.trim()))?;
    if let Some(e) = v.get("error") {
        return Err(e.get("message").and_then(Value::as_str).unwrap_or("hc exec failed").to_owned());
    }
    if v.get("timed_out").and_then(Value::as_bool) == Some(true) {
        return Err(format!("{command} took longer than {} s on {machine} and was stopped", limit.as_secs_f64()));
    }
    let bytes = |k: &str| base64::engine::general_purpose::STANDARD.decode(v.get(k).and_then(Value::as_str).unwrap_or_default()).map_err(|e| e.to_string());
    let code = v.get("code").and_then(Value::as_i64).map_or(-1, |c| c as i32);
    Ok((code, bytes("stdout")?, bytes("stderr")?))
}

/// The agents a machine can start (`knownAgents()`), asked at most once a minute.
pub(crate) fn known_agents(on: Option<String>, catalog: std::collections::BTreeMap<String, Value>) -> Result<Value, String> {
    known_agents_with(on, |on| crate::programs::machine_agents(on, &catalog))
}

fn known_agents_with(on: Option<String>, fetch: impl Fn(Option<&str>) -> Result<Vec<Value>, String>) -> Result<Value, String> {
    type Cache = std::collections::HashMap<Option<String>, (std::time::Instant, Vec<Value>)>;
    static SEEN: std::sync::Mutex<Option<Cache>> = std::sync::Mutex::new(None);
    let cached = SEEN.lock().ok().and_then(|s| s.as_ref()?.get(&on).filter(|(at, _)| at.elapsed().as_secs() < 60).map(|(_, rows)| rows.clone()));
    let rows = match cached {
        Some(rows) => rows,
        None => {
            let rows = fetch(on.as_deref())?;
            if let Ok(mut s) = SEEN.lock() {
                s.get_or_insert_with(std::collections::HashMap::new).insert(on, (std::time::Instant::now(), rows.clone()));
            }
            rows
        }
    };
    Ok(Value::Array(rows))
}

/// A text file on this machine (or inside the active WSL distribution).
fn read_local(path: &str) -> Result<Option<String>, String> {
    crate::mod_files::read(&crate::wsl::host_path_if_active(Path::new(path))?)
}

/// Only open regular files, and return at most one byte over the preview limit.
fn read_remote(machine: &str, path: &str) -> Result<Option<String>, String> {
    read_remote_with(path, |command, args| run_remote(machine, command, args, None))
}

fn windows_preview_path_allowed(path: &str) -> bool {
    if path.starts_with(r"\??\") {
        return false;
    }
    let Some(unc) = path.strip_prefix(r"\\") else { return true };
    let mut parts = unc.split('\\').filter(|part| !part.is_empty());
    let dot_alias = |part: &str| part.trim_end_matches([' ', '.']).is_empty();
    let Some(server) = parts.next() else { return false };
    let share = if matches!(server, "." | "?") {
        let Some(device) = parts.next() else { return false };
        if device.eq_ignore_ascii_case("UNC") {
            if parts.next().is_none_or(dot_alias) {
                return false;
            }
            parts.next()
        } else {
            let file_device = matches!(device.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':'])
                || device.get(..7).is_some_and(|prefix| prefix.eq_ignore_ascii_case("Volume{"))
                    && device.ends_with('}')
                    && device[7..device.len() - 1].bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            if !file_device {
                return false;
            }
            None
        }
    } else {
        if dot_alias(server) {
            return false;
        }
        parts.next()
    };
    if let Some(share) = share {
        let share = share.trim_end_matches([' ', '.']);
        if share.is_empty() || share.eq_ignore_ascii_case("pipe") || share.eq_ignore_ascii_case("IPC$") {
            return false;
        }
    }
    // MSYS can resolve .. above the share or device root before checking the file.
    let mut depth = 0;
    for part in parts {
        match part.trim_end_matches(' ') {
            "" | "." => {}
            ".." if depth == 0 => return false,
            ".." => depth -= 1,
            _ => depth += 1,
        }
    }
    true
}

fn read_remote_with(path: &str, mut run: impl FnMut(&str, &[String]) -> Result<(i32, Vec<u8>, Vec<u8>), String>) -> Result<Option<String>, String> {
    let max = crate::mod_files::LIMIT + 1;
    let windows_path = path.replace('/', "\\");
    let mut native = windows_path.as_str();
    while let Some((_, tail)) = native.split_once("::").filter(|(provider, _)| provider.eq_ignore_ascii_case("FileSystem") || provider.eq_ignore_ascii_case(r"Microsoft.PowerShell.Core\FileSystem")) {
        native = tail;
    }
    let windows_path_allowed = windows_preview_path_allowed(native);
    // Git's sh can expand path arguments before the script runs.
    if !windows_path_allowed {
        let probe = run("sh", &["-c".into(), r#"[ "${OS-}" != Windows_NT ]"#.into()]);
        match probe {
            Ok((0, _, _)) => {}
            Ok(_) => return Ok(None),
            Err(e) if e.starts_with("cannot start sh:") => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    let script = r#"test -f "$1" || { [ "${OS-}" = Windows_NT ] && exit 127; exit 1; }
        exec head -c "$2" -- "$1""#;
    let read = run("sh", &["-c".into(), script.into(), "sh".into(), path.into(), max.to_string()]);
    let use_powershell = match &read {
        Ok((126 | 127, _, _)) => true,
        Err(e) => e.starts_with("cannot start sh:"),
        _ => false,
    };
    let (code, out, _) = if use_powershell {
        if !windows_path_allowed {
            return Ok(None);
        }
        let path = crate::programs::powershell_quote(native);
        let script = format!(
            r#"
            $path = {path}
            if ($path -match '^[a-z]:\\' -or $path.StartsWith('\\')) {{
                try {{ $full = [IO.Path]::GetFullPath($path) }} catch {{ exit 1 }}
                if ($full -match '^[a-z]:\\') {{ $path = '\\?\' + $full }}
                elseif ($full.StartsWith('\\') -and $full -notmatch '^\\\\[?.]\\') {{ $path = '\\?\UNC\' + $full.Substring(2) }}
            }}
            $file = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
            if ($file -isnot [IO.FileInfo]) {{ exit 1 }}
            $reader = [IO.BinaryReader]::new($file.OpenRead())
            try {{ $bytes = $reader.ReadBytes({max}); [Console]::OpenStandardOutput().Write($bytes, 0, $bytes.Length) }}
            finally {{ $reader.Dispose() }}
        "#
        );
        run("powershell.exe", &["-NoProfile".into(), "-Command".into(), script])?
    } else {
        read?
    };
    if code != 0 {
        return Ok(None);
    }
    if out.len() as u64 > crate::mod_files::LIMIT {
        return Err("Text file exceeds 1 MiB".into());
    }
    Ok(Some(String::from_utf8_lossy(&out).into_owned()))
}

fn exec_future(command: String, args: Vec<String>, on: Option<String>, opts: ExecOptions) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    let (tx, rx) = async_channel::bounded(1);
    let run = move || {
        let r = match on {
            Some(m) => run_remote_with(&m, &command, &args, opts).map(|(c, o, e)| (c, String::from_utf8_lossy(&o).into_owned(), String::from_utf8_lossy(&e).into_owned())),
            None => run_with(&command, &args, opts),
        };
        let _ = tx.send_blocking(r);
    };
    #[cfg(not(test))]
    std::thread::spawn(run);
    // GPUI tests cannot be woken from a foreign thread. Queue the real result
    // before polling the receiver, without changing production dispatch.
    #[cfg(test)]
    run();
    async move {
        let (code, stdout, stderr) = rx.recv().await.map_err(|_| HostError::new("the command was lost"))?.map_err(HostError::new)?;
        Ok(HostObject::new().field("code", code as f64).field("stdout", stdout).field("stderr", stderr).into())
    }
}

/// One daemon op for a mod: `{ ok: true, result }`, or `{ ok: false, error: { kind, message, hint, reason, detail } }`. It never rejects, so a mod reads the daemon's own error kinds. `reason` is core's own word for a machine failure (`host_key`, `login_needed`, ...) when the daemon names one. `detail` is the error's structured facts as the daemon sent them, such as the `conflicts` of a refused `branch.sync`.
fn daemon_call_future(method: String, input: Value) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    let (tx, rx) = async_channel::bounded(1);
    let run = move || {
        let _ = tx.send_blocking(crate::daemon::call(&method, input));
    };
    #[cfg(not(test))]
    std::thread::spawn(run);
    #[cfg(test)]
    run();
    async move {
        let answer = rx.recv().await.map_err(|_| HostError::new("the daemon call was lost"))?;
        Ok(to_host(&match answer {
            Ok(result) => json!({ "ok": true, "result": result }),
            Err(e) => json!({ "ok": false, "error": {
                "kind": e.kind().as_str(), "message": e.message, "hint": e.data.hint,
                "reason": e.data.detail.as_ref().and_then(|d| d["reason"].as_str()),
                "detail": e.data.detail,
            } }),
        }))
    }
}

fn settings_frame_declarations() -> String {
    format!("{DECLARATIONS}\nexport function unavailableLayoutOptions(): unknown;")
}

fn module(inst: Instance, copy: u64, dir: &Path) -> HostModule {
    let reads = Rc::new(RefCell::new(LiveReads::default()));
    LIVE_READS.with_borrow_mut(|copies| {
        copies.retain(|_, reads| reads.strong_count() > 0);
        copies.insert(copy, Rc::downgrade(&reads));
    });
    let props = inst.props.clone();
    let mod_id = inst.name.clone();
    // The copy's programs end when its functions go: with the copy, or on a reload.
    let procs = Rc::new(RefCell::new(spawned::Procs::default()));
    let settings_frame = inst.name == "frame-settings";
    let (cmd_tx, commands) = async_channel::unbounded::<String>();
    COMMANDS.with_borrow_mut(|commands| {
        commands.retain(|(_, _, tx)| !tx.is_closed());
        commands.push((copy, inst.name.clone(), cmd_tx));
    });
    let module = HostModule::new("ktrlr")
        .async_function("exec", |a| {
            let command = a.string(0)?.to_owned();
            if checking() {
                tracing::warn!("check: mod exec'd `{command}`; the child runs for real");
            }
            let options = a.get(2);
            let opts = ExecOptions { stdin: opt_str(options, "stdin"), env: exec_env(options)?, login_env: true, ..ExecOptions::new(opt_str(options, "cwd"), exec_limit(options)?) };
            Ok(exec_future(command, strings(a.get(1)), opt_str(options, "on"), opts))
        })
        .async_function("readTextFile", |a| {
            let path = a.string(0)?.to_owned();
            let on = opt_str(a.get(1), "on");
            let read = crate::mod_files::read_with(on, path, |on, path| match on {
                Some(m) => read_remote(m, path),
                None => read_local(path),
            });
            Ok(async move {
                let text = read.recv().await.map_err(|e| HostError::new(e.to_string()))?.map_err(HostError::new)?;
                Ok(text.map(HostValue::from).unwrap_or(HostValue::Null))
            })
        })
        .async_function("writeTextFile", |a| {
            let expected = a.get(2).and_then(|v| match v {
                HostValue::Str(s) => Some(s.clone()),
                _ => None,
            });
            let path = a.string(0)?.to_owned();
            if checking() {
                tracing::warn!("check: mod wrote `{path}`; the write lands for real");
            }
            Ok(crate::mod_files::write_text(path, a.string(1)?.to_owned(), expected))
        })
        .async_function("hc", |a| {
            if checking() {
                tracing::warn!("check: mod called hc; it runs for real");
            }
            Ok(exec_future("hc".into(), strings(a.get(0)), None, ExecOptions::new(None, EXEC_LIMIT)))
        })
        .function("checking", |_| Ok(HostValue::Bool(checking())))
        .function("home", |_| Ok(home().to_string_lossy().into_owned().into()))
        .function("appHome", |_| Ok(app_dir().to_string_lossy().into_owned().into()))
        .function("fonts", |_| {
            crate::settings::await_fonts();
            Ok(to_host(&json!(*FONTS.lock().unwrap())))
        })
        .function("updates", {
            let reads = reads.clone();
            move |_| Ok(read_updates(&reads))
        })
        .function("presentUpdateNotes", |a| {
            crate::update_notes::presented(&strings(a.get(0)));
            Ok(HostValue::Null)
        })
        // Off the window thread: ~170 releases parse and their media is looked up on disk.
        .async_function("releaseNotes", |_| {
            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send_blocking(crate::update_notes::feed());
            });
            Ok(async move {
                let notes = rx.recv().await.map_err(|_| HostError::new("the release notes were lost"))?;
                Ok(to_host(&json!(notes)))
            })
        })
        .async_function("knownAgents", |a| {
            let on = opt_str(a.get(0), "on");
            // The table is loaded on the window thread; workers have only defaults.
            let list = crate::programs::catalog();
            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send_blocking(known_agents(on, list));
            });
            Ok(async move {
                let agents = rx.recv().await.map_err(|_| HostError::new("the agent check was lost"))?.map_err(HostError::new)?;
                Ok(to_host(&agents))
            })
        })
        .async_function("pickFolder", |a| {
            let prompt = a.get(0).map(from_host).and_then(|v| v.get("prompt").and_then(Value::as_str).map(str::to_owned)).unwrap_or_else(|| "Open".into());
            let picked = ktrlr_shell::with_current_app(|cx| cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(prompt.into()) }))
                .ok_or_else(|| HostError::new("no window to pick from"))?;
            Ok(async move {
                let path = picked.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next());
                let Some(path) = path else { return Ok(HostValue::Null) };
                let (tx, rx) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(crate::wsl::linux_path_if_active(&path));
                });
                let path = rx.recv().await.map_err(|e| HostError::new(e.to_string()))?.map_err(HostError::new)?;
                Ok(HostValue::Str(path))
            })
        })
        .async_function("pickFiles", |a| {
            let options = a.get(0);
            let prompt = opt_str(options, "prompt").unwrap_or_else(|| "Open".into());
            let multiple = options.and_then(|o| o.get("multiple")).and_then(HostValue::as_bool).unwrap_or(false);
            let picked = ktrlr_shell::with_current_app(|cx| cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple, prompt: Some(prompt.into()) }))
                .ok_or_else(|| HostError::new("no window to pick from"))?;
            Ok(async move {
                let paths = picked.await.map_err(|_| HostError::new("the file picker was lost"))?.map_err(|error| HostError::new(error.to_string()))?;
                picked_files(paths)
            })
        })
        .function("themes", |_| Ok(themes_for_mods()))
        .function("playSound", |a| {
            crate::sound::play_named(a.string(0)?);
            Ok(HostValue::Null)
        })
        .function("soundProblem", |_| Ok(crate::sound::problem().map_or(HostValue::Null, HostValue::Str)))
        .function("run", |a| {
            let name = a.string(0)?.to_owned();
            let args = a.get(1).map(from_host).unwrap_or(Value::Null);
            if let Some(command) = crate::commands::find(&name) {
                crate::commands::validate_args(command, &args).map_err(HostError::new)?;
            }
            let final_kill = (name == "terminal.kill").then(|| FINAL_KILLS.with_borrow(Clone::clone)).flatten();
            if let Some((core, deadline)) = final_kill {
                if let Err(error) = core.call_timeout(&name, args, deadline.saturating_duration_since(std::time::Instant::now())) {
                    tracing::warn!("final terminal.kill: {error:#}");
                }
            } else {
                request(Request::Run { name, args });
            }
            Ok(HostValue::Null)
        })
        .shared_function("spaces", shared_reader(reads.clone(), "spaces", |s| &s.spaces))
        .function("machines", reader(reads.clone(), "machines", |s| &s.machines))
        .function("workspaces", reader(reads.clone(), "workspaces", |s| &s.workspaces))
        .function("notifications", reader(reads.clone(), "notifications", |s| &s.notifications))
        .function("plugins", reader(reads.clone(), "plugins", |s| &s.plugins))
        .function("sharing", reader(reads.clone(), "sharing", |s| &s.sharing))
        .function("daemonMachines", reader(reads.clone(), "daemonMachines", |s| &s.daemon_machines))
        .async_function("daemonCall", |a| {
            let method = a.string(0)?.to_owned();
            let input = a.get(1).map(from_host).unwrap_or_else(|| json!({}));
            if checking() {
                tracing::warn!("check: mod called the daemon's `{method}`; it runs for real");
            }
            Ok(daemon_call_future(method, input))
        })
        .shared_function("agents", shared_reader(reads.clone(), "agents", |s| &s.agents))
        .shared_function("panes", {
            let reads = reads.clone();
            move |_| Ok(shared_panes(&reads))
        })
        .function("setAgentOrder", |a| {
            AGENT_ORDER.with(|s| *s.borrow_mut() = strings(a.get(0)));
            Ok(HostValue::Null)
        })
        .function("setSectionEmpty", move |a| {
            let empty = matches!(a.get(0), Some(HostValue::Bool(true)));
            request(Request::SectionEmpty { copy, empty });
            Ok(HostValue::Null)
        })
        .function("setSectionHeight", move |a| {
            let height = a.number(0)? as f32;
            if height.is_finite() && height >= 0.0 {
                request(Request::SectionHeight { copy, height });
            }
            Ok(HostValue::Null)
        })
        .function("setWindowTitle", |a| {
            let title = match a.get(0) {
                Some(v) if !v.is_null() => Some(a.string(0)?.to_owned()),
                _ => None,
            };
            request(Request::SetWindowTitle(title));
            Ok(HostValue::Null)
        })
        .function("spawn", {
            let procs = procs.clone();
            move |a| {
                let command = a.string(0)?.to_owned();
                let options = a.get(2);
                if opt_str(options, "on").is_some() {
                    return Err(HostError::new("spawn runs on this computer only for now; use exec with on"));
                }
                if crate::wsl::active().is_some() {
                    return Err(HostError::new("spawn is not supported with WSL yet"));
                }
                if checking() {
                    tracing::warn!("check: mod spawned `{command}`; the child runs for real");
                }
                let (args, cwd, env, name) = (strings(a.get(1)), opt_str(options, "cwd"), exec_env(options)?, command.clone());
                let prepare = move || local_command(PathBuf::from(&name), &args, cwd, env, true);
                // The person's shell can take seconds to answer: its environment is asked for once, at launch.
                if !crate::core_bin::login_env_ready() {
                    return Ok(HostValue::Str(procs.borrow_mut().start_later(prepare, command)));
                }
                procs.borrow_mut().start(prepare(), &command).map(HostValue::Str).map_err(HostError::new)
            }
        })
        .cancellable_async_function("spawnNext", HostValue::Null, {
            let procs = procs.clone();
            move |a| {
                let next = procs.borrow().next(a.string(0)?);
                Ok(async move {
                    let Some(next) = next else { return Ok(HostValue::Null) };
                    Ok(match next.await {
                        None => HostValue::Null,
                        Some(o) => {
                            let mut out = HostObject::new().field("stdout", to_host(&json!(o.stdout))).field("stderr", to_host(&json!(o.stderr)));
                            if o.dropped > 0 {
                                out = out.field("dropped", o.dropped as f64);
                            }
                            if let Some(code) = o.exit {
                                out = out.field("exit", code as f64);
                            }
                            out.into()
                        }
                    })
                })
            }
        })
        .function("spawnWrite", {
            let procs = procs.clone();
            move |a| {
                procs.borrow().write(a.string(0)?, a.string(1)?).map_err(HostError::new)?;
                Ok(HostValue::Null)
            }
        })
        .function("spawnKill", {
            let procs = procs.clone();
            move |a| {
                procs.borrow_mut().kill(a.string(0)?);
                Ok(HostValue::Null)
            }
        })
        .function("setPaletteEntries", {
            let alive = Rc::downgrade(&reads);
            let name = inst.name.clone();
            move |a| {
                let list = a.get(0).map(from_host).unwrap_or(Value::Null);
                let Value::Array(rows) = list else { return Err(HostError::new("setPaletteEntries takes an array of entries")) };
                if rows.len() > MAX_PALETTE_ROWS {
                    return Err(HostError::new(format!("at most {MAX_PALETTE_ROWS} palette entries")));
                }
                let rows: Vec<Value> = rows.into_iter().filter(Value::is_object).collect();
                PALETTE_ROWS.with_borrow_mut(|all| {
                    all.retain(|_, (alive, _, _)| alive.strong_count() > 0);
                    if rows.is_empty() {
                        all.remove(&copy);
                    } else {
                        all.insert(copy, (alive.clone(), name.clone(), rows));
                    }
                });
                Ok(HostValue::Null)
            }
        })
        .function("paletteEntries", |_| Ok(to_host(&palette_rows())))
        .function("modDir", {
            let dir = dir.to_string_lossy().into_owned();
            move |_| Ok(dir.clone().into())
        })
        .function("openPath", |a| {
            let path = crate::wsl::host_path_if_active(Path::new(a.string(0)?)).map_err(HostError::new)?;
            crate::links::open_path(&path).map_err(HostError::new)?;
            Ok(HostValue::Null)
        })
        .function("setBadge", |a| {
            let text = match a.get(0) {
                Some(v) if !v.is_null() => Some(a.string(0)?.to_owned()),
                _ => None,
            };
            request(Request::SetBadge(text));
            Ok(HostValue::Null)
        })
        .function("terminals", reader(reads.clone(), "terminals", |s| &s.terminals))
        .function("terminalRows", terminal_rows)
        .function("focused", reader(reads.clone(), "focused", |s| &s.focused))
        .function("layout", reader(reads.clone(), "layout", |s| &s.layout))
        .function("pageSidebar", reader(reads.clone(), "pageSidebar", |s| &s.page_sidebar))
        .function("layoutOptions", reader(reads.clone(), "layoutOptions", |s| &s.layout_options))
        .function("layouts", |_| Ok(to_host(&json!(crate::window::layout_names()))))
        .function("features", reader(reads.clone(), "features", |s| &s.features))
        .function("supports", {
            let reads = reads.clone();
            move |a| {
                // Read for their live dependencies: the answer changes when a machine's surface does.
                let _ = read_value(&reads, "daemonMachines", |s| &s.daemon_machines);
                let _ = read_value(&reads, "surfaces", |s| &s.surfaces);
                let op = a.string(0)?.to_owned();
                let options = a.get(1).map(from_host).unwrap_or_default();
                let machine = options["on"].as_str().unwrap_or(crate::daemon::LOCAL_MACHINE);
                let answer =
                    crate::daemon::supports(machine, &op, options["field"].as_str()).and_then(|()| options["capability"].as_str().map_or(Ok(()), |c| crate::daemon::supports_capability(machine, c)));
                Ok(to_host(&match answer {
                    Ok(()) => json!({ "supported": true }),
                    Err(reason) => json!({ "supported": false, "reason": reason }),
                }))
            }
        })
        .function("pages", |_| {
            let kinds = crate::pages::kinds();
            Ok(to_host(&Value::Array(crate::pages::load(&kinds).shown(&kinds))))
        })
        .function("views", |_| {
            let views = crate::views::current();
            Ok(to_host(&json!({ "code": views.code, "tasks": views.tasks })))
        })
        .function("pageKinds", |_| {
            let names = crate::window::layout_names();
            Ok(to_host(&Value::Array(crate::features::pages(&names, crate::window::layout_page))))
        })
        .function("viewKinds", {
            let reads = reads.clone();
            move |a| {
                // With a space: only the kinds that open there (Tasks only in a code session).
                let place = a.string(0).ok().map(|id| {
                    use crate::features::Place;
                    let spaces = read_value(&reads, "spaces", |s| &s.spaces);
                    let listed = spaces.as_array().into_iter().flatten().find(|s| s["id"] == id).map(|s| s["session"] == true);
                    // A session with no terminals has no space yet, so the daemon's record decides.
                    crate::daemon::with_sessions(|d| match (d.items.get(id), listed) {
                        (Some(item), _) if item["kind"] == "chat" => Place::Chat,
                        (Some(_), _) | (None, Some(true)) => Place::Code,
                        _ => Place::Terminals,
                    })
                });
                let kinds: Vec<Value> = crate::features::views()
                    .iter()
                    .filter(|v| place.is_none_or(|place| v.fits(place)))
                    .map(|v| json!({ "kind": v.kind, "title": v.title, "icon": v.icon, "svg": v.svg, "where": v.places }))
                    .collect();
                Ok(to_host(&Value::Array(kinds)))
            }
        })
        .function("featureEnabled", {
            let reads = reads.clone();
            move |a| {
                let id = a.string(0)?.to_owned();
                let list = read_value(&reads, "features", |s| &s.features);
                Ok(HostValue::Bool(list.as_array().into_iter().flatten().all(|f| f["id"] != id.as_str() || f["enabled"] == true)))
            }
        })
        .function("modEnabled", {
            let reads = reads.clone();
            move |a| {
                let name = a.string(0)?.to_owned();
                let list = read_value(&reads, "features", |s| &s.features);
                let owned = |f: &Value| f["adds"]["mods"].as_array().is_some_and(|m| m.iter().any(|m| m == name.as_str()));
                Ok(HostValue::Bool(list.as_array().into_iter().flatten().all(|f| f["enabled"] == true || !owned(f))))
            }
        })
        .function("nodeEnabled", {
            let reads = reads.clone();
            move |a| {
                // Read for its live dependency: the answer changes when a feature does.
                let _ = read_value(&reads, "features", |s| &s.features);
                Ok(HostValue::Bool(crate::features::node_enabled(a.string(0)?)))
            }
        })
        .function("commands", |_| {
            let list: Vec<Value> = crate::commands::COMMANDS
                .iter()
                .filter(|c| crate::features::command_enabled(c.name))
                .map(|c| {
                    let args: Vec<Value> = c.args.iter().map(|a| json!({ "name": a.name, "required": a.required })).collect();
                    json!({ "name": c.name, "args": args, "about": c.about })
                })
                .chain(crate::launchers::commands().into_iter().map(|(name, title, about)| json!({ "name": name, "title": title, "args": [], "about": about })))
                .collect();
            Ok(to_host(&Value::Array(list)))
        })
        .function("window", reader(reads.clone(), "window", |s| &s.window))
        .function("theme", |_| Ok(to_host(&serde_json::to_value(&*crate::settings::theme()).unwrap_or(Value::Null))))
        .function("shell", |_| Ok(to_host(&crate::ui::shell::spec())))
        .function("tint", |a| {
            let color = crate::settings::try_color(a.string(0)?).ok_or_else(|| HostError::new("tint takes a theme color name or #rrggbb"))?;
            let level = crate::ui::tokens::Tint::parse(a.string(1)?).ok_or_else(|| HostError::new("tint's level is wash, fill or edge"))?;
            Ok(crate::ui::tokens::tint_hex(color, level).into())
        })
        .function("inkOn", |a| {
            let fill = crate::settings::try_color(a.string(0)?).ok_or_else(|| HostError::new("inkOn takes a theme color name or #rrggbb"))?;
            Ok(crate::ui::button::hex_of(crate::ui::button::ink_on(fill)).into())
        })
        .function("settings", |_| Ok(to_host(&serde_json::to_value(&*crate::settings::get()).unwrap_or(Value::Null))))
        .function("keys", |_| {
            let list: Vec<Value> = crate::keys::listing().iter().map(|(s, k, a)| json!({ "section": s, "keys": k, "action": a })).collect();
            Ok(to_host(&Value::Array(list)))
        })
        .function("openOverlay", |a| {
            let mut spec = from_host(a.value(0)?);
            if spec.get("mod").is_none()
                && let Some(old) = spec.get("piece").cloned()
            {
                spec["mod"] = old;
            }
            if spec.get("mod").and_then(Value::as_str).is_none() && !spec.get("layout").is_some_and(Value::is_object) {
                return Err(HostError::new("openOverlay needs { mod: \"<folder>\" } or { layout: {...} }"));
            }
            let id = new_overlay_id();
            request(Request::OpenOverlay { id: id.clone(), spec });
            Ok(id.into())
        })
        .function("closeOverlay", {
            let own = props.get("overlay").and_then(Value::as_str).map(str::to_owned);
            move |a| {
                let id = a.string(0)?.to_owned();
                let from = (own.as_deref() == Some(id.as_str())).then_some(copy);
                request(Request::CloseOverlay { id, from });
                Ok(HostValue::Null)
            }
        })
        .function("notify", move |a| {
            let n = from_host(a.value(0)?);
            let title = n["title"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| HostError::new("notify needs a title"))?;
            let level = match n["level"].as_str() {
                Some(level @ ("needs" | "error" | "success")) => level,
                _ => "info",
            };
            let params = json!({ "title": title, "body": n["body"].as_str().filter(|b| !b.is_empty()), "level": level, "source": mod_id, "kind": "mod" });
            request(Request::RaiseNotification { params });
            Ok(HostValue::Null)
        })
        .function("placement", {
            let float = props.get("float").and_then(Value::as_str).map(str::to_owned);
            let reads = reads.clone();
            move |_| Ok(float.as_ref().map_or(HostValue::Null, |id| read(&reads, "floats", |s| s.floats.get(id).unwrap_or(&Value::Null))))
        })
        .function("props", move |_| Ok(to_host(&props)))
        .function("shared", |a| {
            let k = a.string(0)?;
            Ok(with_shared(|s| s.values.get(k).map(to_host).unwrap_or(HostValue::Null)))
        })
        .function("setShared", |a| {
            set_shared(a.string(0)?.to_owned(), from_host(a.value(1)?));
            Ok(HostValue::Null)
        })
        .cancellable_async_function("watchFolder", HostValue::Array(vec![]), |a| {
            let path = a.string(0)?.to_owned();
            let executor = if crate::wsl::active().is_some() {
                Some(ktrlr_shell::with_current_app(|cx| cx.background_executor().clone()).ok_or_else(|| HostError::new("no app to watch folders"))?)
            } else {
                None
            };
            Ok(async move {
                let watch = crate::files::next_change(path);
                let result = match executor {
                    Some(executor) => executor.spawn(watch).await,
                    None => watch.await,
                };
                result.map(|v| to_host(&json!(v))).map_err(HostError::new)
            })
        })
        .async_function("nextCommand", move |_| {
            let rx = commands.clone();
            Ok(async move { rx.recv().await.map(HostValue::Str).map_err(|_| HostError::new("ktrlr is shutting down")) })
        });
    let module = shared_components(module);
    if settings_frame {
        module.function("unavailableLayoutOptions", reader(reads, "unavailableLayoutOptions", |s| &s.unavailable_layout_options)).declarations(settings_frame_declarations())
    } else {
        module.declarations(DECLARATIONS)
    }
}

/// The app's own small components, so a mod's badge, chip or section heading is
/// the same element the Rust views draw, in the same theme tokens.
fn shared_components(module: HostModule) -> HostModule {
    use gpui::IntoElement as _;
    let text = |args: &ktrlr_shell::ComponentArgs, key: &str| args.props().get(key).and_then(HostValue::as_str).unwrap_or_default().to_owned();
    module
        .component("Badge", |args, _, _| {
            let count = args.props().get("count").and_then(HostValue::as_number).unwrap_or(0.0).max(0.0) as usize;
            crate::ui::count_badge(count).into_any_element()
        })
        .component("BarButton", move |args, _, _| {
            let count = args.props().get("count").and_then(HostValue::as_number).unwrap_or(0.0).max(0.0) as usize;
            let enabled = args.props().get("enabled").and_then(HostValue::as_bool).unwrap_or(true);
            let tone = if text(&args, "tone") == "danger" { crate::ui::shell::ButtonTone::Danger } else { crate::ui::shell::ButtonTone::Plain };
            let reading = Some(text(&args, "text")).filter(|t| !t.is_empty()).map(gpui::SharedString::from);
            crate::ui::shell::bar_button(args.id().to_owned(), &text(&args, "icon"), text(&args, "label"), count, enabled, tone, reading).into_any_element()
        })
        .component("Chip", move |args, _, _| crate::ui::chip(text(&args, "label"), None, chip_tone(&text(&args, "tone"))).into_any_element())
        .component("SectionLabel", move |args, _, _| crate::ui::section_label(text(&args, "text")).into_any_element())
        .component("SwitchFace", |args, _, _| crate::ui::switch::face(args.props().get("on").and_then(HostValue::as_bool).unwrap_or(false)).into_any_element())
        .component("TagInput", move |args, _, _| {
            let tags = match args.props().get("tags") {
                Some(HostValue::Array(items)) => items.iter().filter_map(HostValue::as_str).map(str::to_owned).collect(),
                _ => Vec::new(),
            };
            let placeholder = Some(text(&args, "placeholder")).filter(|p| !p.is_empty()).unwrap_or_else(|| "Add a tag".to_owned());
            let shared = Some(text(&args, "shared")).filter(|k| !k.is_empty());
            crate::ui::tag_input::ModTagInput { id: args.id().to_owned().into(), tags, placeholder, shared }.into_any_element()
        })
}

/// A mod's chip tone by name; anything else is the quiet neutral chip.
fn chip_tone(name: &str) -> crate::ui::Tone {
    use crate::ui::Tone;
    match name {
        "success" => Tone::Success,
        "accent" => Tone::Accent,
        "warm" => Tone::Warm,
        "danger" => Tone::Danger,
        "outline" => Tone::Outline,
        _ => Tone::Neutral,
    }
}

/// The runtime's base layer, themed from settings.json.
pub fn init(cx: &mut App) {
    ktrlr_shell::init(cx);
    ktrlr_shell::set_markdown_host(cx, crate::markdown::body::for_mods);
    apply_theme(cx);
}

/// Maps the theme onto the tokens mods read through `cx.theme().colors`.
pub fn apply_theme(cx: &mut App) {
    let t = crate::settings::theme();
    let g = |k: &str| t.get(k).cloned().unwrap_or_default();
    let palette = json!({
        "background": g("background"), "foreground": g("foreground"),
        "surface": g("surface"), "surface_foreground": g("foreground"),
        "primary": g("primary"), "primary_foreground": g("primary_foreground"),
        "secondary": g("secondary"), "secondary_foreground": g("secondary_foreground"),
        "muted": g("raised"), "muted_foreground": g("muted"),
        "accent": g("hover"), "accent_foreground": g("foreground"),
        "destructive": g("blocked"), "destructive_foreground": g("background"),
        "border": g("border"), "input": g("input"), "ring": g("ring"),
        "selection": g("selection"),
    });
    match serde_json::from_value::<gpui_base::ColorTokens>(palette) {
        Ok(colors) => {
            let theme = gpui_base::Theme::global_mut(cx);
            theme.appearance = if crate::settings::get().dark { gpui_base::ThemeAppearance::Dark } else { gpui_base::ThemeAppearance::Light };
            theme.tokens.colors = colors;
            let style = text_view_style(theme);
            cx.set_global(gpui_base::TextViewDefaults::new().with_style(style));
        }
        Err(e) => tracing::error!("theme did not map onto mod tokens: {e}"),
    }
}

/// The style every TextView starts from. The Drive reader builds on it (`markdown::typography`).
pub fn text_view_style(theme: &gpui_base::Theme) -> gpui_base::TextViewStyle {
    // Markdown code blocks otherwise sit on gpui-base's `accent`, which
    // is ktrlr's faint `hover`: code read washed out on every surface.
    use gpui::Styled as _;
    let code = gpui::StyleRefinement::default().text_color(crate::settings::color("code_foreground")).rounded(gpui::px(6.0));
    gpui_base::TextViewStyle::from_theme(theme).with_code_background(crate::settings::color("code")).with_code_block(code)
}

fn capabilities() -> Capabilities {
    capabilities_at(home(), app_dir(), false)
}

fn capabilities_at(home: PathBuf, app: PathBuf, read_mods: bool) -> Capabilities {
    let mut read_roots = vec![home];
    if crate::wsl::active().is_some() {
        read_roots.push(os_home());
    }
    if read_mods {
        read_roots.push(app.join("mods"));
    }
    Capabilities::new().read_roots(read_roots).write_roots([app]).execute(ExecuteGrant::Unrestricted).network(NetworkGrant::Unrestricted).storage(true).clipboard_read(true).clipboard_write(true)
}

/// Checks exercise shared state in memory, without reading or writing the person's
/// file. A check still loads the mod for real, so mods are told (`ktrlr.checking()`)
/// and its exec and write side effects warn.
pub fn install_check_policy() {
    CHECKING.with(|c| c.set(true));
    SHARED.with_borrow_mut(|slot| *slot = Some(SharedStore { values: Default::default(), path: app_dir().join("shared.json"), writable: false, writer: None }));
    install_policy();
}

/// What mods may touch, and the `ktrlr` module they import.
pub fn install_policy() -> async_channel::Receiver<Request> {
    ktrlr_shell::policy::update_default(|p| {
        with_ui_module(p.with_capabilities(capabilities()).with_host_module(module(Instance { name: String::new(), props: Value::Null }, 0, &mods_dir())).expect("ktrlr module is valid"))
    });
    let (tx, rx) = async_channel::unbounded();
    let _ = REQUESTS.set(tx);
    rx
}

/// Gives the next mod copy to load a policy of its own: its `ktrlr` module
/// (its props, its identity) and its localStorage file. The shell hands every
/// view a copy of the default, so each copy needs a fresh policy for its host
/// module. Persistent storage is shared by path.
/// Readies the next load of `inst`; returns the copy's number (for commands).
pub fn prepare_load(inst: &Instance, dir: &Path) -> u64 {
    let (copy, policy) = mod_policy(inst, dir);
    ktrlr_shell::policy::set_default(policy);
    copy
}

fn mod_policy(inst: &Instance, dir: &Path) -> (u64, ktrlr_shell::policy::Policy) {
    let copy = COPY_SEQ.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    let path = mod_store_path(&app_dir(), inst);
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let policy = ktrlr_shell::policy::Policy::new()
        .with_application(inst.key())
        .with_log_name(&inst.name)
        // The shipped palette reads manifests even when the app home is outside the login home.
        .with_capabilities(capabilities_at(home(), app_dir(), inst.name == "frame-palette"))
        .with_shared_storage_path(path)
        .with_host_module(module(inst.clone(), copy, dir))
        .expect("ktrlr module is valid");
    let policy = with_ui_module(policy);
    (copy, policy)
}

fn mod_store_path(home: &Path, inst: &Instance) -> PathBuf {
    let file = if inst.props.is_null() {
        "store.json".to_owned()
    } else {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        inst.props.to_string().hash(&mut h);
        format!("store-{:016x}.json", h.finish())
    };
    home.join("data").join(data_name(&inst.name)).join(file)
}

pub fn handle_link(name: &str, dir: &Path, click: &Value, window: &mut gpui::Window, cx: &mut App) -> impl std::future::Future<Output = anyhow::Result<String>> + use<> {
    use std::{
        future::{Future, poll_fn},
        pin::pin,
        task::Poll,
    };
    let (_, policy) = mod_policy(&Instance { name: name.to_owned(), props: Value::Null }, dir);
    let call = ktrlr_shell::ShellRuntime::call_module(dir, "link.js", "handleLink", click, Rc::new(policy), window, cx);
    let timeout = cx.background_executor().timer(Duration::from_secs(30));
    async move {
        let mut call = pin!(call);
        let mut timeout = pin!(timeout);
        poll_fn(|cx| {
            if let Poll::Ready(result) = call.as_mut().poll(cx) {
                return Poll::Ready(result);
            }
            timeout.as_mut().poll(cx).map(|()| Err(anyhow::anyhow!("The link handler did not answer within 30 seconds.")))
        })
        .await
    }
}

pub fn check_link_mod(dir: &Path) -> anyhow::Result<bool> {
    let has_link = dir.join("link.js").is_file();
    let standalone = has_link && !dir.join("main.js").is_file();
    let source = std::fs::read_to_string(dir.join("mod.json"));
    let rules = parse_link_rules(&source, standalone).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(rules.is_empty() || has_link, "mod.json declares link_handlers but link.js is missing");
    let handles_links = standalone || !rules.is_empty();
    if handles_links {
        ktrlr_shell::ShellRuntime::check_module(dir, "link.js", "handleLink")?;
    }
    Ok(handles_links)
}

fn picked_files(paths: Option<Vec<PathBuf>>) -> ktrlr_shell::HostResult {
    let Some(paths) = paths.filter(|paths| !paths.is_empty()) else {
        return Ok(HostValue::Null);
    };
    paths
        .into_iter()
        .map(|path| path.into_os_string().into_string().map(HostValue::Str).map_err(|_| HostError::new("a selected file path is not valid UTF-8")))
        .collect::<Result<Vec<_>, _>>()
        .map(HostValue::Array)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_moves_only_when_the_counter_does() {
        assert!(publish_sharing(3, 0, false));
        assert_eq!(published_sharing(), json!({ "changed": 3, "waiting": 0, "on": false }));
        assert!(!publish_sharing(3, 0, false), "the same count redraws nothing");
        assert!(publish_sharing(4, 0, false));
        assert!(publish_sharing(4, 2, false), "what waits for the host moves it too");
        assert_eq!(published_sharing()["waiting"], json!(2));
        assert!(publish_sharing(4, 2, true), "so does sharing coming on");
        assert_eq!(published_sharing()["on"], json!(true));
    }

    #[test]
    fn plugins_moves_only_when_the_counter_does() {
        assert!(publish_plugins(4));
        assert_eq!(published_plugins(), json!({ "changed": 4 }));
        assert!(!publish_plugins(4), "the same count redraws nothing");
        assert!(publish_plugins(5));
    }

    /// Every home a test could find through the environment holds a features.json
    /// that turns every feature off, a settings.json with a huge zoom and a
    /// working pinned `hc`. A test that read any of them would see them; a Drive
    /// view test must still pass, and nothing may resolve to a path inside them.
    #[test]
    fn tests_never_read_a_real_home() {
        const CHILD: &str = "KTRLR_TEST_POISONED_HOME";
        let all_off = || serde_json::to_string(&crate::features::registry().iter().map(|f| (f.id.clone(), false)).collect::<BTreeMap<_, _>>()).unwrap();
        if std::env::var_os(CHILD).is_none() {
            let poison = crate::test_tmp().join(format!("ktrlr-poisoned-home-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&poison);
            for dir in [poison.clone(), poison.join("ktrlr"), poison.join("ktrlr-dev"), poison.join(".config/ktrlr"), poison.join(".config/ktrlr-dev")] {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("features.json"), all_off()).unwrap();
                std::fs::write(dir.join("settings.json"), r#"{ "zoom": 4 }"#).unwrap();
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let pinned = crate::core_bin::pinned_dir(&poison);
                std::fs::create_dir_all(&pinned).unwrap();
                std::fs::write(pinned.join("hc"), "#!/bin/sh\necho hc 0.1.23\n").unwrap();
                std::fs::set_permissions(pinned.join("hc"), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            for test in ["mods::tests::tests_never_read_a_real_home", "drive_view::tests::results_replace_the_tree_and_escape_brings_it_back"] {
                let out = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", test, "--nocapture", "--test-threads=1"])
                    .env(CHILD, &poison)
                    .env("HOME", &poison)
                    .env("USERPROFILE", &poison)
                    .env("XDG_CONFIG_HOME", &poison)
                    .env("XDG_DATA_HOME", &poison)
                    .env("XDG_RUNTIME_DIR", &poison)
                    .env("KTRLR_APP_HOME", poison.join("ktrlr-dev"))
                    .env("KTRLR_DATA_HOME", &poison)
                    .env("KTRLR_SOCKET", poison.join("daemon.sock"))
                    .env_remove(TEST_APP_HOME)
                    .env_remove("KTRLR_CORE_DIRS")
                    .output()
                    .unwrap();
                let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                assert!(out.status.success() && log.contains("1 passed"), "{test}:\n{log}");
            }
            let _ = std::fs::remove_dir_all(&poison);
            return;
        }
        let poison = PathBuf::from(std::env::var_os(CHILD).unwrap());
        let paths = daemon_paths();
        for path in [app_dir(), home(), crate::core_bin::install_root(), paths.config_home, paths.data_home, paths.run_dir, paths.socket] {
            assert!(!path.starts_with(&poison), "{} is in a real home", path.display());
        }
        crate::features::load().unwrap();
        assert!(crate::features::enabled("sessions"), "features.json came from a real home");
        assert_ne!(std::fs::read_to_string(crate::features::path()).unwrap(), all_off());
        assert_eq!(crate::core_bin::find(None), Ok(None), "the pinned hc came from a real home");
    }

    #[test]
    fn wsl_host_exec_preserves_explicit_cwd_and_guest_output_bytes() {
        let cwd = Path::new(r"C:\Users\Alice Smith\repo");
        let command = wsl_host_command(&["-e".into(), "pwd".into()], Some(cwd.to_str().unwrap())).unwrap();
        assert_eq!(command.get_current_dir(), Some(cwd));
        assert_eq!(exec_output(b"a\0b\r\n", false), "a\0b\r\n");
        let list: Vec<u8> = "Ubuntu\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(exec_output(&list, true), "Ubuntu\n");
    }

    #[test]
    fn link_check_requires_the_named_export_without_running_the_module() {
        let dir = crate::test_tmp().join(format!("ktrlr-link-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("link.js");
        std::fs::write(&entry, "export default function handleLink() {}").unwrap();
        let error = check_link_mod(&dir).unwrap_err().to_string();
        assert!(error.contains("handleLink"), "{error}");

        std::fs::write(
            dir.join("implementation.js"),
            r#"
            throw new Error("dependency ran");
            export function open() { throw new Error("handler ran"); }
        "#,
        )
        .unwrap();
        std::fs::write(
            &entry,
            r#"
            throw new Error("module ran");
            export { open as handleLink } from "./implementation.js";
        "#,
        )
        .unwrap();
        assert!(check_link_mod(&dir).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn plugin_mods_load_as_plugin_name_and_never_shadow_a_shipped_mod() {
        let root = crate::test_tmp().join(format!("ktrlr-plugin-mods-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let make = |dir: &Path, body: &str| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("main.js"), body).unwrap();
        };
        let mods = root.join("mods");
        make(&mods.join("help"), "shipped");
        make(&mods.join("plain"), "shipped");
        let scratch = root.join("scratch/mods");
        make(&scratch.join("plain"), "mine");
        let orchestration = root.join("orchestration/mods");
        make(&orchestration.join("board"), "board");
        make(&orchestration.join("help"), "theirs");
        std::fs::create_dir_all(orchestration.join(".hidden")).unwrap();
        let roots =
            [PluginRoot { plugin: "scratch".into(), mods: Some(scratch.clone()), layouts: None }, PluginRoot { plugin: "orchestration".into(), mods: Some(orchestration.clone()), layouts: None }];

        static SHIPPED: &[(&str, &[u8])] = &[("plain/main.js", b"shipped"), ("bar/main.js", b"shipped"), ("bar/mod.json", br#"{"place":"left"}"#)];
        let shipped = root.join(".shipped/mods");
        ktrlr_shell::embedded::register(shipped.clone(), SHIPPED);

        let scan = |dir: &Path, prefix: &str| scan_dir(dir, prefix, |_| true, &BTreeMap::new());
        let mut found = with_shipped(scan(&mods, ""), scan(&shipped, ""));
        found.extend(roots.iter().flat_map(|root| scan(root.mods.as_ref().unwrap(), &root.prefix())));
        assert_eq!(found.keys().map(String::as_str).collect::<Vec<_>>(), ["bar", "help", "orchestration:board", "orchestration:help", "plain", "scratch:plain"]);
        assert_eq!(found["plain"].dir, mods.join("plain"), "a folder in mods/ shadows the shipped mod, and a plugin's mod never takes a bare name");
        assert_eq!(found["bar"].dir, shipped.join("bar"), "a shipped mod with no folder runs from the binary");
        assert!(found["bar"].has_view && found["bar"].hint.place.as_deref() == Some("left"), "its main.js and mod.json are read from the binary");
        assert_eq!(found["scratch:plain"].dir, scratch.join("plain"));
        assert_eq!(found["orchestration:board"].dir, orchestration.join("board"));

        assert_eq!(mod_dir_in("orchestration:board", &roots), orchestration.join("board"));
        assert_eq!(mod_dir_in("plain", &roots), mods_dir().join("plain"), "a bare name is the app's own mod");
        assert!(!mod_dir_in("off:board", &roots).is_dir(), "a plugin that is off has no mods");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// t-koak80oe: a plugin mod's `svg("mods/<name>/x.svg")` reads its own folder, by its full name or the bare one, and a mod in
    /// `~/.config/ktrlr/mods` still reads from there.
    #[test]
    fn a_plugin_mods_asset_paths_reach_its_own_folder() {
        let root = crate::test_tmp().join(format!("ktrlr-plugin-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let scratch = root.join("scratch/mods");
        let orchestration = root.join("orchestration/mods");
        for dir in [mods.join("help"), mods.join("me"), scratch.join("me"), orchestration.join("probe"), orchestration.join("help")] {
            std::fs::create_dir_all(&dir).unwrap();
        }
        let roots =
            [PluginRoot { plugin: "scratch".into(), mods: Some(scratch.clone()), layouts: None }, PluginRoot { plugin: "orchestration".into(), mods: Some(orchestration.clone()), layouts: None }];
        let at = |path: &str| plugin_asset_in(path, &roots, &mods);
        assert_eq!(at("mods/probe/shield.svg"), Some(orchestration.join("probe/shield.svg")), "a bare name only a plugin has: that plugin's");
        assert_eq!(at("mods/orchestration:probe/icons/a.svg"), Some(orchestration.join("probe/icons/a.svg")), "the full name");
        assert_eq!(at("mods/orchestration:help/x.svg"), Some(orchestration.join("help/x.svg")));
        assert_eq!(at("mods/help/x.svg"), None, "a mod in ~/.config/ktrlr/mods reads from there as before");
        assert_eq!(at("mods/me/x.svg"), None, "a bare name ~/.config/ktrlr/mods has reads from there, though a plugin has one too");
        assert_eq!(at("mods/scratch:me/x.svg"), Some(scratch.join("me/x.svg")));
        for outside in ["icons/ui/x.svg", "mods/probe/../../secret", "mods/probe/", "mods/copy/x.svg", "mods/other:probe/x.svg", "mods/probe"] {
            assert_eq!(at(outside), None, "{outside}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn plugin_layouts_are_plugin_name_and_a_bare_name_is_the_apps() {
        let root = crate::test_tmp().join(format!("ktrlr-plugin-layouts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (scratch, orchestration) = (root.join("scratch/layouts"), root.join("orchestration/layouts"));
        for (dir, name) in [(&scratch, "mine.json"), (&orchestration, "board.json")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        let roots =
            [PluginRoot { plugin: "scratch".into(), mods: None, layouts: Some(scratch.clone()) }, PluginRoot { plugin: "orchestration".into(), mods: None, layouts: Some(orchestration.clone()) }];
        assert_eq!(plugin_layout_file_in("orchestration:board", &roots), Some(orchestration.join("board.json")));
        assert_eq!(plugin_layout_file_in("scratch:mine", &roots), Some(scratch.join("mine.json")));
        assert_eq!(plugin_layout_file_in("mine", &roots), None, "a bare name is the app's own");
        assert!(!plugin_layout_file_in("off:board", &roots).unwrap().exists(), "a plugin that is off has no layouts");
        assert!(valid_piece_name("orchestration:board") && valid_piece_name("code") && !valid_piece_name("a:b:c") && !valid_piece_name(":x"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_into_an_enabled_plugin_gives_way_to_the_plugins_own_mod_and_layout() {
        use std::os::unix::fs::symlink;
        let root = crate::test_tmp().join(format!("ktrlr-plugin-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let plugin = root.join("orchestrator");
        for dir in ["mods/board", "mods/approvals", "layouts"] {
            std::fs::create_dir_all(plugin.join(dir)).unwrap();
        }
        std::fs::write(plugin.join("layouts/board.json"), "{}").unwrap();
        let other = root.join("elsewhere/mods/other");
        std::fs::create_dir_all(&other).unwrap();
        for dir in ["mods", "layouts/.state", "data/board", "data/approvals", "data/orchestration--approvals"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        symlink(plugin.join("mods/board"), home.join("mods/board")).unwrap();
        symlink(plugin.join("mods/approvals"), home.join("mods/approvals")).unwrap();
        symlink(&other, home.join("mods/other")).unwrap();
        symlink(plugin.join("layouts/board.json"), home.join("layouts/board.json")).unwrap();
        std::fs::write(home.join("layouts/.state/board.json"), "{}").unwrap();
        let main = json!({"id": "root", "type": "column", "children": [
            {"id": "b", "type": "block", "content": {"mod": "board"}},
            {"id": "o", "type": "block", "content": {"mod": "other"}}
        ]});
        std::fs::write(home.join("layouts/main.json"), serde_json::to_string_pretty(&main).unwrap()).unwrap();
        let roots = [PluginRoot { plugin: "orchestration".into(), mods: Some(plugin.join("mods")), layouts: Some(plugin.join("layouts")) }];

        let adopted = adopt_plugin_links(&home, &roots, &[]);
        assert_eq!(adopted, Adopted { mods: vec![("board".into(), "orchestration:board".into())], layouts: vec![("board".into(), "orchestration:board".into())] });
        assert!(!home.join("mods/board").exists() && home.join("data/orchestration--board").is_dir() && !home.join("data/board").exists());
        assert!(home.join("mods/approvals").exists() && home.join("data/approvals").is_dir(), "the new name has data already: the link stays");
        assert!(home.join("mods/other").exists(), "a link to a folder no plugin holds stays");
        assert!(!home.join("layouts/board.json").exists() && home.join("layouts/.state/orchestration--board.json").is_file());
        let main: Value = serde_json::from_str(&std::fs::read_to_string(home.join("layouts/main.json")).unwrap()).unwrap();
        assert_eq!((main["children"][0]["content"]["mod"].as_str(), main["children"][1]["content"]["mod"].as_str()), (Some("orchestration:board"), Some("other")));
        assert_eq!(adopt_plugin_links(&home, &roots, &[]).mods, [], "a second pass changes nothing");
        assert_eq!(adopt_plugin_links(&home, &[], &[]), Adopted::default(), "without the plugin nothing is adopted");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migration_renames_move_mod_data_layout_clicks_and_layout_mod_names_once() {
        let home = std::env::temp_dir().join(format!("ktrlr-adopt-moves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for dir in ["layouts/.state", "data/board", "data/notes"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        std::fs::write(home.join("data/board/store.json"), "{}").unwrap();
        std::fs::write(home.join("layouts/.state/triage.json"), "{}").unwrap();
        let main = json!({"id": "root", "type": "column", "children": [{"id": "b", "type": "block", "content": {"mod": "board"}}]});
        std::fs::write(home.join("layouts/main.json"), serde_json::to_string_pretty(&main).unwrap()).unwrap();
        let mods = [("board".to_owned(), "core:board".to_owned())];
        let layouts = [("triage".to_owned(), "core:triage".to_owned())];

        let adopted = adopt_moves(&home, &mods, &layouts);
        assert_eq!(adopted, Adopted { mods: mods.to_vec(), layouts: layouts.to_vec() });
        assert!(home.join("data/core--board/store.json").is_file() && !home.join("data/board").exists());
        assert!(home.join("layouts/.state/core--triage.json").is_file() && !home.join("layouts/.state/triage.json").exists());
        let main: Value = serde_json::from_str(&std::fs::read_to_string(home.join("layouts/main.json")).unwrap()).unwrap();
        assert_eq!(main["children"][0]["content"]["mod"], "core:board");
        assert_eq!(adopt_moves(&home, &mods, &layouts), adopted, "a second pass changes nothing on disk");
        assert!(home.join("data/core--board/store.json").is_file());

        std::fs::create_dir_all(home.join("data/notes")).unwrap();
        std::fs::create_dir_all(home.join("data/core--notes")).unwrap();
        adopt_moves(&home, &[("notes".into(), "core:notes".into())], &[]);
        assert!(home.join("data/notes").is_dir() && home.join("data/core--notes").is_dir(), "data at the new name already: neither folder is touched");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_plugin_mods_data_folder_has_no_colon() {
        let home = Path::new("/home");
        let inst = |name: &str| Instance { name: name.into(), props: Value::Null };
        assert_eq!(mod_store_path(home, &inst("orchestration:board")), home.join("data/orchestration--board/store.json"));
        assert_eq!(mod_store_path(home, &inst("board")), home.join("data/board/store.json"));
    }

    /// `slot_width` is the content, which the slot spaces; `slot_size` is the whole cell, which it does not, and stays
    /// the reading of a mod.json that has only it (40 when neither is there).
    #[test]
    fn slot_width_is_content_and_slot_size_is_the_whole_cell() {
        let hint = |text: &str| serde_json::from_str::<Hint>(text).unwrap().slot_fill("m");
        let fill = |width: f32, cell: bool| crate::layout::SlotMod { name: "m".into(), width, cell };
        assert_eq!(hint(r#"{ "slot": "bar", "slot_width": 28 }"#), fill(28.0, false));
        assert_eq!(hint(r#"{ "slot": "bar", "slot_width": 28, "slot_size": 36 }"#), fill(28.0, false));
        assert_eq!(hint(r#"{ "slot": "bar", "slot_size": 36 }"#), fill(36.0, true));
        assert_eq!(hint(r#"{ "slot": "bar" }"#), fill(SLOT_SIZE, true));
        assert_eq!(hint(r#"{ "slot": "bar", "slot_width": 0, "slot_size": 36 }"#), fill(36.0, true), "a width of 0 is no width");
    }

    #[test]
    fn a_plugin_mod_that_still_says_the_status_slot_fills_the_bar_slot_and_names_the_file() {
        let root = std::env::temp_dir().join(format!("ktrlr-slot-rename-{}", std::process::id()));
        let dir = root.join("approvals");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), "export default class {}").unwrap();
        // The orchestration plugin's manifest, as it is.
        let text = "{\n  \"place\": \"none\",\n  \"slot\": \"status\",\n  \"slot_size\": 60,\n  \"focusable\": true,\n  \"overlay\": { \"kind\": \"popup\", \"width\": 560, \"height\": 520 }\n}";
        std::fs::write(dir.join("mod.json"), text).unwrap();

        let found = scan_dir(&root, "orc:", |_| true, &BTreeMap::new());
        let approvals = &found["orc:approvals"];
        assert_eq!(approvals.hint.slot.as_deref(), Some("bar"));
        assert_eq!(approvals.hint.slot_size, Some(60.0));
        assert_eq!(approvals.renamed, [format!("{}: \"status\" is now \"bar\"", dir.join("mod.json").display())]);
        assert_eq!(std::fs::read_to_string(dir.join("mod.json")).unwrap(), text, "a plugin's file is never written");

        std::fs::write(dir.join("mod.json"), text.replace("status", "bar")).unwrap();
        assert!(scan_dir(&root, "orc:", |_| true, &found)["orc:approvals"].renamed.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scan_and_check_reject_a_broken_manifest_when_the_mod_handles_links() {
        let root = std::env::temp_dir().join(format!("ktrlr-link-manifest-{}", std::process::id()));
        let dir = root.join("example");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), "export default class {}").unwrap();
        std::fs::write(dir.join("mod.json"), r#"{"place":"none",}"#).unwrap();

        let views = scan_dir(&root, "", |_| true, &BTreeMap::new());
        assert!(!check_link_mod(&dir).unwrap(), "a plain view still runs the normal view check");
        assert!(views["example"].manifest_error.is_none());

        std::fs::write(dir.join("link.js"), "export function helper() {}").unwrap();
        assert!(!check_link_mod(&dir).unwrap(), "a view with an ordinary helper still uses the view check");
        let helpers = scan_dir(&root, "", |_| true, &views);
        assert!(helpers["example"].manifest_error.is_none());

        let manifest = dir.join("mod.json");
        std::fs::write(&manifest, r#"{"link_handlers":[{"kind":"url","pattern":"^http://localhost:"}]}"#).unwrap();
        assert!(check_link_mod(&dir).unwrap_err().to_string().contains("handleLink"));

        std::fs::remove_file(dir.join("main.js")).unwrap();
        std::fs::write(&manifest, r#"{"place":"none",}"#).unwrap();
        let error = check_link_mod(&dir).unwrap_err().to_string();
        assert!(error.starts_with("mod.json:"), "{error}");
        let links = scan_dir(&root, "", |_| true, &views);
        assert_eq!(links["example"].manifest_error.as_deref(), Some(error.as_str()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_nonobject_link_manifest_is_rejected_and_keeps_working_rules() {
        let root = std::env::temp_dir().join(format!("ktrlr-link-manifest-object-{}", std::process::id()));
        let dir = root.join("example");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("link.js"), "export function handleLink() {}").unwrap();
        let manifest = dir.join("mod.json");
        std::fs::write(&manifest, r#"{"link_handlers":[{"kind":"url","pattern":"^http://localhost:"}]}"#).unwrap();
        let original = scan_dir(&root, "", |_| true, &BTreeMap::new());
        assert_eq!(original["example"].link_rules.len(), 1);

        for invalid in ["[]", "null", "\"rules\"", "7", "false"] {
            std::fs::write(&manifest, invalid).unwrap();
            let error = "mod.json: expected a top-level object";
            assert_eq!(check_link_mod(&dir).unwrap_err().to_string(), error);
            let found = scan_dir(&root, "", |_| true, &original);
            assert_eq!(found["example"].manifest_error.as_deref(), Some(error));
            assert!(Arc::ptr_eq(&found["example"].link_rules, &original["example"].link_rules));
        }

        std::fs::write(&manifest, "{}").unwrap();
        assert!(check_link_mod(&dir).unwrap());
        let found = scan_dir(&root, "", |_| true, &original);
        assert!(found["example"].link_rules.is_empty());
        assert!(found["example"].manifest_error.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_input_selection_uses_the_theme_selection_colour() {
        let mut tokens = gpui_base::SemanticThemeTokens::default();
        tokens.colors.accent = gpui::hsla(0.1, 0.5, 0.5, 1.0);
        tokens.colors.selection = gpui::hsla(0.6, 0.5, 0.5, 0.3);

        let style = gpui_base::input::InputEditorStyle::default().resolved(&tokens);

        assert_eq!(style.selection, tokens.colors.selection);
    }

    #[test]
    fn remote_preview_falls_back_when_the_shell_reader_is_unavailable() {
        let path = r"C:\test/a [b]'é.txt";
        for shell in [Ok((126, vec![], vec![])), Ok((127, vec![], vec![])), Err("cannot start sh: program not found".into())] {
            let mut commands = [("sh", shell), ("powershell.exe", Ok((0, b"preview".to_vec(), vec![])))].into_iter();
            let text = read_remote_with(path, |command, args| {
                let (expected, result) = commands.next().expect("unexpected remote command");
                assert_eq!(command, expected);
                match command {
                    "sh" => assert_eq!(args[3], path),
                    "powershell.exe" => {
                        assert_eq!(&args[..2], ["-NoProfile", "-Command"]);
                        assert!(args[2].contains(r"$path = 'C:\test\a [b]''é.txt'"));
                    }
                    _ => unreachable!(),
                }
                result
            })
            .unwrap();
            assert_eq!(text.as_deref(), Some("preview"));
            assert!(commands.next().is_none());
        }
    }

    #[test]
    fn remote_preview_returns_shell_reads_misses_and_transport_errors() {
        let long_path = format!("C:/test/{}/{}/README.md", "a".repeat(150), "b".repeat(150));
        for (path, shell, expected) in [
            ("/c/test/README.md", Ok((0, b"preview".to_vec(), vec![])), Ok(Some("preview".into()))),
            (&long_path, Ok((0, b"preview".to_vec(), vec![])), Ok(Some("preview".into()))),
            ("/test/README.md", Ok((1, vec![], vec![])), Ok(None)),
            ("/test/README.md", Err("sh took longer than 30 s".into()), Err("sh took longer than 30 s".into())),
        ] {
            let mut reply = Some(shell);
            let actual = read_remote_with(path, |command, args| {
                assert_eq!(command, "sh");
                assert_eq!(args[3], path);
                reply.take().expect("unexpected retry")
            });
            assert_eq!(actual, expected);
        }
    }

    #[test]
    #[cfg(unix)]
    fn remote_preview_confirms_only_windows_shell_misses() {
        for (os, expected) in [("Windows_NT", Some("preview")), ("Linux", None)] {
            let path = r"C:\test\don't.md";
            let actual = read_remote_with(path, |command, args| {
                if command == "sh" {
                    let output = std::process::Command::new("sh").args(args).env("OS", os).output().unwrap();
                    return Ok((output.status.code().unwrap(), output.stdout, output.stderr));
                }
                assert_eq!(command, "powershell.exe");
                assert!(args[2].contains(r"$path = 'C:\test\don''t.md'"));
                Ok((0, b"preview".to_vec(), vec![]))
            })
            .unwrap();
            assert_eq!(actual.as_deref(), expected);
        }
    }

    #[test]
    fn remote_preview_guards_windows_pipe_paths_before_metadata_checks() {
        for path in [
            r"\\.\pipe\preview",
            r"//localhost/pipe/preview",
            r"\\..\localhost\pipe\preview",
            r"//../localhost/pipe/preview",
            r"\\localhost\\IPC$\preview",
            r"\\localhost\c$\..\pipe\preview",
            r"\\.\C:\..\pipe\preview",
            r"\\.\UNC\localhost\c$\..\pipe\preview",
            r"\\?\UNC\localhost\.\pipe\preview",
            r"FileSystem::\\?\GLOBALROOT\Device\NamedPipe\preview",
            r"FileSystem::FileSystem::\\.\pipe\preview",
            r"Microsoft.PowerShell.Core\FileSystem::FileSystem::\\.\pipe\preview",
            r"\\localhost\pipe\{preview,preview}",
            r"\??\pipe\preview",
        ] {
            let actual = read_remote_with(path, |command, args| {
                assert_eq!(command, "sh");
                assert_eq!(args.len(), 2);
                Ok((1, vec![], vec![]))
            });
            assert_eq!(actual, Ok(None), "{path}");
        }
        for path in [r"C:\pipe\file", r"\\server\share\folder\..\pipe\file", r"\\?\C:\pipe\file", r"\\?\UNC\server\share\file"] {
            assert!(windows_preview_path_allowed(path), "{path}");
        }
    }

    #[test]
    fn picked_files_keep_the_pickers_order_and_cancel_is_null() {
        let picked = picked_files(Some(vec!["/b/2.txt".into(), "/a/1.txt".into()])).unwrap();
        assert_eq!(from_host(&picked), json!(["/b/2.txt", "/a/1.txt"]));
        assert_eq!(picked_files(None).unwrap(), HostValue::Null);
        assert_eq!(picked_files(Some(vec![])).unwrap(), HostValue::Null);
    }

    #[cfg(unix)]
    #[test]
    fn picked_files_rejects_a_path_that_would_name_a_different_file_after_conversion() {
        use std::os::unix::ffi::OsStringExt;

        let exact = "/a/bad-\u{fffd}.txt";
        let invalid = std::ffi::OsString::from_vec(b"/a/bad-\xff.txt".to_vec());
        let picked = picked_files(Some(vec![exact.into()])).unwrap();
        assert_eq!(from_host(&picked), json!([exact]));
        assert!(picked_files(Some(vec![exact.into(), invalid.into()])).is_err());
    }

    #[test]
    fn exec_timeout_defaults_caps_and_rejects_invalid_values() {
        assert_eq!(exec_limit(None).unwrap(), EXEC_LIMIT);
        assert_eq!(exec_limit(Some(&HostObject::new().field("timeout", HostValue::Null).into())).unwrap(), EXEC_LIMIT);
        let options = |ms| HostObject::new().field("timeout", ms).into();
        assert_eq!(exec_limit(Some(&options(1250.0))).unwrap(), Duration::from_millis(1250));
        assert_eq!(exec_limit(Some(&options(900_000.0))).unwrap(), EXEC_MAX);
        for ms in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(exec_limit(Some(&options(ms))).is_err());
        }
        assert!(exec_limit(Some(&HostObject::new().field("timeout", "30").into())).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn exec_feeds_stdin_and_sets_env() {
        let big = "x".repeat(1 << 20);
        let opts = ExecOptions { stdin: Some(big.clone()), ..ExecOptions::new(None, Duration::from_secs(10)) };
        let (code, stdout, _) = run_with("cat", &[], opts).unwrap();
        assert_eq!((code, stdout.len()), (0, big.len()), "stdin larger than a pipe buffer must arrive whole");
        let opts = ExecOptions { env: vec![("KTRLR_TEST_EXEC_ENV".into(), "a b=c".into())], ..ExecOptions::new(None, Duration::from_secs(5)) };
        let (_, stdout, _) = run_with("sh", &["-c".into(), "printf %s \"$KTRLR_TEST_EXEC_ENV\"".into()], opts).unwrap();
        assert_eq!(stdout, "a b=c");
        let opts = ExecOptions { stdin: Some("ignored".into()), ..ExecOptions::new(None, Duration::from_secs(5)) };
        assert_eq!(run_with("true", &[], opts).unwrap().0, 0, "a child that never reads its stdin still finishes");
    }

    #[test]
    fn remote_exec_passes_stdin_and_env_to_hc_exec() {
        let plain = remote_exec_args("box", "ls", &["-la".into()], &ExecOptions::new(None, Duration::from_secs(30)));
        assert_eq!(plain, ["exec", "--json", "--on", "box", "--timeout", "30", "--", "ls", "-la"]);
        let opts = ExecOptions { stdin: Some("in".into()), env: vec![("A".into(), "1".into()), ("B".into(), "x=y".into())], ..ExecOptions::new(Some("/srv".into()), Duration::from_millis(1500)) };
        assert_eq!(remote_exec_args("box", "orc", &[], &opts), ["exec", "--json", "--on", "box", "--timeout", "1.5", "--cwd", "/srv", "--env", "A=1", "--env", "B=x=y", "--stdin", "--", "orc"]);
    }

    #[test]
    fn palette_rows_carry_their_mod_and_go_with_their_copy() {
        let copy = Rc::new(RefCell::new(LiveReads::default()));
        PALETTE_ROWS.with_borrow_mut(|all| {
            all.insert(7001, (Rc::downgrade(&copy), "docker".into(), vec![json!({ "title": "Restart web", "command": "docker.restart" })]));
        });
        assert_eq!(palette_rows(), json!([{ "title": "Restart web", "command": "docker.restart", "mod": "docker" }]));
        drop(copy);
        assert_eq!(palette_rows(), json!([]), "a closed copy's rows go");
        assert!(PALETTE_ROWS.with_borrow(|all| all.is_empty()));
    }

    #[test]
    fn exec_env_takes_only_an_object_of_strings() {
        let env = |v: HostValue| exec_env(Some(&HostObject::new().field("env", v).into()));
        assert_eq!(env(HostObject::new().field("A", "1").into()).unwrap(), [("A".to_owned(), "1".to_owned())]);
        assert!(env(HostValue::Null).unwrap().is_empty());
        assert!(env(HostObject::new().field("A", 1.0).into()).is_err());
        assert!(env(HostObject::new().field("A=B", "1").into()).is_err());
        assert!(env(HostObject::new().field("", "1").into()).is_err());
        assert!(env("A=1".into()).is_err());
    }

    #[test]
    fn hc_runs_the_core_the_app_uses_even_without_an_hc_link() {
        const CHILD: &str = "KTRLR_TEST_HC_IS_THE_CORE";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "mods::tests::hc_runs_the_core_the_app_uses_even_without_an_hc_link", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        let dir = std::env::temp_dir().join(format!("ktrlr-hc-is-the-core-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        let core = {
            use std::os::unix::fs::PermissionsExt;
            let core = dir.join("herdr-core");
            std::fs::write(&core, "#!/bin/sh\necho \"the chosen core: $*\"\n").unwrap();
            std::fs::set_permissions(&core, std::fs::Permissions::from_mode(0o755)).unwrap();
            core
        };
        #[cfg(windows)]
        let core = {
            let core = dir.join("herdr-core.cmd");
            std::fs::write(&core, "@echo the chosen core: %*\r\n").unwrap();
            core
        };
        crate::core_bin::use_core(core);
        let (code, stdout, stderr) = run_blocking("hc", &["ls".into()], None, Duration::from_secs(5)).unwrap();
        assert_eq!((code, stdout.trim()), (0, "the chosen core: ls"), "{stderr}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn exec_uses_the_requested_deadline_and_reports_it() {
        let args = ["-c".into(), "sleep 0.15; printf done".into()];
        let error = run_blocking("sh", &args, None, Duration::from_millis(30)).unwrap_err();
        assert!(error.contains("0.03 s"), "{error}");
        let (code, stdout, _) = run_blocking("sh", &args, None, Duration::from_secs(2)).unwrap();
        assert_eq!((code, stdout.as_str()), (0, "done"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn exec_keeps_a_background_job_running() {
        const CHILD: &str = "KTRLR_TEST_BACKGROUND_EXEC";
        if std::env::var_os(CHILD).is_some() {
            let args = ["--noprofile", "--norc", "-ic", "printf ready"].map(String::from);
            let (code, stdout, stderr) = run_blocking("/bin/bash", &args, None, Duration::from_secs(2)).unwrap();
            assert_eq!((code, stdout.as_str()), (0, "ready"), "{stderr}");
            return;
        }

        // util-linux `script` gives Bash a real controlling PTY; some desktops don't have it.
        if std::process::Command::new("script").arg("--version").output().is_err() {
            eprintln!("skipped: util-linux script is not installed");
            return;
        }
        // Give Bash a real controlling PTY and run the test in a background job.
        let output = std::process::Command::new("timeout")
            .args([
                "15s",
                "script",
                "-qec",
                r#"exec /bin/bash --noprofile --norc -mc '
                    "$KTRLR_TEST_BINARY" --exact mods::tests::exec_keeps_a_background_job_running &
                    child=$!
                    wait "$child"
                    status=$?
                    if [ "$status" -ne 0 ]; then
                        jobs -l
                        kill -KILL -- "-$child" 2>/dev/null || :
                    fi
                    exit "$status"
                '"#,
                "/dev/null",
            ])
            .env(CHILD, "1")
            .env("KTRLR_TEST_BINARY", std::env::current_exe().unwrap())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "background job: {}\n{}{}", output.status, String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    }

    #[cfg(unix)]
    #[gpui::test]
    async fn exec_returns_real_output_and_errors_under_the_test_scheduler(_cx: &mut gpui::TestAppContext) {
        let result = exec_future("sh".into(), vec!["-c".into(), "printf out; printf err >&2; exit 7".into()], None, ExecOptions::new(None, EXEC_LIMIT)).await.unwrap();
        assert!(matches!(result.get("code"), Some(HostValue::Number(7.0))));
        assert!(matches!(result.get("stdout"), Some(HostValue::Str(s)) if s == "out"));
        assert!(matches!(result.get("stderr"), Some(HostValue::Str(s)) if s == "err"));
        assert!(exec_future("ktrlr_test_missing_command_638".into(), vec![], None, ExecOptions::new(None, EXEC_LIMIT)).await.is_err());
        let error = exec_future("sh".into(), vec!["-c".into(), "sleep 0.15; printf late".into()], None, ExecOptions::new(None, Duration::from_millis(30))).await.unwrap_err();
        assert!(error.to_string().contains("0.03 s"), "{error}");
    }

    #[test]
    fn the_theme_list_for_mods_follows_an_edited_theme_file() {
        std::thread::spawn(|| {
            let name = format!("cache-probe-{}", std::process::id());
            let path = app_dir().join("themes").join(format!("{name}.json"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let theme = |background: &str| json!({"background": background, "foreground": "#808080", "selection": "#404040", "ansi": vec!["#000000"; 16]});
            let light = |name: &str| {
                crate::settings::publish_theme_files(crate::settings::read_theme_files(Duration::from_secs(60)));
                let list = from_host(&themes_for_mods());
                list.as_array().unwrap().iter().find(|t| t["name"] == name).map(|t| t["light"].clone())
            };
            std::fs::write(&path, theme("#000000").to_string()).unwrap();
            assert_eq!(light(&name), Some(json!(false)));
            let mut edited = theme("#ffffff");
            edited["colors"] = json!({"accent": "#123456"});
            std::fs::write(&path, edited.to_string()).unwrap();
            assert_eq!(light(&name), Some(json!(true)), "an edited file is read again");
            std::fs::remove_file(&path).unwrap();
            assert_eq!(light(&name), None, "a removed file goes");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn live_reads_ignore_unread_inputs_and_keep_pending_changes() {
        let mut revisions = HashMap::new();
        let mut list = LiveReads::default();
        let mut chrome = LiveReads::default();
        list.record("agents", &revisions);
        chrome.record("layout", &revisions);
        revisions.insert("terminals", 1);
        assert!(!list.changed(&revisions));
        assert!(!chrome.changed(&revisions));
        revisions.insert("agents", 1);
        // A callback reading the new snapshot must not swallow a pending redraw.
        list.record("agents", &revisions);
        assert!(list.changed(&revisions));
        assert!(!chrome.changed(&revisions));
        assert!(!list.changed(&revisions));
        // Dependencies first read by a child or a callback remain subscribed.
        list.record("focused", &revisions);
        revisions.insert("focused", 1);
        assert!(list.changed(&revisions));
    }

    #[test]
    fn selection_snapshots_survive_core_refresh() {
        std::thread::spawn(|| {
            let list = json!([{"address":"t1"}, {"address":"t2"}]);
            publish_terminals(list.clone());
            let selection = json!({"start":{"row":5,"col":2},"end":{"row":1,"col":8}});
            publish_selection("t1", selection.clone());
            publish_terminals(list);
            SNAPSHOT.with_borrow(|s| {
                assert_eq!(s.terminals[0]["selection"], selection);
                assert_eq!(s.terminals[1]["selection"], Value::Null);
            });
            publish_selection("t1", Value::Null);
            SNAPSHOT.with_borrow(|s| assert_eq!(s.terminals[0]["selection"], Value::Null));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn panes_expose_program_background_without_a_window_scope() {
        std::thread::spawn(|| {
            publish_panes(json!([{"pane":"p1"}, {"pane":"p2"}]));
            assert!(publish_pane_program_background("p1", Some(crate::vt::Rgb(24, 87, 149))));
            assert_eq!(
                shared_panes(&RefCell::new(LiveReads::default())).into_value(),
                to_host(&json!([
                    {"pane":"p1", "program_background":"#185795"},
                    {"pane":"p2", "program_background":null},
                ]))
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_swapped_in_terminal_gives_its_panes_scroll_numbers_in_either_order() {
        let own = ("p1", json!({"total": 10}));
        let swapped_in = ("p1#swap", json!({"total": 90}));
        let other = ("p2", Value::Null);
        for slots in [[own.clone(), swapped_in.clone(), other.clone()], [other, swapped_in, own]] {
            assert_eq!(Value::Object(scrolls_by_pane(slots)), json!({"p1": {"total": 90}, "p2": null}));
        }
    }

    #[test]
    fn each_change_to_a_shared_list_gives_it_a_new_version() {
        std::thread::spawn(|| {
            let reads = Rc::new(RefCell::new(LiveReads::default()));
            let version = |list: &str| match list {
                "spaces" => shared_reader(reads.clone(), "spaces", |s| &s.spaces)(&Default::default()).unwrap().version().clone(),
                "agents" => shared_reader(reads.clone(), "agents", |s| &s.agents)(&Default::default()).unwrap().version().clone(),
                _ => shared_panes(&reads).version().clone(),
            };
            type Change = (&'static str, fn() -> bool);
            let changes: [Change; 6] = [
                ("spaces", || publish_spaces(json!([{"id":"s1"}]))),
                ("agents", || publish_agents(json!([{"address":"t1"}]))),
                ("panes", || publish_panes(json!([{"pane":"p1"}]))),
                ("panes", || publish_pane_program_background("p1", Some(crate::vt::Rgb(24, 87, 149)))),
                ("panes", || publish_program_backgrounds(HashMap::from([("p1".into(), crate::vt::Rgb(173, 55, 79))]))),
                ("panes", || publish_pane_program_background("p1", None)),
            ];
            for (i, (list, change)) in changes.into_iter().enumerate() {
                let before = version(list);
                assert_eq!(before, version(list), "change {i}: a read alone keeps the copy");
                assert!(change(), "change {i}");
                assert_ne!(before, version(list), "change {i} to {list}");
                let after = version(list);
                assert!(!change(), "change {i} a second time moves nothing");
                assert_eq!(after, version(list), "change {i} a second time");
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_daemon_that_connects_later_redraws_the_mods_that_read_updates() {
        std::thread::spawn(|| {
            let starting = serde_json::to_value(crate::daemon::Status { state: "starting", ..Default::default() }).unwrap();
            let connected = serde_json::to_value(crate::daemon::Status { state: "connected", version: Some("0.1.0".into()), ..Default::default() }).unwrap();
            publish_updates(starting.clone());
            let reads = Rc::new(RefCell::new(LiveReads::default()));
            LIVE_READS.with_borrow_mut(|copies| {
                copies.insert(1, Rc::downgrade(&reads));
            });
            read_updates(&reads);
            assert!(!publish_updates(starting));
            assert!(!snapshot_changed(1), "the same state redraws nothing");
            assert!(publish_updates(connected.clone()));
            assert!(snapshot_changed(1), "a reader of updates() redraws when the daemon connects");
            assert!(!publish_updates(connected));
            assert!(!snapshot_changed(1));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn equal_snapshots_do_not_refresh_readers() {
        std::thread::spawn(|| {
            let reads = Rc::new(RefCell::new(LiveReads::default()));
            LIVE_READS.with_borrow_mut(|copies| {
                copies.insert(1, Rc::downgrade(&reads));
            });
            read(&reads, "agents", |s| &s.agents);
            assert!(!snapshot_changed(1));
            assert!(!publish_agents(json!([])));
            assert!(!snapshot_changed(1));
            assert!(publish_terminals(json!([{"address":"t1"}])));
            assert!(!snapshot_changed(1));
            assert!(publish_agents(json!([{"address":"t1","status":"working"}])));
            assert!(snapshot_changed(1));
            assert!(!snapshot_changed(1));
            assert!(!publish_agents(json!([{"address":"t1","status":"working"}])));
            assert!(!snapshot_changed(1));
            drop(reads);
            assert!(!snapshot_changed(1));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn loading_copies_reclaims_closed_command_channels_without_dispatch() {
        std::thread::spawn(|| {
            let inst = Instance { name: "test".into(), props: Value::Null };
            let live = module(inst.clone(), 1, &mods_dir());
            for copy in 2..102 {
                drop(module(inst.clone(), copy, &mods_dir()));
                COMMANDS.with_borrow(|commands| assert!(commands.len() <= 2));
            }
            drop(live);
            let last = module(inst, 102, &mods_dir());
            COMMANDS.with_borrow(|commands| assert_eq!(commands.len(), 1));
            drop(last);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn keyboard_focus_is_opt_in_and_commands_only_reach_the_shown_copy() {
        for metadata in [json!({}), json!({"focusable": false})] {
            assert!(!serde_json::from_value::<Hint>(metadata).unwrap().focusable);
        }
        assert!(serde_json::from_value::<Hint>(json!({"focusable": true})).unwrap().focusable);

        let (first_tx, first) = async_channel::unbounded();
        let (second_tx, second) = async_channel::unbounded();
        let (hidden_tx, hidden) = async_channel::unbounded();
        COMMANDS.with_borrow_mut(|c| *c = vec![(1, "same-mod".into(), first_tx), (2, "same-mod".into(), second_tx), (3, "same-mod".into(), hidden_tx)]);
        set_shown_copies([1, 2].into());
        assert!(send_command_to(2, "focus"));
        assert_eq!(second.try_recv().unwrap(), "focus");
        assert!(first.is_empty());
        assert!(hidden.is_empty());
        assert!(!send_command_to(3, "focus"));
        assert!(!send_command_to(99, "focus"));
        // Existing mod key bindings still broadcast to every shown copy.
        assert!(send_command("same-mod", "existing-key"));
        assert_eq!(first.try_recv().unwrap(), "existing-key");
        assert_eq!(second.try_recv().unwrap(), "existing-key");
        assert!(hidden.is_empty());
        COMMANDS.with_borrow_mut(Vec::clear);
        set_shown_copies(Default::default());
    }

    #[test]
    fn known_agents_asks_each_machine_once_a_minute() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let fetch = |on: Option<&str>| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![json!({"key": on.unwrap_or("local"), "installed": true})])
        };
        let machine = Some("known-agents-cache-test".to_owned());
        assert_eq!(known_agents_with(machine.clone(), fetch).unwrap()[0]["key"], "known-agents-cache-test");
        known_agents_with(machine, fetch).unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_test_thread_s_shared_values_never_reach_another_test_thread() {
        set_shared("isolation.probe".into(), json!({ "hidden": true }));
        finish_shared();
        assert_eq!(std::thread::spawn(|| shared("isolation.probe")).join().unwrap(), None);
        set_shared("isolation.probe".into(), Value::Null);
    }

    #[test]
    fn shared_bursts_persist_only_complete_snapshots_and_finish_at_final_state() {
        let root = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
        let dir = root.join(format!("ktrlr-shared-stress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.json");
        let reading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let reader = {
            let path = path.clone();
            let reading = reading.clone();
            std::thread::spawn(move || {
                while reading.load(std::sync::atomic::Ordering::Relaxed) {
                    match std::fs::read(&path) {
                        Ok(bytes) => {
                            serde_json::from_slice::<Value>(&bytes).unwrap();
                        }
                        // Windows refuses to open a file while a rename replaces it. The reader
                        // got no bytes, so that is not a torn snapshot.
                        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied => {}
                        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
                    }
                    std::thread::yield_now();
                }
            })
        };
        let expected = std::thread::spawn(move || {
            SHARED.with_borrow_mut(|s| *s = Some(SharedStore::load(path)));
            for i in 0..2000 {
                set_shared("changing".into(), json!("x".repeat(if i % 2 == 0 { 16000 } else { 3 })));
                set_shared("revision".into(), json!(i));
            }
            set_shared("final".into(), json!(true));
            finish_shared();
            with_shared(|s| s.values.clone())
        })
        .join()
        .unwrap();
        reading.store(false, std::sync::atomic::Ordering::Relaxed);
        reader.join().unwrap();
        let actual: serde_json::Map<String, Value> = serde_json::from_slice(&std::fs::read(dir.join("shared.json")).unwrap()).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_shared_file_is_kept_before_starting_empty() {
        let root = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
        let dir = root.join(format!("ktrlr-shared-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.json");
        let corrupt = b"{\"kept\":true} old snapshot tail";
        std::fs::write(&path, corrupt).unwrap();
        let store = SharedStore::load(path.clone());
        assert!(store.values.is_empty());
        assert!(store.writable);
        assert!(!path.exists());
        let backup = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with("shared.json.corrupt-"));
        assert_eq!(std::fs::read(&backup).unwrap(), corrupt);
        crate::persist::write_atomic(&path, "{}").unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), corrupt);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn navigation_follows_mod_order() {
        let available = || vec!["t1".into(), "t2".into(), "t3".into()];
        AGENT_ORDER.with(|s| s.borrow_mut().clear());
        assert_eq!(agent_order(available()), available());
        AGENT_ORDER.with(|s| *s.borrow_mut() = vec!["t3".into(), "gone".into(), "t1".into(), "t3".into()]);
        assert_eq!(agent_order(available()), vec!["t3", "t1", "t2"]);
        assert!(agent_order(Vec::new()).is_empty());
        AGENT_ORDER.with(|s| *s.borrow_mut() = vec!["t2".into(), "t1".into(), "t3".into()]);
        assert_eq!(agent_order(available()), vec!["t2", "t1", "t3"]);
        AGENT_ORDER.with(|s| s.borrow_mut().clear());
    }

    #[test]
    fn agent_order_still_covers_every_agent() {
        let available = || vec!["t1".into(), "t2".into(), "t3".into(), "t4".into()];
        // A list that shows two agents publishes them first; the rest follow in model order.
        AGENT_ORDER.with(|s| *s.borrow_mut() = vec!["t3".into(), "t1".into()]);
        assert_eq!(agent_order(available()), vec!["t3", "t1", "t2", "t4"]);
        AGENT_ORDER.with(|s| s.borrow_mut().clear());
    }

    #[test]
    fn an_added_file_makes_a_shipped_mod_edited() {
        let dir = std::env::temp_dir().join(format!("ktrlr-shipped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("icons")).unwrap();
        std::fs::write(dir.join("main.js"), "a").unwrap();
        std::fs::write(dir.join("icons/x.svg"), "b").unwrap();
        let files: Files = [("main.js".to_owned(), fingerprint(b"a")), ("icons/x.svg".to_owned(), fingerprint(b"b"))].into();
        assert!(as_shipped(&dir, &files));
        std::fs::write(dir.join("gpui-kit.d.ts"), "generated").unwrap();
        std::fs::write(dir.join("jsconfig.json"), "generated").unwrap();
        assert!(as_shipped(&dir, &files));
        std::fs::write(dir.join(".DS_Store"), "finder").unwrap();
        std::fs::create_dir(dir.join(".vscode")).unwrap();
        std::fs::write(dir.join(".vscode/settings.json"), "{}").unwrap();
        assert!(as_shipped(&dir, &files));
        std::fs::write(dir.join("mine.js"), "c").unwrap();
        assert!(!as_shipped(&dir, &files));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cloned_mods_rewrite_assets_and_self_overlays_and_reject_nonobject_metadata() {
        let root = std::env::temp_dir().join(format!("ktrlr-mod-clone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("original")).unwrap();
        std::fs::write(root.join("original/mod.json"), "{}").unwrap();
        std::fs::write(root.join("original/main.js"), r#"const ASSETS = "mods/original"; const icon = 'mods/original/icon.svg'; openOverlay({ mod: "original" });"#).unwrap();
        std::fs::write(root.join("original/icon.svg"), "<svg/>").unwrap();
        clone_mod_at(&root, &root.join("original"), "original", "copy").unwrap();
        let text = std::fs::read_to_string(root.join("copy/main.js")).unwrap();
        assert!(text.contains("\"mods/copy\"") && text.contains("'mods/copy/icon.svg'") && text.contains("mod: \"copy\""));
        assert_eq!(std::fs::read_to_string(root.join("copy/icon.svg")).unwrap(), "<svg/>");
        assert!(clone_mod_at(&root, &root.join("original"), "original", "copy").is_err());
        for invalid in ["[]", "42", "true", "null", "\"text\""] {
            std::fs::write(root.join("original/mod.json"), invalid).unwrap();
            assert!(clone_mod_at(&root, &root.join("original"), "original", "bad").is_err());
            assert!(!root.join("bad").exists());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `mod.clone` of a shipped mod copies its files out of the binary.
    #[test]
    fn a_shipped_mod_clones_from_the_binary() {
        static FILES: &[(&str, &[u8])] = &[("original/main.js", b"svg(\"mods/original/icon.svg\")"), ("original/icon.svg", b"<svg/>"), ("original/mod.json", b"{}"), ("other/main.js", b"o")];
        let root = std::env::temp_dir().join(format!("ktrlr-clone-shipped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let shipped = root.join(".shipped/mods");
        ktrlr_shell::embedded::register(shipped.clone(), FILES);
        clone_mod_at(&root.join("mods"), &shipped.join("original"), "original", "copy").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("mods/copy/main.js")).unwrap(), "svg(\"mods/copy/icon.svg\")");
        assert_eq!(std::fs::read_to_string(root.join("mods/copy/icon.svg")).unwrap(), "<svg/>");
        assert!(!root.join("mods/copy/other").exists() && !root.join("mods/other").exists(), "only that mod's files");
        assert!(!shipped.exists(), "nothing is written for the shipped mod itself");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn layout_formatting_is_not_an_edit_and_rescued_clicks_still_apply() {
        use crate::layout::{Node, Size};
        use crate::layout_sync::State;
        let root = std::env::temp_dir().join(format!("ktrlr-layout-click-rescue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("layouts");
        std::fs::create_dir_all(dir.join(".state")).unwrap();
        std::fs::create_dir_all(dir.join(".base")).unwrap();
        let shipped = r#"{"id":"root","type":"block","content":{"mod":"files"},"size":{"px":360}}"#;
        // No record: formatting, BOM and whole-number floats are not edits.
        std::fs::write(dir.join("main.json"), "\u{feff}{\r\n \"type\":\"block\", \"id\":\"root\", \"size\":{\"px\":360.0}, \"content\":{\"mod\":\"files\"}}").unwrap();
        sync_layouts(&root, &[("main", shipped)]).unwrap();
        assert!(!dir.join("main-edited.json").exists());
        assert!(!dir.join(".base").exists());
        let mut file: Node = serde_json::from_str(shipped).unwrap();
        file.size = Some(Size::Px { px: 400.0 });
        std::fs::write(dir.join("main.json"), crate::layout_sync::text_of(&file)).unwrap();
        let path = root.join("settings.json");
        std::fs::write(&path, r#"{"layouts":{"main":{"compact":true},"main-edited":{"keep":false}},"extra":17}"#).unwrap();
        let mut shown = file.clone();
        shown.size = Some(Size::Px { px: 500.0 });
        let mut state = State::between(&file, &shown);
        state.file = serde_json::to_value(&file).ok();
        std::fs::write(dir.join(".state/main.json"), serde_json::to_string(&state).unwrap()).unwrap();
        sync_layouts(&root, &[("main", shipped)]).unwrap();
        let mut rescued: Node = serde_json::from_str(&std::fs::read_to_string(dir.join("main-edited-2.json")).unwrap()).unwrap();
        let mut clicks: State = serde_json::from_str(&std::fs::read_to_string(dir.join(".state/main-edited-2.json")).unwrap()).unwrap();
        clicks.forget_since_saved(&rescued);
        clicks.apply(&mut rescued);
        assert_eq!(rescued.size, Some(Size::Px { px: 500.0 }));
        let settings: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(settings, json!({"layouts":{"main":{"compact":true},"main-edited":{"keep":false},"main-edited-2":{"compact":true}},"extra":17}));

        std::fs::write(dir.join("main.json"), crate::layout_sync::text_of(&file)).unwrap();
        let oversized_copy = json!({"layouts":{"main":{"keep":"x".repeat(crate::mod_files::LIMIT as usize * 3 / 4)}}}).to_string();
        std::fs::write(&path, &oversized_copy).unwrap();
        sync_layouts(&root, &[("main", shipped)]).unwrap();
        assert!(dir.join("main-edited.json").exists());
        assert_eq!(std::fs::read_to_string(dir.join("main.json")).unwrap(), shipped);
        assert_eq!(std::fs::read_to_string(path).unwrap(), oversized_copy);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_untouched_preview_layout_is_upgraded_without_a_rescue_copy() {
        let root = std::env::temp_dir().join(format!("ktrlr-preview-layout-{}", std::process::id()));
        let dir = root.join("layouts");
        std::fs::create_dir_all(&dir).unwrap();
        let preview = r#"{"id":"root","type":"block","options":{"z":{"kind":"switch","label":"Z","default":false},"a":{"kind":"switch","label":"A","default":false}}}"#;
        let shipped = r#"{"id":"root","type":"block","padding":8}"#;
        let hash = layout_fingerprint(preview);
        assert_ne!(hash.sorted, hash.ordered);
        std::fs::write(dir.join("main.json"), preview).unwrap();
        std::fs::write(root.join("installed.json"), json!({"layout:main": {"json": hash.ordered}}).to_string()).unwrap();
        sync_layouts(&root, &[("main", shipped)]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("main.json")).unwrap(), shipped);
        assert!(!dir.join("main-edited.json").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_0_1_x_layout_is_kept_aside_quietly_not_rescued() {
        let root = std::env::temp_dir().join(format!("ktrlr-layout-0-1-x-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("layouts");
        std::fs::create_dir_all(&dir).unwrap();
        // 0.1.x wrote no record of what it installed.
        std::fs::write(dir.join("main.json"), r#"{"id":"root","type":"block","content":{"mod":"old"}}"#).unwrap();
        take_sync_notes();
        sync_layouts(&root, &[("main", r#"{"id":"root","type":"block","content":{"mod":"new"}}"#)]).unwrap();
        assert!(std::fs::read_to_string(dir.join("main.json")).unwrap().contains("new"));
        let aside = dir.join(format!("main.json.before-{}", env!("CARGO_PKG_VERSION")));
        assert!(std::fs::read_to_string(aside).unwrap().contains("old"));
        assert!(!dir.join("main-edited.json").exists());
        assert!(take_sync_notes().is_empty(), "no toast for a file nobody can say was edited");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn layouts_restore_preserve_edits_clicks_and_drop_only_untouched() {
        let root = std::env::temp_dir().join(format!("ktrlr-layout-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("layouts");
        sync_layouts(&root, &[("a", "a1"), ("b", "b1"), ("c", "c1")]).unwrap();
        std::fs::create_dir_all(dir.join(".state")).unwrap();
        std::fs::write(dir.join(".state/a.json"), "clicks").unwrap();
        std::fs::write(dir.join("a.json"), "mine").unwrap();
        std::fs::write(dir.join("b.json"), "kept").unwrap();
        sync_layouts(&root, &[("a", "a2")]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.json")).unwrap(), "a2");
        assert_eq!(std::fs::read_to_string(dir.join("a-edited.json")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(dir.join("b.json")).unwrap(), "kept");
        assert!(!dir.join("c.json").exists());
        assert_eq!(std::fs::read_to_string(dir.join(".state/a.json")).unwrap(), "clicks");
        std::fs::write(dir.join("a.json"), "again").unwrap();
        sync_layouts(&root, &[("a", "a2")]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a-edited-2.json")).unwrap(), "again");
        assert_eq!(std::fs::read_to_string(dir.join("a-edited.json")).unwrap(), "mine");
        std::fs::remove_file(dir.join("a.json")).unwrap();
        sync_layouts(&root, &[("a", "a3")]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.json")).unwrap(), "a3");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The copies older builds installed in `mods/` (t-4k7mdgku): an untouched one goes, so it cannot shadow the mod that runs
    /// from the binary; an edited one of a mod still shipped becomes `<name>-edited`; anything else the person has stays. It
    /// happens once: the records go, and the next start leaves the folder alone.
    #[test]
    fn old_copies_of_shipped_mods_go_and_edited_ones_become_the_persons() {
        let root = std::env::temp_dir().join(format!("ktrlr-retire-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (mods, record) = (root.join("mods"), root.join("installed.json"));
        let write = |path: &str, text: &str| {
            let file = mods.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        let installed_as = |text: &str| Files::from([("main.js".to_owned(), fingerprint(text.as_bytes()))]);
        let mut installed = Installed::new();
        for (name, text) in [("old", "o1"), ("edited", "e1"), ("dropped", "d1"), ("dropped-edited", "x1"), ("linked", "l1"), ("gone", "g1")] {
            installed.insert(name.into(), installed_as(text));
        }
        installed.insert("layout:main".into(), Files::from([("json".to_owned(), "abc".to_owned())]));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&record, serde_json::to_string(&installed).unwrap()).unwrap();
        write("old/main.js", "o1");
        write("old/gpui-kit.d.ts", "generated");
        write("edited/main.js", "mine");
        write("dropped/main.js", "d1");
        write("dropped-edited/main.js", "kept");
        write("own/main.js", "my own");
        write("unrecorded/main.js", "deliberate");
        #[cfg(unix)]
        {
            write("../checkout/linked/main.js", "dev");
            std::os::unix::fs::symlink(root.join("checkout/linked"), mods.join("linked")).unwrap();
        }
        let shipped: &[(&str, &[u8])] = &[("old/main.js", b"o2"), ("edited/main.js", b"e2"), ("linked/main.js", b"l2"), ("unrecorded/main.js", b"u2"), ("gone/main.js", b"g2")];

        assert_eq!(retire_shipped_copies(&mods, &record, shipped), Vec::<String>::new());
        let read = |p: &str| std::fs::read_to_string(mods.join(p)).ok();
        assert!(!mods.join("old").exists(), "an untouched copy goes, editor helpers and all");
        assert!(!mods.join("dropped").exists(), "an untouched copy of a mod no longer shipped goes");
        assert_eq!(read("edited-edited/main.js").as_deref(), Some("mine"), "an edited copy becomes the person's mod");
        assert!(!mods.join("edited").exists(), "and no longer shadows the shipped one");
        assert_eq!(read("dropped-edited/main.js").as_deref(), Some("kept"), "an edited copy of a mod no longer shipped stays");
        assert_eq!(read("own/main.js").as_deref(), Some("my own"));
        assert_eq!(read("unrecorded/main.js").as_deref(), Some("deliberate"), "a folder Ktrlr never installed is the person's");
        #[cfg(unix)]
        assert_eq!(read("linked/main.js").as_deref(), Some("dev"), "a link to a checkout stays");
        let left: Installed = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
        assert_eq!(left.keys().collect::<Vec<_>>(), ["layout:main"], "mod records go, layout records stay");
        assert!(take_sync_notes().contains(&"edited-edited".to_owned()), "the window says where the edits went");

        write("edited/main.js", "made again on purpose");
        assert_eq!(retire_shipped_copies(&mods, &record, shipped), Vec::<String>::new());
        assert_eq!(read("edited/main.js").as_deref(), Some("made again on purpose"), "it happens once");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_old_copy_that_cannot_be_removed_keeps_its_record_for_the_next_start() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("ktrlr-retire-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (mods, record) = (root.join("mods"), root.join("installed.json"));
        std::fs::create_dir_all(mods.join("z/lib")).unwrap();
        std::fs::write(mods.join("z/lib/main.js"), "z1").unwrap();
        std::fs::create_dir_all(mods.join("a")).unwrap();
        std::fs::write(mods.join("a/main.js"), "a1").unwrap();
        let installed = Installed::from([("z".to_owned(), Files::from([("lib/main.js".to_owned(), fingerprint(b"z1"))])), ("a".to_owned(), Files::from([("main.js".to_owned(), fingerprint(b"a1"))]))]);
        std::fs::write(&record, serde_json::to_string(&installed).unwrap()).unwrap();
        let locked = mods.join("z/lib");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(locked.join("probe"), "").is_ok() {
            // Running as root: a mode cannot stop the removal.
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::remove_dir_all(&root).unwrap();
            return;
        }
        let shipped: &[(&str, &[u8])] = &[("a/main.js", b"a2")];
        let problems = retire_shipped_copies(&mods, &record, shipped);
        assert!(problems.len() == 1 && problems[0].starts_with("mod z: cannot remove the old copy"), "{problems:?}");
        assert!(!mods.join("a").exists(), "the other copies still go");
        let left: Installed = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
        assert!(left.contains_key("z") && !left.contains_key("a"), "the failed copy keeps its record, so the daemon never takes it for the person's mod");

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(retire_shipped_copies(&mods, &record, shipped), Vec::<String>::new());
        assert!(!mods.join("z").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod chip_tone_tests {
    use crate::ui::Tone;

    #[test]
    fn a_mod_chip_takes_a_named_tone_and_is_neutral_otherwise() {
        assert_eq!(super::chip_tone("success"), Tone::Success);
        assert_eq!(super::chip_tone("accent"), Tone::Accent);
        assert_eq!(super::chip_tone("warm"), Tone::Warm);
        assert_eq!(super::chip_tone("danger"), Tone::Danger);
        assert_eq!(super::chip_tone("outline"), Tone::Outline);
        assert_eq!(super::chip_tone(""), Tone::Neutral);
        assert_eq!(super::chip_tone("green"), Tone::Neutral);
    }
}
