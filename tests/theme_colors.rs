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

/// Status colours have one owner (`src/status.rs`): a view asks the status for its token
/// (`AgentStatus::token`, `PrState::token`...) instead of naming `c("working")`, so two views
/// that show the same status draw the same colour. Amber that is not a status is `ui::warm()`.
/// `(file, text on the line, why)`.
const STATUS_TOKEN_LINES: &[(&str, &str, &str)] = &[
    ("src/ui/mod.rs", "Tone::Success", "the success tone is the working green; statuses reach it through their tone"),
    ("src/ui/mod.rs", "c(\"blocked\")", "ui::warm, the one name for amber that is not a status"),
    ("src/ui/copy_button.rs", "Icon::Check", "a copy's tick is success, not an agent status"),
    ("src/tasks_view/mod.rs", "Icon::StatusDone", "a task's done icon; tasks have their own status words"),
];

fn status_token() -> Regex {
    Regex::new(r#"(?:\bc|\bcolor)\("(working|blocked|done|idle|ci_pass|ci_fail|ci_pending|git_modified|git_renamed)"\)"#).unwrap()
}

/// A mod that appends alpha digits to a theme colour (`t.blocked + "26"`) breaks on a colour that
/// already has alpha and skips the shared tint scale. `tint(color, "wash" | "fill" | "edge")` does both.
fn alpha_append() -> Regex {
    Regex::new(r#"t(?:\.[A-Za-z_0-9]+|\[[^\]]+\]) \+ "[0-9a-fA-F]{2}""#).unwrap()
}

/// The lines of `source` that name a status colour directly (Rust) or append alpha to a theme colour (a mod).
fn status_strays(file: &str, source: &str) -> Vec<String> {
    let rust = file.ends_with(".rs");
    if file == "src/status.rs" || file == "src/settings.rs" || file.ends_with("_tests.rs") || LEGACY_MODS.iter().any(|m| file.starts_with(&format!("defaults/mods/{m}/"))) {
        return Vec::new();
    }
    let re = if rust { status_token() } else { alpha_append() };
    let tests = if rust { test_lines(source) } else { Vec::new() };
    source
        .lines()
        .enumerate()
        .filter(|(n, _)| !tests.get(*n).copied().unwrap_or(false))
        .filter(|(_, line)| re.is_match(line))
        .filter(|(_, line)| !STATUS_TOKEN_LINES.iter().any(|(f, text, _)| *f == file && line.contains(text)))
        .map(|(n, line)| format!("{file}:{}: {}", n + 1, line.trim()))
        .collect()
}

/// The mods the shipped layouts no longer use, kept until they are deleted (design doc, Phase 7).
const LEGACY_MODS: &[&str] = &["agents", "spaces", "tabs", "pane", "workspace-chrome", "workspace-status"];

#[test]
fn status_colours_come_from_status_rs_and_mods_tint_through_the_scale() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(&root.join("src"), "rs", &mut paths);
    files(&root.join("defaults/mods"), "js", &mut paths);
    let found: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            status_strays(&file, &std::fs::read_to_string(path).unwrap())
        })
        .collect();
    assert!(
        found.is_empty(),
        "name a status's colour through src/status.rs (AgentStatus::token, PrState::token...) or ui::warm for amber, \
         and tint a mod's colour with tint(color, level). Found:\n{}",
        found.join("\n")
    );
}

#[test]
fn a_planted_status_colour_fails_the_guard() {
    assert_eq!(status_strays("src/x.rs", r#"    .text_color(c("working"))"#).len(), 1);
    assert_eq!(status_strays("src/x.rs", r#"    .bg(c("ci_fail"))"#).len(), 1);
    assert!(status_strays("src/x.rs", r#"    .bg(c(status.token()))"#).is_empty());
    assert!(status_strays("src/status.rs", r#"    .bg(c("working"))"#).is_empty());
    assert_eq!(status_strays("defaults/mods/x/main.js", r#"el.bg(t.blocked + "26")"#).len(), 1);
    assert_eq!(status_strays("defaults/mods/x/main.js", r#"el.bg(t[s.token] + "14")"#).len(), 1);
    assert!(status_strays("defaults/mods/x/main.js", r#"el.bg(tint(t.blocked, "fill"))"#).is_empty());
}

/// Sizes have scales too (`src/ui/tokens.rs`): text, corner radius and fade name a step
/// (`tokens::text::BODY`, `tokens::radius::MD`, `tokens::fade::DISABLED`), never a number, so the
/// same thing draws the same size everywhere. `(file, text on the line, why)`.
const SCALE_LINES: &[(&str, &str, &str)] = &[
    ("src/setup.rs", "px(22.0)", "the setup window's welcome title is display type, outside the app's chrome"),
    ("src/drive_view/typography.rs", ".rounded(px(7.0))", "inline code in a document; documents keep their own type (drive typography)"),
    ("src/ui/button.rs", ".rounded(z(5.0))", "a 20 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/ui/mod.rs", ".rounded(z(5.0))", "a 20 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/ui/sidebar_icons.rs", ".rounded(z(5.0))", "a 20 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/ui/tag_input.rs", ".rounded(z(5.0))", "a 20 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/window/session_tree.rs", ".rounded(z(5.0))", "a 20 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/diff_view/mod.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/drive_view/comments.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/run_view.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/runs_view.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/tasks_view/detail.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/ui/mod.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/ui/select.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/window/session_tree.rs", ".rounded(z(7.0))", "a 28 px control's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/ui/dialog.rs", ".rounded(z(12.0))", "a dialog's corner; radius steps wait on t-fjjhir18's DECISION"),
    ("src/window/floats.rs", ".rounded(settings::z(12.0))", "a float's corner, as a dialog's; radius steps wait on t-fjjhir18's DECISION"),
    ("src/window/session_tree.rs", ".rounded(z(2.0))", "a session's 8 px colour swatch stays nearly square"),
    ("src/window/session_tree.rs", ".rounded(z(3.0))", "the age chip's tight corner"),
    ("src/drive_view/mermaid/card.rs", "danger.opacity(", "a colour's alpha, not an element's fade"),
    ("src/flow_view/mod.rs", "c(\"foreground\").opacity(", "a colour's alpha, not an element's fade"),
    ("src/run_view.rs", "danger().opacity(", "a colour's alpha, not an element's fade"),
    ("src/terminal.rs", ".opacity(", "terminal painting: colours' alpha, not element fades"),
    ("src/ui/mod.rs", "c(\"focus\").opacity(", "a colour's alpha, not an element's fade"),
    ("src/ui/select.rs", ".text_color(c(\"dim\")).opacity(0.8)", "a menu item's detail line reads quieter than dim"),
    ("src/window/floats.rs", ".opacity(0.92)", "a float being dragged shows the page under it"),
    ("src/window/pane_drag.rs", ".opacity(", "drag overlays: colours' alpha, not element fades"),
    ("src/window.rs", ".hover(|s| s.opacity(0.9))", "a hover lift on the brand mark"),
    ("src/setup.rs", ".hover(|s| s.opacity(0.9))", "a hover lift on the setup window's primary button"),
    ("src/setup.rs", ".rounded(px(9.0))", "the setup window's 38 px button; radius steps wait on t-fjjhir18's DECISION"),
];

fn scale_literal() -> Regex {
    Regex::new(r"\.(?:text_size|rounded)\((?:z|px|settings::z|crate::settings::z)\([0-9]+(?:\.[0-9]*)?\)\)|\.opacity\(0?\.[0-9]*[1-9][0-9]*\)").unwrap()
}

/// The lines of a Rust file that write a text size, a radius or a fade as a number.
fn scale_strays(file: &str, source: &str) -> Vec<String> {
    if file == "src/ui/tokens.rs" || file.ends_with("_tests.rs") || !file.ends_with(".rs") {
        return Vec::new();
    }
    let re = scale_literal();
    let tests = test_lines(source);
    source
        .lines()
        .enumerate()
        .filter(|(n, _)| !tests.get(*n).copied().unwrap_or(false))
        .filter(|(_, line)| re.is_match(line))
        .filter(|(_, line)| !SCALE_LINES.iter().any(|(f, text, _)| *f == file && line.contains(text)))
        .map(|(n, line)| format!("{file}:{}: {}", n + 1, line.trim()))
        .collect()
}

/// A shipped mod's text sizes come from `shell().text`. The legacy mods, `confirm` (both deleted in
/// Phase 7 of the consolidation) and the win98 look are left as they are.
fn mod_text_strays(file: &str, source: &str) -> Vec<String> {
    let skipped = LEGACY_MODS.iter().chain(&["confirm", "win98"]).any(|m| file.starts_with(&format!("defaults/mods/{m}/")));
    if skipped || !file.ends_with(".js") {
        return Vec::new();
    }
    let re = Regex::new(r"\.text_size\([0-9]+(?:\.[0-9]+)?\)").unwrap();
    source.lines().enumerate().filter(|(_, line)| re.is_match(line)).map(|(n, line)| format!("{file}:{}: {}", n + 1, line.trim())).collect()
}

#[test]
fn shipped_mods_take_text_sizes_from_the_shell() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(&root.join("defaults/mods"), "js", &mut paths);
    files(&root.join("defaults/frame"), "js", &mut paths);
    let found: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            mod_text_strays(&file, &std::fs::read_to_string(path).unwrap())
        })
        .collect();
    assert!(found.is_empty(), "a mod names a step from shell().text (text_size(TEXT.body)), not a number. Found:\n{}", found.join("\n"));
    assert_eq!(mod_text_strays("defaults/mods/x/main.js", "div().text_size(12)").len(), 1, "the guard catches a planted size");
    assert!(mod_text_strays("defaults/mods/x/main.js", "div().text_size(TEXT.body)").is_empty());
}

#[test]
fn text_sizes_radii_and_fades_name_a_step() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(&root.join("src"), "rs", &mut paths);
    let found: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            scale_strays(&file, &std::fs::read_to_string(path).unwrap())
        })
        .collect();
    assert!(
        found.is_empty(),
        "name a step from src/ui/tokens.rs (tokens::text, tokens::radius, tokens::fade), not a number; \
         a value that fits no step is a question for the scale, not a new literal. Found:\n{}",
        found.join("\n")
    );
}

#[test]
fn a_planted_size_literal_fails_the_guard() {
    assert_eq!(scale_strays("src/x.rs", "    .text_size(z(12.0))").len(), 1);
    assert_eq!(scale_strays("src/x.rs", "    .rounded(px(6.0))").len(), 1);
    assert_eq!(scale_strays("src/x.rs", "    .when(off, |d| d.opacity(0.5))").len(), 1);
    assert!(scale_strays("src/x.rs", "    .text_size(z(tokens::text::BODY))").is_empty());
    assert!(scale_strays("src/x.rs", "    .opacity(0.0)").is_empty(), "a show or hide toggle is not a fade");
    assert!(scale_strays("src/x.rs", "    .opacity(1.0)").is_empty());
    assert!(scale_strays("src/x.rs", "#[cfg(test)]\nmod tests {\n    fn t() { div().text_size(z(12.0)); }\n}").is_empty());
}

/// Needs-you is not an error (`src/status.rs`): an agent that waits is `blocked` amber, something
/// that failed is `danger` red. A mod line that colours an error or a failure `t.blocked` reads as
/// "waiting on you" when nothing is waiting. The legacy mods and the win98 look are left as they are.
fn amber_errors(file: &str, source: &str) -> Vec<String> {
    let skipped = LEGACY_MODS.iter().chain(&["win98"]).any(|m| file.starts_with(&format!("defaults/mods/{m}/")));
    if skipped || !file.ends_with(".js") {
        return Vec::new();
    }
    let error = Regex::new(r"(?i)error|\bfail").unwrap();
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains("t.blocked") && error.is_match(line))
        .map(|(n, line)| format!("{file}:{}: {}", n + 1, line.trim()))
        .collect()
}

#[test]
fn mods_draw_errors_in_danger_not_amber() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(&root.join("defaults/mods"), "js", &mut paths);
    files(&root.join("defaults/frame"), "js", &mut paths);
    let found: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            amber_errors(&file, &std::fs::read_to_string(path).unwrap())
        })
        .collect();
    assert!(found.is_empty(), "an error or a failure is t.danger; t.blocked is only for what needs you. Found:\n{}", found.join("\n"));
    assert_eq!(amber_errors("defaults/frame/settings/main.js", "el.child(div().text_color(t.blocked).child(state.error))").len(), 1, "the guard catches a planted amber error");
    assert_eq!(amber_errors("defaults/mods/x/main.js", "const colors = { ok: t.ansi2, fail: t.blocked };").len(), 1);
    assert!(amber_errors("defaults/mods/x/main.js", "el.child(div().text_color(t.danger).child(state.error))").is_empty());
    assert!(amber_errors("defaults/mods/x/main.js", "el.text_color(t.blocked).tooltip(\"Agents stop when you disconnect.\")").is_empty());
}
