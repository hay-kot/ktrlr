//! A full-text index of one machine's Drive: the title and body of every Markdown and HTML
//! document, in a SQLite FTS5 table.
//!
//! The index is derived data. It lives in its own file, never in the Drive root, and a sync
//! rebuilds anything it holds from the folders, so a caller may delete the file at any time.
//! A sync walks one project, compares each file's modified time and size with what it indexed
//! last, and reads only the files that differ.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::glossary;
use super::{DriveError, EntryKind, MAX_READ_BYTES, PERSONAL, Root, SHARED, WORKSPACES, file_stem, html_title, kind_of, split_front_matter, title_of, visible_dirs, walk};

/// Bumped when a table or what its rows hold changes. `Index::open` refuses a file with another version, and the caller deletes it.
const SCHEMA: &str = "3";

/// Marks around a match in a snippet. Control characters cannot occur in a document's text by accident.
const MATCH_OPEN: char = '\u{1}';
const MATCH_CLOSE: char = '\u{2}';

/// How many words a snippet holds around the match.
const SNIPPET_WORDS: u32 = 16;

/// A title match counts this many times a body match.
const TITLE_WEIGHT: f64 = 5.0;

pub struct Index {
    conn: Connection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub project: String,
    pub path: String,
    pub kind: EntryKind,
    pub title: Option<String>,
    /// Plain text around the best match, `…` where it was cut.
    pub snippet: String,
    /// Character ranges of `snippet` that matched, `[start, end)`.
    pub ranges: Vec<(u32, u32)>,
    /// RFC 3339, UTC.
    pub modified: String,
}

/// What a sync did: documents it read and indexed, and documents it dropped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Synced {
    pub indexed: u32,
    pub removed: u32,
}

impl Synced {
    fn add(&mut self, other: Synced) {
        self.indexed += other.indexed;
        self.removed += other.removed;
    }
}

impl Index {
    /// Opens the index at `path`, making it when it is missing. A file with another schema version is an error.
    pub fn open(path: &Path) -> Result<Index, DriveError> {
        let conn = Connection::open(path)?;
        // Searches read on their own connection while a sync writes, so a reader never waits for a whole walk.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Index::with(conn)
    }

    pub fn open_in_memory() -> Result<Index, DriveError> {
        Index::with(Connection::open_in_memory()?)
    }

    fn with(conn: Connection) -> Result<Index, DriveError> {
        let made: u32 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'meta'", [], |row| row.get(0))?;
        if made == 0 {
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE files (
                     id INTEGER PRIMARY KEY,
                     project TEXT NOT NULL,
                     path TEXT NOT NULL,
                     modified TEXT NOT NULL,
                     size INTEGER NOT NULL,
                     UNIQUE (project, path)
                 );
                 CREATE VIRTUAL TABLE docs USING fts5(project UNINDEXED, path UNINDEXED, title, body, tokenize = 'unicode61 remove_diacritics 2');
                 CREATE TABLE terms (
                     file INTEGER NOT NULL,
                     project TEXT NOT NULL,
                     path TEXT NOT NULL,
                     line INTEGER NOT NULL,
                     source INTEGER NOT NULL,
                     entry TEXT NOT NULL
                 );
                 CREATE INDEX terms_by_file ON terms (file);
                 CREATE INDEX terms_by_project ON terms (project, source);
                 CREATE TABLE term_errors (file INTEGER NOT NULL, project TEXT NOT NULL, path TEXT NOT NULL, source INTEGER NOT NULL, error TEXT NOT NULL);
                 CREATE INDEX term_errors_by_file ON term_errors (file);",
            )?;
        }
        let version = meta(&conn, "schema")?;
        match version.as_deref() {
            None => set_meta(&conn, "schema", SCHEMA)?,
            Some(SCHEMA) => {}
            Some(other) => return Err(DriveError::Invalid(format!("the drive index has schema {other}, this build uses {SCHEMA}"))),
        }
        Ok(Index { conn })
    }

    /// Syncs every project. A root other than the last one clears the index first, and a project that no longer exists is dropped.
    pub fn sync_all(&mut self, root: &Root) -> Result<Synced, DriveError> {
        let mut total = Synced::default();
        let root_text = root.path().to_string_lossy().into_owned();
        if meta(&self.conn, "root")?.as_deref() != Some(root_text.as_str()) {
            let tx = self.conn.transaction()?;
            let dropped = tx.query_row("SELECT count(*) FROM files", [], |row| row.get::<_, u32>(0))?;
            tx.execute("DELETE FROM docs", [])?;
            tx.execute("DELETE FROM files", [])?;
            tx.execute("DELETE FROM terms", [])?;
            tx.execute("DELETE FROM term_errors", [])?;
            set_meta(&tx, "root", &root_text)?;
            tx.commit()?;
            total.removed += dropped;
        }
        let projects = project_paths(root)?;
        for project in &projects {
            total.add(self.sync_project(root, project)?);
        }
        let known: Vec<String> = {
            let mut statement = self.conn.prepare("SELECT DISTINCT project FROM files")?;
            statement.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?
        };
        for gone in known.iter().filter(|known| !projects.contains(known)) {
            total.add(self.sync_project(root, gone)?);
        }
        Ok(total)
    }

    /// Brings one project up to date. A project that does not exist has no documents, so its rows go.
    pub fn sync_project(&mut self, root: &Root, project: &str) -> Result<Synced, DriveError> {
        let found = candidates(root, project)?;
        let tx = self.conn.transaction()?;
        let synced = sync_candidates(&tx, project, found)?;
        tx.commit()?;
        Ok(synced)
    }

    /// Documents that hold every term of `query`, the last as a prefix, best first. `project` limits the search to one project folder.
    /// The query is plain words: no operator reaches FTS5, so no input is a syntax error. An empty query has no hits.
    pub fn search(&self, query: &str, project: Option<&str>, limit: u32) -> Result<Vec<Hit>, DriveError> {
        let Some(expression) = match_expression(query) else { return Ok(Vec::new()) };
        let sql = format!(
            "SELECT docs.project, docs.path, docs.title, snippet(docs, 3, char(1), char(2), '…', {SNIPPET_WORDS}), snippet(docs, 2, char(1), char(2), '…', {SNIPPET_WORDS}), files.modified
             FROM docs JOIN files ON files.id = docs.rowid
             WHERE docs MATCH ?1 AND (?2 IS NULL OR docs.project = ?2)
             ORDER BY bm25(docs, 0.0, 0.0, {TITLE_WEIGHT:?}, 1.0), docs.rowid
             LIMIT ?3"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(params![expression, project, limit], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (project, path, title, body_snippet, title_snippet, modified) = row?;
            // A match in the title alone leaves the body snippet without a mark: show the title's instead.
            let marked = if body_snippet.contains(MATCH_OPEN) || !title_snippet.contains(MATCH_OPEN) { body_snippet } else { title_snippet };
            let (snippet, ranges) = split_marks(&marked);
            let kind = kind_of(Path::new(&path));
            hits.push(Hit { project, path, kind, title: Some(title), snippet, ranges, modified });
        }
        Ok(hits)
    }

    /// The terms of `projects`' glossary files, and of `doc`'s own fences when it names a document (`project`, `path`).
    /// In file order: by project as given, then path, then line.
    pub fn terms(&self, projects: &[&str], doc: Option<(&str, &str)>) -> Result<Vec<glossary::Term>, DriveError> {
        let mut statement =
            self.conn.prepare("SELECT project, path, line, source, entry FROM terms WHERE (source = 1 AND project = ?1) OR (source = 0 AND project = ?2 AND path = ?3) ORDER BY path, line, rowid")?;
        let (doc_project, doc_path) = doc.unzip();
        let mut terms = Vec::new();
        let mut asked: Vec<Option<&str>> = projects.iter().map(|p| Some(*p)).collect();
        if asked.is_empty() {
            asked.push(None);
        }
        for project in asked {
            let rows = statement.query_map(params![project, doc_project, doc_path], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, bool>(3)?, row.get::<_, String>(4)?))
            })?;
            for row in rows {
                let (project, path, line, source, entry) = row?;
                let Ok(entry) = serde_json::from_str(&entry) else { continue };
                let term = glossary::Term { project, path, line: line as u32, source, entry };
                if !terms.contains(&term) {
                    terms.push(term);
                }
            }
        }
        Ok(terms)
    }

    /// Every project that has a glossary file.
    pub fn glossary_projects(&self) -> Result<Vec<String>, DriveError> {
        let mut statement = self.conn.prepare("SELECT DISTINCT project FROM terms WHERE source = 1 UNION SELECT DISTINCT project FROM term_errors WHERE source = 1 ORDER BY 1")?;
        Ok(statement.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?)
    }

    /// Why entries of `projects`' glossary files, and of `doc`'s fences, were left out.
    pub fn term_errors(&self, projects: &[&str], doc: Option<(&str, &str)>) -> Result<Vec<glossary::TermError>, DriveError> {
        let mut statement =
            self.conn.prepare("SELECT project, path, error FROM term_errors WHERE (source = 1 AND project = ?1) OR (source = 0 AND project = ?2 AND path = ?3) ORDER BY path, rowid")?;
        let (doc_project, doc_path) = doc.unzip();
        let mut errors = Vec::new();
        let mut asked: Vec<Option<&str>> = projects.iter().map(|p| Some(*p)).collect();
        if asked.is_empty() {
            asked.push(None);
        }
        for project in asked {
            let rows = statement.query_map(params![project, doc_project, doc_path], |row| Ok(glossary::TermError { project: row.get(0)?, path: row.get(1)?, error: row.get(2)? }))?;
            for row in rows {
                let error = row?;
                if !errors.contains(&error) {
                    errors.push(error);
                }
            }
        }
        Ok(errors)
    }
}

fn meta(conn: &Connection, key: &str) -> Result<Option<String>, DriveError> {
    Ok(conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| row.get(0)).optional()?)
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), DriveError> {
    conn.execute("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", [key, value])?;
    Ok(())
}

/// Each term in double quotes, so a quote, `*`, `-` or `NEAR` in it is plain text; the last one a prefix.
/// A term with no letter or digit has no token to match and is dropped.
fn match_expression(query: &str) -> Option<String> {
    let terms: Vec<&str> = query.split_whitespace().filter(|term| term.chars().any(char::is_alphanumeric)).collect();
    let last = terms.len().checked_sub(1)?;
    let quoted: Vec<String> = terms.iter().enumerate().map(|(index, term)| format!("\"{}\"{}", term.replace('"', "\"\""), if index == last { "*" } else { "" })).collect();
    Some(quoted.join(" "))
}

/// The snippet without its match marks, whitespace runs folded to one space, and the matched character ranges.
fn split_marks(marked: &str) -> (String, Vec<(u32, u32)>) {
    let mut text = String::new();
    let mut length = 0u32;
    let mut ranges = Vec::new();
    let mut start = None;
    for c in marked.chars() {
        match c {
            MATCH_OPEN => start = Some(length),
            MATCH_CLOSE => {
                if let Some(start) = start.take()
                    && length > start
                {
                    ranges.push((start, length));
                }
            }
            c if c.is_whitespace() => {
                if !text.ends_with(' ') {
                    text.push(' ');
                    length += 1;
                }
            }
            c => {
                text.push(c);
                length += 1;
            }
        }
    }
    (text, ranges)
}

/// Every project folder, laid out as `Root::projects` does but without counting documents.
fn project_paths(root: &Root) -> Result<Vec<String>, DriveError> {
    let mut projects = Vec::new();
    for owner in visible_dirs(root.path())? {
        match owner.as_str() {
            SHARED | PERSONAL => projects.push(owner),
            WORKSPACES => {
                for name in visible_dirs(&root.path().join(WORKSPACES))? {
                    projects.push(format!("{WORKSPACES}/{name}"));
                }
            }
            _ => {
                for repo in visible_dirs(&root.path().join(&owner))? {
                    projects.push(format!("{owner}/{repo}"));
                }
            }
        }
    }
    Ok(projects)
}

struct Candidate {
    path: String,
    full: PathBuf,
    kind: EntryKind,
    modified: String,
    size: u64,
}

/// The Markdown and HTML files of a project that a sync may read. A larger file is not indexed, as `read` refuses it.
fn candidates(root: &Root, project: &str) -> Result<Vec<Candidate>, DriveError> {
    let dir = match root.resolve(project, "") {
        Ok(dir) => dir,
        Err(DriveError::NotFound(_)) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    let walked = walk(&dir, "", &mut |entry| {
        if matches!(entry.kind, EntryKind::Markdown | EntryKind::Html) && entry.size <= MAX_READ_BYTES {
            found.push(Candidate { path: entry.rel.clone(), full: entry.full.clone(), kind: entry.kind, modified: entry.modified.clone(), size: entry.size });
        }
    });
    match walked {
        // A folder removed during the walk leaves a short list; the change that removed it queues another sync.
        Ok(()) | Err(DriveError::NotFound(_)) => Ok(found),
        Err(e) => Err(e),
    }
}

fn sync_candidates(tx: &Transaction, project: &str, found: Vec<Candidate>) -> Result<Synced, DriveError> {
    let mut known: BTreeMap<String, (i64, String, i64)> = {
        let mut statement = tx.prepare("SELECT path, id, modified, size FROM files WHERE project = ?1")?;
        statement.query_map([project], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?))))?.collect::<Result<_, _>>()?
    };
    let mut synced = Synced::default();
    for candidate in found {
        let previous = known.remove(&candidate.path);
        if previous.as_ref().is_some_and(|(_, modified, size)| *modified == candidate.modified && *size == candidate.size as i64) {
            continue;
        }
        // A file that vanished or is not UTF-8 text is recorded without a document, so an unchanged one is not read again.
        let document = std::fs::read(&candidate.full).ok().filter(|bytes| bytes.len() as u64 <= MAX_READ_BYTES).and_then(|bytes| String::from_utf8(bytes).ok()).map(|text| document(&candidate, &text));
        let id = match previous {
            Some((id, ..)) => {
                drop_file(tx, id)?;
                tx.execute("UPDATE files SET modified = ?2, size = ?3 WHERE id = ?1", params![id, candidate.modified, candidate.size as i64])?;
                id
            }
            None => {
                tx.execute("INSERT INTO files (project, path, modified, size) VALUES (?1, ?2, ?3, ?4)", params![project, candidate.path, candidate.modified, candidate.size as i64])?;
                tx.last_insert_rowid()
            }
        };
        if let Some((title, body, body_offset)) = document {
            if candidate.kind == EntryKind::Markdown {
                index_terms(tx, id, project, &candidate.path, &body, body_offset)?;
            }
            tx.execute("INSERT INTO docs (rowid, project, path, title, body) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, project, candidate.path, title, body])?;
        }
        synced.indexed += 1;
    }
    let gone: BTreeSet<i64> = known.into_values().map(|(id, ..)| id).collect();
    for id in &gone {
        drop_file(tx, *id)?;
        tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
    }
    synced.removed = gone.len() as u32;
    Ok(synced)
}

/// Drops what the index read from one file, so it can read it again.
fn drop_file(tx: &Transaction, id: i64) -> Result<(), DriveError> {
    tx.execute("DELETE FROM docs WHERE rowid = ?1", [id])?;
    tx.execute("DELETE FROM terms WHERE file = ?1", [id])?;
    tx.execute("DELETE FROM term_errors WHERE file = ?1", [id])?;
    Ok(())
}

/// The glossary fences of a Markdown body. A glossary file's terms are its project's; any other
/// document's are its own, and only a call that names it sees them.
/// `body_offset` is the count of front matter lines above `body`, so a term's line counts from the top of the file, as `Document`'s does.
fn index_terms(tx: &Transaction, id: i64, project: &str, path: &str, body: &str, body_offset: usize) -> Result<(), DriveError> {
    let source = glossary::is_source(path);
    for fence in ktrlr_proto::glossary::fences(body) {
        let line = fence.line + body_offset;
        let parsed = match ktrlr_proto::glossary::parse(&fence.body) {
            Ok(parsed) => parsed,
            Err(error) => ktrlr_proto::glossary::Glossary { entries: Vec::new(), errors: vec![error] },
        };
        for entry in parsed.entries {
            let entry = serde_json::to_string(&entry).map_err(|e| DriveError::Invalid(e.to_string()))?;
            tx.execute("INSERT INTO terms (file, project, path, line, source, entry) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![id, project, path, line as i64, source, entry])?;
        }
        for error in parsed.errors {
            tx.execute("INSERT INTO term_errors (file, project, path, source, error) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, project, path, source, format!("line {line}: {error}")])?;
        }
    }
    Ok(())
}

/// The title, the searchable body and the count of lines above the body of a document, as `Root::read` gives them.
fn document(candidate: &Candidate, text: &str) -> (String, String, usize) {
    match candidate.kind {
        EntryKind::Markdown => {
            let (front_matter, body) = split_front_matter(text);
            let body_offset = text[..text.len() - body.len()].matches('\n').count();
            (title_of(front_matter.as_ref(), body, &candidate.full).unwrap_or_default(), body.to_owned(), body_offset)
        }
        _ => (html_title(text).unwrap_or_else(|| file_stem(&candidate.full)), strip_html(text), 0),
    }
}

/// The text of an HTML page: tags, comments, scripts and styles removed, the common entities decoded.
fn strip_html(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut text = String::with_capacity(html.len());
    let mut at = 0;
    while at < html.len() {
        let rest = &html[at..];
        if !rest.starts_with('<') {
            let c = rest.chars().next().unwrap_or_default();
            text.push(c);
            at += c.len_utf8().max(1);
            continue;
        }
        let tag = &lower[at..];
        let block_end =
            ["script", "style"].iter().find(|name| tag.strip_prefix('<').and_then(|t| t.strip_prefix(**name)).is_some_and(|t| t.starts_with(['>', '/', ' ', '\t', '\n', '\r']))).map(|name| {
                let close = format!("</{name}");
                tag.find(&close).and_then(|c| tag[c..].find('>').map(|e| c + e + 1)).unwrap_or(tag.len())
            });
        let end = match block_end {
            Some(end) => end,
            None if tag.starts_with("<!--") => tag.find("-->").map_or(tag.len(), |e| e + 3),
            None => tag.find('>').map_or(tag.len(), |e| e + 1),
        };
        text.push(' ');
        at += end;
    }
    text.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}
