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
}

pub struct CloudLogout;

impl Op for CloudLogout {
    const SPEC: Spec = Spec {
        name: "cloud.logout",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Remove this hub's Ktrlr Cloud token",
        guidance: "Deletes the token file; `removed` is false when there was none. cloud.url stays, and the token stays valid on the server until it is revoked on the account page. \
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
                   The hub skips a document whose content it already pushed to this server (by SHA-256) and answers skipped; force sends it anyway. \
                   Needs `ktrl cloud login` first. A push that fails changed nothing on the server.",
    };
    type In = CloudPushIn;
    type Out = CloudPushOut;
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
