#![cfg(unix)]

mod common;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::Scratch;

#[test]
fn a_daemon_stops_once_the_process_it_exits_with_is_gone() {
    let s = Scratch::new();
    let mut parent = Command::new("sleep").arg("60").spawn().unwrap();
    let mut daemon = s
        .command(&["daemon", "run"])
        .env("KTRLR_DAEMON_EXIT_WITH", parent.id().to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let answers = Instant::now() + Duration::from_secs(10);
    while s.run(&["daemon", "status"]).status.code() != Some(0) {
        assert!(Instant::now() < answers, "the daemon did not answer");
        assert!(daemon.try_wait().unwrap().is_none(), "the daemon exited at start");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(daemon.try_wait().unwrap().is_none(), "the daemon stopped while its parent lived");

    parent.kill().unwrap();
    parent.wait().unwrap();
    let stops = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > stops {
            let _ = daemon.kill();
            panic!("the daemon outlived the process it exits with");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status}");
}

#[test]
fn a_daemon_in_the_middle_of_a_call_to_a_frozen_machine_still_stops_with_its_process() {
    let machines = common::Machines::new();
    machines.remote.seed_tasks("Seeded", ktrlr_tasks::Status::Open);
    let hostile = common::Hostile::new(&machines.local, &machines.remote.stdio_argv());
    // A change deadline far past the test: only the exit-with watch can end the daemon.
    machines.local.link_to(common::REMOTE, &hostile.argv, serde_json::json!({"connect_ms": 10000, "change_ms": 600000, "backoff_ms": [600000]}));
    let mut parent = Command::new("sleep").arg("60").spawn().unwrap();
    let mut daemon = machines
        .local
        .command(&["daemon", "run"])
        .env("KTRLR_DAEMON_EXIT_WITH", parent.id().to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    common::wait_for("the daemon to answer", || machines.local.run(&["daemon", "status"]).status.code() == Some(0));
    machines.local.wait_for_link(common::REMOTE, "connected");

    hostile.set(serde_json::json!({"freeze_on": "task.comment"}));
    let command = machines.local.command(&["task", "comment", "box/t-same0001", "never answered"]);
    let call = std::thread::spawn(move || common::run_with_deadline(command));
    hostile.wait_frozen();

    parent.kill().unwrap();
    parent.wait().unwrap();
    let stops = Instant::now() + Duration::from_secs(20);
    while daemon.try_wait().unwrap().is_none() {
        if Instant::now() > stops {
            let _ = daemon.kill();
            panic!("a daemon busy with a call outlived the process it exits with");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let answer = call.join().unwrap();
    assert_ne!(answer.status.code(), Some(0), "the call cannot succeed");
}
