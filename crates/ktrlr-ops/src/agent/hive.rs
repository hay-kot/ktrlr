//! `hive.inventory` and `hive.import`: what a machine's Hive setup could bring into ktrlr, and bringing it.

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
    /// Every group, in a fixed order; without a Hive config each one is there and unavailable.
    pub groups: Vec<HiveGroup>,
    /// Hive keys that no import brings.
    pub not_imported: Vec<String>,
    /// What the translation of agents and rules dropped, one line each.
    pub dropped: Vec<String>,
    /// Hive's look in the names of the app's settings.json. Not imported by `hive.import`:
    /// the app writes it to its own settings, and only for the computer it runs on.
    #[serde(default)]
    pub look: HiveLook,
}

/// Hive's appearance. Each field is absent when Hive does not set it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HiveLook {
    /// `light` or `dark`. Hive's `system` and themes ktrlr does not know leave it absent: ktrlr follows the system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<String>,
    /// The terminal font family.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_line_height: Option<f64>,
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

/// The groups `hive.import` takes. `look` is not one: the app writes it to its own settings.json.
pub const IMPORT_GROUPS: [&str; 5] = ["repo_folders", "agents", "rules", "drive_root", "agent_workspaces"];

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct HiveImportIn {
    /// The machine to import into. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// What to bring, as group keys from `hive.inventory`: repo_folders, agents, rules, drive_root, agent_workspaces.
    #[serde(default)]
    #[arg(long, value_delimiter = ',', required = true)]
    pub groups: Vec<String>,
    /// Read this Hive `config.yaml` instead of `~/.config/hive/config.yaml`. `~` expands on that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub file: Option<String>,
    /// Work out and report what would change, and write nothing.
    #[serde(default)]
    #[arg(long)]
    pub dry_run: bool,
}

impl Validate for HiveImportIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.file.as_deref().is_some_and(|f| f.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "give the path of Hive's config.yaml"));
        }
        if self.groups.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "name the groups to import").hint(format!("one or more of {}", IMPORT_GROUPS.join(", "))));
        }
        for group in &self.groups {
            if group == "look" {
                return Err(RpcError::new(ErrorKind::Invalid, "look is not imported by the daemon: the app writes it to its own settings.json"));
            }
            if !IMPORT_GROUPS.contains(&group.as_str()) {
                return Err(RpcError::new(ErrorKind::Invalid, format!("{group:?} is not an importable group")).hint(format!("one of {}", IMPORT_GROUPS.join(", "))));
            }
        }
        Ok(())
    }
}

/// One thing an import left alone, and the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HiveSkipped {
    pub item: String,
    pub why: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HiveImportResult {
    /// The group key.
    pub key: String,
    /// What the import added, or would add on a dry run.
    pub added: Vec<String>,
    /// What this machine already had and kept as it was.
    pub kept: Vec<String>,
    pub skipped: Vec<HiveSkipped>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HiveImportOut {
    pub machine: String,
    pub dry_run: bool,
    /// Where the copy of daemon.json went, when the import changed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// One entry per asked group, in the order asked.
    pub results: Vec<HiveImportResult>,
    /// What the translation of agents and rules dropped, one line each.
    pub dropped: Vec<String>,
}

pub struct HiveImport;

impl Op for HiveImport {
    const SPEC: Spec = Spec {
        name: "hive.import",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Bring chosen parts of a machine's Hive setup into its ktrlr config",
        guidance: "Merges the asked groups of that machine's Hive config into its daemon.json in one write and copies Hive's agent workspaces into ktrlr's agent workspaces folder. \
                   Nothing existing changes: repo folders are appended, agent profiles and rules (by pattern) the machine already has are kept, the Drive root is set only when none is, and a workspace folder that exists is not copied. \
                   A second identical import adds nothing. Before it changes daemon.json it copies the file to daemon.json.bak-hive-<time> and answers that path as backup. \
                   dry_run reports the same results and writes nothing. Run hive.inventory first to see the groups. look is not importable here.",
    };
    type In = HiveImportIn;
    type Out = HiveImportOut;
}
