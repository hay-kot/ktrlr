use clap::Args;
use ktrlr_tasks::{Item, StatusFilter};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::core::tasks::{TOOLSET, is_false};
use crate::{Effect, Layer, Op, Spec, Validate};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskListIn {
    /// Only this machine's items: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only the items of this epic. An epic of another machine is named with its machine (`box/t-1a2b`) and narrows the list to that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub epic_id: Option<String>,
    /// Only items in this status, or all. Default: open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub status: Option<StatusFilter>,
    /// Only items assigned to this session. A session of another machine is named with its machine (`box/s-1a2b`) and narrows the list to that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session_id: Option<String>,
    /// Only items of this repository, as owner/repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub repo: Option<String>,
    /// Only items carrying every given tag. Repeat for more. Tags compare case-insensitively.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "tag")]
    pub tags: Vec<String>,
    /// List archived items too. The list leaves them out by default.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub archived: bool,
}

impl Validate for TaskListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskListOut {
    /// Local items first, then each linked machine's. Each carries its machine, and every id names it: `local/t-1a2b` here, `box/t-1a2b` on another machine.
    pub tasks: Vec<Item>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct TaskList;

impl Op for TaskList {
    const SPEC: Spec = Spec {
        name: "task.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List tasks and epics",
        guidance: "List items, open ones by default. \
                   repo, session_id, epic_id, status and tag narrow the list together. \
                   Archived items (archived_at set) are left out unless archived is true. \
                   An empty list means nothing matched. \
                   The list merges every linked machine: each item names its machine, and its id starts with the machine's name (local/t-1a2b here, box/t-1a2b on another machine); give that id to the other task ops, where a bare id also means this machine. \
                   machines says how each machine answered. A machine that is offline answers from the hub's last copy of its tasks with stale true and as_of; a machine that cannot answer has an error. machine narrows the list to one machine.",
    };
    type In = TaskListIn;
    type Out = TaskListOut;
}
