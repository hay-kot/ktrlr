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
