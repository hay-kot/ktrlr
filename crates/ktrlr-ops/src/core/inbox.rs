//! The inbox: cards that agents post and workflows deliver, the inboxes they land in, and a "seen up to" mark per inbox. An item of an
//! inbox is one card, whoever sent it.
//! An inbox is a destination with a generated id (`in-3k9x0abq`) and a title, optionally in a folder, and it exists with or without a
//! workflow (`workflow.rs`) that delivers to it. Every machine runs its own inbox: its daemon keeps its own items. Nothing moves
//! between machines. A client reads them all like sessions: `inbox.list` merges the machines, and every other op goes to the machine
//! its id names (`machine` input, else `local`).

use crate::invalid;
use ::inbox::card;
use clap::{Args, ValueEnum};
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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

/// Which cards of an inbox notify, in the bell and on the desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum InboxNotify {
    /// Every new card, and an update that changes what you should know: it turned urgent, it became an error, or the urgent thing worked out.
    Every,
    /// The same, for urgent cards only.
    #[default]
    Urgent,
    /// None. Cards still arrive and count as unread.
    Muted,
}

impl From<InboxNotify> for card::FeedNotify {
    fn from(notify: InboxNotify) -> Self {
        match notify {
            InboxNotify::Every => card::FeedNotify::Every,
            InboxNotify::Urgent => card::FeedNotify::Urgent,
            InboxNotify::Muted => card::FeedNotify::Muted,
        }
    }
}

impl From<card::FeedNotify> for InboxNotify {
    fn from(notify: card::FeedNotify) -> Self {
        match notify {
            card::FeedNotify::Every => InboxNotify::Every,
            card::FeedNotify::Urgent => InboxNotify::Urgent,
            card::FeedNotify::Muted => InboxNotify::Muted,
        }
    }
}

/// How much of a card an inbox's list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum InboxCards {
    /// The whole card. Only a very long text is cut, and opens in place.
    #[default]
    Full,
    /// The title and two lines. The rest shows beside the list.
    Short,
}

impl From<InboxCards> for card::FeedCards {
    fn from(cards: InboxCards) -> Self {
        match cards {
            InboxCards::Full => card::FeedCards::Full,
            InboxCards::Short => card::FeedCards::Short,
        }
    }
}

impl From<card::FeedCards> for InboxCards {
    fn from(cards: card::FeedCards) -> Self {
        match cards {
            card::FeedCards::Full => InboxCards::Full,
            card::FeedCards::Short => InboxCards::Short,
        }
    }
}

/// What happened: it sets the card's word and colour. How loud a card is, is `urgent`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum CardLevel {
    #[default]
    Info,
    Success,
    Error,
}

impl From<CardLevel> for card::Level {
    fn from(level: CardLevel) -> Self {
        match level {
            CardLevel::Info => card::Level::Info,
            CardLevel::Success => card::Level::Success,
            CardLevel::Error => card::Level::Error,
        }
    }
}

impl From<card::Level> for CardLevel {
    fn from(level: card::Level) -> Self {
        match level {
            card::Level::Info => CardLevel::Info,
            card::Level::Success => CardLevel::Success,
            card::Level::Error => CardLevel::Error,
        }
    }
}

/// The kind of a card a caller posts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum CardKind {
    /// The title and body. No data.
    #[default]
    Note,
    /// data: {"version": "v2.14.0", "highlights": ["..."]}, at most 3 highlights. The full notes go in the body.
    Release,
    /// No data: url is the pull request, and the daemon reads its state, checks and size from GitHub.
    Pr,
    /// data: the keys of a `ktrlr-chart` as JSON.
    Chart,
    /// data: {"base64": "...", "alt": "..."}: a PNG, JPEG, GIF or WebP of at most 2 MiB. `ktrl inbox item post --image <FILE>` reads the file.
    Image,
}

impl From<CardKind> for card::Kind {
    fn from(kind: CardKind) -> Self {
        match kind {
            CardKind::Note => card::Kind::Note,
            CardKind::Release => card::Kind::Release,
            CardKind::Pr => card::Kind::Pr,
            CardKind::Chart => card::Kind::Chart,
            CardKind::Image => card::Kind::Image,
        }
    }
}

/// What a card shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InboxCard {
    pub title: String,
    /// The link the card opens, or an empty string.
    pub url: String,
    /// Markdown, or an empty string.
    pub body: String,
    pub level: CardLevel,
    /// Worth an interruption.
    pub urgent: bool,
    /// `note`, `release`, `pr`, `chart` or `image`, `issue` for a GitHub issue a workflow delivered, or `question` for the card of an ask.
    pub kind: String,
    /// What the source says of the thing, lowercase: `open`, `closed` or `merged` for GitHub. An empty string for a card nobody follows.
    pub state: String,
    /// The kind's own fields. release: version, highlights. pr: repo, num, author, branch, ci, review, additions, deletions, labels, from GitHub. chart: the `ktrlr-chart` keys.
    /// image: media_type, width, height, size, digest, alt; read the bytes with inbox_item.image. question: ask, the ask's id. A note a workflow delivered has the other fields its source sent.
    pub data: Map<String, Value>,
}

impl From<card::Card> for InboxCard {
    fn from(card: card::Card) -> Self {
        InboxCard { title: card.title, url: card.url, body: card.body, level: card.level.into(), urgent: card.urgent, kind: card.kind.as_str().to_owned(), state: card.state, data: card.data }
    }
}

impl From<InboxCard> for card::Card {
    fn from(card: InboxCard) -> Self {
        let kind = card::Kind::parse(&card.kind).unwrap_or_default();
        card::Card { title: card.title, url: card.url, body: card.body, level: card.level.into(), urgent: card.urgent, kind, state: card.state, data: card.data }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxListIn {
    /// Only this session's own inbox, on the session's machine: an id as `session.list` shows it, or a name. No row while the session has posted
    /// no card and asked nothing. Without it, the inboxes people made: no session's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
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
    /// Open items that changed after their read mark.
    pub unread: u64,
    /// Items that are not archived.
    pub open: u64,
    pub notify: InboxNotify,
    /// How much of a card its list shows.
    pub cards: InboxCards,
    /// The inbox's own tags, in the order they were added. Edit them with `tag.edit inbox <id>`.
    pub tags: Vec<String>,
    /// The tags of the inbox's folder and of the folders around it, each once, empty when it sits in none.
    pub folder_tags: Vec<String>,
    /// The session this is the own inbox of, as `<machine>/<id>`. Its title is that session's name. Absent for an inbox a person made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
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
                   A machine that is offline shows in machines and has no rows. Workflows are listed by workflow.list. A session's own inbox is left out: ask for it with session.",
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
    pub notify: InboxNotify,
    /// How much of a card its list shows.
    pub cards: InboxCards,
}

pub struct InboxCreate;

impl Op for InboxCreate {
    const SPEC: Spec = Spec {
        name: "inbox.create",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Make an inbox with a generated id",
        guidance: "An inbox exists on its own. Workflows deliver into it with a `deliver` node that names its id, and agents and scripts post into it with inbox_item.post. Its urgent cards notify: inbox.update changes that. Answers the id.",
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
    /// Which of its cards notify, in the bell and on the desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub notify: Option<InboxNotify>,
    /// How much of a card its list shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub cards: Option<InboxCards>,
    /// The machine that holds the inbox. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_inbox(&self.inbox)?;
        if self.title.is_none() && self.folder.is_none() && self.position.is_none() && self.before.is_none() && self.notify.is_none() && self.cards.is_none() {
            return Err(invalid("give a title, a folder, a position, before, notify or cards"));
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
        summary: "Rename an inbox, move it, or set which of its cards notify and how much of them it shows",
        guidance: "Changes the title, the folder, the place (position, or before to put it ahead of a sibling), notify (every, urgent or muted; a new inbox is on urgent) and cards (full or short; a new inbox is on full). The id never changes. A folder must be on the same machine as the inbox. A session's own inbox follows its session: only its cards can change.",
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
        summary: "Delete an inbox with its memberships and tags",
        guidance: "Refused while a deliver node of a workflow on the machine names the inbox: the error lists the workflows. With force it deletes anyway. The items stay in the store; other inboxes keep theirs. A session's own inbox is refused: it goes when the session is recycled or deleted.",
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
    #[serde(flatten)]
    pub card: InboxCard,
    /// When the item last changed at its source, in milliseconds since the Unix epoch.
    pub last_event_at: i64,
    /// It changed after its read mark. An archived item is never unread.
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
    /// The ask of a question card, as ask.list has it at this moment. Absent for every other card, and when the ask is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Value>,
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
                   Each open item says whether it is unread: it changed after its read mark, which inbox_item.mark and inbox.seen set. \
                   Page with limit and the next cursor of the answer; one with large cards holds fewer than limit.",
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
    #[serde(flatten)]
    pub card: InboxCard,
    /// What names the thing at its source: the source's kind, its scope (the GitHub host) and its id (`owner/repo#7`). For a posted card: `post`, the inbox it was first posted to and the key. For a question card: `question`, the session's inbox and the ask's id.
    pub key_kind: String,
    pub key_scope: String,
    pub key_id: String,
    pub first_seen_at: i64,
    pub last_event_at: i64,
    /// The inboxes the item is in, as `<machine>/<id>`.
    pub inboxes: Vec<String>,
    pub archived_at: Option<i64>,
    pub archived_actor: Option<String>,
    pub archived_reason: Option<String>,
    /// What happened to the item, newest first, at most 100.
    pub events: Vec<InboxItemEvent>,
    /// The ask of a question card, as ask.list has it at this moment. Absent for every other card, and when the ask is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Value>,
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
        summary: "Show one inbox item: its card, its archive and its recent events",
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
        summary: "Ask GitHub for a pull request card's reviewers and checks",
        guidance: "The item must be a pull request card (kind pr), else invalid. The machine that holds the item asks GitHub with its own gh login, so this is a request to GitHub, not a read of the store; \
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
    /// Mark the cards read as they were at this time, in milliseconds since the Unix epoch. Default: now.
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
        summary: "Mark every item of an inbox read",
        guidance: "Marks each item read, in the other inboxes that hold it too. An item that changed after up_to (default now) stays unread, and one that changes later is unread again. \
                   Nothing turns unread: inbox_item.mark with read false does that for one item.",
    };
    type In = InboxSeenIn;
    type Out = InboxSeenOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxArchiveReadIn {
    /// The inbox, as `<machine>/<id>`. A bare `<id>` is this machine's.
    #[arg(index = 1)]
    pub inbox: String,
    /// The machine whose inbox to clear. Default: the machine the inbox id names, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxArchiveReadIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_inbox(&self.inbox)?;
        check_machine(&self.machine)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxArchiveReadOut {
    pub machine: String,
    pub inbox: String,
    /// The items this call archived, oldest first: inbox_item.archive with archived false brings each back.
    pub archived: Vec<String>,
}

pub struct InboxArchiveRead;

impl Op for InboxArchiveRead {
    const SPEC: Spec = Spec {
        name: "inbox.archive_read",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Archive every read item of an inbox",
        guidance: "Archives the open items of the inbox that are read, as inbox_item.archive does one by one. An unread item stays, and so does a question that waits for its answer, read or not. \
                   The reply lists what it archived, so a caller can bring them back.",
    };
    type In = InboxArchiveReadIn;
    type Out = InboxArchiveReadOut;
}

fn archive_default() -> bool {
    true
}

/// The longest title `inbox_item.post` takes, in characters.
pub const MAX_POST_TITLE: usize = 500;
/// The longest body `inbox_item.post` takes, in bytes.
pub const MAX_POST_BODY: usize = 64 * 1024;
/// The largest data `inbox_item.post` takes, in bytes of JSON. An image has its own limit.
pub const MAX_POST_DATA: usize = 64 * 1024;
/// The largest image `inbox_item.post` takes, in bytes.
pub const MAX_POST_IMAGE: usize = 2 * 1024 * 1024;
const MAX_IMAGE_ALT: usize = 500;
/// The longest key `inbox_item.post` takes, in bytes.
pub const MAX_POST_KEY: usize = 512;

fn parse_data(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("data is a JSON object".to_owned()),
        Err(e) => Err(format!("data is not valid JSON: {e}")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
#[command(allow_missing_positional = true)]
pub struct InboxItemPostIn {
    /// An inbox to put the card in besides the session's own, as `<machine>/<id>`. A bare `<id>` is this machine's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub inbox: Option<String>,
    /// The card's title: one line that says the outcome.
    #[arg(index = 2)]
    pub title: String,
    /// More text, as Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    #[serde(default)]
    #[arg(long, value_enum, default_value_t)]
    pub level: CardLevel,
    /// Worth interrupting someone for: an urgent card notifies unless its inbox is muted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub urgent: bool,
    /// The link the card opens: http or https. A pr card needs one, to the pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub url: Option<String>,
    /// Names the card: a post with a key that the named inbox or the session's inbox holds replaces that card instead of adding one. Default: the link for a pr card, else a new key, so every post adds a card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub key: Option<String>,
    #[serde(default)]
    #[arg(long, value_enum, default_value_t)]
    pub kind: CardKind,
    /// The kind's fields, as a JSON object. A release and a chart need them, and a note and a pr take none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_data)]
    pub data: Option<Map<String, Value>>,
    /// The session whose own inbox gets the card: an id or a name, `box/<id>` for another machine's. Default: the calling session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// The machine whose inbox to post to. Default: the machine the inbox id names, else the session's, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl InboxItemPostIn {
    fn check_kind(&self) -> Result<(), RpcError> {
        let empty = Map::new();
        let data = self.data.as_ref().unwrap_or(&empty);
        if self.kind == CardKind::Image {
            return check_image(data);
        }
        if self.kind == CardKind::Pr && self.url.as_deref().and_then(card::pull_of_url).is_none() {
            return Err(invalid("a pr card needs url: the pull request, as https://github.com/<owner>/<repo>/pull/<number>"));
        }
        card::check_data(self.kind.into(), data).map_err(invalid)?;
        if Value::Object(data.clone()).to_string().len() > MAX_POST_DATA {
            return Err(invalid(format!("the data is at most {} KiB", MAX_POST_DATA / 1024)));
        }
        Ok(())
    }
}

/// The shape of an image's data. The daemon checks that the bytes are an image when it decodes them.
fn check_image(data: &Map<String, Value>) -> Result<(), RpcError> {
    if let Some(unknown) = data.keys().find(|key| !["base64", "alt"].contains(&key.as_str())) {
        return Err(invalid(format!("an image card's data has base64 and alt, not {unknown:?}")));
    }
    let Some(bytes) = data.get("base64").and_then(Value::as_str).filter(|text| !text.is_empty()) else {
        return Err(invalid("an image card needs data.base64: the file's bytes. ktrl inbox item post --image <FILE> reads them from a file"));
    };
    if bytes.len() > MAX_POST_IMAGE.div_ceil(3) * 4 {
        return Err(invalid(format!("the image is at most {} MiB", MAX_POST_IMAGE >> 20)));
    }
    match data.get("alt") {
        None => Ok(()),
        Some(Value::String(alt)) if alt.chars().count() <= MAX_IMAGE_ALT => Ok(()),
        Some(_) => Err(invalid(format!("alt is text of at most {MAX_IMAGE_ALT} characters"))),
    }
}

impl Validate for InboxItemPostIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.inbox.as_deref().map_or(Ok(()), check_inbox)?;
        check_machine(&self.machine)?;
        if self.session.as_deref().is_some_and(|session| session.trim().is_empty()) {
            return Err(invalid("session is empty"));
        }
        let title = self.title.trim();
        if title.is_empty() {
            return Err(invalid("give the card a title"));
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
        self.check_kind()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemPostOut {
    /// The item's id.
    pub id: String,
    pub machine: String,
    /// The inboxes the card is in, the session's own first.
    pub inboxes: Vec<String>,
    /// The key the card has: post with it again to update the card.
    pub key: String,
    /// True when the post added the card, false when it updated the one with this key.
    pub created: bool,
    /// The card in the session's inbox, when the named inbox is on another machine than the session: each machine keeps its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<InboxItemCopy>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemCopy {
    pub id: String,
    pub machine: String,
    /// The session's inbox.
    pub inbox: String,
}

pub struct InboxItemPost;

impl Op for InboxItemPost {
    const SPEC: Spec = Spec {
        name: "inbox_item.post",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Post a card to the session's inbox and to a named one, or update it by its key",
        guidance: "Post a result worth reading later, never progress. Say the outcome in the title. It goes to your session's inbox by itself: name an inbox only when it matters outside the session. \
                   The same key replaces the card. To an inbox on another machine, both get a copy, and a post without inbox updates only the session's. Only a machine linked to from here can be reached.",
    };
    type In = InboxItemPostIn;
    type Out = InboxItemPostOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemImageIn {
    /// The item's id: `local/i-1a2b3c4d`, or `box/i-1a2b3c4d` for another machine's, which also picks the machine.
    #[arg(index = 1)]
    pub item: String,
    /// The machine that holds the item. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxItemImageIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.item.trim().is_empty() {
            return Err(invalid("give the item's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemImageOut {
    pub id: String,
    pub machine: String,
    pub media_type: String,
    /// The image's bytes, base64.
    pub base64: String,
}

pub struct InboxItemImage;

impl Op for InboxItemImage {
    const SPEC: Spec = Spec {
        name: "inbox_item.image",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read the image of an image card",
        guidance: "Answers the bytes (base64) and media type. The card's data has its size and alt text. Fails with kind not_found when the card has no image.",
    };
    type In = InboxItemImageIn;
    type Out = InboxItemImageOut;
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

fn read_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InboxItemMarkIn {
    /// The item's id: `local/i-1a2b3c4d`, or `box/i-1a2b3c4d` for another machine's, which also picks the machine.
    #[arg(index = 1)]
    pub item: String,
    /// True (the default) marks the item read, false marks it unread.
    #[serde(default = "read_default")]
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub read: bool,
    /// The `last_event_at` of the item as the reader saw it: a change after it stays unread. Default: the item as it is now. Only with `read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub up_to: Option<i64>,
    /// The machine that holds the item. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for InboxItemMarkIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.item.trim().is_empty() {
            return Err(invalid("give the item's id"));
        }
        if self.up_to.is_some_and(|at| at < 0) {
            return Err(invalid("up_to is a time in milliseconds, 0 or more"));
        }
        if self.up_to.is_some() && !self.read {
            return Err(invalid("up_to goes with read"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxItemMarkOut {
    pub id: String,
    pub machine: String,
    /// Whether the item is unread now. True after a read when it changed later than `up_to`.
    pub unread: bool,
    /// The inboxes that hold the item, sorted. Empty when it was marked so already.
    pub inboxes: Vec<String>,
    /// The ones of `inboxes` that this read left with nothing unread.
    pub cleared: Vec<String>,
}

pub struct InboxItemMark;

impl Op for InboxItemMark {
    const SPEC: Spec = Spec {
        name: "inbox_item.mark",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Mark one inbox item read or unread",
        guidance: "An item has one mark for all its inboxes. An item that changes after its mark is unread again. \
                   inbox.seen marks a whole inbox. A read also reads the item's notification.",
    };
    type In = InboxItemMarkIn;
    type Out = InboxItemMarkOut;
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
                check::<InboxListIn>(json!({"session": "s-1", "machine": machine})),
                check::<InboxItemImageIn>(json!({"item": "i-1", "machine": machine})),
                check::<InboxItemArchiveIn>(json!({"item": "i-1", "machine": machine})),
            ]
            .map(|r| r.is_ok())
        };
        assert_eq!(ok(json!("box")), [true; 15]);
        assert_eq!(ok(Value::Null), [true; 15]);
        assert_eq!(ok(json!(" ")), [false; 15]);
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
        for item in [check::<InboxItemShowIn>, check::<InboxItemPrIn>, check::<InboxItemImageIn>, check::<InboxItemArchiveIn>] {
            assert!(item(json!({"item": "box/i-1"})).is_ok());
            assert!(item(json!({"item": " "})).is_err());
        }
    }

    #[test]
    fn an_inbox_update_changes_something_and_places_it_one_way() {
        let update = |v: Value| check::<InboxUpdateIn>(v);
        for change in [
            json!({"title": "PRs"}),
            json!({"folder": ""}),
            json!({"folder": "f-1"}),
            json!({"position": 2}),
            json!({"before": ""}),
            json!({"before": "in-2"}),
            json!({"notify": "muted"}),
            json!({"cards": "short"}),
        ] {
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
    fn a_mark_takes_a_time_only_for_a_read() {
        let mark = |v: Value| check::<InboxItemMarkIn>(v);
        assert!(serde_json::from_value::<InboxItemMarkIn>(json!({"item": "i-1"})).unwrap().read);
        assert!(mark(json!({"item": "box/i-1", "up_to": 0})).is_ok());
        assert!(mark(json!({"item": "i-1", "read": false})).is_ok());
        for bad in [json!({"item": " "}), json!({"item": "i-1", "up_to": -1}), json!({"item": "i-1", "read": false, "up_to": 5})] {
            assert!(mark(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_post_checks_its_title_url_body_and_key_at_their_limits() {
        let post = |extra: Value| {
            let mut v = json!({"inbox": "in-1", "title": "Summary"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            check::<InboxItemPostIn>(v)
        };
        assert!(post(json!({})).is_ok());
        assert!(check::<InboxItemPostIn>(json!({"title": "t"})).is_ok(), "the inbox is optional");
        assert!(post(json!({"session": " "})).is_err());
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

    #[test]
    fn a_post_checks_the_data_its_kind_needs() {
        let post = |extra: Value| {
            let mut v = json!({"inbox": "in-1", "title": "T"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            check::<InboxItemPostIn>(v).map_err(|e| e.message)
        };
        assert!(post(json!({"kind": "release", "data": {"version": "v2"}, "level": "success", "urgent": true})).is_ok());
        assert!(post(json!({"kind": "release"})).unwrap_err().contains("version"));
        assert!(post(json!({"data": {"any": 1}})).unwrap_err().contains("no data"));
        assert!(post(json!({"kind": "pr", "url": "https://github.com/acme/app/pull/7"})).is_ok());
        assert!(post(json!({"kind": "pr", "url": "https://github.com/acme/app"})).unwrap_err().contains("pull request"));
        assert!(post(json!({"kind": "pr", "url": "https://github.com/acme/app/pull/7", "data": {"ci": "passing"}})).is_err());
        let chart = |values: usize| json!({"kind": "chart", "data": {"title": "p95", "start": 0, "step": 60, "series": [{"name": "a", "values": vec![1; values]}]}});
        assert!(post(chart(3)).is_ok());
        assert!(post(json!({"kind": "chart", "data": {"title": "p95"}})).unwrap_err().contains("series"));
        assert!(post(json!({"kind": "image", "data": {"base64": "AAAA", "alt": "A graph"}})).is_ok());
        assert!(post(json!({"kind": "image"})).unwrap_err().contains("--image"));
        assert!(post(json!({"kind": "image", "data": {"base64": "AAAA", "url": "https://example.com/a.png"}})).is_err(), "never a remote image");
        assert!(post(json!({"kind": "image", "data": {"base64": "A".repeat(MAX_POST_IMAGE.div_ceil(3) * 4)}})).is_ok());
        assert!(post(json!({"kind": "image", "data": {"base64": "A".repeat(MAX_POST_IMAGE.div_ceil(3) * 4 + 4)}})).unwrap_err().contains("2 MiB"));
    }
}
