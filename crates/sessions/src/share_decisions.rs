//! The host's durable log of what it decided on guests' proposals. A hosted share lives in memory and a restart forgets it, so this table
//! is the only record of who approved or rejected what. It holds the digest and the length of a proposal's text and never the text: a
//! rejected text is kept nowhere, and an approved one is already in the conversation.

use rusqlite::{Row, params};

use crate::model::SessionError;
use crate::store::SessionStore;

/// One decision of the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareDecisionRow {
    pub machine: String,
    pub share: String,
    pub session: String,
    pub agent: String,
    pub conversation: Option<String>,
    pub guest: u8,
    pub guest_name: String,
    pub proposal: String,
    pub digest: String,
    pub text_len: u64,
    /// `approved` or `rejected`.
    pub decision: String,
    /// `person`, `agent` or `unverified`.
    pub decided_kind: String,
    pub decided_by: String,
    pub on_behalf_of: Option<String>,
    pub decided_at: u64,
    pub item: Option<String>,
    /// The guest's role when the host decided: `viewer`, `participant` or `editor`. None for a row from before roles.
    pub guest_role: Option<String>,
}

const COLUMNS: &str = "machine, share, session, agent, conversation, guest, guest_name, proposal, digest, text_len, decision, decided_kind, decided_by, on_behalf_of, decided_at, item, guest_role";

fn row(row: &Row<'_>) -> rusqlite::Result<ShareDecisionRow> {
    Ok(ShareDecisionRow {
        machine: row.get(0)?,
        share: row.get(1)?,
        session: row.get(2)?,
        agent: row.get(3)?,
        conversation: row.get(4)?,
        guest: row.get(5)?,
        guest_name: row.get(6)?,
        proposal: row.get(7)?,
        digest: row.get(8)?,
        text_len: row.get::<_, i64>(9)? as u64,
        decision: row.get(10)?,
        decided_kind: row.get(11)?,
        decided_by: row.get(12)?,
        on_behalf_of: row.get(13)?,
        decided_at: row.get::<_, i64>(14)? as u64,
        item: row.get(15)?,
        guest_role: row.get(16)?,
    })
}

impl SessionStore {
    /// Logs a decision. A proposal is decided once, so a second row for the same share and proposal is ignored.
    pub fn record_share_decision(&self, decision: &ShareDecisionRow) -> Result<(), SessionError> {
        self.conn.execute(
            &format!("INSERT OR IGNORE INTO share_decisions ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![
                decision.machine,
                decision.share,
                decision.session,
                decision.agent,
                decision.conversation,
                decision.guest,
                decision.guest_name,
                decision.proposal,
                decision.digest,
                decision.text_len as i64,
                decision.decision,
                decision.decided_kind,
                decision.decided_by,
                decision.on_behalf_of,
                decision.decided_at as i64,
                decision.item,
                decision.guest_role,
            ],
        )?;
        Ok(())
    }

    /// Notes the conversation row an approved proposal became.
    pub fn set_share_decision_item(&self, machine: &str, share: &str, proposal: &str, item: &str) -> Result<(), SessionError> {
        self.conn.execute("UPDATE share_decisions SET item = ? WHERE machine = ? AND share = ? AND proposal = ?", params![item, machine, share, proposal])?;
        Ok(())
    }

    /// Moves the approved decision bound to row or queued prompt `from` on session `session` to `to`: the queue wrote the prompt as a row,
    /// a row went back to the queue, or a message that was not sent went again with the same text.
    pub fn rebind_share_decision_item(&self, machine: &str, session: &str, from: &str, to: &str) -> Result<(), SessionError> {
        self.conn.execute("UPDATE share_decisions SET item = ?1 WHERE machine = ?2 AND session = ?3 AND item = ?4 AND decision = 'approved'", params![to, machine, session, from])?;
        Ok(())
    }

    /// The approved decisions whose sent text has `digest`, on session `session`, oldest first: how the daemon knows a user row is a
    /// guest's message it sent, after a restart and after the share ended. Each row's `item` names the row it became, once written.
    pub fn approved_share_decisions(&self, machine: &str, session: &str, digest: &str) -> Result<Vec<ShareDecisionRow>, SessionError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {COLUMNS} FROM share_decisions WHERE machine = ?1 AND session = ?2 AND digest = ?3 AND decision = 'approved' ORDER BY id"))?;
        let rows = stmt.query_map(params![machine, session, digest], row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The newest decisions first, at most `limit`, of one share and one session when given.
    pub fn share_decisions(&self, machine: &str, share: Option<&str>, session: Option<&str>, limit: usize) -> Result<Vec<ShareDecisionRow>, SessionError> {
        let mut stmt =
            self.conn.prepare(&format!("SELECT {COLUMNS} FROM share_decisions WHERE machine = ?1 AND (?2 IS NULL OR share = ?2) AND (?3 IS NULL OR session = ?3) ORDER BY id DESC LIMIT ?4"))?;
        let rows = stmt.query_map(params![machine, share, session, i64::try_from(limit).unwrap_or(i64::MAX)], row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(proposal: &str, decision: &str) -> ShareDecisionRow {
        ShareDecisionRow {
            machine: "local".into(),
            share: "sh-1".into(),
            session: "s-1".into(),
            agent: "claude".into(),
            conversation: Some("c-1".into()),
            guest: 1,
            guest_name: "Alex Kim".into(),
            proposal: proposal.into(),
            digest: "abc".into(),
            text_len: 12,
            decision: decision.into(),
            decided_kind: "agent".into(),
            decided_by: "claude in Fix login (s-2)".into(),
            on_behalf_of: None,
            decided_at: 99,
            item: None,
            guest_role: Some("participant".into()),
        }
    }

    #[test]
    fn a_decision_survives_the_store_being_opened_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let store = SessionStore::open(&path).unwrap();
            store.record_share_decision(&decision("p1", "approved")).unwrap();
            store.set_share_decision_item("local", "sh-1", "p1", "local-7").unwrap();
            store.record_share_decision(&decision("p2", "rejected")).unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        let kept = store.share_decisions("local", Some("sh-1"), None, 10).unwrap();
        assert_eq!(kept.iter().map(|d| d.proposal.as_str()).collect::<Vec<_>>(), ["p2", "p1"], "newest first");
        assert_eq!(kept[1].item.as_deref(), Some("local-7"));
        assert_eq!((kept[1].decided_kind.as_str(), kept[1].decided_by.as_str()), ("agent", "claude in Fix login (s-2)"));
    }

    #[test]
    fn a_row_from_before_roles_reads_with_no_role_and_a_new_row_keeps_its_role() {
        let store = SessionStore::open_in_memory().unwrap();
        store
            .conn
            .execute(
                "INSERT INTO share_decisions (machine, share, session, agent, guest, guest_name, proposal, digest, text_len, decision, decided_kind, decided_by, decided_at) \
                 VALUES ('local', 'sh-1', 's-1', 'claude', 1, 'Alex', 'old', 'd', 1, 'approved', 'person', 'hayden', 5)",
                [],
            )
            .unwrap();
        store.record_share_decision(&ShareDecisionRow { guest_role: Some("viewer".into()), ..decision("new", "rejected") }).unwrap();
        let kept = store.share_decisions("local", Some("sh-1"), None, 10).unwrap();
        assert_eq!(kept.iter().map(|d| (d.proposal.as_str(), d.guest_role.as_deref())).collect::<Vec<_>>(), [("new", Some("viewer")), ("old", None)]);
    }

    #[test]
    fn only_an_approved_row_of_the_session_vouches_for_a_digest() {
        let store = SessionStore::open_in_memory().unwrap();
        store.record_share_decision(&ShareDecisionRow { digest: "d-ok".into(), ..decision("p1", "approved") }).unwrap();
        store.record_share_decision(&ShareDecisionRow { digest: "d-no".into(), ..decision("p2", "rejected") }).unwrap();
        store.record_share_decision(&ShareDecisionRow { digest: "d-ok".into(), guest: 3, guest_name: "Sam".into(), share: "sh-2".into(), ..decision("p1", "approved") }).unwrap();
        let found = |session: &str, digest: &str| store.approved_share_decisions("local", session, digest).unwrap().into_iter().map(|d| (d.share, d.guest)).collect::<Vec<_>>();
        assert_eq!(found("s-1", "d-ok"), [("sh-1".into(), 1), ("sh-2".into(), 3)], "the same words each time they went, oldest first");
        assert_eq!(found("s-1", "d-no"), [], "a rejected proposal never reached the agent");
        assert_eq!(found("s-9", "d-ok"), [], "another session's row");
        assert!(store.approved_share_decisions("box", "s-1", "d-ok").unwrap().is_empty(), "another machine's row");
    }

    #[test]
    fn a_rebind_moves_only_the_approved_decision_of_that_item_on_that_session() {
        let store = SessionStore::open_in_memory().unwrap();
        store.record_share_decision(&ShareDecisionRow { item: Some("steer-1".into()), ..decision("p1", "approved") }).unwrap();
        store.record_share_decision(&ShareDecisionRow { item: Some("steer-1".into()), ..decision("p2", "rejected") }).unwrap();
        store.record_share_decision(&ShareDecisionRow { item: Some("steer-1".into()), session: "s-9".into(), ..decision("p3", "approved") }).unwrap();
        store.rebind_share_decision_item("local", "s-1", "steer-1", "m-1").unwrap();
        let items = store.share_decisions("local", None, None, 10).unwrap().into_iter().map(|d| (d.proposal, d.item.unwrap_or_default())).collect::<Vec<_>>();
        assert_eq!(items, [("p3".into(), "steer-1".into()), ("p2".into(), "steer-1".into()), ("p1".into(), "m-1".into())]);
    }

    #[test]
    fn a_proposal_is_logged_once_and_the_log_filters_by_share_session_and_limit() {
        let store = SessionStore::open_in_memory().unwrap();
        store.record_share_decision(&decision("p1", "approved")).unwrap();
        store.record_share_decision(&ShareDecisionRow { decision: "rejected".into(), ..decision("p1", "approved") }).unwrap();
        store.record_share_decision(&ShareDecisionRow { share: "sh-2".into(), session: "s-9".into(), ..decision("p1", "rejected") }).unwrap();
        assert_eq!(store.share_decisions("local", Some("sh-1"), None, 10).unwrap().len(), 1, "the first decision stands");
        assert_eq!(store.share_decisions("local", Some("sh-1"), None, 10).unwrap()[0].decision, "approved");
        assert_eq!(store.share_decisions("local", None, Some("s-9"), 10).unwrap().len(), 1);
        assert_eq!(store.share_decisions("local", None, None, 1).unwrap().len(), 1, "limit");
        assert!(store.share_decisions("box", None, None, 10).unwrap().is_empty(), "another machine's rows are its own");
    }
}
