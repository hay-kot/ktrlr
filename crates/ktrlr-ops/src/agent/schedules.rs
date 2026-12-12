//! Schedules of agent workspaces: each fire starts a chat with the schedule's
//! prompt. A machine's scheduler runs the schedules of its own workspaces, so
//! every row and every target names its machine through the workspace id.

use clap::Args;
use ktrlr_kernel::Timestamp;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::workspaces::WorkspaceId;
use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "workspaces";

pub use ktrlr_kernel::cron::NEXT_TIMES;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleLast {
    /// When the newest fire was tried.
    pub at: Timestamp,
    /// `running` while the chat it started is active, `ended` after, `failed` when the fire could not start a chat.
    pub status: String,
    /// The chat the fire started, as the machine names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The `unattended.start` run of the fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Why a fire failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleListRow {
    /// The workspace's id: `<machine>/workspace/<key>`.
    pub workspace: String,
    pub machine: String,
    pub id: String,
    pub name: String,
    pub cron: String,
    /// Paused here with schedule.pause. A schedule that is `disabled` in its manifest never fires, paused or not.
    pub paused: bool,
    pub disabled: bool,
    /// What a fire that came due while the daemon was down does: `run` or `skip`.
    pub on_missed: String,
    /// The schedule's job id: `schedule:<workspace key>#<schedule id>`, as plugin_job.list and plugin_job.set name it.
    pub job: String,
    /// This machine's switch for the schedule (plugin_job.set). A schedule fires only on the machines where it is on.
    pub on: bool,
    /// The schedule appeared on this machine by a sync or a hand edit and was never switched here, so it is off.
    #[serde(default)]
    pub new: bool,
    /// Why it does not fire on this machine although it is not paused or disabled: it is switched off here, or its plugin is disabled here. Absent when it can fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
    /// The next times it comes due, in this machine's time zone, at most three. Empty for a `disabled` schedule.
    pub next: Vec<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<ScheduleLast>,
    /// Its own tags (tag.edit kind schedule). On a Code page its workspace's tags apply to it too.
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct ScheduleListIn {
    /// Only this machine's schedules: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for ScheduleListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleListOut {
    /// Local schedules first, then each linked machine's. A machine that is offline has no rows here: schedules are not cached, and `machines` says it did not answer.
    pub schedules: Vec<ScheduleListRow>,
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct ScheduleList;

impl Op for ScheduleList {
    const SPEC: Spec = Spec {
        name: "schedule.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the schedules of agent workspaces with their next times and last fire",
        guidance: "Answer with every schedule of the workspaces of each machine, merged across the linked machines. \
                   next holds the next three times the schedule comes due on that machine, last the newest fire its scheduler tried. \
                   Each machine has its own switch per schedule (on, set with plugin_job.set), so a workspace folder that several machines share fires each schedule only where it is on. \
                   new marks a schedule that appeared by a sync or a hand edit and is off until someone switches it on; stopped says why it does not fire.",
    };
    type In = ScheduleListIn;
    type Out = ScheduleListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SchedulePreviewIn {
    /// The machine whose clock and time zone the times follow: local, or a machine's name from machine.list. Default: local.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// A five-field cron expression or an alias such as @daily, as a workspace manifest's schedule takes it.
    #[arg(long)]
    pub cron: String,
}

impl Validate for SchedulePreviewIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SchedulePreviewOut {
    /// The next times the expression comes due on the machine, at most three. Empty when it does not parse.
    pub next: Vec<Timestamp>,
    /// Why the expression does not parse, as the scheduler would refuse it. Absent when it parses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct SchedulePreview;

impl Op for SchedulePreview {
    const SPEC: Spec = Spec {
        name: "schedule.preview",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Check a cron expression and list when it would come due on a machine",
        guidance: "Parses the expression as the scheduler does and answers the next three times it comes due on the machine, in that machine's time zone. \
                   An expression that does not parse answers no times and an error that says why, so an editor can show it next to the field. Saves nothing.",
    };
    type In = SchedulePreviewIn;
    type Out = SchedulePreviewOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ScheduleRef {
    /// The workspace's id: <machine>/workspace/<key>, as workspace.list shows it.
    #[arg(long)]
    pub workspace: String,
    /// The schedule's id in the workspace's manifest.
    #[arg(long)]
    pub schedule: String,
}

impl Validate for ScheduleRef {
    fn validate(&self) -> Result<(), RpcError> {
        WorkspaceId::parse(&self.workspace)?;
        if self.schedule.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the schedule's id"));
        }
        Ok(())
    }
}

pub struct SchedulePause;

impl Op for SchedulePause {
    const SPEC: Spec = Spec {
        name: "schedule.pause",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Pause a schedule on the machine that holds its workspace",
        guidance: "A paused schedule does not fire. Times that come due while it is paused are dropped, not made up when it resumes. schedule.run still works. \
                   The pause is this machine's own state, not part of the manifest, so the same workspace on another machine keeps firing. Answer with the schedule as schedule.list shows it. \
                   Pausing a paused schedule changes nothing. Fails with kind not_found for a schedule the manifest does not have.",
    };
    type In = ScheduleRef;
    type Out = ScheduleListRow;
}

pub struct ScheduleResume;

impl Op for ScheduleResume {
    const SPEC: Spec = Spec {
        name: "schedule.resume",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Resume a paused schedule",
        guidance: "The schedule fires again at its next due time. Times that came due while it was paused are not made up. Answer with the schedule as schedule.list shows it. Resuming a schedule that is not paused changes nothing.",
    };
    type In = ScheduleRef;
    type Out = ScheduleListRow;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleRunOut {
    /// The chat the run started, as the machine names it.
    pub session: String,
    /// The `unattended.start` run that records the fire.
    pub run_id: String,
}

pub struct ScheduleRun;

impl Op for ScheduleRun {
    const SPEC: Spec = Spec {
        name: "schedule.run",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Run a schedule now: start its chat with its prompt",
        guidance: "Starts the schedule's chat at once on the machine that holds the workspace, whether the schedule is paused, disabled in its manifest, switched off on the machine, or has a chat that is still active. \
                   Answer with the chat and the unattended.start run. A second call in the same minute fails with kind conflict, so a double click starts one chat. \
                   It does not move the schedule's next due time.",
    };
    type In = ScheduleRef;
    type Out = ScheduleRunOut;
}
