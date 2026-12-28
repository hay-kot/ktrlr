//! Push notifications to a phone: what the daemon sends to its relay, and when.

mod common;
mod push_relay;
// The real relay's test support: a fake Apple and a signing key made for the run.
#[path = "../../cloud-server/tests/push_support/mod.rs"]
mod push_support;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{Conn, socket_tempdir};
use ktrlr_daemon::{Daemon, DaemonOptions, HcOutput, MachineCatalog};
use ktrlr_proto::Paths;
use push_relay::{Clock, Core, Relay, key};
use serde_json::{Value, json};
use test_support::wait_for as wait_until;

const SESSION: &str = "s-push0001";
const HANDLE: &str = "handle-SECRET-7f3a";

struct NoMachines;

impl MachineCatalog for NoMachines {
    fn hc(&self, _: &[&str], _: Option<&[u8]>, _: Duration) -> std::io::Result<HcOutput> {
        Ok(HcOutput { code: 0, stdout: r#"{"machines":[]}"#.into(), stderr: String::new() })
    }
}

struct Harness {
    _dir: common::Home,
    paths: Paths,
    daemon: Daemon,
    core: Arc<Core>,
    clock: Clock,
    relay: Relay,
    config: Conn,
}

impl Harness {
    fn start() -> Harness {
        let relay = Relay::start();
        let url = relay.url.clone();
        Harness::with_relay(relay, &url)
    }

    fn with_relay(relay: Relay, url: &str) -> Harness {
        let dir = socket_tempdir("kp");
        let paths = Paths::under(dir.path());
        for folder in [&paths.run_dir, &paths.data_home, &paths.config_home] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(paths.config_home.join("daemon.json"), json!({"push": {"relay": url}}).to_string()).unwrap();
        let mut store = sessions::SessionStore::open(&paths.data_home.join("sessions.db")).unwrap();
        let folder = dir.path().to_string_lossy().into_owned();
        let session = sessions::new_session(SESSION.into(), "Fix login".into(), folder, String::new(), false, Default::default(), sessions::Timestamp::now());
        store.save(&session).unwrap();
        drop(store);

        let core = Arc::new(Core::default());
        core.agent("t1", SESSION);
        core.agent("box/t7", SESSION);
        let clock = Clock::default();
        let mut options = DaemonOptions::new(paths.clone());
        options.built_in_plugin = false;
        options.terminals = Some(core.clone());
        options.machines = Some(Arc::new(NoMachines));
        options.push_clock = Some(clock.reader());
        options.claude_config_dir = Some(paths.data_home.join("claude"));
        options.codex_home = Some(paths.data_home.join("codex"));
        options.pi_sessions_dir = Some(paths.data_home.join("pi"));
        options.gh_program = paths.data_home.join("fake-gh");
        options.curl_program = paths.data_home.join("fake-curl");
        options.local_bin = paths.data_home.join("local-bin");
        let daemon = Daemon::open(options).unwrap();
        common::serve(&daemon, &paths);
        wait_until("the daemon to watch core", || core.watched());
        let mut config = Conn::greeted(&paths.socket);
        config.call("events.subscribe", json!({"topics": ["config"]})).unwrap();
        Harness { _dir: dir, paths, daemon, core, clock, relay, config }
    }

    fn conn(&self) -> Conn {
        Conn::greeted(&self.paths.socket)
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.conn().call(method, params).unwrap()
    }

    fn register(&self, device: &str, show_question: bool) -> Value {
        let relay = self.call("push.list", json!({}))["relay"].clone();
        self.call("push.register", json!({"device": device, "name": "Phone", "handle": HANDLE, "relay": relay, "key": key(), "show_question": show_question}))
    }

    fn configure(&mut self, text: &str) -> String {
        std::fs::write(self.paths.config_home.join("daemon.json"), text).unwrap();
        let mut kind = String::new();
        self.config.event_matching(|found, _| {
            found.clone_into(&mut kind);
            found == "config.changed" || found == "config.invalid"
        });
        kind
    }

    fn rows(&self) -> Vec<Value> {
        let listed = self.call("notification.list", json!({}));
        listed["notifications"].as_array().unwrap().iter().filter(|row| row["level"] == "needs").cloned().collect()
    }

    fn wait_rows(&self, count: usize) -> Vec<Value> {
        wait_until(&format!("{count} needs rows"), || self.rows().len() >= count);
        self.rows()
    }

    /// Lets the sender finish everything it can do at the clock's time.
    fn settle(&self) {
        self.daemon.tick_push();
        wait_until("the push sender to settle", || self.daemon.push_settled());
    }

    fn advance(&self, ms: i64) {
        self.clock.advance(ms);
        self.settle();
    }

    fn sent(&self) -> usize {
        self.relay.sends().len()
    }

    fn blocked(&self, terminal: &str, rows: usize) {
        self.core.status(terminal, "working");
        self.core.status(terminal, "blocked");
        self.wait_rows(rows);
        self.settle();
    }

    fn input(&self) {
        self.call("input.active", json!({"app": "app-a", "sessions": []}));
    }

    fn mark_read(&self) {
        let ids: Vec<Value> = self.rows().iter().map(|row| row["id"].clone()).collect();
        self.call("notification.read", json!({"ids": ids}));
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.relay.release();
        self.daemon.stop();
        self.core.close();
    }
}

#[test]
fn a_blocked_terminal_agent_sends_one_sealed_note_at_once_when_no_one_is_at_a_desktop() {
    let h = Harness::start();
    h.register("d1", false);
    h.blocked("t1", 1);

    let rows = h.rows();
    assert_eq!((rows.len(), h.sent()), (1, 1));
    assert_eq!(
        h.relay.notes()[0],
        json!({"v": 1, "title": "Fix login", "body": "Needs you", "machine": "local", "session": SESSION, "agent": "claude", "terminal": "t1", "notification": rows[0]["id"], "listed": true})
    );
    let send = &h.relay.sends()[0];
    assert_eq!((send["handle"].as_str(), send["badge"].as_u64(), send["collapse_id"].as_str().unwrap().len()), (Some(HANDLE), Some(1), 64));

    // The same agent asking again replaces the note on the phone.
    h.blocked("t1", 2);
    assert_eq!(h.relay.sends()[1]["collapse_id"], h.relay.sends()[0]["collapse_id"]);
}

#[test]
fn a_blocked_agent_in_a_terminal_of_a_linked_machine_sends_one_note() {
    let h = Harness::start();
    h.register("d1", false);
    h.blocked("box/t7", 1);

    assert_eq!((h.rows().len(), h.sent()), (1, 1));
    let note = &h.relay.notes()[0];
    assert_eq!((note["machine"].as_str(), note["terminal"].as_str()), (Some("box"), Some("t7")), "{note}");
}

#[test]
fn an_ask_sends_one_note_and_only_a_phone_that_shows_questions_gets_its_text() {
    let h = Harness::start();
    h.register("quiet", false);
    h.register("shown", true);
    h.call("ask.create", json!({"session": SESSION, "question": "Which store?", "options": [{"label": "A"}, {"label": "B"}], "wait": 0}));
    h.wait_rows(1);
    h.settle();

    assert_eq!((h.rows().len(), h.sent()), (1, 2));
    let mut bodies: Vec<String> = h.relay.notes().iter().map(|note| note["body"].as_str().unwrap().to_owned()).collect();
    bodies.sort();
    assert_eq!(bodies, ["Needs you", "Which store?"]);
    assert!(h.relay.notes().iter().all(|note| note["title"] == "Fix login"));
}

#[test]
fn a_note_about_a_workflows_item_says_its_markdown_body_in_plain_words() {
    let h = Harness::start();
    h.register("shown", true);
    let listing = h.paths.data_home.join("list.json");
    let listed = |items: Value| std::fs::write(&listing, items.to_string()).unwrap();
    listed(json!([]));
    let folder = h.paths.config_home.join("plugins/personal/personal/workflows");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(h.paths.config_home.join("plugins.json"), json!({"plugins": {"personal": {"jobs": {"workflow:personal:disk": true}}}}).to_string()).unwrap();
    let command = json!(format!("cat '{}'", listing.display()));
    let nodes = format!("  - {{ id: disk, type: exec, timeout: 5s, command: {command} }}\n  - {{ id: ping, type: notify, body: \"{{{{ body }}}}\", level: needs }}\n");
    std::fs::write(folder.join("disk.yaml"), format!("name: Disk\nnodes:\n{nodes}wires:\n  - {{ from: disk, to: ping }}\n")).unwrap();
    wait_until("the first poll, which only records", || h.call("workflow.list", json!({}))["sources"].as_array().unwrap().iter().any(|row| row["kind"] == "exec" && !row["last_poll_at"].is_null()));

    listed(json!([{"id": "d1", "title": "Disk full", "body": "**212 GB** in `/srv/my_backup`, see [the log](https://example.com/log)"}]));
    h.call("workflow.refresh", json!({}));
    h.wait_rows(1);
    h.settle();
    assert_eq!(h.relay.notes()[0]["body"], "212 GB in /srv/my_backup, see the log", "{:?}", h.relay.notes());
}

#[test]
fn a_note_waits_until_two_minutes_pass_with_no_desktop_input() {
    let h = Harness::start();
    h.register("d1", false);
    h.input();
    h.blocked("t1", 1);
    assert_eq!(h.sent(), 0);
    h.advance(119_000);
    assert_eq!(h.sent(), 0);
    h.input();
    h.advance(119_000);
    assert_eq!(h.sent(), 0, "new input starts the wait again");
    h.advance(1_000);
    assert_eq!(h.sent(), 1);
}

#[test]
fn a_row_read_while_its_note_waits_sends_nothing() {
    let h = Harness::start();
    h.register("d1", false);
    h.input();
    h.blocked("t1", 1);
    h.mark_read();
    h.advance(200_000);
    assert_eq!(h.sent(), 0);
}

#[test]
fn an_agent_that_stopped_waiting_sends_nothing() {
    let h = Harness::start();
    h.register("d1", false);
    h.input();
    h.blocked("t1", 1);
    h.core.status("t1", "working");
    // The watch takes changes in order, so once this row is there the answer to t1 was seen.
    h.blocked("box/t7", 2);
    h.advance(200_000);
    assert_eq!((h.sent(), h.relay.notes()[0]["terminal"].as_str()), (1, Some("t7")));
}

#[test]
fn a_send_retries_with_backoff_and_holds_no_lock_while_it_waits() {
    let h = Harness::start();
    h.register("d1", false);
    h.relay.answer_next(503, "push is not set up", None);
    h.relay.answer_next(429, "too many requests", Some(60));
    h.relay.hold();
    h.core.status("t1", "blocked");
    wait_until("the first send", || h.sent() == 1);
    // Ops that need the state lock answer while the relay has not.
    assert_eq!(h.rows().len(), 1);
    assert_eq!(h.call("push.list", json!({}))["phones"].as_array().unwrap().len(), 1);
    h.relay.release();
    h.settle();

    h.advance(4_000);
    assert_eq!(h.sent(), 1);
    h.advance(1_000);
    assert_eq!(h.sent(), 2);
    h.advance(59_000);
    assert_eq!(h.sent(), 2, "Retry-After is the floor");
    h.advance(1_000);
    assert_eq!(h.sent(), 3);
    h.advance(600_000);
    assert_eq!(h.sent(), 3, "the relay took it");
}

#[test]
fn a_send_is_given_up_after_ten_minutes() {
    let h = Harness::start();
    h.register("d1", false);
    for _ in 0..50 {
        h.relay.answer_next(502, "Apple is unreachable", None);
    }
    h.blocked("t1", 1);
    for _ in 0..30 {
        h.advance(30_000);
    }
    let tried = h.sent();
    assert!((5..=12).contains(&tried), "{tried}");
    h.advance(600_000);
    assert_eq!(h.sent(), tried);
}

#[test]
fn a_410_drops_the_phone() {
    let h = Harness::start();
    h.register("d1", false);
    h.relay.answer_next(410, "the token is gone", None);
    h.blocked("t1", 1);
    assert_eq!(h.call("push.list", json!({}))["phones"], json!([]));
    h.blocked("box/t7", 2);
    assert_eq!(h.sent(), 1);
}

#[test]
fn a_refused_handle_marks_the_phone_stale_until_it_registers_again() {
    let h = Harness::start();
    h.register("d1", false);
    h.relay.answer_next(400, "note is too long", None);
    h.blocked("t1", 1);
    assert_eq!(h.call("push.list", json!({}))["phones"][0]["stale"], false, "a 400 says nothing about the handle");

    h.relay.answer_next(422, "handle is not one this server made", None);
    h.blocked("box/t7", 2);
    assert_eq!(h.call("push.list", json!({}))["phones"][0]["stale"], true);
    h.blocked("t1", 3);
    assert_eq!(h.sent(), 2, "nothing goes to a stale phone");

    h.register("d1", false);
    h.blocked("box/t7", 4);
    assert_eq!(h.sent(), 3);
}

#[test]
fn unregister_stops_the_notes_and_a_daemon_with_no_phone_sends_nothing() {
    let h = Harness::start();
    h.blocked("t1", 1);
    h.register("d1", false);
    h.input();
    h.blocked("box/t7", 2);
    assert_eq!(h.call("push.unregister", json!({"device": "d1"})), json!({"machine": "local", "device": "d1", "removed": true}));
    assert_eq!(h.call("push.unregister", json!({"device": "d1"}))["removed"], false);
    h.advance(200_000);
    assert_eq!(h.sent(), 0);
}

#[test]
fn push_test_sends_now_and_answers_what_the_relay_said() {
    let h = Harness::start();
    h.register("d1", false);
    h.input();
    assert_eq!(h.call("push.test", json!({"device": "d1"})), json!({"machine": "local", "device": "d1", "sent": true, "status": 200}));
    assert_eq!(h.relay.notes()[0], json!({"v": 1, "title": "Ktrlr", "body": "Test notification", "machine": "local"}));

    h.relay.answer_next(502, "Apple refused it", None);
    let answer = h.call("push.test", json!({"device": "d1"}));
    assert_eq!((answer["sent"].as_bool(), answer["status"].as_u64(), answer["message"].as_str()), (Some(false), Some(502), Some("Apple refused it")));
    assert_eq!(h.conn().call("push.test", json!({"device": "nope"})).unwrap_err()["data"]["kind"], "not_found");
}

#[test]
fn push_relay_in_daemon_json_reloads_live() {
    let mut h = Harness::start();
    h.register("d1", false);
    let other = Relay::start();

    assert_eq!(h.configure(&json!({"push": {"relay": other.url}}).to_string()), "config.changed");
    let listed = h.call("push.list", json!({}));
    assert_eq!((listed["relay"].as_str(), listed["phones"][0]["stale"].as_bool()), (Some(other.url.as_str()), Some(true)), "registered at another relay");
    h.blocked("t1", 1);
    assert_eq!((h.sent(), other.sends().len()), (0, 0));
    h.register("d1", false);
    h.blocked("box/t7", 2);
    assert_eq!((h.sent(), other.sends().len()), (0, 1));

    assert_eq!(h.configure(r#"{"push": {"relay": "http://relay.example.com/push"}}"#), "config.invalid");
    h.blocked("t1", 3);
    assert_eq!(other.sends().len(), 2, "the last good relay stays");

    assert_eq!(h.configure(r#"{"push": {"relay": ""}}"#), "config.changed");
    assert_eq!(h.call("push.list", json!({}))["relay"], "");
    h.blocked("box/t7", 4);
    assert_eq!(other.sends().len(), 2);
    let test = h.call("push.test", json!({"device": "d1"}));
    assert_eq!(test["sent"], false, "{test}");

    assert_eq!(h.configure("{}"), "config.changed");
    assert_eq!(h.call("push.list", json!({}))["relay"], "https://cloud.ktrlr.app/push");
}

/// Everything this process logs at any level.
fn log() -> Arc<Mutex<Vec<u8>>> {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    struct Into(Arc<Mutex<Vec<u8>>>);
    impl Write for Into {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    LOG.get_or_init(|| {
        let log: Arc<Mutex<Vec<u8>>> = Arc::default();
        let out = Arc::clone(&log);
        let subscriber = tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_writer(move || Into(Arc::clone(&out))).finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        log
    })
    .clone()
}

#[test]
fn no_answer_event_log_or_error_holds_a_key_or_a_handle() {
    let log = log();
    let h = Harness::start();
    let mut events = h.conn();
    events.call("events.subscribe", json!({"topics": ["sessions", "config"]})).unwrap();
    let mut said = vec![h.register("d1", false), h.call("push.list", json!({}))];
    // A relay that echoes what it was sent.
    h.relay.answer_next(502, &format!("cannot send for {HANDLE}"), None);
    said.push(h.call("push.test", json!({"device": "d1"})));
    for (key, relay) in [("not-base64-SECRET", "r"), (key().as_str(), "has space")] {
        said.push(h.conn().call("push.register", json!({"device": "d2", "name": "x", "handle": HANDLE, "relay": relay, "key": key})).unwrap_err());
    }
    h.relay.answer_next(422, &format!("handle {HANDLE} is not one this server made"), None);
    h.blocked("t1", 1);
    said.push(h.call("push.list", json!({})));
    said.push(events.event_matching(|kind, _| kind == "notification.changed" || kind == "session.updated"));

    let said = format!("{said:?}{}", String::from_utf8_lossy(&log.lock().unwrap()));
    assert!(said.contains("was not sent"), "the log was captured");
    for secret in [HANDLE, &key(), "not-base64-SECRET"] {
        assert!(!said.contains(secret), "{secret} leaked: {said}");
    }
}

#[test]
fn a_note_reaches_apple_through_the_real_relay_and_opens_on_the_phone() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let data = tempfile::tempdir().unwrap();
    let signing = push_support::TestKey::new();
    for key_file in ["PRODKEY123.p8", "SANDKEY123.p8"] {
        std::fs::write(data.path().join(key_file), &signing.pem).unwrap();
    }
    push_support::write_config(data.path(), Some(push_support::both_environments()));
    let apple = runtime.block_on(push_support::FakeApple::start());
    let apns = push_support::Clock::new().apns(&apple);
    let server = runtime.block_on(ktrlr_cloud_server::Server::start_with_apns(data.path(), None, Default::default(), apns)).unwrap();
    let phone = push_support::Hub::new(&server);
    let handle = runtime.block_on(phone.handle(push_support::TOKEN, "sandbox"));

    let relay = format!("http://{}/push", server.local_addr());
    let h = Harness::with_relay(Relay::start(), &relay);
    h.call("push.register", json!({"device": "d1", "name": "Phone", "handle": handle, "relay": relay, "key": key()}));
    h.blocked("t1", 1);
    wait_until("Apple to get the note", || !apple.seen().is_empty());

    let pushed = &apple.seen()[0];
    assert!(pushed.path.ends_with(push_support::TOKEN), "{}", pushed.path);
    let payload: Value = serde_json::from_slice(&pushed.body).unwrap();
    let note = push_relay::open(payload["note"].as_str().unwrap());
    assert_eq!(
        note,
        json!({"v": 1, "title": "Fix login", "body": "Needs you", "machine": "local", "session": SESSION, "agent": "claude", "terminal": "t1", "notification": h.rows()[0]["id"], "listed": true})
    );
    assert_eq!(payload["aps"]["badge"], 1);
}

#[test]
fn two_asks_outside_a_session_each_send_their_note() {
    let h = Harness::start();
    h.register("d1", true);
    let ask = |question: &str| h.call("ask.create", json!({"question": question, "options": [{"label": "A"}, {"label": "B"}], "wait": 0}));
    ask("Which store?");
    ask("Delete the old index?");
    h.wait_rows(2);
    h.settle();

    let sends = h.relay.sends();
    assert_eq!((sends.len(), sends[1]["badge"].as_u64()), (2, Some(2)));
    assert_ne!(sends[0]["collapse_id"], sends[1]["collapse_id"], "the second question must not replace the first on the phone");
}

#[test]
fn two_asks_outside_a_session_both_send_after_the_wait_for_the_desktop() {
    let h = Harness::start();
    h.register("d1", true);
    h.input();
    for question in ["Which store?", "Delete the old index?"] {
        h.call("ask.create", json!({"question": question, "options": [{"label": "A"}, {"label": "B"}], "wait": 0}));
    }
    h.wait_rows(2);
    h.settle();
    assert_eq!(h.sent(), 0);
    h.advance(121_000);
    assert_eq!(h.sent(), 2);
}

#[test]
fn the_badge_counts_each_agent_that_still_waits_once() {
    let h = Harness::start();
    h.register("d1", false);
    let badge = || h.relay.sends().last().unwrap()["badge"].as_u64();
    h.blocked("t1", 1);
    h.blocked("t1", 2);
    assert_eq!(badge(), Some(1), "two rows of one agent");

    // The person answers it at the computer, where no app shows it, so its rows stay unread.
    h.core.status("t1", "working");
    h.blocked("box/t7", 3);
    assert_eq!(badge(), Some(1), "only box/t7 waits");
    h.blocked("t1", 4);
    assert_eq!(badge(), Some(2));
}

#[test]
fn a_collapse_id_differs_per_phone_and_is_no_plain_hash_of_the_title() {
    let h = Harness::start();
    h.register("d1", false);
    h.call("push.register", json!({"device": "d2", "name": "Other", "handle": "other-handle", "relay": h.relay.url, "key": STANDARD.encode([9u8; 32]), "show_question": false}));
    for _ in 0..2 {
        h.call("notification.raise", json!({"title": "Disk almost full", "level": "needs", "source": "backup"}));
        h.settle();
    }

    let sends = h.relay.sends();
    let ids = |handle: &str| sends.iter().filter(|send| send["handle"] == handle).map(|send| send["collapse_id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let (one, other) = (ids(HANDLE), ids("other-handle"));
    assert_eq!((one.len(), other.len()), (2, 2));
    assert_eq!((&one[0], &other[0]), (&one[1], &other[1]), "a repeat replaces the note on each phone");
    assert_ne!(one[0], other[0], "keyed with each phone's own key");
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, b"local\n\n\n\n\nbackup\nDisk almost full");
    let guessed: String = digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
    assert_ne!(one[0], guessed, "who sees the id cannot test a guessed title");
}

#[test]
fn the_history_says_which_unread_rows_no_longer_wait() {
    let h = Harness::start();
    let settled = || h.call("notification.list", json!({"unread": true}))["settled"].clone();
    h.blocked("t1", 1);
    h.call("notification.raise", json!({"title": "Look at it", "level": "needs", "session": SESSION, "terminal": "t1"}));
    assert_eq!(settled(), Value::Null, "both wait");
    let agent = h.rows().iter().find(|row| row["event"] == "needs_you").unwrap()["id"].clone();
    h.core.status("t1", "working");
    wait_until("the agent's row to settle", || settled() == json!([agent]));
    assert_eq!(h.rows().iter().filter(|row| row["read_at"].is_null()).count(), 2, "the history keeps both unread");
}

#[test]
fn a_note_says_whether_needs_you_lists_what_it_is_about() {
    let h = Harness::start();
    h.register("d1", false);
    h.call("notification.raise", json!({"title": "Look at it", "level": "needs", "session": SESSION, "agent": "claude"}));
    h.call("ask.create", json!({"session": SESSION, "question": "Which store?", "options": [{"label": "A"}, {"label": "B"}], "wait": 0}));
    h.wait_rows(2);
    h.settle();
    assert_eq!(h.relay.notes().iter().map(|note| note["listed"] == true).collect::<Vec<_>>(), [false, true]);
}
