//! Wire types of the review ops: they are serialized as they are and their doc comments become the schema text.

use gitdiff::{Side, Target};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use ktrlr_kernel::{LOCAL_MACHINE, Timestamp};

macro_rules! text_enum {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

/// What a comment is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommentKind {
    /// A run of rows in one file.
    #[default]
    Lines,
    /// One file as a whole: no rows.
    File,
    /// The changes as a whole: no file.
    Review,
    /// A rectangle of an image in Drive: `region`, in the image's own pixels.
    Region,
    /// Text or an element of an HTML document in Drive, as the page renders it: `quote` and `anchor`. Its lines are those
    /// of the quote in the HTML source, or 0 when the source does not have the quote as it renders (tags or entities in it).
    Element,
}
text_enum!(CommentKind { Lines => "lines", File => "file", Review => "review", Region => "region", Element => "element" });

/// Where an `element` comment sits in an HTML document's rendered page, so the page finds it again after the file changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Anchor {
    /// A CSS selector that matched one element when the comment was written: the element the quote is in, or the one
    /// clicked.
    pub selector: String,
    /// That element's tag name, lower case.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
    /// Up to 32 characters of the page's text just before the quote, which tell apart a quote that occurs more than once.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// Up to 32 characters of the page's text just after the quote.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suffix: String,
}

/// A rectangle of an image, in the image's own pixels from its top-left corner: never in a view's scaled pixels, so
/// the same region covers the same pixels at any zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    /// Width, at least 1.
    pub w: u32,
    /// Height, at least 1.
    pub h: u32,
}

/// How much an agent's comment matters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Wrong behavior or a gap that hides a bug.
    Issue,
    #[default]
    Suggestion,
    /// An observation that needs no change.
    Note,
}
text_enum!(Severity { Issue => "issue", Suggestion => "suggestion", Note => "note" });

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    Human,
    Agent,
}
text_enum!(AuthorKind { Human => "human", Agent => "agent" });

/// Where a review stands. A person has at most one `draft` per session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    /// A person's unsent comments.
    Draft,
    /// An agent's review that still waits for the person.
    Open,
    /// Its comments went to the agent.
    Sent,
    /// The person dismissed it, or `review.clear` did.
    Dismissed,
    /// A later review from the same author replaced what was still open of it. It stays readable in `ReviewState::earlier`.
    Superseded,
}
text_enum!(ReviewStatus { Draft => "draft", Open => "open", Sent => "sent", Dismissed => "dismissed", Superseded => "superseded" });

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    Open,
    Sent,
    Accepted,
    Dismissed,
    /// A later review from the same author replaced it before it was sent: a send leaves it out.
    Superseded,
}
text_enum!(CommentStatus { Open => "open", Sent => "sent", Accepted => "accepted", Dismissed => "dismissed", Superseded => "superseded" });

/// One comment of a review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Comment {
    /// `rc-xxxxxxxx`; `box/rc-xxxxxxxx` for another machine's.
    pub id: String,
    /// The review it belongs to.
    pub review: String,
    /// The comment this one replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub kind: CommentKind,
    /// The file, for `lines` and `file` comments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Which side the first line counts on; only for `lines`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_side: Option<Side>,
    pub start_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_side: Option<Side>,
    pub end_line: u32,
    /// The rows as they read when the comment was written, as patch text. A view compares it with the rows now to see that the lines moved.
    pub quote: String,
    /// The `version` of the file's diff the comment was written against.
    pub version: String,
    pub text: String,
    /// Set on an agent's comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    pub status: CommentStatus,
    /// The diff a person's comment was written in: its lines count in this diff. An agent's comment is on its review's `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    /// When the comment was written. Comments from before the column existed have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<Timestamp>,
    /// The rectangle of a `region` comment on an image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<Region>,
    /// Where an `element` comment is in the rendered HTML page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    /// A `region` comment's pixels as a PNG file on the document's machine, which `drive.comments` writes: an absolute
    /// path for programs of that machine. Not stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<String>,
    /// Set on a comment of a Ktrlr Cloud thread: who wrote it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudComment>,
}

/// Where a review came from when it is a Ktrlr Cloud thread that `cloud.pull_comments` copied in. The server keeps the
/// thread: replying and resolving go there (`cloud.reply`, `cloud.resolve`), and the next pull brings the change back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudThread {
    /// The server's address.
    pub server: String,
    /// The document's id on the server.
    pub document: String,
    /// The thread's id on the server: what `cloud.reply` and `cloud.resolve` take.
    pub thread: String,
    /// The document's page on the server.
    pub url: String,
    /// The quoted text is no longer in the document as the server has it.
    #[serde(default)]
    pub outdated: bool,
    /// Who resolved the thread. Absent while it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
}

/// Who wrote a comment of a Ktrlr Cloud thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudComment {
    /// The comment's id on the server.
    pub id: String,
    /// The author's display name.
    pub author: String,
    /// The badge of an agent that wrote it through an API token: the session's name, or the token's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The author deleted the thread's first comment; its replies keep their place under it.
    #[serde(default)]
    pub deleted: bool,
}

/// A document's threads on a Ktrlr Cloud server, as `cloud.pull_comments` hands them to the document's machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudThreads {
    pub server: String,
    /// The document's id on the server.
    pub document: String,
    /// The document's page on the server.
    pub url: String,
    /// The SHA-256 of the content the server's anchors refer to.
    pub version: String,
    /// Every thread the server has for the document: a thread that is not here was deleted there.
    pub threads: Vec<CloudThreadIn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudThreadIn {
    pub id: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 1-based lines of the file, front matter included, and the quoted text. Absent for a thread on the whole document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<CloudAnchor>,
    #[serde(default)]
    pub outdated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    pub created_at: Timestamp,
    /// Oldest first; the first one opened the thread.
    pub comments: Vec<CloudCommentIn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudAnchor {
    pub start_line: u32,
    pub end_line: u32,
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudCommentIn {
    pub id: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The author's account id on the server, so the hub tells its own account's comments from other people's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    pub body: String,
    #[serde(default)]
    pub deleted: bool,
    pub created_at: Timestamp,
}

/// A comment a pull brought in that the document's machine did not have yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudNews {
    /// The thread's id on the server.
    pub thread: String,
    /// The comment's id on the server.
    pub comment: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub text: String,
}

/// What a review is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    /// A session's changes.
    #[default]
    Diff,
    /// A document in a Drive project.
    Doc,
}
text_enum!(Subject { Diff => "diff", Doc => "doc" });

/// A document in a Drive project.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct DocRef {
    /// The Drive project folder, such as `hay-kot/ktrlr`.
    pub project: String,
    /// The document's path in the project.
    pub path: String,
}

/// A review of a session's diff or of a document, with its comments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Review {
    /// `rv-xxxxxxxx`; `box/rv-xxxxxxxx` for another machine's.
    pub id: String,
    /// The machine whose session this reviews.
    pub machine: String,
    pub session: String,
    /// The session's `owner/repo` when the review was written. It stays after the session goes, so a history query by repository finds it.
    pub repo: String,
    pub author_kind: AuthorKind,
    /// A free label: `claude`, `codex`, a person's name.
    pub author: String,
    /// The agent that wrote it (`claude`, `codex`, `pi`), or empty when unknown.
    pub agent: String,
    /// The session that wrote it, set only when the daemon proved the caller by its `KTRLR_TOKEN`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_session: Option<String>,
    /// The session's HEAD commit when the review was written.
    pub head: String,
    pub target: Target,
    pub summary: String,
    pub status: ReviewStatus,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<Timestamp>,
    pub comments: Vec<Comment>,
    /// What the review is about. A `doc` review has no session and its `target` holds no meaning.
    #[serde(default)]
    pub subject: Subject,
    /// The document, for a `doc` review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<DocRef>,
    /// For a review of a Drive image with `region` comments: the image with each region outlined and numbered in the
    /// comments' order, as a PNG file on the document's machine, which `drive.comments` writes. Not stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marked: Option<String>,
    /// Set on a Ktrlr Cloud thread that `cloud.pull_comments` copied in. Its status is `open`, or `dismissed` once
    /// resolved on the server; its author is the thread's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudThread>,
    /// What the branch changes and why, as Markdown with Mermaid diagrams: the pull-request description an agent's review
    /// of a diff writes. Empty for every other review.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// One answer in the thread under an agent's comment, with who wrote it. The comment's own fields sit at the top level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reply {
    #[serde(flatten)]
    pub comment: Comment,
    /// Who wrote the review the reply belongs to: `human` for the person's sent replies, `agent` for the agent's.
    pub author_kind: AuthorKind,
    /// The review's author label: the agent's name, or the person's.
    pub author: String,
    /// The agent that wrote the review, or empty.
    pub agent: String,
}

/// A file's diff the person marked as read, and the version it had.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Viewed {
    pub path: String,
    pub version: String,
}

/// What a session's review view needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewState {
    pub machine: String,
    pub session: String,
    /// The person's unsent comments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Review>,
    /// Agent reviews that are still open, oldest first, each with all its comments and their status.
    pub open: Vec<Review>,
    /// The thread under each open agent comment, apart from the person's unsent replies (those stay in `draft`): the agent's replies
    /// (`open` or `sent`) and the person's sent replies, oldest first. A reply's `parent` is the agent comment it answers. The
    /// agent's replies are not in `open`'s comments.
    #[serde(default)]
    pub replies: Vec<Reply>,
    pub viewed: Vec<Viewed>,
    /// Earlier rounds: agent reviews whose open comments a later review from the same author replaced, newest first, each
    /// with only those comments (status `superseded`). A send leaves them out; they stay for the person to read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<Review>,
    /// An open agent review is newer than the last time the person looked.
    pub unseen: bool,
    /// The branch's description: the newest one an agent's review of the diff wrote, whatever became of that review since, so
    /// it stays after the review's threads are resolved or sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<Description>,
}

/// A branch's description and the review that wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Description {
    /// The review that wrote it: `rv-xxxxxxxx`, `box/rv-xxxxxxxx` for another machine's.
    pub review: String,
    pub author: String,
    pub agent: String,
    /// The session's HEAD commit when it was written.
    pub head: String,
    pub created_at: Timestamp,
    /// Markdown with Mermaid diagrams.
    pub text: String,
    /// The branch the session's checkout was on when it was written. Empty for a detached HEAD, and for a description written
    /// before reviews recorded the branch.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    /// Where `head` stands in the history of the branch the checkout is on now.
    #[serde(default)]
    pub standing: Standing,
}

/// Where the commit a description was written for stands in the branch's history now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum Standing {
    /// The machine could not tell: the session has no checkout, or git did not answer in time.
    #[default]
    Unknown,
    /// It was written for the branch's head.
    Head,
    /// It was written for an older commit of the branch, and `commits` came after it.
    Behind { commits: u32 },
    /// Its commit is not in the branch's history: it was written on another branch, or the branch was rebased or amended since.
    Elsewhere,
}

/// What the session tree needs to mark a session: counts, not rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Summary {
    pub machine: String,
    pub session: String,
    /// Comments of open agent reviews that still wait for the person.
    pub open: u32,
    pub unseen: bool,
}

/// An agent review to store. The daemon has checked it and quoted its rows.
#[derive(Clone, Debug)]
pub struct NewReview {
    pub session: String,
    pub repo: String,
    pub author: String,
    pub agent: String,
    pub author_session: Option<String>,
    pub head: String,
    pub target: Target,
    pub summary: String,
    pub description: String,
    /// The branch the checkout is on, or empty for a detached HEAD.
    pub branch: String,
    pub comments: Vec<NewComment>,
}

#[derive(Clone, Debug)]
pub struct NewComment {
    pub kind: CommentKind,
    pub path: Option<String>,
    pub start: Option<(Side, u32)>,
    pub end: Option<(Side, u32)>,
    pub quote: String,
    pub version: String,
    pub text: String,
    pub severity: Severity,
}

/// A person's comment to add to the session's draft. The daemon has checked it and quoted its rows.
#[derive(Clone, Debug)]
pub struct NewDraftComment {
    pub session: String,
    /// The session's `owner/repo`, for a draft this comment starts.
    pub repo: String,
    /// The session's HEAD, for a draft this comment starts.
    pub head: String,
    /// The agent comment this one replies to. A reply takes its file and lines from it.
    pub parent: Option<String>,
    pub kind: CommentKind,
    pub path: Option<String>,
    pub start: Option<(Side, u32)>,
    pub end: Option<(Side, u32)>,
    pub quote: String,
    pub version: String,
    pub text: String,
    pub target: Target,
}

/// What `Store::list` keeps. An empty `status` keeps every status.
#[derive(Clone, Debug, Default)]
pub struct ListFilter {
    pub session: Option<String>,
    pub repo: Option<String>,
    pub status: Vec<ReviewStatus>,
    pub author: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("{0}")]
    NotFound(String),
    /// The write does not fit the rows as they are, such as a reply to a comment that is no longer open.
    #[error("{0}")]
    Conflict(String),
    /// The input itself is wrong, whatever the rows hold: an empty comment, lines that end before they start.
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Open(#[from] ktrlr_kernel::db::OpenError),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}
