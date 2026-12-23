//! The terminals of the demo: which there are, the shell behind each and who watches it.

use super::core::Inbound;
use super::files;
use super::shell::Shell;
use super::world::{BOX, HOME, LOCAL, World, not_found};
use ktrlr_proto::RpcError;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Between two lines of a command that prints in steps.
const STEP: Duration = Duration::from_millis(600);

/// One attach of one core channel connection.
pub(super) struct Watcher {
    pub connection: u64,
    pub channel: u32,
    pub inbox: Sender<Inbound>,
}

struct Console {
    shell: Shell,
    watchers: Vec<Watcher>,
    next_step: Option<Instant>,
}

impl Console {
    fn show(&mut self, output: String) {
        if !output.is_empty() {
            self.watchers.retain(|watcher| watcher.inbox.send(Inbound::Output(watcher.channel, output.clone().into_bytes())).is_ok());
        }
    }
}

/// The shells that were opened, by terminal address. One that was never opened has none yet.
#[derive(Default)]
pub(super) struct Consoles {
    open: BTreeMap<String, Console>,
    hinted: bool,
}

/// The work a session's shell shows when it is first opened.
fn past_work(branch: &str) -> &'static str {
    match branch {
        "feat/fix-unit-conversion" => "bun test",
        "feat/dark-mode" => "git log",
        "feat/import-from-url" | "feat/pricing-page" => "git status",
        _ => "ls",
    }
}

fn host(address: &str) -> &'static str {
    if address.split_once('/').is_some_and(|(machine, _)| machine == BOX) { "demo-box" } else { "demo-mac" }
}

/// A folder of the demo's files as the shell names it, from an absolute path.
fn folder_of(path: &str) -> Option<String> {
    files::resolve("", path, HOME).filter(|folder| files::is_folder(folder))
}

impl World {
    /// The row `terminal.get` answers with, for a terminal a session owns or a loose one.
    pub(super) fn terminal_row(&self, address: &str) -> Result<Value, RpcError> {
        if let Some(row) = self.terminals.iter().find(|row| row["address"] == address) {
            return Ok(row.clone());
        }
        let owner = self.sessions.iter().find(|s| s.shells.iter().any(|shell| shell == address)).ok_or_else(|| not_found("that terminal"))?;
        Ok(json!({"address": address, "machine": owner.machine, "state": "live", "argv": ["/bin/zsh"], "labels": {}}))
    }

    fn new_shell(&self, address: &str) -> Result<Shell, RpcError> {
        if let Some(owner) = self.sessions.iter().find(|s| s.shells.iter().any(|shell| shell == address)) {
            let repo = owner.repo.rsplit('/').next().filter(|repo| !repo.is_empty());
            let folder = repo.map_or_else(|| "agents/notes".to_owned(), |repo| format!("code/{repo}"));
            let folder = if files::is_folder(&folder) { folder } else { String::new() };
            let branch = owner.branch.clone().unwrap_or_default();
            let mut shell = Shell::new(host(address), folder, branch.clone());
            shell.ran(past_work(&branch));
            return Ok(shell);
        }
        let row = self.terminal_row(address)?;
        let folder = row["cwd"].as_str().and_then(folder_of).unwrap_or_default();
        Ok(Shell::new(host(address), folder, "main".into()))
    }

    fn console(&mut self, address: &str) -> Result<&mut Console, RpcError> {
        if !self.consoles.open.contains_key(address) {
            let shell = self.new_shell(address)?;
            self.consoles.open.insert(address.to_owned(), Console { shell, watchers: Vec::new(), next_step: None });
        }
        self.consoles.open.get_mut(address).ok_or_else(|| not_found("that terminal"))
    }

    /// Adds a watcher and answers what its screen starts with.
    pub(super) fn watch_terminal(&mut self, address: &str, watcher: Watcher) -> Result<String, RpcError> {
        let hint = !self.consoles.hinted;
        let console = self.console(address)?;
        if hint {
            console.shell.note("Type help.");
        }
        console.watchers.push(watcher);
        let paint = console.shell.paint();
        self.consoles.hinted = true;
        Ok(paint)
    }

    /// Forgets one channel of a connection, or all of them.
    pub(super) fn unwatch(&mut self, connection: u64, channel: Option<u32>) {
        for console in self.consoles.open.values_mut() {
            console.watchers.retain(|watcher| watcher.connection != connection || channel.is_some_and(|channel| watcher.channel != channel));
        }
    }

    pub(super) fn type_into(&mut self, address: &str, bytes: &[u8]) -> Result<(), RpcError> {
        let console = self.console(address)?;
        let output = console.shell.input(bytes);
        console.show(output);
        Ok(())
    }

    pub(super) fn terminal_text(&mut self, address: &str, history: usize) -> Result<String, RpcError> {
        Ok(self.console(address)?.shell.text(history))
    }

    /// Prints the lines that are due and answers how long until the next one.
    pub(super) fn advance_consoles(&mut self, now: Instant) -> Option<Duration> {
        for console in self.consoles.open.values_mut() {
            if !console.shell.running() {
                console.next_step = None;
                continue;
            }
            if *console.next_step.get_or_insert(now + STEP) <= now {
                let output = console.shell.step();
                console.show(output);
                console.next_step = console.shell.running().then_some(now + STEP);
            }
        }
        self.consoles.open.values().filter_map(|console| console.next_step).min().map(|next| next.saturating_duration_since(now))
    }

    /// `terminal.run`: a plain terminal in `cwd` of `machine`. None when there is no such folder.
    pub(super) fn run_terminal(&mut self, machine: Option<&str>, cwd: Option<&str>, labels: Value) -> Option<String> {
        let cwd = cwd.unwrap_or(HOME);
        folder_of(cwd)?;
        let machine = if machine == Some(BOX) { BOX } else { LOCAL };
        let address = self.terminal_address(machine);
        self.terminals.push(json!({"address": address, "machine": machine, "state": "live", "cwd": cwd, "argv": ["/bin/zsh"], "labels": labels}));
        Some(address)
    }

    /// Ends a terminal. A session's row loses it, and whoever watches it hears that it ended.
    pub(super) fn kill_terminal(&mut self, address: &str) -> Result<(), RpcError> {
        self.terminal_row(address)?;
        self.terminals.retain(|row| row["address"] != address);
        let owner = self.sessions.iter_mut().find(|s| s.shells.iter().any(|shell| shell == address)).map(|session| {
            session.shells.retain(|shell| shell != address);
            session.id.clone()
        });
        self.close_console(address);
        if let Some(id) = owner {
            self.changed(&id, "session.updated");
        }
        Ok(())
    }

    pub(super) fn close_console(&mut self, address: &str) {
        for watcher in self.consoles.open.remove(address).into_iter().flat_map(|console| console.watchers) {
            let _ = watcher.inbox.send(Inbound::Exited(watcher.channel));
        }
    }
}
