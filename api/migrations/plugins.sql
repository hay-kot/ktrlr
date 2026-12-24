-- ktrlr migration 1

CREATE TABLE collections (
  machine TEXT NOT NULL, path TEXT NOT NULL, name TEXT NOT NULL, first_seen INTEGER NOT NULL,
  PRIMARY KEY (machine, path));
CREATE TABLE plugins (
  machine TEXT NOT NULL, collection_path TEXT NOT NULL, name TEXT NOT NULL, first_seen INTEGER NOT NULL,
  default_enabled INTEGER NOT NULL,
  PRIMARY KEY (machine, collection_path, name));

-- ktrlr migration 2

CREATE TABLE plugin_meta (
  machine TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
  PRIMARY KEY (machine, key));

-- ktrlr migration 3

CREATE TABLE bindings (
  machine TEXT NOT NULL, plugin TEXT NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL, target TEXT NOT NULL,
  adopted INTEGER NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (machine, plugin, kind, key));

-- ktrlr migration 4

CREATE TABLE installs (
  machine TEXT NOT NULL, id TEXT NOT NULL, source TEXT NOT NULL, source_key TEXT NOT NULL, collection TEXT NOT NULL,
  plugin TEXT NOT NULL, folder TEXT NOT NULL, want TEXT NOT NULL, version TEXT, git_ref TEXT, commit_sha TEXT, pinned INTEGER NOT NULL,
  digest TEXT NOT NULL, path TEXT NOT NULL, description TEXT NOT NULL, entry TEXT NOT NULL, installed_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
CREATE TABLE trusted_sources (
  machine TEXT NOT NULL, source_key TEXT NOT NULL, source TEXT NOT NULL, name TEXT NOT NULL, trusted_at INTEGER NOT NULL,
  PRIMARY KEY (machine, source_key));
CREATE TABLE pending_installs (
  machine TEXT NOT NULL, id TEXT NOT NULL, spec TEXT NOT NULL, source TEXT NOT NULL, source_key TEXT NOT NULL, requested_at INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
CREATE TABLE tombstones (
  machine TEXT NOT NULL, source_key TEXT NOT NULL, id TEXT NOT NULL, removed_at INTEGER NOT NULL,
  PRIMARY KEY (machine, source_key, id));

-- ktrlr migration 5

ALTER TABLE pending_installs ADD COLUMN collection TEXT NOT NULL DEFAULT '';
ALTER TABLE pending_installs ADD COLUMN adds TEXT NOT NULL DEFAULT '{}';

-- ktrlr migration 6

ALTER TABLE trusted_sources ADD COLUMN trusted_by_kind TEXT NOT NULL DEFAULT '';
ALTER TABLE trusted_sources ADD COLUMN trusted_by TEXT NOT NULL DEFAULT '';

-- ktrlr migration 7

ALTER TABLE pending_installs ADD COLUMN commit_sha TEXT;
ALTER TABLE pending_installs ADD COLUMN digest TEXT NOT NULL DEFAULT '';
UPDATE pending_installs SET source_key = substr(source, 1, instr(source, '://') + 2) || source_key WHERE source LIKE 'http://%' OR source LIKE 'git://%';
UPDATE installs SET source_key = substr(source, 1, instr(source, '://') + 2) || source_key WHERE source LIKE 'http://%' OR source LIKE 'git://%';
INSERT INTO trusted_sources (machine, source_key, source, name, trusted_at, trusted_by_kind, trusted_by)
  SELECT machine, substr(source, 1, instr(source, '://') + 2) || source_key, source, name, trusted_at, trusted_by_kind, trusted_by
  FROM trusted_sources WHERE source LIKE 'http://%' OR source LIKE 'git://%';
DELETE FROM trusted_sources WHERE (source LIKE 'http://%' OR source LIKE 'git://%') AND instr(source_key, '://') = 0
  AND NOT EXISTS (SELECT 1 FROM installs WHERE installs.machine = trusted_sources.machine AND installs.source_key = trusted_sources.source_key);
UPDATE trusted_sources SET source = (SELECT installs.source FROM installs WHERE installs.machine = trusted_sources.machine AND installs.source_key = trusted_sources.source_key ORDER BY installs.id LIMIT 1)
  WHERE (source LIKE 'http://%' OR source LIKE 'git://%') AND instr(source_key, '://') = 0;

