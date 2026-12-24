//! A file watch gets over a restart of macOS's fseventsd without the main thread. notify did both parts wrong: the main
//! thread waited for the new fseventsd, which froze the app's window, and in the daemon, whose main thread runs no loop, the
//! watch never came back (t-pjjldy0c, notify patch N1 in vendor/PATCHES.md).
#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use notify::{RecursiveMode, Watcher};
use test_support::PATIENCE;

/// Enough that some fail to come back when they register at the same time.
const WATCHES: usize = 24;

/// A process of the test and what it prints. It ends with this value, and when its stdin closes, so also with the test.
struct Process {
    child: Child,
    lines: Receiver<String>,
}

impl Process {
    fn start(command: &mut Command) -> Self {
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = channel();
        std::thread::spawn(move || output.lines().map_while(Result::ok).try_for_each(|line| tx.send(line)));
        Process { child, lines }
    }

    #[track_caller]
    fn wait_for_lines(&self, what: &str, wanted: &str, count: usize) {
        for seen in 0..count {
            while !self.lines.recv_timeout(PATIENCE).unwrap_or_else(|e| panic!("{what}: {seen} of {count}: {e}")).contains(wanted) {}
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn compile(out: &Path, flags: &[&str]) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fsevents_restart/standin.c");
    assert!(Command::new("cc").args(flags).arg(source).arg("-o").arg(out).status().unwrap().success(), "cannot compile the stand-in");
    out.to_owned()
}

/// Runs the ignored test `test` in a process whose fseventsd is the stand-in `server`, which it finds after `refusals` lookups.
fn watcher(folder: &Path, server: &str, refusals: usize, test: &str) -> Process {
    let lookup = compile(&folder.join("lookup.dylib"), &["-dynamiclib", "-DLOOKUP"]);
    Process::start(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--ignored", "--nocapture"])
            .env("DYLD_INSERT_LIBRARIES", lookup)
            .env("FSEVENTS_STANDIN", server)
            .env("FSEVENTS_REFUSALS", refusals.to_string())
            .env("FSEVENTS_FOLDER", folder),
    )
}

#[test]
fn every_watch_registers_with_a_new_fseventsd_without_the_main_thread() {
    let dir = tempfile::tempdir().unwrap();
    let server = compile(&dir.path().join("standin"), &[]);
    let name = format!("dev.ktrlr.test.fsevents.{}", std::process::id());

    let first = Process::start(Command::new(&server).arg(&name));
    // libtest parks the watcher's main thread for the whole test, so work that FSEvents leaves to it never runs.
    let watcher = watcher(dir.path(), &name, 0, "watcher_process");
    first.wait_for_lines("the watches to start on the first server", "registered", WATCHES);
    watcher.wait_for_lines("the watches to be live", "watching", 1);

    drop(first);
    let second = Process::start(Command::new(&server).arg(&name));
    second.wait_for_lines("the watches to register with the new server", "registered", WATCHES);
    watcher.wait_for_lines("the handlers to hear that they missed events", "rescan", WATCHES);
}

#[test]
fn a_watch_that_cannot_reach_fseventsd_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let watcher = watcher(dir.path(), "", 1000, "one_watch_process");
    watcher.wait_for_lines("the watch to be refused", "refused", 1);
}

/// `file_watch` and `watch_roots` in the daemon drop watchers while they hold a lock.
#[test]
fn a_drop_does_not_wait_for_fseventsd() {
    let dir = tempfile::tempdir().unwrap();
    let name = format!("dev.ktrlr.test.fsevents.drop.{}", std::process::id());
    let server = Process::start(Command::new(compile(&dir.path().join("standin"), &[])).arg(&name));
    let mut watcher = watcher(dir.path(), &name, 0, "watcher_process");
    watcher.wait_for_lines("the watches to be live", "watching", 1);

    drop(server);
    watcher.wait_for_lines("a registration to wait for a server", "waiting", 1);
    watcher.child.stdin.as_mut().unwrap().write_all(b"drop\n").unwrap();
    watcher.wait_for_lines("the drop to return", "dropped", 1);
}

/// A start that loses the port to a registration of another stream fails once.
#[test]
fn a_watch_whose_first_start_fails_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let name = format!("dev.ktrlr.test.fsevents.retry.{}", std::process::id());
    let server = Process::start(Command::new(compile(&dir.path().join("standin"), &[])).arg(&name));
    let watcher = watcher(dir.path(), &name, 1, "one_watch_process");
    server.wait_for_lines("the second start to register", "registered", 1);
    watcher.wait_for_lines("the watch to be accepted", "accepted", 1);
}

#[test]
#[ignore = "the process of the tests with one watch"]
fn one_watch_process() {
    let folder = PathBuf::from(std::env::var_os("FSEVENTS_FOLDER").unwrap());
    let mut watcher = notify::recommended_watcher(|_| {}).unwrap();
    println!("{}", if watcher.watch(&folder, RecursiveMode::Recursive).is_err() { "refused" } else { "accepted" });
}

#[test]
fn a_dropped_watcher_lets_go_of_its_handler() {
    let dir = tempfile::tempdir().unwrap();
    let (held, handler) = channel::<()>();
    let mut watcher = notify::recommended_watcher(move |_| drop(held.clone())).unwrap();
    watcher.watch(dir.path(), RecursiveMode::Recursive).unwrap();
    drop(watcher);
    assert_eq!(handler.recv_timeout(PATIENCE), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
}

#[test]
#[ignore = "the process that every_watch_registers_with_a_new_fseventsd_without_the_main_thread starts"]
fn watcher_process() {
    let folder = PathBuf::from(std::env::var_os("FSEVENTS_FOLDER").unwrap());
    let watch = |_| {
        let mut watcher = notify::recommended_watcher(|event: notify::Result<notify::Event>| {
            if event.is_ok_and(|event| event.need_rescan()) {
                println!("rescan");
            }
        })
        .unwrap();
        watcher.watch(&folder, RecursiveMode::Recursive).unwrap();
        watcher
    };
    let mut watchers: Vec<_> = (0..WATCHES).map(watch).collect();
    println!("watching");
    for _drop in std::io::stdin().lines().map_while(Result::ok) {
        watchers.pop();
        println!("dropped");
    }
}
