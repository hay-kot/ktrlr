use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sessions::discover::Repo;

use crate::core::machines::{LOCAL, MachineStatus};
use crate::{Effect, Layer, Op, Spec, Validate};
use ktrlr_proto::{ErrorKind, RpcError};

use super::sessions::{CloneStrategy, CopyOnWrite, TOOLSET};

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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoInfoIn {
    /// A folder on the machine.
    #[arg(index = 1)]
    pub path: String,
    /// The machine the folder is on. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoStatusIn {
    /// A folder on the machine. It may be inside a repository.
    #[arg(index = 1)]
    pub path: String,
    /// The machine the folder is on. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// Also count added and deleted lines of each tracked entry.
    #[serde(default)]
    #[arg(long)]
    pub counts: bool,
}

impl Validate for RepoStatusIn {
    fn validate(&self) -> Result<(), RpcError> {
        validate_folder(&self.machine, &self.path)
    }
}

fn validate_folder(machine: &str, path: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
    }
    if path.trim().is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "give the folder's path"));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StatusEntry {
    /// Relative to the repository's top folder.
    pub path: String,
    /// The two status characters as git prints them: `??` untracked, `M ` staged, ` M` unstaged, `UU` a conflict.
    pub xy: String,
    /// Added lines. Set only when counts was asked; 0 for an entry with no diff row (an untracked file).
    #[serde(default)]
    pub add: Option<u32>,
    /// Deleted lines, set like add.
    #[serde(default)]
    pub del: Option<u32>,
    /// git has no line counts for the file.
    #[serde(default)]
    pub binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoStatusOut {
    pub machine: String,
    pub path: String,
    pub state: FolderStatus,
    /// The repository's top folder. Set when state is repo.
    #[serde(default)]
    pub root: Option<String>,
    /// The repository has a first commit.
    #[serde(default)]
    pub has_head: bool,
    /// The subject line of HEAD's commit. Absent until the repository has a first commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_subject: Option<String>,
    /// At most 5000 entries.
    #[serde(default)]
    pub entries: Vec<StatusEntry>,
    /// The entries git printed, also those cut from entries.
    #[serde(default)]
    pub total: u32,
    /// entries holds fewer than total.
    #[serde(default)]
    pub limited: bool,
}

pub struct RepoStatus;

impl Op for RepoStatus {
    const SPEC: Spec = Spec {
        name: "repo.status",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the changed files of the git repository a folder is in",
        guidance: "Runs git on that machine, about a folder on that machine, without writing under .git. \
                   state is repo, folder (git says it is no repository) or unknown (git could not say; ask again later), as for repo.info. \
                   entries are the files git reports, untracked files one by one, with renames shown as a delete and an add. \
                   A failing git status is an error that carries git's message. \
                   counts adds the line counts of tracked entries, against HEAD, or against the index and the work tree when the repository has no commit yet.",
    };
    type In = RepoStatusIn;
    type Out = RepoStatusOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoDiffIn {
    /// The repository's top folder on the machine, as repo.status gives it.
    #[arg(index = 1)]
    pub path: String,
    /// The file, relative to path.
    #[arg(index = 2)]
    pub file: String,
    /// The machine the folder is on. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// Show the whole file as added lines, for an untracked file, instead of asking git.
    #[serde(default)]
    #[arg(long)]
    pub whole: bool,
    /// The repository has a first commit: diff against HEAD, not against the index.
    #[serde(default)]
    #[arg(long)]
    pub has_head: bool,
}

impl Validate for RepoDiffIn {
    fn validate(&self) -> Result<(), RpcError> {
        validate_folder(&self.machine, &self.path)?;
        if self.file.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the file"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DiffKind {
    /// lines holds the diff, from its first `@@` line.
    Text,
    /// The file holds a NUL byte, so it has no text diff.
    Binary,
    /// The file could not be read.
    Unreadable,
    /// git printed no hunk: a binary change, or no change at all.
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoDiffOut {
    pub machine: String,
    pub kind: DiffKind,
    /// At most 1500 lines.
    #[serde(default)]
    pub lines: Vec<String>,
    /// The line count of the file. Set for a whole file of kind text.
    #[serde(default)]
    pub added: Option<u32>,
}

pub struct RepoDiff;

impl Op for RepoDiff {
    const SPEC: Spec = Spec {
        name: "repo.diff",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show the diff of one file in a git repository",
        guidance: "Runs git on that machine, without writing under .git. \
                   With whole, the daemon reads the file itself and shows every line as added, for a file git does not track yet; a file that is absolute or climbs out of path with .. is refused. \
                   Without it, the diff is against HEAD when has_head is set, else against the index. \
                   kind says what lines holds: text (the diff from its first @@ line, at most 1500 lines), binary, unreadable (missing, or a read failed) or none (git printed no hunk).",
    };
    type In = RepoDiffIn;
    type Out = RepoDiffOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoCommitIn {
    /// The repository's top folder on the machine, as repo.status gives it.
    #[arg(index = 1)]
    pub path: String,
    /// The commit message.
    #[arg(long)]
    pub message: String,
    /// The machine the folder is on. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for RepoCommitIn {
    fn validate(&self) -> Result<(), RpcError> {
        validate_folder(&self.machine, &self.path)?;
        if self.message.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give a commit message"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoCommitOut {
    pub machine: String,
    pub path: String,
}

pub struct RepoCommit;

impl Op for RepoCommit {
    const SPEC: Spec = Spec {
        name: "repo.commit",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stage every change in a git repository and commit it",
        guidance: "Runs `git add -A` and then `git commit -m <message>` on that machine, in the repository's top folder. \
                   A failing git (nothing to commit, a hook, a missing identity) is a conflict error that carries git's message. \
                   When the machine is offline, nothing changed.",
    };
    type In = RepoCommitIn;
    type Out = RepoCommitOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoSuggestFoldersIn {
    /// More folders to look at beside the usual places (`~/work`). `~` expands on that machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(index = 1)]
    pub paths: Vec<String>,
    /// The machine to look on. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for RepoSuggestFoldersIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.paths.iter().any(|p| p.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "a folder path cannot be empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoFolder {
    /// As given or as daemon.json has it (`~/code`).
    pub path: String,
    /// It is in daemon.json `workspaces`.
    pub configured: bool,
    /// None: the folder holds repositories; else why it can't be a repo folder (missing, unreadable, no repositories).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// How many repositories are directly inside.
    pub repos: usize,
    /// The first few, by name.
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoSuggestFoldersOut {
    pub machine: String,
    /// The configured folders first, then the usual places that hold repositories, then `paths`.
    pub folders: Vec<RepoFolder>,
}

pub struct RepoSuggestFolders;

impl Op for RepoSuggestFolders {
    const SPEC: Spec = Spec {
        name: "repo_folder.suggest",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Suggest folders of repositories on a machine for daemon.json workspaces",
        guidance: "Lists the machine's configured repo folders, the usual places (~/code, ~/src, ~/Projects, ...) that hold git repositories, and any paths given, \
                   each with its repository count or the reason it can't be one. A usual place that is missing or holds none is left out. Changes nothing.",
    };
    type In = RepoSuggestFoldersIn;
    type Out = RepoSuggestFoldersOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoSetFoldersIn {
    /// Every folder whose direct children are repositories, in order. Replaces daemon.json `workspaces`; none clears it.
    #[serde(default)]
    #[arg(index = 1)]
    pub folders: Vec<String>,
    /// The machine whose daemon.json to change. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for RepoSetFoldersIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.folders.iter().any(|p| p.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "a folder path cannot be empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoSetFoldersOut {
    pub machine: String,
    pub folders: Vec<RepoFolder>,
}

pub struct RepoSetFolders;

impl Op for RepoSetFolders {
    const SPEC: Spec = Spec {
        name: "repo_folder.set",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set the folders of repositories in a machine's daemon.json",
        guidance: "Replaces workspaces in that machine's daemon.json, keeping the rest of the file as written. Each folder must exist there. \
                   repo.list and new sessions list the repositories inside at once.",
    };
    type In = RepoSetFoldersIn;
    type Out = RepoSetFoldersOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoCheckoutShowIn {
    /// A git remote, or `owner/repo`.
    #[arg(index = 1)]
    pub remote: String,
    /// The machine whose daemon.json to read. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for RepoCheckoutShowIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine_and_remote(&self.machine, &self.remote)
    }
}

fn check_machine_and_remote(machine: &str, remote: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
    }
    if remote.trim().is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "give the repository's remote or owner/repo"));
    }
    Ok(())
}

/// Booleans of [`CopyOnWrite`] after the rules and the defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CopyOnWriteApplied {
    pub full: bool,
    pub worktree: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RepoCheckoutOut {
    pub machine: String,
    /// The canonical `owner/repo`.
    pub repo: String,
    /// The remote of the repository's `repos` entry; None when it has none.
    #[serde(default)]
    pub remote: Option<String>,
    /// The `repos` entry's own `clone`, None when it sets none.
    #[serde(default)]
    pub clone: Option<CloneStrategy>,
    /// The `repos` entry's own `copy_on_write`.
    #[serde(default)]
    pub copy_on_write: CopyOnWrite,
    /// What a session.create with no `clone` gets: the entry, else the rules, else full.
    pub applied_clone: CloneStrategy,
    pub applied_copy_on_write: CopyOnWriteApplied,
    /// Whether this machine can clone files (macOS). A volume that is not APFS still makes plain checkouts, and the create's run says so.
    pub copy_on_write_supported: bool,
}

pub struct RepoCheckoutShow;

impl Op for RepoCheckoutShow {
    const SPEC: Spec = Spec {
        name: "repo_checkout.show",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show how new sessions of a repository check it out on a machine",
        guidance: "Answers the repository's own clone and copy_on_write settings from that machine's daemon.json repos entry, \
                   and what applies after the rules: the clone strategy and whether full clones and worktrees are copied on write (APFS clonefile, macOS only).",
    };
    type In = RepoCheckoutShowIn;
    type Out = RepoCheckoutOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RepoCheckoutSetIn {
    /// A git remote, or `owner/repo` of a repository the machine already knows.
    #[arg(index = 1)]
    pub remote: String,
    /// The machine whose daemon.json to change. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// How new sessions check it out. Unset keeps the entry's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub clone: Option<CloneStrategy>,
    /// Copy full clones on write from a cached clone. Unset keeps the entry's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub copy_on_write_full: Option<bool>,
    /// Copy worktrees' files on write from a cached worktree. Unset keeps the entry's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub copy_on_write_worktree: Option<bool>,
}

impl Validate for RepoCheckoutSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine_and_remote(&self.machine, &self.remote)?;
        if self.clone.is_none() && self.copy_on_write_full.is_none() && self.copy_on_write_worktree.is_none() {
            return Err(RpcError::new(ErrorKind::Invalid, "nothing to set: give clone, copy_on_write_full or copy_on_write_worktree"));
        }
        Ok(())
    }
}

pub struct RepoCheckoutSet;

impl Op for RepoCheckoutSet {
    const SPEC: Spec = Spec {
        name: "repo_checkout.set",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set how new sessions of a repository check it out on a machine",
        guidance: "Writes the repository's repos entry in that machine's daemon.json (adding one when it has none), keeping the rest of the file as written. \
                   clone picks full or worktree; copy_on_write_full and copy_on_write_worktree turn copy-on-write checkouts on or off for each, off by default. \
                   A copy-on-write checkout copies a cache of the repository that is fetched first, with APFS clonefile, so a large repository is ready in seconds; \
                   a machine that is not macOS or a volume that is not APFS makes a plain checkout and the create's run says why. \
                   Sessions that exist keep their checkouts. Answers as repo_checkout.show.",
    };
    type In = RepoCheckoutSetIn;
    type Out = RepoCheckoutOut;
}
