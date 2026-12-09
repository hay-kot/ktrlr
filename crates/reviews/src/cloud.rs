//! Ktrlr Cloud threads of a Drive document, copied in by `cloud.pull_comments`. Each thread is a `doc` review with `cloud`
//! set: its first comment is the root, the rest reply to it. The server owns the thread, so a pull replaces what the review
//! holds with what the server sends, keeping the local ids of the rows it already had.

use std::collections::HashMap;

use rusqlite::{Transaction, params};

use crate::model::{AuthorKind, CloudComment, CloudNews, CloudThread, CloudThreadIn, CloudThreads, CommentKind, DocRef, LOCAL_MACHINE, Review, ReviewError, ReviewStatus};
use crate::store::{COMMENT_COLUMNS, COMMENT_PREFIX, REVIEW_COLUMNS, REVIEW_PREFIX, REVIEW_SELECT, Store, row_to_review};

impl Store {
    /// Makes the document's threads from `pulled.document` match the server's and answers the comments this machine had
    /// not seen. Threads of the document on another server, or under another server id, stay as they are.
    pub fn sync_cloud_threads(&mut self, doc: &DocRef, pulled: &CloudThreads) -> Result<Vec<CloudNews>, ReviewError> {
        let tx = self.conn.transaction()?;
        let known: Vec<(String, String)> =
            known_threads(&tx, doc)?.into_iter().filter(|(_, _, cloud)| cloud.server == pulled.server && cloud.document == pulled.document).map(|(id, remote, _)| (id, remote)).collect();
        for (id, remote) in &known {
            if !pulled.threads.iter().any(|t| &t.id == remote) {
                tx.execute("DELETE FROM reviews WHERE id = ?", params![id])?;
            }
        }
        let mut news = Vec::new();
        for thread in &pulled.threads {
            let review = match known.iter().find(|(_, remote)| *remote == thread.id) {
                Some((id, _)) => id.clone(),
                None => (self.ids)(REVIEW_PREFIX),
            };
            write_thread(&tx, doc, pulled, thread, &review, known.iter().any(|(id, _)| *id == review))?;
            news.extend(write_comments(&tx, doc, pulled, thread, &review, &mut self.ids)?);
        }
        tx.commit()?;
        Ok(news)
    }

    /// The document's Ktrlr Cloud threads, oldest first, open and resolved.
    pub fn cloud_threads(&self, doc: &DocRef) -> Result<Vec<Review>, ReviewError> {
        let mut stmt =
            self.conn.prepare(&format!("SELECT {REVIEW_SELECT} FROM reviews WHERE machine = ? AND subject = 'doc' AND project = ? AND doc_path = ? AND cloud IS NOT NULL ORDER BY created_at, id"))?;
        let reviews = stmt.query_map(params![LOCAL_MACHINE, doc.project, doc.path], row_to_review)?.collect::<Result<Vec<_>, _>>()?;
        self.with_comments(reviews)
    }
}

fn known_threads(tx: &Transaction<'_>, doc: &DocRef) -> Result<Vec<(String, String, CloudThread)>, ReviewError> {
    let mut stmt = tx.prepare("SELECT id, remote_id, cloud FROM reviews WHERE machine = ? AND subject = 'doc' AND project = ? AND doc_path = ? AND remote_id IS NOT NULL")?;
    let rows = stmt.query_map(params![LOCAL_MACHINE, doc.project, doc.path], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, remote, cloud) = row?;
        // A row this build cannot read is left alone rather than failing the whole pull.
        if let Ok(cloud) = serde_json::from_str(&cloud) {
            out.push((id, remote, cloud));
        }
    }
    Ok(out)
}

fn status(thread: &CloudThreadIn) -> ReviewStatus {
    if thread.resolved_by.is_some() { ReviewStatus::Dismissed } else { ReviewStatus::Open }
}

fn write_thread(tx: &Transaction<'_>, doc: &DocRef, pulled: &CloudThreads, thread: &CloudThreadIn, review: &str, exists: bool) -> Result<(), ReviewError> {
    let cloud = CloudThread {
        server: pulled.server.clone(),
        document: pulled.document.clone(),
        thread: thread.id.clone(),
        url: pulled.url.clone(),
        outdated: thread.outdated,
        resolved_by: thread.resolved_by.clone(),
    };
    let cloud = serde_json::to_string(&cloud).expect("a cloud thread serializes");
    let kind = if thread.agent.is_some() { AuthorKind::Agent } else { AuthorKind::Human };
    let agent = thread.agent.clone().unwrap_or_default();
    if exists {
        tx.execute(
            "UPDATE reviews SET author_kind = ?2, author = ?3, agent = ?4, status = ?5, cloud = ?6 WHERE id = ?1",
            params![review, kind.as_str(), thread.author, agent, status(thread).as_str(), cloud],
        )?;
        return Ok(());
    }
    // Reviews of documents carry the default target only to satisfy the column: nothing reads it.
    let target = serde_json::to_string(&gitdiff::Target::default()).expect("a target serializes");
    tx.execute(
        &format!("INSERT INTO reviews ({REVIEW_COLUMNS}, cloud, remote_id) VALUES (?, ?, '', '', ?, ?, ?, NULL, '', ?, '', ?, ?, NULL, 'doc', ?, ?, ?, ?)"),
        params![review, LOCAL_MACHINE, kind.as_str(), thread.author, agent, target, status(thread).as_str(), thread.created_at.0, doc.project, doc.path, cloud, thread.id],
    )?;
    Ok(())
}

fn write_comments(
    tx: &Transaction<'_>,
    doc: &DocRef,
    pulled: &CloudThreads,
    thread: &CloudThreadIn,
    review: &str,
    ids: &mut Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Vec<CloudNews>, ReviewError> {
    let known: HashMap<String, String> = {
        let mut stmt = tx.prepare("SELECT remote_id, id FROM review_comments WHERE review_id = ? AND remote_id IS NOT NULL")?;
        stmt.query_map(params![review], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?
    };
    let keep: Vec<&str> = thread.comments.iter().map(|c| c.id.as_str()).collect();
    for (remote, id) in &known {
        if !keep.contains(&remote.as_str()) {
            tx.execute("DELETE FROM review_comments WHERE id = ?", params![id])?;
        }
    }
    let (kind, path, start, end, quote) = match &thread.anchor {
        Some(a) => (CommentKind::Lines, Some(doc.path.as_str()), a.start_line, a.end_line, a.quote.as_str()),
        None => (CommentKind::Review, None, 0, 0, ""),
    };
    let status = status(thread).as_str();
    let mut root: Option<String> = None;
    let mut news = Vec::new();
    for (seq, comment) in thread.comments.iter().enumerate() {
        let cloud = CloudComment { id: comment.id.clone(), author: comment.author.clone(), agent: comment.agent.clone(), deleted: comment.deleted };
        let cloud = serde_json::to_string(&cloud).expect("a cloud comment serializes");
        let id = match known.get(&comment.id) {
            Some(id) => {
                tx.execute(
                    "UPDATE review_comments SET parent_id = ?2, kind = ?3, path = ?4, start_line = ?5, end_line = ?6, quote = ?7, version = ?8, text = ?9, status = ?10, seq = ?11, cloud = ?12 WHERE id = ?1",
                    params![id, root, kind.as_str(), path, start, end, quote, pulled.version, comment.body, status, seq as i64, cloud],
                )?;
                id.clone()
            }
            None => {
                let id = ids(COMMENT_PREFIX);
                tx.execute(
                    &format!("INSERT INTO review_comments ({COMMENT_COLUMNS}, seq, cloud, remote_id) VALUES (?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?, ?, ?, NULL, ?, NULL, ?, ?, ?, ?)"),
                    params![id, review, root, kind.as_str(), path, start, end, quote, pulled.version, comment.body, status, comment.created_at.0, seq as i64, cloud, comment.id],
                )?;
                if !comment.deleted {
                    news.push(CloudNews {
                        thread: thread.id.clone(),
                        comment: comment.id.clone(),
                        author: comment.author.clone(),
                        author_id: comment.author_id.clone(),
                        agent: comment.agent.clone(),
                        text: comment.body.clone(),
                    });
                }
                id
            }
        };
        root.get_or_insert(id);
    }
    Ok(news)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;
    use crate::model::{CloudAnchor, CloudCommentIn, CommentStatus, Timestamp};

    fn store() -> Store {
        let now = Arc::new(AtomicI64::new(1_000));
        let mut next = 0;
        Store::open_in_memory().unwrap().with_sources(
            move || Timestamp(now.load(Ordering::SeqCst)),
            move |prefix| {
                next += 1;
                format!("{prefix}{next:08}")
            },
        )
    }

    fn doc() -> DocRef {
        DocRef { project: "hay-kot/ktrlr".into(), path: "plans/ship.md".into() }
    }

    fn comment(id: &str, author: &str, agent: Option<&str>, body: &str) -> CloudCommentIn {
        CloudCommentIn { id: id.into(), author: author.into(), agent: agent.map(Into::into), author_id: Some(format!("acct-{author}")), body: body.into(), deleted: false, created_at: Timestamp(5) }
    }

    fn thread(id: &str, comments: Vec<CloudCommentIn>) -> CloudThreadIn {
        CloudThreadIn {
            id: id.into(),
            author: comments[0].author.clone(),
            agent: comments[0].agent.clone(),
            anchor: Some(CloudAnchor { start_line: 4, end_line: 5, quote: "Ship it on Friday.".into() }),
            outdated: false,
            resolved_by: None,
            created_at: Timestamp(5),
            comments,
        }
    }

    fn pulled(threads: Vec<CloudThreadIn>) -> CloudThreads {
        CloudThreads { server: "https://cloud.example.com".into(), document: "doc-1".into(), url: "https://cloud.example.com/documents/doc-1".into(), version: "sha-1".into(), threads }
    }

    #[test]
    fn a_pull_adds_threads_as_doc_reviews_and_reports_only_what_is_new() {
        let mut store = store();
        let first = pulled(vec![thread("th-1", vec![comment("c-1", "bea", None, "Why Friday?")])]);
        let news = store.sync_cloud_threads(&doc(), &first).unwrap();
        assert_eq!(news.iter().map(|n| n.comment.as_str()).collect::<Vec<_>>(), ["c-1"]);
        assert!(store.sync_cloud_threads(&doc(), &first).unwrap().is_empty(), "the same pull again is not news");

        let reviews = store.cloud_threads(&doc()).unwrap();
        assert_eq!(reviews.len(), 1);
        let review = &reviews[0];
        assert_eq!((review.status, review.author.as_str(), review.author_kind), (ReviewStatus::Open, "bea", AuthorKind::Human));
        assert_eq!(review.cloud.as_ref().unwrap().thread, "th-1");
        let root = &review.comments[0];
        assert_eq!((root.kind, root.start_line, root.end_line, root.quote.as_str(), root.text.as_str()), (CommentKind::Lines, 4, 5, "Ship it on Friday.", "Why Friday?"));
        assert_eq!(root.cloud.as_ref().unwrap().id, "c-1");
        assert_eq!(store.doc_reviews(&doc().project, Some(&doc().path), &[ReviewStatus::Open]).unwrap().len(), 1, "drive.comments lists it");

        let replied = pulled(vec![thread("th-1", vec![comment("c-1", "bea", None, "Why Friday?"), comment("c-2", "Hayden", Some("fix-dates"), "Moved to Monday.")])]);
        let news = store.sync_cloud_threads(&doc(), &replied).unwrap();
        assert_eq!((news.len(), news[0].agent.as_deref()), (1, Some("fix-dates")));
        let review = store.cloud_threads(&doc()).unwrap().remove(0);
        assert_eq!(review.id, reviews[0].id, "the review keeps its id");
        assert_eq!(review.comments[0].id, root.id, "the root keeps its id");
        assert_eq!(review.comments[1].parent.as_deref(), Some(root.id.as_str()));
        assert_eq!(review.comments[1].cloud.as_ref().unwrap().agent.as_deref(), Some("fix-dates"));
    }

    #[test]
    fn resolving_dismisses_and_a_thread_gone_from_the_server_goes() {
        let mut store = store();
        let mut resolved = thread("th-1", vec![comment("c-1", "bea", None, "Why Friday?")]);
        resolved.resolved_by = Some("Hayden".into());
        let other = thread("th-2", vec![comment("c-3", "bea", None, "Typo")]);
        store.sync_cloud_threads(&doc(), &pulled(vec![resolved, other.clone()])).unwrap();
        let reviews = store.cloud_threads(&doc()).unwrap();
        let first = reviews.iter().find(|r| r.cloud.as_ref().unwrap().thread == "th-1").unwrap();
        assert_eq!((first.status, first.comments[0].status), (ReviewStatus::Dismissed, CommentStatus::Dismissed));
        assert_eq!(first.cloud.as_ref().unwrap().resolved_by.as_deref(), Some("Hayden"));

        store.sync_cloud_threads(&doc(), &pulled(vec![other])).unwrap();
        let left: Vec<String> = store.cloud_threads(&doc()).unwrap().iter().map(|r| r.cloud.as_ref().unwrap().thread.clone()).collect();
        assert_eq!(left, ["th-2"]);
    }

    #[test]
    fn another_servers_threads_and_local_comments_stay() {
        let mut store = store();
        store.sync_cloud_threads(&doc(), &pulled(vec![thread("th-1", vec![comment("c-1", "bea", None, "a")])])).unwrap();
        let elsewhere = CloudThreads { server: "https://other.example.com".into(), ..pulled(vec![]) };
        store.sync_cloud_threads(&doc(), &elsewhere).unwrap();
        assert_eq!(store.cloud_threads(&doc()).unwrap().len(), 1);

        let local = crate::DocComment { id: None, parent: None, kind: CommentKind::Review, lines: None, quote: String::new(), version: "h".into(), text: "mine".into(), region: None, anchor: None };
        store.upsert_doc_comment(&doc(), local).unwrap();
        store.sync_cloud_threads(&doc(), &pulled(vec![])).unwrap();
        assert!(store.cloud_threads(&doc()).unwrap().is_empty());
        assert!(store.doc_state(&doc()).unwrap().draft.is_some(), "the person's draft is not a cloud thread");
    }

    #[test]
    fn a_deleted_first_comment_stays_as_a_tombstone_and_is_not_news() {
        let mut store = store();
        let mut tomb = comment("c-1", "someone", None, "");
        tomb.deleted = true;
        let news = store.sync_cloud_threads(&doc(), &pulled(vec![thread("th-1", vec![tomb, comment("c-2", "bea", None, "still here")])])).unwrap();
        assert_eq!(news.iter().map(|n| n.comment.as_str()).collect::<Vec<_>>(), ["c-2"]);
        let review = store.cloud_threads(&doc()).unwrap().remove(0);
        assert!(review.comments[0].cloud.as_ref().unwrap().deleted);
    }
}
