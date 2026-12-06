//! The inbox: items that sources bring in (GitHub searches so far), the inboxes of the workflow sheets they land in, and a
//! "seen up to" mark per inbox. Every machine runs its own inbox: its daemon polls the sheets in its own config home with its own
//! logins and keeps its own items. Nothing moves between machines. A client reads them all like sessions: `inbox.list` merges the
//! machines, and every other op goes to the machine its id names (`machine` input, else `local`).

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "inbox";

pub const DEFAULT_ITEM_LIMIT: usize = 100;
pub const MAX_ITEM_LIMIT: usize = 500;

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

fn check_machine(machine: &Option<String>) -> Result<(), RpcError> {
    match machine {
        Some(name) if name.trim().is_empty() => Err(invalid("machine is empty")),
        _ => Ok(()),
    }
}

/// An inbox is `<machine>/<sheet>/<node>`, as `inbox.list` shows it. The bare `<sheet>/<node>` is the machine that takes the call.
pub fn check_inbox(inbox: &str) -> Result<(), RpcError> {
    let parts: Vec<&str> = inbox.split('/').collect();
    if matches!(parts.len(), 2 | 3) && parts.iter().all(|part| !part.is_empty()) {
        Ok(())
    } else {
        Err(invalid(format!("inbox {inbox:?} is <machine>/<sheet>/<node>, as inbox.list shows it")))
    }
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
pub struct SheetRow {
    /// The sheet file's name without `.yaml`. The same name can be a sheet on several machines: the row's `machine` tells them apart.
    pub id: String,
    pub machine: String,
    pub name: String,
    /// Why the newest edit of the file was refused; the last good version keeps running. Null when the file is fine.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InboxRow {
    /// `<machine>/<sheet>/<node>`: `local/work/mine`, `box/work/mine`.
    pub id: String,
    pub machine: String,
    pub sheet: String,
    pub node: String,
    pub title: String,
    /// The group the sheet gives the inbox, if any.
    pub folder: Option<String>,
    /// Open items newer than the inbox's seen mark.
    pub unread: u64,
    /// Items that are not archived.
    pub open: u64,
    /// The inbox's own tags, in the order they were added. Edit them with `tag.edit inbox <id>`.
    pub tags: Vec<String>,
    /// The tags of the inbox's folder, empty when it has none.
    pub folder_tags: Vec<String>,
}

/// A folder some inbox nodes of a sheet name with `folder:`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FolderRow {
    /// `<machine>/<sheet>/<folder>`: `local/work/Pull requests`. It is the id `tag.edit folder` takes.
    pub id: String,
    pub machine: String,
    pub sheet: String,
    pub name: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SourceRow {
    /// `<machine>/<sheet>/<node>`.
    pub id: String,
    pub machine: String,
    pub sheet: String,
    pub node: String,
    /// The node type: `github`.
    pub kind: String,
    /// When the source was last polled, in milliseconds since the Unix epoch. Null before the first poll.
    pub last_poll_at: Option<i64>,
    /// Why the last poll failed; null when it worked. A failed poll leaves the inboxes as they were.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxListOut {
    pub sheets: Vec<SheetRow>,
    pub inboxes: Vec<InboxRow>,
    /// The folders of the sheets' inboxes, by sheet and name.
    pub folders: Vec<FolderRow>,
    pub sources: Vec<SourceRow>,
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
        summary: "List the inbox sheets, inboxes and sources of every machine with unread counts",
        guidance: "Every machine has its own sheets: the YAML files in the inbox folder of its config home. Each machine polls them with its own logins, so the same sheet name on two machines is two inboxes. \
                   Every row names its machine, and the ids start with it. Each inbox node of a sheet is an inbox, shown with its unread and open counts. \
                   A machine that is offline shows in machines and has no rows. \
                   Each source node is shown with its last poll and the error of that poll. A sheet whose newest edit was refused shows its error and keeps running as before.",
    };
    type In = InboxListIn;
    type Out = InboxListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemListIn {
    /// The inbox, as `<machine>/<sheet>/<node>`. A bare `<sheet>/<node>` is this machine's.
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
        match self.limit {
            Some(n) if n == 0 || n > MAX_ITEM_LIMIT => Err(invalid(format!("limit is between 1 and {MAX_ITEM_LIMIT}"))),
            _ => Ok(()),
        }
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
    /// The inboxes the item is in, as `<machine>/<sheet>/<node>`.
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
pub struct InboxSeenIn {
    /// The inbox, as `<machine>/<sheet>/<node>`. A bare `<sheet>/<node>` is this machine's.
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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxRefreshIn {
    /// Poll the sources of this sheet, as `<sheet>` or `<machine>/<sheet>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub sheet: Option<String>,
    /// Poll the sources that feed this inbox (`<machine>/<sheet>/<node>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub inbox: Option<String>,
    /// The machine whose sources to poll. Default: the machine the sheet or inbox id names, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxRefreshIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.sheet.is_some() && self.inbox.is_some() {
            return Err(invalid("give sheet or inbox, not both"));
        }
        self.inbox.as_deref().map_or(Ok(()), check_inbox)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxRefreshOut {
    pub machine: String,
    /// The sources the poller was told to read now, as `<machine>/<sheet>/<node>`. The poll runs after the answer: read the items again, or wait for `inbox.changed`.
    pub sources: Vec<String>,
}

pub struct InboxRefresh;

impl Op for InboxRefresh {
    const SPEC: Spec = Spec {
        name: "inbox.refresh",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Poll inbox sources now",
        guidance: "Wakes the poller for every source of a sheet or every source that feeds an inbox, whatever their interval. Without either, it wakes every source.",
    };
    type In = InboxRefreshIn;
    type Out = InboxRefreshOut;
}

fn archive_default() -> bool {
    true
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
