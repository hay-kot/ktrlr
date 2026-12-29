//! `ktrlr diagnostics [file]`: one file to send with a report about slow input or a stalled window. It holds the
//! app and system versions and the diagnostic lines of app.log. It keeps only the named diagnostic messages and a
//! short list of their fields, so it never carries terminal output, prompts, file paths or other log text.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{app_log, build_info};

/// A message that starts with another one comes first: the first that a line contains names it.
const MESSAGES: [&str; 6] = [
    "slow key to drawn text",
    "input not on screen while the UI thread is free",
    "the UI thread paused briefly",
    "the UI thread paused",
    "the UI thread does not answer",
    "the UI thread answers again",
];
/// The stall line's `program` stays out: which programs a person runs is theirs to tell.
const FIELDS: [&str; 28] = [
    "surface",
    "stall",
    "open_ms",
    "since_present_ms",
    "presents_missed_for_ms",
    "presents_missed",
    "total_ms",
    "write_queued_ms",
    "applied_ms",
    "rendered_ms",
    "blocked_ms",
    "late_ms",
    "fire_late_ms",
    "load_1m",
    "memory_pressure",
    "busy_terminals",
    "suppressed",
    "terminal",
    "machine",
    "agent",
    "samples",
    "idle",
    "same",
    "short_pauses",
    "long_pauses",
    "program_cpu_ms",
    "program_cpu_window_ms",
    "program_cpu_from_ms",
];
/// The UI thread's stack in a pause line: function names, which hold no terminal text or path.
const STACK_FIELD: &str = " stack=\"";
const STACK_LIMIT: usize = 4096;
const KEEP_LINES: usize = 500;
const CORE_PIN: &str = include_str!("../distribution/core-pin");

/// Writes the report to `args[0]`, or to a new file in the working directory. Returns the path written.
pub fn run(args: &[String], data_home: &Path) -> io::Result<PathBuf> {
    let out = args.first().map_or_else(|| PathBuf::from(format!("ktrlr-diagnostics-{}.txt", crate::ui::time::now())), PathBuf::from);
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
    let _ = writeln!(text, "created: {}", crate::ui::time::now());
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
    let rest = line.split_once(message)?.1;
    let mut fields: Vec<&str> = rest.split_whitespace().filter(|t| keep_field(t)).collect();
    let stack = stack_of(rest);
    if let Some(stack) = &stack {
        fields.push(stack);
    }
    Some(format!("{stamp} {level} {message} {}", fields.join(" ")).trim_end().to_owned())
}

/// The quoted stack field, when it holds only names: no path, quote or escape.
fn stack_of(rest: &str) -> Option<String> {
    let start = rest.find(STACK_FIELD)? + STACK_FIELD.len();
    let value = &rest[start..rest[start..].find('"')? + start];
    let names = !value.is_empty() && value.len() <= STACK_LIMIT && value.chars().all(|c| c.is_ascii_graphic() && !"/\\~\"".contains(c) || c == ' ');
    names.then(|| format!("stack=\"{value}\""))
}

/// A listed field whose value is a number, a word or an Option of one, quoted or not (the log quotes text fields).
/// Anything else, such as a path, is dropped.
fn keep_field(token: &str) -> bool {
    let Some((key, value)) = token.split_once('=') else { return false };
    let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
    FIELDS.contains(&key) && !value.is_empty() && value.len() <= 40 && value.chars().all(|c| c.is_ascii_alphanumeric() || "._-()".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_input_stall_line_keeps_where_the_input_stands() {
        let line = "2026-12-20T00:01:00.000Z  WARN ktrlr::input_latency: input not on screen while the UI thread is free surface=Terminal stall=\"not_presented\" open_ms=900 write_queued_ms=Some(0) applied_ms=Some(3) rendered_ms=Some(5) since_present_ms=Some(890) presents_missed_for_ms=Some(880) presents_missed=Some(52) load_1m=Some(6.1) memory_pressure=normal busy_terminals=1 suppressed=0 terminal=\"t1t8\" machine=\"local\" agent=true program=\"claude\" program_cpu_ms=190 program_cpu_window_ms=203 program_cpu_from_ms=104";
        assert_eq!(
            keep(line).unwrap(),
            "2026-12-20T00:01:00.000Z WARN input not on screen while the UI thread is free surface=Terminal stall=\"not_presented\" open_ms=900 write_queued_ms=Some(0) applied_ms=Some(3) rendered_ms=Some(5) since_present_ms=Some(890) presents_missed_for_ms=Some(880) presents_missed=Some(52) load_1m=Some(6.1) memory_pressure=normal busy_terminals=1 suppressed=0 terminal=\"t1t8\" machine=\"local\" agent=true program_cpu_ms=190 program_cpu_window_ms=203 program_cpu_from_ms=104"
        );
    }

    #[test]
    fn a_slow_key_line_keeps_its_numbers_and_drops_everything_else() {
        let line = "2026-12-16T21:30:00.123Z  WARN ktrlr::input_latency: slow key to drawn text surface=Terminal total_ms=260 applied_ms=220 load_1m=Some(6.73) memory_pressure=normal busy_terminals=2 suppressed=0 typed=\"ls ~/secret\" path=/Users/hayden/x";
        assert_eq!(
            keep(line).unwrap(),
            "2026-12-16T21:30:00.123Z WARN slow key to drawn text surface=Terminal total_ms=260 applied_ms=220 load_1m=Some(6.73) memory_pressure=normal busy_terminals=2 suppressed=0"
        );
    }

    #[test]
    fn a_pause_line_keeps_the_stack_it_was_held_in() {
        let line = r#"2026-12-18T16:05:48.100Z  WARN ktrlr::input_latency: the UI thread paused blocked_ms=300 late_ms=280 fire_late_ms=20 load_1m=Some(5.1) memory_pressure=normal busy_terminals=1 suppressed=0 samples=6 idle=2 same=4 stack="mach_msg2_trap | -[CAMetalLayer nextDrawable] | <gpui_apple::metal_renderer::MetalRenderer>::draw""#;
        assert_eq!(
            keep(line).unwrap(),
            r#"2026-12-18T16:05:48.100Z WARN the UI thread paused blocked_ms=300 late_ms=280 fire_late_ms=20 load_1m=Some(5.1) memory_pressure=normal busy_terminals=1 suppressed=0 samples=6 idle=2 same=4 stack="mach_msg2_trap | -[CAMetalLayer nextDrawable] | <gpui_apple::metal_renderer::MetalRenderer>::draw""#
        );
    }

    #[test]
    fn a_stack_with_a_path_in_it_is_dropped() {
        let line = r#"t WARN the UI thread paused blocked_ms=300 samples=1 same=1 stack="/Users/someone/lib.dylib+0x10""#;
        assert_eq!(keep(line).unwrap(), "t WARN the UI thread paused blocked_ms=300 samples=1 same=1");
        assert_eq!(keep(r#"t WARN the UI thread paused blocked_ms=300 samples=0 same=0 stack="""#).unwrap(), "t WARN the UI thread paused blocked_ms=300 samples=0 same=0");
    }

    #[test]
    fn brief_pauses_and_slow_keys_keep_their_counts_and_terminal() {
        assert_eq!(keep("t  INFO ktrlr::ui_watch: the UI thread paused briefly short_pauses=3 long_pauses=0").unwrap(), "t INFO the UI thread paused briefly short_pauses=3 long_pauses=0");
        let line = r#"t  WARN ktrlr::input_latency: slow key to drawn text surface=Terminal total_ms=300 memory_pressure="normal" terminal="t7" machine="box" agent=true"#;
        assert_eq!(keep(line).unwrap(), r#"t WARN slow key to drawn text surface=Terminal total_ms=300 memory_pressure="normal" terminal="t7" machine="box" agent=true"#);
        assert_eq!(keep(r#"t WARN slow key to drawn text machine="a b" terminal="/x""#).unwrap(), "t WARN slow key to drawn text");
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
