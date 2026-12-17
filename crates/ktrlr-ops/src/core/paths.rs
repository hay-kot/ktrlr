//! `daemon.paths`: every file, folder, binary and database a machine's daemon uses, as that machine's daemon sees them.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "machines";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DaemonPathsIn {
    /// The machine to ask. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for DaemonPathsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        Ok(())
    }
}

/// What a row names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    Binary,
    File,
    Folder,
    Database,
    Socket,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PathRow {
    /// What the path is, in words a person reads (`Config folder`, `sessions.db`).
    pub label: String,
    /// Absolute, on the machine that answered.
    pub path: String,
    pub kind: PathKind,
    /// False when nothing is at the path now.
    pub exists: bool,
    /// Bytes, for a file or a database that exists. None for other kinds, and for a path that is missing.
    #[serde(default)]
    pub size: Option<u64>,
    /// The version of a binary, when the daemon knows it.
    #[serde(default)]
    pub version: Option<String>,
    /// For a folder the daemon watches for changes (the Drive root): whether it sees them yet. None for a path it does not watch.
    #[serde(default)]
    pub watch: Option<WatchState>,
}

/// A watched folder's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WatchState {
    /// The watch is being set up: a change made now may go unseen.
    Starting,
    /// Every change from now on is seen: within about a second, or within about a minute when the OS loses its file event.
    Live,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PathGroup {
    /// `binaries`, `config`, `data`, `runtime` or `roots`.
    pub id: String,
    pub title: String,
    pub rows: Vec<PathRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DaemonPathsOut {
    /// The machine that answered.
    pub machine: String,
    /// The ktrl version of that machine's daemon.
    pub version: String,
    /// The home folder of the person the daemon runs as, absolute on the machine that answered: what `~` means there. None when it is not known, and from a daemon older than the field.
    #[serde(default)]
    pub home: Option<String>,
    pub groups: Vec<PathGroup>,
}

pub struct DaemonPaths;

impl Op for DaemonPaths {
    const SPEC: Spec = Spec {
        name: "daemon.paths",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the files, folders, binaries and databases a machine's daemon uses",
        guidance: "Answers for one machine: the hub forwards a call with another machine to that machine's daemon, so every path is a path there. \
                   Groups: binaries, config (the config home and the files and folders in it), data (the data folder and its databases), runtime (the socket, the run folder, the log) and roots (the Drive and the checkouts). \
                   home is the machine's home folder. A row whose path is missing stays in the list with exists false. size is in bytes, for files and databases that exist.",
    };
    type In = DaemonPathsIn;
    type Out = DaemonPathsOut;
}
