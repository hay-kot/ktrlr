use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::core::memory::{MemoryRow, TOOLSET, UsedBy};
use crate::{Effect, Layer, Op, Spec, Validate};

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

pub const DEFAULT_RECALL_LIMIT: usize = 10;
pub const MAX_RECALL_LIMIT: usize = 100;
/// The sum of the titles a recall answers, in characters: recall goes into an agent's context, so it stays small.
pub const DEFAULT_RECALL_BUDGET: usize = 3000;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryRecallIn {
    /// The session whose work to recall for: its repo, and the files its branch changed. Default: the calling session, when no repo is given.
    /// A session of another machine names it (`box/s-1a2b`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// The repository, as owner/repo. Default: the session's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub repo: Option<String>,
    /// A scope to recall besides the ones built for the session or repo: repo/owner/name, workspace/key, project/name or global. Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "scope", value_name = "SCOPE")]
    pub scopes: Vec<String>,
    /// Files you work on, relative to the repository root, besides the session's changed files. Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "path", value_name = "PATH")]
    pub paths: Vec<String>,
    /// Words about the work, matched against titles and bodies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub query: Option<String>,
    /// Tags that matter for the work. Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "tag")]
    pub tags: Vec<String>,
    /// Which machine's memories: local, a machine's name, or all. Default: the session's machine, else local.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The most memories to answer. Default 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
    /// The most characters of titles to answer. Default 3000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub budget: Option<usize>,
    /// Show other users' private memories too. Without it a list leaves out the private memories of users other than this daemon's.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub include_private: bool,
    /// The user whose lists these are. Default: the daemon's user. The hub fills it in before it asks another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub user: Option<String>,
    /// Set by a hub that forwards the call: the session the recall is for, when the recall names none of this machine's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub used_by: Option<UsedBy>,
}

impl Validate for MemoryRecallIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.limit.is_some_and(|limit| limit == 0 || limit > MAX_RECALL_LIMIT) {
            return Err(invalid(format!("limit is 1 to {MAX_RECALL_LIMIT}")));
        }
        if self.budget == Some(0) {
            return Err(invalid("budget is at least 1"));
        }
        if self.paths.iter().any(|path| path.starts_with('/') || path.split('/').any(|part| part == "..")) {
            return Err(invalid("a path is relative to the repository root and stays inside it"));
        }
        Ok(())
    }
}

impl MemoryRecallIn {
    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(DEFAULT_RECALL_LIMIT)
    }

    pub fn budget(&self) -> usize {
        self.budget.unwrap_or(DEFAULT_RECALL_BUDGET)
    }
}

/// One recalled memory, most relevant first.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RecallRow {
    #[serde(flatten)]
    pub row: MemoryRow,
    /// Higher is more relevant: a path glob that covers a changed file 100, a memory with no globs 1, a matching tag 20,
    /// matching words 10, a person's approval 100, plus 6 for the narrowest scope, 5 for the next and so on, plus the feedback score, minus 50 when stale.
    pub rank: i64,
    /// Why it ranks: path, repo (a repo memory with no globs), scope (a memory of another scope), tag, text, approved (someone approved it).
    /// The row's stale is checked against the session's checkout.
    pub hits: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRecallOut {
    pub memories: Vec<RecallRow>,
    /// The repository recalled for. Empty for a chat or a call with none.
    pub repo: String,
    /// The scopes recalled, narrowest first.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The files ranked against: the session's changed files and the paths given.
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<MachineStatus>,
    /// Whether limit or budget left memories out.
    pub truncated: bool,
}

pub struct MemoryRecall;

impl Op for MemoryRecall {
    const SPEC: Spec = Spec {
        name: "memory.recall",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Recall the memories that matter for a piece of work",
        guidance: "Answer the active memories that matter for the work at hand, titles only: memory.show reads one whole. \
                   They come from a chain of scopes, narrowest first, and a narrower scope ranks a little higher. An approved memory (hit approved) ranks well above the others. A session's chain is its repo, the project/ tags its repo carries on that machine, then global; a chat's is its workspace, then global; with neither it is global. \
                   Called from a session's terminal with nothing given, it ranks against that session's repo and the files its branch changed. \
                   session names another session; repo and path rank without one; scope adds scopes to the chain, before global (scopes in the answer shows it). query and tag add words and tags. \
                   stale true means a quote the memory cites is gone from the checkout, so the memory may be out of date: check it, then give feedback. \
                   Each row answers the use this recall recorded (use): when a memory helped, send memory.feedback with verdict used and that use. \
                   machine all also asks every other machine for the same repo, files and scopes (each adds its own project tags), merged by rank. limit and budget keep the answer short; truncated says some were left out. Private memories of users other than the daemon's (user.show) are left out; include_private shows them. That is a preference, not a lock: anyone can read a memory by id.",
    };
    type In = MemoryRecallIn;
    type Out = MemoryRecallOut;
}
