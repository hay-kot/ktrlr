//! What the list and board show, from the daemon's flat task map: Hive's
//! segments, its tree order and its status columns
//! (`cmd/desktop/frontend/src/lib/tasksPresentation.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::group::Display;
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
    /// Children drawn under it: the fold chevron's reason. Grouped, only the ones in its section.
    pub nested: usize,
    /// Grouped: the parent that sits in another section (or is filtered out), when this task is a top row because of it.
    pub outside_parent: Option<String>,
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
            out.push(Row { id: (*id).to_owned(), depth, children: index.kids(id).len(), nested: index.kids(id).len(), outside_parent: None, done, total });
            if !collapsed.contains(*id) {
                walk(id, depth + 1, index, visible, collapsed, out);
            }
        }
    }
    let mut out = Vec::new();
    walk("", 0, &index, &visible, collapsed, &mut out);
    out
}

/// The sections of a status-grouped list, in the order they show.
const SECTION_STATUSES: [&str; 4] = ["in_progress", "open", "done", "cancelled"];

/// The key `Display::folds` keeps a status section under.
pub fn section_key(status: &str) -> String {
    format!("status:{status}")
}

/// A section's band in a grouped list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// `Display::folds`' key: `status:done`.
    pub key: String,
    pub status: &'static str,
    /// Every task of the section, shown or folded away.
    pub count: usize,
    pub folded: bool,
}

/// One line of the list: a section's band, or a task row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Header(Header),
    Task(Row),
}

impl Line {
    /// What the keyboard cursor holds on this line: a task's id, or `group:<key>` for a band. A task
    /// id never starts with `group:`.
    pub fn id(&self) -> String {
        match self {
            Line::Header(header) => format!("{HEADER_PREFIX}{}", header.key),
            Line::Task(row) => row.id.clone(),
        }
    }
}

const HEADER_PREFIX: &str = "group:";

/// The section key a cursor id stands for, when it is a band's.
pub fn header_key(cursor: &str) -> Option<&str> {
    cursor.strip_prefix(HEADER_PREFIX)
}

/// The list as drawn: `rows` as one tree, or, grouped by status, a band per section with the tasks of that
/// status under it. A section holds the tasks that match the segment and the query themselves, so an
/// epic that only shows for its children in the ungrouped tree has no place here. A task shows under
/// its parent when the parent is in the same section; otherwise it is a top row of its own with
/// `outside_parent` set. Sections the segment cannot match are left out, and empty ones unless
/// `display.show_empty`. A folded section keeps its band and count only.
pub fn lines(items: &BTreeMap<String, Value>, segment: Segment, query: &Query, collapsed: &HashSet<String>, display: &Display) -> Vec<Line> {
    if !display.grouped() {
        return rows(items, segment, query, collapsed).into_iter().map(Line::Task).collect();
    }
    let index = Index::new(items);
    let mut out = Vec::new();
    for status in SECTION_STATUSES.into_iter().filter(|s| segment.matches(s)) {
        let members: HashSet<&str> =
            items.iter().filter(|(_, item)| section_of(text(item, "status")) == status && segment.matches(text(item, "status")) && query.matches(item)).map(|(id, _)| id.as_str()).collect();
        if members.is_empty() && !display.show_empty {
            continue;
        }
        let key = section_key(status);
        let folded = display.folded(&key);
        out.push(Line::Header(Header { key, status, count: members.len(), folded }));
        if folded {
            continue;
        }
        let has_parent_here = |id: &str| members.contains(text(&items[id], "parent_id"));
        let mut tops: Vec<&str> = members.iter().copied().filter(|id| !has_parent_here(id)).collect();
        tops.sort_by(|a, b| text(&items[*b], "created_at").cmp(text(&items[*a], "created_at")).then(b.cmp(a)));
        fn walk(id: &str, depth: usize, parent_elsewhere: bool, index: &Index, members: &HashSet<&str>, collapsed: &HashSet<String>, out: &mut Vec<Line>) {
            let (done, total) = index.counts(id);
            let kids: Vec<&str> = index.kids(id).iter().copied().filter(|k| members.contains(k)).collect();
            let parent = text(&index.items[id], "parent_id");
            let outside_parent = (parent_elsewhere && index.items.contains_key(parent)).then(|| parent.to_owned());
            out.push(Line::Task(Row { id: id.to_owned(), depth, children: index.kids(id).len(), nested: kids.len(), outside_parent, done, total }));
            if !collapsed.contains(id) {
                for kid in kids {
                    walk(kid, depth + 1, false, index, members, collapsed, out);
                }
            }
        }
        for top in tops {
            walk(top, 0, true, &index, &members, collapsed, &mut out);
        }
    }
    out
}

/// The section a status belongs to: an unknown one is open, as on the board.
fn section_of(status: &str) -> &str {
    if STATUSES.contains(&status) { status } else { "open" }
}

/// A visible line as the keyboard cursor sees it: a band or a task with children folds. In a grouped
/// list a task sits one level under its band, so Left on a top row goes up to the band.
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

/// Where `key` takes the cursor on `from` (a task id, or a band's `Line::id`) among the visible `lines`. A
/// `from` that is no longer visible counts as no cursor.
pub fn cursor_step(lines: &[Line], collapsed: &HashSet<String>, from: Option<&str>, key: NavKey) -> Nav {
    let grouped = lines.iter().any(|l| matches!(l, Line::Header(_)));
    let nav: Vec<NavRow> = lines
        .iter()
        .map(|line| match line {
            Line::Header(header) => NavRow { depth: 0, open: Some(!header.folded) },
            Line::Task(row) => NavRow { depth: row.depth + usize::from(grouped), open: (row.nested > 0).then(|| !collapsed.contains(&row.id)) },
        })
        .collect();
    let at = from.and_then(|id| lines.iter().position(|l| l.id() == id));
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
    use super::super::group::Group;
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
        let lines_now = |collapsed: &HashSet<String>| lines(&items, Segment::All, &Query::default(), collapsed, &Display::default());
        // Roots newest first: t-z, t-e, then t-e's children.
        let lines = lines_now(&collapsed);
        assert_eq!(cursor_step(&lines, &collapsed, None, NavKey::Down), Nav::Move(0));
        assert_eq!(cursor_step(&lines, &collapsed, Some("t-z"), NavKey::Down), Nav::Move(1));
        assert_eq!(cursor_step(&lines, &collapsed, Some("t-e"), NavKey::Left), Nav::Fold(1, false));
        assert_eq!(cursor_step(&lines, &collapsed, Some("t-1"), NavKey::Left), Nav::Move(1), "Left on a leaf goes to its parent");
        assert_eq!(cursor_step(&lines, &collapsed, Some("t-2"), NavKey::Down), Nav::Stay, "clamped at the end");
        assert_eq!(cursor_step(&lines, &collapsed, Some("t-1"), NavKey::Enter), Nav::Activate(2));
        collapsed.insert("t-e".to_owned());
        let lines = lines_now(&collapsed);
        assert_eq!(cursor_step(&lines, &collapsed, Some("t-e"), NavKey::Right), Nav::Fold(1, true));
        assert_eq!(cursor_step(&lines, &collapsed, Some("t-1"), NavKey::Down), Nav::Move(0), "a cursor on a hidden row counts as none");
    }

    fn by_status() -> Display {
        Display { group: Group::Status, ..Display::default() }
    }

    /// Every line as `key` for a band and `id/depth` for a task, to read a grouped list at a glance.
    fn shape(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|l| match l {
                Line::Header(h) => format!("[{}{}]", h.key, if h.folded { " folded" } else { "" }),
                Line::Task(r) => format!("{}/{}", r.id, r.depth),
            })
            .collect()
    }

    fn open_all() -> Display {
        let mut display = by_status();
        display.set_folded("status:done", false);
        display.set_folded("status:cancelled", false);
        display
    }

    #[test]
    fn sections_follow_in_progress_open_done_cancelled_and_hide_the_empty_ones() {
        let items = items(&[("t-d", "", "done"), ("t-o", "", "open"), ("t-c", "", "cancelled"), ("t-p", "", "in_progress")]);
        let all = |display: &Display| lines(&items, Segment::All, &Query::default(), &HashSet::new(), display);
        assert_eq!(shape(&all(&open_all())), ["[status:in_progress]", "t-p/0", "[status:open]", "t-o/0", "[status:done]", "t-d/0", "[status:cancelled]", "t-c/0"]);
        let few = self::items(&[("t-o", "", "open")]);
        let sparse = |display: &Display| shape(&lines(&few, Segment::All, &Query::default(), &HashSet::new(), display));
        assert_eq!(sparse(&by_status()), ["[status:open]", "t-o/0"], "empty sections are hidden");
        let show_empty = Display { show_empty: true, ..by_status() };
        assert_eq!(sparse(&show_empty), ["[status:in_progress]", "[status:open]", "t-o/0", "[status:done folded]", "[status:cancelled folded]"]);
        assert_eq!(shape(&lines(&few, Segment::All, &Query::default(), &HashSet::new(), &Display::default())), ["t-o/0"], "no group: the plain tree");
    }

    #[test]
    fn a_segment_filters_first_so_open_has_no_done_or_cancelled_sections() {
        let items = items(&[("t-d", "", "done"), ("t-o", "", "open"), ("t-c", "", "cancelled"), ("t-p", "", "in_progress"), ("t-w", "", "weird")]);
        let show_empty = Display { show_empty: true, ..open_all() };
        let shown = |segment| shape(&lines(&items, segment, &Query::default(), &HashSet::new(), &show_empty));
        assert_eq!(shown(Segment::Open), ["[status:in_progress]", "t-p/0", "[status:open]", "t-o/0"], "even with Show empty groups");
        assert_eq!(shown(Segment::Active), ["[status:in_progress]", "t-p/0"]);
        assert_eq!(shown(Segment::Done), ["[status:done]", "t-d/0", "[status:cancelled]", "t-c/0"]);
        assert_eq!(shown(Segment::All)[2..4], ["[status:open]", "t-w/0"], "an unknown status is open, newest first");
        let query = |text| lines(&items, Segment::All, &parse(text), &HashSet::new(), &open_all());
        assert_eq!(shape(&query("status:done")), ["[status:done]", "t-d/0"], "the query filters too");
    }

    #[test]
    fn a_child_nests_under_a_parent_in_its_section_and_stands_alone_under_one_in_another() {
        let items = items(&[("t-e", "", "in_progress"), ("t-a", "t-e", "in_progress"), ("t-b", "t-e", "open"), ("t-c", "t-b", "open"), ("t-x", "t-gone", "open")]);
        let display = open_all();
        let lines = lines(&items, Segment::All, &Query::default(), &HashSet::new(), &display);
        assert_eq!(shape(&lines), ["[status:in_progress]", "t-e/0", "t-a/1", "[status:open]", "t-x/0", "t-b/0", "t-c/1"]);
        let row = |id: &str| {
            lines.iter().find_map(|l| match l {
                Line::Task(r) if r.id == id => Some(r.clone()),
                _ => None,
            })
        };
        assert_eq!(row("t-b").unwrap().outside_parent.as_deref(), Some("t-e"), "its parent is in progress: a chip names it");
        assert_eq!(row("t-c").unwrap().outside_parent, None, "nested under t-b: no chip");
        assert_eq!(row("t-x").unwrap().outside_parent, None, "a parent that is gone is no parent");
        assert_eq!(row("t-e").unwrap().nested, 1, "t-b is in another section: one child shows under the epic");
        assert_eq!(row("t-e").unwrap().children, 2);
        // The parent filtered out by the segment: the child is a top row with the chip.
        let open_only = super::lines(&items, Segment::Active, &Query::default(), &HashSet::new(), &display);
        assert_eq!(shape(&open_only), ["[status:in_progress]", "t-e/0", "t-a/1"]);
        let done = self::items(&[("t-e", "", "done"), ("t-1", "t-e", "open")]);
        let under_done = lines_of(&done, Segment::Open, &display);
        assert_eq!(shape(&under_done), ["[status:open]", "t-1/0"]);
        assert!(matches!(&under_done[1], Line::Task(r) if r.outside_parent.as_deref() == Some("t-e")));
    }

    fn lines_of(items: &BTreeMap<String, Value>, segment: Segment, display: &Display) -> Vec<Line> {
        lines(items, segment, &Query::default(), &HashSet::new(), display)
    }

    #[test]
    fn done_and_cancelled_start_folded_a_fold_hides_the_tasks_and_keeps_the_count() {
        let items = items(&[("t-d", "", "done"), ("t-e", "", "done"), ("t-o", "", "open")]);
        let mut display = by_status();
        let folded = lines_of(&items, Segment::All, &display);
        assert_eq!(shape(&folded), ["[status:open]", "t-o/0", "[status:done folded]"]);
        assert!(matches!(&folded[2], Line::Header(h) if h.count == 2), "the count shows while folded");
        display.toggle_fold("status:done");
        assert_eq!(shape(&lines_of(&items, Segment::All, &display)), ["[status:open]", "t-o/0", "[status:done]", "t-e/0", "t-d/0"]);
        display.toggle_fold("status:open");
        assert_eq!(shape(&lines_of(&items, Segment::All, &display)), ["[status:open folded]", "[status:done]", "t-e/0", "t-d/0"]);
    }

    #[test]
    fn the_cursor_walks_bands_and_tasks_and_left_and_right_fold_a_band() {
        let items = items(&[("t-e", "", "open"), ("t-1", "t-e", "open"), ("t-d", "", "done")]);
        let mut display = by_status();
        let collapsed = HashSet::new();
        let lines = lines_of(&items, Segment::All, &display);
        assert_eq!(shape(&lines), ["[status:open]", "t-e/0", "t-1/1", "[status:done folded]"]);
        let step = |lines: &[Line], from: Option<&str>, key| cursor_step(lines, &collapsed, from, key);
        assert_eq!(step(&lines, None, NavKey::Down), Nav::Move(0), "the first key lands on the first band");
        assert_eq!(step(&lines, Some("group:status:open"), NavKey::Down), Nav::Move(1));
        assert_eq!(step(&lines, Some("t-1"), NavKey::Down), Nav::Move(3), "Down crosses into the next band");
        assert_eq!(step(&lines, Some("group:status:done"), NavKey::Up), Nav::Move(2));
        assert_eq!(step(&lines, Some("group:status:open"), NavKey::Left), Nav::Fold(0, false));
        assert_eq!(step(&lines, Some("group:status:open"), NavKey::Right), Nav::Move(1), "Right on an open band enters it");
        assert_eq!(step(&lines, Some("t-e"), NavKey::Left), Nav::Fold(1, false), "a task with children folds first");
        assert_eq!(step(&lines, Some("t-1"), NavKey::Left), Nav::Move(1));
        assert_eq!(step(&lines, Some("group:status:done"), NavKey::Right), Nav::Fold(3, true), "Right opens a folded band");
        assert_eq!(step(&lines, Some("group:status:done"), NavKey::Left), Nav::Stay);
        assert_eq!(step(&lines, Some("group:status:done"), NavKey::Enter), Nav::Activate(3));
        assert_eq!(header_key("group:status:done"), Some("status:done"));
        assert_eq!(header_key("t-1"), None);

        display.set_folded("status:open", true);
        let folded = lines_of(&items, Segment::All, &display);
        assert_eq!(step(&folded, Some("group:status:open"), NavKey::Right), Nav::Fold(0, true));
        assert_eq!(step(&folded, Some("group:status:open"), NavKey::Down), Nav::Move(1));
        let top = lines_of(&items, Segment::All, &open_all());
        assert_eq!(step(&top, Some("t-e"), NavKey::Left), Nav::Fold(1, false));
        let leaf = self::items(&[("t-o", "", "open")]);
        let leaf = lines_of(&leaf, Segment::All, &by_status());
        assert_eq!(step(&leaf, Some("t-o"), NavKey::Left), Nav::Move(0), "Left on a top row goes up to its band");
    }
}
