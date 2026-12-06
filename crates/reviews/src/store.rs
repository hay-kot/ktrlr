use std::path::Path;
use std::time::Duration;

use gitdiff::Side;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::model::{
    AuthorKind, Comment, CommentKind, CommentStatus, LOCAL_MACHINE, ListFilter, NewReview, Review, ReviewError, ReviewState, ReviewStatus, Severity, Summary, Timestamp, Viewed,
};

const REVIEW_PREFIX: &str = "rv-";
const COMMENT_PREFIX: &str = "rc-";
const ID_LENGTH: usize = 8;
const ID_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Each entry upgrades the schema by one `user_version`.
const MIGRATIONS: &[&str] = &["
CREATE TABLE reviews (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, session_id TEXT NOT NULL, repo TEXT NOT NULL,
  author_kind TEXT NOT NULL, author TEXT NOT NULL, agent TEXT NOT NULL, author_session TEXT,
  head TEXT NOT NULL, target TEXT NOT NULL, summary TEXT NOT NULL, status TEXT NOT NULL,
  created_at INTEGER NOT NULL, sent_at INTEGER
);
CREATE UNIQUE INDEX reviews_one_draft ON reviews(machine, session_id) WHERE status = 'draft';
CREATE INDEX reviews_repo ON reviews(machine, repo, status, created_at);
CREATE INDEX reviews_session ON reviews(machine, session_id, status, created_at);
CREATE TABLE review_comments (
  id TEXT PRIMARY KEY, review_id TEXT NOT NULL REFERENCES reviews(id) ON DELETE CASCADE,
  parent_id TEXT, kind TEXT NOT NULL, path TEXT, start_side TEXT, start_line INTEGER,
  end_side TEXT, end_line INTEGER, quote TEXT NOT NULL, version TEXT NOT NULL,
  text TEXT NOT NULL, severity TEXT, status TEXT NOT NULL, seq INTEGER NOT NULL
);
CREATE INDEX review_comments_review ON review_comments(review_id, seq);
CREATE TABLE review_viewed (
  machine TEXT NOT NULL, session_id TEXT NOT NULL, path TEXT NOT NULL, version TEXT NOT NULL,
  at INTEGER NOT NULL, PRIMARY KEY (machine, session_id, path)
);
CREATE TABLE review_seen (
  machine TEXT NOT NULL, session_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (machine, session_id)
);
"];

const REVIEW_COLUMNS: &str = "id, machine, session_id, repo, author_kind, author, agent, author_session, head, target, summary, status, created_at, sent_at";
const COMMENT_COLUMNS: &str = "id, review_id, parent_id, kind, path, start_side, start_line, end_side, end_line, quote, version, text, severity, status";

/// A new id: the prefix and eight base-36 characters.
pub fn new_id(prefix: &str) -> String {
    let mut out = String::from(prefix);
    // 252 is the largest multiple of 36 that fits in a byte; higher bytes are rejected so no character is likelier.
    while out.len() < prefix.len() + ID_LENGTH {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        for byte in bytes.into_iter().filter(|b| *b < 252).take(prefix.len() + ID_LENGTH - out.len()) {
            out.push(ID_ALPHABET[usize::from(byte) % ID_ALPHABET.len()] as char);
        }
    }
    out
}

/// The reviews of one machine.
pub struct Store {
    conn: Connection,
    clock: Box<dyn Fn() -> Timestamp + Send>,
    ids: Box<dyn FnMut(&str) -> String + Send>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, ReviewError> {
        let conn = Connection::open(path)?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found as usize > MIGRATIONS.len() {
            return Err(ReviewError::TooNew);
        }
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
        Self::configure(conn)
    }

    pub fn open_in_memory() -> Result<Self, ReviewError> {
        Self::configure(Connection::open_in_memory()?)
    }

    fn configure(mut conn: Connection) -> Result<Self, ReviewError> {
        conn.busy_timeout(Duration::from_millis(5000))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as u32 + 1)?;
            tx.commit()?;
        }
        Ok(Store { conn, clock: Box::new(Timestamp::now), ids: Box::new(new_id) })
    }

    /// Replaces the clock and the id source. Tests use it to get the same ids and times every run.
    pub fn with_sources(mut self, clock: impl Fn() -> Timestamp + Send + 'static, ids: impl FnMut(&str) -> String + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self.ids = Box::new(ids);
        self
    }

    /// Stores an agent's review as a new `open` review. A later review of the same session adds another one; none is replaced.
    pub fn insert_agent_review(&mut self, new: NewReview) -> Result<Review, ReviewError> {
        let id = (self.ids)(REVIEW_PREFIX);
        let created_at = (self.clock)();
        let comment_ids: Vec<String> = new.comments.iter().map(|_| (self.ids)(COMMENT_PREFIX)).collect();
        let tx = self.conn.transaction()?;
        let target = serde_json::to_string(&new.target).expect("a target serializes");
        tx.execute(
            &format!("INSERT INTO reviews ({REVIEW_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)"),
            params![id, LOCAL_MACHINE, new.session, new.repo, AuthorKind::Agent.as_str(), new.author, new.agent, new.author_session, new.head, target, new.summary, ReviewStatus::Open.as_str(), created_at.0],
        )?;
        for (seq, (comment, comment_id)) in new.comments.iter().zip(&comment_ids).enumerate() {
            let (start_side, start_line) = comment.start.map_or((None, 0), |(side, line)| (Some(side_text(side)), line));
            let (end_side, end_line) = comment.end.map_or((None, 0), |(side, line)| (Some(side_text(side)), line));
            tx.execute(
                &format!("INSERT INTO review_comments ({COMMENT_COLUMNS}, seq) VALUES (?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
                params![
                    comment_id,
                    id,
                    comment.kind.as_str(),
                    comment.path,
                    start_side,
                    start_line,
                    end_side,
                    end_line,
                    comment.quote,
                    comment.version,
                    comment.text,
                    comment.severity.as_str(),
                    CommentStatus::Open.as_str(),
                    seq as i64
                ],
            )?;
        }
        tx.commit()?;
        self.get(&id)
    }

    pub fn get(&self, id: &str) -> Result<Review, ReviewError> {
        let mut review = self
            .conn
            .query_row(&format!("SELECT {REVIEW_COLUMNS} FROM reviews WHERE id = ?"), params![id], row_to_review)
            .optional()?
            .ok_or_else(|| ReviewError::NotFound(format!("no review {id}")))?;
        review.comments = self.comments(&review.id)?;
        Ok(review)
    }

    fn comments(&self, review_id: &str) -> Result<Vec<Comment>, ReviewError> {
        let mut stmt = self.conn.prepare_cached(&format!("SELECT {COMMENT_COLUMNS} FROM review_comments WHERE review_id = ? ORDER BY seq ASC"))?;
        let rows = stmt.query_map(params![review_id], row_to_comment)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn with_comments(&self, reviews: Vec<Review>) -> Result<Vec<Review>, ReviewError> {
        reviews
            .into_iter()
            .map(|mut review| {
                review.comments = self.comments(&review.id)?;
                Ok(review)
            })
            .collect()
    }

    /// Reviews that match, newest first.
    pub fn list(&self, filter: &ListFilter) -> Result<Vec<Review>, ReviewError> {
        let mut clauses = vec!["machine = ?".to_owned()];
        let mut args: Vec<String> = vec![LOCAL_MACHINE.to_owned()];
        for (column, value) in [("session_id", &filter.session), ("repo", &filter.repo), ("author", &filter.author)] {
            if let Some(value) = value {
                clauses.push(format!("{column} = ?"));
                args.push(value.clone());
            }
        }
        if !filter.status.is_empty() {
            clauses.push(format!("status IN ({})", vec!["?"; filter.status.len()].join(",")));
            args.extend(filter.status.iter().map(|s| s.as_str().to_owned()));
        }
        let limit = filter.limit.map(|n| format!("LIMIT {n}")).unwrap_or_default();
        let mut stmt = self.conn.prepare(&format!("SELECT {REVIEW_COLUMNS} FROM reviews WHERE {} ORDER BY created_at DESC, id DESC {limit}", clauses.join(" AND ")))?;
        let reviews = stmt.query_map(params_from_iter(args), row_to_review)?.collect::<Result<Vec<_>, _>>()?;
        self.with_comments(reviews)
    }

    /// What a session's review view reads: the draft, the open agent reviews, the viewed files and whether something new waits.
    pub fn state(&self, session: &str) -> Result<ReviewState, ReviewError> {
        let in_session = |status: ReviewStatus| ListFilter { session: Some(session.to_owned()), status: vec![status], ..ListFilter::default() };
        let draft = self.list(&in_session(ReviewStatus::Draft))?.into_iter().next();
        let mut open = self.list(&in_session(ReviewStatus::Open))?;
        open.retain(|review| review.author_kind == AuthorKind::Agent);
        open.reverse();
        let mut stmt = self.conn.prepare("SELECT path, version FROM review_viewed WHERE machine = ? AND session_id = ? ORDER BY path")?;
        let viewed = stmt.query_map(params![LOCAL_MACHINE, session], |row| Ok(Viewed { path: row.get(0)?, version: row.get(1)? }))?.collect::<Result<_, _>>()?;
        Ok(ReviewState { machine: LOCAL_MACHINE.to_owned(), session: session.to_owned(), draft, open, viewed, unseen: self.unseen(session)? })
    }

    fn unseen(&self, session: &str) -> Result<bool, ReviewError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM reviews WHERE machine = ?1 AND session_id = ?2 AND author_kind = 'agent' AND status = 'open'
               AND created_at > COALESCE((SELECT at FROM review_seen WHERE machine = ?1 AND session_id = ?2), 0))",
            params![LOCAL_MACHINE, session],
            |row| row.get(0),
        )?)
    }

    /// The counts the session tree shows for one session.
    pub fn summary(&self, session: &str) -> Result<Summary, ReviewError> {
        let open: u32 = self.conn.query_row(
            "SELECT COUNT(*) FROM review_comments c JOIN reviews r ON r.id = c.review_id
             WHERE r.machine = ? AND r.session_id = ? AND r.author_kind = 'agent' AND r.status = 'open' AND c.status = 'open'",
            params![LOCAL_MACHINE, session],
            |row| row.get(0),
        )?;
        Ok(Summary { machine: LOCAL_MACHINE.to_owned(), session: session.to_owned(), open, unseen: self.unseen(session)? })
    }

    /// The summary of every session that has something waiting, for the `reviews` snapshot.
    pub fn summaries(&self) -> Result<Vec<Summary>, ReviewError> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT session_id FROM reviews WHERE machine = ? AND author_kind = 'agent' AND status = 'open' ORDER BY session_id")?;
        let sessions: Vec<String> = stmt.query_map(params![LOCAL_MACHINE], |row| row.get(0))?.collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for session in sessions {
            let summary = self.summary(&session)?;
            if summary.open > 0 || summary.unseen {
                out.push(summary);
            }
        }
        Ok(out)
    }

    /// Dismisses one comment of an agent's review in the session. The review ends once none of its comments is open. Dismissing a comment twice changes nothing.
    pub fn dismiss_comment(&mut self, session: &str, id: &str) -> Result<(), ReviewError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let review: String = tx
            .query_row(
                "SELECT r.id FROM review_comments c JOIN reviews r ON r.id = c.review_id
                 WHERE c.id = ? AND r.machine = ? AND r.session_id = ? AND r.author_kind = 'agent'",
                params![id, LOCAL_MACHINE, session],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| ReviewError::NotFound(format!("no comment {id} of an agent review in session {session}")))?;
        tx.execute("UPDATE review_comments SET status = 'dismissed' WHERE id = ? AND status = 'open'", params![id])?;
        end_review_without_open_comments(&tx, &review, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Dismisses one agent review of the session and its open comments. A review that already ended stays as it is.
    pub fn dismiss_review(&mut self, session: &str, id: &str) -> Result<(), ReviewError> {
        let tx = self.conn.transaction()?;
        let found: Option<String> = tx
            .query_row("SELECT status FROM reviews WHERE id = ? AND machine = ? AND session_id = ? AND author_kind = 'agent'", params![id, LOCAL_MACHINE, session], |row| row.get(0))
            .optional()?;
        match found.as_deref() {
            None => return Err(ReviewError::NotFound(format!("no agent review {id} in session {session}"))),
            Some("open") => dismiss_open(&tx, id)?,
            Some(_) => {}
        }
        tx.commit()?;
        Ok(())
    }

    /// Dismisses every open agent review of the session, or only `author`'s. Returns how many it dismissed. The rows stay for `list`.
    pub fn clear(&mut self, session: &str, author: Option<&str>) -> Result<u32, ReviewError> {
        let tx = self.conn.transaction()?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM reviews WHERE machine = ?1 AND session_id = ?2 AND author_kind = 'agent' AND status = 'open' AND (?3 IS NULL OR author = ?3)")?;
            stmt.query_map(params![LOCAL_MACHINE, session, author], |row| row.get(0))?.collect::<Result<_, _>>()?
        };
        for id in &ids {
            dismiss_open(&tx, id)?;
        }
        tx.commit()?;
        Ok(ids.len() as u32)
    }

    /// Marks a file's diff as read at `version`, or clears the mark.
    pub fn set_viewed(&mut self, session: &str, path: &str, version: &str, viewed: bool) -> Result<(), ReviewError> {
        if viewed {
            let now = (self.clock)();
            self.conn.execute(
                "INSERT INTO review_viewed (machine, session_id, path, version, at) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (machine, session_id, path) DO UPDATE SET version = excluded.version, at = excluded.at",
                params![LOCAL_MACHINE, session, path, version, now.0],
            )?;
        } else {
            self.conn.execute("DELETE FROM review_viewed WHERE machine = ? AND session_id = ? AND path = ?", params![LOCAL_MACHINE, session, path])?;
        }
        Ok(())
    }

    /// Records that the person looked at the session's reviews now.
    pub fn mark_seen(&mut self, session: &str) -> Result<(), ReviewError> {
        let now = (self.clock)();
        self.conn.execute(
            "INSERT INTO review_seen (machine, session_id, at) VALUES (?, ?, ?) ON CONFLICT (machine, session_id) DO UPDATE SET at = excluded.at",
            params![LOCAL_MACHINE, session, now.0],
        )?;
        Ok(())
    }

    /// Drops what only means something while the session exists: its viewed marks and its seen time. Its reviews stay for `list`.
    pub fn forget_session(&mut self, session: &str) -> Result<(), ReviewError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM review_viewed WHERE machine = ? AND session_id = ?", params![LOCAL_MACHINE, session])?;
        tx.execute("DELETE FROM review_seen WHERE machine = ? AND session_id = ?", params![LOCAL_MACHINE, session])?;
        tx.commit()?;
        Ok(())
    }
}

/// Ends an open review and its open comments as dismissed.
fn dismiss_open(tx: &rusqlite::Transaction<'_>, review: &str) -> Result<(), ReviewError> {
    tx.execute("UPDATE review_comments SET status = 'dismissed' WHERE review_id = ? AND status = 'open'", params![review])?;
    tx.execute("UPDATE reviews SET status = 'dismissed' WHERE id = ? AND status = 'open'", params![review])?;
    Ok(())
}

/// A review with comments ends when none is open: `sent` when a comment went to the agent or was accepted, else `dismissed`.
fn end_review_without_open_comments(tx: &rusqlite::Transaction<'_>, review: &str, now: Timestamp) -> Result<(), ReviewError> {
    let (total, open, handled): (u32, u32, u32) = tx.query_row(
        "SELECT COUNT(*), COALESCE(SUM(status = 'open'), 0), COALESCE(SUM(status IN ('sent', 'accepted')), 0) FROM review_comments WHERE review_id = ?",
        params![review],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if total == 0 || open > 0 {
        return Ok(());
    }
    if handled > 0 {
        tx.execute("UPDATE reviews SET status = 'sent', sent_at = ? WHERE id = ? AND status = 'open'", params![now.0, review])?;
    } else {
        tx.execute("UPDATE reviews SET status = 'dismissed' WHERE id = ? AND status = 'open'", params![review])?;
    }
    Ok(())
}

fn side_text(side: Side) -> &'static str {
    match side {
        Side::Additions => "additions",
        Side::Deletions => "deletions",
    }
}

fn parse_side(text: &str) -> Option<Side> {
    match text {
        "additions" => Some(Side::Additions),
        "deletions" => Some(Side::Deletions),
        _ => None,
    }
}

fn bad(column: usize, what: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, what.into())
}

fn row_to_review(row: &rusqlite::Row<'_>) -> rusqlite::Result<Review> {
    let author_kind: String = row.get(4)?;
    let target: String = row.get(9)?;
    let status: String = row.get(11)?;
    Ok(Review {
        id: row.get(0)?,
        machine: row.get(1)?,
        session: row.get(2)?,
        repo: row.get(3)?,
        author_kind: AuthorKind::parse(&author_kind).ok_or_else(|| bad(4, format!("unknown author kind {author_kind:?}")))?,
        author: row.get(5)?,
        agent: row.get(6)?,
        author_session: row.get(7)?,
        head: row.get(8)?,
        target: serde_json::from_str(&target).map_err(|e| bad(9, format!("unreadable target: {e}")))?,
        summary: row.get(10)?,
        status: ReviewStatus::parse(&status).ok_or_else(|| bad(11, format!("unknown status {status:?}")))?,
        created_at: Timestamp(row.get(12)?),
        sent_at: row.get::<_, Option<i64>>(13)?.map(Timestamp),
        comments: Vec::new(),
    })
}

fn row_to_comment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Comment> {
    let kind: String = row.get(3)?;
    let start_side: Option<String> = row.get(5)?;
    let end_side: Option<String> = row.get(7)?;
    let severity: Option<String> = row.get(12)?;
    let status: String = row.get(13)?;
    Ok(Comment {
        id: row.get(0)?,
        review: row.get(1)?,
        parent: row.get(2)?,
        kind: CommentKind::parse(&kind).ok_or_else(|| bad(3, format!("unknown kind {kind:?}")))?,
        path: row.get(4)?,
        start_side: start_side.as_deref().and_then(parse_side),
        start_line: row.get::<_, Option<u32>>(6)?.unwrap_or(0),
        end_side: end_side.as_deref().and_then(parse_side),
        end_line: row.get::<_, Option<u32>>(8)?.unwrap_or(0),
        quote: row.get(9)?,
        version: row.get(10)?,
        text: row.get(11)?,
        severity: severity.as_deref().map(|s| Severity::parse(s).ok_or_else(|| bad(12, format!("unknown severity {s:?}")))).transpose()?,
        status: CommentStatus::parse(&status).ok_or_else(|| bad(13, format!("unknown status {status:?}")))?,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use gitdiff::Target;

    use super::*;
    use crate::model::NewComment;

    fn store() -> (Store, Arc<AtomicI64>) {
        let now = Arc::new(AtomicI64::new(1_000));
        let clock = now.clone();
        let mut next = 0;
        let store = Store::open_in_memory().unwrap().with_sources(
            move || Timestamp(clock.load(Ordering::SeqCst)),
            move |prefix| {
                next += 1;
                format!("{prefix}{next:08}")
            },
        );
        (store, now)
    }

    fn comment(path: &str, line: u32) -> NewComment {
        NewComment {
            kind: CommentKind::Lines,
            path: Some(path.into()),
            start: Some((Side::Additions, line)),
            end: Some((Side::Additions, line)),
            quote: "+x".into(),
            version: "v1".into(),
            text: "why".into(),
            severity: Severity::Issue,
        }
    }

    fn review(session: &str, author: &str, comments: Vec<NewComment>) -> NewReview {
        NewReview {
            session: session.into(),
            repo: "hay-kot/ktrlr".into(),
            author: author.into(),
            agent: "claude".into(),
            author_session: None,
            head: "abc".into(),
            target: Target::default(),
            summary: "summary".into(),
            comments,
        }
    }

    #[test]
    fn a_put_adds_a_review_and_never_replaces_one() {
        let (mut store, now) = store();
        let first = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        now.store(2_000, Ordering::SeqCst);
        let second = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 2), comment("b.rs", 3)])).unwrap();
        assert_eq!((first.id.as_str(), second.id.as_str()), ("rv-00000001", "rv-00000003"));
        assert_eq!(second.comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["rc-00000004", "rc-00000005"]);
        let state = store.state("s-1").unwrap();
        assert_eq!(state.open.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["rv-00000001", "rv-00000003"], "oldest first");
        assert_eq!(store.summary("s-1").unwrap().open, 3);
    }

    #[test]
    fn a_review_keeps_what_was_put() {
        let (mut store, _) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 7)])).unwrap();
        let read = store.get(&put.id).unwrap();
        assert_eq!(put, read);
        assert_eq!((read.machine.as_str(), read.status, read.author_kind, read.sent_at), ("local", ReviewStatus::Open, AuthorKind::Agent, None));
        let c = &read.comments[0];
        assert_eq!((c.start_side, c.start_line, c.end_line, c.severity, c.status), (Some(Side::Additions), 7, 7, Some(Severity::Issue), CommentStatus::Open));
    }

    #[test]
    fn file_and_review_comments_have_no_lines() {
        let (mut store, _) = store();
        let file = NewComment { kind: CommentKind::File, start: None, end: None, quote: String::new(), ..comment("a.rs", 0) };
        let put = store.insert_agent_review(review("s-1", "claude", vec![file])).unwrap();
        let c = &put.comments[0];
        assert_eq!((c.kind, c.start_side, c.start_line, c.end_side, c.end_line), (CommentKind::File, None, 0, None, 0));
    }

    #[test]
    fn dismissing_the_last_open_comment_ends_the_review_and_keeps_every_row() {
        let (mut store, _) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1), comment("a.rs", 2)])).unwrap();
        store.dismiss_comment("s-1", &put.comments[0].id).unwrap();
        assert_eq!(store.get(&put.id).unwrap().status, ReviewStatus::Open);
        assert_eq!(store.summary("s-1").unwrap().open, 1);
        store.dismiss_comment("s-1", &put.comments[1].id).unwrap();
        store.dismiss_comment("s-1", &put.comments[1].id).unwrap();
        let ended = store.get(&put.id).unwrap();
        assert_eq!(ended.status, ReviewStatus::Dismissed);
        assert!(ended.comments.iter().all(|c| c.status == CommentStatus::Dismissed));
        assert!(store.state("s-1").unwrap().open.is_empty());
    }

    #[test]
    fn a_comment_of_another_session_is_not_found() {
        let (mut store, _) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        assert!(matches!(store.dismiss_comment("s-2", &put.comments[0].id), Err(ReviewError::NotFound(_))));
        assert!(matches!(store.dismiss_review("s-2", &put.id), Err(ReviewError::NotFound(_))));
        assert!(matches!(store.dismiss_comment("s-1", "rc-nope"), Err(ReviewError::NotFound(_))));
        assert_eq!(store.get(&put.id).unwrap().status, ReviewStatus::Open);
    }

    #[test]
    fn dismissing_a_review_dismisses_its_open_comments_and_keeps_the_rows() {
        let (mut store, _) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        store.dismiss_review("s-1", &put.id).unwrap();
        let read = store.get(&put.id).unwrap();
        assert_eq!((read.status, read.comments[0].status), (ReviewStatus::Dismissed, CommentStatus::Dismissed));
        store.dismiss_review("s-1", &put.id).unwrap();
    }

    #[test]
    fn a_review_with_only_a_summary_stays_open_until_it_is_dismissed() {
        let (mut store, _) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![])).unwrap();
        assert_eq!(store.state("s-1").unwrap().open.len(), 1);
        assert_eq!(store.summary("s-1").unwrap().open, 0);
        store.dismiss_review("s-1", &put.id).unwrap();
        assert!(store.state("s-1").unwrap().open.is_empty());
    }

    #[test]
    fn clear_dismisses_by_author_and_keeps_the_rows() {
        let (mut store, _) = store();
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 2)])).unwrap();
        store.insert_agent_review(review("s-1", "codex", vec![comment("a.rs", 3)])).unwrap();
        store.insert_agent_review(review("s-2", "claude", vec![comment("a.rs", 4)])).unwrap();
        assert_eq!(store.clear("s-1", Some("claude")).unwrap(), 2);
        assert_eq!(store.state("s-1").unwrap().open.len(), 1);
        assert_eq!(store.clear("s-1", None).unwrap(), 1);
        assert_eq!(store.clear("s-1", None).unwrap(), 0);
        assert_eq!(store.state("s-2").unwrap().open.len(), 1, "another session is untouched");
        let all = store.list(&ListFilter { session: Some("s-1".into()), ..ListFilter::default() }).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|r| r.status == ReviewStatus::Dismissed));
    }

    #[test]
    fn list_filters_by_repo_status_and_author_newest_first() {
        let (mut store, now) = store();
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        now.store(2_000, Ordering::SeqCst);
        let other_repo = NewReview { repo: "a/b".into(), ..review("s-2", "codex", vec![]) };
        store.insert_agent_review(other_repo).unwrap();
        now.store(3_000, Ordering::SeqCst);
        let newest = store.insert_agent_review(review("s-3", "claude", vec![])).unwrap();
        store.clear("s-3", None).unwrap();

        let by_repo = |status: Vec<ReviewStatus>| ListFilter { repo: Some("hay-kot/ktrlr".into()), status, ..ListFilter::default() };
        let all = store.list(&by_repo(vec![])).unwrap();
        assert_eq!(all.iter().map(|r| r.session.as_str()).collect::<Vec<_>>(), ["s-3", "s-1"]);
        assert_eq!(store.list(&by_repo(vec![ReviewStatus::Dismissed])).unwrap()[0].id, newest.id);
        assert_eq!(store.list(&by_repo(vec![ReviewStatus::Sent])).unwrap().len(), 0);
        let codex = store.list(&ListFilter { author: Some("codex".into()), ..ListFilter::default() }).unwrap();
        assert_eq!(codex.len(), 1);
        assert_eq!(store.list(&ListFilter { limit: Some(1), ..ListFilter::default() }).unwrap().len(), 1);
    }

    #[test]
    fn reviews_stay_listable_after_the_session_is_forgotten() {
        let (mut store, _) = store();
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        store.set_viewed("s-1", "a.rs", "v1", true).unwrap();
        store.mark_seen("s-1").unwrap();
        store.forget_session("s-1").unwrap();
        let state = store.state("s-1").unwrap();
        assert!(state.viewed.is_empty());
        assert!(state.unseen, "the seen time went with the session");
        let history = store.list(&ListFilter { repo: Some("hay-kot/ktrlr".into()), ..ListFilter::default() }).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].comments.len(), 1);
    }

    #[test]
    fn a_review_is_unseen_until_the_person_looks() {
        let (mut store, now) = store();
        assert!(!store.state("s-1").unwrap().unseen);
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        assert!(store.state("s-1").unwrap().unseen);
        assert_eq!(store.summaries().unwrap(), vec![Summary { machine: "local".into(), session: "s-1".into(), open: 1, unseen: true }]);
        now.store(1_500, Ordering::SeqCst);
        store.mark_seen("s-1").unwrap();
        assert!(!store.state("s-1").unwrap().unseen);
        now.store(2_000, Ordering::SeqCst);
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 2)])).unwrap();
        assert!(store.state("s-1").unwrap().unseen);
        store.clear("s-1", None).unwrap();
        assert!(!store.state("s-1").unwrap().unseen, "a dismissed review is not news");
        assert!(store.summaries().unwrap().is_empty());
    }

    #[test]
    fn viewed_marks_follow_the_version() {
        let (mut store, _) = store();
        store.set_viewed("s-1", "b.rs", "v1", true).unwrap();
        store.set_viewed("s-1", "a.rs", "v1", true).unwrap();
        store.set_viewed("s-1", "a.rs", "v2", true).unwrap();
        store.set_viewed("s-1", "b.rs", "v1", false).unwrap();
        assert_eq!(store.state("s-1").unwrap().viewed, vec![Viewed { path: "a.rs".into(), version: "v2".into() }]);
        assert!(store.state("s-2").unwrap().viewed.is_empty());
    }

    #[test]
    fn a_database_opens_twice_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reviews.db");
        let id = {
            let mut store = Store::open(&path).unwrap();
            store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap().id
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(store.get(&id).unwrap().comments.len(), 1);
    }

    #[test]
    fn a_database_from_a_newer_ktrl_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reviews.db");
        Store::open(&path).unwrap();
        Connection::open(&path).unwrap().pragma_update(None, "user_version", MIGRATIONS.len() as u32 + 1).unwrap();
        assert!(matches!(Store::open(&path), Err(ReviewError::TooNew)));
    }

    #[test]
    fn ids_have_a_prefix_and_eight_characters() {
        let id = new_id("rv-");
        assert!(id.starts_with("rv-") && id.len() == 11 && id[3..].bytes().all(|b| ID_ALPHABET.contains(&b)));
        assert_ne!(new_id("rv-"), new_id("rv-"));
    }
}
