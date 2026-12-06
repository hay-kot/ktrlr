use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use reviews::{DocState, Review};
use serde::{Deserialize, Serialize};

use super::reviews::StatusFilter;

use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "drive";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveShowIn {
    /// The session to show it beside: an id from session.list (`box/s-1` names another machine). Default: the calling session (KTRLR_SESSION).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// A project id from drive.projects. Default: the session's own project, `<machine>/drive/<owner>/<repo>` for a session of a repo, `<machine>/drive/workspaces/<name>` for a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub project: Option<String>,
    /// The document's path relative to the project, as drive.list gives it.
    #[arg(index = 1)]
    pub path: String,
}

impl Validate for DriveShowIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "path cannot be empty").hint("drive.list shows the documents of a project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveShowOut {
    /// The session, as session.list names it.
    pub session: String,
    pub project: String,
    pub path: String,
    /// The document's title, as drive.read gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

pub struct DriveShow;

impl Op for DriveShow {
    const SPEC: Spec = Spec {
        name: "drive.show",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Open a Drive document beside a session",
        guidance: "Check that the document exists in the session's machine's Drive, then ask the ktrlr apps to open it beside the session. \
                   session defaults to the calling session (KTRLR_SESSION); from another machine's session, name one with session. \
                   project defaults to the session's own: owner/repo for a session of a repo, workspaces/<name> for a chat in a workspace folder of the Drive. \
                   A session with no repo or no workspace needs project, and the project must be on the session's machine. \
                   Every running ktrlr app connected to that machine adds the document as a background tab in the session, marked unseen, when it shows that session. \
                   An app that is not running, or that has no tab of that session, never shows it: nothing is queued. \
                   An app with the drive feature off ignores the request. \
                   A document that the session's Drive pane already shows is marked unseen again instead of opening twice. \
                   Any session state works, active or stopped. \
                   An HTML document opens with the reader's note that it needs a web view. \
                   The path errors are those of drive.read: invalid, not found, or a folder. \
                   The call answers when the request is sent, not when an app shows it.",
    };
    type In = DriveShowIn;
    type Out = DriveShowOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveCommentsIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// One document's path relative to the project. Default: every document of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 2)]
    pub path: Option<String>,
    /// Only reviews with these statuses: draft, sent, dismissed. Repeat for more. Default: every status.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long, value_enum)]
    pub status: Vec<StatusFilter>,
}

impl Validate for DriveCommentsIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveCommentsOut {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// With path: the person's unsent comments on that document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Review>,
    /// Newest first. With path: that document's reviews other than the draft. Without: every document review of the project, the drafts included.
    pub reviews: Vec<Review>,
}

pub struct DriveComments;

impl Op for DriveComments {
    const SPEC: Spec = Spec {
        name: "drive.comments",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read the comments on Drive documents",
        guidance: "Answer with the comments a person wrote on a Drive document, kept as reviews: the unsent draft and the reviews already sent. \
                   Each review's doc names its project and path; each comment has the quoted text, the 1-based lines of the file it covers, front matter included (start_line, end_line; 0 for a comment on the whole document) and the person's text. \
                   A comment whose quote is no longer in the document is outdated: the document changed after it was written. \
                   Without path, every document review of the project, newest first: also those of documents that moved outside Drive or were deleted. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine.",
    };
    type In = DriveCommentsIn;
    type Out = DriveCommentsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveCommentIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path relative to the project. Markdown only.
    #[arg(index = 2)]
    pub path: String,
    /// The comment.
    #[arg(index = 3)]
    pub text: String,
    /// The text the comment is on, as it reads in the document's Markdown source. Default: none, a comment on the whole document.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[arg(long, default_value = "")]
    pub quote: String,
    /// The first line the quote covers, 1-based in the body as drive.read gives it (after any front matter). Default: the line of the quote's first occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub start_line: Option<u32>,
    /// The last line the quote covers, counted as start_line is. Default: start_line plus the quote's line breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub end_line: Option<u32>,
    /// A draft comment's id: change its text instead of adding one. quote and lines are then ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub id: Option<String>,
}

impl Validate for DriveCommentIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "path cannot be empty").hint("drive.list shows the documents of a project"));
        }
        if self.text.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "text cannot be empty"));
        }
        if let (Some(start), Some(end)) = (self.start_line, self.end_line)
            && (start == 0 || end < start)
        {
            return Err(RpcError::new(ErrorKind::Invalid, "lines are 1-based and end_line cannot come before start_line"));
        }
        if self.quote.is_empty() && (self.start_line.is_some() || self.end_line.is_some()) {
            return Err(RpcError::new(ErrorKind::Invalid, "lines need the quote they cover"));
        }
        Ok(())
    }
}

pub struct DriveComment;

impl Op for DriveComment {
    const SPEC: Spec = Spec {
        name: "drive.comment",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Comment on a Drive document",
        guidance: "Add a comment to the person's draft review of a Markdown document, or change a draft comment's text with id. \
                   quote is the text the comment is on, from the document's Markdown source as drive.read gives its body; it must be in the document now, else the call is invalid: the text changed since it was selected. \
                   Without quote the comment is on the whole document. Lines count in the body, as drive.read gives it, and default to the quote's first occurrence; the stored comment counts them in the file, front matter included. \
                   The first comment makes the draft; drive.send_comments sends it to a session's agent. \
                   An HTML document or another file cannot be commented on. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.comments_changed.",
    };
    type In = DriveCommentIn;
    type Out = DocState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveUncommentIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path relative to the project.
    #[arg(index = 2)]
    pub path: String,
    /// The draft comment's id.
    #[arg(index = 3)]
    pub comment: String,
}

impl Validate for DriveUncommentIn {}

pub struct DriveUncomment;

impl Op for DriveUncomment {
    const SPEC: Spec = Spec {
        name: "drive.uncomment",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Delete a comment from a Drive document's draft",
        guidance: "Delete one comment of the person's draft review of the document. The draft goes with its last comment. A sent comment cannot be deleted. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.comments_changed.",
    };
    type In = DriveUncommentIn;
    type Out = DocState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveSendCommentsIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path relative to the project.
    #[arg(index = 2)]
    pub path: String,
    /// The session whose agent gets the comments: an id from session.list (`box/s-1` names another machine), a name or a slug. Any machine.
    #[arg(index = 3)]
    pub session: String,
    /// A comment on the document as a whole, sent first. It is not kept in the draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub note: Option<String>,
}

impl Validate for DriveSendCommentsIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveSendCommentsOut {
    pub project: String,
    pub path: String,
    /// The session, as session.list names it.
    pub session: String,
    /// The comments sent.
    pub sent: u32,
    /// The text typed into the agent.
    pub text: String,
}

pub struct DriveSendComments;

impl Op for DriveSendComments {
    const SPEC: Spec = Spec {
        name: "drive.send_comments",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Send a Drive document's draft comments to a session's agent",
        guidance: "Type the person's draft comments on the document into the session's agent as a \"# Document Feedback\" message, then mark the draft sent. \
                   The text names the document by project and path, and by its absolute path when the session runs on the document's machine; each comment carries its quote and lines, so an agent on another machine can act on the text and read the document with drive.read. \
                   The session may run on any machine. An empty draft is invalid. An agent that is blocked gets nothing: it waits on a person. \
                   When the text cannot be typed, nothing is marked and the error's detail.text holds the text. \
                   When it was typed but marking failed, the error says so and the draft stays, so a second send repeats it. \
                   It sends drive.comments_changed.",
    };
    type In = DriveSendCommentsIn;
    type Out = DriveSendCommentsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveCommentsSentIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path relative to the project.
    #[arg(index = 2)]
    pub path: String,
    /// The draft review's id, from drive.comments.
    #[arg(index = 3)]
    pub review: String,
}

impl Validate for DriveCommentsSentIn {}

pub struct DriveCommentsSent;

impl Op for DriveCommentsSent {
    const SPEC: Spec = Spec {
        name: "drive.comments_sent",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Mark a Drive document's draft comments sent",
        guidance: "Mark the person's draft review of the document sent without typing it anywhere: for a caller that delivered the text itself, for example by pasting it. \
                   drive.send_comments does this after it types the text. review must be the document's current draft, else the call is a conflict. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.comments_changed.",
    };
    type In = DriveCommentsSentIn;
    type Out = DocState;
}
