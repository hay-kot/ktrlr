//! Wire types of the diff ops: they are serialized as they are and their doc comments become the schema text.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a diff compares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Base {
    /// The working tree against the merge base with the default branch (or `against`).
    #[default]
    Branch,
    /// The working tree against HEAD, with untracked files.
    Uncommitted,
    /// The index against HEAD.
    Staged,
    /// The working tree against the index, with untracked files.
    Unstaged,
    /// HEAD's own commit against its first parent.
    LastCommit,
    /// One commit (`commit`) against its first parent.
    Commit,
    /// The checkout as a conversation turn left it (`after`) against how it was when the turn began (`before`): two
    /// snapshots from `Repo::snapshot`.
    Turn,
}

/// A diff to read: a base plus the optional ref or commit it needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Target {
    /// What to compare. Defaults to `branch`.
    pub base: Base,
    /// For `branch`: the full ref to compare with, `refs/heads/*` or `refs/remotes/*`. Anything else means the default branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    /// For `commit`: the commit to show. A commit that no longer exists reads as HEAD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// For `turn`: the snapshot taken when the turn began.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// For `turn`: the snapshot taken when the turn ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// One commit of the branch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommitInfo {
    /// Full commit id.
    pub id: String,
    /// First line of the message.
    pub subject: String,
    /// The message after the subject, trimmed; empty when the commit has none.
    #[serde(default)]
    pub body: String,
    /// Author name.
    pub author: String,
    /// Commit time, Unix seconds.
    pub time: i64,
    /// A merge: base `commit` shows it against its first parent, so as what it brought into the branch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge: bool,
}

/// How a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
    TypeChanged,
}

/// How much of a file is in the index, for working-tree reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StageState {
    /// Nothing of the file is staged.
    None,
    /// Part of the file's changes are staged and part are not.
    Partial,
    /// All of the file's changes are staged.
    All,
}

/// One path that differs from the diff's base.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangedFile {
    /// Path relative to the checkout root.
    pub path: String,
    /// The old path of a renamed file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: FileStatus,
    /// Added lines.
    pub additions: u32,
    /// Removed lines.
    pub deletions: u32,
    /// Git treats the file as binary.
    pub binary: bool,
    /// Stage state; only set when the diff reads the working tree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staged: Option<StageState>,
}

/// What a read of a target found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Changes {
    /// The top folder of the work tree, which the paths of `files` start from. The session's folder may be below it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub root: String,
    /// The target the read used. A `branch` read with nothing to compare with falls back to `uncommitted`.
    pub resolved: Target,
    /// Why a `branch` read fell back to `uncommitted`, in words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    /// The checked-out branch; empty for a detached HEAD.
    pub branch: String,
    /// The default branch of origin; empty when unknown.
    pub default_branch: String,
    /// A merge base exists, so `branch` reads work.
    pub branch_available: bool,
    /// Full id of HEAD; empty with no commits.
    pub head: String,
    /// The branch's commits, newest first and never a parent before its child, or HEAD's recent history with no merge base (at most 200).
    pub commits: Vec<CommitInfo>,
    /// There are older commits than `commits` lists.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more_commits: bool,
    /// The changed files, sorted by path.
    pub files: Vec<ChangedFile>,
}

/// What a `FileDiff` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    /// Hunks are present (an empty list for a pure rename).
    Text,
    Binary,
    /// Past the size caps: no hunks.
    Truncated,
    /// No text to show: a FIFO, a symlink or a nested repository.
    Unavailable,
    /// No longer changed: the file was reverted since the list was read.
    Gone,
    /// This one file failed; `error` says why.
    Error,
}

/// What a row of a diff shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Context,
    Addition,
    Deletion,
}

/// One line of a hunk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Row {
    pub kind: RowKind,
    /// Line number in the old file; 0 on an addition.
    pub old_line: u32,
    /// Line number in the new file; 0 on a deletion.
    pub new_line: u32,
    /// The line without its diff marker.
    pub text: String,
}

/// A run of changed lines with their context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Hunk {
    /// The `@@ -a,b +c,d @@` line.
    pub header: String,
    pub rows: Vec<Row>,
}

/// One file's diff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileDiff {
    pub path: String,
    pub state: FileState,
    /// Hex sha256 of the patch text, empty unless `state` is `text`. A changed version means the diff changed.
    pub version: String,
    pub hunks: Vec<Hunk>,
    /// Why the read failed, for `state` `error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The side of a diff a line number counts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Additions,
    Deletions,
}
