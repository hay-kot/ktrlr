//! Marks a chat's workspace folder, the checkout of an agent that starts in the conversation view, and a checkout the
//! daemon made for a session, trusted in Claude Code's global config before claude starts there, so a new workspace's
//! first chat or a new copy-on-write checkout does not stop on "Is this a project you trust?" with its prompt waiting
//! (t-pwsvrgt6, t-07e5f4uk).
//! Hive does the same for its checkouts. It sets one key, `projects.<folder>.hasTrustDialogAccepted`, and only for
//! folders the daemon starts claude in; the rest of the person's config is written back as it was read.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// Claude Code's global config: `.claude.json` in `CLAUDE_CONFIG_DIR` when that is set, else in the home folder (not in
/// `~/.claude`). `config_dir` is the daemon's override of `CLAUDE_CONFIG_DIR`, which tests set.
pub(crate) fn config_file(config_dir: Option<&Path>) -> Option<PathBuf> {
    let dir = config_dir.map(Path::to_path_buf).or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()).map(PathBuf::from));
    match dir {
        Some(dir) => Some(dir.join(".claude.json")),
        None => std::env::home_dir().map(|home| home.join(".claude.json")),
    }
}

/// Trusts `dir` for claude before the daemon starts `command` there, when `command` runs claude. claude asks whether to
/// trust a folder it has not seen: a chat's prompt waits behind that question, and an agent that runs in the
/// conversation view (where claude's structured mode skips it) meets it when the person switches it to a terminal
/// (t-vmrnnwoa). A failed write only brings the question back, so it is logged and the agent starts anyway.
pub(crate) fn trust_for(inner: &crate::Inner, command: &str, dir: &Path) {
    if ::workspaces::command::program(command) != "claude" {
        return;
    }
    let Some(file) = config_file(inner.options.claude_config_dir.as_deref()) else { return };
    if let Err(error) = trust(&file, dir) {
        tracing::warn!(file = %file.display(), folder = %dir.display(), %error, "could not mark the folder trusted for claude");
    }
}

/// Trusts `folder` in `file`, under its path as given and as resolved: claude keys a project by its working folder,
/// which the OS reports resolved (`/private/var/...` on macOS). Writes nothing when both are trusted already, so a
/// restart does not rewrite a file that running claude processes also write. A file that is not a JSON object is left
/// alone: overwriting it would lose the person's settings.
///
/// Running claude processes rewrite this file often. When it changes between the read and the rename, the write starts
/// again from the new contents, once; a second change is an error, so their edit is never lost under ours.
pub(crate) fn trust(file: &Path, folder: &Path) -> io::Result<()> {
    trust_checked(file, folder, &mut || {})
}

fn trust_checked(file: &Path, folder: &Path, before_rename: &mut dyn FnMut()) -> io::Result<()> {
    for _ in 0..2 {
        let read = stamp(file)?;
        let Some(text) = trusted_text(file, folder)? else { return Ok(()) };
        let temp = write_temp(file, &text)?;
        before_rename();
        if stamp(file)? != read {
            let _ = fs::remove_file(&temp);
            continue;
        }
        return fs::rename(temp, file);
    }
    Err(io::Error::other(format!("{} kept changing while it was being written", file.display())))
}

/// What a change to the file shows as: its modified time and length, or `None` while it does not exist.
fn stamp(file: &Path) -> io::Result<Option<(std::time::SystemTime, u64)>> {
    match fs::metadata(file) {
        Ok(meta) => Ok(Some((meta.modified()?, meta.len()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The file's new text with `folder` trusted, or `None` when it is trusted already.
fn trusted_text(file: &Path, folder: &Path) -> io::Result<Option<String>> {
    let mut config = match fs::read_to_string(file) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(config)) => config,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is not a JSON object", file.display()))),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(e),
    };
    let mut keys = vec![folder.to_string_lossy().into_owned()];
    if let Ok(resolved) = dunce::canonicalize(folder) {
        let resolved = resolved.to_string_lossy().into_owned();
        if !keys.contains(&resolved) {
            keys.push(resolved);
        }
    }
    let projects = config.entry("projects").or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(projects) = projects else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("projects in {} is not an object", file.display())));
    };
    let mut changed = false;
    for key in keys {
        let project = projects.entry(key).or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(project) = project
            && project.get("hasTrustDialogAccepted") != Some(&Value::Bool(true))
        {
            project.insert("hasTrustDialogAccepted".to_owned(), Value::Bool(true));
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    serde_json::to_string_pretty(&Value::Object(config)).map(Some).map_err(io::Error::other)
}

/// The text beside `file`, ready to rename over it, so claude never reads a half-written file. It keeps the old file's
/// permissions (claude makes it 0600).
fn write_temp(file: &Path, text: &str) -> io::Result<std::path::PathBuf> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = crate::paths::temporary_beside(file);
    fs::write(&temp, text)?;
    if let Ok(meta) = fs::metadata(file) {
        fs::set_permissions(&temp, meta.permissions())?;
    }
    Ok(temp)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{trust, trust_checked};

    fn read(file: &std::path::Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }

    #[test]
    fn trust_adds_the_key_and_keeps_everything_else() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join(".claude.json");
        std::fs::write(&file, json!({ "numStartups": 7, "projects": { "/other": { "allowedTools": ["x"] } } }).to_string()).unwrap();
        trust(&file, &folder).unwrap();
        let config = read(&file);
        assert_eq!(config["numStartups"], 7);
        assert_eq!(config["projects"]["/other"], json!({ "allowedTools": ["x"] }));
        let resolved = dunce::canonicalize(&folder).unwrap();
        for key in [folder.to_string_lossy(), resolved.to_string_lossy()] {
            assert_eq!(config["projects"][key.as_ref()]["hasTrustDialogAccepted"], true, "{key}");
        }
    }

    #[test]
    fn a_trusted_folder_is_not_written_again_and_a_missing_file_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dunce::canonicalize(dir.path()).unwrap();
        let file = dir.path().join("cfg/.claude.json");
        trust(&file, &folder).unwrap();
        assert_eq!(read(&file)["projects"][folder.to_string_lossy().as_ref()]["hasTrustDialogAccepted"], true);
        let before = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{before}\n")).unwrap();
        trust(&file, &folder).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{before}\n"), "nothing to change: no write");
    }

    #[test]
    fn a_config_that_is_not_a_json_object_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".claude.json");
        std::fs::write(&file, "{ broken").unwrap();
        assert!(trust(&file, dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");
    }

    fn claude_writes(file: &std::path::Path, key: &str) {
        let mut config = read(file);
        config[key] = json!(true);
        std::fs::write(file, config.to_string()).unwrap();
    }

    #[test]
    fn a_change_before_the_rename_is_read_again_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dunce::canonicalize(dir.path()).unwrap();
        let file = dir.path().join(".claude.json");
        std::fs::write(&file, json!({ "numStartups": 1 }).to_string()).unwrap();
        let mut calls = 0;
        trust_checked(&file, &folder, &mut || {
            calls += 1;
            if calls == 1 {
                claude_writes(&file, "claudeWroteThis");
            }
        })
        .unwrap();
        let config = read(&file);
        assert_eq!(calls, 2, "one retry");
        assert_eq!(config["claudeWroteThis"], true, "claude's write survives");
        assert_eq!(config["projects"][folder.to_string_lossy().as_ref()]["hasTrustDialogAccepted"], true);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temp file left");
    }

    #[test]
    fn a_file_that_changes_again_on_the_retry_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dunce::canonicalize(dir.path()).unwrap();
        let file = dir.path().join(".claude.json");
        std::fs::write(&file, "{}").unwrap();
        let mut calls = 0;
        let result = trust_checked(&file, &folder, &mut || {
            calls += 1;
            claude_writes(&file, &format!("write{calls}"));
        });
        assert!(result.is_err());
        let config = read(&file);
        assert_eq!((config["write1"].clone(), config["write2"].clone()), (json!(true), json!(true)));
        assert!(config.get("projects").is_none(), "ours is dropped, not written over theirs");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temp file left");
    }
}
