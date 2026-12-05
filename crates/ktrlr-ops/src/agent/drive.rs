use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
