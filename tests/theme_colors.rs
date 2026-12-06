//! Every surface takes its colours from the theme (Hayden, t-tuo78rtl): UI code
//! and the bundled mods name theme tokens, never a literal colour. A literal is
//! allowed only in the theme definitions and in the few places below, each with
//! its reason. A new role belongs in the theme as a token (derived in
//! `add_component_tokens` when users should not have to set it), not here.

use std::path::{Path, PathBuf};

use regex::Regex;

/// Whole files whose colours are definitions or a deliberate fixed look.
const ALLOWED_FILES: &[(&str, &str)] = &[
    ("src/settings.rs", "the theme presets and the tokens derived from them"),
    ("defaults/mods/win98", "the Windows 98 look is its own palette on purpose"),
];

/// `(file, text on the line, why)`.
const ALLOWED_LINES: &[(&str, &str, &str)] = &[
    ("src/vt.rs", "unwrap_or(\"#ff00ff\")", "the loud sentinel for a missing palette key, so the gap shows"),
    ("src/programs.rs", "const PALETTE", "a program's identity colour stays the same in every theme"),
    ("src/programs.rs", "e.color = Some(\"#ffffff\"", "the glyph on a program's identity tile"),
    ("src/ui/icons.rs", "<svg", "SVG masks: black and white are shape, the theme colour is applied when drawn"),
    ("src/ui/icons.rs", "<mask", "SVG masks: black and white are shape, the theme colour is applied when drawn"),
    ("src/ui/icons.rs", "fill=\"#000\"", "SVG masks: black and white are shape, the theme colour is applied when drawn"),
    ("src/ui/button.rs", "let dark = hsla(", "ink_on: the one contrast rule, near-black or white on a fill"),
    ("src/ui/button.rs", "{ dark } else { hsla(", "ink_on: the one contrast rule, near-black or white on a fill"),
    ("src/window/titlebar.rs", "rgb(0xc42b1c)", "the Windows caption close button's red, an OS convention"),
];

fn literal_colour() -> Regex {
    Regex::new(concat!(
        r#"["'`]#[0-9a-fA-F]{3,8}["'`]"#,
        r"|\brgba?\(\s*0x",
        r"|\bhsla\(\s*[0-9]",
        r"|Hsla::(black|white)\(\)",
    ))
    .unwrap()
}

/// `"#00000000"` is no colour at all (a border kept for its width).
fn transparent(line: &str) -> String {
    line.replace("\"#00000000\"", "")
}

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

/// Which lines of a Rust file are test code: each item under a `#[cfg(test)]` (a `mod tests { }`,
/// a test-only fn or use), to its closing brace at the item's own indent. Production code after a
/// test module is still scanned. A raw string's lines (mod scripts in tests) never close the item,
/// even when one starts with `}`.
fn test_lines(source: &str) -> Vec<bool> {
    let mut marks = Vec::new();
    let (mut next_is_test, mut open_until, mut in_raw): (bool, Option<String>, bool) = (false, None, false);
    for line in source.lines() {
        let indent = &line[..line.len() - line.trim_start().len()];
        if let Some(close) = &open_until {
            marks.push(true);
            let opens = line.matches("r#\"").count();
            let closes = line.matches("\"#").count();
            if in_raw {
                in_raw = closes == 0;
            } else if opens > closes {
                in_raw = true;
            } else if line.starts_with(close.as_str()) {
                open_until = None;
            }
            continue;
        }
        if line.trim_start().starts_with("#[cfg(test)]") {
            marks.push(true);
            next_is_test = true;
            continue;
        }
        if next_is_test {
            marks.push(true);
            if line.trim_start().starts_with("#[") {
                continue;
            }
            next_is_test = false;
            if line.trim_end().ends_with('{') {
                open_until = Some(format!("{indent}}}"));
            }
            continue;
        }
        marks.push(false);
    }
    marks
}

/// The lines of `source` that hold a literal colour outside the allowlist.
/// Rust test code is skipped: items under `#[cfg(test)]`, and `*_tests.rs`.
fn literals(file: &str, source: &str) -> Vec<String> {
    if ALLOWED_FILES.iter().any(|(allowed, _)| file == *allowed || file.starts_with(&format!("{allowed}/"))) {
        return Vec::new();
    }
    let rust = file.ends_with(".rs");
    if rust && file.ends_with("_tests.rs") {
        return Vec::new();
    }
    let re = literal_colour();
    let tests = if rust { test_lines(source) } else { Vec::new() };
    source
        .lines()
        .enumerate()
        .filter(|(n, _)| !tests.get(*n).copied().unwrap_or(false))
        .filter(|(_, line)| re.is_match(&transparent(line)))
        .filter(|(_, line)| !ALLOWED_LINES.iter().any(|(f, text, _)| *f == file && line.contains(text)))
        .map(|(n, line)| format!("{file}:{}: {}", n + 1, line.trim()))
        .collect()
}

#[test]
fn ui_code_and_bundled_mods_use_theme_colours() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(&root.join("src"), "rs", &mut paths);
    files(&root.join("defaults/mods"), "js", &mut paths);
    files(&root.join("defaults/frame"), "js", &mut paths);
    assert!(paths.len() > 50, "the scan found the sources");
    let found: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            literals(&file, &std::fs::read_to_string(path).unwrap())
        })
        .collect();
    assert!(
        found.is_empty(),
        "use a theme token (c(\"name\") in Rust, theme().name in a mod), not a literal colour; \
         add a token if a role is missing. Literals found:\n{}",
        found.join("\n")
    );
}

#[test]
fn a_planted_literal_colour_fails_the_guard() {
    assert_eq!(literals("defaults/mods/x/main.js", r##"div().bg("#1d1f22")"##).len(), 1);
    assert_eq!(literals("src/x.rs", "    .bg(hsla(0.0, 0.0, 0.0, 0.5))").len(), 1);
    assert_eq!(literals("src/x.rs", "    let red: Hsla = rgb(0xc42b1c).into();").len(), 1);
    assert_eq!(literals("src/x.rs", "    .bg(Hsla { a: 0.45, ..Hsla::black() })").len(), 1);
    assert!(literals("src/x.rs", "    .bg(c(\"scrim\"))").is_empty());
    assert!(literals("defaults/mods/x/main.js", r##"el.border_color("#00000000")"##).is_empty());
    assert!(literals("src/x.rs", "#[cfg(test)]\nfn t() { hsla(0.0, 0.0, 0.0, 1.0); }").is_empty());
    assert!(literals("src/x.rs", "#[cfg(test)]\nmod tests {\n    fn t() {\n        hsla(0.0, 0.0, 0.0, 1.0);\n    }\n}").is_empty());
    assert!(literals("src/x.rs", "#[cfg(test)]\nmod tests {\n    let js = r#\"\nclass A {\n}\n\"#;\n    hsla(0.0, 0.0, 0.0, 1.0);\n}").is_empty(), "a raw string's brace does not end the module");
    assert_eq!(literals("src/x.rs", "#[cfg(test)]\nmod a;\n#[cfg(test)]\nmod tests {\n}\nfn paint() { hsla(0.0, 0.0, 0.0, 1.0); }").len(), 1, "code after a test module is scanned");
    assert!(literals("defaults/mods/win98/kit.js", r##"face: "#c0c0c0","##).is_empty());
}
