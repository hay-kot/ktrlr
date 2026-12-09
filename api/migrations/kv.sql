-- ktrlr migration 1

CREATE TABLE kv (
  machine TEXT NOT NULL, ns TEXT NOT NULL, key TEXT NOT NULL,
  value TEXT, version INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  PRIMARY KEY (machine, ns, key));

