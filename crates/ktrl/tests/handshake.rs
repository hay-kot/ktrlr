#![cfg(unix)]

//! How a client that may start daemons (the app, `ktrl`) treats the daemon it
//! finds: an older one is replaced, a newer one is kept.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::thread::JoinHandle;

use common::{KTRL, Scratch};
use ktrlr_client::{Launcher, Notice};
use ktrlr_proto::{Paths, Topic};
use serde_json::{Value, json};

fn paths(s: &Scratch) -> Paths {
    let root = s.dir.path();
    Paths {
        config_home: root.join("config"),
        data_home: root.join("data"),
        run_dir: root.join("data/run"),
        socket: root.join("s.sock"),
    }
}

/// A daemon that answers `hello` with `version` and exits on `daemon.stop`.
fn fake_daemon(socket: &Path, version: &'static str) -> JoinHandle<bool> {
    let listener = UnixListener::bind(socket).unwrap();
    let socket = socket.to_path_buf();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            let mut out = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "hello" => {
                        json!({"generation": 1, "version": version, "methods": [], "features": []})
                    }
                    "daemon.stop" => {
                        let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": {}});
                        writeln!(out, "{reply}").unwrap();
                        std::fs::remove_file(&socket).unwrap();
                        return true;
                    }
                    _ => json!({}),
                };
                writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc": "2.0", "id": request["id"], "result": result})
                )
                .unwrap();
            }
        }
        false
    })
}

#[test]
fn a_missing_daemon_is_started_with_this_build() {
    let s = Scratch::new();
    let (_client, connected) =
        ktrlr_client::connect(&paths(&s), Some(&Launcher::new(KTRL)), "test", None, None).unwrap();
    assert!(connected.started);
    assert_eq!(connected.version, ktrlr_client::VERSION);
    assert_eq!(connected.replaced, None);
}

#[test]
fn an_older_daemon_is_stopped_and_replaced() {
    let s = Scratch::new();
    let fake = fake_daemon(&paths(&s).socket, "0.0.1");
    let (_client, connected) =
        ktrlr_client::connect(&paths(&s), Some(&Launcher::new(KTRL)), "test", None, None).unwrap();
    assert!(fake.join().unwrap(), "the old daemon got daemon.stop");
    assert_eq!(connected.replaced.as_deref(), Some("0.0.1"));
    assert!(connected.started);
    assert_eq!(connected.version, ktrlr_client::VERSION);
}

/// t-yelit0h4: a hub that installed a newer ktrl on a machine links through
/// `ktrl daemon stdio`, which must reach the new build, not the older daemon
/// still running there.
#[test]
fn a_relay_replaces_an_older_daemon_before_it_connects() {
    let s = Scratch::new();
    let fake = fake_daemon(&paths(&s).socket, "0.0.1");
    let stream = ktrlr_client::connect_raw(&paths(&s), &Launcher::new(KTRL)).unwrap();
    assert!(fake.join().unwrap(), "the old daemon got daemon.stop");
    let mut out = stream.try_clone().unwrap();
    writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {"client": "hub", "generation": 1}})).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["result"]["version"], ktrlr_client::VERSION, "{reply}");
}

#[test]
fn a_newer_daemon_is_kept() {
    let s = Scratch::new();
    let socket = paths(&s).socket;
    let _fake = fake_daemon(&socket, "999.0.0");
    let (_client, connected) =
        ktrlr_client::connect(&paths(&s), Some(&Launcher::new(KTRL)), "test", None, None).unwrap();
    assert!(connected.newer());
    assert!(!connected.started);
    assert_eq!(connected.replaced, None);
    assert!(socket.exists(), "the newer daemon still runs");
    // The fake daemon thread blocks in accept; removing its socket lets the
    // scratch home's Drop find no daemon to stop.
    std::fs::remove_file(socket).unwrap();
}

#[test]
fn a_subscriber_sees_the_snapshot_then_events_from_ktrl() {
    let s = Scratch::new();
    let launcher = Launcher::new(KTRL);
    let (client, _) = ktrlr_client::connect(&paths(&s), Some(&launcher), "test", None, None).unwrap();
    let (reply, mut events) = client.subscribe(vec![Topic::Tasks]).unwrap();
    assert_eq!(reply.snapshot.tasks, Some(vec![]));
    let created = s.json(&["task", "create", "From the CLI", "--type", "epic"]);
    let Notice::Event(event) = events.next().unwrap() else {
        panic!("expected an event")
    };
    assert_eq!(event.kind, "task.created");
    assert_eq!(event.seq, reply.seq + 1);
    assert_eq!(event.data["id"], created["id"]);
}
