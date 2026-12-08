//! Read links: one per document, revocable, with an optional expiry. The slug is the only secret, so a link that
//! expired, was revoked, or whose owner lost access answers exactly like a slug nobody made.

use base64::Engine;
use ktrlr_cloud_proto::{Share, SharedDocument};
use rusqlite::{OptionalExtension, params};

use crate::auth::{AuthError, rfc3339};
use crate::documents;
use crate::store::{PageAt, Paged, Store, new_id};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What every failed public read says, whatever the reason.
pub const NOT_FOUND: &str = "no such document";

/// `""` never expires; `1d`, `7d` and `30d` count from now.
pub fn expiry(expires_in: &str, now: i64) -> Result<Option<i64>, AuthError> {
    let days = match expires_in {
        "" => return Ok(None),
        "1d" => 1,
        "7d" => 7,
        "30d" => 30,
        _ => {
            return Err(AuthError::Invalid(
                r#"expires_in is "", "1d", "7d" or "30d""#.into(),
            ));
        }
    };
    Ok(Some(now + days * DAY_MS))
}

/// 16 random bytes: a slug nobody guesses.
fn new_slug() -> anyhow::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// A shared document before the owner check: the caller still asks whether a policy admits `account_id`.
pub struct PublicRead {
    pub account_id: String,
    pub document_id: String,
    pub document: SharedDocument,
}

const SHARE_COLUMNS: &str = "s.id, s.slug, s.expires_at, s.created_at, d.id, d.machine, d.project, d.path, d.kind, \
    d.title, d.sha256, d.size, d.version, d.created_at, d.updated_at";

fn share_row(r: &rusqlite::Row) -> rusqlite::Result<Share> {
    let expires_at: Option<i64> = r.get(2)?;
    Ok(Share {
        id: r.get(0)?,
        slug: r.get(1)?,
        expires_at: expires_at.map(rfc3339),
        created_at: rfc3339(r.get(3)?),
        document: documents::row_at(r, 4)?,
    })
}

/// A share that expired is no share: every read below filters it out, so a sweep is only tidying.
pub(crate) const LIVE: &str = "(s.expires_at IS NULL OR s.expires_at > ?)";

impl Store {
    /// Makes the document's link, or sets a new expiry on the live one it has, keeping its slug. None when the
    /// account does not own the document. An expired link is replaced with a new slug, so an old URL never wakes up.
    pub fn share_document(
        &self,
        account_id: &str,
        document_id: &str,
        expires_at: Option<i64>,
        now: i64,
    ) -> anyhow::Result<Option<(Share, bool)>> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let owned = tx
            .query_row(
                "SELECT 1 FROM documents WHERE id = ?1 AND account_id = ?2",
                params![document_id, account_id],
                |_| Ok(()),
            )
            .optional()?;
        if owned.is_none() {
            return Ok(None);
        }
        tx.execute(
            "DELETE FROM shares WHERE document_id = ?1 AND expires_at IS NOT NULL AND expires_at <= ?2",
            params![document_id, now],
        )?;
        let updated = tx.execute(
            "UPDATE shares SET expires_at = ?2 WHERE document_id = ?1",
            params![document_id, expires_at],
        )?;
        let created = updated == 0;
        if created {
            tx.execute(
                "INSERT INTO shares (id, account_id, document_id, slug, expires_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![new_id("sh")?, account_id, document_id, new_slug()?, expires_at, now],
            )?;
        }
        let share = tx.query_row(
            &format!("SELECT {SHARE_COLUMNS} FROM shares s JOIN documents d ON d.id = s.document_id WHERE s.document_id = ?1"),
            [document_id],
            share_row,
        )?;
        tx.commit()?;
        Ok(Some((share, created)))
    }

    /// Revokes the document's link. False when the account does not own the document; a document with no link is
    /// already revoked.
    pub fn unshare_document(&self, account_id: &str, document_id: &str) -> anyhow::Result<bool> {
        self.with(|c| {
            let owned = c
                .query_row(
                    "SELECT 1 FROM documents WHERE id = ?1 AND account_id = ?2",
                    params![document_id, account_id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if owned {
                c.execute("DELETE FROM shares WHERE document_id = ?1", [document_id])?;
            }
            Ok(owned)
        })
    }

    /// The account's live links, newest first, one page at a time.
    pub fn shares(
        &self,
        account_id: &str,
        now: i64,
        page: &PageAt,
    ) -> Result<Paged<Share>, AuthError> {
        let after = page.after_ms()?;
        let rows = self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {SHARE_COLUMNS}, s.created_at FROM shares s JOIN documents d ON d.id = s.document_id
                 WHERE s.account_id = ? AND {LIVE}
                   AND (?3 IS NULL OR s.created_at < ?3 OR (s.created_at = ?3 AND s.id > ?4))
                 ORDER BY s.created_at DESC, s.id LIMIT ?5"
            ))?;
            let rows = stmt.query_map(
                params![account_id, now, after.map(|a| a.0), after.map(|a| a.1), page.fetch()],
                |r| {
                    let share = share_row(r)?;
                    let cursor = format!("{}.{}", r.get::<_, i64>(15)?, share.id);
                    Ok((share, cursor))
                },
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        Ok(Paged::from_rows(rows, page.limit))
    }

    /// The document behind a live slug.
    pub fn shared_document(&self, slug: &str, now: i64) -> anyhow::Result<Option<PublicRead>> {
        self.with(|c| {
            c.query_row(
                &format!(
                    "SELECT s.account_id, d.path, d.kind, d.title, a.display_name, d.updated_at, b.content, d.id, d.sha256
                     FROM shares s JOIN documents d ON d.id = s.document_id JOIN blobs b ON b.sha256 = d.sha256
                     JOIN accounts a ON a.id = s.account_id
                     WHERE s.slug = ? AND {LIVE}"
                ),
                params![slug, now],
                |r| {
                    let path: String = r.get(1)?;
                    let kind: String = r.get(2)?;
                    Ok(PublicRead {
                        account_id: r.get(0)?,
                        document_id: r.get(7)?,
                        document: SharedDocument {
                            name: path.rsplit('/').next().unwrap_or(&path).to_owned(),
                            kind: documents::kind_from(&kind),
                            title: r.get(3)?,
                            owner: r.get(4)?,
                            updated_at: r.get(5)?,
                            sha256: r.get(8)?,
                            content: String::from_utf8_lossy(&r.get::<_, Vec<u8>>(6)?).into_owned(),
                            frame_url: None,
                        },
                    })
                },
            )
            .optional()
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::store::PageAt;
    use ktrlr_cloud_proto::{DocumentKind, DocumentPush};

    use super::*;
    use crate::documents::sha256_hex;

    fn store_with_doc() -> (tempfile::TempDir, Store, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap();
        let content = "# plan";
        let pushed = store
            .push_document(
                &a.id,
                &DocumentPush {
                    machine: "box".into(),
                    project: "shared".into(),
                    path: "notes/plan.md".into(),
                    kind: DocumentKind::Markdown,
                    title: None,
                    content: content.into(),
                    sha256: sha256_hex(content.as_bytes()),
                    project_kind: None,
                },
                &Default::default(),
            )
            .unwrap();
        (dir, store, a.id, pushed.document.id)
    }

    #[test]
    fn sharing_again_keeps_the_slug_and_changes_the_expiry() {
        let (_dir, store, account, doc) = store_with_doc();
        let (first, created) = store
            .share_document(&account, &doc, None, 1_000)
            .unwrap()
            .unwrap();
        assert!(created);
        assert_eq!(first.slug.len(), 22);
        let (again, created) = store
            .share_document(&account, &doc, Some(5_000), 2_000)
            .unwrap()
            .unwrap();
        assert!(!created);
        assert_eq!(
            (again.id, again.slug.clone()),
            (first.id, first.slug.clone())
        );
        assert!(again.expires_at.is_some());
        let read = store.shared_document(&first.slug, 2_000).unwrap().unwrap();
        assert_eq!(read.document.name, "plan.md");
        assert_eq!(read.document.content, "# plan");
        assert_eq!(
            store
                .shares(&account, 2_000, &PageAt::first(1000))
                .unwrap()
                .items
                .len(),
            1
        );
    }

    #[test]
    fn an_expired_link_reads_as_missing_and_sharing_again_makes_a_new_slug() {
        let (_dir, store, account, doc) = store_with_doc();
        let (old, _) = store
            .share_document(&account, &doc, Some(5_000), 1_000)
            .unwrap()
            .unwrap();
        assert!(store.shared_document(&old.slug, 4_999).unwrap().is_some());
        assert!(store.shared_document(&old.slug, 5_000).unwrap().is_none());
        assert!(
            store
                .shares(&account, 5_000, &PageAt::first(1000))
                .unwrap()
                .items
                .is_empty()
        );
        let (new, created) = store
            .share_document(&account, &doc, None, 6_000)
            .unwrap()
            .unwrap();
        assert!(created);
        assert_ne!(new.slug, old.slug);
        assert!(store.shared_document(&old.slug, 6_000).unwrap().is_none());
    }

    #[test]
    fn only_the_owner_shares_or_revokes() {
        let (_dir, store, account, doc) = store_with_doc();
        let other = store.create_account("bo@example.com").unwrap();
        assert!(
            store
                .share_document(&other.id, &doc, None, 1)
                .unwrap()
                .is_none()
        );
        let (share, _) = store
            .share_document(&account, &doc, None, 1)
            .unwrap()
            .unwrap();
        assert!(!store.unshare_document(&other.id, &doc).unwrap());
        assert!(store.shared_document(&share.slug, 2).unwrap().is_some());
        assert!(store.unshare_document(&account, &doc).unwrap());
        assert!(store.shared_document(&share.slug, 2).unwrap().is_none());
        assert!(
            store.unshare_document(&account, &doc).unwrap(),
            "revoking twice is fine"
        );
    }

    #[test]
    fn a_link_goes_with_its_document() {
        let (_dir, store, account, doc) = store_with_doc();
        store.share_document(&account, &doc, None, 1).unwrap();
        store
            .with(|c| c.execute("DELETE FROM documents WHERE id = ?1", [&doc]))
            .unwrap();
        let left: i64 = store
            .with(|c| c.query_row("SELECT COUNT(*) FROM shares", [], |r| r.get(0)))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn expiry_choices() {
        assert_eq!(expiry("", 10).unwrap(), None);
        assert_eq!(expiry("1d", 0).unwrap(), Some(DAY_MS));
        assert_eq!(expiry("30d", 0).unwrap(), Some(30 * DAY_MS));
        assert!(expiry("90d", 0).is_err());
    }
}
