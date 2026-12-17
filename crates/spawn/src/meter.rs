//! Counts for `scripts/bench.py`, off until a program calls `enable`. Here because every child process starts in this
//! crate, and the crates that start them can't reach the daemon that writes the numbers down.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ON: AtomicBool = AtomicBool::new(false);
static TALLIES: Mutex<BTreeMap<(&'static str, String), Tally>> = Mutex::new(BTreeMap::new());

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Tally {
    pub count: u64,
    /// Microseconds for a span, bytes for a size.
    pub total: u64,
    pub max: u64,
}

pub fn enable() {
    ON.store(true, Ordering::Relaxed);
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn add(kind: &'static str, label: impl FnOnce() -> String, amount: u64) {
    if !on() {
        return;
    }
    let mut tallies = TALLIES.lock().unwrap_or_else(|e| e.into_inner());
    let tally = tallies.entry((kind, label())).or_default();
    tally.count += 1;
    tally.total += amount;
    tally.max = tally.max.max(amount);
}

pub fn add_time(kind: &'static str, label: impl FnOnce() -> String, took: Duration) {
    add(kind, label, took.as_micros() as u64);
}

/// The tallies since the last call.
pub fn take() -> BTreeMap<(&'static str, String), Tally> {
    std::mem::take(&mut *TALLIES.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Adds the time from its start to its drop.
pub struct Span {
    kind: &'static str,
    label: String,
    started: Instant,
}

pub fn span(kind: &'static str, label: impl FnOnce() -> String) -> Option<Span> {
    on().then(|| Span { kind, label: label(), started: Instant::now() })
}

impl Drop for Span {
    fn drop(&mut self) {
        add_time(self.kind, || std::mem::take(&mut self.label), self.started.elapsed());
    }
}

/// The program, and for git its subcommand: never a path or another argument.
pub(crate) fn name(command: &Command) -> String {
    let program = std::path::Path::new(command.get_program()).file_name().unwrap_or_default().to_string_lossy().into_owned();
    if program != "git" {
        return program;
    }
    let mut args = command.get_args().map(|a| a.to_string_lossy());
    while let Some(arg) = args.next() {
        match &*arg {
            "-C" | "-c" => drop(args.next()),
            flag if flag.starts_with('-') => {}
            subcommand => return format!("git {subcommand}"),
        }
    }
    program
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_call_is_named_by_its_subcommand_and_never_by_its_folder() {
        let mut git = Command::new("/usr/bin/git");
        git.args(["-C", "/private/repo", "--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"]);
        assert_eq!(name(&git), "git status");
        assert_eq!(name(Command::new("/opt/bin/gh").arg("secret")), "gh");
    }
}
