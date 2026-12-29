use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::conversation::named_agent;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "terminals";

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
    /// With a session, the name of one of its terminals, such as a shell. Without one, a terminal address on the machine, as hc takes it: `t7`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// With a session, the agent whose terminal to use, by its name in the session (`claude`, `pi-2`): one of its agents that is not closed.
    /// Absent with no terminal: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    /// Given with terminal, they must be the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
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
        if self.session.is_none() && self.agent.is_some() {
            return Err(RpcError::new(ErrorKind::Invalid, "an agent is named in its session: give session too"));
        }
        named_agent(self.agent.as_deref(), self.terminal.as_deref())?;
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
    /// The terminal that was given to hc, as an address; None when no session or terminal was named, and for an hc command of a session that takes no terminal.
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
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Run any herdr-core hc command against a terminal, on the machine it lives on",
        guidance: "A pass-through with nothing added: the daemon of the machine runs `hc <args>` in its own core session and answers its exit code, stdout and stderr. \
                   With a session or terminal, that terminal's address goes right after the command name for send, keys, read, get, wait, interrupt, kill, rm, label, keep and put; other commands run as given. \
                   A path in the arguments (`put`) is a path on the machine hc runs on. Nothing is piped to hc's stdin. \
                   `read --lines` scrolls a full-screen program and holds its keyboard meanwhile: session.read and terminal.read never do.",
    };
    type In = TerminalHcIn;
    type Out = TerminalHcOut;
}
