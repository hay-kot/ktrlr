//! Reading the app's sources in a guard test: every file of a kind under a folder, and which lines
//! of a Rust file are test code, so a guard checks production code only.

use std::path::{Path, PathBuf};

pub fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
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

/// Which lines of a Rust file are test code: each item under a `#[cfg(test)]` or `#[cfg(all(test, ...))]` (a `mod tests { }`,
/// a test-only fn or use), to its closing brace at the item's own indent. Production code after a
/// test module is still scanned. A raw string's lines (mod scripts in tests) never close the item,
/// even when one starts with `}`.
pub fn test_lines(source: &str) -> Vec<bool> {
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
        if ["#[cfg(test)]", "#[cfg(all(test,"].iter().any(|gate| line.trim_start().starts_with(gate)) {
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
