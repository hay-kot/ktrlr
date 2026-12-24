//! Machines: the other computers this daemon links to. The list itself is
//! herdr-core's (`hc machine ls`); these ops add the daemon's own link to each
//! one and keep core and the daemon changing together.

use crate::invalid;
use clap::Args;
use ktrlr_kernel::Timestamp;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::tasks::is_false;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "machines";

/// The name of the daemon's own machine in every list.
pub const LOCAL: &str = "local";

/// The serde default of every `machine` field that means this machine.
pub(crate) fn local() -> String {
    LOCAL.to_owned()
}

/// A machine name as core takes it: no spaces or slashes, because `box/t7` splits at the slash.
pub fn valid_machine_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn check_machine(machine: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(invalid("give the machine's name"));
    }
    Ok(())
}

fn check_new_name(name: &str) -> Result<(), RpcError> {
    if name == LOCAL {
        return Err(invalid("local names this daemon's own machine; pick another name"));
    }
    if !valid_machine_name(name) {
        return Err(invalid(format!("machine name {name:?}: use letters, digits, - _ and ., up to 64")));
    }
    Ok(())
}

/// How one machine took part in a merged list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MachineStatus {
    pub name: String,
    /// The link's state: connected, offline, and so on.
    pub state: LinkState,
    /// When the rows of this machine were true. Set for rows that came from the hub's cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
    /// Why the machine gave no live rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The rows of this machine come from the hub's cache, not from the machine.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stale: bool,
}

/// The state of the daemon's link to a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// The relays are starting, or waiting for hello.
    Connecting,
    /// Hello matched and the events stream is alive.
    Connected,
    /// The relay ended, the connect failed, or no heartbeat came for the silence limit.
    Offline,
    /// The machine speaks another protocol generation, or has no machine id.
    Incompatible,
    /// The name reaches a daemon with another machine id than before. `machine.connect` with accept takes the new one.
    IdentityChanged,
    /// Core says the machine's ssh login needs an answer.
    NeedsLogin,
    /// ssh refused the host key.
    HostKey,
    /// ktrl is not installed on the machine at the expected path.
    NotInstalled,
}

impl LinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkState::Connecting => "connecting",
            LinkState::Connected => "connected",
            LinkState::Offline => "offline",
            LinkState::Incompatible => "incompatible",
            LinkState::IdentityChanged => "identity_changed",
            LinkState::NeedsLogin => "needs_login",
            LinkState::HostKey => "host_key",
            LinkState::NotInstalled => "not_installed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MachineView {
    /// The machine's name in core's list: the first part of `box/t7`. `local` is this daemon's own machine.
    pub name: String,
    /// How ssh reaches it, from core. Absent for `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The state of this daemon's link to the machine's ktrl daemon.
    pub link: LinkState,
    /// Core's own state for the machine: connecting, connected, needs_login or unreachable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_state: Option<String>,
    /// The version of ktrl on the machine, from its last hello.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The version of herdr-core on the machine, from core's list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_version: Option<String>,
    /// The id the machine's daemon made for itself. A link refuses a different id until it is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    /// When the link last heard from the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<Timestamp>,
    /// Why the link is not connected: the last failure, with what the transport printed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A problem on a connected link, for example text a login shell printed before hello.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// `machine.update` would bring it to this daemon's version: its ktrl is missing or of
    /// another protocol generation, or it is connected with an older version. A newer ktrl is
    /// not outdated (`skew` says newer). False while offline or connecting, when the version is
    /// not known, and for an app-owned machine.
    #[serde(default)]
    pub outdated: bool,
    /// The hash of what the machine's daemon accepts (its surface), from its last hello. Absent while it is not
    /// known, and from a daemon that predates surfaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    /// How the machine's ktrl version compares with this daemon's. Absent while the version is not known or does
    /// not read as a version (a dev build).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skew: Option<Skew>,
    /// Who updates the machine's ktrl: `app` when an installed Ktrlr app on it owns its daemon (that app updates it
    /// from its own channel, so `outdated` stays false and `machine.update` refuses), `ktrl` otherwise.
    #[serde(default)]
    pub owner: MachineOwner,
    /// The owning app's release channel, `stable` or `dev`; absent when `ktrl` owns the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
}

/// Who updates a machine's ktrl.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MachineOwner {
    App,
    #[default]
    Ktrl,
}

/// How a machine's ktrl version compares with the hub's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Skew {
    Same,
    Older,
    Newer,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineListIn {}

impl Validate for MachineListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineListOut {
    /// `local` first, then core's machines by name.
    pub machines: Vec<MachineView>,
    /// Why core's list could not be read; the machines above are then the last ones known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_error: Option<String>,
}

pub struct MachineList;

impl Op for MachineList {
    const SPEC: Spec = Spec {
        name: "machine.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the machines and the state of the link to each",
        guidance: "Reads herdr-core's machine list, then answers each machine with the state of this daemon's link to its ktrl daemon: \
                   connecting, connected, offline, incompatible, identity_changed, needs_login, host_key or not_installed. \
                   Temporary machines are left out. A machine that is not connected has an error that says why. \
                   skew says whether its ktrl is older, the same or newer than this daemon's; outdated (machine.update would help) \
                   is true only for an older or missing ktrl, or one of another generation, on a machine whose ktrl this daemon installs.",
    };
    type In = MachineListIn;
    type Out = MachineListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineAddIn {
    /// How ssh reaches the machine: `vps`, `me@10.0.0.7`, `me@10.0.0.7:2222`, or a Host from ~/.ssh/config.
    #[arg(index = 1)]
    pub target: String,
    /// What to call it. Default: the target's host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// Answer when the add has ended. Default: answer at once with the run that does it.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub wait: bool,
}

impl Validate for MachineAddIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.target.trim().is_empty() {
            return Err(invalid("give the machine's ssh target"));
        }
        // hc takes the target as an argument, where this is one of its options.
        if self.target.trim_start().starts_with('-') {
            return Err(invalid(format!("{:?} is an option, not an ssh target", self.target)));
        }
        match &self.name {
            Some(name) => check_new_name(name),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineAddOut {
    /// The name the machine has in core's list.
    pub name: String,
    /// The `machine.add` run: its steps are adding the machine to core, installing ktrl there and opening the link.
    pub run_id: String,
    /// The machine as it is when the call answers. Absent while core has not listed it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineView>,
}

pub struct MachineAdd;

impl Op for MachineAdd {
    const SPEC: Spec = Spec {
        name: "machine.add",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Add a machine reached with ssh and link its daemon",
        guidance: "Runs `hc machine add --session ktrlr` so core knows the machine, installs ktrl in ~/.local/share/ktrlr/bin there and links hc and herdr-core beside it to that machine's core, then opens the link and waits for hello. \
                   The work is a run of kind machine.add; follow it with run.show or run.logs. \
                   A login, host key or core install that needs an answer fails the run with what to do: run `hc machine add <target>` in a terminal once, then add again. \
                   With wait the call holds until the run ends and answers the machine or the error. \
                   The install is skipped for a machine whose daemon.json entry sets machines.<name>.argv.",
    };
    type In = MachineAddIn;
    type Out = MachineAddOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineUpdateIn {
    /// The machine's name.
    #[arg(index = 1)]
    pub machine: String,
    /// Answer when the update has ended. Default: answer at once with the run that does it.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub wait: bool,
}

impl Validate for MachineUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.machine == LOCAL {
            return Err(invalid("local is this daemon's own machine and cannot be updated this way"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineUpdateOut {
    pub machine: String,
    /// The `machine.update` run.
    pub run_id: String,
}

pub struct MachineUpdate;

impl Op for MachineUpdate {
    const SPEC: Spec = Spec {
        name: "machine.update",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Update herdr-core and ktrl on a machine to this daemon's versions",
        guidance: "Moves core's entry to the ktrlr session when it is in another, runs `hc machine update`, installs ktrl in ~/.local/share/ktrlr/bin there with hc and herdr-core linked beside it, then reconnects the link. \
                   Offer it when a machine reports incompatible or an older version. Terminals on the machine keep running. \
                   Refused for a machine whose own Ktrlr app owns its daemon (`owner: app` in machine.list): that app updates it.",
    };
    type In = MachineUpdateIn;
    type Out = MachineUpdateOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineRemoveIn {
    /// The machine's name.
    #[arg(index = 1)]
    pub machine: String,
}

impl Validate for MachineRemoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.machine == LOCAL {
            return Err(invalid("local is this daemon's own machine and cannot be removed"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineRemoveOut {
    pub machine: String,
}

pub struct MachineRemove;

impl Op for MachineRemove {
    const SPEC: Spec = Spec {
        name: "machine.remove",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Close the link to a machine and forget it",
        guidance: "Closes the link, drops what the daemon kept for the machine, then runs `hc machine rm`. \
                   Data and terminals on the machine stay where they are.",
    };
    type In = MachineRemoveIn;
    type Out = MachineRemoveOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineConnectIn {
    /// The machine's name.
    #[arg(index = 1)]
    pub machine: String,
    /// Take the machine's new id when it changed, as for a rebuilt machine. Without it a changed id keeps the link in identity_changed.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub accept: bool,
}

impl Validate for MachineConnectIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.machine == LOCAL {
            return Err(invalid("local is this daemon's own machine; there is no link to open"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineConnectOut {
    /// The machine once the attempt has ended: connected, or why not.
    pub machine: MachineView,
}

pub struct MachineConnect;

impl Op for MachineConnect {
    const SPEC: Spec = Spec {
        name: "machine.connect",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Reconnect to a machine now, without waiting for the backoff",
        guidance: "Starts a new attempt at once and answers when it has ended. \
                   A link in identity_changed stays there until accept is set, because the name now reaches another daemon than before.",
    };
    type In = MachineConnectIn;
    type Out = MachineConnectOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineWhichIn {
    /// The program, as a command line starts it (`lazygit`).
    #[arg(index = 1)]
    pub command: String,
    /// The machine to look on. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for MachineWhichIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        let command = self.command.trim();
        if command.is_empty() || command.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"') {
            return Err(invalid("give one program name, such as lazygit"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineWhichOut {
    pub machine: String,
    pub command: String,
    /// What `command -v` printed in the person's login shell there: a path, or a builtin's or alias's name. None: not found.
    #[serde(default)]
    pub found: Option<String>,
}

pub struct MachineWhich;

impl Op for MachineWhich {
    const SPEC: Spec = Spec {
        name: "machine.which",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Find whether a program is installed on a machine",
        guidance: "Runs `command -v` in the person's login shell on that machine, as a launcher or terminal there would find the program. \
                   found is None when the program is not there. Use it before starting a program on another machine, to say what is missing instead of opening a terminal that ends at once.",
    };
    type In = MachineWhichIn;
    type Out = MachineWhichOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineSurfaceIn {
    /// The machine whose surface to read. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(index = 1, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for MachineSurfaceIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineSurfaceOut {
    pub machine: String,
    /// The surface's hash, as `machine.list` gives it. Absent when this daemon does not know the machine's surface: a
    /// machine that is not connected yet, or one whose ktrl predates surfaces. A client then treats every op as
    /// supported, as the hub forwards such a machine's calls unchecked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    /// Every op the machine's ktrl serves, with the dotted paths of its input fields (`size`, `size.cols`).
    #[serde(default)]
    pub ops: std::collections::BTreeMap<String, Vec<String>>,
    /// Behavior no op or field shows (`events`, `memories`).
    #[serde(default)]
    pub capabilities: Vec<String>,
}

pub struct MachineSurface;

impl Op for MachineSurface {
    const SPEC: Spec = Spec {
        name: "machine.surface",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the ops and input fields a machine's ktrl accepts",
        guidance: "Answers the machine's surface: every op its ktrl serves with the dotted paths of its input fields, and its capabilities. \
                   The hub keeps each linked machine's surface from its hello, so this works for an older machine whose ktrl lacks the op. \
                   A client checks it before it offers a feature on another machine; a call the surface lacks fails with unsupported. \
                   hash is absent when the surface is not known (not connected yet, or a ktrl that predates surfaces): treat everything as supported then.",
    };
    type In = MachineSurfaceIn;
    type Out = MachineSurfaceOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MachineRenameIn {
    /// The machine's name now.
    #[arg(index = 1)]
    pub machine: String,
    /// Its new name. Ids and addresses with the old name stop working.
    #[arg(index = 2)]
    pub name: String,
}

impl Validate for MachineRenameIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.machine == LOCAL {
            return Err(invalid("local is this daemon's own machine and cannot be renamed"));
        }
        check_new_name(&self.name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MachineRenameOut {
    pub machine: MachineView,
}

pub struct MachineRename;

impl Op for MachineRename {
    const SPEC: Spec = Spec {
        name: "machine.rename",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Give a machine a new name",
        guidance: "Runs `hc machine rename` and moves the link and the machine's id to the new name. \
                   It moves a daemon.json entry under machines.<old name> to the new name first; a failed write fails the rename with nothing changed.",
    };
    type In = MachineRenameIn;
    type Out = MachineRenameOut;
}

#[cfg(test)]
mod add_tests {
    use super::*;

    #[test]
    fn a_target_that_reads_as_an_option_is_refused() {
        let add = |target: &str| MachineAddIn { target: target.into(), name: None, wait: false }.validate();
        for option in ["--via", "-x", " --via=touch /tmp/x"] {
            assert!(add(option).is_err(), "{option}");
        }
        for target in ["vps", "me@10.0.0.7:2222", "my-host"] {
            assert!(add(target).is_ok(), "{target}");
        }
    }
}
