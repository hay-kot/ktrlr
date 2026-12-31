//! A session's diff: what changed in its checkout against a comparison target,
//! read with git on the session's machine. Reviews anchor to these rows.

use clap::{Args, ValueEnum};
use gitdiff::{Base, Changes, FileDiff, Row, Target};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Effect, Layer, Op, Spec, Validate, invalid};
use ktrlr_proto::{ErrorKind, RpcError};

use super::sessions::TOOLSET;

/// The most paths one `diff.files` call reads, as Hive's review view reads them.
pub const MAX_FILES: usize = 200;
/// The most refs `diff.branches` answers.
pub const MAX_BRANCHES: usize = 1000;

/// What a diff compares. Mirrors `gitdiff::Base` so the CLI can take it as a flag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum DiffBase {
    /// The branch's work against where it left the default branch (or `against`), uncommitted work included.
    #[default]
    Branch,
    /// The work tree against HEAD.
    Uncommitted,
    /// The index against HEAD.
    Staged,
    /// The work tree against the index.
    Unstaged,
    /// HEAD against its parent.
    LastCommit,
    /// `commit` against its parent.
    Commit,
    /// What one conversation turn changed: snapshot `after` against snapshot `before`, as a conversation's `turns` name them.
    Turn,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct DiffTargetIn {
    /// What to compare. Default: branch.
    #[serde(default)]
    #[arg(long, value_enum, default_value_t = DiffBase::Branch)]
    pub base: DiffBase,
    /// For base branch: the full ref to compare with (`refs/heads/...` or `refs/remotes/...`). Default: the remote's default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub against: Option<String>,
    /// For base commit: the commit to show. Default: HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub commit: Option<String>,
    /// For base turn: the snapshot taken when the turn began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub before: Option<String>,
    /// For base turn: the snapshot taken when the turn ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub after: Option<String>,
}

impl DiffTargetIn {
    pub fn target(&self) -> Target {
        let base = match self.base {
            DiffBase::Branch => Base::Branch,
            DiffBase::Uncommitted => Base::Uncommitted,
            DiffBase::Staged => Base::Staged,
            DiffBase::Unstaged => Base::Unstaged,
            DiffBase::LastCommit => Base::LastCommit,
            DiffBase::Commit => Base::Commit,
            DiffBase::Turn => Base::Turn,
        };
        Target { base, against: self.against.clone(), commit: self.commit.clone(), before: self.before.clone(), after: self.after.clone() }
    }

    pub fn validate(&self) -> Result<(), RpcError> {
        if let Some(against) = &self.against
            && !(against.starts_with("refs/heads/") || against.starts_with("refs/remotes/"))
        {
            return Err(RpcError::new(ErrorKind::Invalid, format!("against must be a full branch ref (refs/heads/... or refs/remotes/...), not {against:?}")));
        }
        if self.commit.as_deref().is_some_and(|c| c.starts_with('-')) {
            return Err(RpcError::new(ErrorKind::Invalid, "commit names a commit, not an option"));
        }
        let snapshot = |id: &Option<String>| id.as_deref().is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit()));
        if self.base == DiffBase::Turn && !(snapshot(&self.before) && snapshot(&self.after)) {
            return Err(RpcError::new(ErrorKind::Invalid, "base turn takes before and after, the snapshot ids a conversation's turns name"));
        }
        Ok(())
    }
}

pub(crate) fn need_session(session: &str) -> Result<(), RpcError> {
    if session.trim().is_empty() {
        return Err(invalid("give the session"));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DiffChangesIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub target: DiffTargetIn,
}

impl Validate for DiffChangesIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        self.target.validate()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DiffChangesOut {
    /// The machine whose checkout was read.
    pub machine: String,
    pub session: String,
    /// Why there is nothing to read: a chat, a session with no checkout, or a folder that is no git repository. The rest is then empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    #[serde(flatten)]
    pub changes: Changes,
}

pub struct DiffChanges;

impl Op for DiffChanges {
    const SPEC: Spec = Spec {
        name: "diff.changes",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the files a session changed against a comparison target",
        guidance: "Runs git on the session's machine, in its checkout, without writing under .git. \
                   base branch (the default) compares the work tree with where the branch left the remote's default branch, or with against. \
                   On the default branch, or with no merge base, it reads as uncommitted and fallback says why; resolved is the target the read used. \
                   files has each changed file with its status and line counts, its path relative to root, the checkout's top folder; staged says how much of it is staged, for reads of the work tree. \
                   commits lists the branch's commits, newest first, for picking base commit. \
                   A chat or a folder that is no repository answers unavailable instead of an error. Read rows with diff.files.",
    };
    type In = DiffChangesIn;
    type Out = DiffChangesOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DiffFilesIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Paths from diff.changes, relative to the checkout's top folder. At most 200.
    #[arg(index = 2, required = true, num_args = 1..)]
    pub paths: Vec<String>,
    #[serde(flatten)]
    #[command(flatten)]
    pub target: DiffTargetIn,
}

impl Validate for DiffFilesIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.paths.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give at least one path"));
        }
        if self.paths.len() > MAX_FILES {
            return Err(RpcError::new(ErrorKind::Invalid, format!("read at most {MAX_FILES} paths at once; got {}", self.paths.len())));
        }
        self.target.validate()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DiffFilesOut {
    pub machine: String,
    pub session: String,
    /// One per path asked, in order.
    pub files: Vec<FileDiff>,
}

pub struct DiffFiles;

impl Op for DiffFiles {
    const SPEC: Spec = Spec {
        name: "diff.files",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read the diff rows of some of a session's changed files",
        guidance: "Runs git on the session's machine, against the same target as diff.changes. \
                   Each file answers a state: text (hunks of rows, each with its old and new line number), binary, truncated (too many changed lines to show), \
                   unavailable (no text: a link, a pipe, a nested repository), gone (no longer changed: it went back to its base since the list was read), or error with git's message. \
                   One file's failure never fails the others. version changes whenever the file's diff does.",
    };
    type In = DiffFilesIn;
    type Out = DiffFilesOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DiffContextIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// A path from diff.changes.
    #[arg(index = 2)]
    pub path: String,
    /// The first line to show, numbered as in the target's newer side.
    #[arg(long)]
    pub from: u32,
    /// The last line to show.
    #[arg(long)]
    pub to: u32,
    #[serde(flatten)]
    #[command(flatten)]
    pub target: DiffTargetIn,
}

impl Validate for DiffContextIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the path"));
        }
        if self.from == 0 || self.to < self.from {
            return Err(RpcError::new(ErrorKind::Invalid, "lines start at 1 and to is not before from"));
        }
        self.target.validate()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DiffContextOut {
    pub machine: String,
    pub session: String,
    /// The rows between from and to, unchanged lines included.
    pub rows: Vec<Row>,
}

pub struct DiffContext;

impl Op for DiffContext {
    const SPEC: Spec = Spec {
        name: "diff.context",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read the unchanged lines around a file's diff",
        guidance: "Reads one changed file with every line as context, on the session's machine, and answers the rows from from to to, \
                   so a reader can show what lies between two hunks. The path must be in diff.changes for the same target.",
    };
    type In = DiffContextIn;
    type Out = DiffContextOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DiffBranchesIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for DiffBranchesIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DiffBranchesOut {
    pub machine: String,
    pub session: String,
    /// Full refs, local branches and remote ones, most recently committed first. At most 1000.
    pub refs: Vec<String>,
}

pub struct DiffBranches;

impl Op for DiffBranches {
    const SPEC: Spec = Spec {
        name: "diff.branches",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the branches a session's diff can compare against",
        guidance: "Lists the refs of the session's checkout, on its machine, for diff.changes' against.",
    };
    type In = DiffBranchesIn;
    type Out = DiffBranchesOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct BranchListIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for BranchListIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct BranchListOut {
    pub machine: String,
    pub session: String,
    /// The checked-out branch. None on a detached HEAD.
    pub current: Option<String>,
    /// HEAD's short commit id.
    pub head: String,
    /// Whether the checkout has uncommitted changes, which branch.switch refuses.
    pub dirty: bool,
    /// Local branches by short name, most recently committed first.
    pub local: Vec<String>,
    /// Remote branches as `<remote>/<name>`, most recently committed first, without the ones a local branch of the same name
    /// already stands for.
    pub remote: Vec<String>,
    /// What the session's rules start a new branch with (`hay-kot/` for a `hay-kot/{slug}` branch_template), for a client to
    /// offer. None when no rule sets one.
    pub prefix: Option<String>,
}

pub struct BranchList;

impl Op for BranchList {
    const SPEC: Spec = Spec {
        name: "branch.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the branches a session's checkout can switch to",
        guidance: "Answers the session's checkout, on its machine: the current branch or the detached commit, whether it has \
                   uncommitted changes, and its local and remote branches for branch.switch.",
    };
    type In = BranchListIn;
    type Out = BranchListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct BranchSwitchIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// A local branch, a remote one as branch.list gives it (`origin/x` switches to a local `x` that tracks it), or with
    /// `create` the new branch's name.
    #[arg(index = 2)]
    pub branch: String,
    /// Create `branch` from HEAD and switch to it.
    #[arg(long)]
    #[serde(default)]
    pub create: bool,
}

impl Validate for BranchSwitchIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.branch.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the branch"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct BranchSwitchOut {
    pub machine: String,
    pub session: String,
    /// The branch the checkout is on now.
    pub branch: String,
}

pub struct BranchSwitch;

impl Op for BranchSwitch {
    const SPEC: Spec = Spec {
        name: "branch.switch",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Switch a session's checkout to a branch, or create one",
        guidance: "Runs git switch in the session's checkout, on its machine. It refuses to leave a checkout with uncommitted \
                   changes for another branch (commit or stash them first) and a branch that another worktree has checked \
                   out. With create, the new branch starts at HEAD and takes uncommitted changes along.",
    };
    type In = BranchSwitchIn;
    type Out = BranchSwitchOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct BranchPushIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for BranchPushIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct BranchPushOut {
    pub machine: String,
    pub session: String,
    /// The branch pushed.
    pub branch: String,
    /// The remote branch it went to (`origin/feat/x`), now the branch's upstream.
    pub upstream: String,
    /// Commits the remote had on no branch before the push.
    pub pushed: u32,
}

pub struct BranchPush;

impl Op for BranchPush {
    const SPEC: Spec = Spec {
        name: "branch.push",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Push a session's branch to its remote",
        guidance: "Runs git push in the session's checkout, on its machine, with that machine's git credentials: the branch \
                   goes to its upstream, or to a branch of the same name on origin that becomes its upstream. It never \
                   forces. A remote with commits the branch lacks refuses it (conflict): catch up first. A detached HEAD, \
                   a chat or a checkout without origin is invalid. A push that runs past 120 s is stopped and fails, and the \
                   remote may have the commits then: the session's git status shows which. When the machine is offline, \
                   nothing changed.",
    };
    type In = BranchPushIn;
    type Out = BranchPushOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct BranchSyncIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for BranchSyncIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct BranchSyncOut {
    pub machine: String,
    pub session: String,
    /// `rebase` for a branch with no upstream, `merge` for one with an upstream.
    pub how: String,
    /// The ref the branch caught up with (`origin/main`).
    pub onto: String,
    /// Commits of `onto` that came in: 0 when the branch was up to date.
    pub took: u32,
}

pub struct BranchSync;

impl Op for BranchSync {
    const SPEC: Spec = Spec {
        name: "branch.sync",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Catch a session's branch up with origin's default branch",
        guidance: "Fetches the default branch from origin in the session's checkout, on its machine, then brings it in: a branch with an \
                   upstream (the default branch too) gets a merge, so its next push needs no force; a branch without one is rebased. \
                   It never forces. A checkout with uncommitted changes is a conflict, like branch.switch. A detached HEAD, a chat \
                   or a checkout without origin is invalid. When the changes clash, the merge or rebase is aborted so the checkout \
                   is as it was, and the error is a conflict whose detail lists `conflicts`: the files, relative to the checkout, \
                   for the agent to resolve. The fetch and the merge or rebase each get 60 s.",
    };
    type In = BranchSyncIn;
    type Out = BranchSyncOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DiffLocateIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// A path from diff.changes, relative to the checkout's top folder.
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for DiffLocateIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the path"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DiffLocateOut {
    pub machine: String,
    pub session: String,
    /// The top folder of the session's checkout on `machine`, which `path` starts from.
    pub folder: String,
    /// The file's full path on `machine`.
    pub file: String,
}

pub struct DiffLocate;

impl Op for DiffLocate {
    const SPEC: Spec = Spec {
        name: "diff.locate",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Find where a file of a session's diff is on the session's machine",
        guidance: "Answers the top folder of the session's checkout and the file's full path, both on the session's machine, so an editor there can open it. \
                   The path must stay inside the checkout and name a file that exists now: a deleted file has nothing to open.",
    };
    type In = DiffLocateIn;
    type Out = DiffLocateOut;
}
