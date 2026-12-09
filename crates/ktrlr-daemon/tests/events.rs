use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::thread::JoinHandle;
use std::time::Duration;

use ktrlr_daemon::{Daemon, DaemonOptions, Listener, Stream};
use ktrlr_proto::{GENERATION, Paths};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(5);

struct Harness {
    _dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
    server: Option<JoinHandle<anyhow::Result<()>>>,
}

impl Harness {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    fn start_with(tune: impl FnOnce(&mut DaemonOptions)) -> Self {
        // /tmp keeps the socket path under sun_path's limit; Windows' temp folder is short enough.
        let tmp = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
        let dir = tempfile::Builder::new().prefix("kd").tempdir_in(tmp).unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        // The Drive watch starts on a thread of its own at no set time, and it publishes drive.changed when it makes the
        // `shared` project and whenever macOS reports the new folders, even ones made before the watch began. Those events
        // take seqs between a test's own events. No test here is about Drive, so the root is a folder whose parent is
        // missing: the daemon neither makes nor watches it, and publishes nothing for Drive.
        std::fs::create_dir_all(&paths.config_home).unwrap();
        let unwatched = dir.path().join("no-such-parent/drive");
        std::fs::write(paths.config_home.join("daemon.json"), json!({"drive": {"root": unwatched}}).to_string()).unwrap();
        let mut options = DaemonOptions::new(paths.clone());
        tune(&mut options);
        let daemon = Daemon::open(options).unwrap();
        let listener = Listener::bind(&paths.socket).unwrap();
        let serving = daemon.clone();
        let server = Some(std::thread::spawn(move || serving.serve(listener)));
        Harness { _dir: dir, paths, daemon, server }
    }

    fn connect(&self) -> Conn {
        let stream = Stream::connect(&self.paths.socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        Conn { reader: BufReader::new(stream.try_clone().unwrap()), stream, next_id: 0 }
    }

    fn greeted(&self, caller: Option<&str>) -> Conn {
        let mut conn = self.connect();
        let mut params = json!({"generation": GENERATION});
        if let Some(caller) = caller {
            params["caller"] = json!(caller);
        }
        conn.call("hello", params).unwrap();
        conn
    }

    fn join(&mut self) {
        self.server.take().unwrap().join().unwrap().unwrap();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.daemon.stop();
    }
}

struct Conn {
    stream: Stream,
    reader: BufReader<Stream>,
    next_id: u64,
}

impl Conn {
    fn send(&mut self, value: &Value) {
        writeln!(self.stream, "{value}").unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("a line before the read timeout");
        assert!(n > 0, "the connection closed");
        serde_json::from_str(&line).unwrap()
    }

    fn at_eof(&mut self) -> bool {
        let mut line = String::new();
        matches!(self.reader.read_line(&mut line), Ok(0))
    }

    /// The `result`, or the `error` object as `Err`.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut reply = self.read();
        assert_eq!(reply["id"], json!(id));
        match reply.get_mut("error") {
            Some(error) => Err(error.take()),
            None => Ok(reply["result"].take()),
        }
    }

    /// Every line up to the one that shows the task `end` was created: its `task.created` event, or a `missed` snapshot that holds it.
    /// Events arrive in order, so a test writes `end` last and knows it has seen everything before it, however slow the daemon is.
    fn lines_until_created(&mut self, end: &str) -> Vec<Value> {
        let mut lines = Vec::new();
        loop {
            let line = self.read();
            let params = &line["params"];
            let last = match line["method"].as_str() {
                Some("event") => params["type"] == "task.created" && params["data"]["id"] == end,
                Some("missed") => params["snapshot"]["tasks"].as_array().is_some_and(|tasks| tasks.iter().any(|task| task["id"] == end)),
                _ => false,
            };
            lines.push(line);
            if last {
                return lines;
            }
        }
    }

    fn event(&mut self) -> (u64, String, Value) {
        let line = self.read();
        assert_eq!(line["method"], "event", "{line}");
        let params = &line["params"];
        (params["seq"].as_u64().unwrap(), params["type"].as_str().unwrap().to_string(), params["data"].clone())
    }
}

fn id_of(value: &Value) -> String {
    value["id"].as_str().unwrap().to_string()
}

#[test]
fn hello_lists_every_method_and_the_features() {
    let h = Harness::start();
    let mut conn = h.connect();
    let hello = conn.call("hello", json!({})).unwrap();
    assert_eq!(hello["generation"], GENERATION);
    assert_eq!(hello["features"], json!(["events", "inbox", "kv", "memories", "plugins", "reviews", "runs", "sessions", "tags", "tasks", "terminals"]));
    let methods: Vec<&str> = hello["methods"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
    let mut sorted = methods.clone();
    sorted.sort_unstable();
    assert_eq!(methods, sorted);
    for expected in ["hello", "events.subscribe", "daemon.status", "daemon.stop", "task.create", "task.list", "task.show", "task.update", "task.delete", "task.comment", "task.next"] {
        assert!(methods.contains(&expected), "{expected} missing from {methods:?}");
    }
}

#[test]
fn a_call_before_hello_is_an_invalid_request() {
    let h = Harness::start();
    let mut conn = h.connect();
    let error = conn.call("task.list", json!({})).unwrap_err();
    assert_eq!(error["data"]["kind"], "invalid_request");
    conn.call("hello", json!({})).unwrap();
    conn.call("task.list", json!({})).unwrap();
}

#[test]
fn another_generation_is_refused_with_a_hint() {
    let h = Harness::start();
    let mut conn = h.connect();
    let error = conn.call("hello", json!({"generation": 2})).unwrap_err();
    assert_eq!(error["data"]["kind"], "unsupported_generation");
    assert_eq!(error["message"], "protocol generation 2 not supported");
    assert_eq!(error["data"]["hint"], "this daemon speaks generation 1");
    assert_eq!(conn.call("task.list", json!({})).unwrap_err()["data"]["kind"], "invalid_request");
}

#[test]
fn a_parse_error_replies_with_a_null_id_and_the_connection_goes_on() {
    let h = Harness::start();
    let mut conn = h.greeted(None);
    conn.send(&json!("not an object"));
    let reply = conn.read();
    assert_eq!(reply["id"], Value::Null);
    assert_eq!(reply["error"]["data"]["kind"], "invalid_request");
    conn.stream.write_all(b"{oops\n").unwrap();
    assert_eq!(conn.read()["error"]["data"]["kind"], "parse_error");
    conn.send(&json!({"jsonrpc": "2.0", "method": "task.list", "params": {}}));
    assert!(conn.call("task.list", json!({})).is_ok());
}

#[test]
fn unknown_methods_and_status() {
    let h = Harness::start();
    let mut conn = h.greeted(None);
    assert_eq!(conn.call("task.nope", json!({})).unwrap_err()["data"]["kind"], "unknown_method");
    let status = conn.call("daemon.status", json!({})).unwrap();
    assert_eq!(status["pid"], std::process::id());
    assert_eq!(status["socket"], json!(h.paths.socket));
    assert_eq!(status["data_home"], json!(h.paths.data_home));
}

#[test]
fn subscribe_sends_a_snapshot_then_events_from_other_connections_with_consecutive_seq() {
    let mut h = Harness::start();
    let mut writer = h.greeted(None);
    let seed = writer.call("task.create", json!({"title": "seed", "type": "epic"})).unwrap();

    let mut subscriber = h.greeted(None);
    let subscribed = subscriber.call("events.subscribe", json!({"topics": ["tasks"]})).unwrap();
    let ids: Vec<String> = subscribed["snapshot"]["tasks"].as_array().unwrap().iter().map(id_of).collect();
    assert_eq!(ids, [id_of(&seed)]);
    let start = subscribed["seq"].as_u64().unwrap();

    let epic = writer.call("task.create", json!({"title": "epic", "type": "epic"})).unwrap();
    let epic_id = id_of(&epic);
    let a = id_of(&writer.call("task.create", json!({"title": "a", "parent_id": epic_id})).unwrap());
    let b = id_of(&writer.call("task.create", json!({"title": "b", "parent_id": epic_id})).unwrap());
    writer.call("task.comment", json!({"id": a, "message": "hello"})).unwrap();
    writer.call("task.update", json!({"id": epic_id, "status": "done"})).unwrap();
    let end = id_of(&writer.call("task.create", json!({"title": "end", "type": "epic"})).unwrap());

    // Three creates, one comment, then the epic's cascade. Creating a child also updates the epic's
    // blocked flag, so the exact number of task.updated events is the store's business.
    let mut seen = Vec::new();
    let mut last = start;
    for line in subscriber.lines_until_created(&end) {
        assert_eq!(line["method"], "event", "{line}");
        let params = &line["params"];
        let seq = params["seq"].as_u64().unwrap();
        assert_eq!(seq, last + 1, "events must be consecutive");
        last = seq;
        seen.push((params["type"].as_str().unwrap().to_string(), params["data"].clone()));
    }
    seen.pop();
    let mut tally: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (kind, data) in &seen {
        let key = if kind == "task.comment.created" { data["item_id"].clone() } else { data["id"].clone() };
        *tally.entry((kind.clone(), key.as_str().unwrap().to_string())).or_default() += 1;
    }
    for id in [&epic_id, &a, &b] {
        assert_eq!(tally.get(&("task.created".to_string(), id.clone())), Some(&1), "{tally:?}");
    }
    assert_eq!(tally.get(&("task.comment.created".to_string(), a.clone())), Some(&1));
    for id in [&epic_id, &a, &b] {
        assert!(tally.get(&("task.updated".to_string(), id.clone())).copied().unwrap_or(0) >= 1, "{id} not updated: {tally:?}");
    }
    let updated_to_done = seen.iter().filter(|(k, d)| k == "task.updated" && d["status"] == "done").count();
    assert_eq!(updated_to_done, 3);

    writer.call("daemon.stop", json!({})).unwrap();
    h.join();
}

#[test]
fn kv_writes_publish_kv_changed_and_a_no_op_delete_does_not() {
    let mut h = Harness::start();
    let mut writer = h.greeted(None);
    let mut subscriber = h.greeted(None);
    subscriber.call("events.subscribe", json!({"topics": ["kv"]})).unwrap();

    writer.call("kv.set", json!({"ns": "ktrlr.example", "key": "repo:acme/api", "value": "swatch_red"})).unwrap();
    let (_, kind, data) = subscriber.event();
    assert_eq!(kind, "kv.changed");
    assert_eq!(
        (data["machine"].as_str(), data["ns"].as_str(), data["key"].as_str(), data["value"].as_str()),
        (Some("local"), Some("ktrlr.example"), Some("repo:acme/api"), Some("swatch_red")),
        "{data}"
    );

    writer.call("kv.delete", json!({"ns": "ktrlr.example", "key": "repo:none"})).unwrap();
    writer.call("kv.delete", json!({"ns": "ktrlr.example", "key": "repo:acme/api"})).unwrap();
    let (_, kind, data) = subscriber.event();
    assert_eq!((kind.as_str(), data["key"].as_str(), data["value"].clone()), ("kv.changed", Some("repo:acme/api"), Value::Null), "the delete of nothing published nothing: {data}");

    writer.call("daemon.stop", json!({})).unwrap();
    h.join();
}

#[test]
fn a_subscribed_connection_ignores_what_the_client_sends_and_stop_closes_it() {
    let mut h = Harness::start();
    let mut subscriber = h.greeted(None);
    subscriber.call("events.subscribe", json!({"topics": ["tasks"]})).unwrap();
    subscriber.stream.write_all(b"junk\n").unwrap();
    let mut other = h.greeted(None);
    other.call("task.create", json!({"title": "e", "type": "epic"})).unwrap();
    assert_eq!(subscriber.event().1, "task.created");

    other.call("daemon.stop", json!({})).unwrap();
    h.join();
    assert!(subscriber.at_eof());
    assert!(other.at_eof());
}

#[test]
fn an_idle_subscriber_gets_heartbeats() {
    let h = Harness::start_with(|o| o.heartbeat = Duration::from_millis(50));
    let mut subscriber = h.greeted(None);
    let subscribed = subscriber.call("events.subscribe", json!({"topics": ["tasks"]})).unwrap();
    let beat = subscriber.read();
    assert_eq!(beat["method"], "heartbeat", "{beat}");
    assert_eq!(beat["params"]["seq"], subscribed["seq"]);
}

/// Whether the writer thread falls behind a 2-line queue depends on scheduling, so this test checks
/// the stream is consistent either way. The `missed` line itself is pinned by the hub unit tests.
#[test]
fn a_cascade_larger_than_the_queue_leaves_the_subscriber_consistent() {
    let h = Harness::start_with(|o| o.queue_len = 2);
    let mut writer = h.greeted(None);
    let epic = id_of(&writer.call("task.create", json!({"title": "e", "type": "epic"})).unwrap());
    for n in 0..300 {
        writer.call("task.create", json!({"title": format!("t{n}"), "parent_id": epic})).unwrap();
    }
    let mut subscriber = h.greeted(None);
    // Only tasks: the daemon's own background scans send workspace and Drive events, with no id, whenever they finish.
    let subscribed = subscriber.call("events.subscribe", json!({"topics": ["tasks"]})).unwrap();
    assert_eq!(subscribed["snapshot"]["tasks"].as_array().unwrap().len(), 301);
    writer.call("task.update", json!({"id": epic, "status": "done"})).unwrap();
    let end = id_of(&writer.call("task.create", json!({"title": "end", "type": "epic"})).unwrap());

    let mut state: BTreeMap<String, String> = subscribed["snapshot"]["tasks"].as_array().unwrap().iter().map(|t| (id_of(t), t["status"].as_str().unwrap().to_string())).collect();
    let mut floor = subscribed["seq"].as_u64().unwrap();
    for line in subscriber.lines_until_created(&end) {
        match line["method"].as_str().unwrap() {
            "missed" => {
                state = line["params"]["snapshot"]["tasks"].as_array().unwrap().iter().map(|t| (id_of(t), t["status"].as_str().unwrap().to_string())).collect();
                floor = line["params"]["seq"].as_u64().unwrap();
            }
            "event" if line["params"]["seq"].as_u64().unwrap() > floor => {
                let data = &line["params"]["data"];
                state.insert(id_of(data), data["status"].as_str().unwrap().to_string());
            }
            _ => {}
        }
    }
    assert!(state.remove(&end).is_some());
    assert_eq!(state.len(), 301);
    assert!(state.values().all(|status| status == "done"), "{:?}", state.values().filter(|s| *s != "done").count());
}

#[test]
fn props_round_trip_through_the_socket() {
    let h = Harness::start();
    let mut conn = h.greeted(None);
    let epic = conn.call("task.create", json!({"title": "e", "type": "epic", "props": {"acme.priority": 2, "acme.x": "y"}})).unwrap();
    assert_eq!(epic["props"], json!({"acme.priority": 2, "acme.x": "y"}));
    let updated = conn.call("task.update", json!({"id": id_of(&epic), "props": {"acme.x": null, "acme.z": [1]}})).unwrap();
    assert_eq!(updated["props"], json!({"acme.priority": 2, "acme.z": [1]}));
    let shown = conn.call("task.show", json!({"id": id_of(&epic)})).unwrap();
    assert_eq!(shown["task"]["props"], updated["props"]);
}

#[test]
fn the_hello_caller_is_the_assignee() {
    let h = Harness::start();
    let mut conn = h.greeted(Some("sess-1"));
    let epic = conn.call("task.create", json!({"title": "e", "type": "epic", "assign": true})).unwrap();
    assert_eq!(epic["session_id"], "local/sess-1");
    let mut anonymous = h.greeted(None);
    let error = anonymous.call("task.update", json!({"id": id_of(&epic), "assign": true})).unwrap_err();
    assert_eq!(error["data"]["kind"], "invalid");
}

#[test]
fn stop_replies_before_serve_returns() {
    let mut h = Harness::start();
    let mut conn = h.greeted(None);
    assert_eq!(conn.call("daemon.stop", json!({})).unwrap(), json!({}));
    h.join();
}

#[test]
fn an_old_memories_db_fails_alone_and_the_event_stream_still_flows() {
    let h = Harness::start_with(|options| {
        let db = options.paths.data_home.join("memories.db");
        std::fs::create_dir_all(&options.paths.data_home).unwrap();
        drop(memories::MemoryStore::open(&db).unwrap());
        // A 0.1.114 to 0.1.118 store has no `scope` column, and no migration adds it.
        rusqlite::Connection::open(&db).unwrap().execute_batch("ALTER TABLE memories RENAME COLUMN scope TO old_scope").unwrap();
    });
    let mut writer = h.greeted(None);
    let seed = writer.call("task.create", json!({"title": "seed", "type": "epic"})).unwrap();

    let mut subscriber = h.greeted(None);
    let subscribed = subscriber.call("events.subscribe", json!({"topics": ["tasks", "memories"]})).expect("the stream starts without the memories");
    let ids: Vec<String> = subscribed["snapshot"]["tasks"].as_array().unwrap().iter().map(id_of).collect();
    assert_eq!(ids, [id_of(&seed)]);
    assert_eq!(subscribed["snapshot"]["memories"], Value::Null, "{subscribed}");

    let next = writer.call("task.create", json!({"title": "next", "type": "epic"})).unwrap();
    let (_, kind, data) = subscriber.event();
    assert_eq!((kind.as_str(), id_of(&data)), ("task.created", id_of(&next)));

    let error = writer.call("memory.list", json!({})).unwrap_err();
    assert_eq!(error["data"]["kind"], "unavailable", "{error}");
    assert!(error["data"]["hint"].as_str().unwrap().contains("delete memories.db"), "{error}");
}
