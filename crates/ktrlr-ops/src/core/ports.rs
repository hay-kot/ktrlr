//! Ports of another machine forwarded to this computer. The hub's daemon runs
//! `ssh -N -L` to the machine's ssh target, from the desktop: machines never
//! reach each other. A forward opened for a session closes when that session
//! stops, recycles or is deleted; one opened by hand lives as long as the hub's
//! daemon.

use crate::invalid;
use clap::Args;
use ktrlr_kernel::Timestamp;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "machines";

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
    /// The sessions it was opened for (`machine/id`): it closes when the last of them stops, recycles or is deleted.
    /// Empty: opened by hand, it lasts until `port.close` or the daemon stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<String>,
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
    /// The session the forward is for (`machine/id`, a bare id is this computer's): it closes when that session stops,
    /// recycles or is deleted. Default: the calling session, when the caller is one; else none, and it stays open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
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
                   A live forward of the same machine and port answers as it is. Only machines reached over ssh can forward (not `--via` ones). \
                   A forward for a session (`session`, or the calling session) closes when that session stops, recycles or is deleted; \
                   one several sessions asked for closes with the last of them, and one anyone opened by hand (no session) stays. \
                   Every forward ends with `port.close` or when this daemon stops.",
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
        guidance: "Only live forwards: one whose ssh ended is gone from the list. `sessions` names the sessions a forward closes with; a forward without it was opened by hand.",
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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PortListeningIn {
    /// The machine to look on. Default: this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for PortListeningIn {}

/// A TCP port a process of the machine's user listens on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListeningPort {
    pub port: u16,
    /// The address it listens on: a loopback address, or `0.0.0.0` / `::` for every address.
    pub address: String,
    /// The process, on that machine.
    pub pid: u32,
    /// The process's program name, such as `node` or `python3`.
    pub program: String,
    /// The session whose checkout holds the process's working folder, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// That session's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortListeningOut {
    pub machine: String,
    /// By port.
    pub ports: Vec<ListeningPort>,
}

pub struct PortListening;

impl Op for PortListening {
    const SPEC: Spec = Spec {
        name: "port.listening",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the TCP ports a machine's processes listen on",
        guidance: "Runs on the machine and lists the ports its user's own processes listen on, on a loopback address or on every address: the ports `port.forward` can reach. \
                   Ports below 1024 and the daemon's own are left out. A port whose process works in a session's checkout names that session, \
                   so a dev server an agent started shows with its session. Linux and macOS; Windows answers unsupported.",
    };
    type In = PortListeningIn;
    type Out = PortListeningOut;
}
