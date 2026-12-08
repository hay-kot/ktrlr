//! Pieces: the workflows and agent workspaces a machine runs. A piece's id keys its state in several stores, so changing the id is
//! one op that moves all of it: `plugin move`, the external-workspace migration and the workflow editor's rename build on it.

use clap::{Args, ValueEnum};
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "pieces";

fn local() -> String {
    ktrlr_kernel::LOCAL_MACHINE.to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PieceKind {
    /// A workflow file, `workflows/<id>.yaml`.
    Workflow,
    /// An agent workspace folder in the workspace root, `<root>/<key>`.
    Workspace,
}

impl PieceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PieceKind::Workflow => "workflow",
            PieceKind::Workspace => "workspace",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PieceRenameIn {
    /// The machine that holds the piece. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = ktrlr_kernel::LOCAL_MACHINE)]
    pub machine: String,
    /// What the piece is.
    #[arg(index = 1, value_enum)]
    pub kind: PieceKind,
    /// The piece's id now: a workflow id or a workspace key, on that machine.
    #[arg(index = 2)]
    pub from: String,
    /// The new id.
    #[arg(index = 3)]
    pub to: String,
}

impl Validate for PieceRenameIn {
    fn validate(&self) -> Result<(), RpcError> {
        let invalid = |message: &str| Err(RpcError::new(ErrorKind::Invalid, message.to_owned()));
        if self.machine.trim().is_empty() {
            return invalid("give the machine's name");
        }
        if self.from.trim().is_empty() || self.to.trim().is_empty() {
            return invalid("give the piece's id and its new id");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PieceRenameOut {
    pub machine: String,
    pub kind: PieceKind,
    pub from: String,
    pub to: String,
    /// The folder on that machine that holds the copies of its databases taken before the rename.
    pub backup: String,
}

pub struct PieceRename;

impl Op for PieceRename {
    const SPEC: Spec = Spec {
        name: "piece.rename",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Change the id of a workflow or an agent workspace and move all of its state",
        guidance: "Renames the workflow file or the workspace folder and moves everything its id keys: inbox items, unread marks, memberships, \
                   script kv and node state, tags, schedule state, chats, `workspace/<key>` memories and the `workspaces/<key>` Drive project. \
                   Copies inbox.db, sessions.db and memories.db to a backup folder first and answers it. \
                   Refused while a workflow has active sessions on any machine its start nodes use, and while a workspace has chats that \
                   could be resumed (active or stopped): the error names them. External workspaces are keyed by their path and cannot be renamed. \
                   To change only the title people see, use workflow.rename or workspace.update.",
    };
    type In = PieceRenameIn;
    type Out = PieceRenameOut;
}
