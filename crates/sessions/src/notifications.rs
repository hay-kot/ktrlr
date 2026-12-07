//! Notification history: alerts for the person about agents, tasks, mods and the system.
//! The hub keeps one list for targets on every machine, and each row names the machine of
//! its target. Rows are never edited except to mark them read, and only the newest
//! `KEEP` stay.

use rusqlite::{Row, params, params_from_iter, types::Value as SqlValue};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{SessionError, Timestamp};
use crate::store::SessionStore;

/// How many rows the history keeps. An append past it drops the oldest.
pub const KEEP: i64 = 1000;

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<$name> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

text_enum! {
    /// What raised the notification.
    NotificationKind { Agent => "agent", Task => "task", Mod => "mod", System => "system", Inbox => "inbox" }
}

text_enum! {
    /// `needs` asks the person to act; `info` only tells.
    NotificationLevel { Info => "info", Needs => "needs" }
}

text_enum! {
    /// Why the row exists.
    NotificationEvent { NeedsYou => "needs_you", Finished => "finished", Stopped => "stopped", Raised => "raised" }
}

/// What a notification is about, on the target's machine: bare ids, no machine prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotificationTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
}

impl NotificationTarget {
    pub fn is_empty(&self) -> bool {
        self.session.is_none() && self.terminal.is_none() && self.task.is_none()
    }

    pub fn session(id: impl Into<String>) -> Self {
        NotificationTarget { session: Some(id.into()), ..Self::default() }
    }
}

/// A notification before the store gives it an id and a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewNotification {
    /// The machine of the target: `local` for the daemon's own.
    pub machine: String,
    pub kind: NotificationKind,
    pub level: NotificationLevel,
    pub event: NotificationEvent,
    pub title: String,
    pub body: Option<String>,
    pub source: Option<String>,
    pub target: NotificationTarget,
    /// The app that shows it: the one the person used last when a workflow raised it. None means every app shows it.
    pub deliver_to: Option<String>,
    /// An http(s) page the notification opens when clicked. Kept apart from `target`, which names things on a machine.
    pub target_url: Option<String>,
}

// The title, level and kind of each agent event are set here, so every caller words them the same way.
impl NewNotification {
    /// An agent stopped to ask the person something or to wait for approval.
    pub fn needs_you(machine: &str, name: &str, target: NotificationTarget) -> Self {
        Self::agent(machine, NotificationLevel::Needs, NotificationEvent::NeedsYou, format!("{name} needs you"), target)
    }

    /// An agent finished its turn.
    pub fn finished(machine: &str, name: &str, target: NotificationTarget) -> Self {
        Self::agent(machine, NotificationLevel::Info, NotificationEvent::Finished, format!("{name} finished"), target)
    }

    /// An agent's session or terminal ended.
    pub fn stopped(machine: &str, name: &str, target: NotificationTarget) -> Self {
        Self::agent(machine, NotificationLevel::Info, NotificationEvent::Stopped, format!("{name} stopped"), target)
    }

    /// An alert someone raised by hand, through `notification.raise` or a mod.
    pub fn raised(machine: &str, kind: NotificationKind, level: NotificationLevel, title: impl Into<String>, body: Option<String>, source: Option<String>, target: NotificationTarget) -> Self {
        NewNotification { machine: machine.to_owned(), kind, level, event: NotificationEvent::Raised, title: title.into(), body, source, target, deliver_to: None, target_url: None }
    }

    /// Sets the page the notification opens when clicked.
    pub fn opening(mut self, url: Option<String>) -> Self {
        self.target_url = url;
        self
    }

    /// Names the one app that shows the notification.
    pub fn delivered_to(mut self, app: Option<String>) -> Self {
        self.deliver_to = app;
        self
    }

    fn agent(machine: &str, level: NotificationLevel, event: NotificationEvent, title: String, target: NotificationTarget) -> Self {
        NewNotification { machine: machine.to_owned(), kind: NotificationKind::Agent, level, event, title, body: None, source: None, target, deliver_to: None, target_url: None }
    }
}

/// One row of the history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Notification {
    pub id: i64,
    /// The machine of the target: `local` for the daemon's own.
    pub machine: String,
    pub at: Timestamp,
    pub kind: NotificationKind,
    pub level: NotificationLevel,
    pub event: NotificationEvent,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// What raised it, such as `ktrl` or a mod's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(flatten)]
    pub target: NotificationTarget,
    /// The one app that shows it. Absent when every app does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_to: Option<String>,
    /// The page a click opens. Absent when the row has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_url: Option<String>,
    /// When the person read it. Absent while unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<Timestamp>,
}

/// Which rows a read marks.
pub enum ReadWhich<'a> {
    Ids(&'a [i64]),
    /// Every row of the machine whose target has each id that is set.
    Target { machine: &'a str, target: &'a NotificationTarget },
    All,
}

const COLUMNS: &str = "id, machine, at, kind, level, event, title, body, source, target_session, target_terminal, target_task, read_at, deliver_to, target_url";

fn column_error<E: std::fmt::Display>(column: usize, what: &str, value: E) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, format!("unknown notification {what} {value}").into())
}

fn row(row: &Row<'_>) -> rusqlite::Result<Notification> {
    let (kind, level, event): (String, String, String) = (row.get(3)?, row.get(4)?, row.get(5)?);
    Ok(Notification {
        id: row.get(0)?,
        machine: row.get(1)?,
        at: Timestamp(row.get(2)?),
        kind: NotificationKind::parse(&kind).ok_or_else(|| column_error(3, "kind", &kind))?,
        level: NotificationLevel::parse(&level).ok_or_else(|| column_error(4, "level", &level))?,
        event: NotificationEvent::parse(&event).ok_or_else(|| column_error(5, "event", &event))?,
        title: row.get(6)?,
        body: row.get(7)?,
        source: row.get(8)?,
        target: NotificationTarget { session: row.get(9)?, terminal: row.get(10)?, task: row.get(11)? },
        read_at: row.get::<_, Option<i64>>(12)?.map(Timestamp),
        deliver_to: row.get(13)?,
        target_url: row.get(14)?,
    })
}

impl SessionStore {
    /// Adds a notification and drops the rows beyond the newest `KEEP`.
    pub fn append_notification(&mut self, new: &NewNotification, now: Timestamp) -> Result<Notification, SessionError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO notifications (machine, at, kind, level, event, title, body, source, target_session, target_terminal, target_task, deliver_to, target_url) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![new.machine, now.0, new.kind.as_str(), new.level.as_str(), new.event.as_str(), new.title, new.body, new.source, new.target.session, new.target.terminal, new.target.task, new.deliver_to, new.target_url],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute("DELETE FROM notifications WHERE id NOT IN (SELECT id FROM notifications ORDER BY id DESC LIMIT ?)", [KEEP])?;
        let stored = tx.query_row(&format!("SELECT {COLUMNS} FROM notifications WHERE id = ?"), [id], row)?;
        tx.commit()?;
        Ok(stored)
    }

    /// Up to `limit` rows, newest first, with an id below `before` when it is set.
    pub fn notifications(&self, before: Option<i64>, limit: usize, unread_only: bool, kind: Option<NotificationKind>, machine: Option<&str>) -> Result<Vec<Notification>, SessionError> {
        let mut sql = format!("SELECT {COLUMNS} FROM notifications WHERE 1 = 1");
        let mut values: Vec<SqlValue> = Vec::new();
        if let Some(before) = before {
            sql.push_str(" AND id < ?");
            values.push(before.into());
        }
        if unread_only {
            sql.push_str(" AND read_at IS NULL");
        }
        if let Some(kind) = kind {
            sql.push_str(" AND kind = ?");
            values.push(kind.as_str().to_owned().into());
        }
        if let Some(machine) = machine {
            sql.push_str(" AND machine = ?");
            values.push(machine.to_owned().into());
        }
        sql.push_str(" ORDER BY id DESC LIMIT ?");
        values.push(i64::try_from(limit).unwrap_or(i64::MAX).into());
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// How many rows nobody has read.
    pub fn unread_notifications(&self) -> Result<u64, SessionError> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM notifications WHERE read_at IS NULL", [], |r| r.get(0))?;
        Ok(count as u64)
    }

    /// Marks the unread rows that match as read at `now`. Answers the rows it changed, oldest first.
    pub fn mark_notifications_read(&mut self, which: ReadWhich<'_>, now: Timestamp) -> Result<Vec<Notification>, SessionError> {
        let mut filter = String::from("read_at IS NULL");
        let mut values: Vec<SqlValue> = Vec::new();
        match which {
            ReadWhich::All => {}
            ReadWhich::Ids(ids) => {
                if ids.is_empty() {
                    return Ok(Vec::new());
                }
                filter.push_str(&format!(" AND id IN ({})", vec!["?"; ids.len()].join(", ")));
                values.extend(ids.iter().map(|id| SqlValue::from(*id)));
            }
            ReadWhich::Target { machine, target } => {
                filter.push_str(" AND machine = ?");
                values.push(machine.to_owned().into());
                for (column, id) in [("target_session", &target.session), ("target_terminal", &target.terminal), ("target_task", &target.task)] {
                    if let Some(id) = id {
                        filter.push_str(&format!(" AND {column} = ?"));
                        values.push(id.clone().into());
                    }
                }
            }
        }
        let tx = self.conn.transaction()?;
        let changed = {
            let mut stmt = tx.prepare(&format!("SELECT {COLUMNS} FROM notifications WHERE {filter} ORDER BY id ASC"))?;
            let rows = stmt.query_map(params_from_iter(values.iter()), row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        tx.execute(&format!("UPDATE notifications SET read_at = ? WHERE {filter}"), params_from_iter(std::iter::once(SqlValue::from(now.0)).chain(values)))?;
        tx.commit()?;
        Ok(changed.into_iter().map(|n| Notification { read_at: Some(now), ..n }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> SessionStore {
        SessionStore::open_in_memory().unwrap()
    }

    fn raised(machine: &str, title: &str, target: NotificationTarget) -> NewNotification {
        NewNotification::raised(machine, NotificationKind::System, NotificationLevel::Info, title, None, None, target)
    }

    fn ids(rows: &[Notification]) -> Vec<i64> {
        rows.iter().map(|n| n.id).collect()
    }

    #[test]
    fn an_append_answers_the_stored_row() {
        let mut store = store();
        let new = NewNotification::needs_you("box", "fix-menu", NotificationTarget { session: Some("s-1".into()), terminal: Some("t7".into()), task: None });
        let row = store.append_notification(&new, Timestamp(5)).unwrap();
        assert_eq!((row.id, row.machine.as_str(), row.at, row.read_at), (1, "box", Timestamp(5), None));
        assert_eq!((row.kind, row.level, row.event), (NotificationKind::Agent, NotificationLevel::Needs, NotificationEvent::NeedsYou));
        assert_eq!((row.title.as_str(), row.target.session.as_deref(), row.target.terminal.as_deref(), row.target.task.as_deref()), ("fix-menu needs you", Some("s-1"), Some("t7"), None));
        assert_eq!(store.notifications(None, 10, false, None, None).unwrap(), [row]);
    }

    #[test]
    fn deliver_to_round_trips_and_rows_before_it_keep_their_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut store = SessionStore::open(&path).unwrap();
            store.conn.execute_batch("ALTER TABLE sessions DROP COLUMN source_item; ALTER TABLE notifications DROP COLUMN deliver_to; ALTER TABLE notifications DROP COLUMN target_url; INSERT INTO notifications (machine, at, kind, level, event, title) VALUES ('local', 1, 'inbox', 'info', 'raised', 'old');").unwrap();
            store.conn.pragma_update(None, "user_version", crate::store::migration_index("ADD COLUMN deliver_to") as u32).unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        let mut new = raised("local", "new", NotificationTarget::default());
        new.deliver_to = Some("app-bbbb".into());
        let stored = store.append_notification(&new, Timestamp(2)).unwrap();
        assert_eq!(stored.deliver_to.as_deref(), Some("app-bbbb"));
        let rows = store.notifications(None, 10, false, None, None).unwrap();
        assert_eq!(rows.iter().map(|n| (n.title.as_str(), n.deliver_to.as_deref())).collect::<Vec<_>>(), [("new", Some("app-bbbb")), ("old", None)]);
        assert!(serde_json::to_value(&rows[1]).unwrap().get("deliver_to").is_none());
    }

    #[test]
    fn target_url_round_trips_and_rows_before_it_keep_their_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut store = SessionStore::open(&path).unwrap();
            store.conn.execute_batch("ALTER TABLE sessions DROP COLUMN source_item; ALTER TABLE notifications DROP COLUMN target_url; INSERT INTO notifications (machine, at, kind, level, event, title) VALUES ('local', 1, 'inbox', 'info', 'raised', 'old');").unwrap();
            store.conn.pragma_update(None, "user_version", crate::store::migration_index("ADD COLUMN target_url") as u32).unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        let new = raised("local", "new", NotificationTarget::default()).opening(Some("https://example.com/pr/1".into()));
        let stored = store.append_notification(&new, Timestamp(2)).unwrap();
        assert_eq!(stored.target_url.as_deref(), Some("https://example.com/pr/1"));
        let rows = store.notifications(None, 10, false, None, None).unwrap();
        assert_eq!(rows.iter().map(|n| (n.title.as_str(), n.target_url.as_deref())).collect::<Vec<_>>(), [("new", Some("https://example.com/pr/1")), ("old", None)]);
        assert!(serde_json::to_value(&rows[1]).unwrap().get("target_url").is_none());
    }

    #[test]
    fn the_agent_constructors_set_kind_level_and_title_in_one_place() {
        let target = NotificationTarget::session("s-1");
        let finished = NewNotification::finished("local", "a", target.clone());
        let stopped = NewNotification::stopped("local", "a", target.clone());
        assert_eq!((finished.level, finished.event, finished.title.as_str()), (NotificationLevel::Info, NotificationEvent::Finished, "a finished"));
        assert_eq!((stopped.level, stopped.event, stopped.title.as_str()), (NotificationLevel::Info, NotificationEvent::Stopped, "a stopped"));
        assert_eq!((finished.kind, stopped.kind), (NotificationKind::Agent, NotificationKind::Agent));
    }

    #[test]
    fn the_history_keeps_the_newest_rows_and_ids_never_repeat() {
        let mut store = store();
        for n in 0..KEEP + 5 {
            store.append_notification(&raised("local", &format!("n{n}"), NotificationTarget::default()), Timestamp(n)).unwrap();
        }
        let all = store.notifications(None, 5000, false, None, None).unwrap();
        assert_eq!(all.len() as i64, KEEP);
        assert_eq!((all[0].id, all.last().unwrap().id), (KEEP + 5, 6), "the five oldest went");
        let next = store.append_notification(&raised("local", "next", NotificationTarget::default()), Timestamp(0)).unwrap();
        assert_eq!(next.id, KEEP + 6);
    }

    #[test]
    fn the_id_cursor_pages_newest_first_and_filters_combine() {
        let mut store = store();
        for n in 1..=5 {
            let machine = if n % 2 == 0 { "box" } else { "local" };
            store.append_notification(&raised(machine, "t", NotificationTarget::default()), Timestamp(n)).unwrap();
        }
        let first = store.notifications(None, 2, false, None, None).unwrap();
        assert_eq!(ids(&first), [5, 4]);
        let second = store.notifications(Some(4), 2, false, None, None).unwrap();
        assert_eq!(ids(&second), [3, 2]);
        assert_eq!(ids(&store.notifications(Some(2), 2, false, None, None).unwrap()), [1]);
        assert_eq!(ids(&store.notifications(None, 10, false, None, Some("box")).unwrap()), [4, 2]);
        let agent = NewNotification::finished("local", "a", NotificationTarget::default());
        store.append_notification(&agent, Timestamp(6)).unwrap();
        assert_eq!(ids(&store.notifications(None, 10, false, Some(NotificationKind::Agent), None).unwrap()), [6]);
    }

    #[test]
    fn a_read_by_ids_target_or_all_marks_only_unread_matches() {
        let mut store = store();
        let on = |machine: &str, session: &str| raised(machine, "t", NotificationTarget::session(session));
        for new in [on("local", "s-1"), on("local", "s-1"), on("box", "s-1"), on("local", "s-2")] {
            store.append_notification(&new, Timestamp(1)).unwrap();
        }
        assert_eq!(store.unread_notifications().unwrap(), 4);
        let read = store.mark_notifications_read(ReadWhich::Ids(&[1, 99]), Timestamp(9)).unwrap();
        assert_eq!((ids(&read), read[0].read_at), ([1].to_vec(), Some(Timestamp(9))));
        assert!(store.mark_notifications_read(ReadWhich::Ids(&[1]), Timestamp(10)).unwrap().is_empty(), "a read row is not read again");
        assert!(store.mark_notifications_read(ReadWhich::Ids(&[]), Timestamp(10)).unwrap().is_empty());
        let target = NotificationTarget::session("s-1");
        let read = store.mark_notifications_read(ReadWhich::Target { machine: "local", target: &target }, Timestamp(11)).unwrap();
        assert_eq!(ids(&read), [2], "box's s-1 and local's s-2 stay unread");
        assert_eq!(store.unread_notifications().unwrap(), 2);
        assert_eq!(ids(&store.notifications(None, 10, true, None, None).unwrap()), [4, 3]);
        let read = store.mark_notifications_read(ReadWhich::All, Timestamp(12)).unwrap();
        assert_eq!(ids(&read), [3, 4]);
        assert_eq!(store.unread_notifications().unwrap(), 0);
        assert_eq!(store.notifications(None, 10, false, None, None).unwrap().iter().filter(|n| n.id == 1).map(|n| n.read_at).next(), Some(Some(Timestamp(9))), "a read keeps its first time");
    }

    #[test]
    fn an_inbox_row_is_stored_and_listed_by_kind_and_older_rows_survive_the_table_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut store = SessionStore::open(&path).unwrap();
            store.append_notification(&raised("local", "old", NotificationTarget::default()), Timestamp(1)).unwrap();
            // Put the database back before the rebuild: the old table has the narrow CHECK.
            store.conn.execute_batch("ALTER TABLE sessions DROP COLUMN source_item; DROP TABLE notifications; CREATE TABLE notifications (id INTEGER PRIMARY KEY AUTOINCREMENT, machine TEXT NOT NULL DEFAULT 'local', at INTEGER NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('agent','task','mod','system')), level TEXT NOT NULL CHECK (level IN ('info','needs')), event TEXT NOT NULL CHECK (event IN ('needs_you','finished','stopped','raised')), title TEXT NOT NULL, body TEXT, source TEXT, target_session TEXT, target_terminal TEXT, target_task TEXT, read_at INTEGER); INSERT INTO notifications (machine, at, kind, level, event, title) VALUES ('local', 1, 'system', 'info', 'raised', 'old');").unwrap();
            store.conn.pragma_update(None, "user_version", crate::store::migration_index("'mod','system','inbox')") as u32).unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        let inbox = NewNotification::raised("local", NotificationKind::Inbox, NotificationLevel::Info, "new", None, Some("Work".into()), NotificationTarget::default());
        let row = store.append_notification(&inbox, Timestamp(2)).unwrap();
        assert_eq!((row.id, row.kind), (2, NotificationKind::Inbox));
        assert_eq!(ids(&store.notifications(None, 10, false, Some(NotificationKind::Inbox), None).unwrap()), [2]);
        assert_eq!(ids(&store.notifications(None, 10, false, None, None).unwrap()), [2, 1]);
    }
}
