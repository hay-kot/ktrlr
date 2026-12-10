//! `daemon.update`: brings a machine's standalone `ktrl` to the newest build of its release channel.

use clap::{Args, ValueEnum};
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "machines";

/// A release channel: `stable` moves by hand, `dev` follows every release.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Dev,
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Dev => "dev",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DaemonUpdateIn {
    /// The machine to update. Only local works: a machine with no app follows its hub's version (`ktrl machine update <name>`).
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The channel to follow from now on, written to `updates.channel` in daemon.json. Default: the one daemon.json names, else stable.
    #[serde(default)]
    #[arg(long, value_enum)]
    pub channel: Option<UpdateChannel>,
}

impl Validate for DaemonUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.machine != LOCAL {
            return Err(RpcError::new(ErrorKind::Invalid, format!("a machine with no app follows its hub's version: run `ktrl machine update {}`", self.machine)));
        }
        Ok(())
    }
}

/// What an update did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    /// A newer build is installed.
    Updated,
    /// This build is the channel's version.
    UpToDate,
    /// The channel's version is older than this build. Nothing is downgraded.
    Ahead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DaemonUpdateOut {
    /// The machine that answered.
    pub machine: String,
    pub channel: UpdateChannel,
    /// The ktrl version of the daemon that answered.
    pub current: String,
    /// The channel's ktrl version.
    pub available: Option<String>,
    pub status: UpdateStatus,
    /// The installed binary, when status is `updated`.
    #[serde(default)]
    pub path: Option<String>,
    /// The `~/.local/bin/ktrl` link that now points at `path`, when the update repointed one.
    #[serde(default)]
    pub linked: Option<String>,
    /// A sentence for a person: what happens next, or what to do by hand.
    pub note: String,
}

pub struct DaemonUpdate;

impl Op for DaemonUpdate {
    const SPEC: Spec = Spec {
        name: "daemon.update",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Update this machine's standalone ktrl to the newest build of its release channel",
        guidance: "Only for a machine whose daemon no Ktrlr app owns: an app updates its own daemon. Reads the channel manifest, downloads the build for this platform, checks its sha256 and that it runs, then puts it in the data folder and repoints ~/.local/bin/ktrl when that is a link. \
                   Never downgrades: a channel older than this build answers status ahead. channel is written to updates.channel in daemon.json and stays. \
                   The running daemon keeps its old build until the next ktrl call, which restarts it on the new one. Another machine is refused: its hub updates it with machine.update.",
    };
    type In = DaemonUpdateIn;
    type Out = DaemonUpdateOut;
}
