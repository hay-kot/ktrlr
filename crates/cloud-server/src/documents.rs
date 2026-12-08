//! Documents pushed from ktrlr. A document's source is `(machine, project, path)` within its owner's account, so a
//! push from the same source replaces it and two machines never collide. Content lives once per SHA-256 in `blobs`.

use ktrlr_cloud_proto::{
    Document, DocumentBody, DocumentKind, DocumentLink, DocumentPush, ListedDocument, ProjectKind,
    ProjectSummary,
};
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::auth::{AuthError, rfc3339};
use crate::config::Quota;
use crate::store::{PageAt, Paged, Store, new_id};

/// A pushed document's largest size. The daemon reads at most 2 MiB of text from Drive.
pub const MAX_CONTENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_NAME: usize = 1024;

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

/// The longest title a document keeps.
pub const MAX_TITLE: usize = 1024;

/// Whether `text` holds a bidi embedding, override or isolate control (U+202A-U+202E, U+2066-U+2069). They show text
/// in another order than it is stored, so `ok\u{202E}dm.exe` reads as `okexe.md` (audit L2).
pub fn has_bidi_control(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
}

fn invalid(message: impl Into<String>) -> AuthError {
    AuthError::Invalid(message.into())
}

/// Checks a push before anything is written: a source part that is empty, too long or not one line, a path that
/// climbs out with `..`, a title that is too long or not one line, bidi controls in any of them, content over the
/// limit, or a hash that does not match the content.
pub fn check(push: &DocumentPush) -> Result<(), AuthError> {
    for (name, value) in [
        ("machine", &push.machine),
        ("project", &push.project),
        ("path", &push.path),
    ] {
        if value.trim().is_empty() {
            return Err(invalid(format!("{name} is empty")));
        }
        if value.len() > MAX_NAME || value.chars().any(char::is_control) {
            return Err(invalid(format!(
                "{name} is one line of at most {MAX_NAME} bytes"
            )));
        }
        if has_bidi_control(value) {
            return Err(invalid(format!(
                "{name} has a bidi control character, which shows text out of order"
            )));
        }
    }
    if let Some(title) = &push.title {
        if title.len() > MAX_TITLE || title.chars().any(char::is_control) {
            return Err(invalid(format!(
                "title is one line of at most {MAX_TITLE} bytes"
            )));
        }
        if has_bidi_control(title) {
            return Err(invalid(
                "title has a bidi control character, which shows text out of order",
            ));
        }
    }
    if push.machine.contains('/') {
        return Err(invalid("machine is a machine's name, without /"));
    }
    if push.path.starts_with('/')
        || push
            .path
            .split('/')
            .any(|part| part == ".." || part.is_empty())
    {
        return Err(invalid(
            "path is relative to the project, with no .. and no empty part",
        ));
    }
    if push.content.len() > MAX_CONTENT_BYTES {
        return Err(invalid(format!(
            "the document is {} bytes; the limit is {MAX_CONTENT_BYTES}",
            push.content.len()
        )));
    }
    if sha256_hex(push.content.as_bytes()) != push.sha256 {
        return Err(invalid(
            "sha256 does not match the content: nothing was stored",
        ));
    }
    Ok(())
}

const COLUMNS: &str =
    "id, machine, project, path, kind, title, sha256, size, version, created_at, updated_at";

/// `COLUMNS` on the `d` alias, for queries that join shares.
const D_COLUMNS: &str = "d.id, d.machine, d.project, d.path, d.kind, d.title, d.sha256, d.size, d.version, \
     d.created_at, d.updated_at";

/// Narrows a listing or a search to one source. A field left out does not narrow.
#[derive(Debug, Clone, Default)]
pub struct SourceFilter {
    pub machine: Option<String>,
    pub project: Option<String>,
    /// One document's path, so a hub can ask whether the server still holds what it pushed.
    pub path: Option<String>,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Document> {
    row_at(r, 0)
}

/// A document from the `COLUMNS` that start at column `at`, for queries that join other tables first.
pub(crate) fn row_at(r: &rusqlite::Row, at: usize) -> rusqlite::Result<Document> {
    let kind: String = r.get(at + 4)?;
    Ok(Document {
        id: r.get(at)?,
        machine: r.get(at + 1)?,
        project: r.get(at + 2)?,
        path: r.get(at + 3)?,
        kind: kind_from(&kind),
        title: r.get(at + 5)?,
        sha256: r.get(at + 6)?,
        size: r.get::<_, i64>(at + 7)? as u64,
        version: r.get(at + 8)?,
        created_at: r.get(at + 9)?,
        updated_at: r.get(at + 10)?,
    })
}

pub(crate) fn kind_from(text: &str) -> DocumentKind {
    if text == "html" {
        DocumentKind::Html
    } else {
        DocumentKind::Markdown
    }
}

fn kind_text(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Markdown => "markdown",
        DocumentKind::Html => "html",
    }
}

/// Refuses a push that would take the account past its quota. `replacing` is the document the push replaces, whose
/// size the new one takes over.
fn check_quota(
    tx: &rusqlite::Transaction,
    account_id: &str,
    replacing: Option<&str>,
    size: i64,
    quota: &Quota,
) -> Result<(), AuthError> {
    let (others, bytes): (i64, i64) = tx.query_row(
        "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM documents WHERE account_id = ?1 AND id IS NOT ?2",
        params![account_id, replacing],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if replacing.is_none() && others as u64 >= quota.documents {
        return Err(AuthError::TooLarge(format!(
            "the account holds at most {} documents: delete documents you no longer need to make room",
            quota.documents
        )));
    }
    if (bytes + size) as u64 > quota.bytes {
        return Err(AuthError::TooLarge(format!(
            "the account holds at most {} of documents: this push would make it {}. Delete documents you no longer need to make room",
            mib(quota.bytes),
            mib((bytes + size) as u64)
        )));
    }
    Ok(())
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

/// What a push did.
pub struct Pushed {
    pub document: Document,
    pub created: bool,
    pub changed: bool,
    /// The push moved at least one comment thread's anchor.
    pub threads_moved: bool,
}

impl Store {
    /// Adds or replaces the account's document from this source, in one transaction. The same content again writes
    /// nothing, not even the title, so a repeated push never moves `updated_at`. A changed body moves the document's
    /// comment threads in the same transaction, so no thread is placed on a version between the two.
    ///
    /// A push that would take the account past `quota` stores nothing and answers [`AuthError::TooLarge`]; a push
    /// that replaces a document counts the new size in place of the old one.
    pub fn push_document(
        &self,
        account_id: &str,
        push: &DocumentPush,
        quota: &Quota,
    ) -> Result<Pushed, AuthError> {
        let id = new_id("d")?;
        let now = jiff::Timestamp::now().to_string();
        // The line diff can take a while on a big push, so it runs before the lock. A push that lands in between
        // leaves the map for the wrong version, and the threads fall back to the quote search.
        let lines = self
            .anchored_version(account_id, push)?
            .map(|(sha, prev)| (sha, crate::anchor::LineMap::new(&prev, &push.content)));
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let existing = tx
            .query_row(
                &format!("SELECT {COLUMNS} FROM documents WHERE account_id = ?1 AND machine = ?2 AND project = ?3 AND path = ?4"),
                params![account_id, push.machine, push.project, push.path],
                row,
            )
            .optional()?;
        let project_kind = push.project_kind.map(|k| k.as_str());
        if let Some(document) = &existing
            && document.sha256 == push.sha256
            && document.kind == push.kind
        {
            // A hub that learned to send the kind fills it in for documents it pushed before, without a new version.
            if project_kind.is_some() {
                tx.execute(
                    "UPDATE documents SET project_kind = ?2 WHERE id = ?1 AND project_kind IS NOT ?2",
                    params![document.id, project_kind],
                )?;
                tx.commit()?;
            }
            return Ok(Pushed {
                document: document.clone(),
                created: false,
                changed: false,
                threads_moved: false,
            });
        }
        let size = push.content.len() as i64;
        check_quota(
            &tx,
            account_id,
            existing.as_ref().map(|d| d.id.as_str()),
            size,
            quota,
        )?;
        tx.execute(
            "INSERT INTO blobs (sha256, content) VALUES (?1, ?2) ON CONFLICT(sha256) DO NOTHING",
            params![push.sha256, push.content.as_bytes()],
        )?;
        let kind = kind_text(push.kind);
        let id = match &existing {
            Some(document) => {
                tx.execute(
                    "UPDATE documents SET kind = ?2, title = ?3, sha256 = ?4, size = ?5, version = version + 1, updated_at = ?6,
                     project_kind = COALESCE(?7, project_kind) WHERE id = ?1",
                    params![document.id, kind, push.title, push.sha256, size, now, project_kind],
                )?;
                document.id.clone()
            }
            None => {
                tx.execute(
                    "INSERT INTO documents (id, account_id, machine, project, path, kind, title, sha256, size, version, created_at, updated_at, project_kind)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?10, ?11)",
                    params![id, account_id, push.machine, push.project, push.path, kind, push.title, push.sha256, size, now, project_kind],
                )?;
                id
            }
        };
        crate::search::index_document(
            &tx,
            &id,
            account_id,
            push.title.as_deref(),
            &push.path,
            push.kind,
            &push.content,
        )?;
        let threads_moved = match &existing {
            Some(document) if document.sha256 != push.sha256 => crate::threads::reanchor_threads(
                &tx,
                &id,
                &document.sha256,
                lines
                    .as_ref()
                    .filter(|(sha, _)| *sha == document.sha256)
                    .map(|(_, map)| map),
                &push.sha256,
                &push.content,
                push.kind == DocumentKind::Html,
            )?,
            _ => false,
        };
        // The blob this push let go goes with it when no document names it any more. Only that one: the push is the
        // only way a document stops naming a blob (audit L14).
        if let Some(document) = &existing
            && document.sha256 != push.sha256
        {
            tx.execute(
                "DELETE FROM blobs WHERE sha256 = ?1 AND NOT EXISTS (SELECT 1 FROM documents WHERE sha256 = ?1)",
                [&document.sha256],
            )?;
        }
        let document = tx.query_row(
            &format!("SELECT {COLUMNS} FROM documents WHERE id = ?1"),
            [&id],
            row,
        )?;
        tx.commit()?;
        Ok(Pushed {
            document,
            created: existing.is_none(),
            changed: true,
            threads_moved,
        })
    }

    /// The current version's sha256 and content of the document this push replaces, when the push changes it and a
    /// thread is anchored to that version.
    fn anchored_version(
        &self,
        account_id: &str,
        push: &DocumentPush,
    ) -> anyhow::Result<Option<(String, String)>> {
        self.with(|c| {
            c.query_row(
                "SELECT d.sha256, b.content FROM documents d JOIN blobs b ON b.sha256 = d.sha256
                 WHERE d.account_id = ?1 AND d.machine = ?2 AND d.project = ?3 AND d.path = ?4 AND d.sha256 != ?5
                   AND EXISTS (SELECT 1 FROM threads t WHERE t.document_id = d.id AND t.quote IS NOT NULL
                               AND t.anchor_sha256 = d.sha256)",
                params![account_id, push.machine, push.project, push.path, push.sha256],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        String::from_utf8_lossy(&r.get::<_, Vec<u8>>(1)?).into_owned(),
                    ))
                },
            )
            .optional()
        })
    }

    /// The account's documents, newest change first, one page at a time.
    pub fn documents(&self, account_id: &str, page: &PageAt) -> Result<Paged<Document>, AuthError> {
        let listed = self.listed_documents(account_id, &SourceFilter::default(), 0, page)?;
        Ok(Paged {
            items: listed.items.into_iter().map(|l| l.document).collect(),
            next: listed.next,
        })
    }

    /// The account's documents from the sources `filter` names, newest change first, one page at a time, each with
    /// the read link that is live at `now` (unix ms).
    pub fn listed_documents(
        &self,
        account_id: &str,
        filter: &SourceFilter,
        now: i64,
        page: &PageAt,
    ) -> Result<Paged<ListedDocument>, AuthError> {
        let after = page.after()?;
        let rows = self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {D_COLUMNS}, s.id IS NOT NULL, s.expires_at FROM documents d
                 LEFT JOIN shares s ON s.document_id = d.id AND (s.expires_at IS NULL OR s.expires_at > ?4)
                 WHERE d.account_id = ?1
                   AND (?2 IS NULL OR d.machine = ?2) AND (?3 IS NULL OR d.project = ?3)
                   AND (?8 IS NULL OR d.path = ?8)
                   AND (?5 IS NULL OR d.updated_at < ?5 OR (d.updated_at = ?5 AND d.id > ?6))
                 ORDER BY d.updated_at DESC, d.id LIMIT ?7"
            ))?;
            let rows = stmt.query_map(
                params![
                    account_id,
                    filter.machine,
                    filter.project,
                    now,
                    after.map(|a| a.0),
                    after.map(|a| a.1),
                    page.fetch(),
                    filter.path
                ],
                |r| {
                    let document = row(r)?;
                    let link = r.get::<_, bool>(11)?.then(|| -> rusqlite::Result<_> {
                        Ok(DocumentLink {
                            expires_at: r.get::<_, Option<i64>>(12)?.map(rfc3339),
                        })
                    });
                    let cursor = format!("{}.{}", document.updated_at, document.id);
                    Ok((
                        ListedDocument {
                            document,
                            link: link.transpose()?,
                        },
                        cursor,
                    ))
                },
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        Ok(Paged::from_rows(rows, page.limit))
    }

    /// The account's sources, `(machine, project)` in name order, one page at a time: how many documents each holds,
    /// its newest push and how many of its documents have a link live at `now` (unix ms). The cursor is the last
    /// source's machine and project in hex, since either may hold any character but a page cursor splits at its
    /// last `.`.
    pub fn projects(
        &self,
        account_id: &str,
        now: i64,
        page: &PageAt,
    ) -> Result<Paged<ProjectSummary>, AuthError> {
        let after = page
            .after()?
            .map(
                |(machine, project)| match (unhex(machine), unhex(project)) {
                    (Some(machine), Some(project)) => Ok((machine, project)),
                    _ => Err(AuthError::Invalid("after is not a page cursor".into())),
                },
            )
            .transpose()?;
        let rows = self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT d.machine, d.project, COUNT(*), MAX(d.updated_at), COUNT(s.id), MAX(d.project_kind) FROM documents d
                 LEFT JOIN shares s ON s.document_id = d.id AND (s.expires_at IS NULL OR s.expires_at > ?2)
                 WHERE d.account_id = ?1 AND (?3 IS NULL OR (d.machine, d.project) > (?3, ?4))
                 GROUP BY d.machine, d.project ORDER BY d.machine, d.project LIMIT ?5",
            )?;
            let rows = stmt.query_map(
                params![
                    account_id,
                    now,
                    after.as_ref().map(|a| &a.0),
                    after.as_ref().map(|a| &a.1),
                    page.fetch()
                ],
                |r| {
                    let project = ProjectSummary {
                        machine: r.get(0)?,
                        project: r.get(1)?,
                        documents: r.get::<_, i64>(2)? as u64,
                        updated_at: r.get(3)?,
                        links: r.get::<_, i64>(4)? as u64,
                        // The folder decides the kind, so every push of a project names the same one; MAX skips
                        // the documents pushed before kinds.
                        kind: r
                            .get::<_, Option<String>>(5)?
                            .as_deref()
                            .and_then(ProjectKind::parse),
                    };
                    let cursor = format!("{}.{}", hex(&project.machine), hex(&project.project));
                    Ok((project, cursor))
                },
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        Ok(Paged::from_rows(rows, page.limit))
    }

    /// A document with its text, when the account owns it.
    pub fn document(&self, account_id: &str, id: &str) -> anyhow::Result<Option<DocumentBody>> {
        self.with(|c| {
            c.query_row(
                "SELECT d.id, d.machine, d.project, d.path, d.kind, d.title, d.sha256, d.size, d.version, d.created_at, d.updated_at, blobs.content
                 FROM documents d JOIN blobs ON blobs.sha256 = d.sha256 WHERE d.account_id = ?1 AND d.id = ?2",
                params![account_id, id],
                |r| {
                    Ok(DocumentBody {
                        document: row(r)?,
                        content: String::from_utf8_lossy(&r.get::<_, Vec<u8>>(11)?).into_owned(),
                        frame_url: None,
                    })
                },
            )
            .optional()
        })
    }

    /// Removes one of the account's documents with everything that hangs off it: its link, threads and comments go by
    /// `ON DELETE CASCADE`, its search row by the `documents_fts_gone` trigger, and its blob when no other document
    /// holds the same bytes. The quota counts `documents` rows, so the room comes back at once. False when the account
    /// holds no document with this id, another account's included, so a stranger's id reads as a missing one.
    pub fn delete_document(&self, account_id: &str, id: &str) -> anyhow::Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let Some(sha256) = tx
            .query_row(
                "SELECT sha256 FROM documents WHERE id = ?1 AND account_id = ?2",
                params![id, account_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        tx.execute("DELETE FROM documents WHERE id = ?1", [id])?;
        // Only this document's blob: a scan of every blob would hold the lock for the whole store (audit L14).
        tx.execute(
            "DELETE FROM blobs WHERE sha256 = ?1 AND NOT EXISTS (SELECT 1 FROM documents WHERE sha256 = ?1)",
            [&sha256],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// A document's text, when the account owns it.
    pub fn document_content(&self, account_id: &str, id: &str) -> anyhow::Result<Option<String>> {
        self.with(|c| {
            c.query_row(
                "SELECT blobs.content FROM documents JOIN blobs ON blobs.sha256 = documents.sha256 WHERE documents.account_id = ?1 AND documents.id = ?2",
                params![account_id, id],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()
        })
        .map(|bytes| bytes.map(|b| String::from_utf8_lossy(&b).into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::PageAt;

    fn push(path: &str, content: &str) -> DocumentPush {
        DocumentPush {
            machine: "box".into(),
            project: "shared".into(),
            path: path.into(),
            kind: DocumentKind::Markdown,
            title: Some("Plan".into()),
            content: content.into(),
            sha256: sha256_hex(content.as_bytes()),
            project_kind: None,
        }
    }

    #[test]
    fn a_push_from_the_same_source_replaces_and_the_same_content_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap();
        let first = store
            .push_document(&a.id, &push("plan.md", "# one"), &Default::default())
            .unwrap();
        assert!(first.created && first.changed);
        assert_eq!(first.document.version, 1);

        let again = store
            .push_document(&a.id, &push("plan.md", "# one"), &Default::default())
            .unwrap();
        assert!(!again.created && !again.changed);
        assert_eq!(again.document, first.document);

        let edited = store
            .push_document(&a.id, &push("plan.md", "# two"), &Default::default())
            .unwrap();
        assert!(!edited.created && edited.changed);
        assert_eq!(
            (edited.document.id.clone(), edited.document.version),
            (first.document.id.clone(), 2)
        );
        assert_eq!(
            store
                .document_content(&a.id, &first.document.id)
                .unwrap()
                .as_deref(),
            Some("# two")
        );
        let blobs: i64 = store
            .with(|c| c.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0)))
            .unwrap();
        assert_eq!(blobs, 1, "the replaced content is gone");
    }

    #[test]
    fn a_push_drops_only_the_blob_it_let_go_and_keeps_one_another_account_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap();
        let b = store.create_account("bo@example.com").unwrap();
        let quota = Quota::default();
        store
            .push_document(&a.id, &push("plan.md", "# same"), &quota)
            .unwrap();
        store
            .push_document(&b.id, &push("plan.md", "# same"), &quota)
            .unwrap();
        let has = |content: &str| -> bool {
            store
                .with(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM blobs WHERE sha256 = ?1",
                        [sha256_hex(content.as_bytes())],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap()
                == 1
        };
        store
            .push_document(&a.id, &push("plan.md", "# ada's"), &quota)
            .unwrap();
        assert!(has("# same"), "bo's document still names it");
        store
            .push_document(&b.id, &push("plan.md", "# bo's"), &quota)
            .unwrap();
        assert!(!has("# same"), "the last push that named it let it go");
        assert!(has("# ada's") && has("# bo's"));
    }

    #[test]
    fn the_same_path_on_two_machines_or_two_accounts_is_two_documents() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap();
        let b = store.create_account("bo@example.com").unwrap();
        store
            .push_document(&a.id, &push("plan.md", "# box"), &Default::default())
            .unwrap();
        let local = DocumentPush {
            machine: "laptop".into(),
            ..push("plan.md", "# laptop")
        };
        store
            .push_document(&a.id, &local, &Default::default())
            .unwrap();
        store
            .push_document(&b.id, &push("plan.md", "# box"), &Default::default())
            .unwrap();
        let mut machines: Vec<String> = store
            .documents(&a.id, &PageAt::first(1000))
            .unwrap()
            .items
            .into_iter()
            .map(|d| d.machine)
            .collect();
        machines.sort();
        assert_eq!(machines, ["box", "laptop"]);
        assert_eq!(
            store
                .documents(&b.id, &PageAt::first(1000))
                .unwrap()
                .items
                .len(),
            1
        );
        let theirs = &store.documents(&b.id, &PageAt::first(1000)).unwrap().items[0];
        assert_eq!(
            store.document_content(&a.id, &theirs.id).unwrap(),
            None,
            "an account reads only its own"
        );
    }

    #[test]
    fn bad_pushes_are_refused() {
        let good = push("notes/plan.md", "# x");
        assert!(check(&good).is_ok());
        let long_title = DocumentPush {
            title: Some("é".repeat(MAX_TITLE / 2)),
            ..good.clone()
        };
        assert!(check(&long_title).is_ok(), "1024 bytes is allowed");
        for bad in [
            DocumentPush {
                sha256: "0".repeat(64),
                ..good.clone()
            },
            DocumentPush {
                path: "../x.md".into(),
                ..good.clone()
            },
            DocumentPush {
                path: "/x.md".into(),
                ..good.clone()
            },
            DocumentPush {
                path: "a//x.md".into(),
                ..good.clone()
            },
            DocumentPush {
                machine: "a/b".into(),
                ..good.clone()
            },
            DocumentPush {
                project: " ".into(),
                ..good.clone()
            },
            DocumentPush {
                path: "a\nb.md".into(),
                ..good.clone()
            },
            DocumentPush {
                path: "ok\u{202E}dm.exe".into(),
                ..good.clone()
            },
            DocumentPush {
                project: "a\u{2066}b".into(),
                ..good.clone()
            },
            DocumentPush {
                title: Some("x".repeat(MAX_TITLE + 1)),
                ..good.clone()
            },
            DocumentPush {
                title: Some("two\nlines".into()),
                ..good.clone()
            },
            DocumentPush {
                title: Some("plan\u{202D}".into()),
                ..good.clone()
            },
        ] {
            assert!(check(&bad).is_err(), "{bad:?}");
        }
    }
}
