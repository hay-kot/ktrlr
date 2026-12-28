-- ktrlr migration 1

CREATE TABLE items (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL,
  key_kind TEXT NOT NULL, key_scope TEXT NOT NULL, key_id TEXT NOT NULL,
  title TEXT NOT NULL, url TEXT NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL,
  payload TEXT NOT NULL,
  first_seen_at INTEGER NOT NULL, last_event_at INTEGER NOT NULL,
  UNIQUE (machine, key_kind, key_scope, key_id));
CREATE INDEX items_last_event ON items(last_event_at, id);
CREATE TABLE memberships (
  inbox TEXT NOT NULL, item_id TEXT NOT NULL, source TEXT NOT NULL,
  PRIMARY KEY (inbox, item_id, source));
CREATE INDEX memberships_source ON memberships(source);
CREATE INDEX memberships_item ON memberships(item_id);
CREATE TABLE marks (
  machine TEXT NOT NULL, inbox TEXT NOT NULL, seen_up_to INTEGER NOT NULL,
  PRIMARY KEY (machine, inbox));

-- ktrlr migration 2

ALTER TABLE items ADD COLUMN lifecycle TEXT NOT NULL DEFAULT 'unknown';
ALTER TABLE items ADD COLUMN archived_at INTEGER;
ALTER TABLE items ADD COLUMN archived_actor TEXT;
ALTER TABLE items ADD COLUMN archived_reason TEXT;
UPDATE items SET lifecycle = CASE state WHEN 'open' THEN 'active' WHEN 'closed' THEN 'terminal' WHEN 'merged' THEN 'terminal' ELSE 'unknown' END;
CREATE INDEX items_archived ON items(archived_at, id);
CREATE TABLE item_events (
  id INTEGER PRIMARY KEY, item_id TEXT NOT NULL, kind TEXT NOT NULL,
  transition TEXT NOT NULL, attention TEXT NOT NULL, occurrence_key TEXT,
  summary TEXT NOT NULL, detail TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE UNIQUE INDEX item_events_occurrence ON item_events(item_id, occurrence_key) WHERE occurrence_key IS NOT NULL;
CREATE INDEX item_events_item ON item_events(item_id, created_at, id);

-- ktrlr migration 3

CREATE TABLE node_kv (
  sheet TEXT NOT NULL, node TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, expires_at INTEGER,
  PRIMARY KEY (sheet, node, key));
CREATE INDEX node_kv_expires ON node_kv(expires_at) WHERE expires_at IS NOT NULL;

-- ktrlr migration 4

CREATE TABLE folders (
  machine TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
CREATE TABLE inboxes (
  machine TEXT NOT NULL, id TEXT NOT NULL, title TEXT NOT NULL, folder TEXT, position INTEGER NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
ALTER TABLE node_kv RENAME COLUMN sheet TO workflow;

-- ktrlr migration 5

CREATE TABLE notify_baselines (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, baselined_at INTEGER NOT NULL,
  PRIMARY KEY (machine, workflow, node));
CREATE TABLE notify_occurrences (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, item TEXT NOT NULL, occurrence TEXT NOT NULL,
  seen_at INTEGER NOT NULL, fired_at INTEGER,
  PRIMARY KEY (machine, workflow, node, item, occurrence));
CREATE INDEX notify_occurrences_seen ON notify_occurrences(seen_at);

-- ktrlr migration 6

ALTER TABLE folders ADD COLUMN parent TEXT;

-- ktrlr migration 7

ALTER TABLE folders ADD COLUMN collapsed INTEGER NOT NULL DEFAULT 0;

-- ktrlr migration 8

CREATE TABLE start_baselines (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, baselined_at INTEGER NOT NULL,
  PRIMARY KEY (machine, workflow, node));
CREATE TABLE start_items (
  machine TEXT NOT NULL, workflow TEXT NOT NULL, node TEXT NOT NULL, item TEXT NOT NULL, recorded_at INTEGER NOT NULL,
  PRIMARY KEY (machine, workflow, node, item));

-- ktrlr migration 9

CREATE TABLE workflow_scopes (workflow TEXT PRIMARY KEY, scope TEXT NOT NULL);

-- ktrlr migration 10

CREATE TABLE memberships_next (
  inbox TEXT NOT NULL, item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE, source TEXT NOT NULL,
  PRIMARY KEY (inbox, item_id, source));
INSERT INTO memberships_next (inbox, item_id, source) SELECT inbox, item_id, source FROM memberships WHERE item_id IN (SELECT id FROM items);
DROP TABLE memberships;
ALTER TABLE memberships_next RENAME TO memberships;
CREATE INDEX memberships_source ON memberships(source);
CREATE INDEX memberships_item ON memberships(item_id);
CREATE TABLE item_events_next (
  id INTEGER PRIMARY KEY, item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE, kind TEXT NOT NULL,
  transition TEXT NOT NULL, attention TEXT NOT NULL, occurrence_key TEXT,
  summary TEXT NOT NULL, detail TEXT NOT NULL, created_at INTEGER NOT NULL);
INSERT INTO item_events_next (id, item_id, kind, transition, attention, occurrence_key, summary, detail, created_at)
  SELECT id, item_id, kind, transition, attention, occurrence_key, summary, detail, created_at FROM item_events WHERE item_id IN (SELECT id FROM items);
DROP TABLE item_events;
ALTER TABLE item_events_next RENAME TO item_events;
CREATE UNIQUE INDEX item_events_occurrence ON item_events(item_id, occurrence_key) WHERE occurrence_key IS NOT NULL;
CREATE INDEX item_events_item ON item_events(item_id, created_at, id);

-- ktrlr migration 11

ALTER TABLE items ADD COLUMN body TEXT NOT NULL DEFAULT '';
ALTER TABLE items ADD COLUMN level TEXT NOT NULL DEFAULT 'info';
ALTER TABLE items ADD COLUMN urgent INTEGER NOT NULL DEFAULT 0;
ALTER TABLE items ADD COLUMN data TEXT NOT NULL DEFAULT '{}';
UPDATE items SET data = json_remove(payload, '$.id');
UPDATE items SET body = data ->> '$.body', data = json_remove(data, '$.body') WHERE json_type(data, '$.body') = 'text';
UPDATE items SET level = data ->> '$.level', data = json_remove(data, '$.level') WHERE json_type(data, '$.level') = 'text' AND data ->> '$.level' IN ('info', 'success', 'error');
UPDATE items SET urgent = data ->> '$.urgent', data = json_remove(data, '$.urgent') WHERE json_type(data, '$.urgent') IN ('true', 'false');
UPDATE items SET data = json_remove(data, '$.title') WHERE json_type(data, '$.title') = 'text';
UPDATE items SET data = json_remove(data, '$.url') WHERE json_type(data, '$.url') = 'text';
UPDATE items SET data = json_remove(data, '$.state') WHERE json_type(data, '$.state') = 'text';
UPDATE items SET data = json_remove(data, '$.kind') WHERE json_type(data, '$.kind') = 'text' AND data ->> '$.kind' IN ('', 'note', 'pr', 'issue');
UPDATE items SET kind = 'note' WHERE kind NOT IN ('note', 'pr', 'issue');
UPDATE items SET state = '' WHERE key_kind = 'post';
ALTER TABLE items DROP COLUMN payload;
CREATE TABLE item_images (
  item_id TEXT PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE, media_type TEXT NOT NULL, bytes BLOB NOT NULL);
ALTER TABLE inboxes ADD COLUMN notify TEXT NOT NULL DEFAULT 'urgent';

-- ktrlr migration 12

ALTER TABLE items ADD COLUMN read_up_to INTEGER NOT NULL DEFAULT 0;
UPDATE items SET read_up_to = CASE WHEN EXISTS (SELECT 1 FROM memberships WHERE item_id = items.id) THEN COALESCE((
  SELECT MIN(items.last_event_at, MAX(marks.seen_up_to)) FROM memberships JOIN marks ON marks.inbox = memberships.inbox WHERE memberships.item_id = items.id), 0)
  ELSE last_event_at END;
DROP TABLE marks;
ALTER TABLE inboxes ADD COLUMN cards TEXT NOT NULL DEFAULT 'full';

-- ktrlr migration 13

ALTER TABLE inboxes ADD COLUMN session TEXT;
CREATE UNIQUE INDEX inboxes_session ON inboxes(machine, session) WHERE session IS NOT NULL;

