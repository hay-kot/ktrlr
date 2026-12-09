//! Old app vocabulary in data people own.
//!
//! A rename of a command, a layout word or a file must not strand what a person already has. This
//! module holds the old-to-new tables and the rules that rewrite person-made files:
//!
//! - `COMMANDS`: old command names. An unknown-command error says what the name is now.
//! - `migrate_home`: runs once per start, after the shipped layouts and mods are installed, so
//!   only person-made or edited copies still carry an old word. A file it changes is copied to
//!   `backups/<UTC time>-renames/<path in the home>` first. It is idempotent and writes nothing
//!   when no rule matches. A file that does not parse is left alone.
//! - `migrate_layout_in_memory`: the same layout rules for a layout file outside the home (a
//!   plugin's). Those files are never written; the reader reports what it changed.
//! - `migrate_manifest_in_memory`: the same for a `mod.json` outside the home.
//!
//! A new rename adds one function to the rule list it touches.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Old command name, new command name.
pub const COMMANDS: &[(&str, &str)] = &[
    ("page.scope", "page.machine"),
    ("view.list", "saved_view.list"),
    ("view.open", "saved_view.open"),
    ("view.apply", "saved_view.apply"),
    ("view.menu", "saved_view.menu"),
    ("view.save", "saved_view.save"),
    ("view.icon", "saved_view.icon"),
    ("view.delete", "saved_view.delete"),
];

/// A rule edits a parsed file and returns one note per kind of change it made, none when nothing matched.
type Rule = fn(&mut Value) -> Vec<String>;

/// Rules for `layouts/*.json`, and for a layout file read from outside the home.
const LAYOUT_RULES: &[Rule] = &[scope_bar_is_filter_bar, pane_area_is_panes, page_bar_slot_is_bar, sheet_mods_are_plain_mods];

/// Rules for `layouts/.state/*.json`, the clicks keyed by node id.
const STATE_RULES: &[Rule] = &[scope_bar_clicks_are_filter_bar_clicks, pane_area_in_clicked_file, page_bar_slot_in_clicked_file, sheet_mods_in_clicked_file];

/// Rules for `keys.json` and `keys.macos.json` in the home.
const KEYS_RULES: &[Rule] = &[renamed_commands_in_keys];

/// Rules for `mods/*/mod.json` in the home, and for a manifest read from outside it.
const MANIFEST_RULES: &[Rule] = &[page_bar_slot_in_manifest];

/// Shipped mods that changed name: old, new. Their `data/<name>` folders move with them.
const MODS: &[(&str, &str)] = &[("sheet-side", "sidebar"), ("sheet-pane", "pane-header")];

const KEYS_FILES: &[&str] = &["keys.json", "keys.macos.json"];

pub fn renamed_command(name: &str) -> Option<&'static str> {
    renamed_in(COMMANDS, name)
}

/// "`old` is now `new`" for a renamed command, for the error of a call or a key binding that still uses `old`.
pub fn command_is_now(name: &str) -> Option<String> {
    renamed_command(name).map(|new| is_now(name, new))
}

fn renamed_in(table: &'static [(&'static str, &'static str)], name: &str) -> Option<&'static str> {
    table.iter().find(|(old, _)| *old == name).map(|(_, new)| *new)
}

fn is_now(old: &str, new: &str) -> String {
    format!("`{old}` is now `{new}`")
}

/// Rewrites the person-made files in `home` that use an old name. Returns a line per file it changed.
pub fn migrate_home(home: &Path) -> Vec<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    migrate_home_with(home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, now)
}

fn migrate_home_with(home: &Path, layout_rules: &[Rule], state_rules: &[Rule], keys_rules: &[Rule], manifest_rules: &[Rule], now: u64) -> Vec<String> {
    let backups = home.join("backups").join(format!("{}-renames", utc_stamp(now)));
    let mut changed = Vec::new();
    for (dir, rules) in [("layouts", layout_rules), ("layouts/.state", state_rules)] {
        if rules.is_empty() {
            continue;
        }
        for path in json_files(&home.join(dir)) {
            let relative = path.strip_prefix(home).unwrap_or(&path);
            match rewrite(&path, &backups.join(relative), rules) {
                Ok(notes) if notes.is_empty() => {}
                Ok(notes) => changed.push(format!("{}: {}", slashed(relative), notes.join("; "))),
                Err(error) => tracing::warn!("cannot rewrite {}: {error}", path.display()),
            }
        }
    }
    if !keys_rules.is_empty() {
        for file in KEYS_FILES {
            let path = home.join(file);
            if !path.is_file() {
                continue;
            }
            match rewrite(&path, &backups.join(file), keys_rules) {
                Ok(notes) if notes.is_empty() => {}
                Ok(notes) => changed.push(format!("{file}: {}", notes.join("; "))),
                Err(error) => tracing::warn!("cannot rewrite {}: {error}", path.display()),
            }
        }
    }
    if !manifest_rules.is_empty() {
        for path in mod_manifests(&home.join("mods")) {
            let relative = path.strip_prefix(home).unwrap_or(&path);
            match rewrite(&path, &backups.join(relative), manifest_rules) {
                Ok(notes) if notes.is_empty() => {}
                Ok(notes) => changed.push(format!("{}: {}", relative.display(), notes.join("; "))),
                Err(error) => tracing::warn!("cannot rewrite {}: {error}", path.display()),
            }
        }
    }
    changed.extend(move_mod_data_folders(home));
    changed
}

/// Moves `data/<old mod>` to `data/<new mod>`. Nothing is rewritten, so there is no backup, and a new folder that exists wins.
fn move_mod_data_folders(home: &Path) -> Vec<String> {
    MODS.iter()
        .filter(|(old, new)| home.join("data").join(old).exists() && !home.join("data").join(new).exists() && crate::mods::move_mod_data(home, old, new))
        .map(|(old, new)| format!("data/{old}: moved to data/{new}"))
        .collect()
}

/// Applies `rules` to the JSON file at `path`. A change copies the old file to `backup` first, and a copy that fails
/// leaves the file as it was. A file that is not JSON is not an error: it is the person's to fix.
fn rewrite(path: &Path, backup: &Path, rules: &[Rule]) -> std::io::Result<Vec<String>> {
    let text = std::fs::read_to_string(path)?;
    let Ok(mut value) = serde_json::from_str::<Value>(&text) else { return Ok(Vec::new()) };
    let notes = apply(rules, &mut value);
    if notes.is_empty() {
        return Ok(notes);
    }
    if let Some(parent) = backup.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(path, backup)?;
    crate::persist::write_atomic(path, serde_json::to_string_pretty(&value).unwrap_or_default() + "\n")?;
    Ok(notes)
}

/// The Code sidebar's filter row was the view kind and block id `scope`; it is `filter`. A node's `scope` id and a
/// `{"view": "scope"}` content change, as does a node id an option's `set` names. A view's `props.scope` is another word and stays.
fn scope_bar_is_filter_bar(layout: &mut Value) -> Vec<String> {
    let changed = rename_in_layout(layout, None);
    if changed { vec![SCOPE_IS_FILTER.to_owned()] } else { Vec::new() }
}

const SCOPE_IS_FILTER: &str = "\"scope\" is now \"filter\"";

fn rename_in_layout(value: &mut Value, key: Option<&str>) -> bool {
    let mut changed = false;
    match value {
        Value::Object(map) => {
            if key == Some("content") && map.get("view").and_then(Value::as_str) == Some("scope") {
                map.insert("view".into(), "filter".into());
                changed = true;
            }
            // A node has an id and a type; a `props` object that happens to have an id does not.
            if map.get("type").is_some_and(Value::is_string) && map.get("id").and_then(Value::as_str) == Some("scope") {
                map.insert("id".into(), "filter".into());
                changed = true;
            }
            if map.get("kind").is_some_and(Value::is_string)
                && let Some(Value::Object(sets)) = map.get_mut("set")
            {
                for targets in sets.values_mut().filter_map(Value::as_object_mut) {
                    changed |= rename_key(targets, "scope", "filter");
                }
            }
            for (child_key, child) in map.iter_mut() {
                changed |= rename_in_layout(child, Some(child_key));
            }
        }
        Value::Array(list) => {
            for child in list {
                changed |= rename_in_layout(child, None);
            }
        }
        _ => {}
    }
    changed
}

/// A block's pane area was `{"tab": "active"}` (0.1.0 layouts: `{"context": "active"}`); it is `{"panes": "active"}`. Only a
/// block's `content` object changes, so a `props.tab` or a `tab` anywhere else stays.
fn pane_area_is_panes(layout: &mut Value) -> Vec<String> {
    if rename_pane_area(layout, None) { vec![TAB_IS_PANES.to_owned()] } else { Vec::new() }
}

const TAB_IS_PANES: &str = "\"tab\" is now \"panes\"";

fn rename_pane_area(value: &mut Value, key: Option<&str>) -> bool {
    let mut changed = false;
    match value {
        Value::Object(map) => {
            if key == Some("content") && !map.contains_key("panes") {
                for old in ["tab", "context"] {
                    if map.get(old).is_some_and(Value::is_string) {
                        changed |= rename_key(map, old, "panes");
                        break;
                    }
                }
            }
            for (child_key, child) in map.iter_mut() {
                changed |= rename_pane_area(child, Some(child_key));
            }
        }
        Value::Array(list) => {
            for child in list {
                changed |= rename_pane_area(child, None);
            }
        }
        _ => {}
    }
    changed
}

fn pane_area_in_clicked_file(state: &mut Value) -> Vec<String> {
    match state.get_mut("file") {
        Some(file) => pane_area_is_panes(file),
        None => Vec::new(),
    }
}

/// Moves `old` to `new` in an object. A `new` that is already there wins, and the old one goes.
fn rename_key(map: &mut serde_json::Map<String, Value>, old: &str, new: &str) -> bool {
    let Some(value) = map.remove(old) else { return false };
    map.entry(new).or_insert(value);
    true
}

/// A click on the block `scope` is a click on `filter`: the clicks are keyed by node id, a node's `order` lists child ids,
/// and `file` holds the layout the clicks were made on.
fn scope_bar_clicks_are_filter_bar_clicks(state: &mut Value) -> Vec<String> {
    let mut changed = false;
    if let Some(nodes) = state.get_mut("nodes").and_then(Value::as_object_mut) {
        changed |= rename_key(nodes, "scope", "filter");
        for order in nodes.values_mut().filter_map(|node| node.get_mut("order")).filter_map(Value::as_array_mut) {
            for id in order.iter_mut().filter(|id| id.as_str() == Some("scope")) {
                *id = "filter".into();
                changed = true;
            }
        }
    }
    if let Some(floats) = state.get_mut("floats").and_then(Value::as_object_mut) {
        changed |= rename_key(floats, "scope", "filter");
    }
    if let Some(file) = state.get_mut("file") {
        changed |= rename_in_layout(file, None);
    }
    if changed { vec![SCOPE_IS_FILTER.to_owned()] } else { Vec::new() }
}

/// A key binding names a command as `"command"`, `"command:arg"` or `{"command": ..., "args": ...}`, in any section
/// (global, terminal, `layout:<name>`, `mod:<name>`, `view:<kind>`). Only the command part of a renamed name changes; the
/// argument, the key and every other binding stay as they are.
fn renamed_commands_in_keys(keys: &mut Value) -> Vec<String> {
    let mut notes = Vec::new();
    let Some(sections) = keys.as_object_mut() else { return notes };
    for binding in sections.values_mut().filter_map(Value::as_object_mut).flat_map(|section| section.values_mut()) {
        let command = match binding {
            Value::String(action) => Some(action),
            Value::Object(fields) => fields.get_mut("command").and_then(|c| if let Value::String(name) = c { Some(name) } else { None }),
            _ => None,
        };
        let Some(action) = command else { continue };
        let (name, rest) = action.split_once(':').map_or((action.as_str(), None), |(name, arg)| (name, Some(arg)));
        let Some(new) = renamed_command(name) else { continue };
        notes.push(is_now(name, new));
        *action = match rest {
            Some(arg) => format!("{new}:{arg}"),
            None => new.to_owned(),
        };
    }
    notes.sort();
    notes.dedup();
    notes
}

/// The page bar slot was named `status`; it is `bar`. A block's `{"slot": "status"}` content changes. Only a block's
/// `content` object changes, so a `props.slot` or a `slot` anywhere else stays.
fn page_bar_slot_is_bar(layout: &mut Value) -> Vec<String> {
    if rename_slot(layout, None) { vec![STATUS_IS_BAR.to_owned()] } else { Vec::new() }
}

const STATUS_IS_BAR: &str = "\"status\" is now \"bar\"";

fn rename_slot(value: &mut Value, key: Option<&str>) -> bool {
    let mut changed = false;
    match value {
        Value::Object(map) => {
            if key == Some("content") && map.get("slot").and_then(Value::as_str) == Some("status") {
                map.insert("slot".into(), "bar".into());
                changed = true;
            }
            for (child_key, child) in map.iter_mut() {
                changed |= rename_slot(child, Some(child_key));
            }
        }
        Value::Array(list) => {
            for child in list {
                changed |= rename_slot(child, None);
            }
        }
        _ => {}
    }
    changed
}

fn page_bar_slot_in_clicked_file(state: &mut Value) -> Vec<String> {
    match state.get_mut("file") {
        Some(file) => page_bar_slot_is_bar(file),
        None => Vec::new(),
    }
}

/// A mod.json that fills the page bar says `"slot": "bar"`; it said `"status"`.
fn page_bar_slot_in_manifest(manifest: &mut Value) -> Vec<String> {
    match manifest.as_object_mut() {
        Some(map) if map.get("slot").and_then(Value::as_str) == Some("status") => {
            map.insert("slot".into(), "bar".into());
            vec![STATUS_IS_BAR.to_owned()]
        }
        _ => Vec::new(),
    }
}

/// A block's `{"mod": "sheet-side"}` is `{"mod": "sidebar"}` and `sheet-pane` is `pane-header`. Only a block's `content` object
/// changes, so a `props` value or a `mod` anywhere else stays.
fn sheet_mods_are_plain_mods(layout: &mut Value) -> Vec<String> {
    let mut notes = Vec::new();
    rename_mods(layout, None, &mut notes);
    notes.sort();
    notes.dedup();
    notes
}

fn rename_mods(value: &mut Value, key: Option<&str>, notes: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if key == Some("content")
                && let Some(name) = map.get("mod").and_then(Value::as_str)
                && let Some((old, new)) = MODS.iter().find(|(old, _)| *old == name)
            {
                notes.push(is_now(old, new));
                map.insert("mod".into(), (*new).into());
            }
            for (child_key, child) in map.iter_mut() {
                rename_mods(child, Some(child_key), notes);
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|child| rename_mods(child, None, notes)),
        _ => {}
    }
}

fn sheet_mods_in_clicked_file(state: &mut Value) -> Vec<String> {
    match state.get_mut("file") {
        Some(file) => sheet_mods_are_plain_mods(file),
        None => Vec::new(),
    }
}

fn apply(rules: &[Rule], value: &mut Value) -> Vec<String> {
    rules.iter().flat_map(|rule| rule(value)).collect()
}

/// The layout rules for a layout file that is not in the home. What changed, one note per kind of change.
pub fn migrate_layout_in_memory(value: &mut Value) -> Vec<String> {
    apply(LAYOUT_RULES, value)
}

/// What a mod.json outside the home (a plugin's) would be rewritten to. What changed, one note per kind of change.
pub fn migrate_manifest_in_memory(value: &mut Value) -> Vec<String> {
    apply(MANIFEST_RULES, value)
}

fn mod_manifests(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path().join("mod.json")).filter(|path| path.is_file()).collect();
    files.sort();
    files
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|e| e == "json") && path.is_file()).collect();
    files.sort();
    files
}

/// `20261209T120000Z`: a UTC time for a folder name, which sorts as it reads.
fn utc_stamp(secs: u64) -> String {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    let (year, month, day) = crate::ui::time::civil_from_days(days);
    format!("{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

/// A home-relative path with `/` between its parts on every platform, so the note reads the same everywhere.
fn slashed(relative: &Path) -> String {
    relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TABLE: &[(&str, &str)] = &[("page.scope", "page.machine")];

    fn scratch(name: &str) -> PathBuf {
        let home = crate::test_tmp().join(format!("ktrlr-renames-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    /// A stand-in for a real rule: the node id `old` becomes `new`.
    fn rename_old_id(value: &mut Value) -> Vec<String> {
        match value {
            Value::Object(map) if map.get("id") == Some(&json!("old")) => {
                map.insert("id".into(), json!("new"));
                vec!["\"old\" is now \"new\"".into()]
            }
            Value::Object(map) => map.values_mut().flat_map(rename_old_id).collect(),
            Value::Array(list) => list.iter_mut().flat_map(rename_old_id).collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn a_renamed_command_says_what_it_is_now() {
        assert_eq!(renamed_in(TABLE, "page.scope"), Some("page.machine"));
        assert_eq!(renamed_in(TABLE, "page.machine"), None);
        assert_eq!(is_now("page.scope", "page.machine"), "`page.scope` is now `page.machine`");
        assert_eq!(command_is_now("tab.new"), None, "a name the table lacks keeps the plain error");
    }

    #[test]
    fn the_backup_folder_is_named_for_the_utc_time() {
        let at = crate::ui::time::unix_seconds("2026-12-09T12:00:00Z").unwrap() as u64;
        assert_eq!(utc_stamp(at), "20261209T120000Z");
    }

    #[test]
    fn a_home_file_is_rewritten_after_a_backup_and_a_second_run_changes_nothing() {
        let home = scratch("home");
        std::fs::create_dir_all(home.join("layouts/.state")).unwrap();
        let old = r#"{"id": "old", "type": "block", "props": {"id": "kept"}}"#;
        std::fs::write(home.join("layouts/mine.json"), old).unwrap();
        std::fs::write(home.join("layouts/broken.json"), "{ not json").unwrap();
        std::fs::write(home.join("layouts/plain.json"), r#"{"id": "root"}"#).unwrap();
        let at = crate::ui::time::unix_seconds("2026-12-09T12:00:00Z").unwrap() as u64;

        let rules: &[Rule] = &[rename_old_id];
        let changed = migrate_home_with(&home, rules, &[], &[], &[], at);
        assert_eq!(changed, ["layouts/mine.json: \"old\" is now \"new\""]);
        let now: Value = serde_json::from_str(&std::fs::read_to_string(home.join("layouts/mine.json")).unwrap()).unwrap();
        assert_eq!(now, json!({"id": "new", "type": "block", "props": {"id": "kept"}}));
        let backup = home.join("backups/20261209T120000Z-renames/layouts/mine.json");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), old);
        assert_eq!(std::fs::read_to_string(home.join("layouts/broken.json")).unwrap(), "{ not json", "a file that does not parse is left alone");

        let later = migrate_home_with(&home, rules, &[], &[], &[], at + 60);
        assert!(later.is_empty());
        let backups: Vec<_> = std::fs::read_dir(home.join("backups")).unwrap().collect();
        assert_eq!(backups.len(), 1, "a second run makes no new backup");
        std::fs::remove_dir_all(home).unwrap();
    }

    const OLD_LAYOUT: &str = r#"{
      "id": "root", "type": "column",
      "options": { "bar": { "kind": "switch", "set": { "off": { "scope": { "hidden": true } } } } },
      "children": [
        { "id": "scope", "type": "block", "content": { "view": "scope" } },
        { "id": "tree", "type": "block", "content": { "view": "tasks", "props": { "scope": "repo:a/app", "id": "scope" } } }
      ]
    }"#;

    fn new_layout() -> Value {
        json!({
          "id": "root", "type": "column",
          "options": { "bar": { "kind": "switch", "set": { "off": { "filter": { "hidden": true } } } } },
          "children": [
            { "id": "filter", "type": "block", "content": { "view": "filter" } },
            { "id": "tree", "type": "block", "content": { "view": "tasks", "props": { "scope": "repo:a/app", "id": "scope" } } }
          ]
        })
    }

    const OLD_STATE: &str = r#"{
      "nodes": { "scope": { "size": { "px": 30 } }, "sidebar": { "order": ["scope", "lists"] } },
      "file": { "id": "scope", "type": "block", "content": { "view": "scope" } }
    }"#;

    #[test]
    fn the_scope_bar_becomes_the_filter_bar_in_a_home_and_its_clicks() {
        let home = scratch("scope");
        std::fs::create_dir_all(home.join("layouts/.state")).unwrap();
        std::fs::write(home.join("layouts/mine.json"), OLD_LAYOUT).unwrap();
        std::fs::write(home.join("layouts/.state/mine@mine-2.json"), OLD_STATE).unwrap();
        let at = crate::ui::time::unix_seconds("2026-12-09T12:00:00Z").unwrap() as u64;

        let changed = migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at);
        assert_eq!(changed.len(), 2, "{changed:?}");
        let read = |path: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(home.join(path)).unwrap()).unwrap();
        assert_eq!(read("layouts/mine.json"), new_layout());
        assert_eq!(
            read("layouts/.state/mine@mine-2.json"),
            json!({
              "nodes": { "filter": { "size": { "px": 30 } }, "sidebar": { "order": ["filter", "lists"] } },
              "file": { "id": "filter", "type": "block", "content": { "view": "filter" } }
            })
        );
        let backups = home.join("backups/20261209T120000Z-renames/layouts");
        assert_eq!(std::fs::read_to_string(backups.join("mine.json")).unwrap(), OLD_LAYOUT);
        assert_eq!(std::fs::read_to_string(backups.join(".state/mine@mine-2.json")).unwrap(), OLD_STATE);

        assert!(migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at + 60).is_empty());
        assert_eq!(std::fs::read_dir(home.join("backups")).unwrap().count(), 1, "a second run makes no new backup");
        std::fs::remove_dir_all(home).unwrap();
    }

    const OLD_KEYS: &str = r#"{
      "global": {
        "ctrl-shift-m": "page.scope",
        "ctrl-shift-v": "view.open:tasks",
        "ctrl-shift-s": { "command": "view.save", "args": { "new": true } },
        "ctrl-shift-t": "tab.new",
        "ctrl-shift-x": "send:view.save"
      },
      "layout:code": { "ctrl-k": "view.menu" },
      "mod:editor": { "ctrl-s": "editor.save" }
    }"#;

    #[test]
    fn a_keys_file_in_the_home_uses_the_new_command_names_after_a_backup() {
        for file in ["keys.json", "keys.macos.json"] {
            let home = scratch(&format!("keys-{file}"));
            std::fs::write(home.join(file), OLD_KEYS).unwrap();
            let at = crate::ui::time::unix_seconds("2026-12-09T12:00:00Z").unwrap() as u64;

            let changed = migrate_home(&home);
            assert_eq!(changed.len(), 1, "{changed:?}");
            let now: Value = serde_json::from_str(&std::fs::read_to_string(home.join(file)).unwrap()).unwrap();
            assert_eq!(
                now,
                json!({
                  "global": {
                    "ctrl-shift-m": "page.machine",
                    "ctrl-shift-v": "saved_view.open:tasks",
                    "ctrl-shift-s": { "command": "saved_view.save", "args": { "new": true } },
                    "ctrl-shift-t": "tab.new",
                    "ctrl-shift-x": "send:view.save"
                  },
                  "layout:code": { "ctrl-k": "saved_view.menu" },
                  "mod:editor": { "ctrl-s": "editor.save" }
                })
            );
            let backups: Vec<_> = std::fs::read_dir(home.join("backups")).unwrap().flatten().collect();
            assert_eq!(backups.len(), 1);
            assert_eq!(std::fs::read_to_string(backups[0].path().join(file)).unwrap(), OLD_KEYS);

            assert!(migrate_home_with(&home, &[], &[], KEYS_RULES, MANIFEST_RULES, at + 60).is_empty(), "a second run changes nothing");
            assert_eq!(std::fs::read_dir(home.join("backups")).unwrap().count(), 1);
            std::fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn a_keys_file_without_old_names_is_not_touched() {
        let home = scratch("keys-new");
        let text = r#"{"global":{"ctrl-shift-m":"page.machine","ctrl-shift-t":"tab.new"}}"#;
        std::fs::write(home.join("keys.json"), text).unwrap();
        assert!(migrate_home(&home).is_empty());
        assert_eq!(std::fs::read_to_string(home.join("keys.json")).unwrap(), text);
        assert!(!home.join("backups").exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn an_old_command_name_answers_with_the_new_one_through_the_error_path() {
        for (old, new) in COMMANDS {
            assert_eq!(command_is_now(old), Some(format!("`{old}` is now `{new}`")));
            assert!(crate::commands::find(old).is_none(), "{old} is gone");
            assert!(crate::commands::find(new).is_some(), "{new} exists");
        }
    }

    #[test]
    fn a_layout_outside_the_home_is_migrated_in_memory_and_says_so() {
        let mut layout: Value = serde_json::from_str(OLD_LAYOUT).unwrap();
        assert_eq!(migrate_layout_in_memory(&mut layout), [SCOPE_IS_FILTER]);
        assert_eq!(layout, new_layout());
        assert!(migrate_layout_in_memory(&mut layout).is_empty());

        let text = r#"{ "id": "root", "type": "column", "children": [{ "id": "scope", "type": "block", "content": { "view": "scope" } }] }"#;
        let (node, notes) = crate::layout::parse_file("/plugins/a/layouts/board.json", text).unwrap();
        assert_eq!(notes, ["/plugins/a/layouts/board.json: \"scope\" is now \"filter\""]);
        assert!(node.find("filter").is_some() && node.find("scope").is_none());
    }

    #[test]
    fn a_home_layout_keeps_its_formatting_order() {
        let home = scratch("order");
        std::fs::create_dir_all(home.join("layouts")).unwrap();
        std::fs::write(home.join("layouts/mine.json"), r#"{"id":"root","type":"column","children":[{"id":"scope","type":"block","content":{"view":"scope"}}]}"#).unwrap();
        migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, 0);
        let text = std::fs::read_to_string(home.join("layouts/mine.json")).unwrap();
        assert!(text.find("\"id\"").unwrap() < text.find("\"type\"").unwrap() && text.find("\"type\"").unwrap() < text.find("\"children\"").unwrap(), "{text}");
        std::fs::remove_dir_all(home).unwrap();
    }

    const OLD_PANES: &str = r#"{"id":"root","type":"row","children":[
      {"id":"main","type":"block","content":{"tab":"active","pane":{"gap":1}}},
      {"id":"old","type":"block","content":{"context":"active"}},
      {"id":"side","type":"block","content":{"view":"tasks","props":{"tab":"board"}}},
      {"id":"mod","type":"block","content":{"mod":"menu","props":{"tab":"pane"}}}]}"#;

    fn new_panes() -> Value {
        json!({"id":"root","type":"row","children":[
          {"id":"main","type":"block","content":{"panes":"active","pane":{"gap":1}}},
          {"id":"old","type":"block","content":{"panes":"active"}},
          {"id":"side","type":"block","content":{"view":"tasks","props":{"tab":"board"}}},
          {"id":"mod","type":"block","content":{"mod":"menu","props":{"tab":"pane"}}}]})
    }

    #[test]
    fn a_home_layout_and_a_saved_snapshot_name_the_pane_area_panes_after_a_backup() {
        let home = scratch("panes");
        std::fs::create_dir_all(home.join("layouts/.state")).unwrap();
        std::fs::write(home.join("layouts/mine.json"), OLD_PANES).unwrap();
        let state = format!(r#"{{"nodes":{{"main":{{"size":{{"px":3}}}}}},"file":{OLD_PANES}}}"#);
        std::fs::write(home.join("layouts/.state/mine@mine-2.json"), &state).unwrap();
        let at = crate::ui::time::unix_seconds("2026-12-09T12:00:00Z").unwrap() as u64;

        let changed = migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at);
        assert_eq!(changed.len(), 2, "{changed:?}");
        let read = |path: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(home.join(path)).unwrap()).unwrap();
        assert_eq!(read("layouts/mine.json"), new_panes());
        assert_eq!(read("layouts/.state/mine@mine-2.json"), json!({"nodes":{"main":{"size":{"px":3}}},"file":new_panes()}));
        let backups = home.join("backups/20261209T120000Z-renames/layouts");
        assert_eq!(std::fs::read_to_string(backups.join("mine.json")).unwrap(), OLD_PANES);
        assert_eq!(std::fs::read_to_string(backups.join(".state/mine@mine-2.json")).unwrap(), state);

        assert!(migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at + 60).is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_tab_key_outside_a_blocks_content_stays() {
        let mut layout = json!({"id":"root","type":"block","tab":"active","props":{"tab":"x"},"content":{"view":"tasks","props":{"tab":"board"}}});
        let before = layout.clone();
        assert!(migrate_layout_in_memory(&mut layout).is_empty());
        assert_eq!(layout, before);
    }

    #[test]
    fn a_plugin_layout_with_the_old_pane_area_loads_and_names_the_new_word() {
        // The exact text of a plugin layout in use (plugins/personal/personal/layouts/test.json).
        let text = r#"{"id":"root","type":"row","children":[{"id":"main","type":"block","content":{"tab":"active"}}]}"#;
        let (node, notes) = crate::layout::parse_file("/plugins/personal/layouts/test.json", text).unwrap();
        assert_eq!(notes, ["/plugins/personal/layouts/test.json: \"tab\" is now \"panes\""]);
        assert!(matches!(node.find("main").unwrap().content(), Some(crate::layout::Content::Panes { panes, .. }) if panes == "active"));
    }

    // The exact shapes of the orchestration plugin's files.
    const ORC_MANIFEST: &str = r#"{
  "place": "none",
  "slot": "status",
  "slot_size": 60,
  "focusable": true,
  "overlay": { "kind": "popup", "width": 560, "height": 520 }
}"#;
    const ORC_LAYOUT: &str = r#"{"id":"root","type":"column","children":[
      {"id":"top","type":"row","children":[{"id":"status","type":"block","content":{"slot":"status"}}]},
      {"id":"pill","type":"block","content":{"mod":"approvals","props":{"slot":"status"}}}]}"#;

    fn bar_layout() -> Value {
        json!({"id":"root","type":"column","children":[
          {"id":"top","type":"row","children":[{"id":"status","type":"block","content":{"slot":"bar"}}]},
          {"id":"pill","type":"block","content":{"mod":"approvals","props":{"slot":"status"}}}]})
    }

    #[test]
    fn the_page_bar_slot_is_bar_in_a_home_layout_a_saved_snapshot_and_a_mod_manifest_after_a_backup() {
        let home = scratch("bar");
        std::fs::create_dir_all(home.join("layouts/.state")).unwrap();
        std::fs::create_dir_all(home.join("mods/approvals")).unwrap();
        std::fs::create_dir_all(home.join("mods/plain")).unwrap();
        std::fs::write(home.join("layouts/mine.json"), ORC_LAYOUT).unwrap();
        let state = format!(r#"{{"nodes":{{"top":{{"size":{{"px":3}}}}}},"file":{ORC_LAYOUT}}}"#);
        std::fs::write(home.join("layouts/.state/mine@mine-2.json"), &state).unwrap();
        std::fs::write(home.join("mods/approvals/mod.json"), ORC_MANIFEST).unwrap();
        let plain = r#"{"place":"left","slot":"other"}"#;
        std::fs::write(home.join("mods/plain/mod.json"), plain).unwrap();
        let at = crate::ui::time::unix_seconds("2026-12-09T12:00:00Z").unwrap() as u64;

        let changed = migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at);
        assert_eq!(changed.len(), 3, "{changed:?}");
        let read = |path: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(home.join(path)).unwrap()).unwrap();
        assert_eq!(read("layouts/mine.json"), bar_layout());
        assert_eq!(read("layouts/.state/mine@mine-2.json"), json!({"nodes":{"top":{"size":{"px":3}}},"file":bar_layout()}));
        let mut manifest: Value = serde_json::from_str(ORC_MANIFEST).unwrap();
        manifest["slot"] = json!("bar");
        assert_eq!(read("mods/approvals/mod.json"), manifest);
        let backups = home.join("backups/20261209T120000Z-renames");
        assert_eq!(std::fs::read_to_string(backups.join("layouts/mine.json")).unwrap(), ORC_LAYOUT);
        assert_eq!(std::fs::read_to_string(backups.join("layouts/.state/mine@mine-2.json")).unwrap(), state);
        assert_eq!(std::fs::read_to_string(backups.join("mods/approvals/mod.json")).unwrap(), ORC_MANIFEST);
        assert!(!backups.join("mods/plain").exists(), "a manifest with no old word is not copied");
        assert_eq!(std::fs::read_to_string(home.join("mods/plain/mod.json")).unwrap(), plain);

        assert!(migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at + 60).is_empty());
        assert_eq!(std::fs::read_dir(home.join("backups")).unwrap().count(), 1, "a second run makes no new backup");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_plugin_layout_and_mod_manifest_with_the_old_slot_load_and_name_the_new_word() {
        let (node, notes) = crate::layout::parse_file("/plugins/orc/layouts/board.json", ORC_LAYOUT).unwrap();
        assert_eq!(notes, ["/plugins/orc/layouts/board.json: \"status\" is now \"bar\""]);
        assert!(matches!(node.find("status").unwrap().content(), Some(crate::layout::Content::Slot { slot }) if slot == "bar"));

        let mut manifest: Value = serde_json::from_str(ORC_MANIFEST).unwrap();
        assert_eq!(migrate_manifest_in_memory(&mut manifest), [STATUS_IS_BAR]);
        assert_eq!(manifest["slot"], "bar");
        assert_eq!(manifest["slot_size"], 60);
        assert!(migrate_manifest_in_memory(&mut manifest).is_empty());
    }

    const OLD_SHEET_LAYOUT: &str = r#"{"id":"root","type":"column","children":[
      {"id":"side","type":"block","content":{"mod":"sheet-side","props":{"part":"agents","mod":"sheet-side"}}},
      {"id":"head","type":"block","content":{"mod":"sheet-pane"}},
      {"id":"tabs","type":"block","content":{"mod":"sheet-tabs"}}]}"#;

    fn plain_sheet_layout() -> Value {
        json!({"id":"root","type":"column","children":[
          {"id":"side","type":"block","content":{"mod":"sidebar","props":{"part":"agents","mod":"sheet-side"}}},
          {"id":"head","type":"block","content":{"mod":"pane-header"}},
          {"id":"tabs","type":"block","content":{"mod":"sheet-tabs"}}]})
    }

    #[test]
    fn the_sheet_mods_are_sidebar_and_pane_header_in_a_home_layout_a_snapshot_and_the_data_folders() {
        let home = scratch("sheet-mods");
        std::fs::create_dir_all(home.join("layouts/.state")).unwrap();
        std::fs::create_dir_all(home.join("data/sheet-side")).unwrap();
        std::fs::create_dir_all(home.join("data/sheet-pane")).unwrap();
        std::fs::create_dir_all(home.join("data/pane-header")).unwrap();
        std::fs::write(home.join("data/sheet-side/pins.json"), "[1]").unwrap();
        std::fs::write(home.join("data/sheet-pane/x.json"), "old").unwrap();
        std::fs::write(home.join("data/pane-header/x.json"), "new").unwrap();
        std::fs::write(home.join("layouts/mine.json"), OLD_SHEET_LAYOUT).unwrap();
        let state = format!(r#"{{"nodes":{{"side":{{"size":{{"px":3}}}}}},"file":{OLD_SHEET_LAYOUT}}}"#);
        std::fs::write(home.join("layouts/.state/mine@mine-2.json"), &state).unwrap();
        let at = crate::ui::time::unix_seconds("2026-12-09T12:00:00Z").unwrap() as u64;

        let changed = migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at);
        assert_eq!(changed.len(), 3, "{changed:?}");
        let read = |path: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(home.join(path)).unwrap()).unwrap();
        assert_eq!(read("layouts/mine.json"), plain_sheet_layout());
        assert_eq!(read("layouts/.state/mine@mine-2.json"), json!({"nodes":{"side":{"size":{"px":3}}},"file":plain_sheet_layout()}));
        let backups = home.join("backups/20261209T120000Z-renames/layouts");
        assert_eq!(std::fs::read_to_string(backups.join("mine.json")).unwrap(), OLD_SHEET_LAYOUT);
        assert_eq!(std::fs::read_to_string(backups.join(".state/mine@mine-2.json")).unwrap(), state);
        assert_eq!(std::fs::read_to_string(home.join("data/sidebar/pins.json")).unwrap(), "[1]");
        assert!(!home.join("data/sheet-side").exists());
        assert_eq!(std::fs::read_to_string(home.join("data/pane-header/x.json")).unwrap(), "new", "a new folder that exists wins");

        assert!(migrate_home_with(&home, LAYOUT_RULES, STATE_RULES, KEYS_RULES, MANIFEST_RULES, at + 60).is_empty());
        assert_eq!(std::fs::read_dir(home.join("backups")).unwrap().count(), 1, "a second run makes no new backup");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_plugin_layout_with_the_sheet_mods_loads_and_names_the_new_mods() {
        let (node, notes) = crate::layout::parse_file("/plugins/a/layouts/board.json", OLD_SHEET_LAYOUT).unwrap();
        assert_eq!(notes, ["/plugins/a/layouts/board.json: `sheet-pane` is now `pane-header`", "/plugins/a/layouts/board.json: `sheet-side` is now `sidebar`"]);
        assert!(matches!(node.find("side").unwrap().content(), Some(crate::layout::Content::Mod { name, .. }) if name == "sidebar"));
        assert!(matches!(node.find("head").unwrap().content(), Some(crate::layout::Content::Mod { name, .. }) if name == "pane-header"));
        assert!(matches!(node.find("tabs").unwrap().content(), Some(crate::layout::Content::Mod { name, .. }) if name == "sheet-tabs"));
    }
}
