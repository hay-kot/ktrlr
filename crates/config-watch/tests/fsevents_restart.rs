//! A file watch gets over a restart of macOS's fseventsd without the main thread. notify did both parts wrong: the main
//! thread waited for the new fseventsd, which froze the app's window, and in the daemon, whose main thread runs no loop, the
//! watch never came back (t-pjjldy0c, notify patch N1 in vendor/PATCHES.md).
#![cfg(target_os = "macos")]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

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
    watcher_of(WATCHES, folder, server, refusals, test)
}

fn watcher_of(watches: usize, folder: &Path, server: &str, refusals: usize, test: &str) -> Process {
    let lookup = compile(&folder.join("lookup.dylib"), &["-dynamiclib", "-DLOOKUP"]);
    Process::start(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--ignored", "--nocapture"])
            .env("DYLD_INSERT_LIBRARIES", lookup)
            .env("FSEVENTS_STANDIN", server)
            .env("FSEVENTS_REFUSALS", refusals.to_string())
            .env("FSEVENTS_FOLDER", folder)
            .env("FSEVENTS_WATCHES", watches.to_string()),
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

/// FSEvents does not register a stream again when the new server dies before it answers, and the stream hears nothing of that.
#[test]
fn a_watch_comes_back_when_the_new_fseventsd_dies_while_it_registers() {
    lose_a_stream(false);
}

/// The lost stream heard of the restart before, which must not count for the one that lost it.
#[test]
fn a_watch_that_is_lost_in_a_later_restart_comes_back() {
    lose_a_stream(true);
}

/// Runs `round` with a stand-in that dies after five answers and with one that dies after six. One of the streams is notify's own, so
/// the one without an answer is a watch in at least one of the two rounds. They share nothing, and run at the same time.
fn after_five_and_six_answers(round: impl Fn(&str) + Sync) {
    std::thread::scope(|scope| ["5", "6"].map(|answers| scope.spawn(|| round(answers))).map(|round| round.join().unwrap()));
}

fn lose_a_stream(after_a_restart: bool) {
    after_five_and_six_answers(|answers| {
        let dir = tempfile::tempdir().unwrap();
        let server = compile(&dir.path().join("standin"), &[]);
        let name = format!("dev.ktrlr.test.fsevents.twice.{after_a_restart}.{answers}.{}", std::process::id());
        let mut live = Process::start(Command::new(&server).arg(&name));
        let watcher = watcher(dir.path(), &name, 0, "watcher_process");
        watcher.wait_for_lines("the watches to be live", "watching", 1);
        if after_a_restart {
            drop(live);
            live = Process::start(Command::new(&server).arg(&name));
            live.wait_for_lines("every stream to register with the new server", "registered", WATCHES + 1);
            watcher.wait_for_lines("the handlers to hear of the first restart", "rescan", WATCHES);
            std::thread::sleep(Duration::from_secs(5)); // timing: notify takes the restart for over 2 s after the last stream heard, and tells nobody
        }

        drop(live);
        let second = Process::start(Command::new(&server).args([&name, answers]));
        second.wait_for_lines("a registration to wait for the second server", "held", 1);
        drop(second);
        let third = Process::start(Command::new(&server).arg(&name));
        third.wait_for_lines("every stream, also notify's own, to register with the third server", "registered", WATCHES + 1);
        let mut back = BTreeSet::new();
        while back.len() < WATCHES {
            let line = watcher.lines.recv_timeout(PATIENCE).unwrap_or_else(|e| panic!("{} of {WATCHES} watches came back: {e}", back.len()));
            back.extend(line.split_once("rescan ").map(|(_, watch)| watch.to_owned()));
        }
    });
}

/// A stream that cannot be made again is tried again, and one that is lost in a restart during those tries comes back too.
#[test]
fn a_lost_watch_is_tried_again_and_hides_no_other() {
    after_five_and_six_answers(|answers| {
        let dir = tempfile::tempdir().unwrap();
        let server = compile(&dir.path().join("standin"), &[]);
        let name = format!("dev.ktrlr.test.fsevents.again.{answers}.{}", std::process::id());
        let start = |args: &[&str]| Process::start(Command::new(&server).arg(&name).args(args));
        let first = start(&[]);
        let watcher = watcher(dir.path(), &name, 0, "watcher_process");
        watcher.wait_for_lines("the watches to be live", "watching", 1);

        drop(first);
        let loses_one = start(&[answers]);
        loses_one.wait_for_lines("a registration to wait for the second server", "held", 1);
        drop(loses_one);
        let refuses_it = start(&[&WATCHES.to_string(), "0", "refuse"]);
        refuses_it.wait_for_lines("the other streams to register with the third server", "registered", WATCHES);
        refuses_it.wait_for_lines("the lost stream to be tried twice", "refused", 2);

        drop(refuses_it);
        let loses_another = start(&[answers]);
        loses_another.wait_for_lines("a registration to wait for the fourth server", "held", 1);
        drop(loses_another);
        let last = start(&[]);
        last.wait_for_lines("every stream, also notify's own, to register with the last server", "registered", WATCHES + 1);
    });
}

/// Restarts the stand-in once under `watches` watches, the new one with `delay_ms` before each answer. Returns how many streams
/// registered with the new one and how many rescans the handlers got.
fn restart(watches: usize, delay_ms: u64) -> (usize, usize) {
    // timing: longer than the 2 s notify waits before it makes a stream again, plus the slowest answer
    let quiet = Duration::from_secs(4) + Duration::from_millis(delay_ms);
    let dir = tempfile::tempdir().unwrap();
    let server = compile(&dir.path().join("standin"), &[]);
    let name = format!("dev.ktrlr.test.fsevents.once.{delay_ms}.{}", std::process::id());
    let first = Process::start(Command::new(&server).arg(&name));
    let watcher = watcher_of(watches, dir.path(), &name, 0, "watcher_process");
    watcher.wait_for_lines("the watches to be live", "watching", 1);
    first.wait_for_lines("every stream, also notify's own, to start", "registered", watches + 1);

    drop(first);
    let second = Process::start(Command::new(&server).args([&name, "-1", &delay_ms.to_string()]));
    second.wait_for_lines("every stream to register with the new server", "registered", watches + 1);
    watcher.wait_for_lines("the handlers to hear that they missed events", "rescan", watches);
    let more = std::iter::from_fn(|| second.lines.recv_timeout(quiet).ok()).filter(|line| line == "registered").count(); // timing: nothing may register in this window
    (watches + 1 + more, watches + watcher.lines.try_iter().filter(|line| line.contains("rescan")).count())
}

#[test]
fn a_plain_restart_makes_no_stream_again() {
    assert_eq!(restart(8, 0), (9, 8));
}

/// Each answer takes longer than notify waits for the next stream to hear of the restart.
#[test]
fn a_slow_new_fseventsd_makes_no_stream_again() {
    assert_eq!(restart(2, 2500), (3, 2));
}

/// Without a live stream nothing in the process hears that fseventsd is gone, and FSEvents keeps the dead port for every later start.
#[test]
fn a_watch_starts_after_a_restart_that_no_other_watch_saw() {
    let dir = tempfile::tempdir().unwrap();
    let server = compile(&dir.path().join("standin"), &[]);
    let name = format!("dev.ktrlr.test.fsevents.none.{}", std::process::id());
    let first = Process::start(Command::new(&server).arg(&name));
    let mut watcher = watcher(dir.path(), &name, 0, "late_watch_process");
    first.wait_for_lines("the only watch to end", "stopped", 1);

    drop(first);
    let _second = Process::start(Command::new(&server).arg(&name));
    watcher.child.stdin.as_mut().unwrap().write_all(b"watch\n").unwrap();
    let answer = std::iter::from_fn(|| watcher.lines.recv_timeout(PATIENCE).ok()).find(|line| line.contains("accepted") || line.contains("refused"));
    assert!(answer.as_deref().is_some_and(|line| line.contains("accepted")), "the later watch: {answer:?}");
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

fn one_watch() -> notify::Result<notify::RecommendedWatcher> {
    let folder = PathBuf::from(std::env::var_os("FSEVENTS_FOLDER").unwrap());
    let mut watcher = notify::recommended_watcher(|_| {}).unwrap();
    watcher.watch(&folder, RecursiveMode::Recursive).map(|()| watcher)
}

#[test]
#[ignore = "the process of the tests with one watch"]
fn one_watch_process() {
    println!("{}", if one_watch().is_err() { "refused" } else { "accepted" });
}

#[test]
#[ignore = "the process that a_watch_starts_after_a_restart_that_no_other_watch_saw starts"]
fn late_watch_process() {
    drop(one_watch().unwrap());
    for _watch in std::io::stdin().lines().map_while(Result::ok) {
        println!("{}", if one_watch().is_err() { "refused" } else { "accepted" });
    }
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
    let watch = |number| {
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|event| event.need_rescan()) {
                println!("rescan {number}");
            }
        })
        .unwrap();
        watcher.watch(&folder, RecursiveMode::Recursive).unwrap();
        watcher
    };
    let watches = std::env::var("FSEVENTS_WATCHES").unwrap().parse().unwrap();
    let mut watchers: Vec<_> = (0..watches).map(watch).collect();
    println!("watching");
    for _drop in std::io::stdin().lines().map_while(Result::ok) {
        watchers.pop();
        println!("dropped");
    }
}
