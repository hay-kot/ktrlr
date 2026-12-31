//! The app's link to the ktrl daemon, its backend for tasks.
//!
//! A supervisor thread connects at start: it runs the `ktrl` beside the app's
//! own executable to start a daemon when none answers, replaces one older
//! than this build, and keeps one that is newer (other clients may need it;
//! `status()` says so). It then follows the task event stream and reconnects
//! with backoff when the daemon goes away, starting it again. Calls go over a
//! second connection that never starts a daemon: that is the supervisor's job.
//!
//! The daemon outlives the app. Quitting never stops it: `ktrl`, MCP servers
//! and other clients share it.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use ktrlr_client::{Client, Launcher, Notice};
use ktrlr_proto::{ErrorKind, Event, HelloParams, Paths, RpcError, Snapshot, Topic};
use serde::Serialize;
use serde_json::{Value, json};

/// The daemon as Settings and `ktrlr status` show it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Status {
    /// `starting`, `connected` or `failed`; `off` where the daemon does not run.
    pub state: &'static str,
    pub version: Option<String>,
    /// The daemon is newer than this app. It is kept, not replaced.
    pub newer: bool,
    /// The older daemon this app replaced when it connected.
    pub replaced: Option<String>,
    pub error: Option<String>,
    pub hint: Option<String>,
}

/// The tasks of every machine, as the daemon's `tasks` topic sends them. Each machine has its own seq and its own snapshot, so one machine's snapshot or `missed` never touches another's tasks.
#[derive(Debug, Default)]
pub struct Tasks {
    /// False until the first snapshot arrives.
    pub loaded: bool,
    /// The last seq seen for each machine.
    seqs: HashMap<String, u64>,
    /// By id as the daemon sends it: bare for this machine's own, `box/t-1a2b` for another's.
    pub items: BTreeMap<String, Value>,
    /// Goes up with every change to `items`, so a reader can tell that what it built from them is out of date.
    pub changes: u64,
    /// Bumped for a task on each of its comment events, so an open detail
    /// view knows to fetch its comments again. Keyed by id as sent.
    pub comment_revs: HashMap<String, u64>,
}

impl Tasks {
    /// Replaces one machine's tasks with its snapshot. The tasks of the other machines stay.
    fn replace(&mut self, machine: &str, seq: u64, items: Vec<Value>) {
        self.loaded = true;
        self.changes += 1;
        self.seqs.insert(machine.to_owned(), seq);
        self.items.retain(|_, item| machine_of(item) != machine);
        self.items.extend(items.into_iter().filter_map(|item| Some((item["id"].as_str()?.to_owned(), item))));
        self.bump_comments_of(machine);
    }

    /// Comments may have changed while events were lost.
    fn bump_comments_of(&mut self, machine: &str) {
        for (id, rev) in &mut self.comment_revs {
            if pin_key(id).0 == machine {
                *rev += 1;
            }
        }
    }

    /// Applies one event of `machine`. Events at or below that machine's seq are already in
    /// the state (a `missed` snapshot covers them) and are dropped.
    fn apply(&mut self, machine: &str, seq: u64, kind: &str, data: Value) {
        if seq <= self.seqs.get(machine).copied().unwrap_or(0) {
            return;
        }
        self.seqs.insert(machine.to_owned(), seq);
        self.changes += 1;
        match kind {
            "task.created" | "task.updated" => {
                if let Some(id) = data["id"].as_str() {
                    self.items.insert(id.to_owned(), data);
                }
            }
            "task.deleted" => {
                if let Some(id) = data["id"].as_str() {
                    self.items.remove(id);
                    self.comment_revs.remove(id);
                }
            }
            "task.comment.created" => {
                if let Some(id) = data["item_id"].as_str() {
                    *self.comment_revs.entry(id.to_owned()).or_default() += 1;
                }
            }
            _ => {}
        }
    }

    /// Shows a machine whose link is down from the hub's last copy of its tasks (`task.list` marks them `stale`). The next snapshot of that machine replaces them.
    fn replace_stale(&mut self, machine: &str, as_of: Option<&str>, items: Vec<Value>) {
        self.changes += 1;
        self.items.retain(|_, item| machine_of(item) != machine);
        self.seqs.remove(machine);
        for mut item in items {
            let Some(id) = item["id"].as_str().map(str::to_owned) else { continue };
            item["stale"] = json!(true);
            item["as_of"] = json!(as_of);
            self.items.insert(id, item);
        }
    }

    /// Drops every task of another machine, for a stream that starts again: its snapshots follow.
    fn forget_remote(&mut self) {
        self.changes += 1;
        self.items.retain(|_, item| machine_of(item) == LOCAL_MACHINE);
        self.comment_revs.retain(|id, _| pin_key(id).0 == LOCAL_MACHINE);
        self.seqs.retain(|machine, _| machine == LOCAL_MACHINE);
    }

    fn forget(&mut self, machine: &str) {
        self.changes += 1;
        self.items.retain(|_, item| machine_of(item) != machine);
        self.comment_revs.retain(|id, _| pin_key(id).0 != machine);
        self.seqs.remove(machine);
    }
}

/// One value of a declared tag namespace, in the order the daemon's `task_group.list` gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredValue {
    /// Lowercase, the part of a tag after the namespace.
    pub value: String,
    pub label: Option<String>,
}

/// The declared tag namespaces of every machine as the hub merged them, by lowercase namespace.
pub type TaskGroups = BTreeMap<String, Vec<DeclaredValue>>;

/// Reads a `task_group.list` reply.
fn parse_task_groups(reply: &Value) -> TaskGroups {
    reply["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| {
            let values = group["values"].as_array()?.iter().filter_map(|v| Some(DeclaredValue { value: v["value"].as_str()?.to_owned(), label: v["label"].as_str().map(str::to_owned) })).collect();
            Some((group["namespace"].as_str()?.to_owned(), values))
        })
        .collect()
}

/// The machine a record names. A record without one is this daemon's own: only the hub's own rows can lack it.
pub(crate) fn machine_of(record: &Value) -> &str {
    record["machine"].as_str().filter(|m| !m.is_empty()).unwrap_or(LOCAL_MACHINE)
}

/// The coding sessions of every machine, as the daemon's `sessions` topic sends them. Each machine has its own seq and its own snapshot, so one machine's snapshot or `missed` never touches another's rows.
#[derive(Debug, Default)]
pub struct Sessions {
    pub loaded: bool,
    /// The last seq seen for each machine.
    seqs: HashMap<String, u64>,
    /// By id as the daemon sends it: bare for this machine's own, `box/s-1a2b` for another's. The sessions that hold their name (active, stopped, creating, failed).
    /// A session leaves when it is recycled, corrupted or deleted.
    pub items: BTreeMap<String, Value>,
    /// Sessions seen going from creating to failed, until `take_failed_creates` hands them out. Only events count: a snapshot that already holds a failure is not news.
    failed_creates: Vec<String>,
    /// Goes up with every change to `items`, so a reader can tell that what it built from them is out of date.
    pub changes: u64,
    /// Machines whose last snapshot carried a session list. `seqs` cannot say it: an event sets a seq too.
    snapshotted: std::collections::HashSet<String>,
}

impl Sessions {
    /// Whether `machine`'s rows (None: this one) are its daemon's own word: its snapshot carried a list and none of
    /// its rows are the hub's stale copy. Only then may a missing row mean that the session ended. This machine's rows
    /// stay current across a stream restart (`forget_remote` keeps them) until its next snapshot replaces them.
    pub fn current(&self, machine: Option<&str>) -> bool {
        let machine = machine.unwrap_or(LOCAL_MACHINE);
        self.snapshotted.contains(machine) && !self.items.values().any(|item| machine_of(item) == machine && item["stale"] == true)
    }

    /// Replaces one machine's sessions with its snapshot. The rows of the other machines stay. None: the snapshot
    /// carried no list, which is not an empty one, so the machine is not `current`.
    fn replace(&mut self, machine: &str, seq: u64, items: Option<Vec<Value>>) {
        self.loaded = true;
        self.changes += 1;
        if items.is_some() {
            self.snapshotted.insert(machine.to_owned());
        } else {
            self.snapshotted.remove(machine);
        }
        let items = items.unwrap_or_default();
        self.seqs.insert(machine.to_owned(), seq);
        self.items.retain(|_, item| machine_of(item) != machine);
        self.items.extend(items.into_iter().filter_map(|item| Some((item["id"].as_str()?.to_owned(), item))));
    }

    fn apply(&mut self, machine: &str, seq: u64, data: Value) {
        if seq <= self.seqs.get(machine).copied().unwrap_or(0) {
            return;
        }
        self.seqs.insert(machine.to_owned(), seq);
        let Some(id) = data["id"].as_str().map(str::to_owned) else { return };
        self.changes += 1;
        if matches!(data["state"].as_str(), Some("active" | "stopped" | "creating" | "failed")) {
            let was_creating = self.items.get(&id).is_some_and(|old| old["state"] == "creating");
            if was_creating && data["state"] == "failed" {
                self.failed_creates.push(id.clone());
            }
            self.items.insert(id, data);
        } else {
            self.items.remove(&id);
        }
    }

    /// Shows a machine whose link is down from the hub's last copy of its sessions (`session.list` marks them `stale`). The next snapshot of that machine replaces them.
    fn replace_stale(&mut self, machine: &str, as_of: Option<&str>, items: Vec<Value>) {
        self.changes += 1;
        self.items.retain(|_, item| machine_of(item) != machine);
        self.seqs.remove(machine);
        self.snapshotted.remove(machine);
        for mut item in items {
            let Some(id) = item["id"].as_str().map(str::to_owned) else { continue };
            item["stale"] = json!(true);
            item["as_of"] = json!(as_of);
            self.items.insert(id, item);
        }
    }

    /// Drops every session of another machine, for a stream that starts again: its snapshots follow.
    fn forget_remote(&mut self) {
        self.changes += 1;
        self.items.retain(|_, item| machine_of(item) == LOCAL_MACHINE);
        self.seqs.retain(|machine, _| machine == LOCAL_MACHINE);
        self.snapshotted.retain(|machine| machine == LOCAL_MACHINE);
    }

    fn forget(&mut self, machine: &str) {
        self.changes += 1;
        self.items.retain(|_, item| machine_of(item) != machine);
        self.seqs.remove(machine);
        self.snapshotted.remove(machine);
    }
}

/// The agent workspaces of every machine, as the daemon's `workspaces` topic sends them. Every event carries the machine's whole list, so a machine's rows are replaced, never patched.
#[derive(Debug, Default)]
pub struct Workspaces {
    pub loaded: bool,
    /// The last seq seen for each machine.
    seqs: HashMap<String, u64>,
    /// By id as the daemon sends it: `local/workspace/homelab`, `box/workspace/homelab`.
    pub items: BTreeMap<String, Value>,
}

impl Workspaces {
    fn replace(&mut self, machine: &str, seq: u64, rows: Vec<Value>) {
        self.loaded = true;
        self.seqs.insert(machine.to_owned(), seq);
        self.items.retain(|_, row| machine_of(row) != machine);
        self.items.extend(rows.into_iter().filter_map(|row| Some((row["id"].as_str()?.to_owned(), row))));
    }

    fn apply(&mut self, machine: &str, seq: u64, data: &Value) {
        if seq <= self.seqs.get(machine).copied().unwrap_or(0) {
            return;
        }
        if let Some(rows) = data["workspaces"].as_array() {
            self.replace(machine, seq, rows.clone());
        }
    }

    /// Shows a machine whose link is down from the hub's last copy (`workspace.list` marks them `stale`). The next snapshot of that machine replaces them.
    fn replace_stale(&mut self, machine: &str, as_of: Option<&str>, rows: Vec<Value>) {
        self.items.retain(|_, row| machine_of(row) != machine);
        self.seqs.remove(machine);
        for mut row in rows {
            let Some(id) = row["id"].as_str().map(str::to_owned) else { continue };
            row["stale"] = json!(true);
            row["as_of"] = json!(as_of);
            self.items.insert(id, row);
        }
    }

    fn forget_remote(&mut self) {
        self.items.retain(|_, row| machine_of(row) == LOCAL_MACHINE);
        self.seqs.retain(|machine, _| machine == LOCAL_MACHINE);
    }

    fn forget(&mut self, machine: &str) {
        self.items.retain(|_, row| machine_of(row) != machine);
        self.seqs.remove(machine);
    }
}

/// The other machines the daemon links to, as its `machines` topic sends them: each as `machine.list` has it, keyed by name. `local` is not in it.
#[derive(Debug, Default)]
pub struct Machines {
    pub loaded: bool,
    pub seq: u64,
    pub items: BTreeMap<String, Value>,
    /// The stable id of this computer's daemon, from its hello.
    pub own_id: Option<String>,
    /// Goes up when a daemon starts to answer, this computer's or a linked machine's: it knows nothing of what this app told the one before.
    pub arrivals: u64,
}

impl Machines {
    pub fn ids(&self) -> crate::layout_ids::MachineIds {
        let linked = self.items.iter().filter_map(|(name, row)| Some((name.clone(), row["machine_id"].as_str()?.to_owned())));
        crate::layout_ids::MachineIds::new(self.own_id.clone(), linked.collect())
    }

    fn replace(&mut self, seq: u64, items: Vec<Value>) {
        self.loaded = true;
        self.seq = seq;
        self.arrivals += 1;
        self.items = items.into_iter().filter_map(|item| Some((item["name"].as_str()?.to_owned(), item))).collect();
    }

    /// Applies one event. Answers the machine whose link just left `connected`, which is when its sessions come from the hub's copy.
    fn apply(&mut self, seq: u64, kind: &str, data: Value) -> Option<String> {
        if seq <= self.seq {
            return None;
        }
        self.seq = seq;
        match kind {
            "machine.updated" => {
                let name = data["name"].as_str()?.to_owned();
                let was_connected = self.items.get(&name).is_some_and(|m| m["link"] == "connected");
                let left = was_connected && data["link"] != "connected";
                if !was_connected && data["link"] == "connected" {
                    self.arrivals += 1;
                }
                self.items.insert(name.clone(), data);
                left.then_some(name)
            }
            "machine.removed" => {
                self.items.remove(data["name"].as_str()?);
                None
            }
            _ => None,
        }
    }

    /// Machines whose link is not `connected`.
    fn not_connected(&self) -> bool {
        self.items.values().any(|m| m["link"] != "connected")
    }

    /// Every machine by name, as mods read it.
    pub fn list(&self) -> Vec<Value> {
        self.items.values().cloned().collect()
    }
}

/// The `kv` namespace that holds the order a person dragged a repo or workspace group's sessions into, under the group colour's key.
/// The value is the group's session ids (bare, as the machine knows them), first to last.
pub const SESSION_ORDER_NS: &str = "ktrlr.session_order";

/// Session orders by machine and group key, mirrored from each machine's `kv` records.
#[derive(Default)]
pub struct GroupOrders {
    entries: HashMap<(String, String), Vec<String>>,
    /// How many changes came, and the count at which each group last had one, a removal too: a list asked for before it is older.
    changes: u64,
    changed_at: HashMap<(String, String), u64>,
}

impl GroupOrders {
    /// `machine` is `None` for this machine.
    pub fn get(&self, machine: Option<&str>, key: &str) -> Option<&[String]> {
        self.entries.get(&(machine.unwrap_or(LOCAL_MACHINE).to_owned(), key.to_owned())).map(Vec::as_slice)
    }

    /// What to pass `replace_machine` for a list asked for now.
    fn mark(&self) -> u64 {
        self.changes
    }

    /// Takes a machine's list. A group with a change after `seen` keeps it: that is newer than the list.
    fn replace_machine(&mut self, machine: &str, entries: impl IntoIterator<Item = (String, Vec<String>)>, seen: u64) {
        let newer = |slot: &(String, String)| self.changed_at.get(slot).is_some_and(|at| *at > seen);
        self.entries.retain(|slot, _| slot.0 != machine || newer(slot));
        self.entries.extend(entries.into_iter().map(|(key, ids)| ((machine.to_owned(), key), ids)).filter(|(slot, _)| !newer(slot)));
    }

    fn apply(&mut self, machine: &str, data: &Value) {
        if data["ns"] != SESSION_ORDER_NS {
            return;
        }
        let Some(key) = data["key"].as_str() else { return };
        let slot = (machine.to_owned(), key.to_owned());
        self.changes += 1;
        self.changed_at.insert(slot.clone(), self.changes);
        match order_ids(&data["value"]) {
            Some(ids) => self.entries.insert(slot, ids),
            None => self.entries.remove(&slot),
        };
    }
}

fn order_ids(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

/// Reads the session orders under the lock.
pub fn with_session_orders<T>(f: impl FnOnce(&GroupOrders) -> T) -> T {
    f(&shared().session_orders)
}

/// Sets one group's order in the cache without waiting for the daemon's `kv.changed`, so the rows move at once.
pub fn note_session_order(machine: Option<&str>, key: &str, ids: &[String]) {
    let data = json!({ "ns": SESSION_ORDER_NS, "key": key, "value": ids });
    change(|s| s.session_orders.apply(machine.unwrap_or(LOCAL_MACHINE), &data));
}

/// What a pin points at, as the daemon names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinKind {
    Terminal,
    Session,
}

impl PinKind {
    fn parse(text: &str) -> Option<PinKind> {
        match text {
            "terminal" => Some(PinKind::Terminal),
            "session" => Some(PinKind::Session),
            _ => None,
        }
    }

    /// The word the daemon's ops use (`pin.add`'s `kind`, and a `before` key's prefix).
    pub fn word(self) -> &'static str {
        match self {
            PinKind::Terminal => "terminal",
            PinKind::Session => "session",
        }
    }
}

/// One pin: what it is, and the machine and the address or id on that machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinEntry {
    pub kind: PinKind,
    pub machine: String,
    pub target: String,
}

impl PinEntry {
    /// The id the app uses for the target: `t7` or `s-1` on this machine, `box/t7` on another.
    pub fn app_id(&self) -> String {
        if self.machine == LOCAL_MACHINE { self.target.clone() } else { format!("{}/{}", self.machine, self.target) }
    }

    /// What `pin.add`'s and `pin.move`'s `before` calls this pin: `terminal:box/t7`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.word(), self.app_id())
    }
}

/// The daemon's pins, as its `pins` topic sends them: the whole list in order at the snapshot and again with every change.
#[derive(Clone, Debug, Default)]
pub struct Pins {
    pub loaded: bool,
    pub seq: u64,
    entries: Vec<PinEntry>,
}

impl Pins {
    fn replace(&mut self, seq: u64, pins: &[Value]) {
        self.loaded = true;
        self.seq = seq;
        self.entries =
            pins.iter().filter_map(|p| Some(PinEntry { kind: PinKind::parse(p["kind"].as_str()?)?, machine: p["machine"].as_str()?.to_owned(), target: p["target"].as_str()?.to_owned() })).collect();
    }

    fn apply(&mut self, seq: u64, data: &Value) {
        if seq <= self.seq {
            return;
        }
        let pins = data["pins"].as_array().map(Vec::as_slice).unwrap_or_default();
        self.replace(seq, pins);
    }

    /// Every pin, in the order the person keeps them.
    pub fn ordered(&self) -> &[PinEntry] {
        &self.entries
    }

    /// Whether the terminal or session with this app id (`t7` or `s-1`, `box/t7` or `box/s-1` on another machine) is pinned.
    pub fn is_pinned(&self, kind: PinKind, id: &str) -> bool {
        let (machine, target) = pin_key(id);
        self.ordered().iter().any(|p| p.kind == kind && p.machine == machine && p.target == target)
    }
}

/// The tags of plain terminals on every machine, by app address (`t7`, `box/t7`), from the `tags` topic.
/// Sessions and chats carry their tags in their own records.
#[derive(Clone, Debug, Default)]
pub struct TerminalTags {
    by_address: HashMap<String, Vec<String>>,
    seqs: HashMap<String, u64>,
}

impl TerminalTags {
    /// The address an item of `machine` has in the app: bare on this computer, `box/t7` on box.
    fn app_address(machine: &str, id: &str) -> String {
        if machine == LOCAL_MACHINE || id.contains('/') { id.to_owned() } else { format!("{machine}/{id}") }
    }

    fn is_of(machine: &str, address: &str) -> bool {
        match address.split_once('/') {
            Some((m, _)) => m == machine,
            None => machine == LOCAL_MACHINE,
        }
    }

    fn replace(&mut self, machine: &str, seq: u64, rows: &[Value]) {
        self.forget(machine);
        self.seqs.insert(machine.to_owned(), seq);
        for row in rows {
            self.set(machine, row);
        }
    }

    fn apply(&mut self, machine: &str, seq: u64, data: &Value) {
        if self.seqs.get(machine).is_some_and(|&last| seq <= last) {
            return;
        }
        self.seqs.insert(machine.to_owned(), seq);
        self.set(machine, data);
    }

    fn set(&mut self, machine: &str, row: &Value) {
        if row["kind"] != "terminal" {
            return;
        }
        let Some(id) = row["id"].as_str() else { return };
        let tags = crate::session_tags::tags_of(&row["tags"]);
        let address = Self::app_address(machine, id);
        if tags.is_empty() {
            self.by_address.remove(&address);
        } else {
            self.by_address.insert(address, tags);
        }
    }

    fn forget(&mut self, machine: &str) {
        self.by_address.retain(|address, _| !Self::is_of(machine, address));
        self.seqs.remove(machine);
    }

    /// The terminal's tags; none when it has none or its machine has not said.
    pub fn of(&self, address: &str) -> &[String] {
        self.by_address.get(address).map(Vec::as_slice).unwrap_or_default()
    }
}

/// The tagged Drive documents and folders of every machine, as the `tags` topic sends them (`kind: drive` rows).
#[derive(Debug, Default)]
pub struct DriveTags {
    /// By id as the hub names it: `local/drive/<project>/<path>`, `box/drive/<project>/<path>`.
    pub items: BTreeMap<String, DriveTagged>,
    seqs: HashMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DriveTagged {
    pub machine: String,
    /// The project's id, `<machine>/drive/<project>`.
    pub project: String,
    /// Under the project; empty for the project folder.
    pub path: String,
    pub tags: Vec<String>,
}

impl DriveTags {
    fn replace(&mut self, machine: &str, seq: u64, rows: &[Value]) {
        self.forget(machine);
        self.seqs.insert(machine.to_owned(), seq);
        for row in rows {
            self.set(machine, row);
        }
    }

    fn apply(&mut self, machine: &str, seq: u64, data: &Value) {
        if self.seqs.get(machine).is_some_and(|&last| seq <= last) {
            return;
        }
        self.seqs.insert(machine.to_owned(), seq);
        self.set(machine, data);
    }

    fn set(&mut self, machine: &str, row: &Value) {
        let (Some("drive"), Some(id), Some(project)) = (row["kind"].as_str(), row["id"].as_str(), row["project"].as_str()) else { return };
        let tags = crate::session_tags::tags_of(&row["tags"]);
        if tags.is_empty() {
            self.items.remove(id);
        } else {
            let path = row["path"].as_str().unwrap_or_default().to_owned();
            self.items.insert(id.to_owned(), DriveTagged { machine: machine.to_owned(), project: project.to_owned(), path, tags });
        }
    }

    fn forget(&mut self, machine: &str) {
        self.items.retain(|_, item| item.machine != machine);
        self.seqs.remove(machine);
    }

    /// The item's tags; none when it has none or its machine has not said.
    pub fn of(&self, id: &str) -> &[String] {
        self.items.get(id).map(|i| i.tags.as_slice()).unwrap_or_default()
    }
}

/// The machine and the address or id on it that a pin names for an app id: `box/t7` is `("box", "t7")`, `t7` is `("local", "t7")`.
pub fn pin_key(address: &str) -> (&str, &str) {
    address.split_once('/').unwrap_or((LOCAL_MACHINE, address))
}

/// The runs of every machine that matter to the window, as the `runs` topic sends them:
/// the active ones at the snapshot, then every run an event names. A run is
/// `{run, steps}` as `run.show` answers, and carries its machine. Ids are as the daemon sends them: `box/r-77aa` for another machine's.
#[derive(Debug, Default)]
pub struct Runs {
    pub loaded: bool,
    seqs: HashMap<String, u64>,
    pub items: BTreeMap<String, Value>,
    lines: HashMap<String, RunLines>,
    /// How many run views show each run.
    viewed: HashMap<String, usize>,
    /// How often runs or lines may have been missed: each snapshot and each forgotten machine counts.
    gaps: u64,
}

/// A run's log lines by line id: events and `run.logs` catch-ups merge here, so a line that arrives twice is held once.
#[derive(Debug, Default)]
struct RunLines {
    by_id: BTreeMap<i64, Value>,
    bytes: usize,
    /// A catch-up read every line up to this id.
    read_to: i64,
    /// A catch-up reached the end since the last snapshot, so the events bring what follows. Until then lines may be missing before the
    /// ones held: the app connected during the run, or the run's lines were dropped and an event brought new ones.
    caught_up: bool,
}

impl RunLines {
    fn insert(&mut self, id: i64, line: Value) {
        self.bytes += line_bytes(&line);
        if let Some(before) = self.by_id.insert(id, line) {
            self.bytes -= line_bytes(&before);
        }
        while self.by_id.len() > KEPT_LINES || (self.bytes > KEPT_LINE_BYTES && self.by_id.len() > 1) {
            if let Some((_, oldest)) = self.by_id.pop_first() {
                self.bytes -= line_bytes(&oldest);
            }
        }
    }
}

/// About what a held line takes in memory: its text, and its JSON object of a few short fields.
fn line_bytes(line: &Value) -> usize {
    const FIELDS: usize = 512;
    FIELDS + line["text"].as_str().map_or(0, str::len)
}

/// Finished runs held at most beside the ones a view shows: older ones go with their lines.
const KEPT_RUNS: usize = 200;
/// Lines held per run: the newest, and no more than `KEPT_LINE_BYTES` of them.
const KEPT_LINES: usize = 20_000;
/// What the lines of all runs may take together (`line_bytes`). Over it, ended runs that no view shows lose their lines, oldest run
/// first; the next view of one reads them from the daemon again.
const KEPT_LINE_BYTES: usize = 32 << 20;

impl Runs {
    /// Replaces one machine's runs with its snapshot. The runs of the other machines stay.
    fn replace(&mut self, machine: &str, seq: u64, items: Vec<Value>) {
        self.loaded = true;
        self.gaps += 1;
        self.seqs.insert(machine.to_owned(), seq);
        // A run that ended while the stream was away is not in the snapshot: keep what ended, drop what may be stale.
        self.items.retain(|_, d| machine_of(&d["run"]) != machine || is_final(&d["run"]["status"]));
        self.items.extend(items.into_iter().filter_map(|item| Some((item["run"]["id"].as_str()?.to_owned(), item))));
        // The lines written while the stream was away came in no event.
        for (_, lines) in self.lines.iter_mut().filter(|(run, _)| pin_key(run).0 == machine) {
            lines.caught_up = false;
        }
        self.prune();
    }

    fn forget_remote(&mut self) {
        self.gaps += 1;
        self.items.retain(|_, d| machine_of(&d["run"]) == LOCAL_MACHINE);
        self.lines.retain(|run, _| self.items.contains_key(run));
        self.seqs.retain(|machine, _| machine == LOCAL_MACHINE);
    }

    fn forget(&mut self, machine: &str) {
        self.gaps += 1;
        self.items.retain(|_, d| machine_of(&d["run"]) != machine);
        self.lines.retain(|run, _| self.items.contains_key(run));
        self.seqs.remove(machine);
    }

    fn apply(&mut self, machine: &str, seq: u64, kind: &str, data: Value) {
        match kind {
            // Lines carry their own ids, so the snapshot's seq does not decide them.
            "run.log" => {
                if let (Some(run), Some(lines)) = (data["run_id"].as_str(), data["lines"].as_array()) {
                    self.merge_lines(run, lines.clone());
                }
            }
            "run.created" | "run.updated" if seq > self.seqs.get(machine).copied().unwrap_or(0) => {
                self.seqs.insert(machine.to_owned(), seq);
                self.insert(data);
            }
            _ => {}
        }
    }

    /// Holds a run as `run.show` answered it (a run the stream has not named).
    pub fn insert(&mut self, detail: Value) {
        if let Some(id) = detail["run"]["id"].as_str().map(str::to_owned) {
            self.items.insert(id, detail);
            self.prune();
        }
    }

    /// Adds lines in any order, once each.
    pub fn merge_lines(&mut self, run: &str, lines: Vec<Value>) {
        let held = self.lines.entry(run.to_owned()).or_default();
        for line in lines {
            if let Some(id) = line["id"].as_i64() {
                held.insert(id, line);
            }
        }
        self.drop_lines_over(KEPT_LINE_BYTES, run);
    }

    /// `newest` just got lines, so it keeps them.
    fn drop_lines_over(&mut self, limit: usize, newest: &str) {
        let mut held: usize = self.lines.values().map(|lines| lines.bytes).sum();
        if held <= limit {
            return;
        }
        let mut unused: Vec<(String, String)> = self
            .lines
            .keys()
            .filter(|run| *run != newest && !self.viewed.contains_key(*run))
            .filter(|run| self.run(run).is_none_or(|run| is_final(&run["status"])))
            .map(|run| (self.run(run).and_then(|run| run["created_at"].as_str()).unwrap_or_default().to_owned(), run.clone()))
            .collect();
        unused.sort();
        for (_, run) in unused {
            if held <= limit {
                return;
            }
            held -= self.lines.remove(&run).map_or(0, |lines| lines.bytes);
        }
    }

    fn prune(&mut self) {
        let mut ended: Vec<(String, String)> = self
            .items
            .iter()
            .filter(|(id, d)| is_final(&d["run"]["status"]) && !self.viewed.contains_key(*id))
            .map(|(id, d)| (d["run"]["created_at"].as_str().unwrap_or_default().to_owned(), id.clone()))
            .collect();
        if ended.len() > KEPT_RUNS {
            ended.sort();
            for (_, id) in ended.drain(..ended.len() - KEPT_RUNS) {
                self.items.remove(&id);
                self.lines.remove(&id);
            }
        }
    }

    /// Holds runs as `run.list` answered them (no steps), except the ones the
    /// stream already named: their events are newer than the list.
    pub fn merge_listed(&mut self, runs: Vec<Value>) {
        for run in runs {
            if let Some(id) = run["id"].as_str().map(str::to_owned) {
                self.items.entry(id).or_insert_with(|| json!({ "run": run }));
            }
        }
        self.prune();
    }

    /// Whether the steps of a run are held, not only its list entry.
    pub fn has_detail(&self, id: &str) -> bool {
        self.items.get(id).is_some_and(|d| d.get("steps").is_some())
    }

    /// Every run held, newest first.
    pub fn newest_first(&self) -> Vec<&Value> {
        let mut runs: Vec<&Value> = self.items.values().map(|d| &d["run"]).collect();
        runs.sort_by(|a, b| (b["created_at"].as_str(), b["id"].as_str()).cmp(&(a["created_at"].as_str(), a["id"].as_str())));
        runs
    }

    pub fn run(&self, id: &str) -> Option<&Value> {
        self.items.get(id).map(|d| &d["run"])
    }

    pub fn steps(&self, id: &str) -> &[Value] {
        self.items.get(id).and_then(|d| d["steps"].as_array()).map_or(&[], Vec::as_slice)
    }

    /// The title of the step a run is on: the newest one still running.
    pub fn current_step(&self, id: &str) -> Option<String> {
        self.steps(id).iter().rev().find(|s| matches!(s["status"].as_str(), Some("running" | "queued"))).and_then(|s| s["title"].as_str()).map(str::to_owned)
    }

    /// The lines held for a run, oldest first.
    pub fn lines_of(&self, id: &str) -> Vec<Value> {
        self.lines.get(id).map(|l| l.by_id.values().cloned().collect()).unwrap_or_default()
    }

    /// The line id a catch-up asks `run.logs` to start after: no line up to it is missing.
    pub fn catch_up_after(&self, id: &str) -> i64 {
        self.lines.get(id).map_or(0, |l| l.by_id.keys().next_back().copied().filter(|_| l.caught_up).unwrap_or(l.read_to))
    }

    /// Moves each time the stream may have missed something: a view that shows a run then reads it again.
    pub fn gaps(&self) -> u64 {
        self.gaps
    }

    /// Holds a `run.show` answer to a call made at `gaps`, unless the stream said something newer since: it named the run, or a
    /// snapshot left the run out because it ended.
    pub fn insert_shown(&mut self, id: &str, gaps: u64, detail: Value) {
        if gaps == self.gaps && !self.has_detail(id) {
            self.insert(detail);
        }
    }

    /// Adds a `run.logs` answer to a call with `after`, made at `gaps`. Answers whether there is more to read. A short page is not the last one: the
    /// daemon also limits a page by its size.
    pub fn merge_page(&mut self, id: &str, after: i64, gaps: u64, page: &Value) -> bool {
        let lines = page["lines"].as_array().cloned().unwrap_or_default();
        // A page asked for before a gap does not say what was written during it.
        let last = gaps == self.gaps && (lines.is_empty() || page["finished"] == true);
        self.merge_lines(id, lines);
        let held = self.lines.entry(id.to_owned()).or_default();
        // The lines can go while a page is on its way, and a page from the middle then says nothing about the start.
        if held.caught_up || after <= held.read_to {
            held.read_to = held.read_to.max(page["next"].as_i64().unwrap_or(after));
            held.caught_up |= last;
        }
        !(last && held.caught_up)
    }
}

fn is_final(status: &Value) -> bool {
    matches!(status.as_str(), Some("succeeded" | "failed" | "cancelled"))
}

/// What waits for the person in one session's reviews, as `review.changed` and the `reviews` snapshot carry it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReviewSummary {
    /// The comments of open agent reviews.
    pub open: u32,
    /// An open agent review is newer than the last time the person looked.
    pub unseen: bool,
}

/// The review summaries of every session that has something waiting, by app session id (`s-1`, `box/s-1`).
#[derive(Debug, Default)]
struct ReviewSummaries {
    by_session: HashMap<String, ReviewSummary>,
    seqs: HashMap<String, u64>,
}

impl ReviewSummaries {
    fn replace(&mut self, machine: &str, seq: u64, rows: &[Value]) {
        self.by_session.retain(|session, _| !TerminalTags::is_of(machine, session));
        self.seqs.insert(machine.to_owned(), seq);
        for row in rows {
            self.set(row);
        }
    }

    fn apply(&mut self, machine: &str, seq: u64, data: &Value) {
        if self.seqs.get(machine).is_some_and(|&last| seq <= last) {
            return;
        }
        self.seqs.insert(machine.to_owned(), seq);
        self.set(data);
    }

    fn set(&mut self, row: &Value) {
        let Some(session) = row["session"].as_str() else { return };
        let summary = ReviewSummary { open: row["open"].as_u64().unwrap_or_default() as u32, unseen: row["unseen"].as_bool().unwrap_or_default() };
        if summary == ReviewSummary::default() {
            self.by_session.remove(session);
        } else {
            self.by_session.insert(session.to_owned(), summary);
        }
    }

    fn forget(&mut self, machine: &str) {
        self.by_session.retain(|session, _| !TerminalTags::is_of(machine, session));
        self.seqs.remove(machine);
    }
}

struct Shared {
    status: Status,
    /// The pending asks of every machine, by the app's ask id.
    asks: BTreeMap<String, Value>,
    /// How many `ask.changed` events came, so that a list asked for before one of them does not undo it.
    ask_changes: u64,
    /// What the last `ask.list` said: None before the first, an error while none has succeeded.
    ask_list: Option<Result<(), String>>,
    /// The machines the last `ask.list` got no answer from, each with why.
    ask_unreachable: Vec<(String, String)>,
    shares: crate::sharing::Shares,
    /// The conversations this computer joined as a guest.
    joined: crate::sharing::Joined,
    reviews: ReviewSummaries,
    /// How many `review.changed` events named each session, by the app's session id: a diff pane reads its reviews again when its count moves.
    review_changes: HashMap<String, u64>,
    /// How many times events of each machine may have been lost: this app connected, the machine linked, or either fell behind. A gap can hide
    /// any change, so every count of changes a view compares to read again (`inbox_changes`, `diff_changes`) includes the gaps of its machines.
    /// `machines_left` does not: a gap already moves those counts.
    gaps: HashMap<String, u64>,
    tasks: Tasks,
    task_groups: TaskGroups,
    /// What each linked machine's ktrl accepts, by the surface hash `machine.list` gives (`machine.surface`).
    surfaces: HashMap<String, std::sync::Arc<ktrlr_proto::surface::Surface>>,
    sessions: Sessions,
    runs: Runs,
    workspaces: Workspaces,
    machines: Machines,
    pins: Pins,
    session_orders: GroupOrders,
    terminal_tags: TerminalTags,
    drive_tags: DriveTags,
    inbox_tags: Vec<String>,
    workflow_tags: Vec<String>,
    /// How many `schedule.changed` events each workspace (by its id on the machine that owns it) has had: a view refetches its schedules when its count moves.
    schedule_changes: HashMap<String, u64>,
    /// How many `drive.changed` events each Drive project (by id) has had, and under `None` the ones that can change the
    /// project list: a Drive view reads again when the count it last saw moves.
    drive_changes: HashMap<Option<String>, u64>,
    /// How many `drive.changed` events named each document, by project id and path; `*` counts the ones that named the
    /// whole project. A Drive view reads its shown document again only when this moves, so a change to another file of
    /// the project, or under the Drive root, does not read it, resolve its links, match its terms and read its comments
    /// again (t-gfzr70ti: an iCloud Drive root sent such changes every few seconds).
    drive_path_changes: HashMap<(String, String), u64>,
    /// How many `inbox.*` events came, from any machine, and how many machines left: the inbox panel and the inbox views read again when it moves.
    inbox_changes: u64,
    /// How many `memory.*` events came, from any machine, and how many machines left: the Drive view's Memories page reads again when it moves.
    memory_changes: u64,
    /// How many times this machine's `daemon.json` changed: a view that shows its user (`user.show`) reads it again.
    daemon_config_changes: u64,
    /// How many `plugin.changed` events came from any machine, and how many machines left: a page that lists plugins reads again when it moves.
    plugin_changes: u64,
    /// How many times a machine went away: its link left `connected`, or it was removed. No snapshot follows, so no gap counts it.
    machines_left: u64,
    /// How many `drive.comments_changed` events named each document, by project id and path: a Drive view reads its comments again when the count moves.
    drive_comment_changes: HashMap<(String, String), u64>,
    /// How many `share.thread` events named each hosted share, by its id with the machine.
    share_thread_changes: HashMap<String, u64>,
    /// How many `diff.changed` events named each session, by the app's session id.
    diff_changes: HashMap<String, u64>,
    /// How many `file.changed` events named each watched file, by machine and absolute path.
    file_changes: HashMap<(String, String), u64>,
    /// The moves `drive.changed` events carried, newest last, each with its number and its project's id.
    drive_moves: VecDeque<(u64, String, Move)>,
    /// The number of the newest entry of `drive_moves`; it keeps counting when old entries drop.
    drive_move_count: u64,
    /// `drive.show` events until `take_drive_shows` hands them out.
    drive_shows: Vec<DriveShow>,
    /// Notification rows the daemon appended, oldest first, until `take_notifications` hands them out.
    notification_news: Vec<Value>,
    /// The history's unread count and how many times it was read: mods redraw on a change of either.
    notification_state: NotificationState,
    /// The unread history rows, newest first, for the bell to count the ones the settings let through.
    unread_notifications: Vec<Value>,
    /// This machine's daemon.json error as the daemon last said it; None while the file is good.
    config_error: Option<String>,
    /// A new daemon.json error that no toast has shown yet.
    config_error_news: Option<String>,
    /// The conversation view's state by the app's session id and agent terminal, for the conversations a view read
    /// with `conversation.show`. `conversation.item` and `conversation.changed` events keep them current; other
    /// conversations' events are dropped.
    conversations: HashMap<ConversationKey, Conversation>,
    /// The conversations a `conversation.show` is reading, with every event for them since the read began. The daemon
    /// built its answer at some moment of the read, and an event from either side of it can reach the app before the
    /// answer does: `set_conversation` applies them all again on top of it, so none is lost (t-mbizd9rv).
    reading: HashMap<ConversationKey, Reading>,
    /// Rises when a held conversation's agent or status changes, so the window publishes the rows and tabs that show them again.
    /// Items do not move it: they stream, and a publish is not cheap.
    conversation_heads: u64,
    /// What every blocked agent of a conversation waits on, also of the conversations no view shows.
    open_requests: crate::open_requests::OpenRequests,
    watchers: Vec<async_channel::Sender<()>>,
}

/// Which row an item is, whatever its place in the list, and its change counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemMark {
    pub row: u64,
    pub revision: u64,
}

impl ItemMark {
    fn new(revision: u64) -> Self {
        ItemMark { row: next_conversation_revision(), revision }
    }
}

/// A session's conversation as the conversation view shows it.
#[derive(Clone, Debug, Default)]
pub struct Conversation {
    /// `conversation.show`'s answer without its items: view, status, agent, error.
    pub view: Arc<Value>,
    /// The items, oldest first; an event replaces the one with its id or appends a new one.
    pub items: Vec<Value>,
    /// Beside `items`: a view remeasures only the items whose mark moved, and finds a row that changed its place.
    pub item_marks: Vec<ItemMark>,
    /// Rises with every change to the view or an item, so a view that saw this number has nothing to draw again.
    pub revision: u64,
    /// Events for it were lost: the daemon dropped a lagging stream's queue and sent a `missed` snapshot, or the stream
    /// reconnected. A snapshot carries no conversations, so the items and the turn's end in between only come back
    /// with a `conversation.show`, which an open view reads again.
    pub stale: bool,
}

impl Conversation {
    /// From a `conversation.show` answer.
    pub fn from_reply(mut reply: Value) -> Self {
        let items = reply.get_mut("items").map(Value::take).and_then(|i| match i {
            Value::Array(items) => Some(items),
            _ => None,
        });
        let items = items.unwrap_or_default();
        let revision = next_conversation_revision();
        Conversation { view: Arc::new(reply), item_marks: items.iter().map(|_| ItemMark::new(revision)).collect(), items, revision, stale: false }
    }

    /// Each item that `before` has stays the same row, with its counter when nothing in it changed.
    fn keep_marks_of(&mut self, before: &Conversation) {
        let held: HashMap<&str, usize> = before.items.iter().enumerate().filter_map(|(at, item)| Some((item["id"].as_str()?, at))).collect();
        for (item, mark) in self.items.iter().zip(&mut self.item_marks) {
            if let Some(&at) = item["id"].as_str().and_then(|id| held.get(id)) {
                let was = before.item_marks[at];
                *mark = if before.items[at] == *item { was } else { ItemMark { row: was.row, ..*mark } };
            }
        }
    }

    fn put(&mut self, item: Value) {
        self.revision = next_conversation_revision();
        // A streaming item is nearly always one of the last, so look from the end.
        match self.items.iter().rposition(|i| i["id"] == item["id"]) {
            Some(at) => {
                self.items[at] = item;
                self.item_marks[at].revision = self.revision;
            }
            None => {
                self.items.push(item);
                self.item_marks.push(ItemMark::new(self.revision));
            }
        }
    }

    /// Applies a `conversation.item` or `conversation.changed` event. Answers whether the agent or the status changed.
    fn apply(&mut self, kind: &str, mut data: Value) -> bool {
        match kind {
            "conversation.item" => {
                self.put(data["item"].take());
                false
            }
            // The agent's own record replaced the conversation (a resume, a reattach's replay), or an item went in before others: the
            // event carries every item.
            _ if data["items"].is_array() => {
                let mut next = Conversation::from_reply(data);
                next.keep_marks_of(self);
                *self = next;
                true
            }
            _ => self.set_view(data),
        }
    }

    /// Answers whether the agent or the status changed.
    fn set_view(&mut self, mut view: Value) -> bool {
        // An event that does not change the turns leaves them out, as it does the items.
        if view.get("turns").is_none()
            && let Some(turns) = self.view.get("turns")
        {
            view["turns"] = turns.clone();
        }
        let head = |v: &Value| (v["agent"].clone(), v["status"].clone());
        let moved = head(&self.view) != head(&view);
        self.view = Arc::new(view);
        self.revision = next_conversation_revision();
        moved
    }
}

/// A `conversation.show` in flight (`Shared::reading`).
#[derive(Default)]
struct Reading {
    /// Views reading it at once; the events stay until the last answer is held.
    readers: usize,
    events: Vec<(String, Value)>,
    /// A snapshot came during the read: events may be lost, so the answer is stale (`Conversation::stale`).
    lost: bool,
}

/// One counter for every conversation, so a conversation read again (`set_conversation`) never repeats a number a view saw.
fn next_conversation_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Shared {
    fn new() -> Self {
        Shared {
            status: Status { state: "starting", ..Status::default() },
            asks: BTreeMap::new(),
            ask_changes: 0,
            ask_list: None,
            ask_unreachable: Vec::new(),
            shares: crate::sharing::Shares::default(),
            joined: crate::sharing::Joined::default(),
            reviews: ReviewSummaries::default(),
            review_changes: HashMap::new(),
            gaps: HashMap::new(),
            tasks: Tasks::default(),
            task_groups: TaskGroups::new(),
            surfaces: HashMap::new(),
            sessions: Sessions::default(),
            runs: Runs::default(),
            workspaces: Workspaces::default(),
            machines: Machines::default(),
            pins: Pins::default(),
            session_orders: GroupOrders::default(),
            terminal_tags: TerminalTags::default(),
            drive_tags: DriveTags::default(),
            inbox_tags: Vec::new(),
            workflow_tags: Vec::new(),
            schedule_changes: HashMap::new(),
            drive_changes: HashMap::new(),
            drive_path_changes: HashMap::new(),
            drive_comment_changes: HashMap::new(),
            share_thread_changes: HashMap::new(),
            inbox_changes: 0,
            memory_changes: 0,
            daemon_config_changes: 0,
            plugin_changes: 0,
            machines_left: 0,
            diff_changes: HashMap::new(),
            file_changes: HashMap::new(),
            drive_moves: VecDeque::new(),
            drive_move_count: 0,
            drive_shows: Vec::new(),
            notification_news: Vec::new(),
            notification_state: NotificationState::default(),
            unread_notifications: Vec::new(),
            config_error: None,
            config_error_news: None,
            conversations: HashMap::new(),
            reading: HashMap::new(),
            conversation_heads: 0,
            open_requests: Default::default(),
            watchers: Vec::new(),
        }
    }

    /// Events of the machine this snapshot names were lost before it.
    fn apply_gap(&mut self, seq: u64, snapshot: Snapshot) {
        *self.gaps.entry(snapshot.machine.clone()).or_default() += 1;
        self.joined.missed(&snapshot.machine);
        self.apply_snapshot(seq, snapshot);
    }

    fn gaps_of(&self, machine: &str) -> u64 {
        self.gaps.get(machine).copied().unwrap_or_default()
    }

    fn all_gaps(&self) -> u64 {
        self.gaps.values().sum()
    }

    /// Replaces the state of the machine a snapshot names, from the subscribe reply, a `missed` or a hub `snapshot`.
    fn apply_snapshot(&mut self, seq: u64, mut snapshot: Snapshot) {
        for rows in [&mut snapshot.sessions, &mut snapshot.runs, &mut snapshot.tasks, &mut snapshot.workspaces].into_iter().flatten() {
            rows.iter_mut().for_each(own_ids);
        }
        let machine = snapshot.machine;
        self.sessions.replace(&machine, seq, snapshot.sessions);
        self.runs.replace(&machine, seq, snapshot.runs.unwrap_or_default());
        self.tasks.replace(&machine, seq, snapshot.tasks.unwrap_or_default());
        // A daemon that predates the topic sends no list: that is not an empty one.
        if let Some(rows) = snapshot.workspaces {
            self.workspaces.replace(&machine, seq, rows);
        }
        if let Some(rows) = snapshot.tags {
            self.terminal_tags.replace(&machine, seq, &rows);
            self.drive_tags.replace(&machine, seq, &rows);
        }
        if let Some(mut rows) = snapshot.reviews {
            rows.iter_mut().for_each(own_ids);
            self.reviews.replace(&machine, seq, &rows);
        }
        let mut lost = false;
        for (_, conversation) in self.conversations.iter_mut().filter(|((session, _), _)| machine_of_id(session) == machine) {
            conversation.stale = true;
            lost = true;
        }
        for (_, reading) in self.reading.iter_mut().filter(|((session, _), _)| machine_of_id(session) == machine) {
            reading.lost = true;
        }
        self.open_requests.lost(|(session, _)| machine_of_id(session) == machine);
        self.follow_requests();
        if lost {
            self.conversation_heads += 1;
        }
        // The machines and pins topics are the hub's own: a relayed machine has none.
        if machine == LOCAL_MACHINE {
            if let Some(config) = snapshot.config.as_ref().filter(|c| c["file"] == DAEMON_CONFIG_FILE) {
                self.note_config_error(config["error"].as_str());
            }
            self.machines.replace(seq, snapshot.machines.unwrap_or_default());
            request_surfaces();
            self.pins.replace(seq, &snapshot.pins.unwrap_or_default());
        }
    }

    fn apply_ask(&mut self, ask: Value) {
        let Some(id) = ask["id"].as_str().map(str::to_owned) else { return };
        self.ask_changes += 1;
        if ask["status"] == "pending" {
            self.asks.insert(id, ask);
        } else {
            self.asks.remove(&id);
        }
    }

    /// An event that names no paths counts for the whole project.
    fn count_drive_paths(&mut self, project: &str, paths: Vec<&str>) {
        let paths = if paths.is_empty() { vec!["*"] } else { paths };
        for path in paths {
            *self.drive_path_changes.entry((project.to_owned(), path.to_owned())).or_default() += 1;
        }
    }

    fn note_drive_moves(&mut self, data: &Value) {
        let Some(project) = data["project"].as_str() else { return };
        for entry in data["moves"].as_array().into_iter().flatten() {
            let (Some(from), Some(to)) = (entry["from"].as_str(), entry["to"].as_str()) else { continue };
            self.drive_move_count += 1;
            self.drive_moves.push_back((self.drive_move_count, project.to_owned(), Move { from: from.to_owned(), to: to.to_owned() }));
            if self.drive_moves.len() > DRIVE_MOVES_KEPT {
                self.drive_moves.pop_front();
            }
        }
    }

    fn moves_since(&self, cursor: u64) -> (u64, Vec<(String, Move)>) {
        let moves = self.drive_moves.iter().filter(|(n, ..)| *n > cursor).map(|(_, project, m)| (project.clone(), m.clone())).collect();
        (self.drive_move_count, moves)
    }

    /// Applies one event to its machine's records. Answers true when a machine's link left `connected`.
    fn apply_event(&mut self, event: Event) -> bool {
        let Event { seq, machine, kind, mut data } = event;
        own_ids(&mut data);
        if kind.starts_with("session.") {
            self.sessions.apply(&machine, seq, data);
            self.follow_requests();
        } else if kind == "ask.changed" {
            self.apply_ask(data);
        } else if kind == "share.changed" {
            if !self.shares.loaded {
                request_shares();
            }
            self.shares.apply(&data["share"]);
        } else if kind == "share.joined.changed" {
            self.apply_joined(&data);
        } else if kind == "share.row" {
            self.apply_joined_row(&data);
        } else if kind == "share.joined.document" {
            let id = data["joined"].as_str().map(|id| crate::sharing::state::qualify(data["machine"].as_str().unwrap_or("local"), id));
            self.joined.document_came(id.as_deref().unwrap_or_default());
        } else if kind == "share.joined.diff" {
            if let Some(id) = data["joined"].as_str() {
                self.joined.diff_came(&crate::sharing::state::qualify(data["machine"].as_str().unwrap_or("local"), id));
            }
        } else if kind == "share.joined.thread" {
            if let Some(id) = data["joined"].as_str() {
                self.joined.threads_changed(&crate::sharing::state::qualify(data["machine"].as_str().unwrap_or("local"), id));
            }
        } else if kind == "share.thread" {
            if let Some(id) = data["share"].as_str() {
                *self.share_thread_changes.entry(crate::sharing::state::qualify(data["machine"].as_str().unwrap_or("local"), id)).or_default() += 1;
            }
        } else if kind == "conversation.item" || kind == "conversation.changed" {
            let Some(session) = data["session"].as_str() else { return false };
            let Some(agent) = self.event_agent(session, &data) else { return false };
            let key = conversation_key(session, &agent);
            if let Some(reading) = self.reading.get_mut(&key) {
                reading.events.push((kind.clone(), data.clone()));
            }
            self.open_requests.apply(&key, &kind, &data);
            let Some(conversation) = self.conversations.get_mut(&key) else { return false };
            if conversation.apply(&kind, data) {
                self.conversation_heads += 1;
            }
        } else if kind.starts_with("run.") {
            self.runs.apply(&machine, seq, &kind, data);
        } else if kind.starts_with("task.") {
            self.tasks.apply(&machine, seq, &kind, data);
        } else if kind == "task_group.changed" {
            request_task_groups();
        } else if kind.starts_with("workspace.") {
            self.workspaces.apply(&machine, seq, &data);
        } else if kind == "schedule.changed" {
            self.apply_schedule_changed(&machine, &data);
        } else if kind == "review.changed" {
            self.reviews.apply(&machine, seq, &data);
            if let Some(session) = data["session"].as_str() {
                *self.review_changes.entry(session.to_owned()).or_default() += 1;
            }
        } else if kind == "tag.changed" {
            self.terminal_tags.apply(&machine, seq, &data);
            self.drive_tags.apply(&machine, seq, &data);
            // An open Drive tree shows its rows' tags, so it lists the project again.
            if data["kind"] == "drive" {
                *self.drive_changes.entry(data["project"].as_str().map(str::to_owned)).or_default() += 1;
            }
            // The Inbox and Workflows panels show their items' tags (an inbox's and its folder's), so they read their lists again.
            if matches!(data["kind"].as_str(), Some("inbox" | "folder" | "workflow")) {
                self.inbox_changes += 1;
            }
        } else if kind == "drive.changed" {
            *self.drive_changes.entry(data["project"].as_str().map(str::to_owned)).or_default() += 1;
            if let Some(project) = data["project"].as_str() {
                self.count_drive_paths(project, data["paths"].as_array().map(|paths| paths.iter().filter_map(Value::as_str).collect()).unwrap_or_default());
            }
            self.note_drive_moves(&data);
        } else if kind == "drive.comments_changed" {
            if let (Some(project), Some(path)) = (data["project"].as_str(), data["path"].as_str()) {
                *self.drive_comment_changes.entry((project.to_owned(), path.to_owned())).or_default() += 1;
            }
        } else if kind == "file.changed" {
            if let Some(path) = data["path"].as_str() {
                *self.file_changes.entry((machine.clone(), path.to_owned())).or_default() += 1;
            }
        } else if kind.starts_with("inbox.") || kind == "workflow.changed" || kind == "action.changed" {
            self.inbox_changes += 1;
        } else if kind.starts_with("memory.") {
            self.memory_changes += 1;
        } else if kind == "plugin.changed" {
            self.plugin_changes += 1;
        } else if kind == "kv.changed" {
            self.session_orders.apply(&machine, &data);
        } else if kind == "diff.changed" {
            if let Some(session) = data["session"].as_str() {
                *self.diff_changes.entry(session.to_owned()).or_default() += 1;
            }
        } else if kind == "drive.show" {
            if let (Some(session), Some(project), Some(path)) = (data["session"].as_str(), data["project"].as_str(), data["path"].as_str()) {
                let title = data["title"].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
                self.drive_shows.push(DriveShow { session: session.to_owned(), project: project.to_owned(), path: path.to_owned(), title });
            }
        } else if machine != LOCAL_MACHINE {
            // The machines and pins topics are the hub's own. A remote daemon.json can turn that machine's sharing on or off.
            if kind == "config.changed" && data["file"] == DAEMON_CONFIG_FILE {
                request_shares();
            }
        } else if kind == "config.invalid" || kind == "config.changed" {
            // Other config files (an inbox workflow) send the same events with their own `file`; the workflow's error shows in the inbox panel.
            if data["file"] == DAEMON_CONFIG_FILE {
                self.note_config_error(data["error"].as_str());
                self.daemon_config_changes += 1;
                request_shares();
            }
        } else if kind == "pins" {
            self.pins.apply(seq, &data);
        } else if kind.starts_with("machine.") {
            request_group_kv();
            if self.shares_need_listing(&kind, &data) {
                request_shares();
            }
            request_task_groups();
            // A machine that comes back sends a snapshot, which lists the asks. One that goes away sends only this.
            if kind == "machine.removed" || self.link_changes(&data) {
                request_asks();
            }
            let removed = (kind == "machine.removed").then(|| data["name"].as_str().map(str::to_owned)).flatten();
            let left = self.machines.apply(seq, &kind, data).is_some();
            request_surfaces();
            // No snapshot follows a machine that leaves, so the lists that merge every machine read again on this. It is not a gap:
            // the views open on that machine would read from one that cannot answer.
            if removed.is_some() || left {
                self.inbox_changes += 1;
                self.memory_changes += 1;
                self.plugin_changes += 1;
                self.machines_left += 1;
            }
            if let Some(name) = removed {
                self.sessions.forget(&name);
                self.runs.forget(&name);
                self.tasks.forget(&name);
                self.workspaces.forget(&name);
                self.terminal_tags.forget(&name);
                self.drive_tags.forget(&name);
                self.reviews.forget(&name);
            }
            return left;
        }
        false
    }

    /// Whether `share.list` must run again for this machine event: it has not answered yet (the first call failed or came before the stream),
    /// or the machine just linked and its shares were never listed. The topic sends a share only when it changes.
    fn shares_need_listing(&self, kind: &str, data: &Value) -> bool {
        if !self.shares.loaded {
            return true;
        }
        let Some(name) = data["name"].as_str() else { return false };
        kind == "machine.updated" && data["link"] == "connected" && self.machines.items.get(name).is_none_or(|row| row["link"] != "connected")
    }

    fn link_changes(&self, data: &Value) -> bool {
        let Some(name) = data["name"].as_str().filter(|_| data["link"].is_string()) else { return false };
        self.machines.items.get(name).is_none_or(|row| row["link"] != data["link"])
    }

    /// Takes one read of the history: the rows that are news (oldest first), the unread count, and the unread rows (newest first), None
    /// when that read failed. The news then joins the rows known before: a question's toast closes once its row is not among them.
    fn apply_notifications(&mut self, fresh: Vec<Value>, unread: u64, unread_rows: Option<Vec<Value>>) {
        match unread_rows {
            Some(rows) => self.unread_notifications = rows,
            None => {
                let known: HashSet<i64> = self.unread_notifications.iter().filter_map(|row| row["id"].as_i64()).collect();
                let news = fresh.iter().rev().filter(|row| row["read_at"].is_null() && row["id"].as_i64().is_some_and(|id| !known.contains(&id))).cloned();
                self.unread_notifications.splice(0..0, news);
            }
        }
        self.notification_news.extend(fresh);
        self.notification_state = NotificationState { unread, changed: self.notification_state.changed + 1 };
    }

    /// Only a change to a new error is news: a reconnect that sends the same error again shows no second toast.
    fn note_config_error(&mut self, error: Option<&str>) {
        if self.config_error.as_deref() == error {
            return;
        }
        self.config_error = error.map(str::to_owned);
        self.config_error_news = self.config_error.clone();
    }

    /// The event names the workspace by the owning daemon's own machine name ("local"); the key is rebuilt under the machine the event came from, which is how the app names it.
    fn apply_schedule_changed(&mut self, machine: &str, data: &Value) {
        let Some(key) = data["workspace"].as_str().and_then(|id| id.split_once("/workspace/")).map(|(_, key)| key) else { return };
        *self.schedule_changes.entry(format!("{machine}/workspace/{key}")).or_default() += 1;
    }

    /// Applies the machines of a `task.list` reply that are listed from the hub's copy, under the same rule as `apply_listed`.
    fn apply_listed_tasks(&mut self, reply: &Value) {
        let rows = reply["tasks"].as_array().map(Vec::as_slice).unwrap_or_default();
        for entry in reply["machines"].as_array().into_iter().flatten() {
            let Some(name) = entry["name"].as_str().filter(|n| *n != LOCAL_MACHINE) else { continue };
            if entry["stale"] != true || self.machines.items.get(name).is_some_and(|m| m["link"] == "connected") {
                continue;
            }
            let mine = rows.iter().filter(|r| machine_of(r) == name).cloned().collect();
            self.tasks.replace_stale(name, entry["as_of"].as_str(), mine);
        }
    }

    /// Holds the runs of a `run.list` reply under what the stream said. A machine the hub listed from its copy (`stale`) marks its rows; one whose link is connected in the store is skipped, as its stream is newer than the reply.
    fn apply_listed_runs(&mut self, reply: &Value) {
        let stale: Vec<&str> = reply["machines"].as_array().into_iter().flatten().filter(|m| m["stale"] == true).filter_map(|m| m["name"].as_str()).collect();
        let connected = |name: &str| self.machines.items.get(name).is_some_and(|m| m["link"] == "connected");
        let rows: Vec<Value> = reply["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let machine = machine_of(row);
                if !stale.contains(&machine) {
                    return Some(row.clone());
                }
                (!connected(machine)).then(|| {
                    let mut row = row.clone();
                    row["stale"] = json!(true);
                    row
                })
            })
            .collect();
        self.runs.merge_listed(rows);
    }

    /// Applies the machines of a `workspace.list` reply that are listed from the hub's copy, under the same rule as `apply_listed`.
    fn apply_listed_workspaces(&mut self, reply: &Value) {
        let rows = reply["workspaces"].as_array().map(Vec::as_slice).unwrap_or_default();
        for entry in reply["machines"].as_array().into_iter().flatten() {
            let Some(name) = entry["name"].as_str().filter(|n| *n != LOCAL_MACHINE) else { continue };
            if entry["stale"] != true || self.machines.items.get(name).is_some_and(|m| m["link"] == "connected") {
                continue;
            }
            let mine = rows.iter().filter(|r| machine_of(r) == name).cloned().collect();
            self.workspaces.replace_stale(name, entry["as_of"].as_str(), mine);
        }
    }

    /// Applies the machines of a `session.list` reply that are listed from the hub's copy. A machine whose link is connected in the store is skipped: its snapshot is newer than the reply may be.
    fn apply_listed(&mut self, reply: &Value) {
        let rows = reply["sessions"].as_array().map(Vec::as_slice).unwrap_or_default();
        for entry in reply["machines"].as_array().into_iter().flatten() {
            let Some(name) = entry["name"].as_str().filter(|n| *n != LOCAL_MACHINE) else { continue };
            if entry["stale"] != true || self.machines.items.get(name).is_some_and(|m| m["link"] == "connected") {
                continue;
            }
            let mine = rows.iter().filter(|r| machine_of(r) == name).cloned().collect();
            self.sessions.replace_stale(name, entry["as_of"].as_str(), mine);
        }
        self.sessions.loaded = true;
    }
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(|| Mutex::new(Shared::new()));

/// The connections `call` uses. A connection answers one call at a time, so one slow call (a Drive read on a
/// cloud-synced folder, a git read in a big checkout) queues every call behind it on the same connection, and a click
/// that waits on a call does nothing until that queue drains: 21 s on one machine (t-gok1gqo6). The daemon serves each
/// connection on its own thread, and the slow ops take no state lock, so calls on different connections run side by
/// side.
static CALLS: Pool = Pool::new(Limits { wait: Duration::from_secs(65), tell: Duration::from_secs(3), answer: Duration::from_secs(60) });

/// Which connections a call may use.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lane {
    /// Reads that can take seconds and come in bursts: they share `BULK` connections and never take another lane's.
    Bulk,
    /// Everything else, which a click or a mod waits on: it has connections of its own and borrows an idle bulk one.
    Interactive,
    /// The images of a conversation. Their files can hang, and a long chat asks for many at once.
    Image,
}

const BULK: usize = 2;
const INTERACTIVE: usize = 2;
pub const IMAGE: usize = 2;
const SLOTS: usize = BULK + INTERACTIVE + IMAGE;
/// How many connections calls of one op may hold. An interactive call may use four, so an op that hangs leaves two (t-0ca6u78j).
const PER_OP: usize = 2;

/// The longest wait for a connection of a call on the UI thread, which freezes the window: opening a terminal still makes one.
/// It goes ahead of the calls that wait off it.
const UI_WAIT: Duration = Duration::from_secs(5);

/// Ops whose calls take the bulk lane: the ones that queued the others on a slow Drive or a big checkout (t-gok1gqo6).
const BULK_OPS: &[&str] = &["repo.info", "memory.list", "glossary.match"];

fn lane(method: &str) -> Lane {
    if method == "conversation.image" {
        Lane::Image
    } else if method.starts_with("drive.") || method.starts_with("diff.") || BULK_OPS.contains(&method) {
        Lane::Bulk
    } else {
        Lane::Interactive
    }
}

/// `wait`: the longest wait for a free connection, after which the call fails unsent. Longer than `answer`, so a call that
/// waits behind one the daemon never answers still gets its connection. `tell`: a wait this long logs what
/// holds the connections. `answer`: the longest wait for the daemon's answer.
#[derive(Clone, Copy)]
struct Limits {
    wait: Duration,
    tell: Duration,
    answer: Duration,
}

/// `BULK` connections for the bulk lane, then `INTERACTIVE` for the interactive one, then `IMAGE`; each opened when a call needs it.
struct Pool {
    slots: Mutex<Slots>,
    freed: std::sync::Condvar,
    next_ticket: std::sync::atomic::AtomicU64,
    limits: Limits,
}

struct Slots {
    /// The kept connection of each slot that no call holds.
    idle: [Option<Client>; SLOTS],
    held: [Option<Held>; SLOTS],
    /// The calls that wait, oldest first.
    waiting: std::collections::VecDeque<(u64, String)>,
}

struct Held {
    method: String,
    since: std::time::Instant,
}

impl Slots {
    /// A free connection that `method` may take.
    fn free(&self, method: &str) -> Option<usize> {
        if self.held.iter().flatten().filter(|held| held.method == method).count() >= PER_OP {
            return None;
        }
        let (own, spare) = match lane(method) {
            Lane::Bulk => (0..BULK, 0..0),
            Lane::Interactive => (BULK..BULK + INTERACTIVE, 0..BULK),
            Lane::Image => (BULK + INTERACTIVE..SLOTS, 0..0),
        };
        own.chain(spare).find(|i| self.held[*i].is_none())
    }

    /// The connection for the call with `ticket`, unless an older call can take one now.
    fn turn(&self, ticket: u64, method: &str) -> Option<usize> {
        let older = self.waiting.iter().take_while(|(t, _)| *t != ticket).any(|(_, waiting)| self.free(waiting).is_some());
        if older { None } else { self.free(method) }
    }

    /// The calls that hold a connection and for how long, longest first.
    fn holders(&self) -> String {
        let mut held: Vec<&Held> = self.held.iter().flatten().collect();
        held.sort_by_key(|held| held.since);
        held.iter().map(|held| format!("{} {}s", held.method, held.since.elapsed().as_secs())).collect::<Vec<_>>().join(", ")
    }
}

impl Pool {
    const fn new(limits: Limits) -> Pool {
        let slots = Slots { idle: [const { None }; SLOTS], held: [const { None }; SLOTS], waiting: std::collections::VecDeque::new() };
        Pool { slots: Mutex::new(slots), freed: std::sync::Condvar::new(), next_ticket: std::sync::atomic::AtomicU64::new(0), limits }
    }

    fn lock(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The first connection that comes free for `method`, oldest call first. Fails when none does within the limit.
    fn checkout(&self, method: &str) -> Result<Turn<'_>, RpcError> {
        let asked = std::time::Instant::now();
        let urgent = crate::ui_watch::on_ui_thread();
        let limit = if urgent { UI_WAIT.min(self.limits.wait) } else { self.limits.wait };
        let ticket = self.next_ticket.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Before the lock below, so it drops after it and can take the lock itself.
        let _waiting = Waiting { pool: self, ticket };
        let mut slots = self.lock();
        if urgent {
            slots.waiting.push_front((ticket, method.to_owned()));
        } else {
            slots.waiting.push_back((ticket, method.to_owned()));
        }
        let mut told = false;
        let taken = loop {
            if let Some(slot) = slots.turn(ticket, method) {
                break Ok(slot);
            }
            let waited = asked.elapsed();
            if waited >= self.limits.tell && !told {
                told = true;
                tracing::warn!(method, waited_ms = waited.as_millis() as u64, held = slots.holders(), "a daemon call waits for a connection");
            }
            if waited >= limit {
                let message = format!("the ktrl daemon is busy, so {method} was not sent; these calls have not ended: {}", slots.holders());
                break Err(RpcError::new(ErrorKind::Unavailable, message).hint("try again in a moment"));
            }
            let next = if told { limit } else { self.limits.tell.min(limit) };
            slots = self.freed.wait_timeout(slots, next.saturating_sub(waited)).unwrap_or_else(std::sync::PoisonError::into_inner).0;
        };
        let slot = taken?;
        slots.held[slot] = Some(Held { method: method.to_owned(), since: std::time::Instant::now() });
        let client = slots.idle[slot].take();
        Ok(Turn { pool: self, slot, client })
    }
}

/// A call's place among those that wait. Left behind, it would hold up every later call, so it goes also on a panic.
struct Waiting<'a> {
    pool: &'a Pool,
    ticket: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.pool.lock().waiting.retain(|(ticket, _)| *ticket != self.ticket);
        // A call behind this one may have waited only for its turn.
        self.pool.freed.notify_all();
    }
}

/// A connection one call holds. Dropping it frees the slot and keeps the client for the next call.
struct Turn<'a> {
    pool: &'a Pool,
    slot: usize,
    client: Option<Client>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut slots = self.pool.lock();
        slots.held[self.slot] = None;
        slots.idle[self.slot] = self.client.take();
        self.pool.freed.notify_all();
    }
}

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
thread_local! {
    /// The counts this test moved by hand. All tests share `SHARED`, and a count that another test moved there makes a view here read again.
    static COUNTED_HERE: std::cell::RefCell<Shared> = std::cell::RefCell::new(Shared::new());
    static CONNECTED_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
impl Shared {
    /// Swaps every count that a view compares to read again.
    fn swap_counts(&mut self, other: &mut Shared) {
        use std::mem::swap;
        swap(&mut self.gaps, &mut other.gaps);
        swap(&mut self.review_changes, &mut other.review_changes);
        swap(&mut self.schedule_changes, &mut other.schedule_changes);
        swap(&mut self.drive_changes, &mut other.drive_changes);
        swap(&mut self.drive_path_changes, &mut other.drive_path_changes);
        swap(&mut self.drive_comment_changes, &mut other.drive_comment_changes);
        swap(&mut self.share_thread_changes, &mut other.share_thread_changes);
        swap(&mut self.drive_moves, &mut other.drive_moves);
        swap(&mut self.drive_move_count, &mut other.drive_move_count);
        swap(&mut self.inbox_changes, &mut other.inbox_changes);
        swap(&mut self.memory_changes, &mut other.memory_changes);
        swap(&mut self.daemon_config_changes, &mut other.daemon_config_changes);
        swap(&mut self.plugin_changes, &mut other.plugin_changes);
        swap(&mut self.machines_left, &mut other.machines_left);
        swap(&mut self.diff_changes, &mut other.diff_changes);
        swap(&mut self.file_changes, &mut other.file_changes);
    }
}

#[cfg(test)]
fn count_here(count: impl FnOnce(&mut Shared)) {
    COUNTED_HERE.with_borrow_mut(count);
}

/// Reads a count that views compare to read again.
fn counted(count: impl Fn(&Shared) -> u64) -> u64 {
    let total = count(&shared());
    #[cfg(test)]
    let total = total + COUNTED_HERE.with_borrow(|here| count(here));
    total
}

/// Reads the log of Drive moves. A cursor counts the moves of one log, so a test has only its own.
fn with_drive_moves<T>(read: impl FnOnce(&Shared) -> T) -> T {
    #[cfg(not(test))]
    return read(&shared());
    #[cfg(test)]
    COUNTED_HERE.with_borrow(read)
}

/// Changes something and wakes every watcher once.
fn change(f: impl FnOnce(&mut Shared)) {
    let mut s = shared();
    f(&mut s);
    s.watchers.retain(|w| !matches!(w.try_send(()), Err(async_channel::TrySendError::Closed(_))));
}

pub fn status() -> Status {
    shared().status.clone()
}

/// Reads the task state under the lock.
pub fn with_tasks<T>(f: impl FnOnce(&Tasks) -> T) -> T {
    f(&shared().tasks)
}

/// Reads the session state under the lock.
pub fn with_sessions<T>(f: impl FnOnce(&Sessions) -> T) -> T {
    f(&shared().sessions)
}

/// The sessions whose create failed since the last call, each once.
pub fn take_failed_creates() -> Vec<String> {
    std::mem::take(&mut shared().sessions.failed_creates)
}

/// An agent's request to show a Drive document beside its session (`drive.show`), ids as the hub qualifies them.
#[derive(Clone, Debug, PartialEq)]
pub struct DriveShow {
    pub session: String,
    pub project: String,
    pub path: String,
    pub title: Option<String>,
}

/// This machine's daemon.json error, once per new error.
pub fn take_config_error() -> Option<String> {
    shared().config_error_news.take()
}

/// Whether this machine's daemon.json has an error now. False once the file reads well again.
pub fn has_config_error() -> bool {
    shared().config_error.is_some()
}

/// The `drive.show` requests seen since the last call, in order. Only events count: a snapshot is never a request.
pub fn take_drive_shows() -> Vec<DriveShow> {
    std::mem::take(&mut shared().drive_shows)
}

/// The unread count the daemon's notification history had at the last read, and how many reads there were.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct NotificationState {
    pub unread: u64,
    pub changed: u64,
}

pub fn notification_state() -> NotificationState {
    shared().notification_state
}

/// Runs `f` over the newest unread history rows, newest first.
pub fn with_unread_notifications<R>(f: impl FnOnce(&[Value]) -> R) -> R {
    f(&shared().unread_notifications)
}

/// The notification rows appended since the last call, oldest first. Rows already in the history when the app connected are never in it.
pub fn take_notifications() -> Vec<Value> {
    std::mem::take(&mut shared().notification_news)
}

/// Queues a notification row without waking the watchers, which belong to windows in other tests on other threads.
#[cfg(test)]
pub fn push_notification_for_test(row: Value) {
    shared().notification_news.push(row);
}

/// Sets the unread rows a window test's bell counts.
#[cfg(test)]
pub fn set_unread_notifications_for_test(rows: Vec<Value>) {
    let mut s = shared();
    s.notification_state = NotificationState { unread: rows.len() as u64, changed: s.notification_state.changed + 1 };
    s.unread_notifications = rows;
}

/// The `notification.read` calls a window made, for window tests: they never reach a daemon.
#[cfg(test)]
pub static READ_CALLS_FOR_TEST: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// Queues a `drive.show` request without waking the watchers, which belong to windows in other tests on other threads.
#[cfg(test)]
pub fn push_drive_show(show: DriveShow) {
    shared().drive_shows.push(show);
}

/// Reads the session and task state together, under one lock.
pub fn with_sessions_and_tasks<T>(f: impl FnOnce(&Sessions, &Tasks) -> T) -> T {
    let shared = shared();
    f(&shared.sessions, &shared.tasks)
}

/// Reads the session and run state together, under one lock.
pub fn with_sessions_and_runs<T>(f: impl FnOnce(&Sessions, &Runs) -> T) -> T {
    let shared = shared();
    f(&shared.sessions, &shared.runs)
}

/// Reads the workspace state under the lock.
/// How many `drive.changed` events named `project`; `None` counts the ones that can change the project list.
pub fn drive_changes(project: Option<&str>) -> u64 {
    counted(|shared| {
        let gaps = project.map_or_else(|| shared.all_gaps(), |project| shared.gaps_of(machine_of_id(project)));
        shared.drive_changes.get(&project.map(str::to_owned)).copied().unwrap_or_default() + gaps
    })
}

/// How many times a machine went offline or was removed. Drive reads its project list again when it moves, apart from
/// `drive_changes(None)`, which also lists the open project again: a machine that left cannot answer that, and the tree would go.
pub fn machines_left() -> u64 {
    counted(|shared| shared.machines_left)
}

/// Counts a machine that left for the views of this test.
#[cfg(test)]
pub fn count_machine_left_for_test() {
    count_here(|here| here.machines_left += 1);
}

/// How many `drive.changed` events named the document `path` of `project`, or the whole project.
pub fn drive_document_changes(project: &str, path: &str) -> u64 {
    counted(|shared| {
        let count = |path: &str| shared.drive_path_changes.get(&(project.to_owned(), path.to_owned())).copied().unwrap_or_default();
        count(path) + count("*") + shared.gaps_of(machine_of_id(project))
    })
}

/// `drive_document_changes` without what counts for every document at once: a change of the whole project, and a gap in its
/// machine's events, which each connect makes.
pub fn drive_document_named(project: &str, path: &str) -> u64 {
    counted(|shared| shared.drive_path_changes.get(&(project.to_owned(), path.to_owned())).copied().unwrap_or_default())
}

/// How many `drive.comments_changed` events named the document `path` of `project`.
pub fn drive_comment_changes(project: &str, path: &str) -> u64 {
    counted(|shared| shared.drive_comment_changes.get(&(project.to_owned(), path.to_owned())).copied().unwrap_or_default() + shared.gaps_of(machine_of_id(project)))
}

/// How many `share.thread` events named a document of the hosted share `share`, by its id with the machine.
pub fn share_thread_changes(share: &str) -> u64 {
    counted(|shared| shared.share_thread_changes.get(share).copied().unwrap_or_default() + shared.gaps_of(machine_of_id(share)))
}

/// Counts a `drive.comments_changed` for the views of this test.
#[cfg(test)]
pub fn count_drive_comment_change_for_test(project: &str, path: &str) {
    count_here(|here| *here.drive_comment_changes.entry((project.to_owned(), path.to_owned())).or_default() += 1);
}

/// How many `file.changed` events named the file at `path` on `machine`: a file view reads it again when it moves.
pub fn file_changes(machine: &str, path: &str) -> u64 {
    counted(|shared| shared.file_changes.get(&(machine.to_owned(), path.to_owned())).copied().unwrap_or_default() + shared.gaps_of(machine))
}

/// Counts a `file.changed` for the views of this test.
#[cfg(test)]
pub fn count_file_change_for_test(machine: &str, path: &str) {
    count_here(|here| *here.file_changes.entry((machine.to_owned(), path.to_owned())).or_default() += 1);
}

/// How many `diff.changed` events named `session`: a diff pane reads again when it moves.
pub fn diff_changes(session: &str) -> u64 {
    counted(|shared| shared.diff_changes.get(session).copied().unwrap_or_default() + shared.gaps_of(machine_of_id(session)))
}

/// How many `review.changed` events named `session`: a diff pane reads its reviews again when it moves.
pub fn review_changes(session: &str) -> u64 {
    counted(|shared| shared.review_changes.get(session).copied().unwrap_or_default() + shared.gaps_of(machine_of_id(session)))
}

/// What waits in `session`'s reviews; the default when nothing does.
pub fn review_summary(session: &str) -> ReviewSummary {
    shared().reviews.by_session.get(session).copied().unwrap_or_default()
}

/// A document or folder a `drive.changed` event says moved, as project-relative paths.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub from: String,
    pub to: String,
}

/// How many moves the log keeps. A view reads it on each change, so only a view that sleeps through this
/// many moves misses one, and it then reads its document again and finds it gone.
const DRIVE_MOVES_KEPT: usize = 64;

/// The cursor a new Drive view starts from: it never replays moves from before it existed.
pub fn drive_moves_now() -> u64 {
    with_drive_moves(|shared| shared.drive_move_count)
}

/// The moves (with their project's id) after `cursor`, oldest first, and the cursor to ask from next time.
/// Each view keeps its own cursor, so every pane and window sees each move once.
pub fn drive_moves_since(cursor: u64) -> (u64, Vec<(String, Move)>) {
    with_drive_moves(|shared| shared.moves_since(cursor))
}

/// Counts a `drive.changed` with moves, like `apply_event`, for the views of this test.
#[cfg(test)]
pub fn count_drive_moves_for_test(project: &str, moves: &[(&str, &str)]) {
    let moves: Vec<Value> = moves.iter().map(|(from, to)| json!({ "from": from, "to": to })).collect();
    count_here(|here| here.note_drive_moves(&json!({ "project": project, "moves": moves })));
}

/// Counts a gap in `machine`'s events for the views of this test. The counts over all machines (memories, inbox, plugins, Drive projects) move
/// for any machine.
#[cfg(test)]
pub fn count_gap_for_test(machine: &str) {
    count_here(|here| *here.gaps.entry(machine.to_owned()).or_default() += 1);
}

/// Counts a `memory.*` event for the views of this test.
#[cfg(test)]
pub fn count_memory_change_for_test() {
    count_here(|here| here.memory_changes += 1);
}

/// Counts a `drive.changed` for the views of this test.
#[cfg(test)]
pub fn count_drive_change_for_test(project: Option<&str>) {
    count_drive_paths_change_for_test(project, &[]);
}

/// As `count_drive_change_for_test`, for an event that names `paths`.
#[cfg(test)]
pub fn count_drive_paths_change_for_test(project: Option<&str>, paths: &[&str]) {
    count_here(|here| {
        *here.drive_changes.entry(project.map(str::to_owned)).or_default() += 1;
        if let Some(project) = project {
            here.count_drive_paths(project, paths.to_vec());
        }
    });
}

pub fn with_workspaces<T>(f: impl FnOnce(&Workspaces) -> T) -> T {
    f(&shared().workspaces)
}

/// How many times a workspace's schedules changed (a pause, a resume, a fire) since the app started.
pub fn schedule_changes(workspace: &str) -> u64 {
    counted(|shared| shared.schedule_changes.get(workspace).copied().unwrap_or(0) + shared.gaps_of(machine_of_id(workspace)))
}

static CONNECTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times the app has connected to its daemon. A view that read through the daemon compares it to see a
/// reconnect: a call made while the daemon restarted (an upgrade) failed or was lost, and no `drive.changed` will
/// repeat it.
pub fn connects() -> u64 {
    let connects = CONNECTS.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    let connects = connects + CONNECTED_HERE.get();
    connects
}

/// Counts a connect without a daemon, for the views of this test that compare `connects()`.
#[cfg(test)]
pub fn count_connect_for_test() {
    CONNECTED_HERE.set(CONNECTED_HERE.get() + 1);
}

/// Whether the store has `machine` with its link up. Unknown machines are not connected.
pub fn machine_connected(machine: &str) -> bool {
    shared().machines.items.get(machine).is_some_and(|m| m["link"] == "connected")
}

/// Reads the machine state under the lock.
pub fn with_machines<T>(f: impl FnOnce(&Machines) -> T) -> T {
    f(&shared().machines)
}

/// The tags on the inboxes and folders the Inbox panel last listed, for tag suggestions.
pub fn with_inbox_tags<T>(f: impl FnOnce(&[String]) -> T) -> T {
    f(&shared().inbox_tags)
}

/// Stores them without waking watchers: the panel that lists them is the one that sets them.
pub fn set_inbox_tags(tags: Vec<String>) {
    shared().inbox_tags = tags;
}

/// The tags on the workflows the Workflows panel last listed, for tag suggestions.
pub fn with_workflow_tags<T>(f: impl FnOnce(&[String]) -> T) -> T {
    f(&shared().workflow_tags)
}

/// Stores them without waking watchers: the panel that lists them is the one that sets them.
pub fn set_workflow_tags(tags: Vec<String>) {
    shared().workflow_tags = tags;
}

/// Reads the terminal tags under the lock.
pub fn with_terminal_tags<T>(f: impl FnOnce(&TerminalTags) -> T) -> T {
    f(&shared().terminal_tags)
}

/// Reads the tagged Drive items under the lock.
pub fn with_drive_tags<T>(f: impl FnOnce(&DriveTags) -> T) -> T {
    f(&shared().drive_tags)
}

/// Tagged Drive items as a running daemon would send them, for window tests: `tag.changed` rows of kind drive.
#[cfg(test)]
pub fn set_drive_tags_for_test(rows: &[Value]) {
    change(|s| {
        for row in rows {
            let machine = row["id"].as_str().and_then(|id| id.split_once('/')).map_or(LOCAL_MACHINE, |(m, _)| m).to_owned();
            s.drive_tags.set(&machine, row);
        }
    });
}

/// Terminal tags as a running daemon would send them, for window tests: `(address, tags)`.
#[cfg(test)]
pub fn set_terminal_tags_for_test(tags: &[(&str, &[&str])]) {
    change(|s| {
        for (address, list) in tags {
            s.terminal_tags.by_address.insert((*address).to_owned(), list.iter().map(|t| (*t).to_owned()).collect());
        }
    });
}

/// Reads the pin state under the lock.
pub fn with_pins<T>(f: impl FnOnce(&Pins) -> T) -> T {
    f(&shared().pins)
}

/// Pins as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_pins_for_test(pins: Vec<Value>) {
    change(|s| s.pins.replace(1, &pins));
}

/// One conversation: an agent of a session, by the session's app id and the agent's name.
pub type ConversationKey = (String, String);

fn conversation_key(session: &str, agent: &str) -> ConversationKey {
    (session.to_owned(), agent.to_owned())
}

/// Reads a conversation, by the app's session id and the agent's name, when a view read it.
pub fn with_conversation<T>(session: &str, agent: &str, f: impl FnOnce(Option<&Conversation>) -> T) -> T {
    f(shared().conversations.get(&conversation_key(session, agent)))
}

/// Everything that waits for the person, on every machine, read under one lock.
pub fn needs_you() -> crate::needs_you::Snapshot {
    let shared = shared();
    let sources = crate::needs_you::Sources {
        asks: pending_asks_of(&shared, has_questions),
        sessions: &shared.sessions.items,
        requests: &shared.open_requests,
        shares: &shared.shares,
        unreachable: &shared.ask_unreachable,
        shell_waiting: &|session, agent| shared.conversations.get(&conversation_key(session, agent)).and_then(|c| c.view.get("shell_waiting")?.as_u64()).unwrap_or(0),
    };
    crate::needs_you::Snapshot {
        read: shared.ask_list.clone(),
        list: crate::needs_you::List::build(sources, |machine| shared.sessions.current(Some(machine))),
        unreachable: shared.ask_unreachable.clone(),
    }
}

/// Starts a read of a conversation: call it before `conversation.show`, and end it with `set_conversation` or
/// `abandon_conversation_read`. Its events from now on are kept for the answer.
pub fn begin_conversation_read(session: &str, agent: &str) {
    shared().begin_read(conversation_key(session, agent));
}

/// Ends a read that got no answer.
pub fn abandon_conversation_read(session: &str, agent: &str) {
    shared().end_read(&conversation_key(session, agent));
}

/// Holds a conversation from a `conversation.show` answer, so its events apply from now on.
pub fn set_conversation(session: &str, agent: &str, reply: Value) {
    change(|s| s.hold_conversation(conversation_key(session, agent), reply));
}

impl Shared {
    /// The answer, then every event that came during its read, in order. Events from before the daemon built the
    /// answer apply again and later ones bring each item back to its newest state, so the result is current.
    fn hold_conversation(&mut self, key: ConversationKey, reply: Value) {
        let mut conversation = Conversation::from_reply(reply);
        if let Some(reading) = self.reading.get(&key) {
            for (kind, data) in &reading.events {
                conversation.apply(kind, data.clone());
            }
            conversation.stale = reading.lost;
        }
        self.end_read(&key);
        self.conversations.insert(key, conversation);
        self.conversation_heads += 1;
    }

    /// The agent a conversation event is about: its `agent_name`. A machine whose ktrl predates the field sends its agent by `terminal`, and
    /// none for the session's oldest agent that is not closed.
    fn event_agent(&self, session: &str, data: &Value) -> Option<String> {
        let named = data["agent_name"].as_str().or_else(|| data["terminal"].as_str());
        named.map(str::to_owned).or_else(|| crate::sessions::agents::oldest_open(self.sessions.items.get(session)?))
    }

    /// Asks for a read of each agent that waits in a conversation and was not read since it began to.
    fn follow_requests(&mut self) {
        for key in self.open_requests.follow(&self.waiting_in_conversations()) {
            self.open_requests.begin_read(key.clone());
            let _ = REQUEST_READ.0.try_send(key);
        }
    }

    fn waiting_in_conversations(&self) -> HashSet<ConversationKey> {
        use crate::sessions::agents;
        let waits = |a: &&Value| a["status"] == "blocked" && agents::is_running(a) && agents::in_conversation(a);
        let active = self.sessions.items.iter().filter(|(_, item)| item["state"] != "stopped");
        active.flat_map(|(id, item)| agents::of(item).iter().filter(waits).filter_map(|a| Some(conversation_key(id, a["name"].as_str()?)))).collect()
    }

    fn begin_read(&mut self, key: ConversationKey) {
        self.reading.entry(key).or_default().readers += 1;
    }

    fn end_read(&mut self, key: &ConversationKey) {
        if let Some(reading) = self.reading.get_mut(key) {
            reading.readers = reading.readers.saturating_sub(1);
            if reading.readers == 0 {
                self.reading.remove(key);
            }
        }
    }
}

/// The machine an id the app holds names: another machine's ids start with its name (`box/s-1`), this machine's are bare.
fn machine_of_id(id: &str) -> &str {
    id.split_once('/').map_or(LOCAL_MACHINE, |(machine, _)| machine)
}

/// Whether a held conversation lost events and must be read again (`Conversation::stale`).
pub fn conversation_stale(session: &str, agent: &str) -> bool {
    shared().conversations.get(&conversation_key(session, agent)).is_some_and(|conversation| conversation.stale)
}

/// `Shared::conversation_heads`.
pub fn conversation_heads() -> u64 {
    shared().conversation_heads
}

/// Changes the view part of a held conversation from an answer without items (`conversation.send`, `.answer`, `.switch`).
pub fn update_conversation_view(session: &str, agent: &str, view: Value) {
    change(|s| {
        if s.conversations.get_mut(&conversation_key(session, agent)).is_some_and(|conversation| conversation.set_view(view)) {
            s.conversation_heads += 1;
        }
    });
}

/// Reads the run state under the lock.
pub fn with_runs<T>(f: impl FnOnce(&Runs) -> T) -> T {
    f(&shared().runs)
}

/// Keeps the lines of a run in memory while it lives: a run view holds one, because it reads the lines only when it opens and after a gap in the stream.
pub struct ViewedRun(String);

pub fn view_run(id: &str) -> ViewedRun {
    *shared().runs.viewed.entry(id.to_owned()).or_default() += 1;
    ViewedRun(id.to_owned())
}

impl Drop for ViewedRun {
    fn drop(&mut self) {
        let viewed = &mut shared().runs.viewed;
        if let Some(views) = viewed.get_mut(&self.0) {
            *views -= 1;
            if *views == 0 {
                viewed.remove(&self.0);
            }
        }
    }
}

/// Holds the runs a `run.list` reply names.
pub fn apply_listed_runs(reply: &Value) {
    change(|s| s.apply_listed_runs(reply));
}

/// Changes the run state and wakes the watchers: what a run view does with a `run.show` or `run.logs` answer.
pub fn update_runs(f: impl FnOnce(&mut Runs)) {
    change(|s| f(&mut s.runs));
}

/// Held by every test that sets runs: the daemon's state is one static, and tests run in parallel.
#[cfg(test)]
pub fn runs_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_runs_for_test(items: Vec<Value>) {
    change(|s| {
        s.runs = Runs::default();
        s.runs.replace(LOCAL_MACHINE, 1, items);
    });
}

/// One run event, for window tests.
#[cfg(test)]
pub fn apply_run_event_for_test(seq: u64, kind: &str, data: Value) {
    change(|s| s.runs.apply(LOCAL_MACHINE, seq, kind, data));
}

/// One session event, for window tests.
#[cfg(test)]
pub fn apply_session_event_for_test(seq: u64, data: Value) {
    change(|s| s.sessions.apply(LOCAL_MACHINE, seq, data));
}

/// One machine's snapshot or `missed`, as `{machine, sessions, runs}`, for window tests.
#[cfg(test)]
pub fn apply_snapshot_for_test(seq: u64, snapshot: Value) {
    change(|s| s.apply_snapshot(seq, serde_json::from_value(snapshot).expect("a snapshot")));
}

/// One event of any machine, for window tests. Its records are for every test, its counts only for this one.
#[cfg(test)]
pub fn apply_event_for_test(event: Value) {
    let event = serde_json::from_value(event).expect("an event");
    change(|s| {
        count_here(|here| {
            s.swap_counts(here);
            s.apply_event(event);
            s.swap_counts(here);
        });
    });
}

/// A `session.list` reply, for window tests.
#[cfg(test)]
pub fn apply_listed_for_test(reply: &Value) {
    change(|s| s.apply_listed(reply));
}

/// Machines as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_machines_for_test(items: Vec<Value>) {
    change(|s| s.machines.replace(1, items));
}

#[cfg(test)]
pub fn set_own_machine_id_for_test(id: &str) {
    change(|s| s.machines.own_id = Some(id.to_owned()));
}

/// Workspaces of this machine as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_workspaces_for_test(rows: Vec<Value>) {
    change(|s| {
        s.workspaces = Workspaces::default();
        s.workspaces.replace(LOCAL_MACHINE, 1, rows);
    });
}

/// Sessions as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_sessions_for_test(items: Vec<Value>) {
    change(|s| {
        s.sessions = Sessions { changes: s.sessions.changes, ..Sessions::default() };
        s.sessions.replace(LOCAL_MACHINE, 1, Some(items));
    });
}

/// One machine's sessions as its snapshot sent them (None: a snapshot with no list), each row `stale` when `stale`, for
/// window tests of remote, stale and not-yet-current machines. Other machines' rows stay.
#[cfg(test)]
pub fn set_machine_sessions_for_test(machine: &str, items: Option<Vec<Value>>, stale: bool) {
    change(|s| match stale {
        true => s.sessions.replace_stale(machine, None, items.unwrap_or_default()),
        false => s.sessions.replace(machine, 1, items),
    });
}

/// Tasks as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_tasks_for_test(items: Vec<Value>) {
    change(|s| {
        s.tasks = Tasks { changes: s.tasks.changes, ..Tasks::default() };
        s.tasks.replace(LOCAL_MACHINE, 1, items);
    });
}

/// Fires (coalesced) after the status, the tasks or the sessions change.
pub fn watch() -> async_channel::Receiver<()> {
    let (tx, rx) = async_channel::bounded(1);
    shared().watchers.push(tx);
    rx
}

/// Calls `on_change` on a view each time the daemon's state moves, for as long as the view lives.
/// Keep the task in the view. Every view that follows the daemon watches through this.
///
/// Under test nothing is watched. The daemon state is one per process, so a change one test
/// makes would wake another test's view from the wrong thread, and the test scheduler refuses
/// that. A test calls the view's handler itself.
pub fn watch_view<V: 'static>(cx: &mut gpui::Context<V>, mut on_change: impl FnMut(&mut V, &mut gpui::Context<V>) + 'static) -> gpui::Task<()> {
    if cfg!(test) {
        return gpui::Task::ready(());
    }
    let changes = watch();
    cx.spawn(async move |this, cx| {
        while changes.recv().await.is_ok() {
            if this.update(cx, |view, cx| on_change(view, cx)).is_err() {
                break;
            }
        }
    })
}

/// `watch_view` for a handler that needs the view's window.
pub fn watch_view_in<V: 'static>(window: &gpui::Window, cx: &mut gpui::Context<V>, mut on_change: impl FnMut(&mut V, &mut gpui::Window, &mut gpui::Context<V>) + 'static) -> gpui::Task<()> {
    if cfg!(test) {
        return gpui::Task::ready(());
    }
    let changes = watch();
    cx.spawn_in(window, async move |this, cx| {
        while changes.recv().await.is_ok() {
            if this.update_in(cx, |view, window, cx| on_change(view, window, cx)).is_err() {
                break;
            }
        }
    })
}

/// Whether a view that follows a change counter reads again on this daemon news: when the counter moved since it
/// last looked (`seen`, which this catches up), or while its last read failed. A view restored with the window reads
/// before the daemon answers, and the daemon's answer to the app's connect is news but moves no counter.
pub fn read_again(seen: &mut u64, now: u64, failed: bool) -> bool {
    let moved = *seen != now;
    *seen = now;
    moved || failed
}

fn client_name() -> String {
    format!("{}{}", ktrlr_proto::APP_CLIENT, env!("CARGO_PKG_VERSION"))
}

/// The `ktrl` that ships beside this executable: in the app bundle, the
/// release folder, or `target/<profile>` for a build from source.
/// A dev build's daemon stops with the app, so a dev copy that is killed or
/// crashes does not leave a daemon behind. A release daemon outlives the app
/// on purpose: it keeps serving `ktrl` and agents.
fn launcher(ktrl: PathBuf) -> Launcher {
    let launcher = Launcher::new(ktrl);
    if cfg!(debug_assertions) { launcher.exit_with(std::process::id()) } else { launcher }
}

pub fn ktrl_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.with_file_name(format!("ktrl{}", std::env::consts::EXE_SUFFIX)))
}

/// Starts the supervisor. Call once, at app start.
pub fn start() {
    if let Err(e) = std::thread::Builder::new().name("ktrl-stale".into()).spawn(refresh_stale_loop) {
        tracing::warn!("cannot start the offline sessions thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-asks".into()).spawn(ask_loop) {
        tracing::warn!("cannot start the asks thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-shares".into()).spawn(share_loop) {
        tracing::warn!("cannot start the shares thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-joined".into()).spawn(joined_loop) {
        tracing::warn!("cannot start the joined shares thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-requests".into()).spawn(request_loop) {
        tracing::warn!("cannot start the thread that reads what agents wait on: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-group-kv".into()).spawn(group_kv_loop) {
        tracing::warn!("cannot start the group colours thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-surfaces".into()).spawn(surfaces_loop) {
        tracing::warn!("cannot start the machine surfaces thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-task-groups".into()).spawn(task_groups_loop) {
        tracing::warn!("cannot start the task groups thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-notifications".into()).spawn(notification_loop) {
        tracing::warn!("cannot start the notifications thread: {e}");
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-daemon".into()).spawn(supervise) {
        change(|s| s.status = failed(&RpcError::new(ErrorKind::Internal, format!("cannot start the daemon thread: {e}"))));
    }
}

fn failed(e: &RpcError) -> Status {
    Status { state: "failed", error: Some(e.message.clone()), hint: Some(e.data.hint.clone()).filter(|h| !h.is_empty()), ..Status::default() }
}

fn supervise() {
    let paths = crate::mods::daemon_paths();
    let mut backoff = Duration::from_secs(1);
    loop {
        let launcher = ktrl_path().filter(|p| p.is_file()).map(launcher);
        match follow(&paths, launcher.as_ref()) {
            // It ran and then went away (daemon.stop, a crash, a replacement
            // by a newer client): try again soon.
            Ok(()) => backoff = Duration::from_secs(1),
            Err(mut e) => {
                if launcher.is_none() && e.kind() == ErrorKind::Unavailable {
                    e = e.hint("ktrl is not beside the app to start one; build it with `cargo build -p ktrl`");
                }
                tracing::warn!("ktrl daemon: {}", e.message);
                change(|s| s.status = failed(&e));
            }
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

/// One connection's life: connect, subscribe, apply events until the stream
/// ends. Ok means it was connected and the daemon then went away.
fn follow(paths: &Paths, launcher: Option<&Launcher>) -> Result<(), RpcError> {
    change(|s| s.status.state = "starting");
    crate::launch_log::mark("daemon_connect", "");
    let hello = HelloParams { client: Some(client_name()), channel: crate::update::app_channel().map(|c| c.as_str().to_owned()), ..HelloParams::default() };
    let (client, connected) = ktrlr_client::connect_with(paths, launcher, hello)?;
    crate::launch_log::mark("daemon_connected", if connected.replaced.is_some() { "replaced" } else { "" });
    if let Some(old) = &connected.replaced {
        tracing::info!("replaced ktrl daemon {old} with {}", connected.version);
    }
    let (reply, mut events) = client.subscribe(vec![
        Topic::Tasks,
        Topic::Sessions,
        Topic::Runs,
        Topic::Machines,
        Topic::Pins,
        Topic::Workspaces,
        Topic::Drive,
        Topic::Tags,
        Topic::Reviews,
        Topic::Config,
        Topic::Notifications,
        Topic::Inbox,
        Topic::Memories,
        Topic::Kv,
        Topic::Plugins,
        Topic::Shares,
    ])?;
    CONNECTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    change(|s| {
        s.status = Status { state: "connected", version: Some(connected.version.clone()), newer: connected.newer(), replaced: connected.replaced.clone(), error: None, hint: None };
        s.machines.own_id = Some(connected.machine_id.clone()).filter(|id| !id.is_empty());
        // The hub sends a snapshot for each connected machine after this reply. A machine that is not connected gets its rows from `session.list`.
        s.sessions.forget_remote();
        s.runs.forget_remote();
        s.tasks.forget_remote();
        s.workspaces.forget_remote();
        s.apply_gap(reply.seq, reply.snapshot);
    });
    request_stale_refresh();
    request_group_kv();
    request_task_groups();
    request_asks();
    request_shares();
    // Rows appended while the stream was down count as news; the first connect only learns where the history ends.
    request_notification_fetch();
    loop {
        match events.next() {
            Ok(Notice::Event(event)) => {
                // A read changes the unread count that the bell shows, so every notification event refreshes it.
                if event.kind == "notification" {
                    request_notification_fetch();
                }
                let mut left = false;
                change(|s| left = s.apply_event(event));
                if left {
                    request_stale_refresh();
                }
            }
            Ok(Notice::Missed(missed)) => {
                // The history is this daemon's own: a row that a linked machine's gap brings is an event of its own.
                if missed.snapshot.machine == LOCAL_MACHINE {
                    request_notification_fetch();
                }
                change(|s| s.apply_gap(missed.seq, missed.snapshot));
                request_group_kv();
                request_task_groups();
                request_asks();
                request_shares();
            }
            // A machine that links also sends `machine.updated`, which lists the rest.
            Ok(Notice::Snapshot(linked)) => {
                change(|s| s.apply_gap(linked.seq, linked.snapshot));
                request_asks();
            }
            Ok(Notice::Heartbeat) => {}
            Err(e) => {
                tracing::info!("ktrl daemon stream ended: {}", e.message);
                change(|s| s.status.state = "starting");
                return Ok(());
            }
        }
    }
}

/// Wakes the thread that asks `session.list` for the sessions of machines that are not connected.
static STALE_REFRESH: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));

fn request_stale_refresh() {
    let _ = STALE_REFRESH.0.try_send(());
}

/// Wakes the thread that reads new notification rows.
static NOTIFICATION_FETCH: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));

fn request_notification_fetch() {
    let _ = NOTIFICATION_FETCH.0.try_send(());
}

/// The most rows one fetch takes. A longer gap (the daemon was away) delivers only the newest.
const NOTIFICATION_BATCH: u32 = 50;

/// The most unread rows the bell looks at: the daemon keeps 1000 history rows, so this is every unread one.
const UNREAD_ROWS: u32 = 1000;

/// Turns the daemon's `appended` events into rows for the window. The event only carries ids, so this reads
/// `notification.list`. `delivered` is the highest row id already handed out: the first read only sets it, so
/// history from before the app started is never delivered, and a reconnect resumes from it.
fn notification_loop() {
    let mut delivered: Option<i64> = None;
    // While the daemon is away every fetch fails: the first failure and the recovery log at info, the repeats at debug.
    let mut failing = false;
    while NOTIFICATION_FETCH.1.recv_blocking().is_ok() {
        let limit = if delivered.is_some() { NOTIFICATION_BATCH } else { 1 };
        let reply = match call("notification.list", json!({ "limit": limit })) {
            Ok(reply) => reply,
            Err(e) => {
                if std::mem::replace(&mut failing, true) {
                    tracing::debug!("notification.list: {}", ktrlr_proto::log::redact(&e.message));
                } else {
                    tracing::info!("notification.list: {}", ktrlr_proto::log::redact(&e.message));
                }
                continue;
            }
        };
        if std::mem::replace(&mut failing, false) {
            tracing::info!("notification.list answers again");
        }
        let rows = reply["notifications"].as_array().map(Vec::as_slice).unwrap_or_default();
        let fresh = take_fresh(&mut delivered, rows);
        let unread = reply["unread"].as_u64().unwrap_or(0);
        let unread_rows = if unread == 0 {
            Some(Vec::new())
        } else {
            match call("notification.list", json!({ "unread": true, "limit": UNREAD_ROWS })) {
                Ok(reply) => Some(reply["notifications"].as_array().cloned().unwrap_or_default()),
                Err(e) => {
                    tracing::debug!("notification.list unread: {}", ktrlr_proto::log::redact(&e.message));
                    None
                }
            }
        };
        change(|s| s.apply_notifications(fresh, unread, unread_rows));
    }
}

/// The rows above `delivered`, oldest first, and the new mark. With no mark yet (the first read since the app
/// started) it only sets one, so the history from before is not news.
fn take_fresh(delivered: &mut Option<i64>, rows: &[Value]) -> Vec<Value> {
    let newest = rows.iter().filter_map(|r| r["id"].as_i64()).max();
    let Some(mark) = *delivered else {
        *delivered = Some(newest.unwrap_or(0));
        return Vec::new();
    };
    let mut fresh: Vec<Value> = rows.iter().filter(|r| r["id"].as_i64().is_some_and(|id| id > mark)).cloned().collect();
    fresh.sort_by_key(|r| r["id"].as_i64());
    if let Some(newest) = newest.filter(|n| *n > mark) {
        *delivered = Some(newest);
    }
    fresh
}

/// Offline machines send no events, so their rows come only from `session.list` and `task.list`, which the hub answers from its copy. It runs on its own connection so a slow machine (3 s) never holds up `call`.
fn refresh_stale_loop() {
    while STALE_REFRESH.1.recv_blocking().is_ok() {
        if !with_machines(Machines::not_connected) {
            continue;
        }
        let client = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name());
        let mut client = match client {
            Ok(client) => client,
            Err(e) => {
                tracing::info!("listing offline machines: {}", e.message);
                continue;
            }
        };
        match client.call("session.list", json!({})) {
            Ok(reply) => change(|s| s.apply_listed(&reply)),
            Err(e) => tracing::info!("session.list for offline machines: {}", e.message),
        }
        match client.call("task.list", json!({ "status": "all" })) {
            Ok(reply) => change(|s| s.apply_listed_tasks(&reply)),
            Err(e) => tracing::info!("task.list for offline machines: {}", e.message),
        }
        match client.call("workspace.list", json!({})) {
            Ok(reply) => change(|s| s.apply_listed_workspaces(&reply)),
            Err(e) => tracing::info!("workspace.list for offline machines: {}", e.message),
        }
    }
}

/// Wakes the thread that reads every connected machine's group colours and session orders.
static GROUP_KV_REFRESH: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));

static ASK_REFRESH: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));

fn request_asks() {
    let _ = ASK_REFRESH.0.try_send(());
}

const ASK_RETRY: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(10) };
const ASK_RETRY_MAX: Duration = ASK_RETRY.saturating_mul(12);

/// The last wait before the asks are listed again for a connected machine that did not answer. It grows, since a machine whose ktrl has no
/// `ask.list` never answers.
#[derive(Default)]
struct AskRetry(Option<Duration>);

impl AskRetry {
    /// `wait` says whether it took the wait: one that already runs keeps its length.
    fn listed(&mut self, unanswered: bool, wait: impl FnOnce(Duration) -> bool) {
        if !unanswered {
            self.0 = None;
            return;
        }
        let next = self.0.map_or(ASK_RETRY, |last| (last * 2).min(ASK_RETRY_MAX));
        if wait(next) {
            self.0 = Some(next);
        }
    }
}

/// One wait at a time, however many lists came back without a machine. False when one already runs.
fn request_asks_later(after: Duration) -> bool {
    static WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if WAITING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    let waiter = std::thread::Builder::new().name("ktrl-asks-retry".into()).spawn(move || {
        std::thread::sleep(after);
        WAITING.store(false, std::sync::atomic::Ordering::SeqCst);
        request_asks();
    });
    if let Err(e) = waiter {
        WAITING.store(false, std::sync::atomic::Ordering::SeqCst);
        tracing::warn!("cannot wait to list the asks again: {e}");
        return false;
    }
    true
}

static SHARE_REFRESH: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));

fn request_shares() {
    let _ = SHARE_REFRESH.0.try_send(());
}

/// The topic sends a share only when it changes, so the shares of every machine are listed when the stream starts and after a gap. Its own connection
/// keeps a slow machine from holding up `call`.
fn share_loop() {
    while SHARE_REFRESH.1.recv_blocking().is_ok() {
        let (seen, joined_seen) = with_sharing(|shares, joined| (shares.mark(), joined.mark()));
        let listed = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()).and_then(|mut client| client.call("share.list", json!({})));
        match listed {
            Ok(mut reply) => {
                own_ids(&mut reply);
                let machines = settings_machines(&reply);
                let mut read = Vec::new();
                change(|s| {
                    s.shares.replace(&reply, seen);
                    read = s.joined.replace(&reply, joined_seen);
                });
                read.into_iter().for_each(request_joined_read);
                // After the list is applied: a slow machine's settings must not hold the shares back.
                let answers = sharing_settings(&machines);
                change(|s| {
                    s.shares.set_enabled(&machines, &answers);
                });
            }
            Err(e) => tracing::info!("share.list: {}", e.message),
        }
    }
}

/// This computer and each connected machine: the ones whose `share.settings` can be read.
fn settings_machines(listed: &Value) -> std::collections::BTreeSet<String> {
    let connected = listed["machines"].as_array().into_iter().flatten().filter(|m| m["state"] == "connected").filter_map(|m| m["name"].as_str());
    std::iter::once(LOCAL_MACHINE).chain(connected).map(str::to_owned).collect()
}

/// What `share.settings` says about each machine's sharing. A machine whose read failed has no entry, so the app keeps what it knew.
/// Runs on the share loop's thread.
fn sharing_settings(machines: &std::collections::BTreeSet<String>) -> std::collections::BTreeMap<String, bool> {
    let Ok(mut client) = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()) else { return Default::default() };
    read_sharing_settings(machines, |op, params| client.call(op, params).ok())
}

/// `call` answers one daemon op, or nothing when it failed.
fn read_sharing_settings(machines: &std::collections::BTreeSet<String>, mut call: impl FnMut(&str, Value) -> Option<Value>) -> std::collections::BTreeMap<String, bool> {
    machines
        .iter()
        .filter_map(|machine| {
            let reply = call("share.settings", json!({ "machine": machine }))?;
            Some((machine.clone(), reply["enabled"].as_bool()?))
        })
        .collect()
}

static JOINED_READ: LazyLock<(async_channel::Sender<String>, async_channel::Receiver<String>)> = LazyLock::new(async_channel::unbounded);

fn request_joined_read(id: String) {
    let _ = JOINED_READ.0.try_send(id);
}

/// Reads the rows of a joined share with `share.joined` when its revision moved or events were lost. Its own connection keeps a slow read from holding up `call`.
fn joined_loop() {
    while let Ok(id) = JOINED_READ.1.recv_blocking() {
        let stamp = shared().joined.start_read(&id);
        let read = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()).and_then(|mut client| client.call("share.joined", json!({ "joined": id })));
        match read {
            Ok(mut reply) => {
                own_ids(&mut reply);
                change(|s| s.hold_joined(&id, reply, stamp));
            }
            Err(e) => tracing::info!("share.joined: {}", e.message),
        }
    }
}

static REQUEST_READ: LazyLock<(async_channel::Sender<ConversationKey>, async_channel::Receiver<ConversationKey>)> = LazyLock::new(async_channel::unbounded);

/// Reads what an agent waits on. A thread and a connection each, so a slow machine holds up neither the others nor `call`; few agents wait at once.
fn request_loop() {
    while let Ok(key) = REQUEST_READ.1.recv_blocking() {
        let reader = key.clone();
        let spawned = std::thread::Builder::new().name("ktrl-request".into()).spawn(move || {
            let params = json!({ "session": reader.0, "agent": reader.1 });
            let shown = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()).and_then(|mut client| client.call("conversation.show", params));
            if let Err(e) = &shown {
                tracing::info!("conversation.show for what an agent waits on: {}", e.message);
            }
            change(|s| {
                s.open_requests.end_read(&reader, shown.as_ref().ok());
                s.follow_requests();
            });
        });
        if let Err(e) = spawned {
            tracing::warn!("cannot read what an agent waits on: {e}");
            change(|s| s.open_requests.end_read(&key, None));
        }
    }
}

fn joined_key(id: &str) -> ConversationKey {
    conversation_key(&crate::sharing::joined::conversation_session(id), crate::sharing::joined::CONVERSATION_AGENT)
}

/// What the conversation view holds as the head of a joined conversation: the agent, and a live line while the host's agent works.
/// The host says only whether its agent works, and an agent that waits for an answer works (`share::working`): an open ask among the
/// rows is what says it waits, so a host older than the app reads the same. The words fit a guest who may answer and one who may not.
fn joined_head(agent: String, working: bool, items: &[Value]) -> Value {
    // An ask left over from an earlier turn (cut off) is no wait: only the rows after the last message of a person count.
    let this_turn = items.iter().rev().take_while(|item| item["kind"] != "user");
    let waits = working && this_turn.into_iter().any(|item| item["tool"]["status"] == "asking");
    let (status, activity) = match (working, waits) {
        (_, true) => ("blocked", Some("Waiting for an answer")),
        (true, false) => ("working", Some("Working")),
        (false, _) => ("idle", None),
    };
    let mut head = json!({ "agent": agent, "view": "conversation", "status": status });
    if let Some(words) = activity {
        head["activity"] = json!(words);
    }
    head
}

impl Conversation {
    /// A joined conversation's head after a row moved: an ask that opens or gets its answer changes what the agent does.
    fn follow_joined_asks(&mut self) {
        let working = matches!(self.view["status"].as_str(), Some("working" | "blocked"));
        let head = joined_head(self.view["agent"].as_str().unwrap_or_default().to_owned(), working, &self.items);
        if head["status"] != self.view["status"] {
            self.set_view(head);
        }
    }
}

impl Shared {
    fn apply_joined(&mut self, data: &Value) {
        let machine = data["machine"].as_str().unwrap_or("local");
        let Some(id) = self.joined.apply(machine, &data["joined"]) else {
            self.refresh_joined_head(machine, &data["joined"]);
            return;
        };
        request_joined_read(id);
    }

    /// The host's agent started or stopped working: the held conversation's head says so, so its live line follows.
    fn refresh_joined_head(&mut self, machine: &str, raw: &Value) {
        let Ok(mut view) = serde_json::from_value::<crate::sharing::JoinedView>(raw.clone()) else { return };
        if view.machine.is_empty() {
            view.machine = machine.to_owned();
        }
        if let Some(conversation) = self.conversations.get_mut(&joined_key(&view.qualified_id())) {
            let head = joined_head(view.agent_name(), view.working, &conversation.items);
            conversation.set_view(head);
        }
    }

    fn apply_joined_row(&mut self, data: &Value) {
        let machine = data["machine"].as_str().unwrap_or("local");
        let Some(id) = data["joined"].as_str().map(|id| crate::sharing::state::qualify(machine, id)) else { return };
        if self.joined.row(&id, &data["row"]) == crate::sharing::joined::RowAction::Apply {
            if let Some(conversation) = self.conversations.get_mut(&joined_key(&id)) {
                conversation.put(data["row"].clone());
                conversation.follow_joined_asks();
            }
        }
    }

    /// The answer of `share.joined`: its rows become the conversation, and rows that came during the read go on top of it.
    fn hold_joined(&mut self, id: &str, mut reply: Value, stamp: Option<u64>) {
        let Some(rows) = reply.get_mut("rows").map(Value::take) else { return };
        let Ok(mut view) = serde_json::from_value::<crate::sharing::JoinedView>(reply.clone()) else { return };
        if view.machine.is_empty() {
            view.machine = id.split_once('/').map_or("local", |(machine, _)| machine).to_owned();
        }
        let mut head = joined_head(view.agent_name(), view.working, &[]);
        head["items"] = rows;
        let mut conversation = Conversation::from_reply(head);
        for row in self.joined.rows_held(id, view.revision) {
            conversation.put(row);
        }
        conversation.follow_joined_asks();
        self.conversations.insert(joined_key(id), conversation);
        self.conversation_heads += 1;
        self.joined.apply_read(id, stamp, &reply);
    }
}

/// The answer of `share.join`, so the dialog finds its share before the first event brings it.
pub fn note_joined(machine: &str, view: &Value) {
    change(|s| s.joined.note(machine, view));
}

/// Reads the joined shares under the lock.
pub fn with_joined<T>(f: impl FnOnce(&crate::sharing::Joined) -> T) -> T {
    f(&shared().joined)
}

/// The app is done with a joined share the daemon forgot or ended: its rows and its entry go.
pub fn forget_joined(id: &str) {
    change(|s| {
        let session = crate::sharing::joined::conversation_session(id);
        s.conversations.retain(|(held, _), _| *held != session);
        s.joined.forget(id);
    });
}

#[cfg(test)]
pub fn apply_joined_for_test(machine: &str, view: Value) {
    change(|s| {
        s.joined.apply(machine, &view);
        s.refresh_joined_head(machine, &view);
    });
}

#[cfg(test)]
pub fn mark_joined_listed_for_test() {
    change(|s| s.joined.listed = true);
}

#[cfg(test)]
pub fn hold_joined_for_test(id: &str, reply: Value) {
    let stamp = shared().joined.stamp(id);
    change(|s| s.hold_joined(id, reply, stamp));
}

#[cfg(test)]
pub fn apply_joined_row_for_test(machine: &str, joined: &str, row: Value) {
    change(|s| s.apply_joined_row(&json!({ "machine": machine, "joined": joined, "row": row })));
}

/// The hosted and the joined shares under one lock. Never call another reader of the shared state inside `f`: the lock is not re-entrant.
pub fn with_sharing<T>(f: impl FnOnce(&crate::sharing::Shares, &crate::sharing::Joined) -> T) -> T {
    let shared = shared();
    f(&shared.shares, &shared.joined)
}

pub fn with_shares<T>(f: impl FnOnce(&crate::sharing::Shares) -> T) -> T {
    f(&shared().shares)
}

/// How many times the shares changed, from any machine.
pub fn share_changes() -> u64 {
    shared().shares.changes
}

/// What `sharing()` gives mods: it moves when a share changes, when this machine's daemon.json changes and on every connect or gap, which are the
/// times `share.settings` may answer differently.
pub fn sharing_changes() -> u64 {
    let s = shared();
    s.shares.changes + s.joined.changes + s.daemon_config_changes + s.gaps_of(LOCAL_MACHINE)
}

/// What waits for the host across every machine: mods read it as `sharing().waiting`.
pub fn sharing_waiting() -> usize {
    shared().shares.waiting_for_host()
}

/// Whether sharing is announced (on for a machine, a share hosted, or a joined share open), and mods read it as `sharing().on`.
pub fn sharing_on() -> bool {
    let s = shared();
    s.shares.is_announced(!s.joined.open_ids().is_empty())
}

/// The guests who left after losing the connection since the last call.
pub fn take_departures() -> Vec<crate::sharing::Departure> {
    shared().shares.take_departures()
}

pub fn take_role_changes() -> Vec<crate::sharing::state::RoleChange> {
    shared().shares.take_role_changes()
}

/// The news about Editors since the last call: messages that wait again and messages that did not reach the agent.
pub fn take_editor_notes() -> Vec<crate::sharing::state::EditorNote> {
    shared().shares.take_editor_notes()
}

/// The invite links that turned themselves off since the last call.
pub fn take_invite_ends() -> Vec<crate::sharing::state::InviteEnd> {
    shared().shares.take_invite_ends()
}

/// The join requests that came since the last call.
pub fn take_join_requests() -> Vec<crate::sharing::JoinRequest> {
    shared().shares.take_requests()
}

/// A `share.list` answer, as the share loop applies it (without the joined shares).
#[cfg(test)]
pub fn replace_shares_for_test(listed: Value) {
    change(|s| s.shares.replace_now(&listed));
}

#[cfg(test)]
pub fn apply_share_for_test(share: Value) {
    change(|s| s.shares.apply(&share));
}

/// The pending asks of every machine are listed when the stream starts and after each snapshot, since a snapshot does not name those of a
/// linked machine and an older ktrl names none; `ask.changed` keeps them current between. Its own connection keeps a slow machine from holding up `call`.
fn ask_loop() {
    let mut retry = AskRetry::default();
    while ASK_REFRESH.1.recv_blocking().is_ok() {
        let changes = shared().ask_changes;
        let listed = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()).and_then(|mut client| client.call("ask.list", json!({})));
        match listed {
            Ok(mut reply) => {
                own_ids(&mut reply);
                change(|s| {
                    if s.ask_changes != changes {
                        return request_asks();
                    }
                    // A machine that did not answer lists no asks, and its own still wait.
                    let silent: Vec<&str> = reply["machines"].as_array().into_iter().flatten().filter(|m| m["error"].is_string()).filter_map(|m| m["name"].as_str()).collect();
                    s.asks.retain(|id, _| silent.contains(&machine_of_id(id)));
                    // An offline machine sends a snapshot when it comes back. One that was only slow sends nothing.
                    let unanswered = reply["machines"].as_array().into_iter().flatten().any(|m| m["error"].is_string() && m["state"] == "connected");
                    retry.listed(unanswered, request_asks_later);
                    s.asks.extend(reply["asks"].as_array().into_iter().flatten().filter_map(|ask| Some((ask["id"].as_str()?.to_owned(), ask.clone()))));
                    s.ask_list = Some(Ok(()));
                    let failed = reply["machines"].as_array().into_iter().flatten().filter_map(|m| Some((m["name"].as_str()?.to_owned(), m["error"].as_str()?.to_owned())));
                    s.ask_unreachable = failed.collect();
                });
            }
            Err(e) => {
                tracing::info!("ask.list: {}", e.message);
                change(|s| {
                    if !matches!(s.ask_list, Some(Ok(()))) {
                        s.ask_list = Some(Err(e.message.clone()));
                    }
                });
                retry.listed(true, request_asks_later);
            }
        }
    }
}

/// The pending asks of `session` (the app's id) that show in the pane of its agent `agent`, oldest first. An ask that names an agent is that
/// agent's alone (t-y9ui3hw3). One that names none (a person's shell, an outside client) shows in the pane of the agent that changed last: the
/// bell lists it too, but it answers only a pick, and a typed answer needs a card.
pub fn asks_of_agent(session: &str, agent: &str) -> Vec<Value> {
    let takes_unowned = with_sessions(|sessions| crate::sessions::agents::last_active(sessions.items.get(session)?)).as_deref() == Some(agent);
    pending_asks(|ask| {
        has_questions(ask)
            && ask["session"].as_str() == Some(session)
            && match ask["agent"].as_str() {
                Some(asker) => asker == agent,
                None => takes_unowned,
            }
    })
}

/// A linked machine with an older ktrl lists its asks without `questions`: an empty card would hide the ones that can be answered.
fn has_questions(ask: &Value) -> bool {
    ask["questions"].as_array().is_some_and(|questions| !questions.is_empty())
}

/// Every pending ask of every machine that a card can answer, oldest first.
#[cfg(test)]
pub fn open_asks() -> Vec<Value> {
    pending_asks(has_questions)
}

/// Whether the asks were read (`Shared::ask_list`), and the machines that did not answer.
#[cfg(test)]
pub fn ask_list() -> (Option<Result<(), String>>, Vec<(String, String)>) {
    let shared = shared();
    (shared.ask_list.clone(), shared.ask_unreachable.clone())
}

fn pending_asks(keep: impl Fn(&Value) -> bool) -> Vec<Value> {
    pending_asks_of(&shared(), keep)
}

fn pending_asks_of(shared: &Shared, keep: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut asks: Vec<Value> = shared.asks.values().filter(|ask| keep(ask)).cloned().collect();
    // The daemon writes `created_at` in one fixed RFC 3339 shape, so the text sorts as the time.
    asks.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()));
    asks
}

static TASK_GROUPS_REFRESH: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));

static SURFACES_REFRESH: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));

fn request_surfaces() {
    let _ = SURFACES_REFRESH.0.try_send(());
}

/// Reads `machine.surface` for each machine whose surface hash the app has not seen, when the machine list changes. A
/// surface is the same for every machine with its hash, so a reconnect to the same build reads nothing.
fn surfaces_loop() {
    while SURFACES_REFRESH.1.recv_blocking().is_ok() {
        let wanted: Vec<(String, String)> = {
            let s = shared();
            s.machines.items.iter().filter_map(|(name, m)| Some((name.clone(), m["surface"].as_str()?.to_owned()))).filter(|(_, hash)| !s.surfaces.contains_key(hash)).collect()
        };
        for (machine, hash) in wanted {
            let read = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()).and_then(|mut client| client.call("machine.surface", json!({ "machine": machine })));
            match read {
                Ok(reply) if reply["hash"] == hash.as_str() => {
                    let surface = ktrlr_proto::surface::Surface {
                        ops: serde_json::from_value(reply["ops"].clone()).unwrap_or_default(),
                        capabilities: serde_json::from_value(reply["capabilities"].clone()).unwrap_or_default(),
                    };
                    change(|s| {
                        s.surfaces.insert(hash, std::sync::Arc::new(surface));
                    });
                }
                Ok(_) => {}
                Err(e) => tracing::info!("machine.surface {machine}: {}", e.message),
            }
        }
    }
}

/// Whether `machine`'s ktrl takes `op`, and with `field` (a dotted input path) when one is given. Err is the reason, for
/// a faded row's tooltip. This computer, a machine the app does not know and one whose surface it has not read answer
/// Ok: the hub checks every call it forwards anyway, and answers `unsupported` for what the machine lacks.
pub fn supports(machine: &str, op: &str, field: Option<&str>) -> Result<(), String> {
    shared().supports(machine, op, field)
}

/// The hashes of every surface the app has read, sorted.
pub fn surface_hashes() -> Value {
    let mut hashes: Vec<String> = shared().surfaces.keys().cloned().collect();
    hashes.sort();
    json!(hashes)
}

/// Whether `machine`'s ktrl has the capability (`memories`, `events`), as `supports` answers.
pub fn supports_capability(machine: &str, capability: &str) -> Result<(), String> {
    shared().lacks(machine, |surface| !surface.has_capability(capability))
}

impl Shared {
    fn supports(&self, machine: &str, op: &str, field: Option<&str>) -> Result<(), String> {
        self.lacks(machine, |surface| !surface.has_op(op) || field.is_some_and(|f| !surface.has_field(op, f)))
    }

    fn lacks(&self, machine: &str, missing: impl FnOnce(&ktrlr_proto::surface::Surface) -> bool) -> Result<(), String> {
        let Some(row) = self.machines.items.get(machine) else { return Ok(()) };
        let Some(surface) = row["surface"].as_str().and_then(|hash| self.surfaces.get(hash)) else { return Ok(()) };
        if !missing(surface) {
            return Ok(());
        }
        Err(match row["version"].as_str() {
            Some(version) => format!("{machine} runs ktrl {version}: update it to use this"),
            None => format!("{machine}'s ktrl is too old for this: update it to use this"),
        })
    }
}

fn request_task_groups() {
    let _ = TASK_GROUPS_REFRESH.0.try_send(());
}

/// The snapshot carries no declared namespaces, so the hub's merged `task_group.list` is read when the stream starts, after a gap, when a
/// `task_group.changed` comes from any machine and when a link changes. Its own connection keeps a slow machine from holding up `call`.
/// A list that fails keeps what the app already has.
fn task_groups_loop() {
    while TASK_GROUPS_REFRESH.1.recv_blocking().is_ok() {
        let listed = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()).and_then(|mut client| client.call("task_group.list", json!({})));
        match listed {
            Ok(reply) => {
                let groups = parse_task_groups(&reply);
                change(|s| s.task_groups = groups);
            }
            Err(e) => tracing::info!("task_group.list: {}", e.message),
        }
    }
}

/// The declared tag namespaces, as the Tasks list orders its tag sections.
pub fn task_groups() -> TaskGroups {
    shared().task_groups.clone()
}

fn request_group_kv() {
    let _ = GROUP_KV_REFRESH.0.try_send(());
}

/// The snapshot does not carry `kv` records, so each connected machine's session orders are listed when the stream starts,
/// after a gap and when a link changes. Its own connection keeps a slow machine from holding up `call`. A machine that cannot be read keeps what the app already has.
fn group_kv_loop() {
    while GROUP_KV_REFRESH.1.recv_blocking().is_ok() {
        let Ok(mut client) = ktrlr_client::connect_existing(&crate::mods::daemon_paths(), &client_name()) else { continue };
        let mut names = vec![LOCAL_MACHINE.to_owned()];
        names.extend(with_machines(|m| m.items.iter().filter(|(_, row)| row["link"] == "connected").map(|(name, _)| name.clone()).collect::<Vec<_>>()));
        for name in names {
            let seen = shared().session_orders.mark();
            match client.call("kv.list", json!({ "ns": SESSION_ORDER_NS, "machine": name })) {
                Ok(reply) => {
                    let entries: Vec<(String, Vec<String>)> =
                        reply["entries"].as_array().into_iter().flatten().filter_map(|e| Some((e["key"].as_str()?.to_owned(), order_ids(&e["value"])?))).collect();
                    change(|s| s.session_orders.replace_machine(&name, entries, seen));
                }
                Err(e) => tracing::info!("kv.list of session orders on {name}: {}", e.message),
            }
        }
    }
}

pub const LOCAL_MACHINE: &str = "local";

/// The `file` of the config events that are about the hub's own `daemon.json`.
const DAEMON_CONFIG_FILE: &str = "daemon.json";

/// How many `inbox.*` events the app has seen. It moves when an inbox, an item, a workflow or `actions.yml` changed, and when a machine
/// goes offline or is removed.
pub fn inbox_changes() -> u64 {
    counted(|shared| shared.inbox_changes + shared.all_gaps())
}

/// How many `memory.*` events came, from any machine. It also moves when a machine goes offline or is removed.
pub fn memory_changes() -> u64 {
    counted(|shared| shared.memory_changes + shared.all_gaps())
}

/// How many `plugin.changed` events came from any machine, how many gaps (a connect is one) and how many machines left. It moves whenever `plugin.list` may answer differently.
pub fn plugin_changes() -> u64 {
    counted(|shared| shared.plugin_changes + shared.all_gaps())
}

/// How many times this machine's `daemon.json` changed (its `config.changed` and `config.invalid` events).
pub fn daemon_config_changes() -> u64 {
    counted(|shared| shared.daemon_config_changes + shared.gaps_of(LOCAL_MACHINE))
}

/// Fields of daemon records that hold a record id, or lists of them.
const ID_FIELDS: &[&str] =
    &["id", "session", "run", "run_id", "review", "parent", "session_id", "task_id", "parent_id", "epic_id", "item_id", "retry_of", "batch_id", "blocker_ids", "deleted", "sessions", "ids"];

/// The daemon names this machine's records `local/s-1a2b`, and older daemons send them bare. The app keeps this machine's ids
/// bare, as its space ids are (a session's space id is its session id), and the daemon takes a bare id as this machine's.
/// Only a plain id loses `local/`: workspace and Drive ids (`local/workspace/<key>`) keep their form.
pub(crate) fn own_ids(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, field) in object.iter_mut() {
                if ID_FIELDS.contains(&key.as_str()) {
                    strip_local(field);
                }
                own_ids(field);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(own_ids),
        _ => {}
    }
}

/// One id as the app keeps it: this machine's plain ids bare (`local/mem-1a2b` is `mem-1a2b`), as `own_ids` makes
/// the daemon's replies. An id a person or an agent passes in may come either way.
pub fn own_id(id: &str) -> String {
    let mut id = Value::String(id.to_owned());
    strip_local(&mut id);
    id.as_str().unwrap_or_default().to_owned()
}

fn strip_local(field: &mut Value) {
    match field {
        Value::String(id) => {
            if let Some(rest) = id.strip_prefix("local/").filter(|rest| !rest.is_empty() && !rest.contains('/')) {
                *id = rest.to_owned();
            }
        }
        Value::Array(ids) => ids.iter_mut().for_each(strip_local),
        _ => {}
    }
}

/// Calls one daemon method, blocking. Run it off the UI thread.
pub fn call(method: &str, params: Value) -> Result<Value, RpcError> {
    call_through(&CALLS, &crate::mods::daemon_paths(), method, params)
}

/// Runs `work`, which calls the daemon, on a thread of its own. A call blocks its thread while it waits for a connection.
/// On the background executor's threads that stops every timer and background task once enough calls wait: macOS gives
/// the process a fixed number of them, and a restored window with many Drive and diff panes asks for more (t-olm826zd).
pub fn spawn_calls<T: Send + Sync + 'static>(executor: &gpui::BackgroundExecutor, work: impl FnOnce() -> T + Send + 'static) -> gpui::Task<T> {
    executor.scheduler_executor().spawn_dedicated(|_| async move { work() })
}

fn call_through(pool: &Pool, paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError> {
    crate::ui_watch::off_ui_thread(method);
    let held = ktrlr_proto::held_reply(method, &params).is_some();
    let asked = std::time::Instant::now();
    // A held reply (session.wait, ask.wait) can take minutes: it gets a connection of its own, not one of the pool's.
    if held {
        let result = call_on(&mut None, paths, pool.limits.answer, method, params);
        log_call(method, Duration::ZERO, asked.elapsed(), held, &result);
        return result;
    }
    let key = COMBINED_READS.contains(&method).then(|| format!("{method} {params}"));
    let mut waited = Duration::ZERO;
    let result = QUEUED.run(
        key,
        || {
            let turn = pool.checkout(method);
            waited = asked.elapsed();
            turn
        },
        |turn| call_on(&mut turn?.client, paths, pool.limits.answer, method, params),
    );
    log_call(method, waited, asked.elapsed(), held, &result);
    result
}

/// Reads that views ask for again and again, often several at once with the same params (t-gok1gqo6: one machine queued
/// the same drive.comments, glossary.match and memory.list calls many times over). Each must be a read in the op catalog.
const COMBINED_READS: &[&str] = &["drive.read", "drive.list", "drive.projects", "drive.resolve", "drive.comments", "glossary.match", "memory.list", "repo.info", "diff.files"];

static QUEUED: Combiner = Combiner::new();

/// Combines identical reads that wait for a connection: one call goes to the daemon and every caller gets its answer.
///
/// A caller joins only a read that has not been sent yet, so the answer is always read after the caller asked. A read
/// already in the daemon may predate a write the caller just made, so a caller that comes later sends its own.
struct Combiner {
    queued: Mutex<Option<std::collections::HashMap<String, Arc<Queued>>>>,
}

#[derive(Default)]
struct Queued {
    answer: Mutex<Option<Result<Value, RpcError>>>,
    ready: std::sync::Condvar,
}

impl Combiner {
    const fn new() -> Combiner {
        Combiner { queued: Mutex::new(None) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<std::collections::HashMap<String, Arc<Queued>>>> {
        self.queued.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs `wait_turn` then `send`, unless an identical read (same `key`) is still in its `wait_turn`: then waits for
    /// that read's answer instead. A `None` key never combines.
    fn run<T>(&self, key: Option<String>, wait_turn: impl FnOnce() -> T, send: impl FnOnce(T) -> Result<Value, RpcError>) -> Result<Value, RpcError> {
        let Some(key) = key else { return send(wait_turn()) };
        let theirs = {
            let mut guard = self.lock();
            let queued = guard.get_or_insert_default();
            match queued.get(&key) {
                Some(theirs) => Err(Arc::clone(theirs)),
                None => {
                    let mine = Arc::new(Queued::default());
                    queued.insert(key.clone(), Arc::clone(&mine));
                    Ok(mine)
                }
            }
        };
        let mine = match theirs {
            Ok(mine) => mine,
            Err(theirs) => return theirs.wait(),
        };
        let mut answered = Answered { queued: &mine, combiner: self, key: &key, sent: false };
        let turn = wait_turn();
        answered.leave_queue();
        let result = send(turn);
        mine.answer(result.clone());
        result
    }
}

impl Queued {
    fn wait(&self) -> Result<Value, RpcError> {
        let mut answer = self.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(answer) = answer.as_ref() {
                return answer.clone();
            }
            answer = self.ready.wait(answer).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn answer(&self, result: Result<Value, RpcError>) {
        *self.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
        self.ready.notify_all();
    }
}

/// Takes the read out of the queue once it is sent, and answers its waiters with an error if the sender unwinds first,
/// so no waiter blocks for ever.
struct Answered<'a> {
    queued: &'a Arc<Queued>,
    combiner: &'a Combiner,
    key: &'a str,
    sent: bool,
}

impl Answered<'_> {
    fn leave_queue(&mut self) {
        if let Some(queued) = self.combiner.lock().as_mut() {
            queued.remove(self.key);
        }
        self.sent = true;
    }
}

impl Drop for Answered<'_> {
    fn drop(&mut self) {
        if !self.sent {
            self.leave_queue();
        }
        let unanswered = self.queued.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_none();
        if unanswered {
            self.queued.answer(Err(RpcError::new(ErrorKind::Internal, "the combined call ended without an answer")));
        }
    }
}

/// A call this slow, counting its wait for a free connection, is logged.
const SLOW_CALL: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq)]
enum CallLevel {
    Warn,
    Debug,
    Trace,
}

/// As the daemon's own op log (`log_op`): a fault or an op the daemon does not know is news, and so is a slow call,
/// which `waited` splits into time spent waiting for a free connection and time in the daemon. A call that took long
/// and then failed because nothing answered is news too: it held a connection all that time. Any other error is an answer
/// the caller handles, or a daemon that is not up yet, which the status thread reports.
fn call_level(result: &Result<Value, RpcError>, took: Duration, held: bool) -> CallLevel {
    match result {
        Err(e) if matches!(e.data.kind, ErrorKind::Internal | ErrorKind::UnknownMethod) => CallLevel::Warn,
        Err(e) if !held && took >= SLOW_CALL && e.data.kind == ErrorKind::Unavailable => CallLevel::Warn,
        Err(_) => CallLevel::Debug,
        Ok(_) if !held && took >= SLOW_CALL => CallLevel::Warn,
        Ok(_) => CallLevel::Trace,
    }
}

fn log_call(method: &str, waited: Duration, took: Duration, held: bool, result: &Result<Value, RpcError>) {
    let (waited_ms, took_ms) = (waited.as_millis() as u64, took.as_millis() as u64);
    match (call_level(result, took, held), result) {
        (CallLevel::Warn, Err(e)) => tracing::warn!(method, waited_ms, took_ms, kind = e.data.kind.as_str(), "daemon call failed: {}", ktrlr_proto::log::redact(&e.message)),
        (CallLevel::Warn, Ok(_)) => tracing::warn!(method, waited_ms, took_ms, "slow daemon call"),
        (_, Err(e)) => tracing::debug!(method, waited_ms, took_ms, kind = e.data.kind.as_str(), "daemon call refused"),
        (_, Ok(_)) => tracing::trace!(method, waited_ms, took_ms, "daemon call"),
    }
}

fn call_on(slot: &mut Option<Client>, paths: &Paths, patience: Duration, method: &str, params: Value) -> Result<Value, RpcError> {
    // A kept connection may have died with its daemon: one fresh try. A call that ran out of time gets none: the daemon
    // may still do it, and a second one would hold this connection for as long again.
    for attempt in 0..2 {
        if slot.is_none() {
            let mut client = ktrlr_client::connect_existing(paths, &client_name())?;
            client.set_patience(patience)?;
            *slot = Some(client);
        }
        let client = slot.as_mut().expect("connected above");
        let result = client.call(method, params.clone());
        let timed_out = client.timed_out();
        if result.as_ref().is_err_and(|e| e.kind() == ErrorKind::Unavailable) {
            *slot = None;
        }
        match result {
            Err(e) if e.kind() == ErrorKind::Unavailable && attempt == 0 && !timed_out => {}
            result => {
                return result.map(|mut reply| {
                    own_ids(&mut reply);
                    reply
                });
            }
        }
    }
    unreachable!("the second attempt returns")
}

/// For `ktrlr status`.
pub fn report() -> Value {
    let s = shared();
    json!({ "daemon": s.status, "tasks": s.tasks.loaded.then_some(s.tasks.items.len()), "sessions": s.sessions.loaded.then_some(s.sessions.items.len()), "machines": s.machines.loaded.then_some(s.machines.items.len()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_calls_are_reads_in_the_op_catalog() {
        let catalog: Value = serde_json::from_str(include_str!("../api/ktrl-ops.json")).unwrap();
        let ops = catalog["ops"].as_array().or(catalog.as_array()).expect("a list of ops");
        for method in COMBINED_READS {
            let op = ops.iter().find(|op| op["name"] == *method).unwrap_or_else(|| panic!("{method} is no op in api/ktrl-ops.json"));
            assert_eq!(op["effect"], "read", "{method} changes something, so two calls of it are not one");
        }
    }

    #[test]
    fn identical_reads_waiting_for_a_connection_share_one_call() {
        let combiner = Arc::new(Combiner::new());
        let (turn_tx, turn_rx) = std::sync::mpsc::channel::<()>();
        let (queued_tx, queued_rx) = std::sync::mpsc::channel();
        let sends = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let first = {
            let (combiner, sends) = (Arc::clone(&combiner), Arc::clone(&sends));
            std::thread::spawn(move || {
                combiner.run(
                    Some("drive.list {}".into()),
                    || {
                        queued_tx.send(()).unwrap();
                        turn_rx.recv().unwrap();
                    },
                    |()| {
                        sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(json!("answer"))
                    },
                )
            })
        };
        queued_rx.recv().unwrap();
        let second = {
            let combiner = Arc::clone(&combiner);
            std::thread::spawn(move || combiner.run(Some("drive.list {}".into()), || panic!("a combined read waits for no connection"), |()| unreachable!()))
        };
        while Arc::strong_count(&combiner.lock().as_ref().unwrap()["drive.list {}"]) < 3 {
            std::thread::yield_now();
        }
        turn_tx.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Ok(json!("answer")));
        assert_eq!(second.join().unwrap(), Ok(json!("answer")));
        assert_eq!(sends.load(std::sync::atomic::Ordering::SeqCst), 1, "one call for both");
    }

    #[test]
    fn a_read_asked_after_an_identical_one_was_sent_sends_its_own() {
        let combiner = Combiner::new();
        let answer = combiner.run(
            Some("memory.list {}".into()),
            || (),
            |()| {
                assert!(combiner.lock().as_ref().is_none_or(|queued| queued.is_empty()), "a sent read is out of the queue");
                combiner.run(Some("memory.list {}".into()), || (), |()| Ok(json!("newer")))
            },
        );
        assert_eq!(answer, Ok(json!("newer")));
    }

    #[test]
    fn waiters_get_an_error_when_the_sender_unwinds() {
        let combiner = Combiner::new();
        let queued = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| combiner.run(Some("repo.info {}".into()), || panic!("no connection"), |()| Ok(json!(null)))));
        assert!(queued.is_err());
        assert!(combiner.lock().as_ref().unwrap().is_empty(), "the unwound read left the queue");
    }

    #[test]
    fn drive_git_and_memory_reads_take_the_bulk_lane() {
        for method in ["drive.projects", "drive.resolve", "diff.files", "repo.info", "memory.list", "glossary.match"] {
            assert_eq!(lane(method), Lane::Bulk, "{method}");
        }
        for method in ["session.list", "terminal.label", "events.subscribe", "plugin.mod_roots"] {
            assert_eq!(lane(method), Lane::Interactive, "{method}");
        }
        let catalog = include_str!("../api/ktrl-ops.json");
        for op in BULK_OPS {
            assert!(catalog.contains(&format!("\"{op}\"")), "{op} is no op in api/ktrl-ops.json");
        }
    }

    /// Short waits for a call that gets no connection, so a test need not sit through the real ones.
    const SHORT: Limits = Limits { wait: Duration::from_millis(50), tell: Duration::from_millis(10), answer: Duration::from_secs(60) };

    #[test]
    fn bulk_calls_never_take_the_connections_an_interactive_call_needs() {
        let pool = Pool::new(SHORT);
        let _bulk = [pool.checkout("drive.read").unwrap(), pool.checkout("repo.info").unwrap()];
        assert!(pool.checkout("drive.list").is_err(), "a full bulk lane takes no other connection");
        assert!(pool.checkout("inbox.list").is_ok_and(|turn| turn.slot >= BULK), "and leaves the interactive ones idle");
    }

    #[test]
    fn an_interactive_call_borrows_an_idle_bulk_connection() {
        let pool = Pool::new(SHORT);
        let _busy = [pool.checkout("inbox.list").unwrap(), pool.checkout("task.list").unwrap()];
        assert!(pool.checkout("run.list").is_ok_and(|turn| turn.slot < BULK), "an idle bulk connection takes the call");
    }

    #[test]
    fn one_op_never_holds_every_connection_and_a_wait_for_one_ends_with_an_error() {
        let pool = Pool::new(SHORT);
        let _stuck = [pool.checkout("session.show").unwrap(), pool.checkout("session.show").unwrap()];
        let error = pool.checkout("session.show").err().expect("a third call of the op waits");
        assert!(error.kind() == ErrorKind::Unavailable && error.message.contains("session.show was not sent") && error.message.contains("session.show 0s, session.show 0s"), "{}", error.message);
        assert!(pool.checkout("inbox.list").is_ok(), "another op still gets one");
    }

    #[test]
    fn a_waiting_call_takes_the_first_connection_that_comes_free() {
        static POOL: Pool = Pool::new(Limits { wait: Duration::from_secs(60), tell: Duration::from_secs(60), answer: Duration::from_secs(60) });
        let mut held: Vec<Turn> = ["inbox.list", "task.list", "run.list", "pin.list"].map(|op| POOL.checkout(op).unwrap()).into();
        for freed in [3, 0] {
            let waiting = std::thread::spawn(|| POOL.checkout("session.list").map(|turn| turn.slot));
            while POOL.lock().waiting.is_empty() {
                std::thread::yield_now();
            }
            let slot = held[freed].slot;
            drop(held.remove(freed));
            assert_eq!(waiting.join().unwrap().unwrap(), slot);
            held.insert(freed, POOL.checkout("pin.list").unwrap());
        }
    }

    /// A daemon on a socket of its own that answers every call with `{}`, but never one of `stuck`. Keeps the calls it got.
    #[cfg(unix)]
    fn daemon_that_hangs_on(stuck: &'static [&'static str]) -> (Paths, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Write as _};
        static DAEMONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = DAEMONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let paths = Paths::under(&crate::mods::test_app_dir().join(format!("hung-{n}")));
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&paths.socket).unwrap();
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&got);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (stream, seen) = (stream.unwrap(), Arc::clone(&seen));
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines().map_while(Result::ok) {
                        let request: Value = serde_json::from_str(&line).unwrap();
                        let method = request["method"].as_str().unwrap().to_owned();
                        seen.lock().unwrap().push(method.clone());
                        if stuck.contains(&method.as_str()) {
                            continue;
                        }
                        let result = if method == "hello" { json!({ "generation": ktrlr_proto::GENERATION, "version": "0.0.0", "methods": [], "features": [] }) } else { json!({}) };
                        let _ = writeln!(out, "{}", json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }));
                    }
                });
            }
        });
        (paths, got)
    }

    #[cfg(unix)]
    fn wait_for_calls(got: &Mutex<Vec<String>>, method: &str, count: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while got.lock().unwrap().iter().filter(|m| *m == method).count() < count {
            assert!(std::time::Instant::now() < deadline, "{method} never reached the daemon {count} times");
            std::thread::yield_now();
        }
    }

    /// t-olm826zd: after an update the app stood still for 2 s, because calls that waited held every background thread.
    #[cfg(target_os = "macos")]
    #[test]
    fn calls_that_wait_leave_the_background_executor_free() {
        // More than macOS lets the executor have (`kern.wq_max_constrained_threads`: 64, or 5 a core).
        let calls = std::thread::available_parallelism().map_or(64, |cores| cores.get() * 5).max(64) * 2;
        let executor = gpui::BackgroundExecutor::new(Arc::new(gpui_apple::AppleDispatcher::new()));
        let (release, held) = async_channel::bounded::<()>(1);
        let waiting: Vec<_> = (0..calls)
            .map(|_| {
                let held = held.clone();
                spawn_calls(&executor, move || held.recv_blocking().is_err())
            })
            .collect();
        let (fired, timer) = std::sync::mpsc::channel();
        let clock = executor.clone();
        executor
            .spawn(async move {
                clock.timer(Duration::from_millis(1)).await;
                fired.send(()).ok();
            })
            .detach();
        let ran = timer.recv_timeout(Duration::from_secs(30));
        drop(release);
        assert!(ran.is_ok(), "no timer fires while {calls} calls wait");
        for call in waiting {
            assert!(gpui::block_on(call), "a call ends once it is let go");
        }
    }

    /// t-0ca6u78j: image reads that got no answer held all four connections, and every click waited.
    #[cfg(unix)]
    #[test]
    fn image_reads_that_hang_leave_a_connection_for_a_click() {
        static POOL: Pool = Pool::new(Limits { wait: Duration::from_secs(60), tell: Duration::from_secs(60), answer: Duration::from_secs(60) });
        let (paths, got) = daemon_that_hangs_on(&["conversation.image"]);
        for n in 0..8 {
            let paths = paths.clone();
            std::thread::spawn(move || call_through(&POOL, &paths, "conversation.image", json!({ "image": n })));
        }
        wait_for_calls(&got, "conversation.image", IMAGE);
        while POOL.lock().waiting.len() < 8 - IMAGE {
            std::thread::yield_now();
        }
        assert!(call_through(&POOL, &paths, "inbox.list", json!({})).is_ok());
        assert_eq!(got.lock().unwrap().iter().filter(|m| *m == "conversation.image").count(), IMAGE);
    }

    #[cfg(unix)]
    #[test]
    fn a_call_that_gets_no_answer_is_sent_once_and_the_next_one_gets_a_fresh_connection() {
        let pool = Pool::new(Limits { answer: Duration::from_millis(200), ..SHORT });
        let (paths, got) = daemon_that_hangs_on(&["session.create"]);
        let error = call_through(&pool, &paths, "session.create", json!({})).unwrap_err();
        assert!(error.message.contains("did not answer in time"), "{}", error.message);
        assert!(pool.lock().idle.iter().all(Option::is_none), "the connection the daemon still works on is dropped");
        assert_eq!(got.lock().unwrap().iter().filter(|m| *m == "session.create").count(), 1, "a write is not sent twice");
        assert!(call_through(&pool, &paths, "inbox.list", json!({})).is_ok());
    }

    #[test]
    fn the_wait_for_a_machine_that_never_lists_its_asks_grows_to_a_limit_and_starts_again_after_an_answer() {
        let mut retry = AskRetry::default();
        let mut waits = Vec::new();
        let mut list = |unanswered: bool, free: bool| {
            retry.listed(unanswered, |wait| {
                waits.push(wait.as_millis() / ASK_RETRY.as_millis());
                free
            });
        };
        for _ in 0..6 {
            list(true, true);
        }
        list(false, true);
        list(true, true);
        list(true, false);
        list(true, true);
        assert_eq!(waits, [1, 2, 4, 8, 12, 12, 1, 2, 2], "a list while a wait runs does not make the next one longer");
    }

    #[cfg(unix)]
    const OWN_PROCESS: &str = "KTRLR_TEST_DAEMON_OWN_PROCESS";

    /// Runs one test of this module alone: the daemon's threads and the app home belong to the whole process, which the other tests share.
    #[cfg(unix)]
    fn run_alone(test: &str) {
        let home = crate::test_scratch(test);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("daemon::tests::{test}"), "--nocapture"])
            .env(crate::mods::TEST_APP_HOME, &home)
            .env(OWN_PROCESS, "1")
            .output()
            .unwrap();
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    #[cfg(unix)]
    const PATIENCE: Duration = Duration::from_secs(30);

    /// A daemon at the app home's socket that answers each call with `answer`, an error when it gives none. Gives the write side of each event stream the app opens.
    #[cfg(unix)]
    fn fake_daemon(answer: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static) -> std::sync::mpsc::Receiver<std::os::unix::net::UnixStream> {
        use std::io::{BufRead as _, Write as _};
        let paths = crate::mods::daemon_paths();
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&paths.socket).unwrap();
        let (stream_tx, streams) = std::sync::mpsc::channel();
        let answer = Arc::new(answer);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (stream, stream_tx, answer) = (stream.unwrap(), stream_tx.clone(), Arc::clone(&answer));
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines().map_while(Result::ok) {
                        let request: Value = serde_json::from_str(&line).unwrap();
                        let result = match request["method"].as_str().unwrap() {
                            "hello" => Some(json!({ "generation": ktrlr_proto::GENERATION, "version": "0.0.0", "methods": [], "features": [] })),
                            "events.subscribe" => Some(json!({ "seq": 1, "snapshot": { "machine": "local" } })),
                            _ => answer(&request),
                        };
                        let result = result.ok_or_else(|| RpcError::new(ErrorKind::Internal, "the test refuses"));
                        writeln!(out, "{}", ktrlr_proto::reply(request["id"].clone(), result)).unwrap();
                        if request["method"] == "events.subscribe" {
                            stream_tx.send(out.try_clone().unwrap()).unwrap();
                        }
                    }
                });
            }
        });
        streams
    }

    #[cfg(unix)]
    #[test]
    fn the_rows_of_a_joined_share_are_read_again_after_a_gap() {
        run_alone("joined_rows_gap");
    }

    #[cfg(unix)]
    #[test]
    fn joined_rows_gap() {
        use std::io::Write as _;
        if std::env::var_os(OWN_PROCESS).is_none() {
            return;
        }
        let view = json!({ "id": "sj-1", "machine": "local", "state": "live", "name": "Alex", "host": "Priya", "agent": "claude", "working": false, "revision": 1, "created_at": 5 });
        let (read_tx, read) = std::sync::mpsc::channel();
        let streams = fake_daemon(move |request| match request["method"].as_str().unwrap() {
            "share.list" => Some(json!({ "shares": [], "joined": [view.clone()], "machines": [] })),
            "share.joined" => {
                read_tx.send(()).unwrap();
                let mut reply = view.clone();
                reply["rows"] = json!([]);
                Some(reply)
            }
            _ => Some(json!({})),
        });
        std::thread::spawn(share_loop);
        std::thread::spawn(joined_loop);
        std::thread::spawn(|| follow(&crate::mods::daemon_paths(), None));
        let mut stream = streams.recv_timeout(PATIENCE).unwrap();
        read.recv_timeout(PATIENCE).expect("the first read of the rows");
        let deadline = std::time::Instant::now() + PATIENCE;
        while !shared().conversations.contains_key(&joined_key("local/sj-1")) {
            assert!(std::time::Instant::now() < deadline, "the rows were never held");
            std::thread::yield_now();
        }
        // The gap dropped a share.row event. The revision does not move for it.
        writeln!(stream, "{}", json!({ "jsonrpc": "2.0", "method": "missed", "params": { "seq": 10, "snapshot": { "machine": "local" } } })).unwrap();
        read.recv_timeout(PATIENCE).expect("the rows were not read again after the gap");
    }

    #[cfg(unix)]
    #[test]
    fn asks_that_came_and_ended_in_a_gap_show_and_leave_their_cards() {
        run_alone("asks_gap");
    }

    #[cfg(unix)]
    #[test]
    fn asks_gap() {
        use std::io::Write as _;
        if std::env::var_os(OWN_PROCESS).is_none() {
            return;
        }
        let waiting = Arc::new(Mutex::new(json!([])));
        let answered = json!([{ "name": "local", "state": "connected" }, { "name": "box", "state": "connected" }]);
        let machines = Arc::new(Mutex::new(answered.clone()));
        let (listed_tx, listed) = std::sync::mpsc::channel();
        let (answer, answer_rx) = std::sync::mpsc::channel::<()>();
        let answer_rx = Mutex::new(answer_rx);
        let fails = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (asks, statuses, failing) = (Arc::clone(&waiting), Arc::clone(&machines), Arc::clone(&fails));
        let streams = fake_daemon(move |request| {
            if request["method"] != "ask.list" {
                return Some(json!({}));
            }
            let reply = (!failing.load(std::sync::atomic::Ordering::SeqCst)).then(|| json!({ "asks": asks.lock().unwrap().clone(), "machines": statuses.lock().unwrap().clone() }));
            listed_tx.send(()).unwrap();
            answer_rx.lock().unwrap().recv().unwrap();
            reply
        });
        std::thread::spawn(ask_loop);
        std::thread::spawn(|| follow(&crate::mods::daemon_paths(), None));
        let mut stream = streams.recv_timeout(PATIENCE).unwrap();
        let mut send = |method: &str, params: Value| writeln!(stream, "{}", json!({ "jsonrpc": "2.0", "method": method, "params": params })).unwrap();
        let list_asked = |when: &str| listed.recv_timeout(PATIENCE).unwrap_or_else(|_| panic!("the app did not list the asks {when}"));
        let cards = |session: &str| asks_of_agent(session, "claude").iter().map(|ask| ask["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let shows = |session: &str, ids: &[&str]| {
            let deadline = std::time::Instant::now() + PATIENCE;
            while cards(session) != ids {
                assert!(std::time::Instant::now() < deadline, "{session} shows {:?}, not {ids:?}", cards(session));
                std::thread::yield_now();
            }
        };
        let ask = |id: &str, session: &str, status: &str| json!({ "id": id, "session": session, "agent": "claude", "questions": [{ "id": "q1", "question": "Ship it?", "options": [] }], "status": status, "created_at": "2026-12-24T10:00:00Z" });
        let local = |status: &str| ask("local/ask-1", "local/s-1", status);
        let remote = ask("box/ask-1", "box/s-1", "pending");
        let gap = |seq: u64, machine: &str| json!({ "seq": seq, "snapshot": { "machine": machine } });

        list_asked("at the start");
        answer.send(()).unwrap();

        *waiting.lock().unwrap() = json!([local("pending")]);
        send("missed", gap(10, "local"));
        list_asked("after a gap");
        answer.send(()).unwrap();
        shows("s-1", &["ask-1"]);

        let without_questions = json!({ "id": "box/ask-0", "session": "box/s-1", "agent": "claude", "question": "Ship it?", "options": [], "status": "pending", "created_at": "2026-12-24T09:00:00Z" });
        *waiting.lock().unwrap() = json!([local("pending"), without_questions, remote]);
        send("snapshot", gap(10, "box"));
        list_asked("after a snapshot of a linked machine");
        answer.send(()).unwrap();
        shows("box/s-1", &["box/ask-1"]);
        shows("s-1", &["ask-1"]);

        *waiting.lock().unwrap() = json!([local("pending"), ask("local/ask-3", "local/s-3", "pending")]);
        *machines.lock().unwrap() = json!([{ "name": "local", "state": "connected" }, { "name": "box", "state": "connected", "error": "box did not answer in time" }]);
        send("missed", gap(15, "local"));
        list_asked("after a gap while a linked machine is slow");
        // The fake read its reply before it said so: these are for the next list.
        *machines.lock().unwrap() = answered;
        *waiting.lock().unwrap() = json!([local("pending")]);
        answer.send(()).unwrap();
        shows("s-3", &["ask-3"]);
        assert_eq!(cards("box/s-1"), ["box/ask-1"], "a machine that did not answer lost its card");
        assert_eq!(ask_list(), (Some(Ok(())), vec![("box".to_owned(), "box did not answer in time".to_owned())]));
        assert!(open_asks().iter().all(|ask| ask["id"] != "box/ask-0"), "an ask without questions is in no list");
        list_asked("again after a machine did not answer");
        answer.send(()).unwrap();
        shows("box/s-1", &[]);

        send("missed", gap(20, "box"));
        list_asked("after a gap of a linked machine");
        answer.send(()).unwrap();

        send("missed", gap(20, "local"));
        list_asked("after a second gap");
        send("event", json!({ "seq": 21, "machine": "local", "type": "ask.changed", "data": local("answered") }));
        shows("s-1", &[]);
        *waiting.lock().unwrap() = json!([ask("local/ask-2", "local/s-1", "pending")]);
        answer.send(()).unwrap();
        list_asked("again when one was answered while the list was on its way");
        assert_eq!(cards("s-1"), [""; 0], "the older list brought an answered ask back");
        answer.send(()).unwrap();
        shows("s-1", &["ask-2"]);

        send("missed", gap(30, "local"));
        list_asked("after a third gap");
        let later = ask("local/ask-4", "local/s-4", "pending");
        send("event", json!({ "seq": 31, "machine": "local", "type": "ask.changed", "data": later }));
        shows("s-4", &["ask-4"]);
        *waiting.lock().unwrap() = json!([ask("local/ask-2", "local/s-1", "pending"), later]);
        answer.send(()).unwrap();
        list_asked("again when one was asked while the list was on its way");
        assert_eq!(cards("s-4"), ["ask-4"], "the older list took a new ask away");
        answer.send(()).unwrap();

        fails.store(true, std::sync::atomic::Ordering::SeqCst);
        send("missed", gap(40, "local"));
        list_asked("after a fourth gap");
        fails.store(false, std::sync::atomic::Ordering::SeqCst);
        *waiting.lock().unwrap() = json!([ask("local/ask-5", "local/s-5", "pending")]);
        answer.send(()).unwrap();
        list_asked("again after a list that failed");
        answer.send(()).unwrap();
        shows("s-5", &["ask-5"]);

        let away = |when: &str, expected: &[(String, String)]| {
            let deadline = std::time::Instant::now() + PATIENCE;
            while ask_list().1 != expected {
                assert!(std::time::Instant::now() < deadline, "{when}: {:?}", ask_list().1);
                std::thread::yield_now();
            }
        };
        *machines.lock().unwrap() = json!([{ "name": "local", "state": "connected" }, { "name": "box", "state": "offline", "error": "box is offline" }]);
        send("event", json!({ "seq": 50, "machine": "local", "type": "machine.updated", "data": { "name": "box", "link": "offline" } }));
        list_asked("after a machine went away");
        answer.send(()).unwrap();
        away("a machine that went away", &[("box".to_owned(), "box is offline".to_owned())]);

        *machines.lock().unwrap() = json!([{ "name": "local", "state": "connected" }]);
        send("event", json!({ "seq": 51, "machine": "local", "type": "machine.removed", "data": { "name": "box" } }));
        list_asked("after a machine was removed");
        answer.send(()).unwrap();
        away("a machine that was removed", &[]);
    }

    #[test]
    fn a_session_order_removed_while_a_list_was_on_its_way_stays_removed() {
        let mut orders = GroupOrders::default();
        let set = |key: &str, value: Value| json!({ "ns": SESSION_ORDER_NS, "key": key, "value": value });
        orders.apply("box", &set("a", json!(["s-1"])));
        let seen = orders.mark();
        orders.apply("box", &set("a", Value::Null));
        orders.replace_machine("box", [("a".to_owned(), vec!["s-1".to_owned()]), ("b".to_owned(), vec!["s-2".to_owned()])], seen);
        assert_eq!((orders.get(Some("box"), "a"), orders.get(Some("box"), "b")), (None, Some(["s-2".to_owned()].as_slice())));
        let seen = orders.mark();
        orders.replace_machine("box", [("a".to_owned(), vec!["s-1".to_owned()])], seen);
        assert_eq!((orders.get(Some("box"), "a"), orders.get(Some("box"), "b")), (Some(["s-1".to_owned()].as_slice()), None));
    }

    #[cfg(unix)]
    #[test]
    fn what_changed_in_a_gap_is_listed_again() {
        run_alone("lists_gap");
    }

    #[cfg(unix)]
    #[test]
    fn lists_gap() {
        use std::io::Write as _;
        if std::env::var_os(OWN_PROCESS).is_none() {
            return;
        }
        // Every answer of the fake daemon carries this number, so what the app shows tells which list it came from.
        let version = Arc::new(Mutex::new(1_u64));
        let held = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (asked_tx, asked) = std::sync::mpsc::channel();
        let share =
            |id: &str, machine: &str, at: u64| json!({ "id": id, "machine": machine, "session": "s-1", "agent": "claude", "state": "pending", "history": true, "created_at": at, "guests": [] });
        let (now, hold) = (Arc::clone(&version), Arc::clone(&held));
        let streams = fake_daemon(move |request| {
            let v = *now.lock().unwrap();
            let method = request["method"].as_str().unwrap();
            let reply = match method {
                "notification.list" => json!({ "notifications": [], "unread": v }),
                "task_group.list" => json!({ "groups": [{ "namespace": format!("v{v}"), "values": [] }] }),
                "kv.list" => json!({ "entries": [{ "key": "moved", "value": [format!("v{v}")] }, { "key": "still", "value": [format!("v{v}")] }] }),
                "share.list" => json!({
                    "shares": [share("sh-moved", "local", v), share("sh-still", "local", v), share("box/sh-1", "box", v)],
                    "machines": [{ "name": "local", "state": "connected" }, { "name": "box", "state": "connected" }],
                }),
                _ => return Some(json!({})),
            };
            if matches!(method, "kv.list" | "share.list") {
                let (on, changed) = &*hold;
                let on = on.lock().unwrap();
                if *on {
                    asked_tx.send(method.to_owned()).unwrap();
                    drop(changed.wait_while(on, |on| *on).unwrap());
                }
            }
            Some(reply)
        });
        std::thread::spawn(notification_loop);
        std::thread::spawn(share_loop);
        std::thread::spawn(group_kv_loop);
        std::thread::spawn(task_groups_loop);
        std::thread::spawn(|| follow(&crate::mods::daemon_paths(), None));
        let mut stream = streams.recv_timeout(PATIENCE).unwrap();
        let mut send = |method: &str, params: Value| writeln!(stream, "{}", json!({ "jsonrpc": "2.0", "method": method, "params": params })).unwrap();
        let gap = |seq: u64, machine: &str| json!({ "seq": seq, "snapshot": { "machine": machine, "machines": [{ "name": "box", "link": "connected" }] } });

        let created = |id: &str| with_shares(|shares| shares.get(id).map(|share| share.created_at)).unwrap_or_default();
        let order = |machine: Option<&str>, key: &str| with_session_orders(|orders| orders.get(machine, key).map(<[String]>::to_vec)).unwrap_or_default();
        // The first connect only starts the history, so its count is the bell's.
        let old = |v: u64, machine: &str| {
            let name = format!("v{v}");
            let mut old = Vec::new();
            if machine == "local" && notification_state().unread != v {
                old.push("the bell");
            }
            if created(if machine == "local" { "local/sh-still" } else { "box/sh-1" }) != v {
                old.push("the shares");
            }
            if order(Some(machine), "still") != [name.as_str()] {
                old.push("the session orders");
            }
            if !format!("{:?}", task_groups()).contains(&name) {
                old.push("the task groups");
            }
            old
        };
        let caught_up = |v: u64, machine: &str, when: &str| {
            let deadline = std::time::Instant::now() + PATIENCE;
            while !old(v, machine).is_empty() {
                assert!(std::time::Instant::now() < deadline, "{when} the app still shows the old {:?}", old(v, machine));
                std::thread::yield_now();
            }
        };
        let counts = |machine: &str| {
            let (session, project) = (if machine == "local" { "s-1".to_owned() } else { format!("{machine}/s-1") }, format!("{machine}/drive/p"));
            [
                ("diff", diff_changes(&session)),
                ("reviews", review_changes(&session)),
                ("file", file_changes(machine, "/tmp/a")),
                ("drive project", drive_changes(Some(&project))),
                ("document", drive_document_changes(&project, "a.md")),
                ("comments", drive_comment_changes(&project, "a.md")),
                ("schedules", schedule_changes(&format!("{machine}/workspace/ops"))),
            ]
        };
        let shared_counts = || [("inbox", inbox_changes()), ("memories", memory_changes()), ("plugins", plugin_changes()), ("drive projects", drive_changes(None))];
        fn still<const N: usize>(before: [(&'static str, u64); N], now: [(&'static str, u64); N]) -> Vec<&'static str> {
            before.into_iter().zip(now).filter(|(before, now)| before == now).map(|((name, _), _)| name).collect()
        }
        let same = |before: [(&'static str, u64); 7], now: [(&'static str, u64); 7]| assert_eq!(before, now, "a gap of one machine counted for another");

        caught_up(1, "local", "after the start");
        assert!(plugin_changes() > 0, "the connect did not count as a gap: the plugins page would not read again");

        let (own, linked, all, config) = (counts("local"), counts("box"), shared_counts(), daemon_config_changes());
        *version.lock().unwrap() = 2;
        send("missed", gap(10, "local"));
        caught_up(2, "local", "after a gap");
        assert_eq!((still(own, counts("local")), still(all, shared_counts())), (vec![], vec![]), "views of these would not read again");
        assert!(daemon_config_changes() > config, "a view of the config would not read again");
        same(linked, counts("box"));

        let (own, linked, all) = (counts("local"), counts("box"), shared_counts());
        *version.lock().unwrap() = 3;
        send("missed", gap(10, "box"));
        caught_up(3, "box", "after a gap of a linked machine");
        assert_eq!((still(linked, counts("box")), still(all, shared_counts())), (vec![], vec![]), "views of these would not read again");
        same(own, counts("local"));

        *version.lock().unwrap() = 4;
        *held.0.lock().unwrap() = true;
        send("missed", gap(20, "local"));
        let lists: std::collections::BTreeSet<String> = (0..2).map(|_| asked.recv_timeout(PATIENCE).expect("the app did not list again after a second gap")).collect();
        assert_eq!(lists.len(), 2, "{lists:?}");
        send("event", json!({ "seq": 21, "machine": "local", "type": "share.changed", "data": { "share": share("sh-moved", "local", 99) } }));
        send("event", json!({ "seq": 22, "machine": "local", "type": "kv.changed", "data": { "ns": SESSION_ORDER_NS, "key": "moved", "value": ["v99"] } }));
        let deadline = std::time::Instant::now() + PATIENCE;
        while created("local/sh-moved") != 99 || order(None, "moved") != ["v99"] {
            assert!(std::time::Instant::now() < deadline, "the events did not reach the app");
            std::thread::yield_now();
        }
        *held.0.lock().unwrap() = false;
        held.1.notify_all();
        caught_up(4, "local", "after a second gap");
        assert_eq!((created("local/sh-moved"), order(None, "moved")), (99, vec!["v99".to_owned()]), "a list from before an event undid it");

        let (own, linked, all) = (counts("local"), counts("box"), shared_counts());
        send("snapshot", gap(30, "box"));
        let deadline = std::time::Instant::now() + PATIENCE;
        while !still(linked, counts("box")).is_empty() || !still(all, shared_counts()).is_empty() {
            assert!(std::time::Instant::now() < deadline, "a link did not count as a gap");
            std::thread::yield_now();
        }
        same(own, counts("local"));
    }

    #[test]
    fn a_daemon_call_log_line_never_quotes_a_request_value_and_stays_on_one_line() {
        let quick = Duration::from_millis(5);
        let refused = Err(RpcError::new(ErrorKind::InvalidParams, r#"invalid type: string "tok3n", expected u32"#));
        let fault = Err(RpcError::new(ErrorKind::Internal, "kv store holds bad JSON: \"tok3n\"\n2026-01-01T00:00:00Z ERROR forged"));
        let log = crate::app_log::logged(|| {
            log_call("task.list", quick, quick, false, &refused);
            log_call("task.list", quick, quick, false, &fault);
        });
        assert!(!log.contains("tok3n"), "{log}");
        assert_eq!(log.lines().count(), 2, "one line per call: {log}");
    }

    #[test]
    fn failed_and_slow_daemon_calls_are_warned_and_refusals_are_not() {
        let fails = |kind| Err(RpcError::new(kind, "x"));
        let quick = Duration::from_millis(5);
        assert_eq!(call_level(&fails(ErrorKind::Internal), quick, false), CallLevel::Warn);
        assert_eq!(call_level(&fails(ErrorKind::UnknownMethod), quick, false), CallLevel::Warn);
        assert_eq!(call_level(&fails(ErrorKind::Unavailable), quick, false), CallLevel::Debug, "a daemon not up yet");
        assert_eq!(call_level(&fails(ErrorKind::NotFound), quick, false), CallLevel::Debug);
        assert_eq!(call_level(&Ok(json!({})), SLOW_CALL, false), CallLevel::Warn);
        assert_eq!(call_level(&Ok(json!({})), SLOW_CALL * 10, true), CallLevel::Trace, "a held reply is slow on purpose");
        assert_eq!(call_level(&Ok(json!({})), quick, false), CallLevel::Trace);
    }

    #[test]
    fn history_from_before_the_app_started_is_not_news() {
        let row = |id: i64| json!({ "id": id, "kind": "agent" });
        let mut delivered = None;
        assert!(take_fresh(&mut delivered, &[row(9), row(8), row(7)]).is_empty(), "the first read only marks the end of the history");
        assert_eq!(delivered, Some(9));
        assert!(take_fresh(&mut delivered, &[row(9), row(8)]).is_empty(), "nothing above the mark");
        let ids = |rows: Vec<Value>| rows.iter().map(|r| r["id"].as_i64().unwrap()).collect::<Vec<_>>();
        assert_eq!(ids(take_fresh(&mut delivered, &[row(11), row(10), row(9)])), [10, 11], "oldest first");
        assert_eq!(ids(take_fresh(&mut delivered, &[row(12), row(11)])), [12], "a row is delivered once");
        let mut empty = None;
        take_fresh(&mut empty, &[]);
        assert_eq!(ids(take_fresh(&mut empty, &[row(1)])), [1], "an empty history marks 0, so its first row is news");
    }

    #[test]
    fn this_machines_qualified_ids_come_in_bare_and_the_rest_stay() {
        let mut reply = json!({
            "id": "local/t-1", "title": "local/not-an-id", "parent_id": "local/t-0", "blocker_ids": ["local/t-2", "box/t-3"],
            "session_id": "box/s-9", "workspace": "local/workspace/same",
            "links": {"session_id": "local/s-1", "retry_of": "local/r-0"},
            "rows": [{"id": "local/s-1", "session": "local/fix/menu"}],
        });
        own_ids(&mut reply);
        assert_eq!(
            reply,
            json!({
                "id": "t-1", "title": "local/not-an-id", "parent_id": "t-0", "blocker_ids": ["t-2", "box/t-3"],
                "session_id": "box/s-9", "workspace": "local/workspace/same",
                "links": {"session_id": "s-1", "retry_of": "r-0"},
                "rows": [{"id": "s-1", "session": "local/fix/menu"}],
            })
        );
    }

    #[test]
    fn a_daemon_that_sends_local_ids_fills_the_same_keys_as_one_that_sends_bare_ids() {
        let mut shared = Shared::new();
        shared.apply_snapshot(1, serde_json::from_value(json!({"machine": "local", "sessions": [{"id": "local/s-1", "machine": "local", "name": "a", "state": "active"}], "tasks": [{"id": "local/t-1", "machine": "local", "session_id": "local/s-1"}], "runs": []})).unwrap());
        assert!(shared.sessions.items.contains_key("s-1"), "{:?}", shared.sessions.items.keys());
        assert_eq!(shared.tasks.items["t-1"]["session_id"], "s-1");
        shared.apply_event(Event { seq: 2, machine: "local".into(), kind: "session.updated".into(), data: json!({"id": "local/s-1", "machine": "local", "name": "b", "state": "active"}) });
        assert_eq!((shared.sessions.items.len(), shared.sessions.items["s-1"]["name"].as_str()), (1, Some("b")));
    }

    #[test]
    fn a_review_reply_names_its_comment_as_the_card_does() {
        let mut state = json!({"session": "local/s-1", "open": [{"id": "local/rv-1", "comments": [{"id": "local/rc-1", "review": "local/rv-1"}]}], "replies": [{"id": "local/rc-2", "review": "local/rv-1", "parent": "local/rc-1"}]});
        own_ids(&mut state);
        assert_eq!((&state["open"][0]["comments"][0]["id"], &state["replies"][0]["parent"], &state["replies"][0]["review"]), (&json!("rc-1"), &json!("rc-1"), &json!("rv-1")));
    }

    #[test]
    fn events_after_the_snapshot_apply_and_older_ones_drop() {
        let mut tasks = Tasks::default();
        tasks.replace(LOCAL_MACHINE, 4, vec![json!({"id": "t-1", "title": "a"})]);
        tasks.apply(LOCAL_MACHINE, 4, "task.created", json!({"id": "t-0"}));
        assert!(!tasks.items.contains_key("t-0"), "seq 4 is in the snapshot");
        tasks.apply(LOCAL_MACHINE, 5, "task.updated", json!({"id": "t-1", "title": "b"}));
        tasks.apply(LOCAL_MACHINE, 6, "task.created", json!({"id": "t-2"}));
        tasks.apply(LOCAL_MACHINE, 7, "task.comment.created", json!({"id": "tc-1", "item_id": "t-2"}));
        assert_eq!(tasks.items["t-1"]["title"], "b");
        assert!(tasks.items.contains_key("t-2"));
        assert_eq!(tasks.comment_revs["t-2"], 1);
        assert_eq!(tasks.seqs[LOCAL_MACHINE], 7);
        tasks.apply(LOCAL_MACHINE, 8, "task.deleted", json!({"id": "t-2"}));
        assert!(!tasks.items.contains_key("t-2") && !tasks.comment_revs.contains_key("t-2"), "a deleted task leaves the list");
    }

    #[test]
    fn conversation_events_update_only_a_conversation_a_view_read() {
        let mut shared = Shared::new();
        let item = |seq, id: &str, text: &str| Event {
            seq,
            machine: "local".into(),
            kind: "conversation.item".into(),
            data: json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "item": { "id": id, "kind": "assistant", "text": text } }),
        };
        assert!(!shared.apply_event(item(1, "m:0", "Hel")), "no view read s-1 yet");
        assert!(shared.conversations.is_empty());
        shared.conversations.insert(
            ("s-1".into(), "claude".into()),
            Conversation::from_reply(json!({ "session": "s-1", "view": "conversation", "status": "idle", "items": [{ "id": "u-1", "kind": "user", "text": "hi" }] })),
        );
        shared.apply_event(item(2, "m:0", "Hel"));
        shared.apply_event(item(3, "m:0", "Hello"));
        let changed = json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "view": "conversation", "status": "working" });
        shared.apply_event(Event { seq: 4, machine: "local".into(), kind: "conversation.changed".into(), data: changed });
        let held = &shared.conversations[&("s-1".to_owned(), "claude".to_owned())];
        assert_eq!(held.items.iter().map(|i| i["text"].as_str().unwrap()).collect::<Vec<_>>(), ["hi", "Hello"], "an item with a held id is replaced");
        let [first, streamed] = held.item_marks[..] else { panic!("one mark per item") };
        assert!(first.revision < streamed.revision && streamed.revision < held.revision, "only the streamed item's revision moved, and the view's change moved the conversation's");
        assert_eq!(held.view["status"], "working");
        assert!(held.view.get("items").is_none());
    }

    #[test]
    fn an_agents_events_reach_only_its_own_conversation() {
        let mut shared = Shared::new();
        for agent in ["claude", "claude-2"] {
            shared.conversations.insert(("s-1".into(), agent.into()), Conversation::from_reply(json!({ "session": "s-1", "status": "idle", "items": [] })));
        }
        let data = json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude-2", "terminal": "claude-2", "item": { "id": "m:0", "kind": "assistant", "text": "mine" } });
        shared.apply_event(Event { seq: 1, machine: "local".into(), kind: "conversation.item".into(), data });
        assert!(shared.conversations[&("s-1".to_owned(), "claude".to_owned())].items.is_empty(), "the other agent's conversation keeps its items");
        assert_eq!(shared.conversations[&("s-1".to_owned(), "claude-2".to_owned())].items[0]["text"], "mine");
    }

    /// t-fltmbiog: the sidebar row and the tab show a conversation's agent and status, so a change to either publishes again; a streamed item does not.
    #[test]
    fn conversation_heads_move_with_the_agent_or_status_only() {
        let mut shared = Shared::new();
        shared.conversations.insert(("s-1".into(), "claude".into()), Conversation::from_reply(json!({ "session": "s-1", "agent": "claude", "status": "idle", "items": [] })));
        let changed = |seq, status: &str| Event {
            seq,
            machine: "local".into(),
            kind: "conversation.changed".into(),
            data: json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "agent": "claude", "status": status }),
        };
        let item = Event {
            seq: 1,
            machine: "local".into(),
            kind: "conversation.item".into(),
            data: json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "item": { "id": "m:0", "kind": "assistant", "text": "Hel" } }),
        };
        shared.apply_event(item);
        assert_eq!(shared.conversation_heads, 0, "an item");
        shared.apply_event(changed(2, "idle"));
        assert_eq!(shared.conversation_heads, 0, "the same status");
        shared.apply_event(changed(3, "working"));
        assert_eq!(shared.conversation_heads, 1);
    }

    /// A lagging stream gets a `missed` snapshot in place of the events it lost, and a snapshot carries no
    /// conversations. The held ones of that machine must be read again, or a lost turn end shows as working for good.
    #[test]
    fn a_missed_snapshot_marks_only_its_machines_conversations_stale_until_read_again() {
        let mut shared = Shared::new();
        let working = || Conversation::from_reply(json!({ "agent": "claude", "status": "working", "items": [] }));
        for key in [("s-1".to_owned(), "claude".to_owned()), ("s-1".to_owned(), "claude-2".to_owned()), ("box/s-2".to_owned(), "claude".to_owned())] {
            shared.conversations.insert(key, working());
        }
        shared.apply_snapshot(9, snapshot("local", vec![], vec![]));
        let stale = |shared: &Shared, session: &str, agent: &str| shared.conversations[&conversation_key(session, agent)].stale;
        assert!(stale(&shared, "s-1", "claude") && stale(&shared, "s-1", "claude-2"), "this machine's conversations lost events");
        assert!(!stale(&shared, "box/s-2", "claude"), "another machine's stream lost nothing");
        assert_eq!(shared.conversation_heads, 1, "open views hear of it");

        shared.conversations.insert(("s-1".into(), "claude".into()), working());
        assert!(!stale(&shared, "s-1", "claude"), "a read clears it");
        shared.apply_snapshot(10, snapshot("box", vec![], vec![]));
        assert!(stale(&shared, "box/s-2", "claude") && !stale(&shared, "s-1", "claude"));
    }

    /// Needs you lists what an agent waits on, also when no view shows its conversation.
    #[test]
    fn an_agent_that_waits_in_a_conversation_is_read_once_and_its_events_keep_what_it_asks() {
        let mut shared = Shared::new();
        let session =
            |status: &str, view: &str| json!({ "id": "local/s-open-1", "name": "api", "state": "active", "agents": [{ "name": "claude", "state": "running", "view": view, "status": status }] });
        shared.apply_snapshot(1, snapshot("local", vec![session("blocked", "terminal")], vec![]));
        assert!(shared.waiting_in_conversations().is_empty(), "a terminal has no conversation to read");
        shared.apply_snapshot(2, snapshot("local", vec![session("blocked", "conversation")], vec![]));
        let key = conversation_key("s-open-1", "claude");
        assert_eq!(shared.waiting_in_conversations(), HashSet::from([key.clone()]));
        assert!(shared.open_requests.follow(&HashSet::from([key.clone()])).is_empty(), "its read is on its way");

        let asking = |status: &str| json!({ "id": "i1", "tool": { "name": "Bash", "status": status, "request": "r1" } });
        shared.open_requests.end_read(&key, Some(&json!({ "items": [asking("asking")] })));
        assert_eq!(shared.open_requests.of("s-open-1", "claude").len(), 1);
        assert!(!shared.conversations.contains_key(&key), "the app does not hold the whole conversation for it");
        let data = json!({ "machine": "local", "session": "local/s-open-1", "agent_name": "claude", "item": asking("done") });
        shared.apply_event(Event { seq: 3, machine: "local".into(), kind: "conversation.item".into(), data });
        assert!(shared.open_requests.of("s-open-1", "claude").is_empty());
    }

    #[test]
    fn a_changed_event_with_items_replaces_the_held_ones() {
        let mut shared = Shared::new();
        let items = json!([{ "id": "local-1", "kind": "user", "text": "hi" }, { "id": "acp-1-1", "kind": "assistant", "text": "old" }]);
        shared.conversations.insert(("s-1".into(), "claude".into()), Conversation::from_reply(json!({ "session": "s-1", "agent": "gemini", "status": "idle", "items": items })));
        shared.apply_event(Event {
            seq: 1,
            machine: "local".into(),
            kind: "conversation.changed".into(),
            data: json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "agent": "gemini", "status": "starting", "items": [] }),
        });
        let held = &shared.conversations[&("s-1".to_owned(), "claude".to_owned())];
        assert!(held.items.is_empty(), "a resume's replay replaces what the app held: {:?}", held.items);
        assert_eq!(held.view["status"], "starting");
        assert_eq!(shared.conversation_heads, 1);
    }

    /// t-mbizd9rv: after a restart the daemon answered `conversation.show` while it still replayed a hosted agent's
    /// log, and the full list it sent when the replay caught up reached the app before that answer did. The app dropped
    /// the event and held the partial answer: the view stopped at item 188 of 613.
    #[test]
    fn events_that_beat_a_reads_answer_apply_on_top_of_it() {
        let mut shared = Shared::new();
        let key: ConversationKey = ("s-1".into(), "claude".into());
        let all = crate::conversation_view::long_chat_fixture();
        let partial = Value::Array(all.as_array().unwrap()[..189].to_vec());
        shared.begin_read(key.clone());
        let caught_up = json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "agent": "claude", "status": "idle", "items": all });
        assert!(!shared.apply_event(Event { seq: 1, machine: "local".into(), kind: "conversation.changed".into(), data: caught_up }), "nothing held yet");
        let next = json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "item": { "id": "after", "kind": "assistant", "text": "after the answer" } });
        shared.apply_event(Event { seq: 2, machine: "local".into(), kind: "conversation.item".into(), data: next });
        shared.hold_conversation(key.clone(), json!({ "session": "s-1", "agent": "claude", "status": "working", "items": partial }));

        let held = &shared.conversations[&key];
        let ids: Vec<&str> = held.items.iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), all.as_array().unwrap().len() + 1, "every item, not the answer's 189");
        assert_eq!(ids.last(), Some(&"after"), "the newest item is last");
        assert_eq!((held.items.len(), held.item_marks.len()), (ids.len(), ids.len()));
        assert_eq!(held.view["status"], "idle", "the newer event's status wins over the answer's");
        assert!(!held.stale);
        assert!(shared.reading.is_empty(), "the read is over");

        shared.apply_event(Event {
            seq: 3,
            machine: "local".into(),
            kind: "conversation.item".into(),
            data: json!({ "machine": "local", "session": "local/s-1", "agent_name": "claude", "item": { "id": "live", "kind": "assistant", "text": "live" } }),
        });
        assert_eq!(shared.conversations[&key].items.last().unwrap()["id"], "live", "events after the read apply as before");
    }

    #[test]
    fn a_snapshot_during_a_read_leaves_its_answer_stale_and_an_abandoned_read_keeps_nothing() {
        let mut shared = Shared::new();
        let key: ConversationKey = ("s-1".into(), "claude".into());
        shared.begin_read(key.clone());
        shared.begin_read(key.clone());
        shared.apply_snapshot(5, snapshot("local", vec![], vec![]));
        shared.hold_conversation(key.clone(), json!({ "session": "s-1", "status": "idle", "items": [] }));
        assert!(shared.conversations[&key].stale, "events may be lost between the read and the snapshot");
        assert!(shared.reading.contains_key(&key), "a second view still reads it");
        shared.end_read(&key);
        assert!(shared.reading.is_empty());

        shared.begin_read(("box/s-2".into(), "claude".into()));
        shared.apply_snapshot(6, snapshot("local", vec![], vec![]));
        assert!(!shared.reading[&("box/s-2".to_owned(), "claude".to_owned())].lost, "another machine's snapshot loses nothing of it");
        shared.end_read(&("box/s-2".to_owned(), "claude".to_owned()));
        assert!(shared.reading.is_empty(), "a read that got no answer keeps no events");
    }

    #[test]
    fn a_drive_show_event_queues_a_request_and_a_snapshot_does_not() {
        let mut shared = Shared::new();
        shared.apply_snapshot(1, serde_json::from_value(json!({"machine": "box", "sessions": [], "runs": []})).unwrap());
        assert!(shared.drive_shows.is_empty());
        let data = json!({ "machine": "box", "session": "box/s-1", "project": "box/drive/hay-kot/ktrlr", "path": "plans/x.md", "title": "X plan" });
        shared.apply_event(Event { seq: 2, machine: "box".into(), kind: "drive.show".into(), data });
        shared.apply_event(Event { seq: 3, machine: "local".into(), kind: "drive.show".into(), data: json!({ "session": "s-2", "project": "local/drive/p", "path": "a.md" }) });
        assert_eq!(
            shared.drive_shows,
            [
                DriveShow { session: "box/s-1".into(), project: "box/drive/hay-kot/ktrlr".into(), path: "plans/x.md".into(), title: Some("X plan".into()) },
                DriveShow { session: "s-2".into(), project: "local/drive/p".into(), path: "a.md".into(), title: None },
            ]
        );
    }

    #[test]
    fn review_changed_keeps_a_summary_per_session_and_drops_one_with_nothing_waiting() {
        let mut shared = Shared::new();
        let changed = |seq, machine: &str, session: &str, open, unseen| Event {
            seq,
            machine: machine.into(),
            kind: "review.changed".into(),
            data: json!({ "machine": machine, "session": session, "review": null, "open": open, "unseen": unseen }),
        };
        shared.apply_event(changed(1, "local", "local/s-1", 2, true));
        shared.apply_event(changed(1, "box", "box/s-1", 1, false));
        assert_eq!(shared.reviews.by_session.get("s-1"), Some(&ReviewSummary { open: 2, unseen: true }));
        assert_eq!(shared.reviews.by_session.get("box/s-1"), Some(&ReviewSummary { open: 1, unseen: false }), "the same session id on two machines is two rows");
        shared.apply_event(changed(2, "local", "local/s-1", 0, false));
        assert!(!shared.reviews.by_session.contains_key("s-1"));
        assert_eq!(shared.review_changes.get("s-1"), Some(&2));
        shared.apply_event(changed(1, "box", "box/s-1", 9, true));
        assert_eq!(shared.reviews.by_session.get("box/s-1").map(|s| s.open), Some(1), "an event older than the snapshot is ignored");
    }

    #[test]
    fn a_reviews_snapshot_replaces_only_its_machines_rows() {
        let mut shared = Shared::new();
        shared.reviews.replace("local", 1, &[json!({ "session": "s-1", "open": 1, "unseen": true })]);
        shared.reviews.replace("box", 1, &[json!({ "session": "box/s-1", "open": 3, "unseen": false })]);
        shared.reviews.replace("box", 5, &[]);
        assert_eq!(shared.reviews.by_session.keys().collect::<Vec<_>>(), ["s-1"]);
    }

    #[test]
    fn diff_changed_counts_per_session_under_the_apps_id() {
        let mut shared = Shared::new();
        let changed =
            |seq, machine: &str, session: &str| Event { seq, machine: machine.into(), kind: "diff.changed".into(), data: json!({ "machine": machine, "session": session, "fingerprint": "f" }) };
        shared.apply_event(changed(1, "local", "local/s-1"));
        shared.apply_event(changed(2, "box", "box/s-1"));
        shared.apply_event(changed(3, "box", "box/s-1"));
        assert_eq!((shared.diff_changes.get("s-1"), shared.diff_changes.get("box/s-1")), (Some(&1), Some(&2)), "the same session id on two machines counts apart");
    }

    #[test]
    fn a_count_that_a_test_moves_stays_on_its_thread() {
        const DRIVE: &str = "local/drive/counted";
        let counts = || {
            [
                ("drive projects", drive_changes(None)),
                ("drive project", drive_changes(Some(DRIVE))),
                ("document", drive_document_changes(DRIVE, "a.md")),
                ("comments", drive_comment_changes(DRIVE, "a.md")),
                ("moves", drive_moves_now()),
                ("file", file_changes("local", "/counted/a.md")),
                ("diff", diff_changes("s-counted")),
                ("schedules", schedule_changes("local/workspace/counted")),
                ("inbox", inbox_changes()),
                ("memories", memory_changes()),
                ("plugins", plugin_changes()),
                ("machines left", machines_left()),
                ("connects", connects()),
            ]
        };
        let count = || {
            count_gap_for_test("counted");
            count_drive_change_for_test(Some(DRIVE));
            count_drive_comment_change_for_test(DRIVE, "a.md");
            count_drive_moves_for_test(DRIVE, &[("a.md", "b.md")]);
            count_file_change_for_test("local", "/counted/a.md");
            count_connect_for_test();
            let events = [("diff.changed", json!({ "session": "s-counted" })), ("schedule.changed", json!({ "workspace": "local/workspace/counted" }))];
            for (kind, data) in events {
                apply_event_for_test(json!({ "seq": 1, "machine": "local", "type": kind, "data": data }));
            }
            // Seq 0 counts, and leaves the machine list that every test shares as it is.
            apply_event_for_test(json!({ "seq": 0, "machine": "local", "type": "machine.removed", "data": { "name": "counted" } }));
        };
        let before = counts();
        std::thread::spawn(count).join().unwrap();
        assert_eq!(counts(), before, "a view of this test would read again");
        count();
        let still: Vec<_> = before.iter().zip(counts()).filter(|(before, now)| before.1 == now.1).map(|(before, _)| before.0).collect();
        assert!(still.is_empty(), "these did not move here: {still:?}");
    }

    #[test]
    fn the_drive_move_log_hands_each_reader_a_move_once_and_keeps_the_last_64() {
        let mut shared = Shared::new();
        let moved = |seq, project: &str, from: &str, to: &str| Event {
            seq,
            machine: "box".into(),
            kind: "drive.changed".into(),
            data: json!({ "project": project, "paths": [from, to], "moves": [{ "from": from, "to": to }] }),
        };
        let since = |shared: &Shared, cursor: u64| shared.moves_since(cursor);
        shared.apply_event(Event { seq: 1, machine: "box".into(), kind: "drive.changed".into(), data: json!({ "project": "box/drive/p", "paths": ["a.md"] }) });
        assert_eq!(since(&shared, 0), (0, vec![]), "a change with no moves logs nothing");

        shared.apply_event(moved(2, "box/drive/p", "a.md", "b.md"));
        shared.apply_event(moved(3, "box/drive/q", "x", "y"));
        let (cursor, first) = since(&shared, 0);
        assert_eq!((cursor, first.len()), (2, 2));
        assert_eq!(first[0], ("box/drive/p".to_owned(), Move { from: "a.md".into(), to: "b.md".into() }));
        assert_eq!(since(&shared, cursor), (2, vec![]), "a reader that is up to date sees nothing");
        shared.apply_event(moved(4, "box/drive/p", "b.md", "c.md"));
        assert_eq!(since(&shared, cursor).1.len(), 1, "a reader sees only what came after its cursor");

        for n in 0..100 {
            shared.apply_event(moved(10 + n, "box/drive/p", &format!("f{n}"), &format!("g{n}")));
        }
        assert_eq!(shared.drive_moves.len(), 64);
        let (cursor, all) = since(&shared, 0);
        assert_eq!((cursor, all.len(), all[0].1.from.as_str()), (103, 64, "f36"), "the oldest entries drop and the count keeps going");
    }

    #[test]
    fn a_schedule_changed_event_counts_under_the_workspace_of_the_machine_it_came_from() {
        let mut shared = Shared::new();
        let event = |seq, machine: &str| Event {
            seq,
            machine: machine.into(),
            kind: "schedule.changed".into(),
            data: json!({ "machine": "local", "workspace": "local/workspace/ops", "schedule": "nightly" }),
        };
        shared.apply_event(event(1, "local"));
        shared.apply_event(event(2, "box"));
        shared.apply_event(event(3, "box"));
        assert_eq!((shared.schedule_changes["local/workspace/ops"], shared.schedule_changes["box/workspace/ops"]), (1, 2));
    }

    #[test]
    fn terminal_tags_follow_each_machine_by_app_address() {
        let mut tags = TerminalTags::default();
        tags.replace("local", 2, &[json!({"kind": "terminal", "id": "t1", "tags": ["hack"]})]);
        tags.replace("box", 7, &[json!({"kind": "terminal", "id": "box/t1", "tags": ["gpu"]}), json!({"kind": "session", "id": "box/s-1", "tags": ["x"]})]);
        assert_eq!((tags.of("t1"), tags.of("box/t1"), tags.of("box/s-1")), (&["hack".to_string()][..], &["gpu".to_string()][..], &[][..]));
        tags.apply("local", 2, &json!({"kind": "terminal", "id": "t1", "tags": []}));
        assert_eq!(tags.of("t1"), ["hack"], "seq 2 is in the snapshot");
        tags.apply("local", 3, &json!({"kind": "terminal", "id": "t1", "tags": []}));
        assert!(tags.of("t1").is_empty(), "an ended or untagged terminal has no tags");
        tags.forget("box");
        assert!(tags.of("box/t1").is_empty());
    }

    #[test]
    fn drive_tags_follow_each_machine_and_ignore_other_kinds() {
        let row = |id: &str, project: &str, path: &str, tags: &[&str]| json!({"kind": "drive", "id": id, "project": project, "path": path, "tags": tags});
        let mut tags = DriveTags::default();
        tags.replace("local", 2, &[row("local/drive/shared/a.md", "local/drive/shared", "a.md", &["x"]), json!({"kind": "terminal", "id": "t1", "tags": ["x"]})]);
        tags.replace("box", 5, &[row("box/drive/shared", "box/drive/shared", "", &["y"])]);
        assert_eq!(tags.items.len(), 2, "a terminal row is not a Drive item");
        assert_eq!(tags.items["box/drive/shared"], DriveTagged { machine: "box".into(), project: "box/drive/shared".into(), path: String::new(), tags: vec!["y".into()] });
        tags.apply("local", 2, &row("local/drive/shared/a.md", "local/drive/shared", "a.md", &[]));
        assert_eq!(tags.of("local/drive/shared/a.md"), ["x"], "seq 2 is in the snapshot");
        tags.apply("local", 3, &row("local/drive/shared/a.md", "local/drive/shared", "a.md", &[]));
        assert!(tags.of("local/drive/shared/a.md").is_empty());
        tags.forget("box");
        assert!(tags.items.is_empty());
    }

    #[test]
    fn pins_follow_the_daemon_by_machine_and_address() {
        let mut pins = Pins::default();
        let pin = |machine: &str, kind: &str, target: &str| json!({"machine": machine, "kind": kind, "target": target, "pinned_at": "x"});
        pins.replace(3, &[pin("local", "terminal", "t1"), pin("box", "session", "s-9"), pin("box", "terminal", "t7"), pin("local", "folder", "x")]);
        let (terminal, session) = (PinKind::Terminal, PinKind::Session);
        assert!(pins.is_pinned(terminal, "t1") && pins.is_pinned(terminal, "box/t7") && pins.is_pinned(session, "box/s-9"));
        assert!(!pins.is_pinned(terminal, "box/t1") && !pins.is_pinned(terminal, "t7"), "the same address on another machine is another terminal");
        assert!(!pins.is_pinned(session, "t1") && !pins.is_pinned(terminal, "box/s-9"), "a terminal and a session are different pins");
        let order: Vec<&str> = pins.ordered().iter().map(|p| p.target.as_str()).collect();
        assert_eq!(order, ["t1", "s-9", "t7"], "the list keeps its order and drops a kind it does not know");
        pins.apply(3, &json!({"pins": []}));
        assert!(pins.is_pinned(terminal, "t1"), "seq 3 is in the snapshot");
        pins.apply(4, &json!({"pins": [pin("box", "terminal", "t7")]}));
        assert!(!pins.is_pinned(terminal, "t1") && pins.is_pinned(terminal, "box/t7"), "an event carries the whole list");
        assert_eq!((pin_key("t1"), pin_key("box/t7")), (("local", "t1"), ("box", "t7")));
    }

    #[test]
    fn a_missed_snapshot_replaces_everything_and_refreshes_comments() {
        let mut tasks = Tasks::default();
        tasks.replace(LOCAL_MACHINE, 1, vec![json!({"id": "t-1"})]);
        tasks.apply(LOCAL_MACHINE, 2, "task.comment.created", json!({"item_id": "t-1"}));
        tasks.replace(LOCAL_MACHINE, 9, vec![json!({"id": "t-3"})]);
        assert_eq!(tasks.items.keys().collect::<Vec<_>>(), ["t-3"]);
        assert_eq!(tasks.comment_revs["t-1"], 2);
        tasks.apply(LOCAL_MACHINE, 9, "task.created", json!({"id": "t-4"}));
        assert!(!tasks.items.contains_key("t-4"));
    }

    #[test]
    fn sessions_follow_events_and_leave_when_no_longer_active() {
        let mut sessions = Sessions::default();
        sessions.replace(LOCAL_MACHINE, 3, Some(vec![json!({"id": "s-1", "state": "active"})]));
        sessions.apply(LOCAL_MACHINE, 3, json!({"id": "s-0", "state": "active"}));
        assert!(!sessions.items.contains_key("s-0"), "seq 3 is in the snapshot");
        sessions.apply(LOCAL_MACHINE, 4, json!({"id": "s-2", "state": "active", "name": "b"}));
        sessions.apply(LOCAL_MACHINE, 5, json!({"id": "s-1", "state": "recycled"}));
        assert_eq!(sessions.items.keys().collect::<Vec<_>>(), ["s-2"]);
        assert_eq!(sessions.items["s-2"]["name"], "b");
        sessions.apply(LOCAL_MACHINE, 6, json!({"id": "s-2", "state": "stopped", "name": "b"}));
        assert_eq!(sessions.items["s-2"]["state"], "stopped", "a stopped session stays in the tree");
        sessions.apply(LOCAL_MACHINE, 7, json!({"id": "s-2"}));
        assert!(sessions.items.is_empty(), "session.deleted carries only the id");
        sessions.apply(LOCAL_MACHINE, 8, json!({"id": "s-3", "state": "creating"}));
        sessions.apply(LOCAL_MACHINE, 9, json!({"id": "s-4", "state": "failed"}));
        assert!(sessions.failed_creates.is_empty(), "a session first seen failed is not a create that failed");
        sessions.apply(LOCAL_MACHINE, 10, json!({"id": "s-3", "state": "failed"}));
        assert_eq!(std::mem::take(&mut sessions.failed_creates), ["s-3"]);
        assert_eq!(sessions.items.keys().collect::<Vec<_>>(), ["s-3", "s-4"], "creating and failed sessions hold their names too");
    }

    #[test]
    fn a_machines_sessions_are_current_only_after_a_snapshot_with_a_list_and_while_not_stale() {
        let mut sessions = Sessions::default();
        sessions.apply("box", 1, json!({"id": "box/s-1", "machine": "box", "state": "active"}));
        assert!(!sessions.current(Some("box")), "events alone are not the machine's whole list");
        sessions.replace("box", 2, None);
        assert!(!sessions.current(Some("box")), "a snapshot with no list is not an empty list");
        sessions.replace("box", 3, Some(vec![json!({"id": "box/s-1", "machine": "box", "state": "active"})]));
        sessions.replace(LOCAL_MACHINE, 3, Some(vec![]));
        assert!(sessions.current(Some("box")) && sessions.current(None));
        sessions.replace_stale("box", None, vec![json!({"id": "box/s-1", "machine": "box", "state": "active"})]);
        assert!(!sessions.current(Some("box")), "the hub's stale copy says nothing about what ended");
        sessions.replace("box", 4, Some(vec![]));
        sessions.forget_remote();
        assert!(!sessions.current(Some("box")) && sessions.current(None), "a restarted stream waits for the remote snapshots again");
        sessions.replace("box", 5, Some(vec![]));
        sessions.forget("box");
        assert!(!sessions.current(Some("box")));
    }

    #[test]
    fn runs_follow_events_and_hold_each_log_line_once() {
        let mut runs = Runs::default();
        let detail = |status: &str, step: &str| json!({"run": {"id": "r-1", "status": status, "created_at": "2026-12-05T00:00:00Z"}, "steps": [{"idx": 0, "title": step, "status": "running"}]});
        runs.replace(LOCAL_MACHINE, 5, vec![detail("running", "Clone")]);
        assert_eq!(runs.current_step("r-1").as_deref(), Some("Clone"));
        runs.apply(LOCAL_MACHINE, 5, "run.updated", detail("running", "Add worktree"));
        assert_eq!(runs.current_step("r-1").as_deref(), Some("Clone"), "seq 5 is in the snapshot");
        runs.apply(LOCAL_MACHINE, 6, "run.updated", detail("running", "Add worktree"));
        assert_eq!(runs.current_step("r-1").as_deref(), Some("Add worktree"));

        let line = |id: i64| json!({"id": id, "text": format!("l{id}")});
        runs.apply(LOCAL_MACHINE, 7, "run.log", json!({"run_id": "r-1", "lines": [line(3), line(4)]}));
        runs.merge_lines("r-1", vec![line(1), line(2), line(3)]);
        runs.apply(LOCAL_MACHINE, 7, "run.log", json!({"run_id": "r-1", "lines": [line(4), line(5)]}));
        let ids: Vec<i64> = runs.lines_of("r-1").iter().map(|l| l["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, [1, 2, 3, 4, 5], "a catch-up and the events overlap without doubling or reordering");
        assert_eq!(runs.catch_up_after("r-1"), 0, "nothing says that the first line held is the run's first");
        assert!(runs.merge_page("r-1", 0, runs.gaps, &json!({"lines": [line(1), line(2)], "next": 2, "finished": false})), "a short page is not the end");
        assert_eq!(runs.catch_up_after("r-1"), 2, "not the last line an event brought");
        assert!(runs.merge_page("r-1", 2, runs.gaps, &json!({"lines": [line(3), line(4), line(5)], "next": 5, "finished": false})));
        assert!(!runs.merge_page("r-1", 5, runs.gaps, &json!({"lines": [], "next": 5, "finished": false})));
        runs.apply(LOCAL_MACHINE, 7, "run.log", json!({"run_id": "r-1", "lines": [line(6)]}));
        assert_eq!(runs.catch_up_after("r-1"), 6);
        runs.replace("box", 1, Vec::new());
        assert_eq!(runs.catch_up_after("r-1"), 6);
        runs.replace(LOCAL_MACHINE, 8, vec![detail("running", "Add worktree")]);
        assert_eq!(runs.catch_up_after("r-1"), 5, "what was written while the stream was away came in no event");
    }

    #[test]
    fn one_share_loop_pass_keeps_a_failed_read_and_turns_off_a_machine_that_says_false() {
        let machines: std::collections::BTreeSet<String> = [LOCAL_MACHINE, "box"].map(str::to_owned).into();
        let mut shares = crate::sharing::Shares::default();
        let mut pass = |local: Option<bool>, other: Option<bool>| {
            let answers = read_sharing_settings(&machines, |op, params| {
                assert_eq!(op, "share.settings");
                let answer = if params["machine"] == LOCAL_MACHINE { local } else { other };
                answer.map(|enabled| json!({ "enabled": enabled }))
            });
            shares.set_enabled(&machines, &answers);
            (answers.len(), shares.is_announced(false))
        };
        assert_eq!(pass(Some(false), Some(true)), (2, true), "box says on");
        assert_eq!(pass(Some(false), None), (1, true), "box failed: the last value stays and local still answers");
        assert_eq!(pass(None, None), (0, true), "every read failed: nothing changes");
        assert_eq!(pass(Some(false), Some(false)), (2, false), "false turns the machine off");
    }

    #[test]
    fn a_run_that_gets_a_late_line_after_its_lines_were_dropped_is_read_from_its_start() {
        let mut runs = Runs::default();
        let line = |id: i64| json!({"id": id, "text": format!("l{id}")});
        runs.insert(json!({"run": {"id": "r-1", "status": "succeeded", "created_at": "2026-12-05T00:00:00Z"}}));
        assert!(!runs.merge_page("r-1", 0, runs.gaps, &json!({"lines": [line(1), line(2)], "next": 2, "finished": true})));
        assert_eq!(runs.catch_up_after("r-1"), 2);
        runs.drop_lines_over(0, "r-2");
        runs.apply(LOCAL_MACHINE, 7, "run.log", json!({"run_id": "r-1", "lines": [line(3)]}));
        assert_eq!((runs.lines_of("r-1").len(), runs.catch_up_after("r-1")), (1, 0));
        assert!(runs.merge_page("r-1", 2, runs.gaps, &json!({"lines": [], "next": 2, "finished": true})), "an answer from before the drop");
        assert_eq!(runs.catch_up_after("r-1"), 0);
    }

    #[test]
    fn an_answer_from_before_a_gap_neither_ends_a_catch_up_nor_brings_back_an_old_status() {
        let mut runs = Runs::default();
        let line = |id: i64| json!({"id": id, "text": format!("l{id}")});
        let detail = |status: &str| json!({"run": {"id": "r-1", "status": status}, "steps": []});
        let before = runs.gaps;
        runs.replace(LOCAL_MACHINE, 2, Vec::new());
        runs.insert_shown("r-1", before, detail("running"));
        assert!(runs.run("r-1").is_none(), "it ended during the gap");
        assert!(runs.merge_page("r-1", 0, before, &json!({"lines": [], "next": 0, "finished": false})));
        runs.apply(LOCAL_MACHINE, 3, "run.log", json!({"run_id": "r-1", "lines": [line(3)]}));
        assert_eq!(runs.catch_up_after("r-1"), 0, "lines 1 and 2 may be from the gap");

        runs.apply(LOCAL_MACHINE, 4, "run.updated", detail("succeeded"));
        runs.insert_shown("r-1", runs.gaps, detail("running"));
        assert_eq!(runs.run("r-1").unwrap()["status"], "succeeded", "the event is newer than the answer");
    }

    #[test]
    fn one_run_holds_its_newest_lines_up_to_the_limit_for_all_runs() {
        let mut runs = Runs::default();
        let long = "x".repeat(KEPT_LINE_BYTES / 4);
        runs.merge_lines("r-1", (1..=6).map(|id| json!({"id": id, "text": long})).collect());
        let ids: Vec<i64> = runs.lines_of("r-1").iter().map(|l| l["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, [4, 5, 6]);
        assert!(runs.lines["r-1"].bytes <= KEPT_LINE_BYTES);
    }

    #[test]
    fn the_oldest_ended_runs_no_view_shows_lose_their_lines_once_all_lines_pass_the_limit() {
        let mut runs = Runs::default();
        for (id, day, status) in [("r-viewed", 1, "failed"), ("r-live", 2, "running"), ("r-old", 3, "succeeded"), ("r-later", 4, "succeeded"), ("r-new", 5, "succeeded")] {
            runs.insert(json!({"run": {"id": id, "status": status, "created_at": format!("2026-12-0{day}T00:00:00Z")}}));
            runs.merge_lines(id, vec![json!({"id": 1, "text": "x".repeat(1000)})]);
        }
        runs.viewed.insert("r-viewed".into(), 1);
        let one = runs.lines["r-old"].bytes;
        let held = |runs: &Runs| ["r-viewed", "r-live", "r-old", "r-later", "r-new"].map(|id| runs.lines.contains_key(id));

        runs.drop_lines_over(one * 5, "r-new");
        assert_eq!(held(&runs), [true; 5]);
        runs.drop_lines_over(one * 4, "r-new");
        assert_eq!(held(&runs), [true, true, false, true, true]);
        runs.drop_lines_over(0, "r-new");
        assert_eq!(held(&runs), [true, true, false, false, true], "a viewed run, a running one and the one that just got lines keep theirs");

        for n in 0..KEPT_RUNS {
            runs.insert(json!({"run": {"id": format!("r-more-{n}"), "status": "succeeded", "created_at": "2026-12-06T00:00:00Z"}}));
        }
        assert!(runs.run("r-viewed").is_some() && runs.run("r-old").is_none(), "more runs push out the old ones, but not one a view shows");
        runs.insert(json!({"run": {"id": "r-new", "status": "succeeded", "created_at": "2026-12-07T00:00:00Z"}}));

        runs.merge_lines("r-new", vec![json!({"id": 1, "text": "y"})]);
        assert_eq!(runs.lines["r-new"].bytes, line_bytes(&json!({"text": "y"})), "a line that comes again counts once");
    }

    #[test]
    fn a_new_row_counts_as_unread_when_the_read_of_the_unread_rows_fails() {
        let mut s = Shared::new();
        let ids = |s: &Shared| s.unread_notifications.iter().filter_map(|row| row["id"].as_i64()).collect::<Vec<_>>();
        s.apply_notifications(vec![json!({"id": 1})], 1, Some(vec![json!({"id": 1})]));
        s.apply_notifications(vec![json!({"id": 2}), json!({"id": 3, "read_at": "2026-12-31T00:00:00Z"}), json!({"id": 4})], 3, None);
        assert_eq!(ids(&s), [4, 2, 1], "newest first, without the one that is read already");
        s.apply_notifications(vec![json!({"id": 4}), json!({"id": 5})], 4, None);
        assert_eq!(ids(&s), [5, 4, 2, 1], "a row the unread read had already is not counted twice");
        s.apply_notifications(Vec::new(), 1, Some(vec![json!({"id": 2})]));
        assert_eq!(ids(&s), [2]);
    }

    #[test]
    fn a_daemon_json_error_in_the_snapshot_is_news_once() {
        let mut s = Shared::new();
        let snapshot = |error: Value| serde_json::from_value::<Snapshot>(json!({"machine": "local", "config": {"file": "daemon.json", "error": error}})).unwrap();
        s.apply_snapshot(1, snapshot(json!("bad")));
        assert_eq!(s.config_error_news.take().as_deref(), Some("bad"), "an error at start toasts");
        s.apply_snapshot(2, snapshot(json!("bad")));
        assert_eq!(s.config_error_news, None, "a reconnect that repeats it does not");
        s.apply_snapshot(3, snapshot(Value::Null));
        assert_eq!((s.config_error.as_deref(), s.config_error_news.as_deref()), (None, None));
    }

    #[test]
    fn only_a_daemon_json_event_is_a_config_error_and_inbox_events_are_counted() {
        let mut s = Shared::new();
        let event = |seq: u64, kind: &str, data: Value| Event { seq, machine: LOCAL_MACHINE.into(), kind: kind.into(), data };
        s.apply_event(event(1, "config.invalid", json!({"file": "workflows/work.yaml", "error": "bad wire"})));
        assert_eq!((s.config_error.as_deref(), s.config_error_news.as_deref()), (None, None), "a workflow's error is for the inbox panel, not a toast");
        s.apply_event(event(2, "config.invalid", json!({"file": "daemon.json", "error": "bad"})));
        assert_eq!(s.config_error_news.take().as_deref(), Some("bad"));
        s.apply_event(event(3, "config.changed", json!({"file": "workflows/work.yaml", "error": null})));
        assert_eq!(s.config_error.as_deref(), Some("bad"), "a good workflow does not clear the daemon.json error");
        assert_eq!(s.inbox_changes, 0);
        s.apply_event(event(4, "inbox.changed", json!({"inbox": "local/in-mine"})));
        s.apply_event(event(5, "workflow.changed", json!({"workflow": "work"})));
        assert_eq!(s.inbox_changes, 2);
        s.apply_event(event(6, "tag.changed", json!({"kind": "terminal", "id": "t7", "tags": ["x"]})));
        assert_eq!(s.inbox_changes, 2, "a terminal's tags are not the panel's");
        s.apply_event(event(7, "tag.changed", json!({"kind": "inbox", "id": "local/in-mine", "tags": ["work"]})));
        s.apply_event(event(8, "tag.changed", json!({"kind": "folder", "id": "local/fo-prs", "tags": []})));
        assert_eq!(s.inbox_changes, 4, "an inbox's or a folder's tags change what the panel shows");
        s.apply_event(event(9, "tag.changed", json!({"kind": "workflow", "id": "local/wf-a", "tags": ["x"]})));
        assert_eq!(s.inbox_changes, 5, "a workflow's tags change what the Workflows panel shows");
    }

    #[test]
    fn memory_events_of_every_machine_are_counted() {
        let mut s = Shared::new();
        let event = |seq: u64, machine: &str, kind: &str| Event { seq, machine: machine.into(), kind: kind.into(), data: json!({"id": format!("{machine}/mem-1a2b3c4d")}) };
        s.apply_event(event(1, LOCAL_MACHINE, "memory.created"));
        s.apply_event(event(1, "box", "memory.updated"));
        s.apply_event(event(2, "box", "memory.deleted"));
        assert_eq!(s.memory_changes, 3);
        assert_eq!(s.inbox_changes, 0);
    }

    #[test]
    fn plugin_events_of_every_machine_are_counted() {
        let mut s = Shared::new();
        let event = |seq: u64, machine: &str, kind: &str| Event { seq, machine: machine.into(), kind: kind.into(), data: json!({"machine": machine}) };
        s.apply_event(event(1, LOCAL_MACHINE, "plugin.changed"));
        s.apply_event(event(1, "box", "plugin.changed"));
        s.apply_event(event(2, "box", "memory.deleted"));
        assert_eq!(s.plugin_changes, 2);
        assert_eq!(s.memory_changes, 1);
    }

    #[test]
    fn a_run_list_holds_the_same_run_id_of_two_machines_as_two_runs() {
        let mut s = Shared::new();
        let row = |id: &str, machine: &str| json!({"id": id, "machine": machine, "status": "failed", "created_at": "2026-12-05T00:00:00Z"});
        s.apply_listed_runs(&json!({"runs": [row("r-1", "local"), row("box/r-1", "box")], "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "connected"}]}));
        assert_eq!(s.runs.items.keys().collect::<Vec<_>>(), ["box/r-1", "r-1"]);
        assert_eq!(s.runs.run("box/r-1").unwrap().get("stale"), None);
    }

    #[test]
    fn runs_of_an_offline_machine_are_marked_stale_and_a_connected_machines_stale_rows_are_skipped() {
        let mut s = Shared::new();
        let reply = |name: &str| json!({"runs": [{"id": "box/r-1", "machine": "box", "status": "failed"}], "machines": [{"name": name, "state": "offline", "stale": true}]});
        s.machines.replace(1, vec![json!({"name": "box", "link": "offline"})]);
        s.apply_listed_runs(&reply("box"));
        assert_eq!(s.runs.run("box/r-1").unwrap()["stale"], json!(true));

        let mut s = Shared::new();
        s.machines.replace(1, vec![json!({"name": "box", "link": "connected"})]);
        s.apply_listed_runs(&reply("box"));
        assert!(s.runs.items.is_empty(), "the link came back while the list was on its way");
    }

    #[test]
    fn a_missed_snapshot_keeps_the_runs_that_ended_and_drops_the_stale_ones() {
        let mut runs = Runs::default();
        let detail = |id: &str, status: &str| json!({"run": {"id": id, "status": status}, "steps": []});
        runs.replace(LOCAL_MACHINE, 1, vec![detail("r-a", "running"), detail("r-b", "running")]);
        runs.apply(LOCAL_MACHINE, 2, "run.updated", detail("r-a", "failed"));
        runs.replace(LOCAL_MACHINE, 9, vec![detail("r-c", "running")]);
        assert_eq!(runs.items.keys().collect::<Vec<_>>(), ["r-a", "r-c"], "r-b may have ended unseen, so it goes");
    }

    #[test]
    fn machines_follow_the_snapshot_and_the_events() {
        let mut machines = Machines::default();
        machines.replace(4, vec![json!({"name": "box", "link": "connecting"}), json!({"name": "vps", "link": "offline"})]);
        assert!(machines.loaded);
        machines.apply(4, "machine.updated", json!({"name": "box", "link": "connected"}));
        assert_eq!(machines.items["box"]["link"], "connecting", "seq 4 is in the snapshot");
        machines.apply(5, "machine.updated", json!({"name": "box", "link": "connected"}));
        machines.apply(6, "machine.updated", json!({"name": "pi", "link": "needs_login"}));
        assert_eq!(machines.items["box"]["link"], "connected");
        assert_eq!(machines.arrivals, 2, "the snapshot's daemon, then box");
        assert_eq!(machines.list().iter().map(|m| m["name"].as_str().unwrap()).collect::<Vec<_>>(), ["box", "pi", "vps"]);
        machines.apply(7, "machine.removed", json!({"name": "vps"}));
        assert!(!machines.items.contains_key("vps"));
        machines.replace(12, vec![json!({"name": "vps", "link": "connected"})]);
        assert_eq!(machines.items.keys().collect::<Vec<_>>(), ["vps"], "a missed snapshot replaces the list");
        assert_eq!(machines.seq, 12);
    }

    #[test]
    fn ktrl_sits_beside_the_app() {
        let path = ktrl_path().unwrap();
        assert_eq!(path.parent(), std::env::current_exe().unwrap().parent());
        assert_eq!(path.file_stem().unwrap(), "ktrl");
    }

    fn session(id: &str, machine: &str, name: &str) -> Value {
        json!({"id": id, "machine": machine, "name": name, "state": "active"})
    }

    fn run(id: &str, machine: &str, status: &str) -> Value {
        json!({"run": {"id": id, "machine": machine, "status": status}, "steps": []})
    }

    fn snapshot(machine: &str, sessions: Vec<Value>, runs: Vec<Value>) -> Snapshot {
        Snapshot { machine: machine.into(), sessions: Some(sessions), runs: Some(runs), ..Snapshot::default() }
    }

    fn event(machine: &str, seq: u64, kind: &str, data: Value) -> Event {
        Event { seq, machine: machine.into(), kind: kind.into(), data }
    }

    fn ids(shared: &Shared) -> Vec<&str> {
        shared.sessions.items.keys().map(String::as_str).collect()
    }

    #[test]
    fn the_same_name_on_two_machines_stays_two_rows() {
        let mut s = Shared::new();
        s.apply_snapshot(1, snapshot("local", vec![session("s-1a2b", "local", "fix menu")], vec![]));
        s.apply_snapshot(1, snapshot("box", vec![session("box/s-1a2b", "box", "fix menu")], vec![]));
        assert_eq!(ids(&s), ["box/s-1a2b", "s-1a2b"]);
    }

    #[test]
    fn a_snapshot_of_box_replaces_only_the_rows_of_box() {
        let mut s = Shared::new();
        s.apply_snapshot(5, snapshot("local", vec![session("s-1", "local", "a")], vec![run("r-1", "local", "running")]));
        s.apply_snapshot(3, snapshot("box", vec![session("box/s-1", "box", "a"), session("box/s-2", "box", "b")], vec![run("box/r-1", "box", "running")]));
        s.apply_snapshot(9, snapshot("box", vec![session("box/s-3", "box", "c")], vec![]));
        assert_eq!(ids(&s), ["box/s-3", "s-1"]);
        assert_eq!(s.runs.items.keys().collect::<Vec<_>>(), ["r-1"], "box's running run is dropped, local's stays");
        assert_eq!(s.sessions.seqs["local"], 5, "each machine counts its own seq");
        assert_eq!(s.sessions.seqs["box"], 9);
    }

    #[test]
    fn a_machine_supports_only_what_its_surface_names_and_an_unknown_one_everything() {
        use ktrlr_proto::surface::Surface;
        let mut s = Shared::new();
        let machines = vec![
            json!({"name": "box", "link": "connected", "version": "0.1.170", "surface": "h-old"}),
            json!({"name": "new", "link": "connected", "surface": "h-unread"}),
            json!({"name": "ancient", "link": "connected"}),
        ];
        s.apply_snapshot(1, Snapshot { machines: Some(machines), ..snapshot("local", vec![], vec![]) });
        let old = Surface { ops: [("session.open".to_owned(), vec!["session".to_owned(), "terminal".to_owned()])].into(), capabilities: vec!["events".to_owned()] };
        s.surfaces.insert("h-old".to_owned(), std::sync::Arc::new(old));

        assert_eq!(s.supports("box", "session.open", None), Ok(()));
        assert_eq!(s.supports("box", "session.open", Some("resume")), Err("box runs ktrl 0.1.170: update it to use this".to_owned()));
        assert!(s.supports("box", "memory.list", None).is_err(), "an op it lacks");
        assert_eq!(s.lacks("box", |surface| !surface.has_capability("memories")), Err("box runs ktrl 0.1.170: update it to use this".to_owned()));
        for machine in ["local", "new", "ancient", "gone"] {
            assert_eq!(s.supports(machine, "session.open", Some("resume")), Ok(()), "{machine}: this computer, an unread surface, none, or not linked");
        }
    }

    #[test]
    fn a_missed_for_box_leaves_local_alone() {
        let mut s = Shared::new();
        s.apply_snapshot(5, Snapshot { tasks: Some(vec![task("t-1", "local")]), ..snapshot("local", vec![session("s-1", "local", "a")], vec![]) });
        s.apply_snapshot(2, Snapshot { tasks: Some(vec![task("box/t-1", "box")]), ..snapshot("box", vec![session("box/s-1", "box", "a")], vec![]) });
        s.apply_snapshot(40, snapshot("box", vec![], vec![]));
        assert_eq!(ids(&s), ["s-1"]);
        assert_eq!(s.tasks.items.keys().collect::<Vec<_>>(), ["t-1"], "box's snapshot without tasks empties box only");
        assert_eq!(s.tasks.seqs["local"], 5, "each machine counts its own seq");
        assert_eq!(s.tasks.seqs["box"], 40);
    }

    #[test]
    fn events_apply_to_their_machine_by_that_machines_seq() {
        let mut s = Shared::new();
        s.apply_snapshot(10, snapshot("local", vec![], vec![]));
        s.apply_snapshot(2, snapshot("box", vec![], vec![]));
        s.apply_event(event("box", 3, "session.created", session("box/s-1", "box", "a")));
        s.apply_event(event("box", 2, "session.created", session("box/s-9", "box", "old")));
        s.apply_event(event("local", 11, "session.created", session("s-1", "local", "a")));
        assert_eq!(ids(&s), ["box/s-1", "s-1"], "box's seq 3 is below local's 10 and still applies; its seq 2 is in the snapshot");
        s.apply_event(event("box", 4, "session.deleted", json!({"id": "box/s-1"})));
        assert_eq!(ids(&s), ["s-1"]);
        s.apply_event(event("box", 5, "run.created", run("box/r-1", "box", "running")));
        assert!(s.runs.items.contains_key("box/r-1"));
    }

    fn task(id: &str, machine: &str) -> Value {
        json!({"id": id, "machine": machine, "title": "a", "status": "open"})
    }

    fn task_ids(shared: &Shared) -> Vec<&str> {
        shared.tasks.items.keys().map(String::as_str).collect()
    }

    #[test]
    fn the_same_task_id_on_two_machines_stays_two_rows() {
        let mut s = Shared::new();
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("t-1a2b", "local")]), ..snapshot("local", vec![], vec![]) });
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("box/t-1a2b", "box")]), ..snapshot("box", vec![], vec![]) });
        assert_eq!(task_ids(&s), ["box/t-1a2b", "t-1a2b"]);
    }

    #[test]
    fn task_events_apply_to_their_machine_by_that_machines_seq() {
        let mut s = Shared::new();
        s.apply_snapshot(10, snapshot("local", vec![], vec![]));
        s.apply_snapshot(2, Snapshot { tasks: Some(vec![]), ..snapshot("box", vec![], vec![]) });
        s.apply_event(event("box", 3, "task.created", task("box/t-9", "box")));
        s.apply_event(event("box", 2, "task.created", task("box/t-old", "box")));
        s.apply_event(event("local", 11, "task.created", task("t-1", "local")));
        assert_eq!(task_ids(&s), ["box/t-9", "t-1"], "box's seq 3 is below local's 10 and still applies; its seq 2 is in the snapshot");
        s.apply_event(event("box", 4, "task.comment.created", json!({"id": "tc-1", "item_id": "box/t-9"})));
        assert_eq!(s.tasks.comment_revs["box/t-9"], 1);
        s.apply_event(event("box", 5, "task.deleted", json!({"id": "box/t-9"})));
        assert_eq!(task_ids(&s), ["t-1"]);
        assert!(s.tasks.comment_revs.is_empty());
    }

    #[test]
    fn machine_events_of_another_machine_are_skipped() {
        let mut s = Shared::new();
        s.apply_snapshot(1, snapshot("local", vec![], vec![]));
        s.apply_event(event("box", 3, "machine.updated", json!({"name": "far", "link": "connected"})));
        assert!(s.machines.items.is_empty());
    }

    #[test]
    fn a_missed_for_box_refreshes_only_boxs_comments() {
        let mut s = Shared::new();
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("t-1", "local")]), ..snapshot("local", vec![], vec![]) });
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("box/t-1", "box")]), ..snapshot("box", vec![], vec![]) });
        s.apply_event(event("local", 2, "task.comment.created", json!({"item_id": "t-1"})));
        s.apply_event(event("box", 2, "task.comment.created", json!({"item_id": "box/t-1"})));
        s.apply_snapshot(9, Snapshot { tasks: Some(vec![task("box/t-1", "box")]), ..snapshot("box", vec![], vec![]) });
        assert_eq!((s.tasks.comment_revs["t-1"], s.tasks.comment_revs["box/t-1"]), (1, 2));
    }

    #[test]
    fn shares_are_listed_again_when_a_machine_links_and_until_the_first_list_answers() {
        let mut s = Shared::new();
        let box_event = |seq: u64, link: &str| event("local", seq, "machine.updated", json!({"name": "box", "link": link}));
        assert!(s.shares_need_listing("machine.updated", &json!({"name": "box", "link": "offline"})), "nothing listed yet: any event retries the list");
        s.shares.replace_now(&json!({ "shares": [], "machines": [{ "name": "box", "state": "unreachable" }] }));
        assert!(s.shares.loaded);

        assert!(s.shares_need_listing("machine.updated", &json!({"name": "box", "link": "connected"})), "box links after the app started: its shares were never listed");
        s.apply_event(box_event(2, "connected"));
        assert!(!s.shares_need_listing("machine.updated", &json!({"name": "box", "link": "connected"})), "a repeat of the same link is not a new link");
        s.apply_event(box_event(3, "offline"));
        assert!(!s.shares_need_listing("machine.updated", &json!({"name": "box", "link": "offline"})), "going away needs no list");
        assert!(s.shares_need_listing("machine.updated", &json!({"name": "box", "link": "connected"})), "and coming back does");
        assert!(!s.shares_need_listing("machine.removed", &json!({"name": "box"})));
        assert!(
            s.shares_need_listing("machine.updated", &json!({"name": "new", "link": "connected", "target": "new.example"})),
            "a machine added while the app runs arrives as a connected row it never had"
        );
    }

    #[test]
    fn a_machine_that_goes_offline_keeps_its_tasks_from_the_hubs_copy_until_its_snapshot() {
        let mut s = Shared::new();
        s.apply_snapshot(1, Snapshot { machines: Some(vec![json!({"name": "box", "link": "connected"})]), tasks: Some(vec![task("t-1", "local")]), ..snapshot("local", vec![], vec![]) });
        s.apply_snapshot(4, Snapshot { tasks: Some(vec![task("box/t-1", "box")]), ..snapshot("box", vec![], vec![]) });
        assert!(s.apply_event(event("local", 2, "machine.updated", json!({"name": "box", "link": "offline"}))));
        let reply = json!({
            "tasks": [task("t-1", "local"), {"id": "box/t-2", "machine": "box", "title": "cached", "status": "open", "stale": true}],
            "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "offline", "as_of": "2026-12-05T10:00:00Z", "stale": true}],
        });
        s.apply_listed_tasks(&reply);
        assert_eq!(task_ids(&s), ["box/t-2", "t-1"], "the hub's copy replaces box's rows");
        let row = &s.tasks.items["box/t-2"];
        assert_eq!((row["stale"].clone(), row["as_of"].clone()), (json!(true), json!("2026-12-05T10:00:00Z")));
        assert_eq!(s.tasks.items["t-1"].get("stale"), None, "this machine's rows are not marked");
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("box/t-2", "box")]), ..snapshot("box", vec![], vec![]) });
        assert_eq!(s.tasks.items["box/t-2"].get("stale"), None, "the snapshot replaces the copy");
    }

    #[test]
    fn a_task_list_that_arrives_after_the_link_came_back_does_not_bring_stale_rows_back() {
        let mut s = Shared::new();
        s.machines.replace(1, vec![json!({"name": "box", "link": "connected"})]);
        s.apply_snapshot(4, Snapshot { tasks: Some(vec![task("box/t-1", "box")]), ..snapshot("box", vec![], vec![]) });
        s.apply_listed_tasks(&json!({"tasks": [{"id": "box/t-2", "machine": "box", "stale": true}], "machines": [{"name": "box", "state": "offline", "stale": true}]}));
        assert_eq!(task_ids(&s), ["box/t-1"]);
    }

    #[test]
    fn removing_a_machine_drops_its_tasks_and_a_restarted_stream_drops_every_remote_task() {
        let mut s = Shared::new();
        s.machines.replace(1, vec![json!({"name": "box", "link": "connected"})]);
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("t-1", "local")]), ..snapshot("local", vec![], vec![]) });
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("box/t-1", "box")]), ..snapshot("box", vec![], vec![]) });
        s.apply_event(event("box", 2, "task.comment.created", json!({"item_id": "box/t-1"})));
        s.tasks.forget_remote();
        assert_eq!(task_ids(&s), ["t-1"]);
        assert!(s.tasks.comment_revs.is_empty() && !s.tasks.seqs.contains_key("box"));
        s.apply_snapshot(1, Snapshot { tasks: Some(vec![task("box/t-1", "box")]), ..snapshot("box", vec![], vec![]) });
        s.apply_event(event("local", 2, "machine.removed", json!({"name": "box"})));
        assert_eq!(task_ids(&s), ["t-1"]);
    }

    #[test]
    fn a_machine_that_goes_offline_is_listed_from_the_hubs_copy_until_its_snapshot() {
        let mut s = Shared::new();
        s.apply_snapshot(1, Snapshot { machines: Some(vec![json!({"name": "box", "link": "connected"})]), ..snapshot("local", vec![session("s-1", "local", "a")], vec![]) });
        s.apply_snapshot(4, snapshot("box", vec![session("box/s-1", "box", "a")], vec![]));
        assert!(s.apply_event(event("local", 2, "machine.updated", json!({"name": "box", "link": "offline"}))), "the link left connected");
        let reply = json!({
            "sessions": [session("s-1", "local", "a"), {"id": "box/s-1", "machine": "box", "name": "a", "state": "active", "stale": true}],
            "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "offline", "as_of": "2026-12-05T10:00:00Z", "stale": true}],
        });
        s.apply_listed(&reply);
        let row = &s.sessions.items["box/s-1"];
        assert_eq!((row["stale"].clone(), row["as_of"].clone()), (json!(true), json!("2026-12-05T10:00:00Z")));
        assert_eq!(s.sessions.items["s-1"].get("stale"), None, "this machine's rows are not marked");
        s.apply_snapshot(1, snapshot("box", vec![session("box/s-1", "box", "a")], vec![]));
        assert_eq!(s.sessions.items["box/s-1"].get("stale"), None, "the snapshot replaces the copy");
    }

    #[test]
    fn a_list_that_arrives_after_the_link_came_back_does_not_bring_stale_rows_back() {
        let mut s = Shared::new();
        s.machines.replace(1, vec![json!({"name": "box", "link": "connected"})]);
        s.apply_snapshot(4, snapshot("box", vec![session("box/s-1", "box", "live")], vec![]));
        s.apply_listed(&json!({"sessions": [{"id": "box/s-2", "machine": "box", "name": "old", "state": "active", "stale": true}], "machines": [{"name": "box", "state": "offline", "stale": true}]}));
        assert_eq!(ids(&s), ["box/s-1"]);
    }

    #[test]
    fn removing_a_machine_drops_its_rows_and_a_restarted_stream_drops_every_remote_row() {
        let mut s = Shared::new();
        s.apply_snapshot(1, snapshot("local", vec![session("s-1", "local", "a")], vec![]));
        s.machines.replace(1, vec![json!({"name": "box", "link": "connected"})]);
        s.apply_snapshot(1, snapshot("box", vec![session("box/s-1", "box", "a")], vec![run("box/r-1", "box", "failed")]));
        s.sessions.forget_remote();
        s.runs.forget_remote();
        assert_eq!(ids(&s), ["s-1"]);
        assert!(s.runs.items.is_empty());
        s.apply_snapshot(1, snapshot("box", vec![session("box/s-1", "box", "a")], vec![]));
        s.apply_event(event("local", 2, "machine.removed", json!({"name": "box"})));
        assert_eq!(ids(&s), ["s-1"]);
    }

    #[test]
    fn a_machine_that_leaves_sends_the_merged_lists_to_read_again() {
        let counts = |s: &Shared| [s.inbox_changes, s.memory_changes, s.plugin_changes, s.machines_left];
        let mut s = Shared::new();
        s.machines.replace(1, vec![json!({ "name": "box", "link": "connected" })]);
        let linked = counts(&s);
        s.apply_event(event("local", 2, "machine.updated", json!({ "name": "box", "link": "offline" })));
        let offline = counts(&s);
        assert_eq!(offline, linked.map(|n| n + 1), "inbox, memories, plugins and Drive's projects read again when the link drops");
        s.apply_event(event("local", 3, "machine.updated", json!({ "name": "box", "link": "offline" })));
        s.apply_event(event("local", 4, "machine.updated", json!({ "name": "box", "link": "connecting" })));
        s.apply_event(event("local", 5, "machine.updated", json!({ "name": "box", "link": "offline" })));
        assert_eq!(counts(&s), offline, "a link that retries reads nothing again");
        s.apply_event(event("local", 6, "machine.removed", json!({ "name": "box" })));
        assert_eq!(counts(&s), offline.map(|n| n + 1), "a removed machine's rows leave the lists");
        assert_eq!(s.gaps_of("box"), 0, "the views open on that machine do not read from it");
    }

    #[test]
    fn a_view_reads_again_when_its_counter_moved_or_its_last_read_failed() {
        let mut seen = 3;
        assert!(!read_again(&mut seen, 3, false), "nothing moved, nothing failed");
        assert!(read_again(&mut seen, 3, true), "a failed read tries again on any news");
        assert!(read_again(&mut seen, 4, false));
        assert_eq!(seen, 4, "the view caught up");
        assert!(!read_again(&mut seen, 4, false));
    }
}
