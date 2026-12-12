//! Reviews of Drive documents. They share the reviews table with diff reviews and are told apart by `subject`: a document
//! has at most one `draft` of the person's comments, and sending turns it into a `sent` review that stays as history.

use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Anchor, AuthorKind, CommentKind, CommentStatus, DocRef, LOCAL_MACHINE, Region, Review, ReviewError, ReviewStatus};
use crate::store::{COMMENT_COLUMNS, COMMENT_PREFIX, PERSON, REVIEW_COLUMNS, REVIEW_PREFIX, REVIEW_SELECT, Store, drop_empty_drafts, row_to_review};

/// How many sent reviews of a document `doc_state` returns.
const SENT_HISTORY: usize = 20;

/// What a document's comment column needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DocState {
    pub machine: String,
    pub project: String,
    pub path: String,
    /// The person's unsent comments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Review>,
    /// Reviews already sent, newest first, at most 20.
    pub sent: Vec<Review>,
    /// The document's Ktrlr Cloud threads, oldest first: `open`, or `dismissed` once resolved there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cloud: Vec<Review>,
}

/// A person's comment on a document, to add or to edit.
#[derive(Clone, Debug)]
pub struct DocComment {
    /// Edits the text of this comment of the draft when set. Nothing else changes.
    pub id: Option<String>,
    /// The comment this one replies to.
    pub parent: Option<String>,
    /// `Lines` for a selection, `Region` for a rectangle of an image, `Review` for the document as a whole.
    pub kind: CommentKind,
    /// The first and last source line of the selection, 1-based. Required for `Lines`.
    pub lines: Option<(u32, u32)>,
    /// The selected source text. Required for `Lines`.
    pub quote: String,
    /// The content hash of the document when the comment was written.
    pub version: String,
    pub text: String,
    /// The rectangle, in the image's own pixels. Required for `Region`.
    pub region: Option<Region>,
    /// Where the comment is in a rendered HTML page. Required for `Element`.
    pub anchor: Option<Anchor>,
}

impl Store {
    /// The draft and the sent history of one document.
    pub fn doc_state(&self, doc: &DocRef) -> Result<DocState, ReviewError> {
        let draft = self.doc_reviews(&doc.project, Some(&doc.path), &[ReviewStatus::Draft])?.into_iter().next();
        let mut sent = self.doc_reviews(&doc.project, Some(&doc.path), &[ReviewStatus::Sent])?;
        sent.truncate(SENT_HISTORY);
        let cloud = self.cloud_threads(doc)?;
        Ok(DocState { machine: LOCAL_MACHINE.to_owned(), project: doc.project.clone(), path: doc.path.clone(), draft, sent, cloud })
    }

    /// Adds a comment to the document's draft and returns its id, or with `input.id` replaces the text of one. The first comment
    /// starts the draft. A comment that is not in the draft, or a reply to a comment the document does not have, is not found.
    pub fn upsert_doc_comment(&mut self, doc: &DocRef, input: DocComment) -> Result<String, ReviewError> {
        validate(&input)?;
        let tx = self.conn.transaction()?;
        if let Some(id) = &input.id {
            let changed = tx.execute(
                "UPDATE review_comments SET text = ?1 WHERE id = ?2 AND status = 'open' AND review_id IN (SELECT id FROM reviews WHERE machine = ?3 AND subject = 'doc' AND project = ?4 AND doc_path = ?5 AND status = 'draft')",
                params![input.text, id, LOCAL_MACHINE, doc.project, doc.path],
            )?;
            if changed == 0 {
                return Err(not_in_draft(doc, id));
            }
            tx.commit()?;
            return Ok(id.clone());
        }
        if let Some(parent) = &input.parent {
            let known: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM review_comments WHERE id = ?1 AND review_id IN (SELECT id FROM reviews WHERE machine = ?2 AND subject = 'doc' AND project = ?3 AND doc_path = ?4))",
                params![parent, LOCAL_MACHINE, doc.project, doc.path],
                |row| row.get(0),
            )?;
            if !known {
                return Err(ReviewError::NotFound(format!("no comment {parent} on document {}", label(doc))));
            }
        }
        let now = (self.clock)();
        let comment_id = (self.ids)(COMMENT_PREFIX);
        let fresh_draft = (self.ids)(REVIEW_PREFIX);
        let draft = match draft_of(&tx, doc)? {
            Some(draft) => draft,
            None => {
                // Drafts and sent reviews of documents carry the default target only to satisfy the column: nothing reads it.
                let target = serde_json::to_string(&gitdiff::Target::default()).expect("a target serializes");
                tx.execute(
                    &format!("INSERT INTO reviews ({REVIEW_COLUMNS}) VALUES (?, ?, '', ?, ?, ?, '', NULL, '', ?, '', ?, ?, NULL, 'doc', ?, ?)"),
                    params![fresh_draft, LOCAL_MACHINE, repo_of(&doc.project), AuthorKind::Human.as_str(), PERSON, target, ReviewStatus::Draft.as_str(), now.0, doc.project, doc.path],
                )?;
                fresh_draft
            }
        };
        let seq: i64 = tx.query_row("SELECT COALESCE(MAX(seq), -1) + 1 FROM review_comments WHERE review_id = ?", params![draft], |row| row.get(0))?;
        let (path, start, end) = match (input.kind, input.lines) {
            (CommentKind::Lines, Some((start, end))) => (Some(doc.path.as_str()), start, end),
            (CommentKind::Region, _) => (Some(doc.path.as_str()), 0, 0),
            (CommentKind::Element, lines) => {
                let (start, end) = lines.unwrap_or((0, 0));
                (Some(doc.path.as_str()), start, end)
            }
            _ => (None, 0, 0),
        };
        let region = input.region.filter(|_| input.kind == CommentKind::Region).map(|r| serde_json::to_string(&r).expect("a region serializes"));
        let anchor = input.anchor.as_ref().filter(|_| input.kind == CommentKind::Element).map(|a| serde_json::to_string(a).expect("an anchor serializes"));
        tx.execute(
            &format!("INSERT INTO review_comments ({COMMENT_COLUMNS}, seq, region, anchor) VALUES (?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?, ?, ?, NULL, ?, NULL, ?, ?, ?, ?)"),
            params![comment_id, draft, input.parent, input.kind.as_str(), path, start, end, input.quote, input.version, input.text, CommentStatus::Open.as_str(), now.0, seq, region, anchor],
        )?;
        tx.commit()?;
        Ok(comment_id)
    }

    /// Deletes a comment of the document's draft and the replies to it. The draft goes with its last comment.
    pub fn delete_doc_comment(&mut self, doc: &DocRef, id: &str) -> Result<(), ReviewError> {
        let tx = self.conn.transaction()?;
        let deleted = tx.execute(
            "DELETE FROM review_comments WHERE (id = ?1 OR parent_id = ?1) AND status = 'open'
               AND review_id IN (SELECT id FROM reviews WHERE machine = ?2 AND subject = 'doc' AND project = ?3 AND doc_path = ?4 AND status = 'draft')",
            params![id, LOCAL_MACHINE, doc.project, doc.path],
        )?;
        if deleted == 0 {
            return Err(not_in_draft(doc, id));
        }
        drop_empty_drafts(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Records that the agent got the draft `review`: it and its open comments become `sent`. Returns how many comments it sent.
    pub fn mark_doc_sent(&mut self, doc: &DocRef, review: &str) -> Result<u32, ReviewError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        if draft_of(&tx, doc)?.as_deref() != Some(review) {
            return Err(ReviewError::NotFound(format!("no draft {review} on document {}", label(doc))));
        }
        let sent = tx.execute("UPDATE review_comments SET status = 'sent' WHERE review_id = ? AND status = 'open'", params![review])?;
        tx.execute("UPDATE reviews SET status = 'sent', sent_at = ? WHERE id = ?", params![now.0, review])?;
        tx.commit()?;
        Ok(sent as u32)
    }

    /// Ends the document's draft as `dismissed`, for a document that was deleted. A document with no draft is left as it is.
    pub fn dismiss_doc_draft(&mut self, doc: &DocRef) -> Result<(), ReviewError> {
        let tx = self.conn.transaction()?;
        if let Some(draft) = draft_of(&tx, doc)? {
            tx.execute("UPDATE review_comments SET status = 'dismissed' WHERE review_id = ? AND status = 'open'", params![draft])?;
            tx.execute("UPDATE reviews SET status = 'dismissed' WHERE id = ?", params![draft])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Re-anchors the reviews of a document after `drive.move`. `from` is a file, or a folder: every document under `from/` moves
    /// to the same place under `to/`. Reviews of every status move. A draft that lands on a document with a draft joins that draft
    /// after its comments, because a document has one. Returns how many reviews moved.
    pub fn move_docs(&mut self, project: &str, from: &str, to: &str) -> Result<u32, ReviewError> {
        if from == to {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let rows: Vec<(String, String, String)> = {
            let folder = format!("{from}/");
            let mut stmt = tx.prepare(
                "SELECT id, doc_path, status FROM reviews WHERE machine = ?1 AND subject = 'doc' AND project = ?2
                   AND (doc_path = ?3 OR substr(doc_path, 1, length(?4)) = ?4) ORDER BY created_at, id",
            )?;
            stmt.query_map(params![LOCAL_MACHINE, project, from, folder], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<Result<_, _>>()?
        };
        for (id, old, status) in &rows {
            let new = format!("{to}{}", &old[from.len()..]);
            let target = DocRef { project: project.to_owned(), path: new.clone() };
            match (status == ReviewStatus::Draft.as_str()).then(|| draft_of(&tx, &target)).transpose()?.flatten() {
                Some(existing) => {
                    let after: i64 = tx.query_row("SELECT COALESCE(MAX(seq), -1) + 1 FROM review_comments WHERE review_id = ?", params![existing], |row| row.get(0))?;
                    tx.execute("UPDATE review_comments SET review_id = ?1, seq = seq + ?2 WHERE review_id = ?3", params![existing, after, id])?;
                    tx.execute("UPDATE review_comments SET path = ?1 WHERE review_id = ?2 AND path IS NOT NULL", params![new, existing])?;
                    tx.execute("DELETE FROM reviews WHERE id = ?", params![id])?;
                }
                None => {
                    tx.execute("UPDATE reviews SET doc_path = ?1 WHERE id = ?2", params![new, id])?;
                    tx.execute("UPDATE review_comments SET path = ?1 WHERE review_id = ?2 AND path IS NOT NULL", params![new, id])?;
                }
            }
        }
        tx.commit()?;
        Ok(rows.len() as u32)
    }

    /// The reviews of a project's documents, or of one document, newest first. An empty `status` keeps every status.
    pub fn doc_reviews(&self, project: &str, path: Option<&str>, status: &[ReviewStatus]) -> Result<Vec<Review>, ReviewError> {
        let mut clauses = vec!["machine = ?", "subject = 'doc'", "project = ?"];
        let mut args: Vec<String> = vec![LOCAL_MACHINE.to_owned(), project.to_owned()];
        if let Some(path) = path {
            clauses.push("doc_path = ?");
            args.push(path.to_owned());
        }
        let statuses = format!("status IN ({})", vec!["?"; status.len()].join(","));
        if !status.is_empty() {
            clauses.push(&statuses);
            args.extend(status.iter().map(|s| s.as_str().to_owned()));
        }
        let mut stmt = self.conn.prepare(&format!("SELECT {REVIEW_SELECT} FROM reviews WHERE {} ORDER BY created_at DESC, id DESC", clauses.join(" AND ")))?;
        let reviews = stmt.query_map(params_from_iter(args), row_to_review)?.collect::<Result<Vec<_>, _>>()?;
        self.with_comments(reviews)
    }
}

/// `review.list --repo` finds a document's reviews when the project is `<owner>/<repo>`.
fn repo_of(project: &str) -> &str {
    if project.matches('/').count() == 1 { project } else { "" }
}

fn label(doc: &DocRef) -> String {
    format!("{}:{}", doc.project, doc.path)
}

fn not_in_draft(doc: &DocRef, id: &str) -> ReviewError {
    ReviewError::NotFound(format!("no unsent comment {id} in the draft of document {}", label(doc)))
}

fn draft_of(tx: &Transaction<'_>, doc: &DocRef) -> Result<Option<String>, ReviewError> {
    Ok(tx
        .query_row("SELECT id FROM reviews WHERE machine = ? AND subject = 'doc' AND project = ? AND doc_path = ? AND status = 'draft'", params![LOCAL_MACHINE, doc.project, doc.path], |row| {
            row.get(0)
        })
        .optional()?)
}

fn validate(input: &DocComment) -> Result<(), ReviewError> {
    if input.text.trim().is_empty() {
        return Err(ReviewError::Invalid("a comment needs text".to_owned()));
    }
    if input.id.is_some() {
        return Ok(());
    }
    match input.kind {
        CommentKind::File => Err(ReviewError::Invalid("a document has no file comments".to_owned())),
        CommentKind::Review => Ok(()),
        CommentKind::Region => match input.region {
            Some(r) if r.w > 0 && r.h > 0 => Ok(()),
            _ => Err(ReviewError::Invalid("a region comment needs a region at least 1 pixel wide and high".to_owned())),
        },
        CommentKind::Element => {
            let selector = input.anchor.as_ref().is_some_and(|a| !a.selector.trim().is_empty());
            match input.lines {
                _ if !selector && input.quote.trim().is_empty() => Err(ReviewError::Invalid("an element comment needs the quoted text or an anchor with a selector".to_owned())),
                Some((start, end)) if start < 1 || end < start => Err(ReviewError::Invalid("an element comment's lines are 1 <= start <= end".to_owned())),
                _ => Ok(()),
            }
        }
        CommentKind::Lines => match input.lines {
            Some((start, end)) if start >= 1 && start <= end && !input.quote.trim().is_empty() => Ok(()),
            _ => Err(ReviewError::Invalid("a line comment needs lines 1 <= start <= end and the quoted text".to_owned())),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;
    use crate::model::{ListFilter, NewDraftComment, Subject, Timestamp};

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

    fn doc(path: &str) -> DocRef {
        DocRef { project: "hay-kot/ktrlr".into(), path: path.into() }
    }

    fn on_lines(start: u32, end: u32, text: &str) -> DocComment {
        DocComment { id: None, parent: None, kind: CommentKind::Lines, lines: Some((start, end)), quote: "some text".into(), version: "h1".into(), text: text.into(), region: None, anchor: None }
    }

    fn on_region(x: u32, y: u32, w: u32, h: u32, text: &str) -> DocComment {
        DocComment { kind: CommentKind::Region, lines: None, quote: String::new(), region: Some(Region { x, y, w, h }), ..on_lines(1, 1, text) }
    }

    fn on_element(lines: Option<(u32, u32)>, selector: &str, text: &str) -> DocComment {
        let anchor = Anchor { selector: selector.into(), tag: "p".into(), prefix: "before ".into(), suffix: " after".into() };
        DocComment { kind: CommentKind::Element, lines, anchor: Some(anchor), ..on_lines(1, 1, text) }
    }

    #[test]
    fn an_element_comment_keeps_its_anchor_with_or_without_lines() {
        let (mut store, _) = store();
        let page = doc("plans/page.html");
        store.upsert_doc_comment(&page, on_element(Some((4, 5)), "section#pricing > p", "found in the source")).unwrap();
        store.upsert_doc_comment(&page, on_element(None, "#hero", "only as it renders")).unwrap();
        let comments = store.doc_state(&page).unwrap().draft.unwrap().comments;
        let found = &comments[0];
        assert_eq!((found.kind, found.start_line, found.end_line, found.path.as_deref()), (CommentKind::Element, 4, 5, Some("plans/page.html")));
        assert_eq!(found.anchor, Some(Anchor { selector: "section#pricing > p".into(), tag: "p".into(), prefix: "before ".into(), suffix: " after".into() }));
        assert_eq!((comments[1].start_line, comments[1].anchor.as_ref().map(|a| a.selector.as_str())), (0, Some("#hero")));
    }

    #[test]
    fn an_element_comment_needs_a_quote_or_a_selector() {
        let (mut store, _) = store();
        let page = doc("plans/page.html");
        let bare = |quote: &str, anchor: Option<Anchor>| DocComment { quote: quote.into(), anchor, ..on_element(None, "#a", "x") };
        assert!(store.upsert_doc_comment(&page, bare("", None)).is_err());
        assert!(store.upsert_doc_comment(&page, bare("", Some(Anchor { selector: "  ".into(), ..Anchor::default() }))).is_err());
        assert!(store.upsert_doc_comment(&page, bare("a quote alone", None)).is_ok());
        assert!(store.upsert_doc_comment(&page, on_element(Some((3, 2)), "#a", "x")).is_err());
    }

    #[test]
    fn a_region_comment_keeps_its_rectangle_and_the_image_s_path() {
        let (mut store, _) = store();
        let shot = doc("shots/a.png");
        store.upsert_doc_comment(&shot, on_region(10, 20, 30, 40, "this button")).unwrap();
        let c = &store.doc_state(&shot).unwrap().draft.unwrap().comments[0];
        assert_eq!((c.kind, c.region, c.path.as_deref(), c.start_line), (CommentKind::Region, Some(Region { x: 10, y: 20, w: 30, h: 40 }), Some("shots/a.png"), 0));
        store.move_docs("hay-kot/ktrlr", "shots", "old").unwrap();
        let moved = &store.doc_state(&doc("old/a.png")).unwrap().draft.unwrap().comments[0];
        assert_eq!((moved.path.as_deref(), moved.region), (Some("old/a.png"), c.region));
        for bad in [on_region(0, 0, 0, 5, "x"), DocComment { region: None, ..on_region(0, 0, 1, 1, "x") }] {
            assert!(matches!(store.upsert_doc_comment(&shot, bad), Err(ReviewError::Invalid(_))));
        }
        let text = DocComment { region: Some(Region { x: 1, y: 1, w: 1, h: 1 }), ..on_lines(1, 1, "a line") };
        store.upsert_doc_comment(&doc("b.md"), text).unwrap();
        assert_eq!(store.doc_state(&doc("b.md")).unwrap().draft.unwrap().comments[0].region, None, "only a region comment keeps one");
    }

    fn whole(text: &str) -> DocComment {
        DocComment { kind: CommentKind::Review, lines: None, quote: String::new(), ..on_lines(1, 1, text) }
    }

    #[test]
    fn the_first_comment_starts_the_draft_and_the_next_joins_it() {
        let (mut store, _) = store();
        let a = doc("plans/a.md");
        let first = store.upsert_doc_comment(&a, on_lines(3, 4, "one")).unwrap();
        let second = store.upsert_doc_comment(&a, whole("two")).unwrap();
        let draft = store.doc_state(&a).unwrap().draft.unwrap();
        assert_eq!(draft.comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [first.as_str(), second.as_str()]);
        assert_eq!((draft.subject, draft.status, draft.session.as_str(), draft.head.as_str()), (Subject::Doc, ReviewStatus::Draft, "", ""));
        assert_eq!((draft.repo.as_str(), draft.author.as_str(), draft.author_kind, draft.doc.as_ref()), ("hay-kot/ktrlr", "me", AuthorKind::Human, Some(&a)));
        let (lines, review) = (&draft.comments[0], &draft.comments[1]);
        assert_eq!((lines.kind, lines.start_line, lines.end_line, lines.start_side, lines.path.as_deref(), lines.quote.as_str()), (CommentKind::Lines, 3, 4, None, Some("plans/a.md"), "some text"));
        assert_eq!((review.kind, review.start_line, review.end_line, review.path.as_deref()), (CommentKind::Review, 0, 0, None));
        assert_eq!(store.doc_reviews("hay-kot/ktrlr", None, &[]).unwrap().len(), 1);
    }

    #[test]
    fn a_project_that_is_not_owner_and_repo_leaves_the_repo_empty() {
        let (mut store, _) = store();
        let nested = DocRef { project: "a/b/c".into(), path: "x.md".into() };
        store.upsert_doc_comment(&nested, whole("x")).unwrap();
        assert_eq!(store.doc_state(&nested).unwrap().draft.unwrap().repo, "");
    }

    #[test]
    fn an_edit_changes_the_text_of_a_draft_comment_only() {
        let (mut store, _) = store();
        let a = doc("a.md");
        let id = store.upsert_doc_comment(&a, on_lines(2, 2, "old")).unwrap();
        let edit = DocComment { id: Some(id.clone()), quote: "ignored".into(), lines: Some((9, 9)), ..on_lines(1, 1, "new") };
        assert_eq!(store.upsert_doc_comment(&a, edit.clone()).unwrap(), id);
        let c = &store.doc_state(&a).unwrap().draft.unwrap().comments[0];
        assert_eq!((c.text.as_str(), c.start_line, c.quote.as_str()), ("new", 2, "some text"));
        assert!(matches!(store.upsert_doc_comment(&doc("other.md"), edit), Err(ReviewError::NotFound(_))));
    }

    #[test]
    fn a_sent_comment_cannot_be_edited_or_deleted() {
        let (mut store, _) = store();
        let a = doc("a.md");
        let id = store.upsert_doc_comment(&a, whole("x")).unwrap();
        let draft = store.doc_state(&a).unwrap().draft.unwrap().id;
        store.mark_doc_sent(&a, &draft).unwrap();
        assert!(matches!(store.upsert_doc_comment(&a, DocComment { id: Some(id.clone()), ..whole("y") }), Err(ReviewError::NotFound(_))));
        assert!(matches!(store.delete_doc_comment(&a, &id), Err(ReviewError::NotFound(_))));
    }

    #[test]
    fn a_bad_comment_is_refused() {
        let (mut store, _) = store();
        let a = doc("a.md");
        let bad = [
            DocComment { text: "  ".into(), ..whole("") },
            DocComment { kind: CommentKind::File, ..whole("x") },
            DocComment { lines: None, ..on_lines(1, 1, "x") },
            on_lines(0, 1, "x"),
            on_lines(5, 4, "x"),
            DocComment { quote: " ".into(), ..on_lines(1, 1, "x") },
            DocComment { parent: Some("rc-nope".into()), ..whole("x") },
        ];
        for input in bad {
            assert!(matches!(store.upsert_doc_comment(&a, input.clone()), Err(ReviewError::Invalid(_) | ReviewError::NotFound(_))), "{input:?}");
        }
        assert!(store.doc_state(&a).unwrap().draft.is_none());
    }

    #[test]
    fn a_reply_names_a_comment_of_the_same_document() {
        let (mut store, _) = store();
        let a = doc("a.md");
        let parent = store.upsert_doc_comment(&a, whole("q")).unwrap();
        let reply = store.upsert_doc_comment(&a, DocComment { parent: Some(parent.clone()), ..whole("r") }).unwrap();
        assert_eq!(store.doc_state(&a).unwrap().draft.unwrap().comments[1].parent.as_deref(), Some(parent.as_str()));
        assert!(matches!(store.upsert_doc_comment(&doc("b.md"), DocComment { parent: Some(parent.clone()), ..whole("r") }), Err(ReviewError::NotFound(_))));
        store.delete_doc_comment(&a, &parent).unwrap();
        assert!(store.doc_state(&a).unwrap().draft.is_none(), "the reply {reply} goes with its parent");
    }

    #[test]
    fn the_draft_goes_with_its_last_comment() {
        let (mut store, _) = store();
        let a = doc("a.md");
        let one = store.upsert_doc_comment(&a, whole("1")).unwrap();
        let two = store.upsert_doc_comment(&a, whole("2")).unwrap();
        store.delete_doc_comment(&a, &one).unwrap();
        assert_eq!(store.doc_state(&a).unwrap().draft.unwrap().comments.len(), 1);
        assert!(matches!(store.delete_doc_comment(&a, &one), Err(ReviewError::NotFound(_))));
        store.delete_doc_comment(&a, &two).unwrap();
        assert!(store.doc_state(&a).unwrap().draft.is_none());
        assert!(store.doc_reviews("hay-kot/ktrlr", None, &[]).unwrap().is_empty());
    }

    #[test]
    fn sending_ends_the_draft_and_the_next_comment_starts_a_new_one() {
        let (mut store, now) = store();
        let a = doc("a.md");
        store.upsert_doc_comment(&a, whole("1")).unwrap();
        store.upsert_doc_comment(&a, on_lines(1, 2, "2")).unwrap();
        let draft = store.doc_state(&a).unwrap().draft.unwrap();
        now.store(5_000, Ordering::SeqCst);
        assert_eq!(store.mark_doc_sent(&a, &draft.id).unwrap(), 2);
        let state = store.doc_state(&a).unwrap();
        assert!(state.draft.is_none());
        let sent = &state.sent[0];
        assert_eq!((sent.status, sent.sent_at, sent.id.as_str()), (ReviewStatus::Sent, Some(Timestamp(5_000)), draft.id.as_str()));
        assert!(sent.comments.iter().all(|c| c.status == CommentStatus::Sent));
        assert!(matches!(store.mark_doc_sent(&a, &draft.id), Err(ReviewError::NotFound(_))));
        store.upsert_doc_comment(&a, whole("3")).unwrap();
        assert!(store.doc_state(&a).unwrap().draft.is_some());
        assert_eq!(store.doc_state(&a).unwrap().sent.len(), 1);
    }

    #[test]
    fn the_sent_history_is_newest_first_and_cut_at_twenty() {
        let (mut store, now) = store();
        let a = doc("a.md");
        for i in 0..22 {
            now.store(1_000 + i, Ordering::SeqCst);
            store.upsert_doc_comment(&a, whole("x")).unwrap();
            let draft = store.doc_state(&a).unwrap().draft.unwrap().id;
            store.mark_doc_sent(&a, &draft).unwrap();
        }
        let sent = store.doc_state(&a).unwrap().sent;
        assert_eq!(sent.len(), 20);
        assert!(sent.windows(2).all(|pair| pair[0].created_at >= pair[1].created_at));
        assert_eq!(sent[0].created_at, Timestamp(1_021));
    }

    #[test]
    fn dismissing_a_draft_keeps_the_rows_and_a_document_without_one_is_fine() {
        let (mut store, _) = store();
        let a = doc("a.md");
        store.dismiss_doc_draft(&a).unwrap();
        store.upsert_doc_comment(&a, whole("x")).unwrap();
        store.dismiss_doc_draft(&a).unwrap();
        let state = store.doc_state(&a).unwrap();
        assert!(state.draft.is_none() && state.sent.is_empty());
        let kept = store.doc_reviews("hay-kot/ktrlr", Some("a.md"), &[ReviewStatus::Dismissed]).unwrap();
        assert_eq!((kept.len(), kept[0].comments[0].status), (1, CommentStatus::Dismissed));
    }

    #[test]
    fn moving_a_file_takes_every_review_and_the_comment_paths() {
        let (mut store, _) = store();
        let (a, b) = (doc("plans/a.md"), doc("plans/ab.md"));
        store.upsert_doc_comment(&a, on_lines(1, 1, "sent")).unwrap();
        let draft = store.doc_state(&a).unwrap().draft.unwrap().id;
        store.mark_doc_sent(&a, &draft).unwrap();
        store.upsert_doc_comment(&a, on_lines(2, 2, "draft")).unwrap();
        store.upsert_doc_comment(&b, whole("elsewhere")).unwrap();
        assert_eq!(store.move_docs("hay-kot/ktrlr", "plans/a.md", "notes/z.md").unwrap(), 2);
        let moved = doc("notes/z.md");
        let state = store.doc_state(&moved).unwrap();
        assert_eq!(state.sent.len(), 1);
        let draft = state.draft.unwrap();
        assert_eq!((draft.doc.as_ref(), draft.comments[0].path.as_deref()), (Some(&moved), Some("notes/z.md")));
        assert!(store.doc_state(&a).unwrap().draft.is_none());
        assert!(store.doc_state(&b).unwrap().draft.is_some(), "a path that only starts the same stays");
    }

    #[test]
    fn moving_a_folder_re_roots_every_document_under_it() {
        let (mut store, _) = store();
        for path in ["old/a.md", "old/sub/b.md", "older/c.md"] {
            store.upsert_doc_comment(&doc(path), whole("x")).unwrap();
        }
        assert_eq!(store.move_docs("hay-kot/ktrlr", "old", "new").unwrap(), 2);
        assert!(store.doc_state(&doc("new/a.md")).unwrap().draft.is_some());
        assert!(store.doc_state(&doc("new/sub/b.md")).unwrap().draft.is_some());
        assert!(store.doc_state(&doc("older/c.md")).unwrap().draft.is_some());
        assert!(store.doc_state(&doc("old/a.md")).unwrap().draft.is_none());
        assert_eq!(store.move_docs("other/project", "new", "x").unwrap(), 0);
    }

    #[test]
    fn a_moved_draft_joins_the_draft_already_at_the_destination() {
        let (mut store, _) = store();
        let (from, to) = (doc("a.md"), doc("b.md"));
        let kept = store.upsert_doc_comment(&to, on_lines(5, 5, "at b")).unwrap();
        store.upsert_doc_comment(&from, on_lines(1, 1, "at a one")).unwrap();
        store.upsert_doc_comment(&from, whole("at a two")).unwrap();
        assert_eq!(store.move_docs("hay-kot/ktrlr", "a.md", "b.md").unwrap(), 1);
        let draft = store.doc_state(&to).unwrap().draft.unwrap();
        assert_eq!(draft.comments.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["at b", "at a one", "at a two"]);
        assert_eq!(draft.comments[0].id, kept);
        assert_eq!(draft.comments[1].path.as_deref(), Some("b.md"));
        assert!(store.doc_state(&from).unwrap().draft.is_none());
        assert_eq!(store.doc_reviews("hay-kot/ktrlr", None, &[ReviewStatus::Draft]).unwrap().len(), 1);
    }

    #[test]
    fn doc_reviews_filter_by_status_and_document() {
        let (mut store, now) = store();
        let (a, b) = (doc("a.md"), doc("b.md"));
        store.upsert_doc_comment(&a, whole("1")).unwrap();
        let sent = store.doc_state(&a).unwrap().draft.unwrap().id;
        store.mark_doc_sent(&a, &sent).unwrap();
        now.store(2_000, Ordering::SeqCst);
        store.upsert_doc_comment(&b, whole("2")).unwrap();
        let ids = |reviews: Vec<Review>| reviews.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(store.doc_reviews("hay-kot/ktrlr", None, &[]).unwrap()).len(), 2);
        assert_eq!(store.doc_reviews("hay-kot/ktrlr", None, &[]).unwrap()[0].doc.as_ref(), Some(&b), "newest first");
        assert_eq!(ids(store.doc_reviews("hay-kot/ktrlr", None, &[ReviewStatus::Sent]).unwrap()), [sent]);
        assert!(store.doc_reviews("hay-kot/ktrlr", Some("a.md"), &[ReviewStatus::Draft]).unwrap().is_empty());
    }

    #[test]
    fn doc_rows_stay_out_of_diff_results_and_both_drafts_coexist() {
        let (mut store, _) = store();
        store.upsert_doc_comment(&doc("a.md"), whole("doc")).unwrap();
        assert!(store.state("", None).unwrap().draft.is_none());
        assert!(store.summaries().unwrap().is_empty());
        assert!(store.list(&ListFilter::default()).unwrap().is_empty());
        assert!(store.list(&ListFilter { repo: Some("hay-kot/ktrlr".into()), ..ListFilter::default() }).unwrap().is_empty());
        let diff = NewDraftComment {
            session: "s-1".into(),
            repo: "hay-kot/ktrlr".into(),
            head: "abc".into(),
            parent: None,
            kind: CommentKind::Review,
            path: None,
            start: None,
            end: None,
            quote: String::new(),
            version: "v".into(),
            text: "diff".into(),
            target: gitdiff::Target::default(),
        };
        let diff_id = store.add_draft_comment(diff).unwrap();
        assert_eq!(store.list(&ListFilter::default()).unwrap().len(), 1);
        assert_eq!(store.state("s-1", None).unwrap().draft.unwrap().comments[0].id, diff_id);
        assert_eq!(store.doc_state(&doc("a.md")).unwrap().draft.unwrap().subject, Subject::Doc);
        store.mark_sent("s-1", &[diff_id], &[]).unwrap();
        assert!(store.doc_state(&doc("a.md")).unwrap().draft.is_some(), "sending a diff draft leaves the document draft");
        assert_eq!(store.doc_reviews("hay-kot/ktrlr", None, &[]).unwrap().len(), 1);
    }
}
