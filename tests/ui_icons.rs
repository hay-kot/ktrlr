//! The svgs that mods, frames and Rust views share live in `defaults/ui-icons/` and reach mods as
//! `svg("icons/ui/<name>.svg")`. A mod's own svgs stay in its folder, and no file names an svg inside
//! a mod that does not ship.

// This guard reads files only; `test_lines` serves the other guards.
#[allow(dead_code)]
mod source;

use std::path::{Path, PathBuf};

use source::files;

const ROOTS: &[&str] = &["src", "crates", "defaults", "scripts"];
/// Mods that tests make in a scratch home (`probe`, `original`, `copy`) and the example mod in the API docs (`me`).
const EXAMPLE_MODS: &[&str] = &["probe", "original", "copy", "me"];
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
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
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
        let end = tail
            .find(|c: char| matches!(c, '"' | '\'' | '`' | ')' | ' ' | '\n' | '\\'))
            .unwrap_or(tail.len());
        rest = &tail[end..];
        Some(&tail[..end])
    })
}

/// The names under `defaults/mods/`, which are the mods that ship.
fn shipped_mods(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root.join("defaults/mods"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn no_file_names_an_svg_of_a_mod_that_does_not_ship() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let shipped = shipped_mods(root);
    assert!(shipped.len() > 10, "the scan found the shipped mods");
    assert!(sources(root).len() > 50, "the scan found the sources");
    let mut found = Vec::new();
    for (file, text) in sources(root) {
        for token in tokens_after(&text, "mods/") {
            let Some((name, rest)) = token.split_once('/') else {
                continue;
            };
            let is_mod_name = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if is_mod_name
                && rest.contains(".svg")
                && !EXAMPLE_MODS.contains(&name)
                && !shipped.iter().any(|m| m == name)
            {
                found.push(format!("{file}: mods/{token}"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "these svgs belong to no shipped mod; share one through defaults/ui-icons (icons/ui/<name>.svg):\n{}",
        found.join("\n")
    );
}

/// A template such as `icons/ui/${name}.svg` is skipped: its names are not known until it runs.
#[test]
fn every_named_ui_icon_ships() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let shipped = root.join("defaults/ui-icons");
    assert!(
        std::fs::read_dir(&shipped).unwrap().count() > 40,
        "defaults/ui-icons holds the shared svgs"
    );
    let mut missing = Vec::new();
    for (file, text) in sources(root) {
        for token in tokens_after(&text, "icons/ui/") {
            if let Some(name) = token.strip_suffix(".svg").filter(|n| {
                !n.is_empty()
                    && n.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            }) {
                if !shipped.join(format!("{name}.svg")).is_file() {
                    missing.push(format!("{file}: icons/ui/{name}.svg"));
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "icons/ui names without a file in defaults/ui-icons:\n{}",
        missing.join("\n")
    );
}
