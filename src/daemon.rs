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

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use ktrlr_client::{Client, Launcher, Notice};
use ktrlr_proto::{ErrorKind, Paths, RpcError, Topic};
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

/// The tasks the daemon streams, kept current from its events.
#[derive(Debug, Default)]
pub struct Tasks {
    /// False until the first snapshot arrives.
    pub loaded: bool,
    pub seq: u64,
    pub items: BTreeMap<String, Value>,
    /// Bumped for a task on each of its comment events, so an open detail
    /// view knows to fetch its comments again.
    pub comment_revs: HashMap<String, u64>,
}

impl Tasks {
    fn replace(&mut self, seq: u64, items: Vec<Value>) {
        self.loaded = true;
        self.seq = seq;
        self.items = items.into_iter().filter_map(|item| Some((item["id"].as_str()?.to_owned(), item))).collect();
        // Comments may have changed while events were lost.
        for rev in self.comment_revs.values_mut() {
            *rev += 1;
        }
    }

    /// Applies one event. Events at or below the current seq are already in
    /// the state (a `missed` snapshot covers them) and are dropped.
    fn apply(&mut self, seq: u64, kind: &str, data: Value) {
        if seq <= self.seq {
            return;
        }
        self.seq = seq;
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
}

/// The daemon's coding sessions that hold their name, as its `sessions` topic sends them.
#[derive(Debug, Default)]
pub struct Sessions {
    pub loaded: bool,
    pub seq: u64,
    /// By id: the sessions that hold their name (active, stopped, creating, failed).
    /// A session leaves when it is recycled, corrupted or deleted.
    pub items: BTreeMap<String, Value>,
    /// Sessions seen going from creating to failed, until `take_failed_creates` hands them out. Only events count: a snapshot that already holds a failure is not news.
    failed_creates: Vec<String>,
}

impl Sessions {
    fn replace(&mut self, seq: u64, items: Vec<Value>) {
        self.loaded = true;
        self.seq = seq;
        self.items = items.into_iter().filter_map(|item| Some((item["id"].as_str()?.to_owned(), item))).collect();
    }

    fn apply(&mut self, seq: u64, data: Value) {
        if seq <= self.seq {
            return;
        }
        self.seq = seq;
        let Some(id) = data["id"].as_str().map(str::to_owned) else { return };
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
}

/// The other machines the daemon links to, as its `machines` topic sends them: each as `machine.list` has it, keyed by name. `local` is not in it.
#[derive(Debug, Default)]
pub struct Machines {
    pub loaded: bool,
    pub seq: u64,
    pub items: BTreeMap<String, Value>,
}

impl Machines {
    fn replace(&mut self, seq: u64, items: Vec<Value>) {
        self.loaded = true;
        self.seq = seq;
        self.items = items.into_iter().filter_map(|item| Some((item["name"].as_str()?.to_owned(), item))).collect();
    }

    fn apply(&mut self, seq: u64, kind: &str, data: Value) {
        if seq <= self.seq {
            return;
        }
        self.seq = seq;
        match kind {
            "machine.updated" => {
                if let Some(name) = data["name"].as_str() {
                    self.items.insert(name.to_owned(), data);
                }
            }
            "machine.removed" => {
                if let Some(name) = data["name"].as_str() {
                    self.items.remove(name);
                }
            }
            _ => {}
        }
    }

    /// Every machine by name, as mods read it.
    pub fn list(&self) -> Vec<Value> {
        self.items.values().cloned().collect()
    }
}

/// The daemon's agent pins, as its `pins` topic sends them: the whole list at the snapshot and again with every change.
#[derive(Clone, Debug, Default)]
pub struct Pins {
    pub loaded: bool,
    pub seq: u64,
    /// `(machine, terminal address on that machine)` of every pin.
    keys: std::collections::BTreeSet<(String, String)>,
}

impl Pins {
    fn replace(&mut self, seq: u64, pins: &[Value]) {
        self.loaded = true;
        self.seq = seq;
        self.keys = pins.iter().filter_map(|p| Some((p["machine"].as_str()?.to_owned(), p["terminal"].as_str()?.to_owned()))).collect();
    }

    fn apply(&mut self, seq: u64, data: &Value) {
        if seq <= self.seq {
            return;
        }
        let pins = data["pins"].as_array().map(Vec::as_slice).unwrap_or_default();
        self.replace(seq, pins);
    }

    /// Whether the terminal at `address` (`t7`, or `box/t7` on another machine) is pinned.
    pub fn is_pinned(&self, address: &str) -> bool {
        let (machine, terminal) = pin_key(address);
        self.keys.contains(&(machine.to_owned(), terminal.to_owned()))
    }
}

/// The machine and the address on it that a pin names for a core address: `box/t7` is `("box", "t7")`, `t7` is `("local", "t7")`.
pub fn pin_key(address: &str) -> (&str, &str) {
    address.split_once('/').unwrap_or((LOCAL_MACHINE, address))
}

/// The daemon's runs that matter to the window, as its `runs` topic sends them:
/// the active ones at the snapshot, then every run an event names. A run is
/// `{run, steps}` as `run.show` answers, and carries its machine.
#[derive(Debug, Default)]
pub struct Runs {
    pub loaded: bool,
    pub seq: u64,
    pub items: BTreeMap<String, Value>,
    /// Log lines by run, then by line id: events and `run.logs` catch-ups merge here, so a line that arrives twice is held once.
    pub lines: HashMap<String, BTreeMap<i64, Value>>,
}

/// Finished runs held at most: older ones go with their lines.
const KEPT_RUNS: usize = 200;
/// Lines held per run: the newest.
const KEPT_LINES: usize = 20_000;

impl Runs {
    fn replace(&mut self, seq: u64, items: Vec<Value>) {
        self.loaded = true;
        self.seq = seq;
        // A run that ended while the stream was away is not in the snapshot: keep what ended, drop what may be stale.
        let ended: Vec<(String, Value)> = std::mem::take(&mut self.items).into_iter().filter(|(_, d)| is_final(&d["run"]["status"])).collect();
        self.items = ended.into_iter().chain(items.into_iter().filter_map(|item| Some((item["run"]["id"].as_str()?.to_owned(), item)))).collect();
        self.prune();
    }

    fn apply(&mut self, seq: u64, kind: &str, data: Value) {
        match kind {
            // Lines carry their own ids, so the snapshot's seq does not decide them.
            "run.log" => {
                if let (Some(run), Some(lines)) = (data["run_id"].as_str(), data["lines"].as_array()) {
                    self.merge_lines(run, lines.clone());
                }
            }
            "run.created" | "run.updated" if seq > self.seq => {
                self.seq = seq;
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
        while held.len() > KEPT_LINES {
            held.pop_first();
        }
    }

    fn prune(&mut self) {
        let mut ended: Vec<(String, String)> = self.items.iter().filter(|(_, d)| is_final(&d["run"]["status"])).map(|(id, d)| (d["run"]["created_at"].as_str().unwrap_or_default().to_owned(), id.clone())).collect();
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
        self.lines.get(id).map(|l| l.values().cloned().collect()).unwrap_or_default()
    }

    /// The last line id held, to ask `run.logs` for what follows.
    pub fn last_line(&self, id: &str) -> Option<i64> {
        self.lines.get(id).and_then(|l| l.keys().next_back().copied())
    }
}

fn is_final(status: &Value) -> bool {
    matches!(status.as_str(), Some("succeeded" | "failed" | "cancelled"))
}

struct Shared {
    status: Status,
    tasks: Tasks,
    sessions: Sessions,
    runs: Runs,
    machines: Machines,
    pins: Pins,
    watchers: Vec<async_channel::Sender<()>>,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(|| Mutex::new(Shared { status: Status { state: "starting", ..Status::default() }, tasks: Tasks::default(), sessions: Sessions::default(), runs: Runs::default(), machines: Machines::default(), pins: Pins::default(), watchers: Vec::new() }));

/// The connection `call` uses; none until the first call.
static CALLS: Mutex<Option<Client>> = Mutex::new(None);

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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

/// Reads the session and run state together, under one lock.
pub fn with_sessions_and_runs<T>(f: impl FnOnce(&Sessions, &Runs) -> T) -> T {
    let shared = shared();
    f(&shared.sessions, &shared.runs)
}

/// Reads the machine state under the lock.
pub fn with_machines<T>(f: impl FnOnce(&Machines) -> T) -> T {
    f(&shared().machines)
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

/// Reads the run state under the lock.
pub fn with_runs<T>(f: impl FnOnce(&Runs) -> T) -> T {
    f(&shared().runs)
}

/// Changes the run state and wakes the watchers: what a run view does with a `run.show` or `run.logs` answer.
pub fn update_runs(f: impl FnOnce(&mut Runs)) {
    change(|s| f(&mut s.runs));
}

/// Runs as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_runs_for_test(items: Vec<Value>) {
    change(|s| s.runs.replace(1, items));
}

/// One run event, for window tests.
#[cfg(test)]
pub fn apply_run_event_for_test(seq: u64, kind: &str, data: Value) {
    change(|s| s.runs.apply(seq, kind, data));
}

/// One session event, for window tests.
#[cfg(test)]
pub fn apply_session_event_for_test(seq: u64, data: Value) {
    change(|s| s.sessions.apply(seq, data));
}

/// Machines as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_machines_for_test(items: Vec<Value>) {
    change(|s| s.machines.replace(1, items));
}

/// One machine event, for window tests.
#[cfg(test)]
pub fn apply_machine_event_for_test(seq: u64, kind: &str, data: Value) {
    change(|s| s.machines.apply(seq, kind, data));
}

/// Sessions as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_sessions_for_test(items: Vec<Value>) {
    change(|s| s.sessions.replace(1, items));
}

/// Tasks as a running daemon would send them, for window tests.
#[cfg(test)]
pub fn set_tasks_for_test(items: Vec<Value>) {
    change(|s| {
        s.tasks.loaded = true;
        s.tasks.items = items.into_iter().filter_map(|i| Some((i["id"].as_str()?.to_owned(), i))).collect();
    });
}

/// Fires (coalesced) after the status, the tasks or the sessions change.
pub fn watch() -> async_channel::Receiver<()> {
    let (tx, rx) = async_channel::bounded(1);
    shared().watchers.push(tx);
    rx
}

fn client_name() -> String {
    format!("ktrlr {}", env!("CARGO_PKG_VERSION"))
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
    if cfg!(windows) {
        change(|s| s.status = Status { state: "off", error: Some("the ktrl daemon does not run on Windows yet".into()), ..Status::default() });
        return;
    }
    if let Err(e) = std::thread::Builder::new().name("ktrl-daemon".into()).spawn(supervise) {
        change(|s| s.status = failed(&RpcError::new(ErrorKind::Internal, format!("cannot start the daemon thread: {e}"))));
    }
}

fn failed(e: &RpcError) -> Status {
    Status { state: "failed", error: Some(e.message.clone()), hint: Some(e.data.hint.clone()).filter(|h| !h.is_empty()), ..Status::default() }
}

fn supervise() {
    let paths = Paths::from_env();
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
    let (client, connected) = ktrlr_client::connect(paths, launcher, &client_name(), None)?;
    if let Some(old) = &connected.replaced {
        tracing::info!("replaced ktrl daemon {old} with {}", connected.version);
    }
    let (reply, mut events) = client.subscribe(vec![Topic::Tasks, Topic::Sessions, Topic::Runs, Topic::Machines, Topic::Pins])?;
    change(|s| {
        s.status = Status { state: "connected", version: Some(connected.version.clone()), newer: connected.newer(), replaced: connected.replaced.clone(), error: None, hint: None };
        s.tasks.replace(reply.seq, reply.snapshot.tasks.unwrap_or_default());
        s.sessions.replace(reply.seq, reply.snapshot.sessions.unwrap_or_default());
        s.runs.replace(reply.seq, reply.snapshot.runs.unwrap_or_default());
        s.machines.replace(reply.seq, reply.snapshot.machines.unwrap_or_default());
        s.pins.replace(reply.seq, &reply.snapshot.pins.unwrap_or_default());
    });
    loop {
        match events.next() {
            // Other machines' sessions and runs reach the hub's stream since remote machines slice 2a. Until the
            // app keys its stores by machine (slice 2b, hc-td959r9h), they would land as local records: skip them.
            Ok(Notice::Event(event)) if event.machine != LOCAL_MACHINE => {}
            Ok(Notice::Missed(missed)) if missed.snapshot.machine != LOCAL_MACHINE => {}
            Ok(Notice::Event(event)) if event.kind.starts_with("session.") => change(|s| s.sessions.apply(event.seq, event.data)),
            Ok(Notice::Event(event)) if event.kind.starts_with("machine.") => change(|s| s.machines.apply(event.seq, &event.kind, event.data)),
            Ok(Notice::Event(event)) if event.kind == "pins" => change(|s| s.pins.apply(event.seq, &event.data)),
            Ok(Notice::Event(event)) if event.kind.starts_with("run.") => change(|s| s.runs.apply(event.seq, &event.kind, event.data)),
            Ok(Notice::Event(event)) => change(|s| s.tasks.apply(event.seq, &event.kind, event.data)),
            Ok(Notice::Missed(missed)) => change(|s| {
                s.tasks.replace(missed.seq, missed.snapshot.tasks.unwrap_or_default());
                s.sessions.replace(missed.seq, missed.snapshot.sessions.unwrap_or_default());
                s.runs.replace(missed.seq, missed.snapshot.runs.unwrap_or_default());
                s.machines.replace(missed.seq, missed.snapshot.machines.unwrap_or_default());
                s.pins.replace(missed.seq, &missed.snapshot.pins.unwrap_or_default());
            }),
            Ok(Notice::Heartbeat) => {}
            Err(e) => {
                tracing::info!("ktrl daemon stream ended: {}", e.message);
                change(|s| s.status.state = "starting");
                return Ok(());
            }
        }
    }
}

const LOCAL_MACHINE: &str = "local";

/// Calls one daemon method, blocking. Run it off the UI thread.
pub fn call(method: &str, params: Value) -> Result<Value, RpcError> {
    let mut slot = CALLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // A kept connection may have died with its daemon: one fresh try.
    for attempt in 0..2 {
        if slot.is_none() {
            *slot = Some(ktrlr_client::connect_existing(&Paths::from_env(), &client_name())?);
        }
        match slot.as_mut().expect("connected above").call(method, params.clone()) {
            Err(e) if e.kind() == ErrorKind::Unavailable && attempt == 0 => *slot = None,
            result => return result,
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
    fn events_after_the_snapshot_apply_and_older_ones_drop() {
        let mut tasks = Tasks::default();
        tasks.replace(4, vec![json!({"id": "t-1", "title": "a"})]);
        tasks.apply(4, "task.created", json!({"id": "t-0"}));
        assert!(!tasks.items.contains_key("t-0"), "seq 4 is in the snapshot");
        tasks.apply(5, "task.updated", json!({"id": "t-1", "title": "b"}));
        tasks.apply(6, "task.created", json!({"id": "t-2"}));
        tasks.apply(7, "task.comment.created", json!({"id": "tc-1", "item_id": "t-2"}));
        assert_eq!(tasks.items["t-1"]["title"], "b");
        assert!(tasks.items.contains_key("t-2"));
        assert_eq!(tasks.comment_revs["t-2"], 1);
        assert_eq!(tasks.seq, 7);
        tasks.apply(8, "task.deleted", json!({"id": "t-2"}));
        assert!(!tasks.items.contains_key("t-2") && !tasks.comment_revs.contains_key("t-2"), "a deleted task leaves the list");
    }

    #[test]
    fn pins_follow_the_daemon_by_machine_and_address() {
        let mut pins = Pins::default();
        pins.replace(3, &[json!({"machine": "local", "terminal": "t1", "pinned_at": "x"}), json!({"machine": "box", "terminal": "t7", "pinned_at": "x"})]);
        assert!(pins.is_pinned("t1") && pins.is_pinned("box/t7"));
        assert!(!pins.is_pinned("box/t1") && !pins.is_pinned("t7"), "the same address on another machine is another terminal");
        pins.apply(3, &json!({"pins": []}));
        assert!(pins.is_pinned("t1"), "seq 3 is in the snapshot");
        pins.apply(4, &json!({"pins": [{"machine": "box", "terminal": "t7", "pinned_at": "x"}]}));
        assert!(!pins.is_pinned("t1") && pins.is_pinned("box/t7"), "an event carries the whole list");
        assert_eq!((pin_key("t1"), pin_key("box/t7")), (("local", "t1"), ("box", "t7")));
    }

    #[test]
    fn a_missed_snapshot_replaces_everything_and_refreshes_comments() {
        let mut tasks = Tasks::default();
        tasks.replace(1, vec![json!({"id": "t-1"})]);
        tasks.apply(2, "task.comment.created", json!({"item_id": "t-1"}));
        tasks.replace(9, vec![json!({"id": "t-3"})]);
        assert_eq!(tasks.items.keys().collect::<Vec<_>>(), ["t-3"]);
        assert_eq!(tasks.comment_revs["t-1"], 2);
        tasks.apply(9, "task.created", json!({"id": "t-4"}));
        assert!(!tasks.items.contains_key("t-4"));
    }

    #[test]
    fn sessions_follow_events_and_leave_when_no_longer_active() {
        let mut sessions = Sessions::default();
        sessions.replace(3, vec![json!({"id": "s-1", "state": "active"})]);
        sessions.apply(3, json!({"id": "s-0", "state": "active"}));
        assert!(!sessions.items.contains_key("s-0"), "seq 3 is in the snapshot");
        sessions.apply(4, json!({"id": "s-2", "state": "active", "name": "b"}));
        sessions.apply(5, json!({"id": "s-1", "state": "recycled"}));
        assert_eq!(sessions.items.keys().collect::<Vec<_>>(), ["s-2"]);
        assert_eq!(sessions.items["s-2"]["name"], "b");
        sessions.apply(6, json!({"id": "s-2", "state": "stopped", "name": "b"}));
        assert_eq!(sessions.items["s-2"]["state"], "stopped", "a stopped session stays in the tree");
        sessions.apply(7, json!({"id": "s-2"}));
        assert!(sessions.items.is_empty(), "session.deleted carries only the id");
        sessions.apply(8, json!({"id": "s-3", "state": "creating"}));
        sessions.apply(9, json!({"id": "s-4", "state": "failed"}));
        assert!(sessions.failed_creates.is_empty(), "a session first seen failed is not a create that failed");
        sessions.apply(10, json!({"id": "s-3", "state": "failed"}));
        assert_eq!(std::mem::take(&mut sessions.failed_creates), ["s-3"]);
        assert_eq!(sessions.items.keys().collect::<Vec<_>>(), ["s-3", "s-4"], "creating and failed sessions hold their names too");
    }

    #[test]
    fn runs_follow_events_and_hold_each_log_line_once() {
        let mut runs = Runs::default();
        let detail = |status: &str, step: &str| json!({"run": {"id": "r-1", "status": status, "created_at": "2026-12-05T00:00:00Z"}, "steps": [{"idx": 0, "title": step, "status": "running"}]});
        runs.replace(5, vec![detail("running", "Clone")]);
        assert_eq!(runs.current_step("r-1").as_deref(), Some("Clone"));
        runs.apply(5, "run.updated", detail("running", "Add worktree"));
        assert_eq!(runs.current_step("r-1").as_deref(), Some("Clone"), "seq 5 is in the snapshot");
        runs.apply(6, "run.updated", detail("running", "Add worktree"));
        assert_eq!(runs.current_step("r-1").as_deref(), Some("Add worktree"));

        let line = |id: i64| json!({"id": id, "text": format!("l{id}")});
        runs.apply(7, "run.log", json!({"run_id": "r-1", "lines": [line(3), line(4)]}));
        runs.merge_lines("r-1", vec![line(1), line(2), line(3)]);
        runs.apply(7, "run.log", json!({"run_id": "r-1", "lines": [line(4), line(5)]}));
        let ids: Vec<i64> = runs.lines_of("r-1").iter().map(|l| l["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, [1, 2, 3, 4, 5], "a catch-up and the events overlap without doubling or reordering");
        assert_eq!(runs.last_line("r-1"), Some(5));
    }

    #[test]
    fn a_missed_snapshot_keeps_the_runs_that_ended_and_drops_the_stale_ones() {
        let mut runs = Runs::default();
        let detail = |id: &str, status: &str| json!({"run": {"id": id, "status": status}, "steps": []});
        runs.replace(1, vec![detail("r-a", "running"), detail("r-b", "running")]);
        runs.apply(2, "run.updated", detail("r-a", "failed"));
        runs.replace(9, vec![detail("r-c", "running")]);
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
}
