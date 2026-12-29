//! What a share changed besides messages: the guests' answers to the agent and the command levels (`share_actions`), and the agents a share
//! switched to their skip mode (`share_skips`). Shares live in memory, so these rows are the only record of who answered after a restart, and
//! the only way a daemon that starts again knows which agent still owes its earlier mode.

use rusqlite::{OptionalExtension, Row, params};

use crate::model::SessionError;
use crate::store::SessionStore;

/// What a dropped skip row left: the first `record_len` bytes of the agent's record of `conversation` may name `skip_mode`, which nobody chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkipLeft {
    pub skip_mode: String,
    pub conversation: String,
    pub record_len: u64,
}

/// An agent a share switched to its skip mode. While the row exists, the agent's stored mode is never the skip mode (`write_agent`), and the
/// daemon owes the agent `earlier_live` until it reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareSkipRow {
    pub machine: String,
    pub session: String,
    pub agent: String,
    /// The agent's stored mode before the switch. None: it had none, and the restore clears it.
    pub earlier_mode: Option<String>,
    /// The mode the running agent goes back to.
    pub earlier_live: String,
    pub skip_mode: String,
    pub set_at: u64,
}

const SKIP_COLUMNS: &str = "machine, session, agent, earlier_mode, earlier_live, skip_mode, set_at";

fn skip_row(row: &Row<'_>) -> rusqlite::Result<ShareSkipRow> {
    Ok(ShareSkipRow {
        machine: row.get(0)?,
        session: row.get(1)?,
        agent: row.get(2)?,
        earlier_mode: row.get(3)?,
        earlier_live: row.get(4)?,
        skip_mode: row.get(5)?,
        set_at: row.get::<_, i64>(6)? as u64,
    })
}

/// A guest's answer to the agent or a level change, as the host logs it. It keeps the tool's name and the outcome, never the answer's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareActionRow {
    pub machine: String,
    pub share: String,
    pub session: String,
    pub agent: String,
    /// `answer` or `level`.
    pub kind: String,
    /// For an answer: the conversation item of the tool call.
    pub item: Option<String>,
    pub tool: Option<String>,
    /// For an answer, `allowed`, `denied` or `answered`; for a level, the new level.
    pub outcome: String,
    pub guest: Option<u8>,
    pub guest_name: Option<String>,
    pub guest_role: Option<String>,
    pub decided_kind: String,
    pub decided_by: String,
    pub at: u64,
}

const ACTION_COLUMNS: &str = "machine, share, session, agent, kind, item, tool, outcome, guest, guest_name, guest_role, decided_kind, decided_by, at";

fn action_row(row: &Row<'_>) -> rusqlite::Result<ShareActionRow> {
    Ok(ShareActionRow {
        machine: row.get(0)?,
        share: row.get(1)?,
        session: row.get(2)?,
        agent: row.get(3)?,
        kind: row.get(4)?,
        item: row.get(5)?,
        tool: row.get(6)?,
        outcome: row.get(7)?,
        guest: row.get(8)?,
        guest_name: row.get(9)?,
        guest_role: row.get(10)?,
        decided_kind: row.get(11)?,
        decided_by: row.get(12)?,
        at: row.get::<_, i64>(13)? as u64,
    })
}

impl SessionStore {
    /// Notes that a share switched the agent to its skip mode. A row that is already there stays as it is, so a second share at Skip cannot
    /// replace the earlier mode with the skip mode. Answers whether this call wrote the row.
    pub fn put_share_skip(&self, skip: &ShareSkipRow) -> Result<bool, SessionError> {
        let written = self.conn.execute(
            &format!("INSERT OR IGNORE INTO share_skips ({SKIP_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?)"),
            params![skip.machine, skip.session, skip.agent, skip.earlier_mode, skip.earlier_live, skip.skip_mode, skip.set_at as i64],
        )?;
        Ok(written == 1)
    }

    pub fn share_skip(&self, session: &str, agent: &str) -> Result<Option<ShareSkipRow>, SessionError> {
        let found = self.conn.query_row(&format!("SELECT {SKIP_COLUMNS} FROM share_skips WHERE session = ? AND agent = ?"), params![session, agent], skip_row).optional()?;
        Ok(found)
    }

    /// The host picked `mode` while the agent still runs in its skip mode: the row now owes that mode, so a restore gives the agent the pick.
    pub fn owe_share_skip_mode(&self, session: &str, agent: &str, mode: &str) -> Result<(), SessionError> {
        self.conn.execute("UPDATE share_skips SET earlier_mode = ?, earlier_live = ? WHERE session = ? AND agent = ?", params![mode, mode, session, agent])?;
        Ok(())
    }

    /// Every skip row of this machine: at start, each one is owed.
    pub fn share_skips(&self, machine: &str) -> Result<Vec<ShareSkipRow>, SessionError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {SKIP_COLUMNS} FROM share_skips WHERE machine = ? ORDER BY set_at, session, agent"))?;
        let rows = stmt.query_map(params![machine], skip_row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Forgets the skip row: the agent reported its earlier mode, no process of it runs, or the host picked a mode of its own. `record` is the
    /// agent's own record of its conversation and its length now: that much of it may name the skip mode, as `skip_left` reads. A drop with no
    /// row changes nothing.
    pub fn drop_share_skip(&mut self, session: &str, agent: &str, record: Option<(&str, u64)>) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM share_skips_left WHERE session = ? AND agent = ? AND EXISTS (SELECT 1 FROM share_skips WHERE session = ? AND agent = ?)", params![session, agent, session, agent])?;
        if let Some((conversation, len)) = record {
            tx.execute(
                "INSERT INTO share_skips_left (machine, session, agent, skip_mode, conversation, record_len) SELECT machine, session, agent, skip_mode, ?, ? FROM share_skips WHERE session = ? AND agent = ?",
                params![conversation, len as i64, session, agent],
            )?;
        }
        tx.execute("DELETE FROM share_skips WHERE session = ? AND agent = ?", params![session, agent])?;
        tx.commit()?;
        Ok(())
    }

    /// The skip mode the agent's own record of a conversation may still name though nobody chose it: its skip mode, the conversation, and how
    /// many bytes of the record were written when the row went.
    pub fn skip_left(&self, session: &str, agent: &str) -> Result<Option<SkipLeft>, SessionError> {
        let found = self
            .conn
            .query_row("SELECT skip_mode, conversation, record_len FROM share_skips_left WHERE session = ? AND agent = ?", params![session, agent], |row| {
                Ok(SkipLeft { skip_mode: row.get(0)?, conversation: row.get(1)?, record_len: row.get::<_, i64>(2)? as u64 })
            })
            .optional()?;
        Ok(found)
    }

    /// Puts the earlier mode back in the agent's stored row, in the same transaction that reads the skip row, so a restore that runs twice
    /// writes the same mode. The skip row stays until the agent confirms. Answers the row, or none when nothing is owed.
    pub fn restore_share_skip(&mut self, session: &str, agent: &str) -> Result<Option<ShareSkipRow>, SessionError> {
        let tx = self.conn.transaction()?;
        let found = tx.query_row(&format!("SELECT {SKIP_COLUMNS} FROM share_skips WHERE session = ? AND agent = ?"), params![session, agent], skip_row).optional()?;
        if let Some(skip) = &found {
            tx.execute("UPDATE session_agents SET mode = ? WHERE session = ? AND name = ?", params![skip.earlier_mode, session, agent])?;
        }
        tx.commit()?;
        Ok(found)
    }

    pub fn record_share_action(&self, action: &ShareActionRow) -> Result<(), SessionError> {
        self.conn.execute(
            &format!("INSERT INTO share_actions ({ACTION_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![
                action.machine,
                action.share,
                action.session,
                action.agent,
                action.kind,
                action.item,
                action.tool,
                action.outcome,
                action.guest,
                action.guest_name,
                action.guest_role,
                action.decided_kind,
                action.decided_by,
                action.at as i64,
            ],
        )?;
        Ok(())
    }

    /// The newest actions first, at most `limit`, of one share and one session when given.
    pub fn share_actions(&self, machine: &str, share: Option<&str>, session: Option<&str>, limit: usize) -> Result<Vec<ShareActionRow>, SessionError> {
        let mut stmt =
            self.conn.prepare(&format!("SELECT {ACTION_COLUMNS} FROM share_actions WHERE machine = ?1 AND (?2 IS NULL OR share = ?2) AND (?3 IS NULL OR session = ?3) ORDER BY id DESC LIMIT ?4"))?;
        let rows = stmt.query_map(params![machine, share, session, i64::try_from(limit).unwrap_or(i64::MAX)], action_row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The guests' answers of one session's agent, oldest first: who answered each tool call, for every build of the conversation view.
    pub fn share_answers(&self, machine: &str, session: &str, agent: &str) -> Result<Vec<ShareActionRow>, SessionError> {
        let mut stmt =
            self.conn.prepare(&format!("SELECT {ACTION_COLUMNS} FROM share_actions WHERE machine = ? AND session = ? AND agent = ? AND kind = 'answer' AND item IS NOT NULL ORDER BY id"))?;
        let rows = stmt.query_map(params![machine, session, agent], action_row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentRecord, AgentState, Timestamp};

    fn skip(earlier: Option<&str>) -> ShareSkipRow {
        ShareSkipRow {
            machine: "local".into(),
            session: "s-1".into(),
            agent: "claude".into(),
            earlier_mode: earlier.map(str::to_owned),
            earlier_live: earlier.unwrap_or("default").to_owned(),
            skip_mode: "bypassPermissions".into(),
            set_at: 5,
        }
    }

    fn agent(mode: Option<&str>) -> AgentRecord {
        AgentRecord {
            session: "s-1".into(),
            name: "claude".into(),
            command: "claude".into(),
            identity: None,
            conversation: None,
            view: "conversation".into(),
            mode: mode.map(str::to_owned),
            model: None,
            effort: None,
            state: AgentState::Running,
            created_at: Timestamp(1),
            active_at: Timestamp(1),
        }
    }

    fn stored_mode(store: &SessionStore) -> Option<String> {
        store.agent("s-1", "claude").unwrap().mode
    }

    #[test]
    fn a_dropped_skip_row_notes_how_much_of_the_agents_record_may_name_the_skip_mode() {
        let mut store = SessionStore::open_in_memory().unwrap();
        assert_eq!(store.skip_left("s-1", "claude").unwrap(), None);
        store.put_share_skip(&skip(None)).unwrap();
        store.drop_share_skip("s-1", "claude", Some(("c-1", 5_000))).unwrap();
        let left = SkipLeft { skip_mode: "bypassPermissions".to_owned(), conversation: "c-1".to_owned(), record_len: 5_000 };
        assert_eq!(store.skip_left("s-1", "claude").unwrap(), Some(left.clone()));
        store.drop_share_skip("s-1", "claude", Some(("c-1", 9_000))).unwrap();
        assert_eq!(store.skip_left("s-1", "claude").unwrap(), Some(left), "a drop with no row notes nothing");
        store.put_share_skip(&skip(None)).unwrap();
        store.drop_share_skip("s-1", "claude", None).unwrap();
        assert_eq!(store.skip_left("s-1", "claude").unwrap(), None, "a drop with no record forgets the old note");
    }

    #[test]
    fn a_second_skip_keeps_the_earlier_mode_of_the_first() {
        let mut store = SessionStore::open_in_memory().unwrap();
        assert!(store.put_share_skip(&skip(Some("acceptEdits"))).unwrap());
        assert!(!store.put_share_skip(&ShareSkipRow { earlier_mode: Some("bypassPermissions".into()), ..skip(None) }).unwrap());
        assert_eq!(store.share_skip("s-1", "claude").unwrap().unwrap().earlier_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(store.share_skips("local").unwrap().len(), 1);
        assert!(store.share_skips("box").unwrap().is_empty());
        store.drop_share_skip("s-1", "claude", None).unwrap();
        assert_eq!(store.share_skip("s-1", "claude").unwrap(), None);
    }

    #[test]
    fn the_skip_mode_never_reaches_the_stored_row_while_a_skip_row_exists() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.upsert_agent(&agent(Some("acceptEdits"))).unwrap();
        store.put_share_skip(&skip(Some("acceptEdits"))).unwrap();
        store.upsert_agent(&agent(Some("bypassPermissions"))).unwrap();
        assert_eq!(stored_mode(&store).as_deref(), Some("acceptEdits"), "the reported skip mode is not stored");
        store.upsert_agent(&agent(Some("plan"))).unwrap();
        assert_eq!(stored_mode(&store).as_deref(), Some("plan"), "another mode is");
        store.drop_share_skip("s-1", "claude", None).unwrap();
        store.upsert_agent(&agent(Some("bypassPermissions"))).unwrap();
        assert_eq!(stored_mode(&store).as_deref(), Some("bypassPermissions"), "the host's own pick, once the row is gone");
    }

    #[test]
    fn a_new_agent_row_in_the_skip_mode_takes_the_earlier_mode() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.put_share_skip(&skip(None)).unwrap();
        store.upsert_agent(&agent(Some("bypassPermissions"))).unwrap();
        assert_eq!(stored_mode(&store), None);
    }

    #[test]
    fn a_restore_writes_the_earlier_mode_and_runs_again_the_same() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.upsert_agent(&agent(None)).unwrap();
        store.conn.execute("UPDATE session_agents SET mode = 'bypassPermissions'", []).unwrap();
        store.put_share_skip(&skip(None)).unwrap();
        for _ in 0..2 {
            assert_eq!(store.restore_share_skip("s-1", "claude").unwrap().map(|row| row.earlier_live), Some("default".into()));
            assert_eq!(stored_mode(&store), None, "none before: cleared");
        }
        store.drop_share_skip("s-1", "claude", None).unwrap();
        assert_eq!(store.restore_share_skip("s-1", "claude").unwrap(), None);
    }

    #[test]
    fn a_deleted_or_replaced_session_drops_its_skip_rows() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let session = |id: &str| crate::new_session(id.into(), id.into(), format!("/tmp/{id}"), String::new(), false, Default::default(), Timestamp(1));
        for id in ["s-gone", "s-old"] {
            store.save(&session(id)).unwrap();
            assert!(store.put_share_skip(&ShareSkipRow { session: id.into(), ..skip(None) }).unwrap());
        }
        store.delete("s-gone").unwrap();
        assert_eq!(store.share_skip("s-gone", "claude").unwrap(), None);
        store.replace("s-old", &session("s-new")).unwrap();
        assert_eq!(store.share_skip("s-old", "claude").unwrap(), None);
    }

    fn action(kind: &str, item: Option<&str>, outcome: &str) -> ShareActionRow {
        ShareActionRow {
            machine: "local".into(),
            share: "sh-1".into(),
            session: "s-1".into(),
            agent: "claude".into(),
            kind: kind.into(),
            item: item.map(str::to_owned),
            tool: item.map(|_| "Bash".to_owned()),
            outcome: outcome.into(),
            guest: item.map(|_| 2),
            guest_name: item.map(|_| "Alex".to_owned()),
            guest_role: item.map(|_| "editor".to_owned()),
            decided_kind: if item.is_some() { "role" } else { "person" }.into(),
            decided_by: "hayden".into(),
            at: 9,
        }
    }

    #[test]
    fn actions_read_back_newest_first_and_answers_by_item_oldest_first() {
        let store = SessionStore::open_in_memory().unwrap();
        store.record_share_action(&action("level", None, "skip")).unwrap();
        store.record_share_action(&action("answer", Some("t-1"), "allowed")).unwrap();
        store.record_share_action(&action("answer", Some("t-2"), "denied")).unwrap();
        let all = store.share_actions("local", Some("sh-1"), None, 10).unwrap();
        assert_eq!(all.iter().map(|row| row.outcome.as_str()).collect::<Vec<_>>(), ["denied", "allowed", "skip"]);
        assert_eq!(store.share_actions("local", Some("sh-2"), None, 10).unwrap(), []);
        let answers = store.share_answers("local", "s-1", "claude").unwrap();
        assert_eq!(answers.iter().map(|row| row.item.as_deref()).collect::<Vec<_>>(), [Some("t-1"), Some("t-2")]);
        assert_eq!(answers[0], action("answer", Some("t-1"), "allowed"));
    }

    #[test]
    fn the_log_refuses_a_kind_it_does_not_know() {
        let store = SessionStore::open_in_memory().unwrap();
        assert!(store.record_share_action(&action("message", None, "x")).is_err());
    }
}
