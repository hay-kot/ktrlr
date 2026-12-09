-- ktrlr migration 1

CREATE TABLE memories (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL DEFAULT 'local',
  scope TEXT NOT NULL,
  title TEXT NOT NULL, body TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'active',
  author_kind TEXT NOT NULL CHECK (author_kind IN ('human','agent')),
  author_agent TEXT NOT NULL DEFAULT '', author_session TEXT NOT NULL DEFAULT '', author_user TEXT NOT NULL DEFAULT '',
  visibility TEXT NOT NULL DEFAULT 'shared' CHECK (visibility IN ('shared','private')),
  props TEXT NOT NULL DEFAULT '{}',
  retired_at INTEGER NOT NULL DEFAULT 0, retired_by TEXT NOT NULL DEFAULT '', retired_reason TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX memories_scope ON memories(scope, status);
CREATE TABLE memory_paths (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, glob TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (memory_id, glob));
CREATE TABLE memory_tags (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (memory_id, tag));
CREATE INDEX memory_tags_tag ON memory_tags(tag COLLATE NOCASE);
CREATE TABLE memory_cites (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, path TEXT NOT NULL, quote TEXT NOT NULL, position INTEGER NOT NULL);
CREATE INDEX memory_cites_memory ON memory_cites(memory_id);
CREATE TABLE memory_links (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  rel TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, path TEXT NOT NULL DEFAULT '',
  by TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
CREATE INDEX memory_links_memory ON memory_links(memory_id);
CREATE INDEX memory_links_target ON memory_links(target);
CREATE TABLE memory_feedback (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  verdict TEXT NOT NULL, note TEXT NOT NULL DEFAULT '', by_kind TEXT NOT NULL, by TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
CREATE INDEX memory_feedback_memory ON memory_feedback(memory_id);
CREATE TABLE memory_revisions (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, rev INTEGER NOT NULL,
  by TEXT NOT NULL DEFAULT '', before TEXT NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (memory_id, rev));
CREATE VIRTUAL TABLE memory_fts USING fts5(id UNINDEXED, title, body);

-- ktrlr migration 2

ALTER TABLE memories ADD COLUMN approved_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memories ADD COLUMN approved_by TEXT NOT NULL DEFAULT '';

-- ktrlr migration 3

CREATE TABLE memory_uses (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  op TEXT NOT NULL, session TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', workspace TEXT NOT NULL DEFAULT '',
  context TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL);
CREATE INDEX memory_uses_memory ON memory_uses(memory_id, created_at);
CREATE TABLE memory_use_totals (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, op TEXT NOT NULL,
  count INTEGER NOT NULL, last_at INTEGER NOT NULL, PRIMARY KEY (memory_id, op));

-- ktrlr migration 4

ALTER TABLE memories ADD COLUMN approved_kind TEXT NOT NULL DEFAULT '';
UPDATE memories SET approved_kind = 'person' WHERE approved_at > 0;

-- ktrlr migration 5

ALTER TABLE memory_feedback ADD COLUMN use_id TEXT NOT NULL DEFAULT '';
CREATE INDEX memory_feedback_use ON memory_feedback(use_id) WHERE use_id != '';

