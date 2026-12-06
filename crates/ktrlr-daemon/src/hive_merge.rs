//! `hive.import`: merges groups of a Hive setup into this machine's `daemon.json` and agent workspaces folder.
//! Everything the machine already has wins, so a repeated import adds nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ktrlr_ops::agent::hive::{HiveImportIn, HiveImportOut, HiveImportResult, HiveSkipped};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::agent_workspaces::{expand_home, workspaces_root};
use crate::config::{self, Config};
use crate::hive_import::{Translation, translate};
use crate::hive_inventory::{DEFAULT_FILE, WORKSPACE_MANIFEST, same_path, settings_dir};
use crate::{Inner, lock};

pub(crate) fn run(inner: &Arc<Inner>, input: HiveImportIn) -> Result<HiveImportOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a hive.import to its machine"));
    }
    let file = expand_home(input.file.as_deref().unwrap_or(DEFAULT_FILE));
    let current = lock(&inner.config).clone();
    import(&file, &input.groups, input.dry_run, &current, &inner.options.paths.config_home, |c| *lock(&inner.config) = c.clone())
}

/// `apply` gets the config the write produced, under the write lock, so the daemon uses it before the watcher reloads.
fn import(file: &Path, groups: &[String], dry_run: bool, current: &Config, home: &Path, apply: impl FnOnce(&Config)) -> Result<HiveImportOut, RpcError> {
    let plan = plan(file, groups, current, home).map_err(|e| RpcError::new(ErrorKind::Invalid, e))?;
    let mut out = HiveImportOut { machine: LOCAL.to_owned(), dry_run, backup: None, results: plan.results, dropped: plan.dropped };
    if dry_run {
        return Ok(out);
    }
    if !plan.keys.is_empty() {
        out.backup = back_up(home).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("{e}; nothing changed")))?.map(|p| p.display().to_string());
        config::write_keys(home, &plan.keys, apply).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    }
    for copy in plan.copies {
        let result = out.results.iter_mut().find(|r| r.key == "agent_workspaces").expect("a copy comes from the agent_workspaces group");
        if let Err(why) = copy_workspace(&copy.from, &copy.to) {
            result.added.retain(|n| *n != copy.name);
            result.skipped.push(HiveSkipped { item: copy.name, why });
        }
    }
    Ok(out)
}

struct Copy {
    name: String,
    from: PathBuf,
    to: PathBuf,
}

struct Plan {
    results: Vec<HiveImportResult>,
    /// The daemon.json keys to set, only the ones that change.
    keys: Vec<(&'static str, Value)>,
    copies: Vec<Copy>,
    dropped: Vec<String>,
}

fn plan(file: &Path, groups: &[String], current: &Config, config_home: &Path) -> Result<Plan, String> {
    let shown = file.display().to_string();
    let yaml = std::fs::read_to_string(file).map_err(|e| format!("cannot read Hive's config {shown}: {e}"))?;
    let root: serde_yaml::Value = serde_yaml::from_str(&yaml).map_err(|e| format!("{shown} is not YAML: {e}"))?;
    let translation = translate(&yaml).map_err(|e| format!("{shown}: {e}"))?;
    let hive_home = file.parent().unwrap_or(Path::new("."));

    let mut plan = Plan { results: Vec::new(), keys: Vec::new(), copies: Vec::new(), dropped: Vec::new() };
    if groups.iter().any(|g| g == "agents" || g == "rules") {
        plan.dropped = translation.dropped.clone();
    }
    let mut seen = Vec::new();
    for group in groups {
        if seen.contains(group) {
            continue;
        }
        seen.push(group.clone());
        let mut result = HiveImportResult { key: group.clone(), added: Vec::new(), kept: Vec::new(), skipped: Vec::new() };
        match group.as_str() {
            "repo_folders" => repo_folders(&root, current, &mut result, &mut plan.keys),
            "agents" => agents(&translation, current, &mut result, &mut plan.keys),
            "rules" => rules(&translation, current, &mut result, &mut plan.keys),
            "drive_root" => drive_root(&root, current, config_home, &mut result, &mut plan.keys),
            "agent_workspaces" => agent_workspaces(hive_home, &workspaces_root(&current.agent_workspaces, config_home), &mut result, &mut plan.copies),
            other => return Err(format!("{other:?} is not an importable group")),
        }
        plan.results.push(result);
    }
    Ok(plan)
}

fn repo_folders(root: &serde_yaml::Value, current: &Config, result: &mut HiveImportResult, keys: &mut Vec<(&'static str, Value)>) {
    let mut folders = current.workspaces.clone();
    let hive = root.get("workspaces").and_then(serde_yaml::Value::as_sequence).into_iter().flatten().filter_map(|p| p.as_str());
    for path in hive {
        if folders.iter().any(|f| same_path(f, path)) {
            result.kept.push(path.to_owned());
        } else {
            folders.push(path.to_owned());
            result.added.push(path.to_owned());
        }
    }
    if !result.added.is_empty() {
        keys.push(("workspaces", json!(folders)));
    }
}

fn agents(translation: &Translation, current: &Config, result: &mut HiveImportResult, keys: &mut Vec<(&'static str, Value)>) {
    let mut merged = current.agents.clone();
    for (name, profile) in &translation.agents.profiles {
        if merged.profiles.contains_key(name) {
            result.kept.push(format!("{name} (kept yours)"));
        } else {
            merged.profiles.insert(name.clone(), profile.clone());
            result.added.push(name.clone());
        }
    }
    if merged.default.is_none()
        && let Some(default) = &translation.agents.default
    {
        merged.default = Some(default.clone());
        result.added.push(format!("default {default}"));
    }
    if !result.added.is_empty() {
        let mut value = serde_json::to_value(&merged).expect("agents serialize");
        if value["default"].is_null() {
            value.as_object_mut().expect("agents is an object").remove("default");
        }
        keys.push(("agents", value));
    }
}

fn rules(translation: &Translation, current: &Config, result: &mut HiveImportResult, keys: &mut Vec<(&'static str, Value)>) {
    let mut merged = current.rules.clone();
    for rule in &translation.rules {
        let name = if rule.pattern.is_empty() { "everything".to_owned() } else { rule.pattern.clone() };
        if merged.iter().any(|r| r.pattern == rule.pattern) {
            result.skipped.push(HiveSkipped { item: name, why: "a rule with this pattern exists".into() });
        } else {
            merged.push(rule.clone());
            result.added.push(name);
        }
    }
    if !result.added.is_empty() {
        keys.push(("rules", serde_json::to_value(&merged).expect("rules serialize")));
    }
}

fn drive_root(root: &serde_yaml::Value, current: &Config, config_home: &Path, result: &mut HiveImportResult, keys: &mut Vec<(&'static str, Value)>) {
    let Some(base) = root.get("context").and_then(|c| c.get("base_dir")).and_then(serde_yaml::Value::as_str).filter(|p| !p.is_empty()) else { return };
    match current.drive.root.as_deref() {
        Some(existing) if same_path(existing, base) => result.kept.push(base.to_owned()),
        Some(existing) => result.skipped.push(HiveSkipped { item: base.to_owned(), why: format!("this machine's Drive root is {existing}") }),
        None => {
            // The other `drive` keys stay: the whole object is read from the file, not rebuilt from the typed config.
            let mut drive = std::fs::read_to_string(config_home.join("daemon.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.get("drive").cloned()).filter(Value::is_object).unwrap_or_else(|| json!({}));
            drive["root"] = json!(base);
            keys.push(("drive", drive));
            result.added.push(base.to_owned());
        }
    }
}

fn agent_workspaces(hive_home: &Path, target: &Path, result: &mut HiveImportResult, copies: &mut Vec<Copy>) {
    let Some(source) = settings_dir(hive_home).map(|d| d.join("workspaces")) else { return };
    let mut names: Vec<String> = std::fs::read_dir(&source).into_iter().flatten().flatten().filter(|e| e.path().join(WORKSPACE_MANIFEST).is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for name in names {
        let plain = Path::new(&name).components().count() == 1 && Path::new(&name).file_name().is_some_and(|n| n == name.as_str());
        let why = if !plain {
            Some("not a plain folder name")
        } else if !target.is_dir() {
            Some("the agent workspace root is not a folder")
        } else if target.join(&name).symlink_metadata().is_ok() {
            Some("exists")
        } else {
            None
        };
        match why {
            Some(why) if why == "exists" => result.kept.push(name),
            Some(why) => result.skipped.push(HiveSkipped { item: name, why: why.into() }),
            None => {
                result.added.push(name.clone());
                copies.push(Copy { from: source.join(&name), to: target.join(&name), name });
            }
        }
    }
}

/// Copies `daemon.json` beside itself. A missing file has nothing to lose, so it gets no backup.
fn back_up(home: &Path) -> Result<Option<PathBuf>, String> {
    let file = home.join("daemon.json");
    if !file.is_file() {
        return Ok(None);
    }
    let backup = home.join(format!("daemon.json.bak-hive-{}", stamp()));
    std::fs::copy(&file, &backup).map_err(|e| format!("cannot back up {}: {e}", file.display()))?;
    Ok(Some(backup))
}

fn stamp() -> String {
    let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::system());
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", now.year(), now.month(), now.day(), now.hour(), now.minute(), now.second())
}

/// Copies into a hidden sibling first and renames it into place, so a failed copy never leaves a half workspace under its name.
fn copy_workspace(from: &Path, to: &Path) -> Result<(), String> {
    let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let staging = to.with_file_name(format!(".{name}.hive-import"));
    let _ = std::fs::remove_dir_all(&staging);
    let copied = copy_tree(from, &staging).and_then(|()| std::fs::rename(&staging, to));
    copied.map_err(|e| {
        let _ = std::fs::remove_dir_all(&staging);
        format!("copy failed: {e}")
    })
}

/// A symlink is copied as a link and never followed, so the copy cannot pull in files from outside the workspace folder.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_symlink() {
            copy_link(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
}

/// A symlink on Windows needs Developer Mode or admin. Without it, the link's
/// target is copied instead, and a link to nothing is left out.
#[cfg(windows)]
fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    let target = std::fs::read_link(from)?;
    let made = match std::fs::metadata(from) {
        Ok(meta) if meta.is_dir() => std::os::windows::fs::symlink_dir(&target, to),
        _ => std::os::windows::fs::symlink_file(&target, to),
    };
    match made {
        Ok(()) => Ok(()),
        Err(_) => match std::fs::metadata(from) {
            Ok(meta) if meta.is_dir() => copy_tree(from, to),
            Ok(_) => std::fs::copy(from, to).map(|_| ()),
            Err(_) => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "workspaces:\n  - /srv/code\n  - /srv/work/\ncontext:\n  base_dir: /srv/context\nagents:\n  default: claude\n  claude:\n    command: claude\n    flags: [--fast]\n  pi:\n    command: pi\nrules:\n  - pattern: \".*[:/]acme/web\"\n    commands: [make setup]\n";

    struct Fixture {
        hive: tempfile::TempDir,
        ktrlr: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Fixture {
            let hive = tempfile::tempdir().unwrap();
            std::fs::write(hive.path().join("config.yaml"), CONFIG).unwrap();
            let ktrlr = tempfile::tempdir().unwrap();
            std::fs::create_dir(ktrlr.path().join("workspaces")).unwrap();
            Fixture { hive, ktrlr }
        }

        fn add_hive_workspace(&self, name: &str) {
            let dir = self.hive.path().join("workspaces").join(name);
            std::fs::create_dir_all(dir.join("notes")).unwrap();
            std::fs::write(dir.join(WORKSPACE_MANIFEST), "version: 1\n").unwrap();
            std::fs::write(dir.join("notes/a.md"), name).unwrap();
        }

        fn config(&self) -> Config {
            config::load(self.ktrlr.path(), &Config::default())
        }

        fn daemon_json(&self) -> String {
            std::fs::read_to_string(self.ktrlr.path().join("daemon.json")).unwrap_or_default()
        }

        fn import(&self, groups: &[&str], dry_run: bool) -> Result<HiveImportOut, RpcError> {
            let groups: Vec<String> = groups.iter().map(|g| (*g).to_owned()).collect();
            import(&self.hive.path().join("config.yaml"), &groups, dry_run, &self.config(), self.ktrlr.path(), |_| {})
        }
    }

    const ALL: [&str; 5] = ["repo_folders", "agents", "rules", "drive_root", "agent_workspaces"];

    fn result<'a>(out: &'a HiveImportOut, key: &str) -> &'a HiveImportResult {
        out.results.iter().find(|r| r.key == key).unwrap()
    }

    #[test]
    fn a_first_import_adds_and_a_second_adds_nothing() {
        let f = Fixture::new();
        f.add_hive_workspace("homelab");
        let first = f.import(&ALL, false).unwrap();
        assert_eq!(result(&first, "repo_folders").added, ["/srv/code", "/srv/work/"]);
        assert_eq!(result(&first, "agents").added, ["claude", "pi", "default claude"]);
        assert_eq!(result(&first, "rules").added, ["acme/web"]);
        assert_eq!(result(&first, "drive_root").added, ["/srv/context"]);
        assert_eq!(result(&first, "agent_workspaces").added, ["homelab"]);
        let config = f.config();
        assert_eq!((config.workspaces.len(), config.agents.default.as_deref(), config.drive.root.as_deref()), (2, Some("claude"), Some("/srv/context")));
        assert_eq!(std::fs::read_to_string(f.ktrlr.path().join("workspaces/homelab/notes/a.md")).unwrap(), "homelab");

        let written = f.daemon_json();
        let second = f.import(&ALL, false).unwrap();
        assert!(second.results.iter().all(|r| r.added.is_empty()), "{second:?}");
        assert_eq!(second.backup, None);
        assert_eq!(f.daemon_json(), written);
    }

    #[test]
    fn what_the_machine_has_is_kept_or_skipped() {
        let f = Fixture::new();
        f.add_hive_workspace("homelab");
        std::fs::create_dir(f.ktrlr.path().join("workspaces/homelab")).unwrap();
        std::fs::write(
            f.ktrlr.path().join("daemon.json"),
            r#"{"workspaces": ["/srv/code/"], "agents": {"default": "pi", "profiles": {"claude": {"command": "claude-mine"}}}, "rules": [{"pattern": "acme/web"}], "drive": {"root": "/mine"}}"#,
        )
        .unwrap();
        let out = f.import(&ALL, false).unwrap();
        assert_eq!(result(&out, "repo_folders").added, ["/srv/work/"]);
        assert_eq!(result(&out, "repo_folders").kept, ["/srv/code"]);
        let agents = result(&out, "agents");
        assert_eq!((agents.added.as_slice(), agents.kept.as_slice()), (["pi".to_owned()].as_slice(), ["claude (kept yours)".to_owned()].as_slice()));
        assert_eq!(result(&out, "rules").skipped, [HiveSkipped { item: "acme/web".into(), why: "a rule with this pattern exists".into() }]);
        assert_eq!(result(&out, "drive_root").skipped[0].item, "/srv/context");
        assert_eq!(result(&out, "agent_workspaces").kept, ["homelab"]);
        let config = f.config();
        assert_eq!((config.agents.profiles["claude"].command.as_str(), config.agents.default.as_deref(), config.drive.root.as_deref()), ("claude-mine", Some("pi"), Some("/mine")));
        assert!(std::fs::read_dir(f.ktrlr.path().join("workspaces/homelab")).unwrap().next().is_none(), "an existing workspace is not touched");
    }

    #[test]
    fn a_drive_root_keeps_the_other_drive_keys() {
        let f = Fixture::new();
        std::fs::write(f.ktrlr.path().join("daemon.json"), r#"{"drive": {}}"#).unwrap();
        f.import(&["drive_root"], false).unwrap();
        assert_eq!(f.config().drive.root.as_deref(), Some("/srv/context"));
    }

    #[test]
    fn a_dry_run_writes_nothing_and_a_real_run_backs_up() {
        let f = Fixture::new();
        f.add_hive_workspace("homelab");
        std::fs::write(f.ktrlr.path().join("daemon.json"), "{\"log\": \"info\"}\n").unwrap();
        let dry = f.import(&ALL, true).unwrap();
        assert!(dry.dry_run && dry.backup.is_none() && !result(&dry, "agents").added.is_empty());
        assert_eq!(f.daemon_json(), "{\"log\": \"info\"}\n");
        assert!(!f.ktrlr.path().join("workspaces/homelab").exists());
        assert_eq!(std::fs::read_dir(f.ktrlr.path()).unwrap().count(), 2);

        let real = f.import(&ALL, false).unwrap();
        let backup = PathBuf::from(real.backup.expect("a changed daemon.json is backed up"));
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with("daemon.json.bak-hive-"));
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "{\"log\": \"info\"}\n");
        assert!(f.ktrlr.path().join("workspaces/homelab").is_dir());
    }

    #[test]
    fn no_hive_config_is_an_error_that_names_the_file() {
        let f = Fixture::new();
        std::fs::remove_file(f.hive.path().join("config.yaml")).unwrap();
        let error = f.import(&["agents"], false).unwrap_err();
        assert!(error.message.contains("config.yaml"), "{error:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_workspace_copy_keeps_symlinks_as_links() {
        let f = Fixture::new();
        f.add_hive_workspace("homelab");
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), f.hive.path().join("workspaces/homelab/out")).unwrap();
        f.import(&["agent_workspaces"], false).unwrap();
        let copied = f.ktrlr.path().join("workspaces/homelab/out");
        assert!(copied.symlink_metadata().unwrap().file_type().is_symlink());
    }
}
