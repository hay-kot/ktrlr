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

-- ktrlr migration 22

CREATE TABLE session_agents (
  session TEXT NOT NULL, name TEXT NOT NULL,
  command TEXT NOT NULL, identity TEXT,
  conversation TEXT, view TEXT NOT NULL DEFAULT 'terminal',
  mode TEXT, model TEXT, effort TEXT,
  state TEXT NOT NULL CHECK (state IN ('running','stopped','closed')),
  token_hash TEXT,
  created_at INTEGER NOT NULL, active_at INTEGER NOT NULL,
  PRIMARY KEY (session, name));
INSERT INTO session_agents (session, name, command, identity, conversation, view, mode, model, effort, state, created_at, active_at)
WITH p AS (
  SELECT id, state, created_at, updated_at, agent_session_id,
    json_extract(launch, '$.agent') AS line,
    CASE json_type(launch, '$.identity') WHEN 'object' THEN json_extract(launch, '$.identity') END AS launch_identity,
    CASE json_type(launch, '$.identity.driver') WHEN 'text' THEN json_extract(launch, '$.identity.driver') END AS launch_driver,
    CASE json_type(props, '$."ktrlr.main_promoted"') WHEN 'text' THEN json_extract(props, '$."ktrlr.main_promoted"') END AS promoted,
    CASE json_type(props, '$."ktrlr.agent_command"') WHEN 'text' THEN json_extract(props, '$."ktrlr.agent_command"') END AS kept_command,
    CASE json_type(props, '$."ktrlr.agent_driver"') WHEN 'text' THEN json_extract(props, '$."ktrlr.agent_driver"') END AS kept_driver,
    CASE json_type(props, '$."ktrlr.agent_adapter"') WHEN 'text' THEN json_extract(props, '$."ktrlr.agent_adapter"') END AS kept_adapter,
    CASE json_type(props, '$."ktrlr.agent_variant"') WHEN 'text' THEN json_extract(props, '$."ktrlr.agent_variant"') END AS kept_variant,
    CASE json_type(props, '$."ktrlr.agent_wrapper"') WHEN 'text' THEN json_extract(props, '$."ktrlr.agent_wrapper"') END AS kept_wrapper,
    CASE json_type(props, '$."ktrlr.view"') WHEN 'text' THEN json_extract(props, '$."ktrlr.view"') END AS view,
    CASE json_type(props, '$."ktrlr.mode"') WHEN 'text' THEN json_extract(props, '$."ktrlr.mode"') END AS mode,
    CASE json_type(props, '$."ktrlr.model"') WHEN 'text' THEN json_extract(props, '$."ktrlr.model"') END AS model,
    CASE json_type(props, '$."ktrlr.effort"') WHEN 'text' THEN json_extract(props, '$."ktrlr.effort"') END AS effort
  FROM sessions
  WHERE json_type(launch, '$.agent') = 'text' OR kind = 'chat'
),
f AS (
  SELECT p.*, trim(coalesce(line, '')) AS trimmed FROM p
),
w AS (
  SELECT f.*, substr(trimmed, 1, instr(trimmed || ' ', ' ') - 1) AS first_word FROM f
)
SELECT id,
  coalesce(nullif(promoted, ''), nullif(launch_driver, ''), nullif(replace(first_word, rtrim(first_word, replace(first_word, '/', '')), ''), ''), 'claude'),
  coalesce(kept_command, line, ''),
  CASE WHEN kept_driver IS NOT NULL
    THEN json_patch(json_object('driver', kept_driver), json_object('adapter', kept_adapter, 'variant', kept_variant, 'wrapper', kept_wrapper))
    ELSE launch_identity END,
  agent_session_id,
  CASE view WHEN 'conversation' THEN 'conversation' ELSE 'terminal' END,
  mode, model, effort,
  CASE state WHEN 'active' THEN 'running' ELSE 'stopped' END,
  created_at, updated_at
FROM w;
INSERT OR IGNORE INTO session_agents (session, name, command, identity, conversation, view, mode, model, effort, state, created_at, active_at)
WITH x AS (
  SELECT s.id, s.state, s.created_at, s.updated_at, e.key AS name,
    CASE json_type(e.value, '$.command') WHEN 'text' THEN json_extract(e.value, '$.command') END AS command,
    CASE json_type(e.value, '$.driver') WHEN 'text' THEN json_extract(e.value, '$.driver') END AS driver,
    CASE json_type(e.value, '$.adapter') WHEN 'text' THEN json_extract(e.value, '$.adapter') END AS adapter,
    CASE json_type(e.value, '$.variant') WHEN 'text' THEN json_extract(e.value, '$.variant') END AS variant,
    CASE json_type(e.value, '$.wrapper') WHEN 'text' THEN json_extract(e.value, '$.wrapper') END AS wrapper,
    CASE json_type(e.value, '$.agent_session_id') WHEN 'text' THEN json_extract(e.value, '$.agent_session_id') END AS conversation,
    CASE json_type(e.value, '$.view') WHEN 'text' THEN json_extract(e.value, '$.view') END AS view,
    CASE json_type(e.value, '$.mode') WHEN 'text' THEN json_extract(e.value, '$.mode') END AS mode,
    CASE json_type(e.value, '$.model') WHEN 'text' THEN json_extract(e.value, '$.model') END AS model,
    CASE json_type(e.value, '$.effort') WHEN 'text' THEN json_extract(e.value, '$.effort') END AS effort
  FROM sessions s, json_each(s.props, '$.conversations') e
  WHERE json_type(s.props, '$.conversations') = 'object' AND e.type = 'object'
)
SELECT id, name, coalesce(command, ''),
  CASE WHEN driver IS NOT NULL THEN json_patch(json_object('driver', driver), json_object('adapter', adapter, 'variant', variant, 'wrapper', wrapper)) END,
  conversation,
  CASE view WHEN 'conversation' THEN 'conversation' ELSE 'terminal' END,
  mode, model, effort,
  CASE state WHEN 'active' THEN 'running' ELSE 'stopped' END,
  max(created_at + 1, updated_at), updated_at
FROM x;

-- ktrlr migration 23

UPDATE sessions SET props = json_remove(props,
  '$."ktrlr.view"', '$."ktrlr.mode"', '$."ktrlr.model"', '$."ktrlr.effort"',
  '$."ktrlr.agent_command"', '$."ktrlr.agent_driver"', '$."ktrlr.agent_adapter"', '$."ktrlr.agent_variant"', '$."ktrlr.agent_wrapper"',
  '$."ktrlr.main_promoted"', '$."ktrlr.agent_session_owner"', '$."ktrlr.agent_sessions"', '$.conversations')
WHERE json_valid(props) AND json_type(props) = 'object';

-- ktrlr migration 24
ALTER TABLE notifications ADD COLUMN target_agent TEXT;
-- ktrlr migration 25

ALTER TABLE sessions DROP COLUMN agent_session_id;
UPDATE sessions SET launch = json_remove(launch, '$.agent', '$.identity') WHERE json_valid(launch) AND json_type(launch) = 'object';

-- ktrlr migration 26

CREATE TABLE conversation_inbox (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL,
  seq INTEGER NOT NULL, text TEXT NOT NULL, attachments TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL, state TEXT NOT NULL CHECK (state IN ('waiting','written','sent')), sent_at INTEGER);
CREATE INDEX conversation_inbox_by_agent ON conversation_inbox (session, agent, seq);

-- ktrlr migration 27

ALTER TABLE conversation_inbox ADD COLUMN verbatim INTEGER NOT NULL DEFAULT 0;

-- ktrlr migration 28

CREATE TABLE share_decisions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine TEXT NOT NULL, share TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL, conversation TEXT,
  guest INTEGER NOT NULL, guest_name TEXT NOT NULL, proposal TEXT NOT NULL, digest TEXT NOT NULL, text_len INTEGER NOT NULL,
  decision TEXT NOT NULL CHECK (decision IN ('approved','rejected')),
  decided_kind TEXT NOT NULL, decided_by TEXT NOT NULL, on_behalf_of TEXT,
  decided_at INTEGER NOT NULL, item TEXT,
  UNIQUE (machine, share, proposal));
CREATE INDEX share_decisions_by_session ON share_decisions (machine, session, id);

-- ktrlr migration 29
ALTER TABLE share_decisions ADD COLUMN guest_role TEXT;
-- ktrlr migration 30

CREATE TABLE conversation_queue_stops (
  machine TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL, PRIMARY KEY (session, agent));

-- ktrlr migration 31

CREATE TABLE push_phones (
  machine TEXT NOT NULL, device TEXT NOT NULL, name TEXT NOT NULL, handle TEXT NOT NULL, relay TEXT NOT NULL, key BLOB NOT NULL,
  show_question INTEGER NOT NULL DEFAULT 0, stale INTEGER NOT NULL DEFAULT 0, registered_at INTEGER NOT NULL,
  PRIMARY KEY (machine, device));

-- ktrlr migration 32

ALTER TABLE notifications ADD COLUMN wait TEXT;
ALTER TABLE notifications ADD COLUMN push_owed INTEGER NOT NULL DEFAULT 0;

-- ktrlr migration 33

ALTER TABLE notifications ADD COLUMN target_inbox TEXT;
ALTER TABLE notifications ADD COLUMN target_item TEXT;

-- ktrlr migration 34

CREATE TABLE asks (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, session TEXT, agent TEXT, terminal TEXT,
  questions TEXT NOT NULL, status TEXT NOT NULL, answers TEXT NOT NULL, settled_by TEXT, note TEXT,
  created_at INTEGER NOT NULL, expires_at INTEGER, settled_at INTEGER, details TEXT NOT NULL);
CREATE INDEX asks_by_status ON asks (status, expires_at);

-- ktrlr migration 35

CREATE TABLE share_skips (
  machine TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL,
  earlier_mode TEXT, earlier_live TEXT NOT NULL, skip_mode TEXT NOT NULL, set_at INTEGER NOT NULL,
  PRIMARY KEY (session, agent));
CREATE TABLE share_actions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine TEXT NOT NULL, share TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('answer','level')), item TEXT, tool TEXT, outcome TEXT NOT NULL,
  guest INTEGER, guest_name TEXT, guest_role TEXT, decided_kind TEXT NOT NULL, decided_by TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX share_actions_by_item ON share_actions (machine, session, agent, item);

-- ktrlr migration 36

CREATE TABLE share_skips_left (
  machine TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL, skip_mode TEXT NOT NULL, conversation TEXT NOT NULL, record_len INTEGER NOT NULL,
  PRIMARY KEY (session, agent));

-- ktrlr migration 37

ALTER TABLE asks ADD COLUMN nonblocking INTEGER NOT NULL DEFAULT 0;
ALTER TABLE asks ADD COLUMN delivery TEXT;

