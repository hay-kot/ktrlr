#![cfg(unix)]
//! Multi-machine tests on two daemons (`common::Machines`). The second daemon
//! stands in for a remote machine: it is reached through `ktrl daemon stdio`,
//! the relay a real machine runs over ssh, so these run in CI with no ssh.
//!
//! Every catalog op gets a test here that acts from the local client on the
//! remote machine and reads the result back on that machine's own daemon
//! (multi-machine skill, audit check 11). Name it `two_machines_<op>`, with
//! the op's dots as underscores. Until it exists the op is listed in
//! `PENDING` with the item that adds it.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{Machines, REMOTE, Scratch};
use serde_json::{Value, json};
use sessions::State;

/// Ops without a two-machine test yet. Routing to another machine is
/// hc-jtfeobb8; each op leaves this list with the test that proves it.
const PENDING: &[(&str, &str)] = &[
    ("machine.add", "acts on this hub's machine list, not on a machine's data; covered in tests/machines.rs"),
    ("machine.connect", "acts on this hub's link to a machine; covered in tests/machines.rs"),
    ("machine.list", "reads this hub's machine list; covered in tests/machines.rs"),
    ("machine.remove", "acts on this hub's machine list; covered in tests/machines.rs"),
    ("machine.rename", "acts on this hub's machine list; covered in tests/machines.rs"),
    ("machine.update", "acts on this hub's machine list and the install on the machine; covered in tests/machines.rs"),
    ("agent.pin", "hc-jtfeobb8"),
    ("agent.pins", "hc-jtfeobb8"),
    ("repo.list", "hc-jtfeobb8"),
    ("run.cancel", "hc-jtfeobb8"),
    ("run.exec", "hc-jtfeobb8"),
    ("run.list", "hc-jtfeobb8"),
    ("run.logs", "hc-jtfeobb8"),
    ("run.retry", "hc-jtfeobb8"),
    ("run.show", "hc-jtfeobb8"),
    ("session.read", "needs a terminal in a second core; the record and run path is covered by the other session ops (hc-jtfeobb8)"),
    ("session.send", "needs a terminal in a second core; the record and run path is covered by the other session ops (hc-jtfeobb8)"),
    ("session.open", "needs a terminal in a second core; the record and run path is covered by the other session ops (hc-jtfeobb8)"),
    ("task.comment", "hc-jtfeobb8"),
    ("task.create", "hc-jtfeobb8"),
    ("task.delete", "hc-jtfeobb8"),
    ("task.list", "hc-jtfeobb8"),
    ("task.next", "hc-jtfeobb8"),
    ("task.show", "hc-jtfeobb8"),
    ("task.update", "hc-jtfeobb8"),
    ("terminal.keys", "core routes terminal addresses; needs a second core (hc-jtfeobb8)"),
    ("terminal.list", "core routes terminal addresses; needs a second core (hc-jtfeobb8)"),
    ("terminal.read", "core routes terminal addresses; needs a second core (hc-jtfeobb8)"),
    ("terminal.send", "core routes terminal addresses; needs a second core (hc-jtfeobb8)"),
];

#[test]
fn every_op_has_a_two_machine_test_or_is_pending() {
    let catalog: Value = serde_json::from_str(include_str!("../../../api/ktrl-ops.json")).unwrap();
    let source = include_str!("two_machines.rs");
    let mut problems = Vec::new();
    let names: Vec<&str> = catalog["ops"].as_array().unwrap().iter().map(|op| op["name"].as_str().unwrap()).collect();
    for name in &names {
        let test = format!("fn two_machines_{}(", name.replace('.', "_"));
        let tested = source.contains(&test);
        let pending = PENDING.iter().any(|(op, _)| op == name);
        match (tested, pending) {
            (false, false) => problems.push(format!("{name} has no two-machine test: add `{test}` here, or list it in PENDING with its item")),
            (true, true) => problems.push(format!("{name} has its test now: remove it from PENDING")),
            _ => {}
        }
    }
    for (op, _) in PENDING {
        if !names.contains(op) {
            problems.push(format!("{op} is in PENDING but no longer in the catalog"));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// One JSON-RPC conversation with a daemon through an argv that relays it.
struct Relay {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: mpsc::Receiver<String>,
    next: u64,
}

impl Relay {
    fn spawn(argv: &[String]) -> Relay {
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Relay { child, stdin, lines, next: 1 }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(30)).expect("a reply line");
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == json!(id) {
                return reply;
            }
        }
    }
}

impl Relay {
    /// The next line `pick` accepts, or None when `within` passes first.
    fn next_line(&mut self, within: Duration, pick: impl Fn(&Value) -> bool) -> Option<Value> {
        let until = Instant::now() + within;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).ok()?;
            let value: Value = serde_json::from_str(&line).unwrap();
            if pick(&value) {
                return Some(value);
            }
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_remote_machine_answers_through_its_stdio_relay() {
    let machines = Machines::new();
    let mut remote = Relay::spawn(&machines.remote.stdio_argv());
    let hello = remote.call("hello", json!({"generation": 1}));
    assert!(hello["result"]["methods"].as_array().unwrap().contains(&json!("task.list")), "{hello}");

    let made = remote.call("task.create", json!({"title": "Only on the remote", "type": "epic"}));
    assert!(made["error"].is_null(), "{made}");
    let local = machines.local.json(&["task", "list"]).to_string();
    assert!(!local.contains("Only on the remote"), "the local daemon must not see the remote's data: {local}");
}

#[test]
fn the_same_title_on_two_machines_stays_two_records() {
    let machines = Machines::new();
    let here = machines.local.json(&["task", "create", "Same title", "--type", "epic"]);
    let there = machines.remote.json(&["task", "create", "Same title", "--type", "epic"]);
    let here_id = here["task"]["id"].as_str().or(here["id"].as_str()).unwrap().to_owned();
    let there_id = there["task"]["id"].as_str().or(there["id"].as_str()).unwrap().to_owned();

    for (machine, scratch, own, other) in [("local", &machines.local, &here_id, &there_id), (REMOTE, &machines.remote, &there_id, &here_id)] {
        let listed = scratch.json(&["task", "list"]).to_string();
        assert_eq!(listed.matches("Same title").count(), 1, "{machine}: {listed}");
        assert!(listed.contains(own.as_str()), "{machine}: {listed}");
        let output = scratch.run(&["task", "show", other]);
        assert_ne!(output.status.code(), Some(0), "{machine} must not resolve the other machine's id {other}");
    }
}

// ---- session ops through the hub --------------------------------------------
//
// Both machines hold a session with the same id, name and folder, in different
// states, so a lookup on one machine and a read on the other fails loudly. The
// seeded sessions start no terminals: the tests need no core.

const SAME_ID: &str = "s-same0001";
const SAME_NAME: &str = "Same";

struct Fixture {
    machines: Machines,
    folder: tempfile::TempDir,
}

impl Fixture {
    /// The local machine's session is in `here`, the remote's in `there`, and the hub is linked.
    fn new(here: State, there: State) -> Fixture {
        let machines = Machines::new();
        let folder = tempfile::Builder::new().prefix("ktrl-folder-").tempdir_in("/tmp").unwrap();
        let path = folder.path().canonicalize().unwrap().to_string_lossy().into_owned();
        machines.local.seed_session(SAME_ID, SAME_NAME, &path, here);
        machines.remote.seed_session(SAME_ID, SAME_NAME, &path, there);
        machines.link(json!({}));
        Fixture { machines, folder }
    }

    fn path(&self) -> String {
        self.folder.path().canonicalize().unwrap().to_string_lossy().into_owned()
    }

    fn qualified() -> String {
        format!("{REMOTE}/{SAME_ID}")
    }

    /// The seeded session as the local daemon itself has it.
    fn here(&self) -> Value {
        self.machines.local.json(&["session", "show", &format!("local/{SAME_ID}")])
    }

    /// The seeded session as the remote's own `ktrl` has it.
    fn there(&self) -> Value {
        self.machines.remote.json(&["session", "show", SAME_ID])
    }
}

#[test]
fn two_machines_session_show() {
    let f = Fixture::new(State::Active, State::Stopped);
    let shown = f.machines.local.json(&["session", "show", &Fixture::qualified()]);
    assert_eq!((shown["id"].as_str(), shown["machine"].as_str(), shown["state"].as_str()), (Some("box/s-same0001"), Some(REMOTE), Some("stopped")), "{shown}");
    assert_eq!(shown["path"], f.path().as_str());
    assert_eq!(f.there()["state"], "stopped");
    assert_eq!((f.here()["state"].as_str(), f.here()["id"].as_str()), (Some("active"), Some(SAME_ID)), "the local session is not the remote's");
}

#[test]
fn two_machines_session_update() {
    let f = Fixture::new(State::Active, State::Active);
    let updated = f.machines.local.json(&["session", "update", &Fixture::qualified(), "--name", "Renamed", "--add-tag", "moved"]);
    assert_eq!((updated["id"].as_str(), updated["name"].as_str()), (Some("box/s-same0001"), Some("Renamed")), "{updated}");
    let there = f.there();
    assert_eq!((there["name"].as_str(), there["tags"].clone()), (Some("Renamed"), json!(["moved"])));
    let here = f.here();
    assert_eq!((here["name"].as_str(), here["tags"].clone()), (Some(SAME_NAME), json!([])), "the local session must not change");
}

#[test]
fn two_machines_session_stop() {
    let f = Fixture::new(State::Active, State::Active);
    let stopped = f.machines.local.json(&["session", "stop", &Fixture::qualified()]);
    assert_eq!((stopped["id"].as_str(), stopped["state"].as_str()), (Some("box/s-same0001"), Some("stopped")), "{stopped}");
    assert_eq!(f.there()["state"], "stopped");
    assert_eq!(f.here()["state"], "active");
}

#[test]
fn two_machines_session_start() {
    let f = Fixture::new(State::Stopped, State::Stopped);
    let started = f.machines.local.json(&["session", "start", &Fixture::qualified()]);
    assert_eq!((started["id"].as_str(), started["state"].as_str()), (Some("box/s-same0001"), Some("active")), "{started}");
    assert_eq!(f.there()["state"], "active");
    assert_eq!(f.here()["state"], "stopped");
}

#[test]
fn two_machines_session_recycle() {
    let f = Fixture::new(State::Stopped, State::Stopped);
    let recycled = f.machines.local.json(&["session", "recycle", &Fixture::qualified()]);
    assert_eq!((recycled["id"].as_str(), recycled["state"].as_str()), (Some("box/s-same0001"), Some("recycled")), "{recycled}");
    assert_eq!(f.there()["state"], "recycled");
    assert_eq!(f.here()["state"], "stopped");
}

#[test]
fn two_machines_session_risk() {
    let f = Fixture::new(State::Active, State::Active);
    let risk = f.machines.local.json(&["session", "risk", &Fixture::qualified()]);
    assert_eq!((risk["session"].as_str(), risk["owned"].as_bool()), (Some("box/s-same0001"), Some(false)), "{risk}");
}

#[test]
fn two_machines_session_delete() {
    let f = Fixture::new(State::Stopped, State::Stopped);
    let deleted = f.machines.local.json(&["session", "delete", &Fixture::qualified()]);
    assert_eq!(deleted["id"], "box/s-same0001", "{deleted}");
    let gone = f.machines.remote.run(&["session", "show", SAME_ID]);
    assert_eq!(gone.status.code(), Some(3), "the remote must have forgotten it");
    assert_eq!(f.here()["state"], "stopped", "the local session must stay");
    assert!(std::path::Path::new(&f.path()).is_dir(), "a folder the daemon never made is never removed");
}

#[test]
fn two_machines_session_create() {
    let machines = Machines::new();
    machines.link(json!({}));
    let folder = tempfile::Builder::new().prefix("ktrl-folder-").tempdir_in("/tmp").unwrap();
    let path = folder.path().canonicalize().unwrap().to_string_lossy().into_owned();

    let there = machines.local.json(&["session", "create", SAME_NAME, "--path", &path, "--no-agent", "--machine", REMOTE]);
    let here = machines.local.json(&["session", "create", SAME_NAME, "--path", &path, "--no-agent"]);
    let id = there["id"].as_str().unwrap().strip_prefix("box/").expect("an id on box starts with box/").to_owned();
    assert_eq!(there["machine"], REMOTE, "{there}");
    assert!(there["run_id"].as_str().is_some_and(|run| run.starts_with("box/")), "{there}");
    assert_eq!(here["machine"], "local", "{here}");

    let on_remote = machines.remote.json(&["session", "list"]);
    let rows = on_remote["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{on_remote}");
    assert_eq!((rows[0]["id"].as_str(), rows[0]["name"].as_str(), rows[0]["path"].as_str()), (Some(id.as_str()), Some(SAME_NAME), Some(path.as_str())), "{on_remote}");
    assert_eq!(rows[0]["machine"], "local", "the remote names itself local");

    let on_local = machines.local.json(&["session", "list", "--machine", "local"]);
    let own = on_local["sessions"].as_array().unwrap();
    assert_eq!(own.len(), 1, "{on_local}");
    assert_ne!(own[0]["id"].as_str(), Some(id.as_str()));

    let refused = machines.local.run(&["session", "create", "Other", "--path", "/nonexistent-folder-for-ktrl-test", "--no-agent", "--machine", REMOTE]);
    assert_eq!(refused.status.code(), Some(2), "the remote checks the path: {}", String::from_utf8_lossy(&refused.stderr));
    assert_eq!(machines.remote.json(&["session", "list"])["sessions"].as_array().unwrap().len(), 1, "a refused create leaves nothing");
}

#[test]
fn a_batch_that_names_two_machines_is_invalid_and_creates_nothing() {
    let machines = Machines::new();
    machines.link(json!({}));
    let mut local = Relay::spawn(&machines.local.stdio_argv());
    local.call("hello", json!({"generation": 1}));
    let entries = json!([{"name": "a", "path": "/tmp", "no_agent": true}, {"name": "b", "path": "/tmp", "no_agent": true, "machine": REMOTE}]);
    let reply = local.call("session.create", json!({ "sessions": entries }));
    assert_eq!(reply["error"]["data"]["kind"], "invalid", "{reply}");
    assert!(reply["error"]["message"].as_str().unwrap().contains("one machine"), "{reply}");
    assert!(machines.remote.json(&["session", "list"])["sessions"].as_array().unwrap().is_empty());
    assert!(machines.local.json(&["session", "list", "--machine", "local"])["sessions"].as_array().unwrap().is_empty());
}

#[test]
fn two_machines_session_list() {
    let f = Fixture::new(State::Active, State::Stopped);
    let listed = f.machines.local.json(&["session", "list"]);
    let rows: Vec<(&str, &str, &str)> = listed["sessions"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r["machine"].as_str().unwrap(), r["state"].as_str().unwrap())).collect();
    assert_eq!(rows, [("s-same0001", "local", "active"), ("box/s-same0001", REMOTE, "stopped")], "{listed}");
    let machines: Vec<(&str, &str, bool)> = listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap(), m["stale"].as_bool().unwrap_or(false))).collect();
    assert_eq!(machines, [("local", "connected", false), (REMOTE, "connected", false)], "{listed}");

    let only_box = f.machines.local.json(&["session", "list", "--machine", REMOTE]);
    assert_eq!(only_box["sessions"].as_array().unwrap().len(), 1, "{only_box}");
    assert_eq!(only_box["machines"].as_array().unwrap().len(), 1, "{only_box}");
    let none = f.machines.local.run(&["session", "list", "--machine", "nowhere"]);
    assert_eq!(none.status.code(), Some(3), "{}", String::from_utf8_lossy(&none.stderr));

    // The filters reach the remote too.
    let stopped = f.machines.local.json(&["session", "list", "--state", "stopped"]);
    assert_eq!(stopped["sessions"].as_array().unwrap().len(), 1, "{stopped}");
    assert_eq!(stopped["sessions"][0]["id"], "box/s-same0001");
}

#[test]
fn a_bare_id_means_this_machine() {
    // Decision 5 asks for `invalid`; the app still sends bare ids, so the hub reads them as its own until the app qualifies them.
    let f = Fixture::new(State::Active, State::Stopped);
    let shown = f.machines.local.json(&["session", "show", SAME_ID]);
    assert_eq!((shown["machine"].as_str(), shown["state"].as_str()), (Some("local"), Some("active")), "{shown}");
}

#[test]
fn an_unknown_machine_part_is_part_of_a_session_name() {
    let f = Fixture::new(State::Active, State::Stopped);
    let missing = f.machines.local.run(&["session", "show", "elsewhere/s-same0001"]);
    assert_eq!(missing.status.code(), Some(3), "{}", String::from_utf8_lossy(&missing.stderr));
}

// ---- events -------------------------------------------------------------------

fn subscribe(scratch: &Scratch) -> (Relay, Value) {
    let mut relay = Relay::spawn(&scratch.stdio_argv());
    relay.call("hello", json!({"generation": 1}));
    let reply = relay.call("events.subscribe", json!({"topics": ["sessions"]}));
    assert!(reply["error"].is_null(), "{reply}");
    (relay, reply)
}

fn is_event_of(machine: &'static str) -> impl Fn(&Value) -> bool {
    move |line| line["method"] == "event" && line["params"]["machine"] == machine
}

#[test]
fn a_subscriber_gets_a_snapshot_of_a_connected_machine_and_then_its_events() {
    let f = Fixture::new(State::Active, State::Active);
    let (mut events, _) = subscribe(&f.machines.local);

    let snapshot = events.next_line(Duration::from_secs(10), |line| line["method"] == "snapshot").expect("a snapshot for box");
    assert_eq!(snapshot["params"]["snapshot"]["machine"], REMOTE, "{snapshot}");
    assert_eq!(snapshot["params"]["snapshot"]["sessions"][0]["id"], "box/s-same0001", "{snapshot}");
    let remote_seq = snapshot["params"]["seq"].as_u64().unwrap();

    f.machines.remote.json(&["session", "update", SAME_ID, "--name", "Pinged"]);
    let event = events.next_line(Duration::from_secs(10), is_event_of(REMOTE)).expect("an event from box");
    assert_eq!(event["params"]["type"], "session.updated", "{event}");
    assert_eq!((event["params"]["data"]["id"].as_str(), event["params"]["data"]["machine"].as_str(), event["params"]["data"]["name"].as_str()), (Some("box/s-same0001"), Some(REMOTE), Some("Pinged")), "{event}");
    assert!(event["params"]["seq"].as_u64().unwrap() > remote_seq, "the seq is the remote's own counter: {event}");
}

#[test]
fn a_subscriber_that_starts_later_still_gets_the_snapshot() {
    let f = Fixture::new(State::Active, State::Active);
    f.machines.local.wait_for_link(REMOTE, "connected");
    let (mut events, reply) = subscribe(&f.machines.local);
    assert_eq!(reply["result"]["snapshot"]["machine"], "local");
    let snapshot = events.next_line(Duration::from_secs(10), |line| line["method"] == "snapshot").expect("a snapshot for box");
    assert_eq!(snapshot["params"]["snapshot"]["machine"], REMOTE);
}

// ---- offline ------------------------------------------------------------------

#[test]
fn an_offline_machine_lists_from_the_cache_within_the_deadline() {
    let f = Fixture::new(State::Active, State::Active);
    let (mut events, _) = subscribe(&f.machines.local);
    f.machines.remote.json(&["session", "update", SAME_ID, "--name", "Pinged"]);
    events.next_line(Duration::from_secs(10), is_event_of(REMOTE)).expect("the event that moves the cache");

    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");

    let started = Instant::now();
    let listed = f.machines.local.json(&["session", "list"]);
    assert!(started.elapsed() < Duration::from_secs(3), "an offline machine must not hold the list: {:?}", started.elapsed());
    let there: Vec<&Value> = listed["sessions"].as_array().unwrap().iter().filter(|r| r["machine"] == REMOTE).collect();
    assert_eq!((there.len(), there[0]["id"].as_str(), there[0]["name"].as_str()), (1, Some("box/s-same0001"), Some("Pinged")), "{listed}");
    let status = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert_eq!((status["state"].as_str(), status["stale"].as_bool()), (Some("offline"), Some(true)), "{status}");
    assert!(status["as_of"].is_string() && status["error"].is_string(), "{status}");
    assert_eq!(listed["sessions"][0]["machine"], "local", "the local rows are live");
}

#[test]
fn a_write_to_an_offline_machine_fails_at_once_and_changes_nothing() {
    let f = Fixture::new(State::Active, State::Active);
    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");

    let started = Instant::now();
    let output = f.machines.local.run(&["session", "update", &Fixture::qualified(), "--name", "Nope"]);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(output.status.code(), Some(5), "unavailable: {}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stderr).contains("box is offline; nothing changed"), "{}", String::from_utf8_lossy(&output.stderr));

    f.machines.local.json(&["machine", "connect", REMOTE]);
    assert_eq!(f.there()["name"], SAME_NAME, "the remote holds no change");
}

#[test]
fn the_cache_survives_a_restart_of_the_hub() {
    let f = Fixture::new(State::Active, State::Active);
    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");
    // The transport can no longer start the remote's daemon again.
    f.machines.local.link_to(REMOTE, &["false".to_owned()], json!({"backoff_ms": [600000]}));
    f.machines.local.run(&["daemon", "stop"]);

    let listed = f.machines.local.json(&["session", "list"]);
    let there: Vec<&Value> = listed["sessions"].as_array().unwrap().iter().filter(|r| r["machine"] == REMOTE).collect();
    assert_eq!((there.len(), there[0]["id"].as_str()), (1, Some("box/s-same0001")), "{listed}");
    let status = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert_eq!(status["stale"], true, "{status}");
}

#[test]
fn removing_a_machine_drops_its_cache() {
    let f = Fixture::new(State::Active, State::Active);
    f.machines.local.write_file("after-rm.json", r#"{"machines":[]}"#);
    f.machines.local.json(&["machine", "remove", REMOTE]);
    let listed = f.machines.local.json(&["session", "list"]);
    assert!(listed["sessions"].as_array().unwrap().iter().all(|r| r["machine"] == "local"), "{listed}");
    assert_eq!(listed["machines"].as_array().unwrap().len(), 1, "{listed}");
}

/// A script that plays a daemon that answers hello and events.subscribe and nothing else.
fn silent_remote(scratch: &Scratch) -> Vec<String> {
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"hello"'*) printf '{"jsonrpc":"2.0","id":1,"result":{"generation":1,"version":"9.9.9","machine_id":"m-silent","methods":[],"features":[]}}\n' ;;
    *events.subscribe*) printf '{"jsonrpc":"2.0","id":2,"result":{"seq":0,"snapshot":{"machine":"local"}}}\n' ;;
  esac
done
"#;
    scratch.write_executable("silent-remote.sh", script);
    vec!["sh".into(), scratch.path("silent-remote.sh").display().to_string()]
}

#[test]
fn a_machine_that_stops_answering_costs_a_list_no_more_than_the_deadline_and_editing_it_applies_live() {
    let local = Scratch::new();
    local.link_to(REMOTE, &silent_remote(&local), json!({"list_ms": 30000, "change_ms": 30000}));
    local.wait_for_link(REMOTE, "connected");
    // A short deadline, written while the link is up.
    local.link_to(REMOTE, &silent_remote(&local), json!({"list_ms": 300, "change_ms": 400}));
    std::thread::sleep(Duration::from_millis(600));

    let started = Instant::now();
    let listed = local.json(&["session", "list"]);
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    let status = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert!(status["error"].as_str().unwrap().contains("did not answer"), "{status}");

    let started = Instant::now();
    let write = local.run(&["session", "stop", "box/s-x"]);
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    assert_eq!(write.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&write.stderr).contains("the change may have applied"), "{}", String::from_utf8_lossy(&write.stderr));
}

// ---- no relaying through a relay --------------------------------------------

#[test]
fn a_hub_sees_the_machines_it_links_and_not_the_machines_they_link() {
    let (a, b, c) = (Scratch::new(), Scratch::new(), Scratch::new());
    let folder = tempfile::Builder::new().prefix("ktrl-folder-").tempdir_in("/tmp").unwrap();
    let path = folder.path().canonicalize().unwrap().to_string_lossy().into_owned();
    b.seed_session("s-onlyb001", "OnlyB", &path, State::Active);
    c.seed_session("s-onlyc001", "OnlyC", &path, State::Active);
    b.link_to("cee", &c.stdio_argv(), json!({}));
    b.wait_for_link("cee", "connected");
    a.link_to("bee", &b.stdio_argv(), json!({}));
    a.wait_for_link("bee", "connected");

    let from_b = b.json(&["session", "list"]);
    let ids = |list: &Value| -> Vec<String> { list["sessions"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect() };
    assert_eq!(ids(&from_b), ["s-onlyb001", "cee/s-onlyc001"], "b is a hub for c");

    let listed = a.json(&["session", "list"]);
    assert_eq!(ids(&listed), ["bee/s-onlyb001"], "{listed}");
    let machines: Vec<&str> = listed["machines"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(machines, ["local", "bee"]);
    for reference in ["bee/cee/s-onlyc001", "cee/s-onlyc001"] {
        let output = a.run(&["session", "show", reference]);
        assert_eq!(output.status.code(), Some(3), "{reference}: {}", String::from_utf8_lossy(&output.stderr));
    }

    let (mut events, _) = subscribe(&a);
    c.json(&["session", "update", "s-onlyc001", "--name", "Moved"]);
    let leaked = events.next_line(Duration::from_secs(2), |line| line["method"] == "event" && line["params"]["data"]["name"] == "Moved");
    assert!(leaked.is_none(), "an event of c must not reach a: {leaked:?}");
}
