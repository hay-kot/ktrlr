//! The diff ops' answers as the view reads them (`docs/ktrl-protocol.md`, the `diff.*` rows), and
//! where they come from. The app keeps its own copies of the wire types: git runs only in the
//! daemon of the session's machine, so the app never links `ktrlr-gitdiff`.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What a diff compares; the daemon's `base`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Base {
    #[default]
    Branch,
    Uncommitted,
    Staged,
    Unstaged,
    LastCommit,
    Commit,
}

/// A diff to read: the pane's props keep it, so a tab reopens on the same comparison.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    pub base: Base,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

impl Target {
    pub fn from_props(props: &Value) -> Self {
        serde_json::from_value(props["target"].clone()).unwrap_or_default()
    }

    /// The op's params: the target's fields sit beside `session` (the ops flatten it).
    fn params(&self, session: &str) -> Value {
        let mut params = serde_json::to_value(self).unwrap_or_else(|_| json!({}));
        params["session"] = json!(session);
        params
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CommitInfo {
    pub id: String,
    pub subject: String,
    pub author: String,
    pub time: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ChangedFile {
    pub path: String,
    pub old_path: Option<String>,
    /// added, modified, deleted, renamed, untracked or type_changed.
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

impl ChangedFile {
    /// The rail's and the header's one-letter status, as git and Hive print it.
    pub fn letter(&self) -> &'static str {
        match self.status.as_str() {
            "added" => "A",
            "deleted" => "D",
            "renamed" => "R",
            "untracked" => "U",
            "type_changed" => "T",
            _ => "M",
        }
    }
}

/// `diff.changes`' answer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Changes {
    /// Why there is nothing to read: a chat, no checkout, not a repository.
    pub unavailable: Option<String>,
    pub resolved: Target,
    pub fallback: Option<String>,
    pub branch: String,
    pub default_branch: String,
    pub branch_available: bool,
    pub head: String,
    pub commits: Vec<CommitInfo>,
    pub files: Vec<ChangedFile>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    #[default]
    Context,
    Addition,
    Deletion,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Row {
    pub kind: RowKind,
    pub old_line: u32,
    pub new_line: u32,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Hunk {
    pub header: String,
    pub rows: Vec<Row>,
}

/// One file of `diff.files`' answer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct FileDiff {
    pub path: String,
    /// text, binary, truncated, unavailable, gone or error.
    pub state: String,
    /// Changes whenever the file's diff does: the highlighting cache keys on it.
    pub version: String,
    pub hunks: Vec<Hunk>,
    pub error: Option<String>,
}

/// Where the view reads its diff: the daemon in the app, a fake in tests. Calls block, so the
/// view makes them on the background executor.
pub trait DiffSource: Send + Sync + 'static {
    fn changes(&self, session: &str, target: &Target) -> Result<Changes, String>;
    fn files(&self, session: &str, target: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String>;
}

pub struct DaemonSource;

fn read<T: serde::de::DeserializeOwned>(method: &str, params: Value) -> Result<T, String> {
    let reply = crate::daemon::call(method, params).map_err(|e| e.message)?;
    serde_json::from_value(reply).map_err(|e| format!("{method} answered something unreadable: {e}"))
}

impl DiffSource for DaemonSource {
    fn changes(&self, session: &str, target: &Target) -> Result<Changes, String> {
        read("diff.changes", target.params(session))
    }

    fn files(&self, session: &str, target: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String> {
        #[derive(Deserialize)]
        struct Files {
            files: Vec<FileDiff>,
        }
        let mut params = target.params(session);
        params["paths"] = json!(paths);
        read::<Files>("diff.files", params).map(|f| f.files)
    }
}

/// A window test's source: there is no daemon to ask.
pub struct NoDaemon;

impl DiffSource for NoDaemon {
    fn changes(&self, _: &str, _: &Target) -> Result<Changes, String> {
        Err("no daemon in tests".into())
    }

    fn files(&self, _: &str, _: &Target, _: &[String]) -> Result<Vec<FileDiff>, String> {
        Err("no daemon in tests".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_flattens_beside_the_session_and_reads_back_from_props() {
        let target = Target { base: Base::Commit, against: None, commit: Some("abc".into()) };
        assert_eq!(target.params("box/s-1"), json!({ "base": "commit", "commit": "abc", "session": "box/s-1" }));
        assert_eq!(Target::from_props(&json!({ "target": { "base": "last_commit" } })).base, Base::LastCommit);
        assert_eq!(Target::from_props(&json!({})), Target::default(), "a pane without a target reads the branch");
    }

    #[test]
    fn the_daemons_answers_parse() {
        let changes: Changes = serde_json::from_value(json!({
            "machine": "local", "session": "s-1", "unavailable": null,
            "resolved": { "base": "uncommitted" }, "fallback": "on the default branch",
            "branch": "main", "default_branch": "main", "branch_available": false, "head": "abc",
            "commits": [{ "id": "abc", "subject": "init", "author": "a", "time": 1 }],
            "files": [{ "path": "a.rs", "status": "modified", "additions": 1, "deletions": 2, "binary": false, "staged": "none" }]
        }))
        .unwrap();
        assert_eq!((changes.resolved.base, changes.files[0].letter(), changes.files[0].deletions), (Base::Uncommitted, "M", 2));
        let file: FileDiff = serde_json::from_value(json!({ "path": "a.rs", "state": "text", "version": "v", "hunks": [{ "header": "@@ -1 +1 @@", "rows": [{ "kind": "addition", "old_line": 0, "new_line": 1, "text": "x" }] }] })).unwrap();
        assert_eq!(file.hunks[0].rows[0].kind, RowKind::Addition);
    }
}
