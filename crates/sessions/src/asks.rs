//! The asks of this machine's sessions. The daemon owns what the JSON columns hold.

use rusqlite::{OptionalExtension, Row, params, params_from_iter, types::Value as SqlValue};

use crate::model::{SessionError, Timestamp};
use crate::store::SessionStore;

/// The `status` of an ask that still waits. Every other value is a settled one.
pub const PENDING: &str = "pending";

/// How far the answer to an ask is on its way to an agent that has not read it. An ask that owes its agent nothing has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// The agent is to get it once it is free.
    Owed,
    /// A daemon began to send it. One that ended meanwhile does not know whether the agent has it.
    Sending,
    Sent,
    /// The agent read it itself before it was sent.
    Read,
}

impl Delivery {
    fn as_str(self) -> &'static str {
        match self {
            Delivery::Owed => "owed",
            Delivery::Sending => "sending",
            Delivery::Sent => "sent",
            Delivery::Read => "read",
        }
    }

    fn read(word: &str) -> Option<Self> {
        [Delivery::Owed, Delivery::Sending, Delivery::Sent, Delivery::Read].into_iter().find(|delivery| delivery.as_str() == word)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskRow {
    pub id: String,
    pub machine: String,
    pub session: Option<String>,
    pub agent: Option<String>,
    pub terminal: Option<String>,
    pub questions: String,
    pub status: String,
    pub answers: String,
    pub settled_by: Option<String>,
    pub note: Option<String>,
    pub created_at: Timestamp,
    pub expires_at: Option<Timestamp>,
    pub settled_at: Option<Timestamp>,
    pub details: String,
    pub nonblocking: bool,
    pub delivery: Option<Delivery>,
}

/// Which asks to read. A field that is not set filters nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct AskFilter<'a> {
    pub pending: bool,
    pub session: Option<&'a str>,
    pub agent: Option<&'a str>,
}

const COLUMNS: &str = "id, machine, session, agent, terminal, questions, status, answers, settled_by, note, created_at, expires_at, settled_at, details, nonblocking, delivery";

fn row(row: &Row<'_>) -> rusqlite::Result<AskRow> {
    Ok(AskRow {
        id: row.get(0)?,
        machine: row.get(1)?,
        session: row.get(2)?,
        agent: row.get(3)?,
        terminal: row.get(4)?,
        questions: row.get(5)?,
        status: row.get(6)?,
        answers: row.get(7)?,
        settled_by: row.get(8)?,
        note: row.get(9)?,
        created_at: Timestamp(row.get(10)?),
        expires_at: row.get::<_, Option<i64>>(11)?.map(Timestamp),
        settled_at: row.get::<_, Option<i64>>(12)?.map(Timestamp),
        details: row.get(13)?,
        nonblocking: row.get(14)?,
        delivery: row.get::<_, Option<String>>(15)?.as_deref().and_then(Delivery::read),
    })
}

impl SessionStore {
    pub fn put_ask(&mut self, ask: &AskRow) -> Result<(), SessionError> {
        self.conn.execute(
            &format!("INSERT INTO asks ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![
                ask.id,
                ask.machine,
                ask.session,
                ask.agent,
                ask.terminal,
                ask.questions,
                ask.status,
                ask.answers,
                ask.settled_by,
                ask.note,
                ask.created_at.0,
                ask.expires_at.map(|at| at.0),
                ask.settled_at.map(|at| at.0),
                ask.details,
                ask.nonblocking,
                ask.delivery.map(Delivery::as_str),
            ],
        )?;
        Ok(())
    }

    pub fn ask(&self, id: &str) -> Result<Option<AskRow>, SessionError> {
        Ok(self.conn.query_row(&format!("SELECT {COLUMNS} FROM asks WHERE id = ?"), [id], row).optional()?)
    }

    /// Oldest first.
    pub fn asks(&self, filter: AskFilter<'_>) -> Result<Vec<AskRow>, SessionError> {
        let mut sql = format!("SELECT {COLUMNS} FROM asks WHERE 1 = 1");
        let mut values: Vec<SqlValue> = Vec::new();
        if filter.pending {
            sql.push_str(" AND status = ?");
            values.push(PENDING.to_owned().into());
        }
        if let Some(session) = filter.session {
            sql.push_str(" AND session = ?");
            values.push(session.to_owned().into());
        }
        if let Some(agent) = filter.agent {
            sql.push_str(" AND agent = ?");
            values.push(agent.to_owned().into());
        }
        sql.push_str(" ORDER BY created_at, id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Notes that the agent waits on its ask after all. False when it did already, or when the ask has settled.
    pub fn block_on_ask(&mut self, id: &str) -> Result<bool, SessionError> {
        let changed = self.conn.execute("UPDATE asks SET nonblocking = 0 WHERE id = ? AND status = ? AND nonblocking = 1", [id, PENDING])?;
        Ok(changed == 1)
    }

    /// Writes how an ask ended. False when no ask of that id still waits: the first end stays.
    pub fn settle_ask(&mut self, ask: &AskRow) -> Result<bool, SessionError> {
        let changed = self.conn.execute(
            "UPDATE asks SET status = ?, answers = ?, settled_by = ?, note = ?, settled_at = ?, delivery = ? WHERE id = ? AND status = ?",
            params![ask.status, ask.answers, ask.settled_by, ask.note, ask.settled_at.map(|at| at.0), ask.delivery.map(Delivery::as_str), ask.id, PENDING],
        )?;
        Ok(changed == 1)
    }

    /// The settled asks whose agent does not have the answer yet, as far as is known, in the order they settled.
    pub fn undelivered_asks(&self) -> Result<Vec<AskRow>, SessionError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {COLUMNS} FROM asks WHERE delivery IN (?, ?) ORDER BY settled_at, id"))?;
        let rows = stmt.query_map([Delivery::Owed.as_str(), Delivery::Sending.as_str()], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Moves the answer to ask `id` on from `from`. False when it was not there any more.
    pub fn move_delivery(&mut self, id: &str, from: Delivery, to: Delivery) -> Result<bool, SessionError> {
        let changed = self.conn.execute("UPDATE asks SET delivery = ? WHERE id = ? AND delivery = ?", params![to.as_str(), id, from.as_str()])?;
        Ok(changed == 1)
    }

    /// When the next waiting ask expires.
    pub fn next_ask_expiry(&self) -> Result<Option<Timestamp>, SessionError> {
        let next: Option<i64> = self.conn.query_row("SELECT MIN(expires_at) FROM asks WHERE status = ?", [PENDING], |row| row.get(0))?;
        Ok(next.map(Timestamp))
    }

    /// The waiting asks that expire at `now` or earlier.
    pub fn due_asks(&self, now: Timestamp) -> Result<Vec<String>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT id FROM asks WHERE status = ? AND expires_at <= ? ORDER BY expires_at, id")?;
        let rows = stmt.query_map(params![PENDING, now.0], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Drops the asks that settled before `cutoff` and answers their ids.
    pub fn prune_asks(&mut self, cutoff: Timestamp) -> Result<Vec<String>, SessionError> {
        let mut statement = self.conn.prepare("DELETE FROM asks WHERE settled_at < ? RETURNING id")?;
        Ok(statement.query_map([cutoff.0], |row| row.get(0))?.collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MIGRATIONS;

    fn ask(id: &str, created_at: i64) -> AskRow {
        AskRow {
            id: id.into(),
            machine: "local".into(),
            session: Some("s-1".into()),
            agent: Some("claude".into()),
            terminal: None,
            questions: "[]".into(),
            status: PENDING.into(),
            answers: "[]".into(),
            settled_by: None,
            note: None,
            created_at: Timestamp(created_at),
            expires_at: None,
            settled_at: None,
            details: "{}".into(),
            nonblocking: false,
            delivery: None,
        }
    }

    fn ids(asks: &[AskRow]) -> Vec<&str> {
        asks.iter().map(|ask| ask.id.as_str()).collect()
    }

    #[test]
    fn the_first_end_of_an_ask_stays() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.put_ask(&ask("ask-1", 1)).unwrap();
        let answered = AskRow { status: "answered".into(), answers: "[1]".into(), settled_at: Some(Timestamp(5)), ..ask("ask-1", 1) };
        assert!(store.settle_ask(&answered).unwrap());
        assert!(!store.settle_ask(&AskRow { status: "cancelled".into(), ..answered.clone() }).unwrap());
        assert_eq!(store.ask("ask-1").unwrap(), Some(answered));
    }

    #[test]
    fn a_list_filters_and_comes_oldest_first_and_only_waiting_asks_fall_due() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.put_ask(&AskRow { expires_at: Some(Timestamp(30)), ..ask("ask-b", 2) }).unwrap();
        store.put_ask(&AskRow { expires_at: Some(Timestamp(20)), agent: None, ..ask("ask-a", 1) }).unwrap();
        store.put_ask(&AskRow { expires_at: Some(Timestamp(10)), status: "expired".into(), ..ask("ask-c", 3) }).unwrap();
        assert_eq!(ids(&store.asks(AskFilter::default()).unwrap()), ["ask-a", "ask-b", "ask-c"]);
        assert_eq!(ids(&store.asks(AskFilter { pending: true, agent: Some("claude"), ..AskFilter::default() }).unwrap()), ["ask-b"]);
        assert_eq!(store.next_ask_expiry().unwrap(), Some(Timestamp(20)));
        assert_eq!(store.due_asks(Timestamp(20)).unwrap(), ["ask-a"]);
    }

    #[test]
    fn only_an_ask_that_settled_before_the_cutoff_is_dropped() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let settled = |id: &str, at: i64| AskRow { status: "answered".into(), settled_at: Some(Timestamp(at)), ..ask(id, 1) };
        for row in [settled("ask-old", 50), settled("ask-recent", 150), ask("ask-waits", 1)] {
            store.put_ask(&row).unwrap();
        }
        store.prune_asks(Timestamp(100)).unwrap();
        assert_eq!(ids(&store.asks(AskFilter::default()).unwrap()), ["ask-recent", "ask-waits"]);
    }

    #[test]
    fn an_answer_is_owed_from_its_end_on_and_each_step_is_taken_once() {
        let mut store = SessionStore::open_in_memory().unwrap();
        for (id, at) in [("ask-late", 9), ("ask-early", 4)] {
            let asked = AskRow { nonblocking: true, ..ask(id, 1) };
            store.put_ask(&asked).unwrap();
            store.settle_ask(&AskRow { status: "answered".into(), settled_at: Some(Timestamp(at)), delivery: Some(Delivery::Owed), ..asked }).unwrap();
        }
        assert_eq!(ids(&store.undelivered_asks().unwrap()), ["ask-early", "ask-late"]);
        assert!(store.move_delivery("ask-early", Delivery::Owed, Delivery::Sending).unwrap());
        assert!(!store.move_delivery("ask-early", Delivery::Owed, Delivery::Read).unwrap(), "it is on its way already");
        assert_eq!(store.undelivered_asks().unwrap()[0].delivery, Some(Delivery::Sending), "a daemon that starts again finds it");
        store.move_delivery("ask-early", Delivery::Sending, Delivery::Sent).unwrap();
        store.move_delivery("ask-late", Delivery::Owed, Delivery::Read).unwrap();
        assert!(store.undelivered_asks().unwrap().is_empty());
    }

    #[test]
    fn an_ask_from_before_late_answers_waited_and_owes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let before = MIGRATIONS.iter().position(|sql| sql.contains("ADD COLUMN nonblocking")).unwrap();
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            for migration in &MIGRATIONS[..before] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "user_version", before as u32).unwrap();
            conn.execute("INSERT INTO asks (id, machine, questions, status, answers, created_at, details) VALUES ('ask-old', 'local', '[]', 'pending', '[]', 1, '{}')", []).unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        let old = store.ask("ask-old").unwrap().unwrap();
        assert_eq!((old.nonblocking, old.delivery), (false, None));
        assert!(store.undelivered_asks().unwrap().is_empty());
    }

    /// A database from before the asks table gets it and keeps its rows.
    #[test]
    fn a_database_from_before_asks_gets_the_table_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let before = MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE asks")).unwrap();
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            for migration in &MIGRATIONS[..before] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "user_version", before as u32).unwrap();
            conn.execute("INSERT INTO notifications (machine, at, kind, level, event, title, source, wait) VALUES ('local', 1, 'agent', 'needs', 'raised', 'old', 'ask', 'ask-old')", []).unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(store.waits_of("local", "ask").unwrap(), [(1, "ask-old".to_owned(), true)]);
        store.put_ask(&ask("ask-new", 2)).unwrap();
        assert_eq!(ids(&store.asks(AskFilter::default()).unwrap()), ["ask-new"]);
    }
}
