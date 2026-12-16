//! Reviews of a session's diff. An agent puts a review (a summary and comments on rows of the branch's diff); the person
//! reads it inline in the diff pane, dismisses what they disagree with and sends the rest back. Each machine keeps the
//! reviews of its own sessions.

use crate::invalid;
use clap::{Args, ValueEnum};
use gitdiff::Side;
use ktrlr_proto::RpcError;
use reviews::{CommentKind, Review, ReviewState, ReviewStatus, Severity};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::diff::{DiffTargetIn, need_session};
use crate::core::machines::MachineStatus;
use crate::core::runs::check_limit;
use crate::{Effect, Layer, Op, Spec, Validate};

pub const TOOLSET: &str = "reviews";

/// The most comments one review holds, as in Hive.
pub const MAX_COMMENTS: usize = 200;
pub const MAX_AUTHOR: usize = 80;
pub const MAX_AGENT: usize = 40;
pub const MAX_TEXT: usize = 8000;
pub const MAX_SUMMARY: usize = 8000;
/// A description holds diagrams as well as prose, so it may run longer than a summary.
pub const MAX_DESCRIPTION: usize = 16000;
/// The most rows one comment quotes.
pub const MAX_QUOTED_ROWS: usize = 200;
pub const DEFAULT_LIST_LIMIT: usize = 50;
pub const MAX_LIST_LIMIT: usize = 500;

/// One comment of an agent's review.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CommentInput {
    /// `lines` (default) comments on rows, `file` on a whole file and takes no lines.
    pub kind: CommentKind,
    /// The file, as `diff.changes` lists it. It must be in the branch's diff.
    pub path: String,
    /// Which version of the file `start_line` counts: `additions` (default) is the branch's file as it is now, `deletions` is the base's.
    pub start_side: Side,
    /// The first line of the run, from 1. It must be a row of the branch's diff: a changed line or one of its context.
    pub start_line: u32,
    /// Default: `start_side`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_side: Option<Side>,
    /// The last line of the run. Default: `start_line`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// What the agent should do and why: the problem, the proof, the fix. At most 8000 characters.
    pub text: String,
    /// `issue`, `suggestion` (default) or `note`.
    pub severity: Severity,
}

/// A comment with its defaults filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedComment {
    pub kind: CommentKind,
    pub path: String,
    pub text: String,
    pub severity: Severity,
    /// The first and last row of a `lines` comment.
    pub span: Option<((Side, u32), (Side, u32))>,
}

impl CommentInput {
    pub fn normalized(&self) -> NormalizedComment {
        let span = (self.kind == CommentKind::Lines).then(|| {
            let end = (self.end_side.unwrap_or(self.start_side), self.end_line.unwrap_or(self.start_line));
            ((self.start_side, self.start_line), end)
        });
        NormalizedComment { kind: self.kind, path: self.path.trim().trim_start_matches("./").to_owned(), text: self.text.trim().to_owned(), severity: self.severity, span }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewPutIn {
    /// The session to review: its id (`box/s-1a2b` for another machine's), name or slug. Default: the calling session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// A label for who wrote it (`claude`, `pi`, a person's name). Default: the agent's name, else `agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub author: Option<String>,
    /// The coding agent that wrote it: `claude`, `codex`, `pi`. A caller that proved its session by `KTRLR_TOKEN` on the session's machine is named by that session, and this is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// What the review found, as Markdown, ending with a verdict. At most 8000 characters. A review needs a summary, a description or a comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub summary: Option<String>,
    /// What the branch changes and why, as Markdown, like a pull request's description: a few lines on what changed and why,
    /// Mermaid diagrams of the behavior or structure before and after, then risks and notes. The diff pane's Overview shows it
    /// above the commits. At most 16000 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub description: Option<String>,
    /// The comments. `ktrl review put --input` reads them as JSON.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(skip)]
    pub comments: Vec<CommentInput>,
}

impl ReviewPutIn {
    pub fn summary_text(&self) -> &str {
        self.summary.as_deref().map_or("", str::trim)
    }

    pub fn description_text(&self) -> &str {
        self.description.as_deref().map_or("", str::trim)
    }

    pub fn author_text(&self) -> Option<&str> {
        self.author.as_deref().map(str::trim).filter(|a| !a.is_empty())
    }

    pub fn agent_text(&self) -> String {
        self.agent.as_deref().map(|a| a.trim().to_lowercase()).unwrap_or_default()
    }
}

impl Validate for ReviewPutIn {
    fn validate(&self) -> Result<(), RpcError> {
        let mut problems = Vec::new();
        if self.author_text().is_some_and(|a| a.len() > MAX_AUTHOR) {
            problems.push(format!("author is longer than {MAX_AUTHOR} characters"));
        }
        if self.agent_text().len() > MAX_AGENT {
            problems.push(format!("agent is longer than {MAX_AGENT} characters"));
        }
        if self.summary_text().len() > MAX_SUMMARY {
            problems.push(format!("summary is longer than {MAX_SUMMARY} characters"));
        }
        if self.description_text().len() > MAX_DESCRIPTION {
            problems.push(format!("description is longer than {MAX_DESCRIPTION} characters"));
        }
        if self.comments.len() > MAX_COMMENTS {
            problems.push(format!("a review holds at most {MAX_COMMENTS} comments; it has {}", self.comments.len()));
        }
        if self.summary_text().is_empty() && self.description_text().is_empty() && self.comments.is_empty() {
            problems.push("a review needs a summary, a description or at least one comment".to_owned());
        }
        for (index, input) in self.comments.iter().enumerate() {
            let comment = input.normalized();
            let mut say = |what: String| problems.push(format!("comment {} ({}): {what}", index + 1, comment.path));
            if comment.path.is_empty() {
                say("a comment needs a path".to_owned());
            } else if comment.text.is_empty() {
                say("a comment needs text".to_owned());
            } else if comment.text.len() > MAX_TEXT {
                say(format!("text is longer than {MAX_TEXT} characters"));
            } else if matches!(comment.kind, CommentKind::Review | CommentKind::Region) {
                say("kind is lines or file: a comment on the whole review is the person's".to_owned());
            } else if let Some(((_, start), (_, end))) = comment.span
                && (start < 1 || end < 1)
            {
                say("lines start at 1".to_owned());
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(invalid(problems.join("\n"))) }
    }
}

pub struct ReviewPut;

impl Op for ReviewPut {
    const SPEC: Spec = Spec {
        name: "review.put",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Put a review of a session's branch diff",
        guidance: "Stores a review of the session's branch against the default branch (or its base) on the session's machine, for the person to read and act on. \
                   Every put adds a review, so put the whole review once. A put supersedes what is still open of the same author's earlier reviews of the session: \
                   those comments leave the next send and stay readable as earlier rounds. Comments the person drafted a reply to stay open. Other authors' reviews are untouched. \
                   Each comment names a file in the branch diff (see diff.changes) and, unless kind is file, the lines: start_line and optionally end_line, \
                   numbered as the branch's file has them, or as the base had them with start_side deletions. The lines must be rows of the diff: changed lines or their context. \
                   kind is lines (default) or file. A remark on the change as a whole goes in summary: kind review is the person's own, through review.comment, and a put refuses it. \
                   Write text for the agent that will act on it: the problem, the proof, the fix. severity is issue, suggestion (default) or note. \
                   description is the branch's description for the person, shown on the diff's Overview: what changed and why in a few lines, \
                   then ```mermaid diagrams of the behavior or structure before and after, then risks and notes. \
                   A refused review stores nothing and lists every comment to fix; put again. \
                   The review is of the calling session unless session names another. A session on the default branch has no branch diff and is refused. \
                   From the command line, give the review as JSON on a file or stdin: `ktrl review put --input - <<'EOF'\n{\"summary\":\"Verdict: REQUEST CHANGES.\",\"comments\":[{\"path\":\"src/auth.rs\",\"start_line\":45,\"severity\":\"issue\",\"text\":\"The error is swallowed.\"}]}\nEOF`. \
                   Limits: 200 comments per review, 8000 characters in each comment's text and in the summary, 16000 in the description, 200 rows in a comment's run of lines.",
    };
    type In = ReviewPutIn;
    type Out = Review;
}

/// A review's status, as `review.list` filters by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    /// A person's unsent comments.
    Draft,
    /// An agent's review that waits for the person.
    Open,
    /// Its comments went to the agent.
    Sent,
    Dismissed,
    /// A later review from the same author replaced it.
    Superseded,
}

impl StatusFilter {
    pub fn status(self) -> ReviewStatus {
        match self {
            StatusFilter::Draft => ReviewStatus::Draft,
            StatusFilter::Open => ReviewStatus::Open,
            StatusFilter::Sent => ReviewStatus::Sent,
            StatusFilter::Dismissed => ReviewStatus::Dismissed,
            StatusFilter::Superseded => ReviewStatus::Superseded,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewListIn {
    /// Only this session's reviews: its id (`box/s-1a2b` for another machine's), name or slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// Only reviews of this repository (`owner/repo`), also after the session is gone. Needs no session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub repo: Option<String>,
    /// With repo: only this machine's reviews. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only reviews with this status. Repeat for more. Default: every status.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "status", value_enum)]
    pub status: Vec<StatusFilter>,
    /// Only reviews with this author label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub author: Option<String>,
    /// The most reviews to return. Default: 50. At most 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
}

impl Validate for ReviewListIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.session.is_none() && self.repo.is_none() {
            return Err(invalid("give a session or a repo"));
        }
        if self.session.is_some() && self.machine.is_some() {
            return Err(invalid("a session names its machine: leave machine out"));
        }
        check_limit(self.limit, MAX_LIST_LIMIT)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReviewListOut {
    /// Newest first, each with its comments. Every id names its machine: `local/rv-1a2b3c4d` here, `box/rv-1a2b3c4d` on another machine.
    pub reviews: Vec<Review>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows. Empty for a list of one session.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct ReviewList;

impl Op for ReviewList {
    const SPEC: Spec = Spec {
        name: "review.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List reviews of a session or a repository",
        guidance: "Reviews stay after they are dismissed, cleared or sent, so this is the history: \
                   `ktrl review list --repo owner/repo --status sent` lists what was sent to agents, also after the session is deleted. \
                   With a session, the session's machine answers. With a repo, every linked machine answers and machines says which did. \
                   Each review has its comments with a status of open, sent, accepted or dismissed.",
    };
    type In = ReviewListIn;
    type Out = ReviewListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewStateIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for ReviewStateIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

pub struct ReviewStateOp;

impl Op for ReviewStateOp {
    const SPEC: Spec = Spec {
        name: "review.state",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read what waits in a session's reviews",
        guidance: "Answers the agent reviews of the session that are still open, oldest first, each with all its comments, the files the person marked as viewed, \
                   and unseen: an open agent review is newer than the last time the person looked.",
    };
    type In = ReviewStateIn;
    type Out = ReviewState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewClearIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Clear only the reviews with this author label. Default: every open agent review of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub author: Option<String>,
}

impl Validate for ReviewClearIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReviewClearOut {
    pub machine: String,
    pub session: String,
    /// The open reviews that were dismissed.
    pub cleared: u32,
}

pub struct ReviewClear;

impl Op for ReviewClear {
    const SPEC: Spec = Spec {
        name: "review.clear",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Dismiss a session's open agent reviews",
        guidance: "Marks the session's open agent reviews, or only one author's, as dismissed, with their open comments. Nothing is deleted: review.list still has them.",
    };
    type In = ReviewClearIn;
    type Out = ReviewClearOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewClearDescriptionIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for ReviewClearDescriptionIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

pub struct ReviewClearDescription;

impl Op for ReviewClearDescription {
    const SPEC: Spec = Spec {
        name: "review.clear_description",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Clear the description of a session's branch",
        guidance: "Hides the description an agent's review wrote for the branch the session's checkout is on now, and every older one of that branch, as Clear in the diff view does, \
                   and answers the session's state. Nothing is deleted: review.list still has the text. The next review.put with a description shows again.",
    };
    type In = ReviewClearDescriptionIn;
    type Out = ReviewState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewDismissIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Dismiss this comment, by its id (`box/rc-1a2b3c4d` for another machine's). A review ends once none of its comments is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub comment: Option<String>,
    /// Dismiss this review and its open comments, by its id (`box/rv-1a2b3c4d` for another machine's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub review: Option<String>,
}

impl Validate for ReviewDismissIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.comment.is_some() == self.review.is_some() {
            return Err(invalid("give exactly one of comment and review"));
        }
        Ok(())
    }
}

pub struct ReviewDismiss;

impl Op for ReviewDismiss {
    const SPEC: Spec = Spec {
        name: "review.dismiss",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Dismiss one comment or one review of a session",
        guidance: "Marks a comment, or a whole review with its open comments, as dismissed and answers the session's state. Nothing is deleted. \
                   The id must belong to the session; a dismissed one stays dismissed.",
    };
    type In = ReviewDismissIn;
    type Out = ReviewState;
}

fn viewed_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewViewedIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The file's path in the diff.
    #[arg(long)]
    pub path: String,
    /// The file's `version` from diff.files: the mark holds while the file's diff stays this version.
    #[arg(long)]
    pub version: String,
    /// true marks the file viewed (the default), false clears the mark.
    #[serde(default = "viewed_default")]
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub viewed: bool,
}

impl Validate for ReviewViewedIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.path.trim().is_empty() {
            return Err(invalid("path is empty"));
        }
        if self.viewed && self.version.trim().is_empty() {
            return Err(invalid("version is empty: take it from diff.files"));
        }
        Ok(())
    }
}

pub struct ReviewViewed;

impl Op for ReviewViewed {
    const SPEC: Spec = Spec {
        name: "review.viewed",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Mark a file of a session's diff viewed, or clear the mark",
        guidance: "The diff pane's viewed check. A mark names the file's version from diff.files and stops counting once the file's diff \
                   changes, so a file the agent edits again shows as not viewed. Answers the session's state; review.state lists the marks.",
    };
    type In = ReviewViewedIn;
    type Out = ReviewState;
}

/// What a person's comment is about, as the CLI takes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    /// A run of rows in one file.
    #[default]
    Lines,
    /// One file as a whole.
    File,
    /// The changes as a whole: no file.
    Review,
}

impl DraftKind {
    pub fn kind(self) -> CommentKind {
        match self {
            DraftKind::Lines => CommentKind::Lines,
            DraftKind::File => CommentKind::File,
            DraftKind::Review => CommentKind::Review,
        }
    }
}

/// Which version of the file a line number counts in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum LineSide {
    /// The file as the diff ends: the new lines and the context.
    #[default]
    Additions,
    /// The file as the diff starts: the removed lines.
    Deletions,
}

impl LineSide {
    pub fn side(self) -> Side {
        match self {
            LineSide::Additions => Side::Additions,
            LineSide::Deletions => Side::Deletions,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewCommentIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Edit this comment of the draft (`box/rc-1a2b3c4d` for another machine's): only its text changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub id: Option<String>,
    /// Reply to this open agent comment (`box/rc-1a2b3c4d` for another machine's). A reply takes the comment's file and lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub parent: Option<String>,
    /// `lines` (default), `file`, or `review` for the changes as a whole.
    #[serde(default)]
    #[arg(long, value_enum, default_value_t = DraftKind::Lines)]
    pub kind: DraftKind,
    /// The diff the comment's lines count in, as `diff.changes` read it. Default: branch.
    #[serde(flatten)]
    #[command(flatten)]
    pub target: DiffTargetIn,
    /// The file, as `diff.changes` lists it, for `lines` and `file`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub path: Option<String>,
    /// Which version of the file `start_line` counts in: `additions` (default) or `deletions`.
    #[serde(default)]
    #[arg(long, value_enum, default_value_t = LineSide::Additions)]
    pub start_side: LineSide,
    /// The first line of the run, from 1. It must be a row of the diff.
    #[serde(default)]
    #[arg(long, default_value_t = 0)]
    pub start_line: u32,
    /// Default: `start_side`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub end_side: Option<LineSide>,
    /// The last line of the run. Default: `start_line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub end_line: Option<u32>,
    /// The file's `version` from `diff.files` that the person read. A file whose diff changed since is refused, so a comment
    /// never lands on lines that moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub version: Option<String>,
    /// What the agent should do. At most 8000 characters.
    #[arg(long)]
    pub text: String,
}

impl ReviewCommentIn {
    pub fn path_text(&self) -> String {
        self.path.as_deref().map(|p| p.trim().trim_start_matches("./").to_owned()).unwrap_or_default()
    }

    /// The first and last row of a `lines` comment.
    pub fn span(&self) -> ((Side, u32), (Side, u32)) {
        let start = (self.start_side.side(), self.start_line);
        (start, (self.end_side.map_or(start.0, LineSide::side), self.end_line.unwrap_or(self.start_line)))
    }
}

impl Validate for ReviewCommentIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        let text = self.text.trim();
        if text.is_empty() {
            return Err(invalid("a comment needs text"));
        }
        if text.len() > MAX_TEXT {
            return Err(invalid(format!("text is longer than {MAX_TEXT} characters")));
        }
        if self.id.is_some() && self.parent.is_some() {
            return Err(invalid("give id to edit a comment or parent to reply, not both"));
        }
        if self.id.is_some() || self.parent.is_some() {
            return Ok(());
        }
        self.target.validate()?;
        match self.kind {
            DraftKind::Review => Ok(()),
            _ if self.path_text().is_empty() => Err(invalid("a comment on a file needs a path")),
            DraftKind::File => Ok(()),
            DraftKind::Lines => {
                let ((_, start), (_, end)) = self.span();
                if start < 1 || end < 1 { Err(invalid("lines start at 1")) } else { Ok(()) }
            }
        }
    }
}

pub struct ReviewComment;

impl Op for ReviewComment {
    const SPEC: Spec = Spec {
        name: "review.comment",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Add a person's comment to a session's draft review, or edit one",
        guidance: "The diff pane's comment box. A session has one draft: the person's unsent comments, which review.send types into the agent. \
                   A comment is on rows of a file (kind lines: start_line, optionally end_line, as in review.put), on a whole file (kind file), \
                   or on the changes as a whole (kind review). The lines count in the diff that target names (base, against, commit, as diff.changes takes them), \
                   and must be rows of it; give the file's version from diff.files and a file that changed since is refused. \
                   parent replies to an open agent comment: the reply goes out under it. id edits a draft comment's text. Answers the session's state.",
    };
    type In = ReviewCommentIn;
    type Out = ReviewState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewUncommentIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The draft comment to delete (`box/rc-1a2b3c4d` for another machine's).
    #[arg(long)]
    pub comment: String,
}

impl Validate for ReviewUncommentIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.comment.trim().is_empty() {
            return Err(invalid("give the comment"));
        }
        Ok(())
    }
}

pub struct ReviewUncomment;

impl Op for ReviewUncomment {
    const SPEC: Spec = Spec {
        name: "review.uncomment",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Delete a comment from a session's draft review",
        guidance: "Deletes an unsent comment or reply of the person's draft; the draft goes with its last comment. Sent comments stay. Answers the session's state.",
    };
    type In = ReviewUncommentIn;
    type Out = ReviewState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewSendIn {
    /// The session whose review to send: its id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Send to another session on the same machine instead, such as a chat: its id, name or slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub to: Option<String>,
    /// The terminal's name in the receiving session. Default: its agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The agent that gets the review, by its name in the receiving session. Absent with no terminal: the calling agent itself when it runs
    /// there, else the session's only agent. A session with several agents fails and lists them. Given with terminal, they must be the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// A note on the changes as a whole, sent first and not stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub note: Option<String>,
}

impl Validate for ReviewSendIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.note.as_deref().is_some_and(|n| n.trim().len() > MAX_TEXT) {
            return Err(invalid(format!("note is longer than {MAX_TEXT} characters")));
        }
        if self.to.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(invalid("to is empty"));
        }
        super::conversation::named_agent(self.agent.as_deref(), self.terminal.as_deref()).map(drop)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReviewSendOut {
    pub machine: String,
    pub session: String,
    /// The terminal the text went to.
    pub address: String,
    /// The pieces of feedback the text holds.
    pub sent: u32,
    /// The text typed into the agent.
    pub text: String,
}

pub struct ReviewSend;

impl Op for ReviewSend {
    const SPEC: Spec = Spec {
        name: "review.send",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Type a session's review into its agent",
        guidance: "Formats the person's draft comments and every open agent comment, with the person's replies under it, as a \"# Code Review Feedback\" text \
                   and types it into the session's agent (agent names it, else the calling agent, else the session's only agent; with several agents the call fails with kind invalid and lists them), or into terminal, or into the session to names (only one on the same machine, such as a chat). \
                   On success the comments are marked sent and the draft ends. An agent waiting on a prompt is refused, since the Enter would answer it. \
                   If the text cannot be typed nothing changes, and the error's detail.text holds the text so it can be copied.",
    };
    type In = ReviewSendIn;
    type Out = ReviewSendOut;
}

/// The verdict a posted review carries on GitHub.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum PublishEvent {
    /// Comments only, no verdict.
    #[default]
    Comment,
    Approve,
    RequestChanges,
    /// The review stays unsubmitted on GitHub, so the person finishes it there. Only they see it until they submit.
    Pending,
}

impl PublishEvent {
    /// The event name GitHub's review API takes, or None for a review that stays pending.
    pub fn github(self) -> Option<&'static str> {
        match self {
            PublishEvent::Comment => Some("COMMENT"),
            PublishEvent::Approve => Some("APPROVE"),
            PublishEvent::RequestChanges => Some("REQUEST_CHANGES"),
            PublishEvent::Pending => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewPublishIn {
    /// The session whose branch's pull request gets the review: its id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// A comment to post (`box/rc-1a2b3c4d` for another machine's). Repeat for more. Default: every comment of the person's draft that is not on the pull request yet.
    /// An agent's comment goes only when named. An empty list posts no comment: a verdict or a summary alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "comment")]
    pub comments: Option<Vec<String>>,
    /// The review's verdict. Default: comment.
    #[serde(default)]
    #[arg(long, value_enum, default_value_t)]
    pub event: PublishEvent,
    /// The review's summary. Default: the text of the review-kind comments, else "See inline comments.".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    /// Answer the requests that would go to GitHub, and post nothing. The pull request and its diff are still read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub dry_run: bool,
}

impl Validate for ReviewPublishIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        let comments = self.comments.as_deref().unwrap_or_default();
        if comments.iter().any(|c| c.trim().is_empty()) {
            return Err(invalid("a comment id is empty"));
        }
        if comments.len() > MAX_COMMENTS {
            return Err(invalid(format!("a post takes at most {MAX_COMMENTS} comments")));
        }
        if self.body.as_deref().is_some_and(|b| b.trim().len() > MAX_SUMMARY) {
            return Err(invalid(format!("body is longer than {MAX_SUMMARY} characters")));
        }
        Ok(())
    }
}

/// The side of a pull request's diff a line counts on, as GitHub names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum DiffSide {
    /// The file before the change: removed lines and context.
    Left,
    /// The file after the change: added lines and context.
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PublishPull {
    pub number: u64,
    pub url: String,
    pub host: String,
    /// `owner/name`.
    pub repo: String,
    /// The branch the pull request merges into.
    pub base_ref: String,
    /// The pushed head commit the comments are checked against and the review is made on.
    pub head_sha: String,
}

/// A comment that goes in the review as an inline comment on rows of the pull request's diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PublishInline {
    pub comment: String,
    pub path: String,
    /// The last line of the run.
    pub line: u32,
    pub side: DiffSide,
    /// The first line, only for a run of more than one row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_side: Option<DiffSide>,
}

/// A comment on a whole file, which goes in as a file thread of the review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PublishFile {
    pub comment: String,
    pub path: String,
}

/// Why a comment cannot go inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutsideReason {
    /// Its lines are not rows of the pull request's diff: another base, or lines the branch has not pushed.
    NotInDiff,
    /// Its lines are rows of the diff, but they read differently now.
    Changed,
    /// Its file is not in the pull request's diff.
    FileNotInDiff,
    /// It has no lines to place: a region of an image or an element of a page.
    NotALine,
}

/// A comment that goes in the review's body, with its file, lines and quoted rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PublishOutside {
    pub comment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub reason: OutsideReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// A reply answers a thread GitHub does not have.
    Reply,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PublishSkipped {
    pub comment: String,
    pub reason: SkipReason,
}

/// One call to GitHub's API, with the body it takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PublishRequest {
    /// `POST`.
    pub method: String,
    /// A REST path (`repos/o/r/pulls/7/reviews`) or `graphql`.
    pub endpoint: String,
    pub body: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewPublishOut {
    pub machine: String,
    pub session: String,
    pub pr: PublishPull,
    /// The checkout's HEAD commit.
    pub local_head: String,
    /// The commits of the checkout that the pull request's head does not have. Absent when the checkout does not have that head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpushed: Option<u32>,
    /// The checkout's HEAD is not the pull request's head: the comments are checked against what is pushed.
    pub head_differs: bool,
    pub inline: Vec<PublishInline>,
    pub files: Vec<PublishFile>,
    pub outside: Vec<PublishOutside>,
    pub skipped: Vec<PublishSkipped>,
    /// Comments on the change as a whole: their words go in the body.
    pub in_body: Vec<String>,
    /// Comments that already went to this pull request: left out.
    pub posted_before: Vec<String>,
    /// The review's body.
    pub body: String,
    pub event: PublishEvent,
    /// What goes to GitHub, in order. With dry_run, the review and node ids read `<review id>` and `<review node id>`.
    pub requests: Vec<PublishRequest>,
    pub dry_run: bool,
    /// The posted review's page on GitHub. Absent with dry_run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_url: Option<String>,
}

pub struct ReviewPublish;

impl Op for ReviewPublish {
    const SPEC: Spec = Spec {
        name: "review.publish",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Post a session's draft comments to its branch's GitHub pull request",
        guidance: "Posts the person's draft comments (or the comments named) as one GitHub review on the open pull request of the session's branch, \
                   through gh on the session's machine. A comment on rows of the pull request's diff goes inline, a comment on a file becomes a file thread, \
                   review-kind comments and the summary go in the body, and a comment that does not fit the diff (another base, unpushed lines, rows that changed) \
                   goes in the body under \"Comments outside the diff\". Replies are never posted. An agent's comment goes only when named, and starts with its agent and severity. \
                   A comment already on the pull request is left out, and posting does not change its status in ktrlr. event picks the verdict; pending leaves the review unsubmitted on GitHub. \
                   dry_run reads the pull request and its diff and answers the requests without posting. A failed step deletes the pending review, so nothing is half posted. \
                   GitHub only; the checkout's branch needs an open pull request.",
    };
    type In = ReviewPublishIn;
    type Out = ReviewPublishOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewSeenIn {
    /// The session's id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for ReviewSeenIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)
    }
}

pub struct ReviewSeen;

impl Op for ReviewSeen {
    const SPEC: Spec = Spec {
        name: "review.seen",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Mark a session's reviews as seen by the person",
        guidance: "Records that the person looked at the session's reviews now, so unseen turns false until a newer agent review arrives, and answers the session's state. \
                   The diff pane calls it when it opens.",
    };
    type In = ReviewSeenIn;
    type Out = ReviewState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ReviewReplyIn {
    /// The session whose review holds the comment: its id (`box/s-1a2b` for another machine's), name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The comment to answer, as the feedback text names it (`box/rc-1a2b3c4d` for another machine's).
    #[arg(long)]
    pub comment: String,
    /// The answer. At most 8000 characters.
    #[arg(long)]
    pub text: String,
}

impl Validate for ReviewReplyIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.comment.trim().is_empty() {
            return Err(invalid("give the comment"));
        }
        let text = self.text.trim();
        if text.is_empty() {
            return Err(invalid("a reply needs text"));
        }
        if text.len() > MAX_TEXT {
            return Err(invalid(format!("text is longer than {MAX_TEXT} characters")));
        }
        Ok(())
    }
}

pub struct ReviewReply;

impl Op for ReviewReply {
    const SPEC: Spec = Spec {
        name: "review.reply",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Reply to a comment of a session's review",
        guidance: "An agent answers a comment of its own review, or a comment a review.send gave it, in the comment's thread. \
                   The reply joins the thread under the comment, which the diff pane shows; it reopens the comment, so one the person \
                   already sent shows again as news. Only a comment of an agent review takes a reply, not a reply itself, and a dismissed \
                   comment is refused. The next review.send types the whole thread (the person's replies and the agent's) to the agent. \
                   Answers the session's state.",
    };
    type In = ReviewReplyIn;
    type Out = ReviewState;
}

#[cfg(test)]
mod tests {
    use ktrlr_proto::ErrorKind;

    use super::*;

    #[test]
    fn a_viewed_mark_needs_a_path_and_a_version_and_a_clear_needs_no_version() {
        let viewed = |json: serde_json::Value| serde_json::from_value::<ReviewViewedIn>(json).unwrap();
        let marked = viewed(serde_json::json!({"session": "s-1", "path": "a.rs", "version": "v1"}));
        assert!(marked.viewed && marked.validate().is_ok(), "viewed defaults to true");
        assert!(viewed(serde_json::json!({"session": "s-1", "path": "a.rs", "version": ""})).validate().is_err());
        assert!(viewed(serde_json::json!({"session": "s-1", "path": "a.rs", "version": "", "viewed": false})).validate().is_ok());
        assert!(viewed(serde_json::json!({"session": "s-1", "path": " ", "version": "v1"})).validate().is_err());
    }

    fn comment_in(json: serde_json::Value) -> Result<(), RpcError> {
        serde_json::from_value::<ReviewCommentIn>(json).unwrap().validate()
    }

    #[test]
    fn a_draft_comment_needs_what_its_kind_needs() {
        assert!(comment_in(serde_json::json!({"session": "s-1", "path": "a.rs", "start_line": 2, "text": "x"})).is_ok());
        assert!(comment_in(serde_json::json!({"session": "s-1", "kind": "review", "text": "x"})).is_ok());
        assert!(comment_in(serde_json::json!({"session": "s-1", "kind": "file", "path": "a.rs", "text": "x"})).is_ok());
        assert!(comment_in(serde_json::json!({"session": "s-1", "kind": "file", "text": "x"})).unwrap_err().message.contains("needs a path"));
        assert!(comment_in(serde_json::json!({"session": "s-1", "path": "a.rs", "text": "x"})).unwrap_err().message.contains("lines start at 1"));
        assert!(comment_in(serde_json::json!({"session": "s-1", "path": "a.rs", "start_line": 1, "text": " "})).is_err());
        assert!(comment_in(serde_json::json!({"session": "s-1", "parent": "rc-1", "text": "agreed"})).is_ok(), "a reply takes its lines from the comment");
        assert!(comment_in(serde_json::json!({"session": "s-1", "id": "rc-1", "text": "edited"})).is_ok());
        assert!(comment_in(serde_json::json!({"session": "s-1", "id": "rc-1", "parent": "rc-2", "text": "x"})).is_err());
        assert!(comment_in(serde_json::json!({"session": "s-1", "path": "a.rs", "start_line": 1, "base": "branch", "against": "main", "text": "x"})).is_err(), "against is a full ref");
        let range = serde_json::from_value::<ReviewCommentIn>(serde_json::json!({"session": "s-1", "path": "./a.rs", "start_side": "deletions", "start_line": 2, "end_line": 4, "text": "x"})).unwrap();
        assert_eq!((range.path_text().as_str(), range.span()), ("a.rs", ((Side::Deletions, 2), (Side::Deletions, 4))));
    }

    #[test]
    fn a_publish_takes_an_event_and_comment_ids() {
        let publish = |json: serde_json::Value| serde_json::from_value::<ReviewPublishIn>(json).unwrap();
        let plain = publish(serde_json::json!({"session": "s-1"}));
        assert_eq!((plain.event, plain.comments.clone(), plain.dry_run), (PublishEvent::Comment, None, false), "no list: the draft's comments");
        assert!(plain.validate().is_ok());
        assert_eq!(publish(serde_json::json!({"session": "s-1", "comments": []})).comments, Some(Vec::new()), "an empty list: no comment, a verdict alone");
        let asked = publish(serde_json::json!({"session": "s-1", "event": "request_changes", "comments": ["rc-1"], "dry_run": true}));
        assert_eq!((asked.event.github(), asked.dry_run), (Some("REQUEST_CHANGES"), true));
        assert_eq!(PublishEvent::Pending.github(), None);
        assert!(publish(serde_json::json!({"session": "s-1", "comments": [" "]})).validate().is_err());
        assert!(publish(serde_json::json!({"session": " "})).validate().is_err());
        assert!(publish(serde_json::json!({"session": "s-1", "body": "x".repeat(MAX_SUMMARY + 1)})).validate().is_err());
    }

    #[test]
    fn a_send_note_stays_within_the_text_limit() {
        let send = |json: serde_json::Value| serde_json::from_value::<ReviewSendIn>(json).unwrap().validate();
        assert!(send(serde_json::json!({"session": "s-1"})).is_ok());
        assert!(send(serde_json::json!({"session": "s-1", "note": "x".repeat(MAX_TEXT + 1)})).is_err());
        assert!(send(serde_json::json!({"session": "s-1", "to": " "})).is_err());
    }

    fn put(json: serde_json::Value) -> ReviewPutIn {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_comment_gets_its_defaults() {
        let comment: CommentInput = serde_json::from_value(serde_json::json!({"path": "./a.rs", "start_line": 4, "text": " why "})).unwrap();
        assert_eq!(
            comment.normalized(),
            NormalizedComment { kind: CommentKind::Lines, path: "a.rs".into(), text: "why".into(), severity: Severity::Suggestion, span: Some(((Side::Additions, 4), (Side::Additions, 4))) }
        );
        let range: CommentInput = serde_json::from_value(serde_json::json!({"path": "a.rs", "start_side": "deletions", "start_line": 4, "end_line": 6, "text": "x"})).unwrap();
        assert_eq!(range.normalized().span, Some(((Side::Deletions, 4), (Side::Deletions, 6))));
        let file: CommentInput = serde_json::from_value(serde_json::json!({"kind": "file", "path": "a.rs", "start_line": 9, "text": "x"})).unwrap();
        assert_eq!(file.normalized().span, None);
    }

    #[test]
    fn a_misspelled_comment_field_is_refused_by_name() {
        let error = serde_json::from_value::<ReviewPutIn>(serde_json::json!({"comments": [{"path": "a.rs", "startLine": 4, "text": "x"}]})).unwrap_err().to_string();
        assert!(error.contains("startLine"), "{error}");
    }

    #[test]
    fn every_problem_is_listed_at_once() {
        let error = put(serde_json::json!({"comments": [
            {"path": "a.rs", "start_line": 1, "text": "ok"},
            {"path": "", "start_line": 1, "text": "x"},
            {"path": "b.rs", "start_line": 1, "text": "  "},
            {"path": "c.rs", "start_line": 0, "text": "x"},
            {"path": "d.rs", "kind": "review", "text": "x"},
        ]}))
        .validate()
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Invalid);
        let lines: Vec<&str> = error.message.lines().collect();
        assert_eq!(
            lines,
            [
                "comment 2 (): a comment needs a path",
                "comment 3 (b.rs): a comment needs text",
                "comment 4 (c.rs): lines start at 1",
                "comment 5 (d.rs): kind is lines or file: a comment on the whole review is the person's"
            ]
        );
    }

    #[test]
    fn a_review_needs_a_summary_a_description_or_a_comment_and_stays_within_limits() {
        assert!(put(serde_json::json!({})).validate().unwrap_err().message.contains("needs a summary, a description or at least one comment"));
        assert!(put(serde_json::json!({"summary": "  ", "description": "\n"})).validate().is_err());
        assert!(put(serde_json::json!({"summary": "Verdict: fine."})).validate().is_ok());
        assert!(put(serde_json::json!({"description": "What changed."})).validate().is_ok());
        assert!(put(serde_json::json!({"description": "x".repeat(MAX_DESCRIPTION + 1)})).validate().unwrap_err().message.contains("description is longer than 16000"));
        let many = vec![serde_json::json!({"path": "a.rs", "start_line": 1, "text": "x"}); MAX_COMMENTS + 1];
        assert!(put(serde_json::json!({"comments": many})).validate().unwrap_err().message.contains("at most 200 comments"));
        let long = "x".repeat(MAX_TEXT + 1);
        assert!(put(serde_json::json!({"comments": [{"path": "a.rs", "kind": "file", "text": long}]})).validate().unwrap_err().message.contains("text is longer than 8000"));
        assert!(put(serde_json::json!({"summary": "s", "author": "a".repeat(MAX_AUTHOR + 1)})).validate().is_err());
    }

    #[test]
    fn a_list_names_a_session_or_a_repo_and_dismiss_names_one_thing() {
        let list = |json: serde_json::Value| serde_json::from_value::<ReviewListIn>(json).unwrap().validate();
        assert!(list(serde_json::json!({})).is_err());
        assert!(list(serde_json::json!({"repo": "a/b", "machine": "box"})).is_ok());
        assert!(list(serde_json::json!({"session": "s-1", "machine": "box"})).is_err());
        assert!(list(serde_json::json!({"repo": "a/b", "limit": 0})).is_err());
        let dismiss = |json: serde_json::Value| serde_json::from_value::<ReviewDismissIn>(json).unwrap().validate();
        assert!(dismiss(serde_json::json!({"session": "s-1"})).is_err());
        assert!(dismiss(serde_json::json!({"session": "s-1", "comment": "rc-1", "review": "rv-1"})).is_err());
        assert!(dismiss(serde_json::json!({"session": "s-1", "comment": "rc-1"})).is_ok());
    }

    #[test]
    fn a_review_at_each_limit_is_taken_and_one_past_it_is_refused() {
        let at = |field: &str, len: usize| put(serde_json::json!({"summary": "s", field: "a".repeat(len)})).validate();
        for (field, max) in [("author", MAX_AUTHOR), ("agent", MAX_AGENT), ("summary", MAX_SUMMARY)] {
            assert!(at(field, max).is_ok(), "{field} at {max}");
            assert!(at(field, max + 1).is_err(), "{field} past {max}");
        }
        let comments = vec![serde_json::json!({"path": "a.rs", "start_line": 1, "text": "x"}); MAX_COMMENTS];
        assert!(put(serde_json::json!({"comments": comments})).validate().is_ok());
        let text = |len: usize| put(serde_json::json!({"comments": [{"path": "a.rs", "kind": "file", "text": "x".repeat(len)}]})).validate();
        assert!(text(MAX_TEXT).is_ok());
        assert!(text(MAX_TEXT + 1).is_err());
    }

    #[test]
    fn a_review_comment_names_rows_from_one() {
        let lines = |start: u32, end: u32| put(serde_json::json!({"comments": [{"path": "a.rs", "start_line": start, "end_line": end, "text": "x"}]})).validate();
        assert!(lines(1, 1).is_ok());
        assert!(lines(2, 5).is_ok());
        assert!(lines(1, 0).is_err());
        assert!(lines(0, 3).is_err());
    }

    #[test]
    fn the_agent_label_is_trimmed_and_lowercased() {
        assert_eq!(put(serde_json::json!({"agent": " Claude "})).agent_text(), "claude");
        assert_eq!(put(serde_json::json!({})).agent_text(), "");
    }

    #[test]
    fn a_draft_comment_stays_within_the_text_limit_and_starts_at_row_one() {
        let text = |len: usize| comment_in(serde_json::json!({"session": "s-1", "kind": "review", "text": "x".repeat(len)}));
        assert!(text(MAX_TEXT).is_ok());
        assert!(text(MAX_TEXT + 1).is_err());
        let lines = |start: u32, end: u32| comment_in(serde_json::json!({"session": "s-1", "path": "a.rs", "start_line": start, "end_line": end, "text": "x"}));
        assert!(lines(1, 1).is_ok());
        assert!(lines(1, 0).is_err());
        assert!(lines(0, 1).is_err());
    }

    #[test]
    fn session_ops_need_a_session() {
        let ok = |session: &str| {
            [
                ReviewStateIn { session: session.into() }.validate(),
                ReviewClearIn { session: session.into(), author: None }.validate(),
                ReviewSeenIn { session: session.into() }.validate(),
                ReviewUncommentIn { session: session.into(), comment: "rc-1".into() }.validate(),
                ReviewReplyIn { session: session.into(), comment: "rc-1".into(), text: "done".into() }.validate(),
            ]
            .map(|r| r.is_ok())
        };
        assert_eq!(ok("s-1"), [true; 5]);
        assert_eq!(ok(" "), [false; 5]);
        assert!(ReviewUncommentIn { session: "s-1".into(), comment: " ".into() }.validate().is_err());
    }

    #[test]
    fn a_reply_needs_a_comment_and_text_within_the_limit() {
        let reply = |comment: &str, text: String| ReviewReplyIn { session: "s-1".into(), comment: comment.into(), text }.validate();
        assert!(reply("rc-1", "x".repeat(MAX_TEXT)).is_ok());
        assert!(reply("rc-1", "x".repeat(MAX_TEXT + 1)).is_err());
        assert!(reply("rc-1", " ".into()).is_err());
        assert!(reply(" ", "done".into()).is_err());
    }

    #[test]
    fn a_send_note_at_the_limit_is_taken() {
        let note = |len: usize| serde_json::from_value::<ReviewSendIn>(serde_json::json!({"session": "s-1", "note": "x".repeat(len)})).unwrap().validate();
        assert!(note(MAX_TEXT).is_ok());
        assert!(note(MAX_TEXT + 1).is_err());
    }
}
