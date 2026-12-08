//! Full-text search over an account's documents: an FTS5 index of each document's title, path and text, kept in
//! step with pushes. Title matches weigh most, then the path, then the text, as Hive's search did.

use ktrlr_cloud_proto::{DocumentKind, SearchHit, TextPart};
use rusqlite::{Connection, params};

use crate::documents::{self, SourceFilter};
use crate::store::Store;

pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 50;
/// The longest query the server takes, in bytes.
pub const MAX_QUERY: usize = 200;
const MAX_TERMS: usize = 8;
const MIN_TERM_CHARS: usize = 2;

/// Private-use characters that cannot reach the index (`indexable` drops them), so a match mark never comes from a
/// document's own text.
const MARK_START: char = '\u{E000}';
const MARK_END: char = '\u{E001}';

/// The FTS5 query for what a person typed: every word must match, each as a prefix. The words are quoted, so FTS5
/// syntax in the text (`OR`, `NEAR`, `"`, `*`, `:`) is searched for, never run. None when nothing is left to find.
pub fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        // A one-character prefix matches most of the index: it costs the most and finds nothing useful (audit L3).
        .filter(|t| t.chars().count() >= MIN_TERM_CHARS)
        .take(MAX_TERMS)
        .map(|t| format!("\"{t}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// The title a reader shows: the document's own, else its file name.
pub fn display_title(title: Option<&str>, path: &str) -> String {
    match title {
        Some(t) if !t.trim().is_empty() => t.to_owned(),
        _ => path.rsplit('/').next().unwrap_or(path).to_owned(),
    }
}

fn indexable(text: &str) -> String {
    text.replace([MARK_START, MARK_END], "")
}

/// The words a reader sees. HTML loses its tags, comments, scripts and styles, and its common entities become the
/// characters they stand for; Markdown is indexed as written.
pub fn search_text(kind: DocumentKind, content: &str) -> String {
    match kind {
        DocumentKind::Markdown => indexable(content),
        DocumentKind::Html => indexable(&html_text(content)),
    }
}

fn html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(open) = html[at..].find('<').map(|i| at + i) {
        out.push_str(&html[at..open]);
        let rest = &lower[open..];
        let skip_to = if rest.starts_with("<!--") {
            lower[open..].find("-->").map(|i| open + i + 3)
        } else if let Some(tag) = ["<script", "<style"]
            .into_iter()
            .find(|t| rest.starts_with(t))
        {
            let close = format!("</{}", &tag[1..]);
            lower[open..]
                .find(&close)
                .and_then(|i| lower[open + i..].find('>').map(|j| open + i + j + 1))
        } else {
            lower[open..].find('>').map(|i| open + i + 1)
        };
        let Some(next) = skip_to else {
            at = html.len();
            break;
        };
        out.push(' ');
        at = next;
    }
    out.push_str(&html[at..]);
    out.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// Puts a document's current title, path and text in the index, replacing what it had. The caller's transaction
/// covers the push, so the index never names a version the documents table does not.
pub(crate) fn index_document(
    conn: &Connection,
    document_id: &str,
    account_id: &str,
    title: Option<&str>,
    path: &str,
    kind: DocumentKind,
    content: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM documents_fts WHERE document_id = ?1",
        [document_id],
    )?;
    conn.execute(
        "INSERT INTO documents_fts (title, path, body, document_id, account_id) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            indexable(&display_title(title, path)),
            indexable(path),
            search_text(kind, content),
            document_id,
            account_id
        ],
    )?;
    Ok(())
}

/// Indexes every document the index lacks: those stored before the index existed.
pub(crate) fn index_missing(conn: &Connection) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT d.id, d.account_id, d.title, d.path, d.kind, b.content FROM documents d JOIN blobs b ON b.sha256 = d.sha256
         WHERE d.id NOT IN (SELECT document_id FROM documents_fts)",
    )?;
    let missing = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Vec<u8>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, account, title, path, kind, content) in missing {
        index_document(
            conn,
            &id,
            &account,
            title.as_deref(),
            &path,
            documents::kind_from(&kind),
            &String::from_utf8_lossy(&content),
        )?;
    }
    Ok(())
}

/// Cuts FTS5 `highlight`/`snippet` output at the marks.
fn parts(marked: &str) -> Vec<TextPart> {
    let mut out = Vec::new();
    let mut hit = false;
    let mut text = String::new();
    for c in marked.chars() {
        if c == MARK_START || c == MARK_END {
            if !text.is_empty() {
                out.push(TextPart {
                    text: std::mem::take(&mut text),
                    hit,
                });
            }
            hit = c == MARK_START;
        } else {
            text.push(c);
        }
    }
    if !text.is_empty() {
        out.push(TextPart { text, hit });
    }
    out
}

impl Store {
    /// The account's documents that match `text`, best first. Only the account's own documents are searched.
    pub fn search(
        &self,
        account_id: &str,
        text: &str,
        filter: &SourceFilter,
        limit: usize,
    ) -> anyhow::Result<Vec<SearchHit>> {
        let Some(query) = fts_query(text) else {
            return Ok(Vec::new());
        };
        let limit = limit.clamp(1, MAX_LIMIT) as i64;
        let (start, end) = (MARK_START.to_string(), MARK_END.to_string());
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT d.id, d.machine, d.project, d.path, d.kind, d.title, d.sha256, d.size, d.version, d.created_at,
                        d.updated_at,
                        highlight(documents_fts, 0, ?3, ?4),
                        highlight(documents_fts, 1, ?3, ?4),
                        snippet(documents_fts, 2, ?3, ?4, '…', 24)
                 FROM documents_fts f JOIN documents d ON d.id = f.document_id
                 WHERE documents_fts MATCH ?1 AND f.account_id = ?2 AND d.account_id = ?2
                   AND (?6 IS NULL OR d.machine = ?6) AND (?7 IS NULL OR d.project = ?7)
                   AND (?8 IS NULL OR d.path = ?8)
                 ORDER BY bm25(documents_fts, 20.0, 10.0, 1.0), d.updated_at DESC
                 LIMIT ?5",
            )?;
            let rows = stmt.query_map(
                params![query, account_id, start, end, limit, filter.machine, filter.project, filter.path],
                |r| {
                let snippet = parts(&r.get::<_, String>(13)?);
                Ok(SearchHit {
                    document: documents::row_at(r, 0)?,
                    title: parts(&r.get::<_, String>(11)?),
                    path: parts(&r.get::<_, String>(12)?),
                    snippet: if snippet.iter().any(|p| p.hit) {
                        snippet
                    } else {
                        Vec::new()
                    },
                })
            },
            )?;
            rows.collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use ktrlr_cloud_proto::DocumentPush;

    use super::*;
    use crate::documents::sha256_hex;

    fn push(
        store: &Store,
        account: &str,
        path: &str,
        title: Option<&str>,
        content: &str,
    ) -> String {
        push_kind(store, account, path, title, DocumentKind::Markdown, content)
    }

    fn push_kind(
        store: &Store,
        account: &str,
        path: &str,
        title: Option<&str>,
        kind: DocumentKind,
        content: &str,
    ) -> String {
        store
            .push_document(
                account,
                &DocumentPush {
                    machine: "box".into(),
                    project: "shared".into(),
                    path: path.into(),
                    kind,
                    title: title.map(Into::into),
                    content: content.into(),
                    sha256: sha256_hex(content.as_bytes()),
                    project_kind: None,
                },
                &Default::default(),
            )
            .unwrap()
            .document
            .id
    }

    fn hit_words(parts: &[TextPart]) -> Vec<String> {
        parts
            .iter()
            .filter(|p| p.hit)
            .map(|p| p.text.clone())
            .collect()
    }

    fn ids(hits: &[SearchHit]) -> Vec<String> {
        hits.iter().map(|h| h.document.id.clone()).collect()
    }

    #[test]
    fn finds_by_title_path_and_text_with_marked_snippets() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        let by_title = push(
            &store,
            &a,
            "notes/one.md",
            Some("Launch checklist"),
            "# Launch checklist\n\nNothing else.",
        );
        let by_path = push(&store, &a, "rollout/two.md", None, "# Two\n\nSteps.");
        let by_body = push(
            &store,
            &a,
            "notes/three.md",
            Some("Three"),
            "# Three\n\nWe ship the rollout on Friday after the freeze lifts.",
        );

        let found = store
            .search(&a, "checklist", &SourceFilter::default(), 20)
            .unwrap();
        assert_eq!(ids(&found), [by_title]);
        assert_eq!(hit_words(&found[0].title), ["checklist"]);

        let found = store
            .search(&a, "rollout", &SourceFilter::default(), 20)
            .unwrap();
        assert_eq!(
            ids(&found),
            [by_path.clone(), by_body.clone()],
            "a path match outranks a text match"
        );
        assert_eq!(hit_words(&found[0].path), ["rollout"]);
        assert!(found[0].snippet.is_empty(), "only the path matched");
        let snippet: String = found[1].snippet.iter().map(|p| p.text.as_str()).collect();
        assert!(snippet.contains("ship the rollout on Friday"), "{snippet}");
        assert_eq!(hit_words(&found[1].snippet), ["rollout"]);

        let two = &store
            .search(&a, "two", &SourceFilter::default(), 20)
            .unwrap()[0];
        assert_eq!(
            two.title
                .iter()
                .map(|p| p.text.as_str())
                .collect::<String>(),
            "two.md",
            "a document with no title shows its file name"
        );
    }

    #[test]
    fn words_match_as_prefixes_and_all_must_match() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        let doc = push(
            &store,
            &a,
            "plan.md",
            Some("Plan"),
            "Deploying the server on Friday.",
        );
        assert_eq!(
            ids(&store
                .search(&a, "depl", &SourceFilter::default(), 20)
                .unwrap()),
            std::slice::from_ref(&doc)
        );
        assert_eq!(
            ids(&store
                .search(&a, "server fri", &SourceFilter::default(), 20)
                .unwrap()),
            [doc]
        );
        assert!(
            store
                .search(&a, "server monday", &SourceFilter::default(), 20)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .search(&a, "  ", &SourceFilter::default(), 20)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn fts_syntax_is_searched_for_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        push(&store, &a, "plan.md", None, "alpha beta");
        for text in [
            "\"",
            "alpha OR",
            "NEAR(alpha beta)",
            "title:alpha",
            "*",
            "alpha AND NOT",
            "-alpha",
            "a\"b",
        ] {
            store
                .search(&a, text, &SourceFilter::default(), 20)
                .unwrap_or_else(|e| panic!("{text:?}: {e:#}"));
        }
        assert!(
            store
                .search(&a, "alpha OR gamma", &SourceFilter::default(), 20)
                .unwrap()
                .is_empty(),
            "OR is a word to find, not an operator"
        );
    }

    #[test]
    fn an_account_searches_only_its_own_documents() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        let b = store.create_account("bo@example.com").unwrap().id;
        push(&store, &a, "plan.md", None, "secret roadmap");
        assert!(
            store
                .search(&b, "roadmap", &SourceFilter::default(), 20)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .search(&a, "roadmap", &SourceFilter::default(), 20)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_push_replaces_the_indexed_text_and_a_deleted_document_leaves_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        let doc = push(&store, &a, "plan.md", None, "old words");
        push(&store, &a, "plan.md", None, "new words");
        assert!(
            store
                .search(&a, "old", &SourceFilter::default(), 20)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            ids(&store
                .search(&a, "new", &SourceFilter::default(), 20)
                .unwrap()),
            std::slice::from_ref(&doc)
        );
        store
            .with(|c| c.execute("DELETE FROM documents WHERE id = ?1", [&doc]))
            .unwrap();
        let left: i64 = store
            .with(|c| c.query_row("SELECT COUNT(*) FROM documents_fts", [], |r| r.get(0)))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn html_is_indexed_without_its_markup() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        push_kind(
            &store,
            &a,
            "report.html",
            None,
            DocumentKind::Html,
            "<html><head><style>.quarterly { color: red }</style><script>var hidden = 1;</script></head>\
             <body><!-- draft --><p class=\"note\">Revenue &amp; costs</p></body></html>",
        );
        assert_eq!(
            store
                .search(&a, "revenue costs", &SourceFilter::default(), 20)
                .unwrap()
                .len(),
            1
        );
        for markup in ["quarterly", "hidden", "draft", "note", "class"] {
            assert!(
                store
                    .search(&a, markup, &SourceFilter::default(), 20)
                    .unwrap()
                    .is_empty(),
                "{markup} is markup, not text"
            );
        }
        assert_eq!(
            html_text("<p>a &lt;b&gt; &amp;amp;</p>").trim(),
            "a <b> &amp;"
        );
    }

    #[test]
    fn a_document_cannot_forge_a_match_mark() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        push(
            &store,
            &a,
            "plan.md",
            Some("x\u{E000}fake\u{E001}"),
            "zebra \u{E000}fake\u{E001}",
        );
        let hit = &store
            .search(&a, "zebra", &SourceFilter::default(), 20)
            .unwrap()[0];
        assert_eq!(hit_words(&hit.snippet), ["zebra"]);
        assert!(hit_words(&hit.title).is_empty());
    }

    #[test]
    fn documents_stored_before_the_index_are_indexed_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("ada@example.com").unwrap().id;
        push(&store, &a, "plan.md", None, "kept words");
        store
            .with(|c| c.execute("DELETE FROM documents_fts", []))
            .unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store
                .search(&a, "kept", &SourceFilter::default(), 20)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn queries_quote_every_word() {
        assert_eq!(
            fts_query("plan v2.md").as_deref(),
            Some("\"plan\"* \"v2\"* \"md\"*")
        );
        assert_eq!(fts_query(" \" * : "), None);
    }
}
