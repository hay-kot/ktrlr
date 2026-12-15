//! Marks a folder trusted for the agent programs that ask before they work in a folder they have not seen, so the
//! agent does not stop on that question with its prompt waiting. Each writes only its own trust key and keeps the rest
//! of the person's config as it was read.
//!
//! - claude: `projects.<folder>.hasTrustDialogAccepted` in its global config (as Hive does). The daemon sets it for a
//!   chat's workspace folder (t-pwsvrgt6), the checkout of an agent in the conversation view (t-vmrnnwoa) and a
//!   checkout it made for a session.
//! - codex: `[projects."<folder>"] trust_level = "trusted"` in `config.toml`, for a checkout the daemon made. codex
//!   asks "Trust this folder?" otherwise.
//! - pi: `"<folder>": true` in its `trust.json`, for a checkout the daemon made. pi asks when the folder has `.pi`
//!   resources or `.agents/skills`.
//!
//! A copy on write gets a new random path for every session, so without this each new session asked (t-07e5f4uk).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};
use sessions::Identity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Program {
    Claude,
    Codex,
    Pi,
}

impl Program {
    fn of(inner: &crate::Inner, identity: Option<&Identity>) -> Option<Self> {
        use ::workspaces::driver::Trust;
        match inner.agent_drivers.registry().get(&identity?.driver)?.trust {
            Trust::Claude => Some(Self::Claude),
            Trust::Codex => Some(Self::Codex),
            Trust::Pi => Some(Self::Pi),
            Trust::None => None,
        }
    }

    /// The file this program keeps its folder trust in, on this daemon's machine.
    fn file(self, inner: &crate::Inner) -> Option<PathBuf> {
        match self {
            Self::Claude => config_file(inner.options.claude_config_dir.as_deref()),
            Self::Codex => crate::conversation::codex_home(inner).map(|home| home.join("config.toml")),
            Self::Pi => crate::conversation::pi::agent_dir(inner).map(|dir| dir.join("trust.json")),
        }
    }

    fn trust(self, file: &Path, folder: &Path) -> io::Result<()> {
        match self {
            Self::Claude => trust(file, folder),
            Self::Codex => trust_codex(file, folder),
            Self::Pi => trust_pi(file, folder),
        }
    }
}

/// Claude Code's global config: `.claude.json` in `CLAUDE_CONFIG_DIR` when that is set, else in the home folder (not in
/// `~/.claude`). `config_dir` is the daemon's override of `CLAUDE_CONFIG_DIR`, which tests set.
pub(crate) fn config_file(config_dir: Option<&Path>) -> Option<PathBuf> {
    let dir = config_dir.map(Path::to_path_buf).or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()).map(PathBuf::from));
    match dir {
        Some(dir) => Some(dir.join(".claude.json")),
        None => std::env::home_dir().map(|home| home.join(".claude.json")),
    }
}

/// Trusts `dir` for the agent `identity` names (claude, codex or pi) before the daemon starts it there. Only for a
/// folder the daemon made: trusting lets the program load the folder's own config and hooks, which is the person's
/// call for a folder of theirs. A failed write only brings the question back, so it is logged and the agent starts.
pub(crate) fn trust_for(inner: &crate::Inner, identity: Option<&Identity>, dir: &Path) {
    if let Some(program) = Program::of(inner, identity) {
        apply(inner, program, dir);
    }
}

/// Trusts `dir` for claude before the daemon starts an agent there, when `identity` names claude. claude asks whether to
/// trust a folder it has not seen: a chat's prompt waits behind that question, and an agent that runs in the
/// conversation view (where claude's structured mode skips it) meets it when the person switches it to a terminal
/// (t-vmrnnwoa). A failed write only brings the question back, so it is logged and the agent starts anyway.
pub(crate) fn trust_for_claude(inner: &crate::Inner, identity: Option<&Identity>, dir: &Path) {
    if Program::of(inner, identity) == Some(Program::Claude) {
        apply(inner, Program::Claude, dir);
    }
}

fn apply(inner: &crate::Inner, program: Program, dir: &Path) {
    let Some(file) = program.file(inner) else { return };
    if let Err(error) = program.trust(&file, dir) {
        tracing::warn!(?program, file = %file.display(), folder = %dir.display(), %error, "could not mark the folder trusted for the agent");
    }
}

/// Trusts `folder` for claude in `file`, under its path as given and as resolved: claude keys a project by its working
/// folder, which the OS reports resolved (`/private/var/...` on macOS). Writes nothing when both are trusted already, so
/// a restart does not rewrite a file that running claude processes also write. A file that is not a JSON object is
/// left alone: overwriting it would lose the person's settings.
pub(crate) fn trust(file: &Path, folder: &Path) -> io::Result<()> {
    trust_checked(file, folder, &mut || {})
}

fn trust_checked(file: &Path, folder: &Path, before_rename: &mut dyn FnMut()) -> io::Result<()> {
    write_checked(file, &|| trusted_text(file, folder), before_rename)
}

/// Trusts `folder` for codex in its `config.toml`, under its path as given and as resolved (codex looks a project up by
/// its resolved working folder). The table is added at the end of the file's own text, so the person's comments and
/// layout stay. A project that already has an entry keeps it, `untrusted` included: that is a decision someone made.
/// A file that is not valid TOML, or that would not be after the addition (`projects` as an inline table), is left
/// alone.
pub(crate) fn trust_codex(file: &Path, folder: &Path) -> io::Result<()> {
    write_checked(file, &|| codex_text(file, folder), &mut || {})
}

/// Trusts `folder` for pi in its `trust.json`, under its resolved path, which is how pi keys it. Held under pi's own
/// lock on the file (`trust.json.lock`, a folder), so a pi that saves a trust decision at the same time waits.
pub(crate) fn trust_pi(file: &Path, folder: &Path) -> io::Result<()> {
    let _lock = PiLock::take(file)?;
    write_checked(file, &|| pi_text(file, folder), &mut || {})
}

/// Running agents rewrite their config files often. When the file changes between the read and the rename, the write
/// starts again from the new contents, once; a second change is an error, so their edit is never lost under ours.
fn write_checked(file: &Path, new_text: &dyn Fn() -> io::Result<Option<String>>, before_rename: &mut dyn FnMut()) -> io::Result<()> {
    for _ in 0..2 {
        let read = stamp(file)?;
        let Some(text) = new_text()? else { return Ok(()) };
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

fn read_or_empty(file: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn resolved(folder: &Path) -> Option<String> {
    dunce::canonicalize(folder).ok().map(|path| path.to_string_lossy().into_owned())
}

/// `folder` as given, then as resolved when that differs.
fn given_and_resolved(folder: &Path) -> Vec<String> {
    let mut keys = vec![folder.to_string_lossy().into_owned()];
    if let Some(resolved) = resolved(folder).filter(|r| !keys.contains(r)) {
        keys.push(resolved);
    }
    keys
}

fn json_object(file: &Path) -> io::Result<Map<String, Value>> {
    match read_or_empty(file)? {
        Some(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(object)) => Ok(object),
            _ => Err(invalid(format!("{} is not a JSON object", file.display()))),
        },
        None => Ok(Map::new()),
    }
}

/// claude's file's new text with `folder` trusted, or `None` when it is trusted already.
fn trusted_text(file: &Path, folder: &Path) -> io::Result<Option<String>> {
    let mut config = json_object(file)?;
    let projects = config.entry("projects").or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(projects) = projects else {
        return Err(invalid(format!("projects in {} is not an object", file.display())));
    };
    let mut changed = false;
    for key in given_and_resolved(folder) {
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

/// codex's `config.toml` with a trusted table added for each of `folder`'s keys it has no entry for, or `None`.
fn codex_text(file: &Path, folder: &Path) -> io::Result<Option<String>> {
    let text = read_or_empty(file)?.unwrap_or_default();
    let parse = |text: &str| text.parse::<toml::Table>().map_err(|e| invalid(format!("{} is not valid TOML: {e}", file.display())));
    let config = parse(&text)?;
    let projects = config.get("projects").and_then(toml::Value::as_table);
    let missing: Vec<String> = given_and_resolved(folder).into_iter().filter(|key| projects.is_none_or(|p| !p.contains_key(key))).collect();
    if missing.is_empty() {
        return Ok(None);
    }
    let mut out = text;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for key in missing {
        out.push_str(&format!("\n[projects.{}]\ntrust_level = \"trusted\"\n", toml_basic_string(&key)));
    }
    parse(&out)?;
    Ok(Some(out))
}

fn toml_basic_string(s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// pi's `trust.json` with `folder` trusted, or `None` when it is trusted already. pi sorts the keys and ends the file
/// with a newline; so does this.
fn pi_text(file: &Path, folder: &Path) -> io::Result<Option<String>> {
    let mut trust = json_object(file)?;
    let key = resolved(folder).unwrap_or_else(|| folder.to_string_lossy().into_owned());
    if trust.get(&key) == Some(&Value::Bool(true)) {
        return Ok(None);
    }
    trust.insert(key, Value::Bool(true));
    let sorted: std::collections::BTreeMap<_, _> = trust.into_iter().collect();
    let mut text = serde_json::to_string_pretty(&sorted).map_err(io::Error::other)?;
    text.push('\n');
    Ok(Some(text))
}

/// pi's lock on its `trust.json` (proper-lockfile): a folder beside it, made to take the lock and removed to let it go.
/// pi refreshes a held lock's time every few seconds and counts one older than 10 s as left behind.
struct PiLock(PathBuf);

impl PiLock {
    const STALE: Duration = Duration::from_secs(10);

    fn take(file: &Path) -> io::Result<Self> {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut path = file.as_os_str().to_owned();
        path.push(".lock");
        let path = PathBuf::from(path);
        for _ in 0..10 {
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Self::STALE));
                    if stale {
                        let _ = fs::remove_dir(&path);
                    } else {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(io::ErrorKind::WouldBlock, format!("{} is held", path.display())))
    }
}

impl Drop for PiLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// The text beside `file`, ready to rename over it, so the agent never reads a half-written file. It keeps the old
/// file's permissions (claude makes its config 0600).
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

    use super::{trust, trust_checked, trust_codex, trust_pi};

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

    fn codex_project(file: &std::path::Path, key: &str) -> Option<toml::Value> {
        let config: toml::Table = std::fs::read_to_string(file).unwrap().parse().unwrap();
        config.get("projects")?.get(key).cloned()
    }

    #[test]
    fn codex_gets_a_trusted_table_and_keeps_the_file_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("work \"quoted\"");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("config.toml");
        let before = "# my settings\nmodel = \"o3\"\n\n[projects.\"/other\"]\ntrust_level = \"untrusted\"";
        std::fs::write(&file, before).unwrap();
        trust_codex(&file, &folder).unwrap();
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.starts_with(before), "the person's text stays as it was: {after}");
        let resolved = dunce::canonicalize(&folder).unwrap();
        for key in [folder.to_string_lossy(), resolved.to_string_lossy()] {
            assert_eq!(codex_project(&file, &key).unwrap()["trust_level"].as_str(), Some("trusted"), "{key}");
        }
        assert_eq!(codex_project(&file, "/other").unwrap()["trust_level"].as_str(), Some("untrusted"));

        trust_codex(&file, &folder).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), after, "trusted already: no write");
    }

    #[test]
    fn codex_keeps_a_decision_on_the_folder_and_leaves_a_file_it_cannot_extend_alone() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dunce::canonicalize(dir.path()).unwrap();
        let key = folder.to_string_lossy().into_owned();
        let file = dir.path().join("config.toml");
        let decided = format!("[projects.{key:?}]\ntrust_level = \"untrusted\"\n");
        std::fs::write(&file, &decided).unwrap();
        trust_codex(&file, &folder).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), decided, "the person's untrusted stays");

        for text in ["model = ", "projects = { }\n"] {
            std::fs::write(&file, text).unwrap();
            assert!(trust_codex(&file, &folder).is_err(), "{text}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }

        std::fs::remove_file(&file).unwrap();
        trust_codex(&file, &folder).unwrap();
        assert_eq!(codex_project(&file, &key).unwrap()["trust_level"].as_str(), Some("trusted"), "a missing file is made");
    }

    #[test]
    fn pi_gets_the_resolved_folder_sorted_beside_the_others_and_waits_for_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("agent/trust.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, json!({ "/zzz": false, "/aaa": true }).to_string()).unwrap();
        trust_pi(&file, &folder).unwrap();
        let resolved = dunce::canonicalize(&folder).unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&file).unwrap();
        let config = read(&file);
        assert_eq!((config["/aaa"].clone(), config["/zzz"].clone(), config[resolved.as_str()].clone()), (json!(true), json!(false), json!(true)));
        let order: Vec<usize> = ["/aaa", resolved.as_str(), "/zzz"].iter().map(|k| text.find(&format!("{k:?}")).unwrap()).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]) && text.ends_with('\n'), "{text}");
        assert!(!dir.path().join("agent/trust.json.lock").exists(), "the lock is let go");

        let lock = dir.path().join("agent/trust.json.lock");
        std::fs::create_dir(&lock).unwrap();
        let other = dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        assert!(trust_pi(&file, &other).is_err(), "pi holds its lock");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
}
