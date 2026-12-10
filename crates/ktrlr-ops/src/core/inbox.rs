//! The inbox: items that sources bring in (GitHub searches so far), the inboxes they land in, and a "seen up to" mark per inbox.
//! An inbox is a destination with a generated id (`in-3k9x0abq`) and a title, optionally in a folder, and it exists with or without a
//! workflow (`workflow.rs`) that delivers to it. Every machine runs its own inbox: its daemon keeps its own items. Nothing moves
//! between machines. A client reads them all like sessions: `inbox.list` merges the machines, and every other op goes to the machine
//! its id names (`machine` input, else `local`).

use crate::invalid;
use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::machines::MachineStatus;
use crate::core::runs::check_limit;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "inbox";

pub const DEFAULT_ITEM_LIMIT: usize = 100;
pub const MAX_ITEM_LIMIT: usize = 500;

fn check_machine(machine: &Option<String>) -> Result<(), RpcError> {
    match machine {
        Some(name) if name.trim().is_empty() => Err(invalid("machine is empty")),
        _ => Ok(()),
    }
}

/// An inbox is `<machine>/<id>`, as `inbox.list` shows it. The bare `<id>` is the machine that takes the call.
pub fn check_inbox(inbox: &str) -> Result<(), RpcError> {
    check_id(inbox).map_err(|()| invalid(format!("inbox {inbox:?} is <machine>/<id> or <id>, as inbox.list shows it")))
}

/// A folder is `<machine>/<id>`, as `inbox.list` shows it.
pub fn check_folder(folder: &str) -> Result<(), RpcError> {
    check_id(folder).map_err(|()| invalid(format!("folder {folder:?} is <machine>/<id> or <id>, as inbox.list shows it")))
}

fn check_id(id: &str) -> Result<(), ()> {
    let parts: Vec<&str> = id.split('/').collect();
    if matches!(parts.len(), 1 | 2) && parts.iter().all(|part| !part.is_empty()) { Ok(()) } else { Err(()) }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxListIn {
    /// Only this machine's inboxes. Default: every linked machine, and this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxListIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InboxRow {
    /// `<machine>/<id>`: `local/in-3k9x0abq`, `box/in-3k9x0abq`. The id is generated and never changes.
    pub id: String,
    pub machine: String,
    /// The name people see. A rename changes only this.
    pub title: String,
    /// The id of the folder the inbox sits in (`<machine>/fo-...`), if any.
    pub folder: Option<String>,
    /// Where the inbox sits among the others: lower first.
    pub position: i64,
    /// Open items newer than the inbox's seen mark.
    pub unread: u64,
    /// Items that are not archived.
    pub open: u64,
    /// The inbox's own tags, in the order they were added. Edit them with `tag.edit inbox <id>`.
    pub tags: Vec<String>,
    /// The tags of the inbox's folder and of the folders around it, each once, empty when it sits in none.
    pub folder_tags: Vec<String>,
}

/// A named group of inboxes and folders on one machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FolderRow {
    /// `<machine>/<id>`: `local/fo-3k9x0abq`. It is the id `tag.edit folder` takes.
    pub id: String,
    pub machine: String,
    pub name: String,
    /// The folder it sits in (`<machine>/fo-...`), None at the top.
    pub parent: Option<String>,
    /// Where it sits among the folders of its parent: lower first.
    pub position: i64,
    /// The Inbox section tree shows the folder closed.
    pub collapsed: bool,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxListOut {
    pub inboxes: Vec<InboxRow>,
    /// Every folder, also an empty one.
    pub folders: Vec<FolderRow>,
    /// Every machine asked, with whether it answered. A machine that is offline has a row here and none above.
    pub machines: Vec<MachineStatus>,
}

pub struct InboxList;

impl Op for InboxList {
    const SPEC: Spec = Spec {
        name: "inbox.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the inboxes and folders of every machine with unread counts",
        guidance: "An inbox is a destination on one machine, with or without a workflow that feeds it. Every machine keeps its own, so every row names its machine, and the ids start with it. \
                   Each inbox is shown with its unread and open counts, its folder and its tags. A folder shows even when it holds no inbox. \
                   A machine that is offline shows in machines and has no rows. Workflows are listed by workflow.list.",
    };
    type In = InboxListIn;
    type Out = InboxListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxCreateIn {
    /// The name people see.
    #[arg(index = 1)]
    pub title: String,
    /// The folder to put it in, as `<machine>/<id>` or `<id>`. Default: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub folder: Option<String>,
    /// The machine that keeps the inbox. Default: the machine the folder names, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.title.trim().is_empty() {
            return Err(invalid("an inbox needs a title"));
        }
        self.folder.as_deref().map_or(Ok(()), check_folder)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxCreateOut {
    /// The generated id, `<machine>/in-3k9x0abq`.
    pub id: String,
    pub machine: String,
    pub title: String,
    pub folder: Option<String>,
}

pub struct InboxCreate;

impl Op for InboxCreate {
    const SPEC: Spec = Spec {
        name: "inbox.create",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Make an inbox with a generated id",
        guidance: "An inbox exists on its own. Workflows deliver into it with a `deliver` node that names its id, and other producers can post into it. Answers the id.",
    };
    type In = InboxCreateIn;
    type Out = InboxCreateOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxUpdateIn {
    /// The inbox, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub inbox: String,
    /// A new title. The id stays, so workflows and tags keep working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub title: Option<String>,
    /// The folder to move it to, as `<machine>/<id>` or `<id>`. An empty text takes it out of its folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub folder: Option<String>,
    /// Where it sits among the inboxes: lower first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub position: Option<i64>,
    /// Put it before this inbox, as `<machine>/<id>` or `<id>`, and renumber the inboxes of its folder. An empty text puts it last.
    /// The inbox must sit in the folder this one ends up in. Not together with `position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub before: Option<String>,
    /// The machine that holds the inbox. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_inbox(&self.inbox)?;
        if self.title.is_none() && self.folder.is_none() && self.position.is_none() && self.before.is_none() {
            return Err(invalid("give a title, a folder, a position or before"));
        }
        if self.before.is_some() && self.position.is_some() {
            return Err(invalid("give a position or before, not both"));
        }
        if let Some(before) = self.before.as_deref().filter(|b| !b.is_empty()) {
            check_inbox(before)?;
        }
        if self.title.as_deref().is_some_and(|title| title.trim().is_empty()) {
            return Err(invalid("an inbox needs a title"));
        }
        match self.folder.as_deref() {
            Some("") | None => Ok(()),
            Some(folder) => check_folder(folder),
        }
    }
}

pub struct InboxUpdate;

impl Op for InboxUpdate {
    const SPEC: Spec = Spec {
        name: "inbox.update",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Rename an inbox, move it to a folder or change its position or place",
        guidance: "Only the title, folder and place change (position, or before to put it ahead of a sibling). The id never does. A folder must be on the same machine as the inbox.",
    };
    type In = InboxUpdateIn;
    type Out = InboxCreateOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxDeleteIn {
    /// The inbox, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub inbox: String,
    /// Delete it although a workflow still delivers to it. Those deliver nodes then show "no inbox ... on this machine".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub force: bool,
    /// The machine that holds the inbox. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_inbox(&self.inbox)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxDeleteOut {
    pub id: String,
    pub machine: String,
}

pub struct InboxDelete;

impl Op for InboxDelete {
    const SPEC: Spec = Spec {
        name: "inbox.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete an inbox with its memberships, seen mark and tags",
        guidance: "Refused while a deliver node of a workflow on the machine names the inbox: the error lists the workflows. With force it deletes anyway. The items stay in the store; other inboxes keep theirs.",
    };
    type In = InboxDeleteIn;
    type Out = InboxDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxFolderCreateIn {
    /// The folder's name.
    #[arg(index = 1)]
    pub name: String,
    /// The folder to make it in, as `<machine>/<id>` or `<id>`. Default: none, at the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub parent: Option<String>,
    /// The machine that keeps the folder. Default: the machine the parent names, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxFolderCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.name.trim().is_empty() {
            return Err(invalid("a folder needs a name"));
        }
        self.parent.as_deref().map_or(Ok(()), check_folder)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxFolderOut {
    /// `<machine>/fo-3k9x0abq`.
    pub id: String,
    pub machine: String,
    pub name: String,
    /// The folder it sits in, None at the top.
    pub parent: Option<String>,
    pub position: i64,
    pub collapsed: bool,
}

pub struct InboxFolderCreate;

impl Op for InboxFolderCreate {
    const SPEC: Spec = Spec {
        name: "inbox_folder.create",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Make an inbox folder with a generated id",
        guidance: "A folder exists on its own and stays when it is empty. Folders nest: give parent to make one inside another. Put an inbox in it with inbox.create or inbox.update.",
    };
    type In = InboxFolderCreateIn;
    type Out = InboxFolderOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxFolderUpdateIn {
    /// The folder, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub folder: String,
    /// A new name. The id stays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// The folder to move it into, as `<machine>/<id>` or `<id>`. An empty text moves it to the top. Not itself or a folder inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub parent: Option<String>,
    /// Where it sits among the folders of its parent: lower first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub position: Option<i64>,
    /// Whether the Inbox section tree shows the folder closed. It is kept per machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub collapsed: Option<bool>,
    /// Put it before this folder, as `<machine>/<id>` or `<id>`, and renumber the folders of its parent. An empty text puts it last.
    /// The folder must sit in the parent this one ends up in. Not together with `position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub before: Option<String>,
    /// The machine that holds the folder. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxFolderUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_folder(&self.folder)?;
        if self.name.is_none() && self.parent.is_none() && self.position.is_none() && self.collapsed.is_none() && self.before.is_none() {
            return Err(invalid("give a name, a parent, a position, collapsed or before"));
        }
        if self.before.is_some() && self.position.is_some() {
            return Err(invalid("give a position or before, not both"));
        }
        if let Some(before) = self.before.as_deref().filter(|b| !b.is_empty()) {
            check_folder(before)?;
        }
        if let Some(parent) = self.parent.as_deref().filter(|p| !p.is_empty()) {
            check_folder(parent)?;
        }
        if self.name.as_deref().is_some_and(|name| name.trim().is_empty()) {
            return Err(invalid("a folder needs a name"));
        }
        Ok(())
    }
}

pub struct InboxFolderUpdate;

impl Op for InboxFolderUpdate {
    const SPEC: Spec = Spec {
        name: "inbox_folder.update",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Rename an inbox folder, move it into another folder, change its position or place, or fold it",
        guidance: "Only the name, parent, place (position, or before to put it ahead of a sibling) and collapsed change. The id never does. A parent must be on the same machine as the folder.",
    };
    type In = InboxFolderUpdateIn;
    type Out = InboxFolderOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxFolderDeleteIn {
    /// The folder, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub folder: String,
    /// The machine that holds the folder. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxFolderDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_folder(&self.folder)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxFolderDeleteOut {
    pub id: String,
    pub machine: String,
    /// The inboxes that sat in the folder and moved up into its parent (or to no folder), as `<machine>/<id>`.
    pub moved: Vec<String>,
    /// The folders that sat in it and moved up the same way, as `<machine>/<id>`.
    pub moved_folders: Vec<String>,
}

pub struct InboxFolderDelete;

impl Op for InboxFolderDelete {
    const SPEC: Spec = Spec {
        name: "inbox_folder.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete an inbox folder and move what it holds up one level",
        guidance: "Its inboxes and folders stay and move into the deleted folder's parent, or to the top when it had none. The folder's tags go with it.",
    };
    type In = InboxFolderDeleteIn;
    type Out = InboxFolderDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemListIn {
    /// The inbox, as `<machine>/<id>`. A bare `<id>` is this machine's.
    #[arg(index = 1)]
    pub inbox: String,
    /// The most items to return. Default: 100. At most 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
    /// Items older than this cursor: the `next` of the last call. Default: from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub before: Option<String>,
    /// The machine whose inbox to read. Default: the machine the inbox id names, else `local`. It must not name another machine than the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// List the archived items, newest archived first, instead of the open ones.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub archived: bool,
}

impl Validate for InboxItemListIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_inbox(&self.inbox)?;
        check_machine(&self.machine)?;
        check_limit(self.limit, MAX_ITEM_LIMIT)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemRow {
    /// The item's id: `local/i-1a2b3c4d` for the hub's own, `box/i-1a2b3c4d` for another machine's.
    pub id: String,
    pub machine: String,
    pub title: String,
    pub url: String,
    /// `pr` or `issue`.
    pub kind: String,
    /// The state at the source, lowercase: `open`, `closed` or `merged`.
    pub state: String,
    /// When the item last changed at its source, in milliseconds since the Unix epoch.
    pub last_event_at: i64,
    /// Newer than the inbox's seen mark. An archived item is never unread.
    pub unread: bool,
    /// When the item was archived, in milliseconds since the Unix epoch. Null for an open item.
    pub archived_at: Option<i64>,
    /// Who archived it: `system` when it ended at its source (merged or closed), `manual` for `inbox_item.archive`. Null for an open item.
    pub archived_actor: Option<String>,
    /// `merged` or `closed` for a system archive, `manual` for a manual one. Null for an open item.
    pub archived_reason: Option<String>,
    /// The tags the item gets from the listed inbox, its folder and the item's repository on the machine that keeps the inbox. Items have no tags of their own.
    #[serde(default)]
    pub tags: Vec<String>,
    /// The source's fields. For GitHub: id, kind, repo, num, title, author, state, updatedAt, labels, branch, ci, review, additions, deletions, url.
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemListOut {
    pub machine: String,
    pub inbox: String,
    /// Newest first by `last_event_at`, or newest archived first with `archived`.
    pub items: Vec<InboxItemRow>,
    /// Pass it as `before` for the next page. Null when this page is the last.
    pub next: Option<String>,
}

pub struct InboxItemList;

impl Op for InboxItemList {
    const SPEC: Spec = Spec {
        name: "inbox_item.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the items of one inbox, newest first",
        guidance: "Lists the open items. An item that was merged or closed at its source is archived by the system, and one archived with inbox_item.archive by hand; both show only with archived. \
                   Each open item says whether it is unread: newer than the inbox's seen mark (inbox.seen). \
                   Page with limit and the next cursor of the answer.",
    };
    type In = InboxItemListIn;
    type Out = InboxItemListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemShowIn {
    /// The item's id: `local/i-1a2b3c4d`, or `box/i-1a2b3c4d` for another machine's, which also picks the machine.
    #[arg(index = 1)]
    pub item: String,
    /// The machine that holds the item. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxItemShowIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.item.trim().is_empty() {
            return Err(invalid("give the item's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemShowOut {
    pub id: String,
    pub machine: String,
    pub title: String,
    pub url: String,
    pub kind: String,
    pub state: String,
    /// What names the thing at its source: the source's kind, its scope (the GitHub host) and its id (`owner/repo#7`).
    pub key_kind: String,
    pub key_scope: String,
    pub key_id: String,
    pub first_seen_at: i64,
    pub last_event_at: i64,
    pub payload: Value,
    /// The inboxes the item is in, as `<machine>/<id>`.
    pub inboxes: Vec<String>,
    pub archived_at: Option<i64>,
    pub archived_actor: Option<String>,
    pub archived_reason: Option<String>,
    /// What happened to the item, newest first, at most 100.
    pub events: Vec<InboxItemEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemEvent {
    /// `observed`, `updated`, `labels`, `merged`, `closed` or `reopened`.
    pub kind: String,
    /// `none`, `entered-terminal` or `left-terminal`.
    pub transition: String,
    /// `activity` or `trivial`.
    pub attention: String,
    pub summary: String,
    /// The state and times behind the event, with the previous state and labels when there were any.
    pub detail: Value,
    /// When the daemon wrote the event, in milliseconds since the Unix epoch.
    pub created_at: i64,
}

pub struct InboxItemShow;

impl Op for InboxItemShow {
    const SPEC: Spec = Spec {
        name: "inbox_item.show",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Show one inbox item with its payload, its archive and its recent events",
        guidance: "The events say what changed: it was observed, updated, relabeled, merged, closed or reopened. Merging or closing archives the item; reopening brings it back.",
    };
    type In = InboxItemShowIn;
    type Out = InboxItemShowOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemPrIn {
    /// The item's id: `local/i-1a2b3c4d`, or `box/i-1a2b3c4d` for another machine's, which also picks the machine.
    #[arg(index = 1)]
    pub item: String,
    /// The machine that holds the item. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxItemPrIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.item.trim().is_empty() {
            return Err(invalid("give the item's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemPrReviewer {
    /// A team's name stands in for its login.
    pub login: String,
    /// `approved`, `changes_requested`, `commented`, `dismissed` or `requested`.
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemPrCheck {
    pub name: String,
    /// `passing`, `failing`, `pending` or `skipped`.
    pub state: String,
    /// The check's page, or an empty string when GitHub has none.
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemPrOut {
    pub id: String,
    pub machine: String,
    /// Reviews as GitHub lists the latest of each reviewer, then the reviewers asked and not yet listed. A reviewer who was asked again shows once, as `requested`.
    pub reviewers: Vec<InboxItemPrReviewer>,
    /// Failing first, then pending, passing and skipped; GitHub's order within each. Empty when the newest commit has no checks.
    pub checks: Vec<InboxItemPrCheck>,
}

pub struct InboxItemPr;

impl Op for InboxItemPr {
    const SPEC: Spec = Spec {
        name: "inbox_item.pr",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Ask GitHub for a pull request item's reviewers and checks",
        guidance: "The item must be a GitHub pull request (key_kind github, kind pr), else invalid. The machine that holds the item asks GitHub with its own gh login, so this is a request to GitHub, not a read of the store; \
                   an answer is kept for 60 seconds per pull request. A GitHub failure, or a rate limit pause, is an error that carries GitHub's words.",
    };
    type In = InboxItemPrIn;
    type Out = InboxItemPrOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxSeenIn {
    /// The inbox, as `<machine>/<id>`. A bare `<id>` is this machine's.
    #[arg(index = 1)]
    pub inbox: String,
    /// Mark everything up to this time as seen, in milliseconds since the Unix epoch. Default: now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub up_to: Option<i64>,
    /// The machine whose inbox to mark. Default: the machine the inbox id names, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxSeenIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_inbox(&self.inbox)?;
        check_machine(&self.machine)?;
        if self.up_to.is_some_and(|at| at < 0) {
            return Err(invalid("up_to is a time in milliseconds, 0 or more"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxSeenOut {
    pub machine: String,
    pub inbox: String,
    pub seen_up_to: i64,
    pub unread: u64,
    pub open: u64,
}

pub struct InboxSeen;

impl Op for InboxSeen {
    const SPEC: Spec = Spec {
        name: "inbox.seen",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Mark an inbox seen up to a time",
        guidance: "An item is unread in an inbox when it changed after the inbox's mark. Without up_to the mark is now, which reads everything. \
                   An earlier up_to moves the mark back, so newer items show as unread again.",
    };
    type In = InboxSeenIn;
    type Out = InboxSeenOut;
}

fn archive_default() -> bool {
    true
}

/// The longest title `inbox_item.post` takes, in characters.
pub const MAX_POST_TITLE: usize = 500;
/// The longest body `inbox_item.post` takes, in bytes.
pub const MAX_POST_BODY: usize = 64 * 1024;
/// The longest key `inbox_item.post` takes, in bytes.
pub const MAX_POST_KEY: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemPostIn {
    /// The inbox, as `<machine>/<id>`. A bare `<id>` is this machine's.
    #[arg(index = 1)]
    pub inbox: String,
    /// The item's title: one line.
    #[arg(index = 2)]
    pub title: String,
    /// A link the item opens: http or https.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub url: Option<String>,
    /// More text, as Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    /// Names the item within the inbox: a post with a key the inbox holds updates that item instead of adding one. Default: a new key, so every post adds an item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub key: Option<String>,
    /// The machine whose inbox to post to. Default: the machine the inbox id names, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxItemPostIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_inbox(&self.inbox)?;
        check_machine(&self.machine)?;
        let title = self.title.trim();
        if title.is_empty() {
            return Err(invalid("give the item a title"));
        }
        if title.chars().count() > MAX_POST_TITLE || title.contains('\n') {
            return Err(invalid(format!("the title is one line of at most {MAX_POST_TITLE} characters")));
        }
        if let Some(url) = self.url.as_deref().map(str::trim).filter(|url| !url.is_empty())
            && !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err(invalid(format!("url {url:?} is an http or https address")));
        }
        if self.body.as_ref().is_some_and(|body| body.len() > MAX_POST_BODY) {
            return Err(invalid(format!("the body is at most {} KiB", MAX_POST_BODY / 1024)));
        }
        if let Some(key) = &self.key
            && (key.trim().is_empty() || key.len() > MAX_POST_KEY)
        {
            return Err(invalid(format!("a key is text of 1 to {MAX_POST_KEY} bytes")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemPostOut {
    /// The item's id.
    pub id: String,
    pub machine: String,
    pub inbox: String,
    /// The key the item has in the inbox: the one given, or the generated one.
    pub key: String,
    /// True when the post added the item, false when it updated the item with this key.
    pub created: bool,
}

pub struct InboxItemPost;

impl Op for InboxItemPost {
    const SPEC: Spec = Spec {
        name: "inbox_item.post",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Post an item to an inbox",
        guidance: "For a line an agent or a script reports, such as a summary it wrote. Give key to post the same thing again without a second item: a post with a key the inbox holds replaces that item's title, url and body, and the item shows as unread when one of them changed. \
                   A key names the item in that inbox only. Without key every post adds an item. The item is open, has kind post, and leaves like any item: archive it, or it goes 90 days after it is archived.",
    };
    type In = InboxItemPostIn;
    type Out = InboxItemPostOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemArchiveIn {
    /// The item's id: `local/i-1a2b3c4d`, or `box/i-1a2b3c4d` for another machine's, which also picks the machine.
    #[arg(index = 1)]
    pub item: String,
    /// True (the default) archives the item, false brings it back and clears any archive, whoever made it.
    #[serde(default = "archive_default")]
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub archived: bool,
    /// The machine that holds the item. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxItemArchiveIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.item.trim().is_empty() {
            return Err(invalid("give the item's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemArchiveOut {
    pub id: String,
    pub machine: String,
    /// Whether the item is archived now.
    pub archived: bool,
    pub archived_at: Option<i64>,
    pub archived_actor: Option<String>,
    pub archived_reason: Option<String>,
}

pub struct InboxItemArchive;

impl Op for InboxItemArchive {
    const SPEC: Spec = Spec {
        name: "inbox_item.archive",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Archive an inbox item by hand, or bring it back",
        guidance: "An archived item leaves the open list and its inbox's counts, and shows with inbox_item.list archived. New activity does not bring a manual archive back: only the item being reopened at its source does. \
                   Archived items are deleted 90 days after they were archived.",
    };
    type In = InboxItemArchiveIn;
    type Out = InboxItemArchiveOut;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::json;

    fn check<T: DeserializeOwned + Validate>(value: Value) -> Result<(), RpcError> {
        serde_json::from_value::<T>(value).unwrap().validate()
    }

    #[test]
    fn ids_are_bare_or_name_their_machine() {
        for id in ["in-1", "box/in-1"] {
            assert!(check_inbox(id).is_ok(), "{id}");
            assert!(check_folder(id).is_ok(), "{id}");
        }
        for id in ["", "/in-1", "box/", "a/b/c"] {
            assert!(check_inbox(id).is_err(), "{id}");
            assert!(check_folder(id).is_err(), "{id}");
        }
    }

    #[test]
    fn an_empty_machine_is_refused_everywhere() {
        let ok = |machine: Value| {
            [
                check::<InboxListIn>(json!({"machine": machine})),
                check::<InboxCreateIn>(json!({"title": "PRs", "machine": machine})),
                check::<InboxUpdateIn>(json!({"inbox": "in-1", "title": "PRs", "machine": machine})),
                check::<InboxDeleteIn>(json!({"inbox": "in-1", "machine": machine})),
                check::<InboxFolderCreateIn>(json!({"name": "Work", "machine": machine})),
                check::<InboxFolderUpdateIn>(json!({"folder": "f-1", "name": "Work", "machine": machine})),
                check::<InboxFolderDeleteIn>(json!({"folder": "f-1", "machine": machine})),
                check::<InboxItemListIn>(json!({"inbox": "in-1", "machine": machine})),
                check::<InboxItemShowIn>(json!({"item": "i-1", "machine": machine})),
                check::<InboxItemPrIn>(json!({"item": "i-1", "machine": machine})),
                check::<InboxSeenIn>(json!({"inbox": "in-1", "machine": machine})),
                check::<InboxItemPostIn>(json!({"inbox": "in-1", "title": "t", "machine": machine})),
                check::<InboxItemArchiveIn>(json!({"item": "i-1", "machine": machine})),
            ]
            .map(|r| r.is_ok())
        };
        assert_eq!(ok(json!("box")), [true; 13]);
        assert_eq!(ok(Value::Null), [true; 13]);
        assert_eq!(ok(json!(" ")), [false; 13]);
    }

    #[test]
    fn ops_check_the_ids_they_name() {
        assert!(check::<InboxCreateIn>(json!({"title": " "})).is_err());
        assert!(check::<InboxCreateIn>(json!({"title": "PRs", "folder": "a/b/c"})).is_err());
        assert!(check::<InboxDeleteIn>(json!({"inbox": "a/b/c"})).is_err());
        assert!(check::<InboxFolderCreateIn>(json!({"name": " "})).is_err());
        assert!(check::<InboxFolderDeleteIn>(json!({"folder": "a/b/c"})).is_err());
        assert!(check::<InboxItemListIn>(json!({"inbox": "a/b/c"})).is_err());
        assert!(check::<InboxItemListIn>(json!({"inbox": "in-1", "limit": MAX_ITEM_LIMIT})).is_ok());
        assert!(check::<InboxItemListIn>(json!({"inbox": "in-1", "limit": 0})).is_err());
        for item in [check::<InboxItemShowIn>, check::<InboxItemPrIn>, check::<InboxItemArchiveIn>] {
            assert!(item(json!({"item": "box/i-1"})).is_ok());
            assert!(item(json!({"item": " "})).is_err());
        }
    }

    #[test]
    fn an_inbox_update_changes_something_and_places_it_one_way() {
        let update = |v: Value| check::<InboxUpdateIn>(v);
        for change in [json!({"title": "PRs"}), json!({"folder": ""}), json!({"folder": "f-1"}), json!({"position": 2}), json!({"before": ""}), json!({"before": "in-2"})] {
            let mut v = json!({"inbox": "in-1"});
            v.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            assert!(update(v).is_ok(), "{change}");
        }
        assert!(update(json!({"inbox": "in-1"})).is_err());
        assert!(update(json!({"inbox": "a/b/c", "title": "PRs"})).is_err());
        assert!(update(json!({"inbox": "in-1", "position": 1, "before": "in-2"})).is_err());
        assert!(update(json!({"inbox": "in-1", "before": "a/b/c"})).is_err());
        assert!(update(json!({"inbox": "in-1", "title": " "})).is_err());
        assert!(update(json!({"inbox": "in-1", "folder": "a/b/c"})).is_err());
    }

    #[test]
    fn a_folder_update_changes_something_and_places_it_one_way() {
        let update = |v: Value| check::<InboxFolderUpdateIn>(v);
        for change in [json!({"name": "Work"}), json!({"parent": ""}), json!({"parent": "f-2"}), json!({"position": 2}), json!({"collapsed": true}), json!({"before": ""}), json!({"before": "f-2"})] {
            let mut v = json!({"folder": "f-1"});
            v.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            assert!(update(v).is_ok(), "{change}");
        }
        assert!(update(json!({"folder": "f-1"})).is_err());
        assert!(update(json!({"folder": "a/b/c", "name": "Work"})).is_err());
        assert!(update(json!({"folder": "f-1", "position": 1, "before": "f-2"})).is_err());
        assert!(update(json!({"folder": "f-1", "before": "a/b/c"})).is_err());
        assert!(update(json!({"folder": "f-1", "parent": "a/b/c"})).is_err());
        assert!(update(json!({"folder": "f-1", "name": " "})).is_err());
    }

    #[test]
    fn seen_takes_a_time_from_zero() {
        assert!(check::<InboxSeenIn>(json!({"inbox": "in-1", "up_to": 0})).is_ok());
        assert!(check::<InboxSeenIn>(json!({"inbox": "in-1", "up_to": 1_765_000_000_000_i64})).is_ok());
        assert!(check::<InboxSeenIn>(json!({"inbox": "in-1", "up_to": -1})).is_err());
        assert!(check::<InboxSeenIn>(json!({"inbox": "a/b/c"})).is_err());
    }

    #[test]
    fn a_post_checks_its_title_url_body_and_key_at_their_limits() {
        let post = |extra: Value| {
            let mut v = json!({"inbox": "in-1", "title": "Summary"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            check::<InboxItemPostIn>(v)
        };
        assert!(post(json!({})).is_ok());
        assert!(post(json!({"inbox": "a/b/c"})).is_err());
        assert!(post(json!({"title": " "})).is_err());
        assert!(post(json!({"title": "é".repeat(MAX_POST_TITLE)})).is_ok(), "the title counts characters, not bytes");
        assert!(post(json!({"title": "x".repeat(MAX_POST_TITLE + 1)})).is_err());
        assert!(post(json!({"title": "two\nlines"})).is_err());
        for url in ["https://example.com", "http://example.com", " "] {
            assert!(post(json!({"url": url})).is_ok(), "{url}");
        }
        assert!(post(json!({"url": "ftp://example.com"})).is_err());
        assert_eq!(MAX_POST_BODY, 65_536);
        assert!(post(json!({"body": "x".repeat(MAX_POST_BODY)})).is_ok());
        assert!(post(json!({"body": "x".repeat(MAX_POST_BODY + 1)})).is_err());
        assert!(post(json!({"key": "k".repeat(MAX_POST_KEY)})).is_ok());
        assert!(post(json!({"key": "k".repeat(MAX_POST_KEY + 1)})).is_err());
        assert!(post(json!({"key": " "})).is_err());
    }
}
