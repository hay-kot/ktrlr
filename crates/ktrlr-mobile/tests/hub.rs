//! The hub over a scripted daemon on in-memory pipes. Each test waits on what the listener hears or the daemon is sent, never on
//! a sleep; the two that need time to pass (a dead link) run on a paused clock.

use ktrlr_mobile::hub::{Hub, HubListener, HubOptions, LinkState, read_cache};
use ktrlr_mobile::model::{HubError, Snapshot};
use ktrlr_mobile::transport::{DuplexTransport, LinkFactory};
use ktrlr_proto::{ErrorKind, notification, reply};
use serde_json::{Value, json};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
enum Heard {
    Link(LinkState),
    Snapshot(Snapshot),
}

struct Listener(Mutex<mpsc::UnboundedSender<Heard>>);

impl HubListener for Listener {
    fn on_link(&self, link: LinkState) {
        let _ = self.0.lock().unwrap().send(Heard::Link(link));
    }

    fn on_snapshot(&self, snapshot: Snapshot) {
        let _ = self.0.lock().unwrap().send(Heard::Snapshot(snapshot));
    }
}

struct Listened(mpsc::UnboundedReceiver<Heard>);

impl Listened {
    async fn link(&mut self, wanted: impl Fn(&LinkState) -> bool) -> LinkState {
        loop {
            if let Heard::Link(link) = self.0.recv().await.expect("the hub is gone") {
                if wanted(&link) {
                    return link;
                }
            }
        }
    }

    async fn connected(&mut self) {
        self.link(|l| matches!(l, LinkState::Connected { .. })).await;
    }

    async fn snapshot(&mut self, wanted: impl Fn(&Snapshot) -> bool) -> Snapshot {
        loop {
            if let Heard::Snapshot(snapshot) = self.0.recv().await.expect("the hub is gone") {
                if wanted(&snapshot) {
                    return snapshot;
                }
            }
        }
    }
}

/// The link factory the hub reconnects through: each open takes the next link the test pushed, and waits when there is none.
struct Links(tokio::sync::Mutex<mpsc::UnboundedReceiver<io::Result<DuplexTransport>>>);

impl LinkFactory for Links {
    fn open(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<ktrlr_mobile::transport::Link>> + Send + '_>> {
        Box::pin(async move {
            let next = self.0.lock().await.recv().await.expect("the test ended");
            ktrlr_mobile::transport::Transport::open(next?).await
        })
    }
}

struct Daemon {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
}

#[derive(Clone)]
struct Replies {
    sessions: Value,
    machines: Value,
    terminals: Value,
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
    }
}

impl Daemon {
    async fn request(&mut self) -> Value {
        let mut line = String::new();
        assert!(self.reader.read_line(&mut line).await.unwrap() > 0, "the hub closed the link");
        serde_json::from_str(&line).unwrap()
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

    /// The three reads of a snapshot, without the hello and subscribe of a new link.
    async fn handshake_reads(&mut self, replies: &Replies) -> Vec<Value> {
        let mut seen = Vec::new();
        for _ in 0..3 {
            let request = self.request().await;
            let result = match request["method"].as_str().unwrap() {
                "session.list" => replies.sessions.clone(),
                "machine.list" => replies.machines.clone(),
                "terminal.list" => replies.terminals.clone(),
                other => panic!("unexpected call {other}"),
            };
            self.send(reply(request["id"].clone(), Ok(result))).await;
            seen.push(request);
        }
        seen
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
}

impl Rig {
    fn new(cache: Option<PathBuf>) -> Rig {
        let (tx, rx) = mpsc::unbounded_channel();
        let (heard_tx, heard_rx) = mpsc::unbounded_channel();
        let options = HubOptions { backoff_initial: Duration::ZERO, backoff_max: Duration::ZERO, ..HubOptions::default() };
        let hub = Hub::new_with(Arc::new(Links(tokio::sync::Mutex::new(rx))), None, Arc::new(Listener(Mutex::new(heard_tx))), cache, options);
        Rig { hub, heard: Listened(heard_rx), pipes: tx }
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

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ktrlr-mobile-hub-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn it_connects_reads_everything_and_pushes_the_first_snapshot() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    let (calls, events) = daemon.handshake(&replies(vec![session("local/s-1", "api work", "blocked")])).await;
    assert_eq!(calls[0]["method"], "hello");
    assert_eq!(events[0]["method"], "hello");
    assert_eq!(events[1]["params"], json!({"topics": ["sessions", "machines"]}));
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
    drop(daemon);
}

#[tokio::test]
async fn a_heartbeat_keeps_a_quiet_link_and_stop_ends_it() {
    let mut rig = Rig::new(None);
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![])).await;
    rig.heard.connected().await;
    daemon.events.send(notification("heartbeat", json!({"seq": 3}))).await;
    rig.hub.stop().await;
    assert_eq!(rig.heard.link(|l| matches!(l, LinkState::Offline { .. })).await, LinkState::Offline { reason: "stopped".into() });
    assert!(matches!(rig.hub.refresh().await, Err(HubError::Failed { .. })));
}

#[tokio::test]
async fn the_snapshot_persists_and_a_new_hub_starts_from_it() {
    let dir = scratch("cache");
    let path = dir.join("snapshot.json");
    let mut rig = Rig::new(Some(path.clone()));
    assert_eq!(rig.hub.snapshot().as_of_ms, 0, "no cache yet");
    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![session("local/s-1", "kept", "blocked")])).await;
    let live = rig.heard.snapshot(|_| true).await;

    let cached = read_cache(&path).expect("the snapshot was saved");
    assert_eq!(cached, live);
    let reborn = Rig::new(Some(path.clone()));
    assert_eq!(reborn.hub.snapshot(), live, "a new hub shows the last snapshot, as of its time, before it connects");
    assert!(matches!(reborn.hub.link(), LinkState::Offline { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_unreadable_or_foreign_cache_is_ignored() {
    let dir = scratch("bad-cache");
    let path = dir.join("snapshot.json");
    std::fs::write(&path, "{ not json").unwrap();
    assert!(read_cache(&path).is_none());
    std::fs::write(&path, r#"{"version": 999, "snapshot": {"as_of_ms": 5, "sessions": [], "machines": [], "loose_terminals": []}}"#).unwrap();
    assert!(read_cache(&path).is_none());
    assert_eq!(Rig::new(Some(path)).hub.snapshot(), Snapshot::default());
    assert!(read_cache(&dir.join("missing.json")).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_terminal_cannot_open_while_offline_or_without_a_core_channel() {
    struct Silent;
    impl ktrlr_mobile::terminal::TerminalListener for Silent {
        fn on_dirty(&self) {}
        fn on_closed(&self, _: String) {}
    }
    let mut rig = Rig::new(None);
    let HubError::Failed { kind, .. } = rig.hub.open_terminal("t1".into(), 40, 20, Arc::new(Silent)).await.err().unwrap();
    assert_eq!(kind, "unavailable");

    let mut daemon = rig.pipe();
    rig.hub.start().await;
    daemon.handshake(&replies(vec![])).await;
    rig.heard.connected().await;
    let HubError::Failed { kind, .. } = rig.hub.open_terminal("t1".into(), 40, 20, Arc::new(Silent)).await.err().unwrap();
    assert_eq!(kind, "unsupported");
}
