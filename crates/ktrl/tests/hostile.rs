//! A hub against a hostile machine (remote-machines design, test plan: the hostile-machine harness).
//! `common::Hostile` is a relay in front of a real remote daemon that misbehaves on command.
//! Every case asserts the link state and that a read and a write report within their deadlines.
//! The deadlines come from `daemon.json`, so no case waits on a sleep.

mod common;

use std::process::Output;
use std::time::{Duration, Instant};

use common::{Hostile, Machines, REMOTE};
use ktrlr_tasks::Status;
use serde_json::{Value, json};
use test_support::wait_for;

const TASK: &str = "box/t-same0001";
/// Deadlines short enough to wait out and long enough for a loaded machine to answer a call.
const READ_MS: u64 = 700;
const CHANGE_MS: u64 = 700;
/// What a case may take beyond its deadline: starting `ktrl` and the hub's own work.
const SLACK: Duration = Duration::from_secs(3);

fn link() -> Value {
    json!({"connect_ms": 10000, "read_ms": READ_MS, "write_ms": READ_MS, "list_ms": READ_MS, "change_ms": CHANGE_MS, "silence_ms": 60000, "backoff_ms": [600000]})
}

struct Fixture {
    machines: Machines,
    hostile: Hostile,
}

impl Fixture {
    /// The remote holds the task `t-same0001`. The hub reaches it through the relay, which has not linked yet.
    fn unlinked() -> Fixture {
        let machines = Machines::new();
        machines.remote.seed_tasks("Seeded", Status::Open);
        let hostile = Hostile::new(&machines.local, &machines.remote.stdio_argv());
        Fixture { machines, hostile }
    }

    fn link(&self) {
        self.machines.local.link_to(REMOTE, &self.hostile.argv, link());
    }

    fn linked() -> Fixture {
        let f = Fixture::unlinked();
        f.link();
        f.machines.local.wait_for_link(REMOTE, "connected");
        f
    }

    fn comments_on_remote(&self) -> usize {
        self.machines.remote.json(&["task", "show", "t-same0001"])["comments"].as_array().unwrap().len()
    }

    /// Lets the relay behave and asks the hub to link again.
    fn recover(&self) {
        self.hostile.behave();
        let back = self.machines.local.json(&["machine", "connect", REMOTE]);
        assert_eq!(back["machine"]["link"], "connected", "{back}");
    }
}

fn error_of(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stderr);
    serde_json::from_str(text.trim().lines().last().unwrap_or("")).unwrap_or_else(|_| panic!("stderr is not an error: {text}"))
}

/// Runs `args` on the hub and returns its error, which must be `unavailable` (exit 5), with how long it took.
fn unavailable(f: &Fixture, args: &[&str]) -> (Value, Duration) {
    let started = Instant::now();
    let output = f.machines.local.run(args);
    let took = started.elapsed();
    assert_eq!(output.status.code(), Some(5), "{args:?} must be unavailable: {}", String::from_utf8_lossy(&output.stderr));
    (error_of(&output), took)
}

fn message(error: &Value) -> &str {
    error["message"].as_str().unwrap()
}

// ---- noisy login ---------------------------------------------------------------

#[test]
fn a_banner_before_the_relayed_lines_connects_with_a_warning_and_calls_work() {
    let f = Fixture::unlinked();
    f.hostile.set(json!({"banner": "Welcome to box, last login yesterday\nthis is not json\n"}));
    f.link();
    f.machines.local.wait_for_link(REMOTE, "connected");

    let listed = f.machines.local.json(&["machine", "list"]);
    let linked = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert!(linked["warning"].as_str().is_some_and(|w| w.contains("login shell printed") && w.contains("Welcome to box")), "{linked}");
    assert_eq!(f.machines.local.json(&["task", "show", TASK])["task"]["id"], TASK);
    assert_eq!(f.machines.local.json(&["task", "comment", TASK, "after the banner"])["message"], "after the banner");
}

// ---- slow ----------------------------------------------------------------------

#[test]
fn a_slow_machine_answers_within_the_deadline_or_the_call_says_what_it_does_not_know() {
    let f = Fixture::linked();
    f.hostile.set(json!({"delay_ms": 100}));
    assert_eq!(f.machines.local.json(&["task", "show", TASK])["task"]["id"], TASK, "a delay inside the deadline is no failure");
    assert_eq!(f.machines.local.json(&["task", "comment", TASK, "slow but fine"])["message"], "slow but fine");

    f.hostile.set(json!({"delay_ms": 2500}));
    let (read, took) = unavailable(&f, &["task", "show", TASK]);
    assert!(took < Duration::from_millis(READ_MS) + SLACK, "{took:?}");
    assert!(message(&read).contains("did not answer in 0.7 s") && !message(&read).contains("may have applied"), "{read}");

    let (write, took) = unavailable(&f, &["task", "comment", TASK, "slow and late", "--op-id", "slow-1"]);
    assert!(took < Duration::from_millis(CHANGE_MS) + SLACK, "{took:?}");
    assert!(message(&write).contains("the change may have applied. Retrying with the same op_id is safe"), "{write}");
    assert_eq!(write["detail"]["op_id"], "slow-1", "{write}");
    assert_eq!(f.machines.local.link_state(REMOTE), "connected", "a slow call is the call's error, not the link's");

    // The write did reach the remote. Repeating it with its key adds nothing.
    f.hostile.behave();
    wait_for("the late write to land", || f.comments_on_remote() == 2);
    f.machines.local.json(&["task", "comment", TASK, "slow and late", "--op-id", "slow-1"]);
    assert_eq!(f.comments_on_remote(), 2);
}

// ---- frozen --------------------------------------------------------------------

#[test]
fn a_frozen_machine_times_out_reads_and_writes_and_the_write_may_have_applied() {
    let f = Fixture::linked();
    f.hostile.set(json!({"freeze_on": "task.show"}));

    let (read, took) = unavailable(&f, &["task", "show", TASK]);
    assert!(took < Duration::from_millis(READ_MS) + SLACK, "{took:?}");
    assert!(message(&read).contains("did not answer in 0.7 s") && !message(&read).contains("may have applied"), "{read}");

    let (write, took) = unavailable(&f, &["task", "comment", TASK, "into the void"]);
    assert!(took < Duration::from_millis(CHANGE_MS) + SLACK, "{took:?}");
    assert!(message(&write).contains("the change may have applied"), "{write}");
    assert!(write["detail"]["op_id"].as_str().is_some_and(|id| id.len() == 36), "the hub made a key and names it: {write}");
    assert_eq!(f.machines.local.link_state(REMOTE), "connected", "the events stream still beats");

    assert_eq!(f.comments_on_remote(), 0, "a frozen relay forwarded nothing");
}

// ---- closed mid-reply ----------------------------------------------------------

// On Windows the relayed ktrl is a grandchild (run-env spawns it) that keeps the relay's stdout open after the relay
// closes; ending the whole tree is t-f46si8hg.
#[cfg(unix)]
#[test]
fn a_link_that_closes_mid_reply_drops_the_machine_and_the_write_may_have_applied() {
    let f = Fixture::linked();
    f.hostile.set(json!({"close_on": "task.comment"}));

    let (write, took) = unavailable(&f, &["task", "comment", TASK, "cut off", "--op-id", "cut-1"]);
    assert!(took < Duration::from_millis(CHANGE_MS) + SLACK, "{took:?}");
    assert!(message(&write).contains("the change may have applied. Retrying with the same op_id is safe"), "{write}");
    assert_eq!(write["detail"]["op_id"], "cut-1");
    f.machines.local.wait_for_link(REMOTE, "offline");

    let (again, took) = unavailable(&f, &["task", "comment", TASK, "while down"]);
    assert!(took < Duration::from_secs(2) && message(&again).contains("box is offline; nothing changed"), "{again}");
    let (read, _) = unavailable(&f, &["task", "show", TASK]);
    assert!(!message(&read).contains("nothing changed"), "{read}");

    f.recover();
    assert_eq!(f.comments_on_remote(), 1, "the cut write had applied");
    let first = f.machines.local.json(&["task", "comment", TASK, "cut off", "--op-id", "cut-1"]);
    assert_eq!(first["message"], "cut off");
    assert_eq!(f.comments_on_remote(), 1, "the retry with the key adds nothing");
}

// ---- another generation --------------------------------------------------------

#[test]
fn a_machine_that_answers_hello_with_another_generation_is_incompatible_and_calls_change_nothing() {
    let f = Fixture::unlinked();
    f.hostile.set(json!({"generation": 9}));
    f.link();
    f.machines.local.wait_for_link(REMOTE, "incompatible");

    let (write, took) = unavailable(&f, &["task", "comment", TASK, "never"]);
    assert!(took < Duration::from_secs(2) && message(&write).contains("box is incompatible; nothing changed"), "{write}");
    let (read, took) = unavailable(&f, &["task", "show", TASK]);
    assert!(took < Duration::from_secs(2) && message(&read).contains("box is incompatible"), "{read}");

    f.recover();
    assert_eq!(f.comments_on_remote(), 0);
    assert_eq!(f.machines.local.json(&["task", "comment", TASK, "now"])["message"], "now");
}

// ---- unreachable ---------------------------------------------------------------

#[test]
fn a_machine_that_exits_at_once_is_offline_and_a_list_answers_within_its_deadline() {
    let f = Fixture::unlinked();
    f.hostile.set(json!({"exit": true}));
    f.link();
    f.machines.local.wait_for_link(REMOTE, "offline");

    let (write, took) = unavailable(&f, &["task", "comment", TASK, "never"]);
    assert!(took < Duration::from_secs(2) && message(&write).contains("box is offline; nothing changed"), "{write}");
    let (read, took) = unavailable(&f, &["task", "show", TASK]);
    assert!(took < Duration::from_secs(2) && !message(&read).contains("nothing changed"), "{read}");

    let started = Instant::now();
    let listed = f.machines.local.json(&["task", "list", "--status", "all"]);
    assert!(started.elapsed() < Duration::from_millis(READ_MS) + SLACK, "{:?}", started.elapsed());
    let status = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap();
    assert_eq!(status["state"], "offline", "{status}");

    f.recover();
    assert_eq!(f.comments_on_remote(), 0);
}

// ---- the idempotent write ------------------------------------------------------

#[test]
fn a_write_whose_reply_is_lost_is_safe_to_repeat_and_leaves_one_record() {
    let f = Fixture::linked();
    f.hostile.set(json!({"drop_reply_to": "task.comment"}));

    let (lost, took) = unavailable(&f, &["task", "comment", TASK, "only once"]);
    assert!(took < Duration::from_millis(CHANGE_MS) + SLACK, "{took:?}");
    assert!(message(&lost).contains("box did not answer in 0.7 s; the change may have applied. Retrying with the same op_id is safe"), "{lost}");
    let op_id = lost["detail"]["op_id"].as_str().expect("the error names the key").to_owned();
    assert_eq!(f.comments_on_remote(), 1, "the write applied and only its reply was lost");

    let retried = f.machines.local.json(&["task", "comment", TASK, "only once", "--op-id", &op_id]);
    assert_eq!(f.comments_on_remote(), 1, "the retry did not write again");
    let kept = f.machines.remote.json(&["task", "show", "t-same0001"])["comments"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(retried["id"], format!("box/{}", kept.strip_prefix("local/").unwrap_or(&kept)), "the retry returns the first result: {retried}");

    let other = f.machines.local.run(&["task", "comment", TASK, "a different comment", "--op-id", &op_id]);
    assert_eq!(other.status.code(), Some(4), "a key names one call: {}", String::from_utf8_lossy(&other.stderr));
    assert_eq!(f.comments_on_remote(), 1);
}

#[test]
fn a_key_makes_a_local_write_idempotent_too() {
    let machines = Machines::new();
    let local = &machines.local;
    let first = local.json(&["task", "create", "Once", "--type", "epic", "--op-id", "local-1"]);
    let again = local.json(&["task", "create", "Once", "--type", "epic", "--op-id", "local-1"]);
    assert_eq!(first["id"], again["id"]);
    let tasks = local.json(&["task", "list", "--status", "all"]);
    assert_eq!(tasks["tasks"].as_array().unwrap().len(), 1, "{tasks}");

    let bad = local.run(&["task", "create", "Twice", "--type", "epic", "--op-id", ""]);
    assert_eq!(bad.status.code(), Some(2), "{}", String::from_utf8_lossy(&bad.stderr));
}

// ---- identity ------------------------------------------------------------------

#[test]
fn after_an_identity_change_no_call_reaches_the_machine_until_connect_accepts_it() {
    let f = Fixture::linked();
    f.hostile.behave();
    assert_eq!(f.machines.remote.json(&["daemon", "stop"])["stopped"], true);
    f.machines.local.wait_for_link(REMOTE, "offline");
    // The remote's home is replaced: the same name now reaches a daemon with another id.
    std::fs::write(f.machines.remote.path("data/machine_id"), "m-replaced\n").unwrap();

    let changed = f.machines.local.json(&["machine", "connect", REMOTE]);
    assert_eq!(changed["machine"]["link"], "identity_changed", "{changed}");
    let (write, took) = unavailable(&f, &["task", "comment", TASK, "to the wrong machine"]);
    assert!(took < Duration::from_secs(2) && message(&write).contains("nothing changed"), "{write}");
    assert_eq!(f.comments_on_remote(), 0, "nothing reached the replaced machine");

    let accepted = f.machines.local.json(&["machine", "connect", REMOTE, "--accept"]);
    assert_eq!(accepted["machine"]["link"], "connected", "{accepted}");
    assert_eq!(f.machines.local.json(&["task", "comment", TASK, "now"])["message"], "now");
}

/// Nothing says that an idle connection died until a call on it gets no answer. The next end must not go the same way.
#[test]
fn a_stop_that_got_no_answer_on_the_connection_for_ends_is_repeated_on_another_one() {
    let f = Fixture::unlinked();
    f.machines.remote.seed_session("s-same0001", "Same", &f.machines.remote.path("").display().to_string(), sessions::State::Active);
    f.link();
    f.machines.local.wait_for_link(REMOTE, "connected");
    let log = || std::fs::read_to_string(f.machines.local.path("data/daemon.log")).unwrap_or_default();
    wait_for("the connection for ends", || log().contains("the connection for ends is open"));

    f.hostile.set(json!({"freeze_on": "session.stop"}));
    let stop = ["session", "stop", "box/s-same0001", "--op-id", "stop-1"];
    let (unanswered, _) = unavailable(&f, &stop);
    assert!(message(&unanswered).contains("may have applied"), "{unanswered}");
    f.hostile.behave();
    assert_eq!(f.machines.local.json(&stop)["state"], "stopped", "the frozen connection is out of use");
    assert_eq!(f.machines.local.link_state(REMOTE), "connected");
}
