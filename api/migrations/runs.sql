-- ktrlr migration 1

CREATE TABLE runs (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','cancelled')),
  session_id TEXT, task_id TEXT, retry_of TEXT, error TEXT,
  created_at INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER,
  log_bytes INTEGER NOT NULL DEFAULT 0, log_cut INTEGER NOT NULL DEFAULT 0);
CREATE INDEX runs_created ON runs(created_at);
CREATE INDEX runs_session ON runs(session_id);
CREATE TABLE steps (
  run_id TEXT NOT NULL, idx INTEGER NOT NULL, title TEXT NOT NULL,
  command TEXT, cwd TEXT, env TEXT NOT NULL DEFAULT '{}',
  status TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','cancelled','skipped')),
  exit_code INTEGER, started_at INTEGER, ended_at INTEGER,
  PRIMARY KEY (run_id, idx));
CREATE TABLE log_lines (
  id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL, step INTEGER NOT NULL,
  stream TEXT NOT NULL CHECK (stream IN ('stdout','stderr','system')),
  text TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX log_lines_run ON log_lines(run_id, id);

-- ktrlr migration 2

ALTER TABLE runs ADD COLUMN batch_id TEXT;
CREATE INDEX runs_batch ON runs(batch_id);

