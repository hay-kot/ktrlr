//! Ktrlr Cloud from ktrlr: sign the hub in to a Ktrlr Cloud server and push Drive documents to it
//! (`.hive/design-docs/2026-12-07-ktrlr-cloud.md`, slice 4).
//!
//! The hub holds the credentials and does every push. A document on another machine is read through the hub with
//! `drive.file`, so that machine needs no token and no way out to the internet (decision 6). The server keeps each
//! document's source as `(machine, project, path)`.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "cloud";

/// The message of the refusal an agent gets for signing the hub in or out.
pub const PERSON_ONLY: &str = "signing ktrlr in to or out of Ktrlr Cloud is the person's call";
/// Its hint.
pub const PERSON_ONLY_HINT: &str = "ask the person to run `ktrl cloud login` and paste a push token from the cloud's account page";

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// The account a token belongs to, as the server tells it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudAccount {
    /// The account's id on the server.
    pub account: String,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudLoginIn {
    /// The server's address, `https://cloud.example.com`; plain `http://` only for localhost. Saved as `cloud.url` in daemon.json.
    /// Default: the `cloud.url` already there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub url: Option<String>,
    /// An API token with scope push, made on the cloud's account page. `ktrl cloud login` reads it from stdin, so it never shows in a
    /// command line or a shell's history.
    #[arg(skip)]
    pub token: String,
}

/// Leaves the token out, so a logged or panicking input never prints it.
impl std::fmt::Debug for CloudLoginIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudLoginIn").field("url", &self.url).finish_non_exhaustive()
    }
}

/// The token is checked where it is used: the CLI builds this input before it reads the token from stdin.
impl Validate for CloudLoginIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.url.as_deref().is_some_and(|url| url.trim().is_empty()) {
            return Err(invalid("give the server's address, or leave --url out to keep cloud.url"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudLoginOut {
    /// The server the hub now pushes to.
    pub url: String,
    pub account: CloudAccount,
    /// Where the token is kept: a file only this machine's user can read.
    pub token_file: String,
}

pub struct CloudLogin;

impl Op for CloudLogin {
    const SPEC: Spec = Spec {
        name: "cloud.login",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Sign this hub in to a Ktrlr Cloud server with an API token",
        guidance: "Checks the token with the server, then keeps it in the token file (`cloud.token_file` in daemon.json, default `cloud-token` in the config home, mode 0600) \
                   and saves url as `cloud.url`. Nothing is saved when the server refuses the token. Make the token on the cloud's account page with scope push. \
                   `ktrl cloud login --url <address>` reads the token from stdin. Run it on the hub: it pushes every machine's documents, so other machines need no token. \
                   The person's call: a caller that is an agent's session is refused.",
    };
    type In = CloudLoginIn;
    type Out = CloudLoginOut;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudLogoutIn {}

impl Validate for CloudLogoutIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudLogoutOut {
    pub token_file: String,
    /// Whether there was a token to remove.
    pub removed: bool,
    /// Whether the server revoked the token. False with no `revoke_error` when there was no token or the server already
    /// refused it.
    pub revoked: bool,
    /// Why the server could not revoke the token, which then stays valid until it expires or is revoked on the account page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_error: Option<String>,
}

pub struct CloudLogout;

impl Op for CloudLogout {
    const SPEC: Spec = Spec {
        name: "cloud.logout",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Revoke and remove this hub's Ktrlr Cloud token",
        guidance: "Revokes the token on the server, then deletes the token file even when the server cannot be reached; `removed` is false when there was no file. \
                   `revoked` says the server stopped accepting the token; `revoke_error` says why it could not, and the token then stays valid until it expires or is revoked on the account page. cloud.url stays. \
                   The person's call: a caller that is an agent's session is refused.",
    };
    type In = CloudLogoutIn;
    type Out = CloudLogoutOut;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudStatusIn {
    /// Only uploads of documents from this machine: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for CloudStatusIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudUpload {
    /// The machine whose Drive holds the document.
    pub machine: String,
    /// The Drive project's id: `<machine>/drive/<project>`.
    pub project: String,
    pub path: String,
    /// The server it went to.
    pub server: String,
    /// The document's id on the server.
    pub document: String,
    /// The document's page on the server.
    pub url: String,
    /// The lowercase hex SHA-256 of what was pushed.
    pub sha256: String,
    /// The server's version of the document after the push.
    pub version: u32,
    /// RFC 3339, UTC.
    pub pushed_at: String,
    /// True when the server answered and no longer holds the document: it was deleted on the web or with cloud.delete from
    /// another hub. The next cloud.push uploads it again. False when the server did not answer.
    #[serde(default)]
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudStatusOut {
    /// `cloud.url` from daemon.json; absent until it is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub token_file: String,
    /// Whether the token file holds a token.
    pub has_token: bool,
    /// The account the token belongs to, when the server answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<CloudAccount>,
    /// Why the hub cannot push now: no url, no token, a refused token or a server that does not answer. Absent when it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What this hub pushed, newest first.
    pub uploads: Vec<CloudUpload>,
    /// `cloud.pull_minutes`: how often the hub pulls comment threads. 0: only when asked.
    pub pull_minutes: u32,
    /// `cloud.inbox`: where new comments by other people post an item. Absent: nowhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<String>,
}

pub struct CloudStatus;

impl Op for CloudStatus {
    const SPEC: Spec = Spec {
        name: "cloud.status",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show whether this hub can push to Ktrlr Cloud, and what it pushed",
        guidance: "Asks the server who the token belongs to, with a short deadline, and lists the uploads this hub recorded, each with the machine whose Drive holds the document. \
                   An upload the server no longer holds says missing; the next cloud.push uploads it again. \
                   error says what is missing or wrong. machine narrows the uploads to one machine's documents.",
    };
    type In = CloudStatusIn;
    type Out = CloudStatusOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudPushIn {
    /// The Drive project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path in the project: a Markdown or HTML file.
    #[arg(index = 2)]
    pub path: String,
    /// Push even when the hub already pushed this exact content to this server.
    #[serde(default)]
    #[arg(long)]
    pub force: bool,
}

impl Validate for CloudPushIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.project.trim().is_empty() {
            return Err(invalid("give the Drive project's id, as drive.projects shows it"));
        }
        if self.path.trim().is_empty() {
            return Err(invalid("give the document's path in the project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudPushOut {
    /// The machine whose Drive holds the document.
    pub machine: String,
    pub project: String,
    pub path: String,
    /// The document's id on the server.
    pub document: String,
    /// The document's page on the server.
    pub url: String,
    pub sha256: String,
    pub version: u32,
    /// True when the hub had already pushed this content here, so it sent nothing.
    pub skipped: bool,
    /// True when the server stored new content. False for a skip, and for a push the server already had.
    pub changed: bool,
}

pub struct CloudPush;

impl Op for CloudPush {
    const SPEC: Spec = Spec {
        name: "cloud.push",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Push one Drive document to Ktrlr Cloud",
        guidance: "Reads the document on its project's machine and sends it from the hub, so a document on a linked machine needs nothing on that machine. \
                   Only Markdown and HTML documents push. The server keeps one document per source (machine, project, path) and replaces it on the next push. \
                   The hub skips a document whose content it already pushed to this server (by SHA-256) and the server still holds, and answers skipped; force sends it anyway. \
                   Needs `ktrl cloud login` first. A push that fails changed nothing on the server.",
    };
    type In = CloudPushIn;
    type Out = CloudPushOut;
}

/// How long a share link lives: `never`, `1d`, `7d` or `30d`.
pub const SHARE_EXPIRIES: &[&str] = &["never", "1d", "7d", "30d"];

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudShareIn {
    /// The Drive project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path in the project: a Markdown or HTML file.
    #[arg(index = 2)]
    pub path: String,
    /// How long the link lives from now: `never`, `1d`, `7d` or `30d`. Sharing again sets it anew and keeps the link.
    #[serde(default = "never")]
    #[arg(long, default_value = "never")]
    pub expires: String,
}

fn never() -> String {
    "never".into()
}

impl Validate for CloudShareIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.project.trim().is_empty() {
            return Err(invalid("give the Drive project's id, as drive.projects shows it"));
        }
        if self.path.trim().is_empty() {
            return Err(invalid("give the document's path in the project"));
        }
        if !SHARE_EXPIRIES.contains(&self.expires.trim()) {
            return Err(invalid(format!("expires is one of {}", SHARE_EXPIRIES.join(", "))));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudShareOut {
    /// The machine whose Drive holds the document.
    pub machine: String,
    pub project: String,
    pub path: String,
    /// The document's id on the server.
    pub document: String,
    /// The read link: anyone with it reads the document without signing in.
    pub url: String,
    /// RFC 3339, UTC. Absent for a link that never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// True when the hub sent the document's content first, because the server did not have it yet.
    pub pushed: bool,
}

pub struct CloudShare;

impl Op for CloudShare {
    const SPEC: Spec = Spec {
        name: "cloud.share",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Make a Ktrlr Cloud read link for one Drive document",
        guidance: "Pushes the document first when the server does not have this content (as cloud.push does), then makes its read link and answers the url. \
                   Anyone with the link reads the document without signing in; the page shows its name and the owner's display name, not the machine or project. \
                   A document has one link: sharing it again keeps the url and sets expires anew. Revoke it with cloud.unshare. Needs `ktrl cloud login` first.",
    };
    type In = CloudShareIn;
    type Out = CloudShareOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudUnshareIn {
    /// The Drive project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path in the project.
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for CloudUnshareIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.project.trim().is_empty() {
            return Err(invalid("give the Drive project's id, as drive.projects shows it"));
        }
        if self.path.trim().is_empty() {
            return Err(invalid("give the document's path in the project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudUnshareOut {
    pub machine: String,
    pub project: String,
    pub path: String,
    /// The document's id on the server. The document stays there; only its link is gone.
    pub document: String,
}

pub struct CloudUnshare;

impl Op for CloudUnshare {
    const SPEC: Spec = Spec {
        name: "cloud.unshare",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Revoke a Drive document's Ktrlr Cloud read link",
        guidance: "The link stops working at once and answers like a link that never existed; the document stays on the server. \
                   Revoking a document with no link succeeds. Fails when this hub never pushed the document to the server in cloud.url.",
    };
    type In = CloudUnshareIn;
    type Out = CloudUnshareOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudDeleteIn {
    /// The Drive project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path in the project.
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for CloudDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.project.trim().is_empty() {
            return Err(invalid("give the Drive project's id, as drive.projects shows it"));
        }
        if self.path.trim().is_empty() {
            return Err(invalid("give the document's path in the project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudDeleteOut {
    pub machine: String,
    pub project: String,
    pub path: String,
    /// The id the document had on the server.
    pub document: String,
    /// False when the server no longer held it (deleted on the web or from another hub). The hub forgets it either way.
    pub deleted: bool,
}

pub struct CloudDelete;

impl Op for CloudDelete {
    const SPEC: Spec = Spec {
        name: "cloud.delete",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Delete a Drive document's copy from Ktrlr Cloud",
        guidance: "Destructive on the server: the document's copy goes, with its read link, its comment threads and its search entry, and there is no undo there. \
                   The file in the Drive stays, so the next cloud.push or cloud.share uploads it again as a new document with a new link. \
                   Comment threads already copied home by cloud.pull_comments stay in drive.comments. The space counts against the account's quota no more. \
                   Fails when this hub never pushed the document to the server in cloud.url. Needs `ktrl cloud login` first.",
    };
    type In = CloudDeleteIn;
    type Out = CloudDeleteOut;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudSharesIn {
    /// Only links to documents from this machine: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for CloudSharesIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudShareLink {
    /// The machine whose Drive holds the document. For a document another hub pushed, the name that hub gave it.
    pub machine: String,
    /// The Drive project's id (`box/drive/shared`) when this hub pushed the document; else the project as the server names it.
    pub project: String,
    pub path: String,
    /// False for a document another hub of the account pushed: cloud.unshare from here does not reach it.
    pub from_this_hub: bool,
    pub document: String,
    /// The read link.
    pub url: String,
    /// RFC 3339, UTC. Absent for a link that never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// RFC 3339, UTC.
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudSharesOut {
    /// The server the links are on.
    pub url: String,
    /// Live links of the account, newest first.
    pub shares: Vec<CloudShareLink>,
}

pub struct CloudShares;

impl Op for CloudShares {
    const SPEC: Spec = Spec {
        name: "cloud.shares",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the account's live Ktrlr Cloud read links",
        guidance: "Asks the server for the account's links that have not expired or been revoked, each with its document's source. \
                   machine narrows them to one machine's documents.",
    };
    type In = CloudSharesIn;
    type Out = CloudSharesOut;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudPullCommentsIn {
    /// Only this Drive project's documents: its id from drive.projects, `<machine>/drive/<project>`. Default: every document this
    /// hub pushed to the server in cloud.url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub project: Option<String>,
    /// Only this document of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 2)]
    pub path: Option<String>,
}

impl Validate for CloudPullCommentsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.project.as_deref().is_some_and(|p| p.trim().is_empty()) {
            return Err(invalid("give the Drive project's id, as drive.projects shows it, or leave it out for every document"));
        }
        if self.path.is_some() && self.project.is_none() {
            return Err(invalid("a path needs its project"));
        }
        Ok(())
    }
}

/// One document a pull read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudPulled {
    /// The machine whose Drive holds the document.
    pub machine: String,
    pub project: String,
    pub path: String,
    /// The document's id on the server.
    pub document: String,
    /// How many threads it has on the server.
    pub threads: u32,
    /// How many comments by other accounts arrived since the last pull.
    pub new: u32,
    /// Why this document was not pulled: the server or its machine did not answer. The others still were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudPullCommentsOut {
    /// The server the threads came from.
    pub url: String,
    pub documents: Vec<CloudPulled>,
}

pub struct CloudPullComments;

impl Op for CloudPullComments {
    const SPEC: Spec = Spec {
        name: "cloud.pull_comments",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Copy Ktrlr Cloud comment threads into ktrlr",
        guidance: "Reads the comment threads of documents this hub pushed and stores them on each document's machine, so drive.comments lists them next to the person's own: \
                   each thread is a review with cloud {server, document, thread, url, outdated, resolved_by}, status open, or dismissed once resolved, and each comment has cloud {id, author, agent}. \
                   Comments by other people that are new post one item to the inbox in cloud.inbox. The hub also pulls on its own every cloud.pull_minutes (default 5). Reply with cloud.reply and resolve with cloud.resolve, using cloud.thread. Needs `ktrl cloud login` first.",
    };
    type In = CloudPullCommentsIn;
    type Out = CloudPullCommentsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudReplyIn {
    /// The Drive project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path in the project.
    #[arg(index = 2)]
    pub path: String,
    /// The thread's id on the server: `cloud.thread` of the review drive.comments lists.
    #[arg(index = 3)]
    pub thread: String,
    /// The reply, Markdown.
    #[arg(index = 4)]
    pub text: String,
}

fn document_and_thread(project: &str, path: &str, thread: &str) -> Result<(), RpcError> {
    if project.trim().is_empty() {
        return Err(invalid("give the Drive project's id, as drive.projects shows it"));
    }
    if path.trim().is_empty() {
        return Err(invalid("give the document's path in the project"));
    }
    if thread.trim().is_empty() {
        return Err(invalid("give the thread's id: cloud.thread of the review drive.comments lists"));
    }
    Ok(())
}

impl Validate for CloudReplyIn {
    fn validate(&self) -> Result<(), RpcError> {
        document_and_thread(&self.project, &self.path, &self.thread)?;
        if self.text.trim().is_empty() {
            return Err(invalid("the reply is empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudReplyOut {
    pub machine: String,
    pub project: String,
    pub path: String,
    pub document: String,
    pub thread: String,
    /// The reply's id on the server.
    pub comment: String,
    /// The badge the web shows on the reply: the calling session's name. Absent for the person's own reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

pub struct CloudReply;

impl Op for CloudReply {
    const SPEC: Spec = Spec {
        name: "cloud.reply",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Reply to a Ktrlr Cloud comment thread",
        guidance: "Posts the reply to the thread on the server as the hub's account, then pulls the document's threads again so drive.comments has it. \
                   A session proved by KTRLR_TOKEN on the hub replies under its session name as the badge readers see; any other caller, such as the app or ktrl in the person's own shell, replies as the person with no badge. \
                   Needs `ktrl cloud login` first.",
    };
    type In = CloudReplyIn;
    type Out = CloudReplyOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CloudResolveIn {
    /// The Drive project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path in the project.
    #[arg(index = 2)]
    pub path: String,
    /// The thread's id on the server: `cloud.thread` of the review drive.comments lists.
    #[arg(index = 3)]
    pub thread: String,
    /// Open a resolved thread again instead.
    #[serde(default)]
    #[arg(long)]
    pub reopen: bool,
}

impl Validate for CloudResolveIn {
    fn validate(&self) -> Result<(), RpcError> {
        document_and_thread(&self.project, &self.path, &self.thread)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudResolveOut {
    pub machine: String,
    pub project: String,
    pub path: String,
    pub document: String,
    pub thread: String,
    pub resolved: bool,
}

pub struct CloudResolve;

impl Op for CloudResolve {
    const SPEC: Spec = Spec {
        name: "cloud.resolve",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Resolve or reopen a Ktrlr Cloud comment thread",
        guidance: "Resolves the thread on the server (reopen opens it again), then pulls the document's threads again: a resolved thread's review is dismissed. \
                   Resolve a thread once its comment is dealt with. Needs `ktrl cloud login` first.",
    };
    type In = CloudResolveIn;
    type Out = CloudResolveOut;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_input_never_prints_its_token() {
        let input = CloudLoginIn { url: Some("https://cloud.example.com".into()), token: "kc_secret_value".into() };
        assert!(!format!("{input:?}").contains("kc_secret"));
        assert!(input.validate().is_ok());
        assert!(CloudLoginIn { url: Some(" ".into()), ..input }.validate().is_err());
    }
}
