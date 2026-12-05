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
use std::time::Duration;

use common::{Machines, REMOTE};
use serde_json::{Value, json};

/// Ops without a two-machine test yet. Routing to another machine is
/// hc-jtfeobb8; each op leaves this list with the test that proves it.
const PENDING: &[(&str, &str)] = &[
    ("machine.add", "acts on this hub's machine list, not on a machine's data; covered in tests/machines.rs"),
    ("machine.connect", "acts on this hub's link to a machine; covered in tests/machines.rs"),
    ("machine.list", "reads this hub's machine list; covered in tests/machines.rs"),
    ("machine.remove", "acts on this hub's machine list; covered in tests/machines.rs"),
    ("machine.rename", "acts on this hub's machine list; covered in tests/machines.rs"),
    ("machine.update", "acts on this hub's machine list and the install on the machine; covered in tests/machines.rs"),
    ("repo.list", "hc-jtfeobb8"),
    ("run.cancel", "hc-jtfeobb8"),
    ("run.exec", "hc-jtfeobb8"),
    ("run.list", "hc-jtfeobb8"),
    ("run.logs", "hc-jtfeobb8"),
    ("run.retry", "hc-jtfeobb8"),
    ("run.show", "hc-jtfeobb8"),
    ("session.create", "hc-jtfeobb8"),
    ("session.delete", "hc-jtfeobb8"),
    ("session.list", "hc-jtfeobb8"),
    ("session.read", "hc-jtfeobb8"),
    ("session.recycle", "hc-jtfeobb8"),
    ("session.risk", "hc-jtfeobb8"),
    ("session.send", "hc-jtfeobb8"),
    ("session.show", "hc-jtfeobb8"),
    ("session.open", "hc-jtfeobb8"),
    ("session.start", "hc-jtfeobb8"),
    ("session.stop", "hc-jtfeobb8"),
    ("session.update", "hc-jtfeobb8"),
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
