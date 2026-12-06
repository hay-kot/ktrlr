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
    // seq counts events of every topic, and the daemon's startup drive.changed can take a number before this one.
    assert!(event.seq > reply.seq, "{} after snapshot {}", event.seq, reply.seq);
    assert_eq!(event.data["id"], created["id"]);
}

/// t-acblgutn: on a machine a hub links to, the link starts a new daemon as
/// soon as the old one goes. The new one may wait on `daemon.lock` while the
/// old one shuts down, take it the moment it is free, and answer on the same
/// socket, so the socket never goes quiet and the lock is never seen free. The
/// fake does exactly that: after `daemon.stop` it keeps the lock and answers
/// again as another pid. `ktrl daemon stop` waits for the daemon it stopped.
#[test]
fn daemon_stop_answers_when_a_new_daemon_takes_over_the_socket_at_once() {
    use std::os::fd::AsRawFd;
    let s = Scratch::new();
    let paths = paths(&s);
    std::fs::create_dir_all(&paths.run_dir).unwrap();
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(paths.run_dir.join("daemon.lock")).unwrap();
    // SAFETY: flock on an fd this test owns.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    let socket = paths.socket.clone();
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let _held = lock;
        let mut pid = 111;
        let mut listener = listener;
        loop {
            let Ok((stream, _)) = listener.accept() else { return };
            let mut out = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let request: Value = serde_json::from_str(&line).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "hello" => json!({"generation": 1, "version": ktrlr_client::VERSION, "methods": [], "features": []}),
                    "daemon.status" => json!({"pid": pid}),
                    _ => json!({}),
                };
                let _ = writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
                if request["method"] == "daemon.stop" {
                    drop(out);
                    drop(listener);
                    std::fs::remove_file(&socket).unwrap();
                    if pid == 222 {
                        return;
                    }
                    listener = UnixListener::bind(&socket).unwrap();
                    pid = 222;
                    break;
                }
            }
        }
    });
    let started = std::time::Instant::now();
    assert_eq!(s.json(&["daemon", "stop"])["stopped"], true);
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
}
