//! Comment threads on documents, after Hive's drive-server `core/comments.go`. A document is reached by its owner
//! through its id, or by anyone through its live share link; either way every thread and comment id a call names is
//! checked against that one document, because those ids are not secrets.
//!
//! Rules: a signed-in caller with push scope (a browser session has it) writes. The owner or the thread's author
//! resolves; only a comment's author edits; its author or the owner deletes. A deleted first comment stays as a
//! tombstone while replies follow it, and a thread with no visible comment left goes.

use ktrlr_cloud_proto::{Anchor, Author, Comment, DocumentKind, Thread, ThreadCreate};
use rusqlite::{Connection, OptionalExtension, params};

use crate::anchor::{self, line_count};
use crate::auth::{AuthError, Principal, Scope, Via, rfc3339};
use crate::documents;
use crate::store::{PageAt, Paged, Store, new_id};

pub const MAX_THREADS_PER_DOCUMENT: i64 = 500;
pub const MAX_COMMENTS_PER_THREAD: i64 = 200;
pub const MAX_COMMENT_BYTES: usize = 8 * 1024;
pub const MAX_QUOTE_CHARS: usize = 2000;
/// An HTML anchor's page text on each side of the quote: the comment script sends 32 characters.
const MAX_CONTEXT_BYTES: usize = 256;
const MAX_SELECTOR_BYTES: usize = 1024;
const MAX_TAG_BYTES: usize = 32;
/// The longest agent badge a token may write under.
pub const MAX_AGENT_CHARS: usize = 64;

/// The document a thread call is about, resolved from the owner's id or a live link. It carries no text: only a new
/// anchored thread needs that, and it reads the blob itself, so listing or changing threads never loads up to 4 MiB
/// (audit M7).
#[derive(Debug, Clone)]
pub struct Doc {
    pub owner_id: String,
    pub document_id: String,
    pub sha256: String,
    pub kind: DocumentKind,
}

/// Who writes: the account, and the token's name when an agent writes through one.
#[derive(Debug, Clone)]
pub struct Actor {
    pub account_id: String,
    pub token: Option<String>,
}

impl Actor {
    /// A caller that may write comments. A read token may not.
    pub fn writer(principal: &Principal) -> Result<Actor, AuthError> {
        principal.require(Scope::Push)?;
        Ok(Actor {
            account_id: principal.account.id.clone(),
            token: match &principal.via {
                Via::Token(name) => Some(name.clone()),
                Via::Session => None,
            },
        })
    }

    /// Writes under `agent` as the badge instead of the token's name: a hub that holds one token writes for many
    /// sessions, and each names itself. A signed-in person has no badge to replace. `person` drops the badge: the hub
    /// writes for the person who owns the token, as their browser would.
    pub fn badged(self, agent: Option<&str>, person: bool) -> Result<Actor, AuthError> {
        if person {
            if agent.is_some() {
                return Err(invalid("a write is the person's or an agent's, not both"));
            }
            return Ok(Actor {
                token: None,
                ..self
            });
        }
        let Some(agent) = agent.map(str::trim) else {
            return Ok(self);
        };
        if self.token.is_none() {
            return Err(invalid("only an API token writes as an agent"));
        }
        let chars = agent.chars().count();
        if chars == 0
            || chars > MAX_AGENT_CHARS
            || agent.chars().any(char::is_control)
            || documents::has_bidi_control(agent)
        {
            return Err(invalid(format!(
                "an agent's name is 1 to {MAX_AGENT_CHARS} characters with no control or bidi characters"
            )));
        }
        Ok(Actor {
            token: Some(agent.to_owned()),
            ..self
        })
    }
}

fn invalid(message: impl Into<String>) -> AuthError {
    AuthError::Invalid(message.into())
}

fn thread_gone() -> AuthError {
    AuthError::NotFound("no such thread".into())
}

fn comment_gone() -> AuthError {
    AuthError::NotFound("no such comment".into())
}

fn check_body(body: &str) -> Result<String, AuthError> {
    let body = body.trim();
    if body.is_empty() {
        return Err(invalid("the comment is empty"));
    }
    if body.len() > MAX_COMMENT_BYTES {
        return Err(invalid(format!(
            "a comment is at most {MAX_COMMENT_BYTES} bytes"
        )));
    }
    Ok(body.to_owned())
}

fn check_anchor(doc: &Doc, content: &str, anchor: &Anchor) -> Result<Anchor, AuthError> {
    let quote = anchor.quote.trim();
    let chars = quote.chars().count();
    if chars == 0 || chars > MAX_QUOTE_CHARS {
        return Err(invalid(format!(
            "an anchor's quote is 1 to {MAX_QUOTE_CHARS} characters"
        )));
    }
    let prefix = anchor_field("prefix", &anchor.prefix, MAX_CONTEXT_BYTES)?;
    let suffix = anchor_field("suffix", &anchor.suffix, MAX_CONTEXT_BYTES)?;
    let selector = anchor_field("selector", &anchor.selector, MAX_SELECTOR_BYTES)?;
    let tag = anchor_field("tag", &anchor.tag, MAX_TAG_BYTES)?;
    let (start_line, end_line) = match doc.kind {
        // The page's text is not its source: the server finds the lines the quote sits on, so a push can move them.
        DocumentKind::Html => anchor::locate_html(content, quote, &prefix, &suffix)
            .ok_or_else(|| {
                invalid("the selected text is not in the document's source: a script on the page wrote it")
            })?,
        DocumentKind::Markdown => {
            let lines = line_count(content);
            if anchor.start_line < 1 || anchor.end_line < anchor.start_line || anchor.end_line > lines {
                return Err(invalid(format!("anchor lines are within 1..{lines}")));
            }
            (anchor.start_line, anchor.end_line)
        }
    };
    Ok(Anchor {
        start_line,
        end_line,
        quote: quote.to_owned(),
        prefix,
        suffix,
        selector,
        tag,
    })
}

fn anchor_field(name: &str, text: &str, max: usize) -> Result<String, AuthError> {
    if text.len() > max {
        return Err(invalid(format!(
            "an anchor's {name} is at most {max} bytes"
        )));
    }
    Ok(text.trim().to_owned())
}

/// The part of an email before the `@`, for an account with no display name.
fn email_name(email: &str) -> String {
    email.split('@').next().unwrap_or(email).to_owned()
}

/// Who reads a thread list, which decides how much it says about authors.
#[derive(Debug, Clone)]
pub enum Readers {
    /// A signed-in caller: names fall back to the email's local part, badges are the token's or agent's own name,
    /// and ids are there.
    SignedIn,
    /// Anyone with the link and no sign-in. Nothing derived from an email or a token reaches them (audit L1): a
    /// display name the person set, or else "Owner" for the document's owner and "Reader" with a short code for
    /// anyone else. The code is stable within the document and differs between documents, so a conversation
    /// stays readable without letting a reader follow one person across links. An agent's badge reads "agent".
    Anonymous {
        owner_id: String,
        document_id: String,
    },
}

/// The badge an anonymous reader sees in place of a token's or agent's name.
const ANONYMOUS_AGENT: &str = "agent";

/// A reader's short code: six hex digits of SHA-256 over the document and account ids. Account ids never reach an
/// anonymous reader, so the code cannot be turned back into one.
fn reader_code(document_id: &str, account_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(format!("{document_id}\n{account_id}").as_bytes());
    hash[..3].iter().map(|b| format!("{b:02x}")).collect()
}

/// Display names by account id, for every author a list names. An account that is gone reads as "someone".
fn author(
    c: &Connection,
    id: &str,
    token: Option<String>,
    readers: &Readers,
) -> rusqlite::Result<Author> {
    let found: Option<(Option<String>, String)> = c
        .query_row(
            "SELECT display_name, email FROM accounts WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let author = match (readers, found) {
        (Readers::SignedIn, None) => Author {
            name: "someone".into(),
            agent: token,
            id: None,
        },
        (Readers::Anonymous { .. }, None) => Author {
            name: "someone".into(),
            agent: token.map(|_| ANONYMOUS_AGENT.into()),
            id: None,
        },
        (Readers::SignedIn, Some((display, email))) => Author {
            name: display.unwrap_or_else(|| email_name(&email)),
            agent: token,
            id: Some(id.to_owned()),
        },
        (
            Readers::Anonymous {
                owner_id,
                document_id,
            },
            Some((display, _)),
        ) => Author {
            name: display.unwrap_or_else(|| {
                if id == owner_id {
                    "Owner".into()
                } else {
                    format!("Reader {}", reader_code(document_id, id))
                }
            }),
            agent: token.map(|_| ANONYMOUS_AGENT.into()),
            id: None,
        },
    };
    Ok(author)
}

struct ThreadRow {
    id: String,
    author_id: String,
    author_token: Option<String>,
    anchor: Option<Anchor>,
    outdated: bool,
    resolved_at: Option<i64>,
    resolved_by: Option<(String, Option<String>)>,
    created_at: i64,
}

const THREAD_COLUMNS: &str = "id, author_id, author_token, start_line, end_line, quote, outdated, resolved_at, \
    resolved_by_id, resolved_by_token, created_at, prefix, suffix, selector, tag";

fn thread_row(r: &rusqlite::Row) -> rusqlite::Result<ThreadRow> {
    let start: Option<u32> = r.get(3)?;
    let end: Option<u32> = r.get(4)?;
    let quote: Option<String> = r.get(5)?;
    let resolved_by: Option<String> = r.get(8)?;
    Ok(ThreadRow {
        id: r.get(0)?,
        author_id: r.get(1)?,
        author_token: r.get(2)?,
        anchor: match (start, end, quote) {
            (Some(start_line), Some(end_line), Some(quote)) => Some(Anchor {
                start_line,
                end_line,
                quote,
                prefix: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
                suffix: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
                selector: r.get::<_, Option<String>>(13)?.unwrap_or_default(),
                tag: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
            }),
            _ => None,
        },
        outdated: r.get::<_, i64>(6)? != 0,
        resolved_at: r.get(7)?,
        resolved_by: resolved_by
            .map(|id| Ok::<_, rusqlite::Error>((id, r.get(9)?)))
            .transpose()?,
        created_at: r.get(10)?,
    })
}

fn read_thread(c: &Connection, row: ThreadRow, readers: &Readers) -> rusqlite::Result<Thread> {
    let mut stmt = c.prepare(
        "SELECT id, author_id, author_token, body, created_at, edited_at, deleted_at FROM comments
         WHERE thread_id = ?1 ORDER BY created_at, id",
    )?;
    let comments = stmt
        .query_map([&row.id], |r| {
            let deleted = r.get::<_, Option<i64>>(6)?.is_some();
            Ok(Comment {
                id: r.get(0)?,
                thread_id: row.id.clone(),
                author: if deleted {
                    None
                } else {
                    Some(author(c, &r.get::<_, String>(1)?, r.get(2)?, readers)?)
                },
                body: if deleted { String::new() } else { r.get(3)? },
                deleted,
                created_at: rfc3339(r.get(4)?),
                edited_at: r
                    .get::<_, Option<i64>>(5)?
                    .filter(|_| !deleted)
                    .map(rfc3339),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Thread {
        author: author(c, &row.author_id, row.author_token, readers)?,
        anchor: row.anchor,
        outdated: row.outdated,
        resolved_at: row.resolved_at.map(rfc3339),
        resolved_by: row
            .resolved_by
            .map(|(id, token)| author(c, &id, token, readers))
            .transpose()?,
        created_at: rfc3339(row.created_at),
        id: row.id,
        comments,
    })
}

/// The thread, when it belongs to `document_id`.
fn thread_in(
    c: &Connection,
    document_id: &str,
    thread_id: &str,
) -> rusqlite::Result<Option<ThreadRow>> {
    c.query_row(
        &format!("SELECT {THREAD_COLUMNS} FROM threads WHERE id = ?1 AND document_id = ?2"),
        params![thread_id, document_id],
        thread_row,
    )
    .optional()
}

impl Store {
    /// The owner's document, by id.
    pub fn owned_doc(&self, account_id: &str, document_id: &str) -> anyhow::Result<Option<Doc>> {
        self.with(|c| {
            c.query_row(
                "SELECT d.account_id, d.id, d.sha256, d.kind FROM documents d WHERE d.account_id = ?1 AND d.id = ?2",
                params![account_id, document_id],
                doc_row,
            )
            .optional()
        })
    }

    /// The document behind a live link, without its text.
    pub fn shared_doc(&self, slug: &str, now: i64) -> anyhow::Result<Option<Doc>> {
        self.with(|c| {
            c.query_row(
                &format!(
                    "SELECT d.account_id, d.id, d.sha256, d.kind FROM shares s JOIN documents d ON d.id = s.document_id
                     WHERE s.slug = ? AND {}",
                    crate::shares::LIVE
                ),
                params![slug, now],
                doc_row,
            )
            .optional()
        })
    }

    /// A blob's text, by its sha256.
    fn blob_text(&self, sha256: &str) -> anyhow::Result<Option<String>> {
        self.with(|c| {
            c.query_row(
                "SELECT content FROM blobs WHERE sha256 = ?1",
                [sha256],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()
        })
        .map(|bytes| bytes.map(|b| String::from_utf8_lossy(&b).into_owned()))
    }

    /// A document's threads, oldest first, one page at a time, with authors as `readers` may see them.
    pub fn threads(
        &self,
        document_id: &str,
        readers: &Readers,
        page: &PageAt,
    ) -> Result<Paged<Thread>, AuthError> {
        let after = page.after_ms()?;
        let rows = self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {THREAD_COLUMNS} FROM threads WHERE document_id = ?1
                   AND (?2 IS NULL OR created_at > ?2 OR (created_at = ?2 AND id > ?3))
                 ORDER BY created_at, id LIMIT ?4"
            ))?;
            let rows: Vec<ThreadRow> = stmt
                .query_map(
                    params![
                        document_id,
                        after.map(|a| a.0),
                        after.map(|a| a.1),
                        page.fetch()
                    ],
                    thread_row,
                )?
                .collect::<rusqlite::Result<_>>()?;
            rows.into_iter()
                .map(|row| {
                    let cursor = format!("{}.{}", row.created_at, row.id);
                    read_thread(c, row, readers).map(|thread| (thread, cursor))
                })
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        Ok(Paged::from_rows(rows, page.limit))
    }

    /// Starts a thread with its first comment. 409 (Conflict) when the document is no longer the version the
    /// reader selected from.
    pub fn create_thread(
        &self,
        doc: &Doc,
        actor: &Actor,
        input: &ThreadCreate,
        now: i64,
    ) -> Result<Thread, AuthError> {
        let body = check_body(&input.body)?;
        let anchor = match &input.anchor {
            Some(a) => {
                let content = self.blob_text(&doc.sha256)?.ok_or_else(|| {
                    AuthError::Conflict(
                        "the document changed since you loaded it: select the text again".into(),
                    )
                })?;
                Some(check_anchor(doc, &content, a)?)
            }
            None => None,
        };
        let id = new_id("th")?;
        let comment = new_id("c")?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        // The version check runs in the transaction, so a push between the read and the write cannot slip past.
        let current: Option<String> = tx
            .query_row(
                "SELECT sha256 FROM documents WHERE id = ?1",
                [&doc.document_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Err(AuthError::NotFound("no such document".into()));
        };
        if current != input.document_sha256 {
            return Err(AuthError::Conflict(
                "the document changed since you loaded it: select the text again".into(),
            ));
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM threads WHERE document_id = ?1",
            [&doc.document_id],
            |r| r.get(0),
        )?;
        if count >= MAX_THREADS_PER_DOCUMENT {
            return Err(invalid(format!(
                "a document holds at most {MAX_THREADS_PER_DOCUMENT} threads"
            )));
        }
        let (start, end, quote) = match &anchor {
            Some(a) => (Some(a.start_line), Some(a.end_line), Some(a.quote.as_str())),
            None => (None, None, None),
        };
        let html = |pick: fn(&Anchor) -> &str| anchor.as_ref().map(pick).filter(|v| !v.is_empty());
        tx.execute(
            "INSERT INTO threads (id, document_id, author_id, author_token, start_line, end_line, quote, anchor_sha256, created_at, prefix, suffix, selector, tag)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                id, doc.document_id, actor.account_id, actor.token, start, end, quote, anchor.as_ref().map(|_| &current), now,
                html(|a| &a.prefix), html(|a| &a.suffix), html(|a| &a.selector), html(|a| &a.tag)
            ],
        )?;
        tx.execute(
            "INSERT INTO comments (id, thread_id, author_id, author_token, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![comment, id, actor.account_id, actor.token, body, now],
        )?;
        let row = thread_in(&tx, &doc.document_id, &id)?.ok_or_else(thread_gone)?;
        let thread = read_thread(&tx, row, &Readers::SignedIn)?;
        tx.commit()?;
        Ok(thread)
    }

    /// Adds a reply to one of the document's threads.
    pub fn reply(
        &self,
        doc: &Doc,
        thread_id: &str,
        actor: &Actor,
        body: &str,
        now: i64,
    ) -> Result<Comment, AuthError> {
        let body = check_body(body)?;
        let id = new_id("c")?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        thread_in(&tx, &doc.document_id, thread_id)?.ok_or_else(thread_gone)?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM comments WHERE thread_id = ?1",
            [thread_id],
            |r| r.get(0),
        )?;
        if count >= MAX_COMMENTS_PER_THREAD {
            return Err(invalid(format!(
                "a thread holds at most {MAX_COMMENTS_PER_THREAD} comments"
            )));
        }
        tx.execute(
            "INSERT INTO comments (id, thread_id, author_id, author_token, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, thread_id, actor.account_id, actor.token, body, now],
        )?;
        let comment = Comment {
            author: Some(author(
                &tx,
                &actor.account_id,
                actor.token.clone(),
                &Readers::SignedIn,
            )?),
            id,
            thread_id: thread_id.to_owned(),
            body,
            deleted: false,
            created_at: rfc3339(now),
            edited_at: None,
        };
        tx.commit()?;
        Ok(comment)
    }

    /// Resolves or reopens a thread: the document's owner or the thread's author.
    pub fn set_resolved(
        &self,
        doc: &Doc,
        thread_id: &str,
        actor: &Actor,
        resolved: bool,
        now: i64,
    ) -> Result<Thread, AuthError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = thread_in(&tx, &doc.document_id, thread_id)?.ok_or_else(thread_gone)?;
        if actor.account_id != doc.owner_id && actor.account_id != row.author_id {
            return Err(AuthError::Forbidden(
                "only the document's owner or the thread's author resolves it".into(),
            ));
        }
        if resolved {
            tx.execute(
                "UPDATE threads SET resolved_at = ?2, resolved_by_id = ?3, resolved_by_token = ?4 WHERE id = ?1",
                params![thread_id, now, actor.account_id, actor.token],
            )?;
        } else {
            tx.execute(
                "UPDATE threads SET resolved_at = NULL, resolved_by_id = NULL, resolved_by_token = NULL WHERE id = ?1",
                [thread_id],
            )?;
        }
        let row = thread_in(&tx, &doc.document_id, thread_id)?.ok_or_else(thread_gone)?;
        let thread = read_thread(&tx, row, &Readers::SignedIn)?;
        tx.commit()?;
        Ok(thread)
    }

    /// Changes a comment's text: its author only.
    pub fn edit_comment(
        &self,
        doc: &Doc,
        comment_id: &str,
        actor: &Actor,
        body: &str,
        now: i64,
    ) -> Result<Comment, AuthError> {
        let body = check_body(body)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let (thread_id, author_id) = visible_comment(&tx, &doc.document_id, comment_id)?;
        if author_id != actor.account_id {
            return Err(AuthError::Forbidden(
                "only a comment's author edits it".into(),
            ));
        }
        tx.execute(
            "UPDATE comments SET body = ?2, edited_at = ?3 WHERE id = ?1",
            params![comment_id, body, now],
        )?;
        let row = thread_in(&tx, &doc.document_id, &thread_id)?.ok_or_else(comment_gone)?;
        let thread = read_thread(&tx, row, &Readers::SignedIn)?;
        tx.commit()?;
        thread
            .comments
            .into_iter()
            .find(|c| c.id == comment_id)
            .ok_or_else(comment_gone)
    }

    /// Deletes a comment: its author or the document's owner. Answers whether the whole thread went with it.
    pub fn delete_comment(
        &self,
        doc: &Doc,
        comment_id: &str,
        actor: &Actor,
        now: i64,
    ) -> Result<bool, AuthError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let (thread_id, author_id) = visible_comment(&tx, &doc.document_id, comment_id)?;
        if author_id != actor.account_id && actor.account_id != doc.owner_id {
            return Err(AuthError::Forbidden(
                "only a comment's author or the document's owner deletes it".into(),
            ));
        }
        let first: String = tx.query_row(
            "SELECT id FROM comments WHERE thread_id = ?1 ORDER BY created_at, id LIMIT 1",
            [&thread_id],
            |r| r.get(0),
        )?;
        if first == comment_id {
            tx.execute(
                "UPDATE comments SET deleted_at = ?2 WHERE id = ?1",
                params![comment_id, now],
            )?;
        } else {
            tx.execute("DELETE FROM comments WHERE id = ?1", [comment_id])?;
        }
        let visible: i64 = tx.query_row(
            "SELECT COUNT(*) FROM comments WHERE thread_id = ?1 AND deleted_at IS NULL",
            [&thread_id],
            |r| r.get(0),
        )?;
        if visible == 0 {
            tx.execute("DELETE FROM threads WHERE id = ?1", [&thread_id])?;
        }
        tx.commit()?;
        Ok(visible == 0)
    }
}

fn doc_row(r: &rusqlite::Row) -> rusqlite::Result<Doc> {
    let kind: String = r.get(3)?;
    Ok(Doc {
        owner_id: r.get(0)?,
        document_id: r.get(1)?,
        sha256: r.get(2)?,
        kind: documents::kind_from(&kind),
    })
}

/// A comment that is not deleted, in one of the document's threads: its thread and author.
fn visible_comment(
    c: &Connection,
    document_id: &str,
    comment_id: &str,
) -> Result<(String, String), AuthError> {
    c.query_row(
        "SELECT c.thread_id, c.author_id FROM comments c JOIN threads t ON t.id = c.thread_id
         WHERE c.id = ?1 AND t.document_id = ?2 AND c.deleted_at IS NULL",
        params![comment_id, document_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .ok_or_else(comment_gone)
}

/// Moves the anchored threads of `document_id` from `prev_sha` (the version being replaced) to `next`, with `lines`
/// mapping `prev_sha` to `next`. Runs in the push's transaction. Without `lines`, or for a thread placed on another
/// version (a push it missed), the quote search alone places the thread. Answers whether any thread changed.
pub(crate) fn reanchor_threads(
    tx: &Connection,
    document_id: &str,
    prev_sha: &str,
    lines: Option<&anchor::LineMap>,
    next_sha: &str,
    next: &str,
    html: bool,
) -> rusqlite::Result<bool> {
    let mut stmt = tx.prepare(
        "SELECT id, start_line, end_line, quote, outdated, anchor_sha256 FROM threads
         WHERE document_id = ?1 AND quote IS NOT NULL",
    )?;
    let rows: Vec<(anchor::Anchor, String)> = stmt
        .query_map([document_id], |r| {
            Ok((
                anchor::Anchor {
                    thread_id: r.get(0)?,
                    start_line: r.get(1)?,
                    end_line: r.get(2)?,
                    quote: r.get(3)?,
                    outdated: r.get::<_, i64>(4)? != 0,
                },
                r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        return Ok(false);
    }
    let (current, stale): (Vec<_>, Vec<_>) = rows.into_iter().partition(|(_, sha)| sha == prev_sha);
    let current: Vec<anchor::Anchor> = current.into_iter().map(|(a, _)| a).collect();
    let stale: Vec<anchor::Anchor> = stale.into_iter().map(|(a, _)| a).collect();
    let mut moved = anchor::reanchor(lines, next, &current, html);
    moved.extend(anchor::reanchor(None, next, &stale, html));
    for a in &moved {
        tx.execute(
            "UPDATE threads SET start_line = ?2, end_line = ?3, outdated = ?4, anchor_sha256 = ?5 WHERE id = ?1",
            params![a.thread_id, a.start_line, a.end_line, a.outdated as i64, next_sha],
        )?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use crate::store::PageAt;
    use ktrlr_cloud_proto::{DocumentKind, DocumentPush};

    use super::*;
    use crate::documents::sha256_hex;

    /// Hive's `sharedPlan` and `sharedPlanV2` from `comments_test.go`.
    const PLAN: &str =
        "---\ntitle: Plan\n---\n# Plan\n\nKeep the old ones for now.\n\nShip it on Friday.\n";
    const PLAN_V2: &str = "---\ntitle: Plan\n---\n# Plan\n\nIntro line.\n\nKeep the old ones for now, maybe.\n\nShip it on Friday.\n";

    struct Env {
        _dir: tempfile::TempDir,
        store: Store,
        owner: Actor,
        other: Actor,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let owner = store.create_account("owner@example.com").unwrap();
        let other = store.create_account("bea@example.com").unwrap();
        push(&store, &owner.id, PLAN);
        Env {
            _dir: dir,
            store,
            owner: Actor {
                account_id: owner.id,
                token: None,
            },
            other: Actor {
                account_id: other.id,
                token: Some("claude".into()),
            },
        }
    }

    fn push(store: &Store, account: &str, content: &str) -> crate::documents::Pushed {
        store
            .push_document(
                account,
                &DocumentPush {
                    machine: "box".into(),
                    project: "shared".into(),
                    path: "plan.md".into(),
                    kind: DocumentKind::Markdown,
                    title: None,
                    content: content.into(),
                    sha256: sha256_hex(content.as_bytes()),
                    project_kind: None,
                },
                &Default::default(),
            )
            .unwrap()
    }

    impl Env {
        fn doc(&self) -> Doc {
            let id = self
                .store
                .documents(&self.owner.account_id, &PageAt::first(1000))
                .unwrap()
                .items[0]
                .id
                .clone();
            self.store
                .owned_doc(&self.owner.account_id, &id)
                .unwrap()
                .unwrap()
        }

        fn thread(
            &self,
            by: &Actor,
            anchor: Option<(u32, &str)>,
            body: &str,
        ) -> Result<Thread, AuthError> {
            let doc = self.doc();
            self.store.create_thread(
                &doc,
                by,
                &ThreadCreate {
                    document_sha256: doc.sha256.clone(),
                    anchor: anchor.map(|(line, quote)| Anchor {
                        start_line: line,
                        end_line: line,
                        quote: quote.into(),
                        ..Anchor::default()
                    }),
                    body: body.into(),
                    agent: None,
                    person: false,
                },
                1_000,
            )
        }

        fn listed(&self, id: &str) -> Thread {
            self.store
                .threads(
                    &self.doc().document_id,
                    &Readers::SignedIn,
                    &PageAt::first(1000),
                )
                .unwrap()
                .items
                .into_iter()
                .find(|t| t.id == id)
                .unwrap()
        }
    }

    /// Hive's `TestPutReanchorsThreads`.
    #[test]
    fn a_push_moves_threads_marks_a_lost_quote_outdated_and_brings_it_back() {
        let e = env();
        let moved = e
            .thread(&e.other, Some((8, "Ship it on Friday")), "moves down")
            .unwrap();
        let edited = e
            .thread(&e.other, Some((6, "Keep the old ones")), "line edited")
            .unwrap();
        let general = e.thread(&e.other, None, "general").unwrap();

        assert!(push(&e.store, &e.owner.account_id, PLAN_V2).threads_moved);
        assert_eq!(e.listed(&moved.id).anchor.unwrap().start_line, 10);
        let edited = e.listed(&edited.id);
        assert_eq!(edited.anchor.unwrap().start_line, 8);
        assert!(!edited.outdated);
        assert_eq!(e.listed(&general.id).anchor, None);

        push(
            &e.store,
            &e.owner.account_id,
            &PLAN_V2.replace("Ship it on Friday.\n", ""),
        );
        let lost = e.listed(&moved.id);
        assert!(lost.outdated);
        assert_eq!(lost.anchor.unwrap().quote, "Ship it on Friday");

        push(&e.store, &e.owner.account_id, PLAN_V2);
        let back = e.listed(&moved.id);
        assert!(!back.outdated, "the quote came back");
        assert_eq!(back.anchor.unwrap().start_line, 10);
    }

    /// Hive's `TestPutWithSameBodySendsNothing`.
    #[test]
    fn the_same_body_again_moves_nothing() {
        let e = env();
        e.thread(&e.other, Some((8, "Ship it on Friday")), "x")
            .unwrap();
        assert!(!push(&e.store, &e.owner.account_id, PLAN).threads_moved);
    }

    /// Hive's `TestPutReanchorsAThreadAnEarlierPushMissed`.
    #[test]
    fn a_thread_on_a_version_that_is_gone_is_found_by_its_quote() {
        let e = env();
        let missed = e
            .thread(&e.other, Some((8, "Ship it on Friday")), "missed")
            .unwrap();
        e.store
            .with(|c| {
                c.execute(
                    "UPDATE threads SET start_line = 2, end_line = 2, anchor_sha256 = 'gone' WHERE id = ?1",
                    [&missed.id],
                )
            })
            .unwrap();
        push(&e.store, &e.owner.account_id, PLAN_V2);
        let found = e.listed(&missed.id);
        assert!(!found.outdated);
        assert_eq!(
            found.anchor.unwrap().start_line,
            10,
            "found by its quote, not its stale lines"
        );
    }

    #[test]
    fn a_thread_on_an_old_version_is_a_conflict_and_anchors_are_checked() {
        let e = env();
        let doc = e.doc();
        push(&e.store, &e.owner.account_id, PLAN_V2);
        let stale = e.store.create_thread(
            &doc,
            &e.other,
            &ThreadCreate {
                document_sha256: doc.sha256.clone(),
                anchor: None,
                body: "late".into(),
                agent: None,
                person: false,
            },
            1,
        );
        assert!(matches!(stale, Err(AuthError::Conflict(_))), "{stale:?}");

        for (line, quote) in [(0, "x"), (11, "x"), (1, "  ")] {
            let bad = e.thread(&e.other, Some((line, quote)), "body");
            assert!(
                matches!(bad, Err(AuthError::Invalid(_))),
                "{line} {quote:?}: {bad:?}"
            );
        }
        assert!(matches!(
            e.thread(&e.other, None, "  "),
            Err(AuthError::Invalid(_))
        ));
        let long = "x".repeat(MAX_COMMENT_BYTES + 1);
        assert!(matches!(
            e.thread(&e.other, None, &long),
            Err(AuthError::Invalid(_))
        ));
        let quote = "q".repeat(MAX_QUOTE_CHARS + 1);
        assert!(matches!(
            e.thread(&e.other, Some((1, &quote)), "b"),
            Err(AuthError::Invalid(_))
        ));
    }

    #[test]
    fn owners_and_authors_resolve_authors_edit_and_owners_delete() {
        let e = env();
        let carol = Actor {
            account_id: e.store.create_account("carol@example.com").unwrap().id,
            token: None,
        };
        let doc = e.doc();
        let thread = e
            .thread(&e.other, Some((8, "Ship it on Friday")), "first")
            .unwrap();
        assert_eq!(thread.author.agent.as_deref(), Some("claude"));
        let reply = e
            .store
            .reply(&doc, &thread.id, &e.owner, "reply", 2_000)
            .unwrap();

        assert!(matches!(
            e.store.set_resolved(&doc, &thread.id, &carol, true, 3),
            Err(AuthError::Forbidden(_))
        ));
        let resolved = e
            .store
            .set_resolved(&doc, &thread.id, &e.owner, true, 3_000)
            .unwrap();
        assert!(resolved.resolved_at.is_some());
        assert_eq!(
            resolved.resolved_by.unwrap().id.as_deref(),
            Some(e.owner.account_id.as_str())
        );
        let reopened = e
            .store
            .set_resolved(&doc, &thread.id, &e.other, false, 4)
            .unwrap();
        assert_eq!(reopened.resolved_at, None);

        assert!(matches!(
            e.store.edit_comment(&doc, &reply.id, &e.other, "no", 5),
            Err(AuthError::Forbidden(_))
        ));
        let edited = e
            .store
            .edit_comment(&doc, &reply.id, &e.owner, "changed", 5_000)
            .unwrap();
        assert_eq!(
            (edited.body.as_str(), edited.edited_at.is_some()),
            ("changed", true)
        );
        assert!(matches!(
            e.store.delete_comment(&doc, &reply.id, &carol, 6),
            Err(AuthError::Forbidden(_))
        ));

        let first = &thread.comments[0].id;
        assert!(
            !e.store
                .delete_comment(&doc, first, &e.owner, 6_000)
                .unwrap(),
            "the reply keeps the thread"
        );
        let tomb = e.listed(&thread.id);
        assert!(
            tomb.comments[0].deleted
                && tomb.comments[0].body.is_empty()
                && tomb.comments[0].author.is_none()
        );
        assert!(matches!(
            e.store.edit_comment(&doc, first, &e.other, "x", 7),
            Err(AuthError::NotFound(_))
        ));
        assert!(
            e.store
                .delete_comment(&doc, &reply.id, &e.owner, 7_000)
                .unwrap(),
            "the last comment takes the thread"
        );
        assert!(
            e.store
                .threads(&doc.document_id, &Readers::SignedIn, &PageAt::first(1000))
                .unwrap()
                .items
                .is_empty()
        );
    }

    #[test]
    fn a_token_writes_under_the_badge_it_names_and_a_person_has_none() {
        let e = env();
        let agent = e.other.clone().badged(Some(" fix-login "), false).unwrap();
        assert_eq!(agent.token.as_deref(), Some("fix-login"));
        assert_eq!(
            e.other
                .clone()
                .badged(None, false)
                .unwrap()
                .token
                .as_deref(),
            Some("claude")
        );
        assert_eq!(
            e.other.clone().badged(None, true).unwrap().token,
            None,
            "the hub writes for the token's person"
        );
        assert!(matches!(
            e.other.clone().badged(Some("claude"), true),
            Err(AuthError::Invalid(_))
        ));
        for bad in ["", "a\nb", "x\u{202E}y", &"x".repeat(MAX_AGENT_CHARS + 1)] {
            assert!(matches!(
                e.other.clone().badged(Some(bad), false),
                Err(AuthError::Invalid(_))
            ));
        }
        assert!(matches!(
            e.owner.clone().badged(Some("claude"), false),
            Err(AuthError::Invalid(_))
        ));
    }

    #[test]
    fn ids_reach_only_their_own_document_and_anonymous_readers_see_no_ids() {
        let e = env();
        let thread = e.thread(&e.other, None, "hello").unwrap();
        let mut elsewhere = e.doc();
        elsewhere.document_id = "d-other".into();
        assert!(matches!(
            e.store.reply(&elsewhere, &thread.id, &e.owner, "x", 1),
            Err(AuthError::NotFound(_))
        ));
        assert!(matches!(
            e.store
                .delete_comment(&elsewhere, &thread.comments[0].id, &e.owner, 1),
            Err(AuthError::NotFound(_))
        ));
        let doc = e.doc();
        let anonymous = &e
            .store
            .threads(
                &doc.document_id,
                &Readers::Anonymous {
                    owner_id: doc.owner_id.clone(),
                    document_id: doc.document_id.clone(),
                },
                &PageAt::first(1000),
            )
            .unwrap()
            .items[0];
        assert_eq!(anonymous.author.id, None);
        assert_eq!(anonymous.comments[0].author.as_ref().unwrap().id, None);
    }

    #[test]
    fn anonymous_readers_see_no_name_derived_from_an_email_or_a_token() {
        let e = env();
        let doc = e.doc();
        let thread = e.thread(&e.other, None, "from bea's agent").unwrap();
        e.store
            .reply(&doc, &thread.id, &e.owner, "from the owner", 2_000)
            .unwrap();
        let person = Actor {
            account_id: e.other.account_id.clone(),
            token: None,
        };
        e.store
            .reply(&doc, &thread.id, &person, "from bea", 3_000)
            .unwrap();
        let anonymous = Readers::Anonymous {
            owner_id: doc.owner_id.clone(),
            document_id: doc.document_id.clone(),
        };
        let read = |readers: &Readers| {
            e.store
                .threads(&doc.document_id, readers, &PageAt::first(10))
                .unwrap()
                .items
                .remove(0)
        };

        let seen = read(&anonymous);
        let names: Vec<(String, Option<String>)> = seen
            .comments
            .iter()
            .map(|c| {
                let a = c.author.clone().unwrap();
                (a.name, a.agent)
            })
            .collect();
        let bea = format!(
            "Reader {}",
            reader_code(&doc.document_id, &e.other.account_id)
        );
        assert_eq!(
            names,
            [
                (bea.clone(), Some("agent".into())),
                ("Owner".into(), None),
                (bea.clone(), None),
            ],
            "one reader keeps one name within the document"
        );
        let authors = serde_json::to_string(&(
            &seen.author,
            seen.comments.iter().map(|c| &c.author).collect::<Vec<_>>(),
        ))
        .unwrap();
        for leak in ["bea", "owner", "claude", &e.other.account_id] {
            assert!(!authors.contains(leak), "{leak} in {authors}");
        }
        assert_ne!(
            reader_code("d-elsewhere", &e.other.account_id),
            reader_code(&doc.document_id, &e.other.account_id),
            "another document gives another code"
        );

        // A display name is the person's own choice, so every reader sees it.
        e.store
            .set_display_name(&e.other.account_id, Some("Bea M."))
            .unwrap();
        assert_eq!(read(&anonymous).author.name, "Bea M.");

        let signed_in = read(&Readers::SignedIn);
        assert_eq!(
            (
                signed_in.comments[1].author.clone().unwrap().name,
                signed_in.author.agent.as_deref()
            ),
            ("owner".to_string(), Some("claude")),
            "signed-in readers keep the email's local part and the badge"
        );
    }

    #[test]
    fn caps_hold_threads_and_comments() {
        let e = env();
        let doc = e.doc();
        let thread = e.thread(&e.other, None, "t").unwrap();
        for i in 1..MAX_COMMENTS_PER_THREAD {
            e.store
                .reply(&doc, &thread.id, &e.owner, &format!("r{i}"), i)
                .unwrap();
        }
        assert!(matches!(
            e.store.reply(&doc, &thread.id, &e.owner, "over", 0),
            Err(AuthError::Invalid(_))
        ));
        for _ in 1..MAX_THREADS_PER_DOCUMENT {
            e.thread(&e.other, None, "t").unwrap();
        }
        assert!(matches!(
            e.thread(&e.other, None, "over"),
            Err(AuthError::Invalid(_))
        ));
    }
}
