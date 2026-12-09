//! Run ops and the `runs` topic over the socket: commands as runs, live log
//! events, cancel, retry, and runs left over by a daemon that stopped.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

use ktrlr_daemon::{Daemon, DaemonOptions};
use ktrlr_proto::Paths;
use runs::{Links, Run, RunStore, Status, Step, StepStatus, Timestamp};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Harness {
    _dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
}

impl Harness {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    /// Starts a daemon after `prepare` has written to the data folder's run store, as an earlier daemon would have.
    fn start_with(prepare: impl FnOnce(&mut RunStore)) -> Self {
        let dir = tempfile::Builder::new().prefix("kr").tempdir_in("/tmp").unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.data_home).unwrap();
        let mut store = RunStore::open(&paths.data_home.join("runs.db")).unwrap();
        prepare(&mut store);
        drop(store);
        let daemon = Daemon::open(DaemonOptions::new(paths.clone())).unwrap();
        let listener = UnixListener::bind(&paths.socket).unwrap();
        let serving = daemon.clone();
        std::thread::spawn(move || serving.serve(listener));
        Harness { _dir: dir, paths, daemon }
    }

    fn conn(&self) -> Conn {
        let stream = UnixStream::connect(&self.paths.socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut conn = Conn { reader: BufReader::new(stream.try_clone().unwrap()), stream, next_id: 0 };
        conn.call("hello", json!({})).unwrap();
        conn
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.daemon.stop();
    }
}

struct Conn {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

impl Conn {
    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert!(self.reader.read_line(&mut line).expect("a line in time") > 0, "the connection closed");
        serde_json::from_str(&line).unwrap()
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        writeln!(self.stream, "{}", json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})).unwrap();
        let mut reply = self.read();
        match reply.get_mut("error") {
            Some(error) => Err(error.take()),
            None => Ok(reply["result"].take()),
        }
    }

    /// The next event that `pick` accepts, skipping others.
    fn event_until(&mut self, mut pick: impl FnMut(&str, &Value) -> bool) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let line = self.read();
            if line["method"] == "event" && pick(line["params"]["type"].as_str().unwrap(), &line["params"]["data"]) {
                return line["params"]["data"].clone();
            }
        }
        panic!("no matching event");
    }

    fn exec(&mut self, argv: &[&str]) -> Value {
        self.call("run.exec", json!({"argv": argv})).unwrap()["run"].clone()
    }

    fn wait_for_end(&mut self, id: &str) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let shown = self.call("run.show", json!({"run": id})).unwrap();
            if !matches!(shown["run"]["status"].as_str().unwrap(), "queued" | "running") {
                return shown;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("run {id} did not end");
    }

    fn texts(&mut self, id: &str) -> Vec<(String, String)> {
        let logs = self.call("run.logs", json!({"run": id})).unwrap();
        logs["lines"].as_array().unwrap().iter().map(|l| (l["stream"].as_str().unwrap().to_owned(), l["text"].as_str().unwrap().to_owned())).collect()
    }
}

fn kind(error: &Value) -> &str {
    error["data"]["kind"].as_str().unwrap()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn old_run(id: &str, kind: &str, status: Status, at: i64, session: Option<&str>) -> Run {
    Run {
        id: id.into(),
        machine: "local".into(),
        kind: kind.into(),
        title: format!("old {id}"),
        status,
        links: Links { session_id: session.map(Into::into), ..Links::default() },
        error: None,
        created_at: Timestamp(at),
        started_at: Some(Timestamp(at)),
        ended_at: None,
        tags: Vec::new(),
    }
}

#[test]
fn a_failing_command_keeps_both_streams_in_order_and_sends_log_events_while_it_runs() {
    let h = Harness::start();
    let mut conn = h.conn();
    let mut sub = h.conn();
    let reply = sub.call("events.subscribe", json!({"topics": ["runs"]})).unwrap();
    assert_eq!(reply["snapshot"]["runs"], json!([]));
    assert!(reply["snapshot"].get("tasks").is_none());

    // The pauses keep the two pipes' lines in the order they were written.
    let script = "echo out1; sleep 0.2; echo err1 >&2; sleep 0.2; echo out2; sleep 1; echo last; exit 3";
    let run = conn.exec(&["sh", "-c", script]);
    let id = run["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("local/r-"), "{id}");
    assert_eq!((run["kind"].as_str(), run["machine"].as_str(), run["status"].as_str()), (Some("command"), Some("local"), Some("running")));
    assert_eq!(run["title"], format!("sh -c {script}"));

    let created = sub.event_until(|kind, _| kind == "run.created");
    assert_eq!(created["run"]["id"], id.as_str());
    let first = sub.event_until(|kind, data| kind == "run.log" && data["lines"].as_array().unwrap().iter().any(|l| l["text"] == "out1"));
    assert_eq!(first["run_id"], id.as_str());
    let while_running = conn.call("run.show", json!({"run": id})).unwrap();
    assert_eq!(while_running["run"]["status"], "running", "the first lines arrive before the command ends");

    let ended = sub.event_until(|kind, data| kind == "run.updated" && data["run"]["status"] == "failed");
    assert_eq!(ended["run"]["error"], "the command exited with code 3");
    assert_eq!(ended["steps"][0]["exit_code"], 3);

    let shown = conn.call("run.show", json!({"run": id})).unwrap();
    assert_eq!(shown["run"]["status"], "failed");
    assert_eq!(shown["steps"].as_array().unwrap().len(), 1);
    assert_eq!((shown["steps"][0]["status"].as_str(), shown["steps"][0]["exit_code"].as_i64()), (Some("failed"), Some(3)));
    assert_eq!(shown["steps"][0]["command"], json!(["sh", "-c", script]));
    assert!(shown["run"]["started_at"].is_string() && shown["run"]["ended_at"].is_string());

    let texts: Vec<(String, String)> = conn.texts(&id);
    let line = |stream: &str, text: &str| (stream.to_owned(), text.to_owned());
    assert_eq!(
        texts,
        [
            line("stdout", "out1"),
            line("stderr", "err1"),
            line("stdout", "out2"),
            line("stdout", "last"),
            line("system", "exited with code 3"),
            line("system", "the run failed: the command exited with code 3"),
        ]
    );
    let logs = conn.call("run.logs", json!({"run": id})).unwrap();
    let ids: Vec<i64> = logs["lines"].as_array().unwrap().iter().map(|l| l["id"].as_i64().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert_eq!((logs["finished"].as_bool(), logs["next"].as_i64()), (Some(true), ids.last().copied()));

    let tail = conn.call("run.logs", json!({"run": id, "after": ids[3]})).unwrap();
    assert_eq!(tail["lines"].as_array().unwrap().len(), 2);
    let page = conn.call("run.logs", json!({"run": id, "limit": 2})).unwrap();
    assert_eq!((page["lines"].as_array().unwrap().len(), page["finished"].as_bool(), page["next"].as_i64()), (2, Some(false), Some(ids[1])));
    let empty = conn.call("run.logs", json!({"run": id, "after": ids[5]})).unwrap();
    assert_eq!((empty["lines"].as_array().unwrap().len(), empty["next"].as_i64(), empty["finished"].as_bool()), (0, Some(ids[5]), Some(true)));

    let events_after = conn.call("events.subscribe", json!({"topics": ["runs"]})).unwrap();
    assert_eq!(events_after["snapshot"]["runs"], json!([]), "an ended run is not in the snapshot");
}

#[test]
fn a_command_ends_when_another_process_keeps_its_pipes_open() {
    let h = Harness::start();
    let mut conn = h.conn();
    // The background `sleep` inherits both pipes and outlives the shell, as a process that started in the same
    // instant as the pipe can on macOS.
    let started = Instant::now();
    let run = conn.exec(&["sh", "-c", "echo before; echo oops >&2; sleep 4 &"]);
    let shown = conn.wait_for_end(run["id"].as_str().unwrap());
    assert!(started.elapsed() < Duration::from_secs(3), "the run waited for the pipes: {:?}", started.elapsed());
    assert_eq!(shown["run"]["status"], "succeeded");
    let texts = conn.texts(run["id"].as_str().unwrap());
    assert!(texts.contains(&("stdout".to_owned(), "before".to_owned())) && texts.contains(&("stderr".to_owned(), "oops".to_owned())), "{texts:?}");
}

#[test]
fn cancel_ends_a_run_quickly_and_kills_the_whole_process_group() {
    let h = Harness::start();
    let mut conn = h.conn();
    let run = conn.exec(&["sh", "-c", "sleep 30 & echo $!; wait"]);
    let id = run["id"].as_str().unwrap().to_owned();

    let deadline = Instant::now() + TIMEOUT;
    let child_pid = loop {
        if let Some((_, text)) = conn.texts(&id).first() {
            break text.parse::<i32>().unwrap();
        }
        assert!(Instant::now() < deadline, "the command printed no pid");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(alive(child_pid));

    let mut sub = h.conn();
    let reply = sub.call("events.subscribe", json!({"topics": ["runs"]})).unwrap();
    assert_eq!(reply["snapshot"]["runs"][0]["run"]["id"], id.as_str());
    assert_eq!(reply["snapshot"]["runs"][0]["steps"][0]["status"], "running");

    let started = Instant::now();
    let answered = conn.call("run.cancel", json!({"run": id})).unwrap();
    assert_eq!(answered["run"]["id"], id.as_str());
    let ended = conn.wait_for_end(&id);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(ended["run"]["status"], "cancelled");
    assert_eq!(ended["steps"][0]["status"], "cancelled");
    let texts = conn.texts(&id);
    assert!(texts.iter().any(|(stream, text)| stream == "system" && text.contains("cancelled")), "{texts:?}");

    let gone = Instant::now() + TIMEOUT;
    while alive(child_pid) {
        assert!(Instant::now() < gone, "the background process is still there");
        std::thread::sleep(Duration::from_millis(20));
    }
    sub.event_until(|kind, data| kind == "run.updated" && data["run"]["status"] == "cancelled");

    assert_eq!(kind(&conn.call("run.cancel", json!({"run": id})).unwrap_err()), "conflict");
    assert_eq!(kind(&conn.call("run.cancel", json!({"run": "r-nope"})).unwrap_err()), "not_found");
}

#[test]
fn stopping_the_daemon_cancels_its_runs_and_ends_their_processes() {
    let h = Harness::start();
    let mut conn = h.conn();
    let run = conn.exec(&["sh", "-c", "sleep 30 & echo $!; wait"]);
    let id = run["id"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + TIMEOUT;
    let child_pid = loop {
        if let Some((_, text)) = conn.texts(&id).first() {
            break text.parse::<i32>().unwrap();
        }
        assert!(Instant::now() < deadline, "the command printed no pid");
        std::thread::sleep(Duration::from_millis(20));
    };

    h.daemon.stop();
    assert!(!alive(child_pid), "stop ends the run's processes before it returns");
    let store = RunStore::open(&h.paths.data_home.join("runs.db")).unwrap();
    assert_eq!(store.get_run(id.strip_prefix("local/").unwrap_or(&id)).unwrap().status, Status::Cancelled);
}

#[test]
fn retry_starts_a_new_run_with_the_same_command_in_the_same_folder() {
    let h = Harness::start();
    let mut conn = h.conn();
    let folder = tempfile::tempdir().unwrap();
    let physical = folder.path().canonicalize().unwrap();
    let run = conn.call("run.exec", json!({"title": "where", "argv": ["sh", "-c", "pwd; exit 1"], "cwd": folder.path()})).unwrap()["run"].clone();
    let id = run["id"].as_str().unwrap().to_owned();
    assert_eq!(run["title"], "where");
    conn.wait_for_end(&id);

    let retried = conn.call("run.retry", json!({"run": id})).unwrap()["run"].clone();
    let new_id = retried["id"].as_str().unwrap().to_owned();
    assert_ne!(new_id, id);
    assert_eq!(retried["links"]["retry_of"], id.as_str());
    assert_eq!((retried["kind"].as_str(), retried["title"].as_str()), (Some("command"), Some("where")));
    let ended = conn.wait_for_end(&new_id);
    assert_eq!(
        (ended["run"]["status"].as_str(), ended["steps"][0]["command"].clone(), ended["steps"][0]["cwd"].as_str()),
        (Some("failed"), json!(["sh", "-c", "pwd; exit 1"]), folder.path().to_str())
    );
    let printed = &conn.texts(&new_id)[0];
    assert_eq!(Path::new(&printed.1).canonicalize().unwrap(), physical);

    let old = conn.call("run.show", json!({"run": id})).unwrap();
    assert!(old["run"]["links"].get("retry_of").is_none(), "the old run stays as it was");
    let listed = conn.call("run.list", json!({})).unwrap();
    assert_eq!(listed["runs"].as_array().unwrap().len(), 2);

    let slow = conn.exec(&["sleep", "30"]);
    let slow_id = slow["id"].as_str().unwrap();
    assert_eq!(kind(&conn.call("run.retry", json!({"run": slow_id})).unwrap_err()), "conflict");
    conn.call("run.cancel", json!({"run": slow_id})).unwrap();
    conn.wait_for_end(slow_id);
}

#[test]
fn a_command_that_cannot_start_fails_the_run_with_the_reason() {
    let h = Harness::start();
    let mut conn = h.conn();
    let run = conn.exec(&["/no/such/program", "x"]);
    let ended = conn.wait_for_end(run["id"].as_str().unwrap());
    assert_eq!(ended["run"]["status"], "failed");
    assert!(ended["run"]["error"].as_str().unwrap().starts_with("cannot start /no/such/program"), "{ended}");
    assert_eq!(ended["steps"][0]["exit_code"], Value::Null);
}

#[test]
fn runs_left_running_by_an_earlier_daemon_are_failed_and_kinds_without_a_producer_do_not_retry() {
    let h = Harness::start_with(|store| {
        store.insert_run(&old_run("r-left", "session.recycle", Status::Running, 1, Some("s-1"))).unwrap();
        store
            .save_step(&Step {
                run_id: "r-left".into(),
                idx: 0,
                title: "clone".into(),
                command: None,
                cwd: None,
                env: Default::default(),
                status: StepStatus::Running,
                exit_code: None,
                started_at: Some(Timestamp(1)),
                ended_at: None,
            })
            .unwrap();
        let mut done = old_run("r-done", "session.create", Status::Succeeded, 2, Some("s-1"));
        done.ended_at = Some(Timestamp(3));
        store.insert_run(&done).unwrap();
        store.insert_run(&old_run("r-other", "command", Status::Queued, 3, Some("s-2"))).unwrap();
    });
    let mut conn = h.conn();

    let shown = conn.call("run.show", json!({"run": "r-left"})).unwrap();
    assert_eq!((shown["run"]["status"].as_str(), shown["run"]["error"].as_str()), (Some("failed"), Some("the daemon restarted")));
    assert_eq!(shown["steps"][0]["status"], "failed");
    assert_eq!(conn.texts("r-left"), [("system".to_owned(), "the daemon restarted".to_owned())]);
    assert_eq!(conn.call("run.show", json!({"run": "r-done"})).unwrap()["run"]["status"], "succeeded");
    assert_eq!(conn.call("run.show", json!({"run": "r-other"})).unwrap()["run"]["status"], "failed");

    let error = conn.call("run.retry", json!({"run": "r-left"})).unwrap_err();
    assert_eq!(kind(&error), "invalid");
    assert!(error["message"].as_str().unwrap().contains("session.recycle"), "{error}");

    let sub_reply = h.conn().call("events.subscribe", json!({})).unwrap();
    assert_eq!(sub_reply["snapshot"]["runs"], json!([]));
}

#[test]
fn run_list_filters_by_session_kind_status_and_machine() {
    let h = Harness::start_with(|store| {
        let mut a = old_run("r-a", "session.create", Status::Succeeded, 1, Some("s-1"));
        a.ended_at = Some(Timestamp(2));
        let mut b = old_run("r-b", "session.recycle", Status::Failed, 3, Some("s-1"));
        b.ended_at = Some(Timestamp(4));
        let mut c = old_run("r-c", "session.create", Status::Succeeded, 5, Some("s-2"));
        c.ended_at = Some(Timestamp(6));
        for run in [&a, &b, &c] {
            store.insert_run(run).unwrap();
        }
    });
    let mut conn = h.conn();
    let ok = conn.exec(&["true"]);
    let bad = conn.exec(&["false"]);
    conn.wait_for_end(ok["id"].as_str().unwrap());
    conn.wait_for_end(bad["id"].as_str().unwrap());

    let ids = |conn: &mut Conn, filter: Value| -> Vec<String> { conn.call("run.list", filter).unwrap()["runs"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect() };
    assert_eq!(ids(&mut conn, json!({})).len(), 5);
    assert_eq!(ids(&mut conn, json!({"session": "s-1"})), ["local/r-b", "local/r-a"]);
    assert_eq!(ids(&mut conn, json!({"kind": "session.create"})), ["local/r-c", "local/r-a"]);
    assert_eq!(ids(&mut conn, json!({"status": "failed"})).len(), 2);
    assert_eq!(ids(&mut conn, json!({"status": "succeeded", "kind": "command"})), [ok["id"].as_str().unwrap()]);
    assert_eq!(conn.call("run.list", json!({"machine": "box"})).unwrap_err()["data"]["kind"], "not_found", "a machine core does not list is not an empty list");
    assert_eq!(ids(&mut conn, json!({"machine": "local"})).len(), 5);
    assert_eq!(ids(&mut conn, json!({"machine": "local", "kind": "command"})).len(), 2);
    assert_eq!(ids(&mut conn, json!({"limit": 2})).len(), 2);
    assert_eq!(ids(&mut conn, json!({"session": "s-9"})), Vec::<String>::new());
}

#[test]
fn bad_input_is_refused_before_any_work() {
    let h = Harness::start();
    let mut conn = h.conn();
    assert_eq!(kind(&conn.call("run.exec", json!({"argv": []})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("run.exec", json!({"argv": ["ls"], "machine": "box"})).unwrap_err()), "unavailable");
    assert_eq!(kind(&conn.call("run.show", json!({"run": "r-nope"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("run.logs", json!({"run": "r-nope"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("run.logs", json!({"run": "r-nope", "limit": 0})).unwrap_err()), "invalid");
    assert_eq!(kind(&conn.call("run.retry", json!({"run": "r-nope"})).unwrap_err()), "not_found");
    assert_eq!(kind(&conn.call("run.list", json!({"status": "done"})).unwrap_err()), "invalid_params");
    assert_eq!(conn.call("run.list", json!({})).unwrap()["runs"], json!([]));
}
