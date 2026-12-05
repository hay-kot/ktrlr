use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

use crate::model::{Kind, Launch, Pin, ScheduleState, Session, SessionError, State, Timestamp};
use crate::name;
use crate::tags::{self, TagChanges};

const ID_PREFIX: &str = "s-";
const ID_LENGTH: usize = 8;
const ID_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Each entry upgrades the schema by one `user_version`.
const MIGRATIONS: &[&str] = &["
CREATE TABLE sessions (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','recycled','corrupted')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX sessions_state ON sessions(state);
",
// SQLite cannot widen a CHECK, so the table is rebuilt to allow 'stopped' and gain `launch`.
"
CREATE TABLE sessions_next (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','stopped','recycled','corrupted')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  launch TEXT NOT NULL DEFAULT '{\"agent\":\"claude\",\"terminals\":[\"shell\"]}');
INSERT INTO sessions_next (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at)
  SELECT id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_next RENAME TO sessions;
CREATE INDEX sessions_state ON sessions(state);
",
// The state CHECK widens again, for 'creating' and 'failed'.
"
CREATE TABLE sessions_next (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','stopped','recycled','corrupted','creating','failed')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  launch TEXT NOT NULL DEFAULT '{\"agent\":\"claude\",\"terminals\":[\"shell\"]}');
INSERT INTO sessions_next (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch)
  SELECT id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_next RENAME TO sessions;
CREATE INDEX sessions_state ON sessions(state);
",
// Every record names its machine (the multi-machine rule). Rows from before are this daemon's own.
"
ALTER TABLE sessions ADD COLUMN machine TEXT NOT NULL DEFAULT 'local';
",
// Tags are a JSON array: a session has few, and the list filter runs on the loaded records.
"ALTER TABLE sessions ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';",
// The hub's cache of what another machine's daemon last sent, for answering while it is offline. One row per machine and topic, replaced whole.
"
CREATE TABLE machine_snapshots (
  machine TEXT NOT NULL, topic TEXT NOT NULL, as_of INTEGER NOT NULL, payload TEXT NOT NULL,
  PRIMARY KEY (machine, topic));
",
// Agent pins: a terminal address on one machine, kept by this daemon for any machine.
"
CREATE TABLE pins (
  machine TEXT NOT NULL, terminal TEXT NOT NULL, pinned_at INTEGER NOT NULL,
  PRIMARY KEY (machine, terminal));
",
// Chats: a session of kind 'chat' lives in an agent workspace folder and keeps its agent's conversation id.
"
ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'code' CHECK (kind IN ('code','chat'));
ALTER TABLE sessions ADD COLUMN workspace TEXT;
ALTER TABLE sessions ADD COLUMN agent_session_id TEXT;
ALTER TABLE sessions ADD COLUMN in_code INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN token_hash TEXT;
",
// The scheduler's memory per schedule of an agent workspace, beside the sessions its fires made: the check for a chat that is still live reads both in one hold of the state lock.
"
CREATE TABLE schedule_state (
  machine TEXT NOT NULL, workspace TEXT NOT NULL, schedule_id TEXT NOT NULL,
  paused INTEGER NOT NULL DEFAULT 0, last_due INTEGER NOT NULL,
  last_at INTEGER, last_status TEXT, last_session TEXT, last_run TEXT, last_error TEXT,
  PRIMARY KEY (machine, workspace, schedule_id));
"];

const COLUMNS: &str = "id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch, machine, tags, kind, workspace, agent_session_id, in_code, token_hash";

/// The session records of one machine.
pub struct SessionStore {
    conn: Connection,
}

impl SessionStore {
    pub fn open(path: &Path) -> Result<Self, SessionError> {
        let conn = Connection::open(path)?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found as usize > MIGRATIONS.len() {
            return Err(SessionError::TooNew);
        }
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
        Self::configure(conn)
    }

    pub fn open_in_memory() -> Result<Self, SessionError> {
        Self::configure(Connection::open_in_memory()?)
    }

    fn configure(mut conn: Connection) -> Result<Self, SessionError> {
        conn.busy_timeout(Duration::from_millis(5000))?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as u32 + 1)?;
            tx.commit()?;
        }
        Ok(SessionStore { conn })
    }

    /// Replaces what the hub last learned of `machine`'s `topic`. `payload` is JSON the caller defines.
    pub fn put_snapshot(&mut self, machine: &str, topic: &str, as_of: Timestamp, payload: &str) -> Result<(), SessionError> {
        self.conn.execute("INSERT OR REPLACE INTO machine_snapshots (machine, topic, as_of, payload) VALUES (?, ?, ?, ?)", params![machine, topic, as_of.0, payload])?;
        Ok(())
    }

    /// When the snapshot was taken and its payload, or None when the hub holds none.
    pub fn snapshot(&self, machine: &str, topic: &str) -> Result<Option<(Timestamp, String)>, SessionError> {
        let found = self
            .conn
            .query_row("SELECT as_of, payload FROM machine_snapshots WHERE machine = ? AND topic = ?", params![machine, topic], |row| Ok((Timestamp(row.get(0)?), row.get(1)?)))
            .optional()?;
        Ok(found)
    }

    /// The machines the hub holds snapshots of.
    pub fn snapshot_machines(&self) -> Result<Vec<String>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT machine FROM machine_snapshots ORDER BY machine")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets everything cached for `machine`.
    pub fn drop_snapshots(&mut self, machine: &str) -> Result<(), SessionError> {
        self.conn.execute("DELETE FROM machine_snapshots WHERE machine = ?", params![machine])?;
        Ok(())
    }

    /// Moves what is cached for `from` to `to`, replacing anything cached for `to`.
    pub fn rename_snapshots(&mut self, from: &str, to: &str) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM machine_snapshots WHERE machine = ?", params![to])?;
        tx.execute("UPDATE machine_snapshots SET machine = ? WHERE machine = ?", params![to, from])?;
        tx.commit()?;
        Ok(())
    }

    /// Inserts or replaces the record with this id.
    pub fn save(&mut self, s: &Session) -> Result<(), SessionError> {
        self.conn.execute(
            &format!("INSERT OR REPLACE INTO sessions ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![s.id, s.name, s.slug, s.remote, s.repo, s.path, s.owned, s.state.as_str(), encode_props(&s.props), s.created_at.0, s.updated_at.0, encode_launch(&s.launch), s.machine, encode_tags(&s.tags), s.kind.as_str(), s.workspace, s.agent_session_id, s.in_code, s.token_hash],
        )?;
        Ok(())
    }

    /// Takes the record's id over for `next`: Hive's `ReplaceRecycled`, where a
    /// reused clone gets a new session and the old record goes.
    pub fn replace(&mut self, old_id: &str, next: &Session) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM sessions WHERE id = ?", params![old_id])?;
        tx.execute(
            &format!("INSERT INTO sessions ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![next.id, next.name, next.slug, next.remote, next.repo, next.path, next.owned, next.state.as_str(), encode_props(&next.props), next.created_at.0, next.updated_at.0, encode_launch(&next.launch), next.machine, encode_tags(&next.tags), next.kind.as_str(), next.workspace, next.agent_session_id, next.in_code, next.token_hash],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Session, SessionError> {
        self.conn
            .query_row(&format!("SELECT {COLUMNS} FROM sessions WHERE id = ?"), params![id], row_to_session)
            .optional()?
            .ok_or_else(|| SessionError::NotFound(format!("no session {id}")))
    }

    /// Forgets the record. The checkout is the caller's to deal with.
    pub fn delete(&mut self, id: &str) -> Result<(), SessionError> {
        match self.conn.execute("DELETE FROM sessions WHERE id = ?", params![id])? {
            0 => Err(SessionError::NotFound(format!("no session {id}"))),
            _ => Ok(()),
        }
    }

    /// Every record, oldest first.
    pub fn list(&self) -> Result<Vec<Session>, SessionError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {COLUMNS} FROM sessions ORDER BY created_at ASC, id ASC"))?;
        let rows = stmt.query_map([], row_to_session)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Renames the session, merges `props` into its own, key by key (a null
    /// value removes the key), and adds then removes tags. A rename must keep the slug
    /// free among sessions that hold their name. Nothing is saved when any part is refused.
    pub fn update(&mut self, id: &str, new_name: Option<&str>, props: &Map<String, Value>, tag_changes: &TagChanges, now: Timestamp) -> Result<Session, SessionError> {
        let mut session = self.get(id)?;
        session.tags = tags::apply(&session.tags, &tag_changes.add, &tag_changes.remove)?;
        if let Some(new_name) = new_name {
            name::validate(new_name).map_err(SessionError::Invalid)?;
            let new_name = new_name.trim();
            let slug = name::slugify(new_name);
            let holder = self.list()?.into_iter().find(|o| o.id != session.id && o.state.holds_name() && o.slug == slug);
            if let Some(holder) = holder.filter(|_| session.state.holds_name()) {
                return Err(SessionError::Conflict(format!("{new_name:?} matches session {:?}", holder.name)));
            }
            session.name = new_name.to_owned();
            session.slug = slug;
        }
        for (key, value) in props {
            if value.is_null() {
                session.props.remove(key);
            } else {
                session.props.insert(key.clone(), value.clone());
            }
        }
        session.updated_at = now;
        self.save(&session)?;
        Ok(session)
    }

    /// Every pin, oldest first.
    pub fn pins(&self) -> Result<Vec<Pin>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT machine, terminal, pinned_at FROM pins ORDER BY pinned_at ASC, machine ASC, terminal ASC")?;
        let rows = stmt.query_map([], |row| Ok(Pin { machine: row.get(0)?, terminal: row.get(1)?, pinned_at: Timestamp(row.get(2)?) }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Pins the terminal, keeping the time of an earlier pin. True when the list changed.
    pub fn pin(&mut self, machine: &str, terminal: &str, now: Timestamp) -> Result<bool, SessionError> {
        let added = self.conn.execute("INSERT OR IGNORE INTO pins (machine, terminal, pinned_at) VALUES (?, ?, ?)", params![machine, terminal, now.0])?;
        Ok(added > 0)
    }

    /// Unpins the terminal. True when the list changed.
    pub fn unpin(&mut self, machine: &str, terminal: &str) -> Result<bool, SessionError> {
        let removed = self.conn.execute("DELETE FROM pins WHERE machine = ? AND terminal = ?", params![machine, terminal])?;
        Ok(removed > 0)
    }

    /// The state of one schedule, or None when the scheduler has not seen it yet.
    pub fn schedule_state(&self, machine: &str, workspace: &str, schedule_id: &str) -> Result<Option<ScheduleState>, SessionError> {
        let found = self
            .conn
            .query_row("SELECT machine, workspace, schedule_id, paused, last_due, last_at, last_status, last_session, last_run, last_error FROM schedule_state WHERE machine = ? AND workspace = ? AND schedule_id = ?", params![machine, workspace, schedule_id], row_to_schedule_state)
            .optional()?;
        Ok(found)
    }

    /// Every schedule state of `machine`.
    pub fn schedule_states(&self, machine: &str) -> Result<Vec<ScheduleState>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT machine, workspace, schedule_id, paused, last_due, last_at, last_status, last_session, last_run, last_error FROM schedule_state WHERE machine = ? ORDER BY workspace, schedule_id")?;
        let rows = stmt.query_map(params![machine], row_to_schedule_state)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn save_schedule_state(&mut self, state: &ScheduleState) -> Result<(), SessionError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO schedule_state (machine, workspace, schedule_id, paused, last_due, last_at, last_status, last_session, last_run, last_error) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![state.machine, state.workspace, state.schedule_id, state.paused, state.last_due, state.last_at.map(|t| t.0), state.last_status, state.last_session, state.last_run, state.last_error],
        )?;
        Ok(())
    }

    /// Forgets the states of a workspace's schedules except those in `keep`. An empty `keep` forgets them all.
    pub fn retain_schedule_states(&mut self, machine: &str, workspace: &str, keep: &[String]) -> Result<(), SessionError> {
        for state in self.schedule_states(machine)?.into_iter().filter(|s| s.workspace == workspace && !keep.contains(&s.schedule_id)) {
            self.conn.execute("DELETE FROM schedule_state WHERE machine = ? AND workspace = ? AND schedule_id = ?", params![machine, workspace, state.schedule_id])?;
        }
        Ok(())
    }

    /// Marks every session still `creating` as `failed`. A create runs on a thread of the
    /// daemon that started it, so one left from before a restart will never finish.
    pub fn fail_creating(&mut self, now: Timestamp) -> Result<Vec<Session>, SessionError> {
        let mut failed = Vec::new();
        for mut session in self.list()?.into_iter().filter(|s| s.state == State::Creating) {
            session.state = State::Failed;
            session.updated_at = now;
            self.save(&session)?;
            failed.push(session);
        }
        Ok(failed)
    }

    /// A session by id first, then one that holds its name, by name or slug, so a name
    /// that looks like another session's id still means the id.
    pub fn resolve(&self, reference: &str) -> Result<Session, SessionError> {
        match self.get(reference) {
            Err(SessionError::NotFound(_)) => {}
            other => return other,
        }
        let slug = name::slugify(reference);
        self.list()?
            .into_iter()
            .find(|s| s.state.holds_name() && (s.name == reference || s.slug == slug))
            .ok_or_else(|| SessionError::NotFound(format!("no session {reference}")))
    }

    /// The name to use for a new session: `name` when its slug is free,
    /// else `name-<suffix>` when a suffix is given and that is free.
    pub fn claim_name(&self, wanted: &str, suffix: Option<&str>) -> Result<String, SessionError> {
        name::validate(wanted).map_err(SessionError::Invalid)?;
        let wanted = wanted.trim();
        let active: Vec<Session> = self.list()?.into_iter().filter(|s| s.state.holds_name()).collect();
        let holder = |slug: &str| active.iter().find(|s| s.slug == slug).map(|s| s.name.clone());
        let Some(taken_by) = holder(&name::slugify(wanted)) else { return Ok(wanted.to_owned()) };
        let Some(suffix) = suffix else {
            return Err(SessionError::Conflict(format!("{wanted:?} matches session {taken_by:?}")));
        };
        let suffixed = name::with_suffix(wanted, suffix);
        match holder(&name::slugify(&suffixed)) {
            Some(taken_by) => Err(SessionError::Conflict(format!("{wanted:?} and {suffixed:?} match session {taken_by:?}"))),
            None => Ok(suffixed),
        }
    }
}

/// A new session id: `s-` and eight base-36 characters.
pub fn new_id() -> String {
    format!("{ID_PREFIX}{}", random_chars(ID_LENGTH))
}

/// Random lowercase letters and digits, for ids and folder names.
pub fn random_chars(len: usize) -> String {
    // 252 is the largest multiple of 36 that fits in a byte; higher bytes are rejected so no character is likelier.
    let mut out = String::with_capacity(len);
    while out.len() < len {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        for byte in bytes.into_iter().filter(|b| *b < 252).take(len - out.len()) {
            out.push(ID_ALPHABET[usize::from(byte) % ID_ALPHABET.len()] as char);
        }
    }
    out
}

/// A new record, active from `now`, with the default launch (`session.create` sets the real one).
pub fn new_session(id: String, name: String, path: String, remote: String, owned: bool, props: Map<String, Value>, now: Timestamp) -> Session {
    Session {
        id,
        machine: crate::LOCAL_MACHINE.to_owned(),
        slug: name::slugify(&name),
        name,
        repo: crate::remote::owner_repo(&remote),
        remote,
        path,
        owned,
        state: State::Active,
        launch: Launch::default(),
        props,
        tags: Vec::new(),
        created_at: now,
        updated_at: now,
        kind: Kind::Code,
        workspace: None,
        agent_session_id: None,
        in_code: false,
        token_hash: None,
    }
}

/// A random UUID (version 4), for the id an agent keeps a conversation under.
pub fn new_agent_session_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn encode_props(props: &Map<String, Value>) -> String {
    serde_json::to_string(props).expect("a JSON object serializes")
}

fn encode_tags(tags: &[String]) -> String {
    serde_json::to_string(tags).expect("tags serialize")
}

fn encode_launch(launch: &Launch) -> String {
    serde_json::to_string(launch).expect("a launch serializes")
}

fn row_to_schedule_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleState> {
    Ok(ScheduleState {
        machine: row.get(0)?,
        workspace: row.get(1)?,
        schedule_id: row.get(2)?,
        paused: row.get(3)?,
        last_due: row.get(4)?,
        last_at: row.get::<_, Option<i64>>(5)?.map(Timestamp),
        last_status: row.get(6)?,
        last_session: row.get(7)?,
        last_run: row.get(8)?,
        last_error: row.get(9)?,
    })
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    let bad = |column: usize, what: String| rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, what.into());
    let state: String = row.get(7)?;
    let props: String = row.get(8)?;
    let launch: String = row.get(11)?;
    let tags: String = row.get(13)?;
    let kind: String = row.get(14)?;
    Ok(Session {
        id: row.get(0)?,
        machine: row.get(12)?,
        name: row.get(1)?,
        slug: row.get(2)?,
        remote: row.get(3)?,
        repo: row.get(4)?,
        path: row.get(5)?,
        owned: row.get(6)?,
        state: State::parse(&state).ok_or_else(|| bad(7, format!("unknown state {state:?}")))?,
        launch: serde_json::from_str(&launch).map_err(|e| bad(11, e.to_string()))?,
        props: serde_json::from_str(&props).map_err(|e| bad(8, e.to_string()))?,
        tags: serde_json::from_str(&tags).map_err(|e| bad(13, e.to_string()))?,
        created_at: Timestamp(row.get(9)?),
        updated_at: Timestamp(row.get(10)?),
        kind: Kind::parse(&kind).ok_or_else(|| bad(14, format!("unknown kind {kind:?}")))?,
        workspace: row.get(15)?,
        agent_session_id: row.get(16)?,
        in_code: row.get(17)?,
        token_hash: row.get(18)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, name: &str, state: State, at: i64) -> Session {
        let mut s = new_session(id.into(), name.into(), format!("/r/{id}"), "git@github.com:a/b.git".into(), true, Map::new(), Timestamp(at));
        s.state = state;
        s
    }

    #[test]
    fn records_round_trip_in_creation_order() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = session("s-a", "Alpha", State::Active, 2);
        a.props.insert("x.y".into(), 1.into());
        a.tags = vec!["Bug".into(), "ui".into()];
        store.save(&a).unwrap();
        store.save(&session("s-b", "Beta", State::Recycled, 1)).unwrap();
        assert_eq!(store.get("s-a").unwrap(), a);
        assert_eq!(a.repo, "a/b");
        let ids: Vec<String> = store.list().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["s-b", "s-a"]);
        assert!(matches!(store.get("s-c"), Err(SessionError::NotFound(_))));
    }

    #[test]
    fn update_merges_props_renames_and_bumps_updated_at() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = session("s-a", "Alpha", State::Active, 1);
        a.props.insert("keep".into(), 1.into());
        a.props.insert("drop".into(), 2.into());
        a.props.insert("change".into(), 3.into());
        store.save(&a).unwrap();
        store.save(&session("s-b", "Beta", State::Active, 1)).unwrap();

        let props: Map<String, Value> = serde_json::from_value(serde_json::json!({"drop": null, "change": "x", "new": true, "absent": null})).unwrap();
        let updated = store.update("s-a", Some(" Gamma "), &props, &TagChanges::default(), Timestamp(9)).unwrap();
        assert_eq!((updated.name.as_str(), updated.slug.as_str(), updated.updated_at), ("Gamma", "gamma", Timestamp(9)));
        assert_eq!(Value::Object(updated.props.clone()), serde_json::json!({"keep": 1, "change": "x", "new": true}));
        assert_eq!(store.get("s-a").unwrap(), updated);
        assert_eq!(updated.created_at, Timestamp(1));

        let untouched = store.update("s-a", None, &Map::new(), &TagChanges::default(), Timestamp(10)).unwrap();
        assert_eq!((untouched.name.as_str(), untouched.props.len()), ("Gamma", 3));
    }

    #[test]
    fn update_rejects_unknown_ids_and_taken_or_invalid_names() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Alpha", State::Active, 1)).unwrap();
        store.save(&session("s-b", "Beta", State::Active, 1)).unwrap();
        assert!(matches!(store.update("s-zz", None, &Map::new(), &TagChanges::default(), Timestamp(2)), Err(SessionError::NotFound(_))));
        assert!(matches!(store.update("s-a", Some("beta"), &Map::new(), &TagChanges::default(), Timestamp(2)), Err(SessionError::Conflict(_))));
        assert!(matches!(store.update("s-a", Some("  "), &Map::new(), &TagChanges::default(), Timestamp(2)), Err(SessionError::Invalid(_))));
        assert_eq!(store.get("s-a").unwrap().name, "Alpha");
        store.update("s-a", Some("ALPHA"), &Map::new(), &TagChanges::default(), Timestamp(2)).expect("a session may take its own slug");
    }

    #[test]
    fn resolve_prefers_ids_then_active_names_and_slugs() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Fix menu", State::Active, 1)).unwrap();
        store.save(&session("s-b", "old one", State::Recycled, 2)).unwrap();
        assert_eq!(store.resolve("s-a").unwrap().id, "s-a");
        assert_eq!(store.resolve("fix-menu").unwrap().id, "s-a");
        assert_eq!(store.resolve("Fix menu").unwrap().id, "s-a");
        assert!(store.resolve("old one").is_err(), "names only find active sessions");
        assert_eq!(store.resolve("s-b").unwrap().id, "s-b");
    }

    #[test]
    fn names_are_unique_among_active_sessions() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Fix menu", State::Active, 1)).unwrap();
        store.save(&session("s-b", "recycled", State::Recycled, 1)).unwrap();
        assert!(matches!(store.claim_name("fix MENU", None), Err(SessionError::Conflict(_))));
        assert_eq!(store.claim_name("fix menu", Some("2")).unwrap(), "fix menu-2");
        assert_eq!(store.claim_name("recycled", None).unwrap(), "recycled");
        assert!(matches!(store.claim_name("", None), Err(SessionError::Invalid(_))));
    }

    #[test]
    fn replace_hands_a_reused_clone_to_the_new_session() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-old", "old", State::Recycled, 1)).unwrap();
        store.replace("s-old", &session("s-new", "new", State::Active, 2)).unwrap();
        let ids: Vec<String> = store.list().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["s-new"]);
    }

    #[test]
    fn ids_have_the_prefix_and_length() {
        let id = new_id();
        assert!(id.starts_with("s-") && id.len() == 10, "{id}");
    }

    #[test]
    fn a_database_on_disk_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        SessionStore::open(&path).unwrap().save(&session("s-a", "a", State::Active, 1)).unwrap();
        assert_eq!(SessionStore::open(&path).unwrap().list().unwrap().len(), 1);
    }

    #[test]
    fn a_stopped_session_keeps_its_name() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Fix menu", State::Stopped, 1)).unwrap();
        store.save(&session("s-b", "Other", State::Active, 2)).unwrap();
        assert!(State::Active.holds_name() && State::Stopped.holds_name());
        assert!(!State::Recycled.holds_name() && !State::Corrupted.holds_name());
        assert!(matches!(store.claim_name("fix MENU", None), Err(SessionError::Conflict(_))));
        assert_eq!(store.claim_name("fix menu", Some("2")).unwrap(), "fix menu-2");
        assert_eq!(store.resolve("fix-menu").unwrap().id, "s-a");
        assert!(matches!(store.update("s-b", Some("fix menu"), &Map::new(), &TagChanges::default(), Timestamp(3)), Err(SessionError::Conflict(_))));
        assert_eq!(store.get("s-a").unwrap().state, State::Stopped);
    }

    #[test]
    fn a_creating_or_failed_session_keeps_its_name() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Building", State::Creating, 1)).unwrap();
        store.save(&session("s-b", "Broken", State::Failed, 2)).unwrap();
        assert!(State::Creating.holds_name() && State::Failed.holds_name());
        assert!(matches!(store.claim_name("building", None), Err(SessionError::Conflict(_))));
        assert!(matches!(store.claim_name("BROKEN", None), Err(SessionError::Conflict(_))));
        assert_eq!(store.resolve("broken").unwrap().id, "s-b");
    }

    #[test]
    fn fail_creating_turns_only_creating_sessions_into_failed() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "a", State::Creating, 1)).unwrap();
        store.save(&session("s-b", "b", State::Active, 1)).unwrap();
        let failed = store.fail_creating(Timestamp(9)).unwrap();
        assert_eq!(failed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s-a"]);
        let a = store.get("s-a").unwrap();
        assert_eq!((a.state, a.updated_at), (State::Failed, Timestamp(9)));
        assert_eq!(store.get("s-b").unwrap().state, State::Active);
        assert!(store.fail_creating(Timestamp(10)).unwrap().is_empty());
    }

    #[test]
    fn a_version_two_database_upgrades_and_can_hold_creating_and_failed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch(MIGRATIONS[1]).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch) VALUES ('s-old', 'Old', 'old', '', '', '/w', 0, 'stopped', '{}', 5, 6, '{\"agent\":null,\"terminals\":[\"a\"]}')",
                [],
            )
            .unwrap();
            let refused = conn.execute("INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at) VALUES ('s-x', 'x', 'x', '/w', 'creating', 1, 1)", []);
            assert!(refused.is_err(), "version 2 does not know creating");
        }
        let mut store = SessionStore::open(&path).unwrap();
        let old = store.get("s-old").unwrap();
        assert_eq!((old.state, old.launch.clone()), (State::Stopped, Launch { agent: None, terminals: vec!["a".into()], commands: Default::default() }));
        store.save(&session("s-c", "c", State::Creating, 7)).unwrap();
        store.save(&session("s-f", "f", State::Failed, 8)).unwrap();
        drop(store);
        let again = SessionStore::open(&path).unwrap();
        assert_eq!(again.list().unwrap().len(), 3);
        let version: u32 = again.conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);
        assert_eq!(old.machine, "local", "rows from before the machine column are this daemon's own");
    }

    #[test]
    fn a_machine_snapshot_is_replaced_whole_renamed_and_dropped() {
        let mut store = SessionStore::open_in_memory().unwrap();
        assert_eq!(store.snapshot("box", "sessions").unwrap(), None);
        store.put_snapshot("box", "sessions", Timestamp(1), "[1]").unwrap();
        store.put_snapshot("box", "sessions", Timestamp(2), "[2]").unwrap();
        store.put_snapshot("other", "sessions", Timestamp(3), "[3]").unwrap();
        assert_eq!(store.snapshot("box", "sessions").unwrap(), Some((Timestamp(2), "[2]".to_owned())));
        store.rename_snapshots("box", "lab").unwrap();
        assert_eq!(store.snapshot("box", "sessions").unwrap(), None);
        assert_eq!(store.snapshot("lab", "sessions").unwrap(), Some((Timestamp(2), "[2]".to_owned())));
        store.drop_snapshots("lab").unwrap();
        assert_eq!(store.snapshot("lab", "sessions").unwrap(), None);
        assert!(store.snapshot("other", "sessions").unwrap().is_some());
        assert_eq!(store.snapshot_machines().unwrap(), ["other"]);
    }

    #[test]
    fn delete_forgets_one_record() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "a", State::Active, 1)).unwrap();
        store.save(&session("s-b", "b", State::Active, 2)).unwrap();
        store.delete("s-a").unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
        assert!(matches!(store.delete("s-a"), Err(SessionError::NotFound(_))));
    }

    #[test]
    fn the_launch_is_stored_with_the_record() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = session("s-a", "a", State::Active, 1);
        a.launch = Launch { agent: None, terminals: vec!["api".into(), "ui".into()], commands: Default::default() };
        store.save(&a).unwrap();
        assert_eq!(store.get("s-a").unwrap().launch, a.launch);
    }

    #[test]
    fn a_database_from_before_launch_gets_the_default_launch_and_can_hold_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at) VALUES ('s-old', 'Old', 'old', '', '', '/w', 0, 'recycled', '{\"k\":1}', 5, 6)",
                [],
            )
            .unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        let old = store.get("s-old").unwrap();
        assert_eq!((old.state, old.launch.clone(), old.created_at, old.props.len()), (State::Recycled, Launch { agent: Some("claude".into()), terminals: vec!["shell".into()], commands: Default::default() }, Timestamp(5), 1));
        let mut stopped = session("s-new", "new", State::Stopped, 7);
        stopped.launch = Launch { agent: None, terminals: vec![], commands: Default::default() };
        store.save(&stopped).unwrap();
        drop(store);
        let again = SessionStore::open(&path).unwrap();
        assert_eq!(again.get("s-new").unwrap(), stopped);
        let version: u32 = again.conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
    }

    #[test]
    fn update_adds_then_removes_tags_and_saves_nothing_when_one_is_invalid() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Alpha", State::Active, 1)).unwrap();
        let changes = TagChanges { add: vec!["Bug".into(), "ui".into()], remove: vec![] };
        assert_eq!(store.update("s-a", None, &Map::new(), &changes, Timestamp(2)).unwrap().tags, ["Bug", "ui"]);
        let changes = TagChanges { add: vec!["BUG".into()], remove: vec!["UI".into()] };
        assert_eq!(store.update("s-a", None, &Map::new(), &changes, Timestamp(3)).unwrap().tags, ["Bug"]);
        let bad = TagChanges { add: vec!["a,b".into()], remove: vec![] };
        assert!(matches!(store.update("s-a", Some("Renamed"), &Map::new(), &bad, Timestamp(4)), Err(SessionError::Invalid(_))));
        let kept = store.get("s-a").unwrap();
        assert_eq!((kept.name.as_str(), kept.tags.clone(), kept.updated_at), ("Alpha", vec!["Bug".to_string()], Timestamp(3)));
    }

    #[test]
    fn a_version_three_database_upgrades_with_no_tags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let conn = Connection::open(&path).unwrap();
            for migration in &MIGRATIONS[..3] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "user_version", 3).unwrap();
            conn.execute("INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at) VALUES ('s-old', 'Old', 'old', '/w', 'active', 1, 1)", []).unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        assert!(store.get("s-old").unwrap().tags.is_empty());
        let mut old = store.get("s-old").unwrap();
        old.tags = vec!["x".into()];
        store.save(&old).unwrap();
        assert_eq!(store.get("s-old").unwrap().tags, ["x"]);
    }

    #[test]
    fn a_version_seven_database_upgrades_with_code_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let conn = Connection::open(&path).unwrap();
            for migration in &MIGRATIONS[..7] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "user_version", 7).unwrap();
            conn.execute("INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at) VALUES ('s-old', 'Old', 'old', '/w', 'active', 1, 1)", []).unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        let old = store.get("s-old").unwrap();
        assert_eq!((old.kind, old.workspace.clone(), old.agent_session_id.clone(), old.in_code, old.token_hash.clone()), (Kind::Code, None, None, false, None));
        let mut chat = session("s-chat", "Chat", State::Active, 2);
        chat.kind = Kind::Chat;
        chat.workspace = Some("homelab".into());
        chat.agent_session_id = Some(new_agent_session_id());
        chat.in_code = true;
        chat.token_hash = Some("abc".into());
        store.save(&chat).unwrap();
        assert_eq!(store.get("s-chat").unwrap(), chat);
    }

    #[test]
    fn a_schedule_state_round_trips_and_retain_forgets_the_rest_of_one_workspace() {
        let mut store = SessionStore::open_in_memory().unwrap();
        assert_eq!(store.schedule_state("local", "home", "daily").unwrap(), None);
        let mut daily = ScheduleState::new("local", "home", "daily", 100);
        daily.last_at = Some(Timestamp(5));
        daily.last_status = Some("started".into());
        daily.last_session = Some("s-a".into());
        store.save_schedule_state(&daily).unwrap();
        let weekly = ScheduleState::new("local", "home", "weekly", 200);
        let other = ScheduleState::new("local", "gtm", "daily", 300);
        let remote = ScheduleState::new("box", "home", "daily", 400);
        for state in [&weekly, &other, &remote] {
            store.save_schedule_state(state).unwrap();
        }
        assert_eq!(store.schedule_state("local", "home", "daily").unwrap(), Some(daily.clone()));
        assert_eq!(store.schedule_states("local").unwrap().len(), 3, "another machine's row is not listed");

        store.retain_schedule_states("local", "home", &["daily".to_owned()]).unwrap();
        assert_eq!(store.schedule_state("local", "home", "weekly").unwrap(), None);
        assert_eq!(store.schedule_state("local", "home", "daily").unwrap(), Some(daily));
        assert!(store.schedule_state("local", "gtm", "daily").unwrap().is_some() && store.schedule_state("box", "home", "daily").unwrap().is_some());
        store.retain_schedule_states("local", "home", &[]).unwrap();
        assert_eq!(store.schedule_states("local").unwrap().len(), 1);
    }

    #[test]
    fn an_agent_session_id_is_a_version_four_uuid() {
        let id = new_agent_session_id();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(parts[2].starts_with('4') && matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'), "{id}");
        assert_ne!(id, new_agent_session_id());
    }

    #[test]
    fn the_token_hash_stays_out_of_json() {
        let mut s = session("s-a", "a", State::Active, 1);
        s.token_hash = Some("secret".into());
        let value = serde_json::to_value(&s).unwrap();
        assert!(value.get("token_hash").is_none());
        assert_eq!(value["kind"], "code");
    }
}
