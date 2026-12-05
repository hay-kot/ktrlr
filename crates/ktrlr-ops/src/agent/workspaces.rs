//! Agent workspaces: folders with an `agent-workspace.yaml` that say which
//! agent command, MCP servers and skills a chat there gets. Each machine's
//! daemon reads its own workspace root, so every row names its machine.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::core::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "workspaces";

/// The word between the machine and the key in a workspace id.
const KIND: &str = "workspace";

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// A workspace's address: `<machine>/workspace/<key>`. The key is the folder
/// name under the machine's root, or for an external workspace the absolute
/// path of its folder. The key is everything after `workspace/`, so a path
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
    pub disabled: bool,
    /// What a fire that came due while nothing ran does: `run` or `skip`.
    pub on_missed: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceRow {
    /// `<machine>/workspace/<key>`.
    pub id: String,
    pub machine: String,
    /// The folder name under the root, or the absolute path of an external workspace.
    pub key: String,
    pub name: String,
    /// Registered from outside the root: its manifest is read-only here.
    pub external: bool,
    /// The workspace folder, on its machine.
    pub path: String,
    /// The agent command template. An external workspace shows this machine's override when daemon.json sets one.
    pub command: String,
    pub mcps: Vec<String>,
    /// The skill packages the workspace enables.
    pub skills: Vec<String>,
    pub schedules: Vec<ScheduleRow>,
    /// Why the workspace is broken or only partly usable.
    pub problems: Vec<String>,
    /// Chats in this workspace. Counted from the sessions table once chats exist.
    pub chats: u32,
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
        summary: "List agent workspaces with their command, MCP servers, skills and schedules",
        guidance: "Answer with the workspaces under each machine's agent_workspaces root (daemon.json), plus the external folders its external-workspaces.yml registers. \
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

fn local() -> String {
    LOCAL.to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkspaceLibraryIn {
    /// The machine whose library to read. Default: local, the daemon's own machine.
    #[serde(default = "local")]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LibraryPreset {
    pub id: String,
    pub label: String,
    /// The agent command template the preset copies into a manifest.
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceLibraryOut {
    pub machine: String,
    pub mcps: Vec<LibraryMcp>,
    pub packages: Vec<LibraryPackage>,
    pub presets: Vec<LibraryPreset>,
}

pub struct WorkspaceLibrary;

impl Op for WorkspaceLibrary {
    const SPEC: Spec = Spec {
        name: "workspace.library",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the MCP servers, skill packages and command presets a workspace can use on a machine",
        guidance: "Answer with the options of that machine's workspace root: the MCP servers from the shipped catalogue and its mcps.yaml, the skill packages of its skills.yml with the skills each selects, and the command presets. \
                   A workspace's mcps and skills name entries of this list.",
    };
    type In = WorkspaceLibraryIn;
    type Out = WorkspaceLibraryOut;
}

#[cfg(test)]
mod tests {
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
