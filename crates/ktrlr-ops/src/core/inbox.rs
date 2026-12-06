//! The inbox: items that sources bring in (GitHub searches so far), the inboxes of the workflow sheets they land in, and a
//! "seen up to" mark per inbox. One home machine polls and keeps them; every op takes a `machine` and, without one, the hub
//! uses the `inbox.home` of its `daemon.json`.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// An inbox is `<sheet>/<node>`.
pub fn check_inbox(inbox: &str) -> Result<(), RpcError> {
    match inbox.split_once('/') {
        Some((sheet, node)) if !sheet.is_empty() && !node.is_empty() && !node.contains('/') => Ok(()),
        _ => Err(invalid(format!("inbox {inbox:?} is <sheet>/<node>, as inbox.list shows it"))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxListIn {
    /// The machine whose inbox to read. Default: the hub's `inbox.home` in daemon.json, which is `local` unless set.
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
    /// The sheet file's name without `.yaml`.
    pub id: String,
    pub name: String,
    /// Why the newest edit of the file was refused; the last good version keeps running. Null when the file is fine.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InboxRow {
    /// `<sheet>/<node>`. It names no machine: the row's `machine` does.
    pub id: String,
    pub machine: String,
    pub sheet: String,
    pub node: String,
    pub title: String,
    /// The group the sheet gives the inbox, if any.
    pub folder: Option<String>,
    /// Items newer than the inbox's seen mark.
    pub unread: u64,
    pub open: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SourceRow {
    /// `<sheet>/<node>`.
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
    pub machine: String,
    pub sheets: Vec<SheetRow>,
    pub inboxes: Vec<InboxRow>,
    pub sources: Vec<SourceRow>,
}

pub struct InboxList;

impl Op for InboxList {
    const SPEC: Spec = Spec {
        name: "inbox.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the inbox sheets, inboxes and sources with unread counts",
        guidance: "Sheets are the YAML files in the inbox folder of the home machine's config home. Each inbox node of a sheet is an inbox, shown with its unread and open counts. \
                   Each source node is shown with its last poll and the error of that poll. A sheet whose newest edit was refused shows its error and keeps running as before.",
    };
    type In = InboxListIn;
    type Out = InboxListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemListIn {
    /// The inbox, as `<sheet>/<node>`.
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
    /// The machine whose inbox to read. Default: the hub's `inbox.home` in daemon.json.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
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
    /// Newer than the inbox's seen mark.
    pub unread: bool,
    /// The source's fields. For GitHub: id, kind, repo, num, title, author, state, updatedAt, labels, branch, ci, review, additions, deletions, url.
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemListOut {
    pub machine: String,
    pub inbox: String,
    /// Newest first by `last_event_at`.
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
        guidance: "Each item says whether it is unread: newer than the inbox's seen mark (inbox.seen). \
                   Page with limit and the next cursor of the answer.",
    };
    type In = InboxItemListIn;
    type Out = InboxItemListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemShowIn {
    /// The item's id. One of another machine has a machine part: `box/i-1a2b3c4d`, which also picks the machine.
    #[arg(index = 1)]
    pub item: String,
    /// The machine that holds the item. Default: the machine part of the id, else the hub's `inbox.home`.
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
    /// The inboxes the item is in, as `<sheet>/<node>`.
    pub inboxes: Vec<String>,
}

pub struct InboxItemShow;

impl Op for InboxItemShow {
    const SPEC: Spec = Spec {
        name: "inbox_item.show",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Show one inbox item with its payload and the inboxes it is in",
        guidance: "",
    };
    type In = InboxItemShowIn;
    type Out = InboxItemShowOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxSeenIn {
    /// The inbox, as `<sheet>/<node>`.
    #[arg(index = 1)]
    pub inbox: String,
    /// Mark everything up to this time as seen, in milliseconds since the Unix epoch. Default: now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub up_to: Option<i64>,
    /// The machine whose inbox to mark. Default: the hub's `inbox.home` in daemon.json.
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
    /// Poll the sources of this sheet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub sheet: Option<String>,
    /// Poll the sources that feed this inbox (`<sheet>/<node>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub inbox: Option<String>,
    /// The machine whose sources to poll. Default: the hub's `inbox.home` in daemon.json.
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
    /// The sources the poller was told to read now, as `<sheet>/<node>`. The poll runs after the answer: read the items again, or wait for `inbox.changed`.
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
