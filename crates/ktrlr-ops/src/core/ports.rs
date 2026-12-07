//! Ports of another machine forwarded to this computer. The hub's daemon runs
//! `ssh -N -L` to the machine's ssh target, from the desktop: machines never
//! reach each other. A forward lives as long as the hub's daemon.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_kernel::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "machines";

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

fn check_remote(machine: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(invalid("give the machine's name"));
    }
    if machine == LOCAL {
        return Err(invalid("a port on this computer needs no forward: open it as it is"));
    }
    Ok(())
}

fn check_port(port: u16, what: &str) -> Result<(), RpcError> {
    if port == 0 {
        return Err(invalid(format!("{what} must be 1 to 65535")));
    }
    Ok(())
}

/// One forward: `url` on this computer reaches `localhost:<port>` on `machine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PortForwardView {
    pub machine: String,
    /// The port on the machine.
    pub port: u16,
    /// The port on this computer, on 127.0.0.1.
    pub local_port: u16,
    /// `http://127.0.0.1:<local_port>`.
    pub url: String,
    pub started_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PortForwardIn {
    /// The machine whose port to forward.
    #[arg(index = 1)]
    pub machine: String,
    /// The port on the machine (its `localhost`).
    #[arg(index = 2)]
    pub port: u16,
    /// The port on this computer. Default: the machine's port number when it is free here, else any free one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub local_port: Option<u16>,
}

impl Validate for PortForwardIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_remote(&self.machine)?;
        check_port(self.port, "port")?;
        self.local_port.map_or(Ok(()), |p| check_port(p, "local_port"))
    }
}

pub struct PortForward;

impl Op for PortForward {
    const SPEC: Spec = Spec {
        name: "port.forward",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Forward a port of another machine to this computer",
        guidance: "Runs `ssh -N -L` from this computer to the machine's ssh target, so `url` here reaches `localhost:<port>` there, for a dev server you want in a browser. \
                   A live forward of the same machine and port answers as it is. Only machines reached over ssh can forward (not `--via` ones). The forward ends with `port.close` or when this daemon stops.",
    };
    type In = PortForwardIn;
    type Out = PortForwardView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PortListIn {
    /// Only this machine's forwards. Default: every machine's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for PortListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortListOut {
    /// Live forwards, by machine and port.
    pub forwards: Vec<PortForwardView>,
}

pub struct PortList;

impl Op for PortList {
    const SPEC: Spec = Spec {
        name: "port.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the ports forwarded from other machines to this computer",
        guidance: "Only live forwards: one whose ssh ended is gone from the list.",
    };
    type In = PortListIn;
    type Out = PortListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PortCloseIn {
    #[arg(index = 1)]
    pub machine: String,
    /// The port on the machine.
    #[arg(index = 2)]
    pub port: u16,
}

impl Validate for PortCloseIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_remote(&self.machine)?;
        check_port(self.port, "port")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortCloseOut {
    pub machine: String,
    pub port: u16,
    /// False when there was no forward to close.
    pub closed: bool,
}

pub struct PortClose;

impl Op for PortClose {
    const SPEC: Spec = Spec {
        name: "port.close",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Stop forwarding a port of another machine",
        guidance: "Ends the forward's ssh. Closing a port that is not forwarded answers closed: false.",
    };
    type In = PortCloseIn;
    type Out = PortCloseOut;
}
