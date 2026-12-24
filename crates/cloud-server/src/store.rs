//! `<data>/cloud.db`: the server's one SQLite database. Migrations run in order on open and record the schema in
//! `PRAGMA user_version`; a database from a newer server is refused rather than written by an older one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use ktrlr_cloud_proto::Account;
use rusqlite::{Connection, OptionalExtension, params};

use crate::config::normalize_email;

pub const FILE: &str = "cloud.db";

/// Each entry moves the schema up one version. Append only: a shipped migration never changes.
const MIGRATIONS: &[&str] = &[
    // 1: people who sign in. Email compares without case, as mail servers do for the part people type.
    "CREATE TABLE accounts (
        id TEXT PRIMARY KEY,
        email TEXT NOT NULL UNIQUE COLLATE NOCASE,
        created_at TEXT NOT NULL,
        disabled_at TEXT
    );",
    // 2: email-code sign-in, browser sessions, API tokens and the outbox that mails the codes. Secrets are stored
    // only as SHA-256. Times in these tables are unix milliseconds, compared in SQL.
    "ALTER TABLE accounts ADD COLUMN display_name TEXT;
    ALTER TABLE accounts ADD COLUMN last_sign_in_at TEXT;
    CREATE TABLE sign_in_codes (
        email TEXT PRIMARY KEY,
        code_hash TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        expires_at INTEGER NOT NULL
    );
    CREATE TABLE web_sessions (
        id TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        value_hash TEXT NOT NULL UNIQUE,
        expires_at INTEGER NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE api_tokens (
        id TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        secret_hash TEXT NOT NULL UNIQUE,
        scope TEXT NOT NULL,
        expires_at INTEGER,
        last_used_at INTEGER,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE mail_outbox (
        id TEXT PRIMARY KEY,
        recipient TEXT NOT NULL,
        subject TEXT NOT NULL,
        body TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        next_at INTEGER NOT NULL,
        last_error TEXT,
        sent_at INTEGER,
        created_at INTEGER NOT NULL
    );",
    // 3: documents pushed from ktrlr. The source (machine, project, path) is unique within an account; content is
    // stored once per SHA-256.
    "CREATE TABLE blobs (
        sha256 TEXT PRIMARY KEY,
        content BLOB NOT NULL
    );
    CREATE TABLE documents (
        id TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        machine TEXT NOT NULL,
        project TEXT NOT NULL,
        path TEXT NOT NULL,
        kind TEXT NOT NULL,
        title TEXT,
        sha256 TEXT NOT NULL,
        size INTEGER NOT NULL,
        version INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        UNIQUE (account_id, machine, project, path)
    );
    CREATE INDEX documents_sha256 ON documents(sha256);",
    // 4: read links. At most one per document; it goes with the document. Times are unix milliseconds.
    "CREATE TABLE shares (
        id TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        document_id TEXT NOT NULL UNIQUE REFERENCES documents(id) ON DELETE CASCADE,
        slug TEXT NOT NULL UNIQUE,
        expires_at INTEGER,
        created_at INTEGER NOT NULL
    );",
    // 5: comment threads on documents. An anchor names the version it was placed on (anchor_sha256), so a push
    // moves it from that version. author_token is the API token's name when an agent wrote through one. Times are
    // unix milliseconds.
    "CREATE TABLE threads (
        id TEXT PRIMARY KEY,
        document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
        author_id TEXT NOT NULL,
        author_token TEXT,
        start_line INTEGER,
        end_line INTEGER,
        quote TEXT,
        anchor_sha256 TEXT,
        outdated INTEGER NOT NULL DEFAULT 0,
        resolved_at INTEGER,
        resolved_by_id TEXT,
        resolved_by_token TEXT,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX threads_document ON threads(document_id, created_at);
    CREATE TABLE comments (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        author_id TEXT NOT NULL,
        author_token TEXT,
        body TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        edited_at INTEGER,
        deleted_at INTEGER
    );
    CREATE INDEX comments_thread ON comments(thread_id, created_at);",
    // 6: full-text search over each document's title, path and text (`search.rs`). FTS5 tables take no foreign
    // keys, so a trigger takes a deleted document out. Documents from before this are indexed when the store opens.
    "CREATE VIRTUAL TABLE documents_fts USING fts5(
        title, path, body, document_id UNINDEXED, account_id UNINDEXED,
        tokenize = 'porter unicode61'
    );
    CREATE TRIGGER documents_fts_gone AFTER DELETE ON documents BEGIN
        DELETE FROM documents_fts WHERE document_id = old.id;
    END;",
    // 7: where a thread sits in an HTML page, as the page's comment script finds it again: the text around the quote
    // and the element that held it. Null on Markdown threads.
    "ALTER TABLE threads ADD COLUMN prefix TEXT;
    ALTER TABLE threads ADD COLUMN suffix TEXT;
    ALTER TABLE threads ADD COLUMN selector TEXT;
    ALTER TABLE threads ADD COLUMN tag TEXT;",
    // 8: wrong code tries per client, so guesses from one address do not use up another's (audit M2).
    // sign_in_codes.attempts keeps counting every client's together.
    "CREATE TABLE sign_in_attempts (
        email TEXT NOT NULL,
        client TEXT NOT NULL,
        attempts INTEGER NOT NULL,
        PRIMARY KEY (email, client)
    );",
    // 9: the Drive project's kind (repo, workspace, shared, personal) as the push named it, for the picker's groups.
    // Null for documents pushed before it, or by a hub that predates it.
    "ALTER TABLE documents ADD COLUMN project_kind TEXT;",
];

pub fn schema_version() -> u32 {
    MIGRATIONS.len() as u32
}

/// One connection behind a mutex: the server's writes are small, and handlers reach it through
/// `spawn_blocking` so a slow disk never stalls the async workers.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    path: PathBuf,
}

impl Store {
    /// Opens or creates the database in `dir` and migrates it. The folder ends up 0700 and the database files 0600,
    /// whatever the umask or the volume's modes: they hold token hashes, emails, documents and mail (audit L4, D4).
    pub fn open(dir: &Path) -> anyhow::Result<Store> {
        let path = dir.join(FILE);
        make_private(dir, 0o700)?;
        let mut conn = Connection::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
        // SQLite gives the -wal and -shm files the database file's mode, so this comes before WAL starts; an older
        // database's existing ones are set too.
        make_private(&path, 0o600)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        for suffix in ["-wal", "-shm"] {
            let side = dir.join(format!("{FILE}{suffix}"));
            if side.exists() {
                make_private(&side, 0o600)?;
            }
        }
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&mut conn).with_context(|| format!("cannot migrate {}", path.display()))?;
        crate::search::index_missing(&conn).with_context(|| format!("cannot index {}", path.display()))?;
        Ok(Store { conn: Arc::new(Mutex::new(conn)), path })
    }

    /// Opens a database that must already exist, for the operator commands: a mistyped `--data` should say so,
    /// not leave an empty database behind.
    pub fn open_existing(dir: &Path) -> anyhow::Result<Store> {
        if !dir.join(FILE).is_file() {
            bail!("no {FILE} in {}: point --data at the server's data folder", dir.display());
        }
        Store::open(dir)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> anyhow::Result<T> {
        Ok(f(&self.lock())?)
    }

    /// [`Store::with`], with commits that do not wait for the disk (`synchronous = NORMAL`). In WAL mode a power loss can
    /// then lose the last of these commits, but never corrupts the database, and the next synced commit or checkpoint
    /// makes them durable. Only for writes that may be lost. The connection's own setting is back when this returns,
    /// also after an error.
    pub fn with_unsynced<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> anyhow::Result<T> {
        self.with(|c| {
            let synchronous: i64 = c.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
            c.pragma_update(None, "synchronous", "NORMAL")?;
            let result = f(c);
            let restored = c.pragma_update(None, "synchronous", synchronous);
            let value = result?;
            restored?;
            Ok(value)
        })
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn check(&self) -> anyhow::Result<()> {
        self.with(|c| c.query_row("SELECT 1", [], |_| Ok(())))
    }

    pub fn accounts(&self) -> anyhow::Result<Vec<Account>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!("SELECT {ACCOUNT_COLUMNS} FROM accounts ORDER BY created_at, email"))?;
            let rows = stmt.query_map([], account_row)?;
            rows.collect()
        })
    }

    pub fn account_by_email(&self, email: &str) -> anyhow::Result<Option<Account>> {
        let email = normalize_email(email);
        self.with(|c| c.query_row(&format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE email = ?1"), [email], account_row).optional())
    }

    pub fn account_by_id(&self, id: &str) -> anyhow::Result<Option<Account>> {
        self.with(|c| c.query_row(&format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE id = ?1"), [id], account_row).optional())
    }

    /// Adds an account, or returns the one that already has this email. Policies are the caller's business: the
    /// operator may add anyone, sign-in only who a policy admits.
    pub fn create_account(&self, email: &str) -> anyhow::Result<Account> {
        let email = normalize_email(email);
        if !email.contains('@') {
            bail!("{email:?} is not an email address");
        }
        let id = new_id("a")?;
        let now = jiff::Timestamp::now().to_string();
        self.with(|c| {
            c.execute("INSERT INTO accounts (id, email, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(email) DO NOTHING", params![id, email, now])?;
            c.query_row(&format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE email = ?1"), [&email], account_row)
        })
    }

    /// Sets or, with None, clears the name people see on the account's comments.
    pub fn set_display_name(&self, id: &str, name: Option<&str>) -> anyhow::Result<Option<Account>> {
        self.with(|c| {
            c.execute("UPDATE accounts SET display_name = ?2 WHERE id = ?1", params![id, name])?;
            c.query_row(&format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE id = ?1"), [id], account_row).optional()
        })
    }

    /// Disables or enables the account with `email`. A disabled account keeps its data, but every request it makes
    /// is refused at once, its read links stop opening, and it cannot sign in. Ends its sessions too, so enabling it
    /// again needs a fresh sign-in. None when no account has the email.
    pub fn set_disabled(&self, email: &str, disabled: bool) -> anyhow::Result<Option<Account>> {
        let email = normalize_email(email);
        let at = disabled.then(|| jiff::Timestamp::now().to_string());
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let account = tx.query_row(&format!("UPDATE accounts SET disabled_at = ?2 WHERE email = ?1 RETURNING {ACCOUNT_COLUMNS}"), params![email, at], account_row).optional()?;
        if let Some(account) = &account
            && disabled
        {
            tx.execute("DELETE FROM web_sessions WHERE account_id = ?1", [&account.id])?;
        }
        tx.commit()?;
        Ok(account)
    }

    /// Deletes the account with `email` and everything it owns: sessions, tokens, documents with their links,
    /// threads and comments, and the content no other document names. Its comments on other people's documents
    /// stay, under the name "someone", so those conversations keep their shape. None when no account has the email.
    pub fn delete_account(&self, email: &str) -> anyhow::Result<Option<DeletedAccount>> {
        let email = normalize_email(email);
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let Some(id) = tx.query_row("SELECT id FROM accounts WHERE email = ?1", [&email], |r| r.get::<_, String>(0)).optional()? else {
            return Ok(None);
        };
        let held: Vec<String> = {
            let mut stmt = tx.prepare("SELECT DISTINCT sha256 FROM documents WHERE account_id = ?1")?;
            stmt.query_map([&id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        let documents: i64 = tx.query_row("SELECT COUNT(*) FROM documents WHERE account_id = ?1", [&id], |r| r.get(0))?;
        tx.execute("DELETE FROM accounts WHERE id = ?1", [&id])?;
        tx.execute("DELETE FROM sign_in_codes WHERE email = ?1", [&email])?;
        tx.execute("DELETE FROM sign_in_attempts WHERE email = ?1", [&email])?;
        for sha256 in &held {
            tx.execute("DELETE FROM blobs WHERE sha256 = ?1 AND NOT EXISTS (SELECT 1 FROM documents WHERE sha256 = ?1)", [sha256])?;
        }
        tx.commit()?;
        Ok(Some(DeletedAccount { id, email, documents: documents as u64 }))
    }
}

/// What [`Store::delete_account`] removed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DeletedAccount {
    pub id: String,
    pub email: String,
    pub documents: u64,
}

const ACCOUNT_COLUMNS: &str = "id, email, display_name, created_at, disabled_at, last_sign_in_at";

fn account_row(r: &rusqlite::Row) -> rusqlite::Result<Account> {
    Ok(Account { id: r.get(0)?, email: r.get(1)?, display_name: r.get(2)?, created_at: r.get(3)?, disabled_at: r.get(4)?, last_sign_in_at: r.get(5)? })
}

fn migrate(conn: &mut Connection) -> anyhow::Result<()> {
    let have: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if have > schema_version() {
        bail!("schema version {have} is newer than this server's {}: run a newer ktrlr-cloud", schema_version());
    }
    for (at, sql) in MIGRATIONS.iter().enumerate().skip(have as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", at as u32 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// Sets `path`'s permission bits to `mode`. A no-op off Unix.
pub(crate) fn make_private(path: &Path, mode: u32) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).with_context(|| format!("cannot set {} to mode {mode:o}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Where a listing page starts and how long it is. `after` is the `next` cursor of the page before.
#[derive(Debug, Clone, Default)]
pub struct PageAt {
    pub limit: usize,
    pub after: Option<String>,
}

impl PageAt {
    pub fn first(limit: usize) -> PageAt {
        PageAt { limit, after: None }
    }

    /// The cursor's sort key and row id. A cursor is `<key>.<id>`: ids hold no `.`, so the last one splits them.
    pub(crate) fn after(&self) -> Result<Option<(&str, &str)>, crate::auth::AuthError> {
        self.after
            .as_deref()
            .map(|c| c.rsplit_once('.').filter(|(key, id)| !key.is_empty() && !id.is_empty()).ok_or_else(|| crate::auth::AuthError::Invalid("after is not a page cursor".into())))
            .transpose()
    }

    /// The cursor's sort key as unix milliseconds, for listings ordered by time.
    pub(crate) fn after_ms(&self) -> Result<Option<(i64, &str)>, crate::auth::AuthError> {
        self.after()?.map(|(key, id)| key.parse::<i64>().map(|key| (key, id)).map_err(|_| crate::auth::AuthError::Invalid("after is not a page cursor".into()))).transpose()
    }

    /// One more than the page holds, so a full page knows whether another follows.
    pub(crate) fn fetch(&self) -> i64 {
        self.limit as i64 + 1
    }
}

/// One page of a listing, and the cursor of the next when there is one.
#[derive(Debug, Clone)]
pub struct Paged<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
}

impl<T> Paged<T> {
    /// `rows` holds up to `limit + 1` items with each one's cursor.
    pub(crate) fn from_rows(mut rows: Vec<(T, String)>, limit: usize) -> Paged<T> {
        let more = rows.len() > limit;
        rows.truncate(limit);
        let next = more.then(|| rows.last().map(|(_, c)| c.clone())).flatten();
        Paged { items: rows.into_iter().map(|(item, _)| item).collect(), next }
    }
}

/// `<prefix>-` and 10 lowercase base-32 characters, like ktrl's ids.
pub(crate) fn new_id(prefix: &str) -> anyhow::Result<String> {
    const ALPHABET: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut bytes = [0u8; 10];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(format!("{prefix}-{}", bytes.iter().map(|b| ALPHABET[(*b & 31) as usize] as char).collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_data_folder_and_database_files_are_private_whatever_their_modes_were() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.create_account("ada@example.com").unwrap();
        assert_eq!(mode(dir.path()), 0o700);
        for name in [FILE, "cloud.db-wal", "cloud.db-shm"] {
            assert_eq!(mode(&dir.path().join(name)), 0o600, "{name}");
        }
        drop(store);
        // An older database whose files a permissive umask made readable is fixed on the next start.
        for name in [FILE, "cloud.db-wal", "cloud.db-shm"] {
            let path = dir.path().join(name);
            if path.exists() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
        let _again = Store::open(dir.path()).unwrap();
        assert_eq!(mode(&dir.path().join(FILE)), 0o600);
    }

    #[test]
    fn opening_migrates_once_and_keeps_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("Ada@Example.com").unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.accounts().unwrap(), vec![a.clone()]);
        assert_eq!(store.with(|c| c.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))).unwrap(), schema_version());
        assert_eq!(store.create_account("ada@example.com").unwrap().id, a.id, "email compares without case");
    }

    #[test]
    fn an_unsynced_write_commits_without_a_sync_and_leaves_the_connection_synced() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let synchronous = |c: &Connection| c.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0));
        let before = store.with(synchronous).unwrap();
        assert_eq!(before, 2, "FULL: every other commit waits for the disk");
        let inside = store.with_unsynced(|c| {
            c.execute("INSERT INTO sign_in_codes (email, code_hash, expires_at) VALUES ('a@example.com', 'x', 0)", [])?;
            synchronous(c)
        });
        assert_eq!(inside.unwrap(), 1, "NORMAL");
        assert_eq!(store.with(synchronous).unwrap(), before);
        let failed = store.with_unsynced(|c| c.execute("INSERT INTO no_such_table VALUES (1)", []));
        assert!(failed.is_err());
        assert_eq!(store.with(synchronous).unwrap(), before, "an error restores it too");
        assert_eq!(store.with(|c| c.query_row("SELECT count(*) FROM sign_in_codes", [], |r| r.get::<_, i64>(0))).unwrap(), 1);
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        Connection::open(dir.path().join(FILE)).unwrap().pragma_update(None, "user_version", schema_version() + 1).unwrap();
        let error = Store::open(dir.path()).err().unwrap();
        assert!(format!("{error:#}").contains("newer"), "{error:#}");
    }

    #[test]
    fn operator_commands_do_not_create_a_database() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Store::open_existing(dir.path()).is_err());
        assert!(!dir.path().join(FILE).exists());
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("cloud-server", super::MIGRATIONS);
    }
}
