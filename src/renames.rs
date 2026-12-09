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
//!
//! A new rename adds one function to the rule list it touches.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Old command name, new command name.
pub const COMMANDS: &[(&str, &str)] = &[];

/// A rule edits a parsed file and returns one note per kind of change it made, none when nothing matched.
type Rule = fn(&mut Value) -> Vec<String>;

/// Rules for `layouts/*.json`, and for a layout file read from outside the home.
const LAYOUT_RULES: &[Rule] = &[];

/// Rules for `layouts/.state/*.json`, the clicks keyed by node id.
const STATE_RULES: &[Rule] = &[];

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
    migrate_home_with(home, LAYOUT_RULES, STATE_RULES, now)
}

fn migrate_home_with(home: &Path, layout_rules: &[Rule], state_rules: &[Rule], now: u64) -> Vec<String> {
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
                Ok(notes) => changed.push(format!("{}: {}", relative.display(), notes.join("; "))),
                Err(error) => tracing::warn!("cannot rewrite {}: {error}", path.display()),
            }
        }
    }
    changed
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

fn apply(rules: &[Rule], value: &mut Value) -> Vec<String> {
    rules.iter().flat_map(|rule| rule(value)).collect()
}

/// The layout rules for a layout file that is not in the home. What changed, one note per kind of change.
pub fn migrate_layout_in_memory(value: &mut Value) -> Vec<String> {
    apply(LAYOUT_RULES, value)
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
        let changed = migrate_home_with(&home, rules, &[], at);
        assert_eq!(changed, ["layouts/mine.json: \"old\" is now \"new\""]);
        let now: Value = serde_json::from_str(&std::fs::read_to_string(home.join("layouts/mine.json")).unwrap()).unwrap();
        assert_eq!(now, json!({"id": "new", "type": "block", "props": {"id": "kept"}}));
        let backup = home.join("backups/20261209T120000Z-renames/layouts/mine.json");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), old);
        assert_eq!(std::fs::read_to_string(home.join("layouts/broken.json")).unwrap(), "{ not json", "a file that does not parse is left alone");

        let later = migrate_home_with(&home, rules, &[], at + 60);
        assert!(later.is_empty());
        let backups: Vec<_> = std::fs::read_dir(home.join("backups")).unwrap().collect();
        assert_eq!(backups.len(), 1, "a second run makes no new backup");
        std::fs::remove_dir_all(home).unwrap();
    }
}
