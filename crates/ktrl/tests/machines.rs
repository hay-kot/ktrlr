//! The hub's links to other machines and the `machine.*` ops. The local daemon
//! reads its machine list from a fake `hc` (`common::FAKE`) and reaches the
//! machine `box` through `machines.box.argv` in `daemon.json`: a second daemon
//! behind `ktrl daemon stdio` (the relay ssh runs), or `Scratch::fake_daemon`,
//! which plays a misbehaving one.

mod common;

use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use common::{Machines, REMOTE, Scratch};
use serde_json::{Value, json};
use test_support::wait_for;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn box_listed(local: &Scratch) {
    local.write_file(
        "machines.json",
        &json!({"machines": [{"name": REMOTE, "target": "box.example", "host": "box.example", "state": "connected", "version": "0.1.23", "session": "ktrlr"}]}).to_string(),
    );
}

fn config(argv: &[String], link: Value) -> Value {
    common::link_config(REMOTE, argv, link)
}

fn machine(local: &Scratch, name: &str) -> Value {
    local.json(&["machine", "list"])["machines"].as_array().unwrap().iter().find(|m| m["name"] == name).cloned().unwrap_or(Value::Null)
}

#[test]
fn a_machine_in_cores_list_links_and_machine_list_shows_it_connected() {
    let machines = Machines::new();
    box_listed(&machines.local);
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));

    let listed = machines.local.json(&["machine", "list"]);
    assert_eq!(listed["machines"][0]["name"], "local");
    assert_eq!(listed["machines"][0]["link"], "connected");
    let own_id = listed["machines"][0]["machine_id"].as_str().unwrap().to_owned();
    assert_eq!(own_id, machines.local.json(&["daemon", "status"])["machine_id"].as_str().unwrap());

    let linked = machines.local.wait_for_link(REMOTE, "connected");
    let remote_id = machines.remote.json(&["daemon", "status"])["machine_id"].as_str().unwrap().to_owned();
    assert_eq!(linked["machine_id"], remote_id.as_str());
    assert_ne!(remote_id, own_id, "two daemons must not share a machine id");
    assert_eq!((linked["version"].as_str(), linked["core_version"].as_str(), linked["target"].as_str()), (Some(VERSION), Some("0.1.23"), Some("box.example")));
    assert!(linked["last_seen"].is_string() && linked["error"].is_null(), "{linked}");
}

/// The hub reads each remote's surface hash from its hello, fetches the surface once per hash into its data home, and
/// says how the remote's version compares with its own (t-duqvynoj).
#[test]
fn a_linked_machine_lists_its_surface_and_how_its_version_compares() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let older = [("KTRLR_TEST_VERSION", "0.0.1"), ("KTRLR_TEST_SURFACE_DROP", "session.open.resume, machine.surface")];
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv_with(&older), json!({})));

    let linked = machines.local.wait_for_link(REMOTE, "connected");
    assert_eq!((linked["version"].as_str(), linked["skew"].as_str()), (Some("0.0.1"), Some("older")), "{linked}");
    assert_eq!(linked["outdated"], true, "an older ktrl needs this one's: {linked}");
    let local = machine(&machines.local, "local");
    assert_eq!(local["skew"], "same");
    let hash = linked["surface"].as_str().expect("a linked machine has a surface");
    assert_ne!(Some(hash), local["surface"].as_str(), "the dropped field changes the hash");

    let cached = machines.local.path("data/machine-surfaces").join(format!("{hash}.json"));
    let surface: Value = serde_json::from_slice(&std::fs::read(&cached).expect("the hub caches the surface by hash")).unwrap();
    let open = surface["ops"]["session.open"].as_array().unwrap();
    assert!(open.contains(&json!("session")) && !open.contains(&json!("resume")), "{open:?}");

    // The hub answers from its cache, so a machine whose ktrl has no machine.surface still has one.
    let read = machines.local.json(&["machine", "surface", REMOTE]);
    assert_eq!(read["hash"], hash, "{read}");
    let open = read["ops"]["session.open"].as_array().unwrap();
    assert!(open.contains(&json!("session")) && !open.contains(&json!("resume")), "{open:?}");
    assert!(read["ops"].get("machine.surface").is_none(), "what the machine serves, not what the hub does");
}

/// A newer ktrl on a machine is not outdated: updating it from here would install an older one (t-roqixcfe).
#[test]
fn a_machine_with_a_newer_ktrl_is_not_outdated() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let newer = [("KTRLR_TEST_VERSION", "999.0.0")];
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv_with(&newer), json!({})));
    let linked = machines.local.wait_for_link(REMOTE, "connected");
    assert_eq!((linked["skew"].as_str(), &linked["outdated"]), (Some("newer"), &json!(false)), "{linked}");
}

/// The hub checks a call against the machine's surface before it sends it: an op or an input field the machine's ktrl
/// lacks is `unsupported`, with nothing sent, where the older daemon would have refused the op or run the call without
/// the field (t-zvzkndlp). A merged list shows such a machine without rows, with the reason.
#[test]
fn a_call_that_an_older_machines_surface_lacks_is_unsupported_and_nothing_is_sent() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let older = [("KTRLR_TEST_VERSION", "0.0.1"), ("KTRLR_TEST_SURFACE_DROP", "task.create.tags, memory.*")];
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv_with(&older), json!({})));
    machines.local.wait_for_link(REMOTE, "connected");

    let tagged = machines.local.run(&["task", "create", "Tagged on box", "--type", "epic", "--machine", REMOTE, "--tag", "urgent"]);
    let said = String::from_utf8_lossy(&tagged.stderr);
    assert_ne!(tagged.status.code(), Some(0), "{said}");
    for part in ["unsupported", "box runs ktrl 0.0.1, whose task.create has no tags", "ktrl machine update box"] {
        assert!(said.contains(part), "the error says {part:?}: {said}");
    }
    let plain = machines.local.json(&["task", "create", "Plain on box", "--type", "epic", "--machine", REMOTE]);
    assert_eq!(plain["machine"], REMOTE, "{plain}");
    let titles: Vec<String> = machines.remote.json(&["task", "list"])["tasks"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap().to_owned()).collect();
    assert_eq!(titles, ["Plain on box"], "the refused call reached nothing");

    let merged = machines.local.json(&["memory", "list"]);
    let there = merged["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).cloned().unwrap();
    assert!(there["error"].as_str().is_some_and(|e| e.contains("has no memory.list")), "{merged}");
}

/// A machine whose ktrl predates `agent` reads an agent's name from `terminal`, so the hub sends it there. An op with no such field refuses the
/// call: sent without the name it would act on another agent.
#[test]
fn an_agent_is_named_to_an_older_machine_by_terminal_and_refused_where_it_has_no_word_for_it() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let older = [("KTRLR_TEST_VERSION", "0.0.1"), ("KTRLR_TEST_SURFACE_DROP", "session.send.agent, session.switch.agent")];
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv_with(&older), json!({})));
    machines.local.wait_for_link(REMOTE, "connected");

    let sent = machines.local.run(&["session", "send", "box/s-none0001", "hi", "--agent", "pi"]);
    let said = String::from_utf8_lossy(&sent.stderr);
    assert!(said.contains("not_found") && !said.contains("unsupported"), "the machine itself answers: {said}");
    let switched = machines.local.run(&["session", "switch", "box/s-none0001", "--to", "codex", "--agent", "pi"]);
    let said = String::from_utf8_lossy(&switched.stderr);
    assert!(said.contains("whose session.switch has no agent"), "{said}");
}

/// A machine added with `hc machine add --via '<command>'`: core lists the command as its target.
/// The hub reaches it the way core does, by running that command with `<remote ktrl> daemon stdio` as its last argument.
#[test]
fn a_via_machine_links_through_cores_command_with_the_remote_ktrl_line_last() {
    let machines = Machines::new();
    machines.local.write_file("via.json", &json!(machines.remote.stdio_argv()).to_string());
    let command = format!("{} --app box", machines.local.install_tool("fake-via").display());
    machines.local.write_file(
        "machines.json",
        &json!({"machines": [{"name": REMOTE, "target": command, "via": true, "host": "box", "state": "connected", "version": "0.1.23", "session": "ktrlr"}]}).to_string(),
    );

    let linked = machines.local.wait_for_link(REMOTE, "connected");
    assert_eq!(linked["target"], command.as_str());
    let calls = std::fs::read_to_string(machines.local.path("via.log")).unwrap();
    let first = calls.lines().next().unwrap();
    assert_eq!(first, format!("--app|$HOME/.local/share/ktrlr/bin/ktrl-{VERSION} daemon stdio"), "the command keeps its own arguments and gets the line, $HOME unexpanded, last");
}

#[test]
fn a_remote_that_stops_goes_offline_and_machine_connect_brings_it_back() {
    let machines = Machines::new();
    box_listed(&machines.local);
    // A long backoff keeps the machine offline until machine.connect asks.
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({"backoff_ms": [600000]})));
    let before = machines.local.wait_for_link(REMOTE, "connected");

    assert_eq!(machines.remote.json(&["daemon", "stop"])["stopped"], true);
    let offline = machines.local.wait_for_link(REMOTE, "offline");
    assert!(offline["error"].as_str().unwrap().contains("ended"), "{offline}");

    let back = machines.local.json(&["machine", "connect", REMOTE]);
    assert_eq!(back["machine"]["link"], "connected", "{back}");
    assert_eq!(back["machine"]["machine_id"], before["machine_id"], "the remote keeps its id across a restart");
}

/// An app names records of other machines by this id in saved layouts, also while the machine is away.
#[test]
fn a_restarted_hub_still_knows_the_id_of_a_machine_it_cannot_reach() {
    let machines = Machines::new();
    box_listed(&machines.local);
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));
    let before = machines.local.wait_for_link(REMOTE, "connected");

    assert_eq!(machines.local.json(&["daemon", "stop"])["stopped"], true);
    machines.local.write_daemon_json(&config(&machines.local.failing_argv(), json!({"backoff_ms": [600000]})));
    let offline = machines.local.wait_for_link(REMOTE, "offline");
    assert_eq!(offline["machine_id"], before["machine_id"], "{offline}");
}

#[test]
fn a_remote_that_goes_quiet_is_offline_after_the_silence_limit() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-quiet", "", 1);
    machines.local.write_daemon_json(&config(&argv, json!({"silence_ms": 600, "backoff_ms": [600000]})));

    let offline = machines.local.wait_for_link(REMOTE, "offline");
    assert!(offline["error"].as_str().unwrap().contains("no heartbeat"), "{offline}");
}

#[test]
fn editing_the_silence_limit_in_daemon_json_applies_to_a_running_link() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-live", "", 1);
    machines.local.write_daemon_json(&config(&argv, json!({"backoff_ms": [600000]})));
    machines.local.wait_for_link(REMOTE, "connected");

    machines.local.write_daemon_json(&config(&argv, json!({"silence_ms": 400, "backoff_ms": [600000]})));
    let offline = machines.local.wait_for_link(REMOTE, "offline");
    assert!(offline["error"].as_str().unwrap().contains("no heartbeat"), "{offline}");
}

#[test]
fn a_noisy_login_shell_before_hello_still_connects_with_a_warning() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-noisy", "Welcome to box, last login yesterday\n{\"not\": \"jsonrpc\"}\n", 1);
    machines.local.write_daemon_json(&config(&argv, json!({})));

    let linked = machines.local.wait_for_link(REMOTE, "connected");
    let warning = linked["warning"].as_str().unwrap();
    assert!(warning.contains("login shell printed") && warning.contains("Welcome to box"), "{linked}");
}

#[test]
fn more_than_64_kib_of_noise_before_hello_is_a_failed_link() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-loud", &"noise noise noise noise noise noise noise noise\n".repeat(5000)[..200_000], 1);
    machines.local.write_daemon_json(&config(&argv, json!({"backoff_ms": [600000]})));

    let failed = machines.local.wait_for_link(REMOTE, "offline");
    assert!(failed["error"].as_str().unwrap().contains("64 KiB"), "{failed}");
}

#[test]
fn another_protocol_generation_is_incompatible() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-old", "", 2);
    machines.local.write_daemon_json(&config(&argv, json!({})));

    let linked = machines.local.wait_for_link(REMOTE, "incompatible");
    assert!(linked["error"].as_str().unwrap().contains("generation 2"), "{linked}");
}

/// After a generation bump a daemon also speaks the generation before it (`SUPPORTED_GENERATIONS`), so a hub that has
/// not updated keeps its link and its calls (t-bg3a6fa1). `KTRLR_TEST_GENERATION=2,1` plays such a daemon.
#[test]
fn a_machine_past_a_bump_still_links_a_hub_of_the_generation_before() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let bumped = [("KTRLR_TEST_GENERATION", "2,1")];
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv_with(&bumped), json!({})));

    machines.local.wait_for_link(REMOTE, "connected");
    let tasks = machines.local.json(&["task", "list", "--machine", REMOTE]);
    assert!(tasks["tasks"].is_array(), "calls go through the bridge: {tasks}");
}

/// The other way: a hub past the bump asks in its newest generation, and the machine that refuses it links in the one
/// before.
#[test]
fn a_hub_past_a_bump_links_a_machine_of_the_generation_before() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let mut start = machines.local.command(&["machine", "list"]);
    start.env("KTRLR_TEST_GENERATION", "2,1");
    let started = common::run_with_deadline(start);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));

    machines.local.wait_for_link(REMOTE, "connected");
    let tasks = machines.local.json(&["task", "list", "--machine", REMOTE]);
    assert!(tasks["tasks"].is_array(), "{tasks}");
}

/// Without the bridge a bump is a hard break: the link is incompatible and says which generations each side speaks.
#[test]
fn a_bump_without_the_bridge_is_incompatible() {
    let machines = Machines::new();
    box_listed(&machines.local);
    // This test's `daemon stop` speaks generation 1, which that daemon refuses, so the daemon goes with a process of the test's own.
    let mut life = common::long_child();
    let pid = life.id().to_string();
    let bumped = [("KTRLR_TEST_GENERATION", "2"), ("KTRLR_DAEMON_EXIT_WITH", pid.as_str())];
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv_with(&bumped), json!({})));

    let linked = machines.local.wait_for_link(REMOTE, "incompatible");
    let error = linked["error"].as_str().unwrap_or_default();
    assert!(error.contains("generation 1 not supported") && error.contains("speaks generation 2"), "{linked}");
    life.kill().unwrap();
    life.wait().unwrap();
    wait_for("the generation 2 daemon to stop", || !machines.remote.path("s.sock").exists());
}

#[test]
fn a_changed_machine_id_is_identity_changed_until_connect_accepts_it() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-first", "", 1);
    machines.local.write_daemon_json(&config(&argv, json!({})));
    machines.local.wait_for_link(REMOTE, "connected");

    // The name now reaches another daemon, as after a rebuilt machine or a reused ssh target.
    machines.local.write_file("fake-remote.id", "m-second");
    let changed = machines.local.json(&["machine", "connect", REMOTE]);
    assert_eq!(changed["machine"]["link"], "identity_changed", "{changed}");
    let error = changed["machine"]["error"].as_str().unwrap();
    assert!(error.contains("m-second") && error.contains("m-first"), "{error}");

    let accepted = machines.local.json(&["machine", "connect", REMOTE, "--accept"]);
    assert_eq!((accepted["machine"]["link"].as_str(), accepted["machine"]["machine_id"].as_str()), (Some("connected"), Some("m-second")), "{accepted}");
    let again = machines.local.json(&["machine", "connect", REMOTE]);
    assert_eq!(again["machine"]["link"], "connected", "the accepted id is the known one now: {again}");
}

#[test]
fn editing_the_argv_in_daemon_json_reconnects_a_running_daemon() {
    let machines = Machines::new();
    box_listed(&machines.local);
    machines.local.write_daemon_json(&config(&machines.local.failing_argv(), json!({"backoff_ms": [600000]})));
    machines.local.wait_for_link(REMOTE, "offline");

    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({"backoff_ms": [600000]})));
    machines.local.wait_for_link(REMOTE, "connected");

    // A bad edit keeps the last good argv and the link.
    machines.local.write_file("config/daemon.json", "{ nope");
    wait_for("daemon.error", || machines.local.path("config/daemon.error").exists());
    assert_eq!(machine(&machines.local, REMOTE)["link"], "connected");
}

#[test]
fn state_changes_are_announced_as_machine_updated_events() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-events", "", 1);
    machines.local.write_daemon_json(&config(&argv, json!({})));
    machines.local.wait_for_link(REMOTE, "connected");

    let mut command = machines.local.command(&["events", "--topic", "machines"]);
    let mut follower = spawn::spawn(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())).unwrap();
    let (tx, lines) = mpsc::channel();
    let stdout = follower.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let reply: Value = serde_json::from_str(&lines.recv_timeout(Duration::from_secs(20)).unwrap()).unwrap();
    let snapshot = reply["snapshot"]["machines"].as_array().unwrap();
    assert_eq!((snapshot.len(), snapshot[0]["name"].as_str(), snapshot[0]["link"].as_str()), (1, Some(REMOTE), Some("connected")), "{reply}");

    machines.local.write_file("fake-remote.id", "m-other");
    machines.local.json(&["machine", "connect", REMOTE]);
    let event = loop {
        let line = lines.recv_timeout(Duration::from_secs(20)).expect("a machine.updated event");
        let line: Value = serde_json::from_str(&line).unwrap();
        if line["method"] == "event" && line["params"]["data"]["link"] == "identity_changed" {
            break line;
        }
    };
    assert_eq!((event["params"]["type"].as_str(), event["params"]["data"]["name"].as_str()), (Some("machine.updated"), Some(REMOTE)));
    let _ = follower.kill();
    let _ = follower.wait();
}

#[test]
fn machine_add_adds_to_core_then_links_and_the_run_records_the_steps() {
    let machines = Machines::new();
    // The override stands for the install: it skips it, as the guidance says.
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));
    machines.local.write_file("after-add.json", &json!({"machines": [{"name": REMOTE, "target": "box.example", "host": "box.example", "state": "connected", "session": "ktrlr"}]}).to_string());

    let added = machines.local.json(&["machine", "add", "box.example", "--name", REMOTE, "--wait"]);
    assert_eq!(added["name"], REMOTE);
    assert_eq!(added["machine"]["link"], "connected", "{added}");
    assert!(machines.local.hc_calls().contains("machine add box.example --json --session ktrlr --name box"), "{}", machines.local.hc_calls());

    let run = machines.local.json(&["run", "show", added["run_id"].as_str().unwrap()]);
    assert_eq!((run["run"]["kind"].as_str(), run["run"]["status"].as_str()), (Some("machine.add"), Some("succeeded")), "{run}");
    let steps: Vec<&str> = run["steps"].as_array().unwrap().iter().map(|s| s["title"].as_str().unwrap()).collect();
    assert_eq!(steps, ["Add to herdr-core", "Check the core session", "Install ktrl", "Open the link", "Remove older ktrl"]);
}

/// hc-r17pphiz: core knew the machine from an `hc machine add` in a terminal. Its
/// add is a conflict, and machine.add goes on to install and link anyway.
#[test]
fn machine_add_goes_on_when_core_already_knows_the_machine() {
    let machines = Machines::new();
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));
    box_listed(&machines.local);
    machines.local.write_file("fail-add.json", r#"{"error":{"kind":"conflict","message":"that core is already added"}}"#);
    let added = machines.local.json(&["machine", "add", "box.example", "--name", REMOTE, "--wait"]);
    assert_eq!(added["machine"]["link"], "connected", "{added}");
    let logs = serde_json::to_string(&machines.local.json(&["run", "logs", added["run_id"].as_str().unwrap()])).unwrap();
    assert!(logs.contains("core already has box: going on with it"), "{logs}");
}

/// hc-llh8imex: core added the machine in its default herdr-core session, where
/// ktrl there runs no terminals. The list says so, and machine update adds it
/// again in ktrl's session.
#[test]
fn a_machine_core_reaches_in_another_session_is_flagged_and_update_adds_it_again() {
    let machines = Machines::new();
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));
    machines
        .local
        .write_file("machines.json", &json!({"machines": [{"name": REMOTE, "target": "box.example", "host": "box.example", "state": "connected", "version": "0.1.23", "session": null}]}).to_string());
    // A connect reads core's list again at once.
    machines.local.run(&["machine", "connect", REMOTE]);
    let listed = machines.local.json(&["machine", "list"]);
    let warning = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap_or_else(|| panic!("{listed}"))["warning"].as_str().unwrap_or_default().to_owned();
    assert!(warning.contains("session default") && warning.contains("ktrl machine update box"), "{listed}");

    machines.local.write_file(
        "after-add.json",
        &json!({"machines": [{"name": REMOTE, "target": "box.example", "host": "box.example", "state": "connected", "version": "0.1.23", "session": "ktrlr"}]}).to_string(),
    );
    let updated = machines.local.json(&["machine", "update", REMOTE, "--wait"]);
    let calls = machines.local.hc_calls();
    let rm = calls.find("machine rm box --json").expect(&calls);
    let add = calls.find("machine add box.example --json --session ktrlr --name box").expect(&calls);
    assert!(rm < add, "{calls}");
    let listed = machines.local.json(&["machine", "list"]);
    let after = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == REMOTE).unwrap().clone();
    assert!(after["warning"].is_null(), "{listed}");
    let run = machines.local.json(&["run", "show", updated["run_id"].as_str().unwrap()]);
    assert_eq!(run["run"]["status"], "succeeded", "{run}");
}

#[test]
fn machine_add_without_wait_answers_at_once_and_a_core_failure_fails_the_run() {
    let machines = Machines::new();
    machines.local.write_file("fail-add.json", r#"{"error":{"kind":"host_key","message":"host key for box.example changed"}}"#);

    let started = machines.local.json(&["machine", "add", "box.example", "--name", REMOTE]);
    let run_id = started["run_id"].as_str().unwrap().to_owned();
    wait_for("the add run to fail", || machines.local.json(&["run", "show", &run_id])["run"]["status"] == "failed");
    let run = machines.local.json(&["run", "show", &run_id]);
    assert!(run["run"]["error"].as_str().unwrap().contains("host key for box.example changed"), "{run}");
    assert_eq!(machine(&machines.local, REMOTE), Value::Null, "a failed add leaves no machine behind");
}

#[test]
fn machine_remove_closes_the_link_and_asks_core_to_forget_it() {
    let machines = Machines::new();
    box_listed(&machines.local);
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));
    machines.local.wait_for_link(REMOTE, "connected");
    machines.local.write_file("after-rm.json", r#"{"machines":[]}"#);

    assert_eq!(machines.local.json(&["machine", "remove", REMOTE])["machine"], REMOTE);
    assert!(machines.local.hc_calls().contains("machine rm box --json"));
    let names: Vec<String> = machines.local.json(&["machine", "list"])["machines"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names, ["local"]);

    let missing = machines.local.run(&["machine", "remove", "nobody"]);
    assert_eq!(missing.status.code(), Some(3), "{}", String::from_utf8_lossy(&missing.stderr));
}

#[test]
fn machine_rename_moves_the_link_and_keeps_the_machine_id() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-rename", "", 1);
    machines.local.write_daemon_json(&json!({"log": "info", "machines": {REMOTE: {"argv": argv}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    machines.local.write_file("after-rename.json", &json!({"machines": [{"name": "crate", "target": "box.example", "state": "connected"}]}).to_string());

    let renamed = machines.local.json(&["machine", "rename", REMOTE, "crate"]);
    assert_eq!(
        (renamed["machine"]["name"].as_str(), renamed["machine"]["link"].as_str(), renamed["machine"]["machine_id"].as_str()),
        (Some("crate"), Some("connected"), Some("m-rename")),
        "{renamed}"
    );
    assert_eq!(machine(&machines.local, REMOTE), Value::Null);
    let mut written: Value = serde_json::from_str(&std::fs::read_to_string(machines.local.path("config/daemon.json")).unwrap()).unwrap();
    // The daemon pins its default plugin collection into the file at start; that key is not the rename's.
    written.as_object_mut().unwrap().remove("plugins");
    assert_eq!(written, json!({"log": "info", "machines": {"crate": {"argv": argv}}}));
}

#[test]
fn machine_rename_fails_with_nothing_changed_when_daemon_json_cannot_be_written() {
    let machines = Machines::new();
    box_listed(&machines.local);
    let argv = machines.local.fake_daemon("m-readonly", "", 1);
    machines.local.write_daemon_json(&json!({"machines": {REMOTE: {"argv": argv}}}));
    machines.local.wait_for_link(REMOTE, "connected");
    let file = machines.local.path("config/daemon.json");
    let before = std::fs::read_to_string(&file).unwrap();
    let read_only = |on: bool| {
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(on);
        std::fs::set_permissions(&file, permissions).unwrap();
    };
    read_only(true);
    machines.local.write_file("after-rename.json", &json!({"machines": [{"name": "crate", "target": "box.example", "state": "connected"}]}).to_string());

    let renamed = machines.local.run(&["machine", "rename", REMOTE, "crate"]);
    assert!(!renamed.status.success(), "{}", String::from_utf8_lossy(&renamed.stdout));
    assert!(String::from_utf8_lossy(&renamed.stderr).contains("nothing changed"), "{}", String::from_utf8_lossy(&renamed.stderr));
    assert!(!machines.local.hc_calls().contains("machine rename"), "{}", machines.local.hc_calls());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert_eq!(machine(&machines.local, REMOTE)["link"], "connected");
    assert_eq!(machine(&machines.local, "crate"), Value::Null);
    // Windows does not remove a read-only file with its folder.
    read_only(false);
}

#[test]
fn machine_update_runs_core_update_and_reconnects() {
    let machines = Machines::new();
    box_listed(&machines.local);
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv(), json!({})));
    machines.local.wait_for_link(REMOTE, "connected");

    let updated = machines.local.json(&["machine", "update", REMOTE, "--wait"]);
    assert_eq!(updated["machine"], REMOTE);
    assert!(machines.local.hc_calls().contains("machine update box --json"));
    let run = machines.local.json(&["run", "show", updated["run_id"].as_str().unwrap()]);
    assert_eq!(run["run"]["status"], "succeeded", "{run}");
    assert_eq!(machine(&machines.local, REMOTE)["link"], "connected");
}

/// A machine whose own Ktrlr app owns its daemon keeps its app's channel: the hub lists it as the app's, never as
/// outdated, and does not install its ktrl there (release channels, doc section 7).
#[test]
fn a_machine_its_own_app_owns_shows_its_channel_and_refuses_machine_update() {
    let machines = Machines::new();
    box_listed(&machines.local);
    std::fs::create_dir_all(machines.remote.path("data")).unwrap();
    machines.remote.write_file("data/app-owner.json", &json!({"channel": "stable", "app_version": "0.0.1"}).to_string());
    machines.local.write_daemon_json(&config(&machines.remote.stdio_argv_with(&[("KTRLR_TEST_VERSION", "0.0.1")]), json!({})));

    let linked = machines.local.wait_for_link(REMOTE, "connected");
    assert_eq!((linked["owner"].as_str(), linked["channel"].as_str(), linked["skew"].as_str()), (Some("app"), Some("stable"), Some("older")), "{linked}");
    assert_eq!(linked["outdated"], false, "an older ktrl its app owns is that app's to update: {linked}");
    let local = machine(&machines.local, "local");
    assert_eq!((local["owner"].as_str(), local.get("channel")), (Some("ktrl"), None), "no app said hello to the hub: {local}");

    let refused = machines.local.run(&["machine", "update", REMOTE, "--wait"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && stderr.contains("runs its own Ktrlr app") && stderr.contains("stable"), "{stderr}");
    assert!(!machines.local.hc_calls().contains("machine update box"), "nothing ran on the machine");
}

#[test]
fn an_unreadable_core_list_is_reported_and_local_still_lists() {
    let machines = Machines::new();
    std::fs::remove_file(machines.local.path("machines.json")).unwrap();
    let listed = machines.local.json(&["machine", "list"]);
    assert_eq!(listed["machines"].as_array().unwrap().len(), 1);
    assert!(listed["core_error"].as_str().unwrap().contains("hc"), "{listed}");
}

#[test]
fn local_cannot_be_removed_renamed_or_connected() {
    let machines = Machines::new();
    for args in [&["machine", "remove", "local"][..], &["machine", "rename", "local", "x"], &["machine", "connect", "local"], &["machine", "add", "x", "--name", "local"]] {
        assert_eq!(machines.local.run(args).status.code(), Some(2), "{args:?}");
    }
}
