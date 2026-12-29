use std::path::Path;

use ktrlr_proto::slug::slugify;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

use crate::PinKey;
use crate::model::{AgentRecord, AgentState, Identity, ItemKind, Kind, Launch, Pin, PinKind, ScheduleState, Session, SessionError, State, TagCount, Timestamp};
use crate::name;
use crate::tags::{self, TagChanges};

const ID_PREFIX: &str = "s-";

/// Each entry upgrades the schema by one `user_version`.
pub(crate) const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE sessions (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','recycled','corrupted')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX sessions_state ON sessions(state);
",
    // SQLite cannot widen a CHECK, so the table is rebuilt to allow 'stopped' and gain `launch`.
    "
CREATE TABLE sessions_next (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','stopped','recycled','corrupted')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  launch TEXT NOT NULL DEFAULT '{\"agent\":\"claude\",\"terminals\":[\"shell\"]}');
INSERT INTO sessions_next (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at)
  SELECT id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_next RENAME TO sessions;
CREATE INDEX sessions_state ON sessions(state);
",
    // The state CHECK widens again, for 'creating' and 'failed'.
    "
CREATE TABLE sessions_next (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL,
  remote TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  owned INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('active','stopped','recycled','corrupted','creating','failed')),
  props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  launch TEXT NOT NULL DEFAULT '{\"agent\":\"claude\",\"terminals\":[\"shell\"]}');
INSERT INTO sessions_next (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch)
  SELECT id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_next RENAME TO sessions;
CREATE INDEX sessions_state ON sessions(state);
",
    // Every record names its machine (the multi-machine rule). Rows from before are this daemon's own.
    "
ALTER TABLE sessions ADD COLUMN machine TEXT NOT NULL DEFAULT 'local';
",
    // Tags are a JSON array: a session has few, and the list filter runs on the loaded records.
    "ALTER TABLE sessions ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';",
    // The hub's cache of what another machine's daemon last sent, for answering while it is offline. One row per machine and topic, replaced whole.
    "
CREATE TABLE machine_snapshots (
  machine TEXT NOT NULL, topic TEXT NOT NULL, as_of INTEGER NOT NULL, payload TEXT NOT NULL,
  PRIMARY KEY (machine, topic));
",
    // Agent pins: a terminal address on one machine, kept by this daemon for any machine.
    "
CREATE TABLE pins (
  machine TEXT NOT NULL, terminal TEXT NOT NULL, pinned_at INTEGER NOT NULL,
  PRIMARY KEY (machine, terminal));
",
    // Chats: a session of kind 'chat' lives in an agent workspace folder and keeps its agent's conversation id.
    "
ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'code' CHECK (kind IN ('code','chat'));
ALTER TABLE sessions ADD COLUMN workspace TEXT;
ALTER TABLE sessions ADD COLUMN agent_session_id TEXT;
ALTER TABLE sessions ADD COLUMN in_code INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN token_hash TEXT;
",
    // The scheduler's memory per schedule of an agent workspace, beside the sessions its fires made: the check for a chat that is still live reads both in one hold of the state lock.
    "
CREATE TABLE schedule_state (
  machine TEXT NOT NULL, workspace TEXT NOT NULL, schedule_id TEXT NOT NULL,
  paused INTEGER NOT NULL DEFAULT 0, last_due INTEGER NOT NULL,
  last_at INTEGER, last_status TEXT, last_session TEXT, last_run TEXT, last_error TEXT,
  PRIMARY KEY (machine, workspace, schedule_id));
",
    // Pins of any terminal or session, in list order. Old agent pins come first by age, then this machine's chats that were shown in Code; `in_code` stays as it is.
    "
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
",
    // One tag table for every kind of item this daemon runs (sessions and chats, plain terminals), so tags follow one set of rules and ops.
    // A session's tags move out of its JSON column, in their order.
    "
CREATE TABLE item_tags (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT OR IGNORE INTO item_tags (machine, kind, target, tag, position)
  SELECT s.machine, 'session', s.id, j.value, j.key FROM sessions s, json_each(s.tags) j WHERE j.type = 'text';
ALTER TABLE sessions DROP COLUMN tags;
",
    // Alerts for the person, about targets on any machine. Append only; `notifications.rs` keeps the newest 1000.
    "
CREATE TABLE notifications (
  id INTEGER PRIMARY KEY AUTOINCREMENT, machine TEXT NOT NULL DEFAULT 'local', at INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('agent','task','mod','system')),
  level TEXT NOT NULL CHECK (level IN ('info','needs')),
  event TEXT NOT NULL CHECK (event IN ('needs_you','finished','stopped','raised')),
  title TEXT NOT NULL, body TEXT, source TEXT,
  target_session TEXT, target_terminal TEXT, target_task TEXT, read_at INTEGER);
CREATE INDEX notifications_unread ON notifications (read_at) WHERE read_at IS NULL;
",
    // Tags on inboxes and the folders of their workflows. SQLite cannot change a CHECK, so the table is rebuilt.
    // The inbox itself lives in `inbox.db`: a tag stays here when its workflow or node goes, so a file that comes back finds its tags.
    "
CREATE TABLE item_tags_next (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;
",
    // Tags on workflows. Same rebuild as above, and the same rule: a tag stays here when its workflow file goes, until the delete op clears it.
    "
CREATE TABLE item_tags_next (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder','workflow')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;
",
    // Notifications from inbox workflows. SQLite cannot change a CHECK, so the table is rebuilt with its ids and rows.
    "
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
",
    // The app that shows a notification a workflow raised. Older rows have none and show wherever they arrive.
    "ALTER TABLE notifications ADD COLUMN deliver_to TEXT;",
    // Tags on repositories (owner/repo), which memory.list matches on. Same rebuild as for workflows.
    "
CREATE TABLE item_tags_next (
  machine TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder','workflow','repo')), target TEXT NOT NULL,
  tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;
",
    // The web page a workflow notification opens when clicked. Older rows have none.
    "ALTER TABLE notifications ADD COLUMN target_url TEXT;",
    // Tags on chat workspaces and their schedules, and the kinds project pages tag next (runs, Drive documents and folders, machines),
    // so they need no further rebuild. A workspace's target is its key; a schedule's is `<workspace key>#<schedule id>`.
    "
CREATE TABLE item_tags_next (
  machine TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('session','terminal','inbox','folder','workflow','repo','workspace','schedule','run','drive','machine')),
  target TEXT NOT NULL, tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (machine, kind, target, tag));
INSERT INTO item_tags_next (machine, kind, target, tag, position) SELECT machine, kind, target, tag, position FROM item_tags;
DROP TABLE item_tags;
ALTER TABLE item_tags_next RENAME TO item_tags;
",
    // The inbox item a session was started from. Rows from before have none.
    "ALTER TABLE sessions ADD COLUMN source_item TEXT;",
    // Notifications take the error and success levels too (#235); SQLite changes a CHECK only by a rebuild.
    "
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
",
    // Every agent of a session or chat is a row of its own (.hive/design-docs/2026-12-16-no-main-agent.md). The rows start from what the session keeps today:
    // the main agent (`launch.agent`, `launch.identity`, `agent_session_id`, `ktrlr.view/mode/model/effort`, the kept `ktrlr.agent_*` props, `ktrlr.main_promoted`)
    // and each `props.conversations` entry. A session started with no agent has no main row, but a chat always has one: its agent runs the workspace's command.
    // The main agent is named as its terminal is.
    // This migration leaves those fields in place: the daemon of that release still wrote them, and the migration after this one removes the props.
    // The rows of a session that is not active are stopped. An extra agent is one opened later, so it is created after the main agent.
    "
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
    CASE json_type(props, '$.\"ktrlr.main_promoted\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.main_promoted\"') END AS promoted,
    CASE json_type(props, '$.\"ktrlr.agent_command\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.agent_command\"') END AS kept_command,
    CASE json_type(props, '$.\"ktrlr.agent_driver\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.agent_driver\"') END AS kept_driver,
    CASE json_type(props, '$.\"ktrlr.agent_adapter\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.agent_adapter\"') END AS kept_adapter,
    CASE json_type(props, '$.\"ktrlr.agent_variant\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.agent_variant\"') END AS kept_variant,
    CASE json_type(props, '$.\"ktrlr.agent_wrapper\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.agent_wrapper\"') END AS kept_wrapper,
    CASE json_type(props, '$.\"ktrlr.view\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.view\"') END AS view,
    CASE json_type(props, '$.\"ktrlr.mode\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.mode\"') END AS mode,
    CASE json_type(props, '$.\"ktrlr.model\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.model\"') END AS model,
    CASE json_type(props, '$.\"ktrlr.effort\"') WHEN 'text' THEN json_extract(props, '$.\"ktrlr.effort\"') END AS effort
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
",
    // The session_agents rows are the one record of a session's agents. The props the daemon kept the main agent's view, settings and command in, the extra
    // agents' `conversations`, a chat's promoted terminal and the conversation ids it filed per program held what the rows hold now, and nothing reads them.
    "
UPDATE sessions SET props = json_remove(props,
  '$.\"ktrlr.view\"', '$.\"ktrlr.mode\"', '$.\"ktrlr.model\"', '$.\"ktrlr.effort\"',
  '$.\"ktrlr.agent_command\"', '$.\"ktrlr.agent_driver\"', '$.\"ktrlr.agent_adapter\"', '$.\"ktrlr.agent_variant\"', '$.\"ktrlr.agent_wrapper\"',
  '$.\"ktrlr.main_promoted\"', '$.\"ktrlr.agent_session_owner\"', '$.\"ktrlr.agent_sessions\"', '$.conversations')
WHERE json_valid(props) AND json_type(props) = 'object';
",
    // The agent of the session a notification is about, so a blocked or finished agent reaches the bell under its own name. Older rows have none and are about the session.
    "ALTER TABLE notifications ADD COLUMN target_agent TEXT;",
    // The daemon answered the oldest agent's command, identity and conversation id as `launch.agent`, `launch.identity` and `agent_session_id`, and kept the stored ones
    // unwritten. No client reads them: each agent's row holds them.
    "
ALTER TABLE sessions DROP COLUMN agent_session_id;
UPDATE sessions SET launch = json_remove(launch, '$.agent', '$.identity') WHERE json_valid(launch) AND json_type(launch) = 'object';
",
    // The prompts a person queued for an agent that is busy, held until its turn ends (`conversation.queue`). `seq` orders the rows of one conversation;
    // `state` is waiting until the daemon writes the prompt to the agent, then sent (with `sent_at`) for a day, so a call the client retries after the
    // delivery finds its row and sends nothing. The id is minted by the client, so a retried call finds its row.
    "
CREATE TABLE conversation_inbox (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL,
  seq INTEGER NOT NULL, text TEXT NOT NULL, attachments TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL, state TEXT NOT NULL CHECK (state IN ('waiting','written','sent')), sent_at INTEGER);
CREATE INDEX conversation_inbox_by_agent ON conversation_inbox (session, agent, seq);
",
    // A queued prompt that came from a guest's approved proposal keeps its plain-text mark until it is written.
    "
ALTER TABLE conversation_inbox ADD COLUMN verbatim INTEGER NOT NULL DEFAULT 0;
",
    // The host's decisions on a guest's proposals (`share.approve`, `share.reject`). Shares live in memory, so this is the only record of who decided
    // after a restart. It keeps the digest and the length of the text, not the text. A row outlives its session on purpose: it is an audit trail.
    "
CREATE TABLE share_decisions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine TEXT NOT NULL, share TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL, conversation TEXT,
  guest INTEGER NOT NULL, guest_name TEXT NOT NULL, proposal TEXT NOT NULL, digest TEXT NOT NULL, text_len INTEGER NOT NULL,
  decision TEXT NOT NULL CHECK (decision IN ('approved','rejected')),
  decided_kind TEXT NOT NULL, decided_by TEXT NOT NULL, on_behalf_of TEXT,
  decided_at INTEGER NOT NULL, item TEXT,
  UNIQUE (machine, share, proposal));
CREATE INDEX share_decisions_by_session ON share_decisions (machine, session, id);
",
    // The role the guest held when the host decided. NULL is a row from before roles.
    "ALTER TABLE share_decisions ADD COLUMN guest_role TEXT;",
    // The conversations whose queue waits because the person stopped the turn (`conversation.interrupt`). A daemon that starts sees an idle agent
    // either way, and only this tells it whether the queue may go on.
    "
CREATE TABLE conversation_queue_stops (
  machine TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL, PRIMARY KEY (session, agent));
",
    // The phones that get push notifications (`push.register`).
    "
CREATE TABLE push_phones (
  machine TEXT NOT NULL, device TEXT NOT NULL, name TEXT NOT NULL, handle TEXT NOT NULL, relay TEXT NOT NULL, key BLOB NOT NULL,
  show_question INTEGER NOT NULL DEFAULT 0, stale INTEGER NOT NULL DEFAULT 0, registered_at INTEGER NOT NULL,
  PRIMARY KEY (machine, device));
",
    // What the agent of a `needs_you` row waited for (`SessionAgent::wait`): a daemon that starts again must not tell the same wait twice. Older rows have none.
    // And whether the phones still get a note of the row, which a daemon that starts again sends.
    "
ALTER TABLE notifications ADD COLUMN wait TEXT;
ALTER TABLE notifications ADD COLUMN push_owed INTEGER NOT NULL DEFAULT 0;
",
    // The inbox and card a notification is about, so a click opens the card. Other rows have none.
    "
ALTER TABLE notifications ADD COLUMN target_inbox TEXT;
ALTER TABLE notifications ADD COLUMN target_item TEXT;
",
    // The questions agents put to the person (`ask.create`). `questions`, `answers`, `settled_by` and `details` are JSON the daemon writes.
    "
CREATE TABLE asks (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, session TEXT, agent TEXT, terminal TEXT,
  questions TEXT NOT NULL, status TEXT NOT NULL, answers TEXT NOT NULL, settled_by TEXT, note TEXT,
  created_at INTEGER NOT NULL, expires_at INTEGER, settled_at INTEGER, details TEXT NOT NULL);
CREATE INDEX asks_by_status ON asks (status, expires_at);
",
    // What a share changed besides messages. `share_skips`: an agent a share switched to its skip mode, so the daemon owes it its earlier mode, also
    // after a crash; while a row exists the agent's stored mode is never the skip mode. `share_actions`: the guests' answers to the agent and the
    // level changes, an audit trail that outlives its session as `share_decisions` does.
    "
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
",
    // An agent whose skip row went: the first `record_len` bytes of its own record of `conversation` (claude's transcript, which only grows)
    // may still name the skip mode, though nobody chose it.
    "
CREATE TABLE share_skips_left (
  machine TEXT NOT NULL, session TEXT NOT NULL, agent TEXT NOT NULL, skip_mode TEXT NOT NULL, conversation TEXT NOT NULL, record_len INTEGER NOT NULL,
  PRIMARY KEY (session, agent));
",
    // Whether the agent that asked went on without the answer, and how far the answer to it is on its way (`asks::Delivery`). An ask from
    // before this waited, as far as anyone knows, and is owed nothing.
    "
ALTER TABLE asks ADD COLUMN nonblocking INTEGER NOT NULL DEFAULT 0;
ALTER TABLE asks ADD COLUMN delivery TEXT;
",
];

/// The columns a save writes. Tags are in `item_tags`, written beside the row.
const COLUMNS: &str = "id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch, machine, kind, workspace, token_hash, source_item";
/// The columns a read takes: `COLUMNS` with the session's tags, in order, as a JSON array.
const READ_COLUMNS: &str = "id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch, machine, kind, workspace, token_hash, source_item, \
  (SELECT json_group_array(tag) FROM (SELECT tag FROM item_tags t WHERE t.machine = sessions.machine AND t.kind = 'session' AND t.target = sessions.id ORDER BY position))";

/// The session records of one machine.
pub struct SessionStore {
    pub(crate) conn: Connection,
}

impl SessionStore {
    pub fn open(path: &Path) -> Result<Self, SessionError> {
        let conn = ktrlr_kernel::db::open(path, MIGRATIONS)?;
        Ok(SessionStore { conn })
    }

    pub fn open_in_memory() -> Result<Self, SessionError> {
        let conn = ktrlr_kernel::db::open_in_memory(MIGRATIONS)?;
        Ok(SessionStore { conn })
    }

    /// Replaces what the hub last learned of `machine`'s `topic`. `payload` is JSON the caller defines.
    pub fn put_snapshot(&mut self, machine: &str, topic: &str, as_of: Timestamp, payload: &str) -> Result<(), SessionError> {
        self.conn.execute("INSERT OR REPLACE INTO machine_snapshots (machine, topic, as_of, payload) VALUES (?, ?, ?, ?)", params![machine, topic, as_of.0, payload])?;
        Ok(())
    }

    /// When the snapshot was taken and its payload, or None when the hub holds none.
    pub fn snapshot(&self, machine: &str, topic: &str) -> Result<Option<(Timestamp, String)>, SessionError> {
        let found =
            self.conn.query_row("SELECT as_of, payload FROM machine_snapshots WHERE machine = ? AND topic = ?", params![machine, topic], |row| Ok((Timestamp(row.get(0)?), row.get(1)?))).optional()?;
        Ok(found)
    }

    /// The machines the hub holds snapshots of.
    pub fn snapshot_machines(&self) -> Result<Vec<String>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT machine FROM machine_snapshots ORDER BY machine")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets everything cached for `machine`.
    pub fn drop_snapshots(&mut self, machine: &str) -> Result<(), SessionError> {
        self.conn.execute("DELETE FROM machine_snapshots WHERE machine = ?", params![machine])?;
        Ok(())
    }

    /// Moves what is cached for `from` to `to`, replacing anything cached for `to`.
    pub fn rename_snapshots(&mut self, from: &str, to: &str) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM machine_snapshots WHERE machine = ?", params![to])?;
        tx.execute("UPDATE machine_snapshots SET machine = ? WHERE machine = ?", params![to, from])?;
        tx.commit()?;
        Ok(())
    }

    /// Inserts or replaces the record with this id. Its agent rows are written apart (`upsert_agent`).
    pub fn save(&mut self, s: &Session) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        insert_session(&tx, "INSERT OR REPLACE", s)?;
        write_tags(&tx, (&s.machine, ItemKind::Session, &s.id), &s.tags)?;
        tx.commit()?;
        Ok(())
    }

    /// Takes the record's id over for `next`: Hive's `ReplaceRecycled`, where a
    /// reused clone gets a new session and the old record goes.
    pub fn replace(&mut self, old_id: &str, next: &Session) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM item_tags WHERE kind = 'session' AND target = ?", params![old_id])?;
        tx.execute("DELETE FROM session_agents WHERE session = ?", params![old_id])?;
        tx.execute("DELETE FROM conversation_inbox WHERE session = ?", params![old_id])?;
        tx.execute("DELETE FROM conversation_queue_stops WHERE session = ?", params![old_id])?;
        tx.execute("DELETE FROM share_skips WHERE session = ?", params![old_id])?;
        tx.execute("DELETE FROM share_skips_left WHERE session = ?", params![old_id])?;
        tx.execute("DELETE FROM sessions WHERE id = ?", params![old_id])?;
        insert_session(&tx, "INSERT", next)?;
        write_tags(&tx, (&next.machine, ItemKind::Session, &next.id), &next.tags)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Session, SessionError> {
        self.conn.query_row(&format!("SELECT {READ_COLUMNS} FROM sessions WHERE id = ?"), params![id], row_to_session).optional()?.ok_or_else(|| SessionError::NotFound(format!("no session {id}")))
    }

    /// Forgets the record. The checkout is the caller's to deal with.
    pub fn delete(&mut self, id: &str) -> Result<(), SessionError> {
        let tx = self.conn.transaction()?;
        if tx.execute("DELETE FROM sessions WHERE id = ?", params![id])? == 0 {
            return Err(SessionError::NotFound(format!("no session {id}")));
        }
        tx.execute("DELETE FROM item_tags WHERE kind = 'session' AND target = ?", params![id])?;
        tx.execute("DELETE FROM session_agents WHERE session = ?", params![id])?;
        tx.execute("DELETE FROM conversation_inbox WHERE session = ?", params![id])?;
        tx.execute("DELETE FROM conversation_queue_stops WHERE session = ?", params![id])?;
        tx.execute("DELETE FROM share_skips WHERE session = ?", params![id])?;
        tx.execute("DELETE FROM share_skips_left WHERE session = ?", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// The session's agents, oldest first, running or not.
    pub fn agents(&self, session: &str) -> Result<Vec<AgentRecord>, SessionError> {
        read_agents(&self.conn, session)
    }

    pub fn agent(&self, session: &str, name: &str) -> Result<AgentRecord, SessionError> {
        self.agents(session)?.into_iter().find(|a| a.name == name).ok_or_else(|| SessionError::NotFound(format!("session {session} has no agent {name}")))
    }

    /// Inserts the agent, or replaces the row of that session and name. A replaced row keeps its `created_at` and its token.
    pub fn upsert_agent(&mut self, agent: &AgentRecord) -> Result<(), SessionError> {
        write_agent(&self.conn, agent)
    }

    /// Sets the agent's state and its `active_at`. NotFound when the session has no such agent.
    pub fn set_agent_state(&mut self, session: &str, name: &str, state: AgentState, now: Timestamp) -> Result<(), SessionError> {
        let changed = self.conn.execute("UPDATE session_agents SET state = ?, active_at = ? WHERE session = ? AND name = ?", params![state.as_str(), now.0, session, name])?;
        if changed == 0 {
            return Err(SessionError::NotFound(format!("session {session} has no agent {name}")));
        }
        Ok(())
    }

    /// Forgets the agent's row. A row that never ran (a switch that failed after it made the row) has nothing to resume.
    pub fn delete_agent(&mut self, session: &str, name: &str) -> Result<(), SessionError> {
        self.conn.execute("DELETE FROM session_agents WHERE session = ? AND name = ?", params![session, name])?;
        Ok(())
    }

    /// Keeps `hash` as the agent's token, for the agent that starts now. NotFound when the session has no such agent.
    pub fn set_agent_token(&mut self, session: &str, name: &str, hash: &str, now: Timestamp) -> Result<(), SessionError> {
        let changed = self.conn.execute("UPDATE session_agents SET token_hash = ?, active_at = ? WHERE session = ? AND name = ?", params![hash, now.0, session, name])?;
        if changed == 0 {
            return Err(SessionError::NotFound(format!("session {session} has no agent {name}")));
        }
        Ok(())
    }

    /// The token hash of each agent of the session that has one.
    pub fn agent_tokens(&self, session: &str) -> Result<Vec<(String, String)>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT name, token_hash FROM session_agents WHERE session = ? AND token_hash IS NOT NULL ORDER BY name")?;
        let rows = stmt.query_map(params![session], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Drops the agent's token: it ended.
    pub fn clear_agent_token(&mut self, session: &str, name: &str) -> Result<(), SessionError> {
        self.conn.execute("UPDATE session_agents SET token_hash = NULL WHERE session = ? AND name = ? AND token_hash IS NOT NULL", params![session, name])?;
        Ok(())
    }

    /// Drops every agent token of the session: its agents ended with it.
    pub fn clear_agent_tokens(&mut self, session: &str) -> Result<(), SessionError> {
        self.conn.execute("UPDATE session_agents SET token_hash = NULL WHERE session = ? AND token_hash IS NOT NULL", params![session])?;
        Ok(())
    }

    /// Every record, oldest first.
    pub fn list(&self) -> Result<Vec<Session>, SessionError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {READ_COLUMNS} FROM sessions ORDER BY created_at ASC, id ASC"))?;
        let rows = stmt.query_map([], row_to_session)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Renames the session, merges `props` into its own, key by key (a null
    /// value removes the key), and adds then removes tags. A rename must keep the slug
    /// free among sessions that hold their name. Nothing is saved when any part is refused.
    pub fn update(&mut self, id: &str, new_name: Option<&str>, props: &Map<String, Value>, tag_changes: &TagChanges, now: Timestamp) -> Result<Session, SessionError> {
        let mut session = self.get(id)?;
        session.tags = tags::apply(&session.tags, &tag_changes.add, &tag_changes.remove)?;
        if let Some(new_name) = new_name {
            name::validate(new_name).map_err(SessionError::Invalid)?;
            let new_name = new_name.trim();
            let slug = slugify(new_name);
            let holder = self.list()?.into_iter().find(|o| o.id != session.id && o.state.holds_name() && o.slug == slug);
            if let Some(holder) = holder.filter(|_| session.state.holds_name()) {
                return Err(SessionError::Conflict(format!("{new_name:?} matches session {:?}", holder.name)));
            }
            session.name = new_name.to_owned();
            session.slug = slug;
        }
        for (key, value) in props {
            if value.is_null() {
                session.props.remove(key);
            } else {
                session.props.insert(key.clone(), value.clone());
            }
        }
        session.updated_at = now;
        self.save(&session)?;
        Ok(session)
    }

    /// The item's tags, in the order they were added.
    pub fn item_tags(&self, key: ItemKey<'_>) -> Result<Vec<String>, SessionError> {
        read_tags(&self.conn, key)
    }

    /// Adds then removes tags on an item, by the tag rules, and answers its tags after. Nothing changes when a tag is refused.
    pub fn edit_item_tags(&mut self, key: ItemKey<'_>, changes: &TagChanges) -> Result<Vec<String>, SessionError> {
        let tx = self.conn.transaction()?;
        let tags = tags::apply(&read_tags(&tx, key)?, &changes.add, &changes.remove)?;
        write_tags(&tx, key, &tags)?;
        tx.commit()?;
        Ok(tags)
    }

    /// Replaces an item's tags with `wanted`, by the tag rules, and answers them.
    pub fn set_item_tags(&mut self, key: ItemKey<'_>, wanted: &[String]) -> Result<Vec<String>, SessionError> {
        let tags = tags::check(wanted)?;
        let tx = self.conn.transaction()?;
        write_tags(&tx, key, &tags)?;
        tx.commit()?;
        Ok(tags)
    }

    /// Moves the tags of each `(old, new)` target of `kind` on `machine` to the new target, in one transaction. Tags the new target
    /// has already stay first, and a tag both have is kept once. Running it again moves nothing. Answers how many targets moved.
    pub fn move_item_tags(&mut self, machine: &str, kind: ItemKind, moves: &[(String, String)]) -> Result<usize, SessionError> {
        let tx = self.conn.transaction()?;
        let mut moved = 0;
        for (old, new) in moves.iter().filter(|(old, new)| old != new) {
            let tags = read_tags(&tx, (machine, kind, old))?;
            if tags.is_empty() {
                continue;
            }
            let merged = tags::apply(&read_tags(&tx, (machine, kind, new))?, &tags, &[])?;
            write_tags(&tx, (machine, kind, new), &merged)?;
            write_tags(&tx, (machine, kind, old), &[])?;
            moved += 1;
        }
        tx.commit()?;
        Ok(moved)
    }

    /// Drops the tags of the terminals on `machine` that are not in `live`, and answers their addresses.
    /// Core hands an ended terminal's address to the next one, so tags that outlived it would land on a stranger.
    pub fn retain_terminal_tags(&mut self, machine: &str, live: &std::collections::BTreeSet<String>) -> Result<Vec<String>, SessionError> {
        let tx = self.conn.transaction()?;
        let tagged: Vec<String> = {
            let mut stmt = tx.prepare("SELECT DISTINCT target FROM item_tags WHERE machine = ? AND kind = 'terminal'")?;
            let rows = stmt.query_map(params![machine], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        let gone: Vec<String> = tagged.into_iter().filter(|address| !live.contains(address)).collect();
        for address in &gone {
            tx.execute("DELETE FROM item_tags WHERE machine = ? AND kind = 'terminal' AND target = ?", params![machine, address])?;
        }
        tx.commit()?;
        Ok(gone)
    }

    /// Every tagged item of `kind`, each with its tags in order.
    pub fn tagged(&self, kind: ItemKind) -> Result<Vec<(String, String, Vec<String>)>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT machine, target, tag FROM item_tags WHERE kind = ? ORDER BY machine, target, position")?;
        let rows = stmt.query_map(params![kind.as_str()], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?;
        let mut items: Vec<(String, String, Vec<String>)> = Vec::new();
        for row in rows {
            let (machine, target, tag) = row?;
            match items.last_mut() {
                Some((m, t, tags)) if *m == machine && *t == target => tags.push(tag),
                _ => items.push((machine, target, vec![tag])),
            }
        }
        Ok(items)
    }

    /// Every tag in use, with how many items of each kind carry it, by its first spelling and then by name.
    pub fn tag_counts(&self) -> Result<Vec<TagCount>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT tag, kind FROM item_tags ORDER BY machine, kind, target, position")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut counts: Vec<TagCount> = Vec::new();
        for row in rows {
            let (tag, kind) = row?;
            let Some(kind) = ItemKind::parse(&kind) else { continue };
            let at = match counts.iter().position(|c| c.tag.to_lowercase() == tag.to_lowercase()) {
                Some(at) => at,
                None => {
                    counts.push(TagCount { tag, ..TagCount::default() });
                    counts.len() - 1
                }
            };
            counts[at].add(kind);
        }
        counts.sort_by_key(|c| c.tag.to_lowercase());
        Ok(counts)
    }

    /// Every pin, in list order.
    pub fn pins(&self) -> Result<Vec<Pin>, SessionError> {
        let mut stmt = self.conn.prepare("SELECT machine, kind, target, pinned_at FROM pins ORDER BY position ASC")?;
        let rows = stmt.query_map([], |row| {
            let kind: String = row.get(1)?;
            let kind = PinKind::parse(&kind).ok_or_else(|| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, format!("unknown pin kind {kind:?}").into()))?;
            Ok(Pin { machine: row.get(0)?, kind, target: row.get(2)?, pinned_at: Timestamp(row.get(3)?) })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Pins the target before another pin, or at the end. A target that is pinned already stays where it is with its time.
    /// NotFound when `before` is not pinned. True when the list changed.
    pub fn pin(&mut self, key: PinKey<'_>, before: Option<PinKey<'_>>, now: Timestamp) -> Result<bool, SessionError> {
        let tx = self.conn.transaction()?;
        let mut order = pin_order(&tx)?;
        if order.iter().any(|k| k.as_key() == key) {
            return Ok(false);
        }
        let at = insertion_point(&order, before)?;
        tx.execute("INSERT INTO pins (machine, kind, target, position, pinned_at) VALUES (?, ?, ?, ?, ?)", params![key.0, key.1.as_str(), key.2, at as i64, now.0])?;
        order.insert(at, OwnedPinKey::from(key));
        renumber(&tx, &order)?;
        tx.commit()?;
        Ok(true)
    }

    /// Unpins the target. True when the list changed.
    pub fn unpin(&mut self, key: PinKey<'_>) -> Result<bool, SessionError> {
        let tx = self.conn.transaction()?;
        let removed = tx.execute("DELETE FROM pins WHERE machine = ? AND kind = ? AND target = ?", params![key.0, key.1.as_str(), key.2])?;
        if removed > 0 {
            renumber(&tx, &pin_order(&tx)?)?;
        }
        tx.commit()?;
        Ok(removed > 0)
    }

    /// Moves a pin before another pin, or to the end. The positions are renumbered 0..n in one transaction.
    /// NotFound when the target or `before` is not pinned. True when the order changed.
    pub fn move_pin(&mut self, key: PinKey<'_>, before: Option<PinKey<'_>>) -> Result<bool, SessionError> {
        let tx = self.conn.transaction()?;
        let mut order = pin_order(&tx)?;
        let from = order.iter().position(|k| k.as_key() == key).ok_or_else(|| SessionError::NotFound(format!("{} {} on {} is not pinned", key.1.as_str(), key.2, key.0)))?;
        let moved = order.remove(from);
        let at = insertion_point(&order, before)?;
        order.insert(at, moved);
        if at == from {
            return Ok(false);
        }
        renumber(&tx, &order)?;
        tx.commit()?;
        Ok(true)
    }

    /// The state of one schedule, or None when the scheduler has not seen it yet.
    pub fn schedule_state(&self, machine: &str, workspace: &str, schedule_id: &str) -> Result<Option<ScheduleState>, SessionError> {
        let found = self
            .conn
            .query_row("SELECT machine, workspace, schedule_id, paused, last_due, last_at, last_status, last_session, last_run, last_error FROM schedule_state WHERE machine = ? AND workspace = ? AND schedule_id = ?", params![machine, workspace, schedule_id], row_to_schedule_state)
            .optional()?;
        Ok(found)
    }

    /// Every schedule state of `machine`.
    pub fn schedule_states(&self, machine: &str) -> Result<Vec<ScheduleState>, SessionError> {
        let mut stmt = self.conn.prepare(
            "SELECT machine, workspace, schedule_id, paused, last_due, last_at, last_status, last_session, last_run, last_error FROM schedule_state WHERE machine = ? ORDER BY workspace, schedule_id",
        )?;
        let rows = stmt.query_map(params![machine], row_to_schedule_state)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn save_schedule_state(&mut self, state: &ScheduleState) -> Result<(), SessionError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO schedule_state (machine, workspace, schedule_id, paused, last_due, last_at, last_status, last_session, last_run, last_error) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                state.machine,
                state.workspace,
                state.schedule_id,
                state.paused,
                state.last_due,
                state.last_at.map(|t| t.0),
                state.last_status,
                state.last_session,
                state.last_run,
                state.last_error
            ],
        )?;
        Ok(())
    }

    /// Forgets the states of a workspace's schedules except those in `keep`. An empty `keep` forgets them all.
    pub fn retain_schedule_states(&mut self, machine: &str, workspace: &str, keep: &[String]) -> Result<(), SessionError> {
        for state in self.schedule_states(machine)?.into_iter().filter(|s| s.workspace == workspace && !keep.contains(&s.schedule_id)) {
            self.conn.execute("DELETE FROM schedule_state WHERE machine = ? AND workspace = ? AND schedule_id = ?", params![machine, workspace, state.schedule_id])?;
        }
        Ok(())
    }

    /// Whether `machine` keeps anything under the workspace key `key`: chats, schedule state, or tags of it or its schedules.
    pub fn holds_workspace(&self, machine: &str, key: &str) -> Result<bool, SessionError> {
        let held: i64 = self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM sessions WHERE machine = ?1 AND kind = 'chat' AND workspace = ?2)
                  + (SELECT COUNT(*) FROM schedule_state WHERE machine = ?1 AND workspace = ?2)
                  + (SELECT COUNT(*) FROM item_tags WHERE machine = ?1 AND ((kind = 'workspace' AND target = ?2) OR (kind = 'schedule' AND substr(target, 1, length(?2) + 1) = ?2 || '#')))",
            params![machine, key],
            |row| row.get(0),
        )?;
        Ok(held > 0)
    }

    /// Moves everything of `machine` keyed by the agent workspace `from` to `to`, in one transaction: its chats (their workspace,
    /// and their path when it is the folder `from_dir`, which the caller renames to `to_dir`), its schedules' states, the tags on
    /// the workspace and on its schedules (`<key>#<schedule>`), and the tags in its Drive project (`workspaces/<key>/...`), which the
    /// caller renames with `ktrlr_drive::Root::rename_project`. Refuses a `to` that already holds any of these, so two workspaces'
    /// rows never merge. Returns how many rows moved.
    pub fn rename_workspace(&mut self, machine: &str, (from, from_dir): (&str, &str), (to, to_dir): (&str, &str)) -> Result<usize, SessionError> {
        if from == to {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let held: i64 = tx.query_row(
            "SELECT (SELECT COUNT(*) FROM sessions WHERE machine = ?1 AND kind = 'chat' AND workspace = ?2)
                  + (SELECT COUNT(*) FROM schedule_state WHERE machine = ?1 AND workspace = ?2)
                  + (SELECT COUNT(*) FROM item_tags WHERE machine = ?1 AND ((kind = 'workspace' AND target = ?2) OR (kind = 'schedule' AND substr(target, 1, length(?2) + 1) = ?2 || '#')))
                  + (SELECT COUNT(*) FROM item_tags WHERE machine = ?1 AND kind = 'drive' AND (target = ?3 OR substr(target, 1, length(?3) + 1) = ?3 || '/'))",
            params![machine, to, workspace_project(to)],
            |row| row.get(0),
        )?;
        if held > 0 {
            return Err(SessionError::Conflict(format!("workspace {to:?} already has chats, schedule state or tags; pick another name")));
        }
        let mut moved = tx.execute(
            "UPDATE sessions SET workspace = ?3, path = CASE WHEN path = ?4 THEN ?5 ELSE path END WHERE machine = ?1 AND kind = 'chat' AND workspace = ?2",
            params![machine, from, to, from_dir, to_dir],
        )?;
        moved += tx.execute("UPDATE schedule_state SET workspace = ?3 WHERE machine = ?1 AND workspace = ?2", params![machine, from, to])?;
        moved += tx.execute("UPDATE item_tags SET target = ?3 WHERE machine = ?1 AND kind = 'workspace' AND target = ?2", params![machine, from, to])?;
        moved += tx.execute(
            "UPDATE item_tags SET target = ?3 || substr(target, length(?2) + 1) WHERE machine = ?1 AND kind = 'schedule' AND substr(target, 1, length(?2) + 1) = ?2 || '#'",
            params![machine, from, to],
        )?;
        let (from_project, to_project) = (workspace_project(from), workspace_project(to));
        moved += tx.execute(
            "UPDATE item_tags SET target = ?3 || substr(target, length(?2) + 1)
             WHERE machine = ?1 AND kind = 'drive' AND (target = ?2 OR substr(target, 1, length(?2) + 1) = ?2 || '/')",
            params![machine, from_project, to_project],
        )?;
        tx.commit()?;
        Ok(moved)
    }

    /// Moves everything of `machine` keyed by the workflow id `from` to `to`, in one transaction: the workflow's tags, and the session
    /// prop `node_prop` (`<workflow>/<node>`) of the sessions its start nodes made, which their live count reads. Refuses a `to` that
    /// already holds either. Returns how many rows moved.
    pub fn rename_workflow(&mut self, machine: &str, from: &str, to: &str, node_prop: &str) -> Result<usize, SessionError> {
        if from == to {
            return Ok(0);
        }
        // The prop name holds a dot, so the JSON path quotes it.
        let path = format!("$.\"{node_prop}\"");
        let tx = self.conn.transaction()?;
        let held: i64 = tx.query_row(
            "SELECT (SELECT COUNT(*) FROM item_tags WHERE machine = ?1 AND kind = 'workflow' AND target = ?2)
                  + (SELECT COUNT(*) FROM sessions WHERE machine = ?1 AND substr(json_extract(props, ?3), 1, length(?2) + 1) = ?2 || '/')",
            params![machine, to, path],
            |row| row.get(0),
        )?;
        if held > 0 {
            return Err(SessionError::Conflict(format!("workflow {to:?} already has tags or sessions; pick another id")));
        }
        let mut moved = tx.execute("UPDATE item_tags SET target = ?3 WHERE machine = ?1 AND kind = 'workflow' AND target = ?2", params![machine, from, to])?;
        moved += tx.execute(
            "UPDATE sessions SET props = json_set(props, ?4, ?3 || substr(json_extract(props, ?4), length(?2) + 1))
             WHERE machine = ?1 AND substr(json_extract(props, ?4), 1, length(?2) + 1) = ?2 || '/'",
            params![machine, from, to, path],
        )?;
        tx.commit()?;
        Ok(moved)
    }

    /// Marks every session still `creating` as `failed`. A create runs on a thread of the
    /// daemon that started it, so one left from before a restart will never finish.
    pub fn fail_creating(&mut self, now: Timestamp) -> Result<Vec<Session>, SessionError> {
        let mut failed = Vec::new();
        for mut session in self.list()?.into_iter().filter(|s| s.state == State::Creating) {
            session.state = State::Failed;
            session.updated_at = now;
            self.save(&session)?;
            failed.push(session);
        }
        Ok(failed)
    }

    /// A session by id first, then one that holds its name, by name or slug, so a name
    /// that looks like another session's id still means the id.
    pub fn resolve(&self, reference: &str) -> Result<Session, SessionError> {
        match self.get(reference) {
            Err(SessionError::NotFound(_)) => {}
            other => return other,
        }
        let slug = slugify(reference);
        self.list()?.into_iter().find(|s| s.state.holds_name() && (s.name == reference || s.slug == slug)).ok_or_else(|| SessionError::NotFound(format!("no session {reference}")))
    }

    /// The name to use for a new session: `name` when its slug is free,
    /// else `name-<suffix>` when a suffix is given and that is free.
    pub fn claim_name(&self, wanted: &str, suffix: Option<&str>) -> Result<String, SessionError> {
        name::validate(wanted).map_err(SessionError::Invalid)?;
        let wanted = wanted.trim();
        let active: Vec<Session> = self.list()?.into_iter().filter(|s| s.state.holds_name()).collect();
        let holder = |slug: &str| active.iter().find(|s| s.slug == slug).map(|s| s.name.clone());
        let Some(taken_by) = holder(&slugify(wanted)) else { return Ok(wanted.to_owned()) };
        let Some(suffix) = suffix else {
            return Err(SessionError::Conflict(format!("{wanted:?} matches session {taken_by:?}")));
        };
        let suffixed = name::with_suffix(wanted, suffix);
        match holder(&slugify(&suffixed)) {
            Some(taken_by) => Err(SessionError::Conflict(format!("{wanted:?} and {suffixed:?} match session {taken_by:?}"))),
            None => Ok(suffixed),
        }
    }
}

/// A new session id: `s-` and eight base-36 characters.
/// The Drive project of a workspace key, as `workspaces::store::drive_project` names it: `:` of a plugin key is `--` on disk.
fn workspace_project(key: &str) -> String {
    format!("workspaces/{}", key.replace(':', "--"))
}

pub fn new_id() -> String {
    ktrlr_kernel::random_id(ID_PREFIX)
}

pub use ktrlr_kernel::random_chars;

/// A new record, active from `now`, with the default launch (`session.create` sets the real one).
pub fn new_session(id: String, name: String, path: String, remote: String, owned: bool, props: Map<String, Value>, now: Timestamp) -> Session {
    Session {
        id,
        machine: crate::LOCAL_MACHINE.to_owned(),
        slug: slugify(&name),
        name,
        repo: crate::remote::owner_repo(&remote),
        remote,
        path,
        owned,
        state: State::Active,
        launch: Launch::default(),
        props,
        tags: Vec::new(),
        created_at: now,
        updated_at: now,
        kind: Kind::Code,
        workspace: None,
        source_item: None,
        token_hash: None,
    }
}

/// A random UUID (version 4): the id an agent keeps a conversation under, and an op key.
pub fn new_uuid() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn encode_props(props: &Map<String, Value>) -> String {
    serde_json::to_string(props).expect("a JSON object serializes")
}

fn insert_session(conn: &Connection, verb: &str, s: &Session) -> Result<(), SessionError> {
    conn.execute(
        &format!("{verb} INTO sessions ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
        params![
            s.id,
            s.name,
            s.slug,
            s.remote,
            s.repo,
            s.path,
            s.owned,
            s.state.as_str(),
            encode_props(&s.props),
            s.created_at.0,
            s.updated_at.0,
            encode_launch(&s.launch),
            s.machine,
            s.kind.as_str(),
            s.workspace,
            s.token_hash,
            s.source_item
        ],
    )?;
    Ok(())
}

/// An item's identity for its tags: machine, kind and its id or address on that machine.
pub type ItemKey<'a> = (&'a str, ItemKind, &'a str);

fn read_tags(conn: &Connection, (machine, kind, target): ItemKey<'_>) -> Result<Vec<String>, SessionError> {
    let mut stmt = conn.prepare("SELECT tag FROM item_tags WHERE machine = ? AND kind = ? AND target = ? ORDER BY position")?;
    let rows = stmt.query_map(params![machine, kind.as_str(), target], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn write_tags(conn: &Connection, (machine, kind, target): ItemKey<'_>, tags: &[String]) -> Result<(), SessionError> {
    conn.execute("DELETE FROM item_tags WHERE machine = ? AND kind = ? AND target = ?", params![machine, kind.as_str(), target])?;
    let mut stmt = conn.prepare("INSERT INTO item_tags (machine, kind, target, tag, position) VALUES (?, ?, ?, ?, ?)")?;
    for (position, tag) in tags.iter().enumerate() {
        stmt.execute(params![machine, kind.as_str(), target, tag, position as i64])?;
    }
    Ok(())
}

const AGENT_COLUMNS: &str = "session, name, command, identity, conversation, view, mode, model, effort, state, created_at, active_at";

fn read_agents(conn: &Connection, session: &str) -> Result<Vec<AgentRecord>, SessionError> {
    let mut stmt = conn.prepare(&format!("SELECT {AGENT_COLUMNS} FROM session_agents WHERE session = ? ORDER BY created_at, name"))?;
    let rows = stmt.query_map(params![session], row_to_agent)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn write_agent(conn: &Connection, a: &AgentRecord) -> Result<(), SessionError> {
    let identity = a.identity.as_ref().map(|identity| serde_json::to_string(identity).expect("an identity serializes"));
    // A share's skip mode never reaches the row while a skip row exists (`share_actions`): the row keeps the earlier mode, so a crash, or an older
    // ktrlr started on this database, cannot start the agent in the skip mode.
    let skip = "SELECT earlier_mode FROM share_skips s WHERE s.session = ?1 AND s.agent = ?2 AND s.skip_mode = ?7";
    conn.execute(
        &format!(
            "INSERT INTO session_agents ({AGENT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, CASE WHEN EXISTS ({skip}) THEN ({skip}) ELSE ?7 END, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (session, name) DO UPDATE SET command = excluded.command, identity = excluded.identity, conversation = excluded.conversation, view = excluded.view,
               mode = CASE WHEN EXISTS ({skip}) THEN session_agents.mode ELSE excluded.mode END,
               model = excluded.model, effort = excluded.effort, state = excluded.state, active_at = excluded.active_at"
        ),
        params![a.session, a.name, a.command, identity, a.conversation, a.view, a.mode, a.model, a.effort, a.state.as_str(), a.created_at.0, a.active_at.0],
    )?;
    Ok(())
}

fn row_to_agent(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentRecord> {
    let bad = |column: usize, what: String| rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, what.into());
    let identity: Option<String> = row.get(3)?;
    let state: String = row.get(9)?;
    Ok(AgentRecord {
        session: row.get(0)?,
        name: row.get(1)?,
        command: row.get(2)?,
        identity: identity.map(|text| serde_json::from_str::<Identity>(&text).map_err(|e| bad(3, e.to_string()))).transpose()?,
        conversation: row.get(4)?,
        view: row.get(5)?,
        mode: row.get(6)?,
        model: row.get(7)?,
        effort: row.get(8)?,
        state: AgentState::parse(&state).ok_or_else(|| bad(9, format!("unknown agent state {state:?}")))?,
        created_at: Timestamp(row.get(10)?),
        active_at: Timestamp(row.get(11)?),
    })
}

fn encode_launch(launch: &Launch) -> String {
    serde_json::to_string(launch).expect("a launch serializes")
}

struct OwnedPinKey(String, PinKind, String);

impl OwnedPinKey {
    fn as_key(&self) -> PinKey<'_> {
        (&self.0, self.1, &self.2)
    }
}

impl From<PinKey<'_>> for OwnedPinKey {
    fn from((machine, kind, target): PinKey<'_>) -> Self {
        OwnedPinKey(machine.to_owned(), kind, target.to_owned())
    }
}

fn pin_order(conn: &Connection) -> Result<Vec<OwnedPinKey>, SessionError> {
    let mut stmt = conn.prepare("SELECT machine, kind, target FROM pins ORDER BY position ASC")?;
    let rows = stmt.query_map([], |row| {
        let kind: String = row.get(1)?;
        let kind = PinKind::parse(&kind).ok_or_else(|| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, format!("unknown pin kind {kind:?}").into()))?;
        Ok(OwnedPinKey(row.get(0)?, kind, row.get(2)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn insertion_point(order: &[OwnedPinKey], before: Option<PinKey<'_>>) -> Result<usize, SessionError> {
    let Some(before) = before else { return Ok(order.len()) };
    order.iter().position(|k| k.as_key() == before).ok_or_else(|| SessionError::NotFound(format!("{} {} on {} is not pinned", before.1.as_str(), before.2, before.0)))
}

fn renumber(conn: &Connection, order: &[OwnedPinKey]) -> Result<(), SessionError> {
    let mut stmt = conn.prepare("UPDATE pins SET position = ? WHERE machine = ? AND kind = ? AND target = ?")?;
    for (position, key) in order.iter().enumerate() {
        stmt.execute(params![position as i64, key.0, key.1.as_str(), key.2])?;
    }
    Ok(())
}

fn row_to_schedule_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleState> {
    Ok(ScheduleState {
        machine: row.get(0)?,
        workspace: row.get(1)?,
        schedule_id: row.get(2)?,
        paused: row.get(3)?,
        last_due: row.get(4)?,
        last_at: row.get::<_, Option<i64>>(5)?.map(Timestamp),
        last_status: row.get(6)?,
        last_session: row.get(7)?,
        last_run: row.get(8)?,
        last_error: row.get(9)?,
    })
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    let bad = |column: usize, what: String| rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, what.into());
    let state: String = row.get(7)?;
    let props: String = row.get(8)?;
    let launch: String = row.get(11)?;
    let kind: String = row.get(13)?;
    let tags: String = row.get(17)?;
    Ok(Session {
        id: row.get(0)?,
        machine: row.get(12)?,
        name: row.get(1)?,
        slug: row.get(2)?,
        remote: row.get(3)?,
        repo: row.get(4)?,
        path: row.get(5)?,
        owned: row.get(6)?,
        state: State::parse(&state).ok_or_else(|| bad(7, format!("unknown state {state:?}")))?,
        launch: serde_json::from_str(&launch).map_err(|e| bad(11, e.to_string()))?,
        props: serde_json::from_str(&props).map_err(|e| bad(8, e.to_string()))?,
        tags: serde_json::from_str(&tags).map_err(|e| bad(17, e.to_string()))?,
        created_at: Timestamp(row.get(9)?),
        updated_at: Timestamp(row.get(10)?),
        kind: Kind::parse(&kind).ok_or_else(|| bad(13, format!("unknown kind {kind:?}")))?,
        workspace: row.get(14)?,
        token_hash: row.get(15)?,
        source_item: row.get(16)?,
    })
}

/// The position of the one migration whose SQL contains `needle`. Tests that start from an older schema find their migration by
/// what it does, because main adds migrations often and a count from the end goes stale on every rebase.
#[cfg(test)]
pub(crate) fn migration_index(needle: &str) -> usize {
    let found: Vec<usize> = MIGRATIONS.iter().enumerate().filter(|(_, sql)| sql.contains(needle)).map(|(i, _)| i).collect();
    assert_eq!(found.len(), 1, "{needle:?} names {} migrations", found.len());
    found[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_opens_through_the_shared_path_with_foreign_keys_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(&dir.path().join("sessions.db")).unwrap();
        let on: bool = store.conn.pragma_query_value(None, "foreign_keys", |row| row.get(0)).unwrap();
        let mode: String = store.conn.pragma_query_value(None, "journal_mode", |row| row.get(0)).unwrap();
        assert_eq!((on, mode.as_str()), (true, "wal"));
    }

    fn session(id: &str, name: &str, state: State, at: i64) -> Session {
        let mut s = new_session(id.into(), name.into(), format!("/r/{id}"), "git@github.com:a/b.git".into(), true, Map::new(), Timestamp(at));
        s.state = state;
        s
    }

    #[test]
    fn records_round_trip_in_creation_order() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = session("s-a", "Alpha", State::Active, 2);
        a.props.insert("x.y".into(), 1.into());
        a.tags = vec!["Bug".into(), "ui".into()];
        store.save(&a).unwrap();
        store.save(&session("s-b", "Beta", State::Recycled, 1)).unwrap();
        assert_eq!(store.get("s-a").unwrap(), a);
        assert_eq!(a.repo, "a/b");
        let ids: Vec<String> = store.list().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["s-b", "s-a"]);
        assert!(matches!(store.get("s-c"), Err(SessionError::NotFound(_))));
    }

    #[test]
    fn update_merges_props_renames_and_bumps_updated_at() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = session("s-a", "Alpha", State::Active, 1);
        a.props.insert("keep".into(), 1.into());
        a.props.insert("drop".into(), 2.into());
        a.props.insert("change".into(), 3.into());
        store.save(&a).unwrap();
        store.save(&session("s-b", "Beta", State::Active, 1)).unwrap();

        let props: Map<String, Value> = serde_json::from_value(serde_json::json!({"drop": null, "change": "x", "new": true, "absent": null})).unwrap();
        let updated = store.update("s-a", Some(" Gamma "), &props, &TagChanges::default(), Timestamp(9)).unwrap();
        assert_eq!((updated.name.as_str(), updated.slug.as_str(), updated.updated_at), ("Gamma", "gamma", Timestamp(9)));
        assert_eq!(Value::Object(updated.props.clone()), serde_json::json!({"keep": 1, "change": "x", "new": true}));
        assert_eq!(store.get("s-a").unwrap(), updated);
        assert_eq!(updated.created_at, Timestamp(1));

        let untouched = store.update("s-a", None, &Map::new(), &TagChanges::default(), Timestamp(10)).unwrap();
        assert_eq!((untouched.name.as_str(), untouched.props.len()), ("Gamma", 3));
    }

    #[test]
    fn update_rejects_unknown_ids_and_taken_or_invalid_names() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Alpha", State::Active, 1)).unwrap();
        store.save(&session("s-b", "Beta", State::Active, 1)).unwrap();
        assert!(matches!(store.update("s-zz", None, &Map::new(), &TagChanges::default(), Timestamp(2)), Err(SessionError::NotFound(_))));
        assert!(matches!(store.update("s-a", Some("beta"), &Map::new(), &TagChanges::default(), Timestamp(2)), Err(SessionError::Conflict(_))));
        assert!(matches!(store.update("s-a", Some("  "), &Map::new(), &TagChanges::default(), Timestamp(2)), Err(SessionError::Invalid(_))));
        assert_eq!(store.get("s-a").unwrap().name, "Alpha");
        store.update("s-a", Some("ALPHA"), &Map::new(), &TagChanges::default(), Timestamp(2)).expect("a session may take its own slug");
    }

    #[test]
    fn resolve_prefers_ids_then_active_names_and_slugs() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Fix menu", State::Active, 1)).unwrap();
        store.save(&session("s-b", "old one", State::Recycled, 2)).unwrap();
        assert_eq!(store.resolve("s-a").unwrap().id, "s-a");
        assert_eq!(store.resolve("fix-menu").unwrap().id, "s-a");
        assert_eq!(store.resolve("Fix menu").unwrap().id, "s-a");
        assert!(store.resolve("old one").is_err(), "names only find active sessions");
        assert_eq!(store.resolve("s-b").unwrap().id, "s-b");
    }

    #[test]
    fn names_are_unique_among_active_sessions() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Fix menu", State::Active, 1)).unwrap();
        store.save(&session("s-b", "recycled", State::Recycled, 1)).unwrap();
        assert!(matches!(store.claim_name("fix MENU", None), Err(SessionError::Conflict(_))));
        assert_eq!(store.claim_name("fix menu", Some("2")).unwrap(), "fix menu-2");
        assert_eq!(store.claim_name("recycled", None).unwrap(), "recycled");
        assert!(matches!(store.claim_name("", None), Err(SessionError::Invalid(_))));
    }

    #[test]
    fn replace_hands_a_reused_clone_to_the_new_session() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-old", "old", State::Recycled, 1)).unwrap();
        store.replace("s-old", &session("s-new", "new", State::Active, 2)).unwrap();
        let ids: Vec<String> = store.list().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["s-new"]);
    }

    #[test]
    fn ids_have_the_prefix_and_length() {
        let id = new_id();
        assert!(id.starts_with("s-") && id.len() == 10, "{id}");
    }

    #[test]
    fn a_database_on_disk_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        SessionStore::open(&path).unwrap().save(&session("s-a", "a", State::Active, 1)).unwrap();
        assert_eq!(SessionStore::open(&path).unwrap().list().unwrap().len(), 1);
    }

    #[test]
    fn a_stopped_session_keeps_its_name() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Fix menu", State::Stopped, 1)).unwrap();
        store.save(&session("s-b", "Other", State::Active, 2)).unwrap();
        assert!(State::Active.holds_name() && State::Stopped.holds_name());
        assert!(!State::Recycled.holds_name() && !State::Corrupted.holds_name());
        assert!(matches!(store.claim_name("fix MENU", None), Err(SessionError::Conflict(_))));
        assert_eq!(store.claim_name("fix menu", Some("2")).unwrap(), "fix menu-2");
        assert_eq!(store.resolve("fix-menu").unwrap().id, "s-a");
        assert!(matches!(store.update("s-b", Some("fix menu"), &Map::new(), &TagChanges::default(), Timestamp(3)), Err(SessionError::Conflict(_))));
        assert_eq!(store.get("s-a").unwrap().state, State::Stopped);
    }

    #[test]
    fn a_creating_or_failed_session_keeps_its_name() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Building", State::Creating, 1)).unwrap();
        store.save(&session("s-b", "Broken", State::Failed, 2)).unwrap();
        assert!(State::Creating.holds_name() && State::Failed.holds_name());
        assert!(matches!(store.claim_name("building", None), Err(SessionError::Conflict(_))));
        assert!(matches!(store.claim_name("BROKEN", None), Err(SessionError::Conflict(_))));
        assert_eq!(store.resolve("broken").unwrap().id, "s-b");
    }

    #[test]
    fn fail_creating_turns_only_creating_sessions_into_failed() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "a", State::Creating, 1)).unwrap();
        store.save(&session("s-b", "b", State::Active, 1)).unwrap();
        let failed = store.fail_creating(Timestamp(9)).unwrap();
        assert_eq!(failed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s-a"]);
        let a = store.get("s-a").unwrap();
        assert_eq!((a.state, a.updated_at), (State::Failed, Timestamp(9)));
        assert_eq!(store.get("s-b").unwrap().state, State::Active);
        assert!(store.fail_creating(Timestamp(10)).unwrap().is_empty());
    }

    #[test]
    fn a_version_two_database_upgrades_and_can_hold_creating_and_failed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch(MIGRATIONS[1]).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at, launch) VALUES ('s-old', 'Old', 'old', '', '', '/w', 0, 'stopped', '{}', 5, 6, '{\"agent\":null,\"terminals\":[\"a\"]}')",
                [],
            )
            .unwrap();
            let refused = conn.execute("INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at) VALUES ('s-x', 'x', 'x', '/w', 'creating', 1, 1)", []);
            assert!(refused.is_err(), "version 2 does not know creating");
        }
        let mut store = SessionStore::open(&path).unwrap();
        let old = store.get("s-old").unwrap();
        assert_eq!((old.state, old.launch.clone()), (State::Stopped, Launch { terminals: vec!["a".into()], commands: Default::default(), branch: None }));
        store.save(&session("s-c", "c", State::Creating, 7)).unwrap();
        store.save(&session("s-f", "f", State::Failed, 8)).unwrap();
        drop(store);
        let again = SessionStore::open(&path).unwrap();
        assert_eq!(again.list().unwrap().len(), 3);
        let version: u32 = again.conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);
        assert_eq!(old.machine, "local", "rows from before the machine column are this daemon's own");
    }

    #[test]
    fn a_machine_snapshot_is_replaced_whole_renamed_and_dropped() {
        let mut store = SessionStore::open_in_memory().unwrap();
        assert_eq!(store.snapshot("box", "sessions").unwrap(), None);
        store.put_snapshot("box", "sessions", Timestamp(1), "[1]").unwrap();
        store.put_snapshot("box", "sessions", Timestamp(2), "[2]").unwrap();
        store.put_snapshot("other", "sessions", Timestamp(3), "[3]").unwrap();
        assert_eq!(store.snapshot("box", "sessions").unwrap(), Some((Timestamp(2), "[2]".to_owned())));
        store.rename_snapshots("box", "lab").unwrap();
        assert_eq!(store.snapshot("box", "sessions").unwrap(), None);
        assert_eq!(store.snapshot("lab", "sessions").unwrap(), Some((Timestamp(2), "[2]".to_owned())));
        store.drop_snapshots("lab").unwrap();
        assert_eq!(store.snapshot("lab", "sessions").unwrap(), None);
        assert!(store.snapshot("other", "sessions").unwrap().is_some());
        assert_eq!(store.snapshot_machines().unwrap(), ["other"]);
    }

    #[test]
    fn delete_forgets_one_record() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "a", State::Active, 1)).unwrap();
        store.save(&session("s-b", "b", State::Active, 2)).unwrap();
        store.delete("s-a").unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
        assert!(matches!(store.delete("s-a"), Err(SessionError::NotFound(_))));
    }

    #[test]
    fn the_launch_is_stored_with_the_record() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = session("s-a", "a", State::Active, 1);
        a.launch = Launch { terminals: vec!["api".into(), "ui".into()], commands: Default::default(), branch: None };
        store.save(&a).unwrap();
        assert_eq!(store.get("s-a").unwrap().launch, a.launch);
    }

    #[test]
    fn a_database_from_before_launch_gets_the_default_launch_and_can_hold_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, name, slug, remote, repo, path, owned, state, props, created_at, updated_at) VALUES ('s-old', 'Old', 'old', '', '', '/w', 0, 'recycled', '{\"k\":1}', 5, 6)",
                [],
            )
            .unwrap();
        }
        let mut store = SessionStore::open(&path).unwrap();
        let old = store.get("s-old").unwrap();
        assert_eq!(
            (old.state, old.launch.clone(), old.created_at, old.props.len()),
            (State::Recycled, Launch { terminals: vec!["shell".into()], commands: Default::default(), branch: None }, Timestamp(5), 1)
        );
        let mut stopped = session("s-new", "new", State::Stopped, 7);
        stopped.launch = Launch { terminals: vec![], commands: Default::default(), branch: None };
        store.save(&stopped).unwrap();
        drop(store);
        let again = SessionStore::open(&path).unwrap();
        assert_eq!(again.get("s-new").unwrap(), stopped);
        let version: u32 = again.conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
    }

    #[test]
    fn update_adds_then_removes_tags_and_saves_nothing_when_one_is_invalid() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "Alpha", State::Active, 1)).unwrap();
        let changes = TagChanges { add: vec!["Bug".into(), "ui".into()], remove: vec![] };
        assert_eq!(store.update("s-a", None, &Map::new(), &changes, Timestamp(2)).unwrap().tags, ["Bug", "ui"]);
        let changes = TagChanges { add: vec!["BUG".into()], remove: vec!["UI".into()] };
        assert_eq!(store.update("s-a", None, &Map::new(), &changes, Timestamp(3)).unwrap().tags, ["Bug"]);
        let bad = TagChanges { add: vec!["a,b".into()], remove: vec![] };
        assert!(matches!(store.update("s-a", Some("Renamed"), &Map::new(), &bad, Timestamp(4)), Err(SessionError::Invalid(_))));
        let kept = store.get("s-a").unwrap();
        assert_eq!((kept.name.as_str(), kept.tags.clone(), kept.updated_at), ("Alpha", vec!["Bug".to_string()], Timestamp(3)));
    }

    fn database_before(before: usize, seed: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..before] {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", before as u32).unwrap();
        conn.execute_batch(seed).unwrap();
        (dir, path)
    }

    fn refuses(path: &std::path::Path, sql: &str) -> bool {
        Connection::open(path).unwrap().execute(sql, []).is_err()
    }

    #[test]
    fn a_version_three_database_upgrades_with_no_tags() {
        let (_dir, path) = database_before(3, "INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at) VALUES ('s-old', 'Old', 'old', '/w', 'active', 1, 1)");
        let mut store = SessionStore::open(&path).unwrap();
        assert!(store.get("s-old").unwrap().tags.is_empty());
        let mut old = store.get("s-old").unwrap();
        old.tags = vec!["x".into()];
        store.save(&old).unwrap();
        assert_eq!(store.get("s-old").unwrap().tags, ["x"]);
    }

    #[test]
    fn a_version_seven_database_upgrades_with_code_sessions() {
        let (_dir, path) = database_before(7, "INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at) VALUES ('s-old', 'Old', 'old', '/w', 'active', 1, 1)");
        let mut store = SessionStore::open(&path).unwrap();
        let old = store.get("s-old").unwrap();
        assert_eq!((old.kind, old.workspace.clone(), old.token_hash.clone()), (Kind::Code, None, None));
        let mut chat = session("s-chat", "Chat", State::Active, 2);
        chat.kind = Kind::Chat;
        chat.workspace = Some("homelab".into());
        chat.token_hash = Some("abc".into());
        store.save(&chat).unwrap();
        assert_eq!(store.get("s-chat").unwrap(), chat);
    }

    fn keys(store: &SessionStore) -> Vec<(String, PinKind, String)> {
        store.pins().unwrap().into_iter().map(|p| (p.machine, p.kind, p.target)).collect()
    }

    fn key(machine: &str, kind: PinKind, target: &str) -> (String, PinKind, String) {
        (machine.into(), kind, target.into())
    }

    #[test]
    fn pins_keep_their_order_and_a_move_renumbers() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let (t1, t2, s1, b7) = (("local", PinKind::Terminal, "t1"), ("local", PinKind::Terminal, "t2"), ("local", PinKind::Session, "s-1"), ("box", PinKind::Terminal, "t7"));
        for (at, k) in [t1, t2, s1].into_iter().enumerate() {
            assert!(store.pin(k, None, Timestamp(at as i64 + 1)).unwrap());
        }
        assert!(!store.pin(t1, None, Timestamp(9)).unwrap(), "a repeat changes nothing");
        assert!(!store.pin(t1, Some(s1), Timestamp(9)).unwrap(), "a repeat does not move the pin");
        assert!(store.pin(b7, Some(t2), Timestamp(4)).unwrap());
        assert_eq!(keys(&store), [key("local", PinKind::Terminal, "t1"), key("box", PinKind::Terminal, "t7"), key("local", PinKind::Terminal, "t2"), key("local", PinKind::Session, "s-1")]);
        assert_eq!(store.pins().unwrap()[0].pinned_at, Timestamp(1), "a pin keeps its time");

        assert!(store.move_pin(s1, Some(t1)).unwrap());
        assert_eq!(keys(&store)[0], key("local", PinKind::Session, "s-1"));
        assert!(!store.move_pin(s1, Some(t1)).unwrap(), "already there");
        assert!(store.move_pin(s1, None).unwrap());
        assert_eq!(keys(&store)[3], key("local", PinKind::Session, "s-1"));
        assert!(!store.move_pin(s1, None).unwrap(), "already last");
        assert!(matches!(store.move_pin(("local", PinKind::Session, "s-9"), None), Err(SessionError::NotFound(_))));
        assert!(matches!(store.move_pin(s1, Some(("local", PinKind::Session, "s-9"))), Err(SessionError::NotFound(_))));
        assert!(matches!(store.pin(("local", PinKind::Session, "s-2"), Some(("local", PinKind::Session, "s-9")), Timestamp(5)), Err(SessionError::NotFound(_))));
        assert_eq!(keys(&store).len(), 4, "a refused add leaves the list alone");

        assert!(store.unpin(t2).unwrap());
        assert!(!store.unpin(t2).unwrap());
        let positions: Vec<i64> = store.conn.prepare("SELECT position FROM pins ORDER BY position").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(positions, [0, 1, 2], "positions stay 0..n");
    }

    #[test]
    fn the_pin_migration_keeps_terminal_pins_in_age_order_and_pins_in_code_chats_after_them() {
        let (_dir, path) = database_before(
            9,
            "INSERT INTO pins (machine, terminal, pinned_at) VALUES ('local', 't2', 20), ('box', 't7', 10), ('local', 't1', 20);
                 INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at, kind, in_code, machine) VALUES
                   ('s-late', 'Late', 'late', '/w/1', 'active', 50, 50, 'chat', 1, 'local'),
                   ('s-early', 'Early', 'early', '/w/2', 'active', 30, 30, 'chat', 1, 'local'),
                   ('s-hidden', 'Hidden', 'hidden', '/w/3', 'active', 31, 31, 'chat', 0, 'local'),
                   ('s-remote', 'Remote', 'remote', '/w/4', 'active', 32, 32, 'chat', 1, 'box'),
                   ('s-code', 'Code', 'code', '/w/5', 'active', 33, 33, 'code', 1, 'local');",
        );
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(
            keys(&store),
            [
                key("box", PinKind::Terminal, "t7"),
                key("local", PinKind::Terminal, "t1"),
                key("local", PinKind::Terminal, "t2"),
                key("local", PinKind::Session, "s-early"),
                key("local", PinKind::Session, "s-late"),
            ]
        );
        let version: u32 = store.conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
    }

    #[test]
    fn the_tag_migration_moves_session_tags_into_item_tags_in_order() {
        let before = 10;
        let (_dir, path) = database_before(
            before,
            r#"INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at, machine, tags) VALUES
                   ('s-a', 'A', 'a', '/w/1', 'active', 1, 1, 'local', '["Bug","ui"]'),
                   ('s-b', 'B', 'b', '/w/2', 'stopped', 2, 2, 'local', '[]');"#,
        );
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.get("s-a").unwrap().tags, ["Bug", "ui"]);
        assert!(store.get("s-b").unwrap().tags.is_empty());
        assert_eq!(store.item_tags(("local", ItemKind::Session, "s-a")).unwrap(), ["Bug", "ui"]);
    }

    #[test]
    fn item_tags_edit_set_and_count_across_kinds() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = new_session("s-a".into(), "A".into(), "/w".into(), String::new(), false, Map::new(), Timestamp(1));
        a.tags = vec!["Hackathon".into()];
        store.save(&a).unwrap();
        let t7 = ("local", ItemKind::Terminal, "t7");
        let changes = TagChanges { add: vec!["hackathon".into(), "docker".into()], remove: vec![] };
        assert_eq!(store.edit_item_tags(t7, &changes).unwrap(), ["hackathon", "docker"]);
        assert!(store.edit_item_tags(t7, &TagChanges { add: vec!["a,b".into()], remove: vec![] }).is_err());
        assert_eq!(store.item_tags(t7).unwrap(), ["hackathon", "docker"], "a refused edit changes nothing");
        assert_eq!(store.set_item_tags(("local", ItemKind::Session, "s-a"), &["ui".into(), "UI".into()]).unwrap(), ["ui"]);
        assert_eq!(store.get("s-a").unwrap().tags, ["ui"], "the session record reads the table");
        store.edit_item_tags(("local", ItemKind::Session, "s-a"), &TagChanges { add: vec!["HACKATHON".into()], remove: vec![] }).unwrap();
        let counts = store.tag_counts().unwrap();
        let hack = counts.iter().find(|c| c.tag.eq_ignore_ascii_case("hackathon")).unwrap();
        assert_eq!((hack.sessions, hack.terminals), (1, 1));
        store.delete("s-a").unwrap();
        assert!(store.item_tags(("local", ItemKind::Session, "s-a")).unwrap().is_empty(), "a deleted session takes its tags");
        assert_eq!(store.tagged(ItemKind::Terminal).unwrap(), [("local".to_string(), "t7".to_string(), vec!["hackathon".to_string(), "docker".to_string()])]);
        let live: std::collections::BTreeSet<String> = ["t1".to_string()].into();
        assert_eq!(store.retain_terminal_tags("local", &live).unwrap(), ["t7"]);
        assert!(store.tagged(ItemKind::Terminal).unwrap().is_empty(), "an ended terminal's tags go");
    }

    #[test]
    fn tags_move_to_a_new_target_merge_with_its_own_and_a_second_move_changes_nothing() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.set_item_tags(("local", ItemKind::Folder, "work/PRs"), &["Work".into(), "ui".into()]).unwrap();
        store.set_item_tags(("local", ItemKind::Folder, "home/PRs"), &["work".into(), "home".into()]).unwrap();
        let moves = [("work/PRs".to_owned(), "fo-1".to_owned()), ("home/PRs".to_owned(), "fo-1".to_owned()), ("none/x".to_owned(), "fo-2".to_owned())];
        assert_eq!(store.move_item_tags("local", ItemKind::Folder, &moves).unwrap(), 2);
        assert_eq!(store.item_tags(("local", ItemKind::Folder, "fo-1")).unwrap(), ["Work", "ui", "home"]);
        assert!(store.item_tags(("local", ItemKind::Folder, "work/PRs")).unwrap().is_empty());
        assert_eq!(store.move_item_tags("local", ItemKind::Folder, &moves).unwrap(), 0);
    }

    #[test]
    fn the_source_item_migration_keeps_old_sessions_without_one() {
        let before = migration_index("ADD COLUMN source_item");
        let (_dir, path) =
            database_before(before, "INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at, machine) VALUES ('s-old', 'Old', 'old', '/w', 'active', 1, 1, 'local');");
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(store.get("s-old").unwrap().source_item, None);
        let mut made = new_session("s-new".into(), "New".into(), "/w2".into(), String::new(), false, Map::new(), Timestamp(2));
        made.source_item = Some("box/i-1a2b3c4d".into());
        store.save(&made).unwrap();
        assert_eq!(store.get("s-new").unwrap().source_item.as_deref(), Some("box/i-1a2b3c4d"));
    }

    #[test]
    fn the_repo_tag_migration_keeps_old_tags_and_accepts_the_repo_kind() {
        let before = migration_index("'workflow','repo')");
        let (_dir, path) =
            database_before(before, "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'workflow', 'wf-1', 'work', 0), ('local', 'session', 's-1', 'ui', 0);");
        assert!(refuses(&path, "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'repo', 'o/r', 'x', 0)"), "the old table refuses the repo kind");
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(store.item_tags(("local", ItemKind::Workflow, "wf-1")).unwrap(), ["work"]);
        let repo = ("local", ItemKind::Repo, "acme/app");
        store.edit_item_tags(repo, &TagChanges { add: vec!["work".into(), "Infra".into()], remove: vec![] }).unwrap();
        assert_eq!(store.tagged(ItemKind::Repo).unwrap(), [("local".to_string(), "acme/app".to_string(), vec!["work".to_string(), "Infra".to_string()])]);
        let work = store.tag_counts().unwrap().into_iter().find(|c| c.tag == "work").unwrap();
        assert_eq!((work.repos, work.workflows), (1, 1));
    }

    #[test]
    fn the_workflow_tag_migration_keeps_old_tags_and_accepts_the_workflow_kind() {
        let before = migration_index("'inbox','folder','workflow')");
        let (_dir, path) = database_before(
            before,
            "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'inbox', 'w/mine', 'docker', 0), ('local', 'inbox', 'w/mine', 'ci', 1), ('box', 'folder', 'fo-1', 'ui', 0);",
        );
        assert!(refuses(&path, "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'workflow', 'wf-1', 'x', 0)"), "the old table refuses the workflow kind");
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(store.item_tags(("local", ItemKind::Inbox, "w/mine")).unwrap(), ["docker", "ci"], "old rows keep their order");
        assert_eq!(store.item_tags(("box", ItemKind::Folder, "fo-1")).unwrap(), ["ui"]);
        let workflow = ("local", ItemKind::Workflow, "wf-1");
        store.edit_item_tags(workflow, &TagChanges { add: vec!["Work".into(), "ui".into()], remove: vec![] }).unwrap();
        assert_eq!(store.item_tags(workflow).unwrap(), ["Work", "ui"]);
        store.set_item_tags(workflow, &["Work".into()]).unwrap();
        let counts = store.tag_counts().unwrap();
        let work = counts.iter().find(|c| c.tag == "Work").unwrap();
        assert_eq!((work.workflows, work.inboxes), (1, 0));
        assert_eq!(store.tagged(ItemKind::Workflow).unwrap(), [("local".to_string(), "wf-1".to_string(), vec!["Work".to_string()])]);
    }

    #[test]
    fn the_inbox_tag_migration_keeps_old_tags_and_accepts_inbox_and_folder_kinds() {
        let before = migration_index("'session','terminal','inbox','folder')");
        let (_dir, path) = database_before(
            before,
            "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'terminal', 't7', 'docker', 0), ('local', 'terminal', 't7', 'ci', 1), ('box', 'session', 's-a', 'ui', 0);",
        );
        assert!(refuses(&path, "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'inbox', 'w/mine', 'x', 0)"), "the old table refuses the new kinds");
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(store.item_tags(("local", ItemKind::Terminal, "t7")).unwrap(), ["docker", "ci"], "old rows keep their order");
        assert_eq!(store.item_tags(("box", ItemKind::Session, "s-a")).unwrap(), ["ui"]);
        let inbox = ("local", ItemKind::Inbox, "work/mine");
        let folder = ("local", ItemKind::Folder, "work/Pull requests");
        store.edit_item_tags(inbox, &TagChanges { add: vec!["Work".into(), "ui".into()], remove: vec![] }).unwrap();
        store.set_item_tags(folder, &["work".into()]).unwrap();
        assert_eq!(store.item_tags(inbox).unwrap(), ["Work", "ui"]);
        assert_eq!(store.tagged(ItemKind::Folder).unwrap(), [("local".to_string(), "work/Pull requests".to_string(), vec!["work".to_string()])]);
        let counts = store.tag_counts().unwrap();
        let work = counts.iter().find(|c| c.tag.eq_ignore_ascii_case("work")).unwrap();
        assert_eq!((work.inboxes, work.folders, work.sessions, work.terminals), (1, 1, 0, 0));
        let ui = counts.iter().find(|c| c.tag == "ui").unwrap();
        assert_eq!((ui.sessions, ui.inboxes), (1, 1));
    }

    #[test]
    fn the_workspace_tag_migration_keeps_old_tags_and_accepts_workspaces_and_schedules() {
        let before = migration_index("'repo','workspace',");
        let (_dir, path) =
            database_before(before, "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'workflow', 'wf-1', 'ci', 0), ('local', 'inbox', 'w/mine', 'docker', 0);");
        assert!(refuses(&path, "INSERT INTO item_tags (machine, kind, target, tag, position) VALUES ('local', 'workspace', 'home', 'x', 0)"), "the old table refuses the workspace kind");
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(store.item_tags(("local", ItemKind::Workflow, "wf-1")).unwrap(), ["ci"], "old rows stay");
        let workspace = ("local", ItemKind::Workspace, "/srv/gtm");
        let schedule = ("local", ItemKind::Schedule, "home#daily");
        store.edit_item_tags(workspace, &TagChanges { add: vec!["project/demo".into()], remove: vec![] }).unwrap();
        store.set_item_tags(schedule, &["project/demo".into(), "ci".into()]).unwrap();
        assert_eq!(store.item_tags(schedule).unwrap(), ["project/demo", "ci"]);
        assert_eq!(store.tagged(ItemKind::Workspace).unwrap(), [("local".to_string(), "/srv/gtm".to_string(), vec!["project/demo".to_string()])]);
        let counts = store.tag_counts().unwrap();
        let demo = counts.iter().find(|c| c.tag == "project/demo").unwrap();
        assert_eq!((demo.workspaces, demo.schedules), (1, 1));
    }

    #[test]
    fn a_schedule_state_round_trips_and_retain_forgets_the_rest_of_one_workspace() {
        let mut store = SessionStore::open_in_memory().unwrap();
        assert_eq!(store.schedule_state("local", "home", "daily").unwrap(), None);
        let mut daily = ScheduleState::new("local", "home", "daily", 100);
        daily.last_at = Some(Timestamp(5));
        daily.last_status = Some("started".into());
        daily.last_session = Some("s-a".into());
        store.save_schedule_state(&daily).unwrap();
        let weekly = ScheduleState::new("local", "home", "weekly", 200);
        let other = ScheduleState::new("local", "gtm", "daily", 300);
        let remote = ScheduleState::new("box", "home", "daily", 400);
        for state in [&weekly, &other, &remote] {
            store.save_schedule_state(state).unwrap();
        }
        assert_eq!(store.schedule_state("local", "home", "daily").unwrap(), Some(daily.clone()));
        assert_eq!(store.schedule_states("local").unwrap().len(), 3, "another machine's row is not listed");

        store.retain_schedule_states("local", "home", &["daily".to_owned()]).unwrap();
        assert_eq!(store.schedule_state("local", "home", "weekly").unwrap(), None);
        assert_eq!(store.schedule_state("local", "home", "daily").unwrap(), Some(daily));
        assert!(store.schedule_state("local", "gtm", "daily").unwrap().is_some() && store.schedule_state("box", "home", "daily").unwrap().is_some());
        store.retain_schedule_states("local", "home", &[]).unwrap();
        assert_eq!(store.schedule_states("local").unwrap().len(), 1);
    }

    fn chat(id: &str, workspace: &str, path: &str) -> Session {
        let mut s = session(id, id, State::Active, 1);
        s.kind = Kind::Chat;
        s.workspace = Some(workspace.into());
        s.path = path.into();
        s
    }

    fn tags_of(store: &SessionStore, kind: ItemKind) -> Vec<String> {
        store.tagged(kind).unwrap().into_iter().map(|(machine, target, _)| format!("{machine}:{target}")).collect()
    }

    #[test]
    fn renaming_a_workspace_moves_its_chats_schedule_state_and_tags_and_nothing_else() {
        let mut store = SessionStore::open_in_memory().unwrap();
        for s in [chat("s-a", "home", "/w/home"), chat("s-b", "homes", "/w/homes")] {
            store.save(&s).unwrap();
        }
        for state in [ScheduleState::new("local", "home", "daily", 1), ScheduleState::new("local", "homes", "daily", 1), ScheduleState::new("box", "home", "daily", 1)] {
            store.save_schedule_state(&state).unwrap();
        }
        let tag = TagChanges { add: vec!["x".into()], remove: vec![] };
        for key in [
            ("local", ItemKind::Workspace, "home"),
            ("local", ItemKind::Schedule, "home#daily"),
            ("local", ItemKind::Schedule, "homes#daily"),
            ("box", ItemKind::Workspace, "home"),
            ("local", ItemKind::Drive, "workspaces/home"),
            ("local", ItemKind::Drive, "workspaces/home/plans/a.md"),
            ("local", ItemKind::Drive, "workspaces/homes/b.md"),
        ] {
            store.edit_item_tags(key, &tag).unwrap();
        }

        assert_eq!(store.rename_workspace("local", ("home", "/w/home"), ("lab", "/w/lab")).unwrap(), 6);
        let moved = store.get("s-a").unwrap();
        assert_eq!((moved.workspace.as_deref(), moved.path.as_str()), (Some("lab"), "/w/lab"));
        assert_eq!(store.get("s-b").unwrap().workspace.as_deref(), Some("homes"), "a workspace whose key only starts the same stays");
        let states: Vec<(String, String)> = store.schedule_states("local").unwrap().into_iter().map(|s| (s.workspace, s.schedule_id)).collect();
        assert_eq!(states, [("homes".into(), "daily".into()), ("lab".into(), "daily".into())]);
        assert!(store.schedule_state("box", "home", "daily").unwrap().is_some(), "another machine's state stays");
        assert_eq!(tags_of(&store, ItemKind::Workspace), ["box:home", "local:lab"]);
        assert_eq!(tags_of(&store, ItemKind::Schedule), ["local:homes#daily", "local:lab#daily"]);
        assert_eq!(tags_of(&store, ItemKind::Drive), ["local:workspaces/homes/b.md", "local:workspaces/lab", "local:workspaces/lab/plans/a.md"]);

        assert!(matches!(store.rename_workspace("local", ("lab", "/w/lab"), ("homes", "/w/homes")), Err(SessionError::Conflict(_))), "a target with state is refused");
        assert_eq!(store.get("s-a").unwrap().workspace.as_deref(), Some("lab"), "a refused rename changes nothing");
        assert_eq!(store.rename_workspace("local", ("lab", "/w/lab"), ("lab", "/w/lab")).unwrap(), 0);
    }

    #[test]
    fn renaming_a_workflow_moves_its_tags_and_its_start_sessions_node_prop() {
        const PROP: &str = "ktrlr.workflow";
        let mut store = SessionStore::open_in_memory().unwrap();
        let started = |id: &str, node: &str| {
            let mut s = session(id, id, State::Active, 1);
            s.props.insert(PROP.into(), Value::String(node.into()));
            s.props.insert("other".into(), Value::String("ci/triage".into()));
            s
        };
        for s in [started("s-a", "ci/triage"), started("s-b", "cio/triage"), session("s-c", "c", State::Active, 1)] {
            store.save(&s).unwrap();
        }
        let tag = TagChanges { add: vec!["x".into()], remove: vec![] };
        for key in [("local", ItemKind::Workflow, "ci"), ("local", ItemKind::Workflow, "cio")] {
            store.edit_item_tags(key, &tag).unwrap();
        }

        assert_eq!(store.rename_workflow("local", "ci", "builds", PROP).unwrap(), 2);
        let moved = store.get("s-a").unwrap();
        assert_eq!((moved.props[PROP].as_str(), moved.props["other"].as_str()), (Some("builds/triage"), Some("ci/triage")), "only the node prop changes");
        assert_eq!(store.get("s-b").unwrap().props[PROP], "cio/triage", "a workflow whose id only starts the same stays");
        assert!(store.get("s-c").unwrap().props.is_empty());
        assert_eq!(tags_of(&store, ItemKind::Workflow), ["local:builds", "local:cio"]);

        assert!(matches!(store.rename_workflow("local", "builds", "cio", PROP), Err(SessionError::Conflict(_))), "a target with state is refused");
        assert_eq!(store.rename_workflow("local", "builds", "builds", PROP).unwrap(), 0);
    }

    #[test]
    fn new_uuid_is_a_version_four_uuid() {
        let id = new_uuid();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(parts[2].starts_with('4') && matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'), "{id}");
        assert_ne!(id, new_uuid());
    }

    #[test]
    fn the_token_hash_stays_out_of_json() {
        let mut s = session("s-a", "a", State::Active, 1);
        s.token_hash = Some("secret".into());
        let value = serde_json::to_value(&s).unwrap();
        assert!(value.get("token_hash").is_none());
        assert_eq!(value["kind"], "code");
    }

    /// A session as the daemon stored it before agent rows: the agent lives in `launch`, `agent_session_id` and props.
    struct Legacy<'a> {
        id: &'a str,
        kind: &'a str,
        state: &'a str,
        launch: &'a str,
        agent_session_id: Option<&'a str>,
        props: &'a str,
    }

    fn legacy_database(sessions: &[Legacy<'_>]) -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, path) = database_before(migration_index("CREATE TABLE session_agents"), "");
        let conn = Connection::open(&path).unwrap();
        for s in sessions {
            conn.execute(
                "INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at, machine, kind, launch, agent_session_id, props) VALUES (?1, ?1, ?1, '/w', ?2, 1, 5, 'local', ?3, ?4, ?5, ?6)",
                params![s.id, s.state, s.kind, s.launch, s.agent_session_id, s.props],
            )
            .unwrap();
        }
        (dir, path)
    }

    fn identity(driver: &str, adapter: Option<&str>) -> Option<Identity> {
        Some(Identity { driver: driver.into(), adapter: adapter.map(str::to_owned), variant: None, wrapper: None })
    }

    fn rows(store: &SessionStore, session: &str) -> Vec<(String, String, Option<String>, String, AgentState)> {
        store.agents(session).unwrap().into_iter().map(|a| (a.name, a.command, a.conversation, a.view, a.state)).collect()
    }

    #[test]
    fn the_agent_migration_makes_a_code_sessions_agent_one_row() {
        let (_dir, path) = legacy_database(&[Legacy {
            id: "s-code",
            kind: "code",
            state: "active",
            launch: r#"{"agent":"claude --model opus","identity":{"driver":"claude"},"terminals":["shell"]}"#,
            agent_session_id: Some("c-1"),
            props: r#"{"ktrlr.mode":"plan","ktrlr.view":"terminal","other":1}"#,
        }]);
        let store = SessionStore::open(&path).unwrap();
        let agents = store.agents("s-code").unwrap();
        assert_eq!(agents.len(), 1);
        let main = &agents[0];
        assert_eq!((main.name.as_str(), main.command.as_str(), main.conversation.as_deref(), main.view.as_str()), ("claude", "claude --model opus", Some("c-1"), "terminal"));
        assert_eq!(
            (main.identity.clone(), main.mode.as_deref(), main.model.clone(), main.state, main.created_at, main.active_at),
            (identity("claude", None), Some("plan"), None, AgentState::Running, Timestamp(1), Timestamp(5))
        );
        let props = store.get("s-code").unwrap().props;
        assert_eq!((props.contains_key("ktrlr.mode"), props.contains_key("ktrlr.view"), props.get("other")), (false, false, Some(&serde_json::json!(1))), "the agent props go and the rest stay");
    }

    #[test]
    fn the_agent_migration_splits_a_chat_with_a_conversation_view_agent_and_an_extra() {
        let (_dir, path) = legacy_database(&[Legacy {
            id: "s-chat",
            kind: "chat",
            state: "active",
            launch: r#"{"agent":null,"identity":{"driver":"claude"},"terminals":[]}"#,
            agent_session_id: Some("c-main"),
            props: r#"{"ktrlr.view":"conversation","ktrlr.model":"opus","ktrlr.effort":"high","ktrlr.agent_command":"claude --x","ktrlr.agent_driver":"claude","ktrlr.agent_wrapper":"jail",
                "conversations":{"pi":{"view":"conversation","agent_session_id":"c-pi","command":"pi","driver":"pi","adapter":"pi","mode":"plan"},"pi-2":{"agent_session_id":"c-pi2"},"bad":3}}"#,
        }]);
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(
            rows(&store, "s-chat"),
            [
                ("claude".into(), "claude --x".into(), Some("c-main".into()), "conversation".into(), AgentState::Running),
                ("pi".into(), "pi".into(), Some("c-pi".into()), "conversation".into(), AgentState::Running),
                ("pi-2".into(), "".into(), Some("c-pi2".into()), "terminal".into(), AgentState::Running),
            ]
        );
        let agents = store.agents("s-chat").unwrap();
        assert_eq!((agents[0].model.as_deref(), agents[0].effort.as_deref(), agents[0].mode.clone()), (Some("opus"), Some("high"), None));
        assert_eq!(agents[0].identity, Some(Identity { driver: "claude".into(), adapter: None, variant: None, wrapper: Some("jail".into()) }));
        assert_eq!((agents[1].identity.clone(), agents[1].mode.as_deref(), agents[2].identity.clone()), (identity("pi", Some("pi")), Some("plan"), None));
        assert!(agents[0].created_at < agents[1].created_at, "the main agent is the oldest");
    }

    #[test]
    fn the_agent_migration_names_a_promoted_chats_agent_after_its_terminal() {
        let (_dir, path) = legacy_database(&[Legacy {
            id: "s-promoted",
            kind: "chat",
            state: "stopped",
            launch: r#"{"agent":null,"identity":{"driver":"claude"},"terminals":[]}"#,
            agent_session_id: Some("c-pi"),
            props: r#"{"ktrlr.main_promoted":"pi","ktrlr.agent_command":"pi","ktrlr.agent_driver":"pi","ktrlr.agent_adapter":"pi"}"#,
        }]);
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(rows(&store, "s-promoted"), [("pi".into(), "pi".into(), Some("c-pi".into()), "terminal".into(), AgentState::Stopped)]);
        assert_eq!(store.agents("s-promoted").unwrap()[0].identity, identity("pi", Some("pi")));
    }

    #[test]
    fn the_agent_migration_gives_a_session_started_without_an_agent_no_row() {
        let (_dir, path) = legacy_database(&[
            Legacy { id: "s-plain", kind: "code", state: "active", launch: r#"{"agent":null,"terminals":["shell"]}"#, agent_session_id: None, props: "{}" },
            Legacy {
                id: "s-shells",
                kind: "code",
                state: "active",
                launch: r#"{"agent":null,"terminals":["shell"]}"#,
                agent_session_id: None,
                props: r#"{"conversations":{"pi":{"view":"conversation"}}}"#,
            },
        ]);
        let store = SessionStore::open(&path).unwrap();
        assert!(store.agents("s-plain").unwrap().is_empty());
        assert_eq!(rows(&store, "s-shells").len(), 1, "an extra opened in a plain session is still an agent");
    }

    #[test]
    fn the_props_migration_removes_every_legacy_agent_prop_and_leaves_the_rest_and_the_rows() {
        let props = r#"{"ktrlr.view":"conversation","ktrlr.mode":"plan","ktrlr.model":"m","ktrlr.effort":"high","ktrlr.agent_command":"pi","ktrlr.agent_driver":"pi","ktrlr.agent_adapter":"pi",
            "ktrlr.agent_variant":"v","ktrlr.agent_wrapper":"w","ktrlr.main_promoted":"pi","ktrlr.agent_session_owner":"pi","ktrlr.agent_sessions":{"pi":"p"},
            "conversations":{"pi-2":{"view":"conversation"}},"ktrlr.note":"kept","ktrlr.tab":{"a":1},"mine":[1]}"#;
        let (_dir, path) = database_before(migration_index("json_remove(props"), "");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at, machine, kind, launch, props) VALUES ('s-a', 'a', 'a', '/w', 'active', 1, 5, 'local', 'code', '{\"agent\":\"pi\",\"terminals\":[]}', ?1)",
                params![props],
            )
            .unwrap();
            conn.execute("INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at, machine, kind, launch, props) VALUES ('s-b', 'b', 'b', '/w', 'stopped', 1, 5, 'local', 'code', '{\"terminals\":[]}', '{}')", []).unwrap();
            conn.execute(
                "INSERT INTO session_agents (session, name, command, identity, conversation, view, state, created_at, active_at) VALUES ('s-a', 'pi', 'pi', NULL, 'p', 'conversation', 'running', 1, 5)",
                [],
            )
            .unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        let a = store.get("s-a").unwrap();
        assert_eq!(a.props.keys().map(String::as_str).collect::<Vec<_>>(), ["ktrlr.note", "ktrlr.tab", "mine"]);
        assert_eq!(a.props["ktrlr.tab"], serde_json::json!({"a": 1}));
        assert!(store.get("s-b").unwrap().props.is_empty());
        assert_eq!(rows(&store, "s-a"), [("pi".into(), "pi".into(), Some("p".into()), "conversation".into(), AgentState::Running)], "the rows are not touched");
    }

    #[test]
    fn the_launch_migration_drops_the_oldest_agents_columns_and_keeps_the_rest_of_the_launch() {
        let (_dir, path) = database_before(migration_index("json_remove(launch"), "");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, name, slug, path, state, created_at, updated_at, machine, kind, launch, agent_session_id, props) VALUES ('s-a', 'a', 'a', '/w', 'active', 1, 5, 'local', 'code', ?1, 'c-1', '{}')",
                params![r#"{"agent":"claude","identity":{"driver":"claude"},"terminals":["shell","api"],"commands":{"api":"task run"},"branch":"fix"}"#],
            )
            .unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        let launch = store.get("s-a").unwrap().launch;
        assert_eq!((launch.terminals, launch.commands.get("api").map(String::as_str), launch.branch.as_deref()), (vec!["shell".to_owned(), "api".to_owned()], Some("task run"), Some("fix")));
        let kept: String = Connection::open(&path).unwrap().query_row("SELECT launch FROM sessions WHERE id = 's-a'", [], |row| row.get(0)).unwrap();
        assert!(!kept.contains("agent") && !kept.contains("identity"), "{kept}");
        assert!(Connection::open(&path).unwrap().prepare("SELECT agent_session_id FROM sessions").is_err(), "the column is gone");
    }

    fn agent_row(session: &str, name: &str, state: AgentState, created: i64) -> AgentRecord {
        AgentRecord {
            session: session.into(),
            name: name.into(),
            command: name.into(),
            identity: None,
            conversation: None,
            view: "terminal".into(),
            mode: None,
            model: None,
            effort: None,
            state,
            created_at: Timestamp(created),
            active_at: Timestamp(created),
        }
    }

    #[test]
    fn saving_a_session_writes_no_agent_rows_and_deleting_or_replacing_it_removes_them() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut a = session("s-a", "a", State::Active, 2);
        a.props.insert("conversations".into(), serde_json::json!({"pi": {}}));
        store.save(&a).unwrap();
        assert!(store.agents("s-a").unwrap().is_empty(), "the rows are the only record of the agents; a save does not derive them");
        store.upsert_agent(&agent_row("s-a", "claude", AgentState::Running, 2)).unwrap();
        store.conn.execute("UPDATE session_agents SET token_hash = 'h'", []).unwrap();
        store.save(&session("s-a", "a", State::Stopped, 3)).unwrap();
        let kept: (String, Option<String>) = store.conn.query_row("SELECT state, token_hash FROM session_agents", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(kept, ("running".to_owned(), Some("h".to_owned())), "a save leaves the rows and their tokens alone");

        store.upsert_agent(&agent_row("s-a", "claude", AgentState::Running, 2)).unwrap();
        store.replace("s-a", &session("s-b", "b", State::Active, 4)).unwrap();
        assert!(store.agents("s-a").unwrap().is_empty());
        store.upsert_agent(&agent_row("s-b", "claude", AgentState::Running, 4)).unwrap();
        store.delete("s-b").unwrap();
        assert!(store.agents("s-b").unwrap().is_empty());
    }

    #[test]
    fn an_agent_token_is_set_and_cleared_per_row_and_a_row_that_does_not_exist_has_none() {
        let mut store = SessionStore::open_in_memory().unwrap();
        store.save(&session("s-a", "a", State::Active, 1)).unwrap();
        for name in ["claude", "pi"] {
            store.upsert_agent(&agent_row("s-a", name, AgentState::Running, 2)).unwrap();
            store.set_agent_token("s-a", name, &format!("h-{name}"), Timestamp(3)).unwrap();
        }
        assert!(matches!(store.set_agent_token("s-a", "codex", "h-codex", Timestamp(4)), Err(SessionError::NotFound(_))));
        assert_eq!(store.agents("s-a").unwrap().len(), 2, "a token makes no row");
        assert_eq!(store.agent_tokens("s-a").unwrap(), [("claude".to_owned(), "h-claude".to_owned()), ("pi".to_owned(), "h-pi".to_owned())]);

        store.set_agent_token("s-a", "claude", "h-new", Timestamp(6)).unwrap();
        assert_eq!(store.agent_tokens("s-a").unwrap()[0], ("claude".to_owned(), "h-new".to_owned()), "a new start replaces the token");
        store.clear_agent_token("s-a", "claude").unwrap();
        assert_eq!(store.agent_tokens("s-a").unwrap(), [("pi".to_owned(), "h-pi".to_owned())], "one agent ending drops only its own token");
        store.clear_agent_tokens("s-a").unwrap();
        assert!(store.agent_tokens("s-a").unwrap().is_empty());
        assert_eq!(store.agents("s-a").unwrap().len(), 2, "the rows stay");
        store.delete_agent("s-a", "pi").unwrap();
        assert_eq!(store.agents("s-a").unwrap().iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["claude"]);
    }

    #[test]
    fn an_agent_is_read_written_and_set_by_name() {
        let mut store = SessionStore::open_in_memory().unwrap();
        let mut agent = AgentRecord {
            session: "s-a".into(),
            name: "pi".into(),
            command: "pi".into(),
            identity: identity("pi", None),
            conversation: Some("c".into()),
            view: "conversation".into(),
            mode: None,
            model: Some("m".into()),
            effort: None,
            state: AgentState::Running,
            created_at: Timestamp(1),
            active_at: Timestamp(1),
        };
        store.upsert_agent(&agent).unwrap();
        assert_eq!(store.agent("s-a", "pi").unwrap(), agent);
        agent.conversation = None;
        agent.created_at = Timestamp(9);
        store.upsert_agent(&agent).unwrap();
        let kept = store.agent("s-a", "pi").unwrap();
        assert_eq!((kept.conversation, kept.created_at), (None, Timestamp(1)));
        store.set_agent_state("s-a", "pi", AgentState::Closed, Timestamp(7)).unwrap();
        let closed = store.agent("s-a", "pi").unwrap();
        assert_eq!((closed.state, closed.active_at), (AgentState::Closed, Timestamp(7)));
        assert!(matches!(store.set_agent_state("s-a", "nope", AgentState::Closed, Timestamp(8)), Err(SessionError::NotFound(_))));
        assert!(matches!(store.agent("s-a", "nope"), Err(SessionError::NotFound(_))));
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("sessions", super::MIGRATIONS);
    }
}
