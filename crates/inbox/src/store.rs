use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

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
"];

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

/// Where the next page of an inbox's items starts: after this item in newest-first order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub last_event_at: i64,
    pub id: String,
}

impl Cursor {
    pub fn parse(text: &str) -> Option<Cursor> {
        let (at, id) = text.split_once(':')?;
        if id.is_empty() {
            return None;
        }
        Some(Cursor { last_event_at: at.parse().ok()?, id: id.to_owned() })
    }
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.last_event_at, self.id)
    }
}

pub struct InboxStore {
    conn: Connection,
}

const ITEM_COLUMNS: &str = "id, machine, key_kind, key_scope, key_id, title, url, kind, state, payload, first_seen_at, last_event_at";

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

    /// Writes what a source saw. A thing whose title, link, kind, state and payload are the same as stored writes nothing, so a
    /// poll that finds no change leaves every row (and the `last_event_at` the unread count reads) as it was.
    /// Returns the item's id.
    pub fn upsert(&mut self, observation: &Observation, now: i64) -> Result<(String, Outcome), InboxError> {
        let payload = observation.payload.to_string();
        let seen_at = if observation.updated_at > 0 { observation.updated_at } else { now };
        let tx = self.conn.transaction()?;
        let stored: Option<(String, String, String, String, String, String, i64)> = tx
            .query_row(
                "SELECT id, title, url, kind, state, payload, last_event_at FROM items WHERE machine = ? AND key_kind = ? AND key_scope = ? AND key_id = ?",
                params![LOCAL, observation.key_kind, observation.key_scope, observation.key_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
            )
            .optional()?;
        let result = match stored {
            None => {
                let id = new_id();
                tx.execute(
                    &format!("INSERT INTO items ({ITEM_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
                    params![id, LOCAL, observation.key_kind, observation.key_scope, observation.key_id, observation.title, observation.url, observation.kind, observation.state, payload, now, seen_at],
                )?;
                (id, Outcome::Created)
            }
            Some((id, title, url, kind, state, old_payload, last_event_at)) => {
                // An older `updated_at` never moves the item back: a source that serves a stale copy must not make it unread again.
                let event_at = last_event_at.max(seen_at);
                let same = title == observation.title && url == observation.url && kind == observation.kind && state == observation.state && old_payload == payload && event_at == last_event_at;
                if same {
                    (id, Outcome::Unchanged)
                } else {
                    tx.execute(
                        "UPDATE items SET title = ?, url = ?, kind = ?, state = ?, payload = ?, last_event_at = ? WHERE id = ?",
                        params![observation.title, observation.url, observation.kind, observation.state, payload, event_at, id],
                    )?;
                    (id, Outcome::Updated)
                }
            }
        };
        tx.commit()?;
        Ok(result)
    }

    /// Makes `source` put exactly `items` into each of `inboxes`. A row for an item the source no longer returns, or for an inbox
    /// it is no longer wired to, goes away. Returns the inboxes whose items changed.
    pub fn replace_source(&mut self, source: &str, inboxes: &[String], items: &[String]) -> Result<Vec<String>, InboxError> {
        let tx = self.conn.transaction()?;
        let mut changed: Vec<String> = Vec::new();
        let existing: Vec<(String, String)> = {
            let mut statement = tx.prepare("SELECT inbox, item_id FROM memberships WHERE source = ?")?;
            statement.query_map(params![source], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?
        };
        for (inbox, item) in &existing {
            if !(inboxes.contains(inbox) && items.contains(item)) {
                tx.execute("DELETE FROM memberships WHERE source = ? AND inbox = ? AND item_id = ?", params![source, inbox, item])?;
                note(&mut changed, inbox);
            }
        }
        for inbox in inboxes {
            for item in items {
                if !existing.iter().any(|(i, it)| i == inbox && it == item) {
                    tx.execute("INSERT INTO memberships (inbox, item_id, source) VALUES (?, ?, ?)", params![inbox, item, source])?;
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

    /// The items of one inbox, newest first by `last_event_at`, after `before` when given.
    pub fn list(&self, inbox: &str, limit: usize, before: Option<&Cursor>) -> Result<Vec<ItemRow>, InboxError> {
        let seen = self.seen_up_to(LOCAL, inbox)?;
        let (at, id) = before.map_or((i64::MAX, String::from("\u{10ffff}")), |c| (c.last_event_at, c.id.clone()));
        let mut statement = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE id IN (SELECT item_id FROM memberships WHERE inbox = ?1) AND (last_event_at < ?2 OR (last_event_at = ?2 AND id < ?3)) ORDER BY last_event_at DESC, id DESC LIMIT ?4"
        ))?;
        let rows = statement.query_map(params![inbox, at, id, limit as i64], row_to_item)?;
        rows.map(|item| item.map(|item| ItemRow { unread: item.last_event_at > seen, item })).collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Items in the inbox and how many of them are newer than its mark.
    pub fn counts(&self, inbox: &str) -> Result<Counts, InboxError> {
        let seen = self.seen_up_to(LOCAL, inbox)?;
        let (open, unread): (i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(last_event_at > ?2), 0) FROM items WHERE id IN (SELECT item_id FROM memberships WHERE inbox = ?1)",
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
        let changed = store.replace_source("w/prs", &inboxes(&["w/mine", "w/all"]), &[one.clone(), two.clone()]).unwrap();
        assert_eq!(changed, ["w/mine", "w/all"]);
        assert_eq!(store.counts("w/mine").unwrap().open, 2);
        assert!(store.replace_source("w/prs", &inboxes(&["w/mine", "w/all"]), &[one.clone(), two.clone()]).unwrap().is_empty(), "the same snapshot changes nothing");

        let changed = store.replace_source("w/prs", &inboxes(&["w/mine"]), std::slice::from_ref(&two)).unwrap();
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
        store.replace_source("w/a", &inboxes(&["w/in"]), std::slice::from_ref(&one)).unwrap();
        store.replace_source("w/b", &inboxes(&["w/in"]), std::slice::from_ref(&one)).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), &[]).unwrap();
        assert_eq!(store.counts("w/in").unwrap().open, 1, "source b still holds it");
    }

    #[test]
    fn a_source_that_left_the_sheet_loses_its_memberships_and_other_sheets_keep_theirs() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in"]), std::slice::from_ref(&one)).unwrap();
        store.replace_source("w2/a", &inboxes(&["w2/in"]), std::slice::from_ref(&one)).unwrap();
        assert_eq!(store.retain_sources("w", &[]).unwrap(), ["w/in"]);
        assert_eq!((store.counts("w/in").unwrap().open, store.counts("w2/in").unwrap().open), (0, 1));
        assert!(store.retain_sources("w2", &inboxes(&["w2/a"])).unwrap().is_empty());
    }

    #[test]
    fn unread_is_what_is_newer_than_the_mark() {
        let mut store = InboxStore::open_in_memory().unwrap();
        let (one, _) = store.upsert(&observation("a/b#1", "One", 1000), 1).unwrap();
        let (two, _) = store.upsert(&observation("a/b#2", "Two", 2000), 1).unwrap();
        store.replace_source("w/a", &inboxes(&["w/in", "w/other"]), &[one, two.clone()]).unwrap();
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 2, open: 2 }, "no mark: everything is unread");

        store.set_seen("w/in", 1000).unwrap();
        assert_eq!(store.counts("w/in").unwrap(), Counts { unread: 1, open: 2 }, "an item at the mark is read");
        assert_eq!(store.counts("w/other").unwrap().unread, 2, "each inbox has its own mark");
        let rows = store.list("w/in", 10, None).unwrap();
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
        store.replace_source("w/a", &inboxes(&["w/in"]), &ids).unwrap();
        let first = store.list("w/in", 2, None).unwrap();
        let cursor = Cursor { last_event_at: first[1].item.last_event_at, id: first[1].item.id.clone() };
        assert_eq!(Cursor::parse(&cursor.to_string()), Some(cursor.clone()));
        let second = store.list("w/in", 2, Some(&cursor)).unwrap();
        let third = store.list("w/in", 2, Some(&Cursor { last_event_at: second[1].item.last_event_at, id: second[1].item.id.clone() })).unwrap();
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
}
