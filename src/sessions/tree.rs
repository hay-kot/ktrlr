//! The sidebar tree as rows: machine (only when sessions span more than one) >
//! repo > session > terminal. Pure, so the expand, status and keyboard rules
//! are testable without a window.

use super::{Note, Offline, Session, SessionTerminal, Workspace, rollup};
use crate::daemon::{PinEntry, PinKind};
use crate::ui::list_nav::{Edge, Nav, NavItem, NavKey, PAGE, step};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NodeId {
    Machine(Option<String>),
    Repo { machine: Option<String>, repo: Option<String> },
    /// A workspace in the Chats tree: its qualified id (`box/workspace/homelab`), which names the machine.
    Workspace(String),
    Session(String),
    Terminal { session: String, pane: String },
    /// A heading of another grouping (`Order::Tag`): `tag\0<name>`, `tag\0` for none.
    Group(String),
    /// A pin the app cannot place, by its `kind:id` key.
    Pin(String),
}

/// How the Sessions section lists sessions (its sort menu, `sessions.sort`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    /// Machine (when several) > repository > session: the tree as it was.
    #[default]
    Repo,
    /// One flat list, the session that needs the person most first.
    Priority,
    /// Machine > session.
    Machine,
    /// Tag > session; a session with several tags shows under each.
    Tag,
}

impl Order {
    pub const ALL: [Order; 4] = [Order::Priority, Order::Repo, Order::Machine, Order::Tag];

    pub fn key(self) -> &'static str {
        match self {
            Order::Repo => "repo",
            Order::Priority => "priority",
            Order::Machine => "machine",
            Order::Tag => "tag",
        }
    }

    pub fn from_key(key: &str) -> Option<Order> {
        Order::ALL.into_iter().find(|o| o.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Order::Repo => "Grouped by repository",
            Order::Priority => "Priority",
            Order::Machine => "Grouped by machine",
            Order::Tag => "Grouped by tag",
        }
    }
}

/// Case-insensitive natural order: runs of digits compare as numbers, so
/// `hive-2` comes before `hive-10`. Ties fall back to the exact text.
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut n = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        n.push(c);
                        it.next();
                    }
                    n
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

impl NodeId {
    /// The "N older" fold at the end of a workspace's chats in the Chats library.
    pub fn is_older_fold(&self) -> bool {
        matches!(self, NodeId::Group(key) if key.starts_with("older\0"))
    }

    /// What remembers a node's expand state.
    pub fn key(&self) -> String {
        let m = |machine: &Option<String>| machine.clone().unwrap_or_default();
        match self {
            NodeId::Machine(machine) => format!("m\0{}", m(machine)),
            NodeId::Repo { machine, repo } => format!("r\0{}\0{}", m(machine), repo.clone().unwrap_or_default()),
            NodeId::Workspace(id) => format!("w\0{id}"),
            NodeId::Session(id) => format!("s\0{id}"),
            NodeId::Terminal { pane, .. } => format!("t\0{pane}"),
            NodeId::Group(key) => format!("g\0{key}"),
            NodeId::Pin(key) => format!("p\0{key}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: NodeId,
    pub depth: usize,
    pub label: String,
    /// What needs the person most under this node.
    pub status: Option<&'static str>,
    /// Sessions under a machine or repo; terminals under a session.
    pub count: usize,
    /// None: nothing to expand.
    pub expanded: Option<bool>,
    /// The shown session, or the focused terminal.
    pub active: bool,
    /// A terminal row that is its session's last: its connector ends here.
    pub last: bool,
    /// A terminal's program: an agent, and its icon (path, one-color glyph).
    pub agent: bool,
    pub icon: Option<(String, bool)>,
    /// A session's mark color.
    pub color: Option<String>,
    /// A session's tags, for the tag glyph's tooltip.
    pub tags: Vec<String>,
    /// A stopped session: dimmed, with a Start button.
    pub stopped: bool,
    /// A call running or failed: shown in the row's trailing slot.
    pub note: Option<Note>,
    /// A session, or a machine whose sessions all are, listed from the hub's copy: dimmed.
    pub offline: Option<Offline>,
    /// A pinned row's machine when it is not this computer.
    pub machine: Option<String>,
    /// A pin whose target the app cannot find: dimmed, with Unpin.
    pub missing: bool,
    /// A chat a schedule started: its row carries a clock.
    pub scheduled: bool,
    /// A session's creation, in Unix seconds, for its age badge (`age_days`).
    pub created_at: Option<i64>,
}

impl NavItem for Row {
    fn depth(&self) -> usize {
        self.depth
    }

    fn expanded(&self) -> Option<bool> {
        self.expanded
    }
}

/// The whole days a session created at `created_at` has lived by `now` (Unix seconds), when that is at
/// least `threshold` days: its age badge. None below it, with no stamp, or when `threshold` is 0 (off).
pub fn age_days(created_at: Option<i64>, now: i64, threshold: u32) -> Option<i64> {
    let days = (now - created_at?).div_euclid(DAY_SECS);
    (threshold > 0 && days >= i64::from(threshold)).then_some(days)
}

const DAY_SECS: i64 = 24 * 60 * 60;

/// The name a workspace id shows when no list row gives one: its key (`box/workspace/homelab` is `homelab`).
fn workspace_label(id: &str) -> String {
    match id.split_once("/workspace/") {
        Some((_, key)) if !key.is_empty() => key.to_owned(),
        _ => "No workspace".into(),
    }
}

fn terminal_row(s: &Session, t: &SessionTerminal, depth: usize, last: bool) -> Row {
    Row {
        id: NodeId::Terminal { session: s.id.clone(), pane: t.pane.clone() },
        depth,
        label: t.label.clone(),
        status: t.status,
        count: 0,
        expanded: None,
        active: t.focused,
        last,
        agent: t.agent,
        icon: t.icon.clone(),
        color: None,
        tags: Vec::new(),
        stopped: false,
        note: None,
        offline: s.offline.clone(),
        machine: None,
        missing: false,
        scheduled: false,
        created_at: None,
    }
}

/// A pin the app cannot find its target for: it shows the target's id and says so, so it can be unpinned.
fn missing_row(pin: &PinEntry) -> Row {
    Row {
        id: NodeId::Pin(pin.key()),
        depth: 0,
        label: pin.app_id(),
        status: None,
        count: 0,
        expanded: None,
        active: false,
        last: false,
        agent: false,
        icon: None,
        color: None,
        tags: Vec::new(),
        stopped: false,
        note: None,
        offline: None,
        machine: None,
        missing: true,
        scheduled: false,
        created_at: None,
    }
}

/// A stopped chat not touched for this long goes under its workspace's "N older" row.
const RECENT_SECS: i64 = 7 * DAY_SECS;

/// The workspace's fold of chats past `RECENT_SECS`. Its count stays when open, so the row reads the same either way.
fn older_row(id: NodeId, chats: &[&Session], depth: usize, open: bool) -> Row {
    let mut row = heading_row(id, format!("{} older", chats.len()), depth, chats, open, None);
    row.status = None;
    row
}

/// A workspace id (`box/workspace/homelab`) as the machine it lives on (None for this one) and its key on that machine.
pub fn workspace_place(id: &str) -> Option<(Option<&str>, &str)> {
    let (machine, key) = id.split_once("/workspace/")?;
    Some(((machine != "local" && !machine.is_empty()).then_some(machine), key))
}

/// The `kv` key a group's colour and session order are stored under on its machine, for a repo (`repo:acme/api`) or workspace
/// (`workspace:homelab`) row.
pub fn group_kv_key(id: &NodeId) -> Option<(Option<String>, String)> {
    match id {
        NodeId::Repo { machine, repo: Some(repo) } => Some((machine.clone(), format!("repo:{repo}"))),
        NodeId::Workspace(id) => workspace_place(id).map(|(machine, key)| (machine.map(str::to_owned), format!("workspace:{key}"))),
        _ => None,
    }
}

/// Where a `group.color` call writes: the group's machine (None for this one) and its `kv` key, with the colour (None clears it).
pub fn group_color_target(kind: &str, id: &str, machine: Option<&str>, color: &str) -> Result<(Option<String>, String, Option<String>), String> {
    let node = match kind {
        "repo" if !id.is_empty() => NodeId::Repo { machine: machine.filter(|m| !m.is_empty() && *m != "local").map(str::to_owned), repo: Some(id.to_owned()) },
        "workspace" => NodeId::Workspace(id.to_owned()),
        _ => return Err("group.color needs kind (repo or workspace) and the group's id".into()),
    };
    let (machine, key) = group_kv_key(&node).ok_or_else(|| format!("{id:?} is not a workspace id like local/workspace/homelab"))?;
    Ok((machine, key, Some(color.to_owned()).filter(|c| !c.is_empty())))
}

/// Puts the colour picked for a repo or workspace group on its row; a group without one stays uncoloured.
pub fn apply_stored_colors(rows: &mut [Row], stored: &dyn Fn(Option<&str>, &str) -> Option<String>) {
    for row in rows {
        if let Some((machine, key)) = group_kv_key(&row.id)
            && let Some(color) = stored(machine.as_deref(), &key)
        {
            row.color = Some(color);
        }
    }
}

/// Sorts a repo or workspace group's sessions: running before stopped (as `running_first`), then in the order the person dragged
/// them into, then A-Z. A session the stored order does not name (new since, or hidden by a filter when it was saved) goes after
/// the ones it names.
fn sort_group(list: &mut [&Session], group: &NodeId) {
    let key = group_kv_key(group);
    crate::daemon::with_session_orders(|orders| {
        let order = key.as_ref().and_then(|(machine, key)| orders.get(machine.as_deref(), key));
        list.sort_by(|a, b| a.stopped.cmp(&b.stopped).then_with(|| rank(order, a).cmp(&rank(order, b))).then_with(|| natural(&a.name, &b.name)));
    });
}

fn rank(order: Option<&[String]>, session: &Session) -> usize {
    order.and_then(|o| o.iter().position(|id| *id == session.id)).unwrap_or(usize::MAX)
}

/// A session row's place in its repo or workspace group, for dragging it within the group.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupSlot {
    /// The group's machine, None for this one, and its `kv` key (`group_kv_key`).
    pub machine: Option<String>,
    pub key: String,
    /// The group's shown sessions, first to last.
    pub ids: std::rc::Rc<Vec<String>>,
    /// This row's place in `ids`.
    pub at: usize,
    /// Stopped sessions sort after running ones, so a drop only lands among rows of the same kind.
    pub stopped: bool,
}

/// The group slot of each session row (by its index in `rows`) that sits directly under a repo or workspace heading.
/// Rows in a fold under a group (a workspace's older chats) and rows of other orders (priority, machine, tag) get none:
/// their place comes from the sort, not from the person.
pub fn group_slots(rows: &[Row]) -> HashMap<usize, GroupSlot> {
    let mut groups: Vec<(Option<String>, String, Vec<usize>)> = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    for (i, row) in rows.iter().enumerate() {
        if open.is_some_and(|(_, depth)| row.depth <= depth) {
            open = None;
        }
        if let Some((machine, key)) = group_kv_key(&row.id) {
            groups.push((machine, key, Vec::new()));
            open = Some((groups.len() - 1, row.depth));
            continue;
        }
        if let (Some((group, depth)), NodeId::Session(_)) = (open, &row.id)
            && row.depth == depth + 1
        {
            groups[group].2.push(i);
        }
    }
    let mut slots = HashMap::new();
    for (machine, key, members) in groups {
        let ids: std::rc::Rc<Vec<String>> = std::rc::Rc::new(members.iter().filter_map(|&i| if let NodeId::Session(id) = &rows[i].id { Some(id.clone()) } else { None }).collect());
        for (at, &i) in members.iter().enumerate() {
            slots.insert(i, GroupSlot { machine: machine.clone(), key: key.clone(), ids: ids.clone(), at, stopped: rows[i].stopped });
        }
    }
    slots
}

/// Where a row sits in its repo's or workspace's well (Hayden's Well layout, t-qerkojzh): the group's header
/// opens it and the group's last row closes it. Machine labels and the other groupings have no well.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Well {
    pub top: bool,
    pub bottom: bool,
}

/// Each row's place in a well, or None outside one.
pub fn wells(rows: &[Row]) -> Vec<Option<Well>> {
    let mut out: Vec<Option<Well>> = vec![None; rows.len()];
    let mut open: Option<usize> = None;
    for (i, row) in rows.iter().enumerate() {
        if open.is_some_and(|depth| row.depth <= depth) {
            open = None;
        }
        if matches!(row.id, NodeId::Repo { .. } | NodeId::Workspace(_)) {
            out[i] = Some(Well { top: true, bottom: false });
            open = Some(row.depth);
        } else if open.is_some() {
            out[i] = Some(Well::default());
        }
    }
    for i in 0..out.len() {
        let next_opens_or_leaves = out.get(i + 1).copied().flatten().is_none_or(|w| w.top);
        if let Some(well) = out[i].as_mut().filter(|_| next_opens_or_leaves) {
            well.bottom = true;
        }
    }
    out
}

/// The order to store after the session at `from` in `shown` is dropped on the row at `at`: it takes that row's place, and the
/// rows between move one step toward where it came from. Ids in `stored` that are not shown (hidden by a filter) follow, in their
/// stored order.
pub fn dropped_order(shown: &[String], from: usize, at: usize, stored: &[String]) -> Vec<String> {
    let mut order = shown.to_vec();
    if from < order.len() && at < order.len() {
        let moved = order.remove(from);
        order.insert(at, moved);
    }
    order.extend(stored.iter().filter(|id| !shown.contains(id)).cloned());
    order
}

/// Running sessions first, then stopped ones, each part A-Z (Hayden, t-bcij0t47: "can we put idle
/// session at the bottom of a section?").
fn running_first(a: &Session, b: &Session) -> std::cmp::Ordering {
    a.stopped.cmp(&b.stopped).then_with(|| natural(&a.name, &b.name))
}

/// A machine or workspace heading over `members`.
fn heading_row(id: NodeId, label: String, depth: usize, members: &[&Session], open: bool, offline: Option<Offline>) -> Row {
    Row {
        label,
        status: rollup(members.iter().map(|s| s.status())),
        count: members.len(),
        expanded: Some(open),
        active: false,
        last: false,
        agent: false,
        icon: None,
        color: None,
        tags: Vec::new(),
        stopped: false,
        note: None,
        offline,
        machine: None,
        missing: false,
        scheduled: false,
        created_at: None,
        depth,
        id,
    }
}

/// Expand overrides and the keyboard cursor. Everything starts open, except in a `folded` tree.
#[derive(Default)]
pub struct TreeState {
    overrides: HashMap<String, bool>,
    folded: bool,
    pub cursor: Option<NodeId>,
    pub order: Order,
}

/// A terminal that no daemon session holds, which a pin can still name.
#[derive(Clone, Debug, PartialEq)]
pub struct LooseTerminal {
    pub terminal: SessionTerminal,
}

/// What a key or click asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Show a session, focus a terminal, or open a workspace's editor.
    Open(NodeId),
}

impl TreeState {
    pub fn new(order: Order) -> Self {
        TreeState { order, ..TreeState::default() }
    }

    /// A tree whose rows start folded: the Pinned section, where a session is a shortcut and its terminals are one click further.
    pub fn folded() -> Self {
        TreeState { folded: true, ..TreeState::default() }
    }

    fn is_expanded(&self, id: &NodeId) -> bool {
        self.overrides.get(&id.key()).copied().unwrap_or(!self.folded)
    }

    pub fn toggle(&mut self, row: &Row) {
        if let Some(open) = row.expanded {
            self.overrides.insert(row.id.key(), !open);
        }
    }

    /// The visible rows of `sessions` in the chosen order.
    pub fn rows(&self, sessions: &[Session]) -> Vec<Row> {
        match self.order {
            Order::Repo => self.repo_rows(sessions),
            Order::Priority => {
                let mut list: Vec<&Session> = sessions.iter().collect();
                list.sort_by(|a, b| a.stopped.cmp(&b.stopped).then_with(|| crate::model::priority(b.status()).cmp(&crate::model::priority(a.status()))).then_with(|| natural(&a.name, &b.name)));
                let mut rows = Vec::new();
                for s in list {
                    self.session_rows(s, 0, &mut rows);
                }
                rows
            }
            Order::Machine => {
                let mut machines: BTreeMap<Option<String>, Vec<&Session>> = BTreeMap::new();
                for s in sessions {
                    machines.entry(s.machine.clone()).or_default().push(s);
                }
                let groups = machines.into_iter().map(|(m, list)| (NodeId::Machine(m.clone()), m.unwrap_or_else(|| "This computer".into()), list));
                self.grouped(groups.collect())
            }
            Order::Tag => {
                // Keyed (untagged, name): sessions with no tag come last.
                let mut tags: BTreeMap<(bool, String), (String, Vec<&Session>)> = BTreeMap::new();
                for s in sessions {
                    if s.tags.is_empty() {
                        tags.entry((true, String::new())).or_insert_with(|| ("No tag".into(), Vec::new())).1.push(s);
                    }
                    for t in &s.tags {
                        tags.entry((false, t.to_lowercase())).or_insert_with(|| (t.clone(), Vec::new())).1.push(s);
                    }
                }
                let groups = tags.into_iter().map(|((_, key), (label, list))| (NodeId::Group(format!("tag\0{key}")), label, list));
                self.grouped(groups.collect())
            }
        }
    }

    /// The Chats library: machine (only when something is on another machine) > workspace > chat > terminal.
    /// A workspace with no chat has no row. A stopped chat not touched for `RECENT_SECS` before `now`
    /// (Unix seconds) folds into the workspace's "N older" row, which opens in place.
    pub fn workspace_rows(&self, chats: &[Session], workspaces: &[Workspace], now: i64) -> Vec<Row> {
        struct Group<'a> {
            label: String,
            offline: Option<Offline>,
            chats: Vec<&'a Session>,
        }
        let mut machines: BTreeMap<Option<String>, BTreeMap<String, Group>> = BTreeMap::new();
        for w in workspaces {
            machines.entry(w.machine.clone()).or_default().insert(w.id.clone(), Group { label: w.name.clone(), offline: w.offline.clone(), chats: Vec::new() });
        }
        for chat in chats {
            let id = chat.workspace.clone().unwrap_or_default();
            // A chat whose workspace left the list (deleted, or its machine unreachable) keeps its row under the workspace's name.
            let group = machines.entry(chat.machine.clone()).or_default().entry(id.clone()).or_insert_with(|| Group { label: workspace_label(&id), offline: None, chats: Vec::new() });
            group.chats.push(chat);
        }
        machines.retain(|_, groups| {
            groups.retain(|_, g| !g.chats.is_empty());
            !groups.is_empty()
        });
        let by_machine = machines.len() > 1 || machines.keys().any(Option::is_some);
        let all_offline = |chats: &[&Session]| chats.iter().map(|s| s.offline.clone()).collect::<Option<Vec<_>>>().and_then(|o| o.into_iter().next());
        let mut rows = Vec::new();
        for (machine, groups) in machines {
            let mut depth = 0;
            if by_machine {
                let id = NodeId::Machine(machine.clone());
                let open = self.is_expanded(&id);
                let members: Vec<&Session> = groups.values().flat_map(|g| g.chats.iter().copied()).collect();
                let offline = groups.values().map(|g| g.offline.clone().or_else(|| all_offline(&g.chats))).collect::<Option<Vec<_>>>().and_then(|o| o.into_iter().next());
                rows.push(heading_row(id, machine.clone().unwrap_or_else(|| "This computer".into()), depth, &members, open, offline));
                if !open {
                    continue;
                }
                depth += 1;
            }
            let mut groups: Vec<_> = groups.into_iter().collect();
            groups.sort_by(|(_, a), (_, b)| natural(&a.label, &b.label));
            for (id, mut group) in groups {
                sort_group(&mut group.chats, &NodeId::Workspace(id.clone()));
                let (recent, older): (Vec<&Session>, Vec<&Session>) = group.chats.iter().partition(|s| !s.stopped || s.updated_at.is_none_or(|at| now - at <= RECENT_SECS));
                let older_id = NodeId::Group(format!("older\0{id}"));
                let id = NodeId::Workspace(id);
                let open = self.is_expanded(&id);
                let offline = group.offline.clone().or_else(|| all_offline(&group.chats));
                rows.push(heading_row(id, group.label.clone(), depth, &group.chats, open, offline));
                if !open {
                    continue;
                }
                for chat in recent {
                    self.session_rows(chat, depth + 1, &mut rows);
                }
                if older.is_empty() {
                    continue;
                }
                let older_open = self.overrides.get(&older_id.key()).copied().unwrap_or(false);
                rows.push(older_row(older_id, &older, depth + 1, older_open));
                if older_open {
                    for chat in older {
                        self.session_rows(chat, depth + 2, &mut rows);
                    }
                }
            }
        }
        rows
    }

    /// A heading row per group, then its sessions A-Z under it while it is open.
    fn grouped(&self, groups: Vec<(NodeId, String, Vec<&Session>)>) -> Vec<Row> {
        let mut rows = Vec::new();
        for (id, label, mut list) in groups {
            list.sort_by(|a, b| running_first(a, b));
            let open = self.is_expanded(&id);
            rows.push(Row {
                label,
                status: rollup(list.iter().map(|s| s.status())),
                count: list.len(),
                expanded: Some(open),
                active: false,
                last: false,
                agent: false,
                icon: None,
                color: None,
                tags: Vec::new(),
                stopped: false,
                note: None,
                offline: list.iter().map(|s| s.offline.clone()).collect::<Option<Vec<_>>>().and_then(|o| o.into_iter().next()),
                machine: None,
                missing: false,
                scheduled: false,
                created_at: None,
                depth: 0,
                id,
            });
            if open {
                for s in list {
                    self.session_rows(s, 1, &mut rows);
                }
            }
        }
        rows
    }

    fn repo_rows(&self, sessions: &[Session]) -> Vec<Row> {
        let mut machines: BTreeMap<Option<String>, BTreeMap<Option<(String, String)>, Vec<&Session>>> = BTreeMap::new();
        for s in sessions {
            let repo = s.repo.as_ref().map(|r| (r.name.to_lowercase() + "\0" + &r.key, r.name.clone()));
            machines.entry(s.machine.clone()).or_default().entry(repo).or_default().push(s);
        }
        // A machine heading shows as soon as any session is on another machine, so one box's rows are never mistaken for this computer's.
        let by_machine = machines.len() > 1 || machines.keys().any(Option::is_some);
        let mut rows = Vec::new();
        for (machine, repos) in machines {
            let mut depth = 0;
            if by_machine {
                let id = NodeId::Machine(machine.clone());
                let all = || repos.values().flatten();
                let open = self.is_expanded(&id);
                rows.push(Row {
                    label: machine.clone().unwrap_or_else(|| "This computer".into()),
                    status: rollup(all().map(|s| s.status())),
                    count: all().count(),
                    expanded: Some(open),
                    active: false,
                    last: false,
                    agent: false,
                    icon: None,
                    color: None,
                    tags: Vec::new(),
                    stopped: false,
                    note: None,
                    offline: all().map(|s| s.offline.clone()).collect::<Option<Vec<_>>>().and_then(|o| o.into_iter().next()),
                    machine: None,
                    missing: false,
                    scheduled: false,
                    created_at: None,
                    depth,
                    id,
                });
                if !open {
                    continue;
                }
                depth += 1;
            }
            // Repos A-Z, folders outside git last, under "Other folders".
            let (other, mut repos): (Vec<_>, Vec<_>) = repos.into_iter().partition(|(r, _)| r.is_none());
            repos.sort_by(|(a, _), (b, _)| natural(&a.as_ref().unwrap().1, &b.as_ref().unwrap().1));
            for (repo, mut list) in repos.into_iter().chain(other) {
                let id = NodeId::Repo { machine: machine.clone(), repo: repo.as_ref().map(|(sort, _)| sort.split_once('\0').unwrap().1.to_owned()) };
                sort_group(&mut list, &id);
                let open = self.is_expanded(&id);
                rows.push(Row {
                    label: repo.map_or_else(|| "Other folders".into(), |(_, name)| name),
                    status: rollup(list.iter().map(|s| s.status())),
                    count: list.len(),
                    expanded: Some(open),
                    active: false,
                    last: false,
                    agent: false,
                    icon: None,
                    color: None,
                    tags: Vec::new(),
                    stopped: false,
                    note: None,
                    offline: list.iter().map(|s| s.offline.clone()).collect::<Option<Vec<_>>>().and_then(|o| o.into_iter().next()),
                    machine: None,
                    missing: false,
                    scheduled: false,
                    created_at: None,
                    depth,
                    id,
                });
                if open {
                    for s in list {
                        self.session_rows(s, depth + 1, &mut rows);
                    }
                }
            }
        }
        rows
    }

    pub(super) fn session_rows(&self, s: &Session, depth: usize, rows: &mut Vec<Row>) {
        let id = NodeId::Session(s.id.clone());
        let open = self.is_expanded(&id);
        rows.push(Row {
            label: s.name.clone(),
            status: s.status(),
            count: s.terminals.len(),
            expanded: (!s.terminals.is_empty()).then_some(open),
            active: s.active,
            last: false,
            agent: false,
            icon: None,
            color: s.color.clone(),
            tags: s.tags.clone(),
            stopped: s.stopped,
            note: s.note.clone(),
            offline: s.offline.clone(),
            machine: None,
            missing: false,
            scheduled: s.scheduled,
            created_at: (!s.chat).then_some(s.created_at).flatten(),
            depth,
            id,
        });
        if !open {
            return;
        }
        for (i, t) in s.terminals.iter().enumerate() {
            rows.push(terminal_row(s, t, depth + 1, i + 1 == s.terminals.len()));
        }
    }

    /// The rows of the pins, in pin order across machines. A session or chat is a folded session row
    /// that opens to its terminals, a terminal is a lone row named `session · terminal`, and a pin
    /// whose target is not in `sessions` or `loose` stays as a dimmed row, so Unpin is always there.
    pub fn pinned_rows(&self, pins: &[PinEntry], sessions: &[Session], loose: &[LooseTerminal]) -> Vec<Row> {
        let mut rows = Vec::new();
        for pin in pins {
            let id = pin.app_id();
            let first = rows.len();
            match pin.kind {
                PinKind::Session => match sessions.iter().find(|s| s.id == id) {
                    Some(s) => self.session_rows(s, 0, &mut rows),
                    None => rows.push(missing_row(pin)),
                },
                PinKind::Terminal => {
                    let held = sessions.iter().find_map(|s| s.terminals.iter().find(|t| t.address == id).map(|t| (s, t)));
                    match (held, loose.iter().find(|l| l.terminal.address == id)) {
                        (Some((s, t)), _) => {
                            let mut row = terminal_row(s, t, 0, true);
                            row.label = format!("{} \u{b7} {}", s.name, t.label);
                            rows.push(row);
                        }
                        (None, Some(l)) => {
                            let t = &l.terminal;
                            let mut row = terminal_row(&Session::default(), t, 0, true);
                            row.id = NodeId::Terminal { session: String::new(), pane: t.pane.clone() };
                            rows.push(row);
                        }
                        (None, None) => rows.push(missing_row(pin)),
                    }
                }
            }
            rows[first].machine = (pin.machine != crate::daemon::LOCAL_MACHINE).then(|| pin.machine.clone());
        }
        rows
    }

    /// Where the cursor is among `rows`: its node, else the shown session.
    pub fn cursor_at(&self, rows: &[Row]) -> Option<usize> {
        self.cursor
            .as_ref()
            .and_then(|c| rows.iter().position(|r| &r.id == c))
            .or_else(|| rows.iter().position(|r| r.active && matches!(r.id, NodeId::Session(_))))
    }

    /// Moves the cursor or changes expand state; Enter opens. `rows` are the
    /// visible rows before the key.
    pub fn key(&mut self, key: NavKey, rows: &[Row]) -> Option<Action> {
        let at = match step(self.cursor_at(rows), key, rows, PAGE, Edge::Clamp) {
            Nav::Move(to) => to,
            Nav::Fold(at, _) => {
                self.toggle(&rows[at]);
                at
            }
            Nav::Activate(at) => {
                let row = &rows[at];
                self.cursor = Some(row.id.clone());
                // Right and Left fold a workspace, so Enter is free to open its editor.
                return match row.id {
                    NodeId::Session(_) | NodeId::Terminal { .. } | NodeId::Workspace(_) => Some(Action::Open(row.id.clone())),
                    _ => {
                        self.toggle(row);
                        None
                    }
                };
            }
            // A key pins a cursor that was only the shown session, so a later change of that session does not move it.
            Nav::Stay => match self.cursor_at(rows) {
                Some(at) => at,
                None => return None,
            },
        };
        self.cursor = Some(rows[at].id.clone());
        None
    }

    /// A click: the cursor moves there; a machine or repo toggles, the rest open.
    pub fn click(&mut self, row: &Row) -> Option<Action> {
        self.cursor = Some(row.id.clone());
        match row.id {
            NodeId::Session(_) | NodeId::Terminal { .. } => Some(Action::Open(row.id.clone())),
            _ => {
                self.toggle(row);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Repo, SessionTerminal};
    use super::*;

    fn term(pane: &str, status: Option<&'static str>) -> SessionTerminal {
        SessionTerminal { address: format!("t-{pane}"), pane: pane.into(), label: pane.into(), status, agent: status.is_some(), ..Default::default() }
    }

    fn session(id: &str, machine: Option<&str>, repo: Option<&str>, terminals: Vec<SessionTerminal>) -> Session {
        Session {
            id: id.into(),
            machine: machine.map(str::to_owned),
            repo: repo.map(|r| Repo { key: format!("/src/{r}/.git"), name: r.into() }),
            name: id.into(),
            active: false,
            color: None,
            tags: Vec::new(),
            stopped: false,
            note: None,
            offline: None,
            terminals,
            ..Default::default()
        }
    }

    fn chat(id: &str, machine: Option<&str>, workspace: &str) -> Session {
        Session { workspace: Some(workspace.into()), chat: true, ..session(id, machine, None, vec![term(&format!("{id}-agent"), Some("idle"))]) }
    }

    const NOW: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;

    #[test]
    fn a_session_shows_its_age_from_the_threshold_on() {
        use super::age_days;
        let created = Some(NOW - 7 * DAY);
        assert_eq!(age_days(created, NOW, 7), Some(7), "seven whole days at a 7-day threshold");
        assert_eq!(age_days(Some(NOW - 7 * DAY + 1), NOW, 7), None, "one second short of the seventh day");
        assert_eq!(age_days(Some(NOW - 30 * DAY - 5), NOW, 7), Some(30));
        assert_eq!(age_days(created, NOW, 0), None, "0 turns badges off");
        assert_eq!(age_days(None, NOW, 7), None, "no stamp, no badge");
        assert_eq!(age_days(Some(NOW + DAY), NOW, 1), None, "a clock behind the daemon's is no age");
    }

    #[test]
    fn only_a_coding_session_row_carries_its_creation() {
        let mut code = session("s-1", None, Some("app"), vec![]);
        code.created_at = Some(NOW - 9 * DAY);
        let mut chat = session("s-2", None, Some("app"), vec![]);
        chat.created_at = Some(NOW - 9 * DAY);
        chat.chat = true;
        let tree = TreeState::new(Order::Priority);
        let rows = tree.rows(&[code, chat]);
        assert_eq!(rows.iter().map(|r| r.created_at).collect::<Vec<_>>(), [Some(NOW - 9 * DAY), None]);
    }

    fn aged(mut s: Session, stopped: bool, days: i64) -> Session {
        s.stopped = stopped;
        s.updated_at = Some(NOW - days * DAY);
        s
    }

    fn workspace(id: &str, name: &str, machine: Option<&str>) -> Workspace {
        Workspace { id: id.into(), machine: machine.map(str::to_owned), name: name.into(), offline: None, tags: Vec::new() }
    }

    #[test]
    fn the_chats_library_lists_workspaces_with_their_chats_and_hides_an_empty_one() {
        let workspaces = [workspace("local/workspace/homelab", "homelab", None), workspace("local/workspace/orchestrator", "orchestrator", None)];
        let chats = [chat("fix-dns", None, "local/workspace/homelab"), chat("plan", None, "local/workspace/homelab")];
        let rows = TreeState::default().workspace_rows(&chats, &workspaces, NOW);
        assert_eq!(outline(&rows), ["v homelab [idle]", "  v fix-dns [idle]", "    fix-dns-agent [idle]", "  v plan [idle]", "    plan-agent [idle]"], "the empty workspace has no row");
        assert_eq!(rows[0].id, NodeId::Workspace("local/workspace/homelab".into()));
    }

    #[test]
    fn a_second_machine_adds_a_machine_level_to_the_chats_tree_and_its_workspace_keeps_its_own_chats() {
        let workspaces = [workspace("local/workspace/homelab", "homelab", None), workspace("box/workspace/homelab", "homelab", Some("box"))];
        let chats = [chat("a", Some("box"), "box/workspace/homelab")];
        let rows = TreeState::default().workspace_rows(&chats, &workspaces, NOW);
        let heads: Vec<_> = rows.iter().filter(|r| !matches!(r.id, NodeId::Terminal { .. })).map(|r| (r.depth, r.label.as_str(), r.count)).collect();
        assert_eq!(heads, [(0, "box", 1), (1, "homelab", 1), (2, "a", 1)], "this computer has no chat, so it has no rows");
    }

    #[test]
    fn a_chat_whose_workspace_left_the_list_keeps_a_row_under_the_workspaces_name() {
        let rows = TreeState::default().workspace_rows(&[chat("orphan", None, "local/workspace/gone")], &[], NOW);
        assert_eq!(outline(&rows)[0], "v gone [idle]");
    }

    #[test]
    fn a_workspace_row_toggles_on_click_and_the_chats_stay_out_of_the_sessions_tree() {
        let chats = [chat("fix-dns", None, "local/workspace/w"), chat("plan", None, "local/workspace/w")];
        let code = session("coding", None, Some("app"), vec![]);
        let listed: Vec<_> = chats.iter().cloned().chain([code]).filter(Session::in_sessions_tree).map(|s| s.id).collect();
        assert_eq!(listed, ["coding"]);
        let mut state = TreeState::default();
        let rows = state.workspace_rows(&chats, &[workspace("local/workspace/w", "w", None)], NOW);
        assert_eq!(state.click(&rows[0]), None);
        assert_eq!(outline(&state.workspace_rows(&chats, &[workspace("local/workspace/w", "w", None)], NOW)), ["> w [idle]"]);
    }

    #[test]
    fn the_library_folds_stopped_chats_past_seven_days_into_an_older_row_that_opens_in_place() {
        let w = "local/workspace/w";
        let workspaces = [workspace(w, "w", None)];
        let chats = [
            aged(chat("fresh", None, w), true, 6),
            aged(chat("edge", None, w), true, 7),
            aged(chat("old-a", None, w), true, 8),
            aged(chat("old-b", None, w), true, 90),
            aged(chat("running-old", None, w), false, 90),
        ];
        let mut state = TreeState::folded();
        state.toggle(&state.workspace_rows(&chats, &workspaces, NOW)[0]);
        let rows = state.workspace_rows(&chats, &workspaces, NOW);
        assert_eq!(outline(&rows), ["v w [idle]", "  > running-old [idle]", "  > edge [idle]", "  > fresh [idle]", "  > 2 older"], "running chats first, then the stopped recent ones");
        let older = rows.last().unwrap();
        assert_eq!(older.id, NodeId::Group(format!("older\0{w}")));
        assert_eq!(older.count, 2);

        assert_eq!(state.click(older), None);
        let rows = state.workspace_rows(&chats, &workspaces, NOW);
        assert_eq!(outline(&rows), ["v w [idle]", "  > running-old [idle]", "  > edge [idle]", "  > fresh [idle]", "  v 2 older", "    > old-a [idle]", "    > old-b [idle]"]);

        state.click(&rows[4]);
        assert_eq!(state.workspace_rows(&chats, &workspaces, NOW).len(), 5, "a second click folds it again");
    }

    #[test]
    fn a_chat_with_no_stamp_stays_visible_and_recent_chats_make_no_older_row() {
        let w = "local/workspace/w";
        let mut unstamped = chat("unstamped", None, w);
        unstamped.stopped = true;
        let mut state = TreeState::folded();
        let workspaces = [workspace(w, "w", None)];
        state.toggle(&state.workspace_rows(std::slice::from_ref(&unstamped), &workspaces, NOW)[0]);
        assert_eq!(outline(&state.workspace_rows(&[unstamped], &workspaces, NOW)), ["v w [idle]", "  > unstamped [idle]"]);
    }

    #[test]
    fn a_scheduled_chat_row_carries_the_flag_and_older_rows_are_per_machine_qualified_workspace() {
        let (a, b) = ("local/workspace/a", "box/workspace/a");
        let workspaces = [workspace(a, "a", None), workspace(b, "a", Some("box"))];
        let mut nightly = chat("nightly", None, a);
        nightly.scheduled = true;
        let chats = [aged(nightly, false, 1), aged(chat("old", None, a), true, 30), aged(chat("remote-old", Some("box"), b), true, 30)];
        let rows = TreeState::default().workspace_rows(&chats, &workspaces, NOW);
        assert!(rows.iter().find(|r| r.id == NodeId::Session("nightly".into())).unwrap().scheduled);
        let folds: Vec<_> = rows.iter().filter(|r| r.id.is_older_fold()).map(|r| r.id.clone()).collect();
        assert_eq!(folds, [NodeId::Group(format!("older\0{a}")), NodeId::Group(format!("older\0{b}"))]);
        let machines: Vec<_> = rows.iter().filter(|r| matches!(r.id, NodeId::Machine(_))).map(|r| r.label.as_str()).collect();
        assert_eq!(machines, ["This computer", "box"]);
    }


    fn pin(machine: &str, kind: PinKind, target: &str) -> PinEntry {
        PinEntry { kind, machine: machine.into(), target: target.into() }
    }

    #[test]
    fn pinned_rows_follow_pin_order_across_machines_and_a_missing_target_is_dimmed() {
        let orchestrator = chat("s-1", None, "local/workspace/w");
        let mut remote = session("box/s-9", Some("box"), Some("app"), vec![]);
        remote.terminals = vec![SessionTerminal { address: "box/t7".into(), pane: "p7".into(), label: "server".into(), ..Default::default() }];
        let mut coding = session("s-2", None, Some("app"), vec![term("p2", Some("working"))]);
        coding.terminals[0].address = "t2".into();
        let loose = [LooseTerminal { terminal: SessionTerminal { address: "t9".into(), pane: "p9".into(), label: "lazygit".into(), ..Default::default() } }];
        let pins = [
            pin("local", PinKind::Terminal, "t2"),
            pin("box", PinKind::Session, "s-9"),
            pin("local", PinKind::Session, "s-1"),
            pin("box", PinKind::Terminal, "t7"),
            pin("local", PinKind::Terminal, "t9"),
            pin("box", PinKind::Session, "s-gone"),
        ];
        let state = TreeState::folded();
        let rows = state.pinned_rows(&pins, &[orchestrator.clone(), remote.clone(), coding.clone()], &loose);
        let shape: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.machine.as_deref(), r.missing, r.depth)).collect();
        assert_eq!(
            shape,
            [("s-2 \u{b7} p2", None, false, 0), ("box/s-9", Some("box"), false, 0), ("s-1", None, false, 0), ("box/s-9 \u{b7} server", Some("box"), false, 0), ("lazygit", None, false, 0), ("box/s-gone", Some("box"), true, 0)],
            "pin order, the machine only for another machine, a terminal as session \u{b7} terminal, a loose terminal by its own name, and a pin with no target kept"
        );
        assert_eq!(rows[2].expanded, Some(false), "a pinned chat starts folded");
        assert_eq!(rows[5].id, NodeId::Pin("session:box/s-gone".into()));

        let mut state = TreeState::folded();
        let open = state.pinned_rows(&pins[2..3], std::slice::from_ref(&orchestrator), &[]);
        state.toggle(&open[0]);
        let rows = state.pinned_rows(&pins[2..3], &[orchestrator], &[]);
        assert_eq!(outline(&rows), ["v s-1 [idle]", "  s-1-agent [idle]"], "a pinned session unfolds into its own terminals");
    }

    fn outline(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                let mark = match r.expanded {
                    Some(true) => "v ",
                    Some(false) => "> ",
                    None => "",
                };
                format!("{}{mark}{}{}", "  ".repeat(r.depth), r.label, r.status.map(|s| format!(" [{s}]")).unwrap_or_default())
            })
            .collect()
    }

    #[test]
    fn a_dragged_order_sorts_its_group_and_stopped_sessions_stay_last() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        crate::daemon::note_session_order(None, "repo:/src/drag-sort/.git", &ids(&["c", "d", "a"]));
        let mut list: Vec<Session> = ["a", "b", "c", "d"].iter().map(|n| session(n, None, Some("drag-sort"), vec![])).collect();
        list[3].stopped = true;
        let labels: Vec<String> = TreeState::default().rows(&list).into_iter().map(|r| r.label).collect();
        assert_eq!(labels, ["drag-sort", "c", "a", "b", "d"], "dragged order first, a session it does not name next, stopped last");

        crate::daemon::note_session_order(None, "workspace:drag-chats", &ids(&["y", "x"]));
        let chats = [chat("x", None, "local/workspace/drag-chats"), chat("y", None, "local/workspace/drag-chats")];
        let labels: Vec<String> = TreeState::default().workspace_rows(&chats, &[], NOW).into_iter().filter(|r| matches!(r.id, NodeId::Session(_))).map(|r| r.label).collect();
        assert_eq!(labels, ["y", "x"], "a workspace's chats take their dragged order");
    }

    #[test]
    fn group_slots_hold_the_sessions_right_under_a_repo_or_workspace() {
        let mut list = vec![session("a", None, Some("drag-slots"), vec![term("p1", None), term("p2", None)]), session("b", None, Some("drag-slots"), vec![]), session("c", None, Some("drag-other"), vec![])];
        list[1].stopped = true;
        let rows = TreeState::default().rows(&list);
        let slots = group_slots(&rows);
        let at = |id: &str| rows.iter().position(|r| r.id == NodeId::Session(id.into())).unwrap();
        let a = &slots[&at("a")];
        assert_eq!((a.key.as_str(), a.ids.as_slice(), a.at, a.stopped), ("repo:/src/drag-slots/.git", &["a".to_string(), "b".to_string()][..], 0, false));
        assert_eq!((slots[&at("b")].at, slots[&at("b")].stopped), (1, true));
        assert_eq!(slots[&at("c")].ids.as_slice(), ["c".to_string()], "each repo is its own group");
        assert_eq!(slots.len(), 3, "headings and terminal rows have no slot");
        assert!(group_slots(&TreeState::new(Order::Priority).rows(&list)).is_empty(), "the priority list sorts itself");
    }

    #[test]
    fn a_drop_puts_the_session_in_the_rows_place_and_keeps_hidden_ones_after() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let shown = ids(&["a", "b", "c", "d"]);
        assert_eq!(dropped_order(&shown, 3, 1, &[]), ids(&["a", "d", "b", "c"]), "dragged up: it lands above the row");
        assert_eq!(dropped_order(&shown, 0, 2, &[]), ids(&["b", "c", "a", "d"]), "dragged down: it lands below the row");
        assert_eq!(dropped_order(&shown, 1, 1, &ids(&["x", "b"])), ids(&["a", "b", "c", "d", "x"]), "a session a filter hides keeps a place after");
    }

    #[test]
    fn sessions_sort_by_name_naturally_within_repos_sorted_by_name() {
        let names = ["hive-10", "Hive-b", "hive-2", "alpha", "hive-a", "hive-1"];
        let mut list: Vec<Session> = names.iter().map(|n| session(n, None, Some("hive"), vec![])).collect();
        list.push(session("z", None, Some("Zeta"), vec![]));
        list.push(session("k", None, Some("api"), vec![]));
        list.push(session("loose", None, None, vec![]));
        list[0].note = Some(Note { text: "creating".into(), failed: false, run_id: None, ..Note::default() });
        let rows = TreeState::default().rows(&list);
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["api", "k", "hive", "alpha", "hive-1", "hive-2", "hive-10", "hive-a", "Hive-b", "Zeta", "z", "Other folders", "loose"]);
        assert!(natural("a2", "A10").is_lt() && natural("x01", "x1").is_lt() && natural("b", "B").is_gt());
    }

    fn sample() -> Vec<Session> {
        let mut api = session("api", None, Some("ktrlr"), vec![term("p1", Some("working")), term("p2", None)]);
        api.active = true;
        vec![
            api,
            session("docs", None, Some("ktrlr"), vec![term("p3", Some("blocked"))]),
            session("notes", None, None, vec![term("p4", None)]),
            session("hive", None, Some("Hive"), vec![]),
        ]
    }

    #[test]
    fn one_machine_groups_by_repo_with_rolled_up_status() {
        let rows = TreeState::default().rows(&sample());
        assert_eq!(outline(&rows), [
            "v Hive",
            "  hive",
            "v ktrlr [blocked]",
            "  v api [working]",
            "    p1 [working]",
            "    p2",
            "  v docs [blocked]",
            "    p3 [blocked]",
            "v Other folders",
            "  v notes",
            "    p4",
        ]);
        assert!(rows[5].last && !rows[4].last, "p2 ends api's terminals, p1 does not");
    }

    #[test]
    fn each_repo_group_is_one_well_from_its_header_to_its_last_row() {
        let edge = |top, bottom| Some(Well { top, bottom });
        let rows = TreeState::default().rows(&sample());
        let mut want = vec![edge(true, false), edge(false, true), edge(true, false)];
        want.extend([edge(false, false); 4]);
        want.extend([edge(false, true), edge(true, false), edge(false, false), edge(false, true)]);
        assert_eq!(wells(&rows), want, "{:?}", outline(&rows));

        let two = [session("api", Some("box"), Some("ktrlr"), vec![]), session("web", None, Some("ktrlr"), vec![])];
        let rows = TreeState::default().rows(&two);
        let machines: Vec<bool> = rows.iter().map(|r| matches!(r.id, NodeId::Machine(_))).collect();
        assert!(machines.iter().any(|m| *m), "two machines label their groups: {:?}", outline(&rows));
        for (well, machine) in wells(&rows).iter().zip(&machines) {
            assert_eq!(well.is_none(), *machine, "a machine label stands outside the wells: {:?}", outline(&rows));
        }
        assert!(wells(&TreeState::new(Order::Priority).rows(&two)).iter().all(Option::is_none), "a flat list has no wells");
    }

    /// t-f8twf973: a repo or workspace group has no colour until someone picks one (Hayden: "default
    /// the color for those sections to be a neutral color"); its mark is drawn neutral then.
    #[test]
    fn a_group_has_no_colour_until_one_is_picked() {
        let rows = TreeState::default().rows(&sample());
        assert!(rows.iter().filter(|r| matches!(r.id, NodeId::Repo { .. })).all(|r| r.color.is_none()));
        let workspaces = [workspace("local/workspace/homelab", "homelab", None)];
        let rows = TreeState::default().workspace_rows(&[chat("fix-dns", None, "local/workspace/homelab")], &workspaces, NOW);
        assert_eq!(rows[0].color, None);
    }

    #[test]
    fn a_picked_colour_marks_its_group_and_only_that_one() {
        let mut rows = TreeState::default().rows(&sample());
        let (machine, repo) = rows.iter().find_map(|r| match &r.id {
            NodeId::Repo { machine, repo: Some(repo) } => Some((machine.clone(), repo.clone())),
            _ => None,
        }).expect("a repo row");
        let wanted = format!("repo:{repo}");
        apply_stored_colors(&mut rows, &|m, key| (m == machine.as_deref() && key == wanted).then(|| "#112233".to_owned()));
        for row in &rows {
            match &row.id {
                NodeId::Repo { repo: Some(r), .. } if *r == repo => assert_eq!(row.color.as_deref(), Some("#112233")),
                NodeId::Repo { repo: Some(_), .. } => assert_eq!(row.color, None, "no colour picked"),
                NodeId::Repo { repo: None, .. } => assert_eq!(row.color, None),
                _ => {}
            }
        }
        let mut rows = TreeState::default().workspace_rows(&[chat("fix-dns", None, "local/workspace/homelab")], &[workspace("local/workspace/homelab", "homelab", None)], NOW);
        apply_stored_colors(&mut rows, &|m, key| (m.is_none() && key == "workspace:homelab").then(|| "swatch_red".to_owned()));
        assert_eq!(rows[0].color.as_deref(), Some("swatch_red"));
        apply_stored_colors(&mut rows, &|_, _| None);
        assert_eq!(rows[0].color.as_deref(), Some("swatch_red"), "no stored colour leaves the row as it is");
    }

    #[test]
    fn group_color_writes_go_to_the_groups_machine_and_key() {
        assert_eq!(group_color_target("repo", "acme/api", None, "swatch_red"), Ok((None, "repo:acme/api".into(), Some("swatch_red".into()))));
        assert_eq!(group_color_target("repo", "acme/api", Some("box"), ""), Ok((Some("box".into()), "repo:acme/api".into(), None)));
        assert_eq!(group_color_target("workspace", "box/workspace/homelab", None, "#112233"), Ok((Some("box".into()), "workspace:homelab".into(), Some("#112233".into()))));
        assert!(group_color_target("workspace", "homelab", None, "").is_err());
        assert!(group_color_target("folder", "x", None, "").is_err());
    }

    #[test]
    fn a_workspace_id_names_its_machine_and_key() {
        assert_eq!(workspace_place("local/workspace/homelab"), Some((None, "homelab")));
        assert_eq!(workspace_place("box/workspace/homelab"), Some((Some("box"), "homelab")));
        assert_eq!(workspace_place("homelab"), None);
    }

    /// t-bcij0t47: within each group, running sessions come first and stopped ones last, each part A-Z,
    /// in every order of the Sessions section and in Chats.
    #[test]
    fn stopped_sessions_and_chats_sort_to_the_bottom_of_their_group() {
        let stopped = |s: Session| Session { stopped: true, ..s };
        let sessions = [
            stopped(session("a-general", None, Some("orc"), vec![])),
            session("c-recipinned", None, Some("orc"), vec![]),
            session("b-ktrlr", None, Some("orc"), vec![]),
            stopped(session("a-old", None, Some("orc"), vec![])),
        ];
        let names = |rows: Vec<Row>| rows.into_iter().filter(|r| matches!(r.id, NodeId::Session(_))).map(|r| r.label).collect::<Vec<_>>();
        let wanted = ["b-ktrlr", "c-recipinned", "a-general", "a-old"];
        for order in Order::ALL {
            let state = TreeState { order, ..TreeState::default() };
            assert_eq!(names(state.rows(&sessions)), wanted, "{order:?}");
        }
        let ws = [workspace("local/workspace/orc", "Orchestrator", None)];
        let chats = [
            Session { updated_at: Some(NOW), ..stopped(chat("general-manager", None, "local/workspace/orc")) },
            chat("ktrlr-manager", None, "local/workspace/orc"),
            chat("recipinned-orc", None, "local/workspace/orc"),
        ];
        assert_eq!(names(TreeState::default().workspace_rows(&chats, &ws, NOW)), ["ktrlr-manager", "recipinned-orc", "general-manager"]);
    }

    #[test]
    fn a_second_machine_adds_a_machine_level() {
        let mut sessions = sample();
        sessions.push(session("box-api", Some("box"), Some("ktrlr"), vec![term("p9", Some("done"))]));
        let rows = TreeState::default().rows(&sessions);
        let top: Vec<_> = outline(&rows).into_iter().filter(|l| !l.starts_with(' ')).collect();
        assert_eq!(top, ["v This computer [blocked]", "v box [done]"]);
        assert_eq!(rows.last().unwrap().depth, 3, "box-api's terminal, under box > ktrlr > box-api");
    }

    #[test]
    fn sessions_of_another_machine_alone_still_show_their_machine() {
        let rows = TreeState::default().rows(&[session("s-1", Some("box"), Some("app"), vec![])]);
        assert_eq!(rows[0].label, "box");
        assert_eq!(rows[0].count, 1);
    }

    #[test]
    fn an_offline_machine_dims_its_heading_and_rows_and_this_computer_stays_normal() {
        let offline = Offline { machine: "box".into(), as_of: Some("2026-12-05T10:00:00Z".into()) };
        let mut on_box = session("box/s-1", Some("box"), Some("app"), vec![]);
        on_box.offline = Some(offline.clone());
        let rows = TreeState::default().rows(&[session("s-1", None, Some("app"), vec![]), on_box]);
        let dimmed: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.offline.is_some())).collect();
        assert_eq!(dimmed, [("This computer", false), ("app", false), ("s-1", false), ("box", true), ("app", true), ("box/s-1", true)]);
        assert_eq!(rows[5].offline.as_ref().unwrap().machine, "box");
    }

    #[test]
    fn arrows_move_expand_and_collapse() {
        let sessions = sample();
        let mut state = TreeState::default();
        let mut rows = state.rows(&sessions);
        assert_eq!(rows[state.cursor_at(&rows).unwrap()].label, "api", "the cursor starts on the shown session");
        for _ in 0..3 {
            state.key(NavKey::Down, &rows);
        }
        assert_eq!(state.cursor, Some(NodeId::Session("docs".into())));
        state.key(NavKey::Left, &rows);
        rows = state.rows(&sessions);
        assert!(outline(&rows).contains(&"  > docs [blocked]".to_owned()), "left on an open session closes it");
        state.key(NavKey::Right, &rows);
        rows = state.rows(&sessions);
        assert!(outline(&rows).contains(&"  v docs [blocked]".to_owned()));
        state.key(NavKey::Right, &rows);
        assert_eq!(state.cursor, Some(NodeId::Terminal { session: "docs".into(), pane: "p3".into() }));
        assert_eq!(state.key(NavKey::Enter, &rows), Some(Action::Open(NodeId::Terminal { session: "docs".into(), pane: "p3".into() })));
        state.key(NavKey::Left, &rows);
        assert_eq!(state.cursor, Some(NodeId::Session("docs".into())), "left on a leaf goes to its parent");
        state.key(NavKey::Home, &rows);
        assert_eq!(state.key(NavKey::Enter, &rows), None, "enter on a repo toggles it");
        rows = state.rows(&sessions);
        assert_eq!(outline(&rows)[..2], ["> Hive".to_owned(), "v ktrlr [blocked]".to_owned()]);
        state.key(NavKey::End, &rows);
        assert_eq!(state.cursor, Some(NodeId::Terminal { session: "notes".into(), pane: "p4".into() }));
        state.key(NavKey::Down, &rows);
        assert_eq!(state.cursor, Some(NodeId::Terminal { session: "notes".into(), pane: "p4".into() }), "down stops at the end");
    }

    #[test]
    fn clicks_toggle_groups_and_open_sessions() {
        let sessions = sample();
        let mut state = TreeState::default();
        let rows = state.rows(&sessions);
        let docs = rows.iter().find(|r| r.label == "docs").unwrap();
        assert_eq!(state.click(docs), Some(Action::Open(NodeId::Session("docs".into()))));
        let ktrlr = rows.iter().find(|r| r.label == "ktrlr").unwrap();
        assert_eq!(state.click(ktrlr), None);
        assert!(!outline(&state.rows(&sessions)).iter().any(|l| l.contains("api")));
    }

    #[test]
    fn enter_opens_a_workspace_editor_while_left_folds_it() {
        let rows = TreeState::default().workspace_rows(&[chat("fix-dns", None, "local/workspace/homelab")], &[workspace("local/workspace/homelab", "homelab", None)], NOW);
        let mut state = TreeState { cursor: Some(rows[0].id.clone()), ..Default::default() };
        assert_eq!(state.key(NavKey::Enter, &rows), Some(Action::Open(NodeId::Workspace("local/workspace/homelab".into()))));
        assert_eq!(state.key(NavKey::Left, &rows), None);
        assert!(!outline(&state.workspace_rows(&[chat("fix-dns", None, "local/workspace/homelab")], &[workspace("local/workspace/homelab", "homelab", None)], NOW)).iter().any(|l| l.contains("fix-dns")), "Left folded it");
    }

    #[test]
    fn a_cursor_on_a_node_that_went_away_falls_back_to_the_shown_session() {
        let sessions = sample();
        let mut state = TreeState { cursor: Some(NodeId::Session("gone".into())), ..Default::default() };
        let rows = state.rows(&sessions);
        assert_eq!(rows[state.cursor_at(&rows).unwrap()].label, "api");
        state.key(NavKey::Down, &rows);
        assert_eq!(state.cursor, Some(NodeId::Terminal { session: "api".into(), pane: "p1".into() }));
    }

    #[test]
    fn the_sort_menu_orders_by_priority_machine_or_tag() {
        let mut busy = session("web", Some("box"), Some("a/web"), vec![term("w1", Some("working"))]);
        busy.tags = vec!["ui".into()];
        let mut needs = session("api", None, Some("a/api"), vec![term("a1", Some("blocked"))]);
        needs.tags = vec!["UI".into(), "watched".into()];
        let calm = session("zeta", None, Some("a/api"), vec![term("z1", Some("idle"))]);
        let all = [calm.clone(), busy.clone(), needs.clone()];
        let shown = |order| {
            let mut tree = TreeState::new(order);
            let rows = tree.rows(&all);
            for r in rows.iter().filter(|r| matches!(r.id, NodeId::Session(_))) {
                tree.overrides.insert(r.id.key(), false);
            }
            tree.rows(&all).iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.label)).collect::<Vec<_>>()
        };
        assert_eq!(shown(Order::Priority), ["api", "web", "zeta"], "blocked, then working, then idle");
        assert_eq!(shown(Order::Machine), ["This computer", "  api", "  zeta", "box", "  web"]);
        assert_eq!(shown(Order::Tag), ["ui", "  api", "  web", "watched", "  api", "No tag", "  zeta"], "tags ignore case; untagged last");
        assert_eq!(shown(Order::Repo)[..2], ["This computer".to_owned(), "  a/api".to_owned()], "the tree as before");
        assert_eq!(Order::from_key("tag"), Some(Order::Tag));
        assert_eq!(Order::from_key("nope"), None);
    }
}
