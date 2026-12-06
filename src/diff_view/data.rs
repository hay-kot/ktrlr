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

impl Base {
    pub const ALL: [Base; 6] = [Base::Branch, Base::Uncommitted, Base::Staged, Base::Unstaged, Base::LastCommit, Base::Commit];

    /// The wire name, also the picker's item value.
    pub fn name(self) -> &'static str {
        match self {
            Base::Branch => "branch",
            Base::Uncommitted => "uncommitted",
            Base::Staged => "staged",
            Base::Unstaged => "unstaged",
            Base::LastCommit => "last_commit",
            Base::Commit => "commit",
        }
    }

    pub fn from_name(name: &str) -> Option<Base> {
        Base::ALL.into_iter().find(|b| b.name() == name)
    }

    pub fn label(self) -> &'static str {
        match self {
            Base::Branch => "Branch",
            Base::Uncommitted => "Uncommitted",
            Base::Staged => "Staged",
            Base::Unstaged => "Unstaged",
            Base::LastCommit => "Last commit",
            Base::Commit => "A commit",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Base::Branch => "Everything the branch changed, committed or not",
            Base::Uncommitted => "The work tree against the last commit",
            Base::Staged => "What is staged, against the last commit",
            Base::Unstaged => "The work tree against what is staged",
            Base::LastCommit => "The last commit on its own",
            Base::Commit => "One commit of the branch on its own",
        }
    }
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

/// The viewed marks of a session's diff: each path and the file version it was viewed at.
pub type ViewedMarks = std::collections::HashMap<String, String>;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Mark {
    pub path: String,
    pub version: String,
}

impl From<ReviewState> for ViewedMarks {
    fn from(state: ReviewState) -> Self {
        state.viewed.into_iter().map(|m| (m.path, m.version)).collect()
    }
}

/// The side of a diff a comment's line counts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Additions,
    Deletions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentKind {
    #[default]
    Lines,
    File,
    Review,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Issue,
    #[default]
    Suggestion,
    Note,
}

impl Severity {
    pub const ALL: [Severity; 3] = [Severity::Issue, Severity::Suggestion, Severity::Note];

    pub fn label(self) -> &'static str {
        match self {
            Severity::Issue => "issue",
            Severity::Suggestion => "suggestion",
            Severity::Note => "note",
        }
    }

    /// "1 issue", "2 suggestions".
    pub fn count_label(self, count: usize) -> String {
        format!("{count} {}{}", self.label(), if count == 1 { "" } else { "s" })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    #[default]
    Open,
    Sent,
    Accepted,
    Dismissed,
}

/// One comment of a review, as `review.state` has it (`docs/ktrl-protocol.md`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Comment {
    pub id: String,
    pub review: String,
    pub kind: CommentKind,
    pub path: Option<String>,
    pub start_side: Option<Side>,
    pub start_line: u32,
    pub end_side: Option<Side>,
    pub end_line: u32,
    /// The rows as they read when the comment was written, as patch text.
    pub quote: String,
    pub text: String,
    pub severity: Option<Severity>,
    pub status: CommentStatus,
}

impl Comment {
    pub fn start(&self) -> (Side, u32) {
        (self.start_side.unwrap_or_default(), self.start_line)
    }

    pub fn end(&self) -> (Side, u32) {
        (self.end_side.unwrap_or_default(), self.end_line)
    }

    /// `L4`, `L4-6`, `old L4`, `file`: where the comment points.
    pub fn lines_label(&self) -> String {
        if self.kind != CommentKind::Lines {
            return "file".into();
        }
        let old = |side: Side| if side == Side::Deletions { "old " } else { "" };
        let (start, end) = (self.start(), self.end());
        if start.0 != end.0 {
            format!("{}L{} to {}L{}", old(start.0), start.1, old(end.0), end.1)
        } else if start.1 == end.1 {
            format!("{}L{}", old(start.0), start.1)
        } else {
            format!("{}L{}-{}", old(start.0), start.1, end.1)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Review {
    pub id: String,
    pub author: String,
    /// `claude`, `codex`, `pi`, or empty.
    pub agent: String,
    pub head: String,
    pub summary: String,
    /// RFC 3339, as the daemon writes it.
    pub created_at: String,
    pub comments: Vec<Comment>,
}

impl Review {
    pub fn open_comments(&self) -> impl Iterator<Item = &Comment> {
        self.comments.iter().filter(|c| c.status == CommentStatus::Open)
    }
}

/// `review.state`'s answer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ReviewState {
    pub open: Vec<Review>,
    pub viewed: Vec<Mark>,
    pub unseen: bool,
}

/// The patch text of the rows from `start` to `end` among a file's rows in diff order, one line per row
/// with its marker, as the daemon quoted them when the comment was written. None when an end is not a
/// row or the run goes backwards.
pub fn span_quote(rows: &[&Row], start: (Side, u32), end: (Side, u32)) -> Option<String> {
    let index = |(side, line): (Side, u32)| {
        rows.iter().position(|row| match side {
            Side::Additions => row.new_line == line,
            Side::Deletions => row.old_line == line,
        })
    };
    let (from, to) = (index(start)?, index(end)?);
    if to < from {
        return None;
    }
    let lines: Vec<String> = rows[from..=to]
        .iter()
        .map(|row| {
            let marker = match row.kind {
                RowKind::Addition => '+',
                RowKind::Deletion => '-',
                RowKind::Context => ' ',
            };
            format!("{marker}{}", row.text)
        })
        .collect();
    Some(lines.join("\n"))
}

/// Where the view reads its diff: the daemon in the app, a fake in tests. Calls block, so the
/// view makes them on the background executor.
pub trait DiffSource: Send + Sync + 'static {
    fn changes(&self, session: &str, target: &Target) -> Result<Changes, String>;
    fn files(&self, session: &str, target: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String>;
    /// Lines `from` to `to` of `path`'s newer side, every one as context.
    fn context(&self, session: &str, target: &Target, path: &str, from: u32, to: u32) -> Result<Vec<Row>, String>;
    /// The checkout's branch refs, local and remote, for a branch diff's `against`.
    fn branches(&self, session: &str) -> Result<Vec<String>, String>;
    /// The session's viewed marks (`review.state`).
    fn viewed(&self, session: &str) -> Result<ViewedMarks, String>;
    /// Marks a file viewed at `version`, or clears it (`review.viewed`), and answers every mark.
    fn set_viewed(&self, session: &str, path: &str, version: &str, viewed: bool) -> Result<ViewedMarks, String>;
    /// The session's open agent reviews and whether the person has looked at them yet.
    fn state(&self, session: &str) -> Result<ReviewState, String>;
    /// Dismisses one comment or one whole review; answers the session's state after it.
    fn dismiss(&self, session: &str, target: Dismiss) -> Result<ReviewState, String>;
    /// Records that the person looked at the session's reviews.
    fn seen(&self, session: &str) -> Result<ReviewState, String>;
}

/// What `review.dismiss` takes: exactly one id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dismiss {
    Comment(String),
    Review(String),
}

impl Dismiss {
    fn params(&self, session: &str) -> Value {
        match self {
            Dismiss::Comment(id) => json!({ "session": session, "comment": id }),
            Dismiss::Review(id) => json!({ "session": session, "review": id }),
        }
    }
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

    fn context(&self, session: &str, target: &Target, path: &str, from: u32, to: u32) -> Result<Vec<Row>, String> {
        #[derive(Deserialize)]
        struct Context {
            rows: Vec<Row>,
        }
        let mut params = target.params(session);
        (params["path"], params["from"], params["to"]) = (json!(path), json!(from), json!(to));
        read::<Context>("diff.context", params).map(|c| c.rows)
    }

    fn branches(&self, session: &str) -> Result<Vec<String>, String> {
        #[derive(Deserialize)]
        struct Branches {
            refs: Vec<String>,
        }
        read::<Branches>("diff.branches", json!({ "session": session })).map(|b| b.refs)
    }

    fn viewed(&self, session: &str) -> Result<ViewedMarks, String> {
        read::<ReviewState>("review.state", json!({ "session": session })).map(Into::into)
    }

    fn set_viewed(&self, session: &str, path: &str, version: &str, viewed: bool) -> Result<ViewedMarks, String> {
        read::<ReviewState>("review.viewed", json!({ "session": session, "path": path, "version": version, "viewed": viewed })).map(Into::into)
    }

    fn state(&self, session: &str) -> Result<ReviewState, String> {
        read("review.state", json!({ "session": session }))
    }

    fn dismiss(&self, session: &str, target: Dismiss) -> Result<ReviewState, String> {
        read("review.dismiss", target.params(session))
    }

    fn seen(&self, session: &str) -> Result<ReviewState, String> {
        read("review.seen", json!({ "session": session }))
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

    fn context(&self, _: &str, _: &Target, _: &str, _: u32, _: u32) -> Result<Vec<Row>, String> {
        Err("no daemon in tests".into())
    }

    fn branches(&self, _: &str) -> Result<Vec<String>, String> {
        Err("no daemon in tests".into())
    }

    fn viewed(&self, _: &str) -> Result<ViewedMarks, String> {
        Err("no daemon in tests".into())
    }

    fn set_viewed(&self, _: &str, _: &str, _: &str, _: bool) -> Result<ViewedMarks, String> {
        Err("no daemon in tests".into())
    }

    fn state(&self, _: &str) -> Result<ReviewState, String> {
        Err("no daemon in tests".into())
    }

    fn dismiss(&self, _: &str, _: Dismiss) -> Result<ReviewState, String> {
        Err("no daemon in tests".into())
    }

    fn seen(&self, _: &str) -> Result<ReviewState, String> {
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
        for base in Base::ALL {
            assert_eq!(serde_json::to_value(base).unwrap(), json!(base.name()), "the picker's values are the wire names");
            assert_eq!(Base::from_name(base.name()), Some(base));
        }
    }

    #[test]
    fn a_review_state_parses_and_a_span_quotes_as_the_daemon_does() {
        let state: ReviewState = serde_json::from_value(json!({
            "machine": "local", "session": "s-1", "unseen": true, "viewed": [],
            "open": [{ "id": "rv-1", "author": "claude", "agent": "claude", "head": "abc", "summary": "ok", "created_at": "2026-12-05T02:21:49.170000000Z", "status": "open", "comments": [
                { "id": "rc-1", "review": "rv-1", "kind": "lines", "path": "a.rs", "start_side": "additions", "start_line": 2, "end_side": "additions", "end_line": 3, "quote": "+b\n c", "version": "v", "text": "t", "severity": "issue", "status": "open" },
                { "id": "rc-2", "review": "rv-1", "kind": "file", "path": "a.rs", "start_line": 0, "end_line": 0, "quote": "", "version": "", "text": "t", "severity": "note", "status": "dismissed" }
            ] }]
        }))
        .unwrap();
        assert!(state.unseen);
        let review = &state.open[0];
        assert_eq!(review.open_comments().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["rc-1"]);
        assert_eq!(review.comments[0].lines_label(), "L2-3");
        assert_eq!(review.comments[1].lines_label(), "file");
        let rows = [
            Row { kind: RowKind::Context, old_line: 1, new_line: 1, text: "a".into() },
            Row { kind: RowKind::Deletion, old_line: 2, new_line: 0, text: "x".into() },
            Row { kind: RowKind::Addition, old_line: 0, new_line: 2, text: "b".into() },
            Row { kind: RowKind::Context, old_line: 3, new_line: 3, text: "c".into() },
        ];
        let rows: Vec<&Row> = rows.iter().collect();
        assert_eq!(span_quote(&rows, (Side::Additions, 2), (Side::Additions, 3)).as_deref(), Some("+b\n c"));
        assert_eq!(span_quote(&rows, (Side::Deletions, 2), (Side::Additions, 2)).as_deref(), Some("-x\n+b"));
        assert_eq!(span_quote(&rows, (Side::Additions, 3), (Side::Additions, 2)), None);
        assert_eq!(span_quote(&rows, (Side::Additions, 9), (Side::Additions, 9)), None);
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
