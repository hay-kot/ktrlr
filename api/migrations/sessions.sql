-- ktrlr migration 1

CREATE TABLE sessions (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','recycled','corrupted')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX sessions_state ON sessions(state);

-- ktrlr migration 2

CREATE TABLE sessions_next (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','stopped','recycled','corrupted')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  launch TEXT NOT NULL DEFAULT '{"agent":"claude","terminals":["shell"]}');
INSERT INTO sessions_next (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at)
  SELECT id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_next RENAME TO sessions;
CREATE INDEX sessions_state ON sessions(state);

-- ktrlr migration 3

CREATE TABLE sessions_next (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','stopped','recycled','corrupted','creating','failed')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  launch TEXT NOT NULL DEFAULT '{"agent":"claude","terminals":["shell"]}');
INSERT INTO sessions_next (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch)
  SELECT id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_next RENAME TO sessions;
CREATE INDEX sessions_state ON sessions(state);

-- ktrlr migration 4

ALTER TABLE sessions ADD COLUMN machine TEXT NOT NULL DEFAULT 'local';

-- ktrlr migration 5
ALTER TABLE sessions ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
-- ktrlr migration 6

CREATE TABLE machine_snapshots (
  machine TEXT NOT NULL, topic TEXT NOT NULL, as_of INTEGER NOT NULL, payload TEXT NOT NULL,
  PRIMARY KEY (machine, topic));

-- ktrlr migration 7

CREATE TABLE pins (
  machine TEXT NOT NULL, terminal TEXT NOT NULL, pinned_at INTEGER NOT NULL,
  PRIMARY KEY (machine, terminal));

-- ktrlr migration 8

ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'code' CHECK (kind IN ('code','chat'));
ALTER TABLE sessions ADD COLUMN workspace TEXT;
ALTER TABLE sessions ADD COLUMN agent_session_id TEXT;
ALTER TABLE sessions ADD COLUMN in_code INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN token_hash TEXT;

-- ktrlr migration 9

CREATE TABLE schedule_state (
  machine TEXT NOT NULL, workspace TEXT NOT NULL, schedule_id TEXT NOT NULL,
  paused INTEGER NOT NULL DEFAULT 0, last_due INTEGER NOT NULL,
  last_at INTEGER, last_status TEXT, last_session TEXT, last_run TEXT, last_error TEXT,
  PRIMARY KEY (machine, workspace, schedule_id));

-- ktrlr migration 10

CREATE TABLE pins_next (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('terminal','session')), target TEXT NOT NULL,
  position INTEGER NOT NULL, pinned_at INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target));
INSERT INTO pins_next (machine, kind, target, position, pinned_at)
  SELECT machine, 'terminal', terminal, ROW_NUMBER() OVER (ORDER BY pinned_at, machine, terminal) - 1, pinned_at FROM pins;
INSERT INTO pins_next (machine, kind, target, position, pinned_at)
  SELECT machine, 'session', id, (SELECT COUNT(*) FROM pins) + ROW_NUMBER() OVER (ORDER BY created_at, id) - 1, created_at
  FROM sessions WHERE kind = 'chat' AND in_code = 1 AND machine = 'local';
DROP TABLE pins;
ALTER TABLE pins_next RENAME TO pins;

-- ktrlr migration 11

CREATE TABLE item_tags (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT OR IGNORE INTO item_tags (machine, kind, target, tag, position)
  SELECT s.machine, 'session', s.id, j.value, j.key FROM sessions s, json_each(s.tags) j WHERE j.type = 'text';
ALTER TABLE sessions DROP COLUMN tags;

-- ktrlr migration 12

CREATE TABLE notifications (
  id INTEGER PRIMARY KEY AUTOINCREMENT, machine TEXT NOT NULL DEFAULT 'local', at INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('agent','task','mod','system')),
  level TEXT NOT NULL CHECK (level IN ('info','needs')),
  event TEXT NOT NULL CHECK (event IN ('needs_you','finished','stopped','raised')),
  title TEXT NOT NULL, body TEXT, source TEXT,
  target_session TEXT, target_terminal TEXT, target_task TEXT, read_at INTEGER);
CREATE INDEX notifications_unread ON notifications (read_at) WHERE read_at IS NULL;

-- ktrlr migration 13

CREATE TABLE item_tags_next (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;

-- ktrlr migration 14

CREATE TABLE item_tags_next (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder','workflow')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;

-- ktrlr migration 15

CREATE TABLE notifications_next (
  id INTEGER PRIMARY KEY AUTOINCREMENT, machine TEXT NOT NULL DEFAULT 'local', at INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('agent','task','mod','system','inbox')),
  level TEXT NOT NULL CHECK (level IN ('info','needs')),
  event TEXT NOT NULL CHECK (event IN ('needs_you','finished','stopped','raised')),
  title TEXT NOT NULL, body TEXT, source TEXT,
  target_session TEXT, target_terminal TEXT, target_task TEXT, read_at INTEGER);
INSERT INTO notifications_next (id, machine, at, kind, level, event, title, body, source, target_session, target_terminal, target_task, read_at)
  SELECT id, machine, at, kind, level, event, title, body, source, target_session, target_terminal, target_task, read_at FROM notifications;
DROP TABLE notifications;
ALTER TABLE notifications_next RENAME TO notifications;
CREATE INDEX notifications_unread ON notifications (read_at) WHERE read_at IS NULL;

-- ktrlr migration 16
ALTER TABLE notifications ADD COLUMN deliver_to TEXT;
-- ktrlr migration 17

CREATE TABLE item_tags_next (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder','workflow','repo')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;

-- ktrlr migration 18
ALTER TABLE notifications ADD COLUMN target_url TEXT;
-- ktrlr migration 19

CREATE TABLE item_tags_next (
  machine TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder','workflow','repo','workspace','schedule','run','drive','machine')),
  target TEXT NOT NULL, tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;

-- ktrlr migration 20
ALTER TABLE sessions ADD COLUMN source_item TEXT;
-- ktrlr migration 21

CREATE TABLE notifications_next (
  id INTEGER PRIMARY KEY AUTOINCREMENT, machine TEXT NOT NULL DEFAULT 'local', at INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('agent','task','mod','system','inbox')),
  level TEXT NOT NULL CHECK (level IN ('info','needs','error','success')),
  event TEXT NOT NULL CHECK (event IN ('needs_you','finished','stopped','raised')),
  title TEXT NOT NULL, body TEXT, source TEXT,
  target_session TEXT, target_terminal TEXT, target_task TEXT, read_at INTEGER, deliver_to TEXT, target_url TEXT);
INSERT INTO notifications_next (id, machine, at, kind, level, event, title, body, source, target_session, target_terminal, target_task, read_at, deliver_to, target_url)
  SELECT id, machine, at, kind, level, event, title, body, source, target_session, target_terminal, target_task, read_at, deliver_to, target_url FROM notifications;
DROP TABLE notifications;
ALTER TABLE notifications_next RENAME TO notifications;
CREATE INDEX notifications_unread ON notifications (read_at) WHERE read_at IS NULL;

