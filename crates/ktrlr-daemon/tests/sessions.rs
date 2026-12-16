//! Sessions and terminal ops over the socket, with a fake core behind them.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_client::types::{KeysResult, Labels, ReadResult, RunSpec, SendOptions, SendResult, Status, Terminal};
use core_client::watch::{Change, Event, EventKind};
use jiff::ZonedDateTime;
use ktrlr_daemon::{ChangeStream, Daemon, DaemonOptions, HcOutput, MachineCatalog, ReleaseSource, Terminals};
use ktrlr_proto::{ErrorKind, Paths, RpcError};
use serde_json::{Value, json};

mod common;
use common::{Conn, TIMEOUT};
use test_support::wait_for as wait_until;

#[derive(Default)]
struct Core {
    next: u32,
    terminals: BTreeMap<String, Terminal>,
    env: BTreeMap<String, Labels>,
    sent: Vec<(String, String)>,
    /// The `if` of each send, as core got it.
    sent_if: Vec<Option<String>>,
    keys: Vec<(String, Vec<String>)>,
    screens: BTreeMap<String, String>,
    /// Every `label` call, also one for an address the fake does not have.
    label_writes: Vec<(String, Labels)>,
    /// Each killed terminal with its labels at the kill: what core's finished record keeps.
    killed: Vec<(String, Labels)>,
    /// The sessions a kill left with no live terminal. A watcher that looks at that moment stops an active one.
    emptied: Vec<String>,
    /// Starting a terminal of this name fails.
    refuse_run: Option<String>,
}

/// What the fake does with a `setup` terminal when it starts one.
#[derive(Clone, Copy, Default)]
enum Setup {
    /// The commands end with exit code 0 at once.
    #[default]
    Pass,
    /// Command `command` (1-based) fails with `code`, and the terminal prints what the real script prints.
    Fail { command: usize, code: i32 },
    /// The commands run until the test ends the terminal.
    Hold,
}

/// Every watcher of the fake gets each change the test sends, and the ones sent before it started.
#[derive(Default)]
struct Feed {
    history: Vec<Vec<Change>>,
    watchers: Vec<Sender<Vec<Change>>>,
}

/// A core in memory. `watch` hands out a stream that the test feeds.
struct Fake {
    core: Mutex<Core>,
    feed: Arc<Mutex<Feed>>,
    /// While set, starting a terminal waits: a session create stays in its last step.
    hold: AtomicBool,
    setup: Mutex<Setup>,
    /// Where the fake reports a label write back to the watch, as core does.
    echo: Mutex<Sender<Vec<Change>>>,
    /// The daemon job (`DaemonOptions::before_job`) that panics while set: a poll's `<workflow>/<node>` or a schedule's `<workspace>/<schedule>`.
    panic_on: Mutex<Option<String>>,
}

struct Stream(Receiver<Vec<Change>>);

impl ChangeStream for Stream {
    fn next(&mut self) -> Vec<Change> {
        self.0.recv().unwrap_or_else(|_| vec![Change::Closed])
    }
}

impl Fake {
    fn new() -> (Arc<Fake>, Sender<Vec<Change>>) {
        let (tx, rx) = channel::<Vec<Change>>();
        let feed = Arc::new(Mutex::new(Feed::default()));
        let fan = Arc::clone(&feed);
        std::thread::spawn(move || {
            while let Ok(changes) = rx.recv() {
                let mut feed = fan.lock().unwrap();
                feed.watchers.retain(|w| w.send(changes.clone()).is_ok());
                feed.history.push(changes);
            }
        });
        (Arc::new(Fake { core: Mutex::default(), feed, hold: AtomicBool::new(false), setup: Mutex::default(), echo: Mutex::new(tx.clone()), panic_on: Mutex::default() }), tx)
    }

    fn terminals(&self) -> Vec<Terminal> {
        self.core.lock().unwrap().terminals.values().cloned().collect()
    }

    /// Waits for a terminal with this name, as a held setup terminal appears while its create waits.
    fn terminal_named(&self, name: &str) -> Terminal {
        test_support::wait_for_some(&format!("terminal {name}"), || self.terminals().into_iter().find(|t| t.labels.get("ktrlr.terminal").is_some_and(|n| n == name)))
    }

    /// Ends a held terminal's program with `code`.
    fn exit(&self, address: &str, code: i32) {
        let mut core = self.core.lock().unwrap();
        let t = core.terminals.get_mut(address).unwrap();
        (t.state, t.exit_code) = ("finished".into(), Some(code));
    }
}

fn missing(terminal: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no terminal {terminal}"))
}

impl Terminals for Fake {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError> {
        while self.hold.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut core = self.core.lock().unwrap();
        if core.refuse_run.is_some() && core.refuse_run.as_ref() == spec.labels.get("ktrlr.terminal") {
            return Err(RpcError::new(ErrorKind::Unavailable, "core cannot start the terminal"));
        }
        core.next += 1;
        let address = format!("t{}", core.next);
        let mut terminal =
            Terminal { address: address.clone(), state: "live".into(), cwd: spec.cwd.clone().unwrap_or_default(), argv: spec.argv.clone(), labels: spec.labels.clone(), ..Terminal::default() };
        if spec.labels.get("ktrlr.terminal").is_some_and(|name| name == "setup") {
            match *self.setup.lock().unwrap() {
                Setup::Pass => (terminal.state, terminal.exit_code) = ("finished".into(), Some(0)),
                Setup::Fail { command, code } => {
                    (terminal.state, terminal.exit_code) = ("finished".into(), Some(code));
                    core.screens.insert(address.clone(), format!("$ first\nktrlr-setup: command {command} failed with exit code {code}\n"));
                }
                Setup::Hold => {}
            }
        }
        core.terminals.insert(address.clone(), terminal);
        core.env.insert(address.clone(), spec.env.clone());
        Ok(address)
    }

    fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>, RpcError> {
        let core = self.core.lock().unwrap();
        Ok(core.terminals.values().filter(|t| (all || t.state == "live") && labels.iter().all(|(k, v)| t.labels.get(k) == Some(v))).cloned().collect())
    }

    fn read(&self, terminal: &str, lines: usize) -> Result<ReadResult, RpcError> {
        let core = self.core.lock().unwrap();
        let t = core.terminals.get(terminal).ok_or_else(|| missing(terminal))?;
        let text = core.screens.get(terminal).cloned().unwrap_or_else(|| format!("{} says hi ({lines})", t.labels.get("ktrlr.terminal").unwrap_or(&t.address)));
        Ok(ReadResult { text, complete: true, how: "screen".into(), why: None })
    }

    fn send(&self, terminal: &str, text: &str, options: &SendOptions) -> Result<SendResult, RpcError> {
        let mut core = self.core.lock().unwrap();
        core.terminals.get(terminal).ok_or_else(|| missing(terminal))?;
        core.sent.push((terminal.into(), text.into()));
        core.sent_if.push(options.only_if.clone());
        Ok(SendResult { turn: 1, status: Some("working".into()), started: Some(true), wait: None })
    }

    fn keys(&self, terminal: &str, keys: &[&str]) -> Result<KeysResult, RpcError> {
        let mut core = self.core.lock().unwrap();
        core.keys.push((terminal.into(), keys.iter().map(|k| k.to_string()).collect()));
        Ok(KeysResult { turn: 1, status: None })
    }

    fn kill(&self, terminal: &str) -> Result<(), RpcError> {
        let mut core = self.core.lock().unwrap();
        let ended = core.terminals.remove(terminal).ok_or_else(|| missing(terminal))?;
        if let Some(session) = ended.labels.get("ktrlr.session")
            && !core.terminals.values().any(|t| t.is_live() && t.labels.get("ktrlr.session") == Some(session))
        {
            core.emptied.push(session.clone());
        }
        core.killed.push((terminal.to_owned(), ended.labels));
        Ok(())
    }

    fn label(&self, terminal: &str, labels: &Labels) -> Result<(), RpcError> {
        let mut core = self.core.lock().unwrap();
        core.label_writes.push((terminal.to_owned(), labels.clone()));
        let t = core.terminals.get_mut(terminal).ok_or_else(|| missing(terminal))?;
        for (key, value) in labels {
            if value.is_empty() {
                t.labels.remove(key);
            } else {
                t.labels.insert(key.clone(), value.clone());
            }
        }
        if labels.keys().any(|key| key.starts_with("herdr.") || key == "ktrlr.seen") {
            let record = t.clone();
            let event = Event { seq: 0, terminal: terminal.to_owned(), kind: EventKind::Labels { labels: record.labels.clone(), record: Some(record) } };
            self.echo.lock().unwrap().send(vec![Change::Event(event)]).ok();
        }
        Ok(())
    }

    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError> {
        let (tx, rx) = channel();
        let mut feed = self.feed.lock().unwrap();
        for changes in &feed.history {
            tx.send(changes.clone()).ok();
        }
        feed.watchers.push(tx);
        Ok(Box::new(Stream(rx)))
    }
}

/// A time in UTC, which the scheduler tests read cron expressions in.
fn at(stamp: &str) -> ZonedDateTime {
    format!("{stamp}+00:00[UTC]").parse().unwrap()
}

struct Harness {
    dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
    fake: Arc<Fake>,
    changes: Sender<Vec<Change>>,
    /// The time the daemon's scheduler reads. It rests at `at("2026-12-05T08:59:30")`; tests that tick pass their own times.
    clock: Arc<Mutex<ZonedDateTime>>,
    built_in_plugin: bool,
    catalog: Option<Arc<dyn MachineCatalog>>,
}

/// An `hc` that records its arguments and answers `answer` for everything but the machine list.
struct FakeHc {
    calls: Mutex<Vec<Vec<String>>>,
    answer: Mutex<(i32, String, String)>,
}

impl MachineCatalog for FakeHc {
    fn hc(&self, args: &[&str], _input: Option<&[u8]>, _timeout: Duration) -> std::io::Result<HcOutput> {
        if args.first() == Some(&"machine") {
            return Ok(HcOutput { code: 0, stdout: r#"{"machines":[]}"#.into(), stderr: String::new() });
        }
        self.calls.lock().unwrap().push(args.iter().map(|a| (*a).to_owned()).collect());
        let (code, stdout, stderr) = self.answer.lock().unwrap().clone();
        Ok(HcOutput { code, stdout, stderr })
    }
}

impl Harness {
    fn start() -> Self {
        Self::start_seeded(|_, _| {})
    }

    /// Starts a daemon after `prepare` has written session records, as an earlier daemon would have left them.
    fn start_seeded(prepare: impl FnOnce(&Paths, &mut sessions::SessionStore)) -> Self {
        Self::start_with(prepare, Vec::new())
    }

    /// Starts a daemon whose core already runs `terminals`.
    fn start_with(prepare: impl FnOnce(&Paths, &mut sessions::SessionStore), terminals: Vec<Terminal>) -> Self {
        Self::start_full(prepare, terminals, false, None)
    }

    /// Starts a daemon that runs `hc` through `catalog`.
    fn start_with_hc(catalog: Arc<dyn MachineCatalog>) -> Self {
        Self::start_full(|_, _| {}, Vec::new(), false, Some(catalog))
    }

    /// Starts a daemon whose watchers take no OS file events, so a change reaches them only through their once-a-second look.
    fn start_without_file_events() -> Self {
        Self::start_seeded(|paths, _| std::fs::write(paths.data_home.join("no-file-events"), "").unwrap())
    }

    /// Starts a daemon that seeds the Ktrlr workspace, as a real one does.
    fn start_with_built_in_plugin() -> Self {
        Self::start_full(|_, _| {}, Vec::new(), true, None)
    }

    fn start_full(prepare: impl FnOnce(&Paths, &mut sessions::SessionStore), terminals: Vec<Terminal>, built_in_plugin: bool, catalog: Option<Arc<dyn MachineCatalog>>) -> Self {
        let dir = common::socket_tempdir("ks");
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.data_home).unwrap();
        let mut store = sessions::SessionStore::open(&paths.data_home.join("sessions.db")).unwrap();
        prepare(&paths, &mut store);
        drop(store);
        let (fake, changes) = Fake::new();
        fake.core.lock().unwrap().terminals.extend(terminals.into_iter().map(|t| (t.address.clone(), t)));
        let clock = Arc::new(Mutex::new(at("2026-12-05T08:59:30")));
        let daemon = Self::serve(&paths, &fake, &clock, built_in_plugin, &catalog);
        Harness { dir, paths, daemon, fake, changes, clock, built_in_plugin, catalog }
    }

    fn serve(paths: &Paths, fake: &Arc<Fake>, clock: &Arc<Mutex<ZonedDateTime>>, built_in_plugin: bool, catalog: &Option<Arc<dyn MachineCatalog>>) -> Daemon {
        let mut options = DaemonOptions::new(paths.clone());
        options.built_in_plugin = built_in_plugin;
        let clock = Arc::clone(clock);
        options.clock = Arc::new(move || clock.lock().unwrap().clone());
        options.terminals = Some(fake.clone());
        let jobs = Arc::clone(fake);
        options.before_job = Some(Arc::new(move |job| {
            // The lock is let go first: a panic under it would poison it for the test.
            let hit = jobs.panic_on.lock().unwrap().as_deref() == Some(job);
            if hit {
                panic!("a test made {job} panic");
            }
        }));
        options.machines = catalog.clone();
        // The tests against real agents drop this marker in `prepare`: a real agent keeps its conversations in its own folders.
        if !paths.data_home.join("real-agents").exists() {
            options.claude_config_dir = Some(paths.data_home.join("claude"));
            options.codex_home = Some(paths.data_home.join("codex"));
            options.pi_sessions_dir = Some(paths.data_home.join("pi/sessions"));
        }
        // A path that never exists keeps every other test off the real `gh`; the pull request test writes the script.
        options.gh_program = paths.data_home.join("fake-gh");
        options.curl_program = paths.data_home.join("fake-curl");
        options.tea_config = paths.data_home.join("tea.yml");
        options.releases = Arc::new(ReleaseFolder(paths.data_home.join("releases")));
        options.local_bin = paths.data_home.join("local-bin");
        options.pr_poll = Duration::from_millis(200);
        // A test of the replay after a moved start drops this marker in `prepare`.
        if paths.data_home.join("compact-at-once").exists() {
            options.conversation_compact_after = 1;
        }
        // A test that wants to run `workflow.migrate` itself drops this marker in `prepare`.
        options.migrate_workflows = !paths.data_home.join("manual-migration").exists();
        options.file_events = !paths.data_home.join("no-file-events").exists();
        let trash = paths.data_home.join("fake-trash");
        options.trash = Arc::new(move |path| {
            std::fs::create_dir_all(&trash)?;
            std::fs::rename(path, trash.join(path.file_name().expect("a folder name")))
        });
        let daemon = Daemon::open(options).unwrap();
        common::serve(&daemon, paths);
        daemon
    }

    /// Stops the daemon and starts another on the same home and the same core.
    fn restart(&mut self) {
        self.restart_after(|_| {});
    }

    /// Stops the daemon, lets `change` edit its files while none runs, and starts it again on the same core.
    fn restart_after(&mut self, change: impl FnOnce(&Paths)) {
        self.daemon.stop();
        std::fs::remove_file(&self.paths.socket).ok();
        change(&self.paths);
        self.daemon = Self::serve(&self.paths, &self.fake, &self.clock, self.built_in_plugin, &self.catalog);
    }

    /// What a session's terminals get as `KTRLR_SESSION`: `<machine_id>/<session id>`.
    fn caller_token(&self, session: &str) -> String {
        let session = bare(session);
        let machine = self.conn().call("daemon.status", json!({})).unwrap()["machine_id"].as_str().unwrap().to_owned();
        format!("{machine}/{session}")
    }

    fn conn(&self) -> Conn {
        Conn::greeted(&self.paths.socket)
    }

    /// A git checkout under the harness folder.
    fn folder(&self, name: &str) -> String {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]);
        path.canonicalize().unwrap().to_string_lossy().into_owned()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.daemon.stop();
        // The daemon holds the fake, and the fake holds the senders of the daemon's watch streams: while one stays, its watch
        // thread keeps the daemon alive, with every file watch it has. macOS gives a process about 512 FSEvents streams, so a
        // suite of leaked daemons runs out and later watchers never see an edit. Close every stream so the daemon drops.
        *self.fake.echo.lock().unwrap() = channel().0;
        self.fake.feed.lock().unwrap().watchers.clear();
    }
}

fn git(dir: &Path, args: &[&str]) {
    test_support::git(dir, args);
}

impl Conn {
    fn set_read_timeout(&mut self, within: Duration) {
        self.stream.set_read_timeout(Some(within)).unwrap();
    }

    /// The next event, or None when none arrives before the read timeout.
    fn try_event(&mut self) -> Option<(String, Value)> {
        loop {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(n) if n > 0 => {
                    let line: Value = serde_json::from_str(&line).unwrap();
                    if line["method"] == "event" {
                        return Some((line["params"]["type"].as_str().unwrap().to_owned(), line["params"]["data"].clone()));
                    }
                }
                _ => return None,
            }
        }
    }
}

/// The conversation id the session's main agent slot holds: the id a terminal claude or pi started under, so a
/// transcript a test writes for it is the one the agent would have written.
fn held_conversation(conn: &mut Conn, session: &str) -> String {
    held_in(&conn.call("session.show", json!({"session": session})).unwrap()).as_str().expect("the first agent holds a conversation id").to_owned()
}

/// The conversation id of the first agent of a session record that is not closed (what `session.create` started), Null when it holds none.
fn held_in(session: &Value) -> Value {
    first_agent(session)["conversation"].clone()
}

/// The first agent of a session record that is not closed.
fn first_agent(session: &Value) -> &Value {
    session["agents"].as_array().and_then(|agents| agents.iter().find(|agent| agent["state"] != "closed")).unwrap_or_else(|| panic!("the session has no agent that is not closed: {session}"))
}

/// The agent `name` of a session record.
fn agent_entry<'a>(session: &'a Value, name: &str) -> &'a Value {
    session["agents"].as_array().and_then(|agents| agents.iter().find(|agent| agent["name"] == name)).unwrap_or_else(|| panic!("the session has no agent {name}: {session}"))
}

/// `session.create` that answers when the create has ended, as it did before it was async.
/// Replies qualify this machine's ids as `local/<id>`. Core labels, `KTRLR_SESSION` and stores keep the bare id.
fn bare(id: &str) -> &str {
    id.strip_prefix("local/").unwrap_or(id)
}

fn create(conn: &mut Conn, mut params: Value) -> Result<Value, Value> {
    params["wait"] = json!(true);
    conn.call("session.create", params)
}

fn create_id(conn: &mut Conn, params: Value) -> String {
    create(conn, params).unwrap()["id"].as_str().unwrap().to_owned()
}

fn wait_for_state(conn: &mut Conn, session: &str, state: &str) -> Value {
    test_support::wait_for_some(&format!("session {session} reaches state {state}"), || {
        let view = conn.call("session.show", json!({"session": session})).unwrap();
        (view["state"] == state).then_some(view)
    })
}

/// The run once it has ended, with its steps.
fn wait_for_run(conn: &mut Conn, run: &str) -> Value {
    test_support::wait_for_some(&format!("run {run} ends"), || {
        let detail = conn.call("run.show", json!({"run": run})).unwrap();
        (!matches!(detail["run"]["status"].as_str(), Some("queued" | "running"))).then_some(detail)
    })
}

fn step_titles(detail: &Value) -> Vec<&str> {
    detail["steps"].as_array().unwrap().iter().map(|s| s["title"].as_str().unwrap()).collect()
}

/// Every log line of the run as `stream: text`.
fn log_lines(conn: &mut Conn, run: &str) -> Vec<String> {
    let logs = conn.call("run.logs", json!({"run": run})).unwrap();
    logs["lines"].as_array().unwrap().iter().map(|l| format!("{}: {}", l["stream"].as_str().unwrap(), l["text"].as_str().unwrap())).collect()
}

fn kind(error: &Value) -> &str {
    error["data"]["kind"].as_str().unwrap()
}

fn names(view: &Value) -> Vec<(String, String)> {
    view["terminals"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap().to_owned(), t["role"].as_str().unwrap().to_owned())).collect()
}

#[test]
fn a_session_on_a_folder_starts_an_agent_and_shells_labeled_for_the_app() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("work");
    let view = create(&mut conn, json!({"name": "Fix menu", "path": folder, "agent": "codex --yolo", "prompt": "it's broken", "terminal": ["api", "ui"]})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    let id = bare(&id).to_owned();
    assert_eq!((view["slug"].as_str(), view["path"].as_str(), view["owned"].as_bool(), view["branch"].as_str()), (Some("fix-menu"), Some(folder.as_str()), Some(false), Some("main")));
    assert_eq!(names(&view), [("codex".into(), "agent".into()), ("api".into(), "shell".into()), ("ui".into(), "shell".into())]);

    let terminals = h.fake.terminals();
    let agent = terminals.iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    assert_eq!(agent.labels["ktrlr.space"], id);
    assert_eq!(agent.labels["ktrlr.tab"], format!("{id}:codex"));
    assert_eq!(agent.labels["ktrlr.seen"], "0");
    assert_eq!(agent.cwd, folder);
    assert!(launched_line(agent).starts_with("codex --no-daemon --yolo "), "{:?}", agent.argv);
    assert_eq!(agent.argv.last().map(String::as_str), Some("it's broken"));
    let env = h.fake.core.lock().unwrap().env[&agent.address].clone();
    assert_eq!(env["KTRLR_SESSION"], h.caller_token(&id));
    assert_eq!(env["KTRLR_VIEW"], "terminal");
    assert!(terminals.iter().filter(|t| t.labels["ktrlr.role"] == "shell").all(|t| t.argv.is_empty()), "shells run the core's own shell");

    let error = create(&mut conn, json!({"name": "fix MENU", "path": folder})).unwrap_err();
    assert_eq!(kind(&error), "conflict");
    let listed = conn.call("session.list", json!({})).unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(conn.call("session.show", json!({"session": "fix-menu"})).unwrap()["id"], format!("local/{id}"));
}

#[test]
fn status_from_core_reaches_views_and_subscribers() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("w");
    let view = create(&mut conn, json!({"name": "s", "path": folder})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    assert_eq!(view["status"], Value::Null, "nothing reported yet");

    let mut sub = h.conn();
    let reply = sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    assert_eq!(reply["snapshot"]["sessions"][0]["id"], id.as_str());
    assert!(reply["snapshot"].get("tasks").is_none());

    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    let address = agent.address.clone();
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    let blocked = Status { state: "blocked".into(), kind: Some("permission".into()), msg: Some("approve rm".into()), ..Status::default() };
    h.changes
        .send(vec![Change::Event(Event { seq: 1, terminal: address.clone(), kind: EventKind::Status { status: Some(blocked), records: BTreeMap::new(), reported: true, status_ms: None } })])
        .unwrap();
    let updated = sub.event_matching(|kind, data| kind == "session.updated" && data["status"] == "blocked");
    assert_eq!(updated["terminals"][0]["report"]["kind"], "permission");

    // An ended turn nobody looked at is done; the label says who looked.
    let idle = Status { state: "idle".into(), ..Status::default() };
    h.changes
        .send(vec![
            Change::Event(Event { seq: 2, terminal: address.clone(), kind: EventKind::Status { status: Some(idle), records: BTreeMap::new(), reported: true, status_ms: None } }),
            Change::Event(Event { seq: 3, terminal: address.clone(), kind: EventKind::Turn { turn: 1 } }),
        ])
        .unwrap();
    sub.event_matching(|kind, data| kind == "session.updated" && data["status"] == "done");
    assert_eq!(conn.call("session.list", json!({})).unwrap()["sessions"][0]["status"], "done");
}

/// Starts the daemon's terminal watcher while core has no terminals. A watcher that starts later gets the fake's whole history
/// replayed, and the first call's own list of core can run ahead of it: the status that call saw is gone again until the replay
/// reaches it. Real core starts a watch with a snapshot of now, so this only matters with the fake.
fn watch_from_the_start(conn: &mut Conn) {
    conn.call("session.list", json!({})).unwrap();
}

/// Reports the agent's status as core does: on the record too, so a later label event that carries the record keeps it.
fn agent_status(h: &Harness, seq: u64, state: &str) {
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    let status = Status { state: state.into(), ..Status::default() };
    h.fake.core.lock().unwrap().terminals.get_mut(&agent.address).unwrap().status = Some(status.clone());
    h.changes.send(vec![Change::Event(Event { seq, terminal: agent.address, kind: EventKind::Status { status: Some(status), records: BTreeMap::new(), reported: true, status_ms: None } })]).unwrap();
}

#[test]
fn session_wait_answers_when_an_agent_reaches_a_status_or_the_timeout_passes() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("w");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    agent_status(&h, 1, "working");
    wait_for_status(&mut conn, &id, "working");

    let now = conn.call("session.wait", json!({"sessions": ["s"], "until": ["ready"], "timeout": 0})).unwrap();
    assert_eq!((now["timed_out"].as_bool(), now["matched"].clone()), (Some(true), json!([])), "{now}");
    assert_eq!(now["sessions"][0]["status"], "working");
    assert_eq!(kind(&conn.call("session.wait", json!({"sessions": ["nope"]})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("session.wait", json!({"sessions": ["s"], "until": ["asleep"]})).unwrap_err()), "invalid");

    let mut waiter = h.conn();
    let started = Instant::now();
    let pending = std::thread::spawn(move || waiter.call("session.wait", json!({"sessions": [id, "s"], "until": ["blocked", "ready"], "timeout": 30})).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    agent_status(&h, 2, "idle");
    let woke = pending.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(20), "it answered on the event, not the timeout");
    assert_eq!(woke["timed_out"], false);
    assert_eq!(woke["matched"].as_array().unwrap().len(), 1, "the same session named twice is watched once: {woke}");
    assert_eq!(woke["sessions"][0]["status"], "idle");

    let mut waiter = h.conn();
    let pending = std::thread::spawn(move || waiter.call("session.wait", json!({"sessions": ["s"], "timeout": 30})).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    agent_status(&h, 3, "blocked");
    let changed = pending.join().unwrap();
    assert_eq!((changed["timed_out"].as_bool(), changed["sessions"][0]["status"].as_str()), (Some(false), Some("blocked")), "without until, any change answers");

    conn.call("session.stop", json!({"session": "s"})).unwrap();
    let stopped = conn.call("session.wait", json!({"sessions": ["s"], "until": ["working"], "timeout": 30})).unwrap();
    assert_eq!((stopped["timed_out"].as_bool(), stopped["sessions"][0]["state"].as_str()), (Some(false), Some("stopped")), "a stopped session cannot reach a status");
}

fn wait_for_status(conn: &mut Conn, session: &str, status: &str) {
    wait_until(&format!("session {session} reports {status}"), || conn.call("session.show", json!({"session": session})).unwrap()["status"] == status);
}

#[test]
fn send_passes_the_cores_own_if_through_and_has_no_guards_of_its_own() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("w");
    create(&mut conn, json!({"name": "s", "path": folder})).unwrap();
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();

    conn.call("session.send", json!({"session": "s", "text": "one", "if": "idle"})).unwrap();
    conn.call("terminal.send", json!({"terminal": agent.address, "text": "two", "if": "working"})).unwrap();
    conn.call("session.send", json!({"session": "s", "text": "three"})).unwrap();
    let core = h.fake.core.lock().unwrap();
    let texts: Vec<&str> = core.sent.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts, ["one", "two", "three"]);
    assert_eq!(core.sent_if, [Some("idle".to_owned()), Some("working".to_owned()), None], "the core checks if with the send");
    drop(core);
    for dropped in ["done", "ready", "asleep"] {
        assert_eq!(kind(&conn.call("session.send", json!({"session": "s", "text": "x", "if": dropped})).unwrap_err()), "invalid", "{dropped}");
    }
}

/// The resume model's tab tooltip (t-c1l39iu1, slice e): an agent terminal names the conversation it holds, with the
/// person's first message and when its transcript last changed, read again when its turn moves.
#[test]
fn an_agent_terminal_names_its_conversation_with_its_first_message_and_last_use() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("about");
    let claude = executable(&h.dir.path().join("bin/claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "about", "path": folder, "agent": claude.to_string_lossy()}));
    let held = held_conversation(&mut conn, &id);
    let about = |conn: &mut Conn| {
        let shown = conn.call("session.show", json!({"session": id})).unwrap();
        shown["terminals"].as_array().unwrap().iter().find(|t| t["role"] == "agent").unwrap()["about"].clone()
    };
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    agent_status(&h, 1, "working");
    let named = test_support::wait_for_some("a conversation named", || Some(about(&mut conn)).filter(|about| !about.is_null()));
    assert_eq!(named, json!({"id": held}), "nothing written yet: the id alone");

    let long = format!("Fix   the login\npage {}", "x".repeat(200));
    let transcript = claude_conversation(&held, &folder).replace("write the codeword KIWI-3 to notes.txt", &long.replace('\n', "\\n"));
    std::fs::write(claude_project(&h, &folder).join(format!("{held}.jsonl")), transcript).unwrap();
    agent_status(&h, 2, "idle");
    let named = test_support::wait_for_some("the first message with the turn", || Some(about(&mut conn)).filter(|about| about.get("first_prompt").is_some()));
    let first = named["first_prompt"].as_str().unwrap();
    assert!(first.starts_with("Fix the login page xxx") && first.ends_with('…') && first.chars().count() == 121, "one line, cut short: {first}");
    assert!(named["last_used_ms"].as_u64().is_some_and(|ms| ms > 0), "{named}");
}

#[test]
fn an_agents_context_use_comes_from_its_status_line_when_its_turn_moves() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("w");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap().address;
    let screen = |text: &str| h.fake.core.lock().unwrap().screens.insert(agent.clone(), text.to_owned());
    screen("● hi\n❯ \n  main · opus · 117k/1m 12%\n");
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    agent_status(&h, 1, "working");
    let context = |conn: &mut Conn| conn.call("session.show", json!({"session": id})).unwrap()["terminals"][0]["context"].clone();
    wait_until("context use", || !context(&mut conn).is_null());
    assert_eq!(context(&mut conn), json!({"used": 117000, "window": 1000000, "percent": 12, "source": "status-bar"}));

    screen("› \n  40% context left\n");
    agent_status(&h, 2, "idle");
    wait_until("the context use moves with the turn", || context(&mut conn)["source"] == "context-left");
    assert_eq!(context(&mut conn), json!({"used": null, "window": null, "percent": 60, "source": "context-left"}));

    screen("plain shell\n");
    agent_status(&h, 3, "working");
    wait_until("a screen with no status line has no context use", || context(&mut conn).is_null());
    let shell = conn.call("session.show", json!({"session": id})).unwrap()["terminals"][1].clone();
    assert_eq!((shell["role"].as_str(), shell["context"].clone()), (Some("shell"), Value::Null), "shells are not read");
}

#[test]
fn an_agents_input_box_is_on_its_view_and_on_a_fresh_read() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("w");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap().address;
    let rule = "─".repeat(40);
    let screen = |body: &str| h.fake.core.lock().unwrap().screens.insert(agent.clone(), format!("● hi\n{rule}\n{body}\n{rule}\n  main · opus\n"));
    screen("❯\u{a0}");
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    agent_status(&h, 1, "idle");
    let input = |conn: &mut Conn| conn.call("session.show", json!({"session": id})).unwrap()["terminals"][0]["input"].clone();
    wait_until("input box on the view", || !input(&mut conn).is_null());
    assert_eq!(input(&mut conn), json!({"text": "", "certain": true, "source": "claude-box"}));

    screen("❯ half a thought");
    let read = conn.call("session.read", json!({"session": "s"})).unwrap();
    assert_eq!(read["input"], json!({"text": "half a thought", "certain": false, "source": "claude-box"}), "a read parses the screen it just read");
    assert_eq!(input(&mut conn)["text"], "", "the view keeps the reading of the last status or turn change");
    let shell = conn.call("session.read", json!({"session": "s", "terminal": "shell"})).unwrap();
    assert_eq!(shell["input"], Value::Null, "a shell has no input box");
}

#[test]
fn an_orchestrator_reads_and_types_into_a_session() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("w");
    create(&mut conn, json!({"name": "s", "path": folder})).unwrap();

    let read = conn.call("session.read", json!({"session": "s"})).unwrap();
    assert_eq!((read["terminal"].as_str(), read["text"].as_str()), (Some("claude"), Some("claude says hi (200)")));
    let shell = conn.call("session.read", json!({"session": "s", "terminal": "shell", "lines": 5})).unwrap();
    assert_eq!(shell["text"], "shell says hi (5)");
    assert_eq!(kind(&conn.call("session.read", json!({"session": "s", "terminal": "nope"})).unwrap_err()), "not_found");

    let sent = conn.call("session.send", json!({"session": "s", "text": "go on", "wait": true})).unwrap();
    assert_eq!(sent["status"], "working");
    conn.call("session.send", json!({"session": "s", "key": ["escape"]})).unwrap();
    let core = h.fake.core.lock().unwrap();
    assert_eq!(core.sent, [(read["address"].as_str().unwrap().to_owned(), "go on".to_owned())]);
    assert_eq!(core.keys[0].1, ["escape"]);
    drop(core);

    let listed = conn.call("terminal.list", json!({"label": ["ktrlr.terminal=shell"]})).unwrap();
    assert_eq!(listed["terminals"].as_array().unwrap().len(), 1);
    let address = listed["terminals"][0]["address"].as_str().unwrap();
    assert_eq!(conn.call("terminal.read", json!({"terminal": address})).unwrap()["text"], "shell says hi (200)");
    assert_eq!(kind(&conn.call("terminal.send", json!({"terminal": "t99", "text": "x"})).unwrap_err()), "not_found");
}

#[test]
fn updating_a_session_renames_it_merges_props_and_tells_subscribers() {
    let h = Harness::start();
    let mut conn = h.conn();
    let created = create(&mut conn, json!({"name": "s", "path": h.folder("w"), "no_agent": true, "props": {"a": 1, "b": 2}})).unwrap();
    create(&mut conn, json!({"name": "other", "path": h.folder("o"), "no_agent": true})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();

    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let view = conn.call("session.update", json!({"id": id, "name": "renamed", "props": {"b": null, "c": "x"}})).unwrap();
    assert_eq!((view["name"].as_str(), view["props"].clone()), (Some("renamed"), json!({"a": 1, "c": "x"})));
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["name"] == "renamed");
    assert_eq!(conn.call("session.show", json!({"session": "renamed"})).unwrap()["props"], json!({"a": 1, "c": "x"}));

    assert_eq!(kind(&conn.call("session.update", json!({"id": "s-nope", "name": "x"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("session.update", json!({"id": id, "name": "other"})).unwrap_err()), "conflict");
}

#[test]
fn tag_ops_edit_and_replace_a_sessions_tags_and_list_them() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "s", "path": h.folder("w"), "no_agent": true, "tags": ["Bug"]}));

    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let edited = conn.call("tag.edit", json!({"kind": "session", "id": id, "add": ["project/hackathon", "bug"], "remove": ["nope"]})).unwrap();
    assert_eq!(edited["tags"], json!(["Bug", "project/hackathon"]));
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["tags"] == json!(["Bug", "project/hackathon"]));
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["tags"], json!(["Bug", "project/hackathon"]));

    let bare = id.strip_prefix("local/").unwrap_or(&id);
    let set = conn.call("tag.set", json!({"kind": "session", "id": bare, "tags": ["ui"]})).unwrap();
    assert_eq!(set["tags"], json!(["ui"]));
    let listed = conn.call("tag.list", json!({})).unwrap();
    assert_eq!(listed["tags"], json!([{"machine": "local", "tag": "ui", "sessions": 1, "terminals": 0, "tasks": 0}]));

    let task = conn.call("task.create", json!({"title": "port it", "type": "epic", "tags": ["UI"]})).unwrap();
    let task_id = task["id"].as_str().unwrap().to_owned();
    let mut tasks = h.conn();
    tasks.call("events.subscribe", json!({"topics": ["tasks"]})).unwrap();
    let tagged = conn.call("tag.edit", json!({"kind": "task", "id": task_id, "add": ["project/hackathon"], "remove": ["ui"]})).unwrap();
    assert_eq!(tagged["tags"], json!(["project/hackathon"]));
    tasks.event_matching(|kind, data| kind == "task.updated" && data["tags"] == json!(["project/hackathon"]));
    assert_eq!(conn.call("tag.set", json!({"kind": "task", "id": task_id, "tags": ["ui", "UI"]})).unwrap()["tags"], json!(["ui"]));
    assert_eq!(conn.call("task.show", json!({"id": task_id})).unwrap()["task"]["tags"], json!(["ui"]));
    let listed = conn.call("tag.list", json!({})).unwrap();
    assert_eq!(listed["tags"], json!([{"machine": "local", "tag": "ui", "sessions": 1, "terminals": 0, "tasks": 1}]), "a task and a session with one tag, spelled two ways, count as one tag");
    assert_eq!(kind(&conn.call("tag.edit", json!({"kind": "session", "id": "s-nope", "add": ["x"]})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("tag.edit", json!({"kind": "session", "id": id, "add": ["a,b"]})).unwrap_err()), "invalid");
}

#[test]
fn a_task_created_from_a_session_takes_its_repo_unless_the_call_names_one() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("app");
    git(Path::new(&folder), &["remote", "add", "origin", "https://github.com/acme/app.git"]);
    let created = create(&mut conn, json!({"name": "s", "path": folder, "no_agent": true})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["repo"], "acme/app");

    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), None);
    let repo_of = |conn: &mut Conn, params: Value| conn.call("task.create", params).unwrap()["repo"].as_str().unwrap().to_owned();
    assert_eq!(repo_of(&mut agent, json!({"title": "e", "type": "epic"})), "acme/app");
    assert_eq!(repo_of(&mut agent, json!({"title": "e", "type": "epic", "repo": "other/tool"})), "other/tool", "an explicit repo wins");
    assert_eq!(repo_of(&mut agent, json!({"title": "e", "type": "epic", "repo": ""})), "", "an explicit empty repo means none");
    assert_eq!(repo_of(&mut conn, json!({"title": "e", "type": "epic"})), "", "a caller with no session has no repo to give");
}

#[test]
fn a_task_tree_is_created_in_one_call_with_refs_and_blockers() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["tasks"]})).unwrap();
    let tree = json!({"title": "ship", "type": "epic", "repo": "acme/app", "children": [
        {"ref": "design", "title": "design"},
        {"ref": "build", "title": "build", "blockers": ["design"], "children": [{"title": "tests", "repo": "acme/tests"}]},
    ]});
    let epic = conn.call("task.create", tree).unwrap();
    let epic_id = epic["id"].as_str().unwrap().to_owned();
    assert!(epic_id.starts_with("local/"), "{epic}");
    let refs = epic["refs"].as_object().unwrap();
    assert_eq!(refs.keys().collect::<Vec<_>>(), ["build", "design"]);
    assert!(refs.values().all(|id| id.as_str().unwrap().starts_with("local/")), "refs name their machine: {refs:?}");

    let build = conn.call("task.show", json!({"id": refs["build"]})).unwrap()["task"].clone();
    assert_eq!(build["blocker_ids"], json!([refs["design"]]));
    assert_eq!((build["parent_id"].as_str(), build["repo"].as_str()), (Some(epic_id.as_str()), Some("acme/app")), "a child takes the top item's repo");
    let listed = conn.call("task.list", json!({"epic_id": epic_id})).unwrap()["tasks"].clone();
    let tests = listed.as_array().unwrap().iter().find(|t| t["title"] == "tests").unwrap();
    assert_eq!((tests["parent_id"].clone(), tests["repo"].as_str()), (refs["build"].clone(), Some("acme/tests")));
    for title in ["ship", "design", "build", "tests"] {
        sub.event_matching(|kind, data| kind == "task.created" && data["title"] == title);
    }

    let before = conn.call("task.list", json!({"status": "all"})).unwrap()["tasks"].as_array().unwrap().len();
    let bad = conn.call("task.create", json!({"title": "x", "type": "epic", "children": [{"title": "a", "blockers": ["nope"]}]})).unwrap_err();
    assert_eq!(kind(&bad), "invalid");
    let cycle =
        conn.call("task.create", json!({"title": "x", "type": "epic", "children": [{"ref": "a", "title": "a", "blockers": ["b"]}, {"ref": "b", "title": "b", "blockers": ["a"]}]})).unwrap_err();
    assert_eq!(kind(&cycle), "conflict");
    assert_eq!(conn.call("task.list", json!({"status": "all"})).unwrap()["tasks"].as_array().unwrap().len(), before, "a refused tree leaves nothing behind");
}

#[test]
fn recycling_a_folder_ends_its_terminals_and_never_resets_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("mine");
    std::fs::write(Path::new(&folder).join("work.txt"), "keep me").unwrap();
    create(&mut conn, json!({"name": "s", "path": folder})).unwrap();
    let view = conn.call("session.recycle", json!({"session": "s"})).unwrap();
    assert_eq!((view["state"].as_str(), view["terminals"].as_array().unwrap().len()), (Some("recycled"), 0));
    assert!(h.fake.terminals().is_empty());
    assert!(Path::new(&folder).join("work.txt").exists());
    assert_eq!(kind(&conn.call("session.recycle", json!({"session": view["id"]})).unwrap_err()), "conflict");
    assert!(conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().is_empty());
    assert_eq!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"].as_array().unwrap().len(), 1);
    create(&mut conn, json!({"name": "s", "path": folder, "no_agent": true})).expect("the name is free again");
}

#[test]
fn a_recycled_clone_is_reset_and_reused_by_the_next_session_of_its_repo() {
    let h = Harness::start();
    let mut conn = h.conn();
    let seed = Path::new(&h.folder("seed")).to_path_buf();
    git(&seed, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let origin = h.dir.path().join("origin.git");
    let status = Command::new("git").args(["clone", "-q", "--bare"]).arg(&seed).arg(&origin).status().unwrap();
    assert!(status.success());
    let remote = origin.to_string_lossy().into_owned();

    let first = create(&mut conn, json!({"name": "one", "remote": remote, "no_agent": true})).unwrap();
    let path = first["path"].as_str().unwrap().to_owned();
    assert!(first["owned"].as_bool().unwrap() && path.starts_with(h.paths.data_home.join("repos").to_string_lossy().as_ref()));
    std::fs::write(Path::new(&path).join("stray.txt"), "x").unwrap();
    conn.call("session.recycle", json!({"session": "one", "force": true})).unwrap();
    assert!(!Path::new(&path).join("stray.txt").exists(), "recycling cleans the clone");

    let second = create(&mut conn, json!({"name": "two", "remote": remote, "no_agent": true})).unwrap();
    assert_eq!(second["path"].as_str(), Some(path.as_str()), "the clone is reused");
    assert_ne!(second["id"], first["id"]);
    let all = conn.call("session.list", json!({"state": "all"})).unwrap();
    assert_eq!(all["sessions"].as_array().unwrap().len(), 1, "the old record goes with its clone");
}

#[test]
fn a_recycle_deletes_the_oldest_idle_clones_above_max_idle_clones_and_the_cap_reloads_live() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let remote = origin(&h);
    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, json!({"max_idle_clones": 1}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");

    let paths: Vec<String> =
        ["one", "two", "three"].iter().map(|name| create(&mut conn, json!({"name": name, "remote": remote, "no_agent": true})).unwrap()["path"].as_str().unwrap().to_owned()).collect();
    let recycled = |conn: &mut Conn| -> Vec<String> {
        let all = conn.call("session.list", json!({"state": "recycled"})).unwrap();
        all["sessions"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_owned()).collect()
    };
    conn.call("session.recycle", json!({"session": "one"})).unwrap();
    conn.call("session.recycle", json!({"session": "two"})).unwrap();
    assert_eq!(recycled(&mut conn), ["two"], "the older idle clone goes");
    assert!(!Path::new(&paths[0]).exists() && Path::new(&paths[1]).is_dir());

    // config.changed carries no values, so a refused edit in between marks the change: the config.changed after
    // config.invalid comes from a read of the new cap, never from a late event for the edit before.
    std::fs::write(&file, "{").unwrap();
    sub.event_matching(|kind, _| kind == "config.invalid");
    std::fs::write(&file, json!({"max_idle_clones": 2}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    conn.call("session.recycle", json!({"session": "three"})).unwrap();
    let mut kept = recycled(&mut conn);
    kept.sort();
    assert_eq!(kept, ["three", "two"], "the new cap applies without a restart");
    assert!(Path::new(&paths[1]).is_dir() && Path::new(&paths[2]).is_dir());
}

/// A bare origin with one commit on main, under the harness folder.
fn origin(h: &Harness) -> String {
    let seed = Path::new(&h.folder("seed")).to_path_buf();
    git(&seed, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let origin = h.dir.path().join("origin.git");
    let status = Command::new("git").args(["clone", "-q", "--bare"]).arg(&seed).arg(&origin).status().unwrap();
    assert!(status.success());
    origin.to_string_lossy().into_owned()
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn worktree_sessions_share_one_clone_and_recycling_one_removes_only_its_worktree() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let remote = origin(&h);

    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, json!({"repos": [{"remote": remote, "clone": "worktree"}]}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");

    let one = create(&mut conn, json!({"name": "one", "remote": remote, "no_agent": true})).unwrap();
    let two = create(&mut conn, json!({"name": "two", "remote": remote, "no_agent": true})).unwrap();
    let (one_path, two_path) = (PathBuf::from(one["path"].as_str().unwrap()), PathBuf::from(two["path"].as_str().unwrap()));
    assert_ne!(one_path, two_path);
    for (view, path) in [(&one, &one_path), (&two, &two_path)] {
        assert!(path.join(".git").is_file(), "{} is a worktree, chosen by the live daemon.json edit", path.display());
        assert!(view["branch"].as_str().unwrap().starts_with(&format!("ktrlr/{}-", view["name"].as_str().unwrap())), "{view}");
    }
    let common = |p: &Path| PathBuf::from(git_out(p, &["rev-parse", "--path-format=absolute", "--git-common-dir"]));
    let base = common(&one_path);
    assert_eq!(base, common(&two_path), "one shared clone");
    assert!(base.starts_with(h.paths.data_home.join("repos").join(".base").canonicalize().unwrap()), "{}", base.display());
    let listed = conn.call("session.list", json!({})).unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 2, "two separate sessions");

    let one_branch = one["branch"].as_str().unwrap().to_owned();
    git(&one_path, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
    let recycled = conn.call("session.recycle", json!({"session": "one", "force": true})).unwrap();
    assert_eq!(recycled["state"], "recycled");
    assert!(!one_path.exists(), "recycling removes the worktree");
    assert_eq!(git_out(&base, &["branch", "--list", &one_branch]), "", "and its branch");
    assert!(two_path.join(".git").is_file());
    assert_eq!(conn.call("session.show", json!({"session": "two"})).unwrap()["state"], "active");

    let three = create(&mut conn, json!({"name": "three", "remote": remote, "no_agent": true, "clone": "full"})).unwrap();
    assert!(Path::new(three["path"].as_str().unwrap()).join(".git").is_dir(), "the input wins over daemon.json");
    let four = create(&mut conn, json!({"name": "four", "remote": remote, "no_agent": true})).unwrap();
    assert_ne!(four["path"], one["path"], "a recycled worktree is never reused");
}

#[test]
fn copy_on_write_checkouts_copy_a_fetched_cache_and_recycling_a_copied_clone_removes_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let remote = origin(&h);
    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, json!({"repos": [{"remote": remote, "copy_on_write": {"full": true, "worktree": true}}]}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");

    let full = create(&mut conn, json!({"name": "full", "remote": remote, "no_agent": true})).unwrap();
    let full_path = PathBuf::from(full["path"].as_str().unwrap());
    assert!(full_path.file_name().unwrap().to_str().unwrap().contains("-cow-"), "{}", full_path.display());
    assert!(full_path.join(".git").is_dir(), "a full clone of its own");
    assert_eq!(git_out(&full_path, &["remote", "get-url", "origin"]), remote);
    assert_eq!(git_out(&full_path, &["status", "--porcelain"]), "");
    let cache_root = h.paths.data_home.join("repos").join(".cow");
    assert_eq!(cache_root.join("clone").is_dir(), cfg!(target_os = "macos"), "only a machine that can clone files keeps a cache");

    git(&full_path, &["commit", "-q", "--allow-empty", "-m", "landed since"]);
    git(&full_path, &["push", "-q", "origin", "HEAD:main"]);
    let tree = create(&mut conn, json!({"name": "tree", "remote": remote, "no_agent": true, "clone": "worktree"})).unwrap();
    let tree_path = PathBuf::from(tree["path"].as_str().unwrap());
    assert!(tree_path.join(".git").is_file(), "a worktree");
    assert!(tree["branch"].as_str().unwrap().starts_with("ktrlr/tree-"), "{tree}");
    assert_eq!(git_out(&tree_path, &["log", "-1", "--format=%s"]), "landed since", "the cache is fetched before the copy");
    assert_eq!(git_out(&tree_path, &["status", "--porcelain"]), "");
    let again = create(&mut conn, json!({"name": "again", "remote": remote, "no_agent": true})).unwrap();
    assert_eq!(git_out(Path::new(again["path"].as_str().unwrap()), &["log", "-1", "--format=%s"]), "landed since");

    let recycled = conn.call("session.recycle", json!({"session": "full", "force": true})).unwrap();
    assert_eq!(recycled["state"], "recycled");
    assert!(!full_path.exists(), "a copied clone is removed, not kept for reuse");
    let next = create(&mut conn, json!({"name": "next", "remote": remote, "no_agent": true})).unwrap();
    assert_ne!(next["path"], full["path"]);
    assert_eq!(conn.call("session.delete", json!({"session": "next"})).unwrap()["removed"], true);
    assert!(!Path::new(next["path"].as_str().unwrap()).exists());
}

/// A copy on write gets a new random path for every session, so claude, codex and pi would ask whether to trust each
/// one before they read their prompt (t-07e5f4uk). The daemon trusts the checkouts it makes; a folder the person gave stays theirs.
#[test]
fn a_checkout_the_daemon_makes_is_trusted_for_its_agent_and_an_adopted_folder_is_not() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let remote = origin(&h);
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"repos": [{"remote": remote, "copy_on_write": {"full": true, "worktree": true}}]}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    let config = h.paths.data_home.join("claude/.claude.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, json!({"numStartups": 3}).to_string()).unwrap();
    let trusted = |folder: &Path| -> Value {
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        file["projects"][std::fs::canonicalize(folder).unwrap().to_string_lossy().as_ref()]["hasTrustDialogAccepted"].clone()
    };

    let copy = create(&mut conn, json!({"name": "copy", "remote": remote, "agent": "claude"})).unwrap();
    let tree = create(&mut conn, json!({"name": "tree", "remote": remote, "agent": "claude", "clone": "worktree"})).unwrap();
    for made in [&copy, &tree] {
        assert_eq!(trusted(Path::new(made["path"].as_str().unwrap())), true, "{made}");
    }
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(file["numStartups"], 3, "the rest of the person's config stays");

    let folder = h.folder("mine");
    create(&mut conn, json!({"name": "mine", "path": &folder, "agent": "claude"})).unwrap();
    assert_eq!(trusted(Path::new(&folder)), Value::Null, "a folder the person gave is not trusted for them");
    let pi = create(&mut conn, json!({"name": "pi", "remote": remote, "agent": "pi"})).unwrap();
    let pi_trust: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.data_home.join("pi/trust.json")).unwrap()).unwrap();
    let pi_path = std::fs::canonicalize(pi["path"].as_str().unwrap()).unwrap();
    assert_eq!(pi_trust, json!({pi_path.to_string_lossy(): true}), "pi gets its checkout trusted, nothing else");
    let codex = create(&mut conn, json!({"name": "codex", "remote": remote, "agent": "codex"})).unwrap();
    let codex_config: toml::Table = std::fs::read_to_string(h.paths.data_home.join("codex/config.toml")).unwrap().parse().unwrap();
    assert_eq!(codex_config["projects"][codex["path"].as_str().unwrap()]["trust_level"].as_str(), Some("trusted"), "{codex_config}");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    let names = [&copy, &tree].map(|made| Path::new(made["path"].as_str().unwrap()).file_name().unwrap().to_owned());
    let only_claudes = file["projects"].as_object().unwrap().keys().all(|key| names.iter().any(|name| Path::new(key).file_name() == Some(name.as_os_str())));
    assert!(only_claudes, "only claude's checkouts are trusted: {file}");
}

fn terminal_names(h: &Harness) -> Vec<String> {
    let mut names: Vec<String> = h.fake.terminals().iter().map(|t| t.labels["ktrlr.terminal"].clone()).collect();
    names.sort();
    names
}

#[test]
fn stopping_a_session_ends_its_terminals_and_keeps_its_name_and_checkout() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let folder = h.folder("work");
    let id = create_id(&mut conn, json!({"name": "Fix menu", "path": folder}));
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();

    let stopped = conn.call("session.stop", json!({"session": "fix menu"})).unwrap();
    assert_eq!((stopped["state"].as_str(), stopped["terminals"].as_array().unwrap().len()), (Some("stopped"), 0));
    assert!(h.fake.terminals().is_empty());
    assert!(Path::new(&folder).is_dir());
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["state"] == "stopped");

    assert_eq!(kind(&create(&mut conn, json!({"name": "FIX menu", "path": folder})).unwrap_err()), "conflict", "a stopped session keeps its name");
    assert_eq!(kind(&conn.call("session.update", json!({"id": "s-nope", "name": "x"})).unwrap_err()), "not_found");
    assert_eq!(conn.call("session.show", json!({"session": "fix-menu"})).unwrap()["id"], id.as_str(), "its name still resolves");
    let listed = conn.call("session.list", json!({})).unwrap();
    assert_eq!(listed["sessions"][0]["state"], "stopped", "the default listing has stopped sessions");
    assert_eq!(conn.call("session.list", json!({"state": "stopped"})).unwrap()["sessions"].as_array().unwrap().len(), 1);
    assert!(conn.call("session.list", json!({"state": "active"})).unwrap()["sessions"].as_array().unwrap().is_empty());
    let snapshot = h.conn().call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    assert_eq!(snapshot["snapshot"]["sessions"][0]["state"], "stopped");

    assert_eq!(kind(&conn.call("session.stop", json!({"session": id})).unwrap_err()), "conflict", "only an active session stops");
}

#[test]
fn starting_a_stopped_session_runs_what_it_was_created_with() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("work");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder, "agent": "codex --yolo", "prompt": "first message", "terminal": ["api", "ui"]}));
    let id = bare(&id).to_owned();
    assert_eq!(kind(&conn.call("session.start", json!({"session": id})).unwrap_err()), "conflict", "an active session is not started");

    conn.call("session.stop", json!({"session": id})).unwrap();
    let started = conn.call("session.start", json!({"session": "s"})).unwrap();
    assert_eq!(started["state"], "active");
    assert_eq!(names(&started), [("codex".into(), "agent".into()), ("api".into(), "shell".into()), ("ui".into(), "shell".into())]);
    assert_eq!(terminal_names(&h), ["api", "codex", "ui"]);
    let terminals = h.fake.terminals();
    let agent = terminals.iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    assert_eq!((agent.cwd.as_str(), agent.labels["ktrlr.space"].as_str(), agent.labels["ktrlr.tab"].as_str()), (folder.as_str(), id.as_str(), format!("{id}:codex").as_str()));
    assert!(launched_line(agent).starts_with("codex --no-daemon --yolo "), "{:?}", agent.argv);
    assert!(!agent.argv.iter().any(|a| a == "first message"), "the prompt is not replayed: {:?}", agent.argv);
    assert_eq!(h.fake.core.lock().unwrap().env[&agent.address]["KTRLR_SESSION"], h.caller_token(&id));
    assert_eq!(h.fake.core.lock().unwrap().env[&agent.address]["KTRLR_VIEW"], "terminal");
    assert_eq!(kind(&conn.call("session.start", json!({"session": id})).unwrap_err()), "conflict");
}

/// Core ends every terminal of the session and the watcher hears of it.
fn end_all_terminals(h: &Harness) {
    h.fake.core.lock().unwrap().terminals.clear();
    h.changes.send(vec![Change::Snapshot(Vec::new())]).unwrap();
}

#[test]
fn a_session_whose_last_terminal_ends_is_stopped_not_failed_or_deleted() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let folder = h.folder("work");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();

    end_all_terminals(&h);
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["state"] == "stopped");
    let shown = conn.call("session.show", json!({"session": "s"})).unwrap();
    assert_eq!((shown["state"].as_str(), shown["name"].as_str(), shown["path"].as_str()), (Some("stopped"), Some("s"), Some(folder.as_str())));
    assert!(shown["terminals"].as_array().unwrap().is_empty());
}

#[test]
fn a_session_whose_terminals_never_started_stays_active() {
    let h = Harness::start_seeded(|paths, store| {
        let mut s = sessions::new_session("s-idle".into(), "Idle".into(), paths.data_home.to_string_lossy().into_owned(), "r".into(), false, Default::default(), sessions::Timestamp(1));
        s.state = sessions::State::Active;
        store.save(&s).unwrap();
    });
    let mut conn = h.conn();
    conn.call("session.list", json!({})).unwrap();
    h.changes.send(vec![Change::Snapshot(Vec::new())]).unwrap();
    h.changes.send(vec![Change::Snapshot(Vec::new())]).unwrap();
    // timing: the watcher answers in order; a read after two empty snapshots must still see the session active
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(conn.call("session.show", json!({"session": "Idle"})).unwrap()["state"], "active");
}

#[test]
fn opening_a_terminal_in_a_stopped_session_makes_it_active_with_that_terminal_and_its_env() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("work");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder, "agent": "codex", "terminal": ["api"]}));
    let id = bare(&id).to_owned();
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    end_all_terminals(&h);
    wait_for_state(&mut conn, &id, "stopped");

    let out = conn.call("session.open", json!({"session": "s", "terminal": "agent"})).unwrap();
    let opened = out["session"].clone();
    assert_eq!(opened["state"], "active");
    assert_eq!(out["terminal"], h.fake.terminals()[0].address.as_str(), "the answer names the started terminal");
    assert_eq!(names(&opened), [("codex".into(), "agent".into())]);
    let terminals = h.fake.terminals();
    let agent = &terminals[0];
    assert_eq!((agent.cwd.as_str(), agent.labels["ktrlr.session"].as_str(), agent.labels["ktrlr.space"].as_str()), (folder.as_str(), id.as_str(), id.as_str()));
    assert!(launched_line(agent).starts_with("codex "), "{:?}", agent.argv);
    assert_eq!(h.fake.core.lock().unwrap().env[&agent.address]["KTRLR_SESSION"], h.caller_token(&id));
    assert_eq!(h.fake.core.lock().unwrap().env[&agent.address]["KTRLR_VIEW"], "terminal");

    let opened = conn.call("session.open", json!({"session": id, "terminal": "api"})).unwrap()["session"].clone();
    assert_eq!(names(&opened), [("codex".into(), "agent".into()), ("api".into(), "shell".into())], "a launch terminal opens by name on an active session");
    assert_eq!(kind(&conn.call("session.open", json!({"session": id, "terminal": "nope"})).unwrap_err()), "not_found");
}

#[test]
fn opened_shells_get_unique_names_and_an_agentless_session_falls_back_to_the_default_agent() {
    let h = Harness::start();
    let mut conn = h.conn();
    let created = create(&mut conn, json!({"name": "plain", "path": h.folder("w"), "no_agent": true, "terminal": []})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let mut opened = Value::Null;
    for _ in 0..3 {
        opened = conn.call("session.open", json!({"session": id, "terminal": "shell"})).unwrap()["session"].clone();
    }
    assert_eq!(terminal_names(&h), ["shell", "shell-2", "shell-3", "shell-4"], "the created shell holds the first name");
    assert_eq!(opened["terminals"].as_array().unwrap().len(), 4);
    let opened = conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap()["session"].clone();
    assert!(names(&opened).contains(&("claude".into(), "agent".into())));
}

#[test]
fn opening_with_argv_runs_that_command_with_the_role_tab_and_size_given() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("work");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder, "no_agent": true, "terminal": ["api"]}));
    let id = bare(&id).to_owned();

    let out = conn.call("session.open", json!({"session": id, "terminal": "shell", "argv": ["htop", "-d", "5"]})).unwrap();
    let started = h.fake.terminals().into_iter().find(|t| t.address == out["terminal"].as_str().unwrap()).expect("the answer is the core address");
    assert_eq!(started.argv, ["htop", "-d", "5"]);
    assert_eq!((started.cwd.as_str(), started.labels["ktrlr.role"].as_str(), started.labels["ktrlr.terminal"].as_str()), (folder.as_str(), "shell", "shell"));
    assert_eq!(started.labels["ktrlr.tab"], format!("{id}:shell"), "the default tab label");
    assert_eq!(h.fake.core.lock().unwrap().env[&started.address]["KTRLR_SESSION"], h.caller_token(&id));
    assert_eq!(h.fake.core.lock().unwrap().env[&started.address]["KTRLR_VIEW"], "terminal");

    let out = conn.call("session.open", json!({"session": id, "terminal": "shell", "argv": ["top"], "role": "agent", "tab": "tb7", "size": {"cols": 100, "rows": 30}})).unwrap();
    let second = h.fake.terminals().into_iter().find(|t| t.address == out["terminal"].as_str().unwrap()).unwrap();
    assert_eq!(
        (second.labels["ktrlr.role"].as_str(), second.labels["ktrlr.tab"].as_str(), second.labels["ktrlr.terminal"].as_str()),
        ("agent", "tb7", "shell-2"),
        "a taken name gets a suffix with argv too"
    );
    assert_eq!(kind(&conn.call("session.open", json!({"session": id, "terminal": "shell", "argv": [""]})).unwrap_err()), "invalid");
}

#[test]
fn a_session_without_an_agent_restarts_with_its_shells_only() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "plain", "path": h.folder("w"), "no_agent": true, "terminal": ["one", "two"]}));
    conn.call("session.stop", json!({"session": id})).unwrap();
    conn.call("session.start", json!({"session": id})).unwrap();
    assert_eq!(terminal_names(&h), ["one", "two"]);
    assert!(h.fake.terminals().iter().all(|t| t.labels["ktrlr.role"] == "shell"));
}

#[test]
fn a_stopped_session_whose_folder_is_gone_cannot_start_but_can_be_deleted() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("doomed");
    let id = create_id(&mut conn, json!({"name": "gone", "path": folder, "no_agent": true}));
    conn.call("session.stop", json!({"session": id})).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let error = conn.call("session.start", json!({"session": id})).unwrap_err();
    assert_eq!(kind(&error), "conflict");
    assert!(error["data"]["hint"].as_str().unwrap().contains("session delete"), "{error}");
    assert!(h.fake.terminals().is_empty());
    assert_eq!(conn.call("session.delete", json!({"session": id})).unwrap(), json!({"id": id, "removed": false}));
}

#[test]
fn risk_lists_dirty_files_and_unpushed_commits_of_a_checkout() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    let view = create(&mut conn, json!({"name": "r", "remote": remote, "no_agent": true})).unwrap();
    let path = PathBuf::from(view["path"].as_str().unwrap());

    let clean = conn.call("session.risk", json!({"session": "r"})).unwrap();
    assert_eq!(clean, json!({"session": view["id"], "owned": true, "branch": "main", "dirty": [], "unpushed": []}));

    std::fs::write(path.join("new.txt"), "x").unwrap();
    git(&path, &["commit", "-q", "--allow-empty", "-m", "local work"]);
    let risk = conn.call("session.risk", json!({"session": "r"})).unwrap();
    assert_eq!(risk["dirty"], json!(["?? new.txt"]));
    assert!(risk["unpushed"][0].as_str().unwrap().ends_with("local work"), "{risk}");

    let adopted = create(&mut conn, json!({"name": "mine", "path": h.folder("adopted"), "no_agent": true})).unwrap();
    std::fs::write(Path::new(adopted["path"].as_str().unwrap()).join("f.txt"), "x").unwrap();
    let info = conn.call("session.risk", json!({"session": "mine"})).unwrap();
    assert_eq!((info["owned"].as_bool(), info["dirty"].clone()), (Some(false), json!(["?? f.txt"])));
    assert_eq!(kind(&conn.call("session.risk", json!({"session": "nope"})).unwrap_err()), "not_found");
}

#[test]
fn recycle_refuses_a_checkout_with_work_in_it_until_forced() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    let view = create(&mut conn, json!({"name": "r", "remote": remote, "no_agent": true})).unwrap();
    let path = PathBuf::from(view["path"].as_str().unwrap());

    std::fs::write(path.join("wip.txt"), "x").unwrap();
    let error = conn.call("session.recycle", json!({"session": "r"})).unwrap_err();
    assert_eq!(kind(&error), "conflict");
    assert!(error["message"].as_str().unwrap().ends_with("has 1 changed file"), "{error}");
    assert_eq!(error["data"]["detail"]["dirty"], json!(["?? wip.txt"]));
    assert_eq!((error["data"]["detail"]["owned"].as_bool(), error["data"]["detail"]["branch"].as_str()), (Some(true), Some("main")));
    assert!(path.join("wip.txt").exists(), "a refused recycle changes nothing");
    assert_eq!(conn.call("session.show", json!({"session": "r"})).unwrap()["state"], "active");

    std::fs::remove_file(path.join("wip.txt")).unwrap();
    git(&path, &["commit", "-q", "--allow-empty", "-m", "unpushed one"]);
    let error = conn.call("session.recycle", json!({"session": "r"})).unwrap_err();
    assert_eq!(kind(&error), "conflict");
    assert_eq!(error["data"]["detail"]["unpushed"].as_array().unwrap().len(), 1);
    assert!(error["message"].as_str().unwrap().contains("1 unpushed commit"), "{error}");

    let recycled = conn.call("session.recycle", json!({"session": "r", "force": true})).unwrap();
    assert_eq!(recycled["state"], "recycled");
    assert_eq!(git_out(&path, &["log", "--oneline", "HEAD", "--not", "--remotes"]), "", "the clone is reset");
}

#[test]
fn a_stopped_session_can_be_recycled() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "s", "path": h.folder("w"), "no_agent": true}));
    conn.call("session.stop", json!({"session": id})).unwrap();
    assert_eq!(conn.call("session.recycle", json!({"session": id})).unwrap()["state"], "recycled");
    assert_eq!(kind(&conn.call("session.start", json!({"session": id})).unwrap_err()), "conflict");
    assert_eq!(kind(&conn.call("session.stop", json!({"session": id})).unwrap_err()), "conflict");
}

#[test]
fn deleting_a_full_clone_removes_its_folder_ends_its_terminals_and_frees_the_name() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let remote = origin(&h);
    let view = create(&mut conn, json!({"name": "gone soon", "remote": remote})).unwrap();
    let (id, path) = (view["id"].as_str().unwrap().to_owned(), PathBuf::from(view["path"].as_str().unwrap()));
    assert!(path.is_dir() && !h.fake.terminals().is_empty());
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();

    std::fs::write(path.join("wip.txt"), "x").unwrap();
    let refused = conn.call("session.delete", json!({"session": id})).unwrap_err();
    assert_eq!((kind(&refused), refused["data"]["detail"]["dirty"].clone()), ("conflict", json!(["?? wip.txt"])));
    assert!(path.join("wip.txt").exists() && !h.fake.terminals().is_empty(), "a refused delete changes nothing");

    let out = conn.call("session.delete", json!({"session": "gone soon", "force": true})).unwrap();
    assert_eq!(out, json!({"id": id, "removed": true}));
    assert!(!path.exists());
    assert!(h.fake.terminals().is_empty());
    assert_eq!(sub.event_matching(|kind, _| kind == "session.deleted"), json!({"id": id}));
    assert_eq!(kind(&conn.call("session.show", json!({"session": id})).unwrap_err()), "not_found");
    assert!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"].as_array().unwrap().is_empty());
    create(&mut conn, json!({"name": "gone soon", "path": h.folder("again"), "no_agent": true})).expect("the name is free");
}

#[test]
fn deleting_a_worktree_session_removes_the_worktree_and_its_branch_only() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    let one = create(&mut conn, json!({"name": "one", "remote": remote, "no_agent": true, "clone": "worktree"})).unwrap();
    let two = create(&mut conn, json!({"name": "two", "remote": remote, "no_agent": true, "clone": "worktree"})).unwrap();
    let (one_path, two_path) = (PathBuf::from(one["path"].as_str().unwrap()), PathBuf::from(two["path"].as_str().unwrap()));
    let base = PathBuf::from(git_out(&one_path, &["rev-parse", "--path-format=absolute", "--git-common-dir"]));
    let branch = one["branch"].as_str().unwrap().to_owned();
    git(&one_path, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);

    assert_eq!(kind(&conn.call("session.delete", json!({"session": "one"})).unwrap_err()), "conflict");
    assert_eq!(conn.call("session.delete", json!({"session": "one", "force": true})).unwrap()["removed"], true);
    assert!(!one_path.exists());
    assert_eq!(git_out(&base, &["branch", "--list", &branch]), "");
    assert!(two_path.join(".git").is_file(), "the other worktree stays");

    conn.call("session.stop", json!({"session": "two"})).unwrap();
    assert_eq!(conn.call("session.delete", json!({"session": "two"})).unwrap()["removed"], true, "a stopped session with nothing at risk needs no force");
    assert!(!two_path.exists());
}

#[test]
fn a_session_switches_branches_refusing_changed_files_and_its_delete_still_removes_only_the_branch_it_made() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    let made = create(&mut conn, json!({"name": "picker", "remote": remote, "no_agent": true, "clone": "worktree"})).unwrap();
    let path = PathBuf::from(made["path"].as_str().unwrap());
    let base = PathBuf::from(git_out(&path, &["rev-parse", "--path-format=absolute", "--git-common-dir"]));
    let own = made["branch"].as_str().unwrap().to_owned();

    let listed = conn.call("branch.list", json!({"session": "picker"})).unwrap();
    assert_eq!((listed["machine"].as_str(), listed["current"].as_str(), listed["dirty"].as_bool()), (Some("local"), Some(own.as_str()), Some(false)), "{listed}");
    assert!(listed["local"].as_array().unwrap().iter().any(|b| b == own.as_str()), "{listed}");
    assert_eq!(listed["prefix"], Value::Null, "no rule sets a branch template here");

    let bad = conn.call("branch.switch", json!({"session": "picker", "branch": "two words", "create": true})).unwrap_err();
    assert_eq!(kind(&bad), "invalid", "{bad}");
    std::fs::write(path.join("README.md"), "changed\n").unwrap();
    git(&path, &["add", "README.md"]);
    let switched = conn.call("branch.switch", json!({"session": "picker", "branch": "fix/picked", "create": true})).unwrap();
    assert_eq!(switched["branch"], "fix/picked", "a new branch takes the changes along: {switched}");
    assert_eq!(conn.call("session.show", json!({"session": "picker"})).unwrap()["branch"], "fix/picked");

    let refused = conn.call("branch.switch", json!({"session": "picker", "branch": own})).unwrap_err();
    assert_eq!(kind(&refused), "conflict", "{refused}");
    assert_eq!(git_out(&path, &["branch", "--show-current"]), "fix/picked", "a refused switch leaves the checkout where it was");
    git(&path, &["reset", "-q", "--hard"]);
    assert_eq!(conn.call("branch.switch", json!({"session": "picker", "branch": own})).unwrap()["branch"], own.as_str());

    assert_eq!(conn.call("session.delete", json!({"session": "picker"})).unwrap()["removed"], true);
    assert_eq!(git_out(&base, &["branch", "--list", &own]), "", "the branch the session was made on goes");
    assert_ne!(git_out(&base, &["branch", "--list", "fix/picked"]), "", "a branch the person switched to stays");
}

#[test]
fn deleting_an_adopted_folder_only_forgets_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("mine");
    std::fs::write(Path::new(&folder).join("work.txt"), "keep me").unwrap();
    git(Path::new(&folder), &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let id = create_id(&mut conn, json!({"name": "adopted", "path": folder}));

    let out = conn.call("session.delete", json!({"session": id})).unwrap();
    assert_eq!(out, json!({"id": id, "removed": false}), "no risk check and no removal for a folder the daemon did not make");
    assert!(Path::new(&folder).join("work.txt").exists());
    assert!(h.fake.terminals().is_empty());
    assert!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"].as_array().unwrap().is_empty());
}

#[test]
fn a_recycled_clone_can_be_deleted_too() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    let view = create(&mut conn, json!({"name": "r", "remote": remote, "no_agent": true})).unwrap();
    let path = PathBuf::from(view["path"].as_str().unwrap());
    conn.call("session.recycle", json!({"session": "r"})).unwrap();
    let out = conn.call("session.delete", json!({"session": view["id"]})).unwrap();
    assert_eq!(out["removed"], true);
    assert!(!path.exists());
    assert_eq!(kind(&conn.call("session.delete", json!({"session": view["id"]})).unwrap_err()), "not_found");
}

#[test]
fn bad_input_is_refused_before_any_work() {
    let h = Harness::start();
    let mut conn = h.conn();
    assert_eq!(kind(&create(&mut conn, json!({"name": "x"})).unwrap_err()), "invalid");
    assert_eq!(kind(&create(&mut conn, json!({"name": "x", "path": "/nope/not/here"})).unwrap_err()), "invalid");
    let folder = h.folder("w");
    assert_eq!(kind(&create(&mut conn, json!({"name": "x", "path": folder, "terminal": ["claude"]})).unwrap_err()), "invalid");
    assert_eq!(kind(&create(&mut conn, json!({"name": "x", "path": folder, "clone": "worktree"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("session.show", json!({"session": "nope"})).unwrap_err()), "not_found");
    assert!(h.fake.terminals().is_empty());
}

fn fake_repo(parent: &Path, name: &str, origin: &str) {
    let dir = parent.join(name).join(".git");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config"), format!("[remote \"origin\"]\n\turl = {origin}\n")).unwrap();
}

#[test]
fn repo_list_merges_config_roots_and_session_checkouts_and_follows_config_edits() {
    let h = Harness::start();
    let mut conn = h.conn();
    let roots = h.dir.path().join("roots");
    fake_repo(&roots, "app", "git@github.com:acme/app.git");
    fake_repo(&roots, "lib", "https://github.com/acme/lib");
    let config =
        json!({"workspaces": [roots.to_str().unwrap(), "/nonexistent/root"], "repos": [{"remote": "https://github.com/acme/app", "path": "/src/app"}, {"remote": "git@example.com:team/tool.git"}]});
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), config.to_string()).unwrap();

    let deadline = Instant::now() + TIMEOUT;
    let repos = loop {
        let repos = conn.call("repo.list", json!({})).unwrap()["repos"].clone();
        if repos.as_array().unwrap().len() == 3 || Instant::now() > deadline {
            break repos;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let summary: Vec<_> = repos.as_array().unwrap().iter().map(|r| (r["name"].as_str().unwrap(), r["source"].as_str().unwrap(), r["path"].as_str())).collect();
    assert_eq!(summary, [("acme/app", "config", Some("/src/app")), ("acme/lib", "workspace", Some(roots.join("lib").to_str().unwrap())), ("team/tool", "config", None)]);

    let folder = h.folder("work");
    create(&mut conn, json!({"name": "s", "path": folder})).unwrap();
    let repos = conn.call("repo.list", json!({})).unwrap()["repos"].clone();
    assert_eq!(repos[0]["name"], "work", "a session folder with no remote is listed and used last: {repos}");
    assert!(repos[0]["last_used"].is_string());
    assert_eq!(repos[0]["source"], "session");
}

#[test]
fn repos_and_sessions_name_their_machine_and_other_machines_are_unavailable() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("work");
    let view = create(&mut conn, json!({"name": "s", "path": folder, "machine": "local"})).unwrap();
    assert_eq!(view["machine"], "local");
    let repos = conn.call("repo.list", json!({})).unwrap()["repos"].clone();
    assert!(repos.as_array().unwrap().iter().all(|r| r["machine"] == "local"), "{repos}");
    assert_eq!(kind(&conn.call("repo.list", json!({"machine": "box"})).unwrap_err()), "not_found", "a machine core does not list is not an empty list");
    assert_eq!(kind(&create(&mut conn, json!({"name": "t", "path": folder, "machine": "box"})).unwrap_err()), "unavailable");
}

#[test]
fn daemon_json_edits_apply_live_and_a_bad_edit_keeps_the_last_good_config() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let reply = sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    assert_eq!(reply["snapshot"]["config"], json!({"file": "daemon.json", "error": null}));

    let roots = h.dir.path().join("roots");
    fake_repo(&roots, "app", "git@github.com:acme/app.git");
    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, json!({"workspaces": [roots.to_str().unwrap()]}).to_string()).unwrap();
    let changed = sub.event_matching(|kind, _| kind == "config.changed");
    assert_eq!(changed["error"], Value::Null);
    assert_eq!(conn.call("repo.list", json!({})).unwrap()["repos"][0]["name"], "acme/app", "applied without a restart");

    std::fs::write(&file, r#"{"workspaces": "not a list"}"#).unwrap();
    let invalid = sub.event_matching(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("daemon.json"), "{invalid}");
    assert!(std::fs::read_to_string(h.paths.config_home.join("daemon.error")).unwrap().contains("daemon.json"));
    assert_eq!(conn.call("repo.list", json!({})).unwrap()["repos"][0]["name"], "acme/app", "the last good config stays");

    std::fs::write(&file, "{}").unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    assert!(!h.paths.config_home.join("daemon.error").exists());
    assert_eq!(conn.call("repo.list", json!({})).unwrap()["repos"], json!([]));
}

/// A release server that is a folder: `<root>/download/channels/<channel>.json` and the files its manifests name by absolute path.
struct ReleaseFolder(PathBuf);

impl ReleaseSource for ReleaseFolder {
    fn base(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }

    fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        std::fs::read(url).map_err(|e| format!("{url}: {e}"))
    }
}

fn own_release_platform() -> String {
    let os = if cfg!(target_os = "macos") { "macos" } else { "linux" };
    let arch = if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" };
    format!("{os}-{arch}")
}

fn sha256_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// A `ktrl` that prints its version, for `--version`.
fn fake_ktrl(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho \"ktrl {version}\"\n").into_bytes()
}

impl Harness {
    /// Publishes `bytes` as the ktrl build for this platform on `channel`, at `version`. `sha256` replaces the right sum when given.
    fn publish_channel(&self, channel: &str, version: &str, bytes: &[u8], sha256: Option<&str>) {
        let root = self.paths.data_home.join("releases");
        let build = root.join(format!("build-{channel}-{version}"));
        std::fs::create_dir_all(root.join("download/channels")).unwrap();
        std::fs::write(&build, bytes).unwrap();
        let manifest = json!({
            "version": version,
            "ktrl": { own_release_platform(): { "url": build.to_str().unwrap(), "sha256": sha256.map_or_else(|| sha256_of(bytes), str::to_owned) } },
        });
        std::fs::write(root.join(format!("download/channels/{channel}.json")), manifest.to_string()).unwrap();
    }

    fn installed(&self, version: &str) -> PathBuf {
        self.paths.data_home.join("bin").join(format!("ktrl-{version}"))
    }

    fn local_ktrl(&self) -> PathBuf {
        self.paths.data_home.join("local-bin/ktrl")
    }
}

fn newer() -> &'static str {
    "999.0.0"
}

#[test]
fn daemon_update_installs_a_newer_channel_build_and_repoints_the_link() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.publish_channel("stable", newer(), &fake_ktrl(newer()), None);
    let old = h.paths.data_home.join("old-ktrl");
    std::fs::write(&old, "old").unwrap();
    std::fs::create_dir_all(h.local_ktrl().parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&old, h.local_ktrl()).unwrap();

    let out = conn.call("daemon.update", json!({})).unwrap();
    assert_eq!(out["status"], "updated", "{out}");
    assert_eq!((out["machine"].clone(), out["channel"].clone(), out["available"].clone()), (json!("local"), json!("stable"), json!(newer())));
    assert_eq!(out["current"], env!("CARGO_PKG_VERSION"));
    assert_eq!(out["path"], h.installed(newer()).to_str().unwrap());
    assert_eq!(out["linked"], h.local_ktrl().to_str().unwrap());
    assert!(out["note"].as_str().unwrap().contains("next ktrl call"), "{out}");
    assert_eq!(std::fs::read_link(h.local_ktrl()).unwrap(), h.installed(newer()), "the link moved");
    assert_eq!(std::fs::read(h.installed(newer())).unwrap(), fake_ktrl(newer()));
    let leftovers: Vec<_> = std::fs::read_dir(h.paths.data_home.join("bin")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers.len(), 1, "no part file stays: {leftovers:?}");
}

#[test]
fn daemon_update_creates_a_missing_link_and_leaves_a_regular_file_alone() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.publish_channel("stable", newer(), &fake_ktrl(newer()), None);
    let out = conn.call("daemon.update", json!({})).unwrap();
    assert_eq!(std::fs::read_link(h.local_ktrl()).unwrap(), h.installed(newer()), "{out}");

    std::fs::remove_file(h.local_ktrl()).unwrap();
    std::fs::write(h.local_ktrl(), "mine").unwrap();
    std::fs::remove_file(h.installed(newer())).unwrap();
    let out = conn.call("daemon.update", json!({})).unwrap();
    assert_eq!((out["status"].clone(), out["linked"].clone()), (json!("updated"), Value::Null), "{out}");
    assert_eq!(std::fs::read_to_string(h.local_ktrl()).unwrap(), "mine");
    assert!(out["note"].as_str().unwrap().contains(h.local_ktrl().to_str().unwrap()), "{out}");
    assert!(h.installed(newer()).exists());
}

#[test]
fn daemon_update_never_installs_the_same_or_an_older_version() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.publish_channel("stable", env!("CARGO_PKG_VERSION"), &fake_ktrl(env!("CARGO_PKG_VERSION")), None);
    let same = conn.call("daemon.update", json!({})).unwrap();
    assert_eq!((same["status"].clone(), same["path"].clone(), same["linked"].clone()), (json!("up_to_date"), Value::Null, Value::Null), "{same}");

    h.publish_channel("stable", "0.0.1", &fake_ktrl("0.0.1"), None);
    let older = conn.call("daemon.update", json!({})).unwrap();
    assert_eq!((older["status"].clone(), older["available"].clone()), (json!("ahead"), json!("0.0.1")), "{older}");
    assert!(!h.paths.data_home.join("bin").exists(), "nothing was installed");
    assert!(std::fs::symlink_metadata(h.local_ktrl()).is_err(), "no link was made");
}

#[test]
fn daemon_update_refuses_a_wrong_sha256_and_leaves_no_part_file() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.publish_channel("stable", newer(), &fake_ktrl(newer()), Some(&"0".repeat(64)));
    let error = conn.call("daemon.update", json!({})).unwrap_err();
    assert!(error["message"].as_str().unwrap().contains("sha256"), "{error}");
    let left: Vec<_> = std::fs::read_dir(h.paths.data_home.join("bin")).map(|d| d.map(|e| e.unwrap().file_name()).collect()).unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
    assert!(std::fs::symlink_metadata(h.local_ktrl()).is_err());
}

#[test]
fn daemon_update_refuses_a_build_that_does_not_run_as_its_version() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.publish_channel("stable", newer(), &fake_ktrl("1.2.3"), None);
    let error = conn.call("daemon.update", json!({})).unwrap_err();
    assert!(error["message"].as_str().unwrap().contains("did not run as"), "{error}");
    assert!(!h.installed(newer()).exists());
    let left: Vec<_> = std::fs::read_dir(h.paths.data_home.join("bin")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn daemon_update_channel_is_written_to_daemon_json_with_the_rest_kept() {
    let h = Harness::start();
    let mut conn = h.conn();
    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, "{\"max_idle_clones\": 7}\n").unwrap();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    h.publish_channel("stable", env!("CARGO_PKG_VERSION"), &fake_ktrl(env!("CARGO_PKG_VERSION")), None);
    h.publish_channel("dev", newer(), &fake_ktrl(newer()), None);

    let out = conn.call("daemon.update", json!({"channel": "dev"})).unwrap();
    assert_eq!((out["channel"].clone(), out["status"].clone()), (json!("dev"), json!("updated")), "{out}");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written, json!({"max_idle_clones": 7, "updates": {"channel": "dev"}}));
    let next = conn.call("daemon.update", json!({})).unwrap();
    assert_eq!(next["channel"], "dev", "the choice stays: {next}");
}

#[test]
fn daemon_update_refuses_a_machine_that_is_not_local_and_an_app_owned_daemon() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.publish_channel("stable", newer(), &fake_ktrl(newer()), None);
    let other = conn.call("daemon.update", json!({"machine": "box"})).unwrap_err();
    assert_eq!(kind(&other), "invalid");
    assert!(other["message"].as_str().unwrap().contains("ktrl machine update box"), "{other}");

    let mut app = Conn::connect(&h.paths.socket);
    app.call("hello", json!({"client": "ktrlr 0.0.1", "channel": "stable"})).unwrap();
    let owned = conn.call("daemon.update", json!({})).unwrap_err();
    assert!(owned["message"].as_str().unwrap().contains("app owns its daemon"), "{owned}");
    assert!(!h.paths.data_home.join("bin").exists());
}

#[test]
fn updates_channel_in_daemon_json_reloads_live_and_a_bad_value_keeps_the_last_good_one() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    h.publish_channel("stable", env!("CARGO_PKG_VERSION"), &fake_ktrl(env!("CARGO_PKG_VERSION")), None);
    h.publish_channel("dev", "0.0.1", &fake_ktrl("0.0.1"), None);
    let seen = |conn: &mut Conn| {
        let out = conn.call("daemon.update", json!({})).unwrap();
        (out["channel"].as_str().unwrap().to_owned(), out["status"].as_str().unwrap().to_owned())
    };
    assert_eq!(seen(&mut conn), ("stable".into(), "up_to_date".into()), "a missing key means stable");

    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, r#"{"updates": {"channel": "dev"}}"#).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    assert_eq!(seen(&mut conn), ("dev".into(), "ahead".into()), "applied without a restart");

    std::fs::write(&file, r#"{"updates": {"channel": "beta"}}"#).unwrap();
    let invalid = sub.event_matching(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("beta"), "{invalid}");
    assert!(std::fs::read_to_string(h.paths.config_home.join("daemon.error")).unwrap().contains("beta"));
    assert_eq!(seen(&mut conn).0, "dev", "the last good config stays");

    std::fs::write(&file, "{}").unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    assert_eq!(seen(&mut conn).0, "stable");
}

#[test]
fn daemon_paths_lists_every_group_with_sizes_and_missing_files() {
    let h = Harness::start();
    let mut conn = h.conn();
    let paths = conn.call("daemon.paths", json!({})).unwrap();
    assert_eq!(paths["machine"], "local");
    assert_eq!(paths["version"], env!("CARGO_PKG_VERSION"));
    let groups: Vec<&str> = paths["groups"].as_array().unwrap().iter().map(|g| g["id"].as_str().unwrap()).collect();
    assert_eq!(groups, ["binaries", "config", "data", "runtime", "roots"]);
    let row = |group: &str, label: &str| -> Value {
        let group = paths["groups"].as_array().unwrap().iter().find(|g| g["id"] == group).unwrap();
        group["rows"].as_array().unwrap().iter().find(|r| r["label"] == label).unwrap_or_else(|| panic!("no row {label} in {group}")).clone()
    };

    let sessions = row("data", "sessions.db");
    assert_eq!((sessions["kind"].clone(), sessions["exists"].clone()), (json!("database"), json!(true)), "{sessions}");
    assert!(sessions["size"].as_u64().unwrap() > 0, "{sessions}");
    assert_eq!(sessions["path"], h.paths.data_home.join("sessions.db").to_str().unwrap());
    assert_eq!(row("data", "Data folder")["path"], h.paths.data_home.to_str().unwrap());
    assert_eq!(row("runtime", "Socket")["kind"], "socket");

    let missing = row("config", "actions.yml");
    assert_eq!((missing["exists"].clone(), missing["size"].clone()), (json!(false), Value::Null), "{missing}");
    assert_eq!(missing["path"], h.paths.config_home.join("actions.yml").to_str().unwrap());
    assert_eq!(row("binaries", "ktrl")["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn finished_tasks_archive_by_hand_and_after_tasks_archive_after_which_reloads_live() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config", "tasks"]})).unwrap();
    let ids = |conn: &mut Conn, params: Value| conn.call("task.list", params).unwrap()["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();

    let open = conn.call("task.create", json!({"title": "open", "type": "epic"})).unwrap()["id"].as_str().unwrap().to_owned();
    assert_eq!(kind(&conn.call("task.archive", json!({"id": open})).unwrap_err()), "invalid", "only finished work archives");
    conn.call("task.update", json!({"id": open, "status": "done"})).unwrap();
    let archived = conn.call("task.archive", json!({"id": open})).unwrap();
    assert!(archived["archived_at"].is_string(), "{archived}");
    sub.event_matching(|kind, data| kind == "task.updated" && data["id"] == open.as_str() && data["archived_at"].is_string());
    assert!(!ids(&mut conn, json!({"status": "all"})).contains(&open), "archived items leave the default list");
    assert!(ids(&mut conn, json!({"status": "all", "archived": true})).contains(&open));
    let restored = conn.call("task.restore", json!({"id": open})).unwrap();
    assert!(restored.get("archived_at").is_none(), "{restored}");

    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, json!({"tasks": {"archive_after": "soon"}}).to_string()).unwrap();
    let invalid = sub.event_matching(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("archive_after"), "{invalid}");

    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(&file, json!({"tasks": {"archive_after": "1s"}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    sub.event_matching(|kind, data| kind == "task.updated" && data["id"] == open.as_str() && data["archived_at"].is_string());
}

/// Turns the conversation view on for every agent that has one: terminals are the default.
#[test]
fn agent_wiring_edits_apply_to_the_next_session_start() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    let agent_line = |conn: &mut Conn, name: &str| {
        let view = create(conn, json!({"name": name, "path": h.folder(name), "agent": "claude"})).unwrap();
        let id = bare(view["id"].as_str().unwrap()).to_owned();
        h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent" && t.labels["ktrlr.space"] == id).unwrap().argv.join(" ")
    };

    std::fs::write(&file, json!({"agent_wiring": {"claude": {"mcp": true, "skills": true}}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    let plugin = h.paths.data_home.join("wiring/claude");
    let loads = |line: &str, dir: &std::path::Path| line.split_whitespace().collect::<Vec<_>>().windows(2).any(|w| w[0] == "--plugin-dir" && w[1] == dir.to_string_lossy());
    assert!(loads(&agent_line(&mut conn, "one"), &plugin), "applied without a restart");
    assert!(plugin.join(".mcp.json").is_file() && plugin.join("skills/ktrlr-mcp/SKILL.md").is_file());

    std::fs::write(&file, "{}").unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    let two = agent_line(&mut conn, "two");
    assert!(!loads(&two, &plugin), "turned off live");
    assert!(loads(&two, &h.paths.data_home.join("wiring/claude-session")), "the session plugin is not the wiring's to turn off: {two}");
}

#[test]
fn an_async_create_answers_creating_then_becomes_active_with_its_run() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let folder = h.folder("w");

    let view = conn.call("session.create", json!({"name": "async", "path": folder, "no_agent": true})).unwrap();
    assert_eq!((view["state"].as_str(), view["terminals"].as_array().unwrap().len()), (Some("creating"), 0));
    let (id, run_id) = (view["id"].as_str().unwrap().to_owned(), view["run_id"].as_str().expect("the run is named at once").to_owned());

    let created = sub.event_matching(|kind, data| kind == "session.created" && data["id"] == id.as_str());
    assert_eq!((created["state"].as_str(), created["run_id"].as_str()), (Some("creating"), Some(run_id.as_str())));
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["state"] == "active");

    let detail = wait_for_run(&mut conn, &run_id);
    assert_eq!((detail["run"]["kind"].as_str(), detail["run"]["status"].as_str(), detail["run"]["links"]["session_id"].as_str()), (Some("session.create"), Some("succeeded"), Some(id.as_str())));
    assert_eq!(step_titles(&detail), ["Start terminals"]);
    assert!(log_lines(&mut conn, &run_id).contains(&"system: started terminal shell".to_owned()));
    let shown = conn.call("session.show", json!({"session": "async"})).unwrap();
    assert_eq!((shown["state"].as_str(), shown["run_id"].as_str(), names(&shown).len()), (Some("active"), Some(run_id.as_str()), 1));
}

#[test]
fn a_creating_session_keeps_its_name_refuses_lifecycle_ops_and_a_cancel_fails_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.fake.hold.store(true, Ordering::SeqCst);
    let view = conn.call("session.create", json!({"name": "slow", "path": h.folder("w"), "no_agent": true})).unwrap();
    let (id, run_id) = (view["id"].as_str().unwrap().to_owned(), view["run_id"].as_str().unwrap().to_owned());

    assert_eq!(kind(&conn.call("session.create", json!({"name": "SLOW", "path": h.folder("o")})).unwrap_err()), "conflict");
    for op in ["session.stop", "session.start", "session.recycle"] {
        assert_eq!(kind(&conn.call(op, json!({"session": "slow"})).unwrap_err()), "conflict", "{op}");
    }
    assert_eq!(kind(&conn.call("session.open", json!({"session": "slow", "terminal": "shell"})).unwrap_err()), "conflict", "session.open");
    let refused = conn.call("session.delete", json!({"session": id})).unwrap_err();
    assert_eq!(kind(&refused), "conflict");
    assert!(refused["data"]["hint"].as_str().unwrap().contains(bare(&run_id)), "{refused}");
    let listed = conn.call("session.list", json!({})).unwrap();
    assert_eq!(listed["sessions"][0]["state"], "creating");
    assert_eq!(conn.call("session.list", json!({"state": "creating"})).unwrap()["sessions"].as_array().unwrap().len(), 1);

    conn.call("run.cancel", json!({"run": run_id})).unwrap();
    h.fake.hold.store(false, Ordering::SeqCst);
    wait_for_state(&mut conn, "slow", "failed");
    assert_eq!(wait_for_run(&mut conn, &run_id)["run"]["status"], "cancelled");
    assert!(h.fake.terminals().is_empty(), "the terminals a cancelled create started are ended");
    assert_eq!(kind(&conn.call("session.create", json!({"name": "slow", "path": h.folder("p")})).unwrap_err()), "conflict", "a failed session keeps its name");
}

#[test]
fn a_bad_remote_fails_the_session_with_the_git_output_and_a_retry_after_the_fix_makes_it_active() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = h.dir.path().join("origin.git").to_string_lossy().into_owned();

    let error = create(&mut conn, json!({"name": "late", "remote": remote, "no_agent": true})).unwrap_err();
    assert_eq!(kind(&error), "unavailable", "wait answers the create's own error");
    let failed = conn.call("session.show", json!({"session": "late"})).unwrap();
    assert_eq!(failed["state"], "failed");
    let run_id = failed["run_id"].as_str().unwrap().to_owned();
    let detail = conn.call("run.show", json!({"run": run_id})).unwrap();
    assert_eq!((detail["run"]["status"].as_str(), step_titles(&detail), detail["steps"][0]["status"].as_str()), (Some("failed"), vec!["Clone"], Some("failed")));
    let headline = detail["run"]["error"].as_str().unwrap();
    assert!(headline.starts_with("fatal:") && !headline.contains("git clone") && !headline.contains('\n'), "the headline is git's last stderr line: {detail}");
    let log = log_lines(&mut conn, &run_id);
    assert!(log.iter().any(|l| l.starts_with("system: the run failed: ") && l.contains("git clone") && l.contains(headline)), "the full chain is in the log: {log:?}");
    assert_eq!(log.iter().filter(|l| l.contains("Clone")).count(), 0, "the step title is not repeated in the log: {log:?}");
    assert!(log.iter().any(|l| l.starts_with("system: $ git clone")), "{log:?}");
    assert!(log.iter().any(|l| l.starts_with("stderr: ")), "git's own output is in the log: {log:?}");

    assert_eq!(kind(&create(&mut conn, json!({"name": "late", "path": h.folder("w")})).unwrap_err()), "conflict", "a failed session keeps its name");
    assert_eq!(conn.call("session.list", json!({})).unwrap()["sessions"][0]["state"], "failed");
    assert_eq!(conn.call("session.list", json!({"state": "failed"})).unwrap()["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(kind(&conn.call("session.recycle", json!({"session": "late"})).unwrap_err()), "conflict");

    let created = origin(&h);
    assert_eq!(created, remote);
    let path = PathBuf::from(failed["path"].as_str().unwrap());
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("junk.txt"), "left by the failed attempt").unwrap();

    let retried = conn.call("run.retry", json!({"run": run_id})).unwrap();
    let new_run = retried["run"]["id"].as_str().unwrap().to_owned();
    assert_ne!(new_run, run_id);
    assert_eq!(retried["run"]["links"]["retry_of"], run_id.as_str());
    let active = wait_for_state(&mut conn, "late", "active");
    assert_eq!(active["run_id"].as_str(), Some(new_run.as_str()));
    let detail = wait_for_run(&mut conn, &new_run);
    assert_eq!((detail["run"]["status"].as_str(), step_titles(&detail)), (Some("succeeded"), vec!["Clone", "Start terminals"]));
    assert!(log_lines(&mut conn, &new_run).iter().any(|l| l.contains("removing the incomplete checkout")));
    assert!(path.join(".git").is_dir() && !path.join("junk.txt").exists());
    assert_eq!(kind(&conn.call("run.retry", json!({"run": run_id})).unwrap_err()), "conflict", "only a failed session starts its create again");
}

/// t-mgc4fntk: a failed create is a draft: its remote can change, and a retry clones the new one.
#[test]
fn a_failed_create_takes_a_new_remote_and_a_retry_clones_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let good = origin(&h);
    let typo = h.dir.path().join("orgin.git").to_string_lossy().into_owned();
    assert_eq!(kind(&create(&mut conn, json!({"name": "typo", "remote": typo, "no_agent": true})).unwrap_err()), "unavailable");
    let failed = conn.call("session.show", json!({"session": "typo"})).unwrap();
    let old_path = PathBuf::from(failed["path"].as_str().unwrap());
    std::fs::create_dir_all(&old_path).unwrap();
    std::fs::write(old_path.join("junk.txt"), "left by the failed attempt").unwrap();

    assert_eq!(kind(&conn.call("session.update", json!({"id": failed["id"], "remote": "  "})).unwrap_err()), "invalid");
    let edited = conn.call("session.update", json!({"id": failed["id"], "remote": good})).unwrap();
    assert_eq!((edited["state"].as_str(), edited["remote"].as_str()), (Some("failed"), Some(good.as_str())), "{edited}");
    let new_path = PathBuf::from(edited["path"].as_str().unwrap());
    assert!(new_path.file_name().unwrap().to_str().unwrap().starts_with("origin-"), "the path is named for the new repo: {edited}");
    assert!(!old_path.exists(), "the failed attempt's checkout is gone");

    let retried = conn.call("run.retry", json!({"run": failed["run_id"]})).unwrap();
    let active = wait_for_state(&mut conn, "typo", "active");
    assert_eq!(active["run_id"], retried["run"]["id"]);
    assert!(new_path.join(".git").is_dir(), "the retry cloned the new remote");
    assert_eq!(kind(&conn.call("session.update", json!({"id": failed["id"], "remote": typo})).unwrap_err()), "conflict", "only a failed create changes its remote");

    let folder = h.folder("mine");
    let adopted = create(&mut conn, json!({"name": "mine", "path": folder, "no_agent": true})).unwrap();
    assert_eq!(kind(&conn.call("session.update", json!({"id": adopted["id"], "remote": good})).unwrap_err()), "invalid", "a folder of its own clones nothing");
}

#[test]
fn a_session_left_creating_by_an_earlier_daemon_is_failed_and_a_failed_one_is_deleted_with_its_partial_checkout() {
    let partial = std::cell::RefCell::new(PathBuf::new());
    let h = Harness::start_seeded(|paths, store| {
        let dir = paths.data_home.join("repos/app-abc123");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("half.txt"), "x").unwrap();
        *partial.borrow_mut() = dir.clone();
        let make = |id: &str, name: &str, state: sessions::State, path: &Path, owned: bool| {
            let mut s = sessions::new_session(id.into(), name.into(), path.to_string_lossy().into_owned(), "git@example.com:a/app.git".into(), owned, Default::default(), sessions::Timestamp(1));
            s.state = state;
            s
        };
        store.save(&make("s-mid", "Midway", sessions::State::Creating, &paths.data_home.join("repos/none"), true)).unwrap();
        store.save(&make("s-bad", "Broken", sessions::State::Failed, &dir, true)).unwrap();
    });
    let mut conn = h.conn();
    assert_eq!(conn.call("session.show", json!({"session": "Midway"})).unwrap()["state"], "failed");
    assert_eq!(kind(&conn.call("session.open", json!({"session": "Midway", "terminal": "shell"})).unwrap_err()), "conflict", "a failed session opens nothing");
    let snapshot = h.conn().call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    assert_eq!(snapshot["snapshot"]["sessions"].as_array().unwrap().len(), 2, "creating and failed sessions are in the snapshot");

    let out = conn.call("session.delete", json!({"session": "Broken"})).unwrap();
    assert_eq!(out, json!({"id": "local/s-bad", "removed": true}));
    assert!(!partial.borrow().exists());
    assert_eq!(kind(&conn.call("session.show", json!({"session": "s-bad"})).unwrap_err()), "not_found");
    create(&mut conn, json!({"name": "Broken", "path": h.folder("w"), "no_agent": true})).expect("the name is free");
}

#[test]
fn recycling_is_a_run_with_steps_and_a_failed_one_leaves_the_run_to_read() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);

    let clone = create(&mut conn, json!({"name": "c", "remote": remote, "no_agent": true})).unwrap();
    let recycled = conn.call("session.recycle", json!({"session": "c"})).unwrap();
    assert_eq!(recycled["state"], "recycled");
    let run_id = recycled["run_id"].as_str().expect("the recycle run").to_owned();
    assert_ne!(Some(run_id.as_str()), clone["run_id"].as_str());
    let detail = wait_for_run(&mut conn, &run_id);
    assert_eq!((detail["run"]["kind"].as_str(), detail["run"]["status"].as_str(), detail["run"]["links"]["session_id"].as_str()), (Some("session.recycle"), Some("succeeded"), clone["id"].as_str()));
    assert_eq!(step_titles(&detail), ["Stop terminals", "Reset clone", "Cap idle clones"]);
    let log = log_lines(&mut conn, &run_id);
    assert!(log.contains(&"system: $ git fetch origin".to_owned()) || log.iter().any(|l| l.contains("git -C") && l.contains("fetch origin")), "{log:?}");

    let tree = create(&mut conn, json!({"name": "t", "remote": remote, "no_agent": true, "clone": "worktree"})).unwrap();
    let recycled = conn.call("session.recycle", json!({"session": "t"})).unwrap();
    assert_eq!(step_titles(&wait_for_run(&mut conn, recycled["run_id"].as_str().unwrap())), ["Stop terminals", "Remove worktree"]);
    assert_ne!(tree["run_id"], recycled["run_id"]);

    let folder = create(&mut conn, json!({"name": "f", "path": h.folder("w"), "no_agent": true})).unwrap();
    let recycled = conn.call("session.recycle", json!({"session": "f"})).unwrap();
    assert_eq!(step_titles(&wait_for_run(&mut conn, recycled["run_id"].as_str().unwrap())), ["Stop terminals"]);
    assert_eq!(recycled["id"], folder["id"]);

    let broken = create(&mut conn, json!({"name": "b", "remote": remote, "no_agent": true})).unwrap();
    std::fs::remove_dir_all(Path::new(broken["path"].as_str().unwrap()).join(".git")).unwrap();
    let error = conn.call("session.recycle", json!({"session": "b"})).unwrap_err();
    assert_eq!(kind(&error), "conflict");
    let failed = conn.call("run.list", json!({"session": broken["id"], "kind": "session.recycle"})).unwrap();
    assert_eq!(failed["runs"][0]["status"], "failed");
    assert_eq!(conn.call("session.show", json!({"session": broken["id"]})).unwrap()["state"], "corrupted");
}

#[test]
fn two_async_creates_never_take_the_same_recycled_clone() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    create(&mut conn, json!({"name": "first", "remote": remote, "no_agent": true})).unwrap();
    let recycled = conn.call("session.recycle", json!({"session": "first"})).unwrap();
    let reusable = recycled["path"].as_str().unwrap().to_owned();

    let one = conn.call("session.create", json!({"name": "one", "remote": remote, "no_agent": true})).unwrap();
    let two = conn.call("session.create", json!({"name": "two", "remote": remote, "no_agent": true})).unwrap();
    assert_ne!(one["path"], two["path"]);
    assert!(one["path"] == reusable.as_str() || two["path"] == reusable.as_str(), "one of them reuses the recycled clone");
    wait_for_state(&mut conn, "one", "active");
    wait_for_state(&mut conn, "two", "active");
}

fn statuses(answer: &Value) -> Vec<&str> {
    answer["results"].as_array().unwrap().iter().map(|r| r["status"].as_str().unwrap()).collect()
}

fn missing_remote(h: &Harness, name: &str) -> String {
    h.dir.path().join(name).to_string_lossy().into_owned()
}

#[test]
fn a_list_create_answers_once_accepted_and_runs_as_one_batch_with_a_step_per_session() {
    let h = Harness::start();
    let mut conn = h.conn();
    let sessions: Vec<Value> = ["a", "b", "c"].iter().map(|n| json!({"name": n, "path": h.folder(&format!("w-{n}")), "no_agent": true})).collect();

    let answer = conn.call("session.create", json!({"sessions": sessions})).unwrap();
    let batch_id = answer["batch_id"].as_str().unwrap().to_owned();
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results.iter().map(|r| r["index"].as_u64().unwrap()).collect::<Vec<_>>(), [0, 1, 2]);
    assert_eq!(results.iter().map(|r| r["name"].as_str().unwrap()).collect::<Vec<_>>(), ["a", "b", "c"]);
    assert!(results.iter().all(|r| r["run_id"].is_string() && r["session"]["id"].is_string()), "{answer}");

    let detail = wait_for_run(&mut conn, &batch_id);
    assert_eq!((detail["run"]["kind"].as_str(), detail["run"]["status"].as_str(), detail["run"]["title"].as_str()), (Some("session.batch"), Some("succeeded"), Some("Create 3 sessions")));
    assert_eq!(step_titles(&detail), ["Create a", "Create b", "Create c"]);
    assert!(detail["steps"].as_array().unwrap().iter().all(|s| s["status"] == "succeeded"));
    let log = log_lines(&mut conn, &batch_id);
    assert!(log.iter().any(|l| l.contains(bare(results[1]["session"]["id"].as_str().unwrap())) && l.contains(bare(results[1]["run_id"].as_str().unwrap()))), "{log:?}");

    for name in ["a", "b", "c"] {
        assert_eq!(wait_for_state(&mut conn, name, "active")["state"], "active");
    }
    let listed = conn.call("run.list", json!({"batch": batch_id})).unwrap();
    let mut run_ids: Vec<&str> = listed["runs"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
    run_ids.sort_unstable();
    let mut expected: Vec<&str> = results.iter().map(|r| r["run_id"].as_str().unwrap()).collect();
    expected.sort_unstable();
    assert_eq!(run_ids, expected);
    assert!(listed["runs"].as_array().unwrap().iter().all(|r| r["kind"] == "session.create" && r["links"]["batch_id"] == batch_id.as_str()));
    assert_eq!(conn.call("run.list", json!({"batch": "r-nope"})).unwrap()["runs"], json!([]));
    assert_eq!(conn.call("session.show", json!({"session": "b"})).unwrap()["run_id"], results[1]["run_id"]);
}

#[test]
fn a_list_with_a_bad_entry_creates_nothing_and_names_the_bad_indexes() {
    let h = Harness::start();
    let mut conn = h.conn();
    let taken = create(&mut conn, json!({"name": "Taken", "path": h.folder("t"), "no_agent": true})).unwrap();
    assert_eq!(taken["state"], "active");
    let before = conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().len();
    let runs_before = conn.call("run.list", json!({})).unwrap()["runs"].as_array().unwrap().len();

    let bad_lists = [
        (json!([{"name": "one", "path": h.folder("a")}, {"name": "ONE", "path": h.folder("b")}, {"name": "two", "path": h.folder("c")}]), vec![1]),
        (json!([{"name": "one", "path": h.folder("d")}, {"name": "two"}, {"name": "three", "path": "/nope/not/here"}, {"name": "taken", "path": h.folder("e")}]), vec![1, 2, 3]),
    ];
    for (sessions, indexes) in bad_lists {
        let error = conn.call("session.create", json!({"sessions": sessions})).unwrap_err();
        assert_eq!(kind(&error), "invalid", "{error}");
        let listed: Vec<u64> = error["data"]["detail"].as_array().unwrap().iter().map(|d| d["index"].as_u64().unwrap()).collect();
        assert_eq!(listed, indexes, "{error}");
        assert!(error["data"]["detail"][0]["error"].is_string());
    }
    assert_eq!(conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().len(), before, "no session was made");
    assert_eq!(conn.call("run.list", json!({})).unwrap()["runs"].as_array().unwrap().len(), runs_before, "no run was made");
    assert_eq!(h.fake.terminals().len(), 1);

    let mixed = conn.call("session.create", json!({"name": "x", "sessions": [{"name": "y", "path": h.folder("f")}]})).unwrap_err();
    assert_eq!(kind(&mixed), "invalid");
    assert_eq!(kind(&conn.call("session.create", json!({"sessions": []})).unwrap_err()), "invalid");
}

#[test]
fn a_batch_stops_after_three_failures_and_skips_the_rest() {
    let h = Harness::start();
    let mut conn = h.conn();
    let sessions: Vec<Value> = (0..5).map(|i| json!({"name": format!("s{i}"), "remote": missing_remote(&h, &format!("origin{i}.git")), "no_agent": true})).collect();

    let answer = conn.call("session.create", json!({"sessions": sessions, "wait": true})).unwrap();
    assert_eq!(statuses(&answer), ["failed", "failed", "failed", "skipped", "skipped"], "{answer}");
    let results = answer["results"].as_array().unwrap();
    assert!(results[0]["error"].as_str().unwrap().starts_with("fatal:"), "{answer}");
    assert_eq!(results[3]["error"], "skipped: the batch stopped after 3 failures");

    let batch_id = answer["batch_id"].as_str().unwrap();
    let detail = conn.call("run.show", json!({"run": batch_id})).unwrap();
    assert_eq!(detail["run"]["status"], "failed");
    let step_statuses: Vec<&str> = detail["steps"].as_array().unwrap().iter().map(|s| s["status"].as_str().unwrap()).collect();
    assert_eq!(step_statuses, ["failed", "failed", "failed", "skipped", "skipped"]);

    for result in &results[3..] {
        let shown = conn.call("session.show", json!({"session": result["session"]["id"]})).unwrap();
        assert_eq!(shown["state"], "failed");
        let run = conn.call("run.show", json!({"run": result["run_id"]})).unwrap();
        assert_eq!((run["run"]["status"].as_str(), step_titles(&run), run["steps"][0]["status"].as_str()), (Some("cancelled"), vec!["Skipped"], Some("skipped")));
    }
    let failed = conn.call("run.list", json!({"batch": batch_id, "status": "failed"})).unwrap();
    assert_eq!(failed["runs"].as_array().unwrap().len(), 3);
}

#[test]
fn a_batch_keeps_going_past_a_failure_and_reports_each_result() {
    let h = Harness::start();
    let mut conn = h.conn();
    let sessions = json!([
        {"name": "good1", "path": h.folder("g1"), "no_agent": true},
        {"name": "bad", "remote": missing_remote(&h, "nowhere.git"), "no_agent": true},
        {"name": "good2", "path": h.folder("g2"), "no_agent": true},
    ]);

    let answer = conn.call("session.create", json!({"sessions": sessions, "wait": true})).unwrap();
    assert_eq!(statuses(&answer), ["active", "failed", "active"], "{answer}");
    let results = answer["results"].as_array().unwrap();
    assert!(results[1]["error"].as_str().unwrap().starts_with("fatal:"));
    assert!(results[0].get("error").is_none());
    assert_eq!(results[0]["session"]["state"], "active");
    assert_eq!(results[1]["session"]["state"], "failed");
    assert_eq!(conn.call("run.show", json!({"run": answer["batch_id"]})).unwrap()["run"]["status"], "failed");
    assert_eq!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"].as_array().unwrap().len(), 3);

    let retried = conn.call("run.retry", json!({"run": results[1]["run_id"]})).unwrap();
    assert_eq!(retried["run"]["kind"], "session.create");
}

#[test]
fn a_list_without_wait_answers_creating_while_the_first_session_is_still_starting() {
    let h = Harness::start();
    let mut conn = h.conn();
    h.fake.hold.store(true, Ordering::SeqCst);
    let sessions = json!([{"name": "p", "path": h.folder("p"), "no_agent": true}, {"name": "q", "path": h.folder("q"), "no_agent": true}]);

    let answer = conn.call("session.create", json!({"sessions": sessions})).unwrap();
    assert_eq!(statuses(&answer), ["creating", "creating"]);
    let batch_id = answer["batch_id"].as_str().unwrap();
    assert_eq!(conn.call("run.show", json!({"run": batch_id})).unwrap()["run"]["status"], "running");
    assert_eq!(kind(&conn.call("session.create", json!({"sessions": [{"name": "Q", "path": h.folder("r")}]})).unwrap_err()), "invalid", "a name held by a creating session is taken");

    h.fake.hold.store(false, Ordering::SeqCst);
    wait_for_state(&mut conn, "q", "active");
    assert_eq!(wait_for_run(&mut conn, batch_id)["run"]["status"], "succeeded");
}

#[test]
fn tags_are_set_at_create_filtered_in_list_and_changed_by_update() {
    let h = Harness::start();
    let mut conn = h.conn();
    let a = create(&mut conn, json!({"name": "a", "path": h.folder("wa"), "no_agent": true, "tags": ["Bug", " ui ", "bug"]})).unwrap();
    create(&mut conn, json!({"name": "b", "path": h.folder("wb"), "no_agent": true, "tags": ["ui"]})).unwrap();
    create(&mut conn, json!({"name": "c", "path": h.folder("wc"), "no_agent": true})).unwrap();
    assert_eq!(a["tags"], json!(["Bug", "ui"]));

    let list = |conn: &mut Conn, tags: Value| -> Vec<String> {
        let answer = conn.call("session.list", json!({"tags": tags})).unwrap();
        answer["sessions"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(list(&mut conn, json!([])), ["a", "b", "c"]);
    assert_eq!(list(&mut conn, json!(["UI"])), ["a", "b"]);
    assert_eq!(list(&mut conn, json!(["ui", "BUG"])), ["a"]);
    assert!(list(&mut conn, json!(["nope"])).is_empty());

    let id = a["id"].as_str().unwrap().to_owned();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let view = conn.call("session.update", json!({"id": id, "add_tags": ["Flaky", "UI"], "remove_tags": ["bug", "absent"]})).unwrap();
    assert_eq!(view["tags"], json!(["ui", "Flaky"]));
    let event = sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["tags"] == json!(["ui", "Flaky"]));
    assert_eq!(event["name"], "a");
    assert_eq!(conn.call("session.show", json!({"session": "a"})).unwrap()["tags"], json!(["ui", "Flaky"]));
}

#[test]
fn a_bad_tag_is_refused_on_create_update_and_in_a_list_entry() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("w");
    for bad in ["a,b", "", &"x".repeat(41)] {
        assert_eq!(kind(&create(&mut conn, json!({"name": "x", "path": folder, "tags": [bad]})).unwrap_err()), "invalid", "{bad:?}");
    }
    let made = create(&mut conn, json!({"name": "ok", "path": folder, "no_agent": true, "tags": ["keep"]})).unwrap();
    let id = made["id"].as_str().unwrap();
    assert_eq!(kind(&conn.call("session.update", json!({"id": id, "add_tags": ["no,pe"]})).unwrap_err()), "invalid");
    assert_eq!(conn.call("session.show", json!({"session": "ok"})).unwrap()["tags"], json!(["keep"]));

    let entries = json!([{"name": "p", "path": h.folder("wp"), "no_agent": true}, {"name": "q", "path": h.folder("wq"), "no_agent": true, "tags": ["a,b"]}]);
    let error = conn.call("session.create", json!({"sessions": entries})).unwrap_err();
    assert_eq!((kind(&error), error["data"]["detail"][0]["index"].clone()), ("invalid", json!(1)));
    assert_eq!(conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().len(), 1, "nothing of the list was created");
}

#[test]
fn a_list_create_gives_each_entry_its_own_tags() {
    let h = Harness::start();
    let mut conn = h.conn();
    let entries = json!([
        {"name": "a", "path": h.folder("wa"), "no_agent": true, "tags": ["batch", "one"]},
        {"name": "b", "path": h.folder("wb"), "no_agent": true, "tags": ["batch"]},
        {"name": "c", "path": h.folder("wc"), "no_agent": true},
    ]);
    let answer = conn.call("session.create", json!({"sessions": entries})).unwrap();
    let tags: Vec<Value> = answer["results"].as_array().unwrap().iter().map(|r| r["session"]["tags"].clone()).collect();
    assert_eq!(tags, [json!(["batch", "one"]), json!(["batch"]), json!([])]);
    for name in ["a", "b", "c"] {
        wait_for_state(&mut conn, name, "active");
    }
    let listed = conn.call("session.list", json!({"tags": ["batch"]})).unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 2);
}

fn pins_of(conn: &mut Conn, params: Value) -> Vec<(String, String)> {
    let out = conn.call("pin.list", params).unwrap();
    out["pins"].as_array().unwrap().iter().map(|p| (p["machine"].as_str().unwrap().to_owned(), p["target"].as_str().unwrap().to_owned())).collect()
}

fn local(terminal: &str) -> (String, String) {
    ("local".to_owned(), terminal.to_owned())
}

#[test]
fn pinning_lists_unpins_and_tells_subscribers_each_change_once() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let reply = sub.call("events.subscribe", json!({"topics": ["pins"]})).unwrap();
    assert_eq!(reply["snapshot"]["pins"], json!([]));
    assert!(reply["snapshot"].get("sessions").is_none());

    let pinned = conn.call("pin.add", json!({"machine": "local", "kind": "terminal", "target": "t1"})).unwrap();
    assert_eq!(pinned["pins"][0]["machine"], "local");
    assert_eq!(pinned["pins"][0]["kind"], "terminal");
    assert_eq!(pinned["pins"][0]["target"], "t1");
    assert!(pinned["pins"][0]["pinned_at"].is_string());
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"], pinned["pins"]);

    // The machine defaults to local, and a repeat changes nothing, so it sends nothing and keeps the time.
    let again = conn.call("pin.add", json!({"kind": "terminal", "target": "t1"})).unwrap();
    assert_eq!(again, pinned);
    conn.call("pin.add", json!({"kind": "terminal", "target": "t2"})).unwrap();
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"].as_array().unwrap().len(), 2, "the repeat sent no event: the next one is t2's");

    assert_eq!(pins_of(&mut conn, json!({})), [local("t1"), local("t2")]);
    assert_eq!(pins_of(&mut conn, json!({"machine": "local"})), [local("t1"), local("t2")]);

    conn.call("pin.remove", json!({"kind": "terminal", "target": "t1"})).unwrap();
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"].as_array().unwrap().len(), 1);
    let unpinned = conn.call("pin.remove", json!({"kind": "terminal", "target": "t1"})).unwrap();
    assert_eq!(unpinned["pins"].as_array().unwrap().len(), 1, "unpinning twice is fine");
    assert_eq!(pins_of(&mut conn, json!({})), [local("t2")]);
}

#[test]
fn pin_move_reorders_and_sends_one_pins_event() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["pins"]})).unwrap();
    conn.call("pin.add", json!({"kind": "terminal", "target": "t1"})).unwrap();
    conn.call("pin.add", json!({"kind": "session", "target": "s-1"})).unwrap();
    conn.call("pin.add", json!({"machine": "box", "kind": "terminal", "target": "t7", "before": "terminal:t1"})).unwrap();
    for _ in 0..3 {
        sub.event_matching(|kind, _| kind == "pins");
    }
    let order = |out: &Value| -> Vec<String> { out["pins"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_owned()).collect() };
    assert_eq!(pins_of(&mut conn, json!({})).iter().map(|p| p.1.as_str()).collect::<Vec<_>>(), ["t7", "t1", "s-1"]);

    let moved = conn.call("pin.move", json!({"kind": "session", "target": "s-1", "before": "terminal:box/t7"})).unwrap();
    assert_eq!(order(&moved), ["s-1", "t7", "t1"]);
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"], moved["pins"]);

    let same = conn.call("pin.move", json!({"kind": "session", "target": "s-1", "before": "terminal:box/t7"})).unwrap();
    assert_eq!(same, moved, "a move to where the pin is changes nothing and sends nothing");
    let end = conn.call("pin.move", json!({"kind": "session", "target": "s-1"})).unwrap();
    assert_eq!(order(&end), ["t7", "t1", "s-1"]);
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"], end["pins"], "the no-op move sent no event: the next one is the move to the end");
}

fn live(address: &str) -> Terminal {
    Terminal { address: address.into(), state: "live".into(), ..Terminal::default() }
}

#[test]
fn a_pin_survives_a_restart_and_names_its_machine() {
    let mut h = Harness::start_with(|_, _| {}, vec![live("t1")]);
    h.conn().call("pin.add", json!({"kind": "terminal", "target": "t1"})).unwrap();
    h.restart();
    let mut conn = h.conn();
    assert_eq!(pins_of(&mut conn, json!({})), [local("t1")]);
    let snapshot = conn.call("events.subscribe", json!({"topics": ["pins"]})).unwrap();
    assert_eq!(snapshot["snapshot"]["pins"][0]["target"], "t1");
}

/// A pin is the person's choice of what to keep in view: it needs no link to the agent's machine.
#[test]
fn a_pin_names_its_machine_and_a_prefixed_target_names_the_same_pin() {
    let h = Harness::start();
    let mut conn = h.conn();
    conn.call("pin.add", json!({"machine": "box", "kind": "terminal", "target": "t1"})).unwrap();
    assert_eq!(pins_of(&mut conn, json!({"machine": "box"})), [("box".to_owned(), "t1".to_owned())]);
    assert!(pins_of(&mut conn, json!({"machine": "local"})).is_empty());
    conn.call("pin.add", json!({"kind": "terminal", "target": "box/t1"})).unwrap();
    assert_eq!(pins_of(&mut conn, json!({"machine": "box"})), [("box".to_owned(), "t1".to_owned())], "the same pin, not a second one");
    assert_eq!(kind(&conn.call("pin.add", json!({"machine": "vps", "kind": "terminal", "target": "box/t1"})).unwrap_err()), "invalid");
}

/// A core label ended with its terminal; a stored terminal pin is dropped at start once its local terminal is gone. A session pin is not a terminal and stays.
#[test]
fn a_local_pin_whose_terminal_is_gone_is_dropped_at_start() {
    let mut h = Harness::start_with(|_, _| {}, vec![live("t1"), live("t2")]);
    let mut conn = h.conn();
    for t in ["t1", "t2"] {
        conn.call("pin.add", json!({"kind": "terminal", "target": t})).unwrap();
    }
    conn.call("pin.add", json!({"machine": "box", "kind": "terminal", "target": "t9"})).unwrap();
    conn.call("pin.add", json!({"kind": "session", "target": "s-1"})).unwrap();
    h.fake.kill("t2").unwrap();
    h.restart();
    let mut conn = h.conn();
    wait_until("t2's pin goes and no other", || {
        let mut pins = pins_of(&mut conn, json!({}));
        pins.sort();
        pins == [("box".to_owned(), "t9".to_owned()), local("s-1"), local("t1")]
    });
}

fn finished(address: &str, seq: u64) -> Change {
    Change::Event(Event { seq, terminal: address.into(), kind: EventKind::Finished { exit_code: Some(0), reason: None } })
}

/// Core reuses an address, so a pin that outlived its terminal would land on the next one. Only a terminal the watch saw live ends its pin.
#[test]
fn a_terminal_pin_ends_with_its_terminal() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    conn.call("session.list", json!({})).unwrap();
    for (machine, target) in [("local", "t1"), ("local", "t2"), ("local", "t3"), ("local", "t5"), ("box", "t1")] {
        conn.call("pin.add", json!({"machine": machine, "kind": "terminal", "target": target})).unwrap();
    }
    conn.call("pin.add", json!({"kind": "session", "target": "t1"})).unwrap();
    sub.call("events.subscribe", json!({"topics": ["pins"]})).unwrap();

    h.changes.send(vec![Change::Snapshot(vec![live("t1"), live("t2"), live("t3")])]).unwrap();
    h.changes.send(vec![finished("t1", 1)]).unwrap();
    // timing: the pins must stay after a terminal exits; no event marks the absence of a change
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(pins_of(&mut conn, json!({})).len(), 6, "a terminal that exits keeps its address and its pin until core removes it");
    h.changes.send(vec![Change::Event(Event { seq: 2, terminal: "t1".into(), kind: EventKind::Removed })]).unwrap();
    let event = sub.event_matching(|kind, _| kind == "pins");
    let targets: Vec<(&str, &str)> = event["pins"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap(), p["target"].as_str().unwrap())).collect();
    assert_eq!(targets, [("terminal", "t2"), ("terminal", "t3"), ("terminal", "t5"), ("terminal", "t1"), ("session", "t1")], "one event with the pin of t1 gone");

    h.changes.send(vec![Change::Event(Event { seq: 3, terminal: "t2".into(), kind: EventKind::Removed })]).unwrap();
    sub.event_matching(|kind, data| kind == "pins" && data["pins"].as_array().unwrap().len() == 4);

    h.changes.send(vec![Change::Snapshot(Vec::new())]).unwrap();
    sub.event_matching(|kind, data| kind == "pins" && data["pins"].as_array().unwrap().len() == 3);
    let left: Vec<(String, String)> = pins_of(&mut conn, json!({}));
    assert_eq!(left, [local("t5"), ("box".to_owned(), "t1".to_owned()), local("t1")], "t5 was never seen live, box/t1 is another machine's, and the session pin is not a terminal");

    h.changes.send(vec![Change::Snapshot(Vec::new())]).unwrap();
    // timing: an unchanged snapshot must drop no pin; no event marks the absence of a change
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(pins_of(&mut conn, json!({})).len(), 3, "a snapshot that changes nothing drops nothing");
}

/// A terminal's tags live on the daemon and go out on the tags topic; they end with the terminal, since core reuses its address.
#[test]
fn a_terminal_carries_tags_until_core_no_longer_lists_it() {
    let h = Harness::start_with(|_, _| {}, vec![live("t1"), live("t2")]);
    let mut conn = h.conn();
    conn.call("session.list", json!({})).unwrap();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["tags"]})).unwrap();

    let edited = conn.call("tag.edit", json!({"kind": "terminal", "id": "t1", "add": ["hack", "HACK", "docker"]})).unwrap();
    assert_eq!(edited["tags"], json!(["hack", "docker"]));
    sub.event_matching(|kind, data| kind == "tag.changed" && data["id"] == "t1" && data["tags"] == json!(["hack", "docker"]));
    assert_eq!(kind(&conn.call("tag.edit", json!({"kind": "terminal", "id": "t9", "add": ["x"]})).unwrap_err()), "not_found");

    let mut late = h.conn();
    let subscribed = late.call("events.subscribe", json!({"topics": ["tags"]})).unwrap();
    assert_eq!(subscribed["snapshot"]["tags"], json!([{"kind": "terminal", "id": "t1", "tags": ["hack", "docker"]}]));
    let listed = conn.call("tag.list", json!({})).unwrap();
    assert_eq!(
        listed["tags"],
        json!([{"machine": "local", "tag": "docker", "sessions": 0, "terminals": 1, "tasks": 0}, {"machine": "local", "tag": "hack", "sessions": 0, "terminals": 1, "tasks": 0}])
    );

    h.changes.send(vec![Change::Snapshot(vec![live("t2")])]).unwrap();
    sub.event_matching(|kind, data| kind == "tag.changed" && data["id"] == "t1" && data["tags"] == json!([]));
    assert!(conn.call("tag.list", json!({})).unwrap()["tags"].as_array().unwrap().is_empty());
}

#[test]
fn a_terminal_that_exits_and_restarts_keeps_its_pin() {
    let h = Harness::start();
    let mut conn = h.conn();
    conn.call("session.list", json!({})).unwrap();
    conn.call("pin.add", json!({"kind": "terminal", "target": "t1"})).unwrap();
    h.changes.send(vec![Change::Snapshot(vec![live("t1")])]).unwrap();
    h.changes.send(vec![finished("t1", 1)]).unwrap();
    h.changes.send(vec![Change::Event(Event { seq: 2, terminal: "t1".into(), kind: EventKind::Restarted(live("t1")) })]).unwrap();
    h.changes.send(vec![Change::Snapshot(vec![live("t1")])]).unwrap();
    // timing: the pin must survive the restart and snapshots; no event marks the absence of a change
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(pins_of(&mut conn, json!({})), [local("t1")]);
}

/// A terminal labeled `ktrlr.keep=0` is never kept, so core cannot restart it under its address: its exit ends the pin.
#[test]
fn a_terminal_that_opts_out_of_keep_loses_its_pin_when_it_exits() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    conn.call("session.list", json!({})).unwrap();
    for t in ["t1", "t2", "t3"] {
        conn.call("pin.add", json!({"kind": "terminal", "target": t})).unwrap();
    }
    sub.call("events.subscribe", json!({"topics": ["pins"]})).unwrap();
    let unkept = |address: &str| {
        let mut t = live(address);
        t.labels.insert("ktrlr.keep".into(), "0".into());
        t
    };
    h.changes.send(vec![Change::Snapshot(vec![unkept("t1"), live("t2"), live("t3")])]).unwrap();
    let mut relabeled = live("t3");
    relabeled.labels.insert("ktrlr.keep".into(), "0".into());
    h.changes.send(vec![Change::Event(Event { seq: 1, terminal: "t3".into(), kind: EventKind::Labels { labels: relabeled.labels.clone(), record: Some(relabeled) } })]).unwrap();
    h.changes.send(vec![finished("t1", 2), finished("t2", 3)]).unwrap();
    let event = sub.event_matching(|kind, _| kind == "pins");
    let targets: Vec<&str> = event["pins"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap()).collect();
    assert_eq!(targets, ["t2", "t3"], "t1 opted out and exited; t2 is kept, so its exit keeps the pin");
    h.changes.send(vec![finished("t3", 4)]).unwrap();
    sub.event_matching(|kind, data| kind == "pins" && data["pins"].as_array().unwrap().len() == 1);
    assert_eq!(pins_of(&mut conn, json!({})), [local("t2")], "a label added after the snapshot counts too");
}

#[test]
fn deleting_or_recycling_a_session_drops_its_pin() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let ids: Vec<String> = ["alpha", "beta", "gamma"]
        .iter()
        .map(|name| create(&mut conn, json!({"name": name, "path": h.folder(name), "no_agent": true})).unwrap()["id"].as_str().map(|id| bare(id).to_owned()).unwrap())
        .collect();
    for id in &ids {
        conn.call("pin.add", json!({"kind": "session", "target": id})).unwrap();
    }
    conn.call("pin.add", json!({"machine": "box", "kind": "session", "target": ids[0]})).unwrap();
    sub.call("events.subscribe", json!({"topics": ["pins"]})).unwrap();
    let pinned = |conn: &mut Conn| -> Vec<(String, String)> { pins_of(conn, json!({})) };

    conn.call("session.stop", json!({"session": ids[0]})).unwrap();
    assert_eq!(pinned(&mut conn).len(), 4, "a stopped session keeps its pin");

    conn.call("session.recycle", json!({"session": ids[0]})).unwrap();
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"].as_array().unwrap().len(), 3, "recycling drops the pin of that session only; box has a session with the same id");
    assert!(pinned(&mut conn).contains(&("box".to_owned(), ids[0].clone())));

    conn.call("session.delete", json!({"session": ids[1]})).unwrap();
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"].as_array().unwrap().len(), 2);
    assert_eq!(pinned(&mut conn), [local(&ids[2]), ("box".to_owned(), ids[0].clone())]);
}

#[test]
fn deleting_a_chat_drops_its_pin() {
    let h = chat_harness();
    let mut conn = h.conn();
    let mut sub = h.conn();
    chat_folder(&h);
    let id = create_chat(&mut conn);
    conn.call("pin.add", json!({"kind": "session", "target": id})).unwrap();
    sub.call("events.subscribe", json!({"topics": ["pins"]})).unwrap();
    conn.call("session.delete", json!({"session": id})).unwrap();
    let event = sub.event_matching(|kind, _| kind == "pins");
    assert_eq!(event["pins"], json!([]));
}

fn pin_label(address: &str, value: &str) -> Terminal {
    let labels = BTreeMap::from([("ktrlr.pinned".to_owned(), value.to_owned())]);
    Terminal { address: address.into(), state: "live".into(), labels, ..Terminal::default() }
}

fn wait_for_pins(conn: &mut Conn, expected: &[(String, String)]) {
    wait_until(&format!("the pins become {expected:?}"), || pins_of(conn, json!({})) == expected);
}

#[test]
fn core_labels_move_into_pins_once_and_the_label_is_cleared() {
    let terminals = vec![pin_label("t1", "1"), pin_label("t2", ""), pin_label("t3", "1"), live("t4")];
    let mut h = Harness::start_with(|_, _| {}, terminals);
    let mut conn = h.conn();
    wait_for_pins(&mut conn, &[local("t1"), local("t3")]);
    wait_until("the label leaves core", || !h.fake.terminals().iter().any(|t| t.labels.get("ktrlr.pinned").is_some_and(|v| !v.is_empty())));
    let first = conn.call("pin.list", json!({})).unwrap();

    // A person unpins t3 and the daemon restarts: the label is gone, so nothing comes back.
    conn.call("pin.remove", json!({"kind": "terminal", "target": "t3"})).unwrap();
    h.restart();
    let mut conn = h.conn();
    // timing: nothing may come back after the restart; no event marks the absence of a change
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(pins_of(&mut conn, json!({})), [local("t1")]);
    assert_eq!(conn.call("pin.list", json!({})).unwrap()["pins"][0], first["pins"][0], "the pin keeps its time");
}

fn labeled(address: &str, labels: &[(&str, &str)]) -> Terminal {
    let labels = labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    Terminal { address: address.into(), state: "live".into(), labels, ..Terminal::default() }
}

/// What core does when a client (the phone) labels a terminal: the label changes and the watch reports the whole map.
fn phone_labels(h: &Harness, address: &str, labels: &[(&str, &str)]) {
    let terminal = {
        let mut core = h.fake.core.lock().unwrap();
        let terminal = core.terminals.get_mut(address).expect("a fake terminal");
        for (key, value) in labels {
            if value.is_empty() {
                terminal.labels.remove(*key);
            } else {
                terminal.labels.insert((*key).to_owned(), (*value).to_owned());
            }
        }
        terminal.clone()
    };
    h.changes.send(vec![Change::Event(Event { seq: 1, terminal: address.into(), kind: EventKind::Labels { labels: terminal.labels.clone(), record: Some(terminal) } })]).unwrap();
}

fn label_of(h: &Harness, address: &str, key: &str) -> Option<String> {
    h.fake.terminals().into_iter().find(|t| t.address == address).and_then(|t| t.labels.get(key).cloned())
}

fn wait_for_label(h: &Harness, address: &str, key: &str, expected: Option<&str>) {
    wait_until(&format!("{address} {key} becomes {expected:?}"), || label_of(h, address, key).as_deref() == expected);
}

/// Gives the daemon time to act on what it was sent, for a check that nothing happens.
fn let_daemon_act() {
    // timing: nothing happens to wait for; callers check that the daemon did nothing
    std::thread::sleep(Duration::from_millis(400));
}

fn label_writes(h: &Harness) -> Vec<(String, Labels)> {
    h.fake.core.lock().unwrap().label_writes.clone()
}

fn herdr_harness(terminals: Vec<Terminal>) -> Harness {
    let h = Harness::start_with(|_, _| {}, terminals);
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    h
}

#[test]
fn seen_carries_over_both_ways_and_a_lower_write_wins() {
    let h = herdr_harness(vec![labeled("t1", &[("ktrlr.seen", "2"), ("herdr.seen", "2")])]);
    let_daemon_act();
    assert_eq!(label_writes(&h), [], "equal labels need no write");

    phone_labels(&h, "t1", &[("ktrlr.seen", "3")]);
    wait_for_label(&h, "t1", "herdr.seen", Some("3"));
    phone_labels(&h, "t1", &[("herdr.seen", "4")]);
    wait_for_label(&h, "t1", "ktrlr.seen", Some("4"));

    phone_labels(&h, "t1", &[("ktrlr.seen", "3")]);
    wait_for_label(&h, "t1", "herdr.seen", Some("3"));
    phone_labels(&h, "t1", &[("herdr.seen", "1")]);
    wait_for_label(&h, "t1", "ktrlr.seen", Some("1"));
    let_daemon_act();
    assert_eq!(label_of(&h, "t1", "herdr.seen").as_deref(), Some("1"), "the echo of a write does not loop");
    assert_eq!(label_writes(&h).len(), 4);
}

#[test]
fn seen_on_first_sight_takes_the_higher_value_and_skips_what_is_not_a_turn() {
    let h = herdr_harness(vec![
        labeled("t1", &[("ktrlr.seen", "5"), ("herdr.seen", "3")]),
        labeled("t2", &[("ktrlr.seen", "2"), ("herdr.seen", "6")]),
        labeled("t3", &[("ktrlr.seen", "4")]),
        labeled("t4", &[("herdr.seen", "7")]),
        labeled("t5", &[("ktrlr.seen", "3"), ("herdr.seen", "later")]),
        labeled("t6", &[("ktrlr.seen", "soon")]),
    ]);
    wait_for_label(&h, "t1", "herdr.seen", Some("5"));
    wait_for_label(&h, "t2", "ktrlr.seen", Some("6"));
    wait_for_label(&h, "t3", "herdr.seen", Some("4"));
    wait_for_label(&h, "t4", "ktrlr.seen", Some("7"));
    let_daemon_act();
    assert_eq!(label_of(&h, "t5", "herdr.seen").as_deref(), Some("later"));
    assert_eq!(label_of(&h, "t6", "herdr.seen"), None);
    assert!(label_writes(&h).iter().all(|(address, _)| address != "t5" && address != "t6"));
}

#[test]
fn pin_add_and_remove_set_and_clear_herdr_pinned() {
    let h = herdr_harness(vec![live("t1"), live("t2")]);
    let mut conn = h.conn();
    let_daemon_act();
    conn.call("pin.add", json!({"kind": "terminal", "target": "t1"})).unwrap();
    wait_for_label(&h, "t1", "herdr.pinned", Some("1"));
    assert_eq!(label_of(&h, "t2", "herdr.pinned"), None);
    conn.call("pin.remove", json!({"kind": "terminal", "target": "t1"})).unwrap();
    wait_for_label(&h, "t1", "herdr.pinned", None);
    let_daemon_act();
    assert_eq!(label_writes(&h).len(), 2, "the echo of a write does not loop");
}

#[test]
fn the_phone_pins_and_unpins_through_herdr_pinned() {
    let h = herdr_harness(vec![live("t1"), live("t2")]);
    let mut conn = h.conn();
    conn.call("pin.add", json!({"kind": "terminal", "target": "t1"})).unwrap();
    wait_for_label(&h, "t1", "herdr.pinned", Some("1"));

    phone_labels(&h, "t2", &[("herdr.pinned", "1")]);
    wait_for_pins(&mut conn, &[local("t1"), local("t2")]);
    let_daemon_act();
    assert_eq!(label_of(&h, "t2", "herdr.pinned").as_deref(), Some("1"), "the pin keeps the label");

    phone_labels(&h, "t1", &[("herdr.pinned", "")]);
    wait_for_pins(&mut conn, &[local("t2")]);
    let_daemon_act();
    assert_eq!(label_of(&h, "t1", "herdr.pinned"), None);
}

#[test]
fn a_stale_herdr_pinned_without_a_pin_is_cleared_and_pins_nothing() {
    let h = herdr_harness(vec![labeled("t1", &[("herdr.pinned", "1")]), live("t2")]);
    let mut conn = h.conn();
    conn.call("pin.add", json!({"kind": "terminal", "target": "t2"})).unwrap();
    wait_for_label(&h, "t1", "herdr.pinned", None);
    wait_for_label(&h, "t2", "herdr.pinned", Some("1"));
    assert_eq!(pins_of(&mut conn, json!({})), [local("t2")]);
}

#[test]
fn remote_terminals_and_herdrs_workspace_labels_are_left_alone() {
    let h = herdr_harness(vec![labeled("t1", &[("ktrlr.seen", "1"), ("herdr.space", "w1"), ("herdr.tab", "w1:1")]), labeled("box/t7", &[("ktrlr.seen", "3"), ("herdr.pinned", "1")])]);
    let mut conn = h.conn();
    conn.call("pin.add", json!({"machine": "box", "kind": "terminal", "target": "t7"})).unwrap();
    conn.call("pin.add", json!({"kind": "terminal", "target": "t1"})).unwrap();
    wait_for_label(&h, "t1", "herdr.seen", Some("1"));
    wait_for_label(&h, "t1", "herdr.pinned", Some("1"));
    h.changes
        .send(vec![Change::Event(Event { seq: 2, terminal: "box/t7".into(), kind: EventKind::Labels { labels: BTreeMap::from([("ktrlr.seen".to_owned(), "4".to_owned())]), record: None } })])
        .unwrap();
    let_daemon_act();
    let writes = label_writes(&h);
    assert!(writes.iter().all(|(address, _)| address == "t1"), "{writes:?}");
    let keys: Vec<&str> = writes.iter().flat_map(|(_, labels)| labels.keys().map(String::as_str)).collect();
    assert!(keys.iter().all(|k| ["ktrlr.seen", "herdr.seen", "herdr.pinned"].contains(k)), "{keys:?}");
    assert_eq!(label_of(&h, "t1", "herdr.space").as_deref(), Some("w1"));
    assert_eq!(pins_of(&mut conn, json!({})), [("box".to_owned(), "t7".to_owned()), local("t1")]);
}

fn workspace_folder(root: &Path, dir: &str, name: &str) {
    std::fs::create_dir_all(root.join(dir)).unwrap();
    std::fs::write(root.join(dir).join("agent-workspace.yaml"), format!("version: 6\nname: {name}\ncommand: claude\nmcps: [playwright, nope]\nskills: [gone]\n")).unwrap();
}

fn workspace_ids(conn: &mut Conn) -> Vec<String> {
    let listed = conn.call("workspace.list", json!({})).unwrap();
    listed["workspaces"].as_array().unwrap().iter().map(|w| w["id"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn plugin_workspaces_edits_apply_live_and_a_bad_edit_keeps_the_last_good_config() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let reply = sub.call("events.subscribe", json!({"topics": ["workspaces", "config"]})).unwrap();
    assert_eq!(reply["snapshot"]["workspaces"], json!([]), "the first plugin starts empty");
    assert!(personal(&h.paths.config_home).is_dir(), "the first plugin's folder is made at the first start");

    let folder = personal(&h.paths.config_home).join("workspaces");
    workspace_folder(&folder, "alpha", "Alpha");
    let changed = sub.event_matching(|kind, _| kind == "workspace.changed");
    assert_eq!((changed["machine"].as_str(), changed["ids"].clone()), (Some("local"), json!(["local/workspace/personal:alpha"])));
    assert_eq!(workspace_ids(&mut conn), ["local/workspace/personal:alpha"], "a new folder applies without a restart");
    let snapshot = h.conn().call("events.subscribe", json!({"topics": ["workspaces"]})).unwrap();
    assert_eq!(snapshot["snapshot"]["workspaces"][0]["id"], "local/workspace/personal:alpha");

    workspace_folder(&folder, "beta", "Beta");
    let added = sub.event_matching(|kind, _| kind == "workspace.changed");
    assert_eq!(added["ids"], json!(["local/workspace/personal:beta"]), "the watcher sees a folder added to the plugin");
    assert_eq!(workspace_ids(&mut conn), ["local/workspace/personal:alpha", "local/workspace/personal:beta"]);

    let file = h.paths.config_home.join("daemon.json");
    std::fs::write(&file, r#"{"agent_workspaces": {"root": "relative/path"}}"#).unwrap();
    let invalid = sub.event_matching(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("agent_workspaces.root"), "{invalid}");
    assert_eq!(workspace_ids(&mut conn), ["local/workspace/personal:alpha", "local/workspace/personal:beta"], "the last good config stays");

    let outside = h.dir.path().join("outside");
    workspace_folder(&outside, "gtm", "GTM");
    conn.call("plugin.add", json!({"path": outside.join("gtm").to_str().unwrap()})).unwrap();
    let external_id = "local/workspace/gtm:gtm";
    wait_until("the outside workspace to list", || workspace_ids(&mut conn).contains(&external_id.to_owned()));
}

/// Phase 3 of the agent drivers (t-j142p9rx): Hive's version 6 manifests name their agent's whole command line. Every one
/// loads converted in memory and stays version 6 on disk, because another machine may read the same synced file with an
/// older ktrlr that refuses version 7 (t-9blvwyq4). Only an edit through workspace.update writes it as version 7. A command
/// with no version 7 form says why on its row.
#[test]
fn a_version_6_manifest_loads_converted_and_becomes_version_7_only_when_edited() {
    const ORCHESTRATION: &str = "claude --dangerously-skip-permissions --settings claude-hooks.json --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";
    let v6 = |name: &str, command: &str| format!("version: 6\nname: {name}\ncommand: {}\nmcps: [playwright]\n", json!(command));
    let mut outside = PathBuf::new();
    let h = Harness::start_seeded(|paths, _| {
        let own = personal(&paths.config_home).join("workspaces");
        for (dir, command) in [("orchestration", ORCHESTRATION), ("wrapped", "srt claude --verbose")] {
            std::fs::create_dir_all(own.join(dir)).unwrap();
            std::fs::write(own.join(dir).join("agent-workspace.yaml"), v6(dir, command)).unwrap();
        }
        outside = paths.config_home.join("elsewhere/gtm");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("agent-workspace.yaml"), v6("gtm", ORCHESTRATION)).unwrap();
    });
    let mut conn = h.conn();
    conn.call("plugin.add", json!({"path": outside.to_str().unwrap()})).unwrap();
    wait_until("the outside workspace to list", || workspace_ids(&mut conn).contains(&"local/workspace/gtm:gtm".to_owned()));
    let own = personal(&h.paths.config_home).join("workspaces");
    let read = |dir: &Path| std::fs::read_to_string(dir.join("agent-workspace.yaml")).unwrap();

    let agent = json!({"extras": {"claude": ["--settings", "claude-hooks.json"]}});
    for id in ["local/workspace/personal:orchestration", "local/workspace/gtm:gtm"] {
        let shown = conn.call("workspace.show", json!({"workspace": id})).unwrap();
        assert_eq!((shown["permission"].clone(), shown["agent"].clone(), shown["problems"].clone()), (json!("full"), agent.clone(), json!([])), "{shown}");
    }
    assert_eq!(read(&own.join("orchestration")), v6("orchestration", ORCHESTRATION), "a load never writes the file");
    assert_eq!(read(&outside), v6("gtm", ORCHESTRATION), "ktrlr never writes an outside workspace");

    conn.call("workspace.update", json!({"workspace": "local/workspace/personal:orchestration", "name": "Orchestration"})).unwrap();
    let saved = read(&own.join("orchestration"));
    assert!(saved.contains("version: 7") && saved.contains("permission: full") && saved.contains("playwright") && !saved.contains("command:") && !saved.contains("strict"), "{saved}");

    let wrapped = conn.call("workspace.show", json!({"workspace": "local/workspace/personal:wrapped"})).unwrap();
    let problem = wrapped["problems"][0].as_str().unwrap();
    assert!(problem.contains("cannot become a version 7 workspace") && problem.contains("srt claude --verbose"), "{wrapped}");
    assert_eq!(read(&own.join("wrapped")), v6("wrapped", "srt claude --verbose"), "a command with no version 7 form stays in its file");
}

/// Phase 3 of the agent drivers (t-j142p9rx): a chat picks its agent as a session does, its own choice first and then the
/// machine's default, and the workspace adds its permission level and that agent's extra arguments. A workspace can refuse
/// an agent, or an agent that runs inside a wrapper.
#[test]
fn a_chat_runs_the_agent_its_machine_resolves_at_the_workspaces_level_with_that_agents_extras() {
    let h = Harness::start_seeded(|paths, _| {
        let own = personal(&paths.config_home).join("workspaces");
        let extras = "agent:\n  extras:\n    claude: { args: [--settings, 'my hooks.json'] }\n    codex: { args: [-m, o9] }\n";
        for (dir, more) in [("open", format!("permission: full\n{extras}")), ("picky", "agent: { requires: [claude] }\n".to_owned()), ("bare", "agent: { sandbox: incompatible }\n".to_owned())] {
            std::fs::create_dir_all(own.join(dir)).unwrap();
            std::fs::write(own.join(dir).join("agent-workspace.yaml"), format!("version: 7\nname: {dir}\n{more}")).unwrap();
        }
        let agents = json!({"default": "codex", "profiles": {"pi": {"command": "srt pi"}}});
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": agents}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let mut chat = |name: &str, workspace: &str, agent: Option<&str>| {
        let mut params = json!({"name": name, "workspace": format!("local/workspace/personal:{workspace}")});
        if let Some(agent) = agent {
            params["agent"] = json!(agent);
        }
        conn.call("session.create", params)
    };
    let line_of = |h: &Harness, session: &Value| {
        let id = bare(session["id"].as_str().unwrap()).to_owned();
        launched_line(&h.fake.terminals().into_iter().find(|t| t.labels.get("ktrlr.session").is_some_and(|s| *s == id)).unwrap())
    };

    let default = chat("by default", "open", None).unwrap();
    let line = line_of(&h, &default);
    assert!(
        line.starts_with("codex ") && line.contains(" --dangerously-bypass-approvals-and-sandbox ") && line.contains(" -m o9"),
        "the machine's default agent, at the workspace's level, with its own extras: {line}"
    );
    assert!(!line.contains("--settings"), "claude's extras are not codex's: {line}");
    assert_eq!(first_agent(&default)["driver"], "codex", "the machine's default agent runs");

    let chosen = chat("chosen", "open", Some("claude")).unwrap();
    let line = line_of(&h, &chosen);
    assert!(line.starts_with("claude ") && line.contains(" --dangerously-skip-permissions --mcp-config ") && line.contains(" --settings 'my hooks.json' --session-id "), "{line}");
    assert!(!line.contains("strict") && !line.contains("o9"), "{line}");
    assert_eq!(first_agent(&chosen)["driver"], "claude", "the chat keeps its choice for the next start");

    let refused = chat("refused", "picky", None).unwrap_err();
    assert_eq!(kind(&refused), "invalid");
    assert!(message(&refused).contains("works with claude only") && message(&refused).contains("codex"), "{refused}");
    assert!(chat("allowed", "picky", Some("claude")).is_ok());

    let boxed = chat("boxed", "bare", Some("pi")).unwrap_err();
    assert!(message(&boxed).contains("does not work inside a sandbox") && message(&boxed).contains("srt pi"), "{boxed}");
    assert!(line_of(&h, &chat("boxed elsewhere", "open", Some("pi")).unwrap()).starts_with("srt pi "), "a wrapper is fine where the workspace does not refuse it");
    let unknown = h.conn().call("session.create", json!({"name": "unknown", "workspace": "local/workspace/personal:open", "agent": "aider --yes", "prompt": "go"})).unwrap_err();
    assert!(message(&unknown).contains("takes no prompt"), "{unknown}");
    assert_eq!(h.conn().call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().len(), 4, "a refused chat saves nothing");
}

#[test]
fn workspace_ops_read_a_plugin_and_refuse_a_bare_or_unlinked_id() {
    let h = Harness::start();
    let mut conn = h.conn();
    workspace_folder(&personal(&h.paths.config_home).join("workspaces"), "alpha", "Alpha");
    std::fs::create_dir_all(personal(&h.paths.config_home).join("workspaces/broken")).unwrap();
    std::fs::write(personal(&h.paths.config_home).join("workspaces/broken/agent-workspace.yaml"), "version: 6\nfoo: bar\n").unwrap();
    wait_until("the watcher sees the folders", || workspace_ids(&mut conn).len() >= 2);

    let listed = conn.call("workspace.list", json!({})).unwrap();
    assert_eq!(listed["machines"][0]["name"], "local");
    let broken = listed["workspaces"].as_array().unwrap().iter().find(|w| w["key"] == "personal:broken").unwrap();
    assert_eq!(broken["problems"].as_array().unwrap().len(), 1, "{broken}");

    let shown = conn.call("workspace.show", json!({"workspace": "local/workspace/personal:alpha"})).unwrap();
    assert_eq!((shown["name"].as_str(), shown["machine"].as_str(), shown["chats"].as_u64()), (Some("Alpha"), Some("local"), Some(0)));
    assert_eq!((shown["missing_mcps"].clone(), shown["missing_packages"].clone()), (json!(["nope"]), json!(["gone"])));
    assert!(!personal(&h.paths.config_home).join("workspaces/alpha/docs").exists(), "show writes nothing");

    assert_eq!(kind(&conn.call("workspace.show", json!({"workspace": "alpha"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("workspace.show", json!({"workspace": "local/workspace/personal:nope"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("workspace.show", json!({"workspace": "box/workspace/personal:alpha"})).unwrap_err()), "not_found", "box is no linked machine");
    assert_eq!(kind(&conn.call("workspace.library", json!({"machine": "box"})).unwrap_err()), "not_found");

    let library = conn.call("workspace.library", json!({"machine": "local"})).unwrap();
    assert!(library["mcps"].as_array().unwrap().iter().any(|m| m["id"] == "playwright" && m["shipped"] == true && m["transport"] == "stdio"), "{library}");
    assert_eq!(library["permissions"].clone(), json!(["ask", "auto", "full"]), "{library}");
    let agents = library["agents"].as_array().unwrap();
    assert!(["claude", "codex", "pi", "cursor", "gemini"].iter().all(|name| agents.contains(&json!(name))), "every driver this machine loads: {library}");
}

#[test]
fn a_fresh_home_gets_the_ktrlr_workspace_from_the_built_in_plugin_and_deleting_it_sticks() {
    let mut h = Harness::start_with_built_in_plugin();
    let mut conn = h.conn();
    let root = personal(&h.paths.config_home).join("workspaces");
    let folder = h.paths.data_home.join("built-in/ktrlr/workspaces/ktrlr");
    let shown = conn.call("workspace.show", json!({"workspace": "local/workspace/ktrlr:ktrlr"})).unwrap();
    assert_eq!((shown["name"].as_str(), shown["plugin"].as_str(), shown["path"].as_str()), (Some("Ktrlr"), Some("ktrlr"), folder.to_str()), "{shown}");
    assert_eq!((shown["mcps"].clone(), shown["skills"].clone()), (json!(["ktrl"]), json!(["ktrlr"])), "{shown}");
    assert_eq!((shown["missing_mcps"].clone(), shown["missing_packages"].clone(), shown["problems"].clone()), (json!([]), json!([]), json!([])), "{shown}");
    assert_eq!((shown["permission"].as_str(), shown["agent"].clone()), (Some("ask"), json!({})), "autonomy is ask, for any agent: {shown}");
    assert!(std::fs::read_to_string(folder.join("AGENTS.md")).unwrap().contains("Autonomy is \"ask\""));
    assert!(!root.join("ktrlr").exists() && !root.join(".ktrlr-seeded").exists(), "nothing is seeded into the root");
    assert!(!std::fs::read_to_string(root.join("skills.yml")).unwrap_or_default().contains("ktrlr"), "the packages are the built-in plugin's");
    let library = conn.call("workspace.library", json!({"machine": "local"})).unwrap();
    assert!(library["packages"].as_array().unwrap().iter().any(|p| p["name"] == "ktrlr:ktrlr-mcp-only" && p["skills"] == json!(["ktrlr-mcp"])), "{library}");

    let mcp = std::fs::read_to_string(folder.join(".mcp.json")).unwrap();
    assert!(mcp.contains("\"ktrl\"") && mcp.contains("\"mcp\""), "the agent files exist before the first chat: {mcp}");
    let skills = folder.join(".claude/skills");
    for slug in ["ktrlr-setup", "ktrlr-layouts", "ktrlr-keys", "ktrlr-mods", "ktrlr-plugins", "ktrlr-daemon", "ktrlr-remote-access", "ktrlr-mcp", "setup"] {
        assert!(skills.join(slug).join("SKILL.md").is_file(), "{slug} is installed");
    }
    assert!(!skills.join("ktrl-tasks").exists(), "the ktrlr package selects ktrlr-* only");

    let refused = conn.call("workspace.update", json!({"workspace": "local/workspace/ktrlr:ktrlr", "name": "Mine"})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("built in") && refused["data"]["hint"].as_str().unwrap().contains("plugin copy"), "{refused}");
    let unconfirmed = conn.call("workspace.delete", json!({"workspace": "local/workspace/ktrlr:ktrlr"})).unwrap_err();
    assert!(unconfirmed["message"].as_str().unwrap().contains("built_in.removed"), "{unconfirmed}");
    let deleted = conn.call("workspace.delete", json!({"workspace": "local/workspace/ktrlr:ktrlr", "confirmed": true})).unwrap();
    assert_eq!(deleted["trashed"], false, "{deleted}");
    assert!(!workspace_ids(&mut conn).contains(&"local/workspace/ktrlr:ktrlr".to_owned()));

    // The delete sticks across restarts, and taking its entry out of plugins.json brings it back without one.
    h.restart();
    let mut conn = h.conn();
    assert!(!workspace_ids(&mut conn).contains(&"local/workspace/ktrlr:ktrlr".to_owned()), "a restart keeps it deleted");
    let state = h.paths.config_home.join("plugins.json");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(written["built_in"]["removed"], json!(["workspace:ktrlr"]), "{written}");
    std::fs::write(&state, r#"{"built_in": {"removed": []}}"#).unwrap();
    wait_until("taking the entry out brings the workspace back without a restart", || workspace_ids(&mut conn).contains(&"local/workspace/ktrlr:ktrlr".to_owned()));
}

#[test]
fn a_root_the_old_daemon_seeded_moves_its_ktrlr_workspace_into_personal_and_the_built_in_one_starts_removed() {
    let h = Harness::start_full(
        |paths, _| {
            let root = paths.config_home.join("workspaces");
            workspace_folder(&root, "ktrlr", "My Ktrlr");
            std::fs::write(root.join(".ktrlr-seeded"), "package ktrlr\nworkspace ktrlr\n").unwrap();
        },
        Vec::new(),
        true,
        None,
    );
    let mut conn = h.conn();
    let ids = workspace_ids(&mut conn);
    assert!(ids.contains(&"local/workspace/personal:ktrlr".to_owned()) && !ids.contains(&"local/workspace/ktrlr:ktrlr".to_owned()), "{ids:?}");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.config_home.join("plugins.json")).unwrap()).unwrap();
    assert_eq!(written["built_in"]["removed"], json!(["workspace:ktrlr"]), "{written}");
}

const CHAT_COMMAND: &str =
    "claude --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";

/// A harness whose workspace root already holds the workspace `home`.
fn chat_harness() -> Harness {
    Harness::start_seeded(|paths, _| {
        let dir = personal(&paths.config_home).join("workspaces/home");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), format!("version: 6\nname: Home\ncommand: {}\n", json!(CHAT_COMMAND))).unwrap();
    })
}

/// Starts the chat "Plan it" in chat_harness's Home workspace and answers its id.
fn create_chat(conn: &mut Conn) -> String {
    conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home"})).unwrap()["id"].as_str().unwrap().to_owned()
}

fn chat_folder(h: &Harness) -> String {
    personal(&h.paths.config_home).join("workspaces/home").to_string_lossy().into_owned()
}

/// Sets `agents.open_in` in daemon.json under the running daemon and waits until it applies.
fn open_in_live(h: &Harness, open_in: Value) {
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"agents": {"open_in": open_in}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
}

/// The terminals named `name` that have not ended, oldest first.
fn live_agents(h: &Harness, name: &str) -> Vec<Terminal> {
    h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.terminal"] == name && !matches!(t.state.as_str(), "ended" | "finished")).collect()
}

fn chat_terminals(h: &Harness) -> Vec<Terminal> {
    h.fake.terminals().into_iter().filter(|t| t.labels.get("ktrlr.role").is_some_and(|r| r == "agent")).collect()
}

/// The agents of a session as `session.show` lists them, oldest first: name, state and view.
fn agent_rows(conn: &mut Conn, session: &str) -> Vec<(String, String, String)> {
    let shown = conn.call("session.show", json!({"session": session})).unwrap();
    shown["agents"].as_array().unwrap().iter().map(|a| (a["name"].as_str().unwrap().to_owned(), a["state"].as_str().unwrap().to_owned(), a["view"].as_str().unwrap().to_owned())).collect()
}

fn row(name: &str, state: &str, view: &str) -> (String, String, String) {
    (name.to_owned(), state.to_owned(), view.to_owned())
}

/// The agent's own line in an agent terminal's argv: the single-quoted word `ktrl hook agent-launch` runs with `-ic`
/// or `-c` (`agent_sessions::revivable`), unquoted. Any other terminal answers its last word.
fn launched_line(terminal: &Terminal) -> String {
    let script = terminal.argv.get(2).cloned().unwrap_or_default();
    let Some(at) = script.find("agent-launch --socket ") else { return terminal.argv.last().cloned().unwrap_or_default() };
    let rest = &script[at..];
    let open = rest.find(" -ic '").map(|i| i + " -ic '".len()).or_else(|| rest.find(" -c '").map(|i| i + " -c '".len())).expect("the line is quoted");
    let mut chars = rest[open..].chars().peekable();
    let mut line = String::new();
    while let Some(c) = chars.next() {
        if c != '\'' {
            line.push(c);
            continue;
        }
        // POSIX quoting writes a quote inside a quoted word as '\''.
        let escaped: String = chars.clone().take(2).collect();
        if escaped != "\\'" {
            break;
        }
        chars.nth(1);
        chars.next_if_eq(&'\'');
        line.push('\'');
    }
    line
}

fn argv_flag(terminal: &Terminal, flag: &str) -> String {
    let line = &launched_line(terminal);
    let rest = line.split_once(&format!("{flag} ")).unwrap_or_else(|| panic!("no {flag} in {line}")).1;
    rest.split_whitespace().next().unwrap().to_owned()
}

#[test]
fn a_chat_starts_one_agent_terminal_in_the_workspace_folder() {
    let h = chat_harness();
    let mut conn = h.conn();
    let folder = chat_folder(&h);
    let view = conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home", "prompt": "it's \"hot\""})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    let id = bare(&id).to_owned();
    assert_eq!(
        (view["kind"].as_str(), view["state"].as_str(), view["owned"].as_bool(), view["path"].as_str(), view["remote"].as_str()),
        (Some("chat"), Some("active"), Some(false), Some(folder.as_str()), Some("")),
        "{view}"
    );
    assert_eq!(view["workspace"], "local/workspace/personal:home", "clients see the workspace id");
    assert_eq!(names(&view), [("claude".into(), "agent".into())]);
    assert!(view.get("token_hash").is_none());

    let agents = chat_terminals(&h);
    assert_eq!((h.fake.terminals().len(), agents.len()), (1, 1), "a chat has no shell behind the agent");
    let agent = &agents[0];
    assert_eq!(agent.cwd, folder);
    assert_eq!(agent.labels["ktrlr.session"], id);
    assert_eq!(agent.argv.len(), 3, "the login shell runs the one command line: {:?}", agent.argv);
    assert!(agent.argv[1].ends_with('c'), "{:?}", agent.argv);
    let line = &launched_line(agent);
    let uuid = argv_flag(agent, "--session-id");
    assert_eq!(uuid.len(), 36, "{line}");
    assert!(line.contains(&format!("--mcp-config '{folder}/.mcp.json'")), "{line}");
    assert!(line.ends_with(r#"-- 'it'\''s "hot"'"#), "the prompt is shell quoted: {line}");
    assert!(std::path::Path::new(&folder).join(".mcp.json").is_file(), "the agent files are regenerated on create");
    let stored = h.fake.core.lock().unwrap().env[&agent.address].clone();
    assert_eq!(stored["KTRLR_SESSION"], h.caller_token(&id));
    assert_eq!(stored["KTRLR_VIEW"], "terminal");

    let shown = conn.call("session.show", json!({"session": &id})).unwrap();
    assert_eq!(held_in(&shown), uuid.as_str());
    let listed = conn.call("session.list", json!({})).unwrap();
    assert_eq!(listed["sessions"][0]["kind"], "chat");
    let workspace = conn.call("workspace.show", json!({"workspace": "local/workspace/personal:home"})).unwrap();
    assert_eq!(workspace["chats"], 1);
    assert_eq!(conn.call("workspace.list", json!({})).unwrap()["workspaces"][0]["chats"], 1);

    let taken = conn.call("session.create", json!({"name": "plan IT", "workspace": "local/workspace/personal:home"})).unwrap_err();
    assert_eq!(kind(&taken), "conflict", "a chat shares the slug space of code sessions");
}

#[test]
fn a_chat_create_that_cannot_work_saves_nothing() {
    let h = chat_harness();
    std::fs::create_dir_all(personal(&h.paths.config_home).join("workspaces/broken")).unwrap();
    std::fs::write(personal(&h.paths.config_home).join("workspaces/broken/agent-workspace.yaml"), "version: 6\nfoo: bar\n").unwrap();
    let mut conn = h.conn();
    wait_until("the watcher sees the folders", || workspace_ids(&mut conn).len() >= 2);
    let folder = h.folder("code");

    let missing = conn.call("session.create", json!({"name": "a", "workspace": "local/workspace/personal:nope"})).unwrap_err();
    assert_eq!(kind(&missing), "not_found");
    assert!(missing["message"].as_str().unwrap().contains("local/workspace/personal:nope"), "{missing}");
    let broken = conn.call("session.create", json!({"name": "b", "workspace": "local/workspace/personal:broken"})).unwrap_err();
    assert_eq!(kind(&broken), "invalid");
    assert!(broken["message"].as_str().unwrap().contains("local/workspace/personal:broken"), "{broken}");
    for (field, value) in [("remote", json!("git@host:a/b.git")), ("path", json!(folder)), ("no_agent", json!(true)), ("terminal", json!(["x"])), ("clone", json!("full"))] {
        let mut params = json!({"name": "c", "workspace": "local/workspace/personal:home"});
        params[field] = value;
        let refused = conn.call("session.create", params).unwrap_err();
        assert_eq!(kind(&refused), "invalid", "{field}");
        assert!(refused["message"].as_str().unwrap().contains(field), "{refused}");
    }
    let other_machine = conn.call("session.create", json!({"name": "d", "workspace": "local/workspace/personal:home", "machine": "box"})).unwrap_err();
    assert_eq!(kind(&other_machine), "invalid");
    assert_eq!(kind(&conn.call("session.create", json!({"name": "e", "workspace": "home"})).unwrap_err()), "invalid", "a bare key names no machine");

    assert!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"].as_array().unwrap().is_empty());
    assert!(h.fake.terminals().is_empty());
}

#[test]
fn a_new_workspace_chat_starts_with_its_folder_trusted_for_claude() {
    let h = chat_harness();
    let mut conn = h.conn();
    let config = h.paths.data_home.join("claude/.claude.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, json!({"numStartups": 3}).to_string()).unwrap();
    let folder = std::fs::canonicalize(chat_folder(&h)).unwrap();
    let created = conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home", "prompt": "go"})).unwrap();
    let trusted = |config: &std::path::Path| -> Value {
        serde_json::from_str::<Value>(&std::fs::read_to_string(config).unwrap()).unwrap()["projects"][folder.to_string_lossy().as_ref()]["hasTrustDialogAccepted"].clone()
    };
    assert_eq!(trusted(&config), true, "claude must not stop on its folder-trust question before the prompt");
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(kept["numStartups"], 3, "the rest of the person's config stays");

    // A start after a stop trusts it again, for a person who reset claude's trust in between.
    let id = created["id"].as_str().unwrap().to_owned();
    conn.call("session.stop", json!({"session": &id})).unwrap();
    std::fs::write(&config, "{}").unwrap();
    conn.call("session.start", json!({"session": &id})).unwrap();
    assert_eq!(trusted(&config), true);
}

#[test]
fn a_stopped_chat_resumes_only_when_the_agent_holds_its_conversation() {
    let h = chat_harness();
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home"})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let first = held_in(&created).as_str().unwrap().to_owned();

    assert_eq!(kind(&conn.call("session.start", json!({"session": &id})).unwrap_err()), "conflict", "an active chat is already running");
    conn.call("session.stop", json!({"session": &id})).unwrap();
    let projects = h.paths.data_home.join("claude/projects/-work");
    std::fs::create_dir_all(&projects).unwrap();

    // The agent wrote nothing, so there is no conversation to resume.
    let fresh = conn.call("session.start", json!({"session": &id})).unwrap();
    let second = held_in(&fresh).as_str().unwrap().to_owned();
    assert_eq!(second, first, "an id the agent never wrote starts a new conversation under that id");
    assert!(fresh["props"]["ktrlr.note"].as_str().unwrap().contains("new conversation"), "{fresh}");
    let agents = chat_terminals(&h);
    assert_eq!(agents.len(), 1);
    assert_eq!(argv_flag(&agents[0], "--session-id"), second);
    assert!(!launched_line(&agents[0]).contains("--resume"));

    conn.call("session.stop", json!({"session": &id})).unwrap();
    std::fs::write(projects.join(format!("{second}.jsonl")), "{}").unwrap();
    let resumed = conn.call("session.start", json!({"session": &id})).unwrap();
    assert_eq!(held_in(&resumed), second.as_str());
    assert!(resumed["props"].get("ktrlr.note").is_none(), "{resumed}");
    assert_eq!(argv_flag(&chat_terminals(&h)[0], "--resume"), second);
}

/// t-qrs9u7e5 and the no-main-agent design: pi opened in a claude chat is an agent of its own, with a conversation of its own. Closing it and
/// opening pi again brings the same agent back on that conversation, and claude's conversation never reaches it.
#[test]
fn reopening_pi_in_a_claude_chat_resumes_pis_own_last_conversation() {
    let h = chat_harness();
    let mut conn = h.conn();
    let id = create_chat(&mut conn);
    let claudes = held_conversation(&mut conn, &id);
    let folder = std::fs::canonicalize(chat_folder(&h)).unwrap();
    let pi_sessions = h.paths.data_home.join("pi/sessions").join(format!("--{}--", folder.to_string_lossy().trim_start_matches('/').replace('/', "-")));
    std::fs::create_dir_all(&pi_sessions).unwrap();

    let opened = conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    assert_eq!(opened["agent"], "pi");
    let first = live_agents(&h, "pi").pop().expect("pi runs beside claude");
    let pis = first.labels["ktrlr.agent_session"].clone();
    assert_ne!(pis, claudes, "claude's conversation is not pi's");
    assert!(!launched_line(&first).contains(&claudes), "{}", launched_line(&first));
    std::fs::write(pi_sessions.join(format!("2026-12-14T00-00-00-000Z_{pis}.jsonl")), "{}").unwrap();

    conn.call("conversation.close", json!({"session": &id, "agent": "pi"})).unwrap();
    assert!(live_agents(&h, "pi").is_empty());
    let again = conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    assert_eq!(again["agent"], "pi", "the closed agent comes back under its name");
    let back = live_agents(&h, "pi").pop().expect("pi runs again");
    assert_eq!(back.labels["ktrlr.agent_session"], pis, "on pi's own conversation");
    let line = launched_line(&back);
    assert!(line.contains(&pis) && !line.contains(&claudes), "{line}");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal"), row("pi", "running", "terminal")], "no third agent");
    assert_eq!(held_conversation(&mut conn, &id), claudes, "claude keeps its own");
}

/// t-tzowuj8q: a chat lives as long as one of its agents does. Its own agent's exit leaves an agent tab beside it
/// running, and the chat stops when the last one ends.
#[test]
fn a_chat_stays_active_until_its_last_agent_exits_and_the_other_agent_keeps_its_conversation() {
    let h = Harness::start_seeded(|paths, _| {
        let claude = executable(&paths.config_home.join("bin/claude"), STUB_CLAUDE);
        let dir = paths.config_home.join("workspaces/cv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Cv\n").unwrap();
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": {"profiles": {"claude": {"command": claude.to_string_lossy()}}}}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let pi = executable(&h.paths.config_home.join("bin/pi"), STUB_PI);
    let created = conn.call("session.create", json!({"name": "Two agents", "workspace": "local/workspace/personal:cv"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": pi.to_string_lossy(), "resume": "p-old"})).unwrap();
    let own = live_agents(&h, "claude").pop().expect("the chat's own agent runs");
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();

    h.fake.exit(&own.address, 0);
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    wait_until("the chat's own agent to be gone from its terminals", || {
        let shown = h.conn().call("session.show", json!({"session": id})).unwrap();
        shown["terminals"].as_array().is_some_and(|all| all.iter().all(|t| t["name"] != "claude"))
    });
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["state"], "active", "pi still runs");
    let tab = live_agents(&h, "pi").pop().expect("the pi tab outlives the chat's own agent");
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(held_in(&shown), tab.labels["ktrlr.agent_session"].as_str(), "{shown}");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "closed", "terminal"), row("pi", "running", "terminal")]);

    h.fake.exit(&tab.address, 0);
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    wait_for_state(&mut conn, &id, "stopped");
}

/// The history picker in a chat (t-ablet9y7): a past conversation opens as an extra agent tab through the workspace's
/// command, with no shell behind it, and the chat's own agent keeps running.
#[test]
fn a_chat_resumes_a_past_conversation_as_an_extra_agent_tab() {
    let h = chat_harness();
    let mut conn = h.conn();
    let id = create_chat(&mut conn);
    let folder = chat_folder(&h);
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("c-past.jsonl"), format!("{}\n", json!({"type": "user", "message": {"content": "Plan the trip"}}))).unwrap();

    let listed = conn.call("conversation.history", json!({"session": &id})).unwrap();
    assert_eq!((listed["agent"].as_str(), listed["conversations"][0]["id"].as_str()), (Some("claude"), Some("c-past")), "{listed}");

    conn.call("session.open", json!({"session": &id, "terminal": "agent", "resume": "c-past"})).unwrap();
    let agents = chat_terminals(&h);
    assert_eq!(agents.len(), 2, "the chat's own agent keeps running beside the resumed one");
    let resumed = agents.iter().find(|t| t.labels.get("ktrlr.agent_session").map(String::as_str) == Some("c-past")).expect("a terminal holds c-past");
    assert_eq!(argv_flag(resumed, "--resume"), "c-past");
    assert!(launched_line(resumed).contains("--mcp-config"), "the workspace's command runs it: {}", launched_line(resumed));
    assert_eq!(h.fake.terminals().len(), 2, "a chat has no shell behind an agent");

    let plain = conn.call("session.open", json!({"session": &id, "terminal": "agent"})).unwrap();
    assert_eq!(plain["agent"], "claude-3", "a chat holds several agents: a plain open is a new claude beside the two that run");
    assert_eq!(chat_terminals(&h).len(), 3);
}

#[test]
fn a_chat_whose_workspace_is_gone_does_not_start() {
    let h = chat_harness();
    let mut conn = h.conn();
    let id = create_chat(&mut conn);
    conn.call("session.stop", json!({"session": &id})).unwrap();
    std::fs::remove_dir_all(chat_folder(&h)).unwrap();
    let error = conn.call("session.start", json!({"session": &id})).unwrap_err();
    assert_eq!(kind(&error), "not_found");
    assert!(error["message"].as_str().unwrap().contains("local/workspace/personal:home"), "{error}");
    let after = conn.call("session.show", json!({"session": &id})).unwrap();
    assert_eq!((after["state"].as_str(), after["path"].as_str()), (Some("stopped"), Some(chat_folder(&h).as_str())), "nothing changed");
    assert!(h.fake.terminals().is_empty());
}

#[test]
fn deleting_a_chat_ends_its_terminal_and_leaves_the_folder() {
    let h = chat_harness();
    let mut conn = h.conn();
    let folder = chat_folder(&h);
    std::fs::write(std::path::Path::new(&folder).join("notes.md"), "keep").unwrap();
    let id = create_chat(&mut conn);
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions", "workspaces"]})).unwrap();

    let deleted = conn.call("session.delete", json!({"session": &id})).unwrap();
    assert_eq!((deleted["id"].as_str(), deleted["removed"].as_bool()), (Some(id.as_str()), Some(false)));
    assert!(h.fake.terminals().is_empty());
    assert_eq!(std::fs::read_to_string(std::path::Path::new(&folder).join("notes.md")).unwrap(), "keep");
    assert_eq!(kind(&conn.call("session.show", json!({"session": &id})).unwrap_err()), "not_found");
    assert_eq!(conn.call("workspace.show", json!({"workspace": "local/workspace/personal:home"})).unwrap()["chats"], 0);
    let changed = sub.event_matching(|kind, data| kind == "workspace.changed" && data["workspaces"][0]["chats"] == 0);
    assert_eq!(changed["ids"], json!(["local/workspace/personal:home"]));

    let again = conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home"}));
    assert!(again.is_ok(), "deleting frees the name");
    let chat = again.unwrap();
    assert_eq!(chat["refuses"], json!(["session.recycle"]), "the view names what a chat does not support: a chat takes more agents and a switch");
    // Hayden, t-xou98hs8: the app's Delete asks session.risk first, so a chat answers it with nothing at risk.
    let risk = conn.call("session.risk", json!({"session": chat["id"]})).unwrap();
    assert_eq!((risk["owned"].as_bool(), risk["dirty"].clone(), risk["unpushed"].clone()), (Some(false), json!([]), json!([])), "{risk}");
    assert!(risk["reason"].as_str().is_some_and(|r| r.contains("no checkout")), "{risk}");
    let refused = conn.call("session.recycle", json!({"session": chat["id"]})).unwrap_err();
    assert_eq!(kind(&refused), "invalid", "session.recycle does not apply to a chat: {refused:?}");
    assert_eq!(conn.call("session.show", json!({"session": chat["id"]})).unwrap()["state"], "active", "a refused op leaves the chat as it was");
    assert_eq!(conn.call("session.open", json!({"session": chat["id"], "terminal": "agent"})).unwrap()["agent"], "claude-2", "a chat takes another agent");
}

#[test]
fn a_batch_may_hold_chats() {
    let h = chat_harness();
    let mut conn = h.conn();
    let folder = h.folder("code");
    let out = conn
        .call("session.create", json!({"sessions": [{"name": "chat one", "workspace": "local/workspace/personal:home"}, {"name": "code one", "path": folder, "no_agent": true}], "wait": true}))
        .unwrap();
    let results = out["results"].as_array().unwrap();
    assert_eq!(results.iter().map(|r| r["status"].as_str().unwrap()).collect::<Vec<_>>(), ["active", "active"], "{out}");
    assert_eq!((results[0]["session"]["kind"].as_str(), results[0]["run_id"].is_null()), (Some("chat"), true));
    assert_eq!(results[1]["session"]["kind"], "code");

    let bad = conn.call("session.create", json!({"sessions": [{"name": "x", "workspace": "local/workspace/nope"}, {"name": "y", "path": folder, "no_agent": true}]})).unwrap_err();
    assert_eq!(kind(&bad), "invalid");
    assert_eq!(conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().len(), 2, "a bad entry creates none");
}

const PROMPT_COMMAND: &str = "claude {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";

fn root_of(h: &Harness) -> PathBuf {
    personal(&h.paths.config_home).join("workspaces")
}

fn fake_trash(h: &Harness) -> PathBuf {
    h.paths.data_home.join("fake-trash")
}

fn message(error: &Value) -> String {
    error["message"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn workspace_create_writes_the_folder_lists_it_and_refuses_what_is_invalid() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["workspaces"]})).unwrap();

    let schedule = json!({"id": "daily", "cron": "0 9 * * *", "prompt": "check in", "on_missed": "skip"});
    let row = conn
        .call(
            "workspace.create",
            json!({"plugin": "personal", "machine": "local", "dir": "plan", "name": "Plan", "permission": "auto", "agent": {"requires": ["claude"], "extras": {"claude": ["--settings", "hooks.json"], "pi": []}}, "mcps": ["playwright"], "context": "Be brief.", "schedules": [schedule]}),
        )
        .unwrap();
    assert_eq!((row["id"].as_str(), row["name"].as_str(), row["external"].as_bool(), row["chats"].as_u64()), (Some("local/workspace/personal:plan"), Some("Plan"), Some(false), Some(0)), "{row}");
    assert_eq!((row["mcps"].clone(), row["schedules"][0]["on_missed"].clone()), (json!(["playwright"]), json!("skip")), "{row}");
    assert_eq!(row["problems"], json!([]), "{row}");

    let folder = root_of(&h).join("plan");
    assert_eq!(std::fs::read_to_string(folder.join("AGENTS.md")).unwrap().lines().next(), Some("# Plan"), "an AGENTS.md stub, which generate then points at AGENTS.gen.md");
    assert!(folder.join("AGENTS.gen.md").is_file() && folder.join(".mcp.json").is_file(), "create generates the agent files");
    let written = std::fs::read_to_string(folder.join("agent-workspace.yaml")).unwrap();
    assert!(written.contains("version: 7") && written.contains("permission: auto") && !written.contains("command") && !written.contains("pi"), "{written}");
    assert_eq!((row["permission"].clone(), row["agent"].clone()), (json!("auto"), json!({"requires": ["claude"], "extras": {"claude": ["--settings", "hooks.json"]}})), "{row}");
    assert_eq!(workspace_ids(&mut conn), ["local/workspace/personal:plan"], "the next read sees the write");
    let shown = conn.call("workspace.show", json!({"workspace": "local/workspace/personal:plan"})).unwrap();
    assert_eq!(shown["context"], "Be brief.");
    let event = sub.event_matching(|kind, data| kind == "workspace.changed" && data["ids"] == json!(["local/workspace/personal:plan"]));
    assert_eq!(event["workspaces"][0]["id"], "local/workspace/personal:plan");

    let unplaced = conn.call("workspace.create", json!({"dir": "elsewhere", "name": "Elsewhere"})).unwrap_err();
    assert_eq!(kind(&unplaced), "invalid");
    assert!(message(&unplaced).contains("name the plugin to make it in"), "{unplaced}");
    let again = conn.call("workspace.create", json!({"plugin": "personal", "dir": "plan", "name": "Plan"})).unwrap_err();
    assert_eq!(kind(&again), "invalid");
    assert!(message(&again).contains("already exists"), "{again}");
    for bad in ["../escape", "a/b", ".shared", ""] {
        let error = conn.call("workspace.create", json!({"plugin": "personal", "dir": bad, "name": "X"})).unwrap_err();
        assert_eq!(kind(&error), "invalid", "{bad:?}: {error}");
    }
    for (bad, needle) in [(json!({"permission": "yolo"}), "permission"), (json!({"agent": {"sandbox": "maybe"}}), "sandbox")] {
        let mut params = json!({"plugin": "personal", "dir": "badkey", "name": "X"});
        params.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        let refused = conn.call("workspace.create", params).unwrap_err();
        assert_eq!(kind(&refused), "invalid", "{refused}");
        assert!(message(&refused).contains(needle), "{refused}");
    }
    let cron = conn.call("workspace.create", json!({"plugin": "personal", "dir": "badcron", "name": "X", "schedules": [{"id": "s", "cron": "nope", "prompt": "p"}]})).unwrap_err();
    assert_eq!(kind(&cron), "invalid");
    assert!(message(&cron).contains("schedule"), "{cron}");
    let folders: Vec<String> = std::fs::read_dir(root_of(&h)).unwrap().flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(folders, ["plan"], "a refused create leaves no folder");
    assert_eq!(kind(&conn.call("workspace.create", json!({"plugin": "personal", "machine": "box", "dir": "x", "name": "X"})).unwrap_err()), "not_found", "box is no linked machine");
}

#[test]
fn workspace_update_changes_the_manifest_and_refuses_external_broken_and_invalid() {
    let h = Harness::start();
    let mut conn = h.conn();
    conn.call("workspace.create", json!({"plugin": "personal", "dir": "plan", "name": "Plan", "skills": ["infra"]})).unwrap();
    let manifest = root_of(&h).join("plan/agent-workspace.yaml");

    let row = conn.call("workspace.update", json!({"workspace": "local/workspace/personal:plan", "name": "Planner", "mcps": ["playwright"], "context": "Ask first.", "schedules": [{"id": "daily", "cron": "0 9 * * *", "prompt": "hi"}]})).unwrap();
    assert_eq!(
        (row["name"].as_str(), row["mcps"].clone(), row["skills"].clone(), row["schedules"][0]["id"].clone()),
        (Some("Planner"), json!(["playwright"]), json!(["infra"]), json!("daily")),
        "{row}"
    );
    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(text.contains("name: Planner") && text.contains("Ask first.") && text.contains("infra"), "{text}");
    assert!(std::fs::read_to_string(root_of(&h).join("plan/AGENTS.gen.md")).unwrap().contains("Ask first."), "update regenerates");

    let cleared = conn.call("workspace.update", json!({"workspace": "local/workspace/personal:plan", "mcps": [], "schedules": []})).unwrap();
    assert_eq!((cleared["mcps"].clone(), cleared["schedules"].clone()), (json!([]), json!([])));

    let before = std::fs::read_to_string(&manifest).unwrap();
    let invalid = conn.call("workspace.update", json!({"workspace": "local/workspace/personal:plan", "permission": "yolo"})).unwrap_err();
    assert_eq!(kind(&invalid), "invalid");
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), before, "a refused update writes nothing");
    assert_eq!(kind(&conn.call("workspace.update", json!({"workspace": "local/workspace/personal:plan"})).unwrap_err()), "invalid", "a field is needed");
    assert_eq!(kind(&conn.call("workspace.update", json!({"workspace": "local/workspace/personal:nope", "name": "x"})).unwrap_err()), "not_found");

    std::fs::write(&manifest, "version: 6\nname: Plan\ncommand: claude\nfuture_key: 1\n").unwrap();
    wait_until("the watcher sees the edit", || conn.call("workspace.show", json!({"workspace": "local/workspace/personal:plan"})).unwrap()["problems"] != json!([]));
    let broken = conn.call("workspace.update", json!({"workspace": "local/workspace/personal:plan", "name": "x"})).unwrap_err();
    assert_eq!(kind(&broken), "invalid");
    assert!(std::fs::read_to_string(&manifest).unwrap().contains("future_key"), "a broken manifest is left alone");

    let outside = tempfile::tempdir().unwrap();
    workspace_folder(outside.path(), "gtm", "GTM");
    conn.call("plugin.add", json!({"path": outside.path().join("gtm").to_str().unwrap()})).unwrap();
    let refused = conn.call("workspace.update", json!({"workspace": "local/workspace/gtm:gtm", "name": "x"})).unwrap_err();
    assert_eq!(kind(&refused), "invalid");
    assert!(message(&refused).contains("external"), "{refused}");
    assert!(std::fs::read_to_string(outside.path().join("gtm/agent-workspace.yaml")).unwrap().contains("name: GTM"));
}

#[test]
fn workspace_delete_needs_confirmed_then_deletes_its_chats_and_trashes_the_folder() {
    let h = chat_harness();
    let mut conn = h.conn();
    wait_until("the watcher sees the folder", || !workspace_ids(&mut conn).is_empty());
    conn.call("session.create", json!({"name": "one", "workspace": "local/workspace/personal:home"})).unwrap();
    conn.call("session.create", json!({"name": "two", "workspace": "local/workspace/personal:home"})).unwrap();

    let refused = conn.call("workspace.delete", json!({"workspace": "local/workspace/personal:home"})).unwrap_err();
    assert_eq!(kind(&refused), "invalid");
    let text = message(&refused);
    assert!(text.contains("Trash") && text.contains("2 chat"), "{text}");
    assert!(root_of(&h).join("home").is_dir() && conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().len() == 2, "an unconfirmed delete changes nothing");

    let out = conn.call("workspace.delete", json!({"workspace": "local/workspace/personal:home", "confirmed": true})).unwrap();
    assert_eq!((out["id"].as_str(), out["chats_deleted"].as_u64(), out["trashed"].as_bool()), (Some("local/workspace/personal:home"), Some(2), Some(true)), "{out}");
    assert!(conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().is_empty());
    assert!(chat_terminals(&h).is_empty(), "the chats' terminals ended");
    assert!(!root_of(&h).join("home").exists(), "nothing remains in the root");
    assert!(fake_trash(&h).join("home/agent-workspace.yaml").is_file(), "the folder is in the Trash");
    assert_eq!(workspace_ids(&mut conn), Vec::<String>::new());
    assert_eq!(kind(&conn.call("workspace.delete", json!({"workspace": "local/workspace/personal:home", "confirmed": true})).unwrap_err()), "not_found");
}

#[test]
fn deleting_an_outside_path_workspace_only_removes_its_plugin_entry() {
    let h = Harness::start();
    let mut conn = h.conn();
    let outside = tempfile::tempdir().unwrap();
    workspace_folder(outside.path(), "gtm", "GTM");
    conn.call("plugin.add", json!({"path": outside.path().join("gtm").to_str().unwrap()})).unwrap();
    let id = "local/workspace/gtm:gtm".to_owned();
    let external = conn.call("workspace.show", json!({"workspace": &id})).unwrap();
    assert_eq!((external["external"].as_bool(), workspace_ids(&mut conn).contains(&id)), (Some(true), true), "{external}");

    let refused = conn.call("workspace.delete", json!({"workspace": &id})).unwrap_err();
    assert!(message(&refused).contains("folder stays"), "{refused}");
    let out = conn.call("workspace.delete", json!({"workspace": &id, "confirmed": true})).unwrap();
    assert_eq!(out["trashed"], false);
    assert!(outside.path().join("gtm/agent-workspace.yaml").is_file(), "the folder stays");
    assert!(!fake_trash(&h).exists(), "nothing went to the Trash");
    assert!(!workspace_ids(&mut conn).contains(&id));
    let index = std::fs::read_to_string(h.paths.config_home.join("plugins/personal/ktrlr-plugins.yaml")).unwrap();
    assert!(!index.contains("gtm") && index.contains("personal"), "{index}");
}

#[test]
fn plugin_add_lists_an_outside_folder_and_refuses_the_rest() {
    let h = Harness::start();
    let mut conn = h.conn();
    let outside = tempfile::tempdir().unwrap();
    workspace_folder(outside.path(), "gtm", "GTM");
    std::fs::create_dir_all(outside.path().join("Bad_Name")).unwrap();
    let collection = h.paths.config_home.join("plugins/personal");
    let inside = collection.join("personal");

    let good = outside.path().join("gtm");
    let row = conn.call("plugin.add", json!({"machine": "local", "path": good.to_str().unwrap()})).unwrap();
    assert_eq!((row["name"].as_str(), row["description"].as_str(), row["enabled"].as_bool(), row["machine"].as_str()), (Some("gtm"), Some("GTM"), Some(true), Some("local")), "{row}");
    assert!(workspace_ids(&mut conn).contains(&"local/workspace/gtm:gtm".to_owned()), "the next read sees the add");
    assert!(!good.join("AGENTS.gen.md").exists(), "an add writes nothing into the folder");
    let switches = std::fs::read_to_string(h.paths.config_home.join("plugins.json")).unwrap();
    assert!(switches.contains("\"gtm\"") && switches.contains("true"), "a plugin added here is on here: {switches}");
    let named = conn.call("plugin.add", json!({"path": outside.path().join("Bad_Name").to_str().unwrap(), "name": "renamed", "description": "Mine."})).unwrap();
    assert_eq!((named["name"].as_str(), named["description"].as_str()), (Some("renamed"), Some("Mine.")));

    for (input, kind_wanted, why) in [
        (json!({"path": outside.path().join("missing").to_str().unwrap()}), "invalid", "not a folder"),
        (json!({"path": inside.to_str().unwrap()}), "invalid", "inside the collection"),
        (json!({"path": good.to_str().unwrap(), "name": "other"}), "conflict", "already the plugin gtm"),
        (json!({"path": outside.path().to_str().unwrap(), "name": "gtm"}), "conflict", "taken"),
        (json!({"path": outside.path().to_str().unwrap(), "name": "ktrlr"}), "invalid", "reserved"),
        (json!({"path": outside.path().to_str().unwrap(), "name": "Nope"}), "invalid", "not a plugin id"),
        (json!({"path": "relative/dir"}), "invalid", "absolute"),
    ] {
        let error = conn.call("plugin.add", input.clone()).unwrap_err();
        assert_eq!(kind(&error), kind_wanted, "{input}: {error}");
        assert!(message(&error).contains(why), "{input}: {error}");
    }
    assert_eq!(kind(&conn.call("plugin.add", json!({"machine": "box", "path": "/x"})).unwrap_err()), "not_found", "box is no linked machine");

    let made = conn.call("plugin.new", json!({"name": "homelab"})).unwrap();
    assert_eq!((made["name"].as_str(), made["enabled"].as_bool(), made["origin"].as_str()), (Some("homelab"), Some(true), Some("mine")), "{made}");
    assert!(collection.join("homelab/workspaces").is_dir());
    workspace_folder(&collection.join("homelab/workspaces"), "ops", "Ops");
    wait_until("the new plugin's workspace to load", || workspace_ids(&mut conn).contains(&"local/workspace/homelab:ops".to_owned()));
    assert_eq!(kind(&conn.call("plugin.new", json!({"name": "homelab"})).unwrap_err()), "conflict");
    std::fs::create_dir_all(collection.join("stray")).unwrap();
    assert_eq!(kind(&conn.call("plugin.new", json!({"name": "stray"})).unwrap_err()), "conflict", "an existing folder is not taken over");
    let index = std::fs::read_to_string(collection.join("ktrlr-plugins.yaml")).unwrap();
    assert!(index.contains("name: \"homelab\"") && index.contains("path: ") && !index.contains("stray"), "{index}");
}

#[test]
fn an_agent_can_make_a_plugin_and_add_an_outside_folder() {
    let h = chat_harness();
    let outside = tempfile::tempdir().unwrap();
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home"})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let token = token_of(&h, &id);
    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), Some(&token));
    agent.call("plugin.add", json!({"path": outside.path().to_str().unwrap(), "name": "outside"})).unwrap();
    let made = agent.call("plugin.new", json!({"name": "mine"})).unwrap();
    assert_eq!((made["name"].as_str(), made["enabled"].as_bool()), (Some("mine"), Some(true)), "{made}");
}

#[test]
fn plugin_new_takes_a_title_and_set_title_changes_it_live_for_the_own_collection_only() {
    let h = Harness::start();
    let mut conn = h.conn();
    let collection = h.paths.config_home.join("plugins/personal");
    let index_path = collection.join("ktrlr-plugins.yaml");

    let made = conn.call("plugin.new", json!({"name": "homelab", "title": "Home Lab"})).unwrap();
    assert_eq!((made["name"].as_str(), made["title"].as_str()), (Some("homelab"), Some("Home Lab")), "{made}");
    assert_eq!(plugin_row(&mut conn, "homelab")["title"], "Home Lab");
    let plain = conn.call("plugin.new", json!({"name": "plain"})).unwrap();
    assert!(plain["title"].is_null(), "{plain}");

    let changed = conn.call("plugin.set_title", json!({"plugin": "plain", "title": "  Plain Jane "})).unwrap();
    assert_eq!(changed["title"], "Plain Jane", "{changed}");
    assert_eq!(plugin_row(&mut conn, "plain")["title"], "Plain Jane", "the running daemon lists the new title with no restart");
    assert_eq!(plugin_row(&mut conn, "homelab")["title"], "Home Lab", "another entry keeps its title");
    let cleared = conn.call("plugin.set_title", json!({"plugin": "homelab", "title": ""})).unwrap();
    assert!(cleared["title"].is_null(), "{cleared}");
    assert!(plugin_row(&mut conn, "homelab")["title"].is_null());
    let index = std::fs::read_to_string(&index_path).unwrap();
    assert!(!index.contains("Home Lab") && index.contains("Plain Jane"), "{index}");

    let untouched = std::fs::read_to_string(&index_path).unwrap();
    let built_in = conn.call("plugin.set_title", json!({"plugin": "ktrlr", "title": "Mine"})).unwrap_err();
    assert_eq!(kind(&built_in), "invalid", "{built_in}");
    let missing = conn.call("plugin.set_title", json!({"plugin": "nope", "title": "x"})).unwrap_err();
    assert_eq!(kind(&missing), "not_found", "{missing}");

    let team = team_collection(&h, &mut conn, &["crew"]);
    let team_index = std::fs::read_to_string(team.join("ktrlr-plugins.yaml")).unwrap();
    let other = conn.call("plugin.set_title", json!({"plugin": "crew", "title": "Crew"})).unwrap_err();
    assert!(kind(&other) == "invalid" && message(&other).contains("read-only"), "{other}");
    assert_eq!(std::fs::read_to_string(team.join("ktrlr-plugins.yaml")).unwrap(), team_index, "another collection's index stays as it was");

    let repo = graveyard_repo(h.dir.path());
    let url = format!("file://{}", repo.display());
    conn.call("plugin.install", json!({"spec": format!("graveyard@{url}:0.1.0"), "trust": true})).unwrap();
    let installed = conn.call("plugin.set_title", json!({"plugin": "graveyard", "title": "Grave"})).unwrap_err();
    assert!(message(&installed).contains("installed copy"), "{installed}");
    assert!(plugin_row(&mut conn, "graveyard")["title"].is_null());
    assert_eq!(std::fs::read_to_string(&index_path).unwrap(), untouched, "the own index is the same after the refusals");
}

#[test]
fn an_agent_can_set_a_plugin_title() {
    let h = chat_harness();
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home"})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let token = token_of(&h, &id);
    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), Some(&token));
    agent.call("plugin.new", json!({"name": "mine"})).unwrap();
    let row = agent.call("plugin.set_title", json!({"plugin": "mine", "title": "Mine"})).unwrap();
    assert_eq!(row["title"], "Mine", "{row}");
}

/// A connection whose `hello` names `session` and sends `token`.
fn conn_as(h: &Harness, session: Option<&str>, token: Option<&str>) -> Conn {
    let mut conn = Conn::connect(&h.paths.socket);
    let mut params = json!({});
    if let Some(session) = session {
        params["caller"] = json!(bare(session));
    }
    if let Some(token) = token {
        params["token"] = json!(token);
    }
    conn.call("hello", params).unwrap();
    conn
}

/// A connection whose `hello` names `session`, `token` and `agent`, as `ktrl` sends them from inside an agent.
fn conn_as_agent(h: &Harness, session: &str, token: Option<&str>, agent: Option<&str>) -> Conn {
    let mut conn = Conn::connect(&h.paths.socket);
    let mut params = json!({"caller": bare(session)});
    if let Some(token) = token {
        params["token"] = json!(token);
    }
    if let Some(agent) = agent {
        params["agent"] = json!(agent);
    }
    conn.call("hello", params).unwrap();
    conn
}

/// The environment core gave the terminal named `name` of the session.
fn env_of(h: &Harness, name: &str) -> std::collections::BTreeMap<String, String> {
    let core = h.fake.core.lock().unwrap();
    let terminal = core.terminals.values().find(|t| t.labels["ktrlr.terminal"] == name).unwrap_or_else(|| panic!("no terminal {name}"));
    core.env[&terminal.address].iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// The `KTRLR_TOKEN` of the session's newest agent terminal.
fn token_of(h: &Harness, session: &str) -> String {
    let session = bare(session);
    let core = h.fake.core.lock().unwrap();
    let newest = core.terminals.values().filter(|t| t.labels["ktrlr.session"] == session).max_by_key(|t| t.address[1..].parse::<u32>().unwrap()).unwrap();
    core.env[&newest.address]["KTRLR_TOKEN"].clone()
}

fn stored_hash(h: &Harness, session: &str) -> Option<String> {
    let session = bare(session);
    sessions::SessionStore::open(&h.paths.data_home.join("sessions.db")).unwrap().get(session).unwrap().token_hash
}

fn sha256_hex(token: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn session_end_stops_the_callers_own_session_when_its_token_verifies() {
    let h = chat_harness();
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Plan it", "workspace": "local/workspace/personal:home"})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let token = token_of(&h, &id);

    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), Some(&token));
    let reply = agent.call("session.end", json!({"delay_s": 0})).unwrap();
    assert_eq!((reply["session"].as_str(), reply["delay_s"].as_u64()), (Some(id.as_str()), Some(0)));
    wait_for_state(&mut conn, &id, "stopped");
    assert!(chat_terminals(&h).is_empty(), "the chat's terminal ended");
    assert_eq!(stored_hash(&h, &id), None, "a stopped session has no token");
}

#[test]
fn session_show_without_a_session_shows_the_callers_own_else_the_one_at_cwd() {
    let h = Harness::start();
    let mut conn = h.conn();
    let outer = h.folder("outer");
    let a = create_id(&mut conn, json!({"name": "a", "path": outer, "no_agent": true}));
    let inner = Path::new(&outer).join("inner");
    std::fs::create_dir_all(inner.join("deep")).unwrap();
    let b = create_id(&mut conn, json!({"name": "b", "path": inner.to_str().unwrap(), "no_agent": true}));

    let mut agent = conn_as(&h, Some(&h.caller_token(&a)), None);
    assert_eq!(agent.call("session.show", json!({"cwd": inner.to_str().unwrap()})).unwrap()["id"], a.as_str(), "the caller's own session wins over cwd");
    assert_eq!(agent.call("session.show", json!({"session": "b"})).unwrap()["id"], b.as_str(), "a named session wins over both");

    let deep = inner.join("deep");
    assert_eq!(conn.call("session.show", json!({"cwd": deep.to_str().unwrap()})).unwrap()["id"], b.as_str(), "the deepest checkout holds it");
    assert_eq!(conn.call("session.show", json!({"cwd": outer})).unwrap()["id"], a.as_str());
    let elsewhere = h.folder("elsewhere");
    assert_eq!(kind(&conn.call("session.show", json!({"cwd": elsewhere})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("session.show", json!({})).unwrap_err()), "invalid");
}

#[test]
fn session_end_waits_for_its_delay() {
    let h = chat_harness();
    let mut conn = h.conn();
    let id = create_chat(&mut conn);
    let token = token_of(&h, &id);
    let reply = conn_as(&h, Some(&id), Some(&token)).call("session.end", json!({"delay_s": 2})).unwrap();
    assert_eq!(reply["delay_s"], 2);
    // timing: the session must still be active before the delay ends
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(conn.call("session.show", json!({"session": &id})).unwrap()["state"], "active");
    wait_for_state(&mut conn, &id, "stopped");
}

#[test]
fn session_end_refuses_a_caller_without_a_valid_token() {
    let h = chat_harness();
    let mut conn = h.conn();
    let id = create_chat(&mut conn);
    let token = token_of(&h, &id);
    let wrong = "0".repeat(64);

    let anonymous = conn_as(&h, None, None).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&anonymous), "invalid");
    let claim_only = conn_as(&h, Some(&id), None).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&claim_only), "invalid");
    let wrong_token = conn_as(&h, Some(&id), Some(&wrong)).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&wrong_token), "invalid");
    let other_session = conn_as(&h, Some("s-nope"), Some(&token)).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&other_session), "invalid");
    let without_hello_caller = conn_as(&h, None, Some(&token)).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&without_hello_caller), "invalid");
    let other_machine = conn_as(&h, Some(&format!("m-0000000000000000/{id}")), Some(&token)).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&other_machine), "invalid", "a token of another machine never acts here");

    // timing: no refused call may end the session; no event marks the absence of a change
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(conn.call("session.show", json!({"session": &id})).unwrap()["state"], "active", "no refused call ended it");
}

/// The name of the terminal `session.read` answers.
fn read_terminal(conn: &mut Conn, session: &str, extra: Value) -> Result<String, Value> {
    let mut params = json!({"session": session});
    params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    conn.call("session.read", params).map(|read| read["terminal"].as_str().unwrap().to_owned())
}

#[test]
fn a_call_that_names_no_agent_means_the_calling_agent_else_the_only_agent_and_a_name_must_be_an_agent() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "two", "path": h.folder("two"), "agent": "codex", "terminal": ["api"]}));
    let id = bare(&id).to_owned();

    // One agent: no name needed.
    assert_eq!(read_terminal(&mut conn, &id, json!({})).unwrap(), "codex");
    assert_eq!(read_terminal(&mut conn, &id, json!({"agent": "codex"})).unwrap(), "codex");
    assert_eq!(kind(&read_terminal(&mut conn, &id, json!({"agent": "agent"})).unwrap_err()), "invalid", "the old word for the main agent is a name that is no agent");
    assert_eq!(read_terminal(&mut conn, &id, json!({"terminal": "codex"})).unwrap(), "codex");
    assert_eq!(read_terminal(&mut conn, &id, json!({"terminal": "api"})).unwrap(), "api", "terminal still names a shell");
    assert_eq!(read_terminal(&mut conn, &id, json!({"agent": "codex", "terminal": "codex"})).unwrap(), "codex");
    assert_eq!(kind(&read_terminal(&mut conn, &id, json!({"agent": "codex", "terminal": "api"})).unwrap_err()), "invalid", "two different names");
    let unknown = read_terminal(&mut conn, &id, json!({"agent": "nope"})).unwrap_err();
    assert_eq!(kind(&unknown), "invalid");
    assert!(unknown["data"]["hint"].as_str().unwrap().contains("codex"), "the error lists the agents: {unknown}");
    assert_eq!(kind(&read_terminal(&mut conn, &id, json!({"agent": "api"})).unwrap_err()), "invalid", "a shell is no agent");

    // Two agents: a name picks one; the caller's own agent is the default for a call about its own session.
    let opened = conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": "pi"})).unwrap();
    assert_eq!(opened["agent"], "pi", "the reply names the agent that started: {opened}");
    assert_eq!(read_terminal(&mut conn, &id, json!({"agent": "pi"})).unwrap(), "pi");
    let ambiguous = read_terminal(&mut conn, &id, json!({})).unwrap_err();
    assert_eq!(kind(&ambiguous), "invalid", "no name and several agents: {ambiguous}");
    assert_eq!(ambiguous["data"]["hint"], format!("session {id} has agents codex, pi: pass --agent <name>"));
    let mut pi = conn_as_agent(&h, &id, None, Some("pi"));
    assert_eq!(read_terminal(&mut pi, &id, json!({})).unwrap(), "pi", "a caller that is an agent of the session means itself");
    assert_eq!(read_terminal(&mut pi, &id, json!({"agent": "codex"})).unwrap(), "codex", "a given name wins");
    let other = create_id(&mut conn, json!({"name": "other", "path": h.folder("other"), "agent": "codex"}));
    assert_eq!(read_terminal(&mut pi, &other, json!({})).unwrap(), "codex", "the caller's agent is no agent of another session");
    let stranger = conn_as_agent(&h, "s-elsewhere", None, Some("pi")).call("session.read", json!({"session": id})).unwrap_err();
    assert_eq!(kind(&stranger), "invalid", "an agent of another session is no agent here: {stranger}");
    let mut gone = conn_as_agent(&h, &id, None, Some("gone"));
    assert_eq!(kind(&read_terminal(&mut gone, &id, json!({})).unwrap_err()), "invalid", "an agent the session does not have counts for nothing");

    // The ops that type take the same names.
    conn.call("session.send", json!({"session": id, "text": "to pi", "agent": "pi"})).unwrap();
    pi.call("session.send", json!({"session": id, "text": "to itself"})).unwrap();
    conn.call("session.send", json!({"session": id, "text": "to codex", "agent": "codex"})).unwrap();
    assert_eq!(kind(&conn.call("session.send", json!({"session": id, "text": "to nobody"})).unwrap_err()), "invalid");
    assert!(h.fake.core.lock().unwrap().sent.iter().all(|(_, sent)| sent != "to nobody"), "a refused send types nothing");
    let core = h.fake.core.lock().unwrap();
    let to = |text: &str| {
        let (address, _) = core.sent.iter().find(|(_, sent)| sent.as_str() == text).unwrap();
        core.terminals[address].labels["ktrlr.terminal"].clone()
    };
    assert_eq!((to("to pi"), to("to itself"), to("to codex")), ("pi".to_owned(), "pi".to_owned(), "codex".to_owned()));
    drop(core);

    // The conversation ops follow the same rule.
    let ambiguous = conn.call("conversation.show", json!({"session": id})).unwrap_err();
    assert_eq!((kind(&ambiguous), ambiguous["data"]["hint"].as_str()), ("invalid", Some(format!("session {id} has agents codex, pi: pass --agent <name>").as_str())), "{ambiguous}");
    for op in ["conversation.interrupt", "conversation.close", "conversation.new"] {
        assert_eq!(kind(&conn.call(op, json!({"session": id})).unwrap_err()), "invalid", "{op} names no agent");
    }
    assert_eq!(conn.call("conversation.show", json!({"session": id, "agent": "pi"})).unwrap()["agent_name"], "pi");
    assert_eq!(pi.call("conversation.show", json!({"session": id})).unwrap()["agent_name"], "pi", "the calling agent means itself");
    let ask = json!({"session": id, "question": "Which one?", "options": [{"label": "a"}, {"label": "b"}], "wait": 0});
    // An ask is the one op a caller outside the session's agents may put without a name: it is the session's, for the bell.
    assert!(conn.call("ask.create", ask.clone()).unwrap().get("agent").is_none_or(Value::is_null), "a person's ask names no agent");
    assert_eq!(pi.call("ask.create", ask.clone()).unwrap()["agent"], "pi", "an ask from a calling agent is its own");
    let mut named = ask.clone();
    named["agent"] = json!("codex");
    assert_eq!(conn.call("ask.create", named).unwrap()["agent"], "codex");
    let alone = create_id(&mut conn, json!({"name": "alone", "path": h.folder("alone"), "agent": "codex"}));
    let mut lone_ask = ask.clone();
    lone_ask["session"] = json!(alone);
    assert_eq!(conn.call("ask.create", lone_ask).unwrap()["agent"], "codex", "a session with one agent needs no name");
}

#[test]
fn a_session_with_no_agent_answers_a_call_that_names_none_as_it_did() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "plain", "path": h.folder("plain"), "no_agent": true, "terminal": ["api"]}));
    let id = bare(&id).to_owned();
    assert_eq!(read_terminal(&mut conn, &id, json!({})).unwrap(), "api", "the first terminal, as before");
    assert_eq!(kind(&read_terminal(&mut conn, &id, json!({"agent": "claude"})).unwrap_err()), "not_found", "a name goes to the op as it is when the session has no agent");
    let shown = conn.call("conversation.show", json!({"session": id})).unwrap();
    assert_eq!(shown["view"], "terminal", "{shown}");
    let mut own = conn_as_agent(&h, &id, None, Some("claude"));
    assert_eq!(read_terminal(&mut own, &id, json!({})).unwrap(), "api", "a calling agent that the session does not have counts for nothing");
}

#[test]
fn an_agent_gets_its_own_name_and_token_and_a_shell_gets_the_sessions() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "env", "path": h.folder("env"), "agent": "codex", "terminal": ["api"]}));
    let id = bare(&id).to_owned();
    conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": "pi"})).unwrap();

    let (codex, pi, api) = (env_of(&h, "codex"), env_of(&h, "pi"), env_of(&h, "api"));
    assert_eq!((codex["KTRLR_AGENT"].as_str(), pi["KTRLR_AGENT"].as_str(), api.get("KTRLR_AGENT")), ("codex", "pi", None));
    assert_eq!(codex["KTRLR_SESSION"], h.caller_token(&id));
    let tokens = [&codex["KTRLR_TOKEN"], &pi["KTRLR_TOKEN"], &api["KTRLR_TOKEN"]];
    assert!(tokens.iter().all(|t| t.len() == 64) && tokens[0] != tokens[1] && tokens[0] != tokens[2] && tokens[1] != tokens[2], "one token each: {tokens:?}");
    assert_eq!(stored_hash(&h, &id), Some(sha256_hex(tokens[2])), "the shell holds the session's token");
}

#[test]
fn an_agents_own_token_proves_which_agent_calls_and_the_session_token_still_proves_the_session() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "proof", "path": h.folder("proof"), "agent": "codex", "terminal": ["api"]}));
    let id = bare(&id).to_owned();
    conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": "pi"})).unwrap();
    let (pi_token, session_token) = (env_of(&h, "pi")["KTRLR_TOKEN"].clone(), env_of(&h, "api")["KTRLR_TOKEN"].clone());

    // The token names the agent, whatever hello says; the session token takes the name from hello.
    let mut by_token = conn_as_agent(&h, &id, Some(&pi_token), Some("codex"));
    assert_eq!(read_terminal(&mut by_token, &id, json!({})).unwrap(), "pi");
    let mut by_session = conn_as_agent(&h, &id, Some(&session_token), Some("pi"));
    assert_eq!(read_terminal(&mut by_session, &id, json!({})).unwrap(), "pi");
    let mut by_claim = conn_as_agent(&h, &id, Some(&"0".repeat(64)), Some("pi"));
    assert_eq!(read_terminal(&mut by_claim, &id, json!({})).unwrap(), "pi", "an unverified name is a hint");
    assert_eq!(kind(&by_claim.call("session.end", json!({"delay_s": 0})).unwrap_err()), "invalid", "a wrong token proves nothing");
    let other_session = create_id(&mut conn, json!({"name": "second", "path": h.folder("second"), "agent": "codex"}));
    assert_eq!(kind(&conn_as_agent(&h, &other_session, Some(&pi_token), None).call("session.end", json!({"delay_s": 0})).unwrap_err()), "invalid", "an agent's token is of its own session");

    let reply = by_token.call("session.end", json!({"delay_s": 0})).unwrap();
    assert_eq!(bare(reply["session"].as_str().unwrap()), id, "the agent's own token is a proof of its session");
    wait_for_state(&mut conn, &id, "stopped");
    assert_eq!(kind(&conn_as_agent(&h, &id, Some(&pi_token), None).call("session.end", json!({"delay_s": 0})).unwrap_err()), "invalid", "a stopped session's tokens are dead");
}

#[test]
fn the_session_token_ends_the_session_for_an_agent_started_with_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "old", "path": h.folder("old"), "agent": "codex", "terminal": ["api"]}));
    let id = bare(&id).to_owned();
    let session_token = env_of(&h, "api")["KTRLR_TOKEN"].clone();
    let reply = conn_as_agent(&h, &id, Some(&session_token), Some("codex")).call("session.end", json!({"delay_s": 0})).unwrap();
    assert_eq!(bare(reply["session"].as_str().unwrap()), id);
    wait_for_state(&mut conn, &id, "stopped");
}

#[test]
fn a_restart_mints_a_new_token_and_the_old_one_stops_verifying() {
    let h = chat_harness();
    let mut conn = h.conn();
    let id = create_chat(&mut conn);
    let first = token_of(&h, &id);

    conn.call("session.stop", json!({"session": &id})).unwrap();
    let stopped = conn_as(&h, Some(&id), Some(&first)).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&stopped), "invalid", "a stopped session's token is dead");

    conn.call("session.start", json!({"session": &id})).unwrap();
    let second = token_of(&h, &id);
    assert_ne!(first, second);
    assert!(stored_hash(&h, &id).is_some(), "the session has a token again");
    let old = conn_as(&h, Some(&id), Some(&first)).call("session.end", json!({"delay_s": 0})).unwrap_err();
    assert_eq!(kind(&old), "invalid");
    conn_as(&h, Some(&id), Some(&second)).call("session.end", json!({"delay_s": 0})).unwrap();
    wait_for_state(&mut conn, &id, "stopped");
}

#[test]
fn a_code_session_start_after_a_stop_mints_a_new_token() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("work");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    let first = token_of(&h, &id);
    conn.call("session.stop", json!({"session": &id})).unwrap();
    conn.call("session.start", json!({"session": &id})).unwrap();
    let second = token_of(&h, &id);
    assert_ne!(first, second);
    assert_eq!(kind(&conn_as(&h, Some(&id), Some(&first)).call("session.end", json!({"delay_s": 0})).unwrap_err()), "invalid");
    conn_as(&h, Some(&id), Some(&second)).call("session.end", json!({"delay_s": 0})).unwrap();
    wait_for_state(&mut conn, &id, "stopped");
}

/// Writes `daemon.json` and waits until the daemon has applied it (or refused it).
fn set_config(h: &Harness, sub: &mut Conn, config: Value) -> Value {
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), config.to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed" || kind == "config.invalid")
}

fn config_sub(h: &Harness) -> Conn {
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    sub
}

#[test]
fn rules_and_agents_edits_apply_live_and_a_bad_edit_keeps_the_last_good_config() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    let resolved = |conn: &mut Conn| conn.call("rules.resolve", json!({"remote": "git@github.com:acme/app.git"})).unwrap();
    assert_eq!(resolved(&mut conn)["matched"], json!([]));

    let changed = set_config(
        &h,
        &mut sub,
        json!({"agents": {"default": "pi", "profiles": {"pi": {"command": "pi", "flags": ["--fast"]}}}, "rules": [{"pattern": "acme/*", "setup": ["mise trust"]}, {"pattern": "", "setup": ["hive drive init"], "branch_template": "me/{slug}"}]}),
    );
    assert_eq!(changed["error"], Value::Null);
    let got = resolved(&mut conn);
    assert_eq!(got["repo"], "acme/app");
    assert_eq!(got["setup"], json!(["mise trust", "hive drive init"]), "{got}");
    assert_eq!(got["matched"], json!([{"index": 0, "pattern": "acme/*"}, {"index": 1, "pattern": ""}]));
    assert_eq!((got["agent"]["command"].as_str(), got["agent"]["source"].as_str(), got["branch_template"].as_str()), (Some("pi --fast"), Some("default"), Some("me/{slug}")), "{got}");

    for bad in [r#"{"rules": [{"pattern": "", "branch_template": "{bogus}"}]}"#, r#"{"rules": [{"setup": ["x"]}]}"#, r#"{"agents": {"profiles": {"x": {"command": " "}}}}"#] {
        std::fs::write(h.paths.config_home.join("daemon.json"), bad).unwrap();
        let invalid = sub.event_matching(|kind, _| kind == "config.invalid");
        assert!(invalid["error"].as_str().unwrap().contains("daemon.json"), "{invalid}");
        assert!(std::fs::read_to_string(h.paths.config_home.join("daemon.error")).unwrap().contains("daemon.json"));
        assert_eq!(resolved(&mut conn), got, "the last good rules stay: {bad}");
    }

    set_config(&h, &mut sub, json!({}));
    assert!(!h.paths.config_home.join("daemon.error").exists());
    assert_eq!(resolved(&mut conn)["matched"], json!([]));
}

#[test]
fn rules_resolve_takes_a_remote_or_a_folder_and_refuses_the_rest() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    set_config(&h, &mut sub, json!({"rules": [{"pattern": "acme/app", "setup": ["a"]}, {"pattern": "", "setup": ["b"]}]}));

    assert_eq!(kind(&conn.call("rules.resolve", json!({"remote": ""})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("rules.resolve", json!({})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("rules.resolve", json!({"remote": "a/b", "path": "/x"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("rules.resolve", json!({"path": "/nonexistent/folder"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("rules.resolve", json!({"remote": "acme/app", "machine": "box"})).unwrap_err()), "not_found", "another machine goes through the hub, and none is linked");

    let folder = h.folder("work");
    git(Path::new(&folder), &["remote", "add", "origin", "https://github.com/acme/app.git"]);
    let by_path = conn.call("rules.resolve", json!({"path": folder})).unwrap();
    assert_eq!((by_path["repo"].as_str(), by_path["machine"].as_str(), by_path["setup"].clone()), (Some("acme/app"), Some("local"), json!(["a", "b"])));
    let no_remote = conn.call("rules.resolve", json!({"path": h.folder("bare")})).unwrap();
    assert_eq!((no_remote["repo"].as_str(), no_remote["setup"].clone()), (Some(""), json!(["b"])), "a folder with no origin matches only the catch-all");
}

#[test]
fn a_create_applies_the_agent_profile_branch_copies_and_terminals_of_the_matching_rules() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    let remote = origin(&h);
    let main_folder = h.dir.path().join("seed");
    std::fs::write(main_folder.join(".env"), "TOKEN=1\n").unwrap();
    set_config(
        &h,
        &mut sub,
        json!({
            "repos": [{"remote": remote, "path": main_folder.to_str().unwrap()}],
            "agents": {"default": "pi", "profiles": {"pi": {"command": "pi", "flags": ["--fast"], "env": {"K": "a b"}}, "codex": {"command": "codex"}}},
            "rules": [
                {"pattern": "", "branch_template": "me/{slug}", "copy": [".env", "missing.txt"], "setup": ["echo one"], "terminals": [{"name": "dev", "command": "make dev"}]},
                {"pattern": "*/*", "setup": ["echo two"]}
            ]
        }),
    );

    let view = create(&mut conn, json!({"name": "Fix menu", "remote": remote, "prompt": "go"})).unwrap();
    let path = PathBuf::from(view["path"].as_str().unwrap());
    assert_eq!(view["branch"], "me/fix-menu", "a full clone moves to the rules' branch");
    assert_eq!(std::fs::read_to_string(path.join(".env")).unwrap(), "TOKEN=1\n");
    assert_eq!(names(&view), [("pi".into(), "agent".into()), ("dev".into(), "shell".into())]);
    let terminals = h.fake.terminals();
    let agent = terminals.iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    assert!(launched_line(agent).starts_with("K='a b' pi --fast "), "the profile's env and flags reach the agent: {:?}", agent.argv);
    let dev = terminals.iter().find(|t| t.labels["ktrlr.terminal"] == "dev").unwrap();
    assert!(dev.argv.iter().any(|a| a.starts_with("make dev ")), "a rule terminal runs its command: {:?}", dev.argv);

    let detail = wait_for_run(&mut conn, view["run_id"].as_str().unwrap());
    assert_eq!(step_titles(&detail), ["Apply rules", "Clone", "Create branch me/fix-menu", "Copy files", "Setup commands", "Start terminals"]);
    let setup = detail["steps"].as_array().unwrap().iter().find(|s| s["title"] == "Setup commands").unwrap();
    assert_eq!((setup["status"].as_str(), setup["exit_code"].as_i64()), (Some("succeeded"), Some(0)), "setup commands ran");
    let log = log_lines(&mut conn, view["run_id"].as_str().unwrap()).join("\n");
    for line in ["#0 (all), #1 */*", "agent: pi from agents.default: K='a b' pi --fast", "copied .env", "no file matches missing.txt", "$ echo one", "$ echo two"] {
        assert!(log.contains(line), "{line:?} in:\n{log}");
    }

    let explicit = create(&mut conn, json!({"name": "second", "remote": remote, "agent": "codex", "terminal": ["x"], "clone": "worktree"})).unwrap();
    assert_eq!(names(&explicit), [("codex".into(), "agent".into()), ("x".into(), "shell".into())], "session.create beats the rules and the default");
    assert_eq!(explicit["branch"], "me/second", "a worktree starts on the rules' branch");
    assert!(PathBuf::from(explicit["path"].as_str().unwrap()).join(".env").is_file(), "copy applies to a worktree too");

    let adopted = create(&mut conn, json!({"name": "folder", "path": h.folder("adopt"), "no_agent": true})).unwrap();
    assert_eq!(adopted["branch"], "main", "an adopted folder keeps its branch");
    let adopt_run = wait_for_run(&mut conn, adopted["run_id"].as_str().unwrap());
    assert_eq!(step_titles(&adopt_run), ["Apply rules", "Setup commands", "Start terminals"]);
}

#[test]
fn a_branch_template_that_cannot_make_a_branch_refuses_the_create() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    let remote = origin(&h);
    set_config(&h, &mut sub, json!({"rules": [{"pattern": "", "branch_template": "{owner}/{slug}"}]}));
    let error = create(&mut conn, json!({"name": "x", "remote": remote, "no_agent": true})).unwrap_err();
    assert_eq!(kind(&error), "invalid");
    assert!(error["message"].as_str().unwrap().contains("branch"), "{error}");
    assert_eq!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"], json!([]), "nothing was made");
}

#[test]
fn a_create_with_branch_starts_on_the_remotes_existing_branch_in_a_clone_or_a_worktree() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    let seed = Path::new(&h.folder("seed")).to_path_buf();
    git(&seed, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git(&seed, &["checkout", "-q", "-b", "pr-head"]);
    std::fs::write(seed.join("pr.txt"), "from the pull request\n").unwrap();
    git(&seed, &["add", "pr.txt"]);
    git(&seed, &["commit", "-q", "-m", "pr"]);
    git(&seed, &["checkout", "-q", "main"]);
    let origin = h.dir.path().join("origin.git");
    assert!(Command::new("git").args(["clone", "-q", "--bare"]).arg(&seed).arg(&origin).status().unwrap().success());
    let remote = origin.to_string_lossy().into_owned();
    set_config(&h, &mut sub, json!({"rules": [{"pattern": "", "branch_template": "me/{slug}"}]}));

    let full = create(&mut conn, json!({"name": "review", "remote": remote, "branch": "pr-head", "no_agent": true})).unwrap();
    let full_run = wait_for_run(&mut conn, full["run_id"].as_str().unwrap());
    assert_eq!(step_titles(&full_run), ["Apply rules", "Clone", "Check out branch pr-head", "Start terminals"], "the named branch wins over the rules' template");
    let full_path = PathBuf::from(full["path"].as_str().unwrap());
    assert_eq!(full["branch"], "pr-head");
    assert!(full_path.join("pr.txt").is_file(), "the checkout has the branch's commits");
    assert_eq!(git_out(&full_path, &["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/pr-head", "the branch tracks the remote's");

    let tree = create(&mut conn, json!({"name": "review tree", "remote": remote, "branch": "pr-head", "clone": "worktree", "no_agent": true})).unwrap();
    wait_for_run(&mut conn, tree["run_id"].as_str().unwrap());
    assert_eq!(tree["branch"], "pr-head");
    assert!(PathBuf::from(tree["path"].as_str().unwrap()).join("pr.txt").is_file(), "a worktree starts from origin/<branch>");
    let shown = conn.call("session.show", json!({"session": tree["id"]})).unwrap();
    assert_eq!(shown["launch"]["branch"], "pr-head", "the record keeps the branch for a retry: {shown}");
}

#[test]
fn branch_is_refused_without_a_remote_and_when_it_is_no_branch_name() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    let folder = h.folder("adopt");
    for (input, says) in [
        (json!({"name": "x", "path": folder, "branch": "main"}), "branch applies to a remote"),
        (json!({"name": "x", "remote": remote, "branch": "--upload-pack=x"}), "not a branch name"),
        (json!({"name": "x", "remote": remote, "branch": "a b"}), "not a branch name"),
        (json!({"name": "x", "remote": remote, "branch": "a..b"}), "not a branch name"),
    ] {
        let error = create(&mut conn, input.clone()).unwrap_err();
        assert_eq!(kind(&error), "invalid", "{input}");
        assert!(error["message"].as_str().unwrap().contains(says), "{input}: {error}");
    }
    assert_eq!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"], json!([]), "nothing was made");
}

#[test]
fn a_restarted_session_keeps_the_rule_terminals_it_was_created_with() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    set_config(&h, &mut sub, json!({"rules": [{"pattern": "", "terminals": [{"name": "dev", "command": "make dev"}]}]}));
    let created = create(&mut conn, json!({"name": "s", "path": h.folder("work"), "no_agent": true})).unwrap();
    conn.call("session.stop", json!({"session": "s"})).unwrap();
    set_config(&h, &mut sub, json!({}));
    let started = conn.call("session.start", json!({"session": created["id"]})).unwrap();
    assert_eq!(names(&started), [("dev".into(), "shell".into())]);
    let dev = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.terminal"] == "dev").unwrap();
    assert!(dev.argv.iter().any(|a| a.starts_with("make dev ")), "{:?}", dev.argv);
}

fn setup_rule(h: &Harness, commands: Value) {
    let mut sub = config_sub(h);
    set_config(h, &mut sub, json!({"rules": [{"pattern": "", "setup": commands}]}));
}

fn step<'a>(detail: &'a Value, title: &str) -> &'a Value {
    detail["steps"].as_array().unwrap().iter().find(|s| s["title"] == title).unwrap_or_else(|| panic!("no step {title}: {detail}"))
}

#[test]
fn the_agent_starts_only_after_the_setup_terminal_ends() {
    let h = Harness::start();
    let mut conn = h.conn();
    setup_rule(&h, json!(["mise trust", "bun install"]));
    *h.fake.setup.lock().unwrap() = Setup::Hold;

    let created = conn.call("session.create", json!({"name": "s", "path": h.folder("work"), "terminal": ["dev"]})).unwrap();
    let run_id = created["run_id"].as_str().unwrap().to_owned();
    let setup = h.fake.terminal_named("setup");
    assert_eq!(setup.cwd, created["path"].as_str().unwrap(), "setup runs in the session's checkout");
    let line = setup.argv.last().unwrap();
    assert!(line.find("mise trust").unwrap() < line.find("bun install").unwrap(), "the commands run in order: {line}");
    assert_eq!(setup.labels["ktrlr.space"], bare(created["id"].as_str().unwrap()), "it opens in the session's space");
    // timing: the agent and shells must not open while setup runs
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(h.fake.terminals().len(), 1, "the agent and the shells wait for setup");
    assert_eq!(conn.call("session.show", json!({"session": "s"})).unwrap()["state"], "creating");

    h.fake.exit(&setup.address, 0);
    let view = wait_for_state(&mut conn, "s", "active");
    assert_eq!(names(&view), [("claude".into(), "agent".into()), ("dev".into(), "shell".into())], "the setup terminal is not part of the launch");
    let detail = wait_for_run(&mut conn, &run_id);
    assert_eq!(step_titles(&detail), ["Apply rules", "Setup commands", "Start terminals"]);
    assert_eq!((step(&detail, "Setup commands")["status"].as_str(), step(&detail, "Setup commands")["exit_code"].as_i64()), (Some("succeeded"), Some(0)));
    assert_eq!(h.fake.terminal_named("setup").state, "finished", "the setup terminal stays for reading");

    conn.call("session.stop", json!({"session": "s"})).unwrap();
    let started = conn.call("session.start", json!({"session": "s"})).unwrap();
    assert_eq!(names(&started), [("claude".into(), "agent".into()), ("dev".into(), "shell".into())]);
    assert!(h.fake.terminals().iter().all(|t| t.labels["ktrlr.terminal"] != "setup"), "a restart does not run setup again");
}

#[test]
fn a_failed_setup_fails_only_its_step() {
    let h = Harness::start();
    let mut conn = h.conn();
    setup_rule(&h, json!(["mise trust", "bun install", "echo never"]));
    *h.fake.setup.lock().unwrap() = Setup::Fail { command: 2, code: 7 };

    let view = create(&mut conn, json!({"name": "s", "path": h.folder("work")})).unwrap();
    assert_eq!(view["state"], "active", "the session still goes active");
    assert_eq!(names(&view), [("claude".into(), "agent".into()), ("shell".into(), "shell".into())], "and its agent starts");
    let run_id = view["run_id"].as_str().unwrap().to_owned();
    let detail = wait_for_run(&mut conn, &run_id);
    assert_eq!(detail["run"]["status"], "succeeded");
    let setup = step(&detail, "Setup commands");
    assert_eq!((setup["status"].as_str(), setup["exit_code"].as_i64()), (Some("failed"), Some(7)), "{detail}");
    assert_eq!(step(&detail, "Start terminals")["status"], "succeeded");
    let log = log_lines(&mut conn, &run_id).join("\n");
    assert!(log.contains("setup command 2 failed with exit code 7: bun install"), "{log}");
}

#[test]
fn cancelling_the_run_during_setup_ends_the_setup_terminal() {
    let h = Harness::start();
    let mut conn = h.conn();
    setup_rule(&h, json!(["sleep 100"]));
    *h.fake.setup.lock().unwrap() = Setup::Hold;

    let created = conn.call("session.create", json!({"name": "s", "path": h.folder("work")})).unwrap();
    let run_id = created["run_id"].as_str().unwrap().to_owned();
    h.fake.terminal_named("setup");
    conn.call("run.cancel", json!({"run": run_id})).unwrap();

    wait_for_state(&mut conn, "s", "failed");
    let detail = wait_for_run(&mut conn, &run_id);
    assert_eq!((detail["run"]["status"].as_str(), step(&detail, "Setup commands")["status"].as_str()), (Some("cancelled"), Some("cancelled")));
    assert!(h.fake.terminals().is_empty(), "the setup terminal ended and the agent never started");
}

// ---- schedules -------------------------------------------------------------------

/// The `home` workspace with the given `schedules:` block.
/// A daemon whose root workspace `home` has `schedules`, each switched on here (a hand-written workspace's schedules start off).
fn schedule_harness(schedules: &str) -> Harness {
    Harness::start_seeded(|paths, _| {
        write_home(&personal(&paths.config_home).join("workspaces"), schedules);
        let ids: Vec<String> = schedules.lines().filter_map(|line| line.trim().strip_prefix("- id: ")).map(|id| format!("schedule:personal:home#{id}")).collect();
        switch_jobs(&paths.config_home, &ids.iter().map(|id| (id.as_str(), true)).collect::<Vec<_>>());
    })
}

/// Sets job switches in `plugins.json` by hand under the plugin each key names, keeping the rest of the file.
fn personal(config_home: &Path) -> PathBuf {
    config_home.join("plugins/personal/personal")
}

fn switch_jobs(config_home: &Path, jobs: &[(&str, bool)]) {
    let path = config_home.join("plugins.json");
    let mut file: Value = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_else(|| json!({}));
    for (job, on) in jobs {
        let plugin = job.split(':').nth(1).expect("a job key is <kind>:<plugin>:<name>");
        file["plugins"][plugin]["jobs"][*job] = json!(on);
    }
    std::fs::create_dir_all(config_home).unwrap();
    std::fs::write(path, file.to_string()).unwrap();
}

fn write_home(root: &Path, schedules: &str) {
    let dir = root.join("home");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("agent-workspace.yaml"), format!("version: 6\nname: Home\ncommand: {}\n{schedules}", json!(CHAT_COMMAND))).unwrap();
}

const DAILY: &str = "schedules:\n  - id: daily\n    name: Daily check\n    cron: \"0 9 * * *\"\n    prompt: do the thing\n";
const DAILY_SKIP: &str = "schedules:\n  - id: daily\n    name: Daily check\n    cron: \"0 9 * * *\"\n    prompt: do the thing\n    on_missed: skip\n";
const HOME: &str = "local/workspace/personal:home";

/// Ticks once at the harness's resting time, so the scheduler has seen every schedule before a test moves time.
fn settle(h: &Harness) {
    assert_eq!(h.daemon.tick_schedules(&h.clock.lock().unwrap().clone()), 0);
}

fn tick(h: &Harness, stamp: &str) -> usize {
    h.daemon.tick_schedules(&at(stamp))
}

fn scheduled_chats(conn: &mut Conn) -> Vec<Value> {
    let listed = conn.call("session.list", json!({"state": "all"})).unwrap();
    listed["sessions"].as_array().unwrap().iter().filter(|s| s["kind"] == "chat").cloned().collect()
}

fn schedule_row(conn: &mut Conn, id: &str) -> Value {
    let listed = conn.call("schedule.list", json!({})).unwrap();
    listed["schedules"].as_array().unwrap().iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("no schedule {id} in {listed}")).clone()
}

fn schedule_ref(id: &str) -> Value {
    json!({"workspace": HOME, "schedule": id})
}

#[test]
fn a_due_schedule_starts_one_framed_chat_and_a_run_linked_to_it() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    assert_eq!(tick(&h, "2026-12-05T08:59:50"), 0, "nothing is due before nine");
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 1);
    assert_eq!(tick(&h, "2026-12-05T09:00:40"), 0, "the same due time fires once");

    let chats = scheduled_chats(&mut conn);
    assert_eq!(chats.len(), 1, "{chats:?}");
    let chat = &chats[0];
    assert_eq!(
        (chat["kind"].as_str(), chat["state"].as_str(), chat["name"].as_str(), chat["workspace"].as_str()),
        (Some("chat"), Some("active"), Some("Daily check 2026-12-05 09:00"), Some(HOME)),
        "{chat}"
    );
    assert_eq!(chat["props"]["ktrlr.schedule"], "daily");
    let line = chat_terminals(&h)[0].argv.last().unwrap().clone();
    assert!(line.contains("scheduled task") && line.contains("Daily check") && line.contains("\"Home\" workspace") && line.contains("do the thing") && line.contains("ktrl session end"), "{line}");

    let runs = conn.call("run.list", json!({"kind": "unattended.start"})).unwrap();
    let run = &runs["runs"][0];
    assert_eq!((runs["runs"].as_array().unwrap().len(), run["status"].as_str(), run["links"]["session_id"].as_str()), (1, Some("succeeded"), chat["id"].as_str()), "{runs}");
    let retry = conn.call("run.retry", json!({"run": run["id"]})).unwrap_err();
    assert_eq!(kind(&retry), "invalid", "a fire is not retried, Run now is: {retry}");

    let row = schedule_row(&mut conn, "daily");
    assert_eq!(
        (row["workspace"].as_str(), row["machine"].as_str(), row["last"]["status"].as_str(), row["last"]["session"].as_str(), row["last"]["run_id"].as_str()),
        (Some(HOME), Some("local"), Some("running"), chat["id"].as_str(), run["id"].as_str()),
        "{row}"
    );
    let next: Vec<&str> = row["next"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
    // The daemon's clock rests at 08:59:30, so the first of the three is today's.
    assert_eq!(next, ["2026-12-05T09:00:00.000000000Z", "2026-12-06T09:00:00.000000000Z", "2026-12-07T09:00:00.000000000Z"], "{row}");
}

#[test]
fn a_schedule_that_panics_fails_alone_and_the_others_still_fire() {
    let h = schedule_harness(&format!("{DAILY}  - id: boom\n    cron: \"0 9 * * *\"\n    prompt: never\n"));
    let mut conn = h.conn();
    settle(&h);
    *h.fake.panic_on.lock().unwrap() = Some("personal:home/boom".into());
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 1, "the other schedule still fires");
    let row = schedule_row(&mut conn, "boom");
    assert_eq!(row["last"]["status"], "failed", "{row}");
    assert!(row["last"]["error"].as_str().is_some_and(|e| e.contains("schedule personal:home/boom failed inside ktrlr")), "{row}");

    *h.fake.panic_on.lock().unwrap() = None;
    assert_eq!(tick(&h, "2026-12-05T09:00:40"), 1, "the next tick deals with it again");
    assert_eq!(schedule_row(&mut conn, "boom")["last"]["status"], "running");
}

#[test]
fn a_schedule_the_scheduler_first_sees_does_not_fire_for_times_before_it() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-05T14:30:00");
    switch_jobs(&h.paths.config_home, &[("schedule:personal:home#hourly", true)]);
    write_home(&personal(&h.paths.config_home).join("workspaces"), "schedules:\n  - id: hourly\n    cron: \"0 * * * *\"\n    prompt: tick\n");
    wait_until("the watchers see the schedule and its switch", || conn.call("schedule.list", json!({})).unwrap()["schedules"].as_array().unwrap().iter().any(|row| row["on"] == true));
    assert_eq!(tick(&h, "2026-12-05T14:30:30"), 0, "14:00 passed before the schedule existed");
    assert_eq!(tick(&h, "2026-12-05T15:00:05"), 1);
}

#[test]
fn workspace_list_carries_each_schedules_switch_and_why_it_is_off() {
    let h = Harness::start_seeded(|paths, _| {
        write_home(&personal(&paths.config_home).join("workspaces"), &format!("{DAILY}  - id: weekly\n    cron: \"0 9 * * 1\"\n    prompt: weekly\n"));
        switch_jobs(&paths.config_home, &[("schedule:personal:home#daily", true)]);
    });
    let mut conn = h.conn();
    wait_until("the watchers read both schedules", || workspace_schedules(&mut conn).len() == 2);

    let daily = workspace_schedule(&mut conn, "daily");
    assert_eq!((daily["on"].as_bool(), daily["new"].as_bool(), daily["stopped"].is_null()), (Some(true), Some(false), true), "{daily}");
    let weekly = workspace_schedule(&mut conn, "weekly");
    assert_eq!(
        (weekly["on"].as_bool(), weekly["new"].as_bool(), weekly["stopped"].as_str()),
        (Some(false), Some(true), Some("it is new on this machine and not switched on here")),
        "a schedule that arrived without a switch is new and off: {weekly}"
    );

    conn.call("plugin_job.set", json!({"job": "schedule:personal:home#daily", "on": false})).unwrap();
    let daily = workspace_schedule(&mut conn, "daily");
    assert_eq!((daily["on"].as_bool(), daily["stopped"].as_str()), (Some(false), Some("it is switched off on this machine")), "{daily}");
}

fn workspace_schedules(conn: &mut Conn) -> Vec<Value> {
    let listed = conn.call("workspace.list", json!({})).unwrap();
    listed["workspaces"].as_array().unwrap().iter().flat_map(|w| w["schedules"].as_array().cloned().unwrap_or_default()).collect()
}

fn workspace_schedule(conn: &mut Conn, id: &str) -> Value {
    workspace_schedules(conn).into_iter().find(|s| s["id"] == id).unwrap_or_else(|| panic!("no schedule {id} in workspace.list"))
}

#[test]
fn after_a_long_gap_a_schedule_fires_once_or_not_at_all() {
    let run = schedule_harness(DAILY);
    settle(&run);
    assert_eq!(tick(&run, "2026-12-09T14:00:00"), 1, "four missed days fire once");
    assert_eq!(scheduled_chats(&mut run.conn()).len(), 1);
    assert_eq!(tick(&run, "2026-12-09T14:01:00"), 0);

    let skip = schedule_harness(DAILY_SKIP);
    settle(&skip);
    assert_eq!(tick(&skip, "2026-12-09T14:00:00"), 0, "on_missed skip waits for the next time");
    assert!(scheduled_chats(&mut skip.conn()).is_empty());
    assert_eq!(tick(&skip, "2026-12-10T09:00:10"), 1, "and fires on it");
}

#[test]
fn a_schedule_is_skipped_while_the_chat_of_its_previous_fire_is_active() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 1);
    assert_eq!(tick(&h, "2026-12-06T09:00:10"), 0, "yesterday's chat is still active");
    let id = scheduled_chats(&mut conn)[0]["id"].as_str().unwrap().to_owned();
    conn.call("session.stop", json!({"session": &id})).unwrap();
    assert_eq!(schedule_row(&mut conn, "daily")["last"]["status"], "ended");
    assert_eq!(tick(&h, "2026-12-06T09:00:30"), 0, "the skipped time is not made up");
    assert_eq!(tick(&h, "2026-12-07T09:00:10"), 1);
    assert_eq!(scheduled_chats(&mut conn).len(), 2);
}

#[test]
fn a_paused_or_disabled_schedule_does_not_fire_and_a_resume_makes_up_nothing() {
    let h = schedule_harness(&format!("{DAILY}  - id: off\n    cron: \"0 9 * * *\"\n    prompt: never\n    disabled: true\n"));
    let mut conn = h.conn();
    settle(&h);
    assert_eq!(schedule_row(&mut conn, "off")["next"], json!([]), "a disabled schedule has no next time");

    let paused = conn.call("schedule.pause", schedule_ref("daily")).unwrap();
    assert_eq!((paused["paused"].as_bool(), paused["id"].as_str()), (Some(true), Some("daily")));
    assert_eq!(tick(&h, "2026-12-06T09:00:10"), 0);
    let resumed = conn.call("schedule.resume", schedule_ref("daily")).unwrap();
    assert_eq!(resumed["paused"], false);
    assert_eq!(tick(&h, "2026-12-06T09:00:20"), 0, "the time that passed while paused is dropped");
    assert_eq!(tick(&h, "2026-12-07T09:00:10"), 1, "only the daily one: the disabled one never fires");
    assert_eq!(scheduled_chats(&mut conn).len(), 1);

    assert_eq!(kind(&conn.call("schedule.pause", schedule_ref("nope")).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("schedule.pause", json!({"workspace": "home", "schedule": "daily"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("schedule.pause", json!({"workspace": "box/workspace/home", "schedule": "daily"})).unwrap_err()), "not_found", "box is no linked machine");
}

#[test]
fn a_schedule_preview_lists_the_next_times_or_says_why_the_cron_does_not_parse() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    let weekdays = conn.call("schedule.preview", json!({"cron": "0 9 * * 1-5"})).unwrap();
    assert_eq!(weekdays["next"].as_array().map(Vec::len), Some(3));
    assert!(weekdays.get("error").is_none());
    let bad = conn.call("schedule.preview", json!({"machine": "local", "cron": "0 9 * *"})).unwrap();
    assert_eq!(bad["next"], json!([]));
    assert!(bad["error"].as_str().is_some_and(|e| e.contains("5 fields")), "{bad}");
    assert!(conn.call("schedule.preview", json!({"machine": "box", "cron": "@daily"})).is_err(), "box is no linked machine");
}

#[test]
fn a_job_switch_stops_a_schedule_live_and_an_added_folders_schedule_starts_off() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    let row = schedule_row(&mut conn, "daily");
    assert_eq!((row["job"].as_str(), row["on"].as_bool(), row["new"].as_bool(), row["stopped"].is_null()), (Some("schedule:personal:home#daily"), Some(true), Some(false), true), "{row}");

    let off = conn.call("plugin_job.set", json!({"job": "schedule:personal:home#daily", "on": false})).unwrap();
    assert_eq!(
        (off["machine"].as_str(), off["kind"].as_str(), off["on"].as_bool(), off["plugin"].as_str(), off["title"].as_str()),
        (Some("local"), Some("schedule"), Some(false), Some("personal"), Some("Daily check in Home")),
        "{off}"
    );
    assert_eq!(off["trigger"], "Every day at 9:00", "the row says what starts the job: {off}");
    assert_eq!(schedule_row(&mut conn, "daily")["stopped"], "it is switched off on this machine");
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 0, "a schedule switched off does not fire");
    assert!(scheduled_chats(&mut conn).is_empty());

    conn.call("plugin_job.set", json!({"job": "schedule:personal:home#daily", "on": true})).unwrap();
    assert_eq!(tick(&h, "2026-12-05T09:00:40"), 0, "the time that passed while it was off is not made up");
    assert_eq!(tick(&h, "2026-12-06T09:00:10"), 1);

    let outside = h.dir.path().join("outside");
    std::fs::create_dir_all(outside.join("gtm")).unwrap();
    std::fs::write(outside.join("gtm/agent-workspace.yaml"), format!("version: 6\nname: GTM\ncommand: {}\n{DAILY}", json!(CHAT_COMMAND))).unwrap();
    conn.call("plugin.add", json!({"path": outside.join("gtm").to_str().unwrap()})).unwrap();
    let listed = conn.call("plugin_job.list", json!({})).unwrap();
    let gtm = listed["jobs"].as_array().unwrap().iter().find(|j| j["job"].as_str().is_some_and(|id| id.contains("gtm#daily"))).unwrap_or_else(|| panic!("{listed}")).clone();
    assert_eq!((gtm["plugin"].clone(), gtm["on"].as_bool(), gtm["new"].as_bool()), (json!("gtm"), Some(false), Some(true)), "an added folder's schedule belongs to its plugin and starts off: {gtm}");
    assert_eq!(gtm["new_reason"], "plugin_new", "it came with a plugin this machine never switched: {gtm}");
    let daily = listed["jobs"].as_array().unwrap().iter().find(|j| j["job"] == "schedule:personal:home#daily").unwrap();
    assert!(daily.get("new_reason").is_none(), "a switched job has no reason to be new: {daily}");
    conn.call("plugin_job.set", json!({"job": gtm["job"], "on": true})).unwrap();
    let file: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.config_home.join("plugins.json")).unwrap()).unwrap();
    assert_eq!(file["plugins"]["gtm"]["jobs"][gtm["job"].as_str().unwrap()], true, "{file}");
    assert_eq!(schedule_row(&mut conn, "daily")["on"], true, "the personal workspace's switch is its own");

    assert_eq!(kind(&conn.call("plugin_job.set", json!({"job": "schedule:personal:home#nope", "on": true})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("plugin_job.set", json!({"job": "daily", "on": true})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("plugin_job.list", json!({"machine": "box"})).unwrap_err()), "not_found", "box is no linked machine");
}

#[test]
fn plugins_json_job_edits_apply_live() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    switch_jobs(&h.paths.config_home, &[("schedule:personal:home#daily", false)]);
    wait_until("the hand edit applies", || schedule_row(&mut conn, "daily")["on"] == false);
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 0);
}

fn shared_plugin_harness(first: &Harness) -> Harness {
    let shared: Vec<(&str, PathBuf)> = ["workspaces", "workflows"].into_iter().map(|folder| (folder, personal(&first.paths.config_home).join(folder))).collect();
    Harness::start_seeded(move |paths, _| {
        // Like an iCloud folder that both machines use: one set of workspace and workflow files, each machine with its own switches.
        let plugin = personal(&paths.config_home);
        std::fs::create_dir_all(&plugin).unwrap();
        for (name, folder) in &shared {
            std::fs::create_dir_all(folder).unwrap();
            std::os::unix::fs::symlink(folder, plugin.join(name)).unwrap();
        }
    })
}

fn wait_for_schedules(conn: &mut Conn, count: usize, what: &str) {
    wait_until(what, || conn.call("schedule.list", json!({})).unwrap()["schedules"].as_array().unwrap().len() >= count);
}

fn job_row(conn: &mut Conn, job: &str) -> Value {
    let listed = conn.call("plugin_job.list", json!({})).unwrap();
    listed["jobs"].as_array().unwrap().iter().find(|row| row["job"] == job).unwrap_or_else(|| panic!("no job {job} in {listed}")).clone()
}

/// Two daemons on one shared workspace folder and one shared workflow folder of the first plugin: a schedule and a workflow run only where they are switched on, and
/// one that reaches a machine by the shared folder is new and off there.
#[test]
fn on_a_shared_plugin_folder_a_schedule_and_a_workflow_run_only_where_they_are_switched_on() {
    let first = schedule_harness(DAILY);
    let second = shared_plugin_harness(&first);
    let (mut on_first, mut on_second) = (first.conn(), second.conn());
    wait_for_schedules(&mut on_second, 1, "the second daemon never read the shared folder");
    settle(&first);
    settle(&second);
    let synced = schedule_row(&mut on_second, "daily");
    assert_eq!((synced["on"].as_bool(), synced["new"].as_bool(), synced["stopped"].as_str()), (Some(false), Some(true), Some("it is new on this machine and not switched on here")), "{synced}");

    assert_eq!(tick(&second, "2026-12-05T09:00:10"), 0, "off on the second machine, though it ticks first");
    assert_eq!(tick(&first, "2026-12-05T09:00:20"), 1);
    assert!(scheduled_chats(&mut on_second).is_empty());
    let chat = scheduled_chats(&mut on_first)[0]["id"].clone();
    on_first.call("session.stop", json!({"session": chat})).unwrap();

    on_second.call("plugin_job.set", json!({"job": "schedule:personal:home#daily", "on": true})).unwrap();
    on_first.call("plugin_job.set", json!({"job": "schedule:personal:home#daily", "on": false})).unwrap();
    assert_eq!(tick(&first, "2026-12-06T09:00:10"), 0, "switched off on the first machine");
    assert_eq!(tick(&second, "2026-12-06T09:00:20"), 1);
    assert_eq!((scheduled_chats(&mut on_first).len(), scheduled_chats(&mut on_second).len()), (1, 1));
    assert!(!personal(&first.paths.config_home).join("workspaces/home/.ktrlr").exists(), "nothing is written into the shared folder");

    // A workflow made on the first machine runs there; in the second machine's view it arrived by the shared folder.
    let made = on_first.call("workflow.create", json!({"title": "Sweep", "plugin": "personal"})).unwrap();
    let job = format!("workflow:{}", made["id"].as_str().unwrap().trim_start_matches("local/"));
    assert_eq!(job_row(&mut on_first, &job)["on"], true, "made by an op of this machine");
    wait_until("the second daemon reads the shared workflow", || on_second.call("plugin_job.list", json!({})).unwrap()["jobs"].as_array().unwrap().iter().any(|row| row["job"] == job.as_str()));
    let there = job_row(&mut on_second, &job);
    assert_eq!((there["on"].as_bool(), there["new"].as_bool(), there["kind"].as_str(), there["title"].as_str()), (Some(false), Some(true), Some("workflow"), Some("Sweep")), "{there}");
    let listed = on_second.call("workflow.list", json!({})).unwrap();
    let row = listed["workflows"].as_array().unwrap().iter().find(|w| w["job"] == job.as_str()).unwrap().clone();
    assert_eq!(row["stopped"], "it is new on this machine and not switched on here", "{row}");
}

#[test]
fn the_machine_that_adds_a_schedule_runs_it_and_show_sends_its_prompt() {
    let first = schedule_harness(DAILY);
    let second = shared_plugin_harness(&first);
    let (mut on_first, mut on_second) = (first.conn(), second.conn());
    wait_for_schedules(&mut on_second, 1, "the second daemon never read the shared folder");
    settle(&first);
    let weekly = json!({"id": "weekly", "name": "Weekly", "cron": "0 16 * * 5", "prompt": "write the rollup"});
    // Disabled, so the tick below can only start the new schedule.
    let daily = json!({"id": "daily", "name": "Daily check", "cron": "0 9 * * *", "prompt": "do the thing", "disabled": true});
    on_second.call("workspace.update", json!({"workspace": HOME, "schedules": [daily, weekly]})).unwrap();
    assert_eq!(schedule_row(&mut on_second, "weekly")["on"], true, "the machine that added it runs it");
    assert_eq!(schedule_row(&mut on_second, "daily")["new"], true, "an update leaves the switch of a schedule it did not add alone");

    wait_for_schedules(&mut on_first, 2, "the first daemon never read the update");
    settle(&first);
    assert_eq!(tick(&first, "2026-12-11T16:00:10"), 0, "new on the first machine, so off there");
    assert_eq!(schedule_row(&mut on_first, "weekly")["new"], true);
    assert_eq!(schedule_row(&mut on_first, "daily")["on"], true, "a schedule switched on keeps its switch");

    let shown = on_first.call("workspace.show", json!({"workspace": HOME})).unwrap();
    let prompts: Vec<_> = shown["schedules"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap().to_owned(), s["prompt"].as_str().unwrap().to_owned())).collect();
    assert_eq!(prompts, [("daily".to_owned(), "do the thing".to_owned()), ("weekly".to_owned(), "write the rollup".to_owned())]);

    on_second.call("workspace.update", json!({"workspace": HOME, "schedules": [daily]})).unwrap();
    let file: Value = serde_json::from_str(&std::fs::read_to_string(second.paths.config_home.join("plugins.json")).unwrap()).unwrap();
    assert!(!file.to_string().contains("weekly"), "an op that removes a schedule drops its switch: {file}");
}

/// A machine from before job switches: its owner files, its claim files and its `agent_workspaces.schedules` keys become switches at
/// the first start, once. Owner files of other machines stay for those machines' own first start.
#[test]
fn the_first_start_turns_owner_files_and_schedule_keys_into_job_switches() {
    let mine = "m-this-machine";
    let schedules = format!("{DAILY}  - id: theirs\n    cron: \"0 9 * * *\"\n    prompt: hi\n  - id: unowned\n    cron: \"0 9 * * *\"\n    prompt: hi\n");
    let outside = tempfile::tempdir().unwrap();
    let gtm = outside.path().join("gtm");
    let gtm_text = gtm.to_str().unwrap().to_owned();
    let mut h = Harness::start_seeded(|paths, _| {
        let root = personal(&paths.config_home).join("workspaces");
        write_home(&root, &schedules);
        let owners = root.join("home/.ktrlr/owners");
        std::fs::create_dir_all(&owners).unwrap();
        std::fs::create_dir_all(root.join("home/.ktrlr/claims")).unwrap();
        std::fs::write(owners.join("daily"), format!("{mine}\nmac-a\n")).unwrap();
        std::fs::write(owners.join("theirs"), "m-other\nmac-b\n").unwrap();
        std::fs::write(root.join("home/.ktrlr/claims/daily@1"), format!("{mine}\n")).unwrap();
        std::fs::create_dir_all(&gtm).unwrap();
        std::fs::write(gtm.join("agent-workspace.yaml"), format!("version: 6\nname: GTM\ncommand: {}\n{DAILY}", json!(CHAT_COMMAND))).unwrap();
        std::fs::create_dir_all(gtm.join(".ktrlr/owners")).unwrap();
        std::fs::write(gtm.join(".ktrlr/owners/daily"), format!("{mine}\n")).unwrap();
        let old_root = paths.config_home.join("workspaces");
        std::fs::create_dir_all(&old_root).unwrap();
        std::fs::write(old_root.join("external-workspaces.yml"), format!("workspaces:\n  - {gtm_text}\n")).unwrap();
        std::fs::create_dir_all(&paths.data_home).unwrap();
        std::fs::write(paths.data_home.join("machine_id"), format!("{mine}\n")).unwrap();
        std::fs::create_dir_all(paths.config_home.join("workflows")).unwrap();
        std::fs::write(paths.config_home.join("workflows/sweep.yaml"), "name: Sweep\nnodes: []\n").unwrap();
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agent_workspaces": {"external": {"gtm": {"schedules": false}}}}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let on = |conn: &mut Conn, id: &str| {
        let row = job_row(conn, &format!("schedule:personal:home#{id}"));
        (row["on"].as_bool().unwrap(), row["new"].as_bool().unwrap())
    };
    assert_eq!(on(&mut conn, "daily"), (true, false), "this machine's owner file: on here");
    assert_eq!(on(&mut conn, "theirs"), (false, false), "another machine's: off here");
    assert_eq!(on(&mut conn, "unowned"), (false, true), "no owner file: new, for the person to decide");
    let gtm_job = job_row(&mut conn, "schedule:gtm:gtm#daily");
    assert_eq!((gtm_job["on"].as_bool(), gtm_job["plugin"].as_str()), (Some(false), Some("gtm")), "the external override said this machine runs none of its schedules: {gtm_job}");

    let home = personal(&h.paths.config_home).join("workspaces/home/.ktrlr");
    assert!(!home.join("owners/daily").exists() && home.join("owners/theirs").exists() && !home.join("claims").exists(), "only this machine's owner files and the claims go");
    assert!(!gtm.join(".ktrlr").exists());
    let config: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.config_home.join("daemon.json")).unwrap()).unwrap();
    assert_eq!(config["agent_workspaces"], json!({"external": {"gtm": {}}}), "the schedule keys left daemon.json");
    assert!(!h.paths.config_home.join("workspaces/external-workspaces.yml").exists(), "the external folder is a plugin now");

    // The move runs once: a switch the person changes after it stays.
    conn.call("plugin_job.set", json!({"job": "schedule:personal:home#theirs", "on": true})).unwrap();
    drop(conn);
    h.restart();
    assert_eq!(job_row(&mut h.conn(), "schedule:personal:home#theirs")["on"], true);
    assert_eq!(job_row(&mut h.conn(), "workflow:personal:sweep")["on"], true, "every workflow in this machine's folder ran here");
}

#[test]
fn run_now_starts_the_chat_at_once_once_a_minute_and_ignores_pause_and_an_active_chat() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    conn.call("schedule.pause", schedule_ref("daily")).unwrap();

    let started = conn.call("schedule.run", schedule_ref("daily")).unwrap();
    let session = started["session"].as_str().unwrap().to_owned();
    let chat = conn.call("session.show", json!({"session": &session})).unwrap();
    assert_eq!((chat["kind"].as_str(), chat["state"].as_str(), chat["props"]["ktrlr.schedule"].as_str()), (Some("chat"), Some("active"), Some("daily")), "{chat}");
    let run = conn.call("run.show", json!({"run": started["run_id"]})).unwrap();
    assert_eq!((run["run"]["kind"].as_str(), run["run"]["links"]["session_id"].as_str()), (Some("unattended.start"), Some(session.as_str())), "{run}");

    let again = conn.call("schedule.run", schedule_ref("daily")).unwrap_err();
    assert_eq!(kind(&again), "conflict", "a double click starts one chat: {again}");
    assert_eq!(scheduled_chats(&mut conn).len(), 1);
    assert_eq!(kind(&conn.call("schedule.run", schedule_ref("nope")).unwrap_err()), "not_found");
    assert_eq!(schedule_row(&mut conn, "daily")["last"]["session"], session.as_str());

    conn.call("session.stop", json!({"session": &session})).unwrap();
    conn.call("schedule.resume", schedule_ref("daily")).unwrap();
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 1, "run now did not move the due time");
}

#[test]
fn a_schedule_run_retried_with_the_same_op_id_starts_one_chat() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    let mut run = schedule_ref("daily");
    run["op_id"] = json!("aaaaaaaa-3333-4333-8444-555555555555");
    let first = conn.call("schedule.run", run.clone()).unwrap();
    assert_eq!(conn.call("schedule.run", run).unwrap(), first, "a lost reply's retry gets the first chat, not a conflict");
    assert_eq!(scheduled_chats(&mut conn).len(), 1);

    let mut pause = schedule_ref("daily");
    pause["op_id"] = json!("aaaaaaaa-3333-4333-8444-555555555556");
    assert_eq!(conn.call("schedule.pause", pause.clone()).unwrap(), conn.call("schedule.pause", pause).unwrap());
}

#[test]
fn a_fire_that_cannot_start_a_chat_is_recorded_as_failed_with_its_run_and_not_retried() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    conn.call("session.create", json!({"name": "Daily check 2026-12-05 09:00", "workspace": HOME})).unwrap();
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 0, "the name of the chat is taken");

    let row = schedule_row(&mut conn, "daily");
    assert_eq!(row["last"]["status"], "failed", "{row}");
    assert!(row["last"]["error"].as_str().unwrap().contains("Daily check 2026-12-05 09:00"), "{row}");
    assert!(row["last"].get("session").is_none());
    let runs = conn.call("run.list", json!({"kind": "unattended.start"})).unwrap();
    assert_eq!((runs["runs"][0]["status"].as_str(), runs["runs"][0]["error"].as_str().is_some()), (Some("failed"), true), "{runs}");
    assert_eq!(tick(&h, "2026-12-05T09:00:40"), 0, "the due time was dealt with; Run now is the retry");
}

#[test]
fn a_workspace_with_a_broken_manifest_has_no_schedules_to_fire() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    std::fs::write(personal(&h.paths.config_home).join("workspaces/home/agent-workspace.yaml"), "version: 6\nfoo: bar\n").unwrap();
    wait_until("the watcher sees the broken manifest", || conn.call("schedule.list", json!({})).unwrap()["schedules"].as_array().unwrap().is_empty());
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 0);
}

fn drive_project_ids(conn: &mut Conn) -> Vec<String> {
    let listed = conn.call("drive.projects", json!({})).unwrap();
    listed["projects"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_owned()).collect()
}

fn drive_doc(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn wait_for_drive_projects(conn: &mut Conn, want: &[&str]) {
    wait_until(&format!("drive.projects lists {want:?}"), || drive_project_ids(conn) == want);
}

/// Waits until `drive.projects` lists `id`: the daemon applied the root a test wrote.
fn wait_for_drive_project(conn: &mut Conn, id: &str) {
    wait_until(&format!("the daemon lists {id}"), || drive_project_ids(conn).iter().any(|got| got == id));
}

/// Waits until `daemon.paths` says the Drive watch of `root` is live: from then on a change under it is seen.
fn wait_for_drive_watch(conn: &mut Conn, root: &Path) {
    wait_until(&format!("the Drive watch of {} goes live", root.display()), || {
        let paths = conn.call("daemon.paths", json!({})).unwrap();
        let drive = paths["groups"].as_array().unwrap().iter().flat_map(|g| g["rows"].as_array().unwrap()).find(|row| row["label"] == "Drive").cloned().unwrap();
        drive["path"] == root.to_str().unwrap() && drive["watch"] == "live"
    });
}

/// A subscription made once the Drive watch of the default root is live. The daemon makes `shared` and sends the whole-Drive
/// `drive.changed` for it before that, so a test that waits for the event of a root change cannot mistake that one for it.
fn subscribe_after_startup(h: &Harness, topics: Value) -> Conn {
    wait_for_drive_watch(&mut h.conn(), &h.paths.data_home.join("drive"));
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": topics})).unwrap();
    sub
}

#[test]
fn drive_root_edits_apply_live_and_a_bad_edit_keeps_the_last_good_config() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    wait_for_drive_projects(&mut conn, &["local/drive/shared", "local/drive/personal"]);

    let first = h.dir.path().join("first");
    let second = h.dir.path().join("second");
    drive_doc(&first, "shared/a.md", "# A\n");
    drive_doc(&second, "hay-kot/ktrlr/b.md", "# B\n");
    let file = h.paths.config_home.join("daemon.json");

    std::fs::write(&file, json!({"drive": {"root": first.to_str().unwrap()}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    wait_for_drive_projects(&mut conn, &["local/drive/shared", "local/drive/personal"]);

    std::fs::write(&file, json!({"drive": {"root": second.to_str().unwrap()}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    wait_for_drive_projects(&mut conn, &["local/drive/hay-kot/ktrlr", "local/drive/shared", "local/drive/personal"]);
    assert!(second.join("shared").is_dir(), "a new root gets shared too");

    std::fs::write(&file, r#"{"drive": {"root": "relative/path"}}"#).unwrap();
    let invalid = sub.event_matching(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("drive.root"), "{invalid}");
    assert_eq!(drive_project_ids(&mut conn), ["local/drive/hay-kot/ktrlr", "local/drive/shared", "local/drive/personal"], "the last good root stays");
}

#[test]
fn shared_and_each_agent_workspace_are_drive_projects_without_a_folder_made_by_hand() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = subscribe_after_startup(&h, json!(["drive", "config"]));
    wait_for_drive_projects(&mut conn, &["local/drive/shared", "local/drive/personal"]);

    conn.call("workspace.create", json!({"plugin": "personal", "dir": "plan", "name": "Plan"})).unwrap();
    wait_for_drive_projects(&mut conn, &["local/drive/shared", "local/drive/workspaces/personal--plan", "local/drive/personal"]);
    sub.event_matching(|kind, event| kind == "drive.changed" && event["project"].is_null() && event["paths"] == json!(["*"]));

    let outside = tempfile::tempdir().unwrap();
    workspace_folder(outside.path(), "gtm", "GTM");
    conn.call("plugin.add", json!({"path": outside.path().join("gtm").to_str().unwrap()})).unwrap();
    conn.call("workspace.create", json!({"plugin": "personal", "dir": "later", "name": "Later"})).unwrap();
    wait_for_drive_projects(
        &mut conn,
        &["local/drive/shared", "local/drive/workspaces/gtm--gtm", "local/drive/workspaces/personal--later", "local/drive/workspaces/personal--plan", "local/drive/personal"],
    );

    let root = h.dir.path().join("vault");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"drive": {"root": root.to_str().unwrap()}}).to_string()).unwrap();
    wait_until("a new root gets the projects", || root.join("shared").is_dir() && root.join("workspaces/personal--plan").is_dir());
}

#[test]
fn a_drive_root_that_cannot_be_watched_does_not_stop_a_later_root_from_being_watched() {
    let h = Harness::start();
    let mut sub = subscribe_after_startup(&h, json!(["drive", "config"]));
    let file = h.paths.config_home.join("daemon.json");
    let unwatchable = h.dir.path().join("no-parent").join("vault");
    std::fs::write(&file, json!({"drive": {"root": unwatchable.to_str().unwrap()}}).to_string()).unwrap();
    sub.event_matching(|kind, event| kind == "drive.changed" && event["paths"] == json!(["*"]));

    let root = h.dir.path().join("vault");
    drive_doc(&root, "shared/a.md", "# A\n");
    std::fs::write(&file, json!({"drive": {"root": root.to_str().unwrap()}}).to_string()).unwrap();
    let moved = sub.event_matching(|kind, event| kind == "drive.changed" && event["paths"] == json!(["*"]));
    assert_eq!(moved["machine"], "local");
}

#[test]
fn a_document_written_under_the_drive_root_sends_drive_changed() {
    let h = Harness::start();
    let mut sub = subscribe_after_startup(&h, json!(["drive", "config"]));
    let root = h.dir.path().join("vault");
    drive_doc(&root, "hay-kot/ktrlr/plans/old.md", "# Old\n");
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"drive": {"root": root.to_str().unwrap()}}).to_string()).unwrap();
    // The first-run personal plugin can announce its own Drive project after startup, so wait for the root's event.
    let moved = sub.event_matching(|kind, event| kind == "drive.changed" && event["project"].is_null());
    assert_eq!(moved, json!({"machine": "local", "project": null, "paths": ["*"]}), "a new root reads everything again");

    // Written right after the root's event: a client reads the Drive again on that event, so a write after it must be
    // reported (t-vtxff91a). Another whole-Drive event, such as one for a workspace's new folder, is written after too.
    let mut writes = 0;
    let changed = loop {
        writes += 1;
        drive_doc(&root, "hay-kot/ktrlr/plans/new.md", &format!("# New {writes}\n"));
        drive_doc(&root, "hay-kot/ktrlr/.venv/skipped.py", "");
        let event = sub.event_matching(|kind, event| kind == "drive.changed" && (event["project"].is_null() || event["project"] == "local/drive/hay-kot/ktrlr"));
        if !event["project"].is_null() {
            break event;
        }
    };
    assert_eq!(changed["machine"], "local");
    let paths = changed["paths"].as_array().unwrap();
    assert!(paths.contains(&json!("plans/new.md")) || paths == &[json!("*")], "{changed}");
    assert!(!changed["paths"].to_string().contains(".venv"), "a hidden folder is never reported: {changed}");
}

#[test]
fn drive_ops_list_and_read_documents_and_refuse_bad_ids_and_paths() {
    let h = Harness::start();
    let mut conn = h.conn();
    let root = h.dir.path().join("vault");
    drive_doc(&root, "hay-kot/ktrlr/plans/x.md", "---\ntitle: The plan\n---\n# Heading\nbody\n");
    drive_doc(&root, "shared/.venv/skipped.md", "# no\n");
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"drive": {"root": root.to_str().unwrap()}}).to_string()).unwrap();
    wait_for_drive_project(&mut conn, "local/drive/hay-kot/ktrlr");

    let listed = conn.call("drive.projects", json!({"machine": "local"})).unwrap();
    let folder = root.join("hay-kot/ktrlr").to_string_lossy().into_owned();
    assert_eq!(listed["projects"][0], json!({"id": "local/drive/hay-kot/ktrlr", "machine": "local", "kind": "repo", "name": "hay-kot/ktrlr", "documents": 1, "root": folder}));

    let entries = conn.call("drive.list", json!({"project": "local/drive/hay-kot/ktrlr"})).unwrap();
    assert_eq!(entries["project"], "local/drive/hay-kot/ktrlr");
    let paths: Vec<_> = entries["entries"].as_array().unwrap().iter().map(|e| (e["path"].as_str().unwrap(), e["kind"].as_str().unwrap(), e["title"].as_str())).collect();
    assert_eq!(paths, [("plans", "dir", None), ("plans/x.md", "markdown", Some("The plan"))]);

    let doc = conn.call("drive.read", json!({"project": "local/drive/hay-kot/ktrlr", "path": "plans/x.md"})).unwrap();
    assert_eq!((doc["title"].as_str(), doc["body"].as_str(), doc["front_matter"].clone()), (Some("The plan"), Some("# Heading\nbody\n"), json!({"title": "The plan"})));

    let read = |conn: &mut Conn, project: &str, path: &str| kind(&conn.call("drive.read", json!({"project": project, "path": path})).unwrap_err()).to_owned();
    assert_eq!(read(&mut conn, "hay-kot/ktrlr", "plans/x.md"), "invalid", "a bare project has no machine");
    assert_eq!(read(&mut conn, "local/drive/hay-kot/ktrlr", "../x.md"), "invalid");
    assert_eq!(read(&mut conn, "local/drive/hay-kot/ktrlr", "plans/none.md"), "not_found");
    assert_eq!(read(&mut conn, "box/drive/hay-kot/ktrlr", "plans/x.md"), "not_found", "box is no linked machine");
    assert_eq!(kind(&conn.call("drive.projects", json!({"machine": "box"})).unwrap_err()), "not_found");
}

#[test]
fn drive_resolve_answers_qualified_targets_and_refuses_a_bare_or_unlinked_project() {
    let h = Harness::start();
    let mut conn = h.conn();
    let root = h.dir.path().join("vault");
    drive_doc(&root, "hay-kot/ktrlr/plans/a.md", "# A\n");
    drive_doc(&root, "hay-kot/ktrlr/research/x.md", "# X\n");
    drive_doc(&root, "shared/notes.md", "# Notes\n");
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"drive": {"root": root.to_str().unwrap()}}).to_string()).unwrap();
    wait_for_drive_project(&mut conn, "local/drive/hay-kot/ktrlr");

    let params = json!({"project": "local/drive/hay-kot/ktrlr", "from": "plans/a.md", "names": ["x", "notes#top", "nope"], "paths": ["../research/x.md", "http://x.md", "../../a.md"]});
    let got = conn.call("drive.resolve", params).unwrap();
    assert_eq!(
        got,
        json!({
            "names": [
                {"link": "x", "project": "local/drive/hay-kot/ktrlr", "path": "research/x.md"},
                {"link": "notes#top", "project": "local/drive/shared", "path": "notes.md"},
                {"link": "nope", "project": null, "path": null},
            ],
            "paths": [
                {"link": "../research/x.md", "project": "local/drive/hay-kot/ktrlr", "path": "research/x.md"},
                {"link": "http://x.md", "project": null, "path": null},
                {"link": "../../a.md", "project": null, "path": null},
            ],
        })
    );
    assert_eq!(kind(&conn.call("drive.resolve", json!({"project": "hay-kot/ktrlr", "names": ["x"]})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("drive.resolve", json!({"project": "box/drive/shared", "names": ["x"]})).unwrap_err()), "not_found");
}

fn drive_document_count(conn: &mut Conn, project: &str) -> u64 {
    let listed = conn.call("drive.projects", json!({})).unwrap();
    listed["projects"].as_array().unwrap().iter().find(|p| p["id"] == project).unwrap()["documents"].as_u64().unwrap()
}

fn drive_resolved_path(conn: &mut Conn, project: &str, name: &str) -> Option<String> {
    let got = conn.call("drive.resolve", json!({"project": project, "names": [name]})).unwrap();
    got["names"][0]["path"].as_str().map(str::to_owned)
}

#[test]
fn a_document_made_by_a_drive_op_is_counted_and_resolved_at_once() {
    let (h, _root) = drive_write_harness();
    let mut conn = h.conn();
    let project = "local/drive/hay-kot/ktrlr";
    assert_eq!(drive_document_count(&mut conn, project), 1);
    assert_eq!(drive_resolved_path(&mut conn, project, "fresh"), None);

    conn.call("drive.upload", json!({"project": project, "path": "plans/fresh.md", "data": "IyBGcmVzaAo="})).unwrap();
    assert_eq!(drive_document_count(&mut conn, project), 2);
    assert_eq!(drive_resolved_path(&mut conn, project, "fresh").as_deref(), Some("plans/fresh.md"));

    conn.call("drive.delete", json!({"project": project, "path": "plans/fresh.md"})).unwrap();
    assert_eq!(drive_document_count(&mut conn, project), 1);
    assert_eq!(drive_resolved_path(&mut conn, project, "fresh"), None);
}

#[test]
fn a_document_written_outside_the_daemon_is_counted_and_resolved_once_its_event_arrives() {
    let (h, root) = drive_write_harness();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["drive"]})).unwrap();
    let project = "local/drive/hay-kot/ktrlr";
    assert_eq!(drive_document_count(&mut conn, project), 1);

    drive_doc(&root, "hay-kot/ktrlr/plans/outside.md", "# Outside\n");
    sub.event_matching(|kind, event| kind == "drive.changed" && event["project"] == project && event["paths"].as_array().is_some_and(|p| p.contains(&json!("plans/outside.md")) || p == &[json!("*")]));
    assert_eq!(drive_document_count(&mut conn, project), 2);
    assert_eq!(drive_resolved_path(&mut conn, project, "outside").as_deref(), Some("plans/outside.md"));
    assert_eq!(drive_resolved_path(&mut conn, "local/drive/shared", "outside").as_deref(), Some("plans/outside.md"), "another project's names reach it too");
}

fn drive_hit_paths(conn: &mut Conn, params: Value) -> Vec<String> {
    let found = conn.call("drive.search", params).unwrap();
    found["hits"].as_array().unwrap().iter().map(|h| format!("{}:{}", h["project"].as_str().unwrap(), h["path"].as_str().unwrap())).collect()
}

fn wait_for_hits(conn: &mut Conn, query: &str, want: &[&str]) {
    wait_until(&format!("search {query:?} gives {want:?}"), || drive_hit_paths(conn, json!({"query": query})) == want);
}

#[test]
fn drive_search_follows_edits_deletes_and_a_root_change_under_a_running_daemon() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["drive", "config"]})).unwrap();
    let file = h.paths.config_home.join("daemon.json");
    let first = h.dir.path().join("first");
    let second = h.dir.path().join("second");
    let project = "local/drive/hay-kot/ktrlr";
    drive_doc(&first, "hay-kot/ktrlr/plans/a.md", "---\ntitle: Zoo plan\n---\nThe zebra crosses.\n");
    drive_doc(&second, "shared/b.md", "# B\nan okapi\n");
    std::fs::write(&file, json!({"drive": {"root": first.to_str().unwrap()}}).to_string()).unwrap();
    wait_for_hits(&mut conn, "zebra", &[&format!("{project}:plans/a.md")]);

    let found = conn.call("drive.search", json!({"query": "zeb"})).unwrap();
    assert_eq!(found["query"], "zeb");
    let hit = &found["hits"][0];
    assert_eq!((hit["machine"].as_str(), hit["kind"].as_str(), hit["title"].as_str()), (Some("local"), Some("markdown"), Some("Zoo plan")), "{found}");
    let snippet: Vec<char> = hit["snippet"].as_str().unwrap().chars().collect();
    let range = &hit["ranges"][0];
    let matched: String = snippet[range[0].as_u64().unwrap() as usize..range[1].as_u64().unwrap() as usize].iter().collect();
    assert_eq!(matched, "zebra", "{found}");

    // The watch starts on its own thread, so write until one change is seen: after that an edit cannot be missed.
    let deadline = Instant::now() + TIMEOUT;
    loop {
        drive_doc(&first, "hay-kot/ktrlr/plans/probe.md", "# Probe\n");
        if sub.event_matching(|kind, _| kind == "drive.changed")["project"] == project {
            break;
        }
        assert!(Instant::now() < deadline, "no drive.changed for the project");
    }
    wait_for_hits(&mut conn, "probe", &[&format!("{project}:plans/probe.md")]);

    drive_doc(&first, "hay-kot/ktrlr/plans/a.md", "# A\nThe giraffe crosses.\n");
    wait_for_hits(&mut conn, "giraffe", &[&format!("{project}:plans/a.md")]);
    wait_for_hits(&mut conn, "zebra", &[]);

    assert_eq!(drive_hit_paths(&mut conn, json!({"query": "crosses", "project": project})), [format!("{project}:plans/a.md")]);
    assert!(drive_hit_paths(&mut conn, json!({"query": "crosses", "project": "local/drive/shared"})).is_empty());
    assert_eq!(drive_hit_paths(&mut conn, json!({"query": "crosses", "machine": "local"})).len(), 1);
    assert!(drive_hit_paths(&mut conn, json!({"query": ""})).is_empty());

    std::fs::remove_file(first.join("hay-kot/ktrlr/plans/a.md")).unwrap();
    wait_for_hits(&mut conn, "giraffe", &[]);

    std::fs::write(&file, json!({"drive": {"root": second.to_str().unwrap()}}).to_string()).unwrap();
    wait_for_hits(&mut conn, "okapi", &["local/drive/shared:b.md"]);
    wait_for_hits(&mut conn, "probe", &[]);
    assert!(!conn.call("drive.search", json!({"query": "okapi"})).unwrap()["indexing"].as_bool().unwrap_or(false));

    let bare = conn.call("drive.search", json!({"query": "okapi", "project": "shared"})).unwrap_err();
    assert_eq!(kind(&bare), "invalid", "a bare project has no machine");
    assert_eq!(kind(&conn.call("drive.search", json!({"query": "okapi", "machine": "box"})).unwrap_err()), "not_found");
}

fn drive_write_harness() -> (Harness, PathBuf) {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = subscribe_after_startup(&h, json!(["drive"]));
    let root = h.dir.path().join("vault");
    drive_doc(&root, "hay-kot/ktrlr/plans/x.md", "# X\n");
    drive_doc(&root, "shared/y.md", "# Y\n");
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"drive": {"root": root.to_str().unwrap()}}).to_string()).unwrap();
    // drive.projects answers from the new root as soon as the config applies, but the watcher
    // switches on another thread and sends its root-change event after that. Under load the
    // event otherwise reaches a test's own subscription as if a write sent it.
    sub.event_matching(|kind, event| kind == "drive.changed" && event["project"].is_null() && event["paths"] == json!(["*"]));
    wait_for_drive_project(&mut conn, "local/drive/hay-kot/ktrlr");
    (h, root)
}

#[test]
fn drive_writes_make_move_and_delete_and_echo_the_project_as_given() {
    let (h, root) = drive_write_harness();
    let mut conn = h.conn();
    let project = "local/drive/hay-kot/ktrlr";
    let folder = root.join("hay-kot/ktrlr");

    let made = conn.call("drive.mkdir", json!({"project": project, "path": " archive/2026/ "})).unwrap();
    assert_eq!(made, json!({"project": project, "path": " archive/2026/ ", "created": ["archive", "archive/2026"]}));
    assert!(folder.join("archive/2026").is_dir());

    let moved = conn.call("drive.move", json!({"project": project, "path": "plans/x.md", "to": "archive/2026/x"})).unwrap();
    assert_eq!(moved, json!({"project": project, "from": "plans/x.md", "to": "archive/2026/x.md", "kind": "markdown", "moved": true}));
    assert!(!folder.join("plans/x.md").exists() && folder.join("archive/2026/x.md").is_file());

    let renamed = conn.call("drive.move", json!({"project": project, "path": "archive/2026/x.md", "to": "archive/2026/z.md", "rename": true})).unwrap();
    assert_eq!((renamed["to"].as_str(), renamed["moved"].as_bool()), (Some("archive/2026/z.md"), Some(true)));
    let same = conn.call("drive.move", json!({"project": project, "path": "archive/2026/z.md", "to": "archive/2026/z.md"})).unwrap();
    assert_eq!(same["moved"], false);

    let deleted = conn.call("drive.delete", json!({"project": project, "path": "archive/2026/z.md"})).unwrap();
    assert_eq!(deleted, json!({"project": project, "path": "archive/2026/z.md", "kind": "markdown"}));
    let emptied = conn.call("drive.delete", json!({"project": project, "path": "archive/2026"})).unwrap();
    assert_eq!((emptied["kind"].as_str(), emptied["project"].as_str()), (Some("dir"), Some(project)));
    assert!(!folder.join("archive/2026").exists() && folder.join("archive").is_dir());

    let uploaded = conn.call("drive.upload", json!({"project": project, "path": "archive/shot.png", "data": "iVBORw=="})).unwrap();
    assert_eq!(uploaded, json!({"project": project, "path": "archive/shot.png", "kind": "image", "size": 4}));
    assert_eq!(std::fs::read(folder.join("archive/shot.png")).unwrap(), [0x89, b'P', b'N', b'G']);
    let read = conn.call("drive.read", json!({"project": project, "path": "archive/shot.png"})).unwrap();
    assert_eq!((read["kind"].as_str(), read["body"].as_str()), (Some("image"), Some("")));
}

#[test]
fn a_region_comment_on_an_image_keeps_its_pixels_as_a_crop_and_a_marked_copy() {
    let (h, root) = drive_write_harness();
    let mut conn = h.conn();
    let project = "local/drive/hay-kot/ktrlr";
    // Every pixel a different colour, so a crop that is off by one pixel fails.
    let source = image::RgbaImage::from_fn(40, 30, |x, y| image::Rgba([x as u8 * 6, y as u8 * 8, (x + y) as u8, 255]));
    source.save(root.join("hay-kot/ktrlr/plans/shot.png")).unwrap();

    let read = conn.call("drive.read", json!({"project": project, "path": "plans/shot.png"})).unwrap();
    assert_eq!((read["kind"].as_str(), read["width"].as_u64(), read["height"].as_u64()), (Some("image"), Some(40), Some(30)));

    let state = conn.call("drive.comment", json!({"project": project, "path": "plans/shot.png", "text": "this one", "region": {"x": 5, "y": 6, "w": 10, "h": 8}})).unwrap();
    let comment = &state["draft"]["comments"][0];
    assert_eq!((comment["kind"].as_str(), &comment["region"]), (Some("region"), &json!({"x": 5, "y": 6, "w": 10, "h": 8})));
    conn.call("drive.comment", json!({"project": project, "path": "plans/shot.png", "text": "the whole thing"})).unwrap();

    let read = conn.call("drive.comments", json!({"project": project, "path": "plans/shot.png"})).unwrap();
    let crop = image::open(read["draft"]["comments"][0]["crop"].as_str().expect("a crop")).unwrap().to_rgba8();
    assert_eq!(crop.dimensions(), (10, 8));
    for (x, y, pixel) in crop.enumerate_pixels() {
        assert_eq!(pixel, source.get_pixel(5 + x, 6 + y));
    }
    assert!(read["draft"]["comments"][1].get("crop").is_none(), "a comment on the whole image has no crop");
    let marked = image::open(read["draft"]["marked"].as_str().expect("a marked copy")).unwrap();
    assert_eq!((marked.width(), marked.height()), (40, 30));

    let fails = |conn: &mut Conn, params: Value, text: &str| {
        let error = conn.call("drive.comment", params.clone()).unwrap_err();
        assert_eq!(kind(&error), "invalid", "{params}: {error}");
        assert!(error["message"].as_str().unwrap_or_default().contains(text), "{params}: {error}");
    };
    fails(&mut conn, json!({"project": project, "path": "plans/shot.png", "text": "x", "region": {"x": 35, "y": 0, "w": 10, "h": 5}}), "not inside the 40x30 image");
    fails(&mut conn, json!({"project": project, "path": "plans/shot.png", "text": "x", "quote": "words"}), "comment on a region");
    fails(&mut conn, json!({"project": project, "path": "plans/x.md", "text": "x", "region": {"x": 0, "y": 0, "w": 1, "h": 1}}), "not a region");
    fails(&mut conn, json!({"project": project, "path": "plans/shot.png", "text": "x", "region": {"x": 0, "y": 0, "w": 0, "h": 1}}), "at least 1 pixel");
}

#[test]
fn an_html_comment_keeps_its_anchor_and_the_quote_s_source_lines_when_the_source_has_them() {
    let (h, root) = drive_write_harness();
    let mut conn = h.conn();
    let project = "local/drive/hay-kot/ktrlr";
    let page = "<!doctype html>\n<html><body>\n<section id=\"pricing\">\n<p>Pro plan $20/mo</p>\n<p>Fish &amp; chips</p>\n</section>\n</body></html>\n";
    std::fs::write(root.join("hay-kot/ktrlr/plans/page.html"), page).unwrap();
    let comment = |conn: &mut Conn, extra: Value| {
        let mut params = json!({"project": project, "path": "plans/page.html", "text": "note"});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        conn.call("drive.comment", params)
    };

    comment(&mut conn, json!({"quote": "Pro plan $20/mo", "selector": "#pricing > p:nth-of-type(1)", "tag": "P", "prefix": "", "suffix": "Fish & chips"})).unwrap();
    comment(&mut conn, json!({"quote": "Fish & chips", "selector": "#pricing > p:nth-of-type(2)", "tag": "p"})).unwrap();
    comment(&mut conn, json!({"selector": "#pricing"})).unwrap();
    let state = comment(&mut conn, json!({"quote": "Pro plan"})).unwrap();

    let comments = state["draft"]["comments"].as_array().unwrap();
    let place = |c: &Value| (c["kind"].as_str().unwrap().to_owned(), c["start_line"].as_u64().unwrap(), c["anchor"]["selector"].as_str().map(str::to_owned));
    assert_eq!(place(&comments[0]), ("element".into(), 4, Some("#pricing > p:nth-of-type(1)".into())));
    assert_eq!(comments[0]["anchor"], json!({"selector": "#pricing > p:nth-of-type(1)", "tag": "p", "suffix": "Fish & chips"}));
    assert_eq!(place(&comments[1]), ("element".into(), 0, Some("#pricing > p:nth-of-type(2)".into())), "the source spells it with &amp;");
    assert_eq!(place(&comments[2]), ("element".into(), 0, Some("#pricing".into())));
    assert_eq!(place(&comments[3]), ("element".into(), 4, None), "a quote alone, found in the source");

    let fails = |conn: &mut Conn, extra: Value, text: &str| {
        let error = comment(conn, extra.clone()).unwrap_err();
        assert_eq!(kind(&error), "invalid", "{extra}: {error}");
        assert!(error["message"].as_str().unwrap_or_default().contains(text), "{extra}: {error}");
    };
    fails(&mut conn, json!({"quote": "Fish & chips"}), "not in the document");
    fails(&mut conn, json!({"region": {"x": 0, "y": 0, "w": 1, "h": 1}}), "not a region");
    fails(&mut conn, json!({"tag": "p"}), "need a selector or a quote");
}

#[test]
fn discarding_a_drive_draft_keeps_it_as_a_dismissed_review() {
    let (h, _root) = drive_write_harness();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["drive"]})).unwrap();
    let project = "local/drive/hay-kot/ktrlr";
    conn.call("drive.comment", json!({"project": project, "path": "plans/x.md", "text": "first"})).unwrap();
    let state = conn.call("drive.comment", json!({"project": project, "path": "plans/x.md", "text": "second"})).unwrap();
    let review = state["draft"]["id"].as_str().unwrap().to_owned();

    let after = conn.call("drive.discard_comments", json!({"project": project, "path": "plans/x.md"})).unwrap();
    assert!(after.get("draft").is_none_or(Value::is_null), "{after}");
    sub.event_matching(|kind, event| kind == "drive.comments_changed" && event["path"] == "plans/x.md");

    let read = conn.call("drive.comments", json!({"project": project, "path": "plans/x.md", "status": ["dismissed"]})).unwrap();
    assert_eq!(read["reviews"][0]["id"], review.as_str(), "{read}");
    assert_eq!(read["reviews"][0]["status"], "dismissed");
    assert_eq!(read["reviews"][0]["comments"].as_array().map(Vec::len), Some(2), "{read}");

    conn.call("drive.discard_comments", json!({"project": project, "path": "plans/x.md"})).unwrap();
}

#[test]
fn drive_writes_refuse_with_the_right_error_kind() {
    let (h, root) = drive_write_harness();
    let mut conn = h.conn();
    let project = "local/drive/hay-kot/ktrlr";
    drive_doc(&root, "hay-kot/ktrlr/full/a.md", "# A\n");
    drive_doc(&root, "hay-kot/ktrlr/plans/y.html", "<p>y</p>");

    let mut fails = |method: &str, params: Value, want: &str, text: &str| {
        let error = conn.call(method, params.clone()).unwrap_err();
        assert_eq!(kind(&error), want, "{method} {params}: {error}");
        let message = error["message"].as_str().unwrap_or_default();
        assert!(message.contains(text), "{method} {params}: {error}");
    };
    fails("drive.mkdir", json!({"project": project, "path": "plans"}), "invalid", "already exists in hay-kot/ktrlr");
    fails("drive.mkdir", json!({"project": project, "path": "plans/x.md"}), "invalid", "already exists");
    fails("drive.mkdir", json!({"project": project, "path": "plans/x.md/deeper"}), "invalid", "is a file, not a folder");
    fails("drive.mkdir", json!({"project": project, "path": "../out"}), "invalid", "");
    fails("drive.mkdir", json!({"project": project, "path": ".hidden"}), "invalid", "");
    fails("drive.mkdir", json!({"project": project, "path": " "}), "invalid", "");
    fails("drive.mkdir", json!({"project": "local/drive/nobody/none", "path": "a"}), "not_found", "");
    fails("drive.mkdir", json!({"project": "hay-kot/ktrlr", "path": "a"}), "invalid", "is not a project id");
    fails("drive.mkdir", json!({"project": "box/drive/hay-kot/ktrlr", "path": "a"}), "not_found", "box");

    fails("drive.upload", json!({"project": project, "path": "full/a.md", "data": "eA=="}), "invalid", "already exists");
    fails("drive.upload", json!({"project": project, "path": "nowhere/a.png", "data": "eA=="}), "not_found", "does not exist");
    fails("drive.upload", json!({"project": project, "path": "full/b.png", "data": "not base64!"}), "invalid", "not base64");
    fails("drive.upload", json!({"project": project, "path": ".b.png", "data": "eA=="}), "invalid", "");

    fails("drive.move", json!({"project": project, "path": "plans/x.md", "to": "full/a.md"}), "invalid", "already exists");
    fails("drive.move", json!({"project": project, "path": "plans/x.md", "to": "plans/x.html", "rename": true}), "invalid", "would change its kind");
    fails("drive.move", json!({"project": project, "path": "plans/x.md", "to": "sub/z", "rename": true}), "invalid", "");
    fails("drive.move", json!({"project": project, "path": "plans", "to": "plans/inner"}), "invalid", "cannot move \"plans\" into itself");
    fails("drive.move", json!({"project": project, "path": "plans/none.md", "to": "plans/q.md"}), "not_found", "");
    fails("drive.move", json!({"project": project, "path": "", "to": "q"}), "invalid", "the project folder cannot be renamed or moved");
    fails("drive.move", json!({"project": "hay-kot/ktrlr", "path": "plans/x.md", "to": "q.md"}), "invalid", "is not a project id");
    fails("drive.move", json!({"project": "box/drive/hay-kot/ktrlr", "path": "plans/x.md", "to": "q.md"}), "not_found", "box");

    fails("drive.delete", json!({"project": project, "path": "full"}), "invalid", "folder \"full\" is not empty; move or delete what is in it first");
    fails("drive.delete", json!({"project": project, "path": "plans/none.md"}), "not_found", "");
    fails("drive.delete", json!({"project": project, "path": ""}), "invalid", "the project folder cannot be deleted");
    fails("drive.delete", json!({"project": "hay-kot/ktrlr", "path": "plans/x.md"}), "invalid", "is not a project id");
    fails("drive.delete", json!({"project": "box/drive/hay-kot/ktrlr", "path": "plans/x.md"}), "not_found", "box");

    assert!(root.join("hay-kot/ktrlr/plans/x.md").is_file() && root.join("hay-kot/ktrlr/full/a.md").is_file());
    assert!(!root.join("hay-kot/ktrlr/out").exists() && !root.join("hay-kot/ktrlr/plans/inner").exists());
}

// The watchers' once-a-second look is what makes an edit seen when FSEvents runs late on a loaded macOS (957eca55,
// 30064c6f), so these run on every platform with the OS file events off: a real edit on disk must arrive through the look.

#[test]
fn a_drive_edit_on_disk_is_seen_without_file_events() {
    let h = Harness::start_without_file_events();
    let mut sub = subscribe_after_startup(&h, json!(["drive"]));
    let root = h.paths.data_home.join("drive");

    drive_doc(&root, "shared/notes.md", "# Notes\n");
    let made = sub.event_matching(|kind, event| kind == "drive.changed" && event["project"] == "local/drive/shared" && event["paths"].as_array().is_some_and(|p| p.contains(&json!("notes.md"))));
    assert_eq!(made["machine"], "local", "{made}");

    drive_doc(&root, "shared/notes.md", "# Notes\n\nA second line.\n");
    sub.event_matching(|kind, event| kind == "drive.changed" && event["project"] == "local/drive/shared" && event["paths"] == json!(["notes.md"]));
}

#[test]
fn a_watched_file_edit_on_disk_is_seen_without_file_events() {
    let h = Harness::start_without_file_events();
    let path = h.dir.path().join("outside/plan.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "first\n").unwrap();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["drive"]})).unwrap();
    h.conn().call("file.watch", json!({"path": path.to_str().unwrap()})).unwrap();

    std::fs::write(&path, "second, longer\n").unwrap();
    let changed = sub.event_matching(|kind, _| kind == "file.changed");
    assert_eq!(changed, json!({"machine": "local", "path": path.to_str().unwrap()}));
}

#[test]
fn file_watch_refuses_a_path_it_cannot_watch() {
    let h = Harness::start_without_file_events();
    let folder = h.dir.path().join("outside");
    std::fs::create_dir_all(&folder).unwrap();
    let missing = h.dir.path().join("nowhere/plan.md");
    let mut conn = h.conn();
    let refused = |conn: &mut Conn, path: &str| kind(&conn.call("file.watch", json!({"path": path})).unwrap_err()).to_owned();
    for path in ["plan.md", folder.to_str().unwrap(), "/"] {
        assert_eq!(refused(&mut conn, path), "invalid", "{path}");
    }
    assert_eq!(refused(&mut conn, missing.to_str().unwrap()), "not_found");
}

#[test]
fn a_workflow_file_on_disk_is_seen_without_file_events() {
    let h = Harness::start_without_file_events();
    let mut conn = h.conn();
    let title = |conn: &mut Conn| {
        let listed = conn.call("workflow.list", json!({})).unwrap();
        listed["workflows"].as_array().unwrap().iter().find(|w| w["id"] == "local/personal:work").map(|w| w["title"].clone())
    };

    write_workflow(&h, "work", &workflow_into("Work", "is:open", "in-nowhere"));
    wait_until("the new workflow", || title(&mut conn) == Some(json!("Work")));
    write_workflow(&h, "work", &workflow_into("Work, renamed", "is:open", "in-nowhere"));
    wait_until("the edited workflow", || title(&mut conn) == Some(json!("Work, renamed")));
}

#[test]
fn a_plugin_index_edit_on_disk_is_seen_without_file_events() {
    let h = Harness::start_without_file_events();
    let mut conn = h.conn();
    let names = |conn: &mut Conn| -> Vec<String> {
        let listed = conn.call("plugin.list", json!({})).unwrap();
        listed["plugins"].as_array().unwrap().iter().map(|row| row["name"].as_str().unwrap().to_owned()).collect()
    };
    wait_until("the personal plugin", || names(&mut conn).contains(&"personal".to_owned()));

    let collection = h.paths.config_home.join("plugins/personal");
    std::fs::create_dir_all(collection.join("lab")).unwrap();
    let index = std::fs::read_to_string(collection.join("ktrlr-plugins.yaml")).unwrap();
    std::fs::write(collection.join("ktrlr-plugins.yaml"), format!("{index}  - name: lab\n    folder: lab\n    description: Lab.\n")).unwrap();
    wait_until("the plugin the index gained", || names(&mut conn).contains(&"lab".to_owned()));
}

#[test]
fn a_workspace_made_and_edited_on_disk_is_seen_without_file_events() {
    let h = Harness::start_without_file_events();
    let mut conn = h.conn();
    let name = |conn: &mut Conn| conn.call("workspace.show", json!({"workspace": "local/workspace/personal:alpha"})).ok().map(|shown| shown["name"].clone());
    let root = personal(&h.paths.config_home).join("workspaces");

    workspace_folder(&root, "alpha", "Alpha");
    wait_until("the new workspace", || name(&mut conn) == Some(json!("Alpha")));
    workspace_folder(&root, "alpha", "Alpha, renamed");
    wait_until("the edited manifest", || name(&mut conn) == Some(json!("Alpha, renamed")));
}

#[test]
fn a_drive_write_sends_drive_changed_before_the_watcher_does_and_a_move_carries_moves() {
    let (h, root) = drive_write_harness();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["drive"]})).unwrap();
    let project = "local/drive/hay-kot/ktrlr";

    conn.call("drive.move", json!({"project": project, "path": "plans/x.md", "to": "moved/x.md"})).unwrap();
    let first = sub.event_matching(|kind, _| kind == "drive.changed");
    assert_eq!(first, json!({"machine": "local", "project": project, "paths": ["plans/x.md", "moved/x.md"], "moves": [{"from": "plans/x.md", "to": "moved/x.md"}]}));
    assert!(root.join("hay-kot/ktrlr/moved/x.md").is_file());

    conn.call("drive.mkdir", json!({"project": project, "path": "a/b"})).unwrap();
    let made = sub.event_matching(|kind, event| kind == "drive.changed" && event.get("moves").is_none() && event["paths"] == json!(["a", "a/b"]));
    assert_eq!(made["project"], project);

    conn.call("drive.delete", json!({"project": project, "path": "a/b"})).unwrap();
    let deleted = sub.event_matching(|kind, event| kind == "drive.changed" && event["paths"] == json!(["a/b"]));
    assert!(deleted.get("moves").is_none(), "{deleted}");

    conn.call("drive.move", json!({"project": project, "path": "moved/x.md", "to": "moved/x.md"})).unwrap();
    conn.call("drive.mkdir", json!({"project": project, "path": "after"})).unwrap();
    let next = sub.event_matching(|kind, event| kind == "drive.changed" && event["paths"] == json!(["after"]));
    assert!(next.get("moves").is_none(), "a no-op move sent no moves event: {next}");
}

#[test]
fn a_drive_write_after_a_root_edit_lands_in_the_new_root() {
    let (h, first) = drive_write_harness();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let second = h.dir.path().join("second");
    drive_doc(&second, "shared/z.md", "# Z\n");
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"drive": {"root": second.to_str().unwrap()}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");

    conn.call("drive.mkdir", json!({"project": "local/drive/shared", "path": "made"})).unwrap();
    assert!(second.join("shared/made").is_dir() && !first.join("shared/made").exists());
    let listed = conn.call("drive.projects", json!({})).unwrap();
    assert_eq!(listed["projects"][0]["root"], second.join("shared").to_string_lossy().as_ref());
}

#[test]
fn a_workspace_write_retried_with_the_same_op_id_runs_once() {
    let h = Harness::start();
    let mut conn = h.conn();
    let create = json!({"machine": "local", "plugin": "personal", "dir": "retry", "name": "Retry", "op_id": "aaaaaaaa-2222-4333-8444-555555555555"});
    let first = conn.call("workspace.create", create.clone()).unwrap();
    let again = conn.call("workspace.create", create).unwrap();
    assert_eq!(first, again, "a lost reply's retry gets the first reply, not 'the folder exists'");
    let id = first["id"].as_str().unwrap().to_owned();

    let update = json!({"workspace": &id, "name": "Retried", "op_id": "aaaaaaaa-2222-4333-8444-555555555556"});
    assert_eq!(conn.call("workspace.update", update.clone()).unwrap(), conn.call("workspace.update", update).unwrap());

    let delete = json!({"workspace": &id, "confirmed": true, "op_id": "aaaaaaaa-2222-4333-8444-555555555557"});
    let gone = conn.call("workspace.delete", delete.clone()).unwrap();
    assert_eq!(conn.call("workspace.delete", delete).unwrap(), gone, "the retry gets the first reply, not not_found");
    let fresh = conn.call("workspace.delete", json!({"workspace": &id, "confirmed": true, "op_id": "aaaaaaaa-2222-4333-8444-555555555558"}));
    assert_eq!(kind(&fresh.unwrap_err()), "not_found", "a new key runs again");
}

#[test]
fn a_drive_write_retried_with_the_same_op_id_runs_once() {
    let (h, root) = drive_write_harness();
    let mut conn = h.conn();
    let params = json!({"project": "local/drive/shared", "path": "y.md", "op_id": "11111111-2222-4333-8444-555555555555"});

    let first = conn.call("drive.delete", params.clone()).unwrap();
    let again = conn.call("drive.delete", params).unwrap();
    assert_eq!(first, again, "the retry gets the first reply, not not_found");
    assert!(!root.join("shared/y.md").exists());
    let other = conn.call("drive.delete", json!({"project": "local/drive/shared", "path": "y.md", "op_id": "11111111-2222-4333-8444-555555555556"}));
    assert_eq!(kind(&other.unwrap_err()), "not_found", "a new key runs again");
}

#[test]
fn drive_file_round_trips_bytes_and_refuses_bad_projects_and_paths() {
    use base64::Engine as _;
    let (h, _) = drive_show_harness();
    let mut conn = h.conn();
    let root = h.dir.path().join("vault");
    let bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0, 0xff, 0xfe, 0x80];
    std::fs::create_dir_all(root.join("shared/img")).unwrap();
    std::fs::write(root.join("shared/img/dot.png"), &bytes).unwrap();

    let got = conn.call("drive.file", json!({"project": "local/drive/shared", "path": "img/dot.png"})).unwrap();
    assert_eq!(
        (got["project"].as_str(), got["path"].as_str(), got["mime"].as_str(), got["size"].as_u64()),
        (Some("local/drive/shared"), Some("img/dot.png"), Some("image/png"), Some(bytes.len() as u64)),
        "{got}"
    );
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(got["data"].as_str().unwrap()).unwrap(), bytes);

    let mut fails = |params: Value, want: &str| {
        let error = conn.call("drive.file", params.clone()).unwrap_err();
        assert_eq!(kind(&error), want, "{params}: {error}");
    };
    fails(json!({"project": "shared", "path": "img/dot.png"}), "invalid");
    fails(json!({"project": "box/drive/shared", "path": "img/dot.png"}), "not_found");
    fails(json!({"project": "local/drive/shared", "path": "img/none.png"}), "not_found");
    fails(json!({"project": "local/drive/shared", "path": "../x"}), "invalid");
    fails(json!({"project": "local/drive/shared", "path": "img"}), "invalid");
    fails(json!({"project": "local/drive/shared", "path": ""}), "invalid");
}

#[test]
fn drive_table_reads_windows_indexes_in_the_background_and_builds_sorted_views() {
    let (h, _) = drive_show_harness();
    let mut conn = h.conn();
    let root = h.dir.path().join("vault");
    let mut text = String::from("id,name,note\n");
    for i in 0..20_000 {
        text.push_str(&format!("{i},name {},\"a, \"\"quoted\"\"\nnote {i}\"\n", 19_999 - i));
    }
    std::fs::create_dir_all(root.join("shared/data")).unwrap();
    std::fs::write(root.join("shared/data/big.csv"), &text).unwrap();
    let call = |conn: &mut Conn, extra: Value| {
        let mut params = json!({"project": "local/drive/shared", "path": "data/big.csv"});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        conn.call("drive.table", params).unwrap()
    };

    let first = call(&mut conn, json!({"count": 2}));
    assert_eq!((first["project"].as_str(), first["delimiter"].as_str()), (Some("local/drive/shared"), Some("comma")), "{first}");
    assert_eq!(first["header"], json!(["id", "name", "note"]));
    assert_eq!(first["window"], json!([{"row": 0, "cells": ["0", "name 19999", "a, \"quoted\"\nnote 0"]}, {"row": 1, "cells": ["1", "name 19998", "a, \"quoted\"\nnote 1"]}]));
    wait_until("the index completes", || call(&mut conn, json!({"count": 0}))["complete"] == true);
    let whole = call(&mut conn, json!({"from": 19_999, "count": 5, "column": 1, "columns": 1, "cell_limit": 4}));
    assert_eq!((whole["rows"].as_u64(), whole["indexed"].as_u64()), (Some(20_000), Some(text.len() as u64)), "{whole}");
    assert_eq!(whole["window"], json!([{"row": 19_999, "cells": ["name"], "cut": [0]}]), "the end, one column, cut");

    let sorted = wait_test_view(&mut conn, &call, json!({"sort": 1, "count": 2, "columns": 1}));
    assert_eq!(sorted["view"], json!({"rows": 20_000, "ready": true}));
    assert_eq!(sorted["window"], json!([{"row": 19_999, "cells": ["19999"]}, {"row": 19_998, "cells": ["19998"]}]), "text order: name 0, then name 1");
    let found = wait_test_view(&mut conn, &call, json!({"filter": "NOTE 1999", "sort": 0, "descending": true, "columns": 1}));
    assert_eq!(found["view"]["rows"], 11, "{found}");
    assert_eq!(found["window"][0]["cells"], json!(["19999"]));

    std::fs::write(root.join("shared/data/big.csv"), "x\ty\n1\t2\n").unwrap();
    let changed = call(&mut conn, json!({}));
    assert_eq!(
        (changed["header"].clone(), changed["rows"].as_u64(), changed["delimiter"].as_str()),
        (json!(["x", "y"]), Some(1), Some("tab")),
        "a changed file opens again, its delimiter read from its text: {changed}"
    );
    std::fs::write(root.join("shared/data/t.tsv"), "x\ty\n1\t2\n").unwrap();
    let tsv = conn.call("drive.table", json!({"project": "local/drive/shared", "path": "data/t.tsv"})).unwrap();
    assert_eq!((tsv["delimiter"].as_str(), tsv["window"][0]["cells"].clone()), (Some("tab"), json!(["1", "2"])));

    std::fs::write(root.join("shared/data/u16.csv"), b"\xFF\xFEa\0").unwrap();
    let mut fails = |params: Value, want: &str| {
        let error = conn.call("drive.table", params.clone()).unwrap_err();
        assert_eq!(kind(&error), want, "{params}: {error}");
    };
    fails(json!({"project": "local/drive/shared", "path": "data/u16.csv"}), "invalid");
    fails(json!({"project": "local/drive/shared", "path": "data/none.csv"}), "not_found");
    fails(json!({"project": "shared", "path": "data/big.csv"}), "invalid");
    fails(json!({"project": "local/drive/shared", "path": "data/big.csv", "count": 1001}), "invalid");
    fails(json!({"project": "local/drive/shared", "path": "data"}), "invalid");
}

/// Asks for a sorted or filtered view until it is built.
fn wait_test_view(conn: &mut Conn, call: &impl Fn(&mut Conn, Value) -> Value, extra: Value) -> Value {
    test_support::wait_for_some("the view is built", || Some(call(conn, extra.clone())).filter(|got| got["view"]["ready"] == true))
}

fn drive_show_harness() -> (Harness, String) {
    let h = Harness::start();
    let mut conn = h.conn();
    let root = h.dir.path().join("vault");
    drive_doc(&root, "acme/app/plans/x.md", "---\ntitle: The plan\n---\n# Heading\n");
    drive_doc(&root, "shared/y.md", "# Y\n");
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"drive": {"root": root.to_str().unwrap()}}).to_string()).unwrap();
    wait_for_drive_project(&mut conn, "local/drive/acme/app");
    let folder = h.folder("work");
    git(Path::new(&folder), &["remote", "add", "origin", "https://github.com/acme/app.git"]);
    let id = create_id(&mut conn, json!({"name": "s", "path": folder, "no_agent": true}));
    (h, id)
}

#[test]
fn drive_show_from_a_session_sends_the_event_with_the_sessions_own_project() {
    let (h, id) = drive_show_harness();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["drive"]})).unwrap();
    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), None);

    let shown = agent.call("drive.show", json!({"path": "plans/x.md"})).unwrap();
    let want = json!({"session": id, "project": "local/drive/acme/app", "path": "plans/x.md", "title": "The plan"});
    assert_eq!(shown, want);
    let event = sub.event_matching(|kind, _| kind == "drive.show");
    assert_eq!(event, json!({"machine": "local", "session": id, "project": "local/drive/acme/app", "path": "plans/x.md", "title": "The plan"}));

    let named = h.conn().call("drive.show", json!({"session": "s", "project": "local/drive/shared", "path": "y.md"})).unwrap();
    assert_eq!((named["session"].as_str(), named["project"].as_str(), named["title"].as_str()), (Some(id.as_str()), Some("local/drive/shared"), Some("Y")));
    let event = sub.event_matching(|kind, _| kind == "drive.show");
    assert_eq!(event["path"], "y.md");
}

#[test]
fn drive_show_errors_publish_nothing() {
    let (h, id) = drive_show_harness();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["drive"]})).unwrap();
    let mut conn = h.conn();
    let mut foreign = conn_as(&h, Some("m-zzzzzzzzzzzzzzzz/s-1"), None);
    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), None);

    let fails = |conn: &mut Conn, params: Value, want: &str| {
        let error = conn.call("drive.show", params.clone()).unwrap_err();
        assert_eq!(kind(&error), want, "{params}: {error}");
    };
    fails(&mut conn, json!({"path": "plans/x.md"}), "invalid");
    fails(&mut foreign, json!({"path": "plans/x.md"}), "invalid");
    fails(&mut conn, json!({"session": "nope", "path": "plans/x.md"}), "not_found");
    fails(&mut conn, json!({"session": "s", "project": "box/drive/acme/app", "path": "plans/x.md"}), "invalid");
    fails(&mut conn, json!({"session": "s", "project": "acme/app", "path": "plans/x.md"}), "invalid");
    fails(&mut agent, json!({"path": "plans/none.md"}), "not_found");
    fails(&mut agent, json!({"path": "../x.md"}), "invalid");
    let folder_kind = kind(&conn.call("drive.read", json!({"project": "local/drive/acme/app", "path": "plans"})).unwrap_err()).to_owned();
    fails(&mut agent, json!({"path": "plans"}), &folder_kind);
    fails(&mut agent, json!({"path": " "}), "invalid");
    let bare = create(&mut conn, json!({"name": "bare", "path": h.folder("bare"), "no_agent": true})).unwrap();
    fails(&mut conn, json!({"session": bare["id"], "path": "plans/x.md"}), "invalid");

    foreign.call("drive.show", json!({"session": id, "path": "plans/x.md"})).unwrap();
    let first = sub.event_matching(|kind, _| kind == "drive.show");
    assert_eq!(first["path"], "plans/x.md", "the first event is the successful call: {first}");
}

#[test]
fn drive_path_gives_the_sessions_project_folder_and_makes_a_missing_one() {
    let (h, id) = drive_show_harness();
    let vault = h.dir.path().join("vault");
    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), None);

    let own = agent.call("drive.path", json!({})).unwrap();
    assert_eq!(own, json!({"project": "local/drive/acme/app", "root": vault.join("acme/app").to_string_lossy(), "created": false}));

    let new = h.conn().call("drive.path", json!({"project": "local/drive/acme/new"})).unwrap();
    assert_eq!((new["root"].as_str(), new["created"].as_bool()), (vault.join("acme/new").to_str(), Some(true)), "{new}");
    assert!(vault.join("acme/new").is_dir());
    assert_eq!(h.conn().call("drive.path", json!({"project": "local/drive/acme/new"})).unwrap()["created"], false);

    let mut conn = h.conn();
    let mut fails = |params: Value, want: &str| {
        let error = conn.call("drive.path", params.clone()).unwrap_err();
        assert_eq!(kind(&error), want, "{params}: {error}");
    };
    fails(json!({}), "invalid");
    fails(json!({"project": "acme/app"}), "invalid");
    fails(json!({"project": "local/drive/acme"}), "invalid");
    fails(json!({"project": "local/drive/../x"}), "invalid");
    fails(json!({"session": "nope"}), "not_found");
}

#[test]
fn drive_init_links_the_session_checkout_once_and_never_replaces_a_folder() {
    let (h, id) = drive_show_harness();
    let vault = h.dir.path().join("vault");
    let checkout = PathBuf::from(h.conn().call("session.show", json!({"session": id})).unwrap()["path"].as_str().unwrap());
    let link = checkout.join(".hive");
    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), None);

    let made = agent.call("drive.init", json!({})).unwrap();
    let want = json!({"project": "local/drive/acme/app", "root": vault.join("acme/app").to_string_lossy(), "link": link.to_string_lossy(), "state": "created", "created": false});
    assert_eq!(made, want);
    assert_eq!(std::fs::read_link(&link).unwrap(), vault.join("acme/app"));
    assert!(link.join("plans/x.md").is_file(), "the Drive's documents show through the link");
    assert_eq!(agent.call("drive.init", json!({})).unwrap()["state"], "kept");

    let elsewhere = h.dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let refused = agent.call("drive.init", json!({})).unwrap_err();
    assert_eq!(kind(&refused), "conflict", "{refused}");
    assert_eq!(std::fs::read_link(&link).unwrap(), elsewhere, "a refusal changes nothing");
    assert_eq!(agent.call("drive.init", json!({"force": true})).unwrap()["state"], "replaced");
    assert_eq!(std::fs::read_link(&link).unwrap(), vault.join("acme/app"));

    std::fs::create_dir_all(checkout.join("docs/kept")).unwrap();
    for force in [false, true] {
        let refused = h.conn().call("drive.init", json!({"session": "s", "link": "docs", "force": force})).unwrap_err();
        assert_eq!(kind(&refused), "conflict", "{refused}");
    }
    assert!(checkout.join("docs/kept").is_dir(), "the folder is never replaced");
    assert_eq!(kind(&h.conn().call("drive.init", json!({"session": "s", "link": "../x"})).unwrap_err()), "invalid");
    assert_eq!(kind(&h.conn().call("drive.init", json!({})).unwrap_err()), "invalid", "no session and no cwd");
}

#[test]
fn drive_path_and_init_outside_a_session_use_the_checkout_that_holds_cwd() {
    let (h, _) = drive_show_harness();
    let vault = h.dir.path().join("vault");
    let folder = PathBuf::from(h.folder("mine"));
    git(&folder, &["remote", "add", "origin", "git@github.com:acme/fresh.git"]);
    std::fs::create_dir_all(folder.join("src/deep")).unwrap();

    let path = h.conn().call("drive.path", json!({"cwd": folder.join("src/deep")})).unwrap();
    assert_eq!(path, json!({"project": "local/drive/acme/fresh", "root": vault.join("acme/fresh").to_string_lossy(), "created": true}), "drive.path finds the project as drive.init does");

    let made = h.conn().call("drive.init", json!({"cwd": folder.join("src/deep")})).unwrap();
    assert_eq!((made["project"].as_str(), made["state"].as_str(), made["created"].as_bool()), (Some("local/drive/acme/fresh"), Some("created"), Some(false)), "{made}");
    assert_eq!(std::fs::read_link(folder.join(".hive")).unwrap(), vault.join("acme/fresh"), "the link goes at the top of the checkout");
    assert!(!folder.join("src/deep/.hive").exists());

    let bare = PathBuf::from(h.folder("bare"));
    let outside = tempfile::tempdir().unwrap();
    for op in ["drive.path", "drive.init"] {
        assert_eq!(kind(&h.conn().call(op, json!({"cwd": bare})).unwrap_err()), "invalid", "{op}: no origin remote");
        assert_eq!(kind(&h.conn().call(op, json!({"cwd": outside.path()})).unwrap_err()), "invalid", "{op}: no checkout");
    }
}

fn add_terminal(h: &Harness, argv: &[&str], labels: &[(&str, &str)]) -> String {
    let mut core = h.fake.core.lock().unwrap();
    core.next += 1;
    let address = format!("t{}", core.next);
    let labels = labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let terminal = Terminal { address: address.clone(), state: "live".into(), argv: argv.iter().map(|a| (*a).to_owned()).collect(), labels, ..Terminal::default() };
    core.terminals.insert(address.clone(), terminal);
    address
}

fn shown_terminals(conn: &mut Conn, session: &str) -> Vec<(String, String)> {
    let view = conn.call("session.show", json!({"session": session})).unwrap();
    let mut shown: Vec<(String, String)> =
        view["terminals"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap().to_owned(), t["address"].as_str().unwrap().to_owned())).filter(|(name, _)| name != "shell").collect();
    shown.sort();
    shown
}

fn live_names(conn: &mut Conn, session: &str) -> Vec<String> {
    let listed = conn.call("session.list", json!({})).unwrap();
    let view = listed["sessions"].as_array().unwrap().iter().find(|s| bare(s["id"].as_str().unwrap()) == bare(session)).unwrap();
    let mut names: Vec<String> = view["terminals"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).filter(|name| name != "shell").collect();
    names.sort();
    names
}

#[test]
fn terminals_started_in_a_sessions_space_by_external_tools_belong_to_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "s", "path": h.folder("w"), "no_agent": true}));
    let other = create_id(&mut conn, json!({"name": "o", "path": h.folder("o"), "no_agent": true}));
    let (id, other) = (bare(&id).to_owned(), bare(&other).to_owned());
    let tab = format!("{id}:svx.web");
    let web = add_terminal(&h, &["svx", "run"], &[("ktrlr.space", &id), ("ktrlr.tab", &tab), ("ktrlr.keep", "0")]);
    let bare = add_terminal(&h, &["/usr/bin/tail", "-f"], &[("ktrlr.space", &id)]);
    let claimed = add_terminal(&h, &["x"], &[("ktrlr.space", &id), ("ktrlr.session", &other), ("ktrlr.terminal", "mine")]);
    let unknown = add_terminal(&h, &["y"], &[("ktrlr.space", "nope"), ("ktrlr.tab", "nope:svx.api")]);
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();

    let expected = vec![("svx.web".to_owned(), web.clone()), ("tail".to_owned(), bare.clone())];
    wait_until("the space-only terminals show in the live list", || live_names(&mut conn, &id) == ["svx.web", "tail"]);
    assert_eq!(shown_terminals(&mut conn, "s"), expected);
    assert_eq!(live_names(&mut conn, &other), ["mine"], "an explicit session label wins over the space");
    let others = shown_terminals(&mut conn, "o");
    assert_eq!(others, vec![("mine".to_owned(), claimed)]);
    assert!(others.iter().chain(&expected).all(|(_, address)| *address != unknown), "an unknown space belongs to no session");

    let read = conn.call("session.read", json!({"session": "s", "terminal": "svx.web"})).unwrap();
    assert_eq!(read["address"], web.as_str());
}

#[test]
fn recycling_a_session_ends_its_space_only_terminals() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "s", "path": h.folder("w"), "no_agent": true}));
    let id = bare(&id).to_owned();
    let tab = format!("{id}:svx.web");
    add_terminal(&h, &["svx"], &[("ktrlr.space", &id), ("ktrlr.tab", &tab)]);
    let unrelated = add_terminal(&h, &["z"], &[("ktrlr.space", "nope")]);

    conn.call("session.recycle", json!({"session": "s", "force": true})).unwrap();
    let left: Vec<String> = h.fake.terminals().into_iter().map(|t| t.address).collect();
    assert_eq!(left, [unrelated], "only the session's terminals end");
}

#[test]
fn a_session_view_carries_its_checkouts_git_status_through_session_updated() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("w");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));

    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    std::fs::write(Path::new(&folder).join("new.txt"), "x").unwrap();
    let data = sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["git"]["dirty"] == 1);
    assert_eq!((data["git"]["ahead"].clone(), data["git"]["behind"].clone()), (Value::Null, Value::Null), "no upstream");
    assert_eq!(data["git"]["next"], "commit");
}

/// Installs a `gh` that answers only the call the daemon makes for `host`: `pr view <branch> --json ...` with GH_HOST set for a host other than github.com.
/// A `gh` that answers a batched pull request lookup on `host` (None: no `--hostname`, so github.com): each alias `p<i>` gets the
/// pull request `node` when its branch is `branch`, else none. It logs one line per call to `gh-pr-calls.log`, with the number of
/// branches the call asks for, and fails, printing nothing, while `gh-fail` exists. It reads `gh-fail` before it logs, so a test that
/// waits for a logged call and then changes `gh-fail` reaches the next call.
fn fake_gh(h: &Harness, branch: &str, host: Option<&str>, node: &str) {
    let host_check = match host {
        Some(host) => format!(r#"case "$*" in *"--hostname {host} "*) ;; *) exit 1;; esac"#),
        None => r#"case "$*" in *--hostname*) exit 1;; esac"#.to_owned(),
    };
    let script = format!(
        r#"#!/bin/sh
d=$(dirname "$0")
[ "$GH_PROMPT_DISABLED" = 1 ] || exit 1
[ "$1 $2 $3" = "api -i graphql" ] || exit 1
{host_check}
failing=0
[ -f "$d/gh-fail" ] && failing=1
echo "call $(printf '%s\n' "$@" | grep -c '^b[0-9]*=')" >> "$d/gh-pr-calls.log"
[ "$failing" = 1 ] && {{ echo 'error connecting to api.github.com' >&2; exit 1; }}
printf 'HTTP/2.0 200 OK\r\nX-Ratelimit-Remaining: 4000\r\nX-Ratelimit-Limit: 5000\r\n\r\n{{"data":{{'
sep=""
for arg in "$@"; do
  case "$arg" in
    b[0-9]*=*) alias=${{arg%%=*}}; alias=p${{alias#b}}; value=${{arg#*=}}
      if [ "$value" = "{branch}" ]; then nodes='[{node}]'; else nodes='[]'; fi
      printf '%s"%s":{{"pullRequests":{{"nodes":%s}}}}' "$sep" "$alias" "$nodes"; sep=",";;
  esac
done
printf '}}}}\n'
"#
    );
    executable(&h.paths.data_home.join("fake-gh"), &script);
}

fn pr_calls(h: &Harness) -> usize {
    std::fs::read_to_string(h.paths.data_home.join("gh-pr-calls.log")).map_or(0, |log| log.lines().count())
}

#[test]
fn a_session_view_carries_its_branchs_pull_request_and_the_forges_key_reloads_live() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut cfg = config_sub(&h);
    let folder = h.folder("w");
    git(Path::new(&folder), &["remote", "add", "origin", "git@code.example.com:o/r.git"]);
    fake_gh(
        &h,
        "main",
        Some("code.example.com"),
        r#"{"number":7,"url":"https://code.example.com/o/r/pull/7","state":"OPEN","isDraft":true,"title":"Fix it","additions":12,"deletions":3,"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}}"#,
    );
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();

    // timing: a host with no forges entry gets no lookup; nothing happens to wait for
    std::thread::sleep(Duration::from_millis(800));
    let shown = conn.call("session.show", json!({"session": "s"})).unwrap();
    assert_eq!(shown["pr"], Value::Null, "a host with no forges entry gets no lookup");

    set_config(&h, &mut cfg, json!({"forges": {"code.example.com": "github"}}));
    let data = sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["pr"]["number"] == 7);
    assert_eq!(data["pr"], json!({"number": 7, "url": "https://code.example.com/o/r/pull/7", "state": "open", "draft": true, "checks": "failing", "title": "Fix it", "additions": 12, "deletions": 3}));

    // A lookup that fails keeps the pull request the session showed.
    std::fs::write(h.paths.data_home.join("gh-fail"), "").unwrap();
    let calls = pr_calls(&h);
    wait_until("a failed lookup", || pr_calls(&h) > calls + 1);
    assert_eq!(conn.call("session.show", json!({"session": "s"})).unwrap()["pr"]["number"], 7);
    std::fs::remove_file(h.paths.data_home.join("gh-fail")).unwrap();

    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"forges": {"code.example.com": "gitlab"}}).to_string()).unwrap();
    let invalid = cfg.event_matching(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("forges.code.example.com"), "{invalid}");
    assert_eq!(conn.call("session.show", json!({"session": "s"})).unwrap()["pr"]["number"], 7, "the last good forges stay");

    set_config(&h, &mut cfg, json!({}));
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["pr"].is_null());
}

#[test]
fn ship_settings_layer_daemon_json_rules_and_the_session_and_reload_live() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let mut cfg = config_sub(&h);
    let folder = h.folder("w");
    git(Path::new(&folder), &["remote", "add", "origin", "git@github.com:acme/app.git"]);
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));

    let shown = conn.call("session.ship", json!({"session": "s"})).unwrap();
    assert_eq!(shown["repo"], "acme/app");
    assert_eq!(shown["ship"], json!({"checks": "off", "reviews": "off", "conflicts": "off", "max_fix_rounds": 3}), "everything is off by default");
    assert_eq!(shown["own"], json!({}));
    wait_until("the poll to resolve the session's settings", || conn.call("session.show", json!({"session": id})).unwrap()["ship"]["conflicts"] == "off");

    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    set_config(
        &h,
        &mut cfg,
        json!({"ship": {"watch": {"checks": "notify", "conflicts": "catch_up"}}, "rules": [{"pattern": "acme/*", "ship": {"watch": {"checks": "agent"}}}, {"pattern": "other/*", "ship": {"watch": {"reviews": "agent"}}}]}),
    );
    let data = sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["ship"]["conflicts"] == "catch_up");
    assert_eq!((data["ship"]["checks"].as_str(), data["ship"]["reviews"].as_str()), (Some("agent"), Some("off")), "a matching rule's key wins over daemon.json's; another repo's rule does not apply");
    let resolved = conn.call("rules.resolve", json!({"remote": "git@github.com:acme/app.git"})).unwrap();
    assert_eq!(resolved["ship"], json!({"watch": {"checks": "agent"}}));

    let set = conn.call("session.ship", json!({"session": "s", "conflicts": "off", "reviews": "notify", "max_fix_rounds": 1})).unwrap();
    assert_eq!(
        (set["ship"]["conflicts"].as_str(), set["ship"]["reviews"].as_str(), set["ship"]["checks"].as_str(), set["ship"]["max_fix_rounds"].as_u64()),
        (Some("off"), Some("notify"), Some("agent"), Some(1))
    );
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["ship"]["conflicts"] == "off");
    let again = conn.call("session.ship", json!({"session": "s", "checks": "off"})).unwrap();
    assert_eq!(again["own"], json!({"watch": {"checks": "off", "reviews": "notify", "conflicts": "off"}, "max_fix_rounds": 1}), "a second call adds to the session's own settings");

    h.restart();
    let mut conn = h.conn();
    let mut cfg = config_sub(&h);
    assert_eq!(conn.call("session.ship", json!({"session": "s"})).unwrap()["ship"]["conflicts"], "off", "the session's own settings outlast a restart");
    let reset = conn.call("session.ship", json!({"session": "s", "reset": true})).unwrap();
    assert_eq!((reset["own"].clone(), reset["ship"]["conflicts"].as_str()), (json!({}), Some("catch_up")));

    let err = conn.call("session.ship", json!({"session": "s", "conflicts": "sometimes"})).unwrap_err();
    assert!(err["message"].as_str().unwrap().contains("conflicts is off, notify, catch_up or agent"), "{err}");
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"ship": {"max_fix_rounds": 99}}).to_string()).unwrap();
    let invalid = cfg.event_matching(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("ship.max_fix_rounds"), "{invalid}");

    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"ship": {"open": "ask", "draft": false, "watch": {"checks": "notify"}}}).to_string()).unwrap();
    wait_until("a daemon.json that still has open and draft to load without them", || {
        let ship = &conn.call("session.ship", json!({"session": "s"})).unwrap()["ship"];
        ship["checks"] == "notify" && ship.get("open").is_none() && ship.get("draft").is_none()
    });
}

fn ship_notes(conn: &mut Conn) -> Vec<String> {
    let listed = conn.call("notification.list", json!({})).unwrap();
    listed["notifications"].as_array().unwrap().iter().filter(|n| n["source"] == "ship").map(|n| n["title"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn a_pull_requests_failing_checks_new_review_and_conflict_notify_once_each_and_never_on_first_sight() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut cfg = config_sub(&h);
    let folder = h.folder("w");
    git(Path::new(&folder), &["remote", "add", "origin", "git@github.com:o/r.git"]);
    let node_file = h.paths.data_home.join("pr-node.json");
    let put = |checks: &str, head: &str, reviews: u64, mergeable: &str| {
        let node = json!({"number": 7, "url": "https://github.com/o/r/pull/7", "state": "OPEN", "isDraft": false, "title": "Fix it", "additions": 1, "deletions": 0,
            "mergeable": mergeable, "headRefOid": head, "reviews": {"totalCount": reviews}, "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": checks}}}]}});
        std::fs::write(&node_file, node.to_string()).unwrap();
    };
    put("FAILURE", "a1", 1, "CONFLICTING");
    fake_gh(&h, "main", None, r#"'"$(cat "$d/pr-node.json")"'"#);
    set_config(&h, &mut cfg, json!({"ship": {"watch": {"checks": "notify", "reviews": "notify", "conflicts": "notify"}}}));
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    wait_until("the poll to see pull request 7", || conn.call("session.show", json!({"session": id})).unwrap()["pr"]["number"] == 7);
    let calls = pr_calls(&h);
    wait_until("two more reads", || pr_calls(&h) > calls + 2);
    assert_eq!(ship_notes(&mut conn), Vec::<String>::new(), "a pull request seen for the first time reports nothing");

    put("SUCCESS", "a1", 1, "MERGEABLE");
    wait_until("passing checks", || conn.call("session.show", json!({"session": id})).unwrap()["pr"]["checks"] == "passing");
    assert_eq!(ship_notes(&mut conn), Vec::<String>::new());

    put("FAILURE", "a2", 2, "CONFLICTING");
    wait_until("three notifications", || ship_notes(&mut conn).len() >= 3);
    let calls = pr_calls(&h);
    wait_until("two more reads", || pr_calls(&h) > calls + 2);
    let mut notes = ship_notes(&mut conn);
    notes.sort();
    assert_eq!(notes, ["#7 conflicts with its base", "Checks failed on #7", "New review on #7"], "each change notifies once");
    let listed = conn.call("notification.list", json!({})).unwrap();
    let first = &listed["notifications"][0];
    assert!(id.ends_with(first["session"].as_str().unwrap()), "{first}");
    assert_eq!(first["target_url"], "https://github.com/o/r/pull/7");
}

/// A `gh` for opening a pull request on github.com/o/r from branch `feat`: the create call saves its request to `pr-request.json`
/// and answers pull request 12, and from then on the batched lookup finds it. Any other call fails.
fn fake_gh_for_open(h: &Harness) {
    let node = r#"{"number":12,"url":"https://github.com/o/r/pull/12","state":"OPEN","isDraft":true,"title":"Add the widget","additions":1,"deletions":0,"commits":{"nodes":[]}}"#;
    let script = format!(
        r#"#!/bin/sh
d=$(dirname "$0")
[ "$GH_PROMPT_DISABLED" = 1 ] || exit 1
if [ "$*" = "api --hostname github.com --method POST --input - repos/o/r/pulls" ]; then
  cat > "$d/pr-request.json"
  touch "$d/pr-created"
  echo '{{"number":12,"html_url":"https://github.com/o/r/pull/12"}}'
  exit 0
fi
[ "$1 $2 $3" = "api -i graphql" ] || exit 1
echo lookup >> "$d/gh-lookups.log"
printf 'HTTP/2.0 200 OK\r\nX-Ratelimit-Remaining: 4000\r\nX-Ratelimit-Limit: 5000\r\n\r\n{{"data":{{'
sep=""
for arg in "$@"; do
  case "$arg" in
    b[0-9]*=*) alias=${{arg%%=*}}; alias=p${{alias#b}}; value=${{arg#*=}}
      if [ "$value" = feat ] && [ -f "$d/pr-created" ]; then nodes='[{node}]'; else nodes='[]'; fi
      printf '%s"%s":{{"pullRequests":{{"nodes":%s}}}}' "$sep" "$alias" "$nodes"; sep=",";;
  esac
done
printf '}}}}\n'
"#
    );
    executable(&h.paths.data_home.join("fake-gh"), &script);
}

fn gh_open_calls(h: &Harness) -> usize {
    std::fs::read_to_string(h.paths.data_home.join("gh-lookups.log")).map_or(0, |log| log.lines().count())
}

/// A checkout on `feat`, one commit past `main`, whose origin (github.com/o/r) has both branches: pushed, with no network.
fn pushed_feature_branch(h: &Harness, name: &str) -> String {
    let folder = h.folder(name);
    let dir = Path::new(&folder);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
    git(dir, &["remote", "add", "origin", "git@github.com:o/r.git"]);
    git(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(dir, &["checkout", "-q", "-b", "feat"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "add the widget"]);
    git(dir, &["update-ref", "refs/remotes/origin/feat", "HEAD"]);
    git(dir, &["branch", "-q", "--set-upstream-to=origin/feat"]);
    folder
}

#[test]
fn pr_open_takes_the_agents_draft_and_opens_a_draft_pull_request_once() {
    let h = Harness::start();
    let mut conn = h.conn();
    fake_gh_for_open(&h);
    let folder = pushed_feature_branch(&h, "w");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));

    let err = conn.call("pr.open", json!({"session": "s"})).unwrap_err();
    assert!(err["message"].as_str().unwrap().contains("needs a title"), "{err}");
    assert!(!h.paths.data_home.join("pr-request.json").exists(), "a refusal sends nothing");

    git(Path::new(&folder), &["commit", "-q", "--allow-empty", "-m", "not pushed"]);
    let err = conn.call("pr.open", json!({"session": "s", "title": "x"})).unwrap_err();
    assert_eq!(err["data"]["kind"], "conflict", "{err}");
    assert!(err["data"]["hint"].as_str().unwrap().contains("push the branch"), "{err}");
    git(Path::new(&folder), &["update-ref", "refs/remotes/origin/feat", "HEAD"]);

    let drafted = conn.call("pr.draft", json!({"session": "s", "title": " Add the widget ", "body": "It adds the widget."})).unwrap();
    assert_eq!(drafted["draft"], json!({"title": "Add the widget", "body": "It adds the widget."}));
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["ship"]["draft_pr"]["title"], "Add the widget");

    let opened = conn.call("pr.open", json!({"session": "s"})).unwrap();
    assert_eq!((opened["number"].as_u64(), opened["draft"].as_bool(), opened["base"].as_str(), opened["branch"].as_str()), (Some(12), Some(true), Some("main"), Some("feat")), "{opened}");
    let sent: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.data_home.join("pr-request.json")).unwrap()).unwrap();
    assert_eq!(sent, json!({"title": "Add the widget", "body": "It adds the widget.", "head": "feat", "base": "main", "draft": true}));
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!((shown["pr"]["number"].as_u64(), shown["ship"]["draft_pr"].is_null()), (Some(12), true), "the view shows the pull request at once and drops the draft");

    std::fs::remove_file(h.paths.data_home.join("pr-request.json")).unwrap();
    let err = conn.call("pr.open", json!({"session": "s", "title": "again"})).unwrap_err();
    assert!(err["message"].as_str().unwrap().contains("#12 open"), "{err}");
    assert!(!h.paths.data_home.join("pr-request.json").exists());
    wait_until("the poll to keep the pull request it now finds", || conn.call("session.show", json!({"session": id})).unwrap()["pr"]["title"] == "Add the widget");
}

#[test]
fn a_pushed_branch_with_no_pull_request_raises_no_notification() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut cfg = config_sub(&h);
    fake_gh_for_open(&h);
    let folder = pushed_feature_branch(&h, "w");
    set_config(&h, &mut cfg, json!({"ship": {"open": "ask"}}));
    create_id(&mut conn, json!({"name": "s", "path": folder}));
    let calls = gh_open_calls(&h);
    wait_until("three pull request reads", || gh_open_calls(&h) > calls + 2);
    assert_eq!(ship_notes(&mut conn), Vec::<String>::new(), "a stored open ask offers nothing");
    assert!(!h.paths.data_home.join("pr-request.json").exists(), "nothing opens a pull request on its own");
}

#[test]
fn sessions_on_github_share_one_pull_request_lookup_per_poll() {
    let h = Harness::start();
    let mut conn = h.conn();
    fake_gh(&h, "main", None, r#"{"number":5,"url":"https://github.com/o/r/pull/5","state":"OPEN","isDraft":false,"title":"Ship it","additions":1,"deletions":0,"commits":{"nodes":[]}}"#);
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        let folder = h.folder(name);
        git(Path::new(&folder), &["remote", "add", "origin", "git@github.com:o/r.git"]);
        if name == "c" {
            git(Path::new(&folder), &["checkout", "-q", "-b", "other"]);
        }
        ids.push(create_id(&mut conn, json!({"name": name, "path": folder})));
    }
    wait_until("both sessions on main to show the pull request", || ids[..2].iter().all(|id| conn.call("session.show", json!({"session": id})).unwrap()["pr"]["number"] == 5));
    assert_eq!(conn.call("session.show", json!({"session": ids[2]})).unwrap()["pr"], Value::Null, "another branch has none");

    // Before the shared client every session ran its own `gh pr view`: 3 calls a poll.
    let log = h.paths.data_home.join("gh-pr-calls.log");
    std::fs::remove_file(&log).unwrap();
    wait_until("two more polls", || pr_calls(&h) >= 2);
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.lines().all(|line| line == "call 2"), "one call a poll, for the two branches the three sessions are on: {calls}");
}

/// Installs a tea config with one login and a `curl` that answers the two Gitea calls only when the token arrives as a header on stdin and not in the arguments.
fn fake_gitea(h: &Harness, branch: &str, token: &str) {
    std::fs::write(&h.paths.data_home.join("tea.yml"), format!("logins:\n- name: code\n  url: https://code.example.com\n  token: {token}\n  default: true\n")).unwrap();
    let script = format!(
        r#"#!/bin/sh
[ "$2 $3" = "--max-time 15" ] || exit 1
for arg in "$@"; do case "$arg" in *{token}*) exit 1;; esac; done
[ "$(cat)" = "Authorization: token {token}" ] || exit 1
for a in "$@"; do url=$a; done
case "$url" in
  "https://code.example.com/api/v1/repos/o/r/pulls?state=all&sort=recentupdate&limit=50")
    echo '[{{"number":3,"html_url":"https://code.example.com/o/r/pulls/3","state":"open","merged":false,"title":"WIP: thing","additions":4,"deletions":1,"head":{{"ref":"{branch}","sha":"abc"}}}}]';;
  "https://code.example.com/api/v1/repos/o/r/commits/abc/status")
    echo '{{"state":"pending","statuses":[{{"status":"pending"}}]}}';;
  *) exit 22;;
esac
"#
    );
    executable(&h.paths.data_home.join("fake-curl"), &script);
}

#[test]
fn a_gitea_forge_reads_the_pull_request_through_the_tea_login_and_reloads_live() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut cfg = config_sub(&h);
    let folder = h.folder("w");
    git(Path::new(&folder), &["remote", "add", "origin", "git@code.example.com:o/r.git"]);
    fake_gitea(&h, "main", "s3cret");
    let id = create_id(&mut conn, json!({"name": "s", "path": folder}));
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();

    set_config(&h, &mut cfg, json!({"forges": {"code.example.com": "gitea"}}));
    let data = sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["pr"]["number"] == 3);
    assert_eq!(
        data["pr"],
        json!({"number": 3, "url": "https://code.example.com/o/r/pulls/3", "state": "open", "draft": true, "checks": "pending", "title": "WIP: thing", "additions": 4, "deletions": 1, "head": "abc"})
    );

    std::fs::write(h.paths.data_home.join("tea.yml"), "logins: []\n").unwrap();
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["pr"].is_null());
}

fn agent_report(h: &Harness, address: &str, state: &str, msg: Option<&str>) {
    let status = Status { state: state.into(), app: Some("claude".into()), msg: msg.map(str::to_owned), ..Status::default() };
    h.changes
        .send(vec![Change::Event(Event { seq: 0, terminal: address.to_owned(), kind: EventKind::Status { status: Some(status), records: BTreeMap::new(), reported: true, status_ms: None } })])
        .unwrap();
}

#[test]
fn every_terminals_agent_alerts_reach_the_history_even_with_no_session() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["notifications"]})).unwrap();
    let plain = add_terminal(&h, &["claude"], &[]);
    let gone = add_terminal(&h, &["claude"], &[]);
    let sentinel = add_terminal(&h, &["claude"], &[]);
    let with_pid = |mut t: Terminal, pid: u64| {
        t.extra.insert("pid".into(), json!(pid));
        t
    };
    let mut listed = h.fake.terminals();
    for (i, t) in listed.iter_mut().enumerate() {
        *t = with_pid(t.clone(), 100 + i as u64);
    }
    h.changes.send(vec![Change::Snapshot(listed)]).unwrap();

    agent_report(&h, &plain, "working", None);
    agent_report(&h, &gone, "working", None);
    agent_report(&h, &plain, "blocked", Some("approve rm"));
    let appended = sub.event_matching(|kind, _| kind == "notification");
    assert_eq!(appended, json!({"machine": "local", "op": "appended", "ids": [1]}));
    agent_report(&h, &plain, "idle", None);
    sub.event_matching(|kind, _| kind == "notification");

    h.changes.send(vec![Change::Event(Event { seq: 0, terminal: gone.clone(), kind: EventKind::Removed })]).unwrap();
    agent_report(&h, &gone, "blocked", None);
    agent_report(&h, &sentinel, "working", None);
    agent_report(&h, &sentinel, "blocked", None);
    sub.event_matching(|kind, _| kind == "notification");

    let rows = conn.call("notification.list", json!({})).unwrap();
    let rows: Vec<(&str, &str, &str, Option<&str>)> =
        rows["notifications"].as_array().unwrap().iter().rev().map(|n| (n["event"].as_str().unwrap(), n["title"].as_str().unwrap(), n["terminal"].as_str().unwrap(), n["body"].as_str())).collect();
    assert_eq!(
        rows,
        vec![("needs_you", "claude needs you", plain.as_str(), Some("approve rm")), ("finished", "claude finished", plain.as_str(), None), ("needs_you", "claude needs you", sentinel.as_str(), None)]
    );
}

#[test]
fn a_raised_notification_is_listed_announced_and_cleared_by_a_read() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let reply = sub.call("events.subscribe", json!({"topics": ["notifications"]})).unwrap();
    assert!(reply["snapshot"].get("sessions").is_none());

    let raised = conn.call("notification.raise", json!({"title": "Deploy done", "body": "api", "level": "needs", "source": "ktrl", "session": "box/s-1", "terminal": "t7"})).unwrap();
    assert_eq!(
        (raised["id"].as_i64(), raised["machine"].as_str(), raised["kind"].as_str(), raised["level"].as_str(), raised["event"].as_str()),
        (Some(1), Some("box"), Some("system"), Some("needs"), Some("raised"))
    );
    assert_eq!((raised["session"].as_str(), raised["terminal"].as_str(), raised["source"].as_str()), (Some("s-1"), Some("t7"), Some("ktrl")), "ids are bare on the row's machine");
    assert!(raised["at"].is_string() && raised.get("read_at").is_none());
    let event = sub.event_matching(|kind, _| kind == "notification");
    assert_eq!(event, json!({"machine": "box", "op": "appended", "ids": [1]}));

    let defaulted = conn.call("notification.raise", json!({"title": "Plain"})).unwrap();
    assert_eq!((defaulted["machine"].as_str(), defaulted["level"].as_str(), defaulted["kind"].as_str()), (Some("local"), Some("info"), Some("system")));
    sub.event_matching(|kind, _| kind == "notification");

    let listed = conn.call("notification.list", json!({})).unwrap();
    let titles: Vec<&str> = listed["notifications"].as_array().unwrap().iter().map(|n| n["title"].as_str().unwrap()).collect();
    assert_eq!((titles, listed["unread"].as_u64()), (vec!["Plain", "Deploy done"], Some(2)));
    assert_eq!(conn.call("notification.list", json!({"machine": "box"})).unwrap()["notifications"].as_array().unwrap().len(), 1);
    let page = conn.call("notification.list", json!({"before": 2, "limit": 1})).unwrap();
    assert_eq!(page["notifications"][0]["id"], 1);

    let read = conn.call("notification.read", json!({"machine": "box", "session": "s-1"})).unwrap();
    assert_eq!(read, json!({"changed": 1}));
    let event = sub.event_matching(|kind, _| kind == "notification");
    assert_eq!(event, json!({"machine": "box", "op": "read", "ids": [1]}));
    let unread = conn.call("notification.list", json!({"unread": true})).unwrap();
    assert_eq!((unread["notifications"].as_array().unwrap().len(), unread["unread"].as_u64()), (1, Some(1)));
    assert_eq!(conn.call("notification.read", json!({"ids": [1]})).unwrap(), json!({"changed": 0}), "a read row does not change twice");

    assert_eq!(conn.call("notification.read", json!({"all": true})).unwrap(), json!({"changed": 1}));
    sub.event_matching(|kind, _| kind == "notification");
    assert_eq!(conn.call("notification.list", json!({})).unwrap()["unread"], 0);
    assert!(conn.call("notification.read", json!({})).is_err(), "a read needs a way to choose rows");
    assert!(conn.call("notification.raise", json!({"title": " "})).is_err());
}

/// A clone of a bare origin on a branch of its own: `keep.txt` is changed, `new.txt` is added and `blob.bin` is binary.
fn review_checkout(h: &Harness) -> String {
    review_checkout_with(h, &[], |_| {})
}

/// The review checkout with `base` files also on main, and `change` run in the work tree before the branch's commit.
fn review_checkout_with(h: &Harness, base: &[(&str, &str)], change: impl FnOnce(&Path)) -> String {
    let run = |dir: &Path, args: &[&str]| {
        let status = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).status().unwrap();
        assert!(status.success(), "git {args:?}");
    };
    let root = h.dir.path().canonicalize().unwrap().join("review");
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    run(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("keep.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    for (path, text) in base {
        std::fs::write(seed.join(path), text).unwrap();
    }
    run(&seed, &["add", "."]);
    run(&seed, &["commit", "-qm", "base"]);
    let origin = root.join("origin.git");
    run(&root, &["clone", "-q", "--bare", seed.to_str().unwrap(), origin.to_str().unwrap()]);
    let work = root.join("work");
    run(&root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]);
    run(&work, &["remote", "set-url", "origin", "git@github.com:hay-kot/ktrlr.git"]);
    run(&work, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(work.join("keep.txt"), "one\nTWO\nthree\nfour\nfive\n").unwrap();
    std::fs::write(work.join("new.txt"), "a\nb\n").unwrap();
    std::fs::write(work.join("blob.bin"), [0u8, 159, 146, 150, 0]).unwrap();
    change(&work);
    run(&work, &["add", "-A"]);
    run(&work, &["commit", "-qm", "change"]);
    work.to_string_lossy().into_owned()
}

fn reviewed_session(h: &Harness, conn: &mut Conn) -> String {
    let folder = review_checkout(h);
    let view = create(conn, json!({"name": "Reviewed", "path": folder, "agent": "claude"})).unwrap();
    assert_eq!(view["repo"], "hay-kot/ktrlr", "{view}");
    view["id"].as_str().unwrap().to_owned()
}

#[test]
fn review_put_refuses_every_bad_comment_at_once_and_stores_nothing() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let refused = conn
        .call(
            "review.put",
            json!({"session": id, "summary": "s", "comments": [
                {"path": "keep.txt", "start_line": 2, "text": "fine"},
                {"path": "missing.txt", "start_line": 1, "text": "not in the diff"},
                {"path": "gone.txt", "start_line": 1, "text": "not in the diff either"},
                {"path": "keep.txt", "start_line": 90, "text": "past the end"},
            ]}),
        )
        .unwrap_err();
    assert_eq!(kind(&refused), "invalid", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("comment 2 (missing.txt): the file is not in the branch diff against main"), "{message}");
    assert!(message.contains("comment 3 (gone.txt): the file is not in the branch diff against main"), "{message}");
    assert!(message.contains("comment 4 (keep.txt): L90 is not a run of rows"), "a file problem does not hide a line problem: {message}");
    assert!(!message.contains("comment 1"), "{message}");

    let pure =
        conn.call("review.put", json!({"session": id, "comments": [{"path": "keep.txt", "start_line": 0, "text": "no line 0"}, {"path": "keep.txt", "start_line": 2, "text": ""}]})).unwrap_err();
    assert_eq!(kind(&pure), "invalid", "{pure}");
    assert_eq!(pure["message"], "comment 1 (keep.txt): lines start at 1\ncomment 2 (keep.txt): a comment needs text");

    let rows = conn
        .call(
            "review.put",
            json!({"session": id, "summary": "s", "comments": [
                {"path": "keep.txt", "start_line": 99, "text": "past the end"},
                {"path": "blob.bin", "start_line": 1, "text": "binary has no rows"},
                {"path": "keep.txt", "start_line": 3, "end_line": 1, "text": "backwards"},
                {"path": "keep.txt", "kind": "file", "text": "fine"},
            ]}),
        )
        .unwrap_err();
    let message = rows["message"].as_str().unwrap();
    assert!(message.contains("comment 1 (keep.txt): L99 is not a run of rows in the branch diff"), "{message}");
    assert!(message.contains("comment 2 (blob.bin): git shows no text diff for this file; comment on the whole file with kind file"), "{message}");
    assert!(message.contains("comment 3 (keep.txt): L3-1 is not a run of rows"), "{message}");
    assert!(!message.contains("comment 4"), "{message}");

    let state = conn.call("review.state", json!({"session": id})).unwrap();
    assert_eq!((state["open"].as_array().unwrap().len(), state["unseen"].as_bool()), (0, Some(false)), "nothing was stored: {state}");
}

#[test]
fn review_put_on_the_default_branch_is_refused() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = review_checkout(&h);
    git(Path::new(&folder), &["checkout", "-q", "main"]);
    let view = create(&mut conn, json!({"name": "On main", "path": folder, "agent": "claude"})).unwrap();
    let refused = conn.call("review.put", json!({"session": view["id"], "summary": "s"})).unwrap_err();
    assert_eq!(kind(&refused), "invalid", "{refused}");
    assert!(refused["message"].as_str().unwrap().contains("no branch to compare against main"), "{refused}");
}

#[test]
fn every_put_adds_a_review_with_quoted_rows_and_publishes_review_changed() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let mut sub = h.conn();
    let snapshot = sub.call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    assert_eq!(snapshot["snapshot"]["reviews"], json!([]));

    let comments = json!([
        {"path": "keep.txt", "start_line": 2, "severity": "issue", "text": "why TWO?"},
        {"path": "keep.txt", "start_side": "deletions", "start_line": 2, "end_side": "additions", "end_line": 2, "text": "the whole swap"},
        {"path": "keep.txt", "start_line": 1, "end_line": 3, "text": "context counts", "severity": "note"},
        {"path": "new.txt", "kind": "file", "text": "needs a test"},
    ]);
    let put = conn.call("review.put", json!({"session": id, "author": "reviewer", "summary": "Verdict: REQUEST CHANGES.", "comments": comments})).unwrap();
    assert!(put["id"].as_str().unwrap().starts_with("local/rv-"), "{put}");
    assert_eq!(
        (put["session"].as_str(), put["repo"].as_str(), put["status"].as_str(), put["author"].as_str(), put["author_kind"].as_str()),
        (Some(id.as_str()), Some("hay-kot/ktrlr"), Some("open"), Some("reviewer"), Some("agent"))
    );
    assert_eq!(put["target"]["base"], "branch");
    assert_eq!(put["head"].as_str().unwrap().len(), 40);
    let quotes: Vec<(&str, &str, u64)> = put["comments"].as_array().unwrap().iter().map(|c| (c["quote"].as_str().unwrap(), c["status"].as_str().unwrap(), c["end_line"].as_u64().unwrap())).collect();
    assert_eq!(quotes, [("+TWO", "open", 2), ("-two\n+TWO", "open", 2), (" one\n-two\n+TWO\n three", "open", 3), ("", "open", 0)]);
    assert_eq!(put["comments"][0]["version"].as_str().unwrap().len(), 64, "the version is the file diff's hash");
    assert!(put["comments"][3]["version"].as_str().unwrap().is_empty());
    assert_eq!(put["comments"][0]["severity"], "issue");
    assert_eq!(put["comments"][1]["severity"], "suggestion");

    let event = sub.event_matching(|kind, _| kind == "review.changed");
    assert_eq!(event, json!({"machine": "local", "session": id, "review": put["id"], "open": 4, "unseen": true}));

    let description = "Limits login tries.\n\n```mermaid\nflowchart LR\n  A --> B\n```";
    let second = conn.call("review.put", json!({"session": id, "description": format!("  {description}\n")})).unwrap();
    assert_ne!(second["id"], put["id"]);
    let state = conn.call("review.state", json!({"session": id})).unwrap();
    let ids: Vec<&Value> = state["open"].as_array().unwrap().iter().map(|r| &r["id"]).collect();
    assert_eq!(ids, [&put["id"], &second["id"]], "a later put adds a review, oldest first");
    assert_eq!((state["open"][1]["description"].as_str(), state["open"][1]["summary"].as_str()), (Some(description), Some("")), "a description alone is a review, kept trimmed");
    assert!(state["open"][0].get("description").is_none(), "a review without one leaves it out");
    assert_eq!(state["unseen"], true);

    let snapshot = h.conn().call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    assert_eq!(snapshot["snapshot"]["reviews"], json!([{"machine": "local", "session": id, "open": 4, "unseen": true}]));
}

#[test]
fn a_caller_that_proved_its_session_signs_the_review_and_others_must_name_one() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let token = token_of(&h, &id);

    let anonymous = conn.call("review.put", json!({"summary": "s"})).unwrap_err();
    assert_eq!(kind(&anonymous), "invalid", "{anonymous}");
    let claimed = conn_as(&h, Some(&id), None).call("review.put", json!({"summary": "s"})).unwrap_err();
    assert_eq!(kind(&claimed), "invalid", "a claim without the token is not enough: {claimed}");

    let put = conn_as(&h, Some(&id), Some(&token)).call("review.put", json!({"summary": "from inside", "agent": "someone-else"})).unwrap();
    assert_eq!((put["agent"].as_str(), put["author"].as_str(), put["author_session"].as_str(), put["session"].as_str()), (Some("claude"), Some("claude"), Some(bare(&id)), Some(id.as_str())), "{put}");

    let named = conn.call("review.put", json!({"session": id, "summary": "from outside", "agent": "Pi"})).unwrap();
    assert_eq!((named["agent"].as_str(), named["author"].as_str(), named.get("author_session")), (Some("pi"), Some("pi"), None), "{named}");
}

#[test]
fn dismiss_and_clear_change_a_status_and_keep_the_rows() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    let two = json!([{"path": "keep.txt", "start_line": 2, "text": "a"}, {"path": "keep.txt", "start_line": 3, "text": "b"}]);
    let first = conn.call("review.put", json!({"session": id, "author": "claude", "comments": two})).unwrap();
    let second = conn.call("review.put", json!({"session": id, "author": "codex", "comments": [{"path": "new.txt", "kind": "file", "text": "c"}]})).unwrap();
    sub.event_matching(|_, data| data["review"] == second["id"]);

    let state = conn.call("review.dismiss", json!({"session": id, "comment": first["comments"][0]["id"]})).unwrap();
    assert_eq!(state["open"].as_array().unwrap().len(), 2);
    assert_eq!(state["open"][0]["comments"][0]["status"], "dismissed");
    let event = sub.event_matching(|kind, _| kind == "review.changed");
    assert_eq!((event["open"].as_u64(), event["review"].clone()), (Some(2), Value::Null));

    let state = conn.call("review.dismiss", json!({"session": id, "review": second["id"]})).unwrap();
    assert_eq!(state["open"].as_array().unwrap().len(), 1);
    assert_eq!(sub.event_matching(|kind, _| kind == "review.changed")["review"], second["id"]);

    let cleared = conn.call("review.clear", json!({"session": id, "author": "claude"})).unwrap();
    assert_eq!((cleared["cleared"].as_u64(), cleared["session"].as_str(), cleared["machine"].as_str()), (Some(1), Some(id.as_str()), Some("local")));
    assert_eq!(sub.event_matching(|kind, _| kind == "review.changed")["open"], 0);
    assert_eq!(conn.call("review.clear", json!({"session": id})).unwrap()["cleared"], 0);

    let history = conn.call("review.list", json!({"session": id})).unwrap();
    let rows: Vec<(&str, &str)> = history["reviews"].as_array().unwrap().iter().map(|r| (r["author"].as_str().unwrap(), r["status"].as_str().unwrap())).collect();
    assert_eq!(rows, [("codex", "dismissed"), ("claude", "dismissed")], "newest first, nothing deleted: {history}");

    let missing = conn.call("review.dismiss", json!({"session": id, "comment": "rc-nope0000"})).unwrap_err();
    assert_eq!(kind(&missing), "not_found", "{missing}");
    assert_eq!(kind(&conn.call("review.dismiss", json!({"session": id})).unwrap_err()), "invalid");
}

/// t-zlf794du: a session's checkout that switched branches kept showing the description a review wrote on the first one.
#[test]
fn a_description_follows_the_checkouts_branch_says_where_its_commit_stands_and_clears() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = review_checkout(&h);
    let id = create(&mut conn, json!({"name": "Reviewed", "path": folder, "agent": "claude"})).unwrap()["id"].as_str().unwrap().to_owned();
    let git = |args: &[&str]| {
        let status = Command::new("git").arg("-C").arg(&folder).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).status().unwrap();
        assert!(status.success(), "git {args:?}");
    };
    let described = |conn: &mut Conn| conn.call("review.state", json!({"session": id})).unwrap()["description"].clone();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    // The state read never runs git: a pair of commits it has not seen reads unknown until the worker's review.changed.
    let standing = |conn: &mut Conn, sub: &mut Conn| loop {
        let standing = described(conn)["standing"].clone();
        if standing != json!({"at": "unknown"}) {
            return standing;
        }
        sub.event_matching(|kind, data| kind == "review.changed" && data["session"] == id);
    };

    let put = conn.call("review.put", json!({"session": id, "description": "Changes keep.txt."})).unwrap();
    let shown = described(&mut conn);
    assert_eq!((&shown["review"], shown["branch"].as_str(), &shown["standing"]), (&put["id"], Some("feature"), &json!({"at": "head"})), "{shown}");

    std::fs::write(
        Path::new(&folder).join("more.txt"),
        "x
",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "more"]);
    assert_eq!(standing(&mut conn, &mut sub), json!({"at": "behind", "commits": 1}));
    assert_eq!(described(&mut conn)["standing"], json!({"at": "behind", "commits": 1}), "a warm pair reads at once");

    git(&["commit", "-q", "--amend", "-m", "more, amended"]);
    git(&["reset", "-q", "--hard", "HEAD~1"]);
    git(&["commit", "-q", "--amend", "-m", "change, amended"]);
    assert_eq!(standing(&mut conn, &mut sub), json!({"at": "elsewhere"}), "a rewritten branch no longer has the commit");

    git(&["checkout", "-q", "-b", "other", "main"]);
    assert_eq!(described(&mut conn), Value::Null, "another branch of the same session has no description");
    git(&["checkout", "-q", "feature"]);
    assert_eq!(described(&mut conn)["review"], put["id"]);

    let state = conn.call("review.clear_description", json!({"session": id})).unwrap();
    assert!(state.get("description").is_none(), "{state}");
    assert_eq!(described(&mut conn), Value::Null);
    let history = conn.call("review.list", json!({"session": id})).unwrap();
    assert_eq!(history["reviews"][0]["description"], "Changes keep.txt.", "the text stays in the history: {history}");
}

#[test]
fn seen_clears_unseen_and_announces_it_once() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    let put = conn.call("review.put", json!({"session": id, "author": "claude", "comments": [{"path": "keep.txt", "start_line": 2, "text": "a"}]})).unwrap();
    sub.event_matching(|_, data| data["review"] == put["id"]);

    let state = conn.call("review.seen", json!({"session": id})).unwrap();
    assert_eq!((state["unseen"].as_bool(), state["open"].as_array().unwrap().len()), (Some(false), 1), "{state}");
    let event = sub.event_matching(|kind, _| kind == "review.changed");
    assert_eq!((event["open"].as_u64(), event["unseen"].as_bool()), (Some(1), Some(false)));

    conn.call("review.seen", json!({"session": id})).unwrap();
    conn.call("review.dismiss", json!({"session": id, "review": put["id"]})).unwrap();
    let next = sub.event_matching(|kind, _| kind == "review.changed");
    assert_eq!(next["review"], put["id"], "a second seen announced nothing: {next}");
    assert_eq!(kind(&conn.call("review.seen", json!({"session": "nope"})).unwrap_err()), "not_found");
}

#[test]
fn reviews_stay_listable_by_repo_after_the_session_is_deleted() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let put = conn.call("review.put", json!({"session": id, "author": "claude", "comments": [{"path": "keep.txt", "start_line": 2, "text": "a"}]})).unwrap();
    conn.call("review.dismiss", json!({"session": id, "review": put["id"]})).unwrap();
    assert_eq!(kind(&conn.call("review.list", json!({})).unwrap_err()), "invalid", "a list names a session or a repo");

    conn.call("session.delete", json!({"session": id, "force": true})).unwrap();
    let history = conn.call("review.list", json!({"repo": "hay-kot/ktrlr", "status": ["dismissed"]})).unwrap();
    assert_eq!(history["reviews"].as_array().unwrap().len(), 1, "{history}");
    assert_eq!(history["reviews"][0]["comments"].as_array().unwrap().len(), 1);
    assert_eq!(history["machines"][0]["name"], "local");
    assert!(conn.call("review.list", json!({"repo": "hay-kot/ktrlr", "status": ["open"]})).unwrap()["reviews"].as_array().unwrap().is_empty());
    assert_eq!(kind(&conn.call("review.state", json!({"session": id})).unwrap_err()), "not_found", "a deleted session has no state");
    let snapshot = h.conn().call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    assert_eq!(snapshot["snapshot"]["reviews"], json!([]));
}

#[test]
fn a_person_comments_replies_and_sends_the_review_to_the_agent() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    let put = conn.call("review.put", json!({"session": id, "author": "claude", "comments": [{"path": "keep.txt", "start_line": 2, "severity": "issue", "text": "why TWO?"}]})).unwrap();
    let agent_comment = put["comments"][0]["id"].clone();
    sub.event_matching(|_, data| data["review"] == put["id"]);

    let files = conn.call("diff.files", json!({"session": id, "paths": ["keep.txt"]})).unwrap();
    let version = files["files"][0]["version"].clone();
    let state = conn.call("review.comment", json!({"session": id, "path": "keep.txt", "start_line": 1, "end_line": 2, "version": version, "text": " keep the case "})).unwrap();
    let draft = &state["draft"];
    assert!(draft["id"].as_str().unwrap().starts_with("local/rv-"), "{state}");
    assert_eq!((draft["status"].as_str(), draft["author_kind"].as_str(), draft["target"]["base"].as_str()), (Some("draft"), Some("human"), Some("branch")), "{state}");
    let mine = &draft["comments"][0];
    assert!(mine["id"].as_str().unwrap().starts_with("local/rc-"), "{state}");
    assert_eq!((mine["quote"].as_str(), mine["text"].as_str(), mine["version"].clone()), (Some(" one\n-two\n+TWO"), Some("keep the case"), version.clone()));
    assert_eq!(mine["target"]["base"], "branch");
    assert_eq!(state["open"].as_array().unwrap().len(), 1, "the agent review stays open beside the draft");
    sub.event_matching(|kind, data| kind == "review.changed" && data["session"] == json!(id));

    let mine_id = mine["id"].clone();
    conn.call("review.comment", json!({"session": id, "kind": "file", "path": "new.txt", "text": "needs a test"})).unwrap();
    conn.call("review.comment", json!({"session": id, "kind": "review", "text": "nice work otherwise"})).unwrap();
    let replied = conn.call("review.comment", json!({"session": id, "parent": agent_comment, "text": "agreed"})).unwrap();
    let reply = replied["draft"]["comments"].as_array().unwrap().last().unwrap().clone();
    assert_eq!((reply["parent"].clone(), reply["path"].as_str(), reply["start_line"].as_u64()), (agent_comment.clone(), Some("keep.txt"), Some(2)), "a reply takes the comment's lines");
    let extra = conn.call("review.comment", json!({"session": id, "kind": "review", "text": "on second thought"})).unwrap();
    let extra_id = extra["draft"]["comments"].as_array().unwrap().last().unwrap()["id"].clone();
    let state = conn.call("review.uncomment", json!({"session": id, "comment": extra_id})).unwrap();
    assert_eq!(state["draft"]["comments"].as_array().unwrap().len(), 4);
    let edited = conn.call("review.comment", json!({"session": id, "id": mine_id, "text": "keep the lower case"})).unwrap();
    assert_eq!(edited["draft"]["comments"][0]["text"], "keep the lower case");

    let moved = conn.call("review.comment", json!({"session": id, "path": "keep.txt", "start_line": 2, "version": "an older read", "text": "x"})).unwrap_err();
    assert_eq!(kind(&moved), "conflict", "{moved}");
    let outside = conn.call("review.comment", json!({"session": id, "path": "nope.txt", "start_line": 1, "text": "x"})).unwrap_err();
    assert_eq!(kind(&outside), "invalid", "{outside}");
    let no_row = conn.call("review.comment", json!({"session": id, "path": "keep.txt", "start_line": 90, "text": "x"})).unwrap_err();
    assert!(no_row["message"].as_str().unwrap().contains("L90 of keep.txt is not a run of rows"), "{no_row}");
    let missing = conn.call("review.comment", json!({"session": id, "parent": "rc-nope0000", "text": "x"})).unwrap_err();
    assert_eq!(kind(&missing), "not_found", "{missing}");

    let sent = conn.call("review.send", json!({"session": id, "note": "Please fix these."})).unwrap();
    assert_eq!((sent["machine"].as_str(), sent["session"].as_str(), sent["sent"].as_u64()), (Some("local"), Some(id.as_str()), Some(5)), "{sent}");
    let text = sent["text"].as_str().unwrap();
    assert!(text.starts_with("# Code Review Feedback\n\nI reviewed the changes in this session and have 5 pieces of feedback:"), "{text}");
    assert!(text.contains("## Overall\n> Please fix these.\n\n> nice work otherwise\n"), "{text}");
    assert!(text.contains("keep.txt (lines 1-2)\n```\n one\n-two\n+TWO\n```\n> keep the lower case\n"), "{text}");
    assert!(text.contains("keep.txt (line 2)\n```\n+TWO\n```\n> claude (issue): why TWO?\n>\n> My reply: agreed\n"), "{text}");
    assert!(text.contains("new.txt (whole file)\n> needs a test\n"), "{text}");
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    assert_eq!(sent["address"].as_str(), Some(agent.address.as_str()));
    assert_eq!(h.fake.core.lock().unwrap().sent.last().cloned(), Some((agent.address.clone(), text.to_owned())), "typed through session.send's path");
    sub.event_matching(|kind, data| kind == "review.changed" && data["open"] == 0);

    let after = conn.call("review.state", json!({"session": id})).unwrap();
    assert_eq!((after["draft"].clone(), after["open"].as_array().unwrap().len()), (Value::Null, 0), "{after}");
    let history = conn.call("review.list", json!({"session": id, "status": ["sent"]})).unwrap();
    let rows: Vec<(&str, usize)> = history["reviews"].as_array().unwrap().iter().map(|r| (r["author_kind"].as_str().unwrap(), r["comments"].as_array().unwrap().len())).collect();
    assert_eq!(rows.len(), 2, "{history}");
    assert!(rows.contains(&("human", 4)) && rows.contains(&("agent", 1)), "{history}");
    let nothing = conn.call("review.send", json!({"session": id})).unwrap_err();
    assert_eq!(kind(&nothing), "invalid", "{nothing}");
}

#[test]
fn a_diff_read_after_an_outside_edit_shows_the_edit_once_diff_changed_says_so() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = review_checkout_with(&h, &[("notes.txt", "first\n")], |work| std::fs::write(work.join("notes.txt"), "second\n").unwrap());
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let id = create_id(&mut conn, json!({"name": "Edited", "path": folder, "agent": "claude"}));
    // The poll's first read of a checkout only records its fingerprint; diff.changed goes out when a later read moves it.
    // Once it has one, a read is kept for that fingerprint.
    sub.event_matching(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && !data["git"].is_null());
    let files = |conn: &mut Conn| conn.call("diff.files", json!({"session": id, "paths": ["notes.txt"]})).unwrap().to_string();
    let before = files(&mut conn);
    assert!(before.contains("second") && !before.contains("third"), "{before}");
    assert_eq!(files(&mut conn), before, "an unchanged checkout reads the same");

    std::fs::write(std::path::Path::new(&folder).join("notes.txt"), "third and longer\n").unwrap();
    sub.event_matching(|kind, data| kind == "diff.changed" && data["session"].as_str().is_some_and(|session| id.ends_with(session)));
    let after = files(&mut conn);
    assert!(after.contains("third and longer"), "the read after diff.changed has the edit: {after}");
}

#[test]
fn a_file_comment_fits_binary_deleted_and_renamed_files_and_goes_out_by_path() {
    let h = Harness::start();
    let mut conn = h.conn();
    let moved = "alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\n";
    let folder = review_checkout_with(&h, &[("dropped.txt", "x\ny\n"), ("moved.txt", moved)], |work| {
        std::fs::remove_file(work.join("dropped.txt")).unwrap();
        std::fs::remove_file(work.join("moved.txt")).unwrap();
        std::fs::write(work.join("renamed.txt"), moved.replace("zeta", "ZETA")).unwrap();
    });
    let id = create_id(&mut conn, json!({"name": "Reviewed", "path": folder, "agent": "claude"}));
    let changes = conn.call("diff.changes", json!({"session": id})).unwrap();
    let renamed = changes["files"].as_array().unwrap().iter().find(|f| f["path"] == "renamed.txt").cloned().unwrap_or_default();
    assert_eq!((renamed["status"].as_str(), renamed["old_path"].as_str()), (Some("renamed"), Some("moved.txt")), "{changes}");

    let files = conn.call("diff.files", json!({"session": id, "paths": ["blob.bin", "dropped.txt", "renamed.txt"]})).unwrap();
    let version = |path: &str| files["files"].as_array().unwrap().iter().find(|f| f["path"] == path).unwrap()["version"].as_str().unwrap().to_owned();
    assert_eq!(version("blob.bin"), "", "a binary file has no text diff, so no version: {files}");
    for (path, text) in [("blob.bin", "binary: check it in with LFS"), ("dropped.txt", "still read by the build"), ("renamed.txt", "keep the old name")] {
        let state = conn.call("review.comment", json!({"session": id, "kind": "file", "path": path, "version": version(path), "text": text})).unwrap();
        let mine = state["draft"]["comments"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((mine["kind"].as_str(), mine["path"].as_str(), mine["start_line"].as_u64(), mine["quote"].as_str()), (Some("file"), Some(path), Some(0), Some("")), "{state}");
    }
    let old_name = conn.call("review.comment", json!({"session": id, "kind": "file", "path": "moved.txt", "text": "x"})).unwrap_err();
    assert_eq!(kind(&old_name), "invalid", "a rename is anchored to its new path: {old_name}");

    let state = conn.call("review.state", json!({"session": id})).unwrap();
    let blob = state["draft"]["comments"][0]["id"].clone();
    let edited = conn.call("review.comment", json!({"session": id, "id": blob, "text": "binary: use LFS"})).unwrap();
    assert_eq!(edited["draft"]["comments"][0]["text"], "binary: use LFS");

    let sent = conn.call("review.send", json!({"session": id})).unwrap();
    let text = sent["text"].as_str().unwrap();
    for line in ["blob.bin (whole file)\n> binary: use LFS\n", "dropped.txt (whole file)\n> still read by the build\n", "renamed.txt (whole file)\n> keep the old name\n"] {
        assert!(text.contains(line), "{line:?} in {text}");
    }
}

#[test]
fn an_agent_reply_brings_a_sent_comment_back_and_the_next_send_holds_the_whole_thread() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    let bare = id.trim_start_matches("local/");
    let put = conn.call("review.put", json!({"session": id, "author": "claude", "comments": [{"path": "keep.txt", "start_line": 2, "severity": "issue", "text": "why TWO?"}]})).unwrap();
    let root = put["comments"][0]["id"].clone();
    conn.call("review.comment", json!({"session": id, "parent": root, "text": "it is the retry count"})).unwrap();
    let first = conn.call("review.send", json!({"session": id})).unwrap();
    let text = first["text"].as_str().unwrap();
    assert!(text.contains(&format!("> Reply with: ktrl review reply {bare} --comment {} --text", root.as_str().unwrap().trim_start_matches("local/"))), "{text}");
    assert_eq!(conn.call("review.state", json!({"session": id})).unwrap()["open"].as_array().unwrap().len(), 0, "the sent comment left the pane");

    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    let state = conn.call("review.reply", json!({"session": id, "comment": root, "text": " it is a constant now "})).unwrap();
    sub.event_matching(|kind, data| kind == "review.changed" && data["review"] == put["id"] && data["open"] == 1);
    assert_eq!((state["open"].as_array().unwrap().len(), state["open"][0]["comments"].as_array().unwrap().len(), state["open"][0]["comments"][0]["status"].as_str()), (1, 1, Some("open")), "{state}");
    let replies: Vec<(&str, &str, &str)> =
        state["replies"].as_array().unwrap().iter().map(|r| (r["author_kind"].as_str().unwrap(), r["status"].as_str().unwrap(), r["text"].as_str().unwrap())).collect();
    assert_eq!(replies, [("human", "sent", "it is the retry count"), ("agent", "open", "it is a constant now")], "{state}");
    assert_eq!(state["replies"][1]["parent"], root);
    assert!(state["replies"][1]["created_at"].is_string(), "{state}");

    let missing = conn.call("review.reply", json!({"session": id, "comment": "rc-nope0000", "text": "x"})).unwrap_err();
    assert_eq!(kind(&missing), "not_found", "{missing}");
    let nested = conn.call("review.reply", json!({"session": id, "comment": state["replies"][1]["id"], "text": "x"})).unwrap_err();
    assert_eq!(kind(&nested), "invalid", "{nested}");

    conn.call("review.comment", json!({"session": id, "parent": root, "text": "thanks"})).unwrap();
    let second = conn.call("review.send", json!({"session": id})).unwrap();
    assert_eq!(second["sent"], 1);
    let text = second["text"].as_str().unwrap();
    assert!(text.contains("> claude (issue): why TWO?\n>\n> My reply: it is the retry count\n>\n> claude replied: it is a constant now\n>\n> My reply: thanks\n>\n> Reply with: "), "{text}");
    let after = conn.call("review.state", json!({"session": id})).unwrap();
    assert_eq!((after["open"].as_array().unwrap().len(), after["draft"].clone()), (0, Value::Null), "{after}");
}

#[test]
fn a_send_that_cannot_type_changes_nothing_and_hands_back_the_text() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = reviewed_session(&h, &mut conn);
    conn.call("review.comment", json!({"session": id, "kind": "review", "text": "split this up"})).unwrap();

    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    h.fake.core.lock().unwrap().terminals.get_mut(&agent.address).unwrap().status = Some(Status { state: "blocked".into(), ..Status::default() });
    let blocked = conn.call("review.send", json!({"session": id})).unwrap_err();
    assert_eq!(kind(&blocked), "conflict", "{blocked}");
    assert!(blocked["message"].as_str().unwrap().contains("waiting on a prompt"), "{blocked}");
    assert!(blocked["data"]["detail"]["text"].as_str().unwrap().contains("> split this up"), "{blocked}");

    let refused = conn.call("review.send", json!({"session": id, "terminal": "nope"})).unwrap_err();
    assert_eq!(kind(&refused), "not_found", "{refused}");
    assert!(refused["data"]["detail"]["text"].as_str().unwrap().starts_with("# Code Review Feedback"), "{refused}");
    assert!(h.fake.core.lock().unwrap().sent.is_empty(), "nothing typed");
    let state = conn.call("review.state", json!({"session": id})).unwrap();
    assert_eq!(state["draft"]["comments"][0]["status"], "open", "the draft is kept: {state}");

    let chat = create(&mut conn, json!({"name": "Notes", "path": h.folder("chat"), "agent": "claude"})).unwrap();
    let sent = conn.call("review.send", json!({"session": id, "to": chat["id"]})).unwrap();
    let chat_agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent" && t.address != agent.address).unwrap();
    assert_eq!(sent["address"].as_str(), Some(chat_agent.address.as_str()), "the text goes to the other session's agent: {sent}");
    assert_eq!(conn.call("review.state", json!({"session": id})).unwrap()["draft"], Value::Null);
}

// ---- inbox ---------------------------------------------------------------------

fn work_workflow(inbox: &str) -> String {
    format!(
        "name: Work\nnodes:\n  - id: prs\n    type: github\n    query: \"is:open is:pr author:@me\"\n    limit: 30\n  - id: mine\n    type: deliver\n    inbox: {inbox}\nwires:\n  - {{ from: prs, to: mine }}\n"
    )
}

/// Makes an inbox through the op and answers its bare generated id.
fn new_inbox(conn: &mut Conn, title: &str) -> String {
    let made = conn.call("inbox.create", json!({"title": title})).unwrap();
    made["id"].as_str().unwrap().strip_prefix("local/").unwrap().to_owned()
}

/// Makes the inbox `work` delivers to and writes the workflow that fills it; answers the inbox id.
fn start_work(h: &Harness, conn: &mut Conn) -> String {
    let mine = new_inbox(conn, "My PRs");
    write_workflow(h, "work", &work_workflow(&mine));
    mine
}

fn search_answer(nodes: &[(u32, &str, &str)]) -> String {
    let nodes: Vec<Value> = nodes
        .iter()
        .map(|(num, title, updated)| {
            json!({"__typename": "PullRequest", "number": num, "title": title, "url": format!("https://github.com/acme/app/pull/{num}"), "state": "OPEN", "isDraft": false, "updatedAt": updated,
            "additions": 4, "deletions": 1, "headRefName": format!("feat/{num}"), "reviewDecision": "REVIEW_REQUIRED", "author": {"login": "hay"}, "repository": {"nameWithOwner": "acme/app"},
            "labels": {"nodes": [{"name": "inbox"}]}, "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "PENDING"}}}]}})
        })
        .collect();
    search_data(nodes)
}

/// A batched search answer that gives `nodes`, one page, to each alias a request can carry.
fn search_data(nodes: Vec<Value>) -> String {
    let page = json!({"pageInfo": {"endCursor": null, "hasNextPage": false}, "nodes": nodes});
    json!({"data": {"s0": page, "s1": page}}).to_string()
}

/// A `gh` that logs its arguments to `gh-args.log` and one line per call to `gh-calls.log` (`search` or `lookup`), and prints
/// `gh-answer.json` of the data home, after `gh-head` (a status line and headers) if there is one, or fails while `gh-fail` exists
/// there. A search exits with the code in `gh-exit`, if any.
fn fake_search_gh(h: &Harness, answer: &str) {
    let path = h.paths.data_home.join("fake-gh");
    // Both logs are written after every input file is read: a test that waits for a logged call and then changes an input must
    // reach the next call, never this one.
    let script = r#"#!/bin/sh
d=$(dirname "$0")
[ "$GH_PROMPT_DISABLED" = 1 ] || exit 9
out=$(mktemp)
kind=""
answer() {
  if [ -f "$d/gh-fail" ]; then echo 'HTTP 401: Bad credentials' >&2; return 1; fi
  case "$*" in *latestReviews*) kind=detail; cat "$d/gh-detail.json"; return 0;; esac
  case "$*" in *issueOrPullRequest*) kind=lookup; if [ -f "$d/gh-lookup.json" ]; then cat "$d/gh-lookup.json"; else echo '{"data":{}}'; fi; return 0;; esac
  kind=search
  [ -f "$d/gh-head" ] && cat "$d/gh-head"
  cat "$d/gh-answer.json"
  return $(cat "$d/gh-exit" 2>/dev/null || echo 0)
}
answer "$@" > "$out"
code=$?
echo "$*" >> "$d/gh-args.log"
[ -n "$kind" ] && echo "$kind" >> "$d/gh-calls.log"
cat "$out"
rm -f "$out"
exit $code
"#;
    executable(&path, script);
    set_search_answer(h, answer);
}

fn set_search_answer(h: &Harness, answer: &str) {
    std::fs::write(h.paths.data_home.join("gh-answer.json"), answer).unwrap();
}

/// The `gh` calls since the last call of this, as (searches, lookups).
fn take_gh_calls(h: &Harness) -> (usize, usize) {
    let log = h.paths.data_home.join("gh-calls.log");
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    std::fs::remove_file(&log).ok();
    (text.lines().filter(|line| *line == "search").count(), text.lines().filter(|line| *line == "lookup").count())
}

fn workflow_into(name: &str, query: &str, inbox: &str) -> String {
    format!("name: {name}\nnodes:\n  - id: prs\n    type: github\n    query: \"{query}\"\n  - id: mine\n    type: deliver\n    inbox: {inbox}\nwires:\n  - {{ from: prs, to: mine }}\n")
}

/// Writes a workflow file by hand, switched on here first: a workflow that arrives without an op of this machine starts off.
fn write_workflow(h: &Harness, id: &str, text: &str) {
    switch_jobs(&h.paths.config_home, &[(&format!("workflow:personal:{id}"), true)]);
    let folder = personal(&h.paths.config_home).join("workflows");
    std::fs::create_dir_all(&folder).unwrap();
    // Written aside and renamed in, as workflow.put does: a watcher that reads a half-written file sends a
    // config.invalid that a test can take for the one it waits on (t-9p9n6jj7).
    let aside = folder.join(format!(".{id}.yaml.test.tmp"));
    std::fs::write(&aside, text).unwrap();
    std::fs::rename(&aside, folder.join(format!("{id}.yaml"))).unwrap();
}

fn workflow_file(h: &Harness, stem: &str) -> PathBuf {
    personal(&h.paths.config_home).join("workflows").join(format!("{stem}.yaml"))
}

fn sources(conn: &mut Conn) -> Value {
    conn.call("workflow.list", json!({})).unwrap()["sources"].clone()
}

fn item_titles(conn: &mut Conn, inbox: &str) -> Vec<String> {
    let listed = conn.call("inbox_item.list", json!({"inbox": inbox})).unwrap();
    listed["items"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn a_workflow_file_fills_its_inbox_from_a_gh_search_and_a_bad_edit_keeps_the_last_good_workflow() {
    let h = Harness::start();
    fake_search_gh(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z"), (8, "Fix poll", "2026-12-05T11:00:00Z")]));
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["inbox", "config"]})).unwrap();

    let folder = conn.call("inbox_folder.create", json!({"name": "Pull requests"})).unwrap();
    assert!(folder["id"].as_str().unwrap().starts_with("local/fo-"), "{folder}");
    let made = conn.call("inbox.create", json!({"title": "My PRs", "folder": folder["id"]})).unwrap();
    let qualified = made["id"].as_str().unwrap().to_owned();
    assert!(qualified.starts_with("local/in-") && qualified.len() == "local/in-".len() + 8, "{made}");
    let mine = qualified.strip_prefix("local/").unwrap().to_owned();
    write_workflow(&h, "work", &work_workflow(&mine));
    sub.event_matching(|kind, data| kind == "workflow.changed" && data["workflow"] == "local/personal:work" && data["error"].is_null());
    let changed = sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == qualified.as_str() && data["open"] == 2);
    assert_eq!((changed["machine"].clone(), changed["unread"].clone()), (json!("local"), json!(2)), "{changed}");

    let listed = conn.call("inbox.list", json!({})).unwrap();
    assert_eq!(listed["machines"][0]["name"], "local");
    assert_eq!(
        listed["inboxes"],
        json!([{"id": qualified, "machine": "local", "title": "My PRs", "folder": folder["id"], "position": 0, "unread": 2, "open": 2, "tags": [], "folder_tags": []}]),
        "{listed}"
    );
    assert_eq!(listed["folders"][0]["name"], "Pull requests");
    let workflows = conn.call("workflow.list", json!({})).unwrap();
    assert_eq!(
        workflows["workflows"],
        json!([{"id": "local/personal:work", "machine": "local", "title": "Work", "error": null, "job": "workflow:personal:work", "on": true, "new": false, "tags": []}])
    );
    let source = &workflows["sources"][0];
    assert_eq!((source["id"].as_str(), source["kind"].as_str(), source["error"].clone()), (Some("local/personal:work/prs"), Some("github"), Value::Null), "{workflows}");
    assert!(source["last_poll_at"].as_i64().unwrap() > 0);
    assert_eq!((workflows["sources"][1]["kind"].as_str(), workflows["sources"][1]["error"].clone()), (Some("deliver"), Value::Null));

    let args = std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).unwrap();
    assert!(args.starts_with("api -i graphql -f query=") && args.contains("q0=is:open is:pr author:@me sort:updated-desc") && args.contains("first: 25"), "{args}");

    let items = conn.call("inbox_item.list", json!({"inbox": mine})).unwrap();
    let rows = items["items"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Fix poll", "Add inbox"], "newest first");
    let first = &rows[0];
    let id = first["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("local/i-") && first["unread"] == true && first["machine"] == "local" && first["kind"] == "pr" && first["state"] == "open", "{first}");
    assert_eq!(first["payload"]["id"], "acme/app#8");
    assert_eq!((first["payload"]["ci"].as_str(), first["payload"]["review"].as_str(), first["payload"]["branch"].as_str()), (Some("pending"), Some("review_required"), Some("feat/8")));
    assert_eq!(items["next"], Value::Null);
    assert_eq!(first["tags"], json!([]), "{first}");
    conn.call("tag.set", json!({"kind": "inbox", "id": qualified, "tags": ["work"]})).unwrap();
    conn.call("tag.set", json!({"kind": "folder", "id": folder["id"], "tags": ["prs", "WORK"]})).unwrap();
    conn.call("tag.set", json!({"kind": "repo", "id": "ACME/app", "tags": ["project/app"]})).unwrap();
    conn.call("tag.set", json!({"kind": "repo", "id": "acme/other", "tags": ["elsewhere"]})).unwrap();
    let tagged = conn.call("inbox_item.list", json!({"inbox": mine})).unwrap();
    assert_eq!(tagged["items"][0]["tags"], json!(["work", "prs", "project/app"]), "an item carries its inbox's, folder's and repository's tags, once each: {tagged}");
    let paged = conn.call("inbox_item.list", json!({"inbox": mine, "limit": 1})).unwrap();
    assert_eq!((paged["items"].as_array().unwrap().len(), paged["next"].is_string()), (1, true));
    let rest = conn.call("inbox_item.list", json!({"inbox": mine, "limit": 1, "before": paged["next"]})).unwrap();
    assert_eq!((rest["items"][0]["title"].as_str(), rest["next"].clone()), (Some("Add inbox"), Value::Null));

    // Both forms of the id reach the same item, and the item names its inboxes.
    for form in [id.clone(), id.strip_prefix("local/").unwrap().to_owned()] {
        let shown = conn.call("inbox_item.show", json!({"item": form})).unwrap();
        assert_eq!((shown["id"].as_str(), shown["inboxes"].clone(), shown["key_id"].as_str()), (Some(id.as_str()), json!([qualified]), Some("acme/app#8")), "{shown}");
    }
    assert_eq!(kind(&conn.call("inbox_item.show", json!({"item": "i-nothere0"})).unwrap_err()), "not_found");

    // A client that subscribes later gets the counts in its snapshot.
    let late = h.conn().call("events.subscribe", json!({"topics": ["inbox"]})).unwrap();
    assert_eq!(late["snapshot"]["inbox"], json!([{"machine": "local", "inbox": qualified, "unread": 2, "open": 2}]));

    let seen = conn.call("inbox.seen", json!({"inbox": mine})).unwrap();
    assert_eq!((seen["unread"].clone(), seen["open"].clone()), (json!(0), json!(2)), "{seen}");
    sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == qualified.as_str() && data["unread"] == 0);
    assert_eq!(kind(&conn.call("inbox.seen", json!({"inbox": "in-nowhere0"})).unwrap_err()), "not_found");
    let earlier = conn.call("inbox.seen", json!({"inbox": mine, "up_to": 1_796_464_800_000_i64})).unwrap();
    assert_eq!(earlier["unread"], 1, "a mark before the newer item makes it unread again: {earlier}");

    // A bad edit keeps the last good workflow, writes the error beside the file and says so on the config topic.
    write_workflow(&h, "work", "nodes:\n  - {id: prs, type: bogus}\n");
    let invalid = sub.event_matching(|kind, data| kind == "config.invalid" && data["file"] == workflow_file(&h, "work").to_str().unwrap());
    assert!(invalid["error"].as_str().unwrap().contains("bogus"), "{invalid}");
    let error_file = h.paths.data_home.join("workflows/personal--work.error");
    assert!(std::fs::read_to_string(&error_file).unwrap().contains("bogus"));
    let listed = conn.call("workflow.list", json!({})).unwrap();
    assert!(listed["workflows"][0]["error"].as_str().unwrap().contains("bogus"), "{listed}");
    assert_eq!((listed["workflows"][0]["title"].as_str(), conn.call("inbox.list", json!({})).unwrap()["inboxes"][0]["open"].clone()), (Some("Work"), json!(2)), "the last good workflow still runs");

    write_workflow(&h, "work", &work_workflow(&mine));
    sub.event_matching(|kind, data| kind == "workflow.changed" && data["workflow"] == "local/personal:work" && data["error"].is_null());
    assert!(!error_file.exists());
    assert_eq!(conn.call("workflow.list", json!({})).unwrap()["workflows"][0]["error"], Value::Null);

    // A poll replaces what the source put in its inboxes: the one that is gone from the search leaves, and a failed poll touches nothing.
    set_search_answer(&h, &search_answer(&[(8, "Fix poll", "2026-12-05T11:00:00Z")]));
    let refreshed = conn.call("workflow.refresh", json!({"inbox": mine})).unwrap();
    assert_eq!(refreshed["sources"], json!(["local/personal:work/prs"]));
    wait_until("the refresh to drop the item that left the search", || item_titles(&mut conn, &mine) == ["Fix poll"]);

    std::fs::write(h.paths.data_home.join("gh-fail"), "").unwrap();
    conn.call("workflow.refresh", json!({"workflow": "personal:work"})).unwrap();
    wait_until("the failed poll to show", || sources(&mut conn)[0]["error"].is_string());
    assert!(sources(&mut conn)[0]["error"].as_str().unwrap().contains("Bad credentials"));
    assert_eq!(item_titles(&mut conn, &mine), ["Fix poll"], "a failed poll leaves the inbox as it was");
    assert_eq!(kind(&conn.call("workflow.refresh", json!({"workflow": "nowhere"})).unwrap_err()), "not_found");

    std::fs::remove_file(h.paths.data_home.join("gh-fail")).unwrap();
    conn.call("workflow.refresh", json!({})).unwrap();
    wait_until("the error to clear", || sources(&mut conn)[0]["error"].is_null());

    // A workflow file that goes leaves the inbox and its items alone.
    std::fs::remove_file(personal(&h.paths.config_home).join("workflows/work.yaml")).unwrap();
    wait_until("the workflow to leave", || conn.call("workflow.list", json!({})).unwrap()["workflows"] == json!([]));
    assert_eq!(item_titles(&mut conn, &mine), ["Fix poll"]);
    assert_eq!(conn.call("inbox.list", json!({})).unwrap()["inboxes"].as_array().unwrap().len(), 1);
}

#[test]
fn a_workflow_that_never_read_lists_with_its_error_and_an_unchanged_poll_publishes_no_item_event() {
    let h = Harness::start();
    fake_search_gh(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z")]));
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["inbox"]})).unwrap();

    write_workflow(&h, "broken", "nodes: [");
    sub.event_matching(|kind, data| kind == "workflow.changed" && data["workflow"] == "local/personal:broken" && data["error"].is_string());
    let listed = conn.call("workflow.list", json!({})).unwrap();
    assert_eq!((listed["workflows"][0]["id"].as_str(), listed["workflows"][0]["error"].is_string(), listed["sources"].clone()), (Some("local/personal:broken"), true, json!([])));

    let mine = start_work(&h, &mut conn);
    sub.event_matching(|kind, data| kind == "inbox.item" && data["inboxes"] == json!([format!("local/{mine}")]));
    conn.call("workflow.refresh", json!({})).unwrap();
    wait_until("a second poll", || std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).unwrap().matches("api -i graphql").count() >= 2);
    sub.set_read_timeout(Duration::from_millis(600));
    let quiet = std::iter::from_fn(|| sub.try_event()).any(|(kind, _)| kind == "inbox.item");
    assert!(!quiet, "a poll that finds nothing new writes and publishes nothing");
}

#[test]
fn an_inbox_key_in_daemon_json_is_refused_like_any_unknown_key() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    let refused = set_config(&h, &mut sub, json!({"inbox": {"home": "box"}}));
    assert!(refused["error"].as_str().unwrap().contains("inbox"), "{refused}");
    assert_eq!(conn.call("inbox.list", json!({})).unwrap()["inboxes"], json!([]), "the last good config keeps running");
}

fn state_answer(prs: &[(u32, &str, &str, &[&str])]) -> String {
    let nodes: Vec<Value> = prs
        .iter()
        .map(|(num, state, updated, labels)| {
            json!({"__typename": "PullRequest", "number": num, "title": format!("PR {num}"), "url": format!("https://github.com/acme/app/pull/{num}"), "state": state, "isDraft": false, "updatedAt": updated,
                "additions": 4, "deletions": 1, "headRefName": format!("feat/{num}"), "reviewDecision": "APPROVED", "author": {"login": "hay"}, "repository": {"nameWithOwner": "acme/app"},
                "labels": {"nodes": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()}, "commits": {"nodes": []}})
        })
        .collect();
    search_data(nodes)
}

fn set_lookup_answer(h: &Harness, states: &[Option<&str>]) {
    let data: serde_json::Map<String, Value> = states.iter().enumerate().map(|(i, state)| (format!("a{i}"), state.map_or(Value::Null, |s| json!({"issueOrPullRequest": {"state": s}})))).collect();
    std::fs::write(h.paths.data_home.join("gh-lookup.json"), json!({"data": data}).to_string()).unwrap();
}

fn open_count(conn: &mut Conn, inbox: &str) -> usize {
    conn.call("inbox_item.list", json!({"inbox": inbox})).map_or(0, |listed| listed["items"].as_array().unwrap().len())
}

fn archived_titles(conn: &mut Conn, inbox: &str) -> Vec<String> {
    let listed = conn.call("inbox_item.list", json!({"inbox": inbox, "archived": true})).unwrap();
    listed["items"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap().to_owned()).collect()
}

fn refresh_and_wait(h: &Harness, conn: &mut Conn, inbox: &str) {
    let before = std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).unwrap().matches("api -i graphql").count();
    conn.call("workflow.refresh", json!({"inbox": inbox})).unwrap();
    wait_until("the poll to finish", || {
        std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).unwrap().matches("api -i graphql").count() > before && sources(conn)[0]["last_poll_at"].is_i64()
    });
}

#[test]
fn a_merged_pr_archives_and_fires_events_and_a_reopened_one_comes_back() {
    let h = Harness::start();
    fake_search_gh(&h, &state_answer(&[(7, "OPEN", "2026-12-05T10:00:00Z", &[])]));
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["inbox"]})).unwrap();
    let mine = start_work(&h, &mut conn);
    sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == format!("local/{mine}") && data["open"] == 1);
    let id = conn.call("inbox_item.list", json!({"inbox": mine})).unwrap()["items"][0]["id"].as_str().unwrap().to_owned();

    set_search_answer(&h, &state_answer(&[(7, "MERGED", "2026-12-05T11:00:00Z", &[])]));
    conn.call("workflow.refresh", json!({})).unwrap();
    let item_event = sub.event_matching(|kind, data| kind == "inbox.item" && data["item"] == id.as_str());
    assert_eq!(item_event["inboxes"], json!([format!("local/{mine}")]));
    let changed = sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == format!("local/{mine}") && data["open"] == 0);
    assert_eq!(changed["unread"], 0, "{changed}");
    assert_eq!(item_titles(&mut conn, &mine), Vec::<String>::new());
    assert_eq!(archived_titles(&mut conn, &mine), ["PR 7"]);
    let shown = conn.call("inbox_item.show", json!({"item": id})).unwrap();
    assert_eq!((shown["archived_actor"].as_str(), shown["archived_reason"].as_str(), shown["archived_at"].is_i64()), (Some("system"), Some("merged"), true), "{shown}");
    let kinds: Vec<&str> = shown["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["merged", "observed"], "newest first: {shown}");
    assert_eq!(shown["events"][0]["transition"], "entered-terminal");
    assert_eq!(conn.call("inbox.list", json!({})).unwrap()["inboxes"][0]["open"], 0);

    set_search_answer(&h, &state_answer(&[(7, "OPEN", "2026-12-05T12:00:00Z", &[])]));
    conn.call("workflow.refresh", json!({})).unwrap();
    sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == format!("local/{mine}") && data["open"] == 1);
    assert_eq!(item_titles(&mut conn, &mine), ["PR 7"]);
    let shown = conn.call("inbox_item.show", json!({"item": id})).unwrap();
    let kinds: Vec<&str> = shown["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!((kinds, shown["archived_at"].clone()), (vec!["reopened", "merged", "observed"], Value::Null), "{shown}");
}

#[test]
fn an_item_the_search_dropped_is_looked_up_so_a_merge_archives_and_an_open_one_leaves() {
    let h = Harness::start();
    fake_search_gh(&h, &state_answer(&[(7, "OPEN", "2026-12-05T10:00:00Z", &[]), (8, "OPEN", "2026-12-05T10:30:00Z", &[]), (9, "OPEN", "2026-12-05T10:45:00Z", &[])]));
    let mut conn = h.conn();
    let mine = start_work(&h, &mut conn);
    wait_until("three items", || open_count(&mut conn, &mine) == 3);

    // The search returns only #9 now. #7 merged, #8 is still open (it no longer matches the query), and the lookup lists them by item id.
    set_search_answer(&h, &state_answer(&[(9, "OPEN", "2026-12-05T10:45:00Z", &[])]));
    set_lookup_answer(&h, &[Some("MERGED"), Some("OPEN")]);
    refresh_and_wait(&h, &mut conn, &mine);
    wait_until("the merge to archive", || archived_titles(&mut conn, &mine) == ["PR 7"]);
    assert_eq!(item_titles(&mut conn, &mine), ["PR 9"], "the open one that left the search leaves the inbox, the archived one keeps its place in the archived list");
    let log = std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).unwrap();
    assert_eq!(log.matches("a0: repository").count(), 1, "one lookup for the whole poll: {log}");

    // An archived item is not looked up again.
    refresh_and_wait(&h, &mut conn, &mine);
    let log = std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).unwrap();
    assert_eq!(log.matches("a0: repository").count(), 1, "{log}");
    assert_eq!(archived_titles(&mut conn, &mine), ["PR 7"]);
}

#[test]
fn a_failed_lookup_keeps_the_items_the_search_dropped() {
    let h = Harness::start();
    fake_search_gh(&h, &state_answer(&[(7, "OPEN", "2026-12-05T10:00:00Z", &[]), (9, "OPEN", "2026-12-05T10:45:00Z", &[])]));
    let mut conn = h.conn();
    let mine = start_work(&h, &mut conn);
    wait_until("two items", || open_count(&mut conn, &mine) == 2);
    set_search_answer(&h, &state_answer(&[(9, "OPEN", "2026-12-05T10:45:00Z", &[])]));
    std::fs::write(h.paths.data_home.join("gh-lookup.json"), "not json").unwrap();
    refresh_and_wait(&h, &mut conn, &mine);
    assert_eq!(item_titles(&mut conn, &mine).len(), 2, "nothing was confirmed, so nothing left");
    set_lookup_answer(&h, &[Some("CLOSED")]);
    refresh_and_wait(&h, &mut conn, &mine);
    wait_until("the close to archive", || archived_titles(&mut conn, &mine) == ["PR 7"]);
    let shown = conn.call("inbox_item.list", json!({"inbox": mine, "archived": true})).unwrap();
    assert_eq!(shown["items"][0]["archived_reason"], "closed");
}

#[test]
fn an_inbox_pull_request_item_answers_its_reviewers_and_checks_and_any_other_item_is_invalid() {
    let h = Harness::start();
    let mut pull = json!({"__typename": "PullRequest", "number": 7, "title": "A PR", "url": "https://github.com/acme/app/pull/7", "state": "OPEN", "isDraft": false, "updatedAt": "2026-12-05T10:00:00Z",
        "additions": 4, "deletions": 1, "headRefName": "feat/7", "reviewDecision": "REVIEW_REQUIRED", "author": {"login": "hay"}, "repository": {"nameWithOwner": "acme/app"},
        "labels": {"nodes": []}, "commits": {"nodes": []}});
    let mut issue = pull.clone();
    issue["__typename"] = json!("Issue");
    issue["number"] = json!(8);
    issue["url"] = json!("https://github.com/acme/app/issues/8");
    pull["number"] = json!(7);
    fake_search_gh(&h, &search_data(vec![pull, issue]));
    let detail = json!({"data": {"repository": {"pullRequest": {
        "latestReviews": {"nodes": [{"author": {"login": "octo"}, "state": "APPROVED"}, {"author": {"login": "zed"}, "state": "CHANGES_REQUESTED"}]},
        "reviewRequests": {"nodes": [{"requestedReviewer": {"__typename": "User", "login": "zed"}}, {"requestedReviewer": {"__typename": "Team", "name": "core"}}]},
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": [
            {"__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://ci/lint"},
            {"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://ci/build"},
            {"__typename": "StatusContext", "context": "deploy", "state": "PENDING", "targetUrl": null},
        ]}}}}]},
    }}}});
    std::fs::write(h.paths.data_home.join("gh-detail.json"), detail.to_string()).unwrap();
    let mut conn = h.conn();
    let mine = start_work(&h, &mut conn);
    wait_until("both items", || item_titles(&mut conn, &mine).len() == 2);
    let items = conn.call("inbox_item.list", json!({"inbox": mine})).unwrap()["items"].clone();
    let id_of = |kind: &str| items.as_array().unwrap().iter().find(|i| i["kind"] == kind).unwrap()["id"].as_str().unwrap().to_owned();
    let (pr, issue) = (id_of("pr"), id_of("issue"));

    let answer = conn.call("inbox_item.pr", json!({"item": pr})).unwrap();
    assert_eq!(answer["id"], pr);
    assert_eq!(answer["machine"], "local");
    assert_eq!(answer["reviewers"], json!([{"login": "octo", "state": "approved"}, {"login": "zed", "state": "requested"}, {"login": "core", "state": "requested"}]));
    assert_eq!(
        answer["checks"],
        json!([
            {"name": "build", "state": "failing", "url": "https://ci/build"},
            {"name": "deploy", "state": "pending", "url": ""},
            {"name": "lint", "state": "passing", "url": "https://ci/lint"},
        ])
    );
    take_gh_calls(&h);
    conn.call("inbox_item.pr", json!({"item": pr})).unwrap();
    let calls = std::fs::read_to_string(h.paths.data_home.join("gh-calls.log")).unwrap_or_default();
    assert_eq!(calls.lines().filter(|line| *line == "detail").count(), 0, "a second ask within a minute is served from the cache");

    let refused = conn.call("inbox_item.pr", json!({"item": issue})).unwrap_err();
    assert_eq!(kind(&refused), "invalid");
    assert!(format!("{refused:?}").contains("is not a GitHub pull request"), "{refused:?}");
    assert_eq!(kind(&conn.call("inbox_item.pr", json!({"item": "i-nothere0"})).unwrap_err()), "not_found");
}

#[test]
fn a_manual_archive_fires_events_stays_through_new_activity_and_unarchive_clears_it() {
    let h = Harness::start();
    fake_search_gh(&h, &state_answer(&[(7, "OPEN", "2026-12-05T10:00:00Z", &[])]));
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["inbox"]})).unwrap();
    let mine = start_work(&h, &mut conn);
    sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == format!("local/{mine}") && data["open"] == 1);
    let id = conn.call("inbox_item.list", json!({"inbox": mine})).unwrap()["items"][0]["id"].as_str().unwrap().to_owned();

    let archived = conn.call("inbox_item.archive", json!({"item": id})).unwrap();
    assert_eq!((archived["archived"].clone(), archived["archived_actor"].as_str(), archived["archived_reason"].as_str()), (json!(true), Some("manual"), Some("manual")), "{archived}");
    sub.event_matching(|kind, data| kind == "inbox.item" && data["item"] == id.as_str());
    sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == format!("local/{mine}") && data["open"] == 0);

    set_search_answer(&h, &state_answer(&[(7, "OPEN", "2026-12-05T13:00:00Z", &["bug"])]));
    refresh_and_wait(&h, &mut conn, &mine);
    wait_until("the new activity to land", || conn.call("inbox_item.show", json!({"item": id})).unwrap()["events"].as_array().unwrap().len() == 2);
    assert_eq!(archived_titles(&mut conn, &mine), ["PR 7"], "activity does not resurface a manual archive");

    let back = conn.call("inbox_item.archive", json!({"item": id, "archived": false})).unwrap();
    assert_eq!((back["archived"].clone(), back["archived_at"].clone()), (json!(false), Value::Null));
    assert_eq!(item_titles(&mut conn, &mine), ["PR 7"]);
    assert_eq!(kind(&conn.call("inbox_item.archive", json!({"item": "i-nothere0"})).unwrap_err()), "not_found");
}

#[test]
fn archived_items_expire_after_ninety_days_on_the_daemons_clock() {
    let h = Harness::start();
    fake_search_gh(&h, &state_answer(&[(7, "OPEN", "2026-12-05T10:00:00Z", &[]), (8, "OPEN", "2026-12-05T10:30:00Z", &[])]));
    let mut conn = h.conn();
    let mine = start_work(&h, &mut conn);
    wait_until("two items", || open_count(&mut conn, &mine) == 2);
    let items = conn.call("inbox_item.list", json!({"inbox": mine})).unwrap();
    let (old, open) = (items["items"][1]["id"].as_str().unwrap().to_owned(), items["items"][0]["id"].as_str().unwrap().to_owned());
    conn.call("inbox_item.archive", json!({"item": old})).unwrap();

    // The archive was stamped with the real time, so the clock moves from there.
    *h.clock.lock().unwrap() = jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_hours(24 * 120)).unwrap().in_tz("UTC").unwrap();
    wait_until("the retention pass to run", || kind_of(conn.call("inbox_item.show", json!({"item": old}))) == Some("not_found".into()));
    assert!(conn.call("inbox_item.show", json!({"item": open})).is_ok(), "an open item is never expired");
}

fn kind_of(result: Result<Value, Value>) -> Option<String> {
    result.err().map(|e| kind(&e).to_owned())
}

#[test]
fn an_inbox_and_a_folder_take_tags_through_the_tag_ops_and_inbox_list_shows_them() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["tags"]})).unwrap();
    let folder = conn.call("inbox_folder.create", json!({"name": "Pull requests"})).unwrap()["id"].as_str().unwrap().to_owned();
    let inbox = conn.call("inbox.create", json!({"title": "Mine", "folder": folder})).unwrap()["id"].as_str().unwrap().to_owned();

    let edited = conn.call("tag.edit", json!({"kind": "inbox", "id": inbox, "add": ["Work", "ui"]})).unwrap();
    assert_eq!((edited["id"].as_str(), edited["tags"].clone()), (Some(inbox.as_str()), json!(["Work", "ui"])), "{edited}");
    let event = sub.event_matching(|kind, data| kind == "tag.changed" && data["kind"] == "inbox");
    assert_eq!((event["id"].as_str(), event["tags"].clone()), (Some(inbox.as_str()), json!(["Work", "ui"])), "{event}");
    let set = conn.call("tag.set", json!({"kind": "folder", "id": folder, "tags": ["team"]})).unwrap();
    assert_eq!((set["id"].as_str(), set["tags"].clone()), (Some(folder.as_str()), json!(["team"])), "{set}");
    let event = sub.event_matching(|kind, data| kind == "tag.changed" && data["kind"] == "folder");
    assert_eq!(event["id"], folder.as_str());

    let listed = conn.call("inbox.list", json!({})).unwrap();
    assert_eq!((listed["inboxes"][0]["tags"].clone(), listed["inboxes"][0]["folder_tags"].clone()), (json!(["Work", "ui"]), json!(["team"])), "{listed}");
    assert_eq!(listed["folders"][0]["tags"], json!(["team"]), "{listed}");
    let counted = conn.call("tag.list", json!({})).unwrap();
    let row = |tag: &str| counted["tags"].as_array().unwrap().iter().find(|r| r["tag"] == tag).cloned().unwrap();
    assert_eq!((row("Work")["inboxes"].clone(), row("team")["folders"].clone(), row("ui")["sessions"].clone()), (json!(1), json!(1), json!(0)), "{counted}");

    for (item_kind, id) in [("inbox", "in-nowhere0"), ("inbox", "nowhere/in-nowhere0"), ("folder", "fo-nowhere0"), ("folder", inbox.as_str())] {
        assert_eq!(kind(&conn.call("tag.edit", json!({"kind": item_kind, "id": id, "add": ["x"]})).unwrap_err()), "not_found", "{item_kind} {id}");
    }

    let late = h.conn().call("events.subscribe", json!({"topics": ["tags"]})).unwrap();
    let mut rows: Vec<(String, String)> = late["snapshot"]["tags"].as_array().unwrap().iter().map(|r| (r["kind"].as_str().unwrap().to_owned(), r["id"].as_str().unwrap().to_owned())).collect();
    rows.sort();
    assert_eq!(rows, [("folder".to_owned(), folder.clone()), ("inbox".to_owned(), inbox.clone())]);

    // The tags go with the inbox and the folder.
    conn.call("inbox.delete", json!({"inbox": inbox})).unwrap();
    conn.call("inbox_folder.delete", json!({"folder": folder})).unwrap();
    assert_eq!(kind(&conn.call("tag.edit", json!({"kind": "inbox", "id": inbox, "add": ["x"]})).unwrap_err()), "not_found");
    assert_eq!(conn.call("tag.list", json!({})).unwrap()["tags"], json!([]));
}

#[test]
fn inbox_and_folder_update_before_reorders_the_siblings() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = |v: &Value| v["id"].as_str().unwrap().to_owned();
    let a = id(&conn.call("inbox_folder.create", json!({"name": "A"})).unwrap());
    let b = id(&conn.call("inbox_folder.create", json!({"name": "B"})).unwrap());
    let c = id(&conn.call("inbox_folder.create", json!({"name": "C"})).unwrap());
    let one = id(&conn.call("inbox.create", json!({"title": "One", "folder": a})).unwrap());
    let two = id(&conn.call("inbox.create", json!({"title": "Two", "folder": a})).unwrap());
    let loose = id(&conn.call("inbox.create", json!({"title": "Loose"})).unwrap());
    let ids = |conn: &mut Conn, key: &str, field: &str, of: Option<&str>| -> Vec<String> {
        let listed = conn.call("inbox.list", json!({})).unwrap();
        listed[key].as_array().unwrap().iter().filter(|r| r[field].as_str() == of).map(id).collect()
    };

    conn.call("inbox_folder.update", json!({"folder": c, "before": a})).unwrap();
    assert_eq!(ids(&mut conn, "folders", "parent", None), [c.clone(), a.clone(), b.clone()]);
    conn.call("inbox_folder.update", json!({"folder": c, "before": ""})).unwrap();
    assert_eq!(ids(&mut conn, "folders", "parent", None), [a.clone(), b.clone(), c.clone()]);
    conn.call("inbox_folder.update", json!({"folder": c, "parent": a, "before": ""})).unwrap();
    assert_eq!(ids(&mut conn, "folders", "parent", Some(&a)), [c.clone()], "a parent change and before apply together");

    conn.call("inbox.update", json!({"inbox": two, "before": one})).unwrap();
    assert_eq!(ids(&mut conn, "inboxes", "folder", Some(&a)), [two.clone(), one.clone()]);
    conn.call("inbox.update", json!({"inbox": loose, "folder": a, "before": one})).unwrap();
    assert_eq!(ids(&mut conn, "inboxes", "folder", Some(&a)), [two.clone(), loose.clone(), one.clone()]);
    assert_eq!(ids(&mut conn, "inboxes", "folder", None), Vec::<String>::new());

    assert_eq!(kind_of(conn.call("inbox.update", json!({"inbox": one, "before": one}))).as_deref(), Some("invalid"), "itself");
    assert_eq!(kind_of(conn.call("inbox.update", json!({"inbox": one, "folder": "", "before": two}))).as_deref(), Some("invalid"), "a sibling of the old folder");
    assert_eq!(kind_of(conn.call("inbox.update", json!({"inbox": one, "before": two, "position": 1}))).as_deref(), Some("invalid"), "with a position");
    assert_eq!(kind_of(conn.call("inbox_folder.update", json!({"folder": a, "before": c}))).as_deref(), Some("invalid"), "a folder of another parent");
    assert_eq!(ids(&mut conn, "inboxes", "folder", Some(&a)), [two, loose, one], "a refused call changes nothing");
}

#[test]
fn inbox_folders_nest_move_and_hand_their_contents_up_on_delete() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["inbox"]})).unwrap();
    let id = |v: &Value| v["id"].as_str().unwrap().to_owned();

    let work = id(&conn.call("inbox_folder.create", json!({"name": "Work"})).unwrap());
    let prs = conn.call("inbox_folder.create", json!({"name": "PRs", "parent": work})).unwrap();
    assert_eq!(prs["parent"], work.as_str(), "{prs}");
    let prs = id(&prs);
    sub.event_matching(|kind, data| kind == "inbox.folder.changed" && data["folder"] == prs.as_str() && data["parent"] == work.as_str());
    let bots = id(&conn.call("inbox_folder.create", json!({"name": "Bots", "parent": prs})).unwrap());
    conn.call("tag.edit", json!({"kind": "folder", "id": work, "add": ["work"]})).unwrap();
    conn.call("inbox.create", json!({"title": "Renovate", "folder": bots})).unwrap();

    let listed = conn.call("inbox.list", json!({})).unwrap();
    let parent_of = |listed: &Value, folder: &str| listed["folders"].as_array().unwrap().iter().find(|f| f["id"] == folder).unwrap()["parent"].clone();
    assert_eq!((parent_of(&listed, &work), parent_of(&listed, &bots)), (Value::Null, json!(prs)), "{listed}");
    assert_eq!(listed["inboxes"][0]["folder_tags"], json!(["work"]), "an inbox gets the tags of every folder around it");

    assert_eq!(kind(&conn.call("inbox_folder.update", json!({"folder": work, "parent": bots})).unwrap_err()), "invalid", "no loops");
    assert_eq!(kind(&conn.call("inbox_folder.update", json!({"folder": work, "parent": "fo-nowhere0"})).unwrap_err()), "not_found");
    let top = conn.call("inbox_folder.update", json!({"folder": bots, "parent": ""})).unwrap();
    assert_eq!(top["parent"], Value::Null, "an empty parent moves it to the top: {top}");
    conn.call("inbox_folder.update", json!({"folder": bots, "parent": prs.trim_start_matches("local/")})).unwrap();

    let folded = conn.call("inbox_folder.update", json!({"folder": work, "collapsed": true})).unwrap();
    assert_eq!(folded["collapsed"], true, "{folded}");
    sub.event_matching(|kind, data| kind == "inbox.folder.changed" && data["folder"] == work.as_str() && data["collapsed"] == true);
    let listed = conn.call("inbox.list", json!({})).unwrap();
    let collapsed_of = |listed: &Value, folder: &str| listed["folders"].as_array().unwrap().iter().find(|f| f["id"] == folder).unwrap()["collapsed"].clone();
    assert_eq!((collapsed_of(&listed, &work), collapsed_of(&listed, &prs)), (json!(true), json!(false)), "{listed}");
    conn.call("inbox_folder.update", json!({"folder": work, "name": "Jobs"})).unwrap();
    let listed = conn.call("inbox.list", json!({})).unwrap();
    assert_eq!(collapsed_of(&listed, &work), json!(true), "a rename keeps the fold: {listed}");
    conn.call("inbox_folder.update", json!({"folder": work, "collapsed": false})).unwrap();

    let deleted = conn.call("inbox_folder.delete", json!({"folder": prs})).unwrap();
    assert_eq!((deleted["moved"].clone(), deleted["moved_folders"].clone()), (json!([]), json!([bots])), "{deleted}");
    sub.event_matching(|kind, data| kind == "inbox.folder.deleted" && data["folder"] == prs.as_str() && data["moved_folders"] == json!([bots]));
    let listed = conn.call("inbox.list", json!({})).unwrap();
    assert_eq!(parent_of(&listed, &bots), json!(work), "its folder moved up into the deleted folder's parent: {listed}");
    assert_eq!(listed["inboxes"][0]["folder"], bots.as_str(), "the inbox stays in its folder");
}

#[test]
fn inboxes_and_folders_are_made_changed_and_deleted_through_their_ops_and_say_so_on_the_inbox_topic() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["inbox"]})).unwrap();

    let folder = conn.call("inbox_folder.create", json!({"name": "Review"})).unwrap();
    let folder_id = folder["id"].as_str().unwrap().to_owned();
    assert_eq!((folder["machine"].as_str(), folder["name"].as_str()), (Some("local"), Some("Review")), "{folder}");
    sub.event_matching(|kind, data| kind == "inbox.folder.changed" && data["folder"] == folder_id.as_str());

    let first = conn.call("inbox.create", json!({"title": "First", "folder": folder_id})).unwrap();
    let second = conn.call("inbox.create", json!({"title": "Second"})).unwrap();
    let (first_id, second_id) = (first["id"].as_str().unwrap().to_owned(), second["id"].as_str().unwrap().to_owned());
    assert_ne!(first_id, second_id);
    assert_eq!(first["folder"], folder_id.as_str());
    sub.event_matching(|kind, data| kind == "inbox.changed" && data["inbox"] == first_id.as_str() && data["title"] == "First");

    let renamed = conn.call("inbox.update", json!({"inbox": first_id, "title": "Renamed"})).unwrap();
    assert_eq!((renamed["id"].as_str(), renamed["title"].as_str(), renamed["folder"].clone()), (Some(first_id.as_str()), Some("Renamed"), json!(folder_id)), "the id stays: {renamed}");
    let moved_out = conn.call("inbox.update", json!({"inbox": first_id, "folder": ""})).unwrap();
    assert_eq!(moved_out["folder"], Value::Null, "{moved_out}");
    conn.call("inbox.update", json!({"inbox": second_id, "folder": folder_id})).unwrap();
    assert_eq!(kind(&conn.call("inbox.update", json!({"inbox": second_id, "folder": "fo-nowhere0"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("inbox.update", json!({"inbox": "in-nowhere0", "title": "x"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("inbox.create", json!({"title": "  "})).unwrap_err()), "invalid");

    let renamed_folder = conn.call("inbox_folder.update", json!({"folder": folder_id, "name": "Reviews"})).unwrap();
    assert_eq!(renamed_folder["name"], "Reviews");

    // Deleting a folder moves its inboxes out of it and keeps them.
    let deleted = conn.call("inbox_folder.delete", json!({"folder": folder_id})).unwrap();
    assert_eq!(deleted["moved"], json!([second_id]), "{deleted}");
    sub.event_matching(|kind, data| kind == "inbox.folder.deleted" && data["folder"] == folder_id.as_str());
    let listed = conn.call("inbox.list", json!({})).unwrap();
    assert_eq!((listed["inboxes"].as_array().unwrap().len(), listed["folders"].clone()), (2, json!([])), "{listed}");
    assert!(listed["inboxes"].as_array().unwrap().iter().all(|row| row["folder"].is_null()));

    conn.call("inbox.delete", json!({"inbox": second_id})).unwrap();
    sub.event_matching(|kind, data| kind == "inbox.deleted" && data["inbox"] == second_id.as_str());
    assert_eq!(kind(&conn.call("inbox.delete", json!({"inbox": second_id})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("inbox_folder.delete", json!({"folder": folder_id})).unwrap_err()), "not_found");
}

#[test]
fn a_deliver_node_names_its_inbox_and_a_missing_or_remote_one_is_a_node_error_while_the_rest_runs() {
    let h = Harness::start();
    fake_search_gh(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z")]));
    let mut conn = h.conn();
    let both = "name: Both\nnodes:\n  - {id: prs, type: github, query: \"is:open is:pr\"}\n  - {id: to-here, type: deliver, inbox: HERE}\n  - {id: to-gone, type: deliver, inbox: in-gone0000}\n  - {id: to-box, type: deliver, inbox: box/in-abcd1234}\nwires:\n  - {from: prs, to: to-here}\n  - {from: prs, to: to-gone}\n  - {from: prs, to: to-box}\n";
    let here = new_inbox(&mut conn, "Here");
    write_workflow(&h, "both", &both.replace("HERE", &here));
    wait_until("the working delivery to land", || inbox_count(&mut conn, &here) == 1);
    let nodes = sources(&mut conn);
    let error_of = |node: &str| nodes.as_array().unwrap().iter().find(|row| row["node"] == node).unwrap()["error"].clone();
    assert_eq!(error_of("to-here"), Value::Null, "{nodes}");
    assert_eq!(error_of("to-gone"), json!("no inbox `in-gone0000` on this machine"), "{nodes}");
    assert_eq!(error_of("to-box"), json!("delivery to another machine comes later"), "{nodes}");
    let got = conn.call("workflow.get", json!({"workflow": "personal:both"})).unwrap();
    assert_eq!(got["node_errors"]["to-gone"], "no inbox `in-gone0000` on this machine", "{got}");
}

#[test]
fn deleting_an_inbox_a_deliver_node_names_is_refused_until_forced_and_deleting_a_workflow_keeps_its_items() {
    let h = Harness::start();
    fake_search_gh(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z")]));
    let mut conn = h.conn();
    let mine = start_work(&h, &mut conn);
    wait_until("the item to land", || inbox_count(&mut conn, &mine) == 1);
    conn.call("tag.edit", json!({"kind": "inbox", "id": mine, "add": ["x"]})).unwrap();

    let refused = conn.call("inbox.delete", json!({"inbox": mine})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("work"), "the error names the workflow: {refused}");
    assert_eq!(inbox_count(&mut conn, &mine), 1);

    // Unwiring a node and deleting the workflow keep what the inbox holds.
    conn.call("workflow.put", json!({"workflow": "personal:work", "text": "name: Work\nnodes: []\n"})).unwrap();
    assert_eq!(inbox_count(&mut conn, &mine), 1, "an unwired inbox keeps its items");
    conn.call("workflow.put", json!({"workflow": "personal:work", "text": work_workflow(&mine)})).unwrap();
    let deleted = conn.call("workflow.delete", json!({"workflow": "personal:work"})).unwrap();
    assert_eq!(deleted["id"], "local/personal:work");
    assert!(!personal(&h.paths.config_home).join("workflows/work.yaml").exists());
    assert_eq!(inbox_count(&mut conn, &mine), 1, "deleting the workflow keeps the items");
    assert_eq!(kind(&conn.call("workflow.delete", json!({"workflow": "personal:work"})).unwrap_err()), "not_found");

    // A forced delete removes the inbox with its tags; the item stays in the store.
    let item = conn.call("inbox_item.list", json!({"inbox": mine})).unwrap()["items"][0]["id"].as_str().unwrap().to_owned();
    write_workflow(&h, "again", &work_workflow(&mine));
    wait_until("the workflow to load", || conn.call("workflow.list", json!({})).unwrap()["workflows"].as_array().unwrap().len() == 1);
    assert_eq!(kind(&conn.call("inbox.delete", json!({"inbox": mine})).unwrap_err()), "conflict");
    conn.call("inbox.delete", json!({"inbox": mine, "force": true})).unwrap();
    assert_eq!(conn.call("inbox.list", json!({})).unwrap()["inboxes"], json!([]));
    assert_eq!(kind(&conn.call("tag.edit", json!({"kind": "inbox", "id": mine, "add": ["x"]})).unwrap_err()), "not_found");
    assert!(conn.call("inbox_item.show", json!({"item": item})).unwrap()["inboxes"].as_array().unwrap().is_empty());
    let nodes = sources(&mut conn);
    assert!(nodes.as_array().unwrap().iter().any(|row| row["error"].as_str().is_some_and(|e| e.contains("no inbox"))), "{nodes}");
}

#[test]
fn workflow_create_makes_an_empty_workflow_with_a_generated_id() {
    let h = Harness::start();
    let mut conn = h.conn();
    let made = conn.call("workflow.create", json!({"title": "Nightly", "plugin": "personal"})).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("local/personal:wf-") && id.len() == "local/personal:wf-".len() + 8, "{made}");
    let stem = id.strip_prefix("local/personal:").unwrap();
    assert!(personal(&h.paths.config_home).join(format!("workflows/{stem}.yaml")).exists());
    wait_until("the workflow to list", || {
        conn.call("workflow.list", json!({})).unwrap()["workflows"]
            == json!([{"id": id, "machine": "local", "title": "Nightly", "error": null, "job": format!("workflow:personal:{stem}"), "on": true, "new": false, "tags": []}])
    });
    assert_eq!(kind(&conn.call("workflow.create", json!({"title": " ", "plugin": "personal"})).unwrap_err()), "invalid");
    let unplaced = conn.call("workflow.create", json!({"title": "Nightly"})).unwrap_err();
    assert_eq!(kind(&unplaced), "invalid");
    assert!(message(&unplaced).contains("name the plugin to make it in"), "{unplaced}");
}

#[test]
fn workflow_rename_changes_the_title_and_keeps_the_rest_of_the_file() {
    let h = Harness::start();
    let mut conn = h.conn();
    let file = personal(&h.paths.config_home).join("workflows/work.yaml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let before = "# my notes\nname: Work\nnodes: []\n# tail\n";
    std::fs::write(&file, before).unwrap();
    wait_until("the workflow to list", || conn.call("workflow.list", json!({})).unwrap()["workflows"][0]["title"] == "Work");
    let renamed = conn.call("workflow.rename", json!({"workflow": "local/personal:work", "title": "  Next: one "})).unwrap();
    assert_eq!(renamed, json!({"id": "local/personal:work", "machine": "local", "title": "Next: one"}));
    assert_eq!(conn.call("workflow.list", json!({})).unwrap()["workflows"][0]["title"], "Next: one", "the list shows the new title at once");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# my notes\nname: "), "{text}");
    assert!(text.ends_with("\nnodes: []\n# tail\n"), "{text}");
    assert_eq!(kind(&conn.call("workflow.rename", json!({"workflow": "nowhere", "title": "X"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("workflow.rename", json!({"workflow": "personal:work", "title": "  "})).unwrap_err()), "invalid");
}

#[test]
fn tag_edit_workflow_shows_on_the_list_survives_a_rename_and_goes_with_the_delete() {
    let h = Harness::start();
    let mut conn = h.conn();
    write_workflow(&h, "work", "name: Work\nnodes: []\n");
    wait_until("the workflow to list", || conn.call("workflow.list", json!({})).unwrap()["workflows"][0]["title"] == "Work");
    let tags_of = |conn: &mut Conn| conn.call("workflow.list", json!({})).unwrap()["workflows"][0]["tags"].clone();
    let edited = conn.call("tag.edit", json!({"kind": "workflow", "id": "personal:work", "add": ["Team", "ui"]})).unwrap();
    assert_eq!(edited["tags"], json!(["Team", "ui"]));
    assert_eq!(edited["id"], "local/personal:work");
    let counted = conn.call("tag.list", json!({})).unwrap();
    let team = counted["tags"].as_array().unwrap().iter().find(|r| r["tag"] == "Team").unwrap();
    assert_eq!(team["workflows"], 1, "{counted}");
    assert_eq!(tags_of(&mut conn), json!(["Team", "ui"]));
    conn.call("tag.set", json!({"kind": "workflow", "id": "local/personal:work", "tags": ["ui"]})).unwrap();
    assert_eq!(tags_of(&mut conn), json!(["ui"]), "a local/ id is this machine's");
    assert_eq!(kind(&conn.call("tag.edit", json!({"kind": "workflow", "id": "nowhere", "add": ["x"]})).unwrap_err()), "not_found");
    conn.call("workflow.rename", json!({"workflow": "personal:work", "title": "Next"})).unwrap();
    assert_eq!(tags_of(&mut conn), json!(["ui"]), "a rename keeps the tags");

    conn.call("workflow.delete", json!({"workflow": "personal:work"})).unwrap();
    write_workflow(&h, "work", "name: Work\nnodes: []\n");
    wait_until("the workflow to list again", || conn.call("workflow.list", json!({})).unwrap()["workflows"][0]["title"] == "Work");
    assert_eq!(tags_of(&mut conn), json!([]), "a deleted workflow takes its tags");
}

const OLD_SHEET: &str = "name: Work\nnodes:\n  - id: prs\n    type: github\n    query: \"is:open is:pr author:@me\"\n  - id: mine\n    type: inbox\n    title: My PRs\n    folder: Pull requests\n  - id: other\n    type: inbox\n    title: Loose\nwires:\n  - { from: prs, to: mine }\n";

/// An old install: a sheet file, two inboxes' worth of rows keyed by the old ids, a seen mark and tags in `sessions.db`.
fn seed_old_sheet(paths: &Paths, store: &mut sessions::SessionStore) {
    let folder = paths.config_home.join("inbox");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("work.yaml"), OLD_SHEET).unwrap();
    let mut inbox = inbox::InboxStore::open(&paths.data_home.join("inbox.db")).unwrap();
    let item = |key: &str, at: i64| inbox::Observation {
        key_kind: "github".into(),
        key_scope: "github.com".into(),
        key_id: key.into(),
        title: key.into(),
        url: format!("https://github.com/{key}"),
        kind: "pr".into(),
        state: "open".into(),
        updated_at: at,
        payload: json!({"id": key}),
    };
    let (one, _) = inbox.upsert(&item("acme/app#1", 1000), 1).unwrap();
    let (two, _) = inbox.upsert(&item("acme/app#2", 2000), 1).unwrap();
    inbox.replace_source("work/prs", &["work/mine".to_owned()], &[one, two], &[]).unwrap();
    inbox.set_seen("work/mine", 1500).unwrap();
    store.set_item_tags(("local", sessions::ItemKind::Inbox, "work/mine"), &["team".to_owned()]).unwrap();
    store.set_item_tags(("local", sessions::ItemKind::Folder, "work/Pull requests"), &["ci".to_owned()]).unwrap();
}

#[test]
fn old_sheets_become_workflows_and_inboxes_at_start_and_keep_their_items_marks_and_tags() {
    let h = Harness::start_seeded(seed_old_sheet);
    let mut conn = h.conn();

    let listed = conn.call("inbox.list", json!({})).unwrap();
    let inboxes = listed["inboxes"].as_array().unwrap();
    assert_eq!(inboxes.len(), 2, "{listed}");
    let mine = inboxes.iter().find(|row| row["title"] == "My PRs").unwrap();
    let loose = inboxes.iter().find(|row| row["title"] == "Loose").unwrap();
    assert!(mine["id"].as_str().unwrap().starts_with("local/in-") && loose["folder"].is_null(), "{listed}");
    assert_eq!((mine["open"].clone(), mine["unread"].clone(), mine["tags"].clone(), mine["folder_tags"].clone()), (json!(2), json!(1), json!(["team"]), json!(["ci"])), "{mine}");
    assert_eq!(listed["folders"][0]["name"], "Pull requests");
    assert_eq!(listed["folders"][0]["tags"], json!(["ci"]));

    let workflows = conn.call("workflow.list", json!({})).unwrap();
    assert_eq!(workflows["workflows"].as_array().unwrap().len(), 1, "{workflows}");
    let workflow = workflows["workflows"][0]["id"].as_str().unwrap().strip_prefix("local/personal:").unwrap().to_owned();
    assert!(workflow.starts_with("wf-"), "{workflows}");
    assert_eq!(workflows["workflows"][0]["title"], "Work");
    let text = std::fs::read_to_string(personal(&h.paths.config_home).join(format!("workflows/{workflow}.yaml"))).unwrap();
    assert!(text.contains("type: deliver") && text.contains("inbox: $inbox.my_prs"), "{text}");
    assert_eq!(binding_target(&mut conn, "personal", "inbox.my_prs").as_deref(), mine["id"].as_str().unwrap().strip_prefix("local/"), "the plugin's key names the inbox the sheet filled");
    assert!(h.paths.config_home.join("inbox/work.yaml.migrated").exists() && !h.paths.config_home.join("inbox/work.yaml").exists(), "nothing is deleted");
    assert_eq!(conn.call("workflow.migrate", json!({})).unwrap()["pending"], false, "a second run has nothing to do");
}

#[test]
fn workflow_migrate_dry_run_prints_the_plan_and_changes_nothing() {
    let h = Harness::start_seeded(|paths, store| {
        std::fs::write(paths.data_home.join("manual-migration"), "").unwrap();
        seed_old_sheet(paths, store);
    });
    let mut conn = h.conn();
    assert!(h.paths.config_home.join("inbox/work.yaml").exists() && !personal(&h.paths.config_home).join("workflows").exists(), "the daemon left the old files");

    let plan = conn.call("workflow.migrate", json!({"dry_run": true})).unwrap();
    assert_eq!(
        (plan["pending"].clone(), plan["dry_run"].clone(), plan["memberships"].clone(), plan["marks"].clone(), plan["tagged"].clone(), plan["folders"].clone()),
        (json!(true), json!(true), json!(2), json!(1), json!(2), json!(["Pull requests"])),
        "{plan}"
    );
    assert_eq!((plan["sheets"][0]["sheet"].as_str(), plan["sheets"][0]["workflow"].as_str()), (Some("work"), Some("wf-<new>")), "{plan}");
    assert!(
        h.paths.config_home.join("inbox/work.yaml").exists() && !personal(&h.paths.config_home).join("workflows").exists() && !h.paths.config_home.join("inbox/.migration.json").exists(),
        "a dry run writes nothing"
    );
    assert_eq!(conn.call("inbox.list", json!({})).unwrap()["inboxes"], json!([]));

    let done = conn.call("workflow.migrate", json!({})).unwrap();
    assert_eq!((done["pending"].clone(), done["sheets"][0]["inboxes"].as_array().unwrap().len()), (json!(true), 2), "{done}");
    assert_eq!(conn.call("inbox.list", json!({})).unwrap()["inboxes"].as_array().unwrap().len(), 2);
}

#[test]
fn debug_stats_asks_core_for_its_processes_only_once_called() {
    let status = r#"{"pid":4242,"holders":[{"pid":4343}]}"#;
    let hc = Arc::new(FakeHc { calls: Mutex::new(Vec::new()), answer: Mutex::new((0, status.into(), String::new())) });
    let h = Harness::start_with_hc(hc.clone());
    let mut conn = h.conn();
    assert!(hc.calls.lock().unwrap().is_empty(), "a daemon nobody profiles runs no hc of its own");

    let stats = conn.call("debug.stats", json!({})).unwrap();
    assert_eq!(stats["machine"], "local", "{stats}");
    assert_eq!(*hc.calls.lock().unwrap(), [vec!["server".to_owned(), "status".to_owned()]], "the first call finds the core's processes");
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        let daemon = stats["processes"].as_array().unwrap().iter().find(|p| p["role"] == "daemon").expect("the daemon samples itself");
        assert_eq!(daemon["pid"].as_u64(), Some(u64::from(std::process::id())), "{stats}");
    }
    assert_eq!(kind(&conn.call("debug.stats", json!({"minutes": 0})).unwrap_err()), "invalid");
}

#[test]
fn terminal_hc_runs_hc_with_the_terminal_after_the_command_and_answers_its_code_and_output() {
    let hc = Arc::new(FakeHc { calls: Mutex::new(Vec::new()), answer: Mutex::new((0, "screen\n".into(), "note\n".into())) });
    let h = Harness::start_with_hc(hc.clone());
    let mut conn = h.conn();
    create(&mut conn, json!({"name": "s", "path": h.folder("w")})).unwrap();
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap().address;

    let read = conn.call("terminal.hc", json!({"session": "s", "args": ["read", "--lines", "5"]})).unwrap();
    assert_eq!((read["machine"].as_str(), read["terminal"].as_str(), read["code"].as_i64()), (Some("local"), Some(agent.as_str()), Some(0)), "{read}");
    assert_eq!((read["stdout"].as_str(), read["stderr"].as_str()), (Some("screen\n"), Some("note\n")), "hc's output comes back as it printed it");

    *hc.answer.lock().unwrap() = (3, String::new(), "no such terminal\n".into());
    let failed = conn.call("terminal.hc", json!({"terminal": "t9", "args": ["wait", "--output", "done"]})).unwrap();
    assert_eq!((failed["code"].as_i64(), failed["stderr"].as_str()), (Some(3), Some("no such terminal\n")), "a failing hc is an answer, not an error: {failed}");
    conn.call("terminal.hc", json!({"session": "s", "args": ["ls"]})).unwrap();
    conn.call("terminal.hc", json!({"args": ["server", "status"]})).unwrap();

    assert_eq!(
        *hc.calls.lock().unwrap(),
        [
            vec!["read".to_owned(), agent.clone(), "--lines".to_owned(), "5".to_owned()],
            vec!["wait".into(), "t9".into(), "--output".into(), "done".into()],
            vec!["ls".to_owned()],
            vec!["server".to_owned(), "status".to_owned()]
        ],
        "the terminal goes after a terminal command only; other commands run as given"
    );
    assert_eq!(kind(&conn.call("terminal.hc", json!({"session": "nope", "args": ["read"]})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("terminal.hc", json!({"session": "s", "machine": "local", "args": ["read"]})).unwrap_err()), "invalid");
}

#[test]
fn terminal_hc_names_an_agent_of_a_session_with_several_and_a_command_without_a_terminal_needs_none() {
    let hc = Arc::new(FakeHc { calls: Mutex::new(Vec::new()), answer: Mutex::new((0, String::new(), String::new())) });
    let h = Harness::start_with_hc(hc.clone());
    let mut conn = h.conn();
    create(&mut conn, json!({"name": "s", "path": h.folder("w")})).unwrap();
    let second = conn.call("session.open", json!({"session": "s", "terminal": "agent", "agent": "codex"})).unwrap();
    let (name, address) = (second["agent"].as_str().unwrap(), second["terminal"].as_str().unwrap());

    let unnamed = conn.call("terminal.hc", json!({"session": "s", "args": ["read"]})).unwrap_err();
    assert_eq!(kind(&unnamed), "invalid");
    assert!(unnamed["data"]["hint"].as_str().unwrap().contains("pass --agent <name>"), "{unnamed}");
    let read = conn.call("terminal.hc", json!({"session": "s", "agent": name, "args": ["read"]})).unwrap();
    assert_eq!(read["terminal"].as_str(), Some(address), "{read}");
    let listed = conn.call("terminal.hc", json!({"session": "s", "args": ["ls"]})).unwrap();
    assert_eq!(listed["terminal"], Value::Null, "{listed}");
    assert_eq!(*hc.calls.lock().unwrap(), [vec!["read".to_owned(), address.to_owned()], vec!["ls".to_owned()]]);
    assert_eq!(kind(&conn.call("terminal.hc", json!({"session": "nope", "args": ["ls"]})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("terminal.hc", json!({"agent": name, "args": ["read"]})).unwrap_err()), "invalid", "an agent is named in its session");
}

// ---- inbox script nodes ----------------------------------------------------------

/// A search answer of pull requests in several repositories: `(repo, number, title)`.
fn repo_answer(nodes: &[(&str, u32, &str)]) -> String {
    let nodes: Vec<Value> = nodes
        .iter()
        .map(|(repo, num, title)| json!({"__typename": "PullRequest", "number": num, "title": title, "url": format!("https://github.com/{repo}/pull/{num}"), "state": "OPEN", "isDraft": false, "updatedAt": "2026-12-05T10:00:00Z",
            "additions": 4, "deletions": 1, "headRefName": format!("feat/{num}"), "reviewDecision": "REVIEW_REQUIRED", "author": {"login": "hay"}, "repository": {"nameWithOwner": repo},
            "labels": {"nodes": []}, "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "PENDING"}}}]}}))
        .collect();
    search_data(nodes)
}

fn split_workflow(app: &str, other: &str, code: &str) -> String {
    let indented: String = code.lines().map(|line| format!("      {line}\n")).collect();
    format!(
        "name: Work\nnodes:\n  - {{id: prs, type: github, query: \"is:open is:pr\"}}\n  - id: by-repo\n    type: script\n    outputs: 2\n    code: |\n{indented}  - {{id: app, type: deliver, inbox: {app}}}\n  - {{id: other, type: deliver, inbox: {other}}}\nwires:\n  - {{from: prs, to: by-repo}}\n  - {{from: by-repo, out: 0, to: app}}\n  - {{from: by-repo, out: 1, to: other}}\n"
    )
}

const SPLIT_BY_REPO: &str = "return msg.repo === 'acme/app' ? [msg, null] : [null, msg];";

fn inbox_count(conn: &mut Conn, inbox: &str) -> usize {
    conn.call("inbox_item.list", json!({"inbox": inbox})).map_or(0, |listed| listed["items"].as_array().unwrap().len())
}

fn gh_polls(h: &Harness) -> usize {
    std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).map_or(0, |log| log.matches("api -i graphql").count())
}

/// Makes the `app` and `other` inboxes, writes the split workflow and waits until both fill; answers their ids.
fn start_split(h: &Harness, conn: &mut Conn, code: &str) -> (String, String) {
    fake_search_gh(h, &repo_answer(&[("acme/app", 7, "Add inbox"), ("acme/lib", 3, "Bump"), ("acme/app", 8, "Fix poll")]));
    let (app, other) = (new_inbox(conn, "App"), new_inbox(conn, "Other"));
    write_workflow(h, "work", &split_workflow(&app, &other, code));
    wait_until("the split inboxes to fill", || inbox_count(conn, &app) == 2 && inbox_count(conn, &other) == 1);
    (app, other)
}

#[test]
fn a_script_node_splits_one_search_into_two_inboxes_and_an_edit_reroutes_at_once() {
    let h = Harness::start();
    let mut conn = h.conn();
    let (app, other) = start_split(&h, &mut conn, SPLIT_BY_REPO);
    assert_eq!(item_titles(&mut conn, &other), ["Bump"]);
    let listed = conn.call("workflow.list", json!({})).unwrap();
    let script = listed["sources"].as_array().unwrap().iter().find(|row| row["kind"] == "script").unwrap();
    assert_eq!((script["id"].as_str(), script["error"].clone()), (Some("local/personal:work/by-repo"), Value::Null), "{listed}");

    // A script may change the payload an inbox stores, and set a new id, which makes another item of the same source kind.
    let renamed = split_workflow(&app, &other, "msg.title = 'T: ' + msg.title; if (msg.num === 7) msg.id = msg.id + '-copy'; return [msg, null];");
    let put = conn.call("workflow.put", json!({"workflow": "personal:work", "text": renamed})).unwrap();
    assert_eq!((put["id"].as_str(), put["created"].clone()), (Some("local/personal:work"), json!(false)), "{put}");
    wait_until("the edit to reroute", || inbox_count(&mut conn, &other) == 0 && item_titles(&mut conn, &app).contains(&"T: Add inbox".to_owned()));
    let rows = conn.call("inbox_item.list", json!({"inbox": &app})).unwrap();
    let copy = rows["items"].as_array().unwrap().iter().find(|row| row["payload"]["id"] == "acme/app#7-copy").unwrap_or_else(|| panic!("{rows}"));
    let shown = conn.call("inbox_item.show", json!({"item": copy["id"]})).unwrap();
    assert_eq!((shown["key_kind"].as_str(), shown["key_scope"].as_str(), shown["key_id"].as_str()), (Some("github"), Some("github.com"), Some("acme/app#7-copy")), "{shown}");
}

#[test]
fn a_script_that_throws_drops_its_message_and_a_script_that_does_not_compile_never_replaces_the_workflow() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let (app, other) = start_split(&h, &mut conn, SPLIT_BY_REPO);

    let throwing = split_workflow(&app, &other, "if (msg.repo === 'acme/lib') throw new Error('no lib for ' + msg.id);\nreturn [msg, null];");
    conn.call("workflow.put", json!({"workflow": "personal:work", "text": throwing})).unwrap();
    wait_until("the thrown message to leave", || inbox_count(&mut conn, &other) == 0 && inbox_count(&mut conn, &app) == 2);
    wait_until("the node to show the error", || {
        sources(&mut conn).as_array().unwrap().iter().any(|row| row["kind"] == "script" && row["error"].as_str().is_some_and(|e| e.contains("no lib for acme/lib#3")))
    });

    // A file edit with a script that does not compile: the last good workflow stays, and the error file and config.invalid say why.
    write_workflow(&h, "work", &split_workflow(&app, &other, "return (;"));
    let invalid = sub.event_matching(|kind, data| kind == "config.invalid" && data["file"] == workflow_file(&h, "work").to_str().unwrap());
    assert!(invalid["error"].as_str().unwrap().contains("by-repo"), "{invalid}");
    assert!(std::fs::read_to_string(h.paths.data_home.join("workflows/personal--work.error")).unwrap().contains("by-repo"));
    assert_eq!(inbox_count(&mut conn, &app), 2, "the last good workflow still runs");

    // The same text through the op is refused before it is written.
    write_workflow(&h, "work", &throwing);
    wait_until("the good file to clear the error", || !h.paths.data_home.join("workflows/personal--work.error").exists());
    let bad = conn.call("workflow.put", json!({"workflow": "personal:work", "text": split_workflow(&app, &other, "return (;")})).unwrap_err();
    assert_eq!(kind(&bad), "invalid", "{bad}");
    assert!(bad["message"].as_str().unwrap().contains("by-repo"), "{bad}");
    assert_eq!(std::fs::read_to_string(personal(&h.paths.config_home).join("workflows/work.yaml")).unwrap(), throwing);
}

#[test]
fn workflow_put_and_get_round_trip_the_file_and_make_a_workflow_that_is_not_there() {
    let h = Harness::start();
    let mut conn = h.conn();
    fake_search_gh(&h, &repo_answer(&[("acme/app", 7, "Add inbox")]));
    assert_eq!(kind(&conn.call("workflow.get", json!({"workflow": "fresh"})).unwrap_err()), "not_found", "a bare id names nothing");
    assert_eq!(kind(&conn.call("workflow.get", json!({"workflow": "personal:fresh"})).unwrap_err()), "not_found");

    let fresh_inbox = new_inbox(&mut conn, "Fresh");
    let text = format!("# my workflow\n{}", work_workflow(&fresh_inbox).replace("Work", "Fresh"));
    let made = conn.call("workflow.put", json!({"workflow": "personal:fresh", "text": text})).unwrap();
    assert_eq!((made["id"].as_str(), made["machine"].as_str(), made["created"].clone()), (Some("local/personal:fresh"), Some("local"), json!(true)), "{made}");
    // Applied at once: the workflow is listed when the call returns, and nothing waits for the watcher.
    assert_eq!(conn.call("workflow.list", json!({})).unwrap()["workflows"][0]["id"], "local/personal:fresh");
    for name in ["personal:fresh", "local/personal:fresh"] {
        let got = conn.call("workflow.get", json!({"workflow": name})).unwrap();
        assert_eq!((got["text"].as_str(), got["error"].clone(), got["id"].as_str(), got["machine"].as_str()), (Some(text.as_str()), Value::Null, Some("local/personal:fresh"), Some("local")), "{got}");
    }
    wait_until("the new workflow to fill", || inbox_count(&mut conn, &fresh_inbox) == 1);
    let again = conn.call("workflow.put", json!({"workflow": "personal:fresh", "text": text.clone()})).unwrap();
    assert_eq!(again["created"], false);

    for (workflow, body) in [("personal:..", text.as_str()), ("personal:fresh", "nodes: ["), ("personal:fresh", "nodes:\n  - {id: a, type: script, code: x}\nwires: [{from: a, to: a}]\n")] {
        let refused = conn.call("workflow.put", json!({"workflow": workflow, "text": body})).unwrap_err();
        assert_eq!(kind(&refused), "invalid", "{workflow} {body}: {refused}");
    }
    assert_eq!(conn.call("workflow.get", json!({"workflow": "personal:fresh"})).unwrap()["text"], text.as_str(), "a refused text writes nothing");
    let leftovers: Vec<String> = std::fs::read_dir(personal(&h.paths.config_home).join("workflows")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(leftovers, ["fresh.yaml"], "no temporary file stays");
}

#[test]
fn a_preview_runs_a_workflow_on_the_last_poll_and_commits_nothing() {
    let h = Harness::start();
    let mut conn = h.conn();
    let (app, other) = start_split(&h, &mut conn, SPLIT_BY_REPO);
    let polls = gh_polls(&h);

    let preview = conn.call("workflow.preview", json!({"workflow": "personal:work"})).unwrap();
    assert_eq!(gh_polls(&h), polls, "the last poll is the input: gh is not asked again");
    let node = |preview: &Value, id: &str| preview["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).cloned().unwrap_or_else(|| panic!("{preview}"));
    let split = node(&preview, "by-repo");
    assert_eq!(
        (split["kind"].as_str(), split["received"].clone(), split["emitted"][0]["count"].clone(), split["emitted"][1]["count"].clone(), split["dropped"].clone()),
        (Some("script"), json!(3), json!(2), json!(1), json!(0)),
        "{preview}"
    );
    assert_eq!(split["emitted"][1]["sample"][0]["id"], "acme/lib#3");
    assert_eq!((node(&preview, "app")["items"].clone(), node(&preview, "other")["items"].clone()), (json!(["acme/app#7", "acme/app#8"]), json!(["acme/lib#3"])), "{preview}");
    assert_eq!(preview["nodes"][0]["id"], "prs", "nodes come in the order they ran");

    // Input replaces a source's messages, and an unsaved text runs instead of the file. `kv` writes of the run stay in memory for it.
    let dedupe = split_workflow(&app, &other, "if (kv.has(msg.id)) return null;\nkv.set(msg.id, 1, {ttl: 60});\nconsole.log('new', msg.id);\nreturn [msg, null];");
    for _ in 0..2 {
        let run = conn.call("workflow.preview", json!({"workflow": "personal:work", "text": dedupe, "input": {"prs": [{"id": "acme/app#50", "repo": "acme/app"}, {"id": "acme/app#50", "repo": "acme/app"}, {"id": "acme/app#51", "repo": "acme/app"}]}})).unwrap();
        let split = node(&run, "by-repo");
        assert_eq!((split["received"].clone(), split["dropped"].clone(), split["logs"].clone()), (json!(3), json!(1), json!(["new acme/app#50", "new acme/app#51"])), "{run}");
        assert_eq!(node(&run, "app")["items"], json!(["acme/app#50", "acme/app#51"]));
    }

    // Nothing landed: the inboxes and the stored workflow are as they were, and the real poll still sees an empty kv.
    assert_eq!((inbox_count(&mut conn, &app), inbox_count(&mut conn, &other)), (2, 1));
    assert_eq!(conn.call("workflow.get", json!({"workflow": "personal:work"})).unwrap()["text"], split_workflow(&app, &other, SPLIT_BY_REPO).as_str());
    conn.call("workflow.put", json!({"workflow": "personal:work", "text": split_workflow(&app, &other, "if (kv.has(msg.id)) return null;\nkv.set(msg.id, 1);\nreturn [msg, null];")})).unwrap();
    wait_until("the first real poll to take every item", || inbox_count(&mut conn, &app) == 3 && inbox_count(&mut conn, &other) == 0);
    conn.call("workflow.refresh", json!({"workflow": "personal:work"})).unwrap();
    wait_until("the second real poll to find every id in kv", || inbox_count(&mut conn, &app) == 0);

    // A text that would poll a source the daemon has no snapshot for asks gh once and keeps nothing.
    let polls = gh_polls(&h);
    let new_source = format!("nodes:\n  - {{id: other-search, type: github, query: \"is:open label:x\"}}\n  - {{id: in, type: deliver, inbox: {app}}}\nwires: [{{from: other-search, to: in}}]\n");
    let run = conn.call("workflow.preview", json!({"workflow": "scratch", "text": new_source})).unwrap();
    assert_eq!((gh_polls(&h), node(&run, "in")["items"].as_array().unwrap().len()), (polls + 1, 3), "{run}");
    assert_eq!(conn.call("workflow.list", json!({})).unwrap()["workflows"].as_array().unwrap().len(), 1, "an unsaved workflow is not a workflow");

    assert_eq!(kind(&conn.call("workflow.preview", json!({"workflow": "nowhere"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("workflow.preview", json!({"workflow": "personal:work", "text": split_workflow(&app, &other, "return (;")})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("workflow.preview", json!({"workflow": "personal:work", "input": {"by-repo": []}})).unwrap_err()), "invalid");
}

/// t-bu2552hy: the palette's drop and wire go through workflow.change, which writes the file once and refuses a bad change whole.
#[test]
fn workflow_change_adds_wires_and_undoes_nodes_and_writes_nothing_on_a_bad_change() {
    let h = Harness::start();
    let mut conn = h.conn();
    fake_search_gh(&h, &repo_answer(&[("acme/app", 7, "Add inbox")]));
    let (app, other) = (new_inbox(&mut conn, "App"), new_inbox(&mut conn, "Other"));
    conn.call("workflow.put", json!({"workflow": "personal:work", "text": split_workflow(&app, &other, SPLIT_BY_REPO)})).unwrap();

    let types = conn.call("workflow.node_types", json!({})).unwrap();
    let names: Vec<&str> = types["types"].as_array().unwrap().iter().map(|t| t["type"].as_str().unwrap()).collect();
    assert_eq!(names, ["github", "exec", "cron", "script", "deliver", "notify", "chat", "session", "task"], "{types}");
    assert_eq!(types["types"][4]["fields"]["inbox"], app.as_str(), "a new deliver node names the first inbox: {types}");

    let changed = conn
        .call(
            "workflow.change",
            json!({"workflow": "personal:work", "changes": [
                {"op": "add_node", "type": "notify", "pos": [480, 120]},
                {"op": "add_wire", "from": "by-repo", "out": 1, "to": "notify-1"}
            ]}),
        )
        .unwrap();
    assert_eq!(changed["added"], json!(["notify-1"]), "{changed}");
    let got = conn.call("workflow.get", json!({"workflow": "personal:work"})).unwrap();
    assert_eq!(got["error"], Value::Null, "{got}");
    let text = got["text"].as_str().unwrap();
    assert!(text.contains("  - id: notify-1\n    type: notify\n") && text.contains("pos: [480, 120]") && text.contains("{ from: by-repo, out: 1, to: notify-1 }"), "{text}");
    assert!(text.contains("    code: |\n"), "the script stays a block: {text}");

    let bad = conn.call("workflow.change", json!({"workflow": "personal:work", "changes": [{"op": "remove_node", "id": "notify-1"}, {"op": "add_wire", "from": "app", "to": "prs"}]})).unwrap_err();
    assert_eq!(kind(&bad), "invalid");
    assert_eq!(conn.call("workflow.get", json!({"workflow": "personal:work"})).unwrap()["text"], text, "a refused change writes nothing");

    assert_eq!(changed["undo"], json!([{"op": "remove_wire", "from": "by-repo", "out": 1, "to": "notify-1"}, {"op": "remove_node", "id": "notify-1"}]), "{changed}");
    let graph_of = |conn: &mut Conn| conn.call("workflow.get", json!({"workflow": "personal:work"})).unwrap()["graph"].clone();
    let with_node = graph_of(&mut conn);

    let removed = conn.call("workflow.change", json!({"workflow": "personal:work", "changes": [{"op": "remove_node", "id": "notify-1"}]})).unwrap();
    let gone = graph_of(&mut conn);
    assert!(gone["nodes"].as_array().unwrap().iter().all(|n| n["id"] != "notify-1"), "{gone}");
    assert!(gone["wires"].as_array().unwrap().iter().all(|w| w["to"] != "notify-1"), "{gone}");
    conn.call("workflow.change", json!({"workflow": "personal:work", "changes": removed["undo"]})).unwrap();
    assert_eq!(graph_of(&mut conn), with_node, "undo puts the node back with its settings, place and wire");

    let cut = conn.call("workflow.change", json!({"workflow": "personal:work", "changes": [{"op": "remove_wire", "from": "by-repo", "out": 1, "to": "notify-1"}]})).unwrap();
    assert_eq!(cut["undo"], json!([{"op": "add_wire", "from": "by-repo", "out": 1, "to": "notify-1"}]), "{cut}");
    conn.call("workflow.change", json!({"workflow": "personal:work", "changes": cut["undo"]})).unwrap();
    assert_eq!(graph_of(&mut conn), with_node, "undo puts the wire back");
}

#[test]
fn a_workflow_reads_as_a_graph_with_descriptions_and_its_file_path() {
    let h = Harness::start();
    let mut conn = h.conn();
    fake_search_gh(&h, &repo_answer(&[("acme/app", 7, "Add inbox")]));
    let (app, other) = (new_inbox(&mut conn, "App"), new_inbox(&mut conn, "Other"));
    let text = split_workflow(&app, &other, SPLIT_BY_REPO).replacen("name: Work\n", "name: Work\ndescription: |\n  Sorts **PRs** by repo.\n  Second line.\n", 1).replacen(
        "{id: prs,",
        "{id: prs, description: My PRs.,",
        1,
    );
    conn.call("workflow.put", json!({"workflow": "personal:work", "text": text})).unwrap();

    let got = conn.call("workflow.get", json!({"workflow": "personal:work"})).unwrap();
    assert_eq!(got["error"], Value::Null, "{got}");
    assert_eq!(got["path"], personal(&h.paths.config_home).join("workflows/work.yaml").to_string_lossy().as_ref());
    assert_eq!(got["text"], text);
    let graph = got["graph"].clone();
    assert_eq!(graph["name"], "Work");
    assert_eq!(graph["description"], "Sorts **PRs** by repo.\nSecond line.\n");
    assert_eq!(graph["nodes"][0], json!({"id": "prs", "type": "github", "description": "My PRs.", "pos": null, "fields": {"query": "is:open is:pr"}}), "{graph}");
    assert_eq!(graph["nodes"][1]["description"], Value::Null);
    assert_eq!(graph["nodes"][1]["fields"], json!({"code": format!("{SPLIT_BY_REPO}\n"), "outputs": 2}));
    assert_eq!(graph["wires"][2], json!({"from": "by-repo", "out": 1, "to": "other"}));
    assert_eq!(got["ports"], json!({"prs": {"inputs": 0, "outputs": 1}, "by-repo": {"inputs": 1, "outputs": 2}, "app": {"inputs": 1, "outputs": 0}, "other": {"inputs": 1, "outputs": 0}}));
    assert_eq!((got["cards"]["prs"]["icon"].as_str(), got["cards"]["prs"]["label"].as_str()), (Some("pull-request"), Some("GitHub search")), "{got}");
    assert_eq!(got["cards"]["by-repo"]["icon"], "code");
    assert!(got.get("types").is_none(), "{got}");

    // A put writes the text as given, comments included.
    let commented = format!("# keep me\n{text}");
    let put = conn.call("workflow.put", json!({"workflow": "personal:work", "text": commented})).unwrap();
    assert_eq!(put["created"], false, "{put}");
    assert!(put.get("comments_dropped").is_none(), "{put}");
    let kept = conn.call("workflow.get", json!({"workflow": "personal:work"})).unwrap();
    assert_eq!(kept["text"], commented);

    // A graph is no longer an input, and a description that is not text is refused with nothing written.
    let by_graph = conn.call("workflow.put", json!({"workflow": "personal:work", "graph": graph})).unwrap_err();
    let neither = conn.call("workflow.put", json!({"workflow": "personal:work"})).unwrap_err();
    let bad_description = conn.call("workflow.put", json!({"workflow": "personal:work", "text": "description: [a]\nnodes: []\n"})).unwrap_err();
    for refused in [&by_graph, &neither, &bad_description] {
        assert!(matches!(kind(refused), "invalid" | "invalid_params"), "{refused}");
    }
    assert_eq!(conn.call("workflow.get", json!({"workflow": "personal:work"})).unwrap()["text"], kept["text"], "a refused put writes nothing");

    // A text that does not parse reads back as text with its error and no graph.
    write_workflow(&h, "broken", "nodes: [");
    wait_until("the broken file to be refused", || conn.call("workflow.get", json!({"workflow": "personal:broken"})).is_ok_and(|got| got["error"].is_string()));
    let broken = conn.call("workflow.get", json!({"workflow": "personal:broken"})).unwrap();
    assert_eq!((broken["graph"].clone(), broken["ports"].clone()), (Value::Null, json!({})), "{broken}");
}

// ---- posted items ---------------------------------------------------------------

#[test]
fn a_post_twice_with_one_key_leaves_one_item_and_a_post_without_a_key_adds_one_each_time() {
    let h = Harness::start();
    let mut conn = h.conn();
    let log = new_inbox(&mut conn, "Graveyard");
    let other = new_inbox(&mut conn, "Other");
    let post = |conn: &mut Conn, params: Value| conn.call("inbox_item.post", params).unwrap();

    let first = post(&mut conn, json!({"inbox": log, "title": "Swept fix-menu", "key": "s-1", "url": "https://example.com/s-1"}));
    let again = post(&mut conn, json!({"inbox": log, "title": "Swept fix-menu again", "key": "s-1", "body": "It was **stale**."}));
    assert_eq!((first["created"].as_bool(), again["created"].as_bool(), first["key"].as_str()), (Some(true), Some(false), Some("s-1")), "{first} {again}");
    assert_eq!(first["id"], again["id"], "one key is one item");
    assert_eq!(item_titles(&mut conn, &log), ["Swept fix-menu again"], "the repost updates the item");
    let shown = conn.call("inbox_item.show", json!({"item": first["id"]})).unwrap();
    assert_eq!(
        (shown["kind"].as_str(), shown["payload"]["body"].as_str(), shown["url"].as_str()),
        (Some("post"), Some("It was **stale**."), Some("")),
        "a repost replaces title, url and body: {shown}"
    );

    let elsewhere = post(&mut conn, json!({"inbox": other, "title": "Swept fix-menu", "key": "s-1"}));
    assert_ne!(elsewhere["id"], first["id"], "a key names an item in its own inbox");

    let a = post(&mut conn, json!({"inbox": log, "title": "Note"}));
    let b = post(&mut conn, json!({"inbox": log, "title": "Note"}));
    assert_ne!(a["key"], b["key"]);
    assert_eq!(item_titles(&mut conn, &log).len(), 3);

    let missing = conn.call("inbox_item.post", json!({"inbox": "in-nothere1", "title": "x"})).unwrap_err();
    assert_eq!(kind(&missing), "not_found", "{missing}");
    for bad in [json!({"inbox": log, "title": " "}), json!({"inbox": log, "title": "x", "url": "ftp://a"}), json!({"inbox": log, "title": "x", "key": ""}), json!({"inbox": log, "title": "a\nb"})] {
        let refused = conn.call("inbox_item.post", bad.clone()).unwrap_err();
        assert!(matches!(kind(&refused), "invalid" | "invalid_params"), "{bad}: {refused}");
    }
}

// ---- cron sources ---------------------------------------------------------------

#[test]
fn a_cron_source_delivers_its_newest_due_time_and_the_next_one_replaces_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-07T09:00:30");
    let inbox = new_inbox(&mut conn, "Mornings");
    let text =
        format!("name: Mornings\nnodes:\n  - id: morning\n    type: cron\n    schedule: \"0 9 * * *\"\n  - id: to\n    type: deliver\n    inbox: {inbox}\nwires:\n  - {{ from: morning, to: to }}\n");
    write_workflow(&h, "mornings", &text);
    wait_until("the due time to land", || item_titles(&mut conn, &inbox) == ["morning 2026-12-07 09:00"]);

    *h.clock.lock().unwrap() = at("2026-12-08T09:00:10");
    conn.call("workflow.refresh", json!({"inbox": inbox})).unwrap();
    wait_until("the next due time to replace it", || item_titles(&mut conn, &inbox) == ["morning 2026-12-08 09:00"]);
}

fn source_row(conn: &mut Conn, id: &str) -> Value {
    let all = sources(conn);
    all.as_array().unwrap().iter().find(|row| row["id"] == id).unwrap_or_else(|| panic!("no source {id} in {all}")).clone()
}

#[test]
fn a_slow_exec_source_does_not_hold_back_a_cron_and_a_panicking_poll_fails_only_its_source() {
    let h = Harness::start();
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-07T09:00:30");
    let ci = new_inbox(&mut conn, "Builds");
    let mornings = new_inbox(&mut conn, "Mornings");
    let started = h.paths.data_home.join("slow-started");
    let done = h.paths.data_home.join("slow-done");
    write_workflow(&h, "ci", &exec_workflow(&h, "touch \"$LIST_DIR/slow-started\"; sleep 4; touch \"$LIST_DIR/slow-done\"; echo []", "30s", &ci));
    wait_until("the slow command to start", || started.exists());

    let cron = format!(
        "name: Mornings\nnodes:\n  - id: morning\n    type: cron\n    schedule: \"0 9 * * *\"\n    missed: skip\n  - id: to\n    type: deliver\n    inbox: {mornings}\nwires:\n  - {{ from: morning, to: to }}\n"
    );
    write_workflow(&h, "mornings", &cron);
    wait_until("the due time to land", || item_titles(&mut conn, &mornings) == ["morning 2026-12-07 09:00"]);
    assert!(!done.exists(), "the cron landed while the exec command still ran");
    wait_until("the slow command's answer", || source_row(&mut conn, "local/personal:ci/builds")["last_poll_at"].is_number());
    assert!(source_row(&mut conn, "local/personal:ci/builds")["error"].is_null());

    *h.fake.panic_on.lock().unwrap() = Some("personal:mornings/morning".into());
    conn.call("workflow.refresh", json!({"inbox": mornings})).unwrap();
    wait_until("the panic to show as the source's error", || source_row(&mut conn, "local/personal:mornings/morning")["error"].as_str().is_some_and(|e| e.contains("failed inside ktrlr")));
    std::fs::remove_file(&done).unwrap();
    conn.call("workflow.refresh", json!({"inbox": ci})).unwrap();
    wait_until("the other workflow to keep polling", || done.exists());

    *h.fake.panic_on.lock().unwrap() = None;
    *h.clock.lock().unwrap() = at("2026-12-08T09:00:10");
    conn.call("workflow.refresh", json!({"inbox": mornings})).unwrap();
    wait_until("the source to work again", || item_titles(&mut conn, &mornings) == ["morning 2026-12-08 09:00"]);
    assert!(source_row(&mut conn, "local/personal:mornings/morning")["error"].is_null());
}

// ---- workflows of plugins ------------------------------------------------------

/// Adds a collection `team` whose plugins each have a `workflows/` folder, and switches the plugins on: a collection added later
/// starts its plugins off.
fn team_collection(h: &Harness, conn: &mut Conn, plugins: &[&str]) -> std::path::PathBuf {
    let collection = h.dir.path().join("team");
    for plugin in plugins {
        std::fs::create_dir_all(collection.join(plugin).join("workflows")).unwrap();
    }
    let entries: String = plugins.iter().map(|plugin| format!("  - {{name: {plugin}, folder: {plugin}, description: \"{plugin} plugin\"}}\n")).collect();
    std::fs::write(collection.join("ktrlr-plugins.yaml"), format!("schema: 1\nname: team\nplugins:\n{entries}")).unwrap();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    for plugin in plugins {
        conn.call("plugin.enable", json!({"plugin": plugin})).unwrap();
    }
    collection
}

fn binding_rows(conn: &mut Conn) -> Vec<Value> {
    conn.call("plugin_binding.list", json!({})).unwrap()["bindings"].as_array().unwrap().clone()
}

fn binding_target(conn: &mut Conn, plugin: &str, binding: &str) -> Option<String> {
    binding_rows(conn).into_iter().find(|row| row["plugin"] == plugin && row["binding"] == binding).and_then(|row| row["target"].as_str().map(str::to_owned))
}

#[test]
fn an_orphaned_binding_frees_its_inbox_for_another_key_and_unset_releases_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let team = team_collection(&h, &mut conn, &["a", "b"]);
    let a_yaml = team.join("a/plugin.yaml");
    // Every file edit comes before the index change: that change swaps the folder watcher, and an edit right after it can be missed.
    std::fs::write(&a_yaml, "schema: 1\ninboxes:\n  - { key: x, title: Alerts }\n").unwrap();
    std::fs::write(team.join("b/plugin.yaml"), "schema: 1\ninboxes:\n  - { key: y, title: Bee }\n").unwrap();
    wait_until("both keys to bind", || binding_target(&mut conn, "a", "inbox.x").is_some() && binding_target(&mut conn, "b", "inbox.y").is_some());
    let alerts = binding_target(&mut conn, "a", "inbox.x").unwrap();
    let bee = binding_target(&mut conn, "b", "inbox.y").unwrap();

    // A key renamed in plugin.yaml with the same title: the new key takes over the old key's inbox, and the old row goes.
    std::fs::write(&a_yaml, "schema: 1\ninboxes:\n  - { key: x2, title: Alerts }\n").unwrap();
    wait_until("the renamed key to take the inbox", || binding_target(&mut conn, "a", "inbox.x2").as_deref() == Some(alerts.as_str()));
    assert!(!binding_rows(&mut conn).iter().any(|row| row["binding"] == "inbox.x"), "the old key's row went with its inbox");

    // A rename to a key with another title: the old key stays as an orphan until unset releases it.
    std::fs::write(&a_yaml, "schema: 1\ninboxes:\n  - { key: w, title: Fresh }\n").unwrap();
    wait_until("the old key to show as orphaned", || binding_rows(&mut conn).iter().any(|row| row["binding"] == "inbox.x2" && row["orphaned"] == true));
    let orphan = binding_rows(&mut conn).into_iter().find(|row| row["binding"] == "inbox.x2").unwrap();
    assert!(orphan["problem"].as_str().unwrap().contains("ktrl plugin binding unset a inbox.x2"), "{orphan}");
    wait_until("the new key to bind", || binding_target(&mut conn, "a", "inbox.w").is_some());
    let declared = conn.call("plugin_binding.unset", json!({"plugin": "a", "binding": "inbox.w"})).unwrap_err();
    assert_eq!(kind(&declared), "invalid", "a declared key is not released: {declared}");
    let released = conn.call("plugin_binding.unset", json!({"plugin": "a", "binding": "inbox.x2"})).unwrap();
    assert_eq!((released["target"].as_str(), released["orphaned"].as_bool()), (Some(alerts.as_str()), Some(true)), "{released}");
    assert!(!binding_rows(&mut conn).iter().any(|row| row["binding"] == "inbox.x2"));
    let has_inbox = |conn: &mut Conn, id: &str| inbox_rows(conn).0.iter().any(|row| row["id"].as_str().is_some_and(|row_id| row_id.ends_with(id)));
    assert!(has_inbox(&mut conn, &alerts), "the released inbox stays, with its items");
    let gone = conn.call("plugin_binding.unset", json!({"plugin": "a", "binding": "inbox.x2"})).unwrap_err();
    assert_eq!(kind(&gone), "not_found", "{gone}");

    // Plugin a leaves the index: its bindings show as orphaned and hold their inboxes no more.
    std::fs::write(&a_yaml, "schema: 1\ninboxes:\n  - { key: v, title: Other }\n  - { key: u, title: Used }\n").unwrap();
    wait_until("a's new keys to bind", || binding_target(&mut conn, "a", "inbox.v").is_some() && binding_target(&mut conn, "a", "inbox.u").is_some());
    let other = binding_target(&mut conn, "a", "inbox.v").unwrap();
    let used = binding_target(&mut conn, "a", "inbox.u").unwrap();
    std::fs::write(team.join("ktrlr-plugins.yaml"), "schema: 1\nname: team\nplugins:\n  - {name: b, folder: b, description: \"b plugin\"}\n").unwrap();
    wait_until("a's bindings to show as orphaned", || binding_rows(&mut conn).iter().filter(|row| row["plugin"] == "a" && row["orphaned"] == true).count() == 3);
    let set = conn.call("plugin_binding.set", json!({"plugin": "b", "binding": "inbox.y", "to": other})).unwrap();
    assert_eq!((set["target"].as_str(), set["adopted"].as_bool()), (Some(other.as_str()), Some(true)), "b takes the orphan's inbox: {set}");
    assert!(!binding_rows(&mut conn).iter().any(|row| row["plugin"] == "a" && row["binding"] == "inbox.v"), "taking the inbox drops the orphan's row");
    assert!(has_inbox(&mut conn, &bee), "the inbox b left stays");

    // plugin.move into another plugin takes an inbox an orphan points at, and drops the orphan.
    set_listing(&h, r#"[{"id": "r1", "title": "Soup"}]"#);
    conn.call("workflow.put", json!({"workflow": "personal:feed", "text": exec_workflow(&h, EXEC_LISTING, "5s", &used)})).unwrap();
    conn.call("plugin.new", json!({"name": "kitchen"})).unwrap();
    let moved = conn.call("plugin.move", json!({"kind": "workflow", "piece": "personal:feed", "to": "kitchen"})).unwrap();
    assert_eq!(moved["inboxes"][0]["inbox"], used.as_str(), "{moved}");
    assert!(!binding_rows(&mut conn).iter().any(|row| row["plugin"] == "a" && row["binding"] == "inbox.u"), "the orphan went when kitchen took its inbox");
}

#[test]
fn a_plugin_yaml_edit_right_after_an_index_change_is_seen() {
    let h = Harness::start();
    let mut conn = h.conn();
    let team = team_collection(&h, &mut conn, &["a"]);
    let mut entries = "  - {name: a, folder: a, description: \"a plugin\"}\n".to_owned();
    for round in 0..30 {
        // A new plugin folder in the index swaps the folder watcher.
        let extra = format!("extra{round}");
        std::fs::create_dir_all(team.join(&extra)).unwrap();
        entries.push_str(&format!("  - {{name: {extra}, folder: {extra}, description: \"{extra} plugin\"}}\n"));
        std::fs::write(team.join("ktrlr-plugins.yaml"), format!("schema: 1\nname: team\nplugins:\n{entries}")).unwrap();
        // Just past the reload's debounce: the edit lands as the reload swaps the watcher.
        std::thread::sleep(Duration::from_millis(250));
        std::fs::write(team.join("a/plugin.yaml"), format!("schema: 1\ninputs:\n  round{round}: {{ type: string }}\n")).unwrap();
        wait_until(&format!("round {round}'s plugin.yaml to load"), || {
            conn.call("plugin_input.list", json!({"plugin": "a"})).unwrap()["inputs"].as_array().unwrap().iter().any(|row| row["key"] == format!("round{round}"))
        });
    }
}

fn plugin_problems(conn: &mut Conn, plugin: &str) -> Vec<(String, String)> {
    let listed = conn.call("plugin.list", json!({})).unwrap();
    let row = listed["plugins"].as_array().unwrap().iter().find(|row| row["name"] == plugin).unwrap_or_else(|| panic!("no plugin {plugin} in {listed}")).clone();
    row["problems"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap().to_owned(), p["piece"].as_str().unwrap_or_default().to_owned())).collect()
}

#[test]
fn a_plugins_workflow_loads_as_plugin_stem_runs_once_switched_on_and_stays_its_owners_to_edit() {
    let h = Harness::start();
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1"}]"#);
    let team = team_collection(&h, &mut conn, &["lab"]);
    std::fs::write(team.join("lab/workflows/sweep.yaml"), exec_workflow(&h, EXEC_LISTING, "5s", &ci)).unwrap();

    wait_until("the plugin's workflow to load", || job_row_maybe(&mut conn, "workflow:lab:sweep").is_some());
    let row = job_row(&mut conn, "workflow:lab:sweep");
    assert_eq!((row["plugin"].as_str(), row["on"].as_bool(), row["new"].as_bool()), (Some("lab"), Some(false), Some(true)), "a workflow that arrived in a folder starts off: {row}");
    // timing: an off workflow must run nothing
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(exec_runs(&h), 0, "an off workflow runs nothing");

    conn.call("plugin_job.set", json!({"job": "workflow:lab:sweep", "on": true})).unwrap();
    wait_until("the plugin's workflow to deliver", || item_titles(&mut conn, &ci) == ["Build 1"]);
    let listed = conn.call("workflow.list", json!({})).unwrap();
    assert!(listed["workflows"].as_array().unwrap().iter().any(|w| w["id"] == "local/lab:sweep" && w["on"] == true), "{listed}");
    let got = conn.call("workflow.get", json!({"workflow": "lab:sweep"})).unwrap();
    assert!(got["path"].as_str().unwrap().ends_with("team/lab/workflows/sweep.yaml"), "{got}");

    let text = got["text"].as_str().unwrap().to_owned();
    for refused in [
        conn.call("workflow.put", json!({"workflow": "lab:sweep", "text": text})).unwrap_err(),
        conn.call("workflow.delete", json!({"workflow": "lab:sweep"})).unwrap_err(),
        conn.call("piece.rename", json!({"kind": "workflow", "from": "lab:sweep", "to": "lab:other"})).unwrap_err(),
    ] {
        assert_eq!(kind(&refused), "invalid", "{refused}");
    }
    assert!(team.join("lab/workflows/sweep.yaml").is_file(), "another collection's file stays as its owner left it");

    std::fs::write(team.join("lab/workflows/broken.yaml"), "name: [").unwrap();
    wait_until("the broken file to show on its plugin", || plugin_problems(&mut conn, "lab").contains(&("piece".to_owned(), "workflow:lab:broken".to_owned())));
    let in_plugin: Vec<String> = std::fs::read_dir(team.join("lab/workflows")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(in_plugin.iter().all(|name| name.ends_with(".yaml")), "nothing is written into a plugin folder: {in_plugin:?}");
    std::fs::remove_file(team.join("lab/workflows/broken.yaml")).unwrap();
    wait_until("the problem to clear", || !plugin_problems(&mut conn, "lab").iter().any(|(kind, _)| kind == "piece"));

    conn.call("plugin.new", json!({"name": "mine"})).unwrap();
    let made = conn.call("workflow.put", json!({"workflow": "mine:digest", "text": text})).unwrap();
    assert_eq!((made["id"].as_str(), made["created"].as_bool()), (Some("local/mine:digest"), Some(true)), "{made}");
    let file = conn.call("workflow.get", json!({"workflow": "mine:digest"})).unwrap()["path"].as_str().unwrap().to_owned();
    assert!(file.ends_with("mine/workflows/digest.yaml"), "a plugin of your own collection takes edits in its folder: {file}");
    assert_eq!(job_row(&mut conn, "workflow:mine:digest")["on"], true, "a workflow made here runs here");
}

fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() { found.extend(files_under(&path)) } else { found.push(path) }
    }
    found
}

fn inbox_rows(conn: &mut Conn) -> (Vec<Value>, Vec<Value>) {
    let listed = conn.call("inbox.list", json!({})).unwrap();
    (listed["inboxes"].as_array().unwrap().clone(), listed["folders"].as_array().unwrap().clone())
}

/// Writes `plugins.<plugin>.inputs.<key>` into plugins.json by hand, keeping the rest of the file.
fn set_input_by_hand(config_home: &Path, plugin: &str, key: &str, value: Value) {
    let path = config_home.join("plugins.json");
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    file["plugins"][plugin]["inputs"][key] = value;
    std::fs::write(path, file.to_string()).unwrap();
}

#[test]
fn homelab_runs_from_its_plugin_folder_by_inbox_keys_and_env_and_keeps_its_inbox_items_and_unread_marks() {
    let h = Harness::start();
    let mut conn = h.conn();
    // Today: an Alerts inbox in a Homelab folder, filled by a workflow that names the inbox by id.
    let folder = conn.call("inbox_folder.create", json!({"name": "Homelab"})).unwrap()["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
    let alerts = conn.call("inbox.create", json!({"title": "Alerts", "folder": folder})).unwrap()["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
    set_listing(&h, r#"[{"id": "a1", "title": "Disk full"}, {"id": "a2", "title": "Node down"}]"#);
    conn.call("workflow.put", json!({"workflow": "personal:homelab", "text": exec_workflow(&h, EXEC_LISTING, "5s", &alerts)})).unwrap();
    wait_until("today's workflow to deliver", || item_titles(&mut conn, &alerts).len() == 2);
    conn.call("inbox.seen", json!({"inbox": alerts})).unwrap();
    conn.call("workflow.delete", json!({"workflow": "personal:homelab"})).unwrap();

    // The plugin: no inbox id and no absolute path in any of its files.
    let team = team_collection(&h, &mut conn, &["homelab"]);
    let plugin = team.join("homelab");
    executable(
        &plugin.join("scripts/items.sh"),
        "#!/bin/sh\npwd > \"$KTRLR_PLUGIN_STATE/cwd\"\nprintf '%s' \"$KTRLR_INBOX_ALERTS\" > \"$KTRLR_PLUGIN_STATE/inbox\"\necho \"[{\\\"id\\\": \\\"r-$1\\\", \\\"title\\\": \\\"Repo $1\\\"}]\"\n",
    );
    std::fs::write(
        plugin.join("plugin.yaml"),
        "schema: 1\ninputs:\n  gitea_repo: { type: string, default: hay-kot/infra }\ninboxes:\n  - { key: alerts, title: Alerts, folder: Homelab }\n  - { key: infra_prs, title: Open PRs, folder: infra }\ndrive:\n  - { key: notes, project: workspaces/homelab }\n",
    )
    .unwrap();
    std::fs::write(
        plugin.join("workflows/homelab.yaml"),
        "name: Homelab\nnodes:\n  - id: alerts-source\n    type: exec\n    command: '\"$KTRLR_PLUGIN_PATH/scripts/items.sh\" \"$KTRLR_INPUT_GITEA_REPO\"'\n    timeout: 5s\n  - { id: alerts, type: deliver, inbox: $inbox.alerts }\nwires:\n  - { from: alerts-source, to: alerts }\n",
    )
    .unwrap();
    wait_until("the plugin's workflow to load", || job_row_maybe(&mut conn, "workflow:homelab:homelab").is_some());
    conn.call("plugin_job.set", json!({"job": "workflow:homelab:homelab", "on": true})).unwrap();
    wait_until("the plugin's workflow to deliver into the adopted inbox", || item_titles(&mut conn, &alerts).contains(&"Repo hay-kot/infra".to_owned()));

    let mut titles = item_titles(&mut conn, &alerts);
    titles.sort();
    assert_eq!(titles, ["Disk full", "Node down", "Repo hay-kot/infra"], "the old items stay in the inbox the key took over");
    let (inboxes, folders) = inbox_rows(&mut conn);
    let alerts_row = inboxes.iter().find(|row| row["id"] == format!("local/{alerts}")).unwrap();
    assert_eq!(alerts_row["unread"], 1, "the old items stay read, the new one is unread: {alerts_row}");
    assert_eq!(inboxes.iter().filter(|row| row["title"] == "Alerts").count(), 1, "no second Alerts inbox: {inboxes:?}");
    let infra = folders.iter().find(|row| row["name"] == "infra").unwrap_or_else(|| panic!("the infra folder is made: {folders:?}"));
    let open_prs = inboxes.iter().find(|row| row["title"] == "Open PRs").unwrap_or_else(|| panic!("the Open PRs inbox is made: {inboxes:?}"));
    assert_eq!(open_prs["folder"], infra["id"]);

    let state = h.paths.data_home.join("plugin-state/homelab");
    let cwd = std::fs::read_to_string(state.join("cwd")).unwrap();
    assert_eq!(std::fs::canonicalize(cwd.trim()).unwrap(), std::fs::canonicalize(&plugin).unwrap(), "an exec node of a plugin starts in its folder");
    assert_eq!(std::fs::read_to_string(state.join("inbox")).unwrap(), alerts, "KTRLR_INBOX_ALERTS is the bound inbox");
    assert!(h.paths.data_home.join("drive/workspaces/homelab").is_dir(), "the Drive key makes its folder under drive.root");
    let root = h.dir.path().to_string_lossy().into_owned();
    for file in files_under(&plugin) {
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("in-") && !text.contains(&root), "{} holds an inbox id or an absolute path", file.display());
    }

    let by_id = std::fs::read_to_string(plugin.join("workflows/homelab.yaml")).unwrap().replace("$inbox.alerts", &alerts);
    let refused = conn.call("workflow.put", json!({"workflow": "homelab:homelab", "text": by_id})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("inbox: $inbox.alerts"), "an editor is told to write the key, not this machine's id: {refused}");

    // A value set on this machine wins over the default, live.
    set_input_by_hand(&h.paths.config_home, "homelab", "gitea_repo", json!("hay-kot/other"));
    wait_until("the daemon to reload the hand-edited input", || {
        let listed = conn.call("plugin_input.list", json!({"plugin": "homelab"})).unwrap();
        listed["inputs"].as_array().unwrap().iter().any(|row| row["key"] == "gitea_repo" && row["value"] == "hay-kot/other")
    });
    conn.call("workflow.refresh", json!({"inbox": alerts})).unwrap();
    wait_until("the input's new value to reach the command", || item_titles(&mut conn, &alerts).contains(&"Repo hay-kot/other".to_owned()));

    let refused = conn.call("inbox.delete", json!({"inbox": alerts})).unwrap_err();
    assert_eq!(kind(&refused), "conflict", "an inbox a plugin key delivers to keeps its delete refusal: {refused}");
    let open_prs_id = open_prs["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
    conn.call("inbox.delete", json!({"inbox": open_prs_id})).unwrap();
    wait_until("the dangling binding to show on its plugin", || plugin_problems(&mut conn, "homelab").contains(&("piece".to_owned(), "binding:inbox.infra_prs".to_owned())));
    let (inboxes, _) = inbox_rows(&mut conn);
    assert!(!inboxes.iter().any(|row| row["title"] == "Open PRs"), "a deleted bound inbox is not made again behind the person's back");
}

#[test]
fn a_plugin_chat_node_names_its_workspace_by_key_fills_plugin_refs_in_its_prompt_and_its_chat_gets_the_plugin_env() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    let team = team_collection(&h, &mut conn, &["lab"]);
    let lab = team.join("lab");
    std::fs::create_dir_all(lab.join("workspaces/ops")).unwrap();
    std::fs::write(lab.join("workspaces/ops/agent-workspace.yaml"), format!("version: 6\nname: Ops\ncommand: {}\n", json!(CHAT_COMMAND))).unwrap();
    std::fs::write(
        lab.join("plugin.yaml"),
        "schema: 1\ninputs:\n  repo: { type: string, default: me/infra }\n  days: { type: number, default: 7 }\n  note: { type: string, default: \"{{ session.repo.owner }} {% if true %}x{% endif %}\" }\ninboxes:\n  - { key: log, title: Lab log }\n  - { key: builds, title: Lab builds }\n",
    )
    .unwrap();
    wait_until("the plugin's inboxes to be bound", || {
        let listed = conn.call("plugin_binding.list", json!({"plugin": "lab"})).unwrap();
        listed["bindings"].as_array().unwrap().iter().all(|row| !row["target"].is_null()) && listed["bindings"].as_array().unwrap().len() == 2
    });
    let bound = conn.call("plugin_binding.list", json!({"plugin": "lab"})).unwrap();
    let log = bound["bindings"].as_array().unwrap().iter().find(|row| row["binding"] == "inbox.log").unwrap()["target"].as_str().unwrap().to_owned();

    set_listing(&h, r#"[{"id": "b1", "title": "Build 1"}]"#);
    let chat = "  - id: triage\n    type: chat\n    max_live: 3\n    workspace: $workspace.ops\n    prompt: \"Check {{inputs.repo}} ({{ inputs.note }}), post to {{inbox.log}}: {{title}}\"\n";
    let text = exec_workflow(&h, EXEC_LISTING, "5s", "$inbox.builds").replace("wires:\n", &format!("{chat}wires:\n  - {{ from: builds, to: triage }}\n"));
    std::fs::write(lab.join("workflows/triage.yaml"), text).unwrap();
    wait_until("the workflow to load", || job_row_maybe(&mut conn, "workflow:lab:triage").is_some());
    conn.call("plugin_job.set", json!({"job": "workflow:lab:triage", "on": true})).unwrap();
    let builds = bound["bindings"].as_array().unwrap().iter().find(|row| row["binding"] == "inbox.builds").unwrap()["target"].as_str().unwrap().to_owned();
    // The inbox settles the chat node's baseline before it applies the items, under one lock, so the item showing
    // means the baseline is in.
    wait_until("the first poll to land", || item_titles(&mut conn, &builds).len() == 1);
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1"}, {"id": "b2", "title": "Build 2"}]"#);
    refresh_exec(&h, &mut conn, &builds);

    wait_until("a chat in the plugin's workspace", || scheduled_chats(&mut conn).iter().any(|chat| chat["props"]["ktrlr.workflow"] == "lab:triage/triage"));
    let started = scheduled_chats(&mut conn).into_iter().find(|chat| chat["props"]["ktrlr.workflow"] == "lab:triage/triage").unwrap();
    assert_eq!(started["workspace"], "local/workspace/lab:ops", "{started}");
    // The session row is saved before its agent terminal starts.
    let session = bare(started["id"].as_str().unwrap()).to_owned();
    let agent = test_support::wait_for_some("the chat's agent terminal", || chat_terminals(&h).into_iter().find(|t| t.labels["ktrlr.session"] == session));
    let line = agent.argv.last().unwrap();
    assert!(line.contains(&format!("Check me/infra ({{{{ session.repo.owner }}}} {{% if true %}}x{{% endif %}}), post to {log}: Build 2")), "an input's value stays text: {line}");
    let env = h.fake.core.lock().unwrap().env[&agent.address].clone();
    assert_eq!(env.get("KTRLR_INBOX_LOG"), Some(&log));
    assert_eq!(env.get("KTRLR_INPUT_REPO").map(String::as_str), Some("me/infra"));
    assert_eq!(env.get("KTRLR_INPUT_DAYS").map(String::as_str), Some("7"));
    assert_eq!(std::fs::canonicalize(&env["KTRLR_PLUGIN_PATH"]).unwrap(), std::fs::canonicalize(&lab).unwrap());
    assert_eq!(std::fs::canonicalize(&env["KTRLR_WORKSPACE_PATH"]).unwrap(), std::fs::canonicalize(lab.join("workspaces/ops")).unwrap());
}

#[test]
fn moving_a_workflow_into_a_plugin_keys_its_inboxes_and_keeps_its_items_and_a_copy_starts_off() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = conn.call("inbox_folder.create", json!({"name": "Kitchen"})).unwrap()["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
    let recipes = conn.call("inbox.create", json!({"title": "New recipes", "folder": folder})).unwrap()["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
    set_listing(&h, r#"[{"id": "r1", "title": "Soup"}, {"id": "r2", "title": "Bread"}]"#);
    conn.call("workflow.put", json!({"workflow": "personal:mealie", "text": exec_workflow(&h, EXEC_LISTING, "5s", &recipes)})).unwrap();
    wait_until("the workflow to deliver", || item_titles(&mut conn, &recipes).len() == 2);
    conn.call("inbox.seen", json!({"inbox": recipes})).unwrap();
    conn.call("plugin.new", json!({"name": "kitchen"})).unwrap();

    let moved = conn.call("plugin.move", json!({"kind": "workflow", "piece": "personal:mealie", "to": "kitchen"})).unwrap();
    assert_eq!((moved["from"].as_str(), moved["to"].as_str()), (Some("personal:mealie"), Some("kitchen:mealie")), "{moved}");
    assert_eq!(moved["inboxes"], json!([{"binding": "inbox.new_recipes", "inbox": recipes, "added": true}]), "{moved}");
    assert!(moved["backup"].as_str().is_some_and(|folder| Path::new(folder).join("inbox.db").is_file()), "a move backs up first: {moved}");

    let got = conn.call("workflow.get", json!({"workflow": "kitchen:mealie"})).unwrap();
    let file = got["path"].as_str().unwrap().to_owned();
    assert!(file.ends_with("kitchen/workflows/mealie.yaml"), "{file}");
    let text = got["text"].as_str().unwrap();
    assert!(text.contains("inbox: $inbox.new_recipes") && !text.contains(&recipes), "the file names the inbox by key: {text}");
    let plugin_yaml = std::fs::read_to_string(Path::new(&file).parent().unwrap().parent().unwrap().join("plugin.yaml")).unwrap();
    assert!(plugin_yaml.contains(r#"key: new_recipes, title: "New recipes", folder: "Kitchen""#), "{plugin_yaml}");
    assert!(conn.call("workflow.get", json!({"workflow": "personal:mealie"})).is_err(), "the old file is gone");
    assert_eq!(job_row(&mut conn, "workflow:kitchen:mealie")["on"], true, "its switch moved with it");

    set_listing(&h, r#"[{"id": "r1", "title": "Soup"}, {"id": "r2", "title": "Bread"}, {"id": "r3", "title": "Stew"}]"#);
    refresh_exec(&h, &mut conn, &recipes);
    wait_until("the moved workflow to deliver", || item_titles(&mut conn, &recipes).len() == 3);
    // timing: no item may arrive twice after the third
    std::thread::sleep(Duration::from_millis(300));
    let mut titles = item_titles(&mut conn, &recipes);
    titles.sort();
    assert_eq!(titles, ["Bread", "Soup", "Stew"], "no item is delivered twice");
    let (inboxes, _) = inbox_rows(&mut conn);
    let row = inboxes.iter().find(|row| row["id"] == format!("local/{recipes}")).unwrap();
    assert_eq!(row["unread"], 1, "the read marks stay: {row}");
    assert_eq!(inboxes.iter().filter(|row| row["title"] == "New recipes").count(), 1, "no second inbox: {inboxes:?}");

    conn.call("plugin.new", json!({"name": "pantry"})).unwrap();
    let refused = conn.call("plugin.copy", json!({"kind": "workflow", "piece": "kitchen:mealie", "to": "pantry"})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("which plugin pantry does not declare"), "a key the target lacks is refused: {refused}");
    let pantry = Path::new(&file).parent().unwrap().parent().unwrap().with_file_name("pantry");
    std::fs::write(pantry.join("plugin.yaml"), "schema: 1\ninboxes:\n  - { key: new_recipes, title: Pantry recipes }\n").unwrap();
    wait_until("the pantry key to bind", || conn.call("plugin_binding.list", json!({"plugin": "pantry"})).unwrap()["bindings"][0]["target"].is_string());
    let copied = conn.call("plugin.copy", json!({"kind": "workflow", "piece": "kitchen:mealie", "to": "pantry"})).unwrap();
    assert_eq!((copied["to"].as_str(), copied["backup"].as_str()), (Some("pantry:mealie"), None), "{copied}");
    wait_until("the copy to load", || job_row_maybe(&mut conn, "workflow:pantry:mealie").is_some());
    assert_eq!(job_row(&mut conn, "workflow:pantry:mealie")["on"], false, "a copy starts off, so it delivers nothing twice");
    assert!(conn.call("workflow.get", json!({"workflow": "kitchen:mealie"})).is_ok(), "the original stays");
    let refused = conn.call("plugin.move", json!({"kind": "workflow", "piece": "pantry:mealie", "to": "kitchen"})).unwrap_err();
    assert_eq!(kind(&refused), "invalid", "a workflow that is there already is refused: {refused}");
}

/// t-cmewt8xw: switching a copy on and its original off delivered every exec item a second time, because exec items were keyed by
/// the workflow's own id. A copy keys them as its original does, and a move takes the key with it, so whichever runs finds the same
/// items: one per source key in each inbox, after every swap.
#[test]
fn a_copy_or_a_move_that_takes_over_finds_the_same_exec_and_github_items() {
    let h = Harness::start();
    fake_search_gh(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z"), (8, "Fix poll", "2026-12-05T11:00:00Z")]));
    let mut conn = h.conn();
    let builds = new_inbox(&mut conn, "Builds");
    let prs = new_inbox(&mut conn, "Reviews");
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1"}, {"id": "b2", "title": "Build 2"}]"#);
    let dir = h.paths.data_home.display();
    let command = serde_json::to_string(EXEC_LISTING).unwrap();
    let text = format!(
        "name: Feeds\nnodes:\n  - id: builds\n    type: exec\n    command: {command}\n    timeout: 5s\n    env: {{ LIST_DIR: \"{dir}\" }}\n  - {{ id: to-builds, type: deliver, inbox: {builds} }}\n  - {{ id: prs, type: github, query: \"is:open is:pr\" }}\n  - {{ id: to-prs, type: deliver, inbox: {prs} }}\nwires:\n  - {{ from: builds, to: to-builds }}\n  - {{ from: prs, to: to-prs }}\n"
    );
    conn.call("workflow.put", json!({"workflow": "personal:feeds", "text": text})).unwrap();
    wait_until("both sources to deliver", || item_titles(&mut conn, &builds).len() == 2 && item_titles(&mut conn, &prs).len() == 2);
    let once = |conn: &mut Conn, step: &str| {
        let mut got = (item_titles(conn, &builds), item_titles(conn, &prs));
        got.0.sort();
        got.1.sort();
        assert_eq!(got, (vec!["Build 1".to_owned(), "Build 2".to_owned()], vec!["Add inbox".to_owned(), "Fix poll".to_owned()]), "{step}: one item per key in each inbox");
    };
    // Waits for a poll of each source after a swap: the exec command runs, and `gh` searches.
    let poll_both = |conn: &mut Conn| {
        let searched = gh_polls(&h);
        refresh_exec(&h, conn, &builds);
        conn.call("workflow.refresh", json!({"inbox": prs})).unwrap();
        wait_until("a search", || gh_polls(&h) > searched);
        std::thread::sleep(Duration::from_millis(300));
    };

    conn.call("plugin.new", json!({"name": "lab"})).unwrap();
    conn.call("plugin.copy", json!({"kind": "workflow", "piece": "personal:feeds", "to": "lab"})).unwrap();
    wait_until("the copy to load", || job_row_maybe(&mut conn, "workflow:lab:feeds").is_some());
    conn.call("plugin_job.set", json!({"job": "workflow:personal:feeds", "on": false})).unwrap();
    conn.call("plugin_job.set", json!({"job": "workflow:lab:feeds", "on": true})).unwrap();
    poll_both(&mut conn);
    once(&mut conn, "the copy took over");

    // A new key reaches the same items whichever workflow runs it.
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1"}, {"id": "b2", "title": "Build 2"}, {"id": "b3", "title": "Build 3"}]"#);
    refresh_exec(&h, &mut conn, &builds);
    wait_until("the copy to deliver the new key", || item_titles(&mut conn, &builds).len() == 3);
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1"}, {"id": "b2", "title": "Build 2"}]"#);
    conn.call("plugin_job.set", json!({"job": "workflow:lab:feeds", "on": false})).unwrap();
    conn.call("plugin_job.set", json!({"job": "workflow:personal:feeds", "on": true})).unwrap();
    poll_both(&mut conn);
    once(&mut conn, "the original took back over");

    // A move: the same workflow file, moved with its state into a plugin whose inboxes are its own.
    let more_builds = new_inbox(&mut conn, "More builds");
    let more_prs = new_inbox(&mut conn, "More reviews");
    let more = text.replace("name: Feeds", "name: More").replace(&builds, &more_builds).replace(&prs, &more_prs);
    conn.call("workflow.put", json!({"workflow": "personal:more", "text": more})).unwrap();
    wait_until("both sources to deliver", || item_titles(&mut conn, &more_builds).len() == 2 && item_titles(&mut conn, &more_prs).len() == 2);
    conn.call("plugin.new", json!({"name": "pantry"})).unwrap();
    conn.call("plugin.move", json!({"kind": "workflow", "piece": "personal:more", "to": "pantry"})).unwrap();
    wait_until("the moved workflow to load", || job_row_maybe(&mut conn, "workflow:pantry:more").is_some());
    let searched = gh_polls(&h);
    refresh_exec(&h, &mut conn, &more_builds);
    conn.call("workflow.refresh", json!({"inbox": more_prs})).unwrap();
    wait_until("a search", || gh_polls(&h) > searched);
    std::thread::sleep(Duration::from_millis(300));
    let mut got = (item_titles(&mut conn, &more_builds), item_titles(&mut conn, &more_prs));
    got.0.sort();
    got.1.sort();
    assert_eq!(got, (vec!["Build 1".to_owned(), "Build 2".to_owned()], vec!["Add inbox".to_owned(), "Fix poll".to_owned()]), "the move: one item per key in each inbox");
}

#[test]
fn moving_a_workspace_into_a_plugin_keeps_its_schedule_switch_and_a_copy_takes_only_its_authored_files() {
    let h = Harness::start();
    let mut conn = h.conn();
    let schedule = json!({"id": "daily", "cron": "0 9 * * *", "prompt": "check in", "on_missed": "skip"});
    conn.call("workspace.create", json!({"plugin": "personal", "machine": "local", "dir": "notes", "name": "Notes", "context": "Be brief.", "schedules": [schedule]})).unwrap();
    assert_eq!(job_row(&mut conn, "schedule:personal:notes#daily")["on"], true);
    let root = personal(&h.paths.config_home).join("workspaces");
    std::fs::write(root.join("notes/notes.md"), "mine\n").unwrap();
    conn.call("plugin.new", json!({"name": "lab"})).unwrap();

    let chat = conn.call("session.create", json!({"name": "Ask", "workspace": "local/workspace/personal:notes"})).unwrap()["id"].as_str().unwrap().to_owned();
    let refused = conn.call("plugin.move", json!({"kind": "workspace", "piece": "personal:notes", "to": "lab"})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("could be resumed"), "a chat that could be resumed blocks a move: {refused}");
    conn.call("session.delete", json!({"session": chat})).unwrap();

    let moved = conn.call("plugin.move", json!({"kind": "workspace", "piece": "personal:notes", "to": "lab"})).unwrap();
    assert_eq!((moved["from"].as_str(), moved["to"].as_str()), (Some("personal:notes"), Some("lab:notes")), "{moved}");
    assert!(moved["backup"].as_str().is_some_and(|folder| Path::new(folder).join("sessions.db").is_file()), "a move backs up first: {moved}");
    assert!(!root.join("notes").exists(), "the folder left the root");
    let listed = conn.call("workspace.list", json!({})).unwrap();
    let row = listed["workspaces"].as_array().unwrap().iter().find(|row| row["id"] == "local/workspace/lab:notes").unwrap_or_else(|| panic!("no lab:notes in {listed}")).clone();
    let folder = Path::new(row["path"].as_str().unwrap()).to_path_buf();
    assert!(folder.join("notes.md").is_file() && folder.join("AGENTS.gen.md").is_file(), "the files moved and the agent files are generated: {}", folder.display());
    assert_eq!(job_row(&mut conn, "schedule:lab:notes#daily")["on"], true, "its schedule switch moved with it");

    conn.call("plugin.new", json!({"name": "pantry"})).unwrap();
    let copied = conn.call("plugin.copy", json!({"kind": "workspace", "piece": "lab:notes", "to": "pantry"})).unwrap();
    assert_eq!((copied["to"].as_str(), copied["backup"].clone()), (Some("pantry:notes"), Value::Null), "{copied}");
    let copy = folder.parent().unwrap().parent().unwrap().with_file_name("pantry").join("workspaces/notes");
    assert!(copy.join("agent-workspace.yaml").is_file() && copy.join("notes.md").is_file(), "the copy has the authored files: {}", copy.display());
    assert!(folder.join("notes.md").is_file(), "the original stays");
    wait_until("the copy's schedule to list", || job_row_maybe(&mut conn, "schedule:pantry:notes#daily").is_some());
    assert_eq!(job_row(&mut conn, "schedule:pantry:notes#daily")["on"], false, "a copy's schedule starts off");
    let again = conn.call("plugin.copy", json!({"kind": "workspace", "piece": "lab:notes", "to": "pantry"})).unwrap_err();
    assert_eq!(kind(&again), "invalid", "a folder that is there already is refused: {again}");
}

#[test]
fn a_plugin_cron_takes_its_schedule_from_an_input_and_follows_a_new_value() {
    let h = Harness::start();
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-07T09:00:30");
    let team = team_collection(&h, &mut conn, &["lab"]);
    let lab = team.join("lab");
    std::fs::write(lab.join("plugin.yaml"), "schema: 1\ninputs:\n  when: { type: cron, default: \"0 9 * * *\" }\ninboxes:\n  - { key: ticks, title: Ticks }\n").unwrap();
    std::fs::write(
        lab.join("workflows/tick.yaml"),
        "name: Tick\nnodes:\n  - { id: tick, type: cron, schedule: $inputs.when, missed: skip }\n  - { id: to, type: deliver, inbox: $inbox.ticks }\nwires:\n  - { from: tick, to: to }\n",
    )
    .unwrap();
    wait_until("the workflow to load", || job_row_maybe(&mut conn, "workflow:lab:tick").is_some());
    conn.call("plugin_job.set", json!({"job": "workflow:lab:tick", "on": true})).unwrap();
    let ticks = || {
        let mut conn = h.conn();
        let listed = conn.call("plugin_binding.list", json!({"plugin": "lab"})).unwrap();
        listed["bindings"][0]["target"].as_str().map(str::to_owned)
    };
    wait_until("the inbox key to bind", || ticks().is_some());
    let inbox = ticks().unwrap();
    wait_until("the default's due time", || item_titles(&mut conn, &inbox) == ["tick 2026-12-07 09:00"]);

    // The clock moves first: the new schedule polls at once, and its due time must be fresh then.
    *h.clock.lock().unwrap() = at("2026-12-07T10:00:30");
    conn.call("plugin_input.set", json!({"plugin": "lab", "key": "when", "value": "0 10 * * *"})).unwrap();
    wait_until("the new value's due time", || item_titles(&mut conn, &inbox).contains(&"tick 2026-12-07 10:00".to_owned()));

    let bad = conn.call("plugin_input.set", json!({"plugin": "lab", "key": "when", "value": "every day"})).unwrap_err();
    assert_eq!(kind(&bad), "invalid", "a cron input refuses a value that does not parse: {bad}");
}

#[test]
fn a_cron_input_with_no_value_is_a_problem_in_the_inputs_section_until_it_is_set() {
    let h = Harness::start();
    let mut conn = h.conn();
    let team = team_collection(&h, &mut conn, &["lab"]);
    let lab = team.join("lab");
    std::fs::write(lab.join("plugin.yaml"), "schema: 1\ninputs:\n  when: { type: cron }\ninboxes:\n  - { key: ticks, title: Ticks }\n").unwrap();
    std::fs::write(
        lab.join("workflows/tick.yaml"),
        "name: Tick\nnodes:\n  - { id: tick, type: cron, schedule: $inputs.when }\n  - { id: to, type: deliver, inbox: $inbox.ticks }\nwires:\n  - { from: tick, to: to }\n",
    )
    .unwrap();
    let problems = |conn: &mut Conn| -> Vec<Value> {
        let listed = conn.call("plugin.list", json!({})).unwrap();
        let lab = listed["plugins"].as_array().unwrap().iter().find(|row| row["name"] == "lab").unwrap_or_else(|| panic!("no lab in {listed}")).clone();
        lab["problems"].as_array().unwrap().clone()
    };
    wait_until("the input's problem", || problems(&mut conn).iter().any(|p| p["piece"] == "input:when"));
    let problem = problems(&mut conn).into_iter().find(|p| p["piece"] == "input:when").unwrap();
    assert_eq!((problem["kind"].as_str(), problem["section"].as_str(), problem["settings"].as_str()), (Some("piece"), Some("inputs"), Some("app.settings:plugin:lab#inputs@local")), "{problem}");
    assert!(problem["message"].as_str().is_some_and(|m| m.contains("input when has no value on this machine")), "{problem}");
    assert!(!problems(&mut conn).iter().any(|p| p["piece"] == "workflow:lab:tick"), "the input's problem is not the workflow's too");

    conn.call("plugin_input.set", json!({"plugin": "lab", "key": "when", "value": "0 9 * * *"})).unwrap();
    wait_until("the workflow to load with the value", || job_row_maybe(&mut conn, "workflow:lab:tick").is_some());
    wait_until("the problem to clear", || !problems(&mut conn).iter().any(|p| p["piece"] == "input:when"));
}

#[test]
fn an_input_takes_only_its_options_and_bounds_and_a_stored_value_that_stops_fitting_is_unused() {
    let h = Harness::start();
    let mut conn = h.conn();
    let team = team_collection(&h, &mut conn, &["lab"]);
    let manifest = team.join("lab/plugin.yaml");
    std::fs::write(&manifest, "schema: 1\ninputs:\n  region: { type: string, about: Where the lab runs, options: [eu, us], default: eu }\n  days: { type: number, min: 1, max: 30 }\n").unwrap();
    let row = |conn: &mut Conn, key: &str| {
        let listed = conn.call("plugin_input.list", json!({"plugin": "lab"})).unwrap();
        listed["inputs"].as_array().unwrap().iter().find(|row| row["key"] == key).cloned()
    };
    wait_until("the inputs to list", || row(&mut conn, "days").is_some());
    let listed = conn.call("plugin_input.list", json!({"plugin": "lab"})).unwrap();
    let keys: Vec<&str> = listed["inputs"].as_array().unwrap().iter().filter_map(|row| row["key"].as_str()).collect();
    assert_eq!(keys, ["region", "days"], "inputs list in the order plugin.yaml writes them");
    let region = row(&mut conn, "region").unwrap();
    assert_eq!((region["about"].as_str(), region["options"].clone()), (Some("Where the lab runs"), json!(["eu", "us"])), "{region}");
    let days = row(&mut conn, "days").unwrap();
    assert_eq!((days["min"].as_f64(), days["max"].as_f64(), days.get("options")), (Some(1.0), Some(30.0), None), "{days}");

    for (key, value, why) in [("region", json!("mars"), "is not one of"), ("days", json!(31), "above the maximum 30"), ("days", json!("0"), "below the minimum 1")] {
        let refused = conn.call("plugin_input.set", json!({"plugin": "lab", "key": key, "value": value})).unwrap_err();
        assert_eq!(kind(&refused), "invalid", "{refused}");
        assert!(refused.to_string().contains(why), "{why}: {refused}");
    }
    conn.call("plugin_input.set", json!({"plugin": "lab", "key": "days", "value": "30"})).unwrap();
    assert_eq!((row(&mut conn, "days").unwrap()["set"].as_bool(), row(&mut conn, "days").unwrap().get("unused")), (Some(true), None));

    std::fs::write(&manifest, "schema: 1\ninputs:\n  region: { type: string, options: [eu, us], default: eu }\n  days: { type: number, min: 1, max: 14 }\n").unwrap();
    wait_until("the new bounds to apply", || row(&mut conn, "days").unwrap()["max"].as_f64() == Some(14.0));
    let days = row(&mut conn, "days").unwrap();
    assert_eq!(days["value"], json!(30.0), "the machine keeps what it set: {days}");
    assert_eq!((days["unused"].as_str(), days["set"].as_bool()), (Some("30 is above the maximum 14"), Some(false)), "{days}");
}

fn job_row_maybe(conn: &mut Conn, job: &str) -> Option<Value> {
    let listed = conn.call("plugin_job.list", json!({})).unwrap();
    listed["jobs"].as_array().unwrap().iter().find(|row| row["job"] == job).cloned()
}

#[test]
fn a_slow_exec_in_one_plugin_does_not_hold_back_another_plugins_cron() {
    let h = Harness::start();
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-07T09:00:30");
    let ci = new_inbox(&mut conn, "Builds");
    let mornings = new_inbox(&mut conn, "Mornings");
    let team = team_collection(&h, &mut conn, &["lab", "ops"]);
    for job in ["workflow:lab:ci", "workflow:ops:mornings"] {
        switch_jobs(&h.paths.config_home, &[(job, true)]);
    }
    let started = h.paths.data_home.join("slow-started");
    let done = h.paths.data_home.join("slow-done");
    std::fs::write(team.join("lab/workflows/ci.yaml"), exec_workflow(&h, "touch \"$LIST_DIR/slow-started\"; sleep 4; touch \"$LIST_DIR/slow-done\"; echo []", "30s", &ci)).unwrap();
    wait_until("the slow command to start", || started.exists());

    let cron = format!(
        "name: Mornings\nnodes:\n  - id: morning\n    type: cron\n    schedule: \"0 9 * * *\"\n    missed: skip\n  - id: to\n    type: deliver\n    inbox: {mornings}\nwires:\n  - {{ from: morning, to: to }}\n"
    );
    std::fs::write(team.join("ops/workflows/mornings.yaml"), cron).unwrap();
    wait_until("the other plugin's due time to land", || item_titles(&mut conn, &mornings) == ["morning 2026-12-07 09:00"]);
    assert!(!done.exists(), "the cron landed while the exec command still ran");
    wait_until("the slow command's answer", || source_row(&mut conn, "local/lab:ci/builds")["last_poll_at"].is_number());
    let triggers = ["workflow:lab:ci", "workflow:ops:mornings"].map(|job| job_row_maybe(&mut conn, job).and_then(|row| row["trigger"].as_str().map(str::to_owned)));
    assert_eq!(triggers, [Some("Command every 5m".to_owned()), Some("Every day at 9:00".to_owned())], "a workflow's job row says what its sources poll on (the exec's default interval)");
}

// ---- plugins and jobs -----------------------------------------------------------

fn personal_row(conn: &mut Conn) -> Value {
    let listed = conn.call("plugin.list", json!({})).unwrap();
    listed["plugins"].as_array().unwrap().iter().find(|row| row["name"] == "personal").unwrap_or_else(|| panic!("no personal plugin in {listed}")).clone()
}

fn job_pieces(row: &Value) -> Vec<String> {
    row["problems"].as_array().unwrap().iter().filter(|problem| problem["kind"] == "job").map(|problem| problem["piece"].as_str().unwrap().to_owned()).collect()
}

/// An exec workflow that appends a line to `<name>.log` in the data home each time it runs.
fn counting_workflow(h: &Harness, name: &str, inbox: &str) -> String {
    exec_workflow(h, &format!("echo run >> \"$LIST_DIR/{name}.log\"; echo []"), "5s", inbox)
}

fn runs_of(h: &Harness, name: &str) -> usize {
    std::fs::read_to_string(h.paths.data_home.join(format!("{name}.log"))).map_or(0, |log| log.lines().count())
}

fn refresh_counted(h: &Harness, conn: &mut Conn, name: &str, inbox: &str) {
    let before = runs_of(h, name);
    conn.call("workflow.refresh", json!({"inbox": inbox})).unwrap();
    wait_until("the command to run again", || runs_of(h, name) > before);
}

#[test]
fn a_job_that_panics_is_a_problem_on_its_plugin_until_it_works_again() {
    let h = Harness::start();
    let mut conn = h.conn();
    let (broken_inbox, other_inbox) = (new_inbox(&mut conn, "Broken"), new_inbox(&mut conn, "Other"));
    write_workflow(&h, "broken", &counting_workflow(&h, "broken", &broken_inbox));
    write_workflow(&h, "other", &counting_workflow(&h, "other", &other_inbox));
    wait_until("both workflows to poll", || runs_of(&h, "broken") > 0 && runs_of(&h, "other") > 0);
    assert_eq!(job_pieces(&personal_row(&mut conn)), Vec::<String>::new());

    *h.fake.panic_on.lock().unwrap() = Some("personal:broken/builds".into());
    conn.call("workflow.refresh", json!({"inbox": broken_inbox})).unwrap();
    wait_until("the panic to show on its plugin", || job_pieces(&personal_row(&mut conn)) == ["workflow:personal:broken"]);
    let row = personal_row(&mut conn);
    assert_eq!((row["state"].as_str(), row["enabled"].as_bool()), (Some("problem"), Some(true)), "{row}");
    assert!(row["problems"][0]["message"].as_str().is_some_and(|message| message.contains("failed inside ktrlr")), "{row}");

    refresh_counted(&h, &mut conn, "other", &other_inbox);
    assert_eq!(job_pieces(&personal_row(&mut conn)), ["workflow:personal:broken"], "the other workflow's good run does not clear it");

    *h.fake.panic_on.lock().unwrap() = None;
    conn.call("workflow.refresh", json!({"inbox": broken_inbox})).unwrap();
    wait_until("the problem to clear", || job_pieces(&personal_row(&mut conn)).is_empty());
    assert_eq!(personal_row(&mut conn)["state"], "ok");
}

#[test]
fn a_schedule_that_panics_is_a_problem_on_its_plugin_until_it_works_again() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    *h.fake.panic_on.lock().unwrap() = Some("personal:home/daily".into());
    tick(&h, "2026-12-05T09:00:10");
    wait_until("the panic to show on its plugin", || job_pieces(&personal_row(&mut conn)) == ["schedule:personal:home#daily"]);

    *h.fake.panic_on.lock().unwrap() = None;
    tick(&h, "2026-12-05T09:00:40");
    wait_until("the problem to clear", || job_pieces(&personal_row(&mut conn)).is_empty());
}

#[test]
fn disabling_a_plugin_stops_its_workflows_and_schedules_and_enabling_it_resumes_them() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    settle(&h);
    let inbox = new_inbox(&mut conn, "Counted");
    write_workflow(&h, "counted", &counting_workflow(&h, "counted", &inbox));
    wait_until("the workflow to poll", || runs_of(&h, "counted") > 0);

    conn.call("plugin.disable", json!({"plugin": "personal"})).unwrap();
    let reason = "plugin personal is disabled on this machine";
    let workflow = conn.call("workflow.list", json!({})).unwrap()["workflows"].as_array().unwrap().iter().find(|row| row["id"] == "local/personal:counted").cloned().unwrap();
    assert_eq!(workflow["stopped"], reason, "{workflow}");
    let listed = conn.call("schedule.list", json!({})).unwrap();
    assert!(listed["schedules"].as_array().unwrap().is_empty(), "a disabled plugin's workspaces are not loaded, so they list no schedules: {listed}");

    let before = runs_of(&h, "counted");
    conn.call("workflow.refresh", json!({"inbox": inbox})).unwrap();
    // timing: a disabled plugin must poll nothing
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(runs_of(&h, "counted"), before, "a disabled plugin's workflow polls nothing, even on a refresh");
    assert_eq!(tick(&h, "2026-12-05T09:00:10"), 0, "a disabled plugin's schedule does not fire");

    conn.call("plugin.enable", json!({"plugin": "personal"})).unwrap();
    wait_until("the workflow to poll again", || runs_of(&h, "counted") > before);
    let workflow = conn.call("workflow.list", json!({})).unwrap()["workflows"].as_array().unwrap().iter().find(|row| row["id"] == "local/personal:counted").cloned().unwrap();
    assert!(workflow.get("stopped").is_none(), "{workflow}");
    wait_until("the schedule to list again", || conn.call("schedule.list", json!({})).unwrap()["schedules"].as_array().unwrap().len() == 1);
    assert!(schedule_row(&mut conn, "daily").get("stopped").is_none());
    assert_eq!(tick(&h, "2026-12-05T09:00:40"), 1, "an off plugin's workspaces do not load, so on_missed: run makes up the due time that came while it was off");
}

// ---- exec sources ---------------------------------------------------------------

fn exec_workflow(h: &Harness, command: &str, timeout: &str, inbox: &str) -> String {
    let dir = h.paths.data_home.display();
    let command = serde_json::to_string(command).unwrap();
    format!(
        "name: Ci\nnodes:\n  - id: builds\n    type: exec\n    command: {command}\n    timeout: {timeout}\n    env: {{ LIST_DIR: \"{dir}\" }}\n  - id: ci\n    type: deliver\n    inbox: {inbox}\nwires:\n  - {{ from: builds, to: ci }}\n"
    )
}

/// Logs the run after it read the listing: `refresh_exec` returns once a run is logged, and a listing set after that must reach the
/// next poll, never one still running. Logged first, a poll could read a listing the test set after it returned, and a start
/// node's first poll only records the ids it sees.
const EXEC_LISTING: &str = "cat \"$LIST_DIR/list.json\"; echo run >> \"$LIST_DIR/exec-runs.log\"";

fn exec_runs(h: &Harness) -> usize {
    std::fs::read_to_string(h.paths.data_home.join("exec-runs.log")).map_or(0, |log| log.lines().count())
}

fn set_listing(h: &Harness, text: &str) {
    std::fs::write(h.paths.data_home.join("list.json"), text).unwrap();
}

fn refresh_exec(h: &Harness, conn: &mut Conn, inbox: &str) {
    let before = exec_runs(h);
    conn.call("workflow.refresh", json!({"inbox": inbox})).unwrap();
    wait_until("the exec command to run again", || exec_runs(h) > before);
}

fn source_error(conn: &mut Conn) -> Value {
    sources(conn)[0]["error"].clone()
}

fn notify_rows(conn: &mut Conn) -> Vec<Value> {
    conn.call("notification.list", json!({"kind": "inbox"})).unwrap()["notifications"].as_array().unwrap().clone()
}

fn workflow_chats(conn: &mut Conn) -> Vec<Value> {
    scheduled_chats(conn).into_iter().filter(|chat| chat["props"]["ktrlr.workflow"] == "personal:ci/triage").collect()
}

#[test]
fn a_workflow_chat_node_baselines_then_starts_one_framed_chat_per_new_id_within_max_live() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    let build = |n: u32| format!(r#"{{"id": "b{n}", "title": "Build {n}", "url": "https://ci.example/b/{n}"}}"#);
    set_listing(&h, &format!("[{}]", build(1)));
    let text = exec_workflow(&h, EXEC_LISTING, "5s", &ci)
        .replace("wires:\n", "  - id: triage\n    type: chat\n    workspace: personal:home\n    prompt: \"Look at {{title}}: {{url}}\"\nwires:\n  - { from: builds, to: triage }\n");
    write_workflow(&h, "ci", &text);
    wait_until("the first poll to land", || item_titles(&mut conn, &ci).len() == 1);
    // timing: the first poll must start no chat
    std::thread::sleep(Duration::from_millis(300));
    assert!(workflow_chats(&mut conn).is_empty(), "the first poll only records");

    set_listing(&h, &format!("[{}, {}, {}]", build(1), build(2), build(3)));
    refresh_exec(&h, &mut conn, &ci);
    wait_until("a chat for the first new build", || workflow_chats(&mut conn).len() == 1);
    let chat = workflow_chats(&mut conn)[0].clone();
    assert_eq!((chat["workspace"].as_str(), chat["props"]["ktrlr.workflow_item"].as_str()), (Some(HOME), Some("b2")), "{chat}");
    assert!(chat["name"].as_str().unwrap().starts_with("Build 2"), "{chat}");
    // The session record lands before its agent terminal does.
    wait_until("the chat's agent terminal", || !chat_terminals(&h).is_empty());
    let line = chat_terminals(&h)[0].argv.last().unwrap().clone();
    assert!(line.contains("\"triage\" node of the workflow \"Ci\"") && line.contains("Look at Build 2: https://ci.example/b/2") && line.contains("ktrl session end"), "{line}");
    // The run is recorded once the chat exists, so the chat can show first.
    wait_until("the start run to finish", || conn.call("run.list", json!({"kind": "unattended.start"})).unwrap()["runs"][0]["status"] == "succeeded");
    let runs = conn.call("run.list", json!({"kind": "unattended.start"})).unwrap();
    assert_eq!((runs["runs"].as_array().unwrap().len(), runs["runs"][0]["status"].as_str(), runs["runs"][0]["links"]["session_id"].as_str()), (1, Some("succeeded"), chat["id"].as_str()), "{runs}");

    refresh_exec(&h, &mut conn, &ci);
    // timing: max_live must hold the next chat back
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(workflow_chats(&mut conn).len(), 1, "max_live 1 holds build 3 while the chat of build 2 is active");

    conn.call("session.stop", json!({"session": chat["id"]})).unwrap();
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the held build to start", || workflow_chats(&mut conn).len() == 2);
    let items: Vec<String> = workflow_chats(&mut conn).iter().map(|chat| chat["props"]["ktrlr.workflow_item"].as_str().unwrap().to_owned()).collect();
    assert_eq!(items, ["b2", "b3"], "each id starts once, and build 1 never");
}

#[test]
fn a_workflow_chat_node_reports_a_start_that_fails_and_does_not_retry_it() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, "[]");
    let text =
        exec_workflow(&h, EXEC_LISTING, "5s", &ci).replace("wires:\n", "  - id: triage\n    type: chat\n    workspace: personal:nowhere\n    prompt: go\nwires:\n  - { from: builds, to: triage }\n");
    write_workflow(&h, "ci", &text);
    let node_error = |conn: &mut Conn| sources(conn).as_array().unwrap().iter().find(|row| row["kind"] == "chat").map(|row| row["error"].clone());
    wait_until("the chat node to show", || node_error(&mut conn).is_some());
    refresh_exec(&h, &mut conn, &ci);

    set_listing(&h, r#"[{"id": "b1", "title": "Build 1"}]"#);
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the failed start to show on the node", || node_error(&mut conn).is_some_and(|error| error.as_str().is_some_and(|text| text.contains("nowhere"))));
    let runs = conn.call("run.list", json!({"kind": "unattended.start"})).unwrap();
    assert_eq!((runs["runs"].as_array().unwrap().len(), runs["runs"][0]["status"].as_str()), (1, Some("failed")), "{runs}");
    refresh_exec(&h, &mut conn, &ci);
    // timing: a failed start must not retry
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(conn.call("run.list", json!({"kind": "unattended.start"})).unwrap()["runs"].as_array().unwrap().len(), 1, "a failed start is not retried");
}

const MORNING_CHAT: &str = "name: Mornings\nnodes:\n  - id: morning\n    type: cron\n    schedule: \"0 9 * * *\"\n  - id: triage\n    type: chat\n    workspace: personal:home\n    prompt: good morning\nwires:\n  - { from: morning, to: triage }\n";

fn morning_chats(conn: &mut Conn) -> Vec<String> {
    scheduled_chats(conn)
        .into_iter()
        .filter(|chat| chat["props"]["ktrlr.workflow"] == "personal:mornings/triage")
        .map(|chat| chat["props"]["ktrlr.workflow_item"].as_str().unwrap().to_owned())
        .collect()
}

fn morning_polled_at(conn: &mut Conn) -> Option<i64> {
    sources(conn).as_array().unwrap().iter().find(|row| row["id"] == "local/personal:mornings/morning").and_then(|row| row["last_poll_at"].as_i64())
}

/// Refreshes the cron source at `now` and waits for that poll to land.
fn poll_mornings_at(h: &Harness, conn: &mut Conn, now: &str) {
    *h.clock.lock().unwrap() = at(now);
    let before = morning_polled_at(conn);
    std::thread::sleep(Duration::from_millis(5));
    conn.call("workflow.refresh", json!({"workflow": "personal:mornings"})).unwrap();
    wait_until("the cron source to poll", || morning_polled_at(conn) > before);
}

#[test]
fn a_cron_chat_node_does_not_start_a_due_time_that_came_while_its_workflow_was_off() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-07T09:00:30");
    write_workflow(&h, "mornings", MORNING_CHAT);
    wait_until("the first poll", || morning_polled_at(&mut conn).is_some());
    poll_mornings_at(&h, &mut conn, "2026-12-08T09:00:10");
    wait_until("the chat of an on-time due time", || morning_chats(&mut conn).len() == 1);
    let chat = scheduled_chats(&mut conn).into_iter().find(|chat| chat["props"]["ktrlr.workflow"] == "personal:mornings/triage").unwrap();
    conn.call("session.stop", json!({"session": chat["id"]})).unwrap();

    conn.call("plugin_job.set", json!({"job": "workflow:personal:mornings", "on": false})).unwrap();
    *h.clock.lock().unwrap() = at("2026-12-09T12:00:00");
    // The poller looks at each workflow at least once a second, and has to see this one off.
    std::thread::sleep(Duration::from_millis(1500));
    let before = morning_polled_at(&mut conn);
    conn.call("plugin_job.set", json!({"job": "workflow:personal:mornings", "on": true})).unwrap();
    wait_until("the poll after the switch on", || morning_polled_at(&mut conn) > before);
    poll_mornings_at(&h, &mut conn, "2026-12-09T12:00:30");
    // timing: no run may start for the time the workflow was off
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(morning_chats(&mut conn), ["2026-12-08T09:00:00Z"], "09:00 on the 9th came while the workflow was off");

    poll_mornings_at(&h, &mut conn, "2026-12-10T09:00:10");
    wait_until("the next due time's chat", || morning_chats(&mut conn).len() == 2);
}

#[test]
fn a_cron_chat_node_at_max_live_skips_the_due_time_instead_of_starting_it_late() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-07T09:00:30");
    write_workflow(&h, "mornings", MORNING_CHAT);
    wait_until("the first poll", || morning_polled_at(&mut conn).is_some());
    poll_mornings_at(&h, &mut conn, "2026-12-08T09:00:10");
    wait_until("the first chat", || morning_chats(&mut conn).len() == 1);

    poll_mornings_at(&h, &mut conn, "2026-12-09T09:00:10");
    // timing: max_live must hold the next chat back
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(morning_chats(&mut conn).len(), 1, "max_live 1 while the first chat is active");
    let chat = scheduled_chats(&mut conn).into_iter().find(|chat| chat["props"]["ktrlr.workflow"] == "personal:mornings/triage").unwrap();
    conn.call("session.stop", json!({"session": chat["id"]})).unwrap();
    poll_mornings_at(&h, &mut conn, "2026-12-09T09:30:00");
    // timing: the due time at the cap must not start a chat
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(morning_chats(&mut conn), ["2026-12-08T09:00:00Z"], "the due time at the cap is skipped, not started late");

    poll_mornings_at(&h, &mut conn, "2026-12-10T09:00:10");
    wait_until("the next due time's chat", || morning_chats(&mut conn).len() == 2);
}

#[test]
fn run_now_starts_a_cron_fed_chat_node_off_or_at_its_cap_once_a_minute_and_the_list_shows_next_due_times() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    *h.clock.lock().unwrap() = at("2026-12-07T10:15:30");
    write_workflow(&h, "mornings", MORNING_CHAT);
    wait_until("the first poll", || morning_polled_at(&mut conn).is_some());
    let row = |conn: &mut Conn, id: &str| source_row(conn, id);
    let next = row(&mut conn, "local/personal:mornings/morning")["next"].clone();
    assert_eq!(next.as_array().map(Vec::len), Some(3), "{next}");
    assert_eq!(row(&mut conn, "local/personal:mornings/triage")["runs_now"], json!(true));
    assert!(row(&mut conn, "local/personal:mornings/morning").get("runs_now").is_none(), "a source does not run now");

    conn.call("plugin_job.set", json!({"job": "workflow:personal:mornings", "on": false})).unwrap();
    let ran = conn.call("workflow.run", json!({"workflow": "personal:mornings", "node": "triage"})).unwrap();
    assert_eq!(morning_chats(&mut conn), ["2026-12-07T10:15:00Z"], "a run takes the current minute, with the workflow off: {ran}");
    let chat = scheduled_chats(&mut conn).into_iter().find(|chat| chat["props"]["ktrlr.workflow"] == "personal:mornings/triage").unwrap();
    assert_eq!((ran["session"].as_str(), ran["node"].as_str()), (chat["id"].as_str(), Some("triage")), "{ran}");
    let runs = conn.call("run.list", json!({"kind": "unattended.start"})).unwrap();
    assert_eq!(runs["runs"][0]["id"], ran["run_id"], "{runs}");
    let line = chat_terminals(&h)[0].argv.last().unwrap().clone();
    assert!(line.contains("good morning") && line.contains("ktrl session end"), "{line}");

    let again = conn.call("workflow.run", json!({"workflow": "personal:mornings", "node": "triage"})).unwrap_err();
    assert_eq!(kind(&again), "conflict", "{again}");
    *h.clock.lock().unwrap() = at("2026-12-07T10:16:05");
    conn.call("workflow.run", json!({"workflow": "personal:mornings", "node": "triage"})).unwrap();
    assert_eq!(morning_chats(&mut conn).len(), 2, "the next minute runs again, past max_live 1");

    assert_eq!(kind(&conn.call("workflow.run", json!({"workflow": "personal:mornings", "node": "morning"})).unwrap_err()), "invalid", "a source node does not run");
    assert_eq!(kind(&conn.call("workflow.run", json!({"workflow": "personal:mornings", "node": "nope"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("workflow.run", json!({"workflow": "nope", "node": "triage"})).unwrap_err()), "not_found");
}

#[test]
fn run_now_refuses_a_node_no_cron_feeds_and_one_a_script_keeps_the_message_from() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, "[]");
    let exec = exec_workflow(&h, EXEC_LISTING, "5s", &ci).replace("wires:\n", "  - { id: triage, type: chat, workspace: personal:home, prompt: go }\nwires:\n  - { from: builds, to: triage }\n");
    write_workflow(&h, "ci", &exec);
    let dropped = "name: Quiet\nnodes:\n  - { id: morning, type: cron, schedule: \"0 9 * * *\" }\n  - id: none\n    type: script\n    code: \"return null;\"\n  - { id: triage, type: chat, workspace: personal:home, prompt: go }\nwires:\n  - { from: morning, to: none }\n  - { from: none, to: triage }\n";
    write_workflow(&h, "quiet", dropped);
    wait_until("both workflows to load", || sources(&mut conn).as_array().unwrap().iter().filter(|row| row["kind"] == "chat").count() == 2);
    assert_eq!(source_row(&mut conn, "local/personal:ci/triage").get("runs_now"), None, "an exec-fed node does not run now");

    let unfed = conn.call("workflow.run", json!({"workflow": "personal:ci", "node": "triage"})).unwrap_err();
    assert_eq!(kind(&unfed), "invalid", "{unfed}");
    let blocked = conn.call("workflow.run", json!({"workflow": "personal:quiet", "node": "triage"})).unwrap_err();
    assert!(kind(&blocked) == "invalid" && blocked.to_string().contains("did not reach"), "{blocked}");
    assert!(scheduled_chats(&mut conn).is_empty());
}

#[test]
fn a_workflow_session_node_starts_a_session_from_the_message_and_assigns_its_task() {
    let h = Harness::start();
    let mut conn = h.conn();
    let remote = origin(&h);
    let task = conn.call("task.create", json!({"title": "fix the build", "type": "epic"})).unwrap()["id"].as_str().unwrap().to_owned();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, "[]");
    let text = exec_workflow(&h, EXEC_LISTING, "5s", &ci).replace(
        "wires:\n",
        "  - id: fix\n    type: session\n    remote: \"{{remote}}\"\n    prompt: \"Fix {{title}}\"\n    task: \"{{task}}\"\n    tags: [ci]\nwires:\n  - { from: builds, to: fix }\n",
    );
    write_workflow(&h, "ci", &text);
    let polled = |conn: &mut Conn| sources(conn).as_array().unwrap().iter().find(|row| row["kind"] == "exec").and_then(|row| row["last_poll_at"].as_i64());
    wait_until("the first poll", || polled(&mut conn).is_some());

    set_listing(&h, &json!([{"id": "b1", "title": "Build 1", "remote": remote, "task": task}]).to_string());
    refresh_exec(&h, &mut conn, &ci);
    let started = |conn: &mut Conn| -> Vec<Value> {
        let listed = conn.call("session.list", json!({"state": "all"})).unwrap();
        listed["sessions"].as_array().unwrap().iter().filter(|s| s["props"]["ktrlr.workflow"] == "personal:ci/fix").cloned().collect()
    };
    wait_until("the session to start", || started(&mut conn).len() == 1);
    let session = started(&mut conn)[0].clone();
    assert_eq!((session["kind"].as_str(), session["props"]["ktrlr.workflow_item"].as_str(), session["tags"][0].as_str()), (Some("code"), Some("b1"), Some("ci")), "{session}");
    assert!(session["name"].as_str().unwrap().starts_with("Build 1"), "{session}");
    wait_until("the start run", || conn.call("run.list", json!({"kind": "unattended.start"})).unwrap()["runs"].as_array().is_some_and(|runs| runs.len() == 1));
    let runs = conn.call("run.list", json!({"kind": "unattended.start"})).unwrap();
    assert_eq!((runs["runs"][0]["status"].as_str(), runs["runs"][0]["links"]["session_id"].as_str()), (Some("succeeded"), session["id"].as_str()), "{runs}");
    let shown = conn.call("task.show", json!({"id": task})).unwrap();
    assert_eq!(shown["task"]["session_id"].as_str(), session["id"].as_str(), "{shown}");
}

/// t-lrrlitng: a task node files one task per new item from its templates, under its parent or as an epic without one, and links
/// it to the run.
#[test]
fn a_workflow_task_node_files_one_task_per_new_item_from_its_templates() {
    let h = Harness::start();
    let mut conn = h.conn();
    let epic = conn.call("task.create", json!({"title": "CI failures", "type": "epic"})).unwrap()["id"].as_str().unwrap().to_owned();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, r#"[{"id": "b0", "title": "Build 0"}]"#);
    let nodes = format!(
        "  - id: file\n    type: task\n    title: \"Fix {{{{title}}}}\"\n    desc: \"See {{{{url}}}}\"\n    repo: \"{{{{repo}}}}\"\n    parent: {epic}\n    tags: [ci]\n  - {{ id: root, type: task, title: \"{{{{title}}}}\" }}\nwires:\n  - {{ from: builds, to: file }}\n  - {{ from: builds, to: root }}\n"
    );
    write_workflow(&h, "ci", &exec_workflow(&h, EXEC_LISTING, "5s", &ci).replace("wires:\n", &nodes));
    wait_until("the first poll to land", || item_titles(&mut conn, &ci).len() == 1);
    let filed = |conn: &mut Conn, node: &str| -> Vec<Value> {
        let listed = conn.call("task.list", json!({"status": "all"})).unwrap();
        listed["tasks"].as_array().unwrap().iter().filter(|t| t["props"]["ktrlr.workflow"] == format!("personal:ci/{node}")).cloned().collect()
    };
    assert!(filed(&mut conn, "file").is_empty() && filed(&mut conn, "root").is_empty(), "the first poll only records");

    set_listing(&h, r#"[{"id": "b0", "title": "Build 0"}, {"id": "b1", "title": "Build 1", "repo": "acme/app", "url": "https://ci.example/b/1"}]"#);
    refresh_exec(&h, &mut conn, &ci);
    wait_until("both tasks", || filed(&mut conn, "file").len() == 1 && filed(&mut conn, "root").len() == 1);
    let task = filed(&mut conn, "file").remove(0);
    let shown = conn.call("task.show", json!({"id": task["id"]})).unwrap()["task"].clone();
    assert_eq!(
        (shown["title"].as_str(), shown["desc"].as_str(), shown["repo"].as_str(), shown["parent_id"].as_str(), shown["tags"].clone(), shown["props"]["ktrlr.workflow_item"].as_str()),
        (Some("Fix Build 1"), Some("See https://ci.example/b/1"), Some("acme/app"), Some(epic.as_str()), json!(["ci"]), Some("b1")),
        "{shown}"
    );
    let root = filed(&mut conn, "root").remove(0);
    assert_eq!((root["type"].as_str(), root["title"].as_str()), (Some("epic"), Some("Build 1")), "no parent files an epic: {root}");
    wait_until("the start runs", || conn.call("run.list", json!({"kind": "unattended.start"})).unwrap()["runs"].as_array().is_some_and(|runs| runs.len() == 2));
    let runs = conn.call("run.list", json!({"kind": "unattended.start"})).unwrap();
    let linked: Vec<_> = runs["runs"].as_array().unwrap().iter().map(|run| (run["status"].as_str().unwrap().to_owned(), run["links"]["task_id"].as_str().unwrap_or_default().to_owned())).collect();
    assert!(linked.contains(&("succeeded".to_owned(), bare(task["id"].as_str().unwrap()).to_owned())), "{runs}");

    let polled = |conn: &mut Conn| sources(conn).as_array().unwrap().iter().find(|row| row["kind"] == "exec").unwrap()["last_poll_at"].clone();
    let before = polled(&mut conn);
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the poll to settle", || polled(&mut conn) != before);
    assert_eq!((filed(&mut conn, "file").len(), filed(&mut conn, "root").len()), (1, 1), "an item files its task once");
}

#[test]
fn a_notify_node_baselines_its_first_poll_then_raises_one_inbox_notification_per_new_item() {
    let h = Harness::start();
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1", "repo": "acme/app", "num": 1}]"#);
    let text =
        exec_workflow(&h, EXEC_LISTING, "5s", &ci).replace("wires:\n", "  - id: ping\n    type: notify\n    body: \"{{repo}} #{{num}}\"\n    level: needs\nwires:\n  - { from: builds, to: ping }\n");
    write_workflow(&h, "ci", &text);
    wait_until("the first poll to land", || item_titles(&mut conn, &ci).len() == 1);
    assert!(notify_rows(&mut conn).is_empty(), "the first poll only records");
    assert_eq!(sources(&mut conn).as_array().unwrap().iter().filter(|row| row["kind"] == "notify").count(), 1);

    set_listing(&h, r#"[{"id": "b1", "title": "Build 1", "repo": "acme/app", "num": 1}, {"id": "b2", "title": "Build 2", "repo": "acme/app", "num": 2, "url": "https://ci.example/b/2"}]"#);
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the notification", || !notify_rows(&mut conn).is_empty());
    let rows = notify_rows(&mut conn);
    let titles: Vec<_> = rows.iter().map(|row| (row["title"].as_str(), row["body"].as_str(), row["level"].as_str(), row["source"].as_str())).collect();
    assert_eq!(titles, [(Some("Build 2"), Some("acme/app #2"), Some("needs"), Some("Ci"))], "{rows:?}");
    assert_eq!(rows[0]["kind"], "inbox");
    assert_eq!(rows[0]["target_url"], "https://ci.example/b/2", "a single notification opens the message's url");

    let polled = |conn: &mut Conn| sources(conn).as_array().unwrap().iter().find(|row| row["kind"] == "exec").unwrap()["last_poll_at"].clone();
    let before = polled(&mut conn);
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the poll to settle", || polled(&mut conn) != before);
    assert_eq!(notify_rows(&mut conn).len(), 1, "an unchanged listing raises nothing");
    assert_eq!(item_titles(&mut conn, &ci).len(), 2);
}

#[test]
fn a_notify_node_names_the_app_with_the_newest_input_report_and_a_bad_app_id_is_refused() {
    let h = Harness::start();
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    let build = |n: u32| format!(r#"{{"id": "b{n}", "title": "Build {n}", "repo": "acme/app", "num": {n}, "url": "javascript:alert({n})"}}"#);
    set_listing(&h, &format!("[{}]", build(1)));
    let text = exec_workflow(&h, EXEC_LISTING, "5s", &ci).replace("wires:\n", "  - id: ping\n    type: notify\n    body: \"{{repo}} #{{num}}\"\nwires:\n  - { from: builds, to: ping }\n");
    write_workflow(&h, "ci", &text);
    wait_until("the first poll to land", || item_titles(&mut conn, &ci).len() == 1);

    set_listing(&h, &format!("[{}, {}]", build(1), build(2)));
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the first notification", || notify_rows(&mut conn).len() == 1);
    assert!(notify_rows(&mut conn)[0].get("deliver_to").is_none(), "no app reported yet");
    assert!(notify_rows(&mut conn)[0].get("target_url").is_none(), "a url that is not http or https is not kept");

    assert_eq!(conn.call("input.active", json!({"app": "app-aaaa"})).unwrap(), json!({}));
    std::thread::sleep(Duration::from_millis(5));
    conn.call("input.active", json!({"app": "app-bbbb"})).unwrap();
    set_listing(&h, &format!("[{}, {}, {}]", build(1), build(2), build(3)));
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the second notification", || notify_rows(&mut conn).len() == 2);
    let rows = notify_rows(&mut conn);
    assert_eq!((rows[0]["title"].as_str(), rows[0]["deliver_to"].as_str()), (Some("Build 3"), Some("app-bbbb")), "{rows:?}");
    assert!(rows.iter().all(|row| row.get("target_url").is_none()), "the second row too: {rows:?}");

    for bad in ["", "App-1", "app 1", &"a".repeat(65)] {
        assert_eq!(kind(&conn.call("input.active", json!({"app": bad})).unwrap_err()), "invalid_params", "{bad:?}");
    }
    assert_eq!(kind(&conn.call("input.active", json!({})).unwrap_err()), "invalid_params");
}

#[test]
fn an_exec_source_fills_an_inbox_archives_what_its_answer_drops_and_keeps_the_items_on_a_failed_run() {
    let h = Harness::start();
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1", "state": "open", "updatedAt": "2026-12-05T10:00:00Z"}, {"id": 2, "title": "Build 2", "url": "https://ci.example/2"}]"#);
    write_workflow(&h, "ci", &exec_workflow(&h, EXEC_LISTING, "5s", &ci));
    wait_until("the exec items to land", || conn.call("inbox_item.list", json!({"inbox": &ci})).is_ok_and(|listed| listed["items"].as_array().unwrap().len() == 2));
    let mut titles = item_titles(&mut conn, &ci);
    titles.sort();
    assert_eq!(titles, ["Build 1", "Build 2"]);

    let listed = conn.call("workflow.list", json!({})).unwrap();
    let source = &listed["sources"][0];
    assert_eq!((source["id"].as_str(), source["kind"].as_str(), source["error"].clone()), (Some("local/personal:ci/builds"), Some("exec"), Value::Null), "{listed}");
    let items = conn.call("inbox_item.list", json!({"inbox": &ci})).unwrap();
    let two = items["items"].as_array().unwrap().iter().find(|i| i["title"] == "Build 2").unwrap();
    assert_eq!((two["payload"]["id"].as_str(), two["url"].as_str(), two["state"].as_str()), (Some("2"), Some("https://ci.example/2"), Some("open")), "a number id becomes text: {two}");
    let shown = conn.call("inbox_item.show", json!({"item": two["id"]})).unwrap();
    assert_eq!(shown["key_id"], "2", "{shown}");

    // An item the command stops printing is resolved, and archived by the system.
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1", "state": "open", "updatedAt": "2026-12-05T10:00:00Z"}]"#);
    refresh_exec(&h, &mut conn, &ci);
    wait_until("the missing item to be archived", || archived_titles(&mut conn, &ci) == ["Build 2"]);
    assert_eq!(item_titles(&mut conn, &ci), ["Build 1"]);
    let archived = conn.call("inbox_item.list", json!({"inbox": &ci, "archived": true})).unwrap();
    let row = &archived["items"][0];
    assert_eq!((row["state"].as_str(), row["archived_actor"].as_str(), row["archived_reason"].as_str()), (Some("resolved"), Some("system"), Some("resolved")), "{row}");

    // A bad answer is a source error and applies nothing, whatever it holds.
    for (answer, expect) in [("not json", "not JSON"), ("", "printed nothing"), ("null", "not an object"), (r#"[{"id": "x"}, {"id": "x"}]"#, "used twice"), (r#"[{"title": "no id"}]"#, "no id")] {
        set_listing(&h, answer);
        refresh_exec(&h, &mut conn, &ci);
        wait_until("the bad answer to show", || source_error(&mut conn).as_str().is_some_and(|error| error.contains(expect)));
        assert_eq!((item_titles(&mut conn, &ci), archived_titles(&mut conn, &ci)), (vec!["Build 1".to_owned()], vec!["Build 2".to_owned()]), "{answer:?} changed nothing");
    }

    // A command that fails says what it wrote to stderr.
    write_workflow(&h, "ci", &exec_workflow(&h, "echo 'no network' >&2; exit 3", "5s", &ci));
    wait_until("the exit code to show", || source_error(&mut conn).as_str().is_some_and(|error| error.contains("code 3") && error.contains("no network")));
    assert_eq!(item_titles(&mut conn, &ci), ["Build 1"]);

    // A good answer clears the error, and the archived item comes back when it is listed again.
    write_workflow(&h, "ci", &exec_workflow(&h, EXEC_LISTING, "5s", &ci));
    set_listing(&h, r#"[{"id": "b1", "title": "Build 1", "state": "done"}, {"id": "2", "title": "Build 2", "state": "open"}]"#);
    wait_until("the error to clear and Build 2 to return", || source_error(&mut conn).is_null() && item_titles(&mut conn, &ci) == ["Build 2"]);
    assert_eq!(archived_titles(&mut conn, &ci), ["Build 1"], "state done ended the first");
}

#[test]
fn an_exec_command_that_outlives_its_timeout_is_a_source_error_and_its_children_stop_too() {
    let h = Harness::start();
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    // The subshell is a child of `sh`: killing only `sh` would leave it to write the file after the timeout.
    let late = h.paths.data_home.join("late");
    write_workflow(&h, "ci", &exec_workflow(&h, "(sleep 2; touch \"$LIST_DIR/late\"); echo []", "1s", &ci));
    wait_until("the timeout to show", || source_error(&mut conn).as_str().is_some_and(|error| error.contains("did not finish") && error.contains("1000 ms")));
    assert!(item_titles(&mut conn, &ci).is_empty());
    // timing: the killed command's child must not write the file after the timeout
    std::thread::sleep(Duration::from_secs(3));
    assert!(!late.exists(), "the command's child outlived the timeout");
}

#[test]
fn a_preview_takes_input_for_an_exec_node_and_runs_the_command_once_when_there_is_no_snapshot() {
    let h = Harness::start();
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    set_listing(&h, r#"[{"id": "p1", "title": "Previewed"}]"#);
    let text = exec_workflow(&h, EXEC_LISTING, "5s", &ci);
    let node = |preview: &Value, id: &str| preview["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).cloned().unwrap_or_else(|| panic!("{preview}"));

    let given = conn.call("workflow.preview", json!({"workflow": "personal:ci", "text": text, "input": {"builds": [{"id": "g1", "title": "Given"}, {"id": "g2"}]}})).unwrap();
    assert_eq!(exec_runs(&h), 0, "input replaces the command");
    assert_eq!((node(&given, "builds")["kind"].as_str(), node(&given, "ci")["items"].clone()), (Some("exec"), json!(["g1", "g2"])), "{given}");

    let run = conn.call("workflow.preview", json!({"workflow": "personal:ci", "text": text})).unwrap();
    assert_eq!((exec_runs(&h), node(&run, "ci")["items"].clone()), (1, json!(["p1"])), "{run}");
    assert_eq!(conn.call("workflow.list", json!({})).unwrap()["workflows"], json!([]), "a preview keeps nothing");

    set_listing(&h, "oops");
    let failed = conn.call("workflow.preview", json!({"workflow": "personal:ci", "text": text})).unwrap();
    assert!(node(&failed, "builds")["error"].as_str().unwrap().contains("not JSON"), "{failed}");

    let named = conn.call("workflow.preview", json!({"workflow": "personal:ci", "text": text, "input": {"ci": []}})).unwrap_err();
    assert_eq!(kind(&named), "invalid");
}

fn last_polls(conn: &mut Conn) -> Vec<i64> {
    let listed = conn.call("workflow.list", json!({})).unwrap();
    listed["sources"].as_array().unwrap().iter().filter(|source| source["kind"] == "github" || source["kind"] == "exec").map(|source| source["last_poll_at"].as_i64().unwrap_or(0)).collect()
}

/// Refreshes every source and waits until each has polled again.
fn refresh_all(conn: &mut Conn) {
    let before = last_polls(conn);
    conn.call("workflow.refresh", json!({})).unwrap();
    wait_until("every source to poll again", || last_polls(conn).iter().zip(&before).all(|(now, then)| now > then));
}

#[test]
fn identical_github_searches_share_one_request_and_their_dropped_items_one_lookup() {
    let h = Harness::start();
    fake_search_gh(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z"), (8, "Fix poll", "2026-12-05T11:00:00Z")]));
    let mut conn = h.conn();
    let inboxes = [new_inbox(&mut conn, "A"), new_inbox(&mut conn, "B"), new_inbox(&mut conn, "C")];
    write_workflow(&h, "a", &workflow_into("A", "is:open is:pr author:@me", &inboxes[0]));
    write_workflow(&h, "b", &workflow_into("B", "is:open  is:pr author:@me", &inboxes[1]));
    write_workflow(&h, "c", &workflow_into("C", "is:open assignee:@me", &inboxes[2]));
    wait_until("every inbox to fill", || inboxes.iter().all(|inbox| inbox_count(&mut conn, inbox) == 2));
    let (searches, _) = take_gh_calls(&h);
    assert!((1..=2).contains(&searches), "a workflow that loads after another finds its search answered: {searches}");

    // Before the shared client every source asked on its own: 3 searches.
    refresh_all(&mut conn);
    assert_eq!(take_gh_calls(&h), (1, 0), "two searches in one request, the third the same as the first");

    let preview = conn.call("workflow.preview", json!({"workflow": "d", "text": workflow_into("D", "is:open assignee:@me", &inboxes[0])})).unwrap();
    let landed = preview["nodes"].as_array().unwrap().iter().find(|node| node["id"] == "mine").unwrap()["items"].as_array().unwrap().len();
    assert_eq!(landed, 2, "{preview}");
    assert_eq!(take_gh_calls(&h), (0, 0), "a preview of a search a source asked takes its answer");

    set_search_answer(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z")]));
    refresh_all(&mut conn);
    wait_until("the dropped item to leave every inbox", || inboxes.iter().all(|inbox| inbox_count(&mut conn, inbox) == 1));
    // Before the shared client every source looked its dropped items up on its own: 3 lookups.
    assert_eq!(take_gh_calls(&h), (1, 1), "one search request, and one lookup for the item all three sources dropped");
    let args = std::fs::read_to_string(h.paths.data_home.join("gh-args.log")).unwrap();
    let lookup = args.split("api -i graphql").find(|call| call.contains("issueOrPullRequest")).unwrap();
    assert!(lookup.contains("o0=acme") && lookup.contains("n0=app") && lookup.contains("i0=8") && !lookup.contains("a1:"), "the item is asked once: {lookup}");
}

#[test]
fn a_search_answer_with_a_saml_forbidden_node_still_fills_the_inbox() {
    let h = Harness::start();
    let mut answer: Value = serde_json::from_str(&search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z")])).unwrap();
    answer["data"]["s0"]["nodes"].as_array_mut().unwrap().push(Value::Null);
    answer["errors"] = json!([{"type": "FORBIDDEN", "path": ["s0", "nodes", 1], "extensions": {"saml_failure": true}, "message": "Resource protected by organization SAML enforcement."}]);
    fake_search_gh(&h, &answer.to_string());
    // `gh` exits 1 for any answer that carries errors.
    std::fs::write(h.paths.data_home.join("gh-exit"), "1").unwrap();
    let mut conn = h.conn();
    let mine = start_work(&h, &mut conn);
    wait_until("the inbox to fill", || inbox_count(&mut conn, &mine) == 1);
    assert_eq!(sources(&mut conn)[0]["error"], Value::Null);
}

#[test]
fn a_github_rate_limit_pauses_the_sources_keeps_their_items_and_says_until_when() {
    let h = Harness::start();
    fake_search_gh(&h, &search_answer(&[(7, "Add inbox", "2026-12-05T10:00:00Z")]));
    let mut conn = h.conn();
    let mine = start_work(&h, &mut conn);
    wait_until("the inbox to fill", || inbox_count(&mut conn, &mine) == 1);
    take_gh_calls(&h);

    std::fs::write(h.paths.data_home.join("gh-head"), "HTTP/2.0 403 Forbidden\r\nRetry-After: 600\r\n\r\n").unwrap();
    set_search_answer(&h, &json!({"message": "You have exceeded a secondary rate limit."}).to_string());
    std::fs::write(h.paths.data_home.join("gh-exit"), "1").unwrap();
    refresh_all(&mut conn);
    let error = sources(&mut conn)[0]["error"].as_str().unwrap_or_default().to_owned();
    assert!(error.starts_with("GitHub rate limit: paused until ") && error.contains("secondary rate limit"), "{error}");
    assert_eq!(inbox_count(&mut conn, &mine), 1, "the items stay");
    assert_eq!(take_gh_calls(&h), (1, 0));

    refresh_all(&mut conn);
    assert_eq!(take_gh_calls(&h), (0, 0), "nothing goes to GitHub while it is paused");
    let preview = conn.call("workflow.preview", json!({"workflow": "personal:other", "text": workflow_into("Other", "is:open assignee:@me", &mine)})).unwrap();
    assert!(preview["nodes"][0]["error"].as_str().unwrap_or_default().starts_with("GitHub rate limit"), "{preview}");
    assert_eq!(take_gh_calls(&h), (0, 0));
}

#[test]
fn memory_recall_ranks_by_the_sessions_changed_files_and_checks_cites_in_its_checkout() {
    let h = Harness::start();
    let mut conn = h.conn();
    let session = reviewed_session(&h, &mut conn);
    let add = |conn: &mut Conn, mut memory: Value| {
        memory["scope"] = json!("repo/hay-kot/ktrlr");
        conn.call("memory.add", memory).unwrap()["id"].as_str().unwrap().to_owned()
    };
    let kept = add(&mut conn, json!({"title": "keep.txt shouts TWO", "paths": ["keep.txt"], "cites": [{"path": "keep.txt", "quote": "TWO"}]}));
    let tagged = add(&mut conn, json!({"title": "new.txt is generated", "paths": ["*.txt"], "tags": ["generated"]}));
    let elsewhere = add(&mut conn, json!({"title": "docs build alone", "paths": ["docs/**"]}));
    let gone = add(&mut conn, json!({"title": "keep.txt says two", "cites": [{"path": "keep.txt", "quote": "\ntwo\n"}]}));
    conn.call("memory.add", json!({"title": "another repo", "scope": "repo/acme/app"})).unwrap();

    let no_scope = conn.call("memory.add", json!({"title": "no scope"})).unwrap_err();
    assert_eq!(kind(&no_scope), "invalid", "a caller with no session has no default scope");
    assert!(no_scope.to_string().contains("--scope repo/owner/name"), "{no_scope}");
    assert_eq!(kind(&conn.call("memory.add", json!({"title": "bad", "scope": "repo/acme"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("memory.add", json!({"title": "globs", "scope": "global", "paths": ["src/**"]})).unwrap_err()), "invalid");
    let count = |conn: &mut Conn, scope: &str| conn.call("memory.list", json!({"scope": scope})).unwrap()["memories"].as_array().unwrap().len();
    assert_eq!((count(&mut conn, "repo/*"), count(&mut conn, "repo/acme/app"), count(&mut conn, "global")), (5, 1, 0));

    let recalled = conn.call("memory.recall", json!({"session": session, "tags": ["generated"]})).unwrap();
    let order: Vec<&str> = recalled["memories"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(order, [tagged.as_str(), kept.as_str(), elsewhere.as_str(), gone.as_str()], "{recalled}");
    let row = |id: &str| recalled["memories"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap().clone();
    assert_eq!((row(&tagged)["rank"].as_i64(), row(&tagged)["hits"].clone()), (Some(126), json!(["path", "tag"])), "{recalled}");
    assert_eq!((row(&kept)["stale"].as_bool(), row(&elsewhere)["stale"].clone(), row(&gone)["stale"].as_bool()), (Some(false), Value::Null, Some(true)), "{recalled}");
    assert_eq!(row(&gone)["rank"], 6 + 1 - 50, "a memory with no globs is a weak hit, and a stale one sinks: {recalled}");
    let mut paths: Vec<&str> = recalled["paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
    paths.sort_unstable();
    assert_eq!((recalled["repo"].as_str(), paths, recalled["truncated"].as_bool()), (Some("hay-kot/ktrlr"), vec!["blob.bin", "keep.txt", "new.txt"], Some(false)), "{recalled}");

    let short = conn.call("memory.recall", json!({"session": session, "tags": ["generated"], "budget": 25})).unwrap();
    assert_eq!((short["memories"].as_array().unwrap().len(), short["truncated"].as_bool()), (1, Some(true)), "{short}");
    let by_repo = conn.call("memory.recall", json!({"repo": "hay-kot/ktrlr", "paths": ["docs/guide.md"], "limit": 1})).unwrap();
    assert_eq!((by_repo["memories"][0]["id"].as_str(), by_repo["memories"][0]["stale"].clone()), (Some(elsewhere.as_str()), Value::Null), "without a checkout no cite is checked: {by_repo}");
    let nothing = conn.call("memory.recall", json!({})).unwrap();
    assert_eq!((nothing["memories"].as_array().unwrap().len(), nothing["repo"].as_str(), nothing["scopes"].clone()), (0, Some(""), json!(["global"])), "recall with no repo is no error: {nothing}");
}

/// Each recall, search and show that returns a memory records a use on its machine, and show and list answer the counts. A session
/// that shows one memory again within the window counts once.
#[test]
fn recall_search_and_show_record_uses_and_show_and_list_answer_the_counts() {
    let h = Harness::start();
    let mut conn = h.conn();
    let session = reviewed_session(&h, &mut conn);
    let id = conn.call("memory.add", json!({"title": "keep.txt shouts TWO", "scope": "repo/hay-kot/ktrlr", "paths": ["keep.txt"]})).unwrap()["id"].as_str().unwrap().to_owned();
    let counts = |row: &Value| (row["recalled_count"].as_u64(), row["uses"].clone());
    assert_eq!(counts(&conn.call("memory.list", json!({})).unwrap()["memories"][0]), (Some(0), json!({"recall": 0, "search": 0, "show": 0})), "nothing returned it yet");

    let recalled = conn.call("memory.recall", json!({"session": session})).unwrap();
    assert_eq!(counts(&recalled["memories"][0]), (Some(1), json!({"recall": 1, "search": 0, "show": 0})), "a recall answers the counts with its own use: {recalled}");
    conn.call("memory.search", json!({"query": "shouts"})).unwrap();
    let mut agent = conn_as(&h, Some(&h.caller_token(&session)), None);
    agent.call("memory.show", json!({"id": id})).unwrap();
    let shown = agent.call("memory.show", json!({"id": id})).unwrap();
    assert_eq!(counts(&shown), (Some(3), json!({"recall": 1, "search": 1, "show": 1})), "the same session's second show counts once: {shown}");
    assert!(shown["last_recalled_at"].is_string(), "{shown}");
    assert_eq!(counts(&conn.call("memory.list", json!({})).unwrap()["memories"][0]).0, Some(3));
    assert_eq!(kind(&conn.call("memory.show", json!({"id": "mem-none"})).unwrap_err()), "not_found", "a memory that is not there records nothing and says so");
}

/// memory.uses answers the calls that returned a memory, newest first and paged, each naming its op and calling session.
#[test]
fn memory_uses_page_newest_first_with_the_op_and_the_calling_session() {
    let h = Harness::start();
    let mut conn = h.conn();
    let session = reviewed_session(&h, &mut conn);
    let id = conn.call("memory.add", json!({"title": "keep.txt shouts TWO", "scope": "repo/hay-kot/ktrlr", "paths": ["keep.txt"]})).unwrap()["id"].as_str().unwrap().to_owned();
    conn.call("memory.recall", json!({"session": session})).unwrap();
    conn.call("memory.search", json!({"query": "shouts"})).unwrap();
    let mut agent = conn_as(&h, Some(&h.caller_token(&session)), None);
    agent.call("memory.show", json!({"id": id})).unwrap();

    let first = conn.call("memory.uses", json!({"id": id, "limit": 2})).unwrap();
    let ops = |page: &Value| page["uses"].as_array().unwrap().iter().map(|row| row["op"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(ops(&first), ["show", "search"], "newest first: {first}");
    assert!(session.starts_with("local/"), "{session}");
    assert_eq!((first["uses"][0]["session"].as_str(), first["uses"][0]["repo"].as_str()), (Some(session.as_str()), Some("hay-kot/ktrlr")), "the session is machine-qualified: {first}");
    assert!(first["uses"][1].get("session").is_none(), "a search with no session names none: {first}");
    assert_eq!(first["uses"][0]["memory_id"], id.as_str());
    let next = first["next"].as_str().expect("a next cursor while more remain").to_owned();
    let last = conn.call("memory.uses", json!({"id": id, "limit": 2, "cursor": next})).unwrap();
    assert_eq!(ops(&last), ["recall"], "{last}");
    assert_eq!(last["uses"][0]["context"]["rank"].is_number(), true, "a recall keeps how it placed: {last}");
    assert!(last.get("next").is_none(), "{last}");
    let quiet = conn.call("memory.show", json!({"id": id, "quiet": true})).unwrap();
    assert!(quiet.get("use").is_none(), "a quiet show records no use: {quiet}");
    assert_eq!(conn.call("memory.uses", json!({"id": id})).unwrap()["uses"].as_array().unwrap().len(), 3);
    assert_eq!(kind(&conn.call("memory.uses", json!({"id": id, "cursor": "nope"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("memory.uses", json!({"id": "mem-none"})).unwrap_err()), "not_found");
}

/// Each recall, search and show answers the use it recorded, and feedback that names one marks it in memory.uses. A use of
/// another memory is refused.
#[test]
fn reads_answer_their_use_and_feedback_that_names_it_marks_the_use() {
    let h = Harness::start();
    let mut conn = h.conn();
    let session = reviewed_session(&h, &mut conn);
    let id = conn.call("memory.add", json!({"title": "keep.txt shouts TWO", "scope": "repo/hay-kot/ktrlr", "paths": ["keep.txt"]})).unwrap()["id"].as_str().unwrap().to_owned();
    let other = conn.call("memory.add", json!({"title": "Other shouts", "scope": "repo/hay-kot/ktrlr"})).unwrap()["id"].as_str().unwrap().to_owned();
    let recalled = conn.call("memory.recall", json!({"session": session})).unwrap();
    let row = |answer: &Value, id: &str| answer["memories"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap().clone();
    let recall_use = row(&recalled, &id)["use"].as_str().unwrap().to_owned();
    assert!(recall_use.starts_with("local/mu-"), "a recall row names its use: {recalled}");
    let searched = conn.call("memory.search", json!({"query": "shouts"})).unwrap();
    assert!(row(&searched, &id)["use"].as_str().is_some_and(|u| u.starts_with("local/mu-") && u != recall_use), "{searched}");
    let shown = conn.call("memory.show", json!({"id": id})).unwrap();
    assert!(shown["use"].as_str().is_some_and(|u| u.starts_with("local/mu-")), "{shown}");

    let rated = conn.call("memory.feedback", json!({"id": id, "verdict": "used", "use": recall_use})).unwrap();
    assert_eq!((rated["memory"]["score"].as_i64(), rated["feedback"][0]["use"].as_str()), (Some(0), Some(recall_use.as_str())), "used leaves the score: {rated}");
    let uses = conn.call("memory.uses", json!({"id": id})).unwrap();
    let marked = uses["uses"].as_array().unwrap().iter().find(|u| u["id"] == recall_use.as_str()).unwrap();
    assert_eq!(marked["acted"], json!(["used"]), "{uses}");
    assert!(uses["uses"][0].get("acted").is_none(), "the show led nowhere yet: {uses}");

    let theirs = row(&recalled, &other)["use"].as_str().unwrap().to_owned();
    assert_eq!(kind(&conn.call("memory.feedback", json!({"id": id, "verdict": "used", "use": theirs})).unwrap_err()), "invalid", "a use of another memory");
    assert_eq!(kind(&conn.call("memory.feedback", json!({"id": id, "verdict": "used", "use": "box/mu-1a2b3c4d"})).unwrap_err()), "invalid", "a use on another machine");
}

/// The use retention drops rows older than 90 days by the daemon's clock, and the counts on list stay.
#[test]
fn memory_use_retention_drops_old_rows_and_keeps_the_counts() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = conn.call("memory.add", json!({"title": "keep.txt shouts TWO", "scope": "repo/hay-kot/ktrlr"})).unwrap()["id"].as_str().unwrap().to_owned();
    conn.call("memory.search", json!({"query": "shouts"})).unwrap();
    conn.call("memory.search", json!({"query": "keep"})).unwrap();
    let counts = |conn: &mut Conn| conn.call("memory.list", json!({})).unwrap()["memories"][0]["recalled_count"].as_u64();
    assert_eq!(counts(&mut conn), Some(2));

    // The uses were stamped with the real time, so the clock moves from there.
    let later = |days: i64| jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_hours(24 * days)).unwrap().in_tz("UTC").unwrap();
    assert_eq!(h.daemon.prune_memory_uses(&later(30)), 0, "a month old stays");
    assert_eq!(conn.call("memory.uses", json!({"id": id})).unwrap()["uses"].as_array().unwrap().len(), 2);
    *h.clock.lock().unwrap() = later(91);
    assert_eq!(h.daemon.prune_memory_uses(&h.clock.lock().unwrap().clone()), 2, "past 90 days they go");
    assert!(conn.call("memory.uses", json!({"id": id})).unwrap()["uses"].as_array().unwrap().is_empty());
    assert_eq!(counts(&mut conn), Some(2), "the totals keep the count");
}

/// The Memories page shows a memory whose cited quote left its file: list and show check the cites against the
/// repository's main folder on the memory's machine, as recall checks the session's checkout.
#[test]
fn list_and_show_mark_a_memory_stale_when_a_cited_quote_leaves_the_main_folder() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = config_sub(&h);
    let main_folder = PathBuf::from(h.folder("app"));
    std::fs::write(main_folder.join("build.md"), "run cargo through just\n").unwrap();
    set_config(&h, &mut sub, json!({"repos": [{"remote": "https://github.com/Acme/App", "path": main_folder.to_str().unwrap()}]}));
    let cited =
        conn.call("memory.add", json!({"title": "Build through just", "scope": "repo/acme/app", "cites": [{"path": "build.md", "quote": "through just"}]})).unwrap()["id"].as_str().unwrap().to_owned();
    let plain = conn.call("memory.add", json!({"title": "No cites", "scope": "repo/acme/app"})).unwrap()["id"].as_str().unwrap().to_owned();
    let unknown =
        conn.call("memory.add", json!({"title": "A repo with no folder here", "scope": "repo/acme/other", "cites": [{"path": "x.md", "quote": "y"}]})).unwrap()["id"].as_str().unwrap().to_owned();
    let stale_in_list =
        |conn: &mut Conn, id: &str| conn.call("memory.list", json!({"status": "all"})).unwrap()["memories"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap()["stale"].clone();
    let stale_in_show = |conn: &mut Conn, id: &str| conn.call("memory.show", json!({"id": id})).unwrap()["stale"].clone();

    assert_eq!((stale_in_list(&mut conn, &cited), stale_in_show(&mut conn, &cited)), (json!(false), json!(false)), "the quote is there");
    assert_eq!((stale_in_list(&mut conn, &plain), stale_in_show(&mut conn, &plain)), (Value::Null, Value::Null), "nothing to check");
    assert_eq!(stale_in_list(&mut conn, &unknown), Value::Null, "no main folder of that repository on this machine");

    std::fs::write(main_folder.join("build.md"), "run make\n").unwrap();
    assert_eq!((stale_in_list(&mut conn, &cited), stale_in_show(&mut conn, &cited)), (json!(true), json!(true)), "the quote left its file");
    let searched = conn.call("memory.search", json!({"query": "just"})).unwrap();
    assert_eq!(searched["memories"].as_array().unwrap().iter().find(|row| row["id"] == cited.as_str()).unwrap()["stale"], true, "{searched}");

    conn.call("memory.edit", json!({"id": cited, "cites": [{"path": "build.md", "quote": "run make"}]})).unwrap();
    assert_eq!(stale_in_show(&mut conn, &cited), json!(false), "fixing the cite clears it");
}

#[test]
fn a_person_or_an_agent_approves_a_memory_and_recall_ranks_it_first() {
    let h = Harness::start();
    let mut conn = h.conn();
    let add = |conn: &mut Conn, title: &str| conn.call("memory.add", json!({"title": title, "scope": "global"})).unwrap()["id"].as_str().unwrap().to_owned();
    let older = add(&mut conn, "older lesson");
    let newer = add(&mut conn, "newer lesson");
    let recall = |conn: &mut Conn| conn.call("memory.recall", json!({})).unwrap();
    let find = |recalled: &Value, id: &str| recalled["memories"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap().clone();
    let before = recall(&mut conn);
    let order = |recalled: &Value| recalled["memories"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(order(&before), [newer.clone(), older.clone()], "{before}");
    let base = find(&before, &older)["rank"].as_i64().unwrap();
    assert_eq!(find(&before, &older)["approved"], false);

    let shown = conn.call("memory.approve", json!({"id": older})).unwrap();
    assert_eq!(shown["memory"]["approved"]["by"].as_str().is_some(), true, "{shown}");
    assert_eq!(conn.call("memory.show", json!({"id": older})).unwrap()["memory"]["approved"]["by"], shown["memory"]["approved"]["by"]);
    let listed = |conn: &mut Conn, approved: bool| {
        conn.call("memory.list", json!({"approved": approved})).unwrap()["memories"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!((listed(&mut conn, true), listed(&mut conn, false)), ([older.clone()].to_vec(), [newer.clone()].to_vec()));
    assert_eq!(conn.call("memory.list", json!({})).unwrap()["memories"].as_array().unwrap().iter().find(|row| row["id"] == older.as_str()).unwrap()["approved"], true);
    assert_eq!(kind(&conn.call("memory.approve", json!({"id": older})).unwrap_err()), "invalid", "approving twice");

    let approved = recall(&mut conn);
    assert_eq!(order(&approved), [older.clone(), newer.clone()], "{approved}");
    let row = find(&approved, &older);
    assert_eq!(row["rank"].as_i64(), Some(base + 100), "{approved}");
    assert!(row["hits"].as_array().unwrap().iter().any(|hit| hit == "approved"), "{approved}");
    assert_eq!((find(&approved, &newer)["approved"].clone(), find(&approved, &newer)["rank"].as_i64()), (json!(false), Some(base)));
    assert_eq!(conn.call("memory.show", json!({"id": older})).unwrap()["memory"]["score"], 0, "an approval leaves the score alone");

    let folder = h.folder("work");
    let session = create_id(&mut conn, json!({"name": "s", "path": folder, "agent": "codex"}));
    let token = token_of(&h, &session);
    let mut agent = conn_as(&h, Some(&h.caller_token(&session)), Some(&token));
    let by_agent = agent.call("memory.approve", json!({"id": newer})).unwrap();
    let approval = &by_agent["memory"]["approved"];
    assert_eq!(approval["kind"], "agent", "{by_agent}");
    assert!(!approval["by"].as_str().unwrap().is_empty(), "the agent's session label is recorded: {by_agent}");
    assert_eq!(shown["memory"]["approved"]["kind"], "person", "the person's approval says so: {shown}");
    assert_eq!(listed(&mut conn, true).len(), 2);
    agent.call("memory.approve", json!({"id": newer, "remove": true})).unwrap();
    assert_eq!(listed(&mut conn, true), [older.clone()]);

    let cleared = conn.call("memory.approve", json!({"id": older, "remove": true})).unwrap();
    assert!(cleared["memory"].get("approved").is_none(), "{cleared}");
    let after = recall(&mut conn);
    assert_eq!((find(&after, &older)["rank"].as_i64(), find(&after, &older)["approved"].clone()), (Some(base), json!(false)), "{after}");
    assert_eq!(kind(&conn.call("memory.approve", json!({"id": older, "remove": true})).unwrap_err()), "invalid", "nothing to take back");
}

#[test]
fn memory_recall_walks_repo_project_and_global_scopes() {
    let h = Harness::start();
    let mut conn = h.conn();
    let add = |conn: &mut Conn, title: &str, scope: &str| conn.call("memory.add", json!({"title": title, "scope": scope})).unwrap()["id"].as_str().unwrap().to_owned();
    let repo = add(&mut conn, "repo lesson", "repo/acme/app");
    let project = add(&mut conn, "project lesson", "project/x");
    let global = add(&mut conn, "global lesson", "global");
    let extra = add(&mut conn, "workspace lesson", "workspace/home");
    add(&mut conn, "other project", "project/y");
    add(&mut conn, "other repo", "repo/acme/lib");
    conn.call("tag.set", json!({"kind": "repo", "id": "Acme/App", "tags": ["project/x"]})).unwrap();

    let ids = |recalled: &Value| recalled["memories"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let recalled = conn.call("memory.recall", json!({"repo": "acme/app"})).unwrap();
    assert_eq!(ids(&recalled), [repo.clone(), project.clone(), global.clone()], "{recalled}");
    assert_eq!(recalled["scopes"], json!(["repo/acme/app", "project/x", "global"]), "{recalled}");
    let hits: Vec<Value> = recalled["memories"].as_array().unwrap().iter().map(|row| row["hits"].clone()).collect();
    assert_eq!(hits, [json!(["repo"]), json!(["scope"]), json!(["scope"])], "{recalled}");

    let none = conn.call("memory.recall", json!({})).unwrap();
    assert_eq!(ids(&none), [global.clone()], "{none}");
    let added = conn.call("memory.recall", json!({"scopes": ["workspace/home"]})).unwrap();
    assert_eq!((ids(&added), added["scopes"].clone()), ([extra, global.clone()].to_vec(), json!(["workspace/home", "global"])), "an added scope ranks above global: {added}");
    assert_eq!(kind(&conn.call("memory.recall", json!({"scopes": ["repo/acme"]})).unwrap_err()), "invalid");

    let by_text = conn.call("memory.recall", json!({"repo": "acme/app", "query": "global"})).unwrap();
    assert_eq!(ids(&by_text)[0], global, "a word match beats a narrower scope: {by_text}");
}

#[test]
fn the_user_in_daemon_json_reloads_live_and_owns_private_memories() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let shown = conn.call("user.show", json!({})).unwrap();
    assert_eq!((shown["configured"].as_bool(), shown["user"].clone()), (Some(false), shown["login"].clone()), "unset, the user is the login name: {shown}");

    let set = conn.call("user.set", json!({"user": "hayden-work"})).unwrap();
    assert_eq!((set["user"].as_str(), set["configured"].as_bool()), (Some("hayden-work"), Some(true)), "{set}");
    let file = h.paths.config_home.join("daemon.json");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written["user"], "hayden-work");
    assert_eq!(kind(&conn.call("user.set", json!({"user": " "})).unwrap_err()), "invalid");

    let mine = conn.call("memory.add", json!({"title": "I like short commits", "scope": "repo/acme/app", "visibility": "private"})).unwrap();
    assert_eq!((mine["author"]["user"].as_str(), mine["visibility"].as_str()), (Some("hayden-work"), Some("private")), "{mine}");
    let shared = conn.call("memory.add", json!({"title": "The build needs zig", "scope": "repo/acme/app"})).unwrap();
    let ids = |conn: &mut Conn, params: Value| conn.call("memory.list", params).unwrap()["memories"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(ids(&mut conn, json!({})).len(), 2, "the owner sees both");

    std::fs::write(&file, json!({"user": "hayden-home"}).to_string()).unwrap();
    // user.set wrote the file too, and the watcher's event for that write can come after this edit: take events until one
    // carries the edit.
    sub.event_matching(|kind, _| kind == "config.changed" && conn.call("user.show", json!({})).unwrap()["user"] == "hayden-home");
    assert_eq!(ids(&mut conn, json!({})), [shared["id"].as_str().unwrap()], "another user's private memory is left out");
    assert_eq!(ids(&mut conn, json!({"include_private": true})).len(), 2);
    let recalled = conn.call("memory.recall", json!({"repo": "acme/app"})).unwrap();
    assert_eq!(recalled["memories"].as_array().unwrap().len(), 1, "{recalled}");
    assert_eq!(conn.call("memory.show", json!({"id": mine["id"]})).unwrap()["memory"]["title"], "I like short commits", "an id still reads it");

    std::fs::write(&file, r#"{"user": ""}"#).unwrap();
    sub.event_matching(|kind, _| kind == "config.invalid");
    assert_eq!(conn.call("user.show", json!({})).unwrap()["user"], "hayden-home", "a bad edit keeps the last good user");
}

// ---- actions ---------------------------------------------------------------------

fn write_actions(h: &Harness, text: &str) {
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("actions.yml"), text).unwrap();
}

/// JSON is YAML, so a test writes the file as the JSON it means and never fights quoting.
fn write_actions_json(h: &Harness, actions: Value) {
    write_actions(h, &json!({"version": 1, "actions": actions}).to_string());
}

fn action_ids(conn: &mut Conn, params: Value) -> Vec<String> {
    let listed = conn.call("action.list", params).unwrap();
    listed["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_owned()).collect()
}

/// One exec item of kind `build`, and its qualified id.
fn build_item(h: &Harness, conn: &mut Conn, title: &str) -> String {
    let ci = new_inbox(conn, "Builds");
    let repo = h.dir.path().join("origin.git");
    set_listing(h, &json!([{"id": "b1", "title": title, "url": "https://ci.example/b/1", "kind": "build", "num": 7, "repo": repo.to_str().unwrap()}]).to_string());
    write_workflow(h, "ci", &exec_workflow(h, EXEC_LISTING, "5s", &ci));
    wait_until("the item to arrive", || item_titles(conn, &ci).len() == 1);
    conn.call("inbox_item.list", json!({"inbox": ci})).unwrap()["items"][0]["id"].as_str().unwrap().to_owned()
}

fn run_logs(conn: &mut Conn, run: &str) -> String {
    let logs = conn.call("run.logs", json!({"run": run})).unwrap();
    logs["lines"].as_array().unwrap().iter().map(|l| format!("{}:{}", l["stream"].as_str().unwrap(), l["text"].as_str().unwrap())).collect::<Vec<_>>().join("\n")
}

fn process_is_gone(pid: &str) -> bool {
    !Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success()
}

#[test]
fn actions_list_filters_by_target_and_kind_and_a_missing_file_is_no_actions_and_no_error() {
    let h = Harness::start();
    let mut conn = h.conn();
    assert_eq!(conn.call("action.list", json!({})).unwrap(), json!({"machine": "local", "actions": [], "error": null}));
    write_actions_json(
        &h,
        json!([
            {"id": "merge", "label": "Merge", "type": "shell", "applies_to": ["PR"], "command": "true", "icon": "git-merge",
             "inputs": [{"name": "how", "label": "How", "type": "select", "options": ["squash", "rebase"], "default": "squash"}]},
            {"id": "everything", "label": "Everything", "type": "shell", "command": "true"},
            {"id": "restart", "label": "Restart", "type": "shell", "targets": ["session", "statusbar"], "command": "true"},
        ]),
    );
    wait_until("the actions to load", || !action_ids(&mut conn, json!({})).is_empty());
    assert_eq!(action_ids(&mut conn, json!({})), ["merge", "everything", "restart"]);
    assert_eq!(action_ids(&mut conn, json!({"target": "item"})), ["merge", "everything"]);
    assert_eq!(action_ids(&mut conn, json!({"target": "session"})), ["restart"]);
    assert_eq!(action_ids(&mut conn, json!({"target": "item", "kind": "pr"})), ["merge", "everything"], "kinds compare without case");
    assert_eq!(action_ids(&mut conn, json!({"target": "item", "kind": "build"})), ["everything"], "no applies_to is every kind");
    let merge = &conn.call("action.list", json!({"kind": "Pr"})).unwrap()["actions"][0];
    assert_eq!((merge["type"].as_str(), merge["icon"].as_str(), merge["applies_to"].clone(), merge["targets"].clone()), (Some("shell"), Some("git-merge"), json!(["pr"]), json!(["item"])));
    assert_eq!(merge["inputs"][0], json!({"name": "how", "label": "How", "type": "select", "options": ["squash", "rebase"], "placeholder": null, "required": false, "default": "squash"}));
    assert_eq!(kind(&conn.call("action.list", json!({"target": "menu"})).unwrap_err()), "invalid");

    std::fs::remove_file(h.paths.config_home.join("actions.yml")).unwrap();
    wait_until("the actions to go", || action_ids(&mut conn, json!({})).is_empty());
    assert_eq!(conn.call("action.list", json!({})).unwrap()["error"], Value::Null);
}

#[test]
fn actions_yml_edits_apply_live_and_a_bad_edit_keeps_the_last_good_actions() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config", "inbox"]})).unwrap();
    let error_file = h.paths.config_home.join("actions.error");

    write_actions_json(&h, json!([{"id": "one", "label": "One", "type": "shell", "command": "true"}]));
    let changed = sub.event_matching(|kind, _| kind == "action.changed");
    assert_eq!((changed["machine"].as_str(), changed["error"].clone()), (Some("local"), Value::Null));
    assert_eq!(action_ids(&mut conn, json!({})), ["one"], "applied without a restart");

    write_actions(&h, "actions:\n  - {id: two, label: Two, type: run, command: x}\n");
    let invalid = sub.event_matching(|kind, _| kind == "config.invalid");
    assert_eq!(invalid["file"], "actions.yml");
    assert!(invalid["error"].as_str().unwrap().contains("type"), "{invalid}");
    assert!(std::fs::read_to_string(&error_file).unwrap().contains("actions.yml"));
    assert_eq!(action_ids(&mut conn, json!({})), ["one"], "the last good actions stay");
    assert!(conn.call("action.list", json!({})).unwrap()["error"].as_str().unwrap().contains("actions.yml"));

    write_actions_json(&h, json!([{"id": "two", "label": "Two", "type": "shell", "command": "true"}]));
    let fixed = sub.event_matching(|kind, data| kind == "action.changed" && data["error"].is_null());
    assert_eq!(fixed["error"], Value::Null);
    assert!(!error_file.exists(), "a good file removes the error file");
    assert_eq!(action_ids(&mut conn, json!({})), ["two"]);
    assert_eq!(conn.call("action.list", json!({})).unwrap()["error"], Value::Null);
}

#[test]
fn an_action_icon_may_be_a_shipped_name_or_an_svg_file_the_daemon_sends_as_a_data_url() {
    use base64::Engine as _;
    let h = Harness::start();
    let mut conn = h.conn();
    let svg = r#"<svg viewBox="0 0 24 24"><path d="M1 1h22" stroke="currentColor"/></svg>"#;
    std::fs::create_dir_all(h.paths.config_home.join("icons")).unwrap();
    std::fs::write(h.paths.config_home.join("icons/repo.svg"), svg).unwrap();
    let with_icon = |icon: &str| json!([{"id": "web", "label": "Web", "type": "shell", "targets": ["statusbar"], "command": "true", "icon": icon}]);

    write_actions_json(&h, with_icon("./icons/repo.svg"));
    wait_until("the actions to load", || !action_ids(&mut conn, json!({})).is_empty());
    let web = &conn.call("action.list", json!({"target": "statusbar"})).unwrap()["actions"][0];
    let encoded = base64::engine::general_purpose::STANDARD.encode(svg);
    assert_eq!((web["icon"].as_str(), web["icon_svg"].as_str()), (Some("./icons/repo.svg"), Some(format!("data:image/svg+xml;base64,{encoded}").as_str())));

    let error = |conn: &mut Conn| conn.call("action.list", json!({})).unwrap()["error"].as_str().map(str::to_owned);
    write_actions_json(&h, with_icon("github"));
    wait_until("the github icon", || conn.call("action.list", json!({})).unwrap()["actions"][0]["icon"] == "github");
    assert!(conn.call("action.list", json!({})).unwrap()["actions"][0].get("icon_svg").is_none(), "a shipped icon needs no file");

    write_actions_json(&h, with_icon("icons/missing.svg"));
    wait_until("a missing file to refuse the file", || error(&mut conn).is_some());
    let why = error(&mut conn).unwrap();
    assert!(why.contains("action web: icon icons/missing.svg: cannot read"), "{why}");
    assert_eq!(conn.call("action.list", json!({})).unwrap()["actions"][0]["icon"], "github", "the last good actions stay");

    std::fs::write(h.paths.config_home.join("icons/not.svg"), "plain text").unwrap();
    write_actions_json(&h, with_icon("icons/not.svg"));
    wait_until("a file that is no SVG to refuse the file", || error(&mut conn).is_some_and(|why| why.contains("not.svg")));
    assert!(error(&mut conn).unwrap().contains("is not an SVG file"));

    std::fs::write(h.paths.config_home.join("icons/blur.svg"), r#"<svg><filter id="b"><feGaussianBlur stdDeviation="9"/></filter><path filter="url(#b)"/></svg>"#).unwrap();
    write_actions_json(&h, with_icon("icons/blur.svg"));
    wait_until("a filter to refuse the file", || error(&mut conn).is_some_and(|why| why.contains("blur.svg")));
    assert!(error(&mut conn).unwrap().contains("has a <filter>, which an icon may not use"));

    std::fs::write(h.paths.config_home.join("icons/big.svg"), format!("<svg>{}</svg>", " ".repeat(70 * 1024))).unwrap();
    write_actions_json(&h, with_icon("icons/big.svg"));
    wait_until("a large file to refuse the file", || error(&mut conn).is_some_and(|why| why.contains("big.svg")));
    assert!(error(&mut conn).unwrap().contains("more than an icon may have"));

    write_actions_json(&h, with_icon("world"));
    wait_until("an unknown name to refuse the file", || error(&mut conn).is_some_and(|why| why.contains("world")));
    assert!(error(&mut conn).unwrap().contains("github, globe") && error(&mut conn).unwrap().contains("or a path to an .svg file"));
}

#[test]
fn a_shell_action_gets_the_item_and_inputs_as_environment_and_its_title_is_never_run() {
    let h = Harness::start();
    let mut conn = h.conn();
    let item = build_item(&h, &mut conn, "fix $(touch pwned)");
    let out = h.dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let script = "printf '%s|%s|%s|%s|%s|%s' \"$KTRLR_ITEM_URL\" \"$KTRLR_ITEM_TITLE\" \"$KTRLR_INPUT_NOTES\" \"$KTRLR_INPUT_HOW\" \"$KTRLR_ITEM_ID_QUALIFIED\" \"$KTRLR_ITEM_NUM\" > \"$OUT/env.txt\"; printf '%s' \"$KTRLR_ITEM\" > \"$OUT/item.json\"; echo hello; echo oops >&2; pwd > \"$OUT/cwd.txt\"";
    write_actions_json(
        &h,
        json!([
            {"id": "note", "label": "Note it", "type": "shell", "applies_to": ["Build"], "command": script, "cwd": out.to_str().unwrap(), "env": {"OUT": out.to_str().unwrap()},
             "inputs": [{"name": "notes", "label": "Notes", "type": "multiline", "required": true}, {"name": "how", "label": "How", "type": "select", "options": ["a", "b"], "default": "a"}]},
            {"id": "pr-only", "label": "PR only", "type": "shell", "applies_to": ["pr"], "command": "true"},
            {"id": "session-only", "label": "Session", "type": "shell", "targets": ["session"], "command": "true"},
        ]),
    );
    wait_until("the actions to load", || action_ids(&mut conn, json!({})).len() == 3);

    let refused = |conn: &mut Conn, params: Value| {
        let error = conn.call("action.run", params).unwrap_err();
        (kind(&error).to_owned(), error["message"].as_str().unwrap().to_owned())
    };
    assert_eq!(refused(&mut conn, json!({"action": "note", "item": item})).0, "invalid_params", "a required input is missing");
    assert_eq!(refused(&mut conn, json!({"action": "note", "item": item, "inputs": {"notes": "  "}})).0, "invalid_params");
    assert!(refused(&mut conn, json!({"action": "note", "item": item, "inputs": {"notes": "x", "how": "c"}})).1.contains("one of a, b"));
    assert!(refused(&mut conn, json!({"action": "note", "item": item, "inputs": {"notes": "x", "extra": "y"}})).1.contains("no input"));
    assert_eq!(refused(&mut conn, json!({"action": "note", "inputs": {"notes": "x"}})).0, "invalid_params", "an item action needs an item");
    assert!(refused(&mut conn, json!({"action": "pr-only", "item": item})).1.contains("build"), "the kind does not match");
    assert_eq!(refused(&mut conn, json!({"action": "session-only", "item": item})).0, "invalid_params", "not an item action");
    assert_eq!(refused(&mut conn, json!({"action": "nope", "item": item})).0, "not_found");
    assert_eq!(refused(&mut conn, json!({"action": "note", "item": "i-nothere0", "inputs": {"notes": "x"}})).0, "not_found");
    assert_eq!(conn.call("run.list", json!({"kind": "action"})).unwrap()["runs"].as_array().unwrap().len(), 0, "a refused call starts nothing");

    let started = conn.call("action.run", json!({"action": "note", "item": item, "inputs": {"notes": "line 1\nline 2"}})).unwrap();
    let run = started["run"]["id"].as_str().unwrap().to_owned();
    assert_eq!((started["run"]["kind"].as_str(), started["run"]["title"].as_str()), (Some("action"), Some("Note it")));
    let ended = wait_for_run(&mut conn, &run);
    assert_eq!(ended["run"]["status"], "succeeded", "{ended}");
    let logs = run_logs(&mut conn, &run);
    assert!(logs.contains("stdout:hello") && logs.contains("stderr:oops") && logs.contains("exited with code 0"), "{logs}");

    let env = std::fs::read_to_string(out.join("env.txt")).unwrap();
    assert_eq!(env, format!("https://ci.example/b/1|fix $(touch pwned)|line 1\nline 2|a|{item}|7"));
    let message: Value = serde_json::from_str(&std::fs::read_to_string(out.join("item.json")).unwrap()).unwrap();
    assert_eq!((message["title"].as_str(), message["num"].clone()), (Some("fix $(touch pwned)"), json!(7)));
    assert_eq!(std::fs::read_to_string(out.join("cwd.txt")).unwrap().trim(), std::fs::canonicalize(&out).unwrap().to_str().unwrap());
    assert!(!out.join("pwned").exists() && !Path::new("pwned").exists(), "the title is data, not a command");
    let step_env = &ended["steps"][0]["env"];
    assert!(step_env.get("KTRLR_ITEM").is_none() && step_env["OUT"] == out.to_str().unwrap(), "the item is not stored on the step: {step_env}");
}

#[test]
fn a_session_action_runs_in_the_sessions_folder_with_the_session_as_environment() {
    let h = Harness::start();
    let mut conn = h.conn();
    let session = reviewed_session(&h, &mut conn);
    let folder = conn.call("session.show", json!({"session": session})).unwrap()["path"].as_str().unwrap().to_owned();
    let out = h.dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let script = "printf '%s|%s|%s|%s|%s|%s|%s' \"$KTRLR_SESSION_ID\" \"$KTRLR_SESSION_NAME\" \"$KTRLR_SESSION_BRANCH\" \"$KTRLR_SESSION_REPO\" \"$KTRLR_SESSION_WEB_URL\" \"$KTRLR_SESSION_MACHINE\" \"$KTRLR_INPUT_WHY\" > \"$OUT/env.txt\"; pwd > \"$OUT/cwd.txt\"";
    write_actions_json(
        &h,
        json!([
            {"id": "note", "label": "Note", "type": "shell", "targets": ["session", "statusbar"], "command": script, "env": {"OUT": out.to_str().unwrap()},
             "inputs": [{"name": "why", "label": "Why", "type": "text"}]},
            {"id": "item-only", "label": "Item", "type": "shell", "command": "true"},
        ]),
    );
    wait_until("the actions to load", || action_ids(&mut conn, json!({})).len() == 2);
    let error = conn.call("action.run", json!({"action": "item-only", "session": session})).unwrap_err();
    assert_eq!(kind(&error), "invalid_params", "an item action has no session form: {error}");
    let both = conn.call("action.run", json!({"action": "note", "session": session, "item": "local/i-1"})).unwrap_err();
    assert_eq!(kind(&both), "invalid", "{both}");

    let started = conn.call("action.run", json!({"action": "note", "session": session, "inputs": {"why": "check"}})).unwrap();
    let ended = wait_for_run(&mut conn, started["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "succeeded", "{ended}");
    let env = std::fs::read_to_string(out.join("env.txt")).unwrap();
    assert_eq!(env, format!("local/{}|Reviewed|feature|hay-kot/ktrlr|https://github.com/hay-kot/ktrlr|local|check", session.trim_start_matches("local/")));
    assert_eq!(std::fs::read_to_string(out.join("cwd.txt")).unwrap().trim(), std::fs::canonicalize(&folder).unwrap().to_str().unwrap(), "the session's folder");

    write_actions_json(
        &h,
        json!([{"id": "follow-up", "label": "Follow up", "type": "launch-session", "targets": ["session"], "remote": "{{ session.path }}",
                "prompt": "{{ session.repo.owner }}/{{ session.repo.name }} on {{ session.branch }}: {{ session.pr.url or session.repo.web_url }}"}]),
    );
    wait_until("the launch action to load", || action_ids(&mut conn, json!({})) == ["follow-up"]);
    let started = conn.call("action.run", json!({"action": "follow-up", "session": session})).unwrap();
    let ended = wait_for_run(&mut conn, started["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "succeeded", "{ended}");
    wait_until("the new session's agent", || h.fake.terminals().iter().any(|t| t.labels["ktrlr.role"] == "agent" && t.argv.last().is_some_and(|arg| arg.starts_with("hay-kot/ktrlr on"))));
    let terminals = h.fake.terminals();
    let agent = terminals.iter().find(|t| t.labels["ktrlr.role"] == "agent" && t.argv.last().is_some_and(|arg| arg.starts_with("hay-kot/ktrlr on"))).unwrap();
    assert_eq!(agent.argv.last().map(String::as_str), Some("hay-kot/ktrlr on feature: https://github.com/hay-kot/ktrlr"));
}

#[test]
fn an_open_action_answers_its_rendered_page_and_refuses_one_that_is_not_web_or_mail() {
    let h = Harness::start();
    let mut conn = h.conn();
    let session = reviewed_session(&h, &mut conn);
    write_actions_json(
        &h,
        json!([
            {"id": "web", "label": "Web", "type": "open", "targets": ["statusbar"], "url": "{{ session.pr.url or session.repo.web_url }}/tree/{{ session.branch | urlencode }}"},
            {"id": "local", "label": "Local", "type": "open", "targets": ["session"], "url": "file://{{ session.path }}"},
        ]),
    );
    wait_until("the actions to load", || action_ids(&mut conn, json!({})).len() == 2);
    let listed = conn.call("action.list", json!({"target": "statusbar"})).unwrap();
    assert_eq!(listed["actions"][0]["type"], "open", "{listed}");

    let opened = conn.call("action.run", json!({"action": "web", "session": session})).unwrap();
    assert_eq!(opened["url"], "https://github.com/hay-kot/ktrlr/tree/feature", "{opened}");
    let ended = wait_for_run(&mut conn, opened["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "succeeded", "{ended}");
    assert_eq!(step_titles(&ended), ["open page"]);

    let refused = conn.call("action.run", json!({"action": "local", "session": session})).unwrap_err();
    assert_eq!(kind(&refused), "invalid_params", "{refused}");
    assert!(refused["message"].as_str().unwrap().contains("not an http, https or mailto address"), "{refused}");
}

#[test]
fn an_args_action_passes_each_rendered_value_as_one_argument_with_no_shell() {
    let h = Harness::start();
    let mut conn = h.conn();
    let item = build_item(&h, &mut conn, "Fix $(touch pwned) now; echo hi");
    write_actions_json(
        &h,
        json!([
            {"id": "echo", "label": "Echo", "type": "shell", "args": ["printf", "[%s]\\n", "{{ item.title }}", "{{ inputs.why or 'none' }}", "#{{ item.num }}"],
             "inputs": [{"name": "why", "label": "Why", "type": "text"}]},
            {"id": "typo", "label": "Typo", "type": "shell", "args": ["printf", "{{ item.ttle }}"]},
        ]),
    );
    wait_until("the actions to load", || action_ids(&mut conn, json!({})).len() == 2);
    let started = conn.call("action.run", json!({"action": "echo", "item": item})).unwrap();
    let ended = wait_for_run(&mut conn, started["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "succeeded", "{ended}");
    let logs = run_logs(&mut conn, started["run"]["id"].as_str().unwrap());
    for line in ["[Fix $(touch pwned) now; echo hi]", "[none]", "[#7]"] {
        assert!(logs.contains(line), "{line} in {logs}");
    }
    assert!(!logs.contains("[hi]"), "the title stayed one argument: {logs}");

    let refused = conn.call("action.run", json!({"action": "typo", "item": item})).unwrap_err();
    assert_eq!(kind(&refused), "invalid_params", "{refused}");
    assert!(refused["message"].as_str().unwrap().contains("args[1]") && refused["message"].as_str().unwrap().contains("item.ttle"), "{refused}");
}

#[test]
fn a_failing_shell_action_fails_its_run_with_the_exit_code() {
    let h = Harness::start();
    let mut conn = h.conn();
    let item = build_item(&h, &mut conn, "Build");
    write_actions_json(&h, json!([{"id": "boom", "label": "Boom", "type": "shell", "command": "echo nope >&2; exit 3"}]));
    wait_until("the action to load", || action_ids(&mut conn, json!({})).len() == 1);
    let started = conn.call("action.run", json!({"action": "boom", "item": item})).unwrap();
    let ended = wait_for_run(&mut conn, started["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "failed");
    assert!(ended["run"]["error"].as_str().unwrap().contains("exited with code 3"), "{ended}");
}

#[test]
fn a_shell_action_past_its_timeout_fails_and_its_background_child_is_stopped() {
    let h = Harness::start();
    let mut conn = h.conn();
    let item = build_item(&h, &mut conn, "Build");
    let pid_file = h.dir.path().join("child.pid");
    let script = format!("sleep 300 & echo $! > '{}'; wait", pid_file.display());
    write_actions_json(&h, json!([{"id": "slow", "label": "Slow", "type": "shell", "command": script, "timeout": "1s"}]));
    wait_until("the action to load", || action_ids(&mut conn, json!({})).len() == 1);
    let started = conn.call("action.run", json!({"action": "slow", "item": item})).unwrap();
    let ended = wait_for_run(&mut conn, started["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "failed", "{ended}");
    assert!(ended["run"]["error"].as_str().unwrap().contains("did not finish in 1s"), "{ended}");
    let pid = std::fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    wait_until("the background child to end", || process_is_gone(&pid));
}

#[test]
fn a_launch_session_action_starts_a_session_from_the_rendered_templates_and_keeps_the_item() {
    let h = Harness::start();
    let mut conn = h.conn();
    let origin = origin(&h);
    let item = build_item(&h, &mut conn, "Fix the (flaky) build");
    write_actions_json(
        &h,
        json!([{"id": "work-on", "label": "Work on it", "type": "launch-session", "remote": "{{item.repo}}", "agent": "codex --yolo", "tags": ["from-inbox"],
                "prompt": "Look at {{item.url}} (#{{item.num}}). {{inputs.notes}}",
                "inputs": [{"name": "notes", "label": "Notes", "type": "multiline"}]}]),
    );
    wait_until("the action to load", || action_ids(&mut conn, json!({})).len() == 1);
    assert_eq!(origin, h.dir.path().join("origin.git").to_string_lossy());

    let started = conn.call("action.run", json!({"action": "work-on", "item": item, "inputs": {"notes": "be quick"}})).unwrap();
    let ended = wait_for_run(&mut conn, started["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "succeeded", "{ended}");
    assert_eq!(step_titles(&ended), ["start session"]);
    assert!(run_logs(&mut conn, started["run"]["id"].as_str().unwrap()).contains("started session s-"));

    let sessions = conn.call("session.list", json!({})).unwrap();
    let session = &sessions["sessions"].as_array().unwrap().iter().find(|s| s["name"].as_str().unwrap().starts_with("Fix the flaky build")).unwrap().clone();
    assert_eq!(session["source_item"], item.as_str(), "the session keeps the item it came from");
    assert_eq!(session["tags"], json!(["from-inbox"]));
    let id = bare(session["id"].as_str().unwrap()).to_owned();
    wait_for_state(&mut conn, &id, "active");
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(shown["source_item"], item.as_str());
    let terminals = h.fake.terminals();
    let agent = terminals.iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    assert_eq!(agent.argv.last().map(String::as_str), Some("Look at https://ci.example/b/1 (#7). be quick"));

    write_actions_json(&h, json!([{"id": "typo", "label": "Typo", "type": "launch-session", "remote": "{{item.missing}}"}]));
    wait_until("the action to change", || action_ids(&mut conn, json!({})) == ["typo"]);
    let refused = conn.call("action.run", json!({"action": "typo", "item": item})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("item.missing"), "a field the item lacks is named: {refused}");

    write_actions_json(&h, json!([{"id": "broken", "label": "Broken", "type": "launch-session", "remote": "{{item.missing or ''}}"}]));
    wait_until("the action to change", || action_ids(&mut conn, json!({})) == ["broken"]);
    let failed = conn.call("action.run", json!({"action": "broken", "item": item})).unwrap();
    let ended = wait_for_run(&mut conn, failed["run"]["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "failed", "{ended}");
    assert!(ended["run"]["error"].as_str().unwrap().contains("empty"), "{ended}");
}

/// A `claude` that speaks the stream-json protocol for one turn: it asks to run a Write, and answers done when allowed.
/// It records its arguments, so the test sees whether it was told to resume.
const STUB_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_1","name":"Write","input":{"file_path":"a.txt"}}]}}'
      printf '%s\n' '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"a.txt"},"tool_use_id":"toolu_1"}}' ;;
    *'"behavior":"allow"'*)
      printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"written","is_error":false}]}}'
      printf '%s\n' '{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"done"}]}}'
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

/// A claude whose turn is cut off inside a tool call: one call finished, the next one's block opened with no input yet.
const STUB_CLAUDE_CUT: &str = r#"#!/bin/sh
echo $$ > "$0.pid"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}'
      printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"a.txt","is_error":false}]}}'
      printf '%s\n' '{"type":"stream_event","event":{"type":"message_start","message":{"id":"m2"}}}'
      printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_2","name":"Bash","input":{}}}}'
      while :; do sleep 0.05; done ;;
  esac
done
"#;

/// t-dujzhc1h: an agent killed inside a tool call (a restart, a lost core) left its turn spinning. Its open rows end,
/// the row with no command goes, the turn shows it was cut off, and the next message starts the agent again.
#[test]
fn an_agent_that_dies_inside_a_tool_call_ends_its_turn_and_takes_the_next_message() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_CUT);
    let id = create_id(&mut conn, json!({"name": "cut", "path": h.folder("cut"), "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "run it"})).unwrap();
    let open = |v: &Value| v["items"].as_array().unwrap().iter().any(|i| i["tool"]["status"] == "running" && i["streaming"] == true);
    conversation_until(&mut conn, &id, |v| v["status"] == "working" && open(v));
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();

    let pid = std::fs::read_to_string(bin.join("claude.pid")).unwrap().trim().to_owned();
    std::process::Command::new("kill").args(["-9", &pid]).status().unwrap();

    let bare = bare(&id).to_owned();
    let event = sub.event_matching(|kind, data| kind == "conversation.changed" && data["session"].as_str().is_some_and(|s| s.ends_with(&bare)) && data["items"].is_array());
    let ended = conversation_until(&mut conn, &id, |v| v["status"] == "stopped");
    for view in [&event, &ended] {
        let items = view["items"].as_array().unwrap();
        assert!(items.iter().all(|i| i["streaming"].is_null() && !matches!(i["tool"]["status"].as_str(), Some("running" | "asking"))), "nothing runs on: {view}");
        assert!(items.iter().all(|i| i["id"] != "toolu_2"), "the call that never got its command goes: {view}");
        let tool = items.iter().find(|i| i["id"] == "toolu_1").unwrap_or_else(|| panic!("{view}"));
        assert_eq!(tool["tool"]["status"], "done", "the finished call stays: {view}");
        let last = items.last().unwrap();
        assert_eq!((last["kind"].as_str(), last["event"]["kind"].as_str()), (Some("event"), Some("interrupted")), "the turn says it was cut off: {view}");
    }
    assert!(ended["turn_started_at"].is_null() && ended["activity"].is_null(), "no live turn is left: {ended}");
    assert!(ended["view"] == "conversation" && ended["agent"].as_str().is_some_and(|a| !a.is_empty()), "the composer still takes a message: {ended}");

    std::fs::remove_file(bin.join("claude.pid")).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "again"})).unwrap();
    wait_until("the agent to start again", || bin.join("claude.pid").exists());
    let again = conversation_until(&mut conn, &id, |v| v["status"] == "working");
    assert!(again["items"].as_array().unwrap().iter().any(|i| i["text"] == "again"), "{again}");
    let pid = std::fs::read_to_string(bin.join("claude.pid")).unwrap().trim().to_owned();
    std::process::Command::new("kill").args(["-9", &pid]).status().unwrap();
}

/// A claude that records the KTRLR_VIEW it was started with, then answers like STUB_CLAUDE_CUT.
const STUB_CLAUDE_VIEW: &str = r#"#!/bin/sh
printf '%s' "$KTRLR_VIEW" > "$0.view"
printf '%s' "$KTRLR_AGENT" > "$0.agent"
printf '%s' "$KTRLR_TOKEN" > "$0.token"
echo $ > "$0.pid"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do :; done
"#;

/// t-y75p1cbx: a person's hooks tell the views apart by KTRLR_VIEW: `terminal` in the session's terminal, also after a
/// switch back, and `conversation` for the agent the Conversation View starts.
#[test]
fn agents_learn_their_view_from_ktrlr_view() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_VIEW);
    let id = create_id(&mut conn, json!({"name": "view", "path": h.folder("view"), "agent": claude.to_string_lossy()}));
    let terminal_views = |h: &Harness| {
        let core = h.fake.core.lock().unwrap();
        core.terminals.values().filter(|t| t.labels["ktrlr.role"] == "agent").map(|t| core.env[&t.address]["KTRLR_VIEW"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(terminal_views(&h), ["terminal"]);

    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "hi"})).unwrap();
    wait_until("the agent to start", || bin.join("claude.pid").exists());
    assert_eq!(std::fs::read_to_string(bin.join("claude.view")).unwrap(), "conversation");
    assert_eq!(std::fs::read_to_string(bin.join("claude.agent")).unwrap(), "claude", "the agent learns its name from KTRLR_AGENT");
    let token = std::fs::read_to_string(bin.join("claude.token")).unwrap();
    assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()), "the Conversation View gives its agent a token of its own: {token:?}");

    conn.call("conversation.switch", json!({"session": id, "view": "terminal", "force": true})).unwrap();
    let views = terminal_views(&h);
    assert!(!views.is_empty() && views.iter().all(|v| v == "terminal"), "the terminal the switch back starts: {views:?}");
}

/// The history picker (t-kikioz4v): a pick of the conversation the main agent runs in its conversation view answers
/// with that view, so the app shows it, and starts nothing.
#[test]
fn resuming_the_conversation_a_conversation_view_runs_answers_with_that_view() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_VIEW);
    let id = create_id(&mut conn, json!({"name": "viewed", "path": h.folder("viewed"), "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "hi"})).unwrap();
    wait_until("the agent to start", || bin.join("claude.pid").exists());
    let held = held_conversation(&mut conn, &id);
    let terminals = h.fake.terminals().len();

    let out = conn.call("session.open", json!({"session": id, "terminal": "agent", "resume": held})).unwrap();
    assert_eq!((out["conversation"].clone(), out["agent"].as_str()), (json!({"terminal": "claude"}), Some("claude")), "the agent's view that holds it is named: {out}");
    assert!(out["terminal"].is_null(), "{out}");
    assert_eq!(h.fake.terminals().len(), terminals, "nothing new starts");
}

fn conversation_until(conn: &mut Conn, session: &str, mut pick: impl FnMut(&Value) -> bool) -> Value {
    test_support::wait_for_some("the conversation matches", || {
        let view = conn.call("conversation.show", json!({"session": session})).unwrap();
        pick(&view).then_some(view)
    })
}

/// t-hd9vrzjw: an agent tab opened beside the session's agent starts as the session's own agent does: through its
/// profile, with ktrl's wiring and a conversation id ktrlr gives it, which its label and its slot both hold. Before,
/// the app started it from an argv of its own, so a bare `pi` ran and filed its conversation under another id.
#[test]
fn an_extra_agent_tab_starts_through_its_profile_with_wiring_and_an_id_ktrlr_gives() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let (claude, pi) = (executable(&bin.join("claude"), STUB_CLAUDE), executable(&bin.join("pi"), STUB_PI));
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    let config = json!({"agents": {"profiles": {"pi": {"command": pi.to_string_lossy(), "flags": ["--fast"]}}}, "agent_wiring": {"pi": {"skills": true}}});
    std::fs::write(h.paths.config_home.join("daemon.json"), config.to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");

    let id = create_id(&mut conn, json!({"name": "beside", "path": h.folder("beside"), "agent": claude.to_string_lossy()}));
    let opened = conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": "pi"})).unwrap();
    let tab = h.fake.terminals().into_iter().find(|t| opened["terminal"].as_str().unwrap().ends_with(&t.address)).unwrap();
    let label = |key: &str| tab.labels.get(key).map(String::as_str);
    assert_eq!((label("ktrlr.terminal"), label("ktrlr.agent_driver")), (Some("pi"), Some("pi")));
    let held = label("ktrlr.agent_session").expect("the tab names the conversation ktrlr gave it").to_owned();
    let line = launched_line(&tab);
    assert!(line.contains(&*pi.to_string_lossy()) && line.contains("--fast"), "the profile's command and flags: {line}");
    assert!(line.contains("--skill ") && line.contains("wiring/pi/skills"), "ktrl's wiring: {line}");
    assert!(line.contains(&format!("--session-id {held}")), "the id ktrlr holds is the one pi files under: {line}");
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(agent_entry(&shown, "pi")["conversation"], held.as_str(), "{shown}");
}

/// t-rnsmjq9c: an agent tab opened beside a chat's agent (a pi conversation resumed in a claude chat) keeps running
/// its own command when its view changes. Before, the switch rendered the workspace's command for it, so claude
/// started on pi's conversation id in the tab named pi, and died.
#[test]
fn an_extra_agent_tab_in_a_chat_keeps_its_own_command_when_its_view_changes() {
    let h = Harness::start_seeded(|paths, _| {
        let claude = executable(&paths.config_home.join("bin/claude"), STUB_CLAUDE);
        let dir = paths.config_home.join("workspaces/cv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Cv\n").unwrap();
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": {"profiles": {"claude": {"command": claude.to_string_lossy()}}}}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let (claude, pi) = (h.paths.config_home.join("bin/claude"), executable(&h.paths.config_home.join("bin/pi"), STUB_PI));
    let created = conn.call("session.create", json!({"name": "Cv mixed", "workspace": "local/workspace/personal:cv"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": pi.to_string_lossy(), "resume": "p-old"})).unwrap();
    let tab = live_agents(&h, "pi").pop().expect("the pi tab runs beside the chat's claude");
    let held = tab.labels["ktrlr.agent_session"].clone();
    let claude_text = claude.to_string_lossy().into_owned();
    let args_of = |program: &Path| std::fs::read_to_string(format!("{}.args", program.display())).unwrap_or_default();

    conn.call("conversation.switch", json!({"session": id, "terminal": "pi", "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "terminal": "pi", "text": "hello"})).unwrap();
    wait_until("pi to start for the conversation view", || args_of(&pi).contains(&held));
    assert!(!args_of(&claude).contains(&held), "the workspace's claude never gets pi's conversation: {}", args_of(&claude));

    conn.call("conversation.switch", json!({"session": id, "terminal": "pi", "view": "terminal", "force": true})).unwrap();
    let back = live_agents(&h, "pi").pop().expect("the pi tab is back in its terminal");
    let line = launched_line(&back);
    assert!(line.contains(&*pi.to_string_lossy()) && line.contains(&format!("--session-id {held}")), "pi starts again on its own conversation: {line}");
    assert!(!line.contains(&claude_text), "not the workspace's command: {line}");
    assert_eq!(back.labels.get("ktrlr.agent_driver").map(String::as_str), Some("pi"));
}

/// The backup of t-hd9vrzjw: an agent tab a caller started from its own argv got no id from ktrlr, so the agent filed
/// its conversation under an id of its own. Its conversation view reads that id back from the agent's store and does
/// not start a new conversation.
#[test]
fn an_agent_tab_started_from_a_callers_argv_gives_its_own_conversation_id_back() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("own");
    let claude = executable(&h.dir.path().join("bin/claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "own", "path": folder, "agent": claude.to_string_lossy()}));
    let own = json!({"session": id, "terminal": "helper", "argv": [claude.to_string_lossy()], "role": "agent", "agent": claude.to_string_lossy()});
    conn.call("session.open", own).unwrap();
    let tab = live_agents(&h, "helper").pop().expect("the tab runs");
    assert!(!tab.labels.contains_key("ktrlr.agent_session"), "ktrlr gave it no id: {:?}", tab.labels);

    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("c-own.jsonl"), "").unwrap();
    conn.call("conversation.switch", json!({"session": id, "terminal": "helper", "view": "conversation"})).unwrap();
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(agent_entry(&shown, "helper")["conversation"], "c-own", "{shown}");
}

/// A profile named after an agent keeps that agent's behaviour when its command is another binary (a nightly build, a
/// wrapper script). The session stores what it runs when it starts, and nothing reads the command line for it again.
#[test]
fn a_renamed_binary_under_an_agents_profile_keeps_the_agents_behaviour() {
    let h = Harness::start();
    let mut conn = h.conn();
    let nightly = executable(&h.dir.path().join("bin/cl-nightly"), STUB_CLAUDE);
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"agents": {"profiles": {"claude": {"command": nightly.to_string_lossy()}}}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");

    let id = create_id(&mut conn, json!({"name": "nightly", "path": h.folder("nightly"), "agent": "claude"}));
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(first_agent(&shown)["driver"], "claude", "{shown}");
    let agents = live_agents(&h, "claude");
    let [agent] = agents.as_slice() else { panic!("one agent terminal named for its driver: {:?}", h.fake.terminals()) };
    assert_eq!(agent.labels.get("ktrlr.agent_driver").map(String::as_str), Some("claude"));
    let line = launched_line(agent);
    assert!(line.contains("cl-nightly") && line.contains("--session-id"), "the nightly binary starts as claude does, on an id ktrlr gave it: {line}");
    assert_eq!(shown["terminals"][0]["conversation"], true, "its tab can show as a conversation: {shown}");

    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "Hello"})).unwrap();
    let view = conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    assert_eq!(view["agent"], "claude", "{view}");
    let args = std::fs::read_to_string(format!("{}.args", nightly.display())).unwrap();
    assert!(args.contains("stream-json"), "the conversation view runs the nightly binary over claude's protocol: {args}");
}

#[test]
fn custom_drivers_launch_with_their_own_identity_and_optional_conversation_adapter() {
    let h = Harness::start_seeded(|paths, _| {
        let drivers = paths.config_home.join("agents");
        std::fs::create_dir_all(&drivers).unwrap();
        std::fs::write(drivers.join("nightly.yaml"), "version: 1\nname: nightly\ninherit: claude\ncommand: cl-nightly\nvariants: { fast: { flags: ['--model', 'sonnet'] } }\n").unwrap();
        std::fs::write(drivers.join("notifier.yaml"), "version: 1\nname: notifier\ncommand: notify-agent\nintegration: none\n").unwrap();
    });
    let mut conn = h.conn();
    for (name, driver, adapter, binary) in [("nightly:fast", "nightly", "claude", "cl-nightly"), ("notifier", "notifier", "none", "notify-agent")] {
        let id = create_id(&mut conn, json!({"name": driver, "path": h.folder(driver), "agent": name}));
        let shown = conn.call("session.show", json!({"session": id})).unwrap();
        assert_eq!(first_agent(&shown)["driver"], driver);
        let agents = live_agents(&h, driver);
        let [agent] = agents.as_slice() else { panic!("one {driver} terminal: {agents:?}") };
        let label = |key: &str| agent.labels.get(key).map(String::as_str);
        assert_eq!((label("ktrlr.agent_driver"), label("ktrlr.agent_adapter"), label("ktrlr.agent_variant")), (Some(driver), Some(adapter), name.split_once(':').map(|(_, v)| v)));
        let line = launched_line(agent);
        assert!(line.contains(binary), "expected {binary:?} in {line}");
        assert_eq!(line.contains("--model sonnet --session-id"), adapter == "claude", "{line}");
        assert_eq!(shown["terminals"][0]["conversation"], adapter != "none", "{shown}");
    }

    let mut events = h.conn();
    events.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    std::fs::write(
        h.paths.config_home.join("daemon.json"),
        json!({"agents": {"settings": {"nightly": {"flags": ["--verbose"], "permission": "auto", "open_in": "terminal", "wire": {"mcp": true}}}}}).to_string(),
    )
    .unwrap();
    let data = events.event_matching(|_, data| data["file"] == "daemon.json");
    assert!(data["error"].is_null(), "{data}");
    create_id(&mut conn, json!({"name": "settings", "path": h.folder("settings"), "agent": "nightly:fast"}));
    let line = live_agents(&h, "nightly").iter().map(launched_line).find(|line| line.contains("--verbose")).expect("the new command includes the edited flags");
    assert!(line.contains("--verbose --model sonnet --permission-mode acceptEdits"), "{line}");
    assert!(line.contains("wiring/nightly"), "{line}");
}

#[test]
fn a_wrapped_agent_launches_inside_its_wrapper_and_render_reports_the_needs() {
    let h = Harness::start_seeded(|paths, _| {
        let wrappers = paths.config_home.join("wrappers");
        std::fs::create_dir_all(&wrappers).unwrap();
        std::fs::write(wrappers.join("jail.yaml"), "name: jail\nargv: [jail-run, --cwd, '{workdir}']\nenv_arg: [--env, '{name}']\nallowed_domains: [example.com]\n").unwrap();
    });
    let mut conn = h.conn();
    let folder = h.folder("wrapped");
    let id = create_id(&mut conn, json!({"name": "wrapped", "path": folder, "agent": "pi", "wrap": "jail"}));
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(first_agent(&shown)["driver"], "pi", "{shown}");
    let agents = live_agents(&h, "pi");
    let [agent] = agents.as_slice() else { panic!("one pi terminal: {agents:?}") };
    let line = launched_line(agent);
    assert!(line.contains("jail-run --cwd") && line.contains("--env KTRLR_TOKEN") && line.contains(" pi "), "{line}");
    assert_eq!(agent.labels.get("ktrlr.agent_wrapper").map(String::as_str), Some("jail"));

    let rendered = conn.call("agent.render", json!({"agent": "pi", "wrap": "jail"})).unwrap();
    assert_eq!(rendered["wrapper"], "jail", "{rendered}");
    assert_eq!(rendered["argv"][0], "jail-run", "{rendered}");
    assert!(rendered["sandbox"]["domains"].as_array().unwrap().iter().any(|d| d == "example.com"), "{rendered}");
    let missing = conn.call("session.create", json!({"name": "nowrap", "path": h.folder("nowrap"), "agent": "pi", "wrap": "missing"})).unwrap_err();
    assert_eq!(kind(&missing), "invalid", "{missing:?}");
}

/// t-nyvg39kn: a client replaces what it holds with a `conversation.changed` event's items. The status changes of a turn
/// carry none, so a feed made of the item events keeps the message, the tool call and the reply, and ends idle.
#[test]
fn a_turns_status_changes_carry_no_items_so_the_streamed_feed_survives_them() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "feed", "path": h.folder("feed"), "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();

    conn.call("conversation.send", json!({"session": id, "text": "Hello world"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "r1", "allow": true})).unwrap();
    let bare = bare(&id).to_owned();
    let mut feed: Vec<Value> = Vec::new();
    let mut statuses = Vec::new();
    sub.event_matching(|kind, data| {
        if !data["session"].as_str().is_some_and(|s| s.ends_with(&bare)) {
            return false;
        }
        if kind.starts_with("conversation.") {
            assert!(data["agent_name"].is_string() && data["terminal"] == data["agent_name"], "the only agent is named in `terminal` too, so an older app or hub reads it: {data}");
        }
        match kind {
            "conversation.item" => match feed.iter_mut().find(|i| i["id"] == data["item"]["id"]) {
                Some(held) => *held = data["item"].clone(),
                None => feed.push(data["item"].clone()),
            },
            "conversation.changed" => {
                assert!(data.get("items").is_none(), "a status change carries no items, which a client would replace its feed with: {data}");
                statuses.push(data["status"].as_str().unwrap_or_default().to_owned());
            }
            _ => {}
        }
        kind == "conversation.changed" && data["status"] == "idle"
    });
    assert!(statuses.contains(&"working".to_owned()) && statuses.contains(&"blocked".to_owned()), "{statuses:?}");
    let kinds: Vec<_> = feed.iter().map(|i| i["kind"].as_str().unwrap_or_default()).collect();
    assert_eq!(kinds, ["user", "tool", "assistant"], "the feed holds the message, the tool call and the reply: {feed:?}");
    assert_eq!((feed[0]["text"].as_str(), feed[2]["text"].as_str()), (Some("Hello world"), Some("done")));
    let shown = conn.call("conversation.show", json!({"session": id})).unwrap();
    assert!(shown["agent_name"].is_string() && shown["terminal"] == shown["agent_name"], "{shown}");
}

/// A `claude` whose turn n says "first n", waits for the file `$0.go<n>`, then says "second n" and ends the turn.
const PAUSING_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
n=0
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      n=$((n + 1))
      printf '{"type":"assistant","message":{"id":"m%sa","content":[{"type":"text","text":"first %s"}]}}\n' "$n" "$n"
      while [ ! -e "$0.go$n" ]; do sleep 0.05; done
      printf '{"type":"assistant","message":{"id":"m%sb","content":[{"type":"text","text":"second %s"}]}}\n' "$n" "$n"
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

/// A claude that stamps its records as claude does: each user turn streams a subagent's prompt and then an answer whose
/// `timestamp` is minute n of 2030-01-01 UTC, after any message the test sends.
#[cfg(unix)]
const STAMPED_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
n=0
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      n=$((n + 1))
      printf '{"type":"system","subtype":"init","session_id":"stub"}\n'
      printf '{"type":"user","uuid":"sub-%s","parent_tool_use_id":"task-%s","timestamp":"2030-01-01T00:0%s:00.000Z","message":{"role":"user","content":[{"type":"text","text":"subagent prompt %s"}]}}\n' "$n" "$n" "$n" "$n"
      printf '{"type":"assistant","timestamp":"2030-01-01T00:0%s:00.000Z","message":{"id":"m%s","content":[{"type":"text","text":"reply %s"}]}}\n' "$n" "$n" "$n"
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

/// t-dq3zdml1: a daemon that takes over a hosted agent replays its log. The replayed rows got the time of the replay,
/// so every turn read as hours long and the person's messages stood out of time; and a subagent's prompt showed as the
/// person's message. After a restart the feed has the same rows in the same order, each at the time the agent gave it.
#[cfg(unix)]
#[test]
fn a_restart_keeps_each_rows_order_and_time_and_no_subagent_prompt_is_the_persons() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let claude = executable(&h.dir.path().join("bin/claude"), STAMPED_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "stamped", "path": h.folder("stamped"), "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let replied = |n: u32| move |v: &Value| v["status"] == "idle" && texts(v).contains(&format!("assistant: reply {n}"));
    for (n, text) in [(1, "one"), (2, "two")] {
        conn.call("conversation.send", json!({"session": id, "text": text})).unwrap();
        conversation_until(&mut conn, &id, replied(n));
    }
    let rows = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| (i["id"].as_str().unwrap().to_owned(), i["kind"].as_str().unwrap().to_owned())).collect::<Vec<_>>();
    let before = conversation_until(&mut conn, &id, replied(2));
    assert_eq!(texts(&before), ["user: one", "assistant: reply 1", "user: two", "assistant: reply 2"], "{before}");

    h.restart();
    let mut conn = h.conn();
    let after = conversation_until(&mut conn, &id, replied(2));
    assert_eq!(rows(&after), rows(&before), "the same rows in the same order: {after}");
    let at = |v: &Value, text: &str| v["items"].as_array().unwrap().iter().find(|i| i["text"] == text).and_then(|i| i["started_at"].as_u64());
    let minute = |n: u64| 1_893_456_000_000 + n * 60_000;
    assert_eq!((at(&after, "reply 1"), at(&after, "reply 2")), (Some(minute(1)), Some(minute(2))), "a replayed row keeps the time the agent gave it: {after}");
    assert_eq!((at(&after, "one"), at(&after, "two")), (at(&before, "one"), at(&before, "two")), "the person's messages keep theirs: {after}");
}

fn texts(view: &Value) -> Vec<String> {
    view["items"].as_array().unwrap().iter().map(|i| format!("{}: {}", i["kind"].as_str().unwrap_or_default(), i["text"].as_str().unwrap_or_default())).collect()
}

/// t-ftjxpzfc: a ktrlr update restarts the daemon, and a Conversation View agent must not die with it. The agent runs
/// on under its host, the next daemon takes it over mid-turn, and the turn finishes in the view with every item once.
#[cfg(unix)]
#[test]
fn a_conversation_agent_survives_a_daemon_restart_mid_turn_and_its_turn_finishes_in_the_view() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), PAUSING_CLAUDE);
    let go = |n: u32| std::fs::write(format!("{}.go{n}", claude.display()), "").unwrap();
    let id = create_id(&mut conn, json!({"name": "survive", "path": h.folder("survive"), "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    go(1);
    conn.call("conversation.send", json!({"session": id, "text": "one"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && texts(v).contains(&"assistant: second 1".to_owned()));
    conn.call("conversation.send", json!({"session": id, "text": "two"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "working" && texts(v).contains(&"assistant: first 2".to_owned()));

    h.restart();
    let mut conn = h.conn();
    let resumed = conversation_until(&mut conn, &id, |v| texts(v).contains(&"assistant: first 2".to_owned()));
    assert_eq!(resumed["status"], "working", "the turn in flight still runs: {resumed}");
    go(2);
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && texts(v).contains(&"assistant: second 2".to_owned()));
    assert_eq!(texts(&done), ["user: one", "assistant: first 1", "assistant: second 1", "user: two", "assistant: first 2", "assistant: second 2"], "every item once: {done}");
    let started = std::fs::read_to_string(format!("{}.args", claude.display())).unwrap();
    assert_eq!(started.lines().count(), 1, "one agent process across the restart: {started}");

    go(3);
    conn.call("conversation.send", json!({"session": id, "text": "three"})).unwrap();
    let after = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && texts(v).contains(&"assistant: second 3".to_owned()));
    assert_eq!(texts(&after).len(), 9, "the taken-over agent takes new messages: {after}");
}

/// A codex app server whose turn n says "first n" and asks to run `touch n` (codex's request id 100 + n). Once
/// allowed, it waits for the file `$0.go<n>`, then finishes the command, says "second n" and ends the turn. It answers
/// each request of ours with that request's id, and records its arguments.
#[cfg(unix)]
const PAUSING_CODEX: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
n=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
    *'"method":"thread/start"'*) printf '{"id":%s,"result":{"thread":{"id":"th-p","turns":[]}}}\n' "$id" ;;
    *'"method":"turn/start"'*)
      n=$((n + 1))
      printf '{"id":%s,"result":{"turn":{"id":"tu-%s"}}}\n' "$id" "$n"
      printf '{"method":"turn/started","params":{"turn":{"id":"tu-%s"}}}\n' "$n"
      printf '{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"a-%s","text":"first %s","completedAtMs":1}}}\n' "$n" "$n"
      printf '{"method":"item/started","params":{"item":{"type":"commandExecution","id":"x-%s","command":"touch %s","commandActions":[],"status":"inProgress"}}}\n' "$n" "$n"
      printf '{"method":"item/commandExecution/requestApproval","id":%s,"params":{"itemId":"x-%s","command":"touch %s"}}\n' "$((100 + n))" "$n" "$n" ;;
    *'"decision":"accept"'*)
      while [ ! -e "$0.go$n" ]; do sleep 0.05; done
      printf '{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"x-%s","command":"touch %s","commandActions":[],"aggregatedOutput":"","exitCode":0,"status":"completed"}}}\n' "$n" "$n"
      printf '{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"b-%s","text":"second %s","completedAtMs":2}}}\n' "$n" "$n"
      printf '{"method":"turn/completed","params":{"turn":{"id":"tu-%s","status":"completed"}}}\n' "$n" ;;
  esac
done
"#;

/// t-jbmthyr6: a codex Conversation View agent outlives a daemon restart. The next daemon replays codex's log with the
/// requests the earlier one sent, so the thread is open and the turn goes on; an approval the earlier daemon answered
/// is not open again; and the new daemon's own requests get ids codex can answer.
#[cfg(unix)]
#[test]
fn a_codex_conversation_agent_survives_a_daemon_restart_mid_turn_and_an_answered_approval_stays_answered() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let codex = executable(&h.dir.path().join("bin/codex"), PAUSING_CODEX);
    let go = |n: u32| std::fs::write(format!("{}.go{n}", codex.display()), "").unwrap();
    let id = create_id(&mut conn, json!({"name": "cx-survive", "path": h.folder("cx-survive"), "agent": codex.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let said = |v: &Value| texts(v).into_iter().filter(|t| t.starts_with("user: ") || t.starts_with("assistant: ")).collect::<Vec<_>>();
    let replied = |n: u32| move |v: &Value| v["status"] == "idle" && texts(v).contains(&format!("assistant: second {n}"));
    go(1);
    conn.call("conversation.send", json!({"session": id, "text": "one"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "101", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, replied(1));
    conn.call("conversation.send", json!({"session": id, "text": "two"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "102", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "working");

    h.restart();
    let mut conn = h.conn();
    let resumed = conversation_until(&mut conn, &id, |v| texts(v).contains(&"assistant: first 2".to_owned()));
    assert_eq!(resumed["status"], "working", "the turn still runs and the answered approval is not open again: {resumed}");
    let error = conn.call("conversation.answer", json!({"session": id, "request": "102", "allow": true})).unwrap_err();
    assert_eq!(kind(&error), "not_found", "nothing waits on the answered request");
    go(2);
    let done = conversation_until(&mut conn, &id, replied(2));
    assert_eq!(said(&done), ["user: one", "assistant: first 1", "assistant: second 1", "user: two", "assistant: first 2", "assistant: second 2"], "every message once: {done}");
    let tools: Vec<_> = done["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "tool").map(|i| i["tool"]["status"].as_str().unwrap().to_owned()).collect();
    assert_eq!(tools, ["done", "done"], "each command once, finished: {done}");
    let started = std::fs::read_to_string(format!("{}.args", codex.display())).unwrap();
    assert_eq!(started.lines().count(), 1, "one codex process across the restart: {started}");

    go(3);
    conn.call("conversation.send", json!({"session": id, "text": "three"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "103", "allow": true})).unwrap();
    let after = conversation_until(&mut conn, &id, replied(3));
    assert_eq!(said(&after).len(), 9, "the taken-over codex takes new turns: {after}");
    conn.call("session.stop", json!({"session": id})).unwrap();
    wait_until("the codex host to end", || conversation_hosts(&h, bare(&id)).is_empty());
}

/// An ACP agent whose turn n says "first n" and asks permission for tool call `c<n>` (its request id 100 + n). Once
/// allowed, it waits for the file `$0.go<n>`, then finishes the call, says "second n" and answers the prompt. It answers
/// each request of ours with that request's id, and records its arguments.
#[cfg(unix)]
const PAUSING_ACP: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
send() { printf '%s\n' "$1"; }
update() { send "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"acp-p\",\"update\":$1}}"; }
n=0
prompt=""
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true}}}" ;;
    *'"method":"session/new"'*) send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"acp-p\"}}" ;;
    *'"method":"session/prompt"'*)
      n=$((n + 1))
      prompt=$id
      update "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"first $n\"}}"
      update "{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"c$n\",\"title\":\"touch $n\",\"kind\":\"execute\",\"status\":\"pending\",\"rawInput\":{\"command\":\"touch $n\"}}"
      send "{\"jsonrpc\":\"2.0\",\"id\":$((100 + n)),\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"acp-p\",\"toolCall\":{\"toolCallId\":\"c$n\"},\"options\":[{\"optionId\":\"ok\",\"name\":\"Allow\",\"kind\":\"allow_once\"}]}}" ;;
    *'"optionId":"ok"'*)
      while [ ! -e "$0.go$n" ]; do sleep 0.05; done
      update "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"c$n\",\"status\":\"completed\"}"
      update "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"second $n\"}}"
      send "{\"jsonrpc\":\"2.0\",\"id\":$prompt,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
"#;

/// t-y4n2seir: an ACP Conversation View agent outlives a daemon restart. The next daemon replays the agent's log with
/// the requests the earlier one sent, so the session it opened stays open (no `session/load` of its own), the turn goes
/// on, the answered permission is not open again, and a new prompt gets an id the agent can answer.
#[cfg(unix)]
#[test]
fn an_acp_conversation_agent_survives_a_daemon_restart_mid_turn_and_an_answered_permission_stays_answered() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let gemini = executable(&h.dir.path().join("bin/gemini"), PAUSING_ACP);
    let go = |n: u32| std::fs::write(format!("{}.go{n}", gemini.display()), "").unwrap();
    let id = create_id(&mut conn, json!({"name": "acp-survive", "path": h.folder("acp-survive"), "agent": gemini.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let said = |v: &Value| texts(v).into_iter().filter(|t| t.starts_with("user: ") || t.starts_with("assistant: ")).collect::<Vec<_>>();
    let replied = |n: u32| move |v: &Value| v["status"] == "idle" && texts(v).contains(&format!("assistant: second {n}"));
    go(1);
    conn.call("conversation.send", json!({"session": id, "text": "one"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "101", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, replied(1));
    conn.call("conversation.send", json!({"session": id, "text": "two"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "102", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "working");

    h.restart();
    let mut conn = h.conn();
    let resumed = conversation_until(&mut conn, &id, |v| texts(v).contains(&"assistant: first 2".to_owned()));
    assert_eq!(resumed["status"], "working", "the turn still runs and the answered permission is not open again: {resumed}");
    assert_eq!(resumed["agent_session_id"], "acp-p", "{resumed}");
    go(2);
    let done = conversation_until(&mut conn, &id, replied(2));
    assert_eq!(said(&done), ["user: one", "assistant: first 1", "assistant: second 1", "user: two", "assistant: first 2", "assistant: second 2"], "every message once: {done}");
    let tools: Vec<_> = done["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "tool").map(|i| i["tool"]["status"].as_str().unwrap().to_owned()).collect();
    assert_eq!(tools, ["done", "done"], "each call once, finished: {done}");
    let started = std::fs::read_to_string(format!("{}.args", gemini.display())).unwrap();
    assert_eq!(started.lines().count(), 1, "one agent process across the restart: {started}");

    go(3);
    conn.call("conversation.send", json!({"session": id, "text": "three"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "103", "allow": true})).unwrap();
    let after = conversation_until(&mut conn, &id, replied(3));
    assert_eq!(said(&after).len(), 9, "the taken-over agent takes new prompts: {after}");
    conn.call("session.stop", json!({"session": id})).unwrap();
    wait_until("the agent's host to end", || conversation_hosts(&h, bare(&id)).is_empty());
}

/// A `claude` that keeps every line it reads in `$0.lines` and answers its turn n with "reply n".
#[cfg(unix)]
const LINES_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
n=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.lines"
  case "$line" in
    *'"type":"user"'*)
      n=$((n + 1))
      printf '{"type":"assistant","message":{"id":"m%s","content":[{"type":"text","text":"reply %s"}]}}\n' "$n" "$n"
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

/// t-tq63yi9m: a `!command` row comes back once, in its place, after a daemon restart; and a daemon that died while it
/// wrote a record to a hosted agent leaves no half line for the next record to run into: the next daemon ends it first.
#[cfg(unix)]
#[test]
fn a_restart_keeps_a_shell_row_in_place_and_ends_a_record_the_old_daemon_cut_off() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let claude = executable(&h.dir.path().join("bin/claude"), LINES_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "hardened", "path": h.folder("hardened"), "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let replied = |n: u32| move |v: &Value| v["status"] == "idle" && texts(v).contains(&format!("assistant: reply {n}"));
    conn.call("conversation.send", json!({"session": id, "text": "one"})).unwrap();
    conversation_until(&mut conn, &id, replied(1));
    conn.call("conversation.shell", json!({"session": id, "command": "echo shell-out"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["items"].as_array().unwrap().iter().any(|i| i["tool"]["name"] == "!" && i["tool"]["status"] == "done"));
    conn.call("conversation.send", json!({"session": id, "text": "two"})).unwrap();
    let before = conversation_until(&mut conn, &id, replied(2));
    let rows = |v: &Value| -> Vec<String> {
        v["items"].as_array().unwrap().iter().map(|i| format!("{}: {}", i["kind"].as_str().unwrap(), i["tool"]["name"].as_str().unwrap_or(i["text"].as_str().unwrap_or_default()))).collect()
    };
    assert_eq!(rows(&before), ["user: one", "assistant: reply 1", "tool: !", "user: two", "assistant: reply 2"], "{before}");

    let hosts = conversation_hosts(&h, bare(&id));
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    let dir = hosts[0].0.clone();
    h.restart_after(|_| {
        use std::io::Write;
        let at = std::fs::metadata(dir.join("out")).unwrap().len();
        let mut noted = std::fs::OpenOptions::new().append(true).open(dir.join("noted")).unwrap();
        writeln!(noted, "{}", json!({"at": at, "sent": {"type": "control_request", "request_id": "cut"}})).unwrap();
        // Read and write, as the daemon opens it: the open does not wait for a reader.
        let mut fifo = std::fs::OpenOptions::new().read(true).write(true).open(dir.join("in")).unwrap();
        fifo.write_all(br#"{"type":"control_request","reque"#).unwrap();
    });
    let mut conn = h.conn();
    let after = conversation_until(&mut conn, &id, replied(2));
    assert_eq!(rows(&after), rows(&before), "the shell row once, in its place: {after}");
    conn.call("conversation.send", json!({"session": id, "text": "three"})).unwrap();
    conversation_until(&mut conn, &id, replied(3));
    let lines = std::fs::read_to_string(format!("{}.lines", claude.display())).unwrap();
    assert!(lines.lines().any(|l| l == r#"{"type":"control_request","reque"#), "the cut record ended as a line of its own: {lines}");
    let three = lines.lines().find(|l| l.contains("three")).expect("the third message reached claude");
    assert!(serde_json::from_str::<Value>(three).is_ok(), "the next record is whole: {three}");
}

/// t-tq63yi9m: a long-lived agent's restart must not replay its whole log. An idle send moves the replay start up to
/// the send, and the next daemon reads the turns before it from claude's transcript and replays only the log after: each
/// message shows once.
#[cfg(unix)]
#[test]
fn a_restart_after_a_moved_replay_start_reads_the_earlier_turns_from_the_transcript_and_shows_each_once() {
    let mut h = Harness::start_seeded(|paths, _| std::fs::write(paths.data_home.join("compact-at-once"), "").unwrap());
    let mut conn = h.conn();
    let folder = h.folder("compacted");
    let claude = executable(&h.dir.path().join("bin/claude"), LINES_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "compacted", "path": folder, "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let replied = |n: u32| move |v: &Value| v["status"] == "idle" && texts(v).contains(&format!("assistant: reply {n}"));
    conn.call("conversation.send", json!({"session": id, "text": "one"})).unwrap();
    conversation_until(&mut conn, &id, replied(1));
    // claude keeps the turn in its transcript, as it does before it answers the next message.
    let conv = held_conversation(&mut conn, &id);
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    let turn = [
        json!({"type":"user","uuid":"u1","timestamp":"2030-01-01T00:00:00.000Z","message":{"role":"user","content":"one"}}),
        json!({"type":"assistant","uuid":"a1","timestamp":"2030-01-01T00:00:01.000Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"reply 1"}]}}),
    ];
    std::fs::write(project.join(format!("{conv}.jsonl")), turn.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "two"})).unwrap();
    conversation_until(&mut conn, &id, replied(2));
    let hosts = conversation_hosts(&h, bare(&id));
    let meta: Value = serde_json::from_slice(&std::fs::read(hosts[0].0.join("meta.json")).unwrap()).unwrap();
    assert!(meta["replay_from"].as_u64().unwrap() > 0, "the send moved the replay start: {meta}");

    h.restart();
    let mut conn = h.conn();
    let after = conversation_until(&mut conn, &id, replied(2));
    assert_eq!(texts(&after), ["user: one", "assistant: reply 1", "user: two", "assistant: reply 2"], "each message once: {after}");
    conn.call("conversation.send", json!({"session": id, "text": "three"})).unwrap();
    let three = conversation_until(&mut conn, &id, replied(3));
    assert_eq!(texts(&three).len(), 6, "{three}");
    let started = std::fs::read_to_string(format!("{}.args", claude.display())).unwrap();
    assert_eq!(started.lines().count(), 1, "one claude across the restart: {started}");
}

/// A claude that streams as 2.1.345 does: an `init` naming its conversation at start and on every turn, and on
/// `/clear` a reset record whose `new_conversation_id` claude never writes a transcript for; the next turn's `init`
/// names the real one. On "two" it streams a message the person typed in its terminal before it answers.
#[cfg(unix)]
const CLEARING_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
sid=c1
case " $* " in *" --resume "*) sid=$(printf '%s' "$*" | sed 's/.*--resume \([^ ]*\).*/\1/') ;; esac
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$sid"
n=0
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*'/clear'*|*'/clear'*'"type":"user"'*)
      printf '{"type":"conversation_reset","new_conversation_id":"c-ghost","uuid":"c-ghost","trigger":"clear","session_id":"%s"}\n' "$sid"
      sid=c2
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":""}' ;;
    *'"type":"user"'*)
      n=$((n + 1))
      printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$sid"
      case "$line" in *'"two"'*)
        printf '{"type":"user","uuid":"typed-%s","origin":{"kind":"human"},"message":{"role":"user","content":"typed in the terminal"}}\n' "$n" ;;
      esac
      printf '{"type":"assistant","message":{"id":"m%s","content":[{"type":"text","text":"reply %s"}]}}\n' "$n" "$n"
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

/// t-2vi9mqb6: the person's messages stayed out of the view after a daemon restart, and a chat cleared with `/clear`
/// came back on a conversation claude never wrote. A hosted agent outlives its daemon, and the next daemon replays the
/// earlier one's messages: each message needs an id no other daemon gives out. The conversation to resume after a
/// clear is the one the next turn's `init` names.
#[cfg(unix)]
#[test]
fn the_persons_messages_show_in_order_across_a_clear_a_daemon_restart_and_a_resume() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("cleared");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), CLEARING_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "cleared", "path": folder, "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let said = |v: &Value| texts(v).into_iter().filter(|t| t.starts_with("user: ") || t.starts_with("assistant: ")).collect::<Vec<_>>();
    let replied = |n: u32| move |v: &Value| v["status"] == "idle" && texts(v).contains(&format!("assistant: reply {n}"));

    conn.call("conversation.send", json!({"session": id, "text": "one"})).unwrap();
    conversation_until(&mut conn, &id, replied(1));
    conn.call("conversation.send", json!({"session": id, "text": "/clear"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["event"]["summary"] == "Context cleared"));
    conn.call("conversation.send", json!({"session": id, "text": "two"})).unwrap();
    let cleared = conversation_until(&mut conn, &id, replied(2));
    assert_eq!(cleared["agent_session_id"], "c2", "the conversation claude goes on in after the clear, not the reset's id: {cleared}");

    h.restart();
    let mut conn = h.conn();
    conversation_until(&mut conn, &id, replied(2));
    conn.call("conversation.send", json!({"session": id, "text": "three"})).unwrap();
    let after = conversation_until(&mut conn, &id, replied(3));
    let want = ["user: one", "assistant: reply 1", "user: /clear", "user: two", "user: typed in the terminal", "assistant: reply 2", "user: three", "assistant: reply 3"];
    assert_eq!(said(&after), want, "every message once, in order, after the restart: {after}");
    let ids: Vec<&str> = after["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), ids.len(), "no two items share an id: {ids:?}");
    assert_eq!(after["agent_session_id"], "c2", "{after}");

    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("c2.jsonl"), "").unwrap();
    let launches = || std::fs::read_to_string(bin.join("claude.args")).unwrap().lines().map(str::to_owned).collect::<Vec<_>>();
    let before = launches().len();
    conn.call("session.stop", json!({"session": id})).unwrap();
    conn.call("session.start", json!({"session": id})).unwrap();
    wait_until("the agent to start again", || launches().len() > before);
    assert!(launches().last().unwrap().contains("--resume c2"), "the resume continues the cleared conversation: {:?}", launches());
    let resumed = conversation_until(&mut conn, &id, |v| v["status"] != "stopped");
    assert_eq!(said(&resumed), want, "the resumed chat keeps every message: {resumed}");
}

/// The hosted agents on disk for `session`: each folder and the host's pid from its meta file.
#[cfg(unix)]
fn conversation_hosts(h: &Harness, session: &str) -> Vec<(PathBuf, u32)> {
    let Ok(entries) = std::fs::read_dir(h.paths.data_home.join("conversation-hosts")) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let meta: Value = serde_json::from_slice(&std::fs::read(e.path().join("meta.json")).ok()?).ok()?;
            (meta["session"] == session).then(|| (e.path(), meta["pid"].as_u64().unwrap() as u32))
        })
        .collect()
}

#[cfg(unix)]
fn process_runs(pid: u32) -> bool {
    std::process::Command::new("kill").arg("-0").arg(pid.to_string()).stderr(std::process::Stdio::null()).status().unwrap().success()
}

/// A hosted agent for `session` that no daemon started: a `sleep` leading its own process group, in a host folder of
/// its own, as a process that started behind a stop or that an earlier daemon left would be.
#[cfg(unix)]
fn plant_conversation_host(data_home: &Path, session: &str, name: &str) -> (PathBuf, std::process::Child) {
    use std::os::unix::process::CommandExt;
    let dir = data_home.join("conversation-hosts").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(dir.join("in")).status().unwrap().success());
    std::fs::write(dir.join("out"), "").unwrap();
    let child = std::process::Command::new("sleep").arg("300").process_group(0).spawn().unwrap();
    let meta = json!({"session": session, "terminal": null, "agent": "claude", "pid": child.id(), "history_id": null, "history_len": 0});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    (dir, child)
}

/// t-f9lcdv8o: Stop on a Conversation View chat, which has no terminal, ends its hosted agent and any other agent of
/// the chat left on disk, and the chat is stopped.
#[cfg(unix)]
#[test]
fn stopping_a_conversation_view_chat_with_no_terminal_ends_its_agents_and_stops_it() {
    let h = conversation_chat_harness("claude", STUB_CLAUDE);
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Cv stop", "workspace": "local/workspace/personal:cv", "prompt": "make a file"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    assert!(chat_terminals(&h).is_empty(), "the chat runs in the view: {:?}", chat_terminals(&h));
    let held = conversation_hosts(&h, bare(&id));
    assert_eq!(held.len(), 1, "one hosted agent: {held:?}");
    let (planted, mut stray) = plant_conversation_host(&h.paths.data_home, &id, "stray");

    let stopped = conn.call("session.stop", json!({"session": id})).unwrap();
    assert_eq!(stopped["state"], "stopped", "{stopped}");
    wait_until("the chat's hosted agent to end", || !process_runs(held[0].1));
    wait_until("the stray agent to end", || stray.try_wait().unwrap().is_some());
    assert!(!planted.exists(), "the stray host's folder goes");
    wait_until("every host folder of the chat to go", || conversation_hosts(&h, bare(&id)).is_empty());
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(shown["state"], "stopped", "{shown}");
    let view = conn.call("conversation.show", json!({"session": id})).unwrap();
    assert_ne!(view["status"], "starting", "a look at a stopped chat starts no agent: {view}");
    assert!(conversation_hosts(&h, bare(&id)).is_empty(), "nor a host");
}

/// t-f9lcdv8o: a stopped Conversation View chat stays stopped across a daemon restart (every ktrlr update). An agent of
/// it that still runs, one its stop missed, ends instead of bringing the conversation back.
#[cfg(unix)]
#[test]
fn a_stopped_conversation_view_chat_stays_stopped_across_a_daemon_restart() {
    let mut h = conversation_chat_harness("claude", STUB_CLAUDE);
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Cv restart", "workspace": "local/workspace/personal:cv", "prompt": "make a file"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("session.stop", json!({"session": id})).unwrap();
    wait_until("the chat's agents to end", || conversation_hosts(&h, bare(&id)).is_empty());

    let mut left = None;
    h.restart_after(|paths| left = Some(plant_conversation_host(&paths.data_home, &id, "left")));
    let (planted, mut stray) = left.unwrap();
    let mut conn = h.conn();
    wait_until("the left agent to end", || stray.try_wait().unwrap().is_some());
    assert!(!planted.exists(), "its folder goes, so no later daemon takes it over");
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(shown["state"], "stopped", "the chat stays stopped: {shown}");
    assert!(shown["status"].is_null(), "no agent status for a stopped chat: {shown}");
    let view = conn.call("conversation.show", json!({"session": id})).unwrap();
    assert_ne!(view["status"], "starting", "{view}");
    assert!(conversation_hosts(&h, bare(&id)).is_empty(), "no agent runs for it");
}

/// t-hc9oqqbd: after a reboot no host of a Conversation View agent is left, and the next daemon starts the agent of
/// every active session itself, with no look at it. A host that a daemon restart finds alive is reattached instead.
#[cfg(unix)]
#[test]
fn a_conversation_view_agent_whose_host_is_gone_starts_again_with_the_daemon() {
    let mut h = conversation_chat_harness("claude", STUB_CLAUDE);
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Cv reboot", "workspace": "local/workspace/personal:cv", "prompt": "make a file"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    let before = conversation_hosts(&h, bare(&id));
    assert_eq!(before.len(), 1, "{before:?}");

    h.restart_after(|_| {
        for (dir, pid) in &before {
            std::process::Command::new("kill").args(["-9", "--", &format!("-{pid}")]).status().unwrap();
            wait_until("the host to end, as a reboot ends it", || !process_runs(*pid));
            std::fs::remove_dir_all(dir).unwrap();
        }
    });
    wait_until("the daemon to start the agent again", || conversation_hosts(&h, bare(&id)).iter().any(|(_, pid)| process_runs(*pid)));
    let after = conversation_hosts(&h, bare(&id));
    assert_eq!(after.len(), 1, "one agent runs for it: {after:?}");
    assert_eq!(h.conn().call("session.show", json!({"session": id})).unwrap()["state"], "active");
}

/// Hayden, #286 (t-318g19vj): a stopped chat opens read-only, and Send in its composer starts it. The composer's
/// `conversation.send` passes `start`: the chat starts and the message goes to its resumed conversation. Without
/// `start` a stopped chat refuses the message.
#[cfg(unix)]
#[test]
fn a_send_with_start_starts_a_stopped_conversation_view_chat_and_delivers_the_message() {
    let h = conversation_chat_harness("claude", STUB_CLAUDE);
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Cv send", "workspace": "local/workspace/personal:cv", "prompt": "make a file"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("session.stop", json!({"session": id})).unwrap();
    wait_until("the chat's agent to end", || conversation_hosts(&h, bare(&id)).is_empty());

    let shown = conn.call("conversation.show", json!({"session": id})).unwrap();
    assert!(shown["items"].as_array().unwrap().iter().any(|i| i["text"] == "make a file"), "a look reads its history: {shown}");
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["state"], "stopped", "and starts nothing");
    let refused = conn.call("conversation.send", json!({"session": id, "text": "again"})).unwrap_err();
    assert_eq!(kind(&refused), "conflict", "{refused}");

    conn.call("conversation.send", json!({"session": id, "text": "again", "start": true})).unwrap();
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["state"], "active", "Send started the chat");
    conversation_until(&mut conn, &id, |v| v["items"].as_array().unwrap().iter().any(|i| i["kind"] == "user" && i["text"] == "again"));
    assert_eq!(conversation_hosts(&h, bare(&id)).len(), 1, "one agent runs for it");
}

/// A `claude` that keeps every message it gets in `$0.stdin` and ends each turn at once.
const RECORDING_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' "$line" >> "$0.stdin"
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"ok"}' ;;
  esac
done
"#;

/// The newest `!` row once it has `status`. An older row with the same status must not end the wait (t-pwgvzh3s).
fn shell_row(conn: &mut Conn, session: &str, status: &str) -> Value {
    let newest = |v: &Value| v["items"].as_array().unwrap().iter().rev().find(|i| i["tool"]["name"] == "!").cloned();
    let view = conversation_until(conn, session, |v| newest(v).is_some_and(|row| row["tool"]["status"] == status));
    newest(&view).unwrap()
}

fn messages_to(claude: &Path, count: usize) -> Vec<String> {
    let file = PathBuf::from(format!("{}.stdin", claude.display()));
    wait_until("the agent to get the message", || std::fs::read_to_string(&file).is_ok_and(|t| t.lines().count() >= count));
    std::fs::read_to_string(&file).unwrap().lines().map(str::to_owned).collect()
}

/// t-gl6xmkls: a person's `!command` runs in the session's folder and shows as a row, starts no turn, and reaches the
/// agent once, at the start of the next message. A stop ends a running command and leaves the agent alone.
#[test]
fn a_shell_command_runs_in_the_checkout_and_reaches_the_agent_with_the_next_message() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("bang");
    let claude = executable(&h.dir.path().join("bin").join("claude"), RECORDING_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "bang", "path": folder, "agent": claude.to_string_lossy()}));
    assert_eq!(kind(&conn.call("conversation.shell", json!({"session": id, "command": "true"})).unwrap_err()), "conflict", "a session in its terminal runs no command here");
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();

    conn.call("conversation.shell", json!({"session": id, "command": "echo out; echo oops >&2; basename \"$PWD\"; exit 3"})).unwrap();
    let row = shell_row(&mut conn, &id, "failed");
    let output = row["tool"]["output"].as_str().unwrap();
    assert!(output.contains("out") && output.contains("oops") && output.contains("bang") && output.ends_with("(exit code 3)"), "{row}");
    assert_eq!((row["tool"]["kind"].as_str(), row["tool"]["input"]["command"].as_str().map(|c| c.starts_with("echo out"))), (Some("shell"), Some(true)));
    assert!(std::fs::metadata(format!("{}.stdin", claude.display())).is_err(), "a command starts no turn");

    conn.call("conversation.send", json!({"session": id, "text": "what did it say?"})).unwrap();
    let first = &messages_to(&claude, 1)[0];
    assert!(first.contains("<bash-input>echo out") && first.contains("<bash-stdout>out") && first.contains("<bash-stderr>oops") && first.contains("(exit code 3)"), "{first}");
    assert!(first.contains("what did it say?"), "the person's words follow the run: {first}");
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    conn.call("conversation.send", json!({"session": id, "text": "and now?"})).unwrap();
    let second = &messages_to(&claude, 2)[1];
    assert!(!second.contains("bash-input"), "a run reaches the agent once: {second}");

    conn.call("conversation.shell", json!({"session": id, "command": "sleep 30"})).unwrap();
    shell_row(&mut conn, &id, "running");
    assert_eq!(kind(&conn.call("conversation.shell", json!({"session": id, "command": "true"})).unwrap_err()), "conflict", "one command at a time");
    let started = Instant::now();
    conn.call("conversation.interrupt", json!({"session": id})).unwrap();
    let stopped = shell_row(&mut conn, &id, "failed");
    assert!(stopped["tool"]["output"].as_str().unwrap().ends_with("(stopped)"), "{stopped}");
    assert!(started.elapsed() < Duration::from_secs(20), "the stop ended the sleep");
}

#[test]
fn a_claude_session_moves_to_the_conversation_view_asks_for_approval_and_moves_back_to_its_terminal() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("conv");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let view = create(&mut conn, json!({"name": "conv", "path": folder, "agent": claude.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();

    let error = conn.call("conversation.send", json!({"session": id, "text": "hi"})).unwrap_err();
    assert_eq!(kind(&error), "conflict", "a session in its terminal takes no conversation message");

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!(
        (switched["view"].as_str(), switched["agent"].as_str(), switched["status"].as_str()),
        (Some("conversation"), Some("claude"), Some("starting")),
        "the view starts the agent without a turn"
    );
    assert!(h.fake.terminals().iter().all(|t| t.labels["ktrlr.role"] != "agent"), "the agent terminal closed");
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!((shown["state"].as_str(), first_agent(&shown)["view"].as_str()), (Some("active"), Some("conversation")));
    let killed = h.fake.core.lock().unwrap().killed.clone();
    let agent = killed.iter().find(|(_, labels)| labels.get("ktrlr.role").is_some_and(|r| r == "agent")).expect("the switch killed the agent terminal");
    assert_eq!(agent.1.get("ktrlr.ending_view").map(String::as_str), Some("conversation"), "the agent terminal says why it ends before it is killed, so every screen keeps its pane: {agent:?}");

    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    let asking = conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    let tool = asking["items"].as_array().unwrap().iter().find(|i| i["kind"] == "tool").unwrap().clone();
    assert_eq!((tool["tool"]["name"].as_str(), tool["tool"]["status"].as_str(), tool["tool"]["request"].as_str()), (Some("Write"), Some("asking"), Some("r1")));
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["status"], "blocked", "the session shows the conversation's status");
    assert_eq!(asking["activity"], "Waiting for your answer", "{asking}");
    assert!(asking["turn_started_at"].as_u64().is_some(), "a running turn says when it started: {asking}");
    assert!(tool["started_at"].as_u64().is_some() && tool["ended_at"].is_null(), "an asking tool has started, not ended: {tool}");

    conn.call("conversation.answer", json!({"session": id, "request": "r1", "allow": true})).unwrap();
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    assert!(done["activity"].is_null() && done["turn_started_at"].is_null(), "an idle conversation has no live line: {done}");
    let finished = done["items"].as_array().unwrap().iter().find(|i| i["kind"] == "tool").unwrap();
    assert!(finished["ended_at"].as_u64() >= finished["started_at"].as_u64(), "{finished}");
    let items: Vec<(String, String)> = done["items"].as_array().unwrap().iter().map(|i| (i["kind"].as_str().unwrap().to_owned(), i["text"].as_str().unwrap_or_default().to_owned())).collect();
    assert_eq!(items, [("user".into(), "make a file".into()), ("tool".into(), String::new()), ("assistant".into(), "done".into())]);
    let agent_session_id = done["agent_session_id"].as_str().unwrap().to_owned();
    let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
    assert!(args.contains(&format!("--session-id {agent_session_id} -p --input-format stream-json")), "{args}");

    // claude wrote its transcript under the folder's project name; the terminal resumes that conversation.
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(format!("{agent_session_id}.jsonl")), "").unwrap();
    let back = conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    assert_eq!((back["view"].as_str(), back["status"].as_str()), (Some("terminal"), Some("stopped")));
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").expect("the agent terminal is back");
    assert!(agent.argv.iter().any(|a| a.contains("claude --plugin-dir") && a.contains(&format!("--resume {agent_session_id}"))), "{:?}", agent.argv);
    assert_eq!(first_agent(&conn.call("session.show", json!({"session": id})).unwrap())["view"], "terminal");
}

#[test]
fn a_terminal_only_command_is_listed_and_sent_to_the_agent_terminal_once_it_is_ready() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("login");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "login", "path": folder, "agent": claude.to_string_lossy()}));
    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let login = switched["commands"].as_array().unwrap().iter().find(|c| c["name"] == "login").cloned();
    assert_eq!(login.map(|c| (c["kind"].clone(), c["insert"].clone())), Some((json!("terminal"), json!("/login"))), "{switched}");

    let error = conn.call("conversation.switch", json!({"session": id, "view": "conversation", "send": "/login"})).unwrap_err();
    assert_eq!(kind(&error), "invalid", "send goes only with the terminal");
    conn.call("conversation.switch", json!({"session": id, "view": "terminal", "send": "/login"})).unwrap();
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").expect("the agent terminal is back");
    assert!(h.fake.core.lock().unwrap().sent.is_empty(), "nothing is sent before the agent reports ready");
    h.fake.core.lock().unwrap().terminals.get_mut(&agent.address).unwrap().status = Some(Status { state: "idle".into(), ..Status::default() });
    wait_until("the command reaches the agent terminal", || h.fake.core.lock().unwrap().sent.contains(&(agent.address.clone(), "/login".to_owned())));
}

#[test]
fn switching_the_main_agent_leaves_an_agent_opened_beside_it_running() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("two");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "two", "path": folder, "agent": claude.to_string_lossy()}));
    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let names = |h: &Harness| {
        let mut names: Vec<String> = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.role"] == "agent").map(|t| t.labels["ktrlr.terminal"].clone()).collect();
        names.sort();
        names
    };
    assert_eq!(names(&h), ["claude", "claude-2"]);

    // The extra agent is in a turn; that does not hold the main one's switch.
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
    let extra = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.terminal"] == "claude-2").unwrap();
    let status = Status { state: "working".into(), ..Status::default() };
    h.fake.core.lock().unwrap().terminals.get_mut(&extra.address).unwrap().status = Some(status.clone());
    h.changes
        .send(vec![Change::Event(Event { seq: 1, terminal: extra.address.clone(), kind: EventKind::Status { status: Some(status), records: BTreeMap::new(), reported: true, status_ms: None } })])
        .unwrap();
    wait_until("claude-2 shows working", || {
        let shown = conn.call("session.show", json!({"session": id})).unwrap();
        shown["terminals"].as_array().unwrap().iter().any(|t| t["name"] == "claude-2" && t["status"] == "working")
    });

    let switched = conn.call("conversation.switch", json!({"session": id, "agent": "claude", "view": "conversation"})).unwrap();
    assert_eq!(switched["view"], "conversation", "{switched}");
    assert_eq!(names(&h), ["claude-2"], "only the first agent's terminal closed");

    // With the first agent in its conversation view, another agent takes a name of its own, and the first agent's name stays its own.
    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    assert_eq!(names(&h), ["claude-2", "claude-3"]);
    conn.call("conversation.switch", json!({"session": id, "agent": "claude", "view": "terminal"})).unwrap();
    assert!(names(&h).contains(&"claude".to_owned()), "the first agent came back: {:?}", names(&h));
    assert_eq!(names(&h).len(), 3, "both other agents kept running: {:?}", names(&h));
}

#[test]
fn an_agent_opened_with_resume_continues_its_conversation_when_no_running_agent_holds_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("again");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "again", "path": folder, "agent": claude.to_string_lossy()}));
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("c-old.jsonl"), "").unwrap();
    let opened = |conn: &mut Conn, params: Value| {
        let address = conn.call("session.open", params).unwrap()["terminal"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
        h.fake.terminals().into_iter().find(|t| t.address.ends_with(&address)).unwrap()
    };

    let resumed = opened(&mut conn, json!({"session": id, "terminal": "agent", "resume": "c-old"}));
    assert!(resumed.argv.join(" ").contains("--resume c-old"), "the agent continues its conversation: {:?}", resumed.argv);
    assert_eq!(resumed.labels.get("ktrlr.agent_session").map(String::as_str), Some("c-old"), "a later close records the id again");

    let twin = opened(&mut conn, json!({"session": id, "terminal": "agent", "resume": "c-old"}));
    let fresh = twin.labels["ktrlr.agent_session"].clone();
    assert!(fresh != "c-old" && twin.argv.join(" ").contains(&format!("--session-id {fresh}")), "a conversation a running agent holds starts anew: {:?}", twin.argv);

    let missing = opened(&mut conn, json!({"session": id, "terminal": "agent", "resume": "c-none"}));
    assert!(!missing.argv.join(" ").contains("--resume"), "a conversation with no transcript starts anew: {:?}", missing.argv);

    for params in [json!({"session": id, "terminal": "shell", "resume": "c-old"}), json!({"session": id, "terminal": "agent", "resume": " "})] {
        assert_eq!(kind(&conn.call("session.open", params.clone()).unwrap_err()), "invalid", "{params}");
    }
}

/// t-xhmk1v9o: a pick of the history that ran in another checkout continues here, and the other checkout keeps its own.
#[test]
fn a_conversation_of_another_checkout_resumes_here_on_a_copy() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let (folder, other) = (h.folder("here"), h.folder("elsewhere"));
    let claude = executable(&h.dir.path().join("bin").join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "here", "path": folder, "agent": claude.to_string_lossy()}));
    let project = |folder: &str| h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    let said = json!({"type": "user", "cwd": other, "message": {"role": "user", "content": "Tidy the config"}});
    let original = project(&other).join("c-far.jsonl");
    std::fs::create_dir_all(project(&other)).unwrap();
    std::fs::write(&original, format!("{said}\n")).unwrap();

    let out = conn.call("session.open", json!({"session": id, "terminal": "agent", "resume": "c-far"})).unwrap();
    let address = out["terminal"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
    let opened = h.fake.terminals().into_iter().find(|t| t.address.ends_with(&address)).unwrap();
    assert!(opened.argv.join(" ").contains("--resume c-far"), "the agent continues it: {:?}", opened.argv);
    assert_eq!(std::fs::read_to_string(&original).unwrap(), format!("{said}\n"), "the other checkout keeps its own");

    let listed = conn.call("conversation.history", json!({"session": id, "agent": "claude"})).unwrap();
    let rows = listed["conversations"].as_array().unwrap();
    assert_eq!((rows.len(), rows[0]["id"].as_str(), rows[0]["held_terminal"].as_str()), (1, Some("c-far"), Some(address.as_str())), "{listed}");
}

/// The history picker (t-ablet9y7): a codex conversation listed by conversation.history resumes in a claude session as
/// an extra codex agent, and the list then marks it held by that terminal.
#[test]
fn another_programs_conversation_resumes_as_an_extra_agent_and_shows_held() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("mixed");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let codex = executable(&bin.join("codex"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "mixed", "path": folder, "agent": claude.to_string_lossy()}));
    let day = h.paths.data_home.join("codex/sessions/2026/12/12");
    std::fs::create_dir_all(&day).unwrap();
    let rollout = [json!({"type": "session_meta", "payload": {"id": "t-old", "cwd": folder}}), json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Tidy the config"}})];
    std::fs::write(day.join("rollout-2026-12-12T10-00-00-t-old.jsonl"), rollout.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();

    let listed = conn.call("conversation.history", json!({"session": id, "agent": "codex"})).unwrap();
    assert_eq!((listed["conversations"][0]["id"].as_str(), listed["conversations"][0]["title"].as_str()), (Some("t-old"), Some("Tidy the config")), "{listed}");
    assert!(listed["conversations"][0].get("held").is_none(), "nothing runs it yet: {listed}");
    assert_eq!(listed["listable"], json!(["claude", "codex", "pi"]), "{listed}");

    let out = conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": codex.to_string_lossy(), "resume": "t-old"})).unwrap();
    let address = out["terminal"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
    let opened = h.fake.terminals().into_iter().find(|t| t.address.ends_with(&address)).unwrap();
    assert!(opened.argv.join(" ").contains("resume t-old"), "codex continues its thread: {:?}", opened.argv);
    assert_eq!(opened.labels.get("ktrlr.agent_command"), Some(&codex.to_string_lossy().into_owned()), "a revive starts codex again, not the session's claude");

    let listed = conn.call("conversation.history", json!({"session": id, "agent": "codex"})).unwrap();
    assert_eq!(listed["conversations"][0]["held"], "codex", "{listed}");
    assert_eq!(listed["conversations"][0]["held_terminal"].as_str(), Some(address.as_str()), "pane.focus takes the terminal that runs it: {listed}");
    let none = conn.call("conversation.history", json!({"session": id, "agent": "aider"})).unwrap();
    assert!(none["unsupported"].as_str().is_some_and(|why| why.contains("aider")), "{none}");
}

/// The resume model (t-c1l39iu1, rules 1 and 2): a terminal agent's slot holds a conversation id from its first start,
/// and Start and "Start agent" continue it. With no transcript yet the agent starts a new conversation under the same id,
/// without a note; beside a running agent, opening one is a new extra; an agent that picks its own id starts as it is.
#[test]
fn a_terminal_agent_keeps_its_conversation_id_and_start_and_start_agent_continue_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("slot");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "slot", "path": folder, "agent": claude.to_string_lossy(), "prompt": "go"}));
    let running = |t: &Terminal| !matches!(t.state.as_str(), "ended" | "finished");
    let main = |h: &Harness| h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.role"] == "agent" && t.labels["ktrlr.terminal"] == "claude" && running(t)).last().unwrap();

    let first = main(&h);
    let held = held_in(&conn.call("session.show", json!({"session": id})).unwrap()).as_str().expect("the first agent holds an id").to_owned();
    let line = first.argv.join(" ");
    assert!(line.contains(&format!("--session-id {held}")) && line.contains("go"), "the agent starts on the slot's id with its prompt: {line}");
    assert_eq!(first.labels.get("ktrlr.agent_session"), Some(&held));

    conn.call("session.stop", json!({"session": id})).unwrap();
    let started = conn.call("session.start", json!({"session": id})).unwrap();
    assert_eq!(held_in(&started), held.as_str(), "{started}");
    assert!(started["props"].get("ktrlr.note").is_none(), "a new conversation under the same id needs no note: {started}");
    let line = main(&h).argv.join(" ");
    assert!(line.contains(&format!("--session-id {held}")) && !line.contains("--resume"), "the agent wrote nothing yet, so it starts anew on the same id: {line}");

    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(format!("{held}.jsonl")), "").unwrap();
    conn.call("session.stop", json!({"session": id})).unwrap();
    conn.call("session.start", json!({"session": id})).unwrap();
    assert!(main(&h).argv.join(" ").contains(&format!("--resume {held}")), "Start continues the conversation: {:?}", main(&h).argv);

    let extra = conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let extra = h.fake.terminals().into_iter().find(|t| extra["terminal"].as_str().unwrap().ends_with(&t.address)).unwrap();
    assert_eq!(extra.labels["ktrlr.terminal"], "claude-2", "beside a running agent it is an extra");
    assert!(extra.argv.join(" ").contains("--session-id") && !extra.argv.join(" ").contains(&held), "with a new conversation: {:?}", extra.argv);

    let extra_id = extra.labels["ktrlr.agent_session"].clone();
    std::fs::write(project.join(format!("{extra_id}.jsonl")), "").unwrap();
    conn.call("session.stop", json!({"session": id})).unwrap();
    conn.call("session.start", json!({"session": id})).unwrap();
    let back = live_agents(&h, "claude-2").pop().expect("Start brings back the extra");
    assert!(back.argv.join(" ").contains(&format!("--resume {extra_id}")), "on its own conversation: {:?}", back.argv);
    assert_eq!(back.labels["ktrlr.agent_session"], extra_id.as_str());
    assert!(main(&h).argv.join(" ").contains(&format!("--resume {held}")), "and the main agent on its own: {:?}", main(&h).argv);

    h.fake.exit(&back.address, 0);
    conn.call("session.stop", json!({"session": id})).unwrap();
    conn.call("session.start", json!({"session": id})).unwrap();
    assert!(live_agents(&h, "claude-2").is_empty(), "an extra that ended before the stop stays gone");

    h.fake.exit(&main(&h).address, 0);
    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let reopened = main(&h);
    assert!(reopened.argv.join(" ").contains(&format!("--resume {held}")), "Start agent continues the main slot: {:?}", reopened.argv);

    let codex = executable(&bin.join("codex"), STUB_CODEX);
    let cx = create_id(&mut conn, json!({"name": "cx", "path": h.folder("cx"), "agent": codex.to_string_lossy()}));
    assert_eq!(held_in(&conn.call("session.show", json!({"session": cx})).unwrap()), Value::Null, "codex picks its own thread: nothing is made up");
}

/// The resume model follows `/clear` in a terminal (t-c1l39iu1, slice f): a claude terminal starts with ktrlr's session
/// plugin, whose SessionStart hook reports the new id with `conversation.adopt`, and the agent's place keeps that id.
#[test]
fn a_clear_in_an_agent_terminal_moves_its_place_to_the_new_conversation() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let claude = executable(&h.dir.path().join("bin/claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "clear", "path": h.folder("clear"), "agent": claude.to_string_lossy()}));
    let agent = |h: &Harness, name: &str| live_agents(h, name).pop().unwrap();
    let main = agent(&h, "claude");
    let plugin = h.paths.data_home.join("wiring/claude-session");
    assert!(main.argv.join(" ").contains(&format!("--plugin-dir {}", plugin.display())), "{:?}", main.argv);
    let hooks = std::fs::read_to_string(plugin.join("hooks/hooks.json")).unwrap();
    assert!(!hooks.contains("matcher") && hooks.contains("hook claude-session-start"), "every start reports its conversation: {hooks}");
    let token = token_of(&h, &id);
    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let extra = agent(&h, "claude-2");
    let extra_env = h.fake.core.lock().unwrap().env[&extra.address].clone();
    assert_eq!(extra_env["KTRLR_AGENT"], "claude-2");
    assert!(extra_env["KTRLR_TOKEN"].len() == 64 && extra_env["KTRLR_TOKEN"] != token, "an agent opened on a running session has a token of its own");

    let mut caller = conn_as(&h, Some(&id), Some(&token));
    let short = |address: &str| address.rsplit('/').next().unwrap().to_owned();
    let adopted = caller.call("conversation.adopt", json!({"id": "c-cleared", "terminal": short(&main.address)})).unwrap();
    assert_eq!((adopted["terminal"].as_str(), adopted["agent_session_id"].as_str()), (Some("claude"), Some("c-cleared")), "{adopted}");
    assert_eq!(held_conversation(&mut conn, &id), "c-cleared");
    assert_eq!(agent(&h, "claude").labels["ktrlr.agent_session"], "c-cleared", "the terminal names its conversation too");
    let mut tokenless = conn_as(&h, Some(&id), None);
    tokenless.call("conversation.adopt", json!({"id": "c-extra-cleared", "terminal": short(&extra.address)})).unwrap();
    assert_eq!(agent_entry(&conn.call("session.show", json!({"session": id})).unwrap(), "claude-2")["conversation"], "c-extra-cleared");
    assert_eq!(held_conversation(&mut conn, &id), "c-cleared", "the main agent keeps its own");

    conn.call("session.stop", json!({"session": id})).unwrap();
    conn.call("session.start", json!({"session": id})).unwrap();
    assert!(agent(&h, "claude").argv.join(" ").contains("--session-id c-cleared"), "Start continues the cleared conversation: {:?}", agent(&h, "claude").argv);
    assert!(agent(&h, "claude-2").argv.join(" ").contains("--session-id c-extra-cleared"), "{:?}", agent(&h, "claude-2").argv);

    assert_eq!(kind(&tokenless.call("conversation.adopt", json!({"id": "c-x", "terminal": "t999"})).unwrap_err()), "not_found");
    let other = create_id(&mut conn, json!({"name": "other", "path": h.folder("other"), "agent": claude.to_string_lossy()}));
    let mut neighbor = conn_as(&h, Some(&other), None);
    let first = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.session"] == bare(&id) && t.labels["ktrlr.terminal"] == "claude").last().unwrap();
    let current = short(&first.address);
    assert_eq!(kind(&neighbor.call("conversation.adopt", json!({"id": "c-x", "terminal": current})).unwrap_err()), "not_found", "only the caller's own terminals");
    assert_eq!(kind(&h.conn().call("conversation.adopt", json!({"id": "c-x", "terminal": "t1"})).unwrap_err()), "invalid", "no caller");
}

/// herdr-core runs a lost agent terminal's reported resume command in its place: its holder died, the core stopped or
/// the computer restarted (t-bzq3blkn). Every agent terminal starts through `ktrl hook agent-launch`, which reports
/// `ktrl hook agent-revive`, and `session.revive` answers the line that continues the conversation the place holds
/// at that moment, after a daemon restart too. A session stopped on purpose stays stopped.
#[test]
fn a_lost_agent_terminal_comes_back_on_the_conversation_its_place_holds() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let claude = executable(&h.dir.path().join("bin/claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "lost", "path": h.folder("lost"), "agent": claude.to_string_lossy()}));
    let main = live_agents(&h, "claude").pop().unwrap();
    let socket = h.paths.socket.to_string_lossy().into_owned();
    assert!(main.argv[2].contains(&format!("hook agent-launch --socket {socket} -- ")) && main.argv[2].ends_with("\"$@\"; exec \"$0\" -li"), "{:?}", main.argv);
    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let extra = live_agents(&h, "claude-2").pop().unwrap();
    let extra_id = extra.labels["ktrlr.agent_session"].clone();
    let short = |address: &str| address.rsplit('/').next().unwrap().to_owned();
    let mut caller = conn_as(&h, Some(&id), None);
    caller.call("conversation.adopt", json!({"id": "c-cleared", "terminal": short(&main.address)})).unwrap();

    let revive = |caller: &mut Conn, terminal: &str| caller.call("session.revive", json!({"terminal": short(terminal)}));
    let revived = revive(&mut caller, &main.address).unwrap();
    assert_eq!((revived["terminal"].as_str(), revived["agent_session_id"].as_str()), (Some("claude"), Some("c-cleared")), "{revived}");
    let argv: Vec<&str> = revived["argv"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(matches!(argv[1], "-ic" | "-c") && argv[2].contains("c-cleared") && argv[2].contains(&claude.to_string_lossy().into_owned()), "{argv:?}");
    assert!(!argv[2].contains("agent-launch"), "agent-revive reports itself: {argv:?}");
    let extra_back = revive(&mut caller, &extra.address).unwrap();
    assert_eq!(extra_back["agent_session_id"].as_str(), Some(extra_id.as_str()), "an extra keeps its own conversation: {extra_back}");

    h.restart();
    let mut caller = conn_as(&h, Some(&id), None);
    let after_reboot = revive(&mut caller, &main.address).unwrap();
    assert_eq!(after_reboot["agent_session_id"], "c-cleared", "a restarted daemon still knows the conversation: {after_reboot}");

    assert_eq!(kind(&revive(&mut caller, "t999").unwrap_err()), "not_found");
    assert_eq!(kind(&h.conn().call("session.revive", json!({"terminal": short(&main.address)})).unwrap_err()), "invalid", "no caller");
    let mut conn = h.conn();
    conn.call("session.stop", json!({"session": id})).unwrap();
    assert_eq!(kind(&revive(&mut caller, &main.address).unwrap_err()), "conflict", "a stopped session stays stopped");
}

/// A chat's terminal ends with its agent, and comes back the same way: through `agent-launch` with nothing after it,
/// and `session.revive` continues the chat's conversation (t-bzq3blkn).
#[test]
fn a_lost_chat_terminal_comes_back_on_the_chats_conversation() {
    let h = chat_harness();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let id = create_chat(&mut conn);
    let held = held_conversation(&mut conn, &id);
    let terminal = chat_terminals(&h).pop().unwrap();
    assert!(terminal.argv[2].contains("hook agent-launch --socket ") && !terminal.argv[2].contains("exec"), "the chat ends with its agent: {:?}", terminal.argv);
    let short = terminal.address.rsplit('/').next().unwrap().to_owned();
    let mut caller = conn_as(&h, Some(&id), None);
    let revived = caller.call("session.revive", json!({"terminal": short})).unwrap();
    assert_eq!(revived["agent_session_id"].as_str(), Some(held.as_str()), "{revived}");
    assert!(revived["argv"][2].as_str().unwrap().contains(&held), "{revived}");
    conn.call("session.stop", json!({"session": id})).unwrap();
    assert_eq!(kind(&caller.call("session.revive", json!({"terminal": short})).unwrap_err()), "conflict");
}

/// `conversation.new` (resume model rule 3, Hayden's Q3): a new conversation in the agent's own place, whichever view it
/// shows in. A stopped session only forgets its conversation, and an agent that names its own id gets none from ktrlr.
#[test]
fn a_new_conversation_starts_in_the_same_place_on_a_new_id() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "renew", "path": h.folder("renew"), "agent": claude.to_string_lossy()}));
    let first = held_conversation(&mut conn, &id);
    let old = live_agents(&h, "claude").remove(0);

    let renewed = conn.call("conversation.new", json!({"session": id})).unwrap();
    assert_eq!(renewed["view"], "terminal", "{renewed}");
    let second = held_conversation(&mut conn, &id);
    assert_ne!(second, first);
    let now = live_agents(&h, "claude");
    assert_eq!(now.len(), 1, "one agent runs the new conversation: {now:?}");
    assert!(now[0].address != old.address && now[0].argv.join(" ").contains(&format!("--session-id {second}")), "{:?}", now[0].argv);
    assert_eq!((now[0].labels["ktrlr.tab"].as_str(), now[0].labels["ktrlr.agent_session"].as_str()), (old.labels["ktrlr.tab"].as_str(), second.as_str()), "in the same tab");
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["state"], "active");

    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let extra_first = live_agents(&h, "claude-2").remove(0).labels["ktrlr.agent_session"].clone();
    conn.call("conversation.new", json!({"session": id, "terminal": "claude-2"})).unwrap();
    let extra_now = live_agents(&h, "claude-2");
    let extra_second = agent_entry(&conn.call("session.show", json!({"session": id})).unwrap(), "claude-2")["conversation"].as_str().unwrap().to_owned();
    assert_ne!(extra_second, extra_first);
    assert!(extra_now.len() == 1 && extra_now[0].argv.join(" ").contains(&format!("--session-id {extra_second}")), "{extra_now:?}");
    assert_eq!(held_conversation(&mut conn, &id), second, "the main agent keeps its own");

    conn.call("conversation.switch", json!({"session": id, "agent": "claude", "view": "conversation"})).unwrap();
    let in_view = conn.call("conversation.new", json!({"session": id, "agent": "claude"})).unwrap();
    let third = held_conversation(&mut conn, &id);
    assert_eq!(in_view["view"], "conversation", "{in_view}");
    assert!(third != second && live_agents(&h, "claude").is_empty(), "the conversation view starts it with no terminal");

    conn.call("session.stop", json!({"session": id})).unwrap();
    let stopped = conn.call("conversation.new", json!({"session": id, "agent": "claude"})).unwrap();
    assert_ne!(held_conversation(&mut conn, &id), third, "{stopped}");
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["state"], "stopped", "a stopped session stays stopped");

    let codex = executable(&bin.join("codex"), STUB_CODEX);
    let cx = create_id(&mut conn, json!({"name": "renew-codex", "path": h.folder("renew-codex"), "agent": codex.to_string_lossy()}));
    conn.call("conversation.new", json!({"session": cx})).unwrap();
    assert_eq!(held_in(&conn.call("session.show", json!({"session": cx})).unwrap()), Value::Null, "codex names its own thread");
    assert_eq!(live_agents(&h, "codex").len(), 1);
}

#[test]
fn an_extra_agent_terminal_has_its_own_conversation_that_survives_a_daemon_restart() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("extra");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "extra", "path": folder, "agent": claude.to_string_lossy()}));
    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let agent = |h: &Harness, name: &str| h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent" && t.labels["ktrlr.terminal"] == name);
    let main = agent(&h, "claude").unwrap();
    let extra = agent(&h, "claude-2").unwrap();
    let launched = extra.labels["ktrlr.agent_session"].clone();
    assert!(extra.argv.join(" ").contains(&format!("--session-id {launched}")), "the extra claude starts on its own id: {:?}", extra.argv);
    assert!(!main.argv.join(" ").contains(&launched), "the main agent keeps its own conversation: {:?}", main.argv);

    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation", "terminal": "claude-2"})).unwrap();
    assert_eq!((switched["terminal"].as_str(), switched["view"].as_str(), switched["agent_session_id"].as_str()), (Some("claude-2"), Some("conversation"), Some(launched.as_str())), "{switched}");
    assert!(agent(&h, "claude").is_some() && agent(&h, "claude-2").is_none(), "only the extra's terminal closed");
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(agent_entry(&shown, "claude")["view"], "terminal", "the first agent stays in its terminal: {shown}");
    assert_eq!((agent_entry(&shown, "claude-2")["view"].as_str(), agent_entry(&shown, "claude-2")["conversation"].as_str()), (Some("conversation"), Some(launched.as_str())), "{shown}");
    let main_view = conn.call("conversation.show", json!({"session": id, "agent": "claude"})).unwrap();
    assert_eq!((main_view["view"].as_str(), main_view["terminal"].as_str(), main_view["agent_name"].as_str()), (Some("terminal"), Some("claude"), Some("claude")), "{main_view}");
    assert_eq!(kind(&conn.call("conversation.send", json!({"session": id, "agent": "claude", "text": "hi"})).unwrap_err()), "conflict", "an agent in its terminal takes no conversation message");
    assert_eq!(kind(&conn.call("conversation.show", json!({"session": id, "terminal": "nope"})).unwrap_err()), "invalid", "a name that is no agent of the session");
    let by_agent = conn.call("conversation.show", json!({"session": id, "agent": "claude-2"})).unwrap();
    assert_eq!((by_agent["terminal"].as_str(), by_agent["view"].as_str()), (Some("claude-2"), Some("conversation")), "agent is the new name of terminal: {by_agent}");
    assert_eq!(kind(&conn.call("conversation.show", json!({"session": id, "agent": "claude-2", "terminal": "claude"})).unwrap_err()), "invalid", "two different names");
    assert_eq!(kind(&conn.call("conversation.show", json!({"session": id, "agent": "nope"})).unwrap_err()), "invalid");
    let own = conn_as_agent(&h, &id, None, Some("claude-2")).call("conversation.show", json!({"session": id})).unwrap();
    assert_eq!(own["terminal"], "claude-2", "no name from the calling agent of the session means itself: {own}");
    let ambiguous = conn.call("conversation.show", json!({"session": id})).unwrap_err();
    assert_eq!(
        (kind(&ambiguous), ambiguous["data"]["hint"].as_str()),
        ("invalid", Some(format!("session {} has agents claude, claude-2: pass --agent <name>", bare(&id)).as_str())),
        "no name and several agents: {ambiguous}"
    );

    let extra_until = |conn: &mut Conn, pick: &dyn Fn(&Value) -> bool| {
        test_support::wait_for_some("the conversation matches", || {
            let view = conn.call("conversation.show", json!({"session": id, "terminal": "claude-2"})).unwrap();
            pick(&view).then_some(view)
        })
    };
    conn.call("conversation.send", json!({"session": id, "terminal": "claude-2", "text": "make a file"})).unwrap();
    let item = sub.event_matching(|kind, data| kind == "conversation.item" && data["item"]["kind"] == "user");
    assert_eq!(item["terminal"], "claude-2", "{item}");
    extra_until(&mut conn, &|v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "terminal": "claude-2", "request": "r1", "allow": true})).unwrap();
    extra_until(&mut conn, &|v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["text"] == "done"));
    let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
    assert!(args.contains(&format!("--session-id {launched}")), "the structured process runs the extra's own conversation: {args}");
    let read = conn.call("session.read", json!({"session": id, "terminal": "claude-2"})).unwrap();
    assert_eq!((read["terminal"].as_str(), read["address"].as_str()), (Some("claude-2"), Some(format!("conversation/{}/claude-2", id.rsplit('/').next().unwrap()).as_str())), "{read}");
    let ambiguous = conn.call("session.read", json!({"session": id})).unwrap_err();
    assert_eq!(kind(&ambiguous), "invalid", "session.read follows the same rule: {ambiguous}");
    let ambiguous = conn.call("session.send", json!({"session": id, "text": "hi"})).unwrap_err();
    assert_eq!(kind(&ambiguous), "invalid", "and so does session.send: {ambiguous}");

    // The first agent switches too: two conversations, each with its own items.
    conn.call("conversation.switch", json!({"session": id, "agent": "claude", "view": "conversation"})).unwrap();
    let main_view = conn.call("conversation.show", json!({"session": id, "terminal": "claude"})).unwrap();
    assert_eq!((main_view["view"].as_str(), main_view["terminal"].as_str()), (Some("conversation"), Some("claude")), "with two agents each one's name is in `terminal`: {main_view}");
    assert!(main_view["items"].as_array().unwrap().is_empty(), "{main_view}");
    assert_ne!(main_view["agent_session_id"].as_str(), Some(launched.as_str()));

    // Their agents ended while no daemon ran (their hosts' folders went), so the next daemon finds none running. The
    // hosts end before their folders go: a host still starting creates files in a folder being removed.
    #[cfg(unix)]
    let hosts = conversation_hosts(&h, bare(&id));
    h.restart_after(|paths| {
        #[cfg(unix)]
        for (_, pid) in &hosts {
            std::process::Command::new("kill").args(["-9", "--", &format!("-{pid}")]).status().unwrap();
            wait_until("the host to end", || !process_runs(*pid));
        }
        std::fs::remove_dir_all(paths.data_home.join("conversation-hosts")).unwrap();
    });
    let mut conn = h.conn();
    let back = conn.call("conversation.show", json!({"session": id, "terminal": "claude-2"})).unwrap();
    assert_eq!((back["view"].as_str(), back["agent_session_id"].as_str(), back["terminal"].as_str()), (Some("conversation"), Some(launched.as_str()), Some("claude-2")), "{back}");

    // Back to its terminal: the extra starts again under its own name and id.
    conn.call("conversation.switch", json!({"session": id, "view": "terminal", "terminal": "claude-2"})).unwrap();
    let again = test_support::wait_for_some("the extra's terminal to come back", || agent(&h, "claude-2"));
    assert_eq!(again.labels["ktrlr.agent_session"], launched.as_str());

    let closed = conn.call("conversation.close", json!({"session": id, "terminal": "claude-2"})).unwrap();
    assert_eq!((closed["terminal"].as_str(), closed["view"].as_str()), (Some("claude-2"), Some("terminal")), "{closed}");
    assert!(agent(&h, "claude-2").is_none(), "its terminal closed");
    assert_eq!(agent_entry(&conn.call("session.show", json!({"session": id})).unwrap(), "claude-2")["state"], "closed");

    // The main agent started again with the daemon (t-hc9oqqbd), so opening the agent opens an extra beside it.
    // A stop keeps the extras: the next start brings back the main agent and each extra, in the view each was in.
    conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let name = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap().labels["ktrlr.terminal"].clone();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation", "terminal": name})).unwrap();
    let held = agent_entry(&conn.call("session.show", json!({"session": id})).unwrap(), &name)["conversation"].clone();
    assert!(held.is_string(), "{held}");
    conn.call("session.stop", json!({"session": id})).unwrap();
    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!((agent_entry(&shown, &name)["conversation"].clone(), agent_entry(&shown, &name)["view"].as_str()), (held.clone(), Some("conversation")), "{shown}");
    conn.call("session.start", json!({"session": id})).unwrap();
    let back = conn.call("conversation.show", json!({"session": id, "terminal": name})).unwrap();
    assert_eq!((back["view"].as_str(), back["agent_session_id"].clone()), (Some("conversation"), held), "{back}");
}

/// A `claude` with an `asyncRewake` Stop hook, as claude 2.1.339 streams it with `--include-hook-events`: it answers
/// the message, starts the hook and ends the turn; once `$0.rewake` exists the hook exits 2 and claude starts a turn by itself, which
/// ends once `$0.finish` exists.
const STUB_CLAUDE_REWAKE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"ok"}]}}'
      printf '%s\n' '{"type":"system","subtype":"hook_started","hook_id":"k1","hook_name":"Stop","hook_event":"Stop","uuid":"h0"}'
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
      (
        until [ -e "$0.rewake" ]; do sleep 0.05; done
        printf '%s\n' '{"type":"system","subtype":"hook_response","hook_id":"k1","hook_name":"Stop","hook_event":"Stop","output":"New work is waiting.\n","stdout":"","stderr":"New work is waiting.\n","exit_code":2,"outcome":"error","uuid":"h1"}'
        printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
        printf '%s\n' '{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"on it"}]}}'
        until [ -e "$0.finish" ]; do sleep 0.05; done
        printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"on it"}'
      ) & ;;
  esac
done
wait
"#;

#[test]
fn an_async_stop_hook_wakes_the_conversation_and_shows_why() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("rewake");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_REWAKE);
    let view = create(&mut conn, json!({"name": "rewake", "path": folder, "agent": claude.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();

    conn.call("conversation.send", json!({"session": id, "text": "hi"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["text"] == "ok"));
    let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
    assert!(args.contains("--include-hook-events"), "claude streams the hook events that carry an async hook's feedback: {args}");

    std::fs::write(bin.join("claude.rewake"), "").unwrap();
    let woke = conversation_until(&mut conn, &id, |v| v["status"] == "working");
    assert!(woke["turn_started_at"].as_u64().is_some(), "the turn claude started says when: {woke}");
    let hook = woke["items"].as_array().unwrap().iter().find(|i| i["kind"] == "event").cloned().unwrap_or_else(|| panic!("no hook item: {woke}"));
    assert_eq!(hook["event"]["summary"], "Woken: New work is waiting.", "{hook}");
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["status"], "working", "the session shows the woken agent working");

    std::fs::write(bin.join("claude.finish"), "").unwrap();
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["text"] == "on it"));
    let kinds: Vec<&str> = done["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "assistant", "event", "assistant"], "{done}");
}

#[test]
fn a_running_async_stop_hook_refuses_a_new_effort_and_the_terminal_view_until_it_answers() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("hookwait");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_REWAKE);
    let view = create(&mut conn, json!({"name": "hookwait", "path": folder, "agent": claude.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "hi"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["text"] == "ok"));

    let effort = conn.call("conversation.model", json!({"session": id, "effort": "high"})).unwrap_err();
    assert_eq!(kind(&effort), "conflict", "{effort}");
    assert!(message(&effort).contains("waiting on a Stop hook") && message(&effort).contains("a new effort"), "the refusal says why: {effort}");
    let switch = conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap_err();
    assert_eq!(kind(&switch), "conflict", "{switch}");
    assert!(message(&switch).contains("is waiting on a Stop hook"), "the app asks before a forced switch on these words: {switch}");
    assert_eq!(std::fs::read_to_string(bin.join("claude.args")).unwrap().lines().count(), 1, "claude kept its process");

    std::fs::write(bin.join("claude.rewake"), "").unwrap();
    std::fs::write(bin.join("claude.finish"), "").unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["text"] == "on it"));
    let changed = conn.call("conversation.model", json!({"session": id, "effort": "high"})).unwrap();
    assert_eq!(changed["effort"], "high", "the hook answered, so the effort changes: {changed}");
}

/// A `claude` that answers each message at once and keeps a permission mode the way claude 2.1 does: it names the mode
/// in a status record after each change, refuses `dontAsk` with an error reply, and moves to `auto` itself when asked
/// to. It records its arguments and every line it reads.
const STUB_CLAUDE_MODES: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.stdin"
  case "$line" in
    *'"mode":"dontAsk"'*)
      id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
      printf '%s\n' "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"request_id\":\"$id\",\"error\":\"Cannot set permission mode to dontAsk\"}}" ;;
    *'"set_permission_mode"'*)
      id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
      mode=$(printf '%s' "$line" | sed 's/.*"mode":"\([^"]*\)".*/\1/')
      printf '%s\n' "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$id\",\"response\":{\"mode\":\"$mode\"}}}"
      printf '%s\n' "{\"type\":\"system\",\"subtype\":\"status\",\"status\":null,\"permissionMode\":\"$mode\"}" ;;
    *'go auto'*)
      printf '%s\n' '{"type":"system","subtype":"status","status":null,"permissionMode":"auto"}'
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"ok"}' ;;
    *'"type":"user"'*)
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"ok"}' ;;
  esac
done
"#;

#[test]
fn the_permission_mode_survives_switches_both_ways_and_the_conversation_changes_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("modes");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_MODES);
    let agent = format!("{} --dangerously-skip-permissions", claude.to_string_lossy());
    let view = create(&mut conn, json!({"name": "modes", "path": folder, "agent": agent})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();

    // In its terminal the person moved claude to plan mode (Shift+Tab); claude wrote that into its transcript.
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    let conversation = held_conversation(&mut conn, &id);
    let transcript = |mode: &str| {
        [json!({"type": "permission-mode", "permissionMode": "bypassPermissions"}), json!({"type": "user", "permissionMode": mode, "message": {"role": "user", "content": "hi"}})]
            .map(|r| r.to_string())
            .join("\n")
    };
    std::fs::write(project.join(format!("{conversation}.jsonl")), transcript("plan")).unwrap();

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!(switched["mode"], "plan", "the mode the terminal was in: {switched}");
    let modes: Vec<&str> = switched["modes"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
    assert_eq!(modes, ["default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions"]);
    conn.call("conversation.send", json!({"session": id, "text": "hi"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
    assert!(args.contains(&format!("--permission-mode plan --allow-dangerously-skip-permissions --resume {conversation} -p")), "{args}");
    assert!(!args.contains(" --dangerously-skip-permissions"), "the mode replaces the command's own flag: {args}");

    let changed = conn.call("conversation.mode", json!({"session": id, "mode": "acceptEdits"})).unwrap();
    assert_eq!(changed["mode"], "acceptEdits");
    // Parsed, not matched as text: `mise run test` builds this crate with the app, whose gpui turns on serde_json's
    // preserve_order, so the request's key order differs between that build and `cargo test -p ktrlr-daemon`.
    wait_until("claude to get the mode", || {
        std::fs::read_to_string(bin.join("claude.stdin"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .any(|r| r["request"]["subtype"] == "set_permission_mode" && r["request"]["mode"] == "acceptEdits")
    });
    assert_eq!(kind(&conn.call("conversation.mode", json!({"session": id, "mode": "yolo"})).unwrap_err()), "invalid");
    conn.call("conversation.mode", json!({"session": id, "mode": "dontAsk"})).unwrap();
    let refused = conversation_until(&mut conn, &id, |v| v["error"].is_string());
    assert!(refused["error"].as_str().unwrap().contains("dontAsk"), "claude's refusal shows: {refused}");
    assert_eq!(refused["mode"], "acceptEdits", "a refused mode puts the one before back: {refused}");

    // claude moves itself (as leaving plan mode does); the session follows.
    conn.call("conversation.send", json!({"session": id, "text": "go auto"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["mode"] == "auto");

    conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    let terminal = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").expect("the agent terminal is back");
    assert!(terminal.argv.iter().any(|a| a.contains(&format!("--permission-mode auto --allow-dangerously-skip-permissions --resume {conversation}"))), "{:?}", terminal.argv);

    // Back in the terminal the person picked bypass; the next switch takes it from the transcript again.
    std::fs::write(project.join(format!("{conversation}.jsonl")), transcript("bypassPermissions")).unwrap();
    let again = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!(again["mode"], "bypassPermissions", "{again}");
}

#[test]
fn an_attachment_is_stored_on_the_machine_and_claude_gets_its_path_in_the_message() {
    use base64::Engine as _;
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("attach");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_MODELS);
    let view = create(&mut conn, json!({"name": "attach", "path": folder, "agent": claude.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();

    let data = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let shot = conn.call("conversation.attach", json!({"session": id, "name": "my shot.png", "data": data(b"png")})).unwrap();
    let notes = conn.call("conversation.attach", json!({"session": id, "name": "../notes.md", "data": data(b"# notes")})).unwrap();
    let (shot_path, notes_path) = (shot["path"].as_str().unwrap().to_owned(), notes["path"].as_str().unwrap().to_owned());
    assert!(shot_path.starts_with(&h.paths.data_home.join("attachments").to_string_lossy().into_owned()), "{shot_path}");
    assert_eq!((std::fs::read(&shot_path).unwrap(), shot["machine"].as_str()), (b"png".to_vec(), Some("local")));
    assert!(shot_path.ends_with("/my_shot.png") && notes_path.ends_with("/notes.md"), "{shot_path} {notes_path}");

    assert_eq!(kind(&conn.call("conversation.send", json!({"session": id, "text": "look", "attachments": ["/nowhere/x.png"]})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("conversation.send", json!({"session": id, "text": "look", "attachments": ["relative.png"]})).unwrap_err()), "invalid");
    conn.call("conversation.send", json!({"session": id, "text": "look", "attachments": [shot_path, notes_path]})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");

    // Parsed, not matched as text: key order differs between this crate's build and the app's.
    wait_until("claude to get the message", || std::fs::read_to_string(bin.join("claude.stdin")).unwrap_or_default().lines().any(|l| l.contains("look")));
    let stdin = std::fs::read_to_string(bin.join("claude.stdin")).unwrap();
    let sent = stdin.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|r| r["type"] == "user").expect("a user message");
    let content = sent["message"]["content"].as_str().unwrap();
    assert!(content.starts_with("look\n\n") && content.contains(&shot_path) && content.contains(&notes_path), "{content}");

    let shown = conn.call("conversation.show", json!({"session": id})).unwrap();
    let message = shown["items"].as_array().unwrap().iter().find(|i| i["kind"] == "user").expect("the person's message");
    assert_eq!((message["images"][0]["name"].as_str(), message["images"][0]["available"].as_bool()), (Some("my_shot.png"), Some(true)), "the image shows as a thumbnail: {message}");
    assert!(message["text"].as_str().unwrap().contains(&notes_path), "{message}");
}

/// t-mbizd9rv: after a daemon restart the person's attached image showed "Image not available". The next daemon
/// puts their message back from the host's notes, and the image it names must still read.
#[cfg(unix)]
#[test]
fn an_attached_image_still_reads_after_a_daemon_restart() {
    use base64::Engine as _;
    let mut h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("attach-restart");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_MODELS);
    let id = create_id(&mut conn, json!({"name": "attach-restart", "path": folder, "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(b"png");
    let shot = conn.call("conversation.attach", json!({"session": id, "name": "shot.png", "data": data})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "look", "attachments": [shot["path"]]})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let image_of = |view: &Value| view["items"].as_array().unwrap().iter().find(|i| i["kind"] == "user").map(|i| i["images"][0]["id"].as_str().unwrap().to_owned());
    let image = image_of(&conn.call("conversation.show", json!({"session": id})).unwrap()).expect("the person's message");
    assert_eq!(conn.call("conversation.image", json!({"session": id, "image": image})).unwrap()["data"], data);

    h.restart();
    let mut conn = h.conn();
    let shown = conversation_until(&mut conn, &id, |v| image_of(v).is_some());
    assert_eq!(image_of(&shown).as_deref(), Some(image.as_str()), "{shown}");
    let read = conn.call("conversation.image", json!({"session": id, "image": image})).unwrap();
    assert_eq!(read["data"], data, "the restored message's image reads: {read}");
}

/// A `claude` that lists two models with `initialize` and takes `set_model`. A message "hold" starts a turn that does
/// not end. It records its arguments and every line it reads.
const STUB_CLAUDE_MODELS: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub","model":"claude-opus-4-8"}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.stdin"
  id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
  case "$line" in
    *'"subtype":"initialize"'*)
      printf '%s\n' "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$id\",\"response\":{\"models\":[{\"value\":\"opus\",\"resolvedModel\":\"claude-opus-4-8\",\"displayName\":\"Opus 4.8\",\"supportsEffort\":true,\"supportedEffortLevels\":[\"low\",\"medium\",\"high\"]},{\"value\":\"sonnet\",\"resolvedModel\":\"claude-sonnet-5-5\",\"displayName\":\"Sonnet 5.5\",\"supportsEffort\":true,\"supportedEffortLevels\":[\"low\",\"high\"]},{\"value\":\"haiku\",\"displayName\":\"Haiku 4\",\"supportsEffort\":false},{\"value\":\"older\",\"displayName\":\"Older\",\"overflow\":true}]}}}" ;;
    *'"subtype":"set_model"'*)
      printf '%s\n' "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$id\",\"response\":{}}}" ;;
    *hold*) ;;
    *'"type":"user"'*)
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"ok"}' ;;
  esac
done
"#;

#[test]
fn the_model_and_effort_survive_switches_both_ways_and_the_conversation_changes_them() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("models");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_MODELS);
    let agent = format!("{} --model haiku --effort low", claude.to_string_lossy());
    let view = create(&mut conn, json!({"name": "models", "path": folder, "agent": agent})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();

    // In its terminal the person ran /model; claude wrote the model it answered with into its transcript.
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    let conversation = held_conversation(&mut conn, &id);
    let transcript =
        [json!({"type": "user", "message": {"role": "user", "content": "hi"}}), json!({"type": "assistant", "message": {"model": "claude-opus-4-8", "content": []}})].map(|r| r.to_string()).join("\n");
    std::fs::write(project.join(format!("{conversation}.jsonl")), transcript).unwrap();

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!((switched["model"].as_str(), switched["effort"].as_str()), (Some("claude-opus-4-8"), Some("low")), "the transcript's model, the command's effort: {switched}");
    // The view starts claude without a turn, so the composer can offer its models before the first message.
    let listed = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["models"].is_array());
    assert!(listed["turn_started_at"].is_null() && listed["activity"].is_null(), "a process with no turn is idle: {listed}");

    conn.call("conversation.send", json!({"session": id, "text": "hi"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["turn_started_at"].is_null());
    let values: Vec<&str> = listed["models"].as_array().unwrap().iter().map(|m| m["value"].as_str().unwrap()).collect();
    assert_eq!(values, ["opus", "sonnet", "haiku"], "the overflow model stays out: {listed}");
    assert_eq!(listed["models"][1]["efforts"], json!(["low", "high"]));
    let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
    assert!(args.contains("--model claude-opus-4-8 --effort low"), "the props replace the command's flags: {args}");
    assert!(!args.contains("--model haiku"), "{args}");
    assert!(std::fs::read_to_string(bin.join("claude.stdin")).unwrap().contains(r#""subtype":"initialize""#));

    let changed = conn.call("conversation.model", json!({"session": id, "model": "sonnet"})).unwrap();
    assert_eq!(changed["model"], "sonnet");
    wait_until("claude to get the model", || std::fs::read_to_string(bin.join("claude.stdin")).unwrap_or_default().contains(r#""subtype":"set_model""#));
    let stdin = std::fs::read_to_string(bin.join("claude.stdin")).unwrap();
    assert!(stdin.lines().any(|l| l.contains(r#""subtype":"set_model""#) && l.contains(r#""model":"sonnet""#)), "{stdin}");
    assert_eq!(std::fs::read_to_string(bin.join("claude.args")).unwrap().lines().count(), 1, "a model change keeps the process");
    for bad in [json!({"model": "gpt"}), json!({"model": "haiku", "effort": "high"}), json!({"effort": "max"}), json!({})] {
        let mut params = bad;
        params["session"] = json!(id);
        assert_eq!(kind(&conn.call("conversation.model", params).unwrap_err()), "invalid");
    }

    // claude takes an effort only at launch: the idle process stops and the next message starts one with the flag.
    let effort = conn.call("conversation.model", json!({"session": id, "effort": "high"})).unwrap();
    assert_eq!((effort["effort"].as_str(), effort["status"].as_str()), (Some("high"), Some("stopped")), "{effort}");
    conn.call("conversation.send", json!({"session": id, "text": "again"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let launches = std::fs::read_to_string(bin.join("claude.args")).unwrap();
    assert!(launches.lines().nth(1).is_some_and(|l| l.contains("--model sonnet --effort high")), "{launches}");
    assert_eq!(conn.call("conversation.show", json!({"session": id})).unwrap()["models"].as_array().unwrap().len(), 3, "the list survives the restart");

    conn.call("conversation.send", json!({"session": id, "text": "hold"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "working");
    assert_eq!(kind(&conn.call("conversation.model", json!({"session": id, "effort": "low"})).unwrap_err()), "conflict");
    conn.call("conversation.model", json!({"session": id, "model": "opus"})).unwrap();

    conn.call("conversation.switch", json!({"session": id, "view": "terminal", "force": true})).unwrap();
    let terminal = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").expect("the agent terminal is back");
    assert!(terminal.argv.iter().any(|a| a.contains("--model opus --effort high") && a.contains(&format!("--resume {conversation}"))), "{:?}", terminal.argv);
}

/// A `claude` that streams one answer as a quick burst of deltas, then is quiet for a while before the turn ends.
const STUB_CLAUDE_BURST: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' '{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}'
      printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
      for part in a b c d; do
        printf '%s\n' "{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"$part\"}}}"
      done
      sleep 2
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"abcd"}' ;;
  esac
done
"#;

#[test]
fn the_last_deltas_of_a_burst_go_out_without_waiting_for_the_next_record() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("burst");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE_BURST);
    let view = create(&mut conn, json!({"name": "burst", "path": folder, "agent": claude.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "go"})).unwrap();
    let whole = sub.event_matching(|kind, data| kind == "conversation.item" && data["item"]["text"] == "abcd");
    assert_eq!(whole["item"]["streaming"], true, "the whole burst went out while the answer still streams: {whole}");
    let settled = sub.event_matching(|kind, data| kind == "conversation.item" && data["item"]["kind"] == "assistant" && data["item"]["streaming"].is_null());
    assert_eq!(settled["item"]["text"], "abcd", "the turn's end settles the answer for clients too: {settled}");
}

/// codex's app server as far as the conversation view uses it. Our request ids are 1 (initialize), 2 (the thread) and 3
/// (the first turn); its approval request is 0. `thread/resume` answers the whole thread, as a codex that ignores
/// `excludeTurns` does. `thread/turns/list` answers two pages; once `$0.old` exists it is unknown, as in a codex from
/// before paged history, and a read falls back to `thread/read`.
const STUB_CODEX: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
    *'"method":"thread/start"'*) printf '%s\n' '{"id":2,"result":{"thread":{"id":"th-1","turns":[]}}}' ;;
    *'"method":"thread/resume"'*) printf '%s\n' '{"id":2,"result":{"thread":{"id":"th-1","turns":[{"id":"tu-1","items":[{"type":"userMessage","id":"u-1","content":[{"type":"text","text":"make a file"}]},{"type":"agentMessage","id":"m-1","text":"done"}]}]}}}' ;;
    *'"method":"thread/turns/list"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      if [ -e "$0.old" ]; then printf '{"id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"
      else case "$line" in
        *'"cursor":"c2"'*) printf '{"id":%s,"result":{"data":[{"id":"tu-0b","items":[{"type":"agentMessage","id":"m-0","text":"an earlier answer"}]}],"nextCursor":null}}\n' "$id" ;;
        *) printf '{"id":%s,"result":{"data":[{"id":"tu-0a","items":[{"type":"userMessage","id":"u-0","content":[{"type":"text","text":"an earlier question"}]},{"type":"commandExecution","id":"x-0","command":"ls","commandActions":[],"aggregatedOutput":"a.txt","exitCode":0,"status":"completed"}]}],"nextCursor":"c2"}}\n' "$id" ;;
      esac; fi ;;
    *'"method":"thread/read"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{"id":%s,"result":{"thread":{"id":"th-1","turns":[{"id":"tu-0","items":[{"type":"userMessage","id":"u-0","content":[{"type":"text","text":"an old question"}]},{"type":"agentMessage","id":"m-0","text":"an old answer"}]}]}}}\n' "$id" ;;
    *'"method":"turn/start"'*)
      printf '%s\n' '{"id":3,"result":{"turn":{"id":"tu-1"}}}'
      printf '%s\n' '{"method":"item/started","params":{"item":{"type":"userMessage","id":"u-1","content":[{"type":"text","text":"make a file"}]}}}'
      printf '%s\n' '{"method":"item/started","params":{"item":{"type":"commandExecution","id":"x-1","command":"touch a","commandActions":[],"status":"inProgress"}}}'
      printf '%s\n' '{"method":"item/commandExecution/requestApproval","id":0,"params":{"itemId":"x-1","command":"touch a"}}' ;;
    *'"decision":"accept"'*)
      printf '%s\n' '{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"x-1","command":"touch a","commandActions":[],"aggregatedOutput":"","exitCode":0,"status":"completed"}}}'
      printf '%s\n' '{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m-1","text":"done","completedAtMs":1}}}'
      printf '%s\n' '{"method":"turn/completed","params":{"turn":{"id":"tu-1","status":"completed"}}}' ;;
  esac
done
"#;

#[test]
fn session_read_shows_a_codex_threads_history_before_the_view_opens_it() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("codexread");
    let bin = h.dir.path().join("bin");
    let codex = executable(&bin.join("codex"), STUB_CODEX);
    let view = create(&mut conn, json!({"name": "cxr", "path": folder, "agent": codex.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "0", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let day = h.paths.data_home.join("codex/sessions/2026/12/07");
    std::fs::create_dir_all(&day).unwrap();
    std::fs::write(day.join("rollout-2026-12-07T00-00-00-th-1.jsonl"), format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"th-1\",\"cwd\":\"{folder}\"}}}}\n")).unwrap();

    // A new daemon holds nothing of the conversation. The session is stopped: an active one's agent starts with the
    // daemon (t-hc9oqqbd).
    conn.call("session.stop", json!({"session": id})).unwrap();
    h.restart();
    let mut conn = h.conn();
    let started = || std::fs::read_to_string(bin.join("codex.args")).unwrap().lines().count();
    let before = started();
    let read = conn.call("session.read", json!({"session": id})).unwrap();
    assert_eq!(read["text"], "> an earlier question\n\n* Running ls\n  a.txt\n\nan earlier answer\n\n[stopped]", "codex's own thread/read answer: {read}");
    assert_eq!(read["complete"], true, "{read}");
    assert_eq!(started(), before + 1, "one short-lived app server answered the read");
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["status"], Value::Null, "the session's agent did not start");
    conn.call("session.read", json!({"session": id})).unwrap();
    assert_eq!(started(), before + 1, "the history is read once");

    // A codex from before paged history has no thread/turns/list: the read takes the whole thread from thread/read.
    std::fs::write(bin.join("codex.old"), "").unwrap();
    h.restart();
    let mut conn = h.conn();
    let read = conn.call("session.read", json!({"session": id})).unwrap();
    assert_eq!(read["text"], "> an old question\n\nan old answer\n\n[stopped]", "{read}");
    assert_eq!(read["complete"], true, "{read}");
}

#[test]
fn a_codex_session_takes_its_thread_from_the_app_server_and_both_views_keep_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("codexconv");
    let bin = h.dir.path().join("bin");
    let codex = executable(&bin.join("codex"), STUB_CODEX);
    let agent = format!("{} --ask-for-approval on-request", codex.to_string_lossy());
    let view = create(&mut conn, json!({"name": "cx", "path": folder, "agent": agent})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!((switched["agent"].as_str(), switched["status"].as_str()), (Some("codex"), Some("stopped")), "no thread yet: nothing to load");

    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    let asking = conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    let tool = asking["items"].as_array().unwrap().iter().find(|i| i["kind"] == "tool").unwrap().clone();
    assert_eq!((tool["tool"]["name"].as_str(), tool["tool"]["input"]["command"].as_str(), tool["tool"]["request"].as_str()), (Some("Shell"), Some("touch a"), Some("0")));
    assert_eq!(asking["agent_session_id"], "th-1", "the thread codex picked is the session's conversation");

    conn.call("conversation.answer", json!({"session": id, "request": "0", "allow": true})).unwrap();
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let items: Vec<(String, String)> = done["items"].as_array().unwrap().iter().map(|i| (i["kind"].as_str().unwrap().to_owned(), i["text"].as_str().unwrap_or_default().to_owned())).collect();
    assert_eq!(items, [("user".into(), "make a file".into()), ("tool".into(), String::new()), ("assistant".into(), "done".into())], "the live user message is not doubled");
    let args = std::fs::read_to_string(bin.join("codex.args")).unwrap();
    assert!(args.contains("--ask-for-approval on-request app-server"), "{args}");

    let day = h.paths.data_home.join("codex/sessions/2026/12/07");
    std::fs::create_dir_all(&day).unwrap();
    std::fs::write(day.join("rollout-2026-12-07T00-00-00-th-1.jsonl"), format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"th-1\",\"cwd\":\"{folder}\"}}}}\n")).unwrap();
    conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    let terminal = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").expect("the agent terminal is back");
    assert!(terminal.argv.iter().any(|a| a.contains("--ask-for-approval on-request resume th-1")), "{:?}", terminal.argv);

    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let again = conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let kinds: Vec<&str> = again["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "assistant"], "moving back loads the thread's history from codex");

    // codex takes a preset when its thread opens: an idle process stops, and the terminal starts in the preset.
    let preset = conn.call("conversation.mode", json!({"session": id, "mode": "full-access"})).unwrap();
    assert_eq!((preset["mode"].as_str(), preset["status"].as_str()), (Some("full-access"), Some("stopped")), "{preset}");
    assert_eq!(preset["modes"], json!(["read-only", "auto", "full-access"]));
    conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    let terminal = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").expect("the agent terminal is back");
    assert!(terminal.argv.iter().any(|a| a.contains("--ask-for-approval never --sandbox danger-full-access resume th-1")), "{:?}", terminal.argv);
}

/// A `pi --mode rpc` that answers each prompt with one bash call and a reply, the records pi 1.7.0 writes, trimmed. It
/// asks an editor dialog first, which hangs unless the daemon cancels it (pi's select, confirm and input dialogs ask the person). It records its arguments.
const STUB_PI: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{"type":"extension_ui_request","id":"s1","method":"setStatus","statusKey":"shells"}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"prompt"'*)
      printf '%s\n' '{"type":"extension_ui_request","id":"d1","method":"editor","title":"Trust?"}'
      IFS= read -r answer
      case "$answer" in *'"id":"d1"'*) ;; *) exit 3 ;; esac
      case "$answer" in *'"cancelled":true'*) ;; *) exit 3 ;; esac
      printf '%s\n' '{"id":"x","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}'
      printf '%s\n' '{"type":"agent_start"}'
      printf '%s\n' '{"type":"message_start","message":{"role":"user","content":"echoed","timestamp":10}}'
      printf '%s\n' '{"type":"message_end","message":{"role":"user","content":"echoed","timestamp":10}}'
      printf '%s\n' '{"type":"message_start","message":{"role":"assistant","content":[],"stopReason":"pending","timestamp":11}}'
      printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"call_1","toolName":"bash"}}'
      printf '%s\n' '{"type":"message_end","message":{"role":"assistant","content":[{"type":"toolCall","id":"call_1","name":"bash","arguments":{"command":"ls"}}],"stopReason":"toolUse","timestamp":11}}'
      printf '%s\n' '{"type":"tool_execution_start","toolCallId":"call_1","toolName":"bash","args":{"command":"ls"}}'
      printf '%s\n' '{"type":"tool_execution_end","toolCallId":"call_1","toolName":"bash","result":{"content":[{"type":"text","text":"a.txt"}]},"isError":false}'
      printf '%s\n' '{"type":"message_start","message":{"role":"assistant","content":[],"stopReason":"pending","timestamp":12}}'
      printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"one "}}'
      printf '%s\n' '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"one file"}],"stopReason":"stop","timestamp":12}}'
      printf '%s\n' '{"type":"agent_settled","aborted":false}' ;;
  esac
done
"#;

/// A `pi --mode rpc` whose run n streams "first n", waits for the file `$0.go<n>`, then streams "second n" and
/// settles. It echoes each prompt as pi does, and records its arguments.
#[cfg(unix)]
const PAUSING_PI: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
n=0
while IFS= read -r line; do
  case "$line" in
    *'"type":"prompt"'*)
      n=$((n + 1))
      printf '{"id":"x","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}\n'
      printf '{"type":"agent_start"}\n'
      printf '{"type":"message_end","message":{"role":"user","content":"echoed","timestamp":%s0}}\n' "$n"
      printf '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"first %s"}],"stopReason":"stop","timestamp":%s1}}\n' "$n" "$n"
      while [ ! -e "$0.go$n" ]; do sleep 0.05; done
      printf '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"second %s"}],"stopReason":"stop","timestamp":%s2}}\n' "$n" "$n"
      printf '{"type":"agent_settled","aborted":false}\n' ;;
  esac
done
"#;

/// t-1ciyy7ic: a pi Conversation View agent outlives a daemon restart as claude's does. The next daemon takes it over
/// mid-run, reads pi's session file only up to where the process started (pi wrote the first run there since), and the
/// run finishes in the view with every item once.
#[cfg(unix)]
#[test]
fn a_pi_conversation_agent_survives_a_daemon_restart_mid_run_and_shows_each_item_once() {
    let mut h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("pi-survive");
    let pi = executable(&h.dir.path().join("bin/pi"), PAUSING_PI);
    let go = |n: u32| std::fs::write(format!("{}.go{n}", pi.display()), "").unwrap();
    let view = create(&mut conn, json!({"name": "pi-survive", "path": folder, "agent": pi.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    let conv = held_conversation(&mut conn, &id);
    let sessions = h.paths.data_home.join("pi/sessions").join(format!("--{}--", folder.trim_start_matches('/').replace('/', "-")));
    std::fs::create_dir_all(&sessions).unwrap();
    let file = sessions.join(format!("2026-12-12T07-00-00-000Z_{conv}.jsonl"));
    let entry = |id: &str, parent: Option<&str>, message: Value| format!("{}\n", json!({"type":"message","id":id,"parentId":parent,"message":message}));
    let mut history = format!("{}\n", json!({"type":"session","version":3,"id":conv,"cwd":folder}));
    history += &entry("a", None, json!({"role":"user","content":"earlier","timestamp":1}));
    history += &entry("b", Some("a"), json!({"role":"assistant","content":[{"type":"text","text":"earlier answer"}],"timestamp":2}));
    std::fs::write(&file, &history).unwrap();

    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    go(1);
    conn.call("conversation.send", json!({"session": id, "text": "one"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && texts(v).contains(&"assistant: second 1".to_owned()));
    // pi saves each run in its session file, so the file now holds what the process said too.
    let mut saved = history.clone();
    saved += &entry("c", Some("b"), json!({"role":"user","content":"one","timestamp":10}));
    saved += &entry("d", Some("c"), json!({"role":"assistant","content":[{"type":"text","text":"first 1"}],"timestamp":11}));
    saved += &entry("e", Some("d"), json!({"role":"assistant","content":[{"type":"text","text":"second 1"}],"timestamp":12}));
    std::fs::write(&file, &saved).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "two"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "working" && texts(v).contains(&"assistant: first 2".to_owned()));

    h.restart();
    let mut conn = h.conn();
    let resumed = conversation_until(&mut conn, &id, |v| texts(v).contains(&"assistant: first 2".to_owned()));
    assert_eq!(resumed["status"], "working", "the run in flight still goes: {resumed}");
    go(2);
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && texts(v).contains(&"assistant: second 2".to_owned()));
    let want = ["user: earlier", "assistant: earlier answer", "user: one", "assistant: first 1", "assistant: second 1", "user: two", "assistant: first 2", "assistant: second 2"];
    assert_eq!(texts(&done), want, "every item once: {done}");
    let started = std::fs::read_to_string(format!("{}.args", pi.display())).unwrap();
    assert_eq!(started.lines().count(), 1, "one pi process across the restart: {started}");

    go(3);
    conn.call("conversation.send", json!({"session": id, "text": "three"})).unwrap();
    let after = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && texts(v).contains(&"assistant: second 3".to_owned()));
    assert_eq!(texts(&after).len(), want.len() + 3, "the taken-over pi takes new messages: {after}");
    conn.call("session.stop", json!({"session": id})).unwrap();
    wait_until("the pi host to end", || conversation_hosts(&h, bare(&id)).is_empty());
}

#[test]
fn a_pi_session_takes_its_history_from_pis_session_file_runs_in_rpc_mode_and_moves_back_to_its_terminal() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("pi-conv");
    let bin = h.dir.path().join("bin");
    let pi = executable(&bin.join("pi"), STUB_PI);
    let view = create(&mut conn, json!({"name": "pi-conv", "path": folder, "agent": pi.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    let conv = held_conversation(&mut conn, &id);

    // pi ran in the terminal and saved its session under the folder's name: <path with / as ->, between -- and --.
    let sessions = h.paths.data_home.join("pi/sessions").join(format!("--{}--", folder.trim_start_matches('/').replace('/', "-")));
    std::fs::create_dir_all(&sessions).unwrap();
    let history = [
        json!({"type":"session","version":3,"id":conv,"cwd":folder}),
        json!({"type":"message","id":"a","parentId":null,"message":{"role":"user","content":"earlier question","timestamp":1}}),
        json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":[{"type":"text","text":"earlier answer"}],"timestamp":2}}),
    ];
    std::fs::write(sessions.join(format!("2026-12-07T07-00-00-000Z_{conv}.jsonl")), history.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!((switched["view"].as_str(), switched["agent"].as_str(), switched["agent_session_id"].as_str()), (Some("conversation"), Some("pi"), Some(conv.as_str())), "{switched}");
    let texts: Vec<&str> = switched["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["earlier question", "earlier answer"], "the history comes from pi's session file");
    assert!(h.fake.terminals().iter().all(|t| t.labels["ktrlr.role"] != "agent"), "the agent terminal closed");

    let error = conn.call("conversation.answer", json!({"session": id, "request": "r1", "allow": true})).unwrap_err();
    assert_eq!(kind(&error), "not_found", "pi never asks, so there is nothing to answer");

    conn.call("conversation.send", json!({"session": id, "text": "list files"})).unwrap();
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle" || v["status"] == "stopped" && v["error"].is_string());
    assert_eq!((done["status"].as_str(), done["error"].as_str()), (Some("idle"), None), "{done}");
    let items: Vec<(&str, &str)> = done["items"].as_array().unwrap().iter().map(|i| (i["kind"].as_str().unwrap(), i["text"].as_str().unwrap_or_default())).collect();
    assert_eq!(
        items,
        [("user", "earlier question"), ("assistant", "earlier answer"), ("user", "list files"), ("tool", ""), ("assistant", "one file")],
        "pi's echo of the prompt adds no second message"
    );
    let tool = &done["items"][3]["tool"];
    assert_eq!((tool["name"].as_str(), tool["status"].as_str(), tool["output"].as_str()), (Some("bash"), Some("done"), Some("a.txt")));
    let args = std::fs::read_to_string(bin.join("pi.args")).unwrap();
    assert!(args.contains(&format!("--session-id {conv} --mode rpc")), "{args}");

    let back = conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    assert_eq!((back["view"].as_str(), back["status"].as_str()), (Some("terminal"), Some("stopped")));
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").expect("the agent terminal is back");
    assert!(agent.argv.iter().any(|a| a.contains(&format!("pi --session-id {conv}"))), "{:?}", agent.argv);
}

/// A short claude conversation, in the records claude writes, with content made up for the test: one question, a Write
/// call with its result, and the answer.
fn claude_conversation(session: &str, cwd: &str) -> String {
    let records = [
        json!({"parentUuid":null,"isSidechain":false,"type":"user","uuid":"u-1","timestamp":"2026-12-09T10:00:00.000Z","cwd":cwd,"sessionId":session,"message":{"role":"user","content":"write the codeword KIWI-3 to notes.txt"}}),
        json!({"parentUuid":"u-1","isSidechain":false,"type":"assistant","uuid":"u-2","timestamp":"2026-12-09T10:00:01.000Z","cwd":cwd,"sessionId":session,"message":{"id":"m-1","role":"assistant","content":[{"type":"tool_use","id":"toolu_w1","name":"Write","input":{"file_path":format!("{cwd}/notes.txt"),"content":"KIWI-3"}}]}}),
        json!({"parentUuid":"u-2","isSidechain":false,"type":"user","uuid":"u-3","timestamp":"2026-12-09T10:00:02.000Z","cwd":cwd,"sessionId":session,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_w1","content":"File created"}]}}),
        json!({"parentUuid":"u-3","isSidechain":false,"type":"assistant","uuid":"u-4","timestamp":"2026-12-09T10:00:03.000Z","cwd":cwd,"sessionId":session,"message":{"id":"m-2","role":"assistant","content":[{"type":"text","text":"Wrote it."}]}}),
    ];
    records.iter().map(|r| format!("{r}\n")).collect()
}

/// Where the harness's claude keeps conversations for `folder`.
fn claude_project(h: &Harness, folder: &str) -> PathBuf {
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    project
}

/// The pi session files of the harness whose name ends in `_<id>.jsonl`.
fn pi_session_file(h: &Harness, id: &str) -> Option<PathBuf> {
    let root = h.paths.data_home.join("pi/sessions");
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .flat_map(|dir| std::fs::read_dir(dir.path()).into_iter().flatten().flatten())
        .map(|e| e.path())
        .find(|p| p.to_string_lossy().ends_with(&format!("_{id}.jsonl")))
}

/// The text of `file` once a stub agent has written it: the stub records its arguments when it starts.
fn args_until(file: &Path, mut pick: impl FnMut(&str) -> bool) -> String {
    test_support::wait_for_some(&format!("{} matches", file.display()), || {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        pick(&text).then_some(text)
    })
}

#[test]
fn session_switch_moves_a_conversation_view_session_from_claude_to_pi_and_back_and_keeps_the_old_transcripts() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("swap");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let pi = executable(&bin.join("pi"), STUB_PI);
    let id = create_id(&mut conn, json!({"name": "swap", "path": folder, "agent": claude.to_string_lossy()}));
    let started = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let claude_id = started["agent_session_id"].as_str().unwrap().to_owned();
    let claude_file = claude_project(&h, &folder).join(format!("{claude_id}.jsonl"));
    std::fs::write(&claude_file, claude_conversation(&claude_id, &folder)).unwrap();
    let before = std::fs::read(&claude_file).unwrap();
    // Under load the stub's shell can still be starting when the switch stops it, and then it never logs its args.
    args_until(&bin.join("claude.args"), |a| a.contains(&format!("--session-id {claude_id}")));

    let switched = conn.call("session.switch", json!({"session": id, "to": pi.to_string_lossy()})).unwrap();
    let pi_id = held_in(&switched).as_str().unwrap().to_owned();
    assert_ne!(pi_id, claude_id, "the target gets a conversation id of its own");
    assert_eq!(first_agent(&switched)["driver"], "pi", "the session names the new agent: {switched}");
    assert_eq!(first_agent(&switched)["view"], "conversation", "it stays in the view it was in");
    let written = pi_session_file(&h, &pi_id).expect("pi's session file exists");
    let text = std::fs::read_to_string(&written).unwrap();
    assert!(text.contains("KIWI-3") && text.contains("\"toolName\":\"write\"") && text.contains("Wrote it."), "{text}");
    assert_eq!(std::fs::read(&claude_file).unwrap(), before, "the old transcript is untouched");

    let args = args_until(&bin.join("pi.args"), |a| a.contains(&format!("--session-id {pi_id} --mode rpc")));
    assert!(!args.contains(&claude_id), "pi resumes its own conversation, not claude's: {args}");
    let view = conversation_until(&mut conn, &id, |v| v["agent"] == "pi" && v["items"].as_array().is_some_and(|items| items.len() == 3));
    let seen: Vec<(&str, &str)> = view["items"].as_array().unwrap().iter().map(|i| (i["kind"].as_str().unwrap(), i["tool"]["name"].as_str().or(i["text"].as_str()).unwrap())).collect();
    assert_eq!(seen, [("user", "write the codeword KIWI-3 to notes.txt"), ("tool", "write"), ("assistant", "Wrote it.")]);

    let back = conn.call("session.switch", json!({"session": id, "to": claude.to_string_lossy()})).unwrap();
    let again = held_in(&back).as_str().unwrap().to_owned();
    assert!(again != pi_id && again != claude_id, "{back}");
    assert_eq!(first_agent(&back)["driver"], "claude");
    let args = args_until(&bin.join("claude.args"), |a| a.contains(&format!("--resume {again}")));
    assert!(args.contains(&format!("--session-id {claude_id}")), "the first start made its own conversation: {args}");
    let seen = conversation_until(&mut conn, &id, |v| v["agent"] == "claude" && v["items"].as_array().is_some_and(|items| items.len() == 3));
    assert_eq!(seen["items"][1]["tool"]["name"], "Write", "the call comes back under claude's own name: {seen}");
    assert_eq!(std::fs::read(&claude_file).unwrap(), before, "the first claude transcript is still untouched");
    assert_eq!(std::fs::read_to_string(&written).unwrap(), text, "so is pi's");
}

#[test]
fn session_switch_moves_a_terminal_view_session_to_pi_and_starts_pi_resumed_on_the_written_session() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("swap-terminal");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let pi = executable(&bin.join("pi"), STUB_PI);
    let id = create_id(&mut conn, json!({"name": "swap-terminal", "path": folder, "agent": claude.to_string_lossy()}));
    let claude_id = held_conversation(&mut conn, &id);
    let claude_id = claude_id.as_str();
    let claude_file = claude_project(&h, &folder).join(format!("{claude_id}.jsonl"));
    std::fs::write(&claude_file, claude_conversation(claude_id, &folder)).unwrap();
    assert!(h.fake.terminals().iter().any(|t| t.labels["ktrlr.terminal"] == "claude"), "claude runs in a terminal");

    let switched = conn.call("session.switch", json!({"session": id, "to": pi.to_string_lossy()})).unwrap();
    let pi_id = held_in(&switched).as_str().unwrap().to_owned();
    assert!(pi_session_file(&h, &pi_id).is_some());
    let agents: Vec<Terminal> = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.role"] == "agent").collect();
    assert_eq!(agents.len(), 1, "the old agent's terminal is gone: {agents:?}");
    assert_eq!(agents[0].labels["ktrlr.terminal"], "pi");
    assert!(agents[0].argv.iter().any(|a| a.contains(&format!("pi --session-id {pi_id}"))), "{:?}", agents[0].argv);
    assert_eq!(first_agent(&switched)["view"], "terminal", "it stays in its terminal");
    assert_eq!(held_in(&conn.call("session.show", json!({"session": id})).unwrap()), pi_id.as_str());
}

/// A claude terminal session in a checkout the daemon made, with a conversation on disk. Answers its id and its folder.
fn claude_terminal_in_own_checkout(h: &Harness, conn: &mut Conn, name: &str) -> (String, PathBuf) {
    let remote = origin(h);
    let made = create(conn, json!({"name": name, "remote": remote, "agent": "claude"})).unwrap();
    let (id, folder) = (made["id"].as_str().unwrap().to_owned(), made["path"].as_str().unwrap().to_owned());
    let claude_id = held_conversation(conn, &id);
    std::fs::write(claude_project(h, &folder).join(format!("{claude_id}.jsonl")), claude_conversation(&claude_id, &folder)).unwrap();
    (id, PathBuf::from(folder))
}

/// t-rh1vifuu: the switch ended the old terminal before it started the new one, so the watcher saw a session with no
/// terminal and stopped it, and the new agent waited on a trust question with its handoff lost.
#[test]
fn a_terminal_switch_trusts_the_checkout_and_never_leaves_the_session_without_a_terminal() {
    let h = Harness::start();
    let mut conn = h.conn();
    let (id, folder) = claude_terminal_in_own_checkout(&h, &mut conn, "swap-trust");
    let resolved = std::fs::canonicalize(&folder).unwrap().to_string_lossy().into_owned();
    let read = |file: PathBuf| -> Value { serde_json::from_str(&std::fs::read_to_string(file).unwrap_or_else(|_| "{}".into())).unwrap() };

    conn.call("session.switch", json!({"session": id, "to": "pi"})).unwrap();
    assert_eq!(read(h.paths.data_home.join("pi/trust.json"))[&resolved], true, "pi never ran in the checkout");

    let config = h.paths.data_home.join("claude/.claude.json");
    std::fs::remove_file(&config).unwrap();
    let back = conn.call("session.switch", json!({"session": id, "to": "claude"})).unwrap();
    assert_eq!(read(config)["projects"][&resolved]["hasTrustDialogAccepted"], true, "claude is trusted before it starts");
    assert!(first_agent(&back)["conversation"].is_string() && back["state"] == "active", "{back}");
    assert_eq!(h.fake.core.lock().unwrap().emptied, Vec::<String>::new(), "the new terminal runs before the old one ends");
    assert_eq!(chat_terminals(&h).len(), 1, "and the old one is gone");
}

/// t-pdzt8a2f: pi's `/new` in its terminal goes unreported, so the switch handed over the conversation pi started on, two days old.
#[test]
fn a_switch_refuses_a_conversation_its_agent_moved_on_from_until_the_agents_own_is_named() {
    let h = Harness::start();
    let mut conn = h.conn();
    let (id, folder) = claude_terminal_in_own_checkout(&h, &mut conn, "swap-moved");
    let first = held_in(&conn.call("session.switch", json!({"session": id, "to": "pi"})).unwrap()).as_str().unwrap().to_owned();
    let first_file = pi_session_file(&h, &first).unwrap();
    let text = std::fs::read_to_string(&first_file).unwrap();
    let write_later = |conversation: &str, secs: u64| {
        let file = first_file.with_file_name(format!("2026-12-16T05-28-01-300Z_{conversation}.jsonl"));
        std::fs::write(&file, text.replace(&first, conversation).replace("KIWI-3", "MANGO-4")).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(secs)).unwrap();
    };

    // Another session's pi in the same folder is no sign that this one moved.
    let beside = create_id(&mut conn, json!({"name": "beside", "path": folder, "agent": "pi"}));
    write_later(&held_conversation(&mut conn, &beside), 60);
    write_later("p-new", 30);
    let before = chat_terminals(&h);
    let refused = conn.call("session.switch", json!({"session": id, "to": "claude"})).unwrap_err();
    assert_eq!(kind(&refused), "conflict", "{refused}");
    assert!(message(&refused).contains(&first) && message(&refused).contains("p-new"), "it names both conversations: {refused}");
    assert!(refused["data"]["hint"].as_str().unwrap().contains("ktrl conversation adopt p-new --terminal"), "{refused}");
    assert_eq!(chat_terminals(&h), before, "nothing changed");

    let pi = before.iter().find(|t| t.labels["ktrlr.session"] == bare(&id)).unwrap().address.clone();
    conn_as_agent(&h, &id, None, Some("pi")).call("conversation.adopt", json!({"id": "p-new", "terminal": pi})).unwrap();
    let switched = conn.call("session.switch", json!({"session": id, "to": "claude"})).unwrap();
    let carried = std::fs::read_to_string(claude_project(&h, &std::fs::canonicalize(&folder).unwrap().to_string_lossy()).join(format!("{}.jsonl", held_in(&switched).as_str().unwrap()))).unwrap();
    assert!(carried.contains("MANGO-4") && !carried.contains("KIWI-3"), "claude gets the conversation pi runs: {carried}");
}

#[test]
fn a_switch_whose_new_agent_does_not_start_leaves_the_old_agent_running() {
    let h = Harness::start();
    let mut conn = h.conn();
    let (id, _) = claude_terminal_in_own_checkout(&h, &mut conn, "swap-fails");
    let before = chat_terminals(&h);
    h.fake.core.lock().unwrap().refuse_run = Some("pi".into());

    let failed = conn.call("session.switch", json!({"session": id, "to": "pi"})).unwrap_err();
    assert!(message(&failed).contains("core cannot start the terminal"), "{failed}");
    assert_eq!(chat_terminals(&h), before, "claude's terminal was never ended");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal")]);
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["state"], "active");
}

#[test]
fn starting_a_session_replaces_an_agent_terminal_that_outlived_its_stop() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "leftover", "path": h.folder("leftover"), "agent": "claude"}));
    let mut left = live_agents(&h, "claude").pop().unwrap();
    conn.call("session.stop", json!({"session": id})).unwrap();
    left.address = "left".into();
    h.fake.core.lock().unwrap().terminals.insert("left".into(), left);

    conn.call("session.start", json!({"session": id})).unwrap();
    let agents = live_agents(&h, "claude");
    assert_eq!(agents.len(), 1, "one terminal for one agent: {agents:?}");
    assert_ne!(agents[0].address, "left", "the one with a token that works");
}

#[test]
fn session_switch_refuses_what_it_cannot_carry_and_changes_nothing() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("swap-refused");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let pi = executable(&bin.join("pi"), STUB_PI);
    let id = create_id(&mut conn, json!({"name": "swap-refused", "path": folder, "agent": claude.to_string_lossy()}));
    let claude_to = |to: &str, how: Value| conn_call(&mut h.conn(), &id, to, how);

    let handoff = claude_to(&pi.to_string_lossy(), json!("handoff")).unwrap_err();
    assert_eq!(kind(&handoff), "conflict", "a handoff has nothing to carry before the session holds a conversation: {handoff}");
    assert_eq!(kind(&claude_to("codex", Value::Null).unwrap_err()), "conflict", "codex has a writer, and the session has no conversation yet");
    assert_eq!(kind(&claude_to("gemini", Value::Null).unwrap_err()), "conflict", "an ACP agent takes a handoff by default, and there is no conversation yet");
    let acp_transcript = claude_to("gemini", json!("transcript")).unwrap_err();
    assert_eq!((kind(&acp_transcript), message(&acp_transcript).contains("no transcript writer")), ("invalid", true), "an ACP agent has no transcript to write: {acp_transcript}");
    assert_eq!(kind(&claude_to("nothing-like-an-agent", Value::Null).unwrap_err()), "invalid");
    assert_eq!(kind(&claude_to(&claude.to_string_lossy(), Value::Null).unwrap_err()), "invalid", "it runs claude already");
    let empty = claude_to(&pi.to_string_lossy(), Value::Null).unwrap_err();
    assert_eq!(kind(&empty), "conflict", "no conversation yet: {empty}");

    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(first_agent(&shown)["driver"], "claude");
    assert!(h.fake.terminals().iter().any(|t| t.labels["ktrlr.terminal"] == "claude"), "claude still runs");
    assert!(!h.paths.data_home.join("pi/sessions").exists(), "no pi file was written");

    let unknown = conn.call("session.switch", json!({"session": "no-such-session", "to": "pi"})).unwrap_err();
    assert_eq!(kind(&unknown), "not_found");
}

/// A codex app server that opens whatever thread it is asked to resume, with no turns of its own, and records every
/// request it gets. A thread it does not know starts as `th-new`.
const STUB_CODEX_RESUME: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.requests"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
    *'"method":"thread/resume"'*)
      thread=$(printf '%s' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      printf '{"id":%s,"result":{"thread":{"id":"%s","turns":[]}}}\n' "$id" "$thread" ;;
    *'"method":"thread/start"'*) printf '{"id":%s,"result":{"thread":{"id":"th-new","turns":[]}}}\n' "$id" ;;
    *'"method":"thread/turns/list"'*) printf '{"id":%s,"result":{"data":[],"nextCursor":null}}\n' "$id" ;;
  esac
done
"#;

/// The codex rollout files of the harness whose name ends in `-<id>.jsonl`.
fn codex_rollout(h: &Harness, id: &str) -> Option<PathBuf> {
    let level = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let root = h.paths.data_home.join("codex/sessions");
    level(root).into_iter().flat_map(level).flat_map(level).flat_map(level).find(|p| p.to_string_lossy().ends_with(&format!("-{id}.jsonl")))
}

#[test]
fn session_switch_moves_a_conversation_view_session_from_claude_to_codex_and_back_through_codexs_rollout() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("swap-codex");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let codex = executable(&bin.join("codex"), STUB_CODEX_RESUME);
    let id = create_id(&mut conn, json!({"name": "swap-codex", "path": folder, "agent": claude.to_string_lossy()}));
    let started = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let claude_id = started["agent_session_id"].as_str().unwrap().to_owned();
    let claude_file = claude_project(&h, &folder).join(format!("{claude_id}.jsonl"));
    std::fs::write(&claude_file, claude_conversation(&claude_id, &folder)).unwrap();
    let before = std::fs::read(&claude_file).unwrap();

    let switched = conn.call("session.switch", json!({"session": id, "to": codex.to_string_lossy()})).unwrap();
    let thread = held_in(&switched).as_str().unwrap().to_owned();
    assert_eq!(first_agent(&switched)["driver"], "codex", "{switched}");
    assert_eq!(first_agent(&switched)["view"], "conversation", "it stays in the view it was in");
    let rollout = codex_rollout(&h, &thread).expect("codex's rollout file exists");
    let text = std::fs::read_to_string(&rollout).unwrap();
    assert!(text.contains("KIWI-3") && text.contains("*** Add File:") && text.contains("Wrote it.") && text.contains("\"user_message\""), "{text}");
    assert_eq!(std::fs::read(&claude_file).unwrap(), before, "the old transcript is untouched");

    let resumed = args_until(&bin.join("codex.requests"), |r| r.contains("thread/resume"));
    assert!(resumed.contains(&format!("\"threadId\":\"{thread}\"")), "codex's app server resumes the written thread: {resumed}");
    conversation_until(&mut conn, &id, |v| v["agent"] == "codex" && v["agent_session_id"] == thread.as_str());

    let back = conn.call("session.switch", json!({"session": id, "to": claude.to_string_lossy()})).unwrap();
    let again = held_in(&back).as_str().unwrap().to_owned();
    assert!(again != thread && again != claude_id, "{back}");
    let args = args_until(&bin.join("claude.args"), |a| a.contains(&format!("--resume {again}")));
    assert!(args.contains("--resume"), "{args}");
    let seen = conversation_until(&mut conn, &id, |v| v["agent"] == "claude" && v["items"].as_array().is_some_and(|items| items.len() == 3));
    assert_eq!(seen["items"][1]["tool"]["name"], "Write", "the patch comes back as claude's Write: {seen}");
    assert_eq!(seen["items"][1]["tool"]["input"]["content"], "KIWI-3\n");
    assert_eq!(std::fs::read_to_string(&rollout).unwrap(), text, "codex's rollout is untouched too");
}

#[test]
fn session_switch_moves_a_terminal_view_session_to_codex_and_starts_codex_resumed_on_the_written_thread() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("swap-codex-terminal");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let codex = executable(&bin.join("codex"), STUB_CODEX_RESUME);
    let id = create_id(&mut conn, json!({"name": "swap-codex-terminal", "path": folder, "agent": claude.to_string_lossy()}));
    let claude_id = held_conversation(&mut conn, &id);
    let claude_id = claude_id.as_str();
    std::fs::write(claude_project(&h, &folder).join(format!("{claude_id}.jsonl")), claude_conversation(claude_id, &folder)).unwrap();

    let switched = conn.call("session.switch", json!({"session": id, "to": codex.to_string_lossy()})).unwrap();
    let thread = held_in(&switched).as_str().unwrap().to_owned();
    assert!(codex_rollout(&h, &thread).is_some());
    let agents: Vec<Terminal> = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.role"] == "agent").collect();
    assert_eq!(agents.len(), 1, "the old agent's terminal is gone: {agents:?}");
    assert_eq!(agents[0].labels["ktrlr.terminal"], "codex");
    assert!(agents[0].argv.iter().any(|a| a.contains(&format!("resume {thread}"))), "{:?}", agents[0].argv);
    assert_eq!(first_agent(&switched)["view"], "terminal", "it stays in its terminal");
}

#[test]
fn session_switch_reads_a_codex_sessions_rollout_without_starting_its_app_server() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("swap-from-codex");
    let bin = h.dir.path().join("bin");
    let pi = executable(&bin.join("pi"), STUB_PI);
    let codex = executable(&bin.join("codex"), STUB_CODEX_RESUME);
    let id = create_id(&mut conn, json!({"name": "swap-from-codex", "path": folder, "agent": codex.to_string_lossy()}));
    let thread = "019e0000-0000-7000-8000-000000000001";
    let day = h.paths.data_home.join("codex/sessions/2026/12/09");
    std::fs::create_dir_all(&day).unwrap();
    let records = [
        json!({"type": "session_meta", "payload": {"id": thread, "cwd": folder}}),
        json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>\n  <cwd>x</cwd>\n</environment_context>"}]}}),
        json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "write the codeword FIG-9 to notes.txt"}]}}),
        json!({"type": "response_item", "payload": {"type": "reasoning", "summary": [], "encrypted_content": "zz"}}),
        json!({"type": "response_item", "payload": {"type": "custom_tool_call", "call_id": "call_1", "name": "exec", "input": "text(await tools.apply_patch(\"*** Begin Patch\\n*** Add File: notes.txt\\n+FIG-9\\n*** End Patch\"));\n"}}),
        json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "call_1", "output": [{"type": "input_text", "text": "Script completed"}]}}),
        json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Wrote it."}]}}),
    ];
    std::fs::write(day.join(format!("rollout-2026-12-09T10-00-00-{thread}.jsonl")), records.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    // The session holds no id for the thread: the switch finds the newest rollout of the folder.
    let switched = conn.call("session.switch", json!({"session": id, "to": pi.to_string_lossy()})).unwrap();
    let pi_id = held_in(&switched).as_str().unwrap().to_owned();
    let text = std::fs::read_to_string(pi_session_file(&h, &pi_id).expect("pi's session file exists")).unwrap();
    assert!(text.contains("FIG-9") && text.contains("\"toolName\":\"write\"") && text.contains("Wrote it.") && !text.contains("environment_context"), "{text}");
    assert!(!text.contains("anthropic"), "carried turns are not labelled as claude's: {text}");
    assert!(std::fs::read_to_string(bin.join("codex.args")).is_err(), "the switch read the rollout and did not start codex");
}

/// A `claude` for a handoff test. A one-shot summary run (`--fork-session`, the old agent asked to write its note) logs
/// its arguments to `$0.summary`, reads its stdin to the end (it hangs if stdin is open) and answers `summary` or fails
/// with `no login` when `summary` is empty. Any other run is the stream-json agent: it logs its pid, its arguments and each
/// line it reads, after it has read the line.
fn handoff_claude(bin: &Path, summary: &str) -> PathBuf {
    let answer = if summary.is_empty() { "echo 'no login' >&2; exit 1".to_owned() } else { format!("echo '{summary}'; exit 0") };
    executable(
        &bin.join("claude"),
        &format!(
            r#"#!/bin/sh
case "$*" in
  *--fork-session*)
    printf '%s\n' "$*" >> "$0.summary"
    cat > /dev/null
    {answer} ;;
esac
printf '%s\n' "$$" >> "$0.pids"
printf '%s\n' "$*" >> "$0.args"
printf '%s\n' '{{"type":"system","subtype":"init","session_id":"stub"}}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.lines"
done
"#
        ),
    )
}

/// The conversation view of a claude session that holds `claude_conversation`, started and written to disk. Answers the
/// session id, claude's conversation id and its file.
fn claude_session_with_a_conversation(h: &Harness, conn: &mut Conn, name: &str, claude: &Path) -> (String, String, PathBuf) {
    let folder = h.folder(name);
    let id = create_id(conn, json!({"name": name, "path": folder, "agent": claude.to_string_lossy()}));
    let started = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let claude_id = started["agent_session_id"].as_str().unwrap().to_owned();
    let file = claude_project(h, &folder).join(format!("{claude_id}.jsonl"));
    std::fs::write(&file, claude_conversation(&claude_id, &folder)).unwrap();
    // Under load the stub's shell can still be starting when the switch stops it, and then it never logs its args.
    args_until(&claude.with_extension("args"), |a| a.contains(&format!("--session-id {claude_id}")));
    (id, claude_id, file)
}

/// The `session/prompt` line a stub ACP agent logged first, once it has one.
fn first_acp_prompt(gemini: &Path) -> String {
    let lines = args_until(&gemini.with_extension("lines"), |l| l.contains(r#""method":"session/prompt""#));
    lines.lines().find(|l| l.contains(r#""method":"session/prompt""#)).unwrap().to_owned()
}

#[test]
fn session_switch_hands_a_claude_conversation_to_an_acp_agent_as_the_old_agents_own_summary() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = handoff_claude(&bin, "SUMMARY-FROM-CLAUDE the codeword is in notes.txt");
    let gemini = executable(&bin.join("gemini"), STUB_ACP);
    let (id, claude_id, claude_file) = claude_session_with_a_conversation(&h, &mut conn, "handoff-acp", &claude);
    let before = std::fs::read(&claude_file).unwrap();

    let switched = conn.call("session.switch", json!({"session": id, "to": gemini.to_string_lossy()})).unwrap();
    assert_eq!((switched["how"].as_str(), switched["summary"].as_str(), switched["fallback"].as_str()), (Some("handoff"), Some("agent"), None), "an ACP target gets a handoff by default: {switched}");
    assert_eq!(first_agent(&switched)["driver"], "gemini", "the record names the target: {switched}");
    assert_eq!(first_agent(&switched)["view"], "conversation", "it stays in the view it was in");

    let summary = args_until(&claude.with_extension("summary"), |a| a.contains("--fork-session"));
    assert!(
        summary.contains(&format!("--resume {claude_id} --fork-session --no-session-persistence -p ")) && summary.contains("--tools"),
        "the summary run forks the conversation and saves nothing: {summary}"
    );
    let structured = std::fs::read_to_string(claude.with_extension("args")).unwrap();
    assert!(!structured.contains("--fork-session"), "the summary run is not the agent's process: {structured}");

    let prompt = first_acp_prompt(&gemini);
    for part in ["SUMMARY-FROM-CLAUDE the codeword is in notes.txt", "continues a conversation the person had with claude", &format!("{claude_id}.jsonl")] {
        assert!(prompt.contains(part), "the first prompt holds {part:?}: {prompt}");
    }
    let lines = std::fs::read_to_string(gemini.with_extension("lines")).unwrap();
    assert!(lines.contains(r#""method":"session/new""#) && !lines.contains(r#""method":"session/load""#), "the target starts a new conversation: {lines}");
    assert_eq!(std::fs::read_to_string(gemini.with_extension("args")).unwrap().trim(), "--acp", "and has no resume flag");
    let view = conversation_until(&mut conn, &id, |v| v["agent"] == "gemini" && v["agent_session_id"] == "acp-s1");
    assert_eq!(view["items"][0]["kind"], "user", "{view}");
    assert!(view["items"][0]["text"].as_str().unwrap().contains("SUMMARY-FROM-CLAUDE"), "{view}");
    assert_eq!(std::fs::read(&claude_file).unwrap(), before, "the old transcript is untouched");

    let pid: String = args_until(&claude.with_extension("pids"), |p| !p.trim().is_empty()).lines().next().unwrap().to_owned();
    wait_until("the old agent stops", || !runs(&pid));
}

#[test]
fn a_handoff_whose_summary_fails_sends_the_digest_and_says_why() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = handoff_claude(&bin, "");
    let gemini = executable(&bin.join("gemini"), STUB_ACP);
    let (id, _, _) = claude_session_with_a_conversation(&h, &mut conn, "handoff-digest", &claude);

    let switched = conn.call("session.switch", json!({"session": id, "to": gemini.to_string_lossy(), "how": "handoff"})).unwrap();
    assert_eq!((switched["how"].as_str(), switched["summary"].as_str()), (Some("handoff"), Some("digest")), "{switched}");
    let why = switched["fallback"].as_str().unwrap_or_default();
    assert!(why.contains("claude could not write a summary") && why.contains("no login"), "{switched}");
    let prompt = first_acp_prompt(&gemini);
    assert!(prompt.contains("a digest of it") && prompt.contains("What the person asked, in order") && prompt.contains("write the codeword KIWI-3 to notes.txt"), "{prompt}");
    assert!(prompt.contains("wrote notes.txt") && prompt.contains("The last answer of the agent:") && prompt.contains("Wrote it."), "the files and the last answer are in the digest: {prompt}");
}

#[test]
fn a_transcript_switch_that_cannot_write_falls_back_to_a_handoff_and_says_so() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = handoff_claude(&bin, "SUMMARY-FOR-PI");
    let pi = executable(&bin.join("pi"), STUB_PI);
    let (id, _, _) = claude_session_with_a_conversation(&h, &mut conn, "handoff-fallback", &claude);
    // pi's session folder is a file, so its writer cannot make the folder of the new session.
    std::fs::create_dir_all(h.paths.data_home.join("pi")).unwrap();
    std::fs::write(h.paths.data_home.join("pi/sessions"), "in the way").unwrap();

    let switched = conn.call("session.switch", json!({"session": id, "to": pi.to_string_lossy()})).unwrap();
    assert_eq!((switched["how"].as_str(), switched["summary"].as_str()), (Some("handoff"), Some("agent")), "{switched}");
    let why = switched["fallback"].as_str().unwrap_or_default();
    assert!(why.contains("cannot write pi's transcript, so the conversation went as a handoff"), "{switched}");
    assert_eq!(first_agent(&switched)["driver"], "pi");
    let args = args_until(&pi.with_extension("args"), |a| a.contains("--mode rpc"));
    assert!(args.contains("--session-id ") && !args.contains("--resume"), "pi starts a new conversation: {args}");
}

#[test]
fn an_acp_conversation_hands_off_to_claude_as_a_new_conversation_with_a_digest() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("handoff-from-acp");
    let bin = h.dir.path().join("bin");
    let gemini = executable(&bin.join("gemini"), STUB_ACP);
    let claude = handoff_claude(&bin, "never asked");
    let id = create_id(&mut conn, json!({"name": "handoff-from-acp", "path": folder, "agent": gemini.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["agent_session_id"] == "acp-s1");

    let empty = conn_call(&mut conn, &id, &claude.to_string_lossy(), Value::Null).unwrap_err();
    assert_eq!(kind(&empty), "conflict", "an ACP agent with no turns has nothing to hand off: {empty}");
    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    let transcript = conn_call(&mut conn, &id, &claude.to_string_lossy(), json!("transcript")).unwrap_err();
    assert_eq!((kind(&transcript), message(&transcript).contains("in its own process")), ("invalid", true), "{transcript}");

    let switched = conn_call(&mut conn, &id, &claude.to_string_lossy(), Value::Null).unwrap_err();
    assert_eq!(kind(&switched), "conflict", "the agent is waiting on an approval, which is a working turn: {switched}");
    let switched = conn.call("session.switch", json!({"session": id, "to": claude.to_string_lossy(), "force": true})).unwrap();
    assert_eq!((switched["how"].as_str(), switched["summary"].as_str(), switched["fallback"].as_str()), (Some("handoff"), Some("digest"), None), "{switched}");
    let lines = args_until(&claude.with_extension("lines"), |l| l.contains("continues a conversation the person had with gemini"));
    assert!(lines.contains("make a file") && lines.contains("What the person asked, in order"), "{lines}");
    assert!(!lines.contains("transcript is at"), "an ACP agent has no transcript file to name: {lines}");
    let args = args_until(&claude.with_extension("args"), |a| a.contains("--session-id "));
    assert!(!args.contains("--resume"), "{args}");
    assert!(!claude.with_extension("summary").exists(), "an ACP agent is never asked for a summary");
    let seen = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(first_agent(&seen)["driver"], "claude");
    assert!(held_in(&seen).is_string(), "claude holds the conversation id it started under: {seen}");
}

#[test]
fn session_switch_hands_a_terminal_view_session_off_by_typing_the_summary_once_the_new_agent_is_idle() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("handoff-terminal");
    let bin = h.dir.path().join("bin");
    let claude = handoff_claude(&bin, "SUMMARY-FOR-THE-TERMINAL");
    let gemini = executable(&bin.join("gemini"), STUB_ACP);
    let id = create_id(&mut conn, json!({"name": "handoff-terminal", "path": folder, "agent": claude.to_string_lossy()}));
    let claude_id = held_conversation(&mut conn, &id);
    let claude_id = claude_id.as_str();
    std::fs::write(claude_project(&h, &folder).join(format!("{claude_id}.jsonl")), claude_conversation(claude_id, &folder)).unwrap();

    let switched = conn.call("session.switch", json!({"session": id, "to": gemini.to_string_lossy()})).unwrap();
    assert_eq!((switched["how"].as_str(), switched["summary"].as_str()), (Some("handoff"), Some("agent")), "{switched}");
    assert_eq!(first_agent(&switched)["view"], "terminal", "it stays in its terminal");
    let agents: Vec<Terminal> = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.role"] == "agent").collect();
    assert_eq!(agents.len(), 1, "the old agent's terminal is gone: {agents:?}");
    assert!(agents[0].argv.iter().any(|a| a.contains("gemini")) && agents[0].argv.iter().all(|a| !a.contains("--resume")), "the new agent starts fresh: {:?}", agents[0].argv);
    assert!(h.fake.core.lock().unwrap().sent.is_empty(), "nothing is typed before the agent reports ready");
    h.fake.core.lock().unwrap().terminals.get_mut(&agents[0].address).unwrap().status = Some(Status { state: "idle".into(), ..Status::default() });
    let typed = test_support::wait_for_some("the handoff reaches the new agent's terminal", || {
        let sent = h.fake.core.lock().unwrap().sent.clone();
        sent.into_iter().find(|(address, _)| *address == agents[0].address).map(|(_, text)| text)
    });
    assert!(typed.contains("SUMMARY-FOR-THE-TERMINAL") && typed.contains("continues a conversation the person had with claude"), "{typed}");
}

fn conn_call(conn: &mut Conn, session: &str, to: &str, how: Value) -> Result<Value, Value> {
    let mut params = json!({"session": session, "to": to});
    if !how.is_null() {
        params["how"] = how;
    }
    conn.call("session.switch", params)
}

/// An agent for `stub` that records its pid and starts a long tool command, as a turn's Bash call would, before it
/// becomes the stub.
fn agent_with_a_tool(bin: &Path, name: &str, stub: &str) -> PathBuf {
    executable(&bin.join(format!("{name}-real")), stub);
    executable(&bin.join(name), "#!/bin/sh\necho $$ > \"$0.pid\"\nsleep 300 &\necho $! > \"$0.tool\"\nexec \"$0-real\" \"$@\"\n")
}

/// Whether `pid` runs: a zombie waiting for its reaper has ended.
fn runs(pid: &str) -> bool {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

#[test]
fn stopping_a_session_ends_each_agents_conversation_process_and_what_it_started() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, stub) in [("claude", STUB_CLAUDE), ("codex", STUB_CODEX), ("pi", STUB_PI)] {
        let agent = agent_with_a_tool(&bin, name, stub);
        let folder = h.folder(&format!("stop-{name}"));
        let id = create_id(&mut conn, json!({"name": format!("stop-{name}"), "path": folder, "agent": agent.to_string_lossy()}));
        conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
        conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
        let running = conversation_until(&mut conn, &id, |v| matches!(v["status"].as_str(), Some("blocked" | "idle" | "working")));
        let read = |file: &str| std::fs::read_to_string(bin.join(format!("{name}.{file}"))).unwrap_or_default().trim().to_owned();
        wait_until(&format!("{name} to start its tool"), || !read("tool").is_empty());
        let (pid, tool) = (read("pid"), read("tool"));
        assert!(runs(&pid) && runs(&tool), "{name} runs before the stop: {running}");

        let mut sub = h.conn();
        sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
        conn.call("session.stop", json!({"session": id})).unwrap();
        let bare = id.rsplit('/').next().unwrap().to_owned();
        sub.event_matching(|kind, data| kind == "conversation.changed" && data["session"].as_str().is_some_and(|s| s.ends_with(&bare)) && data["status"] == "stopped");
        let stopped = conn.call("conversation.show", json!({"session": id})).unwrap();
        assert_eq!(stopped["status"], "stopped", "{name}: the conversation shows the stop: {stopped}");
        assert!(stopped["turn_started_at"].is_null() && stopped["activity"].is_null(), "{name}: a stopped conversation has no live turn: {stopped}");
        wait_until(&format!("{name}'s process to end"), || !runs(&pid));
        wait_until(&format!("the tool {name} started to end"), || !runs(&tool));
        std::fs::remove_file(bin.join(format!("{name}.tool"))).unwrap();
    }
}

#[test]
fn a_stopped_session_starts_its_conversation_view_agent_again_resuming_its_conversation() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("resume");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let id = create_id(&mut conn, json!({"name": "resume", "path": folder, "agent": claude.to_string_lossy()}));
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "r1", "allow": true})).unwrap();
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let agent_session_id = done["agent_session_id"].as_str().unwrap().to_owned();
    let project = h.paths.data_home.join("claude/projects").join(folder.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(format!("{agent_session_id}.jsonl")), "").unwrap();
    let launches = || std::fs::read_to_string(bin.join("claude.args")).unwrap().lines().map(str::to_owned).collect::<Vec<_>>();
    let before = launches().len();

    conn.call("session.stop", json!({"session": id})).unwrap();
    let stopped = conn.call("conversation.show", json!({"session": id})).unwrap();
    assert_eq!((stopped["view"].as_str(), stopped["status"].as_str()), (Some("conversation"), Some("stopped")), "the session stays in the conversation view: {stopped}");
    assert!(stopped["items"].as_array().unwrap().iter().any(|i| i["text"] == "make a file"), "a stopped conversation keeps its items: {stopped}");
    assert_eq!(launches().len(), before, "a look at a stopped session starts no agent");

    let started = conn.call("session.start", json!({"session": id})).unwrap();
    assert_eq!(started["state"], "active", "{started}");
    assert!(h.fake.terminals().iter().all(|t| t.labels["ktrlr.role"] != "agent"), "the agent comes back in its conversation, not a terminal");
    wait_until("the agent to start again", || launches().len() > before);
    assert!(launches().last().unwrap().contains(&format!("--resume {agent_session_id}")), "{:?}", launches());
    let resumed = conversation_until(&mut conn, &id, |v| v["status"] != "stopped");
    assert!(resumed["items"].as_array().unwrap().iter().any(|i| i["text"] == "make a file"), "{resumed}");
}

#[test]
fn a_codex_session_terminal_runs_codex_without_its_shared_daemon() {
    let h = Harness::start();
    let mut conn = h.conn();
    create(&mut conn, json!({"name": "cx", "path": h.folder("cx"), "agent": "codex --yolo"})).unwrap();
    let agent = h.fake.terminals().into_iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    assert!(agent.argv.iter().any(|a| a.contains("codex --no-daemon --yolo")), "a daemon session's codex must not join the user's shared app-server: {:?}", agent.argv);
}

#[test]
fn file_list_names_a_folders_entries_and_leaves_out_git() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.dir.path().join("listed");
    std::fs::create_dir_all(folder.join(".git")).unwrap();
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::write(folder.join(".env"), "x").unwrap();
    std::fs::write(folder.join("a.txt"), "x").unwrap();
    std::os::unix::fs::symlink(folder.join("src"), folder.join("src-link")).unwrap();
    std::os::unix::fs::symlink(folder.join("gone"), folder.join("dangling")).unwrap();

    let listed = conn.call("file.list", json!({"path": folder.to_str().unwrap()})).unwrap();
    assert_eq!((listed["machine"].as_str(), listed["truncated"].as_bool()), (Some("local"), Some(false)), "{listed}");
    let mut entries: Vec<(String, bool)> = listed["entries"].as_array().unwrap().iter().map(|e| (e["name"].as_str().unwrap().to_owned(), e["dir"].as_bool().unwrap())).collect();
    entries.sort();
    let want = [(".env", false), ("a.txt", false), ("dangling", false), ("src", true), ("src-link", true)].map(|(name, dir)| (name.to_owned(), dir));
    assert_eq!(entries, want);

    let big = h.dir.path().join("big");
    std::fs::create_dir_all(&big).unwrap();
    for n in 0..501 {
        std::fs::write(big.join(format!("f{n}")), "").unwrap();
    }
    let capped = conn.call("file.list", json!({"path": big.to_str().unwrap()})).unwrap();
    assert_eq!((capped["entries"].as_array().unwrap().len(), capped["truncated"].as_bool()), (500, Some(true)));
    std::fs::remove_file(big.join("f0")).unwrap();
    let exact = conn.call("file.list", json!({"path": big.to_str().unwrap()})).unwrap();
    assert_eq!((exact["entries"].as_array().unwrap().len(), exact["truncated"].as_bool()), (500, Some(false)));

    let missing = conn.call("file.list", json!({"path": folder.join("nope").to_str().unwrap()})).unwrap_err();
    assert_eq!(kind(&missing), "not_found");
    let file = conn.call("file.list", json!({"path": folder.join("a.txt").to_str().unwrap()})).unwrap_err();
    assert_eq!(kind(&file), "invalid");
    assert_eq!(kind(&conn.call("file.list", json!({"path": "relative"})).unwrap_err()), "invalid");
}

/// A chat or session in the conversation view has no agent terminal. `session.send` (Drive's Send, `ktrl session send`)
/// still reaches its agent, through the conversation's process.
#[test]
fn session_send_reaches_an_agent_in_the_conversation_view_which_has_no_terminal() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("conv-send");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let view = create(&mut conn, json!({"name": "conv-send", "path": folder, "agent": claude.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert!(h.fake.terminals().iter().all(|t| t.labels["ktrlr.role"] != "agent"), "the agent terminal closed");

    let sent = conn.call("session.send", json!({"session": id, "text": "Drive comments: fix the logo"})).unwrap();
    assert_eq!((sent["address"].as_str(), sent["turn"].as_u64()), (Some(format!("conversation/{}/claude", bare(&id)).as_str()), Some(1)), "{sent}");
    let asking = conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    assert_eq!(asking["items"][0]["text"], "Drive comments: fix the logo");

    let error = conn.call("session.send", json!({"session": id, "text": "more"})).unwrap_err();
    assert_eq!(kind(&error), "conflict", "an open approval is not answered by sent text");
    let error = conn.call("session.send", json!({"session": id, "key": ["enter"]})).unwrap_err();
    assert_eq!(kind(&error), "invalid", "the conversation view takes no keys but an interrupt");

    conn.call("conversation.answer", json!({"session": id, "request": "r1", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let error = conn.call("session.send", json!({"session": id, "text": "x", "terminal": "nope"})).unwrap_err();
    assert_eq!(kind(&error), "not_found", "a named terminal other than the agent still goes to the terminals");
}

#[test]
fn session_read_answers_the_conversation_of_an_agent_in_the_conversation_view() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("conv-read");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let view = create(&mut conn, json!({"name": "conv-read", "path": folder, "agent": claude.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();

    conn.call("session.send", json!({"session": id, "text": "make a file"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    let read = conn.call("session.read", json!({"session": id})).unwrap();
    assert_eq!((read["terminal"].as_str(), read["address"].as_str()), (Some("claude"), Some(format!("conversation/{}/claude", bare(&id)).as_str())), "{read}");
    assert_eq!(read["text"], "> make a file\n\n* Writing a.txt (waiting for approval)\n\n[blocked] Waiting for your answer", "{read}");
    assert_eq!(read["complete"], true);

    conn.call("conversation.answer", json!({"session": id, "request": "r1", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let read = conn.call("session.read", json!({"session": id, "lines": 2})).unwrap();
    assert_eq!((read["text"].as_str(), read["complete"].as_bool()), (Some("\n[idle]"), Some(false)), "a short read keeps the last lines: {read}");
    let read = conn.call("session.read", json!({"session": id, "agent": "claude"})).unwrap();
    assert!(read["text"].as_str().unwrap().ends_with("  written\n\ndone\n\n[idle]"), "{read}");

    let error = conn.call("session.read", json!({"session": id, "terminal": "nope"})).unwrap_err();
    assert_eq!(kind(&error), "not_found", "a named terminal other than the agent is still read from the terminals");
}

/// A workspace chat's agent comes from its manifest's command, not the session record (whose launch agent is empty).
/// It moves to the conversation view, and the structured process keeps the manifest's own flags (an orchestrator's
/// `--settings` hooks). It goes back to a terminal that resumes its conversation.
#[test]
fn a_workspace_chat_moves_to_the_conversation_view_keeps_its_flags_and_goes_back_to_its_terminal() {
    let h = Harness::start_seeded(|paths, _| {
        let bin = paths.config_home.join("bin");
        let claude = executable(&bin.join("claude"), STUB_CLAUDE);
        let dir = personal(&paths.config_home).join("workspaces/home");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Home\nagent: { extras: { claude: { args: [--settings, claude-hooks.json] } } }\n").unwrap();
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": {"profiles": {"claude": {"command": claude.to_string_lossy()}}}}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Manager", "workspace": "local/workspace/personal:home"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    let conversation = held_in(&created).as_str().unwrap().to_owned();

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!((switched["view"].as_str(), switched["agent"].as_str()), (Some("conversation"), Some("claude")), "{switched}");
    assert!(chat_terminals(&h).is_empty(), "the agent terminal closed");
    assert_eq!(conn.call("session.show", json!({"session": id})).unwrap()["terminals"], json!([]));

    conn.call("session.send", json!({"session": id, "text": "hi"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    let args = std::fs::read_to_string(h.paths.config_home.join("bin/claude.args")).unwrap();
    assert!(args.contains("--settings claude-hooks.json") && args.contains("--input-format stream-json"), "{args}");
    conn.call("conversation.answer", json!({"session": id, "request": "r1", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");

    let back = conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    assert_eq!(back["view"], "terminal", "{back}");
    let agents = chat_terminals(&h);
    assert_eq!(agents.len(), 1, "the agent terminal is back");
    assert!(agents[0].argv.last().unwrap().contains("--settings claude-hooks.json"), "{:?}", agents[0].argv);
    assert_eq!(argv_flag(&agents[0], "--resume"), conversation);
}

/// t-irntmvvo: a codex chat moves to the conversation view. The chat minted its id before codex started, so the id
/// becomes the thread codex picks, and the terminal resumes that thread.
#[test]
fn a_codex_chat_takes_its_thread_from_the_app_server_and_goes_back_to_its_terminal() {
    let h = Harness::start_seeded(|paths, _| {
        let bin = paths.config_home.join("bin");
        let codex = executable(&bin.join("codex"), STUB_CODEX);
        let dir = paths.config_home.join("workspaces/cx");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Cx\npermission: auto\n").unwrap();
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": {"default": "codex", "profiles": {"codex": {"command": codex.to_string_lossy()}}}}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Codex chat", "workspace": "local/workspace/personal:cx"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!((switched["view"].as_str(), switched["agent"].as_str()), (Some("conversation"), Some("codex")), "{switched}");
    assert!(chat_terminals(&h).is_empty(), "the agent terminal closed");

    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    let asking = conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    assert_eq!(asking["agent_session_id"], "th-1", "the thread codex picked is the chat's conversation");
    conn.call("conversation.answer", json!({"session": id, "request": "0", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle");
    let args = std::fs::read_to_string(h.paths.config_home.join("bin/codex.args")).unwrap();
    assert!(args.contains("--ask-for-approval on-request") && args.trim_end().ends_with("app-server") && !args.contains("{{"), "the workspace's level as codex's flags: {args}");

    let folder = created["path"].as_str().unwrap();
    let day = h.paths.data_home.join("codex/sessions/2026/12/08");
    std::fs::create_dir_all(&day).unwrap();
    std::fs::write(day.join("rollout-2026-12-08T00-00-00-th-1.jsonl"), format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"th-1\",\"cwd\":\"{folder}\"}}}}\n")).unwrap();
    let back = conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    assert_eq!(back["view"], "terminal", "{back}");
    let agents = chat_terminals(&h);
    assert_eq!(agents.len(), 1, "the agent terminal is back");
    let line = agents[0].argv.last().unwrap();
    assert!(line.contains("--ask-for-approval on-request") && line.contains("resume th-1"), "{line}");
}

/// A daemon whose default agent is `program`, run by `stub`, with a workspace `cv` and `agents.open_in` opening that program in the
/// conversation view. The stub sits in the config home's `bin`.
fn conversation_chat_harness(program: &str, stub: &str) -> Harness {
    let (program, stub) = (program.to_owned(), stub.to_owned());
    Harness::start_seeded(move |paths, _| {
        let agent = executable(&paths.config_home.join("bin").join(&program), &stub);
        let dir = paths.config_home.join("workspaces/cv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Cv\n").unwrap();
        let agents = json!({"default": program, "profiles": {program.clone(): {"command": agent.to_string_lossy()}}, "open_in": {program.clone(): "conversation"}});
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": agents}).to_string()).unwrap();
    })
}

/// t-d9y06oig: a chat ignored `agents.open_in` and always started its agent in a terminal, and it made up a
/// conversation id for every agent, which names nothing for codex and the ACP agents. A chat of each agent kind now
/// starts in the conversation view with its prompt as the first message, and holds a made-up id only for an agent
/// that takes one (claude, pi).
#[test]
fn a_chat_of_every_agent_kind_starts_in_the_conversation_view_that_agents_open_in_picks() {
    for (program, stub, takes_our_id) in [("claude", STUB_CLAUDE, true), ("pi", STUB_PI, true), ("codex", STUB_CODEX, false), ("gemini", STUB_ACP, false)] {
        let h = conversation_chat_harness(program, stub);
        let mut conn = h.conn();
        let created = conn.call("session.create", json!({"name": "Cv chat", "workspace": "local/workspace/personal:cv", "prompt": "make a file"})).unwrap();
        let id = bare(created["id"].as_str().unwrap()).to_owned();
        assert!(chat_terminals(&h).is_empty(), "{program}: no agent terminal: {:?}", chat_terminals(&h));
        assert_eq!(held_in(&created).is_string(), takes_our_id, "{program}: {created}");
        let view = conversation_until(&mut conn, &id, |v| v["items"].as_array().unwrap().iter().any(|i| i["kind"] == "user" && i["text"] == "make a file"));
        assert_eq!((view["view"].as_str(), view["agent"].as_str()), (Some("conversation"), Some(program)), "{view}");
        if takes_our_id {
            assert_eq!(view["agent_session_id"], held_in(&created), "{program} runs under the id the chat holds: {view}");
        }
    }
}

/// t-d9y06oig: a chat of an agent that picks its own conversation id keeps that id and resumes it after a stop, also
/// when the workspace's terminal line cannot resume (a plain `codex`), since the conversation view resumes on its own.
#[test]
fn a_conversation_view_chat_of_codex_or_an_acp_agent_keeps_the_agents_own_id_across_a_restart() {
    let h = conversation_chat_harness("codex", STUB_CODEX);
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Cx", "workspace": "local/workspace/personal:cv", "prompt": "make a file"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "0", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["agent_session_id"] == "th-1");
    assert_eq!(held_in(&conn.call("session.show", json!({"session": id})).unwrap()), "th-1", "the chat keeps codex's thread");
    let day = h.paths.data_home.join("codex/sessions/2026/12/08");
    std::fs::create_dir_all(&day).unwrap();
    std::fs::write(day.join("rollout-2026-12-08T00-00-00-th-1.jsonl"), format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"th-1\",\"cwd\":\"{}\"}}}}\n", created["path"].as_str().unwrap()))
        .unwrap();
    conn.call("session.stop", json!({"session": id})).unwrap();
    let started = conn.call("session.start", json!({"session": id})).unwrap();
    assert_eq!(held_in(&started), "th-1", "{started}");
    assert!(started["props"].get("ktrlr.note").is_none(), "the chat resumes, no new conversation: {started}");
    assert!(chat_terminals(&h).iter().all(|t| t.state == "ended"), "it resumes in the view, not a terminal");
    conversation_until(&mut conn, &id, |v| v["agent_session_id"] == "th-1" && v["items"].as_array().unwrap().iter().any(|i| i["text"] == "done"));

    let h = conversation_chat_harness("gemini", STUB_ACP);
    let bin = h.paths.config_home.join("bin");
    std::fs::write(bin.join("gemini.load"), "").unwrap();
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Acp", "workspace": "local/workspace/personal:cv", "prompt": "make a file"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "100", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["agent_session_id"] == "acp-s1");
    let lines = || std::fs::read_to_string(bin.join("gemini.lines")).unwrap_or_default();
    assert!(!lines().contains("session/load"), "a new chat asks for no conversation it never had: {}", lines());
    conn.call("session.stop", json!({"session": id})).unwrap();
    let started = conn.call("session.start", json!({"session": id})).unwrap();
    assert_eq!(held_in(&started), "acp-s1", "{started}");
    wait_until("the agent to load the chat's conversation", || lines().lines().any(|l| l.contains(r#""method":"session/load""#) && l.contains(r#""sessionId":"acp-s1""#)));
}

fn inbox_counts(conn: &mut Conn) -> (u64, u64) {
    let listed = conn.call("inbox.list", json!({})).unwrap();
    let row = &listed["inboxes"][0];
    (row["unread"].as_u64().unwrap(), row["open"].as_u64().unwrap())
}

#[test]
fn piece_rename_moves_a_workflows_items_marks_tags_and_start_history_and_refuses_while_a_session_is_live() {
    let h = schedule_harness("");
    let mut conn = h.conn();
    let ci = new_inbox(&mut conn, "Builds");
    let build = |n: u32| format!(r#"{{"id": "b{n}", "title": "Build {n}"}}"#);
    set_listing(&h, &format!("[{}]", build(1)));
    let text = exec_workflow(&h, EXEC_LISTING, "5s", &ci)
        .replace("wires:\n", "  - id: triage\n    type: chat\n    workspace: personal:home\n    prompt: \"Look at {{title}}\"\nwires:\n  - { from: builds, to: triage }\n");
    write_workflow(&h, "ci", &text);
    wait_until("the first poll to land", || item_titles(&mut conn, &ci).len() == 1);
    set_listing(&h, &format!("[{}, {}]", build(1), build(2)));
    refresh_exec(&h, &mut conn, &ci);
    wait_until("a chat for the new build", || workflow_chats(&mut conn).len() == 1);
    conn.call("inbox.seen", json!({"inbox": ci})).unwrap();
    conn.call("tag.set", json!({"kind": "workflow", "id": "personal:ci", "tags": ["builds"]})).unwrap();
    let chat = workflow_chats(&mut conn)[0]["id"].as_str().unwrap().to_owned();

    let rename = json!({"kind": "workflow", "from": "personal:ci", "to": "personal:builds"});
    let refused = conn.call("piece.rename", rename.clone()).unwrap_err();
    assert_eq!(kind(&refused), "invalid");
    assert!(message(&refused).contains(&chat), "the error names the live session: {refused}");
    assert!(personal(&h.paths.config_home).join("workflows/ci.yaml").is_file(), "a refused rename changes nothing");

    conn.call("session.stop", json!({"session": chat})).unwrap();
    let out = conn.call("piece.rename", rename).unwrap();
    assert_eq!((out["kind"].as_str(), out["from"].as_str(), out["to"].as_str()), (Some("workflow"), Some("personal:ci"), Some("personal:builds")), "{out}");
    let backup = PathBuf::from(out["backup"].as_str().unwrap());
    assert!(["inbox.db", "sessions.db", "memories.db"].iter().all(|db| backup.join(db).is_file()), "{out}");
    assert!(!personal(&h.paths.config_home).join("workflows/ci.yaml").exists() && personal(&h.paths.config_home).join("workflows/builds.yaml").is_file());
    let rows = conn.call("workflow.list", json!({})).unwrap()["workflows"].clone();
    let rows: Vec<(String, Value)> = rows.as_array().unwrap().iter().map(|w| (w["id"].as_str().unwrap().to_owned(), w["tags"].clone())).collect();
    assert_eq!(rows, [("local/personal:builds".to_owned(), json!(["builds"]))], "the tag follows the id");

    let stopped = conn.call("session.show", json!({"session": chat})).unwrap();
    assert_eq!(stopped["props"]["ktrlr.workflow"], "personal:builds/triage", "{stopped}");

    refresh_exec(&h, &mut conn, &ci);
    // timing: the poll under the new id must find no new items
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(item_titles(&mut conn, &ci).len(), 2, "the poll under the new id finds its items, not new ones");
    assert_eq!(inbox_counts(&mut conn), (0, 2), "the read marks stay");
    assert_eq!(scheduled_chats(&mut conn).len(), 1, "no build starts a second chat");
    assert_eq!(kind(&conn.call("piece.rename", json!({"kind": "workflow", "from": "personal:ci", "to": "personal:other"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("piece.rename", json!({"kind": "workflow", "from": "personal:builds", "to": "personal:a/b"})).unwrap_err()), "invalid");
}

#[test]
fn piece_rename_moves_a_workspaces_folder_schedule_state_memories_drive_and_tags_and_refuses_while_a_chat_could_resume() {
    let h = schedule_harness(DAILY);
    let mut conn = h.conn();
    wait_until("the workspace to list", || workspace_ids(&mut conn) == [HOME]);
    settle(&h);
    conn.call("schedule.pause", schedule_ref("daily")).unwrap();
    conn.call("tag.set", json!({"kind": "workspace", "id": HOME, "tags": ["ops"]})).unwrap();
    conn.call("memory.add", json!({"title": "the homelab runs on box", "scope": "workspace/personal:home"})).unwrap();
    wait_for_drive_projects(&mut conn, &["local/drive/shared", "local/drive/workspaces/personal--home", "local/drive/personal"]);
    std::fs::write(h.paths.data_home.join("drive/workspaces/personal--home/note.md"), "# note\n").unwrap();
    conn.call("tag.set", json!({"kind": "drive", "id": "local/drive/workspaces/personal--home/note.md", "tags": ["ops"]})).unwrap();
    let chat = conn.call("session.create", json!({"name": "one", "workspace": HOME})).unwrap()["id"].as_str().unwrap().to_owned();
    conn.call("session.stop", json!({"session": chat})).unwrap();

    let rename = json!({"kind": "workspace", "from": "personal:home", "to": "personal:lab"});
    let refused = conn.call("piece.rename", rename.clone()).unwrap_err();
    assert_eq!(kind(&refused), "invalid");
    assert!(message(&refused).contains(bare(&chat)), "a stopped chat can still resume, and the error names it: {refused}");
    assert!(root_of(&h).join("home").is_dir(), "a refused rename changes nothing");

    conn.call("session.delete", json!({"session": chat})).unwrap();
    let out = conn.call("piece.rename", rename).unwrap();
    assert_eq!(out["to"], "personal:lab", "{out}");
    assert!(!root_of(&h).join("home").exists() && root_of(&h).join("lab/agent-workspace.yaml").is_file());
    assert_eq!(workspace_ids(&mut conn), ["local/workspace/personal:lab"]);

    let row = conn.call("schedule.list", json!({})).unwrap()["schedules"][0].clone();
    assert_eq!((row["workspace"].as_str(), row["paused"].as_bool()), (Some("local/workspace/personal:lab"), Some(true)), "the schedule keeps its state: {row}");
    assert_eq!(conn.call("workspace.list", json!({})).unwrap()["workspaces"][0]["tags"], json!(["ops"]));
    assert_eq!(conn.call("memory.list", json!({"scope": "workspace/personal:lab"})).unwrap()["memories"].as_array().unwrap().len(), 1);
    assert!(conn.call("memory.list", json!({"scope": "workspace/personal:home"})).unwrap()["memories"].as_array().unwrap().is_empty());
    assert!(h.paths.data_home.join("drive/workspaces/personal--lab/note.md").is_file() && !h.paths.data_home.join("drive/workspaces/personal--home").exists());
    let snapshot = h.conn().call("events.subscribe", json!({"topics": ["tags"]})).unwrap()["snapshot"]["tags"].clone();
    let drive: Vec<&str> = snapshot.as_array().unwrap().iter().filter(|row| row["kind"] == "drive").map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(drive, ["local/drive/workspaces/personal--lab/note.md"], "the Drive tag follows the document");

    std::fs::create_dir_all(root_of(&h).join("taken")).unwrap();
    assert_eq!(kind(&conn.call("piece.rename", json!({"kind": "workspace", "from": "personal:lab", "to": "personal:taken"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("piece.rename", json!({"kind": "workspace", "from": "personal:lab", "to": "personal:.hidden"})).unwrap_err()), "invalid");
    assert!(root_of(&h).join("lab").is_dir());
}

fn plugin_manifest(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("agent-workspace.yaml"), format!("version: 6\nname: {name}\ncommand: {}\n", json!(CHAT_COMMAND))).unwrap();
}

/// A collection with `personal`, `lab` (a folder plugin with a workspace) and `orchestration` (an outside path with one
/// workspace at its top). Answers the lab workspace's folder and the outside folder.
fn plugin_harness() -> (Harness, PathBuf, PathBuf) {
    let mut folders = None;
    let h = Harness::start_seeded(|paths, _| {
        let collection = paths.config_home.join("plugins/personal");
        let outside = paths.config_home.join("elsewhere/ktrlr-orchestrator");
        plugin_manifest(&collection.join("lab/workspaces/ops"), "Lab ops");
        plugin_manifest(&collection.join("personal/workspaces/loose"), "Loose");
        plugin_manifest(&outside, "Orchestrator");
        std::fs::write(
            collection.join("ktrlr-plugins.yaml"),
            format!("schema: 1\nname: personal\nplugins:\n  - {{name: personal, folder: personal, description: d}}\n  - {{name: lab, folder: lab, description: d}}\n  - {{name: orchestration, path: {}, description: d}}\n", json!(outside)),
        )
        .unwrap();
        std::fs::create_dir_all(&paths.config_home).unwrap();
        std::fs::write(paths.config_home.join("daemon.json"), json!({"plugins": {"collections": [collection]}}).to_string()).unwrap();
        folders = Some((collection.join("lab/workspaces/ops"), outside));
    });
    let (lab, outside) = folders.unwrap();
    (h, lab, outside)
}

fn workspace_keys(conn: &mut Conn) -> Vec<String> {
    let listed = conn.call("workspace.list", json!({"machine": "local"})).unwrap();
    listed["workspaces"].as_array().unwrap().iter().map(|w| w["key"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn plugin_workspaces_list_under_plugin_keys_and_start_chats_in_their_folders() {
    let (h, lab, outside) = plugin_harness();
    let mut conn = h.conn();
    assert_eq!(workspace_keys(&mut conn), ["lab:ops", "orchestration:orchestration", "personal:loose"]);
    let listed = conn.call("workspace.list", json!({"machine": "local"})).unwrap();
    let row = |key: &str| listed["workspaces"].as_array().unwrap().iter().find(|w| w["key"] == key).unwrap().clone();
    assert_eq!((row("lab:ops")["plugin"].as_str(), row("lab:ops")["external"].as_bool()), (Some("lab"), Some(false)));
    assert_eq!((row("personal:loose")["plugin"].as_str(), row("personal:loose")["id"].as_str()), (Some("personal"), Some("local/workspace/personal:loose")));
    let orchestration = row("orchestration:orchestration");
    assert_eq!((orchestration["external"].as_bool(), orchestration["path"].as_str(), orchestration["name"].as_str()), (Some(true), outside.to_str(), Some("Orchestrator")));

    let view = conn.call("session.create", json!({"name": "Run it", "workspace": "local/workspace/orchestration:orchestration"})).unwrap();
    assert_eq!((view["workspace"].as_str(), view["path"].as_str()), (Some("local/workspace/orchestration:orchestration"), outside.to_str()));
    assert!(outside.join(".mcp.json").is_file(), "the agent files are written in the outside folder, as for an external workspace");
    let loose = conn.call("session.create", json!({"name": "Loose one", "workspace": "local/workspace/personal:loose"})).unwrap();
    assert_eq!(loose["workspace"], "local/workspace/personal:loose");
    let shown = conn.call("workspace.show", json!({"workspace": "local/workspace/orchestration:orchestration"})).unwrap();
    assert_eq!(shown["chats"], 1);

    let updated = conn.call("workspace.update", json!({"workspace": "local/workspace/lab:ops", "name": "Lab operations"})).unwrap();
    assert_eq!(updated["name"], "Lab operations");
    assert!(std::fs::read_to_string(lab.join("agent-workspace.yaml")).unwrap().contains("Lab operations"), "a folder plugin's workspace is edited in place");
    let refused = conn.call("workspace.update", json!({"workspace": "local/workspace/orchestration:orchestration", "name": "x"})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("never writes"), "{refused}");
    let unconfirmed = conn.call("workspace.delete", json!({"workspace": "local/workspace/orchestration:orchestration"})).unwrap_err();
    assert!(message(&unconfirmed).contains("folder stays") && message(&unconfirmed).contains("ktrlr-plugins.yaml"), "{unconfirmed}");

    let drive = h.paths.data_home.join("drive/workspaces");
    wait_until("the plugin workspace's Drive project", || drive.join("lab--ops").is_dir() && drive.join("orchestration--orchestration").is_dir() && drive.join("personal--loose").is_dir());

    conn.call("plugin.disable", json!({"plugin": "lab"})).unwrap();
    wait_until("the disabled plugin's workspace to go", || !workspace_keys(&mut conn).contains(&"lab:ops".to_owned()));
    conn.call("plugin.enable", json!({"plugin": "lab"})).unwrap();
    wait_until("the enabled plugin's workspace to come back", || workspace_keys(&mut conn).contains(&"lab:ops".to_owned()));
    plugin_manifest(&lab.parent().unwrap().join("fresh"), "Fresh");
    wait_until("a workspace folder made in a plugin to load", || workspace_keys(&mut conn).contains(&"lab:fresh".to_owned()));
}

/// Hayden's requirement (2026-12-07): plugins and workspaces define MCP servers, a workspace loads its own, its plugin's and another
/// plugin's, and every agent's file lists them. A bad definition in one plugin stays on that plugin and the workspaces that load it.
#[test]
fn plugin_and_workspace_mcp_servers_and_skills_reach_every_agent_and_a_bad_one_stays_in_its_plugin() {
    let h = Harness::start();
    let mut conn = h.conn();
    let collection = team_collection(&h, &mut conn, &["printing", "homelab", "bad", "feed"]);
    for (plugin, skill) in [("printing", "solidcraft-modeling"), ("feed", "agent-feed")] {
        let folder = collection.join(plugin).join("skills").join(skill);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), format!("---\ndescription: {skill}\n---\n")).unwrap();
    }
    std::fs::write(collection.join("bad/skills.yml"), "version: 1\npackages: [nope\n").unwrap();
    let manifest = |plugin: &str, name: &str, text: &str| {
        let folder = collection.join(plugin).join("workspaces").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("agent-workspace.yaml"), text).unwrap();
        folder
    };
    let printing = manifest(
        "printing",
        "3d-printing",
        "version: 6\nname: 3D Printing\ncommand: claude\nskills: [solidcraft-modeling, feed:agent-feed]\nmcps: [solidcraft, homelab:grafana]\nmcp_servers:\n  solidcraft:\n    command: uvx\n    args: [solidcraft@0.53.0, mcp, --allow-path, \"${KTRLR_WORKSPACE_PATH}\"]\n",
    );
    manifest("homelab", "ops", "version: 6\nname: Ops\ncommand: claude\nmcps: [grafana]\n");
    manifest("bad", "broken", "version: 6\nname: Broken\ncommand: claude\nmcps: [oops]\n");
    std::fs::write(collection.join("homelab/plugin.yaml"), "schema: 1\nmcps:\n  grafana:\n    command: uvx\n    args: [mcp-grafana]\n    env: { GRAFANA_TOKEN: \"${KTRLR_INPUT_GRAFANA_TOKEN}\" }\n")
        .unwrap();
    std::fs::write(collection.join("bad/plugin.yaml"), "schema: 1\nmcps:\n  oops: { type: http }\n").unwrap();

    let problems_of = |conn: &mut Conn, key: &str| -> Option<Vec<String>> {
        let listed = conn.call("workspace.list", json!({"machine": "local"})).unwrap();
        let row = listed["workspaces"].as_array().unwrap().iter().find(|w| w["key"] == key)?.clone();
        Some(row["problems"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_owned()).collect())
    };
    wait_until("the bad plugin's workspace to show its server's problem", || problems_of(&mut conn, "bad:broken").is_some_and(|p| p.iter().any(|p| p.contains("http requires url"))));
    assert_eq!(problems_of(&mut conn, "printing:3d-printing"), Some(Vec::new()));
    assert_eq!(problems_of(&mut conn, "homelab:ops"), Some(Vec::new()));
    wait_until("the bad server to be a problem of its plugin", || plugin_problems(&mut conn, "bad").contains(&("piece".to_owned(), "mcp:oops".to_owned())));
    wait_until("the bad skills.yml to be a problem of its plugin", || plugin_problems(&mut conn, "bad").contains(&("piece".to_owned(), "skills:skills.yml".to_owned())));
    assert!(plugin_problems(&mut conn, "homelab").is_empty() && plugin_problems(&mut conn, "printing").is_empty());

    conn.call("session.create", json!({"name": "Print", "workspace": "local/workspace/printing:3d-printing"})).unwrap();
    let json_servers = |file: &str| -> Vec<String> {
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(printing.join(file)).unwrap()).unwrap();
        parsed["mcpServers"].as_object().unwrap().keys().cloned().collect()
    };
    assert_eq!(json_servers(".mcp.json"), ["grafana", "solidcraft"]);
    assert_eq!(json_servers(".pi/mcp.json"), ["grafana", "solidcraft"]);
    for skill in ["solidcraft-modeling", "agent-feed"] {
        assert!(printing.join(".claude/skills").join(skill).join("SKILL.md").is_file() && printing.join(".agents/skills").join(skill).join("SKILL.md").is_file(), "{skill} installs from its plugin");
    }
    let codex = std::fs::read_to_string(printing.join(".codex/config.toml")).unwrap();
    assert!(codex.contains("[mcp_servers.grafana]") && codex.contains("[mcp_servers.solidcraft]"), "{codex}");
    let claude = std::fs::read_to_string(printing.join(".mcp.json")).unwrap();
    assert!(claude.contains("${KTRLR_WORKSPACE_PATH}") && !claude.contains(printing.to_str().unwrap()), "a path goes in as a reference: {claude}");

    // Fixing the plugin's file clears its problems live.
    std::fs::write(collection.join("bad/plugin.yaml"), "schema: 1\nmcps:\n  oops: { type: http, url: \"https://example.com/mcp\" }\n").unwrap();
    wait_until("the fixed server to load", || problems_of(&mut conn, "bad:broken") == Some(Vec::new()));
    wait_until("the plugin's problem to clear", || !plugin_problems(&mut conn, "bad").iter().any(|(_, piece)| piece == "mcp:oops"));

    // Switching the other plugin off makes its server unavailable to the workspace that names it, with a problem there only.
    conn.call("plugin.disable", json!({"plugin": "homelab"})).unwrap();
    wait_until("the cross-plugin server to be unavailable", || {
        problems_of(&mut conn, "printing:3d-printing").is_some_and(|p| p.iter().any(|p| p.contains("\"homelab:grafana\" is not available here")))
    });
}

/// The pull request diff of the review checkout as GitHub would serve it, with keep.txt cut to its first three lines: line 5 is a row of
/// the branch diff but not of this pull request's.
const PUBLISH_PR_DIFF: &str = "diff --git a/blob.bin b/blob.bin
new file mode 100644
index 0000000..e69de29
Binary files /dev/null and b/blob.bin differ
diff --git a/keep.txt b/keep.txt
index 1..2 100644
--- a/keep.txt
+++ b/keep.txt
@@ -1,3 +1,3 @@
 one
-two
+TWO
 three
diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..2
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+a
+b
";

/// A §gh§ for the pull request 7 of hay-kot/ktrlr that serves §pr-head§ as its head and §pr.diff§ as its diff, and logs each call's arguments
/// and stdin to §gh-log§ after it has read them. §no-pr§ makes the list of pull requests empty, §events-fail§ makes the submit call fail.
/// The daemon's own pull request poll (§api -i graphql§) is refused without a log line.
fn publishing_gh(h: &Harness, pr_head: &str) {
    let dir = &h.paths.data_home;
    std::fs::write(dir.join("pr-head"), pr_head).unwrap();
    std::fs::write(dir.join("pr.diff"), PUBLISH_PR_DIFF).unwrap();
    let script = r##"#!/bin/sh
d=$(dirname "$0")
[ "$GH_PROMPT_DISABLED" = 1 ] || exit 1
[ "$2" = "-i" ] && exit 1
input=""
for a in "$@"; do
  last=$a
  [ "$a" = "-" ] && input=$(cat)
done
printf 'ARGS %s\n' "$*" >> "$d/gh-log"
[ -n "$input" ] && printf 'STDIN %s\n' "$input" >> "$d/gh-log"
review=https://github.com/hay-kot/ktrlr/pull/7#pullrequestreview-501
case "$last" in
  graphql) echo '{"data":{"addPullRequestReviewThread":{"thread":{"id":"PRRT_file"}}}}';;
  repos/hay-kot/ktrlr/pulls?head=*)
    if [ -f "$d/no-pr" ]; then echo '[]'; else
      printf '[{"number":7,"html_url":"https://github.com/hay-kot/ktrlr/pull/7","node_id":"PR_7","head":{"sha":"%s"},"base":{"ref":"main","sha":"0000"}}]\n' "$(cat "$d/pr-head")"
    fi;;
  repos/hay-kot/ktrlr/pulls/7) cat "$d/pr.diff";;
  repos/hay-kot/ktrlr/pulls/7/reviews) printf '{"id":501,"node_id":"PRR_501","html_url":"%s"}\n' "$review";;
  repos/hay-kot/ktrlr/pulls/7/reviews/501/events)
    if [ -f "$d/events-fail" ]; then
      echo '{"message":"Unprocessable Entity","errors":["Review cannot be submitted"]}'
      echo 'gh: Unprocessable Entity (HTTP 422)' >&2
      exit 1
    fi
    printf '{"id":501,"html_url":"%s"}\n' "$review";;
  repos/hay-kot/ktrlr/pulls/7/reviews/501) ;;
  *) echo "unexpected call: $*" >&2; exit 1;;
esac
"##;
    executable(&dir.join("fake-gh"), script);
}

fn gh_calls(h: &Harness) -> Vec<String> {
    let log = std::fs::read_to_string(h.paths.data_home.join("gh-log")).unwrap_or_default();
    log.lines().filter_map(|line| line.strip_prefix("ARGS ")).map(str::to_owned).collect()
}

/// The stdin of each call, in the order of the calls that had one.
fn gh_stdin(h: &Harness) -> Vec<Value> {
    let log = std::fs::read_to_string(h.paths.data_home.join("gh-log")).unwrap_or_default();
    log.lines().filter_map(|line| line.strip_prefix("STDIN ")).map(|body| serde_json::from_str(body).unwrap()).collect()
}

fn not_a_read(calls: &[String]) -> Vec<&String> {
    calls.iter().filter(|call| !call.contains("--method GET")).collect()
}

struct Publishing {
    id: String,
    inline_one: String,
    inline_run: String,
    file: String,
    overall: String,
    outside: String,
    reply: String,
    agent: String,
}

/// A session with a person's draft of six comments (two inline, a file, the changes as a whole, one on a row the pull request does not
/// show, a reply to the agent's comment) and an agent's comment on keep.txt line 2.
fn publishing_session(h: &Harness, conn: &mut Conn) -> Publishing {
    let id = reviewed_session(h, conn);
    let put =
        conn.call("review.put", json!({"session": id, "author": "claude", "agent": "claude", "comments": [{"path": "keep.txt", "start_line": 2, "severity": "issue", "text": "why TWO?"}]})).unwrap();
    let agent = put["comments"][0]["id"].as_str().unwrap().to_owned();
    let mut add = |body: Value| {
        let mut body = body;
        body["session"] = json!(id);
        let state = conn.call("review.comment", body).unwrap();
        state["draft"]["comments"].as_array().unwrap().last().unwrap()["id"].as_str().unwrap().to_owned()
    };
    Publishing {
        inline_one: add(json!({"path": "keep.txt", "start_line": 2, "text": "keep the case"})),
        inline_run: add(json!({"path": "keep.txt", "start_line": 1, "end_line": 2, "text": "this block"})),
        file: add(json!({"kind": "file", "path": "new.txt", "text": "needs a test"})),
        overall: add(json!({"kind": "review", "text": "nice work"})),
        outside: add(json!({"path": "keep.txt", "start_line": 5, "text": "last line"})),
        reply: add(json!({"parent": agent, "text": "agreed"})),
        agent,
        id,
    }
}

fn head_of(folder: &str, rev: &str) -> String {
    let out = Command::new("git").arg("-C").arg(folder).args(["rev-parse", rev]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn session_folder(conn: &mut Conn, id: &str) -> String {
    conn.call("session.show", json!({"session": id})).unwrap()["path"].as_str().unwrap().to_owned()
}

#[test]
fn review_publish_refuses_a_remote_that_is_not_on_github() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut cfg = config_sub(&h);
    let folder = review_checkout(&h);
    git(Path::new(&folder), &["remote", "set-url", "origin", "git@code.example.com:o/r.git"]);
    let id = create_id(&mut conn, json!({"name": "elsewhere", "path": folder}));
    let unknown = conn.call("review.publish", json!({"session": id, "dry_run": true})).unwrap_err();
    assert_eq!(kind(&unknown), "unsupported", "{unknown}");
    set_config(&h, &mut cfg, json!({"forges": {"code.example.com": "gitea"}}));
    let gitea = conn.call("review.publish", json!({"session": id, "dry_run": true})).unwrap_err();
    assert_eq!(kind(&gitea), "unsupported", "{gitea}");
    assert!(gitea["message"].as_str().unwrap().starts_with("posting a review needs a GitHub PR; "), "{gitea}");
}

#[test]
fn review_publish_without_an_open_pull_request_is_not_found() {
    let h = Harness::start();
    let mut conn = h.conn();
    let github = reviewed_session(&h, &mut conn);
    publishing_gh(&h, "abc");
    std::fs::write(h.paths.data_home.join("no-pr"), "").unwrap();
    let none = conn.call("review.publish", json!({"session": github, "dry_run": true})).unwrap_err();
    assert_eq!(kind(&none), "not_found", "{none}");
    assert_eq!(none["data"]["hint"], "push the branch and open a pull request first");
    assert!(none["message"].as_str().unwrap().contains("feature"), "{none}");
    assert_eq!(not_a_read(&gh_calls(&h)), Vec::<&String>::new());
}

#[test]
fn a_dry_run_answers_the_exact_requests_and_posts_nothing() {
    let h = Harness::start();
    let mut conn = h.conn();
    let p = publishing_session(&h, &mut conn);
    let folder = session_folder(&mut conn, &p.id);
    let (head, base) = (head_of(&folder, "HEAD"), head_of(&folder, "HEAD~1"));
    publishing_gh(&h, &base);

    let out = conn.call("review.publish", json!({"session": p.id, "dry_run": true})).unwrap();
    assert_eq!(out["pr"], json!({"number": 7, "url": "https://github.com/hay-kot/ktrlr/pull/7", "host": "github.com", "repo": "hay-kot/ktrlr", "base_ref": "main", "head_sha": base}), "{out}");
    assert_eq!((out["local_head"].as_str(), out["unpushed"].as_u64(), out["head_differs"].as_bool()), (Some(head.as_str()), Some(1), Some(true)), "{out}");
    assert_eq!(
        out["inline"],
        json!([
            {"comment": p.inline_one, "path": "keep.txt", "line": 2, "side": "RIGHT"},
            {"comment": p.inline_run, "path": "keep.txt", "line": 2, "side": "RIGHT", "start_line": 1, "start_side": "RIGHT"},
        ]),
        "{out}"
    );
    assert_eq!(out["files"], json!([{"comment": p.file, "path": "new.txt"}]));
    assert_eq!(out["outside"], json!([{"comment": p.outside, "path": "keep.txt", "start_line": 5, "end_line": 5, "reason": "not_in_diff"}]));
    assert_eq!(out["skipped"], json!([{"comment": p.reply, "reason": "reply"}]));
    assert_eq!(out["in_body"], json!([p.overall]), "the comment on the change as a whole goes in the body");
    assert_eq!(out["posted_before"], json!([]));
    let body = "nice work\n\n### Comments outside the diff\n\n**keep.txt** (line 5)\n\n```diff\n five\n```\n\nlast line";
    assert_eq!((out["body"].as_str(), out["event"].as_str(), out["dry_run"].as_bool(), out["review_url"].clone()), (Some(body), Some("comment"), Some(true), Value::Null));
    assert_eq!((out["machine"].as_str(), out["session"].as_str()), (Some("local"), Some(p.id.as_str())));
    assert_eq!(
        out["requests"],
        json!([
            {"method": "POST", "endpoint": "repos/hay-kot/ktrlr/pulls/7/reviews", "body": {"commit_id": base, "body": body, "comments": [
                {"path": "keep.txt", "body": "keep the case", "line": 2, "side": "RIGHT"},
                {"path": "keep.txt", "body": "this block", "line": 2, "side": "RIGHT", "start_line": 1, "start_side": "RIGHT"},
            ]}},
            {"method": "POST", "endpoint": "graphql", "body": {
                "query": "mutation($input: AddPullRequestReviewThreadInput!) { addPullRequestReviewThread(input: $input) { thread { id } } }",
                "variables": {"input": {"pullRequestReviewId": "<review node id>", "path": "new.txt", "body": "needs a test", "subjectType": "FILE"}},
            }},
            {"method": "POST", "endpoint": "repos/hay-kot/ktrlr/pulls/7/reviews/<review id>/events", "body": {"event": "COMMENT", "body": body}},
        ])
    );

    let pending = conn.call("review.publish", json!({"session": p.id, "dry_run": true, "event": "pending", "body": "WIP"})).unwrap();
    assert_eq!(pending["requests"].as_array().unwrap().len(), 2, "a pending review is never submitted: {pending}");
    assert!(pending["body"].as_str().unwrap().starts_with("WIP\n\nnice work\n\n"), "{pending}");

    let calls = gh_calls(&h);
    assert_eq!(calls.len(), 4, "two reads for each dry run: {calls:?}");
    assert_eq!(not_a_read(&calls), Vec::<&String>::new(), "a dry run makes no write call");
    assert!(calls[0].ends_with("repos/hay-kot/ktrlr/pulls?head=hay-kot:feature&state=open") && calls[0].contains("--hostname github.com"), "{calls:?}");
    assert!(calls[1].contains("-H Accept: application/vnd.github.diff") && calls[1].ends_with("repos/hay-kot/ktrlr/pulls/7"), "{calls:?}");

    let approval = conn.call("review.publish", json!({"session": p.id, "comments": [], "event": "approve", "dry_run": true})).unwrap();
    assert!(approval["inline"] == json!([]) && approval["files"] == json!([]) && approval["outside"] == json!([]), "an empty list names no comment: {approval}");
    assert_eq!(approval["requests"][0]["body"]["comments"], json!([]), "{approval}");
    assert_eq!(approval["requests"][1]["body"]["event"], "APPROVE", "{approval}");
}

#[test]
fn a_post_creates_the_review_adds_file_threads_submits_and_never_repeats_a_comment() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["reviews"]})).unwrap();
    let p = publishing_session(&h, &mut conn);
    let folder = session_folder(&mut conn, &p.id);
    publishing_gh(&h, &head_of(&folder, "HEAD"));

    let out = conn.call("review.publish", json!({"session": p.id, "event": "request_changes", "body": "Please look"})).unwrap();
    assert_eq!((out["head_differs"].as_bool(), out["unpushed"].as_u64(), out["dry_run"].as_bool()), (Some(false), Some(0), Some(false)), "{out}");
    assert_eq!(out["review_url"], "https://github.com/hay-kot/ktrlr/pull/7#pullrequestreview-501");
    sub.event_matching(|kind, data| kind == "review.changed" && data["session"] == json!(p.id));
    let calls = gh_calls(&h);
    assert_eq!(calls.len(), 5, "{calls:?}");
    let writes: Vec<&str> = not_a_read(&calls).iter().map(|call| call.as_str()).collect();
    assert_eq!(
        writes,
        vec![
            "api --hostname github.com --method POST --input - repos/hay-kot/ktrlr/pulls/7/reviews",
            "api --hostname github.com --method POST --input - graphql",
            "api --hostname github.com --method POST --input - repos/hay-kot/ktrlr/pulls/7/reviews/501/events",
        ]
    );
    let sent = gh_stdin(&h);
    assert_eq!(sent[0]["body"].as_str().unwrap().split("\n\n").next(), Some("Please look"));
    assert_eq!(sent[0]["comments"].as_array().unwrap().len(), 2);
    assert_eq!(sent[1]["variables"]["input"]["pullRequestReviewId"], "PRR_501", "the thread joins the review the first call made");
    assert_eq!(sent[2]["event"], "REQUEST_CHANGES");
    assert_eq!(json!(sent), json!(out["requests"].as_array().unwrap().iter().map(|r| r["body"].clone()).collect::<Vec<_>>()), "the answer lists what went out");
    assert_eq!(out["requests"][2]["endpoint"], "repos/hay-kot/ktrlr/pulls/7/reviews/501/events");

    // Everything of the draft that could go has gone: only the reply is left, and a reply never goes.
    let again = conn.call("review.publish", json!({"session": p.id})).unwrap_err();
    assert_eq!((kind(&again), again["message"].as_str()), ("invalid", Some("nothing to post")), "{again}");
    assert_eq!(again["data"]["hint"], "5 comment(s) are on pull request #7 already; a reply never goes to GitHub");
    let only_a_reply = conn.call("review.publish", json!({"session": p.id, "comments": [p.reply], "dry_run": true})).unwrap_err();
    assert_eq!(only_a_reply["data"]["hint"], "a reply never goes to GitHub", "{only_a_reply}");
    assert_eq!(not_a_read(&gh_calls(&h)).len(), 3, "the refused calls only read the pull request and its diff");

    // The agent's comment goes only when named, and says who wrote it.
    let named = conn.call("review.publish", json!({"session": p.id, "comments": [p.agent]})).unwrap();
    assert_eq!(named["posted_before"], json!([]));
    assert_eq!(named["inline"], json!([{"comment": p.agent, "path": "keep.txt", "line": 2, "side": "RIGHT"}]));
    assert_eq!(gh_stdin(&h).last().unwrap()["body"], "See inline comments.", "no verdict needs no words but a comment does");
    assert!(gh_stdin(&h).iter().any(|body| body["comments"][0]["body"] == "claude (issue): why TWO?"), "{:?}", gh_stdin(&h));
    let repeated = conn.call("review.publish", json!({"session": p.id, "comments": [p.agent.clone(), p.agent.clone()]})).unwrap_err();
    assert_eq!(repeated["data"]["hint"], "1 comment(s) are on pull request #7 already", "a repeated id counts once: {repeated}");

    // A comment written after the post is the only one the next default post sends, in a new review.
    let state = conn.call("review.comment", json!({"session": p.id, "path": "new.txt", "start_line": 2, "text": "second line"})).unwrap();
    let fresh = state["draft"]["comments"].as_array().unwrap().last().unwrap()["id"].as_str().unwrap().to_owned();
    let next = conn.call("review.publish", json!({"session": p.id, "dry_run": true})).unwrap();
    assert_eq!(next["inline"], json!([{"comment": fresh, "path": "new.txt", "line": 2, "side": "RIGHT"}]), "{next}");
    assert_eq!(next["posted_before"].as_array().unwrap().len(), 5);
    assert!(next["posted_before"].as_array().unwrap().contains(&json!(p.overall)), "a comment that went in the body is posted too: {next}");
    let kept = conn.call("review.state", json!({"session": p.id})).unwrap();
    assert!(kept["draft"]["comments"].as_array().unwrap().iter().all(|c| c["status"] == "open"), "posting leaves the comments as they were: {kept}");
}

#[test]
fn a_failed_submit_deletes_the_pending_review_and_records_nothing() {
    let h = Harness::start();
    let mut conn = h.conn();
    let p = publishing_session(&h, &mut conn);
    let folder = session_folder(&mut conn, &p.id);
    publishing_gh(&h, &head_of(&folder, "HEAD"));
    std::fs::write(h.paths.data_home.join("events-fail"), "").unwrap();

    let failed = conn.call("review.publish", json!({"session": p.id})).unwrap_err();
    assert_eq!(kind(&failed), "unavailable", "{failed}");
    let message = failed["message"].as_str().unwrap();
    assert!(message.contains("submit the review") && message.contains("Review cannot be submitted"), "{message}");
    assert_eq!(failed["data"]["detail"]["step"], "submit the review");
    let calls = gh_calls(&h);
    assert_eq!(calls.last().map(String::as_str), Some("api --hostname github.com --method DELETE repos/hay-kot/ktrlr/pulls/7/reviews/501"), "{calls:?}");

    std::fs::remove_file(h.paths.data_home.join("events-fail")).unwrap();
    let retried = conn.call("review.publish", json!({"session": p.id, "dry_run": true})).unwrap();
    assert_eq!(retried["posted_before"], json!([]), "a failed post records no comment");
    assert_eq!(retried["inline"].as_array().unwrap().len(), 2);
}

fn executable(path: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path.to_owned()
}

/// Slice 9's done-when: Hayden's feed and printing work as plugins. Feed brings `ktrl-feed` on PATH and the `agent-feed` skill;
/// printing brings a 3D Printing workspace with its own SolidCraft server, its skills, and feed's skill and command.
#[test]
fn feed_and_printing_work_as_plugins_with_their_skills_servers_and_bin_on_path() {
    let h = Harness::start();
    let mut conn = h.conn();
    let team = team_collection(&h, &mut conn, &["feed", "printing"]);
    let feed = team.join("feed");
    executable(&feed.join("bin/ktrl-feed"), "#!/bin/sh\necho '[{\"id\": \"c1\", \"title\": \"Card from ktrl-feed\"}]'\n");
    executable(&feed.join("bin/helper"), "#!/bin/sh\n");
    std::fs::create_dir_all(feed.join("skills/agent-feed")).unwrap();
    std::fs::write(feed.join("skills/agent-feed/SKILL.md"), "---\ndescription: Post cards with ktrl-feed.\n---\n").unwrap();
    std::fs::write(feed.join("plugin.yaml"), "schema: 1\nbin: [bin/ktrl-feed]\ninboxes:\n  - { key: cards, title: Cards }\n").unwrap();
    std::fs::write(
        feed.join("workflows/cards.yaml"),
        "name: Cards\nnodes:\n  - id: source\n    type: exec\n    command: ktrl-feed\n    timeout: 5s\n  - { id: cards, type: deliver, inbox: $inbox.cards }\nwires:\n  - { from: source, to: cards }\n",
    )
    .unwrap();

    let printing = team.join("printing");
    let workspace = printing.join("workspaces/3d-printing");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        workspace.join("agent-workspace.yaml"),
        "version: 6\nname: 3D Printing\ncommand: claude\nmcps: [solidcraft]\nmcp_servers:\n  solidcraft:\n    command: uvx\n    args: [solidcraft@0.53.0, mcp, --compact, --allow-path, \"${KTRLR_WORKSPACE_PATH}\"]\nskills: [solidcraft, feed:agent-feed]\n",
    )
    .unwrap();
    std::fs::write(printing.join("skills.yml"), "version: 1\npackages:\n  solidcraft:\n    include: [\"solidcraft-*\"]\n").unwrap();
    for skill in ["solidcraft-modeling", "solidcraft-editing"] {
        std::fs::create_dir_all(printing.join("skills").join(skill)).unwrap();
        std::fs::write(printing.join("skills").join(skill).join("SKILL.md"), format!("---\ndescription: {skill}\n---\n")).unwrap();
    }

    // Feed's workflow runs ktrl-feed by its bare name.
    wait_until("feed's workflow to load", || job_row_maybe(&mut conn, "workflow:feed:cards").is_some());
    conn.call("plugin_job.set", json!({"job": "workflow:feed:cards", "on": true})).unwrap();
    let cards = || -> Option<String> {
        let (inboxes, _) = inbox_rows(&mut h.conn());
        inboxes.iter().find(|row| row["title"] == "Cards").map(|row| row["id"].as_str().unwrap().to_owned())
    };
    wait_until("feed's Cards inbox", || cards().is_some());
    let cards = cards().unwrap();
    wait_until("ktrl-feed to run from PATH", || item_titles(&mut conn, &cards).contains(&"Card from ktrl-feed".to_owned()));
    let links = h.paths.data_home.join("plugin-bin/feed");
    assert_eq!(std::fs::read_link(links.join("ktrl-feed")).unwrap(), feed.join("bin/ktrl-feed"));
    assert!(!links.join("helper").exists(), "only listed files go on PATH");

    // A chat in printing's workspace gets its skills, its own server and feed's command.
    // Its folder was written after the plugin loaded: under load the workspace watcher can take a while to see it.
    wait_until("printing's workspace to load", || conn.call("workspace.list", json!({})).unwrap().to_string().contains("printing:3d-printing"));
    conn.call("session.create", json!({"name": "Print a bracket", "workspace": "local/workspace/printing:3d-printing"})).unwrap();
    for skill in ["agent-feed", "solidcraft-editing", "solidcraft-modeling"] {
        assert!(workspace.join(".claude/skills").join(skill).join("SKILL.md").is_file(), "{skill}");
    }
    let mcp = std::fs::read_to_string(workspace.join(".mcp.json")).unwrap();
    assert!(mcp.contains("solidcraft@0.53.0") && mcp.contains("${KTRLR_WORKSPACE_PATH}"), "{mcp}");
    let agent = chat_terminals(&h).into_iter().last().expect("the chat's agent terminal");
    let env = h.fake.core.lock().unwrap().env[&agent.address].clone();
    let path = env.get("PATH").expect("the chat's PATH");
    assert!(std::env::split_paths(path).next() == Some(links.clone()), "feed's links come first on PATH: {path}");
    assert_eq!(std::fs::canonicalize(&env["KTRLR_WORKSPACE_PATH"]).unwrap(), std::fs::canonicalize(&workspace).unwrap());
    for file in files_under(&printing) {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(!text.contains(&h.dir.path().to_string_lossy().into_owned()), "{} holds a machine path", file.display());
    }

    // Dropping the entry takes the command off PATH at the next start.
    std::fs::write(feed.join("plugin.yaml"), "schema: 1\ninboxes:\n  - { key: cards, title: Cards }\n").unwrap();
    wait_until("the bin list to reload", || {
        let shown = conn.call("plugin.show", json!({"plugin": "feed"})).unwrap();
        shown["manifest"].get("bin").is_none()
    });
    conn.call("workflow.refresh", json!({"inbox": cards})).unwrap();
    wait_until("the links folder to go", || !links.exists());
}

/// A home shaped like a real one from before plugins: a root with two workspaces and `external-workspaces.yml` listing an
/// orchestrator folder and two folders both named `gtm`, with chats, a schedule's state, tags and memories kept under their paths.
struct OldHome {
    root: PathBuf,
    orchestrator: String,
    recipinned_gtm: String,
    ktrlr_gtm: String,
}

fn old_home(paths: &Paths, store: &mut sessions::SessionStore) -> OldHome {
    let base = std::fs::canonicalize(paths.config_home.parent().unwrap()).unwrap().join("home");
    let root = base.join("Ktrlr/Personal/workspaces");
    workspace_folder(&root, "3d-printing", "3D Printing");
    workspace_folder(&root, "ktrlr", "Ktrlr");
    let orchestrator = base.join("Hive/Shared/ktrlr-orchestrator");
    workspace_folder(orchestrator.parent().unwrap(), "ktrlr-orchestrator", "Orchestrator");
    workspace_folder(&base.join("code/repos/ktrlr/workspaces"), "gtm", "Ktrlr GTM");
    let recipinned = base.join("code/repos/recipinned/workspaces/gtm");
    std::fs::create_dir_all(&recipinned).unwrap();
    std::fs::write(recipinned.join("agent-workspace.yaml"), "version: 6\nname: Recipinned GTM\ncommand: claude {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}\nschedules:\n  - id: product-scout\n    cron: \"0 9 * * 1\"\n    prompt: scout\n    on_missed: skip\n").unwrap();
    let (orchestrator, ktrlr_gtm, recipinned_gtm) =
        (orchestrator.to_string_lossy().into_owned(), base.join("code/repos/ktrlr/workspaces/gtm").to_string_lossy().into_owned(), recipinned.to_string_lossy().into_owned());
    std::fs::write(
        root.join("external-workspaces.yml"),
        format!("# Agent workspaces that live outside this root.\nworkspaces:\n  - {ktrlr_gtm}\n  - {orchestrator}\n  - {recipinned_gtm}\n  - rel/path\n"),
    )
    .unwrap();
    std::fs::create_dir_all(&paths.config_home).unwrap();
    let external = json!({ orchestrator.clone(): {"command": "codex"}, "gtm": {"command": "pi"} });
    std::fs::write(paths.config_home.join("daemon.json"), json!({"agent_workspaces": {"root": root, "external": external}}).to_string()).unwrap();

    let chat = |id: &str, workspace: &str, path: &str| {
        let mut s = sessions::new_session(id.into(), id.into(), path.into(), String::new(), false, Default::default(), sessions::Timestamp(1));
        s.kind = sessions::Kind::Chat;
        s.workspace = Some(workspace.into());
        s
    };
    for id in ["s-orch1", "s-orch2", "s-orch3"] {
        store.save(&chat(id, &orchestrator, &orchestrator)).unwrap();
    }
    let mut ended = chat("s-ktrlr", "ktrlr", &root.join("ktrlr").to_string_lossy());
    ended.state = sessions::State::Stopped;
    store.save(&ended).unwrap();
    store.save_schedule_state(&sessions::ScheduleState::new("local", &recipinned_gtm, "product-scout", 1_796_000_000)).unwrap();
    // The job switch an earlier start gave the schedule, under its path key, which belongs to no plugin.
    std::fs::write(paths.config_home.join("plugins.json"), json!({"jobs": { format!("schedule:{recipinned_gtm}#product-scout"): true }}).to_string()).unwrap();
    store.set_item_tags(("local", sessions::ItemKind::Workspace, &orchestrator), &["project/ktrlr".to_owned()]).unwrap();
    store.set_item_tags(("local", sessions::ItemKind::Schedule, &format!("{recipinned_gtm}#product-scout")), &["growth".to_owned()]).unwrap();

    let mut memories = memories::MemoryStore::open(&paths.data_home.join("memories.db")).unwrap();
    for (scope, title) in [(format!("workspace/{orchestrator}"), "Orchestrator rule"), ("workspace/ktrlr".to_owned(), "Root rule")] {
        let new = memories::NewMemory {
            scope,
            title: title.into(),
            body: "Keep it.".into(),
            kind: "hazard".into(),
            status: String::new(),
            paths: Vec::new(),
            tags: Vec::new(),
            cites: Vec::new(),
            links: Vec::new(),
            author: memories::Author { kind: memories::AuthorKind::Human, agent: String::new(), session: String::new(), user: "me".into() },
            visibility: memories::Visibility::Shared,
            props: Default::default(),
        };
        memories.add(new, None).unwrap();
    }
    OldHome { root, orchestrator, recipinned_gtm, ktrlr_gtm }
}

fn migration_backups(h: &Harness) -> Vec<PathBuf> {
    std::fs::read_dir(h.paths.data_home.join("migrations")).unwrap().map(|e| e.unwrap().path()).collect()
}

#[test]
fn external_workspaces_move_into_plugin_entries_with_their_chats_schedules_tags_and_memories() {
    let mut home = None;
    let h = Harness::start_seeded(|paths, store| home = Some(old_home(paths, store)));
    let OldHome { root, orchestrator, recipinned_gtm, ktrlr_gtm } = home.unwrap();
    let mut conn = h.conn();

    let mut keys = workspace_keys(&mut conn);
    keys.sort();
    assert_eq!(keys, ["ktrlr-gtm:ktrlr-gtm", "ktrlr-orchestrator:ktrlr-orchestrator", "personal:3d-printing", "personal:ktrlr", "recipinned-gtm:recipinned-gtm"]);
    assert!(!root.join("external-workspaces.yml").exists(), "the file goes once the index lists its folders");

    let listed = conn.call("plugin.list", json!({})).unwrap();
    let collections = conn.call("plugin_collection.list", json!({})).unwrap();
    let own = collections["collections"].as_array().unwrap().iter().find(|c| c["own"] == true).unwrap_or_else(|| panic!("{collections}"))["path"].as_str().unwrap().to_owned();
    let index = std::fs::read_to_string(Path::new(&own).join("ktrlr-plugins.yaml")).unwrap();
    for (name, path) in [("ktrlr-gtm", &ktrlr_gtm), ("ktrlr-orchestrator", &orchestrator), ("recipinned-gtm", &recipinned_gtm)] {
        assert!(index.contains(&format!("name: \"{name}\"")) && index.contains(path.as_str()), "{name} is listed with its path in {own}:\n{index}\n{collections}");
        let row = listed["plugins"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap_or_else(|| panic!("{name} in {listed}"));
        assert_eq!(row["enabled"], true, "a folder that ran here stays on here: {row}");
    }

    let orch = conn.call("workspace.show", json!({"workspace": "local/workspace/ktrlr-orchestrator:ktrlr-orchestrator"})).unwrap();
    assert_eq!((orch["chats"].as_u64(), orch["permission"].as_str(), orch["tags"].clone()), (Some(3), Some("ask"), json!(["project/ktrlr"])), "{orch}");
    let ktrlr = conn.call("workspace.show", json!({"workspace": "local/workspace/personal:ktrlr"})).unwrap();
    assert_eq!(ktrlr["chats"].as_u64(), Some(1), "a root workspace keeps its chats under its new key");

    let db = rusqlite::Connection::open(h.paths.data_home.join("sessions.db")).unwrap();
    let scout: Vec<(String, String)> =
        db.prepare("SELECT workspace, schedule_id FROM schedule_state").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(scout, [("recipinned-gtm:recipinned-gtm".to_owned(), "product-scout".to_owned())]);
    let tags: Vec<String> =
        db.prepare("SELECT target FROM item_tags WHERE kind IN ('workspace', 'schedule') ORDER BY target").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(tags, ["ktrlr-orchestrator:ktrlr-orchestrator", "recipinned-gtm:recipinned-gtm#product-scout"]);
    let chats: i64 = db.query_row("SELECT COUNT(*) FROM sessions WHERE workspace = ?1 AND path = ?2", ["ktrlr-orchestrator:ktrlr-orchestrator", orchestrator.as_str()], |r| r.get(0)).unwrap();
    assert_eq!(chats, 3, "the chats keep their folder");

    let scope = |conn: &mut Conn, scope: &str| {
        conn.call("memory.list", json!({"scope": scope})).unwrap()["memories"].as_array().unwrap().iter().map(|m| m["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(scope(&mut conn, "workspace/ktrlr-orchestrator:ktrlr-orchestrator"), ["Orchestrator rule"]);
    assert_eq!(scope(&mut conn, "workspace/personal:ktrlr"), ["Root rule"]);

    let daemon_json: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.config_home.join("daemon.json")).unwrap()).unwrap();
    assert_eq!(daemon_json["agent_workspaces"], json!({}), "the commands and the root key moved out");
    let switches: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.config_home.join("plugins.json")).unwrap()).unwrap();
    assert_eq!(switches["plugins"]["recipinned-gtm"]["jobs"], json!({"schedule:recipinned-gtm:recipinned-gtm#product-scout": true}), "the schedule keeps running here: {switches}");
    assert_eq!(switches["jobs"], json!({}), "{switches}");
    let shown = conn.call("workspace.show", json!({"workspace": "local/workspace/recipinned-gtm:recipinned-gtm"})).unwrap();
    assert_eq!(shown["problems"], json!([]), "{shown}");
    wait_until("the scheduler to list product-scout", || !conn.call("schedule.list", json!({})).unwrap()["schedules"].as_array().unwrap().is_empty());
    let scout = schedule_row(&mut conn, "product-scout");
    assert_eq!((scout["workspace"].as_str(), scout["on"].as_bool()), (Some("local/workspace/recipinned-gtm:recipinned-gtm"), Some(true)), "{scout}");
    assert_eq!((switches.get("overrides"), daemon_json.get("agents")), (None, None), "this machine's commands are dropped, and two agents make no default: {switches} {daemon_json}");

    let backups = migration_backups(&h);
    let [backup] = backups.iter().filter(|folder| folder.to_string_lossy().ends_with("plugins-workspaces")).collect::<Vec<_>>()[..] else { panic!("one external-workspaces backup: {backups:?}") };
    for file in ["external-workspaces.yml", "daemon.json", "plugins.json", "ktrlr-plugins.yaml", "sessions.db", "memories.db", "migration.json"] {
        assert!(backup.join(file).is_file(), "the backup has {file}");
    }
    let old: i64 = rusqlite::Connection::open(backup.join("sessions.db")).unwrap().query_row("SELECT COUNT(*) FROM sessions WHERE workspace = ?1", [orchestrator.as_str()], |r| r.get(0)).unwrap();
    assert_eq!(old, 3, "the copy is from before the move");
    let marker = std::fs::read_to_string(backup.join("migration.json")).unwrap();
    assert!(marker.contains("rel/path") && marker.contains("moved_keys"), "{marker}");
    let marker: Value = serde_json::from_str(&marker).unwrap();
    let dropped = marker["done"]["dropped_command_overrides"].as_array().unwrap();
    assert!(dropped.contains(&json!({"workspace": orchestrator, "command": "codex"})) && dropped.contains(&json!({"workspace": "gtm", "command": "pi"})), "what the commands said is kept: {marker}");
}

/// Phase 3 of the agent drivers (t-j142p9rx, approval #313): a version 7 workspace names no agent, so this machine's command
/// for a workspace goes. What it said is kept in the migration's report, and the one agent they all ran becomes the default.
#[test]
fn command_overrides_are_dropped_with_a_report_and_their_one_agent_becomes_the_default() {
    let h = Harness::start_seeded(|paths, _| {
        std::fs::create_dir_all(&paths.config_home).unwrap();
        let overrides = json!({"personal:home": {"command": "codex --dangerously-bypass-approvals-and-sandbox"}, "personal:notes": {"command": "codex"}});
        std::fs::write(paths.config_home.join("plugins.json"), json!({"plugins": {"lab": {"enabled": false}}, "overrides": overrides}).to_string()).unwrap();
    });
    let read = |file: &str| -> Value { serde_json::from_str(&std::fs::read_to_string(h.paths.config_home.join(file)).unwrap()).unwrap() };
    let switches = read("plugins.json");
    assert_eq!((switches.get("overrides"), &switches["plugins"]["lab"]["enabled"]), (None, &json!(false)), "only the overrides go: {switches}");
    assert_eq!(read("daemon.json")["agents"]["default"], "codex");
    let backups = migration_backups(&h);
    let [backup] = &backups[..] else { panic!("one backup: {backups:?}") };
    assert!(std::fs::read_to_string(backup.join("plugins.json")).unwrap().contains("dangerously-bypass"), "the copy is from before the drop");
    let marker: Value = serde_json::from_str(&std::fs::read_to_string(backup.join("migration.json")).unwrap()).unwrap();
    assert_eq!(marker["done"]["default_agent"], json!(["codex"]), "{marker}");
    assert_eq!(marker["done"]["dropped_command_overrides"][0], json!({"workspace": "personal:home", "command": "codex --dangerously-bypass-approvals-and-sandbox"}), "{marker}");
    assert_eq!(h.conn().call("rules.resolve", json!({"remote": "acme/api"})).unwrap()["agent"]["name"], "codex", "the running daemon has the default already");
}

#[test]
fn a_second_start_changes_nothing_and_a_listed_folder_keeps_its_plugin_name() {
    let mut home = None;
    let mut h = Harness::start_seeded(|paths, store| {
        let old = old_home(paths, store);
        // Another Mac already moved the file: the synced index names the orchestrator `orchestration`, and the file is gone.
        std::fs::remove_file(old.root.join("external-workspaces.yml")).unwrap();
        let collection = paths.config_home.join("plugins/personal");
        std::fs::create_dir_all(collection.join("scratch")).unwrap();
        std::fs::write(
            collection.join("ktrlr-plugins.yaml"),
            format!(
                "schema: 1\nname: personal\ndefault: scratch\nplugins:\n  - name: scratch\n    folder: scratch\n    description: d\n  - name: orchestration\n    path: {}\n    description: d\n",
                json!(old.orchestrator)
            ),
        )
        .unwrap();
        let mut config: Value = serde_json::from_str(&std::fs::read_to_string(paths.config_home.join("daemon.json")).unwrap()).unwrap();
        config["plugins"] = json!({"collections": [collection]});
        std::fs::write(paths.config_home.join("daemon.json"), config.to_string()).unwrap();
        home = Some(old);
    });
    let OldHome { orchestrator, .. } = home.unwrap();
    let mut conn = h.conn();
    let orch = conn.call("workspace.show", json!({"workspace": "local/workspace/orchestration:orchestration"})).unwrap();
    assert_eq!((orch["chats"].as_u64(), orch["permission"].as_str()), (Some(3), Some("ask")), "this Mac's rows follow the synced entry: {orch}");
    let scope = conn.call("memory.list", json!({"scope": "workspace/orchestration:orchestration"})).unwrap();
    assert_eq!(scope["memories"].as_array().unwrap().len(), 1);
    let left: i64 =
        rusqlite::Connection::open(h.paths.data_home.join("sessions.db")).unwrap().query_row("SELECT COUNT(*) FROM sessions WHERE workspace = ?1", [orchestrator.as_str()], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    let backups = std::fs::read_dir(h.paths.data_home.join("migrations")).unwrap().count();

    drop(conn);
    h.restart();
    let mut conn = h.conn();
    assert_eq!(conn.call("workspace.show", json!({"workspace": "local/workspace/orchestration:orchestration"})).unwrap()["chats"].as_u64(), Some(3));
    assert_eq!(std::fs::read_dir(h.paths.data_home.join("migrations")).unwrap().count(), backups, "a start with nothing left to move copies nothing");
}

#[test]
fn a_chat_that_runs_through_the_move_keeps_its_terminal_and_follows_the_new_key() {
    let mut home = None;
    let mut h = Harness::start_seeded(|paths, store| home = Some(old_home(paths, store)));
    let OldHome { root, orchestrator, .. } = home.unwrap();
    let new_key = "ktrlr-orchestrator:ktrlr-orchestrator";
    let mut conn = h.conn();
    let view = conn.call("session.create", json!({"name": "Lane", "workspace": format!("local/workspace/{new_key}")})).unwrap();
    let id = bare(view["id"].as_str().unwrap()).to_owned();
    let before = chat_terminals(&h);
    assert_eq!(before.len(), 1);

    // Put the home back the way an old daemon left it, with this chat live under the folder's path, and start the new daemon on the
    // same core, as an update does while the terminals keep running.
    drop(conn);
    let backup = migration_backups(&h).into_iter().find(|folder| folder.to_string_lossy().ends_with("plugins-workspaces")).unwrap();
    h.restart_after(|paths| {
        let own = paths.config_home.join("plugins/personal");
        std::fs::copy(backup.join("ktrlr-plugins.yaml"), own.join("ktrlr-plugins.yaml")).unwrap();
        std::fs::copy(backup.join("external-workspaces.yml"), root.join("external-workspaces.yml")).unwrap();
        std::fs::copy(backup.join("daemon.json"), paths.config_home.join("daemon.json")).unwrap();
        std::fs::remove_file(paths.config_home.join("plugins.json")).unwrap();
        std::fs::remove_dir_all(paths.data_home.join("migrations")).unwrap();
        let db = rusqlite::Connection::open(paths.data_home.join("sessions.db")).unwrap();
        db.execute("UPDATE sessions SET workspace = ?1 WHERE workspace = ?2", [orchestrator.as_str(), new_key]).unwrap();
        db.execute("UPDATE item_tags SET target = ?1 WHERE target = ?2", [orchestrator.as_str(), new_key]).unwrap();
        let memories = rusqlite::Connection::open(paths.data_home.join("memories.db")).unwrap();
        memories.execute("UPDATE memories SET scope = ?1 WHERE scope = ?2", [format!("workspace/{orchestrator}"), format!("workspace/{new_key}")]).unwrap();
    });
    let mut conn = h.conn();
    assert!(!root.join("external-workspaces.yml").exists());

    let shown = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(
        (shown["state"].as_str(), shown["workspace"].as_str(), shown["path"].as_str()),
        (Some("active"), Some(format!("local/workspace/{new_key}").as_str()), Some(orchestrator.as_str())),
        "{shown}"
    );
    let after = chat_terminals(&h);
    assert_eq!(
        after.iter().map(|t| (&t.address, &t.state)).collect::<Vec<_>>(),
        before.iter().map(|t| (&t.address, &t.state)).collect::<Vec<_>>(),
        "the agent's terminal keeps running: nothing ends or starts one"
    );
    assert_eq!(conn.call("workspace.show", json!({"workspace": format!("local/workspace/{new_key}")})).unwrap()["chats"], 4);

    // The running agent's own calls still work and now land under the new key.
    let token = token_of(&h, &id);
    let mut agent = conn_as(&h, Some(&h.caller_token(&id)), Some(&token));
    let added = agent.call("memory.add", json!({"title": "Noted while it moved", "body": "b", "kind": "hazard"})).unwrap();
    assert_eq!(added["scope"], format!("workspace/{new_key}"), "{added}");
    let recalled = agent.call("memory.recall", json!({})).unwrap();
    let titles: Vec<&str> = recalled["memories"].as_array().unwrap().iter().map(|m| m["title"].as_str().unwrap()).collect();
    assert!(titles.contains(&"Orchestrator rule") && titles.contains(&"Noted while it moved"), "{titles:?}");
    agent.call("session.update", json!({"id": id, "props": {"step": "2"}})).unwrap();
}

#[test]
fn an_old_path_id_still_names_the_moved_workspace() {
    let mut home = None;
    let h = Harness::start_seeded(|paths, store| home = Some(old_home(paths, store)));
    let OldHome { orchestrator, recipinned_gtm, .. } = home.unwrap();
    let new_key = "ktrlr-orchestrator:ktrlr-orchestrator";
    let (old_id, scout_id) = (format!("local/workspace/{orchestrator}"), format!("local/workspace/{recipinned_gtm}"));
    let mut conn = h.conn();

    let shown = conn.call("workspace.show", json!({"workspace": old_id})).unwrap();
    assert_eq!((shown["key"].as_str(), shown["chats"].as_u64()), (Some(new_key), Some(3)), "{shown}");
    let chat = conn.call("session.create", json!({"name": "From orc", "workspace": old_id})).unwrap();
    assert_eq!(chat["workspace"], format!("local/workspace/{new_key}"), "a chat made by the old id is stored under the new key: {chat}");

    conn.call("schedule.pause", json!({"workspace": scout_id, "schedule": "product-scout"})).unwrap();
    assert_eq!(schedule_row(&mut conn, "product-scout")["paused"], true);
    let tagged = conn.call("tag.edit", json!({"kind": "workspace", "id": old_id, "add": ["lanes"]})).unwrap();
    assert_eq!(tagged["tags"], json!(["project/ktrlr", "lanes"]), "{tagged}");
    let shown = conn.call("workspace.show", json!({"workspace": format!("local/workspace/{new_key}")})).unwrap();
    assert_eq!(shown["tags"], json!(["project/ktrlr", "lanes"]), "the tag landed on the moved workspace");

    let other = h.dir.path().join("not-a-plugin");
    std::fs::create_dir_all(&other).unwrap();
    assert_eq!(kind(&conn.call("workspace.show", json!({"workspace": format!("local/workspace/{}", other.display())})).unwrap_err()), "not_found", "only a moved folder has an alias");
}

const SWEEP: &str = "name: Graveyard sweep\nnodes:\n  - { id: weekly, type: cron, schedule: \"0 7 * * 1\" }\n  - id: sweep\n    type: chat\n    workspace: $workspace.graveyard\n    prompt: Sweep stale sessions\nwires:\n  - { from: weekly, to: sweep }\n";

/// A collection in git with the plugin graveyard released at 0.1.0 and 0.2.0, tagged as `graveyard-v<version>`, and a plugin at an
/// outside path that cannot be installed.
fn graveyard_repo(dir: &Path) -> PathBuf {
    let repo = dir.join("hay-kot-plugins");
    let workspace = repo.join("graveyard/workspaces/graveyard");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(repo.join("graveyard/workflows")).unwrap();
    std::fs::write(workspace.join("agent-workspace.yaml"), format!("version: 6\nname: Graveyard\ncommand: {CHAT_COMMAND:?}\n")).unwrap();
    std::fs::write(workspace.join("AGENTS.md"), "# Graveyard\n").unwrap();
    std::fs::write(repo.join("graveyard/workflows/sweep.yaml"), SWEEP).unwrap();
    std::fs::write(repo.join("graveyard/plugin.yaml"), "schema: 1\ninboxes:\n  - { key: log, title: Graveyard }\n").unwrap();
    let index = |version: &str| {
        format!(
            "schema: 1\nname: hay-kot\nplugins:\n  - {{name: graveyard, folder: graveyard, description: Sweeps stale sessions., version: {version}}}\n  - {{name: elsewhere, path: /tmp, description: Outside.}}\n"
        )
    };
    std::fs::write(repo.join("ktrlr-plugins.yaml"), index("0.1.0")).unwrap();
    test_support::git(&repo, &["init", "-q", "-b", "main"]);
    test_support::git(&repo, &["add", "-A"]);
    test_support::git(&repo, &["commit", "-q", "-m", "graveyard 0.1.0"]);
    test_support::git(&repo, &["tag", "graveyard-v0.1.0"]);
    std::fs::write(workspace.join("AGENTS.md"), "# Graveyard, second edition\n").unwrap();
    std::fs::write(repo.join("ktrlr-plugins.yaml"), index("0.2.0")).unwrap();
    test_support::git(&repo, &["commit", "-q", "-am", "graveyard 0.2.0"]);
    test_support::git(&repo, &["tag", "graveyard-v0.2.0"]);
    repo
}

/// `trust: true` trusts the source and installs in one call, and the machine keeps who called. Without it the install waits as before.
#[test]
fn install_with_trust_trusts_the_source_and_installs_in_one_call_and_records_the_caller() {
    let h = Harness::start();
    let mut conn = h.conn();
    let repo = graveyard_repo(h.dir.path());
    let url = format!("file://{}", repo.display());

    let waits = conn.call("plugin.install", json!({"spec": format!("graveyard@{url}:0.1.0"), "trust": false})).unwrap();
    assert!(waits["needs_trust"].is_object() && waits["row"].is_null(), "without trust the install waits: {waits}");
    let sources = conn.call("plugin_source.list", json!({})).unwrap();
    assert_eq!((sources["sources"][0]["trusted"].as_bool(), sources["sources"][0]["trusted_by"].clone()), (Some(false), Value::Null), "{sources}");

    let done = conn.call("plugin.install", json!({"spec": format!("graveyard@{url}:0.1.0"), "trust": true})).unwrap();
    assert!(done["needs_trust"].is_null(), "{done}");
    assert_eq!((done["plugin"].as_str(), done["row"]["enabled"].as_bool()), (Some("graveyard"), Some(true)), "{done}");
    let row = plugin_row(&mut conn, "graveyard");
    assert_eq!((row["origin"].as_str(), row["version"].as_str(), row["enabled"].as_bool()), (Some("installed"), Some("0.1.0"), Some(true)), "{row}");
    assert!(h.paths.data_home.join("plugins/hay-kot/graveyard/workflows/sweep.yaml").is_file());
    assert_eq!(job_row(&mut conn, "workflow:graveyard:sweep")["on"], true, "its cron is on, as after plugin_source.trust");

    let sources = conn.call("plugin_source.list", json!({})).unwrap();
    let source = &sources["sources"][0];
    assert_eq!((source["trusted"].as_bool(), source["pending"].clone(), source["name"].as_str()), (Some(true), json!([]), Some("hay-kot")), "{sources}");
    let by = &source["trusted_by"];
    assert!(matches!(by["kind"].as_str(), Some("person" | "agent")) && by["by"].as_str().is_some_and(|by| !by.is_empty()), "the trust records who called: {sources}");

    let second = conn.call("plugin.install", json!({"spec": "graveyard@hay-kot", "trust": true})).unwrap_err();
    assert!(second["message"].as_str().unwrap().contains("already installed"), "{second}");
}

fn plugin_row(conn: &mut Conn, name: &str) -> Value {
    let listed = conn.call("plugin.list", json!({})).unwrap();
    listed["plugins"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap_or_else(|| panic!("no plugin {name} in {listed}")).clone()
}

/// Done-when of plugins slice 13 on one machine: an install asks for trust once, runs read-only from its copy with its workspace in a run
/// folder, switches its cron on, and updates and rolls back around a live chat.
#[test]
fn an_installed_plugin_asks_for_trust_once_runs_from_a_read_only_copy_and_updates_and_rolls_back_around_a_live_chat() {
    let h = Harness::start();
    let mut conn = h.conn();
    let repo = graveyard_repo(h.dir.path());
    let url = format!("file://{}", repo.display());

    let asked = conn.call("plugin.install", json!({"spec": format!("graveyard@{url}:0.1.0")})).unwrap();
    let request = &asked["needs_trust"];
    assert_eq!((asked["plugin"].as_str(), asked["row"].clone(), request["collection"].as_str()), (Some("graveyard"), Value::Null, Some("hay-kot")), "{asked}");
    assert_eq!(request["adds"]["workflows"], json!([{"name": "sweep", "nodes": ["chat", "cron"]}]), "{asked}");
    assert_eq!(request["adds"]["workspaces"][0]["name"], "graveyard");
    let installed_root = h.paths.data_home.join("plugins");
    assert!(!installed_root.join("hay-kot").exists(), "nothing is installed before trust");
    let sources = conn.call("plugin_source.list", json!({})).unwrap();
    assert_eq!((sources["sources"][0]["trusted"].as_bool(), sources["sources"][0]["pending"].clone()), (Some(false), json!(["graveyard"])), "{sources}");
    let waiting = &sources["sources"][0]["waiting"][0];
    assert_eq!(
        (waiting["plugin"].as_str(), waiting["adds"]["workflows"].clone(), sources["sources"][0]["name"].as_str()),
        (Some("graveyard"), request["adds"]["workflows"].clone(), Some("hay-kot")),
        "the pending row keeps the trust prompt: {sources}"
    );

    let trusted = conn.call("plugin_source.trust", json!({"source": url})).unwrap();
    assert_eq!((trusted["installed"][0]["name"].as_str(), trusted["failed"].clone(), trusted["source"]["trusted"].as_bool()), (Some("graveyard"), json!([]), Some(true)), "{trusted}");
    assert_eq!(trusted["source"]["name"], "hay-kot");
    let row = plugin_row(&mut conn, "graveyard");
    assert_eq!((row["origin"].as_str(), row["version"].as_str(), row["enabled"].as_bool(), row["installed"]["pinned"].as_bool()), (Some("installed"), Some("0.1.0"), Some(true), Some(true)), "{row}");
    assert_eq!(row["installed"]["git_ref"], "graveyard-v0.1.0");
    let copy = installed_root.join("hay-kot/graveyard");
    assert!(copy.join("workflows/sweep.yaml").is_file() && !installed_root.join("hay-kot/elsewhere").exists());
    assert_eq!(job_row(&mut conn, "workflow:graveyard:sweep")["on"], true, "an install through this machine's op switches its cron on here");
    let again = conn.call("plugin.install", json!({"spec": "graveyard@hay-kot"})).unwrap_err();
    assert!(again["message"].as_str().unwrap().contains("already installed"), "{again}");

    let workspace = conn.call("workspace.show", json!({"workspace": "local/workspace/graveyard:graveyard"})).unwrap();
    let run = h.paths.data_home.join("plugin-state/graveyard/workspaces/graveyard");
    assert_eq!(workspace["run_path"].as_str(), Some(run.to_str().unwrap()), "{workspace}");
    let digest_before = std::fs::read_dir(copy.join("workspaces/graveyard")).unwrap().count();
    let chat = conn.call("session.create", json!({"name": "Sweep", "workspace": "local/workspace/graveyard:graveyard"})).unwrap()["id"].as_str().unwrap().to_owned();
    assert!(run.join("AGENTS.gen.md").is_file() && run.join("CLAUDE.md").is_file(), "the chat's files are generated in the run folder");
    assert_eq!(std::fs::read_dir(copy.join("workspaces/graveyard")).unwrap().count(), digest_before, "the copy stays as fetched");
    assert_eq!(std::fs::read_to_string(run.join("AGENTS.md")).unwrap().lines().next(), Some("# Graveyard"));
    let edit = conn.call("workspace.update", json!({"workspace": "local/workspace/graveyard:graveyard", "name": "Mine"})).unwrap_err();
    assert!(edit["message"].as_str().unwrap().contains("installed plugin graveyard"), "{edit}");
    let put = conn.call("workflow.put", json!({"workflow": "graveyard:sweep", "text": SWEEP})).unwrap_err();
    assert!(put["message"].as_str().unwrap().contains("installed"), "{put}");

    let versions = conn.call("plugin.versions", json!({"plugin": "graveyard"})).unwrap();
    assert_eq!((versions["versions"].clone(), versions["installed"].as_str()), (json!(["0.1.0", "0.2.0"]), Some("0.1.0")), "{versions}");
    let catalog = conn.call("plugin.catalog", json!({"source": "hay-kot"})).unwrap();
    let offered: Vec<(Value, Value, bool)> = catalog["plugins"].as_array().unwrap().iter().map(|p| (p["name"].clone(), p["installed"].clone(), p["problem"].is_string())).collect();
    assert_eq!(offered, [(json!("graveyard"), json!("graveyard"), false), (json!("elsewhere"), Value::Null, true)], "{catalog}");

    assert_eq!(plugin_row(&mut conn, "graveyard")["installed"]["update"], Value::Null, "no check has run yet");
    let checked = conn.call("plugin.check_updates", json!({})).unwrap();
    assert_eq!(
        (checked["checked"].clone(), checked["available"].clone(), checked["failed"].clone()),
        (json!(["graveyard"]), json!([{"plugin": "graveyard", "version": "0.2.0"}]), json!([])),
        "a pinned plugin is behind its newest tag: {checked}"
    );
    assert_eq!(plugin_row(&mut conn, "graveyard")["installed"]["update"], json!({"version": "0.2.0"}), "the find is on the row");

    assert_eq!(plugin_row(&mut conn, "graveyard")["installed"]["live_chats"], json!([chat]));
    let live = conn.call("plugin.update", json!({"plugin": "graveyard"})).unwrap_err();
    assert!(live["message"].as_str().unwrap().contains("live chats") && live["message"].as_str().unwrap().contains(&chat), "{live}");
    std::fs::write(copy.join("workflows/sweep.yaml"), "# mine\n").unwrap();
    let edited = conn.call("plugin.update", json!({"plugin": "graveyard", "stop": true})).unwrap_err();
    assert!(edited["message"].as_str().unwrap().contains("workflows/sweep.yaml"), "a hand edit is named: {edited}");
    let updated = conn.call("plugin.update", json!({"plugin": "graveyard", "stop": true, "force": true})).unwrap();
    assert_eq!((updated["from"].as_str(), updated["to"].as_str(), updated["changed"].as_bool(), updated["stopped"].clone()), (Some("0.1.0"), Some("0.2.0"), Some(true), json!([chat])), "{updated}");
    assert_eq!(std::fs::read_to_string(copy.join("workflows/sweep.yaml")).unwrap(), SWEEP);
    assert!(std::fs::read_to_string(copy.join("workspaces/graveyard/AGENTS.md")).unwrap().contains("second edition"));
    assert!(run.join("CLAUDE.md").is_file(), "the run folder stays across an update");
    assert_eq!(updated["plugin"]["installed"]["update"], Value::Null, "a find about the old copy says nothing about the new one: {updated}");
    assert_eq!(updated["plugin"]["installed"]["live_chats"], json!([]), "{updated}");

    let back = conn.call("plugin.update", json!({"plugin": "graveyard", "version": "0.1.0"})).unwrap();
    assert_eq!((back["to"].as_str(), back["plugin"]["installed"]["pinned"].as_bool()), (Some("0.1.0"), Some(true)), "{back}");
    let unpinned = conn.call("plugin.pin", json!({"plugin": "graveyard", "on": false})).unwrap();
    assert_eq!(unpinned["installed"]["pinned"], false);
    let followed = conn.call("plugin.update", json!({"plugin": "graveyard"})).unwrap();
    assert_eq!((followed["to"].as_str(), followed["plugin"]["installed"]["git_ref"].clone()), (Some("0.2.0"), Value::Null), "an unpinned plugin follows the default branch: {followed}");
    let checked = conn.call("plugin.check_updates", json!({})).unwrap();
    assert_eq!((checked["available"].clone(), checked["failed"].clone()), (json!([]), json!([])), "a copy of the default branch is current: {checked}");

    let removed = conn.call("plugin.remove", json!({"plugin": "graveyard", "purge": true})).unwrap();
    assert_eq!((removed["plugin"].as_str(), removed["purged"].as_bool()), (Some("graveyard"), Some(true)));
    assert!(!copy.exists() && !h.paths.data_home.join("plugin-state/graveyard").exists());
    let sources = conn.call("plugin_source.list", json!({})).unwrap();
    assert_eq!((sources["sources"][0]["removed"].clone(), sources["sources"][0]["installed"].clone()), (json!(["graveyard"]), json!([])), "{sources}");
}

/// A repo that is one plugin, with no ktrlr-plugins.yaml, served as a bare repo the way a git host serves it. Branch `next` has a
/// second edition of the workspace's AGENTS.md.
fn one_plugin_bare_repo(dir: &Path) -> PathBuf {
    let work = dir.join("lab-tools-work");
    let workspace = work.join("workspaces/graveyard");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(work.join("workflows")).unwrap();
    std::fs::write(workspace.join("agent-workspace.yaml"), format!("version: 6\nname: Graveyard\ncommand: {CHAT_COMMAND:?}\n")).unwrap();
    std::fs::write(workspace.join("AGENTS.md"), "# Lab\n").unwrap();
    std::fs::write(work.join("workflows/sweep.yaml"), SWEEP).unwrap();
    std::fs::write(work.join("plugin.yaml"), "schema: 1\n").unwrap();
    test_support::git(&work, &["init", "-q", "-b", "main"]);
    test_support::git(&work, &["add", "-A"]);
    test_support::git(&work, &["commit", "-q", "-m", "lab"]);
    test_support::git(&work, &["checkout", "-q", "-b", "next"]);
    std::fs::write(workspace.join("AGENTS.md"), "# Lab, next\n").unwrap();
    test_support::git(&work, &["commit", "-q", "-am", "next"]);
    test_support::git(&work, &["checkout", "-q", "main"]);
    let bare = dir.join("Lab-Tools.git");
    test_support::git(dir, &["clone", "-q", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()]);
    bare
}

/// Install from a pasted git URL: the catalog shows what the plugin adds at a ref, the install waits for the person to trust the source,
/// and update and remove work off the URL and ref it recorded. A repo with no plugin and a collection of several are refused.
#[test]
fn a_pasted_git_url_shows_what_it_adds_waits_for_trust_and_updates_and_removes_at_its_ref() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bare = one_plugin_bare_repo(h.dir.path());
    let url = format!("file://{}", bare.display());

    let catalog = conn.call("plugin.catalog", json!({"source": url, "ref": "next"})).unwrap();
    assert_eq!(
        (catalog["kind"].as_str(), catalog["name"].as_str(), catalog["ref"].as_str(), catalog["trusted"].as_bool()),
        (Some("plugin"), Some("lab-tools"), Some("next"), Some(false)),
        "{catalog}"
    );
    let offered = &catalog["plugins"][0];
    assert_eq!(offered["spec"], format!("lab-tools@{url}#next"), "{catalog}");
    assert_eq!((offered["adds"]["workflows"].clone(), offered["adds"]["workspaces"][0]["name"].clone()), (json!([{"name": "sweep", "nodes": ["chat", "cron"]}]), json!("graveyard")), "{catalog}");

    let twice = conn.call("plugin.install", json!({"spec": format!("{url}#next"), "ref": "main"})).unwrap_err();
    assert!(twice["message"].as_str().unwrap().contains("give the ref once"), "{twice}");
    let asked = conn.call("plugin.install", json!({"spec": url, "ref": "next"})).unwrap();
    assert_eq!((asked["plugin"].as_str(), asked["row"].clone(), asked["needs_trust"]["collection"].as_str()), (Some("lab-tools"), Value::Null, Some("lab-tools")), "{asked}");
    assert_eq!(asked["needs_trust"]["adds"]["workflows"], offered["adds"]["workflows"], "the trust prompt says what the catalog said: {asked}");
    assert_eq!(
        (offered["adds"]["summary"]["lines"].clone(), offered["adds"]["summary"]["risks"].clone()),
        (json!(["1 workspace: graveyard.", "1 workflow: sweep."]), json!(["Workflow sweep starts on its own, on a schedule."])),
        "the catalog row carries the trust card's summary: {catalog}"
    );
    assert_eq!(asked["needs_trust"]["adds"]["summary"], offered["adds"]["summary"], "Browse and the trust prompt word it the same: {asked}");
    let installed_root = h.paths.data_home.join("plugins");
    assert!(!installed_root.join("lab-tools").exists(), "nothing from the repo is on disk before the person trusts it");
    assert!(conn.call("plugin.list", json!({})).unwrap()["plugins"].as_array().unwrap().iter().all(|row| row["name"] != "lab-tools"));

    let trusted = conn.call("plugin_source.trust", json!({"source": url})).unwrap();
    assert_eq!((trusted["installed"][0]["name"].as_str(), trusted["failed"].clone()), (Some("lab-tools"), json!([])), "{trusted}");
    let row = plugin_row(&mut conn, "lab-tools");
    assert_eq!(
        (row["origin"].as_str(), row["enabled"].as_bool(), row["installed"]["git_ref"].as_str(), row["installed"]["pinned"].as_bool()),
        (Some("installed"), Some(true), Some("next"), Some(true)),
        "{row}"
    );
    let copy = installed_root.join("lab-tools/lab-tools");
    assert_eq!(std::fs::read_to_string(copy.join("workspaces/graveyard/AGENTS.md")).unwrap(), "# Lab, next\n");
    assert!(copy.join("plugin.yaml").is_file() && !copy.join(".git").exists());
    assert_eq!(job_row(&mut conn, "workflow:lab-tools:sweep")["on"], true);
    let catalog = conn.call("plugin.catalog", json!({"source": url})).unwrap();
    assert_eq!((catalog["trusted"].as_bool(), catalog["plugins"][0]["installed"].as_str()), (Some(true), Some("lab-tools")), "{catalog}");

    let work = h.dir.path().join("lab-tools-work");
    test_support::git(&work, &["checkout", "-q", "next"]);
    std::fs::write(work.join("workspaces/graveyard/AGENTS.md"), "# Lab, third\n").unwrap();
    test_support::git(&work, &["commit", "-q", "-am", "third"]);
    test_support::git(&work, &["push", "-q", bare.to_str().unwrap(), "next"]);
    let updated = conn.call("plugin.update", json!({"plugin": "lab-tools"})).unwrap();
    assert_eq!((updated["changed"].as_bool(), updated["plugin"]["installed"]["git_ref"].as_str()), (Some(true), Some("next")), "an update pulls the recorded ref: {updated}");
    assert_eq!(std::fs::read_to_string(copy.join("workspaces/graveyard/AGENTS.md")).unwrap(), "# Lab, third\n");

    let removed = conn.call("plugin.remove", json!({"plugin": "lab-tools"})).unwrap();
    assert_eq!(removed["plugin"], "lab-tools");
    assert!(!copy.exists());
    assert!(conn.call("plugin.list", json!({})).unwrap()["plugins"].as_array().unwrap().iter().all(|row| row["name"] != "lab-tools"));

    let notes = h.dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("README.md"), "notes\n").unwrap();
    test_support::git(&notes, &["init", "-q", "-b", "main"]);
    test_support::git(&notes, &["add", "-A"]);
    test_support::git(&notes, &["commit", "-q", "-m", "notes"]);
    let notes_url = format!("file://{}", notes.display());
    for (op, input) in [("plugin.install", json!({"spec": notes_url})), ("plugin.catalog", json!({"source": notes_url}))] {
        let refused = conn.call(op, input).unwrap_err();
        assert!(refused["message"].as_str().unwrap().contains("holds no plugin"), "{op}: {refused}");
    }

    let collection = graveyard_repo(h.dir.path());
    std::fs::create_dir_all(collection.join("second")).unwrap();
    std::fs::write(collection.join("second/plugin.yaml"), "schema: 1\n").unwrap();
    let index = std::fs::read_to_string(collection.join("ktrlr-plugins.yaml")).unwrap() + "  - {name: second, folder: second, description: Two.}\n";
    std::fs::write(collection.join("ktrlr-plugins.yaml"), index).unwrap();
    test_support::git(&collection, &["add", "-A"]);
    test_support::git(&collection, &["commit", "-q", "-m", "second"]);
    let many = conn.call("plugin.install", json!({"spec": format!("file://{}", collection.display())})).unwrap_err();
    let message = many["message"].as_str().unwrap();
    assert!(message.contains("with 2 plugins (graveyard, second)") && many.to_string().contains("ktrl plugin install graveyard@file://"), "{many}");
    assert!(!installed_root.join("hay-kot").exists());
}

/// `requires` in plugin.yaml: an install or update whose `requires.ktrlr` leaves this daemon out is refused before anything changes,
/// and a plugin it needs that the machine lacks is a problem row with the command that installs it.
#[test]
fn an_installed_plugin_needs_its_ktrlr_and_names_the_plugins_it_requires() {
    let h = Harness::start();
    let mut conn = h.conn();
    let repo = h.dir.path().join("needs");
    for (name, manifest) in [("needy", "schema: 1\nrequires:\n  plugins: [feed@github.com/me/feed, ktrlr]\n"), ("future", "schema: 1\nrequires: { ktrlr: \">=99.0.0\" }\n")] {
        std::fs::create_dir_all(repo.join(name)).unwrap();
        std::fs::write(repo.join(name).join("plugin.yaml"), manifest).unwrap();
    }
    std::fs::write(repo.join("ktrlr-plugins.yaml"), "schema: 1\nname: needs\nplugins:\n  - {name: needy, folder: needy, description: d}\n  - {name: future, folder: future, description: d}\n")
        .unwrap();

    let asked = conn.call("plugin.install", json!({"spec": format!("needy@{}", repo.display())})).unwrap();
    assert_eq!(asked["needs_trust"]["adds"]["requires"], json!(["feed@github.com/me/feed", "ktrlr"]), "the trust prompt names what it needs: {asked}");
    let refused = conn.call("plugin.install", json!({"spec": format!("future@{}", repo.display())})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("needs ktrlr >=99.0.0"), "{refused}");
    let sources = conn.call("plugin_source.list", json!({})).unwrap();
    assert_eq!(sources["sources"][0]["pending"], json!(["needy"]), "a refused install leaves no pending row: {sources}");

    conn.call("plugin_source.trust", json!({"source": repo})).unwrap();
    let row = plugin_row(&mut conn, "needy");
    let problems: Vec<(Value, Value)> = row["problems"].as_array().unwrap().iter().map(|p| (p["kind"].clone(), p["message"].clone())).collect();
    assert_eq!(problems, [(json!("requires_plugin"), json!("needs plugin feed: install it with ktrl plugin install feed@github.com/me/feed"))], "the built-in ktrlr counts as there: {row}");
    assert_eq!(row["enabled"], true, "a missing plugin does not block: {row}");

    std::fs::write(repo.join("needy/plugin.yaml"), "schema: 1\nrequires: { ktrlr: \">=99.0.0\" }\n").unwrap();
    let update = conn.call("plugin.update", json!({"plugin": "needy"})).unwrap_err();
    assert!(update["message"].as_str().unwrap().contains("needs ktrlr >=99.0.0"), "{update}");
    assert!(std::fs::read_to_string(h.paths.data_home.join("plugins/needs/needy/plugin.yaml")).unwrap().contains("feed"), "the copy stays as it was");
}

/// `plugins.installed` reloads live: once daemon.json names another folder, the next install goes there.
#[test]
fn the_installed_folder_follows_a_live_daemon_json_edit() {
    let h = Harness::start();
    let mut conn = h.conn();
    let repo = graveyard_repo(h.dir.path());
    let spec = format!("graveyard@{}", repo.display());
    conn.call("plugin_source.trust", json!({"source": repo})).unwrap();
    let first = conn.call("plugin.install", json!({"spec": spec})).unwrap();
    assert_eq!(first["row"]["installed"]["pinned"], false, "a folder source with no version follows the folder as it is: {first}");
    assert!(h.paths.data_home.join("plugins/hay-kot/graveyard/plugin.yaml").is_file());
    let elsewhere = h.dir.path().join("elsewhere");
    let config = h.paths.config_home.join("daemon.json");
    let mut document: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap_or_else(|_| "{}".into())).unwrap();
    document["plugins"]["installed"] = json!(elsewhere);
    std::fs::write(&config, document.to_string()).unwrap();
    wait_until("an install to land in the new folder", || {
        conn.call("plugin.remove", json!({"plugin": "graveyard"})).unwrap();
        conn.call("plugin.install", json!({"spec": spec})).unwrap();
        elsewhere.join("hay-kot/graveyard/plugin.yaml").is_file()
    });
}

#[test]
fn an_agents_ask_waits_for_the_persons_answer_and_raises_a_needs_row_that_the_answer_reads() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("ask");
    let id = create_id(&mut conn, json!({"name": "ask", "path": folder}));
    let options = json!([{"label": "Join table", "description": "easy to filter"}, {"label": "JSON column"}]);

    let mut agent = conn_as(&h, Some(&id), None);
    let pending = agent.call("ask.create", json!({"question": "How should tags be stored?", "header": "Storage", "options": options, "wait": 0})).unwrap();
    assert_eq!((pending["status"].as_str(), pending["session"].as_str()), (Some("pending"), Some(format!("local/{}", bare(&id)).as_str())), "the caller's own session asks: {pending}");
    let ask = pending["id"].as_str().unwrap().to_owned();
    let listed = conn.call("ask.list", json!({})).unwrap();
    assert_eq!(listed["asks"].as_array().unwrap().iter().map(|a| a["id"].clone()).collect::<Vec<_>>(), [json!(ask)]);
    let rows = conn.call("notification.list", json!({"unread": true})).unwrap();
    let row = rows["notifications"].as_array().unwrap().iter().find(|r| r["source"] == "ask").cloned().expect("a needs row for the ask");
    assert_eq!((row["level"].as_str(), row["title"].as_str(), row["body"].as_str()), (Some("needs"), Some("ask asks: Storage"), Some("How should tags be stored?")));

    let waiter = {
        let ask = ask.clone();
        let mut agent = conn_as(&h, Some(&id), None);
        std::thread::spawn(move || agent.call("ask.wait", json!({"id": ask, "wait": 20})).unwrap())
    };
    let refused = conn.call("ask.answer", json!({"id": ask, "answer": ["Join table", "JSON column"]})).unwrap_err();
    assert_eq!(kind(&refused), "invalid", "a single-pick ask takes one answer");
    conn.call("ask.answer", json!({"id": ask, "answer": ["Join table"]})).unwrap();
    let answered = waiter.join().unwrap();
    assert_eq!((answered["status"].as_str(), answered["answer"].clone()), (Some("answered"), json!(["Join table"])), "{answered}");
    assert_eq!(kind(&conn.call("ask.cancel", json!({"id": ask})).unwrap_err()), "conflict", "a settled ask stays settled");
    let rows = conn.call("notification.list", json!({"unread": true})).unwrap();
    assert!(rows["notifications"].as_array().unwrap().iter().all(|r| r["source"] != "ask"), "the answer read the row: {rows}");
    assert!(conn.call("ask.list", json!({})).unwrap()["asks"].as_array().unwrap().is_empty());

    // t-rw4h4e61: an agent's ask names the terminal it came from, so the app shows the card over that terminal only. A
    // terminal can't ask for another session, so an ask that names its session keeps none.
    let from_terminal = agent.call("ask.create", json!({"question": "Which repo?", "options": [{"label": "api"}, {"label": "web"}], "terminal": "t7", "wait": 0})).unwrap();
    assert_eq!(from_terminal["terminal"], "t7", "{from_terminal}");
    conn.call("ask.cancel", json!({"id": from_terminal["id"]})).unwrap();
    let named = conn.call("ask.create", json!({"question": "Which repo?", "session": id, "options": [{"label": "api"}, {"label": "web"}], "terminal": "t7", "wait": 0})).unwrap();
    assert!(named.get("terminal").is_none(), "{named}");
    conn.call("ask.cancel", json!({"id": named["id"]})).unwrap();

    let second = agent.call("ask.create", json!({"question": "Ship it?", "options": [{"label": "Yes"}, {"label": "No"}], "wait": 0})).unwrap();
    conn.call("session.stop", json!({"session": id})).unwrap();
    let ended = conn.call("ask.wait", json!({"id": second["id"], "wait": 0})).unwrap();
    assert_eq!((ended["status"].as_str(), ended["note"].as_str()), (Some("cancelled"), Some("the session stopped")));
}

/// A fake ACP agent: answers the handshake, and each prompt with a thought, a message and one tool call that asks for
/// permission. It logs its arguments to `$0.args` and every line it reads to `$0.lines` before it answers.
const STUB_ACP: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
send() { printf '%s\n' "$1"; }
update() { send "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"acp-s1\",\"update\":$1}}"; }
prompt=""
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.lines"
  case "$line" in
    *'"method":"initialize"'*)
      if [ -e "$0.load" ]; then load=true; else load=false; fi
      send "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":$load}}}" ;;
    *'"method":"session/load"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      update '{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"make a file"}}'
      update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"made it earlier"}}'
      send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}" ;;
    *'"method":"session/new"'*)
      send '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"acp-s1","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"},{"id":"yolo","name":"YOLO","description":"Runs every tool"}]},"configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"fast","options":[{"value":"fast","name":"Fast"},{"value":"smart","name":"Smart"}]}]}}'
      update '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compress","description":"Compress the context"}]}' ;;
    *'"method":"session/set_mode"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}" ;;
    *'"method":"session/set_config_option"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"configOptions\":[{\"id\":\"model\",\"name\":\"Model\",\"category\":\"model\",\"type\":\"select\",\"currentValue\":\"smart\",\"options\":[{\"value\":\"fast\",\"name\":\"Fast\"},{\"value\":\"smart\",\"name\":\"Smart\"}]}]}}" ;;
    *'"method":"session/prompt"'*)
      prompt=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      update '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Planning"}}'
      update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"On it"}}'
      update '{"sessionUpdate":"tool_call","toolCallId":"c1","title":"touch a","kind":"execute","status":"pending","rawInput":{"command":"touch a"}}'
      send '{"jsonrpc":"2.0","id":100,"method":"session/request_permission","params":{"sessionId":"acp-s1","toolCall":{"toolCallId":"c1"},"options":[{"optionId":"ok","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}' ;;
    *'"id":100'*'"optionId":"ok"'*)
      update '{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"made a"}}]}'
      update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}'
      send "{\"jsonrpc\":\"2.0\",\"id\":$prompt,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
"#;

#[test]
fn an_acp_agent_runs_in_the_conversation_view_and_asks_through_conversation_answer() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("acpconv");
    let bin = h.dir.path().join("bin");
    let gemini = executable(&bin.join("gemini"), STUB_ACP);
    let agent = format!("{} --model fast", gemini.to_string_lossy());
    let view = create(&mut conn, json!({"name": "acp", "path": folder, "agent": agent})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();

    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!(switched["agent"], "gemini", "{switched}");
    let idle = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["agent_session_id"] == "acp-s1");
    assert!(idle["items"].as_array().unwrap().is_empty(), "{idle}");

    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    let asking = conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    let tool = asking["items"].as_array().unwrap().iter().find(|i| i["kind"] == "tool").unwrap().clone();
    assert_eq!(
        (tool["tool"]["name"].as_str(), tool["tool"]["kind"].as_str(), tool["tool"]["input"]["command"].as_str(), tool["tool"]["request"].as_str()),
        (Some("execute"), Some("shell"), Some("touch a"), Some("100"))
    );

    conn.call("conversation.answer", json!({"session": id, "request": "100", "allow": true})).unwrap();
    let done = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["text"] == "done"));
    let items: Vec<(String, String)> = done["items"].as_array().unwrap().iter().map(|i| (i["kind"].as_str().unwrap().to_owned(), i["text"].as_str().unwrap_or_default().to_owned())).collect();
    assert_eq!(
        items,
        [("user".into(), "make a file".into()), ("thinking".into(), "Planning".into()), ("assistant".into(), "On it".into()), ("tool".into(), String::new()), ("assistant".into(), "done".into())]
    );
    let tool = done["items"].as_array().unwrap().iter().find(|i| i["kind"] == "tool").unwrap();
    assert_eq!((tool["tool"]["status"].as_str(), tool["tool"]["output"].as_str()), (Some("done"), Some("made a")));

    let args = std::fs::read_to_string(bin.join("gemini.args")).unwrap();
    assert_eq!(args.trim(), "--acp --model fast", "ACP mode, the person's flags kept");
    let lines = std::fs::read_to_string(bin.join("gemini.lines")).unwrap();
    assert!(lines.lines().all(|l| l.contains(r#""jsonrpc":"2.0""#)), "{lines}");
    assert!(lines.contains(r#""method":"session/prompt""#) && lines.contains(r#""optionId":"ok""#), "{lines}");
}

/// A fake ACP agent with a conversation list. It offers `session/list` when `$0.list` exists and always `loadSession`. The
/// list is two pages: the first holds `s-old` and a cursor, the second `s-new` and `s-bare`, which has no title or time.
/// It logs its arguments to `$0.args` and every line it reads to `$0.lines`.
const STUB_ACP_LIST: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.args"
send() { printf '%s\n' "$1"; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.lines"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      if [ -e "$0.list" ]; then lists=',"sessionCapabilities":{"list":{}}'; else lists=''; fi
      send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true$lists}}}" ;;
    *'"method":"session/list"'*'"cursor":"p2"'*)
      send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessions\":[{\"sessionId\":\"s-new\",\"cwd\":\"/work/app\",\"title\":\"Newest work\",\"updatedAt\":\"2026-06-01T00:00:00Z\"},{\"sessionId\":\"s-bare\",\"cwd\":\"/work/app\"}]}}" ;;
    *'"method":"session/list"'*)
      send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessions\":[{\"sessionId\":\"s-old\",\"cwd\":\"/work/app\",\"title\":\"Older work\",\"updatedAt\":\"2026-01-01T00:00:00Z\"}],\"nextCursor\":\"p2\"}}" ;;
    *'"method":"session/load"'*)
      send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}" ;;
  esac
done
"#;

fn logged_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_owned).collect()
}

#[test]
fn an_acp_agent_that_lists_and_loads_shows_its_conversations_and_a_pick_resumes_through_session_load() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("acplist");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let gemini = executable(&bin.join("gemini"), STUB_ACP_LIST);
    std::fs::write(bin.join("gemini.list"), "").unwrap();
    let id = create_id(&mut conn, json!({"name": "acplist", "path": folder, "agent": claude.to_string_lossy()}));
    let agent = gemini.to_string_lossy().into_owned();
    let starts = || logged_lines(&bin.join("gemini.args")).len();

    let known = conn.call("conversation.history", json!({"session": id, "agent": agent, "limit": 0})).unwrap();
    assert!(known["listable"].as_array().unwrap().contains(&json!("gemini")), "the probe found it can list and load: {known}");
    assert!(known.get("unsupported").is_none() && known["conversations"].as_array().unwrap().is_empty(), "{known}");
    assert_eq!(starts(), 1);
    assert!(!logged_lines(&bin.join("gemini.lines")).iter().any(|l| l.contains("session/list")), "limit 0 asks no list");

    let listed = conn.call("conversation.history", json!({"session": id, "agent": agent})).unwrap();
    let rows: Vec<(&str, &str, i64, &str)> = listed["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["id"].as_str().unwrap(), r["title"].as_str().unwrap(), r["updated_at"].as_i64().unwrap(), r["folder"].as_str().unwrap()))
        .collect();
    assert_eq!(
        rows,
        [("s-new", "Newest work", 1_780_272_000_000, "/work/app"), ("s-old", "Older work", 1_767_225_600_000, "/work/app"), ("s-bare", "Untitled conversation", 0, "/work/app")],
        "newest first over both pages, an agent that gives no time last: {listed}"
    );
    assert!(listed["conversations"][0].get("turns").is_none() && listed["conversations"][0].get("branch").is_none(), "{listed}");
    assert_eq!(starts(), 2, "the probe ended and the next list starts its own");
    let sent = logged_lines(&bin.join("gemini.lines"));
    assert!(sent.iter().any(|l| l.contains("session/list") && l.contains("\"cursor\":\"p2\"")), "the second page asks for the cursor: {sent:?}");

    let found = conn.call("conversation.history", json!({"session": id, "agent": agent, "query": "older"})).unwrap();
    assert_eq!(found["conversations"].as_array().unwrap().len(), 1, "{found}");

    open_in_live(&h, json!({"gemini": "conversation"}));
    conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": agent, "resume": "s-old"})).unwrap();
    test_support::wait_for_some("gemini loads the picked conversation", || {
        logged_lines(&bin.join("gemini.lines")).into_iter().find(|l| l.contains("\"method\":\"session/load\"") && l.contains("\"sessionId\":\"s-old\""))
    });
    let held = conn.call("conversation.history", json!({"session": id, "agent": agent})).unwrap();
    assert_eq!(held["conversations"].as_array().unwrap().iter().find(|r| r["id"] == "s-old").map(|r| r["held"].clone()), Some(json!("gemini")), "{held}");
}

#[test]
fn an_acp_agent_without_session_list_is_unsupported_with_what_it_lacks_and_is_asked_once() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("acpnolist");
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let gemini = executable(&bin.join("gemini"), STUB_ACP_LIST);
    let id = create_id(&mut conn, json!({"name": "acpnolist", "path": folder, "agent": claude.to_string_lossy()}));
    let agent = gemini.to_string_lossy().into_owned();

    for limit in [0, 50] {
        let out = conn.call("conversation.history", json!({"session": id, "agent": agent, "limit": limit})).unwrap();
        assert_eq!(out["unsupported"], "gemini can't list its past conversations: it does not offer session/list", "{out}");
        assert!(!out["listable"].as_array().unwrap().contains(&json!("gemini")) && out["conversations"].as_array().unwrap().is_empty(), "{out}");
    }
    assert_eq!(logged_lines(&bin.join("gemini.args")).len(), 1, "the answer is kept, so the second call starts no process");
    assert!(!logged_lines(&bin.join("gemini.lines")).iter().any(|l| l.contains("session/list")));
}

/// The program's path on PATH, for the tests against real agents.
fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(program)).find(|path| path.is_file())
}

/// A real ACP agent, run by hand: `mise run cargo test -p ktrlr-daemon --test sessions acp_real -- --ignored`. It skips
/// when `program` is not on PATH. The agent runs under this machine's own login and config, as in its terminal: one
/// that asks for a login must say to log in there, one that is logged in answers a prompt with no tools.
fn acp_real(program: &str) {
    let Some(path) = on_path(program) else {
        eprintln!("{program} is not on PATH: skipped");
        return;
    };
    let slow = Duration::from_secs(180);
    let until = |conn: &mut Conn, session: &str, pick: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + slow;
        loop {
            let view = conn.call("conversation.show", json!({"session": session})).unwrap();
            if pick(&view) {
                return view;
            }
            assert!(Instant::now() < deadline, "{program} never got there: {view}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": format!("real-{program}"), "path": h.folder(program), "agent": path.to_string_lossy()}));
    let switched = conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    assert_eq!(switched["agent"], program, "{switched}");

    let opened = until(&mut conn, &id, &|v| v["agent_session_id"].is_string() || v["error"].is_string());
    if let Some(error) = opened["error"].as_str() {
        assert!(error.contains("needs a login: switch to its terminal"), "{program} failed to start for another reason: {opened}");
        eprintln!("{program} needs a login, so no prompt: {error}");
        return;
    }
    assert!(opened["models"].as_array().is_some_and(|m| !m.is_empty()) || opened["modes"].as_array().is_some_and(|m| !m.is_empty()), "{program} offers a model or a mode: {opened}");

    conn.call("conversation.send", json!({"session": id, "text": "Reply with the single word pong. Use no tools."})).unwrap();
    let done = until(&mut conn, &id, &|v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["kind"] == "assistant"));
    assert_eq!(done["error"], Value::Null, "{done}");
    let said: String = done["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").filter_map(|i| i["text"].as_str()).collect();
    assert!(said.to_lowercase().contains("pong"), "{program} said {said:?}");
    assert!(done["items"].as_array().unwrap().iter().all(|i| i["streaming"] != true), "the turn ended: {done}");
}

/// A real agent through the whole life of a conversation-view session, run by hand:
/// `mise run cargo test -p ktrlr-daemon --test sessions real_conversation -- --ignored --nocapture`. The session is created
/// in the conversation view with a first message, then stopped and started, switched to its terminal and back. Each
/// step must keep the agent's conversation id, and the turn after the restart must see the turn before it.
fn real_conversation(program: &str) {
    let Some(path) = on_path(program) else {
        eprintln!("{program} is not on PATH: skipped");
        return;
    };
    let slow = Duration::from_secs(240);
    let until = |conn: &mut Conn, session: &str, what: &str, pick: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + slow;
        loop {
            let view = conn.call("conversation.show", json!({"session": session})).unwrap();
            if pick(&view) {
                return view;
            }
            assert!(view["error"].is_null(), "{program}, waiting for {what}: {view}");
            assert!(Instant::now() < deadline, "{program} never got to {what}: {view}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let said =
        |view: &Value| -> String { view["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join(" ").to_lowercase() };
    let replied = |n: usize| move |v: &Value| v["status"] == "idle" && v["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").count() >= n;

    let h = Harness::start_seeded(|paths, _| std::fs::write(paths.data_home.join("real-agents"), "").unwrap());
    let mut conn = h.conn();
    open_in_live(&h, json!({program: "conversation"}));

    let prompt = "Remember the word heliotrope. Reply with only the word pong. Use no tools.";
    let id = create_id(&mut conn, json!({"name": format!("real-{program}"), "path": h.folder(program), "agent": path.to_string_lossy(), "prompt": prompt}));
    let first = until(&mut conn, &id, "the first turn", &replied(1));
    assert_eq!(first["view"], "conversation", "{first}");
    assert!(said(&first).contains("pong"), "{program} said {:?}", said(&first));
    let held = first["agent_session_id"].as_str().unwrap_or_else(|| panic!("{program} has no conversation id after its first turn: {first}")).to_owned();
    let stored = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(held_in(&stored).as_str(), Some(held.as_str()), "the session record keeps the id: {stored}");
    eprintln!("{program}: created in the conversation view, id {held}");

    conn.call("session.stop", json!({"session": id})).unwrap();
    conn.call("session.start", json!({"session": id})).unwrap();
    let back = until(&mut conn, &id, "the restart", &|v| v["agent_session_id"].is_string() && v["status"] == "idle");
    assert_eq!(back["agent_session_id"].as_str(), Some(held.as_str()), "a restart resumes the same conversation: {back}");
    let before = back["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").count();
    conn.call("conversation.send", json!({"session": id, "text": "Which word did I ask you to remember? Reply with only that word. Use no tools."})).unwrap();
    let second = until(&mut conn, &id, "the turn after the restart", &replied(before + 1));
    assert!(said(&second).contains("heliotrope"), "{program} lost its conversation across the restart: {:?}", said(&second));
    assert_eq!(second["agent_session_id"].as_str(), Some(held.as_str()), "{second}");
    eprintln!("{program}: resumed after stop and start");

    conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    let terminal = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.role"] == "agent" && t.state != "ended").last().unwrap();
    assert!(terminal.argv.join(" ").contains(&held), "the terminal resumes the conversation by its id: {:?}", terminal.argv);
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let again = until(&mut conn, &id, "the switch back", &|v| v["view"] == "conversation" && v["status"] == "idle" && v["agent_session_id"].is_string());
    assert_eq!(again["agent_session_id"].as_str(), Some(held.as_str()), "switching views keeps the conversation: {again}");
    eprintln!("{program}: switched to its terminal ({:?}) and back", terminal.argv);
}

/// A real agent in a chat of an agent workspace, and in an agent tab opened beside a running conversation, run by hand
/// as `real_conversation`. Both start in the conversation view and answer; the chat keeps its conversation across a
/// restart, and the tab keeps a conversation id of its own.
fn real_chat_and_tab(program: &str) {
    let Some(path) = on_path(program) else {
        eprintln!("{program} is not on PATH: skipped");
        return;
    };
    let slow = Duration::from_secs(240);
    let until = |conn: &mut Conn, params: Value, what: &str, pick: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + slow;
        loop {
            let view = conn.call("conversation.show", params.clone()).unwrap();
            if pick(&view) {
                return view;
            }
            assert!(view["error"].is_null(), "{program}, waiting for {what}: {view}");
            assert!(Instant::now() < deadline, "{program} never got to {what}: {view}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let said =
        |view: &Value| -> String { view["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join(" ").to_lowercase() };
    let replied = |n: usize| move |v: &Value| v["status"] == "idle" && v["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").count() >= n;
    let assistants = |v: &Value| v["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").count();

    let h = Harness::start_seeded(|paths, _| std::fs::write(paths.data_home.join("real-agents"), "").unwrap());
    let mut conn = h.conn();
    open_in_live(&h, json!({program: "conversation"}));

    let workspace = conn.call("workspace.create", json!({"plugin": "personal", "machine": "local", "dir": format!("ws-{program}"), "name": "Real"})).unwrap();
    let workspace = workspace["id"].as_str().unwrap().to_owned();
    let prompt = "Remember the word heliotrope. Reply with only the word pong. Use no tools.";
    let chat = create(&mut conn, json!({"name": format!("chat-{program}"), "workspace": workspace, "agent": path.to_string_lossy(), "prompt": prompt}))
        .unwrap_or_else(|e| panic!("{program}: the chat was not created: {e}"));
    let chat = chat["id"].as_str().unwrap().to_owned();
    let me = json!({"session": chat});
    let first = until(&mut conn, me.clone(), "the chat's first turn", &replied(1));
    assert!(said(&first).contains("pong"), "{program} said {:?}", said(&first));
    let held = first["agent_session_id"].as_str().unwrap_or_else(|| panic!("{program}: the chat has no conversation id: {first}")).to_owned();
    conn.call("session.stop", me.clone()).unwrap();
    conn.call("session.start", me.clone()).unwrap();
    let back = until(&mut conn, me.clone(), "the chat's restart", &|v| v["agent_session_id"].is_string() && v["status"] == "idle");
    assert_eq!(back["agent_session_id"].as_str(), Some(held.as_str()), "a restarted chat resumes its conversation: {back}");
    let before = assistants(&back);
    conn.call("conversation.send", json!({"session": chat, "text": "Which word did I ask you to remember? Reply with only that word. Use no tools."})).unwrap();
    let second = until(&mut conn, me.clone(), "the chat's turn after the restart", &replied(before + 1));
    assert!(said(&second).contains("heliotrope"), "{program}'s chat lost its conversation: {:?}", said(&second));
    eprintln!("{program}: chat created, answered and resumed, id {held}");

    let id = create_id(&mut conn, json!({"name": format!("tab-{program}"), "path": h.folder(program), "agent": path.to_string_lossy(), "prompt": "Reply with only the word pong. Use no tools."}));
    until(&mut conn, json!({"session": id}), "the main agent's turn", &replied(1));
    let opened = conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    let tab = opened["conversation"]["terminal"].as_str().unwrap_or_else(|| panic!("{program}: no conversation tab beside a running agent: {opened}")).to_owned();
    let tab_view = json!({"session": id, "terminal": tab});
    conn.call("conversation.send", json!({"session": id, "terminal": tab, "text": prompt})).unwrap();
    let tab_first = until(&mut conn, tab_view.clone(), "the tab's first turn", &replied(1));
    let tab_id = tab_first["agent_session_id"].as_str().unwrap_or_else(|| panic!("{program}: the tab has no conversation id: {tab_first}")).to_owned();
    let main_id = conn.call("conversation.show", json!({"session": id, "agent": program})).unwrap()["agent_session_id"].as_str().unwrap().to_owned();
    assert_ne!(tab_id, main_id, "the tab has a conversation of its own");
    let stored = conn.call("session.show", json!({"session": id})).unwrap();
    assert_eq!(agent_entry(&stored, &tab)["conversation"].as_str(), Some(tab_id.as_str()), "{stored}");
    eprintln!("{program}: agent tab {tab} answered under its own id {tab_id}");
}

/// A real agent asked to pick A or B through its own ask channel, run by hand:
/// `mise run cargo test -p ktrlr-daemon --test sessions real_ask -- --ignored --nocapture`. It skips when the program is not
/// on PATH. A question card must arrive as an asking `ask_person` item, and the agent must go on with the person's
/// pick. pi has no ask tool of its own, so its run loads a small extension whose tool asks through a select dialog;
/// an ACP agent asks through form elicitation, which needs a version that sends it (OpenCode 2.x, for one).
/// `KTRLR_REAL_AGENT_ARGS` adds words to the agent line, such as a model whose login works on this machine.
fn real_ask(program: &str) {
    let Some(path) = on_path(program) else {
        eprintln!("{program} is not on PATH: skipped");
        return;
    };
    let h = Harness::start_seeded(|paths, _| std::fs::write(paths.data_home.join("real-agents"), "").unwrap());
    let mut conn = h.conn();
    open_in_live(&h, json!({program: "conversation"}));
    let (agent, prompt) = if program == "pi" {
        let extension = h.dir.path().join("pick.ts");
        std::fs::write(&extension, PI_PICK_EXTENSION).unwrap();
        (format!("{} -e {}", path.to_string_lossy(), extension.to_string_lossy()), "Call the pick tool once, then reply with only the letter it says the person picked.")
    } else {
        (path.to_string_lossy().into_owned(), "Ask me to pick A or B with a form question (elicitation), not in text. Then reply with only the letter I picked.")
    };
    let agent = match std::env::var("KTRLR_REAL_AGENT_ARGS") {
        Ok(args) if !args.trim().is_empty() => format!("{agent} {args}"),
        _ => agent,
    };
    let id = create_id(&mut conn, json!({"name": format!("ask-{program}"), "path": h.folder(program), "agent": agent, "prompt": prompt}));
    let deadline = Instant::now() + Duration::from_secs(240);
    let (request, question) = loop {
        let view = conn.call("conversation.show", json!({"session": id})).unwrap();
        let asking = view["items"].as_array().unwrap().iter().find_map(|i| {
            let tool = &i["tool"];
            (tool["name"] == "ask_person" && tool["status"] == "asking").then(|| (tool["request"].as_str().unwrap().to_owned(), tool["input"]["questions"][0].clone()))
        });
        if let Some(found) = asking {
            break found;
        }
        assert!(view["error"].is_null(), "{program}: {view}");
        assert!(view["status"] != "idle" || Instant::now() < deadline - Duration::from_secs(200), "{program} finished its turn without asking: {view}");
        assert!(Instant::now() < deadline, "{program} never asked: {view}");
        // timing: a real agent takes minutes, longer than test_support's PATIENCE, so this polls on its own 240 s deadline
        std::thread::sleep(Duration::from_millis(300));
    };
    eprintln!("{program}: a question card arrived: {question}");
    let pick = question["options"].as_array().and_then(|o| o.iter().find(|o| o["label"].as_str().is_some_and(|l| l.contains('B')))).and_then(|o| o["label"].as_str()).unwrap_or("B").to_owned();
    conn.call("conversation.answer", json!({"session": id, "request": request, "answers": {question["id"].as_str().unwrap(): [pick]}})).unwrap();
    let done = loop {
        let view = conn.call("conversation.show", json!({"session": id})).unwrap();
        let replied = view["items"].as_array().unwrap().iter().any(|i| i["kind"] == "assistant" && i["text"].as_str().is_some_and(|t| !t.trim().is_empty()));
        if view["status"] == "idle" && replied {
            break view;
        }
        assert!(Instant::now() < deadline, "{program} never went on after the answer: {view}");
        // timing: a real agent takes minutes, longer than test_support's PATIENCE, so this polls on its own 240 s deadline
        std::thread::sleep(Duration::from_millis(300));
    };
    let said: String = done["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "assistant").filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join(" ");
    assert!(said.to_lowercase().contains('b'), "{program} did not go on with the pick: {said:?}");
    eprintln!("{program}: answered B, and the agent said {said:?}");
}

/// A pi extension with one tool that asks the person to pick A or B through `ctx.ui.select`. It imports nothing, so pi
/// loads it from any folder.
const PI_PICK_EXTENSION: &str = r#"export default function (pi) {
  pi.registerTool({
    name: "pick",
    label: "Pick",
    description: "Ask the person to pick A or B. Returns the letter they picked.",
    parameters: { type: "object", properties: {} },
    async execute(_id, _params, _signal, _update, ctx) {
      const choice = await ctx.ui.select("Pick A or B", ["A", "B"]);
      return { content: [{ type: "text", text: `The person picked ${choice ?? "nothing"}` }], details: {} };
    },
  });
}
"#;

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_ask_pi() {
    real_ask("pi");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_ask_opencode() {
    real_ask("opencode");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_ask_gemini() {
    real_ask("gemini");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_ask_copilot() {
    real_ask("copilot");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_chat_and_tab_claude() {
    real_chat_and_tab("claude");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_chat_and_tab_codex() {
    real_chat_and_tab("codex");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_chat_and_tab_opencode() {
    real_chat_and_tab("opencode");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_chat_and_tab_pi() {
    real_chat_and_tab("pi");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_conversation_claude() {
    real_conversation("claude");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_conversation_codex() {
    real_conversation("codex");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_conversation_opencode() {
    real_conversation("opencode");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn real_conversation_pi() {
    real_conversation("pi");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn acp_real_opencode() {
    acp_real("opencode");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn acp_real_gemini() {
    acp_real("gemini");
}

#[test]
#[ignore = "runs a real agent: by hand, with the agent installed"]
fn acp_real_copilot() {
    acp_real("copilot");
}

#[test]
fn an_acp_agent_offers_its_own_modes_models_and_commands_and_gets_ktrls_mcp_server() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"agent_wiring": {"gemini": {"mcp": true}}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    let folder = h.folder("acpmodes");
    let bin = h.dir.path().join("bin");
    let gemini = executable(&bin.join("gemini"), STUB_ACP);
    let view = create(&mut conn, json!({"name": "acpm", "path": folder, "agent": gemini.to_string_lossy()})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();

    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let ready = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["commands"].as_array().is_some_and(|c| c.iter().any(|c| c["insert"] == "/compress")));
    assert_eq!((ready["modes"].clone(), ready["mode"].as_str(), ready["model"].as_str()), (json!(["default", "yolo"]), Some("default"), Some("fast")), "{ready}");
    assert_eq!(ready["mode_info"][1]["hint"], "Runs every tool");
    let models: Vec<&str> = ready["models"].as_array().unwrap().iter().map(|m| m["label"].as_str().unwrap()).collect();
    assert_eq!(models, ["Fast", "Smart"]);
    let lines = std::fs::read_to_string(bin.join("gemini.lines")).unwrap();
    let new = lines.lines().find(|l| l.contains(r#""method":"session/new""#)).unwrap();
    let new: Value = serde_json::from_str(new).unwrap();
    assert_eq!((new["params"]["mcpServers"][0]["name"].as_str(), new["params"]["mcpServers"][0]["args"].clone()), (Some("ktrl"), json!(["mcp"])), "agent_wiring turns on ktrl's MCP server: {new}");

    let refused = conn.call("conversation.mode", json!({"session": id, "mode": "plan"})).unwrap_err();
    assert!(refused.to_string().contains("one of: default, yolo"), "{refused}");
    conn.call("conversation.mode", json!({"session": id, "mode": "yolo"})).unwrap();
    conn.call("conversation.model", json!({"session": id, "model": "smart"})).unwrap();
    let chosen = conversation_until(&mut conn, &id, |v| v["mode"] == "yolo" && v["model"] == "smart");
    assert_eq!(chosen["error"], Value::Null, "{chosen}");
    wait_until("the agent gets the mode and model", || {
        let lines = std::fs::read_to_string(bin.join("gemini.lines")).unwrap();
        lines.contains(r#""modeId":"yolo""#) && lines.contains(r#""configId":"model""#) && lines.contains(r#""value":"smart""#)
    });
}

#[test]
fn an_agents_open_in_setting_picks_the_view_its_new_sessions_and_tabs_start_in() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let claude = claude.to_string_lossy().into_owned();
    let agent_rows = |conn: &mut Conn, id: &str| -> Vec<Value> {
        let view = conn.call("session.show", json!({"session": id})).unwrap();
        view["terminals"].as_array().unwrap().iter().filter(|t| t["role"] == "agent").cloned().collect()
    };

    let first = create_id(&mut conn, json!({"name": "terminal-first", "path": h.folder("one"), "agent": claude}));
    let rows = agent_rows(&mut conn, &first);
    assert_eq!(rows.len(), 1, "off, the default, a new session's agent starts in its terminal: {rows:?}");
    assert_eq!((rows[0]["conversation"].as_bool(), rows[0].get("conversation_off")), (Some(true), None), "the view is offered whatever the setting: {rows:?}");
    assert_eq!(conn.call("conversation.show", json!({"session": first})).unwrap()["view"], "terminal");
    let aider = conn.call("agent.view", json!({"agent": "aider", "view": "conversation"})).unwrap_err();
    assert!(aider.to_string().contains("aider has no conversation view"), "{aider}");

    let file = h.paths.config_home.join("daemon.json");
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(&file, json!({"agents": {"open_in": {"claude": "conversation"}}}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
    let detected = conn.call("agent.detect", json!({"commands": ["claude", "aider"]})).unwrap();
    assert_eq!(detected["agents"][0]["view"], json!({"current": "conversation"}), "a daemon.json edit applies live");
    assert!(detected["agents"][1]["view"]["unavailable"].as_str().is_some_and(|why| why.contains("no conversation view")), "{detected}");
    assert!(detected["agents"][0].get("switch").is_none(), "without switch_from no answer offers a switch: {detected}");
    let offered = conn.call("agent.detect", json!({"commands": ["claude", "pi", "gemini", "aider"], "switch_from": "claude --model opus"})).unwrap();
    let how: Vec<Value> = offered["agents"].as_array().unwrap().iter().map(|a| a.get("switch").cloned().unwrap_or(Value::Null)).collect();
    assert_eq!(how, [Value::Null, json!("transcript"), json!("handoff"), Value::Null], "the session's own agent and one with no conversation view get none: {offered}");
    assert_eq!(conn.call("conversation.show", json!({"session": first})).unwrap()["view"], "terminal", "a started agent keeps its view");

    let second = create_id(&mut conn, json!({"name": "conversation-first", "path": h.folder("two"), "agent": claude, "prompt": "say hi"}));
    assert!(agent_rows(&mut conn, &second).is_empty(), "on, the new session's agent gets no terminal");
    let started = conversation_until(&mut conn, &second, |v| v["items"].as_array().unwrap().iter().any(|i| i["kind"] == "user" && i["text"] == "say hi"));
    assert_eq!(started["view"], "conversation", "the create prompt is the conversation's first message: {started}");

    let opened = conn.call("session.open", json!({"session": first, "terminal": "agent"})).unwrap();
    assert_eq!((opened.get("terminal"), opened["conversation"]["terminal"].as_str()), (None, Some("claude-2")), "a new tab beside a running agent opens in the conversation: {opened}");
    assert_eq!(agent_rows(&mut conn, &first).len(), 1, "no second agent terminal");
    let extra = conn.call("conversation.show", json!({"session": first, "terminal": "claude-2"})).unwrap();
    assert_eq!(extra["view"], "conversation", "{extra}");

    conn.call("agent.view", json!({"agent": "claude", "view": "terminal"})).unwrap();
    let back = conn.call("session.open", json!({"session": first, "terminal": "agent"})).unwrap();
    assert!(back["terminal"].is_string() && back.get("conversation").is_none(), "off again, a new tab is a terminal: {back}");
    conn.call("conversation.switch", json!({"session": first, "agent": "claude", "view": "conversation"})).unwrap();
    conn.call("session.stop", json!({"session": first})).unwrap();
    conn.call("session.start", json!({"session": first})).unwrap();
    assert_eq!(conn.call("conversation.show", json!({"session": first, "agent": "claude"})).unwrap()["view"], "conversation", "a restart keeps the view the agent was left in");
}

/// claude's structured mode skips its folder-trust question, so an agent that starts in the conversation view would meet
/// it only when the person switches it to a terminal. The daemon trusts the checkout first, as it does a chat's folder
/// (t-vmrnnwoa).
#[test]
fn a_session_whose_agent_starts_in_the_conversation_view_has_its_checkout_trusted_for_claude() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    open_in_live(&h, json!({"claude": "conversation"}));
    let config = h.paths.data_home.join("claude/.claude.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, json!({"numStartups": 3}).to_string()).unwrap();

    let folder = h.folder("convo");
    let id = create_id(&mut conn, json!({"name": "convo", "path": &folder, "agent": claude.to_string_lossy()}));
    assert_eq!(conn.call("conversation.show", json!({"session": id})).unwrap()["view"], "conversation");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    let resolved = std::fs::canonicalize(&folder).unwrap();
    assert_eq!(file["projects"][resolved.to_string_lossy().as_ref()]["hasTrustDialogAccepted"], true, "{file}");
    assert_eq!(file["numStartups"], 3, "the rest of the person's config stays");
}

/// t-l1iw411l: opening the agent of a session whose main agent is in the conversation view but does not run (a stopped
/// session, a restarted daemon) started an extra agent, claude-2, with an empty conversation. It opens the main agent's
/// conversation again; an extra comes only beside a main agent that runs.
#[test]
fn opening_the_agent_of_a_conversation_view_session_whose_agent_does_not_run_reopens_its_conversation() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    open_in_live(&h, json!({"claude": "conversation"}));
    let id = create_id(&mut conn, json!({"name": "reopen", "path": h.folder("reopen"), "agent": claude.to_string_lossy()}));
    let open_agents = |conn: &mut Conn| conn.call("session.show", json!({"session": id})).unwrap()["agents"].as_array().unwrap().iter().filter(|a| a["state"] != "closed").count();

    conn.call("session.stop", json!({"session": id})).unwrap();
    let opened = conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    assert_eq!((opened.get("terminal"), opened["conversation"]["terminal"].as_str()), (None, Some("claude")), "the first agent's conversation, no claude-2: {opened}");
    assert_eq!(open_agents(&mut conn), 1, "no second agent beside it");
    assert_eq!(opened["session"]["state"], "active");
    assert_eq!(conn.call("conversation.show", json!({"session": id})).unwrap()["view"], "conversation");

    // With terminals the default again, the main agent's own view still decides: its conversation, not a new terminal.
    conn.call("agent.view", json!({"agent": "claude", "view": "terminal"})).unwrap();
    conn.call("session.stop", json!({"session": id})).unwrap();
    let opened = conn.call("session.open", json!({"session": id, "terminal": "agent"})).unwrap();
    assert_eq!((opened.get("terminal"), opened["conversation"]["terminal"].as_str()), (None, Some("claude")), "{opened}");
    assert_eq!(open_agents(&mut conn), 1);
}

#[test]
fn a_daemon_json_with_agents_views_moves_them_to_agents_open_in_at_start() {
    let h = Harness::start_seeded(|paths, _| {
        std::fs::create_dir_all(&paths.config_home).unwrap();
        let old = json!({"log": "info", "agents": {"default": "codex", "views": {"claude": "conversation", "pi": "conversation"}, "open_in": {"pi": "terminal"}}});
        std::fs::write(paths.config_home.join("daemon.json"), old.to_string()).unwrap();
    });
    let file: Value = serde_json::from_str(&std::fs::read_to_string(h.paths.config_home.join("daemon.json")).unwrap()).unwrap();
    assert_eq!(file["agents"], json!({"default": "codex", "open_in": {"claude": "conversation", "pi": "terminal"}}), "an entry open_in has wins");
    assert_eq!(file["log"], "info");
    let mut conn = h.conn();
    let detected = conn.call("agent.detect", json!({"commands": ["claude"]})).unwrap();
    assert_eq!(detected["agents"][0]["view"]["current"], "conversation");
    assert!(!h.paths.config_home.join("daemon.error").exists(), "the moved file loads");
}

#[test]
fn switching_a_tab_that_runs_another_agent_than_the_session_shows_that_agent_and_not_the_sessions() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let claude = executable(&bin.join("claude"), STUB_CLAUDE);
    let claude = claude.to_string_lossy().into_owned();
    let id = create_id(&mut conn, json!({"name": "mixed", "path": h.folder("mixed"), "agent": "pi"}));
    let wrapped = |line: &str| json!(["/bin/sh", "-c", format!("{line}; exec sh -i")]);
    conn.call("session.open", json!({"session": id, "terminal": "claude", "argv": wrapped(&claude), "role": "agent", "agent": claude})).unwrap();
    conn.call("session.open", json!({"session": id, "terminal": "aider", "argv": wrapped("aider"), "role": "agent", "agent": "aider"})).unwrap();

    let shown = conn.call("conversation.switch", json!({"session": id, "terminal": "claude", "view": "conversation"})).unwrap();
    assert_eq!(shown["agent"], "claude", "the tab's own agent, not the session's pi: {shown}");
    conn.call("conversation.send", json!({"session": id, "terminal": "claude", "text": "hello"})).unwrap();
    wait_until("claude to start", || std::fs::read_to_string(format!("{claude}.args")).is_ok_and(|a| a.contains("--input-format stream-json")));
    assert!(h.fake.terminals().iter().any(|t| t.labels["ktrlr.terminal"] == "pi" && t.labels["ktrlr.role"] == "agent" && t.state != "ended"), "the session's pi keeps running");

    let back = conn.call("conversation.switch", json!({"session": id, "terminal": "claude", "view": "terminal", "force": true})).unwrap();
    assert_eq!(back["view"], "terminal", "{back}");
    let terminal = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.terminal"] == "claude" && t.state != "ended").last().unwrap();
    assert!(terminal.argv.join(" ").contains(&claude), "the terminal resumes claude: {:?}", terminal.argv);

    let refused = conn.call("conversation.switch", json!({"session": id, "terminal": "aider", "view": "conversation"})).unwrap_err();
    assert!(refused.to_string().contains("agent aider of session") && refused.to_string().contains("runs aider, which has no conversation view"), "{refused}");
}

#[test]
fn an_acp_conversation_resumes_in_its_terminal_and_through_session_load_after_a_switch_and_a_restart() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let gemini = executable(&bin.join("gemini"), STUB_ACP);
    std::fs::write(bin.join("gemini.load"), "").unwrap();
    let lines = || std::fs::read_to_string(bin.join("gemini.lines")).unwrap_or_default();
    let id = create_id(&mut conn, json!({"name": "acpload", "path": h.folder("acpload"), "agent": gemini.to_string_lossy()}));

    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    conn.call("conversation.send", json!({"session": id, "text": "make a file"})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "blocked");
    conn.call("conversation.answer", json!({"session": id, "request": "100", "allow": true})).unwrap();
    conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["agent_session_id"] == "acp-s1");

    conn.call("conversation.switch", json!({"session": id, "view": "terminal"})).unwrap();
    let terminal = h.fake.terminals().into_iter().filter(|t| t.labels["ktrlr.role"] == "agent" && t.state != "ended").last().unwrap();
    assert!(terminal.argv.join(" ").contains("--resume acp-s1"), "the terminal resumes the agent's conversation: {:?}", terminal.argv);

    let before = lines().lines().filter(|l| l.contains(r#""method":"session/load""#)).count();
    conn.call("conversation.switch", json!({"session": id, "view": "conversation"})).unwrap();
    let back = conversation_until(&mut conn, &id, |v| v["status"] == "idle" && v["items"].as_array().is_some_and(|i| i.iter().any(|i| i["text"] == "made it earlier")));
    assert!(back["items"].as_array().unwrap().iter().all(|i| i["streaming"] != true), "the replay is settled: {back}");
    let users = back["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "user").count();
    assert_eq!(users, 1, "the replay replaces the items of the earlier process, it does not add to them: {back}");
    let loads: Vec<String> = lines().lines().filter(|l| l.contains(r#""method":"session/load""#)).map(str::to_owned).collect();
    assert_eq!(loads.len(), before + 1, "{loads:?}");
    assert!(loads.last().unwrap().contains(r#""sessionId":"acp-s1""#), "{loads:?}");

    conn.call("session.stop", json!({"session": id})).unwrap();
    let read = conn.call("session.read", json!({"session": id})).unwrap();
    assert!(read["text"].as_str().unwrap().contains("made it earlier"), "what this daemon saw stays readable: {read}");
    conn.call("session.start", json!({"session": id})).unwrap();
    wait_until("the agent to load its conversation again", || lines().lines().filter(|l| l.contains(r#""method":"session/load""#)).count() == before + 2);
}

// The no-main-agent design (t-w301wvgn): every agent of a session or chat is a row, and the daemon opens, closes, stops, starts,
// revives and switches an agent by its row.

/// Writes `agents` into daemon.json under the running daemon and waits until it applies.
fn agents_config_live(h: &Harness, agents: Value) {
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
    std::fs::create_dir_all(&h.paths.config_home).unwrap();
    std::fs::write(h.paths.config_home.join("daemon.json"), json!({"agents": agents}).to_string()).unwrap();
    sub.event_matching(|kind, _| kind == "config.changed");
}

fn exit_terminal(h: &Harness, terminal: &Terminal) {
    h.fake.exit(&terminal.address, 0);
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();
}

#[test]
fn opening_a_program_again_brings_back_its_closed_agent_and_never_reuses_a_running_one() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let id = create_id(&mut conn, json!({"name": "again", "path": h.folder("again"), "agent": "claude"}));
    let opened = |conn: &mut Conn, agent: &str| conn.call("session.open", json!({"session": id, "terminal": "agent", "agent": agent})).unwrap();

    assert_eq!(opened(&mut conn, "pi")["agent"], "pi");
    assert_eq!(opened(&mut conn, "claude")["agent"], "claude-2", "a claude runs: a second one is a new agent");
    assert_eq!(opened(&mut conn, "pi")["agent"], "pi-2", "so is a second pi");
    let held = live_agents(&h, "claude-2").pop().unwrap().labels["ktrlr.agent_session"].clone();

    conn.call("conversation.close", json!({"session": id, "agent": "claude-2"})).unwrap();
    assert!(live_agents(&h, "claude-2").is_empty(), "the close ends that agent's terminal");
    assert_eq!(live_agents(&h, "claude").len() + live_agents(&h, "pi").len() + live_agents(&h, "pi-2").len(), 3, "and no other");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal"), row("pi", "running", "terminal"), row("claude-2", "closed", "terminal"), row("pi-2", "running", "terminal")]);

    let again = opened(&mut conn, "claude");
    assert_eq!(again["agent"], "claude-2", "the closed agent comes back under its name, not as claude-3");
    let back = live_agents(&h, "claude-2").pop().expect("it runs again");
    assert_eq!(back.labels["ktrlr.agent_session"], held, "on its own conversation");
    assert_eq!(agent_rows(&mut conn, &id).len(), 4, "no fifth row");
}

#[test]
fn closing_one_agent_of_a_two_agent_chat_leaves_the_chat_and_the_other_agent_running_and_the_last_close_stops_it() {
    let h = chat_harness();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let id = create_chat(&mut conn);
    let claudes = held_conversation(&mut conn, &id);
    conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    h.changes.send(vec![Change::Snapshot(h.fake.terminals())]).unwrap();

    // The x on an agent that is not the oldest never stops the chat (t-rcuruobn, the daemon's half).
    conn.call("conversation.close", json!({"session": &id, "agent": "pi"})).unwrap();
    let shown = conn.call("session.show", json!({"session": &id})).unwrap();
    assert_eq!(shown["state"], "active", "{shown}");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal"), row("pi", "closed", "terminal")]);
    assert_eq!(live_agents(&h, "claude").len(), 1, "claude runs on");

    // An agent that exits closes itself, and nobody else.
    conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    let pi = live_agents(&h, "pi").pop().unwrap();
    exit_terminal(&h, &pi);
    wait_until("pi's row to close", || agent_rows(&mut conn, &id)[1].1 == "closed");
    let shown = conn.call("session.show", json!({"session": &id})).unwrap();
    assert_eq!((shown["state"].as_str(), live_agents(&h, "claude").len()), (Some("active"), 1), "{shown}");

    // The last agent closing stops the chat, and a start brings that agent back on its conversation.
    conn.call("conversation.close", json!({"session": &id, "agent": "claude"})).unwrap();
    wait_for_state(&mut conn, &id, "stopped");
    assert!(chat_terminals(&h).iter().all(|t| t.state == "finished"), "no agent runs: {:?}", chat_terminals(&h));
    conn.call("session.start", json!({"session": &id})).unwrap();
    let back = live_agents(&h, "claude").pop().expect("the chat's last agent runs again");
    assert_eq!(back.labels["ktrlr.agent_session"], claudes);
    assert!(live_agents(&h, "pi").is_empty(), "the pi that closed earlier stays closed");
}

#[test]
fn closing_the_only_agent_of_a_code_session_leaves_it_active_with_its_shells() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let id = create_id(&mut conn, json!({"name": "shells", "path": h.folder("shells"), "agent": "claude"}));
    conn.call("conversation.close", json!({"session": &id, "agent": "claude"})).unwrap();
    let shown = conn.call("session.show", json!({"session": &id})).unwrap();
    assert_eq!(shown["state"], "active", "{shown}");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "closed", "terminal")]);
    assert!(h.fake.terminals().iter().any(|t| t.labels["ktrlr.terminal"] == "shell"), "the shell stays");
    conn.call("session.stop", json!({"session": &id})).unwrap();
    conn.call("session.start", json!({"session": &id})).unwrap();
    assert!(live_agents(&h, "claude").is_empty(), "an agent closed before the stop stays closed");
}

#[test]
fn stopping_and_starting_a_session_brings_back_each_agent_in_its_own_view_on_its_own_conversation() {
    let h = Harness::start();
    let mut conn = h.conn();
    let bin = h.dir.path().join("bin");
    let (claude, pi) = (executable(&bin.join("claude"), STUB_CLAUDE), executable(&bin.join("pi"), STUB_PI));
    agents_config_live(&h, json!({"profiles": {"pi": {"command": pi.to_string_lossy()}}, "open_in": {"pi": "conversation"}}));
    let id = create_id(&mut conn, json!({"name": "both", "path": h.folder("both"), "agent": claude.to_string_lossy()}));
    let opened = conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    assert!(opened["terminal"].is_null() && opened["agent"] == "pi", "pi opens in the conversation view: {opened}");
    let claude_id = held_conversation(&mut conn, &id);
    let pi_id = conn.call("session.show", json!({"session": &id})).unwrap()["agents"][1]["conversation"].as_str().expect("pi holds its own conversation").to_owned();
    assert_ne!(claude_id, pi_id);
    args_until(&bin.join("pi.args"), |a| a.contains(&pi_id));

    conn.call("session.stop", json!({"session": &id})).unwrap();
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "stopped", "terminal"), row("pi", "stopped", "conversation")]);
    assert!(live_agents(&h, "claude").is_empty());

    conn.call("session.start", json!({"session": &id})).unwrap();
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal"), row("pi", "running", "conversation")]);
    let back = live_agents(&h, "claude").pop().expect("claude runs in its terminal again");
    assert_eq!(back.labels["ktrlr.agent_session"], claude_id);
    assert!(launched_line(&back).contains(&claude_id) && !launched_line(&back).contains(&pi_id), "{}", launched_line(&back));
    let starts = args_until(&bin.join("pi.args"), |a| a.matches(&pi_id).count() >= 2);
    assert!(!starts.contains(&claude_id), "pi runs its own conversation: {starts}");
    assert_eq!(held_conversation(&mut conn, &id), claude_id, "and claude keeps its own");
}

/// The bug behind t-w301wvgn: `chats::start` brought back only the main agent. Every agent that ran at the stop comes back, each on its own conversation.
#[test]
fn starting_a_stopped_chat_brings_back_every_agent_that_ran_at_the_stop() {
    let h = chat_harness();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let id = create_chat(&mut conn);
    conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    let held = |h: &Harness, name: &str| live_agents(h, name).pop().unwrap().labels["ktrlr.agent_session"].clone();
    let (claude_id, pi_id) = (held(&h, "claude"), held(&h, "pi"));

    conn.call("session.stop", json!({"session": &id})).unwrap();
    assert!(live_agents(&h, "claude").is_empty() && live_agents(&h, "pi").is_empty());
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "stopped", "terminal"), row("pi", "stopped", "terminal")]);

    conn.call("session.start", json!({"session": &id})).unwrap();
    assert_eq!((held(&h, "claude"), held(&h, "pi")), (claude_id.clone(), pi_id.clone()), "each agent holds its own conversation again");
    let line = launched_line(&live_agents(&h, "pi").pop().unwrap());
    assert!(line.contains(&pi_id) && !line.contains(&claude_id), "{line}");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal"), row("pi", "running", "terminal")]);
}

/// A chat with claude and pi in conversation views: both come back on `session.start`, each on its own conversation.
#[cfg(unix)]
#[test]
fn a_chat_with_claude_and_pi_in_conversation_views_brings_both_back_on_start() {
    let h = Harness::start_seeded(|paths, _| {
        let (claude, pi) = (executable(&paths.config_home.join("bin/claude"), STUB_CLAUDE), executable(&paths.config_home.join("bin/pi"), STUB_PI));
        let dir = paths.config_home.join("workspaces/cv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Cv\n").unwrap();
        let agents = json!({"profiles": {"claude": {"command": claude.to_string_lossy()}, "pi": {"command": pi.to_string_lossy()}}, "open_in": {"claude": "conversation", "pi": "conversation"}});
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": agents}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let bin = h.paths.config_home.join("bin");
    let created = conn.call("session.create", json!({"name": "Two views", "workspace": "local/workspace/personal:cv"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    let claude_id = held_in(&created).as_str().expect("claude holds an id").to_owned();
    let opened = conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    assert!(opened["terminal"].is_null() && opened["agent"] == "pi", "{opened}");
    let pi_id = conn.call("session.show", json!({"session": &id})).unwrap()["agents"][1]["conversation"].as_str().expect("pi holds an id").to_owned();
    args_until(&bin.join("claude.args"), |a| a.contains(&claude_id));
    args_until(&bin.join("pi.args"), |a| a.contains(&pi_id));

    conn.call("session.stop", json!({"session": &id})).unwrap();
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "stopped", "conversation"), row("pi", "stopped", "conversation")]);
    conn.call("session.start", json!({"session": &id})).unwrap();
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "conversation"), row("pi", "running", "conversation")]);
    let claudes = args_until(&bin.join("claude.args"), |a| a.lines().count() >= 2);
    let pis = args_until(&bin.join("pi.args"), |a| a.lines().count() >= 2);
    assert!(claudes.matches(&claude_id).count() >= 2 && !claudes.contains(&pi_id), "claude restarts on its own conversation: {claudes}");
    assert!(pis.matches(&pi_id).count() >= 2 && !pis.contains(&claude_id), "pi restarts on its own conversation: {pis}");
}

/// A chat whose agents, claude and pi, both run in the conversation view.
#[cfg(unix)]
fn chat_with_claude_and_pi_in_views() -> (Harness, String) {
    let h = Harness::start_seeded(|paths, _| {
        let (claude, pi) = (executable(&paths.config_home.join("bin/claude"), STUB_CLAUDE), executable(&paths.config_home.join("bin/pi"), STUB_PI));
        let dir = paths.config_home.join("workspaces/cv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Cv\n").unwrap();
        let agents = json!({"profiles": {"claude": {"command": claude.to_string_lossy()}, "pi": {"command": pi.to_string_lossy()}}, "open_in": {"claude": "conversation", "pi": "conversation"}});
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": agents}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Two views", "workspace": "local/workspace/personal:cv"})).unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "conversation"), row("pi", "running", "conversation")]);
    (h, id)
}

fn ask_of(conn: &mut Conn, question: &str, extra: Value) -> Value {
    let mut params = json!({"question": question, "options": [{"label": "Yes"}, {"label": "No"}], "wait": 0});
    params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    conn.call("ask.create", params).unwrap()
}

fn pending_ask_ids(conn: &mut Conn, params: Value) -> Vec<String> {
    conn.call("ask.list", params).unwrap()["asks"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_owned()).collect()
}

/// t-y9ui3hw3: pi's `ktrl ask` showed in claude's conversation view. An ask names the agent that put it. Its card, its bell row and its
/// answer belong to that agent, and an agent that closes cancels its own asks only.
#[cfg(unix)]
#[test]
fn an_ask_in_a_chat_of_two_conversation_views_belongs_to_the_agent_that_asked() {
    let (h, id) = chat_with_claude_and_pi_in_views();
    let mut conn = h.conn();
    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let mut pi = conn_as_agent(&h, &id, None, Some("pi"));
    let mut claude = conn_as_agent(&h, &id, None, Some("claude"));

    // The core address a view agent's `ktrl` inherits from the daemon's own terminal is not its own: a view agent has no terminal.
    let from_pi = ask_of(&mut pi, "pi: which repo?", json!({"terminal": "t7"}));
    let from_claude = ask_of(&mut claude, "claude: which repo?", json!({}));
    let (pi_ask, claude_ask) = (from_pi["id"].as_str().unwrap().to_owned(), from_claude["id"].as_str().unwrap().to_owned());
    assert_eq!((from_pi["agent"].as_str(), from_pi.get("terminal")), (Some("pi"), None), "{from_pi}");
    assert_eq!(from_claude["agent"], "claude", "{from_claude}");
    sub.event_matching(|kind, data| kind == "ask.changed" && data["id"] == pi_ask.as_str() && data["agent"] == "pi" && data["status"] == "pending");

    assert_eq!(pending_ask_ids(&mut conn, json!({"session": &id, "agent": "pi"})), [pi_ask.clone()], "pi's list holds pi's ask only");
    assert_eq!(pending_ask_ids(&mut conn, json!({"session": &id, "agent": "claude"})), [claude_ask.clone()]);
    assert_eq!(pending_ask_ids(&mut conn, json!({"session": &id})).len(), 2);
    assert_eq!(kind(&conn.call("ask.list", json!({"agent": "pi"})).unwrap_err()), "invalid", "an agent belongs to a session");

    let rows = conn.call("notification.list", json!({"unread": true})).unwrap();
    let bell: Vec<(String, String)> =
        rows["notifications"].as_array().unwrap().iter().filter(|r| r["source"] == "ask").map(|r| (r["agent"].as_str().unwrap().to_owned(), r["session"].as_str().unwrap().to_owned())).collect();
    assert_eq!(bell, [("claude".to_owned(), id.clone()), ("pi".to_owned(), id.clone())], "each bell row names the agent that asked: {rows}");

    // The answer reaches the agent that waits on the ask, and no other agent's ask settles.
    let waiter = {
        let (mut waiting, ask) = (conn_as_agent(&h, &id, None, Some("pi")), pi_ask.clone());
        std::thread::spawn(move || waiting.call("ask.wait", json!({"id": ask, "wait": 20})).unwrap())
    };
    conn.call("ask.answer", json!({"id": &pi_ask, "answer": ["Yes"]})).unwrap();
    let answered = waiter.join().unwrap();
    assert_eq!((answered["status"].as_str(), answered["agent"].as_str(), answered["answer"].clone()), (Some("answered"), Some("pi"), json!(["Yes"])), "{answered}");
    assert_eq!(pending_ask_ids(&mut conn, json!({"session": &id})), [claude_ask.clone()], "claude's ask is still pending");

    // A call may name the asking agent, and it must be one of the session's.
    let named = ask_of(&mut conn, "pi again?", json!({"session": &id, "agent": "pi"}));
    assert_eq!(named["agent"], "pi", "{named}");
    let unknown = conn.call("ask.create", json!({"question": "who?", "session": &id, "agent": "nobody", "wait": 0})).unwrap_err();
    assert_eq!(kind(&unknown), "invalid", "{unknown}");
    let outside = conn.call("ask.create", json!({"question": "from outside", "session": &id, "wait": 0})).unwrap_err();
    assert_eq!(kind(&outside), "invalid", "a caller that is none of the session's agents must name one: {outside}");
    let apart = ask_of(&mut conn, "from outside any session", json!({}));
    assert!(apart.get("agent").is_none() && apart.get("session").is_none(), "an ask in no session names no agent: {apart}");
    conn.call("ask.cancel", json!({"id": apart["id"]})).unwrap();

    // Closing pi cancels pi's ask and leaves claude's.
    conn.call("conversation.close", json!({"session": &id, "agent": "pi"})).unwrap();
    let cancelled = conn.call("ask.wait", json!({"id": named["id"], "wait": 0})).unwrap();
    assert_eq!((cancelled["status"].as_str(), cancelled["note"].as_str()), (Some("cancelled"), Some("the agent closed")), "{cancelled}");
    assert_eq!(pending_ask_ids(&mut conn, json!({"session": &id})), [claude_ask.clone()], "claude's ask survives pi closing");
    conn.call("session.stop", json!({"session": &id})).unwrap();
    let stopped = conn.call("ask.wait", json!({"id": &claude_ask, "wait": 0})).unwrap();
    assert_eq!((stopped["status"].as_str(), stopped["note"].as_str()), (Some("cancelled"), Some("the session stopped")), "a stopped session cancels every ask");
}

/// A session with claude in a terminal and pi in the conversation view: each ask names its agent, and only the terminal agent's ask names a
/// terminal, which the strip over that terminal follows.
#[cfg(unix)]
#[test]
fn a_terminal_agent_and_a_conversation_view_agent_each_own_their_asks() {
    let h = Harness::start_seeded(|paths, _| {
        let (claude, pi) = (executable(&paths.config_home.join("bin/claude"), STUB_CLAUDE), executable(&paths.config_home.join("bin/pi"), STUB_PI));
        let agents = json!({"profiles": {"claude": {"command": claude.to_string_lossy()}, "pi": {"command": pi.to_string_lossy()}}, "open_in": {"pi": "conversation"}});
        std::fs::write(paths.config_home.join("daemon.json"), json!({"agents": agents}).to_string()).unwrap();
    });
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "mixed", "path": h.folder("mixed"), "agent": "claude"}));
    conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal"), row("pi", "running", "conversation")]);
    let address = live_agents(&h, "claude").pop().expect("claude runs in a terminal").address;

    let mut claude = conn_as_agent(&h, &id, None, Some("claude"));
    let mut pi = conn_as_agent(&h, &id, None, Some("pi"));
    let from_claude = ask_of(&mut claude, "claude?", json!({"terminal": &address}));
    let from_pi = ask_of(&mut pi, "pi?", json!({"terminal": &address}));
    assert_eq!((from_claude["agent"].as_str(), from_claude["terminal"].as_str()), (Some("claude"), Some(address.as_str())), "{from_claude}");
    assert_eq!((from_pi["agent"].as_str(), from_pi.get("terminal")), (Some("pi"), None), "pi runs in no terminal, so the claude terminal's strip never shows its ask: {from_pi}");

    // A person's shell that names the terminal agent still gets the strip over that agent's own terminal, not over the shell.
    let named = ask_of(&mut conn, "named?", json!({"session": &id, "agent": "claude", "terminal": "t99"}));
    assert_eq!((named["agent"].as_str(), named["terminal"].as_str()), (Some("claude"), Some(address.as_str())), "{named}");

    // The terminal agent ends: its asks are cancelled and the view agent's stays.
    exit_terminal(&h, &live_agents(&h, "claude").pop().unwrap());
    let cancelled = conn.call("ask.wait", json!({"id": from_claude["id"], "wait": 20})).unwrap();
    assert_eq!((cancelled["status"].as_str(), cancelled["note"].as_str()), (Some("cancelled"), Some("the agent closed")), "{cancelled}");
    assert_eq!(pending_ask_ids(&mut conn, json!({"session": &id})), [from_pi["id"].as_str().unwrap()], "pi's ask stays: claude's two are cancelled");
}

/// A notification can name the agent it is about. A read by agent marks that agent's rows only.
#[test]
fn a_notification_names_its_agent_and_a_read_by_agent_marks_only_that_agents_rows() {
    let h = Harness::start();
    let mut conn = h.conn();
    let raise = |conn: &mut Conn, title: &str, params: Value| {
        let mut all = json!({"title": title});
        all.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
        conn.call("notification.raise", all).unwrap()
    };
    let pi = raise(&mut conn, "pi needs you", json!({"session": "s-1", "agent": "pi"}));
    assert_eq!((pi["session"].as_str(), pi["agent"].as_str()), (Some("s-1"), Some("pi")), "{pi}");
    raise(&mut conn, "claude needs you", json!({"session": "s-1", "agent": "claude"}));
    raise(&mut conn, "the session", json!({"session": "s-1"}));
    for bad in [json!({"agent": "pi"}), json!({"session": "s-1", "agent": "box/pi"}), json!({"session": "s-1", "agent": " "})] {
        let mut all = json!({"title": "x"});
        all.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        assert_eq!(kind(&conn.call("notification.raise", all).unwrap_err()), "invalid", "{bad}");
    }

    let read = conn.call("notification.read", json!({"session": "s-1", "agent": "pi"})).unwrap();
    assert_eq!(read["changed"], 1, "{read}");
    let unread = conn.call("notification.list", json!({"unread": true})).unwrap();
    let titles: Vec<&str> = unread["notifications"].as_array().unwrap().iter().map(|r| r["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["the session", "claude needs you"], "{unread}");
    let rest = conn.call("notification.read", json!({"session": "s-1"})).unwrap();
    assert_eq!(rest["changed"], 2, "a read by session alone marks every row of it: {rest}");
}

fn shown_agent_status(conn: &mut Conn, session: &str, agent: &str) -> Option<String> {
    let shown = conn.call("session.show", json!({"session": session})).unwrap();
    shown["agents"].as_array().unwrap().iter().find(|a| a["name"] == agent).and_then(|a| a["status"].as_str().map(str::to_owned))
}

/// A blocked agent in the conversation view shows on its own row in `agents` and rolls up into the session's status, and the bell and the
/// history get one row per agent as an agent terminal's would: needs you when it blocks, finished when its turn ends. An answer reaches
/// the agent it names.
#[cfg(unix)]
#[test]
fn a_conversation_view_agents_status_rolls_up_and_raises_alerts_for_that_agent() {
    let (h, id) = chat_with_claude_and_pi_in_views();
    let mut conn = h.conn();
    wait_until("both agents to start idle", || ["claude", "pi"].iter().all(|a| shown_agent_status(&mut conn, &id, a).as_deref() == Some("idle")));
    assert_eq!(conn.call("session.show", json!({"session": &id})).unwrap()["status"], "idle");

    conn.call("conversation.send", json!({"session": &id, "agent": "claude", "text": "make a file"})).unwrap();
    wait_until("claude to block on its approval", || shown_agent_status(&mut conn, &id, "claude").as_deref() == Some("blocked"));
    let shown = conn.call("session.show", json!({"session": &id})).unwrap();
    assert_eq!(shown["status"], "blocked", "the session shows the agent that needs the person: {shown}");
    assert_eq!(shown_agent_status(&mut conn, &id, "pi").as_deref(), Some("idle"), "pi's own status is its own");
    let rows = conn.call("notification.list", json!({})).unwrap();
    let needs: Vec<&Value> = rows["notifications"].as_array().unwrap().iter().filter(|r| r["event"] == "needs_you").collect();
    assert_eq!(needs.len(), 1, "{rows}");
    assert_eq!((needs[0]["title"].as_str(), needs[0]["session"].as_str(), needs[0]["agent"].as_str()), (Some("Two views needs you"), Some(id.as_str()), Some("claude")), "{rows}");
    assert!(needs[0].get("terminal").is_none(), "a view agent has no terminal: {rows}");

    conn.call("conversation.answer", json!({"session": &id, "agent": "claude", "request": "r1", "allow": true})).unwrap();
    wait_until("claude's turn to end", || shown_agent_status(&mut conn, &id, "claude").as_deref() == Some("idle"));
    assert_eq!(conn.call("session.show", json!({"session": &id})).unwrap()["status"], "idle", "the rollup falls back with the agent");
    let rows = conn.call("notification.list", json!({})).unwrap();
    let events: Vec<(&str, Option<&str>)> = rows["notifications"].as_array().unwrap().iter().rev().map(|r| (r["event"].as_str().unwrap(), r["agent"].as_str())).collect();
    assert_eq!(events, [("needs_you", Some("claude")), ("finished", Some("claude"))], "pi raised none: {rows}");
}

/// An agent terminal's alert targets the session and the agent, by the name its terminal carries.
#[test]
fn an_agent_terminals_alert_names_its_session_and_agent() {
    let h = Harness::start();
    let mut conn = h.conn();
    let id = create_id(&mut conn, json!({"name": "alerts", "path": h.folder("alerts"), "agent": "claude"}));
    let claude = live_agents(&h, "claude").pop().expect("claude runs in a terminal");
    let mut listed = h.fake.terminals();
    for (i, t) in listed.iter_mut().enumerate() {
        t.extra.insert("pid".into(), json!(100 + i as u64));
    }
    h.changes.send(vec![Change::Snapshot(listed)]).unwrap();
    agent_report(&h, &claude.address, "working", None);
    agent_report(&h, &claude.address, "blocked", Some("approve rm"));
    let row = test_support::wait_for_some("the needs-you row", || conn.call("notification.list", json!({})).unwrap()["notifications"].as_array().unwrap().first().cloned());
    assert_eq!((row["session"].as_str(), row["agent"].as_str(), row["terminal"].as_str()), (Some(bare(&id)), Some("claude"), Some(claude.address.as_str())), "{row}");
}

#[test]
fn switching_an_agent_that_is_not_the_oldest_replaces_only_that_agent() {
    let h = Harness::start();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let folder = h.folder("swap-second");
    let bin = h.dir.path().join("bin");
    let (claude, pi) = (executable(&bin.join("claude"), STUB_CLAUDE), executable(&bin.join("pi"), STUB_PI));
    let id = create_id(&mut conn, json!({"name": "swap-second", "path": folder, "agent": claude.to_string_lossy()}));
    conn.call("session.open", json!({"session": &id, "terminal": "agent"})).unwrap();
    let main = live_agents(&h, "claude").pop().unwrap();
    let second = live_agents(&h, "claude-2").pop().unwrap();
    let second_id = second.labels["ktrlr.agent_session"].clone();
    std::fs::write(claude_project(&h, &folder).join(format!("{second_id}.jsonl")), claude_conversation(&second_id, &folder)).unwrap();

    let switched = conn.call("session.switch", json!({"session": &id, "agent": "claude-2", "to": pi.to_string_lossy()})).unwrap();
    assert_eq!(switched["how"], "transcript");
    assert_eq!(agent_rows(&mut conn, &id), [row("claude", "running", "terminal"), row("claude-2", "closed", "terminal"), row("pi", "running", "terminal")]);
    assert_eq!(live_agents(&h, "claude").len(), 1, "the first agent is untouched");
    assert_eq!(live_agents(&h, "claude").pop().unwrap().address, main.address);
    assert!(live_agents(&h, "claude-2").is_empty(), "the replaced agent's terminal ended");
    let new = live_agents(&h, "pi").pop().expect("pi runs in the place of the second agent");
    let new_id = new.labels["ktrlr.agent_session"].clone();
    assert!(new_id != second_id && pi_session_file(&h, &new_id).is_some(), "pi resumes the conversation written as its own");
    assert_eq!(held_conversation(&mut conn, &id), main.labels["ktrlr.agent_session"], "the session's own agent is still the first");
}

/// The workspace's context (the driver's extras here) applies to every agent a chat starts, rendered for that agent's driver.
#[test]
fn a_second_driver_in_a_chat_gets_the_workspaces_context_rendered_for_it() {
    let h = Harness::start_seeded(|paths, _| {
        let dir = paths.config_home.join("workspaces/cv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 7\nname: Cv\nagent:\n  extras:\n    claude: { args: [--claude-only] }\n    pi: { args: [--pi-only] }\n").unwrap();
    });
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Both", "workspace": "local/workspace/personal:cv"}));
    let created = created.unwrap();
    let id = bare(created["id"].as_str().unwrap()).to_owned();
    let claude = launched_line(&live_agents(&h, "claude").pop().unwrap());
    assert!(claude.contains("--claude-only") && !claude.contains("--pi-only"), "{claude}");

    conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    let pi = launched_line(&live_agents(&h, "pi").pop().unwrap());
    assert!(pi.contains("--pi-only") && !pi.contains("--claude-only"), "{pi}");
    assert!(pi.starts_with("pi "), "{pi}");
}

/// Upgrade: a daemon that finds agent terminals an earlier daemon labelled main and extra, with agent rows it kept for some of them, adopts
/// every running agent terminal as a running row.
#[test]
fn a_daemon_that_finds_running_agent_terminals_an_earlier_daemon_labelled_adopts_them_as_rows() {
    let agent = |address: &str, name: &str, slot: &str, held: &str, driver: &str| Terminal {
        address: address.into(),
        state: "live".into(),
        labels: [
            ("ktrlr.session", "s-up"),
            ("ktrlr.terminal", name),
            ("ktrlr.role", "agent"),
            ("ktrlr.agent_slot", slot),
            ("ktrlr.agent_session", held),
            ("ktrlr.agent_driver", driver),
            ("ktrlr.space", "s-up"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect(),
        ..Terminal::default()
    };
    let terminals = vec![agent("t1", "claude", "main", "c-main", "claude"), agent("t2", "pi", "extra", "p-extra", "pi"), agent("t3", "codex", "extra", "x-extra", "codex")];
    let h = Harness::start_with(
        |paths, store| {
            let path = paths.data_home.join("up");
            std::fs::create_dir_all(&path).unwrap();
            let session = sessions::new_session("s-up".into(), "up".into(), path.to_string_lossy().into_owned(), String::new(), false, Default::default(), sessions::Timestamp(10));
            store.save(&session).unwrap();
            let row = |name: &str, driver: &str, state: sessions::AgentState, at: i64| sessions::AgentRecord {
                session: "s-up".into(),
                name: name.into(),
                command: driver.into(),
                identity: Some(sessions::Identity::of(driver)),
                conversation: Some(format!("{driver}-kept")),
                view: "terminal".into(),
                mode: None,
                model: None,
                effort: None,
                state,
                created_at: sessions::Timestamp(at),
                active_at: sessions::Timestamp(at),
            };
            // The main agent has a row; codex has one an earlier daemon closed while its terminal ran on; pi has none.
            store.upsert_agent(&row("claude", "claude", sessions::AgentState::Running, 10)).unwrap();
            store.upsert_agent(&row("codex", "codex", sessions::AgentState::Closed, 20)).unwrap();
        },
        terminals,
    );
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    wait_until("every agent terminal is a running row", || {
        let rows = agent_rows(&mut conn, "s-up");
        rows.len() == 3 && rows.iter().all(|r| r.1 == "running")
    });
    let shown = conn.call("session.show", json!({"session": "s-up"})).unwrap();
    let agents: Vec<(&str, Option<&str>)> = shown["agents"].as_array().unwrap().iter().map(|a| (a["name"].as_str().unwrap(), a["conversation"].as_str())).collect();
    assert_eq!(agents, [("claude", Some("claude-kept")), ("codex", Some("codex-kept")), ("pi", Some("p-extra"))], "the rows an earlier daemon kept stay, and pi's is made from its terminal: {shown}");
    let read = conn.call("session.read", json!({"session": "s-up", "agent": "pi"})).unwrap();
    assert!(read["text"].as_str().unwrap().contains("pi says hi"), "the adopted agent is addressed by its name: {read}");
}

/// A lost agent terminal of a second driver comes back on its own conversation, not the chat's first agent's.
#[test]
fn a_lost_terminal_of_a_second_agent_comes_back_on_its_own_conversation() {
    let h = chat_harness();
    let mut conn = h.conn();
    watch_from_the_start(&mut conn);
    let id = create_chat(&mut conn);
    let claudes = held_conversation(&mut conn, &id);
    conn.call("session.open", json!({"session": &id, "terminal": "agent", "agent": "pi"})).unwrap();
    let pi = live_agents(&h, "pi").pop().unwrap();
    let pis = pi.labels["ktrlr.agent_session"].clone();
    let mut caller = conn_as_agent(&h, &id, None, Some("pi"));
    let revived = caller.call("session.revive", json!({})).unwrap();
    assert_eq!((revived["terminal"].as_str(), revived["agent_session_id"].as_str()), (Some("pi"), Some(pis.as_str())), "{revived}");
    let argv = revived["argv"][2].as_str().unwrap();
    assert!(argv.contains(&pis) && !argv.contains(&claudes), "{argv}");
}
