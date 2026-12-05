//! What the list and board show, from the daemon's flat task map: Hive's
//! segments, its tree order and its status columns
//! (`cmd/desktop/frontend/src/lib/tasksPresentation.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::query::{Query, STATUSES};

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
            list.sort_by(|a, b| text(&items[*a], "created_at").cmp(text(&items[*b], "created_at")).then(a.cmp(b)));
            // Roots newest first, children oldest first, as Hive orders them.
            if parent.is_empty() {
                list.reverse();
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
}
