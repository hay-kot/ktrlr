//! What a daemon that is told to stop waits for: a call that changes something, never a read that does not end.
#![cfg(unix)]

mod common;

use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::Scratch;

/// A file whose reads block until the test ends.
struct StuckFile {
    path: String,
    pipe: File,
}

impl StuckFile {
    fn make(s: &Scratch, name: &str) -> Self {
        let path = s.path(name);
        let raw = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: the name is a NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
        // Open for reading too: that open does not wait for a reader, and one byte in the pipe shows when the daemon takes it.
        let pipe = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        std::io::Write::write_all(&mut &pipe, b"x").unwrap();
        StuckFile { path: path.to_str().unwrap().to_owned(), pipe }
    }

    fn is_being_read(&self) -> bool {
        let mut unread: libc::c_int = 0;
        // SAFETY: FIONREAD writes one int.
        assert_eq!(unsafe { libc::ioctl(self.pipe.as_raw_fd(), libc::FIONREAD, &mut unread) }, 0);
        unread == 0
    }
}

fn daemon(s: &Scratch) -> Child {
    let daemon = spawn::spawn(s.command(&["daemon", "run"]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
    test_support::wait_for("the daemon to answer", || s.run(&["daemon", "status"]).status.success());
    daemon
}

#[test]
fn a_daemon_with_stuck_file_reads_stops_when_told() {
    let s = Scratch::new();
    let mut daemon = daemon(&s);
    let stuck: Vec<StuckFile> = (0..4).map(|n| StuckFile::make(&s, &format!("stuck-{n}"))).collect();
    let mut readers: Vec<Child> = stuck.iter().map(|file| spawn::spawn(s.command(&["file", "bytes", &file.path]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap()).collect();
    test_support::wait_for("the daemon to read every file", || stuck.iter().all(StuckFile::is_being_read));

    let stop = s.run(&["daemon", "stop"]);
    assert!(stop.status.success(), "{}", String::from_utf8_lossy(&stop.stderr));
    test_support::wait_for("the daemon to exit", || daemon.try_wait().unwrap().is_some());
    for reader in &mut readers {
        assert!(!reader.wait().unwrap().success(), "a read that never ended has no answer");
    }
}

#[test]
fn a_daemon_with_an_open_question_stops_when_told() {
    let s = Scratch::new();
    let mut daemon = daemon(&s);
    let mut asker = spawn::spawn(s.command(&["ask", "create", "Ship it?", "--option", "Yes", "--option", "No", "--wait", "600"]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
    test_support::wait_for("the question to be open", || s.json(&["ask", "list"])["asks"].as_array().is_some_and(|asks| asks.len() == 1));

    let stop = s.run(&["daemon", "stop"]);
    assert!(stop.status.success(), "{}", String::from_utf8_lossy(&stop.stderr));
    test_support::wait_for("the daemon to exit", || daemon.try_wait().unwrap().is_some());
    asker.kill().unwrap();
    asker.wait().unwrap();
}

#[test]
fn a_waiting_ask_survives_a_daemon_restart_and_its_ktrl_gets_the_later_answer() {
    let s = Scratch::new();
    let mut first = daemon(&s);
    let out = s.path("answer.json");
    let told = s.path("told.txt");
    let mut asker =
        spawn::spawn(s.command(&["ask", "create", "Ship it?", "--option", "Yes", "--option", "No"]).stdout(std::fs::File::create(&out).unwrap()).stderr(std::fs::File::create(&told).unwrap()))
            .unwrap();
    test_support::wait_for("the question to be open", || s.json(&["ask", "list"])["asks"].as_array().is_some_and(|asks| asks.len() == 1));
    let id = s.json(&["ask", "list"])["asks"][0]["id"].as_str().unwrap().to_owned();
    let go_on = format!("ktrl ask wait {id}");
    test_support::wait_for("ktrl to say how to go on when it is stopped", || std::fs::read_to_string(&told).unwrap().contains(&go_on));

    assert!(s.run(&["daemon", "stop"]).status.success());
    test_support::wait_for("the daemon to exit", || first.try_wait().unwrap().is_some());
    let mut second = daemon(&s);
    assert_eq!(s.json(&["ask", "list"])["asks"][0]["id"], id.as_str(), "the ask is still there");
    s.json(&["ask", "answer", &id, "Yes"]);

    test_support::wait_for("ktrl to get the answer", || asker.try_wait().unwrap().is_some());
    assert!(asker.wait().unwrap().success());
    let got: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!((got["status"].as_str(), got["answers"][0]["picked"][0].as_str()), (Some("answered"), Some("Yes")), "{got}");
    assert!(s.run(&["daemon", "stop"]).status.success());
    test_support::wait_for("the daemon to exit", || second.try_wait().unwrap().is_some());
}

#[test]
fn a_daemon_with_an_hc_command_that_waits_stops_when_told() {
    let s = Scratch::new();
    s.write_file("hc-holds", "");
    let mut daemon = daemon(&s);
    let mut waiter = spawn::spawn(s.command(&["terminal", "hc", "--timeout", "600", "--", "wait", "t1", "--output", "done"]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
    test_support::wait_for("hc to wait", || s.hc_calls().contains("wait t1"));

    let stop = s.run(&["daemon", "stop"]);
    assert!(stop.status.success(), "{}", String::from_utf8_lossy(&stop.stderr));
    test_support::wait_for("the daemon to exit", || daemon.try_wait().unwrap().is_some());
    waiter.wait().unwrap();
}

#[test]
fn a_stop_waits_for_a_commit_that_runs_while_it_leaves_a_stuck_read() {
    let s = Scratch::new();
    let repo = s.path("repo");
    std::fs::create_dir(&repo).unwrap();
    test_support::repo_with_commit(&repo);
    let (started, go) = (s.path("started"), s.path("go"));
    s.write_executable("repo/.git/hooks/pre-commit", &format!("#!/bin/sh\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n", started.display(), go.display()));
    for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgsign", "false"), ("core.hooksPath", ".git/hooks")] {
        test_support::git(&repo, &["config", key, value]);
    }
    s.write_file("repo/new.txt", "new");

    let mut daemon = daemon(&s);
    let stuck = StuckFile::make(&s, "stuck");
    let mut reader = spawn::spawn(s.command(&["file", "bytes", &stuck.path]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
    let mut commit = spawn::spawn(s.command(&["repo", "commit", repo.to_str().unwrap(), "--message", "kept"]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
    test_support::wait_for("the commit's hook and the stuck read to run", || started.exists() && stuck.is_being_read());

    let mut stop = spawn::spawn(s.command(&["daemon", "stop"]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
    test_support::wait_for("the stop to close the commit's connection", || commit.try_wait().unwrap().is_some());
    let watched = Instant::now();
    while watched.elapsed() < Duration::from_secs(3) {
        assert!(daemon.try_wait().unwrap().is_none(), "the daemon left while a commit ran");
        std::thread::sleep(Duration::from_millis(50)); // timing: the daemon must still be there well after it gives up on reads
    }
    std::fs::write(&go, "").unwrap();
    test_support::wait_for("the daemon to exit once the commit is done", || daemon.try_wait().unwrap().is_some());
    assert!(watched.elapsed() < Duration::from_secs(30), "the daemon waited for the stuck read, which gives up after 45 s"); // timing: what the stop waits for
    assert_eq!(test_support::git(&repo, &["log", "-1", "--format=%s"]).trim(), "kept");
    for child in [&mut reader, &mut stop] {
        child.wait().unwrap();
    }
}

/// A program that starts processes from several threads can hand one of them the pipe of another. The daemon outlives whoever
/// started it, so a pipe it kept would never end for its reader.
#[cfg(unix)]
#[test]
fn a_daemon_lets_go_of_a_pipe_its_starter_left_open() {
    use std::io::Read;

    let s = Scratch::new();
    let daemon_run = s.command(&["daemon", "run"]);
    let mut starter = Command::new("/bin/sh");
    starter.args(["-c", r#"exec "$0" "$@" 3>&1 >/dev/null 2>&1"#]).arg(daemon_run.get_program()).args(daemon_run.get_args());
    for (key, value) in daemon_run.get_envs() {
        match value {
            Some(value) => starter.env(key, value),
            None => starter.env_remove(key),
        };
    }
    let mut daemon = spawn::spawn(starter.stdin(Stdio::null()).stdout(Stdio::piped())).unwrap();
    let mut pipe = daemon.stdout.take().unwrap();
    let (ended, end) = std::sync::mpsc::channel();
    std::thread::spawn(move || ended.send(pipe.read_to_end(&mut Vec::new())));

    end.recv_timeout(test_support::PATIENCE).expect("the daemon holds the pipe").unwrap();
    // It closes the pipe before it opens its socket.
    test_support::wait_for("the daemon to answer", || s.run(&["daemon", "status"]).status.success());
    assert_eq!(s.json(&["daemon", "status"])["pid"], daemon.id(), "the pipe ended because the daemon closed it, not because it exited");
    assert_eq!(s.json(&["daemon", "stop"])["stopped"], true);
    daemon.wait().unwrap();
}
