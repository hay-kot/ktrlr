//! The svgs that mods, frames and Rust views share live in `defaults/ui-icons/` and reach mods as
//! `svg("icons/ui/<name>.svg")`. Nothing outside the legacy mods `workspace-chrome`, `pane` and `tabs`
//! names an svg inside them, so they can be removed.

// This guard reads files only; `test_lines` serves the other guards.
#[allow(dead_code)]
mod source;

use std::path::{Path, PathBuf};

use source::files;

const ROOTS: &[&str] = &["src", "crates", "defaults", "scripts"];
/// The mods whose svgs moved to `defaults/ui-icons`. Other mods' svgs are still named across mods.
const LEGACY_MODS: &[&str] = &["workspace-chrome", "pane", "tabs"];
const EXTENSIONS: &[&str] = &["rs", "js", "ts", "md", "json"];

/// Every source file that can name an icon, as (path relative to the repo, text).
fn sources(root: &Path) -> Vec<(String, String)> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for folder in ROOTS {
        for ext in EXTENSIONS {
            files(&root.join(folder), ext, &mut paths);
        }
    }
    paths
        .iter()
        .filter_map(|path| {
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            Some((name, std::fs::read_to_string(path).ok()?))
        })
        .collect()
}

/// The text after each `needle` up to the next quote, backtick, whitespace or parenthesis.
fn tokens_after<'a>(text: &'a str, needle: &str) -> impl Iterator<Item = &'a str> {
    let needle = needle.to_owned();
    let mut rest = text;
    std::iter::from_fn(move || {
        let at = rest.find(&needle)? + needle.len();
        let tail = &rest[at..];
        let end = tail.find(|c: char| matches!(c, '"' | '\'' | '`' | ')' | ' ' | '\n' | '\\')).unwrap_or(tail.len());
        rest = &tail[end..];
        Some(&tail[..end])
    })
}

#[test]
fn no_file_takes_an_svg_from_another_mod() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(sources(root).len() > 50, "the scan found the sources");
    let mut found = Vec::new();
    for (file, text) in sources(root) {
        for m in LEGACY_MODS {
            if file.starts_with(&format!("defaults/mods/{m}/")) {
                continue;
            }
            for token in tokens_after(&text, &format!("mods/{m}/")) {
                if token.contains(".svg") {
                    found.push(format!("{file}: mods/{m}/{token}"));
                }
            }
        }
    }
    assert!(found.is_empty(), "move shared svgs to defaults/ui-icons and use icons/ui/<name>.svg:\n{}", found.join("\n"));
}

/// A template such as `icons/ui/${name}.svg` is skipped: its names are not known until it runs.
#[test]
fn every_named_ui_icon_ships() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let shipped = root.join("defaults/ui-icons");
    assert!(std::fs::read_dir(&shipped).unwrap().count() > 40, "defaults/ui-icons holds the shared svgs");
    let mut missing = Vec::new();
    for (file, text) in sources(root) {
        for token in tokens_after(&text, "icons/ui/") {
            if let Some(name) = token.strip_suffix(".svg").filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')) {
                if !shipped.join(format!("{name}.svg")).is_file() {
                    missing.push(format!("{file}: icons/ui/{name}.svg"));
                }
            }
        }
    }
    assert!(missing.is_empty(), "icons/ui names without a file in defaults/ui-icons:\n{}", missing.join("\n"));
}
