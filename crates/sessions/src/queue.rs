//! The prompts a person queued for an agent that was busy. They wait here, on the session's machine, until the agent's turn
//! ends and the daemon writes the first one to it. The agent's own transcript has none of them, so a restart of the daemon
//! must not lose them.

use rusqlite::{OptionalExtension, Row, params};

use crate::model::{SessionError, Timestamp};
use crate::store::SessionStore;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueState {
    /// Held until the agent is idle.
    Waiting,
    /// The daemon took it to write it to the agent.
    Written,
}

impl QueueState {
    fn as_str(self) -> &'static str {
        match self {
            QueueState::Waiting => "waiting",
            QueueState::Written => "written",
        }
    }
}

/// One queued prompt of an agent's conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPrompt {
    /// Minted by the client, so a retried call finds the row it made.
    pub id: String,
    pub machine: String,
    pub session: String,
    pub agent: String,
    /// Orders the rows of one conversation, oldest first.
    pub seq: i64,
    pub text: String,
    /// Files that go with the prompt, as absolute paths on the session's machine.
    pub attachments: Vec<String>,
    pub created_at: Timestamp,
    pub state: QueueState,
}

const COLUMNS: &str = "id, machine, session, agent, seq, text, attachments, created_at, state";

fn row(row: &Row<'_>) -> rusqlite::Result<QueuedPrompt> {
    let bad = |column: usize, what: String| rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, what.into());
    let attachments: String = row.get(6)?;
    let state: String = row.get(8)?;
    Ok(QueuedPrompt {
        id: row.get(0)?,
        machine: row.get(1)?,
        session: row.get(2)?,
        agent: row.get(3)?,
        seq: row.get(4)?,
        text: row.get(5)?,
        attachments: serde_json::from_str(&attachments).map_err(|e| bad(6, e.to_string()))?,
        created_at: Timestamp(row.get(7)?),
        state: match state.as_str() {
            "waiting" => QueueState::Waiting,
            "written" => QueueState::Written,
            other => return Err(bad(8, format!("unknown queue state {other:?}"))),
        },
    })
}

impl SessionStore {
    /// Adds a waiting prompt at the end of the conversation's queue. An id that is already there answers the row it has,
    /// unchanged. The same id for another conversation fails with Conflict.
    pub fn queue_add(&mut self, new: &QueuedPrompt) -> Result<QueuedPrompt, SessionError> {
        let tx = self.conn.transaction()?;
        if let Some(held) = tx.query_row(&format!("SELECT {COLUMNS} FROM conversation_inbox WHERE id = ?"), params![new.id], row).optional()? {
            if (held.machine.as_str(), held.session.as_str(), held.agent.as_str()) != (new.machine.as_str(), new.session.as_str(), new.agent.as_str()) {
                return Err(SessionError::Conflict(format!("queue id {} belongs to another conversation", new.id)));
            }
            return Ok(held);
        }
        let seq: i64 = tx.query_row("SELECT coalesce(max(seq), 0) + 1 FROM conversation_inbox WHERE session = ? AND agent = ?", params![new.session, new.agent], |r| r.get(0))?;
        let attachments = serde_json::to_string(&new.attachments).expect("paths serialize");
        tx.execute(
            &format!("INSERT INTO conversation_inbox ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![new.id, new.machine, new.session, new.agent, seq, new.text, attachments, new.created_at.0, QueueState::Waiting.as_str()],
        )?;
        tx.commit()?;
        Ok(QueuedPrompt { seq, state: QueueState::Waiting, ..new.clone() })
    }

    /// The conversation's rows, oldest first.
    pub fn queue(&self, session: &str, agent: &str) -> Result<Vec<QueuedPrompt>, SessionError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {COLUMNS} FROM conversation_inbox WHERE session = ? AND agent = ? ORDER BY seq"))?;
        let rows = stmt.query_map(params![session, agent], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The conversations that have a waiting prompt, as (session, agent).
    pub fn queue_conversations(&self) -> Result<Vec<(String, String)>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT session, agent FROM conversation_inbox WHERE state = 'waiting' ORDER BY session, agent")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Marks the first waiting prompt of the conversation as written and answers it. None when none waits.
    pub fn queue_take_head(&mut self, session: &str, agent: &str) -> Result<Option<QueuedPrompt>, SessionError> {
        let tx = self.conn.transaction()?;
        let head =
            tx.query_row(&format!("SELECT {COLUMNS} FROM conversation_inbox WHERE session = ? AND agent = ? AND state = 'waiting' ORDER BY seq LIMIT 1"), params![session, agent], row).optional()?;
        let Some(head) = head else { return Ok(None) };
        tx.execute("UPDATE conversation_inbox SET state = 'written' WHERE id = ?", params![head.id])?;
        tx.commit()?;
        Ok(Some(QueuedPrompt { state: QueueState::Written, ..head }))
    }

    /// Marks waiting prompt `id` of the conversation as written and answers it, whatever its place in the queue.
    /// NotFound when the conversation has no waiting prompt of that id.
    pub fn queue_take(&mut self, session: &str, agent: &str, id: &str) -> Result<QueuedPrompt, SessionError> {
        let tx = self.conn.transaction()?;
        let found = tx.query_row(&format!("SELECT {COLUMNS} FROM conversation_inbox WHERE id = ? AND session = ? AND agent = ? AND state = 'waiting'"), params![id, session, agent], row).optional()?;
        let Some(found) = found else { return Err(not_queued(id)) };
        tx.execute("UPDATE conversation_inbox SET state = 'written' WHERE id = ?", params![id])?;
        tx.commit()?;
        Ok(QueuedPrompt { state: QueueState::Written, ..found })
    }

    /// Gives the waiting prompts the order `ids` list. It must name exactly the waiting prompts, each once: Invalid otherwise.
    /// The rows keep the set of `seq` numbers they had, so they stay after the prompts already written.
    pub fn queue_reorder(&mut self, session: &str, agent: &str, ids: &[String]) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        let waiting: Vec<(String, i64)> = {
            let mut stmt = tx.prepare("SELECT id, seq FROM conversation_inbox WHERE session = ? AND agent = ? AND state = 'waiting' ORDER BY seq")?;
            let rows = stmt.query_map(params![session, agent], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut held: Vec<&str> = waiting.iter().map(|(id, _)| id.as_str()).collect();
        let mut wanted: Vec<&str> = ids.iter().map(String::as_str).collect();
        held.sort_unstable();
        wanted.sort_unstable();
        if held != wanted {
            return Err(SessionError::Invalid(format!("ids must name exactly the {} waiting prompts, each once", waiting.len())));
        }
        for (id, (_, seq)) in ids.iter().zip(&waiting) {
            tx.execute("UPDATE conversation_inbox SET seq = ? WHERE id = ?", params![seq, id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes waiting prompt `id` of the conversation and answers it. NotFound when it is not waiting there.
    pub fn queue_remove(&mut self, session: &str, agent: &str, id: &str) -> Result<QueuedPrompt, SessionError> {
        let tx = self.conn.transaction()?;
        let found = tx.query_row(&format!("SELECT {COLUMNS} FROM conversation_inbox WHERE id = ? AND session = ? AND agent = ? AND state = 'waiting'"), params![id, session, agent], row).optional()?;
        let Some(found) = found else { return Err(not_queued(id)) };
        tx.execute("DELETE FROM conversation_inbox WHERE id = ?", params![id])?;
        tx.commit()?;
        Ok(found)
    }

    /// Puts a prompt taken for writing back among the waiting ones, where its `seq` keeps its place: the write never began.
    pub fn queue_release(&mut self, id: &str) -> Result<(), SessionError> {
        self.conn.execute("UPDATE conversation_inbox SET state = 'waiting' WHERE id = ?", params![id])?;
        Ok(())
    }

    /// Deletes row `id` in any state: the prompt reached the agent or went to the person as not sent.
    pub fn queue_finish(&mut self, id: &str) -> Result<(), SessionError> {
        self.conn.execute("DELETE FROM conversation_inbox WHERE id = ?", params![id])?;
        Ok(())
    }

    /// Deletes every row of the session's agent `agent`, or of every agent of the session when it is None.
    pub fn queue_forget(&mut self, session: &str, agent: Option<&str>) -> Result<(), SessionError> {
        match agent {
            Some(agent) => self.conn.execute("DELETE FROM conversation_inbox WHERE session = ? AND agent = ?", params![session, agent])?,
            None => self.conn.execute("DELETE FROM conversation_inbox WHERE session = ?", params![session])?,
        };
        Ok(())
    }

    /// Deletes the rows a daemon marked written before it ended. The agent's host replays what the daemon wrote, so
    /// writing them again would send them twice.
    pub fn queue_drop_written(&mut self) -> Result<usize, SessionError> {
        Ok(self.conn.execute("DELETE FROM conversation_inbox WHERE state = 'written'", [])?)
    }
}

fn not_queued(id: &str) -> SessionError {
    SessionError::NotFound(format!("the conversation has no waiting queued prompt {id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(id: &str, session: &str, agent: &str, text: &str) -> QueuedPrompt {
        QueuedPrompt {
            id: id.into(),
            machine: "local".into(),
            session: session.into(),
            agent: agent.into(),
            seq: 0,
            text: text.into(),
            attachments: vec!["/tmp/a.png".into()],
            created_at: Timestamp(7),
            state: QueueState::Waiting,
        }
    }

    fn ids(store: &SessionStore, session: &str, agent: &str) -> Vec<String> {
        store.queue(session, agent).unwrap().into_iter().map(|p| p.id).collect()
    }

    #[test]
    fn rows_join_the_end_of_their_own_conversations_queue_and_keep_their_fields() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let first = store.queue_add(&prompt("q1", "s-a", "claude", "one")).unwrap();
        let second = store.queue_add(&prompt("q2", "s-a", "claude", "two")).unwrap();
        let other = store.queue_add(&prompt("q3", "s-a", "pi", "three")).unwrap();
        assert_eq!((first.seq, second.seq, other.seq), (1, 2, 1), "each conversation counts for itself");
        assert_eq!(store.queue("s-a", "claude").unwrap(), [first, second]);
        assert_eq!((other.attachments, other.machine.as_str(), other.created_at, other.state), (vec!["/tmp/a.png".to_owned()], "local", Timestamp(7), QueueState::Waiting));
    }

    #[test]
    fn an_id_added_twice_gives_the_first_row_and_an_id_of_another_conversation_fails() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let first = store.queue_add(&prompt("q1", "s-a", "claude", "one")).unwrap();
        let again = store.queue_add(&prompt("q1", "s-a", "claude", "changed")).unwrap();
        assert_eq!(again, first, "the retry answers the stored row");
        assert_eq!(store.queue("s-a", "claude").unwrap().len(), 1);
        assert!(matches!(store.queue_add(&prompt("q1", "s-b", "claude", "one")), Err(SessionError::Conflict(_))));
        assert!(matches!(store.queue_add(&prompt("q1", "s-a", "pi", "one")), Err(SessionError::Conflict(_))));
    }

    #[test]
    fn taking_the_head_marks_it_written_and_the_next_one_is_next() {
        let mut store = SessionStore::open_in_memory().unwrap();
        for id in ["q1", "q2"] {
            store.queue_add(&prompt(id, "s-a", "claude", id)).unwrap();
        }
        let head = store.queue_take_head("s-a", "claude").unwrap().unwrap();
        assert_eq!((head.id.as_str(), head.state), ("q1", QueueState::Written));
        assert_eq!(store.queue_take_head("s-a", "claude").unwrap().unwrap().id, "q2");
        assert_eq!(store.queue_take_head("s-a", "claude").unwrap(), None);
        assert!(store.queue_conversations().unwrap().is_empty(), "nothing waits");
        store.queue_finish("q1").unwrap();
        assert_eq!(ids(&store, "s-a", "claude"), ["q2"]);
    }

    #[test]
    fn a_take_by_id_skips_the_head_and_refuses_a_row_that_is_not_waiting() {
        let mut store = SessionStore::open_in_memory().unwrap();
        for id in ["q1", "q2"] {
            store.queue_add(&prompt(id, "s-a", "claude", id)).unwrap();
        }
        assert_eq!(store.queue_take("s-a", "claude", "q2").unwrap().state, QueueState::Written);
        assert!(matches!(store.queue_take("s-a", "claude", "q2"), Err(SessionError::NotFound(_))));
        assert!(matches!(store.queue_take("s-a", "pi", "q1"), Err(SessionError::NotFound(_))), "another agent's row");
        assert_eq!(store.queue_take_head("s-a", "claude").unwrap().unwrap().id, "q1");
    }

    #[test]
    fn a_released_row_waits_again_in_its_old_place() {
        let mut store = SessionStore::open_in_memory().unwrap();
        for id in ["q1", "q2"] {
            store.queue_add(&prompt(id, "s-a", "claude", id)).unwrap();
        }
        store.queue_take("s-a", "claude", "q1").unwrap();
        store.queue_release("q1").unwrap();
        assert_eq!(store.queue_take_head("s-a", "claude").unwrap().unwrap().id, "q1");
    }

    #[test]
    fn a_reorder_names_exactly_the_waiting_rows_and_keeps_them_after_written_ones() {
        let mut store = SessionStore::open_in_memory().unwrap();
        for id in ["q1", "q2", "q3", "q4"] {
            store.queue_add(&prompt(id, "s-a", "claude", id)).unwrap();
        }
        store.queue_take_head("s-a", "claude").unwrap();
        let owned = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        for wrong in [owned(&["q4", "q3"]), owned(&["q4", "q3", "q2", "q1"]), owned(&["q4", "q4", "q3"]), owned(&["q4", "q3", "q9"])] {
            assert!(matches!(store.queue_reorder("s-a", "claude", &wrong), Err(SessionError::Invalid(_))), "{wrong:?}");
        }
        assert_eq!(ids(&store, "s-a", "claude"), ["q1", "q2", "q3", "q4"], "a refused reorder changes nothing");
        store.queue_reorder("s-a", "claude", &owned(&["q4", "q2", "q3"])).unwrap();
        assert_eq!(ids(&store, "s-a", "claude"), ["q1", "q4", "q2", "q3"]);
        assert_eq!(store.queue_take_head("s-a", "claude").unwrap().unwrap().id, "q4");
    }

    #[test]
    fn a_remove_answers_the_row_and_only_a_waiting_row_of_that_conversation_goes() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.queue_add(&prompt("q1", "s-a", "claude", "one")).unwrap();
        store.queue_add(&prompt("q2", "s-a", "claude", "two")).unwrap();
        store.queue_take_head("s-a", "claude").unwrap();
        assert!(matches!(store.queue_remove("s-a", "claude", "q1"), Err(SessionError::NotFound(_))), "a written row is on its way");
        assert!(matches!(store.queue_remove("s-a", "pi", "q2"), Err(SessionError::NotFound(_))));
        let gone = store.queue_remove("s-a", "claude", "q2").unwrap();
        assert_eq!((gone.text.as_str(), gone.attachments), ("two", vec!["/tmp/a.png".to_owned()]));
        assert_eq!(ids(&store, "s-a", "claude"), ["q1"]);
    }

    #[test]
    fn waiting_rows_survive_a_reopen_in_order_and_written_ones_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut store = SessionStore::open(&path).unwrap();
            for id in ["q1", "q2", "q3"] {
                store.queue_add(&prompt(id, "s-a", "claude", id)).unwrap();
            }
            store.queue_reorder("s-a", "claude", &["q3".to_owned(), "q1".to_owned(), "q2".to_owned()]).unwrap();
            store.queue_take_head("s-a", "claude").unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(ids(&store, "s-a", "claude"), ["q3", "q1", "q2"]);
        assert_eq!(store.queue_drop_written().unwrap(), 1);
        assert_eq!(ids(&store, "s-a", "claude"), ["q1", "q2"]);
        assert_eq!(store.queue_conversations().unwrap(), [("s-a".to_owned(), "claude".to_owned())]);
    }

    #[test]
    fn forgetting_an_agent_or_a_session_deletes_its_rows_and_so_do_delete_and_replace() {
        let mut store = SessionStore::open_in_memory().unwrap();
        for (id, session, agent) in [("q1", "s-a", "claude"), ("q2", "s-a", "pi"), ("q3", "s-b", "claude"), ("q4", "s-c", "claude")] {
            store.queue_add(&prompt(id, session, agent, id)).unwrap();
        }
        store.queue_forget("s-a", Some("pi")).unwrap();
        assert_eq!(ids(&store, "s-a", "pi"), Vec::<String>::new());
        assert_eq!(ids(&store, "s-a", "claude"), ["q1"], "another agent keeps its rows");
        store.queue_forget("s-a", None).unwrap();
        assert!(ids(&store, "s-a", "claude").is_empty());
        let session = |id: &str| crate::new_session(id.into(), id.into(), format!("/tmp/{id}"), String::new(), false, Default::default(), Timestamp(1));
        store.save(&session("s-b")).unwrap();
        store.save(&session("s-c")).unwrap();
        store.delete("s-b").unwrap();
        assert!(ids(&store, "s-b", "claude").is_empty(), "delete");
        store.replace("s-c", &session("s-d")).unwrap();
        assert!(ids(&store, "s-c", "claude").is_empty(), "replace");
    }
}
