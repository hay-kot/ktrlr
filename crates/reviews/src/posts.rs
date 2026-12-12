//! Which comments went to a pull request. A post does not change a comment's status: the same comment may still go to the agent.

use rusqlite::params;

use crate::model::{AuthorKind, Comment, LOCAL_MACHINE, ReviewError, Timestamp};
use crate::store::{Store, row_to_comment};

/// A comment with the label of the review that holds it, which says whose words it carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Postable {
    pub comment: Comment,
    pub author_kind: AuthorKind,
    /// The review's author label: the agent's name, or the person's.
    pub author: String,
    /// The agent that wrote the review, or empty.
    pub agent: String,
}

/// A pull request on a forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostTarget {
    pub forge: String,
    pub host: String,
    /// `owner/name`.
    pub repo: String,
    pub pr: i64,
}

/// A comment that reached `target`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPost {
    pub comment: String,
    /// The forge's number of the review the comment went in.
    pub review_id: i64,
    /// The comment's or thread's id on the forge, when the forge's answer named it.
    pub remote_id: Option<String>,
    /// The pull request's head commit the review was made against.
    pub commit: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    pub comment: String,
    pub target: PostTarget,
    pub review_id: i64,
    pub remote_id: Option<String>,
    pub commit: String,
    pub posted_at: Timestamp,
}

const POSTABLE_SELECT: &str = "r.author_kind, r.author, r.agent";

impl Store {
    /// The comments of the session's draft, oldest first, replies included.
    pub fn draft_comments(&self, session: &str) -> Result<Vec<Postable>, ReviewError> {
        self.postables(
            &format!(
                "SELECT {COMMENT_SELECT_C}, {POSTABLE_SELECT} FROM review_comments c JOIN reviews r ON r.id = c.review_id
                 WHERE r.machine = ?1 AND r.session_id = ?2 AND r.subject = 'diff' AND r.status = 'draft' ORDER BY c.seq ASC"
            ),
            params![LOCAL_MACHINE, session],
        )
    }

    /// The named comments of the session's reviews of its diff, in the order given.
    pub fn session_comments(&self, session: &str, ids: &[String]) -> Result<Vec<Postable>, ReviewError> {
        let mut found = Vec::with_capacity(ids.len());
        for id in ids {
            let mut rows = self.postables(
                &format!(
                    "SELECT {COMMENT_SELECT_C}, {POSTABLE_SELECT} FROM review_comments c JOIN reviews r ON r.id = c.review_id
                     WHERE c.id = ?1 AND r.machine = ?2 AND r.session_id = ?3 AND r.subject = 'diff'"
                ),
                params![id, LOCAL_MACHINE, session],
            )?;
            found.push(rows.pop().ok_or_else(|| ReviewError::NotFound(format!("no comment {id} in session {session}'s reviews")))?);
        }
        Ok(found)
    }

    fn postables(&self, sql: &str, args: impl rusqlite::Params) -> Result<Vec<Postable>, ReviewError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(args, |row| {
            let comment = row_to_comment(row)?;
            let kind: String = row.get(19)?;
            let author_kind = AuthorKind::parse(&kind).ok_or_else(|| rusqlite::Error::FromSqlConversionFailure(19, rusqlite::types::Type::Text, format!("unknown author kind {kind:?}").into()))?;
            Ok(Postable { comment, author_kind, author: row.get(20)?, agent: row.get(21)? })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Which of `comments` already went to `target`.
    pub fn posted(&self, target: &PostTarget, comments: &[String]) -> Result<Vec<String>, ReviewError> {
        let mut stmt = self.conn.prepare_cached("SELECT 1 FROM review_posts WHERE comment_id = ?1 AND host = ?2 AND repo = ?3 AND pr = ?4")?;
        let mut posted = Vec::new();
        for id in comments {
            if stmt.exists(params![id, target.host, target.repo, target.pr])? {
                posted.push(id.clone());
            }
        }
        Ok(posted)
    }

    /// Records what reached `target`, all or nothing. A comment already recorded for the pull request keeps its first record.
    pub fn record_posts(&mut self, target: &PostTarget, posts: &[NewPost]) -> Result<(), ReviewError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        for post in posts {
            tx.execute(
                "INSERT OR IGNORE INTO review_posts (comment_id, forge, host, repo, pr, review_id, remote_id, commit_sha, posted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![post.comment, target.forge, target.host, target.repo, target.pr, post.review_id, post.remote_id, post.commit, now.0],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Every pull request the comment went to, oldest first.
    pub fn posts_of(&self, comment: &str) -> Result<Vec<Post>, ReviewError> {
        let mut stmt = self.conn.prepare("SELECT forge, host, repo, pr, review_id, remote_id, commit_sha, posted_at FROM review_posts WHERE comment_id = ? ORDER BY posted_at, rowid")?;
        let rows = stmt.query_map(params![comment], |row| {
            Ok(Post {
                comment: comment.to_owned(),
                target: PostTarget { forge: row.get(0)?, host: row.get(1)?, repo: row.get(2)?, pr: row.get(3)? },
                review_id: row.get(4)?,
                remote_id: row.get(5)?,
                commit: row.get(6)?,
                posted_at: Timestamp(row.get(7)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// `COMMENT_SELECT` with each column on the `c` alias, since the join also has `id`, `status` and `target`.
const COMMENT_SELECT_C: &str = "c.id, c.review_id, c.parent_id, c.kind, c.path, c.start_side, c.start_line, c.end_side, c.end_line, c.quote, c.version, c.text, c.severity, c.status, c.target, c.created_at, c.region, c.anchor, c.cloud";

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use gitdiff::{Side, Target};

    use super::*;
    use crate::model::{CommentKind, NewComment, NewDraftComment, NewReview, Severity};

    fn store() -> Store {
        let now = Arc::new(AtomicI64::new(2_000));
        let mut next = 0;
        Store::open_in_memory().unwrap().with_sources(
            move || Timestamp(now.fetch_add(1, Ordering::SeqCst)),
            move |prefix| {
                next += 1;
                format!("{prefix}{next:08}")
            },
        )
    }

    fn draft(text: &str) -> NewDraftComment {
        NewDraftComment {
            session: "s-1".into(),
            repo: "hay-kot/ktrlr".into(),
            head: "abc".into(),
            parent: None,
            kind: CommentKind::Review,
            path: None,
            start: None,
            end: None,
            quote: String::new(),
            version: String::new(),
            text: text.into(),
            target: Target::default(),
        }
    }

    fn agent_review() -> NewReview {
        NewReview {
            session: "s-1".into(),
            repo: "hay-kot/ktrlr".into(),
            author: "claude".into(),
            agent: "claude".into(),
            author_session: None,
            head: "abc".into(),
            target: Target::default(),
            summary: "s".into(),
            description: String::new(),
            branch: String::new(),
            comments: vec![NewComment {
                kind: CommentKind::Lines,
                path: Some("a.rs".into()),
                start: Some((Side::Additions, 3)),
                end: Some((Side::Additions, 3)),
                quote: "+x".into(),
                version: "v".into(),
                text: "why".into(),
                severity: Severity::Issue,
            }],
        }
    }

    fn pr(number: i64) -> PostTarget {
        PostTarget { forge: "github".into(), host: "github.com".into(), repo: "hay-kot/ktrlr".into(), pr: number }
    }

    fn post(comment: &str) -> NewPost {
        NewPost { comment: comment.into(), review_id: 77, remote_id: Some("PRRT_1".into()), commit: "deadbeef".into() }
    }

    #[test]
    fn the_draft_and_named_comments_come_with_who_wrote_them() {
        let mut store = store();
        let mine = store.add_draft_comment(draft("mine")).unwrap();
        let review = store.insert_agent_review(agent_review()).unwrap();
        let theirs = review.comments[0].id.clone();

        let draft = store.draft_comments("s-1").unwrap();
        assert_eq!(draft.iter().map(|p| (p.comment.id.as_str(), p.author_kind)).collect::<Vec<_>>(), vec![(mine.as_str(), AuthorKind::Human)]);
        assert!(store.draft_comments("s-2").unwrap().is_empty());

        let named = store.session_comments("s-1", &[theirs.clone(), mine.clone()]).unwrap();
        assert_eq!((named[0].comment.id.as_str(), named[0].author.as_str(), named[0].agent.as_str(), named[0].author_kind), (theirs.as_str(), "claude", "claude", AuthorKind::Agent));
        assert_eq!(named[1].comment.id, mine);
        assert!(matches!(store.session_comments("s-2", &[theirs]), Err(ReviewError::NotFound(_))), "a comment of another session is not found");
    }

    #[test]
    fn a_post_is_kept_per_pull_request_and_leaves_the_comment_open() {
        let mut store = store();
        let id = store.add_draft_comment(draft("mine")).unwrap();
        store.record_posts(&pr(7), &[post(&id)]).unwrap();

        assert_eq!(store.posted(&pr(7), &[id.clone()]).unwrap(), vec![id.clone()]);
        assert!(store.posted(&pr(8), &[id.clone()]).unwrap().is_empty(), "another pull request has not seen it");
        let mut elsewhere = pr(7);
        elsewhere.host = "code.example.com".into();
        assert!(store.posted(&elsewhere, &[id.clone()]).unwrap().is_empty(), "nor does another host");

        let posts = store.posts_of(&id).unwrap();
        assert_eq!((posts[0].review_id, posts[0].remote_id.as_deref(), posts[0].commit.as_str()), (77, Some("PRRT_1"), "deadbeef"));
        assert!(posts[0].posted_at.0 >= 2_000);
        assert_eq!(posts[0].target, pr(7));
        assert_eq!(store.draft_comments("s-1").unwrap()[0].comment.status, crate::model::CommentStatus::Open);

        store.record_posts(&pr(7), &[NewPost { review_id: 99, ..post(&id) }]).unwrap();
        assert_eq!(store.posts_of(&id).unwrap().len(), 1, "a second record of the same comment on the same pull request is ignored");
    }

    #[test]
    fn deleting_a_comment_deletes_its_post() {
        let mut store = store();
        let id = store.add_draft_comment(draft("mine")).unwrap();
        store.record_posts(&pr(7), &[post(&id)]).unwrap();
        store.delete_draft_comment("s-1", &id).unwrap();
        let rows: u32 = store.conn.query_row("SELECT COUNT(*) FROM review_posts", [], |row| row.get(0)).unwrap();
        assert_eq!(rows, 0);
    }
}
