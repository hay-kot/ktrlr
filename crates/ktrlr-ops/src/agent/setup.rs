//! `setup.check`: whether the pieces a machine needs for ktrlr work together there.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::sessions::TOOLSET;
use crate::core::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SetupCheckIn {
    /// The machine to check. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

fn local() -> String {
    LOCAL.to_owned()
}

impl Validate for SetupCheckIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Ok,
    /// Works, but something is off or could not be checked in time.
    Warn,
    Fail,
    /// Not set up, and nothing needs it.
    Skip,
}

/// An op that fixes a check, with its input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CheckFix {
    pub label: String,
    pub op: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Check {
    /// Stable: `daemon`, `config`, `core`, `agent:<name>`, `wiring:<agent>`, `ktrl`, `repos`, `drive`.
    pub key: String,
    pub title: String,
    pub state: CheckState,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<CheckFix>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SetupCheckOut {
    pub machine: String,
    pub checks: Vec<Check>,
}

pub struct SetupCheck;

impl Op for SetupCheck {
    const SPEC: Spec = Spec {
        name: "setup.check",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Check that a machine's daemon, core, agents, wiring and repo folders work together",
        guidance: "Runs each check on that machine with its own deadline and answers every result: ok, warn (works, or could not be checked in time), fail, or skip (not set up). \
                   A check that a known op can fix names it in fix. Changes nothing. `ktrl doctor` prints the same for every machine.",
    };
    type In = SetupCheckIn;
    type Out = SetupCheckOut;
}
