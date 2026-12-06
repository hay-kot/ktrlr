//! `hive.inventory`: what this machine's Hive setup could bring into ktrlr. Reads only.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ktrlr_ops::agent::hive::{HiveGroup, HiveImport, HiveInventory, HiveInventoryIn, HiveInventoryOut, HiveLook};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_yaml::Value;

use crate::agent_workspaces::expand_home;
use crate::hive_import::translate;
use crate::{Inner, Router, lock};

pub(crate) const DEFAULT_FILE: &str = "~/.config/hive/config.yaml";
/// Hive's own name for the file that holds an agent workspace's manifest, the same one ktrlr reads.
pub(crate) const WORKSPACE_MANIFEST: &str = "agent-workspace.yaml";
/// Hive keys no import brings, whatever the file holds.
const NEVER_IMPORTED: [&str; 6] = ["usercommands", "todos", "views", "plugins", "tmux", "tui"];
/// Keys of Hive's `settings.yaml` that never import either; listed only when the person has them.
const NEVER_IMPORTED_SETTINGS: [&str; 3] = ["menu_bar", "profiles", "applets"];
const PREVIEW_ITEMS: usize = 4;
/// Every group, in the order an inventory lists them. Without a Hive config the inventory
/// still lists each one, unavailable, so a view keeps the same rows either way.
const GROUPS: [(&str, &str); 6] = [
    ("repo_folders", "Repo folders"),
    ("agents", "Agents"),
    ("rules", "Rules"),
    ("drive_root", "Drive root"),
    ("agent_workspaces", "Agent workspaces"),
    ("look", "Look"),
];

fn run(inner: &Arc<Inner>, input: HiveInventoryIn) -> Result<HiveInventoryOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a hive.inventory to its machine"));
    }
    let configured = lock(&inner.config).workspaces.clone();
    let file = expand_home(input.file.as_deref().unwrap_or(DEFAULT_FILE));
    inventory(&file, &configured).map_err(|e| RpcError::new(ErrorKind::Invalid, e))
}

pub(crate) fn inventory(file: &Path, configured_folders: &[String]) -> Result<HiveInventoryOut, String> {
    let shown = file.display().to_string();
    let yaml = match std::fs::read_to_string(file) {
        Ok(yaml) => yaml,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let groups = GROUPS.iter().map(|(key, title)| nothing(key, title, "no Hive config on this machine")).collect();
            return Ok(HiveInventoryOut { machine: LOCAL.to_owned(), found: false, file: shown, groups, not_imported: Vec::new(), dropped: Vec::new(), look: HiveLook::default() });
        }
        Err(e) => return Err(format!("cannot read {shown}: {e}")),
    };
    let root: Value = serde_yaml::from_str(&yaml).map_err(|e| format!("{shown} is not YAML: {e}"))?;
    let translation = translate(&yaml).map_err(|e| format!("{shown}: {e}"))?;
    // The unresolved parent: the real file is often a symlink into a dotfiles repo, but Hive's own folder is where the link sits.
    let hive_home = file.parent().unwrap_or(Path::new("."));
    let settings = settings_dir(hive_home).and_then(|dir| read_yaml(&dir.join("settings.yaml")));

    let mut not_imported: Vec<String> = NEVER_IMPORTED.iter().map(|k| (*k).to_owned()).collect();
    not_imported.extend(NEVER_IMPORTED_SETTINGS.iter().filter(|k| settings.as_ref().is_some_and(|s| s.get(**k).is_some())).map(|k| (*k).to_owned()));

    let (look_group, look) = look(settings.as_ref());
    let groups = vec![
        repo_folders(&root, configured_folders),
        agents(&translation),
        rules(&translation),
        drive_root(&root),
        agent_workspaces(hive_home),
        look_group,
    ];
    Ok(HiveInventoryOut { machine: LOCAL.to_owned(), found: true, file: shown, groups, not_imported, dropped: translation.dropped, look })
}

fn group(key: &str, title: &str, count: usize, preview: String, available: bool) -> HiveGroup {
    HiveGroup { key: key.into(), title: title.into(), count, preview, available }
}

fn nothing(key: &str, title: &str, why: &str) -> HiveGroup {
    group(key, title, 0, why.into(), false)
}

/// The first few items, then how many more there are.
fn listed(items: &[String]) -> String {
    let mut shown = items.iter().take(PREVIEW_ITEMS).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > PREVIEW_ITEMS {
        shown.push_str(&format!(" and {} more", items.len() - PREVIEW_ITEMS));
    }
    shown
}

pub(crate) fn same_path(a: &str, b: &str) -> bool {
    let trimmed = |p: &str| expand_home(p).to_string_lossy().trim_end_matches('/').to_owned();
    trimmed(a) == trimmed(b)
}

fn repo_folders(root: &Value, configured: &[String]) -> HiveGroup {
    let paths: Vec<String> = root.get("workspaces").and_then(Value::as_sequence).into_iter().flatten().filter_map(|p| p.as_str().map(str::to_owned)).collect();
    if paths.is_empty() {
        return nothing("repo_folders", "Repo folders", "Hive lists no workspaces");
    }
    let new = paths.iter().filter(|p| !configured.iter().any(|c| same_path(c, p))).count();
    let news = match new {
        0 => "none are new".to_owned(),
        n if n == paths.len() => "all are new".to_owned(),
        n => format!("{n} new"),
    };
    group("repo_folders", "Repo folders", paths.len(), format!("{} ({news})", paths.join(", ")), true)
}

fn agents(translation: &crate::hive_import::Translation) -> HiveGroup {
    let profiles = &translation.agents.profiles;
    if profiles.is_empty() {
        return nothing("agents", "Agents", "Hive defines no agent profiles");
    }
    let items: Vec<String> = profiles.iter().map(|(name, p)| if p.flags.is_empty() { name.clone() } else { format!("{name} ({})", p.flags.join(" ")) }).collect();
    group("agents", "Agents", profiles.len(), listed(&items), true)
}

fn rules(translation: &crate::hive_import::Translation) -> HiveGroup {
    if translation.rules.is_empty() {
        return nothing("rules", "Rules", "Hive has no setup rules");
    }
    let patterns: Vec<String> = translation.rules.iter().map(|r| if r.pattern.is_empty() { "everything".to_owned() } else { r.pattern.clone() }).collect();
    let count = translation.rules.len();
    let noun = if count == 1 { "rule" } else { "rules" };
    group("rules", "Rules", count, format!("{count} {noun}: {}", listed(&patterns)), true)
}

fn drive_root(root: &Value) -> HiveGroup {
    match root.get("context").and_then(|c| c.get("base_dir")).and_then(Value::as_str).filter(|p| !p.is_empty()) {
        Some(path) => group("drive_root", "Drive root", 1, path.to_owned(), true),
        None => nothing("drive_root", "Drive root", "Hive sets no context.base_dir"),
    }
}

pub(crate) fn read_yaml(path: &Path) -> Option<Value> {
    serde_yaml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Hive's settings and agent workspaces live in the folder `desktop/bootstrap.yaml` names as `config_dir`
/// (an iCloud folder for some people); without a bootstrap they sit beside `config.yaml`.
pub(crate) fn settings_dir(hive_home: &Path) -> Option<PathBuf> {
    let configured = read_yaml(&hive_home.join("desktop/bootstrap.yaml")).and_then(|b| b.get("config_dir")?.as_str().map(expand_home));
    let dir = configured.unwrap_or_else(|| hive_home.to_path_buf());
    dir.is_dir().then_some(dir)
}

fn agent_workspaces(hive_home: &Path) -> HiveGroup {
    let title = "Agent workspaces";
    let Some(dir) = settings_dir(hive_home).map(|d| d.join("workspaces")) else {
        return nothing("agent_workspaces", title, "Hive's config folder is not on this machine");
    };
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(WORKSPACE_MANIFEST).is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    if names.is_empty() {
        return nothing("agent_workspaces", title, &format!("no workspaces in {}", dir.display()));
    }
    group("agent_workspaces", title, names.len(), listed(&names), true)
}

fn look(settings: Option<&Value>) -> (HiveGroup, HiveLook) {
    let title = "Look";
    let Some(appearance) = settings.and_then(|s| s.get("appearance")) else {
        return (nothing("look", title, "Hive's settings.yaml has no appearance section"), HiveLook::default());
    };
    let text = |key: &str| appearance.get(key).and_then(Value::as_str).map(str::to_owned);
    let number = |key: &str| appearance.get(key).and_then(Value::as_f64);
    let mut parts = Vec::new();
    parts.extend(text("theme").map(|t| format!("{t} theme")));
    parts.extend(text("terminal_font_family"));
    parts.extend(number("terminal_line_height").map(|h| format!("line height {h}")));
    if parts.is_empty() {
        return (nothing("look", title, "Hive's appearance section sets no theme, font or line height"), HiveLook::default());
    }
    let look = HiveLook {
        appearance: text("theme").filter(|t| t == "light" || t == "dark"),
        font: text("terminal_font_family"),
        terminal_line_height: number("terminal_line_height"),
    };
    (group("look", title, parts.len(), parts.join(", "), true), look)
}

pub fn hive_handlers(router: &mut Router) {
    router.bind_free::<HiveInventory>(|inner, _, input| run(inner, input));
    router.bind_free::<HiveImport>(|inner, _, input| crate::hive_merge::run(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
workspaces:
  - /srv/code
  - /srv/work/
context:
  base_dir: /srv/context
tmux:
  poll_interval: 1s
agents:
  default: claude
  claude:
    command: claude
    flags: ["--dangerously-skip-permissions"]
  pi:
    command: pi
rules:
  - pattern: ""
    commands: [setup all]
  - pattern: ".*[:/]acme/web"
    max_recycled: 2
usercommands: {}
"#;

    const SETTINGS: &str = "appearance:\n  theme: dark\n  terminal_font_family: Example Mono\n  terminal_line_height: 1.4\nmenu_bar:\n  feeds: []\n";

    fn hive_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.yaml"), CONFIG).unwrap();
        home
    }

    fn by_key<'a>(out: &'a HiveInventoryOut, key: &str) -> &'a HiveGroup {
        out.groups.iter().find(|g| g.key == key).unwrap_or_else(|| panic!("no {key} group in {out:?}"))
    }

    #[test]
    fn no_file_is_not_found_and_not_an_error() {
        let home = tempfile::tempdir().unwrap();
        let out = inventory(&home.path().join("config.yaml"), &[]).unwrap();
        assert!(!out.found && out.dropped.is_empty());
        assert!(out.groups.iter().all(|g| !g.available && g.count == 0), "{:?}", out.groups);
        assert!(out.file.ends_with("config.yaml"));
        let found = inventory(&hive_home().path().join("config.yaml"), &[]).unwrap();
        let rows = |o: &HiveInventoryOut| o.groups.iter().map(|g| (g.key.clone(), g.title.clone())).collect::<Vec<_>>();
        assert_eq!(rows(&out), rows(&found), "the same rows with or without a config");
    }

    #[test]
    fn a_broken_file_is_an_error_that_names_the_path() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("config.yaml");
        std::fs::write(&file, "rules: 3\n").unwrap();
        let error = inventory(&file, &[]).unwrap_err();
        assert!(error.contains(&file.display().to_string()), "{error}");
        std::fs::write(&file, "agents: [unclosed\n").unwrap();
        let error = inventory(&file, &[]).unwrap_err();
        assert!(error.contains(&file.display().to_string()), "{error}");
    }

    #[test]
    fn a_hive_config_becomes_the_groups_in_order() {
        let home = hive_home();
        let out = inventory(&home.path().join("config.yaml"), &["/srv/code/".into()]).unwrap();
        let keys: Vec<&str> = out.groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["repo_folders", "agents", "rules", "drive_root", "agent_workspaces", "look"]);
        assert_eq!(out.machine, "local");

        let folders = by_key(&out, "repo_folders");
        assert_eq!((folders.count, folders.available), (2, true));
        assert!(folders.preview.contains("/srv/code") && folders.preview.contains("1 new"), "{}", folders.preview);
        let agents = by_key(&out, "agents");
        assert_eq!(agents.count, 2);
        assert_eq!(agents.preview, "claude (--dangerously-skip-permissions), pi");
        let rules = by_key(&out, "rules");
        assert_eq!(rules.count, 2);
        assert!(rules.preview.starts_with("2 rules: everything, acme/web"), "{}", rules.preview);
        assert_eq!(by_key(&out, "drive_root").preview, "/srv/context");

        assert!(!by_key(&out, "agent_workspaces").available);
        assert!(!by_key(&out, "look").available);
        assert_eq!(out.not_imported, ["usercommands", "todos", "views", "plugins", "tmux", "tui"]);
        assert!(out.dropped.iter().any(|d| d.contains("max_recycled")), "{:?}", out.dropped);
    }

    #[test]
    fn every_folder_already_set_is_none_new() {
        let home = hive_home();
        let out = inventory(&home.path().join("config.yaml"), &["/srv/code".into(), "/srv/work".into()]).unwrap();
        assert!(by_key(&out, "repo_folders").preview.contains("none are new"));
    }

    #[test]
    fn workspaces_and_look_come_from_the_folder_the_bootstrap_names() {
        let home = hive_home();
        let config_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("desktop")).unwrap();
        std::fs::write(home.path().join("desktop/bootstrap.yaml"), format!("config_dir: {:?}\n", config_dir.path().display().to_string())).unwrap();
        std::fs::write(config_dir.path().join("settings.yaml"), SETTINGS).unwrap();
        for name in ["homelab", "notes"] {
            std::fs::create_dir_all(config_dir.path().join("workspaces").join(name)).unwrap();
            std::fs::write(config_dir.path().join("workspaces").join(name).join(WORKSPACE_MANIFEST), "version: 1\n").unwrap();
        }
        std::fs::create_dir_all(config_dir.path().join("workspaces/.shared")).unwrap();

        let out = inventory(&home.path().join("config.yaml"), &[]).unwrap();
        let workspaces = by_key(&out, "agent_workspaces");
        assert_eq!((workspaces.count, workspaces.available, workspaces.preview.as_str()), (2, true, "homelab, notes"));
        let look = by_key(&out, "look");
        assert!(look.available);
        assert_eq!(look.preview, "dark theme, Example Mono, line height 1.4");
        assert_eq!(out.look, HiveLook { appearance: Some("dark".into()), font: Some("Example Mono".into()), terminal_line_height: Some(1.4) });
        assert!(out.not_imported.contains(&"menu_bar".to_owned()), "{:?}", out.not_imported);
    }

    #[test]
    fn a_system_or_unknown_hive_theme_leaves_the_appearance_to_the_system() {
        for theme in ["system", "solarized"] {
            let settings: Value = serde_yaml::from_str(&format!("appearance:\n  theme: {theme}\n")).unwrap();
            let (group, look) = look(Some(&settings));
            assert!(group.available, "{theme}: the preview still names it");
            assert_eq!(look, HiveLook::default(), "{theme}");
        }
    }
}
