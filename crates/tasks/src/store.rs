use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use ktrlr_kernel::{LOCAL_MACHINE, Timestamp, random_id};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Params, named_params, params};
use serde_json::{Map, Value};

use crate::groups::{GroupValue, TaskGroup, check_group, clean_namespace};
use crate::model::{Change, Comment, Item, ItemType, ItemUpdate, ItemWords, ListFilter, NewItem, NewTree, NextFilter, Status, TaskError, TreeItem};
use crate::tags;

const MAX_DEPTH: u32 = 10;

const ITEM_PREFIX: &str = "t-";
const COMMENT_PREFIX: &str = "tc-";

/// Each entry upgrades the schema by one `user_version`.
const MIGRATIONS: &[&str] = &[SCHEMA_V1, MACHINE_V2, ARCHIVED_V3, GROUPS_V4];

const SCHEMA_V1: &str = "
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
";

// Every record names its machine (the multi-machine rule). Items from before are this daemon's own.
const MACHINE_V2: &str = "ALTER TABLE task_items ADD COLUMN machine TEXT NOT NULL DEFAULT 'local';";

// 0 means not archived.
const ARCHIVED_V3: &str = "ALTER TABLE task_items ADD COLUMN archived_at INTEGER NOT NULL DEFAULT 0;";

// A declared tag namespace and its values in order (a JSON list of {value, label}). The key is lowercase.
const GROUPS_V4: &str = "
CREATE TABLE task_groups (
  machine TEXT NOT NULL DEFAULT 'local', namespace TEXT NOT NULL, entries TEXT NOT NULL,
  updated_at INTEGER NOT NULL, PRIMARY KEY (machine, namespace));
";

const ITEM_COLUMNS: &str = "id, type, status, title, desc, epic_id, parent_id, session_id, repo, tags, depth, created_at, updated_at, props, machine, archived_at";

const ALIASED_ITEM_COLUMNS: &str =
    "i.id, i.type, i.status, i.title, i.desc, i.epic_id, i.parent_id, i.session_id, i.repo, i.tags, i.depth, i.created_at, i.updated_at, i.props, i.machine, i.archived_at";

/// The ids of `?1` and every item under it.
const SELF_AND_DESCENDANTS: &str = "WITH RECURSIVE under(id) AS (SELECT ?1 UNION SELECT t.id FROM task_items t JOIN under u ON t.parent_id = u.id) SELECT id FROM under";
/// The ids of `?1` and every item above it.
const ANCESTORS_AND_SELF: &str = "WITH RECURSIVE above(id) AS (SELECT ?1 UNION SELECT t.parent_id FROM task_items t JOIN above a ON t.id = a.id WHERE t.parent_id != '') SELECT id FROM above";

const NO_OPEN_CHILD: &str = "NOT EXISTS (SELECT 1 FROM task_items c WHERE c.parent_id = i.id AND c.status IN ('open', 'in_progress'))";
const NO_OPEN_BLOCKER: &str = "NOT EXISTS (SELECT 1 FROM task_blockers b JOIN task_items k ON k.id = b.blocker_id WHERE b.blocked_id = i.id AND k.status IN ('open', 'in_progress'))";

pub struct TaskStore {
    conn: Connection,
    clock: Box<dyn Fn() -> Timestamp + Send>,
    ids: Box<dyn FnMut(&str) -> String + Send>,
}

impl TaskStore {
    pub fn open(path: &Path) -> Result<Self, TaskError> {
        let conn = ktrlr_kernel::db::open(path, MIGRATIONS)?;
        Ok(TaskStore { conn, clock: Box::new(Timestamp::now), ids: Box::new(random_id) })
    }

    pub fn open_in_memory() -> Result<Self, TaskError> {
        let conn = ktrlr_kernel::db::open_in_memory(MIGRATIONS)?;
        Ok(TaskStore { conn, clock: Box::new(Timestamp::now), ids: Box::new(random_id) })
    }

    pub fn with_clock(mut self, clock: impl Fn() -> Timestamp + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// The closure receives the id prefix (`t-` or `tc-`) and returns the full id.
    pub fn with_ids(mut self, ids: impl FnMut(&str) -> String + Send + 'static) -> Self {
        self.ids = Box::new(ids);
        self
    }

    #[cfg(test)]
    pub(crate) fn conn_for_test(&self) -> &Connection {
        &self.conn
    }

    pub fn create(&mut self, new: NewItem) -> Result<(Item, Vec<Change>), TaskError> {
        let (item, _, changes) = self.create_tree(NewTree { item: new, reference: String::new(), blockers: Vec::new(), children: Vec::new() })?;
        Ok((item, changes))
    }

    /// Creates `tree.item` and every item under it in one transaction: all of them or none.
    /// Children are tasks under their node. A node's `blockers` name other nodes of the tree by `reference`.
    /// Answers the root, each reference with the id it got, and one `Created` per new item, root first.
    pub fn create_tree(&mut self, tree: NewTree) -> Result<(Item, BTreeMap<String, String>, Vec<Change>), TaskError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let before = index_by_id(snapshot(&tx)?);

        let mut created = Vec::new();
        let mut refs = BTreeMap::new();
        let mut links = Vec::new();
        insert_tree(&tx, &mut self.ids, now, tree, None, &mut created, &mut refs, &mut links)?;
        for (blocked, reference) in links {
            let blocker = refs.get(&reference).ok_or_else(|| TaskError::Invalid(format!("blocker {reference:?} names no ref in the tree")))?;
            if would_cycle(&blocker_edges(&tx)?, blocker, &blocked) {
                return Err(TaskError::Cycle { blocker: blocker.clone(), blocked });
            }
            tx.execute("INSERT OR IGNORE INTO task_blockers (blocker_id, blocked_id) VALUES (?, ?)", params![blocker, blocked])?;
        }

        // New work under an archived item brings that item back into view.
        tx.execute(&format!("UPDATE task_items SET archived_at = 0 WHERE archived_at != 0 AND id IN ({ANCESTORS_AND_SELF})"), [&created[0]])?;

        let mut changes = Vec::with_capacity(created.len());
        for id in &created {
            changes.push(Change::Created(get_item(&tx, id)?));
        }
        let root = match changes.first() {
            Some(Change::Created(root)) => root.clone(),
            _ => unreachable!("insert_tree inserts the root first"),
        };
        changes.extend(collect_changes(&tx, None, &before)?);
        tx.commit()?;
        Ok((root, refs, changes))
    }

    /// The namespaces this machine declares, by name.
    pub fn task_groups(&self) -> Result<Vec<TaskGroup>, TaskError> {
        let mut stmt = self.conn.prepare("SELECT namespace, entries FROM task_groups WHERE machine = ? ORDER BY namespace")?;
        let rows = stmt.query_map([LOCAL_MACHINE], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (namespace, entries) = row?;
            let values: Vec<GroupValue> = serde_json::from_str(&entries).map_err(|e| TaskError::Invalid(format!("task_groups holds bad JSON for {namespace:?}: {e}")))?;
            Ok(TaskGroup { namespace, values })
        })
        .collect()
    }

    /// Replaces the whole record of `namespace`, creating it when it is new. Answers the record as kept.
    pub fn set_task_group(&mut self, namespace: &str, values: &[GroupValue]) -> Result<TaskGroup, TaskError> {
        let group = check_group(namespace, values)?;
        let entries = serde_json::to_string(&group.values).expect("group values serialize");
        self.conn.execute(
            "INSERT INTO task_groups (machine, namespace, entries, updated_at) VALUES (?, ?, ?, ?)
             ON CONFLICT (machine, namespace) DO UPDATE SET entries = excluded.entries, updated_at = excluded.updated_at",
            params![LOCAL_MACHINE, group.namespace, entries, (self.clock)().0],
        )?;
        Ok(group)
    }

    pub fn delete_task_group(&mut self, namespace: &str) -> Result<(), TaskError> {
        let namespace = clean_namespace(namespace)?;
        let removed = self.conn.execute("DELETE FROM task_groups WHERE machine = ? AND namespace = ?", params![LOCAL_MACHINE, namespace])?;
        if removed == 0 {
            return Err(TaskError::NotFound(format!("no namespace {namespace:?} is declared")));
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Item, TaskError> {
        get_item(&self.conn, id)
    }

    pub fn list(&self, filter: &ListFilter) -> Result<Vec<Item>, TaskError> {
        let epic = filter.epic_id.as_deref().unwrap_or("");
        let session = filter.session_id.as_deref().unwrap_or("");
        let repo = filter.repo.as_deref().unwrap_or("");
        let order = if !epic.is_empty() {
            "depth ASC, created_at ASC, id ASC"
        } else if !session.is_empty() || !repo.is_empty() {
            "created_at ASC, id ASC"
        } else {
            "created_at DESC, id DESC"
        };
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM task_items
             WHERE (:epic = '' OR epic_id = :epic) AND (:session = '' OR session_id = :session)
               AND (:repo = '' OR repo = :repo) AND (:status = '' OR status = :status)
               AND (:archived OR archived_at = 0)
             ORDER BY {order}"
        );
        let status = filter.status.map(Status::as_str).unwrap_or("");
        let items = query_items(&self.conn, &sql, named_params! { ":epic": epic, ":session": session, ":repo": repo, ":status": status, ":archived": filter.archived })?;
        Ok(items.into_iter().filter(|item| ktrlr_kernel::tags::contains_all(&item.tags, &filter.tags)).collect())
    }

    /// What belongs to `session`: the unarchived items assigned to it and everything under them, whoever those are assigned to, each after its
    /// parent. An empty `session` has none, although every unassigned item holds an empty session id.
    pub fn session_tree(&self, session: &str) -> Result<Vec<TreeItem>, TaskError> {
        // `parent_id != ''` lets SQLite use the partial index: without it each step reads the whole table.
        let mut stmt = self.conn.prepare_cached(
            "WITH RECURSIVE own(id) AS (
               SELECT id FROM task_items WHERE session_id = ?1 AND session_id != ''
               UNION SELECT t.id FROM own o JOIN task_items t ON t.parent_id = o.id AND t.parent_id != '')
             SELECT i.id, i.parent_id, i.title, i.status, i.updated_at, e.title
             FROM own o JOIN task_items i ON i.id = o.id LEFT JOIN task_items e ON e.id = i.epic_id
             WHERE i.archived_at = 0
             ORDER BY i.depth ASC, i.created_at ASC, i.id ASC",
        )?;
        let rows = stmt.query_map([session], |row| {
            let status: String = row.get(3)?;
            let status = Status::parse(&status).ok_or_else(|| bad(3, format!("unknown status {status:?}")))?;
            Ok(TreeItem { id: row.get(0)?, parent_id: row.get(1)?, title: row.get(2)?, status, updated_at: Timestamp(row.get(4)?), epic_title: row.get(5)? })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The words of item `id`, with at most its `newest` last comments.
    pub fn words(&self, id: &str, newest: usize) -> Result<ItemWords, TaskError> {
        let desc = get_item(&self.conn, id)?.desc;
        let total: i64 = self.conn.prepare_cached("SELECT COUNT(*) FROM task_comments WHERE item_id = ?")?.query_row([id], |row| row.get(0))?;
        let mut stmt = self.conn.prepare_cached("SELECT message, created_at FROM task_comments WHERE item_id = ? ORDER BY created_at DESC, id DESC LIMIT ?")?;
        let rows = stmt.query_map(params![id, i64::try_from(newest).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, Timestamp(row.get(1)?))))?;
        let mut comments = rows.collect::<Result<Vec<_>, _>>()?;
        comments.reverse();
        Ok(ItemWords { desc, comments, total: usize::try_from(total).unwrap_or(0) })
    }

    /// Every item in snapshot order: oldest first, `id` breaking ties.
    pub fn all(&self) -> Result<Vec<Item>, TaskError> {
        snapshot(&self.conn)
    }

    pub fn update(&mut self, id: &str, update: ItemUpdate) -> Result<(Item, Vec<Change>), TaskError> {
        if update.add_blocker.is_some() && update.remove_blocker.is_some() {
            return Err(TaskError::Invalid("add_blocker and remove_blocker are exclusive".into()));
        }
        if update.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(TaskError::Invalid("title must not be empty".into()));
        }
        let now = (self.clock)();

        let tx = self.conn.transaction()?;
        let before = index_by_id(snapshot(&tx)?);
        let old = get_item(&tx, id)?;

        let status = update.status.unwrap_or(old.status);
        let session_id = update.session_id.as_deref().unwrap_or(&old.session_id);
        let title = update.title.as_deref().unwrap_or(&old.title);
        let desc = update.desc.as_deref().unwrap_or(&old.desc);
        let item_tags = if update.clear_tags || !update.add_tags.is_empty() || !update.remove_tags.is_empty() {
            let base = if update.clear_tags { Vec::new() } else { old.tags.clone() };
            tags::edit(&base, &update.add_tags, &update.remove_tags)?
        } else {
            old.tags.clone()
        };
        let mut props = old.props.clone();
        if let Some(patch) = &update.props {
            merge_props(&mut props, patch);
        }
        tx.execute(
            "UPDATE task_items SET status = ?, session_id = ?, title = ?, desc = ?, tags = ?, props = ?, updated_at = ? WHERE id = ?",
            params![status.as_str(), session_id, title, desc, encode_tags(&item_tags), encode_props(&props), now.0, id],
        )?;

        if let Some(parent) = update.parent_id.as_deref().filter(|parent| *parent != old.parent_id) {
            move_under(&tx, &old, parent, now)?;
        }

        if !status.is_terminal() && old.archived_at.is_some() {
            tx.execute(&format!("UPDATE task_items SET archived_at = 0 WHERE id IN ({ANCESTORS_AND_SELF})"), [id])?;
        }

        if old.kind == ItemType::Epic && status.is_terminal() && status != old.status {
            tx.execute("UPDATE task_items SET status = ?, updated_at = ? WHERE epic_id = ? AND status NOT IN ('done', 'cancelled')", params![status.as_str(), now.0, id])?;
        }

        if let Some(blocker) = &update.add_blocker {
            get_item(&tx, blocker)?;
            if would_cycle(&blocker_edges(&tx)?, blocker, id) {
                return Err(TaskError::Cycle { blocker: blocker.clone(), blocked: id.to_string() });
            }
            tx.execute("INSERT OR IGNORE INTO task_blockers (blocker_id, blocked_id) VALUES (?, ?)", params![blocker, id])?;
        }
        if let Some(blocker) = &update.remove_blocker {
            tx.execute("DELETE FROM task_blockers WHERE blocker_id = ? AND blocked_id = ?", params![blocker, id])?;
        }

        let updated = get_item(&tx, id)?;
        let changes = collect_changes(&tx, Some((Change::Updated(updated.clone()), id)), &before)?;
        tx.commit()?;
        Ok((updated, changes))
    }

    /// Archives the item and every item under it. All of them must be done or cancelled.
    /// `updated_at` stays, so archiving never makes an item look recently worked on.
    pub fn archive(&mut self, id: &str) -> Result<(Item, Vec<Change>), TaskError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let before = index_by_id(snapshot(&tx)?);
        get_item(&tx, id)?;
        let unfinished: Option<String> =
            tx.query_row(&format!("SELECT id FROM task_items WHERE id IN ({SELF_AND_DESCENDANTS}) AND status NOT IN ('done', 'cancelled') LIMIT 1"), [id], |row| row.get(0)).optional()?;
        if let Some(open) = unfinished {
            let what = if open == id { "it is not done or cancelled".to_owned() } else { format!("{open} under it is not done or cancelled") };
            return Err(TaskError::Invalid(format!("task {id:?} cannot be archived: {what}")));
        }
        tx.execute(&format!("UPDATE task_items SET archived_at = ?2 WHERE archived_at = 0 AND id IN ({SELF_AND_DESCENDANTS})"), params![id, now.0])?;
        let archived = get_item(&tx, id)?;
        let changes = collect_changes(&tx, None, &before)?;
        tx.commit()?;
        Ok((archived, changes))
    }

    /// Brings the item, every item under it and every archived item above it back into the default lists, so it shows in its place.
    pub fn restore(&mut self, id: &str) -> Result<(Item, Vec<Change>), TaskError> {
        let tx = self.conn.transaction()?;
        let before = index_by_id(snapshot(&tx)?);
        get_item(&tx, id)?;
        tx.execute(&format!("UPDATE task_items SET archived_at = 0 WHERE id IN ({SELF_AND_DESCENDANTS}) OR id IN ({ANCESTORS_AND_SELF})"), [id])?;
        let restored = get_item(&tx, id)?;
        let changes = collect_changes(&tx, None, &before)?;
        tx.commit()?;
        Ok((restored, changes))
    }

    /// Archives each root item (an epic, or a task with no parent) that is finished, with everything under it finished,
    /// and was not updated since `cutoff`, whole tree and all. A finished task under an unfinished parent stays in view.
    pub fn archive_finished(&mut self, cutoff: Timestamp) -> Result<Vec<Change>, TaskError> {
        let roots: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT r.id FROM task_items r WHERE r.parent_id = '' AND r.archived_at = 0
                 AND NOT EXISTS (SELECT 1 FROM task_items c WHERE (c.id = r.id OR c.epic_id = r.id)
                                 AND (c.status NOT IN ('done', 'cancelled') OR c.updated_at >= ?1))
                 ORDER BY r.created_at, r.id",
            )?;
            stmt.query_map([cutoff.0], |row| row.get(0))?.collect::<Result<_, _>>()?
        };
        let mut changes = Vec::new();
        for root in roots {
            changes.extend(self.archive(&root)?.1);
        }
        Ok(changes)
    }

    /// Comments and blocker links go with the item through their `ON DELETE CASCADE`.
    /// Children are never cascaded: a parent or epic with tasks under it is refused, so no
    /// record is left pointing at a missing parent.
    pub fn delete(&mut self, id: &str) -> Result<Vec<Change>, TaskError> {
        let tx = self.conn.transaction()?;
        let before = index_by_id(snapshot(&tx)?);
        get_item(&tx, id)?;
        let has_children: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM task_items WHERE parent_id = ?1 OR epic_id = ?1)", [id], |row| row.get(0))?;
        if has_children {
            return Err(TaskError::Invalid(format!("task {id:?} has tasks under it: delete or move them first")));
        }
        tx.execute("DELETE FROM task_items WHERE id = ?", [id])?;
        let changes = collect_changes(&tx, Some((Change::Deleted(id.to_string()), id)), &before)?;
        tx.commit()?;
        Ok(changes)
    }

    pub fn comment(&mut self, id: &str, message: &str, props: Map<String, Value>) -> Result<(Comment, Vec<Change>), TaskError> {
        if message.trim().is_empty() {
            return Err(TaskError::Invalid("message must not be empty".into()));
        }
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        get_item(&tx, id)?;
        let comment_id = insert_with_fresh_id(&mut self.ids, COMMENT_PREFIX, |comment_id| {
            tx.execute("INSERT INTO task_comments (id, item_id, message, props, created_at) VALUES (?, ?, ?, ?, ?)", params![comment_id, id, message, encode_props(&props), now.0])
        })?;
        tx.commit()?;
        let comment = Comment { id: comment_id, item_id: id.to_string(), message: message.to_string(), props, created_at: now };
        Ok((comment.clone(), vec![Change::Commented(comment)]))
    }

    pub fn comments(&self, id: &str) -> Result<Vec<Comment>, TaskError> {
        get_item(&self.conn, id)?;
        let mut stmt = self.conn.prepare("SELECT id, item_id, message, props, created_at FROM task_comments WHERE item_id = ? ORDER BY created_at ASC, id ASC")?;
        let rows = stmt.query_map([id], |row| {
            let raw_props: String = row.get(3)?;
            Ok(Comment { id: row.get(0)?, item_id: row.get(1)?, message: row.get(2)?, props: decode_props(3, &raw_props)?, created_at: Timestamp(row.get(4)?) })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Resume the caller's in-progress leaf, else the first claimable leaf. Never assigns and never returns an epic.
    pub fn next(&self, filter: &NextFilter) -> Result<Item, TaskError> {
        let epic = filter.epic_id.as_deref().unwrap_or("");
        let repo = filter.repo.as_deref().unwrap_or("");
        let session = filter.session_id.as_deref().unwrap_or("");

        if !session.is_empty() {
            let sql = format!(
                "SELECT {ALIASED_ITEM_COLUMNS} FROM task_items i
                 WHERE i.session_id = :session AND i.status = 'in_progress' AND i.type = 'task'
                   AND (:epic = '' OR i.epic_id = :epic) AND (:repo = '' OR i.repo = :repo) AND {NO_OPEN_CHILD}
                 ORDER BY i.depth DESC, i.created_at ASC, i.id ASC LIMIT 1"
            );
            if let Some(item) = query_items(&self.conn, &sql, named_params! { ":session": session, ":epic": epic, ":repo": repo })?.pop() {
                return Ok(item);
            }
        }

        let sql = format!(
            "SELECT {ALIASED_ITEM_COLUMNS} FROM task_items i
             WHERE i.session_id = '' AND i.status = 'open' AND i.type = 'task'
               AND (:epic = '' OR i.epic_id = :epic) AND (:repo = '' OR i.repo = :repo) AND {NO_OPEN_CHILD} AND {NO_OPEN_BLOCKER}
             ORDER BY i.depth DESC, i.created_at ASC, i.id ASC LIMIT 1"
        );
        query_items(&self.conn, &sql, named_params! { ":epic": epic, ":repo": repo })?.pop().ok_or_else(|| TaskError::NotFound("no task is ready".into()))
    }
}

/// An edge is `(blocker, blocked)`. Adding `blocker -> blocked` makes a cycle when `blocked` already reaches `blocker`.
pub fn would_cycle(edges: &[(String, String)], blocker: &str, blocked: &str) -> bool {
    if blocker == blocked {
        return true;
    }
    let mut next: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to) in edges {
        next.entry(from.as_str()).or_default().push(to.as_str());
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut stack = vec![blocked];
    while let Some(node) = stack.pop() {
        if node == blocker {
            return true;
        }
        if seen.insert(node) {
            stack.extend(next.get(node).into_iter().flatten().copied());
        }
    }
    false
}

/// Inserts `tree` under `parent`, depth first, and records each new id, each reference and each blocker link for the caller to resolve.
#[allow(clippy::too_many_arguments)]
fn insert_tree(
    tx: &Connection,
    ids: &mut Box<dyn FnMut(&str) -> String + Send>,
    now: Timestamp,
    tree: NewTree,
    parent: Option<&str>,
    created: &mut Vec<String>,
    refs: &mut BTreeMap<String, String>,
    links: &mut Vec<(String, String)>,
) -> Result<(), TaskError> {
    let NewTree { mut item, reference, blockers, children } = tree;
    if let Some(parent) = parent {
        item.kind = ItemType::Task;
        item.parent_id = Some(parent.to_owned());
    }
    // One nanosecond apart, in the order the tree was written: sorted by creation time, siblings keep that order
    // (t-tj9am5b9). One shared time left them to their ids.
    let at = Timestamp(now.0 + i64::try_from(created.len()).unwrap_or(0));
    let id = insert_item(tx, ids, at, item)?;
    created.push(id.clone());
    if !reference.is_empty() && refs.insert(reference.clone(), id.clone()).is_some() {
        return Err(TaskError::Invalid(format!("ref {reference:?} names more than one item")));
    }
    links.extend(blockers.into_iter().map(|blocker| (id.clone(), blocker)));
    for child in children {
        insert_tree(tx, ids, now, child, Some(&id), created, refs, links)?;
    }
    Ok(())
}

fn insert_item(tx: &Connection, ids: &mut Box<dyn FnMut(&str) -> String + Send>, now: Timestamp, new: NewItem) -> Result<String, TaskError> {
    if new.title.trim().is_empty() {
        return Err(TaskError::Invalid("title must not be empty".into()));
    }
    let item_tags = tags::checked(&new.tags)?;
    let (epic_id, parent_id, depth) = match (new.kind, new.parent_id.as_deref().filter(|p| !p.is_empty())) {
        (ItemType::Epic, Some(_)) => {
            return Err(TaskError::Invalid("an epic cannot have a parent".into()));
        }
        (ItemType::Epic, None) => (String::new(), String::new(), 0),
        (ItemType::Task, None) => {
            return Err(TaskError::Invalid("a task needs a parent_id".into()));
        }
        (ItemType::Task, Some(parent_id)) => {
            let parent = get_item(tx, parent_id)?;
            let depth = if parent.kind == ItemType::Epic { 1 } else { parent.depth + 1 };
            if depth > MAX_DEPTH {
                return Err(TaskError::Invalid(format!("depth {depth} is over the maximum of {MAX_DEPTH}")));
            }
            let epic_id = if parent.kind == ItemType::Epic { parent.id.clone() } else { parent.epic_id.clone() };
            (epic_id, parent.id, depth)
        }
    };
    insert_with_fresh_id(ids, ITEM_PREFIX, |id| {
        tx.execute(
            "INSERT INTO task_items (id, repo, epic_id, parent_id, session_id, title, desc, type, status, depth, tags, props, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                new.repo,
                epic_id,
                parent_id,
                new.session_id,
                new.title,
                new.desc,
                new.kind.as_str(),
                Status::Open.as_str(),
                depth,
                encode_tags(&item_tags),
                encode_props(&new.props),
                now.0,
                now.0
            ],
        )
    })
}

/// Moves `item` and its subtree under `parent_id` on the same store: depth and epic_id follow the new place, ids and comments stay.
fn move_under(tx: &Connection, item: &Item, parent_id: &str, now: Timestamp) -> Result<(), TaskError> {
    if item.kind == ItemType::Epic {
        return Err(TaskError::Invalid(format!("{} is an epic, and an epic stays a root item", item.id)));
    }
    if parent_id.is_empty() {
        return Err(TaskError::Invalid("a task needs a parent_id".into()));
    }
    let parent = get_item(tx, parent_id)?;
    let inside: bool = tx.query_row(&format!("SELECT ?2 IN ({SELF_AND_DESCENDANTS})"), params![item.id, parent.id], |row| row.get(0))?;
    if inside {
        return Err(TaskError::ParentCycle { item: item.id.clone(), parent: parent.id });
    }
    let (epic_id, depth) = if parent.kind == ItemType::Epic { (parent.id.clone(), 1) } else { (parent.epic_id.clone(), parent.depth + 1) };
    let shift = i64::from(depth) - i64::from(item.depth);
    let deepest: i64 = tx.query_row(&format!("SELECT MAX(depth) FROM task_items WHERE id IN ({SELF_AND_DESCENDANTS})"), [&item.id], |row| row.get(0))?;
    if deepest + shift > i64::from(MAX_DEPTH) {
        return Err(TaskError::Invalid(format!("depth {} is over the maximum of {MAX_DEPTH}", deepest + shift)));
    }
    tx.execute("UPDATE task_items SET parent_id = ?, updated_at = ? WHERE id = ?", params![parent.id, now.0, item.id])?;
    tx.execute(&format!("UPDATE task_items SET depth = depth + ?2, epic_id = ?3 WHERE id IN ({SELF_AND_DESCENDANTS})"), params![item.id, shift, epic_id])?;
    // An item in view brings its new parents into view, as a create under them does.
    if item.archived_at.is_none() {
        tx.execute(&format!("UPDATE task_items SET archived_at = 0 WHERE archived_at != 0 AND id IN ({ANCESTORS_AND_SELF})"), [&parent.id])?;
    }
    Ok(())
}

/// Retries once with a new id when the primary key is taken.
fn insert_with_fresh_id(ids: &mut Box<dyn FnMut(&str) -> String + Send>, prefix: &str, mut insert: impl FnMut(&str) -> rusqlite::Result<usize>) -> Result<String, TaskError> {
    let id = ids(prefix);
    match insert(&id) {
        Ok(_) => Ok(id),
        Err(rusqlite::Error::SqliteFailure(err, _)) if err.code == ErrorCode::ConstraintViolation && err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY => {
            let id = ids(prefix);
            insert(&id)?;
            Ok(id)
        }
        Err(err) => Err(err.into()),
    }
}

fn encode_tags(tags: &[String]) -> String {
    serde_json::to_string(tags).expect("a string list serializes")
}

fn encode_props(props: &Map<String, Value>) -> String {
    serde_json::to_string(props).expect("a JSON object serializes")
}

fn decode_props(column: usize, raw: &str) -> rusqlite::Result<Map<String, Value>> {
    serde_json::from_str(raw).map_err(|err| rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, err.to_string().into()))
}

fn merge_props(props: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, value) in patch {
        if value.is_null() {
            props.remove(key);
        } else {
            props.insert(key.clone(), value.clone());
        }
    }
}

fn bad(column: usize, what: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, what.into())
}

fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    let kind: String = row.get(1)?;
    let status: String = row.get(2)?;
    let raw_tags: String = row.get(9)?;
    let raw_props: String = row.get(13)?;
    Ok(Item {
        id: row.get(0)?,
        machine: row.get(14)?,
        kind: ItemType::parse(&kind).ok_or_else(|| bad(1, format!("unknown type {kind:?}")))?,
        status: Status::parse(&status).ok_or_else(|| bad(2, format!("unknown status {status:?}")))?,
        title: row.get(3)?,
        desc: row.get(4)?,
        epic_id: row.get(5)?,
        parent_id: row.get(6)?,
        session_id: row.get(7)?,
        repo: row.get(8)?,
        tags: serde_json::from_str(&raw_tags).map_err(|err| bad(9, err.to_string()))?,
        blocked: false,
        blocker_ids: Vec::new(),
        depth: row.get(10)?,
        props: decode_props(13, &raw_props)?,
        created_at: Timestamp(row.get(11)?),
        updated_at: Timestamp(row.get(12)?),
        archived_at: Some(Timestamp(row.get(15)?)).filter(|at| at.0 != 0),
    })
}

/// Runs an item query and fills `blocked` and `blocker_ids`.
fn query_items(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<Item>, TaskError> {
    let mut stmt = conn.prepare(sql)?;
    let mut items: Vec<Item> = stmt.query_map(params, row_to_item)?.collect::<Result<_, _>>()?;
    if items.is_empty() {
        return Ok(items);
    }

    let mut parents_with_open_children: HashSet<String> = HashSet::new();
    let mut stmt = conn.prepare("SELECT DISTINCT parent_id FROM task_items WHERE parent_id != '' AND status IN ('open', 'in_progress')")?;
    for parent in stmt.query_map([], |row| row.get::<_, String>(0))? {
        parents_with_open_children.insert(parent?);
    }

    let mut open_blockers: HashMap<String, Vec<String>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT b.blocked_id, b.blocker_id FROM task_blockers b JOIN task_items i ON i.id = b.blocker_id
         WHERE i.status IN ('open', 'in_progress') ORDER BY b.blocker_id",
    )?;
    for edge in stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))? {
        let (blocked, blocker) = edge?;
        open_blockers.entry(blocked).or_default().push(blocker);
    }

    for item in &mut items {
        item.blocker_ids = open_blockers.remove(&item.id).unwrap_or_default();
        item.blocked = parents_with_open_children.contains(&item.id) || !item.blocker_ids.is_empty();
    }
    Ok(items)
}

fn get_item(conn: &Connection, id: &str) -> Result<Item, TaskError> {
    query_items(conn, &format!("SELECT {ITEM_COLUMNS} FROM task_items WHERE id = ?"), [id])?.pop().ok_or_else(|| TaskError::NotFound(format!("task {id:?} not found")))
}

fn snapshot(conn: &Connection) -> Result<Vec<Item>, TaskError> {
    query_items(conn, &format!("SELECT {ITEM_COLUMNS} FROM task_items ORDER BY created_at ASC, id ASC"), [])
}

fn index_by_id(items: Vec<Item>) -> HashMap<String, Item> {
    items.into_iter().map(|item| (item.id.clone(), item)).collect()
}

fn blocker_edges(conn: &Connection) -> Result<Vec<(String, String)>, TaskError> {
    let mut stmt = conn.prepare("SELECT blocker_id, blocked_id FROM task_blockers")?;
    let edges = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
    Ok(edges)
}

/// The primary change comes first. Items that existed before follow in snapshot order, only when their serialized state moved.
fn collect_changes(conn: &Connection, primary: Option<(Change, &str)>, before: &HashMap<String, Item>) -> Result<Vec<Change>, TaskError> {
    let primary_id = primary.as_ref().map(|(_, id)| *id);
    let mut changes: Vec<Change> = primary.map(|(change, _)| change).into_iter().collect();
    for item in snapshot(conn)? {
        if Some(item.id.as_str()) != primary_id && before.get(&item.id).is_some_and(|old| *old != item) {
            changes.push(Change::Updated(item));
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("tasks", super::MIGRATIONS);
    }
}
