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
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::Scratch;
use daemon_common::{Conn, serve};
use ktrlr_daemon::{Daemon, DaemonOptions, HcOutput, MachineCatalog};
use ktrlr_proto::Paths;
use push_relay::{Clock, Core, Relay, key};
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

/// Core's machine list. `hc machine rm` empties it, and `NO_CORE` is a core that does not answer.
struct Catalog(Mutex<&'static str>);

impl MachineCatalog for Catalog {
    fn hc(&self, args: &[&str], _: Option<&[u8]>, _: Duration) -> std::io::Result<HcOutput> {
        let mut listed = self.0.lock().unwrap();
        if args.starts_with(&["machine", "rm"]) {
            *listed = NO_MACHINES;
        }
        Ok(HcOutput { code: i32::from(*listed == NO_CORE), stdout: (*listed).into(), stderr: String::new() })
    }
}

const NO_CORE: &str = "";
const NO_MACHINES: &str = r#"{"machines":[]}"#;
const BOX: &str = r#"{"machines":[{"name":"box","target":"box.example","host":"box.example","state":"connected","version":"0.1.23"}]}"#;

struct Machine {
    daemon: Daemon,
    core: Arc<Core>,
    scratch: Scratch,
    push_clock: Clock,
}

impl Machine {
    /// A daemon on a scratch home, at the paths `Scratch::stdio_argv` reaches.
    fn start(scratch: Scratch, core: Core, catalog: &'static str, config: Value) -> Machine {
        let push_clock = Clock::default();
        let (daemon, core) = Machine::open(&scratch, core, catalog, &config, &push_clock);
        Machine { daemon, core, scratch, push_clock }
    }

    /// Ends the daemon and starts another on the same home.
    fn restart(&mut self, catalog: &'static str, config: &Value) {
        self.daemon.stop();
        self.core.close();
        std::fs::remove_file(self.scratch.path("s.sock")).unwrap();
        (self.daemon, self.core) = Machine::open(&self.scratch, Core::default(), catalog, config, &self.push_clock);
    }

    fn open(scratch: &Scratch, core: Core, catalog: &'static str, config: &Value, push_clock: &Clock) -> (Daemon, Arc<Core>) {
        let data = scratch.path("data");
        let paths = Paths { config_home: scratch.path("config"), data_home: data.clone(), run_dir: data.clone(), socket: scratch.path("s.sock") };
        std::fs::create_dir_all(&data).unwrap();
        scratch.write_daemon_json(config);
        let core = Arc::new(core);
        let mut options = DaemonOptions::new(paths.clone());
        options.built_in_plugin = false;
        options.terminals = Some(core.clone());
        options.machines = Some(Arc::new(Catalog(Mutex::new(catalog))));
        options.push_clock = Some(push_clock.reader());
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
        (daemon, core)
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
        Hub::after(hub_core, remote_core, watch, |_| {})
    }

    /// `before` acts on box before the hub first looks at it.
    fn after(hub_core: Core, remote_core: Core, watch: Value, before: impl FnOnce(&Machine)) -> Hub {
        let relay = Relay::start();
        let remote = Machine::start(Scratch::new(), remote_core, NO_MACHINES, watch.clone());
        before(&remote);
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

    /// The badge that a phone gets now, less the row that this raises to see it.
    fn badge(&self) -> u64 {
        let sent = self.relay.sends().len();
        self.hub.call("notification.raise", json!({"title": format!("Look {sent}"), "level": "needs"}));
        self.settle();
        let sends = self.relay.sends();
        assert_eq!(sends.len(), sent + 1, "{sends:?}");
        let raised = self.needs().iter().filter(|row| row["title"].as_str().unwrap().starts_with("Look ")).count() as u64;
        sends[sent]["badge"].as_u64().unwrap() - raised
    }

    fn settle(&self) {
        self.hub.daemon.tick_push();
        wait_until("the push sender to settle", || self.hub.daemon.push_settled());
    }

    /// The one row and the one note, once the sender has nothing left to do.
    fn one(&self) -> (Value, Value) {
        wait_until("a needs row on the hub", || !self.needs().is_empty());
        self.settle();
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
    assert_eq!((row["body"].as_str(), note["body"].as_str()), (Some("Allow Write: a.txt"), Some("Allow Write: a.txt")), "the bell and the phone say what it wants to do");
    assert_eq!(h.relay.sends()[0]["badge"], 1);
    let machine = if at == "box" { "box" } else { "local" };
    assert_eq!((row["machine"].as_str(), note["machine"].as_str(), note["title"].as_str()), (Some(machine), Some(machine), Some("Fix login")), "{row} {note}");
    assert_eq!((note["agent"].as_str(), note["terminal"].as_str()), (Some("claude"), None), "{note}");

    // A later row on the hub shows that everything before it arrived.
    h.hub.call("conversation.answer", json!({"session": session, "request": "r1", "allow": true}));
    wait_until("the finished row", || h.rows().len() > 1);
    h.one();
    assert_eq!(h.badge(), 0, "an answered agent does not wait");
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

/// The pull request of the checkout at `path`, whose checks the closure sets.
fn pull_request<'a>(machine: &'a Machine, path: &Path) -> impl Fn(&str) + 'a {
    test_support::git(path, &["init", "-q", "-b", "main"]);
    test_support::git(path, &["remote", "add", "origin", "git@github.com:o/r.git"]);
    let data = machine.scratch.path("data");
    machine.scratch.write_executable("data/fake-gh", FAKE_GH);
    move |checks: &str| {
        let node = json!({"number": 7, "url": "https://github.com/o/r/pull/7", "state": "OPEN", "isDraft": false, "title": "Fix it", "additions": 1, "deletions": 0,
            "mergeable": "MERGEABLE", "headRefOid": "a1", "reviews": {"totalCount": 0}, "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": checks}}}]}});
        std::fs::write(data.join("pr-node.tmp"), node.to_string()).unwrap();
        std::fs::rename(data.join("pr-node.tmp"), data.join("pr-node.json")).unwrap();
    }
}

fn has_reacted(machine: &Machine) -> bool {
    machine.call("notification.list", json!({}))["notifications"].as_array().unwrap().iter().any(|row| row["source"] == "ship")
}

fn pull_request_reacts(at: &str, while_down: bool) {
    let h = Hub::new(Core::default(), Core::default(), json!({"ship": {"watch": {"checks": "notify"}}}));
    let path = h.path();
    let machine = if at == "box" { &h.remote } else { &h.hub };
    let data = machine.scratch.path("data");
    let put = pull_request(machine, &path);
    put("SUCCESS");
    let session = h.session(at, &path);
    wait_until("the pull request", || h.hub.call("session.show", json!({"session": session}))["pr"]["checks"] == "passing");
    if at == "box" {
        let cable = Cable::new(&h, json!({"ship": {"watch": {"checks": "notify"}}}));
        if while_down {
            cable.cut();
            put("FAILURE");
            wait_until("box to record the reaction", || has_reacted(&h.remote));
            assert!(h.needs().is_empty(), "the hub cannot know yet");
            cable.restore();
        } else {
            put("FAILURE");
        }
        h.one();
        // The row is still unread on box, and the hub has it.
        cable.cut();
        cable.restore();
    } else {
        put("FAILURE");
    }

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
    pull_request_reacts("local", false);
}

#[test]
fn a_pull_request_reaction_of_a_linked_machine_sends_one_note() {
    pull_request_reacts("box", false);
}

#[test]
fn a_pull_request_reaction_of_a_linked_machine_while_the_link_is_down_sends_one_note_when_it_is_back() {
    pull_request_reacts("box", true);
}

/// Asks the person a question through the question tool on the first message.
const ASKING_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_1","name":"AskUserQuestion","input":{"questions":[{"question":"Which store?","header":"Store","multiSelect":false,"options":[{"label":"A","description":"a"},{"label":"B","description":"b"}]}]}}]}}'
      printf '%s\n' '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which store?","header":"Store","multiSelect":false,"options":[{"label":"A","description":"a"},{"label":"B","description":"b"}]}]},"tool_use_id":"toolu_1"}}' ;;
  esac
done
"#;

fn shows_the_question_of_a_conversation(at: &str) {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session(at, &h.path());
    let machine = if at == "box" { &h.remote } else { &h.hub };
    machine.scratch.write_executable("claude", ASKING_CLAUDE);
    h.hub.call("conversation.switch", json!({"session": session, "view": "conversation"}));
    h.hub.call("conversation.send", json!({"session": session, "text": "ask me"}));

    let (_, note) = h.one();
    assert_eq!(note["body"], "Which store?", "{note}");
}

#[test]
fn a_phone_that_shows_questions_gets_the_one_of_a_conversation_of_this_machine() {
    shows_the_question_of_a_conversation("local");
}

#[test]
fn a_phone_that_shows_questions_gets_the_one_of_a_conversation_of_a_linked_machine() {
    shows_the_question_of_a_conversation("box");
}

/// The link of a hub to `box` through a script that a test can hold shut, as a network that drops and comes back.
struct Cable<'a> {
    h: &'a Hub,
}

impl Cable<'_> {
    fn new<'a>(h: &'a Hub, watch: Value) -> Cable<'a> {
        h.hub.scratch.write_executable("link", "#!/bin/sh\nd=$(dirname \"$0\")\nwhile [ -e \"$d/link-down\" ]; do sleep 0.05; done\necho $$ >> \"$d/link-pids\"\nexec \"$@\"\n");
        let mut argv = vec![h.hub.scratch.path("link").display().to_string()];
        argv.extend(h.remote.scratch.stdio_argv());
        let mut config = watch;
        config["push"] = json!({"relay": h.relay.url});
        config["machines"] = json!({"box": {"argv": argv}});
        config["link"] = json!({"list_ms": 15_000, "backoff_ms": [200]});
        h.hub.scratch.write_daemon_json(&config);
        let cable = Cable { h };
        wait_until("the link through the script", || cable.pids().len() >= 2 && cable.up());
        cable
    }

    fn pids(&self) -> Vec<String> {
        std::fs::read_to_string(self.h.hub.scratch.path("link-pids")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn up(&self) -> bool {
        self.h.hub.call("machine.list", json!({}))["machines"].as_array().unwrap().iter().any(|m| m["name"] == "box" && m["link"] == "connected")
    }

    fn cut(&self) {
        self.h.hub.scratch.write_file("link-down", "");
        for pid in self.pids() {
            let _ = std::process::Command::new("kill").arg(pid).status();
        }
        wait_until("the link to drop", || !self.up());
    }

    fn restore(&self) {
        std::fs::remove_file(self.h.hub.scratch.path("link-down")).unwrap();
        wait_until("the link to come back", || self.up());
    }
}

#[test]
fn an_agent_of_a_linked_machine_that_blocks_while_the_link_is_down_sends_one_note_when_it_is_back() {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session("box", &h.path());
    h.hub.call("conversation.switch", json!({"session": session, "view": "conversation"}));
    wait_until("the hub to hear that box's agent is in the conversation view", || h.hub.call("session.show", json!({"session": session})).to_string().contains("\"view\":\"conversation\""));
    let cable = Cable::new(&h, json!({}));

    cable.cut();
    h.remote.call("conversation.send", json!({"session": session.trim_start_matches("box/"), "text": "make a file"}));
    wait_until("box to record that its agent is blocked", || h.remote.call("notification.list", json!({}))["notifications"].as_array().unwrap().iter().any(|row| row["level"] == "needs"));
    assert!(h.needs().is_empty(), "the hub cannot know yet");
    cable.restore();
    h.one();

    // It still waits, which a second reconnect must not tell again. The answer's row shows that the hub is past the snapshot.
    cable.cut();
    cable.restore();
    h.hub.call("conversation.answer", json!({"session": session, "request": "r1", "allow": true}));
    wait_until("the finished row", || h.rows().len() > 1);
    h.one();
}

#[test]
fn an_agent_that_was_blocked_before_the_hub_first_looked_is_not_news() {
    let folder = common::folder("ktrl-push-");
    let mut session = String::new();
    let h = Hub::after(Core::default(), Core::default(), json!({}), |remote| {
        remote.scratch.write_executable("claude", STUB_CLAUDE);
        let made = remote.call("session.create", json!({"name": "Fix login", "path": common::canonical(folder.path()), "agent": remote.scratch.path("claude"), "wait": true}));
        session = made["id"].as_str().unwrap().trim_start_matches("local/").to_owned();
        remote.call("conversation.switch", json!({"session": session, "view": "conversation"}));
        remote.call("conversation.send", json!({"session": session, "text": "make a file"}));
        wait_until("box to record that its agent is blocked", || remote.call("notification.list", json!({}))["notifications"].as_array().unwrap().iter().any(|row| row["level"] == "needs"));
    });

    h.hub.call("conversation.answer", json!({"session": format!("box/{session}"), "request": "r1", "allow": true}));
    wait_until("the finished row", || !h.rows().is_empty());
    assert!(h.needs().is_empty(), "{:?}", h.needs());
}

/// Asks for a new permission on each message.
const REPEATING_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
n=0
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      n=$((n+1))
      printf '{"type":"assistant","message":{"id":"m%s","content":[{"type":"tool_use","id":"toolu_%s","name":"Write","input":{"file_path":"f%s.txt"}}]}}\n' $n $n $n
      printf '{"type":"control_request","request_id":"r%s","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"f%s.txt"},"tool_use_id":"toolu_%s"}}\n' $n $n $n ;;
    *'"behavior":"allow"'*)
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

fn asks_a_second_question(link_down: bool) {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session("box", &h.path());
    h.remote.scratch.write_executable("claude", REPEATING_CLAUDE);
    let bare = session.trim_start_matches("box/");
    h.hub.call("conversation.switch", json!({"session": session, "view": "conversation"}));
    let cable = Cable::new(&h, json!({}));
    h.hub.call("conversation.send", json!({"session": session, "text": "one"}));
    h.one();

    if link_down {
        cable.cut();
    }
    let on_box = || h.remote.call("notification.list", json!({}))["notifications"].as_array().unwrap().clone();
    h.remote.call("conversation.answer", json!({"session": bare, "request": "r1", "allow": true}));
    wait_until("box to finish the first turn", || on_box().iter().any(|row| row["event"] == "finished"));
    h.remote.call("conversation.send", json!({"session": bare, "text": "two"}));
    wait_until("box to record the second question", || on_box().iter().filter(|row| row["level"] == "needs").count() == 2);
    if link_down {
        cable.restore();
    }
    wait_until("the hub to raise a row for the second question, which waits now", || h.needs().len() == 2);
    h.settle();
    let notes = h.relay.notes();
    assert_eq!(notes.iter().map(|note| note["body"].as_str().unwrap()).collect::<Vec<_>>(), ["Allow Write: f1.txt", "Allow Write: f2.txt"]);
}

#[test]
fn a_second_question_of_an_agent_of_a_linked_machine_sends_its_own_note() {
    asks_a_second_question(false);
}

#[test]
fn a_second_question_asked_while_the_link_is_down_sends_its_note_when_it_is_back() {
    asks_a_second_question(true);
}

#[test]
fn a_reaction_from_before_the_hub_first_looked_is_not_news() {
    let folder = common::folder("ktrl-push-");
    let path = common::canonical(folder.path());
    let h = Hub::after(Core::default(), Core::default(), json!({"ship": {"watch": {"checks": "notify"}}}), |remote| {
        let put = pull_request(remote, &path);
        put("SUCCESS");
        remote.scratch.write_executable("claude", STUB_CLAUDE);
        let made = remote.call("session.create", json!({"name": "Fix login", "path": path, "agent": remote.scratch.path("claude"), "wait": true}));
        wait_until("the pull request", || remote.call("session.show", json!({"session": made["id"]}))["pr"]["checks"] == "passing");
        put("FAILURE");
        wait_until("box to record the reaction", || has_reacted(remote));
    });
    // A connected link has its snapshot applied.
    assert!(h.needs().is_empty(), "{:?}", h.needs());
}

/// A hub that knows of one blocked conversation agent on `box`, and its session there.
fn waits_on_box() -> (Hub, String) {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session("box", &h.path());
    h.hub.call("conversation.switch", json!({"session": session, "view": "conversation"}));
    h.hub.call("conversation.send", json!({"session": session, "text": "make a file"}));
    wait_until("a needs row on the hub", || h.needs().len() == 1);
    (h, session)
}

#[test]
fn the_agents_of_a_removed_machine_leave_the_badge() {
    let (h, _) = waits_on_box();
    h.one();
    assert_eq!(h.badge(), 1);
    h.hub.call("machine.remove", json!({"machine": "box"}));
    assert_eq!(h.badge(), 0);
}

#[test]
fn an_agent_of_a_machine_that_did_not_connect_since_the_hub_started_stays_in_the_badge() {
    let (mut h, _) = waits_on_box();
    h.one();
    let offline = json!({"push": {"relay": h.relay.url}, "machines": {"box": {"argv": ["/usr/bin/false"]}}});
    h.hub.restart(NO_CORE, &offline);
    assert_eq!(h.badge(), 1, "an unread machine list says nothing about box");
    h.hub.restart(BOX, &offline);
    wait_until("the hub to list box", || h.hub.call("machine.list", json!({}))["machines"].as_array().unwrap().iter().any(|m| m["name"] == "box"));
    assert_eq!(h.badge(), 1, "nobody knows that it was answered");
}

#[test]
fn an_agent_deleted_while_its_note_waits_for_the_desktop_sends_nothing() {
    let h = Hub::new(Core::default(), Core::default(), json!({}));
    let session = h.session("box", &h.path());
    h.hub.call("conversation.switch", json!({"session": session, "view": "conversation"}));
    h.hub.call("input.active", json!({"app": "app-a", "sessions": []}));
    h.hub.call("conversation.send", json!({"session": session, "text": "make a file"}));
    wait_until("a needs row on the hub", || h.needs().len() == 1);
    h.hub.call("session.delete", json!({"session": session, "force": true}));
    wait_until("the hub to drop the session", || !h.hub.call("session.list", json!({})).to_string().contains(&session));
    h.hub.push_clock.advance(121_000);
    h.settle();
    assert_eq!(h.relay.sends().len(), 0);
}

#[test]
fn a_terminal_agent_that_core_stops_listing_with_its_machine_offline_stays_in_the_badge() {
    let core = Core::default();
    core.agent("box/t7", "s-push0001");
    let h = Hub::new(core, Core::default(), json!({}));
    let cable = Cable::new(&h, json!({}));
    h.hub.core.status("box/t7", "blocked");
    h.one();
    cable.cut();
    h.hub.core.leave("box/t7");
    // Its status goes to the badge on another thread, so a later one of core shows that this one arrived.
    h.hub.core.appear("t9", "s-push0002");
    h.hub.core.status("t9", "blocked");
    wait_until("the later row", || h.needs().len() == 2);
    h.settle();
    assert_eq!(h.badge(), 2);
    cable.restore();
    assert_eq!(h.badge(), 1, "core lists every terminal of box again, without this one");
}
