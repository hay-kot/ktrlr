//! Markdown renders one way everywhere (Hayden, t-b90rbfo3): a view builds its Markdown through
//! `src/markdown/` (`markdown::Body`, the reader), never with a bare `TextView::markdown` or
//! `TextViewState::markdown`, which would miss the fences, diagrams, highlighted code and copy
//! buttons the rest of the app shows. Tests may build bare views.

mod source;

use std::path::Path;

use source::{files, test_lines};

const BARE: &[&str] = &["TextView::markdown(", "TextViewState::markdown("];

/// The lines of `source` outside test code that build a bare Markdown view.
fn bare_markdown(file: &str, source: &str) -> Vec<String> {
    if file.starts_with("src/markdown/") || file.ends_with("_tests.rs") {
        return Vec::new();
    }
    let tests = test_lines(source);
    source
        .lines()
        .enumerate()
        .filter(|(n, _)| !tests.get(*n).copied().unwrap_or(false))
        .filter(|(_, line)| BARE.iter().any(|bare| line.contains(bare)))
        .map(|(n, line)| format!("{file}:{}: {}", n + 1, line.trim()))
        .collect()
}

#[test]
fn markdown_views_are_built_in_the_markdown_module() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(&root.join("src"), "rs", &mut paths);
    assert!(paths.len() > 50, "the scan found the sources");
    let found: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            let file = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            bare_markdown(&file, &std::fs::read_to_string(path).unwrap())
        })
        .collect();
    assert!(
        found.is_empty(),
        "build Markdown through src/markdown (markdown::Body or the reader):\n{}",
        found.join("\n")
    );
}

#[test]
fn a_planted_bare_markdown_view_fails_the_guard() {
    let planted = "fn view() -> TextView {\n    TextView::markdown(\"id\", \"# Hi\")\n}\n";
    assert_eq!(bare_markdown("src/inbox_view/mod.rs", planted).len(), 1);
    assert!(
        bare_markdown("src/markdown/body.rs", planted).is_empty(),
        "the module itself may"
    );
    let in_tests = "#[cfg(test)]\nmod tests {\n    fn view() {\n        TextViewState::markdown(\"x\", cx);\n    }\n}\n";
    assert!(
        bare_markdown("src/terminal.rs", in_tests).is_empty(),
        "tests may"
    );
    assert!(
        bare_markdown("src/mods/render_tests.rs", planted).is_empty(),
        "test files may"
    );
}
