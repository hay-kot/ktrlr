use std::path::Path;

use gitdiff::Side;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::model::{
    AuthorKind, Comment, CommentKind, CommentStatus, Description, DocRef, LOCAL_MACHINE, ListFilter, NewDraftComment, NewReview, Reply, Review, ReviewError, ReviewState, ReviewStatus, Severity,
    Standing, Subject, Summary, Timestamp, Viewed,
};

pub(crate) const REVIEW_PREFIX: &str = "rv-";
pub(crate) const COMMENT_PREFIX: &str = "rc-";

/// Each entry upgrades the schema by one `user_version`.
const MIGRATIONS: &[&str] = &[
    "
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
",
    "
ALTER TABLE review_comments ADD COLUMN target TEXT;
",
    "
ALTER TABLE reviews ADD COLUMN subject TEXT NOT NULL DEFAULT 'diff';
ALTER TABLE reviews ADD COLUMN project TEXT;
ALTER TABLE reviews ADD COLUMN doc_path TEXT;
DROP INDEX reviews_one_draft;
CREATE UNIQUE INDEX reviews_one_draft ON reviews(machine, session_id) WHERE status = 'draft' AND subject = 'diff';
CREATE UNIQUE INDEX reviews_one_doc_draft ON reviews(machine, project, doc_path) WHERE status = 'draft' AND subject = 'doc';
CREATE INDEX reviews_doc ON reviews(machine, project, doc_path, status, created_at);
",
    "
ALTER TABLE review_comments ADD COLUMN created_at INTEGER;
",
    "
ALTER TABLE review_comments ADD COLUMN region TEXT;
",
    "
ALTER TABLE review_comments ADD COLUMN anchor TEXT;
",
    "
ALTER TABLE reviews ADD COLUMN cloud TEXT;
ALTER TABLE reviews ADD COLUMN remote_id TEXT;
ALTER TABLE review_comments ADD COLUMN cloud TEXT;
ALTER TABLE review_comments ADD COLUMN remote_id TEXT;
CREATE INDEX reviews_remote ON reviews(machine, project, doc_path, remote_id) WHERE remote_id IS NOT NULL;
",
    "
ALTER TABLE reviews ADD COLUMN description TEXT NOT NULL DEFAULT '';
",
    "
CREATE TABLE review_posts (
  comment_id TEXT NOT NULL REFERENCES review_comments(id) ON DELETE CASCADE,
  forge TEXT NOT NULL, host TEXT NOT NULL, repo TEXT NOT NULL, pr INTEGER NOT NULL,
  review_id INTEGER NOT NULL, remote_id TEXT, commit_sha TEXT NOT NULL, posted_at INTEGER NOT NULL,
  PRIMARY KEY (comment_id, host, repo, pr)
);
",
    "
ALTER TABLE reviews ADD COLUMN branch TEXT NOT NULL DEFAULT '';
ALTER TABLE reviews ADD COLUMN description_cleared_at INTEGER;
",
];

pub(crate) const REVIEW_COLUMNS: &str = "id, machine, session_id, repo, author_kind, author, agent, author_session, head, target, summary, status, created_at, sent_at, subject, project, doc_path";
/// What `row_to_review` reads: the inserted columns, `cloud`, which only a pulled Ktrlr Cloud thread writes, and
/// `description`, which only an agent's review of a diff writes.
pub(crate) const REVIEW_SELECT: &str =
    "id, machine, session_id, repo, author_kind, author, agent, author_session, head, target, summary, status, created_at, sent_at, subject, project, doc_path, cloud, description";
pub(crate) const COMMENT_COLUMNS: &str = "id, review_id, parent_id, kind, path, start_side, start_line, end_side, end_line, quote, version, text, severity, status, target, created_at";
/// What `row_to_comment` reads: the inserted columns, `region`, which only a Drive image's comment writes, `anchor`,
/// which only a Drive HTML document's comment writes, and `cloud`, which only a pulled Ktrlr Cloud comment writes.
pub(crate) const COMMENT_SELECT: &str =
    "id, review_id, parent_id, kind, path, start_side, start_line, end_side, end_line, quote, version, text, severity, status, target, created_at, region, anchor, cloud";
/// The label of the person's draft. Their replies read "My reply" in the text the agent gets.
pub(crate) const PERSON: &str = "me";
/// The rows whose description shows for session ?2 on branch ?3: an agent's review of the diff with a description nobody
/// cleared, written on that branch or before reviews recorded one (`''`, which also stands for a detached HEAD).
const DESCRIBED: &str = "machine = ?1 AND session_id = ?2 AND subject = 'diff' AND author_kind = 'agent' AND description != ''
     AND description_cleared_at IS NULL AND (branch = ?3 OR branch = '')";
/// How many earlier rounds `state` reads back.
const EARLIER_ROUNDS: usize = 20;

/// The reviews of one machine.
pub struct Store {
    pub(crate) conn: Connection,
    pub(crate) clock: Box<dyn Fn() -> Timestamp + Send>,
    pub(crate) ids: Box<dyn FnMut(&str) -> String + Send>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, ReviewError> {
        let conn = ktrlr_kernel::db::open(path, MIGRATIONS)?;
        Ok(Store { conn, clock: Box::new(Timestamp::now), ids: Box::new(ktrlr_kernel::random_id) })
    }

    pub fn open_in_memory() -> Result<Self, ReviewError> {
        let conn = ktrlr_kernel::db::open_in_memory(MIGRATIONS)?;
        Ok(Store { conn, clock: Box::new(Timestamp::now), ids: Box::new(ktrlr_kernel::random_id) })
    }

    /// Replaces the clock and the id source. Tests use it to get the same ids and times every run.
    pub fn with_sources(mut self, clock: impl Fn() -> Timestamp + Send + 'static, ids: impl FnMut(&str) -> String + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self.ids = Box::new(ids);
        self
    }

    /// Stores an agent's review as a new `open` review. It supersedes what is still open of the same author's earlier
    /// reviews of the session (`supersede_earlier_rounds`); other authors' reviews stay as they are, and no row is deleted.
    pub fn insert_agent_review(&mut self, new: NewReview) -> Result<Review, ReviewError> {
        let id = (self.ids)(REVIEW_PREFIX);
        let created_at = (self.clock)();
        let comment_ids: Vec<String> = new.comments.iter().map(|_| (self.ids)(COMMENT_PREFIX)).collect();
        let tx = self.conn.transaction()?;
        supersede_earlier_rounds(&tx, &new.session, &new.author, created_at)?;
        let target = serde_json::to_string(&new.target).expect("a target serializes");
        tx.execute(
            &format!("INSERT INTO reviews ({REVIEW_COLUMNS}, description, branch) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, 'diff', NULL, NULL, ?, ?)"),
            params![
                id,
                LOCAL_MACHINE,
                new.session,
                new.repo,
                AuthorKind::Agent.as_str(),
                new.author,
                new.agent,
                new.author_session,
                new.head,
                target,
                new.summary,
                ReviewStatus::Open.as_str(),
                created_at.0,
                new.description,
                new.branch
            ],
        )?;
        for (seq, (comment, comment_id)) in new.comments.iter().zip(&comment_ids).enumerate() {
            let (start_side, start_line) = comment.start.map_or((None, 0), |(side, line)| (Some(side_text(side)), line));
            let (end_side, end_line) = comment.end.map_or((None, 0), |(side, line)| (Some(side_text(side)), line));
            tx.execute(
                &format!("INSERT INTO review_comments ({COMMENT_COLUMNS}, seq) VALUES (?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)"),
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
                    created_at.0,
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
            .query_row(&format!("SELECT {REVIEW_SELECT} FROM reviews WHERE id = ?"), params![id], row_to_review)
            .optional()?
            .ok_or_else(|| ReviewError::NotFound(format!("no review {id}")))?;
        review.comments = self.comments(&review.id)?;
        Ok(review)
    }

    fn comments(&self, review_id: &str) -> Result<Vec<Comment>, ReviewError> {
        let mut stmt = self.conn.prepare_cached(&format!("SELECT {COMMENT_SELECT} FROM review_comments WHERE review_id = ? ORDER BY seq ASC"))?;
        let rows = stmt.query_map(params![review_id], row_to_comment)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn with_comments(&self, reviews: Vec<Review>) -> Result<Vec<Review>, ReviewError> {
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
        let mut clauses = vec!["machine = ?".to_owned(), "subject = 'diff'".to_owned()];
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
        let mut stmt = self.conn.prepare(&format!("SELECT {REVIEW_SELECT} FROM reviews WHERE {} ORDER BY created_at DESC, id DESC {limit}", clauses.join(" AND ")))?;
        let reviews = stmt.query_map(params_from_iter(args), row_to_review)?.collect::<Result<Vec<_>, _>>()?;
        self.with_comments(reviews)
    }

    /// What a session's review view reads: the draft, the open agent reviews, the viewed files, whether something new waits
    /// and the description of `branch`, the branch the session's checkout is on now (None for a detached HEAD).
    pub fn state(&self, session: &str, branch: Option<&str>) -> Result<ReviewState, ReviewError> {
        let in_session = |status: ReviewStatus| ListFilter { session: Some(session.to_owned()), status: vec![status], ..ListFilter::default() };
        let draft = self.list(&in_session(ReviewStatus::Draft))?.into_iter().next();
        let mut open = self.list(&in_session(ReviewStatus::Open))?;
        open.retain(|review| review.author_kind == AuthorKind::Agent);
        open.reverse();
        let replies = self.replies_under(&open)?;
        for review in &mut open {
            review.comments.retain(|c| c.parent.is_none());
        }
        let mut stmt = self.conn.prepare("SELECT path, version FROM review_viewed WHERE machine = ? AND session_id = ? ORDER BY path")?;
        let viewed = stmt.query_map(params![LOCAL_MACHINE, session], |row| Ok(Viewed { path: row.get(0)?, version: row.get(1)? }))?.collect::<Result<_, _>>()?;
        let earlier = self.earlier_rounds(session)?;
        Ok(ReviewState {
            machine: LOCAL_MACHINE.to_owned(),
            session: session.to_owned(),
            draft,
            open,
            replies,
            viewed,
            earlier,
            unseen: self.unseen(session)?,
            description: self.description(session, branch)?,
        })
    }

    /// The newest description written on `branch`, or on no known branch, that nobody cleared. A session's checkout can
    /// switch branches, so a description written on another branch of the same session never shows.
    fn description(&self, session: &str, branch: Option<&str>) -> Result<Option<Description>, ReviewError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT id, author, agent, head, created_at, description, branch FROM reviews
                     WHERE {DESCRIBED} ORDER BY created_at DESC, rowid DESC LIMIT 1"
                ),
                params![LOCAL_MACHINE, session, branch.unwrap_or("")],
                |row| {
                    Ok(Description {
                        review: row.get(0)?,
                        author: row.get(1)?,
                        agent: row.get(2)?,
                        head: row.get(3)?,
                        created_at: Timestamp(row.get(4)?),
                        text: row.get(5)?,
                        branch: row.get(6)?,
                        standing: Standing::default(),
                    })
                },
            )
            .optional()?)
    }

    /// Hides the descriptions that `state` would show for `branch`, so none comes back from an older review. The text stays
    /// in the rows for `list`. Returns how many it hid.
    pub fn clear_description(&mut self, session: &str, branch: Option<&str>) -> Result<u32, ReviewError> {
        let now = (self.clock)();
        let hidden = self.conn.execute(&format!("UPDATE reviews SET description_cleared_at = ?4 WHERE {DESCRIBED}"), params![LOCAL_MACHINE, session, branch.unwrap_or(""), now.0])?;
        Ok(hidden as u32)
    }

    /// The agent reviews of the session with superseded comments, or superseded whole, newest first, each holding only
    /// its superseded comments. The newest `EARLIER_ROUNDS` are enough to read back; `list` has the rest.
    fn earlier_rounds(&self, session: &str) -> Result<Vec<Review>, ReviewError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {REVIEW_SELECT} FROM reviews r WHERE machine = ?1 AND session_id = ?2 AND subject = 'diff' AND author_kind = 'agent'
               AND (status = 'superseded' OR EXISTS (SELECT 1 FROM review_comments c WHERE c.review_id = r.id AND c.status = 'superseded' AND c.parent_id IS NULL))
             ORDER BY created_at DESC, id DESC LIMIT {EARLIER_ROUNDS}"
        ))?;
        let reviews = stmt.query_map(params![LOCAL_MACHINE, session], row_to_review)?.collect::<Result<Vec<_>, _>>()?;
        let mut reviews = self.with_comments(reviews)?;
        for review in &mut reviews {
            review.comments.retain(|c| c.parent.is_none() && c.status == CommentStatus::Superseded);
        }
        Ok(reviews)
    }

    /// The answers under the open comments of `open`, oldest first. The person's unsent replies are left out: they are in the draft.
    fn replies_under(&self, open: &[Review]) -> Result<Vec<Reply>, ReviewError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COMMENT_SELECT} FROM review_comments WHERE parent_id = ? AND status IN ('open', 'sent') AND review_id IN (SELECT id FROM reviews WHERE status != 'draft')"
        ))?;
        let mut replies = Vec::new();
        for root in open.iter().flat_map(|review| &review.comments).filter(|c| c.parent.is_none() && c.status == CommentStatus::Open) {
            for comment in stmt.query_map(params![root.id], row_to_comment)?.collect::<Result<Vec<_>, _>>()? {
                let (author_kind, author, agent): (String, String, String) =
                    self.conn.query_row("SELECT author_kind, author, agent FROM reviews WHERE id = ?", params![comment.review], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
                let author_kind = AuthorKind::parse(&author_kind).ok_or_else(|| bad(0, format!("unknown author kind {author_kind:?}")))?;
                replies.push(Reply { comment, author_kind, author, agent });
            }
        }
        replies.sort_by(|a, b| a.comment.created_at.cmp(&b.comment.created_at).then_with(|| a.comment.id.cmp(&b.comment.id)));
        Ok(replies)
    }

    fn unseen(&self, session: &str) -> Result<bool, ReviewError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM reviews r WHERE r.machine = ?1 AND r.session_id = ?2 AND r.subject = 'diff' AND r.author_kind = 'agent' AND r.status = 'open'
               AND MAX(r.created_at, COALESCE((SELECT MAX(c.created_at) FROM review_comments c WHERE c.review_id = r.id AND c.status = 'open'), 0))
                 > COALESCE((SELECT at FROM review_seen WHERE machine = ?1 AND session_id = ?2), 0))",
            params![LOCAL_MACHINE, session],
            |row| row.get(0),
        )?)
    }

    /// The counts the session tree shows for one session.
    pub fn summary(&self, session: &str) -> Result<Summary, ReviewError> {
        let open: u32 = self.conn.query_row(
            "SELECT COUNT(*) FROM review_comments c JOIN reviews r ON r.id = c.review_id
             WHERE r.machine = ? AND r.session_id = ? AND r.subject = 'diff' AND r.author_kind = 'agent' AND r.status = 'open' AND c.status = 'open' AND c.parent_id IS NULL",
            params![LOCAL_MACHINE, session],
            |row| row.get(0),
        )?;
        Ok(Summary { machine: LOCAL_MACHINE.to_owned(), session: session.to_owned(), open, unseen: self.unseen(session)? })
    }

    /// The summary of every session that has something waiting, for the `reviews` snapshot.
    pub fn summaries(&self) -> Result<Vec<Summary>, ReviewError> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT session_id FROM reviews WHERE machine = ? AND subject = 'diff' AND author_kind = 'agent' AND status = 'open' ORDER BY session_id")?;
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

    /// Adds a person's comment to the session's draft and returns its id. The first comment starts the draft; a session has one.
    /// A reply (`parent`) must answer an open comment of an open agent review in the session, and takes its file and lines.
    pub fn add_draft_comment(&mut self, new: NewDraftComment) -> Result<String, ReviewError> {
        let now = (self.clock)();
        let comment_id = (self.ids)(COMMENT_PREFIX);
        let fresh_draft = (self.ids)(REVIEW_PREFIX);
        let tx = self.conn.transaction()?;
        let (kind, path, start, end, target) = match &new.parent {
            Some(parent) => {
                let (answered, target) = open_agent_comment(&tx, &new.session, parent)?;
                let span = |side: Option<Side>, line: u32| side.map(|side| (side, line));
                (answered.kind, answered.path, span(answered.start_side, answered.start_line), span(answered.end_side, answered.end_line), target)
            }
            None => (new.kind, new.path.clone(), new.start, new.end, serde_json::to_string(&new.target).expect("a target serializes")),
        };
        let draft = match draft_of(&tx, &new.session)? {
            Some(draft) => draft,
            None => {
                tx.execute(
                    &format!("INSERT INTO reviews ({REVIEW_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, '', NULL, ?, ?, '', ?, ?, NULL, 'diff', NULL, NULL)"),
                    params![fresh_draft, LOCAL_MACHINE, new.session, new.repo, AuthorKind::Human.as_str(), PERSON, new.head, target, ReviewStatus::Draft.as_str(), now.0],
                )?;
                fresh_draft
            }
        };
        let seq: i64 = tx.query_row("SELECT COALESCE(MAX(seq), -1) + 1 FROM review_comments WHERE review_id = ?", params![draft], |row| row.get(0))?;
        let (start_side, start_line) = start.map_or((None, 0), |(side, line)| (Some(side_text(side)), line));
        let (end_side, end_line) = end.map_or((None, 0), |(side, line)| (Some(side_text(side)), line));
        tx.execute(
            &format!("INSERT INTO review_comments ({COMMENT_COLUMNS}, seq) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?)"),
            params![comment_id, draft, new.parent, kind.as_str(), path, start_side, start_line, end_side, end_line, new.quote, new.version, new.text, CommentStatus::Open.as_str(), target, now.0, seq],
        )?;
        tx.commit()?;
        Ok(comment_id)
    }

    /// Adds an agent's answer to a comment of one of its reviews in the session and returns it. The answer joins the
    /// thread of the root comment: it sits in the root's review, so it has that review's author and agent, and it takes the
    /// root's file and lines. The root and its review become `open` again, which brings a comment the person already sent back to
    /// the diff pane, because the answer is news to the person. Only a root can be answered, and a dismissed one cannot.
    pub fn add_agent_reply(&mut self, session: &str, parent: &str, text: &str) -> Result<Comment, ReviewError> {
        let now = (self.clock)();
        let comment_id = (self.ids)(COMMENT_PREFIX);
        let tx = self.conn.transaction()?;
        let root = tx
            .query_row(
                &format!(
                    "SELECT {COMMENT_SELECT} FROM review_comments WHERE id = ?1
                       AND review_id IN (SELECT id FROM reviews WHERE machine = ?2 AND session_id = ?3 AND subject = 'diff' AND author_kind = 'agent')"
                ),
                params![parent, LOCAL_MACHINE, session],
                row_to_comment,
            )
            .optional()?
            .ok_or_else(|| ReviewError::NotFound(format!("no comment {parent} of an agent review in session {session}")))?;
        if root.parent.is_some() {
            return Err(ReviewError::Invalid(format!("comment {parent} is a reply: answer the comment it replies to ({})", root.parent.as_deref().unwrap_or_default())));
        }
        if root.status == CommentStatus::Dismissed {
            return Err(ReviewError::Conflict(format!("comment {parent} is dismissed: it takes no reply")));
        }
        if root.status == CommentStatus::Superseded {
            return Err(ReviewError::Conflict(format!("comment {parent} was replaced by a later review from the same author: it takes no reply")));
        }
        let seq: i64 = tx.query_row("SELECT COALESCE(MAX(seq), -1) + 1 FROM review_comments WHERE review_id = ?", params![root.review], |row| row.get(0))?;
        let (start_side, end_side) = (root.start_side.map(side_text), root.end_side.map(side_text));
        tx.execute(
            &format!("INSERT INTO review_comments ({COMMENT_COLUMNS}, seq) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?)"),
            params![
                comment_id,
                root.review,
                root.id,
                root.kind.as_str(),
                root.path,
                start_side,
                root.start_line,
                end_side,
                root.end_line,
                root.quote,
                root.version,
                text,
                CommentStatus::Open.as_str(),
                now.0,
                seq
            ],
        )?;
        tx.execute("UPDATE review_comments SET status = 'open' WHERE id = ?", params![root.id])?;
        tx.execute("UPDATE reviews SET status = 'open' WHERE id = ?", params![root.review])?;
        let reply = tx.query_row(&format!("SELECT {COMMENT_SELECT} FROM review_comments WHERE id = ?"), params![comment_id], row_to_comment)?;
        tx.commit()?;
        Ok(reply)
    }

    /// Replaces the text of a comment in the session's draft.
    pub fn edit_draft_comment(&mut self, session: &str, id: &str, text: &str) -> Result<(), ReviewError> {
        let changed = self.conn.execute(
            "UPDATE review_comments SET text = ?1 WHERE id = ?2 AND status = 'open'
               AND review_id IN (SELECT id FROM reviews WHERE machine = ?3 AND session_id = ?4 AND subject = 'diff' AND status = 'draft')",
            params![text, id, LOCAL_MACHINE, session],
        )?;
        if changed == 0 {
            return Err(not_in_draft(session, id));
        }
        Ok(())
    }

    /// Deletes a comment of the session's draft: it was never sent, so nothing keeps it. The draft goes with its last comment.
    pub fn delete_draft_comment(&mut self, session: &str, id: &str) -> Result<(), ReviewError> {
        let tx = self.conn.transaction()?;
        let deleted = tx.execute(
            "DELETE FROM review_comments WHERE id = ?1 AND status = 'open'
               AND review_id IN (SELECT id FROM reviews WHERE machine = ?2 AND session_id = ?3 AND subject = 'diff' AND status = 'draft')",
            params![id, LOCAL_MACHINE, session],
        )?;
        if deleted == 0 {
            return Err(not_in_draft(session, id));
        }
        drop_empty_drafts(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Records that the agent got these comments: the draft's become `sent` and the draft with them, and the agent comments
    /// become `sent`, which ends a review with none left open. A draft comment written after the text was made stays open in
    /// a new draft, so it is never marked sent unread.
    pub fn mark_sent(&mut self, session: &str, draft_comments: &[String], agent_comments: &[String]) -> Result<(), ReviewError> {
        let now = (self.clock)();
        let fresh_draft = (self.ids)(REVIEW_PREFIX);
        let tx = self.conn.transaction()?;
        let mut ended = Vec::new();
        for id in agent_comments {
            let review: Option<String> = tx
                .query_row(
                    "SELECT review_id FROM review_comments WHERE id = ?1 AND status = 'open'
                       AND review_id IN (SELECT id FROM reviews WHERE machine = ?2 AND session_id = ?3 AND subject = 'diff' AND author_kind = 'agent')",
                    params![id, LOCAL_MACHINE, session],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(review) = review {
                tx.execute("UPDATE review_comments SET status = 'sent' WHERE id = ?", params![id])?;
                tx.execute("UPDATE review_comments SET status = 'sent' WHERE parent_id = ? AND review_id = ? AND status = 'open'", params![id, review])?;
                ended.push(review);
            }
        }
        ended.sort();
        ended.dedup();
        for review in &ended {
            end_review_without_open_comments(&tx, review, now)?;
        }
        if let Some(draft) = draft_of(&tx, session)? {
            let mut sent = 0;
            for id in draft_comments {
                sent += tx.execute("UPDATE review_comments SET status = 'sent' WHERE id = ? AND review_id = ? AND status = 'open'", params![id, draft])?;
            }
            if sent > 0 {
                tx.execute("UPDATE reviews SET status = 'sent', sent_at = ? WHERE id = ?", params![now.0, draft])?;
                let left: u32 = tx.query_row("SELECT COUNT(*) FROM review_comments WHERE review_id = ? AND status = 'open'", params![draft], |row| row.get(0))?;
                if left > 0 {
                    tx.execute(
                        &format!(
                            "INSERT INTO reviews ({REVIEW_COLUMNS}) SELECT ?1, machine, session_id, repo, author_kind, author, agent, author_session, head, target, summary, 'draft', ?2, NULL, subject, project, doc_path FROM reviews WHERE id = ?3"
                        ),
                        params![fresh_draft, now.0, draft],
                    )?;
                    tx.execute("UPDATE review_comments SET review_id = ? WHERE review_id = ? AND status = 'open'", params![fresh_draft, draft])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Dismisses one comment of an agent's review in the session. The review ends once none of its comments is open. Dismissing a comment twice changes nothing.
    pub fn dismiss_comment(&mut self, session: &str, id: &str) -> Result<(), ReviewError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let review: String = tx
            .query_row(
                "SELECT r.id FROM review_comments c JOIN reviews r ON r.id = c.review_id
                 WHERE c.id = ? AND r.machine = ? AND r.session_id = ? AND r.subject = 'diff' AND r.author_kind = 'agent'",
                params![id, LOCAL_MACHINE, session],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| ReviewError::NotFound(format!("no comment {id} of an agent review in session {session}")))?;
        tx.execute("UPDATE review_comments SET status = 'dismissed' WHERE id = ? AND status = 'open'", params![id])?;
        tx.execute("UPDATE review_comments SET status = 'dismissed' WHERE parent_id = ? AND review_id = ? AND status = 'open'", params![id, review])?;
        drop_replies(&tx, "parent_id = ?", id)?;
        end_review_without_open_comments(&tx, &review, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Dismisses one agent review of the session and its open comments. A review that already ended stays as it is.
    pub fn dismiss_review(&mut self, session: &str, id: &str) -> Result<(), ReviewError> {
        let tx = self.conn.transaction()?;
        let found: Option<String> = tx
            .query_row("SELECT status FROM reviews WHERE id = ? AND machine = ? AND session_id = ? AND subject = 'diff' AND author_kind = 'agent'", params![id, LOCAL_MACHINE, session], |row| {
                row.get(0)
            })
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
            let mut stmt =
                tx.prepare("SELECT id FROM reviews WHERE machine = ?1 AND session_id = ?2 AND subject = 'diff' AND author_kind = 'agent' AND status = 'open' AND (?3 IS NULL OR author = ?3)")?;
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
        self.conn
            .execute("INSERT INTO review_seen (machine, session_id, at) VALUES (?, ?, ?) ON CONFLICT (machine, session_id) DO UPDATE SET at = excluded.at", params![LOCAL_MACHINE, session, now.0])?;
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

fn not_in_draft(session: &str, id: &str) -> ReviewError {
    ReviewError::NotFound(format!("no unsent comment {id} in session {session}'s draft"))
}

/// The id of the session's draft, if it has one.
fn draft_of(tx: &rusqlite::Transaction<'_>, session: &str) -> Result<Option<String>, ReviewError> {
    Ok(tx.query_row("SELECT id FROM reviews WHERE machine = ? AND session_id = ? AND subject = 'diff' AND status = 'draft'", params![LOCAL_MACHINE, session], |row| row.get(0)).optional()?)
}

/// An agent comment a person replies to, with its review's target: it must be open in an open review of the session.
fn open_agent_comment(tx: &rusqlite::Transaction<'_>, session: &str, id: &str) -> Result<(Comment, String), ReviewError> {
    let found = tx
        .query_row(
            &format!(
                "SELECT {COMMENT_SELECT} FROM review_comments WHERE id = ?1
                   AND review_id IN (SELECT id FROM reviews WHERE machine = ?2 AND session_id = ?3 AND subject = 'diff' AND author_kind = 'agent')"
            ),
            params![id, LOCAL_MACHINE, session],
            row_to_comment,
        )
        .optional()?
        .ok_or_else(|| ReviewError::NotFound(format!("no comment {id} of an agent review in session {session}")))?;
    let (status, target): (String, String) = tx.query_row("SELECT status, target FROM reviews WHERE id = ?", params![found.review], |row| Ok((row.get(0)?, row.get(1)?)))?;
    if found.status != CommentStatus::Open || status != ReviewStatus::Open.as_str() {
        return Err(ReviewError::Conflict(format!("comment {id} is {}: reply only to an open comment", found.status.as_str())));
    }
    Ok((found, target))
}

/// Deletes the unsent replies to the agent comments that `parents` (a clause on `parent_id` with one parameter) picks: the
/// comment they answer is gone from the review, so they would answer nothing. A draft left empty goes too.
fn drop_replies(tx: &rusqlite::Transaction<'_>, parents: &str, param: &str) -> Result<(), ReviewError> {
    tx.execute(&format!("DELETE FROM review_comments WHERE {parents} AND status = 'open' AND review_id IN (SELECT id FROM reviews WHERE status = 'draft')"), params![param])?;
    drop_empty_drafts(tx)
}

pub(crate) fn drop_empty_drafts(tx: &rusqlite::Transaction<'_>) -> Result<(), ReviewError> {
    tx.execute("DELETE FROM reviews WHERE status = 'draft' AND NOT EXISTS (SELECT 1 FROM review_comments WHERE review_id = reviews.id)", [])?;
    Ok(())
}

/// A new round from `author` replaces what is still open of its earlier rounds in the session, so a send carries only the
/// latest findings: the open comments and the agent's open replies under them become `superseded`, and a review left with
/// nothing open ends. A comment the person has an unsent reply to stays open, since the reply would otherwise answer nothing.
/// Rounds are told apart by the author label alone: a re-review usually runs in a fresh session, so `author_session` differs.
fn supersede_earlier_rounds(tx: &rusqlite::Transaction<'_>, session: &str, author: &str, now: Timestamp) -> Result<(), ReviewError> {
    let earlier: Vec<String> = {
        let mut stmt = tx.prepare("SELECT id FROM reviews WHERE machine = ? AND session_id = ? AND subject = 'diff' AND author_kind = 'agent' AND author = ? AND status = 'open'")?;
        stmt.query_map(params![LOCAL_MACHINE, session, author], |row| row.get(0))?.collect::<Result<_, _>>()?
    };
    for review in &earlier {
        tx.execute(
            "UPDATE review_comments SET status = 'superseded' WHERE review_id = ?1 AND status = 'open' AND parent_id IS NULL
               AND id NOT IN (SELECT parent_id FROM review_comments WHERE parent_id IS NOT NULL AND status = 'open' AND review_id IN (SELECT id FROM reviews WHERE status = 'draft'))",
            params![review],
        )?;
        tx.execute(
            "UPDATE review_comments SET status = 'superseded' WHERE review_id = ?1 AND status = 'open'
               AND parent_id IN (SELECT id FROM review_comments WHERE review_id = ?1 AND status = 'superseded')",
            params![review],
        )?;
        end_review_without_open_comments(tx, review, now)?;
        tx.execute("UPDATE reviews SET status = 'superseded' WHERE id = ? AND status = 'open' AND NOT EXISTS (SELECT 1 FROM review_comments WHERE review_id = reviews.id)", params![review])?;
    }
    Ok(())
}

/// Ends an open review and its open comments as dismissed.
fn dismiss_open(tx: &rusqlite::Transaction<'_>, review: &str) -> Result<(), ReviewError> {
    drop_replies(tx, "parent_id IN (SELECT id FROM review_comments WHERE review_id = ? AND status = 'open')", review)?;
    tx.execute("UPDATE review_comments SET status = 'dismissed' WHERE review_id = ? AND status = 'open'", params![review])?;
    tx.execute("UPDATE reviews SET status = 'dismissed' WHERE id = ? AND status = 'open'", params![review])?;
    Ok(())
}

/// A review with comments ends when none is open: `sent` when a comment went to the agent or was accepted, else
/// `superseded` when a later round replaced one, else `dismissed`.
fn end_review_without_open_comments(tx: &rusqlite::Transaction<'_>, review: &str, now: Timestamp) -> Result<(), ReviewError> {
    let (total, open, handled, superseded): (u32, u32, u32, u32) = tx.query_row(
        "SELECT COUNT(*), COALESCE(SUM(status = 'open'), 0), COALESCE(SUM(status IN ('sent', 'accepted')), 0), COALESCE(SUM(status = 'superseded'), 0) FROM review_comments WHERE review_id = ?",
        params![review],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    if total == 0 || open > 0 {
        return Ok(());
    }
    if handled > 0 {
        tx.execute("UPDATE reviews SET status = 'sent', sent_at = ? WHERE id = ? AND status = 'open'", params![now.0, review])?;
    } else if superseded > 0 {
        tx.execute("UPDATE reviews SET status = 'superseded' WHERE id = ? AND status = 'open'", params![review])?;
    } else {
        tx.execute("UPDATE reviews SET status = 'dismissed' WHERE id = ? AND status = 'open'", params![review])?;
    }
    Ok(())
}

pub(crate) fn side_text(side: Side) -> &'static str {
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

pub(crate) fn row_to_review(row: &rusqlite::Row<'_>) -> rusqlite::Result<Review> {
    let author_kind: String = row.get(4)?;
    let target: String = row.get(9)?;
    let status: String = row.get(11)?;
    let subject: String = row.get(14)?;
    let project: Option<String> = row.get(15)?;
    let doc_path: Option<String> = row.get(16)?;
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
        subject: Subject::parse(&subject).ok_or_else(|| bad(14, format!("unknown subject {subject:?}")))?,
        doc: match (project, doc_path) {
            (Some(project), Some(path)) => Some(DocRef { project, path }),
            _ => None,
        },
        marked: None,
        cloud: row.get::<_, Option<String>>(17)?.map(|c| serde_json::from_str(&c).map_err(|e| bad(17, format!("unreadable cloud thread: {e}")))).transpose()?,
        description: row.get(18)?,
    })
}

pub(crate) fn row_to_comment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Comment> {
    let kind: String = row.get(3)?;
    let start_side: Option<String> = row.get(5)?;
    let end_side: Option<String> = row.get(7)?;
    let severity: Option<String> = row.get(12)?;
    let status: String = row.get(13)?;
    let target: Option<String> = row.get(14)?;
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
        target: target.as_deref().map(|t| serde_json::from_str(t).map_err(|e| bad(14, format!("unreadable target: {e}")))).transpose()?,
        created_at: row.get::<_, Option<i64>>(15)?.map(Timestamp),
        region: row.get::<_, Option<String>>(16)?.map(|r| serde_json::from_str(&r).map_err(|e| bad(16, format!("unreadable region: {e}")))).transpose()?,
        anchor: row.get::<_, Option<String>>(17)?.map(|a| serde_json::from_str(&a).map_err(|e| bad(17, format!("unreadable anchor: {e}")))).transpose()?,
        crop: None,
        cloud: row.get::<_, Option<String>>(18)?.map(|c| serde_json::from_str(&c).map_err(|e| bad(18, format!("unreadable cloud comment: {e}")))).transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use gitdiff::Target;

    #[test]
    fn the_store_opens_through_the_shared_path_with_foreign_keys_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("reviews.db")).unwrap();
        let on: bool = store.conn.pragma_query_value(None, "foreign_keys", |row| row.get(0)).unwrap();
        let mode: String = store.conn.pragma_query_value(None, "journal_mode", |row| row.get(0)).unwrap();
        assert_eq!((on, mode.as_str()), (true, "wal"));
    }

    use super::*;
    use crate::model::{NewComment, NewDraftComment};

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
            description: String::new(),
            branch: String::new(),
            comments,
        }
    }

    #[test]
    fn a_database_from_before_documents_upgrades_and_keeps_its_one_draft_per_session_rule() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reviews.db");
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..2] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                &format!("INSERT INTO reviews (id, machine, session_id, repo, author_kind, author, agent, head, target, summary, status, created_at) VALUES ('rv-old', 'local', 's-1', 'hay-kot/ktrlr', 'human', 'me', '', 'abc', ?, '', 'draft', 1)"),
                params![serde_json::to_string(&gitdiff::Target::default()).unwrap()],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let old = store.get("rv-old").unwrap();
        assert_eq!((old.subject, old.doc, old.status), (Subject::Diff, None, ReviewStatus::Draft));
        assert_eq!(store.state("s-1", None).unwrap().draft.unwrap().id, "rv-old");
        let second = store
            .conn
            .execute(&format!("INSERT INTO reviews ({REVIEW_COLUMNS}) VALUES ('rv-new', 'local', 's-1', '', 'human', 'me', '', NULL, '', '{{}}', '', 'draft', 2, NULL, 'diff', NULL, NULL)"), []);
        assert!(second.is_err(), "a session still has one draft");
    }

    #[test]
    fn a_put_adds_a_review_beside_another_authors() {
        let (mut store, now) = store();
        let first = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        now.store(2_000, Ordering::SeqCst);
        let second = store.insert_agent_review(review("s-1", "codex", vec![comment("a.rs", 2), comment("b.rs", 3)])).unwrap();
        assert_eq!((first.id.as_str(), second.id.as_str()), ("rv-00000001", "rv-00000003"));
        assert_eq!(second.comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["rc-00000004", "rc-00000005"]);
        let state = store.state("s-1", None).unwrap();
        assert_eq!(state.open.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["rv-00000001", "rv-00000003"], "oldest first");
        assert_eq!(store.summary("s-1").unwrap().open, 3);
    }

    fn ids(comments: &[Comment]) -> Vec<&str> {
        comments.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn two_rounds_with_fixes_between_send_only_the_current_round_and_keep_the_first_readable() {
        let (mut store, now) = store();
        let first = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1), comment("a.rs", 5), comment("b.rs", 3)])).unwrap();
        store.dismiss_comment("s-1", &first.comments[2].id).unwrap();
        now.store(2_000, Ordering::SeqCst);
        let second = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 6)])).unwrap();

        let state = store.state("s-1", None).unwrap();
        assert_eq!(state.open.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), [second.id.as_str()], "the first round left the open list");
        assert_eq!(state.earlier.len(), 1);
        assert_eq!((state.earlier[0].id.as_str(), state.earlier[0].status), (first.id.as_str(), ReviewStatus::Superseded));
        assert_eq!(ids(&state.earlier[0].comments), [first.comments[0].id.as_str(), first.comments[1].id.as_str()], "only what the round replaced, not the dismissed one");
        assert_eq!(store.summary("s-1").unwrap().open, 1);

        let out = crate::outgoing::outgoing(&state, "");
        assert_eq!(out.agent, [second.comments[0].id.clone()], "a send takes only the current round");
        store.mark_sent("s-1", &out.draft, &out.agent).unwrap();
        let kept = store.get(&first.id).unwrap();
        assert_eq!(kept.comments.iter().map(|c| c.status).collect::<Vec<_>>(), [CommentStatus::Superseded, CommentStatus::Superseded, CommentStatus::Dismissed], "no row deleted");
        assert_eq!(store.get(&second.id).unwrap().status, ReviewStatus::Sent);
        let history = store.list(&ListFilter { session: Some("s-1".into()), status: vec![ReviewStatus::Superseded], ..ListFilter::default() }).unwrap();
        assert_eq!(history.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), [first.id.as_str()]);
    }

    #[test]
    fn a_new_round_leaves_other_authors_and_comments_with_an_unsent_reply_open() {
        let (mut store, now) = store();
        let first = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1), comment("a.rs", 5)])).unwrap();
        let other = store.insert_agent_review(review("s-1", "codex", vec![comment("b.rs", 2)])).unwrap();
        let answered = first.comments[1].id.clone();
        store.add_draft_comment(reply("s-1", &answered, "on purpose")).unwrap();
        now.store(2_000, Ordering::SeqCst);
        let second = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 6)])).unwrap();

        let state = store.state("s-1", None).unwrap();
        let open: Vec<&str> = state.open.iter().flat_map(|r| &r.comments).filter(|c| c.status == CommentStatus::Open).map(|c| c.id.as_str()).collect();
        assert_eq!(open, [answered.as_str(), other.comments[0].id.as_str(), second.comments[0].id.as_str()]);
        assert_eq!(store.get(&first.id).unwrap().status, ReviewStatus::Open, "the answered comment keeps its review open");
        assert_eq!(ids(&state.earlier[0].comments), [first.comments[0].id.as_str()]);
        let out = crate::outgoing::outgoing(&state, "");
        assert_eq!(out.draft.len(), 1, "the reply still goes out");
    }

    #[test]
    fn a_replaced_comment_takes_no_agent_reply_and_a_summary_only_round_is_replaced_too() {
        let (mut store, now) = store();
        let first = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        let only_summary = store.insert_agent_review(review("s-2", "claude", Vec::new())).unwrap();
        now.store(2_000, Ordering::SeqCst);
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 2)])).unwrap();
        store.insert_agent_review(review("s-2", "claude", Vec::new())).unwrap();
        assert!(matches!(store.add_agent_reply("s-1", &first.comments[0].id, "fixed"), Err(ReviewError::Conflict(_))));
        assert_eq!(store.get(&only_summary.id).unwrap().status, ReviewStatus::Superseded);
        assert_eq!(store.state("s-2", None).unwrap().earlier[0].id, only_summary.id);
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
        assert!(store.state("s-1", None).unwrap().open.is_empty());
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
        assert_eq!(store.state("s-1", None).unwrap().open.len(), 1);
        assert_eq!(store.summary("s-1").unwrap().open, 0);
        store.dismiss_review("s-1", &put.id).unwrap();
        assert!(store.state("s-1", None).unwrap().open.is_empty());
    }

    #[test]
    fn an_agent_review_keeps_its_description_and_a_draft_has_none() {
        let (mut store, _) = store();
        let description = "Limits login tries.\n\n```mermaid\nflowchart LR\n  A --> B\n```";
        let put = store.insert_agent_review(NewReview { description: description.into(), ..review("s-1", "claude", vec![]) }).unwrap();
        assert_eq!(put.description, description);
        assert_eq!(store.state("s-1", None).unwrap().open[0].description, description);
        assert_eq!(store.get(&put.id).unwrap().description, description);
        assert_eq!(store.state("s-1", None).unwrap().description.map(|d| (d.review, d.text)), Some((put.id.clone(), description.to_owned())));
        store.dismiss_review("s-1", &put.id).unwrap();
        assert_eq!(store.state("s-1", None).unwrap().description.map(|d| d.review), Some(put.id.clone()), "the description stays after its review ends");
        let newer = store.insert_agent_review(NewReview { description: "Newer.".into(), ..review("s-1", "codex", vec![]) }).unwrap();
        store.insert_agent_review(review("s-1", "pi", vec![])).unwrap();
        assert_eq!(store.state("s-1", None).unwrap().description.map(|d| d.review), Some(newer.id), "the newest review that wrote one wins");
        assert_eq!(store.state("s-2", None).unwrap().description, None);
    }

    /// t-zlf794du: a session reviewed on one branch whose checkout then switched to another showed the first branch's description.
    #[test]
    fn a_description_shows_only_on_the_branch_it_was_written_on() {
        let (mut store, _) = store();
        let on = |branch: &str, text: &str| NewReview { description: text.into(), branch: branch.into(), ..review("s-1", "claude", vec![]) };
        let gaps = store.insert_agent_review(on("nutrition-gaps", "Gaps.")).unwrap();
        let shown = |store: &Store, branch: Option<&str>| store.state("s-1", branch).unwrap().description.map(|d| (d.review, d.branch));
        assert_eq!(shown(&store, Some("nutrition-gaps")), Some((gaps.id.clone(), "nutrition-gaps".to_owned())));
        assert_eq!(shown(&store, Some("nutrient-catalog")), None, "another branch of the same session has no description");
        assert_eq!(shown(&store, None), None, "a detached HEAD shows no branch's description");
        let catalog = store.insert_agent_review(on("nutrient-catalog", "Catalog.")).unwrap();
        assert_eq!(shown(&store, Some("nutrient-catalog")).map(|d| d.0), Some(catalog.id));
        assert_eq!(shown(&store, Some("nutrition-gaps")).map(|d| d.0), Some(gaps.id), "each branch keeps its own");
    }

    #[test]
    fn a_description_from_before_branches_were_recorded_shows_on_any_branch() {
        let (mut store, _) = store();
        let old = store.insert_agent_review(NewReview { description: "Old.".into(), ..review("s-1", "claude", vec![]) }).unwrap();
        assert_eq!(store.state("s-1", Some("main")).unwrap().description.map(|d| d.review), Some(old.id));
    }

    #[test]
    fn clearing_a_description_hides_it_for_its_branch_and_keeps_the_text() {
        let (mut store, _) = store();
        let on = |branch: &str, text: &str| NewReview { description: text.into(), branch: branch.into(), ..review("s-1", "claude", vec![]) };
        let older = store.insert_agent_review(on("a", "Older.")).unwrap();
        store.insert_agent_review(on("a", "Newer.")).unwrap();
        store.insert_agent_review(on("b", "Other branch.")).unwrap();
        store.insert_agent_review(NewReview { description: "Other session.".into(), branch: "a".into(), ..review("s-2", "claude", vec![]) }).unwrap();
        assert_eq!(store.clear_description("s-1", Some("a")).unwrap(), 2);
        assert_eq!(store.state("s-1", Some("a")).unwrap().description, None, "an older description does not come back");
        assert_eq!(store.get(&older.id).unwrap().description, "Older.", "the text stays for list");
        assert!(store.state("s-1", Some("b")).unwrap().description.is_some(), "another branch keeps its own");
        assert!(store.state("s-2", Some("a")).unwrap().description.is_some(), "another session keeps its own");
        assert_eq!(store.clear_description("s-1", Some("a")).unwrap(), 0);
        let fresh = store.insert_agent_review(on("a", "Fresh.")).unwrap();
        assert_eq!(store.state("s-1", Some("a")).unwrap().description.map(|d| d.review), Some(fresh.id), "a new description shows again");
    }

    #[test]
    fn clear_dismisses_by_author_and_keeps_the_rows() {
        let (mut store, _) = store();
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        store.insert_agent_review(review("s-1", "pi", vec![comment("a.rs", 2)])).unwrap();
        store.insert_agent_review(review("s-1", "codex", vec![comment("a.rs", 3)])).unwrap();
        store.insert_agent_review(review("s-2", "claude", vec![comment("a.rs", 4)])).unwrap();
        assert_eq!(store.clear("s-1", Some("claude")).unwrap(), 1);
        assert_eq!(store.state("s-1", None).unwrap().open.len(), 2);
        assert_eq!(store.clear("s-1", None).unwrap(), 2);
        assert_eq!(store.clear("s-1", None).unwrap(), 0);
        assert_eq!(store.state("s-2", None).unwrap().open.len(), 1, "another session is untouched");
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
        let state = store.state("s-1", None).unwrap();
        assert!(state.viewed.is_empty());
        assert!(state.unseen, "the seen time went with the session");
        let history = store.list(&ListFilter { repo: Some("hay-kot/ktrlr".into()), ..ListFilter::default() }).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].comments.len(), 1);
    }

    #[test]
    fn a_review_is_unseen_until_the_person_looks() {
        let (mut store, now) = store();
        assert!(!store.state("s-1", None).unwrap().unseen);
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        assert!(store.state("s-1", None).unwrap().unseen);
        assert_eq!(store.summaries().unwrap(), vec![Summary { machine: "local".into(), session: "s-1".into(), open: 1, unseen: true }]);
        now.store(1_500, Ordering::SeqCst);
        store.mark_seen("s-1").unwrap();
        assert!(!store.state("s-1", None).unwrap().unseen);
        now.store(2_000, Ordering::SeqCst);
        store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 2)])).unwrap();
        assert!(store.state("s-1", None).unwrap().unseen);
        store.clear("s-1", None).unwrap();
        assert!(!store.state("s-1", None).unwrap().unseen, "a dismissed review is not news");
        assert!(store.summaries().unwrap().is_empty());
    }

    #[test]
    fn viewed_marks_follow_the_version() {
        let (mut store, _) = store();
        store.set_viewed("s-1", "b.rs", "v1", true).unwrap();
        store.set_viewed("s-1", "a.rs", "v1", true).unwrap();
        store.set_viewed("s-1", "a.rs", "v2", true).unwrap();
        store.set_viewed("s-1", "b.rs", "v1", false).unwrap();
        assert_eq!(store.state("s-1", None).unwrap().viewed, vec![Viewed { path: "a.rs".into(), version: "v2".into() }]);
        assert!(store.state("s-2", None).unwrap().viewed.is_empty());
    }

    fn draft(session: &str, path: &str, line: u32, text: &str) -> NewDraftComment {
        NewDraftComment {
            session: session.into(),
            repo: "hay-kot/ktrlr".into(),
            head: "abc".into(),
            parent: None,
            kind: CommentKind::Lines,
            path: Some(path.into()),
            start: Some((Side::Additions, line)),
            end: Some((Side::Additions, line)),
            quote: "+x".into(),
            version: "v1".into(),
            text: text.into(),
            target: Target { base: gitdiff::Base::Uncommitted, ..Target::default() },
        }
    }

    fn reply(session: &str, parent: &str, text: &str) -> NewDraftComment {
        NewDraftComment { parent: Some(parent.into()), kind: CommentKind::Review, path: None, start: None, end: None, quote: String::new(), version: String::new(), ..draft(session, "", 0, text) }
    }

    #[test]
    fn a_session_has_one_draft_that_goes_with_its_last_comment() {
        let (mut store, _) = store();
        let first = store.add_draft_comment(draft("s-1", "a.rs", 1, "one")).unwrap();
        let second = store.add_draft_comment(draft("s-1", "b.rs", 2, "two")).unwrap();
        store.add_draft_comment(draft("s-2", "a.rs", 1, "elsewhere")).unwrap();
        let state = store.state("s-1", None).unwrap();
        let draft_review = state.draft.unwrap();
        assert_eq!((draft_review.status, draft_review.author_kind, draft_review.author.as_str()), (ReviewStatus::Draft, AuthorKind::Human, "me"));
        assert_eq!(draft_review.comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [first.as_str(), second.as_str()]);
        assert_eq!(draft_review.comments[0].target.as_ref().map(|t| t.base), Some(gitdiff::Base::Uncommitted));
        assert!(state.open.is_empty(), "a draft is not an open agent review");

        store.edit_draft_comment("s-1", &first, "one, edited").unwrap();
        assert!(matches!(store.edit_draft_comment("s-2", &first, "x"), Err(ReviewError::NotFound(_))), "another session's draft");
        store.delete_draft_comment("s-1", &first).unwrap();
        let left = store.state("s-1", None).unwrap().draft.unwrap();
        assert_eq!(left.comments.len(), 1);
        store.delete_draft_comment("s-1", &second).unwrap();
        assert!(store.state("s-1", None).unwrap().draft.is_none());
        assert!(matches!(store.delete_draft_comment("s-1", &second), Err(ReviewError::NotFound(_))));
        assert!(store.state("s-2", None).unwrap().draft.is_some());
    }

    #[test]
    fn a_reply_answers_an_open_agent_comment_and_takes_its_lines() {
        let (mut store, _) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 7), comment("a.rs", 8)])).unwrap();
        let answered = &put.comments[0];
        let id = store.add_draft_comment(reply("s-1", &answered.id, "fixed upstream")).unwrap();
        let draft_review = store.state("s-1", None).unwrap().draft.unwrap();
        let stored = &draft_review.comments[0];
        assert_eq!(stored.id, id);
        assert_eq!(
            (stored.parent.as_deref(), stored.kind, stored.path.as_deref(), stored.start_line, stored.end_side),
            (Some(answered.id.as_str()), CommentKind::Lines, Some("a.rs"), 7, Some(Side::Additions))
        );
        assert_eq!(stored.target, Some(Target::default()), "the agent review's target");

        assert!(matches!(store.add_draft_comment(reply("s-2", &answered.id, "x")), Err(ReviewError::NotFound(_))), "another session's comment");
        assert!(matches!(store.add_draft_comment(reply("s-1", "rc-nope", "x")), Err(ReviewError::NotFound(_))));
        store.dismiss_comment("s-1", &put.comments[1].id).unwrap();
        assert!(matches!(store.add_draft_comment(reply("s-1", &put.comments[1].id, "x")), Err(ReviewError::Conflict(_))), "a dismissed comment takes no reply");
    }

    #[test]
    fn dismissing_an_agent_comment_drops_the_replies_to_it() {
        let (mut store, _) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1), comment("a.rs", 2)])).unwrap();
        store.add_draft_comment(reply("s-1", &put.comments[0].id, "no")).unwrap();
        let kept = store.add_draft_comment(draft("s-1", "a.rs", 3, "mine")).unwrap();
        store.dismiss_comment("s-1", &put.comments[0].id).unwrap();
        let comments = store.state("s-1", None).unwrap().draft.unwrap().comments;
        assert_eq!(comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [kept.as_str()]);

        store.add_draft_comment(reply("s-1", &put.comments[1].id, "yes")).unwrap();
        store.delete_draft_comment("s-1", &kept).unwrap();
        store.dismiss_review("s-1", &put.id).unwrap();
        assert!(store.state("s-1", None).unwrap().draft.is_none(), "a draft left with no comments goes");
    }

    #[test]
    fn sending_marks_what_the_text_held_and_keeps_a_later_comment_in_a_new_draft() {
        let (mut store, now) = store();
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1)])).unwrap();
        let other = store.insert_agent_review(review("s-1", "codex", vec![comment("b.rs", 1), comment("b.rs", 2)])).unwrap();
        let mine = store.add_draft_comment(draft("s-1", "a.rs", 3, "mine")).unwrap();
        let answer = store.add_draft_comment(reply("s-1", &put.comments[0].id, "agreed")).unwrap();
        let draft_id = store.state("s-1", None).unwrap().draft.unwrap().id;
        let late = store.add_draft_comment(draft("s-1", "a.rs", 4, "written while the text was typed")).unwrap();

        now.store(5_000, Ordering::SeqCst);
        store.mark_sent("s-1", &[mine.clone(), answer.clone()], &[put.comments[0].id.clone(), other.comments[0].id.clone()]).unwrap();

        let sent = store.get(&draft_id).unwrap();
        assert_eq!((sent.status, sent.sent_at), (ReviewStatus::Sent, Some(Timestamp(5_000))));
        assert_eq!(sent.comments.iter().map(|c| (c.id.as_str(), c.status)).collect::<Vec<_>>(), [(mine.as_str(), CommentStatus::Sent), (answer.as_str(), CommentStatus::Sent)]);
        assert_eq!(store.get(&put.id).unwrap().status, ReviewStatus::Sent, "its only comment went to the agent");
        assert_eq!(store.get(&other.id).unwrap().status, ReviewStatus::Open, "one comment is still open");

        let state = store.state("s-1", None).unwrap();
        let next = state.draft.unwrap();
        assert_ne!(next.id, draft_id);
        assert_eq!(next.comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [late.as_str()]);
        let history = store.list(&ListFilter { session: Some("s-1".into()), status: vec![ReviewStatus::Sent], ..ListFilter::default() }).unwrap();
        assert_eq!(history.len(), 2, "the sent draft and the ended agent review");
    }

    #[test]
    fn a_version_three_database_upgrades_and_its_comments_have_no_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reviews.db");
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..3] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 3).unwrap();
            conn.execute(
                "INSERT INTO reviews (id, machine, session_id, repo, author_kind, author, agent, head, target, summary, status, created_at) VALUES ('rv-old', 'local', 's-1', 'r', 'agent', 'claude', '', 'abc', '{}', '', 'open', 1)",
                [],
            )
            .unwrap();
            conn.execute("INSERT INTO review_comments (id, review_id, kind, quote, version, text, status, seq) VALUES ('rc-old', 'rv-old', 'review', '', '', 'old', 'open', 0)", []).unwrap();
        }
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.get("rv-old").unwrap().comments[0].created_at, None);
        let reply = store.add_agent_reply("s-1", "rc-old", "new").unwrap().id;
        let state = store.state("s-1", None).unwrap();
        assert_eq!(state.replies.iter().map(|r| (r.comment.id.as_str(), r.comment.created_at.is_some())).collect::<Vec<_>>(), [(reply.as_str(), true)]);
    }

    fn sent_thread(store: &mut Store, now: &AtomicI64) -> (Review, String) {
        let put = store.insert_agent_review(review("s-1", "claude", vec![comment("a.rs", 1), comment("a.rs", 2)])).unwrap();
        let root = put.comments[0].id.clone();
        now.store(2_000, Ordering::SeqCst);
        let mine = store.add_draft_comment(reply("s-1", &root, "my answer")).unwrap();
        now.store(3_000, Ordering::SeqCst);
        store.mark_sent("s-1", &[mine.clone()], &[root.clone(), put.comments[1].id.clone()]).unwrap();
        assert_eq!(store.get(&put.id).unwrap().status, ReviewStatus::Sent);
        (put, root)
    }

    #[test]
    fn an_agent_reply_is_news_the_person_has_not_seen() {
        let (mut store, now) = store();
        let (_, root) = sent_thread(&mut store, &now);
        now.store(3_500, Ordering::SeqCst);
        store.mark_seen("s-1").unwrap();
        now.store(4_000, Ordering::SeqCst);
        store.add_agent_reply("s-1", &root, "fixed").unwrap();
        assert!(store.state("s-1", None).unwrap().unseen);
        now.store(5_000, Ordering::SeqCst);
        store.mark_seen("s-1").unwrap();
        assert!(!store.state("s-1", None).unwrap().unseen);
    }

    #[test]
    fn an_agent_reply_reopens_a_sent_comment_and_its_review() {
        let (mut store, now) = store();
        let (put, root) = sent_thread(&mut store, &now);
        now.store(4_000, Ordering::SeqCst);
        let answer = store.add_agent_reply("s-1", &root, "fixed").unwrap().id;

        let read = store.get(&put.id).unwrap();
        assert_eq!((read.status, read.sent_at.is_some()), (ReviewStatus::Open, true), "sent_at stays");
        let by_id = |id: &str| read.comments.iter().find(|c| c.id == id).unwrap().clone();
        assert_eq!(by_id(&root).status, CommentStatus::Open);
        assert_eq!(by_id(&put.comments[1].id).status, CommentStatus::Sent, "a sibling stays as it was");
        let answered = by_id(&answer);
        assert_eq!(
            (answered.parent.as_deref(), answered.path.as_deref(), answered.start_line, answered.status, answered.created_at),
            (Some(root.as_str()), Some("a.rs"), 1, CommentStatus::Open, Some(Timestamp(4_000)))
        );
        assert_eq!(answered.severity, None);

        let state = store.state("s-1", None).unwrap();
        assert_eq!(state.open.len(), 1);
        assert!(state.open[0].comments.iter().all(|c| c.parent.is_none()), "an answer is a thread entry, not a card");
        assert_eq!(store.summary("s-1").unwrap().open, 1, "the summary counts the root only");
    }

    #[test]
    fn the_replies_of_a_state_are_the_agents_and_the_persons_sent_ones_in_time_order() {
        let (mut store, now) = store();
        let (_, root) = sent_thread(&mut store, &now);
        now.store(4_000, Ordering::SeqCst);
        let first = store.add_agent_reply("s-1", &root, "fixed").unwrap().id;
        now.store(5_000, Ordering::SeqCst);
        store.add_draft_comment(reply("s-1", &root, "unsent")).unwrap();
        now.store(3_500, Ordering::SeqCst);
        let earlier = store.add_agent_reply("s-1", &root, "looking").unwrap().id;

        let state = store.state("s-1", None).unwrap();
        let listed: Vec<_> = state.replies.iter().map(|r| (r.comment.text.as_str(), r.author_kind, r.author.as_str(), r.agent.as_str(), r.comment.status)).collect();
        assert_eq!(
            listed,
            [
                ("my answer", AuthorKind::Human, "me", "", CommentStatus::Sent),
                ("looking", AuthorKind::Agent, "claude", "claude", CommentStatus::Open),
                ("fixed", AuthorKind::Agent, "claude", "claude", CommentStatus::Open),
            ]
        );
        assert_eq!((state.replies[1].comment.id.as_str(), state.replies[2].comment.id.as_str()), (earlier.as_str(), first.as_str()));
        let draft = state.draft.unwrap();
        assert_eq!(draft.comments.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["unsent"], "the unsent reply stays in the draft");
    }

    #[test]
    fn sending_marks_the_agents_replies_sent_with_their_comment() {
        let (mut store, now) = store();
        let (put, root) = sent_thread(&mut store, &now);
        let answer = store.add_agent_reply("s-1", &root, "fixed").unwrap().id;
        store.mark_sent("s-1", &[], std::slice::from_ref(&root)).unwrap();
        let read = store.get(&put.id).unwrap();
        assert_eq!(read.status, ReviewStatus::Sent);
        assert_eq!(read.comments.iter().find(|c| c.id == answer).unwrap().status, CommentStatus::Sent);
        assert!(store.state("s-1", None).unwrap().open.is_empty());
    }

    #[test]
    fn dismissing_a_comment_dismisses_the_agents_replies_under_it() {
        let (mut store, now) = store();
        let (put, root) = sent_thread(&mut store, &now);
        let answer = store.add_agent_reply("s-1", &root, "fixed").unwrap().id;
        store.dismiss_comment("s-1", &root).unwrap();
        let read = store.get(&put.id).unwrap();
        assert_eq!(read.comments.iter().find(|c| c.id == answer).unwrap().status, CommentStatus::Dismissed);
        assert_eq!(read.status, ReviewStatus::Sent, "the sibling was sent, so the review ended as sent");
        assert!(store.state("s-1", None).unwrap().replies.is_empty());
    }

    #[test]
    fn only_a_live_root_comment_takes_an_agent_reply() {
        let (mut store, now) = store();
        let (put, root) = sent_thread(&mut store, &now);
        let answer = store.add_agent_reply("s-1", &root, "fixed").unwrap().id;
        assert!(matches!(store.add_agent_reply("s-1", &answer, "again"), Err(ReviewError::Invalid(_))));
        assert!(matches!(store.add_agent_reply("s-2", &root, "x"), Err(ReviewError::NotFound(_))));
        assert!(matches!(store.add_agent_reply("s-1", "rc-nope", "x"), Err(ReviewError::NotFound(_))));
        let fresh = store.insert_agent_review(review("s-1", "claude", vec![comment("b.rs", 1)])).unwrap();
        store.dismiss_comment("s-1", &fresh.comments[0].id).unwrap();
        assert!(matches!(store.add_agent_reply("s-1", &fresh.comments[0].id, "x"), Err(ReviewError::Conflict(_))));
        let person_draft = store.add_draft_comment(draft("s-1", "a.rs", 1, "mine")).unwrap();
        assert!(matches!(store.add_agent_reply("s-1", &person_draft, "x"), Err(ReviewError::NotFound(_))), "only an agent review's comment takes an agent reply");
        let _ = put;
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
        assert!(matches!(Store::open(&path), Err(ReviewError::Open(ktrlr_kernel::db::OpenError::TooNew { .. }))));
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("reviews", super::MIGRATIONS);
    }
}
