//! Compares `Store::open` output with goldens that Hive's own generator
//! produced (see `testdata/hive-golden/regen.sh`).

#[path = "support/tree.rs"]
mod tree;

use std::fs;
use std::path::{Path, PathBuf};

use tree::Tree;
use workspaces::store::Store;

const WORKSPACE_DIR: &str = "ws";
const STEP2_DIR: &str = "step2";

fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

fn read_tree(path: &Path) -> Tree {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    tree::decode(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn open(root: &Path) {
    let store = Store::load(root, &Default::default());
    store.open(WORKSPACE_DIR, &[]).unwrap();
}

fn run_case(case: &str) {
    let fixture = read_tree(&testdata().join("fixtures").join(format!("{case}.tree")));
    let (step2, base): (Tree, Tree) = fixture
        .into_iter()
        .partition(|(path, _)| path == STEP2_DIR || path.starts_with("step2/"));

    let root = tempfile::tempdir().unwrap();
    tree::unpack(&base, root.path());
    open(root.path());

    if !step2.is_empty() {
        let overlay: Tree = step2
            .into_iter()
            .filter(|(path, _)| path != STEP2_DIR)
            .map(|(path, entry)| (path[STEP2_DIR.len() + 1..].to_owned(), entry))
            .collect();
        tree::unpack(&overlay, root.path());
        open(root.path());
    }

    let got: Tree = tree::pack(&root.path().join(WORKSPACE_DIR));
    let want = read_tree(&testdata().join("golden").join(format!("{case}.tree")));
    let report = tree::diff(&want, &got);
    assert!(
        report.is_empty(),
        "{case}: the port's output differs from Hive's\n{report}"
    );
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
