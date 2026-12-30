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
    /// What one conversation turn changed. A turn's card opens it, so the base picker does not list it.
    Turn,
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
            Base::Turn => "turn",
        }
    }

    pub fn from_name(name: &str) -> Option<Base> {
        Base::ALL.into_iter().chain([Base::Turn]).find(|b| b.name() == name)
    }

    pub fn label(self) -> &'static str {
        match self {
            Base::Branch => "Branch",
            Base::Uncommitted => "Uncommitted",
            Base::Staged => "Staged",
            Base::Unstaged => "Unstaged",
            Base::LastCommit => "Last commit",
            Base::Commit => "A commit",
            Base::Turn => "A turn",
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
            Base::Turn => "What one turn of the conversation changed",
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
    /// For `turn`: the snapshots the turn began and ended at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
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
    pub body: String,
    pub author: String,
    pub time: i64,
    /// A merge, which a commit comparison shows against its first parent.
    pub merge: bool,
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
    /// Newest first.
    pub commits: Vec<CommitInfo>,
    /// The branch has older commits than `commits` lists.
    pub more_commits: bool,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Additions,
    Deletions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    /// A later review from the same author replaced it: a send leaves it out.
    Superseded,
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
    /// The `version` of the file's diff the comment was written against.
    pub version: String,
    pub text: String,
    pub severity: Option<Severity>,
    pub status: CommentStatus,
    /// The agent comment this one replies to.
    pub parent: Option<String>,
    /// The diff a person's comment was written in; an agent's comment is on its review's.
    pub target: Option<Target>,
}

impl Comment {
    pub fn start(&self) -> (Side, u32) {
        (self.start_side.unwrap_or_default(), self.start_line)
    }

    pub fn end(&self) -> (Side, u32) {
        (self.end_side.unwrap_or_default(), self.end_line)
    }

    /// `L4`, `L4-6`, `old L4`, `file`, `changes`: where the comment points.
    pub fn lines_label(&self) -> String {
        match self.kind {
            CommentKind::Lines => {}
            CommentKind::File => return "file".into(),
            CommentKind::Review => return "changes".into(),
        }
        span_label(self.start(), self.end())
    }
}

/// `L4`, `L4-6`, `old L4`, `L4 to old L6`: a run of lines.
pub fn span_label(start: (Side, u32), end: (Side, u32)) -> String {
    let old = |side: Side| if side == Side::Deletions { "old " } else { "" };
    if start.0 != end.0 {
        format!("{}L{} to {}L{}", old(start.0), start.1, old(end.0), end.1)
    } else if start.1 == end.1 {
        format!("{}L{}", old(start.0), start.1)
    } else {
        format!("{}L{}-{}", old(start.0), start.1, end.1)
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
    /// The branch's description the review wrote: Markdown with Mermaid diagrams.
    pub description: String,
    /// RFC 3339, as the daemon writes it.
    pub created_at: String,
    pub comments: Vec<Comment>,
}

impl Review {
    /// The open comments that lead a thread. `review.state` lists the answers under them in `replies`.
    pub fn open_comments(&self) -> impl Iterator<Item = &Comment> {
        self.comments.iter().filter(|c| c.status == CommentStatus::Open && c.parent.is_none())
    }
}

/// An answer in an agent comment's thread that is no longer the person's to edit: the agent's, or the person's after a send.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Reply {
    #[serde(flatten)]
    pub comment: Comment,
    /// `agent` or `human`.
    pub author_kind: String,
    pub author: String,
    pub agent: String,
}

impl Reply {
    pub fn by_agent(&self) -> bool {
        self.author_kind == "agent"
    }
}

/// `review.state`'s answer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ReviewState {
    /// The person's unsent comments.
    pub draft: Option<Review>,
    pub open: Vec<Review>,
    /// The sent and the agent's answers under the open comments, oldest first.
    pub replies: Vec<Reply>,
    pub viewed: Vec<Mark>,
    /// Earlier rounds, newest first: agent reviews whose open comments a later review from the same author replaced, each
    /// with only those comments.
    pub earlier: Vec<Review>,
    pub unseen: bool,
    pub description: Option<Description>,
}

/// The branch's description an agent's review wrote, as `review.state` gives it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Description {
    pub review: String,
    pub author: String,
    pub agent: String,
    pub head: String,
    /// RFC 3339, as the daemon writes it.
    pub created_at: String,
    pub text: String,
    pub standing: Standing,
}

/// Where the commit a description was written for stands in the branch's history now, as the session's machine reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum Standing {
    Head,
    Behind {
        commits: u32,
    },
    /// Written on another branch, or the branch was rebased or amended since.
    Elsewhere,
    /// The machine could not tell, or answered a word this build does not know.
    #[default]
    #[serde(other)]
    Unknown,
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

/// The rows a comment quoted, read back from its patch text, numbered from where the comment starts. Only the side the comment
/// starts on can be counted, so the other side's numbers stay 0, which draws no number.
pub fn quote_rows(quote: &str, (side, line): (Side, u32)) -> Vec<Row> {
    let (mut old, mut new) = match side {
        Side::Additions => (0, line),
        Side::Deletions => (line, 0),
    };
    let step = |n: &mut u32| {
        let at = *n;
        if at > 0 {
            *n += 1;
        }
        at
    };
    quote
        .lines()
        .map(|text| {
            let (kind, rest) = match text.chars().next() {
                Some('+') => (RowKind::Addition, &text[1..]),
                Some('-') => (RowKind::Deletion, &text[1..]),
                Some(' ') => (RowKind::Context, &text[1..]),
                _ => (RowKind::Context, text),
            };
            let (old_line, new_line) = match kind {
                RowKind::Addition => (0, step(&mut new)),
                RowKind::Deletion => (step(&mut old), 0),
                RowKind::Context => (step(&mut old), step(&mut new)),
            };
            Row { kind, old_line, new_line, text: rest.to_owned() }
        })
        .collect()
}

/// Where the view reads its diff: the daemon in the app, a fake in tests. Calls block, so the
/// view makes them on the background executor.
/// Why a read failed. A read for a session the daemon no longer has will fail the same way every time.
#[derive(Debug)]
pub struct ReadFailure {
    pub message: String,
    pub session_gone: bool,
}

impl From<String> for ReadFailure {
    fn from(message: String) -> Self {
        ReadFailure { message, session_gone: false }
    }
}

impl From<&str> for ReadFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl std::fmt::Display for ReadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub trait DiffSource: Send + Sync + 'static {
    /// Rises when the diff may have changed: the view reads it again then.
    fn news(&self, session: &str) -> u64 {
        crate::daemon::diff_changes(session)
    }
    /// How many files one read asks for.
    fn window(&self) -> usize {
        super::stream::WINDOW
    }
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
    fn state(&self, session: &str) -> Result<ReviewState, ReadFailure>;
    /// Dismisses one comment or one whole review; answers the session's state after it.
    fn dismiss(&self, session: &str, target: Dismiss) -> Result<ReviewState, String>;
    /// Hides the description of the session's branch (`review.clear_description`); answers the session's state after it.
    fn clear_description(&self, session: &str) -> Result<ReviewState, String>;
    /// Records that the person looked at the session's reviews.
    fn seen(&self, session: &str) -> Result<ReviewState, String>;
    /// Writes a person's comment, reply or edit into the session's draft (`review.comment`). `target` is the diff its lines count in.
    fn comment(&self, session: &str, target: &Target, write: CommentWrite) -> Result<ReviewState, String>;
    /// Deletes one unsent comment of the draft (`review.uncomment`).
    fn uncomment(&self, session: &str, comment: &str) -> Result<ReviewState, String>;
    /// Types the draft and the open agent comments into an agent (`review.send`).
    fn send(&self, session: &str, request: SendRequest) -> Result<Sent, SendError>;
    /// What the session's agent and the other places a review can go to are doing now.
    fn send_targets(&self, session: &str) -> SendTargets;
    /// Where the session's checkout is, as the session rows last said. None for a source that must not give it, as a share's guest.
    fn checkout(&self, _session: &str) -> Option<Checkout> {
        None
    }
    /// The open GitHub pull request of the session's branch, as the session rows last said.
    fn pull(&self, session: &str) -> Option<SessionPull>;
    /// Posts comments to the pull request as one review, or with `dry_run` only checks them (`review.publish`).
    fn publish(&self, session: &str, request: PublishRequest) -> Result<Published, PublishError>;
}

/// What `review.comment` writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommentWrite {
    New {
        kind: CommentKind,
        path: Option<String>,
        start: Option<(Side, u32)>,
        end: Option<(Side, u32)>,
        version: Option<String>,
        text: String,
    },
    /// A reply to an open agent comment.
    Reply {
        parent: String,
        text: String,
    },
    /// New text for a draft comment.
    Edit {
        id: String,
        text: String,
    },
}

impl CommentWrite {
    fn params(&self, session: &str, target: &Target) -> Value {
        match self {
            CommentWrite::New { kind, path, start, end, version, text } => {
                let mut params = target.params(session);
                params["kind"] = json!(kind);
                params["text"] = json!(text);
                if let Some(path) = path {
                    params["path"] = json!(path);
                }
                if let Some((side, line)) = start {
                    (params["start_side"], params["start_line"]) = (json!(side), json!(line));
                }
                if let Some((side, line)) = end {
                    (params["end_side"], params["end_line"]) = (json!(side), json!(line));
                }
                if let Some(version) = version {
                    params["version"] = json!(version);
                }
                params
            }
            CommentWrite::Reply { parent, text } => json!({ "session": session, "parent": parent, "text": text }),
            CommentWrite::Edit { id, text } => json!({ "session": session, "id": id, "text": text }),
        }
    }
}

/// Where a send goes: `to` names another session (a chat), `agent` an agent of this one. With neither, the send goes to the agent that
/// changed last (`SendTargets::agent`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendRequest {
    pub note: Option<String>,
    pub to: Option<String>,
    pub agent: Option<String>,
}

impl SendRequest {
    fn params(&self, session: &str) -> Value {
        let mut params = json!({ "session": session });
        for (key, value) in [("note", &self.note), ("to", &self.to), ("agent", &self.agent)] {
            if let Some(value) = value.as_ref().filter(|v| !v.trim().is_empty()) {
                params[key] = json!(value);
            }
        }
        params
    }
}

/// `review.send`'s answer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Sent {
    /// The terminal the text went to.
    pub address: String,
    /// The pieces of feedback the text held.
    pub sent: u32,
    pub text: String,
}

/// A send that failed. `text` is the formatted feedback when the daemon could not type it, so the person can copy it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendError {
    pub message: String,
    pub text: Option<String>,
}

impl From<String> for SendError {
    fn from(message: String) -> Self {
        SendError { message, text: None }
    }
}

/// One other place a review can go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendTarget {
    pub label: String,
    /// Set for another session on the same machine, such as a chat.
    pub to: Option<String>,
    /// Set for another agent of this session, by its name.
    pub agent: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendTargets {
    /// The agent a send with no other place goes to: the one that changed last. None when the session has no agent running.
    pub agent: Option<String>,
    /// That agent waits on a prompt: an Enter typed now would answer it.
    pub blocked: bool,
    pub others: Vec<SendTarget>,
}

impl SendTargets {
    /// Reads them from the session rows the app holds: the session's other running agents, then the chats on its machine.
    pub fn of(session: &str, rows: &std::collections::BTreeMap<String, Value>) -> SendTargets {
        let Some(row) = rows.get(session) else { return SendTargets::default() };
        let machine = row["machine"].as_str().unwrap_or("local");
        let agent = crate::sessions::agents::last_active(row);
        let blocked = agent.as_deref().and_then(|name| crate::sessions::agents::named(row, name)?["status"].as_str()) == Some("blocked");
        let agents = crate::sessions::agents::of(row)
            .iter()
            .filter(|a| crate::sessions::agents::is_running(a))
            .filter_map(|a| a["name"].as_str())
            .filter(|name| Some(*name) != agent.as_deref())
            .map(|name| SendTarget { label: name.to_owned(), to: None, agent: Some(name.to_owned()) });
        let chats = rows
            .iter()
            .filter(|(id, other)| id.as_str() != session && other["kind"] == "chat" && other["machine"].as_str().unwrap_or("local") == machine && other["state"] == "active")
            .map(|(id, other)| SendTarget { label: other["name"].as_str().unwrap_or(id).to_owned(), to: Some(id.clone()), agent: None });
        let others = agents.chain(chats).collect();
        SendTargets { agent, blocked, others }
    }
}

/// The verdict of a review posted to GitHub (`review.publish`'s `event`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishEvent {
    #[default]
    Comment,
    Approve,
    RequestChanges,
    /// The review stays unsubmitted on GitHub, for the person to finish there.
    Pending,
}

impl PublishEvent {
    pub const ALL: [PublishEvent; 4] = [PublishEvent::Comment, PublishEvent::Approve, PublishEvent::RequestChanges, PublishEvent::Pending];

    pub fn label(self) -> &'static str {
        match self {
            PublishEvent::Comment => "Comment",
            PublishEvent::Approve => "Approve",
            PublishEvent::RequestChanges => "Request changes",
            PublishEvent::Pending => "Pending (finish on GitHub)",
        }
    }
}

/// What `review.publish` takes. `comments` are ids as `review.state` names them. An empty list is the op's default, every
/// draft comment not on the pull request yet, so a post always names the comments it means.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishRequest {
    pub comments: Vec<String>,
    pub event: PublishEvent,
    pub body: Option<String>,
    pub dry_run: bool,
}

impl PublishRequest {
    fn params(&self, session: &str) -> Value {
        // Always the ids: an absent list would mean every draft comment, not the ones the person ticked.
        let mut params = json!({ "session": session, "event": self.event, "comments": self.comments });
        if let Some(body) = self.body.as_ref().filter(|b| !b.trim().is_empty()) {
            params["body"] = json!(body.trim());
        }
        if self.dry_run {
            params["dry_run"] = json!(true);
        }
        params
    }
}

/// The pull request of a session's branch that a review can go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPull {
    pub number: u64,
}

impl SessionPull {
    /// Reads it from the session rows the app holds: an open pull request whose address is GitHub's (`/pull/7`; Gitea and
    /// Forgejo say `/pulls/7`). The daemon is the real gate: it refuses any other forge.
    pub fn of(session: &str, rows: &std::collections::BTreeMap<String, Value>) -> Option<SessionPull> {
        let pr = rows.get(session)?.get("pr").filter(|pr| pr.is_object())?;
        let github = pr["url"].as_str().is_some_and(|url| url.contains("/pull/"));
        if pr["state"] == "open" && github { Some(SessionPull { number: pr["number"].as_u64()? }) } else { None }
    }
}

/// A session's checkout: its folder on its machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    pub machine: String,
    pub root: String,
}

impl Checkout {
    pub fn of(session: &str, rows: &std::collections::BTreeMap<String, Value>) -> Option<Checkout> {
        let row = rows.get(session)?;
        let root = row["path"].as_str().filter(|path| !path.trim().is_empty())?;
        Some(Checkout { machine: row["machine"].as_str().unwrap_or(crate::daemon::LOCAL_MACHINE).to_owned(), root: root.to_owned() })
    }

    /// The absolute path of a file of the diff, in the form Drive's Copy path gives.
    pub fn path_text(&self, path: &str) -> String {
        crate::drive_view::path_text(&self.machine, self.machine == crate::daemon::LOCAL_MACHINE, &self.root, path)
    }
}

/// `review.publish`'s answer, as far as the dialog reads it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Published {
    pub pr: PublishedPull,
    /// The checkout's commits that the pull request's head does not have. None when the checkout does not have that head.
    pub unpushed: Option<u32>,
    pub head_differs: bool,
    /// Comments that go in the review's summary, as their lines are not rows of the pull request's diff.
    pub outside: Vec<PublishedOutside>,
    /// Comments that already went to this pull request.
    pub posted_before: Vec<String>,
    /// The posted review's page. Absent with a dry run.
    pub review_url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PublishedPull {
    pub number: u64,
    /// `owner/name`.
    pub repo: String,
    /// The branch the pull request merges into.
    pub base_ref: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PublishedOutside {
    pub comment: String,
}

/// A publish that failed: the daemon's message, and its hint (`gh auth login --hostname github.com`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishError {
    pub message: String,
    pub hint: String,
}

impl From<String> for PublishError {
    fn from(message: String) -> Self {
        PublishError { message, hint: String::new() }
    }
}

/// The comment's id without its machine (`box/rc-1` is `rc-1`): an answer may name a comment bare or qualified.
pub fn bare_id(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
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

/// The formatted feedback a refused send carries in its error, so the person can still copy it.
fn error_text(error: &ktrlr_proto::RpcError) -> Option<String> {
    error.data.detail.as_ref()?["text"].as_str().map(str::to_owned)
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

    fn state(&self, session: &str) -> Result<ReviewState, ReadFailure> {
        let reply = crate::daemon::call("review.state", json!({ "session": session })).map_err(|e| ReadFailure { session_gone: e.kind() == ktrlr_proto::ErrorKind::NotFound, message: e.message })?;
        serde_json::from_value(reply).map_err(|e| format!("review.state answered something unreadable: {e}").into())
    }

    fn dismiss(&self, session: &str, target: Dismiss) -> Result<ReviewState, String> {
        read("review.dismiss", target.params(session))
    }

    fn clear_description(&self, session: &str) -> Result<ReviewState, String> {
        read("review.clear_description", json!({ "session": session }))
    }

    fn seen(&self, session: &str) -> Result<ReviewState, String> {
        read("review.seen", json!({ "session": session }))
    }

    fn comment(&self, session: &str, target: &Target, write: CommentWrite) -> Result<ReviewState, String> {
        read("review.comment", write.params(session, target))
    }

    fn uncomment(&self, session: &str, comment: &str) -> Result<ReviewState, String> {
        read("review.uncomment", json!({ "session": session, "comment": comment }))
    }

    fn send(&self, session: &str, request: SendRequest) -> Result<Sent, SendError> {
        let reply = crate::daemon::call("review.send", request.params(session)).map_err(|e| SendError { text: error_text(&e), message: e.message })?;
        serde_json::from_value(reply).map_err(|e| SendError::from(format!("review.send answered something unreadable: {e}")))
    }

    fn send_targets(&self, session: &str) -> SendTargets {
        crate::daemon::with_sessions(|s| SendTargets::of(session, &s.items))
    }

    fn checkout(&self, session: &str) -> Option<Checkout> {
        crate::daemon::with_sessions(|s| Checkout::of(session, &s.items))
    }

    fn pull(&self, session: &str) -> Option<SessionPull> {
        crate::daemon::with_sessions(|s| SessionPull::of(session, &s.items))
    }

    fn publish(&self, session: &str, request: PublishRequest) -> Result<Published, PublishError> {
        let reply = crate::daemon::call("review.publish", request.params(session)).map_err(|e| PublishError { message: e.message, hint: e.data.hint })?;
        serde_json::from_value(reply).map_err(|e| PublishError::from(format!("review.publish answered something unreadable: {e}")))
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

    fn state(&self, _: &str) -> Result<ReviewState, ReadFailure> {
        Err("no daemon in tests".into())
    }

    fn dismiss(&self, _: &str, _: Dismiss) -> Result<ReviewState, String> {
        Err("no daemon in tests".into())
    }

    fn clear_description(&self, _: &str) -> Result<ReviewState, String> {
        Err("no daemon in tests".into())
    }

    fn seen(&self, _: &str) -> Result<ReviewState, String> {
        Err("no daemon in tests".into())
    }

    fn comment(&self, _: &str, _: &Target, _: CommentWrite) -> Result<ReviewState, String> {
        Err("no daemon in tests".into())
    }

    fn uncomment(&self, _: &str, _: &str) -> Result<ReviewState, String> {
        Err("no daemon in tests".into())
    }

    fn send(&self, _: &str, _: SendRequest) -> Result<Sent, SendError> {
        Err("no daemon in tests".to_owned().into())
    }

    fn send_targets(&self, _: &str) -> SendTargets {
        SendTargets::default()
    }

    fn pull(&self, _: &str) -> Option<SessionPull> {
        None
    }

    fn publish(&self, _: &str, _: PublishRequest) -> Result<Published, PublishError> {
        Err(PublishError::from("no daemon in tests".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_flattens_beside_the_session_and_reads_back_from_props() {
        let target = Target { base: Base::Commit, against: None, commit: Some("abc".into()), ..Target::default() };
        assert_eq!(target.params("box/s-1"), json!({ "base": "commit", "commit": "abc", "session": "box/s-1" }));
        assert_eq!(Target::from_props(&json!({ "target": { "base": "last_commit" } })).base, Base::LastCommit);
        assert_eq!(Target::from_props(&json!({})), Target::default(), "a pane without a target reads the branch");
        for base in Base::ALL {
            assert_eq!(serde_json::to_value(base).unwrap(), json!(base.name()), "the picker's values are the wire names");
            assert_eq!(Base::from_name(base.name()), Some(base));
        }
    }

    #[test]
    fn a_quote_reads_back_as_rows_numbered_on_the_side_it_starts() {
        let rows = quote_rows("+let a = 1;\n b();\n-old();\n+new();", (Side::Additions, 10));
        let shape: Vec<(RowKind, u32, u32, &str)> = rows.iter().map(|r| (r.kind, r.old_line, r.new_line, r.text.as_str())).collect();
        assert_eq!(shape, [(RowKind::Addition, 0, 10, "let a = 1;"), (RowKind::Context, 0, 11, "b();"), (RowKind::Deletion, 0, 0, "old();"), (RowKind::Addition, 0, 12, "new();")]);
        let removed = quote_rows("-gone();\n kept();", (Side::Deletions, 4));
        assert_eq!(removed.iter().map(|r| (r.old_line, r.new_line)).collect::<Vec<_>>(), [(4, 0), (5, 0)]);
        assert!(quote_rows("", (Side::Additions, 1)).is_empty());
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
    fn a_threads_answers_parse_as_the_daemon_sends_them() {
        let state: ReviewState = serde_json::from_value(json!({
            "machine": "local", "session": "s-1", "unseen": false, "viewed": [], "open": [],
            "replies": [
                { "id": "local/rc-2", "review": "local/rv-d", "parent": "local/rc-1", "kind": "lines", "path": "a.rs", "start_side": "additions", "start_line": 6, "end_side": "additions", "end_line": 6, "quote": "", "version": "", "text": "mine", "status": "sent", "target": { "base": "branch" }, "created_at": "2026-12-06T16:09:29.348869000Z", "author_kind": "human", "author": "me", "agent": "" },
                { "id": "local/rc-3", "review": "local/rv-1", "parent": "local/rc-1", "kind": "lines", "path": "a.rs", "start_line": 6, "end_line": 6, "quote": "+x", "version": "v", "text": "done", "status": "open", "created_at": "2026-12-06T16:09:31.000000000Z", "author_kind": "agent", "author": "claude", "agent": "claude" }
            ]
        }))
        .unwrap();
        assert_eq!(
            state.replies.iter().map(|r| (r.comment.id.as_str(), r.comment.parent.as_deref(), r.by_agent())).collect::<Vec<_>>(),
            [("local/rc-2", Some("local/rc-1"), false), ("local/rc-3", Some("local/rc-1"), true)]
        );
    }

    #[test]
    fn a_draft_with_its_replies_parses_and_the_writes_flatten_beside_the_target() {
        let state: ReviewState = serde_json::from_value(json!({
            "machine": "local", "session": "s-1", "unseen": false, "viewed": [], "open": [],
            "draft": { "id": "rv-d", "status": "draft", "comments": [
                { "id": "rc-1", "review": "rv-d", "kind": "lines", "path": "a.rs", "start_side": "deletions", "start_line": 2, "end_side": "deletions", "end_line": 4, "quote": "-x", "version": "v9", "text": "mine", "status": "open", "target": { "base": "commit", "commit": "abc" } },
                { "id": "rc-2", "review": "rv-d", "parent": "rc-9", "kind": "review", "start_line": 0, "end_line": 0, "quote": "", "version": "", "text": "reply", "status": "open" }
            ] }
        }))
        .unwrap();
        let comments = &state.draft.as_ref().unwrap().comments;
        assert_eq!((comments[0].version.as_str(), comments[0].lines_label()), ("v9", "old L2-4".to_owned()));
        assert_eq!(comments[0].target, Some(Target { base: Base::Commit, against: None, commit: Some("abc".into()), ..Target::default() }));
        assert_eq!((comments[1].parent.as_deref(), comments[1].lines_label(), comments[1].target.clone()), (Some("rc-9"), "changes".to_owned(), None));

        let target = Target { base: Base::Staged, ..Target::default() };
        let lines =
            CommentWrite::New { kind: CommentKind::Lines, path: Some("a.rs".into()), start: Some((Side::Deletions, 2)), end: Some((Side::Additions, 4)), version: Some("v9".into()), text: "t".into() };
        assert_eq!(
            lines.params("s-1", &target),
            json!({ "session": "s-1", "base": "staged", "kind": "lines", "path": "a.rs", "start_side": "deletions", "start_line": 2, "end_side": "additions", "end_line": 4, "version": "v9", "text": "t" })
        );
        let review = CommentWrite::New { kind: CommentKind::Review, path: None, start: None, end: None, version: None, text: "t".into() };
        assert_eq!(review.params("s-1", &Target::default()), json!({ "session": "s-1", "base": "branch", "kind": "review", "text": "t" }));
        assert_eq!(
            CommentWrite::Reply { parent: "rc-9".into(), text: "t".into() }.params("s-1", &target),
            json!({ "session": "s-1", "parent": "rc-9", "text": "t" }),
            "a reply takes its place from the comment, not a target"
        );
        assert_eq!(CommentWrite::Edit { id: "rc-1".into(), text: "t".into() }.params("s-1", &target), json!({ "session": "s-1", "id": "rc-1", "text": "t" }));
        let send = SendRequest { note: Some("n".into()), to: Some(" ".into()), agent: Some("codex".into()) };
        assert_eq!(send.params("s-1"), json!({ "session": "s-1", "note": "n", "agent": "codex" }), "an empty place is left out");
    }

    #[test]
    fn the_places_a_review_can_go_come_from_the_session_rows() {
        let rows: std::collections::BTreeMap<String, Value> = [
            (
                "s-1",
                json!({ "kind": "code", "machine": "local", "state": "active", "agents": [
                { "name": "codex", "state": "running", "view": "terminal", "status": "idle", "active_at": "2026-12-16T10:00:00.000000000Z" },
                { "name": "claude", "state": "running", "view": "conversation", "status": "blocked", "active_at": "2026-12-16T11:00:00.000000000Z" },
                { "name": "pi", "state": "closed", "view": "terminal", "active_at": "2026-12-16T12:00:00.000000000Z" } ] }),
            ),
            ("s-2", json!({ "kind": "chat", "machine": "local", "state": "active", "name": "notes" })),
            ("s-3", json!({ "kind": "chat", "machine": "local", "state": "stopped", "name": "asleep" })),
            ("s-4", json!({ "kind": "code", "machine": "local", "state": "active", "name": "other code" })),
            ("box/s-5", json!({ "kind": "chat", "machine": "box", "state": "active", "name": "elsewhere" })),
        ]
        .into_iter()
        .map(|(id, row)| (id.to_owned(), row))
        .collect();
        let targets = SendTargets::of("s-1", &rows);
        assert_eq!(targets.agent.as_deref(), Some("claude"), "the agent that changed last, in the conversation view too");
        assert!(targets.blocked, "that agent's status is the send's blocked");
        let places: Vec<(&str, Option<&str>, Option<&str>)> = targets.others.iter().map(|t| (t.label.as_str(), t.to.as_deref(), t.agent.as_deref())).collect();
        assert_eq!(places, [("codex", None, Some("codex")), ("notes", Some("s-2"), None)], "another running agent (not a closed one) and the active chats of the same machine");
        assert_eq!(SendTargets::of("s-9", &rows), SendTargets::default());
    }

    #[test]
    fn a_checkouts_path_names_another_machine_and_a_session_without_a_folder_has_none() {
        let rows = [
            ("s-1", json!({ "machine": "local", "path": "/r/app" })),
            ("box/s-2", json!({ "machine": "box", "path": "/w/app" })),
            ("win/s-3", json!({ "machine": "win", "path": "C:\\w\\app" })),
            ("s-4", json!({ "machine": "local", "path": "" })),
        ]
        .into_iter()
        .map(|(id, row)| (id.to_owned(), row))
        .collect();
        let text = |session: &str| Checkout::of(session, &rows).map(|c| c.path_text("src/a.rs"));
        assert_eq!(text("s-1").as_deref(), Some("/r/app/src/a.rs"));
        assert_eq!(text("box/s-2").as_deref(), Some("box:/w/app/src/a.rs"));
        assert_eq!(text("win/s-3").as_deref(), Some("win:C:\\w\\app\\src\\a.rs"));
        assert_eq!((text("s-4"), text("s-9")), (None, None));
    }

    #[test]
    fn a_publish_names_its_comments_and_leaves_out_what_is_unset() {
        let all = PublishRequest { comments: vec!["box/rc-1".into(), "box/rc-2".into()], event: PublishEvent::RequestChanges, body: Some("  Please look.  ".into()), dry_run: false };
        assert_eq!(all.params("box/s-1"), json!({ "session": "box/s-1", "event": "request_changes", "comments": ["box/rc-1", "box/rc-2"], "body": "Please look." }));
        let dry = PublishRequest { comments: Vec::new(), event: PublishEvent::Approve, body: Some(" ".into()), dry_run: true };
        assert_eq!(dry.params("s-1"), json!({ "session": "s-1", "event": "approve", "comments": [], "dry_run": true }), "an empty list posts no comment");
        let published: Published = serde_json::from_value(json!({
            "machine": "local", "session": "s-1", "pr": { "number": 7, "url": "u", "host": "github.com", "repo": "acme/web", "base_ref": "release/1.4", "head_sha": "abc" },
            "local_head": "abc", "unpushed": 2, "head_differs": true, "inline": [], "files": [], "skipped": [], "in_body": [], "posted_before": ["rc-1"], "body": "b", "event": "comment", "requests": [], "dry_run": true,
            "outside": [{ "comment": "rc-2", "path": "a.rs", "start_line": 1, "end_line": 2, "reason": "not_in_diff" }]
        }))
        .unwrap();
        assert_eq!((published.pr.number, published.pr.base_ref.as_str(), published.unpushed, published.head_differs), (7, "release/1.4", Some(2), true));
        assert_eq!((published.outside[0].comment.as_str(), published.posted_before.as_slice(), published.review_url.as_deref()), ("rc-2", ["rc-1".to_owned()].as_slice(), None));
        assert_eq!((bare_id("box/rc-1"), bare_id("rc-1")), ("rc-1", "rc-1"));
    }

    #[test]
    fn a_session_has_a_pull_to_post_to_only_when_it_is_open_on_github() {
        let rows: std::collections::BTreeMap<String, Value> = [
            ("s-1", json!({ "pr": { "number": 7, "url": "https://github.com/acme/web/pull/7", "state": "open" } })),
            ("s-2", json!({ "pr": { "number": 8, "url": "https://github.com/acme/web/pull/8", "state": "merged" } })),
            ("s-3", json!({ "pr": { "number": 9, "url": "https://git.example.com/acme/web/pulls/9", "state": "open" } })),
            ("s-4", json!({ "pr": null })),
            ("s-5", json!({})),
        ]
        .into_iter()
        .map(|(id, row)| (id.to_owned(), row))
        .collect();
        let numbers: Vec<Option<u64>> = ["s-1", "s-2", "s-3", "s-4", "s-5", "s-9"].map(|id| SessionPull::of(id, &rows).map(|p| p.number)).to_vec();
        assert_eq!(numbers, [Some(7), None, None, None, None, None]);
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
        let file: FileDiff = serde_json::from_value(
            json!({ "path": "a.rs", "state": "text", "version": "v", "hunks": [{ "header": "@@ -1 +1 @@", "rows": [{ "kind": "addition", "old_line": 0, "new_line": 1, "text": "x" }] }] }),
        )
        .unwrap();
        assert_eq!(file.hunks[0].rows[0].kind, RowKind::Addition);
    }
}
