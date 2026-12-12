-- ktrlr migration 1

CREATE TABLE reviews (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, session_id TEXT NOT NULL, repo TEXT NOT NULL,
  author_kind TEXT NOT NULL, author TEXT NOT NULL, agent TEXT NOT NULL, author_session TEXT,
  head TEXT NOT NULL, target TEXT NOT NULL, summary TEXT NOT NULL, status TEXT NOT NULL,
  created_at INTEGER NOT NULL, sent_at INTEGER
);
CREATE UNIQUE INDEX reviews_one_draft ON reviews(machine, session_id) WHERE status = 'draft';
CREATE INDEX reviews_repo ON reviews(machine, repo, status, created_at);
CREATE INDEX reviews_session ON reviews(machine, session_id, status, created_at);
CREATE TABLE review_comments (
  id TEXT PRIMARY KEY, review_id TEXT NOT NULL REFERENCES reviews(id) ON DELETE CASCADE,
  parent_id TEXT, kind TEXT NOT NULL, path TEXT, start_side TEXT, start_line INTEGER,
  end_side TEXT, end_line INTEGER, quote TEXT NOT NULL, version TEXT NOT NULL,
  text TEXT NOT NULL, severity TEXT, status TEXT NOT NULL, seq INTEGER NOT NULL
);
CREATE INDEX review_comments_review ON review_comments(review_id, seq);
CREATE TABLE review_viewed (
  machine TEXT NOT NULL, session_id TEXT NOT NULL, path TEXT NOT NULL, version TEXT NOT NULL,
  at INTEGER NOT NULL, PRIMARY KEY (machine, session_id, path)
);
CREATE TABLE review_seen (
  machine TEXT NOT NULL, session_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (machine, session_id)
);

-- ktrlr migration 2

ALTER TABLE review_comments ADD COLUMN target TEXT;

-- ktrlr migration 3

ALTER TABLE reviews ADD COLUMN subject TEXT NOT NULL DEFAULT 'diff';
ALTER TABLE reviews ADD COLUMN project TEXT;
ALTER TABLE reviews ADD COLUMN doc_path TEXT;
DROP INDEX reviews_one_draft;
CREATE UNIQUE INDEX reviews_one_draft ON reviews(machine, session_id) WHERE status = 'draft' AND subject = 'diff';
CREATE UNIQUE INDEX reviews_one_doc_draft ON reviews(machine, project, doc_path) WHERE status = 'draft' AND subject = 'doc';
CREATE INDEX reviews_doc ON reviews(machine, project, doc_path, status, created_at);

-- ktrlr migration 4

ALTER TABLE review_comments ADD COLUMN created_at INTEGER;

-- ktrlr migration 5

ALTER TABLE review_comments ADD COLUMN region TEXT;

-- ktrlr migration 6

ALTER TABLE review_comments ADD COLUMN anchor TEXT;

-- ktrlr migration 7

ALTER TABLE reviews ADD COLUMN cloud TEXT;
ALTER TABLE reviews ADD COLUMN remote_id TEXT;
ALTER TABLE review_comments ADD COLUMN cloud TEXT;
ALTER TABLE review_comments ADD COLUMN remote_id TEXT;
CREATE INDEX reviews_remote ON reviews(machine, project, doc_path, remote_id) WHERE remote_id IS NOT NULL;

-- ktrlr migration 8

ALTER TABLE reviews ADD COLUMN description TEXT NOT NULL DEFAULT '';

-- ktrlr migration 9

CREATE TABLE review_posts (
  comment_id TEXT NOT NULL REFERENCES review_comments(id) ON DELETE CASCADE,
  forge TEXT NOT NULL, host TEXT NOT NULL, repo TEXT NOT NULL, pr INTEGER NOT NULL,
  review_id INTEGER NOT NULL, remote_id TEXT, commit_sha TEXT NOT NULL, posted_at INTEGER NOT NULL,
  PRIMARY KEY (comment_id, host, repo, pr)
);

-- ktrlr migration 10

ALTER TABLE reviews ADD COLUMN branch TEXT NOT NULL DEFAULT '';
ALTER TABLE reviews ADD COLUMN description_cleared_at INTEGER;

