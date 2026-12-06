use std::borrow::Cow;
use std::fmt;

use clap::ValueEnum;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use time::format_description::{self, FormatItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ItemType {
    Epic,
    Task,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    #[value(name = "in_progress")]
    InProgress,
    Done,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    Open,
    #[value(name = "in_progress")]
    InProgress,
    Done,
    Cancelled,
    All,
}

impl ItemType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ItemType::Epic => "epic",
            ItemType::Task => "task",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "epic" => Some(ItemType::Epic),
            "task" => Some(ItemType::Task),
            _ => None,
        }
    }
}

impl Status {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::InProgress => "in_progress",
            Status::Done => "done",
            Status::Cancelled => "cancelled",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(Status::Open),
            "in_progress" => Some(Status::InProgress),
            "done" => Some(Status::Done),
            "cancelled" => Some(Status::Cancelled),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Status::Done | Status::Cancelled)
    }
}

impl StatusFilter {
    /// `None` means every status.
    pub fn status(self) -> Option<Status> {
        match self {
            StatusFilter::Open => Some(Status::Open),
            StatusFilter::InProgress => Some(Status::InProgress),
            StatusFilter::Done => Some(Status::Done),
            StatusFilter::Cancelled => Some(Status::Cancelled),
            StatusFilter::All => None,
        }
    }
}

/// Unix nanoseconds; serde as RFC 3339 with nanoseconds (always nine digits, UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(pub i64);

const WIRE_FORMAT: &str = "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:9]Z";

fn wire_format() -> Vec<FormatItem<'static>> {
    format_description::parse_borrowed::<2>(WIRE_FORMAT).expect("WIRE_FORMAT is a valid format description")
}

impl Timestamp {
    pub fn now() -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        Timestamp(i64::try_from(nanos).unwrap_or(i64::MAX))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.0)).map_err(|_| fmt::Error)?;
        let text = at.format(&wire_format()).map_err(|_| fmt::Error)?;
        f.write_str(&text)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let at = OffsetDateTime::parse(&text, &time::format_description::well_known::Rfc3339).map_err(de::Error::custom)?;
        let nanos = i64::try_from(at.unix_timestamp_nanos()).map_err(de::Error::custom)?;
        Ok(Timestamp(nanos))
    }
}

impl JsonSchema for Timestamp {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Timestamp")
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "format": "date-time" })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    pub id: String,
    /// The machine that holds the item: `local` for the daemon's own.
    pub machine: String,
    #[serde(rename = "type")]
    pub kind: ItemType,
    pub status: Status,
    pub title: String,
    pub desc: String,
    pub epic_id: String,
    pub parent_id: String,
    pub session_id: String,
    pub repo: String,
    pub tags: Vec<String>,
    pub blocked: bool,
    pub blocker_ids: Vec<String>,
    pub depth: u32,
    /// Client-defined data. The store keeps it as given and never reads it.
    pub props: Map<String, Value>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// When the item was archived: finished and out of the default lists. Absent while it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Comment {
    pub id: String,
    pub item_id: String,
    pub message: String,
    /// Client-defined data. The store keeps it as given and never reads it.
    pub props: Map<String, Value>,
    pub created_at: Timestamp,
}

#[derive(Debug, thiserror::Error)]
pub enum TaskError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{blocker} blocking {blocked} would make a cycle")]
    Cycle { blocker: String, blocked: String },
    #[error("moving {item} under {parent} would make a cycle: {parent} is {item} or under it")]
    ParentCycle { item: String, parent: String },
    #[error("database is newer than this ktrl; update ktrl")]
    TooNew { found: u32, known: u32 },
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}

#[derive(Clone, Debug)]
pub struct NewItem {
    pub kind: ItemType,
    pub title: String,
    pub desc: String,
    pub parent_id: Option<String>,
    pub repo: String,
    pub tags: Vec<String>,
    pub session_id: String,
    pub props: Map<String, Value>,
}

/// An item with the items to create under it, for `TaskStore::create_tree`.
#[derive(Clone, Debug)]
pub struct NewTree {
    /// A child's `kind` and `parent_id` are ignored: it is a task under its node.
    pub item: NewItem,
    /// The label other nodes name in `blockers`. Empty for none; unique in the tree.
    pub reference: String,
    /// References of nodes that must finish before this one.
    pub blockers: Vec<String>,
    pub children: Vec<NewTree>,
}

#[derive(Clone, Debug, Default)]
pub struct ItemUpdate {
    pub status: Option<Status>,
    pub title: Option<String>,
    pub desc: Option<String>,
    pub session_id: Option<String>,
    pub clear_tags: bool,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    pub add_blocker: Option<String>,
    pub remove_blocker: Option<String>,
    /// Moves the item and everything under it under this parent, keeping ids and comments. Only a task moves: an epic stays a root.
    pub parent_id: Option<String>,
    /// A top-level merge patch (RFC 7396): a `null` value removes its key, any other value replaces it.
    pub props: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default)]
pub struct ListFilter {
    pub epic_id: Option<String>,
    pub status: Option<Status>,
    pub session_id: Option<String>,
    pub repo: Option<String>,
    pub tags: Vec<String>,
    /// List archived items too. They are left out by default.
    pub archived: bool,
}

#[derive(Clone, Debug, Default)]
pub struct NextFilter {
    pub epic_id: Option<String>,
    pub repo: Option<String>,
    pub session_id: Option<String>,
}

/// Everything a write changed, in order, including items whose derived fields moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Created(Item),
    Updated(Item),
    Commented(Comment),
    /// Carries the id only: the item no longer exists to send.
    Deleted(String),
}
