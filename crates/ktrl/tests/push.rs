//! Every source of a push notification, on this machine and on a linked one: one row on the hub and one note at the relay.
//! Both daemons run in this process, so the test owns their cores and the hub's push clock, and the hub reaches the other
//! through the real `ktrl daemon stdio`.
#![cfg(unix)]

mod common;
#[path = "../../ktrlr-daemon/tests/common/mod.rs"]
mod daemon_common;
#[path = "../../ktrlr-daemon/tests/push_relay/mod.rs"]
mod push_relay;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::Scratch;
use daemon_common::{Conn, serve};
use ktrlr_daemon::{Daemon, DaemonOptions, HcOutput, MachineCatalog};
use ktrlr_proto::Paths;
use push_relay::{Core, Relay, key};
use serde_json::{Value, json};
use test_support::{wait_for as wait_until, wait_for_some};

/// Asks to write a file on the first message, and finishes the turn once allowed.
const STUB_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_1","name":"Write","input":{"file_path":"a.txt"}}]}}'
      printf '%s\n' '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"a.txt"},"tool_use_id":"toolu_1"}}' ;;
    *'"behavior":"allow"'*)
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

/// Answers the batched lookup with the pull request in `pr-node.json` for branch `main`.
const FAKE_GH: &str = r#"#!/bin/sh
d=$(dirname "$0")
[ "$1 $2 $3" = "api -i graphql" ] || exit 1
echo call >> "$d/gh-calls.log"
printf 'HTTP/2.0 200 OK\r\nX-Ratelimit-Remaining: 4000\r\nX-Ratelimit-Limit: 5000\r\n\r\n{"data":{'
sep=""
for arg in "$@"; do
  case "$arg" in
    b[0-9]*=*) alias=${arg%%=*}; alias=p${alias#b}
      if [ "${arg#*=}" = main ]; then nodes="[$(cat "$d/pr-node.json")]"; else nodes='[]'; fi
      printf '%s"%s":{"pullRequests":{"nodes":%s}}' "$sep" "$alias" "$nodes"; sep=",";;
  esac
done
printf '}}\n'
"#;

struct Catalog(&'static str);

impl MachineCatalog for Catalog {
    fn hc(&self, _: &[&str], _: Option<&[u8]>, _: Duration) -> std::io::Result<HcOutput> {
        Ok(HcOutput { code: 0, stdout: self.0.into(), stderr: String::new() })
    }
}

const NO_MACHINES: &str = r#"{"machines":[]}"#;
const BOX: &str = r#"{"machines":[{"name":"box","target":"box.example","host":"box.example","state":"connected","version":"0.1.23"}]}"#;

struct Machine {
    daemon: Daemon,
    core: Arc<Core>,
    scratch: Scratch,
}

impl Machine {
    /// A daemon on a scratch home, at the paths `Scratch::stdio_argv` reaches.
    fn start(scratch: Scratch, core: Core, catalog: &'static str, config: Value) -> Machine {
        let data = scratch.path("data");
        let paths = Paths { config_home: scratch.path("config"), data_home: data.clone(), run_dir: data.clone(), socket: scratch.path("s.sock") };
        std::fs::create_dir_all(&data).unwrap();
        scratch.write_daemon_json(&config);
        let core = Arc::new(core);
        let mut options = DaemonOptions::new(paths.clone());
        options.built_in_plugin = false;
        options.terminals = Some(core.clone());
        options.machines = Some(Arc::new(Catalog(catalog)));
        options.claude_config_dir = Some(data.join("claude"));
        options.codex_home = Some(data.join("codex"));
        options.pi_sessions_dir = Some(data.join("pi"));
        options.gh_program = data.join("fake-gh");
        options.curl_program = data.join("fake-curl");
        options.local_bin = data.join("local-bin");
        options.pr_poll = Duration::from_millis(100);
        let daemon = Daemon::open(options).unwrap();
        serve(&daemon, &paths);
        wait_until("the daemon to watch core", || core.watched());
        Machine { daemon, core, scratch }
    }

    fn call(&self, method: &str, params: Value) -> Value {
        Conn::greeted(&self.scratch.path("s.sock")).call(method, params).unwrap_or_else(|e| panic!("{method}: {e}"))
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.daemon.stop();
        self.core.close();
    }
}

struct Hub {
    hub: Machine,
    remote: Machine,
    relay: Relay,
    folder: tempfile::TempDir,
}

impl Hub {
    /// A hub with one registered phone, linked to `box`. `watch` is added to both machines' `daemon.json`.
    fn new(hub_core: Core, remote_core: Core, watch: Value) -> Hub {
        let relay = Relay::start();
        let remote = Machine::start(Scratch::new(), remote_core, NO_MACHINES, watch.clone());
        let mut config = watch;
        config["push"] = json!({"relay": relay.url});
        config["machines"] = json!({"box": {"argv": remote.scratch.stdio_argv()}});
        config["link"] = json!({"list_ms": 15_000});
        let hub = Machine::start(Scratch::new(), hub_core, BOX, config);
        wait_until("the link to box", || hub.call("machine.list", json!({}))["machines"].as_array().unwrap().iter().any(|m| m["name"] == "box" && m["link"] == "connected"));
        hub.call("push.register", json!({"device": "d1", "name": "Phone", "handle": "h1", "relay": relay.url, "key": key(), "show_question": true}));
        Hub { hub, remote, relay, folder: common::folder("ktrl-push-") }
    }

    /// A session on the machine `at` names, run by the stub claude. Its id as the hub's ops take it.
    fn session(&self, at: &str, path: &Path) -> String {
        let machine = if at == "box" { &self.remote } else { &self.hub };
        let stub = machine.scratch.path("claude");
        machine.scratch.write_executable("claude", STUB_CLAUDE);
        let made = machine.call("session.create", json!({"name": "Fix login", "path": path, "agent": stub, "wait": true}));
        let id = made["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
        let id = if at == "box" { format!("box/{id}") } else { id };
        wait_until("the hub to list the session", || self.hub.call("session.list", json!({})).to_string().contains(id.trim_start_matches("box/")));
        id
    }

    fn path(&self) -> PathBuf {
        common::canonical(self.folder.path())
    }

    fn rows(&self) -> Vec<Value> {
        let listed = self.hub.call("notification.list", json!({}));
        listed["notifications"].as_array().unwrap().clone()
    }

    fn needs(&self) -> Vec<Value> {
        self.rows().into_iter().filter(|row| row["level"] == "needs").collect()
    }

    /// The one row and the one note, once the sender has nothing left to do.
    fn one(&self) -> (Value, Value) {
        wait_until("a needs row on the hub", || !self.needs().is_empty());
        self.hub.daemon.tick_push();
        wait_until("the push sender to settle", || self.hub.daemon.push_settled());
        let (rows, notes) = (self.needs(), self.relay.notes());
        assert_eq!((rows.len(), notes.len()), (1, 1), "{rows:?} {notes:?}");
        (rows[0].clone(), notes[0].clone())
    }
}

fn blocks_in_conversation(at: &str) {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session(at, &h.path());
    h.hub.call("conversation.switch", json!({"session": session, "view": "conversation"}));
    h.hub.call("conversation.send", json!({"session": session, "text": "make a file"}));

    let (row, note) = h.one();
    let machine = if at == "box" { "box" } else { "local" };
    assert_eq!((row["machine"].as_str(), note["machine"].as_str(), note["title"].as_str()), (Some(machine), Some(machine), Some("Fix login")), "{row} {note}");
    assert_eq!((note["agent"].as_str(), note["terminal"].as_str()), (Some("claude"), None), "{note}");

    // A later row on the hub shows that everything before it arrived.
    h.hub.call("conversation.answer", json!({"session": session, "request": "r1", "allow": true}));
    wait_until("the finished row", || h.rows().len() > 1);
    h.one();
}

#[test]
fn a_blocked_conversation_agent_of_this_machine_sends_one_note() {
    blocks_in_conversation("local");
}

#[test]
fn a_blocked_conversation_agent_of_a_linked_machine_sends_one_note() {
    blocks_in_conversation("box");
}

#[test]
fn a_terminal_agent_of_a_linked_machine_raises_one_row_though_its_session_shows_blocked_too() {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session("box", &h.path());
    // The agent's terminal is its core's first, which the hub's core forwards.
    h.hub.core.appear("box/t1", session.trim_start_matches("box/"));
    h.hub.core.status("box/t1", "working");
    h.remote.core.status("t1", "working");
    h.remote.core.status("t1", "blocked");
    wait_until("the hub to hear that box's session is blocked", || h.hub.call("session.show", json!({"session": session}))["status"] == "blocked");
    h.hub.core.status("box/t1", "blocked");

    let (row, note) = h.one();
    assert_eq!((row["terminal"].as_str(), note["machine"].as_str()), (Some("t1"), Some("box")), "{row} {note}");
}

fn asks(at: &str) {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session(at, &h.path());
    let ask = h.hub.call("ask.create", json!({"session": session, "question": "Which store?", "options": [{"label": "A"}, {"label": "B"}], "wait": 0}));

    let (row, note) = h.one();
    let machine = if at == "box" { "box" } else { "local" };
    assert_eq!((row["source"].as_str(), note["machine"].as_str(), note["body"].as_str()), (Some("ask"), Some(machine), Some("Which store?")), "{row} {note}");

    h.hub.call("ask.answer", json!({"id": ask["id"], "answer": ["A"]}));
    wait_until("the row to be read", || h.needs()[0]["read_at"] != Value::Null);
    h.one();
}

#[test]
fn an_ask_of_this_machine_sends_one_note() {
    asks("local");
}

#[test]
fn an_ask_of_a_linked_machine_sends_one_note() {
    asks("box");
}

fn pull_request_reacts(at: &str) {
    let h = Hub::new(Core::default(), Core::default(), json!({"ship": {"watch": {"checks": "notify"}}}));
    let path = h.path();
    test_support::git(&path, &["init", "-q", "-b", "main"]);
    test_support::git(&path, &["remote", "add", "origin", "git@github.com:o/r.git"]);
    let machine = if at == "box" { &h.remote } else { &h.hub };
    let data = machine.scratch.path("data");
    let put = |checks: &str| {
        let node = json!({"number": 7, "url": "https://github.com/o/r/pull/7", "state": "OPEN", "isDraft": false, "title": "Fix it", "additions": 1, "deletions": 0,
            "mergeable": "MERGEABLE", "headRefOid": "a1", "reviews": {"totalCount": 0}, "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": checks}}}]}});
        std::fs::write(data.join("pr-node.tmp"), node.to_string()).unwrap();
        std::fs::rename(data.join("pr-node.tmp"), data.join("pr-node.json")).unwrap();
    };
    put("SUCCESS");
    machine.scratch.write_executable("data/fake-gh", FAKE_GH);
    let session = h.session(at, &path);
    wait_until("the pull request", || h.hub.call("session.show", json!({"session": session}))["pr"]["checks"] == "passing");
    put("FAILURE");

    let (row, note) = h.one();
    let name = if at == "box" { "box" } else { "local" };
    assert_eq!((row["source"].as_str(), row["machine"].as_str(), note["machine"].as_str()), (Some("ship"), Some(name), Some(name)), "{row} {note}");
    assert_eq!((row["target_url"].as_str(), note["title"].as_str()), (Some("https://github.com/o/r/pull/7"), Some("Fix login")), "{row} {note}");

    let calls = || std::fs::read_to_string(data.join("gh-calls.log")).map_or(0, |log| log.lines().count());
    let seen = wait_for_some("a lookup", || Some(calls()));
    wait_until("two more lookups", || calls() > seen + 2);
    h.one();
}

#[test]
fn a_pull_request_reaction_of_this_machine_sends_one_note() {
    pull_request_reacts("local");
}

#[test]
fn a_pull_request_reaction_of_a_linked_machine_sends_one_note() {
    pull_request_reacts("box");
}
