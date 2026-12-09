-- ktrlr migration 1
CREATE TABLE accounts (
        id TEXT PRIMARY KEY,
        email TEXT NOT NULL UNIQUE COLLATE NOCASE,
        created_at TEXT NOT NULL,
        disabled_at TEXT
    );
-- ktrlr migration 2
ALTER TABLE accounts ADD COLUMN display_name TEXT;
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
    );
-- ktrlr migration 3
CREATE TABLE blobs (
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
    CREATE INDEX documents_sha256 ON documents(sha256);
-- ktrlr migration 4
CREATE TABLE shares (
        id TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        document_id TEXT NOT NULL UNIQUE REFERENCES documents(id) ON DELETE CASCADE,
        slug TEXT NOT NULL UNIQUE,
        expires_at INTEGER,
        created_at INTEGER NOT NULL
    );
-- ktrlr migration 5
CREATE TABLE threads (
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
    CREATE INDEX comments_thread ON comments(thread_id, created_at);
-- ktrlr migration 6
CREATE VIRTUAL TABLE documents_fts USING fts5(
        title, path, body, document_id UNINDEXED, account_id UNINDEXED,
        tokenize = 'porter unicode61'
    );
    CREATE TRIGGER documents_fts_gone AFTER DELETE ON documents BEGIN
        DELETE FROM documents_fts WHERE document_id = old.id;
    END;
-- ktrlr migration 7
ALTER TABLE threads ADD COLUMN prefix TEXT;
    ALTER TABLE threads ADD COLUMN suffix TEXT;
    ALTER TABLE threads ADD COLUMN selector TEXT;
    ALTER TABLE threads ADD COLUMN tag TEXT;
-- ktrlr migration 8
CREATE TABLE sign_in_attempts (
        email TEXT NOT NULL,
        client TEXT NOT NULL,
        attempts INTEGER NOT NULL,
        PRIMARY KEY (email, client)
    );
-- ktrlr migration 9
ALTER TABLE documents ADD COLUMN project_kind TEXT;
