-- ktrlr migration 1

CREATE TABLE cloud_uploads (
  server TEXT NOT NULL, machine TEXT NOT NULL, project TEXT NOT NULL, path TEXT NOT NULL,
  account TEXT NOT NULL, document TEXT NOT NULL, sha256 TEXT NOT NULL, version INTEGER NOT NULL, pushed_at INTEGER NOT NULL,
  PRIMARY KEY (server, machine, project, path));

