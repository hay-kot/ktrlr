//! `hive.inventory`: what a machine's Hive setup could bring into ktrlr, without writing anything.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::sessions::TOOLSET;
use crate::core::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct HiveInventoryIn {
    /// The machine whose Hive setup to read. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// Read this Hive `config.yaml` instead of `~/.config/hive/config.yaml`. `~` expands on that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub file: Option<String>,
}

fn local() -> String {
    LOCAL.to_owned()
}

impl Validate for HiveInventoryIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.file.as_deref().is_some_and(|f| f.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "give the path of Hive's config.yaml"));
        }
        Ok(())
    }
}

/// One kind of thing an import can bring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HiveGroup {
    /// `repo_folders`, `agents`, `rules`, `drive_root`, `agent_workspaces` or `look`.
    pub key: String,
    pub title: String,
    pub count: usize,
    /// One line that says what is in the group.
    pub preview: String,
    /// False when Hive keeps nothing of this kind on this machine; the preview says why.
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HiveInventoryOut {
    pub machine: String,
    pub found: bool,
    /// The path that was read, with `~` expanded.
    pub file: String,
    pub groups: Vec<HiveGroup>,
    /// Hive keys that no import brings.
    pub not_imported: Vec<String>,
    /// What the translation of agents and rules dropped, one line each.
    pub dropped: Vec<String>,
}

pub struct HiveInventory;

impl Op for HiveInventory {
    const SPEC: Spec = Spec {
        name: "hive.inventory",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List what a machine's Hive setup could bring into ktrlr",
        guidance: "Reads that machine's Hive config and answers one group per kind of thing: repo folders, agent profiles, rules, the Drive root, agent workspaces and the terminal look, each with a count and a preview. \
                   No Hive config answers found false, not an error. Also lists the Hive keys that never import and what the translation dropped. Changes nothing.",
    };
    type In = HiveInventoryIn;
    type Out = HiveInventoryOut;
}
