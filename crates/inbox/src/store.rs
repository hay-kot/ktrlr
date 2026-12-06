use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::classify::{self, Classification, Transition};

const ID_PREFIX: &str = "i-";
const ID_LENGTH: usize = 8;
const ID_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// The machine every record of this store names. The home daemon only keeps its own data, so the value is fixed here and
/// the socket edge replaces it with the machine's name.
pub const LOCAL: &str = "local";

/// Each entry upgrades the schema by one `user_version`. Append only.
const MIGRATIONS: &[&str] = &["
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
", "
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
", "
CREATE TABLE node_kv (
  sheet TEXT NOT NULL, node TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, expires_at INTEGER,
  PRIMARY KEY (sheet, node, key));
CREATE INDEX node_kv_expires ON node_kv(expires_at) WHERE expires_at IS NOT NULL;
"];

/// Archived items older than this are deleted with their events and memberships.
pub const ARCHIVED_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;
/// The newest events kept per item.
pub const EVENTS_PER_ITEM: i64 = 500;

#[derive(Debug, thiserror::Error)]
pub enum InboxError {
    #[error("{0}")]
    NotFound(String),
    #[error("database is newer than this ktrl; update ktrl")]
    TooNew,
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}

/// What a source saw about one thing. Its key names it across polls.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub key_kind: String,
    pub key_scope: String,
    pub key_id: String,
    pub title: String,
    pub url: String,
    pub kind: String,
    pub state: String,
    /// When the thing last changed at its source, in ms. It becomes the item's `last_event_at`, which the seen mark compares with.
    pub updated_at: i64,
    pub payload: Value,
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
    pub title: String,
    pub url: String,
    pub kind: String,
    pub state: String,
    pub payload: Value,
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

/// What `prune` removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pruned {
    pub items: usize,
    pub events: usize,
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
    /// Newer than the inbox's seen mark.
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
}

const ITEM_COLUMNS: &str = "id, machine, key_kind, key_scope, key_id, title, url, kind, state, payload, first_seen_at, last_event_at, lifecycle, archived_at, archived_actor, archived_reason";

impl InboxStore {
    pub fn open(path: &Path) -> Result<Self, InboxError> {
        let conn = Connection::open(path)?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found as usize > MIGRATIONS.len() {
            return Err(InboxError::TooNew);
        }
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
        Self::configure(conn)
    }

    pub fn open_in_memory() -> Result<Self, InboxError> {
        Self::configure(Connection::open_in_memory()?)
    }

    fn configure(mut conn: Connection) -> Result<Self, InboxError> {
        conn.busy_timeout(Duration::from_millis(5000))?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as u32 + 1)?;
            tx.commit()?;
        }
        Ok(InboxStore { conn })
    }

    /// Writes what a source saw and classifies the change against what was stored. A thing whose title, link, kind, state and payload are
    /// the same as stored writes nothing, so a poll that finds no change leaves every row (and the `last_event_at` the unread count
    /// reads) as it was. A change that is a state change or activity adds an event; entering a terminal state archives the item as
    /// `system` and leaving it clears the archive, whoever made it. Returns the item's id.
    pub fn upsert(&mut self, observation: &Observation, now: i64) -> Result<(String, Outcome), InboxError> {
        let payload = observation.payload.to_string();
        let seen_at = if observation.updated_at > 0 { observation.updated_at } else { now };
        let tx = self.conn.transaction()?;
        let stored = tx.query_row(&format!("SELECT {ITEM_COLUMNS} FROM items WHERE machine = ? AND key_kind = ? AND key_scope = ? AND key_id = ?"), params![LOCAL, observation.key_kind, observation.key_scope, observation.key_id], row_to_item).optional()?;
        let result = match stored {
            None => {
                let id = new_id();
                let classed = Observation { updated_at: seen_at, ..observation.clone() };
                let class = classify::classify(None, &classed);
                tx.execute(
                    &format!("INSERT INTO items ({ITEM_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL)"),
                    params![id, LOCAL, observation.key_kind, observation.key_scope, observation.key_id, observation.title, observation.url, observation.kind, observation.state, payload, now, seen_at, class.lifecycle.as_str()],
                )?;
                write_event(&tx, &id, &class, now)?;
                (id, Outcome::Created)
            }
            Some(item) => {
                // An older `updated_at` never moves the item back: a source that serves a stale copy must not make it unread again.
                let content_same = item.title == observation.title && item.url == observation.url && item.kind == observation.kind && item.state == observation.state && item.payload == observation.payload;
                // A source with no time of its own (`updated_at` 0) moves an item's time only when its content changes, so an
                // unchanged poll does not make the item unread again.
                let event_at = if observation.updated_at > 0 || !content_same { item.last_event_at.max(seen_at) } else { item.last_event_at };
                let same = content_same && event_at == item.last_event_at;
                if same {
                    (item.id, Outcome::Unchanged)
                } else {
                    let before = Observation { key_kind: item.key_kind.clone(), key_scope: item.key_scope.clone(), key_id: item.key_id.clone(), title: item.title.clone(), url: item.url.clone(), kind: item.kind.clone(), state: item.state.clone(), updated_at: item.last_event_at, payload: item.payload.clone() };
                    let classed = Observation { updated_at: if observation.updated_at > 0 { observation.updated_at } else { event_at }, ..observation.clone() };
                    let class = classify::classify(Some(&before), &classed);
                    let (archived_at, actor, reason) = archive_after(&item, &class, now);
                    tx.execute(
                        "UPDATE items SET title = ?, url = ?, kind = ?, state = ?, payload = ?, last_event_at = ?, lifecycle = ?, archived_at = ?, archived_actor = ?, archived_reason = ? WHERE id = ?",
                        params![observation.title, observation.url, observation.kind, observation.state, payload, event_at, class.lifecycle.as_str(), archived_at, actor, reason, item.id],
                    )?;
                    write_event(&tx, &item.id, &class, now)?;
                    (item.id, Outcome::Updated)
                }
            }
        };
        tx.commit()?;
        Ok(result)
    }

    /// Feeds a state learned by asking the source about one item, as an observation of the item with that state and the time `now`.
    /// An item that already has the state writes nothing.
    pub fn confirm_state(&mut self, id: &str, state: &str, now: i64) -> Result<Outcome, InboxError> {
        let item = self.get(id)?;
        if item.state == state {
            return Ok(Outcome::Unchanged);
        }
        let mut payload = item.payload.clone();
        payload["state"] = Value::String(state.to_owned());
        let observation = Observation { key_kind: item.key_kind, key_scope: item.key_scope, key_id: item.key_id, title: item.title, url: item.url, kind: item.kind, state: state.to_owned(), updated_at: now, payload };
        Ok(self.upsert(&observation, now)?.1)
    }

    /// Archives an item by hand, or brings it back. An item that is archived already keeps its actor and reason.
    pub fn set_archived(&mut self, id: &str, archived: bool, now: i64) -> Result<Archive, InboxError> {
        let item = self.get(id)?;
        let changed = archived != item.archived_at.is_some();
        if changed {
            if archived {
                self.conn.execute("UPDATE items SET archived_at = ?, archived_actor = 'manual', archived_reason = 'manual' WHERE id = ?", params![now, id])?;
            } else {
                self.conn.execute("UPDATE items SET archived_at = NULL, archived_actor = NULL, archived_reason = NULL WHERE id = ?", params![id])?;
            }
        }
        Ok(Archive { item: self.get(id)?, changed })
    }

    /// An item's events, newest first.
    pub fn events(&self, id: &str, limit: usize) -> Result<Vec<ItemEvent>, InboxError> {
        let mut statement = self.conn.prepare("SELECT kind, transition, attention, occurrence_key, summary, detail, created_at FROM item_events WHERE item_id = ? ORDER BY created_at DESC, id DESC LIMIT ?")?;
        let rows = statement.query_map(params![id, limit as i64], |row| {
            let detail: String = row.get(5)?;
            Ok(ItemEvent { kind: row.get(0)?, transition: row.get(1)?, attention: row.get(2)?, occurrence_key: row.get(3)?, summary: row.get(4)?, detail: serde_json::from_str(&detail).unwrap_or(Value::Null), created_at: row.get(6)? })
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
        tx.commit()?;
        Ok(Pruned { items, events })
    }

    /// Makes `source` put exactly `items` into each of `inboxes`. A row for an item the source no longer returns, or for an inbox
    /// it is no longer wired to, goes away, except for an item in `keep`, which stays in the inboxes it already is in (an archived
    /// item that left the search). Returns the inboxes whose items changed.
    pub fn replace_source(&mut self, source: &str, inboxes: &[String], items: &[String], keep: &[String]) -> Result<Vec<String>, InboxError> {
        let routes: Vec<(String, Vec<String>)> = inboxes.iter().map(|inbox| (inbox.clone(), items.to_vec())).collect();
        self.replace_source_routed(source, &routes, keep)
    }

    /// Like `replace_source`, for a source whose sheet sends different items to different inboxes: each route is an inbox and the
    /// items `source` puts into it. An inbox with no route is one the source no longer reaches.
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
            if !(routed && (wanted(inbox, item) || keep.iter().any(|k| k == item))) {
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

    /// Removes the memberships of the sources of `sheet` that are not in `live`: a source or an inbox left the sheet file.
    /// Returns the inboxes that lost items.
    pub fn retain_sources(&mut self, sheet: &str, live: &[String]) -> Result<Vec<String>, InboxError> {
        let prefix = format!("{sheet}/");
        let tx = self.conn.transaction()?;
        let stale: Vec<(String, String)> = {
            let mut statement = tx.prepare("SELECT DISTINCT inbox, source FROM memberships WHERE substr(source, 1, ?) = ?")?;
            statement.query_map(params![prefix.chars().count() as i64, prefix], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?
        };
        let mut changed = Vec::new();
        for (inbox, source) in stale.into_iter().filter(|(_, source)| !live.contains(source)) {
            tx.execute("DELETE FROM memberships WHERE source = ? AND inbox = ?", params![source, inbox])?;
            note(&mut changed, &inbox);
        }
        tx.commit()?;
        Ok(changed)
    }

    /// The JSON text a script node stored under `key`, if it is set and has not expired at `now`.
    pub fn kv_get(&self, sheet: &str, node: &str, key: &str, now: i64) -> Result<Option<String>, InboxError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM node_kv WHERE sheet = ? AND node = ? AND key = ? AND (expires_at IS NULL OR expires_at > ?)", params![sheet, node, key, now], |row| row.get(0))
            .optional()?)
    }

    /// The live keys of a script node that start with `prefix`, sorted. At most `limit + 1` come back, so a caller can tell a cut.
    pub fn kv_keys(&self, sheet: &str, node: &str, prefix: &str, now: i64, limit: usize) -> Result<Vec<String>, InboxError> {
        let mut statement = self.conn.prepare(
            "SELECT key FROM node_kv WHERE sheet = ? AND node = ? AND substr(key, 1, ?) = ? AND (expires_at IS NULL OR expires_at > ?) ORDER BY key LIMIT ?",
        )?;
        let keys = statement.query_map(params![sheet, node, prefix.chars().count() as i64, prefix, now, limit as i64 + 1], |row| row.get(0))?;
        Ok(keys.collect::<Result<_, _>>()?)
    }

    /// Writes the staged `kv` changes of one successful call in one transaction. A write is `(node, key, value, expires_at)`; a
    /// `None` value deletes the key.
    pub fn kv_commit(&mut self, sheet: &str, writes: &[(String, String, Option<String>, Option<i64>)]) -> Result<(), InboxError> {
        if writes.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for (node, key, value, expires_at) in writes {
            match value {
                Some(value) => tx.execute(
                    "INSERT INTO node_kv (sheet, node, key, value, expires_at) VALUES (?, ?, ?, ?, ?) ON CONFLICT (sheet, node, key) DO UPDATE SET value = excluded.value, expires_at = excluded.expires_at",
                    params![sheet, node, key, value, expires_at],
                )?,
                None => tx.execute("DELETE FROM node_kv WHERE sheet = ? AND node = ? AND key = ?", params![sheet, node, key])?,
            };
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes the `kv` rows of the nodes of `sheet` that are not in `live`: a script node left the sheet file, or the sheet is gone.
    pub fn kv_retain_nodes(&mut self, sheet: &str, live: &[String]) -> Result<usize, InboxError> {
        let nodes: Vec<String> = {
            let mut statement = self.conn.prepare("SELECT DISTINCT node FROM node_kv WHERE sheet = ?")?;
            statement.query_map(params![sheet], |row| row.get(0))?.collect::<Result<_, _>>()?
        };
        let mut removed = 0;
        for node in nodes.iter().filter(|node| !live.contains(node)) {
            removed += self.conn.execute("DELETE FROM node_kv WHERE sheet = ? AND node = ?", params![sheet, node])?;
        }
        Ok(removed)
    }

    /// Deletes the `kv` rows that expired before `now`.
    pub fn kv_prune(&mut self, now: i64) -> Result<usize, InboxError> {
        Ok(self.conn.execute("DELETE FROM node_kv WHERE expires_at IS NOT NULL AND expires_at <= ?", params![now])?)
    }

    pub fn get(&self, id: &str) -> Result<Item, InboxError> {
        self.conn
            .query_row(&format!("SELECT {ITEM_COLUMNS} FROM items WHERE id = ?"), params![id], row_to_item)
            .optional()?
            .ok_or_else(|| InboxError::NotFound(format!("no inbox item {id}")))
    }

    /// The inboxes an item is in, sorted.
    pub fn inboxes_of(&self, id: &str) -> Result<Vec<String>, InboxError> {
        let mut statement = self.conn.prepare("SELECT DISTINCT inbox FROM memberships WHERE item_id = ? ORDER BY inbox")?;
        Ok(statement.query_map(params![id], |row| row.get(0))?.collect::<Result<_, _>>()?)
    }

    /// The open items of one inbox, newest first by `last_event_at`, or with `archived` its archived items, newest archived first,
    /// after `before` when given.
    pub fn list(&self, inbox: &str, archived: bool, limit: usize, before: Option<&Cursor>) -> Result<Vec<ItemRow>, InboxError> {
        let seen = self.seen_up_to(LOCAL, inbox)?;
        let (at, id) = before.map_or((i64::MAX, String::from("\u{10ffff}")), |c| (c.at, c.id.clone()));
        let (filter, key) = if archived { ("archived_at IS NOT NULL", "archived_at") } else { ("archived_at IS NULL", "last_event_at") };
        let mut statement = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE id IN (SELECT item_id FROM memberships WHERE inbox = ?1) AND {filter} AND ({key} < ?2 OR ({key} = ?2 AND id < ?3)) ORDER BY {key} DESC, id DESC LIMIT ?4"
        ))?;
        let rows = statement.query_map(params![inbox, at, id, limit as i64], row_to_item)?;
        rows.map(|item| item.map(|item| ItemRow { unread: !archived && item.last_event_at > seen, item })).collect::<Result<_, _>>().map_err(Into::into)
    }

    /// The open items in the inbox and how many of them are newer than its mark. An archived item is neither.
    pub fn counts(&self, inbox: &str) -> Result<Counts, InboxError> {
        let seen = self.seen_up_to(LOCAL, inbox)?;
        let (open, unread): (i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(last_event_at > ?2), 0) FROM items WHERE archived_at IS NULL AND id IN (SELECT item_id FROM memberships WHERE inbox = ?1)",
            params![inbox, seen],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(Counts { unread: unread as u64, open: open as u64 })
    }

    /// Every item before this moment of the inbox counts as read. 0 for an inbox never marked.
    pub fn seen_up_to(&self, machine: &str, inbox: &str) -> Result<i64, InboxError> {
        Ok(self.conn.query_row("SELECT seen_up_to FROM marks WHERE machine = ? AND inbox = ?", params![machine, inbox], |row| row.get(0)).optional()?.unwrap_or(0))
    }

    pub fn set_seen(&mut self, inbox: &str, up_to: i64) -> Result<(), InboxError> {
        self.conn.execute(
            "INSERT INTO marks (machine, inbox, seen_up_to) VALUES (?, ?, ?) ON CONFLICT (machine, inbox) DO UPDATE SET seen_up_to = excluded.seen_up_to",
            params![LOCAL, inbox, up_to],
        )?;
        Ok(())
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

fn note(list: &mut Vec<String>, inbox: &str) {
    if !list.iter().any(|known| known == inbox) {
        list.push(inbox.to_owned());
    }
}

fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    let payload: String = row.get(9)?;
    Ok(Item {
        id: row.get(0)?,
        machine: row.get(1)?,
        key_kind: row.get(2)?,
        key_scope: row.get(3)?,
        key_id: row.get(4)?,
        title: row.get(5)?,
        url: row.get(6)?,
        kind: row.get(7)?,
        state: row.get(8)?,
        payload: serde_json::from_str(&payload).map_err(|e| rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e)))?,
        first_seen_at: row.get(10)?,
        last_event_at: row.get(11)?,
        lifecycle: row.get(12)?,
        archived_at: row.get(13)?,
        archived_actor: row.get(14)?,
        archived_reason: row.get(15)?,
    })
}

/// A new item id: `i-` and eight base-36 characters.
pub fn new_id() -> String {
    let mut out = String::from(ID_PREFIX);
    // 252 is the largest multiple of 36 that fits in a byte; higher bytes are rejected so no character is likelier.
    while out.len() < ID_PREFIX.len() + ID_LENGTH {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        for byte in bytes.into_iter().filter(|b| *b < 252).take(ID_PREFIX.len() + ID_LENGTH - out.len()) {
            out.push(ID_ALPHABET[usize::from(byte) % ID_ALPHABET.len()] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn observation(key: &str, title: &str, updated_at: i64) -> Observation {
        Observation { key_kind: "github".into(), key_scope: "github.com".into(), key_id: key.into(), title: title.into(), url: format!("https://github.com/{key}"), kind: "pr".into(), state: "open".into(), updated_at, payload: json!({"title": title}) }
    }

    fn inboxes(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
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
        assert_eq!((shown.title.as_str(), shown.first_seen_at, shown.last_event_at), ("One, renamed", 5000, 2000));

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
        assert_eq!(changed, ["w/mine", "w/all"], "one item left, and one inbox is no longer wired");
        assert_eq!(store.counts("w/mine").unwrap().open, 1);
        assert_eq!(store.counts("w/all").unwrap().open, 0);
        assert_eq!(store.inboxes_of(&one).unwrap(), Vec::<String>::new());
        assert_eq!(store.inboxes_of(&two).unwrap(), ["w/mine"]);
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
    fn a_source_that_left_the_sheet_loses_its_memberships_and_other_sheets_keep_theirs() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), std::slice::from_ref(&one), &[]).unwrap();
        store.replace_source("w2/a", &inboxes(&["w2/in"]), std::slice::from_ref(&one), &[]).unwrap();
        assert_eq!(store.retain_sources("w", &[]).unwrap(), ["w/in"]);
        assert_eq!((store.counts("w/in").unwrap().open, store.counts("w2/in").unwrap().open), (0, 1));
        assert!(store.retain_sources("w2", &inboxes(&["w2/a"])).unwrap().is_empty());
    }

    #[test]
    fn unread_is_what_is_newer_than_the_mark() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        let (two, _) = store.upsert(&observation("a/b#2", "Two", 2000), 1).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in", "w/other"]), &[one, two.clone()], &[]).unwrap();
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 2, open: 2 }, "no mark: everything is unread");

        store.set_seen("w/in", 1000).unwrap();
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 1, open: 2 }, "an item at the mark is read");
        assert_eq!(store.counts("w/other").unwrap().unread, 2, "each inbox has its own mark");
        let rows = store.list("w/in", false, 10, None).unwrap();
        assert_eq!(rows.iter().map(|r| (r.item.title.as_str(), r.unread)).collect::<Vec<_>>(), [("Two", true), ("One", false)]);

        store.upsert(&observation("a/b#1", "One again", 3000), 5).unwrap();
        assert_eq!(store.counts("w/in").unwrap().unread, 2, "a change after the mark is unread again");
        store.set_seen("w/in", 3000).unwrap();
        assert_eq!(store.counts("w/in").unwrap().unread, 0);
        assert_eq!(store.seen_up_to(LOCAL, "w/in").unwrap(), 3000);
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
    fn a_database_from_a_newer_ktrl_is_refused_and_the_schema_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.db");
        {
            let mut store = InboxStore::open(&path).unwrap();
            store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        }
        let reopened = InboxStore::open(&path).unwrap();
        assert_eq!(reopened.get(&reopened.conn.query_row("SELECT id FROM items", [], |r| r.get::<_, String>(0)).unwrap()).unwrap().title, "One");
        drop(reopened);
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 99u32).unwrap();
        assert!(matches!(InboxStore::open(&path), Err(InboxError::TooNew)));
    }

    fn with_state(key: &str, state: &str, updated_at: i64, labels: &[&str]) -> Observation {
        let mut o = observation(key, "T", updated_at);
        o.state = state.into();
        o.payload = json!({"title": "T", "state": state, "labels": labels});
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

        // The same occurrence seen again (state and time as before, but another payload) adds nothing.
        let mut again = with_state("a/b#1", "open", 2000, &["bug"]);
        again.payload["extra"] = json!(1);
        assert_eq!(store.upsert(&again, 8000).unwrap().1, Outcome::Updated);
        assert_eq!(event_kinds(&store, &id).len(), 3);
        store.conn.execute("INSERT OR IGNORE INTO item_events (item_id, kind, transition, attention, occurrence_key, summary, detail, created_at) VALUES (?, 'x', 'none', 'activity', 'a/b#1:open:2000', '', 'null', 1)", params![id]).unwrap();
        assert_eq!(event_kinds(&store, &id).len(), 3, "the unique key refuses a duplicate");
    }

    fn exec_item(key: &str, state: &str) -> Observation {
        Observation { key_kind: "exec".into(), key_scope: "w/e".into(), key_id: key.into(), title: "T".into(), url: String::new(), kind: String::new(), state: state.into(), updated_at: 0, payload: json!({"id": key, "state": state}) }
    }

    #[test]
    fn a_source_without_github_rules_uses_the_canonical_classifier_and_an_unchanged_poll_stays_read() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (id, _) = store.upsert(&exec_item("x1", "open"), 5000).unwrap();
        store.replace_source("w/e", &inboxes(&["w/in"]), std::slice::from_ref(&id), &[]).unwrap();
        store.set_seen("w/in", 5000).unwrap();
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
        assert_eq!((item.state.as_str(), item.payload["state"].as_str(), item.archived_reason.as_deref(), item.title.as_str()), ("merged", Some("merged"), Some("merged"), "T"));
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
        assert_eq!(store.inboxes_of(&one).unwrap(), Vec::<String>::new(), "an inbox the source left drops even a kept item");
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
        let writes = |rows: &[(&str, &str, Option<&str>, Option<i64>)]| -> Vec<(String, String, Option<String>, Option<i64>)> { rows.iter().map(|(n, k, v, t)| ((*n).into(), (*k).into(), v.map(Into::into), *t)).collect() };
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
        assert_eq!(store.kv_retain_nodes("w", &["a".to_owned()]).unwrap(), 1, "node b left the sheet");
        assert_eq!(store.kv_get("w", "b", "x", 0).unwrap(), None);
        assert_eq!(store.kv_get("other", "a", "seen/1", 0).unwrap().as_deref(), Some("9"), "another sheet's rows stay");
        assert_eq!(store.kv_keys("w", "a", "", 0, 1).unwrap().len(), 1);
    }
}
