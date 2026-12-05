use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sessions::discover::Repo;

use crate::core::machines::{LOCAL, MachineStatus};
use crate::{Effect, Layer, Op, Spec, Validate};
use ktrlr_proto::{ErrorKind, RpcError};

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

fn local_name() -> String {
    LOCAL.to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoInfoIn {
    /// A folder on the machine.
    #[arg(index = 1)]
    pub path: String,
    /// The machine the folder is on. Default: local, the daemon's own machine.
    #[serde(default = "local_name")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for RepoInfoIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the folder's path"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FolderStatus {
    /// The folder is in a git repository (a linked worktree counts).
    Repo,
    /// git says the folder is not in a repository.
    Folder,
    /// git could not say: it is missing, it failed, or the repository has no commits yet.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoInfoOut {
    pub machine: String,
    pub path: String,
    pub status: FolderStatus,
    /// The working tree's top folder. Set when status is repo.
    #[serde(default)]
    pub top: Option<String>,
    /// The checked-out branch. None on a detached HEAD.
    #[serde(default)]
    pub branch: Option<String>,
    /// The repository's common git folder: the same for a main checkout and its linked worktrees. None when git is too old to give an absolute path.
    #[serde(default)]
    pub common_dir: Option<String>,
    /// The URL of the `origin` remote. None when there is none.
    #[serde(default)]
    pub origin: Option<String>,
    /// Commits the branch has that its upstream lacks. None when the branch has no upstream.
    #[serde(default)]
    pub ahead: Option<u32>,
    /// Commits the upstream has that the branch lacks. None when the branch has no upstream.
    #[serde(default)]
    pub behind: Option<u32>,
}

pub struct RepoInfo;

impl Op for RepoInfo {
    const SPEC: Spec = Spec {
        name: "repo.info",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Say which git repository and branch a folder is in",
        guidance: "The facts are read with git on that machine, about a folder on that machine. \
                   status is repo, folder (git says it is no repository) or unknown (git could not say). When status is unknown, ask again later. \
                   A repository without commits is still a repo, with its branch. \
                   A linked worktree gives its own top and branch, and the main checkout's common_dir. \
                   ahead and behind count the branch against its upstream, and are null when it has none.",
    };
    type In = RepoInfoIn;
    type Out = RepoInfoOut;
}
