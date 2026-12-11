//! What the list and board show, from the daemon's flat task map: Hive's
//! segments, its tree order and its status columns
//! (`cmd/desktop/frontend/src/lib/tasksPresentation.ts`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value;

use super::group::{Display, Group, Seed, Sort, SortBy, split_tag};
use super::query::{Query, STATUSES, assigned_session};
use crate::daemon::TaskGroups;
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
    /// Grouped: the key of the section this row is drawn in. A task with two values of a tag namespace
    /// is drawn in both, so its id alone does not say which row the keyboard is on. Empty ungrouped.
    pub section: String,
}

impl Row {
    /// What the keyboard cursor holds on this row, and the element id suffix that tells its copies apart:
    /// the task's id, with the section's key in front when the list is grouped.
    pub fn line_key(&self) -> String {
        if self.section.is_empty() { self.id.clone() } else { format!("{}{SECTION_SEPARATOR}{}", self.section, self.id) }
    }
}

/// Between a section's key and a task's id in a row's line key. A task id and a section key never hold it.
const SECTION_SEPARATOR: char = '\u{1f}';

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

    /// Puts every list of siblings in the column's order instead of the work order.
    fn sort(&mut self, sort: Sort, sessions: &BTreeMap<String, Value>) {
        for list in self.children.values_mut() {
            sort_by_column(list, self.items, sort, sessions);
        }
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
#[cfg(test)]
fn rows(items: &BTreeMap<String, Value>, segment: Segment, query: &Query, collapsed: &HashSet<String>) -> Vec<Row> {
    rows_of(&Index::new(items), segment, query, collapsed)
}

fn rows_of(index: &Index, segment: Segment, query: &Query, collapsed: &HashSet<String>) -> Vec<Row> {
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
        mark(root, index, segment, query, &mut visible);
    }
    fn walk(parent: &str, depth: usize, index: &Index, visible: &HashSet<&str>, collapsed: &HashSet<String>, out: &mut Vec<Row>) {
        for id in index.kids(parent).iter().filter(|id| visible.contains(**id)) {
            let (done, total) = index.counts(id);
            out.push(Row { id: (*id).to_owned(), depth, children: index.kids(id).len(), nested: index.kids(id).len(), outside_parent: None, done, total, section: String::new() });
            if !collapsed.contains(*id) {
                walk(id, depth + 1, index, visible, collapsed, out);
            }
        }
    }
    let mut out = Vec::new();
    walk("", 0, index, &visible, collapsed, &mut out);
    out
}

/// What a task shows in a sortable column, as it sorts: empty when it shows nothing there.
fn sort_value(items: &BTreeMap<String, Value>, id: &str, by: SortBy, sessions: &BTreeMap<String, Value>) -> String {
    let item = &items[id];
    match by {
        SortBy::Title => lowercase(text(item, "title")),
        SortBy::Status => SECTION_STATUSES.iter().position(|s| *s == section_of(text(item, "status"))).unwrap_or_default().to_string(),
        SortBy::Tags => {
            let mut tags: Vec<String> = item["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).map(lowercase).collect();
            tags.sort();
            tags.join(",")
        }
        SortBy::Parent => items.get(text(item, "parent_id")).map(|parent| lowercase(text(parent, "title"))).unwrap_or_default(),
        SortBy::Session => match assigned_session(item) {
            Some(_) => lowercase(&super::session_name(item, sessions)),
            None => String::new(),
        },
        SortBy::Updated => text(item, "updated_at").to_owned(),
    }
}

/// Orders siblings by a column. A task with nothing in the column goes last whichever way it sorts, as in a spreadsheet; ties
/// keep id order, so rows never trade places between renders.
pub fn sort_by_column(list: &mut Vec<&str>, items: &BTreeMap<String, Value>, sort: Sort, sessions: &BTreeMap<String, Value>) {
    let mut keyed: Vec<(String, &str)> = list.iter().map(|id| (sort_value(items, id, sort.by, sessions), *id)).collect();
    keyed.sort_by(|(a, a_id), (b, b_id)| {
        let by_value = if sort.descending { b.cmp(a) } else { a.cmp(b) };
        a.is_empty().cmp(&b.is_empty()).then(by_value).then(a_id.cmp(b_id))
    });
    *list = keyed.into_iter().map(|(_, id)| id).collect();
}

/// The status sections, in the order they show.
const SECTION_STATUSES: [&str; 4] = ["in_progress", "open", "done", "cancelled"];

/// The key `Display::folds` keeps a status section under.
pub fn section_key(status: &str) -> String {
    format!("status:{status}")
}

/// A section's band in a grouped list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// `Display::folds`' key: `status:done`, `tag:stage/review`, `repo:owner/name`, `machine:box`,
    /// `session:<id>` or `epic:<id>`; a group's none section has nothing after the colon or slash.
    pub key: String,
    pub label: String,
    /// Every task of the section, shown or folded away.
    pub count: usize,
    pub folded: bool,
    /// What the band's + puts on a new task.
    pub seed: Seed,
}

/// One line of the list: a section's band, or a task row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Header(Header),
    Task(Row),
}

impl Line {
    /// What the keyboard cursor holds on this line: a band's `group:<key>`, or a task row's `line_key`.
    /// A task id never starts with `group:`, and a section key never starts with it either.
    pub fn id(&self) -> String {
        match self {
            Line::Header(header) => format!("{HEADER_PREFIX}{}", header.key),
            Line::Task(row) => row.line_key(),
        }
    }
}

const HEADER_PREFIX: &str = "group:";

/// A tag value as a section header: `in-review` reads "In review". A declared label is shown as
/// written instead.
pub fn tag_label(value: &str) -> String {
    let spaced = value.replace(['-', '_'], " ");
    let mut chars = spaced.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The section key a cursor id stands for, when it is a band's.
#[cfg(test)]
fn header_key(cursor: &str) -> Option<&str> {
    cursor.strip_prefix(HEADER_PREFIX)
}

/// The line the cursor (or, failing that, the selection) is on: the line with exactly that id, else
/// the first row of that task. A selection is a task id, which says nothing about which copy of a task shown in two sections it means.
fn line_at(lines: &[Line], from: &str) -> Option<usize> {
    lines.iter().position(|l| l.id() == from).or_else(|| lines.iter().position(|l| matches!(l, Line::Task(row) if row.id == from)))
}

/// One section of a grouped list before its rows are laid out.
struct Section<'a> {
    key: String,
    label: String,
    seed: Seed,
    members: Vec<&'a str>,
    /// An epic section: its tasks are this epic's, so a top row under it names no parent.
    epic: Option<&'a str>,
    /// Shows without a task when `Show empty groups` is on.
    optional: bool,
    /// Always shows, with no task too: a value a machine declared for its tag namespace.
    declared: bool,
}

impl<'a> Section<'a> {
    fn new(key: String, label: impl Into<String>) -> Self {
        Section { key, label: label.into(), seed: Seed::default(), members: Vec::new(), epic: None, optional: false, declared: false }
    }

    fn seeded(mut self, seed: Seed) -> Self {
        self.seed = seed;
        self
    }
}

fn tags(item: &Value) -> impl Iterator<Item = &str> {
    item["tags"].as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn lowercase(text: &str) -> String {
    text.to_lowercase()
}

/// The sections of `group` over the tasks that match, in the order they show. A task shows in every
/// section it belongs to; the section for tasks with no value is last.
fn sections<'a>(items: &'a BTreeMap<String, Value>, group: &Group, matched: &[&'a str], segment: Segment, sessions: &BTreeMap<String, Value>, declared: &TaskGroups) -> Vec<Section<'a>> {
    let item = |id: &str| -> &'a Value { &items[id] };
    match group {
        Group::None => Vec::new(),
        Group::Status => SECTION_STATUSES
            .into_iter()
            .filter(|s| segment.matches(s))
            .map(|status| {
                let mut section = Section::new(section_key(status), super::status_label(status)).seeded(Seed {
                    status: (status != "open").then_some(status),
                    note: (status != "open").then(|| super::status_label(status).to_owned()),
                    ..Seed::default()
                });
                section.optional = true;
                section.members = matched.iter().copied().filter(|id| section_of(text(item(id), "status")) == status).collect();
                section
            })
            .collect(),
        Group::Tag(namespace) => {
            let record = declared.get(namespace).map(Vec::as_slice).unwrap_or_default();
            let mut lanes: Vec<Section> = record
                .iter()
                .map(|lane| {
                    let tag = format!("{namespace}/{}", lowercase(&lane.value));
                    let mut section = Section::new(format!("tag:{tag}"), lane.label.clone().unwrap_or_else(|| tag_label(&lane.value))).seeded(Seed {
                        note: Some(format!("tag {tag}")),
                        tag: Some(tag),
                        ..Seed::default()
                    });
                    section.declared = true;
                    section
                })
                .collect();
            let lane_of: HashMap<String, usize> = record.iter().enumerate().map(|(at, lane)| (lowercase(&lane.value), at)).collect();
            let mut values: BTreeMap<String, Section> = BTreeMap::new();
            let mut none = Section::new(format!("tag:{namespace}/"), format!("No {namespace}"));
            for &id in matched {
                let mut own = BTreeSet::new();
                for (found, value) in tags(item(id)).filter_map(split_tag) {
                    if found != *namespace || !own.insert(lowercase(value)) {
                        continue;
                    }
                    if let Some(&at) = lane_of.get(&lowercase(value)) {
                        lanes[at].members.push(id);
                        continue;
                    }
                    let tag = format!("{namespace}/{value}");
                    values
                        .entry(lowercase(value))
                        .or_insert_with(|| {
                            Section::new(format!("tag:{namespace}/{}", lowercase(value)), tag_label(value)).seeded(Seed { note: Some(format!("tag {tag}")), tag: Some(tag), ..Seed::default() })
                        })
                        .members
                        .push(id);
                }
                if own.is_empty() {
                    none.members.push(id);
                }
            }
            lanes.into_iter().chain(values.into_values()).chain((!none.members.is_empty()).then_some(none)).collect()
        }
        Group::Repo => {
            let mut repos: BTreeMap<String, Section> = BTreeMap::new();
            let mut none = Section::new("repo:".to_owned(), "No repo");
            for &id in matched {
                match text(item(id), "repo") {
                    "" => none.members.push(id),
                    repo => repos
                        .entry(lowercase(repo))
                        .or_insert_with(|| Section::new(format!("repo:{}", lowercase(repo)), repo).seeded(Seed { repo: Some(repo.to_owned()), note: Some(format!("repo {repo}")), ..Seed::default() }))
                        .members
                        .push(id),
                }
            }
            repos.into_values().chain((!none.members.is_empty()).then_some(none)).collect()
        }
        Group::Machine => {
            let mut machines: BTreeMap<(bool, String), Section> = BTreeMap::new();
            for &id in matched {
                let machine = crate::daemon::machine_of(item(id));
                let this = machine == crate::daemon::LOCAL_MACHINE;
                machines
                    .entry((!this, lowercase(machine)))
                    .or_insert_with(|| {
                        Section::new(format!("machine:{}", lowercase(machine)), super::machine_label(machine)).seeded(Seed {
                            machine: Some(machine.to_owned()),
                            note: Some(format!("on {}", super::machine_label(machine))),
                            ..Seed::default()
                        })
                    })
                    .members
                    .push(id);
            }
            machines.into_values().collect()
        }
        Group::Session => {
            let mut named: Vec<(String, Section)> = Vec::new();
            let mut none = Section::new("session:".to_owned(), "Unassigned");
            for &id in matched {
                let Some(session) = assigned_session(item(id)) else {
                    none.members.push(id);
                    continue;
                };
                match named.iter_mut().find(|(key, _)| *key == session) {
                    Some((_, section)) => section.members.push(id),
                    None => {
                        let name = super::session_name(item(id), sessions);
                        let mut section =
                            Section::new(format!("session:{session}"), name.clone()).seeded(Seed { note: Some(format!("for {name}")), session: Some(session.clone()), ..Seed::default() });
                        section.members.push(id);
                        named.push((session, section));
                    }
                }
            }
            named.sort_by_cached_key(|(key, section)| (lowercase(&section.label), key.clone()));
            named.into_iter().map(|(_, section)| section).chain((!none.members.is_empty()).then_some(none)).collect()
        }
        Group::Epic => {
            let root_of = |id: &'a str| -> &'a str {
                let mut at = id;
                // A parent cycle cannot hang it: the walk is as long as the list at most.
                for _ in 0..items.len() {
                    let parent = parent_key(items, at);
                    if parent.is_empty() {
                        break;
                    }
                    at = parent;
                }
                at
            };
            let mut epics: BTreeMap<&str, Section> = BTreeMap::new();
            let mut none = Section::new("epic:".to_owned(), "No epic");
            for &id in matched {
                let root = root_of(id);
                let is_epic = |id: &str| text(item(id), "type") == "epic";
                if root == id && is_epic(id) {
                    epics.entry(id).or_insert_with(|| epic_section(items, id));
                } else if is_epic(root) {
                    epics.entry(root).or_insert_with(|| epic_section(items, root)).members.push(id);
                } else {
                    none.members.push(id);
                }
            }
            let mut list: Vec<Section> = epics.into_values().collect();
            list.sort_by(|a, b| {
                let (a, b) = (a.epic.unwrap_or_default(), b.epic.unwrap_or_default());
                text(item(b), "created_at").cmp(text(item(a), "created_at")).then(b.cmp(a))
            });
            list.extend((!none.members.is_empty()).then_some(none));
            list
        }
    }
}

/// The id of `id`'s parent as the map keys it.
fn parent_key<'a>(items: &'a BTreeMap<String, Value>, id: &str) -> &'a str {
    items.get_key_value(text(&items[id], "parent_id")).map_or("", |(key, _)| key.as_str())
}

fn epic_section<'a>(items: &'a BTreeMap<String, Value>, id: &'a str) -> Section<'a> {
    let (key, _) = items.get_key_value(id).expect("an epic of the list");
    let title = text(&items[id], "title");
    let mut section = Section::new(format!("epic:{key}"), if title.is_empty() { id } else { title }).seeded(Seed { parent: Some(id.to_owned()), ..Seed::default() });
    section.epic = Some(key.as_str());
    section
}

/// The ids of the tasks the segment and the query let through.
fn matching<'a>(items: &'a BTreeMap<String, Value>, segment: Segment, query: &Query) -> Vec<&'a str> {
    items.iter().filter(|(_, item)| segment.matches(text(item, "status")) && query.matches(item)).map(|(id, _)| id.as_str()).collect()
}

/// The sections the list draws as bands and the board as columns: every section of the display's group
/// that has a task, plus the ones that show empty (a status when `Show empty groups` is on, a declared tag
/// value, an epic that matches itself).
fn shown_sections<'a>(items: &'a BTreeMap<String, Value>, segment: Segment, query: &Query, display: &Display, sessions: &BTreeMap<String, Value>, declared: &TaskGroups) -> Vec<Section<'a>> {
    let matched = matching(items, segment, query);
    let matched_set: HashSet<&str> = matched.iter().copied().collect();
    sections(items, &display.group, &matched, segment, sessions, declared)
        .into_iter()
        .filter(|section| {
            let own_epic = section.epic.is_some_and(|epic| matched_set.contains(epic));
            !section.members.is_empty() || (section.optional && display.show_empty) || section.declared || own_epic
        })
        .collect()
}

/// The list as drawn: `rows` as one tree, or, grouped, a band per section with its tasks under it.
/// A section holds the tasks that match the segment and the query themselves, so an epic that only
/// shows for its children in the ungrouped tree has no place here. A task shows under its parent when
/// the parent is in the same section; otherwise it is a top row of its own with `outside_parent` set.
/// Status sections the segment cannot match are left out, and empty ones unless `display.show_empty`.
/// A folded section keeps its band and count only. `sessions` are the daemon's, for the session group's names. A tag namespace a machine
/// declared (`declared`) has a section for each declared value, in its order, even with no task.
pub fn lines(items: &BTreeMap<String, Value>, segment: Segment, query: &Query, collapsed: &HashSet<String>, display: &Display, sessions: &BTreeMap<String, Value>, declared: &TaskGroups) -> Vec<Line> {
    let mut index = Index::new(items);
    if let Some(sort) = display.sort {
        index.sort(sort, sessions);
    }
    if !display.grouped() {
        return rows_of(&index, segment, query, collapsed).into_iter().map(Line::Task).collect();
    }
    let mut out = Vec::new();
    for section in shown_sections(items, segment, query, display, sessions, declared) {
        let folded = display.folded(&section.key);
        out.push(Line::Header(Header { key: section.key.clone(), label: section.label.clone(), count: section.members.len(), folded, seed: section.seed.clone() }));
        if folded {
            continue;
        }
        let members: HashSet<&str> = section.members.iter().copied().collect();
        let mut tops: Vec<&str> = section.members.iter().copied().filter(|id| !members.contains(text(&items[*id], "parent_id"))).collect();
        if let Some(sort) = display.sort {
            sort_by_column(&mut tops, items, sort, sessions);
        } else if section.epic.is_some() {
            work_order(&mut tops, items);
        } else {
            tops.sort_by(|a, b| text(&items[*b], "created_at").cmp(text(&items[*a], "created_at")).then(b.cmp(a)));
        }
        struct Walk<'a, 'b> {
            index: &'b Index<'a>,
            members: &'b HashSet<&'a str>,
            collapsed: &'b HashSet<String>,
            section: &'b str,
            epic: Option<&'b str>,
        }
        fn walk(at: &Walk, id: &str, depth: usize, top: bool, out: &mut Vec<Line>) {
            let (done, total) = at.index.counts(id);
            let kids: Vec<&str> = at.index.kids(id).iter().copied().filter(|k| at.members.contains(k)).collect();
            let parent = text(&at.index.items[id], "parent_id");
            let outside_parent = (top && at.index.items.contains_key(parent) && Some(parent) != at.epic).then(|| parent.to_owned());
            out.push(Line::Task(Row { id: id.to_owned(), depth, children: at.index.kids(id).len(), nested: kids.len(), outside_parent, done, total, section: at.section.to_owned() }));
            if !at.collapsed.contains(id) {
                for kid in kids {
                    walk(at, kid, depth + 1, false, out);
                }
            }
        }
        let at = Walk { index: &index, members: &members, collapsed, section: &section.key, epic: section.epic };
        for top in tops {
            walk(&at, top, 0, true, &mut out);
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

/// Where `key` takes the cursor on `from` (a `Line::id`, or a task id for a selection) among the visible `lines`. A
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
    let at = from.and_then(|id| line_at(lines, id));
    step(at, key, &nav, PAGE, Edge::Clamp)
}

/// One board column.
pub struct Column {
    pub status: &'static str,
    pub ids: Vec<String>,
}

/// One board column: a status's, or a section of the display's group.
pub struct BoardColumn {
    /// The section's key as the list's band has it (`status:done`, `tag:stage/review`); a drop names its source and target by it.
    pub key: String,
    pub label: String,
    /// The status a status column stands for, which draws its icon.
    pub status: Option<&'static str>,
    pub ids: Vec<String>,
    /// The tag a card dropped here gets (`stage/review`), for the empty column's drop hint.
    pub tag: Option<String>,
}

/// The board's columns. With no group or the status group they are the status columns, as ever. Any
/// other group gives the list's own sections (`shown_sections`) in the list's order, each card list
/// most recently updated first; a task with two values is a card in both columns.
pub fn board_columns(items: &BTreeMap<String, Value>, segment: Segment, query: &Query, display: &Display, sessions: &BTreeMap<String, Value>, declared: &TaskGroups) -> Vec<BoardColumn> {
    if matches!(display.group, Group::None | Group::Status) {
        return columns(items, query)
            .into_iter()
            .map(|c| BoardColumn { key: section_key(c.status), label: super::status_label(c.status).to_owned(), status: Some(c.status), ids: c.ids, tag: None })
            .collect();
    }
    shown_sections(items, segment, query, display, sessions, declared)
        .into_iter()
        .map(|section| {
            let mut ids: Vec<String> = section.members.iter().map(|id| (*id).to_owned()).collect();
            ids.sort_by(|a, b| text(&items[b], "updated_at").cmp(text(&items[a], "updated_at")).then(a.cmp(b)));
            BoardColumn { key: section.key, label: section.label, status: None, ids, tag: section.seed.tag }
        })
        .collect()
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
    use super::super::group::{Group, Seed, Sort, SortBy};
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

    fn sorted(items: &BTreeMap<String, Value>, by: SortBy, descending: bool) -> Vec<(String, usize)> {
        let display = Display { sort: Some(Sort { by, descending }), ..Display::default() };
        lines(items, Segment::All, &Query::default(), &HashSet::new(), &display, &BTreeMap::new(), &TaskGroups::new())
            .into_iter()
            .filter_map(|line| match line {
                Line::Task(row) => Some((row.id, row.depth)),
                Line::Header(_) => None,
            })
            .collect()
    }

    fn owned(list: &[(&str, usize)]) -> Vec<(String, usize)> {
        list.iter().map(|(id, depth)| ((*id).to_owned(), *depth)).collect()
    }

    #[test]
    fn a_column_sort_orders_siblings_at_every_level_and_keeps_the_tree() {
        let list = items(&[("t-b", "", "open"), ("t-a", "", "in_progress"), ("t-c", "t-b", "done"), ("t-d", "t-b", "open")]);
        assert_eq!(sorted(&list, SortBy::Title, false), owned(&[("t-a", 0), ("t-b", 0), ("t-c", 1), ("t-d", 1)]));
        assert_eq!(sorted(&list, SortBy::Title, true), owned(&[("t-b", 0), ("t-d", 1), ("t-c", 1), ("t-a", 0)]));
        assert_eq!(sorted(&list, SortBy::Status, false), owned(&[("t-a", 0), ("t-b", 0), ("t-d", 1), ("t-c", 1)]), "in progress, open, then finished, as the status sections go");
    }

    #[test]
    fn a_task_with_nothing_in_the_sorted_column_goes_last_either_way() {
        let mut list = items(&[("t-a", "", "open"), ("t-b", "", "open"), ("t-c", "", "open")]);
        list.get_mut("t-b").unwrap()["tags"] = json!(["stage/review"]);
        list.get_mut("t-c").unwrap()["tags"] = json!(["Area/UI"]);
        assert_eq!(sorted(&list, SortBy::Tags, false), owned(&[("t-c", 0), ("t-b", 0), ("t-a", 0)]), "tags compare without case");
        assert_eq!(sorted(&list, SortBy::Tags, true), owned(&[("t-b", 0), ("t-c", 0), ("t-a", 0)]));
        assert_eq!(sorted(&list, SortBy::Session, true), owned(&[("t-a", 0), ("t-b", 0), ("t-c", 0)]), "all empty: id order");
    }

    #[test]
    fn a_grouped_list_sorts_inside_each_section() {
        let list = items(&[("t-1", "", "open"), ("t-2", "", "open"), ("t-3", "", "in_progress")]);
        let display = Display { group: Group::Status, sort: Some(Sort { by: SortBy::Updated, descending: false }), ..Display::default() };
        let shown: Vec<String> = lines(&list, Segment::All, &Query::default(), &HashSet::new(), &display, &BTreeMap::new(), &TaskGroups::new()).iter().map(Line::id).collect();
        assert_eq!(shown, ["group:status:in_progress", "status:in_progress\u{1f}t-3", "group:status:open", "status:open\u{1f}t-1", "status:open\u{1f}t-2"], "oldest first inside Open");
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
        let lines_now = |collapsed: &HashSet<String>| lines(&items, Segment::All, &Query::default(), collapsed, &Display::default(), &BTreeMap::new(), &TaskGroups::new());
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
        let all = |display: &Display| lines(&items, Segment::All, &Query::default(), &HashSet::new(), display, &BTreeMap::new(), &TaskGroups::new());
        assert_eq!(shape(&all(&open_all())), ["[status:in_progress]", "t-p/0", "[status:open]", "t-o/0", "[status:done]", "t-d/0", "[status:cancelled]", "t-c/0"]);
        let few = self::items(&[("t-o", "", "open")]);
        let sparse = |display: &Display| shape(&lines(&few, Segment::All, &Query::default(), &HashSet::new(), display, &BTreeMap::new(), &TaskGroups::new()));
        assert_eq!(sparse(&by_status()), ["[status:open]", "t-o/0"], "empty sections are hidden");
        let show_empty = Display { show_empty: true, ..by_status() };
        assert_eq!(sparse(&show_empty), ["[status:in_progress]", "[status:open]", "t-o/0", "[status:done folded]", "[status:cancelled folded]"]);
        assert_eq!(shape(&lines(&few, Segment::All, &Query::default(), &HashSet::new(), &Display::default(), &BTreeMap::new(), &TaskGroups::new())), ["t-o/0"], "no group: the plain tree");
    }

    #[test]
    fn a_segment_filters_first_so_open_has_no_done_or_cancelled_sections() {
        let items = items(&[("t-d", "", "done"), ("t-o", "", "open"), ("t-c", "", "cancelled"), ("t-p", "", "in_progress"), ("t-w", "", "weird")]);
        let show_empty = Display { show_empty: true, ..open_all() };
        let shown = |segment| shape(&lines(&items, segment, &Query::default(), &HashSet::new(), &show_empty, &BTreeMap::new(), &TaskGroups::new()));
        assert_eq!(shown(Segment::Open), ["[status:in_progress]", "t-p/0", "[status:open]", "t-o/0"], "even with Show empty groups");
        assert_eq!(shown(Segment::Active), ["[status:in_progress]", "t-p/0"]);
        assert_eq!(shown(Segment::Done), ["[status:done]", "t-d/0", "[status:cancelled]", "t-c/0"]);
        assert_eq!(shown(Segment::All)[2..4], ["[status:open]", "t-w/0"], "an unknown status is open, newest first");
        let query = |text| lines(&items, Segment::All, &parse(text), &HashSet::new(), &open_all(), &BTreeMap::new(), &TaskGroups::new());
        assert_eq!(shape(&query("status:done")), ["[status:done]", "t-d/0"], "the query filters too");
    }

    #[test]
    fn a_child_nests_under_a_parent_in_its_section_and_stands_alone_under_one_in_another() {
        let items = items(&[("t-e", "", "in_progress"), ("t-a", "t-e", "in_progress"), ("t-b", "t-e", "open"), ("t-c", "t-b", "open"), ("t-x", "t-gone", "open")]);
        let display = open_all();
        let lines = lines(&items, Segment::All, &Query::default(), &HashSet::new(), &display, &BTreeMap::new(), &TaskGroups::new());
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
        let open_only = super::lines(&items, Segment::Active, &Query::default(), &HashSet::new(), &display, &BTreeMap::new(), &TaskGroups::new());
        assert_eq!(shape(&open_only), ["[status:in_progress]", "t-e/0", "t-a/1"]);
        let done = self::items(&[("t-e", "", "done"), ("t-1", "t-e", "open")]);
        let under_done = lines_of(&done, Segment::Open, &display);
        assert_eq!(shape(&under_done), ["[status:open]", "t-1/0"]);
        assert!(matches!(&under_done[1], Line::Task(r) if r.outside_parent.as_deref() == Some("t-e")));
    }

    fn lines_of(items: &BTreeMap<String, Value>, segment: Segment, display: &Display) -> Vec<Line> {
        lines(items, segment, &Query::default(), &HashSet::new(), display, &BTreeMap::new(), &TaskGroups::new())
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

    /// Sets fields on a task of `items`, to give it tags, a repo, a machine or a session.
    fn with(mut items: BTreeMap<String, Value>, id: &str, fields: Value) -> BTreeMap<String, Value> {
        for (key, value) in fields.as_object().unwrap() {
            items.get_mut(id).unwrap()[key] = value.clone();
        }
        items
    }

    fn grouped(items: &BTreeMap<String, Value>, group: Group, sessions: &BTreeMap<String, Value>) -> Vec<Line> {
        lines(items, Segment::All, &Query::default(), &HashSet::new(), &Display { group, ..Display::default() }, sessions, &TaskGroups::new())
    }

    fn headers(lines: &[Line]) -> Vec<(String, String, usize)> {
        lines.iter().filter_map(|l| if let Line::Header(h) = l { Some((h.key.clone(), h.label.clone(), h.count)) } else { None }).collect()
    }

    fn tag_stage() -> Group {
        Group::Tag("stage".into())
    }

    #[test]
    fn a_tag_namespace_has_a_section_per_value_by_name_and_no_stage_last() {
        let items = items(&[("t-1", "", "open"), ("t-2", "", "open"), ("t-3", "", "open"), ("t-4", "", "open"), ("t-5", "", "open")]);
        let items = with(items, "t-1", json!({"tags": ["stage/review", "ui"]}));
        let items = with(items, "t-2", json!({"tags": ["Stage/Backlog"]}));
        let items = with(items, "t-3", json!({"tags": ["stage/REVIEW"]}));
        let items = with(items, "t-4", json!({"tags": ["area/ui"]}));
        let lines = grouped(&items, tag_stage(), &BTreeMap::new());
        assert_eq!(
            headers(&lines),
            [("tag:stage/backlog".to_owned(), "Backlog".to_owned(), 1), ("tag:stage/review".to_owned(), "Review".to_owned(), 2), ("tag:stage/".to_owned(), "No stage".to_owned(), 2)],
            "by name without case, the label from the first spelling with a capital, the tasks with no stage (t-4, t-5) last"
        );
        assert_eq!(shape(&lines), ["[tag:stage/backlog]", "t-2/0", "[tag:stage/review]", "t-3/0", "t-1/0", "[tag:stage/]", "t-5/0", "t-4/0"]);
        let other = grouped(&items, Group::Tag("area".into()), &BTreeMap::new());
        assert_eq!(headers(&other).iter().map(|h| h.1.as_str()).collect::<Vec<_>>(), ["Ui", "No area"]);
        let nothing = grouped(&self::items(&[("t-1", "", "open")]), tag_stage(), &BTreeMap::new());
        assert_eq!(shape(&nothing), ["[tag:stage/]", "t-1/0"], "a namespace nobody uses is one section of everything");
        assert!(headers(&grouped(&BTreeMap::new(), tag_stage(), &BTreeMap::new())).is_empty(), "no tasks: no sections");
    }

    #[test]
    fn a_task_with_two_values_of_one_namespace_shows_in_both_sections_as_the_same_task() {
        let items = items(&[("t-1", "", "open"), ("t-2", "", "open")]);
        let items = with(items, "t-1", json!({"tags": ["stage/review", "stage/blocked", "STAGE/Review"]}));
        let lines = grouped(&items, tag_stage(), &BTreeMap::new());
        assert_eq!(shape(&lines), ["[tag:stage/blocked]", "t-1/0", "[tag:stage/review]", "t-1/0", "[tag:stage/]", "t-2/0"], "the same value twice is one section");
        let counts: Vec<usize> = headers(&lines).iter().map(|h| h.2).collect();
        assert_eq!(counts, [1, 1, 1]);
        let (a, b) = (lines[1].id(), lines[3].id());
        assert_ne!(a, b, "the cursor tells the two rows apart");
        let rows: Vec<&Row> = lines.iter().filter_map(|l| if let Line::Task(r) = l { Some(r) } else { None }).collect();
        assert_eq!((rows[0].id.as_str(), rows[1].id.as_str()), ("t-1", "t-1"), "but they are one task: selecting uses the id");
    }

    #[test]
    fn the_cursor_walks_a_task_shown_twice_row_by_row() {
        let items = with(items(&[("t-1", "", "open"), ("t-2", "", "open")]), "t-1", json!({"tags": ["stage/a", "stage/b"]}));
        let lines = grouped(&items, tag_stage(), &BTreeMap::new());
        assert_eq!(shape(&lines), ["[tag:stage/a]", "t-1/0", "[tag:stage/b]", "t-1/0", "[tag:stage/]", "t-2/0"]);
        let collapsed = HashSet::new();
        let step = |from: Option<&str>, key| cursor_step(&lines, &collapsed, from, key);
        let first = lines[1].id();
        let second = lines[3].id();
        assert_eq!(step(Some(&first), NavKey::Down), Nav::Move(2), "from the first copy Down goes to the next band");
        assert_eq!(step(Some(&second), NavKey::Down), Nav::Move(4), "from the second copy Down goes on, not back");
        assert_eq!(step(Some(&second), NavKey::Up), Nav::Move(2));
        assert_eq!(step(Some(&second), NavKey::Left), Nav::Move(2), "Left goes to the band the second copy is under");
        assert_eq!(step(Some(&second), NavKey::Enter), Nav::Activate(3));
        assert_eq!(step(Some("t-1"), NavKey::Down), Nav::Move(2), "a selection (a bare id) starts at the first copy");
        assert_eq!(step(Some("t-2"), NavKey::Up), Nav::Move(4));
        assert_eq!(header_key(&first), None);
    }

    #[test]
    fn a_child_in_another_tag_section_is_a_top_row_with_its_parent_chip() {
        let items = items(&[("t-e", "", "open"), ("t-a", "t-e", "open"), ("t-b", "t-e", "open")]);
        let items = with(with(with(items, "t-e", json!({"tags": ["stage/doing"]})), "t-a", json!({"tags": ["stage/doing"]})), "t-b", json!({"tags": ["stage/review"]}));
        let lines = grouped(&items, tag_stage(), &BTreeMap::new());
        assert_eq!(shape(&lines), ["[tag:stage/doing]", "t-e/0", "t-a/1", "[tag:stage/review]", "t-b/0"]);
        assert!(matches!(&lines[4], Line::Task(r) if r.outside_parent.as_deref() == Some("t-e")));
        assert!(matches!(&lines[2], Line::Task(r) if r.outside_parent.is_none()));
    }

    #[test]
    fn repo_and_machine_sections_are_by_name_with_no_repo_last_and_this_computer_first() {
        let items = items(&[("t-1", "", "open"), ("t-2", "", "open"), ("t-3", "", "open"), ("t-4", "", "open")]);
        let items = with(items, "t-1", json!({"repo": "org/zeta", "machine": "box"}));
        let items = with(items, "t-2", json!({"repo": "Org/Alpha", "machine": "local"}));
        let items = with(items, "t-3", json!({"repo": "org/alpha", "machine": "attic"}));
        let repos = grouped(&items, Group::Repo, &BTreeMap::new());
        assert_eq!(headers(&repos), [("repo:org/alpha".into(), "Org/Alpha".into(), 2), ("repo:org/zeta".into(), "org/zeta".into(), 1), ("repo:".into(), "No repo".into(), 1)]);
        let seeds: Vec<Option<String>> = repos.iter().filter_map(|l| if let Line::Header(h) = l { Some(h.seed.repo.clone()) } else { None }).collect();
        assert_eq!(seeds, [Some("Org/Alpha".into()), Some("org/zeta".into()), None]);
        let machines = grouped(&items, Group::Machine, &BTreeMap::new());
        assert_eq!(
            headers(&machines),
            [("machine:local".into(), "This computer".into(), 2), ("machine:attic".into(), "attic".into(), 1), ("machine:box".into(), "box".into(), 1)],
            "t-4 has no machine: local"
        );
    }

    #[test]
    fn session_sections_are_by_name_with_unassigned_last_and_a_plus_that_assigns() {
        let items = items(&[("t-1", "", "open"), ("t-2", "", "open"), ("t-3", "", "open"), ("t-4", "", "open")]);
        let items = with(items, "t-1", json!({"session_id": "s-b"}));
        let items = with(items, "t-2", json!({"session_id": "s-a"}));
        let items = with(items, "t-3", json!({"session_id": "s-gone", "machine": "box"}));
        let sessions: BTreeMap<String, Value> =
            [("s-a".to_owned(), json!({"id": "s-a", "name": "zulu", "state": "active"})), ("s-b".to_owned(), json!({"id": "s-b", "name": "alpha", "state": "active"}))].into();
        let lines = grouped(&items, Group::Session, &sessions);
        assert_eq!(
            headers(&lines),
            [("session:s-b".into(), "alpha".into(), 1), ("session:box/s-gone".into(), "s-gone".into(), 1), ("session:s-a".into(), "zulu".into(), 1), ("session:".into(), "Unassigned".into(), 1)],
            "by name; a session the app has no row for shows its id"
        );
        let Line::Header(first) = &lines[0] else { panic!() };
        assert_eq!(first.seed.session.as_deref(), Some("s-b"));
        let Line::Header(remote) = &lines[2] else { panic!() };
        assert_eq!(remote.seed.session.as_deref(), Some("box/s-gone"), "another machine's session is qualified, as the Assign menu has it");
        let Line::Header(none) = lines.iter().rev().find(|l| matches!(l, Line::Header(_))).unwrap() else { panic!() };
        assert_eq!(none.seed, Seed::default(), "Unassigned makes a plain task");
    }

    #[test]
    fn an_epic_is_a_section_of_its_descendants_newest_first_and_the_rest_are_in_no_epic() {
        let items = items(&[
            ("t-old", "", "open"),
            ("t-o1", "t-old", "open"),
            ("t-new", "", "open"),
            ("t-n1", "t-new", "open"),
            ("t-n2", "t-n1", "open"),
            ("t-lone", "", "open"),
            ("t-l1", "t-lone", "open"),
            ("t-empty", "", "open"),
        ]);
        let items = ["t-old", "t-new", "t-empty"].into_iter().fold(items, |items, id| with(items, id, json!({"type": "epic"})));
        let items = ["t-o1", "t-n1", "t-n2", "t-lone", "t-l1"].into_iter().fold(items, |items, id| with(items, id, json!({"type": "task"})));
        let lines = grouped(&items, Group::Epic, &BTreeMap::new());
        assert_eq!(
            shape(&lines),
            ["[epic:t-empty]", "[epic:t-new]", "t-n1/0", "t-n2/1", "[epic:t-old]", "t-o1/0", "[epic:]", "t-lone/0", "t-l1/1"],
            "the epic row is the band, not a row; newest epic first; a tree outside any epic keeps its shape under No epic"
        );
        assert_eq!(headers(&lines).iter().map(|h| (h.1.as_str(), h.2)).collect::<Vec<_>>(), [("title t-empty", 0), ("title t-new", 2), ("title t-old", 1), ("No epic", 2)]);
        let Line::Header(band) = &lines[1] else { panic!() };
        assert_eq!(band.seed.parent.as_deref(), Some("t-new"), "its + makes a child of the epic");
        assert!(matches!(&lines[2], Line::Task(r) if r.outside_parent.is_none()), "a child of the epic names no parent: the band does");
        // A segment that leaves out the epic itself still shows its open children under its band.
        let done = with(items.clone(), "t-old", json!({"status": "done"}));
        let open = super::lines(&done, Segment::Open, &Query::default(), &HashSet::new(), &Display { group: Group::Epic, ..Display::default() }, &BTreeMap::new(), &TaskGroups::new());
        assert!(shape(&open).contains(&"[epic:t-old]".to_owned()));
        // The query narrows the children; an epic with none left and itself not matching has no band.
        let narrowed = super::lines(&items, Segment::All, &parse("t-n2"), &HashSet::new(), &Display { group: Group::Epic, ..Display::default() }, &BTreeMap::new(), &TaskGroups::new());
        assert_eq!(shape(&narrowed), ["[epic:t-new]", "t-n2/0"]);
        assert!(matches!(&narrowed[1], Line::Task(r) if r.outside_parent.as_deref() == Some("t-n1")), "its parent is filtered out: the chip names it");
    }

    #[test]
    fn only_status_sections_start_folded_and_only_done_and_cancelled() {
        let items = with(items(&[("t-1", "", "done")]), "t-1", json!({"tags": ["stage/done"], "repo": "a/b"}));
        for group in [tag_stage(), Group::Repo, Group::Machine, Group::Session, Group::Epic] {
            assert!(!matches!(grouped(&items, group, &BTreeMap::new())[0], Line::Header(Header { folded: true, .. })), "a done task does not fold its section outside a status group");
        }
        assert!(matches!(grouped(&items, Group::Status, &BTreeMap::new())[0], Line::Header(Header { folded: true, .. })));
        let mut display = Display { group: tag_stage(), ..Display::default() };
        display.toggle_fold("tag:stage/done");
        assert!(display.folded("tag:stage/done"), "folds are kept by section key");
    }

    #[test]
    fn a_status_sections_plus_sets_its_status_and_the_others_none() {
        let lines = grouped(&items(&[("t-1", "", "open")]), Group::Status, &BTreeMap::new());
        let Line::Header(open) = &lines[0] else { panic!() };
        assert_eq!(open.seed, Seed::default(), "open is what a new task is");
        let done = lines_of(&items(&[("t-1", "", "done")]), Segment::All, &Display { group: Group::Status, show_empty: true, ..Display::default() });
        let seeds: Vec<(Option<&str>, Option<&str>)> = done.iter().filter_map(|l| if let Line::Header(h) = l { Some((h.seed.status, h.seed.note.as_deref())) } else { None }).collect();
        assert_eq!(seeds, [(Some("in_progress"), Some("In Progress")), (None, None), (Some("done"), Some("Done")), (Some("cancelled"), Some("Cancelled"))]);
        let tagged = grouped(&with(items(&[("t-1", "", "open")]), "t-1", json!({"tags": ["stage/Review"]})), tag_stage(), &BTreeMap::new());
        let Line::Header(review) = &tagged[0] else { panic!() };
        assert_eq!((review.seed.tag.as_deref(), review.seed.note.as_deref()), (Some("stage/Review"), Some("tag stage/Review")));
    }
    #[test]
    fn a_tag_value_reads_as_a_header_with_a_capital_and_spaces() {
        assert_eq!([tag_label("in-review"), tag_label("needs_info"), tag_label("pr"), tag_label("")], ["In review", "Needs info", "Pr", ""]);
    }

    fn declared(values: &[(&str, Option<&str>)]) -> TaskGroups {
        let lanes = values.iter().map(|(value, label)| crate::daemon::DeclaredValue { value: (*value).to_owned(), label: label.map(str::to_owned) }).collect();
        [("stage".to_owned(), lanes)].into()
    }

    fn grouped_declared(items: &BTreeMap<String, Value>, declared: &TaskGroups) -> Vec<Line> {
        lines(items, Segment::All, &Query::default(), &HashSet::new(), &Display { group: tag_stage(), ..Display::default() }, &BTreeMap::new(), declared)
    }

    #[test]
    fn a_declared_namespace_shows_its_values_in_order_with_labels_and_empty_lanes_faded() {
        let items = items(&[("t-1", "", "open"), ("t-2", "", "open"), ("t-3", "", "open"), ("t-4", "", "open"), ("t-5", "", "open")]);
        let items = with(items, "t-1", json!({"tags": ["stage/review"]}));
        let items = with(items, "t-2", json!({"tags": ["Stage/Doing"]}));
        let items = with(items, "t-3", json!({"tags": ["stage/zzz"]}));
        let items = with(items, "t-4", json!({"tags": ["stage/Aaa"]}));
        let record = declared(&[("todo", Some("To do")), ("doing", None), ("review", Some("In review")), ("done", None)]);
        let lines = grouped_declared(&items, &record);
        assert_eq!(
            headers(&lines),
            [
                ("tag:stage/todo".to_owned(), "To do".to_owned(), 0),
                ("tag:stage/doing".to_owned(), "Doing".to_owned(), 1),
                ("tag:stage/review".to_owned(), "In review".to_owned(), 1),
                ("tag:stage/done".to_owned(), "Done".to_owned(), 0),
                ("tag:stage/aaa".to_owned(), "Aaa".to_owned(), 1),
                ("tag:stage/zzz".to_owned(), "Zzz".to_owned(), 1),
                ("tag:stage/".to_owned(), "No stage".to_owned(), 1),
            ],
            "declared order and labels (a lane with none shows its value made readable), then undeclared values by name, then no stage"
        );
        let Line::Header(todo) = &lines[0] else { panic!() };
        assert_eq!((todo.seed.tag.as_deref(), todo.count, todo.folded), (Some("stage/todo"), 0, false), "an empty lane takes a new task with its tag");
    }

    #[test]
    fn declared_lanes_show_with_no_tasks_at_all_and_whatever_show_empty_says() {
        let record = declared(&[("todo", None), ("done", None)]);
        let none = BTreeMap::new();
        assert_eq!(shape(&grouped_declared(&none, &record)), ["[tag:stage/todo]", "[tag:stage/done]"]);
        let other = lines(&none, Segment::All, &Query::default(), &HashSet::new(), &Display { group: Group::Tag("area".into()), ..Display::default() }, &BTreeMap::new(), &record);
        assert!(other.is_empty(), "another namespace is not affected");
        let one = with(items(&[("t-1", "", "open")]), "t-1", json!({"tags": ["stage/done"]}));
        assert_eq!(shape(&grouped_declared(&one, &record)), ["[tag:stage/todo]", "[tag:stage/done]", "t-1/0"]);
    }

    fn board_of(items: &BTreeMap<String, Value>, segment: Segment, query: &Query, group: Group, declared: &TaskGroups) -> Vec<BoardColumn> {
        board_columns(items, segment, query, &Display { group, ..Display::default() }, &BTreeMap::new(), declared)
    }

    #[test]
    fn the_board_without_a_group_or_by_status_keeps_its_four_status_columns() {
        let items = items(&[("t-1", "", "open"), ("t-2", "", "done")]);
        for group in [Group::None, Group::Status] {
            let columns = board_of(&items, Segment::Open, &Query::default(), group, &TaskGroups::new());
            let shown: Vec<(&str, &str, usize)> = columns.iter().map(|c| (c.key.as_str(), c.label.as_str(), c.ids.len())).collect();
            assert_eq!(
                shown,
                [("status:open", "Open", 1), ("status:in_progress", "In Progress", 0), ("status:done", "Done", 1), ("status:cancelled", "Cancelled", 0)],
                "the segment does not filter status columns"
            );
            assert_eq!(columns[2].status, Some("done"));
        }
    }

    #[test]
    fn a_grouped_board_has_the_lists_sections_in_the_lists_order() {
        let items = items(&[("t-1", "", "open"), ("t-2", "", "open"), ("t-3", "", "open"), ("t-4", "", "done"), ("t-5", "", "open")]);
        let items = with(items, "t-1", json!({"tags": ["stage/review"], "repo": "o/b"}));
        let items = with(items, "t-2", json!({"tags": ["Stage/Doing", "stage/review"], "repo": "o/a"}));
        let items = with(items, "t-3", json!({"tags": ["stage/zzz", "area/ui"]}));
        let items = with(items, "t-4", json!({"tags": ["stage/review"]}));
        let record = declared(&[("todo", Some("To do")), ("doing", None), ("review", Some("In review")), ("done", None)]);
        let display = |group| Display { group, ..Display::default() };
        for group in [tag_stage(), Group::Tag("area".into()), Group::Repo, Group::Machine, Group::Session, Group::Epic] {
            let list: Vec<(String, String, usize)> = lines(&items, Segment::Open, &Query::default(), &HashSet::new(), &display(group.clone()), &BTreeMap::new(), &record)
                .iter()
                .filter_map(|l| if let Line::Header(h) = l { Some((h.key.clone(), h.label.clone(), h.count)) } else { None })
                .collect();
            let board: Vec<(String, String, usize)> =
                board_of(&items, Segment::Open, &Query::default(), group.clone(), &record).iter().map(|c| (c.key.clone(), c.label.clone(), c.ids.len())).collect();
            assert_eq!(board, list, "{group:?}: the board's columns are the list's sections");
        }
        let columns = board_of(&items, Segment::Open, &Query::default(), tag_stage(), &record);
        let shown: Vec<(&str, &str)> = columns.iter().map(|c| (c.key.as_str(), c.label.as_str())).collect();
        assert_eq!(
            shown,
            [("tag:stage/todo", "To do"), ("tag:stage/doing", "Doing"), ("tag:stage/review", "In review"), ("tag:stage/done", "Done"), ("tag:stage/zzz", "Zzz"), ("tag:stage/", "No stage")],
            "declared order and labels, then other values, then No stage last"
        );
        let ids = |at: usize| columns[at].ids.iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(
            (ids(0), ids(1), ids(2), ids(3), ids(4), ids(5)),
            (vec![], vec!["t-2"], vec!["t-2", "t-1"], vec![], vec!["t-3"], vec!["t-5"]),
            "t-2 has two values: a card in both; the Open segment leaves t-4 out; newest update first"
        );
        assert_eq!((columns[0].tag.as_deref(), columns[5].tag.as_deref()), (Some("stage/todo"), None), "a lane knows the tag a drop gives; No stage has none");
        let all = board_of(&items, Segment::All, &Query::default(), tag_stage(), &record);
        assert_eq!(all[2].ids.len(), 3, "the All segment brings the done task back");
        let narrowed = board_of(&items, Segment::All, &parse("repo:o/a"), tag_stage(), &record);
        assert_eq!(narrowed.iter().map(|c| c.ids.len()).collect::<Vec<_>>(), [0, 1, 1, 0], "the query filters first; declared lanes stay, the other columns go");
    }
}
