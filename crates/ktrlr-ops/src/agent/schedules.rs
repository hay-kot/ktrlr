//! Schedules of agent workspaces: each fire starts a chat with the schedule's
//! prompt. A machine's scheduler runs the schedules of its own workspaces, so
//! every row and every target names its machine through the workspace id.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_kernel::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::workspaces::WorkspaceId;
use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "workspaces";

/// How many upcoming times a row lists.
pub const NEXT_TIMES: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleLast {
    /// When the newest fire was tried.
    pub at: Timestamp,
    /// `running` while the chat it started is active, `ended` after, `failed` when the fire could not start a chat.
    pub status: String,
    /// The chat the fire started, as the machine names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The `chat.schedule` run of the fire.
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
    /// Whether this machine's scheduler fires it: the machine switch and the workspace's own override.
    pub enabled_here: bool,
    /// The host name of the machine that owns the schedule: the one machine that fires it. Absent while no machine has taken it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Whether the machine that answered owns the schedule. A schedule fires only on its owner.
    #[serde(default)]
    pub owned_here: bool,
    /// Why it does not fire on this machine although it is not paused or disabled: its plugin is disabled here. Absent when it can fire.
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
                   enabled_here is false when the machine's agent_workspaces.schedules switch (or the workspace's override) is off: the schedule then never fires there. \
                   A schedule fires on one machine only, its owner, even when several machines share the workspace folder. owner is the owner's host name (absent until a machine has taken the schedule), owned_here says whether the answering machine is the owner.",
    };
    type In = ScheduleListIn;
    type Out = ScheduleListOut;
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

pub struct ScheduleOwn;

impl Op for ScheduleOwn {
    const SPEC: Spec = Spec {
        name: "schedule.own",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Make the machine that holds the workspace the owner of a schedule",
        guidance: "A schedule fires only on its owner. The first machine that sees a schedule takes it; this op moves the schedule to the machine that serves the workspace id, and the old owner stops firing it. \
                   Machines that share a workspace folder learn the new owner when the folder syncs, so the change can take a short while to reach them. Owning a schedule that this machine already owns changes nothing. \
                   The owner does not fire while the machine's agent_workspaces.schedules switch is off. Answer with the schedule as schedule.list shows it. Fails with kind not_found for a schedule the manifest does not have.",
    };
    type In = ScheduleRef;
    type Out = ScheduleListRow;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleRunOut {
    /// The chat the run started, as the machine names it.
    pub session: String,
    /// The `chat.schedule` run that records the fire.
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
                   Answer with the chat and the chat.schedule run. A second call in the same minute fails with kind conflict, so a double click starts one chat. \
                   It does not move the schedule's next due time.",
    };
    type In = ScheduleRef;
    type Out = ScheduleRunOut;
}
