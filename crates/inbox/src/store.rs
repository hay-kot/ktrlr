use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

use crate::card::{Card, FeedCards, FeedNotify, Kind, Level};
use crate::classify::{self, Classification, Transition};

/// The machine every record of this store names. The home daemon only keeps its own data, so the value is fixed here and
/// the socket edge replaces it with the machine's name.
pub const LOCAL: &str = "local";

/// Each entry upgrades the schema by one `user_version`. Append only.
const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE items (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL,
  key_kind TEXT NOT NULL, key_scope TEXT NOT NULL, key_id TEXT NOT NULL,
  title TEXT NOT NULL, url TEXT NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL,
  payload TEXT NOT NULL,
  first_seen_at INTEGER NOT NULL, last_event_at INTEGER NOT NULL,
  UNIQUE (machine, key_kind, key_scope, key_id));
CREATE INDEX items_last_event ON items(last_event_at, id);
CREATE TABLE memberships (
  inbox TEXT NOT NULL, item_id TEXT NOT NULL, source TEXT NOT NULL,
  PRIMARY KEY (inbox, item_id, source));
CREATE INDEX memberships_source ON memberships(source);
CREATE INDEX memberships_item ON memberships(item_id);
CREATE TABLE marks (
  machine TEXT NOT NULL, inbox TEXT NOT NULL, seen_up_to INTEGER NOT NULL,
  PRIMARY KEY (machine, inbox));
",
    "
ALTER TABLE items ADD COLUMN lifecycle TEXT NOT NULL DEFAULT 'unknown';
ALTER TABLE items ADD COLUMN archived_at INTEGER;
ALTER TABLE items ADD COLUMN archived_actor TEXT;
ALTER TABLE items ADD COLUMN archived_reason TEXT;
UPDATE items SET lifecycle = CASE state WHEN 'open' THEN 'active' WHEN 'closed' THEN 'terminal' WHEN 'merged' THEN 'terminal' ELSE 'unknown' END;
CREATE INDEX items_archived ON items(archived_at, id);
CREATE TABLE item_events (
  id INTEGER PRIMARY KEY, item_id TEXT NOT NULL, kind TEXT NOT NULL,
  transition TEXT NOT NULL, attention TEXT NOT NULL, occurrence_key TEXT,
  summary TEXT NOT NULL, detail TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE UNIQUE INDEX item_events_occurrence ON item_events(item_id, occurrence_key) WHERE occurrence_key IS NOT NULL;
CREATE INDEX item_events_item ON item_events(item_id, created_at, id);
",
    "
CREATE TABLE node_kv (
  sheet TEXT NOT NULL, node TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, expires_at INTEGER,
  PRIMARY KEY (sheet, node, key));
CREATE INDEX node_kv_expires ON node_kv(expires_at) WHERE expires_at IS NOT NULL;
",
    "
CREATE TABLE folders (
  machine TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
CREATE TABLE inboxes (
  machine TEXT NOT NULL, id TEXT NOT NULL, title TEXT NOT NULL, folder TEXT, position INTEGER NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
ALTER TABLE node_kv RENAME COLUMN sheet TO workflow;
",
    "
CREATE TABLE notify_baselines (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, baselined_at INTEGER NOT NULL,
  PRIMARY KEY (machine, workflow, node));
CREATE TABLE notify_occurrences (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, item TEXT NOT NULL, occurrence TEXT NOT NULL,
  seen_at INTEGER NOT NULL, fired_at INTEGER,
  PRIMARY KEY (machine, workflow, node, item, occurrence));
CREATE INDEX notify_occurrences_seen ON notify_occurrences(seen_at);
",
    "
ALTER TABLE folders ADD COLUMN parent TEXT;
",
    "
ALTER TABLE folders ADD COLUMN collapsed INTEGER NOT NULL DEFAULT 0;
",
    "
CREATE TABLE start_baselines (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, baselined_at INTEGER NOT NULL,
  PRIMARY KEY (machine, workflow, node));
CREATE TABLE start_items (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, item TEXT NOT NULL, recorded_at INTEGER NOT NULL,
  PRIMARY KEY (machine, workflow, node, item));
",
    "
CREATE TABLE workflow_scopes (workflow TEXT PRIMARY KEY, scope TEXT NOT NULL);
",
    // Adds the foreign keys by a rebuild, which drops the memberships and events of items that no longer exist. The
    // database is backed up before this runs (ktrlr_kernel::db::open). memberships.inbox gets no key: inboxes is keyed
    // by (machine, id).
    "
CREATE TABLE memberships_next (
  inbox TEXT NOT NULL, item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE, source TEXT NOT NULL,
  PRIMARY KEY (inbox, item_id, source));
INSERT INTO memberships_next (inbox, item_id, source) SELECT inbox, item_id, source FROM memberships WHERE item_id IN (SELECT id FROM items);
DROP TABLE memberships;
ALTER TABLE memberships_next RENAME TO memberships;
CREATE INDEX memberships_source ON memberships(source);
CREATE INDEX memberships_item ON memberships(item_id);
CREATE TABLE item_events_next (
  id INTEGER PRIMARY KEY, item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE, kind TEXT NOT NULL,
  transition TEXT NOT NULL, attention TEXT NOT NULL, occurrence_key TEXT,
  summary TEXT NOT NULL, detail TEXT NOT NULL, created_at INTEGER NOT NULL);
INSERT INTO item_events_next (id, item_id, kind, transition, attention, occurrence_key, summary, detail, created_at)
  SELECT id, item_id, kind, transition, attention, occurrence_key, summary, detail, created_at FROM item_events WHERE item_id IN (SELECT id FROM items);
DROP TABLE item_events;
ALTER TABLE item_events_next RENAME TO item_events;
CREATE UNIQUE INDEX item_events_occurrence ON item_events(item_id, occurrence_key) WHERE occurrence_key IS NOT NULL;
CREATE INDEX item_events_item ON item_events(item_id, created_at, id);
",
    // Splits an item's payload into the card's columns, by the rules of `Card::from_message`, so the next poll finds nothing changed.
    "
ALTER TABLE items ADD COLUMN body TEXT NOT NULL DEFAULT '';
ALTER TABLE items ADD COLUMN level TEXT NOT NULL DEFAULT 'info';
ALTER TABLE items ADD COLUMN urgent INTEGER NOT NULL DEFAULT 0;
ALTER TABLE items ADD COLUMN data TEXT NOT NULL DEFAULT '{}';
UPDATE items SET data = json_remove(payload, '$.id');
UPDATE items SET body = data ->> '$.body', data = json_remove(data, '$.body') WHERE json_type(data, '$.body') = 'text';
UPDATE items SET level = data ->> '$.level', data = json_remove(data, '$.level') WHERE json_type(data, '$.level') = 'text' AND data ->> '$.level' IN ('info', 'success', 'error');
UPDATE items SET urgent = data ->> '$.urgent', data = json_remove(data, '$.urgent') WHERE json_type(data, '$.urgent') IN ('true', 'false');
UPDATE items SET data = json_remove(data, '$.title') WHERE json_type(data, '$.title') = 'text';
UPDATE items SET data = json_remove(data, '$.url') WHERE json_type(data, '$.url') = 'text';
UPDATE items SET data = json_remove(data, '$.state') WHERE json_type(data, '$.state') = 'text';
UPDATE items SET data = json_remove(data, '$.kind') WHERE json_type(data, '$.kind') = 'text' AND data ->> '$.kind' IN ('', 'note', 'pr', 'issue');
UPDATE items SET kind = 'note' WHERE kind NOT IN ('note', 'pr', 'issue');
UPDATE items SET state = '' WHERE key_kind = 'post';
ALTER TABLE items DROP COLUMN payload;
CREATE TABLE item_images (
  item_id TEXT PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE, media_type TEXT NOT NULL, bytes BLOB NOT NULL);
ALTER TABLE inboxes ADD COLUMN notify TEXT NOT NULL DEFAULT 'urgent';
",
    // One read mark per card, in place of one per inbox. A card that was read in any of its inboxes stays read. One that is in no inbox
    // now has no mark left to take, and must not come back unread.
    "
ALTER TABLE items ADD COLUMN read_up_to INTEGER NOT NULL DEFAULT 0;
UPDATE items SET read_up_to = CASE WHEN EXISTS (SELECT 1 FROM memberships WHERE item_id = items.id) THEN COALESCE((
  SELECT MIN(items.last_event_at, MAX(marks.seen_up_to)) FROM memberships JOIN marks ON marks.inbox = memberships.inbox WHERE memberships.item_id = items.id), 0)
  ELSE last_event_at END;
DROP TABLE marks;
ALTER TABLE inboxes ADD COLUMN cards TEXT NOT NULL DEFAULT 'full';
",
    "
ALTER TABLE inboxes ADD COLUMN session TEXT;
CREATE UNIQUE INDEX inboxes_session ON inboxes(machine, session) WHERE session IS NOT NULL;
",
];

/// Archived items older than this are deleted with their events and memberships.
pub const ARCHIVED_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;
/// The newest events kept per item.
pub const EVENTS_PER_ITEM: i64 = 500;

/// A notify node forgets an occurrence it has not seen in a poll for this long. Every poll that lists the occurrence renews it, so a
/// listing that never changes does not raise a notification again after the cutoff.
pub const NOTIFY_OCCURRENCE_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, thiserror::Error)]
pub enum InboxError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Open(#[from] ktrlr_kernel::db::OpenError),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}

/// What a source saw about one thing. Its key names it across polls.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub key_kind: String,
    pub key_scope: String,
    pub key_id: String,
    /// When the thing last changed at its source, in ms. It becomes the item's `last_event_at`, which the read mark compares with.
    pub updated_at: i64,
    pub card: Card,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Created,
    Updated,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub machine: String,
    pub key_kind: String,
    pub key_scope: String,
    pub key_id: String,
    pub card: Card,
    pub first_seen_at: i64,
    pub last_event_at: i64,
    /// `active`, `terminal` or `unknown`, from the state.
    pub lifecycle: String,
    /// When the item was archived, in ms. None for an open item.
    pub archived_at: Option<i64>,
    /// `system` (it ended at its source) or `manual`.
    pub archived_actor: Option<String>,
    /// `merged` or `closed` for a system archive, `manual` for a manual one.
    pub archived_reason: Option<String>,
}

/// One thing that happened to an item.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemEvent {
    pub kind: String,
    pub transition: String,
    pub attention: String,
    pub occurrence_key: Option<String>,
    pub summary: String,
    pub detail: Value,
    pub created_at: i64,
}

/// An inbox as `inbox.db` keeps it. Its id is generated and never changes; the title is the name people see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRecord {
    pub id: String,
    pub title: String,
    /// The id of the folder it sits in.
    pub folder: Option<String>,
    pub position: i64,
    pub created_at: i64,
    /// Which of its cards notify.
    pub notify: FeedNotify,
    /// How much of a card its list shows.
    pub cards: FeedCards,
    /// The session this is the own inbox of. None for an inbox a person made.
    pub session: Option<String>,
}

/// The fields of an inbox to change. A `None` field stays as it is.
#[derive(Debug, Clone, Copy, Default)]
pub struct InboxPatch<'a> {
    pub title: Option<&'a str>,
    /// `Some(None)` takes the inbox out of its folder.
    pub folder: Option<Option<&'a str>>,
    pub position: Option<i64>,
    /// Renumbers the inboxes of the folder the inbox ends up in, with this one before the named sibling (`Some(None)`: last).
    /// Not together with `position`.
    pub before: Option<Option<&'a str>>,
    pub notify: Option<FeedNotify>,
    pub cards: Option<FeedCards>,
}

/// `siblings` in their current order, with `moving` taken out and put before `before` (`None`: last).
fn place_before(siblings: Vec<String>, moving: &str, before: Option<&str>, what: &str) -> Result<Vec<String>, InboxError> {
    let mut order: Vec<String> = siblings.into_iter().filter(|sibling| sibling != moving).collect();
    let at = match before {
        None => order.len(),
        Some(before) if before == moving => return Err(InboxError::Invalid(format!("a {what} cannot go before itself"))),
        Some(before) => order.iter().position(|sibling| sibling == before).ok_or_else(|| InboxError::Invalid(format!("before names {before}, which is not a {what} next to it")))?,
    };
    order.insert(at, moving.to_owned());
    Ok(order)
}

/// Gives the rows of `table` in `order` the positions 0..n and returns the position of `moving`. `table` is a fixed name, never input.
fn renumber(tx: &rusqlite::Transaction<'_>, table: &str, order: &[String], moving: &str) -> Result<i64, InboxError> {
    let mut moved = 0;
    for (position, id) in order.iter().enumerate() {
        tx.execute(&format!("UPDATE {table} SET position = ? WHERE machine = ? AND id = ?"), params![position as i64, LOCAL, id])?;
        if id == moving {
            moved = position as i64;
        }
    }
    Ok(moved)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRecord {
    pub id: String,
    pub name: String,
    /// The folder it sits in. None at the top.
    pub parent: Option<String>,
    pub position: i64,
    /// The folder shows no children in the Inbox section tree.
    pub collapsed: bool,
}

/// The fields of a folder to change. A `None` field stays as it is.
#[derive(Debug, Clone, Copy, Default)]
pub struct FolderPatch<'a> {
    pub name: Option<&'a str>,
    /// `Some(None)` moves the folder to the top.
    pub parent: Option<Option<&'a str>>,
    pub position: Option<i64>,
    pub collapsed: Option<bool>,
    /// Renumbers the folders of the parent the folder ends up in, with this one before the named sibling (`Some(None)`: last).
    /// Not together with `position`.
    pub before: Option<Option<&'a str>>,
}

/// What a folder delete moved up to the deleted folder's parent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderDelete {
    pub inboxes: Vec<String>,
    pub folders: Vec<String>,
}

/// A sheet file that becomes the workflow `workflow`: the rows that name the sheet by its file name name the workflow now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetMove {
    pub sheet: String,
    pub workflow: String,
}

/// An inbox node of a sheet (`from` is `<sheet>/<node>`) that becomes the inbox `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxMove {
    pub from: String,
    pub id: String,
    pub title: String,
    pub folder: Option<String>,
}

/// The id rewrite that turns the stores' sheet-shaped ids into generated ones. Applying it twice changes nothing the second time.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Migration {
    pub sheets: Vec<SheetMove>,
    pub folders: Vec<FolderRecord>,
    pub inboxes: Vec<InboxMove>,
}

/// How many rows a `Migration` rewrites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MigrationCounts {
    pub memberships: usize,
    pub exec_items: usize,
    pub kv_rows: usize,
}

/// What a notify node recorded before, as `notify::History` reads it.
pub type NotifyHistory = crate::notify::History;

/// What a start node recorded about the message ids of one poll.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StartHistory {
    /// The node has had its first poll.
    pub baselined: bool,
    /// The ids the node recorded: started, or seen at its first poll.
    pub recorded: std::collections::HashSet<String>,
}

/// What `prune` removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pruned {
    pub items: usize,
    pub events: usize,
    pub occurrences: usize,
}

/// What went with a session's inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedSessionInbox {
    pub inbox: String,
    /// The cards it held that other inboxes still hold. The rest are deleted.
    pub kept: Vec<String>,
}

/// Whether `set_archived` changed anything, and the item as it is now.
#[derive(Debug, Clone, PartialEq)]
pub struct Archive {
    pub item: Item,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemRow {
    pub item: Item,
    /// Open, and changed after its read mark.
    pub unread: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub unread: u64,
    pub open: u64,
}

/// Where the next page of an inbox's items starts: after this item in newest-first order. `at` is the `last_event_at` of an open
/// list and the `archived_at` of an archived one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub at: i64,
    pub id: String,
}

impl Cursor {
    pub fn parse(text: &str) -> Option<Cursor> {
        let (at, id) = text.split_once(':')?;
        if id.is_empty() {
            return None;
        }
        Some(Cursor { at: at.parse().ok()?, id: id.to_owned() })
    }
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.at, self.id)
    }
}

pub struct InboxStore {
    conn: Connection,
    /// Raised by every write to the inboxes that exist or to `workflow_scopes`.
    wiring_changes: u64,
}

const ITEM_COLUMNS: &str =
    "id, machine, key_kind, key_scope, key_id, title, url, body, level, urgent, kind, state, data, first_seen_at, last_event_at, lifecycle, archived_at, archived_actor, archived_reason";

impl InboxStore {
    pub fn open(path: &Path) -> Result<Self, InboxError> {
        let conn = ktrlr_kernel::db::open(path, MIGRATIONS)?;
        Ok(InboxStore { conn, wiring_changes: 0 })
    }

    pub fn open_in_memory() -> Result<Self, InboxError> {
        let conn = ktrlr_kernel::db::open_in_memory(MIGRATIONS)?;
        Ok(InboxStore { conn, wiring_changes: 0 })
    }

    /// Differs from an earlier answer when `has_inbox` or `workflow_scope` may answer differently since. It can move when they do
    /// not: a write that failed counts too.
    pub fn wiring_changes(&self) -> u64 {
        self.wiring_changes
    }

    /// Writes what a source saw and classifies the change against what was stored. A thing whose card is
    /// the same as stored writes nothing, so a poll that finds no change leaves every row (and the `last_event_at` the unread count
    /// reads) as it was. A change that is a state change or activity adds an event; entering a terminal state archives the item as
    /// `system` and leaving it clears the archive, whoever made it. Returns the item's id.
    pub fn upsert(&mut self, observation: &Observation, now: i64) -> Result<(String, Outcome), InboxError> {
        let stored = find_item(&self.conn, &observation.key_kind, &observation.key_scope, &observation.key_id)?;
        self.write(stored, observation, now)
    }

    /// Like `upsert` for the item with this id, which keeps its own key whatever the observation says.
    pub fn update(&mut self, id: &str, observation: &Observation, now: i64) -> Result<Outcome, InboxError> {
        let item = self.get(id)?;
        Ok(self.write(Some(item), observation, now)?.1)
    }

    fn write(&mut self, stored: Option<Item>, observation: &Observation, now: i64) -> Result<(String, Outcome), InboxError> {
        let card = &observation.card;
        let data = Value::Object(card.data.clone()).to_string();
        let seen_at = if observation.updated_at > 0 { observation.updated_at } else { now };
        let tx = self.conn.transaction()?;
        let result = match stored {
            None => {
                let id = new_id();
                let classed = Observation { updated_at: seen_at, ..observation.clone() };
                let class = classify::classify(None, &classed);
                tx.execute(
                    &format!("INSERT INTO items ({ITEM_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL)"),
                    params![
                        id,
                        LOCAL,
                        observation.key_kind,
                        observation.key_scope,
                        observation.key_id,
                        card.title,
                        card.url,
                        card.body,
                        card.level.as_str(),
                        card.urgent,
                        card.kind.as_str(),
                        card.state,
                        data,
                        now,
                        seen_at,
                        class.lifecycle.as_str()
                    ],
                )?;
                write_event(&tx, &id, &class, now)?;
                (id, Outcome::Created)
            }
            Some(item) => {
                // An older `updated_at` never moves the item back: a source that serves a stale copy must not make it unread again.
                let content_same = item.card == *card;
                // A source with no time of its own (`updated_at` 0) moves an item's time only when its content changes, so an
                // unchanged poll does not make the item unread again.
                let event_at = if observation.updated_at > 0 || !content_same { item.last_event_at.max(seen_at) } else { item.last_event_at };
                let same = content_same && event_at == item.last_event_at;
                if same {
                    (item.id, Outcome::Unchanged)
                } else {
                    let before =
                        Observation { key_kind: item.key_kind.clone(), key_scope: item.key_scope.clone(), key_id: item.key_id.clone(), updated_at: item.last_event_at, card: item.card.clone() };
                    let classed = Observation { updated_at: if observation.updated_at > 0 { observation.updated_at } else { event_at }, ..observation.clone() };
                    let class = classify::classify(Some(&before), &classed);
                    let (archived_at, actor, reason) = archive_after(&item, &class, now);
                    tx.execute(
                        "UPDATE items SET title = ?, url = ?, body = ?, level = ?, urgent = ?, kind = ?, state = ?, data = ?, last_event_at = ?, lifecycle = ?, archived_at = ?, archived_actor = ?, archived_reason = ? WHERE id = ?",
                        params![
                            card.title,
                            card.url,
                            card.body,
                            card.level.as_str(),
                            card.urgent,
                            card.kind.as_str(),
                            card.state,
                            data,
                            event_at,
                            class.lifecycle.as_str(),
                            archived_at,
                            actor,
                            reason,
                            item.id
                        ],
                    )?;
                    write_event(&tx, &item.id, &class, now)?;
                    (item.id, Outcome::Updated)
                }
            }
        };
        tx.commit()?;
        Ok(result)
    }

    /// Puts `item` in `inbox` for `source`, and takes nothing out: for a source that adds one item at a time, as `inbox_item.post`
    /// does, where `replace_source` would drop the rest. Answers whether the inbox did not hold the item before.
    pub fn add_member(&mut self, inbox: &str, item: &str, source: &str) -> Result<bool, InboxError> {
        let held = self.conn.query_row("SELECT 1 FROM memberships WHERE inbox = ? AND item_id = ?", params![inbox, item], |_| Ok(())).optional()?.is_some();
        self.conn.execute("INSERT OR IGNORE INTO memberships (inbox, item_id, source) VALUES (?, ?, ?)", params![inbox, item, source])?;
        Ok(!held)
    }

    /// Takes `item` out of `inbox`, and deletes it when no other inbox holds it.
    pub fn leave(&mut self, inbox: &str, item: &str) -> Result<(), InboxError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM memberships WHERE inbox = ? AND item_id = ?", params![inbox, item])?;
        tx.execute("DELETE FROM items WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM memberships WHERE item_id = ?1)", params![item])?;
        tx.commit()?;
        Ok(())
    }

    /// Makes an item count as new: unread wherever it was seen, and first in its lists.
    pub fn bump(&mut self, id: &str, now: i64) -> Result<(), InboxError> {
        self.conn.execute("UPDATE items SET last_event_at = MAX(last_event_at, ?) WHERE id = ?", params![now, id])?;
        Ok(())
    }

    /// The posted card `inbox` holds under `key`, whatever scope it was first posted with.
    pub fn posted_card(&self, inbox: &str, key: &str) -> Result<Option<Item>, InboxError> {
        let sql = format!("SELECT {ITEM_COLUMNS} FROM items WHERE key_kind = ?1 AND key_id = ?2 AND id IN (SELECT item_id FROM memberships WHERE inbox = ?3)");
        Ok(self.conn.query_row(&sql, params![crate::POST, key, inbox], row_to_item).optional()?)
    }

    /// The card of an ask.
    pub fn question_card(&self, ask: &str) -> Result<Option<Item>, InboxError> {
        let sql = format!("SELECT {ITEM_COLUMNS} FROM items WHERE key_kind = ?1 AND key_id = ?2");
        Ok(self.conn.query_row(&sql, params![crate::QUESTION, ask], row_to_item).optional()?)
    }

    /// Every question card, as (item, ask).
    pub fn question_cards(&self) -> Result<Vec<(String, String)>, InboxError> {
        let mut statement = self.conn.prepare("SELECT id, key_id FROM items WHERE key_kind = ?")?;
        Ok(statement.query_map(params![crate::QUESTION], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?)
    }

    /// Deletes an item with its memberships, events and image.
    pub fn delete_item(&mut self, id: &str) -> Result<(), InboxError> {
        self.conn.execute("DELETE FROM items WHERE id = ?", params![id])?;
        Ok(())
    }

    pub fn session_inbox(&self, session: &str) -> Result<Option<InboxRecord>, InboxError> {
        Ok(self.inboxes()?.into_iter().find(|inbox| inbox.session.as_deref() == Some(session)))
    }

    /// The session's own inbox, made muted when there is none yet. `title` is only what is kept: a list reads the session's name.
    pub fn ensure_session_inbox(&mut self, session: &str, title: &str, now: i64) -> Result<InboxRecord, InboxError> {
        if let Some(inbox) = self.session_inbox(session)? {
            return Ok(inbox);
        }
        let mut made = self.create_inbox(title, None, now)?;
        made.notify = FeedNotify::Muted;
        made.session = Some(session.to_owned());
        self.conn.execute("UPDATE inboxes SET session = ?, notify = ? WHERE machine = ? AND id = ?", params![session, made.notify.as_str(), LOCAL, made.id])?;
        Ok(made)
    }

    /// Deletes the session's inbox and every card no other inbox holds. None when the session has no inbox.
    pub fn delete_session_inbox(&mut self, session: &str) -> Result<Option<RemovedSessionInbox>, InboxError> {
        let Some(inbox) = self.session_inbox(session)? else { return Ok(None) };
        self.wiring_changes += 1;
        let tx = self.conn.transaction()?;
        let cards: Vec<String> = {
            let mut statement = tx.prepare("SELECT DISTINCT item_id FROM memberships WHERE inbox = ?")?;
            statement.query_map(params![inbox.id], |row| row.get(0))?.collect::<Result<_, _>>()?
        };
        tx.execute("DELETE FROM inboxes WHERE machine = ? AND id = ?", params![LOCAL, inbox.id])?;
        tx.execute("DELETE FROM memberships WHERE inbox = ?", params![inbox.id])?;
        let mut kept = Vec::new();
        for card in cards {
            if tx.execute("DELETE FROM items WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM memberships WHERE item_id = ?1)", params![card])? == 0 {
                kept.push(card);
            }
        }
        tx.commit()?;
        Ok(Some(RemovedSessionInbox { inbox: inbox.id, kept }))
    }

    /// Feeds a state learned by asking the source about one item, as an observation of the item with that state and the time `now`.
    /// An item that already has the state writes nothing.
    pub fn confirm_state(&mut self, id: &str, state: &str, now: i64) -> Result<Outcome, InboxError> {
        let item = self.get(id)?;
        if item.card.state == state {
            return Ok(Outcome::Unchanged);
        }
        let observation = Observation { key_kind: item.key_kind, key_scope: item.key_scope, key_id: item.key_id, updated_at: now, card: Card { state: state.to_owned(), ..item.card } };
        Ok(self.upsert(&observation, now)?.1)
    }

    /// Writes what was learned about the thing a card points at, without a new event: the card stays read and in its place.
    pub fn set_data(&mut self, id: &str, data: &Map<String, Value>) -> Result<Outcome, InboxError> {
        if self.get(id)?.card.data == *data {
            return Ok(Outcome::Unchanged);
        }
        self.conn.execute("UPDATE items SET data = ? WHERE id = ?", params![Value::Object(data.clone()).to_string(), id])?;
        Ok(Outcome::Updated)
    }

    /// Keeps the bytes of an image card, in place of the ones it had. `None` drops them: the card is of another kind now.
    pub fn set_image(&mut self, id: &str, image: Option<(&str, &[u8])>) -> Result<(), InboxError> {
        match image {
            Some((media_type, bytes)) => self.conn.execute("INSERT OR REPLACE INTO item_images (item_id, media_type, bytes) VALUES (?, ?, ?)", params![id, media_type, bytes])?,
            None => self.conn.execute("DELETE FROM item_images WHERE item_id = ?", params![id])?,
        };
        Ok(())
    }

    /// The media type and bytes of an image card.
    pub fn image(&self, id: &str) -> Result<(String, Vec<u8>), InboxError> {
        self.conn
            .query_row("SELECT media_type, bytes FROM item_images WHERE item_id = ?", params![id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?
            .ok_or_else(|| InboxError::NotFound(format!("inbox item {id} has no image")))
    }

    /// The item a key names, if there is one.
    pub fn find(&self, key_kind: &str, key_scope: &str, key_id: &str) -> Result<Option<Item>, InboxError> {
        find_item(&self.conn, key_kind, key_scope, key_id)
    }

    /// The open pull request cards that were posted to an inbox that still exists. No source polls these, so the daemon asks GitHub about
    /// them itself. One that is merged or closed and still shows was posted after that, and has nothing more to learn.
    pub fn posted_pulls(&self, key_kind: &str) -> Result<Vec<Item>, InboxError> {
        let mut statement = self.conn.prepare(&format!("SELECT {ITEM_COLUMNS} FROM items WHERE key_kind = ? AND kind = 'pr' AND archived_at IS NULL AND state NOT IN ('merged', 'closed') AND EXISTS (SELECT 1 FROM memberships WHERE item_id = items.id) ORDER BY id"))?;
        Ok(statement.query_map(params![key_kind], row_to_item)?.collect::<Result<_, _>>()?)
    }

    /// Archives an item by hand, which also reads it, or brings it back. An item that is archived already keeps its actor and reason.
    pub fn set_archived(&mut self, id: &str, archived: bool, now: i64) -> Result<Archive, InboxError> {
        let item = self.get(id)?;
        let changed = archived != item.archived_at.is_some();
        if changed {
            if archived {
                self.conn.execute("UPDATE items SET archived_at = ?, archived_actor = 'manual', archived_reason = 'manual', read_up_to = last_event_at WHERE id = ?", params![now, id])?;
            } else {
                self.conn.execute("UPDATE items SET archived_at = NULL, archived_actor = NULL, archived_reason = NULL WHERE id = ?", params![id])?;
            }
        }
        Ok(Archive { item: self.get(id)?, changed })
    }

    /// Archives an open item for the daemon, with why it left, and reads it. False when it was archived already: an earlier archive keeps
    /// its actor and reason.
    pub fn archive_for(&mut self, id: &str, reason: &str, now: i64) -> Result<bool, InboxError> {
        let changed = self
            .conn
            .execute("UPDATE items SET archived_at = ?, archived_actor = 'system', archived_reason = ?, read_up_to = last_event_at WHERE id = ? AND archived_at IS NULL", params![now, reason, id])?;
        Ok(changed > 0)
    }

    /// The open items of an inbox that are read, oldest first.
    pub fn read_items(&self, inbox: &str) -> Result<Vec<Item>, InboxError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE archived_at IS NULL AND last_event_at <= read_up_to AND id IN (SELECT item_id FROM memberships WHERE inbox = ?) ORDER BY last_event_at, id"
        ))?;
        Ok(statement.query_map(params![inbox], row_to_item)?.collect::<Result<_, _>>()?)
    }

    /// An item's events, newest first.
    pub fn events(&self, id: &str, limit: usize) -> Result<Vec<ItemEvent>, InboxError> {
        let mut statement =
            self.conn.prepare("SELECT kind, transition, attention, occurrence_key, summary, detail, created_at FROM item_events WHERE item_id = ? ORDER BY created_at DESC, id DESC LIMIT ?")?;
        let rows = statement.query_map(params![id, limit as i64], |row| {
            let detail: String = row.get(5)?;
            Ok(ItemEvent {
                kind: row.get(0)?,
                transition: row.get(1)?,
                attention: row.get(2)?,
                occurrence_key: row.get(3)?,
                summary: row.get(4)?,
                detail: serde_json::from_str(&detail).unwrap_or(Value::Null),
                created_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The items `source` puts into some inbox that are not in `present`, which a poll did not return.
    pub fn absent_members(&self, source: &str, present: &[String]) -> Result<Vec<Item>, InboxError> {
        let mut statement = self.conn.prepare(&format!("SELECT {ITEM_COLUMNS} FROM items WHERE id IN (SELECT item_id FROM memberships WHERE source = ?) ORDER BY key_id"))?;
        let items: Vec<Item> = statement.query_map(params![source], row_to_item)?.collect::<Result<_, _>>()?;
        Ok(items.into_iter().filter(|item| !present.contains(&item.id)).collect())
    }

    /// Deletes archived items older than `retention_ms` with their events and memberships, and the events of an item beyond its
    /// newest `events_per_item`.
    pub fn prune(&mut self, now: i64, retention_ms: i64, events_per_item: i64) -> Result<Pruned, InboxError> {
        let tx = self.conn.transaction()?;
        let cutoff = now.saturating_sub(retention_ms);
        let old = "SELECT id FROM items WHERE archived_at IS NOT NULL AND archived_at < ?";
        let mut events = tx.execute(&format!("DELETE FROM item_events WHERE item_id IN ({old})"), params![cutoff])?;
        tx.execute(&format!("DELETE FROM memberships WHERE item_id IN ({old})"), params![cutoff])?;
        let items = tx.execute("DELETE FROM items WHERE archived_at IS NOT NULL AND archived_at < ?", params![cutoff])?;
        events += tx.execute(
            "DELETE FROM item_events WHERE id IN (SELECT id FROM (SELECT id, ROW_NUMBER() OVER (PARTITION BY item_id ORDER BY created_at DESC, id DESC) AS place FROM item_events) WHERE place > ?)",
            params![events_per_item],
        )?;
        let occurrences = tx.execute("DELETE FROM notify_occurrences WHERE seen_at < ?", params![now.saturating_sub(NOTIFY_OCCURRENCE_RETENTION_MS)])?;
        tx.commit()?;
        Ok(Pruned { items, events, occurrences })
    }

    /// Makes `source` put exactly `items` into each of `inboxes`. A row for an item the source no longer returns goes away, except
    /// for an item in `keep`, which stays in the inboxes it already is in (an archived item that left the search). An inbox the
    /// source does not deliver to any more keeps what it holds. Returns the inboxes whose items changed.
    pub fn replace_source(&mut self, source: &str, inboxes: &[String], items: &[String], keep: &[String]) -> Result<Vec<String>, InboxError> {
        let routes: Vec<(String, Vec<String>)> = inboxes.iter().map(|inbox| (inbox.clone(), items.to_vec())).collect();
        self.replace_source_routed(source, &routes, keep)
    }

    /// Like `replace_source`, for a source whose workflow sends different items to different inboxes: each route is an inbox and the
    /// items `source` puts into it. Only the inboxes with a route change: a source that is not wired to an inbox any more, or whose
    /// workflow is gone, leaves the items it put there in place.
    pub fn replace_source_routed(&mut self, source: &str, routes: &[(String, Vec<String>)], keep: &[String]) -> Result<Vec<String>, InboxError> {
        let tx = self.conn.transaction()?;
        let mut changed: Vec<String> = Vec::new();
        let existing: Vec<(String, String)> = {
            let mut statement = tx.prepare("SELECT inbox, item_id FROM memberships WHERE source = ?")?;
            statement.query_map(params![source], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?
        };
        let wanted = |inbox: &str, item: &str| routes.iter().any(|(i, items)| i == inbox && items.iter().any(|it| it == item));
        for (inbox, item) in &existing {
            let routed = routes.iter().any(|(i, _)| i == inbox);
            if routed && !(wanted(inbox, item) || keep.iter().any(|k| k == item)) {
                tx.execute("DELETE FROM memberships WHERE source = ? AND inbox = ? AND item_id = ?", params![source, inbox, item])?;
                note(&mut changed, inbox);
            }
        }
        for (inbox, items) in routes {
            for item in items {
                if !existing.iter().any(|(i, it)| i == inbox && it == item) {
                    tx.execute("INSERT OR IGNORE INTO memberships (inbox, item_id, source) VALUES (?, ?, ?)", params![inbox, item, source])?;
                    note(&mut changed, inbox);
                }
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// The folders of this machine, in the order people put them.
    pub fn folders(&self) -> Result<Vec<FolderRecord>, InboxError> {
        let mut statement = self.conn.prepare("SELECT id, name, parent, position, collapsed FROM folders WHERE machine = ? ORDER BY position, name, id")?;
        let rows = statement.query_map(params![LOCAL], |row| Ok(FolderRecord { id: row.get(0)?, name: row.get(1)?, parent: row.get(2)?, position: row.get(3)?, collapsed: row.get(4)? }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Refuses a parent that does not exist, and one that is `folder` itself or sits inside it, which would make a loop.
    fn check_parent(&self, folder: Option<&str>, parent: Option<&str>) -> Result<(), InboxError> {
        let Some(parent) = parent else { return Ok(()) };
        let folders = self.folders()?;
        let parent_of = |id: &str| folders.iter().find(|f| f.id == id).map(|f| f.parent.as_deref());
        let mut at = Some(parent);
        while let Some(id) = at {
            if Some(id) == folder {
                return Err(InboxError::Invalid("a folder cannot go inside itself or a folder in it".into()));
            }
            at = parent_of(id).ok_or_else(|| no_folder(id))?;
        }
        Ok(())
    }

    pub fn has_folder(&self, id: &str) -> Result<bool, InboxError> {
        Ok(self.conn.query_row("SELECT 1 FROM folders WHERE machine = ? AND id = ?", params![LOCAL, id], |_| Ok(())).optional()?.is_some())
    }

    pub fn create_folder(&mut self, name: &str, parent: Option<&str>) -> Result<FolderRecord, InboxError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(InboxError::Invalid("a folder needs a name".into()));
        }
        self.check_parent(None, parent)?;
        let id = new_folder_id();
        let position: i64 = self.conn.query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM folders WHERE machine = ?", params![LOCAL], |row| row.get(0))?;
        self.conn.execute("INSERT INTO folders (machine, id, name, parent, position) VALUES (?, ?, ?, ?, ?)", params![LOCAL, id, name, parent, position])?;
        Ok(FolderRecord { id, name: name.to_owned(), parent: parent.map(str::to_owned), position, collapsed: false })
    }

    /// Applies `patch` to a folder. The id stays.
    pub fn update_folder(&mut self, id: &str, patch: FolderPatch<'_>) -> Result<FolderRecord, InboxError> {
        let FolderPatch { name, parent, position, collapsed, before } = patch;
        if before.is_some() && position.is_some() {
            return Err(InboxError::Invalid("give a position or before, not both".into()));
        }
        let current = self.folders()?.into_iter().find(|folder| folder.id == id).ok_or_else(|| no_folder(id))?;
        let name = name.map_or(current.name, |name| name.trim().to_owned());
        if name.is_empty() {
            return Err(InboxError::Invalid("a folder needs a name".into()));
        }
        let parent = match parent {
            None => current.parent,
            Some(parent) => {
                self.check_parent(Some(id), parent)?;
                parent.map(str::to_owned)
            }
        };
        let order = match before {
            None => None,
            Some(before) => {
                let siblings = self.folders()?.into_iter().filter(|f| f.parent == parent).map(|f| f.id).collect();
                Some(place_before(siblings, id, before, "folder")?)
            }
        };
        let mut position = position.unwrap_or(current.position);
        let collapsed = collapsed.unwrap_or(current.collapsed);
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE folders SET name = ?, parent = ?, position = ?, collapsed = ? WHERE machine = ? AND id = ?", params![name, parent, position, collapsed, LOCAL, id])?;
        if let Some(order) = order {
            position = renumber(&tx, "folders", &order, id)?;
        }
        tx.commit()?;
        Ok(FolderRecord { id: id.to_owned(), name, parent, position, collapsed })
    }

    /// Deletes a folder. Its inboxes and folders move up into its parent, or to the top when it had none.
    pub fn delete_folder(&mut self, id: &str) -> Result<FolderDelete, InboxError> {
        let tx = self.conn.transaction()?;
        let parent: Option<String> = tx.query_row("SELECT parent FROM folders WHERE machine = ? AND id = ?", params![LOCAL, id], |row| row.get(0)).optional()?.ok_or_else(|| no_folder(id))?;
        let ids = |sql: &str| -> Result<Vec<String>, InboxError> {
            let mut statement = tx.prepare(sql)?;
            Ok(statement.query_map(params![LOCAL, id], |row| row.get(0))?.collect::<Result<_, _>>()?)
        };
        let moved = FolderDelete {
            inboxes: ids("SELECT id FROM inboxes WHERE machine = ? AND folder = ? ORDER BY position, id")?,
            folders: ids("SELECT id FROM folders WHERE machine = ? AND parent = ? ORDER BY position, id")?,
        };
        tx.execute("DELETE FROM folders WHERE machine = ? AND id = ?", params![LOCAL, id])?;
        tx.execute("UPDATE inboxes SET folder = ? WHERE machine = ? AND folder = ?", params![parent, LOCAL, id])?;
        tx.execute("UPDATE folders SET parent = ? WHERE machine = ? AND parent = ?", params![parent, LOCAL, id])?;
        tx.commit()?;
        Ok(moved)
    }

    /// The inboxes of this machine, in the order people put them.
    pub fn inboxes(&self) -> Result<Vec<InboxRecord>, InboxError> {
        let mut statement = self.conn.prepare("SELECT id, title, folder, position, created_at, notify, cards, session FROM inboxes WHERE machine = ? ORDER BY position, created_at, id")?;
        let rows = statement.query_map(params![LOCAL], |row| {
            let (notify, cards): (String, String) = (row.get(5)?, row.get(6)?);
            Ok(InboxRecord {
                id: row.get(0)?,
                title: row.get(1)?,
                folder: row.get(2)?,
                position: row.get(3)?,
                created_at: row.get(4)?,
                notify: FeedNotify::parse(&notify).unwrap_or_default(),
                cards: FeedCards::parse(&cards).unwrap_or_default(),
                session: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn inbox(&self, id: &str) -> Result<InboxRecord, InboxError> {
        self.inboxes()?.into_iter().find(|inbox| inbox.id == id).ok_or_else(|| no_inbox(id))
    }

    pub fn has_inbox(&self, id: &str) -> Result<bool, InboxError> {
        Ok(self.conn.query_row("SELECT 1 FROM inboxes WHERE machine = ? AND id = ?", params![LOCAL, id], |_| Ok(())).optional()?.is_some())
    }

    pub fn create_inbox(&mut self, title: &str, folder: Option<&str>, now: i64) -> Result<InboxRecord, InboxError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(InboxError::Invalid("an inbox needs a title".into()));
        }
        if let Some(folder) = folder
            && !self.has_folder(folder)?
        {
            return Err(no_folder(folder));
        }
        self.wiring_changes += 1;
        let id = new_inbox_id();
        let position: i64 = self.conn.query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM inboxes WHERE machine = ?", params![LOCAL], |row| row.get(0))?;
        self.conn.execute("INSERT INTO inboxes (machine, id, title, folder, position, created_at) VALUES (?, ?, ?, ?, ?, ?)", params![LOCAL, id, title, folder, position, now])?;
        Ok(InboxRecord { id, title: title.to_owned(), folder: folder.map(str::to_owned), position, created_at: now, notify: FeedNotify::default(), cards: FeedCards::default(), session: None })
    }

    /// Applies `patch` to an inbox. The id stays.
    pub fn update_inbox(&mut self, id: &str, patch: InboxPatch<'_>) -> Result<InboxRecord, InboxError> {
        let InboxPatch { title, folder, position, before, notify, cards } = patch;
        if before.is_some() && position.is_some() {
            return Err(InboxError::Invalid("give a position or before, not both".into()));
        }
        let current = self.inbox(id)?;
        let title = title.map_or(current.title.clone(), |title| title.trim().to_owned());
        if title.is_empty() {
            return Err(InboxError::Invalid("an inbox needs a title".into()));
        }
        let folder = match folder {
            None => current.folder.clone(),
            Some(None) => None,
            Some(Some(folder)) if self.has_folder(folder)? => Some(folder.to_owned()),
            Some(Some(folder)) => return Err(no_folder(folder)),
        };
        let order = match before {
            None => None,
            Some(before) => {
                let siblings = self.inboxes()?.into_iter().filter(|i| i.folder == folder && i.session.is_none()).map(|i| i.id).collect();
                Some(place_before(siblings, id, before, "inbox")?)
            }
        };
        let mut position = position.unwrap_or(current.position);
        let notify = notify.unwrap_or(current.notify);
        let cards = cards.unwrap_or(current.cards);
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE inboxes SET title = ?, folder = ?, position = ?, notify = ?, cards = ? WHERE machine = ? AND id = ?",
            params![title, folder, position, notify.as_str(), cards.as_str(), LOCAL, id],
        )?;
        if let Some(order) = order {
            position = renumber(&tx, "inboxes", &order, id)?;
        }
        tx.commit()?;
        Ok(InboxRecord { title, folder, position, notify, cards, ..current })
    }

    /// Deletes an inbox with its memberships, in one transaction. The items stay in the store: other inboxes may hold
    /// them, and an item that no inbox holds is archived or pruned like any other.
    pub fn delete_inbox(&mut self, id: &str) -> Result<(), InboxError> {
        self.wiring_changes += 1;
        let tx = self.conn.transaction()?;
        if tx.execute("DELETE FROM inboxes WHERE machine = ? AND id = ?", params![LOCAL, id])? == 0 {
            return Err(no_inbox(id));
        }
        tx.execute("DELETE FROM memberships WHERE inbox = ?", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// How many rows `migration` would rewrite, for a dry run.
    pub fn count_migration(&self, migration: &Migration) -> Result<MigrationCounts, InboxError> {
        let mut counts = MigrationCounts::default();
        let count = |sql: &str, value: &str| -> Result<usize, InboxError> { Ok(self.conn.query_row(sql, params![value], |row| row.get::<_, i64>(0))? as usize) };
        // A membership row usually moves both its inbox and its source, and counts once.
        let sources: Vec<String> = migration.sheets.iter().map(|sheet| format!("{}/", sheet.sheet)).collect();
        let mut rows = self.conn.prepare("SELECT inbox, source FROM memberships")?;
        for row in rows.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))? {
            let (inbox, source) = row?;
            if migration.inboxes.iter().any(|moved| moved.from == inbox) || sources.iter().any(|prefix| source.starts_with(prefix.as_str())) {
                counts.memberships += 1;
            }
        }
        for sheet in &migration.sheets {
            let prefix = format!("{}/", sheet.sheet);
            let length = prefix.chars().count() as i64;
            counts.exec_items +=
                self.conn.query_row("SELECT COUNT(*) FROM items WHERE key_kind = 'exec' AND substr(key_scope, 1, ?) = ?", params![length, prefix], |row| row.get::<_, i64>(0))? as usize;
            counts.kv_rows += count("SELECT COUNT(*) FROM node_kv WHERE workflow = ?", &sheet.sheet)?;
        }
        Ok(counts)
    }

    /// Rewrites the ids of a sheet-shaped store in one transaction: the folders and inboxes the sheets named become records, and the
    /// memberships, exec item scopes and `kv` rows move to the new ids. Items and events stay as they are.
    pub fn apply_migration(&mut self, migration: &Migration, now: i64) -> Result<(), InboxError> {
        self.wiring_changes += 1;
        let tx = self.conn.transaction()?;
        for folder in &migration.folders {
            tx.execute("INSERT OR IGNORE INTO folders (machine, id, name, parent, position) VALUES (?, ?, ?, ?, ?)", params![LOCAL, folder.id, folder.name, folder.parent, folder.position])?;
        }
        for (position, inbox) in migration.inboxes.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO inboxes (machine, id, title, folder, position, created_at) VALUES (?, ?, ?, ?, ?, ?)",
                params![LOCAL, inbox.id, inbox.title, inbox.folder, position as i64, now],
            )?;
            tx.execute("UPDATE memberships SET inbox = ? WHERE inbox = ?", params![inbox.id, inbox.from])?;
        }
        for sheet in &migration.sheets {
            let prefix = format!("{}/", sheet.sheet);
            let length = prefix.chars().count() as i64;
            let next = format!("{}/", sheet.workflow);
            tx.execute("UPDATE memberships SET source = ?1 || substr(source, ?2 + 1) WHERE substr(source, 1, ?2) = ?3", params![next, length, prefix])?;
            tx.execute("UPDATE items SET key_scope = ?1 || substr(key_scope, ?2 + 1) WHERE key_kind = 'exec' AND substr(key_scope, 1, ?2) = ?3", params![next, length, prefix])?;
            tx.execute("UPDATE node_kv SET workflow = ? WHERE workflow = ?", params![sheet.workflow, sheet.sheet])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The JSON text a script node stored under `key`, if it is set and has not expired at `now`.
    pub fn kv_get(&self, workflow: &str, node: &str, key: &str, now: i64) -> Result<Option<String>, InboxError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM node_kv WHERE workflow = ? AND node = ? AND key = ? AND (expires_at IS NULL OR expires_at > ?)", params![workflow, node, key, now], |row| row.get(0))
            .optional()?)
    }

    /// The live keys of a script node that start with `prefix`, sorted. At most `limit + 1` come back, so a caller can tell a cut.
    pub fn kv_keys(&self, workflow: &str, node: &str, prefix: &str, now: i64, limit: usize) -> Result<Vec<String>, InboxError> {
        let mut statement = self.conn.prepare("SELECT key FROM node_kv WHERE workflow = ? AND node = ? AND substr(key, 1, ?) = ? AND (expires_at IS NULL OR expires_at > ?) ORDER BY key LIMIT ?")?;
        let keys = statement.query_map(params![workflow, node, prefix.chars().count() as i64, prefix, now, limit as i64 + 1], |row| row.get(0))?;
        Ok(keys.collect::<Result<_, _>>()?)
    }

    /// Writes the staged `kv` changes of one successful call in one transaction. A write is `(node, key, value, expires_at)`; a
    /// `None` value deletes the key.
    pub fn kv_commit(&mut self, workflow: &str, writes: &[(String, String, Option<String>, Option<i64>)]) -> Result<(), InboxError> {
        if writes.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for (node, key, value, expires_at) in writes {
            match value {
                Some(value) => tx.execute(
                    "INSERT INTO node_kv (workflow, node, key, value, expires_at) VALUES (?, ?, ?, ?, ?) ON CONFLICT (workflow, node, key) DO UPDATE SET value = excluded.value, expires_at = excluded.expires_at",
                    params![workflow, node, key, value, expires_at],
                )?,
                None => tx.execute("DELETE FROM node_kv WHERE workflow = ? AND node = ? AND key = ?", params![workflow, node, key])?,
            };
        }
        tx.commit()?;
        Ok(())
    }

    /// Moves every row keyed by the workflow id `from` to `to`, in one transaction: the items its exec and cron sources made
    /// (`key_scope` `<workflow>/<node>`), the memberships they hold (`source` `<workflow>/<node>`), script `kv`, and the baselines
    /// and occurrences of its notify and start nodes. Without it the items would come back as new and unread under the new id.
    /// GitHub items are keyed by host, not by workflow, and are left alone. Refuses a `to` that already holds state, so two
    /// workflows' rows never merge. Returns how many rows moved.
    pub fn rename_workflow(&mut self, from: &str, to: &str) -> Result<usize, InboxError> {
        if from == to {
            return Ok(0);
        }
        self.wiring_changes += 1;
        let tx = self.conn.transaction()?;
        let held: i64 = tx.query_row(
            "SELECT (SELECT COUNT(*) FROM items WHERE key_kind IN ('exec', 'cron') AND substr(key_scope, 1, length(?1) + 1) = ?1 || '/')
                  + (SELECT COUNT(*) FROM memberships WHERE substr(source, 1, length(?1) + 1) = ?1 || '/')
                  + (SELECT COUNT(*) FROM node_kv WHERE workflow = ?1)
                  + (SELECT COUNT(*) FROM notify_baselines WHERE workflow = ?1)
                  + (SELECT COUNT(*) FROM notify_occurrences WHERE workflow = ?1)
                  + (SELECT COUNT(*) FROM start_baselines WHERE workflow = ?1)
                  + (SELECT COUNT(*) FROM start_items WHERE workflow = ?1)",
            params![to],
            |row| row.get(0),
        )?;
        if held > 0 {
            return Err(InboxError::Invalid(format!("workflow {to:?} already has items or state; pick another id")));
        }
        let prefixed = "SET {column} = ?2 || substr({column}, length(?1) + 1) WHERE substr({column}, 1, length(?1) + 1) = ?1 || '/'";
        let mut moved = 0;
        moved += tx.execute(&format!("UPDATE items {} AND key_kind IN ('exec', 'cron')", prefixed.replace("{column}", "key_scope")), params![from, to])?;
        moved += tx.execute(&format!("UPDATE memberships {}", prefixed.replace("{column}", "source")), params![from, to])?;
        for table in ["node_kv", "notify_baselines", "notify_occurrences", "start_baselines", "start_items"] {
            moved += tx.execute(&format!("UPDATE {table} SET workflow = ?2 WHERE workflow = ?1"), params![from, to])?;
        }
        // A renamed copy keeps sharing; copies of a renamed original follow its items to the new id.
        tx.execute("UPDATE workflow_scopes SET workflow = ?2 WHERE workflow = ?1", params![from, to])?;
        tx.execute("UPDATE workflow_scopes SET scope = ?2 WHERE scope = ?1", params![from, to])?;
        tx.execute("DELETE FROM workflow_scopes WHERE workflow = scope", [])?;
        tx.commit()?;
        Ok(moved)
    }

    /// The workflow id whose exec and cron items `workflow`'s sources make and update: its own, or the original's for a copy
    /// (`share_scope`).
    pub fn workflow_scope(&self, workflow: &str) -> Result<String, InboxError> {
        let scope: Option<String> = self.conn.query_row("SELECT scope FROM workflow_scopes WHERE workflow = ?", params![workflow], |row| row.get(0)).optional()?;
        Ok(scope.unwrap_or_else(|| workflow.to_owned()))
    }

    /// Makes the exec and cron sources of `copy` key their items as `original`'s do (`<original>/<node>`), so a copy that takes
    /// over from its original finds the same items instead of making a second one per key (t-cmewt8xw). GitHub items are keyed by
    /// host and are shared anyway. A copy of a copy shares the first original's.
    pub fn share_scope(&mut self, copy: &str, original: &str) -> Result<(), InboxError> {
        let scope = self.workflow_scope(original)?;
        if scope == copy {
            return self.forget_scope(copy);
        }
        self.wiring_changes += 1;
        self.conn.execute("INSERT OR REPLACE INTO workflow_scopes (workflow, scope) VALUES (?, ?)", params![copy, scope])?;
        Ok(())
    }

    /// Hands `source` the memberships other sources hold on the exec and cron items of `scope` (`<workflow>/<node>`), so the source
    /// that answers for those items now decides when one leaves its inbox. A copy and its original share a scope; whichever runs
    /// last owns its items, and one the other delivered still leaves when it ends (t-cmewt8xw). Returns how many moved.
    pub fn claim_scope_members(&mut self, scope: &str, source: &str) -> Result<usize, InboxError> {
        let tx = self.conn.transaction()?;
        let scoped = "SELECT id FROM items WHERE key_kind IN ('exec', 'cron') AND key_scope = ?1";
        tx.execute(
            &format!("INSERT OR IGNORE INTO memberships (inbox, item_id, source) SELECT inbox, item_id, ?2 FROM memberships WHERE source != ?2 AND item_id IN ({scoped})"),
            params![scope, source],
        )?;
        let moved = tx.execute(&format!("DELETE FROM memberships WHERE source != ?2 AND item_id IN ({scoped})"), params![scope, source])?;
        tx.commit()?;
        Ok(moved)
    }

    /// Forgets what `share_scope` recorded for `workflow`.
    pub fn forget_scope(&mut self, workflow: &str) -> Result<(), InboxError> {
        self.wiring_changes += 1;
        self.conn.execute("DELETE FROM workflow_scopes WHERE workflow = ?", params![workflow])?;
        Ok(())
    }

    /// Deletes the `kv` rows of the nodes of `workflow` that are not in `live`: a script node left the workflow file, or the workflow is gone.
    pub fn kv_retain_nodes(&mut self, workflow: &str, live: &[String]) -> Result<usize, InboxError> {
        let nodes: Vec<String> = {
            let mut statement = self.conn.prepare("SELECT DISTINCT node FROM node_kv WHERE workflow = ?")?;
            statement.query_map(params![workflow], |row| row.get(0))?.collect::<Result<_, _>>()?
        };
        let mut removed = 0;
        for node in nodes.iter().filter(|node| !live.contains(node)) {
            removed += self.conn.execute("DELETE FROM node_kv WHERE workflow = ? AND node = ?", params![workflow, node])?;
        }
        Ok(removed)
    }

    /// What a notify node recorded about `items` (item ids), and whether it has had its first poll.
    pub fn notify_history(&self, workflow: &str, node: &str, items: &[String]) -> Result<NotifyHistory, InboxError> {
        let baselined = self.conn.query_row("SELECT 1 FROM notify_baselines WHERE machine = ? AND workflow = ? AND node = ?", params![LOCAL, workflow, node], |_| Ok(())).optional()?.is_some();
        let mut history = NotifyHistory { baselined, ..NotifyHistory::default() };
        let mut statement =
            self.conn.prepare("SELECT item, occurrence, fired_at FROM notify_occurrences WHERE machine = ? AND workflow = ? AND node = ? AND item IN (SELECT value FROM json_each(?))")?;
        let rows = statement.query_map(params![LOCAL, workflow, node, serde_json::to_string(items).unwrap_or_default()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<i64>>(2)?))
        })?;
        for row in rows {
            let (item, occurrence, fired_at) = row?;
            if let Some(at) = fired_at {
                let last = history.last_fired.entry(item.clone()).or_insert(at);
                *last = (*last).max(at);
            }
            history.seen.insert((item, occurrence));
        }
        Ok(history)
    }

    /// Records one poll of a notify node and marks its first poll done. `occurrences` are (item, occurrence, fired): an occurrence
    /// the node had keeps its first `fired_at` and only renews `seen_at`.
    pub fn notify_record(&mut self, workflow: &str, node: &str, now: i64, occurrences: &[(String, String, bool)]) -> Result<(), InboxError> {
        let tx = self.conn.transaction()?;
        tx.execute("INSERT OR IGNORE INTO notify_baselines (machine, workflow, node, baselined_at) VALUES (?, ?, ?, ?)", params![LOCAL, workflow, node, now])?;
        for (item, occurrence, fired) in occurrences {
            tx.execute(
                "INSERT INTO notify_occurrences (machine, workflow, node, item, occurrence, seen_at, fired_at) VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT (machine, workflow, node, item, occurrence) DO UPDATE SET seen_at = excluded.seen_at",
                params![LOCAL, workflow, node, item, occurrence, now, fired.then_some(now)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What a start node recorded about `items` (message ids), and whether it has had its first poll.
    pub fn start_history(&self, workflow: &str, node: &str, items: &[String]) -> Result<StartHistory, InboxError> {
        let baselined = self.conn.query_row("SELECT 1 FROM start_baselines WHERE machine = ? AND workflow = ? AND node = ?", params![LOCAL, workflow, node], |_| Ok(())).optional()?.is_some();
        let mut statement = self.conn.prepare("SELECT item FROM start_items WHERE machine = ? AND workflow = ? AND node = ? AND item IN (SELECT value FROM json_each(?))")?;
        let recorded = statement.query_map(params![LOCAL, workflow, node, serde_json::to_string(items).unwrap_or_default()], |row| row.get::<_, String>(0))?.collect::<Result<_, _>>()?;
        Ok(StartHistory { baselined, recorded })
    }

    /// Records a start node's first poll: every id it saw, so none of them starts later. A node that had its first poll is left as it is.
    pub fn start_baseline(&mut self, workflow: &str, node: &str, now: i64, items: &[String]) -> Result<(), InboxError> {
        let tx = self.conn.transaction()?;
        if tx.execute("INSERT OR IGNORE INTO start_baselines (machine, workflow, node, baselined_at) VALUES (?, ?, ?, ?)", params![LOCAL, workflow, node, now])? == 1 {
            for item in items {
                tx.execute("INSERT OR IGNORE INTO start_items (machine, workflow, node, item, recorded_at) VALUES (?, ?, ?, ?, ?)", params![LOCAL, workflow, node, item, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Records that a start node starts `item`. False when it was recorded already, so two polls never start one id twice.
    pub fn start_claim(&mut self, workflow: &str, node: &str, item: &str, now: i64) -> Result<bool, InboxError> {
        let inserted = self.conn.execute("INSERT OR IGNORE INTO start_items (machine, workflow, node, item, recorded_at) VALUES (?, ?, ?, ?, ?)", params![LOCAL, workflow, node, item, now])?;
        Ok(inserted == 1)
    }

    /// Deletes the `kv` rows that expired before `now`.
    pub fn kv_prune(&mut self, now: i64) -> Result<usize, InboxError> {
        Ok(self.conn.execute("DELETE FROM node_kv WHERE expires_at IS NOT NULL AND expires_at <= ?", params![now])?)
    }

    pub fn get(&self, id: &str) -> Result<Item, InboxError> {
        self.conn.query_row(&format!("SELECT {ITEM_COLUMNS} FROM items WHERE id = ?"), params![id], row_to_item).optional()?.ok_or_else(|| InboxError::NotFound(format!("no inbox item {id}")))
    }

    /// The inboxes an item is in, sorted.
    pub fn inboxes_of(&self, id: &str) -> Result<Vec<String>, InboxError> {
        let mut statement = self.conn.prepare("SELECT DISTINCT inbox FROM memberships WHERE item_id = ? ORDER BY inbox")?;
        Ok(statement.query_map(params![id], |row| row.get(0))?.collect::<Result<_, _>>()?)
    }

    /// The open items of one inbox, newest first by `last_event_at`, or with `archived` its archived items, newest archived first,
    /// after `before` when given.
    pub fn list(&self, inbox: &str, archived: bool, limit: usize, before: Option<&Cursor>) -> Result<Vec<ItemRow>, InboxError> {
        let (at, id) = before.map_or((i64::MAX, String::from("\u{10ffff}")), |c| (c.at, c.id.clone()));
        let (filter, key) = if archived { ("archived_at IS NOT NULL", "archived_at") } else { ("archived_at IS NULL", "last_event_at") };
        let mut statement = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS}, last_event_at > read_up_to AS unread FROM items WHERE id IN (SELECT item_id FROM memberships WHERE inbox = ?1) AND {filter} AND ({key} < ?2 OR ({key} = ?2 AND id < ?3)) ORDER BY {key} DESC, id DESC LIMIT ?4"
        ))?;
        let rows = statement.query_map(params![inbox, at, id, limit as i64], |row| Ok(ItemRow { unread: !archived && row.get("unread")?, item: row_to_item(row)? }))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// The open items in the inbox and how many of them are unread. An archived item is neither.
    pub fn counts(&self, inbox: &str) -> Result<Counts, InboxError> {
        let (open, unread): (i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(last_event_at > read_up_to), 0) FROM items WHERE archived_at IS NULL AND id IN (SELECT item_id FROM memberships WHERE inbox = ?1)",
            params![inbox],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(Counts { unread: unread as u64, open: open as u64 })
    }

    /// Marks every item of an inbox read as it was at `up_to`: a newer change stays unread, and nothing turns unread. An item has one mark
    /// for all its inboxes. Returns the inboxes where that changed something, sorted.
    pub fn mark_inbox(&mut self, inbox: &str, up_to: i64) -> Result<Vec<String>, InboxError> {
        let tx = self.conn.transaction()?;
        let due = "read_up_to < MIN(last_event_at, ?2) AND id IN (SELECT item_id FROM memberships WHERE inbox = ?1)";
        let changed = tx
            .prepare(&format!("SELECT DISTINCT inbox FROM memberships WHERE item_id IN (SELECT id FROM items WHERE {due}) ORDER BY inbox"))?
            .query_map(params![inbox, up_to], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        tx.execute(&format!("UPDATE items SET read_up_to = MIN(last_event_at, ?2) WHERE {due}"), params![inbox, up_to])?;
        tx.commit()?;
        Ok(changed)
    }

    /// Whether an open item changed after its read mark.
    pub fn is_unread(&self, id: &str) -> Result<bool, InboxError> {
        Ok(self.conn.query_row("SELECT archived_at IS NULL AND last_event_at > read_up_to FROM items WHERE id = ?", params![id], |row| row.get(0)).optional()?.unwrap_or(false))
    }

    /// Marks an item read or unread. A read takes the item only as the reader saw it, at `up_to`: a newer change stays unread. Returns the
    /// inboxes that hold it, sorted, or none when it was marked so already.
    pub fn mark_item(&mut self, id: &str, read: bool, up_to: Option<i64>) -> Result<Vec<String>, InboxError> {
        self.get(id)?;
        let moved = if read {
            self.conn.execute("UPDATE items SET read_up_to = MIN(last_event_at, ?2) WHERE id = ?1 AND read_up_to < MIN(last_event_at, ?2)", params![id, up_to.unwrap_or(i64::MAX)])?
        } else {
            self.conn.execute("UPDATE items SET read_up_to = last_event_at - 1 WHERE id = ? AND read_up_to >= last_event_at", params![id])?
        };
        if moved == 0 { Ok(Vec::new()) } else { self.inboxes_of(id) }
    }
}

/// The archive an item has after a change: a terminal transition archives it as `system` (a manual archive stays) and the way
/// back clears any archive. Anything else, a new comment included, leaves the archive as it is.
fn archive_after(item: &Item, class: &Classification, now: i64) -> (Option<i64>, Option<String>, Option<String>) {
    match class.transition {
        Transition::EnteredTerminal if item.archived_actor.as_deref() == Some("manual") && item.archived_at.is_some() => (item.archived_at, item.archived_actor.clone(), item.archived_reason.clone()),
        Transition::EnteredTerminal => (Some(now), Some("system".to_owned()), class.archived_reason.clone()),
        Transition::LeftTerminal => (None, None, None),
        Transition::None => (item.archived_at, item.archived_actor.clone(), item.archived_reason.clone()),
    }
}

fn write_event(tx: &rusqlite::Transaction<'_>, item_id: &str, class: &Classification, now: i64) -> Result<(), InboxError> {
    if !class.is_event() {
        return Ok(());
    }
    tx.execute(
        "INSERT OR IGNORE INTO item_events (item_id, kind, transition, attention, occurrence_key, summary, detail, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![item_id, class.kind, class.transition.as_str(), class.attention.as_str(), class.occurrence_key, class.summary, class.detail.to_string(), now],
    )?;
    Ok(())
}

fn no_inbox(id: &str) -> InboxError {
    InboxError::NotFound(format!("no inbox {id:?}"))
}

fn no_folder(id: &str) -> InboxError {
    InboxError::NotFound(format!("no folder {id:?}"))
}

fn note(list: &mut Vec<String>, inbox: &str) {
    if !list.iter().any(|known| known == inbox) {
        list.push(inbox.to_owned());
    }
}

fn find_item(conn: &Connection, key_kind: &str, key_scope: &str, key_id: &str) -> Result<Option<Item>, InboxError> {
    let sql = format!("SELECT {ITEM_COLUMNS} FROM items WHERE machine = ? AND key_kind = ? AND key_scope = ? AND key_id = ?");
    Ok(conn.query_row(&sql, params![LOCAL, key_kind, key_scope, key_id], row_to_item).optional()?)
}

fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    let (level, kind, data): (String, String, String) = (row.get(8)?, row.get(10)?, row.get(12)?);
    Ok(Item {
        id: row.get(0)?,
        machine: row.get(1)?,
        key_kind: row.get(2)?,
        key_scope: row.get(3)?,
        key_id: row.get(4)?,
        card: Card {
            title: row.get(5)?,
            url: row.get(6)?,
            body: row.get(7)?,
            level: Level::parse(&level).unwrap_or_default(),
            urgent: row.get(9)?,
            kind: Kind::parse(&kind).unwrap_or_default(),
            state: row.get(11)?,
            data: serde_json::from_str(&data).map_err(|e| rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e)))?,
        },
        first_seen_at: row.get(13)?,
        last_event_at: row.get(14)?,
        lifecycle: row.get(15)?,
        archived_at: row.get(16)?,
        archived_actor: row.get(17)?,
        archived_reason: row.get(18)?,
    })
}

/// A new item id: `i-` and eight base-36 characters.
pub fn new_id() -> String {
    ktrlr_kernel::random_id("i-")
}

/// A new inbox id: `in-` and eight base-36 characters. It never changes, and no other daemon is likely to make the same one.
pub fn new_inbox_id() -> String {
    ktrlr_kernel::random_id("in-")
}

/// A new folder id: `fo-` and eight base-36 characters.
pub fn new_folder_id() -> String {
    ktrlr_kernel::random_id("fo-")
}

/// A new workflow id: `wf-` and eight base-36 characters.
pub fn new_workflow_id() -> String {
    ktrlr_kernel::random_id("wf-")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::POST;

    #[test]
    fn the_store_opens_through_the_shared_path_with_foreign_keys_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = InboxStore::open(&dir.path().join("inbox.db")).unwrap();
        let on: bool = store.conn.pragma_query_value(None, "foreign_keys", |row| row.get(0)).unwrap();
        let mode: String = store.conn.pragma_query_value(None, "journal_mode", |row| row.get(0)).unwrap();
        assert_eq!((on, mode.as_str()), (true, "wal"));
    }

    #[test]
    fn the_foreign_key_migration_drops_orphan_memberships_and_events_after_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        {
            let conn = Connection::open(&path).unwrap();
            let before_keys = 9;
            for (index, sql) in MIGRATIONS[..before_keys].iter().enumerate() {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", index as u32 + 1).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO items (id, machine, key_kind, key_scope, key_id, title, url, kind, state, payload, first_seen_at, last_event_at)
                   VALUES ('i1', 'local', 'exec', 'w/a', 'k', 'K', '', 'x', 'open', '{}', 1, 1);
                 INSERT INTO memberships (inbox, item_id, source) VALUES ('w/in', 'i1', 'w/a'), ('w/in', 'gone', 'w/a');
                 INSERT INTO item_events (item_id, kind, transition, attention, occurrence_key, summary, detail, created_at)
                   VALUES ('i1', 'x', 'none', 'activity', 'kept', '', 'null', 1), ('gone', 'x', 'none', 'activity', 'orphan', '', 'null', 1);",
            )
            .unwrap();
        }
        let store = InboxStore::open(&path).unwrap();
        let count = |conn: &Connection, sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count(&store.conn, "SELECT count(*) FROM memberships WHERE item_id = 'i1'"), 1);
        assert_eq!(count(&store.conn, "SELECT count(*) FROM memberships"), 1, "the orphan membership is gone");
        assert_eq!(count(&store.conn, "SELECT count(*) FROM item_events"), 1, "the orphan event is gone");

        let backups: Vec<_> = std::fs::read_dir(dir.path().join("backups")).unwrap().map(|e| e.unwrap().path().join("inbox.db")).collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        let copy = Connection::open(&backups[0]).unwrap();
        assert_eq!(
            count(&copy, "SELECT count(*) FROM memberships WHERE item_id = 'gone'") + count(&copy, "SELECT count(*) FROM item_events WHERE item_id = 'gone'"),
            2,
            "the backup keeps the orphans"
        );

        assert!(store.conn.execute("INSERT INTO memberships (inbox, item_id, source) VALUES ('w/in', 'none', 'w/a')", []).is_err(), "the key is enforced");
        store.conn.execute("DELETE FROM items WHERE id = 'i1'", []).unwrap();
        assert_eq!(count(&store.conn, "SELECT count(*) FROM memberships") + count(&store.conn, "SELECT count(*) FROM item_events"), 0, "and cascades");
    }

    /// A database as it was before the card columns, with one row of every shape an item had: from GitHub, from a command, from a cron
    /// source, and posted.
    #[test]
    fn the_card_migration_keeps_every_item_and_the_next_poll_finds_it_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        let pull = json!({"id": "acme/app#7", "kind": "pr", "repo": "acme/app", "num": 7, "title": "Add inbox", "author": "sam", "state": "open", "updatedAt": "2026-12-05T10:00:00Z", "labels": ["bug"],
            "branch": "feat/inbox", "ci": "passing", "review": "approved", "additions": 12, "deletions": 3, "url": "https://github.com/acme/app/pull/7", "body": "## Why"});
        let alert = json!({"id": "a1", "title": "Disk full", "kind": "alert", "state": "Firing", "level": "error", "urgent": true, "severity": 1.5, "tags": {"host": "db"}});
        let plain = json!({"id": "b1", "title": "Build", "url": 5, "body": null, "level": "loud"});
        let due = json!({"id": "2026-12-05", "title": "Standup", "due": "2026-12-05T09:00:00Z", "schedule": "0 9 * * *"});
        let issue = json!({"id": "acme/app#8", "kind": "issue", "repo": "acme/app", "num": 8, "title": "Search is slow", "author": "robin", "state": "open", "updatedAt": "2026-12-05T10:00:00Z", "labels": [],
            "url": "https://github.com/acme/app/issues/8", "body": ""});
        let posted = json!({"id": "post-1", "title": "Summary", "url": "https://example.com", "body": "- one"});
        let old = [
            ("i1", "github", "github.com", "acme/app#7", "Add inbox", "https://github.com/acme/app/pull/7", "pr", "open", &pull),
            ("i2", "exec", "w/e", "a1", "Disk full", "", "alert", "firing", &alert),
            ("i3", "exec", "w/e", "b1", "Build", "", "", "open", &plain),
            ("i4", "cron", "w/c", "2026-12-05", "Standup", "", "", "open", &due),
            ("i6", "github", "github.com", "acme/app#8", "Search is slow", "https://github.com/acme/app/issues/8", "issue", "open", &issue),
            ("i5", "post", "in-1", "post-1", "Summary", "https://example.com", "post", "open", &posted),
        ];
        {
            let conn = Connection::open(&path).unwrap();
            let before_cards = 10;
            for (index, sql) in MIGRATIONS[..before_cards].iter().enumerate() {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", index as u32 + 1).unwrap();
            }
            for (id, key_kind, scope, key, title, url, kind, state, payload) in old {
                conn.execute(
                    "INSERT INTO items (id, machine, key_kind, key_scope, key_id, title, url, kind, state, payload, first_seen_at, last_event_at, lifecycle, archived_at, archived_actor, archived_reason)
                       VALUES (?, 'local', ?, ?, ?, ?, ?, ?, ?, ?, 10, 1796464800000, 'active', NULL, NULL, NULL)",
                    params![id, key_kind, scope, key, title, url, kind, state, payload.to_string()],
                )
                .unwrap();
                conn.execute("INSERT INTO memberships (inbox, item_id, source) VALUES ('in-1', ?, 'w/s')", params![id]).unwrap();
                conn.execute(
                    "INSERT INTO item_events (item_id, kind, transition, attention, occurrence_key, summary, detail, created_at) VALUES (?, 'observed', 'none', 'activity', 'k', 'Added', '{}', 10)",
                    params![id],
                )
                .unwrap();
            }
            conn.execute("UPDATE items SET archived_at = 20, archived_actor = 'manual', archived_reason = 'manual' WHERE id = 'i3'", []).unwrap();
            conn.execute("INSERT INTO inboxes (machine, id, title, folder, position, created_at) VALUES ('local', 'in-1', 'Mine', NULL, 0, 5)", []).unwrap();
            conn.execute("INSERT INTO marks (machine, inbox, seen_up_to) VALUES ('local', 'in-1', 1796464800000)", []).unwrap();
        }
        let mut store = InboxStore::open(&path).unwrap();
        assert_eq!(
            store.inboxes().unwrap(),
            [InboxRecord { id: "in-1".into(), title: "Mine".into(), folder: None, position: 0, created_at: 5, notify: FeedNotify::Urgent, cards: FeedCards::Full, session: None }]
        );
        assert_eq!(store.counts("in-1").unwrap(), Counts { unread: 0, open: 5 }, "what was read and the archive stay");
        for (id, key_kind, scope, key, _, _, _, _, payload) in &old[..5] {
            let item = store.get(id).unwrap();
            assert_eq!(item.card, Card::from_message(payload), "{id}");
            assert_eq!(store.events(id, 10).unwrap().len(), 1, "{id} keeps its history");
            let polled = Observation { key_kind: (*key_kind).into(), key_scope: (*scope).into(), key_id: (*key).into(), updated_at: 0, card: Card::from_message(payload) };
            assert_eq!(store.upsert(&polled, 99).unwrap(), ((*id).to_owned(), Outcome::Unchanged), "{id}");
        }
        assert_eq!(store.get("i3").unwrap().archived_at, Some(20));
        let card = store.get("i5").unwrap().card;
        assert_eq!(card, Card { title: "Summary".into(), url: "https://example.com".into(), body: "- one".into(), ..Card::default() });
    }

    #[test]
    fn an_image_is_kept_beside_its_card_and_goes_with_it() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        assert!(matches!(store.image(&id), Err(InboxError::NotFound(_))));
        store.set_image(&id, Some(("image/png", b"one"))).unwrap();
        store.set_image(&id, Some(("image/gif", b"two"))).unwrap();
        assert_eq!(store.image(&id).unwrap(), ("image/gif".to_owned(), b"two".to_vec()));
        store.set_archived(&id, true, 5).unwrap();
        store.prune(10, 1, 100).unwrap();
        assert_eq!(store.conn.query_row("SELECT count(*) FROM item_images", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        let (id, _) = store.upsert(&observation("a/b#2", "Two", 1000), 1).unwrap();
        store.set_image(&id, Some(("image/png", b"one"))).unwrap();
        store.set_image(&id, None).unwrap();
        assert!(store.image(&id).is_err());
    }

    #[test]
    fn data_learned_about_a_card_leaves_it_read_and_in_place() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let mut pull = observation("k", "PR", 0);
        pull.key_kind = POST.into();
        let (id, _) = store.upsert(&pull, 1000).unwrap();
        assert!(store.posted_pulls(POST).unwrap().is_empty(), "a card in no inbox is not asked about");
        store.add_member("in-1", &id, POST).unwrap();
        let checks = json!({"ci": "failing"}).as_object().unwrap().clone();
        assert_eq!(store.set_data(&id, &checks).unwrap(), Outcome::Updated);
        assert_eq!(store.set_data(&id, &checks).unwrap(), Outcome::Unchanged);
        let item = store.get(&id).unwrap();
        assert_eq!((item.card.data, item.last_event_at, store.events(&id, 10).unwrap().len()), (checks, 1000, 1));
        assert_eq!(store.posted_pulls(POST).unwrap().len(), 1);
        store.confirm_state(&id, "merged", 2000).unwrap();
        assert!(store.posted_pulls(POST).unwrap().is_empty(), "a merged pull request archives, wherever its card came from");
    }

    /// A database as v0.1.347 left it: a feed that was read up to a time, one that never was, a card in both, an archived one, and a card
    /// in no feed.
    #[test]
    fn the_marks_of_feeds_move_to_their_cards_and_nothing_old_turns_unread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        {
            let conn = Connection::open(&path).unwrap();
            let before_marks = 11;
            for (index, sql) in MIGRATIONS[..before_marks].iter().enumerate() {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", index as u32 + 1).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO inboxes (machine, id, title, folder, position, created_at, notify) VALUES ('local', 'in-read', 'Read', NULL, 0, 1, 'muted'), ('local', 'in-new', 'New', NULL, 1, 1, 'urgent');
                 INSERT INTO marks (machine, inbox, seen_up_to) VALUES ('local', 'in-read', 2000);",
            )
            .unwrap();
            for (id, at, archived) in [("i1", 1000, None), ("i2", 2000, None), ("i3", 3000, None), ("i4", 4000, Some(4500)), ("i5", 1500, None), ("i6", 1000, None)] {
                conn.execute(
                    "INSERT INTO items (id, machine, key_kind, key_scope, key_id, title, url, kind, state, first_seen_at, last_event_at, archived_at) VALUES (?1, 'local', 'post', 'in-read', ?1, ?1, '', 'note', '', ?2, ?2, ?3)",
                    params![id, at, archived],
                )
                .unwrap();
            }
            for (inbox, id) in [("in-read", "i1"), ("in-read", "i2"), ("in-read", "i3"), ("in-read", "i4"), ("in-new", "i1"), ("in-new", "i5")] {
                conn.execute("INSERT INTO memberships (inbox, item_id, source) VALUES (?, ?, 'post')", params![inbox, id]).unwrap();
            }
        }
        let mut store = InboxStore::open(&path).unwrap();
        let unread = |store: &InboxStore, inbox: &str| store.list(inbox, false, 10, None).unwrap().into_iter().filter(|row| row.unread).map(|row| row.item.id).collect::<Vec<_>>();
        assert_eq!((unread(&store, "in-read"), unread(&store, "in-new")), (vec!["i3".to_owned()], vec!["i5".to_owned()]), "a card that was read in one feed is read");
        assert_eq!(store.counts("in-read").unwrap(), Counts { unread: 1, open: 3 });
        let feed = store.inbox("in-read").unwrap();
        assert_eq!((feed.notify, feed.cards), (FeedNotify::Muted, FeedCards::Full));
        store.set_archived("i4", false, 5000).unwrap();
        assert_eq!(unread(&store, "in-read"), ["i4", "i3"], "an archived card that changed after the mark comes back unread, as before");
        store.replace_source("w/a", &["in-new".to_owned()], &["i6".to_owned()], &[]).unwrap();
        assert_eq!(unread(&store, "in-new"), ["i5"], "a card that was in no feed comes back read");
        drop(store);
        let again = InboxStore::open(&path).unwrap();
        assert_eq!((unread(&again, "in-read"), unread(&again, "in-new")), (vec!["i4".to_owned(), "i3".to_owned()], vec!["i5".to_owned()]), "a second start changes nothing");
    }

    #[test]
    fn a_card_has_one_mark_for_all_its_feeds() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a#1", "One", 1000), 1).unwrap();
        let (two, _) = store.upsert(&observation("a#2", "Two", 2000), 1).unwrap();
        for (inbox, id) in [("w/in", &one), ("w/in", &two), ("w/other", &two), ("w/apart", &one)] {
            store.conn.execute("INSERT INTO memberships (inbox, item_id, source) VALUES (?, ?, 'w/a')", params![inbox, id]).unwrap();
        }
        let unread = |store: &InboxStore| ["w/in", "w/other", "w/apart"].map(|inbox| store.counts(inbox).unwrap().unread);
        assert_eq!(store.mark_item(&two, true, Some(2000)).unwrap(), ["w/in", "w/other"]);
        assert_eq!(unread(&store), [1, 0, 1], "only that card, in both feeds");
        assert_eq!(store.mark_item(&two, true, None).unwrap(), Vec::<String>::new(), "a second read changes nothing");

        store.upsert(&observation("a#2", "Two, changed", 3000), 1).unwrap();
        assert_eq!(unread(&store), [2, 1, 1], "a change after the mark is unread again");
        store.mark_item(&two, true, Some(2000)).unwrap();
        assert_eq!(unread(&store), [2, 1, 1], "a reader who saw the old card has not read the change");

        assert_eq!(store.mark_inbox("w/in", 2500).unwrap(), ["w/apart", "w/in", "w/other"], "a card read in one feed is read in its others");
        assert_eq!(unread(&store), [1, 1, 0]);
        assert_eq!(store.mark_item(&one, false, None).unwrap(), ["w/apart", "w/in"]);
        store.mark_inbox("w/other", 9000).unwrap();
        assert_eq!(store.list("w/in", false, 10, None).unwrap().iter().map(|row| row.unread).collect::<Vec<_>>(), [false, true], "older cards can be unread below a read one");
        store.mark_inbox("w/in", 1).unwrap();
        assert_eq!(unread(&store), [1, 0, 1], "an early time turns nothing unread");
        assert!(matches!(store.mark_item("i-none", true, None), Err(InboxError::NotFound(_))));
    }

    #[test]
    fn a_feed_keeps_how_much_of_a_card_it_shows() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let id = store.create_inbox("CI", None, 1).unwrap().id;
        assert_eq!(store.inbox(&id).unwrap().cards, FeedCards::Full);
        store.update_inbox(&id, InboxPatch { cards: Some(FeedCards::Short), ..InboxPatch::default() }).unwrap();
        store.update_inbox(&id, InboxPatch { title: Some("Builds"), ..InboxPatch::default() }).unwrap();
        assert_eq!(store.inbox(&id).unwrap().cards, FeedCards::Short);
    }

    #[test]
    fn a_feed_keeps_its_notify_setting() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let id = store.create_inbox("Mine", None, 1).unwrap().id;
        assert_eq!(store.inbox(&id).unwrap().notify, FeedNotify::Urgent);
        assert_eq!(store.update_inbox(&id, InboxPatch { notify: Some(FeedNotify::Muted), ..InboxPatch::default() }).unwrap().notify, FeedNotify::Muted);
        store.update_inbox(&id, InboxPatch { title: Some("Ours"), ..InboxPatch::default() }).unwrap();
        assert_eq!(store.inbox(&id).unwrap().notify, FeedNotify::Muted);
    }

    fn observation(key: &str, title: &str, updated_at: i64) -> Observation {
        Observation {
            key_kind: "github".into(),
            key_scope: "github.com".into(),
            key_id: key.into(),
            updated_at,
            card: Card { title: title.into(), url: format!("https://github.com/{key}"), kind: Kind::Pr, state: "open".into(), ..Card::default() },
        }
    }

    fn inboxes(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn renaming_a_workflow_moves_its_items_memberships_and_node_state_and_nothing_else() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let rows = [
            "INSERT INTO items (id, machine, key_kind, key_scope, key_id, title, url, kind, state, data, first_seen_at, last_event_at) VALUES
               ('i1', 'local', 'exec', 'ci/builds', 'b1', 'B1', '', 'x', 'open', '{}', 1, 1),
               ('i2', 'local', 'cron', 'ci/morning', 'm', 'M', '', 'x', 'open', '{}', 1, 1),
               ('i3', 'local', 'exec', 'cio/builds', 'b1', 'B1', '', 'x', 'open', '{}', 1, 1),
               ('i4', 'local', 'github', 'github.com', 'o/r#1', 'PR', '', 'pr', 'open', '{}', 1, 1)",
            "INSERT INTO memberships (inbox, item_id, source) VALUES ('in1', 'i1', 'ci/builds'), ('in1', 'i3', 'cio/builds'), ('in2', 'i4', 'post')",
            "INSERT INTO node_kv (workflow, node, key, value) VALUES ('ci', 'triage', 'k', '1'), ('cio', 'triage', 'k', '2')",
            "INSERT INTO notify_baselines (machine, workflow, node, baselined_at) VALUES ('local', 'ci', 'n', 1)",
            "INSERT INTO notify_occurrences (machine, workflow, node, item, occurrence, seen_at) VALUES ('local', 'ci', 'n', 'i1', 'o', 1)",
            "INSERT INTO start_baselines (machine, workflow, node, baselined_at) VALUES ('local', 'ci', 's', 1)",
            "INSERT INTO start_items (machine, workflow, node, item, recorded_at) VALUES ('local', 'ci', 's', 'b1', 1)",
        ];
        for row in rows {
            store.conn.execute_batch(row).unwrap();
        }
        assert_eq!(store.rename_workflow("ci", "builds").unwrap(), 8);
        let scopes: Vec<String> = store.conn.prepare("SELECT key_scope FROM items ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(scopes, ["builds/builds", "builds/morning", "cio/builds", "github.com"], "a workflow whose id only starts the same stays");
        let sources: Vec<String> = store.conn.prepare("SELECT source FROM memberships ORDER BY item_id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(sources, ["builds/builds", "cio/builds", "post"]);
        for table in ["node_kv", "notify_baselines", "notify_occurrences", "start_baselines", "start_items"] {
            let left: i64 = store.conn.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE workflow = 'ci'"), [], |r| r.get(0)).unwrap();
            assert_eq!(left, 0, "{table} keeps nothing under the old id");
        }
        assert!(matches!(store.rename_workflow("builds", "cio"), Err(InboxError::Invalid(_))), "a target with state is refused");
        assert_eq!(store.rename_workflow("builds", "builds").unwrap(), 0);
    }

    #[test]
    fn an_item_is_made_once_per_key_and_an_unchanged_poll_writes_nothing() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, outcome) = store.upsert(&observation("a/b#1", "One", 1000), 5000).unwrap();
        assert_eq!(outcome, Outcome::Created);
        assert!(id.starts_with("i-") && id.len() == 10, "{id}");
        assert_eq!(store.upsert(&observation("a/b#1", "One", 1000), 6000).unwrap(), (id.clone(), Outcome::Unchanged));
        let shown = store.get(&id).unwrap();
        assert_eq!((shown.first_seen_at, shown.last_event_at), (5000, 1000), "an unchanged poll leaves the row as it was");

        assert_eq!(store.upsert(&observation("a/b#1", "One, renamed", 2000), 7000).unwrap(), (id.clone(), Outcome::Updated));
        let shown = store.get(&id).unwrap();
        assert_eq!((shown.card.title.as_str(), shown.first_seen_at, shown.last_event_at), ("One, renamed", 5000, 2000));

        let (other, outcome) = store.upsert(&observation("a/b#2", "Two", 1500), 7000).unwrap();
        assert_eq!((outcome, other == id), (Outcome::Created, false));
    }

    #[test]
    fn a_stale_copy_does_not_move_an_item_back() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&observation("a/b#1", "One", 3000), 5000).unwrap();
        store.upsert(&observation("a/b#1", "One", 1000), 6000).unwrap();
        assert_eq!(store.get(&id).unwrap().last_event_at, 3000);
    }

    #[test]
    fn a_source_replaces_its_memberships_each_poll() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        let (two, _) = store.upsert(&observation("a/b#2", "Two", 2000), 1).unwrap();
        let changed = store.replace_source("w/prs", &inboxes(&["w/mine", "w/all"]), &[one.clone(), two.clone()], &[]).unwrap();
        assert_eq!(changed, ["w/mine", "w/all"]);
        assert_eq!(store.counts("w/mine").unwrap().open, 2);
        assert!(store.replace_source("w/prs", &inboxes(&["w/mine", "w/all"]), &[one.clone(), two.clone()], &[]).unwrap().is_empty(), "the same snapshot changes nothing");

        let changed = store.replace_source("w/prs", &inboxes(&["w/mine"]), std::slice::from_ref(&two), &[]).unwrap();
        assert_eq!(changed, ["w/mine"], "one item left; the inbox that is not wired any more keeps what it holds");
        assert_eq!(store.counts("w/mine").unwrap().open, 1);
        assert_eq!(store.counts("w/all").unwrap().open, 2);
        assert_eq!(store.inboxes_of(&one).unwrap(), ["w/all"]);
        assert_eq!(store.inboxes_of(&two).unwrap(), ["w/all", "w/mine"]);
    }

    #[test]
    fn two_sources_into_one_inbox_keep_each_others_items() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), std::slice::from_ref(&one), &[]).unwrap();
        store.replace_source("w/b", &inboxes(&["w/in"]), std::slice::from_ref(&one), &[]).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), &[], &[]).unwrap();
        assert_eq!(store.counts("w/in").unwrap().open, 1, "source b still holds it");
    }

    #[test]
    fn before_renumbers_the_siblings_and_a_refused_before_changes_nothing() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let work = store.create_folder("Work", None).unwrap();
        let other = store.create_folder("Other", None).unwrap();
        let sub = store.create_folder("Sub", Some(&work.id)).unwrap();
        let a = store.create_inbox("A", Some(&work.id), 1).unwrap();
        let b = store.create_inbox("B", Some(&work.id), 2).unwrap();
        let c = store.create_inbox("C", Some(&work.id), 3).unwrap();
        let loose = store.create_inbox("Loose", None, 4).unwrap();
        let titles = |store: &InboxStore, folder: Option<&str>| -> Vec<String> { store.inboxes().unwrap().into_iter().filter(|i| i.folder.as_deref() == folder).map(|i| i.title).collect() };

        let moved = store.update_inbox(&c.id, InboxPatch { before: Some(Some(&a.id)), ..InboxPatch::default() }).unwrap();
        assert_eq!(moved.position, 0);
        assert_eq!(titles(&store, Some(&work.id)), ["C", "A", "B"]);
        let positions: Vec<_> = store.inboxes().unwrap().into_iter().filter(|i| i.folder.as_deref() == Some(work.id.as_str())).map(|i| i.position).collect();
        assert_eq!(positions, [0, 1, 2], "the whole sibling list is renumbered");

        store.update_inbox(&c.id, InboxPatch { before: Some(None), ..InboxPatch::default() }).unwrap();
        assert_eq!(titles(&store, Some(&work.id)), ["A", "B", "C"], "None before puts it last");

        store.update_inbox(&loose.id, InboxPatch { folder: Some(Some(&work.id)), before: Some(Some(&b.id)), ..InboxPatch::default() }).unwrap();
        assert_eq!(titles(&store, Some(&work.id)), ["A", "Loose", "B", "C"], "a folder change and before apply together");
        assert_eq!(titles(&store, None), Vec::<String>::new());

        let refused = |result: Result<InboxRecord, InboxError>| assert!(matches!(result, Err(InboxError::Invalid(_))), "{result:?}");
        let before_other = store.create_inbox("Else", Some(&other.id), 5).unwrap();
        refused(store.update_inbox(&a.id, InboxPatch { title: Some("Renamed"), before: Some(Some(&before_other.id)), ..InboxPatch::default() }));
        refused(store.update_inbox(&a.id, InboxPatch { before: Some(Some(&a.id)), ..InboxPatch::default() }));
        refused(store.update_inbox(&a.id, InboxPatch { before: Some(Some("in-nope")), ..InboxPatch::default() }));
        refused(store.update_inbox(&a.id, InboxPatch { position: Some(3), before: Some(None), ..InboxPatch::default() }));
        assert_eq!(store.inbox(&a.id).unwrap().title, "A", "a refused call writes nothing");
        assert_eq!(titles(&store, Some(&work.id)), ["A", "Loose", "B", "C"]);

        let names = |store: &InboxStore, parent: Option<&str>| -> Vec<String> { store.folders().unwrap().into_iter().filter(|f| f.parent.as_deref() == parent).map(|f| f.name).collect() };
        let patch = |before| FolderPatch { before: Some(before), ..Default::default() };
        store.update_folder(&other.id, patch(Some(&work.id))).unwrap();
        assert_eq!(names(&store, None), ["Other", "Work"]);
        store.update_folder(&other.id, FolderPatch { parent: Some(Some(&work.id)), before: Some(Some(&sub.id)), ..Default::default() }).unwrap();
        assert_eq!(names(&store, Some(&work.id)), ["Other", "Sub"], "a parent change and before apply together");
        assert_eq!(names(&store, None), ["Work"]);
        let refused_folder = |result: Result<FolderRecord, InboxError>| assert!(matches!(result, Err(InboxError::Invalid(_))), "{result:?}");
        refused_folder(store.update_folder(&sub.id, patch(Some(&work.id))));
        refused_folder(store.update_folder(&sub.id, patch(Some(&sub.id))));
        refused_folder(store.update_folder(&sub.id, FolderPatch { position: Some(1), before: Some(None), ..Default::default() }));
        refused_folder(store.update_folder(&sub.id, FolderPatch { name: Some("X"), before: Some(Some("fo-nope")), ..Default::default() }));
        assert_eq!(names(&store, Some(&work.id)), ["Other", "Sub"], "a refused call writes nothing");
    }

    #[test]
    fn folders_nest_to_any_depth_and_a_delete_moves_what_it_held_up_one_level() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let work = store.create_folder("Work", None).unwrap();
        let prs = store.create_folder("PRs", Some(&work.id)).unwrap();
        let bots = store.create_folder("Bots", Some(&prs.id)).unwrap();
        assert_eq!((work.parent.as_deref(), prs.parent.as_deref(), bots.parent.as_deref()), (None, Some(work.id.as_str()), Some(prs.id.as_str())));
        assert!(matches!(store.create_folder("X", Some("fo-nope")), Err(InboxError::NotFound(_))));

        for loop_parent in [&work.id, &prs.id, &bots.id] {
            assert!(matches!(store.update_folder(&work.id, FolderPatch { parent: Some(Some(loop_parent)), ..Default::default() }), Err(InboxError::Invalid(_))), "{loop_parent}");
        }
        let top = store.update_folder(&bots.id, FolderPatch { parent: Some(None), ..Default::default() }).unwrap();
        assert_eq!(top.parent, None, "Some(None) moves it to the top");
        let back = store.update_folder(&bots.id, FolderPatch { name: Some("Renovate"), ..Default::default() }).unwrap();
        assert_eq!((back.name.as_str(), back.parent), ("Renovate", None), "no parent input keeps it where it is");
        store.update_folder(&bots.id, FolderPatch { parent: Some(Some(&prs.id)), ..Default::default() }).unwrap();

        let inbox = store.create_inbox("Mine", Some(&prs.id), 1).unwrap();
        let moved = store.delete_folder(&prs.id).unwrap();
        assert_eq!(moved, FolderDelete { inboxes: vec![inbox.id.clone()], folders: vec![bots.id.clone()] });
        assert_eq!(store.inbox(&inbox.id).unwrap().folder.as_deref(), Some(work.id.as_str()), "the inbox moves into the deleted folder's parent");
        let parents: Vec<_> = store.folders().unwrap().into_iter().map(|f| (f.id, f.parent)).collect();
        assert_eq!(parents, [(work.id.clone(), None), (bots.id.clone(), Some(work.id.clone()))]);

        store.delete_folder(&work.id).unwrap();
        assert_eq!(store.inbox(&inbox.id).unwrap().folder, None, "a top folder's contents go to the top");
        assert_eq!(store.folders().unwrap()[0].parent, None);
        assert!(matches!(store.delete_folder(&work.id), Err(InboxError::NotFound(_))));
    }

    #[test]
    fn inboxes_and_folders_are_records_with_generated_ids_and_a_delete_takes_the_inbox_with_its_rows() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let folder = store.create_folder(" Work ", None).unwrap();
        assert!(folder.id.starts_with("fo-") && folder.id.len() == 11 && folder.name == "Work", "{folder:?}");
        let mine = store.create_inbox("Mine", Some(&folder.id), 10).unwrap();
        let loose = store.create_inbox("Loose", None, 20).unwrap();
        assert!(mine.id.starts_with("in-") && mine.id.len() == 11 && mine.id != loose.id);
        assert!(matches!(store.create_inbox("X", Some("fo-nope"), 1), Err(InboxError::NotFound(_))));
        assert!(matches!(store.create_inbox(" ", None, 1), Err(InboxError::Invalid(_))));
        assert_eq!(store.inboxes().unwrap().iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["Mine", "Loose"]);

        let renamed = store.update_inbox(&mine.id, InboxPatch { title: Some("Mine now"), folder: Some(None), ..InboxPatch::default() }).unwrap();
        assert_eq!((renamed.id.as_str(), renamed.title.as_str(), renamed.folder.as_deref()), (mine.id.as_str(), "Mine now", None), "a rename keeps the id");
        store.update_inbox(&mine.id, InboxPatch { folder: Some(Some(&folder.id)), position: Some(5), ..InboxPatch::default() }).unwrap();
        assert_eq!(store.delete_folder(&folder.id).unwrap().inboxes, [mine.id.clone()]);
        assert_eq!(store.inbox(&mine.id).unwrap().folder, None, "a folder's inboxes move out with it");

        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        store.replace_source("wf-a/prs", std::slice::from_ref(&mine.id), std::slice::from_ref(&one), &[]).unwrap();
        store.replace_source("wf-a/prs", std::slice::from_ref(&loose.id), std::slice::from_ref(&one), &[]).unwrap();
        store.delete_inbox(&mine.id).unwrap();
        assert!(!store.has_inbox(&mine.id).unwrap());
        assert_eq!(store.inboxes_of(&one).unwrap(), [loose.id.clone()], "the item stays in the other inbox");
        assert!(matches!(store.delete_inbox(&mine.id), Err(InboxError::NotFound(_))));
    }

    #[test]
    fn a_source_that_is_gone_leaves_its_items_in_the_inbox() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        let inbox = store.create_inbox("In", None, 1).unwrap().id;
        store.replace_source("wf-a/a", std::slice::from_ref(&inbox), std::slice::from_ref(&one), &[]).unwrap();
        assert!(store.replace_source_routed("wf-a/a", &[], &[]).unwrap().is_empty(), "a source with no route changes nothing");
        assert_eq!(store.counts(&inbox).unwrap().open, 1);
    }

    #[test]
    fn a_migration_moves_ids_once_and_a_second_run_changes_nothing() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        let exec = Observation { key_kind: "exec".into(), key_scope: "work/builds".into(), key_id: "b1".into(), ..observation("x", "Build", 1) };
        let (build, _) = store.upsert(&exec, 1).unwrap();
        store.replace_source("work/prs", &inboxes(&["work/mine"]), std::slice::from_ref(&one), &[]).unwrap();
        store.replace_source("work/builds", &inboxes(&["work/mine"]), std::slice::from_ref(&build), &[]).unwrap();
        store.mark_item(&one, true, None).unwrap();
        store.kv_commit("work", &[("split".into(), "k".into(), Some("1".into()), None)]).unwrap();
        let migration = Migration {
            sheets: vec![SheetMove { sheet: "work".into(), workflow: "wf-aaaaaaaa".into() }],
            folders: vec![FolderRecord { id: "fo-bbbbbbbb".into(), name: "PRs".into(), parent: None, position: 0, collapsed: false }],
            inboxes: vec![InboxMove { from: "work/mine".into(), id: "in-cccccccc".into(), title: "Mine".into(), folder: Some("fo-bbbbbbbb".into()) }],
        };
        assert_eq!(store.count_migration(&migration).unwrap(), MigrationCounts { memberships: 2, exec_items: 1, kv_rows: 1 });
        assert_eq!(store.inboxes().unwrap().len(), 0, "counting writes nothing");

        store.apply_migration(&migration, 99).unwrap();
        store.apply_migration(&migration, 100).unwrap();
        assert_eq!(store.counts("in-cccccccc").unwrap(), Counts { unread: 1, open: 2 });
        assert_eq!(store.get(&build).unwrap().key_scope, "wf-aaaaaaaa/builds");
        assert_eq!(store.get(&one).unwrap().key_scope, "github.com", "a github item's scope is its host");
        assert_eq!(store.kv_get("wf-aaaaaaaa", "split", "k", 0).unwrap().as_deref(), Some("1"));
        assert_eq!(store.absent_members("wf-aaaaaaaa/builds", &[]).unwrap().len(), 1);
        assert_eq!(
            store.inboxes().unwrap(),
            [InboxRecord {
                id: "in-cccccccc".into(),
                title: "Mine".into(),
                folder: Some("fo-bbbbbbbb".into()),
                position: 0,
                created_at: 99,
                notify: FeedNotify::Urgent,
                cards: FeedCards::Full,
                session: None
            }]
        );
        assert_eq!(store.count_migration(&migration).unwrap(), MigrationCounts::default());
    }

    /// t-cmewt8xw: a copy keys its exec items as its original does, a copy of the copy too, and they follow a rename of either.
    #[test]
    fn a_copy_shares_its_originals_item_scope_through_renames() {
        let mut store = InboxStore::open_in_memory().unwrap();
        assert_eq!(store.workflow_scope("work").unwrap(), "work", "a workflow keys its own");
        store.share_scope("lab:work", "work").unwrap();
        store.share_scope("pantry:work", "lab:work").unwrap();
        assert_eq!((store.workflow_scope("lab:work").unwrap(), store.workflow_scope("pantry:work").unwrap()), ("work".to_owned(), "work".to_owned()));
        store.rename_workflow("work", "ops:work").unwrap();
        assert_eq!(store.workflow_scope("lab:work").unwrap(), "ops:work", "the copies follow the original's items");
        store.rename_workflow("lab:work", "lab:daily").unwrap();
        assert_eq!(store.workflow_scope("lab:daily").unwrap(), "ops:work", "a renamed copy keeps sharing");
        store.share_scope("ops:work", "lab:daily").unwrap();
        assert_eq!(store.workflow_scope("ops:work").unwrap(), "ops:work", "sharing its own scope records nothing new");
        store.forget_scope("lab:daily").unwrap();
        assert_eq!(store.workflow_scope("lab:daily").unwrap(), "lab:daily");
    }

    #[test]
    fn unread_is_what_is_newer_than_the_mark() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        let (two, _) = store.upsert(&observation("a/b#2", "Two", 2000), 1).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in", "w/other"]), &[one, two.clone()], &[]).unwrap();
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 2, open: 2 }, "no mark: everything is unread");

        store.mark_inbox("w/in", 1000).unwrap();
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 1, open: 2 }, "an item at the mark is read");
        let rows = store.list("w/in", false, 10, None).unwrap();
        assert_eq!(rows.iter().map(|r| (r.item.card.title.as_str(), r.unread)).collect::<Vec<_>>(), [("Two", true), ("One", false)]);

        store.upsert(&observation("a/b#1", "One again", 3000), 5).unwrap();
        assert_eq!(store.counts("w/in").unwrap().unread, 2, "a change after the mark is unread again");
        store.mark_inbox("w/in", 3000).unwrap();
        assert_eq!(store.counts("w/in").unwrap().unread, 0);
    }

    #[test]
    fn a_page_ends_where_the_cursor_says_and_equal_times_do_not_skip() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let mut ids = Vec::new();
        for n in 0..5 {
            let (id, _) = store.upsert(&observation(&format!("a/b#{n}"), &format!("T{n}"), 1000 + (n / 2) * 10), 1).unwrap();
            ids.push(id);
        }
        store.replace_source("w/a", &inboxes(&["w/in"]), &ids, &[]).unwrap();
        let first = store.list("w/in", false, 2, None).unwrap();
        let cursor = Cursor { at: first[1].item.last_event_at, id: first[1].item.id.clone() };
        assert_eq!(Cursor::parse(&cursor.to_string()), Some(cursor.clone()));
        let second = store.list("w/in", false, 2, Some(&cursor)).unwrap();
        let third = store.list("w/in", false, 2, Some(&Cursor { at: second[1].item.last_event_at, id: second[1].item.id.clone() })).unwrap();
        let seen: Vec<&str> = first.iter().chain(&second).chain(&third).map(|r| r.item.id.as_str()).collect();
        assert_eq!(seen.len(), 5);
        let mut unique = seen.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 5, "every item once");
        assert!(Cursor::parse("nope").is_none() && Cursor::parse("12:").is_none());
    }

    #[test]
    fn a_folder_starts_open_and_keeps_its_collapsed_flag_through_other_updates() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let work = store.create_folder("Work", None).unwrap();
        assert!(!work.collapsed);
        let folded = store.update_folder(&work.id, FolderPatch { collapsed: Some(true), ..Default::default() }).unwrap();
        assert!(folded.collapsed);
        store.update_folder(&work.id, FolderPatch { name: Some("Jobs"), ..Default::default() }).unwrap();
        let listed = store.folders().unwrap();
        assert_eq!((listed[0].name.as_str(), listed[0].collapsed), ("Jobs", true), "a rename keeps the fold");
        let opened = store.update_folder(&work.id, FolderPatch { collapsed: Some(false), ..Default::default() }).unwrap();
        assert!(!opened.collapsed);
    }

    fn posted(scope: &str, key: &str, title: &str) -> Observation {
        Observation { key_kind: POST.into(), key_scope: scope.into(), key_id: key.into(), updated_at: 0, card: Card { title: title.into(), ..Card::default() } }
    }

    #[test]
    fn an_older_database_keeps_its_inboxes_and_cards_and_gains_session_inboxes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        {
            let conn = Connection::open(&path).unwrap();
            let before_sessions = MIGRATIONS.iter().position(|sql| sql.contains("inboxes_session")).unwrap();
            for (index, sql) in MIGRATIONS[..before_sessions].iter().enumerate() {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", index as u32 + 1).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO inboxes (machine, id, title, folder, position, created_at, notify) VALUES ('local', 'in-old', 'Old', NULL, 0, 1, 'every');
                 INSERT INTO items (id, machine, key_kind, key_scope, key_id, title, url, kind, state, data, first_seen_at, last_event_at)
                   VALUES ('i-old', 'local', 'post', 'in-old', 'k', 'Kept', '', 'note', '', '{}', 1, 1);
                 INSERT INTO memberships (inbox, item_id, source) VALUES ('in-old', 'i-old', 'post');",
            )
            .unwrap();
        }
        let mut store = InboxStore::open(&path).unwrap();
        let old = store.inbox("in-old").unwrap();
        assert_eq!((old.title.as_str(), old.notify, old.session), ("Old", FeedNotify::Every, None));
        assert_eq!(store.posted_card("in-old", "k").unwrap().unwrap().card.title, "Kept");
        let own = store.ensure_session_inbox("s-1", "Fix menu", 2).unwrap();
        assert_eq!((own.notify, own.session.as_deref()), (FeedNotify::Muted, Some("s-1")));
        assert_eq!(store.ensure_session_inbox("s-1", "Renamed", 3).unwrap(), own, "one inbox for a session");
    }

    #[test]
    fn a_key_names_a_card_by_membership_and_a_session_inbox_takes_its_own_cards_with_it() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let named = store.create_inbox("Named", None, 1).unwrap().id;
        let own = store.ensure_session_inbox("s-1", "Fix menu", 1).unwrap().id;
        let shared = store.upsert(&posted(&named, "k", "Shared"), 1).unwrap().0;
        assert!(store.add_member(&own, &shared, POST).unwrap());
        assert!(store.add_member(&named, &shared, POST).unwrap());
        assert!(!store.add_member(&named, &shared, POST).unwrap(), "a repeat is no new membership");
        let alone = store.upsert(&posted(&own, "mine", "Alone"), 1).unwrap().0;
        store.add_member(&own, &alone, POST).unwrap();
        assert_eq!(store.posted_card(&named, "k").unwrap().unwrap().id, shared);
        assert_eq!(store.posted_card(&own, "k").unwrap().unwrap().id, shared);
        assert!(store.posted_card(&named, "mine").unwrap().is_none(), "a key names only a card the inbox holds");

        let updated = store.update(&shared, &posted(&own, "k", "Said again"), 2).unwrap();
        assert_eq!(updated, Outcome::Updated);
        assert_eq!((store.get(&shared).unwrap().key_scope, store.get(&shared).unwrap().card.title), (named.clone(), "Said again".to_owned()), "an update by id keeps the scope");

        let removed = store.delete_session_inbox("s-1").unwrap().unwrap();
        assert_eq!((removed.inbox, removed.kept), (own.clone(), vec![shared.clone()]));
        assert!(store.get(&alone).is_err(), "a card no inbox holds is deleted");
        assert_eq!(store.inboxes_of(&shared).unwrap(), [named.clone()]);
        assert!(store.delete_session_inbox("s-1").unwrap().is_none());

        store.leave(&named, &shared).unwrap();
        assert!(store.get(&shared).is_err(), "leaving its last inbox deletes a card");
    }

    #[test]
    fn a_database_from_before_the_collapsed_column_keeps_its_folders_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        {
            let conn = Connection::open(&path).unwrap();
            let before_collapsed = 6;
            for (index, sql) in MIGRATIONS[..before_collapsed].iter().enumerate() {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", index as u32 + 1).unwrap();
            }
            conn.execute("INSERT INTO folders (machine, id, name, parent, position) VALUES ('local', 'fo-old', 'Old', NULL, 0)", []).unwrap();
        }
        let store = InboxStore::open(&path).unwrap();
        let folders = store.folders().unwrap();
        assert_eq!((folders.len(), folders[0].name.as_str(), folders[0].collapsed), (1, "Old", false));
    }

    #[test]
    fn a_database_from_a_newer_ktrl_is_refused_and_the_schema_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        {
            let mut store = InboxStore::open(&path).unwrap();
            store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        }
        let reopened = InboxStore::open(&path).unwrap();
        assert_eq!(reopened.get(&reopened.conn.query_row("SELECT id FROM items", [], |r| r.get::<_, String>(0)).unwrap()).unwrap().card.title, "One");
        drop(reopened);
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 99u32).unwrap();
        assert!(matches!(InboxStore::open(&path), Err(InboxError::Open(ktrlr_kernel::db::OpenError::TooNew { .. }))));
    }

    fn with_state(key: &str, state: &str, updated_at: i64, labels: &[&str]) -> Observation {
        let mut o = observation(key, "T", updated_at);
        o.card.state = state.into();
        o.card.data = json!({"labels": labels}).as_object().unwrap().clone();
        o
    }

    fn event_kinds(store: &InboxStore, id: &str) -> Vec<String> {
        store.events(id, 100).unwrap().into_iter().map(|e| e.kind).collect()
    }

    #[test]
    fn a_new_item_has_an_observed_event_and_an_unchanged_poll_adds_none() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&with_state("a/b#1", "open", 1000, &[]), 5000).unwrap();
        store.upsert(&with_state("a/b#1", "open", 1000, &[]), 6000).unwrap();
        let events = store.events(&id, 10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!((events[0].kind.as_str(), events[0].attention.as_str(), events[0].transition.as_str(), events[0].created_at), ("observed", "activity", "none", 5000));
        assert_eq!(events[0].occurrence_key.as_deref(), Some("a/b#1:open:1000"));
    }

    #[test]
    fn a_merge_archives_as_system_and_a_reopen_brings_the_item_back() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&with_state("a/b#1", "open", 1000, &[]), 5000).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), std::slice::from_ref(&id), &[]).unwrap();
        assert_eq!(store.upsert(&with_state("a/b#1", "merged", 2000, &[]), 6000).unwrap().1, Outcome::Updated);
        let item = store.get(&id).unwrap();
        assert_eq!((item.archived_at, item.archived_actor.as_deref(), item.archived_reason.as_deref(), item.lifecycle.as_str()), (Some(6000), Some("system"), Some("merged"), "terminal"));
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 0, open: 0 });
        assert!(store.list("w/in", false, 10, None).unwrap().is_empty());
        assert_eq!(store.list("w/in", true, 10, None).unwrap().len(), 1);

        store.upsert(&with_state("a/b#1", "open", 3000, &[]), 7000).unwrap();
        let item = store.get(&id).unwrap();
        assert_eq!((item.archived_at, item.archived_actor, item.archived_reason, item.lifecycle.as_str()), (None, None, None, "active"));
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 1, open: 1 });
        assert_eq!(event_kinds(&store, &id), ["reopened", "merged", "observed"]);
        let transitions: Vec<String> = store.events(&id, 10).unwrap().into_iter().map(|e| e.transition).collect();
        assert_eq!(transitions, ["left-terminal", "entered-terminal", "none"]);
    }

    #[test]
    fn a_manual_archive_stays_through_activity_and_only_a_terminal_transition_clears_it() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&with_state("a/b#1", "open", 1000, &[]), 5000).unwrap();
        let archived = store.set_archived(&id, true, 6000).unwrap();
        assert_eq!((archived.changed, archived.item.archived_actor.as_deref(), archived.item.archived_reason.as_deref()), (true, Some("manual"), Some("manual")));
        assert!(!store.set_archived(&id, true, 6500).unwrap().changed);

        store.upsert(&with_state("a/b#1", "open", 2000, &["bug"]), 7000).unwrap();
        assert_eq!(store.get(&id).unwrap().archived_at, Some(6000), "new activity does not resurface it");
        store.upsert(&with_state("a/b#1", "merged", 3000, &["bug"]), 8000).unwrap();
        let item = store.get(&id).unwrap();
        assert_eq!((item.archived_at, item.archived_actor.as_deref()), (Some(6000), Some("manual")), "a manual archive wins over entering terminal");
        store.upsert(&with_state("a/b#1", "open", 4000, &["bug"]), 9000).unwrap();
        assert_eq!(store.get(&id).unwrap().archived_at, None, "leaving terminal clears it");

        assert!(store.set_archived(&id, true, 10_000).unwrap().changed);
        assert!(store.set_archived(&id, false, 11_000).unwrap().changed);
        assert_eq!(store.get(&id).unwrap().archived_at, None);
        assert!(!store.is_unread(&id).unwrap(), "archiving a card reads it, so it comes back read");
        assert!(!store.set_archived(&id, false, 12_000).unwrap().changed);
        assert!(matches!(store.set_archived("i-nothere0", true, 1), Err(InboxError::NotFound(_))));
    }

    #[test]
    fn labels_and_newer_updates_write_events_and_a_repeat_of_one_occurrence_writes_none() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&with_state("a/b#1", "open", 1000, &[]), 5000).unwrap();
        store.upsert(&with_state("a/b#1", "open", 1500, &["bug"]), 6000).unwrap();
        store.upsert(&with_state("a/b#1", "open", 2000, &["bug"]), 7000).unwrap();
        assert_eq!(event_kinds(&store, &id), ["updated", "labels", "observed"]);

        // The same occurrence seen again (state and time as before, but other data) adds nothing.
        let mut again = with_state("a/b#1", "open", 2000, &["bug"]);
        again.card.data.insert("extra".into(), json!(1));
        assert_eq!(store.upsert(&again, 8000).unwrap().1, Outcome::Updated);
        assert_eq!(event_kinds(&store, &id).len(), 3);
        store.conn.execute("INSERT OR IGNORE INTO item_events (item_id, kind, transition, attention, occurrence_key, summary, detail, created_at) VALUES (?, 'x', 'none', 'activity', 'a/b#1:open:2000', '', 'null', 1)", params![id]).unwrap();
        assert_eq!(event_kinds(&store, &id).len(), 3, "the unique key refuses a duplicate");
    }

    fn exec_item(key: &str, state: &str) -> Observation {
        Observation { key_kind: "exec".into(), key_scope: "w/e".into(), key_id: key.into(), updated_at: 0, card: Card { title: "T".into(), state: state.into(), ..Card::default() } }
    }

    #[test]
    fn a_source_without_github_rules_uses_the_canonical_classifier_and_an_unchanged_poll_stays_read() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&exec_item("x1", "open"), 5000).unwrap();
        store.replace_source("w/e", &inboxes(&["w/in"]), std::slice::from_ref(&id), &[]).unwrap();
        store.mark_inbox("w/in", 5000).unwrap();
        assert_eq!(store.upsert(&exec_item("x1", "open"), 6000).unwrap().1, Outcome::Unchanged, "no time of its own: no change, no new time");
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 0, open: 1 });
        assert_eq!(store.confirm_state(&id, "resolved", 7000).unwrap(), Outcome::Updated);
        let item = store.get(&id).unwrap();
        assert_eq!((item.archived_at, item.archived_actor.as_deref(), item.archived_reason.as_deref(), item.lifecycle.as_str()), (Some(7000), Some("system"), Some("resolved"), "terminal"));
        store.upsert(&exec_item("x1", "Open"), 8000).unwrap();
        assert_eq!(store.get(&id).unwrap().archived_at, None, "leaving an end state brings the item back");
        assert_eq!(event_kinds(&store, &id), ["reopened", "resolved", "observed"]);
        let keys: Vec<Option<String>> = store.events(&id, 10).unwrap().into_iter().map(|e| e.occurrence_key).collect();
        assert_eq!(keys, [Some("x1@8000".to_owned()), Some("x1@7000".to_owned()), Some("x1@5000".to_owned())]);
    }

    #[test]
    fn a_confirmed_state_runs_through_the_classifier() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&with_state("a/b#1", "open", 1000, &[]), 5000).unwrap();
        assert_eq!(store.confirm_state(&id, "open", 6000).unwrap(), Outcome::Unchanged);
        assert_eq!(store.confirm_state(&id, "merged", 7000).unwrap(), Outcome::Updated);
        let item = store.get(&id).unwrap();
        assert_eq!((item.card.state.as_str(), item.archived_reason.as_deref(), item.card.title.as_str()), ("merged", Some("merged"), "T"));
        assert_eq!(event_kinds(&store, &id), ["merged", "observed"]);
    }

    #[test]
    fn the_archived_list_is_newest_archived_first_and_pages() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let mut ids = Vec::new();
        for n in 0..3 {
            let (id, _) = store.upsert(&with_state(&format!("a/b#{n}"), "open", 1000 + n, &[]), 5000).unwrap();
            ids.push(id);
        }
        store.replace_source("w/a", &inboxes(&["w/in"]), &ids, &[]).unwrap();
        store.set_archived(&ids[1], true, 9000).unwrap();
        store.set_archived(&ids[0], true, 9500).unwrap();
        let first = store.list("w/in", true, 1, None).unwrap();
        assert_eq!(first[0].item.id, ids[0]);
        let next = store.list("w/in", true, 5, Some(&Cursor { at: 9500, id: ids[0].clone() })).unwrap();
        assert_eq!(next.iter().map(|r| r.item.id.clone()).collect::<Vec<_>>(), [ids[1].clone()]);
        assert_eq!(store.list("w/in", false, 5, None).unwrap().len(), 1);
    }

    #[test]
    fn a_kept_item_stays_when_the_source_no_longer_returns_it() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&with_state("a/b#1", "open", 1000, &[]), 1).unwrap();
        let (two, _) = store.upsert(&with_state("a/b#2", "open", 1000, &[]), 1).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), &[one.clone(), two.clone()], &[]).unwrap();
        let absent = store.absent_members("w/a", std::slice::from_ref(&two)).unwrap();
        assert_eq!(absent.iter().map(|i| i.id.clone()).collect::<Vec<_>>(), [one.clone()]);
        store.replace_source("w/a", &inboxes(&["w/in"]), std::slice::from_ref(&two), std::slice::from_ref(&one)).unwrap();
        assert_eq!(store.inboxes_of(&one).unwrap(), ["w/in"]);
        store.replace_source("w/a", &inboxes(&["w/other"]), std::slice::from_ref(&two), std::slice::from_ref(&one)).unwrap();
        assert_eq!(store.inboxes_of(&one).unwrap(), ["w/in"], "an inbox the source left keeps what it holds");
    }

    #[test]
    fn retention_deletes_old_archived_items_with_their_events_and_caps_events_per_item() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (old, _) = store.upsert(&with_state("a/b#1", "open", 1000, &[]), 1000).unwrap();
        let (fresh, _) = store.upsert(&with_state("a/b#2", "open", 1000, &[]), 1000).unwrap();
        let (open, _) = store.upsert(&with_state("a/b#3", "open", 1000, &[]), 1000).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), &[old.clone(), fresh.clone(), open.clone()], &[]).unwrap();
        store.set_archived(&old, true, 2000).unwrap();
        store.set_archived(&fresh, true, 90_000).unwrap();
        let now = 2000 + ARCHIVED_RETENTION_MS + 1;
        for n in 0..7 {
            store.upsert(&with_state("a/b#3", "open", 2000 + n, &[]), 3000 + n).unwrap();
        }
        assert_eq!(store.events(&open, 100).unwrap().len(), 8);

        let pruned = store.prune(now, ARCHIVED_RETENTION_MS, 5).unwrap();
        assert_eq!(pruned.items, 1);
        assert_eq!(pruned.events, 1 + 3, "the old item's one event and the three oldest of the open item's eight");
        assert!(matches!(store.get(&old), Err(InboxError::NotFound(_))));
        assert_eq!(store.inboxes_of(&old).unwrap(), Vec::<String>::new());
        assert!(store.get(&fresh).is_ok(), "archived 90 days ago minus a bit is kept");
        let kept = store.events(&open, 100).unwrap();
        assert_eq!(kept.len(), 5);
        assert_eq!(kept[0].created_at, 3006, "the newest are the ones kept");
        assert_eq!(store.prune(now, ARCHIVED_RETENTION_MS, 5).unwrap(), Pruned::default());
    }

    #[test]
    fn kv_rows_expire_survive_a_reopen_and_leave_with_their_node() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        let writes = |rows: &[(&str, &str, Option<&str>, Option<i64>)]| -> Vec<(String, String, Option<String>, Option<i64>)> {
            rows.iter().map(|(n, k, v, t)| ((*n).into(), (*k).into(), v.map(Into::into), *t)).collect()
        };
        {
            let mut store = InboxStore::open(&path).unwrap();
            store.kv_commit("w", &writes(&[("a", "seen/1", Some("1"), None), ("a", "seen/2", Some("2"), Some(1000)), ("b", "x", Some("{}"), None)])).unwrap();
            store.kv_commit("other", &writes(&[("a", "seen/1", Some("9"), None)])).unwrap();
        }
        let mut store = InboxStore::open(&path).unwrap();
        assert_eq!(store.kv_get("w", "a", "seen/1", 500).unwrap().as_deref(), Some("1"));
        assert_eq!(store.kv_keys("w", "a", "seen/", 500, 10).unwrap(), ["seen/1", "seen/2"]);
        assert_eq!(store.kv_get("w", "a", "seen/2", 1000).unwrap(), None, "a row is gone at its expiry time");
        assert_eq!(store.kv_keys("w", "a", "seen/", 1000, 10).unwrap(), ["seen/1"]);
        store.kv_commit("w", &writes(&[("a", "seen/1", Some("3"), None), ("a", "seen/2", None, None)])).unwrap();
        assert_eq!(store.kv_get("w", "a", "seen/1", 0).unwrap().as_deref(), Some("3"), "a set replaces");
        assert_eq!(store.kv_get("w", "a", "seen/2", 0).unwrap(), None, "a delete removes");
        assert_eq!(store.kv_prune(10_000).unwrap(), 0);
        store.kv_commit("w", &writes(&[("a", "gone", Some("1"), Some(5))])).unwrap();
        assert_eq!(store.kv_prune(10_000).unwrap(), 1, "expired rows are deleted");
        assert_eq!(store.kv_retain_nodes("w", &["a".to_owned()]).unwrap(), 1, "node b left the workflow");
        assert_eq!(store.kv_get("w", "b", "x", 0).unwrap(), None);
        assert_eq!(store.kv_get("other", "a", "seen/1", 0).unwrap().as_deref(), Some("9"), "another workflow's rows stay");
        assert_eq!(store.kv_keys("w", "a", "", 0, 1).unwrap().len(), 1);
    }

    #[test]
    fn a_start_node_baselines_once_and_claims_each_id_once() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let items = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert_eq!(store.start_history("w", "n", &items).unwrap(), StartHistory::default());
        store.start_baseline("w", "n", 1000, &items[..1]).unwrap();
        store.start_baseline("w", "n", 2000, &items).unwrap();
        let history = store.start_history("w", "n", &items).unwrap();
        assert!(history.baselined);
        assert_eq!(history.recorded, ["a".to_owned()].into(), "a second baseline records nothing");
        assert!(store.start_claim("w", "n", "b", 3000).unwrap());
        assert!(!store.start_claim("w", "n", "b", 4000).unwrap(), "an id is claimed once");
        assert!(!store.start_claim("w", "n", "a", 4000).unwrap(), "a baselined id is never started");
        assert_eq!(store.start_history("w", "n", &items).unwrap().recorded.len(), 2);
        let other = store.start_history("w", "other", &items).unwrap();
        assert!(!other.baselined && other.recorded.is_empty());
    }

    #[test]
    fn a_notify_node_remembers_occurrences_and_its_first_poll_until_they_go_unseen_for_a_month() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let items = ["a".to_owned(), "b".to_owned()];
        assert_eq!(store.notify_history("w", "n", &items).unwrap(), NotifyHistory::default());

        store.notify_record("w", "n", 1000, &[("a".into(), "a:open:1".into(), false)]).unwrap();
        store.notify_record("w", "n", 2000, &[("a".into(), "a:open:1".into(), true), ("b".into(), "b:open:1".into(), true)]).unwrap();
        let history = store.notify_history("w", "n", &items).unwrap();
        assert!(history.baselined);
        assert_eq!(history.seen.len(), 2);
        assert_eq!(history.last_fired.get("a"), None, "a recorded occurrence keeps its first answer");
        assert_eq!(history.last_fired.get("b"), Some(&2000));
        assert_eq!(store.notify_history("w", "n", &items[..1]).unwrap().seen.len(), 1);
        let other = store.notify_history("w", "other", &items).unwrap();
        assert!(!other.baselined && other.seen.is_empty());

        store.notify_record("w", "n", 3000, &[("a".into(), "a:open:1".into(), false)]).unwrap();
        let later = 3000 + NOTIFY_OCCURRENCE_RETENTION_MS;
        let pruned = store.prune(later, ARCHIVED_RETENTION_MS, 5).unwrap();
        assert_eq!(pruned.occurrences, 1, "b was not seen since 2000");
        let history = store.notify_history("w", "n", &items).unwrap();
        assert!(history.baselined);
        assert_eq!(history.seen.len(), 1);
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("inbox", super::MIGRATIONS);
    }
}
