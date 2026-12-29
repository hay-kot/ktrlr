//! What a joined share takes of this daemon's memory when its host sends the frames that cost the most to read. This binary has its own
//! allocator, which records the peak, so it holds one test: another running beside it would move the peak.

#![cfg(unix)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use ktrlr_daemon::{Daemon, DaemonOptions};
use ktrlr_proto::Paths;
use serde_json::json;
use share::wire::{GuestId, GuestMsg, HostMsg, PROTOCOL_VERSION};
use share::{Code, EndpointConfig, Link, MAX_FRAME, Mailbox, ShareEndpoint, WsMailbox, pairing};
use share_mailbox::{MailboxConfig, MailboxServer, RateKey, websocket_builder};

mod common;
use common::Conn;

struct Peak;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            PEAK.fetch_max(LIVE.fetch_add(layout.size(), SeqCst) + layout.size(), SeqCst);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), SeqCst);
    }
}

#[global_allocator]
static ALLOCATOR: Peak = Peak;

/// The costliest frame takes about 130 MiB while it is read, so this fails as soon as two are held at once.
const CEILING: usize = 192 << 20;

/// What a share may keep once it has read a frame: the 32 MiB of its transcript, and room for the rest of the daemon.
const KEPT: usize = 64 << 20;

async fn code_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = MailboxServer::new(MailboxConfig::default());
    tokio::spawn(async move {
        while let Ok((stream, peer)) = listener.accept().await {
            let Ok(admission) = server.admit(RateKey::new(peer.ip())) else { continue };
            let server = server.clone();
            tokio::spawn(async move {
                if let Ok((_request, ws)) = websocket_builder().accept(stream).await {
                    server.run_connection(ws, admission).await;
                }
            });
        }
    });
    url
}

/// `head`, then as many of `item` as fit in `size` bytes, then `tail`.
fn filled(head: &str, item: &str, tail: &str, size: usize) -> String {
    let count = (size - head.len() - tail.len()) / (item.len() + 1);
    format!("{head}{}{tail}", vec![item; count].join(","))
}

const NODE: &str = r#"{"":0}"#;

/// Objects of one entry inside each other: the most memory for its length of all JSON tried here.
fn nested() -> String {
    format!("{}0{}", r#"{"":"#.repeat(100), "}".repeat(100))
}

/// A frame of the largest size with one tool input made of `item`.
fn one_input(item: &str) -> String {
    filled(r#"{"type":"row","row":{"id":"r","kind":"tool","tool":{"name":"","status":"done","input":["#, item, "]}}}", MAX_FRAME as usize)
}

/// A snapshot of the largest size, after which `more` rows are to follow. Each tool input is small enough to be kept as it came.
fn snapshot_of_inputs(item: &str, more: usize) -> String {
    let row = filled(r#"{"id":"r","kind":"tool","tool":{"name":"","status":"done","input":["#, item, "]}}", 32 * 1024);
    filled(&format!(r#"{{"type":"snapshot","status":{{"working":false}},"more":{more},"rows":["#), &row, "]}", MAX_FRAME as usize)
}

/// Frames of the largest size whose JSON takes the most memory for its length, and what the share may take while it reads eight of each.
fn costly_frames() -> [(&'static str, String, usize); 4] {
    [
        ("one tool input", one_input(NODE), CEILING),
        ("one nested tool input", one_input(&nested()), CEILING),
        ("a snapshot of tool inputs", snapshot_of_inputs(NODE, 0), CEILING),
        // Skipped before it is decoded, so it takes little beside the transcript.
        ("a message type this build does not know", filled(r#"{"type":"hologram","x":["#, NODE, "]}", MAX_FRAME as usize), KEPT),
    ]
}

#[test]
fn a_host_cannot_make_a_joined_share_take_the_memory_of_many_costly_frames() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let url = rt.block_on(code_server());
    let dir = common::socket_tempdir("km");
    let paths = Paths::under(dir.path());
    std::fs::create_dir_all(&paths.run_dir).unwrap();
    std::fs::create_dir_all(&paths.config_home).unwrap();
    let unwatched = dir.path().join("no-such-parent/drive");
    std::fs::write(paths.config_home.join("daemon.json"), json!({"drive": {"root": unwatched}, "share": {"code_server": url}}).to_string()).unwrap();
    let mut options = DaemonOptions::new(paths.clone());
    options.built_in_plugin = false;
    options.file_events = false;
    options.share_loopback = true;
    let daemon = Daemon::open(options).unwrap();
    common::serve(&daemon, &paths);
    let mut conn = Conn::greeted(&paths.socket);
    let mut events = Conn::greeted(&paths.socket);
    events.call("events.subscribe", json!({"topics": ["shares"]})).unwrap();

    let (nameplate, channel) = rt.block_on(WsMailbox::new(url).allocate()).unwrap();
    let code = Code::generate(nameplate);
    conn.call("share.join", json!({"code": code.to_string(), "name": "Alex"})).unwrap();
    let (_host, mut link): (ShareEndpoint, Link) = rt.block_on(async {
        let host = ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap();
        let me = host.addr().await.unwrap();
        let paired = pairing::host(channel, &code, &me, test_support::PATIENCE).await.unwrap();
        host.allow(paired.peer.id());
        let mut link = host.accept().await.unwrap();
        assert!(matches!(link.recv::<GuestMsg>().await, Ok(GuestMsg::Hello { .. })));
        let welcome =
            HostMsg::Welcome { version: PROTOCOL_VERSION, host: "host".into(), agent: "claude".into(), ends_at: None, you: GuestId(1), share: "sh-1".into(), role: None, can: Vec::new(), level: None };
        link.send(&welcome).await.unwrap();
        (host, link)
    });

    let frames = costly_frames();
    let before = LIVE.load(SeqCst);
    for (n, (what, frame, ceiling)) in frames.iter().enumerate() {
        PEAK.store(LIVE.load(SeqCst), SeqCst);
        let marker = format!("marker-{n}");
        rt.block_on(async {
            for _ in 0..8 {
                link.send_raw_frame(frame.len() as u32, frame.as_bytes()).await.unwrap();
            }
            link.send(&json!({"type": "row", "row": {"id": marker, "kind": "assistant"}})).await.unwrap();
        });
        events.event_matching(|kind, data| kind == "share.row" && data["row"]["id"] == marker.as_str());
        let peak = PEAK.load(SeqCst).saturating_sub(before);
        println!("{what}: peak {} MiB", peak >> 20);
        assert!(peak < *ceiling, "{what}: the share took {} MiB", peak >> 20);
    }

    let live = || LIVE.load(SeqCst).saturating_sub(before);
    let peak = || PEAK.load(SeqCst).saturating_sub(before);
    PEAK.store(LIVE.load(SeqCst), SeqCst);
    let waiting = snapshot_of_inputs(&nested(), 5);
    rt.block_on(link.send_raw_frame(waiting.len() as u32, waiting.as_bytes())).unwrap();
    test_support::wait_for("the frame to be decoded", || peak() > KEPT);
    test_support::wait_for("a snapshot that waits for more rows to stay under the cap", || live() < KEPT);
    println!("a snapshot that waits for more rows: {} MiB held", live() >> 20);
    let next = one_input(&nested());
    rt.block_on(async {
        link.send_raw_frame(next.len() as u32, next.as_bytes()).await.unwrap();
        link.send(&json!({"type": "row", "row": {"id": "after", "kind": "assistant"}})).await.unwrap();
    });
    events.event_matching(|kind, data| kind == "share.row" && data["row"]["id"] == "after");
    println!("one more costly frame after it: peak {} MiB", peak() >> 20);
    assert!(peak() < CEILING, "the share took {} MiB", peak() >> 20);
    daemon.stop();
}
