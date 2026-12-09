//! The built-in `ktrlr` plugin: the Ktrlr workspace and the `ktrlr` skill packages, written from this binary into
//! `<data home>/built-in/ktrlr` and loaded like a plugin of a collection, with keys `ktrlr:<name>`.
//!
//! The folder's files belong to the binary: the first read after a start puts back whatever differs, so a new version brings its own
//! workspace and packages, and an edit there does not last. A person who removes a built-in piece has it listed in this machine's
//! `plugins.json` (`built_in.removed`): the folder keeps it, the loader skips it, and taking the entry out brings it back.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::workspaces::manifest::WORKSPACE_VERSION;
use ::workspaces::store::{BUILT_IN_PLUGIN, MANIFEST_FILE, PLUGIN_WORKSPACES, PluginFolder};
use ::workspaces::template;

use crate::{Inner, lock};

/// The folder of the data home that holds the built-in plugin.
const FOLDER: &str = "built-in";
/// The Ktrlr workspace's name in the plugin: its key is `ktrlr:ktrlr`.
pub(crate) const WORKSPACE: &str = "ktrlr";
/// The packages of its `skills.yml`.
pub(crate) const PACKAGES: [&str; 2] = ["ktrlr", "ktrlr-mcp-only"];
const AGENTS_MD: &str = include_str!("ktrlr_workspace.md");
/// The JSON Schemas of the files a plugin author writes, copied from `api/schemas` so an editor can find them beside the plugin.
const SCHEMAS: [(&str, &str); 8] = [
    ("actions.schema.json", include_str!("../../../api/schemas/actions.schema.json")),
    ("agent-workspace.schema.json", include_str!("../../../api/schemas/agent-workspace.schema.json")),
    ("ktrlr-plugins.schema.json", include_str!("../../../api/schemas/ktrlr-plugins.schema.json")),
    ("mod.schema.json", include_str!("../../../api/schemas/mod.schema.json")),
    ("plugin.schema.json", include_str!("../../../api/schemas/plugin.schema.json")),
    ("skills.schema.json", include_str!("../../../api/schemas/skills.schema.json")),
    ("template-context.schema.json", include_str!("../../../api/schemas/template-context.schema.json")),
    ("workflow.schema.json", include_str!("../../../api/schemas/workflow.schema.json")),
];
const SKILLS_YML: &str = r#"version: 1

# The built-in plugin's skill packages. ktrlr writes this file at each start: copy a package into a plugin of yours to change it.
packages:
  ktrlr:
    title: Ktrlr
    description: "Set up and configure ktrlr itself: /setup for a guided first run, then settings, layouts, keys, themes, mods, plugins, machines, the daemon and its MCP server."
    include: ["ktrlr-*", "setup"]
  ktrlr-mcp-only:
    title: Ktrlr MCP
    description: Drive ktrlr through its ktrl MCP server, without the config skills.
    include: ["ktrlr-mcp"]
"#;

/// The marker that daemons before the built-in plugin wrote into the workspace root, one `<kind> <name>` per line for each piece they
/// seeded there. Read once per machine, never written.
const SEED_MARKER: &str = ".ktrlr-seeded";

/// A removed piece as `built_in.removed` lists it.
pub(crate) fn workspace_piece(name: &str) -> String {
    format!("workspace:{name}")
}

fn manifest() -> String {
    let ask = template::presets().iter().find(|preset| preset.id == "claude-ask").expect("the claude-ask preset ships");
    let command = serde_json::to_string(ask.command).expect("a string is JSON");
    format!("version: {WORKSPACE_VERSION}\nname: Ktrlr\ncommand: {command}\nmcps: [ktrl]\nskills: [ktrlr]\n")
}

/// Each file of the plugin, by its path in the plugin's folder.
fn files() -> Vec<(PathBuf, String)> {
    let workspace = Path::new(PLUGIN_WORKSPACES).join(WORKSPACE);
    let mut files = vec![(PathBuf::from("skills.yml"), SKILLS_YML.to_owned()), (workspace.join(MANIFEST_FILE), manifest()), (workspace.join("AGENTS.md"), AGENTS_MD.to_owned())];
    files.extend(SCHEMAS.iter().map(|(name, text)| (Path::new("schemas").join(name), (*text).to_owned())));
    files
}

/// Where the plugin's folder is under `data_home`.
pub(crate) fn folder_in(data_home: &Path) -> PathBuf {
    data_home.join(FOLDER).join(BUILT_IN_PLUGIN)
}

/// Writes the plugin's files under `data_home` where they differ from this binary's, and answers its folder. Files ktrlr generates
/// when a workspace opens (`CLAUDE.md`, `.mcp.json` and the like) are not the plugin's, and stay.
pub(crate) fn write(data_home: &Path) -> io::Result<PathBuf> {
    let folder = folder_in(data_home);
    for (path, text) in files() {
        let path = folder.join(path);
        if std::fs::read(&path).is_ok_and(|on_disk| on_disk == text.as_bytes()) {
            continue;
        }
        std::fs::create_dir_all(path.parent().expect("a file of the folder has a parent"))?;
        let staged = path.with_extension("tmp");
        std::fs::write(&staged, text).and_then(|()| std::fs::rename(&staged, &path))?;
    }
    Ok(folder)
}

/// The built-in plugin as the workspace loader reads it, less the pieces this machine removed. None when its folder cannot be
/// written; the next reload tries again.
pub(crate) fn folder(inner: &Arc<Inner>) -> Option<PluginFolder> {
    let folder = {
        let mut written = lock(&inner.workspaces.built_in);
        if written.is_none() {
            match write(&inner.options.paths.data_home) {
                Ok(folder) => *written = Some(folder),
                Err(e) => tracing::warn!(error = %e, "cannot write the built-in plugin's folder"),
            }
        }
        written.clone()?
    };
    let removed = crate::plugins::built_in_removed(inner).unwrap_or_else(|| adopt_seed_marker(inner, &crate::default_migrate::legacy_root(inner)));
    let removed = removed.iter().filter_map(|piece| piece.strip_prefix("workspace:")).map(str::to_owned).collect();
    Some(PluginFolder { plugin: BUILT_IN_PLUGIN.to_owned(), folder, outside: false, mcps: None, removed, run_root: None })
}

/// The pieces an old root's seed marker says this machine has had. A root that lists the Ktrlr workspace has its own copy of it, or
/// had one the person deleted: either way the built-in one would be a second Ktrlr workspace, so it starts removed here. The copy
/// keeps its bare key and its chats.
fn adopt_seed_marker(inner: &Arc<Inner>, root: &Path) -> BTreeSet<String> {
    let Ok(marks) = std::fs::read_to_string(root.join(SEED_MARKER)) else { return BTreeSet::new() };
    if !marks.lines().any(|line| line.trim() == format!("workspace {WORKSPACE}")) {
        return BTreeSet::new();
    }
    let removed = BTreeSet::from([workspace_piece(WORKSPACE)]);
    if let Err(e) = crate::plugins::adopt_built_in_removed(inner, &removed) {
        tracing::warn!(error = %e.message, "cannot note the seeded Ktrlr workspace in plugins.json");
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_written_once_and_an_edit_goes_back_while_generated_files_stay() {
        let home = tempfile::tempdir().unwrap();
        let folder = write(home.path()).unwrap();
        let manifest_path = folder.join("workspaces/ktrlr").join(MANIFEST_FILE);
        let loaded = ::workspaces::manifest::load_workspace(&manifest_path).unwrap();
        assert_eq!((loaded.name.as_str(), loaded.mcps.as_slice(), loaded.skills.as_slice()), ("Ktrlr", &["ktrl".to_owned()][..], &["ktrlr".to_owned()][..]));
        let library = ::workspaces::skills::load_skill_library(&folder.join("skills.yml")).unwrap();
        assert_eq!(library.packages.keys().map(String::as_str).collect::<Vec<_>>(), PACKAGES);

        std::fs::write(&manifest_path, "version: 6\nname: Mine\ncommand: x\n").unwrap();
        std::fs::write(folder.join("workspaces/ktrlr/CLAUDE.md"), "generated").unwrap();
        write(home.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), manifest());
        assert_eq!(std::fs::read_to_string(folder.join("workspaces/ktrlr/CLAUDE.md")).unwrap(), "generated");
    }

    #[test]
    fn the_schemas_are_written_into_the_plugin_folder() {
        let home = tempfile::tempdir().unwrap();
        let folder = write(home.path()).unwrap();
        for (name, text) in SCHEMAS {
            assert_eq!(std::fs::read_to_string(folder.join("schemas").join(name)).unwrap(), text);
        }
    }
}
