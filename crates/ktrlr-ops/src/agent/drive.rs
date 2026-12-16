use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use reviews::{CloudNews, CloudThreads, DocState, Region, Review};
use schemars::JsonSchema;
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
pub struct DrivePathIn {
    /// The session whose project to give: an id from session.list (`box/s-1` names another machine). Default: the calling session (KTRLR_SESSION), else the git checkout that holds cwd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// A folder on the daemon's machine, for a caller outside any session: the project is owner/repo of the origin remote of the git checkout that holds it. ktrl fills it with its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub cwd: Option<String>,
    /// A project id from drive.projects (`<machine>/drive/<project>`), or one to make: `<machine>/drive/<owner>/<repo>`. Takes the place of the session's or the checkout's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub project: Option<String>,
}

impl Validate for DrivePathIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DrivePathOut {
    /// `<machine>/drive/<project>`.
    pub project: String,
    /// The project folder's absolute path on its own machine, as that machine's OS writes it.
    pub root: String,
    /// The folder was missing and this call made it.
    pub created: bool,
}

pub struct DrivePath;

impl Op for DrivePath {
    const SPEC: Spec = Spec {
        name: "drive.path",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Give the folder of a Drive project, making it when missing",
        guidance: "Answer with the absolute path of a Drive project's folder on its machine, and make the folder first when it is missing. \
                   Without project, the project is the session's own: owner/repo for a session of a repo, workspaces/<name> for a chat in a workspace folder of the Drive. \
                   session defaults to the calling session (KTRLR_SESSION), and the call runs on the session's machine. \
                   With neither, the project is owner/repo of the origin remote of the git checkout on this machine that holds cwd, as drive.init finds it. \
                   With project, the call runs on the machine the id names; a new project must be <owner>/<repo>, shared or workspaces/<name>. \
                   The path is for programs of that machine: another machine cannot open it. \
                   `ktrl drive path` prints the path alone, for `$(ktrl drive path)`; add --json for the whole answer.",
    };
    type In = DrivePathIn;
    type Out = DrivePathOut;
}

/// The link's default name: Hive's, so the skills that write `.hive/<kind>/` keep working.
pub const DEFAULT_LINK: &str = ".hive";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveInitIn {
    /// The session whose checkout gets the link: an id from session.list (`box/s-1` names another machine). Default: the calling session (KTRLR_SESSION), else the git checkout that holds cwd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// A folder on the daemon's machine, for a caller outside any session: the link goes in the top of the git checkout that holds it, for the project of its origin remote. ktrl fills it with its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub cwd: Option<String>,
    /// The link's name in the checkout: one plain name.
    #[serde(default = "default_link")]
    #[arg(long, default_value = DEFAULT_LINK)]
    pub link: String,
    /// Replace a link that points somewhere else. A folder or file in the link's place is never replaced.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub force: bool,
}

fn default_link() -> String {
    DEFAULT_LINK.to_owned()
}

impl Validate for DriveInitIn {
    fn validate(&self) -> Result<(), RpcError> {
        let name = self.link.as_str();
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{name:?} is not a link name")).hint("give one plain name, such as .hive"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// The link was missing and the call made it.
    Created,
    /// The link already pointed at the project folder; nothing changed.
    Kept,
    /// The link pointed elsewhere and force replaced it.
    Replaced,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveInitOut {
    /// `<machine>/drive/<project>`.
    pub project: String,
    /// The project folder's absolute path on its machine: the link's target.
    pub root: String,
    /// The link's absolute path on that machine.
    pub link: String,
    pub state: LinkState,
    /// The project folder was missing and this call made it.
    pub created: bool,
}

pub struct DriveInit;

impl Op for DriveInit {
    const SPEC: Spec = Spec {
        name: "drive.init",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Link a checkout to its Drive project folder",
        guidance: "Make a link (default .hive) at the top of a checkout to its Drive project folder, so files written under it land in Drive. \
                   The checkout is the session's (session, else the calling session from KTRLR_SESSION), and the call runs on the session's machine, with that machine's Drive. \
                   With neither, it is the git checkout on this machine that holds cwd, and the project is owner/repo of its origin remote. \
                   The project is owner/repo for a session of a repo, workspaces/<name> for a chat; a session with neither is invalid. \
                   The project folder is made when it is missing. \
                   A second call changes nothing (state kept). \
                   A link that points elsewhere is a conflict; force replaces it (state replaced) and leaves its old target alone. \
                   A folder or file in the link's place is a conflict, even with force: it is never replaced. \
                   On Windows the link is a folder symlink, which needs Developer Mode on.",
    };
    type In = DriveInitIn;
    type Out = DriveInitOut;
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
                   On an image (kind region), a comment has region {x, y, w, h} in the image's own pixels and crop, the absolute path of a PNG of those pixels on the document's machine, cut when the comment was written; \
                   a review with regions has marked, a PNG of the whole image with each region outlined and numbered in the comments' order. Read the image, the marked copy and each crop with the note to see what the person means. \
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
    /// The document's path relative to the project: a Markdown or HTML document, or an image.
    #[arg(index = 2)]
    pub path: String,
    /// The comment.
    #[arg(index = 3)]
    pub text: String,
    /// The text the comment is on, as it reads in the document's Markdown source, or for an HTML document as its page renders it. Default: none, a comment on the whole document.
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
    /// A draft comment's id: change its text instead of adding one. quote, lines and region are then ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub id: Option<String>,
    /// For an image: the rectangle the comment is on, in the image's own pixels (drive.read gives its width and height). On the command line `x,y,w,h`. Default: none, a comment on the whole image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_parser = parse_region)]
    pub region: Option<Region>,
    /// For an HTML document: a CSS selector of the element the comment is on, or that holds the quote. With no quote, a comment on that element.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[arg(long, default_value = "")]
    pub selector: String,
    /// For an HTML document: the element's tag name, such as `p`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[arg(long, default_value = "")]
    pub tag: String,
    /// For an HTML document: up to 32 characters of rendered text just before the quote, to tell apart a quote that occurs more than once.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[arg(long, default_value = "")]
    pub prefix: String,
    /// For an HTML document: up to 32 characters of rendered text just after the quote.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[arg(long, default_value = "")]
    pub suffix: String,
}

/// The most rendered text an HTML comment keeps on each side of its quote. The page's script sends 32; this leaves room for
/// characters it counts differently.
const MAX_CONTEXT: usize = 64;

fn parse_region(text: &str) -> Result<Region, String> {
    let numbers: Vec<u32> = text.split(',').map(|n| n.trim().parse::<u32>()).collect::<Result<_, _>>().map_err(|_| format!("{text:?} is not x,y,w,h in whole pixels"))?;
    match numbers[..] {
        [x, y, w, h] => Ok(Region { x, y, w, h }),
        _ => Err(format!("{text:?} is not x,y,w,h: give four numbers")),
    }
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
        if let Some(region) = self.region {
            if region.w == 0 || region.h == 0 {
                return Err(RpcError::new(ErrorKind::Invalid, "a region is at least 1 pixel wide and high"));
            }
            if !self.quote.is_empty() {
                return Err(RpcError::new(ErrorKind::Invalid, "a comment is on a quote or on a region, not both"));
            }
        }
        let anchored = [&self.selector, &self.tag, &self.prefix, &self.suffix].iter().any(|f| !f.is_empty());
        if anchored && self.region.is_some() {
            return Err(RpcError::new(ErrorKind::Invalid, "selector, tag, prefix and suffix are for an HTML document; a region is for an image"));
        }
        if anchored && self.selector.trim().is_empty() && self.quote.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "tag, prefix and suffix need a selector or a quote"));
        }
        if [&self.prefix, &self.suffix].iter().any(|f| f.chars().count() > MAX_CONTEXT) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("prefix and suffix are at most {MAX_CONTEXT} characters")));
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
        guidance: "Add a comment to the person's draft review of a Markdown or HTML document or an image, or change a draft comment's text with id. \
                   quote is the text the comment is on, from the document's Markdown source as drive.read gives its body; it must be in the document now, else the call is invalid: the text changed since it was selected. \
                   Without quote the comment is on the whole document. Lines count in the body, as drive.read gives it, and default to the quote's first occurrence; the stored comment counts them in the file, front matter included. \
                   An image (png, jpg, jpeg, gif, webp) takes region instead of quote: a rectangle in its own pixels, inside the width and height drive.read gives; without region the comment is on the whole image. \
                   The first comment makes the draft; drive.send_comments sends it to a session's agent. \
                   An HTML document's comment is on its page as it renders: quote is the rendered text, and selector names the element (a CSS selector that matches one element), with tag, prefix and suffix to find the spot again after the file changes. \
                   It needs a quote or a selector; with a selector alone the comment is on that element. Its lines are those of the quote in the HTML source, and 0 when the source spells it otherwise (tags or entities inside). \
                   Another file cannot be commented on. \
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
    /// The agent of the session that gets the comments, by its name there. Absent: as session.send picks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
}

impl Validate for DriveSendCommentsIn {
    fn validate(&self) -> Result<(), RpcError> {
        super::conversation::named_agent(self.agent.as_deref(), None).map(drop)
    }
}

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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveDiscardCommentsIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path relative to the project.
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for DriveDiscardCommentsIn {}

pub struct DriveDiscardComments;

impl Op for DriveDiscardComments {
    const SPEC: Spec = Spec {
        name: "drive.discard_comments",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Discard a Drive document's draft comments",
        guidance: "Discard the person's unsent draft review of the document: its comments leave the draft and the reader, and the review is kept as dismissed, so drive.comments with status dismissed still returns it. \
                   A document with no draft is left as it is. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.comments_changed.",
    };
    type In = DriveDiscardCommentsIn;
    type Out = DocState;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveCloudThreadsIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path relative to the project.
    #[arg(index = 2)]
    pub path: String,
    /// Every thread the server has for the document. Only the JSON call sets it: cloud.pull_comments sends it.
    #[arg(skip)]
    pub threads: CloudThreads,
}

impl Validate for DriveCloudThreadsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.threads.server.trim().is_empty() || self.threads.document.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "threads needs the server and the document's id on it").hint("cloud.pull_comments calls this; run that instead"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveCloudThreadsOut {
    pub project: String,
    pub path: String,
    /// How many threads the document has on the server now.
    pub threads: u32,
    /// The comments this machine had not seen before, oldest thread first.
    pub news: Vec<CloudNews>,
}

pub struct DriveCloudThreads;

impl Op for DriveCloudThreads {
    const SPEC: Spec = Spec {
        name: "drive.cloud_threads",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Store a Drive document's Ktrlr Cloud threads on its machine",
        guidance: "The hub's cloud.pull_comments calls this with what the server has; call cloud.pull_comments instead. \
                   It replaces the document's threads from that server document with the ones given, so drive.comments lists them, and answers the comments that are new here. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.comments_changed.",
    };
    type In = DriveCloudThreadsIn;
    type Out = DriveCloudThreadsOut;
}
