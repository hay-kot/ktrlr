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

-- ktrlr migration 3

CREATE TABLE steps_next (
  run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE, idx INTEGER NOT NULL, title TEXT NOT NULL,
  command TEXT, cwd TEXT, env TEXT NOT NULL DEFAULT '{}',
  status TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','cancelled','skipped')),
  exit_code INTEGER, started_at INTEGER, ended_at INTEGER,
  PRIMARY KEY (run_id, idx));
INSERT INTO steps_next (run_id, idx, title, command, cwd, env, status, exit_code, started_at, ended_at)
  SELECT run_id, idx, title, command, cwd, env, status, exit_code, started_at, ended_at FROM steps WHERE run_id IN (SELECT id FROM runs);
DROP TABLE steps;
ALTER TABLE steps_next RENAME TO steps;
CREATE TABLE log_lines_next (
  id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE, step INTEGER NOT NULL,
  stream TEXT NOT NULL CHECK (stream IN ('stdout','stderr','system')),
  text TEXT NOT NULL, at INTEGER NOT NULL);
INSERT INTO log_lines_next (id, run_id, step, stream, text, at)
  SELECT id, run_id, step, stream, text, at FROM log_lines WHERE run_id IN (SELECT id FROM runs);
DELETE FROM sqlite_sequence WHERE name = 'log_lines_next';
INSERT INTO sqlite_sequence (name, seq) SELECT 'log_lines_next', seq FROM sqlite_sequence WHERE name = 'log_lines';
DROP TABLE log_lines;
ALTER TABLE log_lines_next RENAME TO log_lines;
CREATE INDEX log_lines_run ON log_lines(run_id, id);

