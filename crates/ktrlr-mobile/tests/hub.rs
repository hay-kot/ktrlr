//! The hub over a scripted daemon on in-memory pipes. Each test waits on what the listener hears or the daemon is sent, never on
//! a sleep; the two that need time to pass (a dead link) run on a paused clock.

mod support;
use support::heard::{Listened, listener};

use ktrlr_mobile::hub::{Hub, HubOptions, LinkState, read_cache};
use ktrlr_mobile::model::{HubError, Snapshot};
use ktrlr_mobile::needs_you::{Answer, NeedsYouItem, item_answer};
use ktrlr_mobile::transport::{DuplexTransport, LinkFactory};
use ktrlr_proto::{ErrorKind, notification, reply};
use serde_json::{Value, json};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

/// The link factory the hub reconnects through: each open takes the next link the test pushed, and waits when there is none.
struct Links {
    next: tokio::sync::Mutex<mpsc::UnboundedReceiver<io::Result<DuplexTransport>>>,
    /// How often the hub said a link stopped answering.
    unresponsive: Arc<AtomicUsize>,
}

impl LinkFactory for Links {
    fn open(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<ktrlr_mobile::transport::Link>> + Send + '_>> {
        Box::pin(async move {
            let next = self.next.lock().await.recv().await.expect("the test ended");
            ktrlr_mobile::transport::Transport::open(next?).await
        })
    }

    fn unresponsive(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        self.unresponsive.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }
}

struct Daemon {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
}

/// Each read of an open conversation asks `share.list` beside `conversation.show`; these tests share nothing, so it answers none.
const NO_SHARES: &str = r#"{"shares": []}"#;

#[derive(Clone)]
struct Replies {
    sessions: Value,
    machines: Value,
    terminals: Value,
    workspaces: Result<Value, ktrlr_proto::RpcError>,
    asks: Value,
    notifications: Value,
    feeds: Value,
    /// What `terminal.read` answers for a blocked terminal.
    screen: String,
}

fn session(id: &str, name: &str, status: &str) -> Value {
    json!({"id": id, "name": name, "machine": id.split('/').next().unwrap(), "kind": "code", "state": "active", "status": status, "repo": "acme/api",
        "tags": [], "updated_at": "2026-12-11T09:41:00Z", "terminals": [{"address": "t1", "name": "claude", "role": "agent", "status": status, "machine": "local"}]})
}

fn replies(sessions: Vec<Value>) -> Replies {
    Replies {
        sessions: json!({"sessions": sessions, "machines": [{"name": "local", "state": "connected"}]}),
        machines: json!({"machines": [{"name": "local", "link": "connected"}]}),
        terminals: json!({"terminals": [{"address": "t9", "argv": ["htop"], "state": "live", "machine": "local"}]}),
        workspaces: Ok(json!({"workspaces": [{"id": "local/workspace/ops:desk", "name": "Desk"}]})),
        asks: json!({"asks": []}),
        notifications: json!({"notifications": []}),
        feeds: json!({"inboxes": [], "folders": [], "machines": [{"name": "local", "state": "connected"}]}),
        screen: String::new(),
    }
}

impl Daemon {
    async fn request(&mut self) -> Value {
        self.next_request().await.expect("the hub closed the link")
    }

    /// None once the hub closed the link.
    async fn next_request(&mut self) -> Option<Value> {
        loop {
            let mut line = String::new();
            let request: Value = (self.reader.read_line(&mut line).await.unwrap() > 0).then(|| serde_json::from_str(&line).unwrap())?;
            if request["method"] != "share.list" {
                return Some(request);
            }
            self.send(reply(request["id"].clone(), Ok(serde_json::from_str(NO_SHARES).unwrap()))).await;
        }
    }

    async fn send(&mut self, message: Value) {
        let mut line = serde_json::to_vec(&message).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).await.unwrap();
    }

    async fn event(&mut self, kind: &str, data: Value) {
        self.send(notification("event", json!({"seq": 1, "machine": "local", "type": kind, "data": data}))).await;
    }

    /// The calls connection of a new link: hello, then the three reads of a first snapshot, in whatever order the reads arrive.
    async fn serve_calls(&mut self, replies: &Replies) -> Vec<Value> {
        let hello = self.request().await;
        self.send(reply(hello["id"].clone(), Ok(json!({"generation": ktrlr_proto::GENERATION, "version": "9.9.9", "methods": [], "features": []})))).await;
        let mut seen = vec![hello];
        seen.extend(self.handshake_reads(replies).await);
        seen
    }

    /// The events connection of a new link: hello, then the subscription.
    async fn serve_events(&mut self) -> Vec<Value> {
        let hello = self.request().await;
        self.send(reply(hello["id"].clone(), Ok(json!({"generation": ktrlr_proto::GENERATION, "version": "9.9.9", "methods": [], "features": []})))).await;
        let subscribe = self.request().await;
        self.send(reply(subscribe["id"].clone(), Ok(json!({"seq": 1, "snapshot": {"machine": "local"}})))).await;
        vec![hello, subscribe]
    }

    /// The reads of a snapshot, without the hello and subscribe of a new link: the three lists, the workspaces, the asks, the plugin
    /// notifications and the feeds, and a screen for each blocked terminal.
    async fn handshake_reads(&mut self, replies: &Replies) -> Vec<Value> {
        let mut seen = Vec::new();
        let blocked = replies.sessions["sessions"].as_array().unwrap().iter().flat_map(|s| s["terminals"].as_array().unwrap().iter()).filter(|t| t["status"] == "blocked").count();
        for _ in 0..7 + blocked {
            let request = self.request().await;
            if request["method"] == "workspace.list" {
                self.send(reply(request["id"].clone(), replies.workspaces.clone())).await;
                seen.push(request);
                continue;
            }
            let result = match request["method"].as_str().unwrap() {
                "session.list" => replies.sessions.clone(),
                "machine.list" => replies.machines.clone(),
                "terminal.list" => replies.terminals.clone(),
                "ask.list" => replies.asks.clone(),
                "notification.list" => replies.notifications.clone(),
                "inbox.list" => replies.feeds.clone(),
                "terminal.read" => json!({"address": request["params"]["terminal"], "text": replies.screen, "complete": true}),
                other => panic!("unexpected call {other}"),
            };
            self.send(reply(request["id"].clone(), Ok(result))).await;
            seen.push(request);
        }
        seen
    }

    /// Answers the seven reads of a refresh except `held`, and returns the id of that one. `held` can also be the read of a blocked
    /// conversation or terminal, which follows the seven.
    async fn reads_except(&mut self, replies: &Replies, held: &str) -> Value {
        let mut id = None;
        for _ in 0..7 + usize::from(matches!(held, "conversation.show" | "terminal.read")) {
            let request = self.request().await;
            let result = match request["method"].as_str().unwrap() {
                method if method == held => {
                    id = Some(request["id"].clone());
                    continue;
                }
                "session.list" => replies.sessions.clone(),
                "machine.list" => replies.machines.clone(),
                "terminal.list" => replies.terminals.clone(),
                "workspace.list" => replies.workspaces.clone().unwrap(),
                "ask.list" => replies.asks.clone(),
                "notification.list" => replies.notifications.clone(),
                "inbox.list" => replies.feeds.clone(),
                other => panic!("unexpected call {other}"),
            };
            self.send(reply(request["id"].clone(), Ok(result))).await;
        }
        id.expect("the refresh reads it")
    }

    /// Answers the next call, which must be `method`, and returns its params.
    async fn answer(&mut self, method: &str, result: Value) -> Value {
        let request = self.request().await;
        assert_eq!(request["method"], method);
        self.send(reply(request["id"].clone(), Ok(result))).await;
        request["params"].clone()
    }
}

/// The two connections of one link: calls and events.
struct Pipes {
    calls: Daemon,
    events: Daemon,
}

impl Pipes {
    /// Answers a new link's setup on both connections; returns the requests each saw.
    async fn handshake(&mut self, replies: &Replies) -> (Vec<Value>, Vec<Value>) {
        tokio::join!(self.calls.serve_calls(replies), self.events.serve_events())
    }
}

struct Rig {
    hub: Arc<Hub>,
    heard: Listened,
    pipes: mpsc::UnboundedSender<io::Result<DuplexTransport>>,
    unresponsive: Arc<AtomicUsize>,
    /// The folder of the cache file, kept as long as the hub that writes it.
    cache_dir: Option<tempfile::TempDir>,
}

impl Rig {
    fn new(cache: Option<PathBuf>) -> Rig {
        let (tx, rx) = mpsc::unbounded_channel();
        let (listener, heard) = listener();
        let options = HubOptions { backoff_initial: Duration::ZERO, backoff_max: Duration::ZERO, ..HubOptions::default() };
        let unresponsive = Arc::new(AtomicUsize::new(0));
        let links = Links { next: tokio::sync::Mutex::new(rx), unresponsive: unresponsive.clone() };
        let hub = Hub::new_with(Arc::new(links), None, listener, cache, options);
        Rig { hub, heard, pipes: tx, unresponsive, cache_dir: None }
    }

    fn connection(&self) -> Daemon {
        let (transport, daemon) = DuplexTransport::pair();
        self.pipes.send(Ok(transport)).unwrap();
        let (read, writer) = tokio::io::split(daemon);
        Daemon { reader: BufReader::new(read), writer }
    }

    /// Hands the hub its next link (calls, then events) and returns the daemon's ends.
    fn pipe(&self) -> Pipes {
        Pipes { calls: self.connection(), events: self.connection() }
    }
}

fn scratch(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(name).tempdir().unwrap()
}

#[tokio::test]
async fn it_says_which_phone_it_is_on_both_connections() {
    let rig = Rig::new(None);
    rig.hub.set_device_name("Demo iPhone".to_owned());
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let (calls, events) = daemon.handshake(&replies(vec![])).await;
    assert_eq!((calls[0]["params"]["device"].as_str(), events[0]["params"]["device"].as_str()), (Some("Demo iPhone"), Some("Demo iPhone")));
}

#[tokio::test]
async fn it_connects_reads_everything_and_pushes_the_first_snapshot() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let (calls, events) = daemon.handshake(&replies(vec![session("local/s-1", "api work", "blocked")])).await;
    assert_eq!(calls[0]["method"], "hello");
    assert_eq!(events[0]["method"], "hello");
    assert_eq!(events[1]["params"], json!({"topics": ["sessions", "machines", "notifications", "workspaces", "inbox", "shares"]}));
    assert!(calls.iter().all(|request| request["method"] != "events.subscribe"), "the calls connection never subscribes: the daemon would stop answering it");

    let snapshot = rig.heard.snapshot(|_| true).await;
    assert_eq!((snapshot.sessions[0].name.as_str(), snapshot.sessions[0].status.as_deref()), ("api work", Some("blocked")));
    assert_eq!(snapshot.machines[0].name, "local");
    assert_eq!(snapshot.loose_terminals[0].name, "htop");
    assert!(snapshot.as_of_ms > 0);
    rig.heard.connected().await;
    assert!(matches!(rig.hub.link(), LinkState::Connected { .. }));
    assert_eq!(rig.hub.snapshot(), snapshot);
}

#[tokio::test]
async fn events_update_add_and_delete_sessions_in_the_snapshot() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "api work", "working")])).await;
    rig.heard.snapshot(|_| true).await;

    daemon.events.event("session.updated", session("local/s-1", "api work", "blocked")).await;
    let updated = rig.heard.snapshot(|s| s.sessions[0].status.as_deref() == Some("blocked")).await;
    assert_eq!(updated.sessions.len(), 1);

    daemon.events.event("session.created", session("local/s-2", "docs", "idle")).await;
    let created = rig.heard.snapshot(|s| s.sessions.len() == 2).await;
    assert_eq!(created.sessions[1].id, "local/s-2");

    daemon.events.event("session.deleted", json!({"id": "local/s-1"})).await;
    let deleted = rig.heard.snapshot(|s| s.sessions.len() == 1).await;
    assert_eq!(deleted.sessions[0].id, "local/s-2");

    let mut recycled = session("local/s-2", "docs", "idle");
    recycled["state"] = json!("recycled");
    daemon.events.event("session.updated", recycled).await;
    rig.heard.snapshot(|s| s.sessions.is_empty()).await;
}

#[tokio::test]
async fn workspace_names_come_with_the_snapshot_follow_the_daemon_and_outlive_a_failed_read() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![])).await;
    let named = |s: &ktrlr_mobile::model::Snapshot| s.workspaces.iter().map(|w| format!("{}={}", w.id, w.name)).collect::<Vec<_>>();
    assert_eq!(named(&rig.heard.snapshot(|_| true).await), ["local/workspace/ops:desk=Desk"]);

    let rows = json!([{"id": "local/workspace/ops:desk", "name": "Front desk"}, {"id": "local/workspace/ops:lab", "name": "Lab"}]);
    daemon.events.event("workspace.changed", json!({"machine": "local", "ids": ["local/workspace/ops:desk"], "workspaces": rows})).await;
    let renamed = rig.heard.snapshot(|s| s.workspaces.len() == 2).await;
    assert_eq!(named(&renamed), ["local/workspace/ops:desk=Front desk", "local/workspace/ops:lab=Lab"]);

    let on_box = json!([{"id": "box/workspace/ops:desk", "name": "Box desk"}]);
    daemon.events.event("workspace.changed", json!({"machine": "box", "ids": ["box/workspace/ops:desk"], "workspaces": on_box})).await;
    rig.heard.snapshot(|s| s.workspaces.len() == 3).await;
    let left = json!([{"id": "local/workspace/ops:lab", "name": "Lab"}]);
    daemon.events.event("workspace.changed", json!({"machine": "local", "ids": ["local/workspace/ops:desk"], "workspaces": left})).await;
    let kept = ["box/workspace/ops:desk=Box desk", "local/workspace/ops:lab=Lab"];
    assert_eq!(named(&rig.heard.snapshot(|s| s.workspaces.len() == 2).await), kept, "a deleted one goes, another machine's stays");

    let failing = Replies { workspaces: Err(ktrlr_proto::RpcError::new(ErrorKind::Unavailable, "busy")), ..replies(vec![session("local/s-1", "api work", "idle")]) };
    daemon.events.send(notification("missed", json!({"seq": 9, "snapshot": {"machine": "local"}}))).await;
    daemon.calls.handshake_reads(&failing).await;
    assert_eq!(named(&rig.heard.snapshot(|s| s.sessions.len() == 1).await), kept);
}

#[tokio::test]
async fn a_missed_notice_and_a_machine_event_read_everything_again() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let before = replies(vec![session("local/s-1", "api work", "working")]);
    daemon.handshake(&before).await;
    rig.heard.snapshot(|_| true).await;

    let after = replies(vec![session("local/s-1", "api work", "done"), session("local/s-3", "new", "idle")]);
    daemon.events.send(notification("missed", json!({"seq": 9, "snapshot": {"machine": "local"}}))).await;
    daemon.calls.handshake_reads(&after).await;
    let snapshot = rig.heard.snapshot(|s| s.sessions.len() == 2).await;
    assert_eq!(snapshot.sessions[0].status.as_deref(), Some("done"));
}

#[tokio::test]
async fn a_session_that_stops_keeps_the_terminal_that_outlives_it() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "api work", "working")])).await;
    rig.heard.snapshot(|_| true).await;

    let mut stopped = session("local/s-1", "api work", "idle");
    stopped["state"] = json!("stopped");
    stopped["terminals"] = json!([]);
    let mut after = replies(vec![stopped.clone()]);
    after.terminals =
        json!({"terminals": [{"address": "t7", "argv": ["svx", "_run", "stack", "api"], "state": "live", "machine": "local", "labels": {"ktrlr.session": "s-1", "ktrlr.terminal": "api"}}]});
    daemon.events.event("session.updated", stopped).await;
    daemon.calls.handshake_reads(&after).await;
    let snapshot = rig.heard.snapshot(|s| s.sessions[0].state == "stopped").await;
    assert_eq!(snapshot.sessions[0].terminals.iter().map(|t| (t.address.as_str(), t.name.as_str())).collect::<Vec<_>>(), [("t7", "api")]);
    assert!(snapshot.loose_terminals.is_empty(), "it is not a terminal without a session");
}

#[tokio::test]
async fn a_dropped_link_reconnects_and_reads_again() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "first", "idle")])).await;
    rig.heard.connected().await;

    drop(daemon);
    let reason = match rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await {
        LinkState::Offline { reason } => reason,
        other => panic!("{other:?}"),
    };
    assert!(reason.contains("closed"), "{reason}");
    assert_eq!(rig.unresponsive.load(Ordering::SeqCst), 0, "the daemon closed the link, so what lies under it is kept");
    assert_eq!(rig.heard.link(|l| *l == LinkState::Reconnecting).await, LinkState::Reconnecting);

    let mut again = rig.pipe();
    again.handshake(&replies(vec![session("local/s-1", "first", "idle"), session("local/s-4", "second", "working")])).await;
    let snapshot = rig.heard.snapshot(|s| s.sessions.len() == 2).await;
    assert_eq!(snapshot.sessions[1].name, "second");
    rig.heard.connected().await;
}

#[tokio::test]
async fn losing_either_connection_of_the_link_reconnects() {
    for lose_events in [false, true] {
        let mut rig = Rig::new(None);
        let mut pipes = rig.pipe();
        rig.hub.start().await;
        pipes.handshake(&replies(vec![session("local/s-1", "a", "idle")])).await;
        rig.heard.connected().await;
        let Pipes { calls, events } = pipes;
        let survivor = if lose_events {
            drop(events);
            calls
        } else {
            drop(calls);
            events
        };
        rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await;
        let mut again = rig.pipe();
        again.handshake(&replies(vec![session("local/s-1", "a", "idle")])).await;
        rig.heard.connected().await;
        drop(survivor);
    }
}

#[tokio::test]
async fn a_failed_open_waits_offline_and_the_next_try_connects() {
    let mut rig = Rig::new(None);
    rig.pipes.send(Err(io::Error::new(io::ErrorKind::ConnectionRefused, "refused"))).unwrap();
    rig.hub.start().await;
    match rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await {
        LinkState::Offline { reason } => assert!(reason.contains("refused"), "{reason}"),
        other => panic!("{other:?}"),
    }
    let mut daemon = rig.pipe();
    daemon.handshake(&replies(vec![])).await;
    rig.heard.connected().await;
}

#[tokio::test]
async fn nothing_is_queued_while_the_hub_is_not_connected() {
    let mut rig = Rig::new(None);
    let error = rig.hub.refresh().await.unwrap_err();
    let HubError::Failed { kind, .. } = error;
    assert_eq!(kind, "unavailable");

    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let (seen, _) = daemon.handshake(&replies(vec![])).await;
    assert_eq!(seen[0]["method"], "hello", "the refused refresh was not sent when the link came up");
    rig.heard.connected().await;

    drop(daemon);
    rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await;
    let HubError::Failed { kind, .. } = rig.hub.refresh().await.unwrap_err();
    assert_eq!(kind, "unavailable");
    let mut again = rig.pipe();
    let (seen, _) = again.handshake(&replies(vec![])).await;
    assert_eq!(seen[0]["method"], "hello", "nothing from the offline period waits on the new link");
}

#[tokio::test]
async fn refresh_reads_again_and_a_daemon_error_keeps_its_kind() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "a", "idle")])).await;
    rig.heard.snapshot(|_| true).await;
    rig.heard.connected().await;

    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    daemon.calls.handshake_reads(&replies(vec![session("local/s-1", "a", "done")])).await;
    refreshing.await.unwrap().unwrap();
    rig.heard.snapshot(|s| s.sessions[0].status.as_deref() == Some("done")).await;

    let hub = rig.hub.clone();
    let failing = tokio::spawn(async move { hub.refresh().await });
    for _ in 0..3 {
        let request = daemon.calls.request().await;
        daemon.calls.send(reply(request["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::Internal, "boom")))).await;
    }
    let HubError::Failed { kind, message } = failing.await.unwrap().unwrap_err();
    assert_eq!((kind.as_str(), message.as_str()), ("internal", "boom"));
}

#[tokio::test(start_paused = true)]
async fn waking_a_link_that_does_not_answer_drops_it_and_reconnects() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "a", "idle")])).await;
    rig.heard.connected().await;

    rig.hub.wake();
    // The daemon reads the probe and stays silent.
    let probe = daemon.calls.request().await;
    assert_eq!(probe["method"].as_str().map(|m| m.ends_with(".list")), Some(true));
    match rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await {
        LinkState::Offline { reason } => assert!(reason.contains("did not answer"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.unresponsive.load(Ordering::SeqCst), 1, "a link that looks open and is dead takes its connection with it");
    let mut again = rig.pipe();
    again.handshake(&replies(vec![session("local/s-1", "a", "idle")])).await;
    rig.heard.connected().await;
}

#[tokio::test]
async fn waking_a_live_link_reads_again() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "a", "idle")])).await;
    rig.heard.snapshot(|_| true).await;
    rig.heard.connected().await;

    rig.hub.wake();
    daemon.calls.handshake_reads(&replies(vec![session("local/s-1", "a", "blocked")])).await;
    rig.heard.snapshot(|s| s.sessions[0].status.as_deref() == Some("blocked")).await;
}

#[tokio::test(start_paused = true)]
async fn a_link_that_goes_silent_is_dropped_after_the_silence_limit() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![])).await;
    rig.heard.connected().await;
    match rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await {
        LinkState::Offline { reason } => assert!(reason.contains("quiet"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.unresponsive.load(Ordering::SeqCst), 1);
    drop(daemon);
}

#[tokio::test(start_paused = true)]
async fn a_heartbeat_keeps_a_quiet_link_and_stop_ends_it() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![])).await;
    rig.heard.connected().await;
    let between = HubOptions::default().silence_limit * 2 / 3;
    for seq in 1..=3 {
        tokio::time::sleep(between).await; // timing: paused time, the silence limit is under test
        daemon.events.send(notification("heartbeat", json!({"seq": seq}))).await;
    }
    rig.hub.stop().await;
    // The first time the link goes is the stop: a hub that ignored the heartbeats would have called it quiet before.
    assert_eq!(rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await, LinkState::Offline { reason: "stopped".into() });
    assert!(matches!(rig.hub.refresh().await, Err(HubError::Failed { .. })));
}

#[tokio::test]
async fn the_snapshot_persists_and_a_new_hub_starts_from_it() {
    let dir = scratch("cache");
    let path = dir.path().join("snapshot.json");
    let mut rig = Rig::new(Some(path.clone()));
    assert_eq!(rig.hub.snapshot().as_of_ms, 0, "no cache yet");
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "kept", "blocked")])).await;
    let live = rig.heard.snapshot(|_| true).await;

    rig.hub.stop().await;
    let cached = read_cache(&path).expect("the snapshot was saved");
    assert_eq!(cached.sessions, live.sessions);
    let reborn = Rig::new(Some(path.clone()));
    assert_eq!(reborn.hub.snapshot(), cached, "a new hub shows the last snapshot, as of its time, before it connects");
    assert!(matches!(reborn.hub.link(), LinkState::Offline { .. }));
}

/// A connected hub with a cache and one session, `local/s-1`, whose first snapshot was heard and saved.
async fn cached_rig(name: &str) -> (Rig, Pipes, PathBuf) {
    let dir = scratch(name);
    let path = dir.path().join("snapshot.json");
    let mut rig = Rig::new(Some(path.clone()));
    rig.cache_dir = Some(dir);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "first", "working")])).await;
    rig.heard.connected().await;
    rig.hub.save_cache();
    (rig, daemon, path)
}

fn cached_name(path: &std::path::Path) -> Option<String> {
    read_cache(path).map(|cached| cached.sessions[0].name.clone())
}

#[tokio::test(start_paused = true)]
async fn an_equal_result_is_neither_told_nor_saved() {
    let (mut rig, mut daemon, path) = cached_rig("equal").await;
    // timing: paused time, longer than a changed snapshot may wait for the cache.
    tokio::time::sleep(Duration::from_secs(10)).await;
    std::fs::remove_file(&path).unwrap();
    rig.heard.drain();

    daemon.events.event("conversation.changed", json!({"session": "local/s-1", "status": "working"})).await;
    daemon.events.event("session.updated", session("local/s-1", "first", "working")).await;
    // timing: as above.
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!path.exists(), "nothing changed, so nothing was written");
    daemon.events.event("session.updated", session("local/s-1", "second", "working")).await;
    let heard = rig.heard.snapshots(|s| s.sessions[0].name == "second").await;
    assert_eq!(heard.len(), 1, "only the change was told");
}

#[tokio::test(start_paused = true)]
async fn a_change_is_told_at_once_and_saved_within_seconds() {
    let (mut rig, mut daemon, path) = cached_rig("soon").await;
    for name in ["second", "third", "fourth"] {
        daemon.events.event("session.updated", session("local/s-1", name, "working")).await;
        rig.heard.snapshot(|s| s.sessions[0].name == name).await;
    }
    assert_ne!(cached_name(&path).as_deref(), Some("fourth"), "a burst is not written one by one");
    // timing: paused time, the wait of the cache is under test.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(cached_name(&path).as_deref(), Some("fourth"));
}

#[tokio::test(start_paused = true)]
async fn the_cache_is_written_at_once_for_the_background_a_dropped_link_and_a_stop() {
    for way in ["background", "drop", "stop"] {
        let (mut rig, mut daemon, path) = cached_rig(&format!("now-{way}")).await;
        for name in ["second", "third"] {
            daemon.events.event("session.updated", session("local/s-1", name, "working")).await;
            rig.heard.snapshot(|s| s.sessions[0].name == name).await;
        }
        assert_ne!(cached_name(&path).as_deref(), Some("third"), "{way}: it still waits");
        match way {
            "background" => rig.hub.save_cache(),
            "stop" => rig.hub.stop().await,
            _ => {
                drop(daemon);
                rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await;
            }
        }
        assert_eq!(cached_name(&path).as_deref(), Some("third"), "{way}");
    }
}

/// The file can belong to a hub with other routes by then, or be deleted with its device while the old hub still says goodbye.
#[tokio::test(start_paused = true)]
async fn a_closed_cache_holds_the_last_state_and_is_never_written_again() {
    let (mut rig, mut daemon, path) = cached_rig("closed").await;
    for name in ["second", "third"] {
        daemon.events.event("session.updated", session("local/s-1", name, "working")).await;
        rig.heard.snapshot(|s| s.sessions[0].name == name).await;
    }
    rig.hub.close_cache();
    assert_eq!(cached_name(&path).as_deref(), Some("third"));
    std::fs::remove_file(&path).unwrap();

    daemon.events.event("session.updated", session("local/s-1", "fourth", "working")).await;
    rig.heard.snapshot(|s| s.sessions[0].name == "fourth").await;
    // timing: paused time, longer than a changed snapshot may wait for the cache.
    tokio::time::sleep(Duration::from_secs(10)).await;
    rig.hub.save_cache();
    rig.hub.stop().await;
    assert!(!path.exists());
}

#[tokio::test]
async fn the_time_of_the_state_moves_while_the_link_lives_and_nothing_changes() {
    let (mut rig, mut daemon, path) = cached_rig("age").await;
    rig.heard.drain();
    let first = rig.hub.as_of_ms();
    let moved = async {
        let mut seq = 0;
        while rig.hub.as_of_ms() <= first {
            seq += 1;
            daemon.events.send(notification("heartbeat", json!({"seq": seq}))).await;
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), moved).await.expect("a heartbeat says that the state still holds");
    assert_eq!(rig.heard.drain(), 0, "the time alone is not told");
    drop(daemon);
    rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await;
    assert_eq!(read_cache(&path).unwrap().as_of_ms, rig.hub.as_of_ms(), "the next cold start shows the same time");
    assert!(rig.hub.as_of_ms() > first);
}

#[tokio::test]
async fn a_notification_and_a_full_read_say_that_the_unread_may_have_changed_without_a_snapshot() {
    let (mut rig, mut daemon, _path) = cached_rig("unread").await;
    let same = replies(vec![session("local/s-1", "first", "working")]);
    rig.heard.drain();
    daemon.events.event("notification", json!({"machine": "local", "op": "read", "ids": [4]})).await;
    daemon.calls.answer("notification.list", json!({"notifications": []})).await;
    assert_eq!(rig.heard.unread().await, 0, "read on another device: no snapshot has it");

    let (refreshed, _) = tokio::join!(rig.hub.refresh(), daemon.calls.handshake_reads(&same));
    refreshed.unwrap();
    assert_eq!(rig.heard.unread().await, 0);

    rig.hub.wake();
    daemon.calls.handshake_reads(&same).await;
    assert_eq!(rig.heard.unread().await, 0);
}

#[tokio::test]
async fn an_unreadable_or_foreign_cache_is_ignored() {
    let dir = scratch("bad-cache");
    let path = dir.path().join("snapshot.json");
    std::fs::write(&path, "{ not json").unwrap();
    assert!(read_cache(&path).is_none());
    std::fs::write(&path, r#"{"version": 999, "snapshot": {"as_of_ms": 5, "sessions": [], "machines": [], "loose_terminals": []}}"#).unwrap();
    assert!(read_cache(&path).is_none());
    assert_eq!(Rig::new(Some(path)).hub.snapshot(), Snapshot::default());
    assert!(read_cache(&dir.path().join("missing.json")).is_none());
}

#[tokio::test]
async fn a_terminal_cannot_open_while_offline_or_without_a_core_channel() {
    struct Silent;
    impl ktrlr_mobile::terminal::TerminalListener for Silent {
        fn on_dirty(&self) {}
        fn on_closed(&self, _: String) {}
    }
    let mut rig = Rig::new(None);
    let HubError::Failed { kind, .. } = rig.hub.open_terminal("t1".into(), 40, 20, support::hive_palette(), Arc::new(Silent)).await.err().unwrap();
    assert_eq!(kind, "unavailable");

    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![])).await;
    rig.heard.connected().await;
    let HubError::Failed { kind, .. } = rig.hub.open_terminal("t1".into(), 40, 20, support::hive_palette(), Arc::new(Silent)).await.err().unwrap();
    assert_eq!(kind, "unsupported");
}

fn blocked_replies() -> Replies {
    let mut blocked = session("box/s-1", "review", "blocked");
    blocked["terminals"] = json!([{"address": "box/t7", "name": "claude", "role": "agent", "status": "blocked", "machine": "box",
        "report": {"state": "blocked", "kind": "question", "msg": "answer: Which first? (a · b)"}}]);
    Replies { screen: "Which first?\n❯ 1. #88 first\n  2. Catalog first\n".into(), ..replies(vec![blocked]) }
}

#[tokio::test]
async fn a_blocked_terminal_becomes_a_needs_you_item_that_a_tap_answers_with_its_digit() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let (seen, _) = daemon.handshake(&blocked_replies()).await;
    assert!(seen.iter().any(|r| r["method"] == "terminal.read" && r["params"] == json!({"terminal": "box/t7", "lines": 0})), "only the blocked terminal is read: {seen:?}");
    let snapshot = rig.heard.snapshot(|s| !s.needs_you.is_empty()).await;
    let item = &snapshot.needs_you[0];
    assert_eq!((item.id.as_str(), item.machine.as_str(), item.question.as_str()), ("terminal:box/t7", "box", "Which first?"));
    let answer = item.options[1].answer.clone().expect("a menu option answers");
    rig.heard.connected().await;

    let mut shown = Play::new(&blocked_replies().screen, &[("2", "chose 2\n")]);
    shown.answer(&rig.hub, &mut daemon.calls, answer).await.unwrap();
    assert_eq!(shown.got, ["2"]);
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;
}

#[tokio::test]
async fn an_answer_that_lost_the_race_keeps_the_daemons_kind_and_an_offline_hub_sends_nothing() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&blocked_replies()).await;
    rig.heard.connected().await;

    let ask = ktrlr_mobile::needs_you::Answer::Ask { id: "ask-1".into(), options: vec!["Yes".into()], note: None };
    let hub = rig.hub.clone();
    let sending = tokio::spawn({
        let ask = ask.clone();
        async move { hub.answer(ask).await }
    });
    let request = daemon.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("ask.answer"), json!({"id": "ask-1", "answer": ["Yes"]})));
    daemon.calls.send(reply(request["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::Conflict, "ask-1 is answered already")))).await;
    let HubError::Failed { kind, .. } = sending.await.unwrap().unwrap_err();
    assert_eq!(kind, "conflict");

    rig.hub.stop().await;
    let HubError::Failed { kind, .. } = rig.hub.answer(ask).await.unwrap_err();
    assert_eq!(kind, "unavailable", "nothing is queued for later");
}

#[tokio::test]
async fn an_ask_event_reads_the_asks_again_and_a_conversation_answer_goes_to_conversation_answer() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "api", "idle")])).await;
    rig.heard.snapshot(|_| true).await;
    rig.heard.connected().await;

    daemon.events.event("ask.changed", json!({"id": "ask-1"})).await;
    let request = daemon.calls.request().await;
    assert_eq!(request["method"], "ask.list");
    let ask = json!({"id": "ask-1", "machine": "local", "session": "s-1", "questions": [{"id": "q1", "question": "Ship it?", "options": [{"label": "Yes"}, {"label": "No"}]}], "status": "pending", "created_at": "2026-12-11T09:41:00Z"});
    daemon.calls.send(reply(request["id"].clone(), Ok(json!({"asks": [ask]})))).await;
    let snapshot = rig.heard.snapshot(|s| !s.needs_you.is_empty()).await;
    assert_eq!((snapshot.needs_you[0].title.as_str(), snapshot.needs_you[0].session.as_deref()), ("api", Some("local/s-1")));

    let permission = ktrlr_mobile::needs_you::Answer::Permission { session: "local/s-1".into(), agent: "claude".into(), request: "r1".into(), allow: true };
    let hub = rig.hub.clone();
    let sending = tokio::spawn(async move { hub.answer(permission).await });
    let request = daemon.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"].clone()), (Some("conversation.answer"), json!({"session": "local/s-1", "agent": "claude", "request": "r1", "allow": true})));
    daemon.calls.send(reply(request["id"].clone(), Ok(json!({})))).await;
    sending.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_ask_that_exists_at_connect_shows_and_one_that_arrives_by_event_joins_it() {
    let ask = |id: &str, question: &str| {
        json!({"id": id, "machine": "local", "session": "local/s-1", "questions": [{"id": "q1", "question": question, "header": "Test", "options": [{"label": "Yes", "description": "d"}], "other": true}],
            "status": "pending", "created_at": "2026-12-12T18:37:31.780418000Z"})
    };
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut first = replies(vec![session("local/s-1", "api", "idle")]);
    first.asks = json!({"asks": [ask("local/ask-1", "Here at connect?")], "machines": [{"name": "local", "state": "connected"}]});
    daemon.handshake(&first).await;
    let snapshot = rig.heard.snapshot(|s| !s.needs_you.is_empty()).await;
    assert_eq!(snapshot.needs_you.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["ask:local/ask-1"]);

    daemon.events.event("ask.changed", ask("local/ask-2", "Arrived later?")).await;
    let request = daemon.calls.request().await;
    assert_eq!(request["method"], "ask.list");
    let both = json!({"asks": [ask("local/ask-1", "Here at connect?"), ask("local/ask-2", "Arrived later?")]});
    daemon.calls.send(reply(request["id"].clone(), Ok(both))).await;
    let snapshot = rig.heard.snapshot(|s| s.needs_you.len() == 2).await;
    assert!(snapshot.needs_you.iter().all(|i| i.session.as_deref() == Some("local/s-1")));
}

/// `ask.list` as the hub merges it: a machine that does not answer in time adds no asks, only an `error`.
#[tokio::test(start_paused = true)]
async fn the_asks_of_a_machine_that_does_not_answer_stay_until_it_does() {
    let ask = |id: &str, machine: &str| json!({"id": id, "machine": machine, "questions": [{"id": "q1", "question": "Ship it?", "options": [{"label": "Yes"}, {"label": "No"}]}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"});
    let answered = json!([{"name": "local", "state": "connected"}, {"name": "box", "state": "connected"}]);
    let slow = json!([{"name": "local", "state": "connected"}, {"name": "box", "state": "connected", "error": "box did not answer in time"}]);
    let ids = |snapshot: &Snapshot| {
        let mut ids: Vec<String> = snapshot.needs_you.iter().map(|item| item.id.clone()).collect();
        ids.sort();
        ids
    };
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut first = replies(vec![]);
    first.asks = json!({"asks": [ask("box/ask-1", "box"), ask("local/ask-1", "local")], "machines": answered});
    daemon.handshake(&first).await;
    rig.heard.snapshot(|s| ids(s) == ["ask:box/ask-1", "ask:local/ask-1"]).await;

    daemon.events.event("ask.changed", json!({"id": "local/ask-1"})).await;
    let request = daemon.calls.request().await;
    daemon.calls.send(reply(request["id"].clone(), Ok(json!({"asks": [ask("local/ask-2", "local")], "machines": slow})))).await;
    let snapshot = rig.heard.snapshot(|s| !ids(s).contains(&"ask:local/ask-1".to_owned())).await;
    assert_eq!(ids(&snapshot), ["ask:box/ask-1", "ask:local/ask-2"], "a machine that did not answer lost its ask");

    // Nothing says that box is quick again, so the phone asks again by itself, also after a list that failed.
    let mut again = async |answer: Result<Value, ktrlr_proto::RpcError>| {
        let asked = tokio::time::timeout(Duration::from_secs(40), daemon.calls.request()).await; // timing: paused time, the retry is under test
        let request = asked.expect("the phone never asked again");
        assert_eq!(request["method"], "ask.list");
        daemon.calls.send(reply(request["id"].clone(), answer)).await;
    };
    again(Err(ktrlr_proto::RpcError::new(ErrorKind::Internal, "no"))).await;
    again(Ok(json!({"asks": [ask("local/ask-2", "local")], "machines": answered}))).await;
    rig.heard.snapshot(|s| ids(s) == ["ask:local/ask-2"]).await;
}

#[tokio::test]
async fn an_ask_of_a_machine_that_does_not_answer_follows_its_own_event() {
    let ask = |id: &str, status: &str| json!({"id": id, "machine": "box", "questions": [{"id": "q1", "question": "Ship it?", "options": [{"label": "Yes"}]}], "status": status, "created_at": "2026-12-12T18:37:31Z"});
    let slow = json!({"asks": [], "machines": [{"name": "box", "state": "connected", "error": "box did not answer in time"}]});
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut first = replies(vec![]);
    first.asks = json!({"asks": [ask("box/ask-1", "pending")], "machines": [{"name": "box", "state": "connected"}]});
    daemon.handshake(&first).await;
    rig.heard.snapshot(|s| s.needs_you.len() == 1).await;

    for (event, left) in [(ask("box/ask-2", "pending"), vec!["ask:box/ask-1", "ask:box/ask-2"]), (ask("box/ask-1", "answered"), vec!["ask:box/ask-2"])] {
        daemon.events.event("ask.changed", event).await;
        let request = daemon.calls.request().await;
        daemon.calls.send(reply(request["id"].clone(), Ok(slow.clone()))).await;
        rig.heard.snapshot(|s| s.needs_you.iter().map(|i| i.id.as_str()).collect::<Vec<_>>() == left).await;
    }
}

#[tokio::test]
async fn a_reconnect_keeps_the_asks_of_a_machine_that_does_not_answer_then() {
    let ask =
        json!({"id": "box/ask-1", "machine": "box", "questions": [{"id": "q1", "question": "Ship it?", "options": [{"label": "Yes"}]}], "status": "pending", "created_at": "2026-12-12T18:37:31Z"});
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut first = replies(vec![]);
    first.asks = json!({"asks": [ask], "machines": [{"name": "box", "state": "connected"}]});
    daemon.handshake(&first).await;
    rig.heard.snapshot(|s| s.needs_you.len() == 1).await;

    drop(daemon);
    let mut daemon = rig.pipe();
    let mut second = replies(vec![session("local/s-9", "new", "idle")]);
    second.asks = json!({"asks": [], "machines": [{"name": "box", "state": "connected", "error": "box did not answer in time"}]});
    daemon.handshake(&second).await;
    let snapshot = rig.heard.snapshot(|s| s.sessions.len() == 1).await;
    assert_eq!(snapshot.needs_you.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["ask:box/ask-1"]);
}

#[tokio::test]
async fn a_new_session_reads_one_machines_choices_and_a_list_that_fails_leaves_the_others() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![])).await;
    rig.heard.connected().await;

    let hub = rig.hub.clone();
    let reading = tokio::spawn(async move { hub.new_session_choices("box".into()).await });
    for _ in 0..3 {
        let request = daemon.calls.request().await;
        assert_eq!(request["params"]["machine"], "box", "every list is asked of the one machine");
        let result = match request["method"].as_str().unwrap() {
            "repo.list" => Ok(
                json!({"repos": [{"machine": "box", "name": "acme/api", "remote": "git@github.com:acme/api.git", "source": "session"}, {"machine": "local", "name": "acme/web", "remote": "w", "source": "config"}]}),
            ),
            "workspace.list" => Err(ktrlr_proto::RpcError::new(ErrorKind::Unavailable, "box did not answer")),
            "agent.check" => Ok(json!({"machine": "box", "drivers": [{"name": "claude", "found": "/usr/bin/claude"}, {"name": "codex", "found": null}]})),
            other => panic!("unexpected call {other}"),
        };
        daemon.calls.send(reply(request["id"].clone(), result)).await;
    }
    let choices = reading.await.unwrap().unwrap();
    assert_eq!(choices.repos.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["acme/api"]);
    assert_eq!((choices.workspaces.len(), choices.workspaces_error.as_deref()), (0, Some("box did not answer")));
    assert_eq!(choices.agents.iter().map(|a| a.command.as_str()).collect::<Vec<_>>(), ["claude"]);
    assert_eq!((choices.repos_error, choices.agents_error), (None, None));
}

#[tokio::test]
async fn creating_a_session_sends_one_create_and_a_form_that_does_not_check_sends_nothing() {
    use ktrlr_mobile::new_session::{NewSessionForm, NewSessionMode, RepoChoice};
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "api", "idle")])).await;
    rig.heard.snapshot(|_| true).await;
    rig.heard.connected().await;

    let repo = RepoChoice { machine: "local".into(), label: "acme/api".into(), remote: "git@github.com:acme/api.git".into(), path: None };
    let form =
        NewSessionForm { machine: "local".into(), mode: NewSessionMode::Code, repo: Some(repo), workspace: None, name: String::new(), prompt: "Fix the flaky test".into(), agent: None, resume: None };

    let taken = NewSessionForm { prompt: String::new(), ..form.clone() };
    let HubError::Failed { kind, message } = rig.hub.create_session(taken).await.unwrap_err();
    assert_eq!(kind, "invalid");
    assert!(message.contains("already on Hub"), "{message}");

    let hub = rig.hub.clone();
    let creating = tokio::spawn(async move { hub.create_session(form).await });
    let request = daemon.calls.request().await;
    assert_eq!(request["method"], "session.create", "the refused form was never sent");
    assert_eq!(request["params"], json!({"name": "fix-the-flaky-test", "machine": "local", "remote": "git@github.com:acme/api.git", "prompt": "Fix the flaky test"}));
    daemon.calls.send(reply(request["id"].clone(), Ok(json!({"id": "local/s-2", "name": "fix-the-flaky-test", "state": "creating", "run_id": "local/r-9"})))).await;
    let created = creating.await.unwrap().unwrap();
    assert_eq!((created.id.as_str(), created.run_id.as_deref()), ("local/s-2", Some("local/r-9")));

    let mut row = session("local/s-2", "fix-the-flaky-test", "idle");
    row["state"] = json!("creating");
    daemon.events.event("session.created", row.clone()).await;
    rig.heard.snapshot(|s| s.sessions.iter().any(|s| s.id == "local/s-2" && s.state == "creating")).await;
    row["state"] = json!("failed");
    daemon.events.event("session.updated", row).await;
    rig.heard.snapshot(|s| s.sessions.iter().any(|s| s.id == "local/s-2" && s.state == "failed")).await;

    let hub = rig.hub.clone();
    let asking = tokio::spawn(async move { hub.create_failure("local/r-9".into()).await });
    for _ in 0..2 {
        let request = daemon.calls.request().await;
        assert_eq!(request["params"], json!({"run": "local/r-9"}));
        let result = match request["method"].as_str().unwrap() {
            "run.show" => json!({"run": {"id": "local/r-9", "status": "failed", "error": "and the repository exists."}, "steps": []}),
            "run.logs" => json!({"lines": [{"step": 0, "stream": "stderr", "text": "fatal: repository not found"}], "next": 1, "finished": true}),
            other => panic!("unexpected call {other}"),
        };
        daemon.calls.send(reply(request["id"].clone(), Ok(result))).await;
    }
    assert_eq!(asking.await.unwrap().unwrap().as_deref(), Some("fatal: repository not found"));
}

#[tokio::test]
async fn a_new_session_lists_the_past_conversations_of_its_repository() {
    use ktrlr_mobile::new_session::{NewSessionForm, NewSessionMode, RepoChoice};
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "fix-menu", "working")])).await;
    rig.heard.snapshot(|s| !s.sessions.is_empty()).await;
    rig.heard.connected().await;

    let repo = RepoChoice { machine: "local".into(), label: "acme/api".into(), remote: "git@github.com:acme/api.git".into(), path: None };
    let form = NewSessionForm { machine: "local".into(), mode: NewSessionMode::Code, repo: Some(repo), workspace: None, name: String::new(), prompt: String::new(), agent: None, resume: None };
    let hub = rig.hub.clone();
    let listing = tokio::spawn(async move { hub.past_conversations(form, "menu".into()).await });
    let request = daemon.calls.request().await;
    assert_eq!((request["method"].as_str(), request["params"]["remote"].as_str(), request["params"]["query"].as_str()), (Some("conversation.past"), Some("git@github.com:acme/api.git"), Some("menu")));
    let past = json!({"machine": "local", "agent": "claude", "listable": true, "truncated": false, "conversations": [{"id": "c-1", "title": "Fix the menu", "folder": "/w", "updated_at": 7, "held": "claude", "held_session": "local/s-1"}]});
    daemon.calls.send(reply(request["id"].clone(), Ok(past))).await;
    let past = listing.await.unwrap().unwrap();
    assert_eq!((past.conversations[0].title.as_str(), past.conversations[0].running_in.as_deref()), ("Fix the menu", Some("fix-menu")));
}

#[tokio::test]
async fn lifecycle_calls_go_to_their_ops_and_a_refused_recycle_brings_back_the_risk() {
    use ktrlr_mobile::lifecycle::{RecycleOutcome, SessionAction};
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("box/s-1", "api work", "idle")])).await;
    rig.heard.connected().await;

    let hub = rig.hub.clone();
    let stopping = tokio::spawn(async move { hub.run_session_action("box/s-1".into(), SessionAction::Stop).await });
    let request = daemon.calls.request().await;
    assert_eq!((request["method"].as_str(), &request["params"]), (Some("session.stop"), &json!({"session": "box/s-1"})));
    daemon.calls.send(reply(request["id"].clone(), Ok(json!({"id": "box/s-1", "state": "stopped"})))).await;
    stopping.await.unwrap().unwrap();

    let hub = rig.hub.clone();
    let recycling = tokio::spawn(async move { hub.recycle_session("box/s-1".into()).await });
    let request = daemon.calls.request().await;
    assert_eq!((request["method"].as_str(), &request["params"]), (Some("session.recycle"), &json!({"session": "box/s-1", "force": false})));
    let mut refused = ktrlr_proto::RpcError::new(ErrorKind::Conflict, "session box/s-1 has work that would be lost");
    refused.data.detail = Some(json!({"session": "box/s-1", "owned": true, "branch": "feat/x", "dirty": [" M src/lib.rs"], "unpushed": ["abc1234 wip"]}));
    daemon.calls.send(reply(request["id"].clone(), Err(refused))).await;
    let RecycleOutcome::Refused { risk } = recycling.await.unwrap().unwrap() else { panic!("a refused recycle is an outcome, not an error") };
    assert_eq!((risk.dirty, risk.unpushed), (vec![" M src/lib.rs".to_owned()], vec!["abc1234 wip".to_owned()]));

    let hub = rig.hub.clone();
    let recycling = tokio::spawn(async move { hub.recycle_session("box/s-1".into()).await });
    let request = daemon.calls.request().await;
    daemon.calls.send(reply(request["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::Conflict, "session box/s-1 is creating")))).await;
    let HubError::Failed { kind, .. } = recycling.await.unwrap().unwrap_err();
    assert_eq!(kind, "conflict", "a conflict with no risk detail stays an error");

    let HubError::Failed { kind, .. } = rig.hub.rename_session("box/s-1".into(), "  ".into()).await.unwrap_err();
    assert_eq!(kind, "invalid", "a blank name is refused before any call");
    let HubError::Failed { kind, .. } = rig.hub.run_session_action("box/s-1".into(), SessionAction::Recycle).await.unwrap_err();
    assert_eq!(kind, "invalid");
}

#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_an_ask_that_an_event_settled() {
    let ask = |status: &str| json!({"id": "box/ask-1", "machine": "box", "questions": [{"id": "q1", "question": "Ship it?", "options": [{"label": "Yes"}]}], "status": status, "created_at": "2026-12-12T18:37:31Z"});
    let slow = json!({"asks": [], "machines": [{"name": "box", "state": "connected", "error": "box did not answer in time"}]});
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut first = replies(vec![session("local/s-1", "a", "idle")]);
    first.asks = json!({"asks": [ask("pending")], "machines": [{"name": "box", "state": "connected"}]});
    daemon.handshake(&first).await;
    rig.heard.snapshot(|s| s.needs_you.len() == 1).await;
    rig.heard.connected().await;

    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    let held = daemon.calls.reads_except(&first, "ask.list").await;

    daemon.events.event("ask.changed", ask("answered")).await;
    let request = daemon.calls.request().await;
    assert_eq!(request["method"], "ask.list");
    daemon.calls.send(reply(request["id"].clone(), Ok(slow.clone()))).await;
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;

    daemon.calls.send(reply(held, Ok(slow))).await;
    refreshing.await.unwrap().unwrap();
    assert_eq!(rig.hub.snapshot().needs_you.iter().map(|i| i.id.clone()).collect::<Vec<_>>(), Vec::<String>::new());
}

fn approval() -> Value {
    json!({"notifications": [{"id": 12, "machine": "local", "kind": "mod", "level": "needs", "title": "Approve deploy of api", "at": "2026-12-11T09:41:00Z", "source": "orchestration:approvals"}]})
}

#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_an_approval_that_was_read() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut first = replies(vec![]);
    first.notifications = approval();
    daemon.handshake(&first).await;
    rig.heard.snapshot(|s| s.needs_you.len() == 1).await;
    rig.heard.connected().await;

    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    let held = daemon.calls.reads_except(&first, "notification.list").await;

    daemon.events.event("notification", json!({"machine": "local", "op": "read", "ids": [12]})).await;
    let request = daemon.calls.request().await;
    assert_eq!(request["method"], "notification.list");
    daemon.calls.send(reply(request["id"].clone(), Ok(json!({"notifications": []})))).await;
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;

    daemon.calls.send(reply(held, Ok(approval()))).await;
    refreshing.await.unwrap().unwrap();
    assert_eq!(rig.hub.snapshot().needs_you.iter().map(|i| i.id.clone()).collect::<Vec<_>>(), Vec::<String>::new());
}

#[tokio::test]
async fn a_read_of_the_asks_alone_keeps_the_approvals_that_a_refresh_brought_meanwhile() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut now = replies(vec![]);
    daemon.handshake(&now).await;
    rig.heard.connected().await;

    let ask = json!({"id": "local/ask-1", "machine": "local", "questions": [{"id": "q1", "question": "Ship it?", "options": [{"label": "Yes"}]}], "status": "answered", "created_at": "2026-12-12T18:37:31Z"});
    daemon.events.event("ask.changed", ask).await;
    let asks = daemon.calls.request().await;
    assert_eq!(asks["method"], "ask.list");

    now.notifications = approval();
    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    daemon.calls.handshake_reads(&now).await;
    refreshing.await.unwrap().unwrap();
    rig.heard.snapshot(|s| s.needs_you.len() == 1).await;

    daemon.calls.send(reply(asks["id"].clone(), Ok(json!({"asks": []})))).await;
    daemon.events.event("session.created", session("local/s-2", "docs", "idle")).await;
    for snapshot in rig.heard.snapshots(|s| s.sessions.len() == 1).await {
        assert_eq!(waiting(&snapshot), ["approval:local:12"]);
    }
}

fn conversation(id: &str, status: &str, updated_at: &str) -> Value {
    json!({"id": id, "name": id, "machine": "local", "kind": "chat", "state": "active", "status": status, "repo": "acme/api", "tags": [], "updated_at": updated_at, "terminals": [],
        "agents": [{"name": "claude", "driver": "claude", "view": "conversation", "state": "running", "status": status}]})
}

fn permission(request: &str) -> Value {
    json!({"items": [{"id": request, "kind": "tool", "tool": {"name": "Bash", "status": "asking", "request": request, "input": {"command": "make"}}}]})
}

const BEFORE: &str = "2026-12-11T09:41:00Z";
const AFTER: &str = "2026-12-11T09:42:00Z";

fn waiting(snapshot: &Snapshot) -> Vec<&str> {
    snapshot.needs_you.iter().map(|i| i.id.as_str()).collect()
}

/// A hub that shows the permission request r1 of the conversation local/s-1, and a refresh of it that waits for `conversation.show`.
async fn refresh_that_reads_a_request() -> (Rig, Pipes, tokio::task::JoinHandle<Result<(), HubError>>, Value) {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let first = replies(vec![conversation("local/s-1", "blocked", BEFORE)]);
    daemon.handshake(&first).await;
    daemon.calls.answer("conversation.show", permission("r1")).await;
    rig.heard.snapshot(|s| waiting(s) == ["request:local/s-1:claude:r1"]).await;
    rig.heard.connected().await;
    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    let held = daemon.calls.reads_except(&first, "conversation.show").await;
    (rig, daemon, refreshing, held)
}

#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_a_request_that_the_next_one_replaced() {
    let (mut rig, mut daemon, refreshing, held) = refresh_that_reads_a_request().await;

    daemon.events.event("conversation.changed", json!({"session": "local/s-1", "status": "blocked"})).await;
    daemon.calls.answer("conversation.show", permission("r2")).await;
    rig.heard.snapshot(|s| waiting(s) == ["request:local/s-1:claude:r2"]).await;

    daemon.calls.send(reply(held, Ok(permission("r1")))).await;
    refreshing.await.unwrap().unwrap();
    assert_eq!(waiting(&rig.hub.snapshot()), ["request:local/s-1:claude:r2"]);
}

#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_the_request_of_a_session_that_went_on() {
    let (mut rig, mut daemon, refreshing, held) = refresh_that_reads_a_request().await;

    daemon.events.event("session.updated", conversation("local/s-1", "working", AFTER)).await;
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;

    daemon.calls.send(reply(held, Ok(permission("r1")))).await;
    refreshing.await.unwrap().unwrap();
    let snapshot = rig.hub.snapshot();
    assert_eq!((waiting(&snapshot), snapshot.sessions[0].status.as_deref()), (vec![], Some("working")));
}

#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_the_request_of_a_session_that_is_gone() {
    let (mut rig, mut daemon, refreshing, held) = refresh_that_reads_a_request().await;

    daemon.events.event("session.deleted", json!({"id": "local/s-1"})).await;
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;

    daemon.calls.send(reply(held, Ok(permission("r1")))).await;
    refreshing.await.unwrap().unwrap();
    let snapshot = rig.hub.snapshot();
    assert_eq!((waiting(&snapshot), snapshot.sessions.len()), (vec![], 0));
}

/// Two sessions whose agents wait in their conversations, the second with two of them, each with its own request.
async fn three_that_ask() -> (Rig, Pipes) {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let mut pair = conversation("local/s-2", "blocked", BEFORE);
    pair["agents"].as_array_mut().unwrap().push(json!({"name": "pi", "driver": "pi", "view": "conversation", "state": "running", "status": "blocked"}));
    daemon.handshake(&replies(vec![conversation("local/s-1", "blocked", BEFORE), pair, conversation("local/s-3", "working", BEFORE)])).await;
    for (of, request) in [(["local/s-1", "claude"], "r1"), (["local/s-2", "claude"], "r2"), (["local/s-2", "pi"], "r3")] {
        let read = daemon.calls.answer("conversation.show", permission(request)).await;
        assert_eq!([&read["session"], &read["agent"]], of);
    }
    rig.heard.snapshot(|s| s.needs_you.len() == 3).await;
    rig.heard.connected().await;
    (rig, daemon)
}

#[tokio::test]
async fn a_conversation_that_changes_is_read_again_and_the_others_that_ask_are_not() {
    let (mut rig, mut daemon) = three_that_ask().await;
    let holds = |s: &Snapshot, ids: &[&str]| {
        let mut held = waiting(s);
        held.retain(|id| id.starts_with("request:"));
        held.sort_unstable();
        held == ids
    };

    daemon.events.event("conversation.changed", json!({"session": "local/s-3", "agent_name": "claude", "status": "working"})).await;
    daemon.events.event("conversation.changed", json!({"session": "local/s-2", "agent_name": "pi", "status": "blocked"})).await;
    let read = daemon.calls.answer("conversation.show", permission("r4")).await;
    assert_eq!([&read["session"], &read["agent"]], ["local/s-2", "pi"]);
    rig.heard.snapshot(|s| holds(s, &["request:local/s-1:claude:r1", "request:local/s-2:claude:r2", "request:local/s-2:pi:r4"])).await;

    daemon.events.event("conversation.changed", json!({"session": "s-1", "agent_name": "claude", "status": "blocked"})).await;
    let read = daemon.calls.answer("conversation.show", json!({"items": []})).await;
    assert_eq!([&read["session"], &read["agent"]], ["local/s-1", "claude"], "an id without its machine is the hub's own");
    rig.heard.snapshot(|s| holds(s, &["request:local/s-2:claude:r2", "request:local/s-2:pi:r4"])).await;

    daemon.events.event("session.updated", conversation("local/s-3", "blocked", AFTER)).await;
    let read = daemon.calls.answer("conversation.show", permission("r5")).await;
    assert_eq!(read["session"], "local/s-3");
    rig.heard.snapshot(|s| holds(s, &["request:local/s-2:claude:r2", "request:local/s-2:pi:r4", "request:local/s-3:claude:r5"])).await;

    daemon.events.event("session.created", conversation("box/s-2", "blocked", AFTER)).await;
    daemon.calls.answer("conversation.show", permission("r6")).await;
    daemon.events.event("conversation.changed", json!({"session": "box/s-2", "agent_name": "claude", "status": "blocked"})).await;
    let read = daemon.calls.answer("conversation.show", permission("r7")).await;
    assert_eq!(read["session"], "box/s-2", "the session of another machine with the same id is another one");
    rig.heard.snapshot(|s| holds(s, &["request:box/s-2:claude:r7", "request:local/s-2:claude:r2", "request:local/s-2:pi:r4", "request:local/s-3:claude:r5"])).await;

    daemon.events.event("ask.changed", json!({"id": "local/ask-1"})).await;
    daemon.calls.answer("ask.list", json!({"asks": []})).await;
}

#[tokio::test]
async fn a_change_that_names_no_agent_reads_every_agent_of_its_session() {
    let (mut rig, mut daemon) = three_that_ask().await;
    daemon.events.event("conversation.changed", json!({"session": "local/s-2", "terminal": "main", "status": "blocked"})).await;
    for (agent, request) in [("claude", "r6"), ("pi", "r7")] {
        let read = daemon.calls.answer("conversation.show", permission(request)).await;
        assert_eq!([&read["session"], &read["agent"]], ["local/s-2", agent]);
    }
    rig.heard.snapshot(|s| ["request:local/s-1:claude:r1", "request:local/s-2:claude:r6", "request:local/s-2:pi:r7"].iter().all(|id| waiting(s).contains(id))).await;
}

/// While the conversation still waits, the daemon can send only the item.
#[tokio::test]
async fn a_request_that_its_agent_changes_or_closes_beside_another_does_so_at_once() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![conversation("local/s-1", "blocked", BEFORE)])).await;
    let both: Vec<Value> = ["r1", "r2"].iter().map(|request| permission(request)["items"][0].clone()).collect();
    daemon.calls.answer("conversation.show", json!({"items": both})).await;
    rig.heard.snapshot(|s| s.needs_you.len() == 2).await;
    rig.heard.connected().await;

    let mut changed = both.clone();
    changed[0]["tool"]["input"]["command"] = json!("make all");
    daemon.events.event("conversation.item", json!({"session": "local/s-1", "agent_name": "claude", "item": both[1]})).await;
    daemon.events.event("conversation.item", json!({"session": "local/s-1", "agent_name": "claude", "item": changed[0]})).await;
    daemon.calls.answer("conversation.show", json!({"items": changed})).await;
    rig.heard.snapshot(|s| s.needs_you.iter().any(|i| i.question.contains("make all"))).await;

    let closed = json!({"id": "r1", "kind": "tool", "tool": {"name": "Bash", "status": "error", "input": {"command": "make"}}});
    daemon.events.event("conversation.item", json!({"session": "local/s-1", "agent_name": "claude", "item": closed})).await;
    daemon.calls.answer("conversation.show", permission("r2")).await;
    rig.heard.snapshot(|s| waiting(s) == ["request:local/s-1:claude:r2"]).await;
}

#[tokio::test]
async fn a_request_that_the_daemon_failed_to_read_is_read_again_with_the_next_event() {
    let (mut rig, mut daemon) = three_that_ask().await;
    daemon.events.event("conversation.changed", json!({"session": "local/s-1", "agent_name": "claude", "status": "blocked"})).await;
    let failed = daemon.calls.request().await;
    assert_eq!(failed["params"]["session"], "local/s-1");
    daemon.calls.send(reply(failed["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::Internal, "broken")))).await;
    rig.heard.snapshot(|s| !waiting(s).contains(&"request:local/s-1:claude:r1")).await;

    daemon.events.event("conversation.changed", json!({"session": "local/s-3", "agent_name": "claude", "status": "working"})).await;
    let read = daemon.calls.answer("conversation.show", permission("r8")).await;
    assert_eq!(read["session"], "local/s-1");
    rig.heard.snapshot(|s| waiting(s).contains(&"request:local/s-1:claude:r8")).await;
}

#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_a_request_whose_change_could_not_be_read() {
    let (mut rig, mut daemon, refreshing, held) = refresh_that_reads_a_request().await;

    daemon.events.event("conversation.changed", json!({"session": "local/s-1", "agent_name": "claude", "status": "blocked"})).await;
    let failed = daemon.calls.request().await;
    assert_eq!(failed["method"], "conversation.show");
    daemon.calls.send(reply(failed["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::Unavailable, "busy")))).await;
    rig.heard.snapshot(|s| waiting(s) != ["request:local/s-1:claude:r1"]).await;

    daemon.calls.send(reply(held, Ok(permission("r1")))).await;
    refreshing.await.unwrap().unwrap();
    assert_ne!(waiting(&rig.hub.snapshot()), ["request:local/s-1:claude:r1"]);

    daemon.events.event("conversation.changed", json!({"session": "local/s-3", "agent_name": "claude", "status": "working"})).await;
    daemon.calls.answer("conversation.show", permission("r2")).await;
    rig.heard.snapshot(|s| waiting(s) == ["request:local/s-1:claude:r2"]).await;
}

/// A session that stops makes the hub read every list again, and that read is newer than the one of the refresh.
#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_what_a_later_read_of_the_lists_replaced() {
    let (mut rig, mut daemon, refreshing, held) = refresh_that_reads_a_request().await;

    let mut stopped = conversation("local/s-1", "idle", AFTER);
    stopped["state"] = json!("stopped");
    daemon.events.event("session.updated", stopped.clone()).await;
    daemon.calls.handshake_reads(&replies(vec![stopped])).await;
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;

    daemon.calls.send(reply(held, Ok(permission("r1")))).await;
    refreshing.await.unwrap().unwrap();
    let snapshot = rig.hub.snapshot();
    assert_eq!((waiting(&snapshot), snapshot.sessions[0].state.as_str()), (vec![], "stopped"));
}

#[tokio::test]
async fn a_refresh_in_flight_keeps_a_request_that_came_meanwhile() {
    let (mut rig, mut daemon, refreshing, held) = refresh_that_reads_a_request().await;

    daemon.events.event("session.created", conversation("local/s-2", "blocked", AFTER)).await;
    let read = daemon.calls.answer("conversation.show", permission("r2")).await;
    assert_eq!(read["session"], "local/s-2");
    rig.heard.snapshot(|s| s.needs_you.len() == 2).await;

    daemon.calls.send(reply(held, Ok(permission("r1")))).await;
    refreshing.await.unwrap().unwrap();
    assert_eq!(waiting(&rig.hub.snapshot()), ["request:local/s-2:claude:r2", "request:local/s-1:claude:r1"]);
}

#[tokio::test]
async fn a_refresh_in_flight_does_not_bring_back_the_old_question_of_a_terminal() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    // The hub has no screen yet, so the refresh reads it.
    daemon.handshake(&replies(vec![session("local/s-1", "a", "idle")])).await;
    rig.heard.connected().await;
    let asking = |question: &str, updated_at: &str| {
        let mut row = session("local/s-1", "a", "blocked");
        row["updated_at"] = json!(updated_at);
        row["terminals"][0]["report"] = json!({"state": "blocked", "kind": "question", "msg": format!("answer: {question} (a · b)")});
        row
    };
    let screen = |question: &str| json!({"address": "t1", "text": format!("{question}\n❯ 1. a\n  2. b\n"), "complete": true});

    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    let held = daemon.calls.reads_except(&replies(vec![asking("First?", BEFORE)]), "terminal.read").await;

    daemon.events.event("session.updated", asking("Second?", AFTER)).await;
    daemon.calls.answer("terminal.read", screen("Second?")).await;
    rig.heard.snapshot(|s| s.needs_you.len() == 1).await;

    daemon.calls.send(reply(held, Ok(screen("First?")))).await;
    refreshing.await.unwrap().unwrap();
    let item = &rig.hub.snapshot().needs_you[0];
    assert_eq!((item.question.as_str(), item.options.iter().filter(|o| o.answer.is_some()).count()), ("Second?", 2));
}

/// Sends the three list reads of a refresh, answers two, and returns the id of session.list.
async fn hold_sessions(daemon: &mut Daemon, first: &Replies) -> Value {
    let mut held = None;
    for _ in 0..3 {
        let request = daemon.request().await;
        let result = match request["method"].as_str().unwrap() {
            "session.list" => {
                held = Some(request["id"].clone());
                continue;
            }
            "machine.list" => first.machines.clone(),
            "terminal.list" => first.terminals.clone(),
            other => panic!("unexpected call {other}"),
        };
        daemon.send(reply(request["id"].clone(), Ok(result))).await;
    }
    held.unwrap()
}

/// Answers what follows the lists of that refresh: the four other reads, then the conversation of s-1.
async fn finish_refresh(daemon: &mut Daemon, first: &Replies) {
    for _ in 0..4 {
        let request = daemon.request().await;
        let result = match request["method"].as_str().unwrap() {
            "workspace.list" => first.workspaces.clone().unwrap(),
            "ask.list" => first.asks.clone(),
            "notification.list" => first.notifications.clone(),
            "inbox.list" => first.feeds.clone(),
            other => panic!("unexpected call {other}"),
        };
        daemon.send(reply(request["id"].clone(), Ok(result))).await;
    }
    let read = daemon.answer("conversation.show", permission("r1")).await;
    assert_eq!(read["session"], "local/s-1");
}

async fn connected() -> (Rig, Pipes, Replies) {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let first = replies(vec![conversation("local/s-1", "blocked", BEFORE)]);
    daemon.handshake(&first).await;
    daemon.calls.answer("conversation.show", permission("r1")).await;
    rig.heard.snapshot(|s| waiting(s) == ["request:local/s-1:claude:r1"]).await;
    rig.heard.connected().await;
    (rig, daemon, first)
}

#[tokio::test]
async fn request_read_while_the_lists_were_in_flight_is_kept() {
    let (mut rig, mut daemon, first) = connected().await;
    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    let held = hold_sessions(&mut daemon.calls, &first).await;

    daemon.events.event("session.created", conversation("local/s-2", "blocked", AFTER)).await;
    daemon.calls.answer("conversation.show", permission("r2")).await;
    rig.heard.snapshot(|s| s.needs_you.len() == 2).await;

    daemon.calls.send(reply(held, Ok(first.sessions.clone()))).await;
    finish_refresh(&mut daemon.calls, &first).await;
    refreshing.await.unwrap().unwrap();
    assert_eq!(waiting(&rig.hub.snapshot()), ["request:local/s-2:claude:r2", "request:local/s-1:claude:r1"]);
}

#[tokio::test]
async fn request_read_that_ends_after_the_refresh_is_kept() {
    let (mut rig, mut daemon, first) = connected().await;
    let hub = rig.hub.clone();
    let refreshing = tokio::spawn(async move { hub.refresh().await });
    let held = hold_sessions(&mut daemon.calls, &first).await;

    daemon.events.event("session.created", conversation("local/s-2", "blocked", AFTER)).await;
    let slow = daemon.calls.request().await;
    assert_eq!((slow["method"].as_str(), slow["params"]["session"].as_str()), (Some("conversation.show"), Some("local/s-2")));

    daemon.calls.send(reply(held, Ok(first.sessions.clone()))).await;
    finish_refresh(&mut daemon.calls, &first).await;
    refreshing.await.unwrap().unwrap();

    daemon.calls.send(reply(slow["id"].clone(), Ok(permission("r2")))).await;
    rig.heard.snapshot(|s| s.sessions.len() == 2).await;
    assert_eq!(waiting(&rig.hub.snapshot()), ["request:local/s-2:claude:r2", "request:local/s-1:claude:r1"]);
}

#[tokio::test(start_paused = true)]
async fn the_ask_retry_doubles_to_two_minutes_and_skips_offline_machines_and_old_daemons() {
    let listed = |state: &str| json!({"asks": [], "machines": [{"name": "box", "state": state, "error": "box did not answer in time"}]});
    for state in ["connected", "offline"] {
        let mut rig = Rig::new(None);
        let mut daemon = rig.pipe();
        rig.hub.start().await;
        let mut first = replies(vec![]);
        first.asks = listed(state);
        daemon.handshake(&first).await;
        rig.heard.connected().await;
        let Pipes { mut calls, mut events } = daemon;
        // The silence limit is shorter than the longest wait.
        let beats = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await; // timing: paused time
                events.send(notification("heartbeat", json!({"seq": 1}))).await;
            }
        });
        if state == "offline" {
            let asked = tokio::time::timeout(Duration::from_secs(300), calls.request()).await; // timing: paused time
            assert!(asked.is_err(), "asked again for an offline machine");
        } else {
            let waits = [10, 20, 40, 80, 120, 120];
            for (n, expected) in waits.into_iter().enumerate() {
                let since = tokio::time::Instant::now();
                let request = calls.request().await;
                assert_eq!(request["method"], "ask.list");
                let waited = since.elapsed().as_secs();
                assert!((expected - 1..=expected + 1).contains(&waited), "wait {n} was {waited} s, not {expected}");
                let answer = if n + 1 < waits.len() { Ok(listed(state)) } else { Err(ktrlr_proto::RpcError::new(ErrorKind::UnknownMethod, "no ask.list")) };
                calls.send(reply(request["id"].clone(), answer)).await;
            }
            let asked = tokio::time::timeout(Duration::from_secs(300), calls.request()).await; // timing: paused time
            assert!(asked.is_err(), "asked an old daemon again");
        }
        beats.abort();
        rig.hub.stop().await;
    }
}

/// A terminal that shows a screen until it gets the key (or the text) that leads to the next one.
struct Play {
    screen: String,
    next: std::collections::VecDeque<(String, String)>,
    /// Every key and text it got, also one that led nowhere.
    got: Vec<String>,
    /// Whether `terminal.list` says that it waits.
    waits: bool,
    /// Each read shows the next number for `{n}`, as a spinner with a clock does.
    reads: u32,
    /// How long `terminal.send` holds its reply and every call after it on the same connection.
    text_reply_after: Duration,
    /// The connection that the hub opens for `terminal.send`.
    sender: Option<Daemon>,
    /// Which reads fail, counted from 1.
    reads_that_fail: std::ops::Range<u32>,
    read_error: ErrorKind,
    /// The read that gets its reply only after this long, as every call after it on the same connection.
    slow_read: Option<(u32, Duration)>,
}

/// Between the frames of one screen in a `Play`: each read shows the next one, and the last one stays.
const FRAME: char = '\u{c}';

impl Play {
    fn new(screen: &str, next: &[(&str, &str)]) -> Play {
        Play {
            screen: screen.into(),
            next: next.iter().map(|(key, screen)| ((*key).to_owned(), (*screen).to_owned())).collect(),
            got: Vec::new(),
            waits: true,
            reads: 0,
            text_reply_after: Duration::ZERO,
            sender: None,
            reads_that_fail: 0..0,
            read_error: ErrorKind::Unavailable,
            slow_read: None,
        }
    }

    fn respond(&mut self, request: &Value) -> Value {
        let input = match request["method"].as_str().unwrap() {
            "terminal.read" => {
                self.reads += 1;
                if self.reads_that_fail.contains(&self.reads) {
                    return reply(request["id"].clone(), Err(ktrlr_proto::RpcError::new(self.read_error, "the core is slow")));
                }
                let (frame, rest) = self.screen.split_once(FRAME).map_or((self.screen.clone(), None), |(frame, rest)| (frame.to_owned(), Some(rest.to_owned())));
                self.screen = rest.unwrap_or(self.screen.clone());
                let text = frame.replace("{n}", &self.reads.to_string());
                return reply(request["id"].clone(), Ok(json!({"address": "box/t7", "text": text, "complete": true})));
            }
            "terminal.list" => {
                let state = if self.waits { "blocked" } else { "working" };
                return reply(request["id"].clone(), Ok(json!({"terminals": [{"address": "box/t7", "report": {"state": state}}]})));
            }
            "terminal.keys" => request["params"]["keys"][0].as_str().unwrap().to_owned(),
            "terminal.send" => {
                assert_eq!(request["params"]["force"], true, "the daemon refuses text for a terminal that waits");
                request["params"]["text"].as_str().unwrap().to_owned()
            }
            other => {
                assert!(!self.waits, "unexpected call {other}");
                let after = replies(vec![session("box/s-1", "review", "working")]);
                let result = match other {
                    "session.list" => after.sessions,
                    "machine.list" => after.machines,
                    "workspace.list" => after.workspaces.unwrap(),
                    "ask.list" => after.asks,
                    "notification.list" => after.notifications,
                    "inbox.list" => after.feeds,
                    other => panic!("unexpected call {other}"),
                };
                return reply(request["id"].clone(), Ok(result));
            }
        };
        if self.next.front().is_some_and(|(key, _)| *key == input) {
            self.screen = self.next.pop_front().unwrap().1;
        }
        self.got.push(input);
        reply(request["id"].clone(), Ok(json!({"address": "box/t7", "turn": 1})))
    }

    async fn while_running<T>(&mut self, calls: &mut Daemon, work: impl std::future::Future<Output = T>) -> T {
        tokio::pin!(work);
        let mut sender = self.sender.take();
        let mut held: Option<(tokio::time::Instant, Value)> = None;
        loop {
            let due = held.as_ref().map(|(at, _)| *at);
            tokio::select! {
                done = &mut work => {
                    self.sender = sender;
                    return done;
                }
                request = async { sender.as_mut().unwrap().next_request().await }, if sender.is_some() && held.is_none() => match request {
                    Some(request) if request["method"] == "hello" => {
                        let hello = json!({"generation": ktrlr_proto::GENERATION, "version": "9.9.9", "methods": [], "features": []});
                        sender.as_mut().unwrap().send(reply(request["id"].clone(), Ok(hello))).await;
                    }
                    Some(request) => held = Some((tokio::time::Instant::now() + self.text_reply_after, self.respond(&request))),
                    None => sender = None,
                },
                // timing: the daemon's wait, on a paused clock
                _ = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => {
                    sender.as_mut().unwrap().send(held.take().unwrap().1).await;
                }
                request = calls.request() => {
                    let answer = self.respond(&request);
                    if request["method"] == "terminal.send" {
                        tokio::time::sleep(self.text_reply_after).await; // timing: the daemon's wait, on a paused clock
                    }
                    if let Some((_, wait)) = self.slow_read.take_if(|(read, _)| request["method"] == "terminal.read" && *read == self.reads) {
                        tokio::time::sleep(wait).await; // timing: a hub that hangs, on a paused clock
                    }
                    calls.send(answer).await;
                }
            }
        }
    }

    async fn answer(&mut self, hub: &Hub, calls: &mut Daemon, answer: Answer) -> Result<(), HubError> {
        self.while_running(calls, hub.answer(answer)).await
    }
}

fn recorded(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/claude-ask/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

const WORKING: &str = "● Catalog first it is.\n\n❯ \n";

/// A hub whose one blocked terminal shows `screen`, and the item it makes of it.
async fn asked(screen: &str) -> (Rig, Pipes, NeedsYouItem) {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&Replies { screen: screen.into(), ..blocked_replies() }).await;
    let item = rig.heard.snapshot(|s| !s.needs_you.is_empty()).await.needs_you[0].clone();
    rig.heard.connected().await;
    (rig, daemon, item)
}

fn failure(result: Result<(), HubError>) -> String {
    let HubError::Failed { kind, .. } = result.unwrap_err();
    kind
}

#[tokio::test]
async fn every_question_of_a_recorded_ask_shows_and_is_answered_in_order() {
    let (first, checks, both, when) = (recorded("three-1-wide"), recorded("three-2-multi-wide"), recorded("three-2-multi-picked-wide"), recorded("three-3-wide"));
    let one_check = checks.replace("1. [ ]", "1. [✔]");
    let typing = when.replace("  ❯ 1.", "    1.").replace("    3.", "  ❯ 3.").replace("enter to select", "enter to submit");
    let review = recorded("three-review-wide");
    let (mut rig, mut daemon, item) = asked(&first).await;
    let mut shown = Play::new(&first, &[("2", &checks), ("1", &one_check), ("3", &both), ("right", &when), ("3", &typing), ("Next week", &review), ("1", WORKING)]);
    shown.sender = Some(rig.connection());

    shown.answer(&rig.hub, &mut daemon.calls, item.options[1].answer.clone().unwrap()).await.unwrap();
    let item = rig.heard.snapshot(|s| s.needs_you[0].multi).await.needs_you[0].clone();
    assert_eq!((item.id.as_str(), item.question.as_str()), ("terminal:box/t7", "Which checks should run before the merge?"));
    shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![0, 2], None).unwrap()).await.unwrap();
    let item = rig.heard.snapshot(|s| s.needs_you[0].question == "When does it ship?").await.needs_you[0].clone();
    shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![], Some("Next week".into())).unwrap()).await.unwrap();
    let item = rig.heard.snapshot(|s| s.needs_you[0].options[0].label == "Submit answers").await.needs_you[0].clone();
    shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await.unwrap();

    assert_eq!(shown.got, ["2", "1", "3", "right", "3", "Next week", "1"]);
    let done = rig.heard.snapshot(|s| s.needs_you.is_empty()).await;
    assert_eq!(done.sessions[0].status.as_deref(), Some("blocked"), "the hub does not know yet that the ask is over");
}

#[tokio::test]
async fn the_checks_of_a_single_question_go_with_its_submit_row() {
    let on = recorded("one-multi").replace("2. [ ]", "2. [✔]");
    let (mut rig, mut daemon, item) = asked(&on).await;
    assert!(item.options[1].picked);
    let first = recorded("one-multi").replace("1. [ ]", "1. [✔]");
    let ready = first.replace("  ❯ 1.", "    1.").replace("       Submit", "  ❯    Submit");
    let mut shown = Play::new(&on, &[("1", &on.replace("1. [ ]", "1. [✔]")), ("2", &first), ("right", &ready), ("enter", WORKING)]);
    shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![0], None).unwrap()).await.unwrap();
    assert_eq!(shown.got, ["1", "2", "right", "enter"], "a box that was on and is not picked goes off");
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;
}

#[tokio::test]
async fn an_answer_never_goes_to_another_question_than_the_one_the_person_saw() {
    let dialog = |command: &str| format!("{}\n Bash command\n\n   {command}\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel\n", "─".repeat(50));
    for (seen, now) in
        [(dialog("ls build"), dialog("rm -r build")), (recorded("three-1-wide"), recorded("three-3-wide")), (recorded("one"), WORKING.to_owned()), (recorded("one"), recorded("one-typing"))]
    {
        let (mut rig, mut daemon, item) = asked(&seen).await;
        let mut shown = Play::new(&now, &[]);
        let result = shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await;
        assert!(matches!(failure(result).as_str(), "conflict" | "not_taken"));
        assert_eq!(shown.got, [""; 0], "no key for {now}");
        rig.heard.snapshot(|s| s.needs_you.first() != Some(&item)).await;
    }
}

#[tokio::test]
async fn a_question_that_changes_between_two_keys_gets_no_more_of_them() {
    let (mut rig, mut daemon, item) = asked(&recorded("three-2-multi-wide")).await;
    let mut shown = Play::new(&recorded("three-2-multi-wide"), &[("1", &recorded("three-3-wide"))]);
    let HubError::Failed { kind, message } = shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![0, 2], None).unwrap()).await.unwrap_err();
    assert_eq!(kind, "conflict");
    assert!(!message.contains("Nothing was sent"), "{message}");
    assert_eq!(shown.got, ["1"]);
    rig.heard.snapshot(|s| s.needs_you[0].question == "When does it ship?").await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_the_terminal_does_not_take_fails_and_the_question_stays() {
    let (mut rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play::new(&recorded("one"), &[]);
    let answer = item.options[0].answer.clone().unwrap();
    assert_eq!(failure(shown.answer(&rig.hub, &mut daemon.calls, answer.clone()).await), "not_taken");
    assert_eq!(rig.hub.snapshot().needs_you, [item]);
    // A script that prints under its old menu has gone on.
    shown.waits = false;
    shown.answer(&rig.hub, &mut daemon.calls, answer).await.unwrap();
    shown.while_running(&mut daemon.calls, rig.heard.snapshot(|s| s.needs_you.is_empty())).await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_is_taken_when_the_agent_works_on_under_a_moving_spinner() {
    let (mut rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play::new(&recorded("one"), &[("1", "● Endpoint first.\n\n✻ Working ({n}s)\n\n❯ \n")]);
    shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await.unwrap();
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;
}

#[tokio::test(start_paused = true)]
async fn the_question_after_a_typed_answer_does_not_wait_for_a_turn_that_does_not_start() {
    let (one, next) = (recorded("one"), recorded("three-3-wide"));
    let (mut rig, mut daemon, item) = asked(&one).await;
    let started = tokio::time::Instant::now();
    let mut shown = Play { text_reply_after: Duration::from_millis(5300), sender: Some(rig.connection()), ..Play::new(&one, &[("3", &recorded("one-typing")), ("Neither", &next)]) };
    shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![], Some("Neither".into())).unwrap()).await.unwrap();
    assert_eq!(shown.got, ["3", "Neither"]);
    rig.heard.snapshot(|s| s.needs_you[0].question == "When does it ship?").await;
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed()); // timing: a paused clock
}

#[tokio::test(start_paused = true)]
async fn a_typed_list_is_no_other_question_while_it_stands_in_the_terminals_row() {
    let (one, words) = (recorded("one"), "Do both:\n1. endpoint\n2. catalog");
    let typed = recorded("one-typing").replace("Type something else", "Do both:\n       1. endpoint\n       2. catalog");
    let (mut rig, mut daemon, item) = asked(&one).await;
    let frames = [typed.as_str(), &typed, &typed, &typed, &recorded("three-3-wide")].join(&FRAME.to_string());
    let mut shown = Play { text_reply_after: Duration::from_millis(5300), sender: Some(rig.connection()), ..Play::new(&one, &[("3", &recorded("one-typing")), (words, &frames)]) };
    shown.answer(&rig.hub, &mut daemon.calls, item_answer(item.clone(), vec![], Some(words.into())).unwrap()).await.unwrap();
    let next = rig.heard.snapshot(|s| s.needs_you.first().is_some_and(|i| i.question != item.question)).await;
    assert_eq!(next.needs_you[0].question, "When does it ship?");
}

#[tokio::test(start_paused = true)]
async fn a_typed_answer_that_pushes_the_question_off_the_screen_is_not_taken_before_it_is_sent() {
    let (one, long, typing, next) = (recorded("one"), recorded("one-typing-long"), recorded("one-typing"), recorded("three-3-wide"));
    let (_, cut) = typing.split_once("the search endpoint or").unwrap();
    // Claude leaves the hint out on a machine that has no editor.
    let no_editor = long.replace(" · ctrl+g to edit in Vim", "");
    assert_ne!(no_editor, long);
    for (typed, last, taken) in [(long.as_str(), &next, true), (cut, &next, true), (&long, &long, false), (&no_editor, &next, true), (&no_editor, &no_editor, false)] {
        let (rig, mut daemon, item) = asked(&one).await;
        let frames = [typed, typed, typed, typed, last].join(&FRAME.to_string());
        let mut shown = Play { text_reply_after: Duration::from_millis(5300), sender: Some(rig.connection()), ..Play::new(&one, &[("3", &typing), ("Long", &frames)]) };
        let result = shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![], Some("Long".into())).unwrap()).await;
        assert!(shown.reads > 6, "it was taken while the words stood in the row, after {} looks", shown.reads);
        if taken {
            result.unwrap();
            assert_eq!(rig.hub.snapshot().needs_you[0].question, "When does it ship?");
        } else {
            assert_eq!(failure(result), "not_taken", "the enter got lost");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_typed_answer_that_the_daemon_still_holds_can_have_arrived() {
    let one = recorded("one");
    let (rig, mut daemon, item) = asked(&one).await;
    let mut shown = Play { text_reply_after: Duration::from_secs(30), sender: Some(rig.connection()), ..Play::new(&one, &[("3", &recorded("one-typing"))]) };
    let result = shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![], Some("Neither".into())).unwrap()).await;
    assert_eq!(failure(result), "unanswered");
}

#[tokio::test(start_paused = true)]
async fn a_half_drawn_screen_is_no_other_question() {
    let checks = recorded("three-2-multi-wide");
    let (first, both) = (checks.replace("1. [ ]", "1. [✔]"), recorded("three-2-multi-picked-wide"));
    let (rig, mut daemon, item) = asked(&checks).await;
    let mut shown = Play::new(&checks, &[("1", &format!("half{FRAME}{first}")), ("3", &both), ("right", WORKING)]);
    shown.answer(&rig.hub, &mut daemon.calls, item_answer(item.clone(), vec![0, 2], None).unwrap()).await.unwrap();
    assert_eq!(shown.got, ["1", "3", "right"]);

    let (rig, mut daemon, item) = asked(&checks).await;
    let mut shown = Play::new(&format!("half{FRAME}{checks}"), &[]);
    shown.while_running(&mut daemon.calls, rig.hub.recheck_question("box/t7".into())).await.unwrap();
    assert_eq!(rig.hub.snapshot().needs_you, [item]);
}

#[tokio::test(start_paused = true)]
async fn a_recheck_stays_out_of_the_way_of_an_answer() {
    let (rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play::new(&recorded("one"), &[("1", WORKING)]);
    let both = async { tokio::join!(biased; rig.hub.answer(item.options[0].answer.clone().unwrap()), rig.hub.recheck_question("box/t7".into())) };
    let (answered, rechecked) = shown.while_running(&mut daemon.calls, both).await;
    answered.unwrap();
    rechecked.unwrap();
    assert_eq!(shown.reads, 5, "the look before the key, two that it is gone, and two for what comes next");
}

#[tokio::test(start_paused = true)]
async fn the_same_question_asked_again_at_once_is_another_item() {
    let one = recorded("one");
    let (mut rig, mut daemon, item) = asked(&one).await;
    let mut shown = Play::new(&one, &[("1", &format!("{WORKING}{FRAME}{WORKING}{FRAME}{one}"))]);
    shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await.unwrap();
    let again = tokio::time::timeout(Duration::from_secs(20), rig.heard.snapshot(|s| s.needs_you.first().is_some_and(|i| *i != item))).await.expect("the phone hears that it is asked again");
    assert_eq!(again.needs_you[0].question, item.question);
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_went_through_is_not_forgotten_when_the_look_after_it_fails() {
    let (mut rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play { reads_that_fail: 4..u32::MAX, ..Play::new(&recorded("one"), &[("1", &recorded("three-3-wide"))]) };
    shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await.unwrap();
    let next = tokio::time::timeout(Duration::from_secs(20), rig.heard.snapshot(|s| s.needs_you[0].question == "When does it ship?")).await;
    next.expect("the next question shows");
}

#[tokio::test(start_paused = true)]
async fn a_look_that_fails_after_the_key_does_not_make_a_taken_answer_fail() {
    let (mut rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play { reads_that_fail: 2..4, ..Play::new(&recorded("one"), &[("1", &recorded("three-3-wide"))]) };
    shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await.unwrap();
    rig.heard.snapshot(|s| s.needs_you[0].question == "When does it ship?").await;

    let (rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play { reads_that_fail: 2..u32::MAX, ..Play::new(&recorded("one"), &[("1", WORKING)]) };
    let result = shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await;
    assert_eq!(failure(result), "unanswered", "the key went out");
}

#[tokio::test(start_paused = true)]
async fn a_look_that_hangs_after_the_key_does_not_make_a_taken_answer_fail() {
    let (mut rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play { slow_read: Some((2, Duration::from_millis(5200))), ..Play::new(&recorded("one"), &[("1", &recorded("three-3-wide"))]) };
    shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await.unwrap();
    rig.heard.snapshot(|s| s.needs_you[0].question == "When does it ship?").await;
}

#[tokio::test(start_paused = true)]
async fn a_terminal_that_ended_with_the_answer_is_not_found_at_once() {
    let (rig, mut daemon, item) = asked(&recorded("one")).await;
    let mut shown = Play { reads_that_fail: 2..u32::MAX, read_error: ErrorKind::NotFound, ..Play::new(&recorded("one"), &[]) };
    let started = tokio::time::Instant::now();
    let result = shown.answer(&rig.hub, &mut daemon.calls, item.options[0].answer.clone().unwrap()).await;
    assert_eq!(failure(result), "not_found");
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed()); // timing: a paused clock
}

#[tokio::test]
async fn a_new_question_whose_screen_cannot_be_read_is_not_hidden_by_the_answered_one() {
    let (mut rig, mut daemon, _) = asked(&recorded("one")).await;
    let mut shown = Play::new(WORKING, &[]);
    shown.while_running(&mut daemon.calls, rig.hub.recheck_question("box/t7".into())).await.unwrap();
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;

    shown.reads_that_fail = 0..u32::MAX;
    let mut row = blocked_replies().sessions["sessions"][0].clone();
    row["terminals"][0]["report"] = json!({"state": "blocked", "kind": "permission", "msg": "approve Bash: rm -r build"});
    daemon.events.event("session.updated", row).await;
    let heard = rig.heard.snapshot(|s| s.sessions[0].terminals[0].report_msg.as_deref() == Some("approve Bash: rm -r build"));
    let snapshot = shown.while_running(&mut daemon.calls, heard).await;
    assert_eq!(snapshot.needs_you.iter().map(|i| i.question.as_str()).collect::<Vec<_>>(), ["approve Bash: rm -r build"]);
}

#[tokio::test]
async fn an_answered_menu_does_not_hide_the_error_of_its_session() {
    let mut replies = blocked_replies();
    replies.sessions["sessions"][0]["status"] = json!("error");
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies).await;
    rig.heard.snapshot(|s| !s.needs_you.is_empty()).await;
    rig.heard.connected().await;
    let mut shown = Play::new(WORKING, &[]);
    shown.while_running(&mut daemon.calls, rig.hub.recheck_question("box/t7".into())).await.unwrap();
    assert_eq!(rig.hub.snapshot().needs_you.len(), 1);
}

#[tokio::test]
async fn a_cache_with_an_item_of_an_older_app_keeps_its_sessions() {
    let (rig, _daemon, _) = asked(&recorded("one")).await;
    let dir = scratch("older-item");
    let path = dir.path().join("cache.json");
    ktrlr_mobile::hub::write_cache(&path, &rig.hub.snapshot());
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    file["snapshot"]["needs_you"][0]["options"][0]["answer"] = json!({"TerminalDigit": {"terminal": "box/t7", "digit": 1}});
    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
    let read = read_cache(&path).expect("the snapshot is kept");
    assert_eq!((read.sessions.len(), read.needs_you.len()), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn a_checkbox_that_does_not_turn_sends_nothing() {
    let (rig, mut daemon, item) = asked(&recorded("one-multi")).await;
    let mut shown = Play::new(&recorded("one-multi"), &[]);
    assert_eq!(failure(shown.answer(&rig.hub, &mut daemon.calls, item_answer(item, vec![0, 1], None).unwrap()).await), "not_taken");
    assert_eq!(shown.got, ["1"], "neither the other check nor the submit row");
}

#[tokio::test]
async fn a_recheck_shows_what_was_answered_in_the_terminal_itself() {
    let (mut rig, mut daemon, _) = asked(&recorded("three-1-wide")).await;
    let mut shown = Play::new(&recorded("three-3-wide"), &[]);
    shown.while_running(&mut daemon.calls, rig.hub.recheck_question("box/t7".into())).await.unwrap();
    rig.heard.snapshot(|s| s.needs_you[0].question == "When does it ship?").await;
    shown.screen = WORKING.into();
    shown.while_running(&mut daemon.calls, rig.hub.recheck_question("box/t7".into())).await.unwrap();
    rig.heard.snapshot(|s| s.needs_you.is_empty()).await;
    rig.hub.recheck_question("t9".into()).await.unwrap();
}

#[tokio::test]
async fn a_daemon_that_refuses_the_shares_topic_is_followed_without_it() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let replies = replies(vec![]);
    let Pipes { calls, events } = &mut daemon;
    let ((), subscribes) = tokio::join!(
        async {
            calls.serve_calls(&replies).await;
        },
        async {
            let hello = events.request().await;
            events.send(reply(hello["id"].clone(), Ok(json!({"generation": ktrlr_proto::GENERATION, "version": "9.9.9", "methods": [], "features": []})))).await;
            let refused = events.request().await;
            events.send(reply(refused["id"].clone(), Err(ktrlr_proto::RpcError::new(ErrorKind::InvalidParams, "unknown variant `shares`")))).await;
            let plain = events.request().await;
            events.send(reply(plain["id"].clone(), Ok(json!({"seq": 1, "snapshot": {"machine": "local"}})))).await;
            [refused["params"]["topics"].clone(), plain["params"]["topics"].clone()]
        }
    );
    assert_eq!(subscribes, [json!(["sessions", "machines", "notifications", "workspaces", "inbox", "shares"]), json!(["sessions", "machines", "notifications", "workspaces", "inbox"])]);
    rig.heard.connected().await;
}
