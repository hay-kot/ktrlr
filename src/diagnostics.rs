//! `ktrlr diagnostics [file]`: one file to send with a report about slow input or a stalled window. It holds the
//! app and system versions and the diagnostic lines of app.log. It keeps only the named diagnostic messages and a
//! short list of their fields, so it never carries terminal output, prompts, file paths or other log text.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{app_log, build_info};

const MESSAGES: [&str; 4] = ["slow key to drawn text", "the UI thread paused", "the UI thread does not answer", "the UI thread answers again"];
const FIELDS: [&str; 10] = ["surface", "total_ms", "write_queued_ms", "applied_ms", "rendered_ms", "blocked_ms", "load_1m", "memory_pressure", "busy_terminals", "suppressed"];
const KEEP_LINES: usize = 500;
const CORE_PIN: &str = include_str!("../distribution/core-pin");

/// Writes the report to `args[0]`, or to a new file in the working directory. Returns the path written.
pub fn run(args: &[String], data_home: &Path) -> io::Result<PathBuf> {
    let out = args.first().map_or_else(|| PathBuf::from(format!("ktrlr-diagnostics-{}.txt", unix_seconds())), PathBuf::from);
    let log = fs::read(app_log::path(data_home)).unwrap_or_default();
    let found: Vec<String> = String::from_utf8_lossy(&log).lines().filter_map(keep).collect();
    fs::write(&out, report(&found))?;
    Ok(out)
}

fn report(found: &[String]) -> String {
    let kept = &found[found.len().saturating_sub(KEEP_LINES)..];
    let build = build_info::dev().map_or_else(|| "release".to_owned(), |dev| format!("dev, commit {}", dev.commit.unwrap_or("unknown")));
    let mut text = String::new();
    let _ = writeln!(text, "ktrlr diagnostics");
    let _ = writeln!(text, "app: {} ({build})", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "core: {}", CORE_PIN.trim());
    let _ = writeln!(text, "system: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let _ = writeln!(text, "created: {}", unix_seconds());
    let _ = writeln!(text, "diagnostic lines: {} (newest {} shown)", found.len(), kept.len());
    let _ = writeln!(text, "Terminal output, prompts, file paths and other log text are not in this file.\n");
    for line in kept {
        let _ = writeln!(text, "{line}");
    }
    text
}

/// The line's time, level, message and the listed fields, or None for a line that is not a diagnostic.
fn keep(line: &str) -> Option<String> {
    let message = MESSAGES.iter().find(|m| line.contains(*m))?;
    let mut words = line.split_whitespace();
    let stamp = words.next()?;
    let level = words.next()?;
    let fields: Vec<&str> = line.split_once(message)?.1.split_whitespace().filter(|t| keep_field(t)).collect();
    Some(format!("{stamp} {level} {message} {}", fields.join(" ")).trim_end().to_owned())
}

/// A listed field whose value is a number, a word or an Option of one. Anything else, such as a path, is dropped.
fn keep_field(token: &str) -> bool {
    let Some((key, value)) = token.split_once('=') else { return false };
    FIELDS.contains(&key) && !value.is_empty() && value.len() <= 40 && value.chars().all(|c| c.is_ascii_alphanumeric() || "._-()".contains(c))
}

fn unix_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_key_line_keeps_its_numbers_and_drops_everything_else() {
        let line = "2026-12-16T21:30:00.123Z  WARN ktrlr::input_latency: slow key to drawn text surface=Terminal total_ms=260 applied_ms=220 load_1m=Some(6.73) memory_pressure=normal busy_terminals=2 suppressed=0 typed=\"ls ~/secret\" path=/Users/hayden/x";
        assert_eq!(
            keep(line).unwrap(),
            "2026-12-16T21:30:00.123Z WARN slow key to drawn text surface=Terminal total_ms=260 applied_ms=220 load_1m=Some(6.73) memory_pressure=normal busy_terminals=2 suppressed=0"
        );
    }

    #[test]
    fn other_lines_are_not_diagnostics() {
        assert_eq!(keep("2026-12-16T21:30:00Z  INFO ktrlr: window opened total_ms=1"), None);
    }

    #[test]
    fn the_report_names_versions_and_counts_what_it_shows() {
        let found: Vec<String> = (0..KEEP_LINES + 3).map(|i| format!("t WARN the UI thread paused blocked_ms={i}")).collect();
        let text = report(&found);
        assert!(text.contains("diagnostic lines: 503 (newest 500 shown)"));
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
        assert!(text.ends_with("blocked_ms=502\n"));
    }
}
