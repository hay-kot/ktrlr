//! Terminals through herdr-core: list, read, type into. Any client that drives
//! programs in terminals wants these, coding agent or not, so they are core ops.
//! The daemon passes them to the core on its machine.

use std::collections::BTreeMap;

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tasks::is_false;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "terminals";

/// `key=value` as a pair; None when there is no `=` or no key.
pub fn split_label(text: &str) -> Option<(&str, &str)> {
    text.split_once('=').filter(|(key, _)| !key.is_empty())
}

/// What a program reported about itself (OSC 7501), as it sent it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalReport {
    /// idle, working, blocked, done or error; other words pass through.
    pub state: String,
    pub app: Option<String>,
    pub kind: Option<String>,
    pub msg: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalInfo {
    /// What the other terminal ops take: `t7`, or `box/t7` on another machine.
    pub address: String,
    /// The machine its core runs on: `local` for this one, `box` for `box/t7`.
    pub machine: String,
    /// live, or exited for a kept terminal whose program ended.
    pub state: String,
    pub cwd: String,
    pub argv: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub report: Option<TerminalReport>,
    /// Rises each time the program stops working.
    pub turn: u64,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TerminalListIn {
    /// Only terminals with this label, as key=value. Repeat for more; all must match.
    #[serde(rename = "label", default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "label", value_name = "KEY=VALUE")]
    pub labels: Vec<String>,
    /// Include terminals whose program ended but that are kept.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub all: bool,
}

impl Validate for TerminalListIn {
    fn validate(&self) -> Result<(), RpcError> {
        match self.labels.iter().find(|l| split_label(l).is_none()) {
            Some(bad) => Err(RpcError::new(ErrorKind::Invalid, format!("label {bad:?} is not key=value"))),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminalListOut {
    pub terminals: Vec<TerminalInfo>,
}

pub struct TerminalList;

impl Op for TerminalList {
    const SPEC: Spec = Spec {
        name: "terminal.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the terminals of this machine's core",
        guidance: "Answer with the live terminals, each with its labels and the status its program reports. \
                   label narrows the list to terminals carrying every given key=value.",
    };
    type In = TerminalListIn;
    type Out = TerminalListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TerminalReadIn {
    /// The terminal's address.
    #[arg(index = 1)]
    pub terminal: String,
    /// Lines of history above the screen. Default: 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub lines: Option<usize>,
}

impl Validate for TerminalReadIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminalReadOut {
    pub address: String,
    /// The screen and the history above it, as plain text.
    pub text: String,
    /// False when the core could not give everything asked for.
    pub complete: bool,
}

pub struct TerminalRead;

impl Op for TerminalRead {
    const SPEC: Spec = Spec {
        name: "terminal.read",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read a terminal's screen and recent history as text",
        guidance: "Answer with the visible screen plus lines of history above it.",
    };
    type In = TerminalReadIn;
    type Out = TerminalReadOut;
}

/// How `terminal.send` and `session.send` type text: shared so both read the same.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct SendText {
    /// Type only when the program's status is exactly this, as herdr-core checks it with the send: idle or working.
    #[serde(rename = "if", default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "if", value_name = "STATUS")]
    pub only_if: Option<String>,
    /// Type even when the program reports blocked.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub force: bool,
    /// Wait until the program finishes the turn the text starts, up to timeout.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub wait: bool,
    /// Seconds to wait with wait. Default: 180.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub timeout: Option<f64>,
}

impl SendText {
    pub fn check(&self) -> Result<(), RpcError> {
        if self.only_if.as_deref().is_some_and(|s| !matches!(s, "idle" | "working")) {
            return Err(RpcError::new(ErrorKind::Invalid, "if is idle or working"));
        }
        if self.timeout.is_some_and(|t| !(0.0..=86_400.0).contains(&t)) {
            return Err(RpcError::new(ErrorKind::Invalid, "timeout is between 0 and 86400 seconds"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TerminalSendIn {
    /// The terminal's address.
    #[arg(index = 1)]
    pub terminal: String,
    /// The text, as one argument: quote it. It is pasted, then enter is pressed.
    #[arg(index = 2)]
    pub text: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub options: SendText,
}

impl Validate for TerminalSendIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.options.check()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SentOut {
    pub address: String,
    /// The terminal's turn after the input.
    pub turn: u64,
    /// The program's status word after the input, or at the end of the wait.
    pub status: Option<String>,
}

pub struct TerminalSend;

impl Op for TerminalSend {
    const SPEC: Spec = Spec {
        name: "terminal.send",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Type text into a terminal and press enter",
        guidance: "Paste the text and press enter. A program that reports blocked gets nothing unless force is set: \
                   it is waiting on a person. A person's unsent draft in the box holds the text until they send or clear it. if (idle or working) types only when the status matches; else the call is a conflict and nothing is typed. \
                   wait holds the answer until the turn the text starts has ended.",
    };
    type In = TerminalSendIn;
    type Out = SentOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TerminalKeysIn {
    /// The terminal's address.
    #[arg(index = 1)]
    pub terminal: String,
    /// Keys to press in order, in herdr-core's names: enter, esc, tab, up, ctrl+c, alt+x, f5, a, ...
    #[arg(index = 2, required = true, num_args = 1..)]
    pub keys: Vec<String>,
}

impl Validate for TerminalKeysIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.keys.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give at least one key"));
        }
        Ok(())
    }
}

pub struct TerminalKeys;

impl Op for TerminalKeys {
    const SPEC: Spec = Spec {
        name: "terminal.keys",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Press keys in a terminal",
        guidance: "Press the keys in order, for example escape to interrupt an agent or up and enter to pick a menu item.",
    };
    type In = TerminalKeysIn;
    type Out = SentOut;
}

/// The `hc` commands whose first argument is a terminal. `terminal.hc` puts the resolved terminal right after the command.
pub const TERMINAL_COMMANDS: &[&str] = &["send", "keys", "read", "get", "wait", "interrupt", "kill", "rm", "label", "keep", "put"];

/// The longest `terminal.hc` may run, in seconds.
pub const HC_TIMEOUT_MAX_S: f64 = 86_400.0;
/// How long `terminal.hc` lets `hc` run when it gives no timeout, in seconds.
pub const HC_TIMEOUT_DEFAULT_S: f64 = 180.0;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TerminalHcIn {
    /// A session: hc runs on the machine the session lives on, with the session's terminal filled in. Give this or machine, not both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// With a session, the terminal's name in it (default: its agent). Without one, a terminal address on the machine, as hc takes it: `t7`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The machine to run hc on. Default: local, the daemon's own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Seconds hc may run before it is killed. Default: 180.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub timeout: Option<f64>,
    /// What to give hc, as hc takes it: `read`, `send "text"`, `wait --output done`. The terminal goes after the command name.
    #[arg(index = 1, required = true, num_args = 1.., trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<String>,
}

impl Validate for TerminalHcIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.args.iter().all(|a| a.starts_with('-')) {
            return Err(RpcError::new(ErrorKind::Invalid, "give the hc command to run"));
        }
        if self.session.is_some() && self.machine.is_some() {
            return Err(RpcError::new(ErrorKind::Invalid, "a session names its machine: give session or machine, not both"));
        }
        if self.session.is_none() && self.terminal.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "terminal cannot be empty"));
        }
        if self.timeout.is_some_and(|t| !(t > 0.0 && t <= HC_TIMEOUT_MAX_S)) {
            return Err(RpcError::new(ErrorKind::Invalid, "timeout is above 0 and at most 86400 seconds"));
        }
        Ok(())
    }
}

/// What `hc` printed and how it ended: a non-zero `code` is hc's own answer, not an error of the op.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminalHcOut {
    /// The machine hc ran on.
    pub machine: String,
    /// The terminal that was given to hc, as an address; None when no session or terminal was named.
    pub terminal: Option<String>,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub struct TerminalHc;

impl Op for TerminalHc {
    const SPEC: Spec = Spec {
        name: "terminal.hc",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Run any herdr-core hc command against a terminal, on the machine it lives on",
        guidance: "A pass-through with nothing added: the daemon of the machine runs `hc <args>` in its own core session and answers its exit code, stdout and stderr. \
                   With a session or terminal, that terminal's address goes right after the command name for send, keys, read, get, wait, interrupt, kill, rm, label, keep and put; other commands run as given. \
                   A path in the arguments (`put`) is a path on the machine hc runs on. Nothing is piped to hc's stdin.",
    };
    type In = TerminalHcIn;
    type Out = TerminalHcOut;
}
