#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::Scratch;
use serde_json::{Value, json};

fn recv_line(lines: &mpsc::Receiver<String>) -> Value {
    let line = lines
        .recv_timeout(Duration::from_secs(30))
        .expect("a reply line");
    serde_json::from_str(&line).unwrap()
}

#[test]
fn stdio_relays_the_protocol_to_an_auto_started_daemon() {
    let s = Scratch::new();
    let mut child = s
        .command(&["daemon", "stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {"generation": 1}})
    )
    .unwrap();
    let hello = recv_line(&lines);
    assert_eq!(hello["id"], json!(1));
    assert!(
        hello["result"]["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("task.list")),
        "{hello}"
    );

    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "id": 2, "method": "task.list", "params": {}})
    )
    .unwrap();
    let list = recv_line(&lines);
    assert_eq!(list["id"], json!(2));
    assert!(list.get("result").is_some(), "{list}");

    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("ktrl daemon stdio did not exit after stdin closed");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
