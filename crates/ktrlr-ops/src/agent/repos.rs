use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sessions::discover::Repo;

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
    /// Most recently used first, then the rest by name.
    pub repos: Vec<Repo>,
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
                   Every repository names its machine; a path is a folder on that machine.",
    };
    type In = RepoListIn;
    type Out = RepoListOut;
}
