//! Marks a chat's workspace folder trusted in Claude Code's global config before claude starts there, so a new
//! workspace's first chat does not stop on "Is this a project you trust?" with its prompt waiting (t-pwsvrgt6).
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

/// Trusts `folder` in `file`, under its path as given and as resolved: claude keys a project by its working folder,
/// which the OS reports resolved (`/private/var/...` on macOS). Writes nothing when both are trusted already, so a
/// restart does not rewrite a file that running claude processes also write. A file that is not a JSON object is left
/// alone: overwriting it would lose the person's settings.
pub(crate) fn trust(file: &Path, folder: &Path) -> io::Result<()> {
    let mut config = match fs::read_to_string(file) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(config)) => config,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is not a JSON object", file.display()))),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(e),
    };
    let mut keys = vec![folder.to_string_lossy().into_owned()];
    if let Ok(resolved) = folder.canonicalize() {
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
        return Ok(());
    }
    let text = serde_json::to_string_pretty(&Value::Object(config)).map_err(io::Error::other)?;
    write_replacing(file, &text)
}

/// A rename, so claude never reads a half-written file; the new file keeps the old one's permissions (claude makes it 0600).
fn write_replacing(file: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = file.with_extension(format!("ktrlr-{}", std::process::id()));
    fs::write(&temp, text)?;
    if let Ok(meta) = fs::metadata(file) {
        fs::set_permissions(&temp, meta.permissions())?;
    }
    fs::rename(temp, file)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::trust;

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
        let resolved = folder.canonicalize().unwrap();
        for key in [folder.to_string_lossy(), resolved.to_string_lossy()] {
            assert_eq!(config["projects"][key.as_ref()]["hasTrustDialogAccepted"], true, "{key}");
        }
    }

    #[test]
    fn a_trusted_folder_is_not_written_again_and_a_missing_file_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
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
}
