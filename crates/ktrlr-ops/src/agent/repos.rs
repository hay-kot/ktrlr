use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sessions::discover::Repo;

use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

use super::sessions::TOOLSET;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoListIn {
    /// Only the repositories on this machine. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for RepoListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoListOut {
    /// Most recently used first, then the rest by name; this daemon's own first, then each linked machine's.
    pub repos: Vec<Repo>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct RepoList;

impl Op for RepoList {
    const SPEC: Spec = Spec {
        name: "repo.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the repositories a coding session can start in",
        guidance: "Answer with the repositories from the daemon.json repos entries, the folders under its workspaces (daemon.json), and the checkouts of stored sessions, one per remote. \
                   Pass a repo's remote (or its path when the remote is empty) to session.create. \
                   last_used is the time of its newest session, and source says where the entry came from. \
                   Every repository names its machine; a path is a folder on that machine. \
                   Every linked machine answers; machines says which did, and a machine that is offline lists from the daemon's copy, marked stale.",
    };
    type In = RepoListIn;
    type Out = RepoListOut;
}
