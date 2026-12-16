use std::collections::BTreeMap;

use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::sessions::TOOLSET;
use crate::core::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate, invalid};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentCheckIn {
    /// A driver name or driver:variant. Omit to check all drivers.
    #[arg(index = 1)]
    pub name: Option<String>,
    /// The machine whose drivers and executables to check.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for AgentCheckIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() || self.name.as_deref().is_some_and(|name| name.trim().is_empty()) {
            return Err(invalid("give a machine name and, if set, a driver name"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriverCheck {
    pub name: String,
    pub command: String,
    /// The arguments that start the agent in a plain terminal on that machine, with its profile and settings.
    pub launch: Vec<String>,
    pub found: Option<String>,
    pub integration: String,
    pub inherits: Vec<String>,
    pub variants: Vec<String>,
    pub permissions: Vec<String>,
    pub workspace_mcp: bool,
    pub session_mcp: bool,
    pub session_skills: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentCheckOut {
    pub machine: String,
    pub drivers: Vec<DriverCheck>,
    /// A refused edit, if the machine is using its last good driver files.
    pub error: Option<String>,
}

pub struct AgentCheck;

impl Op for AgentCheck {
    const SPEC: Spec = Spec {
        name: "agent.check",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Check resolved agent drivers and their executables",
        guidance: "Reads the target machine's active drivers, inheritance, capabilities and executable paths without starting an agent. Reports a refused configuration edit separately from the last good drivers.",
    };
    type In = AgentCheckIn;
    type Out = AgentCheckOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentRenderIn {
    /// A driver name or driver:variant.
    #[arg(long)]
    pub agent: String,
    /// Workspace key on the selected machine. Omit to render a plain session.
    #[arg(long)]
    pub workspace: Option<String>,
    /// Override the driver's chosen wrapper. `none` clears it.
    #[arg(long)]
    pub wrap: Option<String>,
    /// The machine that would start the agent.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for AgentRenderIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() || self.agent.trim().is_empty() {
            return Err(invalid("give a machine name and a driver name"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentRenderOut {
    pub machine: String,
    pub driver: String,
    pub variant: Option<String>,
    pub argv: Vec<String>,
    /// Assignments from the launch configuration, not the daemon's inherited environment or caller token.
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    /// Configuration files that contribute to the workspace launch or supply generated files.
    pub files: Vec<String>,
    pub layers: Vec<String>,
    pub wrapper: Option<String>,
    pub sandbox: Option<SandboxNeeds>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SandboxNeeds {
    pub read: Vec<String>,
    pub write: Vec<String>,
    /// Paths inside `write` that stay read-only: what the agent loads commands from. A machine on an older ktrl sends none.
    #[serde(default)]
    pub deny_write: Vec<String>,
    pub sockets: Vec<String>,
    pub env: Vec<String>,
    pub domains: Vec<String>,
}

pub struct AgentRender;

impl Op for AgentRender {
    const SPEC: Spec = Spec {
        name: "agent.render",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Preview the command for an agent driver",
        guidance: "Builds an agent command on its target machine without starting the agent or writing workspace files. Give a workspace key to include its permission and per-agent extras. Secret caller variables are not included.",
    };
    type In = AgentRenderIn;
    type Out = AgentRenderOut;
}
