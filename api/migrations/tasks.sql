-- ktrlr migration 1

CREATE TABLE task_items (
  id TEXT PRIMARY KEY, repo TEXT NOT NULL DEFAULT '', epic_id TEXT NOT NULL DEFAULT '',
  parent_id TEXT NOT NULL DEFAULT '', session_id TEXT NOT NULL DEFAULT '',
  title TEXT NOT NULL, desc TEXT NOT NULL DEFAULT '',
  type TEXT NOT NULL DEFAULT 'task' CHECK (type IN ('epic','task')),
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','in_progress','done','cancelled')),
  depth INTEGER NOT NULL DEFAULT 0, tags TEXT NOT NULL DEFAULT '[]', props TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX task_items_repo    ON task_items(repo)       WHERE repo != '';
CREATE INDEX task_items_epic    ON task_items(epic_id)    WHERE epic_id != '';
CREATE INDEX task_items_parent  ON task_items(parent_id)  WHERE parent_id != '';
CREATE INDEX task_items_session ON task_items(session_id) WHERE session_id != '';
CREATE INDEX task_items_status  ON task_items(status);
CREATE TABLE task_comments (
  id TEXT PRIMARY KEY, item_id TEXT NOT NULL REFERENCES task_items(id) ON DELETE CASCADE,
  message TEXT NOT NULL, props TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL);
CREATE INDEX task_comments_item ON task_comments(item_id);
CREATE TABLE task_blockers (
  blocker_id TEXT NOT NULL REFERENCES task_items(id) ON DELETE CASCADE,
  blocked_id TEXT NOT NULL REFERENCES task_items(id) ON DELETE CASCADE,
  PRIMARY KEY (blocker_id, blocked_id));
CREATE INDEX task_blockers_blocked ON task_blockers(blocked_id);

-- ktrlr migration 2
ALTER TABLE task_items ADD COLUMN machine TEXT NOT NULL DEFAULT 'local';
-- ktrlr migration 3
ALTER TABLE task_items ADD COLUMN archived_at INTEGER NOT NULL DEFAULT 0;
-- ktrlr migration 4

CREATE TABLE task_groups (
  machine TEXT NOT NULL DEFAULT 'local', namespace TEXT NOT NULL, entries TEXT NOT NULL,
  updated_at INTEGER NOT NULL, PRIMARY KEY (machine, namespace));

