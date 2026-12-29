//! What guests of a share see besides the conversation, and what a guest reads of the documents.

use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::share::{JoinedRef, ShareDecider, ShareDeciderKind, ShareView};
use crate::invalid;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "share";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SharePartsIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// Whether guests see the documents: every Markdown and HTML document in the Drive project of the session's repo, also the ones other work wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub documents: Option<bool>,
    /// Whether guests see the tasks: the ones assigned to the session and everything under them, with their texts and comments as written, earlier ones too. A task the session gets later goes over by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub tasks: Option<bool>,
    /// Whether guests see the diff of the session's checkout, as the Code page shows it first: changed files inside the checkout only, new files that look like keys held back until a person says yes (`share.diff_show`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub diff: Option<bool>,
    /// The agent this call is made for, when a program forwards an agent's call. It only ever names an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub on_behalf_of: Option<ShareDecider>,
}

impl Validate for SharePartsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        if self.documents.is_none() && self.tasks.is_none() && self.diff.is_none() {
            return Err(invalid("say what to switch: documents, tasks or diff, true or false"));
        }
        if self.on_behalf_of.as_ref().is_some_and(|by| by.kind != ShareDeciderKind::Agent || by.name.trim().is_empty()) {
            return Err(invalid("on_behalf_of names an agent: {\"kind\": \"agent\", \"name\": \"...\"}"));
        }
        Ok(())
    }
}

pub struct ShareParts;

impl Op for ShareParts {
    const SPEC: Spec = Spec {
        name: "share.parts",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Switch what guests of a share see besides the conversation",
        guidance: "documents true shows every guest, viewers too, all Markdown and HTML documents in the Drive project of the session's repo; false takes the list away at once, and a document a guest has open gets no more changes. \
                   tasks true shows every guest the title, state, text and comments of the tasks assigned to the session and of everything under them, as written, and of an epic above them the title; it follows the tasks as they change. false takes them away. \
                   diff true shows every guest the changed files of the session's checkout against the branch's base, as the Code page shows them first, and their hunks; a guest cannot ask for another branch or file. A file whose name or added lines look like a key is held back until a person calls share.diff_show, and diff_held of the share lists it. false takes the diff away. \
                   What a guest read before, it has seen. Only a person switches any of them on for a share that runs: an agent session's call fails with kind conflict, and may switch them off. A call that fails switches nothing. Answers the share. Fails with kind conflict for a share that has ended and for documents true when the session has no repo. \
                   Sharing is off by default and not usable yet.",
    };
    type In = SharePartsIn;
    type Out = ShareView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareDiffShowIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// The held file, as `diff_held` of the share names it.
    #[arg(index = 2)]
    pub path: String,
    /// The file's `version` from `diff_held`: the yes is for the file as it was then.
    #[arg(long)]
    pub version: String,
    /// The agent this call is made for, when a program forwards an agent's call. It only ever names an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub on_behalf_of: Option<ShareDecider>,
}

impl Validate for ShareDiffShowIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        if self.path.trim().is_empty() || self.version.trim().is_empty() {
            return Err(invalid("give the held file's path and version, as diff_held of the share names them"));
        }
        if self.on_behalf_of.as_ref().is_some_and(|by| by.kind != ShareDeciderKind::Agent || by.name.trim().is_empty()) {
            return Err(invalid("on_behalf_of names an agent: {\"kind\": \"agent\", \"name\": \"...\"}"));
        }
        Ok(())
    }
}

pub struct ShareDiffShow;

impl Op for ShareDiffShow {
    const SPEC: Spec = Spec {
        name: "share.diff_show",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show guests a file of the shared diff that was held back as a possible key",
        guidance: "Says yes for one file of diff_held, as it is at the version given. Guests then get it like any other changed file. A file that changed since gets a new version and is looked at again, so the call fails with kind conflict, and diff_held shows the new version. \
                   Only a person may say yes: an agent session's call fails with kind conflict. Fails with kind not_found for a file that is not held. Answers the share. \
                   Sharing is off by default and not usable yet.",
    };
    type In = ShareDiffShowIn;
    type Out = ShareView;
}

/// What a document of a joined share is, as far as this ktrlr knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinedDocumentKind {
    Markdown,
    Html,
    Other,
}

/// One document of the host's project. `folder` and `name` are for the tree and for links between documents; `id` opens it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDocumentRef {
    /// The id the host made for this share. It means nothing in another share.
    pub id: String,
    pub title: String,
    /// Where it is in the project, `plans/old`. Empty at the top.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    pub name: String,
    pub kind: JoinedDocumentKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDocuments {
    pub joined: String,
    pub machine: String,
    /// By folder and name, at most 5000.
    pub documents: Vec<JoinedDocumentRef>,
    /// How many documents the host has past the ones it lists.
    #[serde(default)]
    pub left_out: usize,
    /// False until the host's list came: `documents` is empty because it is on its way.
    pub listed: bool,
    /// `documents_revision` of the joined share when this was read.
    pub revision: u64,
}

pub struct ShareJoinedDocuments;

impl Op for ShareJoinedDocuments {
    const SPEC: Spec = Spec {
        name: "share.joined_documents",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the documents of a joined share",
        guidance: "The Markdown and HTML documents of the host's project, while the share's parts list documents: title, folder, file name and the id share.joined_document takes. \
                   Empty until the host's first list came. documents_revision of the joined share rises when the list changes; read it again then.",
    };
    type In = JoinedRef;
    type Out = JoinedDocuments;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JoinedDocumentIn {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// The document's id, from `share.joined_documents`.
    #[arg(index = 2)]
    pub document: String,
}

impl Validate for JoinedDocumentIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        if self.document.trim().is_empty() {
            return Err(invalid("give the document's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinedDocumentState {
    /// The host was asked and has not answered yet.
    Loading,
    Ready,
    /// Over 1 MiB.
    TooBig,
    /// HTML: only its name goes to a guest.
    Html,
    /// Deleted or moved on the host.
    Gone,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDocument {
    pub joined: String,
    pub machine: String,
    pub document: String,
    pub state: JoinedDocumentState,
    /// The front matter of the text, when it has a valid one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front_matter: Option<serde_json::Value>,
    /// The text after the front matter. Empty unless `state` is `ready`.
    #[serde(default)]
    pub body: String,
    /// The line of the file `body` starts on, from 1. The lines of comment threads count from the start of the file.
    #[serde(default = "first_line")]
    pub body_line: u32,
    /// Rises each time the host sent the document.
    pub revision: u64,
}

fn first_line() -> u32 {
    1
}

pub struct ShareJoinedDocument;

impl Op for ShareJoinedDocument {
    const SPEC: Spec = Spec {
        name: "share.joined_document",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read a document of a joined share",
        guidance: "The first read asks the host and answers state loading; share.joined.document says when it came, then read it again. The host sends it again each time it changes, with the same event. \
                   This daemon holds the 16 documents read last; one that fell out is asked for again. State too_big (over 1 MiB), html, gone (deleted or moved) and unreadable come without a text. \
                   Fails with kind not_found for an id the share's list does not have, and kind conflict when the host shares no documents.",
    };
    type In = JoinedDocumentIn;
    type Out = JoinedDocument;
}
