//! Agent pins: the terminals a person keeps at the top of the agent lists.
//! The daemon of the terminal's machine keeps them, so every client of that
//! daemon shows the same pins.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sessions::Pin;

use crate::{Effect, Layer, Op, Spec, Validate};

use super::sessions::TOOLSET;

fn local() -> String {
    sessions::LOCAL_MACHINE.to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentPinIn {
    /// The machine the terminal runs on. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = sessions::LOCAL_MACHINE)]
    pub machine: String,
    /// The terminal's address on that machine, without the machine prefix: `t7`.
    #[arg(index = 1)]
    pub terminal: String,
    /// True to pin, false to unpin.
    #[arg(index = 2, action = clap::ArgAction::Set)]
    pub pinned: bool,
}

impl Validate for AgentPinIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.terminal.trim().is_empty() || self.terminal.contains('/') {
            return Err(RpcError::new(ErrorKind::Invalid, "terminal is an address on the machine, such as t7; the machine goes in machine"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentPinsOut {
    /// Oldest pin first.
    pub pins: Vec<Pin>,
}

pub struct AgentPin;

impl Op for AgentPin {
    const SPEC: Spec = Spec {
        name: "agent.pin",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Pin a terminal to the top of the agent lists, or unpin it",
        guidance: "Answer with every pin after the change. Pinning a pinned terminal, or unpinning one that is not pinned, changes nothing. \
                   A pin does not end with its terminal: unpin it when it is no longer wanted.",
    };
    type In = AgentPinIn;
    type Out = AgentPinsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentPinsIn {
    /// Only the pins of this machine. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for AgentPinsIn {}

pub struct AgentPins;

impl Op for AgentPins {
    const SPEC: Spec = Spec {
        name: "agent.pins",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the pinned terminals",
        guidance: "Answer with the pins, oldest first. Each pin names its machine and the terminal's address on it.",
    };
    type In = AgentPinsIn;
    type Out = AgentPinsOut;
}
