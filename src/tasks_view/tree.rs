//! What the list and board show, from the daemon's flat task map: Hive's
//! segments, its tree order and its status columns
//! (`cmd/desktop/frontend/src/lib/tasksPresentation.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::query::{Query, STATUSES};
use crate::ui::list_nav::{Edge, Nav, NavItem, NavKey, PAGE, step};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Segment {
    /// Open and in progress.
    Open,
    /// In progress only.
    Active,
    /// Done and cancelled.
    Done,
    All,
}

impl Segment {
    pub const ALL: [(Segment, &'static str); 4] = [(Segment::Open, "Open"), (Segment::Active, "Active"), (Segment::Done, "Done"), (Segment::All, "All")];

    pub fn matches(self, status: &str) -> bool {
        match self {
            Segment::Open => matches!(status, "open" | "in_progress"),
            Segment::Active => status == "in_progress",
            Segment::Done => finished(status),
            Segment::All => true,
        }
    }
}

pub fn finished(status: &str) -> bool {
    matches!(status, "done" | "cancelled")
}

fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

/// How many of the query's matches each segment holds.
pub fn segment_counts(items: &BTreeMap<String, Value>, query: &Query) -> [usize; 4] {
    let mut counts = [0; 4];
    for item in items.values().filter(|i| query.matches(i)) {
        for (n, (segment, _)) in Segment::ALL.iter().enumerate() {
            counts[n] += usize::from(segment.matches(text(item, "status")));
        }
    }
    counts
}

/// Orders siblings as the work goes (t-tj9am5b9): a task blocked by a sibling comes after it, the rest oldest first, then by
/// id. Tasks made in one tree share their creation time, so the blockers carry the plan's order. A blocker cycle cannot
/// hang it: when every remaining task waits on another, the oldest of them goes next.
pub fn work_order(list: &mut Vec<&str>, items: &BTreeMap<String, Value>) {
    let key = |id: &str| (items.get(id).map(|i| text(i, "created_at").to_owned()).unwrap_or_default(), id.to_owned());
    list.sort_by_cached_key(|id| key(id));
    let siblings: HashSet<&str> = list.iter().copied().collect();
    let waits_on = |id: &str| -> Vec<&str> {
        let Some(blockers) = items.get(id).and_then(|i| i["blocker_ids"].as_array()) else { return Vec::new() };
        blockers.iter().filter_map(Value::as_str).filter(|b| *b != id && siblings.contains(b)).filter_map(|b| siblings.get(b).copied()).collect()
    };
    let mut left: Vec<&str> = std::mem::take(list);
    let mut placed: HashSet<&str> = HashSet::new();
    while !left.is_empty() {
        let next = left.iter().position(|id| waits_on(id).iter().all(|b| placed.contains(b))).unwrap_or(0);
        let id = left.remove(next);
        placed.insert(id);
        list.push(id);
    }
}

/// One visible row of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub depth: usize,
    /// Direct children, whatever the filter.
    pub children: usize,
    /// Finished and all descendants, whatever the filter.
    pub done: usize,
    pub total: usize,
}

struct Index<'a> {
    items: &'a BTreeMap<String, Value>,
    children: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Index<'a> {
    fn new(items: &'a BTreeMap<String, Value>) -> Self {
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, item) in items {
            let parent = text(item, "parent_id");
            children.entry(if items.contains_key(parent) { parent } else { "" }).or_default().push(id);
        }
        for (parent, list) in &mut children {
            if parent.is_empty() {
                // Roots newest first, as Hive orders them.
                list.sort_by(|a, b| text(&items[*b], "created_at").cmp(text(&items[*a], "created_at")).then(b.cmp(a)));
            } else {
                work_order(list, items);
            }
        }
        Index { items, children }
    }

    fn kids(&self, id: &str) -> &[&'a str] {
        self.children.get(id).map_or(&[], Vec::as_slice)
    }

    fn counts(&self, id: &str) -> (usize, usize) {
        self.kids(id).iter().fold((0, 0), |(done, total), kid| {
            let (d, t) = self.counts(kid);
            (done + d + usize::from(finished(text(&self.items[*kid], "status"))), total + t + 1)
        })
    }
}

/// The list in display order. A task shows when it matches the segment and
/// the query, or when something under it does, so a done epic with open work
/// keeps its place. Collapsed tasks hide their children.
pub fn rows(items: &BTreeMap<String, Value>, segment: Segment, query: &Query, collapsed: &HashSet<String>) -> Vec<Row> {
    let index = Index::new(items);
    let mut visible = HashSet::new();
    fn mark<'a>(id: &'a str, index: &Index<'a>, segment: Segment, query: &Query, visible: &mut HashSet<&'a str>) -> bool {
        let mut any = false;
        for kid in index.kids(id) {
            any |= mark(kid, index, segment, query, visible);
        }
        let item = &index.items[id];
        let shown = any || (segment.matches(text(item, "status")) && query.matches(item));
        if shown {
            visible.insert(id);
        }
        shown
    }
    for root in index.kids("") {
        mark(root, &index, segment, query, &mut visible);
    }
    fn walk(parent: &str, depth: usize, index: &Index, visible: &HashSet<&str>, collapsed: &HashSet<String>, out: &mut Vec<Row>) {
        for id in index.kids(parent).iter().filter(|id| visible.contains(**id)) {
            let (done, total) = index.counts(id);
            out.push(Row { id: (*id).to_owned(), depth, children: index.kids(id).len(), done, total });
            if !collapsed.contains(*id) {
                walk(id, depth + 1, index, visible, collapsed, out);
            }
        }
    }
    let mut out = Vec::new();
    walk("", 0, &index, &visible, collapsed, &mut out);
    out
}

/// A visible row as the keyboard cursor sees it: a task with children folds.
struct NavRow {
    depth: usize,
    open: Option<bool>,
}

impl NavItem for NavRow {
    fn depth(&self) -> usize {
        self.depth
    }

    fn expanded(&self) -> Option<bool> {
        self.open
    }
}

/// Where `key` takes the cursor on `from` (a task id) among the visible `rows`. A `from` that is
/// no longer visible counts as no cursor.
pub fn cursor_step(rows: &[Row], collapsed: &HashSet<String>, from: Option<&str>, key: NavKey) -> Nav {
    let nav: Vec<NavRow> = rows.iter().map(|r| NavRow { depth: r.depth, open: (r.children > 0).then(|| !collapsed.contains(&r.id)) }).collect();
    let at = from.and_then(|id| rows.iter().position(|r| r.id == id));
    step(at, key, &nav, PAGE, Edge::Clamp)
}

/// One board column.
pub struct Column {
    pub status: &'static str,
    pub ids: Vec<String>,
}

/// One column per status, every one present even when empty, each most
/// recently updated first. An unknown status lands in open.
pub fn columns(items: &BTreeMap<String, Value>, query: &Query) -> Vec<Column> {
    let mut columns: Vec<Column> = STATUSES.iter().map(|s| Column { status: s, ids: Vec::new() }).collect();
    for (id, item) in items.iter().filter(|(_, i)| query.matches(i)) {
        let at = STATUSES.iter().position(|s| *s == text(item, "status")).unwrap_or(0);
        columns[at].ids.push(id.clone());
    }
    for column in &mut columns {
        column.ids.sort_by(|a, b| text(&items[b], "updated_at").cmp(text(&items[a], "updated_at")).then(a.cmp(b)));
    }
    columns
}

/// Finished and all descendants of every task that has children.
pub fn progress(items: &BTreeMap<String, Value>) -> HashMap<String, (usize, usize)> {
    let index = Index::new(items);
    items.keys().filter(|id| !index.kids(id).is_empty()).map(|id| (id.clone(), index.counts(id))).collect()
}

#[cfg(test)]
mod tests {
    use super::super::query::parse;
    use super::*;
    use serde_json::json;

    fn items(list: &[(&str, &str, &str)]) -> BTreeMap<String, Value> {
        list.iter()
            .enumerate()
            .map(|(n, (id, parent, status))| {
                let stamp = format!("2026-01-01T00:00:{n:02}Z");
                (id.to_string(), json!({"id": id, "title": format!("title {id}"), "parent_id": parent, "status": status, "created_at": stamp, "updated_at": stamp}))
            })
            .collect()
    }

    fn ids(rows: &[Row]) -> Vec<(&str, usize)> {
        rows.iter().map(|r| (r.id.as_str(), r.depth)).collect()
    }

    #[test]
    fn roots_are_newest_first_and_children_oldest_first() {
        let items = items(&[("t-b", "", "open"), ("t-a", "", "open"), ("t-c", "t-b", "in_progress"), ("t-d", "t-b", "done")]);
        let rows = rows(&items, Segment::All, &Query::default(), &HashSet::new());
        assert_eq!(ids(&rows), [("t-a", 0), ("t-b", 0), ("t-c", 1), ("t-d", 1)]);
        assert_eq!((rows[1].children, rows[1].done, rows[1].total), (2, 1, 2));
    }

    /// t-tj9am5b9: a plan made in one tree gave its tasks one creation time, so its phases and steps showed in id order.
    #[test]
    fn siblings_follow_their_blockers_then_age_then_id_and_a_cycle_still_ends() {
        let same = "2026-12-08T09:00:00.000000000Z";
        let task = |id: &str, parent: &str, at: &str, blockers: &[&str]| {
            (id.to_owned(), json!({"id": id, "title": id, "parent_id": parent, "status": "open", "created_at": at, "updated_at": at, "blocker_ids": blockers}))
        };
        // Phases made in one tree: ids sort backwards, the blockers say 1, 2, 3.
        let mut items: BTreeMap<String, Value> = [
            task("t-epic", "", same, &[]),
            task("t-z1", "t-epic", same, &[]),
            task("t-m2", "t-epic", same, &["t-z1"]),
            task("t-a3", "t-epic", same, &["t-m2", "t-elsewhere"]),
            task("t-z1-b", "t-z1", same, &["t-z1-c"]),
            task("t-z1-c", "t-z1", same, &[]),
        ]
        .into_iter()
        .collect();
        let order = |items: &BTreeMap<String, Value>| ids(&rows(items, Segment::All, &Query::default(), &HashSet::new())).into_iter().map(|(id, _)| id.to_owned()).collect::<Vec<_>>();
        assert_eq!(order(&items), ["t-epic", "t-z1", "t-z1-c", "t-z1-b", "t-m2", "t-a3"], "a blocker outside the siblings does not hold a task back");

        // No blockers: oldest first, then by id.
        let plain: BTreeMap<String, Value> =
            [task("t-p", "", same, &[]), task("t-b", "t-p", "2026-12-08T09:00:02Z", &[]), task("t-c", "t-p", "2026-12-08T09:00:01Z", &[]), task("t-a", "t-p", "2026-12-08T09:00:02Z", &[])]
                .into_iter()
                .collect();
        assert_eq!(order(&plain), ["t-p", "t-c", "t-a", "t-b"]);

        // A cycle among siblings ends, every task once, the oldest of the waiting ones first.
        items.insert("t-z1".into(), task("t-z1", "t-epic", same, &["t-a3"]).1);
        let looped = order(&items);
        assert_eq!(looped.len(), 6, "{looped:?}");
        assert_eq!(looped[1..4], ["t-a3".to_owned(), "t-z1".to_owned(), "t-z1-c".to_owned()], "the cycle starts at the id-first task: {looped:?}");
    }

    #[test]
    fn an_ancestor_of_a_match_shows_and_folding_hides_children() {
        let items = items(&[("t-e", "", "done"), ("t-1", "t-e", "done"), ("t-2", "t-e", "open"), ("t-x", "", "cancelled")]);
        assert_eq!(ids(&rows(&items, Segment::Open, &Query::default(), &HashSet::new())), [("t-e", 0), ("t-2", 1)]);
        assert_eq!(ids(&rows(&items, Segment::Done, &Query::default(), &HashSet::from(["t-e".to_owned()]))), [("t-x", 0), ("t-e", 0)]);
        assert_eq!(ids(&rows(&items, Segment::All, &parse("t-2"), &HashSet::new())), [("t-e", 0), ("t-2", 1)]);
    }

    #[test]
    fn an_orphan_shows_at_the_top() {
        let items = items(&[("t-1", "t-gone", "open")]);
        assert_eq!(ids(&rows(&items, Segment::All, &Query::default(), &HashSet::new())), [("t-1", 0)]);
    }

    #[test]
    fn counts_and_columns_follow_the_query() {
        let items = items(&[("t-1", "", "open"), ("t-2", "t-1", "in_progress"), ("t-3", "t-1", "done"), ("t-4", "t-1", "cancelled"), ("t-5", "t-1", "weird")]);
        assert_eq!(segment_counts(&items, &Query::default()), [2, 1, 2, 5]);
        assert_eq!(segment_counts(&items, &parse("status:done")), [0, 0, 1, 1]);
        let columns = columns(&items, &Query::default());
        assert_eq!(columns.iter().map(|c| c.ids.len()).collect::<Vec<_>>(), [2, 1, 1, 1]);
        assert_eq!(columns[0].ids, ["t-5", "t-1"], "newest update first; unknown status is open");
        assert_eq!(progress(&items)["t-1"], (2, 4));
    }

    #[test]
    fn the_cursor_walks_the_visible_rows_and_folds_parents() {
        let items = items(&[("t-e", "", "open"), ("t-1", "t-e", "open"), ("t-2", "t-e", "open"), ("t-z", "", "open")]);
        let mut collapsed = HashSet::new();
        let rows_now = |collapsed: &HashSet<String>| rows(&items, Segment::All, &Query::default(), collapsed);
        // Roots newest first: t-z, t-e, then t-e's children.
        let rows = rows_now(&collapsed);
        assert_eq!(cursor_step(&rows, &collapsed, None, NavKey::Down), Nav::Move(0));
        assert_eq!(cursor_step(&rows, &collapsed, Some("t-z"), NavKey::Down), Nav::Move(1));
        assert_eq!(cursor_step(&rows, &collapsed, Some("t-e"), NavKey::Left), Nav::Fold(1, false));
        assert_eq!(cursor_step(&rows, &collapsed, Some("t-1"), NavKey::Left), Nav::Move(1), "Left on a leaf goes to its parent");
        assert_eq!(cursor_step(&rows, &collapsed, Some("t-2"), NavKey::Down), Nav::Stay, "clamped at the end");
        assert_eq!(cursor_step(&rows, &collapsed, Some("t-1"), NavKey::Enter), Nav::Activate(2));
        collapsed.insert("t-e".to_owned());
        let rows = rows_now(&collapsed);
        assert_eq!(cursor_step(&rows, &collapsed, Some("t-e"), NavKey::Right), Nav::Fold(1, true));
        assert_eq!(cursor_step(&rows, &collapsed, Some("t-1"), NavKey::Down), Nav::Move(0), "a cursor on a hidden row counts as none");
    }
}
