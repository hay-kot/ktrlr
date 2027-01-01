//! Compares `Store::open` output with goldens that Hive's own generator
//! produced (see `testdata/hive-golden/regen.sh`).

#[path = "support/tree.rs"]
mod tree;

use std::fs;
use std::path::{Path, PathBuf};

use tree::Tree;
use workspaces::store::{PluginFolder, Store, plugin_key};

const WORKSPACE_DIR: &str = "ws";
const STEP2_DIR: &str = "step2";

fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

fn read_tree(path: &Path) -> Tree {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    tree::decode(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

const PLUGIN: &str = "p";

/// A Hive fixture is a workspace root; the store reads plugin folders. This lays the fixture out as plugin `p`:
/// `ws/` becomes `workspaces/ws/`, `.shared/skills/` becomes `skills/`, `skills.yml` stays, and the `servers:` of
/// `mcps.yaml` become the plugin's `mcps` value.
struct Plugin {
    folder: tempfile::TempDir,
    mcps: Option<serde_json::Value>,
}

impl Plugin {
    fn new() -> Plugin {
        Plugin { folder: tempfile::tempdir().unwrap(), mcps: None }
    }

    fn add(&mut self, fixture: &Tree) {
        let raw = tempfile::tempdir().unwrap();
        tree::unpack(fixture, raw.path());
        let at = self.folder.path();
        let workspace = raw.path().join(WORKSPACE_DIR);
        if workspace.exists() {
            merge(&workspace, &at.join("workspaces").join(WORKSPACE_DIR));
        }
        let skills = raw.path().join(".shared/skills");
        if skills.exists() {
            merge(&skills, &at.join("skills"));
        }
        let library = raw.path().join("skills.yml");
        if library.exists() {
            merge(&library, &at.join("skills.yml"));
        }
        let servers = raw.path().join("mcps.yaml");
        if servers.exists() {
            let text = fs::read_to_string(&servers).unwrap();
            let library: serde_json::Value = serde_yaml::from_str(&text).unwrap();
            self.mcps = library.get("servers").cloned();
        }
    }

    fn open(&self) {
        let folder = PluginFolder { plugin: PLUGIN.into(), folder: self.folder.path().to_owned(), mcps: self.mcps.clone(), ..PluginFolder::default() };
        let store = Store::new().with_plugins(&[folder]);
        store.open(&plugin_key(PLUGIN, WORKSPACE_DIR), &[]).unwrap();
    }

    fn generated(&self) -> Tree {
        tree::pack(&self.folder.path().join("workspaces").join(WORKSPACE_DIR))
    }
}

/// Moves `from` onto `to`, a file replacing a file and a folder merging into one, so a step's files keep their modes.
fn merge(from: &Path, to: &Path) {
    if from.is_dir() && to.is_dir() {
        for entry in fs::read_dir(from).unwrap().flatten() {
            merge(&entry.path(), &to.join(entry.file_name()));
        }
        return;
    }
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    if to.exists() && !to.is_dir() {
        fs::remove_file(to).unwrap();
    }
    fs::rename(from, to).unwrap();
}

fn run_case(case: &str) {
    let fixture = read_tree(&testdata().join("fixtures").join(format!("{case}.tree")));
    let (step2, base): (Tree, Tree) = fixture.into_iter().partition(|(path, _)| path == STEP2_DIR || path.starts_with("step2/"));

    let mut plugin = Plugin::new();
    plugin.add(&base);
    plugin.open();

    if !step2.is_empty() {
        let overlay: Tree = step2.into_iter().filter(|(path, _)| path != STEP2_DIR).map(|(path, entry)| (path[STEP2_DIR.len() + 1..].to_owned(), entry)).collect();
        plugin.add(&overlay);
        plugin.open();
    }

    let got: Tree = plugin.generated();
    let mut want = read_tree(&testdata().join("golden").join(format!("{case}.tree")));
    // Hive writes a remote server's headers under `headers`, a key codex ignores.
    if let Some(tree::Entry::File { data, .. }) = want.get_mut(".codex/config.toml") {
        *data = String::from_utf8(std::mem::take(data)).unwrap().replace("\nheaders = {", "\nhttp_headers = {").into_bytes();
    }
    let report = tree::diff(&want, &got);
    assert!(report.is_empty(), "{case}: the port's output differs from Hive's\n{report}");
    // The encoding holds modes, which only Unix has; off Unix the diff above checked the rest.
    if cfg!(unix) {
        assert_eq!(tree::encode(&want), tree::encode(&got), "{case}");
    }
}

macro_rules! cases {
    ($($name:ident => $case:literal),* $(,)?) => {
        $(#[test] fn $name() { run_case($case); })*
    };
}

cases! {
    example => "example",
    agents_md => "agents-md",
    no_agents_md => "no-agents-md",
    skill_removal => "skill-removal",
    codex_stale => "codex-stale",
    no_servers => "no-servers",
}
