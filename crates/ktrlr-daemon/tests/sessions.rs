//! Sessions and terminal ops over the socket, with a fake core behind them.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_client::types::{KeysResult, Labels, ReadResult, RunSpec, SendOptions, SendResult, Status, Terminal};
use core_client::watch::{Change, Event, EventKind};
use ktrlr_daemon::{ChangeStream, Daemon, DaemonOptions, Terminals};
use ktrlr_proto::{ErrorKind, Paths, RpcError};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Core {
    next: u32,
    terminals: BTreeMap<String, Terminal>,
    env: BTreeMap<String, Labels>,
    sent: Vec<(String, String)>,
    keys: Vec<(String, Vec<String>)>,
}

/// A core in memory. `watch` hands out one stream that the test feeds.
struct Fake {
    core: Mutex<Core>,
    stream: Mutex<Option<Receiver<Vec<Change>>>>,
}

struct Stream(Receiver<Vec<Change>>);

impl ChangeStream for Stream {
    fn next(&mut self) -> Vec<Change> {
        self.0.recv().unwrap_or_else(|_| vec![Change::Closed])
    }
}

impl Fake {
    fn new() -> (Arc<Fake>, Sender<Vec<Change>>) {
        let (tx, rx) = channel();
        (Arc::new(Fake { core: Mutex::default(), stream: Mutex::new(Some(rx)) }), tx)
    }

    fn terminals(&self) -> Vec<Terminal> {
        self.core.lock().unwrap().terminals.values().cloned().collect()
    }
}

fn missing(terminal: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no terminal {terminal}"))
}

impl Terminals for Fake {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError> {
        let mut core = self.core.lock().unwrap();
        core.next += 1;
        let address = format!("t{}", core.next);
        let terminal = Terminal { address: address.clone(), state: "live".into(), cwd: spec.cwd.clone().unwrap_or_default(), argv: spec.argv.clone(), labels: spec.labels.clone(), ..Terminal::default() };
        core.terminals.insert(address.clone(), terminal);
        core.env.insert(address.clone(), spec.env.clone());
        Ok(address)
    }

    fn list(&self, labels: &Labels, _all: bool) -> Result<Vec<Terminal>, RpcError> {
        let core = self.core.lock().unwrap();
        Ok(core.terminals.values().filter(|t| labels.iter().all(|(k, v)| t.labels.get(k) == Some(v))).cloned().collect())
    }

    fn read(&self, terminal: &str, lines: usize) -> Result<ReadResult, RpcError> {
        let core = self.core.lock().unwrap();
        let t = core.terminals.get(terminal).ok_or_else(|| missing(terminal))?;
        Ok(ReadResult { text: format!("{} says hi ({lines})", t.labels["ktrlr.terminal"]), complete: true, how: "screen".into(), why: None })
    }

    fn send(&self, terminal: &str, text: &str, _options: &SendOptions) -> Result<SendResult, RpcError> {
        let mut core = self.core.lock().unwrap();
        core.terminals.get(terminal).ok_or_else(|| missing(terminal))?;
        core.sent.push((terminal.into(), text.into()));
        Ok(SendResult { turn: 1, status: Some("working".into()), started: Some(true), wait: None })
    }

    fn keys(&self, terminal: &str, keys: &[&str]) -> Result<KeysResult, RpcError> {
        let mut core = self.core.lock().unwrap();
        core.keys.push((terminal.into(), keys.iter().map(|k| k.to_string()).collect()));
        Ok(KeysResult { turn: 1, status: None })
    }

    fn kill(&self, terminal: &str) -> Result<(), RpcError> {
        self.core.lock().unwrap().terminals.remove(terminal).map(drop).ok_or_else(|| missing(terminal))
    }

    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError> {
        match self.stream.lock().unwrap().take() {
            Some(rx) => Ok(Box::new(Stream(rx))),
            None => Err(RpcError::new(ErrorKind::Unavailable, "watched once")),
        }
    }
}

struct Harness {
    dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
    fake: Arc<Fake>,
    changes: Sender<Vec<Change>>,
}

impl Harness {
    fn start() -> Self {
        let dir = tempfile::Builder::new().prefix("ks").tempdir_in("/tmp").unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        let (fake, changes) = Fake::new();
        let mut options = DaemonOptions::new(paths.clone());
        options.terminals = Some(fake.clone());
        let daemon = Daemon::open(options).unwrap();
        let listener = UnixListener::bind(&paths.socket).unwrap();
        let serving = daemon.clone();
        std::thread::spawn(move || serving.serve(listener));
        Harness { dir, paths, daemon, fake, changes }
    }

    fn conn(&self) -> Conn {
        let stream = UnixStream::connect(&self.paths.socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut conn = Conn { reader: BufReader::new(stream.try_clone().unwrap()), stream, next_id: 0 };
        conn.call("hello", json!({})).unwrap();
        conn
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
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).status().unwrap();
    assert!(status.success(), "git {args:?}");
}

struct Conn {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

impl Conn {
    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert!(self.reader.read_line(&mut line).expect("a line in time") > 0, "the connection closed");
        serde_json::from_str(&line).unwrap()
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        writeln!(self.stream, "{}", json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})).unwrap();
        let mut reply = self.read();
        match reply.get_mut("error") {
            Some(error) => Err(error.take()),
            None => Ok(reply["result"].take()),
        }
    }

    /// The next session event that `pick` accepts, skipping others.
    fn event_until(&mut self, mut pick: impl FnMut(&str, &Value) -> bool) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let line = self.read();
            if line["method"] == "event" && pick(line["params"]["type"].as_str().unwrap(), &line["params"]["data"]) {
                return line["params"]["data"].clone();
            }
        }
        panic!("no matching event");
    }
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
    let view = conn.call("session.create", json!({"name": "Fix menu", "path": folder, "agent": "codex --yolo", "prompt": "it's broken", "terminal": ["api", "ui"]})).unwrap();
    let id = view["id"].as_str().unwrap().to_owned();
    assert_eq!((view["slug"].as_str(), view["path"].as_str(), view["owned"].as_bool(), view["branch"].as_str()), (Some("fix-menu"), Some(folder.as_str()), Some(false), Some("main")));
    assert_eq!(names(&view), [("codex".into(), "agent".into()), ("api".into(), "shell".into()), ("ui".into(), "shell".into())]);

    let terminals = h.fake.terminals();
    let agent = terminals.iter().find(|t| t.labels["ktrlr.role"] == "agent").unwrap();
    assert_eq!(agent.labels["ktrlr.space"], id);
    assert_eq!(agent.labels["ktrlr.tab"], format!("{id}:codex"));
    assert_eq!(agent.labels["ktrlr.seen"], "0");
    assert_eq!(agent.cwd, folder);
    assert!(agent.argv.iter().any(|a| a.starts_with("codex --yolo ")), "{:?}", agent.argv);
    assert_eq!(agent.argv.last().map(String::as_str), Some("it's broken"));
    let env = h.fake.core.lock().unwrap().env[&agent.address].clone();
    assert_eq!(env["KTRLR_SESSION"], id);
    assert!(terminals.iter().filter(|t| t.labels["ktrlr.role"] == "shell").all(|t| t.argv.is_empty()), "shells run the core's own shell");

    let error = conn.call("session.create", json!({"name": "fix MENU", "path": folder})).unwrap_err();
    assert_eq!(kind(&error), "conflict");
    let listed = conn.call("session.list", json!({})).unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(conn.call("session.show", json!({"session": "fix-menu"})).unwrap()["id"], id);
}

#[test]
fn status_from_core_reaches_views_and_subscribers() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("w");
    let view = conn.call("session.create", json!({"name": "s", "path": folder})).unwrap();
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
    h.changes.send(vec![Change::Event(Event { seq: 1, terminal: address.clone(), kind: EventKind::Status { status: Some(blocked), records: BTreeMap::new(), reported: true, status_ms: None } })]).unwrap();
    let updated = sub.event_until(|kind, data| kind == "session.updated" && data["status"] == "blocked");
    assert_eq!(updated["terminals"][0]["report"]["kind"], "permission");

    // An ended turn nobody looked at is done; the label says who looked.
    let idle = Status { state: "idle".into(), ..Status::default() };
    h.changes
        .send(vec![
            Change::Event(Event { seq: 2, terminal: address.clone(), kind: EventKind::Status { status: Some(idle), records: BTreeMap::new(), reported: true, status_ms: None } }),
            Change::Event(Event { seq: 3, terminal: address.clone(), kind: EventKind::Turn { turn: 1 } }),
        ])
        .unwrap();
    sub.event_until(|kind, data| kind == "session.updated" && data["status"] == "done");
    assert_eq!(conn.call("session.list", json!({})).unwrap()["sessions"][0]["status"], "done");
}

#[test]
fn an_orchestrator_reads_and_types_into_a_session() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("w");
    conn.call("session.create", json!({"name": "s", "path": folder})).unwrap();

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
    let created = conn.call("session.create", json!({"name": "s", "path": h.folder("w"), "no_agent": true, "props": {"a": 1, "b": 2}})).unwrap();
    conn.call("session.create", json!({"name": "other", "path": h.folder("o"), "no_agent": true})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();

    let mut sub = h.conn();
    sub.call("events.subscribe", json!({"topics": ["sessions"]})).unwrap();
    let view = conn.call("session.update", json!({"id": id, "name": "renamed", "props": {"b": null, "c": "x"}})).unwrap();
    assert_eq!((view["name"].as_str(), view["props"].clone()), (Some("renamed"), json!({"a": 1, "c": "x"})));
    sub.event_until(|kind, data| kind == "session.updated" && data["id"] == id.as_str() && data["name"] == "renamed");
    assert_eq!(conn.call("session.show", json!({"session": "renamed"})).unwrap()["props"], json!({"a": 1, "c": "x"}));

    assert_eq!(kind(&conn.call("session.update", json!({"id": "s-nope", "name": "x"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("session.update", json!({"id": id, "name": "other"})).unwrap_err()), "conflict");
}

#[test]
fn recycling_a_folder_ends_its_terminals_and_never_resets_it() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = h.folder("mine");
    std::fs::write(Path::new(&folder).join("work.txt"), "keep me").unwrap();
    conn.call("session.create", json!({"name": "s", "path": folder})).unwrap();
    let view = conn.call("session.recycle", json!({"session": "s"})).unwrap();
    assert_eq!((view["state"].as_str(), view["terminals"].as_array().unwrap().len()), (Some("recycled"), 0));
    assert!(h.fake.terminals().is_empty());
    assert!(Path::new(&folder).join("work.txt").exists());
    assert_eq!(kind(&conn.call("session.recycle", json!({"session": view["id"]})).unwrap_err()), "conflict");
    assert!(conn.call("session.list", json!({})).unwrap()["sessions"].as_array().unwrap().is_empty());
    assert_eq!(conn.call("session.list", json!({"state": "all"})).unwrap()["sessions"].as_array().unwrap().len(), 1);
    conn.call("session.create", json!({"name": "s", "path": folder, "no_agent": true})).expect("the name is free again");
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

    let first = conn.call("session.create", json!({"name": "one", "remote": remote, "no_agent": true})).unwrap();
    let path = first["path"].as_str().unwrap().to_owned();
    assert!(first["owned"].as_bool().unwrap() && path.starts_with(h.paths.data_home.join("repos").to_string_lossy().as_ref()));
    std::fs::write(Path::new(&path).join("stray.txt"), "x").unwrap();
    conn.call("session.recycle", json!({"session": "one"})).unwrap();
    assert!(!Path::new(&path).join("stray.txt").exists(), "recycling cleans the clone");

    let second = conn.call("session.create", json!({"name": "two", "remote": remote, "no_agent": true})).unwrap();
    assert_eq!(second["path"].as_str(), Some(path.as_str()), "the clone is reused");
    assert_ne!(second["id"], first["id"]);
    let all = conn.call("session.list", json!({"state": "all"})).unwrap();
    assert_eq!(all["sessions"].as_array().unwrap().len(), 1, "the old record goes with its clone");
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
    sub.event_until(|kind, _| kind == "config.changed");

    let one = conn.call("session.create", json!({"name": "one", "remote": remote, "no_agent": true})).unwrap();
    let two = conn.call("session.create", json!({"name": "two", "remote": remote, "no_agent": true})).unwrap();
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
    let recycled = conn.call("session.recycle", json!({"session": "one"})).unwrap();
    assert_eq!(recycled["state"], "recycled");
    assert!(!one_path.exists(), "recycling removes the worktree");
    assert_eq!(git_out(&base, &["branch", "--list", &one_branch]), "", "and its branch");
    assert!(two_path.join(".git").is_file());
    assert_eq!(conn.call("session.show", json!({"session": "two"})).unwrap()["state"], "active");

    let three = conn.call("session.create", json!({"name": "three", "remote": remote, "no_agent": true, "clone": "full"})).unwrap();
    assert!(Path::new(three["path"].as_str().unwrap()).join(".git").is_dir(), "the input wins over daemon.json");
    let four = conn.call("session.create", json!({"name": "four", "remote": remote, "no_agent": true})).unwrap();
    assert_ne!(four["path"], one["path"], "a recycled worktree is never reused");
}

#[test]
fn bad_input_is_refused_before_any_work() {
    let h = Harness::start();
    let mut conn = h.conn();
    assert_eq!(kind(&conn.call("session.create", json!({"name": "x"})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("session.create", json!({"name": "x", "path": "/nope/not/here"})).unwrap_err()), "invalid");
    let folder = h.folder("w");
    assert_eq!(kind(&conn.call("session.create", json!({"name": "x", "path": folder, "terminal": ["claude"]})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("session.create", json!({"name": "x", "path": folder, "clone": "worktree"})).unwrap_err()), "invalid");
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
    let config = json!({"workspaces": [roots.to_str().unwrap(), "/nonexistent/root"], "repos": [{"remote": "https://github.com/acme/app", "path": "/src/app"}, {"remote": "git@example.com:team/tool.git"}]});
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
    conn.call("session.create", json!({"name": "s", "path": folder})).unwrap();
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
    let view = conn.call("session.create", json!({"name": "s", "path": folder, "machine": "local"})).unwrap();
    assert_eq!(view["machine"], "local");
    let repos = conn.call("repo.list", json!({})).unwrap()["repos"].clone();
    assert!(repos.as_array().unwrap().iter().all(|r| r["machine"] == "local"), "{repos}");
    assert_eq!(conn.call("repo.list", json!({"machine": "box"})).unwrap()["repos"], json!([]));
    assert_eq!(kind(&conn.call("session.create", json!({"name": "t", "path": folder, "machine": "box"})).unwrap_err()), "unavailable");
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
    let changed = sub.event_until(|kind, _| kind == "config.changed");
    assert_eq!(changed["error"], Value::Null);
    assert_eq!(conn.call("repo.list", json!({})).unwrap()["repos"][0]["name"], "acme/app", "applied without a restart");

    std::fs::write(&file, r#"{"workspaces": "not a list"}"#).unwrap();
    let invalid = sub.event_until(|kind, _| kind == "config.invalid");
    assert!(invalid["error"].as_str().unwrap().contains("daemon.json"), "{invalid}");
    assert!(std::fs::read_to_string(h.paths.config_home.join("daemon.error")).unwrap().contains("daemon.json"));
    assert_eq!(conn.call("repo.list", json!({})).unwrap()["repos"][0]["name"], "acme/app", "the last good config stays");

    std::fs::write(&file, "{}").unwrap();
    sub.event_until(|kind, _| kind == "config.changed");
    assert!(!h.paths.config_home.join("daemon.error").exists());
    assert_eq!(conn.call("repo.list", json!({})).unwrap()["repos"], json!([]));
}
