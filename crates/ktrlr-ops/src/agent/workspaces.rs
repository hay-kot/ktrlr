//! Agent workspaces: folders with an `agent-workspace.yaml` that say which
//! agent command, MCP servers and skills a chat there gets. Each machine's
//! daemon reads its own workspace root, so every row names its machine.

use std::collections::BTreeMap;

use crate::invalid;
use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::LOCAL;
use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "workspaces";

/// The word between the machine and the key in a workspace id.
const KIND: &str = "workspace";

/// A workspace's address: `<machine>/workspace/<key>`. The key is
/// `<plugin>:<name>`, or for an external workspace the absolute path of its
/// folder. The key is everything after `workspace/`, so a path
/// keeps its slashes and the id splits back the same way (`box/workspace//srv/gtm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceId {
    pub machine: String,
    pub key: String,
}

impl WorkspaceId {
    pub fn new(machine: impl Into<String>, key: impl Into<String>) -> Self {
        WorkspaceId { machine: machine.into(), key: key.into() }
    }

    /// A bare key is not an address: a missing machine is an error, never an implicit `local`.
    pub fn parse(id: &str) -> Result<Self, RpcError> {
        let parsed = id.split_once('/').and_then(|(machine, rest)| {
            let key = rest.strip_prefix(KIND)?.strip_prefix('/')?;
            (!machine.is_empty() && !key.is_empty()).then(|| WorkspaceId::new(machine, key))
        });
        parsed.ok_or_else(|| invalid(format!("{id:?} is not a workspace id")).hint("a workspace id is <machine>/workspace/<key>, for example local/workspace/homelab; workspace.list shows them"))
    }

    pub fn is_local(&self) -> bool {
        self.machine == LOCAL
    }
}

impl std::fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{KIND}/{}", self.machine, self.key)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleRow {
    pub id: String,
    pub name: String,
    pub cron: String,
    /// What the chat a fire starts is asked to do.
    #[serde(default)]
    pub prompt: String,
    pub disabled: bool,
    /// What a fire that came due while nothing ran does: `run` or `skip`.
    pub on_missed: String,
    /// Its own tags (tag.edit kind schedule); its workspace's tags apply to it too on a Code page.
    #[serde(default)]
    pub tags: Vec<String>,
    /// This machine's switch for the schedule (plugin_job.set). A schedule fires only on the machines where it is on. Absent when the daemon does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    /// The schedule appeared on this machine by a sync or a hand edit and was never switched here, so it is off.
    #[serde(default)]
    pub new: bool,
    /// Why it does not fire on this machine although it is not paused or disabled: it is switched off here, or its plugin is disabled here. Absent when it can fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
}

/// A workspace's `agent` key: which agents may run its chats, and the arguments only one of them takes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceAgent {
    /// The agents the workspace works with, by driver name (claude, codex, pi). A chat with another agent does not start. Empty: any agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// `incompatible`: a chat whose agent runs inside a sandbox wrapper does not start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// Per agent, by driver name: the arguments only that agent takes, one per entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extras: BTreeMap<String, Vec<String>>,
}

impl WorkspaceAgent {
    fn check(&self) -> Result<(), RpcError> {
        if self.sandbox.as_deref().is_some_and(|sandbox| sandbox != "incompatible") {
            return Err(invalid("agent.sandbox is incompatible, or left out"));
        }
        Ok(())
    }
}

fn check_permission(permission: Option<&str>, may_clear: bool) -> Result<(), RpcError> {
    match permission {
        None | Some("ask" | "auto" | "full") => Ok(()),
        Some("") if may_clear => Ok(()),
        Some(other) => Err(invalid(format!("permission is ask, auto or full, not {other:?}"))),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceRow {
    /// `<machine>/workspace/<key>`.
    pub id: String,
    pub machine: String,
    /// `<plugin>:<name>` of a plugin's workspace, or the absolute path
    /// of an external workspace.
    pub key: String,
    pub name: String,
    /// Outside the root and read-only here: an external workspace, or the workspace at the top of a plugin's outside path.
    pub external: bool,
    /// The plugin whose folder holds it. Absent for the root's own workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// The workspace folder, on its machine.
    pub path: String,
    /// For a workspace of an installed plugin, whose folder is a read-only copy: the folder on that machine where its chats start and its
    /// generated and agent files go. It stays the same across updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_path: Option<String>,
    /// How much the workspace lets its agent do without asking: ask, auto or full. Absent: the agent's own setting on the machine decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
    /// What depends on the agent that runs a chat. The workspace never names the agent: the chat's machine picks it.
    #[serde(default)]
    pub agent: WorkspaceAgent,
    pub mcps: Vec<String>,
    /// The skill packages the workspace enables.
    pub skills: Vec<String>,
    pub schedules: Vec<ScheduleRow>,
    /// Why the workspace is broken or only partly usable.
    pub problems: Vec<String>,
    /// Chats in this workspace. Counted from the sessions table once chats exist.
    pub chats: u32,
    /// Its tags (tag.edit kind workspace). On a Code page they apply to its chats and schedules too.
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkspaceListIn {
    /// Only this machine's workspaces: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkspaceListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceListOut {
    /// Local workspaces first, then each linked machine's, each sorted by key. A workspace of another machine has a qualified id (`box/workspace/homelab`).
    pub workspaces: Vec<WorkspaceRow>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct WorkspaceList;

impl Op for WorkspaceList {
    const SPEC: Spec = Spec {
        name: "workspace.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List agent workspaces with their permission level, MCP servers, skills and schedules",
        guidance: "Answer with the workspaces of the plugins enabled on each machine (keyed <plugin>:<name>) and the external ones they list by path. \
                   A folder with a broken manifest is listed with problems that say why. \
                   The id is <machine>/workspace/<key>; give it to the other workspace ops. \
                   The list merges every linked machine. machines says how each answered: a machine that is offline answers from the hub's last copy with stale true and as_of. machine narrows the list to one machine.",
    };
    type In = WorkspaceListIn;
    type Out = WorkspaceListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkspaceRef {
    /// The workspace's id: <machine>/workspace/<key>, as workspace.list shows it.
    #[arg(index = 1)]
    pub workspace: String,
}

impl Validate for WorkspaceRef {
    fn validate(&self) -> Result<(), RpcError> {
        WorkspaceId::parse(&self.workspace).map(drop)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceDetail {
    #[serde(flatten)]
    pub row: WorkspaceRow,
    /// The workspace's context text, which becomes its AGENTS.md.
    pub context: String,
    /// MCP ids the workspace enables that this machine's catalogue does not have.
    pub missing_mcps: Vec<String>,
    /// Skill packages the workspace enables that this machine's skills.yml does not define.
    pub missing_packages: Vec<String>,
}

pub struct WorkspaceShow;

impl Op for WorkspaceShow {
    const SPEC: Spec = Spec {
        name: "workspace.show",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read one agent workspace with its context and what it names but the machine lacks",
        guidance: "Answer with the workspace as workspace.list shows it, plus its context and the MCP ids and skill packages it names that the machine cannot resolve. \
                   Nothing is written. A workspace with a broken manifest answers with problems that say why, and empty lists.",
    };
    type In = WorkspaceRef;
    type Out = WorkspaceDetail;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkspaceLibraryIn {
    /// The machine whose library to read. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for WorkspaceLibraryIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LibraryMcp {
    pub id: String,
    /// `stdio`, `http` or `sse`.
    pub transport: String,
    /// Built into ktrlr, not from the root's mcps.yaml.
    pub shipped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LibraryPackage {
    pub name: String,
    /// The skills the package selects.
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceLibraryOut {
    pub machine: String,
    pub mcps: Vec<LibraryMcp>,
    pub packages: Vec<LibraryPackage>,
    /// The permission levels a workspace can ask for, most careful first.
    pub permissions: Vec<String>,
    /// The agents this machine has a driver for, which `agent.requires` and `agent.extras` name.
    pub agents: Vec<String>,
}

pub struct WorkspaceLibrary;

impl Op for WorkspaceLibrary {
    const SPEC: Spec = Spec {
        name: "workspace.library",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the MCP servers, skill packages, permission levels and agents a workspace can use on a machine",
        guidance: "Answer with the options of that machine's workspace root: the MCP servers from the shipped catalogue and its mcps.yaml, the skill packages of its skills.yml with the skills each selects, the permission levels, and the agents it has a driver for. \
                   A workspace's mcps and skills name entries of this list.",
    };
    type In = WorkspaceLibraryIn;
    type Out = WorkspaceLibraryOut;
}

/// One schedule of a workspace, as the manifest writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleIn {
    /// Lowercase letters, digits and hyphens. Unique in the workspace.
    pub id: String,
    /// Shown instead of the id. Default: the id.
    #[serde(default)]
    pub name: String,
    /// Five-field cron, for example `0 8 * * *`.
    pub cron: String,
    /// What the agent starts with when the schedule fires.
    pub prompt: String,
    #[serde(default)]
    pub disabled: bool,
    /// What a fire that came due while nothing ran does: `run` (default) or `skip`.
    #[serde(default)]
    pub on_missed: Option<String>,
}

fn check_schedules(schedules: &[ScheduleIn]) -> Result<(), RpcError> {
    for schedule in schedules {
        if !matches!(schedule.on_missed.as_deref(), None | Some("run" | "skip")) {
            return Err(invalid(format!("schedule {:?}: on_missed is run or skip", schedule.id)));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkspaceCreateIn {
    /// The machine that gets the workspace. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The folder name under the plugin's `workspaces/` folder. One plain name: no slash, no leading dot.
    #[arg(index = 1)]
    pub dir: String,
    /// The plugin to make it in: one of the machine's own plugins (`plugin.list`). The folder is `<plugin folder>/workspaces/<dir>` and the key `<plugin>:<dir>`. Required: without it the call fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub plugin: Option<String>,
    /// The name to show.
    #[arg(long)]
    pub name: String,
    /// How much the agent may do without asking: ask, auto or full. Left out, the agent's own setting on the machine decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub permission: Option<String>,
    /// What depends on the agent: requires, sandbox and extras, as JSON input only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub agent: Option<WorkspaceAgent>,
    /// MCP server ids from workspace.library. Repeat the flag for several.
    #[serde(default)]
    #[arg(long = "mcp", value_name = "ID")]
    pub mcps: Vec<String>,
    /// Skill package names from workspace.library. Repeat the flag for several.
    #[serde(default)]
    #[arg(long = "skill", value_name = "PACKAGE")]
    pub skills: Vec<String>,
    /// The standing prose for the agent, which becomes part of its AGENTS.gen.md.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub context: Option<String>,
    /// Schedules, as JSON input only.
    #[serde(default)]
    #[arg(skip)]
    pub schedules: Vec<ScheduleIn>,
}

impl Validate for WorkspaceCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        if self.dir.trim().is_empty() {
            return Err(invalid("give the folder name"));
        }
        check_permission(self.permission.as_deref(), false)?;
        self.agent.as_ref().map_or(Ok(()), WorkspaceAgent::check)?;
        check_schedules(&self.schedules)
    }
}

pub struct WorkspaceCreate;

impl Op for WorkspaceCreate {
    const SPEC: Spec = Spec {
        name: "workspace.create",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Create an agent workspace on a machine",
        guidance: "Make the folder dir in the workspaces/ folder of plugin, one of that machine's own plugins, write its agent-workspace.yaml (version 7) and an AGENTS.md that holds the name, then generate its agent files. \
                   Fails with kind invalid, and writes nothing, when the folder exists, when dir is not one plain name, when plugin is missing, does not load or is not in the machine's own collection, or when the manifest is invalid (the permission level, a schedule). The message names the problem. \
                   Answer with the workspace as workspace.list shows it.",
    };
    type In = WorkspaceCreateIn;
    type Out = WorkspaceRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkspaceUpdateIn {
    /// The workspace's id: <machine>/workspace/<key>, as workspace.list shows it.
    #[arg(index = 1)]
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// ask, auto or full. An empty text clears it, so the agent's own setting decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub permission: Option<String>,
    /// Replaces the whole agent key (requires, sandbox, extras), as JSON input only. An empty object clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub agent: Option<WorkspaceAgent>,
    /// Replaces the MCP server ids. An empty list clears them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "mcp", value_name = "ID")]
    pub mcps: Option<Vec<String>>,
    /// Replaces the skill packages. An empty list clears them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "skill", value_name = "PACKAGE")]
    pub skills: Option<Vec<String>>,
    /// Replaces the context. An empty text clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub context: Option<String>,
    /// Replaces the schedules, as JSON input only. An empty list clears them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub schedules: Option<Vec<ScheduleIn>>,
}

impl Validate for WorkspaceUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        WorkspaceId::parse(&self.workspace)?;
        if self.name.is_none() && self.permission.is_none() && self.agent.is_none() && self.mcps.is_none() && self.skills.is_none() && self.context.is_none() && self.schedules.is_none() {
            return Err(invalid("give a field to change: name, permission, agent, mcp, skill, context or schedules"));
        }
        check_permission(self.permission.as_deref(), true)?;
        self.agent.as_ref().map_or(Ok(()), WorkspaceAgent::check)?;
        check_schedules(self.schedules.as_deref().unwrap_or_default())
    }
}

pub struct WorkspaceUpdate;

impl Op for WorkspaceUpdate {
    const SPEC: Spec = Spec {
        name: "workspace.update",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Change an agent workspace's manifest",
        guidance: "Replace the fields given in the workspace's agent-workspace.yaml and keep every key this build does not know. A list field given replaces the whole list. \
                   An external workspace is read-only here: the call fails with kind invalid. So does a manifest the change would make invalid, and a workspace whose manifest is broken now (fix the file first). \
                   The folder cannot move: dir is not a field. Answer with the workspace as workspace.list shows it.",
    };
    type In = WorkspaceUpdateIn;
    type Out = WorkspaceRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkspaceDeleteIn {
    /// The workspace's id: <machine>/workspace/<key>, as workspace.list shows it.
    #[arg(index = 1)]
    pub workspace: String,
    /// Required. Without it the call fails and says what would be deleted.
    #[serde(default)]
    #[arg(long)]
    pub confirmed: bool,
}

impl Validate for WorkspaceDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        WorkspaceId::parse(&self.workspace).map(drop)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceDeleteOut {
    pub id: String,
    pub machine: String,
    /// Chats of the workspace that were stopped and deleted.
    pub chats_deleted: u32,
    /// The folder went to the machine's Trash. False for an external workspace: its folder stays.
    pub trashed: bool,
}

pub struct WorkspaceDelete;

impl Op for WorkspaceDelete {
    const SPEC: Spec = Spec {
        name: "workspace.delete",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Delete an agent workspace and its chats",
        guidance: "Needs confirmed true. Without it the call fails with kind invalid and says what it would do: the folder goes to the Trash of the machine, and N chats are deleted. \
                   With it, stop and delete the workspace's chats, then move the folder to the Trash of the machine. \
                   The workspace at the top of a plugin's outside path is only removed from the collection index, with its plugin entry: its folder is never touched.",
    };
    type In = WorkspaceDeleteIn;
    type Out = WorkspaceDeleteOut;
}

#[cfg(test)]
mod tests {
    use ktrlr_proto::ErrorKind;

    use super::*;

    #[test]
    fn an_id_splits_at_the_first_two_slashes_so_an_external_path_round_trips() {
        for (id, machine, key) in [("local/workspace/homelab", "local", "homelab"), ("box/workspace//srv/gtm", "box", "/srv/gtm")] {
            let parsed = WorkspaceId::parse(id).unwrap();
            assert_eq!((parsed.machine.as_str(), parsed.key.as_str()), (machine, key));
            assert_eq!(parsed.to_string(), id);
        }
    }

    #[test]
    fn a_bare_key_or_a_wrong_kind_is_invalid() {
        for id in ["homelab", "local/homelab", "local/session/x", "/workspace/x", "local/workspace/", "local/workspaces/x"] {
            assert_eq!(WorkspaceId::parse(id).unwrap_err().kind(), ErrorKind::Invalid, "{id}");
        }
    }
}
