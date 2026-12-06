//! Runs: background work the daemon does, with steps and a line log. Any
//! client that starts or watches such work wants these, so they are core ops.

use clap::{Args, ValueEnum};
use ktrlr_proto::{ErrorKind, RpcError};
use runs::{LogLine, Run, RunDetail, Status};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "runs";

pub const DEFAULT_LIST_LIMIT: usize = 50;
pub const MAX_LIST_LIMIT: usize = 500;
pub const DEFAULT_LOG_LIMIT: usize = 1000;
pub const MAX_LOG_LIMIT: usize = 10_000;

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl StatusFilter {
    pub fn status(self) -> Status {
        match self {
            StatusFilter::Queued => Status::Queued,
            StatusFilter::Running => Status::Running,
            StatusFilter::Succeeded => Status::Succeeded,
            StatusFilter::Failed => Status::Failed,
            StatusFilter::Cancelled => Status::Cancelled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RunListIn {
    /// Only runs linked to this session id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// Only runs started by this `session.batch` run: the creates of one `session.create` list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub batch: Option<String>,
    /// Only runs of this kind: `command`, `session.create`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub status: Option<StatusFilter>,
    /// Only runs on this machine. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The most runs to return. Default: 50. At most 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
}

impl Validate for RunListIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_limit(self.limit, MAX_LIST_LIMIT)
    }
}

fn check_limit(limit: Option<usize>, max: usize) -> Result<(), RpcError> {
    match limit {
        Some(n) if n == 0 || n > max => Err(invalid(format!("limit is between 1 and {max}"))),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RunListOut {
    /// Newest first, across machines. Every id names its machine: `local/r-77aa` here, `box/r-77aa` on another machine.
    pub runs: Vec<Run>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct RunList;

impl Op for RunList {
    const SPEC: Spec = Spec {
        name: "run.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List runs, newest first",
        guidance: "A run is one piece of background work the daemon does, such as a command or a session checkout. \
                   The daemon keeps the newest 200 finished runs. session, batch, kind, status and machine narrow the list. \
                   Every linked machine answers; machines says which did, and a machine that is offline lists from the daemon's copy of its runs, marked stale.",
    };
    type In = RunListIn;
    type Out = RunListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RunShowIn {
    /// The run's id. A run of another machine has a machine part: `box/r-77aa`.
    #[arg(index = 1)]
    pub run: String,
}

impl Validate for RunShowIn {}

pub struct RunShow;

impl Op for RunShow {
    const SPEC: Spec = Spec {
        name: "run.show",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Show a run with its steps",
        guidance: "Answer with the run and its steps in order. Each step has its command, working folder, status and exit code. \
                   The log is read with run.logs.",
    };
    type In = RunShowIn;
    type Out = RunDetail;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RunLogsIn {
    /// The run's id.
    #[arg(index = 1)]
    pub run: String,
    /// Only lines with an id above this one: the `next` of the last call. Default: from the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub after: Option<i64>,
    /// The most lines to return. Default: 1000. At most 10000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
}

impl Validate for RunLogsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.after.is_some_and(|a| a < 0) {
            return Err(invalid("after is a line id, 0 or more"));
        }
        check_limit(self.limit, MAX_LOG_LIMIT)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RunLogsOut {
    /// In the order they were written. Each has a step, a stream and an id.
    pub lines: Vec<LogLine>,
    /// Pass it as `after` to read on: the last line's id, or `after` itself when there is none.
    pub next: i64,
    /// The run has ended and no line follows these. Nothing more will come.
    pub finished: bool,
}

pub struct RunLogs;

impl Op for RunLogs {
    const SPEC: Spec = Spec {
        name: "run.logs",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read a run's log lines",
        guidance: "Answer with the lines after `after`, oldest first. To follow a run, call again with `after` set to `next` until finished is true. \
                   The CLI does this with --follow. The outcome of each step is the last line of that step, written before the run's status changes.",
    };
    type In = RunLogsIn;
    type Out = RunLogsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RunOut {
    pub run: Run,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RunCancelIn {
    /// The run's id.
    #[arg(index = 1)]
    pub run: String,
}

impl Validate for RunCancelIn {}

pub struct RunCancel;

impl Op for RunCancel {
    const SPEC: Spec = Spec {
        name: "run.cancel",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Cancel a run that has not ended",
        guidance: "Stop the process group of the step that runs. The call answers at once with the run as it is; \
                   its status becomes cancelled within seconds. A run that has ended is a conflict.",
    };
    type In = RunCancelIn;
    type Out = RunOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RunRetryIn {
    /// The id of a run that has ended.
    #[arg(index = 1)]
    pub run: String,
}

impl Validate for RunRetryIn {}

pub struct RunRetry;

impl Op for RunRetry {
    const SPEC: Spec = Spec {
        name: "run.retry",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Start a run again",
        guidance: "Make a new run that repeats a run that has ended, linked to it by links.retry_of. The old run stays as it was. \
                   A run of a kind that nothing can start again is invalid; a run that has not ended is a conflict.",
    };
    type In = RunRetryIn;
    type Out = RunOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RunExecIn {
    /// The run's title. Default: the command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub title: Option<String>,
    /// The folder to run in. Default: the daemon's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub cwd: Option<String>,
    /// The machine to run on. Default: local, the daemon's own machine. `cwd` is a folder on that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The program and its arguments. It runs directly, not through a shell: use `sh -c '...'` for pipes.
    #[arg(index = 1, required = true, num_args = 1.., trailing_var_arg = true, allow_hyphen_values = true)]
    pub argv: Vec<String>,
}

impl Validate for RunExecIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.argv.first().is_none_or(|program| program.trim().is_empty()) {
            return Err(invalid("give the program to run"));
        }
        if self.cwd.as_deref().is_some_and(|c| c.trim().is_empty()) {
            return Err(invalid("cwd cannot be empty"));
        }
        if self.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(invalid("title cannot be empty"));
        }
        Ok(())
    }
}

pub struct RunExec;

impl Op for RunExec {
    const SPEC: Spec = Spec {
        name: "run.exec",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Run a command in the background",
        guidance: "Start argv as a `command` run and answer at once. The run's one step captures stdout and stderr line by line; \
                   read them with run.logs. A non-zero exit fails the run. run.retry runs the same argv in the same folder again.",
    };
    type In = RunExecIn;
    type Out = RunOut;
}
