//! The daemon's way to herdr-core: the terminals of this machine. Core ops
//! (`terminal.*`) pass straight through; the sessions layer builds on the
//! same seam. Tests put a fake behind [`Terminals`].

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use core_client::types::{KeysResult, Labels, ReadResult, RunSpec, SendOptions, SendResult, Terminal};
use core_client::watch::{Change, Filter, Watch};
use core_client::{ConnectOptions, Core};
use ktrlr_ops::core::terminals::{SendText, SentOut, TerminalInfo, TerminalKeys, TerminalList, TerminalListOut, TerminalRead, TerminalReadOut, TerminalReport, TerminalSend, split_label};
use ktrlr_proto::{ErrorKind, RpcError};

use crate::Router;

/// A stream of terminal changes, the first one a snapshot.
pub trait ChangeStream: Send {
    /// Waits for at least one change. `Change::Closed` ends the stream.
    fn next(&mut self) -> Vec<Change>;
}

impl ChangeStream for Watch {
    fn next(&mut self) -> Vec<Change> {
        self.next_blocking()
    }
}

/// The calls the daemon makes on its machine's core.
pub trait Terminals: Send + Sync {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError>;
    fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>, RpcError>;
    fn read(&self, terminal: &str, lines: usize) -> Result<ReadResult, RpcError>;
    fn send(&self, terminal: &str, text: &str, options: &SendOptions) -> Result<SendResult, RpcError>;
    fn keys(&self, terminal: &str, keys: &[&str]) -> Result<KeysResult, RpcError>;
    fn kill(&self, terminal: &str) -> Result<(), RpcError>;
    /// Sets labels on a terminal; an empty value removes the label.
    fn label(&self, terminal: &str, labels: &Labels) -> Result<(), RpcError>;
    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError>;
    /// One terminal, live or finished. `box/t7` reaches another machine's core.
    fn get(&self, terminal: &str) -> Result<Terminal, RpcError> {
        self.list(&Labels::new(), true)?.into_iter().find(|t| t.address == terminal).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no terminal {terminal}")))
    }
}

/// `KTRLR_HC`, else the core the app installs under the home folder.
pub(crate) fn pinned_hc() -> PathBuf {
    std::env::var_os("KTRLR_HC").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::home_dir().unwrap_or_else(|| "/".into());
        core_client::pin::pinned_dir(&home).join("hc")
    })
}

/// The pinned herdr-core, in the app's core session (`HC_SESSION`, from
/// `KTRLR_HC_SESSION` or `ktrlr`), connected on first use and again after a loss.
pub struct CoreLink {
    hc: PathBuf,
    core: Mutex<Option<Arc<Core>>>,
}

impl CoreLink {
    /// `KTRLR_HC`, else the core the app installs under the home folder.
    pub fn pinned() -> Self {
        CoreLink { hc: pinned_hc(), core: Mutex::new(None) }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.hc);
        command.env("HC_SESSION", core_client::pin::session_name());
        command
    }

    fn core(&self) -> Result<Arc<Core>, RpcError> {
        let mut slot = crate::lock(&self.core);
        if let Some(core) = slot.as_ref() {
            return Ok(core.clone());
        }
        let options = ConnectOptions { hello_timeout: Some(Duration::from_secs(15)) };
        let core = Core::connect(self.command(), options).map_err(|e| {
            RpcError::new(ErrorKind::Unavailable, format!("cannot reach herdr-core at {}: {e:#}", self.hc.display()))
                .hint("start the ktrlr app once to install herdr-core, or set KTRLR_HC to an hc binary")
        })?;
        *slot = Some(core.clone());
        Ok(core)
    }

    /// Runs `f` on the core. A failure with no error kind from the core means
    /// the connection broke, so the next call connects again.
    fn with<T>(&self, f: impl FnOnce(&Core) -> anyhow::Result<T>) -> Result<T, RpcError> {
        let core = self.core()?;
        f(&core).map_err(|e| {
            let error = core_error(&e);
            if core_client::error_kind(&e).is_none() {
                crate::lock(&self.core).take();
            }
            error
        })
    }
}

/// A core failure on the wire, keeping the core's kind where there is one.
fn core_error(e: &anyhow::Error) -> RpcError {
    let kind = match core_client::error_kind(e) {
        Some("not_found") => ErrorKind::NotFound,
        Some("conflict" | "status_mismatch" | "blocked") => ErrorKind::Conflict,
        Some("invalid" | "invalid_params") => ErrorKind::Invalid,
        Some("unavailable") | None => ErrorKind::Unavailable,
        Some(_) => ErrorKind::Internal,
    };
    RpcError::new(kind, format!("herdr-core: {e:#}"))
}

impl Terminals for CoreLink {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError> {
        self.with(|core| core.run(spec))
    }

    fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>, RpcError> {
        self.with(|core| core.list(labels, all))
    }

    fn read(&self, terminal: &str, lines: usize) -> Result<ReadResult, RpcError> {
        self.with(|core| core.read(terminal, lines))
    }

    fn send(&self, terminal: &str, text: &str, options: &SendOptions) -> Result<SendResult, RpcError> {
        self.with(|core| core.send_text(terminal, text, options))
    }

    fn keys(&self, terminal: &str, keys: &[&str]) -> Result<KeysResult, RpcError> {
        self.with(|core| core.keys(terminal, keys))
    }

    fn kill(&self, terminal: &str) -> Result<(), RpcError> {
        self.with(|core| core.kill(terminal))
    }

    fn label(&self, terminal: &str, labels: &Labels) -> Result<(), RpcError> {
        self.with(|core| core.call("terminal.label", serde_json::json!({ "terminal": terminal, "labels": labels })).map(drop))
    }

    fn get(&self, terminal: &str) -> Result<Terminal, RpcError> {
        self.with(|core| Ok(serde_json::from_value(core.call("terminal.get", serde_json::json!({ "terminal": terminal }))?)?))
    }

    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError> {
        let core = self.core()?;
        match core.watch(&Filter::default()) {
            Ok(watch) => Ok(Box::new(watch)),
            Err(e) => {
                crate::lock(&self.core).take();
                Err(core_error(&e))
            }
        }
    }
}

pub(crate) const DEFAULT_LINES: usize = 200;

pub(crate) fn info(t: &Terminal) -> TerminalInfo {
    TerminalInfo {
        address: t.address.clone(),
        machine: sessions::machine_of(&t.address).to_owned(),
        state: t.state.clone(),
        cwd: t.cwd.clone(),
        argv: t.argv.clone(),
        labels: t.labels.clone(),
        report: t.status.as_ref().map(|s| TerminalReport { state: s.state.clone(), app: s.app.clone(), kind: s.kind.clone(), msg: s.msg.clone() }),
        turn: t.turn,
        exit_code: t.exit_code,
    }
}

/// Types `text` into `address` with the send options. `if` done or ready is the status people see (docs/labels.md), which core does not know:
/// the daemon checks it, then sends with core's `if: idle`, so a program that started working in between still gets nothing.
pub(crate) fn send_text(terminals: &dyn Terminals, address: &str, text: &str, options: &SendText) -> Result<SendResult, RpcError> {
    let mut core_options = SendOptions { force: options.force, only_if: options.only_if.clone(), wait: options.wait, timeout: options.timeout };
    if let Some(wanted @ ("done" | "ready")) = options.only_if.as_deref() {
        let status = shown(&terminals.get(address)?);
        let fits = match wanted {
            "done" => status.as_deref() == Some("done"),
            _ => matches!(status.as_deref(), Some("idle" | "done")),
        };
        if !fits {
            let now = status.as_deref().unwrap_or("not reported");
            return Err(RpcError::new(ErrorKind::Conflict, format!("{address} is {now}, not {wanted}; nothing typed")));
        }
        core_options.only_if = Some("idle".to_owned());
    }
    if options.if_input_empty {
        // Core's own wait for a person's unsent draft covers keys typed between this read and the delivery.
        let screen = terminals.read(address, 0)?;
        match sessions::input::read(&screen.text) {
            Some(input) if input.text.is_empty() => {}
            Some(input) => return Err(RpcError::new(ErrorKind::Conflict, format!("{address}'s input box holds {:?}; nothing typed", input.text)).detail(serde_json::to_value(&input).unwrap_or_default())),
            None => return Err(RpcError::new(ErrorKind::Conflict, format!("{address} shows no input box; nothing typed"))),
        }
    }
    terminals.send(address, text, &core_options)
}

/// The status people see: blocked, working, done or idle; None when the program never reported.
fn shown(t: &Terminal) -> Option<String> {
    let seen = t.labels.get(sessions::view::SEEN_LABEL).and_then(|s| s.parse().ok());
    t.status.as_ref().map(|s| sessions::view::shown_status(&s.state, t.turn, seen).to_owned())
}

pub(crate) fn sent(address: &str, turn: u64, status: Option<String>) -> SentOut {
    SentOut { address: address.to_owned(), turn, status }
}

pub fn terminal_handlers(router: &mut Router) {
    router.bind_free::<TerminalList>(|inner, _, input| {
        let labels: Labels = input.labels.iter().filter_map(|l| split_label(l)).map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let terminals = inner.terminals.list(&labels, input.all)?;
        Ok(TerminalListOut { terminals: terminals.iter().map(info).collect() })
    });

    router.bind_free::<TerminalRead>(|inner, _, input| {
        let read = inner.terminals.read(&input.terminal, input.lines.unwrap_or(DEFAULT_LINES))?;
        Ok(TerminalReadOut { address: input.terminal, text: read.text, complete: read.complete })
    });

    router.bind_free::<TerminalSend>(|inner, _, input| {
        let result = send_text(inner.terminals.as_ref(), &input.terminal, &input.text, &input.options)?;
        Ok(sent(&input.terminal, result.turn, result.status))
    });

    router.bind_free::<TerminalKeys>(|inner, _, input| {
        let keys: Vec<&str> = input.keys.iter().map(String::as_str).collect();
        let result = inner.terminals.keys(&input.terminal, &keys)?;
        Ok(sent(&input.terminal, result.turn, result.status))
    });
}
