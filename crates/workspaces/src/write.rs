//! Writes `agent-workspace.yaml`.
//!
//! The write edits the document that is already on disk: it replaces the
//! keys a [`Workspace`] owns and keeps every other key. Comments do not
//! survive, because no mature Rust YAML editor keeps them; Hive's own config
//! migration already dropped them from existing manifests.

use std::fs;
use std::path::Path;

use serde_yaml::{Mapping, Value};

use crate::error::Error;
use crate::fsx;
use crate::manifest::{OnMissed, Schedule, WORKSPACE_VERSION, Workspace};
use crate::store::MANIFEST_FILE;

const NEW_FILE_MODE: u32 = 0o600;

/// Replaces the keys `workspace` owns in the manifest at `path`, creating the
/// file when it is missing. The result has keys in sorted order, which is how
/// Hive's migration wrote the existing files.
///
/// An empty `permission`, `agent`, `mcps`, `skills`, `schedules` or `context`
/// removes its key rather than writing an empty value. A version 6 file comes
/// out as version 7, without its `command`. The file keeps its mode, and a new file is
/// private (`0o600`). The write is atomic.
pub fn write_workspace(path: &Path, workspace: &Workspace) -> Result<(), Error> {
    let (mut document, mode) = match fs::read(path) {
        Ok(raw) => (parse_mapping(path, &raw)?, fsx::file_mode(path).ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Mapping::new(), None),
        Err(e) => return Err(Error::io(format!("read {}", path.display()), e)),
    };

    set(&mut document, "version", Value::from(WORKSPACE_VERSION));
    set(&mut document, "name", Value::from(workspace.name.clone()));
    // A version 6 file's command: `permission` and `agent` say what it said.
    document.remove("command");
    if workspace.permission.is_empty() {
        document.remove("permission");
    } else {
        set(&mut document, "permission", Value::from(workspace.permission.clone()));
    }
    if workspace.agent.is_empty() {
        document.remove("agent");
    } else {
        set(&mut document, "agent", serde_yaml::to_value(&workspace.agent).map_err(|e| Error::invalid(format!("agent-workspace.yaml: encode agent: {e}")))?);
    }
    set_list(&mut document, "mcps", &workspace.mcps);
    set_list(&mut document, "skills", &workspace.skills);
    set_schedules(&mut document, &workspace.schedules);
    set_context(&mut document, &workspace.context);

    let encoded = serde_yaml::to_string(&Value::Mapping(sorted(document))).map_err(|e| Error::invalid(format!("agent-workspace.yaml: encode: {e}")))?;
    fsx::write_atomic(path, encoded.as_bytes(), mode.unwrap_or(NEW_FILE_MODE)).map_err(|e| Error::io(format!("write {}", path.display()), e))
}

/// Checks that `dir` can be a folder under the root: one plain component that
/// does not start with a dot, which the root keeps for its own folders
/// (`.shared`).
pub fn validate_dir_name(dir: &str) -> Result<(), Error> {
    if !fsx::valid_dir_name(dir) || dir.starts_with('.') || dir.contains(['\r', '\n']) {
        return Err(Error::invalid(format!("{dir:?} is not a valid workspace folder name: use one plain name, with no slash and no leading dot")));
    }
    Ok(())
}

/// Creates the folder `dir` under `root` with its manifest and, when it has
/// none, an `AGENTS.md` that holds the workspace's name. Fails without
/// writing anything when the name or the manifest is invalid, and fails when
/// the folder exists. Returns the folder.
///
/// The root must exist: a missing root is an unmounted volume or a wrong
/// path, which this does not paper over by creating it.
pub fn create_workspace(root: &Path, dir: &str, workspace: &Workspace) -> Result<std::path::PathBuf, Error> {
    validate_dir_name(dir)?;
    workspace.validate()?;
    let path = root.join(dir);
    if let Err(e) = fs::create_dir(&path) {
        return Err(match e.kind() {
            std::io::ErrorKind::AlreadyExists => Error::invalid(format!("{} already exists", path.display())),
            _ => Error::io(format!("create {}", path.display()), e),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
    }
    write_workspace(&path.join(MANIFEST_FILE), workspace)?;
    let agents = path.join("AGENTS.md");
    if !fsx::exists_lstat(&agents).map_err(|e| Error::io(format!("stat {}", agents.display()), e))? {
        fsx::write_atomic(&agents, format!("# {}\n", workspace.name).as_bytes(), NEW_FILE_MODE).map_err(|e| Error::io(format!("write {}", agents.display()), e))?;
    }
    Ok(path)
}

fn parse_mapping(path: &Path, raw: &[u8]) -> Result<Mapping, Error> {
    let value: Value = serde_yaml::from_slice(raw).map_err(|e| Error::invalid(format!("agent-workspace.yaml {}: parse: {e}", path.display())))?;
    match value {
        Value::Mapping(mapping) => Ok(mapping),
        Value::Null => Ok(Mapping::new()),
        _ => Err(Error::invalid(format!("agent-workspace.yaml {}: document is not a mapping", path.display()))),
    }
}

fn set(mapping: &mut Mapping, key: &str, value: Value) {
    mapping.insert(Value::from(key), value);
}

fn set_list(mapping: &mut Mapping, key: &str, values: &[String]) {
    if values.is_empty() {
        mapping.remove(key);
    } else {
        set(mapping, key, values.iter().cloned().map(Value::from).collect());
    }
}

/// Hive trims trailing blank space and leading blank lines, and a multi-line
/// value ends in a newline so it stays a plain `|` block.
fn normalized_context(context: &str) -> String {
    let mut context = context.trim_end_matches([' ', '\t', '\r', '\n']);
    while let Some((line, rest)) = context.split_once('\n') {
        if !line.trim().is_empty() {
            break;
        }
        context = rest;
    }
    if context.contains('\n') { format!("{context}\n") } else { context.to_owned() }
}

fn set_context(mapping: &mut Mapping, context: &str) {
    let context = normalized_context(context);
    if context.is_empty() {
        mapping.remove("context");
        return;
    }
    // Writing the same text again would only restyle the file's own block.
    if mapping.get("context").and_then(Value::as_str) == Some(context.as_str()) {
        return;
    }
    set(mapping, "context", Value::from(context));
}

/// Reconciles by schedule id, so an entry's keys this build does not know
/// survive. Entries come out in the order of `schedules`.
fn set_schedules(mapping: &mut Mapping, schedules: &[Schedule]) {
    if schedules.is_empty() {
        mapping.remove("schedules");
        return;
    }
    let existing: Vec<Mapping> = mapping.get("schedules").and_then(Value::as_sequence).map(|entries| entries.iter().filter_map(|entry| entry.as_mapping().cloned()).collect()).unwrap_or_default();
    let entries = schedules
        .iter()
        .map(|schedule| {
            let mut entry = existing.iter().find(|entry| entry.get("id").and_then(Value::as_str) == Some(&schedule.id)).cloned().unwrap_or_default();
            apply_schedule(&mut entry, schedule);
            Value::Mapping(sorted(entry))
        })
        .collect();
    set(mapping, "schedules", Value::Sequence(entries));
}

/// Defaults are removed rather than written, and an empty name stays absent:
/// writing the display name would save the id as a name nobody typed.
fn apply_schedule(entry: &mut Mapping, schedule: &Schedule) {
    set(entry, "id", Value::from(schedule.id.clone()));
    if schedule.name.is_empty() {
        entry.remove("name");
    } else {
        set(entry, "name", Value::from(schedule.name.clone()));
    }
    set(entry, "cron", Value::from(schedule.cron.clone()));
    set(entry, "prompt", Value::from(schedule.prompt.clone()));
    if schedule.disabled {
        set(entry, "disabled", Value::from(true));
    } else {
        entry.remove("disabled");
    }
    match schedule.on_missed {
        OnMissed::Run => {
            entry.remove("on_missed");
        }
        OnMissed::Skip => set(entry, "on_missed", Value::from("skip")),
    }
}

/// String keys in sorted order. A non-string key (not valid in a manifest)
/// keeps its place after them.
fn sorted(mapping: Mapping) -> Mapping {
    let (mut strings, others): (Vec<_>, Vec<_>) = mapping.into_iter().partition(|(key, _)| key.is_string());
    strings.sort_by(|(a, _), (b, _)| a.as_str().cmp(&b.as_str()));
    strings.into_iter().chain(others).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{AgentExtras, AgentRules, load_workspace};

    fn workspace() -> Workspace {
        Workspace {
            version: WORKSPACE_VERSION,
            name: "Demo".into(),
            permission: "auto".into(),
            agent: AgentRules {
                requires: vec!["claude".into()],
                extras: [("claude".to_owned(), AgentExtras { args: vec!["--settings".into(), "hooks file.json".into()] })].into(),
                ..AgentRules::default()
            },
            mcps: vec!["playwright".into()],
            skills: vec!["infra".into()],
            context: "Be careful.\nAsk first.\n".into(),
            schedules: vec![Schedule {
                id: "nightly".into(),
                name: "Nightly".into(),
                cron: "0 8 * * *".into(),
                prompt: "Line one.\n\nLine two with \"quotes\" and a: colon.\n".into(),
                ..Schedule::default()
            }],
            ..Workspace::default()
        }
    }

    fn read(dir: &Path) -> String {
        fs::read_to_string(dir.join("agent-workspace.yaml")).unwrap()
    }

    #[test]
    fn a_workspace_round_trips_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-workspace.yaml");
        let mut want = workspace();
        write_workspace(&path, &want).unwrap();
        want.dir = dir.path().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(load_workspace(&path).unwrap(), want);
    }

    #[test]
    fn keys_are_sorted_and_a_multi_line_prompt_is_a_block_scalar() {
        let dir = tempfile::tempdir().unwrap();
        write_workspace(&dir.path().join("agent-workspace.yaml"), &workspace()).unwrap();
        let text = read(dir.path());
        let keys: Vec<&str> = text.lines().filter(|line| !line.starts_with([' ', '-']) && line.contains(':')).map(|line| line.split(':').next().unwrap()).collect();
        assert_eq!(keys, ["agent", "context", "mcps", "name", "permission", "schedules", "skills", "version"]);
        assert!(text.contains("prompt: |"), "{text}");
        assert!(text.contains("context: |"), "{text}");
    }

    #[test]
    fn unknown_keys_survive_and_empty_lists_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-workspace.yaml");
        fs::write(
            &path,
            "version: 6\nname: Old\ncommand: claude\nmcps: [a]\nskills: [b]\ncontext: hi\nfuture: {x: 1}\nschedules:\n  - id: nightly\n    cron: 0 8 * * *\n    prompt: p\n    extra: kept\n",
        )
        .unwrap();
        let ws = Workspace { name: "New".into(), ..Workspace::default() };
        write_workspace(&path, &ws).unwrap();
        let text = read(dir.path());
        assert!(text.contains("future:"), "{text}");
        for gone in ["mcps", "skills", "context", "schedules", "extra", "command", "permission", "agent"] {
            assert!(!text.contains(gone), "{gone}: {text}");
        }
        assert!(text.contains("name: New") && text.contains("version: 7"), "{text}");

        let mut with_schedule = workspace();
        with_schedule.schedules[0].id = "nightly".into();
        fs::write(&path, "version: 6\nname: Old\ncommand: claude\nschedules:\n  - id: nightly\n    cron: 1 1 * * *\n    prompt: p\n    extra: kept\n").unwrap();
        write_workspace(&path, &with_schedule).unwrap();
        let text = read(dir.path());
        assert!(text.contains("extra: kept"), "{text}");
        assert!(text.contains("cron: 0 8 * * *"), "{text}");
    }

    #[test]
    fn defaults_are_omitted_and_non_defaults_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-workspace.yaml");
        let mut ws = workspace();
        ws.schedules[0].name.clear();
        write_workspace(&path, &ws).unwrap();
        let text = read(dir.path());
        for absent in ["name: Nightly", "disabled", "on_missed"] {
            assert!(!text.contains(absent), "{absent}: {text}");
        }
        ws.schedules[0].disabled = true;
        ws.schedules[0].on_missed = OnMissed::Skip;
        write_workspace(&path, &ws).unwrap();
        let text = read(dir.path());
        assert!(text.contains("disabled: true") && text.contains("on_missed: skip"), "{text}");
        let loaded = load_workspace(&path).unwrap();
        assert!(loaded.schedules[0].disabled);
        assert_eq!(loaded.schedules[0].on_missed, OnMissed::Skip);
    }

    #[test]
    fn haydens_homelab_manifest_survives_a_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-workspace.yaml");
        fs::write(&path, include_str!("../testdata/hive-manifests/homelab.yaml")).unwrap();
        let before = load_workspace(&path).unwrap();
        assert!(before.from_v6.is_some());
        write_workspace(&path, &before).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("version: 7") && text.contains("permission: full") && !text.contains("command:"), "{text}");
        assert_eq!(load_workspace(&path).unwrap(), Workspace { from_v6: None, ..before });
    }

    #[cfg(unix)]
    #[test]
    fn modes_are_kept_and_new_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-workspace.yaml");
        write_workspace(&path, &workspace()).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_workspace(&path, &workspace()).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o644);
    }

    #[test]
    fn a_non_mapping_document_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-workspace.yaml");
        fs::write(&path, "- a\n- b\n").unwrap();
        assert!(write_workspace(&path, &workspace()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "- a\n- b\n");
    }

    #[test]
    fn create_writes_the_folder_once_and_refuses_bad_names_and_manifests() {
        let root = tempfile::tempdir().unwrap();
        let path = create_workspace(root.path(), "home", &workspace()).unwrap();
        assert_eq!(load_workspace(&path.join("agent-workspace.yaml")).unwrap().name, "Demo");
        assert_eq!(fs::read_to_string(path.join("AGENTS.md")).unwrap(), "# Demo\n");

        let again = create_workspace(root.path(), "home", &workspace()).unwrap_err().to_string();
        assert!(again.contains("already exists"), "{again}");
        for bad in ["", ".", "..", ".shared", "a/b", "a\nb"] {
            assert!(create_workspace(root.path(), bad, &workspace()).is_err(), "{bad:?}");
        }
        let broken = Workspace { permission: "yolo".into(), ..workspace() };
        assert!(create_workspace(root.path(), "broken", &broken).is_err());
        assert!(!root.path().join("broken").exists());
    }
}
