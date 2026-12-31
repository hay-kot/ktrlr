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

use common::{Hostile, Machines, REMOTE, Scratch};
use ktrlr_tasks::Status;
use serde_json::{Value, json};
use sessions::State;
use test_support::wait_for;

/// Ops without a two-machine test yet. Routing to another machine is
/// hc-jtfeobb8; each op leaves this list with the test that proves it.
const PENDING: &[(&str, &str)] = &[
    ("diff.files", "the same routing as diff.changes (BY_SESSION), proven by two_machines_diff_changes; a git-backed fixture on two machines is hc-jtfeobb8"),
    ("diff.context", "the same routing as diff.changes (BY_SESSION), proven by two_machines_diff_changes; a git-backed fixture on two machines is hc-jtfeobb8"),
    ("diff.branches", "the same routing as diff.changes (BY_SESSION), proven by two_machines_diff_changes; a git-backed fixture on two machines is hc-jtfeobb8"),
    ("daemon.update", "home-only: it updates this computer's standalone ktrl and refuses another machine, whose hub updates it with machine.update; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("machine.add", "acts on this hub's machine list, not on a machine's data; covered in tests/machines.rs"),
    ("machine.connect", "acts on this hub's link to a machine; covered in tests/machines.rs"),
    ("machine.list", "reads this hub's machine list; covered in tests/machines.rs"),
    ("machine.remove", "acts on this hub's machine list; covered in tests/machines.rs"),
    ("machine.rename", "acts on this hub's machine list; covered in tests/machines.rs"),
    ("machine.update", "acts on this hub's machine list and the install on the machine; covered in tests/machines.rs"),
    ("notification.list", "the hub keeps the notification history for targets on every machine and never forwards it; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("notification.raise", "the hub keeps the notification history for targets on every machine and never forwards it; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("notification.read", "the hub keeps the notification history for targets on every machine and never forwards it; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("pin.add", "the hub keeps pins for targets on every machine and never forwards them; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("pin.list", "the hub keeps pins for targets on every machine and never forwards them; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("pin.move", "the hub keeps pins for targets on every machine and never forwards them; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("pin.remove", "the hub keeps pins for targets on every machine and never forwards them; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("cloud.login", "home-only: signs the hub itself in, and no machine is asked; used by two_machines_cloud_push, covered in crates/ktrlr-daemon/tests/cloud.rs"),
    ("cloud.logout", "home-only: removes the hub's own token, and no machine is asked; covered in crates/ktrlr-daemon/tests/cloud.rs"),
    ("pr.open", "needs a fake gh on the remote machine; routed like branch.push (BY_SESSION), covered with a fake gh in crates/ktrlr-daemon/tests/sessions.rs"),
    ("conversation.adopt", "never forwarded: it acts on the caller's own session on the daemon the caller is connected to; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("session.end", "never forwarded: it acts on the caller's own session on the daemon the caller is connected to; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("session.revive", "never forwarded: it acts on the caller's own session on the daemon the caller is connected to; covered in crates/ktrlr-daemon/tests/sessions.rs"),
    ("session.read", "needs a second core: covered over real ssh by mise run box-test (crates/ktrl/tests/box_ssh.rs), outside mise run test (hc-0te4v8bk)"),
    ("session.send", "needs a second core: covered over real ssh by mise run box-test (crates/ktrl/tests/box_ssh.rs), outside mise run test (hc-0te4v8bk)"),
    ("session.open", "needs a second core: covered over real ssh by mise run box-test (crates/ktrl/tests/box_ssh.rs), outside mise run test (hc-0te4v8bk)"),
    ("debug.terminal_cpu", "needs a second core, and has no box test yet (t-016d31dn): the hub routes it by the terminal's address, as BY_SESSION does by the session's id"),
    ("terminal.keys", "needs a second core: covered over real ssh by mise run box-test (crates/ktrl/tests/box_ssh.rs), outside mise run test (hc-0te4v8bk)"),
    ("terminal.list", "needs a second core: covered over real ssh by mise run box-test (crates/ktrl/tests/box_ssh.rs), outside mise run test (hc-0te4v8bk)"),
    ("terminal.read", "needs a second core: covered over real ssh by mise run box-test (crates/ktrl/tests/box_ssh.rs), outside mise run test (hc-0te4v8bk)"),
    ("terminal.send", "needs a second core: covered over real ssh by mise run box-test (crates/ktrl/tests/box_ssh.rs), outside mise run test (hc-0te4v8bk)"),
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
        let mut child = spawn::spawn(Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())).unwrap();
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

#[test]
fn a_machine_that_sends_faster_than_the_hub_applies_waits_on_its_own_side() {
    const SENT: u64 = 96;
    // The hub may hold 32 MiB unapplied; the reader and the link thread have a line each in hand.
    const AHEAD: u64 = 34;
    let machines = Machines::new();
    machines.remote.seed_tasks("Seeded", Status::Open);
    let hostile = Hostile::new(&machines.local, &machines.remote.stdio_argv());
    hostile.set(json!({"flood": SENT}));
    machines.local.link_to(REMOTE, &hostile.argv, json!({"read_ms": 60_000}));
    machines.local.wait_for_link(REMOTE, "connected");

    let store = sessions::SessionStore::open(&machines.local.path("data/sessions.db")).unwrap();
    let applied = || {
        let rows: Vec<Value> = store.snapshot(REMOTE, "tasks").unwrap().map(|(_, rows)| serde_json::from_str(&rows).unwrap()).unwrap_or_default();
        rows.iter().find(|row| row["id"] == "t-flood").map_or(0, |row| row["title"].as_str().unwrap().parse::<u64>().unwrap())
    };
    hostile.wait_flooded();
    let applied_by_then = applied();
    assert!(applied_by_then + AHEAD >= SENT, "the machine had sent all {SENT} MiB when the hub had applied {applied_by_then}");

    assert_eq!(machines.local.json(&["task", "show", "box/t-same0001"])["task"]["id"], "box/t-same0001", "a reply comes through behind the events");
    wait_for("the hub to apply every event", || applied() == SENT);
    assert_eq!(machines.local.link_state(REMOTE), "connected");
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
        let folder = common::folder("ktrl-folder-");
        let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
        machines.local.seed_session(SAME_ID, SAME_NAME, &path, here);
        machines.remote.seed_session(SAME_ID, SAME_NAME, &path, there);
        machines.link(json!({}));
        Fixture { machines, folder }
    }

    fn path(&self) -> String {
        common::canonical(&self.folder.path()).to_string_lossy().into_owned()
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
    assert_eq!((f.here()["state"].as_str(), f.here()["id"].as_str()), (Some("active"), Some("local/s-same0001")), "the local session is not the remote's");
}

#[test]
fn two_machines_terminal_hc() {
    let f = Fixture::new(State::Active, State::Active);
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let agent = json!({"address": "t9", "state": "live", "labels": {"ktrlr.session": SAME_ID, "ktrlr.role": "agent", "ktrlr.terminal": "agent"}});
    remote.write_file("terminals.json", &json!([agent]).to_string());
    remote.write_file("hc-stdout.txt", "the remote screen\n");
    remote.write_file("hc-stderr.txt", "a warning\n");

    let read = local.run(&["hc", "--session", &Fixture::qualified(), "read", "--lines", "3"]);
    assert_eq!((String::from_utf8_lossy(&read.stdout).as_ref(), String::from_utf8_lossy(&read.stderr).as_ref(), read.status.code()), ("the remote screen\n", "a warning\n", Some(0)));
    assert!(remote.hc_calls().lines().any(|l| l == "read t9 --lines 3"), "the remote core's hc got its own terminal: {}", remote.hc_calls());
    assert!(!local.hc_calls().contains("read"), "the local hc ran nothing: {}", local.hc_calls());

    remote.write_file("hc-code.txt", "3");
    let failed = local.run(&["hc", "--session", &Fixture::qualified(), "get"]);
    assert_eq!(failed.status.code(), Some(3), "hc's exit code is ktrl's");
    assert_eq!(String::from_utf8_lossy(&failed.stderr), "a warning\n");

    let reply = local.json(&["terminal", "hc", "--session", &Fixture::qualified(), "read"]);
    assert_eq!((reply["machine"].as_str(), reply["terminal"].as_str(), reply["code"].as_i64()), (Some(REMOTE), Some("box/t9"), Some(3)), "{reply}");

    let by_machine = local.run(&["hc", "--machine", REMOTE, "read", "t4"]);
    assert_eq!(by_machine.status.code(), Some(3));
    assert!(remote.hc_calls().lines().any(|l| l == "read t4"), "{}", remote.hc_calls());
}

#[test]
fn two_machines_session_wait() {
    let f = Fixture::new(State::Active, State::Active);
    let both = f.machines.local.json(&["session", "wait", &format!("local/{SAME_ID}"), &Fixture::qualified(), "--timeout", "0"]);
    let ids: Vec<&str> = both["sessions"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect();
    assert_eq!((ids, both["timed_out"].as_bool()), (vec!["local/s-same0001", "box/s-same0001"], Some(true)), "{both}");

    // The hub waits on its copy of box's sessions, fed by box's events: stopping the session on box itself ends the wait.
    let waited = std::thread::scope(|scope| {
        let waiter = scope.spawn(|| f.machines.local.json(&["session", "wait", &Fixture::qualified(), "--until", "done", "--timeout", "30"]));
        std::thread::sleep(std::time::Duration::from_millis(500));
        f.machines.remote.json(&["session", "stop", SAME_ID]);
        waiter.join().unwrap()
    });
    assert_eq!((waited["matched"].clone(), waited["timed_out"].as_bool()), (json!(["box/s-same0001"]), Some(false)), "{waited}");
    assert_eq!((waited["sessions"][0]["state"].as_str(), waited["sessions"][0]["machine"].as_str()), (Some("stopped"), Some(REMOTE)));
    assert_eq!(f.here()["state"], "active", "the local session with the same id is not the one that stopped");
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
fn two_machines_tag_edit() {
    let f = Fixture::new(State::Active, State::Active);
    let edited = f.machines.local.json(&["tag", "edit", "session", &Fixture::qualified(), "--add", "project/hack", "--add", "ui", "--remove", "ui"]);
    assert_eq!((edited["id"].as_str(), edited["tags"].clone()), (Some("box/s-same0001"), json!(["project/hack"])), "{edited}");
    assert_eq!(f.there()["tags"], json!(["project/hack"]));
    assert_eq!(f.here()["tags"], json!([]), "the local session with the same id must not change");
}

#[test]
fn two_machines_tag_set() {
    let f = Fixture::new(State::Active, State::Active);
    f.machines.local.json(&["tag", "edit", "session", &Fixture::qualified(), "--add", "old"]);
    let set = f.machines.local.json(&["tag", "set", "session", &Fixture::qualified(), "--tag", "a", "--tag", "b"]);
    assert_eq!((set["id"].as_str(), set["tags"].clone()), (Some("box/s-same0001"), json!(["a", "b"])), "{set}");
    assert_eq!(f.there()["tags"], json!(["a", "b"]));
    assert_eq!(f.here()["tags"], json!([]));
}

#[test]
fn two_machines_tag_list() {
    let f = Fixture::new(State::Active, State::Active);
    f.machines.local.json(&["tag", "edit", "session", &Fixture::qualified(), "--add", "there"]);
    f.machines.local.json(&["tag", "edit", "session", SAME_ID, "--add", "here"]);
    let listed = f.machines.local.json(&["tag", "list"]);
    let mut rows: Vec<(&str, &str, u64)> = listed["tags"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["tag"].as_str().unwrap(), r["sessions"].as_u64().unwrap())).collect();
    rows.sort();
    assert_eq!(rows, [(REMOTE, "there", 1), ("local", "here", 1)], "{listed}");
    let only = f.machines.local.json(&["tag", "list", "--machine", REMOTE]);
    assert_eq!(only["tags"].as_array().unwrap().len(), 1, "{only}");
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
fn two_machines_diff_changes() {
    let f = Fixture::new(State::Active, State::Active);
    let there = f.machines.local.json(&["diff", "changes", &Fixture::qualified()]);
    assert_eq!((there["machine"].as_str(), there["session"].as_str()), (Some(REMOTE), Some("box/s-same0001")), "{there}");
    let here = f.machines.local.json(&["diff", "changes", &format!("local/{SAME_ID}")]);
    assert_eq!((here["machine"].as_str(), here["session"].as_str()), (Some("local"), Some("local/s-same0001")), "{here}");
    assert!(there["unavailable"].as_str().is_some_and(|why| why.contains("no git repository")), "the seeded folder is no repository: {there}");
}

#[test]
fn two_machines_branch_list() {
    let f = Fixture::new(State::Active, State::Active);
    test_support::repo_with_commit(f.folder.path());
    let there = f.machines.local.json(&["branch", "list", &Fixture::qualified()]);
    assert_eq!((there["machine"].as_str(), there["session"].as_str(), there["current"].as_str()), (Some(REMOTE), Some("box/s-same0001"), Some("main")), "{there}");
}

#[test]
fn two_machines_branch_switch() {
    let f = Fixture::new(State::Active, State::Active);
    test_support::repo_with_commit(f.folder.path());
    let there = f.machines.local.json(&["branch", "switch", &Fixture::qualified(), "fix/there", "--create"]);
    assert_eq!((there["machine"].as_str(), there["session"].as_str(), there["branch"].as_str()), (Some(REMOTE), Some("box/s-same0001"), Some("fix/there")), "{there}");
}

#[test]
fn two_machines_branch_push() {
    let f = Fixture::new(State::Active, State::Active);
    test_support::repo_with_commit(f.folder.path());
    let refused = f.machines.local.run(&["branch", "push", &Fixture::qualified()]);
    assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("no origin"), "the remote machine's checkout has no origin yet");

    let origin = tempfile::tempdir().unwrap();
    test_support::git(origin.path(), &["init", "-q", "--bare"]);
    test_support::git(f.folder.path(), &["remote", "add", "origin", &origin.path().to_string_lossy()]);
    let there = f.machines.local.json(&["branch", "push", &Fixture::qualified()]);
    assert_eq!(
        (there["machine"].as_str(), there["session"].as_str(), there["upstream"].as_str(), there["pushed"].as_u64()),
        (Some(REMOTE), Some("box/s-same0001"), Some("origin/main"), Some(1)),
        "{there}"
    );
}

#[test]
fn two_machines_session_ship() {
    let f = Fixture::new(State::Active, State::Active);
    let there = f.machines.local.json(&["session", "ship", &Fixture::qualified(), "--checks", "notify"]);
    assert_eq!((there["machine"].as_str(), there["session"].as_str(), there["ship"]["checks"].as_str()), (Some(REMOTE), Some("box/s-same0001"), Some("notify")), "{there}");
    let own = f.machines.remote.json(&["session", "ship", SAME_ID]);
    assert_eq!(own["own"], json!({"watch": {"checks": "notify"}}), "the setting lives on the session's machine: {own}");
}

#[test]
fn two_machines_pr_draft() {
    let f = Fixture::new(State::Active, State::Active);
    let there = f.machines.local.json(&["pr", "draft", &Fixture::qualified(), "--title", "Fix it", "--body", "Why"]);
    assert_eq!((there["machine"].as_str(), there["session"].as_str(), there["draft"]["title"].as_str()), (Some(REMOTE), Some("box/s-same0001"), Some("Fix it")), "{there}");
    let shown = f.machines.remote.json(&["session", "show", SAME_ID]);
    assert_eq!(shown["ship"]["draft_pr"]["body"], "Why", "the draft lives on the session's machine: {shown}");
}

#[test]
fn two_machines_branch_sync() {
    let f = Fixture::new(State::Active, State::Active);
    test_support::repo_with_commit(f.folder.path());
    let refused = f.machines.local.run(&["branch", "sync", &Fixture::qualified()]);
    assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("no origin"), "the remote machine's checkout has no origin yet");

    let origin = tempfile::tempdir().unwrap();
    let git = test_support::git;
    git(origin.path(), &["init", "-q", "--bare", "-b", "main"]);
    git(f.folder.path(), &["remote", "add", "origin", &origin.path().to_string_lossy()]);
    git(f.folder.path(), &["push", "-q", "-u", "origin", "main"]);
    let other = tempfile::tempdir().unwrap();
    git(other.path(), &["clone", "-q", &origin.path().to_string_lossy(), "."]);
    git(other.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    git(other.path(), &["push", "-q", "origin", "main"]);

    let there = f.machines.local.json(&["branch", "sync", &Fixture::qualified()]);
    assert_eq!(
        (there["machine"].as_str(), there["session"].as_str(), there["how"].as_str(), there["onto"].as_str(), there["took"].as_u64()),
        (Some(REMOTE), Some("box/s-same0001"), Some("merge"), Some("origin/main"), Some(1)),
        "{there}"
    );
}

#[test]
fn two_machines_diff_locate() {
    let f = Fixture::new(State::Active, State::Active);
    std::fs::write(f.folder.path().join("a.txt"), "a\n").unwrap();
    let there = f.machines.local.json(&["diff", "locate", &Fixture::qualified(), "a.txt"]);
    let file = std::path::Path::new(&f.path()).join("a.txt").to_string_lossy().into_owned();
    assert_eq!((there["machine"].as_str(), there["session"].as_str(), there["file"].as_str()), (Some(REMOTE), Some("box/s-same0001"), Some(file.as_str())), "{there}");
    let here = f.machines.local.json(&["diff", "locate", &format!("local/{SAME_ID}"), "a.txt"]);
    assert_eq!((here["machine"].as_str(), here["folder"].as_str()), (Some("local"), Some(f.path().as_str())), "{here}");
    let outside = f.machines.local.run(&["diff", "locate", &Fixture::qualified(), "../a.txt"]);
    assert!(!outside.status.success(), "a path outside the checkout is refused there");
}

/// A clone of a bare origin on a branch of its own, with `keep.txt` changed: the folder both daemons' seeded sessions point at.
fn branch_checkout() -> (tempfile::TempDir, String) {
    let git = test_support::git;
    let root = common::folder("ktrl-review-");
    let base = common::canonical(&root.path());
    let seed = base.join("seed");
    std::fs::create_dir(&seed).unwrap();
    git(&seed, &["init", "-q"]);
    std::fs::write(seed.join("keep.txt"), "one\ntwo\nthree\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-qm", "base"]);
    git(&base, &["clone", "-q", "--bare", seed.to_str().unwrap(), base.join("origin.git").to_str().unwrap()]);
    let work = base.join("work");
    git(&base, &["clone", "-q", base.join("origin.git").to_str().unwrap(), work.to_str().unwrap()]);
    git(&work, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(work.join("keep.txt"), "one\nTWO\nthree\n").unwrap();
    git(&work, &["commit", "-qam", "change"]);
    let path = work.to_string_lossy().into_owned();
    (root, path)
}

/// Both daemons hold session `s-same0001` of repo `hay-kot/ktrlr` on the same branch checkout.
struct ReviewFixture {
    machines: Machines,
    _checkout: tempfile::TempDir,
}

impl ReviewFixture {
    fn new() -> Self {
        let machines = Machines::new();
        let (checkout, path) = branch_checkout();
        for scratch in [&machines.local, &machines.remote] {
            scratch.seed_session_of(SAME_ID, SAME_NAME, &path, "git@github.com:hay-kot/ktrlr.git", State::Active);
        }
        machines.link(json!({}));
        ReviewFixture { machines, _checkout: checkout }
    }

    /// Puts a review of the remote's session through the hub: one comment on line 2 of keep.txt.
    fn put_on_box(&self, summary: &str) -> Value {
        self.put_on_box_as("claude", summary)
    }

    fn put_on_box_as(&self, author: &str, summary: &str) -> Value {
        let mut hub = Relay::spawn(&self.machines.local.stdio_argv());
        hub.call("hello", json!({"generation": 1}));
        let reply = hub.call(
            "review.put",
            json!({"session": Fixture::qualified(), "author": author, "summary": summary, "comments": [{"path": "keep.txt", "start_line": 2, "severity": "issue", "text": "why TWO?"}]}),
        );
        assert!(reply["error"].is_null(), "{reply}");
        reply["result"].clone()
    }

    fn box_state(&self) -> Value {
        self.machines.remote.json(&["review", "state", SAME_ID])
    }

    fn here_state(&self) -> Value {
        self.machines.local.json(&["review", "state", &format!("local/{SAME_ID}")])
    }
}

#[test]
fn two_machines_review_put() {
    let f = ReviewFixture::new();
    let mut hub = Relay::spawn(&f.machines.local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));
    let refused = hub.call(
        "review.put",
        json!({"session": Fixture::qualified(), "summary": "s", "comments": [{"path": "keep.txt", "start_line": 2, "text": "ok"}, {"path": "keep.txt", "start_line": 99, "text": "bad"}, {"path": "nope.txt", "start_line": 1, "text": "bad"}]}),
    );
    assert_eq!(refused["error"]["data"]["kind"], "invalid", "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("not in the branch diff") && !message.contains("comment 1"), "{message}");
    assert_eq!(f.box_state()["open"].as_array().unwrap().len(), 0, "a refused review stores nothing");

    let put = f.put_on_box("Verdict: REQUEST CHANGES.");
    assert!(put["id"].as_str().unwrap().starts_with("box/rv-"), "{put}");
    assert_eq!((put["session"].as_str(), put["machine"].as_str(), put["repo"].as_str()), (Some("box/s-same0001"), Some(REMOTE), Some("hay-kot/ktrlr")), "{put}");
    let comment = &put["comments"][0];
    assert!(comment["id"].as_str().unwrap().starts_with("box/rc-") && comment["review"] == put["id"], "{put}");
    assert_eq!((comment["quote"].as_str(), comment["status"].as_str()), (Some("+TWO"), Some("open")), "the quote reads the rows");
    assert_eq!(put["author_session"], Value::Null, "a forwarded put carries no verified caller");

    let there = f.box_state();
    assert_eq!(there["open"].as_array().unwrap().len(), 1, "{there}");
    assert!(there["open"][0]["id"].as_str().unwrap().starts_with("local/rv-"), "the machine's own daemon names its records local");
    assert_eq!(f.here_state()["open"].as_array().unwrap().len(), 0, "the local session with the same id has no review");

    f.put_on_box_as("codex", "Another reviewer.");
    assert_eq!(f.box_state()["open"].as_array().unwrap().len(), 2, "another author's put adds a review");
    f.put_on_box("Second look.");
    let state = f.machines.local.json(&["review", "state", &Fixture::qualified()]);
    assert_eq!(state["open"].as_array().unwrap().len(), 2, "the same author's second round replaced its first: {state}");
    assert_eq!(state["earlier"][0]["id"], put["id"], "the first round is kept as an earlier round: {state}");
    assert_eq!(state["earlier"][0]["comments"][0]["status"], "superseded", "{state}");
}

#[test]
fn two_machines_review_list() {
    let f = ReviewFixture::new();
    f.put_on_box("one");
    let by_session = f.machines.local.json(&["review", "list", "--session", &Fixture::qualified()]);
    assert_eq!(by_session["reviews"].as_array().unwrap().len(), 1, "{by_session}");
    assert!(by_session["reviews"][0]["session"] == "box/s-same0001", "{by_session}");
    let history = f.machines.local.json(&["review", "list", "--repo", "hay-kot/ktrlr"]);
    let rows: Vec<(&str, &str)> = history["reviews"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["session"].as_str().unwrap())).collect();
    assert_eq!(rows, [(REMOTE, "box/s-same0001")], "{history}");
    let machines: Vec<&str> = history["machines"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(machines, ["local", REMOTE], "{history}");
    let only_here = f.machines.local.json(&["review", "list", "--repo", "hay-kot/ktrlr", "--machine", "local"]);
    assert!(only_here["reviews"].as_array().unwrap().is_empty(), "{only_here}");
    let other_repo = f.machines.local.json(&["review", "list", "--repo", "a/b"]);
    assert!(other_repo["reviews"].as_array().unwrap().is_empty(), "{other_repo}");
}

#[test]
fn two_machines_review_state() {
    let f = ReviewFixture::new();
    let put = f.put_on_box("one");
    let state = f.machines.local.json(&["review", "state", &Fixture::qualified()]);
    assert_eq!((state["machine"].as_str(), state["session"].as_str(), state["unseen"].as_bool()), (Some(REMOTE), Some("box/s-same0001"), Some(true)), "{state}");
    assert_eq!(state["open"][0]["id"], put["id"]);
    assert_eq!(f.here_state()["unseen"], false, "{}", f.here_state());
}

#[test]
fn two_machines_review_viewed() {
    let f = ReviewFixture::new();
    let state = f.machines.local.json(&["review", "viewed", &Fixture::qualified(), "--path", "keep.txt", "--version", "v1"]);
    assert_eq!((state["machine"].as_str(), state["session"].as_str()), (Some(REMOTE), Some("box/s-same0001")), "{state}");
    assert_eq!(state["viewed"], json!([{"path": "keep.txt", "version": "v1"}]), "{state}");
    assert_eq!(f.box_state()["viewed"], json!([{"path": "keep.txt", "version": "v1"}]), "the mark is in the box's store");
    assert_eq!(f.here_state()["viewed"], json!([]), "the same session id here has none");
    let cleared = f.machines.local.json(&["review", "viewed", &Fixture::qualified(), "--path", "keep.txt", "--version", "", "--viewed", "false"]);
    assert_eq!(cleared["viewed"], json!([]), "{cleared}");
}

#[test]
fn two_machines_review_clear() {
    let f = ReviewFixture::new();
    f.put_on_box("one");
    f.put_on_box_as("codex", "two");
    let cleared = f.machines.local.json(&["review", "clear", &Fixture::qualified()]);
    assert_eq!((cleared["cleared"].as_u64(), cleared["session"].as_str(), cleared["machine"].as_str()), (Some(2), Some("box/s-same0001"), Some(REMOTE)), "{cleared}");
    assert!(f.box_state()["open"].as_array().unwrap().is_empty());
    let kept = f.machines.remote.json(&["review", "list", "--session", SAME_ID]);
    assert_eq!(kept["reviews"].as_array().unwrap().len(), 2, "clear changes the status and keeps the rows: {kept}");
    assert!(kept["reviews"].as_array().unwrap().iter().all(|r| r["status"] == "dismissed"));
}

#[test]
fn two_machines_review_clear_description() {
    let f = ReviewFixture::new();
    let mut hub = Relay::spawn(&f.machines.local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));
    let put = hub.call("review.put", json!({"session": Fixture::qualified(), "description": "On the box."}));
    assert!(put["error"].is_null(), "{put}");
    let here = f.machines.local.run(&["review", "put", "--session", &format!("local/{SAME_ID}"), "--description", "Here."]);
    assert!(here.status.success(), "{}", String::from_utf8_lossy(&here.stderr));
    assert_eq!(f.box_state()["description"]["text"], "On the box.");

    let state = f.machines.local.json(&["review", "clear_description", &Fixture::qualified()]);
    assert_eq!((state["machine"].as_str(), state["session"].as_str()), (Some(REMOTE), Some("box/s-same0001")), "{state}");
    assert!(state.get("description").is_none(), "{state}");
    assert!(f.box_state().get("description").is_none(), "the box's store cleared it");
    assert_eq!(f.here_state()["description"]["text"], "Here.", "the same session id here keeps its own");
}

#[test]
fn two_machines_review_seen() {
    let f = ReviewFixture::new();
    f.put_on_box("one");
    let state = f.machines.local.json(&["review", "seen", &Fixture::qualified()]);
    assert_eq!((state["machine"].as_str(), state["session"].as_str(), state["unseen"].as_bool()), (Some(REMOTE), Some("box/s-same0001"), Some(false)), "{state}");
    assert_eq!(f.box_state()["unseen"], false, "the box keeps the mark: {}", f.box_state());
}

#[test]
fn two_machines_review_dismiss() {
    let f = ReviewFixture::new();
    let put = f.put_on_box("one");
    let other = f.put_on_box_as("codex", "two");
    let comment = put["comments"][0]["id"].as_str().unwrap().to_owned();
    let state = f.machines.local.json(&["review", "dismiss", &Fixture::qualified(), "--comment", &comment]);
    assert_eq!(state["open"].as_array().unwrap().len(), 1, "the only comment ended its review: {state}");
    assert_eq!(state["open"][0]["id"], other["id"]);

    let wrong_machine = f.machines.local.run(&["review", "dismiss", &Fixture::qualified(), "--review", "local/rv-whatever"]);
    assert_eq!(wrong_machine.status.code(), Some(2), "{}", String::from_utf8_lossy(&wrong_machine.stderr));
    let state = f.machines.local.json(&["review", "dismiss", &Fixture::qualified(), "--review", other["id"].as_str().unwrap()]);
    assert!(state["open"].as_array().unwrap().is_empty(), "{state}");
    let history = f.machines.remote.json(&["review", "list", "--session", SAME_ID]);
    assert!(history["reviews"].as_array().unwrap().iter().all(|r| r["status"] == "dismissed" && r["comments"][0]["status"] == "dismissed"), "{history}");
}

#[test]
fn two_machines_review_comment() {
    let f = ReviewFixture::new();
    let put = f.put_on_box("one");
    let state = f.machines.local.json(&["review", "comment", &Fixture::qualified(), "--path", "keep.txt", "--start-line", "2", "--text", "keep the case"]);
    assert_eq!((state["machine"].as_str(), state["session"].as_str()), (Some(REMOTE), Some("box/s-same0001")), "{state}");
    let mine = &state["draft"]["comments"][0];
    assert!(state["draft"]["id"].as_str().unwrap().starts_with("box/rv-") && mine["id"].as_str().unwrap().starts_with("box/rc-"), "{state}");
    assert_eq!(mine["quote"], "+TWO", "the box's checkout was read: {state}");

    let agent_comment = put["comments"][0]["id"].as_str().unwrap().to_owned();
    let replied = f.machines.local.json(&["review", "comment", &Fixture::qualified(), "--parent", &agent_comment, "--text", "agreed"]);
    assert_eq!(replied["draft"]["comments"][1]["parent"].as_str(), Some(agent_comment.as_str()), "{replied}");
    let edited = f.machines.local.json(&["review", "comment", &Fixture::qualified(), "--id", mine["id"].as_str().unwrap(), "--text", "edited"]);
    assert_eq!(edited["draft"]["comments"][0]["text"], "edited");
    let wrong_machine = f.machines.local.run(&["review", "comment", &Fixture::qualified(), "--parent", "local/rc-whatever", "--text", "x"]);
    assert_eq!(wrong_machine.status.code(), Some(2), "{}", String::from_utf8_lossy(&wrong_machine.stderr));

    assert_eq!(f.box_state()["draft"]["comments"].as_array().unwrap().len(), 2, "the draft is in the box's store");
    assert_eq!(f.here_state()["draft"], Value::Null, "the same session id here has none");
}

#[test]
fn two_machines_review_file_comment() {
    let f = ReviewFixture::new();
    let state = f.machines.local.json(&["review", "comment", &Fixture::qualified(), "--kind", "file", "--path", "keep.txt", "--text", "rename this file"]);
    let mine = &state["draft"]["comments"][0];
    assert!(mine["id"].as_str().unwrap().starts_with("box/rc-"), "{state}");
    assert_eq!((mine["kind"].as_str(), mine["path"].as_str(), mine["start_line"].as_u64()), (Some("file"), Some("keep.txt"), Some(0)), "{state}");
    let edited = f.machines.local.json(&["review", "comment", &Fixture::qualified(), "--id", mine["id"].as_str().unwrap(), "--text", "rename it to kept.txt"]);
    assert_eq!(edited["draft"]["comments"][0]["text"], "rename it to kept.txt");

    let mut hub = Relay::spawn(&f.machines.local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));
    // The box's session has no terminal in this fixture, so the box builds the text and cannot type it.
    let failed = hub.call("review.send", json!({"session": Fixture::qualified()}));
    let text = failed["error"]["data"]["detail"]["text"].as_str().unwrap();
    assert!(text.contains("## 1. keep.txt (whole file)\n> rename it to kept.txt"), "{text}");

    assert_eq!(f.box_state()["draft"]["comments"].as_array().unwrap().len(), 1, "the file comment is in the box's store");
    assert_eq!(f.here_state()["draft"], Value::Null, "the same session id here has none");
}

#[test]
fn two_machines_review_uncomment() {
    let f = ReviewFixture::new();
    let state = f.machines.local.json(&["review", "comment", &Fixture::qualified(), "--kind", "review", "--text", "split this up"]);
    let id = state["draft"]["comments"][0]["id"].as_str().unwrap().to_owned();
    let here = f.machines.local.json(&["review", "comment", &format!("local/{SAME_ID}"), "--kind", "review", "--text", "local one"]);
    let gone = f.machines.local.json(&["review", "uncomment", &Fixture::qualified(), "--comment", &id]);
    assert_eq!((gone["session"].as_str(), gone["draft"].clone()), (Some("box/s-same0001"), Value::Null), "{gone}");
    assert_eq!(f.box_state()["draft"], Value::Null);
    assert_eq!(f.here_state()["draft"]["id"], here["draft"]["id"], "the local draft is untouched");
}

#[test]
fn two_machines_review_send() {
    let f = ReviewFixture::new();
    f.put_on_box("one");
    f.machines.local.json(&["review", "comment", &Fixture::qualified(), "--kind", "review", "--text", "from the hub"]);
    f.machines.local.json(&["review", "comment", &format!("local/{SAME_ID}"), "--kind", "review", "--text", "stays here"]);
    let mut hub = Relay::spawn(&f.machines.local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));

    let across = hub.call("review.send", json!({"session": Fixture::qualified(), "to": format!("local/{SAME_ID}")}));
    assert_eq!(across["error"]["data"]["kind"], "invalid", "a review never crosses machines: {across}");

    // The box's session has no terminal in this fixture, so the box builds the text and cannot type it.
    let failed = hub.call("review.send", json!({"session": Fixture::qualified()}));
    assert_eq!(failed["error"]["data"]["kind"], "not_found", "{failed}");
    let text = failed["error"]["data"]["detail"]["text"].as_str().unwrap();
    assert!(text.contains("> from the hub") && text.contains("> claude (issue): why TWO?") && !text.contains("stays here"), "the box's review, not this machine's: {text}");
    assert_eq!(f.box_state()["draft"]["comments"][0]["status"], "open", "nothing changed on the box");
    assert_eq!(f.here_state()["draft"]["comments"][0]["status"], "open");
}

#[test]
fn two_machines_review_publish() {
    let f = ReviewFixture::new();
    f.put_on_box("one");
    let mut hub = Relay::spawn(&f.machines.local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));

    // The box's own ids only: an id that names this machine has no meaning on the box.
    let foreign = hub.call("review.publish", json!({"session": Fixture::qualified(), "comments": ["local/rc-1a2b3c4d"], "dry_run": true}));
    assert_eq!(foreign["error"]["data"]["kind"], "invalid", "{foreign}");
    // The box looks the comments up before it asks GitHub anything, so this reaches the box and no further. It names the id as the box knows it.
    let unknown = hub.call("review.publish", json!({"session": Fixture::qualified(), "comments": ["box/rc-nope0000"], "dry_run": true}));
    assert_eq!(unknown["error"]["data"]["kind"], "not_found", "{unknown}");
    assert!(unknown["error"]["message"].as_str().unwrap().contains("no comment rc-nope0000 in session s-same0001"), "{unknown}");

    // The CLI takes the flags: repeated --comment, --event with a dash, --dry-run. The box answers not_found (exit 3) before it asks GitHub.
    let cli = f.machines.remote.run(&["review", "publish", SAME_ID, "--comment", "rc-nope0000", "--comment", "rc-nope0001", "--event", "request-changes", "--body", "x", "--dry-run"]);
    assert_eq!(cli.status.code(), Some(3), "{}", String::from_utf8_lossy(&cli.stderr));
    assert!(String::from_utf8_lossy(&cli.stderr).contains("no comment rc-nope0000"), "{}", String::from_utf8_lossy(&cli.stderr));
}

#[test]
fn two_machines_review_reply() {
    let f = ReviewFixture::new();
    let put = f.put_on_box("one");
    let comment = put["comments"][0]["id"].clone();
    assert!(comment.as_str().unwrap().starts_with("box/rc-"), "{put}");
    let mut hub = Relay::spawn(&f.machines.local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));

    let reply = hub.call("review.reply", json!({"session": Fixture::qualified(), "comment": comment, "text": "fixed"}));
    assert!(reply["error"].is_null(), "{reply}");
    let answered = &reply["result"]["replies"][0];
    assert!(answered["id"].as_str().unwrap().starts_with("box/rc-"), "{reply}");
    assert_eq!((answered["parent"].clone(), answered["review"].clone(), answered["text"].as_str()), (comment, put["id"].clone(), Some("fixed")), "the answer names the box's records: {reply}");

    let there = f.box_state();
    assert_eq!((there["replies"].as_array().unwrap().len(), there["replies"][0]["text"].as_str()), (1, Some("fixed")), "{there}");
    assert_eq!(f.here_state()["replies"].as_array().unwrap().len(), 0, "the local session with the same id has no reply");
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

fn hub_pins(f: &Fixture) -> Vec<(String, String, String)> {
    let listed = f.machines.local.json(&["pin", "list"]);
    listed["pins"].as_array().unwrap().iter().map(|p| (p["machine"].as_str().unwrap().to_owned(), p["kind"].as_str().unwrap().to_owned(), p["target"].as_str().unwrap().to_owned())).collect()
}

fn pin(machine: &str, kind: &str, target: &str) -> (String, String, String) {
    (machine.to_owned(), kind.to_owned(), target.to_owned())
}

/// The hub keeps the pin of a remote session and learns of the delete or recycle from the remote's event.
#[test]
fn a_remote_session_delete_drops_its_pin_on_the_hub() {
    let f = Fixture::new(State::Stopped, State::Stopped);
    for machine in [REMOTE, "local"] {
        f.machines.local.json(&["pin", "add", "session", SAME_ID, "--machine", machine]);
    }
    f.machines.local.json(&["pin", "add", "terminal", "t7", "--machine", REMOTE]);

    f.machines.local.json(&["session", "recycle", &Fixture::qualified()]);
    wait_for("the recycled session's pin to go", || !hub_pins(&f).contains(&pin(REMOTE, "session", SAME_ID)));
    assert_eq!(hub_pins(&f), [pin("local", "session", SAME_ID), pin(REMOTE, "terminal", "t7")], "the local session with the same id and the remote terminal keep their pins");

    f.machines.local.json(&["pin", "add", "session", SAME_ID, "--machine", REMOTE]);
    f.machines.local.json(&["session", "delete", &Fixture::qualified()]);
    wait_for("the deleted session's pin to go", || !hub_pins(&f).contains(&pin(REMOTE, "session", SAME_ID)));
    assert_eq!(hub_pins(&f), [pin("local", "session", SAME_ID), pin(REMOTE, "terminal", "t7")]);
}

#[test]
fn two_machines_session_create() {
    let machines = Machines::new();
    machines.link(json!({}));
    let folder = common::folder("ktrl-folder-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();

    let there = machines.local.json(&["session", "create", SAME_NAME, "--path", &path, "--no-agent", "--machine", REMOTE]);
    let here = machines.local.json(&["session", "create", SAME_NAME, "--path", &path, "--no-agent"]);
    let id = there["id"].as_str().unwrap().strip_prefix("box/").expect("an id on box starts with box/").to_owned();
    assert_eq!(there["machine"], REMOTE, "{there}");
    assert!(there["run_id"].as_str().is_some_and(|run| run.starts_with("box/")), "{there}");
    assert_eq!(here["machine"], "local", "{here}");

    let on_remote = machines.remote.json(&["session", "list"]);
    let rows = on_remote["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{on_remote}");
    assert_eq!((rows[0]["id"].as_str(), rows[0]["name"].as_str(), rows[0]["path"].as_str()), (Some(format!("local/{id}").as_str()), Some(SAME_NAME), Some(path.as_str())), "{on_remote}");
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
    let entries = json!([{"name": "a", "path": common::any_folder(), "no_agent": true}, {"name": "b", "path": common::any_folder(), "no_agent": true, "machine": REMOTE}]);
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
    assert_eq!(rows, [("local/s-same0001", "local", "active"), ("box/s-same0001", REMOTE, "stopped")], "{listed}");
    let machines: Vec<(&str, &str, bool)> =
        listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap(), m["stale"].as_bool().unwrap_or(false))).collect();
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
    // Hayden, approval #15: a bare id is this machine's, as `local/<id>` is.
    let f = Fixture::new(State::Active, State::Stopped);
    let shown = f.machines.local.json(&["session", "show", SAME_ID]);
    assert_eq!((shown["machine"].as_str(), shown["state"].as_str()), (Some("local"), Some("active")), "{shown}");
}

#[test]
fn a_local_id_from_a_reply_works_as_input_like_a_bare_one() {
    let machines = Machines::new();
    let local = &machines.local;
    local.seed_tasks("Here", Status::Open);
    local.seed_run("r-same0001", "Here run", &common::any_folder(), runs::Status::Succeeded, 1);
    local.seed_session(SAME_ID, SAME_NAME, &common::any_folder(), State::Stopped);

    let task = local.json(&["task", "show", "local/t-same0001"]);
    assert_eq!(task["task"]["parent_id"].as_str().map(|p| p.trim_start_matches("local/")), Some("t-epic0001"), "{task}");
    let updated = local.json(&["task", "update", "local/t-same0001", "--add-blocker", "local/t-epic0001"]);
    assert_eq!(updated["blocker_ids"].as_array().map(Vec::len), Some(1), "{updated}");
    let listed = local.json(&["task", "list", "local/t-epic0001"]);
    assert_eq!(listed["tasks"].as_array().map(Vec::len), Some(1), "an epic filter: {listed}");

    assert_eq!(local.json(&["run", "show", "local/r-same0001"])["run"]["title"], "Here run");
    assert_eq!(local.json(&["run", "show", "r-same0001"])["run"]["title"], "Here run");

    let pinned = local.json(&["pin", "add", "session", &format!("local/{SAME_ID}")]);
    assert_eq!((pinned["pins"][0]["machine"].as_str(), pinned["pins"][0]["target"].as_str()), (Some("local"), Some(SAME_ID)), "{pinned}");
    let unpinned = local.json(&["pin", "remove", "session", SAME_ID]);
    assert_eq!(unpinned["pins"].as_array().map(Vec::len), Some(0), "the bare id names the same pin: {unpinned}");
}

#[test]
fn an_unknown_machine_part_is_part_of_a_session_name() {
    let f = Fixture::new(State::Active, State::Stopped);
    let missing = f.machines.local.run(&["session", "show", "elsewhere/s-same0001"]);
    assert_eq!(missing.status.code(), Some(3), "{}", String::from_utf8_lossy(&missing.stderr));
}

// ---- run and repo ops through the hub ---------------------------------------
//
// Both machines hold a run with the same id, title and folder, in different
// states, and a log line that names each machine's own data folder.

const SAME_RUN: &str = "r-same0001";
const SAME_TITLE: &str = "Same run";
const OLDER: i64 = 1_700_000_000_000_000_000;
const NEWER: i64 = 1_700_000_100_000_000_000;

struct RunFixture {
    machines: Machines,
    folder: tempfile::TempDir,
}

impl RunFixture {
    /// The local machine's run has status `here`, the remote's `there`, and the hub is linked.
    fn new(here: runs::Status, there: runs::Status) -> RunFixture {
        let machines = Machines::new();
        let folder = common::folder("ktrl-folder-");
        let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
        machines.local.seed_run(SAME_RUN, SAME_TITLE, &path, here, OLDER);
        machines.remote.seed_run(SAME_RUN, SAME_TITLE, &path, there, NEWER);
        machines.link(json!({}));
        RunFixture { machines, folder }
    }

    fn path(&self) -> String {
        common::canonical(&self.folder.path()).to_string_lossy().into_owned()
    }

    fn qualified() -> String {
        format!("{REMOTE}/{SAME_RUN}")
    }

    fn here(&self) -> Value {
        self.machines.local.json(&["run", "show", &format!("local/{SAME_RUN}")])
    }

    fn there(&self) -> Value {
        self.machines.remote.json(&["run", "show", SAME_RUN])
    }
}

#[test]
fn two_machines_tag_a_run_on_the_machine_that_keeps_it() {
    let f = RunFixture::new(runs::Status::Succeeded, runs::Status::Failed);
    let local = &f.machines.local;
    let edited = local.json(&["tag", "edit", "run", &RunFixture::qualified(), "--add", "project/demo"]);
    assert_eq!((edited["id"].as_str(), edited["tags"].clone()), (Some(RunFixture::qualified().as_str()), json!(["project/demo"])), "{edited}");
    assert_eq!(f.there()["run"]["tags"], json!(["project/demo"]), "the remote keeps the tag");
    assert!(f.here()["run"].get("tags").is_none(), "the local run of the same id is untouched: {}", f.here());

    let listed = local.json(&["run", "list"]);
    let rows: Vec<(&str, Value)> = listed["runs"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r["tags"].clone())).collect();
    assert!(rows.contains(&(RunFixture::qualified().as_str(), json!(["project/demo"]))), "{listed}");
    assert!(rows.contains(&(format!("local/{SAME_RUN}").as_str(), Value::Null)), "{listed}");
    let demo = local.json(&["tag", "list"])["tags"].as_array().unwrap().iter().find(|r| r["tag"] == "project/demo").cloned().unwrap();
    assert_eq!((demo["machine"].as_str(), demo["runs"].as_u64()), (Some(REMOTE), Some(1)), "{demo}");

    let set = local.json(&["tag", "set", "run", &RunFixture::qualified(), "--tag", "ci"]);
    assert_eq!(set["tags"], json!(["ci"]), "{set}");
    let missing = local.run(&["tag", "edit", "run", &format!("{REMOTE}/r-nowhere1"), "--add", "x"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

/// Waits until `scratch`'s own `ktrl` says the run has `status`.
fn wait_for_run(scratch: &Scratch, id: &str, status: &str) {
    wait_for(&format!("run {id} to be {status}"), || scratch.json(&["run", "show", id])["run"]["status"] == status);
}

#[test]
fn two_machines_run_show() {
    let f = RunFixture::new(runs::Status::Failed, runs::Status::Succeeded);
    let shown = f.machines.local.json(&["run", "show", &RunFixture::qualified()]);
    let run = &shown["run"];
    assert_eq!((run["id"].as_str(), run["machine"].as_str(), run["status"].as_str(), run["title"].as_str()), (Some("box/r-same0001"), Some(REMOTE), Some("succeeded"), Some(SAME_TITLE)), "{shown}");
    assert_eq!(shown["steps"][0]["run_id"], "box/r-same0001", "{shown}");
    assert_eq!(shown["steps"][0]["cwd"], f.path().as_str());
    assert_eq!(f.there()["run"]["status"], "succeeded");
    assert_eq!((f.here()["run"]["id"].as_str(), f.here()["run"]["status"].as_str()), (Some("local/r-same0001"), Some("failed")), "the local run is not the remote's");

    let missing = f.machines.local.run(&["run", "show", "box/r-nothere"]);
    assert_eq!(missing.status.code(), Some(3), "{}", String::from_utf8_lossy(&missing.stderr));
}

#[test]
fn two_machines_run_logs() {
    let f = RunFixture::new(runs::Status::Failed, runs::Status::Succeeded);
    let logs = f.machines.local.json(&["run", "logs", &RunFixture::qualified()]);
    let own = f.machines.remote.json(&["run", "logs", SAME_RUN]);
    assert_eq!(logs["lines"][0]["text"], own["lines"][0]["text"], "the lines are the remote's: {logs}");
    assert_ne!(logs["lines"][0]["text"], f.machines.local.json(&["run", "logs", SAME_RUN])["lines"][0]["text"]);
    assert_eq!(logs["lines"][0]["run_id"], "box/r-same0001", "{logs}");
    assert_eq!((logs["next"].clone(), logs["finished"].clone()), (own["next"].clone(), json!(true)), "the cursor is the remote's own");
    let after = f.machines.local.json(&["run", "logs", &RunFixture::qualified(), "--after", &own["next"].to_string()]);
    assert_eq!(after["lines"].as_array().unwrap().len(), 0, "{after}");
}

// `run exec` runs sh; Windows process control for runs is t-f46si8hg.
#[cfg(unix)]
#[test]
fn two_machines_run_exec() {
    let machines = Machines::new();
    machines.link(json!({}));
    let folder = common::folder("ktrl-folder-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();

    let there = machines.local.json(&["run", "exec", "--title", SAME_TITLE, "--cwd", &path, "--machine", REMOTE, "sh", "-c", "pwd"]);
    let here = machines.local.json(&["run", "exec", "--title", SAME_TITLE, "--cwd", &path, "sh", "-c", "pwd"]);
    let id = there["run"]["id"].as_str().unwrap().strip_prefix("box/").expect("a run on box starts with box/").to_owned();
    assert_eq!(there["run"]["machine"], REMOTE, "{there}");
    assert_eq!(here["run"]["machine"], "local", "{here}");

    wait_for_run(&machines.remote, &id, "succeeded");
    let on_remote = machines.remote.json(&["run", "list"]);
    let rows = on_remote["runs"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "the local run must not be on the remote: {on_remote}");
    assert_eq!((rows[0]["id"].as_str(), rows[0]["title"].as_str(), rows[0]["machine"].as_str()), (Some(format!("local/{id}").as_str()), Some(SAME_TITLE), Some("local")), "{on_remote}");
    let steps = machines.remote.json(&["run", "show", &id]);
    assert_eq!(steps["steps"][0]["cwd"], path.as_str(), "{steps}");
    let own = machines.local.json(&["run", "list", "--machine", "local"]);
    assert_eq!(own["runs"].as_array().unwrap().len(), 1, "{own}");
    assert_ne!(own["runs"][0]["id"].as_str(), Some(id.as_str()));

    let nowhere = machines.local.run(&["run", "exec", "--machine", "nowhere", "true"]);
    assert_eq!(nowhere.status.code(), Some(5), "{}", String::from_utf8_lossy(&nowhere.stderr));
}

// `run exec` runs sh; Windows process control for runs is t-f46si8hg.
#[cfg(unix)]
#[test]
fn two_machines_run_cancel() {
    let machines = Machines::new();
    machines.link(json!({}));
    let there = machines.local.json(&["run", "exec", "--title", SAME_TITLE, "--machine", REMOTE, "sleep", "60"]);
    let here = machines.local.json(&["run", "exec", "--title", SAME_TITLE, "sleep", "60"]);
    let qualified = there["run"]["id"].as_str().unwrap().to_owned();
    let id = qualified.strip_prefix("box/").unwrap().to_owned();
    let own = here["run"]["id"].as_str().unwrap().to_owned();

    let cancelled = machines.local.json(&["run", "cancel", &qualified]);
    assert_eq!(cancelled["run"]["id"], qualified.as_str(), "{cancelled}");
    wait_for_run(&machines.remote, &id, "cancelled");
    assert_eq!(machines.local.json(&["run", "show", &own])["run"]["status"], "running", "the local run must go on");

    let again = machines.local.run(&["run", "cancel", &qualified]);
    assert_eq!(again.status.code(), Some(4), "a run that ended is a conflict: {}", String::from_utf8_lossy(&again.stderr));
    machines.local.json(&["run", "cancel", &own]);
}

#[test]
fn two_machines_run_retry() {
    let f = RunFixture::new(runs::Status::Failed, runs::Status::Failed);
    let retried = f.machines.local.json(&["run", "retry", &RunFixture::qualified()]);
    let new_id = retried["run"]["id"].as_str().unwrap().to_owned();
    assert!(new_id.starts_with("box/r-") && new_id != RunFixture::qualified(), "a retry on box is a box run: {retried}");
    assert_eq!((retried["run"]["machine"].as_str(), retried["run"]["links"]["retry_of"].as_str()), (Some(REMOTE), Some("box/r-same0001")), "{retried}");

    let bare = new_id.strip_prefix("box/").unwrap();
    wait_for_run(&f.machines.remote, bare, "succeeded");
    assert_eq!(f.machines.remote.json(&["run", "show", bare])["run"]["links"]["retry_of"], "local/r-same0001");
    assert_eq!(f.machines.remote.json(&["run", "list"])["runs"].as_array().unwrap().len(), 2);
    assert_eq!(f.machines.local.json(&["run", "list", "--machine", "local"])["runs"].as_array().unwrap().len(), 1, "the local run was not retried");
    assert_eq!(f.here()["run"]["status"], "failed");
}

#[test]
fn two_machines_run_list() {
    let f = RunFixture::new(runs::Status::Failed, runs::Status::Succeeded);
    let listed = f.machines.local.json(&["run", "list"]);
    let rows: Vec<(&str, &str, &str)> = listed["runs"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r["machine"].as_str().unwrap(), r["status"].as_str().unwrap())).collect();
    assert_eq!(rows, [("box/r-same0001", REMOTE, "succeeded"), ("local/r-same0001", "local", "failed")], "newest first, across machines: {listed}");
    let machines: Vec<(&str, &str, bool)> =
        listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap(), m["stale"].as_bool().unwrap_or(false))).collect();
    assert_eq!(machines, [("local", "connected", false), (REMOTE, "connected", false)], "{listed}");

    let only_box = f.machines.local.json(&["run", "list", "--machine", REMOTE]);
    assert_eq!(only_box["runs"].as_array().unwrap().len(), 1, "{only_box}");
    assert_eq!(only_box["machines"].as_array().unwrap().len(), 1, "{only_box}");
    let none = f.machines.local.run(&["run", "list", "--machine", "nowhere"]);
    assert_eq!(none.status.code(), Some(3), "{}", String::from_utf8_lossy(&none.stderr));

    // The filters reach every machine, and the limit applies to the merged list.
    let failed = f.machines.local.json(&["run", "list", "--status", "failed"]);
    assert_eq!(failed["runs"].as_array().unwrap().len(), 1, "{failed}");
    assert_eq!(failed["runs"][0]["id"], "local/r-same0001");
    let limited = f.machines.local.json(&["run", "list", "--limit", "1"]);
    assert_eq!(limited["runs"].as_array().unwrap().len(), 1, "{limited}");
    assert_eq!(limited["runs"][0]["id"], "box/r-same0001");
    let by_kind = f.machines.local.json(&["run", "list", "--kind", "session.create"]);
    assert!(by_kind["runs"].as_array().unwrap().is_empty(), "{by_kind}");
    let by_session = f.machines.local.json(&["run", "list", "--session", "box/s-none"]);
    assert!(by_session["runs"].as_array().unwrap().is_empty() && by_session["machines"].as_array().unwrap().len() == 1, "{by_session}");
    let mixed = f.machines.local.run(&["run", "list", "--session", "box/s-a", "--batch", "r-b"]);
    assert_eq!(mixed.status.code(), Some(2), "{}", String::from_utf8_lossy(&mixed.stderr));
}

#[test]
fn two_machines_rules_resolve() {
    let machines = Machines::new();
    let rules = |setup: &str| json!({"rules": [{"pattern": "acme/*", "setup": [setup], "branch_template": format!("{setup}/{{slug}}")}]});
    machines.remote.write_daemon_json(&rules("box"));
    machines.local.list_machine_in_core(REMOTE);
    let mut local = rules("here");
    local["machines"] = json!({REMOTE: {"argv": machines.remote.stdio_argv()}});
    machines.local.write_daemon_json(&local);
    machines.local.wait_for_link(REMOTE, "connected");

    let there = machines.local.json(&["rules", "resolve", "--machine", REMOTE, "--remote", "git@github.com:acme/app.git"]);
    assert_eq!((there["machine"].as_str(), there["setup"].clone(), there["branch_template"].as_str()), (Some(REMOTE), json!(["box"]), Some("box/{slug}")), "the remote's own rules answer: {there}");
    let here = machines.local.json(&["rules", "resolve", "--remote", "acme/app"]);
    assert_eq!((here["machine"].as_str(), here["setup"].clone()), (Some("local"), json!(["here"])), "{here}");
    assert_eq!(machines.remote.json(&["rules", "resolve", "--remote", "acme/app"])["setup"], json!(["box"]), "the remote reads the same on its own daemon");

    let nowhere = machines.local.run(&["rules", "resolve", "--machine", "nowhere", "--remote", "acme/app"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
}

#[test]
fn two_machines_machine_which() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    // git, because every OS that runs these tests has it; sh is not on Windows.
    let here = machines.local.json(&["machine", "which", "git"]);
    assert!(here["machine"] == "local" && here["found"].as_str().is_some_and(|f| is_git(f)), "{here}");
    let missing = machines.local.json(&["machine", "which", "ktrlr-no-such-program"]);
    assert!(missing["found"].is_null(), "{missing}");
    let there = machines.local.json(&["machine", "which", "git", "--machine", REMOTE]);
    assert!(there["machine"] == REMOTE && there["found"].as_str().is_some(), "the hub names the machine that answered: {there}");

    let nowhere = machines.local.run(&["machine", "which", "git", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["machine", "which", "two words"]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_machine_surface() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    let listed = machines.local.json(&["machine", "list"]);
    let linked = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).cloned().unwrap();

    let here = machines.local.json(&["machine", "surface"]);
    assert!(here["machine"] == "local" && here["ops"]["session.open"].as_array().is_some_and(|f| f.contains(&json!("resume"))), "{here}");
    let there = machines.local.json(&["machine", "surface", REMOTE]);
    assert_eq!((&there["machine"], &there["hash"]), (&json!(REMOTE), &linked["surface"]), "the hash machine.list gives: {there}");
    assert_eq!(there["ops"], here["ops"], "one build on both");

    let nowhere = machines.local.run(&["machine", "surface", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
}

#[test]
fn two_machines_daemon_paths() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let data_folder = |answer: &Value| -> String {
        let data = answer["groups"].as_array().unwrap().iter().find(|g| g["id"] == "data").unwrap();
        data["rows"][0]["path"].as_str().unwrap().to_owned()
    };
    let here = machines.local.json(&["daemon", "paths"]);
    let there = machines.local.json(&["daemon", "paths", "--machine", REMOTE]);
    assert_eq!(here["machine"], "local", "{here}");
    assert_eq!(there["machine"], REMOTE, "the hub names the machine that answered: {there}");
    assert_ne!(data_folder(&here), data_folder(&there), "each machine answers with its own data folder");
    let own = machines.remote.json(&["daemon", "paths"]);
    assert_eq!(data_folder(&there), data_folder(&own), "the remote's answer is the one its own daemon gives");

    let nowhere = machines.local.run(&["daemon", "paths", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
}

#[test]
fn two_machines_debug_stats() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let daemon_pid = |answer: &Value| -> Option<u64> { answer["processes"].as_array()?.iter().find(|p| p["role"] == "daemon")?["pid"].as_u64() };
    let here = machines.local.json(&["debug", "stats"]);
    let there = machines.local.json(&["debug", "stats", "--machine", REMOTE]);
    assert_eq!(here["machine"], "local", "{here}");
    assert_eq!(there["machine"], REMOTE, "the hub names the machine that answered: {there}");
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        let (here_pid, there_pid) = (daemon_pid(&here), daemon_pid(&there));
        assert!(here_pid.is_some() && there_pid.is_some(), "each daemon samples itself from its start: {here} {there}");
        assert_ne!(here_pid, there_pid, "each machine answers with its own daemon");
        assert_eq!(there_pid, daemon_pid(&machines.remote.json(&["debug", "stats"])), "the remote's answer is the one its own daemon gives");
    }

    let nowhere = machines.local.run(&["debug", "stats", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let too_long = machines.local.run(&["debug", "stats", "--minutes", "61"]);
    assert_eq!(too_long.status.code(), Some(2), "{}", String::from_utf8_lossy(&too_long.stderr));
}

#[test]
fn two_machines_debug_profile() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let remote_pid = machines.remote.json(&["debug", "stats"])["processes"].as_array().unwrap().iter().find(|p| p["role"] == "daemon").and_then(|p| p["pid"].as_u64());
    let there = machines.local.run(&["debug", "profile", "--machine", REMOTE, "--seconds", "1"]);
    if cfg!(target_os = "macos") {
        assert!(there.status.success(), "{}", String::from_utf8_lossy(&there.stderr));
        let there: Value = serde_json::from_slice(&there.stdout).unwrap();
        assert_eq!(there["machine"], REMOTE, "the hub names the machine that answered: {there}");
        assert_eq!(there["pid"].as_u64(), remote_pid, "the capture is of the remote's own daemon");
        assert!(there["cpu"]["samples"].as_u64().is_some_and(|n| n > 0), "{there}");
        let file = there["file"].as_str().unwrap();
        let report = machines.local.json(&["file", "read", file, "--machine", REMOTE]);
        assert!(report.to_string().contains("Call graph"), "the full capture is on the remote, read through it: {report}");
    } else {
        assert_eq!(there.status.code(), Some(5), "macOS only for now: {}", String::from_utf8_lossy(&there.stderr));
    }

    let nowhere = machines.local.run(&["debug", "profile", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let too_long = machines.local.run(&["debug", "profile", "--seconds", "61"]);
    assert_eq!(too_long.status.code(), Some(2), "{}", String::from_utf8_lossy(&too_long.stderr));
}

fn is_git(found: &str) -> bool {
    std::path::Path::new(found).file_stem().is_some_and(|stem| stem == "git")
}

fn driver_pair() -> Machines {
    let machines = Machines::new();
    for (scratch, command) in [(&machines.local, "not-installed-here"), (&machines.remote, "git")] {
        std::fs::create_dir_all(scratch.path("config/agents")).unwrap();
        scratch.write_file("config/agents/example.yaml", &format!("version: 1\nname: example\ncommand: {command}\nvariants: {{ tag: {{ flags: ['--version'] }} }}\n"));
    }
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    machines
}

#[test]
fn two_machines_agent_check() {
    let machines = driver_pair();
    let here = machines.local.json(&["agent", "check", "example"]);
    assert_eq!(here["drivers"][0]["command"], "not-installed-here", "{here}");
    assert!(here["drivers"][0]["found"].is_null(), "{here}");
    let there = machines.local.json(&["agent", "check", "example:tag", "--machine", REMOTE]);
    assert_eq!(there["machine"], REMOTE, "{there}");
    assert_eq!(there["drivers"][0]["variants"], json!(["tag"]), "{there}");
    assert!(there["drivers"][0]["found"].as_str().is_some_and(is_git), "{there}");
}

#[test]
fn two_machines_agent_render() {
    let machines = driver_pair();
    let here = machines.local.json(&["agent", "render", "--agent", "example:tag"]);
    assert_eq!(here["argv"], json!(["not-installed-here", "--version"]), "{here}");
    let there = machines.local.json(&["agent", "render", "--agent", "example:tag", "--machine", REMOTE]);
    assert_eq!(there["machine"], REMOTE, "{there}");
    assert_eq!(there["argv"], json!(["git", "--version"]), "{there}");
}

#[test]
fn two_machines_agent_detect() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let here = machines.local.json(&["agent", "detect", "git", "ktrlr-no-such-agent"]);
    assert_eq!(here["machine"], "local", "{here}");
    assert!(here["agents"][0]["command"] == "git" && here["agents"][0]["found"].as_str().is_some_and(|f| is_git(f)), "{here}");
    assert!(here["agents"][1]["found"].is_null(), "{here}");
    let there = machines.local.json(&["agent", "detect", "git", "--machine", REMOTE]);
    assert!(there["machine"] == REMOTE && there["agents"][0]["found"].as_str().is_some(), "the hub names the machine that answered: {there}");

    let claude = machines.local.json(&["agent", "detect", "claude", "pi"]);
    assert_eq!(claude["agents"][0]["levels"][2], json!({"level": "full", "flags": ["--dangerously-skip-permissions"]}), "{claude}");
    assert!(claude["agents"][0]["profile"].is_null() && claude["agents"][1]["levels"] == json!([]), "{claude}");
    machines.local.json(&["agent", "set", "claude", "--level", "auto", "--default", "--machine", REMOTE]);
    let after = machines.local.json(&["agent", "detect", "claude", "--machine", REMOTE]);
    assert_eq!(after["agents"][0]["profile"], json!({"name": "claude", "command": "claude", "flags": ["--permission-mode", "acceptEdits"], "level": "auto", "default": true}), "{after}");
    let wired = machines.local.json(&["agent", "detect", "claude", "codex", "pi", "--machine", REMOTE]);
    assert_eq!(wired["agents"][1]["wiring"], json!({"mcp": true, "skills": false, "current": {"mcp": false, "skills": false}}), "{wired}");
    assert_eq!(wired["agents"][2]["wiring"]["mcp"], false, "{wired}");
    machines.local.json(&["agent", "wire", "codex", "--mcp", "true", "--machine", REMOTE]);
    let wired = machines.local.json(&["agent", "detect", "codex", "--machine", REMOTE]);
    assert_eq!(wired["agents"][0]["wiring"]["current"], json!({"mcp": true, "skills": false}), "{wired}");
    let local_wired = machines.local.json(&["agent", "detect", "codex"]);
    assert_eq!(local_wired["agents"][0]["wiring"]["current"]["mcp"], false, "wiring is per machine: {local_wired}");
    let local_after = machines.local.json(&["agent", "detect", "claude"]);
    assert!(local_after["agents"][0]["profile"].is_null(), "the profile is on that machine only: {local_after}");

    let nowhere = machines.local.run(&["agent", "detect", "git", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["agent", "detect", "two words"]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_agent_set() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let set = machines.local.json(&["agent", "set", "claude", "--level", "full", "--default", "--machine", REMOTE]);
    assert!(set["machine"] == REMOTE && set["default"] == "claude", "{set}");
    assert_eq!(set["profile"]["flags"], json!(["--dangerously-skip-permissions"]), "{set}");
    let there = machines.remote.json(&["rules", "resolve", "--remote", "acme/app"]);
    assert_eq!(there["agent"]["command"], "claude --dangerously-skip-permissions", "the remote's own daemon.json has it: {there}");
    let here = machines.local.json(&["rules", "resolve", "--remote", "acme/app"]);
    assert_eq!(here["agent"]["command"], "claude", "this machine's daemon.json is untouched: {here}");

    let nowhere = machines.local.run(&["agent", "set", "claude", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["agent", "set", "pi", "--level", "full"]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_agent_wire() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let wired = machines.local.json(&["agent", "wire", "claude", "--mcp", "true", "--skills", "true", "--machine", REMOTE]);
    assert!(wired["machine"] == REMOTE && wired["mcp"] == true && wired["skills"] == true, "{wired}");
    let again = machines.remote.json(&["agent", "wire", "claude", "--skills", "false"]);
    assert!(again["mcp"] == true && again["skills"] == false, "the remote's own daemon.json kept mcp: {again}");
    let here = machines.local.json(&["agent", "wire", "codex", "--mcp", "true"]);
    assert!(here["machine"] == "local" && here["skills"] == false, "{here}");

    let nowhere = machines.local.run(&["agent", "wire", "claude", "--mcp", "true", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["agent", "wire", "codex", "--skills", "true"]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_agent_view() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let on = machines.local.json(&["agent", "view", "gemini", "conversation", "--machine", REMOTE]);
    assert!(on["machine"] == REMOTE && on["view"] == "conversation", "{on}");
    let there = machines.remote.json(&["agent", "detect", "gemini"]);
    assert_eq!(there["agents"][0]["view"]["current"], "conversation", "the remote's own daemon.json has it: {there}");
    let here = machines.local.json(&["agent", "detect", "gemini"]);
    assert_eq!(here["agents"][0]["view"]["current"], "terminal", "the local machine keeps its own: {here}");

    let nowhere = machines.local.run(&["agent", "view", "gemini", "conversation", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["agent", "view", "aider", "conversation", "--machine", REMOTE]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_repo_folder_suggest() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("app/.git")).unwrap();
    let path = root.path().to_str().unwrap();
    let there = machines.local.json(&["repo", "folder", "suggest", path, "--machine", REMOTE]);
    assert_eq!(there["machine"], REMOTE, "{there}");
    let given = there["folders"].as_array().unwrap().iter().find(|f| f["path"] == path).unwrap();
    assert!(given["repos"] == 1 && given["names"] == json!(["app"]) && given["configured"] == false, "{there}");

    let nowhere = machines.local.run(&["repo", "folder", "suggest", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["repo", "folder", "suggest", " "]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_repo_folder_set() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("app/.git")).unwrap();
    let path = root.path().to_str().unwrap();
    let set = machines.local.json(&["repo", "folder", "set", path, "--machine", REMOTE]);
    assert!(set["machine"] == REMOTE && set["folders"][0]["repos"] == 1, "{set}");
    let there = machines.remote.json(&["repo", "folder", "suggest"]);
    assert!(there["folders"][0]["path"] == path && there["folders"][0]["configured"] == true, "the remote's own daemon.json has it: {there}");
    let here = machines.local.json(&["repo", "folder", "suggest"]);
    assert!(here["folders"].as_array().unwrap().iter().all(|f| f["configured"] == false), "this machine's daemon.json is untouched: {here}");

    let nowhere = machines.local.run(&["repo", "folder", "set", path, "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["repo", "folder", "set", "/no/such/ktrlr/folder"]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_repo_checkout_show() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    machines.remote.json(&["repo", "checkout", "set", "git@github.com:acme/app.git", "--clone", "worktree", "--copy-on-write-worktree", "true"]);

    let there = machines.local.json(&["repo", "checkout", "show", "acme/app", "--machine", REMOTE]);
    assert!(there["machine"] == REMOTE && there["applied_clone"] == "worktree" && there["applied_copy_on_write"] == json!({"full": false, "worktree": true}), "{there}");
    let here = machines.local.json(&["repo", "checkout", "show", "acme/app"]);
    assert!(here["remote"].is_null() && here["applied_clone"] == "full", "this machine's daemon.json has no entry: {here}");

    let nowhere = machines.local.run(&["repo", "checkout", "show", "acme/app", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["repo", "checkout", "show", " "]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_repo_checkout_set() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let remote = "git@github.com:acme/app.git";
    let set = machines.local.json(&["repo", "checkout", "set", remote, "--copy-on-write-full", "true", "--machine", REMOTE]);
    assert!(set["machine"] == REMOTE && set["applied_copy_on_write"]["full"] == true && set["copy_on_write"] == json!({"full": true}), "{set}");
    let again = machines.local.json(&["repo", "checkout", "set", "acme/app", "--clone", "worktree", "--machine", REMOTE]);
    assert!(again["applied_clone"] == "worktree" && again["copy_on_write"] == json!({"full": true}), "an unset field keeps its value: {again}");
    let there = machines.remote.json(&["repo", "checkout", "show", remote]);
    assert_eq!(there["remote"], remote, "the remote's own daemon.json has the entry: {there}");
    let here = machines.local.json(&["repo", "checkout", "show", remote]);
    assert!(here["remote"].is_null(), "this machine's daemon.json is untouched: {here}");

    let nowhere = machines.local.run(&["repo", "checkout", "set", remote, "--clone", "full", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let nothing = machines.local.run(&["repo", "checkout", "set", remote]);
    assert_eq!(nothing.status.code(), Some(2), "nothing to set: {}", String::from_utf8_lossy(&nothing.stderr));
    let unknown = machines.local.run(&["repo", "checkout", "set", "acme/unknown", "--clone", "full"]);
    assert_eq!(unknown.status.code(), Some(2), "owner/repo with no known remote: {}", String::from_utf8_lossy(&unknown.stderr));
}

#[test]
fn two_machines_setup_check() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("app/.git")).unwrap();
    machines.remote.json(&["repo", "folder", "set", root.path().to_str().unwrap()]);
    let state = |out: &Value, key: &str| out["checks"].as_array().unwrap().iter().find(|c| c["key"] == key).map(|c| c["state"].clone()).unwrap_or_else(|| panic!("no {key} check: {out}"));

    let here = machines.local.json(&["setup", "check"]);
    assert!(here["machine"] == "local" && state(&here, "daemon") == "ok" && state(&here, "config") == "ok", "{here}");
    assert_eq!(state(&here, "repos"), "warn", "this machine has no repo folders: {here}");
    let there = machines.local.json(&["setup", "check", "--machine", REMOTE]);
    assert_eq!(there["machine"], REMOTE, "the hub names the machine that answered: {there}");
    assert_eq!(state(&there, "repos"), "ok", "the remote checked its own daemon.json: {there}");

    let nowhere = machines.local.run(&["setup", "check", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["setup", "check", "--machine", " "]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn doctor_checks_this_machine_and_every_linked_one() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"workspaces": ["/no/such/ktrlr"], "machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let text = machines.local.run(&["doctor"]);
    assert_eq!(text.status.code(), Some(1), "a missing repo folder is a fail: {}", String::from_utf8_lossy(&text.stderr));
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.starts_with("local\n") && stdout.contains(&format!("\n{REMOTE}\n")), "{stdout}");
    assert!(stdout.lines().any(|l| l.trim_start().starts_with("fail") && l.contains("Repo folders") && l.contains("/no/such/ktrlr")), "{stdout}");

    let json_out = machines.local.run(&["doctor", "--json"]);
    let reports: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    let names: Vec<&str> = reports["machines"].as_array().unwrap().iter().map(|r| r["machine"].as_str().unwrap()).collect();
    assert_eq!(names, ["local", REMOTE], "{reports}");

    let one = machines.local.run(&["doctor", "--json", "--machine", REMOTE]);
    let one: Value = serde_json::from_slice(&one.stdout).unwrap();
    assert_eq!(one["machines"].as_array().unwrap().len(), 1, "{one}");
    assert_eq!(one["machines"][0]["machine"], REMOTE, "{one}");
}

#[test]
fn two_machines_repo_info() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_str().unwrap();
    let here = machines.local.json(&["repo", "info", path]);
    assert!(here["machine"] == "local" && here["path"] == path && here["status"] != "repo", "{here}");
    let there = machines.local.json(&["repo", "info", path, "--machine", REMOTE]);
    assert!(there["machine"] == REMOTE && there["path"] == path && there["status"] != "repo", "the hub names the machine that answered: {there}");

    let nowhere = machines.local.run(&["repo", "info", path, "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["repo", "info", " "]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

/// A git repository with one untracked file, in a folder both machines can read.
fn scratch_repo() -> (tempfile::TempDir, String) {
    let folder = common::folder("ktrl-repo-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.com"], &["config", "commit.gpgsign", "false"]] {
        test_support::git(std::path::Path::new(&path), args);
    }
    std::fs::write(folder.path().join("new.txt"), "a\nb\n").unwrap();
    (folder, path)
}

#[test]
fn two_machines_repo_status() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    let (_folder, path) = scratch_repo();

    let here = machines.local.json(&["repo", "status", &path, "--counts"]);
    // git writes the root with `/` on Windows too; Path compares by component.
    let same_path = |reported: &Value| reported.as_str().is_some_and(|r| std::path::Path::new(r) == std::path::Path::new(&path));
    assert!(here["machine"] == "local" && here["state"] == "repo" && same_path(&here["root"]), "{here}");
    assert_eq!((here["entries"][0]["path"].as_str(), here["entries"][0]["xy"].as_str(), here["entries"][0]["add"].as_u64()), (Some("new.txt"), Some("??"), Some(0)), "{here}");
    let there = machines.local.json(&["repo", "status", &path, "--machine", REMOTE]);
    assert!(there["machine"] == REMOTE && there["state"] == "repo" && there["entries"][0]["add"].is_null(), "the hub names the machine that answered: {there}");

    let nowhere = machines.local.run(&["repo", "status", &path, "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let refused = machines.local.run(&["repo", "status", " "]);
    assert_eq!(refused.status.code(), Some(2), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn two_machines_repo_diff() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    let (_folder, path) = scratch_repo();

    let here = machines.local.json(&["repo", "diff", &path, "new.txt", "--whole"]);
    assert!(here["machine"] == "local" && here["kind"] == "text" && here["added"] == 2 && here["lines"][1] == "+a", "{here}");
    let there = machines.local.json(&["repo", "diff", &path, "new.txt", "--whole", "--machine", REMOTE]);
    assert!(there["machine"] == REMOTE && there["kind"] == "text", "the hub names the machine that answered: {there}");

    let nowhere = machines.local.run(&["repo", "diff", &path, "new.txt", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", String::from_utf8_lossy(&nowhere.stderr));
    let outside = machines.local.run(&["repo", "diff", &path, "../x", "--whole"]);
    assert_eq!(outside.status.code(), Some(2), "{}", String::from_utf8_lossy(&outside.stderr));
}

#[test]
fn two_machines_repo_commit() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    let (_folder, path) = scratch_repo();

    let there = machines.local.json(&["repo", "commit", &path, "--message", "first", "--machine", REMOTE]);
    assert!(there["machine"] == REMOTE && there["path"] == path.as_str(), "the hub names the machine that answered: {there}");
    let status = machines.local.json(&["repo", "status", &path]);
    assert!(status["has_head"] == true && status["entries"].as_array().unwrap().is_empty(), "{status}");
    let again = machines.local.run(&["repo", "commit", &path, "--message", "again"]);
    assert_eq!(again.status.code(), Some(4), "nothing to commit is a conflict: {}", String::from_utf8_lossy(&again.stderr));
    assert!(String::from_utf8_lossy(&again.stderr).contains("nothing to commit"), "{}", String::from_utf8_lossy(&again.stderr));
    let blank = machines.local.run(&["repo", "commit", &path, "--message", " "]);
    assert_eq!(blank.status.code(), Some(2), "{}", String::from_utf8_lossy(&blank.stderr));
}

#[test]
fn a_commit_to_an_offline_machine_fails_at_once_and_changes_nothing() {
    let machines = Machines::new();
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    let (_folder, path) = scratch_repo();
    assert_eq!(machines.remote.json(&["daemon", "stop"])["stopped"], true);
    machines.local.wait_for_link(REMOTE, "offline");

    let started = Instant::now();
    let output = machines.local.run(&["repo", "commit", &path, "--message", "nope", "--machine", REMOTE]);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(output.status.code(), Some(5), "unavailable: {}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stderr).contains("box is offline; nothing changed"), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!std::path::Path::new(&path).join(".git/refs/heads/main").exists(), "nothing was committed");
}

#[test]
fn two_machines_repo_list() {
    let machines = Machines::new();
    let folder = common::folder("ktrl-folder-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
    let repos = json!([{"remote": "https://example.com/acme/same.git", "path": path}]);
    machines.remote.write_daemon_json(&json!({"repos": repos}));
    machines.local.list_machine_in_core(REMOTE);
    machines.local.write_daemon_json(&json!({"repos": repos, "machines": {REMOTE: {"argv": machines.remote.stdio_argv()}}}));
    machines.local.wait_for_link(REMOTE, "connected");

    let listed = machines.local.json(&["repo", "list"]);
    let rows: Vec<(&str, &str, &str)> = listed["repos"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["name"].as_str().unwrap(), r["path"].as_str().unwrap())).collect();
    assert_eq!(rows, [("local", "acme/same", path.as_str()), (REMOTE, "acme/same", path.as_str())], "{listed}");
    let states: Vec<(&str, &str)> = listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(states, [("local", "connected"), (REMOTE, "connected")], "{listed}");

    let there = machines.remote.json(&["repo", "list"]);
    assert_eq!((there["repos"].as_array().unwrap().len(), there["repos"][0]["machine"].as_str()), (1, Some("local")), "the remote names itself local: {there}");
    let only_box = machines.local.json(&["repo", "list", "--machine", REMOTE]);
    assert_eq!(only_box["repos"].as_array().unwrap().len(), 1, "{only_box}");
    assert_eq!(only_box["repos"][0]["machine"], REMOTE);
    let only_here = machines.local.json(&["repo", "list", "--machine", "local"]);
    assert_eq!(only_here["repos"][0]["machine"], "local", "{only_here}");
    assert_eq!(only_here["machines"].as_array().unwrap().len(), 1);
}

#[test]
fn a_remote_session_whose_create_failed_opens_its_run_by_the_qualified_run_id() {
    let machines = Machines::new();
    machines.link(json!({}));
    let created = machines.local.json(&["session", "create", "Doomed", "--remote", "file:///nonexistent-for-ktrl-test/x.git", "--no-agent", "--machine", REMOTE]);
    let run_id = created["run_id"].as_str().unwrap().to_owned();
    assert!(run_id.starts_with("box/r-"), "{created}");
    let bare = run_id.strip_prefix("box/").unwrap();
    wait_for_run(&machines.remote, bare, "failed");

    let shown = machines.local.json(&["run", "show", &run_id]);
    assert_eq!((shown["run"]["id"].as_str(), shown["run"]["status"].as_str(), shown["run"]["kind"].as_str()), (Some(run_id.as_str()), Some("failed"), Some("session.create")), "{shown}");
    let session = created["id"].as_str().unwrap();
    assert_eq!(shown["run"]["links"]["session_id"], session, "the link names the same machine: {shown}");
    let logs = machines.local.json(&["run", "logs", &run_id]);
    assert!(!logs["lines"].as_array().unwrap().is_empty(), "{logs}");
    let listed = machines.local.json(&["run", "list", "--session", session]);
    assert_eq!(listed["runs"].as_array().unwrap().len(), 1, "{listed}");
}

// `run exec` runs sh; Windows process control for runs is t-f46si8hg.
#[cfg(unix)]
#[test]
fn following_the_logs_of_a_remote_run_streams_its_live_lines() {
    let machines = Machines::new();
    machines.link(json!({}));
    let started = machines.local.json(&["run", "exec", "--machine", REMOTE, "sh", "-c", "echo first; sleep 1; echo second"]);
    let id = started["run"]["id"].as_str().unwrap();

    let output = machines.local.run(&["run", "logs", id, "--follow"]);
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let lines: Vec<Value> = String::from_utf8(output.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let texts: Vec<&str> = lines.iter().map(|l| l["text"].as_str().unwrap()).collect();
    assert_eq!(&texts[..2], ["first", "second"], "{texts:?}");
    assert!(lines.iter().all(|l| l["run_id"] == id), "{lines:?}");
}

#[test]
fn an_offline_run_list_is_stale_within_the_deadline() {
    let f = RunFixture::new(runs::Status::Failed, runs::Status::Succeeded);
    let live = f.machines.local.json(&["run", "list"]);
    assert_eq!(live["runs"].as_array().unwrap().len(), 2, "{live}");

    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");

    let started = Instant::now();
    let listed = f.machines.local.json(&["run", "list"]);
    assert!(started.elapsed() < Duration::from_secs(3), "an offline machine must not hold the list: {:?}", started.elapsed());
    let ids: Vec<(&str, &str)> = listed["runs"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r["machine"].as_str().unwrap())).collect();
    assert_eq!(ids, [("box/r-same0001", REMOTE), ("local/r-same0001", "local")], "{listed}");
    let status = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert_eq!((status["state"].as_str(), status["stale"].as_bool()), (Some("offline"), Some(true)), "{status}");
    assert!(status["as_of"].is_string() && status["error"].is_string(), "{status}");

    let started = Instant::now();
    let write = f.machines.local.run(&["run", "retry", &RunFixture::qualified()]);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(write.status.code(), Some(5), "{}", String::from_utf8_lossy(&write.stderr));
    assert!(String::from_utf8_lossy(&write.stderr).contains("box is offline; nothing changed"), "{}", String::from_utf8_lossy(&write.stderr));
    let read = f.machines.local.run(&["run", "show", &RunFixture::qualified()]);
    assert_eq!(read.status.code(), Some(5), "a read of an offline machine is unavailable too");
}

// ---- events -------------------------------------------------------------------

fn subscribe(scratch: &Scratch) -> (Relay, Value) {
    subscribe_to(scratch, &["sessions"])
}

fn subscribe_to(scratch: &Scratch, topics: &[&str]) -> (Relay, Value) {
    let mut relay = Relay::spawn(&scratch.stdio_argv());
    relay.call("hello", json!({"generation": 1}));
    let reply = relay.call("events.subscribe", json!({"topics": topics}));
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
    assert_eq!(
        (event["params"]["data"]["id"].as_str(), event["params"]["data"]["machine"].as_str(), event["params"]["data"]["name"].as_str()),
        (Some("box/s-same0001"), Some(REMOTE), Some("Pinged")),
        "{event}"
    );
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

#[test]
fn a_reconnect_sends_one_snapshot_that_holds_what_changed_while_unlinked_and_no_duplicate_events() {
    let machines = Machines::new();
    let folder = common::folder("ktrl-folder-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
    machines.remote.seed_session(SAME_ID, SAME_NAME, &path, State::Active);
    // A long backoff keeps the hub unlinked until `machine connect` asks.
    machines.link(json!({"backoff_ms": [600000]}));
    let (mut events, _) = subscribe(&machines.local);
    let first = events.next_line(Duration::from_secs(10), |line| line["method"] == "snapshot").expect("a snapshot for box");
    assert_eq!(first["params"]["snapshot"]["sessions"][0]["name"], SAME_NAME);

    assert_eq!(machines.remote.json(&["daemon", "stop"])["stopped"], true);
    machines.local.wait_for_link(REMOTE, "offline");
    // The change goes through the remote's own `ktrl`, which starts its daemon again while the hub stays unlinked.
    machines.remote.json(&["session", "update", SAME_ID, "--name", "Changed while unlinked"]);
    assert_eq!(machines.local.link_state(REMOTE), "offline");
    machines.local.json(&["machine", "connect", REMOTE]);

    let snapshot = events.next_line(Duration::from_secs(10), |line| line["method"] == "snapshot").expect("one snapshot after the reconnect");
    assert_eq!((snapshot["params"]["snapshot"]["machine"].as_str(), snapshot["params"]["snapshot"]["sessions"][0]["name"].as_str()), (Some(REMOTE), Some("Changed while unlinked")), "{snapshot}");

    // The next line from box is the next change, so the reconnect sent no second snapshot and replayed no event of the change it already holds.
    machines.remote.json(&["session", "update", SAME_ID, "--name", "After"]);
    let next = events.next_line(Duration::from_secs(10), |line| line["method"] == "snapshot" || is_event_of(REMOTE)(line)).expect("the next change");
    assert_eq!((next["method"].as_str(), next["params"]["data"]["name"].as_str()), (Some("event"), Some("After")), "{next}");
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
    f.machines.local.link_to(REMOTE, &f.machines.local.failing_argv(), json!({"backoff_ms": [600000]}));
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

/// A daemon that answers hello and events.subscribe and nothing else.
fn silent_remote(scratch: &Scratch) -> Vec<String> {
    scratch.fake_daemon("m-silent", "", 1)
}

#[test]
fn a_machine_that_stops_answering_costs_a_list_no_more_than_the_deadline_and_editing_it_applies_live() {
    let local = Scratch::new();
    local.link_to(REMOTE, &silent_remote(&local), json!({"list_ms": 30000, "change_ms": 30000}));
    local.wait_for_link(REMOTE, "connected");
    // A short deadline, written while the link is up. A list before the reload would wait the old 30 s.
    let (mut events, _) = subscribe_to(&local, &["config"]);
    local.link_to(REMOTE, &silent_remote(&local), json!({"list_ms": 300, "change_ms": 400}));
    events.next_line(Duration::from_secs(60), |line| line["method"] == "event" && line["params"]["type"] == "config.changed").expect("the daemon reloads daemon.json");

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
    let folder = common::folder("ktrl-folder-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
    b.seed_session("s-onlyb001", "OnlyB", &path, State::Active);
    c.seed_session("s-onlyc001", "OnlyC", &path, State::Active);
    b.link_to("cee", &c.stdio_argv(), json!({}));
    b.wait_for_link("cee", "connected");
    a.link_to("bee", &b.stdio_argv(), json!({}));
    a.wait_for_link("bee", "connected");

    let from_b = b.json(&["session", "list"]);
    let ids = |list: &Value| -> Vec<String> { list["sessions"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect() };
    assert_eq!(ids(&from_b), ["local/s-onlyb001", "cee/s-onlyc001"], "b is a hub for c");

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

// ---- task ops through the hub -------------------------------------------------
//
// Both machines hold an epic and a task under it with the same ids and title, so
// a lookup on one machine and a read on the other fails loudly.

const SAME_EPIC: &str = "t-epic0001";
const SAME_TASK: &str = "t-same0001";
const TASK_TITLE: &str = "Same task";

struct Tasks {
    machines: Machines,
}

impl Tasks {
    /// The task is in `here` on the local machine and in `there` on the remote's, and the hub is linked.
    fn new(here: Status, there: Status) -> Tasks {
        let machines = Machines::new();
        machines.local.seed_tasks(TASK_TITLE, here);
        machines.remote.seed_tasks(TASK_TITLE, there);
        machines.link(json!({}));
        Tasks { machines }
    }

    fn qualified(id: &str) -> String {
        format!("{REMOTE}/{id}")
    }

    /// The seeded task as the local daemon itself has it.
    fn here(&self) -> Value {
        self.machines.local.json(&["task", "show", &format!("local/{SAME_TASK}")])
    }

    /// The seeded task as the remote's own `ktrl` has it.
    fn there(&self) -> Value {
        self.machines.remote.json(&["task", "show", SAME_TASK])
    }
}

fn titles(listed: &Value) -> Vec<&str> {
    listed["tasks"].as_array().unwrap().iter().map(|row| row["title"].as_str().unwrap()).collect()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn two_machines_task_show() {
    let f = Tasks::new(Status::Open, Status::InProgress);
    let shown = f.machines.local.json(&["task", "show", &Tasks::qualified(SAME_TASK)]);
    let task = &shown["task"];
    assert_eq!(
        (task["id"].as_str(), task["machine"].as_str(), task["status"].as_str(), task["epic_id"].as_str(), task["parent_id"].as_str()),
        (Some("box/t-same0001"), Some(REMOTE), Some("in_progress"), Some("box/t-epic0001"), Some("box/t-epic0001")),
        "{shown}"
    );
    assert_eq!(f.there()["task"]["status"], "in_progress");
    let here = f.here();
    assert_eq!(
        (here["task"]["id"].as_str(), here["task"]["machine"].as_str(), here["task"]["status"].as_str()),
        (Some("local/t-same0001"), Some("local"), Some("open")),
        "the local task is not the remote's"
    );
}

#[test]
fn two_machines_task_update() {
    let f = Tasks::new(Status::Open, Status::Open);
    let updated = f.machines.local.json(&["task", "update", &Tasks::qualified(SAME_TASK), "--title", "Renamed", "--add-tag", "moved", "--status", "in_progress"]);
    assert_eq!((updated["id"].as_str(), updated["title"].as_str(), updated["machine"].as_str()), (Some("box/t-same0001"), Some("Renamed"), Some(REMOTE)), "{updated}");
    let there = f.there()["task"].clone();
    assert_eq!((there["title"].as_str(), there["status"].as_str(), there["tags"].clone()), (Some("Renamed"), Some("in_progress"), json!(["moved"])));
    let here = f.here()["task"].clone();
    assert_eq!((here["title"].as_str(), here["status"].as_str(), here["tags"].clone()), (Some(TASK_TITLE), Some("open"), json!([])), "the local task must not change");
}

#[test]
fn a_task_moves_under_a_parent_of_its_own_machine_only() {
    let f = Tasks::new(Status::Open, Status::Open);
    let parent = f.machines.local.json(&["task", "create", "New parent", "--parent-id", &Tasks::qualified(SAME_EPIC)]);
    let parent_id = parent["id"].as_str().unwrap().to_owned();
    let moved = f.machines.local.json(&["task", "update", &Tasks::qualified(SAME_TASK), "--parent-id", &parent_id]);
    assert_eq!((moved["id"].as_str(), moved["parent_id"].as_str(), moved["depth"].as_u64()), (Some("box/t-same0001"), Some(parent_id.as_str()), Some(2)), "{moved}");
    assert_eq!(f.there()["task"]["parent_id"], parent_id.replacen("box/", "local/", 1));
    assert_eq!(f.here()["task"]["parent_id"], format!("local/{SAME_EPIC}"), "the local task must not move");

    let across = f.machines.local.run(&["task", "update", &Tasks::qualified(SAME_TASK), "--parent-id", &format!("local/{SAME_EPIC}")]);
    assert_eq!(across.status.code(), Some(2), "{}", stderr(&across));
    assert_eq!(f.there()["task"]["parent_id"], parent_id.replacen("box/", "local/", 1), "a refused move changes nothing");
}

#[test]
fn two_machines_task_delete() {
    let f = Tasks::new(Status::Open, Status::Open);
    let deleted = f.machines.local.json(&["task", "delete", &Tasks::qualified(SAME_TASK)]);
    assert_eq!(deleted["id"], "box/t-same0001", "{deleted}");
    let gone = f.machines.remote.run(&["task", "show", SAME_TASK]);
    assert_eq!(gone.status.code(), Some(3), "the remote must have forgotten it");
    assert_eq!(f.here()["task"]["title"], TASK_TITLE, "the local task must stay");
}

#[test]
fn two_machines_task_archive() {
    let f = Tasks::new(Status::Done, Status::Done);
    let archived = f.machines.local.json(&["task", "archive", &Tasks::qualified(SAME_TASK)]);
    assert_eq!(archived["id"], "box/t-same0001", "{archived}");
    assert!(f.there()["task"]["archived_at"].is_string(), "the remote archives its own task");
    assert!(f.here()["task"]["archived_at"].is_null(), "the local task must not change");
}

#[test]
fn two_machines_task_restore() {
    let f = Tasks::new(Status::Done, Status::Done);
    f.machines.local.json(&["task", "archive", "local/t-same0001"]);
    f.machines.remote.json(&["task", "archive", SAME_TASK]);
    let restored = f.machines.local.json(&["task", "restore", &Tasks::qualified(SAME_TASK)]);
    assert_eq!(restored["id"], "box/t-same0001", "{restored}");
    assert!(f.there()["task"]["archived_at"].is_null(), "the remote restores its own task");
    assert!(f.here()["task"]["archived_at"].is_string(), "the local task stays archived");
}

#[test]
fn two_machines_task_comment() {
    let f = Tasks::new(Status::Open, Status::Open);
    let comment = f.machines.local.json(&["task", "comment", &Tasks::qualified(SAME_TASK), "from the hub"]);
    assert_eq!((comment["item_id"].as_str(), comment["message"].as_str()), (Some("box/t-same0001"), Some("from the hub")), "{comment}");
    assert!(comment["id"].as_str().is_some_and(|id| id.starts_with("box/tc-")), "{comment}");
    let there = f.there();
    assert_eq!((there["comments"].as_array().unwrap().len(), there["comments"][0]["item_id"].as_str()), (1, Some("local/t-same0001")), "{there}");
    assert!(f.here()["comments"].as_array().unwrap().is_empty(), "the local task must not change");

    let shown = f.machines.local.json(&["task", "show", &Tasks::qualified(SAME_TASK)]);
    assert_eq!(shown["comments"][0]["item_id"], "box/t-same0001", "{shown}");
}

#[test]
fn two_machines_task_create() {
    let f = Tasks::new(Status::Open, Status::Open);
    let local = &f.machines.local;

    let by_parent = local.json(&["task", "create", "Made on box", "--parent-id", &Tasks::qualified(SAME_EPIC)]);
    assert_eq!((by_parent["machine"].as_str(), by_parent["parent_id"].as_str(), by_parent["epic_id"].as_str()), (Some(REMOTE), Some("box/t-epic0001"), Some("box/t-epic0001")), "{by_parent}");
    assert!(by_parent["id"].as_str().is_some_and(|id| id.starts_with("box/t-")), "{by_parent}");
    let own_id = by_parent["id"].as_str().unwrap().strip_prefix("box/").unwrap();
    assert_eq!(f.machines.remote.json(&["task", "show", own_id])["task"]["parent_id"], "local/t-epic0001");

    let by_machine = local.json(&["task", "create", "Epic on box", "--type", "epic", "--machine", REMOTE]);
    assert_eq!((by_machine["machine"].as_str(), by_machine["type"].as_str()), (Some(REMOTE), Some("epic")), "{by_machine}");

    let here = local.json(&["task", "create", "Made on box", "--parent-id", SAME_EPIC]);
    assert_eq!((here["machine"].as_str(), here["parent_id"].as_str()), (Some("local"), Some("local/t-epic0001")), "{here}");

    let on_remote = f.machines.remote.json(&["task", "list", "--status", "all"]);
    assert_eq!(titles(&on_remote).iter().filter(|title| **title == "Made on box").count(), 1, "{on_remote}");
    assert!(titles(&on_remote).contains(&"Epic on box"), "{on_remote}");
    let on_local = local.json(&["task", "list", "--machine", "local", "--status", "all"]);
    assert_eq!(titles(&on_local).iter().filter(|title| **title == "Made on box").count(), 1, "{on_local}");
    assert!(!titles(&on_local).contains(&"Epic on box"), "{on_local}");
}

#[test]
fn a_create_whose_machine_and_parent_disagree_is_invalid_and_creates_nothing() {
    let f = Tasks::new(Status::Open, Status::Open);
    let local = &f.machines.local;
    for args in [["task", "create", "Nope", "--machine", REMOTE, "--parent-id", SAME_EPIC], ["task", "create", "Nope", "--machine", "local", "--parent-id", "box/t-epic0001"]] {
        let output = local.run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {}", stderr(&output));
    }
    let output = local.run_as("s-caller", &["task", "create", "Nope", "--assign", "--parent-id", "box/t-epic0001"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(!titles(&f.machines.remote.json(&["task", "list", "--status", "all"])).contains(&"Nope"));
    assert!(!titles(&local.json(&["task", "list", "--status", "all"])).contains(&"Nope"));
}

#[test]
fn two_machines_task_list() {
    let f = Tasks::new(Status::Open, Status::Open);
    let local = &f.machines.local;
    let listed = local.json(&["task", "list", "--status", "all"]);
    let rows: Vec<(&str, &str)> = listed["tasks"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r["machine"].as_str().unwrap())).collect();
    for expected in [("local/t-same0001", "local"), ("local/t-epic0001", "local"), ("box/t-same0001", REMOTE), ("box/t-epic0001", REMOTE)] {
        assert!(rows.contains(&expected), "{expected:?} in {listed}");
    }
    assert_eq!(rows.len(), 4, "{listed}");
    let local_rows = rows.iter().take_while(|(_, machine)| *machine == "local").count();
    assert_eq!(local_rows, 2, "the local rows come first: {listed}");
    let machines: Vec<(&str, &str, bool)> =
        listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap(), m["stale"].as_bool().unwrap_or(false))).collect();
    assert_eq!(machines, [("local", "connected", false), (REMOTE, "connected", false)], "{listed}");
    let remote_task = listed["tasks"].as_array().unwrap().iter().find(|r| r["id"] == "box/t-same0001").unwrap();
    assert_eq!((remote_task["epic_id"].as_str(), remote_task["parent_id"].as_str()), (Some("box/t-epic0001"), Some("box/t-epic0001")), "{remote_task}");

    let only_box = local.json(&["task", "list", "--machine", REMOTE, "--status", "all"]);
    assert_eq!((only_box["tasks"].as_array().unwrap().len(), only_box["machines"].as_array().unwrap().len()), (2, 1), "{only_box}");
    let none = local.run(&["task", "list", "--machine", "nowhere"]);
    assert_eq!(none.status.code(), Some(3), "{}", stderr(&none));

    let under_remote_epic = local.json(&["task", "list", "box/t-epic0001"]);
    assert_eq!(under_remote_epic["tasks"].as_array().unwrap().len(), 1, "{under_remote_epic}");
    assert_eq!(under_remote_epic["tasks"][0]["id"], "box/t-same0001");
    assert_eq!(under_remote_epic["machines"].as_array().unwrap().len(), 1, "an epic of one machine narrows the list to it");
    let under_local_epic = local.json(&["task", "list", SAME_EPIC]);
    assert_eq!(under_local_epic["tasks"][0]["id"], "local/t-same0001", "{under_local_epic}");
    assert_eq!(under_local_epic["tasks"].as_array().unwrap().len(), 1, "a bare epic id is the local one: {under_local_epic}");
    let disagree = local.run(&["task", "list", "box/t-epic0001", "--machine", "local"]);
    assert_eq!(disagree.status.code(), Some(2), "{}", stderr(&disagree));
}

#[test]
fn two_machines_task_next() {
    let f = Tasks::new(Status::Open, Status::Open);
    let local = &f.machines.local;
    let next = local.json(&["task", "next", "box/t-epic0001"]);
    assert_eq!((next["id"].as_str(), next["machine"].as_str(), next["status"].as_str()), (Some("box/t-same0001"), Some(REMOTE), Some("open")), "{next}");
    let by_machine = local.json(&["task", "next", "--machine", REMOTE]);
    assert_eq!(by_machine["id"], "box/t-same0001", "{by_machine}");
    let own = local.json(&["task", "next"]);
    assert_eq!((own["id"].as_str(), own["machine"].as_str()), (Some("local/t-same0001"), Some("local")), "{own}");

    let claim = local.run_as("s-caller", &["task", "next", "box/t-epic0001", "--assign"]);
    assert_eq!(claim.status.code(), Some(2), "a caller of this machine cannot claim on another: {}", stderr(&claim));
    let disagree = local.run(&["task", "next", SAME_EPIC, "--machine", REMOTE]);
    assert_eq!(disagree.status.code(), Some(2), "{}", stderr(&disagree));
    let there = f.there()["task"].clone();
    assert_eq!((there["status"].as_str(), there["session_id"].as_str()), (Some("open"), Some("")), "the remote holds no change");
    assert_eq!(f.here()["task"]["status"], "open");
}

#[test]
fn a_link_across_machines_is_invalid_and_changes_nothing_while_a_link_on_one_machine_works() {
    let f = Tasks::new(Status::Open, Status::Open);
    let local = &f.machines.local;
    let other = f.machines.remote.json(&["task", "create", "Other", "--parent-id", SAME_EPIC])["id"].as_str().unwrap().to_owned();

    for args in [
        vec!["task", "update", "box/t-same0001", "--add-blocker", SAME_EPIC],
        vec!["task", "update", "box/t-same0001", "--assign-session", "s-local0001"],
        vec!["task", "update", SAME_TASK, "--add-blocker", "box/t-epic0001"],
    ] {
        let output = local.run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {}", stderr(&output));
        assert!(stderr(&output).contains("links stay on one machine"), "{args:?}: {}", stderr(&output));
    }
    let assign = local.run_as("s-caller", &["task", "update", "box/t-same0001", "--assign"]);
    assert_eq!(assign.status.code(), Some(2), "{}", stderr(&assign));
    let there = f.there()["task"].clone();
    assert_eq!((there["blocker_ids"].clone(), there["session_id"].as_str()), (json!([]), Some("")), "the remote holds no change");
    assert_eq!(f.here()["task"]["blocker_ids"], json!([]));

    let blocked = local.json(&["task", "update", "box/t-same0001", "--add-blocker", &format!("box/{}", other.strip_prefix("local/").unwrap_or(&other))]);
    assert_eq!(blocked["blocker_ids"], json!([format!("box/{}", other.strip_prefix("local/").unwrap_or(&other))]), "{blocked}");
    assert_eq!(f.there()["task"]["blocker_ids"], json!([other]));

    let assigned = local.json(&["task", "update", "box/t-same0001", "--assign-session", "box/s-remote01"]);
    assert_eq!(assigned["session_id"], "box/s-remote01", "{assigned}");
    assert_eq!(f.there()["task"]["session_id"], "local/s-remote01");
}

#[test]
fn a_task_event_on_the_remote_reaches_a_local_subscriber_with_its_machine_and_qualified_ids() {
    let f = Tasks::new(Status::Open, Status::Open);
    let (mut events, _) = subscribe_to(&f.machines.local, &["tasks"]);

    let snapshot = events.next_line(Duration::from_secs(10), |line| line["method"] == "snapshot").expect("a snapshot for box");
    assert_eq!(snapshot["params"]["snapshot"]["machine"], REMOTE, "{snapshot}");
    let ids: Vec<&str> = snapshot["params"]["snapshot"]["tasks"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"box/t-same0001") && ids.contains(&"box/t-epic0001"), "{snapshot}");
    let remote_seq = snapshot["params"]["seq"].as_u64().unwrap();

    f.machines.remote.json(&["task", "update", SAME_TASK, "--title", "Pinged"]);
    let event = events.next_line(Duration::from_secs(10), is_event_of(REMOTE)).expect("an event from box");
    let data = &event["params"]["data"];
    assert_eq!(event["params"]["type"], "task.updated", "{event}");
    assert_eq!(
        (data["id"].as_str(), data["machine"].as_str(), data["title"].as_str(), data["epic_id"].as_str()),
        (Some("box/t-same0001"), Some(REMOTE), Some("Pinged"), Some("box/t-epic0001")),
        "{event}"
    );
    assert!(event["params"]["seq"].as_u64().unwrap() > remote_seq, "the seq is the remote's own counter: {event}");

    f.machines.remote.json(&["task", "comment", SAME_TASK, "noted"]);
    let comment = events.next_line(Duration::from_secs(10), |line| line["method"] == "event" && line["params"]["type"] == "task.comment.created").expect("a comment event from box");
    assert_eq!((comment["params"]["machine"].as_str(), comment["params"]["data"]["item_id"].as_str()), (Some(REMOTE), Some("box/t-same0001")), "{comment}");

    f.machines.remote.json(&["task", "delete", SAME_TASK]);
    let deleted = events.next_line(Duration::from_secs(10), |line| line["method"] == "event" && line["params"]["type"] == "task.deleted").expect("a delete event from box");
    assert_eq!((deleted["params"]["machine"].as_str(), deleted["params"]["data"]["id"].as_str()), (Some(REMOTE), Some("box/t-same0001")), "{deleted}");
}

#[test]
fn an_offline_machine_lists_its_tasks_from_the_cache_marked_stale() {
    let f = Tasks::new(Status::Open, Status::Open);
    let (mut events, _) = subscribe_to(&f.machines.local, &["tasks"]);
    f.machines.remote.json(&["task", "update", SAME_TASK, "--title", "Pinged"]);
    events.next_line(Duration::from_secs(10), is_event_of(REMOTE)).expect("the event that moves the cache");

    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");

    let started = Instant::now();
    let listed = f.machines.local.json(&["task", "list"]);
    assert!(started.elapsed() < Duration::from_secs(3), "an offline machine must not hold the list: {:?}", started.elapsed());
    let there: Vec<&Value> = listed["tasks"].as_array().unwrap().iter().filter(|r| r["machine"] == REMOTE).collect();
    let task = there.iter().find(|r| r["id"] == "box/t-same0001").unwrap_or_else(|| panic!("{listed}"));
    assert_eq!((there.len(), task["title"].as_str(), task["epic_id"].as_str()), (2, Some("Pinged"), Some("box/t-epic0001")), "{listed}");
    let status = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert_eq!((status["state"].as_str(), status["stale"].as_bool()), (Some("offline"), Some(true)), "{status}");
    assert!(status["as_of"].is_string() && status["error"].is_string(), "{status}");
    assert_eq!(listed["tasks"][0]["machine"], "local", "the local rows are live");

    let done = f.machines.local.json(&["task", "list", "--status", "done"]);
    assert!(done["tasks"].as_array().unwrap().is_empty(), "the filters apply to cached rows: {done}");
    let under_epic = f.machines.local.json(&["task", "list", "box/t-epic0001"]);
    assert_eq!(under_epic["tasks"].as_array().unwrap().len(), 1, "{under_epic}");
}

#[test]
fn a_task_write_to_an_offline_machine_fails_at_once_and_changes_nothing() {
    let f = Tasks::new(Status::Open, Status::Open);
    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");

    for args in [vec!["task", "update", "box/t-same0001", "--title", "Nope"], vec!["task", "create", "Nope", "--parent-id", "box/t-epic0001"]] {
        let started = Instant::now();
        let output = f.machines.local.run(&args);
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(output.status.code(), Some(5), "unavailable: {}", stderr(&output));
        assert!(stderr(&output).contains("box is offline; nothing changed"), "{}", stderr(&output));
    }
}

// ---- drive ops through the hub ----------------------------------------------
//
// Each machine has its own Drive root (the default, `drive` in its data home).
// Both hold a `shared` project with the same document and different text; only
// the remote has the repo project and an agent workspace, whose project its daemon
// makes by itself.

fn drive_doc(scratch: &Scratch, rel: &str, text: &str) {
    let path = scratch.path(&format!("data/drive/{rel}"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn drive_machines() -> Machines {
    drive_machines_with(|_| {})
}

/// `drive_machines` with `seed` run on the daemons before they link.
/// Lists the built-in Ktrlr workspace as removed in the machine's `plugins.json`, as a delete of it does.
fn remove_built_in_workspace(scratch: &Scratch) {
    edit_plugins_json(scratch, |file| file["built_in"]["removed"] = json!(["workspace:ktrlr"]));
}

fn edit_plugins_json(scratch: &Scratch, edit: impl FnOnce(&mut Value)) {
    let path = scratch.path("config/plugins.json");
    let mut file: Value = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_else(|| json!({}));
    edit(&mut file);
    std::fs::create_dir_all(scratch.path("config")).unwrap();
    std::fs::write(path, file.to_string()).unwrap();
}

/// Turns the jobs on in the machine's `plugins.json`; a job key is `<kind>:<plugin>:<name>`.
fn switch_jobs_on(scratch: &Scratch, jobs: &[&str]) {
    edit_plugins_json(scratch, |file| {
        for job in jobs {
            let plugin = job.split(':').nth(1).expect("a job key is <kind>:<plugin>:<name>");
            file["plugins"][plugin]["jobs"][*job] = json!(true);
        }
    });
}

fn drive_machines_with(seed: impl FnOnce(&Machines)) -> Machines {
    let machines = Machines::new();
    seed(&machines);
    drive_doc(&machines.local, "shared/notes.md", "# Here\n");
    drive_doc(&machines.remote, "shared/notes.md", "# There\n");
    drive_doc(&machines.remote, "hay-kot/ktrlr/plans/drive.md", "---\ntitle: Drive plan\n---\nOn the box.\n");
    for scratch in [&machines.local, &machines.remote] {
        // Removed here, so the built-in Ktrlr workspace has no project in the lists these tests compare.
        remove_built_in_workspace(scratch);
    }
    let plan = machines.remote.path("config/plugins/personal/personal/workspaces/plan");
    std::fs::create_dir_all(&plan).unwrap();
    std::fs::write(plan.join("agent-workspace.yaml"), "version: 6\nname: Plan\ncommand: claude\n").unwrap();
    machines.link(json!({}));
    machines
}

/// `drive projects` once the daemons have made the projects of their agent workspaces, which they do a moment after they start.
fn drive_projects_with(scratch: &Scratch, args: &[&str], want: usize) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let listed = scratch.json(args);
        if listed["projects"].as_array().unwrap().len() == want || std::time::Instant::now() > deadline {
            return listed;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn two_machines_drive_projects() {
    let machines = drive_machines();
    let local = &machines.local;
    let listed = drive_projects_with(local, &["drive", "projects"], 6);
    let rows: Vec<(&str, &str)> = listed["projects"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap(), p["machine"].as_str().unwrap())).collect();
    assert_eq!(
        rows,
        [
            ("local/drive/shared", "local"),
            ("local/drive/personal", "local"),
            ("box/drive/hay-kot/ktrlr", REMOTE),
            ("box/drive/shared", REMOTE),
            ("box/drive/workspaces/personal--plan", REMOTE),
            ("box/drive/personal", REMOTE)
        ],
        "{listed}"
    );
    let plan = listed["projects"].as_array().unwrap().iter().find(|p| p["id"] == "box/drive/workspaces/personal--plan").unwrap();
    assert_eq!((plan["kind"].as_str(), plan["documents"].as_u64()), (Some("workspace"), Some(0)), "a remote agent workspace has its project with no document: {plan}");
    let states: Vec<(&str, &str)> = listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(states, [("local", "connected"), (REMOTE, "connected")], "{listed}");

    let only_box = local.json(&["drive", "projects", "--machine", REMOTE]);
    assert_eq!(only_box["projects"].as_array().unwrap().len(), 4, "{only_box}");
    let only_here = local.json(&["drive", "projects", "--machine", "local"]);
    assert_eq!(only_here["projects"].as_array().unwrap().len(), 2, "{only_here}");
    assert_eq!(local.run(&["drive", "projects", "--machine", "nowhere"]).status.code(), Some(3));

    let own = machines.remote.json(&["drive", "projects"]);
    assert_eq!(own["projects"][0]["id"], "local/drive/hay-kot/ktrlr", "the remote names itself local: {own}");
}

#[test]
fn two_machines_drive_list() {
    let machines = drive_machines();
    let local = &machines.local;
    let there = local.json(&["drive", "list", "box/drive/hay-kot/ktrlr"]);
    assert_eq!(there["project"], "box/drive/hay-kot/ktrlr", "{there}");
    let paths: Vec<&str> = there["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
    assert!(paths.contains(&"plans/drive.md"), "the remote's own tree: {there}");
    let here = local.json(&["drive", "list", "local/drive/shared"]);
    assert_eq!(here["project"], "local/drive/shared", "{here}");

    let missing = local.run(&["drive", "list", "local/drive/hay-kot/ktrlr"]);
    assert_eq!(missing.status.code(), Some(3), "the repo project is only on the box: {}", stderr(&missing));
    let bare = local.run(&["drive", "list", "hay-kot/ktrlr"]);
    assert_eq!(bare.status.code(), Some(2), "a bare project names no machine: {}", stderr(&bare));
    let unknown = local.run(&["drive", "list", "nowhere/drive/shared"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_drive_read() {
    let machines = drive_machines();
    let local = &machines.local;
    let there = local.json(&["drive", "read", "box/drive/shared", "notes.md"]);
    assert_eq!((there["project"].as_str(), there["body"].as_str()), (Some("box/drive/shared"), Some("# There\n")), "{there}");
    let here = local.json(&["drive", "read", "local/drive/shared", "notes.md"]);
    assert_eq!(here["body"], "# Here\n", "{here}");
    let plan = local.json(&["drive", "read", "box/drive/hay-kot/ktrlr", "plans/drive.md"]);
    assert_eq!(plan["front_matter"]["title"], "Drive plan", "{plan}");

    let gone = local.run(&["drive", "read", "box/drive/shared", "missing.md"]);
    assert_eq!(gone.status.code(), Some(3), "{}", stderr(&gone));
    assert!(!stderr(&gone).contains("local/drive"), "an error never names the remote's own local: {}", stderr(&gone));
}

#[test]
fn two_machines_drive_read_pages_through_a_large_file_on_the_remote() {
    let line = "a line on the box\n";
    let text = line.repeat(3 * 1024 * 1024 / line.len());
    let machines = drive_machines_with(|m| drive_doc(&m.remote, "shared/big.md", &text));
    let local = &machines.local;

    let whole = local.run(&["drive", "read", "box/drive/shared", "big.md"]);
    assert_eq!(whole.status.code(), Some(2), "over 2 MiB is too large to read whole: {}", stderr(&whole));
    assert!(stderr(&whole).contains("offset"), "the error points at a ranged read: {}", stderr(&whole));

    let mut read = String::new();
    let mut offset = 0u64;
    let mut pages = 0;
    loop {
        let page = local.json(&["drive", "read", "box/drive/shared", "big.md", "--offset", &offset.to_string(), "--length", "1048576"]);
        assert_eq!((page["project"].as_str(), page["offset"].as_u64(), page["size"].as_u64()), (Some("box/drive/shared"), Some(offset), Some(text.len() as u64)), "{}", page["offset"]);
        read.push_str(page["body"].as_str().unwrap());
        pages += 1;
        match page["next_offset"].as_u64() {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert!(read == text, "the pages put back together are the remote's file");

    let past = local.json(&["drive", "read", "box/drive/shared", "big.md", "--offset", "99999999"]);
    assert_eq!((past["body"].as_str(), past.get("next_offset")), (Some(""), None), "past the end: {past}");
    let here = local.json(&["drive", "read", "local/drive/shared", "notes.md", "--length", "3"]);
    assert_eq!((here["body"].as_str(), here["next_offset"].as_u64()), (Some("# H"), Some(3)), "a page of this machine's file: {here}");
}

#[test]
fn two_machines_drive_file() {
    use base64::Engine as _;
    let machines = drive_machines();
    let local = &machines.local;
    let there_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0, 1, 2, 0xff];
    let here_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 9, 9];
    for (scratch, bytes) in [(&machines.remote, there_bytes), (local, here_bytes)] {
        let path = scratch.path("data/drive/shared/img/dot.png");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let decode = |reply: &Value| base64::engine::general_purpose::STANDARD.decode(reply["data"].as_str().unwrap()).unwrap();

    let there = local.json(&["drive", "file", "box/drive/shared", "img/dot.png"]);
    assert_eq!((there["project"].as_str(), there["mime"].as_str(), there["size"].as_u64()), (Some("box/drive/shared"), Some("image/png"), Some(there_bytes.len() as u64)), "{there}");
    assert_eq!(decode(&there), there_bytes);
    let here = local.json(&["drive", "file", "local/drive/shared", "img/dot.png"]);
    assert_eq!(here["project"], "local/drive/shared", "{here}");
    assert_eq!(decode(&here), here_bytes);

    let gone = local.run(&["drive", "file", "box/drive/shared", "img/missing.png"]);
    assert_eq!(gone.status.code(), Some(3), "{}", stderr(&gone));
    assert!(!stderr(&gone).contains("local/drive"), "an error never names the remote's own local: {}", stderr(&gone));
    let bare = local.run(&["drive", "file", "shared", "img/dot.png"]);
    assert_eq!(bare.status.code(), Some(2), "a bare project names no machine: {}", stderr(&bare));
}

#[test]
fn two_machines_drive_table() {
    let machines = drive_machines_with(|m| {
        drive_doc(&m.remote, "shared/rows.csv", "where,n\nthere,1\n");
        drive_doc(&m.local, "shared/rows.csv", "where,n\nhere,2\n");
    });
    let local = &machines.local;
    let there = local.json(&["drive", "table", "box/drive/shared", "rows.csv"]);
    assert_eq!((there["project"].as_str(), there["window"][0]["cells"].clone()), (Some("box/drive/shared"), json!(["there", "1"])), "{there}");
    let here = local.json(&["drive", "table", "local/drive/shared", "rows.csv"]);
    assert_eq!((here["project"].as_str(), here["window"][0]["cells"].clone()), (Some("local/drive/shared"), json!(["here", "2"])), "{here}");

    let gone = local.run(&["drive", "table", "box/drive/shared", "missing.csv"]);
    assert_eq!(gone.status.code(), Some(3), "{}", stderr(&gone));
    assert!(!stderr(&gone).contains("local/drive"), "an error never names the remote's own local: {}", stderr(&gone));
}

/// The project's folder on each machine's disk, to check a write landed on one machine only.
fn drive_disks(machines: &Machines) -> (impl Fn(&str) -> std::path::PathBuf + '_, impl Fn(&str) -> std::path::PathBuf + '_) {
    (move |rel: &str| machines.remote.path(&format!("data/drive/hay-kot/ktrlr/{rel}")), move |rel: &str| machines.local.path(&format!("data/drive/hay-kot/ktrlr/{rel}")))
}

#[test]
fn two_machines_drive_mkdir() {
    let machines = drive_machines();
    let local = &machines.local;
    let (remote_disk, local_disk) = drive_disks(&machines);

    let made = local.json(&["drive", "mkdir", "box/drive/hay-kot/ktrlr", "archive/old"]);
    assert_eq!(made, json!({"project": "box/drive/hay-kot/ktrlr", "path": "archive/old", "created": ["archive", "archive/old"]}));
    assert!(remote_disk("archive/old").is_dir() && !local_disk("archive").exists(), "the folder is made on the box only");
    let exists = local.run(&["drive", "mkdir", "box/drive/hay-kot/ktrlr", "archive"]);
    assert_eq!(exists.status.code(), Some(2), "{}", stderr(&exists));
    assert!(stderr(&exists).contains("already exists in hay-kot/ktrlr") && !stderr(&exists).contains("local/drive"), "{}", stderr(&exists));

    let here = local.json(&["drive", "mkdir", "local/drive/shared", "mine"]);
    assert_eq!(here["project"], "local/drive/shared", "{here}");
    assert!(local.path("data/drive/shared/mine").is_dir() && !machines.remote.path("data/drive/shared/mine").exists());
    let bare = local.run(&["drive", "mkdir", "shared", "x"]);
    assert_eq!(bare.status.code(), Some(2), "a bare project names no machine: {}", stderr(&bare));
}

#[test]
fn two_machines_drive_upload() {
    let machines = drive_machines();
    let local = &machines.local;
    let (remote_disk, local_disk) = drive_disks(&machines);

    let uploaded = local.json(&["drive", "upload", "box/drive/hay-kot/ktrlr", "plans/shot.png", "--data", "iVBORw=="]);
    assert_eq!(uploaded, json!({"project": "box/drive/hay-kot/ktrlr", "path": "plans/shot.png", "kind": "image", "size": 4}));
    assert_eq!(std::fs::read(remote_disk("plans/shot.png")).unwrap(), [0x89, b'P', b'N', b'G']);
    assert!(!local_disk("plans/shot.png").exists(), "the file is written on the box only");
    let exists = local.run(&["drive", "upload", "box/drive/hay-kot/ktrlr", "plans/shot.png", "--data", "eA=="]);
    assert_eq!(exists.status.code(), Some(2), "{}", stderr(&exists));
    assert!(stderr(&exists).contains("already exists in hay-kot/ktrlr") && !stderr(&exists).contains("local/drive"), "{}", stderr(&exists));
}

#[test]
fn two_machines_drive_move() {
    let machines = drive_machines();
    let local = &machines.local;
    let (mut events, _) = subscribe_to(local, &["drive"]);
    let (remote_disk, local_disk) = drive_disks(&machines);

    let moved = local.json(&["drive", "move", "box/drive/hay-kot/ktrlr", "plans/drive.md", "archive/old/drive.md"]);
    assert_eq!(moved, json!({"project": "box/drive/hay-kot/ktrlr", "from": "plans/drive.md", "to": "archive/old/drive.md", "kind": "markdown", "moved": true}));
    assert!(remote_disk("archive/old/drive.md").is_file() && !remote_disk("plans/drive.md").exists());
    assert!(!local_disk("archive").exists(), "the local disk is untouched");
    let event = events
        .next_line(Duration::from_secs(10), |line| line["method"] == "event" && line["params"]["type"] == "drive.changed" && line["params"]["data"].get("moves").is_some())
        .expect("a drive.changed with moves from box");
    assert_eq!(event["params"]["machine"], REMOTE, "{event}");
    assert_eq!(
        event["params"]["data"],
        json!({"machine": REMOTE, "project": "box/drive/hay-kot/ktrlr", "paths": ["plans/drive.md", "archive/old/drive.md"], "moves": [{"from": "plans/drive.md", "to": "archive/old/drive.md"}]}),
        "{event}"
    );

    let renamed = local.json(&["drive", "move", "box/drive/hay-kot/ktrlr", "archive/old/drive.md", "archive/old/renamed", "--rename"]);
    assert_eq!(renamed["to"], "archive/old/renamed.md", "{renamed}");
    let gone = local.run(&["drive", "move", "box/drive/hay-kot/ktrlr", "plans/drive.md", "x.md"]);
    assert_eq!(gone.status.code(), Some(3), "{}", stderr(&gone));
    assert!(!stderr(&gone).contains("local/drive"), "an error never names the remote's own local: {}", stderr(&gone));
}

#[test]
fn two_machines_tag_a_drive_document_on_the_machine_that_keeps_it() {
    let machines = drive_machines();
    let local = &machines.local;
    let (mut events, _) = subscribe_to(local, &["tags"]);
    let doc = "box/drive/hay-kot/ktrlr/plans/drive.md";
    let edited = local.json(&["tag", "edit", "drive", doc, "--add", "project/demo"]);
    assert_eq!((edited["id"].as_str(), edited["tags"].clone()), (Some(doc), json!(["project/demo"])), "{edited}");
    let event = events.next_line(Duration::from_secs(10), |line| line["params"]["type"] == "tag.changed").expect("a tag.changed from box");
    assert_eq!(event["params"]["data"], json!({"kind": "drive", "id": doc, "project": "box/drive/hay-kot/ktrlr", "path": "plans/drive.md", "tags": ["project/demo"]}), "{event}");
    local.json(&["tag", "edit", "drive", "box/drive/hay-kot/ktrlr/plans", "--add", "plans"]);
    local.json(&["tag", "edit", "drive", "box/drive/shared", "--add", "notes"]);

    let entries = |project: &str| -> Vec<(String, Value)> {
        local.json(&["drive", "list", project])["entries"].as_array().unwrap().iter().map(|e| (e["path"].as_str().unwrap().to_owned(), e["tags"].clone())).collect()
    };
    let there = entries("box/drive/hay-kot/ktrlr");
    assert!(there.contains(&("plans/drive.md".into(), json!(["project/demo"]))) && there.contains(&("plans".into(), json!(["plans"]))), "{there:?}");
    assert_eq!(entries("local/drive/shared"), [("notes.md".to_owned(), Value::Null)], "the local document of the same path is untouched");
    let projects = drive_projects_with(local, &["drive", "projects"], 6);
    let tagged: Vec<(&str, Value)> = projects["projects"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap(), p["tags"].clone())).filter(|(_, t)| !t.is_null()).collect();
    assert_eq!(tagged, [("box/drive/shared", json!(["notes"]))], "{projects}");
    let demo = local.json(&["tag", "list"])["tags"].as_array().unwrap().iter().find(|r| r["tag"] == "project/demo").cloned().unwrap();
    assert_eq!((demo["machine"].as_str(), demo["drive"].as_u64()), (Some(REMOTE), Some(1)), "{demo}");

    local.json(&["drive", "move", "box/drive/hay-kot/ktrlr", "plans", "archive"]);
    let moved = entries("box/drive/hay-kot/ktrlr");
    assert!(
        moved.contains(&("archive/drive.md".into(), json!(["project/demo"]))) && moved.contains(&("archive".into(), json!(["plans"]))),
        "a folder's move carries its tags and its documents': {moved:?}"
    );
    local.json(&["drive", "delete", "box/drive/hay-kot/ktrlr", "archive/drive.md"]);
    wait_for("the deleted document's tag to go", || local.json(&["tag", "list"])["tags"].as_array().unwrap().iter().all(|r| r["tag"] != "project/demo"));

    let set = local.json(&["tag", "set", "drive", "box/drive/hay-kot/ktrlr/archive", "--tag", "old"]);
    assert_eq!(set["tags"], json!(["old"]), "{set}");
    let missing = local.run(&["tag", "edit", "drive", "box/drive/shared/nowhere.md", "--add", "x"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
    let no_project = local.run(&["tag", "edit", "drive", "box/drive/hay-kot", "--add", "x"]);
    assert_eq!(no_project.status.code(), Some(2), "{}", stderr(&no_project));

    local.json(&["tag", "edit", "drive", "local/drive/shared/notes.md", "--add", "gone-by-shell"]);
    std::fs::remove_file(local.path("data/drive/shared/notes.md")).unwrap();
    wait_for("the watcher to drop the tag of a file a shell removed", || local.json(&["tag", "list"])["tags"].as_array().unwrap().iter().all(|r| r["tag"] != "gone-by-shell"));
}

#[test]
fn two_machines_drive_delete() {
    let machines = drive_machines();
    let local = &machines.local;
    let (remote_disk, local_disk) = drive_disks(&machines);

    local.json(&["drive", "mkdir", "box/drive/hay-kot/ktrlr", "archive/old"]);
    let refused = local.run(&["drive", "delete", "box/drive/hay-kot/ktrlr", "archive"]);
    assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("is not empty"), "{}", stderr(&refused));

    let deleted = local.json(&["drive", "delete", "box/drive/hay-kot/ktrlr", "plans/drive.md"]);
    assert_eq!(deleted, json!({"project": "box/drive/hay-kot/ktrlr", "path": "plans/drive.md", "kind": "markdown"}));
    assert!(!remote_disk("plans/drive.md").exists());
    assert!(!local_disk("plans").exists() && !local_disk("archive").exists(), "the local disk is untouched");
    let gone = local.run(&["drive", "delete", "box/drive/hay-kot/ktrlr", "plans/drive.md"]);
    assert_eq!(gone.status.code(), Some(3), "{}", stderr(&gone));
    assert!(!stderr(&gone).contains("local/drive"), "an error never names the remote's own local: {}", stderr(&gone));
    let unknown = local.run(&["drive", "delete", "nowhere/drive/shared", "notes.md"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

const BOX_PLAN: &str = "box/drive/hay-kot/ktrlr";

/// A comment from the hub on the box's `plans/drive.md`; answers the document's state.
fn comment_on_box(local: &Scratch, text: &str) -> Value {
    local.json(&["drive", "comment", BOX_PLAN, "plans/drive.md", text, "--quote", "On the box."])
}

#[test]
fn two_machines_drive_comment() {
    let machines = drive_machines();
    let local = &machines.local;
    let state = comment_on_box(local, "say more");
    assert_eq!((state["machine"].as_str(), state["project"].as_str(), state["path"].as_str()), (Some(REMOTE), Some(BOX_PLAN), Some("plans/drive.md")), "{state}");
    let draft = &state["draft"];
    assert!(draft["id"].as_str().unwrap().starts_with("box/rv-"), "{state}");
    let comment = &draft["comments"][0];
    assert!(comment["id"].as_str().unwrap().starts_with("box/rc-"), "{state}");
    assert_eq!((comment["start_line"].as_u64(), comment["quote"].as_str()), (Some(4), Some("On the box.")), "lines count in the file, front matter included: {state}");

    let edited = local.json(&["drive", "comment", BOX_PLAN, "plans/drive.md", "say even more", "--id", comment["id"].as_str().unwrap()]);
    assert_eq!(edited["draft"]["comments"][0]["text"], "say even more", "the box takes its own id from the hub's: {edited}");
    let own = machines.remote.json(&["drive", "comments", "local/drive/hay-kot/ktrlr", "plans/drive.md"]);
    assert_eq!(own["draft"]["comments"][0]["text"], "say even more", "the comment is in the box's store: {own}");
    let here = local.json(&["drive", "comments", "local/drive/shared"]);
    assert_eq!(here["reviews"], json!([]), "nothing lands on the hub: {here}");

    let changed = local.run(&["drive", "comment", BOX_PLAN, "plans/drive.md", "x", "--quote", "not there"]);
    assert_eq!(changed.status.code(), Some(2), "{}", stderr(&changed));
    assert!(stderr(&changed).contains("changed since you selected it"), "{}", stderr(&changed));
}

#[test]
fn two_machines_drive_comments() {
    let machines = drive_machines();
    let local = &machines.local;
    comment_on_box(local, "say more");
    let one = local.json(&["drive", "comments", BOX_PLAN, "plans/drive.md"]);
    assert_eq!((one["project"].as_str(), one["path"].as_str()), (Some(BOX_PLAN), Some("plans/drive.md")), "{one}");
    assert_eq!((one["draft"]["machine"].as_str(), one["draft"]["doc"]["path"].as_str(), one["draft"]["session"].as_str()), (Some(REMOTE), Some("plans/drive.md"), Some("")), "{one}");

    local.json(&["drive", "move", BOX_PLAN, "plans/drive.md", "archive/drive.md"]);
    let moved = local.json(&["drive", "comments", BOX_PLAN, "archive/drive.md"]);
    assert_eq!(moved["draft"]["comments"][0]["text"], "say more", "the comments follow a move: {moved}");
    let all = local.json(&["drive", "comments", BOX_PLAN]);
    let paths: Vec<&str> = all["reviews"].as_array().unwrap().iter().map(|r| r["doc"]["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["archive/drive.md"], "{all}");
}

#[test]
fn two_machines_drive_uncomment() {
    let machines = drive_machines();
    let local = &machines.local;
    let state = comment_on_box(local, "say more");
    let id = state["draft"]["comments"][0]["id"].as_str().unwrap().to_owned();
    let after = local.json(&["drive", "uncomment", BOX_PLAN, "plans/drive.md", &id]);
    assert!(after.get("draft").is_none_or(Value::is_null), "the draft goes with its last comment: {after}");
    let own = machines.remote.json(&["drive", "comments", "local/drive/hay-kot/ktrlr", "plans/drive.md"]);
    assert!(own.get("draft").is_none_or(Value::is_null), "{own}");
}

#[test]
fn two_machines_drive_comments_sent() {
    let machines = drive_machines();
    let local = &machines.local;
    let state = comment_on_box(local, "say more");
    let review = state["draft"]["id"].as_str().unwrap().to_owned();
    let after = local.json(&["drive", "comments_sent", BOX_PLAN, "plans/drive.md", &review]);
    assert!(after.get("draft").is_none_or(Value::is_null), "{after}");
    assert_eq!((after["sent"][0]["id"].as_str(), after["sent"][0]["status"].as_str()), (Some(review.as_str()), Some("sent")), "{after}");
}

#[test]
fn two_machines_drive_discard_comments() {
    let machines = drive_machines();
    let local = &machines.local;
    comment_on_box(local, "say more");
    let after = local.json(&["drive", "discard_comments", BOX_PLAN, "plans/drive.md"]);
    assert!(after.get("draft").is_none_or(Value::is_null), "{after}");
    let own = machines.remote.json(&["drive", "comments", "local/drive/hay-kot/ktrlr", "plans/drive.md", "--status", "dismissed"]);
    assert_eq!(own["reviews"][0]["status"], "dismissed", "{own}");
}

#[test]
fn two_machines_drive_send_comments() {
    let folder = common::folder("ktrl-folder-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
    let machines = drive_machines_with(|m| m.local.seed_session(SAME_ID, SAME_NAME, &path, State::Stopped));
    let local = &machines.local;
    let mut events = subscribe_to(local, &["drive"]).0;
    comment_on_box(local, "say more");
    // The event crosses the box's daemon, the link and the hub: under load that takes longer than a short deadline.
    events.next_line(test_support::PATIENCE, |line| line["params"]["type"] == "drive.comments_changed").expect("drive.comments_changed from box");

    // The hub's session has no terminal in this fixture: the text is built from the box's draft and cannot be typed.
    let mut hub = Relay::spawn(&local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));
    let failed = hub.call("drive.send_comments", json!({"project": BOX_PLAN, "path": "plans/drive.md", "session": format!("local/{SAME_ID}")}));
    let text = failed["error"]["data"]["detail"]["text"].as_str().unwrap_or_else(|| panic!("{failed}"));
    assert!(
        text.starts_with("# Document Feedback") && text.contains("plans/drive.md in Drive project box/drive/hay-kot/ktrlr") && text.contains("On the box.") && text.contains("> say more"),
        "{text}"
    );
    let own = machines.remote.json(&["drive", "comments", "local/drive/hay-kot/ktrlr", "plans/drive.md"]);
    assert_eq!(own["draft"]["comments"][0]["status"], "open", "nothing is marked when nothing was typed: {own}");

    let empty = hub.call("drive.send_comments", json!({"project": "box/drive/shared", "path": "notes.md", "session": format!("local/{SAME_ID}")}));
    assert_eq!(empty["error"]["data"]["kind"], "invalid", "{empty}");
}

#[test]
fn two_machines_drive_search() {
    let machines = Machines::new();
    // The same project, path and words on both machines, so only the machine tells a hit apart.
    drive_doc(&machines.local, "shared/common.md", "# Common\nthe wombat is here\n");
    drive_doc(&machines.remote, "shared/common.md", "# Common\nthe wombat is there\n");
    drive_doc(&machines.remote, "hay-kot/ktrlr/plans/drive.md", "---\ntitle: Drive plan\n---\nOn the box, a lonely quokka.\n");
    machines.link(json!({}));
    let local = &machines.local;
    let hits = |args: &[&str]| -> Vec<(String, String)> {
        let found = local.json(args);
        found["hits"].as_array().unwrap().iter().map(|h| (h["project"].as_str().unwrap().to_owned(), h["machine"].as_str().unwrap().to_owned())).collect()
    };
    // Each daemon builds its index in the background after it starts.
    wait_for("the indexes to be built", || hits(&["drive", "search", "wombat"]).len() >= 2 && !hits(&["drive", "search", "quokka"]).is_empty());

    let there = local.json(&["drive", "search", "quokka", "--project", "box/drive/hay-kot/ktrlr"]);
    assert_eq!(there["query"], "quokka", "{there}");
    assert_eq!(there["hits"][0]["project"], "box/drive/hay-kot/ktrlr", "the remote names itself local: {there}");
    assert_eq!((there["hits"][0]["machine"].as_str(), there["hits"][0]["path"].as_str(), there["hits"][0]["title"].as_str()), (Some(REMOTE), Some("plans/drive.md"), Some("Drive plan")), "{there}");
    let chars: Vec<char> = there["hits"][0]["snippet"].as_str().unwrap().chars().collect();
    let range = &there["hits"][0]["ranges"][0];
    assert_eq!(chars[range[0].as_u64().unwrap() as usize..range[1].as_u64().unwrap() as usize].iter().collect::<String>(), "quokka", "{there}");
    assert!(local.json(&["drive", "search", "quokka", "--project", "local/drive/shared"])["hits"].as_array().unwrap().is_empty(), "the local shared project has no quokka");

    let both = hits(&["drive", "search", "wombat"]);
    assert_eq!(both, [("local/drive/shared".to_owned(), "local".to_owned()), ("box/drive/shared".to_owned(), REMOTE.to_owned())], "local first, then the box, ids qualified");
    let merged = local.json(&["drive", "search", "wombat"]);
    let states: Vec<(&str, &str)> = merged["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(states, [("local", "connected"), (REMOTE, "connected")], "{merged}");
    assert_eq!(hits(&["drive", "search", "quokka"]), [("box/drive/hay-kot/ktrlr".to_owned(), REMOTE.to_owned())]);

    assert_eq!(hits(&["drive", "search", "wombat", "--machine", REMOTE]), [("box/drive/shared".to_owned(), REMOTE.to_owned())]);
    assert_eq!(hits(&["drive", "search", "wombat", "--machine", "local"]), [("local/drive/shared".to_owned(), "local".to_owned())]);
    assert_eq!(hits(&["drive", "search", "wombat", "--limit", "1"]).len(), 2, "the limit counts per machine");
    assert_eq!(local.run(&["drive", "search", "wombat", "--machine", "nowhere"]).status.code(), Some(3));
    let unknown = local.run(&["drive", "search", "wombat", "--project", "nowhere/drive/shared"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
    let bare = local.run(&["drive", "search", "wombat", "--project", "shared"]);
    assert_eq!(bare.status.code(), Some(2), "a bare project names no machine: {}", stderr(&bare));

    let own = machines.remote.json(&["drive", "search", "wombat"]);
    assert_eq!(own["hits"][0]["project"], "local/drive/shared", "the remote names itself local: {own}");
}

/// A glossary on each machine: the box's repo project defines `gate` and shadows its shared one; this machine's shared glossary
/// defines `wombat`.
fn glossary_machines() -> Machines {
    let machines = Machines::new();
    drive_doc(&machines.local, "shared/glossary.md", "```glossary\n- term: wombat\n  def: A local animal.\n- term: broken\n```\n");
    drive_doc(&machines.remote, "shared/glossary.md", "```glossary\n- term: gate\n  def: The shared gate.\n```\n");
    drive_doc(&machines.remote, "hay-kot/ktrlr/glossary.md", "```glossary\n- term: gate session\n  aliases: [gate]\n  def: The one session that runs the full build. It also releases.\n```\n");
    drive_doc(&machines.remote, "hay-kot/ktrlr/plans/drive.md", "# Plan\nThe gate session runs after a push.\n");
    machines.link(json!({}));
    // Each daemon builds its index in the background after it starts.
    wait_for("the indexes to be built", || machines.local.json(&["glossary", "list"])["terms"].as_array().unwrap().len() >= 3);
    machines
}

#[test]
fn two_machines_glossary_list() {
    let machines = glossary_machines();
    let local = &machines.local;
    let all = local.json(&["glossary", "list"]);
    let rows: Vec<(&str, &str, &str)> = all["terms"].as_array().unwrap().iter().map(|t| (t["id"].as_str().unwrap(), t["machine"].as_str().unwrap(), t["layer"].as_str().unwrap())).collect();
    assert_eq!(
        rows,
        [("local/drive/shared/term/wombat", "local", "shared"), ("box/drive/hay-kot/ktrlr/term/gate-session", REMOTE, "project"), ("box/drive/shared/term/gate", REMOTE, "shared")],
        "{all}"
    );
    assert_eq!(all["errors"][0]["project"], "local/drive/shared", "{all}");
    assert_eq!(all["machines"].as_array().unwrap().len(), 2, "{all}");

    let scoped = local.json(&["glossary", "list", "--project", "box/drive/hay-kot/ktrlr"]);
    let terms: Vec<&str> = scoped["terms"].as_array().unwrap().iter().map(|t| t["project"].as_str().unwrap()).collect();
    assert_eq!(terms, ["box/drive/hay-kot/ktrlr", "box/drive/shared"], "the project, then the box's shared terms: {scoped}");
    let only_here = local.json(&["glossary", "list", "--machine", "local"]);
    assert_eq!(only_here["terms"].as_array().unwrap().len(), 1, "{only_here}");
    assert_eq!(local.run(&["glossary", "list", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_glossary_define() {
    let machines = glossary_machines();
    let local = &machines.local;
    let defined = local.json(&["glossary", "define", "gate", "--project", "box/drive/hay-kot/ktrlr"]);
    let entries = defined["definitions"][0]["entries"].as_array().unwrap();
    let found: Vec<(&str, &str)> = entries.iter().map(|e| (e["id"].as_str().unwrap(), e["layer"].as_str().unwrap())).collect();
    assert_eq!(found, [("box/drive/hay-kot/ktrlr/term/gate-session", "project"), ("box/drive/shared/term/gate", "shared")], "the alias matches and the project wins: {defined}");
    assert_eq!(entries[0]["def"], "The one session that runs the full build. It also releases.", "{defined}");

    let shared = local.json(&["glossary", "define", "gate", "--machine", REMOTE]);
    assert_eq!(shared["definitions"][0]["entries"][0]["id"], "box/drive/shared/term/gate", "without a project the machine's shared terms answer: {shared}");
    let here = local.json(&["glossary", "define", "gate"]);
    assert!(here["definitions"][0]["entries"].as_array().unwrap().is_empty(), "this machine has no gate: {here}");
}

#[test]
fn two_machines_glossary_match() {
    let machines = glossary_machines();
    let local = &machines.local;
    let doc = local.json(&["glossary", "match", "--project", "box/drive/hay-kot/ktrlr", "--doc", "plans/drive.md"]);
    let terms: Vec<(&str, &str)> = doc["terms"].as_array().unwrap().iter().map(|t| (t["id"].as_str().unwrap(), t["found"].as_str().unwrap())).collect();
    assert_eq!(terms, [("box/drive/hay-kot/ktrlr/term/gate-session", "gate session")], "the box reads its own document: {doc}");
    assert_eq!(doc["terms"][0]["short"], "The one session that runs the full build.", "{doc}");

    let text = local.json(&["glossary", "match", "--text", "A wombat and a gate.", "--machine", REMOTE]);
    assert_eq!(text["terms"][0]["id"], "box/drive/shared/term/gate", "{text}");
    let here = local.json(&["glossary", "match", "--text", "A wombat and a gate."]);
    assert_eq!(here["terms"][0]["id"], "local/drive/shared/term/wombat", "{here}");

    let read = local.json(&["drive", "read", "box/drive/hay-kot/ktrlr", "plans/drive.md", "--terms"]);
    assert_eq!(read["terms"][0]["id"], "box/drive/hay-kot/ktrlr/term/gate-session", "drive.read adds the terms, qualified: {read}");
    let plain = local.json(&["drive", "read", "box/drive/hay-kot/ktrlr", "plans/drive.md"]);
    assert!(plain.get("terms").is_none(), "only when asked: {plain}");
}

#[test]
fn two_machines_drive_resolve() {
    let machines = Machines::new();
    // The same project and names on both machines, with a target only on the box, so only the machine tells them apart.
    drive_doc(&machines.local, "shared/plans/a.md", "# A\n");
    drive_doc(&machines.remote, "shared/plans/a.md", "# A\nsee [[ui-audit]] and [b](b.md)\n");
    drive_doc(&machines.remote, "shared/research/ui-audit.md", "# UI audit\n");
    drive_doc(&machines.remote, "shared/plans/b.md", "# B\n");
    machines.link(json!({}));
    let local = &machines.local;

    let there = local.json(&["drive", "resolve", "--project", "box/drive/shared", "--from", "plans/a.md", "--name", "ui-audit", "--path", "b.md"]);
    assert_eq!((there["names"][0]["project"].as_str(), there["names"][0]["path"].as_str()), (Some("box/drive/shared"), Some("research/ui-audit.md")), "the hub qualifies the box's answer: {there}");
    assert_eq!((there["paths"][0]["project"].as_str(), there["paths"][0]["path"].as_str()), (Some("box/drive/shared"), Some("plans/b.md")), "{there}");

    let here = local.json(&["drive", "resolve", "--project", "local/drive/shared", "--from", "plans/a.md", "--name", "ui-audit", "--path", "b.md"]);
    assert_eq!((here["names"][0]["project"].clone(), here["paths"][0]["project"].clone()), (Value::Null, Value::Null), "this machine has neither target: {here}");

    let own = machines.remote.json(&["drive", "resolve", "--project", "local/drive/shared", "--name", "ui-audit"]);
    assert_eq!(own["names"][0]["project"], "local/drive/shared", "the remote names itself local: {own}");

    let unknown = local.run(&["drive", "resolve", "--project", "nowhere/drive/shared", "--name", "x"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn a_drive_write_to_an_offline_machine_fails_at_once_and_changes_nothing() {
    let machines = drive_machines();
    assert_eq!(machines.remote.json(&["daemon", "stop"])["stopped"], true);
    machines.local.wait_for_link(REMOTE, "offline");

    let output = machines.local.run(&["drive", "mkdir", "box/drive/shared", "nope"]);
    assert_eq!(output.status.code(), Some(5), "unavailable: {}", stderr(&output));
    assert!(stderr(&output).contains("box is offline; nothing changed"), "{}", stderr(&output));
}

#[test]
fn two_machines_drive_show() {
    let machines = drive_machines();
    let folder = common::folder("ktrl-folder-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
    machines.remote.seed_session(SAME_ID, SAME_NAME, &path, State::Active);
    machines.local.seed_session(SAME_ID, SAME_NAME, &path, State::Active);
    let session = Fixture::qualified();
    let (mut events, _) = subscribe_to(&machines.local, &["drive"]);
    let local = &machines.local;

    let refused = local.run(&["drive", "show", "plans/drive.md", "--session", &session, "--project", "local/drive/hay-kot/ktrlr"]);
    assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
    let elsewhere = local.run(&["drive", "show", "plans/drive.md", "--session", &session, "--project", "other/drive/hay-kot/ktrlr"]);
    assert_eq!(elsewhere.status.code(), Some(2), "{}", stderr(&elsewhere));

    let shown = local.json(&["drive", "show", "plans/drive.md", "--session", &session, "--project", "box/drive/hay-kot/ktrlr"]);
    let want = json!({"session": session, "project": "box/drive/hay-kot/ktrlr", "path": "plans/drive.md", "title": "Drive plan"});
    assert_eq!(shown, want);
    let event = events.next_line(Duration::from_secs(10), |line| line["method"] == "event" && line["params"]["type"] == "drive.show").expect("drive.show from box");
    assert_eq!(event["params"]["data"], json!({"machine": REMOTE, "session": session, "project": "box/drive/hay-kot/ktrlr", "path": "plans/drive.md", "title": "Drive plan"}), "{event}");
    assert!(
        events.next_line(Duration::from_millis(500), |line| line["method"] == "event" && line["params"]["type"] == "drive.show").is_none(),
        "the refused calls published nothing and the shown one published once"
    );
}

/// `drive_machines` with the same session id on both machines, each in its own checkout of hay-kot/ktrlr: (machines, this machine's checkout, the box's).
fn drive_session_machines() -> (Machines, tempfile::TempDir, tempfile::TempDir) {
    let machines = drive_machines();
    let (here_dir, there_dir) = (common::folder("ktrl-here-"), common::folder("ktrl-there-"));
    let path = |dir: &tempfile::TempDir| dir.path().canonicalize().unwrap().to_string_lossy().into_owned();
    let remote_url = "https://github.com/hay-kot/ktrlr.git";
    machines.remote.seed_session_of(SAME_ID, SAME_NAME, &path(&there_dir), remote_url, State::Active);
    machines.local.seed_session_of(SAME_ID, SAME_NAME, &path(&here_dir), remote_url, State::Active);
    (machines, here_dir, there_dir)
}

#[test]
fn two_machines_drive_resolve_uses_the_link_or_source_session_project() {
    let (machines, _here, _there) = drive_session_machines();
    let session = Fixture::qualified();
    let there = machines.local.json(&["drive", "resolve", "--session", &session, "--path", "plans/drive.md"]);
    assert_eq!(there["paths"][0]["project"], "box/drive/hay-kot/ktrlr");
    let explicit = machines.local.json(&["drive", "resolve", "--session", &session, "--project", "local/drive/shared", "--path", "notes.md"]);
    assert_eq!(explicit["paths"][0]["project"], "local/drive/shared");
}

#[test]
fn two_machines_drive_path() {
    let (machines, _here, _there) = drive_session_machines();
    let session = Fixture::qualified();
    let local = &machines.local;
    let box_project = machines.remote.path("data/drive/hay-kot/ktrlr");

    let plain = local.run(&["drive", "path", "--session", &session]);
    assert_eq!(plain.status.code(), Some(0), "{}", stderr(&plain));
    assert_eq!(String::from_utf8_lossy(&plain.stdout), format!("{}\n", box_project.display()), "the path alone, of the box's Drive");
    let full = local.json(&["drive", "path", "--session", &session, "--json"]);
    assert_eq!(full, json!({"project": "box/drive/hay-kot/ktrlr", "root": box_project.to_string_lossy(), "created": false}));

    let made = local.json(&["drive", "path", "--project", "box/drive/acme/new", "--json"]);
    assert_eq!((made["project"].as_str(), made["created"].as_bool()), (Some("box/drive/acme/new"), Some(true)), "{made}");
    assert!(machines.remote.path("data/drive/acme/new").is_dir() && !local.path("data/drive/acme/new").exists(), "made on the box only");

    let own = local.run_as(SAME_ID, &["drive", "path"]);
    assert_eq!(String::from_utf8_lossy(&own.stdout), format!("{}\n", local.path("data/drive/hay-kot/ktrlr").display()), "{}", stderr(&own));

    // A shell outside any session: the checkout around its folder names the project, on this machine.
    let plain_checkout = common::folder("ktrl-plain-");
    let git = |args: &[&str]| test_support::git(plain_checkout.path(), args);
    git(&["init", "-q"]);
    git(&["remote", "add", "origin", "git@github.com:acme/dotfiles.git"]);
    std::fs::create_dir_all(plain_checkout.path().join("sub")).unwrap();
    let outside = spawn::output(local.command(&["drive", "path"]).current_dir(plain_checkout.path().join("sub")).stdin(Stdio::null())).unwrap();
    assert_eq!(outside.status.code(), Some(0), "{}", stderr(&outside));
    assert_eq!(String::from_utf8_lossy(&outside.stdout), format!("{}\n", local.path("data/drive/acme/dotfiles").display()));
    assert!(local.path("data/drive/acme/dotfiles").is_dir() && !machines.remote.path("data/drive/acme/dotfiles").exists(), "made on this machine only");
}

#[test]
fn two_machines_drive_init() {
    let (machines, here_dir, there_dir) = drive_session_machines();
    let session = Fixture::qualified();
    let local = &machines.local;
    let box_project = machines.remote.path("data/drive/hay-kot/ktrlr");

    let linked = local.json(&["drive", "init", "--session", &session]);
    assert_eq!((linked["project"].as_str(), linked["state"].as_str()), (Some("box/drive/hay-kot/ktrlr"), Some("created")), "{linked}");
    assert_eq!(std::fs::read_link(there_dir.path().join(".hive")).unwrap(), box_project, "the box's checkout links to the box's Drive");
    assert!(!here_dir.path().join(".hive").exists(), "this machine's checkout is untouched");
    assert_eq!(local.json(&["drive", "init", "--session", &session])["state"], "kept");

    std::fs::create_dir_all(there_dir.path().join("docs")).unwrap();
    let refused = local.run(&["drive", "init", "--session", &session, "--link", "docs", "--force"]);
    assert_eq!(refused.status.code(), Some(4), "a folder is a conflict: {}", stderr(&refused));
    assert!(stderr(&refused).contains("is a folder, not a link"), "{}", stderr(&refused));

    let own = local.run_as(SAME_ID, &["drive", "init"]);
    assert_eq!(own.status.code(), Some(0), "{}", stderr(&own));
    assert_eq!(std::fs::read_link(here_dir.path().join(".hive")).unwrap(), local.path("data/drive/hay-kot/ktrlr"), "the calling session's checkout links to this machine's Drive");
}

// ---- workspace ops through the hub ------------------------------------------
//
// Both machines hold a workspace with the same key and different names and
// commands. The remote's plugin also carries an MCP server the local one lacks.

struct Workspaces {
    machines: Machines,
}

impl Workspaces {
    fn new() -> Workspaces {
        let machines = Machines::new();
        for (scratch, name, permission) in [(&machines.local, "Here", "ask"), (&machines.remote, "There", "full")] {
            let dir = scratch.path("config/plugins/personal/personal/workspaces/same");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("agent-workspace.yaml"), format!("version: 7\nname: {name}\npermission: {permission}\ncontext: from {name}\nmcps: [only-box]\n")).unwrap();
            // Removed here, so the built-in Ktrlr workspace stays out of the rows this test compares.
            remove_built_in_workspace(scratch);
        }
        machines.remote.write_file("config/plugins/personal/personal/plugin.yaml", "schema: 1\nmcps:\n  only-box:\n    command: echo\n");
        machines.link(json!({}));
        Workspaces { machines }
    }
}

#[test]
fn two_machines_workspace_list() {
    let f = Workspaces::new();
    let local = &f.machines.local;
    let listed = local.json(&["workspace", "list"]);
    let rows: Vec<(&str, &str, &str)> = listed["workspaces"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r["machine"].as_str().unwrap(), r["name"].as_str().unwrap())).collect();
    assert_eq!(rows, [("local/workspace/personal:same", "local", "Here"), ("box/workspace/personal:same", REMOTE, "There")], "{listed}");
    let machines: Vec<(&str, &str, bool)> =
        listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap(), m["stale"].as_bool().unwrap_or(false))).collect();
    assert_eq!(machines, [("local", "connected", false), (REMOTE, "connected", false)], "{listed}");

    let only_box = local.json(&["workspace", "list", "--machine", REMOTE]);
    assert_eq!((only_box["workspaces"].as_array().unwrap().len(), only_box["workspaces"][0]["name"].as_str()), (1, Some("There")), "{only_box}");
    let only_here = local.json(&["workspace", "list", "--machine", "local"]);
    assert_eq!(only_here["workspaces"][0]["name"], "Here", "{only_here}");
    assert_eq!(local.run(&["workspace", "list", "--machine", "nowhere"]).status.code(), Some(3));

    let own = f.machines.remote.json(&["workspace", "list"]);
    assert_eq!(own["workspaces"][0]["id"], "local/workspace/personal:same", "the remote names itself local: {own}");
}

#[test]
fn two_machines_workspace_show() {
    let f = Workspaces::new();
    let local = &f.machines.local;
    let there = local.json(&["workspace", "show", "box/workspace/personal:same"]);
    assert_eq!(
        (there["id"].as_str(), there["machine"].as_str(), there["name"].as_str(), there["permission"].as_str(), there["context"].as_str()),
        (Some("box/workspace/personal:same"), Some(REMOTE), Some("There"), Some("full"), Some("from There")),
        "{there}"
    );
    assert_eq!(there["missing_mcps"], json!([]), "only-box resolves on the machine that has it");
    let here = local.json(&["workspace", "show", "local/workspace/personal:same"]);
    assert_eq!((here["name"].as_str(), here["missing_mcps"].clone()), (Some("Here"), json!(["only-box"])), "{here}");

    let bare = local.run(&["workspace", "show", "same"]);
    assert_eq!(bare.status.code(), Some(2), "a bare key names no machine: {}", stderr(&bare));
    let unknown = local.run(&["workspace", "show", "nowhere/workspace/personal:same"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_workspace_library() {
    let f = Workspaces::new();
    let local = &f.machines.local;
    let ids = |library: &Value| -> Vec<String> { library["mcps"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect() };
    let there = local.json(&["workspace", "library", "--machine", REMOTE]);
    assert_eq!(there["machine"], REMOTE, "{there}");
    assert!(ids(&there).contains(&"personal:only-box".to_owned()), "{there}");
    let here = local.json(&["workspace", "library"]);
    assert!(!ids(&here).contains(&"personal:only-box".to_owned()) && ids(&here).contains(&"playwright".to_owned()), "{here}");
    assert_eq!(local.run(&["workspace", "library", "--machine", "nowhere"]).status.code(), Some(3));
}

fn manifest_of(scratch: &Scratch, dir: &str) -> String {
    std::fs::read_to_string(scratch.path(&format!("config/plugins/personal/personal/workspaces/{dir}/agent-workspace.yaml"))).unwrap()
}

#[test]
fn two_machines_workspace_create() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let there = local.json(&["workspace", "create", "fresh", "--plugin", "personal", "--machine", REMOTE, "--name", "Fresh", "--permission", "auto"]);
    assert_eq!((there["id"].as_str(), there["machine"].as_str(), there["name"].as_str()), (Some("box/workspace/personal:fresh"), Some(REMOTE), Some("Fresh")), "{there}");
    assert!(remote.path("config/plugins/personal/personal/workspaces/fresh/agent-workspace.yaml").is_file() && remote.path("config/plugins/personal/personal/workspaces/fresh/AGENTS.md").is_file());
    assert!(manifest_of(remote, "fresh").contains("permission: auto"), "the level lands in the box's manifest");
    assert!(!local.path("config/plugins/personal/personal/workspaces/fresh").exists(), "the local machine got nothing");

    let clash = local.run(&["workspace", "create", "same", "--plugin", "personal", "--machine", REMOTE, "--name", "Again"]);
    assert_eq!(clash.status.code(), Some(2), "the same dir exists on box: {}", stderr(&clash));
    assert!(manifest_of(remote, "same").contains("name: There"), "a refused create changes nothing");

    let here = local.json(&["workspace", "create", "fresh", "--plugin", "personal", "--name", "Here too"]);
    assert_eq!((here["id"].as_str(), here["machine"].as_str()), (Some("local/workspace/personal:fresh"), Some("local")), "{here}");
    assert!(manifest_of(remote, "fresh").contains("name: Fresh"), "the same dir name on both machines stays apart");
    let nowhere = local.run(&["workspace", "create", "x", "--plugin", "personal", "--machine", "nowhere", "--name", "X"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", stderr(&nowhere));
}

#[test]
fn two_machines_workspace_update() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let there = local.json(&["workspace", "update", "box/workspace/personal:same", "--name", "Renamed"]);
    assert_eq!((there["id"].as_str(), there["name"].as_str()), (Some("box/workspace/personal:same"), Some("Renamed")), "{there}");
    assert!(manifest_of(remote, "same").contains("name: Renamed"));
    assert!(manifest_of(local, "same").contains("name: Here"), "the local workspace of the same name is untouched");

    let bare = local.run(&["workspace", "update", "same", "--name", "x"]);
    assert_eq!(bare.status.code(), Some(2), "{}", stderr(&bare));
    let bad = local.run(&["workspace", "update", "box/workspace/personal:same", "--permission", "reckless"]);
    assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));
    assert!(manifest_of(remote, "same").contains("permission: full"), "a refused update changes nothing");
}

#[test]
fn two_machines_workspace_delete() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    // The daemons here use the real Trash, so a confirmed delete is tried on an external workspace, which moves nothing.
    let refused = local.run(&["workspace", "delete", "box/workspace/personal:same"]);
    assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("box/workspace/personal:same"), "the error names the machine: {}", stderr(&refused));
    assert!(remote.path("config/plugins/personal/personal/workspaces/same").is_dir() && local.path("config/plugins/personal/personal/workspaces/same").is_dir());

    for scratch in [local, remote] {
        let dir = scratch.path("outside/ext");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 6\nname: Ext\ncommand: claude\n").unwrap();
    }
    local.json(&["plugin", "add", remote.path("outside/ext").to_str().unwrap(), "--machine", REMOTE]);
    local.json(&["plugin", "add", local.path("outside/ext").to_str().unwrap()]);
    let (box_id, local_id) = ("box/workspace/ext:ext", "local/workspace/ext:ext");

    let out = local.json(&["workspace", "delete", box_id, "--confirmed"]);
    assert_eq!((out["id"].as_str(), out["trashed"].as_bool()), (Some(box_id), Some(false)), "{out}");
    assert!(remote.path("outside/ext/agent-workspace.yaml").is_file(), "the folder stays");
    let ids: Vec<String> = local.json(&["workspace", "list"])["workspaces"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect();
    assert!(!ids.iter().any(|id| id == box_id) && ids.iter().any(|id| id == local_id), "only the box entry went: {ids:?}");
    assert!(!std::fs::read_to_string(remote.path("config/plugins/personal/ktrlr-plugins.yaml")).unwrap().contains("ext"));
}

#[test]
fn two_machines_built_in_ktrlr_workspace_loads_on_each_machine_and_a_delete_sticks_where_it_ran() {
    let machines = Machines::new();
    machines.link(json!({}));
    let (local, remote) = (&machines.local, &machines.remote);
    let ids = || -> Vec<String> { local.json(&["workspace", "list"])["workspaces"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect() };
    let (here, there) = ("local/workspace/ktrlr:ktrlr".to_owned(), "box/workspace/ktrlr:ktrlr".to_owned());
    let listed = ids();
    assert!(listed.contains(&here) && listed.contains(&there), "{listed:?}");
    let shown = local.json(&["workspace", "show", &there]);
    assert_eq!((shown["machine"].as_str(), shown["plugin"].as_str()), (Some(REMOTE), Some("ktrlr")), "{shown}");

    let out = local.json(&["workspace", "delete", &there, "--confirmed"]);
    assert_eq!((out["id"].as_str(), out["trashed"].as_bool()), (Some(there.as_str()), Some(false)), "{out}");
    let listed = ids();
    assert!(listed.contains(&here) && !listed.contains(&there), "only box's went: {listed:?}");
    assert!(std::fs::read_to_string(remote.path("config/plugins.json")).unwrap().contains("workspace:ktrlr"));
    assert!(!local.path("config/plugins.json").is_file() || !std::fs::read_to_string(local.path("config/plugins.json")).unwrap().contains("workspace:ktrlr"));
}

#[test]
fn two_machines_plugin_add() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let folder = remote.path("outside/gtm");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("agent-workspace.yaml"), "version: 6\nname: GTM\ncommand: claude\n").unwrap();
    let remote_index = remote.path("config/plugins/personal/ktrlr-plugins.yaml");
    let local_index = local.path("config/plugins/personal/ktrlr-plugins.yaml");
    let local_before = std::fs::read_to_string(&local_index).unwrap_or_default();

    let there = local.json(&["plugin", "add", folder.to_str().unwrap(), "--machine", REMOTE]);
    assert_eq!((there["machine"].as_str(), there["name"].as_str(), there["enabled"].as_bool()), (Some(REMOTE), Some("gtm"), Some(true)), "{there}");
    assert!(std::fs::read_to_string(&remote_index).unwrap().contains("gtm"));
    assert_eq!(std::fs::read_to_string(&local_index).unwrap_or_default(), local_before, "the local collection lists nothing new");
    let listed = local.json(&["workspace", "list", "--machine", REMOTE]);
    assert!(listed["workspaces"].as_array().unwrap().iter().any(|w| w["id"] == "box/workspace/gtm:gtm" && w["plugin"] == "gtm"), "{listed}");

    let nowhere = local.run(&["plugin", "add", folder.to_str().unwrap(), "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", stderr(&nowhere));
}

#[test]
fn two_machines_plugin_new() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let made = local.json(&["plugin", "new", "lab", "--machine", REMOTE]);
    assert_eq!((made["machine"].as_str(), made["name"].as_str()), (Some(REMOTE), Some("lab")), "{made}");
    assert!(remote.path("config/plugins/personal/lab/workspaces").is_dir());
    assert!(!local.path("config/plugins/personal/lab").exists());
    let nowhere = local.run(&["plugin", "new", "lab", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", stderr(&nowhere));
}

#[test]
fn two_machines_plugin_set_title() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    local.json(&["plugin", "new", "lab", "--machine", REMOTE]);
    let local_index = local.path("config/plugins/personal/ktrlr-plugins.yaml");
    let local_before = std::fs::read_to_string(&local_index).unwrap_or_default();
    let titled = local.json(&["plugin", "set_title", "lab", "Lab notes", "--machine", REMOTE]);
    assert_eq!((titled["machine"].as_str(), titled["name"].as_str(), titled["title"].as_str()), (Some(REMOTE), Some("lab"), Some("Lab notes")), "{titled}");
    assert!(std::fs::read_to_string(remote.path("config/plugins/personal/ktrlr-plugins.yaml")).unwrap().contains("Lab notes"));
    assert_eq!(std::fs::read_to_string(&local_index).unwrap_or_default(), local_before, "the local index is untouched");
    let nowhere = local.run(&["plugin", "set_title", "lab", "Lab notes", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", stderr(&nowhere));
}

/// t-y1mxjt83: a chat's Tasks pane is its backlog, the tasks assigned to it. A chat on box offers Tasks,
/// a box task can be assigned to it from this machine, and the hub's list narrowed to it shows only that task.
#[test]
fn a_remote_chat_offers_tasks_and_lists_the_tasks_assigned_to_it() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    for scratch in [local, remote] {
        scratch.write_file("allow-run", "");
    }
    let chat = local.json(&["session", "create", "Orchestrate", "--workspace", "box/workspace/personal:same"]);
    let chat_id = chat["id"].as_str().unwrap().to_owned();
    assert!(chat_id.starts_with("box/"), "{chat}");
    assert_eq!(chat["refuses"], json!(["session.recycle"]), "a chat offers Tasks: {chat}");

    let epic = local.json(&["task", "create", "Backlog", "--type", "epic", "--machine", REMOTE, "--repo", ""]);
    let epic_id = epic["id"].as_str().unwrap().to_owned();
    let mine = local.json(&["task", "create", "Mine", "--parent-id", &epic_id]);
    let other = local.json(&["task", "create", "Not mine", "--parent-id", &epic_id]);
    let mine_id = mine["id"].as_str().unwrap().to_owned();
    let assigned = local.json(&["task", "update", &mine_id, "--assign-session", &chat_id]);
    assert_eq!(assigned["session_id"], chat_id.as_str(), "{assigned}");

    let listed = local.json(&["task", "list", "--session-id", &chat_id]);
    let ids: Vec<&str> = listed["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [mine_id.as_str()], "{listed}");
    assert_eq!(listed["machines"].as_array().unwrap().len(), 1, "a session of box narrows the list to box: {listed}");
    assert!(!ids.contains(&other["id"].as_str().unwrap()));
}

#[test]
fn two_machines_session_create_with_a_workspace_starts_the_chat_on_that_machine_only() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    for scratch in [local, remote] {
        scratch.write_file("allow-run", "");
    }
    let there = local.json(&["session", "create", "Planning", "--workspace", "box/workspace/personal:same"]);
    assert_eq!((there["kind"].as_str(), there["machine"].as_str(), there["state"].as_str()), (Some("chat"), Some(REMOTE), Some("active")), "{there}");
    assert_eq!(there["workspace"], "box/workspace/personal:same", "{there}");
    assert!(there["id"].as_str().is_some_and(|id| id.starts_with("box/")), "{there}");

    let on_remote = remote.json(&["session", "list"]);
    let rows = on_remote["sessions"].as_array().unwrap();
    assert_eq!(
        (rows.len(), rows[0]["kind"].as_str(), rows[0]["workspace"].as_str(), rows[0]["path"].as_str()),
        (1, Some("chat"), Some("local/workspace/personal:same"), Some(remote.path("config/plugins/personal/personal/workspaces/same").to_str().unwrap())),
        "{on_remote}"
    );
    assert!(local.json(&["session", "list", "--machine", "local"])["sessions"].as_array().unwrap().is_empty(), "the local machine got no chat");
    assert_eq!(remote.json(&["workspace", "show", "local/workspace/personal:same"])["chats"], 1);
    assert_eq!(local.json(&["workspace", "show", "local/workspace/personal:same"])["chats"], 0);

    let here = local.json(&["session", "create", "Planning", "--workspace", "local/workspace/personal:same"]);
    assert_eq!((here["machine"].as_str(), here["workspace"].as_str()), (Some("local"), Some("local/workspace/personal:same")), "{here}");
    assert_eq!(remote.json(&["session", "list"])["sessions"].as_array().unwrap().len(), 1, "the remote still has only its own chat");

    let clash = local.run(&["session", "create", "Third", "--workspace", "box/workspace/personal:same", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "a machine that is not the workspace's is invalid: {}", stderr(&clash));
    let missing = local.run(&["session", "create", "Fourth", "--workspace", "box/workspace/nope"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
    assert!(stderr(&missing).contains("box/workspace/nope"), "the error names the machine: {}", stderr(&missing));
    assert_eq!(remote.json(&["session", "list"])["sessions"].as_array().unwrap().len(), 1, "a refused create leaves nothing");
}

// A Windows daemon starts agents in PowerShell and ignores SHELL (powershell.rs).
#[cfg(unix)]
#[test]
fn an_agent_on_a_remote_machine_starts_with_that_machines_shell() {
    let machines = Machines::new();
    for scratch in [&machines.local, &machines.remote] {
        let dir = scratch.path("config/plugins/personal/personal/workspaces/same");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("agent-workspace.yaml"), "version: 6\nname: Same\ncommand: claude\n").unwrap();
        scratch.write_file("allow-run", "");
    }
    // The remote daemon's own environment, as sshd gives it the login shell there.
    let mut argv = machines.remote.stdio_argv();
    let first_var = argv.iter().position(|arg| arg.contains('=')).unwrap();
    argv.insert(first_var, "SHELL=/opt/box-only/zsh".into());
    machines.local.link_to(REMOTE, &argv, json!({}));
    machines.local.wait_for_link(REMOTE, "connected");

    machines.local.json(&["session", "create", "Planning", "--workspace", "box/workspace/personal:same"]);
    let runs = std::fs::read_to_string(machines.remote.path("runs.log")).unwrap();
    assert!(runs.contains("/opt/box-only/zsh"), "the agent's argv uses box's SHELL: {runs}");
    assert!(!machines.local.path("runs.log").exists(), "nothing started on the local machine");
}

// ---- schedule ops through the hub ---------------------------------------------
//
// Both machines hold a workspace with the same key and a schedule with the same id,
// with different names, so every call shows which machine it reached.

/// Waits, when the current minute has less than `room` left, until the next one starts.
fn wait_for_minute_room(room: Duration) {
    let into = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() % 60.0;
    let left = Duration::from_secs_f64(60.0 - into);
    if left < room {
        // timing: keeps the test clear of a minute boundary, which the schedule under test reads
        std::thread::sleep(left + Duration::from_millis(200));
    }
}

struct Scheduled {
    machines: Machines,
}

impl Scheduled {
    fn new() -> Scheduled {
        let machines = Machines::new();
        for (scratch, name, cron) in [(&machines.local, "Here daily", "0 8 * * *"), (&machines.remote, "There daily", "0 9 * * *")] {
            let dir = scratch.path("config/plugins/personal/personal/workspaces/same");
            std::fs::create_dir_all(&dir).unwrap();
            let command = "claude {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";
            std::fs::write(
                dir.join("agent-workspace.yaml"),
                format!("version: 6\nname: Same\ncommand: {}\nschedules:\n  - id: daily\n    name: {name}\n    cron: \"{cron}\"\n    prompt: hello\n", json!(command)),
            )
            .unwrap();
            scratch.write_file("allow-run", "");
        }
        machines.link(json!({}));
        Scheduled { machines }
    }
}

#[test]
fn two_machines_schedule_list() {
    let f = Scheduled::new();
    let local = &f.machines.local;
    let listed = local.json(&["schedule", "list"]);
    let rows: Vec<(&str, &str, &str)> =
        listed["schedules"].as_array().unwrap().iter().map(|r| (r["workspace"].as_str().unwrap(), r["machine"].as_str().unwrap(), r["name"].as_str().unwrap())).collect();
    assert_eq!(rows, [("local/workspace/personal:same", "local", "Here daily"), ("box/workspace/personal:same", REMOTE, "There daily")], "{listed}");
    assert_eq!(listed["schedules"][1]["next"].as_array().unwrap().len(), 3, "{listed}");
    let machines: Vec<(&str, &str)> = listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(machines, [("local", "connected"), (REMOTE, "connected")], "{listed}");

    let only_box = local.json(&["schedule", "list", "--machine", REMOTE]);
    assert_eq!((only_box["schedules"].as_array().unwrap().len(), only_box["schedules"][0]["name"].as_str()), (1, Some("There daily")), "{only_box}");
    assert_eq!(local.json(&["schedule", "list", "--machine", "local"])["schedules"][0]["name"], "Here daily");
    assert_eq!(local.run(&["schedule", "list", "--machine", "nowhere"]).status.code(), Some(3));
    assert_eq!(f.machines.remote.json(&["schedule", "list"])["schedules"][0]["workspace"], "local/workspace/personal:same", "the remote names itself local");
}

#[test]
fn two_machines_schedule_preview() {
    let f = Scheduled::new();
    let local = &f.machines.local;
    let there = local.json(&["schedule", "preview", "--cron", "0 9 * * 1-5", "--machine", REMOTE]);
    assert_eq!(there["next"].as_array().map(Vec::len), Some(3), "{there}");
    assert!(there.get("error").is_none(), "{there}");
    let bad = local.json(&["schedule", "preview", "--cron", "0 9 * *", "--machine", REMOTE]);
    assert_eq!(bad["next"], json!([]), "{bad}");
    assert!(bad["error"].as_str().is_some_and(|e| e.contains("5 fields")), "box's parser says why: {bad}");
    assert_eq!(local.json(&["schedule", "preview", "--cron", "@daily"])["next"].as_array().map(Vec::len), Some(3));
    assert_eq!(local.run(&["schedule", "preview", "--cron", "@daily", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_tag_a_workspace_and_its_schedule_on_the_machine_that_keeps_them() {
    let f = Scheduled::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let edited = local.json(&["tag", "edit", "workspace", "box/workspace/personal:same", "--add", "project/demo"]);
    assert_eq!((edited["id"].as_str(), edited["tags"].clone()), (Some("box/workspace/personal:same"), json!(["project/demo"])), "{edited}");
    let schedule = local.json(&["tag", "set", "schedule", "box/workspace/personal:same#daily", "--tag", "nightly"]);
    assert_eq!((schedule["id"].as_str(), schedule["tags"].clone()), (Some("box/workspace/personal:same#daily"), json!(["nightly"])), "{schedule}");
    let here = local.json(&["tag", "edit", "workspace", "local/workspace/personal:same", "--add", "mine"]);
    assert_eq!(here["id"], "local/workspace/personal:same", "{here}");

    let listed = local.json(&["workspace", "list"]);
    let rows: Vec<(&str, Value, Value)> =
        listed["workspaces"].as_array().unwrap().iter().filter(|r| r["key"] == "personal:same").map(|r| (r["id"].as_str().unwrap(), r["tags"].clone(), r["schedules"][0]["tags"].clone())).collect();
    assert_eq!(rows, [("local/workspace/personal:same", json!(["mine"]), json!([])), ("box/workspace/personal:same", json!(["project/demo"]), json!(["nightly"]))], "{listed}");
    let schedules = local.json(&["schedule", "list", "--machine", REMOTE]);
    assert_eq!(schedules["schedules"][0]["tags"], json!(["nightly"]), "{schedules}");
    let own = remote.json(&["workspace", "show", "local/workspace/personal:same"]);
    assert_eq!(own["tags"], json!(["project/demo"]), "box keeps its own tags: {own}");

    let counted = local.json(&["tag", "list"]);
    let demo = counted["tags"].as_array().unwrap().iter().find(|r| r["tag"] == "project/demo").unwrap();
    assert_eq!((demo["machine"].as_str(), demo["workspaces"].as_u64()), (Some(REMOTE), Some(1)), "{counted}");
    let nightly = counted["tags"].as_array().unwrap().iter().find(|r| r["tag"] == "nightly").unwrap();
    assert_eq!(nightly["schedules"].as_u64(), Some(1), "{counted}");

    for missing in [["tag", "edit", "workspace", "box/workspace/nowhere", "--add", "x"], ["tag", "edit", "schedule", "box/workspace/personal:same#nope", "--add", "x"]] {
        let refused = local.run(&missing);
        assert_eq!(refused.status.code(), Some(3), "{}", stderr(&refused));
    }
    let malformed = local.run(&["tag", "edit", "schedule", "box/workspace/personal:same", "--add", "x"]);
    assert_eq!(malformed.status.code(), Some(2), "a schedule id needs its #<schedule>: {}", stderr(&malformed));
}

#[test]
fn two_machines_schedule_pause() {
    let f = Scheduled::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let there = local.json(&["schedule", "pause", "--workspace", "box/workspace/personal:same", "--schedule", "daily"]);
    assert_eq!((there["workspace"].as_str(), there["paused"].as_bool(), there["name"].as_str()), (Some("box/workspace/personal:same"), Some(true), Some("There daily")), "{there}");
    let paused = |scratch: &Scratch| scratch.json(&["schedule", "list", "--machine", "local"])["schedules"][0]["paused"].clone();
    assert_eq!((paused(remote), paused(local)), (json!(true), json!(false)), "only box paused");

    let bare = local.run(&["schedule", "pause", "--workspace", "same", "--schedule", "daily"]);
    assert_eq!(bare.status.code(), Some(2), "{}", stderr(&bare));
    let missing = local.run(&["schedule", "pause", "--workspace", "box/workspace/personal:same", "--schedule", "nope"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
    assert!(stderr(&missing).contains("box/workspace/personal:same"), "the error names the machine: {}", stderr(&missing));
    let nowhere = local.run(&["schedule", "pause", "--workspace", "nowhere/workspace/personal:same", "--schedule", "daily"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", stderr(&nowhere));
}

#[test]
fn two_machines_schedule_resume() {
    let f = Scheduled::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    for target in ["box/workspace/personal:same", "local/workspace/personal:same"] {
        local.json(&["schedule", "pause", "--workspace", target, "--schedule", "daily"]);
    }
    let there = local.json(&["schedule", "resume", "--workspace", "box/workspace/personal:same", "--schedule", "daily"]);
    assert_eq!((there["workspace"].as_str(), there["paused"].as_bool()), (Some("box/workspace/personal:same"), Some(false)), "{there}");
    let paused = |scratch: &Scratch| scratch.json(&["schedule", "list", "--machine", "local"])["schedules"][0]["paused"].clone();
    assert_eq!((paused(remote), paused(local)), (json!(false), json!(true)), "only box resumed");
    let missing = local.run(&["schedule", "resume", "--workspace", "box/workspace/personal:same", "--schedule", "nope"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_schedule_run() {
    let f = Scheduled::new();
    // A manual run claims its minute, so the conflict below needs both runs in one minute.
    // The daemons read the same system clock as this test.
    wait_for_minute_room(Duration::from_secs(30));
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let there = local.json(&["schedule", "run", "--workspace", "box/workspace/personal:same", "--schedule", "daily"]);
    assert!(there["session"].as_str().is_some_and(|id| id.starts_with("box/")) && there["run_id"].as_str().is_some_and(|id| id.starts_with("box/")), "ids name the machine: {there}");

    let on_remote = remote.json(&["session", "list"]);
    let rows = on_remote["sessions"].as_array().unwrap();
    assert_eq!((rows.len(), rows[0]["kind"].as_str(), rows[0]["props"]["ktrlr.schedule"].as_str()), (1, Some("chat"), Some("daily")), "{on_remote}");
    assert!(local.json(&["session", "list", "--machine", "local"])["sessions"].as_array().unwrap().is_empty(), "the local machine started nothing");
    let last = &local.json(&["schedule", "list", "--machine", REMOTE])["schedules"][0]["last"];
    assert_eq!(last["session"], there["session"], "{last}");

    let again = local.run(&["schedule", "run", "--workspace", "box/workspace/personal:same", "--schedule", "daily"]);
    assert_eq!(again.status.code(), Some(4), "a second run in the minute is a conflict: {}", stderr(&again));
    let here = local.json(&["schedule", "run", "--workspace", "local/workspace/personal:same", "--schedule", "daily"]);
    assert!(here["session"].as_str().is_some_and(|id| id.starts_with("local/s-") && id.matches('/').count() == 1), "{here}");
    assert_eq!(remote.json(&["session", "list"])["sessions"].as_array().unwrap().len(), 1, "the remote still has only its own chat");
    let missing = local.run(&["schedule", "run", "--workspace", "box/workspace/nope", "--schedule", "daily"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_workflow_run() {
    let f = Scheduled::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let mornings = "name: Mornings\nnodes:\n  - { id: morning, type: cron, schedule: \"0 9 * * *\" }\n  - { id: triage, type: chat, workspace: personal:same, prompt: good morning }\nwires:\n  - { from: morning, to: triage }\n";
    for scratch in [local, remote] {
        let dir = scratch.path("config/plugins/personal/personal/workflows");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mornings.yaml"), mornings).unwrap();
        switch_jobs_on(scratch, &["workflow:personal:mornings"]);
    }
    let rows = || local.json(&["workflow", "list"])["sources"].as_array().unwrap().clone();
    wait_for("both machines to load the workflow", || rows().len() == 4);
    let row = |id: &str| rows().into_iter().find(|row| row["id"] == id).unwrap_or_else(|| panic!("no row {id}"));
    assert_eq!(row("box/personal:mornings/morning")["next"].as_array().map(Vec::len), Some(3), "a cron row lists its next due times");
    assert_eq!(row("box/personal:mornings/triage")["runs_now"], json!(true), "a chat node a cron feeds runs now");

    // A run claims its minute, so the conflict below needs both runs in one minute. The daemons read the same system clock as this test.
    wait_for_minute_room(Duration::from_secs(30));
    let there = local.json(&["workflow", "run", "box/personal:mornings", "triage"]);
    assert_eq!((there["machine"].as_str(), there["workflow"].as_str()), (Some(REMOTE), Some("box/personal:mornings")), "{there}");
    assert!(there["session"].as_str().is_some_and(|id| id.starts_with("box/")) && there["run_id"].as_str().is_some_and(|id| id.starts_with("box/")), "ids name the machine: {there}");
    let on_remote = remote.json(&["session", "list"]);
    let started = on_remote["sessions"].as_array().unwrap();
    assert_eq!((started.len(), started[0]["kind"].as_str(), started[0]["props"]["ktrlr.workflow"].as_str()), (1, Some("chat"), Some("personal:mornings/triage")), "{on_remote}");
    assert!(local.json(&["session", "list", "--machine", "local"])["sessions"].as_array().unwrap().is_empty(), "the local machine started nothing");

    let again = local.run(&["workflow", "run", "box/personal:mornings", "triage"]);
    assert_eq!(again.status.code(), Some(4), "a second run in the minute is a conflict: {}", stderr(&again));
    let here = local.json(&["workflow", "run", "personal:mornings", "triage"]);
    assert!(here["session"].as_str().is_some_and(|id| id.starts_with("local/s-")), "{here}");
    let source = local.run(&["workflow", "run", "box/personal:mornings", "morning"]);
    assert_eq!(source.status.code(), Some(2), "a cron node does not run: {}", stderr(&source));
    let missing = local.run(&["workflow", "run", "box/personal:mornings", "nope"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

/// A link that is down, and a cache that goes stale, say nothing about the machine's sessions: its pins stay, and stay after it comes back.
#[test]
fn a_machine_going_offline_keeps_its_pins() {
    let f = Fixture::new(State::Active, State::Active);
    f.machines.local.json(&["pin", "add", "session", SAME_ID, "--machine", REMOTE]);
    f.machines.local.json(&["pin", "add", "terminal", "t7", "--machine", REMOTE]);
    let pins = [pin(REMOTE, "session", SAME_ID), pin(REMOTE, "terminal", "t7")];

    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");
    f.machines.local.json(&["session", "list"]);
    assert_eq!(hub_pins(&f), pins);

    f.machines.local.json(&["machine", "connect", REMOTE]);
    f.machines.local.wait_for_link(REMOTE, "connected");
    f.machines.local.json(&["session", "list"]);
    assert_eq!(hub_pins(&f), pins, "a reconnect snapshot drops no pin either");
}

#[test]
fn two_machines_file_bytes() {
    let machines = Machines::new();
    machines.remote.write_file("logo.png", "\u{1}PNG");
    let path = machines.remote.path("logo.png").to_string_lossy().into_owned();
    machines.link(json!({}));
    let file = machines.local.json(&["file", "bytes", &path, "--machine", REMOTE]);
    assert_eq!((file["machine"].as_str(), file["mime"].as_str(), file["size"].as_u64(), file["data"].as_str()), (Some(REMOTE), Some("image/png"), Some(4), Some("AVBORw==")), "{file}");
    let missing = machines.local.run(&["file", "bytes", &common::missing_path("logo.png"), "--machine", REMOTE]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_file_watch() {
    let machines = Machines::new();
    machines.remote.write_file("plan.md", "first\n");
    let path = machines.remote.path("plan.md").to_string_lossy().into_owned();
    machines.link(json!({}));
    let (mut events, _) = subscribe_to(&machines.local, &["drive"]);
    let watched = machines.local.json(&["file", "watch", &path, "--machine", REMOTE]);
    assert_eq!((watched["machine"].as_str(), watched["path"].as_str()), (Some(REMOTE), Some(path.as_str())), "{watched}");
    assert!(watched["lease_secs"].as_u64().is_some_and(|secs| secs > 0), "{watched}");
    // FSEvents can report what happened just before a watch started; only events after the edit count.
    std::thread::sleep(Duration::from_millis(500));
    while events.next_line(Duration::from_millis(300), |line| line["params"]["type"] == "file.changed").is_some() {}
    machines.remote.write_file("plan.md", "second\n");
    let event = events.next_line(Duration::from_secs(10), |line| line["method"] == "event" && line["params"]["type"] == "file.changed").expect("file.changed from box");
    assert_eq!(event["params"]["data"], json!({ "machine": REMOTE, "path": path }), "{event}");
    let missing = machines.local.run(&["file", "watch", &common::missing_path("plan.md"), "--machine", REMOTE]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_file_list() {
    let machines = Machines::new();
    machines.remote.write_file("plan.md", "there\n");
    let folder = machines.remote.path("").to_string_lossy().into_owned();
    machines.link(json!({}));
    let listed = machines.local.json(&["file", "list", &folder, "--machine", REMOTE]);
    assert_eq!(listed["machine"].as_str(), Some(REMOTE), "{listed}");
    let names: Vec<&str> = listed["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"plan.md"), "{listed}");
    let missing = machines.local.run(&["file", "list", &common::missing_path("folder"), "--machine", REMOTE]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
    let unknown = machines.local.run(&["file", "list", &folder, "--machine", "nowhere"]);
    assert_ne!(unknown.status.code(), Some(0), "an unknown machine must not list here");
}

#[test]
fn two_machines_file_read() {
    let machines = Machines::new();
    machines.remote.write_file("plan.md", "---\ntitle: Box plan\n---\nthere\n");
    let path = machines.remote.path("plan.md").to_string_lossy().into_owned();
    machines.link(json!({}));
    let read = machines.local.json(&["file", "read", &path, "--machine", REMOTE]);
    assert_eq!((read["machine"].as_str(), read["kind"].as_str(), read["title"].as_str(), read["body"].as_str()), (Some(REMOTE), Some("markdown"), Some("Box plan"), Some("there\n")), "{read}");
    assert_eq!(read["path"], path.as_str());
    let missing = machines.local.run(&["file", "read", &common::missing_path("file.md"), "--machine", REMOTE]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
    let unknown = machines.local.run(&["file", "read", &path, "--machine", "nowhere"]);
    assert_ne!(unknown.status.code(), Some(0), "an unknown machine must not read here");
}

/// Both machines hold `orc/lane` with different values; the hub is linked.
fn kv_machines() -> Machines {
    let machines = Machines::new();
    machines.local.json(&["kv", "set", "orc", "lane", r#""here""#]);
    machines.remote.json(&["kv", "set", "orc", "lane", r#""there""#]);
    machines.link(json!({}));
    machines
}

#[test]
fn two_machines_kv_get() {
    let machines = kv_machines();
    let there = machines.local.json(&["kv", "get", "orc", "lane", "--machine", REMOTE]);
    assert_eq!((there["value"].as_str(), there["machine"].as_str()), (Some("there"), Some(REMOTE)), "{there}");
    assert_eq!(machines.local.json(&["kv", "get", "orc", "lane"])["value"], "here");
}

#[test]
fn two_machines_kv_set() {
    let machines = kv_machines();
    let set = machines.local.json(&["kv", "set", "orc", "lane", r#"{"owner": "a"}"#, "--version", "1", "--machine", REMOTE]);
    assert_eq!((set["version"].as_u64(), set["machine"].as_str()), (Some(2), Some(REMOTE)), "{set}");
    let stale = machines.local.run(&["kv", "set", "orc", "lane", r#""b""#, "--version", "1", "--machine", REMOTE]);
    assert_ne!(stale.status.code(), Some(0), "a compare-and-set with a stale version is refused on the machine");
    assert_eq!(machines.remote.json(&["kv", "get", "orc", "lane"])["value"], json!({"owner": "a"}));
    assert_eq!(machines.local.json(&["kv", "get", "orc", "lane"])["value"], "here", "the local record does not change");
}

#[test]
fn two_machines_kv_delete() {
    let machines = kv_machines();
    let deleted = machines.local.json(&["kv", "delete", "orc", "lane", "--machine", REMOTE]);
    assert_eq!((deleted["value"].clone(), deleted["version"].as_u64()), (Value::Null, Some(2)), "{deleted}");
    assert_eq!(machines.remote.json(&["kv", "get", "orc", "lane"])["value"], Value::Null);
    assert_eq!(machines.local.json(&["kv", "get", "orc", "lane"])["value"], "here");
}

#[test]
fn two_machines_kv_list() {
    let machines = kv_machines();
    machines.remote.json(&["kv", "set", "orc", "lane2", "2"]);
    let listed = machines.local.json(&["kv", "list", "orc", "--machine", REMOTE]);
    let rows: Vec<(&str, &str)> = listed["entries"].as_array().unwrap().iter().map(|e| (e["key"].as_str().unwrap(), e["machine"].as_str().unwrap())).collect();
    assert_eq!(rows, [("lane", REMOTE), ("lane2", REMOTE)], "{listed}");
    assert_eq!(machines.local.json(&["kv", "list", "orc"])["entries"].as_array().unwrap().len(), 1);
}

/// The key a phone would make: 32 zero bytes in base64.
const PHONE_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// A hub linked to `box`, with phone `d1` registered on `box` through it at the relay address answered.
fn push_machines() -> (Machines, String) {
    let machines = Machines::new();
    machines.link(json!({}));
    let relay = machines.local.json(&["push", "list", "--machine", REMOTE])["relay"].as_str().unwrap().to_owned();
    let made = machines.local.json(&["push", "register", "--machine", REMOTE, "--device", "d1", "--name", "Phone", "--handle", "h1", "--relay", &relay, "--key", PHONE_KEY]);
    assert_eq!((made["machine"].as_str(), made["device"].as_str()), (Some(REMOTE), Some("d1")), "{made}");
    (machines, relay)
}

fn phones(scratch: &Scratch) -> usize {
    scratch.json(&["push", "list", "--machine", "local"])["phones"].as_array().unwrap().len()
}

#[test]
fn two_machines_push_register() {
    let (machines, _) = push_machines();
    assert_eq!((phones(&machines.remote), phones(&machines.local)), (1, 0), "the phone is box's");
}

#[test]
fn two_machines_push_unregister() {
    let (machines, _) = push_machines();
    let gone = machines.local.json(&["push", "unregister", "d1", "--machine", REMOTE]);
    assert_eq!((gone["machine"].as_str(), gone["removed"].as_bool()), (Some(REMOTE), Some(true)), "{gone}");
    assert_eq!(phones(&machines.remote), 0);
}

#[test]
fn two_machines_push_list() {
    let (machines, relay) = push_machines();
    let listed = machines.local.json(&["push", "list", "--machine", REMOTE]);
    assert_eq!((listed["machine"].as_str(), listed["relay"].as_str(), listed["phones"][0]["machine"].as_str()), (Some(REMOTE), Some(relay.as_str()), Some(REMOTE)), "{listed}");
    assert!(machines.local.json(&["push", "list"])["phones"].as_array().unwrap().is_empty());
}

#[test]
fn two_machines_push_test() {
    let machines = Machines::new();
    // Push is off on box alone, so its answer shows that box was asked and no network is used.
    machines.remote.write_daemon_json(&json!({"push": {"relay": ""}}));
    machines.link(json!({}));
    machines.local.json(&["push", "register", "--machine", REMOTE, "--device", "d1", "--name", "Phone", "--handle", "h1", "--relay", "https://relay.example", "--key", PHONE_KEY]);
    let answer = machines.local.json(&["push", "test", "d1", "--machine", REMOTE]);
    assert_eq!((answer["machine"].as_str(), answer["sent"].as_bool()), (Some(REMOTE), Some(false)), "{answer}");
    assert!(answer["message"].as_str().unwrap().contains("push is off"), "{answer}");
}

#[test]
fn two_machines_session_prune() {
    let f = Fixture::new(State::Recycled, State::Recycled);
    let pruned = f.machines.local.json(&["session", "prune", "--older-than", "0s", "--machine", REMOTE]);
    assert_eq!(pruned["deleted"], json!(["box/s-same0001"]), "{pruned}");
    assert_ne!(f.machines.remote.run(&["session", "show", SAME_ID]).status.code(), Some(0), "gone on box");
    assert_eq!(f.here()["state"], "recycled", "the local session with the same id stays");
}

#[test]
fn two_machines_task_prune() {
    let machines = Machines::new();
    machines.local.seed_tasks("Same title", Status::Done);
    machines.remote.seed_tasks("Same title", Status::Done);
    machines.link(json!({}));
    let pruned = machines.local.json(&["task", "prune", "--older-than", "0s", "--machine", REMOTE]);
    assert_eq!(pruned["deleted"], json!(["box/t-same0001"]), "the open epic stays: {pruned}");
    assert_ne!(machines.remote.run(&["task", "show", "t-same0001"]).status.code(), Some(0), "gone on box");
    assert_eq!(machines.local.json(&["task", "show", "t-same0001"])["task"]["status"], "done", "the local task with the same id stays");
}

fn group_machines() -> Machines {
    let machines = Machines::new();
    machines.local.json(&["task", "group", "set", "stage", "todo:To do", "doing", "done"]);
    machines.remote.json(&["task", "group", "set", "stage", "done", "review", "todo"]);
    machines.remote.json(&["task", "group", "set", "area", "ui", "api"]);
    machines.link(json!({}));
    machines
}

fn values(group: &Value) -> Vec<&str> {
    group["values"].as_array().unwrap().iter().map(|v| v["value"].as_str().unwrap()).collect()
}

#[test]
fn two_machines_task_group_set() {
    let machines = group_machines();
    let set = machines.local.json(&["task", "group", "set", "stage", "a", "b:Bee", "--machine", REMOTE]);
    assert_eq!((set["machine"].as_str(), set["namespace"].as_str()), (Some(REMOTE), Some("stage")), "{set}");
    let there = machines.remote.json(&["task", "group", "list"]);
    let stage = there["groups"].as_array().unwrap().iter().find(|g| g["namespace"] == "stage").unwrap();
    assert_eq!(values(stage), ["a", "b"], "box's record is replaced whole: {there}");
    let here = machines.local.json(&["task", "group", "list", "--machine", "local"]);
    assert_eq!(values(&here["groups"][0]), ["todo", "doing", "done"], "the local record does not change: {here}");
}

#[test]
fn two_machines_task_group_delete() {
    let machines = group_machines();
    let deleted = machines.local.json(&["task", "group", "delete", "stage", "--machine", REMOTE]);
    assert_eq!((deleted["machine"].as_str(), deleted["namespace"].as_str()), (Some(REMOTE), Some("stage")), "{deleted}");
    let there = machines.remote.json(&["task", "group", "list"]);
    assert_eq!(there["groups"].as_array().unwrap().iter().map(|g| g["namespace"].as_str().unwrap()).collect::<Vec<_>>(), ["area"], "{there}");
    let here = machines.local.json(&["task", "group", "list", "--machine", "local"]);
    assert_eq!(here["groups"].as_array().unwrap().len(), 1, "the local stage stays: {here}");
    let again = machines.local.run(&["task", "group", "delete", "stage", "--machine", REMOTE]);
    assert_eq!(again.status.code(), Some(3), "a namespace box does not declare is not_found: {}", stderr(&again));
}

#[test]
fn two_machines_task_group_list() {
    let machines = group_machines();
    let listed = machines.local.json(&["task", "group", "list"]);
    let groups = listed["groups"].as_array().unwrap();
    assert_eq!(groups.iter().map(|g| g["namespace"].as_str().unwrap()).collect::<Vec<_>>(), ["area", "stage"], "{listed}");
    assert_eq!((values(&groups[0]), groups[0]["machines"].clone()), (vec!["ui", "api"], json!([REMOTE])), "one machine declares it: its order stands: {listed}");
    assert_eq!(values(&groups[1]), ["todo", "doing", "done", "review"], "local wins, box's extra value follows: {listed}");
    assert_eq!(groups[1]["machines"], json!(["local", REMOTE]), "{listed}");
    assert_eq!(groups[1]["values"][0]["label"], "To do", "{listed}");
    let machines_asked: Vec<(&str, &str)> = listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(machines_asked, [("local", "connected"), (REMOTE, "connected")], "{listed}");
    let only_box = machines.local.json(&["task", "group", "list", "--machine", REMOTE]);
    assert_eq!(values(&only_box["groups"][1]), ["done", "review", "todo"], "a machine filter shows that machine's own order: {only_box}");
}

#[test]
fn a_wait_on_a_machine_that_goes_offline_answers_at_once_and_says_so() {
    let f = Fixture::new(State::Active, State::Active);
    let started = Instant::now();
    let waited = std::thread::scope(|scope| {
        let waiter = scope.spawn(|| f.machines.local.json(&["session", "wait", &Fixture::qualified(), "--until", "done", "--timeout", "60"]));
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
        waiter.join().unwrap()
    });
    assert!(started.elapsed() < Duration::from_secs(30), "the wait must not run to its timeout: {:?}", started.elapsed());
    assert_eq!((waited["offline"].clone(), waited["timed_out"].as_bool(), waited["matched"].clone()), (json!([REMOTE]), Some(false), json!([])), "{waited}");
}

#[test]
fn a_wait_on_a_machine_that_is_already_offline_answers_at_once_with_the_other_sessions() {
    let f = Fixture::new(State::Active, State::Active);
    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");
    let started = Instant::now();
    let waited = f.machines.local.json(&["session", "wait", &Fixture::qualified(), &format!("local/{SAME_ID}"), "--until", "done", "--timeout", "60"]);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert_eq!((waited["offline"].clone(), waited["timed_out"].as_bool()), (json!([REMOTE]), Some(false)), "{waited}");
    let ids: Vec<&str> = waited["sessions"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["local/s-same0001"], "the local session is still answered");
}

/// t-yelit0h4: the machine still runs a daemon an older ktrl started. The link
/// (after machine.add, a reconnect or machine.update alike) runs this build's
/// `ktrl daemon stdio` there, which stops the old daemon and starts its own, so
/// the hub meets this version and not the old one.
#[test]
fn a_link_replaces_an_older_daemon_on_the_machine() {
    let m = Machines::new();
    let socket = m.remote.dir.path().join("s.sock");
    let listener = ktrlr_daemon::Listener::bind(&socket).unwrap();
    let old = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            let mut out = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "hello" => json!({"generation": 1, "version": "0.0.1", "methods": [], "features": []}),
                    "daemon.stop" => {
                        writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": request["id"], "result": {}})).unwrap();
                        std::fs::remove_file(&socket).unwrap();
                        return true;
                    }
                    _ => json!({}),
                };
                writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})).unwrap();
            }
        }
        false
    });
    m.link(json!({}));
    assert!(old.join().unwrap(), "the old daemon got daemon.stop");
    let listed = m.local.json(&["machine", "list"]);
    let remote = listed["machines"].as_array().unwrap().iter().find(|machine| machine["name"] == REMOTE).unwrap();
    assert_eq!(remote["version"], ktrlr_client::VERSION, "{listed}");
}

/// t-94ks92vi: the app prompts to update the machines `machine.list` marks outdated. t-roqixcfe: only an older ktrl is
/// outdated; a newer one is not, since updating it from here would install an older ktrl.
#[test]
fn a_machine_on_this_or_a_newer_ktrl_version_is_not_outdated() {
    let outdated = |scratch: &Scratch| -> Vec<(String, bool)> {
        let listed = scratch.json(&["machine", "list"]);
        listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap().to_owned(), m["outdated"].as_bool().unwrap())).collect()
    };
    let m = Machines::new();
    m.link(json!({}));
    m.local.wait_for_link(REMOTE, "connected");
    assert_eq!(outdated(&m.local), [("local".to_owned(), false), (REMOTE.to_owned(), false)]);

    let local = Scratch::new();
    local.link_to(REMOTE, &silent_remote(&local), json!({}));
    local.wait_for_link(REMOTE, "connected");
    assert_eq!(outdated(&local), [("local".to_owned(), false), (REMOTE.to_owned(), false)], "a connected 9.9.9 is newer than this hub");
    let listed = local.json(&["machine", "list"]);
    assert!(listed["machines"].as_array().unwrap().iter().any(|m| m["name"] == REMOTE && m["skew"] == "newer"), "{listed}");
}

// ---- ports forwarded from a machine (t-eceueieg) ---------------------------------

/// A TCP echo server on this computer: with the fake ssh it plays a port on the machine's localhost.
fn echo_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut out = stream.try_clone().unwrap();
                let _ = std::io::copy(&mut &stream, &mut out);
            });
        }
    });
    port
}

fn echoes(local_port: u64) -> bool {
    use std::io::{Read, Write};
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", local_port as u16)) else { return false };
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    if stream.write_all(b"ping").is_err() {
        return false;
    }
    let mut answer = [0u8; 4];
    stream.read_exact(&mut answer).is_ok() && &answer == b"ping"
}

fn forwarded(m: &Machines, port: u16) -> Value {
    m.local.json(&["port", "forward", REMOTE, &port.to_string()])
}

#[test]
fn two_machines_port_forward() {
    let m = Machines::new();
    m.link(json!({}));
    let port = echo_server();
    let forward = forwarded(&m, port);
    let local_port = forward["local_port"].as_u64().unwrap();
    assert_eq!((forward["machine"].as_str(), forward["port"].as_u64()), (Some(REMOTE), Some(u64::from(port))), "{forward}");
    assert_ne!(local_port, u64::from(port), "the machine's number is taken here (by the echo server), so another one: {forward}");
    assert_eq!(forward["url"], format!("http://127.0.0.1:{local_port}"));
    assert!(echoes(local_port), "a connection here reaches the port there");
    let calls = m.local.dir.path().join("ssh-calls.log");
    let log = std::fs::read_to_string(&calls).unwrap();
    assert!(log.contains(&format!("-L 127.0.0.1:{local_port}:localhost:{port} -- {REMOTE}.example")), "ssh to core's target for the machine: {log}");

    let again = forwarded(&m, port);
    assert_eq!(again["local_port"].as_u64(), Some(local_port), "a live forward answers as it is");
    assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1, "and runs no second ssh");

    let here = m.local.run(&["port", "forward", "local", "3000"]);
    assert_ne!(here.status.code(), Some(0), "a port on this computer needs no forward");
    let nowhere = m.local.run(&["port", "forward", "nowhere", "3000"]);
    assert_ne!(nowhere.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&nowhere.stderr).contains("nowhere"), "{}", String::from_utf8_lossy(&nowhere.stderr));
}

#[test]
fn a_forward_whose_ssh_cannot_log_in_says_why_and_leaves_nothing() {
    let local = Scratch::new();
    local.link_to("refuser", &silent_remote(&local), json!({}));
    // A forward waits only 3 s for the daemon's first read of core's list, which a loaded machine can take longer than.
    wait_for("core's list to name refuser", || local.json(&["machine", "list"])["machines"].as_array().unwrap().iter().any(|m| m["name"] == "refuser"));
    let failed = local.run(&["port", "forward", "refuser", "3000"]);
    assert_ne!(failed.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("Permission denied"), "ssh's own words: {}", String::from_utf8_lossy(&failed.stderr));
    assert_eq!(local.json(&["port", "list"])["forwards"], json!([]));
}

/// The forward's ssh is the daemon's child: a stopped daemon must not leave it behind, listening, with ppid 1.
// Ending the forward ssh on Windows (TerminateProcess) is t-f46si8hg; the check below uses kill(0).
#[cfg(unix)]
#[test]
fn a_stopped_daemon_leaves_no_forward_ssh() {
    let m = Machines::new();
    m.link(json!({}));
    let local_port = forwarded(&m, echo_server())["local_port"].as_u64().unwrap();
    let pids = std::fs::read_to_string(m.local.path("ssh-pids.log")).unwrap();
    let pid: libc::pid_t = pids.trim().parse().unwrap();
    let stopped = m.local.run(&["daemon", "stop"]);
    assert_eq!(stopped.status.code(), Some(0), "{}", String::from_utf8_lossy(&stopped.stderr));
    // SAFETY: signal 0 only checks that the process exists.
    wait_for("ssh to end with its daemon", || unsafe { libc::kill(pid, 0) } != 0);
    assert!(!echoes(local_port), "nothing listens here once the daemon stopped");
}

/// A daemon killed with no chance to stop its forwards leaves their ssh running; the next daemon ends it.
#[cfg(unix)]
#[test]
fn a_daemon_after_a_crash_ends_the_forward_ssh_the_crashed_one_left() {
    let m = Machines::new();
    m.link(json!({}));
    let local_port = forwarded(&m, echo_server())["local_port"].as_u64().unwrap();
    let ssh: libc::pid_t = std::fs::read_to_string(m.local.path("ssh-pids.log")).unwrap().trim().parse().unwrap();
    let daemon = m.local.json(&["daemon", "status"])["pid"].as_i64().unwrap() as libc::pid_t;
    // SAFETY: the pids are this test's daemon and its ssh; signal 0 only checks that a process exists.
    unsafe { libc::kill(daemon, libc::SIGKILL) };
    wait_for("the daemon to die", || unsafe { libc::kill(daemon, 0) } != 0);
    assert!(unsafe { libc::kill(ssh, 0) } == 0 && echoes(local_port), "the crash left the forward running");
    assert_eq!(m.local.json(&["port", "list"])["forwards"], json!([]), "a new daemon starts with no forwards");
    wait_for("the new daemon to end the ssh left behind", || unsafe { libc::kill(ssh, 0) } != 0);
    assert!(!echoes(local_port));
}

#[test]
fn two_machines_port_list() {
    let m = Machines::new();
    m.link(json!({}));
    let (a, b) = (echo_server(), echo_server());
    forwarded(&m, a);
    forwarded(&m, b);
    let listed = m.local.json(&["port", "list", "--machine", REMOTE]);
    let mut ports: Vec<u64> = listed["forwards"].as_array().unwrap().iter().map(|f| f["port"].as_u64().unwrap()).collect();
    ports.sort_unstable();
    let mut want = vec![u64::from(a), u64::from(b)];
    want.sort_unstable();
    assert_eq!(ports, want, "{listed}");
    assert_eq!(m.local.json(&["port", "list", "--machine", "elsewhere"])["forwards"], json!([]));
    assert_eq!(m.local.json(&["port", "list"])["forwards"].as_array().unwrap().len(), 2);
    assert_eq!(m.remote.json(&["port", "list"])["forwards"], json!([]), "the forward lives on the hub, not on the machine");
}

#[test]
fn two_machines_port_close() {
    let m = Machines::new();
    m.link(json!({}));
    let port = echo_server();
    let local_port = forwarded(&m, port)["local_port"].as_u64().unwrap();
    let closed = m.local.json(&["port", "close", REMOTE, &port.to_string()]);
    assert_eq!(closed["closed"], true, "{closed}");
    assert!(!echoes(local_port), "nothing listens here once it is closed");
    assert_eq!(m.local.json(&["port", "list"])["forwards"], json!([]));
    assert_eq!(m.local.json(&["port", "close", REMOTE, &port.to_string()])["closed"], false);
}

fn port_list(m: &Machines) -> Vec<Value> {
    m.local.json(&["port", "list"])["forwards"].as_array().unwrap().clone()
}

fn listed(m: &Machines, port: u16) -> Option<Value> {
    port_list(m).into_iter().find(|f| f["port"] == port)
}

#[test]
fn a_forward_closes_when_its_session_recycles_and_one_by_hand_stays() {
    let f = Fixture::new(State::Active, State::Stopped);
    let m = &f.machines;
    let (by_hand, owned) = (echo_server(), echo_server());
    let kept = forwarded(m, by_hand)["local_port"].as_u64().unwrap();
    let opened = m.local.json(&["port", "forward", REMOTE, &owned.to_string(), "--session", &Fixture::qualified()]);
    assert_eq!(opened["sessions"], json!([Fixture::qualified()]), "{opened}");
    assert!(listed(m, owned).is_some_and(|f| f["sessions"] == json!([Fixture::qualified()])), "port.list names the session: {:?}", port_list(m));
    let local_port = opened["local_port"].as_u64().unwrap();
    assert!(echoes(local_port));

    m.local.json(&["session", "recycle", &Fixture::qualified()]);
    wait_for("the recycled session's forward to close", || listed(m, owned).is_none());
    assert!(!echoes(local_port), "nothing listens here once its session recycled");
    assert!(listed(m, by_hand).is_some_and(|f| f.get("sessions").is_none()), "{:?}", port_list(m));
    assert!(echoes(kept), "a forward opened by hand stays");
}

#[test]
fn a_forward_two_sessions_asked_for_closes_when_the_last_is_deleted() {
    let f = Fixture::new(State::Active, State::Stopped);
    let m = &f.machines;
    let port = echo_server();
    let here = format!("local/{SAME_ID}");
    let local_port = m.local.json(&["port", "forward", REMOTE, &port.to_string(), "--session", &Fixture::qualified()])["local_port"].as_u64().unwrap();
    let shared = m.local.json(&["port", "forward", REMOTE, &port.to_string(), "--session", SAME_ID]);
    assert_eq!(shared["local_port"].as_u64(), Some(local_port), "{shared}");
    assert_eq!(shared["sessions"], json!([Fixture::qualified(), here]), "a bare id is this computer's session: {shared}");

    m.local.json(&["session", "recycle", &Fixture::qualified()]);
    wait_for("the recycled session to leave the forward", || listed(m, port).is_some_and(|f| f["sessions"] == json!([here])));
    assert!(echoes(local_port), "the other session still holds it");

    m.local.json(&["session", "delete", &here, "--force"]);
    wait_for("the deleted session's forward to close", || listed(m, port).is_none());
    assert!(!echoes(local_port), "nothing listens here once its last session is gone");
}

#[test]
fn a_forward_by_hand_outlasts_a_session_that_also_asked_for_it() {
    let f = Fixture::new(State::Active, State::Stopped);
    let m = &f.machines;
    let port = echo_server();
    m.local.json(&["port", "forward", REMOTE, &port.to_string(), "--session", &Fixture::qualified()]);
    let local_port = forwarded(m, port)["local_port"].as_u64().unwrap();
    assert!(listed(m, port).is_some_and(|f| f.get("sessions").is_none()), "a call by hand makes it a forward by hand: {:?}", port_list(m));
    m.local.json(&["session", "recycle", &Fixture::qualified()]);
    // Something to wait on that follows the recycle's event through the hub: the remote session's new state there.
    wait_for("the hub to see the recycle", || f.machines.local.json(&["session", "show", &Fixture::qualified()])["state"] == "recycled");
    assert!(echoes(local_port), "{:?}", port_list(m));
}

#[test]
fn two_machines_port_listening() {
    let m = Machines::new();
    m.link(json!({}));
    let port = echo_server();
    if cfg!(windows) {
        // port.listening has no Windows reader yet: the remote's refusal still has to come back through the hub.
        let refused = m.local.run(&["port", "listening", "--machine", REMOTE]);
        assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("Linux and macOS only"), "{refused:?}");
        return;
    }
    // Both daemons run on this computer as this user, so the remote's probe finds this test's own listener.
    let listening = m.local.json(&["port", "listening", "--machine", REMOTE]);
    assert_eq!(listening["machine"], REMOTE, "{listening}");
    let found = listening["ports"].as_array().unwrap().iter().find(|p| p["port"] == port).cloned();
    let found = found.unwrap_or_else(|| panic!("port {port} is listed: {listening}"));
    assert_eq!((found["pid"].as_u64(), found["address"].as_str()), (Some(u64::from(std::process::id())), Some("127.0.0.1")), "{found}");
}

// ---- inbox and workflows -----------------------------------------------------

/// A GIF of one pixel.
const DOT_GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

//
// Every machine runs its own inboxes and workflows. Both hold the workflow `work`, its inbox `in-same0001` and an item with the id `i-same0001` for the
// same pull request, with different titles. Each runs a stub `gh` that answers its own title, so no daemon polls GitHub.

const WORKFLOW: &str = "name: Work\nnodes:\n  - {id: prs, type: github, query: \"is:open is:pr author:@me\"}\n  - {id: mine, type: deliver, inbox: in-same0001}\nwires:\n  - {from: prs, to: mine}\n";

fn pr_answer(prs: &[(u32, &str)]) -> String {
    let nodes: Vec<Value> = prs
        .iter()
        .map(|(num, title)| json!({"__typename": "PullRequest", "number": num, "title": title, "url": format!("https://github.com/acme/app/pull/{num}"), "state": "OPEN", "isDraft": false, "updatedAt": format!("2026-12-05T10:0{num}:00Z"),
            "additions": 1, "deletions": 0, "headRefName": "feat", "reviewDecision": "APPROVED", "author": {"login": "hay"}, "repository": {"nameWithOwner": "acme/app"}, "labels": {"nodes": []}, "commits": {"nodes": []}}))
        .collect();
    let page = json!({"pageInfo": {"endCursor": null, "hasNextPage": false}, "nodes": nodes});
    json!({"data": {"s0": page, "s1": page}}).to_string()
}

/// Writes the workflow, the stub `gh`, the inbox `in-same0001` and the stored item `i-same0001` before the daemon of `scratch` starts.
fn seed_inbox(scratch: &Scratch, title: &str) {
    let answer = pr_answer(&[(7, title)]);
    scratch.install_gh(&answer);
    std::fs::create_dir_all(scratch.path("config/plugins/personal/personal/workflows")).unwrap();
    scratch.write_file("config/plugins/personal/personal/workflows/work.yaml", WORKFLOW);
    switch_jobs_on(scratch, &["workflow:personal:work"]);
    std::fs::create_dir_all(scratch.path("data")).unwrap();
    let database = scratch.path("data/inbox.db");
    {
        let mut store = inbox::InboxStore::open(&database).unwrap();
        let made = store.create_inbox("My PRs", None, 1).unwrap();
        let root: Value = serde_json::from_str(&answer).unwrap();
        let seen = inbox::github::parse_nodes(root["data"]["s0"]["nodes"].as_array().unwrap());
        // The `updatedAt` of the answer, so the first poll changes nothing.
        let updated_at = 1_796_465_220_000;
        let card = inbox::card::Card::from_message(&seen[0]);
        let pull = inbox::Observation { key_kind: "github".into(), key_scope: "github.com".into(), key_id: "acme/app#7".into(), updated_at, card };
        let (id, _) = store.upsert(&pull, 1).unwrap();
        store.replace_source("personal:work/prs", std::slice::from_ref(&made.id), &[id], &[]).unwrap();
    }
    // Ids are random, and the point is two machines that hold the same one.
    let db = rusqlite::Connection::open(&database).unwrap();
    // The keys hold again once every row below is renamed; SQLite has no deferred ON UPDATE for them.
    db.pragma_update(None, "foreign_keys", false).unwrap();
    db.execute("UPDATE items SET id = 'i-same0001'", []).unwrap();
    db.execute("UPDATE memberships SET item_id = 'i-same0001', inbox = 'in-same0001'", []).unwrap();
    db.execute("UPDATE item_events SET item_id = 'i-same0001'", []).unwrap();
    db.execute("UPDATE inboxes SET id = 'in-same0001'", []).unwrap();
}

fn inbox_machines() -> Machines {
    let machines = Machines::new();
    seed_inbox(&machines.local, "Local PR");
    seed_inbox(&machines.remote, "Box PR");
    machines.link(json!({}));
    // Each daemon has settled its first poll, so no poll of the seeded workflow is still to come. gh's log only says
    // a poll began: its answer can land after a test has archived the item or asked for a refresh.
    test_support::poll("both daemons to settle their first poll", Duration::from_millis(200), || (polled_once(&machines.local) && polled_once(&machines.remote)).then_some(()));
    machines
}

fn polled_once(scratch: &Scratch) -> bool {
    let listed = scratch.json(&["workflow", "list", "--machine", "local"]);
    listed["sources"].as_array().is_some_and(|rows| rows.iter().any(|row| row["kind"] == "github" && row["last_poll_at"].is_i64()))
}

fn item_titles(listed: &Value) -> Vec<&str> {
    listed["items"].as_array().unwrap().iter().map(|item| item["title"].as_str().unwrap()).collect()
}

#[test]
fn two_machines_inbox_items_carry_the_tags_of_the_machine_that_keeps_them() {
    let machines = inbox_machines();
    machines.remote.json(&["tag", "set", "repo", "acme/app", "--tag", "project/box"]);
    machines.local.json(&["tag", "set", "repo", "acme/app", "--tag", "project/here"]);
    machines.local.json(&["tag", "set", "inbox", "box/in-same0001", "--tag", "work"]);
    let there = machines.local.json(&["inbox", "item", "list", "box/in-same0001"]);
    assert_eq!(there["items"][0]["tags"], json!(["work", "project/box"]), "box's inbox and box's repo tags: {there}");
    let here = machines.local.json(&["inbox", "item", "list", "in-same0001"]);
    assert_eq!(here["items"][0]["tags"], json!(["project/here"]), "{here}");
}

#[test]
fn two_machines_inbox_list() {
    let machines = inbox_machines();
    let all = machines.local.json(&["inbox", "list"]);
    assert_eq!(
        all["inboxes"],
        json!([
            {"id": "local/in-same0001", "machine": "local", "title": "My PRs", "folder": null, "position": 0, "unread": 1, "open": 1, "notify": "urgent", "cards": "full", "tags": [], "folder_tags": []},
            {"id": "box/in-same0001", "machine": REMOTE, "title": "My PRs", "folder": null, "position": 0, "unread": 1, "open": 1, "notify": "urgent", "cards": "full", "tags": [], "folder_tags": []}
        ])
    );
    let states: Vec<(&str, &str)> = all["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(states, [("local", "connected"), (REMOTE, "connected")], "{all}");

    let there = machines.local.json(&["inbox", "list", "--machine", REMOTE]);
    assert_eq!(there["inboxes"].as_array().unwrap().len(), 1, "{there}");
    assert_eq!(there["inboxes"][0]["id"], "box/in-same0001");
    let here = machines.local.json(&["inbox", "list", "--machine", "local"]);
    assert_eq!(here["inboxes"][0]["id"], "local/in-same0001", "{here}");

    let own = machines.remote.json(&["inbox", "list"]);
    assert_eq!((own["inboxes"][0]["id"].as_str(), own["machines"][0]["name"].as_str()), (Some("local/in-same0001"), Some("local")), "the remote lists only its own: {own}");
    assert_eq!(own["inboxes"].as_array().unwrap().len(), 1);

    let unknown = machines.local.run(&["inbox", "list", "--machine", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_inbox_list_shows_an_offline_machine_without_rows() {
    let machines = inbox_machines();
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": ["/nonexistent/ktrl"]}}, "link": {"list_ms": 15_000}}));
    wait_for("box to show offline with no rows", || {
        let all = machines.local.json(&["inbox", "list"]);
        let box_status = all["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).cloned();
        box_status.is_some_and(|status| status["state"] != "connected") && all["inboxes"].as_array().unwrap().iter().all(|row| row["machine"] == "local")
    });
}

#[test]
fn two_machines_workflow_list() {
    let machines = inbox_machines();
    let all = machines.local.json(&["workflow", "list"]);
    assert_eq!(
        all["workflows"],
        json!([{"id": "local/personal:work", "machine": "local", "title": "Work", "error": null, "job": "workflow:personal:work", "on": true, "new": false, "tags": []}, {"id": "box/personal:work", "machine": REMOTE, "title": "Work", "error": null, "job": "workflow:personal:work", "on": true, "new": false, "tags": []}]),
        "{all}"
    );
    let sources: Vec<(&str, &str, &str)> =
        all["sources"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap(), row["machine"].as_str().unwrap(), row["kind"].as_str().unwrap())).collect();
    assert_eq!(
        sources,
        [("local/personal:work/prs", "local", "github"), ("local/personal:work/mine", "local", "deliver"), ("box/personal:work/prs", REMOTE, "github"), ("box/personal:work/mine", REMOTE, "deliver")],
        "{all}"
    );

    let there = machines.local.json(&["workflow", "list", "--machine", REMOTE]);
    assert_eq!(there["workflows"].as_array().unwrap().len(), 1, "{there}");
    assert_eq!(there["workflows"][0]["id"], "box/personal:work");
    let own = machines.remote.json(&["workflow", "list"]);
    assert_eq!(own["workflows"][0]["id"], "local/personal:work", "the remote lists only its own: {own}");
    let unknown = machines.local.run(&["workflow", "list", "--machine", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_inbox_item_list() {
    let machines = inbox_machines();
    let there = machines.local.json(&["inbox", "item", "list", "box/in-same0001"]);
    assert_eq!((item_titles(&there), there["machine"].as_str(), there["inbox"].as_str()), (vec!["Box PR"], Some(REMOTE), Some("box/in-same0001")), "{there}");
    let by_flag = machines.local.json(&["inbox", "item", "list", "in-same0001", "--machine", REMOTE]);
    assert_eq!((item_titles(&by_flag), by_flag["inbox"].as_str()), (vec!["Box PR"], Some("box/in-same0001")), "{by_flag}");
    let here = machines.local.json(&["inbox", "item", "list", "in-same0001"]);
    assert_eq!((item_titles(&here), here["items"][0]["id"].as_str(), here["inbox"].as_str()), (vec!["Local PR"], Some("local/i-same0001"), Some("local/in-same0001")), "a bare id is local: {here}");
    let named = machines.local.json(&["inbox", "item", "list", "local/in-same0001"]);
    assert_eq!(item_titles(&named), ["Local PR"]);
    assert_eq!(item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])), ["Box PR"]);

    let clash = machines.local.run(&["inbox", "item", "list", "box/in-same0001", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    let missing = machines.local.run(&["inbox", "item", "list", "box/in-none0000"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_inbox_item_show() {
    let machines = inbox_machines();
    let by_id = machines.local.json(&["inbox", "item", "show", "box/i-same0001"]);
    assert_eq!(
        (by_id["id"].as_str(), by_id["machine"].as_str(), by_id["title"].as_str(), by_id["inboxes"].clone()),
        (Some("box/i-same0001"), Some(REMOTE), Some("Box PR"), json!(["box/in-same0001"])),
        "{by_id}"
    );
    let by_flag = machines.local.json(&["inbox", "item", "show", "i-same0001", "--machine", REMOTE]);
    assert_eq!((by_flag["id"].as_str(), by_flag["title"].as_str()), (Some("box/i-same0001"), Some("Box PR")), "{by_flag}");
    let here = machines.local.json(&["inbox", "item", "show", "local/i-same0001"]);
    assert_eq!((here["id"].as_str(), here["title"].as_str(), here["inboxes"].clone()), (Some("local/i-same0001"), Some("Local PR"), json!(["local/in-same0001"])), "{here}");
    assert_eq!(machines.local.json(&["inbox", "item", "show", "i-same0001"])["title"], "Local PR", "a bare id is local");

    let clash = machines.local.run(&["inbox", "item", "show", "box/i-same0001", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    let missing = machines.local.run(&["inbox", "item", "show", "box/i-nothere0"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_inbox_seen() {
    let machines = inbox_machines();
    let (mut events, snapshot) = subscribe_to(&machines.local, &["inbox"]);
    assert_eq!(snapshot["result"]["snapshot"]["inbox"], json!([{"machine": "local", "inbox": "local/in-same0001", "unread": 1, "open": 1}]), "{snapshot}");
    let box_snapshot = events.next_line(Duration::from_secs(10), |line| line["method"] == "snapshot").expect("a snapshot for box");
    assert_eq!(box_snapshot["params"]["snapshot"]["inbox"], json!([{"machine": REMOTE, "inbox": "box/in-same0001", "unread": 1, "open": 1}]), "{box_snapshot}");

    let seen = machines.local.json(&["inbox", "seen", "box/in-same0001"]);
    assert_eq!((seen["machine"].as_str(), seen["inbox"].as_str(), seen["unread"].as_u64(), seen["open"].as_u64()), (Some(REMOTE), Some("box/in-same0001"), Some(0), Some(1)), "{seen}");
    let event = events.next_line(Duration::from_secs(10), |line| line["method"] == "event" && line["params"]["type"] == "inbox.changed").expect("inbox.changed from box");
    assert_eq!(event["params"]["machine"], REMOTE);
    assert_eq!(event["params"]["data"], json!({"machine": REMOTE, "inbox": "box/in-same0001", "unread": 0, "open": 1}), "{event}");
    assert_eq!(machines.remote.json(&["inbox", "list"])["inboxes"][0]["unread"], 0, "box's own view");
    let all = machines.local.json(&["inbox", "list"]);
    assert_eq!((all["inboxes"][0]["unread"].as_u64(), all["inboxes"][1]["unread"].as_u64()), (Some(1), Some(0)), "only box's inbox is marked: {all}");

    let again = machines.local.json(&["inbox", "seen", "in-same0001", "--machine", REMOTE, "--up-to", "0"]);
    assert_eq!((again["machine"].as_str(), again["unread"].as_u64()), (Some(REMOTE), Some(0)), "an early time turns nothing unread: {again}");
    machines.local.json(&["inbox", "item", "mark", "box/i-same0001", "--read", "false"]);
    let local = machines.local.json(&["inbox", "seen", "in-same0001"]);
    assert_eq!((local["machine"].as_str(), local["inbox"].as_str(), local["unread"].as_u64()), (Some("local"), Some("local/in-same0001"), Some(0)), "a bare id is local: {local}");
    assert_eq!(machines.remote.json(&["inbox", "list"])["inboxes"][0]["unread"], 1, "box is untouched by the local mark");

    let clash = machines.local.run(&["inbox", "seen", "box/in-same0001", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    let none = machines.local.run(&["inbox", "seen", "box/in-nowhere0"]);
    assert_eq!(none.status.code(), Some(3), "{}", stderr(&none));
}

/// Makes an inbox on box from this machine and answers its qualified id.
fn inbox_on_box(machines: &Machines, title: &str) -> String {
    let made = machines.local.json(&["inbox", "create", title, "--machine", REMOTE]);
    let id = made["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("box/in-") && made["machine"] == REMOTE, "{made}");
    id
}

/// Makes a folder on box from this machine and answers its qualified id.
fn folder_on_box(machines: &Machines, name: &str) -> String {
    let made = machines.local.json(&["inbox", "folder", "create", name, "--machine", REMOTE]);
    let id = made["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("box/fo-") && made["machine"] == REMOTE, "{made}");
    id
}

#[test]
fn two_machines_inbox_create() {
    let machines = inbox_machines();
    let id = inbox_on_box(&machines, "On box");
    let bare = id.strip_prefix("box/").unwrap();
    let on_box = machines.remote.json(&["inbox", "list"]);
    assert!(on_box["inboxes"].as_array().unwrap().iter().any(|row| row["id"] == format!("local/{bare}") && row["title"] == "On box"), "the remote keeps it: {on_box}");
    let here = machines.local.json(&["inbox", "list", "--machine", "local"]);
    assert_eq!(here["inboxes"].as_array().unwrap().len(), 1, "nothing was made here: {here}");
}

#[test]
fn two_machines_inbox_update() {
    let machines = inbox_machines();
    let id = inbox_on_box(&machines, "On box");
    let bare = id.strip_prefix("box/").unwrap();
    let renamed = machines.local.json(&["inbox", "update", &id, "--title", "Renamed"]);
    assert_eq!((renamed["id"].as_str(), renamed["title"].as_str(), renamed["machine"].as_str()), (Some(id.as_str()), Some("Renamed"), Some(REMOTE)), "{renamed}");
    let by_flag = machines.local.json(&["inbox", "update", bare, "--machine", REMOTE, "--title", "Again"]);
    assert_eq!(by_flag["id"], id.as_str(), "{by_flag}");
    let clash = machines.local.run(&["inbox", "update", &id, "--machine", "local", "--title", "x"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    let missing = machines.local.run(&["inbox", "update", "box/in-nowhere0", "--title", "x"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_inbox_delete() {
    let machines = inbox_machines();
    // A deliver node names in-same0001 on both machines, so deleting it is refused until forced, and only on the machine asked.
    let refused = machines.local.run(&["inbox", "delete", "box/in-same0001"]);
    assert_eq!(refused.status.code(), Some(4), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("work"), "{}", stderr(&refused));
    let forced = machines.local.json(&["inbox", "delete", "box/in-same0001", "--force"]);
    assert_eq!((forced["id"].as_str(), forced["machine"].as_str()), (Some("box/in-same0001"), Some(REMOTE)), "{forced}");
    let all = machines.local.json(&["inbox", "list"]);
    let ids: Vec<&str> = all["inboxes"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"local/in-same0001") && !ids.contains(&"box/in-same0001"), "{all}");
    let id = inbox_on_box(&machines, "Unfed");
    let plain = machines.local.json(&["inbox", "delete", &id]);
    assert_eq!(plain["id"], id.as_str(), "an inbox no workflow names goes without force: {plain}");
}

#[test]
fn two_machines_inbox_folder_create() {
    let machines = inbox_machines();
    let folder = folder_on_box(&machines, "Reviews");
    assert_eq!(machines.local.json(&["inbox", "list", "--machine", "local"])["folders"], json!([]), "nothing was made here");
    let listed = machines.local.json(&["inbox", "list"]);
    assert_eq!(listed["folders"][0]["id"], folder.as_str(), "{listed}");
}

#[test]
fn two_machines_inbox_folder_update() {
    let machines = inbox_machines();
    let folder = folder_on_box(&machines, "Reviews");
    let moved = machines.local.json(&["inbox", "update", "box/in-same0001", "--folder", &folder]);
    assert_eq!(moved["folder"], folder.as_str(), "{moved}");
    let out = machines.local.json(&["inbox", "update", "box/in-same0001", "--folder", ""]);
    assert!(out["folder"].is_null(), "an empty folder takes it out on the other machine too: {out}");
    let renamed = machines.local.json(&["inbox", "folder", "update", &folder, "--name", "Reviewing"]);
    assert_eq!((renamed["id"].as_str(), renamed["name"].as_str()), (Some(folder.as_str()), Some("Reviewing")), "{renamed}");
    let clash = machines.local.run(&["inbox", "folder", "update", &folder, "--machine", "local", "--name", "x"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
}

#[test]
fn two_machines_inbox_folder_delete() {
    let machines = inbox_machines();
    let folder = folder_on_box(&machines, "Reviews");
    machines.local.json(&["inbox", "update", "box/in-same0001", "--folder", &folder]);
    let deleted = machines.local.json(&["inbox", "folder", "delete", &folder]);
    assert_eq!((deleted["id"].as_str(), deleted["moved"].clone()), (Some(folder.as_str()), json!(["box/in-same0001"])), "{deleted}");
    let after = machines.local.json(&["inbox", "list", "--machine", REMOTE]);
    assert!(after["inboxes"][0]["folder"].is_null() && after["folders"] == json!([]), "{after}");
    let missing = machines.local.run(&["inbox", "folder", "delete", &folder]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_inbox_folders_nest() {
    let machines = inbox_machines();
    let outer = folder_on_box(&machines, "Work");
    let inner = machines.local.json(&["inbox", "folder", "create", "PRs", "--parent", &outer]);
    assert_eq!((inner["machine"].as_str(), inner["parent"].as_str()), (Some(REMOTE), Some(outer.as_str())), "the parent names the machine: {inner}");
    let inner = inner["id"].as_str().unwrap().to_owned();
    let listed = machines.local.json(&["inbox", "list", "--machine", REMOTE]);
    let row = listed["folders"].as_array().unwrap().iter().find(|f| f["id"] == inner.as_str()).cloned().unwrap();
    assert_eq!(row["parent"], outer.as_str(), "{listed}");
    let top = machines.local.json(&["inbox", "folder", "update", &inner, "--parent", ""]);
    assert!(top["parent"].is_null(), "{top}");
    machines.local.json(&["inbox", "folder", "update", &inner, "--parent", &outer]);
    let folded = machines.local.json(&["inbox", "folder", "update", &outer, "--collapsed", "true"]);
    assert_eq!(folded["collapsed"], true, "{folded}");
    let listed = machines.local.json(&["inbox", "list", "--machine", REMOTE]);
    let row = listed["folders"].as_array().unwrap().iter().find(|f| f["id"] == outer.as_str()).cloned().unwrap();
    assert_eq!(row["collapsed"], true, "the remote machine keeps the fold: {listed}");
    let deleted = machines.local.json(&["inbox", "folder", "delete", &outer]);
    assert_eq!(deleted["moved_folders"], json!([inner]), "{deleted}");
    let clash = machines.local.run(&["inbox", "folder", "create", "X", "--parent", &outer, "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
}

#[test]
fn two_machines_inbox_and_folder_reorder_with_before() {
    let machines = inbox_machines();
    let first = folder_on_box(&machines, "First");
    let second = folder_on_box(&machines, "Second");
    let order = |key: &str| -> Vec<String> {
        let listed = machines.local.json(&["inbox", "list", "--machine", REMOTE]);
        listed[key].as_array().unwrap().iter().filter(|row| row["parent"].is_null() && row["folder"].is_null()).map(|row| row["id"].as_str().unwrap().to_owned()).collect()
    };
    let moved = machines.local.json(&["inbox", "folder", "update", &second, "--before", &first]);
    assert_eq!(moved["position"], 0, "{moved}");
    assert_eq!(order("folders"), [second.clone(), first.clone()], "the id of before is unqualified on the way to the box");
    machines.local.json(&["inbox", "folder", "update", &second, "--before", ""]);
    assert_eq!(order("folders"), [first.clone(), second.clone()], "an empty before stays empty and puts it last");

    let id = inbox_on_box(&machines, "Extra");
    machines.local.json(&["inbox", "update", &id, "--before", "box/in-same0001"]);
    assert_eq!(order("inboxes").first(), Some(&id), "{}", order("inboxes").join(","));
    let mixed = machines.local.run(&["inbox", "update", &id, "--before", "local/in-same0001"]);
    assert_eq!(mixed.status.code(), Some(2), "a sibling of another machine is refused: {}", stderr(&mixed));
    let outside = machines.local.run(&["inbox", "folder", "update", &first, "--before", "box/fo-nowhere0"]);
    assert_eq!(outside.status.code(), Some(2), "an unknown before is refused: {}", stderr(&outside));
}

const NOTIFY_WORKFLOW: &str = "name: Work\nnodes:\n  - {id: prs, type: github, query: \"is:open is:pr author:@me\"}\n  - {id: mine, type: deliver, inbox: in-same0001}\n  - {id: ping, type: notify}\nwires:\n  - {from: prs, to: mine}\n  - {from: prs, to: ping}\n";

fn inbox_notifications(machines: &Machines) -> Vec<Value> {
    machines.local.json(&["notification", "list", "--kind", "inbox"])["notifications"].as_array().unwrap().clone()
}

/// The hub reports an app, the machine learns it, and a notify node there raises a row on the hub that names the machine and the app.
#[test]
fn two_machines_input_active() {
    box_learns_the_app(&[]);
}

/// A ktrl that knows only about input refuses the whole call when it names sessions, so the hub sends it the input alone.
#[test]
fn two_machines_input_active_reaches_a_ktrl_that_knows_no_sessions() {
    box_learns_the_app(&[("KTRLR_TEST_VERSION", "0.0.1"), ("KTRLR_TEST_SURFACE_DROP", "input.active.sessions, input.active.no_input")]);
}

fn box_learns_the_app(box_env: &[(&str, &str)]) {
    let machines = Machines::new();
    seed_inbox(&machines.local, "Local PR");
    seed_inbox(&machines.remote, "Box PR");
    machines.remote.write_file("config/plugins/personal/personal/workflows/work.yaml", NOTIFY_WORKFLOW);
    machines.local.link_to(REMOTE, &machines.remote.stdio_argv_with(box_env), json!({ "list_ms": 15_000 }));
    machines.local.wait_for_link(REMOTE, "connected");
    wait_for("box to poll once", || machines.remote.gh_calls() >= 1);

    machines.local.json(&["input", "active", "--app", "app-aaaa", "--sessions", "box/s-1,s-2"]);
    // The hub passes the report on in the background, so a raise right after it may not carry it yet. Each round adds one more pull request.
    let mut raised = Vec::new();
    for number in 8..28u32 {
        let titles: Vec<String> = (8..=number).map(|n| format!("Box PR {n}")).collect();
        let mut prs: Vec<(u32, &str)> = vec![(7, "Box PR")];
        prs.extend((8..=number).zip(titles.iter().map(String::as_str)));
        machines.remote.set_gh_answer(&pr_answer(&prs));
        machines.local.json(&["workflow", "refresh", "--workflow", "box/personal:work"]);
        let wanted = (number - 7) as usize;
        wait_for("the row to reach the hub", || inbox_notifications(&machines).len() == wanted);
        raised = inbox_notifications(&machines);
        if raised[0].get("deliver_to").is_some() {
            break;
        }
    }
    let row = &raised[0];
    assert_eq!((row["machine"].as_str(), row["kind"].as_str(), row["deliver_to"].as_str()), (Some(REMOTE), Some("inbox"), Some("app-aaaa")), "{row}");
    let number = row["title"].as_str().unwrap().strip_prefix("Box PR ").unwrap_or_else(|| panic!("{row}"));
    assert_eq!(row["target_url"].as_str(), Some(format!("https://github.com/acme/app/pull/{number}").as_str()), "the hub keeps the machine's link: {row}");
}

/// Keeps what box sends from the hub until box has dropped events for it, then runs `meanwhile` and lets the lines through. Returns when the
/// hub has applied an event from after that.
fn while_the_hub_is_behind(machines: &Machines, hostile: &Hostile, meanwhile: impl FnOnce()) {
    let log = machines.remote.path("data/daemon.log");
    let fell_behind = || std::fs::read_to_string(&log).unwrap_or_default().matches("fell behind").count();
    let before = fell_behind();
    hostile.set(json!({"delay_ms": 600_000}));
    let mut remote = Relay::spawn(&machines.remote.stdio_argv());
    remote.call("hello", json!({"generation": 1}));
    let padding = "x".repeat(16 << 10);
    for n in 0.. {
        assert!(n < 20_000, "box never dropped an event for the hub");
        let updated = remote.call("task.update", json!({"id": "t-same0001", "desc": format!("{n} {padding}")}));
        assert!(updated["error"].is_null(), "{updated}");
        if n % 50 == 0 && fell_behind() > before {
            break;
        }
    }
    meanwhile();
    hostile.behave();
    let after = machines.remote.json(&["task", "create", "After", "--type", "epic"])["id"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
    let store = sessions::SessionStore::open(&machines.local.path("data/sessions.db")).unwrap();
    wait_for("the hub to catch up with box", || store.snapshot(REMOTE, "tasks").unwrap().is_some_and(|(_, rows)| rows.contains(&after)));
}

#[test]
fn a_hub_that_fell_behind_still_gets_each_notification_and_ask_of_the_machine_once() {
    let machines = Machines::new();
    seed_inbox(&machines.local, "Local PR");
    seed_inbox(&machines.remote, "Box PR");
    machines.remote.seed_tasks("Seeded", Status::Open);
    machines.remote.write_file("config/plugins/personal/personal/workflows/work.yaml", NOTIFY_WORKFLOW);
    let hostile = Hostile::new(&machines.local, &machines.remote.stdio_argv());
    machines.local.link_to(REMOTE, &hostile.argv, json!({"list_ms": 15_000}));
    machines.local.wait_for_link(REMOTE, "connected");
    test_support::poll("box to settle its first poll", Duration::from_millis(200), || polled_once(&machines.remote).then_some(()));

    let raise_on_box = |prs: &[(u32, &str)]| {
        machines.remote.set_gh_answer(&pr_answer(prs));
        machines.remote.json(&["workflow", "refresh", "--workflow", "personal:work"]);
        wait_for("box to raise its notification", || machines.remote.json(&["notification", "list", "--kind", "inbox"])["notifications"].as_array().unwrap().len() == prs.len() - 1);
    };
    let ask_on_box = |question: &str| {
        let made = machines.remote.json(&["ask", "create", question, "--option", "Yes", "--option", "No", "--wait", "0"]);
        made["id"].as_str().unwrap().to_owned()
    };
    // What the hub's bell has: the title or question of each row, oldest first, and whether it is unread.
    let on_hub = || {
        let listed = machines.local.json(&["notification", "list"]);
        let mut rows: Vec<(String, bool)> = listed["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["machine"] == REMOTE)
            .map(|row| (row[if row["source"] == "ask" { "body" } else { "title" }].as_str().unwrap().to_owned(), row["read_at"].is_null()))
            .collect();
        rows.sort();
        rows
    };
    let row = |text: &str, unread: bool| (text.to_owned(), unread);

    raise_on_box(&[(7, "Box PR"), (8, "Before")]);
    let answered = ask_on_box("Answered meanwhile?");
    wait_for("the hub to have both rows", || on_hub() == [row("Answered meanwhile?", true), row("Before", true)]);

    while_the_hub_is_behind(&machines, &hostile, || {
        raise_on_box(&[(7, "Box PR"), (8, "Before"), (9, "Meanwhile")]);
        ask_on_box("Still waits?");
        machines.remote.json(&["ask", "answer", &answered, "Yes"]);
    });
    let caught_up = [row("Answered meanwhile?", false), row("Before", true), row("Meanwhile", true), row("Still waits?", true)];
    assert_eq!(on_hub(), caught_up);

    while_the_hub_is_behind(&machines, &hostile, || {});
    assert_eq!(on_hub(), caught_up, "a second catch-up adds nothing");

    assert!(machines.local.run(&["daemon", "stop"]).status.success());
    machines.local.wait_for_link(REMOTE, "connected");
    assert_eq!(on_hub(), caught_up, "a hub that starts again shows nothing twice");
}

#[test]
fn two_machines_workflow_refresh() {
    let machines = inbox_machines();
    let (local_before, box_before) = (machines.local.gh_calls(), machines.remote.gh_calls());
    machines.remote.set_gh_answer(&pr_answer(&[(7, "Box PR"), (8, "Box PR two")]));
    let refreshed = machines.local.json(&["workflow", "refresh", "--workflow", "box/personal:work"]);
    assert_eq!((refreshed["machine"].as_str(), refreshed["sources"].clone()), (Some(REMOTE), json!(["box/personal:work/prs"])), "{refreshed}");
    wait_for("box to poll again and list both", || item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])).len() == 2);
    assert!(machines.remote.gh_calls() > box_before);
    assert_eq!(item_titles(&machines.local.json(&["inbox", "item", "list", "in-same0001"])), ["Local PR"], "the local inbox is not polled");
    assert_eq!(machines.local.gh_calls(), local_before, "the hub's own source is not asked to poll");

    machines.remote.set_gh_answer(&pr_answer(&[(7, "Box PR")]));
    let by_flag = machines.local.json(&["workflow", "refresh", "--inbox", "in-same0001", "--machine", REMOTE]);
    assert_eq!(by_flag["machine"], REMOTE, "{by_flag}");
    wait_for("the refresh to reach box", || item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])).len() == 1);
    assert_eq!(machines.local.gh_calls(), local_before);

    machines.local.set_gh_answer(&pr_answer(&[(7, "Local PR"), (9, "Local PR two")]));
    let here = machines.local.json(&["workflow", "refresh", "--inbox", "in-same0001"]);
    assert_eq!((here["machine"].as_str(), here["sources"].clone()), (Some("local"), json!(["local/personal:work/prs"])), "no machine means local: {here}");
    wait_for("the local poll", || machines.local.gh_calls() > local_before);

    let clash = machines.local.run(&["workflow", "refresh", "--workflow", "box/personal:work", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    let none = machines.local.run(&["workflow", "refresh", "--workflow", "box/nowhere"]);
    assert_eq!(none.status.code(), Some(3), "{}", stderr(&none));
}

#[test]
fn two_machines_plugin_workflows_keep_their_plugin_in_the_id() {
    let machines = inbox_machines();
    let local = &machines.local;
    local.json(&["plugin", "new", "lab", "--machine", REMOTE]);
    let made = local.json(&["workflow", "put", "box/lab:sweep", "--text", WORKFLOW]);
    assert_eq!((made["id"].as_str(), made["created"].as_bool()), (Some("box/lab:sweep"), Some(true)), "{made}");
    let there = local.json(&["workflow", "get", "box/lab:sweep"]);
    assert!(there["path"].as_str().is_some_and(|path| std::path::Path::new(path).ends_with("lab/workflows/sweep.yaml")), "the file is in box's plugin folder: {there}");
    let listed = local.json(&["workflow", "list"]);
    let ids: Vec<&str> = listed["workflows"].as_array().unwrap().iter().filter_map(|w| w["id"].as_str()).collect();
    assert!(ids.contains(&"box/lab:sweep") && !ids.contains(&"local/lab:sweep"), "{listed}");
    assert_eq!(local.json(&["plugin", "job", "list", "--machine", REMOTE, "--plugin", "lab"])["jobs"][0]["on"], true, "made through box's op, it runs on box");
}

/// `plugin.pieces` reads the plugin's folder on its own machine; the hub names that machine in each open target, and a remote mod or
/// layout has none, because the app loads them only from its own computer.
#[test]
fn two_machines_plugin_pieces() {
    let machines = inbox_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    local.json(&["plugin", "new", "lab", "--machine", REMOTE]);
    local.json(&["workflow", "put", "box/lab:sweep", "--text", WORKFLOW]);
    let workflow = std::path::PathBuf::from(local.json(&["workflow", "get", "box/lab:sweep"])["path"].as_str().unwrap().to_owned());
    let lab = workflow.parent().and_then(std::path::Path::parent).unwrap().to_owned();
    let write = |path: &str, text: &str| {
        let file = lab.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write("plugin.yaml", "schema: 1\nbin: [bin/orc]\nmcps:\n  grafana:\n    command: uvx\n");
    write("bin/orc", "#!/bin/sh\n");
    write("workspaces/ops/agent-workspace.yaml", "version: 6\nname: Ops\ncommand: claude\n");
    write("skills/deploy/SKILL.md", "---\nname: deploy\ndescription: Ship it\n---\n# Deploy\n");
    write("skills.yml", "version: 1\npackages:\n  infra:\n    include: [\"deploy\"]\n");
    write("mods/panel/main.js", "export default class Panel {}\n");
    write("layouts/wide.json", "{}\n");

    let pieces = |listed: &Value| -> Vec<(String, String, Value)> {
        listed["pieces"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap().to_owned(), p["id"].as_str().unwrap().to_owned(), p["open"].clone())).collect()
    };
    let ask = || local.json(&["plugin", "pieces", "lab", "--machine", REMOTE]);
    // The workspace and plugin.yaml load in separate reloads, in either order.
    wait_for("box to load the lab workspace and plugin.yaml", || {
        let listed = pieces(&ask());
        listed.iter().any(|(kind, _, open)| kind == "workspace" && !open.is_null()) && listed.iter().any(|(kind, _, _)| kind == "mcp")
    });
    let there = ask();
    assert_eq!(there["machine"], REMOTE, "{there}");
    let kinds: Vec<(String, String)> = pieces(&there).into_iter().map(|(kind, id, _)| (kind, id)).collect();
    let want: Vec<(String, String)> =
        [("workspace", "lab:ops"), ("workflow", "lab:sweep"), ("skill", "lab:deploy"), ("package", "lab:infra"), ("mcp", "grafana"), ("mod", "lab:panel"), ("layout", "lab:wide"), ("bin", "bin/orc")]
            .into_iter()
            .map(|(kind, id)| (kind.to_owned(), id.to_owned()))
            .collect();
    assert_eq!(kinds, want, "{there}");
    let open = |kind: &str| there["pieces"].as_array().unwrap().iter().find(|p| p["kind"] == kind).unwrap().clone();
    assert_eq!(open("workspace")["open"], json!({"name": "workspace.open", "args": {"id": format!("{REMOTE}/workspace/lab:ops")}}));
    assert_eq!(open("workflow")["open"], json!({"name": "workflow.open", "args": {"workflow": format!("{REMOTE}/lab:sweep")}}));
    for kind in ["mod", "layout"] {
        assert!(open(kind)["open"].is_null() && open(kind)["note"].as_str().is_some_and(|note| note.contains("this computer")), "{kind}: {there}");
    }
    assert!(open("skill")["open"].is_null() && open("mcp")["open"].is_null() && open("bin")["open"].is_null());
    assert_eq!((open("package")["skills"].clone(), open("package")["open"].clone()), (json!(["deploy"]), Value::Null), "a package lists the skills it selects: {there}");

    let own = remote.json(&["plugin", "pieces", "lab"]);
    let own_mod = own["pieces"].as_array().unwrap().iter().find(|p| p["kind"] == "mod").unwrap().clone();
    assert_eq!((own["machine"].as_str(), own_mod["open"].clone()), (Some("local"), json!({"name": "mod.open", "args": {"name": "lab:panel"}})), "on its own machine a mod opens: {own}");
    assert_eq!(local.run(&["plugin", "pieces", "lab"]).status.code(), Some(3), "lab is not a plugin of the local machine");
    assert_eq!(local.run(&["plugin", "pieces", "lab", "--machine", "nowhere"]).status.code(), Some(3));
}

/// The built-in `ktrlr` plugin lists its pieces like any other, read-only: the Ktrlr workspace and the packages of its skills.yml. A
/// workspace this machine removed stays listed, with a note on how to bring it back instead of an open.
#[test]
fn two_machines_built_in_plugin_pieces() {
    let machines = Machines::new();
    machines.link(json!({}));
    let local = &machines.local;
    let ask = || local.json(&["plugin", "pieces", "ktrlr", "--machine", REMOTE]);
    let workspace = |listed: &Value| listed["pieces"].as_array().unwrap().iter().find(|p| p["kind"] == "workspace").cloned();
    wait_for("box to load its Ktrlr workspace", || workspace(&ask()).is_some_and(|w| !w["open"].is_null()));
    let there = ask();
    let kinds: Vec<(&str, &str)> = there["pieces"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap(), p["id"].as_str().unwrap())).collect();
    assert_eq!(kinds, [("workspace", "ktrlr:ktrlr"), ("package", "ktrlr:ktrlr"), ("package", "ktrlr:ktrlr-mcp-only")], "{there}");
    assert_eq!(workspace(&there).unwrap()["open"], json!({"name": "workspace.open", "args": {"id": format!("{REMOTE}/workspace/ktrlr:ktrlr")}}));
    let package = there["pieces"].as_array().unwrap().iter().find(|p| p["id"] == "ktrlr:ktrlr-mcp-only").unwrap().clone();
    assert_eq!(package["skills"], json!(["ktrlr-mcp"]), "{there}");

    remove_built_in_workspace(&machines.remote);
    wait_for("the removal to apply on box", || workspace(&ask()).is_some_and(|w| w["open"].is_null()));
    let note = workspace(&ask()).unwrap()["note"].as_str().unwrap_or_default().to_owned();
    assert!(note.starts_with("Removed on this machine"), "{note}");
}

#[test]
fn two_machines_workflow_get() {
    let machines = inbox_machines();
    let there = machines.local.json(&["workflow", "get", "box/personal:work"]);
    assert_eq!((there["id"].as_str(), there["machine"].as_str(), there["text"].as_str(), there["error"].clone()), (Some("box/personal:work"), Some(REMOTE), Some(WORKFLOW), Value::Null), "{there}");
    machines.remote.write_file("config/plugins/personal/personal/workflows/work.yaml", &format!("# box only\n{WORKFLOW}"));
    wait_for("the edit to reach the remote workflow", || machines.remote.json(&["workflow", "get", "personal:work"])["text"].as_str().is_some_and(|text| text.starts_with("# box only")));
    let here = machines.local.json(&["workflow", "get", "personal:work"]);
    assert_eq!((here["machine"].as_str(), here["text"].as_str()), (Some("local"), Some(WORKFLOW)), "the local workflow is its own: {here}");

    let none = machines.local.run(&["workflow", "get", "box/nowhere"]);
    assert_eq!(none.status.code(), Some(3), "{}", stderr(&none));
    let clash = machines.local.run(&["workflow", "get", "box/personal:work", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
}

/// Makes a workflow on box from this machine, waits until it lists, and answers its qualified id.
fn workflow_on_box(machines: &Machines, title: &str) -> String {
    let made = machines.local.json(&["workflow", "create", title, "--plugin", "personal", "--machine", REMOTE]);
    let id = made["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("box/personal:wf-") && made["machine"] == REMOTE, "{made}");
    wait_for("the new workflow to list", || machines.local.json(&["workflow", "list", "--machine", REMOTE])["workflows"].as_array().unwrap().iter().any(|row| row["id"] == id.as_str()));
    id
}

#[test]
fn two_machines_workflow_create() {
    let machines = inbox_machines();
    let id = workflow_on_box(&machines, "On box");
    let stem = id.strip_prefix("box/personal:").unwrap();
    assert!(machines.remote.path(&format!("config/plugins/personal/personal/workflows/{stem}.yaml")).exists(), "the remote wrote its own file");
    assert!(!machines.local.path(&format!("config/plugins/personal/personal/workflows/{stem}.yaml")).exists(), "nothing was written here");
}

#[test]
fn two_machines_workflow_delete() {
    let machines = inbox_machines();
    let id = workflow_on_box(&machines, "On box");
    let stem = id.strip_prefix("box/personal:").unwrap();
    let deleted = machines.local.json(&["workflow", "delete", &id]);
    assert_eq!((deleted["id"].as_str(), deleted["machine"].as_str()), (Some(id.as_str()), Some(REMOTE)), "{deleted}");
    assert!(!machines.remote.path(&format!("config/plugins/personal/personal/workflows/{stem}.yaml")).exists());
    let again = machines.local.run(&["workflow", "delete", &id]);
    assert_eq!(again.status.code(), Some(3), "{}", stderr(&again));
    let clash = machines.local.run(&["workflow", "delete", "box/personal:work", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    assert_eq!(item_titles(&machines.local.json(&["inbox", "item", "list", "box/in-same0001"])), ["Box PR"], "deleting a workflow of box keeps its inbox items");
}

#[test]
fn two_machines_workflow_rename() {
    let machines = inbox_machines();
    let id = workflow_on_box(&machines, "On box");
    let stem = id.strip_prefix("box/personal:").unwrap();
    let renamed = machines.local.json(&["workflow", "rename", &id, "Renamed on box"]);
    assert_eq!((renamed["id"].as_str(), renamed["machine"].as_str(), renamed["title"].as_str()), (Some(id.as_str()), Some(REMOTE), Some("Renamed on box")), "{renamed}");
    let text = std::fs::read_to_string(machines.remote.path(&format!("config/plugins/personal/personal/workflows/{stem}.yaml"))).unwrap();
    assert!(text.contains("Renamed on box"), "the remote rewrote its own file: {text}");
    wait_for("the new title to list", || {
        machines.local.json(&["workflow", "list", "--machine", REMOTE])["workflows"].as_array().unwrap().iter().any(|row| row["id"] == id.as_str() && row["title"] == "Renamed on box")
    });
    let none = machines.local.run(&["workflow", "rename", "box/nowhere", "X"]);
    assert_eq!(none.status.code(), Some(3), "{}", stderr(&none));
    let clash = machines.local.run(&["workflow", "rename", "box/personal:work", "X", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
}

/// The app reads its Workflows and Inbox sections again only on these events.
#[test]
fn a_workflow_made_edited_renamed_or_deleted_on_a_linked_machine_is_an_event_here() {
    let machines = inbox_machines();
    let (mut events, _) = subscribe_to(&machines.local, &["inbox"]);
    let mut from_box = |kind: &str, what: &str| {
        let line = events.next_line(Duration::from_secs(30), |line| is_event_of(REMOTE)(line) && line["params"]["type"] == kind);
        line.unwrap_or_else(|| panic!("no {kind} from box after {what}"))["params"]["data"].clone()
    };
    let id = workflow_on_box(&machines, "On box");
    let changed = json!({"machine": REMOTE, "workflow": id, "error": null});
    assert_eq!(from_box("workflow.changed", "a create"), changed);
    machines.local.json(&["workflow", "put", &id, "--text", WORKFLOW]);
    assert_eq!(from_box("workflow.changed", "an edit"), changed);
    machines.local.json(&["workflow", "rename", &id, "Renamed on box"]);
    assert_eq!(from_box("workflow.changed", "a rename"), changed);
    machines.local.json(&["workflow", "delete", &id]);
    assert_eq!(from_box("workflow.changed", "a delete"), changed);

    let inbox = inbox_on_box(&machines, "Made on box");
    assert_eq!(from_box("inbox.changed", "an inbox create")["inbox"], inbox.as_str());
}

/// The next `kind` event of `machine` whose data has `value` under `field`.
fn event_naming(events: &mut Relay, machine: &'static str, kind: &str, field: &str, value: &str) -> Value {
    let line = events.next_line(Duration::from_secs(30), |line| is_event_of(machine)(line) && line["params"]["type"] == kind && line["params"]["data"][field] == value);
    line.unwrap_or_else(|| panic!("no {kind} of {machine} for {value}"))["params"]["data"].clone()
}

fn workflow_row(scratch: &Scratch, id: &str) -> Value {
    let listed = scratch.json(&["workflow", "list"]);
    listed["workflows"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap_or_else(|| panic!("{id} does not list: {listed}")).clone()
}

/// A switch made here, through the hub, or on the linked machine itself reaches a client of the hub, which lists again on these events.
#[test]
fn a_workflow_switched_on_or_off_is_an_event_on_every_machine() {
    let machines = inbox_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    let (mut events, _) = subscribe_to(local, &["inbox", "plugins"]);
    let job = "workflow:personal:work";
    for (by, target, machine) in [(local, "local", "local"), (local, REMOTE, REMOTE), (remote, "local", REMOTE)] {
        let id = format!("{machine}/personal:work");
        for on in [false, true] {
            by.json(&["plugin", "job", "set", job, "--on", &on.to_string(), "--machine", target]);
            event_naming(&mut events, machine, "plugin.changed", "machine", machine);
            let changed = event_naming(&mut events, machine, "workflow.changed", "workflow", &id);
            assert_eq!(changed, json!({"machine": machine, "workflow": id, "error": null}));
            assert_eq!(workflow_row(local, &id)["on"], on, "{id}");
        }
        for (switch, runs) in [("disable", false), ("enable", true)] {
            by.json(&["plugin", switch, "personal", "--machine", target]);
            event_naming(&mut events, machine, "workflow.changed", "workflow", &id);
            assert_eq!(workflow_row(local, &id)["stopped"].is_null(), runs, "{id} after plugin {switch}");
        }
    }
}

#[test]
fn a_schedule_switched_on_or_off_is_an_event_on_every_machine() {
    let f = Scheduled::new();
    let local = &f.machines.local;
    let (mut events, _) = subscribe_to(local, &["workspaces"]);
    for machine in ["local", REMOTE] {
        let workspace = format!("{machine}/workspace/personal:same");
        for on in [true, false] {
            local.json(&["plugin", "job", "set", "schedule:personal:same#daily", "--on", &on.to_string(), "--machine", machine]);
            let changed = event_naming(&mut events, machine, "schedule.changed", "workspace", &workspace);
            assert_eq!(changed["schedule"], "daily", "{changed}");
            assert_eq!(local.json(&["schedule", "list", "--machine", machine])["schedules"][0]["on"], on, "{workspace}");
        }
    }
}

/// The sidebar's Schedules section draws these rows and never lists again, so each row says whether the schedule is on where it lives.
#[test]
fn workspace_rows_say_whether_a_schedule_is_on_in_the_snapshot_and_after_each_switch() {
    let f = Scheduled::new();
    let local = &f.machines.local;
    let state = |workspaces: &Value, id: &str| {
        let row = workspaces.as_array().unwrap().iter().find(|row| row["id"] == id).unwrap_or_else(|| panic!("no {id} in {workspaces}"));
        let schedule = &row["schedules"][0];
        (schedule["on"].clone(), schedule["new"].clone(), schedule["stopped"].clone())
    };
    let new = (json!(false), json!(true), json!("it is new on this machine and not switched on here"));
    let on = (json!(true), json!(false), Value::Null);
    let off = (json!(false), json!(false), json!("it is switched off on this machine"));

    let snapshots = || {
        let (mut events, reply) = subscribe_to(local, &["workspaces"]);
        let linked = events.next_line(Duration::from_secs(30), |line| line["method"] == "snapshot").expect("a snapshot for box");
        (events, reply["result"]["snapshot"]["workspaces"].clone(), linked["params"]["snapshot"]["workspaces"].clone())
    };
    let (mut events, here, there) = snapshots();
    assert_eq!((state(&here, "local/workspace/personal:same"), state(&there, "box/workspace/personal:same")), (new.clone(), new));

    for machine in ["local", REMOTE] {
        let id = format!("{machine}/workspace/personal:same");
        for (switch, expected) in [("true", &on), ("false", &off)] {
            local.json(&["plugin", "job", "set", "schedule:personal:same#daily", "--on", switch, "--machine", machine]);
            let changed = events.next_line(Duration::from_secs(30), |line| {
                is_event_of(machine)(line) && line["params"]["type"] == "workspace.changed" && state(&line["params"]["data"]["workspaces"], &id) == *expected
            });
            let changed = changed.unwrap_or_else(|| panic!("no workspace.changed of {machine} says {expected:?}"));
            assert_eq!(changed["params"]["data"]["ids"], json!([id]), "{changed}");
        }
    }
    let (_events, here, there) = snapshots();
    assert_eq!((state(&here, "local/workspace/personal:same"), state(&there, "box/workspace/personal:same")), (off.clone(), off));
}

/// An install loads the workflow first and switches it on after, so the event of the load alone leaves a client with an off row.
#[test]
fn an_installed_plugins_workflow_is_an_event_again_once_it_is_switched_on() {
    let g = Graveyard::new();
    let local = &g.f.machines.local;
    let (mut events, _) = subscribe_to(local, &["inbox"]);
    for machine in ["local", REMOTE] {
        local.json(&["plugin", "install", &format!("graveyard@{}:0.1.0", g.url), "--trust", "--machine", machine]);
        let id = format!("{machine}/graveyard:sweep");
        for _ in ["loaded", "switched on"] {
            event_naming(&mut events, machine, "workflow.changed", "workflow", &id);
        }
        assert_eq!(workflow_row(local, &id)["on"], true, "{id}");
    }
}

/// The load of a new workflow is its first event, so a view that lists on it must not read the workflow as off.
#[test]
fn a_new_workflow_is_already_on_when_its_event_comes() {
    let machines = inbox_machines();
    let (mut events, _) = subscribe_to(&machines.local, &["inbox"]);
    let mut lists = Relay::spawn(&machines.local.stdio_argv());
    lists.call("hello", json!({"generation": 1}));
    let mut on_at_its_event = |machine: &'static str, make: &[&str]| {
        std::thread::scope(|scope| {
            scope.spawn(|| machines.local.json(make));
            let event = events.next_line(Duration::from_secs(30), |line| is_event_of(machine)(line) && line["params"]["type"] == "workflow.changed").expect("workflow.changed");
            let listed = lists.call("workflow.list", json!({"machine": machine}));
            let row = listed["result"]["workflows"].as_array().unwrap().iter().find(|row| row["id"] == event["params"]["data"]["workflow"]).cloned();
            row.unwrap_or_else(|| panic!("{event} names a workflow that does not list: {listed}"))["on"].clone()
        })
    };
    for machine in ["local", REMOTE] {
        assert_eq!(on_at_its_event(machine, &["workflow", "create", "Made", "--plugin", "personal", "--machine", machine]), true, "workflow.create on {machine}");
        assert_eq!(on_at_its_event(machine, &["workflow", "put", &format!("{machine}/personal:put"), "--text", WORKFLOW]), true, "workflow.put on {machine}");
    }
}

#[test]
fn two_machines_workflow_change() {
    let machines = inbox_machines();
    let changed = machines.local.json(&["workflow", "change", "box/personal:work", "--changes", r#"[{"op": "move_node", "id": "prs", "pos": [40, 80]}]"#]);
    assert_eq!((changed["id"].as_str(), changed["machine"].as_str(), changed["added"].clone()), (Some("box/personal:work"), Some(REMOTE), json!([])), "{changed}");
    let there = machines.local.json(&["workflow", "get", "box/personal:work"]);
    assert_eq!(there["graph"]["nodes"][0]["pos"], json!([40.0, 80.0]), "the remote wrote its own file: {there}");
    assert_eq!(machines.local.json(&["workflow", "get", "personal:work"])["text"], WORKFLOW, "the local workflow is untouched");
    let here = machines.local.json(&["workflow", "change", "personal:work", "--changes", r#"[{"op": "move_node", "id": "mine", "pos": [0, 0]}]"#]);
    assert_eq!(here["machine"], "local", "no machine means local: {here}");
    let unknown = machines.local.run(&["workflow", "change", "personal:work", "--machine", "nowhere", "--changes", r#"[{"op": "remove_node", "id": "mine"}]"#]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_workflow_node_types() {
    let machines = inbox_machines();
    let there = machines.local.json(&["workflow", "node_types", "--machine", REMOTE]);
    assert_eq!(there["machine"], REMOTE, "{there}");
    assert!(there["types"].as_array().is_some_and(|types| types.iter().any(|t| t["type"] == "deliver")), "{there}");
    let here = machines.local.json(&["workflow", "node_types"]);
    assert_eq!(here["machine"], "local", "no machine means local: {here}");
    let unknown = machines.local.run(&["workflow", "node_types", "--machine", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_workflow_put() {
    let machines = inbox_machines();
    let text = WORKFLOW.replace("name: Work", "name: Box only");
    let put = machines.local.json(&["workflow", "put", "box/personal:extra", "--text", &text]);
    assert_eq!((put["id"].as_str(), put["machine"].as_str(), put["created"].clone()), (Some("box/personal:extra"), Some(REMOTE), json!(true)), "{put}");
    assert_eq!(std::fs::read_to_string(machines.remote.path("config/plugins/personal/personal/workflows/extra.yaml")).unwrap(), text, "the remote wrote its own file");
    assert!(!machines.local.path("config/plugins/personal/personal/workflows/extra.yaml").exists(), "nothing was written here");
    let listed = machines.local.json(&["workflow", "list", "--machine", REMOTE]);
    assert!(listed["workflows"].as_array().unwrap().iter().any(|workflow| workflow["id"] == "box/personal:extra"), "applied on the remote at once: {listed}");
    assert_eq!(machines.local.run(&["workflow", "get", "personal:extra"]).status.code(), Some(3));

    // Descriptions and the file's path come from the machine that holds the workflow, and the path is not machine-qualified.
    let described = text.replace("name: Box only\n", "name: Box only\ndescription: |\n  Why **this** exists.\n  Second line.\n");
    machines.local.json(&["workflow", "put", "box/personal:extra", "--text", &described]);
    let got = machines.local.json(&["workflow", "get", "box/personal:extra"]);
    assert_eq!(got["graph"]["description"], "Why **this** exists.\nSecond line.\n", "{got}");
    assert_eq!(got["graph"]["nodes"][1], json!({"id": "mine", "type": "deliver", "description": null, "pos": null, "fields": {"inbox": "in-same0001"}}), "{got}");
    assert_eq!(got["ports"]["prs"], json!({"inputs": 0, "outputs": 1}));
    assert_eq!(got["path"].as_str().map(std::path::PathBuf::from), Some(machines.remote.path("config/plugins/personal/personal/workflows/extra.yaml")), "the path is the remote's file: {got}");
    let graph_put = machines.local.run(&["workflow", "put", "box/personal:extra", "--graph", &got["graph"].to_string()]);
    assert_eq!(graph_put.status.code(), Some(2), "{}", stderr(&graph_put));
    let neither = machines.local.run(&["workflow", "put", "box/personal:extra"]);
    assert_eq!(neither.status.code(), Some(2), "{}", stderr(&neither));
    let text = described;

    let bad = machines.local.run(&["workflow", "put", "box/personal:extra", "--text", "nodes: ["]);
    assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));
    assert_eq!(machines.local.json(&["workflow", "get", "box/personal:extra"])["text"], text.as_str(), "a refused text writes nothing");
    let local = machines.local.json(&["workflow", "put", "personal:mine", "--text", &WORKFLOW.replace("name: Work", "name: Local only")]);
    assert_eq!((local["machine"].as_str(), local["created"].clone()), (Some("local"), json!(true)), "no machine means local: {local}");
    assert!(machines.local.path("config/plugins/personal/personal/workflows/mine.yaml").exists());
}

#[test]
fn two_machines_workflow_preview() {
    let machines = inbox_machines();
    let there = machines.local.json(&["workflow", "preview", "box/personal:work"]);
    assert_eq!((there["machine"].as_str(), there["workflow"].as_str()), (Some(REMOTE), Some("box/personal:work")), "{there}");
    assert_eq!(there["nodes"][0]["emitted"][0]["sample"][0]["title"], "Box PR", "the remote's own last poll: {there}");
    assert_eq!(there["nodes"][1]["items"], json!(["acme/app#7"]));
    let here = machines.local.json(&["workflow", "preview", "personal:work"]);
    assert_eq!((here["machine"].as_str(), here["nodes"][0]["emitted"][0]["sample"][0]["title"].as_str()), (Some("local"), Some("Local PR")), "{here}");

    let input = machines.local.json(&["workflow", "preview", "box/personal:work", "--input", r#"{"prs": [{"id": "acme/app#40", "title": "Given"}]}"#]);
    assert_eq!(input["nodes"][1]["items"], json!(["acme/app#40"]), "{input}");
    let none = machines.local.run(&["workflow", "preview", "box/nowhere"]);
    assert_eq!(none.status.code(), Some(3), "{}", stderr(&none));
}

#[test]
fn two_machines_workflow_migrate() {
    let machines = inbox_machines();
    // Neither daemon has a loose workflow to move, so nothing is pending, and the answer says which machine looked.
    let there = machines.local.json(&["workflow", "migrate", "--dry-run", "--machine", REMOTE]);
    assert_eq!((there["machine"].as_str(), there["dry_run"].clone(), there["pending"].clone()), (Some(REMOTE), json!(true), json!(false)), "{there}");
    let here = machines.local.json(&["workflow", "migrate", "--dry-run"]);
    assert_eq!((here["machine"].as_str(), here["pending"].clone()), (Some("local"), json!(false)), "{here}");
}

#[test]
fn two_machines_inbox_item_pr() {
    let machines = inbox_machines();
    let detail = |who: &str| json!({"data": {"repository": {"pullRequest": {"latestReviews": {"nodes": [{"author": {"login": who}, "state": "APPROVED"}]}}}}}).to_string();
    machines.local.set_gh_detail(&detail("local-reviewer"));
    machines.remote.set_gh_detail(&detail("box-reviewer"));

    let there = machines.local.json(&["inbox", "item", "pr", "box/i-same0001"]);
    assert_eq!(
        (there["id"].as_str(), there["machine"].as_str(), there["reviewers"][0]["login"].as_str(), there["reviewers"][0]["state"].as_str()),
        (Some("box/i-same0001"), Some(REMOTE), Some("box-reviewer"), Some("approved")),
        "{there}"
    );
    assert_eq!((machines.local.gh_detail_calls(), machines.remote.gh_detail_calls()), (0, 1), "only the item's machine asked GitHub");

    let here = machines.local.json(&["inbox", "item", "pr", "i-same0001"]);
    assert_eq!((here["id"].as_str(), here["reviewers"][0]["login"].as_str()), (Some("local/i-same0001"), Some("local-reviewer")), "{here}");
    assert_eq!((machines.local.gh_detail_calls(), machines.remote.gh_detail_calls()), (1, 1));

    let named = machines.local.json(&["inbox", "item", "pr", "i-same0001", "--machine", REMOTE]);
    assert_eq!((named["id"].as_str(), named["reviewers"][0]["login"].as_str()), (Some("box/i-same0001"), Some("box-reviewer")), "{named}");
    assert_eq!(machines.remote.gh_detail_calls(), 1, "the second ask within a minute is the daemon's cached answer");
}

#[test]
fn two_machines_inbox_item_post() {
    let machines = inbox_machines();
    // The form a person's script uses, with every flag it passes.
    let post = |title: &str| machines.local.json(&["inbox", "item", "post", "box/in-same0001", title, "--key", "swept-1", "--body", "Done.", "--url", "https://example.com/1"]);
    let first = post("Swept a session");
    let again = post("Swept a session, again");
    assert_eq!(
        (first["machine"].as_str(), first["inboxes"].clone(), first["created"].as_bool(), again["created"].as_bool()),
        (Some(REMOTE), json!(["box/in-same0001"]), Some(true), Some(false)),
        "{first} {again}"
    );
    assert!(first["id"].as_str().is_some_and(|id| id.starts_with("box/i-")) && first["id"] == again["id"], "{first} {again}");
    let mut on_box = item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])).into_iter().map(str::to_owned).collect::<Vec<_>>();
    on_box.sort();
    assert_eq!(on_box, ["Box PR", "Swept a session, again"], "one item for one key, on box");
    assert_eq!(item_titles(&machines.local.json(&["inbox", "item", "list", "in-same0001"])), ["Local PR"], "the local inbox with the same id is untouched");
}

#[test]
fn two_machines_inbox_list_of_a_session_asks_its_machine() {
    let f = Fixture::new(State::Active, State::Active);
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    assert_eq!(local.json(&["inbox", "list", "--session", &Fixture::qualified()])["inboxes"], json!([]));
    let posted = local.json(&["inbox", "item", "post", "Shipped", "--session", &Fixture::qualified()]);
    assert_eq!(posted["machine"].as_str(), Some(REMOTE), "{posted}");
    let listed = local.json(&["inbox", "list", "--session", &Fixture::qualified()]);
    let row = &listed["inboxes"][0];
    assert_eq!((row["id"].clone(), row["session"].as_str(), row["machine"].as_str()), (posted["inboxes"][0].clone(), Some(Fixture::qualified().as_str()), Some(REMOTE)), "{listed}");
    assert_eq!(local.json(&["inbox", "list", "--session", &format!("local/{SAME_ID}")])["inboxes"], json!([]), "this machine's session of the same id has none");
    assert_eq!(local.json(&["inbox", "list"])["inboxes"], json!([]), "session inboxes are left out");
    assert_eq!(remote.json(&["inbox", "list", "--session", SAME_ID])["inboxes"].as_array().unwrap().len(), 1);
}

#[test]
fn two_machines_inbox_item_post_from_a_session_to_an_inbox_on_the_other_machine_keeps_a_copy() {
    let f = Fixture::new(State::Active, State::Active);
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let there = remote.json(&["inbox", "create", "Releases"])["id"].as_str().unwrap().strip_prefix("local/").unwrap().to_owned();
    let inbox = format!("{REMOTE}/{there}");

    let output = local.run_as(SAME_ID, &["inbox", "item", "post", &inbox, "Shipped", "--key", "k"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let posted = common::parse_line(&output.stdout);
    assert_eq!((posted["machine"].as_str(), posted["inboxes"].clone(), posted["copy"]["machine"].as_str()), (Some(REMOTE), json!([inbox]), Some("local")), "{posted}");
    assert!(posted["copy"]["id"].as_str().is_some_and(|id| id.starts_with("local/i-")), "{posted}");
    let own = local.json(&["inbox", "list", "--session", &format!("local/{SAME_ID}")]);
    assert_eq!(own["inboxes"][0]["id"], posted["copy"]["inbox"], "{own}");

    let back = local.json(&["inbox", "item", "post", "box-bound", "--session", &Fixture::qualified(), "--key", "other"]);
    assert_eq!((back["machine"].as_str(), back.get("copy")), (Some(REMOTE), None), "{back}");
    let here = local.json(&["inbox", "create", "Mine"])["id"].as_str().unwrap().to_owned();
    let both = local.json(&["inbox", "item", "post", &here, "From box", "--session", &Fixture::qualified(), "--key", "b"]);
    assert_eq!((both["machine"].as_str(), both["copy"]["machine"].as_str()), (Some("local"), Some(REMOTE)), "{both}");
    assert_eq!(item_titles(&local.json(&["inbox", "item", "list", &here])), ["From box"]);
}

#[test]
fn two_machines_a_post_to_the_other_machine_leaves_the_card_of_an_inbox_here() {
    let f = Fixture::new(State::Active, State::Active);
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let there = remote.json(&["inbox", "create", "Deploys"])["id"].as_str().unwrap().strip_prefix("local/").unwrap().to_owned();
    let here = local.json(&["inbox", "create", "Builds"])["id"].as_str().unwrap().to_owned();
    let session = format!("local/{SAME_ID}");
    local.json(&["inbox", "item", "post", &here, "Build 41 passed", "--session", &session, "--key", "status"]);
    let posted = local.json(&["inbox", "item", "post", &format!("{REMOTE}/{there}"), "Deploy failed", "--session", &session, "--key", "status"]);
    assert_eq!(item_titles(&local.json(&["inbox", "item", "list", &here])), ["Build 41 passed"], "{posted}");
    assert_eq!(item_titles(&local.json(&["inbox", "item", "list", posted["copy"]["inbox"].as_str().unwrap()])), ["Deploy failed"]);
}

#[test]
fn two_machines_a_question_card_read_through_the_hub_answers_its_ask() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    let local = &f.machines.local;
    let inbox = local.json(&["inbox", "list", "--session", &Fixture::qualified()])["inboxes"][0]["id"].as_str().unwrap().to_owned();
    let listed = local.json(&["inbox", "item", "list", &inbox])["items"][0].clone();
    let shown = local.json(&["inbox", "item", "show", listed["id"].as_str().unwrap()]);
    for card in [&listed, &shown] {
        assert_eq!((card["ask"]["id"].as_str(), card["ask"]["machine"].as_str()), (Some(id.as_str()), Some(REMOTE)), "{card}");
    }
    local.json(&["ask", "answer", listed["ask"]["id"].as_str().unwrap(), "Yes"]);
    assert_eq!(f.machines.remote.json(&["ask", "list", "--all"])["asks"][0]["status"], "answered");
}

#[test]
fn two_machines_inbox_item_post_that_cannot_reach_a_machine_says_what_happened() {
    let f = Fixture::new(State::Active, State::Active);
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let there = remote.json(&["inbox", "create", "Releases"])["id"].as_str().unwrap().strip_prefix("local/").unwrap().to_owned();
    let here = local.json(&["inbox", "create", "Mine"])["id"].as_str().unwrap().to_owned();
    local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": ["/nonexistent/ktrl"]}}, "link": {"list_ms": 15_000}}));
    wait_for("box to show offline", || local.link_state(REMOTE) != "connected");

    let refused = local.run(&["inbox", "item", "post", &format!("{REMOTE}/{there}"), "Shipped", "--session", &format!("local/{SAME_ID}"), "--key", "k"]);
    assert_ne!(refused.status.code(), Some(0));
    assert_eq!(local.json(&["inbox", "list", "--session", &format!("local/{SAME_ID}")])["inboxes"], json!([]), "a post the other machine never took leaves no copy");

    let half = local.run(&["inbox", "item", "post", &here, "Shipped", "--session", &Fixture::qualified(), "--key", "half"]);
    assert_ne!(half.status.code(), Some(0));
    let said = stderr(&half);
    assert!(said.contains("half") && said.contains("puts both right"), "{said}");
    assert_eq!(item_titles(&local.json(&["inbox", "item", "list", &here])), ["Shipped"]);
}

#[test]
fn two_machines_inbox_item_image() {
    use base64::Engine as _;
    let machines = inbox_machines();
    let picture = machines.local.path("dot.gif");
    std::fs::write(&picture, DOT_GIF).unwrap();
    let posted = machines.local.json(&["inbox", "item", "post", "box/in-same0001", "Latency", "--image", picture.to_str().unwrap(), "--data", r#"{"alt": "A dot"}"#]);
    let id = posted["id"].as_str().unwrap();
    assert!(id.starts_with("box/i-"), "{posted}");
    let shown = machines.local.json(&["inbox", "item", "show", id]);
    assert_eq!(
        (shown["kind"].as_str(), shown["data"]["media_type"].as_str(), shown["data"]["width"].as_u64(), shown["data"]["alt"].as_str()),
        (Some("image"), Some("image/gif"), Some(1), Some("A dot")),
        "the file was read here and kept on box: {shown}"
    );
    let image = machines.local.json(&["inbox", "item", "image", id]);
    assert_eq!((image["id"].as_str(), image["machine"].as_str(), image["media_type"].as_str()), (Some(id), Some(REMOTE), Some("image/gif")), "{image}");
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(image["base64"].as_str().unwrap()).unwrap(), DOT_GIF);
    let none = machines.local.run(&["inbox", "item", "image", "box/i-same0001"]);
    assert_eq!(none.status.code(), Some(3), "a pull request card has no image: {}", stderr(&none));
    let missing = machines.local.run(&["inbox", "item", "post", "box/in-same0001", "x", "--image", "/nowhere/x.png"]);
    assert!(!missing.status.success() && stderr(&missing).contains("cannot read /nowhere/x.png"), "{}", stderr(&missing));
}

/// A card on a linked machine reaches this machine's bell with that machine's name, and seeing the inbox there reads the row here.
#[test]
fn two_machines_a_card_notifies_the_hub_and_seeing_its_inbox_reads_the_row() {
    let machines = inbox_machines();
    let set = machines.local.json(&["inbox", "update", "box/in-same0001", "--notify", "every"]);
    assert_eq!((set["id"].as_str(), set["notify"].as_str()), (Some("box/in-same0001"), Some("every")), "{set}");
    let posted = machines.local.json(&["inbox", "item", "post", "box/in-same0001", "Backup failed", "--level", "error", "--body", "**212 GB** in `/srv`"]);
    let rows = || machines.local.json(&["notification", "list", "--kind", "inbox"])["notifications"].as_array().unwrap().clone();
    let row = test_support::poll("the card's row on the hub", Duration::from_millis(100), || rows().into_iter().next());
    let bare = |id: &Value| id.as_str().unwrap().rsplit('/').next().unwrap().to_owned();
    assert_eq!((row["machine"].as_str(), row["title"].as_str(), row["level"].as_str(), row["source"].as_str()), (Some(REMOTE), Some("Backup failed"), Some("error"), Some("My PRs")), "{row}");
    assert_eq!((bare(&row["inbox"]), bare(&row["item"])), ("in-same0001".to_owned(), bare(&posted["id"])), "{row}");
    assert_eq!(row["body"], "212 GB in /srv", "{row}");
    machines.local.json(&["inbox", "seen", "box/in-same0001"]);
    assert!(rows()[0]["read_at"].is_string(), "{:?}", rows());
}

#[test]
fn two_machines_inbox_item_archive() {
    let machines = inbox_machines();
    let archived = machines.local.json(&["inbox", "item", "archive", "box/i-same0001"]);
    assert_eq!(
        (archived["id"].as_str(), archived["machine"].as_str(), archived["archived"].as_bool(), archived["archived_actor"].as_str()),
        (Some("box/i-same0001"), Some(REMOTE), Some(true), Some("manual")),
        "{archived}"
    );
    let all = machines.local.json(&["inbox", "list"]);
    assert_eq!((all["inboxes"][0]["open"].as_u64(), all["inboxes"][1]["open"].as_u64()), (Some(1), Some(0)), "only box's inbox lost the item: {all}");
    assert_eq!(item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])), Vec::<&str>::new());
    assert_eq!(item_titles(&machines.local.json(&["inbox", "item", "list", "in-same0001"])), ["Local PR"]);
    let listed = machines.local.json(&["inbox", "item", "list", "box/in-same0001", "--archived"]);
    assert_eq!((item_titles(&listed), listed["items"][0]["id"].as_str(), listed["items"][0]["archived_reason"].as_str()), (vec!["Box PR"], Some("box/i-same0001"), Some("manual")), "{listed}");
    let shown = machines.local.json(&["inbox", "item", "show", "box/i-same0001"]);
    assert_eq!(shown["archived_actor"], "manual", "{shown}");

    let back = machines.local.json(&["inbox", "item", "archive", "i-same0001", "--archived", "false", "--machine", REMOTE]);
    assert_eq!((back["id"].as_str(), back["archived"].as_bool()), (Some("box/i-same0001"), Some(false)), "{back}");
    assert_eq!(item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])), ["Box PR"]);

    let here = machines.local.json(&["inbox", "item", "archive", "i-same0001"]);
    assert_eq!((here["id"].as_str(), here["machine"].as_str()), (Some("local/i-same0001"), Some("local")), "a bare id is local: {here}");
    assert_eq!(item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])), ["Box PR"], "box is untouched");
    let clash = machines.local.run(&["inbox", "item", "archive", "box/i-same0001", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    let missing = machines.local.run(&["inbox", "item", "archive", "box/i-nothere0"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_inbox_archive_read() {
    let machines = inbox_machines();
    let none = machines.local.json(&["inbox", "archive_read", "box/in-same0001"]);
    assert_eq!((none["machine"].as_str(), none["inbox"].as_str(), none["archived"].clone()), (Some(REMOTE), Some("box/in-same0001"), json!([])), "an unread card stays: {none}");

    machines.local.json(&["inbox", "item", "mark", "box/i-same0001"]);
    let swept = machines.local.json(&["inbox", "archive_read", "box/in-same0001"]);
    assert_eq!((swept["machine"].as_str(), swept["inbox"].as_str(), swept["archived"].clone()), (Some(REMOTE), Some("box/in-same0001"), json!(["box/i-same0001"])), "{swept}");
    assert_eq!(item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])), Vec::<&str>::new());
    assert_eq!(item_titles(&machines.local.json(&["inbox", "item", "list", "in-same0001"])), ["Local PR"], "the local inbox of the same id is untouched");
    let listed = machines.local.json(&["inbox", "item", "list", "box/in-same0001", "--archived"]);
    assert_eq!((item_titles(&listed), listed["items"][0]["archived_reason"].as_str()), (vec!["Box PR"], Some("manual")), "{listed}");

    // Undo in the app sends the returned ids back through the hub as they are.
    for id in swept["archived"].as_array().unwrap() {
        let back = machines.local.json(&["inbox", "item", "archive", id.as_str().unwrap(), "--archived", "false"]);
        assert_eq!((back["id"].as_str(), back["machine"].as_str(), back["archived"].as_bool()), (Some("box/i-same0001"), Some(REMOTE), Some(false)), "{back}");
    }
    assert_eq!(item_titles(&machines.remote.json(&["inbox", "item", "list", "in-same0001"])), ["Box PR"], "undo brings the same card back");

    let bare = machines.local.json(&["inbox", "archive_read", "in-same0001", "--machine", REMOTE]);
    assert_eq!((bare["inbox"].as_str(), bare["archived"].clone()), (Some("box/in-same0001"), json!(["box/i-same0001"])), "{bare}");
    let clash = machines.local.run(&["inbox", "archive_read", "box/in-same0001", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
    let missing = machines.local.run(&["inbox", "archive_read", "box/in-nowhere0"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_inbox_item_mark() {
    let machines = inbox_machines();
    let unread = |id: &str| {
        let all = machines.local.json(&["inbox", "list"]);
        all["inboxes"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap()["unread"].as_u64().unwrap()
    };
    let before = (unread("local/in-same0001"), unread("box/in-same0001"));
    let read = machines.local.json(&["inbox", "item", "mark", "box/i-same0001"]);
    assert_eq!((read["id"].as_str(), read["machine"].as_str(), read["inboxes"].clone()), (Some("box/i-same0001"), Some(REMOTE), json!(["box/in-same0001"])), "{read}");
    assert_eq!((unread("local/in-same0001"), unread("box/in-same0001")), (before.0, before.1 - 1), "only box's item was read");
    machines.local.json(&["inbox", "item", "mark", "i-same0001", "--read", "false", "--machine", REMOTE]);
    assert_eq!(unread("box/in-same0001"), before.1);

    let unread_rows = |titled: &str| {
        let rows = machines.local.json(&["notification", "list"]);
        rows["notifications"].as_array().unwrap().iter().filter(|row| row["title"] == titled && row["read_at"].is_null()).count()
    };
    let posted = machines.local.json(&["inbox", "item", "post", "box/in-same0001", "Disk full", "--urgent"]);
    test_support::poll("the hub to keep box's notification", Duration::from_millis(50), || (unread_rows("Disk full") == 1).then_some(()));
    machines.local.json(&["inbox", "item", "mark", posted["id"].as_str().unwrap(), "--read", "false"]);
    assert_eq!(unread_rows("Disk full"), 1, "marking it unread reads nothing");
    let read = machines.local.json(&["inbox", "item", "mark", posted["id"].as_str().unwrap()]);
    assert_eq!((read["unread"].as_bool(), read["cleared"].clone()), (Some(false), json!([])), "box's other item is unread still: {read}");
    assert_eq!(unread_rows("Disk full"), 0, "a read on box reads the hub's own row");

    let here = machines.local.json(&["inbox", "item", "mark", "i-same0001"]);
    assert_eq!((here["id"].as_str(), here["machine"].as_str()), (Some("local/i-same0001"), Some("local")), "a bare id is local: {here}");
    assert_eq!(unread("box/in-same0001"), before.1, "box is untouched");
    let clash = machines.local.run(&["inbox", "item", "mark", "box/i-same0001", "--machine", "local"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
}

#[test]
fn two_machines_tag_a_workflow_on_the_machine_that_keeps_it() {
    let machines = inbox_machines();
    let edited = machines.local.json(&["tag", "edit", "workflow", "box/personal:work", "--add", "urgent"]);
    assert_eq!((edited["id"].as_str(), edited["tags"].clone()), (Some("box/personal:work"), json!(["urgent"])), "{edited}");
    let local = machines.local.json(&["tag", "set", "workflow", "personal:work", "--tag", "mine"]);
    assert_eq!((local["id"].as_str(), local["tags"].clone()), (Some("local/personal:work"), json!(["mine"])), "a bare id is local: {local}");

    let all = machines.local.json(&["workflow", "list"]);
    let rows: Vec<(&str, Value)> = all["workflows"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["tags"].clone())).collect();
    assert_eq!(rows, [("local", json!(["mine"])), (REMOTE, json!(["urgent"]))], "{all}");
    let own = machines.remote.json(&["workflow", "list"]);
    assert_eq!(own["workflows"][0]["tags"], json!(["urgent"]), "box holds its own tags");

    let counted = machines.local.json(&["tag", "list"]);
    let urgent = counted["tags"].as_array().unwrap().iter().find(|r| r["tag"] == "urgent").unwrap();
    assert_eq!((urgent["machine"].as_str(), urgent["workflows"].as_u64()), (Some(REMOTE), Some(1)), "{counted}");
    let missing = machines.local.run(&["tag", "edit", "workflow", "box/nowhere", "--add", "x"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

#[test]
fn two_machines_tag_an_inbox_and_a_folder_on_the_machine_that_keeps_them() {
    let machines = inbox_machines();
    let local_folder = machines.local.json(&["inbox", "folder", "create", "Pull requests"])["id"].as_str().unwrap().to_owned();
    let box_folder = machines.local.json(&["inbox", "folder", "create", "Pull requests", "--machine", REMOTE])["id"].as_str().unwrap().to_owned();
    machines.local.json(&["inbox", "update", "in-same0001", "--folder", &local_folder]);
    machines.local.json(&["inbox", "update", "box/in-same0001", "--folder", &box_folder]);

    let edited = machines.local.json(&["tag", "edit", "inbox", "box/in-same0001", "--add", "urgent"]);
    assert_eq!((edited["id"].as_str(), edited["tags"].clone()), (Some("box/in-same0001"), json!(["urgent"])), "{edited}");
    let set = machines.local.json(&["tag", "set", "folder", &box_folder, "--tag", "team"]);
    assert_eq!((set["id"].as_str(), set["tags"].clone()), (Some(box_folder.as_str()), json!(["team"])), "{set}");
    let local = machines.local.json(&["tag", "edit", "inbox", "in-same0001", "--add", "mine"]);
    assert_eq!((local["id"].as_str(), local["tags"].clone()), (Some("local/in-same0001"), json!(["mine"])), "a bare id is local: {local}");

    let all = machines.local.json(&["inbox", "list"]);
    let rows: Vec<(&str, Value, Value)> = all["inboxes"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["tags"].clone(), r["folder_tags"].clone())).collect();
    assert_eq!(rows, [("local", json!(["mine"]), json!([])), (REMOTE, json!(["urgent"]), json!(["team"]))], "{all}");
    let folders: Vec<(&str, &str)> = all["folders"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r["machine"].as_str().unwrap())).collect();
    assert_eq!(folders, [(local_folder.as_str(), "local"), (box_folder.as_str(), REMOTE)], "{all}");
    let own = machines.remote.json(&["inbox", "list"]);
    assert_eq!(own["inboxes"][0]["tags"], json!(["urgent"]), "box holds its own tags");

    let counted = machines.local.json(&["tag", "list"]);
    let urgent = counted["tags"].as_array().unwrap().iter().find(|r| r["tag"] == "urgent").unwrap();
    assert_eq!((urgent["machine"].as_str(), urgent["inboxes"].as_u64()), (Some(REMOTE), Some(1)), "{counted}");
    let missing = machines.local.run(&["tag", "edit", "inbox", "box/in-nowhere0", "--add", "x"]);
    assert_eq!(missing.status.code(), Some(3), "{}", stderr(&missing));
}

const MEMORY_TITLE: &str = "PATH differs over ssh";

/// Two linked machines with one memory each, of the same repo and title. Answers the hub's names of the local and remote memory.
fn memory_machines() -> (Machines, String, String) {
    let machines = Machines::new();
    let here = machines.local.json(&["memory", "add", MEMORY_TITLE, "--scope", "repo/acme/app", "--body", "on the hub", "--path", "src/**"]);
    let there = machines.remote.json(&["memory", "add", MEMORY_TITLE, "--scope", "repo/acme/app", "--body", "on box", "--path", "src/**"]);
    machines.link(json!({}));
    let remote_id = format!("box/{}", there["id"].as_str().unwrap().strip_prefix("local/").unwrap());
    (machines, here["id"].as_str().unwrap().to_owned(), remote_id)
}

fn memory_ids(listed: &Value) -> Vec<(&str, &str)> {
    listed["memories"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap(), row["machine"].as_str().unwrap())).collect()
}

#[test]
fn two_machines_memory_add() {
    let (machines, _, _) = memory_machines();
    let made = machines.local.json(&["memory", "add", "Made on box", "--machine", REMOTE, "--scope", "repo/acme/app"]);
    assert_eq!(made["machine"], REMOTE, "{made}");
    let id = made["id"].as_str().unwrap();
    assert!(id.starts_with("box/mem-"), "{made}");
    let own = machines.remote.json(&["memory", "show", id.strip_prefix("box/").unwrap()]);
    assert_eq!((own["memory"]["title"].as_str(), own["memory"]["status"].as_str()), (Some("Made on box"), Some("active")), "{own}");
    let here = machines.local.json(&["memory", "list", "--machine", "local"]);
    assert!(!here["memories"].as_array().unwrap().iter().any(|row| row["title"] == "Made on box"), "{here}");
    let unknown = machines.local.run(&["memory", "add", "Nope", "--machine", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_memory_show() {
    let (machines, local_id, remote_id) = memory_machines();
    let there = machines.local.json(&["memory", "show", &remote_id]);
    assert_eq!((there["memory"]["id"].as_str(), there["memory"]["machine"].as_str(), there["memory"]["body"].as_str()), (Some(remote_id.as_str()), Some(REMOTE), Some("on box")), "{there}");
    let here = machines.local.json(&["memory", "show", &local_id]);
    assert_eq!((here["memory"]["machine"].as_str(), here["memory"]["body"].as_str()), (Some("local"), Some("on the hub")), "{here}");
}

#[test]
fn two_machines_memory_list() {
    let (machines, local_id, remote_id) = memory_machines();
    let all = machines.local.json(&["memory", "list", "--scope", "repo/acme/app"]);
    assert_eq!(memory_ids(&all), [(local_id.as_str(), "local"), (remote_id.as_str(), REMOTE)], "the local rows come first: {all}");
    let states: Vec<(&str, &str)> = all["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(states, [("local", "connected"), (REMOTE, "connected")], "{all}");
    let there = machines.local.json(&["memory", "list", "--machine", REMOTE]);
    assert_eq!(memory_ids(&there), [(remote_id.as_str(), REMOTE)], "{there}");
    let by_id = machines.local.json(&["memory", "list", "--id", &remote_id]);
    assert_eq!(memory_ids(&by_id), [(remote_id.as_str(), REMOTE)], "{by_id}");
    let by_path = machines.local.json(&["memory", "list", "--path", "docs/readme.md"]);
    assert!(memory_ids(&by_path).is_empty(), "src/** does not cover docs: {by_path}");
    let own = machines.remote.json(&["memory", "list"]);
    assert_eq!(own["memories"].as_array().unwrap().len(), 1, "the remote lists only its own: {own}");
    let unknown = machines.local.run(&["memory", "list", "--machine", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_memory_search_shows_an_offline_machine_without_rows() {
    let (machines, local_id, _) = memory_machines();
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": ["/nonexistent/ktrl"]}}, "link": {"list_ms": 15_000}}));
    wait_for("box to show offline with no rows", || {
        let all = machines.local.json(&["memory", "search", "ssh"]);
        let box_status = all["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).cloned();
        box_status.is_some_and(|status| status["state"] != "connected" && status["error"].is_string()) && memory_ids(&all) == [(local_id.as_str(), "local")]
    });
}

#[test]
fn two_machines_memory_search() {
    let (machines, local_id, remote_id) = memory_machines();
    let found = machines.local.json(&["memory", "search", "ssh"]);
    assert_eq!(memory_ids(&found), [(local_id.as_str(), "local"), (remote_id.as_str(), REMOTE)], "{found}");
    let only_box = machines.local.json(&["memory", "search", "box", "--machine", REMOTE]);
    assert_eq!(memory_ids(&only_box), [(remote_id.as_str(), REMOTE)], "{only_box}");
    assert!(only_box["memories"][0]["snippet"].as_str().is_some_and(|s| s.contains("box")), "{only_box}");
}

#[test]
fn two_machines_memory_edit() {
    let (machines, local_id, remote_id) = memory_machines();
    let edited = machines.local.json(&["memory", "edit", &remote_id, "--title", "Renamed", "--add-tag", "ssh"]);
    assert_eq!((edited["id"].as_str(), edited["title"].as_str(), edited["machine"].as_str()), (Some(remote_id.as_str()), Some("Renamed"), Some(REMOTE)), "{edited}");
    assert_eq!(machines.local.json(&["memory", "show", &local_id])["memory"]["title"], MEMORY_TITLE, "the local memory must not change");
    let reverted = machines.local.json(&["memory", "edit", &remote_id, "--revert-to", "1"]);
    assert_eq!(reverted["title"], MEMORY_TITLE, "{reverted}");
}

#[test]
fn two_machines_memory_retire() {
    let (machines, local_id, remote_id) = memory_machines();
    let replacement = machines.local.json(&["memory", "add", "Name the absolute path", "--machine", REMOTE, "--scope", "repo/acme/app"])["id"].as_str().unwrap().to_owned();
    let retired = machines.local.json(&["memory", "retire", &remote_id, "--reason", "superseded", "--replaced-by", &replacement]);
    assert_eq!((retired["status"].as_str(), retired["retired"]["reason"].as_str()), (Some("retired"), Some("superseded")), "{retired}");
    let shown = machines.local.json(&["memory", "show", &replacement]);
    let link = &shown["links"][0];
    assert_eq!((link["rel"].as_str(), link["target"].as_str()), (Some("replaces"), Some(remote_id.as_str())), "{shown}");
    assert_eq!(machines.local.json(&["memory", "show", &local_id])["memory"]["status"], "active");
    let across = machines.local.run(&["memory", "retire", &remote_id, "--reason", "x", "--replaced-by", &local_id]);
    assert_eq!(across.status.code(), Some(2), "{}", stderr(&across));
}

#[test]
fn two_machines_memory_restore() {
    let (machines, _, remote_id) = memory_machines();
    machines.local.json(&["memory", "retire", &remote_id, "--reason", "stale"]);
    let restored = machines.local.json(&["memory", "restore", &remote_id]);
    assert_eq!((restored["status"].as_str(), restored.get("retired")), (Some("active"), None), "{restored}");
}

#[test]
fn two_machines_memory_delete() {
    let (machines, local_id, remote_id) = memory_machines();
    let deleted = machines.local.json(&["memory", "delete", &remote_id]);
    assert_eq!(deleted["id"], remote_id.as_str(), "{deleted}");
    assert!(machines.remote.json(&["memory", "list", "--status", "all"])["memories"].as_array().unwrap().is_empty());
    assert_eq!(machines.local.json(&["memory", "show", &local_id])["memory"]["id"], local_id.as_str());
}

#[test]
fn two_machines_memory_feedback() {
    let (machines, local_id, remote_id) = memory_machines();
    let rated = machines.local.json(&["memory", "feedback", &remote_id, "wrong", "--note", "PATH is the same now"]);
    assert_eq!((rated["memory"]["id"].as_str(), rated["memory"]["score"].as_i64(), rated["feedback"][0]["verdict"].as_str()), (Some(remote_id.as_str()), Some(-2), Some("wrong")), "{rated}");
    let low = machines.local.json(&["memory", "list", "--score-below", "0"]);
    assert_eq!(memory_ids(&low), [(remote_id.as_str(), REMOTE)], "{low}");
    assert_eq!(machines.local.json(&["memory", "show", &local_id])["memory"]["score"], 0);
}

#[test]
fn two_machines_memory_approve() {
    let (machines, local_id, remote_id) = memory_machines();
    let approved = machines.local.json(&["memory", "approve", &remote_id]);
    assert_eq!((approved["memory"]["id"].as_str(), approved["memory"]["approved"].is_object()), (Some(remote_id.as_str()), true), "{approved}");
    let only = machines.local.json(&["memory", "list", "--approved", "true"]);
    assert_eq!(memory_ids(&only), [(remote_id.as_str(), REMOTE)], "the approval is on box's memory alone: {only}");
    let own = machines.remote.json(&["memory", "list", "--approved", "true"]);
    assert_eq!(own["memories"].as_array().unwrap().len(), 1, "box stores it: {own}");
    let removed = machines.local.json(&["memory", "approve", &remote_id, "--remove"]);
    assert!(removed["memory"].get("approved").is_none(), "{removed}");
    assert!(memory_ids(&machines.local.json(&["memory", "list", "--approved", "true"])).is_empty());
    assert!(machines.local.json(&["memory", "show", &local_id])["memory"].get("approved").is_none());
}

#[test]
fn two_machines_memory_revisions() {
    let (machines, _, remote_id) = memory_machines();
    machines.local.json(&["memory", "edit", &remote_id, "--body", "changed"]);
    let revisions = machines.local.json(&["memory", "revisions", &remote_id]);
    let rows = revisions["revisions"].as_array().unwrap();
    assert_eq!((rows.len(), rows[0]["rev"].as_u64(), rows[0]["before"]["body"].as_str()), (1, Some(1), Some("on box")), "{revisions}");
}

#[test]
fn two_machines_memory_uses() {
    let (machines, local_id, remote_id) = memory_machines();
    let shown = machines.local.run_as("s-caller", &["memory", "show", &remote_id]);
    assert_eq!(shown.status.code(), Some(0), "{}", stderr(&shown));
    let uses = machines.local.json(&["memory", "uses", &remote_id]);
    let row = &uses["uses"][0];
    assert_eq!(
        (row["op"].as_str(), row["memory_id"].as_str(), row["session"].as_str()),
        (Some("show"), Some(remote_id.as_str()), Some("local/s-caller")),
        "box keeps the use, and the hub names its own session: {uses}"
    );
    assert_eq!(uses["uses"].as_array().unwrap().len(), 1, "{uses}");
    assert!(machines.local.json(&["memory", "uses", &local_id])["uses"].as_array().unwrap().is_empty(), "the hub's memory with the same title has none");
}

/// A recall from the hub answers box's use ids, and feedback through the hub that names one marks the use on box. A use of
/// the hub's own memory is on another machine, so feedback on box's memory refuses it.
#[test]
fn feedback_through_the_hub_names_a_use_on_the_memorys_machine() {
    let (machines, local_id, remote_id) = memory_machines();
    let recalled = machines.local.json(&["memory", "recall", "--machine", "all", "--repo", "acme/app"]);
    let use_of = |id: &str| recalled["memories"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap()["use"].as_str().unwrap().to_owned();
    let (there, here) = (use_of(&remote_id), use_of(&local_id));
    assert!(there.starts_with("box/mu-") && here.starts_with("local/mu-"), "{recalled}");

    let rated = machines.local.json(&["memory", "feedback", &remote_id, "used", "--use", &there]);
    assert_eq!(rated["feedback"][0]["use"], there.as_str(), "{rated}");
    let uses = machines.local.json(&["memory", "uses", &remote_id]);
    assert_eq!((uses["uses"][0]["id"].as_str(), uses["uses"][0]["acted"].clone()), (Some(there.as_str()), json!(["used"])), "{uses}");
    let across = machines.local.run(&["memory", "feedback", &remote_id, "used", "--use", &here]);
    assert_eq!(across.status.code(), Some(2), "{}", stderr(&across));
}

/// A recall, search or show from the hub of a memory on box records on box, under the hub's calling session: box cannot see
/// the hub's caller, so the hub names it, and box keeps it by the hub's machine id.
#[test]
fn a_read_from_the_hub_records_its_use_on_the_memorys_machine_with_the_hubs_session() {
    let (machines, local_id, remote_id) = memory_machines();
    let recalled = machines.local.run_as("s-caller", &["memory", "recall", "--machine", REMOTE, "--repo", "acme/app"]);
    assert_eq!(recalled.status.code(), Some(0), "{}", stderr(&recalled));
    let searched = machines.local.run_as("s-caller", &["memory", "search", "on"]);
    assert_eq!(searched.status.code(), Some(0), "{}", stderr(&searched));

    let uses = machines.local.json(&["memory", "uses", &remote_id]);
    let rows: Vec<(&str, &str)> = uses["uses"].as_array().unwrap().iter().map(|row| (row["op"].as_str().unwrap(), row["session"].as_str().unwrap_or_default())).collect();
    assert_eq!(rows, [("search", "local/s-caller"), ("recall", "local/s-caller")], "{uses}");
    let own = machines.remote.json(&["memory", "uses", remote_id.strip_prefix("box/").unwrap()]);
    let stored = own["uses"][0]["session"].as_str().unwrap();
    assert!(stored.starts_with("m-") && stored.ends_with("/s-caller"), "box keeps the hub's machine id, not a name it cannot know: {own}");

    let here = machines.local.json(&["memory", "uses", &local_id]);
    let rows: Vec<(&str, &str)> = here["uses"].as_array().unwrap().iter().map(|row| (row["op"].as_str().unwrap(), row["session"].as_str().unwrap_or_default())).collect();
    assert_eq!(rows, [("search", "local/s-caller")], "the hub's own part of the search records here: {here}");

    let all = machines.local.run_as("s-caller", &["memory", "recall", "--machine", "all", "--repo", "acme/app"]);
    assert_eq!(all.status.code(), Some(0), "{}", stderr(&all));
    for id in [&local_id, &remote_id] {
        let newest = machines.local.json(&["memory", "uses", id, "--limit", "1"]);
        assert_eq!((newest["uses"][0]["op"].as_str(), newest["uses"][0]["session"].as_str()), (Some("recall"), Some("local/s-caller")), "a recall of every machine records on each: {newest}");
    }
}

#[test]
fn a_memory_links_a_record_of_another_machine_by_the_hubs_name() {
    let (machines, local_id, remote_id) = memory_machines();
    let edited = machines.local.json(&["memory", "edit", &remote_id, "--add-link", &format!("see_also:memory:{local_id}")]);
    assert_eq!(edited["id"], remote_id.as_str(), "{edited}");
    let shown = machines.local.json(&["memory", "show", &remote_id]);
    assert_eq!(shown["links"][0]["target"], local_id.as_str(), "the hub names its own memory local: {shown}");
    let own = machines.remote.json(&["memory", "show", remote_id.strip_prefix("box/").unwrap()]);
    let stored = own["links"][0]["target"].as_str().unwrap();
    assert!(stored.starts_with("m-") && stored.ends_with(local_id.strip_prefix("local/").unwrap()), "box keeps the hub's machine id, not a name it cannot know: {own}");

    let back = machines.local.json(&["memory", "edit", &local_id, "--add-link", &format!("see_also:memory:{remote_id}")]);
    assert_eq!(back["id"], local_id.as_str(), "{back}");
    let shown = machines.local.json(&["memory", "show", &local_id]);
    assert_eq!(shown["links"][0]["target"], remote_id.as_str(), "{shown}");
}

#[test]
fn a_forwarded_memory_write_records_the_hubs_caller() {
    let (machines, _, _) = memory_machines();
    let made = machines.local.json(&["memory", "add", "From the hub", "--machine", REMOTE, "--scope", "repo/acme/app"]);
    let author = &made["author"];
    assert_eq!(author["kind"], "human", "{made}");
    let own = machines.remote.json(&["memory", "show", made["id"].as_str().unwrap().strip_prefix("box/").unwrap()]);
    assert_eq!(own["memory"]["author"], *author, "box records the author the hub sent: {own}");
}

#[test]
fn two_machines_memory_recall() {
    let (machines, local_id, remote_id) = memory_machines();
    let recall = |extra: &[&str]| {
        let mut args = vec!["memory", "recall", "--repo", "acme/app", "--path", "src/main.rs"];
        args.extend_from_slice(extra);
        machines.local.json(&args)
    };
    let here = recall(&[]);
    assert_eq!(memory_ids(&here), [(local_id.as_str(), "local")], "recall defaults to this machine: {here}");
    assert_eq!((here["memories"][0]["rank"].as_i64(), here["memories"][0]["hits"].clone()), (Some(106), json!(["path"])), "{here}");
    let there = recall(&["--machine", REMOTE]);
    assert_eq!(memory_ids(&there), [(remote_id.as_str(), REMOTE)], "{there}");

    machines.remote.json(&["memory", "feedback", remote_id.strip_prefix("box/").unwrap(), "accurate"]);
    let all = recall(&["--machine", "all"]);
    assert_eq!(memory_ids(&all), [(remote_id.as_str(), REMOTE), (local_id.as_str(), "local")], "merged by rank: {all}");
    let states: Vec<(&str, &str)> = all["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(states, [("local", "connected"), (REMOTE, "connected")], "{all}");
    let one = recall(&["--machine", "all", "--limit", "1"]);
    assert_eq!((memory_ids(&one), one["truncated"].as_bool()), (vec![(remote_id.as_str(), REMOTE)], Some(true)), "{one}");
    let shared = machines.remote.json(&["memory", "add", "Shared lesson", "--scope", "global"]);
    let with_global = recall(&["--machine", "all"]);
    let global_id = format!("box/{}", shared["id"].as_str().unwrap().strip_prefix("local/").unwrap());
    assert!(memory_ids(&with_global).contains(&(global_id.as_str(), REMOTE)), "a global memory on box comes back: {with_global}");
    let unknown = machines.local.run(&["memory", "recall", "--repo", "acme/app", "--machine", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn two_machines_memory_graph() {
    let (machines, local_id, remote_id) = memory_machines();
    machines.local.json(&["memory", "edit", &local_id, "--add-link", &format!("see_also:memory:{remote_id}"), "--add-link", "source:pr:acme/app#7"]);
    machines.local.json(&["memory", "edit", &remote_id, "--add-link", &format!("contradicts:memory:{local_id}"), "--add-link", "source:memory:box/mem-gone0000"]);

    let graph = machines.local.json(&["memory", "graph", "--from", &local_id]);
    let mut nodes: Vec<(&str, &str, bool)> =
        graph["nodes"].as_array().unwrap().iter().map(|n| (n["id"].as_str().unwrap(), n["kind"].as_str().unwrap(), n["missing"].as_bool().unwrap_or(false))).collect();
    nodes.sort_unstable();
    let mut want_nodes = [(local_id.as_str(), "memory", false), ("acme/app#7", "pr", false), (remote_id.as_str(), "memory", false), ("box/mem-gone0000", "memory", true)];
    want_nodes.sort_unstable();
    assert_eq!(nodes, want_nodes, "{graph}");
    let mut edges: Vec<(&str, &str, &str)> = graph["edges"].as_array().unwrap().iter().map(|e| (e["from"].as_str().unwrap(), e["to"].as_str().unwrap(), e["rel"].as_str().unwrap())).collect();
    edges.sort_unstable();
    let mut want = [
        (local_id.as_str(), remote_id.as_str(), "see_also"),
        (local_id.as_str(), "acme/app#7", "source"),
        (remote_id.as_str(), local_id.as_str(), "contradicts"),
        (remote_id.as_str(), "box/mem-gone0000", "source"),
    ];
    want.sort_unstable();
    assert_eq!(edges, want, "the walk crosses to box and back: {graph}");
    let remote_node = graph["nodes"].as_array().unwrap().iter().find(|n| n["id"] == remote_id.as_str()).unwrap();
    assert_eq!((remote_node["title"].as_str(), remote_node["machine"].as_str()), (Some(MEMORY_TITLE), Some(REMOTE)), "{graph}");

    let shallow = machines.local.json(&["memory", "graph", "--from", &local_id, "--depth", "1", "--rel", "see_also"]);
    assert_eq!(shallow["edges"].as_array().unwrap().len(), 1, "{shallow}");
    assert_eq!(shallow["nodes"].as_array().unwrap().len(), 2, "{shallow}");

    let by_filter = machines.local.json(&["memory", "graph", "--scope", "repo/acme/app", "--depth", "1"]);
    assert_eq!(by_filter["nodes"].as_array().unwrap().iter().filter(|n| n["kind"] == "memory" && n["missing"].is_null()).count(), 2, "{by_filter}");
}

#[test]
fn two_machines_memory_copy() {
    let (machines, _, remote_id) = memory_machines();
    machines.local.json(&["memory", "edit", &remote_id, "--add-tag", "ssh", "--add-link", "source:pr:acme/app#7"]);
    machines.local.json(&["memory", "feedback", &remote_id, "accurate"]);

    let copy = machines.local.json(&["memory", "copy", &remote_id, "--to", "local"]);
    let copy_id = copy["id"].as_str().unwrap().to_owned();
    assert!(copy_id.starts_with("local/mem-"), "{copy}");
    assert_eq!(
        (copy["title"].as_str(), copy["body"].as_str(), copy["tags"].clone(), copy["score"].as_i64()),
        (Some(MEMORY_TITLE), Some("on box"), json!(["ssh"]), Some(0)),
        "feedback stays with the original: {copy}"
    );
    let shown = machines.local.json(&["memory", "show", &copy_id]);
    let mut links: Vec<(&str, &str)> = shown["links"].as_array().unwrap().iter().map(|l| (l["rel"].as_str().unwrap(), l["target"].as_str().unwrap())).collect();
    links.sort_unstable();
    assert_eq!(links, [("source", "acme/app#7"), ("source", remote_id.as_str())], "{shown}");

    let back = machines.local.json(&["memory", "copy", &copy_id, "--to", REMOTE]);
    assert!(back["id"].as_str().unwrap().starts_with("box/mem-"), "{back}");
    let on_box = machines.remote.json(&["memory", "list"]);
    assert_eq!(on_box["memories"].as_array().unwrap().len(), 2, "{on_box}");
    let here = machines.local.json(&["memory", "copy", &copy_id, "--to", "local"]);
    assert!(here["id"].as_str().unwrap().starts_with("local/mem-"), "{here}");
    let unknown = machines.local.run(&["memory", "copy", &copy_id, "--to", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

#[test]
fn a_repo_tag_on_a_machine_lists_that_machines_memories_of_the_repo() {
    let (machines, local_id, remote_id) = memory_machines();
    let tagged = machines.local.json(&["tag", "edit", "repo", "box/acme/app", "--add", "infra"]);
    assert_eq!((tagged["id"].as_str(), tagged["tags"].clone()), (Some("box/acme/app"), json!(["infra"])), "{tagged}");
    assert_eq!(machines.remote.json(&["tag", "list"])["tags"][0]["repos"], 1);

    let listed = machines.local.json(&["memory", "list", "--tag", "infra"]);
    assert_eq!(memory_ids(&listed), [(remote_id.as_str(), REMOTE)], "box tagged its repo, the hub did not: {listed}");
    machines.local.json(&["tag", "edit", "repo", "acme/app", "--add", "infra"]);
    let both = machines.local.json(&["memory", "list", "--tag", "infra"]);
    assert_eq!(memory_ids(&both), [(local_id.as_str(), "local"), (remote_id.as_str(), REMOTE)], "{both}");

    let bad = machines.local.run(&["tag", "edit", "repo", "not-a-repo", "--add", "x"]);
    assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));
}

#[test]
fn a_memory_is_tagged_through_the_tag_ops_on_its_machine() {
    let (machines, local_id, remote_id) = memory_machines();
    let tagged = machines.local.json(&["tag", "edit", "memory", &remote_id, "--add", "ssh", "--add", "path"]);
    assert_eq!((tagged["id"].as_str(), tagged["tags"].clone()), (Some(remote_id.as_str()), json!(["ssh", "path"])), "{tagged}");
    let set = machines.local.json(&["tag", "set", "memory", &remote_id, "--tag", "path", "--tag", "Linux"]);
    assert_eq!(set["tags"], json!(["path", "Linux"]), "{set}");
    let shown = machines.remote.json(&["memory", "show", remote_id.strip_prefix("box/").unwrap()]);
    assert_eq!(shown["memory"]["tags"], json!(["path", "Linux"]), "{shown}");
    assert_eq!(shown["revisions"], 2, "each tag change is a revision: {shown}");
    let counted = machines.remote.json(&["tag", "list"]);
    assert!(counted["tags"].as_array().unwrap().iter().any(|row| row["tag"] == "Linux" && row["memories"] == 1), "{counted}");
    assert_eq!(machines.local.json(&["memory", "show", &local_id])["memory"]["tags"], json!([]));
}

#[test]
fn two_machines_user_show() {
    let (machines, _, _) = memory_machines();
    machines.remote.json(&["user", "set", "hayden-box"]);
    let there = machines.local.json(&["user", "show", "--machine", REMOTE]);
    assert_eq!((there["machine"].as_str(), there["user"].as_str(), there["configured"].as_bool()), (Some(REMOTE), Some("hayden-box"), Some(true)), "{there}");
    let here = machines.local.json(&["user", "show"]);
    assert_eq!((here["machine"].as_str(), here["configured"].as_bool()), (Some("local"), Some(false)), "{here}");
}

#[test]
fn two_machines_user_set() {
    let (machines, _, _) = memory_machines();
    let set = machines.local.json(&["user", "set", "hayden-box", "--machine", REMOTE]);
    assert_eq!((set["machine"].as_str(), set["user"].as_str()), (Some(REMOTE), Some("hayden-box")), "{set}");
    assert_eq!(machines.remote.json(&["user", "show"])["user"], "hayden-box");
    assert_eq!(machines.local.json(&["user", "show"])["configured"], false, "the hub's own user stays");
}

#[test]
fn two_machines_share_settings() {
    let (machines, _, _) = memory_machines();
    let set = machines.local.json(&["share", "settings", "--machine", REMOTE, "--enabled", "true", "--relay", "http://127.0.0.1:3340", "--code-server", "ws://127.0.0.1:3341/codes"]);
    assert_eq!(
        (set["machine"].as_str(), set["enabled"].as_bool(), set["relay"].as_str(), set["code_server"].as_str()),
        (Some(REMOTE), Some(true), Some("http://127.0.0.1:3340"), Some("ws://127.0.0.1:3341/codes")),
        "{set}"
    );
    let on_box = machines.remote.json(&["share", "settings"]);
    assert_eq!((on_box["enabled"].as_bool(), on_box["relay"].as_str(), on_box["code_server"].as_str()), (Some(true), Some("http://127.0.0.1:3340"), Some("ws://127.0.0.1:3341/codes")), "{on_box}");
    let hub = machines.local.json(&["share", "settings"]);
    assert_eq!(
        (hub["enabled"].as_bool(), hub["relay"].as_str(), hub["code_server"].as_str()),
        (Some(false), Some("https://relay.ktrlr.app"), Some("wss://cloud.ktrlr.app/codes")),
        "the hub's own settings stay: {hub}"
    );
}

/// A code server on 127.0.0.1 for the remote's shares, on a runtime of its own.
#[cfg(unix)]
struct CodeServer {
    _runtime: tokio::runtime::Runtime,
    url: String,
}

#[cfg(unix)]
impl CodeServer {
    fn start() -> CodeServer {
        use share_mailbox::{MailboxConfig, MailboxServer, RateKey, websocket_builder};
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let server = MailboxServer::new(MailboxConfig::default());
        runtime.spawn(async move {
            loop {
                let Ok((stream, peer)) = listener.accept().await else { continue };
                let Ok(admission) = server.admit(RateKey::new(peer.ip())) else { continue };
                let server = server.clone();
                tokio::spawn(async move {
                    if let Ok(Ok((_request, ws))) = tokio::time::timeout_at(admission.handshake_deadline(), websocket_builder().accept(stream)).await {
                        server.run_connection(ws, admission).await;
                    }
                });
            }
        });
        CodeServer { _runtime: runtime, url }
    }
}

/// The remote has sharing on and its session in the conversation view, and the hub made a share of it there.
#[cfg(unix)]
fn shared_on_the_remote() -> (Conversations, CodeServer, Value) {
    shared_on(Conversations::new(), &[])
}

#[cfg(unix)]
fn shared_on(c: Conversations, parts: &[&str]) -> (Conversations, CodeServer, Value) {
    let server = CodeServer::start();
    // The relay is never reached: a share only binds its endpoint and asks the code server for a code.
    c.f.machines.local.json(&["share", "settings", "--machine", REMOTE, "--enabled", "true", "--relay", "http://127.0.0.1:1", "--code-server", &server.url]);
    c.ask();
    let made = c.f.machines.local.json(&[&["share", "create", &Fixture::qualified()], parts].concat());
    (c, server, made)
}

#[cfg(unix)]
#[test]
fn a_machine_that_knows_no_documents_or_tasks_still_shares_without_them() {
    let older = Conversations::with_box_env(&[("KTRLR_TEST_VERSION", "0.0.1"), ("KTRLR_TEST_SURFACE_DROP", "share.create.documents, share.create.tasks")]);
    let (_c, _server, made) = shared_on(older, &["--documents", "false", "--tasks", "true"]);
    assert_eq!((made["machine"].as_str(), made["state"].as_str()), (Some(REMOTE), Some("pending")), "{made}");
    assert_ne!(made["tasks"], true, "guests see less than the call asked for: {made}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_create() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    assert!(id.starts_with("box/sh-"), "the share names the machine that hosts it: {made}");
    assert_eq!((made["machine"].as_str(), made["session"].as_str(), made["state"].as_str()), (Some(REMOTE), Some(Fixture::qualified().as_str()), Some("pending")), "{made}");
    assert!(made["code"].is_string(), "{made}");
    let on_box = c.f.machines.remote.json(&["share", "show", id.strip_prefix("box/").unwrap()]);
    assert_eq!((on_box["machine"].as_str(), on_box["session"].as_str()), (Some("local"), Some(format!("local/{SAME_ID}").as_str())), "box names itself local: {on_box}");
    let here = c.f.machines.local.json(&["share", "list", "--machine", "local"]);
    assert_eq!(here["shares"], json!([]), "the hub hosts nothing: {here}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_list() {
    let (c, _server, made) = shared_on_the_remote();
    let listed = c.f.machines.local.json(&["share", "list"]);
    let rows: Vec<(&str, &str)> = listed["shares"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap(), s["machine"].as_str().unwrap())).collect();
    assert_eq!(rows, [(made["id"].as_str().unwrap(), REMOTE)], "{listed}");
    let narrowed = c.f.machines.local.json(&["share", "list", "--machine", REMOTE]);
    assert_eq!(narrowed["shares"].as_array().unwrap().len(), 1, "{narrowed}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_show() {
    let (c, _server, made) = shared_on_the_remote();
    let shown = c.f.machines.local.json(&["share", "show", made["id"].as_str().unwrap()]);
    assert_eq!((shown["id"].as_str(), shown["machine"].as_str(), shown["state"].as_str()), (made["id"].as_str(), Some(REMOTE), Some("pending")), "{shown}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_stop() {
    let (c, _server, made) = shared_on_the_remote();
    let stopped = c.f.machines.local.json(&["share", "stop", made["id"].as_str().unwrap()]);
    assert_eq!((stopped["state"].as_str(), stopped["ended"]["reason"].as_str()), (Some("ended"), Some("stopped")), "{stopped}");
    let on_box = c.f.machines.remote.json(&["share", "list"]);
    assert_eq!(on_box["shares"][0]["state"], "ended", "the stop ran on box: {on_box}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_extend() {
    let (c, _server, made) = shared_on_the_remote();
    let before = made["ends_at"].as_u64().unwrap();
    let extended = c.f.machines.local.json(&["share", "extend", made["id"].as_str().unwrap()]);
    assert_eq!((extended["id"].as_str(), extended["ends_at"].as_u64()), (made["id"].as_str(), Some(before + 60 * 60 * 1000)), "{extended}");
    let on_box = c.f.machines.remote.json(&["share", "show", made["id"].as_str().unwrap().strip_prefix("box/").unwrap()]);
    assert_eq!(on_box["ends_at"].as_u64(), Some(before + 60 * 60 * 1000), "the extend ran on box: {on_box}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_allow() {
    let (c, _server, made) = shared_on_the_remote();
    let refused = c.f.machines.local.run(&["share", "allow", made["id"].as_str().unwrap(), "9"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && stderr.contains("has no guest 9"), "the remote answered that nobody holds that guest: {stderr}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_deny() {
    let (c, _server, made) = shared_on_the_remote();
    let refused = c.f.machines.local.run(&["share", "deny", made["id"].as_str().unwrap(), "9"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && stderr.contains("has no guest 9"), "the remote answered that nobody holds that guest: {stderr}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_remove() {
    let (c, _server, made) = shared_on_the_remote();
    let refused = c.f.machines.local.run(&["share", "remove", made["id"].as_str().unwrap(), "9"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && stderr.contains("has no guest 9"), "the remote answered that nobody holds that guest: {stderr}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_role() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let refused = c.f.machines.local.run(&["share", "role", id, "9", "viewer"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && stderr.contains("has no guest 9"), "the remote answered that nobody holds that guest: {stderr}");
    let editor = c.f.machines.local.run(&["share", "role", id, "9", "editor"]);
    let stderr = String::from_utf8_lossy(&editor.stderr);
    assert!(!editor.status.success() && stderr.contains("has no guest 9"), "the remote takes the editor role and answers that nobody holds that guest: {stderr}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_level() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let answered = c.f.machines.local.json(&["share", "level", id, "only_me"]);
    assert_eq!((answered["id"].as_str(), answered["level"].as_str()), (Some(id), Some("only_me")), "the remote answered its share with the id qualified: {answered}");
    let on_box = c.f.machines.remote.json(&["share", "show", id.strip_prefix("box/").unwrap()]);
    assert_eq!(on_box["level"], "only_me", "the level changed on box: {on_box}");
    let nobody = c.f.machines.local.run(&["share", "level", "box/sh-none", "editors"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no share sh-none"), "the remote answered that it has no such share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_uninvite() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let answered = c.f.machines.local.json(&["share", "uninvite", id]);
    assert_eq!(answered["id"], id, "the remote answered its share with the id qualified: {answered}");
    assert!(answered.get("invite").is_none(), "a share with no link has none to turn off: {answered}");
    let nobody = c.f.machines.local.run(&["share", "uninvite", "box/sh-none"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no share sh-none"), "the remote answered that it has no such share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_link() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let none = c.f.machines.local.run(&["share", "link", id]);
    assert!(!none.status.success() && stderr(&none).contains("no invite link"), "the remote answered that its share has no link: {}", stderr(&none));

    let renewed = c.f.machines.local.json(&["share", "invite", id, "--link-uses", "2"]);
    assert!(renewed["invite"].is_object() && renewed["invite"].get("link").is_none(), "the view says the link's state and never its text: {renewed}");
    let answered = c.f.machines.local.json(&["share", "link", id]);
    let link = answered["link"].as_str().unwrap_or_else(|| panic!("share.link answers the link: {answered}"));
    assert!(link.starts_with("ktrlr://join#invite-"), "{link}");
    let payload = link.strip_prefix("ktrlr://join#invite-").unwrap();
    let shown = c.f.machines.local.json(&["share", "show", id]);
    assert!(!shown.to_string().to_lowercase().contains(payload), "share.show never carries the secret: {shown}");
    let nobody = c.f.machines.local.run(&["share", "link", "box/sh-none"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no share sh-none"), "{}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_typing() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let typed = c.f.machines.local.run(&["share", "typing", id, "true"]);
    assert!(typed.status.success(), "the hub routed the call to the share's machine: {}", stderr(&typed));
    let nobody = c.f.machines.local.run(&["share", "typing", "box/sh-none", "true"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no share sh-none"), "the remote answered that it has no such share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_typing() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let dropped = c.f.machines.local.run(&["share", "joined_typing", id, "true"]);
    assert!(dropped.status.success(), "a share that cannot send typing drops it and still answers: {}", stderr(&dropped));
    let nobody = c.f.machines.local.run(&["share", "joined_typing", "box/sj-none", "true"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no joined share sj-none"), "the remote answered that it holds no such joined share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_chat() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let said = c.f.machines.local.run(&["share", "chat", id, "hello"]);
    assert!(said.status.success(), "the hub routed the call to the share's machine: {}", stderr(&said));
    let nobody = c.f.machines.local.run(&["share", "chat", "box/sh-none", "hello"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no share sh-none"), "the remote answered that it has no such share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_chat() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let refused = c.f.machines.local.run(&["share", "joined_chat", id, "hello"]);
    assert!(!refused.status.success() && stderr(&refused).contains("not live"), "a share that is not live refuses a line and sends nothing: {}", stderr(&refused));
    let nobody = c.f.machines.local.run(&["share", "joined_chat", "box/sj-none", "hello"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no joined share sj-none"), "the remote answered that it holds no such joined share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_answer() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let refused = c.f.machines.local.run(&["share", "answer", id, "ask-1", "--allow"]);
    assert!(!refused.status.success() && stderr(&refused).contains("cannot answer the agent"), "a share that is not live answers nothing: {}", stderr(&refused));
    let nobody = c.f.machines.local.run(&["share", "answer", "box/sj-none", "ask-1"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no joined share sj-none"), "the remote answered that it holds no such joined share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_stop() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let dropped = c.f.machines.local.run(&["share", "joined_stop", id]);
    assert!(dropped.status.success(), "a share that cannot send stop drops it and still answers: {}", stderr(&dropped));
    let nobody = c.f.machines.local.run(&["share", "joined_stop", "box/sj-none"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no joined share sj-none"), "the remote answered that it holds no such joined share: {}", stderr(&nobody));
}

#[cfg(unix)]
#[test]
fn two_machines_share_invite() {
    let (c, _server, made) = shared_on_the_remote();
    let refused = c.f.machines.local.run(&["share", "invite", made["id"].as_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && stderr.contains("code out"), "the remote answered that its share has a code: {stderr}");
}

/// The remote can join shares: its code server answers, so a code nobody made fails at once with a plain error.
#[cfg(unix)]
fn remote_joining() -> (Conversations, CodeServer, Value) {
    let c = Conversations::new();
    let server = CodeServer::start();
    c.f.machines.local.json(&["share", "settings", "--machine", REMOTE, "--relay", "http://127.0.0.1:1", "--code-server", &server.url]);
    let started = c.f.machines.local.json(&["share", "join", "4242-zinc-zenith-amber", "--name", "Alex", "--machine", REMOTE]);
    (c, server, started)
}

#[cfg(unix)]
#[test]
fn two_machines_share_join() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    assert!(id.starts_with("box/sj-"), "the joined share names the machine that holds it: {started}");
    assert_eq!((started["machine"].as_str(), started["state"].as_str(), started["name"].as_str()), (Some(REMOTE), Some("pairing"), Some("Alex")), "{started}");
    let on_box = c.f.machines.remote.json(&["share", "list"]);
    assert_eq!(on_box["joined"].as_array().unwrap().len(), 1, "the share lives on box: {on_box}");
    assert_eq!(on_box["joined"][0]["machine"], "local", "box names itself local: {on_box}");
    let here = c.f.machines.local.json(&["share", "list", "--machine", "local"]);
    assert_eq!(here["joined"], json!([]), "the hub joined nothing: {here}");
    let listed = c.f.machines.local.json(&["share", "list"]);
    assert_eq!(listed["joined"].as_array().unwrap().iter().map(|j| (j["id"].as_str().unwrap(), j["machine"].as_str().unwrap())).collect::<Vec<_>>(), [(id, REMOTE)], "{listed}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    let failed = test_support::wait_for_some("the joined share fails", || {
        let shown = c.f.machines.local.json(&["share", "joined", id]);
        (shown["state"] == "failed").then_some(shown)
    });
    assert_eq!((failed["id"].as_str(), failed["machine"].as_str()), (Some(id), Some(REMOTE)), "{failed}");
    assert!(failed["error"].as_str().unwrap().contains("not valid, has run out or was already used"), "{failed}");
    let bare = id.strip_prefix("box/").unwrap();
    assert_eq!(c.f.machines.remote.json(&["share", "joined", bare])["state"], "failed", "the read ran on box");
}

/// The joined share lives on box and holds no image: the words of the refusal are box's.
#[cfg(unix)]
#[test]
fn two_machines_share_joined_image() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let refused = c.f.machines.local.run(&["share", "joined_image", id, "img-none"]);
    assert!(!refused.status.success(), "box holds no such image");
    assert!(stderr(&refused).contains("holds no image img-none"), "box answered: {}", stderr(&refused));
    let bare = id.strip_prefix("box/").unwrap();
    let on_box = c.f.machines.remote.run(&["share", "joined_image", bare, "img-none"]);
    assert!(stderr(&on_box).contains("holds no image img-none"), "{}", stderr(&on_box));
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_tasks() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    let read = c.f.machines.local.json(&["share", "joined_tasks", id, "k-none"]);
    assert_eq!((read["joined"].as_str(), read["machine"].as_str(), read["listed"].as_bool(), read["tasks"].clone()), (Some(id), Some(REMOTE), Some(false), json!([])), "{read}");
    let bare = id.strip_prefix("box/").unwrap();
    let here = c.f.machines.local.run(&["share", "joined_tasks", bare]);
    assert!(!here.status.success(), "this machine joined no such share: {}", stderr(&here));
}

#[cfg(unix)]
#[test]
fn two_machines_share_leave() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let closed = c.f.machines.local.json(&["share", "leave", id]);
    assert_eq!((closed["id"].as_str(), closed["state"].as_str()), (Some(id), Some("failed")), "{closed}");
    assert_eq!(c.f.machines.remote.json(&["share", "list"])["joined"], json!([]), "the close ran on box and forgot it");
    let gone = c.f.machines.local.run(&["share", "joined", id]);
    assert!(!gone.status.success(), "{}", stderr(&gone));
}

/// A proposal that does not exist is answered by the machine that hosts the share: the hub has no such share, so the words are box's.
#[cfg(unix)]
#[test]
fn two_machines_share_approve() {
    let (c, _server, made) = shared_on_the_remote();
    let refused = c.f.machines.local.run(&["share", "approve", made["id"].as_str().unwrap(), "pr-none"]);
    assert!(!refused.status.success(), "no proposal to approve");
    assert!(stderr(&refused).contains("has no proposal pr-none"), "box answered: {}", stderr(&refused));
    // Only checks that an agent's call still reaches box. The hub's on_behalf_of fill is tested in machines::route and share::ops.
    let share = made["id"].as_str().unwrap();
    let as_agent = c.f.machines.local.run_as("s-caller", &["share", "approve", share, "pr-none"]);
    assert!(stderr(&as_agent).contains("has no proposal pr-none"), "box took the call an agent made on the hub: {}", stderr(&as_agent));
}

/// The decision log is box's own store: it answers for a share that ended, with the hub's qualified ids, whichever of `machine` and the share's id names box.
/// A guest is needed to make a real decision, and these machines have none, so the row is written the way box's daemon writes it.
#[cfg(unix)]
#[test]
fn two_machines_share_decisions() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let bare = id.strip_prefix("box/").unwrap();
    c.f.machines.local.json(&["share", "stop", id]);
    let decision = |proposal: &str, at: u64| sessions::share_decisions::ShareDecisionRow {
        machine: "local".into(),
        share: bare.into(),
        session: SAME_ID.into(),
        agent: "claude".into(),
        conversation: None,
        guest: 1,
        guest_name: "Alex Kim".into(),
        proposal: proposal.into(),
        digest: "ab".repeat(32),
        text_len: 12,
        decision: "approved".into(),
        decided_kind: "person".into(),
        decided_by: "person".into(),
        on_behalf_of: None,
        decided_at: at,
        item: None,
        guest_role: None,
    };
    let store = sessions::SessionStore::open(&c.f.machines.remote.path("data/sessions.db")).unwrap();
    store.record_share_decision(&decision("pr-1", 10)).unwrap();
    store.record_share_decision(&decision("pr-2", 20)).unwrap();

    let by_machine = c.f.machines.local.json(&["share", "decisions", "--machine", REMOTE]);
    let proposals = |answer: &Value| answer["decisions"].as_array().unwrap().iter().map(|d| d["proposal"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(proposals(&by_machine), ["pr-2", "pr-1"], "newest first: {by_machine}");
    for d in by_machine["decisions"].as_array().unwrap() {
        assert_eq!((d["machine"].as_str(), d["share"].as_str(), d["session"].as_str()), (Some(REMOTE), Some(id), Some(Fixture::qualified().as_str())), "{d}");
    }

    let by_share = c.f.machines.local.json(&["share", "decisions", "--share", id, "--limit", "1"]);
    assert_eq!(proposals(&by_share), ["pr-2"], "the share's machine routes it, and the limit applies: {by_share}");
    let by_session = c.f.machines.local.json(&["share", "decisions", "--session", &Fixture::qualified()]);
    assert_eq!(proposals(&by_session), ["pr-2", "pr-1"], "{by_session}");
    let here = c.f.machines.local.json(&["share", "decisions"]);
    assert_eq!(here["decisions"], json!([]), "the hub's own log has none: {here}");

    let split = c.f.machines.local.run(&["share", "decisions", "--machine", "local", "--share", id]);
    assert!(!split.status.success(), "an id of box and the machine local disagree");
    assert!(stderr(&split).contains("two machines"), "{}", stderr(&split));
}

#[cfg(unix)]
#[test]
fn two_machines_share_reject() {
    let (c, _server, made) = shared_on_the_remote();
    let refused = c.f.machines.local.run(&["share", "reject", made["id"].as_str().unwrap(), "pr-none"]);
    assert!(!refused.status.success(), "no proposal to reject");
    assert!(stderr(&refused).contains("has no proposal pr-none"), "box answered: {}", stderr(&refused));
}

/// A joined share that failed is not live: box refuses the proposal in its own words.
#[cfg(unix)]
#[test]
fn two_machines_share_propose() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let refused = c.f.machines.local.run(&["share", "propose", id, "hello"]);
    assert!(!refused.status.success(), "a share that failed takes no proposal");
    assert!(stderr(&refused).contains("the share is not live"), "box answered: {}", stderr(&refused));
}

#[cfg(unix)]
#[test]
fn two_machines_share_withdraw() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    test_support::wait_for_some("the joined share fails", || (c.f.machines.local.json(&["share", "joined", id])["state"] == "failed").then_some(()));
    let refused = c.f.machines.local.run(&["share", "withdraw", id, "pr-none"]);
    assert!(!refused.status.success(), "nothing of this guest's to withdraw");
    assert!(stderr(&refused).contains("no proposal pr-none of yours"), "box answered: {}", stderr(&refused));
}

/// Two people who share a login name: the hub works for one, box for the other.
fn two_users() -> (Machines, String, String) {
    let (machines, local_id, remote_id) = memory_machines();
    machines.local.json(&["user", "set", "hayden-a"]);
    machines.remote.json(&["user", "set", "hayden-b"]);
    (machines, local_id, remote_id)
}

#[test]
fn a_private_memory_stays_out_of_other_users_lists_across_machines() {
    let (machines, local_id, remote_id) = two_users();
    let theirs = machines.remote.json(&["memory", "add", "hayden-b likes tabs", "--scope", "repo/acme/app", "--visibility", "private"]);
    let theirs_id = format!("box/{}", theirs["id"].as_str().unwrap().strip_prefix("local/").unwrap());
    let mine = machines.local.json(&["memory", "add", "hayden-a likes spaces", "--scope", "repo/acme/app", "--visibility", "private", "--machine", REMOTE]);
    let mine_id = mine["id"].as_str().unwrap().to_owned();
    assert_eq!((mine["author"]["user"].as_str(), mine["visibility"].as_str()), (Some("hayden-a"), Some("private")), "the hub's user owns what it writes on box: {mine}");

    let ids = |listed: &Value| listed["memories"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let hub = machines.local.json(&["memory", "list", "--scope", "repo/acme/app"]);
    let mut want = vec![local_id.clone(), remote_id.clone(), mine_id.clone()];
    let mut got = ids(&hub);
    want.sort();
    got.sort();
    assert_eq!(got, want, "the hub lists box's rows for its own user: {hub}");
    let every = machines.local.json(&["memory", "list", "--scope", "repo/acme/app", "--include-private"]);
    assert!(ids(&every).contains(&theirs_id), "{every}");

    let on_box = machines.remote.json(&["memory", "list", "--scope", "repo/acme/app"]);
    let on_box = ids(&on_box);
    assert!(
        on_box.iter().any(|id| id.ends_with(theirs_id.strip_prefix("box/").unwrap())) && !on_box.iter().any(|id| id.ends_with(mine_id.strip_prefix("box/").unwrap())),
        "box's own user sees its own, not the hub user's: {on_box:?}"
    );

    let recalled = machines.local.json(&["memory", "recall", "--repo", "acme/app", "--machine", "all"]);
    assert!(!ids(&recalled).contains(&theirs_id), "{recalled}");
    let searched = machines.local.json(&["memory", "search", "likes"]);
    assert_eq!(ids(&searched), [mine_id.clone()], "{searched}");

    let copy = machines.local.json(&["memory", "copy", &theirs_id, "--to", "local"]);
    assert_eq!((copy["author"]["user"].as_str(), copy["visibility"].as_str()), (Some("hayden-b"), Some("private")), "a copy keeps its owner and visibility: {copy}");
    let here = machines.local.json(&["memory", "list", "--machine", "local"]);
    assert!(!ids(&here).contains(&copy["id"].as_str().unwrap().to_owned()), "the copy stays out of the hub user's list: {here}");
}

/// t-mnhmjz2t: the Personal project lists `--mine`: the hub user's own memories, shared and private, in every scope and
/// on every machine, and none of another user's. A bare `user` scope is the author's `user/<name>`.
#[test]
fn mine_lists_the_hub_users_own_memories_from_every_machine() {
    let (machines, _, _) = two_users();
    let here = machines.local.json(&["memory", "add", "hayden-a reviews on Fridays", "--scope", "user"]);
    assert_eq!(here["scope"], "user/hayden-a", "{here}");
    let there = machines.local.json(&["memory", "add", "hayden-a prefers rebase", "--scope", "user", "--visibility", "private", "--machine", REMOTE]);
    assert_eq!(there["scope"], "user/hayden-a", "the hub's user owns it on box too: {there}");
    let in_repo = machines.local.json(&["memory", "add", "hayden-a: acme/app needs the vpn", "--scope", "repo/acme/app", "--machine", REMOTE]);
    let theirs = machines.remote.json(&["memory", "add", "hayden-b likes tabs", "--scope", "user", "--visibility", "private"]);
    assert_eq!(theirs["scope"], "user/hayden-b", "{theirs}");

    let ids = |listed: &Value| {
        let mut ids = listed["memories"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        ids.sort();
        ids
    };
    let mine = machines.local.json(&["memory", "list", "--mine"]);
    let mut want = [here["id"].as_str().unwrap().to_owned(), there["id"].as_str().unwrap().to_owned(), in_repo["id"].as_str().unwrap().to_owned()];
    want.sort();
    assert_eq!(ids(&mine), want, "the logins' memories and hayden-b's stay out: {mine}");
    let on_box = machines.remote.json(&["memory", "list", "--mine"]);
    assert_eq!(on_box["memories"].as_array().unwrap().len(), 1, "box's own user owns only its own: {on_box}");
    let refused = machines.local.run(&["memory", "add", "x", "--scope", "user/"]);
    assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
}

#[test]
fn an_offline_machine_lists_its_memories_from_the_cache_marked_stale() {
    let (machines, local_id, remote_id) = two_users();
    let (mut events, _) = subscribe_to(&machines.local, &["memories"]);
    let on_box = |added: &Value| format!("box/{}", added["id"].as_str().unwrap().strip_prefix("local/").unwrap());
    let theirs = machines.remote.json(&["memory", "add", "hayden-b likes tabs", "--scope", "repo/acme/app", "--visibility", "private"]);
    events.next_line(Duration::from_secs(10), is_event_of(REMOTE)).expect("the private memory's event");
    let hazard = machines.remote.json(&["memory", "add", "Migrations lock a table", "--scope", "repo/acme/app", "--kind", "hazard", "--path", "db/**"]);
    events.next_line(Duration::from_secs(10), is_event_of(REMOTE)).expect("the hazard's event");
    machines.remote.json(&["memory", "edit", hazard["id"].as_str().unwrap(), "--title", "Migrations lock the users table"]);
    events.next_line(Duration::from_secs(10), is_event_of(REMOTE)).expect("the edit's event");

    assert_eq!(machines.remote.json(&["daemon", "stop"])["stopped"], true);
    machines.local.wait_for_link(REMOTE, "offline");

    let started = Instant::now();
    let listed = machines.local.json(&["memory", "list", "--scope", "repo/acme/app"]);
    assert!(started.elapsed() < Duration::from_secs(3), "an offline machine must not hold the list: {:?}", started.elapsed());
    let mut there: Vec<&str> = memory_ids(&listed).into_iter().filter(|(_, machine)| *machine == REMOTE).map(|(id, _)| id).collect();
    there.sort();
    let hazard_id = on_box(&hazard);
    let mut want = vec![remote_id.as_str(), hazard_id.as_str()];
    want.sort();
    assert_eq!(there, want, "box's shared rows, without hayden-b's private one: {listed}");
    let edited = listed["memories"].as_array().unwrap().iter().find(|m| m["id"] == on_box(&hazard)).unwrap();
    assert_eq!(
        (edited["title"].as_str(), edited["kind"].as_str(), edited["user"].as_str()),
        (Some("Migrations lock the users table"), Some("hazard"), Some("hayden-b")),
        "the edit's event moved the cache: {edited}"
    );
    let status = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert_eq!((status["state"].as_str(), status["stale"].as_bool()), (Some("offline"), Some(true)), "{status}");
    assert!(status["as_of"].is_string() && status["error"].is_string(), "{status}");
    assert!(memory_ids(&listed).contains(&(local_id.as_str(), "local")), "the local rows are live: {listed}");

    let every = machines.local.json(&["memory", "list", "--scope", "repo/acme/app", "--include-private"]);
    assert!(memory_ids(&every).iter().any(|(id, _)| *id == on_box(&theirs)), "{every}");
    let by_path = machines.local.json(&["memory", "list", "--path", "db/schema.sql", "--machine", REMOTE]);
    assert_eq!(memory_ids(&by_path), [(hazard_id.as_str(), REMOTE)], "the filters apply to cached rows: {by_path}");
}

// ---- actions -----------------------------------------------------------------
//
// Each machine reads its own actions.yml. Both define `show` and write what they were given to a file of their own, so a test sees which machine ran.

fn actions_file(scratch: &Scratch, who: &str) -> String {
    let out = scratch.path("out");
    std::fs::create_dir_all(&out).unwrap();
    let script = format!("printf '%s|%s|%s' \"$KTRLR_ITEM_TITLE\" \"$KTRLR_ITEM_ID_QUALIFIED\" \"$KTRLR_INPUT_WHO\" > \"$OUT/{who}.txt\"");
    json!({"actions": [
        {"id": "show", "label": format!("Show on {who}"), "type": "shell", "applies_to": ["pr"], "command": script, "env": {"OUT": out.to_str().unwrap()},
         "inputs": [{"name": "who", "label": "Who", "type": "text", "default": who}]},
        {"id": format!("only-{who}"), "label": "Only here", "type": "shell", "command": "true"},
        {"id": "where", "label": "Where", "type": "shell", "targets": ["session"], "env": {"OUT": out.to_str().unwrap()},
         "command": format!("printf '%s|%s|%s' \"$KTRLR_SESSION_NAME\" \"$KTRLR_SESSION_ID\" \"$(pwd)\" > \"$OUT/{who}-session.txt\"")},
    ]})
    .to_string()
}

fn actions_machines() -> Machines {
    let machines = Machines::new();
    seed_inbox(&machines.local, "Local PR");
    seed_inbox(&machines.remote, "Box PR");
    machines.local.write_file("config/actions.yml", &actions_file(&machines.local, "hub"));
    machines.remote.write_file("config/actions.yml", &actions_file(&machines.remote, "box"));
    machines.link(json!({}));
    wait_for("both daemons to poll once", || machines.local.gh_calls() >= 1 && machines.remote.gh_calls() >= 1);
    machines
}

fn action_ids(listed: &Value) -> Vec<&str> {
    listed["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect()
}

#[test]
fn two_machines_action_list() {
    let machines = actions_machines();
    let here = machines.local.json(&["action", "list"]);
    assert_eq!((here["machine"].as_str(), action_ids(&here)), (Some("local"), vec!["show", "only-hub", "where"]), "{here}");
    let there = machines.local.json(&["action", "list", "--machine", REMOTE]);
    assert_eq!((there["machine"].as_str(), action_ids(&there)), (Some(REMOTE), vec!["show", "only-box", "where"]), "{there}");
    assert_eq!(there["actions"][0]["label"], "Show on box");
    let own = machines.remote.json(&["action", "list"]);
    assert_eq!((own["machine"].as_str(), action_ids(&own)), (Some("local"), vec!["show", "only-box", "where"]), "the box lists its own file as local: {own}");
    let filtered = machines.local.json(&["action", "list", "--machine", REMOTE, "--kind", "issue"]);
    assert_eq!(action_ids(&filtered), ["only-box"], "{filtered}");
    let unknown = machines.local.run(&["action", "list", "--machine", "nowhere"]);
    assert_eq!(unknown.status.code(), Some(3), "{}", String::from_utf8_lossy(&unknown.stderr));
}

#[cfg(unix)]
#[test]
fn two_machines_action_run() {
    let machines = actions_machines();
    let hub_file = machines.local.path("out/hub.txt");
    let box_file = machines.remote.path("out/box.txt");

    // The hub's action on the box's item: the hub reads the item from the box and runs its own command with that item.
    let hub = machines.local.json(&["action", "run", "show", "--item", "box/i-same0001"]);
    assert_eq!(hub["run"]["machine"], "local", "{hub}");
    wait_for("the hub's run to end", || machines.local.json(&["run", "show", hub["run"]["id"].as_str().unwrap()])["run"]["status"] == "succeeded");
    assert_eq!(std::fs::read_to_string(&hub_file).unwrap(), "Box PR|box/i-same0001|hub", "the box's item, on the hub");
    assert!(!box_file.exists(), "the box ran nothing");

    // The same action on the box, with its own item, by the box's actions.yml.
    let there = machines.local.json(&["action", "run", "show", "--machine", REMOTE, "--item", "box/i-same0001", "--inputs", r#"{"who": "me"}"#]);
    assert_eq!(there["run"]["machine"], REMOTE, "{there}");
    assert!(there["run"]["id"].as_str().unwrap().starts_with("box/r-"), "{there}");
    // The shell's redirect makes the file before the command writes it, so wait for the run to end.
    wait_for("the box's run to end", || machines.local.json(&["run", "show", there["run"]["id"].as_str().unwrap()])["run"]["status"] == "succeeded");
    assert_eq!(std::fs::read_to_string(&box_file).unwrap(), "Box PR|local/i-same0001|me", "the box's item and input, by the box");
    assert_eq!(std::fs::read_to_string(&hub_file).unwrap(), "Box PR|box/i-same0001|hub", "the hub's file did not change");

    let refused = machines.local.run(&["action", "run", "show", "--machine", REMOTE, "--item", "i-same0001"]);
    assert_eq!(refused.status.code(), Some(2), "an item of the hub has no name on the box: {}", String::from_utf8_lossy(&refused.stderr));
    let unknown_input = machines.local.run(&["action", "run", "only-hub", "--item", "box/i-same0001", "--inputs", r#"{"x": "1"}"#]);
    assert_eq!(unknown_input.status.code(), Some(2), "{}", String::from_utf8_lossy(&unknown_input.stderr));
}

/// A session action runs on the session's machine, by that machine's actions.yml, in the session's folder.
#[cfg(unix)]
#[test]
fn two_machines_session_action_runs_where_the_session_is() {
    let machines = actions_machines();
    let folder = common::folder("ktrl-action-");
    let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
    let session = machines.local.json(&["session", "create", "Boxed", "--path", &path, "--no-agent", "--machine", REMOTE]);
    let id = session["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("box/"), "{session}");

    let started = machines.local.json(&["action", "run", "where", "--session", &id]);
    assert_eq!(started["run"]["machine"], REMOTE, "no --machine: the session's machine runs it: {started}");
    let box_file = machines.remote.path("out/box-session.txt");
    // The shell's redirect makes the file before the command writes it, so wait for the run to end.
    wait_for("the box's session action to end", || machines.local.json(&["run", "show", started["run"]["id"].as_str().unwrap()])["run"]["status"] == "succeeded");
    let local_id = format!("local/{}", id.trim_start_matches("box/"));
    assert_eq!(std::fs::read_to_string(&box_file).unwrap(), format!("Boxed|{local_id}|{path}"), "the box names its own session local");
    assert!(!machines.local.path("out/hub-session.txt").exists(), "the hub ran nothing");

    let refused = machines.local.run(&["action", "run", "where", "--session", &id, "--machine", "local"]);
    assert_eq!(refused.status.code(), Some(2), "a session action runs on its session's machine: {}", String::from_utf8_lossy(&refused.stderr));
}

// ---- conversation ops through the hub ---------------------------------------
//
// Both machines hold the same session with a stub claude of their own. The
// remote's stub logs every record it reads, so the remote's own process shows
// that the op reached it, and the local stub's empty log shows it went nowhere else.

/// A `claude` that speaks the stream-json protocol for one turn: it asks to run a Write, and answers done when allowed.
/// It appends every line it reads to `claude.stdin` beside it.
#[cfg(unix)]
const STUB_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.stdin"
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

/// A claude that starts a background shell on the first message: the call `sh` runs task `b3f`, whose output file sits beside the
/// stub on its machine. A `stop_task` request ends the task, as claude reports it.
#[cfg(unix)]
const STUB_CLAUDE_BACKGROUND: &str = r#"#!/bin/sh
out="$(dirname "$0")/b3f.output"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.stdin"
  case "$line" in
    *'"subtype":"stop_task"'*)
      printf '{"type":"system","subtype":"task_notification","task_id":"b3f","tool_use_id":"sh","status":"stopped","output_file":"%s","summary":"Start the preview"}\n' "$out" ;;
    *'"type":"user"'*)
      printf 'serving on the box\n' > "$out"
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"sh","name":"Bash","input":{"command":"zensical serve","description":"Start the preview","run_in_background":true}}]}}'
      printf '%s\n' '{"type":"system","subtype":"task_started","task_id":"b3f","tool_use_id":"sh","is_backgrounded":true,"task_type":"local_bash"}'
      printf '{"type":"user","tool_use_result":{"backgroundTaskId":"b3f","backgroundOutputPath":"%s"},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"sh","content":"Command running in background with ID: b3f."}]}}\n' "$out"
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"started"}' ;;
  esac
done
"#;

#[cfg(unix)]
struct Conversations {
    f: Fixture,
}

#[cfg(unix)]
impl Conversations {
    /// Both sessions are active claude sessions in their terminal view, and the hub is linked.
    fn new() -> Conversations {
        Conversations::with_agent("claude", STUB_CLAUDE)
    }

    /// Like `new`, with `program` (a stub script named after the agent) as the agent of both sessions.
    fn with_agent(program: &str, stub: &str) -> Conversations {
        Conversations::seeded(program, stub, None, &[])
    }

    /// Like `new`, with `box_env` for the remote's daemon, such as the hooks that make it answer as an older one.
    fn with_box_env(box_env: &[(&str, &str)]) -> Conversations {
        Conversations::seeded("claude", STUB_CLAUDE, None, box_env)
    }

    /// Like `new`, with the remote session's claude started on conversation `remote_conversation`.
    fn with_remote_conversation(remote_conversation: &str) -> Conversations {
        Conversations::seeded("claude", STUB_CLAUDE, Some(remote_conversation), &[])
    }

    fn seeded(program: &str, stub: &str, remote_conversation: Option<&str>, box_env: &[(&str, &str)]) -> Conversations {
        let machines = Machines::new();
        let folder = common::folder("ktrl-folder-");
        let path = common::canonical(&folder.path()).to_string_lossy().into_owned();
        for scratch in [&machines.local, &machines.remote] {
            std::fs::create_dir_all(scratch.path("agent")).unwrap();
            scratch.write_executable(&format!("agent/{program}"), stub);
            scratch.write_file("allow-run", "");
            let conversation = if std::ptr::eq(scratch, &machines.remote) { remote_conversation } else { None };
            scratch.seed_agent_session(SAME_ID, SAME_NAME, &path, &scratch.path(&format!("agent/{program}")).to_string_lossy(), State::Active, conversation);
        }
        machines.local.link_to(REMOTE, &machines.remote.stdio_argv_with(box_env), json!({ "list_ms": 15_000 }));
        machines.local.wait_for_link(REMOTE, "connected");
        Conversations { f: Fixture { machines, folder } }
    }

    /// `ktrl conversation <verb> <args>` on the local machine.
    fn ktrl(&self, verb: &str, args: &[&str]) -> Value {
        self.f.machines.local.json(&[&["conversation", verb], args].concat())
    }

    fn show(&self) -> Value {
        self.ktrl("show", &[&Fixture::qualified()])
    }

    fn switch(&self, view: &str) -> Value {
        self.ktrl("switch", &[&Fixture::qualified(), view])
    }

    /// The remote session's conversation, shown through the hub, once `pick` accepts it.
    fn until(&self, pick: impl Fn(&Value) -> bool) -> Value {
        test_support::wait_for_some("the conversation to change", || Some(self.show()).filter(|view| pick(view)))
    }

    /// Sends a message to the remote session and waits for its stub to ask for the Write.
    fn ask(&self) -> Value {
        self.switch("conversation");
        self.ktrl("send", &[&Fixture::qualified(), "make a file"]);
        self.until(|v| v["status"] == "blocked")
    }

    /// What the remote's claude read; the local's must have read nothing.
    /// Sends a message to the remote session, whose stub must be `STUB_CLAUDE_BACKGROUND`, and waits for its background shell.
    fn start_background(&self) -> Value {
        self.switch("conversation");
        self.ktrl("send", &[&Fixture::qualified(), "start the preview"]);
        self.until(|v| background_status(v) == Some("running".to_owned()))
    }

    fn remote_stdin(&self) -> String {
        assert!(!self.f.machines.local.path("agent/claude.stdin").exists(), "the local claude got input");
        std::fs::read_to_string(self.f.machines.remote.path("agent/claude.stdin")).unwrap_or_default()
    }
}

/// Agent `name` of a session record.
#[cfg(unix)]
fn agent_of<'a>(session: &'a Value, name: &str) -> &'a Value {
    session["agents"].as_array().and_then(|agents| agents.iter().find(|agent| agent["name"] == name)).unwrap_or_else(|| panic!("the session has no agent {name}: {session}"))
}

/// The first agent of a session record that is not closed.
#[cfg(unix)]
fn open_agent(session: &Value) -> &Value {
    session["agents"].as_array().and_then(|agents| agents.iter().find(|agent| agent["state"] != "closed")).unwrap_or_else(|| panic!("the session has no open agent: {session}"))
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_show() {
    let c = Conversations::new();
    let shown = c.show();
    assert_eq!(
        (shown["session"].as_str(), shown["machine"].as_str(), shown["view"].as_str(), shown["agent"].as_str()),
        (Some("box/s-same0001"), Some(REMOTE), Some("terminal"), Some("claude")),
        "{shown}"
    );

    c.switch("conversation");
    assert_eq!(c.show()["view"], "conversation");
    let here = c.ktrl("show", &[&format!("local/{SAME_ID}")]);
    assert_eq!((here["machine"].as_str(), here["view"].as_str()), (Some("local"), Some("terminal")), "the local session with the same id stays in its terminal: {here}");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_switch() {
    let c = Conversations::new();
    let switched = c.switch("conversation");
    assert_eq!((switched["session"].as_str(), switched["view"].as_str()), (Some("box/s-same0001"), Some("conversation")), "{switched}");
    assert_eq!(open_agent(&c.f.there())["view"], "conversation");
    assert_eq!(open_agent(&c.f.here())["view"], "terminal", "the local session must not change");

    let back = c.switch("terminal");
    assert_eq!(back["view"], "terminal", "{back}");
    assert_eq!(open_agent(&c.f.there())["view"], "terminal");
    let runs = std::fs::read_to_string(c.f.machines.remote.path("runs.log")).unwrap();
    assert!(runs.contains("agent/claude"), "the remote core started the agent terminal: {runs}");
    assert!(!c.f.machines.local.path("runs.log").exists(), "nothing started on the local machine");
}

/// The box's core has not answered the start of the terminal when the hub ends the agent. The end waits neither for that core nor for the switch,
/// which holds the call stream.
#[cfg(unix)]
#[test]
fn a_remote_agent_that_ends_during_its_switch_to_the_terminal_leaves_none() {
    for end in [["session", "stop"], ["conversation", "close"]] {
        let c = Conversations::new();
        c.switch("conversation");
        let (local, remote) = (&c.f.machines.local, &c.f.machines.remote);
        let qualified = Fixture::qualified();
        wait_for("the connection for ends", || ends_opened(local) == 1);
        remote.write_file("run-holds", "");
        std::thread::scope(|scope| {
            let switch = scope.spawn(|| local.run(&["conversation", "switch", &qualified, "terminal"]));
            wait_for("the box's core to get the start", || std::fs::read_to_string(remote.path("runs.log")).is_ok_and(|runs| runs.contains("agent/claude")));
            let ended = local.run(&[&end[..], &[&qualified]].concat());
            let core_answered = remote.path("terminals.json").exists() || switch.is_finished();
            std::fs::remove_file(remote.path("run-holds")).unwrap();
            assert!(ended.status.success(), "{end:?}: {}", stderr(&ended));
            assert!(!core_answered, "{end:?} waited for the box's core");
            assert!(!switch.join().unwrap().status.success(), "{end:?}: the switch says that the agent ended");
        });
        wait_for("the box to end the late terminal", || std::fs::read_to_string(remote.path("kills.log")).is_ok_and(|kills| kills.contains("t-late")));
        assert_eq!(std::fs::read_to_string(remote.path("terminals.json")).unwrap(), "[]", "{end:?}");
        let there = c.f.there();
        let expected = if end[0] == "session" { ("stopped", "stopped") } else { ("active", "closed") };
        assert_eq!((there["state"].as_str().unwrap(), agent_of(&there, "claude")["state"].as_str().unwrap()), expected, "{there}");
        assert_eq!(c.f.here()["state"], "active", "the session here with the same id goes on");
    }
}

/// How many times `hub` opened a connection for ends.
#[cfg(unix)]
fn ends_opened(hub: &Scratch) -> usize {
    std::fs::read_to_string(hub.path("data/daemon.log")).unwrap_or_default().matches("the connection for ends is open").count()
}

/// Links the fixture's machines again through a script that lets the first two connections through and runs `third` for each later one, with
/// the real transport in `$@`. Every connection writes its pid to `transport.pids`, in the order they came.
#[cfg(unix)]
fn link_with_third_connection(f: &Fixture, third: &str) {
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    local.write_executable("transport", &format!("#!/bin/sh\necho $$ >> \"$0.pids\"\nfor n in 1 2; do\n  mkdir \"$0.$n\" 2>/dev/null && exec \"$@\"\ndone\n{third}\n"));
    wait_for("the fixture's own connection for ends", || ends_opened(local) == 1);
    let argv = [vec![local.path("transport").display().to_string()], remote.stdio_argv()].concat();
    // The machine's daemon already runs, so a connection opens at once. The one that never answers takes all of connect_ms.
    local.link_to(REMOTE, &argv, json!({"connect_ms": 10_000, "list_ms": 15_000, "backoff_ms": [50]}));
    wait_for("the third connection", || transport_pids(local).len() >= 3);
    local.wait_for_link(REMOTE, "connected");
}

#[cfg(unix)]
fn transport_pids(hub: &Scratch) -> Vec<String> {
    std::fs::read_to_string(hub.path("transport.pids")).unwrap_or_default().lines().map(str::to_owned).collect()
}

#[cfg(unix)]
fn transport_runs(pid: &str) -> bool {
    let out = spawn::output(Command::new("ps").args(["-o", "stat=", "-p", pid])).unwrap();
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

/// A machine can refuse a third login, or wait for a touch that nobody gives. It stays online, and a stop goes over the call stream.
#[cfg(unix)]
#[test]
fn a_machine_that_lets_no_connection_for_ends_in_stays_online_and_a_stop_reaches_it() {
    for third in ["exit 255", "exec sleep 600"] {
        let f = Fixture::new(State::Active, State::Active);
        let local = &f.machines.local;
        link_with_third_connection(&f, third);
        local.json(&["session", "stop", &Fixture::qualified()]);
        assert_eq!(f.there()["state"], "stopped", "{third}");
        let log = || std::fs::read_to_string(local.path("data/daemon.log")).unwrap();
        wait_for("the hub to give the third connection up", || log().contains("cannot open a connection for ends"));
        let pids = transport_pids(local);
        assert!(pids.len() == 3 && !transport_runs(&pids[2]), "{third}: it is tried once, and nothing of it stays: {pids:?}");
        assert_eq!(local.link_state(REMOTE), "connected", "{third}");
        assert!(!log().contains("machine link lost"), "{third}: {}", log());
    }
}

#[cfg(unix)]
#[test]
fn a_connection_for_ends_that_breaks_opens_again_and_the_link_stays_up() {
    let f = Fixture::new(State::Active, State::Active);
    let local = &f.machines.local;
    link_with_third_connection(&f, "exec \"$@\"");
    wait_for("the connection for ends", || ends_opened(local) == 2);
    let broken = transport_pids(local)[2].clone();
    assert!(spawn::output(Command::new("kill").arg(&broken)).unwrap().status.success());
    local.json(&["session", "stop", &Fixture::qualified()]);
    assert_eq!(f.there()["state"], "stopped", "a stop at that moment goes out all the same");
    wait_for("another connection for ends", || transport_pids(local).len() == 4 && ends_opened(local) == 3);
    assert_eq!(local.link_state(REMOTE), "connected");
    let log = std::fs::read_to_string(local.path("data/daemon.log")).unwrap();
    assert!(!log.contains("machine link lost"), "{log}");

    local.run(&["daemon", "stop"]);
    let pids = transport_pids(local);
    wait_for("every transport to end with the hub", || !pids.iter().any(|pid| transport_runs(pid)));
}

/// A reconnect leaves no transport of the link before it behind.
#[cfg(unix)]
#[test]
fn a_reconnect_ends_the_old_connection_for_ends() {
    let f = Fixture::new(State::Active, State::Active);
    let local = &f.machines.local;
    link_with_third_connection(&f, "exec \"$@\"");
    wait_for("the connection for ends", || ends_opened(local) == 2);
    let old = transport_pids(local)[2].clone();
    local.json(&["machine", "connect", REMOTE]);
    wait_for("a new connection for ends", || ends_opened(local) == 3);
    wait_for("the old transport for ends to end", || !transport_runs(&old));
}

#[cfg(unix)]
#[test]
fn a_remote_recycle_or_delete_does_not_wait_for_another_call_to_the_machine() {
    for end in ["recycle", "delete"] {
        let f = Fixture::new(State::Active, State::Active);
        let (local, remote) = (&f.machines.local, &f.machines.remote);
        let qualified = Fixture::qualified();
        remote.write_file("allow-run", "");
        wait_for("the connection for ends", || ends_opened(local) == 1);
        remote.write_file("run-holds", "");
        std::thread::scope(|scope| {
            let open = scope.spawn(|| local.run(&["session", "open", &qualified, "shell"]));
            wait_for("the box's core to get the start", || std::fs::read_to_string(remote.path("runs.log")).is_ok_and(|runs| !runs.is_empty()));
            let ended = local.run(&["session", end, &qualified]);
            let core_answered = remote.path("terminals.json").exists() || open.is_finished();
            std::fs::remove_file(remote.path("run-holds")).unwrap();
            assert!(ended.status.success(), "{end}: {}", stderr(&ended));
            assert!(!core_answered, "{end} waited for the box's core");
            open.join().unwrap();
        });
    }
}

/// A stop goes over another connection than a start. One caller that waits for each answer keeps its order.
#[cfg(unix)]
#[test]
fn a_remote_session_that_is_stopped_and_then_started_runs() {
    let c = Conversations::new();
    let local = &c.f.machines.local;
    wait_for("the connection for ends", || ends_opened(local) == 1);
    for _ in 0..5 {
        local.json(&["session", "stop", &Fixture::qualified()]);
        local.json(&["session", "start", &Fixture::qualified()]);
        assert_eq!(c.f.there()["state"], "active");
    }
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_new() {
    let c = Conversations::with_remote_conversation("c-1");
    let renewed = c.ktrl("new", &[&Fixture::qualified()]);
    assert_eq!((renewed["session"].as_str(), renewed["view"].as_str()), (Some("box/s-same0001"), Some("terminal")), "{renewed}");
    let there = c.f.there();
    let new_id = open_agent(&there)["conversation"].as_str().expect("the remote session holds the new conversation's id");
    assert_ne!(new_id, "c-1", "{there}");
    assert!(open_agent(&c.f.here())["conversation"].is_null(), "the local session must not change");
    let runs = std::fs::read_to_string(c.f.machines.remote.path("runs.log")).unwrap();
    assert!(runs.contains("agent/claude") && runs.contains(new_id), "the remote core started claude on the new conversation: {runs}");
    assert!(!c.f.machines.local.path("runs.log").exists(), "nothing started on the local machine");
}

#[cfg(unix)]
#[test]
fn two_machines_session_switch() {
    let c = Conversations::with_remote_conversation("c-1");
    let remote = &c.f.machines.remote;
    // The remote's claude kept conversation c-1 in its folder; the local session's folder holds none.
    let project = remote.path("claude/projects").join(c.f.path().replace(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-', "-"));
    std::fs::create_dir_all(&project).unwrap();
    let records = [
        json!({"parentUuid": null, "isSidechain": false, "type": "user", "uuid": "u-1", "sessionId": "c-1", "message": {"role": "user", "content": "remember the codeword PLUM-5"}}),
        json!({"parentUuid": "u-1", "isSidechain": false, "type": "assistant", "uuid": "u-2", "sessionId": "c-1", "message": {"id": "m-1", "role": "assistant", "content": [{"type": "text", "text": "Remembered."}]}}),
    ];
    std::fs::write(project.join("c-1.jsonl"), records.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    remote.write_executable("agent/pi", "#!/bin/sh\n");
    let pi = remote.path("agent/pi").to_string_lossy().into_owned();

    let switched = c.f.machines.local.json(&["session", "switch", &Fixture::qualified(), "--to", &pi]);
    assert_eq!(switched["id"], "box/s-same0001", "{switched}");
    let new_id = open_agent(&switched)["conversation"].as_str().expect("the session holds pi's conversation id").to_owned();
    let there = c.f.there();
    assert_eq!((open_agent(&there)["conversation"].as_str(), open_agent(&there)["driver"].as_str()), (Some(new_id.as_str()), Some("pi")), "{there}");

    let sessions = remote.path("pi/sessions");
    let written: Vec<_> = std::fs::read_dir(&sessions).unwrap().flatten().flat_map(|dir| std::fs::read_dir(dir.path()).unwrap().flatten()).map(|e| e.path()).collect();
    assert_eq!(written.len(), 1, "{written:?}");
    let text = std::fs::read_to_string(&written[0]).unwrap();
    assert!(written[0].to_string_lossy().ends_with(&format!("_{new_id}.jsonl")) && text.contains("PLUM-5") && text.contains("Remembered."), "{text}");
    assert!(std::fs::read_to_string(project.join("c-1.jsonl")).unwrap().contains("PLUM-5"), "the old transcript stays");

    let here = c.f.here();
    assert_eq!((open_agent(&here)["name"].as_str(), open_agent(&here)["state"].as_str()), (Some("claude"), Some("running")), "the local session keeps its agent: {here}");
    assert!(open_agent(&here)["conversation"].is_null(), "{here}");
    assert!(!c.f.machines.local.path("pi").exists(), "nothing was written on the local machine");
    let runs = std::fs::read_to_string(remote.path("runs.log")).unwrap_or_default();
    assert!(runs.contains("agent/pi"), "the remote core started pi's terminal: {runs}");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_send() {
    let c = Conversations::new();
    let asking = c.ask();
    assert_eq!(asking["session"], "box/s-same0001", "{asking}");
    assert!(c.remote_stdin().contains("make a file"), "{}", c.remote_stdin());
    assert_eq!(c.f.there()["status"], "blocked", "the remote session shows its conversation's status");
    assert_ne!(c.f.here()["status"], "blocked");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_answer() {
    let c = Conversations::new();
    c.ask();
    c.ktrl("answer", &[&Fixture::qualified(), "r1", "--allow"]);
    let done = c.until(|v| v["status"] == "idle");
    assert!(done["items"].as_array().unwrap().iter().any(|i| i["kind"] == "assistant" && i["text"] == "done"), "{done}");
    assert!(c.remote_stdin().contains(r#""behavior":"allow""#), "{}", c.remote_stdin());

    let unknown = c.f.machines.local.run(&["conversation", "answer", &Fixture::qualified(), "r9", "--allow"]);
    assert_eq!(unknown.status.code(), Some(3), "the remote's own not_found comes back: {}", stderr(&unknown));
}

/// A fake ACP agent: answers the handshake, and each prompt with a thought, a message and one tool call that asks for
/// permission. It logs its arguments to `$0.args` and every line it reads to `$0.lines` before it answers.
#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn two_machines_conversation_acp_agent() {
    let c = Conversations::with_agent("gemini", STUB_ACP);
    let asking = c.ask();
    assert_eq!((asking["agent"].as_str(), asking["machine"].as_str()), (Some("gemini"), Some(REMOTE)), "{asking}");

    c.ktrl("answer", &[&Fixture::qualified(), "100", "--allow"]);
    let done = c.until(|v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["kind"] == "assistant" && i["text"] == "done"));
    assert_eq!((done["agent"].as_str(), done["machine"].as_str()), (Some("gemini"), Some(REMOTE)), "{done}");

    let remote = &c.f.machines.remote;
    let lines = std::fs::read_to_string(remote.path("agent/gemini.lines")).unwrap();
    assert!(lines.contains(r#""method":"session/prompt""#) && lines.contains(r#""optionId":"ok""#), "{lines}");
    let args = std::fs::read_to_string(remote.path("agent/gemini.args")).unwrap();
    assert!(args.starts_with("--acp"), "{args}");
    assert!(!c.f.machines.local.path("agent/gemini.lines").exists(), "the local machine ran the agent");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_image() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUg==";
    let c = Conversations::new();
    let with_image = STUB_CLAUDE.replace(r#""content":"written""#, &format!(r#""content":[{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{PNG}"}}}}]"#));
    c.f.machines.remote.write_executable("agent/claude", &with_image);
    c.ask();
    c.ktrl("answer", &[&Fixture::qualified(), "r1", "--allow"]);
    let done = c.until(|v| v["status"] == "idle");
    let image = done["items"].as_array().unwrap().iter().flat_map(|i| i["images"].as_array().cloned().unwrap_or_default()).next().unwrap_or_else(|| panic!("no image item: {done}"));
    let id = image["id"].as_str().unwrap();

    let shown = c.ktrl("image", &[&Fixture::qualified(), id]);
    assert_eq!((shown["machine"].as_str(), shown["media_type"].as_str(), shown["data"].as_str()), (Some(REMOTE), Some("image/png"), Some(PNG)), "the box answers its own image: {shown}");

    let here = c.f.machines.local.run(&["conversation", "image", &format!("local/{SAME_ID}"), id]);
    assert!(!here.status.success(), "the local session with the same id has no such image: {}", stderr(&here));
}

/// The status of the background task of call `sh` in a conversation view.
#[cfg(unix)]
fn background_status(view: &Value) -> Option<String> {
    view["items"].as_array()?.iter().find(|i| i["tool"]["id"] == "sh" || i["id"] == "sh").and_then(|i| i["tool"]["background"]["status"].as_str()).map(str::to_owned)
}

/// The output file is the remote's: the hub reads it there, and the local session with the same id has no such call.
#[cfg(unix)]
#[test]
fn two_machines_conversation_task_output() {
    let c = Conversations::with_agent("claude", STUB_CLAUDE_BACKGROUND);
    c.start_background();
    let read = c.ktrl("task_output", &[&Fixture::qualified(), "sh"]);
    assert_eq!((read["session"].as_str(), read["machine"].as_str(), read["call"].as_str()), (Some("box/s-same0001"), Some(REMOTE), Some("sh")), "{read}");
    assert!(read["output"].as_str().is_some_and(|o| o.contains("serving on the box")), "the box's output file: {read}");

    let here = c.f.machines.local.run(&["conversation", "task_output", &format!("local/{SAME_ID}"), "sh"]);
    assert!(!here.status.success(), "the local session with the same id started no task: {}", stderr(&here));
}

/// The stop goes to the remote claude's stdin only, and the remote's answer ends the task.
#[cfg(unix)]
#[test]
fn two_machines_conversation_task_stop() {
    let c = Conversations::with_agent("claude", STUB_CLAUDE_BACKGROUND);
    c.start_background();
    let stopped = c.ktrl("task_stop", &[&Fixture::qualified(), "sh"]);
    assert_eq!(stopped["session"], "box/s-same0001", "{stopped}");
    wait_for("the remote claude to read the stop", || c.remote_stdin().contains(r#""subtype":"stop_task""#));
    assert!(c.remote_stdin().contains(r#""task_id":"b3f""#), "the stop names the remote's task: {}", c.remote_stdin());
    c.until(|v| background_status(v) == Some("stopped".to_owned()));
}

/// A pi that starts a subagent in the background on the first message, as pi-subagents reports it, and ends it at the package's stop.
#[cfg(unix)]
const STUB_PI_SUBAGENT: &str = r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.stdin"
  case "$line" in
    *'"get_commands"'*)
      printf '%s\n' '{"id":"commands-1","type":"response","command":"get_commands","success":true,"data":{"commands":[{"name":"subagents-stop","source":"extension"}]}}' ;;
    *'/subagents-stop r1'*)
      printf '%s\n' '{"type":"message_end","message":{"role":"custom","customType":"subagent-notify","timestamp":9,"details":{"runs":[{"agent":"worker","status":"stopped","runId":"r1"}]}}}' ;;
    *'"type":"prompt"'*)
      printf '%s\n' '{"id":"x","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}' '{"type":"agent_start"}'
      printf '%s\n' '{"type":"tool_execution_start","toolCallId":"sub","toolName":"subagent","args":{"agent":"worker","task":"Look around"}}'
      printf '%s\n' '{"type":"tool_execution_end","toolCallId":"sub","toolName":"subagent","result":{"content":[],"details":{"mode":"single","runId":"r1","asyncId":"r1","asyncDir":"/nowhere/async-subagent-runs/r1","results":[]}},"isError":false}'
      printf '%s\n' '{"type":"agent_settled","aborted":false}' ;;
  esac
done
"#;

/// The stop goes to the remote pi only, and what that pi says ends the subagent.
#[cfg(unix)]
#[test]
fn two_machines_conversation_subagent_stop() {
    let c = Conversations::with_agent("pi", STUB_PI_SUBAGENT);
    c.switch("conversation");
    c.ktrl("send", &[&Fixture::qualified(), "look around"]);
    let subagent = |view: &Value| view["items"].as_array().and_then(|items| items.iter().find(|item| item["id"] == "sub")).map(|item| item["tool"]["subagents"][0].clone()).unwrap_or_default();
    c.until(|v| subagent(v)["can_stop"] == true);
    let stopped = c.ktrl("subagent_stop", &[&Fixture::qualified(), "sub", "0"]);
    assert_eq!(stopped["session"], "box/s-same0001", "{stopped}");
    c.until(|v| subagent(v)["status"] == "stopped");
    let read = std::fs::read_to_string(c.f.machines.remote.path("agent/pi.stdin")).unwrap();
    assert!(read.contains("/subagents-stop r1"), "{read}");
    assert!(!c.f.machines.local.path("agent/pi.stdin").exists(), "the local pi got input");
}

/// Both machines have a session with this id and a file of this subagent. The remote's is the one that opens.
#[cfg(unix)]
#[test]
fn two_machines_conversation_subagent_show() {
    let c = Conversations::with_agent("pi", STUB_PI_SUBAGENT);
    c.switch("conversation");
    c.ktrl("send", &[&Fixture::qualified(), "look around"]);
    let view = c.until(|v| v["items"].as_array().is_some_and(|items| items.iter().any(|item| item["tool"]["subagents"][0]["has_transcript"] == true)));
    let conversation = open_agent(&c.f.there())["conversation"].as_str().unwrap_or_else(|| panic!("no conversation id: {view}")).to_owned();
    let folder = common::canonical(&c.f.folder.path()).to_string_lossy().trim_start_matches('/').replace('/', "-");
    for (scratch, said) in [(&c.f.machines.local, "from local"), (&c.f.machines.remote, "from the box")] {
        let own = scratch.path(&format!("pi/sessions/--{folder}--/2026-12-24T10-00-00-000Z_{conversation}"));
        let child = own.join("r1/run-0");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(own.with_extension("jsonl"), "{\"type\":\"session\"}\n").unwrap();
        let message = json!({"type": "message", "id": "a", "parentId": null, "message": {"role": "user", "content": said, "timestamp": 1}});
        std::fs::write(child.join("session.jsonl"), format!("{{\"type\":\"session\"}}\n{message}\n")).unwrap();
    }
    let shown = c.ktrl("subagent_show", &[&Fixture::qualified(), "sub", "0"]);
    assert_eq!((&shown["session"], &shown["machine"], &shown["items"][0]["text"]), (&json!("box/s-same0001"), &json!("box"), &json!("from the box")), "{shown}");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_close() {
    let c = Conversations::new();
    let extra = json!({"address": "t2", "state": "live", "labels": {"ktrlr.session": SAME_ID, "ktrlr.role": "agent", "ktrlr.terminal": "claude-2"}});
    c.f.machines.remote.write_file("terminals.json", &json!([extra]).to_string());

    let switched = c.ktrl("switch", &[&Fixture::qualified(), "conversation", "--terminal", "claude-2"]);
    assert_eq!((switched["session"].as_str(), switched["terminal"].as_str(), switched["view"].as_str()), (Some("box/s-same0001"), Some("claude-2"), Some("conversation")), "{switched}");
    let there = c.f.there();
    assert_eq!(agent_of(&there, "claude-2")["view"], "conversation", "the box's session keeps the extra's view");
    assert_eq!(agent_of(&there, "claude")["view"], "terminal", "the first agent stays in its terminal");
    assert!(c.f.here()["agents"].as_array().unwrap().iter().all(|agent| agent["name"] != "claude-2"), "the local session with the same id must not change");
    let shown = c.ktrl("show", &[&Fixture::qualified(), "--terminal", "claude-2"]);
    assert_eq!((shown["machine"].as_str(), shown["view"].as_str()), (Some(REMOTE), Some("conversation")), "{shown}");

    let closed = c.ktrl("close", &[&Fixture::qualified(), "claude-2"]);
    assert_eq!(
        (closed["session"].as_str(), closed["machine"].as_str(), closed["terminal"].as_str(), closed["view"].as_str()),
        (Some("box/s-same0001"), Some(REMOTE), Some("claude-2"), Some("terminal")),
        "{closed}"
    );
    assert_eq!(agent_of(&c.f.there(), "claude-2")["state"], "closed", "the box closed the extra");
    let first = c.f.machines.local.run(&["conversation", "close", &Fixture::qualified(), "claude"]);
    assert!(first.status.success(), "the first agent closes like any other: {}", stderr(&first));
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_interrupt() {
    let c = Conversations::new();
    c.ask();
    let interrupted = c.ktrl("interrupt", &[&Fixture::qualified()]);
    assert_eq!(interrupted["session"], "box/s-same0001", "{interrupted}");
    wait_for("the remote claude to read the interrupt", || c.remote_stdin().contains(r#""subtype":"interrupt""#));
}

/// A person interrupts an agent because something goes wrong, so it must not wait for a start on the same machine.
#[cfg(unix)]
#[test]
fn a_remote_interrupt_does_not_wait_for_another_call_to_the_machine() {
    let c = Conversations::new();
    c.ask();
    let (local, remote) = (&c.f.machines.local, &c.f.machines.remote);
    let qualified = Fixture::qualified();
    wait_for("the connection for ends", || ends_opened(local) == 1);
    remote.write_file("run-holds", "");
    std::thread::scope(|scope| {
        let open = scope.spawn(|| local.run(&["session", "open", &qualified, "shell"]));
        wait_for("the box's core to get the start", || std::fs::read_to_string(remote.path("runs.log")).is_ok_and(|runs| !runs.is_empty()));
        let interrupted = local.run(&["conversation", "interrupt", &qualified]);
        let core_answered = remote.path("terminals.json").exists() || open.is_finished();
        std::fs::remove_file(remote.path("run-holds")).unwrap();
        assert!(interrupted.status.success(), "{}", stderr(&interrupted));
        assert!(!core_answered, "the interrupt waited for the start of the shell");
        open.join().unwrap();
    });
    wait_for("the remote claude to read the interrupt", || c.remote_stdin().contains(r#""subtype":"interrupt""#));
}

/// A claude that works on a message until it is interrupted.
#[cfg(unix)]
const STUB_CLAUDE_WORKS_UNTIL_STOPPED: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.stdin"
  case "$line" in
    *'"subtype":"interrupt"'*)
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"stopped"}' ;;
    *'"type":"user"'*)
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"working"}]}}' ;;
  esac
done
"#;

/// How many calls of `method` waited in `hub` for another call to the machine.
#[cfg(unix)]
fn waited_in_hub(hub: &Scratch, method: &str) -> usize {
    let log = std::fs::read_to_string(hub.path("data/daemon.log")).unwrap_or_default();
    log.lines().filter(|line| line.contains("a call waits for its turn") && line.contains(&format!("method=\"{method}\""))).count()
}

/// The person queues a message and then presses Stop, while another call holds the call stream. The stop goes ahead of the message in the hub,
/// so the box would take the message as one that asks the agent to go on. The hub gives it back instead.
#[cfg(unix)]
#[test]
fn a_message_that_waits_in_the_hub_does_not_run_after_a_stop_that_went_ahead() {
    let by_name = format!("{REMOTE}/{SAME_NAME}");
    for message in [&["conversation", "queue", "box/s-same0001", "q-1", "too late"][..], &["conversation", "send", "box/s-same0001", "too late"], &["conversation", "send", &by_name, "too late"]] {
        let c = Conversations::with_agent("claude", STUB_CLAUDE_WORKS_UNTIL_STOPPED);
        c.switch("conversation");
        c.ktrl("send", &[&Fixture::qualified(), "start"]);
        c.until(|v| v["status"] == "working");
        let (local, remote) = (&c.f.machines.local, &c.f.machines.remote);
        let qualified = Fixture::qualified();
        wait_for("the connection for ends", || ends_opened(local) == 1);
        remote.write_file("run-holds", "");
        std::thread::scope(|scope| {
            let open = scope.spawn(|| local.run(&["session", "open", &qualified, "shell"]));
            wait_for("the box's core to get the start", || std::fs::read_to_string(remote.path("runs.log")).is_ok_and(|runs| !runs.is_empty()));
            let late = scope.spawn(|| local.run(message));
            wait_for("the message to wait in the hub", || waited_in_hub(local, &message[..2].join(".")) == 1);
            let interrupted = local.run(&["conversation", "interrupt", &qualified]);
            wait_for("the box's agent to be idle", || remote.json(&["conversation", "show", SAME_ID])["status"] == "idle");
            std::fs::remove_file(remote.path("run-holds")).unwrap();
            assert!(interrupted.status.success(), "{}", stderr(&interrupted));
            let late = late.join().unwrap();
            assert!(open.join().unwrap().status.success(), "the stop of a turn leaves the start of a shell alone");
            assert!(!late.status.success(), "{message:?} went to the box after the stop");
            assert!(stderr(&late).contains("nothing changed"), "{}", stderr(&late));
        });
        assert!(!c.remote_stdin().contains("too late"), "{message:?} reached the agent");
        c.ktrl("send", &[&qualified, "go on"]);
        wait_for("a message after the stop to reach the agent", || c.remote_stdin().contains("go on"));
    }
}

/// The same with an open and a stop of the session: the open came first, so the session ends up stopped.
#[cfg(unix)]
#[test]
fn an_open_that_waits_in_the_hub_does_not_start_a_session_that_a_stop_ended() {
    let c = Conversations::new();
    let (local, remote) = (&c.f.machines.local, &c.f.machines.remote);
    let qualified = Fixture::qualified();
    wait_for("the connection for ends", || ends_opened(local) == 1);
    remote.write_file("run-holds", "");
    std::thread::scope(|scope| {
        let held = scope.spawn(|| local.run(&["session", "open", &qualified, "shell"]));
        wait_for("the box's core to get the start", || std::fs::read_to_string(remote.path("runs.log")).is_ok_and(|runs| !runs.is_empty()));
        let late = scope.spawn(|| local.run(&["session", "open", &qualified, "shell"]));
        wait_for("the second open to wait in the hub", || waited_in_hub(local, "session.open") == 1);
        let stopped = local.run(&["session", "stop", &qualified]);
        std::fs::remove_file(remote.path("run-holds")).unwrap();
        assert!(stopped.status.success(), "{}", stderr(&stopped));
        held.join().unwrap();
        let late = late.join().unwrap();
        assert!(!late.status.success(), "the open went to the box after the stop");
        assert!(stderr(&late).contains("nothing changed"), "{}", stderr(&late));
    });
    assert_eq!(c.f.there()["state"], "stopped");
}

/// A message the box's claude ended on comes back through the hub as not sent. The local session with the same id holds no
/// such item, so a dismiss that works ran on the box.
#[cfg(unix)]
#[test]
fn two_machines_conversation_dismiss() {
    // It says nothing first: claude prints its init record when a turn begins, so that would mean it has the message.
    let ends_on_a_message = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in *'"type":"user"'*) exit 0 ;; esac
done
"#;
    let c = Conversations::with_agent("claude", ends_on_a_message);
    let unsent = |view: &Value| view["items"].as_array().unwrap().iter().find(|i| i["not_sent"].is_object()).cloned();
    c.switch("conversation");
    // The call fails when claude ends before it answers, and the message is kept either way.
    c.f.machines.local.run(&["conversation", "send", &Fixture::qualified(), "make a file"]);
    let item = unsent(&c.until(|v| unsent(v).is_some())).unwrap();
    assert_eq!(item["not_sent"]["text"], "make a file", "{item}");
    let id = item["id"].as_str().unwrap();

    let dismissed = c.ktrl("dismiss", &[&Fixture::qualified(), id]);
    assert_eq!((dismissed["session"].as_str(), dismissed["machine"].as_str()), (Some("box/s-same0001"), Some(REMOTE)), "{dismissed}");
    let there = c.f.machines.remote.json(&["conversation", "show", SAME_ID]);
    assert!(unsent(&there).is_none(), "the box dropped it: {there}");
    let again = c.f.machines.local.run(&["conversation", "dismiss", &Fixture::qualified(), id]);
    assert_eq!(again.status.code(), Some(3), "the box's own not_found comes back: {}", stderr(&again));
}

/// The ids of the prompts waiting in a conversation view's queue, in order.
#[cfg(unix)]
fn queued_ids(view: &Value) -> Vec<String> {
    view["queue"].as_array().map(|rows| rows.iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect()).unwrap_or_default()
}

/// The box's own view of the session's conversation, not through the hub.
#[cfg(unix)]
impl Conversations {
    fn there_show(&self) -> Value {
        self.f.machines.remote.json(&["conversation", "show", SAME_ID])
    }

    /// Puts the box's agent in a turn that does not end, so queued prompts keep waiting, and queues `ids` through the hub.
    fn queue_while_working(&self, ids: &[&str]) {
        self.ask();
        for id in ids {
            let queued = self.ktrl("queue", &[&Fixture::qualified(), id, &format!("text of {id}")]);
            assert_eq!((queued["session"].as_str(), queued["machine"].as_str()), (Some("box/s-same0001"), Some(REMOTE)), "{queued}");
        }
    }
}

/// The row lands in the box's queue; the local session with the same id holds none.
#[cfg(unix)]
#[test]
fn two_machines_conversation_queue() {
    let c = Conversations::new();
    c.queue_while_working(&["q-one"]);
    let there = c.until(|v| queued_ids(v) == ["q-one"]);
    assert_eq!(there["queue"][0]["text"], "text of q-one", "{there}");
    assert_eq!(queued_ids(&c.there_show()), ["q-one"], "the box holds the row");
    let here = c.f.machines.local.json(&["conversation", "show", &format!("local/{SAME_ID}")]);
    assert!(queued_ids(&here).is_empty(), "the local session queued nothing: {here}");
}

/// The box's queue takes the new order.
#[cfg(unix)]
#[test]
fn two_machines_conversation_queue_move() {
    let c = Conversations::new();
    c.queue_while_working(&["q-one", "q-two"]);
    c.until(|v| queued_ids(v) == ["q-one", "q-two"]);
    let moved = c.ktrl("queue_move", &[&Fixture::qualified(), "q-two", "q-one"]);
    assert_eq!((moved["session"].as_str(), moved["machine"].as_str()), (Some("box/s-same0001"), Some(REMOTE)), "{moved}");
    wait_for("the box's queue to take the new order", || queued_ids(&c.there_show()) == ["q-two", "q-one"]);
}

/// The box's queue loses the row, and the box's own not_found comes back for a second remove.
#[cfg(unix)]
#[test]
fn two_machines_conversation_queue_remove() {
    let c = Conversations::new();
    c.queue_while_working(&["q-one", "q-two"]);
    c.until(|v| queued_ids(v) == ["q-one", "q-two"]);
    let removed = c.ktrl("queue_remove", &[&Fixture::qualified(), "q-one"]);
    assert_eq!(removed["session"], "box/s-same0001", "{removed}");
    assert_eq!(removed["removed"]["text"], "text of q-one", "{removed}");
    assert_eq!(queued_ids(&c.there_show()), ["q-two"], "the box dropped the row");
    let again = c.f.machines.local.run(&["conversation", "queue_remove", &Fixture::qualified(), "q-one"]);
    assert_eq!(again.status.code(), Some(3), "the box's own not_found comes back: {}", stderr(&again));
}

/// The box's claude reads the prompt during its turn, and the row leaves the box's queue.
#[cfg(unix)]
#[test]
fn two_machines_conversation_queue_send() {
    let c = Conversations::new();
    c.queue_while_working(&["q-one", "q-two"]);
    c.until(|v| queued_ids(v) == ["q-one", "q-two"]);
    let sent = c.ktrl("queue_send", &[&Fixture::qualified(), "q-two"]);
    assert_eq!(sent["session"], "box/s-same0001", "{sent}");
    wait_for("the remote claude to read the queued prompt", || c.remote_stdin().contains("text of q-two"));
    assert!(!c.remote_stdin().contains("text of q-one"), "the other row keeps waiting: {}", c.remote_stdin());
    assert_eq!(queued_ids(&c.there_show()), ["q-one"], "only the sent row left the box's queue");
}

/// Only the box's session is in its conversation view: the local session with the same id would refuse the command
/// with `conflict`, so a run proves the hub sent it to the box.
#[cfg(unix)]
#[test]
fn two_machines_conversation_shell() {
    let c = Conversations::new();
    c.switch("conversation");
    let ran = c.ktrl("shell", &[&Fixture::qualified(), "echo ran-on-the-box"]);
    assert_eq!(ran["session"], "box/s-same0001", "{ran}");
    let shown = c.until(|v| v["items"].as_array().unwrap().iter().any(|i| i["tool"]["name"] == "!" && i["tool"]["status"] == "done"));
    let row = shown["items"].as_array().unwrap().iter().find(|i| i["tool"]["name"] == "!").unwrap();
    assert!(row["tool"]["output"].as_str().unwrap().contains("ran-on-the-box"), "{row}");

    let here = c.f.machines.local.json(&["conversation", "show", "s-same0001"]);
    assert!(!here["items"].as_array().is_some_and(|items| items.iter().any(|i| i["tool"]["name"] == "!")), "the local session ran nothing: {here}");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_mode() {
    let c = Conversations::new();
    c.ask();
    let set = c.ktrl("mode", &[&Fixture::qualified(), "plan"]);
    assert_eq!((set["session"].as_str(), set["mode"].as_str()), (Some("box/s-same0001"), Some("plan")), "{set}");
    wait_for("the remote claude to read the mode", || c.remote_stdin().contains(r#""subtype":"set_permission_mode""#));
    assert_eq!(c.ktrl("show", &[&Fixture::qualified()])["mode"], "plan", "the box's session keeps the mode");
    assert!(c.ktrl("show", &[&format!("local/{SAME_ID}")])["mode"].is_null(), "the local session with the same id keeps its own");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_model() {
    let c = Conversations::new();
    c.ask();
    let set = c.ktrl("model", &[&Fixture::qualified(), "--model", "sonnet"]);
    assert_eq!((set["session"].as_str(), set["model"].as_str()), (Some("box/s-same0001"), Some("sonnet")), "{set}");
    wait_for("the remote claude to read the model", || c.remote_stdin().contains(r#""subtype":"set_model""#));
    assert_eq!(c.ktrl("show", &[&Fixture::qualified()])["model"], "sonnet", "the box's session keeps the model");
    assert!(c.ktrl("show", &[&format!("local/{SAME_ID}")])["model"].is_null(), "the local session with the same id keeps its own");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_files() {
    let c = Conversations::new();
    std::fs::write(c.f.folder.path().join("notes.md"), "x").unwrap();
    let found = c.ktrl("files", &[&Fixture::qualified(), "note"]);
    assert_eq!((found["session"].as_str(), found["machine"].as_str()), (Some("box/s-same0001"), Some(REMOTE)), "the box answered: {found}");
    assert_eq!(found["files"][0]["path"], "notes.md", "{found}");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_history() {
    let c = Conversations::new();
    let folder = common::canonical(c.f.folder.path()).to_string_lossy().into_owned();
    let project: String = folder.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' { ch } else { '-' }).collect();
    let record = json!({"type": "user", "cwd": folder, "gitBranch": "main", "message": {"content": "Only on the box"}});
    std::fs::create_dir_all(c.f.machines.remote.path(&format!("claude/projects/{project}"))).unwrap();
    c.f.machines.remote.write_file(&format!("claude/projects/{project}/c-box.jsonl"), &format!("{record}\n"));
    let listed = c.ktrl("history", &[&Fixture::qualified()]);
    assert_eq!((listed["session"].as_str(), listed["machine"].as_str(), listed["agent"].as_str()), (Some("box/s-same0001"), Some(REMOTE), Some("claude")), "the box answered: {listed}");
    assert_eq!((listed["conversations"][0]["id"].as_str(), listed["conversations"][0]["title"].as_str()), (Some("c-box"), Some("Only on the box")), "{listed}");
    let here = c.ktrl("history", &[SAME_ID]);
    assert_eq!(here["conversations"], json!([]), "the local machine has no record of it: {here}");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_past() {
    let c = Conversations::new();
    let folder = common::canonical(c.f.folder.path()).to_string_lossy().into_owned();
    let project: String = folder.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' { ch } else { '-' }).collect();
    let record = json!({"type": "user", "cwd": folder, "message": {"content": "Only on the box"}});
    std::fs::create_dir_all(c.f.machines.remote.path(&format!("claude/projects/{project}"))).unwrap();
    c.f.machines.remote.write_file(&format!("claude/projects/{project}/c-box.jsonl"), &format!("{record}\n"));
    let listed = c.ktrl("past", &["--machine", REMOTE, "--path", &folder, "--agent", "claude"]);
    assert_eq!((listed["machine"].as_str(), listed["conversations"][0]["id"].as_str()), (Some(REMOTE), Some("c-box")), "the box answered: {listed}");
    let here = c.ktrl("past", &["--path", &folder, "--agent", "claude"]);
    assert_eq!((here["machine"].as_str(), &here["conversations"]), (Some("local"), &json!([])), "the local machine has no record of it: {here}");
}

#[cfg(unix)]
#[test]
fn two_machines_conversation_attach() {
    let c = Conversations::new();
    c.switch("conversation");
    let stored = c.ktrl("attach", &[&Fixture::qualified(), "shot.png", "--data", "cG5n"]);
    let path = stored["path"].as_str().unwrap().to_owned();
    assert_eq!((stored["session"].as_str(), stored["machine"].as_str()), (Some("box/s-same0001"), Some(REMOTE)), "{stored}");
    assert_eq!(std::fs::read(&path).unwrap(), b"png", "the file is on the box");
    assert!(path.starts_with(&*c.f.machines.remote.path("").to_string_lossy()), "under the box's own data home: {path}");
    assert!(!c.f.machines.local.path("data/attachments").exists(), "nothing was written on the local machine");
    let more = c.ktrl("attach", &[&Fixture::qualified(), "shot.png", "--data", "IQ==", "--append", &path]);
    assert_eq!((more["path"].as_str(), more["size"].as_u64()), (Some(path.as_str()), Some(4)), "the part went on the box's file: {more}");
    assert_eq!(std::fs::read(&path).unwrap(), b"png!");

    c.ktrl("send", &[&Fixture::qualified(), "look", "--attach", &path]);
    wait_for("the remote claude to read the path", || c.remote_stdin().contains(&path));
}

#[test]
fn two_machines_piece_rename() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let out = local.json(&["piece", "rename", "workspace", "personal:same", "personal:moved", "--machine", REMOTE]);
    assert_eq!((out["machine"].as_str(), out["from"].as_str(), out["to"].as_str()), (Some(REMOTE), Some("personal:same"), Some("personal:moved")), "{out}");
    assert!(out["backup"].as_str().unwrap().starts_with(remote.path("").to_str().unwrap()), "the backup is in box's data home: {out}");
    assert!(remote.path("config/plugins/personal/personal/workspaces/moved/agent-workspace.yaml").is_file() && !remote.path("config/plugins/personal/personal/workspaces/same").exists());
    assert!(
        local.path("config/plugins/personal/personal/workspaces/same").is_dir() && !local.path("config/plugins/personal/personal/workspaces/moved").exists(),
        "the local workspace of the same key stays"
    );

    let nowhere = local.run(&["piece", "rename", "workspace", "personal:same", "personal:moved", "--machine", "nowhere"]);
    assert_ne!(nowhere.status.code(), Some(0), "{}", stderr(&nowhere));
    assert!(local.path("config/plugins/personal/personal/workspaces/same").is_dir(), "nothing changed");
}

// ---- Plugins -----------------------------------------------------------------------------------------------------------------
// Both machines list a plugin `same` with different descriptions. The remote also has `only-box`. Each machine's collection sits in the
// default place (`config/plugins/personal`), where the daemon finds an index that is already there and never replaces it.

struct Plugins {
    machines: Machines,
}

impl Plugins {
    fn new() -> Plugins {
        Plugins::with_link(json!({}))
    }

    /// The same fixture with `link` in daemon.json before the machines connect, so the link settings are in force from the
    /// first call and no test waits on a live reload.
    fn with_link(link: Value) -> Plugins {
        let machines = Machines::new();
        for (scratch, extra, description) in [(&machines.local, "", "Here"), (&machines.remote, "  - {name: only-box, folder: only-box, description: Only on the box}\n", "There")] {
            let collection = scratch.path("config/plugins/personal");
            for folder in ["same", "only-box"] {
                std::fs::create_dir_all(collection.join(folder)).unwrap();
            }
            scratch.write_file("config/plugins/personal/ktrlr-plugins.yaml", &format!("schema: 1\nname: personal\nplugins:\n  - {{name: same, folder: same, description: {description}}}\n{extra}"));
            scratch.write_file("config/plugins/personal/same/plugin.yaml", &format!("schema: 1\nbin: [bin/{description}]\n"));
            std::fs::create_dir_all(collection.join("same/bin")).unwrap();
            let bin = format!("config/plugins/personal/same/bin/{description}");
            scratch.write_file(&bin, "#!/bin/sh\n");
            #[cfg(unix)]
            std::fs::set_permissions(scratch.path(&bin), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        machines.link(link);
        Plugins { machines }
    }

    fn extra_collection(&self, scratch: &Scratch, name: &str) -> String {
        let dir = scratch.path(name);
        std::fs::create_dir_all(&dir).unwrap();
        scratch.write_file(&format!("{name}/ktrlr-plugins.yaml"), &format!("schema: 1\nname: {name}\n"));
        dir.to_string_lossy().into_owned()
    }
}

fn plugin_rows(listed: &Value) -> Vec<(&str, &str, bool)> {
    listed["plugins"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["name"].as_str().unwrap(), r["enabled"].as_bool().unwrap())).collect()
}

#[test]
fn two_machines_plugin_list() {
    let f = Plugins::new();
    let local = &f.machines.local;
    let listed = local.json(&["plugin", "list"]);
    assert_eq!(plugin_rows(&listed), [("local", "same", true), ("local", "ktrlr", true), (REMOTE, "same", true), (REMOTE, "only-box", true), (REMOTE, "ktrlr", true)], "{listed}");
    let machines: Vec<(&str, &str)> = listed["machines"].as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap())).collect();
    assert_eq!(machines, [("local", "connected"), (REMOTE, "connected")], "{listed}");
    assert_eq!(listed["plugins"][0]["description"], "Here");
    assert_eq!(listed["plugins"][2]["description"], "There");

    let only_box = local.json(&["plugin", "list", "--machine", REMOTE]);
    assert_eq!(plugin_rows(&only_box), [(REMOTE, "same", true), (REMOTE, "only-box", true), (REMOTE, "ktrlr", true)], "{only_box}");
    assert_eq!(plugin_rows(&local.json(&["plugin", "list", "--machine", "local"])), [("local", "same", true), ("local", "ktrlr", true)]);
    assert_eq!(local.run(&["plugin", "list", "--machine", "nowhere"]).status.code(), Some(3));
    assert_eq!(f.machines.remote.json(&["plugin", "list"])["plugins"][0]["machine"], "local", "the remote names itself local");
}

#[test]
fn a_problem_on_another_machine_opens_its_settings_section_there() {
    let f = Plugins::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    remote.write_file(
        "config/plugins/personal/ktrlr-plugins.yaml",
        "schema: 1\nname: personal\nplugins:\n  - {name: same, folder: same, description: There}\n  - {name: only-box, folder: only-box, description: Only on the box}\n  - {name: gone, folder: gone, description: Not there}\n",
    );
    let problem_of = |listed: &Value, machine: &str| listed["plugins"].as_array().unwrap().iter().find(|r| r["machine"] == machine && r["name"] == "gone").map(|r| r["problems"][0].clone());
    wait_for("box to list gone with its missing folder", || problem_of(&local.json(&["plugin", "list"]), REMOTE).is_some());
    let there = problem_of(&local.json(&["plugin", "list"]), REMOTE).unwrap();
    assert_eq!(
        (there["kind"].as_str(), there["section"].as_str(), there["settings"].as_str()),
        (Some("folder_missing"), Some("source"), Some(format!("app.settings:plugin:gone#source@{REMOTE}").as_str())),
        "{there}"
    );
    let shown = local.json(&["plugin", "show", "gone", "--machine", REMOTE]);
    assert_eq!(shown["problems"][0]["settings"], there["settings"], "plugin show gives the same target: {shown}");
    let own = problem_of(&remote.json(&["plugin", "list"]), "local").unwrap();
    assert_eq!(own["settings"], "app.settings:plugin:gone#source@local", "the remote's own list names itself local");
}

#[test]
fn two_machines_plugin_collection_list() {
    let f = Plugins::new();
    let local = &f.machines.local;
    let listed = local.json(&["plugin", "collection", "list"]);
    let rows: Vec<(&str, &str, bool, u64)> =
        listed["collections"].as_array().unwrap().iter().map(|c| (c["machine"].as_str().unwrap(), c["name"].as_str().unwrap(), c["own"].as_bool().unwrap(), c["plugins"].as_u64().unwrap())).collect();
    assert_eq!(rows, [("local", "personal", true, 1), (REMOTE, "personal", true, 2)], "{listed}");
    assert_eq!(listed["collections"][1]["path"], f.machines.remote.path("config/plugins/personal").to_str().unwrap(), "a path is a folder of its own machine");
    let only_box = local.json(&["plugin", "collection", "list", "--machine", REMOTE]);
    assert_eq!(only_box["collections"].as_array().unwrap().len(), 1, "{only_box}");
    assert_eq!(local.run(&["plugin", "collection", "list", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_show() {
    let f = Plugins::new();
    let local = &f.machines.local;
    let there = local.json(&["plugin", "show", "same", "--machine", REMOTE]);
    assert_eq!(
        (there["machine"].as_str(), there["description"].as_str(), there["index_entry"]["description"].as_str(), there["manifest"]["bin"][0].as_str()),
        (Some(REMOTE), Some("There"), Some("There"), Some("bin/There")),
        "{there}"
    );
    let here = local.json(&["plugin", "show", "same"]);
    assert_eq!((here["machine"].as_str(), here["description"].as_str(), here["manifest"]["bin"][0].as_str()), (Some("local"), Some("Here"), Some("bin/Here")), "{here}");

    assert_eq!(local.run(&["plugin", "show", "only-box"]).status.code(), Some(3), "only-box is not a plugin of the local machine");
    assert_eq!(local.json(&["plugin", "show", "only-box", "--machine", REMOTE])["name"], "only-box");
    assert_eq!(local.run(&["plugin", "show", "same", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_disable() {
    let f = Plugins::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let off = local.json(&["plugin", "disable", "same", "--machine", REMOTE]);
    assert_eq!((off["machine"].as_str(), off["name"].as_str(), off["enabled"].as_bool(), off["state"].as_str()), (Some(REMOTE), Some("same"), Some(false), Some("disabled")), "{off}");
    assert_eq!(plugin_rows(&remote.json(&["plugin", "list"]))[0], ("local", "same", false), "the remote switched it off");
    assert_eq!(plugin_rows(&local.json(&["plugin", "list", "--machine", "local"]))[0], ("local", "same", true), "the local plugin of the same name stays on");
    assert!(remote.path("config/plugins.json").is_file() && !local.path("config/plugins.json").exists(), "only the target machine wrote its switch file");

    let built_in = local.run(&["plugin", "disable", "ktrlr", "--machine", REMOTE]);
    assert_eq!(built_in.status.code(), Some(2), "{}", stderr(&built_in));
    let nowhere = local.run(&["plugin", "disable", "same", "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", stderr(&nowhere));
}

#[test]
fn two_machines_plugin_enable() {
    let f = Plugins::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    local.json(&["plugin", "disable", "same"]);
    remote.json(&["plugin", "disable", "same"]);
    let on = local.json(&["plugin", "enable", "same", "--machine", REMOTE]);
    assert_eq!((on["machine"].as_str(), on["enabled"].as_bool(), on["state"].as_str()), (Some(REMOTE), Some(true), Some("ok")), "{on}");
    assert_eq!(plugin_rows(&remote.json(&["plugin", "list"]))[0], ("local", "same", true));
    assert_eq!(plugin_rows(&local.json(&["plugin", "list", "--machine", "local"]))[0], ("local", "same", false), "the local plugin stays off");

    let unknown = local.run(&["plugin", "enable", "nothing", "--machine", REMOTE]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
}

/// `personal` holds each machine's workflows, so its switch on one machine stops that machine's `work` alone.
#[test]
fn disabling_personal_through_the_hub_stops_that_machines_workflows_and_not_the_other() {
    let machines = inbox_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    let off = local.json(&["plugin", "disable", "personal", "--machine", REMOTE]);
    assert_eq!((off["machine"].as_str(), off["enabled"].as_bool()), (Some(REMOTE), Some(false)), "{off}");
    let stopped = |listed: &Value, id: &str| listed["workflows"].as_array().unwrap().iter().find(|w| w["id"] == id).map(|w| w["stopped"].clone()).unwrap_or_else(|| panic!("no {id} in {listed}"));
    let listed = local.json(&["workflow", "list"]);
    assert_eq!(stopped(&listed, "box/personal:work"), "plugin personal is disabled on this machine", "{listed}");
    assert!(stopped(&listed, "local/personal:work").is_null(), "{listed}");

    let (here, there) = (local.gh_calls(), remote.gh_calls());
    local.json(&["workflow", "refresh", "--workflow", "box/personal:work"]);
    local.json(&["workflow", "refresh", "--workflow", "local/personal:work"]);
    wait_for("the local workflow to poll on the refresh", || local.gh_calls() > here);
    // timing: the remote must not poll within this window
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(remote.gh_calls(), there, "the remote's workflow is stopped");

    local.json(&["plugin", "enable", "personal", "--machine", REMOTE]);
    wait_for("the remote workflow to poll again", || remote.gh_calls() > there);
}

/// Both machines have a workflow `work`, each with its own switch. The merged job list says where it runs, and a switch made through the
/// hub changes only its target's `plugins.json`.
#[test]
fn two_machines_plugin_job_list() {
    let machines = inbox_machines();
    let local = &machines.local;
    let listed = local.json(&["plugin", "job", "list", "--plugin", "personal"]);
    let rows: Vec<(&str, &str, bool)> = listed["jobs"].as_array().unwrap().iter().map(|job| (job["machine"].as_str().unwrap(), job["job"].as_str().unwrap(), job["on"].as_bool().unwrap())).collect();
    assert_eq!(rows, [("local", "workflow:personal:work", true), (REMOTE, "workflow:personal:work", true)], "the same job on each machine, each with its own switch: {listed}");
    assert_eq!(local.json(&["plugin", "job", "list", "--plugin", "nothing"])["jobs"], json!([]));
}

#[test]
fn two_machines_plugin_job_set() {
    let machines = inbox_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    let runs_on = |listed: &Value| -> Vec<(String, bool)> {
        listed["jobs"].as_array().unwrap().iter().filter(|job| job["job"] == "workflow:personal:work").map(|job| (job["machine"].as_str().unwrap().to_owned(), job["on"].as_bool().unwrap())).collect()
    };
    let listed = local.json(&["plugin", "job", "list"]);
    assert_eq!(runs_on(&listed), [("local".to_owned(), true), (REMOTE.to_owned(), true)], "{listed}");
    assert_eq!(runs_on(&local.json(&["plugin", "job", "list", "--machine", REMOTE])), [(REMOTE.to_owned(), true)]);

    let off = local.json(&["plugin", "job", "set", "workflow:personal:work", "--on", "false", "--machine", REMOTE]);
    assert_eq!((off["machine"].as_str(), off["job"].as_str(), off["on"].as_bool(), off["plugin"].as_str()), (Some(REMOTE), Some("workflow:personal:work"), Some(false), Some("personal")), "{off}");
    assert_eq!(runs_on(&local.json(&["plugin", "job", "list"])), [("local".to_owned(), true), (REMOTE.to_owned(), false)]);
    assert!(remote.path("config/plugins.json").is_file());
    let here: Value = serde_json::from_str(&std::fs::read_to_string(local.path("config/plugins.json")).unwrap()).unwrap();
    assert_eq!(here["plugins"]["personal"]["jobs"]["workflow:personal:work"], true, "the local switch stays: {here}");

    let listed = local.json(&["workflow", "list"]);
    let there = listed["workflows"].as_array().unwrap().iter().find(|w| w["id"] == "box/personal:work").unwrap().clone();
    assert_eq!((there["on"].as_bool(), there["stopped"].as_str()), (Some(false), Some("it is switched off on this machine")), "{there}");
    let (here_calls, there_calls) = (local.gh_calls(), remote.gh_calls());
    local.json(&["workflow", "refresh", "--workflow", "box/personal:work"]);
    local.json(&["workflow", "refresh", "--workflow", "local/personal:work"]);
    wait_for("the local workflow to poll on the refresh", || local.gh_calls() > here_calls);
    // timing: the remote must not poll within this window
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(remote.gh_calls(), there_calls, "the remote's workflow is switched off");

    let unknown = local.run(&["plugin", "job", "set", "workflow:personal:nope", "--on", "true", "--machine", REMOTE]);
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr(&unknown));
    assert_eq!(local.run(&["plugin", "job", "set", "workflow:personal:work", "--on", "true", "--machine", "nowhere"]).status.code(), Some(3));
    assert_eq!(local.run(&["plugin", "job", "list", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_collection_add() {
    let f = Plugins::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let extra = f.extra_collection(remote, "extra");
    let added = local.json(&["plugin", "collection", "add", &extra, "--machine", REMOTE]);
    assert_eq!((added["machine"].as_str(), added["name"].as_str(), added["own"].as_bool(), added["path"].as_str()), (Some(REMOTE), Some("extra"), Some(false), Some(extra.as_str())), "{added}");
    let names = |scratch: &Scratch| -> Vec<String> {
        scratch.json(&["plugin", "collection", "list", "--machine", "local"])["collections"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(names(remote), ["personal", "extra"]);
    assert_eq!(names(local), ["personal"], "the local machine does not load it");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(remote.path("config/daemon.json")).unwrap()).unwrap();
    assert_eq!(config["plugins"]["collections"].as_array().unwrap().len(), 2, "{config}");

    let missing = local.run(&["plugin", "collection", "add", &common::missing_path("plugins")]);
    assert_eq!(missing.status.code(), Some(2), "{}", stderr(&missing));
    assert_eq!(names(local), ["personal"], "a refusal changes nothing");
    assert_eq!(local.run(&["plugin", "collection", "add", &extra, "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_collection_remove() {
    let f = Plugins::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let gone = local.json(&["plugin", "collection", "remove", "personal", "--machine", REMOTE]);
    assert_eq!((gone["machine"].as_str(), gone["name"].as_str()), (Some(REMOTE), Some("personal")), "{gone}");
    assert_eq!(remote.json(&["plugin", "collection", "list"])["collections"], json!([]));
    assert_eq!(local.json(&["plugin", "collection", "list", "--machine", "local"])["collections"].as_array().unwrap().len(), 1, "the local collection of the same name stays");
    assert!(remote.path("config/plugins/personal/ktrlr-plugins.yaml").is_file(), "the folder stays");
    assert_eq!(local.run(&["plugin", "collection", "remove", "personal", "--machine", "nowhere"]).status.code(), Some(3));
}

/// A `ktrlr-cloud` server in this process, with one account that may push.
struct Cloud {
    runtime: tokio::runtime::Runtime,
    server: Option<ktrlr_cloud_server::Server>,
    _data: tempfile::TempDir,
}

impl Cloud {
    fn start() -> Self {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("cloud.json"), r#"{"listen": "127.0.0.1:0", "policies": [{"name": "team", "matches": ["*@example.com"]}]}"#).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let server = runtime.block_on(ktrlr_cloud_server::Server::start(data.path(), None)).unwrap();
        Cloud { runtime, server: Some(server), _data: data }
    }

    fn server(&self) -> &ktrlr_cloud_server::Server {
        self.server.as_ref().unwrap()
    }

    fn url(&self) -> String {
        format!("http://{}", self.server().local_addr())
    }

    fn documents(&self) -> Vec<ktrlr_cloud_proto::Document> {
        let account = self.server().store().create_account("ada@example.com").unwrap();
        self.server().store().documents(&account.id, &ktrlr_cloud_server::store::PageAt::first(1000)).unwrap().items
    }

    /// A reader's thread on the server document `document`, as the web makes one. Answers its id.
    fn comment(&self, document: &str, quote: &str, body: &str) -> String {
        let store = self.server().store();
        let ada = store.create_account("ada@example.com").unwrap();
        let bea = store.create_account("bea@example.com").unwrap();
        let doc = store.owned_doc(&ada.id, document).unwrap().unwrap();
        let content = store.document_content(&ada.id, document).unwrap().unwrap();
        let line = content.lines().position(|l| l.contains(quote)).unwrap() as u32 + 1;
        let anchor = ktrlr_cloud_proto::Anchor { start_line: line, end_line: line, quote: quote.into(), ..Default::default() };
        let create = ktrlr_cloud_proto::ThreadCreate { document_sha256: doc.sha256.clone(), anchor: Some(anchor), body: body.into(), agent: None, person: false };
        let actor = ktrlr_cloud_server::threads::Actor { account_id: bea.id, token: None };
        store.create_thread(&doc, &actor, &create, 1_000).unwrap().id
    }

    /// Signs `scratch`'s daemon in with `ktrl cloud login`, the token on stdin.
    fn login(&self, scratch: &Scratch) {
        let account = self.server().store().create_account("ada@example.com").unwrap();
        let (token, _) = self.server().auth().mint_token(&account.id, "hub", ktrlr_cloud_server::auth::Scope::Push, "").unwrap();
        let mut child = spawn::spawn(scratch.command(&["cloud", "login", "--url", &self.url()]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())).unwrap();
        child.stdin.take().unwrap().write_all(format!("{token}\n").as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(!String::from_utf8_lossy(&output.stdout).contains(&token));
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            self.runtime.block_on(server.stop());
        }
    }
}

#[test]
fn two_machines_cloud_push() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    cloud.login(local);

    let there = local.json(&["cloud", "push", "box/drive/shared", "notes.md"]);
    assert_eq!((there["machine"].as_str(), there["project"].as_str(), there["changed"].as_bool()), (Some("box"), Some("box/drive/shared"), Some(true)), "{there}");
    let here = local.json(&["cloud", "push", "local/drive/shared", "notes.md"]);
    assert_eq!((here["machine"].as_str(), here["changed"].as_bool()), (Some("local"), Some(true)), "{here}");
    assert_ne!(there["document"], here["document"], "the same path on two machines is two documents");

    let documents = cloud.documents();
    let box_doc = documents.iter().find(|d| d.machine == "box").expect("the box's document names the box");
    assert_eq!((box_doc.project.as_str(), box_doc.path.as_str(), box_doc.sha256.as_str()), ("shared", "notes.md", there["sha256"].as_str().unwrap()));
    assert_eq!(documents.len(), 2, "{documents:?}");
    assert!(documents.iter().any(|d| d.machine != "box" && d.sha256 == here["sha256"].as_str().unwrap()), "the hub's own document holds its own text");
    assert!(!machines.remote.path("config/cloud-token").exists(), "the box needs no token: the hub pushed for it");

    let again = local.json(&["cloud", "push", "box/drive/shared", "notes.md"]);
    assert_eq!((again["skipped"].as_bool(), again["document"].clone()), (Some(true), there["document"].clone()), "{again}");
    drive_doc(&machines.remote, "shared/notes.md", "# There, edited\n");
    let edited = local.json(&["cloud", "push", "box/drive/shared", "notes.md"]);
    assert_eq!((edited["skipped"].as_bool(), edited["version"].as_u64()), (Some(false), Some(2)), "{edited}");
    assert_eq!(cloud.documents().len(), 2);

    let gone = local.run(&["cloud", "push", "box/drive/shared", "missing.md"]);
    assert_eq!(gone.status.code(), Some(3), "{}", stderr(&gone));
}

#[test]
fn two_machines_cloud_status() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    cloud.login(local);
    local.json(&["cloud", "push", "box/drive/shared", "notes.md"]);
    local.json(&["cloud", "push", "local/drive/shared", "notes.md"]);

    let all = local.json(&["cloud", "status"]);
    assert_eq!(all["account"]["email"], "ada@example.com", "{all}");
    let mut sources: Vec<&str> = all["uploads"].as_array().unwrap().iter().map(|u| u["project"].as_str().unwrap()).collect();
    sources.sort();
    assert_eq!(sources, ["box/drive/shared", "local/drive/shared"]);
    let only_box = local.json(&["cloud", "status", "--machine", "box"]);
    let rows = only_box["uploads"].as_array().unwrap();
    assert_eq!((rows.len(), rows[0]["machine"].as_str()), (1, Some("box")), "{only_box}");
}

#[test]
fn two_machines_cloud_share() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    cloud.login(local);

    let there = local.json(&["cloud", "share", "box/drive/shared", "notes.md"]);
    let here = local.json(&["cloud", "share", "local/drive/shared", "notes.md", "--expires", "7d"]);
    assert_eq!((there["machine"].as_str(), there["pushed"].as_bool()), (Some("box"), Some(true)), "the hub pushed the box's document first: {there}");
    assert_ne!(there["url"], here["url"], "the same path on two machines is two links");
    assert!(here["expires_at"].is_string() && there.get("expires_at").is_none(), "{here} {there}");
    let documents = cloud.documents();
    let box_doc = documents.iter().find(|d| d.machine == "box").unwrap();
    assert_eq!(box_doc.id, there["document"].as_str().unwrap(), "the box's link reads the box's document");
    assert!(!machines.remote.path("config/cloud-token").exists(), "the box needs no token");
}

#[test]
fn two_machines_cloud_unshare() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    cloud.login(local);
    local.json(&["cloud", "share", "box/drive/shared", "notes.md"]);
    let here = local.json(&["cloud", "share", "local/drive/shared", "notes.md"]);

    let revoked = local.json(&["cloud", "unshare", "box/drive/shared", "notes.md"]);
    assert_eq!(revoked["machine"], "box", "{revoked}");
    let left = local.json(&["cloud", "shares"]);
    let links = left["shares"].as_array().unwrap();
    assert_eq!(links.len(), 1, "only the box's link went: {left}");
    assert_eq!((links[0]["machine"].as_str(), links[0]["url"].clone()), (Some("local"), here["url"].clone()));
}

#[test]
fn two_machines_cloud_push_names_each_project_kind() {
    use ktrlr_cloud_proto::ProjectKind;
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    cloud.login(local);
    let kinds = [
        ("acme/harbour", "plan.md", ProjectKind::Repo),
        ("workspaces/home", "w.md", ProjectKind::Workspace),
        ("shared", "notes.md", ProjectKind::Shared),
        ("personal", "me.md", ProjectKind::Personal),
    ];
    for scratch in [&machines.local, &machines.remote] {
        for (project, path, _) in kinds {
            drive_doc(scratch, &format!("{project}/{path}"), "# Kind\n");
        }
    }
    for machine in ["local", "box"] {
        for (project, path, _) in kinds {
            local.json(&["cloud", "push", &format!("{machine}/drive/{project}"), path]);
        }
    }

    let account = cloud.server().store().create_account("ada@example.com").unwrap();
    let listed = cloud.server().store().projects(&account.id, 0, &ktrlr_cloud_server::store::PageAt::first(100)).unwrap().items;
    assert_eq!(listed.len(), 8, "{listed:?}");
    for (project, _, kind) in kinds {
        let found: Vec<_> = listed.iter().filter(|p| p.project == project).collect();
        assert_eq!(found.len(), 2, "{project} on the hub and on the box: {listed:?}");
        assert!(found.iter().any(|p| p.machine == "box"), "{found:?}");
        assert!(found.iter().all(|p| p.kind == Some(kind)), "{project} is a {kind:?} from either machine: {found:?}");
    }
}

#[test]
fn two_machines_cloud_delete() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    cloud.login(local);
    let there = local.json(&["cloud", "push", "box/drive/shared", "notes.md"]);
    let here = local.json(&["cloud", "push", "local/drive/shared", "notes.md"]);

    let deleted = local.json(&["cloud", "delete", "box/drive/shared", "notes.md"]);
    assert_eq!((deleted["machine"].as_str(), deleted["document"].clone(), deleted["deleted"].as_bool()), (Some("box"), there["document"].clone(), Some(true)), "{deleted}");
    let left: Vec<String> = cloud.documents().into_iter().map(|d| d.id).collect();
    assert_eq!(left, [here["document"].as_str().unwrap()], "only the box's copy went");

    let again = local.json(&["cloud", "push", "box/drive/shared", "notes.md"]);
    assert_eq!((again["skipped"].as_bool(), again["changed"].as_bool()), (Some(false), Some(true)), "the box kept its file, and the next push uploads it again: {again}");
}

#[test]
fn two_machines_cloud_shares() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    cloud.login(local);
    local.json(&["cloud", "share", "box/drive/shared", "notes.md"]);
    local.json(&["cloud", "share", "local/drive/shared", "notes.md"]);

    let all = local.json(&["cloud", "shares"]);
    let mut projects: Vec<&str> = all["shares"].as_array().unwrap().iter().map(|l| l["project"].as_str().unwrap()).collect();
    projects.sort();
    assert_eq!(projects, ["box/drive/shared", "local/drive/shared"], "{all}");
    let only_box = local.json(&["cloud", "shares", "--machine", "box"]);
    let rows = only_box["shares"].as_array().unwrap();
    assert_eq!((rows.len(), rows[0]["machine"].as_str()), (1, Some("box")), "{only_box}");
}

// ---- plugin bindings and inputs: each machine binds a plugin's keys and keeps its input values itself ----

/// Both machines list `lab`, which declares the inbox `alerts`, a Drive folder `notes` and two inputs.
fn binding_machines() -> Machines {
    let machines = Machines::new();
    for scratch in [&machines.local, &machines.remote] {
        std::fs::create_dir_all(scratch.path("config/plugins/personal/lab")).unwrap();
        scratch.write_file("config/plugins/personal/ktrlr-plugins.yaml", "schema: 1\nname: personal\nplugins:\n  - {name: lab, folder: lab, description: Lab}\n");
        scratch.write_file(
            "config/plugins/personal/lab/plugin.yaml",
            "schema: 1\ninputs:\n  repo: { type: string, default: me/infra }\n  days: { type: number }\n  note: { type: string }\ninboxes:\n  - { key: alerts, title: Alerts, folder: Lab }\ndrive:\n  - { key: notes, project: shared, path: lab }\n",
        );
    }
    machines.link(json!({}));
    machines
}

fn binding_row<'a>(listed: &'a Value, machine: &str, binding: &str) -> &'a Value {
    listed["bindings"].as_array().unwrap().iter().find(|row| row["machine"] == machine && row["binding"] == binding).unwrap_or_else(|| panic!("no {machine} {binding} in {listed}"))
}

#[test]
fn two_machines_plugin_binding_list() {
    let machines = binding_machines();
    let local = &machines.local;
    wait_for("both machines to bind lab's keys", || {
        let listed = local.json(&["plugin", "binding", "list"]);
        listed["bindings"].as_array().unwrap().iter().filter(|row| !row["target"].is_null()).count() == 4
    });
    let listed = local.json(&["plugin", "binding", "list"]);
    let here = binding_row(&listed, "local", "inbox.alerts")["target"].as_str().unwrap().to_owned();
    let there = binding_row(&listed, REMOTE, "inbox.alerts")["target"].as_str().unwrap().to_owned();
    let remote_inboxes = machines.remote.json(&["inbox", "list"]).to_string();
    assert!(remote_inboxes.contains(&there) && !remote_inboxes.contains(&here), "each machine binds the key to an inbox of its own: {listed}");
    let notes = binding_row(&listed, REMOTE, "drive.notes");
    assert_eq!(notes["target"], "shared/lab");
    assert!(notes["label"].as_str().unwrap().starts_with(machines.remote.path("").to_str().unwrap()), "the folder is on the remote: {notes}");
    let only_box = local.json(&["plugin", "binding", "list", "--machine", REMOTE, "--plugin", "lab"]);
    assert!(only_box["bindings"].as_array().unwrap().iter().all(|row| row["machine"] == REMOTE), "{only_box}");
    assert_eq!(local.run(&["plugin", "binding", "list", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_binding_set() {
    let machines = binding_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    wait_for("the remote to bind lab's inbox", || !binding_row(&local.json(&["plugin", "binding", "list", "--machine", REMOTE]), REMOTE, "inbox.alerts")["target"].is_null());
    let made = remote.json(&["inbox", "create", "Pager"]);
    let pager = made["id"].as_str().unwrap().trim_start_matches("local/").to_owned();

    let set = local.json(&["plugin", "binding", "set", "lab", "inbox.alerts", "--to", &format!("{REMOTE}/{pager}"), "--machine", REMOTE]);
    assert_eq!((set["machine"].as_str(), set["target"].as_str(), set["label"].as_str(), set["adopted"].as_bool()), (Some(REMOTE), Some(pager.as_str()), Some("Pager"), Some(true)), "{set}");
    let local_row = binding_row(&local.json(&["plugin", "binding", "list", "--machine", "local"]), "local", "inbox.alerts").clone();
    assert_ne!(local_row["target"].as_str(), Some(pager.as_str()), "the local binding stays as it was");

    let fresh = local.json(&["plugin", "binding", "set", "lab", "inbox.alerts", "--machine", REMOTE]);
    let fresh_id = fresh["target"].as_str().unwrap();
    assert!(fresh_id != pager && fresh["label"] == "Alerts" && fresh["adopted"] == false, "without --to the machine makes a new inbox: {fresh}");
    assert!(remote.json(&["inbox", "list"]).to_string().contains(fresh_id));

    for (args, why) in [
        (vec!["plugin", "binding", "set", "lab", "inbox.nope", "--machine", REMOTE], "an undeclared key"),
        (vec!["plugin", "binding", "set", "lab", "inbox.alerts", "--to", "in-nowhere0", "--machine", REMOTE], "a missing inbox"),
        (vec!["plugin", "binding", "set", "lab", "drive.notes", "--machine", REMOTE], "a Drive key"),
    ] {
        assert_ne!(local.run(&args).status.code(), Some(0), "{why}");
    }
    assert_eq!(local.run(&["plugin", "binding", "set", "lab", "inbox.alerts", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_binding_unset() {
    let machines = binding_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    wait_for("the remote to bind lab's inbox", || !binding_row(&local.json(&["plugin", "binding", "list", "--machine", REMOTE]), REMOTE, "inbox.alerts")["target"].is_null());
    let alerts = binding_row(&local.json(&["plugin", "binding", "list", "--machine", REMOTE]), REMOTE, "inbox.alerts")["target"].as_str().unwrap().to_owned();
    remote.write_file("config/plugins/personal/lab/plugin.yaml", "schema: 1\ninboxes:\n  - { key: pager, title: Pager }\n");
    wait_for("the remote's old key to show as orphaned", || binding_row(&local.json(&["plugin", "binding", "list", "--machine", REMOTE]), REMOTE, "inbox.alerts")["orphaned"] == true);

    let refused = local.run(&["plugin", "binding", "unset", "lab", "inbox.pager", "--machine", REMOTE]);
    assert_ne!(refused.status.code(), Some(0), "a key the plugin declares is not released");
    let released = local.json(&["plugin", "binding", "unset", "lab", "inbox.alerts", "--machine", REMOTE]);
    assert_eq!((released["machine"].as_str(), released["target"].as_str()), (Some(REMOTE), Some(alerts.as_str())), "{released}");
    let rows = local.json(&["plugin", "binding", "list", "--machine", REMOTE]);
    assert!(!rows["bindings"].as_array().unwrap().iter().any(|row| row["binding"] == "inbox.alerts"), "{rows}");
    assert!(remote.json(&["inbox", "list"]).to_string().contains(&alerts), "the inbox stays");
    assert!(!binding_row(&local.json(&["plugin", "binding", "list", "--machine", "local"]), "local", "inbox.alerts")["target"].is_null(), "the local binding stays");
    assert_eq!(local.run(&["plugin", "binding", "unset", "lab", "inbox.alerts", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_move() {
    let machines = binding_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    let pager = remote.json(&["inbox", "create", "Pager"])["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
    let text =
        format!("name: Sweep\nnodes:\n  - {{ id: tick, type: cron, schedule: \"0 9 * * *\", missed: skip }}\n  - {{ id: to, type: deliver, inbox: {pager} }}\nwires:\n  - {{ from: tick, to: to }}\n");
    local.json(&["workflow", "put", "box/lab:sweep", "--text", &text]);
    local.json(&["plugin", "new", "kitchen", "--machine", REMOTE]);

    let moved = local.json(&["plugin", "move", "workflow", "lab:sweep", "--to", "kitchen", "--machine", REMOTE]);
    assert_eq!((moved["machine"].as_str(), moved["to"].as_str()), (Some(REMOTE), Some("kitchen:sweep")), "{moved}");
    assert_eq!(moved["inboxes"][0]["inbox"].as_str(), Some(pager.as_str()), "the key is bound to the remote's inbox: {moved}");
    assert!(moved["backup"].as_str().unwrap().starts_with(remote.path("").to_str().unwrap()), "the backup is in box's data home: {moved}");
    let file = remote.path("config/plugins/personal/kitchen/workflows/sweep.yaml");
    assert!(std::fs::read_to_string(&file).unwrap().contains("inbox: $inbox.pager"), "the file moved on the box");
    assert!(!local.path("config/plugins/personal/kitchen").exists(), "nothing was written on the local machine");

    std::fs::create_dir_all(remote.path("config/plugins/personal/lab/workspaces/desk")).unwrap();
    remote.write_file("config/plugins/personal/lab/workspaces/desk/agent-workspace.yaml", "version: 6\nname: Desk\ncommand: claude\n");
    wait_for("the box to list its workspace", || local.json(&["workspace", "list"]).to_string().contains("box/workspace/lab:desk"));
    let desk = local.json(&["plugin", "move", "workspace", "lab:desk", "--to", "kitchen", "--machine", REMOTE]);
    assert_eq!((desk["machine"].as_str(), desk["to"].as_str()), (Some(REMOTE), Some("kitchen:desk")), "{desk}");
    assert!(
        remote.path("config/plugins/personal/kitchen/workspaces/desk/agent-workspace.yaml").is_file() && !remote.path("config/plugins/personal/lab/workspaces/desk").exists(),
        "the folder moved on the box"
    );
    assert_eq!(local.run(&["plugin", "move", "workflow", "lab:sweep", "--to", "kitchen", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_copy() {
    let machines = binding_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    local.json(&["plugin", "new", "kitchen", "--machine", REMOTE]);
    remote.write_file("config/plugins/personal/kitchen/plugin.yaml", "schema: 1\ninboxes:\n  - { key: pager, title: Pager }\n");
    let text = "name: Sweep\nnodes:\n  - { id: tick, type: cron, schedule: \"0 9 * * *\", missed: skip }\n  - { id: to, type: deliver, inbox: $inbox.pager }\nwires:\n  - { from: tick, to: to }\n";
    std::fs::create_dir_all(remote.path("config/plugins/personal/kitchen/workflows")).unwrap();
    remote.write_file("config/plugins/personal/kitchen/workflows/sweep.yaml", text);
    let file = remote.path("config/plugins/personal/kitchen/workflows/sweep.yaml");
    local.json(&["plugin", "new", "pantry", "--machine", REMOTE]);
    remote.write_file("config/plugins/personal/pantry/plugin.yaml", "schema: 1\ninboxes:\n  - { key: pager, title: Pantry pager }\n");
    wait_for("the pantry key to load on the box", || local.json(&["plugin", "binding", "list", "--machine", REMOTE, "--plugin", "pantry"])["bindings"][0]["target"].is_string());
    let copied = local.json(&["plugin", "copy", "workflow", "kitchen:sweep", "--to", "pantry", "--machine", REMOTE]);
    assert_eq!((copied["to"].as_str(), copied["backup"].clone()), (Some("pantry:sweep"), Value::Null), "{copied}");
    assert!(file.is_file() && remote.path("config/plugins/personal/pantry/workflows/sweep.yaml").is_file(), "a copy keeps the original");
    assert!(!local.path("config/plugins/personal/pantry").exists(), "nothing was written on the local machine");
    assert_eq!(local.run(&["plugin", "copy", "workflow", "kitchen:sweep", "--to", "pantry", "--machine", "nowhere"]).status.code(), Some(3));
}

fn input_row<'a>(listed: &'a Value, machine: &str, key: &str) -> &'a Value {
    listed["inputs"].as_array().unwrap().iter().find(|row| row["machine"] == machine && row["key"] == key).unwrap_or_else(|| panic!("no {machine} {key} in {listed}"))
}

#[test]
fn two_machines_plugin_input_list() {
    let machines = binding_machines();
    let local = &machines.local;
    machines.remote.write_file("config/plugins.json", r#"{"plugins": {"lab": {"inputs": {"repo": "box/infra"}}}}"#);
    wait_for("the remote's value to load", || input_row(&local.json(&["plugin", "input", "list"]), REMOTE, "repo")["value"] == "box/infra");
    let listed = local.json(&["plugin", "input", "list"]);
    let here = input_row(&listed, "local", "repo");
    assert_eq!((here["value"].clone(), here["default"].clone(), here["set"].clone(), here["env"].clone()), (Value::Null, json!("me/infra"), json!(true), json!("KTRLR_INPUT_REPO")), "{listed}");
    assert_eq!(input_row(&listed, "local", "days")["set"], false, "no value and no default");
    let note = input_row(&listed, REMOTE, "note");
    assert_eq!((note["type"].as_str(), note["value"].clone(), note["set"].as_bool()), (Some("string"), Value::Null, Some(false)), "{note}");
    let only_box = local.json(&["plugin", "input", "list", "--machine", REMOTE]);
    assert!(only_box["inputs"].as_array().unwrap().iter().all(|row| row["machine"] == REMOTE), "{only_box}");
    assert_eq!(local.run(&["plugin", "input", "list", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_input_set() {
    let machines = binding_machines();
    let (local, remote) = (&machines.local, &machines.remote);
    let set = local.json(&["plugin", "input", "set", "lab", "days", "15", "--machine", REMOTE]);
    assert_eq!((set["machine"].as_str(), set["value"].clone()), (Some(REMOTE), json!(15)), "{set}");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(remote.path("config/plugins.json")).unwrap()).unwrap();
    assert_eq!(file["plugins"]["lab"]["inputs"]["days"], json!(15), "the value lands in the remote's plugins.json");
    assert!(std::fs::read_to_string(local.path("config/plugins.json")).map_or(true, |text| !text.contains("days")), "the local machine keeps its own");
    let text = local.json(&["plugin", "input", "set", "lab", "repo", "2026", "--machine", REMOTE]);
    assert_eq!(text["value"], "2026", "a string input takes a number as text");

    for (args, why) in [
        (vec!["plugin", "input", "set", "lab", "days", "soon", "--machine", REMOTE], "a value of another type"),
        (vec!["plugin", "input", "set", "lab", "nope", "x", "--machine", REMOTE], "an undeclared key"),
    ] {
        assert_ne!(local.run(&args).status.code(), Some(0), "{why}");
    }
    let cleared = local.json(&["plugin", "input", "set", "lab", "days", "--machine", REMOTE]);
    assert_eq!((cleared["value"].clone(), cleared["set"].clone()), (Value::Null, json!(false)), "{cleared}");
    assert_eq!(local.run(&["plugin", "input", "set", "lab", "days", "1", "--machine", "nowhere"]).status.code(), Some(3));
}

#[test]
fn two_machines_plugin_migration() {
    let machines = Machines::new();
    let (local, remote) = (&machines.local, &machines.remote);
    std::fs::create_dir_all(remote.path("config/workspaces")).unwrap();
    remote.write_file("config/workspaces/mcps.yaml", "version: 1\nservers:\n  only-box:\n    command: echo\n");
    machines.link(json!({}));
    let loose = |out: &Value| -> Vec<(String, String)> { out["loose"].as_array().unwrap().iter().map(|m| (m["kind"].as_str().unwrap().to_owned(), m["from"].as_str().unwrap().to_owned())).collect() };
    let there = local.json(&["plugin", "migration", "--machine", REMOTE]);
    assert_eq!(there["machine"], REMOTE, "{there}");
    assert!(loose(&there).contains(&("mcp".to_owned(), "only-box".to_owned())), "the box's own root library: {there}");
    let here = local.json(&["plugin", "migration"]);
    assert_eq!(here["machine"], "local", "{here}");
    assert!(!loose(&here).contains(&("mcp".to_owned(), "only-box".to_owned())), "the hub's root has no such server: {here}");
    assert_eq!(remote.json(&["plugin", "migration"])["loose"], there["loose"], "the box answers the same for itself");
}

#[test]
fn two_machines_plugin_mod_roots() {
    let f = Workspaces::new();
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    for scratch in [local, remote] {
        let dir = scratch.path("config/plugins/personal/personal/mods/plain");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), "export default () => null").unwrap();
    }
    let here = local.json(&["plugin", "mod_roots"]);
    let roots = here["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 1, "{here}");
    let mods = roots[0]["mods"].as_str().unwrap();
    let same = |a: &std::path::Path, b: &std::path::Path| a.canonicalize().unwrap() == b.canonicalize().unwrap();
    assert!(same(std::path::Path::new(mods), &local.path("config/plugins/personal/personal/mods")) && roots[0]["plugin"] == "personal", "the local personal plugin's folder: {here}");

    let there = local.run(&["plugin", "mod_roots", "--machine", REMOTE]);
    assert_eq!(there.status.code(), Some(2), "{}", stderr(&there));
    assert!(stderr(&there).contains("this computer"), "{}", stderr(&there));
}

/// The box's `shared/notes.md` pushed by the hub, with one reader thread on it. Answers the thread's id.
fn box_doc_with_a_thread(cloud: &Cloud, local: &Scratch) -> String {
    cloud.login(local);
    let pushed = local.json(&["cloud", "push", "box/drive/shared", "notes.md"]);
    cloud.comment(pushed["document"].as_str().unwrap(), "There", "Where is there?")
}

/// The box's own view of its document's cloud threads.
fn box_cloud_reviews(machines: &Machines, status: &str) -> Vec<Value> {
    let own = machines.remote.json(&["drive", "comments", "local/drive/shared", "notes.md", "--status", status]);
    own["reviews"].as_array().unwrap().iter().filter(|r| r.get("cloud").is_some()).cloned().collect()
}

#[test]
fn two_machines_cloud_pull_comments() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    let thread = box_doc_with_a_thread(&cloud, local);

    let pulled = local.json(&["cloud", "pull_comments"]);
    let documents = pulled["documents"].as_array().unwrap();
    assert_eq!(documents.len(), 1, "{pulled}");
    assert_eq!((documents[0]["project"].as_str(), documents[0]["new"].as_u64()), (Some("box/drive/shared"), Some(1)), "{pulled}");
    let own = box_cloud_reviews(&machines, "open");
    assert_eq!((own.len(), own[0]["cloud"]["thread"].as_str()), (1, Some(thread.as_str())), "the box keeps the thread in its own store: {own:?}");
    let through_hub = local.json(&["drive", "comments", "box/drive/shared", "notes.md"]);
    let review = &through_hub["reviews"][0];
    assert!(review["id"].as_str().unwrap().starts_with("box/rv-"), "{through_hub}");
    assert!(local.json(&["drive", "comments", "local/drive/shared", "notes.md"])["reviews"].as_array().unwrap().is_empty(), "the hub's own notes.md has none");
}

#[test]
fn two_machines_drive_cloud_threads() {
    let machines = drive_machines();
    let mut hub = Relay::spawn(&machines.local.stdio_argv());
    hub.call("hello", json!({"generation": 1}));
    let thread = json!({"id": "th-1", "author": "bea", "created_at": "2026-12-08T10:00:00Z", "comments": [{"id": "c-1", "author": "bea", "author_id": "acct-bea", "body": "Hello", "created_at": "2026-12-08T10:00:00Z"}]});
    let threads = json!({"server": "https://cloud.example.com", "document": "doc-1", "url": "https://cloud.example.com/documents/doc-1", "version": "sha", "threads": [thread]});
    let stored = hub.call("drive.cloud_threads", json!({"project": "box/drive/shared", "path": "notes.md", "threads": threads}));
    assert_eq!((stored["result"]["project"].as_str(), stored["result"]["news"][0]["comment"].as_str()), (Some("box/drive/shared"), Some("c-1")), "{stored}");
    let own = box_cloud_reviews(&machines, "open");
    assert_eq!(own[0]["comments"][0]["text"], "Hello", "{own:?}");
}

#[test]
fn two_machines_cloud_reply() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    let thread = box_doc_with_a_thread(&cloud, local);
    local.json(&["cloud", "pull_comments"]);

    let replied = local.json(&["cloud", "reply", "box/drive/shared", "notes.md", &thread, "On the box."]);
    assert_eq!((replied["machine"].as_str(), replied["project"].as_str()), (Some("box"), Some("box/drive/shared")), "{replied}");
    let own = box_cloud_reviews(&machines, "open");
    let comments = own[0]["comments"].as_array().unwrap();
    assert_eq!((comments.len(), comments[1]["text"].as_str()), (2, Some("On the box.")), "the hub pulled the reply into the box's store: {own:?}");
}

#[test]
fn two_machines_cloud_resolve() {
    let cloud = Cloud::start();
    let machines = drive_machines();
    let local = &machines.local;
    let thread = box_doc_with_a_thread(&cloud, local);
    local.json(&["cloud", "pull_comments", "box/drive/shared"]);

    let resolved = local.json(&["cloud", "resolve", "box/drive/shared", "notes.md", &thread]);
    assert_eq!((resolved["machine"].as_str(), resolved["resolved"].as_bool()), (Some("box"), Some(true)), "{resolved}");
    assert!(box_cloud_reviews(&machines, "open").is_empty());
    assert_eq!(box_cloud_reviews(&machines, "dismissed")[0]["cloud"]["resolved_by"], "ada");
}

const GRAVEYARD_SWEEP: &str = "name: Graveyard sweep\nnodes:\n  - { id: weekly, type: cron, schedule: \"0 7 * * 1\" }\n  - id: sweep\n    type: chat\n    workspace: $workspace.graveyard\n    prompt: Sweep stale sessions\nwires:\n  - { from: weekly, to: sweep }\n";

/// A git collection both daemons reach by one URL, with graveyard tagged at 0.1.0 and 0.2.0.
struct Graveyard {
    f: Plugins,
    _repo: tempfile::TempDir,
    url: String,
}

impl Graveyard {
    fn new() -> Graveyard {
        Graveyard::with_link(json!({}))
    }

    fn with_link(link: Value) -> Graveyard {
        let f = Plugins::with_link(link);
        for scratch in [&f.machines.local, &f.machines.remote] {
            scratch.write_file("allow-run", "");
        }
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let workspace = root.join("graveyard/workspaces/graveyard");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(root.join("graveyard/workflows")).unwrap();
        std::fs::write(workspace.join("agent-workspace.yaml"), "version: 6\nname: Graveyard\ncommand: claude\n").unwrap();
        std::fs::write(workspace.join("AGENTS.md"), "# Graveyard\n").unwrap();
        std::fs::write(root.join("graveyard/workflows/sweep.yaml"), GRAVEYARD_SWEEP).unwrap();
        let index = |version: &str| format!("schema: 1\nname: hay-kot\nplugins:\n  - {{name: graveyard, folder: graveyard, description: Sweeps stale sessions., version: {version}}}\n");
        std::fs::write(root.join("ktrlr-plugins.yaml"), index("0.1.0")).unwrap();
        test_support::git(root, &["init", "-q", "-b", "main"]);
        test_support::git(root, &["add", "-A"]);
        test_support::git(root, &["commit", "-q", "-m", "0.1.0"]);
        test_support::git(root, &["tag", "graveyard-v0.1.0"]);
        std::fs::write(workspace.join("AGENTS.md"), "# Graveyard, second edition\n").unwrap();
        std::fs::write(root.join("ktrlr-plugins.yaml"), index("0.2.0")).unwrap();
        test_support::git(root, &["commit", "-q", "-am", "0.2.0"]);
        test_support::git(root, &["tag", "graveyard-v0.2.0"]);
        let url = format!("file://{}", root.display());
        Graveyard { f, _repo: repo, url }
    }

    /// Installs graveyard at `version` on box and trusts the source there.
    fn on_box(&self, version: &str) {
        let local = &self.f.machines.local;
        local.json(&["plugin", "install", &format!("graveyard@{}:{version}", self.url), "--machine", REMOTE]);
        local.json(&["plugin", "source", "trust", &self.url, "--machine", REMOTE]);
    }

    /// The installed copy on box, as its row names it: an update that finds the copy in use (on Windows) puts the new one beside it.
    fn remote_copy(&self) -> std::path::PathBuf {
        let listed = self.f.machines.local.json(&["plugin", "list", "--machine", REMOTE]);
        graveyard_row(&listed, REMOTE).and_then(|row| row["path"].as_str().map(std::path::PathBuf::from)).unwrap_or_else(|| self.f.machines.remote.path("data/plugins/hay-kot/graveyard"))
    }
}

fn graveyard_row(listed: &Value, machine: &str) -> Option<Value> {
    listed["plugins"].as_array().unwrap().iter().find(|row| row["name"] == "graveyard" && row["machine"] == machine).cloned()
}

/// Done-when of plugins slice 13: graveyard installs on box from this computer, asks for trust once, has its cron on there only, and
/// updates and rolls back with a live chat handled.
#[test]
fn two_machines_plugin_install() {
    let g = Graveyard::new();
    let (local, remote) = (&g.f.machines.local, &g.f.machines.remote);
    let asked = local.json(&["plugin", "install", &format!("graveyard@{}:0.1.0", g.url), "--machine", REMOTE]);
    assert_eq!((asked["machine"].as_str(), asked["plugin"].as_str(), asked["row"].clone()), (Some(REMOTE), Some("graveyard"), Value::Null), "{asked}");
    assert_eq!(asked["needs_trust"]["adds"]["workflows"][0]["nodes"], json!(["chat", "cron"]), "the request says what it adds: {asked}");
    assert!(!g.remote_copy().exists(), "nothing is installed before box trusts the source");
    let pending = local.json(&["plugin", "source", "list"]);
    let rows: Vec<(&str, bool, Value)> = pending["sources"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["trusted"].as_bool().unwrap(), r["pending"].clone())).collect();
    assert_eq!(rows, [(REMOTE, false, json!(["graveyard"]))], "the pending row is box's, and the hub merges it: {pending}");

    let trusted = local.json(&["plugin", "source", "trust", &g.url, "--machine", REMOTE]);
    assert_eq!(
        (trusted["source"]["machine"].as_str(), trusted["installed"][0]["machine"].as_str(), trusted["installed"][0]["version"].as_str()),
        (Some(REMOTE), Some(REMOTE), Some("0.1.0")),
        "{trusted}"
    );
    assert!(g.remote_copy().join("workflows/sweep.yaml").is_file() && !local.path("data/plugins/hay-kot").exists());
    let listed = local.json(&["plugin", "list"]);
    assert!(graveyard_row(&listed, "local").is_none() && graveyard_row(&listed, REMOTE).is_some_and(|row| row["origin"] == "installed"), "{listed}");
    let jobs = local.json(&["plugin", "job", "list", "--plugin", "graveyard"]);
    let on: Vec<(&str, bool)> = jobs["jobs"].as_array().unwrap().iter().map(|j| (j["machine"].as_str().unwrap(), j["on"].as_bool().unwrap())).collect();
    assert_eq!(on, [(REMOTE, true)], "its cron runs on box only: {jobs}");
    let again = local.json(&["plugin", "install", &format!("graveyard@{}", g.url), "--as", "graveyard-two", "--machine", REMOTE]);
    assert!(again["needs_trust"].is_null() && again["row"]["name"] == "graveyard-two", "a trusted source asks once: {again}");

    let chat = local.json(&["session", "create", "Sweep", "--workspace", "box/workspace/graveyard:graveyard"]);
    let chat_id = chat["id"].as_str().unwrap().to_owned();
    assert!(remote.path("data/plugin-state/graveyard/workspaces/graveyard/CLAUDE.md").is_file(), "the chat runs in box's run folder");
    let refused = local.run(&["plugin", "update", "graveyard", "--machine", REMOTE]);
    assert_ne!(refused.status.code(), Some(0));
    assert!(stderr(&refused).contains("live chats"), "{}", stderr(&refused));
    let updated = local.json(&["plugin", "update", "graveyard", "--stop", "--machine", REMOTE]);
    assert_eq!((updated["from"].as_str(), updated["to"].as_str(), updated["stopped"].clone()), (Some("0.1.0"), Some("0.2.0"), json!([chat_id])), "{updated}");
    let back = local.json(&["plugin", "update", "graveyard", "--version", "0.1.0", "--machine", REMOTE]);
    assert_eq!((back["plugin"]["machine"].as_str(), back["to"].as_str()), (Some(REMOTE), Some("0.1.0")), "{back}");
    assert_eq!(std::fs::read_to_string(g.remote_copy().join("workspaces/graveyard/AGENTS.md")).unwrap(), "# Graveyard\n");
    let nowhere = local.run(&["plugin", "install", &format!("graveyard@{}", g.url), "--machine", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(3), "{}", stderr(&nowhere));
}

/// A fetch outlives the link's change deadline: the hub waits the fetch's own limit for install and trust, so a slow source is not a
/// lost reply. Writes that do not fetch keep the short deadline.
#[test]
fn two_machines_plugin_install_outlives_the_change_deadline() {
    let g = Graveyard::with_link(json!({"change_ms": 1}));
    let local = &g.f.machines.local;
    // A plain write gets the 1 ms deadline. It fails as unanswered, or as busy when a background call of the hub holds the
    // link, and both come from the short deadline. A reply can still beat 1 ms on an idle machine, so a success only tries again.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let quick = local.run(&["plugin", "disable", "same", "--machine", REMOTE]);
        let said = stderr(&quick);
        if !quick.status.success() {
            assert!(said.contains("did not answer in 0.001 s") || said.contains("is busy with an earlier call"), "a plain write failed for another reason than the 1 ms deadline: {said}");
            break;
        }
        assert!(Instant::now() < deadline, "every plain write beat the 1 ms change deadline for 30 s");
    }
    let asked = local.json(&["plugin", "install", &format!("graveyard@{}:0.1.0", g.url), "--machine", REMOTE]);
    assert_eq!(asked["needs_trust"]["collection"], "hay-kot", "{asked}");
    let trusted = local.json(&["plugin", "source", "trust", &g.url, "--machine", REMOTE]);
    assert_eq!((trusted["installed"][0]["name"].as_str(), trusted["failed"].clone()), (Some("graveyard"), json!([])), "{trusted}");
    assert!(g.remote_copy().join("workflows/sweep.yaml").is_file());
}

/// Trust and install in one call through the hub: box trusts the source and installs at once, records who called, and this computer
/// stays as it was.
#[test]
fn two_machines_plugin_install_with_trust() {
    let g = Graveyard::new();
    let local = &g.f.machines.local;
    let done = local.json(&["plugin", "install", &format!("graveyard@{}:0.1.0", g.url), "--trust", "--machine", REMOTE]);
    assert!(done["needs_trust"].is_null(), "the install does not wait for trust: {done}");
    assert_eq!(
        (done["machine"].as_str(), done["plugin"].as_str(), done["row"]["machine"].as_str(), done["row"]["origin"].as_str(), done["row"]["version"].as_str()),
        (Some(REMOTE), Some("graveyard"), Some(REMOTE), Some("installed"), Some("0.1.0")),
        "{done}"
    );
    assert!(g.remote_copy().join("workflows/sweep.yaml").is_file() && !local.path("data/plugins/hay-kot").exists());

    let sources = local.json(&["plugin", "source", "list"]);
    let rows: Vec<(&str, bool, Value)> = sources["sources"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["trusted"].as_bool().unwrap(), r["pending"].clone())).collect();
    assert_eq!(rows, [(REMOTE, true, json!([]))], "box trusts the source and nothing waits; this computer has no row: {sources}");
    let by = &sources["sources"][0]["trusted_by"];
    assert!(matches!(by["kind"].as_str(), Some("person" | "agent")) && by["by"].as_str().is_some_and(|by| !by.is_empty()), "box records who called: {sources}");

    let jobs = local.json(&["plugin", "job", "list", "--plugin", "graveyard"]);
    let on: Vec<(&str, bool)> = jobs["jobs"].as_array().unwrap().iter().map(|j| (j["machine"].as_str().unwrap(), j["on"].as_bool().unwrap())).collect();
    assert_eq!(on, [(REMOTE, true)], "its cron runs on box only, as after plugin_source.trust: {jobs}");
}

#[test]
fn two_machines_plugin_source_trust() {
    let g = Graveyard::new();
    let local = &g.f.machines.local;
    local.json(&["plugin", "install", &format!("graveyard@{}", g.url), "--machine", REMOTE]);
    local.json(&["plugin", "install", &format!("graveyard@{}", g.url)]);
    let trusted = local.json(&["plugin", "source", "trust", &g.url, "--machine", REMOTE]);
    assert_eq!((trusted["source"]["trusted"].as_bool(), trusted["source"]["name"].as_str()), (Some(true), Some("hay-kot")), "{trusted}");
    let sources = local.json(&["plugin", "source", "list"]);
    let rows: Vec<(&str, bool, Value)> = sources["sources"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["trusted"].as_bool().unwrap(), r["pending"].clone())).collect();
    assert_eq!(rows, [("local", false, json!(["graveyard"])), (REMOTE, true, json!([]))], "trust on box leaves this computer's request waiting: {sources}");
}

#[test]
fn two_machines_plugin_source_list() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    let listed = g.f.machines.local.json(&["plugin", "source", "list", "--machine", REMOTE]);
    assert_eq!((listed["sources"][0]["machine"].as_str(), listed["sources"][0]["installed"].clone()), (Some(REMOTE), json!(["graveyard"])), "{listed}");
    assert_eq!(g.f.machines.local.json(&["plugin", "source", "list", "--machine", "local"])["sources"], json!([]));
}

#[test]
fn two_machines_plugin_source_dismiss() {
    let g = Graveyard::new();
    let local = &g.f.machines.local;
    local.json(&["plugin", "install", &format!("graveyard@{}", g.url), "--machine", REMOTE]);
    local.json(&["plugin", "install", &format!("graveyard@{}", g.url)]);
    let row = local.json(&["plugin", "source", "dismiss", &g.url, "--plugin", "graveyard", "--machine", REMOTE]);
    assert_eq!((row["machine"].as_str(), row["pending"].clone()), (Some(REMOTE), json!([])), "{row}");
    let sources = local.json(&["plugin", "source", "list"]);
    let rows: Vec<(&str, Value)> = sources["sources"].as_array().unwrap().iter().map(|r| (r["machine"].as_str().unwrap(), r["pending"].clone())).collect();
    assert_eq!(rows, [("local", json!(["graveyard"]))], "this computer's request still waits: {sources}");
}

#[test]
fn two_machines_plugin_source_untrust() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    let local = &g.f.machines.local;
    let row = local.json(&["plugin", "source", "untrust", "hay-kot", "--machine", REMOTE]);
    assert_eq!((row["machine"].as_str(), row["trusted"].as_bool(), row["installed"].clone()), (Some(REMOTE), Some(false), json!(["graveyard"])), "the installed plugin stays: {row}");
    let listed = local.json(&["plugin", "list", "--machine", REMOTE]);
    let shown = listed["plugins"].as_array().unwrap().iter().find(|p| p["name"] == "graveyard").unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(shown["installed"]["untrusted"], true, "the row on the other machine says so: {listed}");
    let refused = local.run(&["plugin", "update", "graveyard", "--machine", REMOTE]);
    assert!(stderr(&refused).contains("no longer trusts"), "{}", stderr(&refused));
    let asked = local.json(&["plugin", "update", "graveyard", "--machine", REMOTE, "--review"]);
    assert_eq!((asked["changed"].as_bool(), asked["needs_trust"]["collection"].as_str()), (Some(false), Some("hay-kot")), "the update asks for the trust again: {asked}");
    let digest = asked["needs_trust"]["digest"].as_str().unwrap();
    let updated = local.json(&["plugin", "update", "graveyard", "--machine", REMOTE, "--trust", "--digest", digest]);
    assert_eq!((updated["changed"].as_bool(), updated["plugin"]["machine"].as_str()), (Some(true), Some(REMOTE)), "{updated}");
    let sources = local.json(&["plugin", "source", "list", "--machine", REMOTE]);
    assert_eq!(sources["sources"][0]["trusted"], true, "{sources}");
}

#[test]
fn two_machines_plugin_catalog() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    let offered = g.f.machines.local.json(&["plugin", "catalog", &g.url, "--machine", REMOTE]);
    assert_eq!((offered["machine"].as_str(), offered["name"].as_str(), offered["trusted"].as_bool()), (Some(REMOTE), Some("hay-kot"), Some(true)), "{offered}");
    assert_eq!((offered["plugins"][0]["version"].as_str(), offered["plugins"][0]["installed"].as_str()), (Some("0.2.0"), Some("graveyard")));
    let here = g.f.machines.local.json(&["plugin", "catalog", &g.url]);
    assert_eq!((here["trusted"].as_bool(), here["plugins"][0]["installed"].clone()), (Some(false), Value::Null), "this computer has none of box's state: {here}");
}

#[test]
fn two_machines_plugin_versions() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    let versions = g.f.machines.local.json(&["plugin", "versions", "graveyard", "--machine", REMOTE]);
    assert_eq!((versions["machine"].as_str(), versions["versions"].clone(), versions["installed"].as_str()), (Some(REMOTE), json!(["0.1.0", "0.2.0"]), Some("0.1.0")), "{versions}");
    let unknown = g.f.machines.local.run(&["plugin", "versions", "graveyard"]);
    assert_ne!(unknown.status.code(), Some(0), "graveyard is installed on box, not here");
}

#[test]
fn two_machines_plugin_check_updates() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    let local = &g.f.machines.local;
    let checked = local.json(&["plugin", "check_updates", "--machine", REMOTE]);
    assert_eq!((checked["machine"].as_str(), checked["available"].clone()), (Some(REMOTE), json!([{"plugin": "graveyard", "version": "0.2.0"}])), "{checked}");
    let row = local.json(&["plugin", "list", "--machine", REMOTE])["plugins"].as_array().unwrap().iter().find(|p| p["name"] == "graveyard").unwrap().clone();
    assert_eq!((row["machine"].as_str(), row["installed"]["update"].clone()), (Some(REMOTE), json!({"version": "0.2.0"})), "box's row carries box's find: {row}");
    let here = local.json(&["plugin", "check_updates"]);
    assert_eq!((here["checked"].clone(), here["available"].clone()), (json!([]), json!([])), "this computer installed nothing: {here}");
}

#[test]
fn two_machines_plugin_update() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    std::fs::write(g.remote_copy().join("workflows/sweep.yaml"), "# edited\n").unwrap();
    let refused = g.f.machines.local.run(&["plugin", "update", "graveyard", "--machine", REMOTE]);
    assert!(stderr(&refused).contains("workflows/sweep.yaml"), "{}", stderr(&refused));
    let updated = g.f.machines.local.json(&["plugin", "update", "graveyard", "--force", "--machine", REMOTE]);
    assert_eq!((updated["plugin"]["machine"].as_str(), updated["to"].as_str(), updated["changed"].as_bool()), (Some(REMOTE), Some("0.2.0"), Some(true)), "{updated}");
    assert_eq!(std::fs::read_to_string(g.remote_copy().join("workflows/sweep.yaml")).unwrap(), GRAVEYARD_SWEEP);
}

#[test]
fn two_machines_plugin_pin() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    let row = g.f.machines.local.json(&["plugin", "pin", "graveyard", "--on", "false", "--machine", REMOTE]);
    assert_eq!((row["machine"].as_str(), row["installed"]["pinned"].as_bool()), (Some(REMOTE), Some(false)), "{row}");
    let pinned = g.f.machines.remote.json(&["plugin", "show", "graveyard"]);
    assert_eq!(pinned["installed"]["pinned"], false, "box keeps the change");
}

#[test]
fn two_machines_plugin_remove() {
    let g = Graveyard::new();
    g.on_box("0.1.0");
    let removed = g.f.machines.local.json(&["plugin", "remove", "graveyard", "--purge", "--machine", REMOTE]);
    assert_eq!((removed["machine"].as_str(), removed["plugin"].as_str(), removed["purged"].as_bool()), (Some(REMOTE), Some("graveyard"), Some(true)), "{removed}");
    assert!(!g.remote_copy().exists() && !g.f.machines.remote.path("data/plugin-state/graveyard").exists());
    let sources = g.f.machines.local.json(&["plugin", "source", "list", "--machine", REMOTE]);
    assert_eq!(sources["sources"][0]["removed"], json!(["graveyard"]), "{sources}");
}

/// A pending ask on the remote machine's session, made by the remote's own `ktrl`: its id as the hub names it.
fn remote_ask(f: &Fixture) -> String {
    let made = f.machines.remote.json(&["ask", "create", "Ship it?", "--option", "Yes", "--option", "No", "--session", SAME_ID, "--wait", "0"]);
    let id = made["id"].as_str().unwrap().strip_prefix("local/").unwrap().to_owned();
    format!("{REMOTE}/{id}")
}

#[test]
fn two_machines_ask_create() {
    let f = Fixture::new(State::Active, State::Active);
    let (local, remote) = (&f.machines.local, &f.machines.remote);
    let made = local.json(&["ask", "create", "Which store?", "--option", "Join table", "--option", "JSON column", "--session", &Fixture::qualified(), "--wait", "0"]);
    assert_eq!((made["machine"].as_str(), made["session"].as_str(), made["status"].as_str()), (Some(REMOTE), Some(Fixture::qualified().as_str()), Some("pending")), "{made}");
    assert!(made["id"].as_str().unwrap().starts_with("box/ask-"), "{made}");
    assert_eq!(made["nonblocking"], true, "{made}");
    let there = remote.json(&["ask", "list"]);
    assert_eq!(there["asks"][0]["questions"][0]["question"], "Which store?", "the ask lives on the session's machine: {there}");
    assert!(local.json(&["ask", "list", "--machine", "local"])["asks"].as_array().unwrap().is_empty());
    // The hub raises its own needs row from the machine's event, so the bell of the app on this side shows it.
    wait_for("the hub's needs row for box's ask", || {
        local.json(&["notification", "list", "--unread"])["notifications"].as_array().unwrap().iter().any(|row| row["source"] == "ask" && row["machine"] == REMOTE && row["session"] == SAME_ID)
    });
}

#[test]
fn two_machines_ask_wait() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    let pending = f.machines.local.json(&["ask", "wait", &id, "--wait", "0"]);
    assert_eq!((pending["id"].as_str(), pending["status"].as_str()), (Some(id.as_str()), Some("pending")), "{pending}");
    f.machines.remote.json(&["ask", "answer", id.strip_prefix("box/").unwrap(), "Yes"]);
    let answered = f.machines.local.json(&["ask", "wait", &id, "--wait", "10"]);
    assert_eq!((answered["status"].as_str(), answered["answers"][0]["picked"].clone()), (Some("answered"), json!(["Yes"])), "{answered}");
}

/// The hub's own wait is not the agent's: the machine of the agent still owes it the answer.
#[test]
fn an_answer_through_the_hub_is_owed_to_the_agent_that_stopped_waiting() {
    let machines = Machines::new();
    let path = common::any_folder();
    machines.remote.seed_agent_session(SAME_ID, SAME_NAME, &path, "claude", State::Active, None);
    machines.link(json!({}));
    let made = machines.remote.json(&["ask", "create", "Ship it?", "--option", "Yes", "--option", "No", "--session", SAME_ID, "--agent", "claude", "--wait", "0.01"]);
    assert_eq!((made["status"].as_str(), &made["answer_follows"]), (Some("pending"), &json!(true)), "{made}");
    let id = made["id"].as_str().unwrap().strip_prefix("local/").unwrap();
    let there = format!("{REMOTE}/{id}");
    machines.local.json(&["ask", "answer", &there, "Yes"]);
    assert_eq!(machines.local.json(&["ask", "wait", &there, "--wait", "10"])["status"], "answered");
    let store = sessions::SessionStore::open(&machines.remote.path("data/sessions.db")).unwrap();
    assert_eq!(store.ask(id).unwrap().unwrap().delivery, Some(sessions::asks::Delivery::Owed));
}

/// pi's question tool on another machine asks with `wait` 0 and waits then: the card opens on this side too.
#[test]
fn the_hub_shows_that_an_agent_there_waits_on_its_ask_after_all() {
    let machines = Machines::new();
    let path = common::any_folder();
    machines.remote.seed_agent_session(SAME_ID, SAME_NAME, &path, "pi", State::Active, None);
    machines.link(json!({}));
    let made = machines.remote.json(&["ask", "create", "Ship it?", "--option", "Yes", "--option", "No", "--session", SAME_ID, "--agent", "pi", "--wait", "0"]);
    let id = made["id"].as_str().unwrap().strip_prefix("local/").unwrap();
    let there = format!("{REMOTE}/{id}");
    let nonblocking = || machines.local.json(&["ask", "list"])["asks"][0]["nonblocking"] == true;
    machines.local.json(&["ask", "wait", &there, "--wait", "0.01"]);
    assert!(nonblocking(), "the hub's own wait is not the agent's");
    let mut wait = machines.remote.command(&["ask", "wait", id, "--wait", "0.01"]);
    wait.env("KTRLR_SESSION", SAME_ID).env("KTRLR_AGENT", "pi");
    let waited = common::run_with_deadline(wait);
    assert!(waited.status.success(), "{}", String::from_utf8_lossy(&waited.stderr));
    assert!(!nonblocking());
}

#[test]
fn two_machines_ask_answer() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    let answered = f.machines.local.json(&["ask", "answer", &id, "No"]);
    assert_eq!((answered["id"].as_str(), answered["status"].as_str()), (Some(id.as_str()), Some("answered")), "{answered}");
    let there = f.machines.remote.json(&["ask", "list", "--all"]);
    assert_eq!(there["asks"][0]["answers"][0]["picked"], json!(["No"]), "{there}");
    wait_for("the hub's row for the answered ask is read", || {
        f.machines.local.json(&["notification", "list", "--unread"])["notifications"].as_array().unwrap().iter().all(|row| row["source"] != "ask")
    });
}

#[test]
fn two_machines_ask_reply() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    let replied = f.machines.local.json(&["ask", "reply", &id, "Which branch?"]);
    assert_eq!((replied["id"].as_str(), replied["status"].as_str(), replied["note"].as_str()), (Some(id.as_str()), Some("replied"), Some("Which branch?")), "{replied}");
    let there = f.machines.remote.json(&["ask", "list", "--all"]);
    assert_eq!(there["asks"][0]["status"], "replied", "{there}");
    wait_for("the hub's row for the replied ask is read", || {
        f.machines.local.json(&["notification", "list", "--unread"])["notifications"].as_array().unwrap().iter().all(|row| row["source"] != "ask")
    });
}

#[test]
fn two_machines_ask_cancel() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    let cancelled = f.machines.local.json(&["ask", "cancel", &id]);
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
    assert_eq!(f.machines.remote.json(&["ask", "list", "--all"])["asks"][0]["status"], "cancelled");
}

#[test]
fn two_machines_ask_withdraw() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    let withdrawn = f.machines.local.json(&["ask", "withdraw", &id, "--note", "found it myself"]);
    assert_eq!((withdrawn["id"].as_str(), withdrawn["status"].as_str(), withdrawn["note"].as_str()), (Some(id.as_str()), Some("withdrawn"), Some("found it myself")), "{withdrawn}");
    assert_eq!(f.machines.remote.json(&["ask", "list", "--all"])["asks"][0]["status"], "withdrawn");
    wait_for("the hub's row for the withdrawn ask is read", || {
        f.machines.local.json(&["notification", "list", "--unread"])["notifications"].as_array().unwrap().iter().all(|row| row["source"] != "ask")
    });
}

#[test]
fn two_machines_ask_answer_by_a_person_at_the_hub_names_the_person() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    let local = &f.machines.local;
    let paths = ktrlr_proto::Paths { config_home: local.path("config"), data_home: local.path("data"), run_dir: local.path("data"), socket: local.path("s.sock") };
    let mut app = ktrlr_client::connect_existing(&paths, ktrlr_proto::APP_CLIENT).unwrap();
    app.call("ask.answer", json!({"id": id, "answer": ["Yes"]})).unwrap();
    let there = f.machines.remote.json(&["ask", "list", "--all"]);
    assert_eq!(there["asks"][0]["settled_by"], json!({"kind": "person", "device": ktrlr_proto::host_name()}), "{there}");
}

#[test]
fn two_machines_ask_list() {
    let f = Fixture::new(State::Active, State::Active);
    let id = remote_ask(&f);
    f.machines.local.json(&["ask", "create", "Here?", "--option", "Yes", "--option", "No", "--session", &format!("local/{SAME_ID}"), "--wait", "0"]);
    let both = f.machines.local.json(&["ask", "list"]);
    let rows: Vec<(&str, &str)> = both["asks"].as_array().unwrap().iter().map(|a| (a["machine"].as_str().unwrap(), a["questions"][0]["question"].as_str().unwrap())).collect();
    assert_eq!(rows, [("local", "Here?"), (REMOTE, "Ship it?")], "{both}");
    let only_box = f.machines.local.json(&["ask", "list", "--session", &Fixture::qualified()]);
    assert_eq!(only_box["asks"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect::<Vec<_>>(), [id.as_str()]);
}

#[cfg(unix)]
#[test]
fn two_machines_share_parts() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let as_agent = c.f.machines.local.run_as("s-caller", &["share", "parts", id, "--documents", "true"]);
    assert!(!as_agent.status.success() && stderr(&as_agent).contains("only a person at the host"), "the hub refuses an agent's call before it forwards it: {}", stderr(&as_agent));
    let as_agent = c.f.machines.local.run_as("s-caller", &["share", "parts", id, "--tasks", "true"]);
    assert!(!as_agent.status.success() && stderr(&as_agent).contains("only a person at the host"), "{}", stderr(&as_agent));
    assert_eq!(c.f.machines.local.json(&["share", "parts", id, "--tasks", "true"])["tasks"], true, "a person's call reaches the remote");
    let nobody = c.f.machines.local.run(&["share", "parts", "box/sh-none", "--documents", "false"]);
    assert!(!nobody.status.success() && stderr(&nobody).contains("no share sh-none"), "the remote answered that it has no such share: {}", stderr(&nobody));
    let off = c.f.machines.local.json(&["share", "parts", id, "--documents", "false"]);
    assert_eq!((off["id"].as_str(), off["machine"].as_str()), (Some(id), Some(REMOTE)), "{off}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_diff_show() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let as_agent = c.f.machines.local.run_as("s-caller", &["share", "diff_show", id, ".env", "--version", "1-2"]);
    assert!(!as_agent.status.success() && stderr(&as_agent).contains("only a person at the host"), "the hub refuses an agent's call before it forwards it: {}", stderr(&as_agent));
    let off = c.f.machines.local.run(&["share", "diff_show", id, ".env", "--version", "1-2"]);
    assert!(!off.status.success() && stderr(&off).contains("does not show its diff"), "the remote answered for its share: {}", stderr(&off));
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_documents() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    let list = c.f.machines.local.json(&["share", "joined_documents", id]);
    assert_eq!((list["joined"].as_str(), list["machine"].as_str(), list["documents"].clone()), (Some(id), Some(REMOTE), json!([])), "{list}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_document() {
    let (c, _server, started) = remote_joining();
    let refused = c.f.machines.local.run(&["share", "joined_document", started["id"].as_str().unwrap(), "d-1"]);
    assert!(!refused.status.success() && stderr(&refused).contains("shares no documents"), "box answered: {}", stderr(&refused));
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_diff() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    let list = c.f.machines.local.json(&["share", "joined_diff", id]);
    assert_eq!((list["joined"].as_str(), list["machine"].as_str(), list["files"].clone()), (Some(id), Some(REMOTE), json!([])), "{list}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_diff_files() {
    let (c, _server, started) = remote_joining();
    let refused = c.f.machines.local.run(&["share", "joined_diff_files", started["id"].as_str().unwrap(), "f-1"]);
    assert!(!refused.status.success() && stderr(&refused).contains("shares no diff"), "box answered: {}", stderr(&refused));
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_threads() {
    let (c, _server, started) = remote_joining();
    let id = started["id"].as_str().unwrap();
    let read = c.f.machines.local.json(&["share", "joined_threads", id, "d-1"]);
    assert_eq!((read["joined"].as_str(), read["machine"].as_str(), read["listed"].as_bool()), (Some(id), Some(REMOTE), Some(false)), "{read}");
}

#[cfg(unix)]
#[test]
fn two_machines_share_joined_thread() {
    let (c, _server, started) = remote_joining();
    let refused = c.f.machines.local.run(&["share", "joined_thread", started["id"].as_str().unwrap(), "send", "--document", "d-1"]);
    assert!(!refused.status.success() && stderr(&refused).contains("the share is not live"), "box answered: {}", stderr(&refused));
}

#[cfg(unix)]
#[test]
fn two_machines_share_threads() {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let read = c.f.machines.local.json(&["share", "threads", id]);
    assert_eq!((read["share"].as_str(), read["machine"].as_str(), read["documents"].clone()), (Some(id), Some(REMOTE), json!([])), "{read}");
}

/// The remote's share shows no documents, so the refusal is the remote's own: it looked for the share and what it shows.
#[cfg(unix)]
fn the_remote_refuses(args: &[&str], why: &str) {
    let (c, _server, made) = shared_on_the_remote();
    let id = made["id"].as_str().unwrap();
    let args: Vec<&str> = args.iter().map(|arg| if *arg == "SHARE" { id } else { arg }).collect();
    let refused = c.f.machines.local.run(&args);
    assert!(!refused.status.success() && stderr(&refused).contains(why), "{}", stderr(&refused));
}

#[cfg(unix)]
#[test]
fn two_machines_share_comment() {
    the_remote_refuses(&["share", "comment", "SHARE", "plans/a.md", "Hi", "--quote", "Plan"], "is no longer shared");
    the_remote_refuses(&["share", "comment", "SHARE", "src/a.rs", "Hi", "--diff", "--diff-version", &"a".repeat(64), "--start", "new:1"], "is no longer shared");
}

#[cfg(unix)]
#[test]
fn two_machines_share_send_threads() {
    the_remote_refuses(&["share", "send_threads", "SHARE", "plans/a.md"], "is no longer shared");
}

#[cfg(unix)]
#[test]
fn two_machines_share_reply() {
    the_remote_refuses(&["share", "reply", "box/k3f9", "Hi"], "is no longer shared");
}

#[cfg(unix)]
#[test]
fn two_machines_share_resolve() {
    the_remote_refuses(&["share", "resolve", "box/k3f9"], "is no longer shared");
}

#[cfg(unix)]
#[test]
fn two_machines_share_edit_comment() {
    the_remote_refuses(&["share", "edit_comment", "box/k3f9", "c1", "Hi"], "is no longer shared");
}

#[cfg(unix)]
#[test]
fn two_machines_share_delete_comment() {
    the_remote_refuses(&["share", "delete_comment", "box/k3f9", "c1"], "is no longer shared");
}
