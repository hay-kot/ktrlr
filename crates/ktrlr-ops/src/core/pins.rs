//! Pins: the terminals and sessions a person keeps in the Pinned list, in the order they chose.
//! The daemon the client talks to keeps them for targets on any machine, so every
//! client of that daemon shows the same list.

use clap::{Args, ValueEnum};
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ktrlr_kernel::pins::{Pin, PinKey};

use crate::{Effect, Layer, Op, Spec, Validate};

// The sessions toolset, so `ktrl mcp --tools sessions` still selects these ops beside the session ops.
const TOOLSET: &str = "sessions";

fn local() -> String {
    ktrlr_kernel::LOCAL_MACHINE.to_owned()
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// What a pin points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PinKind {
    /// A terminal, by its address on its machine: `t7`.
    Terminal,
    /// A session or chat, by its id on its machine: `s-1a2b`.
    Session,
}

impl From<PinKind> for ktrlr_kernel::pins::PinKind {
    fn from(kind: PinKind) -> Self {
        match kind {
            PinKind::Terminal => ktrlr_kernel::pins::PinKind::Terminal,
            PinKind::Session => ktrlr_kernel::pins::PinKind::Session,
        }
    }
}

/// One pin: a terminal or session on a machine.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PinTarget {
    /// The machine the target is on. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = ktrlr_kernel::LOCAL_MACHINE)]
    pub machine: String,
    /// Whether the target is a terminal or a session (a chat is a session).
    #[arg(index = 1, value_enum)]
    pub kind: PinKind,
    /// The terminal's address or the session's id: `t7` or `s-1a2b` on machine, or with its machine as replies name it: `box/t7`, `local/s-1a2b`.
    #[arg(index = 2)]
    pub target: String,
}

impl PinTarget {
    /// A qualified target names its own machine; `machine` is then `local`, its default, or the same name.
    pub fn key(&self) -> PinKey<'_> {
        match self.target.split_once('/') {
            Some((machine, target)) => (machine, self.kind.into(), target),
            None => (&self.machine, self.kind.into(), &self.target),
        }
    }

    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        let shape = || invalid("target is an address or id, such as t7 or s-1a2b, or one with its machine, such as box/t7");
        match self.target.split_once('/') {
            _ if self.target.trim().is_empty() => return Err(shape()),
            Some((machine, target)) if machine.is_empty() || target.is_empty() || target.contains('/') => return Err(shape()),
            Some((machine, _)) if self.machine != ktrlr_kernel::LOCAL_MACHINE && self.machine != machine => {
                return Err(invalid(format!("target {} is on {machine}, but machine says {}", self.target, self.machine)));
            }
            _ => {}
        }
        Ok(())
    }
}

/// The pin that another pin goes in front of, as `kind:target` with the machine prefix of a target on another machine: `terminal:box/t7`, `session:s-1a2b`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinRef {
    pub machine: String,
    pub kind: PinKind,
    pub target: String,
}

impl PinRef {
    pub fn parse(text: &str) -> Result<PinRef, RpcError> {
        let bad = || invalid(format!("before is `kind:target`, such as terminal:box/t7 or session:s-1a2b; got {text:?}"));
        let (kind, address) = text.split_once(':').ok_or_else(bad)?;
        let kind = PinKind::from_str(kind, true).map_err(|_| bad())?;
        let (machine, target) = address.split_once('/').unwrap_or((ktrlr_kernel::LOCAL_MACHINE, address));
        if machine.is_empty() || target.is_empty() || target.contains('/') {
            return Err(bad());
        }
        Ok(PinRef { machine: machine.to_owned(), kind, target: target.to_owned() })
    }

    pub fn key(&self) -> PinKey<'_> {
        (&self.machine, self.kind.into(), &self.target)
    }
}

fn validate_before(target: &PinTarget, before: &Option<String>) -> Result<(), RpcError> {
    target.validate()?;
    let Some(before) = before else { return Ok(()) };
    if PinRef::parse(before)?.key() == target.key() {
        return Err(invalid("a pin cannot go before itself"));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PinsOut {
    /// Every pin, in list order.
    pub pins: Vec<Pin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PinAddIn {
    #[serde(flatten)]
    #[command(flatten)]
    pub target: PinTarget,
    /// Put the pin before this one, as `kind:target` (`terminal:box/t7`). Default: at the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub before: Option<String>,
}

impl Validate for PinAddIn {
    fn validate(&self) -> Result<(), RpcError> {
        validate_before(&self.target, &self.before)
    }
}

pub struct PinAdd;

impl Op for PinAdd {
    const SPEC: Spec = Spec {
        name: "pin.add",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Pin a terminal or session to the Pinned list",
        guidance: "Answer with every pin after the change. Pinning a pinned target changes nothing and does not move it; use pin.move for that. \
                   A pin of a terminal on this machine ends when core removes the terminal, because core reuses addresses; a terminal that exits and stays (kept) keeps its pin, and one labeled `ktrlr.keep=0` loses it when it exits. A pin of a terminal on another machine stays until it is unpinned. A session pin stays until the session is deleted or recycled; a stopped session keeps it. A machine that is offline loses no pin.",
    };
    type In = PinAddIn;
    type Out = PinsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PinRemoveIn {
    #[serde(flatten)]
    #[command(flatten)]
    pub target: PinTarget,
}

impl Validate for PinRemoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.target.validate()
    }
}

pub struct PinRemove;

impl Op for PinRemove {
    const SPEC: Spec = Spec {
        name: "pin.remove",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Unpin a terminal or session",
        guidance: "Answer with every pin after the change. Unpinning a target that is not pinned changes nothing.",
    };
    type In = PinRemoveIn;
    type Out = PinsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PinMoveIn {
    #[serde(flatten)]
    #[command(flatten)]
    pub target: PinTarget,
    /// Put the pin before this one, as `kind:target` (`terminal:box/t7`). Default: at the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub before: Option<String>,
}

impl Validate for PinMoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        validate_before(&self.target, &self.before)
    }
}

pub struct PinMove;

impl Op for PinMove {
    const SPEC: Spec = Spec {
        name: "pin.move",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Move a pin in the Pinned list",
        guidance: "Answer with every pin after the change. A pin that is not pinned, or a before that is not pinned, is not found.",
    };
    type In = PinMoveIn;
    type Out = PinsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PinListIn {
    /// Only the pins of this machine. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for PinListIn {}

pub struct PinList;

impl Op for PinList {
    const SPEC: Spec = Spec {
        name: "pin.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the pinned terminals and sessions",
        guidance: "Answer with the pins in list order. Each pin names its machine, its kind and the target's address or id on that machine.",
    };
    type In = PinListIn;
    type Out = PinsOut;
}

#[cfg(test)]
mod tests {
    use super::{PinKind, PinTarget};

    fn target(machine: &str, target: &str) -> PinTarget {
        PinTarget { machine: machine.into(), kind: PinKind::Session, target: target.into() }
    }

    #[test]
    fn a_target_with_its_machine_names_the_same_pin_as_a_bare_one() {
        assert_eq!(target("local", "local/s-1").key(), target("local", "s-1").key());
        assert_eq!(target("local", "box/s-1").key(), target("box", "s-1").key(), "local is the default machine");
        assert_eq!(target("box", "box/s-1").key(), target("box", "s-1").key());
        assert!(target("vps", "box/s-1").validate().is_err(), "two machines");
        for bad in ["", "/s-1", "box/", "box/a/b"] {
            assert!(target("local", bad).validate().is_err(), "{bad:?}");
        }
    }
}
